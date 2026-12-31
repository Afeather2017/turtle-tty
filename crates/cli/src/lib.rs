//! turtle-tty-cli — the `turtle-tty <subcommand>` command line, hand-rolled (no
//! clap), fully testable: [`run_with`] takes the IPC connection through the
//! small [`IpcLink`] trait so tests inject a fake client.
//!
//! # Commands
//!
//! ```text
//! turtle-tty ping                       is the GUI running?
//! turtle-tty sessions [--json]          list open tabs
//! turtle-tty open <profile> [--cols C --rows R]
//! turtle-tty capture <session> [--scrollback N] [--last-command] [--json] [--no-trim]
//! turtle-tty send <session> (--text "..." | --file PATH) [--keys "ctrl+c,enter"] [--key K]... [--enter]
//! turtle-tty wait <session> <regex> [--absent] [--timeout <secs>] [--scrollback N]
//! turtle-tty resize <session> --cols C --rows R
//! turtle-tty close <session>
//! turtle-tty quit
//! turtle-tty theme [list | show NAME | current | set NAME | import FILE | install FILE]
//! turtle-tty profile [list | add ... | show N | set N KEY=VALUE | remove N | rename OLD NEW | default N]
//! turtle-tty config [path | show | get KEY | set KEY VALUE | validate]
//! turtle-tty run <profile> [--command CMD] [--send TEXT] ... (headless, no GUI)
//! turtle-tty bench parse                VT parsing throughput
//! turtle-tty help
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
mod img;
pub mod link;
pub mod profile_cmd;
pub mod run_cmd;
pub mod theme_cmd;

use std::ffi::OsString;
use std::io::Write;

use args::Args;
use link::{IpcLink, LiveLink};

/// The key-stroke notation help text (from turtle-tty-ipc, re-exported so CLI
/// users have one crate to ask).
pub use turtle_tty_ipc::key_notation_help;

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
    /// Remote or other error (denied, internal, I/O, ...).
    pub const ERROR: i32 = 5;
}

/// True when `args` (the process arguments after the executable name) is a
/// CLI invocation. A bare `turtle-tty` (no arguments) is **not** one: that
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
    "ping", "sessions", "open", "capture", "send", "wait", "resize", "close", "quit", "theme",
    "profile", "config", "run", "bench", "img", "help", "--help", "-h",
];

/// Runs the CLI against the real IPC pipe. Use [`run_with`] in tests.
pub fn run(args: &[OsString], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut link = LiveLink::new();
    run_with(&mut link, args, out, err)
}

/// Runs the CLI with an injected IPC link (tests pass a fake).
pub fn run_with(
    link: &mut dyn IpcLink,
    args: &[OsString],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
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
        "config" => config_cmd::run_with_link(link, &parsed, out, err),
        "run" => run_cmd::run(&parsed, out, err),
        "img" => img::emit(&parsed, out).map_or_else(|e| e.report(err), |_| exit::OK),
        "bench" => bench_cmd::run(&parsed, out, err),
        other => {
            let _ = writeln!(err, "unknown command {other:?} — see `turtle-tty help`");
            exit::USAGE
        }
    }
}

/// Maps an [`turtle_tty_ipc::IpcError`] to an exit code.
pub fn exit_code_for(code: turtle_tty_ipc::ErrorCode) -> i32 {
    match code {
        turtle_tty_ipc::ErrorCode::BadRequest => exit::USAGE,
        turtle_tty_ipc::ErrorCode::NotFound => exit::NOT_FOUND,
        turtle_tty_ipc::ErrorCode::NotRunning => exit::NOT_RUNNING,
        turtle_tty_ipc::ErrorCode::Timeout => exit::TIMEOUT,
        turtle_tty_ipc::ErrorCode::Denied | turtle_tty_ipc::ErrorCode::Internal => exit::ERROR,
    }
}

/// Prints `message` as the standard error line (`turtle-tty: message`) and
/// returns the exit code for `code`.
pub fn fail(err: &mut dyn Write, code: turtle_tty_ipc::ErrorCode, message: &str) -> i32 {
    let _ = writeln!(err, "turtle-tty: {message}");
    exit_code_for(code)
}

/// A command failure that carries its own exit code (used by the config
/// side commands, which fail without an [`turtle_tty_ipc::ErrorCode`]).
pub struct CliError {
    pub code: i32,
    pub message: String,
}

impl CliError {
    /// A usage error (`exit 1`).
    pub fn usage(message: impl Into<String>) -> CliError {
        CliError {
            code: exit::USAGE,
            message: message.into(),
        }
    }

    /// A not-found error (`exit 2`).
    pub fn not_found(message: impl Into<String>) -> CliError {
        CliError {
            code: exit::NOT_FOUND,
            message: message.into(),
        }
    }

    /// Any other error (`exit 5`).
    pub fn error(message: impl Into<String>) -> CliError {
        CliError {
            code: exit::ERROR,
            message: message.into(),
        }
    }

    /// Prints the error and returns its exit code.
    pub fn report(&self, err: &mut dyn Write) -> i32 {
        let _ = writeln!(err, "turtle-tty: {}", self.message);
        self.code
    }
}

/// Open a local session for the terminal or the headless CLI. Both send VT input.
pub fn spawn_local(
    profile: &turtle_tty_config::Profile,
    general: &turtle_tty_config::General,
    cols: u16,
    rows: u16,
) -> Result<turtle_tty_transport::Session, String> {
    let spec_cmd = profile.local_spawn_spec(general, cols, rows);
    let spec = turtle_tty_transport::SpawnSpec {
        program: spec_cmd.program.clone().into(),
        args: spec_cmd.args.into_iter().map(Into::into).collect(),
        cwd: spec_cmd.cwd.clone(),
        env: spec_cmd
            .env
            .iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect(),
        cols,
        rows,
        win32_input_mode: false,
    };
    turtle_tty_transport::ConPty::spawn(&spec)
        .map_err(|e| format!("cannot start {}: {e}", spec_cmd.program))
}
