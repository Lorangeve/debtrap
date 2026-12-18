//! Arch-side package databases: `/var/lib/pacman`.
//!
//! debtap shells out to `pkgfile`, `pactree` and `pacman -Qi`; debtrap reads
//! the same underlying text databases directly (research doc §3 decision: no
//! libalpm binding). Three artifacts feed dependency translation:
//!
//! - `sync/*.files` - repo file lists (gzip tar of `<pkg>-<ver>/files`),
//!   indexed into `arch-files.tsv` for file-ownership reverse lookup
//!   (refresh with `pacman -Fy`)
//! - `sync/*.db` - repo package metadata, mined for `%PROVIDES%` into
//!   `arch-provides.tsv` (virtual-package resolution)
//! - `local/*/desc` - installed packages, walked to compute the extended
//!   base closure (`extended-base.txt`, debtap's `pactree` over `base`)

use crate::store::Store;
use flate2::read::GzDecoder;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

pub const PACMAN_ROOT: &str = "/var/lib/pacman";

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct ArchIndexReport {
    pub repos: Vec<String>,
    pub files_lines: u64,
    pub provides_lines: u64,
    pub base_closure: Option<u64>,
}

/// `sync` dir containing at least one repo database.
pub fn sync_dir() -> Option<PathBuf> {
    let d = Path::new(PACMAN_ROOT).join("sync");
    has_repo_dbs(&d).then_some(d)
}

fn has_repo_dbs(d: &Path) -> bool {
    fs::read_dir(d)
        .map(|rd| {
            rd.flatten()
                .any(|e| e.path().extension().map(|x| x == "files").unwrap_or(false))
        })
        .unwrap_or(false)
}

pub fn local_dir() -> Option<PathBuf> {
    let d = Path::new(PACMAN_ROOT).join("local");
    d.is_dir().then_some(d)
}

/// Parse the `%KEY%`-style pacman desc/files text into sections.
/// Returns (bare lines before any %KEY%, key -> following lines).
fn parse_pacman_text(text: &str) -> (Vec<String>, BTreeMap<String, Vec<String>>) {
    let mut bare = Vec::new();
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut cur: Option<String> = None;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(key) = line.strip_prefix('%').and_then(|s| s.strip_suffix('%')) {
            cur = Some(key.trim().to_ascii_lowercase());
            map.entry(cur.clone().unwrap()).or_default();
            continue;
        }
        match &cur {
            Some(k) => {
                if !line.is_empty() {
                    map.get_mut(k).unwrap().push(line.to_string());
                }
            }
            None => {
                if !line.is_empty() {
                    bare.push(line.to_string());
                }
            }
        }
    }
    (bare, map)
}

/// Strip version constraints: `glibc>=2.38` / `foo=1:2-3` -> `glibc` / `foo`.
pub fn strip_dep_version(dep: &str) -> String {
    let s = dep.trim();
    match s.find(['<', '>', '=']) {
        Some(i) => s[..i].trim().to_string(),
        None => s.to_string(),
    }
}

/// Normalize a `%PROVIDES%` entry to a lookable name:
/// `so:libfoo.so=3-64` -> `libfoo.so`, `my-virtual=2` -> `my-virtual`.
fn normalize_provide(p: &str) -> Option<String> {
    let s = p.trim();
    if s.is_empty() {
        return None;
    }
    let bare = match s.find(['<', '>', '=']) {
        Some(i) => &s[..i],
        None => s,
    };
    let bare = bare.trim();
    let name = bare.strip_prefix("so:").unwrap_or(bare);
    (!name.is_empty()).then(|| name.to_string())
}

/// Index `sync/*.files` + `sync/*.db` into the debtrap data dir.
/// Returns `Ok(None)` when no pacman sync dir exists (not an Arch system).
pub fn index_repos(store: &Store) -> io::Result<Option<ArchIndexReport>> {
    match sync_dir() {
        Some(d) => index_repos_in(&d, store).map(Some),
        None => Ok(None),
    }
}

/// Index an explicit sync dir (testable form of [`index_repos`]).
pub fn index_repos_in(syncd: &Path, store: &Store) -> io::Result<ArchIndexReport> {
    store.ensure()?;
    let mut report = ArchIndexReport::default();

    let files_out = store.data_dir().join("arch-files.tsv");
    let prov_out = store.data_dir().join("arch-provides.tsv");
    let mut wf = io::BufWriter::new(fs::File::create(&files_out)?);
    let mut wp = io::BufWriter::new(fs::File::create(&prov_out)?);

    let mut repo_paths: Vec<PathBuf> = fs::read_dir(syncd)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .map(|x| x == "files" || x == "db")
                .unwrap_or(false)
        })
        .collect();
    repo_paths.sort();

    for repo in repo_paths {
        let is_files = repo.extension().map(|x| x == "files").unwrap_or(false);
        // repo name = file stem (core.db -> "core"), recorded as a third
        // column so reverse lookups can prefer core/extra/multilib like
        // debtap's pkgfile output
        let repo_name = repo
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        report.repos.push(repo_name.clone());
        report.repos.dedup();
        let mut tar =
            tar::Archive::new(Box::new(GzDecoder::new(fs::File::open(&repo)?)) as Box<dyn Read>);
        for entry in tar.entries()? {
            let mut entry = entry?;
            let path = entry.path()?.to_path_buf();
            // members: <name>-<ver>/files | <name>-<ver>/desc
            let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if is_files && file_name != "files" {
                continue;
            }
            if !is_files && file_name != "desc" {
                continue;
            }
            let mut text = String::new();
            if entry.read_to_string(&mut text).is_err() {
                continue; // skip non-utf8 members
            }
            if is_files {
                let mut lines = text.lines();
                // first line of a files member is the package name
                let Some(name) = lines.next().map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                for line in lines {
                    let p = line.trim_end_matches('\r');
                    if p.is_empty() || p.ends_with('/') {
                        continue; // files only, not directories
                    }
                    writeln!(wf, "{p}\t{name}\t{repo_name}")?;
                    report.files_lines += 1;
                }
            } else {
                let (_, map) = parse_pacman_text(&text);
                let Some(provides) = map.get("provides") else {
                    continue;
                };
                let name = map
                    .get("name")
                    .and_then(|v| v.first())
                    .cloned()
                    .unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                for p in provides {
                    if let Some(prov) = normalize_provide(p) {
                        writeln!(wp, "{prov}\t{name}\t{repo_name}")?;
                        report.provides_lines += 1;
                    }
                }
            }
        }
    }
    wf.flush()?;
    wp.flush()?;

    // best effort: base closure needs a local pacman db (not in sync dir)
    report.base_closure = extended_base_in(
        Path::new(PACMAN_ROOT).join("local").as_path(),
        &store.data_dir(),
    )
    .ok()
    .flatten()
    .map(|p| count_lines(&p).unwrap_or(0));
    Ok(report)
}

fn count_lines(p: &Path) -> io::Result<u64> {
    let f = fs::File::open(p)?;
    Ok(BufReader::new(f).lines().count() as u64)
}

fn store_ensure(data_dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(data_dir)
}

/// Extended base closure (debtap parity): deps of the installed `base`
/// package, closed transitively over the local database - the dependency
/// names every Arch system is guaranteed to have.
/// Returns the path of the written `extended-base.txt`, or None when there
/// is no local pacman db or `base` is not installed.
pub fn extended_base(store: &Store) -> io::Result<Option<PathBuf>> {
    extended_base_in(&Path::new(PACMAN_ROOT).join("local"), &store.data_dir())
}

/// Testable form of [`extended_base`] over an explicit local db dir.
pub fn extended_base_in(locald: &Path, data_dir: &Path) -> io::Result<Option<PathBuf>> {
    if !locald.is_dir() {
        return Ok(None);
    }
    store_ensure(data_dir)?;

    // name -> deps of every installed package
    let mut deps_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for entry in fs::read_dir(locald)?.flatten() {
        let desc = entry.path().join("desc");
        let Ok(text) = fs::read_to_string(&desc) else {
            continue;
        };
        let (_, map) = parse_pacman_text(&text);
        let Some(name) = map.get("name").and_then(|v| v.first()).cloned() else {
            continue;
        };
        let deps = map
            .get("depends")
            .map(|v| v.iter().map(|d| strip_dep_version(d)).collect())
            .unwrap_or_default();
        deps_of.insert(name, deps);
    }

    let Some(base_deps) = deps_of.get("base").cloned() else {
        return Ok(None); // base not installed (containers); skip silently
    };

    // BFS from each direct dependency of base (pactree -lu includes the root)
    let mut closure: BTreeSet<String> = BTreeSet::new();
    let mut queue: std::collections::VecDeque<String> = base_deps.iter().cloned().collect();
    while let Some(n) = queue.pop_front() {
        if !closure.insert(n.clone()) {
            continue;
        }
        if let Some(ds) = deps_of.get(&n) {
            for d in ds {
                if !closure.contains(d) {
                    queue.push_back(d.clone());
                }
            }
        }
    }

    let out = data_dir.join("extended-base.txt");
    let mut w = io::BufWriter::new(fs::File::create(&out)?);
    for n in &closure {
        writeln!(w, "{n}")?;
    }
    w.flush()?;
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacman_text_sections() {
        let text = "%NAME%\nbash\n\n%PROVIDES%\nsh\nbash\n%DEPENDS%\nreadline>=8.2\n";
        let (bare, map) = parse_pacman_text(text);
        assert!(bare.is_empty());
        assert_eq!(map["name"], vec!["bash"]);
        assert_eq!(map["provides"], vec!["sh", "bash"]);
        assert_eq!(map["depends"], vec!["readline>=8.2"]);
    }

    #[test]
    fn strip_and_normalize() {
        assert_eq!(strip_dep_version("glibc>=2.38"), "glibc");
        assert_eq!(strip_dep_version("foo=1:2-3"), "foo");
        assert_eq!(strip_dep_version("plain"), "plain");
        assert_eq!(
            normalize_provide("so:libfoo.so=3-64"),
            Some("libfoo.so".into())
        );
        assert_eq!(normalize_provide("my-virtual=2"), Some("my-virtual".into()));
        assert_eq!(normalize_provide("sh"), Some("sh".into()));
        assert_eq!(normalize_provide(""), None);
    }

    /// Build a mini sync dir (core.files + core.db) and index it.
    #[test]
    fn indexes_files_and_provides() {
        let td = tempfile::tempdir().unwrap();
        let store_dir = td.path().join("store");
        let store = Store::from_dir(&store_dir);
        let syncd = td.path().join("sync");
        fs::create_dir_all(&syncd).unwrap();

        // core.files: bash ships /usr/bin/bash; foo ships /usr/lib/libfoo.so.1
        let mut core_files = Vec::new();
        {
            let mut b = tar::Builder::new(&mut core_files);
            append_member(
                &mut b,
                "bash-5.2-1/files",
                "bash\n/usr/\n/usr/bin/\n/usr/bin/bash\n",
            );
            append_member(&mut b, "foo-1-1/files", "foo\n/usr/lib/libfoo.so.1\n");
            b.finish().unwrap();
        }
        fs::write(syncd.join("core.files"), gz(&core_files)).unwrap();

        // core.db: bash provides sh; jdk provides java-runtime
        let mut core_db = Vec::new();
        {
            let mut b = tar::Builder::new(&mut core_db);
            append_member(&mut b, "bash-5.2-1/desc", "%NAME%\nbash\n%PROVIDES%\nsh\n");
            append_member(
                &mut b,
                "jdk-21-1/desc",
                "%NAME%\njdk-openjdk\n%PROVIDES%\njava-environment=21\nso:libjvm.so=21\n",
            );
            b.finish().unwrap();
        }
        fs::write(syncd.join("core.db"), gz(&core_db)).unwrap();

        let report = index_repos_in(&syncd, &store).unwrap();
        assert_eq!(report.repos, vec!["core"]);
        assert_eq!(report.files_lines, 2);
        assert_eq!(report.provides_lines, 3);

        let ftxt = fs::read_to_string(store.data_dir().join("arch-files.tsv")).unwrap();
        assert!(ftxt.contains("/usr/bin/bash\tbash\tcore\n"));
        assert!(ftxt.contains("/usr/lib/libfoo.so.1\tfoo\tcore\n"));
        assert!(!ftxt.contains("/usr/bin/\n")); // dirs skipped

        let ptxt = fs::read_to_string(store.data_dir().join("arch-provides.tsv")).unwrap();
        assert!(ptxt.contains("sh\tbash\tcore\n"));
        assert!(ptxt.contains("java-environment\tjdk-openjdk\tcore\n"));
        assert!(ptxt.contains("libjvm.so\tjdk-openjdk\tcore\n")); // so: normalized
    }

    #[test]
    fn no_pacman_dir_is_none() {
        let td = tempfile::tempdir().unwrap();
        let store = Store::from_dir(&td.path().join("store"));
        // PACMAN_ROOT is fixed; on dev machines without /var/lib/pacman this
        // is None, otherwise it indexes the real system - both are valid.
        let r = index_repos(&store).unwrap();
        if r.is_some() {
            // real system: just sanity-check outputs exist
            assert!(store.data_dir().join("arch-files.tsv").exists());
        }
    }

    #[test]
    fn extended_base_closure_walks_local_db() {
        let td = tempfile::tempdir().unwrap();
        let data = td.path().join("data");
        let locald = td.path().join("local");
        fs::create_dir_all(locald.join("base-3-1")).unwrap();
        fs::create_dir_all(locald.join("glibc-2.42-1")).unwrap();
        fs::create_dir_all(locald.join("bash-5.3-1")).unwrap();
        fs::write(
            locald.join("base-3-1/desc"),
            "%NAME%\nbase\n%DEPENDS%\nglibc\nbash\n",
        )
        .unwrap();
        fs::write(
            locald.join("glibc-2.42-1/desc"),
            "%NAME%\nglibc\n%DEPENDS%\nlinux-api-headers>=5.1\n",
        )
        .unwrap();
        fs::write(locald.join("bash-5.3-1/desc"), "%NAME%\nbash\n").unwrap();

        let out = extended_base_in(&locald, &data).unwrap().unwrap();
        let text = fs::read_to_string(out).unwrap();
        let names: Vec<&str> = text.lines().collect();
        // base's deps + their transitive deps; base itself excluded
        assert_eq!(names.len(), 3);
        assert!(text.contains("glibc\n"));
        assert!(text.contains("bash\n"));
        assert!(text.contains("linux-api-headers\n"));
        assert!(!text.contains("base"));
    }

    #[test]
    fn extended_base_missing_local_is_none() {
        let td = tempfile::tempdir().unwrap();
        let r = extended_base_in(&td.path().join("nope"), &td.path().join("data")).unwrap();
        assert!(r.is_none());
    }

    fn gz(data: &[u8]) -> Vec<u8> {
        let mut w = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        w.write_all(data).unwrap();
        w.finish().unwrap()
    }

    fn append_member(b: &mut tar::Builder<&mut Vec<u8>>, path: &str, content: &str) {
        let mut h = tar::Header::new_gnu();
        h.set_size(content.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, path, content.as_bytes()).unwrap();
    }
}
