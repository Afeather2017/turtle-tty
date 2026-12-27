//! Shared queues between the GUI thread and the per-pane threads (readers,
//! SSH connectors, prompters). All wake-ups are `PostMessageW` calls into
//! the main window, coalesced with per-pipe "pending" flags so a `cat` of a
//! huge file cannot flood the message queue.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use putty_transport::{ExitStatus, Session};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// `WM_APP` — the app's own messages start here.
pub const WM_APP: u32 = 0x8000;
/// The IPC dispatcher's wake-up (`putty_ipc::WAKE_MESSAGE`).
pub const WM_APP_WAKE: u32 = putty_ipc::WAKE_MESSAGE;
/// Output arrived for a pane (wParam = pane id).
pub const WM_APP_OUTPUT: u32 = WM_APP + 2;
/// A session-level event is queued (connected / failed / exited).
pub const WM_APP_EVENT: u32 = WM_APP + 3;
/// A prompt needs the UI thread to show its dialog.
pub const WM_APP_PROMPT: u32 = WM_APP + 4;

/// HWND is a thread-affine resource but *posting* to one is safe from any
/// thread; this wrapper only ever posts.
#[derive(Clone, Copy, Debug)]
pub struct SendHwnd(pub isize);
// SAFETY: the handle value is only passed to PostMessageW, which the OS
// synchronises.
unsafe impl Send for SendHwnd {}
unsafe impl Sync for SendHwnd {}

impl SendHwnd {
    pub fn post(&self, msg: u32, wparam: usize) {
        // SAFETY: posting to a window handle; parameters carry only ids.
        unsafe {
            let _ = PostMessageW(Some(HWND(self.0 as *mut _)), msg, WPARAM(wparam), LPARAM(0));
        }
    }

    pub fn hwnd(&self) -> Option<HWND> {
        if self.0 == 0 {
            None
        } else {
            Some(HWND(self.0 as *mut _))
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic in another thread must not take the whole UI down; recover
    // the (possibly inconsistent) data and keep going.
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// At most 1 MiB of pending output per pane. The reader blocks when the
/// UI falls behind. Closing the pane wakes it even if the child is silent.
const PIPE_CAPACITY: usize = 1024 * 1024;

#[derive(Default)]
struct Pending {
    bytes: VecDeque<u8>,
    notified: bool,
    closed: bool,
    hwnd: isize,
}

pub struct OutputPipe {
    pub pane: u32,
    buf: Mutex<Pending>,
    room: std::sync::Condvar,
}

impl OutputPipe {
    pub fn new(pane: u32) -> Self {
        Self {
            pane,
            buf: Mutex::new(Pending::default()),
            room: std::sync::Condvar::new(),
        }
    }

    pub fn push(&self, mut bytes: &[u8]) -> bool {
        let mut q = lock(&self.buf);
        while !bytes.is_empty() {
            while !q.closed && q.bytes.len() == PIPE_CAPACITY {
                q = self.room.wait(q).unwrap_or_else(|e| e.into_inner());
            }
            if q.closed {
                return false;
            }
            let n = bytes.len().min(PIPE_CAPACITY - q.bytes.len());
            q.bytes.extend(&bytes[..n]);
            bytes = &bytes[n..];
            self.wake(&mut q);
        }
        true
    }

    fn wake(&self, q: &mut Pending) {
        if !q.notified && !q.closed && q.hwnd != 0 && !q.bytes.is_empty() {
            q.notified = true;
            SendHwnd(q.hwnd).post(WM_APP_OUTPUT, self.pane as usize);
        }
    }

    pub fn attach(&self, hwnd: SendHwnd) {
        let mut q = lock(&self.buf);
        q.hwnd = hwnd.0;
        self.wake(&mut q);
    }

    /// Draining and rearming are one operation, so a write racing an empty
    /// queue can never be left without a notification.
    pub fn take(&self, max: usize) -> Vec<u8> {
        let mut q = lock(&self.buf);
        let n = q.bytes.len().min(max);
        let data = q.bytes.drain(..n).collect();
        q.notified = false;
        self.wake(&mut q);
        self.room.notify_one();
        data
    }

    pub fn close(&self) {
        let mut q = lock(&self.buf);
        q.closed = true;
        q.bytes.clear();
        self.room.notify_all();
    }

    pub fn len(&self) -> usize {
        lock(&self.buf).bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Session-level events from the per-pane threads.
pub enum SessionEvent {
    /// The SSH connector finished (success or error).
    Connected {
        pane: u32,
        session: Result<Session, String>,
    },
    /// The reader hit end-of-stream (the child/connection is gone).
    Exited {
        pane: u32,
        status: Option<ExitStatus>,
    },
}

pub struct Inbox {
    events: Mutex<VecDeque<SessionEvent>>,
    hwnd: AtomicIsize,
}

impl Inbox {
    pub fn new() -> Inbox {
        Inbox {
            events: Mutex::new(VecDeque::new()),
            hwnd: AtomicIsize::new(0),
        }
    }

    pub fn attach(&self, hwnd: SendHwnd) {
        self.hwnd.store(hwnd.0, Ordering::SeqCst);
    }

    pub fn push(&self, event: SessionEvent) {
        {
            let mut q = lock(&self.events);
            q.push_back(event);
        }
        let hwnd = self.hwnd.load(Ordering::SeqCst);
        if hwnd != 0 {
            SendHwnd(hwnd).post(WM_APP_EVENT, 0);
        }
    }

    /// Drains everything queued (UI thread).
    pub fn drain(&self) -> Vec<SessionEvent> {
        let mut q = lock(&self.events);
        q.drain(..).collect()
    }
}

/// One prompt waiting for the user (marshalled from the SSH thread).
pub struct PromptJob {
    pub pane: u32,
    pub request: putty_ssh::PromptRequest,
    pub reply: std::sync::mpsc::Sender<Option<String>>,
}

pub struct PromptQueue {
    jobs: Mutex<Option<VecDeque<PromptJob>>>,
    hwnd: AtomicIsize,
}

impl PromptQueue {
    pub fn new() -> PromptQueue {
        PromptQueue {
            jobs: Mutex::new(Some(VecDeque::new())),
            hwnd: AtomicIsize::new(0),
        }
    }

    pub fn attach(&self, hwnd: SendHwnd) {
        self.hwnd.store(hwnd.0, Ordering::SeqCst);
    }

    pub fn push(&self, job: PromptJob) {
        let mut guard = lock(&self.jobs);
        let Some(q) = guard.as_mut() else { return };
        q.push_back(job);
        let hwnd = self.hwnd.load(Ordering::SeqCst);
        if hwnd != 0 {
            SendHwnd(hwnd).post(WM_APP_PROMPT, 0);
        }
    }

    // Dropping the replies wakes blocked connectors, including a push
    // racing with shutdown. No more messages go to a recycled HWND.
    pub fn shutdown(&self) {
        let mut jobs = lock(&self.jobs);
        self.hwnd.store(0, Ordering::SeqCst);
        *jobs = None;
    }

    pub fn cancel(&self, pane: u32) {
        if let Some(q) = lock(&self.jobs).as_mut() {
            q.retain(|job| job.pane != pane);
        }
    }

    pub fn has_jobs(&self) -> bool {
        lock(&self.jobs).as_ref().is_some_and(|q| !q.is_empty())
    }

    /// Pops the next job to show (UI thread).
    pub fn pop(&self) -> Option<PromptJob> {
        lock(&self.jobs).as_mut()?.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_pipe_coalesces_and_drains() {
        let pipe = OutputPipe::new(1);
        assert!(pipe.is_empty());
        pipe.push(b"hello");
        assert_eq!(pipe.take(256), b"hello");
        pipe.push(b"world");
        pipe.push(b" again");
        let chunk = pipe.take(3);
        assert_eq!(&chunk, b"wor");
        assert_eq!(pipe.len(), 8);
        let rest = pipe.take(1000);
        assert_eq!(&rest, b"ld again");
        assert!(pipe.is_empty());
    }

    #[test]
    fn closing_a_full_pipe_releases_the_writer() {
        let pipe = std::sync::Arc::new(OutputPipe::new(1));
        assert!(pipe.push(&vec![0; PIPE_CAPACITY]));
        let writer = pipe.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(writer.push(b"x"));
        });
        pipe.close();
        assert!(!rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap());
        assert!(pipe.is_empty());
    }

    #[test]
    fn inbox_keeps_order() {
        let inbox = Inbox::new();
        inbox.push(SessionEvent::Exited {
            pane: 1,
            status: None,
        });
        inbox.push(SessionEvent::Exited {
            pane: 2,
            status: None,
        });
        let drained = inbox.drain();
        assert_eq!(drained.len(), 2);
        assert!(matches!(drained[0], SessionEvent::Exited { pane: 1, .. }));
        assert!(inbox.drain().is_empty());
    }

    #[test]
    fn closing_the_window_releases_prompt_waiters_and_rejects_late_prompts() {
        let q = PromptQueue::new();
        for pane in [1, 2] {
            let (tx, rx) = std::sync::mpsc::channel();
            q.push(PromptJob {
                pane,
                request: putty_ssh::PromptRequest::new("t", "m"),
                reply: tx,
            });
            if pane == 1 {
                q.shutdown();
            }
            assert!(matches!(
                rx.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Disconnected)
            ));
        }
    }

    #[test]
    fn prompt_queue_is_fifo() {
        let q = PromptQueue::new();
        let (tx, _rx) = std::sync::mpsc::channel();
        q.push(PromptJob {
            pane: 3,
            request: putty_ssh::PromptRequest::new("t", "m"),
            reply: tx.clone(),
        });
        q.push(PromptJob {
            pane: 4,
            request: putty_ssh::PromptRequest::new("t", "m"),
            reply: tx,
        });
        assert_eq!(q.pop().expect("job").pane, 3);
        assert_eq!(q.pop().expect("job").pane, 4);
        assert!(q.pop().is_none());
    }
}
