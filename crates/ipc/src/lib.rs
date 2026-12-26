//! putty-ipc — the control channel of a running putty-rs.
//!
//! An AI agent (or a script) drives the running GUI through this crate:
//! `putty-rs sessions / capture / send / wait / resize / close` are thin
//! wrappers around [`IpcClient`], the GUI hosts [`IpcServer`] over its own
//! state. Everything is JSON over one Windows named pipe.
//!
//! # Protocol
//!
//! * **Transport**: one named pipe per user,
//!   `\\.\pipe\putty-rs-<current user SID>` ([`pipe_name`]). Several clients
//!   may be connected at once (the server runs an accept loop plus one
//!   thread per connection).
//! * **Framing**: each request is a length-prefixed (u32, little endian)
//!   UTF-8 JSON document; each response likewise. Frames are capped at
//!   64 MiB.
//! * **Envelope**: every request is `{"token": "<64 hex chars>", "cmd":
//!   "<snake_case name>", ...}` — the command name plus its fields, and a
//!   per-run random 32-byte token. Responses are
//!   `{"ok":true,"result":{...}}` or
//!   `{"ok":false,"error":{"code":"...","message":"..."}}` (the error may
//!   additionally carry `"payload"`).
//! * **Authentication**: at start-up the server generates the token, writes
//!   it to `<state_dir>\ipc-token` (a file the current user, SYSTEM and
//!   Administrators can read — nobody else), and deletes the file on
//!   [`IpcServer::stop`]. Every request must carry the token; anything
//!   else is answered with `denied` and the connection is closed. The pipe
//!   itself has a DACL granting access only to the current user, SYSTEM and
//!   Administrators.
//! * **Error codes**: `bad_request`, `not_found`, `timeout`, `denied`,
//!   `internal` (server side) and `not_running` (client side: the pipe does
//!   not exist or no token file was found).
//!
//! # Commands
//!
//! | request | result |
//! |---|---|
//! | `ping` | `{version, pid}` |
//! | `sessions` | `{sessions: [SessionInfo]}` |
//! | `open {profile, cols?, rows?}` | `{session: SessionInfo}` |
//! | `capture {session, scrollback, last_command, format, trailing_blank_rows}` | `{session, cols, rows, cursor:{row,col}, exit, text?, cells?}` |
//! | `send {session, text?, keys?, enter?}` | `null` |
//! | `wait {session, pattern, scrollback, timeout_ms, absent}` | the capture response, or `timeout` with `{capture}` in `payload` |
//! | `resize {session, cols, rows}` | `null` |
//! | `close {session}` | `null` |
//! | `quit` | `null` |
//! | `set_theme {name?}` (`null` = query) | `{current, available}` |
//! | `reload_config` | `null` |
//!
//! `capture` semantics (see [`capture_screen`], the single source of truth
//! also used by `putty-rs run` and `putty-rs bench`):
//!
//! * `scrollback: N` prepends up to `N` history lines before the top live
//!   row (clamped by the scrollback the session actually has).
//! * `last_command: true` cuts the capture at the most recent
//!   shell-integration output mark (OSC 133); when no such mark is in
//!   range the whole region is returned.
//! * text format: one line per screen row, per-row trailing blanks
//!   trimmed, trailing blank rows removed unless `trailing_blank_rows`.
//! * `format: "json"` returns `cells: [[Cell]]` instead of `text`; a
//!   `Cell` is `{ch, fg, bg, attrs}` with `fg`/`bg` as `#rrggbb`
//!   (palette colours resolved against the xterm default palette) and
//!   `attrs` as attribute-name strings (`"bold"`, ...). The spacer half of
//!   a wide character reports `ch: " "` with the `"spacer"` attribute.
//!   Trailing blank cells are trimmed per row, so a blank row is `[]`.
//! * `send.text` is written **literally** into the session, as if typed
//!   very fast — no bracketed-paste wrapping. `\n` is translated to `\r`
//!   ([`normalize_send_text`]) because terminals treat LF as CR+LF; use
//!   `send.keys` for real key presses.
//! * `send.keys` is a list of strokes in the readable notation accepted by
//!   [`parse_key_stroke`] (`enter`, `tab`, `ctrl+c`, `shift+enter`, ...).
//! * `wait` polls `capture` every 25 ms on the server side; each capture
//!   is a short call and the UI thread is never blocked for long.
//!
//! # Hosting the server from the GUI
//!
//! See [`UiDispatcher`] and [`UiBackend`]: the GUI registers its window
//! handle plus one handler function, calls `pump` from its WndProc when
//! the wake-up message arrives, and hands a `UiBackend` to
//! [`IpcServer::start`]. The step-by-step recipe is in the
//! [dispatcher module](mod@dispatcher).

mod capture;
mod client;
mod dispatch;
mod dispatcher;
mod keys;
mod pipe;
mod schema;
mod server;

pub use capture::{capture_screen, color_hex, CaptureOptions};
pub use client::IpcClient;
pub use dispatch::{handle_request, poll_wait, VERSION};
pub use dispatcher::{UiBackend, UiDispatcher, UiHandler, WAKE_MESSAGE};
pub use keys::{key_notation_help, parse_key_stroke, parse_key_strokes, KeyStroke};
pub use pipe::{default_token_path, new_session_id, pipe_name};
pub use schema::{
    normalize_send_text, ApiError, CaptureData, CaptureFormat, CaptureResult, CellDto, CursorPos,
    Envelope, ErrorCode, GUI_NOT_RUNNING_HINT, IpcError, OpenResult, PingResult, PROTOCOL_VERSION,
    Request, Response, SendInput, SessionInfo, SessionKind, SessionsResult, ThemeInfo,
};
pub use server::IpcServer;

// Re-exported for GUI authors: `UiBackend::new` and `UiDispatcher::new`
// take the window handle.
pub use windows::Win32::Foundation::HWND;

/// How the GUI exposes its sessions to the IPC server. Implemented by the
/// GUI (usually via [`UiBackend`]); the server turns requests into these
/// calls. Every method must return quickly — the IPC server never holds a
/// lock across a `capture`/`send` call, but `wait` polls `capture` every
/// 25 ms and each poll must stay short so the UI thread is not starved.
pub trait Backend: Send {
    /// All sessions (every tab), in display order.
    fn sessions(&mut self) -> Result<Vec<SessionInfo>, IpcError>;
    /// Opens a new tab for `profile` (a name from `config.toml`).
    fn open(
        &mut self,
        profile: &str,
        cols: Option<u16>,
        rows: Option<u16>,
    ) -> Result<SessionInfo, IpcError>;
    /// Reads the screen of `session`. Must be a short call.
    fn capture(&mut self, session: &str, opts: &CaptureOptions) -> Result<CaptureData, IpcError>;
    /// Delivers user input (literal text and/or key strokes) to `session`.
    fn send(&mut self, session: &str, input: &SendInput) -> Result<(), IpcError>;
    /// Resizes the grid of `session`.
    fn resize(&mut self, session: &str, cols: u16, rows: u16) -> Result<(), IpcError>;
    /// Closes the tab `session` (its id may be reused later).
    fn close(&mut self, session: &str) -> Result<(), IpcError>;
    /// Applies theme `name` (or reports the current one when `None`).
    fn set_theme(&mut self, name: Option<&str>) -> Result<ThemeInfo, IpcError>;
    /// Re-reads `config.toml` (profiles, general settings).
    fn reload_config(&mut self) -> Result<(), IpcError>;
    /// Quits the application (the caller stops the server afterwards).
    fn quit(&mut self);
}
