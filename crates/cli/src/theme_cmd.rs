//! `turtle-tty theme …` — list/show/set/import/install themes. Reads and
//! writes the config through `turtle-tty-config` / `turtle-tty-theme` and notifies a
//! running GUI (silently skipped when there is none).

use std::io::Write;

use turtle_tty_config::{config_file, themes_dir, ConfigStore};
use turtle_tty_ipc::{Request, ThemeInfo};
use turtle_tty_theme::ThemeLibrary;

use crate::args::Args;
use crate::{exit, CliError};

/// Entry point.
pub fn run(args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut link = crate::link::LiveLink::new();
    run_with_link(&mut link, args, out, err)
}

/// Like [`run`] with an injected link (tests).
pub fn run_with_link(
    link: &mut dyn crate::link::IpcLink,
    args: &Args,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let sub = args.positional.get(1).map(String::as_str);
    let result: Result<(), CliError> = match sub {
        None => Err(CliError::usage(
            "theme needs a subcommand: list, show NAME, current, set NAME, import FILE, install FILE",
        )),
        Some("list") => list(out),
        Some("show") => show(args, out),
        Some("current") => current(link,out),
        Some("set") => set(link, args, out),
        Some("import") => import_or_install(link, args, out, "import"),
        Some("install") => import_or_install(link, args, out, "install"),
        Some(other) => Err(CliError::usage(format!(
            "unknown theme subcommand {other:?} (list, show, current, set, import, install)"
        ))),
    };
    match result {
        Ok(()) => exit::OK,
        Err(e) => e.report(err),
    }
}

fn library() -> ThemeLibrary {
    ThemeLibrary::load(&themes_dir())
}

fn list(out: &mut dyn Write) -> Result<(), CliError> {
    let current = current_theme_name();
    let names = library().names();
    if names.is_empty() {
        let _ = writeln!(out, "no themes installed");
        return Ok(());
    }
    for name in names {
        if name.eq_ignore_ascii_case(&current) {
            let _ = writeln!(out, "* {name}");
        } else {
            let _ = writeln!(out, "  {name}");
        }
    }
    Ok(())
}

fn show(args: &Args, out: &mut dyn Write) -> Result<(), CliError> {
    let name = args
        .positional
        .get(2)
        .ok_or_else(|| CliError::usage("theme show needs a name: turtle-tty theme show NAME"))?;
    let library = library();
    let theme = library
        .get(name)
        .ok_or_else(|| CliError::not_found(format!("no theme named {name:?}")))?;
    let text = theme.to_toml();
    let _ = writeln!(out, "{text}");
    Ok(())
}

fn current_theme_name() -> String {
    match turtle_tty_config::Config::load() {
        Ok(loaded) => loaded.config.general.theme.clone().unwrap_or_default(),
        Err(_) => String::new(),
    }
}

fn current(link: &mut dyn crate::link::IpcLink, out: &mut dyn Write) -> Result<(), CliError> {
    if let Ok(response) = link.request(&Request::SetTheme { name: None }) {
        if let Ok(live) = response.into_typed::<ThemeInfo>() {
            let _ = writeln!(out, "{}", live.current);
            return Ok(());
        }
    }
    let configured = current_theme_name();
    let library = library();
    if configured.is_empty() {
        let _ = writeln!(out, "{} (built-in default)", library.default().name);
    } else {
        match library.get(&configured) {
            Some(_) => writeln!(out, "{configured}"),
            None => writeln!(out, "{configured} (not installed!)"),
        }
        .map_err(|e| CliError::error(format!("{e}")))?;
    }
    Ok(())
}

/// Sets `general.theme` and notifies a running GUI; a missing GUI is fine.
fn set(
    link: &mut dyn crate::link::IpcLink,
    args: &Args,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    let name = args
        .positional
        .get(2)
        .ok_or_else(|| CliError::usage("theme set needs a name: turtle-tty theme set NAME"))?;
    let library = library();
    let canonical = match library.get(name) {
        Some(theme) => theme.name.clone(),
        None => {
            return Err(CliError::not_found(format!(
                "no theme named {name:?} (see `turtle-tty theme list`)"
            )))
        }
    };
    ConfigStore::set_general(&config_file(), |general| {
        general.theme = Some(canonical.clone())
    })
    .map_err(|e| CliError::error(format!("{e}")))?;
    let _ = writeln!(out, "theme set to {canonical}");
    // Notify a running GUI; not running -> silently skip.
    if let Ok(resp) = link.request(&Request::SetTheme {
        name: Some(canonical.clone()),
    }) {
        if resp.ok {
            if let Ok(info) = resp.into_typed::<ThemeInfo>() {
                let _ = writeln!(out, "running GUI switched to {}", info.current);
            }
        }
    }
    Ok(())
}

/// `theme import FILE` (any supported format) and `theme install FILE`
/// (a turtle-tty TOML theme); both end in the user's theme directory.
fn import_or_install(
    link: &mut dyn crate::link::IpcLink,
    args: &Args,
    out: &mut dyn Write,
    verb: &str,
) -> Result<(), CliError> {
    let path = args
        .positional
        .get(2)
        .ok_or_else(|| CliError::usage(format!("theme {verb} needs a file path")))?;
    let library = library();
    let theme = library
        .import_file(std::path::Path::new(path))
        .map_err(|e| CliError::error(format!("cannot import {path}: {e}")))?;
    let installed = library
        .install(&theme, &themes_dir())
        .map_err(|e| CliError::error(format!("cannot install {}: {e}", theme.name)))?;
    let _ = writeln!(out, "installed {} as {}", theme.name, installed.display());
    notify_reload(link);
    Ok(())
}

/// Best-effort `reload_config` for a running GUI (silent when none).
pub fn notify_reload(link: &mut dyn crate::link::IpcLink) {
    let _ = link.request(&Request::ReloadConfig);
}
