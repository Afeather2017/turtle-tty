//! Headless sessions. Windows OpenSSH tests are opt-in and use an isolated
//! configuration and host key store. No test credentials are stored here.

mod common;

use common::ENV_LOCK;

/// Creates an isolated config dir with one ssh profile pointing at the
/// local server.
fn setup(tag: &str) -> (std::sync::MutexGuard<'static, ()>, std::path::PathBuf) {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = common::temp_config_dir(tag);
    std::env::set_var("PUTTY_RS_CONFIG_DIR", &dir);
    std::fs::write(
        dir.join("config.toml"),
        "[profiles.localssh]\nhost = \"localhost\"\nuser = \"Administrator\"\nauth = \"password\"\n",
    )
    .expect("write config");
    (lock, dir)
}

fn teardown(lock: std::sync::MutexGuard<'static, ()>, dir: &std::path::Path) {
    std::env::remove_var("PUTTY_RS_CONFIG_DIR");
    let _ = std::fs::remove_dir_all(dir);
    drop(lock);
}

struct TestPassword(Option<std::ffi::OsString>);

impl TestPassword {
    fn set(value: Option<std::ffi::OsString>) -> Self {
        let old = Self(std::env::var_os("PUTTY_RS_PASSWORD"));
        match value {
            Some(password) => std::env::set_var("PUTTY_RS_PASSWORD", password),
            None => std::env::remove_var("PUTTY_RS_PASSWORD"),
        }
        old
    }
}

impl Drop for TestPassword {
    fn drop(&mut self) {
        match self.0.take() {
            Some(password) => std::env::set_var("PUTTY_RS_PASSWORD", password),
            None => std::env::remove_var("PUTTY_RS_PASSWORD"),
        }
    }
}

fn os_args(args: &[&str]) -> Vec<std::ffi::OsString> {
    args.iter().map(std::ffi::OsString::from).collect()
}

#[test]
#[ignore = "requires Windows OpenSSH on localhost and PUTTY_RS_TEST_PASSWORD"]
fn run_headless_ssh_whoami() {
    let (lock, dir) = setup("runssh");
    let _password = TestPassword::set(
        std::env::var_os("PUTTY_RS_TEST_PASSWORD")
            .expect("set PUTTY_RS_TEST_PASSWORD")
            .into(),
    );

    let args = os_args(&[
        "run",
        "localssh",
        "--command",
        "whoami",
        "--wait",
        "administrator",
        "--timeout",
        "30",
    ]);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = putty_cli::run(&args, &mut out, &mut err);
    let out = String::from_utf8_lossy(&out).into_owned();
    let err_text = String::from_utf8_lossy(&err).into_owned();
    assert_eq!(code, 0, "stderr: {err_text}\nstdout: {out}");
    assert!(
        out.to_lowercase().contains("administrator"),
        "whoami output: {out}"
    );

    let keys =
        std::fs::read_to_string(dir.join("known_hosts")).expect("persist the first server key");
    assert!(keys.starts_with("localhost "), "wrong host");
    // Reuse the key for a strictly verified, noninteractive exec request.
    std::fs::OpenOptions::new()
        .append(true)
        .open(dir.join("config.toml"))
        .and_then(|mut f| {
            std::io::Write::write_all(
                &mut f,
                b"host_key_policy = \"strict\"\nremote_command = \"whoami\"\n",
            )
        })
        .unwrap();
    let args = os_args(&[
        "run",
        "localssh",
        "--wait",
        "administrator",
        "--timeout",
        "8",
    ]);
    let (mut output, mut errors) = (Vec::new(), Vec::new());
    assert_eq!(
        putty_cli::run(&args, &mut output, &mut errors),
        0,
        "{}",
        String::from_utf8_lossy(&errors)
    );
    assert!(String::from_utf8_lossy(&output)
        .to_lowercase()
        .contains("administrator"));
    assert_eq!(
        std::fs::read_to_string(dir.join("known_hosts")).unwrap(),
        keys
    );
    drop(_password);
    teardown(lock, &dir);
}

#[test]
#[ignore = "requires Windows OpenSSH on localhost and PUTTY_RS_TEST_PASSWORD"]
fn run_headless_ssh_json_compact_and_cells() {
    let (lock, dir) = setup("runsshjson");
    let _password = TestPassword::set(
        std::env::var_os("PUTTY_RS_TEST_PASSWORD")
            .expect("set PUTTY_RS_TEST_PASSWORD")
            .into(),
    );

    // --json: a compact document with the text capture (no cell grid).
    let args = os_args(&[
        "run",
        "localssh",
        "--command",
        "echo PUTTY_RUN_MARKER_42",
        "--wait",
        "PUTTY_RUN_MARKER_42",
        "--timeout",
        "30",
        "--json",
    ]);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = putty_cli::run(&args, &mut out, &mut err);
    let out_text = String::from_utf8_lossy(&out).into_owned();
    let err_text = String::from_utf8_lossy(&err).into_owned();
    assert_eq!(code, 0, "stderr: {err_text}\nstdout: {out_text}");
    let value: serde_json::Value = serde_json::from_str(out_text.trim()).expect("json capture");
    assert_eq!(value["cols"].as_u64(), Some(120));
    assert!(value["cursor"].is_object());
    assert_eq!(value["session"], "localssh");
    assert!(
        value["text"]
            .as_str()
            .expect("text")
            .contains("PUTTY_RUN_MARKER_42"),
        "text carries the marker"
    );
    assert!(
        value.get("cells").is_none(),
        "--json must not print the cell grid"
    );

    // --cells: the full per-cell grid instead.
    let args = os_args(&[
        "run",
        "localssh",
        "--command",
        "ver",
        "--wait",
        "Windows",
        "--timeout",
        "30",
        "--cells",
    ]);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = putty_cli::run(&args, &mut out, &mut err);
    let out_text = String::from_utf8_lossy(&out).into_owned();
    let err_text = String::from_utf8_lossy(&err).into_owned();
    assert_eq!(
        code,
        0,
        "stderr: {err_text}\nstdout: {}",
        &out_text[..out_text.len().min(400)]
    );
    let value: serde_json::Value = serde_json::from_str(out_text.trim()).expect("json cells");
    let cells = value["cells"].as_array().expect("cells array");
    assert!(!cells.is_empty(), "cell rows present");
    let text: String = cells
        .iter()
        .map(|row| {
            row.as_array()
                .expect("row")
                .iter()
                .map(|cell| cell["ch"].as_str().unwrap_or(" "))
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("Microsoft"), "cells readable: {text:?}");

    drop(_password);
    teardown(lock, &dir);
}

/// `--send` presses Enter automatically: `run --send "echo X" --wait X`
/// must come back with the OUTPUT (the capture shows the echo AND the
/// output line — two occurrences of X).
#[test]
#[ignore = "requires Windows OpenSSH on localhost and PUTTY_RS_TEST_PASSWORD"]
fn run_send_presses_enter_and_waits_for_output() {
    let (lock, dir) = setup("runsshsend");
    let _password = TestPassword::set(
        std::env::var_os("PUTTY_RS_TEST_PASSWORD")
            .expect("set PUTTY_RS_TEST_PASSWORD")
            .into(),
    );

    let args = os_args(&[
        "run",
        "localssh",
        "--send",
        "echo SEND_ENTER_MARK_7",
        "--wait",
        "SEND_ENTER_MARK_7",
        "--timeout",
        "30",
    ]);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = putty_cli::run(&args, &mut out, &mut err);
    let out_text = String::from_utf8_lossy(&out).into_owned();
    let err_text = String::from_utf8_lossy(&err).into_owned();
    assert_eq!(code, 0, "stderr: {err_text}\nstdout: {out_text}");
    assert!(
        out_text.matches("SEND_ENTER_MARK_7").count() >= 2,
        "the echo AND the output line are both in the capture: {out_text:?}"
    );

    drop(_password);
    teardown(lock, &dir);
}

/// `--wait` must NOT match the echoed input: the pattern only appears in
/// the typed line ("echo done" contains "echo"), never in the output
/// ("done") — so the old behaviour would exit 0 instantly and the fixed
/// behaviour times out with exit 4.
#[test]
#[ignore = "requires Windows OpenSSH on localhost and PUTTY_RS_TEST_PASSWORD"]
fn run_wait_ignores_the_echoed_input() {
    let (lock, dir) = setup("runsshecho");
    let _password = TestPassword::set(
        std::env::var_os("PUTTY_RS_TEST_PASSWORD")
            .expect("set PUTTY_RS_TEST_PASSWORD")
            .into(),
    );

    let args = os_args(&[
        "run",
        "localssh",
        "--send",
        "echo done",
        "--wait",
        "echo",
        "--timeout",
        "2",
    ]);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = putty_cli::run(&args, &mut out, &mut err);
    let out_text = String::from_utf8_lossy(&out).into_owned();
    let err_text = String::from_utf8_lossy(&err).into_owned();
    assert_eq!(
        code, 4,
        "the echo must not satisfy --wait: out {out_text:?} err {err_text}"
    );
    assert!(
        out_text.contains("done"),
        "the last capture is printed on timeout"
    );

    drop(_password);
    teardown(lock, &dir);
}

#[test]
#[ignore = "requires Windows OpenSSH on localhost and PUTTY_RS_TEST_PASSWORD"]
fn run_reports_missing_password_prompt_fast() {
    let (lock, dir) = setup("runsshnopw");
    let _password = TestPassword::set(None);
    // No --password-file, no PUTTY_RS_PASSWORD: the first password prompt
    // must fail fast with a clear message.
    let args = os_args(&["run", "localssh", "--timeout", "20"]);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = putty_cli::run(&args, &mut out, &mut err);
    let err_text = String::from_utf8_lossy(&err).into_owned();
    assert_eq!(code, 5, "exit 5 expected, got {code}: {err_text}");
    assert!(
        err_text.contains("password") && err_text.contains("--password-file"),
        "clear message: {err_text}"
    );
    drop(_password);
    teardown(lock, &dir);
}

#[test]
fn run_local_and_command_profiles_round_trip() {
    let (lock, dir) = setup("runlocal");
    std::fs::write(
        dir.join("config.toml"),
        r#"
[profiles.shelly]
kind = "local"
shell = "cmd.exe /d /q"
[profiles.direct]
kind = "command"
command = "cmd.exe /d /c echo %COLUMNS%-%LINES%-%PUTTY_TEST%"
[profiles.direct.env]
PUTTY_TEST = "done"
"#,
    )
    .expect("write");
    for (args, expected) in [
        (
            vec![
                "run",
                "shelly",
                "--command",
                "echo smoke-你好",
                "--wait",
                "smoke-你好",
                "--timeout",
                "6",
            ],
            "smoke-你好",
        ),
        (
            vec![
                "run",
                "direct",
                "--cols",
                "90",
                "--rows",
                "24",
                "--wait",
                "90-24-done",
                "--timeout",
                "6",
            ],
            "90-24-done",
        ),
    ] {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = putty_cli::run(&os_args(&args), &mut out, &mut err);
        let text = String::from_utf8_lossy(&out);
        assert_eq!(code, 0, "{}\n{text}", String::from_utf8_lossy(&err));
        assert!(text.lines().any(|line| line.trim() == expected), "{text}");
    }
    teardown(lock, &dir);
}

#[test]
fn run_unknown_profile_is_exit_2() {
    let (lock, dir) = setup("runghost");
    let args = os_args(&["run", "no-such-profile"]);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = putty_cli::run(&args, &mut out, &mut err);
    assert_eq!(code, 2);
    teardown(lock, &dir);
}
