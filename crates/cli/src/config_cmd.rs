//! `putty-rs config …` — inspect and set the general configuration.

use std::io::Write;

use putty_config::{config_dir, config_file, Config, ConfigStore};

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
        None | Some("path") => {
            let _ = writeln!(out, "{}", config_file().display());
            Ok(())
        }
        Some("show") => show(out),
        Some("get") => get(args, out),
        Some("set") => set(link, args, out),
        Some("validate") => validate(out),
        Some(other) => Err(CliError::usage(format!(
            "unknown config subcommand {other:?} (path, show, get, set, validate)"
        ))),
    };
    match result {
        Ok(()) => exit::OK,
        Err(e) => e.report(err),
    }
}

fn show(out: &mut dyn Write) -> Result<(), CliError> {
    let path = config_file();
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let _ = writeln!(out, "{}", text.trim_end());
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // The defaults, minus the empty `[profiles]` section a bare
            // `Config` serializes to (nothing is defined yet).
            let rendered = toml::to_string_pretty(&Config::default())
                .map_err(|e| CliError::error(format!("{e}")))?;
            let body = drop_trailing_empty_section(&rendered, "[profiles]");
            let _ = writeln!(
                out,
                "# {} does not exist yet; these are the defaults:\n{}# (no profiles defined)",
                path.display(),
                body,
            );
            Ok(())
        }
        Err(e) => Err(CliError::error(format!("cannot read {}: {e}", path.display()))),
    }
}

fn get(args: &Args, out: &mut dyn Write) -> Result<(), CliError> {
    let key = args
        .positional
        .get(2)
        .ok_or_else(|| CliError::usage("config get needs a KEY (dotted, e.g. theme or ssh.keepalive_secs)"))?;
    let loaded = Config::load_from(&config_file()).map_err(|e| CliError::error(format!("{e}")))?;
    let value = serde_json::to_value(&loaded.config)
        .map_err(|e| CliError::error(format!("{e}")))?;
    // The path tries, in order: as given (`profiles.dev.host`),
    // under `[general]` (`theme` -> `general.theme`) and under
    // `general.ssh` (`keepalive_secs` -> `general.ssh.keepalive_secs`).
    let candidates = [
        key.to_string(),
        format!("general.{key}"),
        format!("general.ssh.{key}"),
    ];
    let mut found: Option<&serde_json::Value> = None;
    for candidate in &candidates {
        let mut cursor = Some(&value);
        let mut ok = true;
        for part in candidate.split('.').map(str::trim).filter(|p| !p.is_empty()) {
            match cursor.and_then(|v| v.get(part)) {
                Some(next) => cursor = Some(next),
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            found = cursor;
            break;
        }
    }
    let cursor = found.ok_or_else(|| {
        CliError::not_found(format!("no setting {key:?} (see `putty-rs help config`)"))
    })?;
    // Print scalars without JSON quoting; keep structures as JSON.
    match cursor {
        serde_json::Value::String(text) => writeln!(out, "{text}"),
        other => writeln!(out, "{other}"),
    }
    .map_err(|e| CliError::error(format!("{e}")))?;
    Ok(())
}

/// `config set KEY VALUE` — [general] keys only (profiles go through
/// `profile set`).
fn set(link: &mut dyn IpcLink, args: &Args, out: &mut dyn Write) -> Result<(), CliError> {
    let rest = args.positional_from(2);
    if rest.len() != 2 {
        return Err(CliError::usage("usage: putty-rs config set KEY VALUE"));
    }
    let (key, value) = (rest[0].as_str(), rest[1].as_str());
    let path = config_file();
    ConfigStore::set_general_value(&path, key, value)
        .map_err(|e| CliError::error(format!("{e}")))?;
    let _ = writeln!(out, "{key} = {value:?}");
    crate::theme_cmd::notify_reload(link);
    Ok(())
}

fn validate(out: &mut dyn Write) -> Result<(), CliError> {
    let loaded = Config::load_from(&config_file()).map_err(|e| CliError::error(format!("{e}")))?;
    let issues = loaded.config.validate();
    for warning in &loaded.warnings {
        let _ = writeln!(out, "warning: {warning}");
    }
    if issues.is_empty() {
        let _ = writeln!(
            out,
            "{} is valid ({} profile{})",
            config_file().display(),
            loaded.config.profiles.len(),
            if loaded.config.profiles.len() == 1 { "" } else { "s" },
        );
        Ok(())
    } else {
        for issue in &issues {
            let _ = writeln!(out, "{}", issue);
        }
        Err(CliError::error(format!("{} problem(s) found", issues.len())))
    }
}

/// The configuration root (used by tests to describe where things live).
#[allow(dead_code)]
pub fn root_dir() -> std::path::PathBuf {
    config_dir()
}

/// Drops a trailing `[section]` header (and blank lines before it) when
/// nothing follows it — so default dumps do not show an empty `[profiles]`.
fn drop_trailing_empty_section(text: &str, section: &str) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    while let Some(last) = lines.last() {
        match *last {
            "" => {
                lines.pop();
            }
            header if header == section => {
                lines.pop();
                // Also the blank line that separated the section.
                if lines.last().is_some_and(|l| l.trim().is_empty()) {
                    lines.pop();
                }
            }
            _ => break,
        }
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}
