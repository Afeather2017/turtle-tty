//! Local OpenSSH keyboard-interactive diagnostic. Supply one response via
//! PUTTY_RS_TEST_PASSWORD for an isolated test account.

use std::sync::Arc;

use putty_ssh::{AuthMode, KnownHosts, ScriptedPrompter, SshTarget, connect_with_info, HostKeyPolicy};

fn main() {
    let Ok(answer) = std::env::var("PUTTY_RS_TEST_PASSWORD") else {
        eprintln!("Set PUTTY_RS_TEST_PASSWORD for the local test server.");
        std::process::exit(2);
    };
    let dir = std::env::temp_dir().join("putty-rs-kbd-probe");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("known_hosts");
    let mut target = SshTarget::new("localhost", "Administrator");
    target.auth = AuthMode::KeyboardInteractive;
    target.known_hosts_path = Some(path.clone());
    target.host_key_policy = HostKeyPolicy::AcceptNew;
    target.use_default_identities = false;
    let prompter = Arc::new(ScriptedPrompter::new(vec![Some(answer)]));
    let checker = Arc::new(KnownHosts::load(&path).unwrap());
    match connect_with_info(&target, prompter.clone(), checker) {
        Ok((mut session, info)) => {
            println!("CONNECTED via {:?}", info.auth_method());
            session.control.terminate();
        }
        Err(e) => println!("FAILED: {e:?}"),
    }
    for r in prompter.requests() {
        println!(
            "prompt: title={:?} message={:?} secret={} choices={:?}",
            r.title, r.message, r.secret, r.choices.as_ref().map(|c| c.len())
        );
    }
}
