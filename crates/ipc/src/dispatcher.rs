//! [`UiDispatcher`] + [`UiBackend`] — how a GUI hosts the IPC server
//! without exposing its state to other threads.
//!
//! # The shape
//!
//! The GUI owns its state `T` on the UI thread only. The IPC server runs
//! on its own threads, so every backend call must hop to the UI thread.
//! Instead of making the GUI implement [`Backend`](crate::Backend) with
//! seven methods, the GUI writes **one** function
//!
//! ```ignore
//! fn handle(state: &mut AppState, request: putty_ipc::Request)
//!     -> Result<putty_ipc::Response, putty_ipc::IpcError> { ... }
//! ```
//!
//! [`UiDispatcher`] moves a closure onto the UI thread (queue +
//! `PostMessageW`), runs it against `T` inside the WndProc, and brings the
//! result back through a oneshot channel. [`UiBackend`] implements
//! `Backend` by turning every trait method into a `Request` and dispatching
//! it through the shared dispatcher, so the server's request handling and
//! the GUI's handler see exactly the same schema.
//!
//! # Wiring, step by step
//!
//! 1. Add a field to the window struct:
//!    `dispatcher: Arc<UiDispatcher<AppState>>`.
//! 2. After `CreateWindowExW` (so the `HWND` is real), build the backend:
//!
//!    ```ignore
//!    let (backend, dispatcher) =
//!        putty_ipc::UiBackend::new(hwnd, Arc::new(handle));
//!    // store `dispatcher` in the window struct
//!    ```
//!
//! 3. Start the server once, e.g. right before the message loop:
//!    `let server = putty_ipc::IpcServer::start(Box::new(backend))?;`
//!    Keep the `IpcServer` value alive (e.g. in `main`); it is the running
//!    service. Its threads never touch the UI thread directly — only via
//!    the dispatcher.
//! 4. In the WndProc, handle the wake-up message by draining the queue:
//!
//!    ```ignore
//!    if msg == putty_ipc::WAKE_MESSAGE {   // WM_APP + 1
//!        dispatcher.pump(state);           // runs every queued backend call
//!        return 0;
//!    }
//!    ```
//!
//!    Pick the constant up from [`WAKE_MESSAGE`], do not hard-code it.
//! 5. On exit: `server.stop()` (deletes the token file and unblocks the
//!    accept thread) *before* destroying the window, so pending calls
//!    cannot fire into a dead WndProc.
//!
//! If a backend call takes longer than 10 s on the UI thread, the CLI
//! caller gets an `IpcError::Timeout` — keep `handle` short, exactly like
//! a WndProc should be.

use std::collections::VecDeque;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::capture::CaptureOptions;
use crate::schema::{
    CaptureData, CaptureResult, IpcError, OpenResult, Request, Response, SendInput, SessionInfo,
    ThemeInfo,
};
use crate::Backend;

/// The message the dispatcher posts to wake the WndProc: `WM_APP + 1`.
pub const WAKE_MESSAGE: u32 = WM_APP + 1;

/// How long a dispatched call may wait for the UI thread.
const DISPATCH_TIMEOUT: Duration = Duration::from_secs(10);

/// A raw `HWND` that may be shared with other threads. The value is only
/// ever passed to `PostMessageW`, which the OS synchronises; the window
/// itself is not dereferenced.
#[derive(Clone, Copy)]
struct SendHwnd(HWND);
// SAFETY: an HWND is an opaque process-wide handle value; posting to it is
// thread-safe by Win32 contract.
unsafe impl Send for SendHwnd {}
unsafe impl Sync for SendHwnd {}

/// Moves closures onto the UI thread that owns `T`.
///
/// * `call` (any thread): enqueue a closure, post [`WAKE_MESSAGE`], block
///   until the WndProc ran it (bounded by 10 s, then `IpcError::Timeout`).
/// * `pump` (UI thread, from the WndProc): run every queued closure
///   against `T`.
pub struct UiDispatcher<T: 'static> {
    hwnd: SendHwnd,
    queue: Mutex<VecDeque<Box<dyn FnOnce(&mut T) + Send>>>,
}

impl<T: 'static> UiDispatcher<T> {
    /// Registers the window that will drain the queue.
    pub fn new(hwnd: HWND) -> UiDispatcher<T> {
        UiDispatcher { hwnd: SendHwnd(hwnd), queue: Mutex::new(VecDeque::new()) }
    }

    /// The wake-up message: `WM_APP + 1`. The WndProc compares incoming
    /// messages against this and calls [`pump`](Self::pump).
    pub fn wake_message() -> u32 {
        WAKE_MESSAGE
    }

    /// Enqueues `f` and waits for the UI thread to run it. Fails with
    /// `IpcError::Timeout` when the WndProc does not answer within 10 s
    /// (window closed, message loop stalled, or `pump` never wired up).
    pub fn call<R: Send + 'static>(
        &self,
        f: Box<dyn FnOnce(&mut T) -> R + Send>,
    ) -> Result<R, IpcError> {
        let (tx, rx) = mpsc::channel();
        self.push(Box::new(move |state: &mut T| {
            // If nobody waits for the answer any more, dropping it is fine.
            let _ = tx.send(f(state));
        }));
        rx.recv_timeout(DISPATCH_TIMEOUT).map_err(|_| {
            IpcError::timeout("the putty-rs UI thread did not answer within 10 s")
        })
    }

    /// Runs every queued closure against `target`. Call from the WndProc
    /// when [`WAKE_MESSAGE`] arrives (and optionally before, to catch up).
    pub fn pump(&self, target: &mut T) {
        let jobs: VecDeque<Box<dyn FnOnce(&mut T) + Send>> =
            match self.queue.lock() {
                Ok(mut queue) => std::mem::take(&mut *queue),
                Err(_) => return, // a panicked call-site; nothing to drain
            };
        for job in jobs {
            job(target);
        }
    }

    fn push(&self, job: Box<dyn FnOnce(&mut T) + Send>) {
        let post = match self.queue.lock() {
            Ok(mut queue) => {
                queue.push_back(job);
                true
            }
            Err(_) => false,
        };
        if post {
            // Wake the message loop. Failure (window already gone) is fine:
            // the caller's `call` times out and reports it.
            // SAFETY: `hwnd` is the registered window handle; the parameters
            // carry no data beyond the message id.
            unsafe {
                let _ = PostMessageW(
                    Some(self.hwnd.0),
                    WAKE_MESSAGE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}

/// The one function a GUI writes: map a validated request to a response,
/// touching the UI-owned state freely. It must stay fast (it *is* the
/// WndProc's workload). `Sync` is required because the server threads only
/// hold the `Arc` while enqueuing.
pub type UiHandler<T> = Arc<dyn Fn(&mut T, Request) -> Result<Response, IpcError> + Send + Sync>;

/// A [`Backend`](crate::Backend) that lives on the UI thread: every call is
/// dispatched to the GUI's [`UiHandler`] via [`UiDispatcher`]. Hand the
/// `UiBackend` to [`IpcServer::start`](crate::IpcServer::start) and keep the
/// dispatcher for the WndProc (`new` returns both; `dispatcher()` exposes
/// the same one later).
pub struct UiBackend<T: 'static> {
    dispatcher: Arc<UiDispatcher<T>>,
    handler: UiHandler<T>,
}

impl<T: 'static> UiBackend<T> {
    /// Builds the backend and its dispatcher. `handler` is the GUI's
    /// request-to-response function (see the module documentation for the
    /// full wiring recipe).
    pub fn new(hwnd: HWND, handler: UiHandler<T>) -> (UiBackend<T>, Arc<UiDispatcher<T>>) {
        let dispatcher = Arc::new(UiDispatcher::new(hwnd));
        let backend = UiBackend { dispatcher: dispatcher.clone(), handler };
        (backend, dispatcher)
    }

    /// Builds another backend on an existing dispatcher (rarely needed:
    /// e.g. a second server or tests).
    pub fn with_dispatcher(
        dispatcher: Arc<UiDispatcher<T>>,
        handler: UiHandler<T>,
    ) -> UiBackend<T> {
        UiBackend { dispatcher, handler }
    }

    /// The dispatcher this backend dispatches through (for the WndProc).
    pub fn dispatcher(&self) -> Arc<UiDispatcher<T>> {
        self.dispatcher.clone()
    }

    fn dispatch(&self, request: Request) -> Result<Response, IpcError> {
        let handler = self.handler.clone();
        self.dispatcher.call(Box::new(move |state: &mut T| {
            handler(state, request).unwrap_or_else(|e| Response::err(&e))
        }))
    }

    fn typed<R: serde::de::DeserializeOwned>(&self, request: Request) -> Result<R, IpcError> {
        self.dispatch(request)?.into_typed()
    }
}

impl<T: 'static> Backend for UiBackend<T> {
    fn sessions(&mut self) -> Result<Vec<SessionInfo>, IpcError> {
        Ok(self.typed::<crate::schema::SessionsResult>(Request::Sessions)?.sessions)
    }

    fn open(
        &mut self,
        profile: &str,
        cols: Option<u16>,
        rows: Option<u16>,
    ) -> Result<SessionInfo, IpcError> {
        let session = self
            .typed::<OpenResult>(Request::Open { profile: profile.to_string(), cols, rows })?
            .session;
        Ok(session)
    }

    fn capture(&mut self, session: &str, opts: &CaptureOptions) -> Result<CaptureData, IpcError> {
        let result = self.typed::<CaptureResult>(Request::Capture {
            session: session.to_string(),
            scrollback: opts.scrollback,
            last_command: opts.last_command,
            format: opts.format,
            trailing_blank_rows: opts.trailing_blank_rows,
        })?;
        Ok(result.into_data())
    }

    fn send(&mut self, session: &str, input: &SendInput) -> Result<(), IpcError> {
        let keys = input.keys.iter().map(|k| k.to_notation()).collect();
        self.dispatch(Request::Send {
            session: session.to_string(),
            text: input.text.clone(),
            keys: Some(keys),
            enter: input.enter,
        })?.into_result()?;
        Ok(())
    }

    fn resize(&mut self, session: &str, cols: u16, rows: u16) -> Result<(), IpcError> {
        self.dispatch(Request::Resize {
            session: session.to_string(),
            cols,
            rows,
        })?.into_result()?;
        Ok(())
    }

    fn close(&mut self, session: &str) -> Result<(), IpcError> {
        self.dispatch(Request::Close { session: session.to_string() })?.into_result()?;
        Ok(())
    }

    fn set_theme(&mut self, name: Option<&str>) -> Result<ThemeInfo, IpcError> {
        self.typed::<ThemeInfo>(Request::SetTheme { name: name.map(str::to_string) })
    }

    fn reload_config(&mut self) -> Result<(), IpcError> {
        self.dispatch(Request::ReloadConfig)?.into_result()?;
        Ok(())
    }

    fn quit(&mut self) {
        // Fire-and-forget from the GUI's point of view: if the dispatch
        // fails the GUI is going away anyway.
        let _ = self.dispatch(Request::Quit);
    }
}
