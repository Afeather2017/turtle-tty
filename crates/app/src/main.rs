//! turtle-tty — terminal emulator for Windows.
//!
//! Windows-subsystem binary (no console flash): CLI output is routed to
//! the caller’s console with AttachConsole or to its redirected handles.

#![windows_subsystem = "windows"]

use std::ffi::OsString;
use std::io::Write;

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let code = if args
        .first()
        .is_some_and(|s| s == "--profile" || s == "--start-for-cli")
    {
        gui_main(args.get(1))
    } else if turtle_tty_cli::is_cli_invocation(&args) {
        cli_main(&args)
    } else {
        gui_main(args.first())
    };
    std::process::exit(code);
}

/// Subcommands that need the GUI (auto-start it when it is not running).
fn needs_gui(args: &[OsString]) -> bool {
    let Some(first) = args.first().map(|s| s.to_string_lossy().into_owned()) else {
        return false;
    };
    match first.as_str() {
        "ping" | "sessions" | "capture" | "send" | "wait" | "resize" | "close" | "quit" => true,
        "theme" => matches!(
            args.get(1)
                .map(|s| s.to_string_lossy().into_owned())
                .as_deref(),
            Some("set") | Some("current")
        ),
        _ => false,
    }
}

/// Preserve redirected output, including separate stdout and stderr.
fn attach_console() {
    use windows::Win32::System::Console::{
        AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };
    // SAFETY: no handles change ownership. A GUI launch may have no console.
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_err() && GetStdHandle(STD_ERROR_HANDLE).is_err() {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn cli_main(args: &[OsString]) -> i32 {
    // Auto-start the GUI for the GUI-dependent subcommands.
    if needs_gui(args) && !gui_running() {
        if let Err(error) = turtle_tty_cli::link::start_gui_detached(None) {
            attach_console();
            eprintln!("turtle-tty: cannot start GUI: {error}");
            return turtle_tty_cli::exit::NOT_RUNNING;
        }
        // Poll for the new instance (up to 8 s).
        let start = std::time::Instant::now();
        while !gui_running() && start.elapsed() < std::time::Duration::from_secs(8) {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    attach_console();
    let (mut out, mut err) = (std::io::stdout().lock(), std::io::stderr().lock());
    let code = turtle_tty_cli::run(args, &mut out, &mut err);
    let _ = out.flush();
    let _ = err.flush();
    code
}

fn gui_running() -> bool {
    turtle_tty_ipc::window_clients().next().is_some()
}
fn gui_main(profile: Option<&OsString>) -> i32 {
    let profile = profile.map(|s| s.to_string_lossy().into_owned());
    turtle_tty::run_app(turtle_tty::AppOptions::production(profile), None)
}
