//! The GUI-driving commands against a fake link: exit codes, output and
//! `--json`, session resolution, `is_cli_invocation`.

mod common;

use common::{fake_link, run_cli};

#[test]
fn is_cli_invocation_table() {
    let os = |s: &str| std::ffi::OsString::from(s);
    assert!(turtle_tty_cli::is_cli_invocation(&[os("ping")]));
    assert!(turtle_tty_cli::is_cli_invocation(&[os("sessions")]));
    assert!(turtle_tty_cli::is_cli_invocation(&[os("run")]));
    assert!(turtle_tty_cli::is_cli_invocation(&[os("bench")]));
    assert!(turtle_tty_cli::is_cli_invocation(&[os("help")]));
    assert!(turtle_tty_cli::is_cli_invocation(&[os("--help")]));
    assert!(turtle_tty_cli::is_cli_invocation(&[os("-h")]));
    assert!(turtle_tty_cli::is_cli_invocation(&[
        os("theme"),
        os("list")
    ]));
    // A bare invocation starts the GUI -> not a CLI invocation.
    assert!(!turtle_tty_cli::is_cli_invocation(&[]));
    assert!(!turtle_tty_cli::is_cli_invocation(&[os("--version")]));
    assert!(!turtle_tty_cli::is_cli_invocation(&[os(
        "definitely-not-a-command"
    )]));
}

#[test]
fn ping_prints_version_and_pid() {
    let link = fake_link();
    let (code, out, err) = run_cli(&link, &["ping"]);
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("9.9.9-test"), "{out}");
    assert!(out.contains("4242"), "{out}");
}

#[test]
fn ping_json_prints_the_raw_response() {
    let link = fake_link();
    let (code, out, _) = run_cli(&link, &["ping", "--json"]);
    assert_eq!(code, 0);
    let value: serde_json::Value = serde_json::from_str(out.trim()).expect("json");
    assert_eq!(value["ok"], true);
    assert_eq!(value["result"]["pid"], 4242);
}

#[test]
fn sessions_lists_and_marks_exit() {
    let link = fake_link();
    {
        let mut state = link.borrow_mut();
        state.sessions.push(turtle_tty_ipc::SessionInfo {
            id: "s3".into(),
            title: "local".into(),
            profile: Some("shell".into()),
            kind: turtle_tty_ipc::SessionKind::Local,
            cols: 100,
            rows: 30,
            connected: false,
            exit: Some("exit code 0".into()),
        });
    }
    let (code, out, err) = run_cli(&link, &["sessions"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("s1"), "{out}");
    assert!(out.contains("local: dev"), "{out}");
    assert!(out.contains("connected"), "{out}");
    assert!(out.contains("exit code 0"), "{out}");
    assert!(out.contains("profile=dev"), "{out}");

    let (code, out, _) = run_cli(&link, &["sessions", "--json"]);
    assert_eq!(code, 0);
    let value: serde_json::Value = serde_json::from_str(out.trim()).expect("json");
    assert_eq!(
        value["result"]["sessions"].as_array().map(Vec::len),
        Some(2)
    );
}

#[test]
fn open_prints_the_new_session() {
    let link = fake_link();
    let (code, out, err) = run_cli(&link, &["open", "dev", "--cols", "120", "--rows", "40"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("s2"), "{out}");
    assert!(out.contains("120x40"), "{out}");
}

#[test]
fn capture_prints_text_and_supports_flags() {
    let link = fake_link();
    let (code, out, err) = run_cli(&link, &["capture", "s1"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("hello world"), "{out:?}");

    // By title.
    let (code, out, _) = run_cli(&link, &["capture", "local: dev"]);
    assert_eq!(code, 0);
    assert!(out.contains("hello world"), "{out:?}");

    // By profile name.
    let (code, out, _) = run_cli(&link, &["capture", "dev"]);
    assert_eq!(code, 0);
    assert!(out.contains("hello world"), "{out:?}");

    // --json prints the raw response envelope; it also switches the capture
    // to the per-cell format (see `turtle-tty help capture`).
    let (code, out, _) = run_cli(&link, &["capture", "s1", "--json"]);
    assert_eq!(code, 0);
    let value: serde_json::Value = serde_json::from_str(out.trim()).expect("json");
    assert_eq!(value["ok"], true);
    assert!(value["result"]["cells"]
        .as_array()
        .map(|c| !c.is_empty())
        .unwrap_or(false));

    // --json with the json cell format has cells, no text.
    let (code, out, _) = run_cli(
        &link,
        &["capture", "s1", "--json", "--last-command", "--no-trim"],
    );
    assert_eq!(code, 0);
    let value: serde_json::Value = serde_json::from_str(out.trim()).expect("json");
    assert!(value["result"]["cells"]
        .as_array()
        .map(|c| !c.is_empty())
        .unwrap_or(false));

    // Unknown session -> exit 2.
    let (code, _, err) = run_cli(&link, &["capture", "zz"]);
    assert_eq!(code, 2, "{err}");

    // Ambiguous (two sessions share a title) -> exit 1.
    {
        let mut state = link.borrow_mut();
        let mut twin = state.sessions[0].clone();
        twin.id = "s9".to_string();
        state.sessions.push(twin);
    }
    let (code, _, err) = run_cli(&link, &["capture", "local: dev"]);
    assert_eq!(code, 1, "ambiguous must be usage: {err}");
    assert!(err.contains("matches 2"), "{err}");
}

#[test]
fn send_builds_the_request() {
    let link = fake_link();
    let (code, _, err) = run_cli(
        &link,
        &[
            "send",
            "s1",
            "--text",
            "echo hi",
            "--keys",
            "ctrl+c,enter",
            "--enter",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let sent = {
        let state = link.borrow();
        state
            .seen
            .iter()
            .find_map(|r| match r {
                turtle_tty_ipc::Request::Send {
                    text, keys, enter, ..
                } => Some((text.clone(), keys.clone(), *enter)),
                _ => None,
            })
            .expect("a send request was made")
    };
    assert_eq!(sent.0.as_deref(), Some("echo hi"));
    assert_eq!(
        sent.1.as_deref(),
        Some(&["ctrl+c".to_string(), "enter".to_string()][..])
    );
    assert!(sent.2, "--enter forwarded");

    // --file reads the file (and \n is sent through unchanged here; the
    // GUI translates it).
    let dir = std::env::temp_dir().join(format!("turtle-tty-cli-send-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let file = dir.join("input.txt");
    std::fs::write(&file, "from file").expect("write");
    let (code, _, err) = run_cli(
        &link,
        &["send", "s1", "--file", file.to_string_lossy().as_ref()],
    );
    assert_eq!(code, 0, "{err}");
    let last = {
        let state = link.borrow();
        state
            .seen
            .iter()
            .rev()
            .find_map(|r| match r {
                turtle_tty_ipc::Request::Send { text, .. } => Some(text.clone()),
                _ => None,
            })
            .expect("file send")
    };
    assert_eq!(last.as_deref(), Some("from file"));
    let _ = std::fs::remove_dir_all(dir);

    // --text and --file together -> usage error.
    let (code, _, _) = run_cli(&link, &["send", "s1", "--text", "a", "--file", "b"]);
    assert_eq!(code, 1);

    // Nothing to send -> usage error.
    let (code, _, _) = run_cli(&link, &["send", "s1"]);
    assert_eq!(code, 1);

    // Bad key stroke -> usage error (validated locally, before sending).
    let (code, _, err) = run_cli(&link, &["send", "s1", "--keys", "not_a_key"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("unknown key"), "{err}");
}

#[test]
fn wait_matches_and_times_out_with_capture() {
    let link = fake_link();
    let (code, out, err) = run_cli(&link, &["wait", "s1", "hello"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("hello world"), "{out:?}");

    // Timeout: exit 4, the last capture is printed.
    let (code, out, err) = run_cli(&link, &["wait", "s1", "never-appears", "--timeout", "1"]);
    assert_eq!(code, 4, "{err}");
    assert!(
        out.contains("hello world"),
        "capture printed on timeout: {out:?}"
    );
    assert!(
        err.contains("did not appear") || err.contains("timeout"),
        "{err}"
    );

    // --json on success prints the envelope.
    let (code, out, _) = run_cli(&link, &["wait", "s1", "hello", "--json"]);
    assert_eq!(code, 0);
    let value: serde_json::Value = serde_json::from_str(out.trim()).expect("json");
    assert_eq!(value["ok"], true);

    // absent + already-present pattern -> timeout.
    let (code, _, _) = run_cli(
        &link,
        &["wait", "s1", "hello", "--absent", "--timeout", "1"],
    );
    assert_eq!(code, 4);
}

#[test]
fn wait_until_the_screen_changes() {
    let link = fake_link();
    link.borrow_mut().ready_after_polls = 3;
    let (code, out, err) = run_cli(&link, &["wait", "s1", "READY", "--timeout", "5"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("READY"), "{out:?}");
}

#[test]
fn resize_close_quit_forward_the_ids() {
    let link = fake_link();
    let (code, _, err) = run_cli(&link, &["resize", "s1", "--cols", "132", "--rows", "43"]);
    assert_eq!(code, 0, "{err}");
    let resized = link
        .borrow()
        .seen
        .iter()
        .find_map(|r| match r {
            turtle_tty_ipc::Request::Resize {
                session,
                cols,
                rows,
            } => Some((session.clone(), *cols, *rows)),
            _ => None,
        })
        .expect("resize request");
    assert_eq!(resized, ("s1".to_string(), 132, 43));

    // resize resolves titles, too.
    let (code, _, _) = run_cli(
        &link,
        &["resize", "local: dev", "--cols", "10", "--rows", "5"],
    );
    assert_eq!(code, 0);

    // Missing --rows -> usage.
    let (code, _, _) = run_cli(&link, &["resize", "s1", "--cols", "10"]);
    assert_eq!(code, 1);

    let (code, _, err) = run_cli(&link, &["close", "s1"]);
    assert_eq!(code, 0, "{err}");
    assert!(matches!(
        link.borrow().seen.last(),
        Some(turtle_tty_ipc::Request::Close { session }) if session == "s1"
    ));

    let (code, _, err) = run_cli(&link, &["quit"]);
    assert_eq!(code, 0, "{err}");
    assert!(matches!(
        link.borrow().seen.last(),
        Some(turtle_tty_ipc::Request::Quit)
    ));
}

#[test]
fn not_running_is_exit_3_with_the_hint() {
    let link = common::fake_link_not_running();
    for args in [
        vec!["ping"],
        vec!["sessions"],
        vec!["capture", "s1"],
        vec!["wait", "s1", "x", "--timeout", "1"],
        vec!["close", "s1"],
    ] {
        let (code, _, err) = run_cli(&link, &args);
        assert_eq!(code, 3, "args {args:?}: {err}");
        assert!(err.contains("not running"), "{err}");
        assert!(err.contains("turtle-tty open <profile>"), "{err}");
    }
}

#[test]
fn unknown_command_is_usage() {
    let link = fake_link();
    let (code, _, err) = run_cli(&link, &["frobnicate"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("unknown command"), "{err}");
}

#[test]
fn help_prints_usage_and_topics() {
    let link = fake_link();
    let (code, out, _) = run_cli(&link, &["help"]);
    assert_eq!(code, 0);
    assert!(out.contains("capture <session>"), "{out}");
    assert!(out.contains("Exit codes"), "{out}");

    let (code, out, _) = run_cli(&link, &["help", "send"]);
    assert_eq!(code, 0);
    assert!(out.contains("--keys"), "{out}");

    // Key notation help is public and mentions the named keys.
    let help = turtle_tty_cli::key_notation_help();
    assert!(help.contains("pagedown"));
    assert!(help.contains("ctrl+c"));
}

#[test]
fn empty_invocation_prints_help_ok() {
    let link = fake_link();
    let (code, out, _) = run_cli(&link, &[]);
    assert_eq!(code, 0);
    assert!(out.contains("turtle-tty —"), "{out}");
}
