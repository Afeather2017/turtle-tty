//! Headless SSH, local shell and command sessions. They share the same
//! emulator, reply handling, wait logic and capture format.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use putty_config::{Config, Profile, ProfileKind};
use putty_ipc::{
    capture_screen, normalize_send_text, parse_key_stroke, CaptureData, CaptureFormat,
    CaptureOptions, KeyStroke,
};
use putty_ssh::{connect, KnownHosts, PromptRequest, Prompter};
use putty_transport::{Control, Reader, Session, Writer};
use crate::spawn_local;
use putty_vt::Terminal;

use crate::args::Args;
use crate::{exit, CliError};

/// How long closing may take before we stop caring.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
/// Poll interval of the `--wait` loop.
const WAIT_POLL: Duration = Duration::from_millis(25);

/// Entry point.
pub fn run(args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match run_result(args, out, err) {
        Ok(code) => code,
        Err(e) => e.report(err),
    }
}

fn run_result(args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32, CliError> {
    let rest = args.positional_from(1);
    if rest.len() != 1 {
        return Err(CliError::usage("usage: putty-rs run <profile> [options] (see `putty-rs help run`)"));
    }
    let profile_name = &rest[0];

    let loaded =
        Config::load_from(&putty_config::config_file()).map_err(|e| CliError::error(format!("{e}")))?;
    let general = loaded.config.general.clone();
    let profile = loaded
        .config
        .profiles
        .get(profile_name)
        .ok_or_else(|| CliError::not_found(format!("no profile named {profile_name:?}")))?
        .clone();

    if profile.kind == ProfileKind::Ssh
        && profile.remote_command.as_deref().is_some_and(|cmd| !cmd.trim().is_empty())
        && args.has("command")
    {
        return Err(CliError::usage("this SSH profile already has remote_command set; use --send to provide stdin"));
    }
    let (cols, rows) = size_from_args(&general, args)?;
    let timeout_ms = match args.int_value("timeout") {
        Ok(Some(v)) if v >= 0 => (v as u64).saturating_mul(1000),
        Ok(Some(v)) => return Err(CliError::usage(format!("--timeout must be >= 0, got {v}"))),
        Ok(None) => 10_000,
        Err(m) => return Err(CliError::usage(m)),
    };
    let settle_ms = match args.int_value("settle") {
        Ok(Some(v)) if v >= 0 => v as u64,
        Ok(Some(v)) => return Err(CliError::usage(format!("--settle must be >= 0, got {v}"))),
        Ok(None) => 500,
        Err(m) => return Err(CliError::usage(m)),
    };
    let scrollback = match args.int_value("scrollback") {
        Ok(Some(v)) if v >= 0 => v as usize,
        Ok(Some(v)) => return Err(CliError::usage(format!("--scrollback must be >= 0, got {v}"))),
        Ok(None) => 0,
        Err(m) => return Err(CliError::usage(m)),
    };

    // What to send, in order: command, text, keys. `--command` and
    // `--send` press Enter automatically (`--no-enter` suppresses that,
    // e.g. to answer a password prompt in a separate step).
    let auto_enter = !args.has("no-enter");
    let mut input: Vec<u8> = Vec::new();
    // The literal characters the input types — used by `--wait` to skip
    // the echoed input line(s).
    let mut typed = String::new();
    if let Some(command) = args.value("command") {
        let line = normalize_send_text(command);
        typed.push_str(&line);
        input.extend_from_slice(line.as_bytes());
        if auto_enter {
            input.push(b'\r');
        }
    }
    if let Some(text) = args.value("send") {
        let line = normalize_send_text(text);
        typed.push_str(&line);
        input.extend_from_slice(line.as_bytes());
        if auto_enter {
            input.push(b'\r');
        }
    }
    if let Some(keys) = args.value("keys") {
        for notation in keys.split(',').map(str::trim).filter(|k| !k.is_empty()) {
            let stroke =
                parse_key_stroke(notation).map_err(|e| CliError::usage(format!("{e}")))?;
            match stroke_to_bytes(&stroke) {
                Some(bytes) => input.extend_from_slice(&bytes),
                None => {
                    return Err(CliError::usage(format!(
                        "key {notation:?} cannot be typed in headless mode (GUI-only key)"
                    )))
                }
            }
        }
    }
    if args.has("enter") {
        input.push(b'\r');
    }

    let re = match args.value("wait") {
        Some(pattern) => Some(
            regex::Regex::new(pattern)
                .map_err(|e| CliError::usage(format!("invalid regex {pattern:?}: {e}")))?,
        ),
        None => None,
    };

    // ---- open ----------------------------------------------------------
    let session = spawn_transport(&profile, profile_name, &loaded.config, cols, rows, args)?;
    let cells = args.has("cells");
    let capture_opts = CaptureOptions {
        scrollback,
        last_command: args.has("last-command"),
        format: if cells { CaptureFormat::Json } else { CaptureFormat::Text },
        trailing_blank_rows: false,
    };

    // ---- drive ---------------------------------------------------------
    // The cursor column at input time anchors the echo boundary: `--wait`
    // must not match the echoed input itself, only what follows it.
    let (send_col, cols_now) = {
        let terminal = session
            .terminal
            .lock()
            .map_err(|_| CliError::error("the terminal lock died"))?;
        (terminal.cursor().col as usize, terminal.screen().cols() as usize)
    };
    if !input.is_empty() {
        let encoding = profile.encoding.as_deref().and_then(putty_vt::Encoding::from_name).unwrap_or_default();
        send_bytes(&session, &encoding.encode_input(&input))?;
    }
    let mut matched = true;
    if let Some(re) = &re {
        matched = wait_for(&session, re, &typed, send_col, cols_now, timeout_ms)?;
    } else {
        std::thread::sleep(Duration::from_millis(settle_ms.max(1)));
    }

    // ---- capture + print -------------------------------------------------
    let exit_status = session.control.exit_status().map(|s| s.to_string());
    let data = {
        let terminal = session.terminal.lock().map_err(|_| CliError::error("the terminal lock died"))?;
        capture_screen(&terminal.screen(), &capture_opts)
    };
    let data = CaptureData { exit: exit_status, ..data };
    if cells {
        // The full cell grid (`--cells` beats `--json`).
        let json = serde_json::to_string_pretty(&data)
            .map_err(|e| CliError::error(format!("{e}")))?;
        let _ = writeln!(out, "{json}");
    } else if args.has("json") {
        // Compact document: the text capture, not a 120x36 grid of cells.
        let doc = serde_json::json!({
            "session": profile_name,
            "cols": data.cols,
            "rows": data.rows,
            "cursor": { "row": data.cursor.row, "col": data.cursor.col },
            "exit": data.exit,
            "text": data.text.clone().unwrap_or_default(),
        });
        let json = serde_json::to_string_pretty(&doc)
            .map_err(|e| CliError::error(format!("{e}")))?;
        let _ = writeln!(out, "{json}");
    } else {
        match data.text.clone() {
            Some(text) => {
                let _ = writeln!(out, "{text}");
            }
            None => {
                let _ = writeln!(err, "putty-rs: no capture text (internal error)");
            }
        }
    }

    drop(session);

    if !matched {
        return Err(CliError {
            code: exit::TIMEOUT,
            message: format!("--wait pattern did not match within {} ms", timeout_ms),
        });
    }
    Ok(exit::OK)
}

/// Initial grid size: `--cols/--rows`, else the general defaults.
fn size_from_args(general: &putty_config::General, args: &Args) -> Result<(u16, u16), CliError> {
    let cols = match args.int_value("cols") {
        Ok(Some(v)) if (1..=1000).contains(&v) => v as u16,
        Ok(Some(v)) => return Err(CliError::usage(format!("--cols must be 1..=1000, got {v}"))),
        Ok(None) => general.window_cols.clamp(20, 1000),
        Err(m) => return Err(CliError::usage(m)),
    };
    let rows = match args.int_value("rows") {
        Ok(Some(v)) if (1..=1000).contains(&v) => v as u16,
        Ok(Some(v)) => return Err(CliError::usage(format!("--rows must be 1..=1000, got {v}"))),
        Ok(None) => general.window_rows.clamp(5, 1000),
        Err(m) => return Err(CliError::usage(m)),
    };
    Ok((cols, rows))
}

/// A running headless session: the emulator the reader thread feeds plus
/// the transport handles.
struct HeadlessSession {
    terminal: Arc<Mutex<Terminal>>,
    writer: Arc<Mutex<Box<dyn Writer>>>,
    control: Box<dyn Control>,
    done: std::sync::mpsc::Receiver<()>,
}

/// Opens the configured transport and feeds its bytes into the emulator.
fn spawn_transport(
    profile: &Profile,
    profile_name: &str,
    config: &Config,
    cols: u16,
    rows: u16,
    args: &Args,
) -> Result<HeadlessSession, CliError> {
    let general = &config.general;
    match profile.kind {
        ProfileKind::Ssh => spawn_ssh(profile, profile_name, config, cols, rows, args),
        ProfileKind::Local | ProfileKind::Command => {
            let session = spawn_local(profile, general, cols, rows).map_err(CliError::error)?;
            wire_up(session, cols, rows, profile, general)
        }
    }
}

/// The non-interactive prompter of the CLI: answers password prompts from
/// `--password-file` / `$PUTTY_RS_PASSWORD`, refuses everything else fast,
/// and records whether a password was requested (to give a clear error).
struct CliPrompter {
    password: Option<String>,
    wanted_password: AtomicBool,
}

impl Prompter for CliPrompter {
    fn prompt(&self, request: PromptRequest) -> Option<String> {
        if std::env::var_os("PUTTY_RUN_DEBUG_PROMPTS").is_some() {
            eprintln!(
                "[prompt] title={:?} secret={} msg={:?}",
                request.title, request.secret, request.message
            );
        }
        if request.secret {
            if let Some(password) = &self.password {
                return Some(password.clone());
            }
            self.wanted_password.store(true, Ordering::SeqCst);
        }
        None
    }
}

fn spawn_ssh(
    profile: &Profile,
    profile_name: &str,
    config: &Config,
    cols: u16,
    rows: u16,
    args: &Args,
) -> Result<HeadlessSession, CliError> {
    let general = &config.general;
    let info = profile.ssh_target();
    if info.host.trim().is_empty() {
        return Err(CliError::error(format!(
            "profile {profile_name:?} has no host (putty-rs profile set {profile_name} host=…)"
        )));
    }

    let mut target = crate::ssh_target(profile, config, cols, rows).map_err(CliError::error)?;

    // The password: --password-file wins over the environment variable.
    let password = match args.value("password-file") {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .map_err(|e| CliError::error(format!("cannot read --password-file {path}: {e}")))?;
            Some(text.trim_end_matches(['\r', '\n']).to_string())
        }
        None => std::env::var("PUTTY_RS_PASSWORD").ok().filter(|p| !p.is_empty()),
    };

    // Remember the first key across runs. Do not modify the OpenSSH store
    // implicitly in non-interactive mode.
    let known_hosts_path = args.value("known-hosts").map(std::path::PathBuf::from)
        .or_else(|| general.ssh.known_hosts_file.clone())
        .unwrap_or_else(|| putty_config::config_dir().join("known_hosts"));
    let prompter = Arc::new(CliPrompter {
        password,
        wanted_password: AtomicBool::new(false),
    });
    let known_hosts = Arc::new(
        KnownHosts::load(&known_hosts_path)
            .map_err(|e| {
                CliError::error(format!("cannot load {}: {e}", known_hosts_path.display()))
            })?
            .with_policy(target.host_key_policy)
            .with_prompter(prompter.clone()),
    );

    let mut profile_hop = profile;
    let mut hop = &mut target;
    loop {
        hop.known_hosts_path = Some(known_hosts_path.clone());
        if profile_hop.host_key_policy.is_none() {
            hop.host_key_policy = putty_ssh::HostKeyPolicy::AcceptNew;
        }
        let Some(next) = hop.jump.as_deref_mut() else { break };
        let name = profile_hop.jump.as_deref().ok_or_else(|| CliError::error("missing jump name"))?;
        profile_hop = config.profiles.get(name).ok_or_else(|| CliError::not_found("missing jump profile"))?;
        hop = next;
    }
    match connect(&target, prompter.clone(), known_hosts) {
        Ok(session) => wire_up(session, cols, rows, profile, general),
        Err(error) => {
            // The prompter refuses password prompts when no password is
            // configured; that surfaces as a cancelled prompt (or an auth
            // failure, depending on how far the handshake got).
            let password_wanted = prompter.wanted_password.load(Ordering::SeqCst);
            if password_wanted && (error.is_auth_failure() || error.is_cancelled()) {
                return Err(CliError::error(
                    "the server asked for a password but none is available — \
                     pass --password-file PATH or set $PUTTY_RS_PASSWORD",
                ));
            }
            Err(CliError::error(format!("cannot connect: {error}")))
        }
    }
}

/// Feeds the emulator from the session's reader on a background thread and
/// wraps the handles into a [`HeadlessSession`].
fn wire_up(
    session: Session,
    cols: u16,
    rows: u16,
    profile: &Profile,
    general: &putty_config::General,
) -> Result<HeadlessSession, CliError> {
    let Session { reader, writer, control } = session;
    let mut term = Terminal::new(cols, rows, general.scrollback_lines);
    if let Some(encoding) = profile.encoding.as_deref().and_then(putty_vt::Encoding::from_name) {
        term.set_encoding(encoding);
    }
    let terminal = Arc::new(Mutex::new(term));
    let writer = Arc::new(Mutex::new(writer));
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let term_for_thread = terminal.clone();
    let writer_for_thread = writer.clone();
    let spawned = std::thread::Builder::new()
        .name("putty-run-reader".into())
        .spawn(move || {
            let mut reader: Box<dyn Reader> = reader;
            let mut buf = vec![0u8; 16 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut replies = Vec::new();
                        if let Ok(mut term) = term_for_thread.lock() {
                            term.feed(&buf[..n], &mut replies);
                            term.drain_events();
                        }
                        if !replies.is_empty() {
                            if let Ok(mut w) = writer_for_thread.lock() {
                                let _ = w.write_all(&replies);
                            }
                        }
                    }
                }
            }
            done_tx.send(()).ok();
        });
    match spawned {
        Ok(_) => Ok(HeadlessSession { terminal, writer, control, done: done_rx }),
        Err(e) => Err(CliError::error(format!("cannot spawn the reader thread: {e}"))),
    }
}

fn send_bytes(session: &HeadlessSession, bytes: &[u8]) -> Result<(), CliError> {
    let mut writer = session.writer.lock().map_err(|_| CliError::error("the writer lock died"))?;
    writer.write_all(bytes).map_err(|e| CliError::error(format!("cannot send: {e}")))
}

/// Polls the emulator's screen until `regex` matches the capture text.
/// `typed` is the input this run typed itself (with `send_col` = the cursor
/// column at input time): the echoed input line(s) are excluded from the
/// search, so `--send "echo hello" --wait hello` waits for the *output*,
/// not for the typed command coming back. Returns false on timeout (the
/// caller prints the capture anyway).
fn wait_for(
    session: &HeadlessSession,
    regex: &regex::Regex,
    typed: &str,
    send_col: usize,
    cols: usize,
    timeout_ms: u64,
) -> Result<bool, CliError> {
    let opts = CaptureOptions {
        scrollback: 0,
        last_command: false,
        format: CaptureFormat::Text,
        trailing_blank_rows: false,
    };
    let tail = echo_tail(typed, send_col, cols);
    let deadline = Instant::now().checked_add(Duration::from_millis(timeout_ms.max(1)))
        .ok_or_else(|| CliError::usage("--timeout is too large"))?;
    loop {
        let text = {
            let terminal = session
                .terminal
                .lock()
                .map_err(|_| CliError::error("the terminal lock died"))?;
            capture_screen(&terminal.screen(), &opts).text.unwrap_or_default()
        };
        if matches_after_echo(&text, regex, &tail) {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(WAIT_POLL);
    }
}

/// True when `regex` matches `text` *after* the echoed input. `tail` is the
/// suffix of the typed input that lands on its last screen row (see
/// [`echo_tail`]); the search region starts at the line **after** the row
/// where that echo ends — everything up to and including that row is
/// echoed input (prompt + typed text, however it wrapped). An empty `tail`
/// (nothing typed) searches the whole text; a `tail` that has not been
/// echoed yet means "not matched yet".
fn matches_after_echo(text: &str, regex: &regex::Regex, tail: &str) -> bool {
    if tail.is_empty() {
        return regex.is_match(text);
    }
    let Some(pos) = text.rfind(tail) else {
        return false;
    };
    let after_tail = (pos + tail.len()).min(text.len());
    // Skip to the end of the input's last row: the remainder of that row
    // (before the newline) is still echo, not output.
    let boundary = match text[after_tail..].find('\n') {
        Some(nl) => after_tail + nl + 1,
        None => text.len(),
    };
    regex.is_match(&text[boundary..])
}

/// The suffix of `typed` that lands on the last screen row its echo
/// touches: the input starts at cell `start_col` of the cursor row and
/// wraps every `cols` cells, and the capture joins wrapped rows with `\n`,
/// so the contiguous last-row text is exactly this suffix. `cols` of 0 (or
/// an empty `typed`) means unknown geometry: the whole `typed` is used.
/// (Cell widths come from `unicode-width`, so wide CJK characters wrap
/// like the terminal wraps them.)
fn echo_tail(typed: &str, start_col: usize, cols: usize) -> String {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    if typed.is_empty() {
        return String::new();
    }
    if cols == 0 {
        return typed.to_string();
    }
    let total = start_col + UnicodeWidthStr::width(typed);
    let last_row_start = ((total - 1) / cols) * cols;
    let mut out = String::new();
    let mut idx = start_col;
    for ch in typed.chars() {
        let width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if idx >= last_row_start {
            out.push(ch);
        }
        idx += width;
    }
    out
}

// (The GUI-side `wait` IPC command keeps its own semantics — see
// `putty_ipc::poll_wait`, which searches the whole capture text; only the
// headless `run` adds this echo boundary, because it knows what it typed.)

/// Terminates the remote side and cleans up (bounded, never hangs).
impl Drop for HeadlessSession {
    fn drop(&mut self) {
        self.control.terminate();
        let _ = self.done.recv_timeout(CLOSE_TIMEOUT);
    }
}

/// Maps a parsed key stroke to wire bytes with the emulator's encoder
/// (same mapping a GUI would use; here with the default modes).
pub fn stroke_to_bytes(stroke: &KeyStroke) -> Option<Vec<u8>> {
    use putty_vt::{encode_key, Key, Mods};
    let mods = Mods { shift: stroke.shift, ctrl: stroke.ctrl, alt: stroke.alt };
    let key = match stroke.key.as_str() {
        "enter" => Key::Enter,
        "tab" => Key::Tab,
        "escape" => Key::Escape,
        "backspace" => Key::Backspace,
        "insert" => Key::Insert,
        "delete" => Key::Delete,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "left" => Key::Left,
        "right" => Key::Right,
        "up" => Key::Up,
        "down" => Key::Down,
        "space" => Key::Char(' '),
        "+" => Key::Char('+'),
        name if name.len() >= 2 && name.starts_with('f') => {
            Key::F(name[1..].parse::<u8>().ok().filter(|n| (1..=12).contains(n))?)
        }
        other if other.chars().count() == 1 => Key::Char(other.chars().next()?),
        _ => return None,
    };
    Some(encode_key(key, mods, false, false, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use putty_vt::Terminal;

    /// Simulates a shell on a real emulator: prints `prompt`, echoes
    /// `typed` after it (wrapping like a real echo), then `output`.
    fn screen_text(cols: u16, rows: u16, prompt: &str, typed: &str, output: &str) -> String {
        let mut terminal = Terminal::new(cols, rows, 100);
        let mut replies = Vec::new();
        let mut feed = |bytes: &[u8]| {
            terminal.feed(bytes, &mut replies);
            replies.clear();
        };
        feed(prompt.as_bytes());
        // The echo arrives as plain bytes (without a trailing Enter here;
        // the Enter/output below scroll separately).
        feed(typed.as_bytes());
        feed(b"\r\n");
        feed(output.as_bytes());
        let opts = CaptureOptions {
            scrollback: 0,
            last_command: false,
            format: CaptureFormat::Text,
            trailing_blank_rows: false,
        };
        let terminal = terminal;
        capture_screen(terminal.screen(), &opts).text.expect("text")
    }

    #[test]
    fn wait_matches_output_but_not_the_echo() {
        let text = screen_text(80, 24, "C:\\> ", "echo hello", "hello");
        let re = regex::Regex::new("hello").expect("re");
        let tail = echo_tail("echo hello", 5, 80);
        assert_eq!(tail, "echo hello");
        // Output present: matched (the old behaviour matched even before
        // the output existed; here the boundary excludes the echo).
        assert!(matches_after_echo(&text, &re, &tail));
        // Only the echo present: NOT matched (this is the regression).
        let echo_only = screen_text(80, 24, "C:\\> ", "echo hello", "");
        assert!(!matches_after_echo(&echo_only, &re, &tail));
    }

    #[test]
    fn wait_handles_a_wrapped_input_line() {
        // The typed command is far longer than one row: it wraps. The
        // search region starts after the *last row of the wrap*, so only
        // real output can match.
        let typed = format!("echo {}", "x".repeat(150));
        let text = screen_text(80, 24, "> ", &typed, "OUTPUT_LINE");
        let echo_re = regex::Regex::new("xxxxx").expect("re");
        let out_re = regex::Regex::new("OUTPUT_LINE").expect("re");
        let tail = echo_tail(&typed, 2, 80);
        assert!(tail.len() < typed.len(), "the tail is only the last row: {tail:?}");
        assert!(matches_after_echo(&text, &out_re, &tail), "output matched after the wrap");
        // The echoed input's own x-run is on screen but must not count.
        assert!(!matches_after_echo(&text, &echo_re, &tail), "echo content excluded");
        // Only the echo (no output): neither matches.
        let echo_only = screen_text(80, 24, "> ", &typed, "");
        assert!(!matches_after_echo(&echo_only, &out_re, &tail));
        assert!(!matches_after_echo(&echo_only, &echo_re, &tail));
    }

    #[test]
    fn wait_without_typed_input_searches_everything() {
        let text = "some output\nmore";
        let re = regex::Regex::new("more").expect("re");
        assert!(matches_after_echo(text, &re, ""));
        assert!(!matches_after_echo(text, &regex::Regex::new("zzz").expect("re"), ""));
    }

    #[test]
    fn echo_tail_slices_by_display_width() {
        // Wide characters occupy two cells: the tail is the on-row suffix.
        // "> " is 2 cells; the CJK string is 6 cells; 10-col terminal:
        // cells 2..8 on row 0, so the whole input is on one row.
        assert_eq!(echo_tail("中文ab", 2, 10), "中文ab");
        // Force a wrap: 9-col terminal; cells 2..9 -> the last row starts
        // at cell 9, so only "d" lands on it.
        assert_eq!(echo_tail("中文abcd", 2, 9), "d");
        // An empty input has no tail.
        assert_eq!(echo_tail("", 0, 80), "");
        // Unknown geometry keeps everything.
        assert_eq!(echo_tail("echo hi", 5, 0), "echo hi");
    }
}
