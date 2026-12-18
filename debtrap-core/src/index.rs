use crate::archdb;
use crate::config::Config;
use crate::store::Store;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;

pub const DEBIAN_MIRROR: &str = "https://deb.debian.org/debian";
pub const AUR_URL: &str = "https://aur.archlinux.org/packages.gz";
pub const VIRTUAL_URL: &str =
    "https://github.com/helixarch/virtual-packages-list-generator/archive/master.tar.gz";
pub const UBUNTU_META_RELEASE: &str = "https://changelogs.ubuntu.com/meta-release";

pub fn arch_tag() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "arm" => "armhf",
        other => other,
    }
}

fn debian_url(cfg: &Config, area: &str) -> String {
    let mirror = cfg
        .debian
        .mirror
        .as_deref()
        .unwrap_or(DEBIAN_MIRROR)
        .trim_end_matches('/');
    let suite = cfg.debian.suite.as_deref().unwrap_or("sid");
    format!("{mirror}/dists/{suite}/{area}/Contents-{}.gz", arch_tag())
}

pub struct Source {
    pub name: String,
    pub url: String,
}

/// The Contents sources to sync. `only_debian` limits the Debian areas to
/// main (non-free/contrib are skipped); `ubuntu` adds that codename's
/// Contents ("auto" resolves to the latest stable release).
pub fn sources(cfg: &Config, only_debian: bool, ubuntu: Option<&str>) -> Vec<Source> {
    let areas: Vec<String> = match (&cfg.debian.areas, only_debian) {
        (Some(a), _) => a.clone(),
        (None, true) => vec!["main".to_string()],
        (None, false) => vec![
            "main".to_string(),
            "non-free".to_string(),
            "contrib".to_string(),
        ],
    };
    let mut v: Vec<Source> = areas
        .into_iter()
        .map(|area| Source {
            name: format!("debian-{area}"),
            url: debian_url(cfg, &area),
        })
        .collect();
    if let Some(code) = ubuntu {
        let code = if code.eq_ignore_ascii_case("auto") {
            match detect_ubuntu_latest() {
                Some(c) => c,
                None => return v, // detection failed; Debian sources still sync
            }
        } else {
            code.to_string()
        };
        let host = match cfg.ubuntu.mirror.as_deref() {
            Some(m) => m.trim_end_matches('/').to_string(),
            None => {
                if arch_tag() == "amd64" {
                    "http://archive.ubuntu.com/ubuntu".to_string()
                } else {
                    "http://ports.ubuntu.com/ubuntu-ports".to_string()
                }
            }
        };
        v.push(Source {
            name: "ubuntu".into(),
            url: format!("{host}/dists/{code}/Contents-{}.gz", arch_tag()),
        });
    }
    v
}

/// Latest stable Ubuntu release via the machine-readable meta-release index
/// (replaces debtap's packages.ubuntu.com HTML scraping): the last entry
/// marked `Supported: 1` is the current stable.
pub fn detect_ubuntu_latest() -> Option<String> {
    let mut body = ureq::get(UBUNTU_META_RELEASE).call().ok()?.into_body();
    let text = body.read_to_string().ok()?;
    let mut latest = None;
    for block in text.split("\n\n") {
        let mut dist = None;
        let mut supported = false;
        for line in block.lines() {
            if let Some(d) = line.strip_prefix("Dist:") {
                dist = Some(d.trim().to_string());
            } else if line.trim() == "Supported: 1" {
                supported = true;
            }
        }
        if supported {
            latest = dist; // file is chronological; last supported wins
        }
    }
    latest
}

#[derive(Serialize)]
pub struct SourceReport {
    pub name: String,
    pub url: String,
    pub bytes: u64,
    pub lines: u64,
}

#[derive(Serialize)]
pub struct SyncReport {
    pub sources: Vec<SourceReport>,
    /// plain name lists (AUR packages, virtual packages)
    pub lists: Vec<SourceReport>,
    /// Arch-side pacman index (None when /var/lib/pacman is absent)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arch: Option<archdb::ArchIndexReport>,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

/// Debian Contents format: PATH<2+ spaces>PART/PKG
pub fn parse_contents_line(line: &str) -> Option<(String, String)> {
    let line = line.trim_end_matches(['\r', '\n']);
    if line.is_empty() || !line.contains("  ") {
        return None;
    }
    let pkg = line.rsplit(' ').next()?.trim();
    if pkg.is_empty() {
        return None;
    }
    let path = line[..line.len() - pkg.len()].trim_end();
    if path.is_empty() {
        return None;
    }
    let pkg_name = pkg.rsplit('/').next().unwrap_or(pkg);
    Some((path.to_string(), pkg_name.to_string()))
}

fn download_to(
    store: &Store,
    name: &str,
    url: &str,
    on_download: &mut dyn FnMut(&str),
) -> io::Result<(PathBuf, u64)> {
    let cache_path = store.cache_dir().join(name);
    on_download(url);
    let resp = ureq::get(url)
        .call()
        .map_err(|e| io::Error::other(format!("download {url}: {e}")))?;
    // ureq 3 defaults to a 10 MiB body limit; Contents files are ~45 MiB
    // compressed, so raise it. Stream straight to the cache file.
    let mut body = resp
        .into_body()
        .into_with_config()
        .limit(1024 * 1024 * 1024)
        .reader();
    let mut out_file = fs::File::create(&cache_path)?;
    io::copy(&mut body, &mut out_file)?;
    let bytes = fs::metadata(&cache_path)?.len();
    Ok((cache_path, bytes))
}

/// Stream-decompress a .gz cache file through `parse`, counting kept lines.
fn parse_gz(
    cache: &PathBuf,
    out_path: &PathBuf,
    keep: impl Fn(&str) -> Option<String>,
) -> io::Result<u64> {
    let mut lines = 0u64;
    let reader = BufReader::new(flate2::read::GzDecoder::new(fs::File::open(cache)?));
    let out = fs::File::create(out_path)?;
    let mut w = io::BufWriter::new(out);
    for line in reader.lines() {
        let line = line?;
        if let Some(kept) = keep(&line) {
            writeln!(w, "{kept}")?;
            lines += 1;
        }
    }
    w.flush()?;
    Ok(lines)
}

/// `on_download` receives each download URL as it starts (the CLI renders
/// it through its own locale; the core stays print-free).
pub fn sync(
    store: &Store,
    cfg: &Config,
    only_debian: bool,
    ubuntu: Option<&str>,
    on_download: &mut dyn FnMut(&str),
) -> io::Result<SyncReport> {
    store.ensure()?;
    let mut src_reports = Vec::new();
    for src in sources(cfg, only_debian, ubuntu) {
        let cache_name = format!("{}.Contents-{}.gz", src.name, arch_tag());
        let (cache, bytes) = download_to(store, &cache_name, &src.url, on_download)?;

        // stream-parse: the decompressed Contents stream is never held in RAM
        let tsv_path = store.data_dir().join(format!("{}.tsv", src.name));
        let lines = parse_gz(&cache, &tsv_path, |line| {
            parse_contents_line(line).map(|(p, k)| format!("{p}\t{k}"))
        })?;
        src_reports.push(SourceReport {
            name: src.name,
            url: src.url,
            bytes,
            lines,
        });
    }

    let mut lists = Vec::new();

    // AUR package names (plain list, one name per line)
    {
        let (cache, bytes) = download_to(store, "aur-packages.gz", AUR_URL, on_download)?;
        let out = store.data_dir().join("aur-names.txt");
        let lines = parse_gz(&cache, &out, |l| {
            let n = l.trim();
            (!n.is_empty()).then(|| n.to_string())
        })?;
        lists.push(SourceReport {
            name: "aur".into(),
            url: AUR_URL.into(),
            bytes,
            lines,
        });
    }

    // virtual-packages list (github tarball, one member of interest)
    {
        let (cache, bytes) =
            download_to(store, "virtual-packages.tar.gz", VIRTUAL_URL, on_download)?;
        let out = store.data_dir().join("virtual-packages.txt");
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(&cache)?));
        let mut lines = 0u64;
        let mut found = false;
        for entry in tar.entries()? {
            let mut entry = entry?;
            let name = entry
                .path()?
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name != "virtual-packages" {
                continue;
            }
            let mut text = String::new();
            entry.read_to_string(&mut text)?;
            let mut w = io::BufWriter::new(fs::File::create(&out)?);
            for l in text.lines() {
                let n = l.trim();
                if !n.is_empty() {
                    writeln!(w, "{n}")?;
                    lines += 1;
                }
            }
            w.flush()?;
            found = true;
            break;
        }
        if !found {
            return Err(io::Error::other(
                "virtual-packages member missing from archive",
            ));
        }
        lists.push(SourceReport {
            name: "virtual-packages".into(),
            url: VIRTUAL_URL.into(),
            bytes,
            lines,
        });
    }

    // Arch-side: pacman repo file lists + provides + base closure. Skipped
    // with a note on systems without /var/lib/pacman (translation then falls
    // back to the static table only).
    // CLI renders the "disabled" note when absent
    let arch = archdb::index_repos(store).unwrap_or_default();

    Ok(SyncReport {
        sources: src_reports,
        lists,
        arch,
        data_dir: store.data_dir(),
        cache_dir: store.cache_dir(),
    })
}

pub fn default_index_files(store: &Store) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(store.data_dir())
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().map(|x| x == "tsv").unwrap_or(false))
                .collect()
        })
        .unwrap_or_default();
    paths.sort();
    paths
}

fn open_index(path: &PathBuf) -> io::Result<Box<dyn BufRead>> {
    let f = fs::File::open(path)?;
    if path.to_string_lossy().ends_with(".gz") {
        Ok(Box::new(BufReader::new(flate2::read::GzDecoder::new(f))))
    } else {
        Ok(Box::new(BufReader::new(f)))
    }
}

#[derive(Serialize, Default)]
pub struct FilesOutput {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub owner: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub package: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats: Option<Stats>,
}

#[derive(Serialize)]
pub struct Stats {
    pub total_paths: u64,
    pub per_index: Vec<(String, u64)>,
}

pub fn query(
    files: &[PathBuf],
    owner: Option<&str>,
    pkg: Option<&str>,
    stats: bool,
) -> io::Result<FilesOutput> {
    let mut out = FilesOutput::default();
    let mut owner_set = BTreeSet::new();
    let mut pkg_paths = BTreeSet::new();
    let mut total = 0u64;
    let mut per = Vec::new();
    for path in files {
        let mut count = 0u64;
        for line in open_index(path)?.lines() {
            let line = line?;
            // TSV rows may carry a third repo column (arch-files.tsv)
            let pair: Option<(String, String)> = match line.split_once('\t') {
                Some((p, rest)) => {
                    let k = rest.split('\t').next().unwrap_or(rest);
                    Some((p.to_string(), k.to_string()))
                }
                None => parse_contents_line(&line),
            };
            let Some((p, k)) = pair else {
                continue;
            };
            count += 1;
            if let Some(want) = owner {
                if p == want.trim_start_matches('/') {
                    owner_set.insert(k.to_string());
                }
            }
            if let Some(name) = pkg {
                if k == name {
                    pkg_paths.insert(p.to_string());
                }
            }
        }
        per.push((
            path.file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            count,
        ));
        total += count;
    }
    out.owner = owner_set.into_iter().collect();
    out.package = pkg_paths.into_iter().collect();
    if stats {
        out.stats = Some(Stats {
            total_paths: total,
            per_index: per,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contents_lines() {
        assert_eq!(
            parse_contents_line("usr/bin/hello                                        main/hello"),
            Some(("usr/bin/hello".into(), "hello".into()))
        );
        // a path may contain spaces; the package column is after 2+ spaces
        assert_eq!(
            parse_contents_line(
                "usr/share/x/y  z                                     non-free/pkg"
            ),
            Some(("usr/share/x/y  z".into(), "pkg".into()))
        );
        assert_eq!(parse_contents_line(""), None);
        assert_eq!(parse_contents_line("nospaces"), None);
    }

    #[test]
    fn sources_respect_only_debian_and_config() {
        let cfg = Config::default();
        let v = sources(&cfg, false, None);
        assert_eq!(
            v.iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
            vec!["debian-main", "debian-non-free", "debian-contrib"]
        );
        assert!(v[0].url.contains("/dists/sid/main/Contents-amd64.gz"));

        let v = sources(&cfg, true, None);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].name, "debian-main");

        let mut cfg = Config::default();
        cfg.debian.mirror = Some("https://deb.debian.org/debian/".into());
        cfg.debian.suite = Some("trixie".into());
        let v = sources(&cfg, true, None);
        assert!(v[0]
            .url
            .starts_with("https://deb.debian.org/debian/dists/trixie/"));
    }

    #[test]
    fn sources_ubuntu_mirror_config() {
        let mut cfg = Config::default();
        cfg.ubuntu.mirror = Some("http://mirror.example/ubuntu".into());
        let v = sources(&cfg, true, Some("noble"));
        assert_eq!(v.len(), 2);
        assert_eq!(v[1].name, "ubuntu");
        assert!(v[1]
            .url
            .starts_with("http://mirror.example/ubuntu/dists/noble/"));
    }
}
