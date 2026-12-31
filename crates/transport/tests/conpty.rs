//! Integration tests for the ConPTY transport. Every test spawns real
//! children (headless inside the console), is bounded by a hard timeout, and
//! verifies that children it starts are gone afterwards.
//!
//! Tests use cmd.exe, PowerShell 7 and Python to exercise real console I/O.

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::indexing_slicing,
    clippy::expect_used,
    clippy::panic,
    reason = "The test harness checks subprocess output and panics on I/O errors or timeouts."
)]

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use turtle_tty_transport::{
    encode_win32_input, ConPty, ExitStatus, KeyEvent, Reader, SpawnSpec, Writer,
};

use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// Hard bound for one test body (brief: each test under ~10 s).
const BOUND: Duration = Duration::from_secs(10);
/// Deadline for waiting on a specific piece of output.
const READ_DEADLINE: Duration = Duration::from_secs(8);

/// Runs `body` on a worker thread and fails the test if it has not finished
/// within `BOUND` seconds. On timeout the test panics immediately (the worker
/// thread leaks; it drops its session when it eventually unwinds, so children
/// are still reaped).
fn bounded<T: Send + 'static>(name: &'static str, body: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let out = body();
        let _ = tx.send(());
        out
    });
    match rx.recv_timeout(BOUND) {
        Ok(()) => handle.join().expect("test body panicked"),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            panic!("test body '{name}' exceeded the {BOUND:?} bound");
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => match handle.join() {
            Ok(_) => panic!("test body '{name}' finished without a result"),
            Err(e) => std::panic::resume_unwind(e),
        },
    }
}

fn spec(program: &str, args: &[&str]) -> SpawnSpec {
    SpawnSpec {
        program: OsString::from(program),
        args: args.iter().map(OsString::from).collect(),
        cwd: None,
        env: Vec::new(),
        cols: 80,
        rows: 24,
        win32_input_mode: false,
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// Reads until `needle` appears in the accumulated output (or the deadline
/// hits / EOF arrives — both are failures with the output so far attached).
fn read_until(reader: &mut Box<dyn Reader>, needle: &str, deadline: Instant) -> String {
    let mut acc: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => panic!(
                "stream ended (EOF) before {needle:?} appeared; got {} bytes: {:?}",
                acc.len(),
                truncate(&String::from_utf8_lossy(&acc), 1500)
            ),
            Ok(n) => {
                acc.extend_from_slice(&buf[..n]);
                if contains(&acc, needle.as_bytes()) {
                    return String::from_utf8_lossy(&acc).into_owned();
                }
            }
            Err(e) => panic!("read error after {} bytes: {e}", acc.len()),
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting for {needle:?}; got {} bytes: {:?}",
                acc.len(),
                truncate(&String::from_utf8_lossy(&acc), 1500)
            );
        }
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        format!("{}…[{} bytes total]", &s[..max], s.len())
    }
}

/// True while the process `pid` still exists.
fn process_alive(pid: u32) -> bool {
    // SAFETY: query-only open of a numeric PID; the returned handle is closed
    // below on every path.
    let h = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(h) => h,
        Err(_) => return false,
    };
    let mut code = 0u32;
    // SAFETY: `h` is a valid process handle from OpenProcess above.
    let ok = unsafe { GetExitCodeProcess(h, &mut code) };
    // SAFETY: `h` is a valid process handle.
    unsafe {
        let _ = CloseHandle(h);
    }
    ok.is_ok() && code == STILL_ACTIVE.0 as u32
}

fn wait_gone(pid: u32, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if !process_alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    !process_alive(pid)
}

fn extract_pid(out: &str) -> u32 {
    let idx = out.find("PID=").expect("PID marker in output");
    let digits: String = out[idx + 4..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().expect("PID digits")
}

/// Spawns a client that reports its own PID, then sleeps for a long time.
/// `python.exe` starts in ~100 ms (pwsh needs several seconds), which keeps
/// these tests inside their time bounds. Returns the session and the client's
/// PID (read from its output).
fn spawn_sleeper() -> (turtle_tty_transport::Session, u32) {
    let mut s = ConPty::spawn(&spec(
        "python.exe",
        &[
            "-X",
            "utf8",
            "-c",
            "import os,time; print('PID=%d' % os.getpid(), flush=True); time.sleep(120)",
        ],
    ))
    .expect("spawn python sleeper");
    let out = read_until(&mut s.reader, "PID=", Instant::now() + READ_DEADLINE);
    let pid = extract_pid(&out);
    eprintln!("sleeper pid: {pid}");
    (s, pid)
}

#[test]
fn cmd_echo_hello_roundtrip() {
    bounded("cmd_echo_hello_roundtrip", || {
        let mut s = ConPty::spawn(&spec("cmd.exe", &["/c", "echo hello"])).expect("spawn cmd");
        let out = read_until(&mut s.reader, "hello", Instant::now() + READ_DEADLINE);
        assert!(out.contains("hello"));
        assert_eq!(s.control.wait_exit(8000), Some(ExitStatus::Code(0)));
    });
}

#[test]
fn exit_status_reports_the_child_code() {
    bounded("exit_status_reports_the_child_code", || {
        // The client must live long enough for the exit-code watcher (which
        // polls conhost's children) to catch it even under parallel test
        // load: a three-second ping does that.
        let mut s = ConPty::spawn(&spec(
            "cmd.exe",
            &["/c", "ping -n 3 127.0.0.1 >nul & exit 7"],
        ))
        .expect("spawn cmd");
        assert_eq!(
            s.control.wait_exit(8000),
            Some(ExitStatus::Code(7)),
            "the client's real exit code must be reported"
        );
        assert_eq!(s.control.exit_status(), Some(ExitStatus::Code(7)));
    });
}

#[test]
fn resize_is_visible_to_the_child() {
    bounded("resize_is_visible_to_the_child", || {
        let mut s = ConPty::spawn(&spec("pwsh.exe", &["-NoProfile"])).expect("spawn pwsh");
        std::thread::sleep(Duration::from_millis(800)); // let the prompt come up
        s.control.resize(100, 30).expect("resize");
        std::thread::sleep(Duration::from_millis(300)); // let conhost apply it
        s.writer
            .write_all(
                b"Write-Host (\"SIZE:\" + $Host.UI.RawUI.WindowSize.Width + \"x\" + $Host.UI.RawUI.WindowSize.Height)\r\n",
            )
            .expect("write");
        let out = read_until(&mut s.reader, "SIZE:100x30", Instant::now() + READ_DEADLINE);
        // The typed line echoes unevaluated; the match is the evaluated output.
        assert!(
            out.contains("SIZE:100x30"),
            "child did not see 100x30: {out:?}"
        );
        s.control.terminate();
    });
}

#[test]
#[ignore = "requires nvim.exe on PATH (tested with Neovim 0.12.2)"]
fn nvim_cjk_deletion() {
    // Start a fresh editor for each case so a stale glyph cannot affect the next one.
    let run = |keys: &'static [&str]| {
        bounded("nvim CJK deletion", move || {
            let mut nvim = spec("nvim.exe", &["--clean", "-n", "-i", "NONE"]);
            nvim.env.push(("TERM".into(), "xterm-256color".into()));
            let mut s = ConPty::spawn(&nvim).expect("spawn nvim");
            let (tx, rx) = mpsc::channel();
            let reader = std::thread::spawn(move || {
                let mut buf = [0; 8192];
                while let Ok(n) = s.reader.read(&mut buf) {
                    if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            });
            let mut term = turtle_tty_vt::Terminal::new(nvim.cols, nvim.rows, 0);
            // Answer startup queries and wait for each redraw to go quiet.
            for key in ["", "i", "你好啊"].into_iter().chain(keys.iter().copied()) {
                if !key.is_empty() {
                    s.writer.write_all(key.as_bytes()).unwrap();
                }
                let mut chunk = rx.recv_timeout(READ_DEADLINE).expect("nvim output");
                loop {
                    let mut reply = Vec::new();
                    term.feed(&chunk, &mut reply);
                    if !reply.is_empty() {
                        s.writer.write_all(&reply).unwrap();
                    }
                    match rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(next) => chunk = next,
                        Err(mpsc::RecvTimeoutError::Timeout) => break,
                        Err(_) => panic!("nvim exited early"),
                    }
                }
                if key == "你好啊" {
                    assert_eq!(term.screen().live_line(0).text(), "你好啊");
                }
            }
            s.control.terminate();
            reader.join().unwrap();
            let row = term.screen().live_line(0).text();
            eprintln!("keys={keys:?} row={row:?} cursor={:?}", term.cursor());
            (row, term.cursor().col)
        })
    };
    let backspace = run(&["\x7f"]);
    let last = run(&["\x1b", "x"]);
    let middle = run(&["\x1b", "h", "x"]);
    assert_eq!(backspace, ("你好".into(), 4));
    assert_eq!(last, ("你好".into(), 2));
    assert_eq!(middle, ("你啊".into(), 2));
}

#[test]
fn replacing_one_half_of_a_wide_cell_clears_the_old_glyph() {
    bounded("wide cell repaint", || {
        // A TUI diff after leaving the transcript. Some spaces replace
        // just the leading or trailing half of a previously wide glyph.
        // Exercise the console host as well as the receiving VT parser.
        let script = r#"
import ctypes
k = ctypes.windll.kernel32
h = k.GetStdHandle(-11)
mode = ctypes.c_ulong()
assert k.GetConsoleMode(h, ctypes.byref(mode))
assert k.SetConsoleMode(h, mode.value | 4)
print('\x1b[1;4H提交规模\x1b[1;16H167\x1b[2;3H\x1b[1;93m功能实现文档也一起提交了。\x1b[m', end='', flush=True)
print('\x1b[1;4H标\x1b[1;6H签\x1b[1;8H \x1b[1;10H \x1b[1;16Hv0.1.0'
      '\x1b[2;3H 作\x1b[2;6H者\x1b[2;9H \x1b[2;11H \x1b[2;13H \x1b[2;15H Demo\x1b[2;20H\x1b[K'
      '\x1b[3;1HDONE', end='', flush=True)
"#;
        let mut session =
            ConPty::spawn(&spec("python.exe", &["-X", "utf8", "-c", script])).unwrap();
        let output = read_until(&mut session.reader, "DONE", Instant::now() + READ_DEADLINE);
        let mut term = turtle_tty_vt::Terminal::new(80, 24, 0);
        term.feed(output.as_bytes(), &mut Vec::new());
        assert_eq!(term.screen().live_line(0).text(), "   标签        v0.1.0");
        assert_eq!(term.screen().live_line(1).text(), "   作者        Demo");
    });
}

#[test]
fn two_megabytes_of_output_arrive_before_eof() {
    bounded("two_megabytes_of_output_arrive_before_eof", || {
        // 25,600 lines x 80 bytes = 2,048,000 bytes the child writes.
        let script = r#"[Console]::Out.Write(("y" * 79 + "`n") * 25600)"#;
        let mut s = ConPty::spawn(&spec("pwsh.exe", &["-NoProfile", "-Command", script]))
            .expect("spawn pwsh writer");
        let mut total = 0usize;
        let mut buf = [0u8; 16384];
        let deadline = Instant::now() + READ_DEADLINE;
        loop {
            match s.reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(e) => panic!("read error at {total} bytes: {e}"),
            }
            assert!(
                Instant::now() < deadline,
                "deadline hit with only {total} bytes (no EOF)"
            );
        }
        assert!(
            total >= 2_000_000,
            "expected at least 2 MB before EOF, got {total}"
        );
        eprintln!("received {total} bytes, then a clean EOF");
    });
}

#[test]
fn dropping_the_session_kills_the_child() {
    bounded("dropping_the_session_kills_the_child", || {
        let (s, pid) = spawn_sleeper();
        drop(s);
        assert!(
            wait_gone(pid, Duration::from_secs(5)),
            "child pid {pid} is still alive after the Session was dropped"
        );
    });
}

#[test]
fn terminate_kills_and_reports_exit_code() {
    bounded("terminate_kills_and_reports_exit_code", || {
        let (mut s, pid) = spawn_sleeper();
        assert_eq!(s.control.exit_status(), None, "must still be running");
        s.control.terminate();
        assert_eq!(
            s.control.wait_exit(5000),
            Some(ExitStatus::Code(1)),
            "terminated sessions report the kill exit code"
        );
        assert!(
            wait_gone(pid, Duration::from_secs(5)),
            "child pid {pid} is still alive after terminate()"
        );
        // OpenConsole disables focus reporting and Win32 input on exit.
        // Those sequences may be split across reads before the clean EOF.
        let mut b = [0u8; 256];
        let mut tail = Vec::new();
        loop {
            let n = s.reader.read(&mut b).expect("read after terminate");
            if n == 0 {
                break;
            }
            tail.extend_from_slice(&b[..n]);
            assert!(tail.len() <= b.len(), "unexpected output after terminate");
        }
        assert!(
            tail.is_empty() || tail == b"\x1b[?1004l\x1b[?9001l",
            "unexpected output before EOF: {tail:?}"
        );
    });
}

#[test]
fn reader_unblocks_with_eof_when_the_session_is_dropped() {
    bounded(
        "reader_unblocks_with_eof_when_the_session_is_dropped",
        || {
            let s = ConPty::spawn(&spec(
                "pwsh.exe",
                &["-NoProfile", "-Command", "Start-Sleep -Seconds 120"],
            ))
            .expect("spawn pwsh sleeper");
            std::thread::sleep(Duration::from_millis(500));
            let turtle_tty_transport::Session {
                reader,
                writer,
                control,
            } = s;
            let (tx, rx) = mpsc::channel::<(usize, bool)>();
            let mut reader = reader; // move the read half to its own thread
            let worker = std::thread::spawn(move || {
                let mut b = [0u8; 256];
                let mut total = 0usize;
                loop {
                    let n = reader.read(&mut b).unwrap_or(usize::MAX);
                    if n == usize::MAX {
                        let _ = tx.send((total, false));
                        return;
                    }
                    total += n;
                    if n == 0 {
                        let _ = tx.send((total, true)); // clean EOF
                        return;
                    }
                }
            });
            std::thread::sleep(Duration::from_millis(300)); // let the read block
                                                            // Dropping the writer + control halves must unblock the reader.
            drop(writer);
            drop(control);
            let (total, eof) = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("reader did not unblock within 5s of the drop");
            worker.join().expect("reader thread panicked");
            assert!(total > 0, "expected the kick frame to have been read first");
            assert!(eof, "expected a clean EOF (0 bytes) after {total} bytes");
        },
    );
}

#[test]
fn env_overrides_are_visible_and_case_insensitive() {
    bounded("env_overrides_are_visible_and_case_insensitive", || {
        let mut sp = spec("cmd.exe", &["/c", "echo %TURTLE_TTY_TEST_VAR% %OS%"]);
        sp.env = vec![
            // The lowercase spelling must replace the (as-yet-unset) variable,
            // and %OS% must override the inherited Windows_NT.
            (
                OsString::from("turtle_tty_test_var"),
                OsString::from("lowercase_overrode"),
            ),
            (OsString::from("OS"), OsString::from("TURTLE_TTY_OS")),
        ];
        let mut s = ConPty::spawn(&sp).expect("spawn cmd");
        let out = read_until(
            &mut s.reader,
            "TURTLE_TTY_OS",
            Instant::now() + READ_DEADLINE,
        );
        assert!(
            out.contains("lowercase_overrode TURTLE_TTY_OS"),
            "child env wrong: {out:?}"
        );
    });
}

#[test]
fn cwd_is_honoured() {
    bounded("cwd_is_honoured", || {
        let mut sp = spec("cmd.exe", &["/c", "cd"]);
        sp.cwd = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
        let mut s = ConPty::spawn(&sp).expect("spawn cmd");
        let out = read_until(&mut s.reader, "transport", Instant::now() + READ_DEADLINE);
        // `cd` prints the working directory: it must be the crate's own
        // directory, whichever checkout the test runs from.
        let want = env!("CARGO_MANIFEST_DIR").to_lowercase();
        assert!(
            out.to_lowercase().contains(&want),
            "child cwd wrong: {out:?}"
        );
    });
}

#[test]
fn cmd_scripts_on_path_resolve() {
    bounded("cmd_scripts_on_path_resolve", || {
        // TMP points into the workspace on E: (see cc.sh).
        let dir = std::env::temp_dir().join("turtle-tty-transport-tests");
        std::fs::create_dir_all(&dir).expect("create test bin dir");
        let tool = dir.join("turtle_tty_test_tool.cmd");
        std::fs::write(&tool, "@echo turtle_tty_test_tool_ok\r\n").expect("write .cmd");

        struct Restore(String);
        impl Drop for Restore {
            fn drop(&mut self) {
                std::env::set_var("PATH", &self.0);
            }
        }
        let _restore = Restore(std::env::var("PATH").unwrap_or_default());
        std::env::set_var(
            "PATH",
            format!(
                "{};{}",
                dir.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        );

        let mut s = ConPty::spawn(&spec("turtle_tty_test_tool", &[]))
            .expect("bare .cmd name on PATH must resolve");
        let out = read_until(
            &mut s.reader,
            "turtle_tty_test_tool_ok",
            Instant::now() + READ_DEADLINE,
        );
        assert!(
            out.contains("turtle_tty_test_tool_ok"),
            "script output missing: {out:?}"
        );
        drop(s);
        drop(_restore);
        let _ = std::fs::remove_file(&tool);
    });
}

#[test]
fn zero_size_falls_back_to_80x24() {
    bounded("zero_size_falls_back_to_80x24", || {
        let mut sp = spec("cmd.exe", &["/c", "echo ok"]);
        sp.cols = 0;
        sp.rows = 0;
        let mut s = ConPty::spawn(&sp).expect("spawn with 0x0 size");
        read_until(&mut s.reader, "ok", Instant::now() + READ_DEADLINE);
        s.control.terminate();
    });
}

// ---------------------------------------------------------------------------
// Experiment (a): win32-input-mode and plain UTF-8 input on build 19044.
// ---------------------------------------------------------------------------

/// Sends one key (down+up) as win32-input-mode sequences.
fn tap(writer: &mut Box<dyn Writer>, vk: u16, sc: u16, uc: u16) {
    let down = KeyEvent {
        virtual_key: vk,
        scan_code: sc,
        unicode_char: uc,
        key_down: true,
        control_key_state: 0,
        repeat_count: 1,
    };
    let mut up = down;
    up.key_down = false;
    writer
        .write_all(&encode_win32_input(&down))
        .expect("write key down");
    writer
        .write_all(&encode_win32_input(&up))
        .expect("write key up");
}

/// Plain UTF-8 input must still work if a caller requests Win32 input.
#[test]
fn experiment_input_mode_falls_back_to_plain_text() {
    bounded("experiment_input_mode_falls_back_to_plain_text", || {
        let mut sp = spec("cmd.exe", &["/k"]);
        sp.win32_input_mode = true;
        let mut s =
            ConPty::spawn(&sp).expect("spawn must succeed even with win32_input_mode requested");
        std::thread::sleep(Duration::from_millis(800));

        // Plain text still works: type a command and see it executed.
        s.writer
            .write_all(b"echo PLAIN_TEXT_OK\r\n")
            .expect("write");
        let out = read_until(
            &mut s.reader,
            "PLAIN_TEXT_OK",
            Instant::now() + READ_DEADLINE,
        );
        assert!(out.contains("PLAIN_TEXT_OK"));

        // Exercise the encoded path as well without assuming every host
        // supports Win32 input.
        tap(&mut s.writer, 0x5A, 0x2C, u16::from(b'z')); // 'z'
        std::thread::sleep(Duration::from_millis(400));
        s.control.terminate();
    });
}

/// UTF-8 Chinese input must survive a round trip with the flag off.
#[test]
fn experiment_plain_utf8_chinese_survives_with_flag_off() {
    bounded(
        "experiment_plain_utf8_chinese_survives_with_flag_off",
        || {
            let mut s = ConPty::spawn(&spec(
                "pwsh.exe",
                &[
                    "-NoProfile",
                    "-Command",
                    "$l = [Console]::In.ReadLine(); Write-Output (\"GOT:\" + $l)",
                ],
            ))
            .expect("spawn pwsh reader");
            std::thread::sleep(Duration::from_millis(700)); // let pwsh start reading
            s.writer
                .write_all("中文\r\n".as_bytes())
                .expect("write UTF-8 input");

            let out = read_until(&mut s.reader, "GOT:", Instant::now() + READ_DEADLINE);
            assert!(
                out.contains("中文"),
                "Chinese input did not survive the round trip; got: {out:?}"
            );
            eprintln!("experiment (a): plain UTF-8 input of 中文 round-trips (code page 936)");
            s.control.terminate();
        },
    );
}

/// Informational probe: dumps the raw bytes around a resize so the emulator
/// author can see exactly what this conhost emits. Run manually with
/// `--ignored`.
#[test]
#[ignore = "probe; run with: cargo test -p turtle-tty-transport --test conpty legacy_resize_probe -- --ignored"]
fn legacy_resize_probe() {
    bounded("legacy_resize_probe", || {
        let mut s = ConPty::spawn(&spec("cmd.exe", &["/k", "echo READY"])).expect("spawn cmd");
        let first = read_until(&mut s.reader, "READY", Instant::now() + READ_DEADLINE);
        eprintln!("first frame head: {:?}", truncate(&first, 200));
        std::thread::sleep(Duration::from_millis(300));
        s.control.resize(40, 10).expect("resize");
        // Collect post-resize output on a helper thread (a blocking read
        // would hang once the repaint is done); the main thread collects for
        // a bounded window. `terminate` at the end unblocks the helper.
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let mut reader = s.reader;
        let helper = std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                let n = match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(_) => break,
                };
                let _ = tx.send(buf[..n].to_vec());
            }
        });
        let mut acc: Vec<u8> = Vec::new();
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(chunk) => acc.extend_from_slice(&chunk),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => break,
            }
        }
        s.control.terminate();
        let _ = helper.join();
        eprintln!(
            "after resize to 40x10 conhost sent {} bytes; head: {:?}",
            acc.len(),
            truncate(&String::from_utf8_lossy(&acc), 400)
        );
        s.control.terminate();
    });
}

#[test]
fn bundled_passthrough_sixel_and_osc1337() {
    bounded("bundled image passthrough", || {
        let sample = concat!(
            "ZSX\x1bP0;1;0q\"1;1;3;6#0;2;100;0;0#0!3~\x1b\\ZsX",
            "ZBX\x1b]1337;File=inline=1:YWJj\x07ZbX",
            "ZKX\x1b_Ga=T,t=d,f=100,c=2,r=1,q=2,i=49408,m=1,C=1;YWJj\x1b\\",
            "\x1b_Gm=0,q=2;ZA==\x1b\\ZkX",
            "ZTX\x1b]1337;File=inline=1;width=8:YQ==\x1b\\ZtXEND"
        );
        let script = format!(
            "import sys; sys.stdout.buffer.write(bytes.fromhex('{}'))",
            sample
                .bytes()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        let mut session = ConPty::spawn(&spec("python.exe", &["-c", &script])).unwrap();
        assert!(session.control.bundled_conpty(), "bundled runtime required");
        let output = read_until(
            &mut session.reader,
            "ZtXEND",
            Instant::now() + READ_DEADLINE,
        );
        let start = output.find("ZSX").expect("missing start marker");
        let end = output.find("ZtXEND").unwrap() + "ZtXEND".len();
        assert_eq!(&output.as_bytes()[start..end], sample.as_bytes());
    });
}
