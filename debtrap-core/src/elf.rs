//! ELF introspection over extracted data.tar files - debtap's namcap
//! fallback (research doc §4): read DT_NEEDED sonames to discover runtime
//! dependencies the control file forgot, detect foreign-architecture
//! binaries (needed by -s pseudo-64) and bundled-library hints (RPATH).

use crate::deb::ExtractedEntry;
use goblin::elf::Elf;
use std::fs;
use std::io;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfInfo {
    /// package-relative path (e.g. "usr/bin/app")
    pub path: String,
    /// ELF class: 32 or 64
    pub class: u8,
    /// human-readable EM_ machine (e.g. "x86_64", "i386", "aarch64")
    pub machine: String,
    /// DT_NEEDED sonames, in link order
    pub needed: Vec<String>,
    /// DT_SONAME of the library itself, when present
    pub soname: Option<String>,
    /// DT_RUNPATH / DT_RPATH entries (bundled-library hint)
    pub rpaths: Vec<String>,
}

fn machine_name(e_machine: u16) -> String {
    match e_machine {
        3 => "i386".into(),
        8 => "mips".into(),
        40 => "arm".into(),
        62 => "x86_64".into(),
        183 => "aarch64".into(),
        243 => "riscv64".into(),
        other => format!("em_{other}"),
    }
}

/// Parse one ELF file. Returns Ok(None) for non-ELF content.
pub fn parse_bytes(path: &str, data: &[u8]) -> Option<ElfInfo> {
    if data.len() < 6 || &data[..4] != b"\x7fELF" {
        return None;
    }
    let elf = Elf::parse(data).ok()?;
    let class = match elf.header.e_ident[EI_CLASS] {
        1 => 32,
        2 => 64,
        c => c,
    };
    let machine = machine_name(elf.header.e_machine);
    // goblin resolves DT_NEEDED entries through the dynamic string table
    let needed: Vec<String> = elf.libraries.iter().map(|s| s.to_string()).collect();
    let soname = elf.soname.map(str::to_string);
    let mut rpaths = Vec::new();
    if let Some(dynsec) = &elf.dynamic {
        for d in dynsec.dyns.iter().filter(|d| {
            d.d_tag == goblin::elf::dynamic::DT_RUNPATH || d.d_tag == goblin::elf::dynamic::DT_RPATH
        }) {
            let val = d.d_val as usize;
            if let Some(s) = elf.dynstrtab.get_at(val).or_else(|| elf.strtab.get_at(val)) {
                for part in s.split(':') {
                    if !part.is_empty() && !rpaths.contains(&part.to_string()) {
                        rpaths.push(part.to_string());
                    }
                }
            }
        }
    }
    Some(ElfInfo {
        path: path.to_string(),
        class,
        machine,
        needed,
        soname,
        rpaths,
    })
}

const EI_CLASS: usize = 4;

/// Scan every regular file in `root` (package-relative paths from
/// `entries`) for ELF content. Symlinks/hardlinks are skipped - their
/// targets carry the dynamic section.
pub fn scan_extracted(root: &Path, entries: &[ExtractedEntry]) -> io::Result<Vec<ElfInfo>> {
    let mut out = Vec::new();
    for e in entries {
        if e.info.kind != "file" {
            continue;
        }
        let full = root.join(&e.info.path);
        let mut f = match fs::File::open(&full) {
            Ok(f) => f,
            Err(_) => continue, // unreadable (permissions) - not a blocker
        };
        let mut magic = [0u8; 4];
        use std::io::Read as _;
        if f.read_exact(&mut magic).is_err() || &magic != b"\x7fELF" {
            continue;
        }
        let data = match fs::read(&full) {
            Ok(d) => d,
            Err(_) => continue,
        };
        if let Some(info) = parse_bytes(&e.info.path, &data) {
            out.push(info);
        }
    }
    Ok(out)
}

/// Sonames provided inside the package itself (DT_SONAME of bundled libs +
/// basenames of lib files) - DT_NEEDED entries satisfied internally must not
/// become external dependencies.
pub fn bundled_sonames(elfs: &[ElfInfo]) -> Vec<String> {
    let mut set: Vec<String> = Vec::new();
    for e in elfs {
        let base = e.path.rsplit('/').next().unwrap_or(&e.path);
        if let Some(soname) = &e.soname {
            push_unique(&mut set, soname.clone());
        }
        // libfoo.so.1.2.3 dir layout: the plain filename is the lookup key
        if base.contains(".so") {
            push_unique(&mut set, base.to_string());
        }
    }
    set
}

/// Conservatively resolve a dependency for one consumer. A matching SONAME
/// alone is insufficient: the loader needs an accessible filename and ABI.
pub fn dependency_is_bundled(consumer: &ElfInfo, needed: &str, elfs: &[ElfInfo]) -> bool {
    fn normalize(path: &str) -> Option<String> {
        if !path.starts_with('/') || path.contains('$') {
            return None;
        }
        let mut parts = Vec::new();
        for part in path.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop()?;
                }
                p => parts.push(p),
            }
        }
        Some(parts.join("/"))
    }
    let origin = format!(
        "/{}",
        consumer.path.rsplit_once('/').map_or("", |(dir, _)| dir)
    );
    let mut dirs = vec!["/usr/lib".to_string()];
    // Do not assume the 64-bit default directory serves foreign ELF classes.
    if consumer.class != 64 {
        dirs.clear();
    }
    dirs.extend(
        consumer
            .rpaths
            .iter()
            .map(|p| p.replace("${ORIGIN}", &origin).replace("$ORIGIN", &origin)),
    );
    dirs.iter()
        .filter_map(|dir| normalize(&format!("{dir}/{needed}")))
        .any(|path| {
            elfs.iter().any(|lib| {
                lib.path == path && lib.class == consumer.class && lib.machine == consumer.machine
            })
        })
}

fn push_unique(v: &mut Vec<String>, s: String) {
    if !v.contains(&s) {
        v.push(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal static ELF64 (x86_64) - valid header, no dynamic section.
    fn minimal_elf64() -> Vec<u8> {
        let mut b = vec![0u8; 64];
        b[..4].copy_from_slice(b"\x7fELF");
        b[4] = 2; // ELFCLASS64
        b[5] = 1; // little endian
        b[6] = 1; // EV_CURRENT
        b[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
        b[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
        b[20..24].copy_from_slice(&1u32.to_le_bytes()); // e_version
        b // e_phoff = e_shoff = 0, no sections
    }

    /// Minimal ELF32 (i386).
    fn minimal_elf32() -> Vec<u8> {
        let mut e = minimal_elf64();
        e[4] = 1; // ELFCLASS32
        e[18..20].copy_from_slice(&3u16.to_le_bytes()); // EM_386
        e
    }

    #[test]
    fn bundled_dependency_requires_reachable_filename_and_matching_abi() {
        let mut app = parse_bytes("usr/bin/app", &minimal_elf64()).unwrap();
        let mut lib = parse_bytes("opt/plugin/libfoo.so.1", &minimal_elf64()).unwrap();
        lib.soname = Some("libfoo.so.1".into());
        assert!(!dependency_is_bundled(&app, "libfoo.so.1", &[lib.clone()]));
        app.rpaths = vec!["$ORIGIN/../../opt/plugin".into()];
        assert!(dependency_is_bundled(&app, "libfoo.so.1", &[lib.clone()]));
        lib.class = 32;
        assert!(!dependency_is_bundled(&app, "libfoo.so.1", &[lib.clone()]));
        lib.class = 64;
        lib.machine = "aarch64".into();
        assert!(!dependency_is_bundled(&app, "libfoo.so.1", &[lib.clone()]));
        lib.machine = "x86_64".into();
        lib.path = "opt/plugin/libfoo.so.1.2".into();
        assert!(!dependency_is_bundled(&app, "libfoo.so.1", &[lib.clone()]));
        lib.path = "usr/lib/libfoo.so.1".into();
        app.rpaths.clear();
        assert!(dependency_is_bundled(&app, "libfoo.so.1", &[lib]));
    }

    #[test]
    fn parses_minimal_elfs() {
        let e = parse_bytes("usr/bin/true", &minimal_elf64()).unwrap();
        assert_eq!(e.class, 64);
        assert_eq!(e.machine, "x86_64");
        assert!(e.needed.is_empty());

        let e = parse_bytes("usr/lib/libx.so", &minimal_elf32()).unwrap();
        assert_eq!(e.class, 32);
        assert_eq!(e.machine, "i386");
    }

    #[test]
    fn rejects_non_elf() {
        assert!(parse_bytes("usr/share/x.txt", b"hello world, not an elf").is_none());
        assert!(parse_bytes("x", b"").is_none());
    }

    #[test]
    fn real_system_binary_is_detected() {
        // sanity on a real ELF when the test host provides one
        let Ok(data) = fs::read("/bin/ls") else {
            return;
        };
        let Some(e) = parse_bytes("bin/ls", &data) else {
            return;
        };
        assert_eq!(e.class, 64);
        // a dynamic coreutils ls always needs libc
        assert!(e.needed.iter().any(|n| n.starts_with("libc.so")));
    }

    #[test]
    fn bundled_sonames_collect_names_and_sonames() {
        let mut a = parse_bytes("usr/bin/app", &minimal_elf64()).unwrap();
        a.needed = vec!["libfoo.so.1".into(), "libbar.so.2".into()];
        let mut lib = parse_bytes("usr/lib/libfoo.so.1", &minimal_elf64()).unwrap();
        lib.soname = Some("libfoo.so.1".into());
        let bundled = bundled_sonames(&[a.clone(), lib.clone()]);
        assert!(bundled.contains(&"libfoo.so.1".to_string()));
        // external dep libbar must NOT be bundled
        assert!(!bundled.contains(&"libbar.so.2".to_string()));
        let _ = a.needed.pop();
    }
}
