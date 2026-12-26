//! Shared helpers for the integration tests: temporary files (kept on the
//! build drive, never C:), thread/handle accounting, deterministic bulk data.

#![allow(dead_code)]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

pub mod server;

/// A temporary directory under the build tree (`CARGO_TARGET_TMPDIR`), or
/// the system temp dir when that is not set.
pub fn temp_dir() -> tempfile::TempDir {
    let root = std::env::var_os("CARGO_TARGET_TMPDIR")
        .filter(|p| !p.is_empty())
        .map(std::path::PathBuf::from);
    match root {
        Some(root) => tempfile::tempdir_in(root).expect("temp dir under target"),
        None => tempfile::tempdir().expect("temp dir"),
    }
}

/// Polls `condition` until it is true or `timeout` passes; returns whether
/// it became true.
pub fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    condition()
}

/// Waits until `count()` is at most `expected` (threads and handles are
/// released asynchronously).
pub fn wait_count_at_most(timeout: Duration, expected: u32, mut count: impl FnMut() -> u32) -> u32 {
    let deadline = Instant::now() + timeout;
    loop {
        let now = count();
        if now <= expected || Instant::now() >= deadline {
            return now;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Set in the child process of the thread/handle leak probe, which runs a
/// single test on its own so that nothing else influences the counts.
pub const LEAK_PROBE_ENV: &str = "PUTTY_SSH_LEAK_PROBE";

/// Runs test `name` of this test binary alone in a child process with
/// [`LEAK_PROBE_ENV`] set, prints what it printed and fails if it failed.
pub fn run_alone_in_child(name: &str) {
    let exe = std::env::current_exe().expect("test binary path");
    let out = std::process::Command::new(exe)
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env(LEAK_PROBE_ENV, "1")
        .output()
        .expect("child test process");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!("{text}");
    assert!(out.status.success(), "the child probe failed");
}

/// Number of threads of this process (Toolhelp snapshot).
pub fn thread_count() -> u32 {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    let pid = std::process::id();
    // SAFETY: snapshot of all threads; the handle is closed below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }.expect("snapshot");
    let mut entry = THREADENTRY32 {
        dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    let mut count = 0u32;
    // SAFETY: `entry` is a valid THREADENTRY32 with dwSize set.
    let mut more = unsafe { Thread32First(snapshot, &mut entry) }.is_ok();
    while more {
        if entry.th32OwnerProcessID == pid {
            count += 1;
        }
        // SAFETY: same as above.
        more = unsafe { Thread32Next(snapshot, &mut entry) }.is_ok();
    }
    // SAFETY: the snapshot handle is valid and used once.
    unsafe {
        let _ = CloseHandle(snapshot);
    }
    count
}

/// Number of threads of this process whose description (name) is `name`:
/// our SSH runtime threads are called `putty-ssh`.
pub fn threads_named(name: &str) -> u32 {
    use windows::Win32::Foundation::{CloseHandle, HLOCAL, LocalFree};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows::Win32::System::Threading::{
        GetThreadDescription, OpenThread, THREAD_QUERY_LIMITED_INFORMATION,
    };
    let pid = std::process::id();
    // SAFETY: snapshot of all threads; the handle is closed below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }.expect("snapshot");
    let mut entry = THREADENTRY32 {
        dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    let mut count = 0u32;
    // SAFETY: `entry` is a valid THREADENTRY32 with dwSize set.
    let mut more = unsafe { Thread32First(snapshot, &mut entry) }.is_ok();
    while more {
        if entry.th32OwnerProcessID == pid {
            // SAFETY: opens a query-only handle to a thread of this process.
            if let Ok(thread) =
                unsafe { OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, entry.th32ThreadID) }
            {
                // SAFETY: the thread handle is valid; on success the string is
                // NUL-terminated and must be freed with LocalFree.
                unsafe {
                    if let Ok(text) = GetThreadDescription(thread) {
                        if !text.is_null() && text.to_string().is_ok_and(|t| t == name) {
                            count += 1;
                        }
                        LocalFree(Some(HLOCAL(text.0.cast())));
                    }
                    let _ = CloseHandle(thread);
                }
            }
        }
        // SAFETY: same as above.
        more = unsafe { Thread32Next(snapshot, &mut entry) }.is_ok();
    }
    // SAFETY: the snapshot handle is valid and used once.
    unsafe {
        let _ = CloseHandle(snapshot);
    }
    count
}

/// Number of handles of this process.
pub fn handle_count() -> u32 {
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
    let mut count = 0u32;
    // SAFETY: the pseudo-handle is valid for the current process and the
    // out-pointer is valid.
    unsafe {
        GetProcessHandleCount(GetCurrentProcess(), &mut count).expect("handle count");
    }
    count
}

/// Deterministic pseudo-random bytes (xorshift64*), shared by the test
/// server (sender) and the test (verifier).
pub fn bulk_bytes(n: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(n);
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    while out.len() < n {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        let product = state.wrapping_mul(0x2545_F491_4F6C_DD1D);
        out.extend_from_slice(&product.to_le_bytes());
    }
    out.truncate(n);
    out
}

/// The `user@host:port` of a server we connect to.
pub fn target_for(addr: SocketAddr) -> putty_ssh::SshTarget {
    let mut t = putty_ssh::SshTarget::new(addr.ip().to_string(), "alice");
    t.port = addr.port();
    t
}

/// Data read plus the reader, handed back so the caller can continue.
pub type ReaderResult = (Vec<u8>, Box<dyn putty_transport::Reader>);

/// Reads on a worker thread and hands the reader back with the result, so
/// the caller can keep reading. Panics on timeout (the reader is lost then).
fn read_with(
    reader: Box<dyn putty_transport::Reader>,
    timeout: Duration,
    what: &str,
    fill: impl FnOnce(&mut Box<dyn putty_transport::Reader>, &mut Vec<u8>) + Send + 'static,
) -> ReaderResult {
    let (tx, rx) = std::sync::mpsc::channel::<ReaderResult>();
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut out = Vec::new();
        fill(&mut reader, &mut out);
        let _ = tx.send((out, reader));
    });
    rx.recv_timeout(timeout)
        .unwrap_or_else(|_| panic!("{what} timed out after {timeout:?}"))
}

/// Reads exactly `len` bytes (fewer only at EOF) and returns them together
/// with the reader.
pub fn read_exact(
    reader: Box<dyn putty_transport::Reader>,
    len: usize,
    timeout: Duration,
) -> ReaderResult {
    read_with(reader, timeout, &format!("read of {len} bytes"), move |reader, out| {
        out.resize(len, 0);
        let mut got = 0usize;
        while got < len {
            match reader.read(&mut out[got..]) {
                Ok(0) | Err(_) => break,
                Ok(k) => got += k,
            }
        }
        out.truncate(got);
    })
}

/// Reads byte by byte until the output contains `needle` (or EOF). Returns
/// everything read and the reader.
pub fn read_until(
    reader: Box<dyn putty_transport::Reader>,
    needle: &[u8],
    timeout: Duration,
) -> ReaderResult {
    let needle = needle.to_vec();
    let what = format!("read until {:?}", String::from_utf8_lossy(&needle));
    read_with(reader, timeout, &what, move |reader, out| {
        while !contains(out, &needle) {
            let mut one = [0u8; 1];
            match reader.read(&mut one) {
                Ok(0) | Err(_) => break,
                Ok(_) => out.push(one[0]),
            }
        }
    })
}

/// Reads until EOF; returns everything read.
pub fn read_to_end(reader: Box<dyn putty_transport::Reader>, timeout: Duration) -> Vec<u8> {
    let (out, _reader) = read_with(reader, timeout, "read to end", |reader, out| {
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(k) => out.extend_from_slice(&chunk[..k]),
            }
        }
    });
    out
}

/// Waits until EOF is reached, ignoring the data; returns the data.
pub fn drain(reader: Box<dyn putty_transport::Reader>, timeout: Duration) -> Vec<u8> {
    read_to_end(reader, timeout)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// A checker that trusts every key.
pub fn trust_everything() -> std::sync::Arc<dyn putty_ssh::HostKeyChecker> {
    std::sync::Arc::new(|_: &str, _: u16, _: &putty_ssh::ssh_key::PublicKey| {
        putty_ssh::HostKeyDecision::Accept
    })
}

/// A `Writer` that swallows everything (placeholder when moving the real
/// one to another thread).
pub struct NullWriter;
impl putty_transport::Writer for NullWriter {
    fn write_all(&mut self, _buf: &[u8]) -> std::io::Result<()> {
        Ok(())
    }
}

/// A `Reader` that is at EOF at once (placeholder, see [`NullWriter`]).
pub struct NullReader;
impl putty_transport::Reader for NullReader {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Ok(0)
    }
}

/// Where `ssh-keygen` is: the one on the PATH, else the copy Windows ships
/// in `%SystemRoot%\System32\OpenSSH`; `None` when it cannot be run.
fn ssh_keygen_path() -> Option<&'static std::path::PathBuf> {
    static PATH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        if std::process::Command::new("ssh-keygen").arg("-h").output().is_ok() {
            return Some(std::path::PathBuf::from("ssh-keygen"));
        }
        let fallback = std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .map(|p| p.join("System32").join("OpenSSH").join("ssh-keygen.exe"))?;
        std::process::Command::new(&fallback)
            .arg("-h")
            .output()
            .is_ok()
            .then_some(fallback)
    })
    .as_ref()
}

/// Whether `ssh-keygen` can be run (tests comparing against it are skipped
/// otherwise).
pub fn have_ssh_keygen() -> bool {
    ssh_keygen_path().is_some()
}

/// Runs `ssh-keygen` and returns its stdout when it succeeded; `None` when
/// it is not installed or exits with a non-zero status.
pub fn ssh_keygen(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(ssh_keygen_path()?)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}
