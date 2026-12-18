//! P1 step 1: static Debian -> Arch dependency name translation.
//!
//! The full engine (§4 of the research doc) adds file-ownership reverse
//! lookup, fuzzy matching and an ELF fallback. This module implements the
//! foundation: parse a Debian dependency field, strip constraints/alternatives
//! noise, and map known library names to their Arch counterparts via a
//! data-driven table. Unmappable names are NOT copied verbatim (a wrong name
//! makes `pacman -U` fail with "target not found"); they are reported back to
//! the caller, which surfaces them as warnings.

/// Exact Debian -> Arch mappings. Confident entries only: a wrong mapping is
/// worse than a reported gap.
static TABLE: &[(&str, &str)] = &[
    // toolchain / base runtime
    ("libc6", "glibc"),
    ("libgcc-s1", "gcc-libs"),
    ("libstdc++6", "gcc-libs"),
    ("zlib1g", "zlib"),
    ("libexpat1", "expat"),
    ("libbz2-1.0", "bzip2"),
    ("liblzma5", "xz"),
    ("libzstd1", "zstd"),
    ("libffi8", "libffi"),
    ("libffi7", "libffi"),
    ("libpcre3", "pcre"),
    ("libuuid1", "libutil-linux"),
    // glib / gtk stack
    ("libglib2.0-0", "glib2"),
    ("libgtk-3-0", "gtk3"),
    ("libgdk-pixbuf-2.0-0", "gdk-pixbuf2"),
    ("libcairo2", "cairo"),
    ("libpango-1.0-0", "pango"),
    ("libpangocairo-1.0-0", "pango"),
    ("libpangoft2-1.0-0", "pango"),
    ("libatspi2.0-0", "at-spi2-core"),
    // X11 / wayland
    ("libx11-6", "libx11"),
    ("libxcb1", "libxcb"),
    ("libxext6", "libxext"),
    ("libxrender1", "libxrender"),
    ("libxi6", "libxi"),
    ("libxrandr2", "libxrandr"),
    ("libxfixes3", "libxfixes"),
    ("libxcursor1", "libxcursor"),
    ("libxcomposite1", "libxcomposite"),
    ("libxdamage1", "libxdamage"),
    ("libxinerama1", "libxinerama"),
    ("libxkbcommon0", "libxkbcommon"),
    ("libwayland-client0", "wayland"),
    ("libwayland-cursor0", "wayland"),
    ("libwayland-egl1", "wayland"),
    ("libdrm2", "libdrm"),
    ("libgbm1", "mesa"),
    ("libgl1", "mesa"),
    ("libegl1", "mesa"),
    ("libgles2", "mesa"),
    // crypto / network / desktop integration
    ("libssl3", "openssl"),
    ("libnss3", "nss"),
    ("libnspr4", "nspr"),
    ("libsecret-1-0", "libsecret"),
    ("libnotify4", "libnotify"),
    ("libxss1", "libxss"),
    ("libxtst6", "libxtst"),
    ("libappindicator3-1", "libappindicator-gtk3"),
    ("libayatana-appindicator3-1", "libayatana-appindicator"),
    // -dev names debs still declare at runtime; Arch ships headers with the lib
    ("libayatana-appindicator3-dev", "libayatana-appindicator"),
    ("libkeybinder-3.0-0", "libkeybinder3"),
    ("libkeybinder-3.0-dev", "libkeybinder3"),
    ("libdbus-1-3", "dbus"),
    ("libdbus-glib-1-2", "dbus-glib"),
    ("libcurl4", "curl"),
    // same-name tools that exist identically on Arch
    ("xdg-utils", "xdg-utils"),
    ("ffmpeg", "ffmpeg"),
    ("libasound2", "alsa-lib"),
    ("libpulse0", "libpulse"),
    // misc runtime
    ("libxml2", "libxml2"),
    ("libtinfo6", "ncurses"),
    ("libncurses6", "ncurses"),
    ("libreadline8", "readline"),
    ("libfuse2", "fuse2"),
    ("libldap-2.5-0", "libldap"),
    ("libsasl2-2", "cyrus-sasl"),
    ("libudev1", "systemd-libs"),
    ("libsystemd0", "systemd-libs"),
    // gtkmm family: Debian soname-suffixed names; Arch names are the AUR
    // packages gtkmm (GTK2, ships libgtkmm-2.4 + libgdkmm-2.4) / gtkmm3
    ("libgtkmm-2.4-1v5", "gtkmm"),
    ("libgtkmm-2.4-1", "gtkmm"),
    ("libgtkmm-2.4-dev", "gtkmm"),
    ("libgdkmm-2.4-1v5", "gtkmm"),
    ("libgdkmm-2.4-1", "gtkmm"),
    ("libgtkmm-3.0-1v5", "gtkmm3"),
    ("libgtkmm-3.0-1", "gtkmm3"),
    ("libgtkmm-3.0-dev", "gtkmm3"),
    ("libgdkmm-3.0-1v5", "gtkmm3"),
    ("libgdkmm-3.0-1", "gtkmm3"),
];

/// Map one bare Debian package name to its Arch counterpart, or None.
/// Ubuntu noble's 64-bit time_t transition renames (libasound2t64, ...) are
/// handled by retrying without the "t64" suffix.
pub fn arch_name(deb_name: &str) -> Option<&'static str> {
    let name = deb_name.trim();
    if let Some((_, arch)) = TABLE.iter().find(|(d, _)| *d == name) {
        return Some(arch);
    }
    // soname families that only differ by upstream version: libicu72 -> icu
    if let Some(ver) = name.strip_prefix("libicu") {
        if !ver.is_empty() && ver.bytes().all(|b| b.is_ascii_digit()) {
            return Some("icu");
        }
    }
    if let Some(base) = name.strip_suffix("t64") {
        if let Some((_, arch)) = TABLE.iter().find(|(d, _)| *d == base) {
            return Some(arch);
        }
    }
    None
}

/// Result of translating one dependency field.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DepTranslate {
    /// Arch package names to put into .PKGINFO `depends = ` lines.
    pub depends: Vec<String>,
    /// Original Debian names that had no mapping (caller should warn).
    pub unmapped: Vec<String>,
}

/// Translate a Debian dependency field value (the part after "Depends:"):
/// comma-separated entries, each possibly with version constraints "(>= 1.0)",
/// architecture qualifiers "[amd64]", multiarch suffixes ":any" and
/// alternatives "a | b". For alternatives the first mappable name wins.
/// Constraints are dropped unconditionally at this stage (full version
/// translation is a later P1 step).
pub fn translate(spec: &str) -> DepTranslate {
    let mut out = DepTranslate::default();
    for item in spec.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let mut mapped = None;
        let mut first_name = None;
        for alt in item.split('|') {
            let name = clean_one(alt);
            if name.is_empty() {
                continue;
            }
            if first_name.is_none() {
                first_name = Some(name.clone());
            }
            if let Some(arch) = arch_name(&name) {
                mapped = Some(arch.to_string());
                break;
            }
        }
        match mapped {
            Some(dep) => {
                if !out.depends.contains(&dep) {
                    out.depends.push(dep);
                }
            }
            None => {
                if let Some(name) = first_name {
                    if !out.unmapped.contains(&name) {
                        out.unmapped.push(name);
                    }
                }
            }
        }
    }
    out
}

/// Strip constraints "(>= 1.0)", arch qualifiers "[any]", multiarch ":any"
/// and surrounding whitespace from one alternative name.
fn clean_one(alt: &str) -> String {
    let s = alt.trim();
    let s = match s.find(['(', '[']) {
        Some(i) => &s[..i],
        None => s,
    };
    // multiarch qualifier: "libssl3:any" / "libssl3:amd64" -> "libssl3"
    let s = match s.split_once(':') {
        Some((before, _)) => before,
        None => s,
    };
    s.trim().to_string()
}

// ====================================================================== --
// Full translation engine (P1): static table + blacklist + virtual/AUR
// candidate sets + file-ownership reverse lookup + fuzzy variants + ELF
// fallback + version translation, assembled like debtap's
// packages-names-translator (debtap.sh 565-740, 2741-2868).

use crate::config::{glob_match, Config};
use crate::store::Store;
use std::collections::{BTreeMap, BTreeSet};
use std::io::BufRead;
use std::path::PathBuf;

/// debtap's keyword-suffixed Debian revision patterns (2744): revisions
/// like `-1ubuntu2.3`, `-0deb1`, `1.1dfsg1` are stripped from versions.
const DEB_KEYWORDS: &[&str] = &[
    "ubuntu",
    "debian",
    "build",
    "dfsg",
    "nobinonly",
    "ppa",
    "nmu",
    "deb",
];

/// Remove keyword-suffixed revision chunks (`-1ubuntu2.3` etc.).
/// Two chunk shapes, mirroring debtap's sed alternatives (2744):
/// 1. dash form:  `-` + digits/dots + keyword + digits/dots + [a-z]* + digits
/// 2. bare form:  [a-z]* + keyword + digits/dots + [a-z]* + digits
///    (the lowercase prefix never crosses a digit, so "1.2.3dfsg1"
///    becomes "1.2.3", not "")
fn strip_debian_revision(v: &str) -> String {
    let mut s = v.to_string();
    'outer: loop {
        // find the leftmost keyword occurrence and its chunk bounds
        let bytes: Vec<char> = s.chars().collect();
        for i in 0..bytes.len() {
            let rest: String = bytes[i..].iter().collect();
            let Some(kw) = DEB_KEYWORDS.iter().find(|k| rest.starts_with(**k)) else {
                continue;
            };
            let after = i + kw.chars().count();
            // tail: digits/dots, then lowercase, then digits (all optional)
            let mut end = after;
            while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == '.') {
                end += 1;
            }
            while end < bytes.len() && bytes[end].is_ascii_lowercase() {
                end += 1;
            }
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            // shape 1: '-' immediately before a digits/dots run reaching kw
            let mut k = i;
            while k > 0 && (bytes[k - 1].is_ascii_digit() || bytes[k - 1] == '.') {
                k -= 1;
            }
            let start = if k > 0 && bytes[k - 1] == '-' && k < i {
                k - 1
            } else {
                // shape 2: [a-z]* prefix (never crossing digits/dots)
                let mut j = i;
                while j > 0 && bytes[j - 1].is_ascii_lowercase() {
                    j -= 1;
                }
                j
            };
            s = s[..start].to_string() + &s[end..];
            continue 'outer;
        }
        break 'outer;
    }
    s
}

/// debtap's version cleaning chain (2744): drop epoch, map +/~ to -,
/// normalise pre-release separators, cut at `dev`, strip Debian revisions.
pub fn clean_version(v: &str) -> String {
    let s = v.trim();
    // epoch
    let s = match s.split_once(':') {
        Some((_, r)) => r,
        None => s,
    };
    let mut s = s.replace(['+', '~'], "-");
    for kw in ["alpha", "beta", "pre", "rc", "dfsg"] {
        for sep in ["-", ".", "_"] {
            let pat = format!("{sep}{kw}");
            s = s.replace(&pat, kw);
        }
    }
    // cut at `dev`
    let s = match s.find("dev") {
        Some(i) => s[..i].to_string(),
        None => s,
    };
    let mut s = strip_debian_revision(&s);
    while s.contains("--") {
        s = s.replace("--", "-");
    }
    while s.contains("..") {
        s = s.replace("..", ".");
    }
    s.trim_end_matches('.').to_string()
}

/// VCS flavour detected in a version string (debtap 2749-2771).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcsInfo {
    /// suffix for the Arch package name: git/bzr/darcs/hg/svn/cvs
    pub suffix: &'static str,
    /// remaining version after the token (possibly empty)
    pub version: String,
}

/// Detect a VCS token in the version and split name-suffix/remaining
/// version like debtap does.
pub fn vcs_info(version: &str) -> Option<VcsInfo> {
    for (token, suffix) in [
        ("git", "git"),
        ("bzr", "bzr"),
        ("darcs", "darcs"),
        ("hg", "hg"),
    ] {
        if let Some(i) = version.find(token) {
            let after = &version[i + token.len()..];
            let v = after.split('-').next().unwrap_or("").to_string();
            return Some(VcsInfo { suffix, version: v });
        }
    }
    for token in ["svn.r", "svnr"] {
        if let Some(i) = version.find(token) {
            let after = &version[i + token.len()..];
            let v = after.split('-').next().unwrap_or("");
            return Some(VcsInfo {
                suffix: "svn",
                version: format!("r{v}"),
            });
        }
    }
    if let Some(i) = version.find("svn") {
        let after = &version[i + 3..];
        let v = after.split('-').next().unwrap_or("").to_string();
        return Some(VcsInfo {
            suffix: "svn",
            version: v,
        });
    }
    for token in ["cvs", "CVS"] {
        if let Some(i) = version.find(token) {
            // strip the optional [-.] separator before the token
            let after = &version[i + token.len()..];
            let v = after
                .split(['-', '.'])
                .find(|s| !s.is_empty())
                .unwrap_or("")
                .to_string();
            return Some(VcsInfo {
                suffix: "cvs",
                version: v,
            });
        }
    }
    None
}

/// Strip a trailing VCS suffix (used before base-list / self-name compares,
/// debtap 2807/2823).
fn strip_vcs_suffix(name: &str) -> String {
    for suf in ["-svn", "-git", "-cvs", "-bzr", "-darcs", "-hg"] {
        if let Some(base) = name.strip_suffix(suf) {
            return base.to_string();
        }
    }
    name.to_string()
}

/// debtap's relation blacklist (grep -v list at 2901, applied to
/// conflicts/provides/replaces): Debian-internal or already-satisfied names.
pub fn is_relation_blacklisted(name: &str) -> bool {
    const EXACT: &[&str] = &[
        "xlibs",
        "libgl1",
        "libglu1",
        "default-jre",
        "libcupsys2",
        "fonts-freefont-ttf",
        "fonts-liberation",
        "ttf-mscorefonts-installer",
        "dpkg",
        "apt",
        "apt-get",
        "aptitude",
        "debconf",
    ];
    if EXACT.contains(&name) {
        return true;
    }
    if name.starts_with("libpango") {
        return true;
    }
    // libstdc++6 (debtap's unescaped grep only caught "libstdc6"; we also
    // match the real Debian name) plus the plain libstdc<digits> form
    if let Some(rest) = name.strip_prefix("libstdc++") {
        if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    if let Some(rest) = name.strip_prefix("libstdc") {
        if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    if let Some(rest) = name.strip_prefix("qt") {
        if let Some(digits_end) = rest.find(|c: char| !c.is_ascii_digit()) {
            if digits_end > 0 && rest[digits_end..] == *"-default" {
                return true;
            }
        }
    }
    if let Some(rest) = name.strip_prefix("jackd") {
        if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    if name.starts_with("openjdk-") && (name.ends_with("-jdk") || name.ends_with("-jre")) {
        return true;
    }
    name == "python:any"
}

/// The full engine. Built once per conversion from the synced indexes.
pub struct Engine {
    table: BTreeMap<String, String>,
    blacklist: Vec<String>,
    virtual_names: BTreeSet<String>,
    aur_names: BTreeSet<String>,
    base: BTreeSet<String>,
    contents: Vec<PathBuf>,
    arch_files: Option<PathBuf>,
    self_name: String,
    python_version: Option<String>,
    wipeout: bool,
}

#[derive(Debug, Default, Clone)]
pub struct EngineResult {
    /// final .PKGINFO/PKGBUILD entries (`name`, `name=ver`, `name>ver`, ...)
    pub depends: Vec<String>,
    /// names with no mapping (caller warns)
    pub unmapped: Vec<String>,
    /// names dropped by the blacklist
    pub blacklist_dropped: Vec<String>,
    /// mandatory additions (hicolor-icon-theme, pythonXY)
    pub added: Vec<String>,
    /// packages resolved from ELF DT_NEEDED sonames
    pub elf_added: Vec<String>,
}

impl Default for Engine {
    fn default() -> Self {
        Engine {
            table: TABLE
                .iter()
                .map(|(d, a)| (d.to_string(), a.to_string()))
                .collect(),
            blacklist: Vec::new(),
            virtual_names: BTreeSet::new(),
            aur_names: BTreeSet::new(),
            base: BTreeSet::new(),
            contents: Vec::new(),
            arch_files: None,
            self_name: String::new(),
            python_version: None,
            wipeout: false,
        }
    }
}

impl Engine {
    /// Build an engine from the synced store (best-effort: missing index
    /// files simply disable the corresponding strategy).
    pub fn load(store: &Store, cfg: &Config) -> Engine {
        let mut e = Engine::default();
        for (d, a) in &cfg.translate.extra_mappings {
            e.table.insert(d.clone(), a.clone());
        }
        e.blacklist = cfg.translate.blacklist.clone();
        let data = store.data_dir();
        let read_names = |f: &str| -> BTreeSet<String> {
            std::fs::read_to_string(data.join(f))
                .map(|t| {
                    t.lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default()
        };
        e.virtual_names = read_names("virtual-packages.txt");
        for v in &cfg.translate.extra_virtual {
            e.virtual_names.insert(v.clone());
        }
        e.aur_names = read_names("aur-names.txt");
        e.base = read_names("extended-base.txt");
        e.arch_files = std::fs::metadata(data.join("arch-files.tsv"))
            .ok()
            .filter(|m| m.is_file())
            .map(|_| data.join("arch-files.tsv"));
        // Debian Contents indexes: every tsv that is not an arch-* index
        e.contents = crate::index::default_index_files(store)
            .into_iter()
            .filter(|p| {
                p.file_name()
                    .map(|n| !n.to_string_lossy().starts_with("arch-"))
                    .unwrap_or(false)
            })
            .collect();
        e
    }

    pub fn with_self_name(mut self, name: &str) -> Engine {
        self.self_name = name.to_string();
        self
    }

    pub fn with_python_version(mut self, v: Option<String>) -> Engine {
        self.python_version = v;
        self
    }

    pub fn with_wipeout(mut self, wipeout: bool) -> Engine {
        self.wipeout = wipeout;
        self
    }

    /// Reverse lookup: for each Debian dep name, find Arch packages owning a
    /// file with that basename (debtap's pkgfile step). Consensus: prefer
    /// core/extra/multilib, else a unique most-frequent owner, else None.
    fn reverse_lookup(
        &self,
        names: &[String],
        prefilter: bool,
    ) -> BTreeMap<String, Option<String>> {
        let mut out: BTreeMap<String, Option<String>> =
            names.iter().map(|n| (n.clone(), None)).collect();
        let Some(arch_files) = &self.arch_files else {
            return out;
        };
        let pending: BTreeSet<String> = names.iter().cloned().collect();
        let mut file_backed: BTreeSet<String> = BTreeSet::new();
        if prefilter && !self.contents.is_empty() {
            for idx in &self.contents {
                if let Ok(f) = std::fs::File::open(idx) {
                    for line in std::io::BufReader::new(f).lines().map_while(Result::ok) {
                        let Some((path, _)) = line.split_once('\t') else {
                            continue;
                        };
                        for n in &pending {
                            if file_backed.contains(n) {
                                continue;
                            }
                            if path.ends_with(&format!("/{n}"))
                                && (path.contains("bin")
                                    || path.contains("opt")
                                    || path.contains(".so"))
                            {
                                file_backed.insert(n.clone());
                            }
                        }
                    }
                }
            }
        } else {
            // no Contents index: trust the name (best effort)
            for n in &pending {
                file_backed.insert(n.clone());
            }
        }
        let backed: Vec<String> = pending.intersection(&file_backed).cloned().collect();
        if backed.is_empty() {
            return out;
        }
        // owners[dep] = list of candidate arch pkgs (with repo)
        let mut owners: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        if let Ok(f) = std::fs::File::open(arch_files) {
            for line in std::io::BufReader::new(f).lines().map_while(Result::ok) {
                let mut it = line.split('\t');
                let Some(path) = it.next() else { continue };
                let Some(pkg) = it.next() else { continue };
                let repo = it.next().unwrap_or("");
                let base = path.rsplit('/').next().unwrap_or(path);
                if let Some(n) = backed.iter().find(|n| *n == base) {
                    owners
                        .entry(n.clone())
                        .or_default()
                        .push((pkg.to_string(), repo.to_string()));
                }
            }
        }
        for (n, cands) in owners {
            let pick = pick_candidate(&cands);
            out.insert(n, pick);
        }
        out
    }

    /// Fuzzy name variants, most specific first (research doc §4: SONAME /
    /// lib-prefix / -dev stripping).
    fn variants(name: &str) -> Vec<String> {
        let mut v = Vec::new();
        let mut cur = name.to_string();
        if let Some(base) = cur
            .strip_suffix("-dev")
            .or_else(|| cur.strip_suffix("-dbg"))
        {
            cur = base.to_string();
        }
        // peel trailing segments while they look like soname parts:
        // libfoo.so.1 -> libfoo.so -> libfoo; libgtk-3-0 -> libgtk-3 -> libgtk
        while let Some(cut) = cur.rfind(['-', '.']) {
            let tail = &cur[cut + 1..];
            let peelable =
                !tail.is_empty() && (tail == "so" || tail.chars().all(|c| c.is_ascii_digit()));
            if !peelable {
                break;
            }
            cur = cur[..cut].to_string();
            if !cur.is_empty() && cur != name {
                v.push(cur.clone());
            }
        }
        // lib prefix: libfoo -> foo
        if let Some(base) = cur.strip_prefix("lib") {
            if !base.is_empty() {
                v.push(base.to_string());
            }
        }
        v.retain(|x| !x.is_empty() && x != name);
        v.dedup();
        v
    }

    /// Resolve one dependency name through the whole ladder (public for
    /// relation-field translation).
    pub fn resolve(&self, name: &str) -> Option<String> {
        if let Some(a) = self.table.get(name) {
            return Some(a.clone());
        }
        if self.virtual_names.contains(name) || self.aur_names.contains(name) {
            return Some(name.to_string());
        }
        // reverse lookup with the Debian-Contents prefilter
        let mut lookup = vec![name.to_string()];
        let mut results = self.reverse_lookup(&lookup, true);
        if let Some(p) = results.remove(name).flatten() {
            return Some(p);
        }
        // fuzzy variants: reverse lookup without prefilter (sonames etc.)
        for var in Self::variants(name) {
            if let Some(a) = self.table.get(&var) {
                return Some(a.clone());
            }
            if self.virtual_names.contains(&var) || self.aur_names.contains(&var) {
                return Some(var);
            }
            lookup = vec![var.clone()];
            let mut r = self.reverse_lookup(&lookup, false);
            if let Some(p) = r.remove(&var).flatten() {
                return Some(p);
            }
        }
        None
    }

    /// Translate a full Depends/Pre-Depends field with the complete
    /// strategy set, including ELF-found sonames.
    pub fn translate_depends(&self, spec: &str, elf_needed: &[String]) -> EngineResult {
        let mut result = EngineResult::default();
        // dep -> collected constraints (op, version)
        let mut constraints: BTreeMap<String, Vec<(char, String)>> = BTreeMap::new();
        let mut order: Vec<String> = Vec::new();
        let mut elf_pkgs: Vec<String> = Vec::new();

        for item in spec.split(',') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            // first mappable alternative wins (unmapped alternatives are
            // blacklisted one by one, mirroring debtap's field-level check)
            let alts: Vec<&str> = item.split('|').map(str::trim).collect();
            let mut resolved: Option<(String, Option<(char, String)>)> = None;
            let mut first_name: Option<(String, Option<(char, String)>)> = None;
            let mut any_alt = false;
            let mut all_blacklisted = true;
            for alt in &alts {
                let (name, con) = clean_one_full(alt);
                if name.is_empty() {
                    continue;
                }
                any_alt = true;
                if first_name.is_none() {
                    first_name = Some((name.clone(), con.clone()));
                }
                if self.blacklist.iter().any(|p| glob_match(p, &name)) {
                    if !result.blacklist_dropped.contains(&name) {
                        result.blacklist_dropped.push(name.clone());
                    }
                    continue;
                }
                all_blacklisted = false;
                if let Some(mapped) = self.resolve(&name) {
                    resolved = Some((mapped, con));
                    break;
                }
            }
            match (resolved, first_name) {
                (Some((mapped, con)), _) => {
                    if !order.contains(&mapped) {
                        order.push(mapped.clone());
                    }
                    if let Some((op, ver)) = con {
                        constraints
                            .entry(mapped)
                            .or_default()
                            .push((op, clean_version(&ver)));
                    }
                }
                (None, Some((name, _))) => {
                    if any_alt && !all_blacklisted && !result.unmapped.contains(&name) {
                        result.unmapped.push(name);
                    }
                }
                (None, None) => continue,
            }
        }

        // ELF DT_NEEDED sonames (debtap's namcap step): resolve via table or
        // basename reverse lookup, no version constraints
        let mut unresolved_sonames: Vec<String> = Vec::new();
        for s in elf_needed {
            if let Some(a) = self.table.get(s) {
                elf_pkgs.push(a.clone());
                continue;
            }
            unresolved_sonames.push(s.clone());
        }
        let owners = self.reverse_lookup(&unresolved_sonames, false);
        for s in unresolved_sonames {
            if let Some(Some(p)) = owners.get(&s) {
                elf_pkgs.push(p.clone());
            } else {
                for var in Self::variants(&s) {
                    let mut r = self.reverse_lookup(std::slice::from_ref(&var), false);
                    if let Some(Some(p)) = r.remove(&var) {
                        elf_pkgs.push(p);
                        break;
                    }
                }
            }
        }
        result.elf_added = elf_pkgs.clone();

        // assemble versioned entries (debtap 2829-2867)
        let mut entries: Vec<String> = Vec::new();
        for name in &order {
            let cons = constraints.get(name);
            if self.wipeout || cons.is_none() || cons.unwrap().is_empty() {
                entries.push(name.clone());
                continue;
            }
            let cons = cons.unwrap();
            // sort versions (debtap sort -uV): version-sort = numeric aware
            let eq: Vec<&(char, String)> = cons.iter().filter(|(op, _)| *op == '=').collect();
            let gt: Vec<&(char, String)> = cons.iter().filter(|(op, _)| *op == '>').collect();
            let lt: Vec<&(char, String)> = cons.iter().filter(|(op, _)| *op == '<').collect();
            if !eq.is_empty() && gt.is_empty() && lt.is_empty() {
                if let Some((_, v)) = eq.iter().max_by(|a, b| cmp_versions(&a.1, &b.1)) {
                    entries.push(format!("{name}={v}"));
                }
            } else if !gt.is_empty() && lt.is_empty() {
                if let Some((_, v)) = gt.iter().max_by(|a, b| cmp_versions(&a.1, &b.1)) {
                    entries.push(format!("{name}>{v}"));
                }
            } else if !lt.is_empty() && gt.is_empty() {
                if let Some((_, v)) = lt.iter().min_by(|a, b| cmp_versions(&a.1, &b.1)) {
                    entries.push(format!("{name}<{v}"));
                }
            } else {
                // both > and < (range): keep last > and first <
                if let Some((_, v)) = gt.iter().max_by(|a, b| cmp_versions(&a.1, &b.1)) {
                    entries.push(format!("{name}>{v}"));
                }
                if let Some((_, v)) = lt.iter().min_by(|a, b| cmp_versions(&a.1, &b.1)) {
                    entries.push(format!("{name}<{v}"));
                }
            }
        }

        // merge ELF-resolved packages (deduped)
        for p in elf_pkgs {
            if !entries.iter().any(|e| entry_name(e) == p) {
                entries.push(p.clone());
            }
            if !result.elf_added.contains(&p) {
                result.elf_added.push(p);
            }
        }

        // mandatory deps (debtap 2787-2790)
        if entries.iter().any(|e| e.contains("gtk")) {
            let add = "hicolor-icon-theme".to_string();
            if !entries.contains(&add) {
                entries.push(add.clone());
                result.added.push(add);
            }
        }
        if let Some(pv) = &self.python_version {
            let majmin: String = pv.split('.').take(2).collect::<Vec<_>>().join("");
            if !majmin.is_empty() {
                let add = format!("python{majmin}");
                if !entries.contains(&add) {
                    entries.push(add.clone());
                    result.added.push(add);
                }
            }
        }

        // base-group removal (debtap 2804-2810) - needs the synced closure
        if !self.base.is_empty() {
            entries.retain(|e| !self.base.contains(&strip_vcs_suffix(entry_name(e))));
        }

        // self-name removal (debtap 2820-2827)
        if !self.self_name.is_empty() {
            let self_variants: Vec<String> = {
                let base = strip_vcs_suffix(&self.self_name);
                vec![
                    base.clone(),
                    format!("{base}-svn"),
                    format!("{base}-git"),
                    format!("{base}-cvs"),
                    format!("{base}-bzr"),
                    format!("{base}-darcs"),
                    format!("{base}-hg"),
                ]
            };
            entries.retain(|e| {
                let n = entry_name(e);
                let stripped = n
                    .strip_prefix("lib32-")
                    .unwrap_or(n)
                    .trim_end_matches("-multilib");
                !self_variants.iter().any(|s| s == stripped)
            });
        }

        entries.sort();
        entries.dedup();
        result.depends = entries;
        result
    }
}

/// Name of a possibly versioned entry (`foo>=1.2` -> `foo`).
fn entry_name(e: &str) -> &str {
    match e.find(['=', '<', '>']) {
        Some(i) => &e[..i],
        None => e,
    }
}

/// Full cleaning of one alternative: name + optional (op, version).
pub fn clean_one_full(alt: &str) -> (String, Option<(char, String)>) {
    let s = clean_one(alt);
    if s.is_empty() {
        return (String::new(), None);
    }
    // constraint inside the cleaned name? clean_one keeps "(>= 1.0)" cut,
    // but alternatives may carry versions after ')' - handle "name (op v)"
    let (name, con) = match alt.find('(') {
        Some(i) => {
            let n = alt[..i].trim().to_string();
            let rest = alt[i..].trim_matches(|c| c == '(' || c == ')').trim();
            let rest = rest.split(')').next().unwrap_or(rest).trim();
            let (op, ver) = match rest.find(|c| ">=<".contains(c)) {
                Some(j) => {
                    let op = rest[j..]
                        .chars()
                        .find(|c| ">=<".contains(*c))
                        .unwrap_or('=');
                    let after = &rest[j..];
                    let v: String = after
                        .chars()
                        .skip_while(|c| ">=<".contains(*c))
                        .collect::<String>()
                        .trim()
                        .to_string();
                    let v = v.trim_end_matches(')').trim().to_string();
                    // pick the operator run: >= <= >> << = etc. keep the pair
                    let oprun: String = after.chars().take_while(|c| ">=<".contains(*c)).collect();
                    let op = if oprun.len() >= 2 {
                        oprun.chars().next().unwrap()
                    } else {
                        op
                    };
                    (op, v)
                }
                None => ('=', rest.to_string()),
            };
            let multiarch = n.split_once(':').map(|(b, _)| b.to_string()).unwrap_or(n);
            (
                multiarch,
                if ver.is_empty() {
                    None
                } else {
                    Some((op, ver))
                },
            )
        }
        None => (s, None),
    };
    (name, con)
}

/// Version comparison good enough for constraint picking: split into
/// numeric/alpha chunks and compare pairwise.
fn cmp_versions(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    fn split(v: &str) -> Vec<(u64, String)> {
        let mut out = Vec::new();
        let mut num = String::new();
        let mut alpha = String::new();
        let push = |num: &mut String, alpha: &mut String, out: &mut Vec<(u64, String)>| {
            if !num.is_empty() || !alpha.is_empty() {
                out.push((num.parse().unwrap_or(0), std::mem::take(alpha)));
                num.clear();
            }
        };
        for c in v.chars() {
            if c.is_ascii_digit() {
                push(&mut num, &mut alpha, &mut out);
                num.push(c);
            } else if c.is_ascii_alphabetic() {
                push(&mut num, &mut alpha, &mut out);
                alpha.push(c);
            } else {
                push(&mut num, &mut alpha, &mut out);
            }
        }
        push(&mut num, &mut alpha, &mut out);
        out
    }
    let (sa, sb) = (split(a), split(b));
    for i in 0..sa.len().max(sb.len()) {
        match (sa.get(i), sb.get(i)) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                match x.0.cmp(&y.0) {
                    Ordering::Equal => {}
                    other => return other,
                }
                match x.1.cmp(&y.1) {
                    Ordering::Equal => {}
                    other => return other,
                }
            }
        }
    }
    Ordering::Equal
}

/// debtap's candidate consensus (debtap 591-606): prefer core/extra/
/// multilib, else the unique most frequent owner, else nothing.
fn pick_candidate(cands: &[(String, String)]) -> Option<String> {
    for repo in ["core", "extra", "multilib"] {
        for (pkg, r) in cands {
            let r = r.strip_suffix("-testing").unwrap_or(r);
            if r == repo {
                return Some(pkg.clone());
            }
        }
    }
    let mut freq: BTreeMap<&String, usize> = BTreeMap::new();
    for (pkg, _) in cands {
        *freq.entry(pkg).or_default() += 1;
    }
    let max = freq.values().copied().max()?;
    let winners: Vec<&&String> = freq
        .iter()
        .filter(|(_, c)| **c == max)
        .map(|(k, _)| k)
        .collect();
    if winners.len() == 1 {
        Some(winners[0].to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -------------------------------------------------- engine tests --

    use crate::store::Store;

    fn write_index(dir: &std::path::Path, name: &str, lines: &[String]) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(name), lines.join("\n") + "\n").unwrap();
    }

    #[test]
    fn clean_version_chain() {
        assert_eq!(clean_version("2:1.2.3-4ubuntu2.3"), "1.2.3");
        assert_eq!(clean_version("1.0~rc1+dfsg1"), "1.0rc1");
        assert_eq!(clean_version("3.2.1dev2"), "3.2.1");
        assert_eq!(clean_version("1.2.3dfsg1"), "1.2.3");
        assert_eq!(clean_version("1.0-1debian2"), "1.0");
        assert_eq!(clean_version("0.9.7"), "0.9.7");
    }

    #[test]
    fn vcs_detection() {
        let v = vcs_info("1.0+git20200101-1").unwrap();
        assert_eq!(v.suffix, "git");
        assert_eq!(v.version, "20200101");
        let v = vcs_info("2.0-svn.r123").unwrap();
        assert_eq!(v.suffix, "svn");
        assert_eq!(v.version, "r123");
        assert!(vcs_info("1.2.3").is_none());
    }

    #[test]
    fn fuzzy_variants() {
        assert_eq!(
            Engine::variants("libfoobar.so.1"),
            vec![
                "libfoobar.so".to_string(),
                "libfoobar".to_string(),
                "foobar".to_string()
            ]
        );
        assert_eq!(
            Engine::variants("libgtk-3-0"),
            vec![
                "libgtk-3".to_string(),
                "libgtk".to_string(),
                "gtk".to_string()
            ]
        );
        assert_eq!(Engine::variants("libqt5core"), vec!["qt5core".to_string()]);
        assert!(Engine::variants("glibc").is_empty());
    }

    #[test]
    fn blacklist_and_virtual_and_aur() {
        let e = Engine {
            blacklist: vec!["company-*".into(), "dpkg".into()],
            virtual_names: ["java-runtime".to_string()].into(),
            aur_names: ["my-app-bin".to_string()].into(),
            ..Engine::default()
        };
        let r = e.translate_depends(
            "dpkg, company-tools, java-runtime, my-app-bin, libnss3",
            &[],
        );
        assert_eq!(r.depends, vec!["java-runtime", "my-app-bin", "nss"]);
        assert!(r.blacklist_dropped.contains(&"company-tools".to_string()));
        assert!(r.unmapped.is_empty());
    }

    #[test]
    fn version_constraint_choice() {
        let e = Engine::default();
        // '>' keeps the last, '<' the first, both kept as a range
        let r = e.translate_depends("libnss3 (>= 3.90), libnss3 (>= 3.95)", &[]);
        assert_eq!(r.depends, vec!["nss>3.95"]);
        let r = e.translate_depends("libnss3 (= 3.90), libnss3 (= 3.88)", &[]);
        assert_eq!(r.depends, vec!["nss=3.90"]);
        let r = e.translate_depends("libnss3 (< 3.90), libnss3 (< 3.80)", &[]);
        assert_eq!(r.depends, vec!["nss<3.80"]);
        let r = e.translate_depends("libnss3 (> 3.80), libnss3 (< 3.90)", &[]);
        // debtap sort -u: '<' sorts before '>'
        assert_eq!(r.depends, vec!["nss<3.90", "nss>3.80"]);
        // wipeout drops constraints
        let e = Engine::default().with_wipeout(true);
        let r = e.translate_depends("libnss3 (>= 3.90)", &[]);
        assert_eq!(r.depends, vec!["nss"]);
    }

    #[test]
    fn mandatory_and_base_and_self() {
        let td = tempfile::tempdir().unwrap();
        let store = Store::from_dir(&td.path().join("store"));
        write_index(
            &store.data_dir(),
            "extended-base.txt",
            &["glibc".to_string(), "bash".to_string()],
        );
        let e = Engine::load(&store, &crate::config::Config::default())
            .with_self_name("hello")
            .with_python_version(Some("3.12".to_string()));
        let r = e.translate_depends("libgtk-3-0, glibc, bash, hello, python3", &[]);
        assert!(r.depends.contains(&"gtk3".to_string()));
        assert!(r.added.contains(&"hicolor-icon-theme".to_string()));
        assert!(r.added.contains(&"python312".to_string()));
        assert!(!r.depends.contains(&"glibc".to_string()));
        assert!(!r.depends.contains(&"bash".to_string()));
        assert!(!r.depends.contains(&"hello".to_string()));
    }

    #[test]
    fn reverse_lookup_via_arch_files() {
        let td = tempfile::tempdir().unwrap();
        let store = Store::from_dir(&td.path().join("store"));
        // Debian Contents (prefilter): the deb ships a file named libfoobar0
        write_index(
            &store.data_dir(),
            "debian-main.tsv",
            &["usr/bin/libfoobar0\tlibfoobar0".to_string()],
        );
        // Arch repo: foobar owns a file with the same basename
        write_index(
            &store.data_dir(),
            "arch-files.tsv",
            &["usr/bin/libfoobar0\tfoobar\textra".to_string()],
        );
        let e = Engine::load(&store, &crate::config::Config::default());
        let r = e.translate_depends("libfoobar0", &[]);
        assert_eq!(r.depends, vec!["foobar"]);
        assert!(r.unmapped.is_empty());
    }

    #[test]
    fn elf_sonames_resolved() {
        let td = tempfile::tempdir().unwrap();
        let store = Store::from_dir(&td.path().join("store"));
        write_index(
            &store.data_dir(),
            "arch-files.tsv",
            &["usr/lib/libbaz.so.1\tbazlib\textra".to_string()],
        );
        let e = Engine::load(&store, &crate::config::Config::default());
        let r = e.translate_depends("", &["libbaz.so.1".to_string()]);
        assert_eq!(r.elf_added, vec!["bazlib"]);
        assert!(r.depends.contains(&"bazlib".to_string()));
    }

    #[test]
    fn relation_blacklist() {
        assert!(is_relation_blacklisted("dpkg"));
        assert!(is_relation_blacklisted("libpangox"));
        assert!(is_relation_blacklisted("libstdc++6"));
        assert!(is_relation_blacklisted("qt5-default"));
        assert!(is_relation_blacklisted("jackd2"));
        assert!(is_relation_blacklisted("openjdk-11-jre"));
        assert!(!is_relation_blacklisted("glibc"));
        assert!(!is_relation_blacklisted("zlib"));
    }

    #[test]
    fn translates_zlibrary_depends() {
        let dt = translate(
            "libgtk-3-0, libnotify4, libnss3, libxss1, libxtst6, xdg-utils,              libatspi2.0-0, libuuid1, libsecret-1-0",
        );
        // xdg-utils has the same name on Arch but is not in the table: it must
        // surface as unmapped rather than being invented by this module.
        assert_eq!(
            dt.depends,
            vec![
                "gtk3",
                "libnotify",
                "nss",
                "libxss",
                "libxtst",
                "xdg-utils",
                "at-spi2-core",
                "libutil-linux",
                "libsecret"
            ]
        );
        assert!(dt.unmapped.is_empty());
    }

    #[test]
    fn strips_constraints_and_arch_qualifiers() {
        let dt = translate("libgtk-3-0 (>= 3.24), zlib1g [amd64], libssl3:any");
        assert_eq!(dt.depends, vec!["gtk3", "zlib", "openssl"]);
        assert!(dt.unmapped.is_empty());
    }

    #[test]
    fn alternatives_first_mappable_wins() {
        let dt = translate("libappindicator3-1 | ayatana-appindicator3-1, libnosuchlib0");
        assert_eq!(dt.depends, vec!["libappindicator-gtk3"]);
        assert_eq!(dt.unmapped, vec!["libnosuchlib0"]);
    }

    #[test]
    fn dev_names_of_tabled_libs() {
        // Nice-linux.deb: Depends: libayatana-appindicator3-dev, libkeybinder-3.0-dev
        let dt = translate("libayatana-appindicator3-dev, libkeybinder-3.0-dev");
        assert_eq!(dt.depends, vec!["libayatana-appindicator", "libkeybinder3"]);
        assert!(dt.unmapped.is_empty());
        assert_eq!(
            translate("libkeybinder-3.0-0").depends,
            vec!["libkeybinder3"]
        );
    }

    #[test]
    fn icu_soname_family() {
        assert_eq!(arch_name("libicu72"), Some("icu"));
        assert_eq!(arch_name("libicu999"), Some("icu"));
        assert_eq!(arch_name("libicu"), None);
    }

    #[test]
    fn translates_gtkmm_family() {
        // baidunetdisk.deb: Depends: libgtkmm-2.4-1v5
        // ("1v5" is not a peelable digit tail, so only the lib-prefix variant
        // exists; the mapping must come from the exact table)
        assert_eq!(
            Engine::variants("libgtkmm-2.4-1v5"),
            vec!["gtkmm-2.4-1v5".to_string()]
        );
        assert_eq!(arch_name("libgtkmm-2.4-1v5"), Some("gtkmm"));
        assert_eq!(arch_name("libgtkmm-2.4-1"), Some("gtkmm"));
        assert_eq!(arch_name("libgtkmm-2.4-dev"), Some("gtkmm"));
        assert_eq!(arch_name("libgdkmm-2.4-1v5"), Some("gtkmm"));
        assert_eq!(arch_name("libgtkmm-3.0-1v5"), Some("gtkmm3"));
        assert_eq!(arch_name("libgtkmm-3.0-1"), Some("gtkmm3"));
        assert_eq!(translate("libgtkmm-2.4-1v5").depends, vec!["gtkmm"]);
        assert!(translate("libgtkmm-2.4-1v5").unmapped.is_empty());
    }

    #[test]
    fn empty_and_duplicate_handling() {
        let dt = translate("libnss3, , libnss3 (>= 2:3.90), ");
        assert_eq!(dt.depends, vec!["nss"]);
        assert!(dt.unmapped.is_empty());
    }

    #[test]
    fn same_name_tools_are_explicit_table_entries() {
        let dt = translate("xdg-utils, ffmpeg");
        assert_eq!(dt.depends, vec!["xdg-utils", "ffmpeg"]);
        assert!(dt.unmapped.is_empty());
    }
}
