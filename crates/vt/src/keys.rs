//! Keyboard input: turning a key press into the bytes the application expects
//! (xterm conventions, as Windows Terminal encodes them).
//!
//! The modifier parameter is shift = 1, alt = 2, ctrl = 4, added to 1.

/// A key the user pressed. `Char` carries the character as the platform's
/// keyboard layout produced it (so the shifted digit); `Numpad` is a keypad
/// key, with `'\r'`/`'\n'` for the keypad Enter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Tab,
    /// Shift+Tab.
    Backtab,
    Escape,
    Insert,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    Left,
    Right,
    Up,
    Down,
    /// F1..F20.
    F(u8),
    Numpad(char),
}

/// Keyboard modifiers. Windows and AltGr are resolved by the GUI before it
/// gets here: AltGr is not `alt`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

impl Mods {
    /// No modifier.
    pub const NONE: Mods = Mods {
        shift: false,
        ctrl: false,
        alt: false,
    };

    pub fn any(self) -> bool {
        self.shift || self.ctrl || self.alt
    }

    /// The xterm modifier parameter: shift = 1, alt = 2, ctrl = 4.
    pub fn param(self) -> u8 {
        u8::from(self.shift) + 2 * u8::from(self.alt) + 4 * u8::from(self.ctrl)
    }
}

/// Encodes a key press as the bytes to send to the application.
///
/// * `app_cursor_keys` is DECCKM (`CSI ?1 h`), `app_keypad` is DECKPAM
///   (`ESC =`) and `linefeed_newline` is mode 20 (Enter sends `\r\n`).
/// * Ctrl+letter is the matching control code; Alt prefixes `ESC`.
/// * Arrows, Home/End and F1–F4 use `ESC O` in application mode; with any
///   modifier they use the `CSI 1;<m+1>` parameter form instead.
pub fn encode_key(
    key: Key,
    mods: Mods,
    app_cursor_keys: bool,
    app_keypad: bool,
    linefeed_newline: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    encode_key_into(
        key,
        mods,
        app_cursor_keys,
        app_keypad,
        linefeed_newline,
        &mut out,
    );
    out
}

/// Like [`encode_key`] but appends to `out` instead of allocating.
pub fn encode_key_into(
    key: Key,
    mods: Mods,
    app_cursor_keys: bool,
    app_keypad: bool,
    linefeed_newline: bool,
    out: &mut Vec<u8>,
) {
    // Accept the control characters as keys, in case the GUI passes them.
    let key = match key {
        Key::Char('\r') | Key::Char('\n') => Key::Enter,
        Key::Char('\t') => Key::Tab,
        Key::Char('\u{8}') => Key::Backspace,
        Key::Char('\u{1b}') => Key::Escape,
        other => other,
    };
    let m = mods.param();
    match key {
        Key::Char(c) => encode_char(c, mods, out),
        Key::Numpad(c) => {
            if app_keypad {
                let code = match c {
                    '0'..='9' => Some(b'p' + (c as u8 - b'0')),
                    '*' => Some(b'j'),
                    '+' => Some(b'k'),
                    ',' => Some(b'l'),
                    '-' => Some(b'm'),
                    '.' => Some(b'n'),
                    '/' => Some(b'o'),
                    '\r' | '\n' => Some(b'M'),
                    _ => None,
                };
                if let Some(code) = code {
                    out.extend_from_slice(&[0x1B, b'O', code]);
                    return;
                }
            }
            if c == '\r' || c == '\n' {
                encode_enter(mods, linefeed_newline, out)
            } else {
                encode_char(c, mods, out)
            }
        }
        Key::Enter => encode_enter(mods, linefeed_newline, out),
        Key::Backspace => {
            if mods.alt {
                out.push(0x1B);
            }
            out.push(if mods.ctrl { 0x08 } else { 0x7F });
        }
        // Shift+Tab (or the Backtab key) is `ESC [ Z`; with any other
        // modifier xterm/Windows Terminal use the `CSI 27;<m+1>~` form, and a
        // completely unmodified Tab stays a tab.
        Key::Tab
            if mods
                == Mods {
                    shift: true,
                    ctrl: false,
                    alt: false,
                } =>
        {
            out.extend_from_slice(b"\x1b[Z");
        }
        Key::Tab if mods == Mods::NONE => out.push(b'\t'),
        Key::Tab | Key::Backtab => {
            if m == 0 {
                out.extend_from_slice(b"\x1b[Z");
            } else {
                tilde(out, 27, m);
            }
        }
        Key::Escape => out.push(0x1B),
        Key::Insert => tilde(out, 2, m),
        Key::Delete => tilde(out, 3, m),
        Key::PageUp => tilde(out, 5, m),
        Key::PageDown => tilde(out, 6, m),
        Key::Home => arrow(out, b'H', m, app_cursor_keys),
        Key::End => arrow(out, b'F', m, app_cursor_keys),
        Key::Up => arrow(out, b'A', m, app_cursor_keys),
        Key::Down => arrow(out, b'B', m, app_cursor_keys),
        Key::Right => arrow(out, b'C', m, app_cursor_keys),
        Key::Left => arrow(out, b'D', m, app_cursor_keys),
        Key::F(n) => {
            if (1..=4).contains(&n) {
                let final_byte = b'P' + (n - 1);
                if m == 0 {
                    out.extend_from_slice(&[0x1B, b'O', final_byte]);
                } else {
                    modified(out, 1, m, final_byte);
                }
            } else if let Some(code) = f_key_code(n) {
                tilde(out, code, m);
            }
        }
    }
}

fn encode_enter(mods: Mods, linefeed_newline: bool, out: &mut Vec<u8>) {
    if mods.alt {
        out.push(0x1B);
    }
    out.push(b'\r');
    if linefeed_newline {
        out.push(b'\n');
    }
}

/// A plain character, or its control code under Ctrl, with `ESC` in front when Alt is held.
fn encode_char(c: char, mods: Mods, out: &mut Vec<u8>) {
    if mods.ctrl {
        if let Some(code) = ctrl_code(c) {
            if mods.alt {
                out.push(0x1B);
            }
            out.push(code);
            return;
        }
    }
    if mods.alt {
        out.push(0x1B);
    }
    let mut buf = [0u8; 4];
    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
}

/// The control code Ctrl+`c` produces, where there is one.
///
/// Letters give `^A`..`^Z` (case-insensitive); `@`, space and `2` give NUL;
/// `3`..`7` give `ESC`..`US` and `8` gives DEL, as xterm and Windows Terminal
/// map them; `[`, `\`, `]`, `^` and `_` give their own low five bits.
fn ctrl_code(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        'A'..='Z' => c as u8 - b'A' + 1,
        '@' | ' ' | '2' => 0x00,
        '3' => 0x1B,
        '4' => 0x1C,
        '5' => 0x1D,
        '6' => 0x1E,
        '7' => 0x1F,
        '8' | '?' => 0x7F,
        '[' => 0x1B,
        '\\' => 0x1C,
        ']' => 0x1D,
        '^' => 0x1E,
        '_' | '/' => 0x1F,
        _ => return None,
    })
}

/// `CSI n ~`, or `CSI n ; m+1 ~` with modifiers.
fn tilde(out: &mut Vec<u8>, n: u8, m: u8) {
    out.extend_from_slice(b"\x1b[");
    push_u8(out, n);
    if m != 0 {
        out.push(b';');
        push_u8(out, m + 1);
    }
    out.extend_from_slice(b"~");
}

/// `CSI first ; m+1 final`.
fn modified(out: &mut Vec<u8>, first: u8, m: u8, final_byte: u8) {
    out.extend_from_slice(b"\x1b[");
    push_u8(out, first);
    out.push(b';');
    push_u8(out, m + 1);
    out.push(final_byte);
}

/// Arrows and Home/End: `CSI x`, `ESC O x` in application mode without
/// modifiers, `CSI 1;m+1 x` with modifiers.
fn arrow(out: &mut Vec<u8>, final_byte: u8, m: u8, app: bool) {
    if m != 0 {
        modified(out, 1, m, final_byte);
    } else if app {
        out.extend_from_slice(&[0x1B, b'O', final_byte]);
    } else {
        out.extend_from_slice(&[0x1B, b'[', final_byte]);
    }
}

/// The tilde code of F5 and up (F13–F20 as on a VT220).
fn f_key_code(n: u8) -> Option<u8> {
    Some(match n {
        5 => 15,
        6 => 17,
        7 => 18,
        8 => 19,
        9 => 20,
        10 => 21,
        11 => 23,
        12 => 24,
        13 => 25,
        14 => 26,
        15 => 28,
        16 => 29,
        17 => 31,
        18 => 32,
        19 => 33,
        20 => 34,
        _ => return None,
    })
}

fn push_u8(out: &mut Vec<u8>, mut v: u8) {
    let mut buf = [0u8; 3];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + v % 10;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    out.extend_from_slice(&buf[i..]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(key: Key, mods: Mods) -> Vec<u8> {
        encode_key(key, mods, false, false, false)
    }
    fn bytes(s: &str) -> Vec<u8> {
        s.as_bytes().to_vec()
    }
    fn m(shift: bool, ctrl: bool, alt: bool) -> Mods {
        Mods { shift, ctrl, alt }
    }

    #[test]
    fn ctrl_codes() {
        assert_eq!(ctrl_code('a'), Some(1));
        assert_eq!(ctrl_code('Z'), Some(26));
        assert_eq!(ctrl_code(' '), Some(0));
        assert_eq!(ctrl_code('2'), Some(0));
        assert_eq!(ctrl_code('@'), Some(0));
        assert_eq!(ctrl_code('3'), Some(0x1B));
        assert_eq!(ctrl_code('4'), Some(0x1C));
        assert_eq!(ctrl_code('5'), Some(0x1D));
        assert_eq!(ctrl_code('6'), Some(0x1E));
        assert_eq!(ctrl_code('7'), Some(0x1F));
        assert_eq!(ctrl_code('8'), Some(0x7F));
        assert_eq!(ctrl_code('/'), Some(0x1F));
        assert_eq!(ctrl_code('_'), Some(0x1F));
        assert_eq!(ctrl_code('['), Some(0x1B));
        assert_eq!(ctrl_code(']'), Some(0x1D));
        assert_eq!(ctrl_code('^'), Some(0x1E));
        assert_eq!(ctrl_code('\\'), Some(0x1C));
        assert_eq!(ctrl_code('1'), None);
        assert_eq!(ctrl_code('9'), None);
        assert_eq!(ctrl_code('!'), None);
        assert_eq!(ctrl_code('é'), None);
    }

    #[test]
    fn plain_and_ctrl_chars() {
        assert_eq!(enc(Key::Char('a'), Mods::NONE), bytes("a"));
        assert_eq!(enc(Key::Char('A'), m(true, false, false)), bytes("A"));
        assert_eq!(enc(Key::Char('中'), Mods::NONE), "中".as_bytes().to_vec());
        assert_eq!(enc(Key::Char('a'), m(false, true, false)), bytes("\x01"));
        assert_eq!(enc(Key::Char('A'), m(true, true, false)), bytes("\x01"));
        assert_eq!(enc(Key::Char('z'), m(false, true, false)), bytes("\x1a"));
        assert_eq!(enc(Key::Char(' '), m(false, true, false)), bytes("\x00"));
        assert_eq!(enc(Key::Char('['), m(false, true, false)), bytes("\x1b"));
        assert_eq!(enc(Key::Char('a'), m(false, false, true)), bytes("\x1ba"));
        assert_eq!(enc(Key::Char('a'), m(false, true, true)), bytes("\x1b\x01"));
        assert_eq!(
            enc(Key::Char('é'), m(false, false, true)),
            bytes("\x1b\u{e9}")
        );
        assert_eq!(
            enc(Key::Char('1'), m(false, true, false)),
            bytes("1"),
            "Ctrl+1 has no code"
        );
    }

    #[test]
    fn enter_backspace_tab_escape() {
        assert_eq!(enc(Key::Enter, Mods::NONE), bytes("\r"));
        assert_eq!(
            encode_key(Key::Enter, Mods::NONE, false, false, true),
            bytes("\r\n")
        );
        assert_eq!(enc(Key::Backspace, Mods::NONE), bytes("\x7f"));
        assert_eq!(enc(Key::Backspace, m(false, true, false)), bytes("\x08"));
        assert_eq!(
            enc(Key::Backspace, m(false, false, true)),
            bytes("\x1b\x7f")
        );
        assert_eq!(enc(Key::Tab, Mods::NONE), bytes("\t"));
        assert_eq!(enc(Key::Tab, m(true, false, false)), bytes("\x1b[Z"));
        assert_eq!(enc(Key::Backtab, Mods::NONE), bytes("\x1b[Z"));
        assert_eq!(enc(Key::Escape, Mods::NONE), bytes("\x1b"));
        assert_eq!(enc(Key::Escape, m(false, true, false)), bytes("\x1b"));
        assert_eq!(enc(Key::Char('\r'), Mods::NONE), bytes("\r"));
    }

    #[test]
    fn arrows_and_home_end() {
        for (key, f) in [
            (Key::Up, "A"),
            (Key::Down, "B"),
            (Key::Right, "C"),
            (Key::Left, "D"),
            (Key::Home, "H"),
            (Key::End, "F"),
        ] {
            assert_eq!(enc(key, Mods::NONE), bytes(&format!("\x1b[{f}")), "{key:?}");
            assert_eq!(
                encode_key(key, Mods::NONE, true, false, false),
                bytes(&format!("\x1bO{f}")),
                "{key:?}"
            );
            assert_eq!(
                encode_key(key, Mods::NONE, false, true, false),
                bytes(&format!("\x1b[{f}")),
                "keypad mode does not matter"
            );
            assert_eq!(
                encode_key(key, m(true, false, false), true, false, false),
                bytes(&format!("\x1b[1;2{f}"))
            );
            assert_eq!(
                encode_key(key, m(false, false, true), true, false, false),
                bytes(&format!("\x1b[1;3{f}"))
            );
            assert_eq!(
                encode_key(key, m(false, true, false), false, false, false),
                bytes(&format!("\x1b[1;5{f}"))
            );
            assert_eq!(
                encode_key(key, m(true, true, true), false, false, false),
                bytes(&format!("\x1b[1;8{f}"))
            );
        }
    }

    #[test]
    fn tilde_keys() {
        for (key, n) in [
            (Key::Insert, 2),
            (Key::Delete, 3),
            (Key::PageUp, 5),
            (Key::PageDown, 6),
        ] {
            assert_eq!(
                enc(key, Mods::NONE),
                bytes(&format!("\x1b[{n}~")),
                "{key:?}"
            );
            assert_eq!(
                enc(key, m(false, true, false)),
                bytes(&format!("\x1b[{n};5~"))
            );
            assert_eq!(
                enc(key, m(true, false, true)),
                bytes(&format!("\x1b[{n};4~"))
            );
            // No application-mode form, and modifiers still work in it.
            assert_eq!(
                encode_key(key, Mods::NONE, true, false, false),
                bytes(&format!("\x1b[{n}~"))
            );
        }
        assert_eq!(
            enc(Key::Delete, m(false, true, false)),
            bytes("\x1b[3;5~"),
            "Ctrl+Delete"
        );
    }

    #[test]
    fn function_keys() {
        for (n, f) in [(1, "P"), (2, "Q"), (3, "R"), (4, "S")] {
            assert_eq!(enc(Key::F(n), Mods::NONE), bytes(&format!("\x1bO{f}")));
            assert_eq!(
                enc(Key::F(n), m(false, true, false)),
                bytes(&format!("\x1b[1;5{f}"))
            );
            assert_eq!(
                enc(Key::F(n), m(true, false, false)),
                bytes(&format!("\x1b[1;2{f}"))
            );
        }
        for (n, c) in [
            (5, 15),
            (6, 17),
            (7, 18),
            (8, 19),
            (9, 20),
            (10, 21),
            (11, 23),
            (12, 24),
            (13, 25),
            (14, 26),
            (15, 28),
            (20, 34),
        ] {
            assert_eq!(
                enc(Key::F(n), Mods::NONE),
                bytes(&format!("\x1b[{c}~")),
                "F{n}"
            );
            assert_eq!(
                enc(Key::F(n), m(false, false, true)),
                bytes(&format!("\x1b[{c};3~")),
                "F{n}"
            );
        }
        assert_eq!(enc(Key::F(21), Mods::NONE), bytes(""));
        assert_eq!(enc(Key::F(0), Mods::NONE), bytes(""));
    }

    #[test]
    fn numpad() {
        for (c, code) in [
            ('0', "p"),
            ('1', "q"),
            ('9', "y"),
            ('*', "j"),
            ('+', "k"),
            (',', "l"),
            ('-', "m"),
            ('.', "n"),
            ('/', "o"),
        ] {
            assert_eq!(
                encode_key(Key::Numpad(c), Mods::NONE, false, true, false),
                bytes(&format!("\x1bO{code}")),
                "{c}"
            );
            assert_eq!(
                encode_key(Key::Numpad(c), Mods::NONE, false, false, false),
                bytes(&c.to_string()),
                "{c}"
            );
        }
        assert_eq!(
            encode_key(Key::Numpad('\r'), Mods::NONE, false, true, false),
            bytes("\x1bOM")
        );
        assert_eq!(
            encode_key(Key::Numpad('\n'), Mods::NONE, false, true, false),
            bytes("\x1bOM")
        );
        assert_eq!(
            encode_key(Key::Numpad('\r'), Mods::NONE, false, false, false),
            bytes("\r")
        );
        assert_eq!(
            encode_key(Key::Numpad('\r'), Mods::NONE, false, false, true),
            bytes("\r\n")
        );
        assert_eq!(
            encode_key(Key::Numpad('5'), m(false, true, false), false, false, false),
            bytes("\x1d"),
            "Ctrl+numpad-5 is the Ctrl+5 control code"
        );
    }

    #[test]
    fn modifier_parameter() {
        assert_eq!(Mods::NONE.param(), 0);
        assert_eq!(m(true, false, false).param(), 1);
        assert_eq!(m(false, false, true).param(), 2);
        assert_eq!(m(false, true, false).param(), 4);
        assert_eq!(m(true, true, true).param(), 7);
    }
}
