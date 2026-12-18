use crate::deb::ExtractedEntry;

/// Generate pacman-compatible .MTREE content from extracted entries.
pub fn generate(entries: &[ExtractedEntry]) -> String {
    let mut s = String::from("#mtree\n");

    let dirs: Vec<&ExtractedEntry> = entries.iter().filter(|e| e.info.kind == "dir").collect();
    if !dirs.is_empty() {
        s.push_str("/set type=dir uid=0 gid=0 mode=755\n");
        for e in &dirs {
            s.push_str(&format!(
                "{} time={}.000000000 size=0\n",
                e.info.path, e.mtime
            ));
        }
    }

    let files: Vec<&ExtractedEntry> = entries.iter().filter(|e| e.info.kind == "file").collect();
    if !files.is_empty() {
        s.push_str("/set type=file uid=0 gid=0 mode=644\n");
        for e in &files {
            s.push_str(&format!(
                "{} time={}.000000000 mode={:o} size={} md5digest={} sha256digest={}\n",
                e.info.path, e.mtime, e.mode, e.info.size, e.md5, e.sha256
            ));
        }
    }

    let links: Vec<&ExtractedEntry> = entries
        .iter()
        .filter(|e| e.info.kind == "symlink")
        .collect();
    if !links.is_empty() {
        s.push_str("/set type=link uid=0 gid=0 mode=777\n");
        for e in &links {
            s.push_str(&format!(
                "{} time={}.000000000 link={}\n",
                e.info.path,
                e.mtime,
                e.info.target.clone().unwrap_or_default()
            ));
        }
    }

    s
}
