//! FHS layout corrections (debtap debtap.sh 221-400): Debian's filesystem
//! layout differs from Arch's merged /usr - `bin`, `sbin`, `usr/sbin`,
//! `usr/games`, `usr/local/{bin,sbin,games}` collapse into `usr/bin`, the
//! lib dirs collapse into `usr/lib` (or `usr/lib32` for 32-bit payloads),
//! empty `usr/local` disappears and .desktop `Exec=` lines are rewritten.
//!
//! Beyond debtap (the one deliberate extension): Debian multiarch triplet
//! dirs (`usr/lib/x86_64-linux-gnu/`, `usr/lib/aarch64-linux-gnu/`, ...)
//! collapse into `usr/lib`. Debian's triplet libdir *is* the equivalent of
//! Arch's `/usr/lib`, and nothing on an Arch system searches the triplet
//! path (no ld.so.conf entry; plugin hosts like fcitx5 look in
//! `/usr/lib/fcitx5`), so keeping it yields broken packages — debtap
//! upstream leaves it untouched. Off with `--keep-multiarch`; never applied
//! in pseudo (-s) mode, whose usr/lib32 moves keep upstream ordering.
//!
//! The same corrections exist in two shapes, mirroring debtap: applied to
//! the extracted tree for the .pkg.tar, and recorded as shell snippets that
//! the generated PKGBUILD runs inside `package()` at makepkg time.

use crate::deb::{EntryInfo, ExtractedEntry};
use std::io;
use std::path::Path;

/// Which PKGBUILD snippet block a recorded command lands in
/// (debtap's pkgbuildinstallations1/32/64 files).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bucket {
    /// unconditional block
    Common,
    /// inside `if [[ ${CARCH} == i686 ]]`
    Arch32,
    /// inside `elif [[ ${CARCH} == x86_64 ]]` (or unconditional on x86_64-only)
    Arch64,
}

/// One directory collapse. `mkdir_dash_p` mirrors debtap's
/// `mkdir`/`mkdir -p` quirk per rule; `desktop_prefix` is the Exec= prefix
/// rewritten in the recorded loop right after the move (when
/// usr/share/applications exists).
#[derive(Debug, Clone)]
pub struct Move {
    pub from: &'static str,
    pub to: &'static str,
    pub mkdir_dash_p: bool,
    pub bucket: Bucket,
    pub desktop_prefix: Option<&'static str>,
}

const fn m(
    from: &'static str,
    to: &'static str,
    mkdir_dash_p: bool,
    bucket: Bucket,
    desktop_prefix: Option<&'static str>,
) -> Move {
    Move {
        from,
        to,
        mkdir_dash_p,
        bucket,
        desktop_prefix,
    }
}

/// bin-family collapses (debtap 325-345 executed / 240-281 recorded).
const BIN_MOVES: &[Move] = &[
    m(
        "usr/games",
        "usr/bin",
        false,
        Bucket::Common,
        Some("/usr/games/"),
    ),
    m("bin", "usr/bin", true, Bucket::Common, Some("/bin/")),
    m("sbin", "usr/bin", true, Bucket::Common, Some("/sbin/")),
    m(
        "usr/sbin",
        "usr/bin",
        false,
        Bucket::Common,
        Some("/usr/sbin/"),
    ),
    m(
        "usr/local/games",
        "usr/bin",
        false,
        Bucket::Common,
        Some("/usr/local/games/"),
    ),
    m(
        "usr/local/bin",
        "usr/bin",
        false,
        Bucket::Common,
        Some("/usr/local/bin/"),
    ),
    m(
        "usr/local/sbin",
        "usr/bin",
        false,
        Bucket::Common,
        Some("/usr/local/sbin/"),
    ),
];

/// .desktop Exec= prefixes rewritten in-tree (debtap 348).
pub const DESKTOP_EXEC_PATTERNS: &[&str] = &[
    "/bin/",
    "/sbin/",
    "/usr/sbin/",
    "/usr/games/",
    "/usr/local/bin/",
    "/usr/local/sbin/",
    "/usr/local/games/",
];

#[derive(Debug, Default, Clone)]
pub struct Plan {
    pub moves: Vec<Move>,
    /// package-relative .desktop files under usr/share/applications
    pub desktops: Vec<String>,
    /// paths containing the keyword (case-insensitive), sorted
    /// (debtap `find -iname` semantics; `sort | tail -1` picks the file)
    pub license_files: Vec<String>,
    pub copyright_files: Vec<String>,
    pub eula_files: Vec<String>,
    /// usr/local exists but becomes empty after the moves
    pub remove_usr_local: bool,
}

fn has_dir(entries: &[EntryInfo], dir: &str) -> bool {
    let prefix = format!("{dir}/");
    entries
        .iter()
        .any(|e| e.path == dir || e.path.starts_with(&prefix))
}

/// A `usr/share/applications` glob would find these *.desktop files.
fn desktop_files(entries: &[EntryInfo]) -> Vec<String> {
    let mut v: Vec<String> = entries
        .iter()
        .filter(|e| e.kind == "file")
        .map(|e| e.path.clone())
        .filter(|p| {
            let Some(rest) = p.strip_prefix("usr/share/applications/") else {
                return false;
            };
            rest == rest.split('/').next().unwrap_or(rest) // top-level only
                && rest.ends_with(".desktop")
        })
        .collect();
    v.sort();
    v
}

/// debtap's `find ./ -iname '*kw*'`: any path containing the keyword
/// (case-insensitive), all entry kinds, sorted lexicographically.
fn keyword_files(entries: &[EntryInfo], kw: &str) -> Vec<String> {
    let mut v: Vec<String> = entries
        .iter()
        .map(|e| e.path.clone())
        .filter(|p| p.to_ascii_lowercase().contains(kw))
        .collect();
    v.sort();
    v
}

/// Debian multiarch triplet: exactly three dash-separated parts with
/// `linux` in the middle and a gnu/musl/uclibc ABI family at the end —
/// `x86_64-linux-gnu`, `aarch64-linux-gnu`, `arm-linux-gnueabihf`,
/// `i386-linux-gnu`, `x86_64-linux-gnux32`, `mips64el-linux-gnuabi64`, ...
/// Product dirs like `linux-tools` (single segment) don't match.
fn is_multiarch_triplet(name: &str) -> bool {
    let mut parts = name.split('-');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(_cpu), Some(kernel), Some(abi), None) => {
            kernel == "linux"
                && (abi.starts_with("gnu") || abi.starts_with("musl") || abi.starts_with("uclibc"))
        }
        _ => false,
    }
}

/// `Move.from` is `&'static str` and the triplet name is dynamic; the plan
/// is built once per conversion (one-shot CLI), so leaking the few directory
/// names for the process lifetime keeps `Move` copyable without a Cow.
fn static_of(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// The multiarch collapse moves for one package (debtap parity is opted out
/// via keep_multiarch). Sources are expressed in post-lib-family-move
/// coordinates — a `lib/<triplet>` payload reaches `usr/lib/<triplet>` via
/// the `lib → usr/lib` move first, so `usr/lib/<triplet>` covers both
/// spellings. Listed after the lib-family moves in `plan`, which is the
/// order `apply` and the recorded PKGBUILD snippets run in. Only from
/// non-pseudo packages: pseudo (-s) relocates everything into usr/lib32
/// with upstream's exact ordering, which a trailing merge would scramble.
fn multiarch_moves(entries: &[EntryInfo]) -> Vec<Move> {
    let mut triplets: Vec<&str> = entries
        .iter()
        .filter_map(|e| {
            // lib/<triplet> payloads are detected in pre-move coordinates but
            // emitted in post-move ones (the lib -> usr/lib move lands them
            // at usr/lib/<triplet> before the collapse runs)
            let rest = e
                .path
                .strip_prefix("usr/lib/")
                .or_else(|| e.path.strip_prefix("lib/"))?;
            let head = rest.split('/').next()?;
            is_multiarch_triplet(head).then_some(head)
        })
        .collect();
    triplets.sort();
    triplets.dedup();
    triplets
        .into_iter()
        .map(|t| {
            m(
                static_of(format!("usr/lib/{t}")),
                "usr/lib",
                true,
                Bucket::Common,
                None,
            )
        })
        .collect()
}

/// Build the layout plan from the entry list.
/// `control_i386` = the control Architecture contains i386.
pub fn plan(entries: &[EntryInfo], control_i386: bool, pseudo: bool, keep_multiarch: bool) -> Plan {
    let mut plan = Plan::default();

    for mv in BIN_MOVES {
        if has_dir(entries, mv.from) {
            plan.moves.push(mv.clone());
        }
    }

    if !pseudo {
        // lib family (debtap 351-376 executed / 282-307 recorded)
        if has_dir(entries, "lib") {
            plan.moves
                .push(m("lib", "usr/lib", true, Bucket::Common, None));
        }
        if has_dir(entries, "lib32") {
            if control_i386 {
                plan.moves
                    .push(m("lib32", "usr/lib", true, Bucket::Arch32, None));
            } else {
                plan.moves
                    .push(m("lib32", "usr/lib32", true, Bucket::Arch64, None));
            }
        }
        if has_dir(entries, "lib64") {
            plan.moves
                .push(m("lib64", "usr/lib", true, Bucket::Arch64, None));
        }
        if control_i386 && has_dir(entries, "usr/lib32") {
            plan.moves
                .push(m("usr/lib32", "usr/lib", false, Bucket::Arch32, None));
        }
        if has_dir(entries, "usr/lib64") {
            plan.moves
                .push(m("usr/lib64", "usr/lib", false, Bucket::Arch64, None));
        }
        if control_i386 && has_dir(entries, "usr/local/lib32") {
            plan.moves.push(m(
                "usr/local/lib32",
                "usr/local/lib",
                false,
                Bucket::Arch32,
                None,
            ));
        }
        if has_dir(entries, "usr/local/lib64") {
            plan.moves.push(m(
                "usr/local/lib64",
                "usr/local/lib",
                false,
                Bucket::Arch64,
                None,
            ));
        }
        if !keep_multiarch {
            plan.moves.extend(multiarch_moves(entries));
        }
    } else {
        // pseudo-64: everything 32-bit lands under usr/lib32 (377-390)
        if has_dir(entries, "lib") {
            plan.moves
                .push(m("lib", "usr/lib32", true, Bucket::Arch64, None));
        }
        if has_dir(entries, "lib32") {
            plan.moves
                .push(m("lib32", "usr/lib32", true, Bucket::Arch64, None));
        }
        if has_dir(entries, "usr/lib") {
            plan.moves
                .push(m("usr/lib", "usr/lib32", false, Bucket::Arch64, None));
        }
        if has_dir(entries, "usr/local/lib") {
            plan.moves.push(m(
                "usr/local/lib",
                "usr/local/lib32",
                false,
                Bucket::Arch64,
                None,
            ));
        }
    }

    plan.desktops = desktop_files(entries);
    plan.license_files = keyword_files(entries, "license");
    plan.copyright_files = keyword_files(entries, "copyright");
    plan.eula_files = keyword_files(entries, "eula");

    // usr/local removal check runs after the fixes (debtap 393-399)
    plan.remove_usr_local = post_move_usr_local_empty(entries, &plan.moves);
    plan
}

/// Simulate the path rewrites and report whether usr/local ends up empty.
fn post_move_usr_local_empty(entries: &[EntryInfo], moves: &[Move]) -> bool {
    let has_usr_local_dir = entries.iter().any(|e| e.path == "usr/local");
    if !has_usr_local_dir {
        return false;
    }
    let rewritten = |p: &str| -> String {
        let mut cur = p.to_string();
        for mv in moves {
            let prefix = format!("{}/", mv.from);
            if cur == mv.from {
                // the moved directory itself disappears
                cur = String::new();
                break;
            }
            if let Some(rest) = cur.strip_prefix(&prefix) {
                cur = format!("{}/{}", mv.to, rest);
            }
        }
        cur
    };
    !entries
        .iter()
        .any(|e| rewritten(&e.path).starts_with("usr/local/"))
}

/// Apply the plan to the extracted tree and rewrite entry paths.
pub fn apply(root: &Path, entries: &mut Vec<ExtractedEntry>, plan: &Plan) -> io::Result<()> {
    for mv in &plan.moves {
        let prefix = format!("{}/", mv.from);
        let mut affected: Vec<usize> = (0..entries.len())
            .filter(|&i| {
                let p = &entries[i].info.path;
                p.starts_with(&prefix) || p == mv.from
            })
            .collect();
        affected.sort_by(|&a, &b| entries[a].info.path.cmp(&entries[b].info.path));

        // children first (sorted), parents materialised via create_dir_all
        let mut moved: Vec<(usize, String)> = Vec::new();
        let mut last: Option<String> = None;
        for i in affected {
            let old = entries[i].info.path.clone();
            if last.as_deref() == Some(old.as_str()) {
                continue; // hardlink siblings share the path entry
            }
            if old == mv.from {
                // the top directory itself disappears (debtap: rm -rf)
                last = Some(old);
                continue;
            }
            moved.push((i, old.clone()));
            last = Some(old);
        }
        for (i, old) in moved {
            let rest = old[prefix.len()..].to_string();
            let new_path = format!("{}/{}", mv.to, rest);
            let from_full = root.join(&old);
            let to_full = root.join(&new_path);
            match entries[i].info.kind.as_str() {
                "dir" => std::fs::create_dir_all(&to_full)?,
                _ => {
                    if let Some(parent) = to_full.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    let _ = std::fs::rename(&from_full, &to_full);
                }
            }
            entries[i].info.path = new_path;
        }
        // drop the moved directory's own entry (and any hardlink dupes)
        entries.retain(|e| e.info.path != mv.from);
        // debtap: `rm -rf <from>` after the move
        let src = root.join(mv.from);
        if src.is_dir() {
            std::fs::remove_dir_all(&src)?;
        }
    }

    // .desktop Exec= rewrites (in-tree shape, debtap 346-350: anchored ^Exec=)
    for d in &plan.desktops {
        let full = root.join(d);
        if let Ok(text) = std::fs::read_to_string(&full) {
            let mut changed = false;
            let rewritten: Vec<String> = text
                .lines()
                .map(|line| {
                    if let Some(rest) = line.strip_prefix("Exec=") {
                        for pat in DESKTOP_EXEC_PATTERNS {
                            if let Some(tail) = rest.strip_prefix(pat) {
                                changed = true;
                                return format!("Exec=/usr/bin/{tail}");
                            }
                        }
                    }
                    line.to_string()
                })
                .collect();
            if changed {
                let mut out = rewritten.join("\n");
                if text.ends_with('\n') {
                    out.push('\n');
                }
                std::fs::write(&full, out)?;
            }
        }
    }

    if plan.remove_usr_local {
        let ul = root.join("usr/local");
        if ul.is_dir() {
            std::fs::remove_dir(&ul)?; // only when empty
        }
    }
    Ok(())
}

/// Would anything live in usr/bin after the fixes? (debtap checks
/// `ls -A usr/bin` post-fix for the -bin suffix rule.)
pub fn has_usr_bin_after(entries: &[EntryInfo], plan: &Plan) -> bool {
    entries.iter().any(|e| {
        let mut p = e.path.clone();
        for mv in &plan.moves {
            let prefix = format!("{}/", mv.from);
            if let Some(rest) = p.strip_prefix(&prefix) {
                p = format!("{}/{}", mv.to, rest);
            }
        }
        p.starts_with("usr/bin/") || (p == "usr/bin" && e.kind == "dir")
    })
}

// ------------------------------------------------------------ PKGBUILD --

fn quote(p: &str) -> String {
    p.replace('\\', "\\\\").replace('"', "\\\"")
}

/// License/copyright/eula install lines (debtap 223-239, bucket Common).
pub fn license_snippets(plan: &Plan) -> Vec<String> {
    let mut v = Vec::new();
    let lic = plan.license_files.last();
    let cpr = plan.copyright_files.last();
    let eula = plan.eula_files.last();
    let target = |name: &str| {
        format!(
            "install -D -m644 \"{{FILE}}\" \"${{pkgdir}}/usr/share/licenses/${{pkgname}}/{name}\""
        )
    };
    if let Some(l) = lic {
        v.push(target("LICENSE").replace("{FILE}", &quote(l)));
    }
    if let Some(c) = cpr {
        let name = if lic.is_some() {
            "COPYRIGHT"
        } else {
            "LICENSE"
        };
        v.push(target(name).replace("{FILE}", &quote(c)));
    }
    if let Some(e) = eula {
        let name = if lic.is_some() || cpr.is_some() {
            "EULA"
        } else {
            "LICENSE"
        };
        v.push(target(name).replace("{FILE}", &quote(e)));
    }
    v
}

/// The recorded shell loop rewriting one Exec= prefix in the .desktop files
/// (debtap 243 et al, `echo -e` semantics: real newline + tab). Faithful
/// sed shape: s'/^Exec=<esc prefix>/Exec=\/usr\/bin\//g'
fn desktop_loop(prefix: &str) -> String {
    let pat = prefix.replace('/', "\\/");
    format!(
        "ls usr/share/applications/*.desktop | while read line; do\n\t\
         sed -i s'/^Exec={pat}/Exec=\\/usr\\/bin\\//g' \"$line\"\ndone"
    )
}

/// The recorded `mkdir; mv; rm` line for one move (debtap strings verbatim).
pub fn move_snippet(mv: &Move) -> String {
    let dash = if mv.mkdir_dash_p { " -p" } else { "" };
    format!(
        "mkdir{dash} {} 2> /dev/null; mv {}/* {}; rm -rf {}",
        mv.to, mv.from, mv.to, mv.from
    )
}

/// All recorded snippets for one move: the mv line plus the desktop loop
/// when the package ships usr/share/applications.
pub fn snippets_for_move(mv: &Move, plan: &Plan) -> Vec<String> {
    let mut v = vec![move_snippet(mv)];
    if let Some(prefix) = mv.desktop_prefix {
        if !plan.desktops.is_empty() {
            v.push(desktop_loop(prefix));
        }
    }
    v
}

/// usr/local cleanup line (debtap 394, lands in pkgbuildinstallations2).
pub fn cleanup_snippet() -> String {
    "rm -rf usr/local".to_string()
}

/// Assemble the recorded PKGBUILD `package()` snippets from a plan, in
/// debtap's block order: license installs, then the dir moves (with their
/// desktop loops), then the usr/local cleanup.
pub fn pkg_install(plan: &Plan, has_install_file: bool) -> crate::pkgbuild::PkgInstall {
    use crate::pkgbuild::PkgInstall;
    let mut pi = PkgInstall {
        has_install_file,
        ..Default::default()
    };
    pi.common.extend(license_snippets(plan));
    for mv in &plan.moves {
        let snippets = snippets_for_move(mv, plan);
        match mv.bucket {
            Bucket::Common => pi.common.extend(snippets),
            Bucket::Arch32 => pi.arch32.extend(snippets),
            Bucket::Arch64 => pi.arch64.extend(snippets),
        }
    }
    if plan.remove_usr_local {
        pi.cleanup.push(cleanup_snippet());
    }
    pi
}

#[cfg(test)]
mod tests {
    use super::*;

    fn i(path: &str, kind: &str) -> EntryInfo {
        EntryInfo {
            path: path.to_string(),
            kind: kind.to_string(),
            size: 1,
            target: None,
        }
    }

    fn e(path: &str, kind: &str) -> ExtractedEntry {
        ExtractedEntry {
            info: i(path, kind),
            mode: 0o755,
            mtime: 0,
            md5: String::new(),
            sha256: String::new(),
        }
    }

    #[test]
    fn bin_and_sbin_collapse_into_usr_bin() {
        let entries = vec![
            e("bin", "dir"),
            e("bin/tool", "file"),
            e("sbin", "dir"),
            e("sbin/netsvc", "file"),
            e("usr/sbin", "dir"),
            e("usr/sbin/svcadm", "file"),
            e("usr/bin", "dir"),
            e("usr/bin/ordinary", "file"),
        ];
        let plan = plan(
            &entries.iter().map(|e| e.info.clone()).collect::<Vec<_>>(),
            false,
            false,
            false,
        );
        let tos: Vec<&str> = plan.moves.iter().map(|m| m.from).collect();
        assert_eq!(tos, vec!["bin", "sbin", "usr/sbin"]);

        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        for p in [
            "bin/tool",
            "sbin/netsvc",
            "usr/sbin/svcadm",
            "usr/bin/ordinary",
        ] {
            std::fs::create_dir_all(root.join(p).parent().unwrap()).unwrap();
            std::fs::write(root.join(p), "x").unwrap();
        }
        let mut entries = entries;
        apply(root, &mut entries, &plan).unwrap();
        let mut paths: Vec<&str> = entries.iter().map(|e| e.info.path.as_str()).collect();
        paths.sort();
        assert_eq!(
            paths,
            vec![
                "usr/bin",
                "usr/bin/netsvc",
                "usr/bin/ordinary",
                "usr/bin/svcadm",
                "usr/bin/tool"
            ]
        );
        assert!(!root.join("bin").exists());
        assert!(root.join("usr/bin/tool").exists());
        assert!(has_usr_bin_after(
            &entries.iter().map(|e| e.info.clone()).collect::<Vec<_>>(),
            &plan
        ));
    }

    #[test]
    fn lib_family_uses_arch_dirs() {
        let entries = vec![i("lib32/x.so", "file"), i("lib64/y.so", "file")];
        let plan64 = plan(&entries, false, false, false);
        let m32 = plan64.moves.iter().find(|m| m.from == "lib32").unwrap();
        assert_eq!(m32.to, "usr/lib32");
        assert_eq!(m32.bucket, Bucket::Arch64);
        let m64 = plan64.moves.iter().find(|m| m.from == "lib64").unwrap();
        assert_eq!(m64.to, "usr/lib");

        let plan32 = plan(&entries, true, false, false);
        let m32 = plan32.moves.iter().find(|m| m.from == "lib32").unwrap();
        assert_eq!(m32.to, "usr/lib");
        assert_eq!(m32.bucket, Bucket::Arch32);
    }

    #[test]
    fn pseudo_moves_everything_to_lib32() {
        let entries = vec![i("lib/a.so", "file"), i("usr/lib/b.so", "file")];
        let plan = plan(&entries, false, true, false);
        let targets: Vec<&str> = plan.moves.iter().map(|m| m.to).collect();
        assert_eq!(targets, vec!["usr/lib32", "usr/lib32"]);
    }

    #[test]
    fn desktop_exec_lines_rewritten() {
        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        let desktop = root.join("usr/share/applications/app.desktop");
        std::fs::create_dir_all(desktop.parent().unwrap()).unwrap();
        std::fs::write(
            &desktop,
            "[Desktop Entry]\nExec=/bin/tool %u\nExec=/usr/local/sbin/tool\n",
        )
        .unwrap();
        let entries = vec![e("usr/share/applications/app.desktop", "file")];
        let plan = plan(
            &[i("usr/share/applications/app.desktop", "file")],
            false,
            false,
            false,
        );
        assert_eq!(plan.desktops, vec!["usr/share/applications/app.desktop"]);
        let mut entries = entries;
        apply(root, &mut entries, &plan).unwrap();
        let text = std::fs::read_to_string(&desktop).unwrap();
        assert!(text.contains("Exec=/usr/bin/tool %u"));
        assert!(text.contains("Exec=/usr/bin/tool"));
    }

    #[test]
    fn usr_local_removed_when_empty() {
        let entries = vec![
            e("usr/local", "dir"),
            e("usr/local/bin", "dir"),
            e("usr/local/bin/x", "file"),
        ];
        let plan = plan(
            &[
                i("usr/local", "dir"),
                i("usr/local/bin", "dir"),
                i("usr/local/bin/x", "file"),
            ],
            false,
            false,
            false,
        );
        assert!(plan.remove_usr_local);
        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        {
            let p = "usr/local/bin/x";
            std::fs::create_dir_all(root.join(p).parent().unwrap()).unwrap();
            std::fs::write(root.join(p), "x").unwrap();
        }
        let mut entries = entries;
        apply(root, &mut entries, &plan).unwrap();
        assert!(!root.join("usr/local").exists());
        assert!(entries
            .iter()
            .any(|e| e.info.path == "usr/bin/x" && e.info.kind == "file"));
    }

    #[test]
    fn license_snippet_picking() {
        let entries = vec![
            i("usr/share/doc/app/copyright", "file"),
            i("opt/app/LICENSE", "file"),
            i("opt/app/docs/EULA.txt", "file"),
        ];
        let plan1 = plan(&entries, false, false, false);
        let s = license_snippets(&plan1);
        assert_eq!(s.len(), 3);
        assert!(s[0].contains("\"opt/app/LICENSE\""));
        assert!(s[0].contains("/LICENSE\""));
        assert!(s[1].contains("\"usr/share/doc/app/copyright\""));
        assert!(s[1].contains("/COPYRIGHT\""));
        assert!(s[2].contains("/EULA\""));

        // copyright only -> becomes LICENSE
        let entries = vec![i("usr/share/doc/app/copyright", "file")];
        let plan2 = plan(&entries, false, false, false);
        let s = license_snippets(&plan2);
        assert_eq!(s.len(), 1);
        assert!(s[0].contains("/LICENSE\""));
    }

    #[test]
    fn snippet_strings_match_debtap() {
        let s = move_snippet(&BIN_MOVES[1]); // bin
        assert_eq!(
            s,
            "mkdir -p usr/bin 2> /dev/null; mv bin/* usr/bin; rm -rf bin"
        );
        let s = move_snippet(&BIN_MOVES[0]); // usr/games
        assert_eq!(
            s,
            "mkdir usr/bin 2> /dev/null; mv usr/games/* usr/bin; rm -rf usr/games"
        );
        let loop_str = desktop_loop("/usr/games/");
        assert!(loop_str.starts_with("ls usr/share/applications/*.desktop | while read line; do"));
        assert!(loop_str.contains("s'/^Exec=\\/usr\\/games\\//Exec=\\/usr\\/bin\\//g'"));
        assert!(loop_str.ends_with("done"));
    }

    #[test]
    fn pkg_install_buckets() {
        let entries = vec![
            i("bin/x", "file"),
            i("lib64/y.so", "file"),
            i("usr/local", "dir"),
            i("usr/share/doc/app/copyright", "file"),
        ];
        let plan = plan(&entries, false, false, false);
        let pi = pkg_install(&plan, true);
        // license install first in common, then the bin move + its loop
        assert!(pi.common[0].starts_with("install -D -m644"));
        assert!(pi.common.iter().any(|l| l.contains("mv bin/* usr/bin")));
        assert_eq!(
            pi.arch64,
            vec!["mkdir -p usr/lib 2> /dev/null; mv lib64/* usr/lib; rm -rf lib64"]
        );
        assert!(pi.arch32.is_empty());
        assert_eq!(pi.cleanup, vec!["rm -rf usr/local"]);
        assert!(pi.has_install_file);
        assert!(pi.has_non_install_lines());
    }

    #[test]
    fn triplet_detection() {
        for t in [
            "x86_64-linux-gnu",
            "i386-linux-gnu",
            "aarch64-linux-gnu",
            "arm-linux-gnueabihf",
            "x86_64-linux-gnux32",
            "mips64el-linux-gnuabi64",
            "riscv64-linux-musl",
        ] {
            assert!(is_multiarch_triplet(t), "{t}");
        }
        for t in [
            "linux-tools",  // single segment
            "gconv",        //
            "x86_64-linux", // missing the ABI part
            "foo-bar-baz",  // kernel is not linux
        ] {
            assert!(!is_multiarch_triplet(t), "{t}");
        }
    }

    #[test]
    fn multiarch_triplet_collapses_into_usr_lib() {
        // windinput-shaped: a fcitx5 addon under the Debian multiarch dir
        // plus ordinary usr/lib payload that must stay put
        let entries = vec![
            e("usr/lib/x86_64-linux-gnu", "dir"),
            e("usr/lib/x86_64-linux-gnu/fcitx5", "dir"),
            e("usr/lib/x86_64-linux-gnu/fcitx5/libwindinput.so", "file"),
            e("usr/lib/windinput", "dir"),
            e("usr/lib/windinput/wind_input", "file"),
        ];
        let plan = plan(
            &entries.iter().map(|e| e.info.clone()).collect::<Vec<_>>(),
            false,
            false,
            false,
        );
        let tri: Vec<(&str, &str)> = plan.moves.iter().map(|m| (m.from, m.to)).collect();
        assert_eq!(tri, vec![("usr/lib/x86_64-linux-gnu", "usr/lib")]);

        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        for p in [
            "usr/lib/x86_64-linux-gnu/fcitx5/libwindinput.so",
            "usr/lib/windinput/wind_input",
        ] {
            std::fs::create_dir_all(root.join(p).parent().unwrap()).unwrap();
            std::fs::write(root.join(p), "x").unwrap();
        }
        let mut entries = entries;
        apply(root, &mut entries, &plan).unwrap();
        let mut paths: Vec<&str> = entries.iter().map(|e| e.info.path.as_str()).collect();
        paths.sort();
        assert_eq!(
            paths,
            vec![
                "usr/lib/fcitx5",
                "usr/lib/fcitx5/libwindinput.so",
                "usr/lib/windinput",
                "usr/lib/windinput/wind_input"
            ]
        );
        assert!(!root.join("usr/lib/x86_64-linux-gnu").exists());
        assert!(root.join("usr/lib/fcitx5/libwindinput.so").exists());
        assert!(root.join("usr/lib/windinput/wind_input").exists());
    }

    #[test]
    fn lib_triplet_subdir_collapses_after_lib_move() {
        // legacy debs put libs in lib/<triplet>; the lib -> usr/lib move runs
        // first and the collapse moves see the post-move coordinates
        let entries = vec![
            e("lib", "dir"),
            e("lib/x86_64-linux-gnu/libfoo.so.1", "file"),
        ];
        let plan = plan(
            &entries.iter().map(|e| e.info.clone()).collect::<Vec<_>>(),
            false,
            false,
            false,
        );
        let froms: Vec<&str> = plan.moves.iter().map(|m| m.from).collect();
        assert_eq!(froms, vec!["lib", "usr/lib/x86_64-linux-gnu"]);

        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        std::fs::create_dir_all(root.join("lib/x86_64-linux-gnu")).unwrap();
        std::fs::write(root.join("lib/x86_64-linux-gnu/libfoo.so.1"), "x").unwrap();
        let mut entries = entries;
        apply(root, &mut entries, &plan).unwrap();
        assert!(root.join("usr/lib/libfoo.so.1").exists());
        assert!(!root.join("usr/lib/x86_64-linux-gnu").exists());
        assert!(entries
            .iter()
            .any(|e| e.info.path == "usr/lib/libfoo.so.1" && e.info.kind == "file"));
    }

    #[test]
    fn keep_multiarch_leaves_triplet_in_place() {
        let entries = vec![i("usr/lib/x86_64-linux-gnu/fcitx5/libwindinput.so", "file")];
        let plan = plan(&entries, false, false, true);
        assert!(plan.moves.is_empty());
    }

    #[test]
    fn pseudo_mode_never_collapses_multiarch() {
        let entries = vec![
            i("usr/lib/i386-linux-gnu/x.so", "file"),
            i("lib/a.so", "file"),
        ];
        let plan = plan(&entries, true, true, false);
        assert!(plan.moves.iter().all(|m| !m.from.contains("linux-gnu")));
    }

    #[test]
    fn multiarch_snippet_matches_move_shape() {
        let entries = vec![i("usr/lib/x86_64-linux-gnu/fcitx5/w.so", "file")];
        let plan = plan(&entries, false, false, false);
        let pi = pkg_install(&plan, false);
        assert_eq!(
            pi.common,
            vec![
                "mkdir -p usr/lib 2> /dev/null; mv usr/lib/x86_64-linux-gnu/* usr/lib; \
                 rm -rf usr/lib/x86_64-linux-gnu"
            ]
        );
    }
}
