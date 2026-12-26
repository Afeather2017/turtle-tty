//! Keyboard input: virtual-key mapping, modifiers, application shortcuts.
//!
//! The live path (`app.rs`) converts a `WM_KEYDOWN` into
//! `(virtual key, Mods, produced char)` and hands it to [`encode_press`]
//! (pure, unit-tested) — `produced_char` comes from `ToUnicode` in the live
//! path and is passed in directly by the tests.

use putty_vt::{encode_key, Key, Mods};

/// Application shortcuts that are never sent to the terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    NewTab,
    CloseTab,
    NextTab,
    PrevTab,
    Copy,
    Paste,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ScrollPageUp,
    ScrollPageDown,
}

/// Virtual keys of the non-character keys the terminal cares about.
pub const VK_BACK: u32 = 0x08;
pub const VK_TAB: u32 = 0x09;
pub const VK_RETURN: u32 = 0x0D;
/// Internal discriminator for VK_RETURN with KF_EXTENDED set.
pub const KEYPAD_ENTER: u32 = 0x1000 + VK_RETURN;
pub const VK_SHIFT: u32 = 0x10;
pub const VK_CONTROL: u32 = 0x11;
pub const VK_MENU: u32 = 0x12;
pub const VK_PAUSE: u32 = 0x13;
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_SPACE: u32 = 0x20;
pub const VK_PRIOR: u32 = 0x21;
pub const VK_NEXT: u32 = 0x22;
pub const VK_END: u32 = 0x23;
pub const VK_HOME: u32 = 0x24;
pub const VK_LEFT: u32 = 0x25;
pub const VK_UP: u32 = 0x26;
pub const VK_RIGHT: u32 = 0x27;
pub const VK_DOWN: u32 = 0x28;
pub const VK_INSERT: u32 = 0x2D;
pub const VK_DELETE: u32 = 0x2E;
pub const VK_RMENU: u32 = 0xA5;
pub const VK_OEM_PLUS: u32 = 0xBB;
pub const VK_OEM_MINUS: u32 = 0xBD;
pub const VK_F1: u32 = 0x70;
pub const VK_F24: u32 = 0x87;

/// The `Key` for every virtual key that maps to a non-character key
/// (arrows, F-keys, editing keys). Character-producing keys return `None`
/// — their char comes from `ToUnicode`/`WM_CHAR`.
pub fn vk_to_key(vk: u32) -> Option<Key> {
    match vk {
        VK_BACK => Some(Key::Backspace),
        VK_TAB => Some(Key::Tab),
        VK_RETURN => Some(Key::Enter),
        KEYPAD_ENTER => Some(Key::Numpad('\r')),
        0x60..=0x69 => Some(Key::Numpad(char::from(b'0' + (vk - 0x60) as u8))),
        0x6a..=0x6f => Some(Key::Numpad(char::from(b"*+,-./"[(vk - 0x6a) as usize]))),
        VK_ESCAPE => Some(Key::Escape),
        VK_PRIOR => Some(Key::PageUp),
        VK_NEXT => Some(Key::PageDown),
        VK_END => Some(Key::End),
        VK_HOME => Some(Key::Home),
        VK_LEFT => Some(Key::Left),
        VK_UP => Some(Key::Up),
        VK_RIGHT => Some(Key::Right),
        VK_DOWN => Some(Key::Down),
        VK_INSERT => Some(Key::Insert),
        VK_DELETE => Some(Key::Delete),
        VK_F1..=VK_F24 => Some(Key::F((vk - VK_F1 + 1) as u8)),
        _ => None,
    }
}

/// The application shortcuts. Checked before any terminal encoding.
/// `shift`, `ctrl`, `alt` are the live modifier states.
pub fn app_shortcut(vk: u32, shift: bool, ctrl: bool, alt: bool) -> Option<Shortcut> {
    if alt {
        return None;
    }
    match (vk, ctrl, shift) {
        // Ctrl+Tab / Ctrl+Shift+Tab (shift flips the order, Windows style).
        (VK_TAB, true, false) => Some(Shortcut::NextTab),
        (VK_TAB, true, true) => Some(Shortcut::PrevTab),
        _ if ctrl && shift => match vk {
            0x54 /* T */ => Some(Shortcut::NewTab),
            0x57 /* W */ => Some(Shortcut::CloseTab),
            0x43 /* C */ => Some(Shortcut::Copy),
            0x56 /* V */ => Some(Shortcut::Paste),
            _ => None,
        },
        _ if ctrl && !shift && !alt => match vk {
            VK_INSERT => Some(Shortcut::Copy),
            VK_OEM_PLUS => Some(Shortcut::ZoomIn),
            VK_OEM_MINUS => Some(Shortcut::ZoomOut),
            0x30 /* 0 */ => Some(Shortcut::ZoomReset),
            _ => None,
        },
        _ if shift && !ctrl && !alt => match vk {
            VK_INSERT => Some(Shortcut::Paste),
            VK_PRIOR => Some(Shortcut::ScrollPageUp),
            VK_NEXT => Some(Shortcut::ScrollPageDown),
            _ => None,
        },
        _ => None,
    }
}

/// Encodes one key press into the bytes the terminal expects.
///
/// * `produced_char`: the character this press produces with the *current*
///   modifier state (from `ToUnicode`), if it is a character key.
/// * `altgr`: true when Ctrl + Right-Alt are both held (the layout produced
///   the character itself; no control code, no ESC prefix).
/// * The `modes` flags come from `terminal.modes()`.
///
/// `Ctrl+Shift+letter` keeps Ctrl (a terminal control code) — the copy
/// shortcut is intercepted before this is reached.
pub fn encode_press(
    vk: u32,
    mods: Mods,
    produced_char: Option<char>,
    altgr: bool,
    app_cursor_keys: bool,
    app_keypad: bool,
    linefeed_newline: bool,
) -> Option<Vec<u8>> {
    let mods = if altgr { Mods::NONE } else { mods };
    if let Some(key) = vk_to_key(vk) {
        return Some(encode_key(
            key,
            mods,
            app_cursor_keys,
            app_keypad,
            linefeed_newline,
        ));
    }
    // Character key: `encode_key` does all the work — Ctrl+letter becomes
    // the control code, Alt+letter gets the ESC prefix, AltGr (mods cleared)
    // sends the plain character.
    if let Some(c) = produced_char {
        let key = match c {
            '\r' | '\n' => Key::Enter,
            '\t' => Key::Tab,
            '\u{8}' => Key::Backspace,
            '\u{1b}' => Key::Escape,
            other => Key::Char(other),
        };
        return Some(encode_key(
            key,
            mods,
            app_cursor_keys,
            app_keypad,
            linefeed_newline,
        ));
    }
    None
}

/// Encodes a character press directly (IME input arrives as `WM_CHAR`
/// UTF-16 units without usable VK information). Control characters and
/// Enter/Tab/Backspace go through [`encode_key`] so the modifier-dependent
/// sequences match.
pub fn encode_char_input(units: &[u16], mods: Mods, linefeed_newline: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let text = String::from_utf16_lossy(units);
    for c in text.chars() {
        let key = match c {
            '\r' | '\n' => Key::Enter,
            '\t' => Key::Tab,
            '\u{8}' => Key::Backspace,
            '\u{1b}' => Key::Escape,
            other => Key::Char(other),
        };
        out.extend_from_slice(&encode_key(
            key,
            if matches!(key, Key::Char(_)) {
                Mods::NONE
            } else {
                mods
            },
            false,
            false,
            linefeed_newline,
        ));
    }
    out
}

// (Character keys are decided by `produced_char`; there is no need to
// classify VKs here.)

#[cfg(test)]
mod tests {
    use super::*;

    fn key(vk: u32, mods: Mods, ch: Option<char>) -> Vec<u8> {
        encode_press(vk, mods, ch, false, false, false, false).expect("encodes")
    }

    #[test]
    fn control_letters_send_control_codes() {
        let ctrl = Mods {
            ctrl: true,
            ..Mods::NONE
        };
        assert_eq!(key(0x43, ctrl, Some('c')), vec![0x03], "Ctrl+C");
        assert_eq!(key(0x41, ctrl, Some('a')), vec![0x01], "Ctrl+A");
        assert_eq!(key(0x5B, ctrl, Some('[')), vec![0x1B], "Ctrl+[ is ESC");
        // Ctrl+Shift+letter keeps the control code when it reaches us.
        let ctrl_shift = Mods {
            ctrl: true,
            shift: true,
            ..Mods::NONE
        };
        assert_eq!(key(0x43, ctrl_shift, Some('c')), vec![0x03]);
    }

    #[test]
    fn alt_letters_get_the_esc_prefix() {
        let alt = Mods {
            alt: true,
            ..Mods::NONE
        };
        assert_eq!(key(0x41, alt, Some('a')), vec![0x1B, b'a'], "Alt+a");
        let alt_shift = Mods {
            alt: true,
            shift: true,
            ..Mods::NONE
        };
        assert_eq!(
            key(0x41, alt_shift, Some('A')),
            vec![0x1B, b'A'],
            "Alt+Shift+a"
        );
    }

    #[test]
    fn arrows_respect_application_cursor_keys() {
        let none = Mods::NONE;
        assert_eq!(key(VK_UP, none, None), vec![0x1B, b'[', b'A']);
        let app = true;
        let up = encode_press(VK_UP, none, None, false, app, false, false).expect("encodes");
        assert_eq!(up, vec![0x1B, b'O', b'A']);
        // With a modifier the parameterised form is used in both modes.
        let shift = Mods {
            shift: true,
            ..Mods::NONE
        };
        let shifted = encode_press(VK_UP, shift, None, false, app, false, false).expect("encodes");
        assert_eq!(&shifted[..2], &[0x1B, b'[']);
        assert_eq!(shifted.last(), Some(&b'A'));
        assert!(shifted.windows(3).any(|w| w == [b'1', b';', b'2']));
    }

    #[test]
    fn f_keys_and_editing_keys() {
        let none = Mods::NONE;
        assert_eq!(key(VK_F1, none, None), vec![0x1B, b'O', b'P']);
        assert_eq!(
            key(VK_F1 + 4, none, None),
            vec![0x1B, b'[', b'1', b'5', b'~']
        );
        assert_eq!(key(VK_HOME, none, None), vec![0x1B, b'[', b'H']);
        assert_eq!(key(VK_DELETE, none, None), vec![0x1B, b'[', b'3', b'~']);
        assert_eq!(key(VK_BACK, none, None), vec![0x7F]);
        let ctrl = Mods {
            ctrl: true,
            ..Mods::NONE
        };
        assert_eq!(key(VK_BACK, ctrl, None), vec![0x08], "Ctrl+Backspace is BS");
    }

    #[test]
    fn enter_and_tab() {
        let none = Mods::NONE;
        assert_eq!(key(VK_RETURN, none, None), vec![b'\r']);
        assert_eq!(key(VK_TAB, none, None), vec![b'\t']);
        let app = true;
        assert_eq!(
            encode_press(VK_RETURN, none, Some('\r'), false, false, app, false).unwrap(),
            b"\r"
        );
        let enter = encode_press(KEYPAD_ENTER, none, Some('\r'), false, false, app, false)
            .expect("encodes");
        assert_eq!(
            enter,
            vec![0x1B, b'O', b'M'],
            "keypad Enter in application mode"
        );
    }

    #[test]
    fn altgr_strips_the_modifiers_and_sends_the_character() {
        // On a German layout AltGr+q produces @: Ctrl+RAlt are held but the
        // layout produced '@' — send '@', not a control code.
        let bytes = encode_press(
            0x51,
            Mods {
                ctrl: true,
                alt: true,
                ..Mods::NONE
            },
            Some('@'),
            true,
            false,
            false,
            false,
        )
        .expect("encodes");
        assert_eq!(bytes, "@".as_bytes());
    }

    #[test]
    fn shortcuts_are_recognised_and_terminal_keys_are_not() {
        let (c, s, a) = (true, true, false);
        assert_eq!(
            app_shortcut(0x54, s, c, a),
            Some(Shortcut::NewTab),
            "Ctrl+Shift+T"
        );
        assert_eq!(
            app_shortcut(0x57, s, c, a),
            Some(Shortcut::CloseTab),
            "Ctrl+Shift+W"
        );
        assert_eq!(app_shortcut(0x43, s, c, a), Some(Shortcut::Copy));
        assert_eq!(app_shortcut(0x56, s, c, a), Some(Shortcut::Paste));
        assert_eq!(app_shortcut(VK_TAB, false, c, a), Some(Shortcut::NextTab));
        assert_eq!(app_shortcut(VK_TAB, true, c, a), Some(Shortcut::PrevTab));
        assert_eq!(app_shortcut(VK_INSERT, false, c, a), Some(Shortcut::Copy));
        assert_eq!(
            app_shortcut(VK_INSERT, true, false, a),
            Some(Shortcut::Paste)
        );
        assert_eq!(
            app_shortcut(VK_OEM_PLUS, false, c, a),
            Some(Shortcut::ZoomIn)
        );
        assert_eq!(
            app_shortcut(VK_OEM_MINUS, false, c, a),
            Some(Shortcut::ZoomOut)
        );
        assert_eq!(app_shortcut(0x30, false, c, a), Some(Shortcut::ZoomReset));
        assert_eq!(
            app_shortcut(VK_PRIOR, true, false, a),
            Some(Shortcut::ScrollPageUp)
        );
        assert_eq!(
            app_shortcut(VK_NEXT, true, false, a),
            Some(Shortcut::ScrollPageDown)
        );
        // Plain keys and Ctrl+letter are terminal input, not shortcuts.
        assert_eq!(app_shortcut(0x43, false, false, false), None, "plain C");
        assert_eq!(
            app_shortcut(0x43, false, true, false),
            None,
            "Ctrl+C is input"
        );
        assert_eq!(app_shortcut(VK_UP, false, false, false), None);
        // Anything with Alt stays with the terminal.
        assert_eq!(app_shortcut(0x54, true, true, true), None);
    }

    #[test]
    fn char_input_encodes_utf8_and_control_chars() {
        let bytes = encode_char_input(&[0x4F60, 0x597D], Mods::NONE, false);
        assert_eq!(bytes, "你好".as_bytes());
        // A paste-like batch with Enter: the Enter goes through encode_key
        // (so LNM is honoured) while the text is literal UTF-8.
        let bytes = encode_char_input(&[0x61, 0x0D], Mods::NONE, false);
        assert_eq!(bytes, b"a\r");
        // Application cursor keys do not affect plain characters.
        let bytes = encode_char_input(&[0x78], Mods::NONE, false);
        assert_eq!(bytes, b"x");
    }
}
