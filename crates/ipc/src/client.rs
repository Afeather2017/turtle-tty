//! The client: connects to the pipe, reads the token file, and exchanges
//! one length-prefixed JSON request/response per [`IpcClient::request`],
//! every step bounded by a deadline (overlapped I/O plus
//! `WaitForSingleObject`, so a hung GUI cannot hang the caller).

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    reason = "The pipe protocol uses 32-bit frame sizes and millisecond Win32 timeouts."
)]

use std::path::Path;
use std::time::{Duration, Instant};

use windows::core::HRESULT;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_PATH_NOT_FOUND, ERROR_PIPE_BUSY,
    GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_MODE, OPEN_EXISTING,
};
use windows::Win32::System::Pipes::WaitNamedPipeW;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use crate::pipe::{default_token_path, pipe_name};
use crate::schema::{Envelope, Request, Response};
use crate::IpcError;

/// How long connecting may take (the GUI must be responsive; if its accept
/// queue is full for two seconds it is effectively dead).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// The floor for request timeouts.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Slack added to a `wait` request's own `timeout_ms` for the extra
/// round-trip and the server's 25 ms poll interval.
const WAIT_SLACK: Duration = Duration::from_secs(3);

/// A connection to a running Turtle TTY GUI. Methods never block longer than
/// their timeout (2 s to connect, at least 10 s per request).
pub struct IpcClient {
    handle: HANDLE,
    token: String,
}

impl Drop for IpcClient {
    fn drop(&mut self) {
        // SAFETY: `handle` is the pipe this client owns and nothing uses it
        // after Drop.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

impl IpcClient {
    /// Connects to the running GUI (default pipe and token file). Returns
    /// the `not_running` error — with a hint to start the GUI — when the
    /// pipe or the token file is missing.
    pub fn connect() -> Result<IpcClient, IpcError> {
        let name = pipe_name();
        if name.is_empty() {
            return Err(IpcError::internal(
                "cannot determine the current user SID for the pipe name",
            ));
        }
        IpcClient::connect_to(&name, &default_token_path())
    }

    /// Like [`connect`](IpcClient::connect), but with explicit pipe and
    /// token file (used by tests).
    pub fn connect_to(pipe_name: &str, token_path: &Path) -> Result<IpcClient, IpcError> {
        let token = match std::fs::read_to_string(token_path) {
            Ok(text) => text.trim().to_string(),
            Err(_) => {
                return Err(IpcError::not_running(format!(
                    "no IPC token at {}",
                    token_path.display()
                )))
            }
        };
        if token.is_empty() {
            return Err(IpcError::not_running(format!(
                "the IPC token file {} is empty",
                token_path.display()
            )));
        }
        let wide = crate::pipe::wide_string(pipe_name);
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        loop {
            // SAFETY: `wide` is NUL-terminated; the handle is owned by the
            // returned IpcClient and closed in Drop.
            let opened = unsafe {
                CreateFileW(
                    windows::core::PCWSTR::from_raw(wide.as_ptr()),
                    (GENERIC_READ | GENERIC_WRITE).0,
                    FILE_SHARE_MODE(0),
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    None,
                )
            };
            match opened {
                Ok(handle) => return Ok(IpcClient { handle, token }),
                Err(e) if e.code() == HRESULT::from_win32(ERROR_PIPE_BUSY.0) => {
                    // The server's instances are all busy: wait for one.
                    let remaining = remaining_ms(deadline);
                    // SAFETY: `wide` is NUL-terminated.
                    let _signalled = unsafe {
                        WaitNamedPipeW(
                            windows::core::PCWSTR::from_raw(wide.as_ptr()),
                            remaining.max(1),
                        )
                    };
                }
                Err(e)
                    if e.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0)
                        || e.code() == HRESULT::from_win32(ERROR_PATH_NOT_FOUND.0) =>
                {
                    return Err(IpcError::not_running(format!(
                        "no Turtle TTY GUI is listening on {pipe_name}"
                    )));
                }
                Err(_) => {}
            }
            if Instant::now() >= deadline {
                return Err(IpcError::not_running(format!(
                    "the Turtle TTY GUI on {pipe_name} did not accept a connection within {} s",
                    CONNECT_TIMEOUT.as_secs()
                )));
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// Sends one request and waits for the response. The deadline is
    /// `max(10 s, the request's own wait timeout + slack)`; a timeout is
    /// reported as [`ErrorCode::Timeout`](crate::ErrorCode::Timeout) and
    /// the connection is cancelled (this client object stays usable only
    /// for nothing — a new client should be created).
    pub fn request(&self, req: &Request) -> Result<Response, IpcError> {
        let timeout = match req {
            Request::Wait { timeout_ms, .. } => Duration::from_millis(*timeout_ms) + WAIT_SLACK,
            _ => REQUEST_TIMEOUT,
        }
        .max(REQUEST_TIMEOUT);
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| IpcError::bad_request("wait timeout is too large"))?;

        let envelope = Envelope {
            token: self.token.clone(),
            request: req.clone(),
        };
        let body = serde_json::to_vec(&envelope)
            .map_err(|e| IpcError::internal(format!("cannot serialize the request: {e}")))?;
        let mut frame = Vec::with_capacity(4 + body.len());
        frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
        frame.extend_from_slice(&body);
        self.transfer(&frame, deadline, "sending the request")?;

        let mut len_bytes = [0u8; 4];
        let got = self.transfer_into(&mut len_bytes, deadline, "reading the response length")?;
        if got != 4 {
            return Err(IpcError::internal(
                "the GUI closed the connection mid-response",
            ));
        }
        let len = u32::from_le_bytes(len_bytes) as usize;
        if len > 256 * 1024 * 1024 {
            return Err(IpcError::internal(
                "the GUI sent an implausibly large response",
            ));
        }
        let mut body = vec![0u8; len];
        let got = self.transfer_into(&mut body, deadline, "reading the response")?;
        if got != len {
            return Err(IpcError::internal(
                "the GUI closed the connection mid-response",
            ));
        }
        serde_json::from_slice::<Response>(&body)
            .map_err(|e| IpcError::internal(format!("the GUI sent a malformed response: {e}")))
    }

    /// Overlapped write followed by an overlapped read, all under
    /// `deadline`; returns the bytes written.
    fn transfer(&self, buf: &[u8], deadline: Instant, what: &str) -> Result<usize, IpcError> {
        let event = create_event()?;
        // The event is closed at scope exit; the OVERLAPPED must not
        // outlive it.
        let result = self.overlapped_op(Some(buf), &mut [], deadline, &event, what);
        // SAFETY: `event` is a valid event handle we own.
        unsafe {
            let _ = CloseHandle(event);
        }
        result
    }

    /// Overlapped read into `buf`, under `deadline`; returns bytes read.
    fn transfer_into(
        &self,
        buf: &mut [u8],
        deadline: Instant,
        what: &str,
    ) -> Result<usize, IpcError> {
        let event = create_event()?;
        let result = self.overlapped_op(None, buf, deadline, &event, what);
        // SAFETY: `event` is a valid event handle we own.
        unsafe {
            let _ = CloseHandle(event);
        }
        result
    }

    /// Runs one overlapped `WriteFile` (when `out` is set) or `ReadFile`
    /// (when `out` is `None`, reading into `buf`) and waits, bounded by
    /// `deadline`, for it. Returns the number of bytes transferred.
    fn overlapped_op(
        &self,
        out: Option<&[u8]>,
        buf: &mut [u8],
        deadline: Instant,
        event: &HANDLE,
        what: &str,
    ) -> Result<usize, IpcError> {
        let mut overlapped = OVERLAPPED {
            hEvent: *event,
            ..Default::default()
        };
        let pending = match out {
            Some(data) => {
                // SAFETY: `data` outlives the call; `overlapped` outlives the
                // wait and the CancelIoEx below.
                unsafe { WriteFile(self.handle, Some(data), None, Some(&mut overlapped)) }
            }
            None => {
                // SAFETY: as above, for the read direction.
                unsafe { ReadFile(self.handle, Some(buf), None, Some(&mut overlapped)) }
            }
        };
        match pending {
            Ok(()) => {} // completed synchronously
            Err(e) if e.code() == HRESULT::from_win32(ERROR_IO_PENDING.0) => {
                let wait = unsafe { WaitForSingleObject(*event, remaining_ms(deadline).max(1)) };
                if wait == WAIT_TIMEOUT {
                    // SAFETY: cancels our own pending I/O on our own handle.
                    unsafe {
                        let _ = CancelIoEx(self.handle, Some(&overlapped));
                    }
                    // Drain the now-completed I/O so the kernel state is clean.
                    let _ = self.overlap_result(&overlapped);
                    return Err(IpcError::timeout(format!(
                        "{what} timed out; the Turtle TTY GUI is not answering"
                    )));
                }
                if wait != WAIT_OBJECT_0 {
                    return Err(IpcError::internal(format!("{what}: waiting failed")));
                }
            }
            Err(e) => return Err(IpcError::internal(format!("{what}: {e}"))),
        }
        self.overlap_result(&overlapped)
    }

    /// Reads `InternalHigh` after a completed overlapped operation and
    /// turns `GetOverlappedResult` failures into errors.
    fn overlap_result(&self, overlapped: &OVERLAPPED) -> Result<usize, IpcError> {
        let mut flags = 0u32;
        // SAFETY: `overlapped` describes a completed operation on our
        // handle; `flags` is the required out-parameter.
        let ok = unsafe { GetOverlappedResult(self.handle, overlapped, &mut flags, false) };
        if ok.is_err() && overlapped.InternalHigh == 0 {
            return Err(IpcError::internal("the overlapped I/O failed"));
        }
        Ok(overlapped.InternalHigh)
    }
}

fn create_event() -> Result<HANDLE, IpcError> {
    // SAFETY: an unnamed, manual-reset event; the handle is closed by the
    // caller right after the operation.
    unsafe { CreateEventW(None, true, false, windows::core::PCWSTR::null()) }
        .map_err(|e| IpcError::internal(format!("CreateEventW failed: {e}")))
}

fn remaining_ms(deadline: Instant) -> u32 {
    deadline
        .saturating_duration_since(Instant::now())
        .as_millis()
        .min(u128::from(u32::MAX)) as u32
}
