//! Tests against an in-process russh server on `127.0.0.1` with a fresh
//! host key: authentication, channel set-up, data flow, flow control, exit
//! status, disconnects, keepalives, jump hosts, host key policies and
//! teardown.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::server::{Behaviour, Event, TestServer, target_for};
use common::{
    bulk_bytes, handle_count, read_exact, read_to_end, read_until, temp_dir, thread_count,
    threads_named, trust_everything, wait_count_at_most, wait_until,
};
use putty_ssh::russh::keys::key::safe_rng;
use putty_ssh::russh::keys::ssh_key::{Algorithm, LineEnding, PrivateKey};
use putty_ssh::{
    AuthMode, ConnectError, ExitStatus, HostKeyDecision, HostKeyLookup, HostKeyPolicy, KnownHosts,
    ScriptedPrompter, SecretString, SshTarget, connect, connect_with_info, fingerprint,
    public_key_line,
};

const WAIT: Duration = Duration::from_secs(10);

/// `read_exact` on `session.reader`, putting the reader back.
macro_rules! expect_bytes {
    ($session:expr, $len:expr) => {{
        let (data, reader) = read_exact(
            std::mem::replace(&mut $session.reader, Box::new(common::NullReader)),
            $len,
            WAIT,
        );
        $session.reader = reader;
        data
    }};
    ($session:expr, $len:expr, $timeout:expr) => {{
        let (data, reader) = read_exact(
            std::mem::replace(&mut $session.reader, Box::new(common::NullReader)),
            $len,
            $timeout,
        );
        $session.reader = reader;
        data
    }};
}

/// Reads until EOF and returns everything read.
macro_rules! expect_eof {
    ($session:expr) => {{
        let reader = std::mem::replace(&mut $session.reader, Box::new(common::NullReader));
        read_to_end(reader, WAIT)
    }};
}

fn setup(behaviour: Behaviour) -> (TestServer, SshTarget, tempfile::TempDir) {
    let server = TestServer::start(TestServer::spec(behaviour));
    let dir = temp_dir();
    let mut target = target_for(&server);
    target.known_hosts_path = Some(dir.path().join("known_hosts"));
    target.host_key_policy = HostKeyPolicy::AcceptNew;
    target.cols = 100;
    target.rows = 30;
    target.term = "xterm-256color".to_string();
    target.env = vec![
        ("LANG".to_string(), "C.UTF-8".to_string()),
        ("PUTTY_TEST".to_string(), "1".to_string()),
    ];
    target.keepalive = Duration::from_secs(5);
    target.connect_timeout = Duration::from_secs(20);
    target.use_default_identities = false;
    (server, target, dir)
}

fn known_hosts(target: &SshTarget) -> Arc<KnownHosts> {
    Arc::new(KnownHosts::load(&target.known_hosts_path_or_default()).expect("known_hosts"))
}

fn scripted(answers: Vec<Option<String>>) -> Arc<ScriptedPrompter> {
    Arc::new(ScriptedPrompter::new(answers))
}

fn write_key(dir: &tempfile::TempDir, name: &str, key: &PrivateKey, le: LineEnding) -> std::path::PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, key.to_openssh(le).unwrap().as_bytes()).unwrap();
    path
}

fn ed25519() -> PrivateKey {
    PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap()
}

fn target_for_key(server: &TestServer, dir: &tempfile::TempDir, key: &std::path::Path) -> SshTarget {
    let mut target = target_for(server);
    target.known_hosts_path = Some(dir.path().join("known_hosts"));
    target.host_key_policy = HostKeyPolicy::AcceptNew;
    target.auth = AuthMode::key(key);
    target
}

#[test]
fn password_success_requests_pty_env_and_shell_and_round_trips() {
    let (server, target, _dir) = setup(Behaviour::Echo);
    let before = Instant::now();
    let (mut session, info) =
        connect_with_info(&target, scripted(vec![]), known_hosts(&target)).expect("connect");
    assert!(before.elapsed() < WAIT, "connect took {:?}", before.elapsed());

    assert!(server.wait_for(WAIT, |e| matches!(e, Event::Shell)), "{:?}", server.events());
    let events = server.events();
    let modes = events.iter().find_map(|e| match e {
        Event::Pty { modes, .. } => Some(modes.clone()),
        _ => None,
    });
    let expected = vec![
        Event::AuthNone { user: "alice".into() },
        Event::AuthPassword { user: "alice".into(), ok: true },
        Event::ChannelOpen,
        Event::Pty {
            term: "xterm-256color".into(),
            cols: 100,
            rows: 30,
            modes: modes.clone().expect("pty event"),
        },
        Event::Env { name: "LANG".into(), value: "C.UTF-8".into() },
        Event::Env { name: "PUTTY_TEST".into(), value: "1".into() },
        Event::Shell,
    ];
    assert_eq!(events, expected);
    // Sensible terminal modes: ^C intr, DEL erase, echo on, UTF-8 line discipline.
    let modes = modes.unwrap();
    assert!(modes.contains(&(1, 3)), "{modes:?}"); // VINTR = ^C
    assert!(modes.contains(&(3, 127)), "{modes:?}"); // VERASE = DEL
    assert!(modes.contains(&(53, 1)), "{modes:?}"); // ECHO
    assert!(modes.contains(&(42, 1)), "{modes:?}"); // IUTF8
    assert!(!modes.contains(&(0, 0)), "{modes:?}"); // TTY_OP_END is not a pair

    assert_eq!(info.auth_method(), Some("password".to_string()));
    assert_eq!(info.host_key(), Some(server.host_key.clone()));
    assert_eq!(info.fingerprint(), Some(fingerprint(&server.host_key)));
    assert_eq!(info.host(), "127.0.0.1");
    assert_eq!(info.port(), server.addr.port());
    assert_eq!(info.user(), "alice");
    assert!(info.has_pty());
    assert!(info.key_exchange().is_some());
    assert!(info.cipher().is_some());
    assert!(info.host_key_algorithm().is_some());
    assert!(
        info.server_version().unwrap().starts_with("SSH-2.0-"),
        "{:?}",
        info.server_version()
    );
    assert!(info.close_reason().is_none());

    // Round trip, in odd-sized pieces.
    session.writer.write_all(b"hello ").unwrap();
    session.writer.write_all(b"\r\nworld").unwrap();
    assert_eq!(expect_bytes!(session, 13), b"hello \r\nworld");
    assert_eq!(session.control.exit_status(), None);
    assert!(session.control.wait_exit(200).is_none());

    drop(session);
    assert!(server.wait_for(WAIT, |e| matches!(e, Event::Close)), "server saw {:?}", server.events());
    // The key was remembered as `[127.0.0.1]:<port> ssh-ed25519 ...`.
    let file = std::fs::read_to_string(target.known_hosts_path_or_default()).unwrap();
    assert_eq!(file.lines().count(), 1, "{file}");
    assert!(file.starts_with(&format!("[127.0.0.1]:{} ", server.addr.port())), "{file}");
    assert!(file.contains(&public_key_line(&server.host_key, "")), "{file}");
    let kh = known_hosts(&target);
    assert_eq!(
        kh.lookup("127.0.0.1", server.addr.port(), &server.host_key),
        HostKeyLookup::Match
    );
}

#[test]
fn password_failure_is_an_auth_error_without_prompting() {
    let (server, target, _dir) = setup(Behaviour::Echo);
    let mut target = target;
    target.auth = AuthMode::Password(SecretString::new("wrong".into()));
    let prompter = scripted(vec![]);
    let err = connect(&target, prompter.clone(), known_hosts(&target))
        .err()
        .expect("must fail");
    assert!(matches!(err, ConnectError::Auth { .. }), "{err:?}");
    assert!(err.is_auth_failure());
    let msg = err.to_string();
    assert!(
        msg.starts_with("Authentication failed for alice@127.0.0.1 (tried password)"),
        "{msg}"
    );
    assert!(msg.contains("keyboard-interactive"), "{msg}");
    assert!(prompter.requests().is_empty(), "no prompt with an explicit password");
    assert!(server.wait_for(WAIT, |e| matches!(e, Event::AuthPassword { ok: false, .. })));
}

#[test]
fn auto_mode_falls_through_to_password_prompt() {
    let (server, target, _dir) = setup(Behaviour::Echo);
    let mut target = target;
    target.auth = AuthMode::Auto;
    // An identity file the server does not know, then the password prompt.
    let dir = temp_dir();
    let key = ed25519();
    let path = write_key(&dir, "id_ed25519", &key, LineEnding::LF);
    target.identity_files = vec![path];
    let prompter = scripted(vec![Some("pw".to_string())]);
    let (session, info) = connect_with_info(&target, prompter.clone(), known_hosts(&target))
        .expect("connect with the prompted password");
    assert_eq!(info.auth_method(), Some("password".to_string()));
    assert!(info.warnings().is_empty(), "{:?}", info.warnings());
    let requests = prompter.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!(requests[0].secret);
    assert!(requests[0].message.contains("alice@127.0.0.1"), "{}", requests[0].message);
    drop(session);
    let events = server.events();
    assert!(events.contains(&Event::AuthPubkey {
        user: "alice".into(),
        key: key.public_key().clone(),
        ok: false
    }));
    assert!(events.contains(&Event::AuthPassword { user: "alice".into(), ok: true }));
}

#[test]
fn auto_mode_skips_a_locked_key_the_user_declines_to_unlock() {
    let (_server, mut target, _dir) = setup(Behaviour::Echo);
    target.auth = AuthMode::Auto;
    let dir = temp_dir();
    let locked = ed25519().encrypt(&mut safe_rng(), "secret").unwrap();
    let path = dir.path().join("locked");
    std::fs::write(&path, locked.to_openssh(LineEnding::LF).unwrap().as_bytes()).unwrap();
    target.identity_files = vec![path];
    // No answer for the passphrase, then the password.
    let prompter = scripted(vec![None, Some("pw".to_string())]);
    let (session, info) = connect_with_info(&target, prompter.clone(), known_hosts(&target))
        .expect("declining a passphrase skips the key");
    assert_eq!(info.auth_method(), Some("password".to_string()));
    assert!(info.warnings().is_empty(), "{:?}", info.warnings());
    drop(session);
    let requests = prompter.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert!(requests[0].message.contains("Enter passphrase for key"), "{}", requests[0].message);
}

#[test]
fn auto_mode_warns_about_an_unusable_identity_file() {
    let (_server, mut target, _dir) = setup(Behaviour::Echo);
    target.auth = AuthMode::Auto;
    let dir = temp_dir();
    let junk = dir.path().join("junk");
    std::fs::write(&junk, b"not a key").unwrap();
    target.identity_files = vec![junk.clone()];
    let (session, info) =
        connect_with_info(&target, scripted(vec![Some("pw".into())]), known_hosts(&target))
            .expect("junk file is only a warning");
    assert_eq!(info.auth_method(), Some("password".to_string()));
    assert_eq!(info.warnings().len(), 1, "{:?}", info.warnings());
    assert!(info.warnings()[0].contains(&junk.display().to_string()), "{:?}", info.warnings());
    drop(session);
}

#[test]
fn public_key_success_and_failure() {
    let key = ed25519();
    let mut spec = TestServer::spec(Behaviour::Echo);
    spec.allowed_keys = vec![key.public_key().clone()];
    let server = TestServer::start(spec);
    let dir = temp_dir();
    let key_file = write_key(&dir, "id_ed25519", &key, LineEnding::LF);
    let mut target = target_for_key(&server, &dir, &key_file);

    let (session, info) = connect_with_info(&target, scripted(vec![]), known_hosts(&target))
        .expect("public key auth");
    assert_eq!(
        info.auth_method(),
        Some(format!("publickey {}", key_file.display()))
    );
    drop(session);

    // A key the server does not know.
    let other = ed25519();
    let other_file = write_key(&dir, "other", &other, LineEnding::CRLF);
    target.auth = AuthMode::key(&other_file);
    let err = connect(&target, scripted(vec![]), known_hosts(&target))
        .err()
        .expect("must fail");
    assert!(matches!(err, ConnectError::Auth { .. }), "{err:?}");
    assert!(
        err.to_string().contains(&format!("publickey {}", other_file.display())),
        "{err}"
    );

    // A key file that does not exist is a key error, not an auth error.
    target.auth = AuthMode::key(dir.path().join("missing"));
    let err = connect(&target, scripted(vec![]), known_hosts(&target))
        .err()
        .expect("must fail");
    assert!(matches!(err, ConnectError::Key { .. }), "{err:?}");
    assert!(!err.is_auth_failure());
}

#[test]
fn encrypted_key_prompts_for_passphrase_and_retries() {
    let key = ed25519();
    let mut spec = TestServer::spec(Behaviour::Echo);
    spec.allowed_keys = vec![key.public_key().clone()];
    let server = TestServer::start(spec);
    let dir = temp_dir();
    let path = dir.path().join("encrypted");
    let pem = key
        .encrypt(&mut safe_rng(), "open sesame")
        .unwrap()
        .to_openssh(LineEnding::LF)
        .unwrap();
    std::fs::write(&path, pem.as_bytes()).unwrap();

    // Declining the passphrase cancels.
    let err = connect(&target_for_key(&server, &dir, &path), scripted(vec![None]), trust_everything())
        .err()
        .expect("must fail");
    assert_eq!(err, ConnectError::Cancelled, "{err:?}");

    // A wrong answer, then the right one.
    let prompter = scripted(vec![Some("nope".to_string()), Some("open sesame".to_string())]);
    let (session, info) = connect_with_info(
        &target_for_key(&server, &dir, &path),
        prompter.clone(),
        trust_everything(),
    )
    .expect("connect");
    assert!(info.auth_method().unwrap().starts_with("publickey"));
    drop(session);
    let requests = prompter.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert!(requests.iter().all(|r| r.secret));
    assert!(!requests[0].message.starts_with("Wrong passphrase"), "{}", requests[0].message);
    assert!(requests[1].message.starts_with("Wrong passphrase"), "{}", requests[1].message);
}

/// The passphrase stored with the key is used first; a wrong one is
/// retried through the prompt.
#[test]
fn key_with_stored_passphrase() {
    let key = ed25519();
    let mut spec = TestServer::spec(Behaviour::Echo);
    spec.allowed_keys = vec![key.public_key().clone()];
    let server = TestServer::start(spec);
    let dir = temp_dir();
    let path = dir.path().join("encrypted");
    let pem = key
        .encrypt(&mut safe_rng(), "right")
        .unwrap()
        .to_openssh(LineEnding::LF)
        .unwrap();
    std::fs::write(&path, pem.as_bytes()).unwrap();

    let mut target = target_for_key(&server, &dir, &path);
    target.auth = AuthMode::key_with_passphrase(&path, "right");
    let (session, _info) = connect_with_info(&target, scripted(vec![]), trust_everything())
        .expect("stored passphrase");
    drop(session);

    target.auth = AuthMode::key_with_passphrase(&path, "wrong");
    let prompter = scripted(vec![Some("wrong".to_string()), Some("right".to_string())]);
    let (session, _info) =
        connect_with_info(&target, prompter.clone(), trust_everything()).expect("retry");
    drop(session);
    let requests = prompter.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert!(requests[0].message.starts_with("Wrong passphrase"), "{}", requests[0].message);

    // Three wrong answers in all give up with WrongPassphrase.
    target.auth = AuthMode::key_with_passphrase(&path, "nope");
    let err = connect(&target, scripted(vec![Some("a".into()), Some("b".into())]), trust_everything())
        .err()
        .expect("must fail");
    assert!(
        matches!(err, ConnectError::Key { ref message } if message.contains("Wrong passphrase")),
        "{err:?}"
    );
}

#[test]
fn window_change_reaches_the_server_with_the_latest_size() {
    let (server, target, _dir) = setup(Behaviour::Echo);
    let (mut session, _info) =
        connect_with_info(&target, scripted(vec![]), known_hosts(&target)).unwrap();
    assert!(server.wait_for(WAIT, |e| matches!(e, Event::Shell)));
    session.control.resize(132, 43).unwrap();
    assert!(server.wait_for(WAIT, |e| matches!(e, Event::WindowChange { cols: 132, rows: 43 })));
    session.control.resize(200, 50).unwrap();
    session.control.resize(201, 51).unwrap();
    assert!(server.wait_for(WAIT, |e| matches!(e, Event::WindowChange { cols: 201, rows: 51 })));
    // The connection still works afterwards.
    session.writer.write_all(b"after resize").unwrap();
    assert_eq!(expect_bytes!(session, 12), b"after resize");
}

#[test]
fn exit_status_propagates_and_ends_the_stream() {
    let (server, target, _dir) = setup(Behaviour::ExitOn { trigger: b'x', code: 7 });
    let (mut session, _info) =
        connect_with_info(&target, scripted(vec![]), known_hosts(&target)).unwrap();
    assert_eq!(session.control.exit_status(), None);
    session.writer.write_all(b"x").unwrap();
    assert!(session.control.wait_exit(10_000).expect("exit status") == ExitStatus::Code(7));
    assert_eq!(session.control.exit_status(), Some(ExitStatus::Code(7)));
    assert!(expect_eof!(session).is_empty(), "EOF after the exit status");
    // Nothing else was said, and the server saw its own script through.
    assert!(server.wait_for(WAIT, |e| matches!(e, Event::ExitStatus { code: 7 })));
    assert_eq!(session.control.wait_exit(200), Some(ExitStatus::Code(7)));
}

#[test]
fn exit_signal_propagates() {
    let (server, target, _dir) = setup(Behaviour::SignalOn {
        trigger: b'x',
        signal: putty_ssh::russh::Sig::TERM,
    });
    let (mut session, _info) =
        connect_with_info(&target, scripted(vec![]), known_hosts(&target)).unwrap();
    session.writer.write_all(b"x").unwrap();
    assert_eq!(
        session.control.wait_exit(10_000).expect("exit signal"),
        ExitStatus::Signal("TERM".to_string())
    );
    assert!(expect_eof!(session).is_empty());
    assert!(server.wait_for(WAIT, |e| matches!(e, Event::ExitSignal { signal } if signal == "TERM")));
}

#[test]
fn exec_instead_of_shell() {
    let (server, target, _dir) = setup(Behaviour::ExitOn { trigger: b'x', code: 3 });
    let mut target = target;
    target.command = Some("echo hi".to_string());
    target.want_pty = false;
    let (mut session, info) =
        connect_with_info(&target, scripted(vec![]), known_hosts(&target)).unwrap();
    assert_eq!(info.command(), Some("echo hi"));
    assert!(!info.has_pty());
    assert!(server.wait_for(WAIT, |e| matches!(e, Event::Exec { command } if command == "echo hi")));
    let events = server.events();
    assert!(
        !events.iter().any(|e| matches!(e, Event::Pty { .. } | Event::Shell)),
        "{events:?}"
    );
    session.writer.write_all(b"x").unwrap();
    assert_eq!(session.control.wait_exit(10_000), Some(ExitStatus::Code(3)));
}

#[test]
fn refused_shell_is_a_channel_error() {
    let (_server, target, _dir) = setup(Behaviour::RefuseShell);
    let err = connect(&target, scripted(vec![]), known_hosts(&target))
        .err()
        .expect("must fail");
    assert!(matches!(err, ConnectError::Channel { .. }), "{err:?}");
    assert!(err.to_string().contains("shell request was denied"), "{err}");
}

/// Compares two byte strings, reporting only where they differ (they may be
/// megabytes).
fn assert_same(got: &[u8], expected: &[u8], what: &str) {
    if got == expected {
        return;
    }
    let at = got
        .iter()
        .zip(expected)
        .position(|(a, b)| a != b)
        .unwrap_or(got.len().min(expected.len()));
    panic!(
        "{what}: got {} bytes, expected {}; first difference at {at}: got {:02x?}, expected {:02x?}",
        got.len(),
        expected.len(),
        &got[at..(at + 8).min(got.len())],
        &expected[at..(at + 8).min(expected.len())]
    );
}

#[test]
fn bulk_transfer_of_4mb_is_not_corrupted() {
    // 4 MiB and a change, so the last chunk is partial.
    let bytes = 4 * 1024 * 1024 + 12345;
    let (server, target, _dir) = setup(Behaviour::Bulk { trigger: b'B', bytes });
    let (mut session, _info) =
        connect_with_info(&target, scripted(vec![]), known_hosts(&target)).unwrap();
    let started = Instant::now();
    session.writer.write_all(b"B").unwrap();
    // The trigger comes back first, then the bulk data.
    assert_eq!(expect_bytes!(session, 1), b"B");
    let got = expect_bytes!(session, bytes, Duration::from_secs(180));
    assert_same(&got, &bulk_bytes(bytes), "bulk data");
    // Echo still works after the bulk data.
    session.writer.write_all(b"tail").unwrap();
    assert_eq!(expect_bytes!(session, 4), b"tail");
    eprintln!("{} bytes in {:.2?}", bytes, started.elapsed());
    drop(session);
    assert!(server.wait_for(WAIT, |e| matches!(e, Event::Close)));
}

#[test]
fn large_client_to_server_transfer_is_echoed_back() {
    let (server, target, _dir) = setup(Behaviour::Echo);
    let (mut session, _info) =
        connect_with_info(&target, scripted(vec![]), known_hosts(&target)).unwrap();
    let payload = bulk_bytes(1024 * 1024 + 7);
    let total = payload.len();
    // Write in a thread (write_all only blocks past 16 MiB of queued data).
    let writer = std::mem::replace(&mut session.writer, Box::new(common::NullWriter));
    std::thread::spawn(move || {
        let mut writer = writer;
        for chunk in payload.chunks(40 * 1024) {
            writer.write_all(chunk).unwrap();
        }
    });
    let (got, reader) = read_exact(
        std::mem::replace(&mut session.reader, Box::new(common::NullReader)),
        total,
        Duration::from_secs(180),
    );
    session.reader = reader;
    assert_eq!(got, bulk_bytes(total));
    // The writer was dropped with its thread: the session must still answer.
    session.control.terminate();
    assert!(expect_eof!(session).is_empty());
    drop(server);
}

#[test]
fn server_disconnect_gives_eof_and_lost_code() {
    let (_server, target, _dir) = setup(Behaviour::DropOn { trigger: b'!' });
    let (mut session, info) =
        connect_with_info(&target, scripted(vec![]), known_hosts(&target)).unwrap();
    session.writer.write_all(b"alive").unwrap();
    assert_eq!(expect_bytes!(session, 5), b"alive");
    session.writer.write_all(b"!").unwrap();
    assert!(expect_eof!(session).is_empty(), "EOF after the drop");
    assert_eq!(
        session.control.wait_exit(u32::try_from(WAIT.as_millis()).unwrap()),
        Some(ExitStatus::Code(255))
    );
    assert!(info.close_reason().is_some());
}

#[test]
fn terminate_closes_the_channel_and_disconnects() {
    let (server, target, _dir) = setup(Behaviour::Echo);
    let (mut session, info) =
        connect_with_info(&target, scripted(vec![]), known_hosts(&target)).unwrap();
    assert!(server.wait_for(WAIT, |e| matches!(e, Event::Shell)));
    session.control.terminate();
    assert!(expect_eof!(session).is_empty(), "EOF after terminate");
    assert_eq!(session.control.wait_exit(5000), Some(ExitStatus::Code(255)));
    assert_eq!(info.close_reason().as_deref(), Some("Terminated by the user"));
    assert!(server.wait_for(WAIT, |e| matches!(e, Event::Close)), "{:?}", server.events());
    // Writing afterwards fails instead of pretending.
    assert!(session.writer.write_all(b"x").is_err());
}

#[test]
fn keepalive_drops_a_peer_that_stops_answering() {
    let (server, target, _dir) = setup(Behaviour::StallOn { trigger: b'S', secs: 30 });
    let mut target = target;
    target.keepalive = Duration::from_millis(500);
    let (mut session, info) =
        connect_with_info(&target, scripted(vec![]), known_hosts(&target)).unwrap();
    let started = Instant::now();
    session.writer.write_all(b"S").unwrap();
    // Three unanswered keepalives: EOF after ~1.5 s, long before the stall ends.
    let n = expect_eof!(session).len();
    let elapsed = started.elapsed();
    assert_eq!(n, 0);
    assert!(
        elapsed >= Duration::from_millis(1000) && elapsed < Duration::from_secs(10),
        "{elapsed:?}"
    );
    assert!(
        info.close_reason().unwrap().contains("keepalive"),
        "{:?}",
        info.close_reason()
    );
    server.release();
}

#[test]
fn strict_jump_refuses_unknown_key_even_if_destination_accepts_new() {
    let jump = TestServer::start(TestServer::spec(Behaviour::Echo));
    let (_server, mut target, _dir) = setup(Behaviour::Echo);
    let mut via = target_for(&jump);
    via.host_key_policy = HostKeyPolicy::Strict;
    target.host_key_policy = HostKeyPolicy::AcceptNew;
    target.jump = Some(Box::new(via));
    let err = connect(&target, scripted(vec![]), known_hosts(&target))
        .err().expect("jump must reject the unknown key");
    assert!(matches!(err, ConnectError::HostKeyRejected { port, .. } if port == jump.addr.port()), "{err}");
    assert!(known_hosts(&target).is_empty());
}

#[test]
fn jump_host_forwards_the_connection() {
    let jump = TestServer::start(TestServer::spec(Behaviour::Echo));
    let (server, mut target, _dir) = setup(Behaviour::Echo);
    let mut via = target_for(&jump);
    via.known_hosts_path = target.known_hosts_path.clone();
    via.host_key_policy = HostKeyPolicy::AcceptNew;
    target.jump = Some(Box::new(via));
    let (mut session, info) = connect_with_info(&target, scripted(vec![]), known_hosts(&target))
        .expect("connect through the jump host");
    session.writer.write_all(b"through").unwrap();
    assert_eq!(expect_bytes!(session, 7), b"through");
    assert!(
        jump.wait_for(WAIT, |e| matches!(
            e,
            Event::Forward { host, port } if host == "127.0.0.1" && *port == u32::from(server.addr.port())
        )),
        "{:?}",
        jump.events()
    );
    assert!(server.events().contains(&Event::Shell));
    assert_eq!(info.host_key(), Some(server.host_key.clone()));
    // The jump host's key and the destination's key are both remembered.
    drop(session);
    let kh = known_hosts(&target);
    assert_eq!(kh.len(), 2);
    assert_eq!(kh.lookup("127.0.0.1", server.addr.port(), &server.host_key), HostKeyLookup::Match);
    assert_eq!(kh.lookup("127.0.0.1", jump.addr.port(), &jump.host_key), HostKeyLookup::Match);

    // A destination the jump host cannot reach is reported as such (not as
    // a TCP error of our own).
    let mut via = target_for(&jump);
    via.known_hosts_path = target.known_hosts_path.clone();
    via.host_key_policy = HostKeyPolicy::AcceptNew;
    let mut dest = via.clone();
    dest.port = 1; // nothing listens on port 1
    dest.jump = Some(Box::new(via));
    let err = connect(&dest, scripted(vec![]), known_hosts(&target))
        .err()
        .expect("unreachable through jump");
    assert!(
        matches!(err, ConnectError::Channel { ref message } if message.contains("could not forward")),
        "{err:?}"
    );
    // A jump host that is down is a TCP error naming the jump host.
    let mut via = target_for(&jump);
    via.port = 1;
    dest.jump = Some(Box::new(via.clone()));
    dest.port = server.addr.port();
    let err = connect(&dest, scripted(vec![]), known_hosts(&target))
        .err()
        .expect("jump host down");
    assert!(
        matches!(err, ConnectError::Tcp { ref host, port: 1, .. } if host == "127.0.0.1"),
        "{err:?}"
    );
}

#[test]
fn host_key_policies_are_applied() {
    // Strict + empty file: refused.
    let (server, target, dir) = setup(Behaviour::Echo);
    let mut target = target;
    target.host_key_policy = HostKeyPolicy::Strict;
    let err = connect(&target, scripted(vec![]), known_hosts(&target))
        .err()
        .expect("strict refuses");
    match &err {
        ConnectError::HostKeyRejected { host, port, reason } => {
            assert_eq!((host.as_str(), *port), ("127.0.0.1", server.addr.port()));
            assert!(reason.contains("strict host key checking"), "{reason}");
            assert!(reason.contains(&fingerprint(&server.host_key)), "{reason}");
        }
        other => panic!("{other:?}"),
    }
    assert!(err.is_host_key_rejected());

    // Tofu, user says yes: remembered.
    target.host_key_policy = HostKeyPolicy::Tofu;
    let prompter = scripted(vec![Some("yes".to_string())]);
    let (session, _info) =
        connect_with_info(&target, prompter.clone(), known_hosts(&target)).expect("tofu yes");
    drop(session);
    let requests = prompter.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].title, "Unknown host key");
    assert!(requests[0].message.contains(&fingerprint(&server.host_key)), "{}", requests[0].message);
    assert!(requests[0].message.contains("127.0.0.1"), "{}", requests[0].message);
    assert_eq!(requests[0].choices.as_ref().map(Vec::len), Some(3));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("known_hosts")).unwrap().lines().count(),
        1
    );

    // Tofu, user says no: not remembered.
    std::fs::remove_file(dir.path().join("known_hosts")).unwrap();
    let err = connect(&target, scripted(vec![Some("no".to_string())]), known_hosts(&target))
        .err()
        .expect("tofu no");
    assert!(matches!(err, ConnectError::HostKeyRejected { .. }), "{err:?}");
    assert!(!dir.path().join("known_hosts").exists());

    // Tofu, closing the dialog.
    let err = connect(&target, scripted(vec![None]), known_hosts(&target))
        .err()
        .expect("tofu cancel");
    assert!(err.is_host_key_rejected(), "{err:?}");

    // Tofu, "connect once": accepted, not remembered.
    let (session, _info) = connect_with_info(
        &target,
        scripted(vec![Some("once".to_string())]),
        known_hosts(&target),
    )
    .expect("tofu once");
    drop(session);
    assert!(!dir.path().join("known_hosts").exists());

    // A different recorded key: changed key, refused under AcceptNew and Strict.
    let other = ed25519();
    std::fs::write(
        dir.path().join("known_hosts"),
        format!(
            "[127.0.0.1]:{} {}",
            server.addr.port(),
            public_key_line(other.public_key(), "old")
        ),
    )
    .unwrap();
    target.host_key_policy = HostKeyPolicy::AcceptNew;
    let err = connect(&target, scripted(vec![]), known_hosts(&target))
        .err()
        .expect("changed key refused");
    assert!(
        matches!(&err, ConnectError::HostKeyRejected { reason, .. } if reason.contains("has changed")),
        "{err:?}"
    );
    target.host_key_policy = HostKeyPolicy::Strict;
    assert!(connect(&target, scripted(vec![]), known_hosts(&target)).is_err());

    // Tofu, user replaces the stored key.
    target.host_key_policy = HostKeyPolicy::Tofu;
    let prompter = scripted(vec![Some("replace".to_string())]);
    let (session, _info) =
        connect_with_info(&target, prompter.clone(), known_hosts(&target)).expect("replace");
    drop(session);
    let requests = prompter.requests();
    assert_eq!(requests[0].title, "Host key has changed");
    let file = std::fs::read_to_string(dir.path().join("known_hosts")).unwrap();
    assert_eq!(file.lines().count(), 1, "{file}");
    assert!(file.contains(&public_key_line(&server.host_key, "")), "{file}");
    assert!(!file.contains(&public_key_line(other.public_key(), "")), "{file}");
    // Now the key is simply known.
    target.host_key_policy = HostKeyPolicy::Strict;
    let (session, _info) =
        connect_with_info(&target, scripted(vec![]), known_hosts(&target)).expect("known key");
    drop(session);
}

#[test]
fn custom_checker_decides_and_explains() {
    let (server, target, _dir) = setup(Behaviour::Echo);
    struct Explain;
    impl putty_ssh::HostKeyChecker for Explain {
        fn check(
            &self,
            _host: &str,
            _port: u16,
            _key: &putty_ssh::ssh_key::PublicKey,
        ) -> putty_ssh::HostKeyDecision {
            putty_ssh::HostKeyDecision::Reject
        }
        fn rejection_reason(&self) -> Option<String> {
            Some("because the test says so".to_string())
        }
    }
    let err = connect(&target, scripted(vec![]), Arc::new(Explain))
        .err()
        .expect("rejected");
    assert!(
        matches!(&err, ConnectError::HostKeyRejected { reason, .. } if reason == "because the test says so"),
        "{err:?}"
    );
    // Accepting everything works without any known_hosts file.
    let (session, info) = connect_with_info(&target, scripted(vec![]), trust_everything()).unwrap();
    assert_eq!(info.fingerprint(), Some(fingerprint(&server.host_key)));
    drop(session);
    assert!(
        !target.known_hosts_path_or_default().exists(),
        "a custom checker does not write known_hosts"
    );
    // AcceptAndRemember means the checker did the remembering.
    let (session, _info) = connect_with_info(
        &target,
        scripted(vec![]),
        Arc::new(|_: &str, _: u16, _: &putty_ssh::ssh_key::PublicKey| HostKeyDecision::AcceptAndRemember),
    )
    .unwrap();
    drop(session);
}

#[test]
fn keyboard_interactive_prompts_through_the_prompter() {
    let mut spec = TestServer::spec(Behaviour::Echo);
    spec.methods = vec![putty_ssh::russh::MethodKind::KeyboardInteractive];
    spec.kbd = vec![
        vec![("Password: ".to_string(), "pw".to_string(), false)],
        vec![
            ("Token: ".to_string(), "1234".to_string(), false),
            ("Where? ".to_string(), "here".to_string(), true),
        ],
    ];
    let server = TestServer::start(spec);
    let dir = temp_dir();
    let mut target = target_for(&server);
    target.known_hosts_path = Some(dir.path().join("known_hosts"));
    target.host_key_policy = HostKeyPolicy::AcceptNew;
    target.auth = AuthMode::KeyboardInteractive;
    let prompter = scripted(vec![
        Some("pw".into()),
        Some("1234".into()),
        Some("here".into()),
    ]);
    let (session, info) =
        connect_with_info(&target, prompter.clone(), known_hosts(&target)).expect("kbd-int");
    assert_eq!(info.auth_method(), Some("keyboard-interactive".to_string()));
    drop(session);
    let requests = prompter.requests();
    assert_eq!(requests.len(), 3, "{requests:?}");
    assert_eq!(
        requests.iter().map(|r| r.secret).collect::<Vec<_>>(),
        vec![true, true, false]
    );
    assert!(requests[0].message.contains("Password: "), "{}", requests[0].message);
    assert!(requests[0].title.contains("Test server"), "{}", requests[0].title);
    assert!(requests[2].message.contains("Where? "), "{}", requests[2].message);

    // Cancelling a prompt cancels the connection.
    let err = connect(&target, scripted(vec![Some("pw".into()), None]), known_hosts(&target))
        .err()
        .expect("cancel");
    assert_eq!(err, ConnectError::Cancelled);

    // Wrong answers end as an auth failure.
    let err = connect(&target, scripted(vec![Some("no".into())]), known_hosts(&target))
        .err()
        .expect("wrong");
    assert!(matches!(err, ConnectError::Auth { .. }), "{err:?}");
    assert!(err.to_string().contains("keyboard-interactive"), "{err}");

    // Auto mode: only keyboard-interactive is offered, so it is used.
    target.auth = AuthMode::Auto;
    target.use_default_identities = false;
    let prompter = scripted(vec![
        Some("pw".into()),
        Some("1234".into()),
        Some("here".into()),
    ]);
    let (session, info) =
        connect_with_info(&target, prompter, known_hosts(&target)).expect("auto -> kbd-int");
    assert_eq!(info.auth_method(), Some("keyboard-interactive".to_string()));
    drop(session);
}

#[test]
fn banner_is_shown_first() {
    let mut spec = TestServer::spec(Behaviour::Echo);
    spec.banner = Some("Authorized users only.".to_string());
    let server = TestServer::start(spec);
    let dir = temp_dir();
    let mut target = target_for(&server);
    target.known_hosts_path = Some(dir.path().join("known_hosts"));
    target.host_key_policy = HostKeyPolicy::AcceptNew;
    let (mut session, info) =
        connect_with_info(&target, scripted(vec![]), known_hosts(&target)).unwrap();
    assert_eq!(info.banner(), vec!["Authorized users only.".to_string()]);
    session.writer.write_all(b"x").unwrap();
    let (got, reader) = read_until(
        std::mem::replace(&mut session.reader, Box::new(common::NullReader)),
        b"\r\nx",
        WAIT,
    );
    session.reader = reader;
    assert_eq!(got, b"Authorized users only.\r\nx");
    assert!(info.server_version().as_deref().map(str::len) > Some(0));
}

#[test]
fn connection_refused_dns_and_timeout_are_reported() {
    // A port nobody listens on.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let mut target = SshTarget::new("127.0.0.1", "alice");
    target.port = addr.port();
    target.auth = AuthMode::Password(SecretString::new("x".into()));
    let err = connect(&target, scripted(vec![]), trust_everything())
        .err()
        .expect("refused");
    assert!(
        matches!(err, ConnectError::Tcp { ref message, .. } if message == "Connection refused"),
        "{err:?}"
    );
    assert!(err.to_string().contains(&format!("127.0.0.1 port {}", addr.port())), "{err}");

    // A bad host name.
    let mut target = SshTarget::new("no-such-host.invalid", "alice");
    target.auth = AuthMode::Password(SecretString::new("x".into()));
    target.connect_timeout = Duration::from_secs(10);
    let err = connect(&target, scripted(vec![]), trust_everything()).err().expect("dns");
    assert!(matches!(err, ConnectError::Dns { .. }), "{err:?}");
    assert!(err.to_string().contains("no-such-host.invalid"), "{err}");

    // An empty host name does not even start.
    let mut target = SshTarget::new("   ", "alice");
    target.auth = AuthMode::Password(SecretString::new("x".into()));
    assert!(matches!(
        connect(&target, scripted(vec![]), trust_everything()),
        Err(ConnectError::InvalidTarget(_))
    ));

    // Not an SSH server: a TCP listener that never answers -> timeout.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut target = SshTarget::new("127.0.0.1", "alice");
    target.port = addr.port();
    target.auth = AuthMode::Password(SecretString::new("x".into()));
    target.connect_timeout = Duration::from_millis(1500);
    let started = Instant::now();
    let err = connect(&target, scripted(vec![]), trust_everything())
        .err()
        .expect("timeout");
    assert!(matches!(err, ConnectError::Timeout { .. }), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
    drop(listener);
}

/// Body of [`dropping_the_session_stops_everything`]. It only does
/// something in the child process that test starts, so that no other test
/// can influence the thread and handle counts.
#[test]
fn leak_probe_child() {
    if std::env::var_os(common::LEAK_PROBE_ENV).is_none() {
        return;
    }
    // Warm up anything created lazily by the first connection.
    {
        let (mut server, target, _dir) = setup(Behaviour::Echo);
        let session = connect(&target, scripted(vec![]), known_hosts(&target)).unwrap();
        drop(session);
        assert!(server.wait_for(WAIT, |e| matches!(e, Event::Close)));
        server.stop();
    }
    let quiet = || {
        threads_named("putty-ssh") == 0
            && threads_named("test-ssh-server") == 0
            && threads_named("tokio-runtime-wker") == 0
    };
    assert!(wait_until(WAIT, quiet), "warm-up session did not release its threads");
    let threads_before = thread_count();
    let handles_before = handle_count();

    let mut servers = Vec::new();
    let mut sessions = Vec::new();
    for _ in 0..3 {
        let (server, target, _dir) = setup(Behaviour::Echo);
        let session = connect(&target, scripted(vec![]), known_hosts(&target)).unwrap();
        servers.push(server);
        sessions.push((session, _dir));
    }
    assert_eq!(threads_named("putty-ssh"), 3, "one runtime thread per session");
    let threads_open = thread_count();
    let handles_open = handle_count();
    assert!(threads_open >= threads_before + 3, "{threads_before} -> {threads_open}");

    let started = Instant::now();
    drop(sessions);
    let drop_took = started.elapsed();
    for server in &mut servers {
        assert!(server.wait_for(WAIT, |e| matches!(e, Event::Close)), "{:?}", server.events());
        server.stop();
    }

    let threads_after = wait_count_at_most(WAIT, threads_before, thread_count);
    let handles_after = wait_count_at_most(WAIT, handles_before, handle_count);
    let runtime_left = threads_named("putty-ssh");
    println!(
        "LEAK probe: 3 sessions open: threads {threads_before} -> {threads_open}, \
         handles {handles_before} -> {handles_open}; dropping took {drop_took:?}; \
         afterwards: threads {threads_after}, handles {handles_after}, \
         putty-ssh threads {runtime_left}"
    );
    assert_eq!(runtime_left, 0, "runtime threads must go with the session");
    assert_eq!(threads_after, threads_before, "no thread may outlive the session");
    assert!(
        handles_after <= handles_before,
        "handles: {handles_before} -> {handles_after}"
    );
}

#[test]
fn dropping_the_session_stops_everything() {
    common::run_alone_in_child("leak_probe_child");
}

#[test]
fn debug_never_shows_passwords() {
    let mut target = SshTarget::new("h", "u");
    target.auth = AuthMode::Password(SecretString::new("hunter2".into()));
    assert!(!format!("{target:?}").contains("hunter2"), "{target:?}");
    target.auth = AuthMode::key_with_passphrase("k", "top-secret");
    assert!(!format!("{target:?}").contains("top-secret"), "{target:?}");
}
