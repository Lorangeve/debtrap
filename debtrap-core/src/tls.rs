//! Detection of TLS libraries bundled inside a .deb payload.
//!
//! Motivation: Debian-built shared TLS libraries carry distro-specific
//! compiled-in paths. Debian's OpenSSL is built with OPENSSLDIR=/usr/lib/ssl,
//! where the openssl package ships `cert.pem -> /etc/ssl/certs/...` symlinks.
//! Arch has no /usr/lib/ssl at all (its openssl uses /etc/ssl), so a bundled
//! Debian-built libssl/libcrypto cannot find the trust store and every HTTPS
//! request fails with certificate errors - the classic "converted app has no
//! network" symptom on debtap/debtrap installs.
//!
//! Remediation on Arch: run the app with
//! `SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt` and
//! `SSL_CERT_DIR=/etc/ssl/certs` (or provide the /usr/lib/ssl symlink).

use crate::deb::{EntryInfo, ExtractedEntry};
use serde::Serialize;
use std::path::Path;

/// Where Arch keeps the system trust store.
pub const ARCH_CERT_FILE: &str = "/etc/ssl/certs/ca-certificates.crt";
pub const ARCH_CERT_DIR: &str = "/etc/ssl/certs";

/// Debian's compiled-in OpenSSL trust-store directory (missing on Arch).
pub const DEBIAN_OPENSSLDIR: &str = "/usr/lib/ssl";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TlsKind {
    /// libssl.so* / libcrypto.so*: Debian-built OpenSSL, OPENSSLDIR=/usr/lib/ssl
    Openssl,
    /// libnss3.so & friends: needs libnssckbi.so (root store) beside it
    Nss,
}

/// How sure we are the bundled OpenSSL trust store is broken on Arch.
/// Derived at convert time from the compiled-in OPENSSLDIR banner
/// (research doc §8: bundled TLS != automatically broken - e.g. Tor's
/// self-built libcrypto with its own prefix, or NSS with its own root
/// store, are usually fine).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// OPENSSLDIR=/usr/lib/ssl (Debian build): the path never exists on Arch,
    /// HTTPS will break unless the app is run with SSL_CERT_FILE/DIR.
    High,
    /// Compiled-in path matches the Arch layout (/etc/ssl...): fine as-is.
    Ok,
    /// Non-Debian custom prefix or no banner: may or may not matter.
    Info,
}

impl TlsKind {
    pub fn label(self) -> &'static str {
        match self {
            TlsKind::Openssl => "openssl",
            TlsKind::Nss => "nss",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    /// Path inside the package, e.g. "opt/app/lib/libssl.so.1.1"
    pub path: String,
    pub kind: TlsKind,
    /// Compiled-in OPENSSLDIR read from the libcrypto/libssl image
    /// (convert-time only; None when unknown).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub openssldir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity: Option<Severity>,
}

impl Finding {
    pub fn kind_label(&self) -> &'static str {
        self.kind.label()
    }
}

const OPENSSL_PREFIXES: &[&str] = &["libssl.so", "libcrypto.so"];
const NSS_BASENAMES: &[&str] = &[
    "libnss3.so",
    "libssl3.so",
    "libsmime3.so",
    "libsoftokn3.so",
    "libnssckbi.so",
    "nssckbi.so",
];

/// OpenSSL sonames are exactly `libssl.so` / `libcrypto.so` plus an optional
/// numeric suffix (`.3`, `.1.1`). This rejects lookalikes such as
/// `libssl.so.3.html` or `libssl2.so`.
fn is_openssl_soname(base: &str) -> bool {
    for prefix in OPENSSL_PREFIXES {
        if let Some(rest) = base.strip_prefix(prefix) {
            if rest.is_empty() {
                return true;
            }
            if let Some(num) = rest.strip_prefix('.') {
                return !num.is_empty() && num.chars().all(|c| c.is_ascii_digit() || c == '.');
            }
        }
    }
    false
}

fn classify_basename(base: &str) -> Option<TlsKind> {
    if is_openssl_soname(base) {
        return Some(TlsKind::Openssl);
    }
    if NSS_BASENAMES.contains(&base) {
        return Some(TlsKind::Nss);
    }
    None
}

/// Scan entry infos (path + kind) for bundled TLS libraries.
///
/// Only regular files are considered: a `libssl.so -> libssl.so.1.1` symlink
/// is skipped because the real soname file is reported on its own.
/// Banner/severity fields are only filled by [`scan_details`].
pub fn scan_entries<'a, I>(entries: I) -> Vec<Finding>
where
    I: IntoIterator<Item = &'a EntryInfo>,
{
    let mut out: Vec<Finding> = entries
        .into_iter()
        .filter(|e| e.kind == "file")
        .filter_map(|e| {
            let base = e.path.rsplit('/').next().unwrap_or(&e.path);
            classify_basename(base).map(|kind| Finding {
                path: e.path.clone(),
                kind,
                openssldir: None,
                severity: None,
            })
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// Convenience wrapper over [`scan_entries`] for extracted payloads.
pub fn scan(entries: &[ExtractedEntry]) -> Vec<Finding> {
    scan_entries(entries.iter().map(|e| &e.info))
}

/// Read the compiled-in OPENSSLDIR from an OpenSSL binary image by scanning
/// for its build banner (`OPENSSLDIR: "/path"`). Works without executing the
/// binary and regardless of ELF section layout.
pub fn openssldir_from_image(data: &[u8]) -> Option<String> {
    const NEEDLE: &[u8] = b"OPENSSLDIR: \"";
    let mut search_from = 0usize;
    while search_from + NEEDLE.len() <= data.len() {
        let rel = find_sub(&data[search_from..], NEEDLE)?;
        let start = search_from + rel + NEEDLE.len();
        let end = data[start..].iter().position(|&b| b == b'"')? + start;
        match std::str::from_utf8(&data[start..end]) {
            Ok(s) if !s.is_empty() => return Some(s.to_string()),
            _ => search_from = end.max(start + 1),
        }
    }
    None
}

fn find_sub(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Files larger than this are not searched for the banner (defensive cap;
/// real libcrypto images are a few MiB).
const BANNER_SCAN_CAP: u64 = 64 * 1024 * 1024;

/// [`scan`] enriched with compiled-in OPENSSLDIR + severity for OpenSSL
/// findings (convert-time: files are on disk). Sets `severity` for every
/// finding; NSS findings always get `Info`.
pub fn scan_details(root: &Path, entries: &[ExtractedEntry]) -> Vec<Finding> {
    let mut out = scan(entries);
    for f in out.iter_mut() {
        if f.kind != TlsKind::Openssl {
            f.severity = Some(Severity::Info);
            continue;
        }
        f.severity = Some(Severity::Info);
        let full = root.join(&f.path);
        let Ok(meta) = std::fs::metadata(&full) else {
            continue;
        };
        if !meta.is_file() || meta.len() > BANNER_SCAN_CAP {
            continue;
        }
        if let Ok(data) = std::fs::read(&full) {
            if let Some(dir) = openssldir_from_image(&data) {
                f.severity = Some(match dir.as_str() {
                    DEBIAN_OPENSSLDIR => Severity::High,
                    s if s == "/etc/ssl" || s.starts_with("/etc/ssl/") => Severity::Ok,
                    _ => Severity::Info,
                });
                f.openssldir = Some(dir);
            }
        }
    }
    out
}

/// Does the payload ship NSS's root store (libnssckbi.so / nssckbi.so)?
/// Bundled NSS libraries with their own root store are usually fine.
pub fn has_bundled_nss_root_entries<'a, I>(entries: I) -> bool
where
    I: IntoIterator<Item = &'a EntryInfo>,
{
    entries.into_iter().filter(|e| e.kind == "file").any(|e| {
        let base = e.path.rsplit('/').next().unwrap_or("");
        base == "nssckbi.so" || base == "libnssckbi.so"
    })
}

/// [`has_bundled_nss_root_entries`] over an extracted payload.
pub fn has_bundled_nss_root(entries: &[ExtractedEntry]) -> bool {
    has_bundled_nss_root_entries(entries.iter().map(|e| &e.info))
}

const MAX_LISTED: usize = 8;

/// The plain note lines shown to the user after install (the body of the
/// standalone hook, and merged into the converted maintainer scripts'
/// post_install when one exists).
pub fn note_text(findings: &[Finding], has_nss_root: bool) -> String {
    let mut body = String::new();
    body.push_str(
        "==> debtrap note: this package bundles its own TLS libraries:
",
    );
    for f in findings.iter().take(MAX_LISTED) {
        body.push_str(&format!("      {} ({})\n", f.path, f.kind_label()));
    }
    if findings.len() > MAX_LISTED {
        body.push_str(&format!(
            "      ... and {} more\n",
            findings.len() - MAX_LISTED
        ));
    }

    let has_openssl = findings.iter().any(|f| f.kind == TlsKind::Openssl);
    let has_nss = findings.iter().any(|f| f.kind == TlsKind::Nss);
    if has_openssl {
        // worst-case severity across the bundled OpenSSL images
        fn rank(s: Severity) -> u8 {
            match s {
                Severity::High => 2,
                Severity::Info => 1,
                Severity::Ok => 0,
            }
        }
        let worst = findings
            .iter()
            .filter(|f| f.kind == TlsKind::Openssl)
            .map(|f| f.severity.unwrap_or(Severity::Info))
            .max_by_key(|s| rank(*s))
            .unwrap_or(Severity::Info);
        match worst {
            Severity::High => body.push_str(&format!(
                "    The bundled OpenSSL is a Debian build with the compiled-in
    trust-store path OPENSSLDIR={}. That path does not exist on Arch
    (its openssl uses /etc/ssl), so HTTPS will fail with certificate
    errors. Run the app with:
    SSL_CERT_FILE={} SSL_CERT_DIR={} <app>
    (or create the /usr/lib/ssl symlink pointing to /etc/ssl).
",
                DEBIAN_OPENSSLDIR, ARCH_CERT_FILE, ARCH_CERT_DIR
            )),
            Severity::Ok => body.push_str(
                "    The bundled OpenSSL embeds an Arch-compatible trust-store path
    (/etc/ssl) and should work as-is.
",
            ),
            Severity::Info => body.push_str(&format!(
                "    The bundled OpenSSL embeds a compiled-in trust-store path (Debian
    builds use OPENSSLDIR={}; other vendors embed their own prefix).
    If that path does not exist on this system, HTTPS may fail with
    certificate errors. If the app reports network or SSL errors,
    run it with:
    SSL_CERT_FILE={} SSL_CERT_DIR={} <app>
",
                DEBIAN_OPENSSLDIR, ARCH_CERT_FILE, ARCH_CERT_DIR
            )),
        }
    }
    if has_nss {
        if has_nss_root {
            body.push_str(
                "    The bundled NSS libraries ship their own root store (nssckbi.so)\n\
                 \x20   and usually work as-is.\n",
            );
        } else {
            body.push_str(
                "    The bundled NSS libraries (libnss3.so) have no bundled root store\n\
                 \x20   (libnssckbi.so); certificate verification may fail. Installing\n\
                 \x20   the system 'nss' package (via a translated dependency) is the\n\
                 \x20   proper fix.\n",
            );
        }
    }
    body
}

/// Generate a pacman `.INSTALL` that surfaces remediation advice after
/// install. pacman prints post_install() output to the user, which is exactly
/// where a converted package can explain its own caveats.
pub fn install_hook(findings: &[Finding], has_nss_root: bool) -> String {
    let body = note_text(findings, has_nss_root);
    format!(
        "#!/bin/sh\n\
         # Generated by debtrap: bundled TLS libraries were detected in this package.\n\
         \n\
         post_install() {{\n\
         \x20 cat <<'EOF'\n\
         {body}\
         EOF\n\
         }}\n\
         \n\
         post_upgrade() {{\n\
         \x20 post_install\n\
         }}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deb::EntryInfo;

    fn e(path: &str, kind: &str) -> EntryInfo {
        EntryInfo {
            path: path.to_string(),
            kind: kind.to_string(),
            size: 0,
            target: None,
        }
    }

    #[test]
    fn flags_bundled_openssl() {
        let entries = vec![
            e("opt/app/lib/libssl.so.1.1", "file"),
            e("opt/app/bin/app", "file"),
        ];
        let f = scan_entries(&entries);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].kind, TlsKind::Openssl);
        assert_eq!(f[0].path, "opt/app/lib/libssl.so.1.1");
        assert_eq!(f[0].kind_label(), "openssl");
    }

    #[test]
    fn flags_libcrypto_and_nss() {
        let entries = vec![
            e("usr/lib/x86_64-linux-gnu/libcrypto.so.3", "file"),
            e("opt/QQ/libnss3.so", "file"),
        ];
        let f = scan_entries(&entries);
        assert_eq!(f.len(), 2);
        assert!(f.iter().any(|x| x.kind == TlsKind::Openssl));
        assert!(f.iter().any(|x| x.kind == TlsKind::Nss));
    }

    #[test]
    fn ignores_dirs_symlinks_and_lookalikes() {
        let entries = vec![
            e("opt/app/lib", "dir"),
            e("opt/app/lib/libssl.so", "symlink"),
            e("opt/app/lib/libssl2.so", "file"),
            e("usr/share/doc/lib/libssl.so.3.html", "file"),
            e("opt/app/lib/libnssutil3.so", "file"),
            e("opt/app/lib/libssl_extra.so", "file"),
        ];
        assert!(scan_entries(&entries).is_empty());
    }

    #[test]
    fn results_are_sorted() {
        let entries = vec![
            e("usr/lib/libcrypto.so.1.1", "file"),
            e("opt/a/libssl.so.1.1", "file"),
        ];
        let f = scan_entries(&entries);
        assert_eq!(f[0].path, "opt/a/libssl.so.1.1");
        assert_eq!(f[1].path, "usr/lib/libcrypto.so.1.1");
    }

    #[test]
    fn nss_root_detection() {
        let with_root = vec![
            e("opt/app/lib/libnss3.so", "file"),
            e("opt/app/lib/nssckbi.so", "file"),
        ];
        assert!(has_bundled_nss_root_entries(&with_root));
        let without_root = vec![e("opt/app/lib/libnss3.so", "file")];
        assert!(!has_bundled_nss_root_entries(&without_root));
    }

    #[test]
    fn install_hook_mentions_cert_paths_and_findings() {
        let entries = vec![e("opt/app/lib/libssl.so.1.1", "file")];
        let findings = scan_entries(&entries);
        let hook = install_hook(&findings, false);
        assert!(hook.starts_with("#!/bin/sh"));
        assert!(hook.contains("post_install()"));
        assert!(hook.contains("post_upgrade()"));
        assert!(hook.contains("SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt"));
        assert!(hook.contains("SSL_CERT_DIR=/etc/ssl/certs"));
        assert!(hook.contains("opt/app/lib/libssl.so.1.1 (openssl)"));
        assert!(hook.contains("/usr/lib/ssl"));
    }

    #[test]
    fn install_hook_nss_variants() {
        let with_root = vec![
            e("opt/app/lib/libnss3.so", "file"),
            e("opt/app/lib/nssckbi.so", "file"),
        ];
        let hook = install_hook(&scan_entries(&with_root), true);
        assert!(hook.contains("root store (nssckbi.so)"));

        let without_root = vec![e("opt/app/lib/libnss3.so", "file")];
        let hook = install_hook(&scan_entries(&without_root), false);
        assert!(hook.contains("no bundled root store"));
    }

    #[test]
    fn banner_extraction() {
        let mut img = vec![0x7f, b'E', b'L', b'F'];
        img.extend_from_slice(b"\0padding\0");
        img.extend_from_slice(b"OPENSSLDIR: \"/usr/lib/ssl\"\0ENGINESDIR: \"/x\"\0");
        assert_eq!(openssldir_from_image(&img), Some("/usr/lib/ssl".into()));

        // Tor Project self-built OpenSSL (research doc §8 example)
        let mut img2 = b"garbage".to_vec();
        img2.extend_from_slice(b"OPENSSLDIR: \"/var/tmp/dist/openssl/ssl\"\0");
        assert_eq!(
            openssldir_from_image(&img2),
            Some("/var/tmp/dist/openssl/ssl".into())
        );

        assert_eq!(openssldir_from_image(b"no banner here"), None);
        // unterminated quote must not loop forever
        let mut img3 = b"x".to_vec();
        img3.extend_from_slice(b"OPENSSLDIR: \"/unterminated");
        assert_eq!(openssldir_from_image(&img3), None);
    }

    fn extracted(root: &std::path::Path, path: &str, content: &[u8]) -> ExtractedEntry {
        use md5::Digest as _;
        let full = root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(&full, content).unwrap();
        let mut h = md5::Md5::new();
        h.update(content);
        let mut s = sha2::Sha256::new();
        s.update(content);
        ExtractedEntry {
            info: EntryInfo {
                path: path.to_string(),
                kind: "file".to_string(),
                size: content.len() as u64,
                target: None,
            },
            mode: 0o755,
            mtime: 0,
            md5: crate::deb::hex(&h.finalize()),
            sha256: crate::deb::hex(&s.finalize()),
        }
    }

    #[test]
    fn scan_details_severity_from_banner() {
        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        let debian = extracted(
            root,
            "opt/a/libcrypto.so.3",
            b"\x7fELFxxxxOPENSSLDIR: \"/usr/lib/ssl\"\0",
        );
        let tor = extracted(
            root,
            "opt/b/libcrypto.so.3",
            b"\x7fELFyyyyOPENSSLDIR: \"/var/tmp/dist/openssl/ssl\"\0",
        );
        let archish = extracted(
            root,
            "opt/c/libcrypto.so.3",
            b"\x7fELFzzzzOPENSSLDIR: \"/etc/ssl\"\0",
        );
        let entries = vec![debian, tor, archish];
        let f = scan_details(root, &entries);
        assert_eq!(f.len(), 3);
        let by_path = |p: &str| f.iter().find(|x| x.path == p).unwrap();
        assert_eq!(
            by_path("opt/a/libcrypto.so.3").severity,
            Some(Severity::High)
        );
        assert_eq!(
            by_path("opt/a/libcrypto.so.3").openssldir,
            Some("/usr/lib/ssl".into())
        );
        assert_eq!(
            by_path("opt/b/libcrypto.so.3").severity,
            Some(Severity::Info)
        );
        assert_eq!(by_path("opt/c/libcrypto.so.3").severity, Some(Severity::Ok));

        // install hook tailors the message to the worst severity
        let hook = install_hook(&f, false);
        assert!(hook.contains("That path does not exist on Arch"));
    }

    #[test]
    fn scan_details_ok_and_high_wording() {
        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        let archish = vec![extracted(
            root,
            "opt/libcrypto.so.3",
            b"\x7fELFOPENSSLDIR: \"/etc/ssl\"\0",
        )];
        let hook = install_hook(&scan_details(root, &archish), false);
        assert!(hook.contains("Arch-compatible trust-store path"));

        let none = vec![extracted(root, "opt/libcrypto.so.3", b"\x7fELFno banner")];
        let hook = install_hook(&scan_details(root, &none), false);
        assert!(hook.contains("may fail with"));
    }
}
