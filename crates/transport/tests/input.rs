//! Pure (non-spawning) tests: win32-input-mode encoding, PATH resolution and
//! the environment helpers that back the ConPTY transport.

use std::path::Path;
use std::time::Instant;

use turtle_tty_transport::{
    current_username, encode_win32_input, find_on_path, win32_input_mode_supported, KeyEvent,
    CTRL_CAPS_LOCK, CTRL_LEFT_CTRL, CTRL_RIGHT_ALT, CTRL_SHIFT,
};

fn key(vk: u16, sc: u16, uc: u16, down: bool, cs: u32) -> KeyEvent {
    KeyEvent {
        virtual_key: vk,
        scan_code: sc,
        unicode_char: uc,
        key_down: down,
        control_key_state: cs,
        repeat_count: 1,
    }
}

#[test]
fn encodes_key_down_and_up() {
    // 'a' down: VK 0x41=65, scan 0x1E=30, 'a'=97; up flips only Kd.
    assert_eq!(
        encode_win32_input(&key(65, 30, 97, true, 0)),
        b"\x1b[65;30;97;1;0;1_".to_vec()
    );
    assert_eq!(
        encode_win32_input(&key(65, 30, 97, false, 0)),
        b"\x1b[65;30;97;0;0;1_".to_vec()
    );
    // Enter: VK 0x0D=13, scan 0x1C=28, CR=13.
    assert_eq!(
        encode_win32_input(&key(13, 28, 13, true, 0)),
        b"\x1b[13;28;13;1;0;1_".to_vec()
    );
    // A key with no character (F1): Uc = 0, VK 0x70=112, scan 0x3B=59.
    assert_eq!(
        encode_win32_input(&key(112, 59, 0, true, 0)),
        b"\x1b[112;59;0;1;0;1_".to_vec()
    );
}

#[test]
fn encodes_ctrl_shift_with_correct_cs_bits() {
    // Ctrl+Shift+D: LEFT_CTRL (0x8) | SHIFT (0x10) = 24, no character.
    let cs = CTRL_LEFT_CTRL | CTRL_SHIFT;
    assert_eq!(cs, 0x18);
    assert_eq!(
        encode_win32_input(&key(68, 32, 0, true, cs)),
        b"\x1b[68;32;0;1;24;1_".to_vec()
    );
    // CapsLock held on while 'b' goes down: Cs = 128.
    assert_eq!(
        encode_win32_input(&key(66, 48, 98, true, CTRL_CAPS_LOCK)),
        b"\x1b[66;48;98;1;128;1_".to_vec()
    );
    // AltGr: RIGHT_ALT (0x1) with the LEFT_CTRL conhost reports alongside it.
    let cs = CTRL_RIGHT_ALT | CTRL_LEFT_CTRL;
    assert_eq!(
        encode_win32_input(&key(50, 3, 0, true, cs)),
        b"\x1b[50;3;0;1;9;1_".to_vec()
    );
}

#[test]
fn encodes_surrogate_pair_as_two_sequences() {
    // U+1F600 arrives as the surrogate pair U+D83D U+DE00; win32-input-mode
    // sends one sequence per UTF-16 code unit.
    let high = encode_win32_input(&key(0, 0, 0xD83D, true, 0));
    let low = encode_win32_input(&key(0, 0, 0xDE00, true, 0));
    assert_eq!(
        [high, low].concat(),
        b"\x1b[0;0;55357;1;0;1_\x1b[0;0;56832;1;0;1_".to_vec()
    );
}

#[test]
fn encodes_repeat_count() {
    let mut ev = key(9, 2, 9, true, 0); // Tab
    ev.repeat_count = 3;
    assert_eq!(encode_win32_input(&ev), b"\x1b[9;2;9;1;0;3_".to_vec());
}

/// An independent re-implementation of "is this name on the PATH", used to
/// cross-check `find_on_path` (which goes through `SearchPathW`).
fn manual_path_lookup(name: &str) -> bool {
    let mut exts = vec![String::new(), ".exe".to_string()];
    if let Ok(pathext) = std::env::var("PATHEXT") {
        for e in pathext.split(';') {
            let e = e.trim().trim_start_matches('.');
            if !e.is_empty() {
                exts.push(format!(".{e}"));
            }
        }
    }
    let dirs = std::env::var("PATH").unwrap_or_default();
    for dir in dirs.split(';') {
        if dir.is_empty() {
            continue;
        }
        for ext in &exts {
            if Path::new(dir).join(format!("{name}{ext}")).is_file() {
                return true;
            }
        }
    }
    false
}

#[test]
fn find_on_path_resolves_and_rejects() {
    let cmd = find_on_path("cmd").expect("cmd.exe must resolve");
    assert!(
        cmd.to_string_lossy().to_lowercase().contains("cmd.exe"),
        "unexpected resolution for cmd: {cmd:?}"
    );
    assert!(cmd.is_absolute());

    assert_eq!(find_on_path("no-such-binary-turtle-tty"), None);
    assert_eq!(find_on_path(""), None);

    // pwsh (PowerShell 7) may or may not be installed here; whatever the
    // answer, `find_on_path` must agree with an independent lookup.
    assert_eq!(
        find_on_path("pwsh").is_some(),
        manual_path_lookup("pwsh"),
        "find_on_path disagrees with a manual PATH scan for pwsh"
    );
}

#[test]
fn current_username_returns_the_account_name() {
    let user = current_username();
    let expected = std::env::var("USERNAME").unwrap_or_default();
    assert!(!user.is_empty(), "username must not be empty");
    assert_eq!(user, expected, "GetUserNameW should match %USERNAME%");
}

#[test]
fn win32_input_mode_support_is_stable_and_bounded() {
    let a = win32_input_mode_supported();
    let b = win32_input_mode_supported();
    assert_eq!(a, b, "the answer must be cached");
    let t = Instant::now();
    let _ = win32_input_mode_supported();
    assert!(
        t.elapsed() < std::time::Duration::from_millis(5),
        "cached call must be instant"
    );
}
