//! The named-pipe server: accept loop plus one thread per connection.
//!
//! The pipe is byte-mode and synchronous. `stop` unblocks the accept loop
//! by dialling the pipe once with a dummy client (the only portable way to
//! interrupt a blocking `ConnectNamedPipe`), joins the accept thread with a
//! bounded wait, and deletes the token file. Connection threads exit as
//! soon as their client disconnects; they are never joined (the process
//! owns them until it exits).

#![expect(
    clippy::as_conversions,
    reason = "Win32 pipe reads and writes report DWORD byte counts."
)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows::core::HRESULT;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_PIPE_CONNECTED, HANDLE};
use windows::Win32::Storage::FileSystem::{FlushFileBuffers, ReadFile, WriteFile};
use windows::Win32::System::Pipes::{ConnectNamedPipe, DisconnectNamedPipe};

use crate::dispatch::handle_request;
use crate::pipe::{
    create_pipe_instance, create_pipe_instance_again, random_token, write_secure_file, SendHandle,
};
use crate::schema::{Envelope, Request, Response};
use crate::Backend;

/// Largest accepted frame: 64 MiB of JSON is far beyond anything capture or
/// send can legitimately produce, but leaves room for big scrollbacks.
const MAX_FRAME: u32 = 64 * 1024 * 1024;
/// How long `stop` waits for the accept thread before giving up on it.
const STOP_JOIN_TIMEOUT: Duration = Duration::from_secs(3);

/// A running IPC server. Drop it or call [`stop`](IpcServer::stop) to shut
/// it down (stop also removes the token file).
pub struct IpcServer {
    shared: Arc<Shared>,
    accept_thread: Option<std::thread::JoinHandle<()>>,
    token_path: PathBuf,
    done: Mutex<std::sync::mpsc::Receiver<()>>,
}

struct Shared {
    pipe_name: String,
    token: String,
    stopping: AtomicBool,
    backend: Mutex<Box<dyn Backend>>,
    /// Signalled when the accept loop exits (for bounded `stop`).
    done: std::sync::mpsc::Sender<()>,
}

impl IpcServer {
    /// Starts a server on the default pipe and the default token file
    /// (`pipe_name()` / `<state_dir>\ipc-token`).
    pub fn start(backend: Box<dyn Backend>) -> Result<IpcServer, crate::IpcError> {
        let name = crate::pipe_name();
        if name.is_empty() {
            return Err(crate::IpcError::internal(
                "cannot determine the current user SID for the pipe name",
            ));
        }
        IpcServer::start_on(&name, &crate::default_token_path(), backend)
    }

    /// Starts a server on an explicit pipe and token file. Tests use this
    /// with unique names so they never collide with a running GUI.
    pub fn start_on(
        pipe_name: &str,
        token_path: &Path,
        backend: Box<dyn Backend>,
    ) -> Result<IpcServer, crate::IpcError> {
        let token = random_token()?;
        // The first pipe instance must exist before the token file does:
        // a client that sees the token may dial immediately.
        let first = create_pipe_instance(pipe_name);
        if first.is_invalid() {
            return Err(crate::IpcError::internal(format!(
                "cannot create the pipe {pipe_name:?} (error {}); \
                 is another Turtle TTY GUI already running?",
                last_error_code()
            )));
        }
        write_secure_file(token_path, &format!("{token}\n"))?;

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let shared = Arc::new(Shared {
            pipe_name: pipe_name.to_string(),
            token,
            stopping: AtomicBool::new(false),
            backend: Mutex::new(backend),
            done: done_tx,
        });
        let thread_shared = shared.clone();
        let first = SendHandle(first);
        let accept = std::thread::Builder::new()
            .name("turtle-tty-ipc-accept".into())
            .spawn(move || accept_loop(first, &thread_shared))
            .map_err(|e| {
                crate::IpcError::internal(format!("cannot spawn the accept thread: {e}"))
            })?;
        // Keep the receiver in the server so the channel stays alive.
        Ok(IpcServer {
            shared,
            accept_thread: Some(accept),
            token_path: token_path.to_path_buf(),
            done: Mutex::new(done_rx),
        })
    }

    /// The pipe this server listens on.
    pub fn pipe_name(&self) -> &str {
        &self.shared.pipe_name
    }

    /// The file the token is stored in.
    pub fn token_path(&self) -> &Path {
        &self.token_path
    }

    /// Shuts the server down: stops accepting, unblocks and (bounded)
    /// joins the accept thread, removes the token file. Backend calls that
    /// are already in flight finish first; connection threads reading a
    /// request are answered or dropped on client disconnect.
    pub fn stop(mut self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        // Unblock the (possibly blocked) accept loop: dial the pipe as a
        // dummy client and close instantly.
        dial_dummy(&self.shared.pipe_name);
        // Wait, bounded, for the accept loop to notice; if it does not (it
        // never blocks on the backend, so this should not happen), detach
        // it instead of hanging the caller.
        let accept = self.accept_thread.take();
        let done = self.done.lock().ok();
        if let (Some(accept), Some(done)) = (accept, done) {
            if done.recv_timeout(STOP_JOIN_TIMEOUT).is_ok() {
                let _ = accept.join();
            }
        }
        let _ = std::fs::remove_file(&self.token_path);
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        if !self.shared.stopping.load(Ordering::SeqCst) {
            self.shared.stopping.store(true, Ordering::SeqCst);
            dial_dummy(&self.shared.pipe_name);
            self.accept_thread.take(); // detached; sees the flag and exits
        }
        // The token file is removed only by an explicit `stop`.
    }
}

/// The accept loop: owns one pending pipe instance at a time, hands every
/// accepted connection to a fresh thread, immediately creates the next
/// instance so several clients can queue up. Signals `done` when it exits.
fn accept_loop(pending: SendHandle, shared: &Arc<Shared>) {
    let mut pending = pending.into_raw();
    loop {
        if shared.stopping.load(Ordering::SeqCst) {
            close_pipe(pending);
            break;
        }
        // SAFETY: `pending` is a valid synchronous pipe handle; the call
        // blocks until a client connects (or fails fast when one already
        // has, reported as ERROR_PIPE_CONNECTED).
        let connected = match unsafe { ConnectNamedPipe(pending, None) } {
            Ok(()) => true,
            Err(e) if e.code() == HRESULT::from_win32(ERROR_PIPE_CONNECTED.0) => true,
            Err(_) => false,
        };
        if !connected {
            // The client vanished before answering; disconnect and re-arm
            // this instance.
            // SAFETY: the instance is owned by this loop.
            unsafe {
                let _ = DisconnectNamedPipe(pending);
            }
            continue;
        }
        if shared.stopping.load(Ordering::SeqCst) {
            // `stop` dialled a dummy client to wake us up.
            close_pipe(pending);
            break;
        }
        // Hand the accepted instance to a fresh thread and immediately arm
        // the next one, so several clients can be served at once.
        let connection = SendHandle(pending);
        let next = create_pipe_instance_again(&shared.pipe_name);
        let thread_shared = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("turtle-tty-ipc-conn".into())
            .spawn(move || connection_loop(connection, &thread_shared));
        if let Err(err) = spawned {
            eprintln!("turtle-tty-ipc: cannot spawn a connection thread: {err}");
            // SAFETY: the connection was accepted but nobody will serve it.
            close_pipe(pending);
        }
        if next.is_invalid() {
            // No instances left (shutdown in progress): stop accepting.
            shared.stopping.store(true, Ordering::SeqCst);
            break;
        }
        pending = next;
    }
    shared.done.send(()).ok();
}

/// Closes a pipe instance owned by this thread.
fn close_pipe(handle: HANDLE) {
    // SAFETY: the caller owns `handle` and no longer uses it.
    unsafe {
        let _ = DisconnectNamedPipe(handle);
        let _ = CloseHandle(handle);
    }
}

/// Serves one client until it disconnects (or sends a malformed frame).
fn connection_loop(handle: SendHandle, shared: &Shared) {
    let handle = handle.into_raw();
    while let Ok(frame) = read_frame(handle) {
        let envelope: Envelope = match serde_json::from_slice(&frame) {
            Ok(envelope) => envelope,
            Err(_) => {
                // Not even valid JSON — answer once, then hang up.
                let _ = write_frame(
                    handle,
                    &Response::err(&crate::IpcError::bad_request(
                        "the request is not a valid JSON envelope",
                    )),
                );
                break;
            }
        };
        if !constant_time_eq(envelope.token.as_bytes(), shared.token.as_bytes()) {
            let _ = write_frame(
                handle,
                &Response::err(&crate::IpcError::denied(
                    "the request does not carry the current IPC token (start turtle-tty again)",
                )),
            );
            break;
        }
        let response = if let Request::Wait {
            session,
            pattern,
            scrollback,
            timeout_ms,
            absent,
        } = &envelope.request
        {
            match crate::dispatch::poll_captures(
                session,
                pattern,
                *scrollback,
                *timeout_ms,
                *absent,
                |opts| {
                    if shared.stopping.load(Ordering::Acquire) {
                        return Err(crate::IpcError::not_running("the GUI is shutting down"));
                    }
                    let mut backend = shared
                        .backend
                        .lock()
                        .map_err(|_| crate::IpcError::internal("backend unavailable"))?;
                    backend.capture(session, opts)
                },
            ) {
                Ok(capture) => Response::ok(capture),
                Err(e) => Response::err(&e),
            }
        } else {
            let Ok(mut backend) = shared.backend.lock() else {
                break;
            };
            handle_request(backend.as_mut(), &envelope.request)
        };
        if write_frame(handle, &response).is_err() {
            break;
        }
        if matches!(envelope.request, Request::Quit) {
            // One quit per connection; keep the pipe clean for the answer
            // the caller already has.
            break;
        }
    }
    // SAFETY: `handle` is the connection this thread owns.
    unsafe {
        let _ = FlushFileBuffers(handle);
        let _ = DisconnectNamedPipe(handle);
        let _ = CloseHandle(handle);
    }
}

/// Dials the pipe and closes the connection immediately, purely to unblock
/// the accept loop during shutdown.
fn dial_dummy(pipe_name: &str) {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_MODE, OPEN_EXISTING};

    let wide = crate::pipe::wide_string(pipe_name);
    // SAFETY: `wide` is NUL-terminated; the handle (if any) is closed here.
    unsafe {
        if let Ok(handle) = CreateFileW(
            PCWSTR::from_raw(wide.as_ptr()),
            (GENERIC_READ | GENERIC_WRITE).0,
            FILE_SHARE_MODE(0),
            None,
            OPEN_EXISTING,
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        ) {
            let _ = CloseHandle(handle);
        }
    }
}

/// One length-prefixed frame from the (blocking, byte-mode) pipe.
fn read_frame(handle: HANDLE) -> Result<Vec<u8>, ()> {
    let mut len_bytes = [0u8; 4];
    read_exact(handle, &mut len_bytes)?;
    let len = u32::from_le_bytes(len_bytes);
    if len > MAX_FRAME {
        return Err(());
    }
    let mut buf = vec![0u8; len as usize];
    read_exact(handle, &mut buf)?;
    Ok(buf)
}

fn read_exact(handle: HANDLE, mut buf: &mut [u8]) -> Result<(), ()> {
    while !buf.is_empty() {
        let mut read = 0u32;
        // SAFETY: `buf` is a valid slice for the duration of the call; the
        // pipe handle is synchronous, so this blocks until data arrives.
        let ok = unsafe { ReadFile(handle, Some(&mut buf), Some(&mut read), None) };
        if ok.is_err() || read == 0 {
            return Err(()); // disconnected or broken pipe
        }
        let (_, rest) = buf.split_at_mut(read as usize);
        buf = rest;
    }
    Ok(())
}

fn write_frame(handle: HANDLE, response: &Response) -> Result<(), ()> {
    let body = serde_json::to_vec(response).map_err(|_| ())?;
    let len = (body.len() as u32).to_le_bytes();
    write_all(handle, &len)?;
    write_all(handle, &body)
}

fn write_all(handle: HANDLE, mut buf: &[u8]) -> Result<(), ()> {
    while !buf.is_empty() {
        let mut written = 0u32;
        // SAFETY: `buf` is a valid slice; synchronous pipe handle.
        let ok = unsafe { WriteFile(handle, Some(buf), Some(&mut written), None) };
        if ok.is_err() || written == 0 {
            return Err(());
        }
        buf = buf.split_at(written as usize).1;
    }
    Ok(())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn last_error_code() -> u32 {
    // SAFETY: GetLastError is valid right after a failing Win32 call on
    // this thread.
    unsafe { GetLastError() }.0
}
