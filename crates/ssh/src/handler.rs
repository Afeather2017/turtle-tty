//! The `russh` client handler plus the state shared with the connection
//! procedure: host key checking, progress tracking for the handshake
//! watchdog, and the facts shown in `SshSessionInfo`.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use russh::client;
use russh::keys::PublicKeyOrCertificate;
use ssh_key::PublicKey;

use crate::error::{ssh_message, ConnectError};
use crate::known_hosts::{HostKeyChecker, HostKeyDecision, fingerprint};
use crate::prompt::{PromptRequest, Prompter};

/// Error type of the client handler. Host key rejections carry their reason
/// so that `connect` can report it verbatim.
#[derive(Debug)]
pub(crate) enum HandlerError {
    Ssh(russh::Error),
    HostKey(String),
}

impl From<russh::Error> for HandlerError {
    fn from(e: russh::Error) -> Self {
        HandlerError::Ssh(e)
    }
}

/// Negotiated algorithms, for the session info.
#[derive(Debug, Clone, Default)]
pub(crate) struct KexInfo {
    pub kex: String,
    pub host_key: String,
    pub cipher: String,
    pub mac: String,
    pub compression: String,
}

/// How the transport ended.
#[derive(Debug, Clone)]
pub(crate) struct DisconnectInfo {
    /// The server sent `SSH_MSG_DISCONNECT` (otherwise we ended the session
    /// or the network failed).
    pub by_server: bool,
    pub message: String,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Tracks progress of the handshake so a server that stops answering cannot
/// hang `connect` forever, while a user who is reading a prompt can take as
/// long as they like.
#[derive(Debug, Default)]
pub(crate) struct Watch {
    last_progress_ms: AtomicU64,
    prompts_active: AtomicUsize,
    done: AtomicBool,
    phase: Mutex<&'static str>,
}

impl Watch {
    pub(crate) fn new() -> Self {
        let w = Watch::default();
        w.touch();
        w
    }

    pub(crate) fn touch(&self) {
        self.last_progress_ms.store(now_ms(), Ordering::SeqCst);
    }

    pub(crate) fn set_phase(&self, phase: &'static str) {
        *lock(&self.phase) = phase;
        self.touch();
    }

    pub(crate) fn phase(&self) -> &'static str {
        *lock(&self.phase)
    }

    pub(crate) fn idle(&self) -> Duration {
        let last = self.last_progress_ms.load(Ordering::SeqCst);
        Duration::from_millis(now_ms().saturating_sub(last))
    }

    pub(crate) fn prompt_begin(&self) {
        self.prompts_active.fetch_add(1, Ordering::SeqCst);
        self.touch();
    }

    pub(crate) fn prompt_end(&self) {
        self.prompts_active.fetch_sub(1, Ordering::SeqCst);
        self.touch();
    }

    pub(crate) fn prompt_active(&self) -> bool {
        self.prompts_active.load(Ordering::SeqCst) != 0
    }

    pub(crate) fn set_done(&self) {
        self.done.store(true, Ordering::SeqCst);
    }

    pub(crate) fn is_done(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }
}

/// State shared between the handler (runs inside the russh event loop) and
/// the connection procedure / pumps.
pub(crate) struct HandlerShared {
    pub host: String,
    pub port: u16,
    pub checker: Arc<dyn HostKeyChecker>,
    pub prompter: Arc<dyn Prompter>,
    pub watch: Arc<Watch>,
    pub banner: Mutex<Vec<String>>,
    pub host_key: Mutex<Option<PublicKey>>,
    pub kex: Mutex<Option<KexInfo>>,
    pub server_version: Mutex<Option<String>>,
    pub disconnect: Mutex<Option<DisconnectInfo>>,
}

impl HandlerShared {
    pub(crate) fn new(
        host: String,
        port: u16,
        checker: Arc<dyn HostKeyChecker>,
        prompter: Arc<dyn Prompter>,
        watch: Arc<Watch>,
    ) -> Self {
        HandlerShared {
            host,
            port,
            checker,
            prompter,
            watch,
            banner: Mutex::new(Vec::new()),
            host_key: Mutex::new(None),
            kex: Mutex::new(None),
            server_version: Mutex::new(None),
            disconnect: Mutex::new(None),
        }
    }

    /// A `russh` error as a `ConnectError`, preferring the disconnect
    /// message the server sent.
    pub(crate) fn error(&self, e: russh::Error) -> ConnectError {
        let info = lock(&self.disconnect).clone();
        match info {
            Some(DisconnectInfo { by_server: true, message }) => {
                ConnectError::Disconnected { message }
            }
            _ => ConnectError::Ssh {
                message: ssh_message(&e),
            },
        }
    }

    /// Why the running session ended, as a sentence for the user. `result`
    /// is the outcome of the session future (`None` when it did not finish
    /// in time); `terminated` means we ended the session ourselves.
    pub(crate) fn close_reason(
        &self,
        result: Option<&Result<(), HandlerError>>,
        terminated: bool,
    ) -> String {
        if terminated {
            return "Terminated by the user".to_string();
        }
        let info = lock(&self.disconnect).clone();
        if let Some(DisconnectInfo {
            by_server: true,
            message,
        }) = info
        {
            if message.is_empty() {
                return "The server disconnected".to_string();
            }
            return format!("The server disconnected: {message}");
        }
        match result {
            Some(Err(HandlerError::Ssh(err))) => ssh_message(err),
            Some(Err(HandlerError::HostKey(reason))) => reason.clone(),
            Some(Ok(())) | None => "The SSH connection was closed".to_string(),
        }
    }
}

/// Runs a blocking closure (user prompt, host key check, key file) on the
/// runtime's blocking pool, counting it as prompt activity.
pub(crate) async fn run_blocking<T: Send + 'static>(
    watch: Arc<Watch>,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ConnectError> {
    watch.prompt_begin();
    let result = tokio::task::spawn_blocking(f).await;
    watch.prompt_end();
    result.map_err(|_| ConnectError::Ssh {
        message: "an internal task panicked".to_string(),
    })
}

/// Asks the user something; `Cancelled` if the prompter returns `None`.
pub(crate) async fn prompt(
    shared: &HandlerShared,
    request: PromptRequest,
) -> Result<String, ConnectError> {
    let prompter = shared.prompter.clone();
    let answer = run_blocking(shared.watch.clone(), move || prompter.prompt(request)).await?;
    answer.ok_or(ConnectError::Cancelled)
}

fn compression_name(c: &russh::compression::Compression) -> &'static str {
    match c {
        russh::compression::Compression::None => "none",
        russh::compression::Compression::Zlib => "zlib",
        russh::compression::Compression::ZlibOpenSSH => "zlib@openssh.com",
    }
}

/// The russh client handler.
pub(crate) struct ClientHandler {
    pub shared: Arc<HandlerShared>,
}

impl client::Handler for ClientHandler {
    type Error = HandlerError;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, HandlerError> {
        let shared = self.shared.clone();
        shared.watch.touch();
        let key = server_public_key.public_key();
        *lock(&shared.host_key) = Some(key.clone());
        let check = {
            let shared = shared.clone();
            let key = key.clone();
            move || shared.checker.check(&shared.host, shared.port, &key)
        };
        let decision = run_blocking(shared.watch.clone(), check)
            .await
            .map_err(|e| HandlerError::HostKey(e.to_string()))?;
        match decision {
            HostKeyDecision::Accept | HostKeyDecision::AcceptAndRemember => Ok(true),
            HostKeyDecision::Reject => {
                let reason = {
                    let shared = shared.clone();
                    run_blocking(shared.watch.clone(), move || shared.checker.rejection_reason())
                }
                .await
                .ok()
                .flatten()
                .unwrap_or_else(|| {
                    format!(
                        "the server's {} key ({}) was rejected",
                        key.algorithm(),
                        fingerprint(&key)
                    )
                });
                shared.watch.touch();
                Err(HandlerError::HostKey(reason))
            }
        }
    }

    async fn auth_banner(&mut self, banner: &str, _session: &mut client::Session) -> Result<(), HandlerError> {
        self.shared.watch.touch();
        lock(&self.shared.banner).push(banner.to_string());
        Ok(())
    }

    async fn kex_done(
        &mut self,
        _shared_secret: Option<&[u8]>,
        names: &russh::Names,
        session: &mut client::Session,
    ) -> Result<(), HandlerError> {
        self.shared.watch.touch();
        if lock(&self.shared.kex).is_none() {
            *lock(&self.shared.kex) = Some(KexInfo {
                kex: names.kex.as_ref().to_string(),
                host_key: names.key.to_string(),
                cipher: names.server_cipher.as_ref().to_string(),
                mac: names.server_mac.as_ref().to_string(),
                compression: compression_name(&names.server_compression).to_string(),
            });
            let version = String::from_utf8_lossy(session.remote_sshid()).into_owned();
            *lock(&self.shared.server_version) = Some(version);
        }
        Ok(())
    }

    async fn disconnected(
        &mut self,
        reason: client::DisconnectReason<HandlerError>,
    ) -> Result<(), HandlerError> {
        match reason {
            client::DisconnectReason::ReceivedDisconnect(info) => {
                *lock(&self.shared.disconnect) = Some(DisconnectInfo {
                    by_server: true,
                    message: info.message,
                });
                Ok(())
            }
            client::DisconnectReason::Error(e) => {
                let message = match &e {
                    HandlerError::Ssh(err) => ssh_message(err),
                    HandlerError::HostKey(reason) => reason.clone(),
                };
                *lock(&self.shared.disconnect) = Some(DisconnectInfo {
                    by_server: false,
                    message,
                });
                Err(e)
            }
        }
    }
}
