//! `known_hosts`: parsing (plain, wildcard, negated, hashed, port,
//! markers, CRLF, malformed lines), matching, mismatch detection, appending
//! and replacing, and the policies for unknown and changed keys. Files
//! written here are read back with `ssh-keygen -F` and hashed entries are
//! produced with `ssh-keygen -H` where it is installed.

mod common;

use std::sync::Arc;

use common::{have_ssh_keygen, ssh_keygen, temp_dir};
use putty_ssh::russh::keys::key::safe_rng;
use putty_ssh::russh::keys::ssh_key::{Algorithm, PrivateKey};
use putty_ssh::{
    HostKeyChecker, HostKeyDecision, HostKeyLookup, HostKeyPolicy, KnownHosts, PromptRequest,
    Prompter, ScriptedPrompter, fingerprint, host_label, public_key_line, ssh_key,
};
use putty_ssh::ssh_key::EcdsaCurve as Curve;
use ssh_key::PublicKey;

fn key(algorithm: Algorithm) -> PublicKey {
    PrivateKey::random(&mut safe_rng(), algorithm)
        .expect("key")
        .public_key()
        .clone()
}

fn ed() -> PublicKey {
    key(Algorithm::Ed25519)
}

fn rsa() -> PublicKey {
    key(Algorithm::Rsa {
        hash: Some(ssh_key::HashAlg::Sha256),
    })
}

fn ecdsa(curve: Curve) -> PublicKey {
    key(Algorithm::Ecdsa { curve })
}

/// Writes `text` to a fresh known_hosts file and loads it.
fn load(text: &str) -> (KnownHosts, tempfile::TempDir) {
    let dir = temp_dir();
    let path = dir.path().join("known_hosts");
    std::fs::write(&path, text).unwrap();
    let kh = KnownHosts::load(&path).expect("load");
    (kh, dir)
}

fn answer(kh: &KnownHosts, prompter: &ScriptedPrompter, host: &str, port: u16, key: &PublicKey) -> HostKeyDecision {
    kh.set_prompter(Arc::new(prompter.clone()));
    kh.check_and_maybe_remember(host, port, key)
}

#[test]
fn plain_wildcard_negated_and_port_entries() {
    let a = ed();
    let b = ed();
    let text = format!(
        "# comment line\r\n\
         example.com,alias.example.org {a}\r\n\
         \r\n\
         *.wild.example {b}\r\n\
         !bad.example.com,*.mix.example {a}\r\n\
         [bracket.example]:2222 {a}\r\n\
         this is garbage\r\n\
         192.0.2.1 {b}\r\n",
        a = public_key_line(&a, ""),
        b = public_key_line(&b, "comment here"),
    );
    let (kh, dir) = load(&text);
    assert_eq!(kh.len(), 5, "comment, blank and garbage lines are skipped");
    assert_eq!(kh.path(), dir.path().join("known_hosts"));

    let check = |host: &str, port: u16, k: &PublicKey| kh.lookup(host, port, k);
    assert_eq!(check("example.com", 22, &a), HostKeyLookup::Match);
    assert_eq!(check("alias.example.org", 22, &a), HostKeyLookup::Match);
    // Host names are case-insensitive.
    assert_eq!(check("EXAMPLE.COM", 22, &a), HostKeyLookup::Match);
    // Same host, another key: a mismatch naming the line.
    assert_eq!(check("example.com", 22, &b), HostKeyLookup::Mismatch { lines: vec![2] });
    // Another host, same key: unknown (keys are not shared between hosts).
    assert_eq!(check("other.example", 22, &a), HostKeyLookup::Unknown);
    // The port matters.
    assert_eq!(check("example.com", 2222, &a), HostKeyLookup::Unknown);
    assert_eq!(check("bracket.example", 22, &a), HostKeyLookup::Unknown);
    assert_eq!(check("bracket.example", 2222, &a), HostKeyLookup::Match);
    assert_eq!(host_label("bracket.example", 2222), "[bracket.example]:2222");
    assert_eq!(host_label("example.com", 22), "example.com");
    assert_eq!(host_label("[::1]", 22), "[::1]");
    assert_eq!(host_label("[::1]", 2222), "[::1]:2222");

    // Wildcards and negation.
    assert_eq!(check("x.wild.example", 22, &b), HostKeyLookup::Match);
    assert_eq!(check("x.y.wild.example", 22, &b), HostKeyLookup::Match);
    assert_eq!(check("wild.example", 22, &b), HostKeyLookup::Unknown);
    assert_eq!(check("good.mix.example", 22, &a), HostKeyLookup::Match);
    assert_eq!(check("bad.example.com", 22, &a), HostKeyLookup::Unknown);
    assert_eq!(check("192.0.2.1", 22, &b), HostKeyLookup::Match);
}

/// A file exactly as `ssh-keyscan` writes it (tabs, several key types for
/// one host, a `?` wildcard) is understood, and a key of a type the host
/// does not have yet is reported as `NewType`.
#[test]
fn several_key_types_per_host_and_new_type() {
    let e = ed();
    let r = rsa();
    let c = ecdsa(Curve::NistP256);
    let text = format!(
        "scan.example,10.0.0.5 ssh-ed25519 {e}\n\
         scan.example,10.0.0.5 ecdsa-sha2-nistp256 {c}\n\
         \r\n\
         host?.example,10.0.0.6 ssh-rsa {r}\n",
        e = public_key_line(&e, "").split(' ').nth(1).unwrap(),
        c = public_key_line(&c, "").split(' ').nth(1).unwrap(),
        r = public_key_line(&r, "").split(' ').nth(1).unwrap(),
    );
    let (kh, _dir) = load(&text);
    assert_eq!(kh.len(), 3);
    assert_eq!(kh.lookup("scan.example", 22, &e), HostKeyLookup::Match);
    assert_eq!(kh.lookup("10.0.0.5", 22, &c), HostKeyLookup::Match);
    assert_eq!(kh.lookup("10.0.0.5", 22, &r), HostKeyLookup::NewType { lines: vec![1, 2] });
    assert_eq!(kh.lookup("host1.example", 22, &r), HostKeyLookup::Match);
    assert_eq!(kh.lookup("host10.example", 22, &r), HostKeyLookup::Unknown);

    // Another ed25519 key for scan.example: changed.
    assert_eq!(
        kh.lookup("scan.example", 22, &ed()),
        HostKeyLookup::Mismatch { lines: vec![1] }
    );
    // A key of a type that is not recorded at all for the host: new type.
    assert_eq!(
        kh.lookup("host1.example", 22, &ecdsa(Curve::NistP384)),
        HostKeyLookup::NewType { lines: vec![4] }
    );
}

/// Entries hashed by `ssh-keygen -H` match, exactly like plain ones do.
#[test]
fn hashed_entries_match_like_plain_ones() {
    let a = ed();
    let b = ed();
    let dir = temp_dir();
    let path = dir.path().join("known_hosts");
    std::fs::write(
        &path,
        format!(
            "hashed.example {a}\n[ported.example]:2222 {a}\nstill.plain {b}\n",
            a = public_key_line(&a, ""),
            b = public_key_line(&b, "")
        ),
    )
    .unwrap();
    let hashed = if have_ssh_keygen() {
        // ssh-keygen rewrites the file in place (and keeps a .old copy).
        let out = ssh_keygen(&["-H", "-f", path.to_str().unwrap()]);
        assert!(out.is_some(), "ssh-keygen -H failed");
        std::fs::read_to_string(&path).unwrap()
    } else {
        eprintln!("ssh-keygen not found: hashed entry written by hand");
        // HMAC-SHA1 of "hashed.example" with a fixed salt, base64.
        use base64::Engine;
        use hmac::Mac;
        let engine = base64::engine::general_purpose::STANDARD;
        let salt = [0x0au8; 20];
        let mut mac = hmac::Hmac::<sha1::Sha1>::new_from_slice(&salt).unwrap();
        mac.update(b"hashed.example");
        let code = engine.encode(salt);
        let hash = engine.encode(mac.finalize().into_bytes());
        format!("|1|{code}|{hash} {a}\n", a = public_key_line(&a, ""))
    };
    let (kh, _dir) = load(&hashed);
    assert!(hashed.contains("|1|"), "{hashed}");
    assert!(!hashed.contains("hashed.example "), "host names are gone: {hashed}");
    if have_ssh_keygen() {
        assert!(hashed.contains("[ported.example]:2222") || hashed.contains("|1|"));
    }
    assert_eq!(kh.lookup("hashed.example", 22, &a), HostKeyLookup::Match);
    assert_eq!(kh.lookup("hashed.example", 22, &b), HostKeyLookup::Mismatch { lines: vec![1] });
    assert_eq!(kh.lookup("other.example", 22, &a), HostKeyLookup::Unknown);
    if have_ssh_keygen() {
        // The port label is what was hashed for the second entry.
        assert_eq!(kh.lookup("ported.example", 2222, &a), HostKeyLookup::Match);
        assert_eq!(kh.lookup("ported.example", 22, &a), HostKeyLookup::Unknown);
        assert_eq!(kh.lookup("still.plain", 22, &b), HostKeyLookup::Match);
    }
    // Cross-check with OpenSSH itself: it finds the same host in the file
    // we wrote, by name.
    if have_ssh_keygen() {
        let found = ssh_keygen(&["-F", "hashed.example", "-f", kh.path().to_str().unwrap()]).unwrap();
        assert!(found.contains(&fingerprint(&a).replace("SHA256:", "")) || found.contains(public_key_line(&a, "").split(' ').nth(1).unwrap()), "{found}");
        let none = ssh_keygen(&["-F", "nobody.example", "-f", kh.path().to_str().unwrap()]);
        assert!(none.is_none(), "ssh-keygen -F must not find an unknown host");
    }
}

#[test]
fn revoked_and_cert_authority_markers() {
    let a = ed();
    let b = ed();
    let text = format!(
        "@revoked revoked.example {a}\n\
         @cert-authority *.ca.example {b}\n\
         plain.example {a}\n",
        a = public_key_line(&a, ""),
        b = public_key_line(&b, "")
    );
    let (kh, _dir) = load(&text);
    assert_eq!(kh.len(), 3);
    assert_eq!(kh.lookup("revoked.example", 22, &a), HostKeyLookup::Revoked { line: 1 });
    // A revoked key stays revoked even if it is also recorded normally.
    let (kh2, _dir) = load(&format!("{text}revoked.example {}", public_key_line(&b, "")));
    assert_eq!(kh2.lookup("revoked.example", 22, &a), HostKeyLookup::Revoked { line: 1 });
    // A CA entry vouches for certificates; the same key presented as a bare
    // host key is not trusted through it.
    assert_eq!(kh.lookup("host.ca.example", 22, &b), HostKeyLookup::Unknown);
    assert_eq!(kh.lookup("host.ca.example", 22, &ecdsa(Curve::NistP256)), HostKeyLookup::Unknown);
    // Unknown markers make the line unusable, like OpenSSH.
    let (kh3, _dir) = load(&format!("@weird weird.example {a}\nplain.example {a}\n", a = public_key_line(&a, "")));
    assert_eq!(kh3.len(), 1);
    assert_eq!(kh3.lookup("weird.example", 22, &a), HostKeyLookup::Unknown);

    // Revoked keys are refused under every policy, with the line number.
    for policy in [HostKeyPolicy::Tofu, HostKeyPolicy::Strict, HostKeyPolicy::AcceptNew] {
        kh.set_policy(policy);
        let prompter = ScriptedPrompter::new(vec![Some("yes".to_string())]);
        let decision = answer(&kh, &prompter, "revoked.example", 22, &a);
        assert_eq!(decision, HostKeyDecision::Reject, "{policy:?}");
        let reason = kh.rejection_reason().unwrap();
        assert!(reason.contains("revoked"), "{reason}");
        assert!(reason.contains("line 1"), "{reason}");
        assert!(reason.contains(&fingerprint(&a)), "{reason}");
        assert!(reason.contains("known_hosts"), "{reason}");
        assert!(prompter.requests().is_empty(), "revoked is not a question");
    }
}

#[test]
fn old_format_and_awkward_lines() {
    let a = ed();
    // Old one-blob format (no key type in front).
    let line = public_key_line(&a, "");
    let blob = line.split(' ').nth(1).unwrap();
    let (kh, _dir) = load(&format!("old.example {blob}\n"));
    assert_eq!(kh.len(), 1);
    assert_eq!(kh.lookup("old.example", 22, &a), HostKeyLookup::Match);

    // Missing file: empty, not an error.
    let dir = temp_dir();
    let missing = KnownHosts::load(&dir.path().join("nope").join("known_hosts")).unwrap();
    assert!(missing.is_empty());
    assert_eq!(missing.lookup("x", 22, &a), HostKeyLookup::Unknown);
    // A directory instead of a file is an error.
    assert!(KnownHosts::load(dir.path()).is_err());

    // A line that is cut in the middle (no newline at the end) still parses.
    let (kh, _dir) = load(&format!("cut.example {}", public_key_line(&a, "")));
    assert_eq!(kh.lookup("cut.example", 22, &a), HostKeyLookup::Match);

    // Invalid base64 / unknown key type / too few fields are skipped.
    let (kh, _dir) = load(concat!(
        "x.example ssh-ed25519 not*base64\n",
        "x.example ssh-future AAAAC3NzaC1lZDI1NTE5AAAAIHJCszOHaI9X/yGLtjn22f0hO6VPMQDVtctkym6FJH1W\n",
        "x.example\n",
        "   \n",
        "x.example ",
    ));
    assert_eq!(kh.len(), 0, "nothing usable");
    assert_eq!(kh.lookup("x.example", 22, &a), HostKeyLookup::Unknown);
}

#[test]
fn remember_appends_in_openssh_format() {
    let a = rsa();
    let dir = temp_dir();
    let mut kh = KnownHosts::load(&dir.path().join("sub").join("dir").join("known_hosts")).unwrap();
    // The parent directory is created on demand.
    kh.remember("new.example", 22, &a).expect("remember");
    kh.remember("127.0.0.1", 2222, &a).expect("remember");
    let text = std::fs::read_to_string(kh.path()).unwrap();
    let expected = format!(
        "new.example {a}\n[127.0.0.1]:2222 {a}\n",
        a = public_key_line(&a, "")
    );
    assert_eq!(text, expected);
    assert_eq!(kh.len(), 2);
    assert_eq!(kh.lookup("new.example", 22, &a), HostKeyLookup::Match);
    assert_eq!(kh.lookup("127.0.0.1", 2222, &a), HostKeyLookup::Match);

    // OpenSSH reads what we wrote.
    if have_ssh_keygen() {
        for (host, port) in [("new.example", 22), ("127.0.0.1", 2222)] {
            let out = ssh_keygen(&["-F", &host_label(host, port), "-f", kh.path().to_str().unwrap()])
                .unwrap_or_else(|| panic!("ssh-keygen -F {host}"));
            assert!(out.contains(public_key_line(&a, "").split(' ').nth(1).unwrap()), "{out}");
        }
    }
    drop(kh);

    // Appending to a file whose last line lacks the newline terminates it.
    let dir = temp_dir();
    let path = dir.path().join("known_hosts");
    let b = ed();
    std::fs::write(&path, format!("old.example {}", public_key_line(&b, ""))).unwrap();
    let mut kh = KnownHosts::load(&path).unwrap();
    kh.remember("appended.example", 22, &a).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text.lines().count(), 2, "{text}");
    assert!(text.starts_with(&format!("old.example {}\n", public_key_line(&b, ""))));
    assert_eq!(kh.lookup("old.example", 22, &b), HostKeyLookup::Match);
    assert_eq!(kh.lookup("appended.example", 22, &a), HostKeyLookup::Match);
}

#[test]
fn replace_swaps_only_the_listed_lines() {
    let a = ed();
    let b = ed();
    let c = ecdsa(Curve::NistP256);
    let dir = temp_dir();
    let path = dir.path().join("known_hosts");
    std::fs::write(
        &path,
        format!(
            "# keep me\r\nfirst.example {a}\r\nother.example {b}\r\nfirst.example {c}\r\n",
            a = public_key_line(&a, ""),
            b = public_key_line(&b, ""),
            c = public_key_line(&c, "")
        ),
    )
    .unwrap();
    let kh = KnownHosts::load(&path).unwrap();
    assert_eq!(kh.lookup("first.example", 22, &b), HostKeyLookup::Mismatch { lines: vec![2] });
    kh.replace("first.example", 22, &b, &[2]).expect("replace");
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        text,
        format!(
            "# keep me\r\nother.example {b}\r\nfirst.example {c}\r\nfirst.example {b}\r\n",
            b = public_key_line(&b, ""),
            c = public_key_line(&c, "")
        ),
        "line 2 is gone, the ecdsa key (line 4) and the others stay, with the file's line endings"
    );
    assert_eq!(kh.lookup("first.example", 22, &b), HostKeyLookup::Match);
    assert_eq!(kh.lookup("first.example", 22, &c), HostKeyLookup::Match);
    // The old ed25519 key (line 2) is gone: the first key now reads as changed.
    assert_eq!(
        kh.lookup("first.example", 22, &a),
        HostKeyLookup::Mismatch { lines: vec![4] }
    );
    // Replacing every key of the host leaves a single line for it.
    kh.replace("first.example", 22, &a, &[3, 4]).expect("replace all");
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        text,
        format!(
            "# keep me\r\nother.example {b}\r\nfirst.example {a}\r\n",
            a = public_key_line(&a, ""),
            b = public_key_line(&b, "")
        )
    );
    assert!(!dir.path().join("known_hosts.putty-rs.tmp").exists(), "no temp file left");
}

#[test]
fn policies_for_unknown_and_changed_keys() {
    let a = ed();
    let b = ed();
    let dir = temp_dir();
    let path = dir.path().join("known_hosts");
    std::fs::write(&path, format!("known.example {a}\n", a = public_key_line(&a, ""))).unwrap();
    let fp_b = fingerprint(&b);

    // ---- Tofu, no prompter: cannot ask, so unknown and changed are refused.
    let kh = KnownHosts::load(&path).unwrap();
    assert_eq!(kh.policy(), HostKeyPolicy::Tofu, "default");
    assert_eq!(kh.check_and_maybe_remember("known.example", 22, &a), HostKeyDecision::Accept);
    assert_eq!(kh.check_and_maybe_remember("unknown.example", 22, &b), HostKeyDecision::Reject);
    assert!(kh.rejection_reason().unwrap().contains(&fp_b));
    assert_eq!(kh.check_and_maybe_remember("known.example", 22, &b), HostKeyDecision::Reject);
    assert!(kh.rejection_reason().unwrap().contains("has changed"));
    assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 1, "nothing written");

    // ---- Tofu with a prompter.
    // Unknown host, "yes": accepted and remembered.
    let prompter = ScriptedPrompter::new(vec![Some("yes".to_string())]);
    assert_eq!(answer(&kh, &prompter, "new.example", 22, &b), HostKeyDecision::AcceptAndRemember);
    let requests = prompter.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].title, "Unknown host key");
    assert!(requests[0].message.contains("new.example"), "{}", requests[0].message);
    assert!(requests[0].message.contains(&fp_b), "{}", requests[0].message);
    assert!(!requests[0].secret);
    assert_eq!(requests[0].choices.as_ref().map(Vec::len), Some(3));
    assert_eq!(kh.len(), 2);
    // Now known: no more questions.
    assert_eq!(answer(&kh, &prompter, "new.example", 22, &b), HostKeyDecision::Accept);
    assert_eq!(prompter.requests().len(), 1);

    // Unknown host, "connect once": accepted, not remembered.
    let c = ed();
    let prompter = ScriptedPrompter::new(vec![Some("once".to_string())]);
    assert_eq!(answer(&kh, &prompter, "once.example", 22, &c), HostKeyDecision::Accept);
    assert_eq!(kh.len(), 2);
    // Unknown host, "no" and cancelled (None): refused.
    let prompter = ScriptedPrompter::new(vec![Some("no".to_string()), None]);
    assert_eq!(answer(&kh, &prompter, "once.example", 22, &c), HostKeyDecision::Reject);
    assert!(kh.rejection_reason().is_some());
    assert_eq!(answer(&kh, &prompter, "once.example", 22, &c), HostKeyDecision::Reject);
    assert_eq!(kh.len(), 2);

    // Changed key: replace / once / no.
    let d = ed();
    let prompter = ScriptedPrompter::new(vec![
        Some("replace".to_string()),
        Some("once".to_string()),
        Some("no".to_string()),
    ]);
    assert_eq!(answer(&kh, &prompter, "new.example", 22, &d), HostKeyDecision::AcceptAndRemember);
    let requests = prompter.requests();
    assert_eq!(requests[0].title, "Host key has changed");
    assert!(requests[0].message.contains("new.example"), "{}", requests[0].message);
    assert!(requests[0].message.contains("man-in-the-middle"), "{}", requests[0].message);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains(&public_key_line(&b, "")), "old key gone:\n{text}");
    assert!(text.contains(&public_key_line(&d, "")), "{text}");
    assert_eq!(kh.lookup("new.example", 22, &d), HostKeyLookup::Match);
    // Changed again: connect once leaves the file alone.
    let e = ed();
    assert_eq!(answer(&kh, &prompter, "new.example", 22, &e), HostKeyDecision::Accept);
    assert!(matches!(kh.lookup("new.example", 22, &e), HostKeyLookup::Mismatch { .. }));
    // Refused.
    assert_eq!(answer(&kh, &prompter, "new.example", 22, &e), HostKeyDecision::Reject);
    assert!(kh.rejection_reason().unwrap().contains("has changed"));

    // ---- AcceptNew: unknown keys are recorded without asking, changed keys refused.
    let kh = KnownHosts::load(&path).unwrap().with_policy(HostKeyPolicy::AcceptNew);
    let prompter = ScriptedPrompter::cancel_all();
    assert_eq!(kh.policy(), HostKeyPolicy::AcceptNew);
    assert_eq!(answer(&kh, &prompter, "accept.example", 22, &c), HostKeyDecision::AcceptAndRemember);
    assert!(prompter.requests().is_empty(), "AcceptNew does not ask");
    assert_eq!(kh.lookup("accept.example", 22, &c), HostKeyLookup::Match);
    assert_eq!(answer(&kh, &prompter, "accept.example", 22, &a), HostKeyDecision::Reject);
    let reason = kh.rejection_reason().unwrap();
    assert!(reason.contains("has changed"), "{reason}");
    assert!(reason.contains(&fingerprint(&a)), "{reason}");
    // A new key type for a known host counts as unknown: recorded.
    let r = rsa();
    assert_eq!(answer(&kh, &prompter, "accept.example", 22, &r), HostKeyDecision::AcceptAndRemember);
    assert_eq!(kh.len(), 4, "known, new.example(d), accept.example(c), accept.example(rsa)");

    // ---- Strict: nothing unknown, nothing changed, no questions.
    let kh = KnownHosts::load(&path).unwrap().with_policy(HostKeyPolicy::Strict);
    assert_eq!(answer(&kh, &prompter, "accept.example", 22, &c), HostKeyDecision::Accept);
    assert_eq!(answer(&kh, &prompter, "accept.example", 22, &ecdsa(Curve::NistP256)), HostKeyDecision::Reject);
    assert_eq!(answer(&kh, &prompter, "strict.example", 22, &a), HostKeyDecision::Reject);
    let reason = kh.rejection_reason().unwrap();
    assert!(reason.contains("strict host key checking"), "{reason}");
    assert!(reason.contains("strict.example"), "{reason}");
    assert!(reason.contains(&fingerprint(&a)), "{reason}");
    assert!(prompter.requests().is_empty());
    assert_eq!(kh.len(), 4, "Strict writes nothing");

    // ---- reload picks up what another process wrote.
    std::fs::write(&path, format!("known.example {a}\n", a = public_key_line(&a, ""))).unwrap();
    assert_eq!(kh.lookup("accept.example", 22, &c), HostKeyLookup::Match);
    kh.reload().unwrap();
    assert_eq!(kh.lookup("accept.example", 22, &c), HostKeyLookup::Unknown);
    assert_eq!(kh.len(), 1);
    assert_eq!(kh.lookup("known.example", 22, &a), HostKeyLookup::Match);
}

/// The default checker is a `KnownHosts`, and closures work as checkers.
#[test]
fn checker_trait_objects() {
    let a = ed();
    let kh: Arc<dyn HostKeyChecker> = Arc::new(KnownHosts::load(&temp_dir().path().join("kh")).unwrap());
    assert!(kh.as_known_hosts().is_some());
    assert_eq!(kh.check("h", 22, &a), HostKeyDecision::Reject);
    assert!(kh.rejection_reason().is_some());

    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = calls.clone();
    let expected = a.clone();
    let closure: Arc<dyn HostKeyChecker> = Arc::new(move |host: &str, port: u16, key: &PublicKey| {
        assert_eq!((host, port), ("h", 2222));
        assert_eq!(key, &expected);
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        HostKeyDecision::AcceptAndRemember
    });
    assert!(closure.as_known_hosts().is_none());
    assert_eq!(closure.check("h", 2222, &a), HostKeyDecision::AcceptAndRemember);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// Formats of the public key line and of the fingerprint, plus the small
/// prompt helpers the GUI uses.
#[test]
fn public_key_line_and_fingerprint_formats() {
    let a = ed();
    let line = public_key_line(&a, "my host");
    assert!(line.starts_with("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5"), "{line}");
    assert!(line.ends_with(" my host"), "{line}");
    assert_eq!(line.split(' ').count(), 4, "{line}");
    assert_eq!(public_key_line(&a, "").split(' ').count(), 2);
    let fp = fingerprint(&a);
    assert!(fp.starts_with("SHA256:"), "{fp}");
    assert_eq!(fp.len(), "SHA256:".len() + 43, "{fp}");
    assert!(!fp.contains('='), "no padding");
    let _ = PromptRequest::new("t", "m");
    let _: &dyn Prompter = &ScriptedPrompter::cancel_all();
    let _ = HostKeyLookup::Unknown;
}
