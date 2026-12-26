//! SSH agent support: `list_agent_identities` against the real Windows
//! OpenSSH agent pipe, and a full in-process agent (russh's agent server
//! speaking the agent wire protocol over a named pipe) used for listing,
//! signing and `AuthMode::Agent` authentication.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::server::{Behaviour, Event, TestServer, target_for};
use common::{temp_dir, wait_until};
use putty_ssh::russh::keys::agent::client::AgentClient;
use putty_ssh::russh::keys::key::safe_rng;
use putty_ssh::russh::keys::ssh_key::{Algorithm, LineEnding, PrivateKey};
use putty_ssh::{
    AuthMode, ConnectError, HostKeyPolicy, ScriptedPrompter, SecretString, SshTarget,
    OPENSSH_AGENT_PIPE, connect_with_info, default_agent_pipes, list_agent_identities,
};

const WAIT: Duration = Duration::from_secs(10);

/// An in-process SSH agent on a Windows named pipe, backed by russh's
/// agent server (`putty_ssh::russh::keys::agent::serve`).
struct TestAgent {
    pipe: String,
    runtime: Option<tokio::runtime::Runtime>,
}

impl TestAgent {
    /// Starts serving on `\\.\pipe\putty-rs-test-agent-<pid>-<n>` and waits
    /// until a client could connect.
    fn start() -> TestAgent {
        let pipe = format!(
            r"\\.\pipe\putty-rs-test-agent-{}-{}",
            std::process::id(),
            uuid()
        );
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("agent runtime");
        {
            let pipe = pipe.clone();
            runtime.block_on(async move {
                // The first pipe instance must exist before clients connect;
                // `serve` creates the following ones as it accepts. Each
                // instance is only handed to the server once a client has
                // actually connected: creating an instance is synchronous,
                // so yielding unconnected instances would make `serve`
                // spin, creating instances and tasks without bound.
                let first =
                    tokio::net::windows::named_pipe::ServerOptions::new().create(&pipe).expect("pipe");
                let listener = futures::stream::unfold(Some(first), move |prev| {
                    let pipe = pipe.clone();
                    async move {
                        let server = match prev {
                            Some(first) => Ok(first),
                            None => {
                                tokio::net::windows::named_pipe::ServerOptions::new().create(&pipe)
                            }
                        };
                        match server {
                            Ok(server) => {
                                if server.connect().await.is_err() {
                                    return None;
                                }
                                Some((Ok(server), None))
                            }
                            Err(e) => Some((Err(e), None)),
                        }
                    }
                });
                tokio::spawn(putty_ssh::russh::keys::agent::server::serve(
                    Box::pin(listener),
                    (),
                ));
            });
        }
        // Wait for the pipe to exist.
        assert!(
            wait_until(WAIT, || std::fs::metadata(&pipe).is_ok()),
            "the agent pipe never appeared"
        );
        TestAgent {
            pipe,
            runtime: Some(runtime),
        }
    }

    /// Runs `f` on the agent's runtime (the pipe belongs to it). The
    /// closure returns a boxed future so it can borrow the client.
    fn with_client<T: Send + 'static>(
        &self,
        f: impl for<'a> FnOnce(
            &'a mut AgentClient<Box<dyn putty_ssh::russh::keys::agent::client::AgentStream + Send + Unpin>>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>,
    ) -> T {
        let pipe = self.pipe.clone();
        let runtime = self.runtime.as_ref().expect("agent runtime");
        runtime.block_on(async move {
            let mut client = AgentClient::connect_named_pipe(pipe.as_str())
                .await
                .expect("agent client")
                .dynamic();
            f(&mut client).await
        })
    }

    /// Adds a key to the agent (as `ssh-add` would).
    fn add(&self, key: &PrivateKey) {
        let key = key.clone();
        self.with_client(move |client| {
            Box::pin(async move {
                client.add_identity(&key, &[]).await.expect("add_identity");
            })
        });
    }

    fn stop(&mut self) {
        self.runtime.take();
    }
}

impl Drop for TestAgent {
    fn drop(&mut self) {
        self.stop();
    }
}

fn uuid() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::SeqCst)
}

fn ed25519() -> PrivateKey {
    PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).expect("key")
}

/// The keys the real Windows OpenSSH agent holds, according to `ssh-add -l`.
fn ssh_add_output() -> Option<(i32, String)> {
    let out = std::process::Command::new("ssh-add").args(["-l"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    Some((out.status.code().unwrap_or(0), text))
}

#[test]
fn real_windows_agent_pipe_is_listed() {
    // The function must work whether or not the `ssh-agent` service is
    // running and whether or not it holds keys (this machine's agent is
    // running and empty).
    let listed = list_agent_identities(&default_agent_pipes());
    eprintln!(
        "list_agent_identities(default pipes) = {:?}",
        listed.iter().map(|(k, c)| (putty_ssh::fingerprint(k), c.clone())).collect::<Vec<_>>()
    );
    if let Some((code, text)) = ssh_add_output() {
        match code {
            // 1 = "The agent has no identities."
            1 => assert!(listed.is_empty(), "ssh-add -l says no identities, we got {listed:?}"),
            // 0 = identities: every ssh-add key must appear in our list
            // (we may additionally see Pageant keys).
            0 => {
                for line in text.lines() {
                    let fp = line.split_whitespace().nth(1).unwrap_or("");
                    if fp.is_empty() {
                        continue;
                    }
                    assert!(
                        listed.iter().any(|(k, _)| putty_ssh::fingerprint(k) == fp),
                        "ssh-add -l lists {fp}, list_agent_identities does not: {listed:?}"
                    );
                }
            }
            // 2 = no agent running: pipes are skipped, list is empty.
            _ => assert!(listed.is_empty(), "no agent running, yet: {listed:?}"),
        }
    } else {
        eprintln!("ssh-add not found: only checking that listing does not fail");
    }
    assert!(
        default_agent_pipes().contains(&OPENSSH_AGENT_PIPE.to_string()),
        "the default pipe list starts with the Windows OpenSSH agent"
    );
}

#[test]
fn in_process_agent_serves_identities_over_a_named_pipe() {
    let mut agent = TestAgent::start();
    let empty = list_agent_identities(std::slice::from_ref(&agent.pipe));
    assert!(empty.is_empty(), "a fresh agent holds no keys: {empty:?}");

    let k1 = ed25519();
    let k2 = ed25519();
    agent.add(&k1);
    agent.add(&k2);
    let listed = list_agent_identities(std::slice::from_ref(&agent.pipe));
    assert_eq!(listed.len(), 2, "{listed:?}");
    // russh's agent server always reports an empty comment.
    for (key, comment) in &listed {
        assert_eq!(comment, "", "{key:?}");
    }
    for key in [k1.public_key(), k2.public_key()] {
        assert!(
            listed.iter().any(|(k, _)| k.key_data() == key.key_data()),
            "{} missing from {:?}",
            putty_ssh::fingerprint(key),
            listed
        );
    }

    // An unknown pipe is skipped, not an error.
    let dead = format!(r"\\.\pipe\putty-rs-no-such-agent-{}", uuid());
    assert!(list_agent_identities(&[dead]).is_empty());
    // An empty list means the default pipes, which include the real agent.
    assert!(list_agent_identities(&[]).is_empty() == list_agent_identities(&default_agent_pipes()).is_empty());
    agent.stop();
}

/// The signatures an agent makes verify cryptographically: the session
/// below only succeeds when the agent signs correctly, so signing is
/// checked end to end by the server accepting the key.
#[test]
fn agent_authenticates_a_session() {
    let key = ed25519();
    let mut agent = TestAgent::start();
    agent.add(&key);

    let mut spec = TestServer::spec(Behaviour::Echo);
    spec.allowed_keys = vec![key.public_key().clone()];
    let server = TestServer::start(spec);
    let dir = temp_dir();

    let mut target = target_for(&server);
    target.known_hosts_path = Some(dir.path().join("known_hosts"));
    target.host_key_policy = HostKeyPolicy::AcceptNew;
    target.agent_pipes = vec![agent.pipe.clone()];
    target.auth = AuthMode::Agent;

    // Agent authentication signs the handshake: the key is in the agent,
    // not in a file.
    let (mut session, info) = connect_with_info(&target, Arc::new(ScriptedPrompter::cancel_all()), trust())
        .expect("agent authentication");
    assert_eq!(info.auth_method(), Some("publickey (agent)".to_string()));
    assert!(server.wait_for(WAIT, |e| matches!(e, Event::AuthPubkey { ok: true, .. })));
    session.writer.write_all(b"via agent").unwrap();
    let (got, reader) = common::read_exact(std::mem::replace(&mut session.reader, Box::new(common::NullReader)), 9, WAIT);
    session.reader = reader;
    assert_eq!(got, b"via agent");
    drop(session);

    // A key the agent does not hold is not offered...
    target.auth = AuthMode::Agent;
    let other = ed25519();
    let mut other_agent = TestAgent::start();
    other_agent.add(&other);
    let mut wrong = target.clone();
    wrong.agent_pipes = vec![other_agent.pipe.clone()];
    let err = connect_with_info(&wrong, Arc::new(ScriptedPrompter::cancel_all()), trust())
        .err()
        .expect("no matching key");
    assert!(matches!(err, ConnectError::Auth { ref attempted, .. } if attempted.contains(&"agent".to_string())), "{err:?}");
    assert!(!err.is_host_key_rejected());

    // ... and a pipe that cannot be opened is reported as an auth failure
    // with "agent" among the attempted methods.
    let mut dead = target.clone();
    dead.agent_pipes = vec![format!(r"\\.\pipe\putty-rs-no-such-agent-{}", uuid())];
    let err = connect_with_info(&dead, Arc::new(ScriptedPrompter::cancel_all()), trust())
        .err()
        .expect("no agent");
    assert!(matches!(err, ConnectError::Auth { .. }), "{err:?}");

    // Auto mode skips the dead agent and succeeds with the password.
    let prompter = Arc::new(ScriptedPrompter::new(vec![Some("pw".to_string())]));
    let mut auto = target.clone();
    auto.auth = AuthMode::Auto;
    auto.agent_pipes = vec![format!(r"\\.\pipe\putty-rs-no-such-agent-{}", uuid())];
    auto.use_default_identities = false;
    let (session, info) = connect_with_info(&auto, prompter.clone(), trust()).expect("auto falls back");
    assert_eq!(info.auth_method(), Some("password".to_string()));
    let requests = prompter.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    drop(session);

    // Auto mode finds the agent before the identity files and the password.
    let prompter = Arc::new(ScriptedPrompter::cancel_all());
    let mut auto = target.clone();
    auto.auth = AuthMode::Auto;
    auto.use_default_identities = false;
    let (session, info) =
        connect_with_info(&auto, prompter.clone(), trust()).expect("auto uses the agent");
    assert_eq!(info.auth_method(), Some("publickey (agent)".to_string()));
    assert!(prompter.requests().is_empty(), "no password was needed");
    drop(session);

    agent.stop();
    other_agent.stop();
}

fn trust() -> Arc<dyn putty_ssh::HostKeyChecker> {
    common::trust_everything()
}

/// A hostile fake agent: answers every request with a frame whose declared
/// length is `0x7FFF_FFFF` and then streams junk. Regression guard: the
/// client must reject the frame on its declared length before allocating,
/// so listing stays bounded and fast.
struct BadAgent {
    pipe: String,
    runtime: Option<tokio::runtime::Runtime>,
}

impl BadAgent {
    fn start() -> BadAgent {
        let pipe = format!(r"\\.\pipe\putty-rs-bad-agent-{}-{}", std::process::id(), uuid());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("bad agent runtime");
        {
            let pipe = pipe.clone();
            runtime.block_on(async move {
                // One instance per request is enough here: the client
                // opens the pipe once, fails on the response and gives up.
                let mut server =
                    tokio::net::windows::named_pipe::ServerOptions::new().create(&pipe).expect("pipe");
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    while server.connect().await.is_ok() {
                        let mut frame = [0u8; 4];
                        if server.read_exact(&mut frame).await.is_err() {
                            break;
                        }
                        let len = u32::from_be_bytes(frame) as usize;
                        let mut body = vec![0u8; len.min(1024)];
                        if len > 0 && server.read_exact(&mut body).await.is_err() {
                            break;
                        }
                        // Reply: absurd declared length, then junk.
                        if server
                            .write_all(&[0x7f, 0xff, 0xff, 0xff])
                            .await
                            .is_err()
                        {
                            break;
                        }
                        let junk = vec![0xa5u8; 4096];
                        for _ in 0..64 {
                            if server.write_all(&junk).await.is_err() {
                                break;
                            }
                        }
                        // A client that survived this far gets no more data
                        // and a fresh pipe is needed for the next one.
                        server = match tokio::net::windows::named_pipe::ServerOptions::new()
                            .create(&pipe)
                        {
                            Ok(next) => next,
                            Err(_) => break,
                        };
                    }
                });
            });
        }
        assert!(
            wait_until(WAIT, || std::fs::metadata(&pipe).is_ok()),
            "the bad agent pipe never appeared"
        );
        BadAgent {
            pipe,
            runtime: Some(runtime),
        }
    }

    fn stop(&mut self) {
        self.runtime.take();
    }
}

impl Drop for BadAgent {
    fn drop(&mut self) {
        self.stop();
    }
}

#[test]
fn a_hostile_agent_announcing_a_huge_length_is_rejected_without_allocating() {
    let mut agent = BadAgent::start();
    let started = std::time::Instant::now();
    let listed = list_agent_identities(std::slice::from_ref(&agent.pipe));
    let took = started.elapsed();
    assert!(listed.is_empty(), "the bad pipe must be skipped, got {listed:?}");
    assert!(took < Duration::from_secs(3), "rejection took {took:?}");
    eprintln!("hostile agent rejected after {took:?}");
    agent.stop();
}

/// `SshTarget` serialises no secrets and the agent pipe list round-trips.
#[test]
fn target_defaults_and_agent_pipes() {
    let mut target = SshTarget::new("h", "u");
    assert_eq!(target.effective_agent_pipes(), default_agent_pipes());
    target.agent_pipes = vec!["pipe-a".to_string(), "pageant".to_string()];
    assert_eq!(target.effective_agent_pipes(), vec!["pipe-a".to_string(), "pageant".to_string()]);
    // An explicit password is a secret: never in Debug.
    target.auth = AuthMode::Password(SecretString::new("hunter2".into()));
    assert!(!format!("{target:?}").contains("hunter2"));
    let _ = LineEnding::LF;
}
