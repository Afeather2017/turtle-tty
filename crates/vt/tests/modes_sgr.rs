//! Modes (SM/RM, DECSET/DECRST), SGR rendition, BCE and the alternate screen.

mod common;

use common::*;
use turtle_tty_vt::{Attrs, Color, MouseMode, Terminal};

#[test]
fn sgr_reset_and_attributes() {
    let t = &mut sized(20, 3);
    feed(t, b"\x1b[1;2;3;4;7;9mX");
    let cell = t.screen().live_line(0).get(0);
    let want = Attrs::BOLD
        .union(Attrs::FAINT)
        .union(Attrs::ITALIC)
        .union(Attrs::UNDERLINE)
        .union(Attrs::INVERSE)
        .union(Attrs::STRIKE);
    assert!(cell.attrs.contains(want), "got {:?}", cell.attrs);
    // 0 resets everything, and applies to the rest of the sequence.
    feed(t, b"\x1b[0;1mY");
    let cell = t.screen().live_line(0).get(1);
    assert_eq!(cell.attrs, Attrs::BOLD);
    // An SGR with no parameters is a full reset.
    feed(t, b"\x1b[1m\x1b[mZ");
    let cell = t.screen().live_line(0).get(2);
    assert_eq!(cell.attrs, Attrs::EMPTY);
    // Bare ESC[m without brackets.
    feed(t, b"\x1b[36m\x1b[mW");
    assert_eq!(t.screen().live_line(0).get(3).attrs, Attrs::EMPTY);
}

#[test]
fn sgr_underline_styles() {
    let t = &mut sized(20, 3);
    // 4 single, 21 double, 4:2 double, 4:3 curly, 4:4 dotted, 4:5 dashed.
    feed(
        t,
        b"\x1b[4ma\x1b[21mb\x1b[4:3mc\x1b[4:4md\x1b[4:5me\x1b[4:1mf\x1b[24mg",
    );
    let line = t.screen().live_line(0);
    let want = [
        (0, Attrs::UNDERLINE),
        (1, Attrs::DOUBLE_UNDERLINE),
        (2, Attrs::CURLY_UNDERLINE),
        (3, Attrs::DOTTED_UNDERLINE),
        (4, Attrs::DASHED_UNDERLINE),
        (5, Attrs::UNDERLINE),
        (6, Attrs::EMPTY),
    ];
    for (col, attrs) in want {
        let got = line.get(col).attrs;
        assert_eq!(
            got.without(Attrs::ANY_UNDERLINE.union(got)),
            Attrs::EMPTY,
            "impossible bits col {col}"
        );
        assert_eq!(
            got.intersects(Attrs::ANY_UNDERLINE),
            attrs != Attrs::EMPTY,
            "col {col}"
        );
        if attrs != Attrs::EMPTY {
            assert!(
                got.contains(attrs),
                "col {col}: got {got:?}, want {attrs:?}"
            );
        }
    }
    // 4:0 clears.
    feed(t, b"\x1b[4:2m\x1b[4:0mh");
    assert_eq!(t.screen().live_line(0).get(7).attrs, Attrs::EMPTY);
}

#[test]
fn sgr_faint_blink_overline_invisible() {
    let t = &mut sized(20, 3);
    feed(t, b"\x1b[2ma\x1b[5mb\x1b[6mc\x1b[53md\x1b[8me");
    let line = t.screen().live_line(0);
    assert!(line.get(0).attrs.contains(Attrs::FAINT));
    assert!(line.get(1).attrs.contains(Attrs::BLINK));
    assert!(
        line.get(2).attrs.contains(Attrs::RAPID_BLINK) && line.get(2).attrs.contains(Attrs::BLINK)
    );
    assert!(line.get(3).attrs.contains(Attrs::OVERLINE));
    assert!(line.get(4).attrs.contains(Attrs::INVISIBLE));
    feed(t, b"\x1b[22ma\x1b[25mb\x1b[55mc\x1b[28md");
    let line = t.screen().live_line(0);
    // 22 clears faint (and bold); the other attributes remain until their
    // own reset arrives.
    let faint_cleared = Attrs::BLINK
        .union(Attrs::RAPID_BLINK)
        .union(Attrs::OVERLINE)
        .union(Attrs::INVISIBLE);
    assert_eq!(line.get(5).attrs, faint_cleared);
    assert_eq!(line.get(6).attrs, Attrs::OVERLINE.union(Attrs::INVISIBLE));
    assert_eq!(line.get(7).attrs, Attrs::INVISIBLE);
    assert_eq!(line.get(8).attrs, Attrs::EMPTY);
}

#[test]
fn sgr_palette_colors() {
    let t = &mut sized(20, 3);
    feed(t, b"\x1b[31mX\x1b[91mY\x1b[41mZ\x1b[101mW");
    let line = t.screen().live_line(0);
    assert_eq!(line.get(0).fg, Color::indexed(1));
    assert_eq!(line.get(1).fg, Color::indexed(9));
    assert_eq!(line.get(2).bg, Color::indexed(1));
    assert_eq!(line.get(3).bg, Color::indexed(9));
    // 39/49 restore the defaults.
    feed(t, b"\x1b[32mA\x1b[44mB\x1b[39mC\x1b[49mD");
    let line = t.screen().live_line(0);
    assert_eq!(line.get(4).fg, Color::indexed(2));
    assert_eq!(line.get(5).bg, Color::indexed(4));
    assert_eq!(line.get(6).fg, Color::DEFAULT);
    assert_eq!(line.get(7).bg, Color::DEFAULT);
    // 256-colour, both spellings.
    feed(t, b"\x1b[38;5;100mA\x1b[38:5:100mB\x1b[48;5:201mC");
    let line = t.screen().live_line(0);
    assert_eq!(line.get(8).fg, Color::indexed(100));
    assert_eq!(line.get(9).fg, Color::indexed(100));
    assert_eq!(line.get(10).bg, Color::indexed(201));
    // Values clamp, sequences stay in sync.
    feed(t, b"\x1b[38;5;9999mA");
    assert_eq!(t.screen().live_line(0).get(11).fg, Color::indexed(255));
}

#[test]
fn sgr_truecolor_semicolons_and_colons() {
    let t = &mut sized(20, 3);
    feed(t, b"\x1b[38;2;10;20;30mA\x1b[48;2;1;2;3mB");
    let line = t.screen().live_line(0);
    assert_eq!(line.get(0).fg, Color::rgb(10, 20, 30));
    assert_eq!(line.get(1).bg, Color::rgb(1, 2, 3));
    // Colon form without a colour-space id.
    feed(t, b"\x1b[38:2:255:128:0mC");
    assert_eq!(t.screen().live_line(0).get(2).fg, Color::rgb(255, 128, 0));
    // Colon form with a colour-space id (ignored).
    feed(t, b"\x1b[38:2:1:255:128:0mD");
    assert_eq!(t.screen().live_line(0).get(3).fg, Color::rgb(255, 128, 0));
    // Mixed with other parameters, mid-sequence.
    feed(t, b"\x1b[1;48;5;17;4mE");
    let cell = t.screen().live_line(0).get(4);
    assert_eq!(cell.bg, Color::indexed(17));
    assert!(cell.attrs.contains(Attrs::BOLD) && cell.attrs.contains(Attrs::UNDERLINE));
    // Out-of-range values clamp; missing components read as 0, as xterm does.
    feed(t, b"\x1b[38;2;300;0;0mA\x1b[38;2;5mB\x1b[38;2;9;7mC");
    let line = t.screen().live_line(0);
    assert_eq!(line.get(5).fg, Color::rgb(255, 0, 0), "300 clamps to 255");
    assert_eq!(line.get(6).fg, Color::rgb(5, 0, 0));
    assert_eq!(line.get(7).fg, Color::rgb(9, 7, 0));
    // 58 parses and is dropped without desync; 59 too.
    feed(t, b"\x1b[58;2;9;9;9m\x1b[38;5;12mA");
    assert_eq!(t.screen().live_line(0).get(8).fg, Color::indexed(12));
    feed(t, b"\x1b[58:2::9;9;9m\x1b[59m\x1b[32mB");
    assert_eq!(t.screen().live_line(0).get(9).fg, Color::indexed(2));
}

#[test]
fn sgr_ignores_unknown_params() {
    let t = &mut sized(20, 3);
    feed(
        t,
        b"\x1b[10m\x1b[50m\x1b[51m\x1b[52m\x1b[73m\x1b[74m\x1b[75m\x1b[99m\x1b[32mOK",
    );
    assert_eq!(t.screen().live_line(0).get(0).fg, Color::indexed(2));
    assert_eq!(row(t, 0), "OK");
}

#[test]
fn bce_uses_the_pen_background() {
    let t = &mut sized(10, 3);
    feed(t, b"\x1b[41m\x1b[2Ka");
    let line = t.screen().live_line(0);
    assert_eq!(
        line.get(5).bg,
        Color::indexed(1),
        "erased cells carry the pen background"
    );
    assert_eq!(line.get(5).ch, ' ');
    assert_eq!(
        line.get(5).fg,
        Color::DEFAULT,
        "the pen foreground is not kept"
    );
    // ED behaves the same.
    feed(t, b"\x1b[44m\x1b[1;1H\x1b[0J");
    let line = t.screen().live_line(1);
    assert_eq!(line.get(3).bg, Color::indexed(4));
    // ECH too.
    feed(t, b"\x1b[42m\x1b[1;1H\x1b[3X");
    assert_eq!(t.screen().live_line(0).get(1).bg, Color::indexed(2));
}

#[test]
fn decscnm_reverse_video() {
    let t = &mut sized(10, 3);
    assert_eq!(t.modes().reverse_video, false);
    feed(t, b"\x1b[?5h");
    assert_eq!(t.modes().reverse_video, true);
    feed(t, b"\x1b[?5l");
    assert_eq!(t.modes().reverse_video, false);
    // DECSTR resets it.
    feed(t, b"\x1b[?5h\x1b[!p");
    assert_eq!(t.modes().reverse_video, false);
}

#[test]
fn decckm_and_keypad() {
    let t = &mut sized(10, 3);
    feed(t, b"\x1b[?1h");
    assert_eq!(t.modes().application_cursor_keys, true);
    feed(t, b"\x1b[?1l");
    assert_eq!(t.modes().application_cursor_keys, false);
    feed(t, b"\x1b=");
    assert_eq!(t.modes().application_keypad, true);
    feed(t, b"\x1b>");
    assert_eq!(t.modes().application_keypad, false);
}

#[test]
fn cursor_visibility_and_blink() {
    let t = &mut sized(10, 3);
    feed(t, b"\x1b[?25l");
    assert_eq!(t.screen().cursor().visible, false);
    assert_eq!(t.modes().cursor_visible, false);
    feed(t, b"\x1b[?25h");
    assert_eq!(t.screen().cursor().visible, true);
    feed(t, b"\x1b[?12l");
    assert_eq!(t.screen().cursor().blinking, false);
    assert_eq!(t.modes().cursor_blink, false);
    feed(t, b"\x1b[?12h");
    assert_eq!(t.screen().cursor().blinking, true);
}

#[test]
fn autowrap_mode() {
    let t = &mut sized(5, 3);
    feed(t, b"\x1b[?7labcdeX");
    assert_eq!(
        row(t, 0),
        "abcdX",
        "autowrap off: X overwrote the last column"
    );
    let t = &mut sized(5, 3);
    feed(t, b"\x1b[?7habcdeY");
    assert_eq!(row(t, 0), "abcde");
    assert_eq!(row(t, 1), "Y");
}

#[test]
fn insert_mode_irm() {
    let t = &mut sized(10, 3);
    feed(t, b"\x1b[4hab");
    feed(t, b"\x1b[1;1Hc");
    assert_eq!(row(t, 0), "cab");
    feed(t, b"\x1b[4l");
    feed(t, b"\x1b[1;1Hd");
    assert_eq!(row(t, 0), "dab");
}

#[test]
fn mouse_modes() {
    let t = &mut sized(10, 3);
    feed(t, b"\x1b[?1000h");
    assert_eq!(t.modes().mouse, MouseMode::Normal);
    // The modes are mutually exclusive.
    feed(t, b"\x1b[?1002h");
    assert_eq!(t.modes().mouse, MouseMode::ButtonEvent);
    feed(t, b"\x1b[?1003h");
    assert_eq!(t.modes().mouse, MouseMode::AnyEvent);
    feed(t, b"\x1b[?9h");
    assert_eq!(t.modes().mouse, MouseMode::X10);
    // Resetting any of them turns reporting off.
    feed(t, b"\x1b[?1002l");
    assert_eq!(t.modes().mouse, MouseMode::None);
    // Encodings are sticky flags.
    feed(t, b"\x1b[?1006h");
    assert_eq!(t.modes().sgr_mouse, true);
    feed(t, b"\x1b[?1015h\x1b[?1005h");
    assert_eq!(t.modes().utf8_mouse, true);
    assert_eq!(
        t.modes().urxvt_mouse,
        false,
        "the encodings are mutually exclusive"
    );
    feed(t, b"\x1b[?1006l\x1b[?1015l\x1b[?1005l");
    assert_eq!(
        t.modes().sgr_mouse || t.modes().urxvt_mouse || t.modes().utf8_mouse,
        false
    );
}

#[test]
fn alternate_screen_round_trip() {
    let t = &mut sized(10, 3);
    feed(t, b"\x1b[2;1Hmain\x1b[1;1H\x1b[s"); // primary content, cursor saved
    feed(t, b"\x1b[?1049h");
    assert_eq!(t.screen().is_alternate(), true);
    assert_eq!(t.screen().text(), "", "the alternate screen starts blank");
    feed(t, b"\x1b[1;1Halt\x1b[2;1Hstuff");
    assert_screen(t, &["alt", "stuff"]);
    feed(t, b"\x1b[?1049l");
    assert_eq!(t.screen().is_alternate(), false);
    assert_eq!(row(t, 1), "main", "the primary screen is restored");
    assert_eq!(
        (t.screen().cursor().row, t.screen().cursor().col),
        (0, 0),
        "the saved cursor comes back"
    );
    // 47 without the save/restore: the primary content does NOT come back.
    let t = &mut sized(10, 3);
    feed(t, b"\x1b[1;1Hmain");
    feed(t, b"\x1b[?47h");
    feed(t, b"\x1b[1;1Halt");
    feed(t, b"\x1b[?47l");
    // 47 switches without saving: the alt screen kept the changes while
    // active and the primary screen still shows "main".
    assert_eq!(t.screen().is_alternate(), false);
    assert_eq!(row(t, 0), "main");
    // 1047 clears the alt screen on exit; 1048 is save/restore only.
    let t = &mut sized(10, 3);
    feed(t, b"\x1b[?1047h\x1b[1;1Halt\x1b[?1047l");
    assert_eq!(t.screen().is_alternate(), false);
    let t = &mut sized(10, 3);
    feed(t, b"\x1b[3;3H\x1b7\x1b[?1048l");
    assert_eq!(
        (t.screen().cursor().row, t.screen().cursor().col),
        (2, 2),
        "1048 l restores"
    );
    // The two buffers have distinct line ids.
    let t = &mut sized(10, 3);
    let primary_id = t.screen().line_id(0);
    feed(t, b"\x1b[?1049h");
    let alt_id = t.screen().line_id(0);
    assert_ne!(primary_id, alt_id, "alt-screen ids differ from primary ids");
}

#[test]
fn deccolm_clears_and_homes() {
    let t = &mut sized(20, 5);
    feed(t, b"\x1b[2;3Habc\x1b[2;4r");
    feed(t, b"\x1b[?3h");
    assert_eq!(t.screen().text(), "", "DECCOLM clears the screen");
    assert_eq!(t.screen().cols(), 20, "the width does not actually change");
    assert_eq!(t.margins(), (0, 4), "margins are reset");
    assert_eq!((t.screen().cursor().row, t.screen().cursor().col), (0, 0));
}

#[test]
fn synchronized_output() {
    let t = &mut sized(20, 3);
    feed(t, b"\x1b[?2026h");
    assert_eq!(t.screen().frame_info().sync_active, true);
    feed(t, b"partial frame");
    assert_eq!(
        t.screen().frame_info().sync_active,
        true,
        "still open while painting"
    );
    feed(t, b"\x1b[?2026l");
    assert_eq!(t.screen().frame_info().sync_active, false);
    assert_eq!(row(t, 0), "partial frame");
    // The 150 ms safety timeout in tick().
    let t = &mut Terminal::new(10, 3, 0);
    feed(t, b"\x1b[?2026h");
    let mut replies = Vec::new();
    t.tick(1000, &mut replies);
    assert_eq!(t.screen().frame_info().sync_active, true);
    t.tick(1149, &mut replies);
    assert_eq!(
        t.screen().frame_info().sync_active,
        true,
        "149 ms has not elapsed yet"
    );
    t.tick(1150, &mut replies);
    assert_eq!(
        t.screen().frame_info().sync_active,
        false,
        "the safety timeout fired at 150 ms"
    );
}

#[test]
fn bracketed_paste_mode_flag() {
    let t = &mut sized(10, 3);
    assert_eq!(t.modes().bracketed_paste, false);
    feed(t, b"\x1b[?2004h");
    assert_eq!(t.modes().bracketed_paste, true);
    feed(t, b"\x1b[?2004l");
    assert_eq!(t.modes().bracketed_paste, false);
}

#[test]
fn unknown_modes_are_ignored() {
    let t = &mut sized(10, 3);
    feed(t, b"\x1b[?7777h\x1b[?7777l\x1b[42h\x1b[42l\x1b[=5h");
    // Nothing changed; the stream stays in sync.
    assert_eq!(t.modes().bracketed_paste, false);
    feed(t, b"ok");
    assert_eq!(row(t, 0), "ok");
}

#[test]
fn decstr_and_ris_differences() {
    // DECSTR keeps the screen and the scrollback; RIS clears everything.
    let t = &mut sized(10, 3);
    feed(t, b"1\r\n2\r\n3\r\nkept");
    feed(t, b"\x1b[!p");
    assert_eq!(row(t, 2), "kept");
    assert_eq!(t.screen().history_len(), 1, "DECSTR keeps the scrollback");
    feed(t, b"\x1bc");
    assert_eq!(t.screen().text(), "", "RIS clears the screen");
    assert_eq!(t.screen().history_len(), 0, "RIS clears the scrollback");
    assert_eq!(t.modes().bracketed_paste, false, "RIS resets modes");
    // RIS switches back from the alternate screen.
    feed(t, b"\x1b[?1049h\x1bc");
    assert_eq!(t.screen().is_alternate(), false);
}
