use crate::deb::ExtractedEntry;
use crate::pkginfo::PkgIdentity;
use std::fs::File;
use std::io::{self};
use std::path::{Path, PathBuf};

pub struct Built {
    pub path: PathBuf,
    pub entries: usize,
}

/// Build a zstd-compressed pacman package (`.pkg.tar.zst`, makepkg's default
/// PKGEXT). uid/gid are written directly as 0 into the tar headers, so no
/// fakeroot is needed.
///
/// `install` is optional `.INSTALL` script content (pacman runs its
/// post_install/post_upgrade hooks and shows their output to the user).
pub fn build(
    work: &Path,
    entries: &[ExtractedEntry],
    pkginfo: &str,
    mtree: &str,
    install: Option<&str>,
    out_dir: &Path,
    ident: &PkgIdentity,
) -> io::Result<Built> {
    std::fs::create_dir_all(out_dir)?;
    let out_path = out_dir.join(format!(
        "{}-{}-{}.pkg.tar.zst",
        ident.name, ident.ver, ident.arch
    ));
    let file = File::create(&out_path)?;
    // level 0 = the zstd library default (3), the same shape makepkg emits
    let mut encoder = zstd::stream::write::Encoder::new(file, 0)?;
    {
        let mut builder = tar::Builder::new(&mut encoder);

        for e in entries {
            let rel = e.info.path.as_str();
            match e.info.kind.as_str() {
                "dir" => {
                    let mut h = tar::Header::new_gnu();
                    h.set_entry_type(tar::EntryType::Directory);
                    h.set_size(0);
                    h.set_mode(e.mode);
                    h.set_mtime(e.mtime);
                    h.set_uid(0);
                    h.set_gid(0);
                    let _ = h.set_username("root");
                    let _ = h.set_groupname("root");
                    builder.append_data(&mut h, rel, io::empty())?;
                }
                "file" => {
                    let mut f = File::open(work.join(rel))?;
                    let mut h = tar::Header::new_gnu();
                    h.set_entry_type(tar::EntryType::Regular);
                    h.set_size(e.info.size);
                    h.set_mode(e.mode);
                    h.set_mtime(e.mtime);
                    h.set_uid(0);
                    h.set_gid(0);
                    let _ = h.set_username("root");
                    let _ = h.set_groupname("root");
                    builder.append_data(&mut h, rel, &mut f)?;
                }
                "symlink" => {
                    let target = e.info.target.clone().unwrap_or_default();
                    let mut h = tar::Header::new_gnu();
                    h.set_entry_type(tar::EntryType::Symlink);
                    h.set_size(0);
                    h.set_mode(e.mode);
                    h.set_mtime(e.mtime);
                    h.set_uid(0);
                    h.set_gid(0);
                    h.set_link_name(&target)?;
                    builder.append_data(&mut h, rel, io::empty())?;
                }
                "hardlink" => {
                    let target = e.info.target.clone().unwrap_or_default();
                    let mut h = tar::Header::new_gnu();
                    h.set_entry_type(tar::EntryType::Link);
                    h.set_size(0);
                    h.set_mode(e.mode);
                    h.set_mtime(e.mtime);
                    h.set_uid(0);
                    h.set_gid(0);
                    h.set_link_name(&target)?;
                    builder.append_data(&mut h, rel, io::empty())?;
                }
                _ => {}
            }
        }

        append_virtual(&mut builder, ".PKGINFO", pkginfo.as_bytes())?;
        append_virtual(&mut builder, ".MTREE", mtree.as_bytes())?;
        if let Some(script) = install {
            append_virtual(&mut builder, ".INSTALL", script.as_bytes())?;
        }
        builder.finish()?;
    }
    encoder.finish()?;
    Ok(Built {
        path: out_path,
        entries: entries.len(),
    })
}

fn append_virtual<W: io::Write>(
    builder: &mut tar::Builder<W>,
    name: &str,
    data: &[u8],
) -> io::Result<()> {
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(tar::EntryType::Regular);
    h.set_size(data.len() as u64);
    h.set_mode(0o644);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    h.set_mtime(now);
    h.set_uid(0);
    h.set_gid(0);
    let _ = h.set_username("root");
    let _ = h.set_groupname("root");
    builder.append_data(&mut h, name, data)
}
