//! Maintainer-script conversion (debtap 3068-3254): Debian's preinst /
//! postinst / prerm / postrm become a pacman `.INSTALL` with pre_install /
//! post_install / pre_remove / post_remove (plus pre_upgrade / post_upgrade
//! wrappers, emitted only when the wrapped function exists).
//!
//! Pipeline per script, mirroring debtap's sed/grep surgery:
//! 1. strip debhelper boilerplate blocks
//! 2. if the script is a pure `$1` case dispatch, keep only the bodies of
//!    the branches relevant on Arch (postinst: configure; prerm/postrm:
//!    remove; preinst: upgrade); wildcard `*)` branches are dropped
//! 3. drop lines matching debtap's noise blacklist (apt, debconf, lintian,
//!    ...)
//! 4. gtk/qt desktop hooks are injected into post_install/post_remove
//! 5. the assembled text is rewritten: Debian paths -> Arch paths (6 shell
//!    context forms), inline `$1` action tests removed, dpkg commands ->
//!    pacman equivalents

use crate::deb::ControlData;

/// Lines matching any of these (case-insensitive substring) are dropped
/// (debtap's `grep -iv` lists; postrms vs postrm per script kept as-is).
fn noise_list(script: &str) -> Vec<&'static str> {
    vec![
        "#!",
        "set -e",
        "automatically",
        "added",
        "generated",
        "apt ",
        "apt-get ",
        "aptitude ",
        "debian-policy",
        "debconf",
        "dh_installdeb",
        "debhelper",
        "preinst",
        "postinst",
        "prerm",
        if script == "preinst" || script == "prerm" {
            "postrms"
        } else {
            "postrm"
        },
        "--slave",
        "remove_source",
        "update_manager",
        "lintian",
    ]
}

/// Is this line one of the `$1` case-dispatch forms debtap recognises?
fn is_dispatch_line(line: &str) -> bool {
    let t = line.trim();
    if !t.contains("case") || !t.contains("$1") {
        return false;
    }
    // matches: case $1 in / case "$1" in / case ${1} in / case "${1}" in
    // (debtap also lists the odd "case in $1" forms - covered by the
    // contains("$1") + contains("case") + contains("in") test)
    t.contains("in")
}

fn is_dispatch_only(text: &str) -> bool {
    let case_lines: Vec<&str> = text.lines().filter(|l| l.contains("case ")).collect();
    if case_lines.is_empty() {
        return false;
    }
    case_lines.iter().all(|l| is_dispatch_line(l))
}

/// A parsed case branch: label text (before `)`) plus body lines.
struct Branch {
    label: String,
    body: Vec<String>,
}

/// Extract the case-dispatch block's branches. Returns None when there is
/// no dispatch block to parse.
fn parse_branches(text: &str) -> Option<Vec<Branch>> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.iter().position(|l| is_dispatch_line(l))?;
    let mut branches = Vec::new();
    let mut i = start + 1;
    let mut cur: Option<Branch> = None;
    let mut closed = false;
    while i < lines.len() {
        let t = lines[i].trim();
        if t == "esac" {
            closed = true;
            break;
        }
        if t == ";;" {
            if let Some(b) = cur.take() {
                branches.push(b);
            }
            i += 1;
            continue;
        }
        if t.ends_with(')') && !t.starts_with('#') {
            // a new branch label (one-line labels only, like debtap)
            let label = t.trim_end_matches(')').trim().to_string();
            cur = Some(Branch {
                label,
                body: Vec::new(),
            });
            i += 1;
            continue;
        }
        if let Some(b) = cur.as_mut() {
            b.body.push(lines[i].to_string());
        }
        i += 1;
    }
    if let Some(b) = cur.take() {
        branches.push(b);
    }
    if branches.is_empty() || !closed {
        return None;
    }
    Some(branches)
}

/// Keep only branch bodies whose label contains one of the wanted keywords
/// (word-ish match, mirroring debtap's sed label targets). Wildcard `*`
/// branches are always dropped (debtap 3077).
fn wanted_branch_bodies(text: &str, wanted: &[&str]) -> Vec<String> {
    let Some(branches) = parse_branches(text) else {
        return Vec::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|line| is_dispatch_line(line))
        .unwrap();
    let end = lines.iter().position(|line| line.trim() == "esac").unwrap();
    // Keep definitions and setup before the dispatch and cleanup after it.
    let mut out: Vec<String> = lines[..start].iter().map(|line| line.to_string()).collect();
    for b in branches {
        if b.label.contains('*') {
            continue;
        }
        if wanted.iter().any(|w| b.label.contains(w)) {
            out.extend(b.body);
        }
    }
    out.extend(
        lines[end + 1..]
            .iter()
            .filter(|line| line.trim() != "exit 0")
            .map(|line| line.to_string()),
    );
    out
}

/// Strip debhelper boilerplate ranges (debtap 3074/3097/3130/3153):
/// /how this script works/,/debian-policy/ and /dh_installdeb/,/DEBHELPER/
/// plus the /version>/ variant.
fn strip_boilerplate(lines: Vec<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let mut skipping: Option<&str> = None;
    for l in lines {
        let t = l.to_ascii_lowercase();
        match skipping {
            None => {
                if t.contains("how this script works") {
                    skipping = Some("policy");
                    continue;
                }
                if t.contains("dh_installdeb") {
                    skipping = Some("debhelper");
                    continue;
                }
                out.push(l.to_string());
            }
            Some(kind) => {
                let done = match kind {
                    // end at the /debian-policy/ or /version>/ marker
                    "policy" => {
                        t.contains("debian-policy")
                            || t.contains("version>")
                            || t.contains("policy>")
                    }
                    // end at the DEBHELPER placeholder
                    _ => t.contains("debhelper"),
                };
                if done {
                    skipping = None;
                }
            }
        }
    }
    out
}

/// The branch keywords debtap's ranges chase per script.
fn wanted_for(script: &str) -> &'static [&'static str] {
    match script {
        "preinst" => &["upgrade"],
        "postinst" => &["configure"],
        "prerm" => &["remove"],
        "postrm" => &["remove", "purge"],
        _ => &[],
    }
}

/// Reject dispatch structures the line-oriented converter cannot safely flatten.
/// Call before generating install hooks, including PKGBUILD-only conversions.
pub fn validate_scripts(data: &ControlData) -> Result<(), String> {
    for (name, content) in &data.scripts {
        let lines = strip_boilerplate(content.lines().collect());
        let text = lines.join("\n");
        if !lines.iter().any(|line| is_dispatch_line(line)) {
            continue;
        }
        let cases = lines
            .iter()
            .filter(|line| line.trim_start().starts_with("case "))
            .count();
        let ends = lines.iter().filter(|line| line.trim() == "esac").count();
        if cases != 1 || ends != 1 || !is_dispatch_only(&text) || parse_branches(&text).is_none() {
            return Err(format!("{name}: unsupported maintainer-script dispatch; review and adapt the script manually"));
        }
    }
    Ok(())
}

fn convert_script(script: &str, content: &str) -> Vec<String> {
    let lines = strip_boilerplate(content.lines().collect());
    let joined = lines.join("\n");
    let kept: Vec<String> = if is_dispatch_only(&joined) {
        wanted_branch_bodies(&joined, wanted_for(script))
    } else {
        lines.clone()
    };
    let noise = noise_list(script);
    kept.into_iter()
        .filter(|l| {
            let low = l.to_ascii_lowercase();
            !noise.iter().any(|n| low.contains(n))
        })
        .collect()
}

fn non_blank(v: &[String]) -> Vec<String> {
    v.iter().filter(|l| !l.trim().is_empty()).cloned().collect()
}

/// Convert all maintainer scripts found in the control tar into the body
/// functions of a .INSTALL. Returns None when nothing usable was produced.
/// `deps` = the translated depend names (qt/gtk hooks key off them);
/// `tls_note` = bundled-TLS advisory lines merged into post_install.
pub fn install_file(
    cdata: &ControlData,
    deps: &[String],
    mode: ArchMode,
    tls_note: Option<&str>,
) -> Option<String> {
    let get = |name: &str| -> Vec<String> {
        cdata
            .scripts
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, c)| convert_script(name, c))
            .unwrap_or_default()
    };
    let pre_install = get("preinst");
    let postinst_body = get("postinst");
    let pre_remove = get("prerm");
    let postrm_body = get("postrm");

    let has_qt = deps.iter().any(|d| d.contains("qt"));
    let has_gtk = deps.iter().any(|d| d.contains("gtk"));
    let icon_hook = if has_qt {
        "\txdg-icon-resource forceupdate --theme hicolor &> /dev/null"
    } else if has_gtk {
        "\tgtk-update-icon-cache -q -t -f usr/share/icons/hicolor"
    } else {
        ""
    };
    let desktop_hook = if has_qt || has_gtk {
        "\tupdate-desktop-database -q"
    } else {
        ""
    };

    let mut post_install = postinst_body;
    let mut post_remove = postrm_body;
    if !icon_hook.is_empty() {
        post_install.push(icon_hook.to_string());
        post_remove.push(icon_hook.to_string());
    }
    if !desktop_hook.is_empty() {
        post_install.push(desktop_hook.to_string());
        post_remove.push(desktop_hook.to_string());
    }
    if let Some(note) = tls_note {
        // merged advisory: shown whenever post_install runs
        if !post_install.is_empty() {
            post_install.push("    cat <<'EOF'".to_string());
            post_install.push(note.to_string());
            post_install.push("EOF".to_string());
        }
    }

    let pre_install = non_blank(&pre_install);
    let post_install = non_blank(&post_install);
    let pre_remove = non_blank(&pre_remove);
    let post_remove = non_blank(&post_remove);
    if pre_install.is_empty()
        && post_install.is_empty()
        && pre_remove.is_empty()
        && post_remove.is_empty()
    {
        return None;
    }

    let mut out = String::new();
    let mut emit = |name: &str, body: &[String], first: &mut bool| {
        if body.is_empty() {
            return;
        }
        if !*first {
            out.push('\n');
        }
        *first = false;
        out.push_str(&format!("{name}() {{\n"));
        for l in body {
            out.push_str(l.trim_end());
            out.push('\n');
        }
        out.push('}');
    };
    let mut first = true;
    emit("pre_install", &pre_install, &mut first);
    emit("post_install", &post_install, &mut first);
    // Emit the upgrade wrappers only when the wrapped function actually
    // exists (debtap 3116-3126): on upgrades pacman runs the wrapper
    // scriptlet, and calling a missing pre_install/post_install makes bash
    // fail with "command not found" -> pacman "command failed to execute
    // correctly" (debtap issue #89).
    if !pre_install.is_empty() {
        emit("pre_upgrade", &["pre_install".to_string()], &mut first);
    }
    if !post_install.is_empty() {
        emit("post_upgrade", &["post_install".to_string()], &mut first);
    }
    emit("pre_remove", &pre_remove, &mut first);
    emit("post_remove", &post_remove, &mut first);
    if out.is_empty() {
        return None;
    }
    let mut text = format!("#!/bin/sh\n\n{out}\n");
    text = rewrite_paths(&text, mode);
    text = strip_action_tests(&text);
    text = rewrite_commands(&text);
    Some(text)
}

// ------------------------------------------------- path & command rewrites --

/// Target architecture variant for path rewriting (debtap 3180-3203).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchMode {
    /// control Architecture contains i386: /lib32/* -> /usr/lib/*
    I386,
    /// 64-bit: /lib32/* stays /usr/lib32/*, /lib64/* -> /usr/lib/*
    X8664,
    /// -s pseudo-64: everything lands in /usr/lib32
    Pseudo,
}

/// Debian->Arch path pairs per variant (debtap 3182-3202), applied through
/// six shell context forms. Order matters: specific prefixes before generic.
/// debtap's catch-all " /usr/local/ " -> " /usr/ " is deliberately not
/// mirrored: only bin/sbin/games/lib* are relocated in the package, so
/// rewriting other /usr/local/<app> script references would point them at
/// files that still ship under /usr/local (e.g. awesun's
/// scripts/common.sh, which made pre_remove fail with "No such file or
/// directory" during pacman -R).
fn path_pairs(mode: ArchMode) -> Vec<(&'static str, &'static str)> {
    match mode {
        ArchMode::Pseudo => vec![
            ("/usr/local/sbin/", "/usr/bin/"),
            ("/usr/local/bin/", "/usr/bin/"),
            ("/usr/local/games/", "/usr/bin/"),
            ("/usr/local/lib/", "/usr/lib32/"),
            ("/bin/", "/usr/bin/"),
            ("/sbin/", "/usr/bin/"),
            ("/usr/sbin/", "/usr/bin/"),
            ("/usr/games/", "/usr/bin/"),
            ("/lib/", "/usr/lib32/"),
            ("/lib32/", "/usr/lib32/"),
            ("/usr/lib/", "/usr/lib32/"),
        ],
        ArchMode::I386 => vec![
            ("/usr/local/sbin/", "/usr/bin/"),
            ("/usr/local/bin/", "/usr/bin/"),
            ("/usr/local/games/", "/usr/bin/"),
            ("/usr/local/lib32/", "/usr/lib/"),
            ("/bin/", "/usr/bin/"),
            ("/sbin/", "/usr/bin/"),
            ("/usr/sbin/", "/usr/bin/"),
            ("/usr/games/", "/usr/bin/"),
            ("/lib/", "/usr/lib/"),
            ("/lib32/", "/usr/lib/"),
            ("/usr/lib32/", "/usr/lib/"),
        ],
        ArchMode::X8664 => vec![
            ("/usr/local/sbin/", "/usr/bin/"),
            ("/usr/local/bin/", "/usr/bin/"),
            ("/usr/local/games/", "/usr/bin/"),
            ("/usr/local/lib64/", "/usr/lib/"),
            ("/bin/", "/usr/bin/"),
            ("/sbin/", "/usr/bin/"),
            ("/usr/sbin/", "/usr/bin/"),
            ("/usr/games/", "/usr/bin/"),
            ("/lib/", "/usr/lib/"),
            ("/lib32/", "/usr/lib32/"),
            ("/lib64/", "/usr/lib/"),
            ("/usr/lib64/", "/usr/lib/"),
        ],
    }
}

/// Apply one ordered pair list to a text.
fn apply_pairs(text: &str, pairs: &[(&str, &str)], contexts: &[&str]) -> String {
    let mut out = text.to_string();
    for ctx in contexts {
        for (from, to) in pairs {
            out = out.replace(&format!("{ctx}{from}"), &format!("{ctx}{to}"));
        }
    }
    out
}

/// debtap's six context forms: space, =, >, <, ", '.
const CONTEXTS: &[&str] = &[" ", "=", ">", "<", "\"", "'"];

/// Rewrite Debian paths to Arch layout inside the install text.
fn rewrite_paths(text: &str, mode: ArchMode) -> String {
    apply_pairs(text, &path_pairs(mode), CONTEXTS)
}

/// Remove inline action tests (`[ "$1" = install ] &&` etc., debtap
/// 3205-3207) for all quoting variants; the bare line-initial form is
/// handled too (debtap's leading-space pattern misses it).
fn strip_action_tests(text: &str) -> String {
    let mut out = text.to_string();
    for action in ["upgrade", "install", "remove", "purge", "configure"] {
        for var in ["$1", "${1}"] {
            for q in ["\"", ""] {
                for (open, close) in [("[[", "]]"), ("[", "]")] {
                    let core = format!("{open} {q}{var}{q} = {action} {close}");
                    out = out.replace(&format!(" {core} &&"), "");
                    out = out.replace(&format!(" && {core}"), "");
                    out = out.replace(&format!("{core} &&"), "");
                }
            }
        }
    }
    out
}

/// dpkg -> pacman command substitutions (debtap 3209).
fn rewrite_commands(text: &str) -> String {
    let mut out = text.to_string();
    out = out.replace(
        "-x \"$(which update-menus 2> /dev/null)\"",
        "-f usr/bin/update-mime-database",
    );
    out = out.replace(
        "-x \"$(which update-menus 2>/dev/null)\"",
        "-f usr/bin/update-mime-database",
    );
    out = out.replace(
        "update-menus",
        "update-mime-database usr/share/mime &> /dev/null",
    );
    out = out.replace("dpkg --listfiles", "pacman -Qql");
    out = out.replace("dpkg -L", "pacman -Qql");
    out = out.replace(" dash ", " bash ");
    out
}

/// Minimal POSIX-ish word splitter: honours '...' and "..." quoting and
/// backslash escapes, enough for the one-line commands found in maintainer
/// scripts.
fn split_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '\\' if !in_single => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// `ln` symlink-creation commands inside a converted .INSTALL, as
/// (link, target) pairs as written in the script (link first, matching
/// pacman's `usr/bin/x -> usr/lib/x` shape). Variable-expanded arguments
/// are skipped - they cannot be judged statically. The `ln -s -t DIR SRC...`
/// form is expanded to one pair per source.
pub fn symlink_commands(install_text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in install_text.lines() {
        let line = line.trim();
        if !line.starts_with("ln ") && line != "ln" {
            continue;
        }
        let words = split_words(line);
        if words.first().map(String::as_str) != Some("ln") {
            continue;
        }
        let mut positionals: Vec<String> = Vec::new();
        let mut target_dir: Option<String> = None;
        let mut flag_zone = true;
        let mut has_var = false;
        let mut i = 1;
        while i < words.len() {
            let w = &words[i];
            if flag_zone && w.starts_with('-') && w != "--" {
                if w == "-t" {
                    if let Some(d) = words.get(i + 1) {
                        has_var |= d.contains('$');
                        target_dir = Some(d.clone());
                    }
                    i += 1;
                } else if let Some(d) = w.strip_prefix("--target-directory=") {
                    has_var |= d.contains('$');
                    target_dir = Some(d.to_string());
                }
            } else {
                flag_zone = false;
                if w != "--" {
                    has_var |= w.contains('$');
                    positionals.push(w.clone());
                }
            }
            i += 1;
        }
        if has_var {
            continue;
        }
        if let Some(dir) = target_dir {
            for src in positionals {
                let base = src.rsplit('/').next().unwrap_or(&src);
                let link = if dir.ends_with('/') {
                    format!("{dir}{base}")
                } else {
                    format!("{dir}/{base}")
                };
                out.push((link, src));
            }
        } else if positionals.len() >= 2 {
            let target = positionals.remove(0);
            for link in positionals {
                out.push((link, target.clone()));
            }
        }
    }
    out
}

/// Payload-relative form of `target` as seen from the link's directory
/// (`usr/bin/x`), with `..`/`.` resolved lexically.
fn normalize_target(link: &str, target: &str) -> String {
    let abs = if target.starts_with('/') {
        target.to_string()
    } else {
        let dir = link.rsplit_once('/').map_or("/", |(d, _)| d);
        format!("{dir}/{target}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for c in abs.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

/// (link, target) pairs from [`symlink_commands`] whose target is not
/// provided by this package itself, as written in the script. `payload`
/// holds tar-member paths (no leading '/'), any entry kind; order
/// preserved, duplicates removed.
pub fn dangling_symlinks(
    install_text: &str,
    payload: &std::collections::HashSet<String>,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (link, target) in symlink_commands(install_text) {
        let norm = normalize_target(&link, &target);
        if !payload.contains(&norm) && !out.contains(&(link.clone(), target.clone())) {
            out.push((link, target));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(name: &str, content: &str) -> (String, String) {
        (name.to_string(), content.to_string())
    }

    #[test]
    fn unsupported_dispatch_requires_manual_review() {
        for text in [
            "case \"$1\" in\nconfigure)\ncase $MODE in\nx) echo x ;;\nesac\n;;\nesac\n",
            "case \"$1\" in configure) echo x ;; esac",
        ] {
            let data = ControlData {
                scripts: vec![script("postinst", text)],
                ..Default::default()
            };
            assert!(validate_scripts(&data).is_err());
        }
    }

    #[test]
    fn dispatch_preserves_setup_functions_and_trailing_commands() {
        let data = ControlData {
            scripts: vec![script("postinst", "ROOT=/opt/demo\nshow_root() { printf '%s' \"$ROOT/cache\"; }\ncase \"$1\" in\nconfigure)\nshow_root\n;;\nesac\nprintf ':done'\nexit 0\n")],
            ..Default::default()
        };
        let converted = install_file(&data, &[], ArchMode::X8664, None).unwrap();
        let output = std::process::Command::new("bash")
            .args(["-c", &format!("{converted}\npost_install")])
            .env_remove("ROOT")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"/opt/demo/cache:done");
    }

    #[test]
    fn postinst_configure_branch_extracted() {
        let postinst = "\
#!/bin/sh
set -e
case \"$1\" in
	configure)
		mkdir -p /opt/app/cache
		setcap cap_net_raw+ep /opt/app/bin/tool
		;;
	abort-upgrade)
		echo aborting
		;;
	*)
		echo fallback
		;;
esac
exit 0
";
        let body = convert_script("postinst", postinst);
        let text = body.join("\n");
        assert!(text.contains("mkdir -p /opt/app/cache"));
        assert!(text.contains("setcap"));
        assert!(!text.contains("aborting"));
        assert!(!text.contains("fallback"));
        assert!(!text.contains("case"));
        assert!(!text.contains("exit 0"));
    }

    #[test]
    fn noise_lines_dropped() {
        let postinst = "\
#!/bin/sh
install -d /var/lib/myapp
# Automatically added by dh_installdeb
apt-get update
db_input low myapp/ask || true
# End automatically added section
#DEBHELPER#
update-rc.d myapp defaults >/dev/null
";
        let body = convert_script("postinst", postinst);
        let text = body.join("\n");
        assert!(text.contains("install -d /var/lib/myapp"));
        assert!(text.contains("update-rc.d myapp defaults"));
        assert!(!text.contains("apt-get"));
        assert!(!text.contains("db_input"));
        assert!(!text.contains("Automatically added"));
        assert!(!text.contains("DEBHELPER"));
        assert!(!text.contains("#!"));
    }

    #[test]
    fn gtk_hook_injected_and_dep_keyed() {
        let cdata = ControlData {
            control_text: String::new(),
            md5sums: String::new(),
            conffiles: vec![],
            scripts: vec![script("postinst", "mkdir -p /opt/app\n")],
        };
        // gtk dependency -> gtk-update-icon-cache + update-desktop-database
        let out = install_file(&cdata, &["gtk3".to_string()], ArchMode::X8664, None).unwrap();
        assert!(out.contains("post_install()"));
        assert!(out.contains("gtk-update-icon-cache -q -t -f usr/share/icons/hicolor"));
        assert!(out.contains("update-desktop-database -q"));
        // no preinst -> no pre_install(), hence no pre_upgrade wrapper
        assert!(!out.contains("pre_install()"));
        assert!(!out.contains("pre_upgrade()"));
        assert!(out.contains("post_upgrade()"));

        // qt dependency -> xdg-icon-resource
        let out = install_file(&cdata, &["qt6-base".to_string()], ArchMode::X8664, None).unwrap();
        assert!(out.contains("xdg-icon-resource forceupdate"));

        // no gui deps -> no hooks, body only
        let out = install_file(&cdata, &["glibc".to_string()], ArchMode::X8664, None).unwrap();
        assert!(!out.contains("update-desktop-database"));
    }

    #[test]
    fn no_scripts_no_install() {
        let cdata = ControlData {
            control_text: String::new(),
            md5sums: String::new(),
            conffiles: vec![],
            scripts: vec![],
        };
        assert!(install_file(&cdata, &[], ArchMode::X8664, None).is_none());
    }

    #[test]
    fn paths_rewritten_to_arch_layout() {
        let cdata = ControlData {
            control_text: String::new(),
            md5sums: String::new(),
            conffiles: vec![],
            scripts: vec![script(
                "postinst",
                "ln -s /usr/lib/app/agent /usr/bin/agent\nchmod 755 /usr/sbin/watcher\n",
            )],
        };
        let out = install_file(&cdata, &[], ArchMode::X8664, None).unwrap();
        assert!(out.contains("/usr/lib/app/agent"));
        assert!(out.contains("chmod 755 /usr/bin/watcher"));

        // pseudo variant sends /usr/lib to /usr/lib32
        let out = install_file(&cdata, &[], ArchMode::Pseudo, None).unwrap();
        assert!(out.contains("/usr/lib32/app/agent"));
    }

    #[test]
    fn dpkg_commands_translated() {
        let cdata = ControlData {
            control_text: String::new(),
            md5sums: String::new(),
            conffiles: vec![],
            scripts: vec![script(
                "postinst",
                "dpkg --listfiles myapp\ntest -x \"$(which update-menus 2> /dev/null)\" && update-menus\n",
            )],
        };
        let out = install_file(&cdata, &[], ArchMode::X8664, None).unwrap();
        assert!(out.contains("pacman -Qql myapp"));
        assert!(out.contains("-f usr/bin/update-mime-database"));
        assert!(out.contains("update-mime-database usr/share/mime"));
    }

    #[test]
    fn inline_action_tests_stripped() {
        let cdata = ControlData {
            control_text: String::new(),
            md5sums: String::new(),
            conffiles: vec![],
            scripts: vec![script("postinst", "[ \"$1\" = configure ] && ldconfig\n")],
        };
        // not a case dispatch -> passes through, inline test removed
        let out = install_file(&cdata, &[], ArchMode::X8664, None).unwrap();
        assert!(out.contains("ldconfig"));
        assert!(!out.contains("$1"));
    }

    #[test]
    fn upgrade_remove_branches() {
        let prerm = "\
#!/bin/sh
case \"$1\" in
	remove)
		systemctl stop myapp
		;;
	upgrade)
		echo upgrading
		;;
esac
";
        let body = convert_script("prerm", prerm);
        let text = body.join("\n");
        assert!(text.contains("systemctl stop myapp"));
        assert!(!text.contains("upgrading"));
    }

    #[test]
    fn upgrade_wrappers_only_when_wrapped_function_exists() {
        // "pre_install: command not found" / pacman "command failed to
        // execute correctly": the .INSTALL must not call pre_install or
        // post_install from the upgrade wrappers unless those functions
        // were actually generated (debtap issue #89).
        let postinst_only = ControlData {
            control_text: String::new(),
            md5sums: String::new(),
            conffiles: vec![],
            scripts: vec![script("postinst", "mkdir -p /opt/app\n")],
        };
        let out = install_file(&postinst_only, &[], ArchMode::X8664, None).unwrap();
        assert!(out.contains("post_install()"));
        assert!(out.contains("post_upgrade()"));
        assert!(!out.contains("pre_install()"));
        assert!(!out.contains("pre_upgrade()"));

        let both = ControlData {
            control_text: String::new(),
            md5sums: String::new(),
            conffiles: vec![],
            scripts: vec![
                script("preinst", "echo preparing\n"),
                script("postinst", "mkdir -p /opt/app\n"),
            ],
        };
        let out = install_file(&both, &[], ArchMode::X8664, None).unwrap();
        assert!(out.contains("pre_install()"));
        assert!(out.contains("pre_upgrade() {\npre_install\n}"));
        assert!(out.contains("post_upgrade() {\npost_install\n}"));
    }

    #[test]
    fn usr_local_app_dirs_kept_in_scripts() {
        // debtap rewrites " /usr/local/ " -> " /usr/ " in script text, but
        // only bin/sbin/games/lib* are relocated in the package - an app
        // dir like /usr/local/awesun stays put, so rewriting its script
        // references points them at files that do not exist (awesun:
        // pre_remove failed with "common.sh: No such file or directory").
        let cdata = ControlData {
            control_text: String::new(),
            md5sums: String::new(),
            conffiles: vec![],
            scripts: vec![script(
                "prerm",
                "source /usr/local/awesun/scripts/common.sh\ncp /usr/local/bin/tool /usr/bin/tool\n",
            )],
        };
        let out = install_file(&cdata, &[], ArchMode::X8664, None).unwrap();
        // app dir reference keeps its real (shipped) location
        assert!(out.contains("source /usr/local/awesun/scripts/common.sh"));
        // relocated dirs are still rewritten
        assert!(out.contains("cp /usr/bin/tool /usr/bin/tool"));
        assert!(!out.contains("/usr/local/bin/tool"));
    }

    #[test]
    fn dangling_ln_targets_flagged() {
        // Nice-linux.deb: the postinst links to a pre-rename binary name
        let text = "post_install() {\nln -s /usr/share/Nice/Nice /usr/bin/Nice\nchmod +x /usr/bin/Nice\n}\n";
        let payload: std::collections::HashSet<String> =
            ["usr/share/Nice/Nice加速".to_string()].into();
        let out = dangling_symlinks(text, &payload);
        assert_eq!(
            out,
            vec![(
                "/usr/bin/Nice".to_string(),
                "/usr/share/Nice/Nice".to_string()
            )]
        );
    }

    #[test]
    fn ln_targets_within_package_not_flagged() {
        let text =
            "ln -sf '/usr/lib/app/agent' /usr/bin/agent\nln -s ../share/app/data /usr/bin/app\n";
        let payload: std::collections::HashSet<String> = [
            "usr/lib/app/agent".to_string(),
            "usr/share/app/data".to_string(),
        ]
        .into();
        assert!(dangling_symlinks(text, &payload).is_empty());
    }

    #[test]
    fn ln_variable_targets_skipped() {
        let text = "ln -s $pkgdir/opt/app /usr/bin/app\n";
        let payload: std::collections::HashSet<String> = std::collections::HashSet::new();
        assert!(dangling_symlinks(text, &payload).is_empty());
    }

    #[test]
    fn ln_t_form_expanded() {
        let text = "ln -s -t /usr/bin /opt/app/cli /opt/app/gui\n";
        let payload: std::collections::HashSet<String> = ["opt/app/cli".to_string()].into();
        let out = dangling_symlinks(text, &payload);
        assert_eq!(
            out,
            vec![("/usr/bin/gui".to_string(), "/opt/app/gui".to_string())]
        );
    }
}
