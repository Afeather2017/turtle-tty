//! putty-transport — the byte stream between the terminal emulator and the
//! program at the other end.
//!
//! The traits are the contract: the GUI and the headless runner drive any
//! session through them, whether it is a local ConPTY (implemented in this
//! crate) or an SSH connection (`putty-ssh`).
//!
//! Threading: `reader` is owned by a reader thread, `writer` and `control` by
//! the UI thread. Writes never block for long; a large paste is queued.
//!
//! This crate ships the local half of the contract:
//! [`ConPty::spawn`](conpty) starts a program under a Windows pseudoconsole
//! (ConPTY) and returns it as a [`Session`]; [`win32_input_mode_supported`]
//! and [`encode_win32_input`] implement the win32-input-mode keyboard
//! encoding that ConPTY expects in that mode; [`find_on_path`] and
//! [`current_username`] are the small Win32 lookups the GUI needs for
//! defaults. See [`conpty`] for how the session is torn down and what is
//! guaranteed.

mod conpty;
mod input;
mod win32;

pub use conpty::ConPty;
pub use input::{
    encode_win32_input, win32_input_mode_supported, KeyEvent, CTRL_CAPS_LOCK, CTRL_LEFT_ALT,
    CTRL_LEFT_CTRL, CTRL_NUM_LOCK, CTRL_RIGHT_ALT, CTRL_RIGHT_CTRL, CTRL_SCROLL_LOCK, CTRL_SHIFT,
};
pub use win32::{current_username, find_on_path};

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;

/// Blocking read side.
pub trait Reader: Send {
    /// Reads at least one byte, unless the buffer is empty or the stream ended.
    /// `Ok(0)` means end of stream (the program exited or the connection dropped).
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
}

/// Write side. Implementations buffer: `write_all` returns promptly.
pub trait Writer: Send {
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()>;
}

/// Control side, used from the UI thread.
pub trait Control: Send {
    /// Tells the other end the new grid size.
    fn resize(&mut self, cols: u16, rows: u16) -> io::Result<()>;
    /// The exit status once the program has ended, or `None` while it runs.
    fn exit_status(&self) -> Option<ExitStatus>;
    /// Waits (bounded by `timeout_ms`) for the program to end and returns its
    /// status, or `None` if it is still running.
    fn wait_exit(&mut self, timeout_ms: u32) -> Option<ExitStatus>;
    /// Kills the program.
    fn terminate(&mut self);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExitStatus {
    Code(u32),
    /// Killed by a signal on a POSIX remote (signal name, or the number).
    Signal(String),
}

impl ExitStatus {
    pub fn is_success(&self) -> bool {
        matches!(self, ExitStatus::Code(0))
    }
}

impl std::fmt::Display for ExitStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExitStatus::Code(c) => write!(f, "exit code {c}"),
            ExitStatus::Signal(s) => write!(f, "killed by signal {s}"),
        }
    }
}

/// A running session: the three handles always come together.
pub struct Session {
    pub reader: Box<dyn Reader>,
    pub writer: Box<dyn Writer>,
    pub control: Box<dyn Control>,
}

/// How to start a local program.
#[derive(Clone, Debug, Default)]
pub struct SpawnSpec {
    /// Program to start; resolved through `PATH` if it is a bare name.
    pub program: OsString,
    pub args: Vec<OsString>,
    /// Working directory; `None` = the putty-rs process's directory.
    pub cwd: Option<PathBuf>,
    /// Environment overrides applied on top of the current process environment.
    /// An empty value sets the variable to empty.
    pub env: Vec<(OsString, OsString)>,
    pub cols: u16,
    pub rows: u16,
    /// Create the pseudo-console with `PSEUDOCONSOLE_WIN32_INPUT_MODE`, in
    /// which case key input is written as win32-input-mode sequences.
    pub win32_input_mode: bool,
}
