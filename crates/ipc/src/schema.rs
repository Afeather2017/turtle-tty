//! The wire schema: requests, responses, and the data types inside them.
//!
//! The types here are the exact JSON contract (see the crate documentation
//! for the envelope and framing around them).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::keys::KeyStroke;

/// The version of the protocol and of the running putty-rs (`ping` echoes it).
pub const PROTOCOL_VERSION: u8 = 1;

/// The hint every `not_running` error carries, so an agent knows what to do.
pub const GUI_NOT_RUNNING_HINT: &str =
    "putty-rs GUI is not running — start it with `putty-rs` or `putty-rs open <profile>`";

/// One request. Serialized with an internal `"cmd"` tag in `snake_case`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    /// Liveness + version + process id.
    Ping,
    /// All open sessions.
    Sessions,
    /// Opens a new tab for a profile.
    Open {
        profile: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cols: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rows: Option<u16>,
    },
    /// Reads the screen of a session.
    Capture {
        session: String,
        #[serde(default)]
        scrollback: usize,
        #[serde(default)]
        last_command: bool,
        #[serde(default)]
        format: CaptureFormat,
        #[serde(default)]
        trailing_blank_rows: bool,
    },
    /// Sends input to a session: literal `text`, key `keys`, or both;
    /// `enter` appends an Enter key press.
    Send {
        session: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keys: Option<Vec<String>>,
        #[serde(default)]
        enter: bool,
    },
    /// Polls the capture until `pattern` (a regex) matches (or stops
    /// matching when `absent`), or times out.
    Wait {
        session: String,
        pattern: String,
        #[serde(default)]
        scrollback: usize,
        #[serde(default = "default_wait_timeout_ms")]
        timeout_ms: u64,
        #[serde(default)]
        absent: bool,
    },
    /// Resizes the grid of a session.
    Resize { session: String, cols: u16, rows: u16 },
    /// Closes a session.
    Close { session: String },
    /// Quits the GUI.
    Quit,
    /// Applies a theme (`None` = query the current one and the available names).
    SetTheme { name: Option<String> },
    /// Re-reads the configuration files.
    ReloadConfig,
}

fn default_wait_timeout_ms() -> u64 {
    10_000
}

/// The `format` field of `capture`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureFormat {
    /// Plain text, one line per screen row.
    Text,
    /// Per-cell data with colours and attributes.
    Json,
}

impl Default for CaptureFormat {
    fn default() -> CaptureFormat {
        CaptureFormat::Text
    }
}

/// `{"token": ..., "cmd": ...}` — the authentication token plus the request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Envelope {
    /// The per-run token read from the server's token file.
    pub token: String,
    /// The request itself, flattened into the same JSON object.
    #[serde(flatten)]
    pub request: Request,
}

/// One response: exactly one of `result` / `error` is present.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    /// The command's result (`null` for commands without one). `null` and a
    /// missing field both read as `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// The failure, when `ok` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
}

impl Response {
    /// A success response carrying `result` (serializes `()` / `None` as `null`).
    pub fn ok(result: impl Serialize) -> Response {
        Response {
            ok: true,
            result: Some(serde_json::to_value(result).unwrap_or(Value::Null)),
            error: None,
        }
    }

    /// A failure response.
    pub fn err(error: &IpcError) -> Response {
        Response { ok: false, result: None, error: Some(ApiError::from_error(error)) }
    }

    /// Unwraps into the raw result value, or the [`IpcError`] it encodes.
    pub fn into_result(self) -> Result<Value, IpcError> {
        if self.ok {
            Ok(self.result.unwrap_or(Value::Null))
        } else {
            match self.error {
                Some(err) => Err(err.into_error()),
                None => Err(IpcError::internal("the GUI returned an error without details")),
            }
        }
    }

    /// Unwraps into a typed result.
    pub fn into_typed<T: serde::de::DeserializeOwned>(self) -> Result<T, IpcError> {
        let value = self.into_result()?;
        serde_json::from_value(value)
            .map_err(|e| IpcError::internal(format!("the GUI sent a malformed result: {e}")))
    }
}

/// An error as it travels over the wire (`{"code","message","payload"?}`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiError {
    pub code: String,
    pub message: String,
    /// Extra data; `wait` timeouts carry the last capture here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
}

impl ApiError {
    fn from_error(err: &IpcError) -> ApiError {
        ApiError {
            code: err.code.as_str().to_string(),
            message: err.message.clone(),
            payload: err.payload.clone(),
        }
    }

    fn into_error(self) -> IpcError {
        IpcError {
            code: ErrorCode::parse(&self.code),
            message: self.message,
            payload: self.payload,
        }
    }
}

/// The error codes of the protocol. `NotRunning` is client-side only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    /// The request was malformed (bad JSON, unknown key stroke, ...).
    BadRequest,
    /// The session / profile / theme does not exist.
    NotFound,
    /// A bounded operation (`wait`, UI dispatch) ran out of time.
    Timeout,
    /// The request had no (or the wrong) token.
    Denied,
    /// Anything else that went wrong in the GUI.
    Internal,
    /// The GUI is not running (client side only).
    NotRunning,
}

impl ErrorCode {
    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::BadRequest => "bad_request",
            ErrorCode::NotFound => "not_found",
            ErrorCode::Timeout => "timeout",
            ErrorCode::Denied => "denied",
            ErrorCode::Internal => "internal",
            ErrorCode::NotRunning => "not_running",
        }
    }

    /// Parses the wire spelling; unknown strings read as `Internal`.
    pub fn parse(text: &str) -> ErrorCode {
        match text {
            "bad_request" => ErrorCode::BadRequest,
            "not_found" => ErrorCode::NotFound,
            "timeout" => ErrorCode::Timeout,
            "denied" => ErrorCode::Denied,
            "not_running" => ErrorCode::NotRunning,
            _ => ErrorCode::Internal,
        }
    }
}

/// The error type of this crate: an error code, a human message, and an
/// optional JSON payload (used by `wait` timeouts to carry the last capture).
#[derive(Debug, Clone)]
pub struct IpcError {
    pub code: ErrorCode,
    pub message: String,
    pub payload: Option<Value>,
}

impl IpcError {
    /// Builds an error of `code` with `message`.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> IpcError {
        IpcError { code, message: message.into(), payload: None }
    }

    /// `bad_request`.
    pub fn bad_request(message: impl Into<String>) -> IpcError {
        IpcError::new(ErrorCode::BadRequest, message)
    }

    /// `not_found`.
    pub fn not_found(message: impl Into<String>) -> IpcError {
        IpcError::new(ErrorCode::NotFound, message)
    }

    /// `timeout`.
    pub fn timeout(message: impl Into<String>) -> IpcError {
        IpcError::new(ErrorCode::Timeout, message)
    }

    /// `denied`.
    pub fn denied(message: impl Into<String>) -> IpcError {
        IpcError::new(ErrorCode::Denied, message)
    }

    /// `internal`.
    pub fn internal(message: impl Into<String>) -> IpcError {
        IpcError::new(ErrorCode::Internal, message)
    }

    /// `not_running`, with the standard hint appended.
    pub fn not_running(detail: impl Into<String>) -> IpcError {
        IpcError::new(
            ErrorCode::NotRunning,
            format!("{} ({})", detail.into(), GUI_NOT_RUNNING_HINT),
        )
    }

    /// Attaches `payload` (e.g. the last capture of a `wait` timeout).
    pub fn with_payload(mut self, payload: Value) -> IpcError {
        self.payload = Some(payload);
        self
    }
}

impl std::fmt::Display for IpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for IpcError {}

/// `ping` result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PingResult {
    /// The putty-rs version of the running GUI.
    pub version: String,
    /// Its process id.
    pub pid: u32,
}

/// What kind of session a tab holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// An SSH connection.
    Ssh,
    /// A local shell in a ConPTY.
    Local,
    /// An arbitrary local command in a ConPTY.
    Command,
}

/// One open session (one tab).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    /// Stable, short identifier (`capture <id>` etc. address sessions by
    /// this, or by exact title, or by profile name).
    pub id: String,
    /// The window title.
    pub title: String,
    /// The profile the session was opened with, if known.
    pub profile: Option<String>,
    pub kind: SessionKind,
    /// The remote host (ssh sessions only).
    pub host: Option<String>,
    pub cols: u16,
    pub rows: u16,
    /// True while the connection / process is alive.
    pub connected: bool,
    /// Why/why not connected: `"exit code 0"`, `"killed by signal TERM"`,
    /// `None` while still running.
    pub exit: Option<String>,
}

/// `sessions` result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionsResult {
    pub sessions: Vec<SessionInfo>,
}

/// `open` result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenResult {
    pub session: SessionInfo,
}

/// One cell of a `capture` in `format: "json"`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CellDto {
    /// The character (`"\u0000"` for the spacer half of a wide character).
    pub ch: char,
    /// Foreground as `#rrggbb`.
    pub fg: String,
    /// Background as `#rrggbb`.
    pub bg: String,
    /// Attribute names (`"bold"`, `"italic"`, `"underline"`, ...).
    pub attrs: Vec<String>,
}

/// Cursor position in screen coordinates (row 0 = top live row).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorPos {
    pub row: u16,
    pub col: u16,
}

/// What [`capture_screen`](crate::capture_screen) produces: the screen
/// geometry, the cursor and either `text` or `cells`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureData {
    pub cols: u16,
    pub rows: u16,
    pub cursor: CursorPos,
    /// The session's exit description, filled in by the backend, not by
    /// `capture_screen` (a bare screen does not know it).
    pub exit: Option<String>,
    /// Set for `format: "text"`.
    pub text: Option<String>,
    /// Set for `format: "json"`.
    pub cells: Option<Vec<Vec<CellDto>>>,
}

/// The `capture` wire result: a [`CaptureData`] plus the session id.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureResult {
    pub session: String,
    pub cols: u16,
    pub rows: u16,
    pub cursor: CursorPos,
    pub exit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cells: Option<Vec<Vec<CellDto>>>,
}

impl CaptureResult {
    /// Attaches `session` to capture data.
    pub fn new(session: impl Into<String>, data: CaptureData) -> CaptureResult {
        CaptureResult {
            session: session.into(),
            cols: data.cols,
            rows: data.rows,
            cursor: data.cursor,
            exit: data.exit,
            text: data.text,
            cells: data.cells,
        }
    }

    /// Strips the session id again (for backends, which produce `CaptureData`).
    pub fn into_data(self) -> CaptureData {
        CaptureData {
            cols: self.cols,
            rows: self.rows,
            cursor: self.cursor,
            exit: self.exit,
            text: self.text,
            cells: self.cells,
        }
    }
}

/// Input for a session: literal text and/or key strokes and/or Enter.
#[derive(Debug, Clone, Default)]
pub struct SendInput {
    /// Written literally (`\n` already translated to `\r`).
    pub text: Option<String>,
    /// Key strokes to press after the text.
    pub keys: Vec<KeyStroke>,
    /// Press Enter after everything else.
    pub enter: bool,
}

impl SendInput {
    /// True when there is nothing to send.
    pub fn is_empty(&self) -> bool {
        self.text.is_none() && self.keys.is_empty() && !self.enter
    }
}

/// `set_theme` result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemeInfo {
    /// The theme in effect.
    pub current: String,
    /// All installed theme names.
    pub available: Vec<String>,
}

/// Translates `\n` to `\r` in text to send: terminals treat LF as a keyed
/// Enter anyway, and this keeps `send --text "a\nb"` doing what the caller
/// means. `\r` is left alone.
pub fn normalize_send_text(text: &str) -> String {
    text.replace('\n', "\r")
}
