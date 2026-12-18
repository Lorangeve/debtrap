use bpaf::Bpaf;
use debtrap_core as core;
use debtrap_core::control::Control;
use debtrap_core::{deb, index, mtree, package, pkgbuild, pkginfo, store};
use rust_i18n::t;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use termcolor::{Color, ColorChoice, ColorSpec, StandardStream, WriteColor};

rust_i18n::i18n!("locales", fallback = "en");

/// Locale detection: DEBTRAP_LANG overrides, then the standard LC_ALL >
/// LC_MESSAGES > LANG chain. Only the bundled locales are offered; anything
/// unknown falls back to English.
fn detect_locale() -> &'static str {
    for var in ["DEBTRAP_LANG", "LC_ALL", "LC_MESSAGES", "LANG"] {
        let Ok(v) = std::env::var(var) else { continue };
        let loc = locale_of(&v);
        if let Some(l) = loc {
            return l;
        }
    }
    "en"
}

/// Map one env value to a bundled locale (None = skip this var).
fn locale_of(v: &str) -> Option<&'static str> {
    if v.is_empty() || v == "C" || v == "POSIX" {
        return None;
    }
    let base = v.split('.').next().unwrap_or(v);
    let base = base.split('@').next().unwrap_or(base);
    if base.starts_with("zh") {
        return Some("zh-CN"); // simplified Chinese is the only bundled variant
    }
    Some("en")
}

#[derive(Debug, Clone, Bpaf)]
#[bpaf(options, version)]
#[allow(dead_code)] // compat flags for debtap parity land in P1/P3
enum Opts {
    /// Parse and display metadata of a .deb package
    #[bpaf(command)]
    Meta {
        /// Emit machine-readable JSON
        #[bpaf(long)]
        json: bool,
        /// Include the complete file list in the output
        #[bpaf(long)]
        list: bool,
        /// Path to the .deb package
        #[bpaf(positional("DEB"))]
        path: PathBuf,
    },
    /// Download databases and build the file-to-package index
    #[bpaf(command)]
    Sync {
        /// Sync only the Debian main sources (skip non-free/contrib)
        #[bpaf(long)]
        only_debian: bool,
        /// Also sync an Ubuntu suite by codename, or 'auto' for the latest stable
        #[bpaf(long, argument("CODENAME"))]
        ubuntu: Option<String>,
    },
    /// Query the generated file-to-package index
    #[bpaf(command)]
    Files {
        /// Which package(s) own this file path
        #[bpaf(long, argument("PATH"))]
        owner: Option<String>,
        /// Which files belong to this package
        #[bpaf(long, argument("PKG"))]
        pkg: Option<String>,
        /// Show index statistics
        #[bpaf(long)]
        stats: bool,
        /// Query this index file (TSV or Contents .gz) instead of the built index
        #[bpaf(long, argument("FILE"))]
        index: Option<PathBuf>,
        /// Emit machine-readable JSON
        #[bpaf(long)]
        json: bool,
    },
    /// Convert a .deb package into an Arch Linux package (formal parsing)
    #[bpaf(command)]
    Convert {
        /// Output directory for the generated package
        #[bpaf(short, long, argument("DIR"))]
        output: Option<PathBuf>,
        /// Bypass all questions, except for editing metadata (compat, P1+)
        #[bpaf(short)]
        quiet: bool,
        /// Bypass all questions (compat, P1+)
        #[bpaf(short('Q'))]
        force_quiet: bool,
        /// Skip all interactive prompts and use default values
        #[bpaf(long)]
        skip: bool,
        /// Create a pseudo-64-bit package from a 32-bit .deb (P3)
        #[bpaf(short('s'))]
        pseudo: bool,
        /// Wipeout version constraints from dependencies (P1)
        #[bpaf(short('w'), long("wipeout"))]
        wipeout: bool,
        /// Additionally generate a PKGBUILD
        #[bpaf(short, long("pkgbuild"))]
        pkgbuild: bool,
        /// Generate only a PKGBUILD
        #[bpaf(short('P'), long("Pkgbuild"))]
        pkgbuild_only: bool,
        /// Keep Debian multiarch dirs like usr/lib/x86_64-linux-gnu (debtap
        /// parity); by default they collapse into usr/lib, where Arch
        /// actually searches (beyond debtap)
        #[bpaf(long)]
        keep_multiarch: bool,
        /// Path to the .deb package
        #[bpaf(positional("DEB"))]
        path: PathBuf,
    },
}

fn main() {
    rust_i18n::set_locale(detect_locale());
    let opts = opts().run();
    if let Err(e) = dispatch(opts) {
        // piping into head is not an error
        if e.downcast_ref::<io::Error>()
            .map(|e| e.kind() == io::ErrorKind::BrokenPipe)
            .unwrap_or(false)
        {
            return;
        }
        let mut se = stderr_stream();
        let _ = se.set_color(ColorSpec::new().set_bold(true).set_fg(Some(Color::Red)));
        let _ = write!(se, "error: ");
        let _ = se.reset();
        eprintln!("{e}");
        let mut cause = e.source();
        while let Some(err) = cause {
            eprintln!("  {err}");
            cause = err.source();
        }
        std::process::exit(1);
    }
}

fn dispatch(opts: Opts) -> Result<(), Box<dyn std::error::Error>> {
    match opts {
        Opts::Meta { path, json, list } => cmd_meta(&path, json, list),
        Opts::Sync {
            only_debian,
            ubuntu,
        } => cmd_sync(only_debian, ubuntu),
        Opts::Files {
            owner,
            pkg,
            stats,
            index,
            json,
        } => cmd_files(owner, pkg, stats, index, json),
        Opts::Convert {
            path,
            output,
            quiet,
            force_quiet,
            skip,
            pseudo,
            wipeout,
            pkgbuild,
            pkgbuild_only,
            keep_multiarch,
        } => cmd_convert(
            &path,
            output,
            pkgbuild,
            pkgbuild_only,
            pseudo,
            wipeout,
            quiet,
            force_quiet,
            skip,
            keep_multiarch,
        ),
    }
}

// ---------------------------------------------------------------- colors --

fn color_choice() -> ColorChoice {
    // NO_COLOR spec: honor it only when set to a non-empty value
    match std::env::var_os("NO_COLOR") {
        Some(v) if !v.is_empty() => ColorChoice::Never,
        _ => ColorChoice::Auto,
    }
}

fn stdout_stream() -> StandardStream {
    StandardStream::stdout(color_choice())
}

fn stderr_stream() -> StandardStream {
    StandardStream::stderr(color_choice())
}

/// green bold "==> " progress line (debtap style)
fn step(msg: &str) {
    let mut o = stdout_stream();
    let _ = o.set_color(ColorSpec::new().set_bold(true).set_fg(Some(Color::Green)));
    let _ = write!(o, "==> ");
    let _ = o.reset();
    let _ = o.set_color(ColorSpec::new().set_bold(true));
    let _ = writeln!(o, "{msg}");
    let _ = o.reset();
}

/// yellow "warn: " line on stderr
fn warn(msg: &str) {
    let mut o = stderr_stream();
    let _ = o.set_color(ColorSpec::new().set_bold(true).set_fg(Some(Color::Yellow)));
    let _ = write!(o, "warn: ");
    let _ = o.reset();
    eprintln!("{msg}");
}

fn meta_section(w: &mut StandardStream, name: &str) -> io::Result<()> {
    w.set_color(ColorSpec::new().set_bold(true).set_fg(Some(Color::Cyan)))?;
    writeln!(w)?;
    writeln!(w, "◆ {name}")?;
    w.reset()
}

fn meta_kv(w: &mut StandardStream, key: &str, value: &str) -> io::Result<()> {
    w.set_color(ColorSpec::new().set_bold(true))?;
    write!(w, "  {:<16}", key)?;
    w.reset()?;
    writeln!(w, "{value}")
}

/// dependency-style value: package names green, version constraints dimmed
fn meta_kv_rel(w: &mut StandardStream, key: &str, value: &str) -> io::Result<()> {
    w.set_color(ColorSpec::new().set_bold(true))?;
    write!(w, "  {:<16}", key)?;
    w.reset()?;
    let items: Vec<&str> = value
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            w.set_color(ColorSpec::new().set_dimmed(true))?;
            write!(w, ", ")?;
            w.reset()?;
        }
        let cut = item.find(['(', '<', '>', '=']).unwrap_or(item.len());
        let name = item[..cut].trim_end();
        let rest = &item[cut..];
        w.set_color(ColorSpec::new().set_fg(Some(Color::Green)))?;
        write!(w, "{name}")?;
        w.reset()?;
        if !rest.is_empty() {
            w.set_color(ColorSpec::new().set_dimmed(true))?;
            write!(w, " {rest}")?;
            w.reset()?;
        }
    }
    writeln!(w)
}

/// Localized label for a control field; unknown fields fall back to the
/// raw lowercased key (a missing rust-i18n translation resolves to a
/// locale-prefixed key like "en.meta.label.vendor").
fn meta_label(field: &str) -> String {
    let k = field.to_ascii_lowercase().replace('-', "_");
    let key = format!("meta.label.{k}");
    let tr = t!(&key);
    if tr.ends_with(&key) {
        k
    } else {
        tr.to_string()
    }
}

// ----------------------------------------------------------------- text --

fn wrap_text(s: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    for para in s.lines() {
        let mut line = String::new();
        for word in para.split_whitespace() {
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
                out.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        out.push(line);
    }
    out
}

fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut u = 0usize;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

const META_KNOWN: &[&str] = &[
    "Package",
    "Version",
    "Architecture",
    "Section",
    "Priority",
    "Maintainer",
    "Homepage",
    "Installed-Size",
    "Description",
    "Depends",
    "Pre-Depends",
    "Recommends",
    "Suggests",
    "Enhances",
    "Conflicts",
    "Breaks",
    "Replaces",
    "Provides",
    "Source",
];

fn print_meta_human(
    path: &Path,
    control: &Control,
    cdata: &deb::ControlData,
    scan: &deb::DataScan,
    list: bool,
    bundled_tls: &[core::tls::Finding],
) -> io::Result<()> {
    let mut o = stdout_stream();
    let w = &mut o;

    let name = control.get_ci("Package").unwrap_or("(unknown)");
    let ver = control.get_ci("Version").unwrap_or("");
    let arch = control.get_ci("Architecture").unwrap_or("");

    // headline: name version [arch] - path
    w.set_color(ColorSpec::new().set_bold(true).set_fg(Some(Color::Green)))?;
    write!(w, "{name}")?;
    w.reset()?;
    w.set_color(ColorSpec::new().set_bold(true))?;
    write!(w, " {ver}")?;
    w.reset()?;
    w.set_color(ColorSpec::new().set_dimmed(true))?;
    writeln!(w, " [{arch}] - {}", path.display())?;
    w.reset()?;

    meta_section(w, &t!("meta.identity"))?;
    meta_kv(w, &t!("meta.label.package"), name)?;
    meta_kv(w, &t!("meta.label.version"), ver)?;
    meta_kv(w, &t!("meta.label.architecture"), arch)?;
    if let Some(v) = control.get_ci("Source") {
        meta_kv(w, &meta_label("Source"), v)?;
    }
    if let Some(v) = control.get_ci("Section") {
        meta_kv(w, &meta_label("Section"), v)?;
    }
    if let Some(v) = control.get_ci("Priority") {
        meta_kv(w, &meta_label("Priority"), v)?;
    }
    if let Some(v) = control.get_ci("Maintainer") {
        meta_kv(w, &meta_label("Maintainer"), v)?;
    }
    if let Some(v) = control.get_ci("Homepage") {
        meta_kv(w, &meta_label("Homepage"), v)?;
    }
    let size_line = match control.get_ci("Installed-Size") {
        Some(kib) => format!(
            "{} (control: {} KiB)",
            human_bytes(scan.installed_size),
            kib
        ),
        None => human_bytes(scan.installed_size),
    };
    meta_kv(w, &meta_label("Installed-Size"), &size_line)?;

    meta_section(w, &t!("meta.relations"))?;
    for key in [
        "Depends",
        "Pre-Depends",
        "Recommends",
        "Suggests",
        "Enhances",
        "Conflicts",
        "Breaks",
        "Replaces",
        "Provides",
    ] {
        if let Some(v) = control.get_ci(key) {
            meta_kv_rel(w, &meta_label(key), v)?;
        }
    }

    meta_section(w, &t!("meta.description"))?;
    let desc = control.get_ci("Description").unwrap_or("(none)");
    for line in wrap_text(desc, 92) {
        writeln!(w, "  {line}")?;
    }

    let other: Vec<(&String, &String)> = control
        .fields
        .iter()
        .filter(|(k, _)| !META_KNOWN.iter().any(|n| n.eq_ignore_ascii_case(k)))
        .collect();
    if !other.is_empty() {
        meta_section(w, &t!("meta.other"))?;
        for (k, v) in other {
            meta_kv(w, &meta_label(k), v)?;
        }
    }

    meta_section(w, &t!("meta.contents"))?;
    meta_kv(
        w,
        &t!("meta.label.data"),
        &format!(
            "{} files, {} dirs, {} symlinks, {} hardlinks",
            scan.files, scan.dirs, scan.symlinks, scan.hardlinks
        ),
    )?;
    if !bundled_tls.is_empty() {
        let joined: Vec<String> = bundled_tls
            .iter()
            .map(|f| format!("{} ({})", f.path, f.kind_label()))
            .collect();
        for line in wrap_text(&joined.join(", "), 92) {
            meta_kv(w, &t!("meta.label.bundled_tls"), &line)?;
        }
    }
    let scripts = cdata
        .scripts
        .iter()
        .map(|(n, _)| n.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    meta_kv(
        w,
        &t!("meta.label.scripts"),
        if scripts.is_empty() {
            "(none)"
        } else {
            &scripts
        },
    )?;
    let conffiles = cdata.conffiles.join(", ");
    if conffiles.is_empty() {
        meta_kv(w, &t!("meta.label.conffiles"), "(none)")?;
    } else {
        for line in wrap_text(&conffiles, 92) {
            meta_kv(w, "conffiles", &line)?;
        }
    }
    if list {
        for e in &scan.entries {
            w.set_color(ColorSpec::new().set_dimmed(true))?;
            write!(w, "  {:9}", e.kind)?;
            w.reset()?;
            writeln!(w, " {}", e.path)?;
        }
    }
    w.reset()?;
    Ok(())
}

// ------------------------------------------------------------- commands --

fn cmd_meta(path: &Path, json: bool, list: bool) -> Result<(), Box<dyn std::error::Error>> {
    let package = deb::open(path)?;
    let cdata = deb::read_control_tar(&package.control_tar)?;
    let control = Control::parse(&cdata.control_text);
    // entries are always collected so the bundled-TLS scan can run; JSON output
    // keeps the documented shape by dropping them again when --list is not passed
    let scan = deb::scan_data_tar(&package.data_tar, true)?;
    let bundled_tls = core::tls::scan_entries(scan.entries.iter());

    #[derive(serde::Serialize)]
    struct DataOut<'a> {
        files: u64,
        dirs: u64,
        symlinks: u64,
        hardlinks: u64,
        installed_size: u64,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        entries: Vec<&'a deb::EntryInfo>,
    }

    #[derive(serde::Serialize)]
    struct MetaOut<'a> {
        path: String,
        control: &'a Control,
        maintainer_scripts: Vec<String>,
        conffiles: &'a [String],
        data: DataOut<'a>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        bundled_tls: Vec<core::tls::Finding>,
    }
    let out = MetaOut {
        path: path.display().to_string(),
        control: &control,
        maintainer_scripts: cdata.scripts.iter().map(|(n, _)| n.clone()).collect(),
        conffiles: &cdata.conffiles,
        data: DataOut {
            files: scan.files,
            dirs: scan.dirs,
            symlinks: scan.symlinks,
            hardlinks: scan.hardlinks,
            installed_size: scan.installed_size,
            entries: if list {
                scan.entries.iter().collect()
            } else {
                Vec::new()
            },
        },
        bundled_tls,
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        print_meta_human(path, &control, &cdata, &scan, list, &out.bundled_tls)?;
    }
    Ok(())
}

fn cmd_sync(only_debian: bool, ubuntu: Option<String>) -> Result<(), Box<dyn std::error::Error>> {
    let st = store::Store::new().ok_or_else(|| t!("error.xdg_unavailable").to_string())?;
    let cfg = core::config::load(&st).map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
    match ubuntu.as_deref() {
        None => eprintln!("note: Ubuntu source skipped; pass --ubuntu CODENAME (or 'auto' for the latest stable) to include it"),
        Some("auto") => {
            print!("{}", t!("sync.detecting"));
            io::stdout().flush()?;
            match core::index::detect_ubuntu_latest() {
                Some(c) => println!("{c}"),
                None => println!("{}", t!("sync.detect_failed")),
            }
        }
        Some(_) => {}
    }
    let mut downloading = |url: &str| println!("{}", t!("sync.downloading", url = url));
    let report = core::index::sync(&st, &cfg, only_debian, ubuntu.as_deref(), &mut downloading)?;
    for s in &report.sources {
        println!(
            "{}",
            t!(
                "sync.synced_paths",
                name = s.name,
                bytes = human_bytes(s.bytes),
                count = s.lines,
                url = s.url
            )
        );
    }
    for s in &report.lists {
        println!(
            "{}",
            t!(
                "sync.synced_names",
                name = s.name,
                bytes = human_bytes(s.bytes),
                count = s.lines,
                url = s.url
            )
        );
    }
    if let Some(arch) = &report.arch {
        println!(
            "{}",
            t!(
                "sync.arch_indexed",
                repos = arch.repos.join(","),
                files = arch.files_lines,
                provides = arch.provides_lines
            )
        );
        if let Some(n) = arch.base_closure {
            println!("{}", t!("sync.base_closure", count = n));
        } else {
            eprintln!("{}", t!("sync.note_base_missing"));
        }
    } else {
        eprintln!("{}", t!("sync.note_arch_skipped"));
    }
    println!(
        "{}",
        t!("sync.index_written", path = report.data_dir.display())
    );
    println!(
        "{}",
        t!("sync.raw_cache", path = report.cache_dir.display())
    );
    Ok(())
}

fn cmd_files(
    owner: Option<String>,
    pkg: Option<String>,
    stats: bool,
    index: Option<PathBuf>,
    json: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let files: Vec<PathBuf> = match index {
        Some(p) => vec![p],
        None => {
            let st = store::Store::new().ok_or_else(|| t!("error.xdg_unavailable").to_string())?;
            let f = index::default_index_files(&st);
            if f.is_empty() {
                return Err(t!("error.no_index").into());
            }
            f
        }
    };
    if owner.is_none() && pkg.is_none() && !stats {
        return Err(t!("error.nothing_to_do").into());
    }
    let out = core::index::query(&files, owner.as_deref(), pkg.as_deref(), stats)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        let mut o = stdout_stream();
        for p in &out.owner {
            o.set_color(ColorSpec::new().set_dimmed(true))?;
            write!(o, "owner of {}: ", owner.clone().unwrap_or_default())?;
            o.reset()?;
            writeln!(o, "{p}")?;
        }
        for p in &out.package {
            writeln!(o, "{p}")?;
        }
        if let Some(s) = &out.stats {
            o.set_color(ColorSpec::new().set_dimmed(true))?;
            write!(o, "total indexed paths: ")?;
            o.reset()?;
            writeln!(o, "{}", s.total_paths)?;
            for (name, n) in &s.per_index {
                o.set_color(ColorSpec::new().set_dimmed(true))?;
                write!(o, "  {name}: ")?;
                o.reset()?;
                writeln!(o, "{n}")?;
            }
        }
        if out.owner.is_empty() && out.package.is_empty() && out.stats.is_none() {
            o.set_color(ColorSpec::new().set_dimmed(true))?;
            writeln!(o, "(no matches)")?;
            o.reset()?;
        }
        o.reset()?;
    }
    Ok(())
}

// ------------------------------------------------------- interactive --

fn stdin_is_tty() -> bool {
    use std::io::IsTerminal as _;
    std::io::stdin().is_terminal()
}

/// debtap asks questions unless -q/-Q; a non-interactive stdin (piping,
/// CI) degrades to quiet behaviour instead of hanging.
fn packager_prompt_enabled(quiet: bool, force_quiet: bool) -> bool {
    !quiet && !force_quiet && stdin_is_tty()
}

/// The .PKGINFO/.INSTALL editor question: -q keeps it, only -Q skips it
/// (debtap 3215).
fn editor_prompt_enabled(force_quiet: bool) -> bool {
    !force_quiet && stdin_is_tty()
}

fn prompt_packager() -> String {
    print!("{}", t!("prompt.packager"));
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
    let name = line.trim().to_string();
    if name.is_empty() {
        std::env::var("PACKAGER").unwrap_or_else(|_| "Unknown Packager".to_string())
    } else {
        name
    }
}

fn prompt_license() -> Vec<String> {
    print!("{}", t!("prompt.license"));
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
    let items: Vec<String> = line
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    if items.is_empty() {
        vec!["custom".to_string()]
    } else {
        items
    }
}

/// debtap's editor question: open the generated .PKGINFO/.INSTALL in the
/// user's editor and pick the content back up.
fn prompt_editor(files: &mut [(&'static str, String)]) -> Result<(), Box<dyn std::error::Error>> {
    let names = files
        .iter()
        .map(|(n, _)| *n)
        .collect::<Vec<_>>()
        .join(" and ");
    print!("{}", t!("prompt.editor", names = names));
    let _ = io::stdout().flush();
    let mut choice = String::new();
    let _ = io::stdin().read_line(&mut choice);
    let editor = match choice.trim() {
        "1" => "vi".to_string(),
        "2" => "nano".to_string(),
        "3" => match std::env::var("EDITOR") {
            Ok(e) => e,
            Err(_) => {
                eprintln!("{}", t!("prompt.editor_missing"));
                return Ok(());
            }
        },
        "4" => {
            print!("{}", t!("prompt.custom_editor"));
            let _ = io::stdout().flush();
            let mut cmd = String::new();
            let _ = io::stdin().read_line(&mut cmd);
            let cmd = cmd.trim().to_string();
            if cmd.is_empty() {
                eprintln!("{}", t!("prompt.custom_missing"));
                return Ok(());
            }
            cmd
        }
        _ => return Ok(()),
    };
    let dir = tempfile::tempdir()?;
    let mut paths = Vec::new();
    for (name, content) in files.iter() {
        let p = dir.path().join(name);
        std::fs::write(&p, content)?;
        paths.push(p);
    }
    let cmd = format!(
        "{editor} {}",
        paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(" ")
    );
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(&cmd)
        .status()?;
    if status.success() {
        for (i, p) in paths.iter().enumerate() {
            if let Ok(new) = std::fs::read_to_string(p) {
                files[i].1 = new;
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_convert(
    path: &Path,
    output: Option<PathBuf>,
    pkgbuild: bool,
    pkgbuild_only: bool,
    pseudo: bool,
    wipeout: bool,
    quiet: bool,
    force_quiet: bool,
    skip: bool,
    keep_multiarch: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    // --skip is the explicit "never ask" form: it implies -q (packager /
    // license questions) and -Q (the .PKGINFO/.INSTALL editor question)
    let quiet = quiet || skip;
    let force_quiet = force_quiet || skip;
    let interactive = packager_prompt_enabled(quiet, force_quiet);
    let (packager, license) = if interactive {
        (prompt_packager(), prompt_license())
    } else {
        ("Unknown Packager".to_string(), vec!["custom".to_string()])
    };
    let ropts = pkginfo::RenderOpts {
        packager: packager.clone(),
        header_packager: if interactive {
            packager.clone()
        } else {
            String::new()
        },
        license: license.clone(),
    };
    // -p/-P generate a PKGBUILD; -w wipes dependency version constraints
    // (engine flag); -s builds a pseudo-64-bit package from an i386 .deb.
    step(&t!("convert.reading", path = path.display()));
    let package = deb::open(path)?;
    let cdata = deb::read_control_tar(&package.control_tar)?;
    core::scripts::validate_scripts(&cdata)?;
    let control = Control::parse(&cdata.control_text);
    let mut ident =
        pkginfo::identity(&control).ok_or("control file is missing Package or Version")?;
    let control_i386 = control
        .get_ci("Architecture")
        .map(|a| a.contains("i386"))
        .unwrap_or(false);
    if pseudo && !control_i386 {
        warn(&t!("warn.pseudo_needs_i386"));
    }
    let pseudo = pseudo && control_i386;

    // translation engine: config extras + synced indexes (best effort)
    let engine = match store::Store::new() {
        Some(st) => match core::config::load(&st) {
            Ok(cfg) => core::translate::Engine::load(&st, &cfg),
            Err(e) => {
                warn(&format!("config ignored: {e}"));
                core::translate::Engine::load(&st, &core::config::Config::default())
            }
        },
        None => core::translate::Engine::default(),
    };
    let engine = engine
        .with_self_name(&ident.name)
        .with_python_version(control.get_ci("Python-Version").map(str::to_string))
        .with_wipeout(wipeout);

    // PKGBUILD location (debtap parity): <out>/<pkgname>-PKGBUILD, where out
    // is -o DIR, or the directory holding the .deb when -o is absent.
    let pkgbuild_base = match &output {
        Some(dir) => dir.clone(),
        None => path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(".")),
    };
    let pkgbuild_dir = pkgbuild_base.join(format!("{}-PKGBUILD", ident.name));
    let out_dir = output.unwrap_or_else(|| PathBuf::from("."));

    if pkgbuild_only {
        step(&t!("convert.gen_pkgbuild"));
        // no extraction and no .pkg.tar: scanning is enough for the -bin rule
        let scan = deb::scan_data_tar(&package.data_tar, true)?;
        let lplan = core::layout::plan(&scan.entries, control_i386, pseudo, keep_multiarch);
        let mut has_usr_bin = core::layout::has_usr_bin_after(&scan.entries, &lplan);
        if pseudo {
            apply_pseudo_identity(&mut ident, &lplan, has_usr_bin);
            has_usr_bin = false;
        }
        let r = translate_deps(&engine, &control, &[]);
        let rel = pkginfo::Relations {
            depends: r.depends.clone(),
            conflicts: translate_fields(&engine, &control, &["Conflicts", "Breaks"]),
            provides: translate_fields(&engine, &control, &["Provides"]),
            replaces: translate_fields(&engine, &control, &["Replaces"]),
            optdepends: optdepends(&engine, &control, &r.depends),
        };
        // maintainer-script conversion needs only the control tar; TLS
        // detection is skipped here (no extraction)
        let arch_mode = if pseudo {
            core::scripts::ArchMode::Pseudo
        } else if control_i386 {
            core::scripts::ArchMode::I386
        } else {
            core::scripts::ArchMode::X8664
        };
        let scripts_install = core::scripts::install_file(&cdata, &rel.depends, arch_mode, None);
        let text = pkgbuild_text(
            &control,
            &ident,
            &cdata,
            has_usr_bin,
            &package.data_member,
            path,
            &rel,
            &ropts,
            core::layout::pkg_install(&lplan, scripts_install.is_some()),
        )?;
        write_pkgbuild(&pkgbuild_dir, &text, scripts_install.as_deref())?;
        return Ok(());
    }

    step(&t!(
        "convert.extracting",
        name = ident.name,
        ver = ident.ver,
        arch = ident.arch
    ));
    let extract = |tmp: tempfile::TempDir| {
        let entries = deb::extract_data_tar(&package.data_tar, tmp.path())?;
        Ok((tmp, entries))
    };
    let (tmp, mut extracted) = match tempfile::TempDir::new().and_then(extract) {
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::QuotaExceeded | io::ErrorKind::StorageFull
            ) =>
        {
            // The failed TempDir has been dropped, releasing its quota.
            step(&t!("convert.retry_extract", dir = out_dir.display()));
            std::fs::create_dir_all(&out_dir)?;
            extract(tempfile::TempDir::new_in(&out_dir)?)?
        }
        result => result?,
    };

    // FHS layout fixes (applied to the tree and recorded for the PKGBUILD)
    let lplan = core::layout::plan(
        &extracted.iter().map(|e| e.info.clone()).collect::<Vec<_>>(),
        control_i386,
        pseudo,
        keep_multiarch,
    );
    if lplan.moves.is_empty() {
        step(&t!("convert.layout_none"));
    } else {
        step(&t!("convert.layout_n", count = lplan.moves.len()));
        core::layout::apply(tmp.path(), &mut extracted, &lplan)?;
    }

    step(&t!("convert.scan_tls"));
    let tls_findings = core::tls::scan_details(tmp.path(), &extracted);
    let mut tls_note: Option<String> = None;
    let mut tls_standalone: Option<String> = None;
    if !tls_findings.is_empty() {
        for f in &tls_findings {
            warn(&t!(
                "warn.tls_bundled",
                path = f.path,
                kind = f.kind_label()
            ));
        }
        let nss_root = core::tls::has_bundled_nss_root(&extracted);
        if tls_findings
            .iter()
            .any(|f| f.kind == core::tls::TlsKind::Nss)
            && !nss_root
        {
            warn(&t!("warn.nss_no_root"));
        }
        tls_note = Some(core::tls::note_text(&tls_findings, nss_root));
        tls_standalone = Some(core::tls::install_hook(&tls_findings, nss_root));
    }

    // ELF fallback (replaces debtap's namcap): DT_NEEDED sonames not
    // satisfied inside the package become reverse-lookup candidates
    step(&t!("convert.scan_elf"));
    let elfs = core::elf::scan_extracted(tmp.path(), &extracted).unwrap_or_default();
    let mut elf_needed: Vec<String> = Vec::new();
    for e in &elfs {
        for n in &e.needed {
            if !core::elf::dependency_is_bundled(e, n, &elfs) && !elf_needed.contains(n) {
                elf_needed.push(n.clone());
            }
        }
    }

    // full dependency translation (engine: table + reverse lookup + ELF +
    // versions + blacklist + base/self removal)
    let dr = translate_deps(&engine, &control, &elf_needed);

    step(&t!("convert.gen_pkginfo"));
    // relation fields (names translated; unmapped dropped quietly - a wrong
    // conflict/provides name is as harmful as a wrong depend name)
    let rel = pkginfo::Relations {
        depends: dr.depends.clone(),
        conflicts: translate_fields(&engine, &control, &["Conflicts", "Breaks"]),
        provides: translate_fields(&engine, &control, &["Provides"]),
        replaces: translate_fields(&engine, &control, &["Replaces"]),
        optdepends: optdepends(&engine, &control, &dr.depends),
    };

    // .INSTALL: converted maintainer scripts (qt/gtk hooks + merged TLS
    // advisory) or, when there are no scripts, the standalone TLS advisory
    let arch_mode = if pseudo {
        core::scripts::ArchMode::Pseudo
    } else if control_i386 {
        core::scripts::ArchMode::I386
    } else {
        core::scripts::ArchMode::X8664
    };
    let mut install_text =
        core::scripts::install_file(&cdata, &rel.depends, arch_mode, tls_note.as_deref())
            .or(tls_standalone);
    if install_text.is_some() {
        step(&t!("convert.gen_install"));
    }

    // symlink sanity: flag `ln -s` targets the package itself does not ship
    // (Nice-style postinst bugs) so the user can confirm or fix .INSTALL
    if let Some(inst) = &install_text {
        let payload: std::collections::HashSet<String> =
            extracted.iter().map(|e| e.info.path.clone()).collect();
        for (link, target) in core::scripts::dangling_symlinks(inst, &payload) {
            warn(&t!("warn.symlink_dangling", target = target, link = link));
        }
    }

    if pseudo {
        // pseudo-64 identity: lib32- prefix when only usr/lib32 holds files,
        // x86_64 arch (debtap 406-422, 495)
        let has_usr_bin_now = extracted
            .iter()
            .any(|e| e.info.path.starts_with("usr/bin/") && e.info.kind == "file");
        apply_pseudo_identity(&mut ident, &lplan, has_usr_bin_now);
    }
    let mut pi =
        pkginfo::render_with_relations_opts(&control, &extracted, &cdata.conffiles, &rel, &ropts);
    if editor_prompt_enabled(force_quiet) {
        let mut editable: Vec<(&'static str, String)> = vec![(".PKGINFO", pi)];
        if let Some(inst) = &install_text {
            editable.push((".INSTALL", inst.clone()));
        }
        prompt_editor(&mut editable)?;
        pi = editable[0].1.clone();
        if editable.len() > 1 {
            install_text = Some(editable[1].1.clone());
        }
    }
    step(&t!("convert.gen_mtree"));
    let mt = mtree::generate(&extracted);
    step(&t!("convert.building", count = extracted.len()));
    let built = package::build(
        tmp.path(),
        &extracted,
        &pi,
        &mt,
        install_text.as_deref(),
        &out_dir,
        &ident,
    )?;
    step(&t!("convert.wrote", path = built.path.display()));
    if dr.depends.is_empty() {
        warn(&t!("warn.depends_empty"));
    }

    if pkgbuild {
        step(&t!("convert.gen_pkgbuild"));
        let has_usr_bin = core::layout::has_usr_bin_after(
            &extracted.iter().map(|e| e.info.clone()).collect::<Vec<_>>(),
            &lplan,
        );
        let text = pkgbuild_text(
            &control,
            &ident,
            &cdata,
            has_usr_bin,
            &package.data_member,
            path,
            &rel,
            &ropts,
            core::layout::pkg_install(&lplan, install_text.is_some()),
        )?;
        write_pkgbuild(&pkgbuild_dir, &text, install_text.as_deref())?;
    }
    if tls_note.is_some() {
        warn(&t!(
            "warn.ssl_hint",
            file = core::tls::ARCH_CERT_FILE,
            dir = core::tls::ARCH_CERT_DIR
        ));
    }
    Ok(())
}

/// Translate one or more non-dependency control relation fields (Conflicts,
/// Breaks, Provides, Replaces) to Arch names via the engine, filtering
/// debtap's relation blacklist. Order preserved, duplicates dropped.
fn translate_fields(
    engine: &core::translate::Engine,
    control: &Control,
    keys: &[&str],
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for key in keys {
        let Some(v) = control.get_ci(key) else {
            continue;
        };
        for item in v.split(',') {
            for alt in item.split('|') {
                let (name, _) = core::translate::clean_one_full(alt);
                if name.is_empty() || core::translate::is_relation_blacklisted(&name) {
                    continue;
                }
                if let Some(mapped) = engine.resolve(&name) {
                    if !out.contains(&mapped) {
                        out.push(mapped);
                    }
                }
            }
        }
    }
    out
}

/// Full dependency translation through the engine, with progress/warning
/// reporting shared by both output paths.
fn translate_deps(
    engine: &core::translate::Engine,
    control: &Control,
    elf_needed: &[String],
) -> core::translate::EngineResult {
    let dep_spec = [control.get_ci("Pre-Depends"), control.get_ci("Depends")]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ");
    let dr = engine.translate_depends(&dep_spec, elf_needed);
    if dep_spec.is_empty() && elf_needed.is_empty() {
        step(&t!("convert.translate_none"));
    } else {
        step(&t!(
            "convert.translate",
            resolved = dr.depends.len(),
            unmapped = dr.unmapped.len(),
            elf = dr.elf_added.len()
        ));
    }
    for name in &dr.blacklist_dropped {
        warn(&t!("warn.dep_blacklisted", name = name));
    }
    for name in &dr.unmapped {
        warn(&t!("warn.dep_unmapped", name = name));
    }
    if !dr.elf_added.is_empty() {
        step(&format!(
            "Adding dependencies from ELF link info: {}",
            dr.elf_added.join(", ")
        ));
    }
    if !dr.added.is_empty() {
        step(&format!(
            "Adding mandatory dependencies: {}",
            dr.added.join(", ")
        ));
    }
    dr
}

/// Recommends/Suggests translated into `optdepend` entries (debtap converts
/// them instead of dropping), excluding names already in depends.
fn optdepends(
    engine: &core::translate::Engine,
    control: &Control,
    depends: &[String],
) -> Vec<String> {
    let out: Vec<String> = translate_fields(engine, control, &["Recommends", "Suggests"])
        .into_iter()
        .filter(|o| !depends.iter().any(|d| entry_name_plain(d) == o))
        .collect();
    if !out.is_empty() {
        step(&t!("convert.optdepends", list = out.join(", ")));
    }
    out
}

/// Name of a possibly versioned depend entry for optdepend dedup
/// (`foo>=1.2` -> `foo`).
fn entry_name_plain(e: &str) -> &str {
    match e.find(['=', '<', '>']) {
        Some(i) => &e[..i],
        None => e,
    }
}

/// -s pseudo-64 identity: prefix lib32- when the payload's files live in
/// usr/lib32 and there is no usr/bin content; arch becomes x86_64
/// (debtap 406-422, 495).
fn apply_pseudo_identity(
    ident: &mut pkginfo::PkgIdentity,
    lplan: &core::layout::Plan,
    has_usr_bin: bool,
) {
    let moves_to_lib32 = lplan.moves.iter().any(|m| m.to == "usr/lib32");
    if moves_to_lib32 && !has_usr_bin && !ident.name.starts_with("lib32-") {
        ident.name = format!("lib32-{}", ident.name);
    }
    ident.arch = "x86_64".to_string();
}

/// Assemble the PKGBUILD from control + identity data. `rel` carries the
/// Arch names translated by the engine so PKGBUILD and .PKGINFO agree.
#[allow(clippy::too_many_arguments)]
fn pkgbuild_text(
    control: &Control,
    ident: &pkginfo::PkgIdentity,
    cdata: &deb::ControlData,
    has_usr_bin: bool,
    data_member: &str,
    deb_path: &Path,
    rel: &pkginfo::Relations,
    meta: &pkginfo::RenderOpts,
    install: pkgbuild::PkgInstall,
) -> Result<String, Box<dyn std::error::Error>> {
    let deb_bytes = std::fs::read(deb_path)?;
    let backup: Vec<String> = cdata
        .conffiles
        .iter()
        .map(|c| c.trim_start_matches('/').to_string())
        .collect();
    // pkgdesc is the Debian synopsis: the text on the Description: line
    // itself. The parsed field is unfolded into one long line, so read it
    // from the raw control text instead; the long description would not fit
    // a single-line shell string anyway.
    let desc = cdata
        .control_text
        .lines()
        .find(|l| l.to_ascii_lowercase().starts_with("description:"))
        .and_then(|l| l.split_once(':'))
        .map(|(_, v)| v.trim().to_string())
        .unwrap_or_default();
    Ok(pkgbuild::render(&pkgbuild::Input {
        name: ident.name.clone(),
        ver: ident.ver.clone(),
        desc,
        url: control.get_ci("Homepage").map(str::to_string),
        arch: ident.arch.clone(),
        packager: meta.header_packager.clone(),
        license: meta.license.clone(),
        depends: rel.depends.clone(),
        optdepends: rel.optdepends.clone(),
        conflicts: rel.conflicts.clone(),
        provides: rel.provides.clone(),
        replaces: rel.replaces.clone(),
        backup,
        has_usr_bin,
        data_member: data_member.to_string(),
        sha512: pkgbuild::sha512_hex(&deb_bytes),
        install,
    }))
}

fn write_pkgbuild(
    dir: &Path,
    text: &str,
    install_hook: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    // debtap removes any previous <pkgname>-PKGBUILD directory first
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join("PKGBUILD"), text)?;
    if let Some(hook) = install_hook {
        // debtap ships the .INSTALL beside the PKGBUILD as <pkgname>.install
        let pkgname = text
            .lines()
            .find(|l| l.starts_with("pkgname="))
            .map(|l| l.trim_start_matches("pkgname=").trim().to_string())
            .unwrap_or_else(|| "package".to_string());
        std::fs::write(dir.join(format!("{pkgname}.install")), hook)?;
        step(&t!(
            "pkgbuild.located_install",
            install = format!("{pkgname}.install"),
            path = dir.display()
        ));
        return Ok(());
    }
    step(&t!("pkgbuild.located", path = dir.display()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_mapping() {
        assert_eq!(locale_of("zh_CN.UTF-8"), Some("zh-CN"));
        assert_eq!(locale_of("zh_TW"), Some("zh-CN"));
        assert_eq!(locale_of("en_US.UTF-8"), Some("en"));
        assert_eq!(locale_of("C"), None);
        assert_eq!(locale_of(""), None);
        assert_eq!(locale_of("de_DE.UTF-8"), Some("en")); // unbundled -> en
    }

    #[test]
    fn both_locales_resolve() {
        assert_eq!(
            crate::_rust_i18n_translate("en", "convert.gen_mtree"),
            "Generating .MTREE"
        );
        assert_eq!(
            crate::_rust_i18n_translate("zh-CN", "convert.gen_mtree"),
            "生成 .MTREE"
        );
        // unknown key resolves to a locale-prefixed key
        assert_eq!(
            crate::_rust_i18n_translate("en", "no.such.key"),
            "en.no.such.key"
        );
    }

    #[test]
    fn zh_translation_loaded() {
        rust_i18n::set_locale("zh-CN");
        assert!(t!("convert.gen_pkginfo").contains("PKGINFO"));
        assert!(t!("warn.depends_empty").contains("依赖"));
        rust_i18n::set_locale("en");
        assert_eq!(t!("convert.gen_mtree"), "Generating .MTREE");
    }
}

#[cfg(test)]
mod skip_tests {
    use super::*;

    #[test]
    fn skip_flag_parses_and_defaults_off() {
        let parsed = opts()
            .run_inner(&["convert", "foo.deb", "--skip"])
            .expect("parse with --skip");
        assert!(matches!(parsed, Opts::Convert { skip: true, .. }));

        let parsed = opts()
            .run_inner(&["convert", "foo.deb"])
            .expect("parse without --skip");
        assert!(matches!(parsed, Opts::Convert { skip: false, .. }));
    }
}
