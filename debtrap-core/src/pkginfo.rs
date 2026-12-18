use crate::control::Control;
use crate::deb::ExtractedEntry;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn clean_pkgname(name: &str) -> String {
    let lower = name.to_lowercase();
    let mut out: String = lower
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    while out.contains("--") {
        out = out.replace("--", "-");
    }
    out.trim_matches('-').to_string()
}

/// P0 version cleaning: drop epoch and debian revision. pacman's pkgver
/// allows only [A-Za-z0-9.+_] (the single '-' is the pkgrel separator), so
/// +/~ and any leftover '-' map to '.', as debtap's `sed s'/-/./'` does.
pub fn clean_pkgver(ver: &str) -> String {
    let upstream = match ver.rsplit_once('-') {
        Some((u, _)) => u,
        None => ver,
    };
    let upstream = match upstream.split_once(':') {
        Some((_, r)) => r,
        None => upstream,
    };
    let mut s: String = upstream
        .chars()
        .map(|c| if matches!(c, '~' | '+' | '-') { '.' } else { c })
        .collect();
    while s.contains("..") {
        s = s.replace("..", ".");
    }
    let s = s.trim_matches('.');
    format!("{s}-1")
}

pub fn arch_of(a: &str) -> String {
    match a.trim().to_lowercase().as_str() {
        "amd64" => "x86_64".into(),
        "i386" => "i686".into(),
        "armhf" => "armv7h".into(),
        "arm64" => "aarch64".into(),
        "all" | "any" => "any".into(),
        other => other.to_string(),
    }
}

#[derive(Debug, Clone)]
pub struct PkgIdentity {
    pub name: String,
    pub ver: String,
    pub arch: String,
}

pub fn identity(control: &Control) -> Option<PkgIdentity> {
    let name = clean_pkgname(control.get_ci("Package")?);
    let ver = clean_pkgver(control.get_ci("Version")?);
    let arch = arch_of(control.get_ci("Architecture").unwrap_or("amd64"));
    Some(PkgIdentity { name, ver, arch })
}

fn installed_size(entries: &[ExtractedEntry]) -> u64 {
    entries
        .iter()
        .filter(|e| e.info.kind == "file")
        .map(|e| e.info.size)
        .sum()
}

/// All inter-package relations rendered into .PKGINFO. Names must already be
/// Arch-side (translated by the caller). debtap writes singular .PKGINFO
/// keys (`depend`, `conflict`, ...) - one line per name, pacman's native
/// shape.
#[derive(Debug, Default, Clone)]
pub struct Relations {
    pub depends: Vec<String>,
    /// Conflicts + Breaks
    pub conflicts: Vec<String>,
    pub provides: Vec<String>,
    pub replaces: Vec<String>,
    /// Recommends + Suggests, translated and not already in depends
    pub optdepends: Vec<String>,
}

impl Relations {
    pub fn is_empty(&self) -> bool {
        self.depends.is_empty()
            && self.conflicts.is_empty()
            && self.provides.is_empty()
            && self.replaces.is_empty()
            && self.optdepends.is_empty()
    }
}

/// Values that interactive mode (or config) can override in .PKGINFO.
#[derive(Debug, Clone)]
pub struct RenderOpts {
    /// `packager = ` line; debtap -q writes "Unknown Packager"
    pub packager: String,
    /// PKGBUILD `# Maintainer:`/`# Contributor:` comment value (empty in
    /// quiet mode, the packager name in interactive mode)
    pub header_packager: String,
    /// `license = ` lines; debtap -q writes a single "custom"
    pub license: Vec<String>,
}

impl Default for RenderOpts {
    fn default() -> Self {
        RenderOpts {
            packager: "Unknown Packager".to_string(),
            header_packager: String::new(),
            license: vec!["custom".to_string()],
        }
    }
}

/// Like [`render`] but also emits the relation lines (one per name).
pub fn render_with_relations(
    control: &Control,
    entries: &[ExtractedEntry],
    conffiles: &[String],
    rel: &Relations,
) -> String {
    render_with_relations_opts(control, entries, conffiles, rel, &RenderOpts::default())
}

/// [`render_with_relations`] with interactive overrides.
pub fn render_with_relations_opts(
    control: &Control,
    entries: &[ExtractedEntry],
    conffiles: &[String],
    rel: &Relations,
    opts: &RenderOpts,
) -> String {
    let mut base = render_opts(control, entries, conffiles, opts);
    for d in &rel.depends {
        base.push_str(&format!("depend = {d}\n"));
    }
    for p in &rel.provides {
        base.push_str(&format!("provides = {p}\n"));
    }
    for c in &rel.conflicts {
        base.push_str(&format!("conflict = {c}\n"));
    }
    for r in &rel.replaces {
        base.push_str(&format!("replaces = {r}\n"));
    }
    // debtap writes bare optdepend lines (no description) after the relations
    for o in &rel.optdepends {
        base.push_str(&format!("optdepend = {o}\n"));
    }
    base
}

pub fn render(control: &Control, entries: &[ExtractedEntry], conffiles: &[String]) -> String {
    render_opts(control, entries, conffiles, &RenderOpts::default())
}

pub fn render_opts(
    control: &Control,
    entries: &[ExtractedEntry],
    conffiles: &[String],
    opts: &RenderOpts,
) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let name = clean_pkgname(control.get_ci("Package").unwrap_or("unknown"));
    let mut s = String::new();
    s.push_str(&format!("pkgname = {name}\n"));
    s.push_str(&format!(
        "pkgver = {}\n",
        clean_pkgver(control.get_ci("Version").unwrap_or("0"))
    ));
    s.push_str(&format!(
        "pkgdesc = {}\n",
        control.get_ci("Description").unwrap_or("")
    ));
    if let Some(h) = control.get_ci("Homepage") {
        s.push_str(&format!("url = {h}\n"));
    }
    s.push_str(&format!("builddate = {now}\n"));
    s.push_str(&format!("packager = {}\n", opts.packager));
    s.push_str(&format!(
        "arch = {}\n",
        arch_of(control.get_ci("Architecture").unwrap_or("amd64"))
    ));
    s.push_str(&format!("size = {}\n", installed_size(entries)));
    for l in &opts.license {
        s.push_str(&format!("license = {l}\n"));
    }
    for c in conffiles {
        let p = c.trim_start_matches('/');
        s.push_str(&format!("backup = {p}\n"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::clean_pkgver;

    #[test]
    fn drops_epoch_and_single_debian_revision() {
        assert_eq!(clean_pkgver("2.10-3"), "2.10-1");
        assert_eq!(clean_pkgver("1:2.0.1-1"), "2.0.1-1");
    }

    #[test]
    fn keeps_extra_upstream_segments_pacman_legal() {
        // Debian upstream may itself contain '-'; pacman's pkgver may not.
        assert_eq!(clean_pkgver("2.0.1-20260828-1"), "2.0.1.20260828-1");
        assert_eq!(clean_pkgver("2.0~rc1-1"), "2.0.rc1-1");
    }
}
