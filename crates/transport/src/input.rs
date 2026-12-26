//! Win32-input-mode keyboard encoding and support detection.
//!
//! In win32-input-mode a ConPTY client no longer sends characters: it sends
//! each key event as a CSI sequence
//!
//! ```text
//! ESC [ Vk ; Sc ; Uc ; Kd ; Cs ; Rc _
//! ```
//!
//! with all six fields in decimal (spec: `microsoft/terminal`,
//! `doc/specs/[extensions] Alternate buffer and win32-input-mode.md`, PR #4999):
//!
//! * `Vk` — the virtual-key code (`KEY_EVENT_RECORD.wVirtualKeyCode`),
//! * `Sc` — the scan code (`wVirtualScanCode`),
//! * `Uc` — the UTF-16 code unit of the produced character, 0 when the key
//!   produces none. A character outside the BMP is a surrogate pair and is
//!   sent as **two** sequences, one per code unit,
//! * `Kd` — 1 for key down, 0 for key up,
//! * `Cs` — the control-key state bits (the [`CTRL_*`](self) constants,
//!   mirroring `KEY_EVENT_RECORD.dwControlKeyState`),
//! * `Rc` — the repeat count (`wRepeatCount`).
//!
//! # Experiment (a) outcome on the reference machine (Windows 10, 19044)
//!
//! Win32-input-mode is only negotiated through `PSEUDOCONSOLE_WIN32_INPUT_MODE`
//! on the *pseudoconsole* transport, and on this machine that transport is
//! broken at the OS level: every client dies during console initialization
//! with `STATUS_DLL_INIT_FAILED` regardless of flags (see the
//! `crate::conpty` module docs). The flag therefore could not be validated
//! end-to-end here, and the transport that *does* work on this machine (the
//! legacy headless-conhost launch) accepts plain UTF-8/VT input only — the
//! `CSI Vk;Sc;Uc;Kd;Cs;Rc_` sequences sent without the flag are discarded by
//! the inbox conhost as an unknown CSI (verified: typing via sequences has no
//! effect and nothing is echoed).
//!
//! **The application should use plain UTF-8 input on this build** (verified:
//! Chinese characters round-trip correctly with the flag off, code page 936
//! notwithstanding). [`win32_input_mode_supported`] stays as the build-number
//! gate for machines where the pseudoconsole transport works; on this
//! machine `ConPty::spawn` silently ignores `SpawnSpec::win32_input_mode`.

use std::fmt::Write as _;
use std::sync::OnceLock;

use crate::win32;

/// `Cs` bit: the right Alt key (AltGr) was held. (`RIGHT_ALT_PRESSED`)
pub const CTRL_RIGHT_ALT: u32 = 0x01;
/// `Cs` bit: the left Alt key was held. (`LEFT_ALT_PRESSED`)
pub const CTRL_LEFT_ALT: u32 = 0x02;
/// `Cs` bit: the right Ctrl key was held. (`RIGHT_CTRL_PRESSED`)
pub const CTRL_RIGHT_CTRL: u32 = 0x04;
/// `Cs` bit: the left Ctrl key was held. (`LEFT_CTRL_PRESSED`)
pub const CTRL_LEFT_CTRL: u32 = 0x08;
/// `Cs` bit: either Shift key was held. (`SHIFT_PRESSED`)
pub const CTRL_SHIFT: u32 = 0x10;
/// `Cs` bit: NumLock was on. (`NUMLOCK_ON`)
pub const CTRL_NUM_LOCK: u32 = 0x20;
/// `Cs` bit: ScrollLock was on. (`SCROLLLOCK_ON`)
pub const CTRL_SCROLL_LOCK: u32 = 0x40;
/// `Cs` bit: CapsLock was on. (`CAPSLOCK_ON`)
pub const CTRL_CAPS_LOCK: u32 = 0x80;

/// One key event, in the exact shape of a console `KEY_EVENT_RECORD`. This is
/// the input the GUI captures and [`encode_win32_input`] turns into the
/// win32-input-mode sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    /// Win32 virtual-key code (`KEY_EVENT_RECORD.wVirtualKeyCode`).
    pub virtual_key: u16,
    /// Hardware scan code (`KEY_EVENT_RECORD.wVirtualScanCode`).
    pub scan_code: u16,
    /// The UTF-16 code unit the key produced, or 0 for none. For characters
    /// outside the BMP emit two events with the high and then the low
    /// surrogate (ConPTY expects one sequence per code unit).
    pub unicode_char: u16,
    /// True for key down, false for key up.
    pub key_down: bool,
    /// [`CTRL_*`](self) bits describing the modifier state.
    pub control_key_state: u32,
    /// Repeat count, normally 1.
    pub repeat_count: u16,
}

/// Encodes one key event as the win32-input-mode sequence
/// `ESC [ Vk ; Sc ; Uc ; Kd ; Cs ; Rc _` with decimal fields; the final byte
/// is `_` (0x5F). A surrogate pair is encoded as two sequences by calling
/// this once per code unit (high surrogate first).
pub fn encode_win32_input(ev: &KeyEvent) -> Vec<u8> {
    let mut s = String::with_capacity(24);
    let _ = write!(
        s,
        "\x1b[{};{};{};{};{};{}_",
        ev.virtual_key,
        ev.scan_code,
        ev.unicode_char,
        u8::from(ev.key_down),
        ev.control_key_state,
        ev.repeat_count
    );
    s.into_bytes()
}

/// Whether this Windows build's inbox `conhost.exe` is new enough to parse
/// win32-input-mode sequences when a pseudoconsole is created with
/// `PSEUDOCONSOLE_WIN32_INPUT_MODE` (0x4): the feature shipped with the
/// Windows 10 May 2020 update, build 19041, so this is
/// `os_build_number() >= 19041`.
///
/// Note for the reference machine (Windows 10, build 19044): the build check
/// answers `true`, but the pseudoconsole transport itself is broken there
/// (see the `crate::conpty` module docs), so win32-input-mode could not be
/// exercised end-to-end and the flag is ignored by [`ConPty::spawn`]; use
/// plain UTF-8 input.
pub fn win32_input_mode_supported() -> bool {
    const MIN_BUILD: u32 = 19041;
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| win32::os_build_number() >= MIN_BUILD)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn encodes_the_documented_sequence() {
        // 'a' key down: VK 0x41 = 65, scan 0x1E = 30, 'a' = 97.
        assert_eq!(
            encode_win32_input(&key(65, 30, 97, true, 0)),
            b"\x1b[65;30;97;1;0;1_".to_vec()
        );
        // Key up of the same key: only the Kd field changes.
        assert_eq!(
            encode_win32_input(&key(65, 30, 97, false, 0)),
            b"\x1b[65;30;97;0;0;1_".to_vec()
        );
        // Enter: VK 0x0D = 13, scan 0x1C = 28, CR = 13.
        assert_eq!(
            encode_win32_input(&key(13, 28, 13, true, 0)),
            b"\x1b[13;28;13;1;0;1_".to_vec()
        );
    }

    #[test]
    fn encodes_modifier_bits() {
        // Ctrl+Shift+D, no character produced: Uc = 0.
        let cs = CTRL_LEFT_CTRL | CTRL_SHIFT;
        assert_eq!(cs, 0x18);
        assert_eq!(
            encode_win32_input(&key(68, 32, 0, true, cs)),
            b"\x1b[68;32;0;1;24;1_".to_vec()
        );
        // CapsLock on while typing 'b'.
        assert_eq!(
            encode_win32_input(&key(66, 48, 98, true, CTRL_CAPS_LOCK)),
            b"\x1b[66;48;98;1;128;1_".to_vec()
        );
        // AltGr ('@' on a German layout): RIGHT_ALT, which conhost reports as
        // LEFT_CTRL | RIGHT_ALT on some layouts — both bits round-trip.
        let cs = CTRL_RIGHT_ALT | CTRL_LEFT_CTRL;
        assert_eq!(
            encode_win32_input(&key(50, 3, 0, true, cs)),
            b"\x1b[50;3;0;1;9;1_".to_vec()
        );
    }

    #[test]
    fn encodes_surrogate_pairs_as_two_sequences() {
        // U+1F600 (U+D83D U+DE00) — the emoji itself comes through as two
        // sequences, one per UTF-16 code unit.
        let high = key(0, 0, 0xD83D, true, 0);
        let low = key(0, 0, 0xDE00, true, 0);
        let mut both = encode_win32_input(&high);
        both.extend_from_slice(&encode_win32_input(&low));
        assert_eq!(
            both,
            b"\x1b[0;0;55357;1;0;1_\x1b[0;0;56832;1;0;1_".to_vec()
        );
    }

    #[test]
    fn encodes_repeat_count() {
        let mut ev = key(9, 2, 9, true, 0); // Tab held down
        ev.repeat_count = 3;
        assert_eq!(encode_win32_input(&ev), b"\x1b[9;2;9;1;0;3_".to_vec());
    }
}
