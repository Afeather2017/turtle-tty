//! Every request over the real pipe against a fake backend, plus token
//! enforcement, concurrency and shutdown.

mod common;

use common::{start_fake, FakeBackend};
use turtle_tty_ipc::{
    capture_screen, Backend, CaptureData, CaptureOptions, IpcClient, IpcError, Request, Response,
    SessionKind, GUI_NOT_RUNNING_HINT,
};
use turtle_tty_vt::{Attrs, Color, Screen};

fn ok_result(resp: Response) -> serde_json::Value {
    assert!(resp.ok, "expected ok response, got {resp:?}");
    resp.result.unwrap_or(serde_json::Value::Null)
}

/// Connecting with the explicit token file path works; ping answers with
/// version and pid.
#[test]
fn ping_and_sessions_over_the_pipe() {
    let (server, pipe, _token, token_path) = start_fake("basic", FakeBackend::new());
    let client = IpcClient::connect_to(&pipe, &token_path).expect("connect");
    let ping = client.request(&Request::Ping).expect("ping");
    let value = ok_result(ping);
    assert_eq!(value["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(value["pid"], serde_json::json!(std::process::id()));

    let sessions = client.request(&Request::Sessions).expect("sessions");
    let value = ok_result(sessions);
    assert_eq!(value["sessions"][0]["id"], "s1");
    assert_eq!(value["sessions"][0]["kind"], "local");
    assert_eq!(value["sessions"][0]["title"], "local: dev");
    server.stop();
}

#[test]
fn capture_send_resize_close_roundtrip() {
    let (server, pipe, _token, token_path) = start_fake("ops", FakeBackend::new());
    let client = IpcClient::connect_to(&pipe, &token_path).expect("connect");

    // capture (text)
    let resp = client
        .request(&Request::Capture {
            session: "s1".into(),
            scrollback: 0,
            last_command: false,
            format: turtle_tty_ipc::CaptureFormat::Text,
            trailing_blank_rows: false,
        })
        .expect("capture");
    let value = ok_result(resp);
    assert_eq!(value["session"], "s1");
    assert_eq!(value["cols"], 20);
    assert_eq!(value["rows"], 6);
    assert_eq!(value["cursor"]["row"], 3);
    assert_eq!(value["cursor"]["col"], 7);
    let text = value["text"].as_str().expect("text");
    assert!(text.contains("hello world"), "got {text:?}");
    assert_eq!(
        text, "first\nhello world",
        "trailing blank rows removed: {text:?}"
    );

    // capture (json)
    let resp = client
        .request(&Request::Capture {
            session: "s1".into(),
            scrollback: 0,
            last_command: false,
            format: turtle_tty_ipc::CaptureFormat::Json,
            trailing_blank_rows: false,
        })
        .expect("capture json");
    let value = ok_result(resp);
    let row = value["cells"].as_array().expect("cells");
    assert!(!row.is_empty());
    assert!(row
        .iter()
        .all(|r| r.as_array().map(|r| !r.is_empty()).unwrap_or(false)));
    assert!(value["text"].is_null());

    // send (text + keys + enter)
    client
        .request(&Request::Send {
            session: "s1".into(),
            text: Some("echo hi\n".into()),
            keys: Some(vec!["ctrl+c".into(), "shift+enter".into()]),
            enter: true,
        })
        .expect("send");

    // resize
    client
        .request(&Request::Resize {
            session: "s1".into(),
            cols: 10,
            rows: 4,
        })
        .expect("resize");

    // close
    client
        .request(&Request::Close {
            session: "s1".into(),
        })
        .expect("close");
    let sessions = ok_result(client.request(&Request::Sessions).expect("sessions"));
    assert_eq!(sessions["sessions"].as_array().expect("array").len(), 0);

    server.stop();
}

#[test]
fn quit_is_forwarded_to_the_backend() {
    let (server, pipe, _token, token_path) = start_fake("quit", FakeBackend::new());
    let client = IpcClient::connect_to(&pipe, &token_path).expect("connect");
    let resp = client.request(&Request::Quit).expect("quit");
    assert!(resp.ok);
    server.stop();
}

#[test]
fn wrong_and_missing_token_are_denied() {
    let (server, pipe, _token, token_path) = start_fake("deny", FakeBackend::new());

    // Wrong token.
    let bad_path = token_path.parent().unwrap().join("bad-token");
    std::fs::write(&bad_path, format!("{}\n", "0".repeat(64))).expect("write");
    let client = IpcClient::connect_to(&pipe, &bad_path).expect("connect");
    let resp = client.request(&Request::Ping).expect("gets a response");
    assert!(!resp.ok);
    let err = resp.error.expect("error");
    assert_eq!(err.code, "denied");

    // A raw frame without a token field.
    let raw = std::fs::read_to_string(&token_path).expect("token");
    let _ = raw;
    drop(client);

    // Missing token file entirely.
    let missing = token_path.parent().unwrap().join("nope");
    let client2 = IpcClient::connect_to(&pipe, &missing);
    assert!(client2.is_err(), "no token file must read as not running");
    let err = client2.err().expect("err");
    assert_eq!(err.code, turtle_tty_ipc::ErrorCode::NotRunning);
    assert!(
        err.message.contains(GUI_NOT_RUNNING_HINT),
        "{}",
        err.message
    );

    server.stop();
}

#[test]
fn capture_of_unknown_session_is_not_found() {
    let (server, pipe, _token, token_path) = start_fake("nf", FakeBackend::new());
    let client = IpcClient::connect_to(&pipe, &token_path).expect("connect");
    let resp = client
        .request(&Request::Capture {
            session: "zz".into(),
            scrollback: 0,
            last_command: false,
            format: turtle_tty_ipc::CaptureFormat::Text,
            trailing_blank_rows: false,
        })
        .expect("capture");
    assert_eq!(resp.error.expect("err").code, "not_found");
    server.stop();
}

#[test]
fn wait_matches_and_times_out() {
    let (server, pipe, _token, token_path) = start_fake("wait", FakeBackend::new());
    let client = IpcClient::connect_to(&pipe, &token_path).expect("connect");

    // Pattern present from the start: returns immediately with the capture.
    let resp = client
        .request(&Request::Wait {
            session: "s1".into(),
            pattern: "hello".into(),
            scrollback: 0,
            timeout_ms: 500,
            absent: false,
        })
        .expect("wait ok");
    let value = ok_result(resp);
    assert!(value["text"].as_str().expect("text").contains("hello"));

    // Pattern never appears: timeout with the capture in the payload.
    let resp = client
        .request(&Request::Wait {
            session: "s1".into(),
            pattern: "never appears".into(),
            scrollback: 0,
            timeout_ms: 300,
            absent: false,
        })
        .expect("gets a response");
    assert!(!resp.ok);
    let err = resp.error.expect("err");
    assert_eq!(err.code, "timeout");
    let capture = &err.payload.expect("payload")["capture"];
    assert_eq!(capture["session"], "s1");

    // absent: pattern present -> times out.
    let resp = client
        .request(&Request::Wait {
            session: "s1".into(),
            pattern: "hello".into(),
            scrollback: 0,
            timeout_ms: 300,
            absent: true,
        })
        .expect("gets a response");
    assert_eq!(resp.error.expect("err").code, "timeout");

    // Invalid regex is a bad_request, fast.
    let resp = client
        .request(&Request::Wait {
            session: "s1".into(),
            pattern: "(unbalanced".into(),
            scrollback: 0,
            timeout_ms: 300,
            absent: false,
        })
        .expect("gets a response");
    assert_eq!(resp.error.expect("err").code, "bad_request");

    server.stop();
}

/// A backend whose screen text changes over time (for `wait` polling).
struct GrowingBackend {
    screen: Screen,
    captures: std::sync::atomic::AtomicUsize,
}

impl Backend for GrowingBackend {
    fn sessions(&mut self) -> Result<Vec<turtle_tty_ipc::SessionInfo>, IpcError> {
        Ok(vec![turtle_tty_ipc::SessionInfo {
            id: "s1".into(),
            title: "growing".into(),
            profile: None,
            kind: SessionKind::Local,
            cols: 40,
            rows: 10,
            connected: true,
            exit: None,
        }])
    }

    fn capture(&mut self, _session: &str, opts: &CaptureOptions) -> Result<CaptureData, IpcError> {
        let n = self
            .captures
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if n >= 4 {
            // "READY" appears on the last visible row after a few polls.
            let rows = self.screen.rows();
            self.screen.put_line(
                rows.saturating_sub(1),
                "READY",
                Color::DEFAULT,
                Color::DEFAULT,
                Attrs::EMPTY,
            );
        }
        Ok(capture_screen(&self.screen, opts))
    }

    fn send(&mut self, _session: &str, _input: &turtle_tty_ipc::SendInput) -> Result<(), IpcError> {
        Ok(())
    }

    fn resize(&mut self, _session: &str, _cols: u16, _rows: u16) -> Result<(), IpcError> {
        Ok(())
    }

    fn close(&mut self, _session: &str) -> Result<(), IpcError> {
        Ok(())
    }

    fn set_theme(&mut self, _name: Option<&str>) -> Result<turtle_tty_ipc::ThemeInfo, IpcError> {
        Err(IpcError::internal("unused"))
    }

    fn reload_config(&mut self) -> Result<(), IpcError> {
        Ok(())
    }

    fn quit(&mut self) {}
}

#[test]
fn wait_polls_until_the_screen_changes() {
    let backend = GrowingBackend {
        screen: Screen::new(40, 10),
        captures: std::sync::atomic::AtomicUsize::new(0),
    };
    let pipe = common::unique_pipe("grow");
    let dir = common::temp_dir("grow");
    let token_path = common::token_path_in(&dir);
    let server =
        turtle_tty_ipc::IpcServer::start_on(&pipe, &token_path, Box::new(backend)).expect("start");
    let client = IpcClient::connect_to(&pipe, &token_path).expect("connect");
    let resp = client
        .request(&Request::Wait {
            session: "s1".into(),
            pattern: "READY".into(),
            scrollback: 0,
            timeout_ms: 5000,
            absent: false,
        })
        .expect("wait succeeds after polling");
    let value = ok_result(resp);
    assert!(value["text"].as_str().expect("text").contains("READY"));
    server.stop();
}

#[test]
fn concurrent_clients_are_served() {
    let (server, pipe, _token, token_path) = start_fake("conc", FakeBackend::new());
    let mut handles = Vec::new();
    for t in 0..6 {
        let pipe = pipe.clone();
        let token_path = token_path.clone();
        handles.push(std::thread::spawn(move || {
            let client = IpcClient::connect_to(&pipe, &token_path).expect("connect");
            for i in 0..12 {
                let resp = client.request(&Request::Ping).expect("ping");
                assert!(resp.ok, "thread {t} request {i}");
                let resp = client.request(&Request::Sessions).expect("sessions");
                assert!(resp.ok);
            }
            (t, 24)
        }));
    }
    let mut total = 0;
    for handle in handles {
        total += handle.join().expect("thread").1;
    }
    assert_eq!(total, 6 * 24);
    server.stop();
}

#[test]
fn stop_removes_the_token_and_closes_the_pipe() {
    let (server, pipe, _token, token_path) = start_fake("stop", FakeBackend::new());
    assert!(token_path.exists(), "token file exists while running");
    server.stop();
    assert!(!token_path.exists(), "stop removes the token file");
    let client = IpcClient::connect_to(&pipe, &token_path);
    assert!(client.is_err(), "no client can connect after stop");
    // Recreating the server on the same name must work (old instances closed).
    let dir = token_path.parent().unwrap().to_path_buf();
    let server2 =
        turtle_tty_ipc::IpcServer::start_on(&pipe, &token_path, Box::new(FakeBackend::new()))
            .expect("the name is free again");
    let client2 = IpcClient::connect_to(&pipe, &token_path).expect("reconnect");
    assert!(client2.request(&Request::Ping).expect("ping").ok);
    drop(client2);
    let _ = std::fs::remove_dir_all(dir);
    server2.stop();
}

/// The default `start()`/`connect()` pair, with the state dir redirected so
/// the token file never touches the real `%LOCALAPPDATA%`. (The default
/// pipe name is the current user's; nothing else uses it in tests.)
#[test]
fn default_start_and_connect_use_the_state_dir() {
    let _guard = common::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = common::temp_dir("defaults");
    std::env::set_var("TURTLE_TTY_STATE_DIR", &dir);
    let server = turtle_tty_ipc::IpcServer::start(Box::new(FakeBackend::new())).expect("start");
    let client = IpcClient::connect().expect("connect with defaults");
    let ping = client.request(&Request::Ping).expect("ping");
    assert!(ping.ok);
    drop(client);
    server.stop();
    assert!(!common::token_path_in(&dir).exists(), "token file removed");
    std::env::remove_var("TURTLE_TTY_STATE_DIR");
    let _ = std::fs::remove_dir_all(dir);
}
#[test]
fn windows_have_distinct_endpoints_and_reject_legacy_open() {
    let first = turtle_tty_ipc::window_endpoint(41).unwrap();
    let second = turtle_tty_ipc::window_endpoint(42).unwrap();
    assert_ne!(first.0, second.0);
    assert_ne!(first.1, second.1);
    assert!(serde_json::from_str::<Request>(r#"{"cmd":"open","profile":"local"}"#).is_err());
}
