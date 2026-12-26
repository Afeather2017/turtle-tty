//! The private tokio runtime every connection runs on: one named thread
//! with a current-thread runtime, joined when the session ends.

use std::io;
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::runtime::Handle;
use tokio::sync::oneshot;

/// How long shutdown waits for the close/disconnect messages to be flushed.
pub(crate) const SHUTDOWN_GRACE: Duration = Duration::from_millis(400);

pub(crate) struct PrivateRuntime {
    handle: Handle,
    shutdown_tx: Option<oneshot::Sender<()>>,
    close_done_tx: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl PrivateRuntime {
    /// Starts the runtime thread.
    pub(crate) fn new() -> io::Result<PrivateRuntime> {
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let (close_done_tx, close_done_rx) = oneshot::channel::<()>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<Handle, io::Error>>();
        let thread = std::thread::Builder::new()
            .name("putty-ssh".to_string())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                if ready_tx.send(Ok(rt.handle().clone())).is_err() {
                    return;
                }
                rt.block_on(async move {
                    let _ = shutdown_rx.await;
                    // Give the pumps time to send CHANNEL_CLOSE + DISCONNECT.
                    let _ = tokio::time::timeout(SHUTDOWN_GRACE, close_done_rx).await;
                });
                // Dropping the runtime cancels every task that is left.
                drop(rt);
            })?;
        match ready_rx.recv() {
            Ok(Ok(handle)) => Ok(PrivateRuntime {
                handle,
                shutdown_tx: Some(shutdown_tx),
                close_done_tx: Some(close_done_tx),
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err(io::Error::other("the SSH runtime thread died at start"))
            }
        }
    }

    pub(crate) fn handle(&self) -> &Handle {
        &self.handle
    }

    /// The sender the session's pumps drop (or fire) once they have sent
    /// the close messages; shutdown waits for it.
    pub(crate) fn take_close_done(&mut self) -> oneshot::Sender<()> {
        self.close_done_tx
            .take()
            .unwrap_or_else(|| oneshot::channel::<()>().0)
    }

    /// Signals shutdown and joins the thread. With `grace` the pumps get
    /// [`SHUTDOWN_GRACE`] to flush; otherwise everything is dropped at once.
    pub(crate) fn shutdown(&mut self, grace: bool) {
        self.shutdown_inner(grace);
    }

    fn shutdown_inner(&mut self, grace: bool) {
        if !grace {
            self.close_done_tx = None;
        }
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for PrivateRuntime {
    fn drop(&mut self) {
        self.shutdown_inner(false);
    }
}
