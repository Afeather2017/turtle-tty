//! `putty-rs import …` — pull profiles in from PuTTY and OpenSSH config.

use std::io::Write;

use putty_config::{
    import_putty_sessions, import_ssh_config, themes_dir, ConfigStore, ImportReport,
};
use putty_config::putty_import::PUTTY_SESSIONS_ROOT;
use putty_theme::ThemeLibrary;

use crate::args::Args;
use crate::link::IpcLink;
use crate::{exit, CliError};

/// Entry point.
pub fn run(args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut link = crate::link::LiveLink::new();
    run_with_link(&mut link, args, out, err)
}

/// Like [`run`] with an injected link (tests).
pub fn run_with_link(
    link: &mut dyn IpcLink,
    args: &Args,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let sub = args.positional.get(1).map(String::as_str);
    let result: Result<(), CliError> = match sub {
        None => Err(CliError::usage("import what? `import putty` or `import ssh-config`")),
        Some("putty") => import_putty(link, args, out),
        Some("ssh-config") => import_ssh(link, args, out),
        Some(other) => Err(CliError::usage(format!(
            "unknown import source {other:?} (putty, ssh-config)"
        ))),
    };
    match result {
        Ok(()) => exit::OK,
        Err(e) => e.report(err),
    }
}

fn import_putty(link: &mut dyn IpcLink, args: &Args, out: &mut dyn Write) -> Result<(), CliError> {
    let root = args.value("root").unwrap_or(PUTTY_SESSIONS_ROOT);
    let dry_run = args.has("dry-run");
    let parsed = import_putty_sessions(root);
    let (imported, skipped) = if dry_run {
        print_report(out, &parsed.report, parsed.themes.len());
        (0, 0)
    } else {
        merge_into_config(link, out, parsed)
    };
    if dry_run {
        let _ = writeln!(out, "(dry run: nothing was written)");
    } else if imported == 0 && skipped == 0 {
        let _ = writeln!(out, "nothing to import");
    }
    Ok(())
}

fn import_ssh(link: &mut dyn IpcLink, args: &Args, out: &mut dyn Write) -> Result<(), CliError> {
    let path = match args.value("file") {
        Some(path) => std::path::PathBuf::from(path),
        None => home_config(),
    };
    let dry_run = args.has("dry-run");
    let parsed = import_ssh_config(&path);
    if dry_run {
        print_report(out, &parsed.report, 0);
        let _ = writeln!(out, "(dry run: nothing was written)");
        return Ok(());
    }
    let library = ThemeLibrary::load(&themes_dir());
    let mut imported = 0usize;
    let mut skipped = 0usize;
    let mut fresh = parsed.config;
    for (name, profile) in std::mem::take(&mut fresh.profiles) {
        match add_profile_if_new(&name, &profile) {
            Ok(true) => {
                let _ = writeln!(out, "imported profile {name:?}");
                imported += 1;
            }
            Ok(false) => {
                let _ = writeln!(out, "skipped {name:?}: already exists");
                skipped += 1;
            }
            Err(e) => {
                let _ = writeln!(out, "skipped {name:?}: {e}");
                skipped += 1;
            }
        }
    }
    let _ = &library;
    print_report(out, &parsed.report, 0);
    crate::theme_cmd::notify_reload(link);
    if imported == 0 && skipped == 0 {
        let _ = writeln!(out, "nothing to import");
    }
    Ok(())
}

fn home_config() -> std::path::PathBuf {
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    std::path::PathBuf::from(home).join(".ssh").join("config")
}

fn add_profile_if_new(name: &str, profile: &putty_config::Profile) -> Result<bool, String> {
    let path = putty_config::config_file();
    let existing = ConfigStore::list_profiles(&path).map_err(|e| format!("{e}"))?;
    if existing.iter().any(|e| e.name == name) {
        return Ok(false);
    }
    ConfigStore::add_profile(&path, name, profile).map_err(|e| format!("{e}"))?;
    Ok(true)
}

/// Writes the imported profiles (skipping existing names) and themes,
/// then notifies a running GUI. Returns (imported, skipped).
fn merge_into_config(
    link: &mut dyn IpcLink,
    out: &mut dyn Write,
    parsed: putty_config::PuttyImport,
) -> (usize, usize) {
    let mut imported = 0usize;
    let mut skipped = 0usize;
    let mut fresh = parsed.config;
    for (name, profile) in std::mem::take(&mut fresh.profiles) {
        match add_profile_if_new(&name, &profile) {
            Ok(true) => {
                let _ = writeln!(out, "imported profile {name:?}");
                imported += 1;
            }
            Ok(false) => {
                let _ = writeln!(out, "skipped {name:?}: already exists");
                skipped += 1;
            }
            Err(e) => {
                let _ = writeln!(out, "skipped {name:?}: {e}");
                skipped += 1;
            }
        }
    }
    if !parsed.themes.is_empty() {
        let library = ThemeLibrary::load(&themes_dir());
        for theme in &parsed.themes {
            match library.install(theme, &themes_dir()) {
                Ok(path) => {
                    let _ = writeln!(out, "installed theme {} -> {}", theme.name, path.display());
                }
                Err(e) => {
                    let _ = writeln!(out, "warning: theme {}: {e}", theme.name);
                }
            }
        }
    }
    print_report(out, &parsed.report, parsed.themes.len());
    crate::theme_cmd::notify_reload(link);
    (imported, skipped)
}

fn print_report(out: &mut dyn Write, report: &ImportReport, theme_count: usize) {
    if !report.warnings.is_empty() {
        for warning in &report.warnings {
            let _ = writeln!(out, "warning: {warning}");
        }
    }
    for name in &report.imported {
        let _ = writeln!(out, "would import: {name:?}");
    }
    for (name, reason) in &report.skipped {
        let _ = writeln!(out, "skipped {name:?}: {reason}");
    }
    let _ = writeln!(
        out,
        "source: {} ({} imported, {} skipped, {} theme{})",
        report.source,
        report.imported.len(),
        report.skipped.len(),
        theme_count,
        if theme_count == 1 { "" } else { "s" },
    );
}
