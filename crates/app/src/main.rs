//! putty-rs — terminal emulator for Windows.
//!
//! Windows-subsystem binary (no console flash): CLI output is routed to
//! the caller’s console with AttachConsole or to its redirected handles.

#![windows_subsystem = "windows"]

use std::ffi::OsString;
use std::io::Write;

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|s| s == "--start-for-cli") {
        gui_main(None, true);
    } else if putty_cli::is_cli_invocation(&args) {
        cli_main(args);
    } else {
        gui_main(
            args.first().map(|s| s.to_string_lossy().into_owned()),
            false,
        );
    }
}

/// Subcommands that need the GUI (auto-start it when it is not running).
fn needs_gui(args: &[OsString]) -> bool {
    let Some(first) = args.first().map(|s| s.to_string_lossy().into_owned()) else {
        return false;
    };
    match first.as_str() {
        "ping" | "sessions" | "open" | "capture" | "send" | "wait" | "resize" | "close"
        | "quit" => true,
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
    use windows::Win32::System::Console::*;
    // SAFETY: no handles change ownership. A GUI launch may have no console.
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_err() && GetStdHandle(STD_ERROR_HANDLE).is_err() {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn cli_main(args: Vec<OsString>) {
    // Auto-start the GUI for the GUI-dependent subcommands.
    if needs_gui(&args) && !gui_running() {
        if let Err(error) = start_gui_detached() {
            attach_console();
            eprintln!("putty-rs: cannot start GUI: {error}");
            std::process::exit(putty_cli::exit::NOT_RUNNING);
        }
        // Poll for the new instance (up to 8 s).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while !gui_running() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    attach_console();
    let (mut out, mut err) = (std::io::stdout().lock(), std::io::stderr().lock());
    let code = putty_cli::run(&args, &mut out, &mut err);
    let _ = out.flush();
    let _ = err.flush();
    std::process::exit(code);
}

/// Spawns another copy of this executable detached (no console window: the
/// binary is windows-subsystem; no console is allocated for GUI runs).
fn start_gui_detached() -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        CreateProcessW, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS,
        PROCESS_INFORMATION, STARTUPINFOW,
    };

    // A caller waiting for EOF on a redirected pipe must not wait for
    // the lifetime of the GUI. Null stdio alone still inherits other
    // inheritable handles. Explicitly disable all handle inheritance.
    let exe = std::env::current_exe()?;
    let app: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut command: Vec<u16> = std::iter::once(b'"' as u16)
        .chain(exe.as_os_str().encode_wide())
        .chain("\" --start-for-cli".encode_utf16())
        .chain(Some(0))
        .collect();
    let info = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut child = PROCESS_INFORMATION::default();
    // SAFETY: both strings are NUL terminated. Windows can modify the
    // command buffer. The returned handles belong to this caller.
    unsafe {
        CreateProcessW(
            PCWSTR(app.as_ptr()), Some(PWSTR(command.as_mut_ptr())),
            None, None, false, DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP,
            None, PCWSTR::null(), &info, &mut child,
        ).map_err(std::io::Error::other)?;
        let _ = CloseHandle(child.hThread);
        let _ = CloseHandle(child.hProcess);
    }
    Ok(())
}

/// Is a putty-rs GUI already running? Anything other than a clean
/// "not running" counts as running (a stale token file means a crashed
/// instance existed and a live one may be there).
fn gui_running() -> bool {
    !matches!(putty_ipc::IpcClient::connect(), Err(e) if e.code == putty_ipc::ErrorCode::NotRunning)
}

/// Only the first launcher starts a window. A second process may arrive
/// before the first has opened its pipe or even created its config.
fn gui_main(profile: Option<String>, auto_start: bool) {
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    let name = putty_ipc::pipe_name();
    let suffix = name.rsplit('\\').next().unwrap_or("putty-rs");
    let name: Vec<u16> = format!("Local\\{suffix}-instance")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // SAFETY: the name is NUL-terminated. Holding a handle keeps the
    // named object alive without holding a lock across the message loop.
    let (mutex, already) = unsafe {
        let m = CreateMutexW(None, false, windows::core::PCWSTR(name.as_ptr()));
        let already = GetLastError() == ERROR_ALREADY_EXISTS;
        (m, already)
    };
    let code = if already || gui_running() {
        if auto_start {
            0
        } else {
            forward_to_running(profile)
        }
    } else {
        putty_app::run_app(putty_app::AppOptions::production(profile), None)
    };
    // SAFETY: this is our own, unshared handle.
    if let Ok(handle) = mutex {
        unsafe {
            let _ = CloseHandle(handle);
        }
    }
    std::process::exit(code);
}

fn forward_to_running(profile: Option<String>) -> i32 {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        if let Ok(client) = putty_ipc::IpcClient::connect() {
            let request = putty_ipc::Request::Open {
                profile: profile.unwrap_or_default(),
                cols: None,
                rows: None,
            };
            return match client
                .request(&request)
                .and_then(putty_ipc::Response::into_result)
            {
                Ok(_) => 0,
                Err(err) => {
                    putty_app::prompt::show_error(None, &err.to_string());
                    2
                }
            };
        }
        if std::time::Instant::now() >= deadline {
            putty_app::prompt::show_error(None, "无法连接到正在运行的 putty-rs 窗口。");
            return 3;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}
