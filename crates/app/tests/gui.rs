//! Real Win32 message loop + IPC + ConPTY. Every wait is bounded.
use putty_app::{run_app, AppOptions};
use putty_ipc::{
    CaptureFormat, CaptureResult, IpcClient, Request, Response, SessionInfo, SessionsResult,
};
use std::{
    fs,
    path::PathBuf,
    sync::{mpsc, Arc},
    time::Duration,
};

struct Gui {
    dir: PathBuf,
    pipe: String,
    done: mpsc::Receiver<i32>,
    hwnd: isize,
}

struct Prompt;

impl putty_ssh::Prompter for Prompt {
    fn prompt(&self, p: putty_ssh::PromptRequest) -> Option<String> {
        if p.secret {
            std::env::var("PUTTY_RS_TEST_PASSWORD").ok()
        } else {
            None
        }
    }
}

impl Gui {
    fn start() -> Self {
        Self::profile("local", None)
    }
    fn profile(name: &str, known: Option<&std::path::Path>) -> Self {
        let id = putty_ipc::new_session_id();
        let dir = std::env::temp_dir().join(format!("putty-gui-{id}"));
        fs::create_dir(&dir).unwrap();
        let pipe = format!(r"\\.\pipe\putty-gui-test-{id}");
        let config = format!(
            r#"[general]
window_cols = 88
window_rows = 20
default_profile = "local"
confirm_close = "never"
[general.ssh]
known_hosts_file = '{}'
use_agent = false
[profiles.local]
kind = "local"
shell = "cmd.exe /d"
[profiles.second]
kind = "command"
command = "cmd.exe /d"
[profiles.oneshot]
host = "localhost"
user = "Administrator"
host_key_policy = "strict"
auth = "password"
remote_command = "whoami"
[profiles.loopback]
host = "localhost"
user = "Administrator"
host_key_policy = "accept_new"
auth = "password"
"#,
            known
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| dir.join("known_hosts"))
                .display()
        );
        fs::write(dir.join("config.toml"), config).unwrap();
        let options = AppOptions {
            profile: Some(name.into()),
            config_dir: Some(dir.clone()),
            state_dir: Some(dir.clone()),
            pipe_name: Some(pipe.clone()),
            prompter: Some(Arc::new(Prompt)),
            show_window: std::env::var_os("PUTTY_RS_SHOTS").is_some(),
            ..AppOptions::default()
        };
        let (ready_tx, ready) = mpsc::channel();
        let (done_tx, done) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = done_tx.send(run_app(options, Some(ready_tx)));
        });
        let hwnd = ready
            .recv_timeout(Duration::from_secs(10))
            .expect("UI did not start");
        Self {
            dir,
            pipe,
            done,
            hwnd,
        }
    }

    fn request(&self, req: Request) -> Response {
        let client = IpcClient::connect_to(&self.pipe, &self.dir.join("ipc-token")).unwrap();
        let res = client.request(&req).unwrap();
        assert!(res.ok, "{req:?}: {:?}", res.error);
        res
    }

    fn sessions(&self) -> Vec<SessionInfo> {
        self.request(Request::Sessions)
            .into_typed::<SessionsResult>()
            .unwrap()
            .sessions
    }

    fn send(&self, id: &str, text: &str) {
        self.request(Request::Send {
            session: id.into(),
            text: Some(text.into()),
            keys: None,
            enter: true,
        });
    }

    fn wait(&self, id: &str, pattern: &str) {
        self.request(Request::Wait {
            session: id.into(),
            pattern: pattern.into(),
            scrollback: 0,
            timeout_ms: 8000,
            absent: false,
        });
    }

    fn screenshot(&self, name: &str) {
        if let Some(dir) = std::env::var_os("PUTTY_RS_SHOTS") {
            let dir = PathBuf::from(dir);
            fs::create_dir_all(&dir).unwrap();
            std::thread::sleep(Duration::from_millis(200));
            putty_app::png::capture_window_png(self.hwnd, &dir.join(name)).unwrap();
        }
    }

    fn stop(mut self, last_closed: bool) {
        if !last_closed {
            self.request(Request::Quit);
        }
        assert_eq!(
            self.done
                .recv_timeout(Duration::from_secs(6))
                .expect("GUI failed to stop"),
            0
        );
        self.hwnd = 0;
        assert!(!self.dir.join("ipc-token").exists());
        fs::remove_dir_all(&self.dir).unwrap();
    }
}

impl Drop for Gui {
    fn drop(&mut self) {
        if self.hwnd != 0 {
            use windows::Win32::{
                Foundation::{HWND, LPARAM, WPARAM},
                UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE},
            };
            // SAFETY: our test window. Post instead of blocking during test cleanup.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(self.hwnd as *mut _)),
                    WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
            if self.done.recv_timeout(Duration::from_secs(4)).is_ok() {
                let _ = fs::remove_dir_all(&self.dir);
            }
        }
    }
}

#[test]
fn local_window_round_trip() {
    let gui = Gui::start();
    let ping = gui
        .request(Request::Ping)
        .into_typed::<putty_ipc::PingResult>()
        .unwrap();
    assert_eq!(ping.version, putty_ipc::VERSION);
    let bad = IpcClient::connect_to(&gui.pipe, &gui.dir.join("ipc-token"))
        .unwrap()
        .request(&Request::Close {
            session: "missing-session".into(),
        })
        .unwrap();
    assert!(
        !bad.ok,
        "an invalid close must surface the error from the UI"
    );
    let sessions = gui.sessions();
    assert_eq!(sessions.len(), 1);
    let first = &sessions[0].id;
    gui.wait(first, "Microsoft");
    // Distinct pipe clients: a pending wait may not block the sender.
    let (pipe, token, id) = (gui.pipe.clone(), gui.dir.join("ipc-token"), first.clone());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let waiter = IpcClient::connect_to(&pipe, &token).unwrap();
        let res = waiter
            .request(&Request::Wait {
                session: id,
                pattern: "(?m)^smoke-你好\\s*$".into(),
                scrollback: 0,
                timeout_ms: 5000,
                absent: false,
            })
            .unwrap();
        let _ = tx.send(res);
    });
    std::thread::sleep(Duration::from_millis(100));
    gui.send(first, "echo smoke-你好");
    assert!(rx.recv_timeout(Duration::from_secs(6)).unwrap().ok);
    let cap: CaptureResult = gui
        .request(Request::Capture {
            session: first.clone(),
            scrollback: 0,
            last_command: false,
            format: CaptureFormat::Text,
            trailing_blank_rows: false,
        })
        .into_typed()
        .unwrap();
    assert!(cap.text.unwrap().contains("smoke-你好"));
    if std::env::var_os("PUTTY_RS_SHOTS").is_some() {
        gui.send(first, "prompt $E[36m$P$E[0m$G ");
        gui.send(first, "echo 中文输入和颜色测试");
        gui.wait(first, "(?m)^中文输入和颜色测试\\s*$");
    }
    gui.screenshot("local.png");
    let other = Gui::profile("second", None);
    let second = other.sessions()[0].id.clone();
    other.wait(&second, "Microsoft");
    assert_ne!(&second, first);
    assert_eq!(gui.sessions().len(), 1);
    other.request(Request::Resize {
        session: second.clone(),
        cols: 92,
        rows: 22,
    });
    let window = &other.sessions()[0];
    assert_eq!((window.cols, window.rows), (92, 22));
    other.send(&second, "echo second-window");
    other.wait(&second, "(?m)^second-window\\s*$");
    gui.screenshot("two.png");
    gui.request(Request::SetTheme {
        name: Some("Solarized Light".into()),
    });
    gui.screenshot("light.png");
    other.request(Request::Close { session: second });
    other.stop(true);
    gui.send(first, "echo survived");
    gui.wait(first, r"(?m)^survived\s*$");
    assert_eq!(gui.sessions()[0].id, *first);
    gui.stop(false);
}

#[test]
fn ime_commits_reach_the_shell_once_in_input_order() {
    use windows::Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::WindowsAndMessaging::{PostMessageW, WM_CHAR, WM_IME_CHAR},
    };
    let gui = Gui::start();
    let id = gui.sessions().remove(0).id;
    gui.wait(&id, "Microsoft");

    // Queue committed UTF-16 and ordinary text together, including a CJK
    // surrogate pair. No keyboard layout or foreground focus is required.
    for (msg, text) in [
        (WM_CHAR, "echo ime-"),
        (WM_IME_CHAR, "你好"),
        (WM_CHAR, "-"),
        (WM_IME_CHAR, "𠮷"),
        (WM_CHAR, "-end\r"),
    ] {
        for unit in text.encode_utf16() {
            // SAFETY: the test window lives until gui.stop. No borrowed buffers.
            unsafe {
                PostMessageW(
                    Some(HWND(gui.hwnd as *mut _)),
                    msg,
                    WPARAM(unit.into()),
                    LPARAM(1),
                )
                .unwrap();
            }
        }
    }
    gui.wait(&id, "(?m)^ime-你好-𠮷-end\\s*$");
    gui.stop(false);
}

#[test]
fn send_immediately_after_open_and_cancel_startup() {
    let gui = Gui::start();
    let id = gui.sessions()[0].id.clone();
    gui.send(&id, "echo first-keystrokes");
    gui.wait(&id, "(?m)^first-keystrokes\\s*$");
    let other = Gui::profile("second", None);
    let id = other.sessions()[0].id.clone();
    other.request(Request::Close { session: id });
    other.stop(true);
    gui.stop(false);
}

#[test]
fn closing_the_last_chatty_window_exits() {
    let gui = Gui::start();
    let id = gui.sessions().remove(0).id;
    gui.wait(&id, "Microsoft");
    gui.send(
        &id,
        "for /l %n in (1,1,18000) do @echo noisy-%n abcdefghijklmnopqrstuvwxyz",
    );
    gui.wait(&id, "(?m)^noisy-[0-9]+ abcdef");
    gui.request(Request::Close { session: id });
    gui.stop(true);
}

#[test]
#[ignore = "requires local OpenSSH server and PUTTY_RS_TEST_PASSWORD"]
fn ssh_loopback() {
    let gui = Gui::profile("loopback", None);
    let id = gui.sessions()[0].id.clone();
    gui.wait(&id, "Microsoft");
    gui.send(&id, "whoami");
    gui.wait(&id, r"(?im)^.*\\administrator\s*$");
    assert!(gui.dir.join("known_hosts").is_file());
    let other = Gui::profile("oneshot", Some(&gui.dir.join("known_hosts")));
    let once = other.sessions()[0].id.clone();
    other.wait(&once, r"(?im)^.*\\administrator\s*$");
    other.stop(false);
    gui.stop(false);
}
