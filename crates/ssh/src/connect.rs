//! `connect`: transport (TCP or jump host), key exchange with host key
//! verification, authentication, and the session channel with its pty.

use std::collections::VecDeque;
use std::future::Future;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use russh::client::{self, AuthResult, Handle, KeyboardInteractiveAuthResponse, Msg};
use russh::keys::key::PrivateKeyWithHashAlg;
use russh::{ChannelMsg, MethodKind, Pty};
use ssh_key::{Algorithm, HashAlg, PublicKey};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::oneshot;

use crate::agent;
use crate::error::{io_message, ConnectError};
use crate::handler::{ClientHandler, HandlerError, HandlerShared, Watch, prompt, run_blocking};
use crate::keys::{self, PassphrasePrompt, PrivateKey};
use crate::known_hosts::{HostKeyChecker, home_dir};
use crate::prompt::{PromptRequest, Prompter};
use crate::runtime::PrivateRuntime;
use crate::session::{self, Cmd, InfoInner, SshSessionInfo, Shared};
use crate::target::{AuthMode, SecretString, SshTarget};
use putty_transport::Session;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Anything that can carry the SSH protocol: a TCP socket or a
/// `direct-tcpip` channel through a jump host.
trait TransportStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> TransportStream for T {}

/// One authenticated transport.
pub(crate) struct Connection {
    pub(crate) handle: Handle<ClientHandler>,
    /// The jump host's transport, kept alive while we use its channel.
    pub(crate) jump: Option<Box<Connection>>,
    pub(crate) shared: Arc<HandlerShared>,
}

/// Waits for a network step, mapping errors and timeouts.
async fn tmo<T>(timeout: Duration, phase: &'static str, fut: impl Future<Output = T>) -> Result<T, ConnectError> {
    match tokio::time::timeout(timeout, fut).await {
        Ok(v) => Ok(v),
        Err(_) => Err(ConnectError::Timeout { phase }),
    }
}

fn russh_result<T>(r: Result<T, russh::Error>, shared: &HandlerShared) -> Result<T, ConnectError> {
    r.map_err(|e| shared.error(e))
}

fn kind_names(list: &[MethodKind]) -> Vec<String> {
    list.iter().map(|m| <&str>::from(m).to_string()).collect()
}

fn supports(list: &[MethodKind], m: MethodKind) -> bool {
    list.contains(&m)
}

/// The address to connect to and the name used in `known_hosts`.
fn split_host(host: &str) -> (String, String) {
    if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        (inner.to_string(), host.to_string())
    } else {
        (host.to_string(), host.to_string())
    }
}

// ---------------------------------------------------------------- config

/// russh's defaults, plus the NIST ECDH curves and `group14-sha1` at the
/// end for old servers (OpenSSH 8.8's list). Everything else (ciphers,
/// MACs, host key algorithms, compression) is russh's default.
fn client_config(keepalive: Duration) -> client::Config {
    use russh::kex::*;
    let kex: Vec<russh::kex::Name> = vec![
        MLKEM768X25519_SHA256,
        CURVE25519,
        CURVE25519_PRE_RFC_8731,
        ECDH_SHA2_NISTP256,
        ECDH_SHA2_NISTP384,
        ECDH_SHA2_NISTP521,
        DH_GEX_SHA256,
        DH_G18_SHA512,
        DH_G17_SHA512,
        DH_G16_SHA512,
        DH_G15_SHA512,
        DH_G14_SHA256,
        DH_G14_SHA1,
        EXTENSION_SUPPORT_AS_CLIENT,
        EXTENSION_SUPPORT_AS_SERVER,
        EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
        EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER,
    ];
    client::Config {
        keepalive_interval: (!keepalive.is_zero()).then_some(keepalive),
        // russh gives up when `alive_timeouts > keepalive_max`, i.e. on the
        // third unanswered keepalive.
        keepalive_max: 2,
        nodelay: true,
        preferred: russh::Preferred {
            kex: std::borrow::Cow::Owned(kex),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Terminal modes OpenSSH sends by default (a fresh Linux pty).
fn terminal_modes() -> Vec<(Pty, u32)> {
    use Pty::*;
    vec![
        (VINTR, 3),
        (VQUIT, 28),
        (VERASE, 127),
        (VKILL, 21),
        (VEOF, 4),
        (VSTART, 17),
        (VSTOP, 19),
        (VSUSP, 26),
        (VREPRINT, 18),
        (VWERASE, 23),
        (VLNEXT, 22),
        (VDISCARD, 15),
        (ICRNL, 1),
        (IXON, 1),
        (IMAXBEL, 1),
        (IUTF8, 1),
        (ISIG, 1),
        (ICANON, 1),
        (IEXTEN, 1),
        (ECHO, 1),
        (ECHOE, 1),
        (ECHOK, 1),
        (ECHOCTL, 1),
        (ECHOKE, 1),
        (CS8, 1),
        (TTY_OP_ISPEED, 38400),
        (TTY_OP_OSPEED, 38400),
    ]
}

// ---------------------------------------------------------------- entry

/// Opens an SSH session. See the [crate documentation](crate).
pub fn connect(
    target: &SshTarget,
    prompter: Arc<dyn Prompter>,
    checker: Arc<dyn HostKeyChecker>,
) -> Result<Session, ConnectError> {
    connect_with_info(target, prompter, checker).map(|(session, _)| session)
}

/// Like [`connect`], also returning what was negotiated
/// (host key, algorithms, banner, and later the close reason).
pub fn connect_with_info(
    target: &SshTarget,
    prompter: Arc<dyn Prompter>,
    checker: Arc<dyn HostKeyChecker>,
) -> Result<(Session, SshSessionInfo), ConnectError> {
    target.validate(0)?;
    // The default checker takes the target's policy and our prompter; a
    // custom checker is entirely in charge.
    if let Some(known) = checker.as_known_hosts() {
        known.set_policy(target.host_key_policy);
        known.set_prompter(prompter.clone());
    }

    let mut rt = PrivateRuntime::new().map_err(|e| ConnectError::Ssh {
        message: format!("could not start the SSH runtime: {}", io_message(&e)),
    })?;
    let close_done = rt.take_close_done();
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Cmd>();
    let info = Arc::new(InfoInner {
        host: target.host.clone(),
        port: target.port_or_default(),
        user: target.user_or_default(),
        auth_method: Mutex::new(None),
        host_key: Mutex::new(None),
        kex: Mutex::new(None),
        server_version: Mutex::new(None),
        pty: target.want_pty,
        command: target.command.clone(),
        banner: Mutex::new(Vec::new()),
        warnings: Mutex::new(Vec::new()),
        close_reason: Mutex::new(None),
    });
    let shared = Arc::new(Shared::new(info.clone()));
    let watch = Arc::new(Watch::new());
    let (tx, rx) = mpsc::channel::<Result<(), ConnectError>>();
    let tx_watchdog = tx.clone();

    // The connection procedure.
    {
        let handle = rt.handle().clone();
        let target = target.clone();
        let checker = checker.clone();
        let info = info.clone();
        let shared = shared.clone();
        let watch = watch.clone();
        let prompter = prompter.clone();
        handle.spawn(async move {
            let result = run(target, prompter, checker, info, shared, watch, close_done, cmd_rx).await;
            let _ = tx.send(result);
        });
    }
    // Watchdog: a server that stops answering fails the connect after
    // `connect_timeout`, but a prompt waiting for the user never does.
    {
        let handle = rt.handle().clone();
        let watch = watch.clone();
        let timeout = target.connect_timeout;
        let tx = tx_watchdog;
        handle.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(200)).await;
                if watch.is_done() {
                    break;
                }
                if watch.idle() >= timeout && !watch.prompt_active() {
                    let _ = tx.send(Err(ConnectError::Timeout {
                        phase: watch.phase(),
                    }));
                    break;
                }
            }
        });
    }

    match rx.recv() {
        Ok(Ok(())) => {
            let core = Arc::new(session::SessionCore::new(shared, cmd_tx, rt));
            Ok((session::make_session(core), SshSessionInfo::new(info)))
        }
        Ok(Err(e)) => {
            rt.shutdown(false);
            Err(e)
        }
        Err(_) => {
            rt.shutdown(false);
            Err(ConnectError::Ssh {
                message: "the SSH connection task ended unexpectedly".to_string(),
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    target: SshTarget,
    prompter: Arc<dyn Prompter>,
    checker: Arc<dyn HostKeyChecker>,
    info: Arc<InfoInner>,
    shared: Arc<Shared>,
    watch: Arc<Watch>,
    close_done: oneshot::Sender<()>,
    cmd_rx: UnboundedReceiver<Cmd>,
) -> Result<(), ConnectError> {
    let mut conn = establish(&target, &prompter, &checker, &info, &watch, 0).await?;
    watch.set_phase("channel setup");
    let (channel, pending) = open_channel(&mut conn, &target).await?;
    // Show the banner(s) at the top of the terminal.
    let banner: Vec<String> =
        lock(&conn.shared.banner).iter().map(|l| format!("{l}\r\n")).collect();
    if !banner.is_empty() {
        session::seed(&shared, banner.concat());
    }
    session::adopt_facts(&info, &conn.shared);
    session::start_pumps(conn, channel, pending, shared, cmd_rx, close_done);
    watch.set_done();
    Ok(())
}

// ---------------------------------------------------------------- transport + handshake

/// Connects one hop (recursively through jump hosts), checks the host key
/// and authenticates. The future is boxed because of the recursion.
fn establish<'a>(
    target: &'a SshTarget,
    prompter: &'a Arc<dyn Prompter>,
    checker: &'a Arc<dyn HostKeyChecker>,
    info: &'a Arc<InfoInner>,
    watch: &'a Arc<Watch>,
    depth: usize,
) -> Pin<Box<dyn Future<Output = Result<Connection, ConnectError>> + Send + 'a>> {
    Box::pin(establish_inner(target, prompter, checker, info, watch, depth))
}

async fn establish_inner(
    target: &SshTarget,
    prompter: &Arc<dyn Prompter>,
    checker: &Arc<dyn HostKeyChecker>,
    info: &Arc<InfoInner>,
    watch: &Arc<Watch>,
    depth: usize,
) -> Result<Connection, ConnectError> {
    target.validate(depth)?;
    let (address, host) = split_host(target.host.trim());
    let port = target.port_or_default();
    let user = target.user_or_default();
    let timeout = target.connect_timeout;
    let shared = Arc::new(HandlerShared::new(
        host.clone(),
        port,
        checker.clone(),
        prompter.clone(),
        watch.clone(),
    ));
    let handler = ClientHandler { shared: shared.clone() };

    watch.set_phase(if depth == 0 {
        "connecting"
    } else {
        "connecting to the jump host"
    });
    let mut jump: Option<Box<Connection>> = None;
    let stream: Pin<Box<dyn TransportStream>> = match &target.jump {
        Some(jump_target) => {
            // A strict jump must stay strict even when the destination is
            // configured for accept-new. Custom checkers own their policy.
            let hop_checker: Arc<dyn HostKeyChecker> = if let Some(known) = checker.as_known_hosts() {
                let path = jump_target.known_hosts_path.as_deref().unwrap_or_else(|| known.path());
                let hop = crate::KnownHosts::load(path).map_err(|e| ConnectError::Ssh {
                    message: format!("cannot read jump host keys from {}: {e}", path.display()),
                })?;
                Arc::new(hop.with_policy(jump_target.host_key_policy).with_prompter(prompter.clone()))
            } else {
                checker.clone()
            };
            let jump_conn =
                establish(jump_target, prompter, &hop_checker, info, watch, depth + 1).await?;
            watch.set_phase("the jump host forwarding the connection");
            let channel = tmo(
                timeout,
                "the jump host to open the forwarding channel",
                jump_conn
                    .handle
                    .channel_open_direct_tcpip(&address, u32::from(port), "127.0.0.1", 0),
            )
            .await
            .and_then(|r| russh_result(r, &jump_conn.shared))
            .map_err(|e| match e {
                ConnectError::Timeout { .. } => e,
                other => ConnectError::Channel {
                    message: format!(
                        "the jump host {} could not forward to {}:{} ({other})",
                        jump_target.label(),
                        address,
                        port
                    ),
                },
            })?;
            jump = Some(Box::new(jump_conn));
            Box::pin(channel.into_stream())
        }
        None => Box::pin(tcp_connect(&address, port, timeout, watch).await?),
    };

    watch.set_phase("key exchange");
    let config = Arc::new(client_config(target.keepalive));
    let handle = match client::connect_stream(config, stream, handler).await {
        Ok(handle) => handle,
        Err(HandlerError::HostKey(reason)) => {
            return Err(ConnectError::HostKeyRejected { host, port, reason })
        }
        Err(HandlerError::Ssh(e)) => return Err(shared.error(e)),
    };
    let mut conn = Connection { handle, jump, shared: shared.clone() };

    watch.set_phase("authentication");
    let method = authenticate(&mut conn.handle, &shared, target, &user, timeout, info).await?;
    *lock(&info.auth_method) = Some(method);
    let banner: Vec<String> = lock(&shared.banner).clone();
    lock(&info.banner).extend(banner);
    if depth == 0 {
        session::adopt_facts(info, &shared);
    }
    Ok(conn)
}

async fn tcp_connect(
    host: &str,
    port: u16,
    timeout: Duration,
    watch: &Watch,
) -> Result<TcpStream, ConnectError> {
    watch.set_phase("name resolution");
    let host_owned = host.to_string();
    let resolving = tokio::task::spawn_blocking(move || {
        (host_owned.as_str(), port)
            .to_socket_addrs()
            .map(|it| it.collect::<Vec<SocketAddr>>())
    });
    let addresses: Vec<SocketAddr> = match tmo(timeout, "name resolution", resolving).await {
        Ok(Ok(Ok(list))) => list,
        Ok(Ok(Err(e))) => {
            let mut message = e.to_string();
            if let Some(rest) = message.strip_prefix("failed to lookup address information: ") {
                message = rest.to_string();
            }
            return Err(ConnectError::Dns {
                host: host.to_string(),
                message,
            });
        }
        Ok(Err(_)) => {
            return Err(ConnectError::Ssh {
                message: "name resolution failed".to_string(),
            })
        }
        Err(e) => return Err(e),
    };
    if addresses.is_empty() {
        return Err(ConnectError::Dns {
            host: host.to_string(),
            message: "no address found for this name".to_string(),
        });
    }

    watch.set_phase("connecting");
    // Each address gets its share of the timeout, at least one second, so a
    // dead IPv6 route does not eat the budget of the IPv4 address.
    let deadline = Instant::now() + timeout;
    let per_address = (timeout / u32::try_from(addresses.len()).unwrap_or(1)).max(Duration::from_secs(1));
    let mut last: Option<std::io::Error> = None;
    for address in addresses {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(per_address.min(remaining), TcpStream::connect(address)).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Ok(Err(e)) => last = Some(e),
            Err(_) => last = None,
        }
    }
    Err(ConnectError::Tcp {
        host: host.to_string(),
        port,
        message: match last {
            Some(e) => io_message(&e),
            None => "Connection timed out".to_string(),
        },
    })
}

// ---------------------------------------------------------------- authentication

struct AuthState {
    attempts: Vec<String>,
    remaining: Vec<MethodKind>,
    /// The last password typed, for keyboard-interactive.
    cached_password: Option<SecretString>,
}

async fn authenticate(
    handle: &mut Handle<ClientHandler>,
    shared: &Arc<HandlerShared>,
    target: &SshTarget,
    user: &str,
    timeout: Duration,
    info: &Arc<InfoInner>,
) -> Result<String, ConnectError> {
    let timeout = timeout.max(Duration::from_secs(5));
    let mut state = AuthState {
        attempts: Vec::new(),
        remaining: Vec::new(),
        cached_password: None,
    };
    // Like OpenSSH's first "none" attempt: learn what the server accepts.
    let probe = tmo(
        timeout,
        "the server's list of authentication methods",
        handle.authenticate_none(user),
    )
    .await
    .and_then(|r| russh_result(r, shared))?;
    match probe {
        AuthResult::Success => return Ok("none".to_string()),
        AuthResult::Failure { remaining_methods, .. } => {
            state.remaining = remaining_methods.to_vec();
        }
    }

    let method = match &target.auth {
        AuthMode::Agent => {
            state.attempts.push("agent".to_string());
            agent_auth(handle, shared, target, user, timeout, None)
                .await?
                .unwrap_or_default()
        }
        AuthMode::Key { path, passphrase } => {
            state.attempts.push(format!("publickey {}", path.display()));
            key_auth(handle, shared, target, user, timeout, info, Some((path, passphrase)))
                .await?
                .unwrap_or_default()
        }
        AuthMode::Password(_) | AuthMode::PromptPassword => {
            state.attempts.push("password".to_string());
            if password_auth(handle, shared, target, user, timeout, &mut state).await? {
                "password".to_string()
            } else {
                String::new()
            }
        }
        AuthMode::KeyboardInteractive => {
            state.attempts.push("keyboard-interactive".to_string());
            if kbd_auth(handle, shared, user, timeout, &state).await? {
                "keyboard-interactive".to_string()
            } else {
                String::new()
            }
        }
        AuthMode::Auto => {
            let mut method = String::new();
            if supports(&state.remaining, MethodKind::PublicKey) {
                state.attempts.push("agent".to_string());
                if let Some(m) =
                    agent_auth(handle, shared, target, user, timeout, None).await?
                {
                    method = m;
                } else {
                    state.attempts.push("identity files".to_string());
                    if let Some(m) =
                        key_auth(handle, shared, target, user, timeout, info, None).await?
                    {
                        method = m;
                    }
                }
            }
            if method.is_empty() && supports(&state.remaining, MethodKind::Password) {
                state.attempts.push("password".to_string());
                if password_auth(handle, shared, target, user, timeout, &mut state).await? {
                    method = "password".to_string();
                }
            }
            if method.is_empty() && supports(&state.remaining, MethodKind::KeyboardInteractive) {
                state.attempts.push("keyboard-interactive".to_string());
                if kbd_auth(handle, shared, user, timeout, &state).await? {
                    method = "keyboard-interactive".to_string();
                }
            }
            method
        }
    };
    if !method.is_empty() {
        return Ok(method);
    }
    let detail = match &*lock(&shared.disconnect) {
        Some(d) if d.by_server && !d.message.is_empty() => Some(d.message.clone()),
        _ => None,
    };
    Err(ConnectError::Auth {
        host: shared.host.clone(),
        user: user.to_string(),
        attempted: state.attempts,
        remaining: kind_names(&state.remaining),
        detail,
    })
}

/// Best RSA signature hash for `handle`, according to the server's
/// `server-sig-algs` extension (`None` = legacy `ssh-rsa`).
async fn best_rsa_hash(handle: &Handle<ClientHandler>, timeout: Duration) -> Option<HashAlg> {
    match tmo(timeout, "the server's signature algorithms", handle.best_supported_rsa_hash()).await {
        Ok(Ok(best)) => best.flatten(),
        _ => None,
    }
}

/// Tries the agent identities (`only` = just that key). `Ok(Some(method))`
/// on success.
async fn agent_auth(
    handle: &mut Handle<ClientHandler>,
    shared: &Arc<HandlerShared>,
    target: &SshTarget,
    user: &str,
    timeout: Duration,
    only: Option<&PublicKey>,
) -> Result<Option<String>, ConnectError> {
    let pipes = target.effective_agent_pipes();
    let binding = handle.agent_session_binding().cloned();
    for pipe in &pipes {
        let Ok(mut agent) = agent::connect_agent(pipe).await else {
            continue;
        };
        if let Some(binding) = &binding {
            let _ = agent.bind_session(binding, false).await;
        }
        let Ok(identities) = agent::identities(&mut agent).await else {
            continue;
        };
        for identity in identities {
            if let Some(wanted) = only {
                if identity.public_key().key_data() != wanted.key_data() {
                    continue;
                }
            }
            let key = identity.public_key().into_owned();
            let hash = if matches!(key.algorithm(), Algorithm::Rsa { .. }) {
                best_rsa_hash(handle, timeout).await
            } else {
                None
            };
            shared.watch.touch();
            let attempt = tmo(
                timeout,
                "the agent's signature",
                handle.authenticate_publickey_with(user, key, hash, &mut agent),
            )
            .await;
            match attempt {
                Ok(Ok(AuthResult::Success)) => return Ok(Some("publickey (agent)".to_string())),
                Ok(Ok(AuthResult::Failure { remaining_methods, .. })) => {
                    if !remaining_methods.contains(&MethodKind::PublicKey) {
                        return Ok(None);
                    }
                }
                // The agent declined to sign: try the next key.
                Ok(Err(_)) => continue,
                Err(e) => return Err(e),
            }
        }
    }
    Ok(None)
}

fn passphrase_answer(shared: &Arc<HandlerShared>, p: PassphrasePrompt) -> Option<String> {
    let message = if p.retry {
        format!("Wrong passphrase for {}. Try again:", p.path.display())
    } else {
        format!("Enter passphrase for key {}:", p.path.display())
    };
    shared
        .prompter
        .prompt(PromptRequest::new("Private key passphrase", message).secret(true))
}

/// The files tried under `AuthMode::Auto`.
fn auto_identity_files(target: &SshTarget) -> Vec<(PathBuf, Option<SecretString>)> {
    let mut files: Vec<PathBuf> = target.identity_files.clone();
    if target.use_default_identities {
        if let Some(home) = home_dir() {
            for name in ["id_ed25519", "id_ecdsa", "id_rsa"] {
                let path = home.join(".ssh").join(name);
                if path.is_file() {
                    files.push(path);
                }
            }
        }
    }
    files.into_iter().map(|path| (path, None)).collect()
}

/// Tries identity files: the one given (`AuthMode::Key`), or those of
/// [`auto_identity_files`]. An agent holding the same key is used first, so
/// a key loaded in the agent never asks for its passphrase.
///
/// An explicit key that cannot be loaded is an error. Under `Auto` an
/// unusable file is skipped with a warning (declining a passphrase prompt
/// skips the key, as OpenSSH does). `Ok(Some(method))` on success.
async fn key_auth(
    handle: &mut Handle<ClientHandler>,
    shared: &Arc<HandlerShared>,
    target: &SshTarget,
    user: &str,
    timeout: Duration,
    info: &Arc<InfoInner>,
    explicit: Option<(&PathBuf, &Option<SecretString>)>,
) -> Result<Option<String>, ConnectError> {
    let candidates: Vec<(PathBuf, Option<SecretString>)> = match explicit {
        Some((path, passphrase)) => vec![(path.clone(), passphrase.clone())],
        None => auto_identity_files(target),
    };
    for (path, initial) in candidates {
        let loaded = {
            let for_loader = shared.clone();
            let path_for_load = path.clone();
            run_blocking(shared.watch.clone(), move || {
                keys::load_private_key_with(&path_for_load, initial, &|p| {
                    passphrase_answer(&for_loader, p)
                })
            })
            .await
        };
        let key: PrivateKey = match loaded {
            Ok(Ok(key)) => key,
            Ok(Err(e)) => {
                if explicit.is_some() {
                    return Err(if e == keys::KeyError::Cancelled {
                        ConnectError::Cancelled
                    } else {
                        ConnectError::Key {
                            message: e.to_string(),
                        }
                    });
                }
                if e != keys::KeyError::Cancelled {
                    session::warn(info, e.to_string());
                }
                continue;
            }
            Err(e) => return Err(e),
        };

        let via_agent = agent_auth(handle, shared, target, user, timeout, Some(&key.public_key())).await?;
        if via_agent.is_some() {
            return Ok(Some(format!(
                "publickey (agent) {}",
                path.display()
            )));
        }

        let hash = if matches!(key.algorithm(), Algorithm::Rsa { .. }) {
            best_rsa_hash(handle, timeout).await
        } else {
            None
        };
        shared.watch.touch();
        let attempt = tmo(
            timeout,
            "the public key check",
            handle.authenticate_publickey(
                user,
                PrivateKeyWithHashAlg::new(Arc::new(key.inner().clone()), hash),
            ),
        )
        .await
        .and_then(|r| russh_result(r, shared))?;
        match attempt {
            AuthResult::Success => return Ok(Some(format!("publickey {}", path.display()))),
            AuthResult::Failure { remaining_methods, .. } => {
                if !remaining_methods.contains(&MethodKind::PublicKey) {
                    return Ok(None);
                }
            }
        }
    }
    Ok(None)
}

/// Password authentication. With `AuthMode::Password` the given password is
/// tried once; in `Auto` the user is asked (up to 3 times).
async fn password_auth(
    handle: &mut Handle<ClientHandler>,
    shared: &Arc<HandlerShared>,
    target: &SshTarget,
    user: &str,
    timeout: Duration,
    state: &mut AuthState,
) -> Result<bool, ConnectError> {
    let given: Option<SecretString> = match &target.auth {
        AuthMode::Password(pw) => Some(pw.clone()),
        _ => state.cached_password.take(),
    };
    let max_prompts = if given.is_some() { 0 } else { 3 };
    let mut prompts = 0;
    let mut password = given;
    loop {
        let pw: SecretString = match password.take() {
            Some(pw) => pw,
            None => {
                if prompts >= max_prompts {
                    return Ok(false);
                }
                prompts += 1;
                let message = if prompts == 1 {
                    format!("Password for {}:", target.label())
                } else {
                    format!("Wrong password. Password for {}:", target.label())
                };
                SecretString::new(
                    prompt(
                        shared,
                        PromptRequest::new("Password", message).secret(true),
                    )
                    .await?,
                )
            }
        };
        state.cached_password = Some(pw.clone());
        shared.watch.touch();
        let attempt = tmo(
            timeout,
            "the password check",
            handle.authenticate_password(user, pw.as_str()),
        )
        .await
        .and_then(|r| russh_result(r, shared))?;
        match attempt {
            AuthResult::Success => {
                state.cached_password = None;
                return Ok(true);
            }
            AuthResult::Failure { remaining_methods, .. } => {
                if max_prompts == 0 || !remaining_methods.contains(&MethodKind::Password) {
                    return Ok(false);
                }
            }
        }
    }
}

/// Keyboard-interactive: every prompt goes to the user. A single hidden
/// prompt is answered with the password already typed in this attempt.
async fn kbd_auth(
    handle: &mut Handle<ClientHandler>,
    shared: &Arc<HandlerShared>,
    user: &str,
    timeout: Duration,
    state: &AuthState,
) -> Result<bool, ConnectError> {
    let mut response = tmo(
        timeout,
        "the keyboard-interactive challenge",
        handle.authenticate_keyboard_interactive_start(user, None::<String>),
    )
    .await
    .and_then(|r| russh_result(r, shared))?;
    let mut rounds = 0;
    loop {
        response = match response {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(false),
            KeyboardInteractiveAuthResponse::InfoRequest { name, instructions, prompts } => {
                rounds += 1;
                if rounds > 32 {
                    return Ok(false);
                }
                let answers: Vec<String> = if prompts.is_empty() {
                    Vec::new()
                } else if prompts.len() == 1 && !prompts[0].echo {
                    if let Some(pw) = &state.cached_password {
                        vec![pw.to_string()]
                    } else {
                        vec![kbd_prompt(shared, &name, &instructions, &prompts[0]).await?]
                    }
                } else {
                    let mut answers = Vec::with_capacity(prompts.len());
                    for p in &prompts {
                        answers.push(kbd_prompt(shared, &name, &instructions, p).await?);
                    }
                    answers
                };
                shared.watch.touch();
                tmo(
                    timeout,
                    "the keyboard-interactive reply",
                    handle.authenticate_keyboard_interactive_respond(answers),
                )
                .await
                .and_then(|r| russh_result(r, shared))?
            }
        };
    }
}

async fn kbd_prompt(
    shared: &HandlerShared,
    name: &str,
    instructions: &str,
    p: &russh::client::Prompt,
) -> Result<String, ConnectError> {
    let title = if name.is_empty() {
        "Authentication".to_string()
    } else {
        name.to_string()
    };
    let message = if instructions.trim().is_empty() {
        p.prompt.clone()
    } else {
        format!("{}\n{}", instructions.trim_end(), p.prompt)
    };
    prompt(shared, PromptRequest::new(title, message).secret(!p.echo)).await
}

// ---------------------------------------------------------------- channel

/// Opens the session channel, requests the pty, the environment and a shell
/// (or `command`), and waits for the reply to the shell request. Data that
/// arrives before that reply is returned to be replayed.
async fn open_channel(
    conn: &mut Connection,
    target: &SshTarget,
) -> Result<(russh::Channel<Msg>, VecDeque<ChannelMsg>), ConnectError> {
    let timeout = target.connect_timeout;
    let shared = &conn.shared;
    let mut channel = tmo(
        timeout,
        "the session channel",
        conn.handle.channel_open_session(),
    )
    .await
    .and_then(|r| russh_result(r, shared))?;
    let (cols, rows) = target.size();
    if target.want_pty {
        channel
            .request_pty(
                false,
                target.term_or_default(),
                u32::from(cols),
                u32::from(rows),
                0,
                0,
                &terminal_modes(),
            )
            .await
            .map_err(|e| shared.error(e))?;
    }
    for (name, value) in &target.env {
        // Best effort: servers only accept what their AcceptEnv allows.
        let _ = channel.set_env(false, name, value).await;
    }
    let what = match &target.command {
        Some(command) => {
            channel
                .exec(true, command.as_bytes())
                .await
                .map_err(|e| shared.error(e))?;
            "exec"
        }
        None => {
            channel
                .request_shell(true)
                .await
                .map_err(|e| shared.error(e))?;
            "shell"
        }
    };
    let mut pending = VecDeque::new();
    loop {
        match tmo(timeout, "the reply to the shell request", channel.wait()).await {
            Ok(Some(ChannelMsg::Success)) => return Ok((channel, pending)),
            Ok(Some(ChannelMsg::Failure)) => {
                let hint = if target.want_pty {
                    ""
                } else {
                    " (some servers refuse a session without a pty)"
                };
                return Err(ConnectError::Channel {
                    message: format!("the {what} request was denied{hint}"),
                });
            }
            Ok(Some(ChannelMsg::OpenFailure(f))) => {
                return Err(ConnectError::Channel {
                    message: format!("the session channel was refused: {}", f.description()),
                })
            }
            Ok(Some(msg)) => pending.push_back(msg),
            Ok(None) => {
                return Err(ConnectError::Channel {
                    message: "the session channel closed before the shell started".to_string(),
                })
            }
            Err(e) => return Err(e),
        }
    }
}
