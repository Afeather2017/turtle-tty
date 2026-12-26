//! Local shell sessions backed by a Windows console host (conhost).
//!
//! [`ConPty::spawn`] starts `spec.program` under a headless console and hands
//! it out as a [`Session`] of three independent halves:
//!
//! * the [`Reader`](crate::Reader) blocks in `ReadFile` on the output pipe;
//! * the [`Writer`](crate::Writer) feeds a bounded queue that a dedicated
//!   thread drains into the input pipe;
//! * the [`Control`](crate::Control) owns the console host process, the job
//!   object and the resize/exit machinery.
//!
//! # Two transports, chosen once per process
//!
//! The preferred transport is the Windows pseudoconsole API
//! (`CreatePseudoConsole` + `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE`, resize via
//! `ResizePseudoConsole`, optional `PSEUDOCONSOLE_WIN32_INPUT_MODE`): see
//! [`spawn_standard`]. On the reference machine for this project (Windows 10,
//! build 19044, inbox `conhost.exe` 10.0.19041.1) that transport is broken at
//! the OS level — *every* child dies during console initialization with
//! `STATUS_DLL_INIT_FAILED` (0xC0000142), no matter how it is spawned:
//! verified with this crate and with independent `ctypes` scripts, from
//! console-attached and fully detached parents, with and without the handle
//! list, `CREATE_SUSPENDED`+job, environment overrides and std-handle
//! inheritance mitigations (35 orphaned `conhost.exe --headless` processes
//! from dead sessions were also ruled out as the cause). The same script
//! proved that the legacy headless-conhost launch *does* work on the machine,
//! so [`ConPty::spawn`] runs a one-time canary (a `cmd /c exit 0` through the
//! standard transport) and pins the process to
//!
//! * [`Mode::Standard`] — pseudoconsole API, used when it works;
//! * [`Mode::Legacy`] — `conhost.exe --headless --width W --height H --
//!   <client command line>` with a per-child standard handle list. The
//!   parent keeps its original input and output while tabs launch. conhost renders the
//!   client's console as a VT stream onto its stdout pipe and reads VT/text
//!   input from its stdin pipe, which is exactly the byte-stream contract of
//!   this crate. Resizes are emitted as the `CSI 8 ; rows ; cols t` sequence
//!   on the input pipe, which the inbox conhost understands. Limitations of
//!   the legacy transport, all machine-induced: `SpawnSpec::win32_input_mode`
//!   is ignored (input is plain UTF-8/VT), and the exit code is taken from
//!   the client process when a watcher catches it (polling the process table
//!   for conhost's child), otherwise from conhost itself (which exits 0).
//!
//! Both transports give the same teardown guarantees.
//!
//! # Session teardown guarantees
//!
//! The spawned process is created `CREATE_SUSPENDED`, assigned to a job
//! object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` and only then resumed, so
//! nothing it spawns can outlive the session either (the legacy transport's
//! client is spawned by conhost *inside* the job and inherits membership).
//! `Control::terminate` and the `Control` half being dropped both
//! `TerminateJobObject` the job and close the pseudoconsole (standard mode);
//! the console host then closes its end of the output pipe, which unblocks a
//! reader sitting in `ReadFile` with a clean `Ok(0)` EOF. The whole child
//! tree is therefore gone once the `Session` (or at least its `control` box)
//! is dropped — the GUI may move the `reader` box to its reader thread and
//! drop the rest independently.
//!
//! # ConPTY flags (standard transport)
//!
//! * `PSEUDOCONSOLE_INHERIT_CURSOR` (0x1) is never used. It makes conhost
//!   synchronously round-trip the initial cursor position, and a fresh
//!   session has no meaningful cursor to inherit.
//! * `PSEUDOCONSOLE_RESIZE_QUIRK` (0x2): empirical finding on 19044 (probe:
//!   `cargo test -p putty-transport --test conpty resize_quirk_probe --
//!   --ignored`) — the inbox conhost emits a full re-render of the visible
//!   viewport after every resize **with or without** this flag; the flag
//!   changes nothing observable here, so the emulator must be prepared for a
//!   full-screen repaint after each resize regardless. We never set it.
//! * `PSEUDOCONSOLE_WIN32_INPUT_MODE` (0x4): applied when
//!   [`SpawnSpec::win32_input_mode`] is set and
//!   [`win32_input_mode_supported`](crate::win32_input_mode_supported) says
//!   the inbox conhost parses the `CSI Vk;Sc;Uc;Kd;Cs;Rc_` sequences (build
//!   19041+; the answer on 19044 could not be validated end-to-end because
//!   the standard transport is broken on this machine — see above — so the
//!   CLI should keep plain UTF-8 input as the input path here).

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io;
use std::mem;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use windows::core::{Error as WinError, BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, SetHandleInformation, ERROR_BROKEN_PIPE, ERROR_NO_DATA,
    HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, STILL_ACTIVE, WAIT_OBJECT_0,
};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows::Win32::System::Console::{
    ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole, COORD, HPCON,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
    TH32CS_SNAPPROCESS,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, OpenProcess, WaitForSingleObject,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, ResumeThread,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess, UpdateProcThreadAttribute,
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
};

use crate::win32;
use crate::{Control, ExitStatus, Reader, Session, SpawnSpec, Writer};

/// `PSEUDOCONSOLE_WIN32_INPUT_MODE` — win32-input-mode sequences on stdin
/// (standard transport only).
const PSEUDOCONSOLE_WIN32_INPUT_MODE: u32 = 0x4;

/// Grid width used when `SpawnSpec.cols` is 0 (PuTTY's default).
const DEFAULT_COLS: u16 = 80;
/// Grid height used when `SpawnSpec.rows` is 0 (PuTTY's default).
const DEFAULT_ROWS: u16 = 24;
/// Number of attributes in the standard transport's thread attribute list.
const ATTR_COUNT: u32 = 2;
/// Exit code reported for processes killed by [`Control::terminate`] or by
/// dropping the session.
const TERMINATED_EXIT_CODE: u32 = 1;
/// How long the legacy watcher looks for conhost's client process.
const CLIENT_WATCH_SECS: u64 = 10;

/// Which transport [`ConPty::spawn`] uses in this process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// The pseudoconsole API (`CreatePseudoConsole`).
    Standard,
    /// The legacy headless-conhost launch.
    Legacy,
}

/// The marker the transport probe looks for in the pseudoconsole's output.
const PROBE_MARKER: &str = "putty-rs-conpty-probe";

/// The chosen transport, decided once by probing the standard one.
///
/// The standard transport is accepted only if a real round trip works: the
/// client must exit with code 0 in time *and* its output must come back
/// through the pseudoconsole's output pipe. Checking the exit code alone is
/// not enough — on some systems a client spawned with
/// `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` exits cleanly but never attaches to
/// the pseudoconsole, so nothing ever reaches the pipe.
fn transport_mode() -> Mode {
    static MODE: std::sync::OnceLock<Mode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| {
        let mut spec = SpawnSpec {
            program: OsStr::new("cmd.exe").to_owned(),
            args: vec![OsStr::new("/c").to_owned(), OsString::from(format!("echo {PROBE_MARKER}"))],
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            ..SpawnSpec::default()
        };
        spec.win32_input_mode = false;
        let ok = match spawn_standard(&spec, 0, false) {
            // The client could not even be spawned.
            Err(_) => false,
            Ok(mut session) => {
                let exited_cleanly =
                    matches!(session.control.wait_exit(4000), Some(ExitStatus::Code(0)));
                let echoed = exited_cleanly
                    && read_for(&mut session.reader, 1500).windows(PROBE_MARKER.len()).any(
                        |w| w == PROBE_MARKER.as_bytes(),
                    );
                session.control.terminate();
                echoed
            }
        };
        if ok { Mode::Standard } else { Mode::Legacy }
    })
}

/// Reads from `reader` for at most `ms`, on a helper thread, and returns
/// whatever arrived (empty on a timeout or end of stream). `reader` is left
/// unusable afterwards; the session it belongs to is being torn down.
fn read_for(reader: &mut Box<dyn Reader>, ms: u64) -> Vec<u8> {
    struct Finished;
    impl Reader for Finished {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
    }
    let reader = mem::replace(reader, Box::new(Finished));
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut got = Vec::new();
        let mut buf = [0u8; 4096];
        while got.len() < 64 * 1024 {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => got.extend_from_slice(&buf[..n]),
            }
        }
        let _ = tx.send(got);
    });
    rx.recv_timeout(std::time::Duration::from_millis(ms)).unwrap_or_default()
}

/// Spawns local programs under a Windows console.
pub struct ConPty;

impl ConPty {
    /// Starts `spec` under a headless console and returns the session.
    ///
    /// The program is resolved the way `CreateProcessW` resolves a command
    /// line (application directory, current directory, system directories,
    /// Windows directory, `PATH`); bare names also try the `%PATHEXT%`
    /// extensions, and `.cmd`/`.bat` files are run through `cmd.exe /c`.
    /// `spec.cols`/`rows` of 0 mean 80x24.
    ///
    /// The transport (pseudoconsole API or legacy headless conhost, see the
    /// module docs) is picked once per process with a canary spawn.
    pub fn spawn(spec: &SpawnSpec) -> io::Result<Session> {
        match transport_mode() {
            Mode::Standard => {
                let flags = if spec.win32_input_mode
                    && crate::input::win32_input_mode_supported()
                {
                    PSEUDOCONSOLE_WIN32_INPUT_MODE
                } else {
                    0
                };
                spawn_standard(spec, flags, false)
            }
            Mode::Legacy => spawn_legacy(spec),
        }
    }

    /// Forces the standard pseudoconsole transport with exact ConPTY flags
    /// (used by the behaviour probes in the test suite; not part of the
    /// stable API).
    #[doc(hidden)]
    pub fn spawn_with_flags(spec: &SpawnSpec, conpty_flags: u32) -> io::Result<Session> {
        spawn_standard(spec, conpty_flags, false)
    }
}

/// Maps a `windows`-crate error (an HRESULT) to an `io::Error`, recovering
/// the Win32 error code from `HRESULT_FROM_WIN32`-style failures so that the
/// message text and `ErrorKind` match the original API error.
fn win_to_io(e: WinError) -> io::Error {
    io::Error::from_raw_os_error(win32_code(&e) as i32)
}

/// The Win32 error code of a `windows`-crate error, or the raw HRESULT.
fn win32_code(e: &WinError) -> u32 {
    let raw = e.code().0 as u32;
    if raw & 0xFFFF_0000 == 0x8007_0000 {
        raw & 0xFFFF // HRESULT_FROM_WIN32: the low 16 bits are the Win32 code.
    } else {
        raw
    }
}

/// True when the error means the pipe's other end is gone (the session ended).
fn pipe_closed(e: &WinError) -> bool {
    let code = win32_code(e);
    code == ERROR_BROKEN_PIPE.0 || code == ERROR_NO_DATA.0
}

/// An owned Win32 HANDLE closed on drop.
///
/// SAFETY (Send): a raw Win32 handle is process-scoped, not thread-scoped;
/// moving one between threads is exactly how the reader/writer/control split
/// works.
struct RawHandle(HANDLE);

impl RawHandle {
    fn own(h: HANDLE) -> io::Result<Self> {
        if h.is_invalid() {
            return Err(io::Error::last_os_error());
        }
        Ok(RawHandle(h))
    }

    fn get(&self) -> HANDLE {
        self.0
    }

    fn close(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an owned kernel handle and this is its only
            // closer (the reader/writer only use it before their own drop).
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = HANDLE(ptr::null_mut());
        }
    }
}

impl Drop for RawHandle {
    fn drop(&mut self) {
        self.close();
    }
}

unsafe impl Send for RawHandle {}

/// Creates the session's two anonymous pipes: returns
/// `(input_read, input_write, output_read, output_write)` where the child
/// side (input read / output write) is inheritable and the parent side is
/// not.
fn make_pipes() -> io::Result<(HANDLE, HANDLE, HANDLE, HANDLE)> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: ptr::null_mut(),
        bInheritHandle: BOOL(1),
    };
    let mut in_read = HANDLE(ptr::null_mut());
    let mut in_write = HANDLE(ptr::null_mut());
    let mut out_read = HANDLE(ptr::null_mut());
    let mut out_write = HANDLE(ptr::null_mut());
    // SAFETY: plain anonymous pipe creation with valid out pointers.
    unsafe { CreatePipe(&mut in_read, &mut in_write, Some(&sa), 0) }.map_err(win_to_io)?;
    // SAFETY: as above.
    if let Err(e) = unsafe { CreatePipe(&mut out_read, &mut out_write, Some(&sa), 0) } {
        close_all([in_read, in_write, out_read, out_write]);
        return Err(win_to_io(e));
    }
    // The parent's ends must not leak into the child.
    if let Err(e) = clear_inherit(in_write).and_then(|_| clear_inherit(out_read)) {
        close_all([in_read, in_write, out_read, out_write]);
        return Err(e);
    }
    Ok((in_read, in_write, out_read, out_write))
}

fn clear_inherit(h: HANDLE) -> io::Result<()> {
    // SAFETY: valid handle; removing HANDLE_FLAG_INHERIT from the parent's
    // pipe ends is the documented ConPTY pipe setup.
    unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)) }.map_err(win_to_io)
}

fn close_all(handles: [HANDLE; 4]) {
    for h in handles {
        if !h.is_invalid() {
            // SAFETY: handles created during spawn and owned by this call.
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

/// Everything the control half owns.
struct Child {
    /// The pseudoconsole (standard transport); `None` once closed or in the
    /// legacy transport.
    pc: Mutex<Option<HPCON>>,
    job: Option<RawHandle>,
    /// Standard: the client process. Legacy: the headless conhost process.
    process: RawHandle,
    thread: RawHandle,
    /// Legacy only: the real client process spawned by conhost, caught by the
    /// watcher, with its exit code once it has exited.
    client: Arc<Mutex<Option<ClientWatch>>>,
}

/// The legacy transport's record of conhost's client process.
struct ClientWatch {
    handle: RawHandle,
}

impl Child {
    /// The exit code of the session's program: the client's code when the
    /// watcher caught it and it has exited, otherwise the spawned process's
    /// code, or `None` while it still runs.
    fn exit_code(&self) -> Option<u32> {
        {
            let client = lock_ok(self.client.lock());
            if let Some(cw) = client.as_ref() {
                let mut code = 0u32;
                // SAFETY: valid client handle with QUERY_LIMITED access.
                if unsafe { GetExitCodeProcess(cw.handle.get(), &mut code) }.is_ok() {
                    if code == STILL_ACTIVE.0 as u32 {
                        return None; // client still running: session is alive
                    }
                    return Some(code); // the client's real exit code
                }
            }
        }
        let mut code = 0u32;
        // SAFETY: valid process handle owned by `self`.
        unsafe { GetExitCodeProcess(self.process.get(), &mut code) }.ok()?;
        (code != STILL_ACTIVE.0 as u32).then_some(code)
    }

    /// Closes the pseudoconsole exactly once (standard transport). conhost
    /// exits, which closes its end of the output pipe and unblocks any reader
    /// with an `Ok(0)` EOF.
    fn close_console(&self) {
        let mut guard = lock_ok(self.pc.lock());
        if let Some(hpc) = guard.take() {
            // SAFETY: the pseudoconsole was created by `spawn` and `take`
            // makes this the only close.
            unsafe {
                ClosePseudoConsole(hpc);
            }
        }
    }

    fn kill(&self) {
        match &self.job {
            Some(job) => {
                // SAFETY: valid job handle owned by `self`; terminating an
                // already-dead job is a harmless error we ignore.
                unsafe {
                    let _ = TerminateJobObject(job.get(), TERMINATED_EXIT_CODE);
                }
            }
            None => {
                // Job setup never ran (spawn failed earlier): kill the direct
                // child, which is still suspended or starting.
                // SAFETY: valid process handle owned by `self`.
                unsafe {
                    let _ = TerminateProcess(self.process.get(), TERMINATED_EXIT_CODE);
                }
            }
        }
    }

    /// Kills the child tree and shuts the console down.
    fn terminate(&self) {
        self.kill();
        self.close_console();
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        self.terminate();
        self.job.as_mut().map(RawHandle::close);
        self.process.close();
        self.thread.close();
    }
}

/// Blocking read half: the output pipe of the console host.
struct ConPtyReader {
    handle: RawHandle,
    /// Set while a thread sits inside `ReadFile`, so that a `drop` from
    /// another thread knows closing the handle would be undefined behaviour.
    in_flight: AtomicBool,
}

impl Reader for ConPtyReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.in_flight.store(true, Ordering::SeqCst);
        let mut got = 0u32;
        // SAFETY: the output pipe handle is owned by this reader; the read is
        // synchronous (no OVERLAPPED) and blocks until data, EOF, or the
        // session teardown described in the module docs.
        let r = unsafe { ReadFile(self.handle.get(), Some(buf), Some(&mut got), None) };
        self.in_flight.store(false, Ordering::SeqCst);
        match r {
            Ok(()) => Ok(got as usize),
            Err(e) if pipe_closed(&e) => Ok(0),
            Err(e) => Err(win_to_io(e)),
        }
    }
}

impl Drop for ConPtyReader {
    fn drop(&mut self) {
        if !self.in_flight.load(Ordering::SeqCst) {
            self.handle.close();
        } else {
            // A read is in flight on another thread while this drop runs
            // (the reader box was dropped while the reader thread still used
            // it). Closing the HANDLE now is undefined behaviour, so the
            // handle is deliberately left open: the blocked `ReadFile`
            // returns `Ok(0)` as soon as conhost exits (the job is killed by
            // terminate/drop) and the OS reclaims the handle at process
            // exit. One descriptor per misused session, nothing else.
        }
    }
}

/// Bounded queue between `Writer::write_all` and the writer thread.
///
/// Overflow policy: `write_all` **blocks only until there is room**
/// (backpressure, never unbounded growth). The queue holds up to
/// [`QUEUE_LIMIT_BYTES`]; writes fail once the session is closed or the
/// writer thread hit an error.
const QUEUE_LIMIT_BYTES: usize = 256 * 1024;
/// Individual chunks queued by `write_all`.
const WRITE_CHUNK: usize = 8 * 1024;

struct Queue {
    state: Mutex<QueueState>,
    /// Notifies `push` when room frees up.
    room: Condvar,
    /// Notifies the writer thread when a chunk arrives.
    work: Condvar,
}

struct QueueState {
    items: VecDeque<Vec<u8>>,
    bytes: usize,
    closed: bool,
    error: Option<String>,
}

impl Queue {
    fn new() -> Self {
        Queue {
            state: Mutex::new(QueueState {
                items: VecDeque::new(),
                bytes: 0,
                closed: false,
                error: None,
            }),
            room: Condvar::new(),
            work: Condvar::new(),
        }
    }

    fn push(&self, data: Vec<u8>) -> io::Result<()> {
        let mut st = lock_ok(self.state.lock());
        while st.bytes >= QUEUE_LIMIT_BYTES && !st.closed && st.error.is_none() {
            st = lock_ok(self.room.wait(st));
        }
        if let Some(err) = &st.error {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, err.clone()));
        }
        if st.closed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "the session has been closed",
            ));
        }
        st.bytes += data.len();
        st.items.push_back(data);
        self.work.notify_one();
        Ok(())
    }

    fn pop(&self) -> Option<Vec<u8>> {
        let mut st = lock_ok(self.state.lock());
        loop {
            if let Some(chunk) = st.items.pop_front() {
                st.bytes -= chunk.len();
                self.room.notify_one();
                return Some(chunk);
            }
            if st.closed || st.error.is_some() {
                return None;
            }
            st = lock_ok(self.work.wait(st));
        }
    }

    /// The writer thread hit an unrecoverable error: wake everything and make
    /// further writes (and pending chunks) fail.
    fn fail(&self, err: String) {
        let mut st = lock_ok(self.state.lock());
        if st.error.is_none() {
            st.error = Some(err);
        }
        st.closed = true;
        self.room.notify_all();
        self.work.notify_all();
    }

    /// Normal shutdown on `Writer` drop: stop accepting, wake everything.
    /// The thread drains what is already queued and exits when the pipe
    /// breaks (conhost is dying) or the queue empties.
    fn shutdown(&self) {
        let mut st = lock_ok(self.state.lock());
        st.closed = true;
        self.room.notify_all();
        self.work.notify_all();
    }
}

/// Buffered write half: a bounded queue drained by a dedicated thread that
/// owns the input pipe, so `write_all` returns promptly.
struct ConPtyWriter {
    queue: Arc<Queue>,
}

impl ConPtyWriter {
    fn start(handle: RawHandle, queue: Arc<Queue>) -> Self {
        let q = Arc::clone(&queue);
        // On spawn failure the closure (and with it the pipe handle) is
        // dropped, so nothing leaks.
        let _ = std::thread::Builder::new()
            .name("putty-conpty-writer".into())
            .spawn(move || writer_loop(handle, q));
        ConPtyWriter { queue }
    }
}

fn writer_loop(handle: RawHandle, queue: Arc<Queue>) {
    while let Some(chunk) = queue.pop() {
        let mut done = 0usize;
        while done < chunk.len() {
            let mut wrote = 0u32;
            // SAFETY: the input pipe handle is owned by this thread; the
            // write is synchronous and blocks only until the OS accepts the
            // bytes into the pipe.
            match unsafe { WriteFile(handle.get(), Some(&chunk[done..]), Some(&mut wrote), None) } {
                Ok(()) if wrote > 0 => done += wrote as usize,
                Ok(()) => {
                    queue.fail("write to the session input returned 0 bytes".into());
                    return;
                }
                Err(e) if pipe_closed(&e) => return, // session ended: normal
                Err(e) => {
                    queue.fail(win_to_io(e).to_string());
                    return;
                }
            }
        }
    }
    // `handle` is dropped here, closing the input pipe.
}

impl Writer for ConPtyWriter {
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        for chunk in buf.chunks(WRITE_CHUNK) {
            self.queue.push(chunk.to_vec())?;
        }
        Ok(())
    }
}

impl Drop for ConPtyWriter {
    fn drop(&mut self) {
        self.queue.shutdown();
    }
}

/// Control half: console + job + process handles.
struct ConPtyControl {
    child: Child,
    /// Legacy transport: the input queue, so `resize` can emit the
    /// `CSI 8 ; rows ; cols t` sequence in order with user input.
    legacy_resize: Option<Arc<Queue>>,
}

impl Control for ConPtyControl {
    fn resize(&mut self, cols: u16, rows: u16) -> io::Result<()> {
        if cols == 0 || rows == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "terminal size must be non-zero",
            ));
        }
        match &self.legacy_resize {
            Some(queue) => {
                // The inbox conhost applies `CSI 8 ; rows ; cols t` to its
                // own console buffer; going through the queue keeps it
                // ordered with user input.
                let mut seq = String::with_capacity(16);
                use std::fmt::Write as _;
                let _ = write!(seq, "\x1b[8;{rows};{cols}t");
                queue.push(seq.into_bytes())
            }
            None => {
                let pc = lock_ok(self.child.pc.lock());
                match *pc {
                    Some(hpc) => {
                        // SAFETY: valid pseudoconsole owned by the session.
                        unsafe {
                            ResizePseudoConsole(
                                hpc,
                                COORD {
                                    X: cols as i16,
                                    Y: rows as i16,
                                },
                            )
                        }
                        .map_err(win_to_io)
                    }
                    None => Ok(()), // session already terminated
                }
            }
        }
    }

    fn exit_status(&self) -> Option<ExitStatus> {
        self.child.exit_code().map(ExitStatus::Code)
    }

    fn wait_exit(&mut self, timeout_ms: u32) -> Option<ExitStatus> {
        // SAFETY: valid process handle owned by the session; a bounded wait
        // (INFINITE = u32::MAX is a legal `timeout_ms`).
        let w = unsafe { WaitForSingleObject(self.child.process.get(), timeout_ms) };
        if w == WAIT_OBJECT_0 {
            self.exit_status()
        } else {
            None // timed out (or the wait failed and there is nothing to say)
        }
    }

    fn terminate(&mut self) {
        self.child.terminate();
    }
}

/// Locks a `Mutex` even if it is poisoned (another thread panicked while
/// holding it — the queue/console state stays structurally valid regardless).
fn lock_ok<'a, T>(l: Result<MutexGuard<'a, T>, PoisonError<MutexGuard<'a, T>>>) -> MutexGuard<'a, T> {
    l.unwrap_or_else(PoisonError::into_inner)
}

/// A spawn resolution result: an executable image to run directly, or a
/// `.cmd`/`.bat` script that has to go through `cmd.exe /c`.
enum Resolved {
    /// Absolute path of an executable image.
    Exe(PathBuf),
    /// Absolute path of a batch script plus the `cmd.exe` to run it with.
    Script(PathBuf, PathBuf),
}

/// Builds the `lpApplicationName` (None falls back to CreateProcessW's own
/// command-line search) and the full command line for the spawn.
fn resolve_command(spec: &SpawnSpec) -> io::Result<(Option<String>, String)> {
    if spec.program.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "SpawnSpec.program is empty",
        ));
    }
    let raw = spec.program.to_string_lossy().into_owned();

    let resolved = if is_pathlike(&raw) {
        resolve_pathlike(Path::new(&spec.program))
    } else {
        resolve_bare_name(&raw)
    };

    let (appname, mut cmdline) = match resolved {
        Some(Resolved::Exe(p)) => {
            let line = win32::quote_arg(&p.to_string_lossy());
            (Some(p), line)
        }
        Some(Resolved::Script(script, cmd)) => {
            let mut line = win32::quote_arg(&cmd.to_string_lossy());
            line.push_str(" /c ");
            // Quoting the script path is safe: `cmd /c` preserves quotes when
            // the quoted segment names an executable (see `cmd /?` rule 1).
            line.push_str(&win32::quote_arg(&script.to_string_lossy()));
            (Some(cmd), line)
        }
        None => {
            // Unresolved bare name: let CreateProcessW search (and fail with
            // a file-not-found error if truly absent).
            (None, win32::quote_arg(&raw))
        }
    };

    for arg in &spec.args {
        cmdline.push(' ');
        cmdline.push_str(&win32::quote_arg(&arg.to_string_lossy()));
    }
    if cmdline.chars().count() > 32_767 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the resolved command line exceeds the 32767-character Windows limit",
        ));
    }
    Ok((appname.map(|p| p.to_string_lossy().into_owned()), cmdline))
}

/// True when the program name already points somewhere (contains a path
/// separator or a drive prefix), as opposed to a bare command name.
fn is_pathlike(raw: &str) -> bool {
    raw.contains('\\') || raw.contains('/') || Path::new(raw).components().count() > 1
}

/// True for `.cmd`/`.bat` files, which only `cmd.exe` can run.
fn is_script(p: &Path) -> bool {
    p.extension()
        .map(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
        .unwrap_or(false)
}

/// Resolves an explicit path: use it if it exists, otherwise try appending
/// `.exe` (CreateProcessW's own behaviour for extension-less names). `None`
/// means "not found" — the spawn then reports that error.
fn resolve_pathlike(p: &Path) -> Option<Resolved> {
    let found = if p.is_file() {
        Some(p.to_path_buf())
    } else if p.extension().is_none() {
        let mut with_exe = p.as_os_str().to_os_string();
        with_exe.push(".exe");
        let cand = PathBuf::from(with_exe);
        cand.is_file().then_some(cand)
    } else {
        None
    }?;
    if is_script(&found) {
        let cmd = crate::find_on_path("cmd.exe").unwrap_or_else(|| PathBuf::from("cmd.exe"));
        Some(Resolved::Script(found, cmd))
    } else {
        Some(Resolved::Exe(found))
    }
}

/// Resolves a bare command name through the search path (with `%PATHEXT%`).
fn resolve_bare_name(raw: &str) -> Option<Resolved> {
    let found = crate::find_on_path(raw)?;
    if is_script(&found) {
        let cmd = crate::find_on_path("cmd.exe").unwrap_or_else(|| PathBuf::from("cmd.exe"));
        Some(Resolved::Script(found, cmd))
    } else {
        Some(Resolved::Exe(found))
    }
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Own the aligned backing store until the last use by CreateProcessW.
struct ProcessAttributes {
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
    _storage: Vec<usize>,
}

impl ProcessAttributes {
    fn new(count: u32) -> io::Result<Self> {
        let mut bytes = 0;
        // SAFETY: a null list asks Windows to report the allocation size.
        let _ = unsafe { InitializeProcThreadAttributeList(None, count, None, &mut bytes) };
        if bytes == 0 { return Err(io::Error::other("could not size process attributes")); }
        let mut storage = vec![0usize; bytes.div_ceil(mem::size_of::<usize>())];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
        // SAFETY: the allocation owns at least the requested byte count.
        unsafe { InitializeProcThreadAttributeList(Some(list), count, None, &mut bytes) }
            .map_err(win_to_io)?;
        Ok(Self { list, _storage: storage })
    }

    fn inherit_only(&mut self, handles: &[HANDLE]) -> io::Result<()> {
        // SAFETY: both callers retain the handle array until after process creation.
        unsafe {
            UpdateProcThreadAttribute(
                self.list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                Some(handles.as_ptr().cast()), mem::size_of_val(handles), None, None,
            )
        }.map_err(win_to_io)
    }
}

impl Drop for ProcessAttributes {
    fn drop(&mut self) {
        // SAFETY: paired with successful initialization while storage is live.
        unsafe { DeleteProcThreadAttributeList(self.list) }
    }
}

/// The standard transport: `CreatePseudoConsole` + attribute list.
fn spawn_standard(spec: &SpawnSpec, conpty_flags: u32, legacy: bool) -> io::Result<Session> {
    let cols = if spec.cols == 0 { DEFAULT_COLS } else { spec.cols };
    let rows = if spec.rows == 0 { DEFAULT_ROWS } else { spec.rows };
    let size = COORD {
        X: cols as i16,
        Y: rows as i16,
    };

    let (in_read, in_write, out_read, out_write) = make_pipes()?;

    // Everything below is cleaned up on the error path by the guard
    // (pseudoconsole + the pipe ends still owned by the parent).
    let mut guard = SpawnGuard {
        hpc: None,
        handles: vec![in_read, in_write, out_read, out_write],
    };

    // SAFETY: `CreatePseudoConsole` duplicates both pipe ends into the
    // conhost process it starts; the flags are validated by conhost (the
    // win32-input-mode bit is only set when the build supports it).
    let hpc = unsafe { CreatePseudoConsole(size, in_read, out_write, conpty_flags) }
        .map_err(win_to_io)?;
    guard.hpc = Some(hpc);

    let (appname, cmdline) = resolve_command(spec)?;
    let env_block = win32::build_env_block(&spec.env)?;
    let cwd_wide = spec.cwd.as_ref().map(|p| win32::wide_z(p.as_os_str()));
    let mut cmdline_w = wide_z(&cmdline);
    let appname_w = appname.as_ref().map(|a| wide_z(a));

    let inherit = [in_read, out_write];
    let mut attrs = ProcessAttributes::new(ATTR_COUNT)?;
    let list = attrs.list;
    // SAFETY: `hpc` stays alive until after `CreateProcessW` returns. The
    // `lpValue` form is the one that makes the attribute take effect on the
    // reference machine (with the bare token the child is not attached at
    // all); see the module docs — the standard transport is only used where
    // the round-trip probe in `transport_mode` passes.
    unsafe {
        UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            Some(&hpc as *const HPCON as *const core::ffi::c_void),
            mem::size_of::<HPCON>(),
            None,
            None,
        )
    }
    .map_err(win_to_io)?;
    attrs.inherit_only(&inherit)?;

    let mut si = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW::default(),
        lpAttributeList: list,
    };
    si.StartupInfo.cb = mem::size_of::<STARTUPINFOEXW>() as u32;

    let mut pi = PROCESS_INFORMATION::default();
    let app_pcw = appname_w
        .as_ref()
        .map(|v| PCWSTR::from_raw(v.as_ptr()))
        .unwrap_or(PCWSTR::null());
    let cwd_pcw = cwd_wide
        .as_ref()
        .map(|v| PCWSTR::from_raw(v.as_ptr()))
        .unwrap_or(PCWSTR::null());
    // SAFETY: every pointer/wide buffer passed is valid and outlives the
    // call (`cmdline_w` is writable because CreateProcessW may write a NUL
    // into it); the child starts suspended so nothing runs yet.
    unsafe {
        CreateProcessW(
            app_pcw,
            Some(PWSTR::from_raw(cmdline_w.as_mut_ptr())),
            None,
            None,
            true,
            CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            Some(env_block.as_ptr() as *const core::ffi::c_void),
            cwd_pcw,
            &si.StartupInfo,
            &mut pi,
        )
    }
    .map_err(win_to_io)?;

    // The child owns its two ends now; drop the parent's copies right
    // away so that EOF on `out_read` depends only on conhost.
    // SAFETY: both handles were created above and are no longer needed.
    unsafe {
        let _ = CloseHandle(in_read);
        let _ = CloseHandle(out_write);
    }
    guard.release_handle(in_read);
    guard.release_handle(out_write);

    finish_session(guard, pi, in_write, out_read, legacy)
}

/// The legacy transport: `conhost.exe --headless -- <client command line>`
/// with stdio configured on the child only.
fn spawn_legacy(spec: &SpawnSpec) -> io::Result<Session> {
    let cols = if spec.cols == 0 { DEFAULT_COLS } else { spec.cols };
    let rows = if spec.rows == 0 { DEFAULT_ROWS } else { spec.rows };

    let conhost = system_conhost()?;
    let (appname, cmdline) = resolve_command(spec)?;
    let env_block = win32::build_env_block(&spec.env)?;
    let cwd_wide = spec.cwd.as_ref().map(|p| win32::wide_z(p.as_os_str()));

    // One command line: conhost plus the client command after `--`.
    let mut cl = win32::quote_arg(&conhost.to_string_lossy());
    {
        use std::fmt::Write as _;
        let _ = write!(cl, " --headless --width {cols} --height {rows} -- ");
    }
    cl.push_str(&cmdline);
    if cl.chars().count() > 32_767 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the resolved command line exceeds the 32767-character Windows limit",
        ));
    }
    let mut cmdline_w = wide_z(&cl);

    let (in_read, in_write, out_read, out_write) = make_pipes()?;
    let mut guard = SpawnGuard {
        hpc: None,
        handles: vec![in_read, in_write, out_read, out_write],
    };

    // Multiple tabs can launch concurrently. Never change the parent's
    // STD handles or let a sibling inherit an extra copy of these pipes.
    let inherit = [in_read, out_write];
    let mut attrs = ProcessAttributes::new(1)?;
    attrs.inherit_only(&inherit)?;
    let si = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: mem::size_of::<STARTUPINFOEXW>() as u32,
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: in_read,
            hStdOutput: out_write,
            hStdError: out_write,
            ..Default::default()
        },
        lpAttributeList: attrs.list,
    };
    let mut pi = PROCESS_INFORMATION::default();
    // SAFETY: every pointer/wide buffer passed is valid and outlives the
    // call (`cmdline_w` is writable because CreateProcessW may write a NUL
    // into it); the conhost starts suspended so nothing runs yet.
    let created = unsafe {
        CreateProcessW(
            PCWSTR::null(),
            Some(PWSTR::from_raw(cmdline_w.as_mut_ptr())),
            None,
            None,
            true,
            CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
            Some(env_block.as_ptr() as *const core::ffi::c_void),
            cwd_wide
                .as_ref()
                .map(|v| PCWSTR::from_raw(v.as_ptr()))
                .unwrap_or(PCWSTR::null()),
            &si.StartupInfo,
            &mut pi,
        )
    };
    created.map_err(win_to_io)?;

    // conhost owns its two ends now; drop the parent's copies so EOF on
    // `out_read` depends only on conhost.
    // SAFETY: both handles were created above and are no longer needed.
    unsafe {
        let _ = CloseHandle(in_read);
        let _ = CloseHandle(out_write);
    }
    guard.release_handle(in_read);
    guard.release_handle(out_write);

    let _ = appname; // resolved into the command line above
    finish_session(guard, pi, in_write, out_read, true)
}

/// Path of the inbox console host: `<system32>\conhost.exe`.
fn system_conhost() -> io::Result<PathBuf> {
    let mut buf = [0u16; 512];
    // SAFETY: valid output buffer; returns the copied length.
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n > buf.len() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "could not locate the Windows system directory",
        ));
    }
    let mut p = PathBuf::from(OsString::from_wide(&buf[..n]));
    p.push("conhost.exe");
    if p.is_file() {
        return Ok(p);
    }
    crate::find_on_path("conhost.exe")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "conhost.exe not found"))
}

/// Shared tail of both transports: job object, client watcher, session
/// assembly. Consumes the guard (all tracked handles are handed over here).
fn finish_session(
    mut guard: SpawnGuard,
    pi: PROCESS_INFORMATION,
    in_write: HANDLE,
    out_read: HANDLE,
    legacy: bool,
) -> io::Result<Session> {
    let client_slot = Arc::new(Mutex::new(None));
    let mut child = Child {
        pc: Mutex::new(None),
        job: None,
        process: RawHandle::own(pi.hProcess)?,
        thread: RawHandle::own(pi.hThread)?,
        client: Arc::clone(&client_slot),
    };

    let job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }.map_err(win_to_io)?;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: `job` is a valid job handle; the info struct matches the
    // `JobObjectExtendedLimitInformation` class exactly.
    if let Err(e) = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &limits as *const _ as *const core::ffi::c_void,
            mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    } {
        // SAFETY: `job` was created above and is not stored anywhere.
        unsafe {
            let _ = CloseHandle(job);
        }
        return Err(win_to_io(e));
    }
    // SAFETY: valid process and job handles; the process is suspended.
    if let Err(e) = unsafe { AssignProcessToJobObject(job, child.process.get()) } {
        // SAFETY: as above.
        unsafe {
            let _ = CloseHandle(job);
        }
        return Err(win_to_io(e));
    }
    child.job = Some(RawHandle::own(job)?);

    // The child cannot escape the kill-on-close job now; let it run.
    // SAFETY: valid thread handle of the suspended child.
    unsafe { ResumeThread(child.thread.get()) };

    child.pc = Mutex::new(guard.take_console());

    // Legacy transport: watch for conhost's client process so the session
    // can report the client's real exit code.
    if legacy {
        let conhost_pid = pi.dwProcessId;
        // Detached watcher: bounded by CLIENT_WATCH_SECS, fills `client_slot`.
        let _ = std::thread::Builder::new()
            .name("putty-conpty-client-watch".into())
            .spawn(move || watch_client(conhost_pid, client_slot));
    }

    guard.release_handle(out_read);
    guard.release_handle(in_write);
    let reader = ConPtyReader {
        handle: RawHandle::own(out_read)?,
        in_flight: AtomicBool::new(false),
    };
    let queue = Arc::new(Queue::new());
    let writer = ConPtyWriter::start(RawHandle::own(in_write)?, Arc::clone(&queue));

    // Legacy: kick conhost's output pipeline. The inbox conhost emits its
    // first frame only after the first input arrives; a DSR request makes it
    // flush the initial screen without injecting a keystroke (the reply is a
    // normal `CSI row ; col R` report the emulator consumes).
    if legacy {
        let _ = writer.queue.push(b"\x1b[6n".to_vec());
    }

    // Every resource the guard tracked has been handed over (console into
    // `child`, pipe ends into reader/writer), so its Drop must not run.
    mem::forget(guard);

    let legacy_resize = legacy.then(|| Arc::clone(&queue));

    Ok(Session {
        reader: Box::new(reader),
        writer: Box::new(writer),
        control: Box::new(ConPtyControl {
            child,
            legacy_resize,
        }),
    })
}

/// Polls the process table for a child of `conhost_pid` (the client that
/// conhost spawned) and records an open handle to it in `slot`.
fn watch_client(conhost_pid: u32, slot: Arc<Mutex<Option<ClientWatch>>>) {
    let deadline = std::time::Instant::now()
        + std::time::Duration::from_secs(CLIENT_WATCH_SECS);
    while std::time::Instant::now() < deadline {
        let mut found = None;
        // SAFETY: snapshot of the running process list; handle closed below.
        if let Ok(snap) = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
            let mut ent = PROCESSENTRY32W::default();
            ent.dwSize = mem::size_of::<PROCESSENTRY32W>() as u32;
            unsafe {
                if Process32FirstW(snap, &mut ent).is_ok() {
                    loop {
                        if ent.th32ParentProcessID == conhost_pid {
                            found = Some(ent.th32ProcessID);
                            break;
                        }
                        if Process32NextW(snap, &mut ent).is_err() {
                            break;
                        }
                    }
                }
                let _ = CloseHandle(snap);
            }
        }
        if let Some(pid) = found {
            // SAFETY: query + wait access on a pid reported by the process
            // table; the handle is owned by the ClientWatch and closed on drop.
            match unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    false,
                    pid,
                )
            } {
                Ok(h) => {
                    *lock_ok(slot.lock()) = Some(ClientWatch {
                        handle: RawHandle(h),
                    });
                    return;
                }
                Err(_) => return, // gone already; nothing to watch
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Error-path cleanup for everything owned between console creation and
/// `Session` construction.
struct SpawnGuard {
    hpc: Option<HPCON>,
    handles: Vec<HANDLE>,
}

impl SpawnGuard {
    fn release_handle(&mut self, h: HANDLE) {
        self.handles.retain(|x| x.0 != h.0);
    }

    fn take_console(&mut self) -> Option<HPCON> {
        self.hpc.take()
    }
}

impl Drop for SpawnGuard {
    fn drop(&mut self) {
        if let Some(hpc) = self.hpc.take() {
            // SAFETY: the pseudoconsole was created by `spawn` and has not
            // been handed to a session while the guard owns it.
            unsafe {
                ClosePseudoConsole(hpc);
            }
        }
        for h in self.handles.drain(..) {
            if !h.is_invalid() {
                // SAFETY: parent-owned pipe ends recorded at guard creation.
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
        }
    }
}
