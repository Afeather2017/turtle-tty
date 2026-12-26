//! Integration tests against the two real servers on this network.
//!
//! * `Administrator@localhost` — the Windows OpenSSH Server on this very
//!   machine (PUTTY_RS_TEST_PASSWORD, default shell cmd.exe, code page 936). Only
//!   read-only commands (`whoami`, `ver`).
//! * `root@192.168.2.97` — an openEuler aarch64 device (OpenSSH 8.8p1,
//!   zsh), exactly ONE connection running `uname -a`; needs the device on
//!   the network, so that test is `#[ignore]`d and run manually.
//!
//! Every connection uses `HostKeyPolicy::AcceptNew` with a temporary
//! known-hosts file (under the build tree, never C:); the user's real
//! `~/.ssh` is never read or written.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{read_to_end, read_until, temp_dir};
use putty_ssh::{
    AuthMode, ConnectError, ExitStatus, HostKeyChecker, HostKeyLookup, HostKeyPolicy, KnownHosts,
    ScriptedPrompter, SecretString, SshTarget, connect_with_info,
};

const WAIT: Duration = Duration::from_secs(60);

fn loopback_password() -> String {
    std::env::var("PUTTY_RS_TEST_PASSWORD").expect("set PUTTY_RS_TEST_PASSWORD")
}

fn scripted(answer: &str) -> Arc<ScriptedPrompter> {
    Arc::new(ScriptedPrompter::new(vec![Some(answer.to_string())]))
}

/// Nothing should ever be prompted with an explicit password; this answers
/// nothing if it ever is.
fn no_prompts() -> Arc<ScriptedPrompter> {
    Arc::new(ScriptedPrompter::cancel_all())
}

/// A target for `host` with a throwaway known-hosts file under the build
/// tree and the checker that goes with it (the policy comes from the
/// target, `AcceptNew` here).
fn setup(
    host: &str,
    user: &str,
) -> (SshTarget, Arc<dyn HostKeyChecker>, tempfile::TempDir) {
    let dir = temp_dir();
    let path = dir.path().join("known_hosts");
    let mut target = SshTarget::new(host, user);
    target.known_hosts_path = Some(path.clone());
    target.host_key_policy = HostKeyPolicy::AcceptNew;
    target.use_default_identities = false;
    target.connect_timeout = Duration::from_secs(30);
    let checker = Arc::new(KnownHosts::load(&path).expect("load known_hosts"));
    (target, checker, dir)
}

/// Password authentication against the real Windows OpenSSH server, with a
/// pty and a shell: the cmd.exe banner arrives, `whoami` and `ver` answer,
/// `exit` ends the session with status 0.
#[test]
#[ignore = "requires Windows OpenSSH on localhost and PUTTY_RS_TEST_PASSWORD"]
fn localhost_shell_pty_whoami_and_ver() {
    let (target, checker, dir) = setup("localhost", "Administrator");
    let mut target = target;
    target.auth = AuthMode::Password(SecretString::new(loopback_password().into()));
    let (mut session, info) =
        connect_with_info(&target, no_prompts(), checker).expect("connect to localhost");
    assert_eq!(info.user(), "Administrator");
    assert_eq!(info.host(), "localhost");
    assert!(info.has_pty());
    assert!(info.auth_method().as_deref() == Some("password"), "{:?}", info.auth_method());
    assert!(info.server_version().is_some());
    eprintln!(
        "localhost: server {:?}, kex {:?}, cipher {:?}, host key {}",
        info.server_version(),
        info.key_exchange(),
        info.cipher(),
        info.fingerprint().as_deref().unwrap_or("?")
    );

    // The cmd.exe banner (code page 936: the version digits are ASCII).
    let (banner, reader) = read_until(
        std::mem::replace(&mut session.reader, Box::new(common::NullReader)),
        b"Microsoft Windows",
        WAIT,
    );
    session.reader = reader;
    assert!(!banner.is_empty(), "no banner");

    session.writer.write_all(b"whoami\r").unwrap();
    let (out, reader) = read_until(
        std::mem::replace(&mut session.reader, Box::new(common::NullReader)),
        b"administrator",
        WAIT,
    );
    session.reader = reader;
    // The pty stream is conhost's screen output (cursor-position deltas and
    // erases), so we assert that the answer arrived rather than its exact
    // surroundings; the exact output is checked by the exec tests below.
    let text = String::from_utf8_lossy(&out).into_owned();
    assert!(text.contains("administrator"), "whoami output: {text:?}");
    eprintln!(
        "localhost whoami (pty, rendered): {}",
        text.lines().last().unwrap_or("").trim()
    );

    session.writer.write_all(b"ver\r").unwrap();
    let (out, reader) = read_until(
        std::mem::replace(&mut session.reader, Box::new(common::NullReader)),
        b"Microsoft Windows",
        WAIT,
    );
    session.reader = reader;
    let text = String::from_utf8_lossy(&out).into_owned();
    assert!(text.contains("Microsoft Windows"), "ver output: {text:?}");
    eprintln!(
        "localhost ver (pty, rendered): {}",
        text.lines().last().unwrap_or("").trim()
    );

    // Leaving the shell ends the session cleanly with exit status 0. The
    // reader reaches EOF (whatever trailing screen output conhost still
    // flushed before it).
    session.writer.write_all(b"exit\r").unwrap();
    assert_eq!(session.control.wait_exit(30_000), Some(ExitStatus::Code(0)));
    let rest = read_to_end(std::mem::replace(&mut session.reader, Box::new(common::NullReader)), WAIT);
    eprintln!("localhost trailing output after exit: {} bytes", rest.len());
    assert_eq!(session.control.wait_exit(1_000), Some(ExitStatus::Code(0)));
    drop(session);

    // The key of the real server was remembered in the temporary file only.
    let kh = KnownHosts::load(&dir.path().join("known_hosts")).expect("known_hosts");
    assert_eq!(kh.len(), 1);
    assert_eq!(
        kh.lookup("localhost", 22, &info.host_key().expect("host key")),
        HostKeyLookup::Match
    );
}

/// `exec whoami` without a pty.
#[test]
#[ignore = "requires Windows OpenSSH on localhost and PUTTY_RS_TEST_PASSWORD"]
fn localhost_exec_whoami() {
    let (mut target, checker, _dir) = setup("localhost", "Administrator");
    target.auth = AuthMode::Password(SecretString::new(loopback_password().into()));
    target.command = Some("whoami".to_string());
    target.want_pty = false;
    let (mut session, info) = connect_with_info(&target, no_prompts(), checker).expect("connect");
    assert_eq!(info.command(), Some("whoami"));
    assert!(!info.has_pty());
    let out = read_to_end(std::mem::replace(&mut session.reader, Box::new(common::NullReader)), WAIT);
    let text = String::from_utf8_lossy(&out).into_owned();
    assert!(text.trim().ends_with("\\administrator"), "whoami said {text:?}");
    eprintln!("exec whoami: {:?}", text.trim());
    assert_eq!(session.control.wait_exit(30_000), Some(ExitStatus::Code(0)));
}

/// `exec ver` without a pty (output arrives in code page 936; the version
/// digits are ASCII).
#[test]
#[ignore = "requires Windows OpenSSH on localhost and PUTTY_RS_TEST_PASSWORD"]
fn localhost_exec_ver() {
    let (mut target, checker, _dir) = setup("localhost", "Administrator");
    target.auth = AuthMode::Password(SecretString::new(loopback_password().into()));
    target.command = Some("ver".to_string());
    target.want_pty = false;
    let (mut session, info) = connect_with_info(&target, no_prompts(), checker).expect("connect");
    assert_eq!(info.command(), Some("ver"));
    let out = read_to_end(std::mem::replace(&mut session.reader, Box::new(common::NullReader)), WAIT);
    let text = String::from_utf8_lossy(&out).into_owned();
    assert!(text.contains("Microsoft Windows"), "ver said {text:?}");
    assert!(text.contains("10.0.19044"), "ver said {text:?}");
    eprintln!("exec ver: {:?}", text.trim());
    assert_eq!(session.control.wait_exit(30_000), Some(ExitStatus::Code(0)));
}

/// Auto mode asks the prompter for the password; keyboard-interactive goes
/// through the prompter as well.
#[test]
#[ignore = "requires Windows OpenSSH on localhost and PUTTY_RS_TEST_PASSWORD"]
fn localhost_auto_and_keyboard_interactive() {
    // Auto: agent (empty on this machine) and identity files (none) are
    // skipped, the password prompt answers.
    let (mut target, checker, _dir) = setup("localhost", "Administrator");
    target.auth = AuthMode::Auto;
    let prompter = scripted(&loopback_password());
    let (session, info) =
        connect_with_info(&target, prompter.clone(), checker).expect("auto with prompt");
    assert_eq!(info.auth_method(), Some("password".to_string()));
    let requests = prompter.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!(requests[0].secret, "the password prompt hides the input");
    drop(session);

    // keyboard-interactive: this Win32-OpenSSH server ADVERTISES the method
    // but rejects the request immediately, before any prompt (OpenSSH's own
    // client fails the same way: `ssh -v -o
    // PreferredAuthentications=keyboard-interactive Administrator@localhost`
    // says "we sent a keyboard-interactive packet, wait for reply" followed
    // by "Authentications that can continue"). We must fail cleanly, with
    // the method in the report, and not hang.
    let (mut target, checker, _dir) = setup("localhost", "Administrator");
    target.auth = AuthMode::KeyboardInteractive;
    let prompter = scripted(&loopback_password());
    let err = connect_with_info(&target, prompter.clone(), checker)
        .err()
        .expect("this server rejects keyboard-interactive");
    assert!(matches!(err, ConnectError::Auth { ref attempted, .. }
        if attempted.contains(&"keyboard-interactive".to_string())), "{err:?}");
    assert!(
        prompter.requests().is_empty(),
        "the server never asked anything: {:?}",
        prompter.requests()
    );

    // Authentication failures are covered by the in-process SSH server.
}

/// The ONE interop test against the openEuler aarch64 device: one
/// connection, pty, `uname -a`, done. Needs the device at 192.168.2.97 to
/// be on the network, hence `#[ignore]`d. Run manually with:
///
/// ```text
/// cargo test -p putty-ssh --test real_servers interop -- --ignored --nocapture
/// ```
#[test]
#[ignore = "needs the openEuler aarch64 device at 192.168.2.97; run manually once"]
fn interop_openeuler_aarch64_uname() {
    let (mut target, checker, dir) = setup("192.168.2.97", "root");
    target.auth = AuthMode::Password(SecretString::new(std::env::var("PUTTY_RS_DEVICE_PASSWORD").expect("set PUTTY_RS_DEVICE_PASSWORD").into()));
    target.want_pty = true;
    target.command = Some("uname -a".to_string());

    let (mut session, info) =
        connect_with_info(&target, no_prompts(), checker)
            .expect("connect to the openEuler device");
    eprintln!(
        "interop: server {:?}, kex {:?}, cipher {:?}, host-key alg {:?}, fingerprint {}",
        info.server_version(),
        info.key_exchange(),
        info.cipher(),
        info.host_key_algorithm(),
        info.fingerprint().as_deref().unwrap_or("?")
    );
    eprintln!("interop banner: {:?}", info.banner());

    let out = read_to_end(std::mem::replace(&mut session.reader, Box::new(common::NullReader)), WAIT);
    let text = String::from_utf8_lossy(&out).into_owned();
    eprintln!("uname -a: {:?}", text.trim());
    assert!(text.contains("Linux"), "uname -a said {text:?}");
    assert!(text.contains("aarch64"), "uname -a said {text:?}");
    assert_eq!(session.control.wait_exit(30_000), Some(ExitStatus::Code(0)));
    assert_eq!(info.auth_method(), Some("password".to_string()));
    // Nothing else: no second connection, no tmux, no writes.
    drop(session);
    let kh = KnownHosts::load(&dir.path().join("known_hosts")).expect("known_hosts");
    assert_eq!(kh.len(), 1, "the device key was remembered once");
}
