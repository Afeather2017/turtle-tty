//! UiDispatcher + UiBackend: closures land on the "UI thread" (here: a
//! helper thread pumping the queue, since tests have no window), the
//! UiBackend implements Backend end to end through a real IpcServer.

mod common;

use std::sync::Arc;
use std::time::Duration;

use turtle_tty_ipc::{
    Backend, IpcClient, Request, Response, UiBackend, UiDispatcher, WAKE_MESSAGE,
};
use turtle_tty_vt::{Attrs, Color, Screen};

/// The UI-owned state (as a real GUI would have it).
#[derive(Default)]
struct UiState {
    screen: Option<Screen>,
    theme: String,
    calls: usize,
}

/// Drains the dispatcher from a helper thread (in a real GUI the WndProc
/// does this on the UI thread itself, so no `Send` bound is needed there).
#[expect(
    clippy::expect_used,
    reason = "The test message pump must fail on a poisoned lock."
)]
fn spawn_pump<T: Send + 'static>(
    dispatcher: Arc<UiDispatcher<T>>,
    state: Arc<std::sync::Mutex<T>>,
) {
    std::thread::spawn(move || loop {
        {
            let mut guard = state.lock().expect("state lock");
            dispatcher.pump(&mut guard);
        }
        std::thread::sleep(Duration::from_millis(2));
    });
}

#[test]
fn wake_message_is_wm_app_plus_one() {
    assert_eq!(WAKE_MESSAGE, 0x8001);
    assert_eq!(UiDispatcher::<UiState>::wake_message(), 0x8001);
}

#[test]
fn call_runs_closures_on_the_pumping_thread() {
    // PostMessageW fails harmlessly for this placeholder HWND. The pump
    // thread below is what makes the calls complete.
    let dispatcher = Arc::new(UiDispatcher::<UiState>::new(turtle_tty_ipc::HWND(
        std::ptr::dangling_mut(),
    )));
    let state = Arc::new(std::sync::Mutex::new(UiState::default()));
    spawn_pump(dispatcher.clone(), state.clone());

    let answer = dispatcher
        .call(Box::new(|state: &mut UiState| {
            state.theme = "Nord".into();
            state.calls += 1;
            41 + 1
        }))
        .expect("call completes");
    assert_eq!(answer, 42);
    {
        let guard = state.lock().expect("lock");
        assert_eq!(guard.theme, "Nord");
        assert_eq!(guard.calls, 1);
    }

    // Closures run in order, one per call.
    let order = dispatcher
        .call(Box::new(|state: &mut UiState| {
            state.calls += 1;
            state.calls
        }))
        .expect("second call");
    assert_eq!(order, 2);
}

/// The one function a GUI writes: requests in, responses out, full access
/// to the UI state it receives.
fn ui_handler(state: &mut UiState, request: Request) -> Result<Response, turtle_tty_ipc::IpcError> {
    state.calls = state.calls.saturating_add(1);
    match request {
        Request::Ping => Ok(Response::ok(&turtle_tty_ipc::PingResult {
            version: "test".into(),
            pid: 1234,
        })),
        Request::Sessions => Ok(Response::ok(&turtle_tty_ipc::SessionsResult {
            sessions: vec![turtle_tty_ipc::SessionInfo {
                id: "ui1".into(),
                title: "UI session".into(),
                profile: None,
                kind: turtle_tty_ipc::SessionKind::Local,
                cols: 40,
                rows: 10,
                connected: true,
                exit: None,
            }],
        })),
        Request::Capture {
            session, format, ..
        } => {
            if session != "ui1" {
                return Err(turtle_tty_ipc::IpcError::not_found(format!(
                    "no session {session:?}"
                )));
            }
            let screen = state
                .screen
                .as_ref()
                .ok_or_else(|| turtle_tty_ipc::IpcError::not_found("the tab went away"))?;
            let data = turtle_tty_ipc::capture_screen(
                screen,
                &turtle_tty_ipc::CaptureOptions {
                    format,
                    ..Default::default()
                },
            );
            Ok(Response::ok(turtle_tty_ipc::CaptureResult::new(
                session, data,
            )))
        }
        Request::SetTheme { name } => {
            if let Some(name) = name {
                state.theme = name;
            }
            Ok(Response::ok(&turtle_tty_ipc::ThemeInfo {
                current: state.theme.clone(),
                available: vec!["Breeze".into(), "Nord".into()],
            }))
        }
        Request::Quit => Ok(Response::ok(())),
        _ => Err(turtle_tty_ipc::IpcError::bad_request(
            "the test handler handles less",
        )),
    }
}

#[test]
fn ui_backend_serves_requests_through_the_server() {
    let hwnd = turtle_tty_ipc::HWND(std::ptr::dangling_mut());
    let (backend, dispatcher) = UiBackend::new(hwnd, Arc::new(ui_handler));

    // Seed the UI state with screen content before the traffic starts.
    let mut screen = Screen::new(40, 6);
    screen.put_line(2, "on screen", Color::DEFAULT, Color::DEFAULT, Attrs::EMPTY);
    let state = Arc::new(std::sync::Mutex::new(UiState {
        screen: Some(screen),
        theme: "Breeze".into(),
        calls: 0,
    }));
    spawn_pump(dispatcher.clone(), state.clone());

    let pipe = common::unique_pipe("uibackend");
    let dir = common::temp_dir("uibackend");
    let token_path = common::token_path_in(&dir);
    let server = turtle_tty_ipc::IpcServer::start_on(&pipe, &token_path, Box::new(backend))
        .expect("server over UiBackend starts");

    let client = IpcClient::connect_to(&pipe, &token_path).expect("connect");
    // `ping` is answered by the IPC layer itself (version + pid of the GUI
    // process); it never reaches the UI handler.
    let ping = client.request(&Request::Ping).expect("ping");
    assert!(ping.ok);
    assert_eq!(
        ping.result.expect("result")["pid"],
        serde_json::json!(std::process::id())
    );

    let sessions = client.request(&Request::Sessions).expect("sessions");
    assert_eq!(sessions.result.expect("r")["sessions"][0]["id"], "ui1");

    let capture = client
        .request(&Request::Capture {
            session: "ui1".into(),
            scrollback: 0,
            last_command: false,
            format: turtle_tty_ipc::CaptureFormat::Text,
            trailing_blank_rows: false,
        })
        .expect("capture");
    let text = capture.result.expect("r")["text"]
        .as_str()
        .expect("text")
        .to_string();
    assert!(
        text.contains("on screen"),
        "screen content flows through: {text:?}"
    );

    let capture_bad = client
        .request(&Request::Capture {
            session: "zz".into(),
            scrollback: 0,
            last_command: false,
            format: turtle_tty_ipc::CaptureFormat::Text,
            trailing_blank_rows: false,
        })
        .expect("capture error response");
    assert_eq!(capture_bad.error.expect("err").code, "not_found");

    let theme = client
        .request(&Request::SetTheme {
            name: Some("Nord".into()),
        })
        .expect("set_theme");
    assert_eq!(theme.result.expect("r")["current"], "Nord");
    assert_eq!(
        state.lock().expect("lock").theme,
        "Nord",
        "the handler mutated the UI state"
    );

    // A second UiBackend on the same dispatcher serves a direct call
    // (what the `turtle-tty run`-style code would do if it lived in-process).
    let mut direct = UiBackend::with_dispatcher(dispatcher.clone(), Arc::new(ui_handler));
    let data = direct
        .capture("ui1", &turtle_tty_ipc::CaptureOptions::default())
        .expect("direct backend capture");
    assert!(data.text.expect("text").contains("on screen"));

    server.stop();
    assert!(
        state.lock().expect("lock").calls >= 5,
        "handler ran for every request"
    );
}
