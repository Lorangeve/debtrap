use serde::Serialize;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// A parsed .deb: decompressed control.tar and data.tar streams.
pub struct Deb {
    pub control_tar: Vec<u8>,
    pub data_tar: Vec<u8>,
    /// ar member name of data.tar, compression included ("data.tar.xz")
    pub data_member: String,
}

fn decompress_to_vec(member: &str, bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    if member.ends_with(".gz") {
        flate2::read::GzDecoder::new(bytes).read_to_end(&mut out)?;
    } else if member.ends_with(".xz") {
        xz2::read::XzDecoder::new(bytes).read_to_end(&mut out)?;
    } else if member.ends_with(".bz2") {
        bzip2::read::BzDecoder::new(bytes).read_to_end(&mut out)?;
    } else if member.ends_with(".zst") || member.ends_with(".zstd") {
        zstd::stream::read::Decoder::new(bytes)?.read_to_end(&mut out)?;
    } else {
        out.extend_from_slice(bytes);
    }
    Ok(out)
}

pub fn open(path: &Path) -> io::Result<Deb> {
    let mut buf = Vec::new();
    File::open(path)?.read_to_end(&mut buf)?;
    let mut archive = ar::Archive::new(&buf[..]);
    let mut control_tar: Option<Vec<u8>> = None;
    let mut data_tar: Option<Vec<u8>> = None;
    let mut data_member = String::from("data.tar");
    let mut saw_debian_binary = false;
    while let Some(entry) = archive.next_entry() {
        let mut entry = entry?;
        let ident = String::from_utf8_lossy(entry.header().identifier()).to_string();
        let mut raw = Vec::with_capacity(entry.header().size() as usize);
        entry.read_to_end(&mut raw)?;
        match ident.as_str() {
            "debian-binary" => saw_debian_binary = true,
            n if n.starts_with("control.tar") => control_tar = Some(decompress_to_vec(n, &raw)?),
            n if n.starts_with("data.tar") => {
                data_member = n.to_string();
                data_tar = Some(decompress_to_vec(n, &raw)?);
            }
            _ => {}
        }
    }
    if !saw_debian_binary || control_tar.is_none() || data_tar.is_none() {
        return Err(io::Error::other(
            "not a valid Debian binary package (missing ar members)",
        ));
    }
    Ok(Deb {
        control_tar: control_tar.unwrap(),
        data_tar: data_tar.unwrap(),
        data_member,
    })
}

/// Members of control.tar we care about.
#[derive(Debug, Default)]
pub struct ControlData {
    pub control_text: String,
    pub md5sums: String,
    pub conffiles: Vec<String>,
    pub scripts: Vec<(String, String)>,
}

pub fn read_control_tar(tar_bytes: &[u8]) -> io::Result<ControlData> {
    let mut out = ControlData::default();
    let mut archive = tar::Archive::new(tar_bytes);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let name = entry
            .path()?
            .to_string_lossy()
            .trim_start_matches("./")
            .to_string();
        let mut content = String::new();
        entry.read_to_string(&mut content)?;
        match name.as_str() {
            "control" => out.control_text = content,
            "md5sums" => out.md5sums = content,
            "conffiles" => {
                out.conffiles = content
                    .lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect();
            }
            "preinst" | "postinst" | "prerm" | "postrm" => {
                out.scripts.push((name, content));
            }
            _ => {}
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize)]
pub struct EntryInfo {
    pub path: String,
    pub kind: String,
    pub size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct DataScan {
    pub files: u64,
    pub dirs: u64,
    pub symlinks: u64,
    pub hardlinks: u64,
    pub installed_size: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<EntryInfo>,
}

fn classify<R: Read>(entry: &tar::Entry<R>) -> io::Result<EntryInfo> {
    let path = entry
        .path()?
        .to_string_lossy()
        .trim_start_matches("./")
        .to_string();
    let header = entry.header();
    let et = header.entry_type();
    let (kind, target) = if et.is_dir() {
        ("dir", None)
    } else if et.is_symlink() {
        (
            "symlink",
            Some(
                entry
                    .link_name()?
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            ),
        )
    } else if et.is_hard_link() {
        (
            "hardlink",
            Some(
                entry
                    .link_name()?
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            ),
        )
    } else if et.is_file() {
        ("file", None)
    } else {
        ("other", None)
    };
    Ok(EntryInfo {
        path,
        kind: kind.to_string(),
        size: header.size().unwrap_or(0),
        target,
    })
}

pub(crate) fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn scan_data_tar(tar_bytes: &[u8], collect_entries: bool) -> io::Result<DataScan> {
    let mut scan = DataScan::default();
    let mut archive = tar::Archive::new(tar_bytes);
    for entry in archive.entries()? {
        let entry = entry?;
        let info = classify(&entry)?;
        if info.path.is_empty() {
            continue;
        }
        match info.kind.as_str() {
            "file" => {
                scan.files += 1;
                scan.installed_size += info.size;
            }
            "dir" => scan.dirs += 1,
            "symlink" => scan.symlinks += 1,
            "hardlink" => scan.hardlinks += 1,
            _ => {}
        }
        if collect_entries {
            scan.entries.push(info);
        }
    }
    Ok(scan)
}

#[derive(Debug, Clone)]
pub struct ExtractedEntry {
    pub info: EntryInfo,
    pub mode: u32,
    pub mtime: u64,
    pub md5: String,
    pub sha256: String,
}

pub fn extract_data_tar(tar_bytes: &[u8], dest: &Path) -> io::Result<Vec<ExtractedEntry>> {
    use md5::Digest;
    let mut out = Vec::new();
    let mut archive = tar::Archive::new(tar_bytes);
    archive.set_preserve_permissions(true);
    archive.set_preserve_mtime(true);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let info = classify(&entry)?;
        if info.path.is_empty() {
            continue;
        }
        let header = entry.header();
        let mode = header.mode().unwrap_or(0o644);
        let mtime = header.mtime().unwrap_or(0);
        if info.path.split('/').any(|c| c == "..") {
            return Err(io::Error::other(format!(
                "unsafe path in package: {}",
                info.path
            )));
        }
        entry.unpack_in(dest)?;
        let (md5, sha256) = match info.kind.as_str() {
            "file" => {
                let target = dest.join(&info.path);
                let mut f = File::open(&target)?;
                let mut md5h = md5::Md5::new();
                let mut shah = sha2::Sha256::new();
                let mut buf = [0u8; 65536];
                loop {
                    let n = f.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    md5h.update(&buf[..n]);
                    shah.update(&buf[..n]);
                }
                (hex(&md5h.finalize()), hex(&shah.finalize()))
            }
            _ => (String::new(), String::new()),
        };
        out.push(ExtractedEntry {
            info,
            mode,
            mtime,
            md5,
            sha256,
        });
    }
    Ok(out)
}
