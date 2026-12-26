//! `putty-rs profile …` — profile management through `ConfigStore` (which
//! preserves the user's comments and formatting).

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

use putty_config::{
    config_file, AuthKind, Config, ConfigStore, HostKeyPolicy, Profile, ProfileKind, ProfilePatch,
    SetOpt,
};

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
        None => Err(CliError::usage(
            "profile needs a subcommand: list, add, show, set, remove, rename, default (see `putty-rs help profile`)",
        )),
        Some("list") => list(out),
        Some("add") => add(args, out),
        Some("show") => show(args, out),
        Some("set") => set(args, out),
        Some("remove") => remove(args, out),
        Some("rename") => rename(args, out),
        Some("default") => default(link, args, out),
        Some(other) => Err(CliError::usage(format!("unknown profile subcommand {other:?}"))),
    };
    match result {
        Ok(()) => {
            if matches!(sub, Some("add" | "set" | "remove" | "rename")) {
                crate::theme_cmd::notify_reload(link);
            }
            exit::OK
        }
        Err(e) => e.report(err),
    }
}

fn config_path() -> PathBuf {
    config_file()
}

fn list(out: &mut dyn Write) -> Result<(), CliError> {
    let entries = ConfigStore::list_profiles(&config_path())
        .map_err(|e| CliError::error(format!("{e}")))?;
    if entries.is_empty() {
        let _ = writeln!(out, "no profiles (add one with `putty-rs profile add --name N --host H`)");
        return Ok(());
    }
    for entry in entries {
        let marker = if entry.is_default { "*" } else { " " };
        let _ = writeln!(
            out,
            "{} {:<14} {:<7} {}:{}  user={}{}",
            marker,
            entry.name,
            kind_name(entry.kind),
            entry.host.as_deref().unwrap_or("-"),
            entry.port.map_or("-".to_string(), |p| p.to_string()),
            entry.user.as_deref().unwrap_or("-"),
            if entry.is_default { "  (default)" } else { "" },
        );
    }
    Ok(())
}

fn kind_name(kind: ProfileKind) -> &'static str {
    match kind {
        ProfileKind::Ssh => "ssh",
        ProfileKind::Local => "local",
        ProfileKind::Command => "command",
    }
}

fn parse_kind(text: &str) -> Result<ProfileKind, CliError> {
    match text.to_ascii_lowercase().as_str() {
        "ssh" => Ok(ProfileKind::Ssh),
        "local" => Ok(ProfileKind::Local),
        "command" => Ok(ProfileKind::Command),
        other => Err(CliError::usage(format!(
            "--kind must be ssh, local or command (got {other:?})"
        ))),
    }
}

fn parse_auth(text: &str) -> Result<AuthKind, CliError> {
    match text.to_ascii_lowercase().as_str() {
        "auto" => Ok(AuthKind::Auto),
        "agent" => Ok(AuthKind::Agent),
        "key" => Ok(AuthKind::Key),
        "password" => Ok(AuthKind::Password),
        "keyboard_interactive" | "keyboard-interactive" | "ki" => {
            Ok(AuthKind::KeyboardInteractive)
        }
        other => Err(CliError::usage(format!(
            "--auth must be auto, agent, key, password or keyboard_interactive (got {other:?})"
        ))),
    }
}

fn add(args: &Args, out: &mut dyn Write) -> Result<(), CliError> {
    let name: String = match args.value("name") {
        Some(name) => name.to_string(),
        None => args
            .positional
            .get(2)
            .cloned()
            .ok_or_else(|| CliError::usage("profile add needs --name N"))?,
    };
    let mut profile = Profile::default();
    if let Some(kind) = args.value("kind") {
        profile.kind = parse_kind(kind)?;
    }
    if let Some(host) = args.value("host") {
        profile.host = Some(host.to_string());
    }
    if let Some(user) = args.value("user") {
        profile.user = Some(user.to_string());
    }
    if let Some(port) = args.int_value("port").map_err(|m| CliError::usage(m))? {
        let port = u16::try_from(port).map_err(|_| CliError::usage("--port must be 1..=65535"))?;
        if port == 0 { return Err(CliError::usage("--port must be 1..=65535")); }
        profile.port = Some(port);
    }
    if let Some(identity) = args.value("identity") {
        profile.identity = Some(PathBuf::from(identity));
    }
    if let Some(auth) = args.value("auth") {
        profile.auth = Some(parse_auth(auth)?);
    }
    if let Some(command) = args.value("remote-command") {
        profile.remote_command = Some(command.to_string());
    }
    if let Some(jump) = args.value("jump") {
        profile.jump = Some(jump.to_string());
    }
    if let Some(term) = args.value("term") {
        profile.term = Some(term.to_string());
    }
    if let Some(theme) = args.value("theme") {
        profile.theme = Some(theme.to_string());
    }
    if let Some(shell) = args.value("shell") {
        profile.shell = Some(shell.to_string());
    }
    if let Some(command) = args.value("command") {
        profile.command = Some(command.to_string());
    }
    ConfigStore::add_profile(&config_path(), &name, &profile)
        .map_err(|e| CliError::error(format!("{e}")))?;
    let _ = writeln!(out, "profile {name} added");
    Ok(())
}

fn show(args: &Args, out: &mut dyn Write) -> Result<(), CliError> {
    let name = args
        .positional
        .get(2)
        .ok_or_else(|| CliError::usage("profile show needs a name"))?;
    let loaded = Config::load_from(&config_path()).map_err(|e| CliError::error(format!("{e}")))?;
    let profile = loaded
        .config
        .profiles
        .get(name)
        .ok_or_else(|| CliError::not_found(format!("no profile named {name:?}")))?;
    let body = toml::to_string_pretty(profile)
        .map_err(|e| CliError::error(format!("cannot serialize profile: {e}")))?;
    let _ = writeln!(out, "[profiles.{name}]\n{}", body.trim_end());
    Ok(())
}

/// `profile set N KEY=VALUE`; an empty VALUE removes the key.
fn set(args: &Args, out: &mut dyn Write) -> Result<(), CliError> {
    let name = args
        .positional
        .get(2)
        .ok_or_else(|| CliError::usage("profile set needs a name and KEY=VALUE"))?;
    let assignment = args
        .positional
        .get(3)
        .ok_or_else(|| CliError::usage("profile set needs KEY=VALUE (e.g. port=2222)"))?;
    let (key, value) = assignment
        .split_once('=')
        .ok_or_else(|| CliError::usage(format!("{assignment:?} is not KEY=VALUE")))?;
    let (key, value) = (key.trim(), value.trim());

    let patch = match key {
        "kind" if !value.is_empty() => ProfilePatch { kind: Some(parse_kind(value)?), ..Default::default() },
        _ => ProfilePatch { ..setopt_patch(key, value)? },
    };
    ConfigStore::update_profile(&config_path(), name, &patch)
        .map_err(|e| CliError::error(format!("{e}")))?;
    let _ = writeln!(
        out,
        "profile {name}: {key} {}",
        if value.is_empty() {
            "cleared".to_string()
        } else {
            format!("set to {value:?}")
        }
    );
    Ok(())
}

/// Maps `KEY=VALUE` to a tri-state [`ProfilePatch`] (empty value = unset).
fn setopt_patch(key: &str, value: &str) -> Result<ProfilePatch, CliError> {
    let empty = value.is_empty();
    let string = || SetOpt::from(value.to_string());
    let mut patch = ProfilePatch::default();
    match key {
        "host" => patch.host = if empty { SetOpt::Unset } else { string() },
        "user" => patch.user = if empty { SetOpt::Unset } else { string() },
        "identity" => {
            patch.identity = if empty { SetOpt::Unset } else { SetOpt::from(PathBuf::from(value)) }
        }
        "jump" => patch.jump = if empty { SetOpt::Unset } else { string() },
        "term" => patch.term = if empty { SetOpt::Unset } else { string() },
        "shell" => patch.shell = if empty { SetOpt::Unset } else { string() },
        "remote_command" => patch.remote_command = if empty { SetOpt::Unset } else { string() },
        "command" => patch.command = if empty { SetOpt::Unset } else { string() },
        "theme" => patch.theme = if empty { SetOpt::Unset } else { string() },
        "font_family" => patch.font_family = if empty { SetOpt::Unset } else { string() },
        "encoding" => patch.encoding = if empty { SetOpt::Unset } else { string() },
        "port" => {
            patch.port = if empty {
                SetOpt::Unset
            } else {
                let port: u16 = value
                    .parse()
                    .map_err(|_| CliError::usage("port must be an integer 1..=65535"))?;
                if port == 0 { return Err(CliError::usage("port must be an integer 1..=65535")); }
                SetOpt::from(port)
            }
        }
        "keepalive_secs" => {
            patch.keepalive_secs = if empty {
                SetOpt::Unset
            } else {
                let secs: u32 = value
                    .parse()
                    .map_err(|_| CliError::usage("keepalive_secs must be an integer"))?;
                SetOpt::from(secs)
            }
        }
        "font_size" => {
            patch.font_size = if empty {
                SetOpt::Unset
            } else {
                let size: f32 = value
                    .parse()
                    .map_err(|_| CliError::usage("font_size must be a number"))?;
                SetOpt::from(size)
            }
        }
        "use_agent" => {
            patch.use_agent = if empty {
                SetOpt::Unset
            } else {
                SetOpt::from(parse_bool(value)?)
            }
        }
        "auth" => {
            patch.auth = if empty { SetOpt::Unset } else { SetOpt::from(parse_auth(value)?) }
        }
        "host_key_policy" => {
            patch.host_key_policy = if empty {
                SetOpt::Unset
            } else {
                SetOpt::from(parse_policy(value)?)
            }
        }
        "cwd" => {
            patch.cwd = if empty { SetOpt::Unset } else { SetOpt::from(PathBuf::from(value)) }
        }
        "env" => {
            patch.env = if empty {
                SetOpt::Unset
            } else {
                // KEY=VALUE pairs separated by commas: `env: LANG=de,LC_ALL=de`.
                let mut env = BTreeMap::new();
                for pair in value.split(',') {
                    let (k, v) = pair
                        .split_once('=')
                        .ok_or_else(|| CliError::usage("--env entries are KEY=VALUE pairs"))?;
                    env.insert(k.trim().to_string(), v.trim().to_string());
                }
                SetOpt::from(env)
            }
        }
        other => {
            return Err(CliError::usage(format!(
                "unknown profile key {other:?} (host, port, user, identity, auth, jump, \
                 host_key_policy, keepalive_secs, use_agent, term, remote_command, shell, cwd, command, \
                 theme, font_family, font_size, encoding, env; empty value removes the key)"
            )))
        }
    }
    Ok(patch)
}

fn parse_bool(value: &str) -> Result<bool, CliError> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Ok(true),
        "false" | "no" | "off" | "0" => Ok(false),
        other => Err(CliError::usage(format!("{other:?} is not a boolean"))),
    }
}

fn parse_policy(value: &str) -> Result<HostKeyPolicy, CliError> {
    match value.to_ascii_lowercase().as_str() {
        "tofu" => Ok(HostKeyPolicy::Tofu),
        "strict" => Ok(HostKeyPolicy::Strict),
        "accept_new" | "accept-new" | "acceptnew" => Ok(HostKeyPolicy::AcceptNew),
        other => Err(CliError::usage(format!(
            "host_key_policy must be tofu, strict or accept_new (got {other:?})"
        ))),
    }
}

fn remove(args: &Args, out: &mut dyn Write) -> Result<(), CliError> {
    let name = args
        .positional
        .get(2)
        .ok_or_else(|| CliError::usage("profile remove needs a name"))?;
    ConfigStore::remove_profile(&config_path(), name)
        .map_err(|e| CliError::error(format!("{e}")))?;
    let _ = writeln!(out, "profile {name} removed");
    Ok(())
}

fn rename(args: &Args, out: &mut dyn Write) -> Result<(), CliError> {
    let rest = args.positional_from(2);
    if rest.len() != 2 {
        return Err(CliError::usage("usage: putty-rs profile rename OLD NEW"));
    }
    let (old, new) = (rest[0].as_str(), rest[1].as_str());
    ConfigStore::rename_profile(&config_path(), old, new)
        .map_err(|e| CliError::error(format!("{e}")))?;
    let _ = writeln!(out, "profile {old} renamed to {new}");
    Ok(())
}

/// `profile default N` — set (or clear with `-`) `general.default_profile`.
fn default(link: &mut dyn IpcLink, args: &Args, out: &mut dyn Write) -> Result<(), CliError> {
    let name = args
        .positional
        .get(2)
        .ok_or_else(|| CliError::usage("profile default needs a name (or - to clear)"))?;
    if name == "-" {
        ConfigStore::set_general(&config_path(), |general| general.default_profile = None)
            .map_err(|e| CliError::error(format!("{e}")))?;
        let _ = writeln!(out, "default profile cleared");
    } else {
        let entries = ConfigStore::list_profiles(&config_path())
            .map_err(|e| CliError::error(format!("{e}")))?;
        if !entries.iter().any(|e| e.name == *name) {
            return Err(CliError::not_found(format!("no profile named {name:?}")));
        }
        let chosen = name.clone();
        ConfigStore::set_general(&config_path(), |general| {
            general.default_profile = Some(chosen)
        })
        .map_err(|e| CliError::error(format!("{e}")))?;
        let _ = writeln!(out, "{name} is now the default profile");
    }
    crate::theme_cmd::notify_reload(link);
    Ok(())
}
