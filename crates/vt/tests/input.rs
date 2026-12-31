//! Input encoding: every key row, mouse encodings, bracketed paste, focus.

mod common;

use common::*;
use turtle_tty_vt::{encode_key, Key, Mods, MouseEvent, MouseKind, MouseMode};

fn m(shift: bool, ctrl: bool, alt: bool) -> Mods {
    Mods { shift, ctrl, alt }
}

#[test]
fn every_ctrl_letter() {
    for i in 0..26u8 {
        let ch = (b'a' + i) as char;
        assert_eq!(
            encode_key(Key::Char(ch), m(false, true, false), false, false, false),
            vec![i + 1],
            "ctrl+{ch}"
        );
        let upper = (b'A' + i) as char;
        assert_eq!(
            encode_key(Key::Char(upper), m(true, true, false), false, false, false),
            vec![i + 1],
            "ctrl+{upper}"
        );
    }
}

#[test]
fn ctrl_punctuation_rows() {
    let rows: &[(char, u8)] = &[
        ('@', 0x00),
        (' ', 0x00),
        ('2', 0x00),
        ('3', 0x1B),
        ('4', 0x1C),
        ('5', 0x1D),
        ('6', 0x1E),
        ('7', 0x1F),
        ('8', 0x7F),
        ('?', 0x7F),
        ('[', 0x1B),
        ('\\', 0x1C),
        (']', 0x1D),
        ('^', 0x1E),
        ('_', 0x1F),
        ('/', 0x1F),
    ];
    for (ch, code) in rows {
        assert_eq!(
            encode_key(Key::Char(*ch), m(false, true, false), false, false, false),
            vec![*code],
            "ctrl+{ch}"
        );
    }
    // No code: the character passes through.
    assert_eq!(
        encode_key(Key::Char('9'), m(false, true, false), false, false, false),
        b"9"
    );
    assert_eq!(
        encode_key(Key::Char('!'), m(false, true, false), false, false, false),
        b"!"
    );
}

#[test]
fn alt_and_altctrl_characters() {
    assert_eq!(
        encode_key(Key::Char('x'), m(false, false, true), false, false, false),
        b"\x1bx"
    );
    assert_eq!(
        encode_key(Key::Char('X'), m(true, false, true), false, false, false),
        b"\x1bX"
    );
    assert_eq!(
        encode_key(Key::Char('c'), m(false, true, true), false, false, false),
        b"\x1b\x03"
    );
    assert_eq!(
        encode_key(Key::Char('中'), m(false, false, true), false, false, false),
        "\x1b中".as_bytes()
    );
    assert_eq!(
        encode_key(Key::Char('é'), m(false, false, false), false, false, false),
        "é".as_bytes()
    );
}

#[test]
fn enter_backspace_tab_escape_rows() {
    let lf = |key: Key, mods: Mods, lf: bool| encode_key(key, mods, false, false, lf);
    assert_eq!(lf(Key::Enter, Mods::NONE, false), b"\r");
    assert_eq!(lf(Key::Enter, Mods::NONE, true), b"\r\n", "mode 20");
    assert_eq!(lf(Key::Enter, m(false, true, false), false), b"\r");
    assert_eq!(lf(Key::Enter, m(false, false, true), false), b"\x1b\r");
    assert_eq!(lf(Key::Backspace, Mods::NONE, false), b"\x7f");
    assert_eq!(
        lf(Key::Backspace, m(false, true, false), false),
        b"\x08",
        "ctrl+backspace"
    );
    assert_eq!(
        lf(Key::Backspace, m(false, false, true), false),
        b"\x1b\x7f"
    );
    assert_eq!(lf(Key::Tab, Mods::NONE, false), b"\t");
    assert_eq!(
        lf(Key::Tab, m(true, false, false), false),
        b"\x1b[Z",
        "shift+tab"
    );
    assert_eq!(lf(Key::Backtab, Mods::NONE, false), b"\x1b[Z");
    assert_eq!(
        lf(Key::Backtab, m(true, false, false), false),
        b"\x1b[27;2~",
        "shift+Backtab uses the 27-form"
    );
    assert_eq!(
        lf(Key::Tab, m(false, true, false), false),
        b"\x1b[27;5~",
        "ctrl+tab uses the modifier form"
    );
    assert_eq!(lf(Key::Tab, m(false, false, true), false), b"\x1b[27;3~");
    assert_eq!(lf(Key::Escape, Mods::NONE, false), b"\x1b");
    assert_eq!(lf(Key::Escape, m(false, true, false), false), b"\x1b");
    assert_eq!(lf(Key::Char('\r'), Mods::NONE, false), b"\r");
    assert_eq!(lf(Key::Char('\n'), Mods::NONE, false), b"\r");
    assert_eq!(lf(Key::Char('\t'), Mods::NONE, false), b"\t");
}

#[test]
fn arrow_and_navigation_rows() {
    let arrows = [
        (Key::Up, "A"),
        (Key::Down, "B"),
        (Key::Right, "C"),
        (Key::Left, "D"),
        (Key::Home, "H"),
        (Key::End, "F"),
    ];
    for (key, f) in arrows {
        // Normal mode.
        assert_eq!(
            encode_key(key, Mods::NONE, false, false, false),
            format!("\x1b[{f}").into_bytes(),
            "{key:?}"
        );
        // Application cursor keys (DECCKM).
        assert_eq!(
            encode_key(key, Mods::NONE, true, false, false),
            format!("\x1bO{f}").into_bytes(),
            "{key:?}"
        );
        // Application keypad does not change them.
        assert_eq!(
            encode_key(key, Mods::NONE, false, true, false),
            format!("\x1b[{f}").into_bytes(),
            "{key:?}"
        );
        // Modifier sums: shift=1, alt=2, ctrl=4 (m = 1 + sum).
        assert_eq!(
            encode_key(key, m(true, false, false), false, false, false),
            format!("\x1b[1;2{f}").into_bytes()
        );
        assert_eq!(
            encode_key(key, m(false, false, true), false, false, false),
            format!("\x1b[1;3{f}").into_bytes()
        );
        assert_eq!(
            encode_key(key, m(false, true, false), false, false, false),
            format!("\x1b[1;5{f}").into_bytes()
        );
        assert_eq!(
            encode_key(key, m(false, true, true), false, false, false),
            format!("\x1b[1;7{f}").into_bytes()
        );
        assert_eq!(
            encode_key(key, m(true, true, true), true, false, false),
            format!("\x1b[1;8{f}").into_bytes()
        );
    }
}

#[test]
fn tilde_key_rows() {
    let keys = [
        (Key::Insert, 2),
        (Key::Delete, 3),
        (Key::PageUp, 5),
        (Key::PageDown, 6),
    ];
    for (key, n) in keys {
        assert_eq!(
            encode_key(key, Mods::NONE, false, false, false),
            format!("\x1b[{n}~").into_bytes(),
            "{key:?}"
        );
        assert_eq!(
            encode_key(key, m(false, true, false), false, false, false),
            format!("\x1b[{n};5~").into_bytes()
        );
        assert_eq!(
            encode_key(key, m(true, false, true), false, false, false),
            format!("\x1b[{n};4~").into_bytes()
        );
        // No application-mode variant.
        assert_eq!(
            encode_key(key, Mods::NONE, true, false, false),
            format!("\x1b[{n}~").into_bytes()
        );
    }
}

#[test]
fn function_key_rows() {
    for (n, f) in [(1u8, "P"), (2, "Q"), (3, "R"), (4, "S")] {
        assert_eq!(
            encode_key(Key::F(n), Mods::NONE, false, false, false),
            format!("\x1bO{f}").into_bytes(),
            "F{n}"
        );
        assert_eq!(
            encode_key(Key::F(n), m(false, true, false), false, false, false),
            format!("\x1b[1;5{f}").into_bytes(),
            "F{n}"
        );
        assert_eq!(
            encode_key(Key::F(n), m(true, false, false), false, false, false),
            format!("\x1b[1;2{f}").into_bytes()
        );
    }
    for (n, code) in [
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
        (16, 29),
        (17, 31),
        (18, 32),
        (19, 33),
        (20, 34),
    ] {
        assert_eq!(
            encode_key(Key::F(n), Mods::NONE, false, false, false),
            format!("\x1b[{code}~").into_bytes(),
            "F{n}"
        );
        assert_eq!(
            encode_key(Key::F(n), m(false, true, false), false, false, false),
            format!("\x1b[{code};5~").into_bytes(),
            "F{n}"
        );
    }
}

#[test]
fn numpad_rows() {
    let digits = [
        ('0', "p"),
        ('1', "q"),
        ('2', "r"),
        ('3', "s"),
        ('4', "t"),
        ('5', "u"),
        ('6', "v"),
        ('7', "w"),
        ('8', "x"),
        ('9', "y"),
    ];
    for (d, code) in digits {
        assert_eq!(
            encode_key(Key::Numpad(d), Mods::NONE, false, true, false),
            format!("\x1bO{code}").into_bytes(),
            "{d}"
        );
        assert_eq!(
            encode_key(Key::Numpad(d), Mods::NONE, false, false, false),
            d.to_string().into_bytes(),
            "{d}"
        );
    }
    for (d, code) in [
        ('*', "j"),
        ('+', "k"),
        (',', "l"),
        ('-', "m"),
        ('.', "n"),
        ('/', "o"),
    ] {
        assert_eq!(
            encode_key(Key::Numpad(d), Mods::NONE, false, true, false),
            format!("\x1bO{code}").into_bytes(),
            "{d}"
        );
    }
    assert_eq!(
        encode_key(Key::Numpad('\r'), Mods::NONE, false, true, false),
        b"\x1bOM"
    );
    assert_eq!(
        encode_key(Key::Numpad('\n'), Mods::NONE, false, true, false),
        b"\x1bOM"
    );
    assert_eq!(
        encode_key(Key::Numpad('\r'), Mods::NONE, false, false, false),
        b"\r"
    );
    assert_eq!(
        encode_key(Key::Numpad('\r'), Mods::NONE, false, false, true),
        b"\r\n"
    );
}

fn mouse(
    t: &mut turtle_tty_vt::Terminal,
    kind: MouseKind,
    button: u8,
    col: u16,
    row: u16,
    mods: Mods,
) -> Option<Vec<u8>> {
    t.encode_mouse(MouseEvent {
        kind,
        button,
        col,
        row,
        mods,
    })
}

#[test]
fn mouse_disabled_by_default() {
    let t = &mut sized(80, 24);
    for kind in [
        MouseKind::Down,
        MouseKind::Up,
        MouseKind::Move,
        MouseKind::WheelUp,
        MouseKind::WheelDown,
    ] {
        assert_eq!(mouse(t, kind, 0, 5, 5, Mods::NONE), None, "{kind:?}");
    }
}

#[test]
fn x10_mouse() {
    let t = &mut sized(300, 300);
    feed(t, b"\x1b[?9h");
    // Down at (5,3): button 0 -> 32, coords 6+32=38, 4+32=36.
    assert_eq!(
        mouse(t, MouseKind::Down, 0, 5, 3, Mods::NONE),
        Some(b"\x1b[M &$".to_vec())
    );
    // Down at (0,0) with button 2: bytes 34, 33, 33.
    assert_eq!(
        mouse(t, MouseKind::Down, 2, 0, 0, Mods::NONE),
        Some(b"\x1b[M\"!!".to_vec())
    );
    // X10: releases, motion and the wheel are not reported.
    assert_eq!(mouse(t, MouseKind::Up, 0, 5, 3, Mods::NONE), None);
    assert_eq!(mouse(t, MouseKind::Move, 3, 5, 3, Mods::NONE), None);
    assert_eq!(mouse(t, MouseKind::WheelUp, 64, 5, 3, Mods::NONE), None);
    // Coordinates beyond 223 cannot be encoded: nothing is sent.
    assert_eq!(mouse(t, MouseKind::Down, 0, 224, 3, Mods::NONE), None);
}

#[test]
fn normal_mouse_1000() {
    let t = &mut sized(80, 24);
    feed(t, b"\x1b[?1000h");
    // Press left at (5,3): button 0+32, coords 6+32=38, 4+32=36.
    assert_eq!(
        mouse(t, MouseKind::Down, 0, 5, 3, Mods::NONE),
        Some(b"\x1b[M &$".to_vec())
    );
    // Release reports button 3 (byte 35).
    assert_eq!(
        mouse(t, MouseKind::Up, 0, 5, 3, Mods::NONE),
        Some(b"\x1b[M#&$".to_vec())
    );
    // Motion without buttons is not reported in mode 1000.
    assert_eq!(mouse(t, MouseKind::Move, 3, 5, 3, Mods::NONE), None);
    // The wheel is 64/65: bytes 96/97.
    assert_eq!(
        mouse(t, MouseKind::WheelUp, 64, 10, 10, Mods::NONE),
        Some(b"\x1b[M`++".to_vec())
    );
    assert_eq!(
        mouse(t, MouseKind::WheelDown, 65, 10, 10, Mods::NONE),
        Some(b"\x1b[Ma++".to_vec())
    );
    // Modifiers at (0,0): shift +4, alt +8, ctrl +16.
    assert_eq!(
        mouse(t, MouseKind::Down, 0, 0, 0, m(true, false, false)),
        Some(b"\x1b[M$!!".to_vec())
    );
    assert_eq!(
        mouse(t, MouseKind::Down, 0, 0, 0, m(false, false, true)),
        Some(b"\x1b[M(!!".to_vec())
    );
    assert_eq!(
        mouse(t, MouseKind::Down, 0, 0, 0, m(false, true, false)),
        Some(b"\x1b[M0!!".to_vec())
    );
    assert_eq!(
        mouse(t, MouseKind::Down, 0, 0, 0, m(true, true, true)),
        Some(b"\x1b[M<!!".to_vec())
    );
    // Coordinates up to 222 (0-based) encode; byte = coord + 1 + 32.
    assert_eq!(
        mouse(t, MouseKind::Down, 0, 222, 3, Mods::NONE),
        Some(b"\x1b[M \xff$".to_vec())
    );
    assert_eq!(
        mouse(t, MouseKind::Down, 0, 223, 3, Mods::NONE),
        None,
        "223 does not fit the byte encoding"
    );
}

#[test]
fn button_and_any_event_mouse() {
    let t = &mut sized(80, 24);
    feed(t, b"\x1b[?1002h");
    // Drag (move with a button held): motion bit 32 -> button byte 64.
    assert_eq!(
        mouse(t, MouseKind::Move, 0, 5, 3, Mods::NONE),
        Some(b"\x1b[M@&$".to_vec())
    );
    // Plain moves are not.
    assert_eq!(mouse(t, MouseKind::Move, 3, 5, 3, Mods::NONE), None);
    feed(t, b"\x1b[?1003h");
    // Now plain moves are reported too.
    assert_eq!(
        mouse(t, MouseKind::Move, 3, 5, 3, Mods::NONE),
        Some(b"\x1b[MC&$".to_vec()),
        "plain move: button 3 + motion"
    );
    assert_eq!(
        mouse(t, MouseKind::Move, 3, 40, 20, Mods::NONE),
        Some(b"\x1b[MCI5".to_vec())
    );
}

#[test]
fn sgr_mouse_1006() {
    let t = &mut sized(80, 24);
    feed(t, b"\x1b[?1000h\x1b[?1006h");
    assert_eq!(
        mouse(t, MouseKind::Down, 0, 5, 3, Mods::NONE),
        Some(b"\x1b[<0;6;4M".to_vec())
    );
    assert_eq!(
        mouse(t, MouseKind::Up, 0, 5, 3, Mods::NONE),
        Some(b"\x1b[<0;6;4m".to_vec()),
        "release uses m and keeps the button"
    );
    assert_eq!(
        mouse(t, MouseKind::Down, 1, 5, 3, Mods::NONE),
        Some(b"\x1b[<1;6;4M".to_vec())
    );
    assert_eq!(
        mouse(t, MouseKind::Down, 2, 5, 3, m(false, true, true)),
        Some(b"\x1b[<26;6;4M".to_vec()),
        "2+alt(8)+ctrl(16)"
    );
    // The wheel.
    assert_eq!(
        mouse(t, MouseKind::WheelUp, 64, 10, 10, Mods::NONE),
        Some(b"\x1b[<64;11;11M".to_vec())
    );
    assert_eq!(
        mouse(t, MouseKind::WheelDown, 65, 10, 10, Mods::NONE),
        Some(b"\x1b[<65;11;11M".to_vec())
    );
    // Motion in 1000+1006 is only sent if 1002/1003 is on.
    assert_eq!(mouse(t, MouseKind::Move, 3, 5, 3, Mods::NONE), None);
    feed(t, b"\x1b[?1003h");
    assert_eq!(
        mouse(t, MouseKind::Move, 3, 5, 3, Mods::NONE),
        Some(b"\x1b[<35;6;4M".to_vec())
    );
    // Large coordinates are fine in SGR.
    assert_eq!(
        mouse(t, MouseKind::Down, 0, 2000, 2000, Mods::NONE),
        Some(b"\x1b[<0;2001;2001M".to_vec())
    );
}

#[test]
fn urxvt_mouse_1015() {
    let t = &mut sized(80, 24);
    feed(t, b"\x1b[?1000h\x1b[?1015h");
    assert_eq!(
        mouse(t, MouseKind::Down, 0, 5, 3, Mods::NONE),
        Some(b"\x1b[32;6;4M".to_vec())
    );
    // Release: button becomes 3.
    assert_eq!(
        mouse(t, MouseKind::Up, 0, 5, 3, Mods::NONE),
        Some(b"\x1b[35;6;4M".to_vec())
    );
    assert_eq!(
        mouse(t, MouseKind::WheelUp, 64, 10, 10, Mods::NONE),
        Some(b"\x1b[96;11;11M".to_vec())
    );
}

#[test]
fn utf8_mouse_1005() {
    let t = &mut sized(2400, 2400);
    feed(t, b"\x1b[?1000h\x1b[?1005h");
    // (5,3): the same bytes as the classic encoding here.
    assert_eq!(
        mouse(t, MouseKind::Down, 0, 5, 3, Mods::NONE),
        Some(b"\x1b[M &$".to_vec())
    );
    // Coordinates ≥ 95 spill into two-byte UTF-8 (128 is a free-standing lead byte).
    let got = mouse(t, MouseKind::Down, 0, 95, 3, Mods::NONE).unwrap();
    let text = String::from_utf8(got).unwrap();
    assert!(
        text.starts_with("\x1b[M ") && text.ends_with("$"),
        "button byte stays ASCII: {text:?}"
    );
    assert!(
        text.contains('\u{80}'),
        "coordinate 96+32=128 in UTF-8: {text:?}"
    );
    // Beyond 2015 nothing is sent.
    assert_eq!(mouse(t, MouseKind::Down, 0, 2016, 10, Mods::NONE), None);
}

#[test]
fn mouse_mode_changes_stop_reporting() {
    let t = &mut sized(80, 24);
    feed(t, b"\x1b[?1000h");
    assert!(mouse(t, MouseKind::Down, 0, 0, 0, Mods::NONE).is_some());
    feed(t, b"\x1b[?1000l");
    assert_eq!(mouse(t, MouseKind::Down, 0, 0, 0, Mods::NONE), None);
}

#[test]
fn bracketed_paste() {
    let t = &mut sized(10, 3);
    // Off: only newline conversion.
    let mut out = Vec::new();
    t.encode_paste("a\r\nb\nc\r", &mut out);
    assert_eq!(out, b"a\rb\rc\r".to_vec(), "bare \n also becomes \r");
    // On: wrapped in the brackets.
    feed(t, b"\x1b[?2004h");
    let mut out = Vec::new();
    t.encode_paste("x\ny", &mut out);
    assert_eq!(out, b"\x1b[200~x\ry\x1b[201~".to_vec());
    // CRLF collapses to one CR inside the brackets too.
    let mut out = Vec::new();
    t.encode_paste("a\r\nb", &mut out);
    assert_eq!(out, b"\x1b[200~a\rb\x1b[201~".to_vec());
    feed(t, b"\x1b[?2004l");
    let mut out = Vec::new();
    t.encode_paste("z", &mut out);
    assert_eq!(out, b"z".to_vec());
    // Empty paste: still bracketed, but nothing else.
    feed(t, b"\x1b[?2004h");
    let mut out = Vec::new();
    t.encode_paste("", &mut out);
    assert_eq!(out, b"\x1b[200~\x1b[201~".to_vec());
}

#[test]
fn focus_events() {
    let t = &mut sized(10, 3);
    assert_eq!(t.encode_focus(true), None);
    assert_eq!(t.encode_focus(false), None);
    feed(t, b"\x1b[?1004h");
    assert_eq!(t.encode_focus(true), Some(b"\x1b[I".to_vec()));
    assert_eq!(t.encode_focus(false), Some(b"\x1b[O".to_vec()));
    feed(t, b"\x1b[?1004l");
    assert_eq!(t.encode_focus(true), None);
}

#[test]
fn modes_are_readable_for_the_gui() {
    let t = &mut sized(10, 3);
    feed(
        t,
        b"\x1b[?1h\x1b=\x1b[?2004h\x1b[20h\x1b[?1004h\x1b[?1000h\x1b[?1006h",
    );
    let modes = t.modes();
    assert_eq!(modes.application_cursor_keys, true);
    assert_eq!(modes.application_keypad, true);
    assert_eq!(modes.bracketed_paste, true);
    assert_eq!(modes.linefeed_newline, true);
    assert_eq!(modes.focus_events, true);
    assert_eq!(modes.mouse, MouseMode::Normal);
    assert_eq!(modes.sgr_mouse, true);
    assert_eq!(modes.autowrap, true);
    assert_eq!(modes.origin_mode, false);
    assert_eq!(modes.insert_mode, false);
    assert_eq!(modes.reverse_video, false);
    assert_eq!(modes.cursor_visible, true);
}
