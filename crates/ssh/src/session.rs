//! The live session: the state shared between the pumps and the handles,
//! the two pumps that run on the private runtime, and the `Reader` /
//! `Writer` / `Control` adapters the GUI sees.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use russh::client::{Handle, Msg};
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect, Sig};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;

use putty_transport::{Control, ExitStatus, Reader, Writer};

use crate::connect::Connection;
use crate::handler::{ClientHandler, HandlerError, HandlerShared, KexInfo};
use crate::runtime::PrivateRuntime;

/// Pause reading from the SSH channel once this much is waiting for the
/// reader thread (SSH flow control then makes the server wait).
const HIGH_WATER: usize = 8 * 1024 * 1024;
/// Resume reading below this.
const LOW_WATER: usize = 1024 * 1024;
/// `Writer::write_all` blocks (giving back-pressure) above this.
const WRITE_CAP: usize = 16 * 1024 * 1024;
/// How long the inbound pump waits for the session future to explain
/// itself once the channel has already gone (keepalive timeout, network
/// failure).
const END_GRACE: Duration = Duration::from_secs(3);
/// How long data already received is still delivered after the transport
/// ended.
const DRAIN_GRACE: Duration = Duration::from_secs(2);

/// Exit code used when the connection was lost or terminated without an
/// exit status (OpenSSH's convention).
pub(crate) const CONNECTION_LOST_CODE: u32 = 255;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn sig_name(sig: &Sig) -> String {
    match sig {
        Sig::ABRT => "ABRT".to_string(),
        Sig::ALRM => "ALRM".to_string(),
        Sig::FPE => "FPE".to_string(),
        Sig::HUP => "HUP".to_string(),
        Sig::ILL => "ILL".to_string(),
        Sig::INT => "INT".to_string(),
        Sig::KILL => "KILL".to_string(),
        Sig::PIPE => "PIPE".to_string(),
        Sig::QUIT => "QUIT".to_string(),
        Sig::SEGV => "SEGV".to_string(),
        Sig::TERM => "TERM".to_string(),
        Sig::USR1 => "USR1".to_string(),
        Sig::Custom(name) => name.clone(),
    }
}

/// Commands from the handles to the outbound pump.
pub(crate) enum Cmd {
    Data(Bytes),
    Resize(u16, u16),
    Terminate,
}

/// What the user may want to know about a live or finished session.
pub(crate) struct InfoInner {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth_method: Mutex<Option<String>>,
    pub host_key: Mutex<Option<ssh_key::PublicKey>>,
    pub kex: Mutex<Option<KexInfo>>,
    pub server_version: Mutex<Option<String>>,
    pub pty: bool,
    pub command: Option<String>,
    pub banner: Mutex<Vec<String>>,
    pub warnings: Mutex<Vec<String>>,
    pub close_reason: Mutex<Option<String>>,
}

/// Facts about an established session, for status lines and logs.
pub struct SshSessionInfo(Arc<InfoInner>);

impl SshSessionInfo {
    pub(crate) fn new(inner: Arc<InfoInner>) -> Self {
        SshSessionInfo(inner)
    }

    fn copy<T: Clone>(m: &Mutex<T>) -> T {
        lock(m).clone()
    }

    /// The host we connected to.
    pub fn host(&self) -> &str {
        &self.0.host
    }

    /// The port.
    pub fn port(&self) -> u16 {
        self.0.port
    }

    /// The user name.
    pub fn user(&self) -> &str {
        &self.0.user
    }

    /// How authentication succeeded (`"password"`, `"publickey (agent)"`, ...).
    pub fn auth_method(&self) -> Option<String> {
        Self::copy(&self.0.auth_method)
    }

    /// The host key the server presented.
    pub fn host_key(&self) -> Option<ssh_key::PublicKey> {
        Self::copy(&self.0.host_key)
    }

    /// `SHA256:...` fingerprint of the host key.
    pub fn fingerprint(&self) -> Option<String> {
        self.host_key().map(|k| crate::known_hosts::fingerprint(&k))
    }

    /// The negotiated key exchange algorithm.
    pub fn key_exchange(&self) -> Option<String> {
        Self::copy(&self.0.kex).map(|k| k.kex)
    }

    /// The negotiated cipher (server to client).
    pub fn cipher(&self) -> Option<String> {
        Self::copy(&self.0.kex).map(|k| k.cipher)
    }

    /// The negotiated host key algorithm (`ssh-ed25519`, ...).
    pub fn host_key_algorithm(&self) -> Option<String> {
        Self::copy(&self.0.kex).map(|k| k.host_key)
    }

    /// The negotiated MAC ("none" for AEAD ciphers).
    pub fn mac(&self) -> Option<String> {
        Self::copy(&self.0.kex).map(|k| k.mac)
    }

    /// The negotiated compression (server to client).
    pub fn compression(&self) -> Option<String> {
        Self::copy(&self.0.kex).map(|k| k.compression)
    }

    /// The server's version string (`SSH-2.0-OpenSSH_8.8`).
    pub fn server_version(&self) -> Option<String> {
        Self::copy(&self.0.server_version)
    }

    /// Whether a pseudo-terminal was requested.
    pub fn has_pty(&self) -> bool {
        self.0.pty
    }

    /// The command that was requested instead of a shell.
    pub fn command(&self) -> Option<&str> {
        self.0.command.as_deref()
    }

    /// The banner the server sent before authentication (often a legal
    /// notice). It is also printed at the start of the terminal output.
    pub fn banner(&self) -> Vec<String> {
        Self::copy(&self.0.banner)
    }

    /// Non-fatal problems met while connecting (unusable identity files...).
    pub fn warnings(&self) -> Vec<String> {
        Self::copy(&self.0.warnings)
    }

    /// Why the session ended, once it has (`None` while it runs).
    pub fn close_reason(&self) -> Option<String> {
        Self::copy(&self.0.close_reason)
    }
}

/// State guarded by one mutex, with one condvar for readers.
pub(crate) struct State {
    queue: VecDeque<Bytes>,
    queued: usize,
    eof: bool,
    exit: Option<ExitStatus>,
    exit_final: bool,
    finished: bool,
    reader_alive: bool,
    pending_write: usize,
}

/// Shared between the pumps (runtime thread) and the handles (reader and
/// UI threads).
pub(crate) struct Shared {
    pub state: Mutex<State>,
    pub cond: Condvar,
    /// Reader thread → inbound pump: "the queue was drained".
    pub drain: tokio::sync::Notify,
    /// Outbound pump → inbound pump: "the channel was closed, disconnect".
    pub wake: tokio::sync::Notify,
    pub terminated: AtomicBool,
    pub info: Arc<InfoInner>,
}

impl Shared {
    pub(crate) fn new(info: Arc<InfoInner>) -> Self {
        Shared {
            state: Mutex::new(State {
                queue: VecDeque::new(),
                queued: 0,
                eof: false,
                exit: None,
                exit_final: false,
                finished: false,
                reader_alive: true,
                pending_write: 0,
            }),
            cond: Condvar::new(),
            drain: tokio::sync::Notify::new(),
            wake: tokio::sync::Notify::new(),
            terminated: AtomicBool::new(false),
            info,
        }
    }

    /// Whether the inbound queue is above the pause threshold.
    fn is_high(&self) -> bool {
        lock(&self.state).queued >= HIGH_WATER
    }

    fn notify(&self) {
        self.cond.notify_all();
    }

    /// The session is over: wake everything.
    fn finish(&self, reason: &str) {
        {
            let mut g = lock(&self.state);
            g.finished = true;
            if g.exit.is_none() {
                g.exit = Some(ExitStatus::Code(CONNECTION_LOST_CODE));
            }
            *lock(&self.info.close_reason) = Some(reason.to_string());
        }
        self.notify();
    }
}

enum Flow {
    Continue,
    Done,
}

/// Applies one channel message to the shared state.
fn absorb(shared: &Shared, msg: ChannelMsg) -> Flow {
    let mut g = lock(&shared.state);
    match msg {
        ChannelMsg::Data { data } => push(&mut g, data),
        // stderr of a shell without a pty: merge it into the terminal stream.
        ChannelMsg::ExtendedData { data, ext: 1 } => push(&mut g, data),
        ChannelMsg::ExitStatus { exit_status } => {
            set_exit(&mut g, ExitStatus::Code(exit_status), false);
        }
        ChannelMsg::ExitSignal { signal_name, .. } => {
            set_exit(&mut g, ExitStatus::Signal(sig_name(&signal_name)), false);
        }
        ChannelMsg::Eof => {
            g.eof = true;
            // exit-status normally precedes EOF; a channel that ends without
            // one exited normally.
            set_exit(&mut g, ExitStatus::Code(0), true);
        }
        ChannelMsg::Close => {
            drop(g);
            shared.finish("The remote side closed the session");
            return Flow::Done;
        }
        _ => {}
    }
    drop(g);
    shared.notify();
    Flow::Continue
}

fn push(g: &mut State, data: Bytes) {
    if g.reader_alive {
        g.queued += data.len();
        g.queue.push_back(data);
    }
}

fn set_exit(g: &mut State, status: ExitStatus, tentative: bool) {
    if g.exit_final {
        return;
    }
    if !tentative || g.exit.is_none() {
        g.exit = Some(status);
    }
    if !tentative {
        g.exit_final = true;
    }
}

/// Starts the two pumps. They share nothing but [`Shared`], so a stalled
/// sender never blocks the receiver (SSH flow control is full duplex).
pub(crate) fn start_pumps(
    conn: Connection,
    channel: russh::Channel<Msg>,
    pending: VecDeque<ChannelMsg>,
    shared: Arc<Shared>,
    cmd_rx: UnboundedReceiver<Cmd>,
    close_done: oneshot::Sender<()>,
) {
    let Connection {
        handle,
        jump,
        shared: handler,
    } = conn;
    let (read_half, write_half) = channel.split();
    tokio::spawn(outbound_pump(write_half, cmd_rx, shared.clone()));
    tokio::spawn(inbound_pump(
        read_half,
        handle,
        jump,
        shared,
        handler,
        pending,
        close_done,
    ));
}

async fn outbound_pump(
    write_half: ChannelWriteHalf<Msg>,
    mut cmd_rx: UnboundedReceiver<Cmd>,
    shared: Arc<Shared>,
) {
    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            Cmd::Data(bytes) => {
                let n = bytes.len();
                match write_half.data_bytes(bytes).await {
                    Ok(()) => {
                        let mut g = lock(&shared.state);
                        g.pending_write = g.pending_write.saturating_sub(n);
                        drop(g);
                        shared.notify();
                    }
                    Err(_) => break,
                }
            }
            Cmd::Resize(cols, rows) => {
                if write_half
                    .window_change(u32::from(cols), u32::from(rows), 0, 0)
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Cmd::Terminate => break,
        }
    }
    // Graceful close: CHANNEL_CLOSE, then (via the inbound pump) DISCONNECT.
    let _ = write_half.close().await;
    shared.terminated.store(true, Ordering::SeqCst);
    shared.wake.notify_one();
}

async fn inbound_pump(
    mut read_half: ChannelReadHalf,
    mut handle: Handle<ClientHandler>,
    jump: Option<Box<Connection>>,
    shared: Arc<Shared>,
    handler: Arc<HandlerShared>,
    pending: VecDeque<ChannelMsg>,
    close_done: oneshot::Sender<()>,
) {
    // Ends the session: deliver what is already in the channel, then wake
    // the reader and `wait_exit`.
    macro_rules! finish {
        ($result:expr) => {{
            while let Ok(Some(msg)) = tokio::time::timeout(DRAIN_GRACE, read_half.wait()).await {
                if let Flow::Done = absorb(&shared, msg) {
                    break;
                }
            }
            let terminated = shared.terminated.load(Ordering::SeqCst);
            shared.finish(&handler.close_reason($result, terminated));
            true
        }};
    }
    let mut ended = false;
    for msg in pending {
        if let Flow::Done = absorb(&shared, msg) {
            ended = true;
            break;
        }
    }
    // The channel is gone without a CHANNEL_CLOSE: only the session future
    // can still say why.
    let mut channel_gone = false;
    while !ended {
        let high = shared.is_high();
        let over = tokio::select! {
            biased;
            msg = read_half.wait(), if !high && !channel_gone => {
                match msg {
                    Some(msg) => matches!(absorb(&shared, msg), Flow::Done),
                    None => {
                        channel_gone = true;
                        false
                    }
                }
            }
            _ = shared.wake.notified() => {
                if shared.terminated.load(Ordering::SeqCst) {
                    let _ = handle
                        .disconnect(Disconnect::ByApplication, "Session terminated", "en")
                        .await;
                }
                false
            }
            _ = shared.drain.notified(), if high => false,
            result = session_end(&mut handle, channel_gone) => finish!(result.as_ref()),
        };
        ended = over;
    }
    drop(jump);
    let _ = close_done.send(());
}

/// Waits for the session future to complete. Once the channel is already
/// gone it can only add an explanation, so it gets [`END_GRACE`] and
/// `None` means "it did not say".
async fn session_end(
    handle: &mut Handle<ClientHandler>,
    channel_gone: bool,
) -> Option<Result<(), HandlerError>> {
    if channel_gone {
        tokio::time::timeout(END_GRACE, &mut *handle).await.ok()
    } else {
        Some(handle.await)
    }
}

/// Owned by all three handles; dropping the last one ends the session.
pub(crate) struct SessionCore {
    pub shared: Arc<Shared>,
    cmd_tx: Option<UnboundedSender<Cmd>>,
    rt: PrivateRuntime,
}

impl SessionCore {
    pub(crate) fn new(shared: Arc<Shared>, cmd_tx: UnboundedSender<Cmd>, rt: PrivateRuntime) -> Self {
        SessionCore {
            shared,
            cmd_tx: Some(cmd_tx),
            rt,
        }
    }

    fn send(&self, cmd: Cmd) -> io::Result<()> {
        self.cmd_tx
            .as_ref()
            .and_then(|tx| tx.send(cmd).ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "the SSH session has ended"))
    }
}

impl Drop for SessionCore {
    fn drop(&mut self) {
        // Dropping the sender makes the outbound pump close and disconnect.
        self.cmd_tx = None;
        self.rt.shutdown(true);
    }
}

/// Blocking read side: data queued by the inbound pump.
pub(crate) struct SessionReader {
    core: Arc<SessionCore>,
}

/// Write side: queued for the outbound pump.
pub(crate) struct SessionWriter {
    core: Arc<SessionCore>,
}

/// Control side.
pub(crate) struct SessionControl {
    core: Arc<SessionCore>,
}

/// Builds the three handles over one session.
pub(crate) fn make_session(core: Arc<SessionCore>) -> putty_transport::Session {
    putty_transport::Session {
        reader: Box::new(SessionReader { core: core.clone() }),
        writer: Box::new(SessionWriter { core: core.clone() }),
        control: Box::new(SessionControl { core }),
    }
}

impl Reader for SessionReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let shared = &self.core.shared;
        let mut g = lock(&shared.state);
        loop {
            if !g.queue.is_empty() {
                let mut n = 0;
                while n < buf.len() {
                    let Some(front) = g.queue.front_mut() else { break };
                    let take = front.len().min(buf.len() - n);
                    buf[n..n + take].copy_from_slice(&front[..take]);
                    let _ = front.split_to(take);
                    if front.is_empty() {
                        g.queue.pop_front();
                    }
                    n += take;
                }
                g.queued = g.queued.saturating_sub(n);
                let drained = g.queued < LOW_WATER;
                drop(g);
                if drained {
                    shared.drain.notify_one();
                }
                return Ok(n);
            }
            if g.eof || g.finished {
                return Ok(0);
            }
            g = shared
                .cond
                .wait(g)
                .map_err(|_| io::Error::other("the session state is poisoned"))?;
        }
    }
}

impl Drop for SessionReader {
    fn drop(&mut self) {
        let shared = &self.core.shared;
        lock(&shared.state).reader_alive = false;
        shared.drain.notify_one();
    }
}

impl Writer for SessionWriter {
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        let shared = &self.core.shared;
        {
            let mut g = lock(&shared.state);
            loop {
                if g.finished {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "the SSH session has ended",
                    ));
                }
                if g.pending_write < WRITE_CAP {
                    break;
                }
                // The remote side is not reading; wait (rare: 16 MiB queued).
                g = shared
                    .cond
                    .wait(g)
                    .map_err(|_| io::Error::other("the session state is poisoned"))?;
            }
            g.pending_write += buf.len();
        }
        if let Err(e) = self.core.send(Cmd::Data(Bytes::copy_from_slice(buf))) {
            let mut g = lock(&shared.state);
            g.pending_write = g.pending_write.saturating_sub(buf.len());
            drop(g);
            shared.notify();
            return Err(e);
        }
        Ok(())
    }
}

impl Control for SessionControl {
    fn resize(&mut self, cols: u16, rows: u16) -> io::Result<()> {
        self.core.send(Cmd::Resize(cols.max(1), rows.max(1)))
    }

    fn exit_status(&self) -> Option<ExitStatus> {
        lock(&self.core.shared.state).exit.clone()
    }

    fn wait_exit(&mut self, timeout_ms: u32) -> Option<ExitStatus> {
        let shared = &self.core.shared;
        let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
        // Data arriving (or a write completing) also wakes the condvar: keep
        // waiting until there is an exit status, the session ends or the
        // time is up.
        let mut g = lock(&shared.state);
        loop {
            if g.exit.is_some() || g.finished {
                return g.exit.clone();
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let (guard, _) = shared
                .cond
                .wait_timeout(g, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            g = guard;
        }
    }

    fn terminate(&mut self) {
        let _ = self.core.send(Cmd::Terminate);
    }
}

/// Queues text for the reader before any channel data (the login banner).
pub(crate) fn seed(shared: &Shared, text: impl Into<Bytes>) {
    let mut g = lock(&shared.state);
    push(&mut g, text.into());
    drop(g);
    shared.notify();
}

/// Copies the facts gathered during the handshake into the session info.
pub(crate) fn adopt_facts(info: &InfoInner, shared: &HandlerShared) {
    *lock(&info.host_key) = lock(&shared.host_key).clone();
    if lock(&info.kex).is_none() {
        *lock(&info.kex) = lock(&shared.kex).clone();
    }
    if lock(&info.server_version).is_none() {
        *lock(&info.server_version) = lock(&shared.server_version).clone();
    }
}

/// Adds a warning (non-fatal problem) to the session info.
pub(crate) fn warn(info: &InfoInner, message: String) {
    lock(&info.warnings).push(message);
}
