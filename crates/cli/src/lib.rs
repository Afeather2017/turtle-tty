//! putty-cli — the `putty-rs <subcommand>` command line, hand-rolled (no
//! clap), fully testable: [`run_with`] takes the IPC connection through the
//! small [`IpcLink`] trait so tests inject a fake client.
//!
//! # Commands
//!
//! ```text
//! putty-rs ping                       is the GUI running?
//! putty-rs sessions [--json]          list open tabs
//! putty-rs open <profile> [--cols C --rows R]
//! putty-rs capture <session> [--scrollback N] [--last-command] [--json] [--no-trim]
//! putty-rs send <session> (--text "..." | --file PATH) [--keys "ctrl+c,enter"] [--key K]... [--enter]
//! putty-rs wait <session> <regex> [--absent] [--timeout <secs>] [--scrollback N]
//! putty-rs resize <session> --cols C --rows R
//! putty-rs close <session>
//! putty-rs quit
//! putty-rs theme [list | show NAME | current | set NAME | import FILE | install FILE]
//! putty-rs profile [list | add ... | show N | set N KEY=VALUE | remove N | rename OLD NEW | default N]
//! putty-rs import putty [--dry-run] [--root KEY] | import ssh-config [--file PATH] [--dry-run]
//! putty-rs config [path | show | get KEY | set KEY VALUE | validate]
//! putty-rs run <profile> [--command CMD] [--send TEXT] ... (headless, no GUI)
//! putty-rs bench parse                VT parsing throughput
//! putty-rs help
//! ```
//!
//! Exit codes: 0 ok, 1 usage error, 2 not found, 3 GUI not running,
//! 4 timeout, 5 remote/other error.
//!
//! A session argument is resolved by id, then by exact title, then by
//! profile name; an ambiguous name is a usage error. `--json` prints the
//! raw IPC response envelope (`{"ok":true,"result":...}`).

pub mod args;
pub mod bench_cmd;
pub mod config_cmd;
pub mod control;
pub mod help;
pub mod import_cmd;
pub mod link;
pub mod profile_cmd;
pub mod run_cmd;
pub mod theme_cmd;

use std::ffi::OsString;
use std::io::Write;

use args::Args;
use link::{IpcLink, LiveLink};

/// The key-stroke notation help text (from putty-ipc, re-exported so CLI
/// users have one crate to ask).
pub use putty_ipc::key_notation_help;

/// Exit codes, fixed by the CLI contract.
pub mod exit {
    /// Everything worked.
    pub const OK: i32 = 0;
    /// Bad arguments, unknown command, ambiguous session.
    pub const USAGE: i32 = 1;
    /// Session / profile / theme / key does not exist.
    pub const NOT_FOUND: i32 = 2;
    /// The GUI is not running.
    pub const NOT_RUNNING: i32 = 3;
    /// A `wait` (or any bounded operation) timed out.
    pub const TIMEOUT: i32 = 4;
    /// Remote or other error (denied, internal, I/O, ssh failure, ...).
    pub const ERROR: i32 = 5;
}

/// True when `args` (the process arguments after the executable name) is a
/// CLI invocation. A bare `putty-rs` (no arguments) is **not** one: that
/// form starts the GUI, which belongs to the app crate.
pub fn is_cli_invocation(args: &[OsString]) -> bool {
    let Some(first) = args.first() else {
        return false;
    };
    let first = first.to_string_lossy();
    SUBCOMMANDS.contains(&first.as_ref())
}

/// The subcommands the CLI knows (`is_cli_invocation` matches against this).
pub const SUBCOMMANDS: &[&str] = &[
    "ping",
    "sessions",
    "open",
    "capture",
    "send",
    "wait",
    "resize",
    "close",
    "quit",
    "theme",
    "profile",
    "import",
    "config",
    "run",
    "bench",
    "help",
    "--help",
    "-h",
];

/// Runs the CLI against the real IPC pipe. Use [`run_with`] in tests.
pub fn run(args: &[OsString], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut link = LiveLink::new();
    run_with(&mut link, args, out, err)
}

/// Runs the CLI with an injected IPC link (tests pass a fake).
pub fn run_with(link: &mut dyn IpcLink, args: &[OsString], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let parsed = Args::parse(args);
    let Some(command) = parsed.positional.first().map(String::as_str) else {
        help::print_help(out);
        return exit::OK;
    };
    let rest = &parsed.positional_from(1);
    match command {
        "help" => {
            match rest.first() {
                Some(topic) => help::print_topic(out, topic),
                None => help::print_help(out),
            }
            exit::OK
        }
        "--help" | "-h" => {
            help::print_help(out);
            exit::OK
        }
        "ping" => control::ping(link, &parsed, out, err),
        "sessions" => control::sessions(link, &parsed, out, err),
        "open" => control::open(link, &parsed, out, err),
        "capture" => control::capture(link, &parsed, out, err),
        "send" => control::send(link, &parsed, out, err),
        "wait" => control::wait(link, &parsed, out, err),
        "resize" => control::resize(link, &parsed, out, err),
        "close" => control::close(link, &parsed, out, err),
        "quit" => control::quit(link, &parsed, out, err),
        "theme" => theme_cmd::run_with_link(link, &parsed, out, err),
        "profile" => profile_cmd::run_with_link(link, &parsed, out, err),
        "import" => import_cmd::run_with_link(link, &parsed, out, err),
        "config" => config_cmd::run_with_link(link, &parsed, out, err),
        "run" => run_cmd::run(&parsed, out, err),
        "bench" => bench_cmd::run(&parsed, out, err),
        other => {
            let _ = writeln!(err, "unknown command {other:?} — see `putty-rs help`");
            exit::USAGE
        }
    }
}

/// Maps an [`putty_ipc::IpcError`] to an exit code.
pub fn exit_code_for(code: putty_ipc::ErrorCode) -> i32 {
    match code {
        putty_ipc::ErrorCode::BadRequest => exit::USAGE,
        putty_ipc::ErrorCode::NotFound => exit::NOT_FOUND,
        putty_ipc::ErrorCode::NotRunning => exit::NOT_RUNNING,
        putty_ipc::ErrorCode::Timeout => exit::TIMEOUT,
        putty_ipc::ErrorCode::Denied | putty_ipc::ErrorCode::Internal => exit::ERROR,
    }
}

/// Prints `message` as the standard error line (`putty-rs: message`) and
/// returns the exit code for `code`.
pub fn fail(err: &mut dyn Write, code: putty_ipc::ErrorCode, message: &str) -> i32 {
    let _ = writeln!(err, "putty-rs: {message}");
    exit_code_for(code)
}

/// A command failure that carries its own exit code (used by the config
/// side commands, which fail without an [`putty_ipc::ErrorCode`]).
pub struct CliError {
    pub code: i32,
    pub message: String,
}

impl CliError {
    /// A usage error (`exit 1`).
    pub fn usage(message: impl Into<String>) -> CliError {
        CliError { code: exit::USAGE, message: message.into() }
    }

    /// A not-found error (`exit 2`).
    pub fn not_found(message: impl Into<String>) -> CliError {
        CliError { code: exit::NOT_FOUND, message: message.into() }
    }

    /// Any other error (`exit 5`).
    pub fn error(message: impl Into<String>) -> CliError {
        CliError { code: exit::ERROR, message: message.into() }
    }

    /// Prints the error and returns its exit code.
    pub fn report(&self, err: &mut dyn Write) -> i32 {
        let _ = writeln!(err, "putty-rs: {}", self.message);
        self.code
    }
}

/// Open a local session for the terminal or the headless CLI. Both send VT input.
pub fn spawn_local(
    profile: &putty_config::Profile,
    general: &putty_config::General,
    cols: u16,
    rows: u16,
) -> Result<putty_transport::Session, String> {
    let spec_cmd = profile.local_spawn_spec(general, cols, rows);
    let spec = putty_transport::SpawnSpec {
        program: spec_cmd.program.clone().into(),
        args: spec_cmd.args.into_iter().map(Into::into).collect(),
        cwd: spec_cmd.cwd.clone(),
        env: spec_cmd.env.iter().map(|(k, v)| (k.into(), v.into())).collect(),
        cols,
        rows,
        win32_input_mode: false,
    };
    putty_transport::ConPty::spawn(&spec).map_err(|e| format!("cannot start {}: {e}", spec_cmd.program))
}


/// Resolve the same SSH settings for GUI and headless sessions. Build the
/// jump chain iteratively so malformed config cannot recurse indefinitely.
pub fn ssh_target(
    profile: &putty_config::Profile, config: &putty_config::Config, cols: u16, rows: u16,
) -> Result<putty_ssh::SshTarget, String> {
    use putty_config::{AuthKind, HostKeyPolicy, ProfileKind};
    use putty_ssh::{AuthMode, SshTarget};
    use std::time::Duration;
    let general = &config.general.ssh;
    let mut chain = Vec::new();
    let mut next = profile;
    loop {
        if next.kind != ProfileKind::Ssh {
            return Err("the jump profile must be SSH".into());
        }
        if chain.len() > 8 {
            return Err("cyclic or excessively long SSH jump chain".into());
        }
        let info = next.ssh_target();
        if info.host.trim().is_empty() {
            return Err("the SSH profile has no host".into());
        }
        let mut target = SshTarget::new(info.host, info.user).with_port(info.port).with_size(cols, rows);
        target.term = info.term;
        if chain.is_empty() {
            target.command = next.remote_command.clone().filter(|s| !s.trim().is_empty());
        }
        target.env = info.env.into_iter().collect();
        target.known_hosts_path = general.known_hosts_file.clone();
        target.keepalive = Duration::from_secs(next.keepalive_secs.unwrap_or(general.keepalive_secs).into());
        target.connect_timeout = Duration::from_secs(general.connect_timeout_secs.max(1).into());
        target.use_agent = next.use_agent.unwrap_or(general.use_agent);
        target.agent_pipes = general.agent_pipes.clone();
        target.auth = match info.auth {
            AuthKind::Agent => AuthMode::Agent,
            AuthKind::Key => AuthMode::key(info.identity.ok_or("key authentication requires an identity file")?),
            AuthKind::Password => AuthMode::PromptPassword,
            AuthKind::KeyboardInteractive => AuthMode::KeyboardInteractive,
            AuthKind::Auto => {
                target.identity_files.extend(info.identity);
                AuthMode::Auto
            }
        };
        target.host_key_policy = match info.host_key_policy {
            HostKeyPolicy::Tofu => putty_ssh::HostKeyPolicy::Tofu,
            HostKeyPolicy::Strict => putty_ssh::HostKeyPolicy::Strict,
            HostKeyPolicy::AcceptNew => putty_ssh::HostKeyPolicy::AcceptNew,
        };
        chain.push(target);
        let Some(name) = info.jump else { break };
        next = config.profiles.get(&name).ok_or_else(|| format!("unknown jump profile {name:?}"))?;
    }
    let mut jump = None;
    for mut target in chain.into_iter().rev() {
        target.jump = jump.map(Box::new);
        jump = Some(target);
    }
    jump.ok_or_else(|| "missing SSH target".into())
}
