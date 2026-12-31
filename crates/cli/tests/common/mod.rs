//! Shared helpers for the turtle-tty-cli tests: a fake IPC link, an output
//! capture buffer, and a temp config dir helper.

#![expect(
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "The mock backend uses fixed sessions and fails fast on fixture errors."
)]
#![allow(dead_code)]

use std::cell::RefCell;
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;

use turtle_tty_ipc::{
    ErrorCode, IpcError, PingResult, Request, Response, SessionInfo, SessionKind, SessionsResult,
    ThemeInfo, GUI_NOT_RUNNING_HINT,
};

/// Serializes tests that touch process-global environment variables.
pub static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A temp directory for config/state, on the drive TMP points at (E:).
pub fn temp_config_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "turtle-tty-cli-tests-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

/// What the fake GUI knows and records.
pub struct FakeState {
    pub sessions: Vec<SessionInfo>,
    /// The capture text served for every session.
    pub text: String,
    /// "READY" appears in the capture only after this many `wait` polls.
    pub ready_after_polls: usize,
    pub polls: usize,
    /// Every request that arrived (in order).
    pub seen: Vec<Request>,
    /// When set, every request fails with this error.
    pub fail_with: Option<IpcError>,
    /// The last theme passed to `set_theme`.
    pub theme: String,
}

pub type FakeLink = Rc<RefCell<FakeState>>;

pub fn fake_link() -> FakeLink {
    Rc::new(RefCell::new(FakeState {
        sessions: vec![SessionInfo {
            id: "s1".into(),
            title: "local: dev".into(),
            profile: Some("dev".into()),
            kind: SessionKind::Local,
            cols: 80,
            rows: 24,
            connected: true,
            exit: None,
        }],
        text: "hello world\n$ ".to_string(),
        ready_after_polls: 0,
        polls: 0,
        seen: Vec::new(),
        fail_with: None,
        theme: "Breeze".into(),
    }))
}

pub fn fake_link_not_running() -> FakeLink {
    let link = fake_link();
    link.borrow_mut().fail_with = Some(IpcError::not_running("no GUI on the pipe"));
    link
}

/// The link handle passed to `run_with`; shares state with the Rc above.
pub struct FakeHandle(pub FakeLink);

impl turtle_tty_cli::link::IpcLink for FakeHandle {
    fn open_window(
        &mut self,
        profile: &str,
        cols: Option<u16>,
        rows: Option<u16>,
    ) -> Result<Response, IpcError> {
        let mut state = self.0.borrow_mut();
        if let Some(e) = &state.fail_with {
            return Err(e.clone());
        }
        let mut session = state.sessions[0].clone();
        session.id = "s2".into();
        session.title = format!("{profile} (new)");
        session.profile = Some(profile.into());
        session.cols = cols.unwrap_or(80);
        session.rows = rows.unwrap_or(24);
        state.sessions.push(session.clone());
        Ok(Response::ok(serde_json::json!({"session":session})))
    }
    fn request(&mut self, req: &Request) -> Result<Response, IpcError> {
        let mut state = self.0.borrow_mut();
        if let Some(e) = &state.fail_with {
            return Err(e.clone());
        }
        state.seen.push(req.clone());
        match req {
            Request::Ping => Ok(Response::ok(&PingResult {
                version: "9.9.9-test".into(),
                pid: 4242,
            })),
            Request::Sessions => Ok(Response::ok(&SessionsResult {
                sessions: state.sessions.clone(),
            })),
            Request::Capture {
                session,
                format,
                trailing_blank_rows,
                ..
            } => {
                if state.sessions.iter().all(|s| s.id != *session) {
                    return Err(IpcError::not_found(format!("no session {session:?}")));
                }
                let mut text = state.text.clone();
                if state.polls >= state.ready_after_polls && state.ready_after_polls > 0 {
                    text.push_str("READY");
                }
                if *format == turtle_tty_ipc::CaptureFormat::Text {
                    let mut value = serde_json::json!({
                        "session": session,
                        "cols": 80, "rows": 24,
                        "cursor": {"row": 1, "col": 2},
                        "exit": null,
                        "text": text,
                    });
                    if *trailing_blank_rows {
                        value["text"] = serde_json::json!(format!("{text}\n\n"));
                    }
                    Ok(Response::ok(&value))
                } else {
                    Ok(Response::ok(serde_json::json!({
                        "session": session,
                        "cols": 80, "rows": 24,
                        "cursor": {"row": 1, "col": 2},
                        "exit": null,
                        "cells": [[{"ch": "h", "fg": "#abcdef", "bg": "#000000", "attrs": ["bold"]}]],
                    })))
                }
            }
            Request::Wait {
                pattern,
                timeout_ms,
                absent,
                ..
            } => {
                // Simulate the GUI-side polling loop, quickly.
                let deadline = std::time::Instant::now()
                    + std::time::Duration::from_millis((*timeout_ms).min(1500));
                loop {
                    state.polls += 1;
                    let mut text = state.text.clone();
                    if state.polls >= state.ready_after_polls && state.ready_after_polls > 0 {
                        text.push_str("READY");
                    }
                    let matched = regex::Regex::new(pattern)
                        .expect("fake regex")
                        .is_match(&text);
                    let satisfied = if *absent { !matched } else { matched };
                    if satisfied {
                        return Ok(Response::ok(serde_json::json!({
                            "session": state.sessions[0].id,
                            "cols": 80, "rows": 24,
                            "cursor": {"row": 1, "col": 2},
                            "exit": null,
                            "text": text,
                        })));
                    }
                    if std::time::Instant::now() >= deadline {
                        let err = IpcError::timeout(format!("pattern {pattern:?} did not appear"))
                            .with_payload(serde_json::json!({
                                "capture": {
                                    "session": state.sessions[0].id,
                                    "cols": 80, "rows": 24,
                                    "cursor": {"row": 1, "col": 2},
                                    "exit": null,
                                    "text": text,
                                }
                            }));
                        return Ok(Response::err(&err));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
            Request::Resize { .. } | Request::Close { .. } | Request::ReloadConfig => {
                Ok(Response::ok(()))
            }
            Request::Quit => Ok(Response::ok(())),
            Request::Send { .. } => Ok(Response::ok(())),
            Request::SetTheme { name } => {
                state.theme = name.clone().unwrap_or_else(|| "Breeze".into());
                Ok(Response::ok(&ThemeInfo {
                    current: state.theme.clone(),
                    available: vec!["Breeze".into(), "Nord".into()],
                }))
            }
        }
    }
}

/// Runs `turtle-tty-cli <args...>` against a fake link, returning
/// (exit code, stdout, stderr).
pub fn run_cli(link: &FakeLink, args: &[&str]) -> (i32, String, String) {
    let mut handle = FakeHandle(link.clone());
    let os_args: Vec<OsString> = args.iter().map(OsString::from).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = turtle_tty_cli::run_with(&mut handle, &os_args, &mut out, &mut err);
    (
        code,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    )
}

pub fn error(code: ErrorCode, message: &str) -> IpcError {
    IpcError::new(code, message)
}

pub fn hint_text() -> &'static str {
    GUI_NOT_RUNNING_HINT
}
