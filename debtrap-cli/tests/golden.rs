//! Golden end-to-end tests (research doc §5 risk guard): convert real
//! Debian packages and diff the generated .PKGINFO against checked-in
//! golden files. Volatile fields (builddate, size) are normalised.
//!
//! The original plan was to diff against bash debtap itself, but that
//! needs root + pacman; recorded goldens give the same regression guard
//! without the privilege requirement. Update with `just golden-update`.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const DEB: &str = "hello_2.10-3_amd64.deb";

fn workspace_root() -> PathBuf {
    // CARGO_MANIFEST_DIR = <root>/debtrap-cli
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn deb_path() -> PathBuf {
    workspace_root().join(".tmp-test").join(DEB)
}

/// Run `debtrap convert <deb> -o <dir>` and return the built package path.
fn convert_to(dir: &Path, extra: &[&str]) -> PathBuf {
    let bin = workspace_root()
        .join("target")
        .join(if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        })
        .join("debtrap");
    let out = Command::new(&bin)
        .args([
            "convert",
            deb_path().to_str().unwrap(),
            "-o",
            dir.to_str().unwrap(),
        ])
        .args(extra)
        .output()
        .expect("run debtrap");
    assert!(
        out.status.success(),
        "convert failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let pkg = dir.join("hello-2.10-1-x86_64.pkg.tar.zst");
    assert!(pkg.exists(), "package missing after convert");
    pkg
}

/// Extract a member's bytes from a zstd-compressed .pkg.tar.zst.
fn member(pkg: &Path, name: &str) -> Option<String> {
    let f = std::fs::File::open(pkg).ok()?;
    let dec = zstd::stream::read::Decoder::new(f).ok()?;
    let mut ar = tar::Archive::new(dec);
    for entry in ar.entries().ok()? {
        let mut e = entry.ok()?;
        if e.path().ok()?.to_string_lossy() == name {
            let mut s = String::new();
            e.read_to_string(&mut s).ok()?;
            return Some(s);
        }
    }
    None
}

/// Normalise volatile fields so the golden diff is stable across runs.
fn normalise(pkginfo: &str) -> String {
    pkginfo
        .lines()
        .map(|l| {
            if l.starts_with("builddate = ") {
                "builddate = <time>"
            } else if l.starts_with("size = ") {
                "size = <size>"
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

fn compare_golden(actual: &str, golden_rel: &str, update: bool) {
    let golden_path = workspace_root()
        .join("debtrap-cli")
        .join("tests")
        .join("golden")
        .join(golden_rel);
    let norm = normalise(actual);
    if update {
        std::fs::create_dir_all(golden_path.parent().unwrap()).unwrap();
        std::fs::write(&golden_path, &norm).unwrap();
        return;
    }
    let golden = std::fs::read_to_string(&golden_path)
        .unwrap_or_else(|e| panic!("golden missing (run `just golden-update`): {e}"));
    assert_eq!(norm, golden, "golden drift for {golden_rel}");
}

#[test]
fn golden_hello_pkginfo() {
    let deb = deb_path();
    if !deb.exists() {
        eprintln!("skipping: {DEB} not present (run `just demo` to fetch it)");
        return;
    }
    let td = tempfile::tempdir().unwrap();
    let pkg = convert_to(td.path(), &[]);
    let pkginfo = member(&pkg, ".PKGINFO").expect("no .PKGINFO in package");
    compare_golden(
        &pkginfo,
        "hello.PKGINFO",
        std::env::var("GOLDEN_UPDATE").is_ok(),
    );
}

#[test]
fn golden_hello_wipeout_matches_plain() {
    let deb = deb_path();
    if !deb.exists() {
        return;
    }
    let td = tempfile::tempdir().unwrap();
    let pkg = convert_to(td.path(), &["-w"]);
    let pkginfo = member(&pkg, ".PKGINFO").expect("no .PKGINFO");
    // hello has a single unversioned dep after wipeout; check the VALUE
    // part (after "depend = ") for constraint operators
    let with_w = pkginfo
        .lines()
        .filter_map(|l| l.strip_prefix("depend = "))
        .collect::<Vec<_>>();
    assert!(with_w.iter().all(|v| !v.contains(['>', '<', '='])));
}
