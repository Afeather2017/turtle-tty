//! An in-process SSH server for the tests, built on russh's server side,
//! with a fresh host key, selectable auth methods and scripted behaviour.

#![allow(dead_code)]

use std::borrow::Cow;
use std::net::SocketAddr;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use bytes::Bytes;
use putty_ssh::russh::keys::key::safe_rng;
use putty_ssh::russh::keys::ssh_key::{Algorithm, PrivateKey, PublicKey};
use putty_ssh::russh::server::{
    Auth, ChannelOpenHandle, Msg, Response, RunningServerHandle, Session, VerifiedPublicKey,
};
use putty_ssh::russh::server::Server as _;
use putty_ssh::russh::{self, Channel, ChannelId, ChannelMsg, MethodKind, MethodSet, Pty, Sig, server};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Everything the server observed, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    AuthNone { user: String },
    AuthPassword { user: String, ok: bool },
    AuthPubkey { user: String, key: PublicKey, ok: bool },
    AuthKbd { user: String, round: usize },
    Banner,
    ChannelOpen,
    Pty { term: String, cols: u32, rows: u32, modes: Vec<(u8, u32)> },
    Env { name: String, value: String },
    Shell,
    Exec { command: String },
    WindowChange { cols: u32, rows: u32 },
    Forward { host: String, port: u32 },
    Data(Vec<u8>),
    /// The server sent exit-status (scripted `ExitOn`).
    ExitStatus { code: u32 },
    /// The server sent exit-signal (scripted `SignalOn`).
    ExitSignal { signal: String },
    Eof,
    Close,
}

/// What the server does once a shell is running.
#[derive(Clone, Debug)]
pub enum Behaviour {
    /// Echo everything back.
    Echo,
    /// After the trigger byte arrives, send `bytes` pseudo-random bytes
    /// (`bulk_bytes`) and keep echoing.
    Bulk { trigger: u8, bytes: usize },
    /// After the trigger byte: exit-status, EOF, close.
    ExitOn { trigger: u8, code: u32 },
    /// After the trigger byte: exit-signal, EOF, close.
    SignalOn { trigger: u8, signal: Sig },
    /// After the trigger byte: drop the TCP connection without a word.
    DropOn { trigger: u8 },
    /// After the trigger byte: block this session's event loop for `secs`
    /// (a peer that stopped answering).
    StallOn { trigger: u8, secs: u64 },
    /// Deny the shell request.
    RefuseShell,
}

/// Server configuration for one test.
#[derive(Clone)]
pub struct ServerSpec {
    pub user: String,
    pub password: String,
    pub allowed_keys: Vec<PublicKey>,
    pub banner: Option<String>,
    pub methods: Vec<MethodKind>,
    pub behaviour: Behaviour,
    /// Keyboard-interactive rounds: `(prompt, expected answer, echo)`.
    pub kbd: Vec<Vec<(String, String, bool)>>,
}

impl Default for ServerSpec {
    fn default() -> Self {
        ServerSpec {
            user: "alice".to_string(),
            password: "pw".to_string(),
            allowed_keys: Vec::new(),
            banner: None,
            methods: vec![
                MethodKind::PublicKey,
                MethodKind::Password,
                MethodKind::KeyboardInteractive,
            ],
            behaviour: Behaviour::Echo,
            kbd: vec![vec![("Password: ".to_string(), "pw".to_string(), false)]],
        }
    }
}

type Log = Arc<Mutex<Vec<Event>>>;

struct TestHandler {
    spec: Arc<ServerSpec>,
    log: Log,
    kbd_round: usize,
    release: Arc<AtomicBool>,
    /// Channels of `direct-tcpip` forwards: their data is relayed by the
    /// forwarding tasks, so the scripted behaviour must leave it alone.
    forwarded: std::collections::HashSet<ChannelId>,
}

impl TestHandler {
    fn log(&self, event: Event) {
        self.log.lock().unwrap().push(event);
    }
}

impl server::Handler for TestHandler {
    type Error = russh::Error;

    async fn auth_none(&mut self, user: &str) -> Result<Auth, Self::Error> {
        self.log(Event::AuthNone { user: user.into() });
        Ok(Auth::reject())
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        let ok = user == self.spec.user && password == self.spec.password;
        self.log(Event::AuthPassword {
            user: user.into(),
            ok,
        });
        if ok {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let key = key.public_key.clone();
        let ok = user == self.spec.user
            && self
                .spec
                .allowed_keys
                .iter()
                .any(|k| k.key_data() == key.key_data());
        self.log(Event::AuthPubkey {
            user: user.into(),
            key,
            ok,
        });
        if ok {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _submethods: &str,
        response: Option<Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        let partial = |prompts: &[(String, String, bool)]| Auth::Partial {
            name: Cow::Borrowed("Test server"),
            instructions: Cow::Borrowed("Answer the prompt"),
            prompts: Cow::Owned(
                prompts
                    .iter()
                    .map(|(p, _, echo)| (Cow::Owned(p.clone()), *echo))
                    .collect(),
            ),
        };
        match response {
            None => {
                self.log(Event::AuthKbd {
                    user: user.into(),
                    round: 0,
                });
                match self.spec.kbd.first() {
                    Some(prompts) => Ok(partial(prompts)),
                    None => Ok(Auth::reject()),
                }
            }
            Some(resp) => {
                let answers: Vec<Bytes> = resp.collect();
                let round = self.kbd_round;
                self.kbd_round += 1;
                let Some(expected) = self.spec.kbd.get(round) else {
                    return Ok(Auth::reject());
                };
                let ok = expected.len() == answers.len()
                    && expected
                        .iter()
                        .zip(answers.iter())
                        .all(|((_, want, _), got)| got.as_ref() == want.as_bytes());
                self.log(Event::AuthKbd {
                    user: user.into(),
                    round: round + 1,
                });
                if !ok {
                    return Ok(Auth::reject());
                }
                match self.spec.kbd.get(round + 1) {
                    Some(prompts) => Ok(partial(prompts)),
                    None => Ok(Auth::Accept),
                }
            }
        }
    }

    async fn authentication_banner(&mut self) -> Result<Option<String>, Self::Error> {
        // russh always asks; only a banner that is actually sent is an event.
        if self.spec.banner.is_some() {
            self.log(Event::Banner);
        }
        Ok(self.spec.banner.clone())
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log(Event::ChannelOpen);
        reply.accept().await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log(Event::Forward {
            host: host_to_connect.to_string(),
            port: port_to_connect,
        });
        let channel_id = channel.id();
        let stream = match TcpStream::connect((host_to_connect, port_to_connect as u16)).await {
            Ok(stream) => stream,
            Err(e) => {
                reply.reject(russh::ChannelOpenFailure::ConnectFailed).await;
                return Err(e.into());
            }
        };
        reply.accept().await;
        self.forwarded.insert(channel_id);
        let (mut read_half, write_half) = channel.split();
        let (mut upstream_read, mut upstream_write) = stream.into_split();
        // client -> server
        tokio::spawn(async move {
            while let Some(msg) = read_half.wait().await {
                match msg {
                    ChannelMsg::Data { data } => {
                        if upstream_write.write_all(&data).await.is_err() {
                            break;
                        }
                    }
                    ChannelMsg::Eof | ChannelMsg::Close => break,
                    _ => {}
                }
            }
            // Closing the TCP side makes the destination hang up, which
            // ends the other direction below.
            let _ = upstream_write.shutdown().await;
        });
        // server -> client
        tokio::spawn(async move {
            let mut buf = vec![0u8; 32768];
            loop {
                match upstream_read.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if write_half.data_bytes(Bytes::copy_from_slice(&buf[..n])).await.is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = write_half.eof().await;
        });
        Ok(())
    }

    async fn pty_request(
        &mut self,
        _channel: ChannelId,
        term: &str,
        col_width: u32,
        row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        modes: &[(Pty, u32)],
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log(Event::Pty {
            term: term.to_string(),
            cols: col_width,
            rows: row_height,
            modes: modes.iter().map(|(p, v)| (*p as u8, *v)).collect(),
        });
        Ok(())
    }

    async fn env_request(
        &mut self,
        _channel: ChannelId,
        variable_name: &str,
        variable_value: &str,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log(Event::Env {
            name: variable_name.to_string(),
            value: variable_value.to_string(),
        });
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log(Event::Shell);
        if matches!(self.spec.behaviour, Behaviour::RefuseShell) {
            session.channel_failure(channel)?;
        } else {
            session.channel_success(channel)?;
        }
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log(Event::Exec {
            command: String::from_utf8_lossy(data).into_owned(),
        });
        session.channel_success(channel)?;
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        _channel: ChannelId,
        col_width: u32,
        row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log(Event::WindowChange {
            cols: col_width,
            rows: row_height,
        });
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        // russh also calls us for forwarded channels; do not touch those.
        if self.forwarded.contains(&channel) {
            return Ok(());
        }
        let mut rest: &[u8] = data;
        while !rest.is_empty() {
            match &self.spec.behaviour {
                Behaviour::Echo => {
                    session.data(channel, rest.to_vec())?;
                    rest = &[];
                }
                Behaviour::Bulk { trigger, bytes } => {
                    match rest.iter().position(|b| *b == *trigger) {
                        Some(i) => {
                            session.data(channel, rest[..=i].to_vec())?;
                            rest = &rest[i + 1..];
                            for chunk in crate::common::bulk_bytes(*bytes).chunks(32 * 1024) {
                                session.data(channel, chunk.to_vec())?;
                            }
                        }
                        None => {
                            session.data(channel, rest.to_vec())?;
                            rest = &[];
                        }
                    }
                }
                Behaviour::ExitOn { trigger, code } => {
                    if rest.contains(trigger) {
                        self.log(Event::ExitStatus { code: *code });
                        session.exit_status_request(channel, *code)?;
                        session.eof(channel)?;
                        session.close(channel)?;
                        rest = &[];
                    } else {
                        session.data(channel, rest.to_vec())?;
                        rest = &[];
                    }
                }
                Behaviour::SignalOn { trigger, signal } => {
                    if rest.contains(trigger) {
                        self.log(Event::ExitSignal { signal: format!("{signal:?}") });
                        session.exit_signal_request(channel, signal.clone(), false, "", "")?;
                        session.eof(channel)?;
                        session.close(channel)?;
                        rest = &[];
                    } else {
                        session.data(channel, rest.to_vec())?;
                        rest = &[];
                    }
                }
                Behaviour::DropOn { trigger } => {
                    if rest.contains(trigger) {
                        return Err(russh::Error::Disconnect);
                    }
                    session.data(channel, rest.to_vec())?;
                    rest = &[];
                }
                Behaviour::StallOn { trigger, secs } => {
                    if rest.contains(trigger) {
                        // Block this session's event loop: the peer goes silent
                        // until released (or `secs` pass).
                        let deadline = std::time::Instant::now() + Duration::from_secs(*secs);
                        while std::time::Instant::now() < deadline
                            && !self.release.load(std::sync::atomic::Ordering::SeqCst)
                        {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        rest = &[];
                    } else {
                        session.data(channel, rest.to_vec())?;
                        rest = &[];
                    }
                }
                Behaviour::RefuseShell => {
                    session.data(channel, rest.to_vec())?;
                    rest = &[];
                }
            }
        }
        Ok(())
    }

    async fn channel_eof(&mut self, _channel: ChannelId, _session: &mut Session) -> Result<(), Self::Error> {
        self.log(Event::Eof);
        Ok(())
    }

    async fn channel_close(&mut self, channel: ChannelId, _session: &mut Session) -> Result<(), Self::Error> {
        self.forwarded.remove(&channel);
        self.log(Event::Close);
        Ok(())
    }
}

#[derive(Clone)]
struct App {
    spec: Arc<ServerSpec>,
    log: Log,
    /// Ends a `StallOn` stall early.
    release: Arc<AtomicBool>,
}

impl server::Server for App {
    type Handler = TestHandler;

    fn new_client(&mut self, _peer: Option<SocketAddr>) -> TestHandler {
        TestHandler {
            spec: self.spec.clone(),
            log: self.log.clone(),
            kbd_round: 0,
            release: self.release.clone(),
            forwarded: std::collections::HashSet::new(),
        }
    }

    fn handle_session_error(&mut self, _error: <TestHandler as server::Handler>::Error) {}
}

/// A running in-process server.
pub struct TestServer {
    pub addr: SocketAddr,
    pub host_key: PublicKey,
    pub spec: Arc<ServerSpec>,
    log: Log,
    release: Arc<AtomicBool>,
    shutdown: Option<RunningServerHandle>,
    thread: Option<JoinHandle<()>>,
}

impl TestServer {
    /// Starts a server on `127.0.0.1:<random port>` with a fresh host key.
    pub fn start(spec: ServerSpec) -> TestServer {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime");
        let host_key = PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).expect("host key");
        let public = host_key.public_key().clone();
        let spec = Arc::new(spec);
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let release = Arc::new(AtomicBool::new(false));
        let (addr, shutdown, thread) = {
            let spec = spec.clone();
            let log = log.clone();
            let release = release.clone();
            let (tx, rx) = std::sync::mpsc::channel::<(SocketAddr, RunningServerHandle)>();
            let thread = std::thread::Builder::new()
                .name("test-ssh-server".to_string())
                .spawn(move || {
                    runtime.block_on(async move {
                        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
                        let addr = listener.local_addr().expect("addr");
                        let config = Arc::new(server::Config {
                            keys: vec![host_key],
                            methods: MethodSet::from(spec.methods.as_slice()),
                            auth_rejection_time: Duration::ZERO,
                            auth_rejection_time_initial: Some(Duration::ZERO),
                            inactivity_timeout: None,
                            max_auth_attempts: 50,
                            ..Default::default()
                        });
                        let mut app = App { spec, log, release };
                        let running = app.run_on_socket(config, &listener);
                        let _ = tx.send((addr, running.handle()));
                        let _ = running.await;
                    });
                })
                .expect("server thread");
            let (addr, shutdown) = rx.recv().expect("server start");
            (addr, shutdown, thread)
        };
        TestServer {
            addr,
            host_key: public,
            spec,
            log,
            release,
            shutdown: Some(shutdown),
            thread: Some(thread),
        }
    }

    /// A spec with the given behaviour and the default user/password.
    pub fn spec(behaviour: Behaviour) -> ServerSpec {
        ServerSpec {
            behaviour,
            ..Default::default()
        }
    }

    /// The events observed so far.
    pub fn events(&self) -> Vec<Event> {
        self.log.lock().unwrap().clone()
    }

    /// Waits until at least one event matches `pred`; returns whether it
    /// was seen.
    pub fn wait_for(&self, timeout: Duration, pred: impl Fn(&Event) -> bool) -> bool {
        crate::common::wait_until(timeout, || self.events().iter().any(&pred))
    }

    /// Ends a `StallOn` stall.
    pub fn release(&self) {
        self.release.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Stops the server and joins its thread.
    pub fn stop(&mut self) {
        self.release();
        if let Some(shutdown) = self.shutdown.take() {
            shutdown.shutdown("test over".to_string());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A target pointing at `server`, password authentication.
pub fn target_for(server: &TestServer) -> putty_ssh::SshTarget {
    let mut t = putty_ssh::SshTarget::new(server.addr.ip().to_string(), server.spec.user.clone());
    t.port = server.addr.port();
    t.auth = putty_ssh::AuthMode::Password(putty_ssh::SecretString::new(server.spec.password.clone()));
    t
}
