//! Turning requests into `Backend` calls (the server side), and the
//! `wait` polling loop.

use std::time::{Duration, Instant};

use serde_json::json;

use crate::capture::CaptureOptions;
use crate::keys::parse_key_stroke;
use crate::schema::CaptureFormat;
use crate::schema::{
    normalize_send_text, CaptureResult, IpcError, PingResult, Request, Response, SendInput,
    SessionsResult,
};
use crate::Backend;

/// The version the server reports in `ping`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The `wait` poll interval (a `wait` must feel instant but never starve
/// the UI thread).
pub const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Executes one request against `backend`, producing the response. This is
/// the entire server-side command table; `IpcServer` adds only the
/// transport, the token check and the concurrency.
pub fn handle_request(backend: &mut dyn Backend, request: &Request) -> Response {
    match request {
        Request::Ping => Response::ok(&PingResult {
            version: VERSION.to_string(),
            pid: std::process::id(),
        }),
        Request::Sessions => match backend.sessions() {
            Ok(sessions) => Response::ok(&SessionsResult { sessions }),
            Err(e) => Response::err(&e),
        },
        Request::Capture {
            session,
            scrollback,
            last_command,
            format,
            trailing_blank_rows,
        } => {
            let opts = CaptureOptions {
                scrollback: *scrollback,
                last_command: *last_command,
                format: *format,
                trailing_blank_rows: *trailing_blank_rows,
            };
            match backend.capture(session, &opts) {
                Ok(data) => Response::ok(&CaptureResult::new(session.clone(), data)),
                Err(e) => Response::err(&e),
            }
        }
        Request::Send {
            session,
            text,
            keys,
            enter,
        } => {
            let mut input = SendInput {
                text: None,
                keys: Vec::new(),
                enter: *enter,
            };
            if let Some(text) = text {
                input.text = Some(normalize_send_text(text));
            }
            if let Some(keys) = keys {
                let mut strokes = Vec::with_capacity(keys.len());
                for notation in keys {
                    match parse_key_stroke(notation) {
                        Ok(stroke) => strokes.push(stroke),
                        Err(e) => return Response::err(&IpcError::bad_request(e)),
                    }
                }
                input.keys = strokes;
            }
            if input.is_empty() {
                return Response::err(&IpcError::bad_request(
                    "send needs text, keys or enter (the request had none)",
                ));
            }
            match backend.send(session, &input) {
                Ok(()) => Response::ok(&()),
                Err(e) => Response::err(&e),
            }
        }
        Request::Wait {
            session,
            pattern,
            scrollback,
            timeout_ms,
            absent,
        } => match poll_wait(backend, session, pattern, *scrollback, *timeout_ms, *absent) {
            Ok(capture) => Response::ok(&capture),
            Err(e) => Response::err(&e),
        },
        Request::Resize {
            session,
            cols,
            rows,
        } => match backend.resize(session, *cols, *rows) {
            Ok(()) => Response::ok(&()),
            Err(e) => Response::err(&e),
        },
        Request::Close { session } => match backend.close(session) {
            Ok(()) => Response::ok(&()),
            Err(e) => Response::err(&e),
        },
        Request::Quit => {
            backend.quit();
            Response::ok(&())
        }
        Request::SetTheme { name } => match backend.set_theme(name.as_deref()) {
            Ok(info) => Response::ok(&info),
            Err(e) => Response::err(&e),
        },
        Request::ReloadConfig => match backend.reload_config() {
            Ok(()) => Response::ok(&()),
            Err(e) => Response::err(&e),
        },
    }
}

/// The `wait` command: polls `backend.capture` every [`WAIT_POLL_INTERVAL`]
/// until the regex `pattern` matches the capture text (or, with `absent`,
/// until it no longer does), or `timeout_ms` have elapsed. On timeout the
/// error carries the last capture in its payload (`{"capture": ...}`).
///
/// Note the search covers the **whole** capture text, which includes
/// whatever the caller typed last (the shell echoes input like any other
/// output). A caller that just sent a command and waits for its *output*
/// should either pick a pattern that cannot appear in the echoed command
/// line, or skip past the echo — as `turtle-tty run --wait` does (it starts
/// the search after the echoed input, which it knows because it typed it).
///
/// Capture errors that will not heal (unknown session, ...) abort
/// immediately; the loop never holds a backend lock across the sleep.
pub fn poll_wait(
    backend: &mut dyn Backend,
    session: &str,
    pattern: &str,
    scrollback: usize,
    timeout_ms: u64,
    absent: bool,
) -> Result<CaptureResult, IpcError> {
    poll_captures(session, pattern, scrollback, timeout_ms, absent, |opts| {
        backend.capture(session, opts)
    })
}

/// The pipe server locks its backend inside this callback only, so a second
/// client can send the very input that the first client is waiting for.
pub(crate) fn poll_captures(
    session: &str,
    pattern: &str,
    scrollback: usize,
    timeout_ms: u64,
    absent: bool,
    mut capture: impl FnMut(&CaptureOptions) -> Result<crate::CaptureData, IpcError>,
) -> Result<CaptureResult, IpcError> {
    let regex = regex::Regex::new(pattern)
        .map_err(|e| IpcError::bad_request(format!("invalid regex {pattern:?}: {e}")))?;
    let opts = CaptureOptions {
        scrollback,
        last_command: false,
        format: CaptureFormat::Text,
        trailing_blank_rows: false,
    };
    let deadline = Instant::now()
        .checked_add(Duration::from_millis(timeout_ms.max(1)))
        .ok_or_else(|| IpcError::bad_request("wait timeout is too large"))?;
    loop {
        let capture = capture(&opts)?;
        let capture = CaptureResult::new(session.to_string(), capture);
        let matched = capture
            .text
            .as_deref()
            .is_some_and(|text| regex.is_match(text));
        let satisfied = if absent { !matched } else { matched };
        if satisfied {
            return Ok(capture);
        }
        if Instant::now() >= deadline {
            return Err(IpcError::timeout(format!(
                "pattern {pattern:?} {} within {} ms (session {session})",
                if absent {
                    "is still present"
                } else {
                    "did not appear"
                },
                timeout_ms,
            ))
            .with_payload(json!({ "capture": capture })));
        }
        std::thread::sleep(WAIT_POLL_INTERVAL);
    }
}
