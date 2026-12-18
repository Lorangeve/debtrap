//! User configuration: `$XDG_CONFIG_HOME/debtrap/config.toml`.
//!
//! A missing file is not an error - every field falls back to its default.
//! Unknown keys are ignored (forward compatibility with newer debtrap
//! versions); malformed TOML is a hard error because the user edited the
//! file by hand and would otherwise wonder why their edits do nothing.

use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    pub debian: Debian,
    pub ubuntu: Ubuntu,
    pub translate: Translate,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Debian {
    /// Mirror root (default: http://ftp.debian.org/debian)
    pub mirror: Option<String>,
    /// Suite codename (default: sid)
    pub suite: Option<String>,
    /// Contents areas to sync (default: main, non-free, contrib)
    pub areas: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ubuntu {
    /// Mirror root (default: archive.ubuntu.com, ports.ubuntu.com on non-amd64)
    pub mirror: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Translate {
    /// User-local Debian -> Arch name mappings; win over the built-in table.
    /// (BTreeMap: toml deserialization does not preserve inline-table order.)
    pub extra_mappings: std::collections::BTreeMap<String, String>,
    /// Extra dependency names/patterns to drop silently (`*` wildcards ok).
    pub blacklist: Vec<String>,
    /// Names to treat as provided/virtual (added to the synced lists).
    pub extra_virtual: Vec<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct RawConfig {
    debian: RawDebian,
    ubuntu: RawUbuntu,
    translate: RawTranslate,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct RawDebian {
    mirror: Option<String>,
    suite: Option<String>,
    areas: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct RawUbuntu {
    mirror: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct RawTranslate {
    #[serde(default)]
    extra_mappings: indexmap::IndexMap<String, String>,
    #[serde(default)]
    blacklist: Vec<String>,
    #[serde(default)]
    extra_virtual: Vec<String>,
}

impl From<RawConfig> for Config {
    fn from(raw: RawConfig) -> Config {
        Config {
            debian: Debian {
                mirror: raw.debian.mirror,
                suite: raw.debian.suite,
                areas: raw.debian.areas,
            },
            ubuntu: Ubuntu {
                mirror: raw.ubuntu.mirror,
            },
            translate: Translate {
                extra_mappings: raw.translate.extra_mappings.into_iter().collect(),
                blacklist: raw.translate.blacklist,
                extra_virtual: raw.translate.extra_virtual,
            },
        }
    }
}

/// Parse a config.toml body.
pub fn parse(text: &str) -> Result<Config, toml::de::Error> {
    toml::from_str::<RawConfig>(text).map(Config::from)
}

/// Load `$XDG_CONFIG_HOME/debtrap/config.toml` (missing file = defaults).
pub fn load(store: &crate::store::Store) -> Result<Config, String> {
    load_from(&store.config_dir().join("config.toml"))
}

/// Load a config from an explicit path (missing file = defaults).
pub fn load_from(path: &Path) -> Result<Config, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text).map_err(|e| format!("parsing {}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(format!("reading {}: {e}", path.display())),
    }
}

/// Shell-style wildcard match supporting `*` (any run) and `?` (one char).
/// A pattern without wildcards matches exactly.
pub fn glob_match(pattern: &str, name: &str) -> bool {
    if !pattern.contains(['*', '?']) {
        return pattern == name;
    }
    fn rec(p: &[u8], n: &[u8]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some(b'*'), _) => rec(&p[1..], n) || (!n.is_empty() && rec(p, &n[1..])),
            (Some(b'?'), Some(_)) => rec(&p[1..], &n[1..]),
            (Some(a), Some(b)) if a == b => rec(&p[1..], &n[1..]),
            _ => false,
        }
    }
    rec(pattern.as_bytes(), name.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_defaults() {
        let cfg = load_from(Path::new("/nonexistent/debtrap/config.toml")).unwrap();
        assert_eq!(cfg, Config::default());
    }

    #[test]
    fn parses_all_sections() {
        let cfg = parse(
            r#"
[debian]
mirror = "https://deb.debian.org/debian"
suite = "trixie"
areas = ["main"]

[ubuntu]
mirror = "http://azure.archive.ubuntu.com/ubuntu"

[translate]
extra_mappings = { "libfoo3" = "foo", "libbar0" = "bar" }
blacklist = ["company-*", "libnvidia-foo1"]
extra_virtual = ["my-runtime"]
"#,
        )
        .unwrap();
        assert_eq!(
            cfg.debian.mirror.as_deref(),
            Some("https://deb.debian.org/debian")
        );
        assert_eq!(cfg.debian.suite.as_deref(), Some("trixie"));
        assert_eq!(
            cfg.debian.areas.as_deref(),
            Some(["main".to_string()].as_slice())
        );
        assert_eq!(
            cfg.ubuntu.mirror.as_deref(),
            Some("http://azure.archive.ubuntu.com/ubuntu")
        );
        assert_eq!(
            cfg.translate.extra_mappings,
            std::collections::BTreeMap::from([
                ("libfoo3".to_string(), "foo".to_string()),
                ("libbar0".to_string(), "bar".to_string())
            ])
        );
        assert_eq!(cfg.translate.blacklist, vec!["company-*", "libnvidia-foo1"]);
        assert_eq!(cfg.translate.extra_virtual, vec!["my-runtime"]);
    }

    #[test]
    fn unknown_keys_are_ignored() {
        let cfg = parse("[debian]\nfuture_key = 1\n").unwrap();
        assert_eq!(cfg.debian.mirror, None);
    }

    #[test]
    fn bad_toml_is_an_error() {
        assert!(parse("[debian\nmirror = ").is_err());
    }

    #[test]
    fn glob_semantics() {
        assert!(glob_match("company-*", "company-tools"));
        assert!(!glob_match("company-*", "other-company-tools"));
        assert!(glob_match("libfoo?", "libfoo3"));
        assert!(!glob_match("libfoo?", "libfoo33"));
        assert!(glob_match("plain", "plain"));
        assert!(!glob_match("plain", "plainx"));
    }
}
