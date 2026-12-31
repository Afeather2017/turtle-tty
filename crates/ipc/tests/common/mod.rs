//! Shared helpers for the turtle-tty-ipc integration tests: unique pipe names,
//! temp dirs (on the drive the test runner points TMP at — E:, never the
//! nearly-full C:), and fake backends.
//!
//! Each integration test binary compiles this module separately, so some
//! helpers are unused in some binaries.

#![expect(
    clippy::expect_used,
    reason = "IPC fixtures require a temporary directory and a running test server."
)]
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use turtle_tty_ipc::{
    capture_screen, Backend, CaptureData, CaptureOptions, IpcError, SendInput, SessionInfo,
    SessionKind, ThemeInfo,
};
use turtle_tty_vt::{Attrs, Color, Screen};

/// Serializes tests that touch process-global environment variables.
pub static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A pipe name no other test (or GUI) can be using.
pub fn unique_pipe(tag: &str) -> String {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    format!(
        "\\\\.\\pipe\\turtle-tty-test-{}-{tag}-{n}",
        std::process::id()
    )
}

/// A fresh temp directory for a token file.
pub fn temp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir()
        .join("turtle-tty-ipc-tests")
        .join(format!("{}-{tag}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

pub fn token_path_in(dir: &std::path::Path) -> PathBuf {
    dir.join("ipc-token")
}

/// A screen with some content to capture.
pub fn demo_screen() -> Screen {
    let mut screen = Screen::new(20, 6);
    screen.put_line(0, "first", Color::indexed(2), Color::DEFAULT, Attrs::EMPTY);
    screen.put_line(
        1,
        "hello world",
        Color::DEFAULT,
        Color::rgb(0x11, 0x22, 0x33),
        Attrs::BOLD,
    );
    screen.set_cursor(turtle_tty_vt::Cursor {
        row: 3,
        col: 7,
        ..Default::default()
    });
    screen
}

/// A backend backed by one screen, counting what it receives.
pub struct FakeBackend {
    pub screen: Screen,
    pub sessions: Vec<SessionInfo>,
    pub sent: std::sync::Mutex<Vec<SendInput>>,
    pub theme: String,
    pub fail_capture: bool,
    pub quit_count: AtomicUsize,
}

impl FakeBackend {
    pub fn new() -> FakeBackend {
        FakeBackend {
            screen: demo_screen(),
            sessions: vec![SessionInfo {
                id: "s1".into(),
                title: "local: dev".into(),
                profile: Some("dev".into()),
                kind: SessionKind::Local,
                cols: 20,
                rows: 6,
                connected: true,
                exit: None,
            }],
            sent: std::sync::Mutex::new(Vec::new()),
            theme: "Breeze".into(),
            fail_capture: false,
            quit_count: AtomicUsize::new(0),
        }
    }
}

impl Backend for FakeBackend {
    fn sessions(&mut self) -> Result<Vec<SessionInfo>, IpcError> {
        Ok(self.sessions.clone())
    }

    fn capture(&mut self, session: &str, opts: &CaptureOptions) -> Result<CaptureData, IpcError> {
        if session != "s1" || self.fail_capture {
            return Err(IpcError::not_found(format!("no session {session:?}")));
        }
        let mut data = capture_screen(&self.screen, opts);
        data.exit = None;
        Ok(data)
    }

    fn send(&mut self, session: &str, input: &SendInput) -> Result<(), IpcError> {
        if session != "s1" {
            return Err(IpcError::not_found(format!("no session {session:?}")));
        }
        self.sent.lock().expect("sent lock").push(input.clone());
        Ok(())
    }

    fn resize(&mut self, _session: &str, cols: u16, rows: u16) -> Result<(), IpcError> {
        self.screen.resize(cols, rows);
        Ok(())
    }

    fn close(&mut self, session: &str) -> Result<(), IpcError> {
        self.sessions.retain(|s| s.id != session);
        Ok(())
    }

    fn set_theme(&mut self, name: Option<&str>) -> Result<ThemeInfo, IpcError> {
        if let Some(name) = name {
            self.theme = name.to_string();
        }
        Ok(ThemeInfo {
            current: self.theme.clone(),
            available: vec![self.theme.clone(), "Nord".into()],
        })
    }

    fn reload_config(&mut self) -> Result<(), IpcError> {
        Ok(())
    }

    fn quit(&mut self) {
        self.quit_count.fetch_add(1, Ordering::SeqCst);
    }
}

/// Starts a server + returns (server, token) for a unique pipe.
pub fn start_fake(
    tag: &str,
    backend: FakeBackend,
) -> (turtle_tty_ipc::IpcServer, String, String, PathBuf) {
    let pipe = unique_pipe(tag);
    let dir = temp_dir(tag);
    let token_path = token_path_in(&dir);
    let server = turtle_tty_ipc::IpcServer::start_on(&pipe, &token_path, Box::new(backend))
        .expect("server starts");
    let token = std::fs::read_to_string(&token_path)
        .expect("token file")
        .trim()
        .to_string();
    (server, pipe, token, token_path)
}
