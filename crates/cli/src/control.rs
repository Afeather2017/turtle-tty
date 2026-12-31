//! The GUI-driving commands: ping/sessions/open/capture/send/wait/resize/
//! close/quit.

#![expect(
    clippy::as_conversions,
    clippy::indexing_slicing,
    reason = "Commands check positional argument counts and numeric ranges before use."
)]

use std::io::Write;

use turtle_tty_ipc::{CaptureFormat, CaptureOptions, Request, Response, SessionInfo};

use crate::args::Args;
use crate::link::IpcLink;
use crate::{exit, fail, CliError};

/// Runs one request, printing `--json` (the raw response) or mapping
/// errors to exit codes.
fn request(
    link: &mut dyn IpcLink,
    req: &Request,
    args: &Args,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<serde_json::Value, i32> {
    output_response(link.request(req), args, out, err)
}
fn output_response(
    response: Result<turtle_tty_ipc::Response, turtle_tty_ipc::IpcError>,
    args: &Args,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<serde_json::Value, i32> {
    match response {
        Ok(resp) => {
            if args.has("json") {
                let json =
                    serde_json::to_string(&resp).unwrap_or_else(|_| "{\"ok\":false}".to_string());
                let _ = writeln!(out, "{json}");
                if resp.ok {
                    Ok(resp.result.unwrap_or(serde_json::Value::Null))
                } else {
                    Err(exit_code_of_response(&resp, err))
                }
            } else {
                match resp.into_result() {
                    Ok(value) => Ok(value),
                    Err(e) => Err(fail(err, e.code, &e.message)),
                }
            }
        }
        Err(e) => Err(fail(err, e.code, &e.message)),
    }
}

fn exit_code_of_response(resp: &Response, err: &mut dyn Write) -> i32 {
    match &resp.error {
        Some(api) => {
            let code = turtle_tty_ipc::ErrorCode::parse(&api.code);
            fail(err, code, &api.message)
        }
        None => {
            let _ = writeln!(err, "turtle-tty: the GUI returned an error without details");
            exit::ERROR
        }
    }
}

/// `turtle-tty ping`
pub fn ping(link: &mut dyn IpcLink, args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    if args.positional_from(1).len() > 1 {
        let _ = writeln!(
            err,
            "turtle-tty: ping takes no arguments (see `turtle-tty help ping`)"
        );
        return exit::USAGE;
    }
    match request(link, &Request::Ping, args, out, err) {
        Ok(value) => {
            if !args.has("json") {
                let _ = writeln!(
                    out,
                    "turtle-tty {} (pid {})",
                    value["version"].as_str().unwrap_or("?"),
                    value["pid"]
                );
            }
            exit::OK
        }
        Err(code) => code,
    }
}

/// `turtle-tty sessions [--json]`
pub fn sessions(
    link: &mut dyn IpcLink,
    args: &Args,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    match request(link, &Request::Sessions, args, out, err) {
        Ok(value) => {
            if !args.has("json") {
                let empty = Vec::new();
                let list = value["sessions"].as_array().unwrap_or(&empty);
                if list.is_empty() {
                    let _ = writeln!(out, "no open sessions");
                }
                for session in list {
                    let _ = writeln!(out, "{}", session_line(session));
                }
            }
            exit::OK
        }
        Err(code) => code,
    }
}

/// One line of `sessions` output.
fn session_line(session: &serde_json::Value) -> String {
    let state = if session["connected"].as_bool().unwrap_or(false) {
        "connected".to_string()
    } else if let Some(reason) = session["exit"].as_str() {
        format!("exited ({reason})")
    } else {
        "connecting".to_string()
    };
    let profile = session["profile"].as_str().unwrap_or("-");
    format!(
        "{}  {}  {}  {}x{}  {}  profile={}",
        session["id"].as_str().unwrap_or("?"),
        session["title"].as_str().unwrap_or("?"),
        session["kind"].as_str().unwrap_or("?"),
        session["cols"],
        session["rows"],
        state,
        profile,
    )
}

/// `turtle-tty open <profile> [--cols C --rows R]`
pub fn open(link: &mut dyn IpcLink, args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let rest = args.positional_from(1);
    if rest.len() != 1 {
        let _ = writeln!(err, "usage: turtle-tty open <profile> [--cols C --rows R]");
        return exit::USAGE;
    }
    let cols = match args.int_value("cols") {
        Ok(Some(v)) if (1..=1000).contains(&v) => Some(v as u16),
        Ok(Some(v)) => {
            let _ = writeln!(err, "turtle-tty: --cols must be 1..=1000, got {v}");
            return exit::USAGE;
        }
        Ok(None) => None,
        Err(message) => {
            let _ = writeln!(err, "turtle-tty: {message}");
            return exit::USAGE;
        }
    };
    let rows = match args.int_value("rows") {
        Ok(Some(v)) if (1..=500).contains(&v) => Some(v as u16),
        Ok(Some(v)) => {
            let _ = writeln!(err, "turtle-tty: --rows must be 1..=500, got {v}");
            return exit::USAGE;
        }
        Ok(None) => None,
        Err(message) => {
            let _ = writeln!(err, "turtle-tty: {message}");
            return exit::USAGE;
        }
    };
    match output_response(link.open_window(&rest[0], cols, rows), args, out, err) {
        Ok(value) => {
            if !args.has("json") {
                let session = &value["session"];
                let _ = writeln!(out, "{}", session_line(session));
            }
            exit::OK
        }
        Err(code) => code,
    }
}

/// Builds `CaptureOptions` from `--scrollback/--last-command/--no-trim`.
fn capture_options(args: &Args, format: CaptureFormat) -> Result<CaptureOptions, String> {
    let scrollback = match args.int_value("scrollback") {
        Ok(Some(v)) if v >= 0 => v as usize,
        Ok(Some(v)) => return Err(format!("--scrollback must be >= 0, got {v}")),
        Ok(None) => 0,
        Err(message) => return Err(message),
    };
    Ok(CaptureOptions {
        scrollback,
        last_command: args.has("last-command"),
        format,
        trailing_blank_rows: args.has("no-trim"),
    })
}

/// `turtle-tty capture <session> [...]`
pub fn capture(
    link: &mut dyn IpcLink,
    args: &Args,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let rest = args.positional_from(1);
    if rest.len() != 1 {
        let _ = writeln!(
            err,
            "usage: turtle-tty capture <session> [--scrollback N] [--last-command] [--json] [--no-trim]"
        );
        return exit::USAGE;
    }
    let session = match resolve_session(link, &rest[0], err) {
        Ok(session) => session.id,
        Err(e) => return e.report(err),
    };
    let format = if args.has("json") {
        CaptureFormat::Json
    } else {
        CaptureFormat::Text
    };
    let opts = match capture_options(args, format) {
        Ok(opts) => opts,
        Err(message) => {
            let _ = writeln!(err, "turtle-tty: {message}");
            return exit::USAGE;
        }
    };
    let req = Request::Capture {
        session,
        scrollback: opts.scrollback,
        last_command: opts.last_command,
        format: opts.format,
        trailing_blank_rows: opts.trailing_blank_rows,
    };
    match request(link, &req, args, out, err) {
        Ok(value) => {
            if !args.has("json") {
                match value["text"].as_str() {
                    Some(text) => {
                        let _ = writeln!(out, "{text}");
                    }
                    None => {
                        let _ = writeln!(err, "turtle-tty: the GUI sent no capture text");
                        return exit::ERROR;
                    }
                }
            }
            exit::OK
        }
        Err(code) => code,
    }
}

/// `turtle-tty send <session> (--text ... | --file ...) [--keys ...] [--key K]... [--enter]`
pub fn send(link: &mut dyn IpcLink, args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let rest = args.positional_from(1);
    if rest.len() != 1 {
        let _ = writeln!(
            err,
            "usage: turtle-tty send <session> (--text \"...\" | --file PATH) [--keys \"a,b\"] [--key K]... [--enter]"
        );
        return exit::USAGE;
    }
    let session = match resolve_session(link, &rest[0], err) {
        Ok(session) => session.id,
        Err(e) => return e.report(err),
    };

    let mut text: Option<String> = None;
    match (args.value("text"), args.value("file")) {
        (Some(_), Some(_)) => {
            let _ = writeln!(err, "turtle-tty: --text and --file are mutually exclusive");
            return exit::USAGE;
        }
        (Some(value), None) => text = Some(value.to_string()),
        (None, Some(path)) => match std::fs::read_to_string(path) {
            Ok(content) => text = Some(content),
            Err(e) => {
                let _ = writeln!(err, "turtle-tty: cannot read {path}: {e}");
                return exit::ERROR;
            }
        },
        (None, None) => {}
    }

    let mut keys: Vec<String> = Vec::new();
    if let Some(list) = args.value("keys") {
        keys.extend(
            list.split(',')
                .map(str::trim)
                .filter(|k| !k.is_empty())
                .map(str::to_string),
        );
    }
    for key in args.values("key") {
        keys.push(key.clone());
    }
    // Validate the notation locally so bad strokes fail fast with a clear
    // message (the GUI would answer bad_request anyway).
    for key in &keys {
        if let Err(message) = turtle_tty_ipc::parse_key_stroke(key) {
            let _ = writeln!(err, "turtle-tty: {message}");
            return exit::USAGE;
        }
    }

    let enter = args.has("enter");
    if text.is_none() && keys.is_empty() && !enter {
        let _ = writeln!(
            err,
            "turtle-tty: nothing to send (need --text, --file, --keys or --enter)"
        );
        return exit::USAGE;
    }

    let req = Request::Send {
        session,
        text,
        keys: if keys.is_empty() { None } else { Some(keys) },
        enter,
    };
    match request(link, &req, args, out, err) {
        Ok(_) => exit::OK,
        Err(code) => code,
    }
}

/// `turtle-tty wait <session> <regex> [--absent] [--timeout <secs>] [--scrollback N]`
pub fn wait(link: &mut dyn IpcLink, args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let rest = args.positional_from(1);
    if rest.len() != 2 {
        let _ = writeln!(
            err,
            "usage: turtle-tty wait <session> <regex> [--absent] [--timeout <secs>] [--scrollback N]"
        );
        return exit::USAGE;
    }
    let (pattern, session) = (
        rest[1].clone(),
        match resolve_session(link, &rest[0], err) {
            Ok(session) => session.id,
            Err(e) => return e.report(err),
        },
    );
    let timeout_secs = match args.int_value("timeout") {
        Ok(Some(v)) if v >= 0 => v as u64,
        Ok(Some(v)) => {
            let _ = writeln!(err, "turtle-tty: --timeout must be >= 0, got {v}");
            return exit::USAGE;
        }
        Ok(None) => 10,
        Err(message) => {
            let _ = writeln!(err, "turtle-tty: {message}");
            return exit::USAGE;
        }
    };
    let scrollback = match args.int_value("scrollback") {
        Ok(Some(v)) if v >= 0 => v as usize,
        Ok(Some(v)) => {
            let _ = writeln!(err, "turtle-tty: --scrollback must be >= 0, got {v}");
            return exit::USAGE;
        }
        Ok(None) => 0,
        Err(message) => {
            let _ = writeln!(err, "turtle-tty: {message}");
            return exit::USAGE;
        }
    };
    let req = Request::Wait {
        session,
        pattern: pattern.clone(),
        scrollback,
        timeout_ms: timeout_secs.saturating_mul(1000),
        absent: args.has("absent"),
    };
    match link.request(&req) {
        Ok(resp) => {
            if args.has("json") {
                let json =
                    serde_json::to_string(&resp).unwrap_or_else(|_| "{\"ok\":false}".to_string());
                let _ = writeln!(out, "{json}");
                return if resp.ok {
                    exit::OK
                } else {
                    exit_code_of_response(&resp, err)
                };
            }
            match resp.into_result() {
                Ok(value) => {
                    if let Some(text) = value["text"].as_str() {
                        let _ = writeln!(out, "{text}");
                    }
                    exit::OK
                }
                Err(timeout) if timeout.code == turtle_tty_ipc::ErrorCode::Timeout => {
                    // Print the last capture (the payload carries it) so the
                    // caller can see how far the session got.
                    if let Some(text) = timeout
                        .payload
                        .as_ref()
                        .and_then(|p| p.get("capture"))
                        .and_then(|c| c["text"].as_str())
                    {
                        let _ = writeln!(out, "{text}");
                    }
                    fail(err, timeout.code, &timeout.message)
                }
                Err(e) => fail(err, e.code, &e.message),
            }
        }
        Err(e) => fail(err, e.code, &e.message),
    }
}

/// `turtle-tty resize <session> --cols C --rows R`
pub fn resize(
    link: &mut dyn IpcLink,
    args: &Args,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let rest = args.positional_from(1);
    if rest.len() != 1 {
        let _ = writeln!(err, "usage: turtle-tty resize <session> --cols C --rows R");
        return exit::USAGE;
    }
    let (cols, rows) = match (args.int_value("cols"), args.int_value("rows")) {
        (Ok(Some(c)), Ok(Some(r))) if (1..=1000).contains(&c) && (1..=500).contains(&r) => {
            (c as u16, r as u16)
        }
        (Ok(Some(_)), Ok(Some(_))) => {
            let _ = writeln!(
                err,
                "turtle-tty: --cols must be 1..=1000 and --rows 1..=500"
            );
            return exit::USAGE;
        }
        (Ok(None), Ok(None)) => {
            let _ = writeln!(err, "turtle-tty: resize needs --cols C and --rows R");
            return exit::USAGE;
        }
        (Err(m), _) | (_, Err(m)) => {
            let _ = writeln!(err, "turtle-tty: {m}");
            return exit::USAGE;
        }
        _ => {
            let _ = writeln!(err, "turtle-tty: resize needs both --cols C and --rows R");
            return exit::USAGE;
        }
    };
    let session = match resolve_session(link, &rest[0], err) {
        Ok(session) => session.id,
        Err(e) => return e.report(err),
    };
    let req = Request::Resize {
        session,
        cols,
        rows,
    };
    match request(link, &req, args, out, err) {
        Ok(_) => exit::OK,
        Err(code) => code,
    }
}

/// `turtle-tty close <session>`
pub fn close(link: &mut dyn IpcLink, args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let rest = args.positional_from(1);
    if rest.len() != 1 {
        let _ = writeln!(err, "usage: turtle-tty close <session>");
        return exit::USAGE;
    }
    let session = match resolve_session(link, &rest[0], err) {
        Ok(session) => session.id,
        Err(e) => return e.report(err),
    };
    match request(link, &Request::Close { session }, args, out, err) {
        Ok(_) => exit::OK,
        Err(code) => code,
    }
}

/// `turtle-tty quit`
pub fn quit(link: &mut dyn IpcLink, args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match request(link, &Request::Quit, args, out, err) {
        Ok(_) => exit::OK,
        Err(code) => code,
    }
}

// ---- session resolution ---------------------------------------------------

/// Resolves a session argument (id, exact title, or profile name) to its
/// id via the `sessions` request. Ambiguous matches are usage errors.
pub fn resolve_session(
    link: &mut dyn IpcLink,
    arg: &str,
    _err: &mut dyn Write,
) -> Result<SessionInfo, CliError> {
    let resp = link.request(&Request::Sessions).map_err(|e| CliError {
        code: crate::exit_code_for(e.code),
        message: e.message,
    })?;
    let value = resp.into_result().map_err(|e| CliError {
        code: crate::exit_code_for(e.code),
        message: e.message,
    })?;
    let sessions: Vec<SessionInfo> = serde_json::from_value(value["sessions"].clone())
        .map_err(|e| CliError::error(format!("the GUI sent a malformed session list: {e}")))?;

    if let Some(hit) = sessions.iter().find(|s| s.id == arg) {
        return Ok(hit.clone());
    }
    let by_title: Vec<&SessionInfo> = sessions.iter().filter(|s| s.title == arg).collect();
    let by_profile: Vec<&SessionInfo> = sessions
        .iter()
        .filter(|s| s.profile.as_deref() == Some(arg))
        .collect();
    let mut matches: Vec<&SessionInfo> = by_title;
    for profile_match in by_profile {
        if !matches.iter().any(|m| m.id == profile_match.id) {
            matches.push(profile_match);
        }
    }
    match matches.len() {
        1 => Ok(matches[0].clone()),
        0 => Err(CliError::not_found(format!(
            "no session matches {arg:?} (by id, title or profile; see `turtle-tty sessions`)"
        ))),
        n => Err(CliError::usage(format!(
            "{arg:?} matches {n} sessions ({}); be more specific",
            matches
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// Convenience: resolve the argument, then run a request with the id.
pub fn with_session(
    link: &mut dyn IpcLink,
    arg: &str,
    err: &mut dyn Write,
    build: impl FnOnce(&str) -> Request,
) -> Result<serde_json::Value, i32> {
    match resolve_session(link, arg, err) {
        Ok(session) => match link.request(&build(&session.id)) {
            Ok(resp) => resp
                .into_result()
                .map_err(|e| fail(err, e.code, &e.message)),
            Err(e) => Err(fail(err, e.code, &e.message)),
        },
        Err(e) => Err(e.report(err)),
    }
}
