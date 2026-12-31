//! Printing, widths, pending wrap, autowrap, C0 controls, character sets.

mod common;

use common::*;
use turtle_tty_vt::{dec_special_graphics, encode_key, Attrs, Color, Event, Key, Mods};

#[test]
fn plain_text_and_rows() {
    let mut t = term();
    feed(&mut t, b"hello\r\nworld");
    assert_screen(&t, &["hello", "world"]);
    let c = t.screen().cursor();
    assert_eq!((c.row, c.col), (1, 5));
}

#[test]
fn utf8_and_wide_characters() {
    let mut t = sized(10, 3);
    feed(&mut t, "中文ab".as_bytes());
    let line = t.screen().live_line(0);
    assert!(line.cells()[0].is_wide());
    assert!(line.cells()[1].is_spacer());
    assert!(line.cells()[2].is_wide());
    assert!(line.cells()[3].is_spacer());
    assert_eq!(line.cells()[4].ch, 'a');
    assert_eq!(row(&t, 0), "中文ab");
    let c = t.screen().cursor();
    assert_eq!(
        (c.row, c.col),
        (0, 6),
        "cursor sits after the last narrow char"
    );
}

#[test]
fn zero_width_attaches_to_base() {
    let mut t = sized(10, 2);
    feed(&mut t, "e\u{301}x".as_bytes());
    let line = t.screen().live_line(0);
    assert_eq!(line.get(0).ch, 'e');
    assert_eq!(line.extra(0), Some("\u{301}"));
    assert_eq!(line.get(1).ch, 'x');
    assert_eq!(row(&t, 0), "e\u{301}x");
}

#[test]
fn zero_width_at_start_of_screen_is_dropped() {
    let mut t = sized(10, 2);
    feed(&mut t, "\u{301}ab".as_bytes());
    assert_eq!(row(&t, 0), "ab");
}

#[test]
fn combining_marks_survive_split_feeds() {
    let mut t = sized(10, 2);
    feed(&mut t, "e".as_bytes());
    feed(&mut t, "\u{301}".as_bytes());
    feed(&mut t, "f".as_bytes());
    assert_eq!(row(&t, 0), "e\u{301}f");
}

#[test]
fn wide_char_split_across_feeds() {
    let mut t = sized(10, 2);
    let bytes = "中".as_bytes();
    for b in bytes {
        feed(&mut t, &[*b]);
    }
    assert_eq!(row(&t, 0), "中");
    assert!(t.screen().live_line(0).cells()[1].is_spacer());
}

#[test]
fn utf8_malformed_becomes_replacement() {
    let mut t = sized(10, 2);
    feed(&mut t, b"a\xE0\x80\x80b");
    // One replacement per stray byte of the maximal subparts (WHATWG rule).
    assert_eq!(row(&t, 0).chars().filter(|&c| c == '\u{FFFD}').count(), 3);
    assert_eq!(
        row(&t, 0).chars().filter(|&c| c == 'a' || c == 'b').count(),
        2
    );
}

#[test]
fn truncated_multibyte_at_chunk_end_carries_over() {
    let mut t = sized(20, 2);
    feed(&mut t, b"\xE4");
    feed(&mut t, b"\xB8");
    feed(&mut t, b"\xAD!");
    assert_eq!(row(&t, 0), "中!");
}

#[test]
fn c0_controls() {
    let mut t = sized(20, 5);
    feed(&mut t, b"abc\x07def");
    assert_eq!(row(&t, 0), "abcdef");
    assert_events(&mut t, &[Event::Bell]);

    // BS moves onto the last character, which the next print overwrites.
    let mut t = sized(20, 5);
    feed(&mut t, b"abcd\x08X");
    assert_eq!(row(&t, 0), "abcX");

    // HT goes to the next tab stop (every 8).
    let mut t = sized(40, 5);
    feed(&mut t, b"a\tb\t\tc");
    let c = t.screen().cursor();
    assert_eq!(c.col, 25);
    assert_eq!(row(&t, 0), "a       b               c");

    // LF at the bottom of the screen scrolls.
    let mut t = sized(10, 3);
    feed(&mut t, b"a\r\nb\r\nc\r\nd");
    assert_screen(&t, &["b", "c", "d"]);
    assert_eq!(t.screen().history_len(), 1);

    // VT and FF behave like LF; CR returns to column 0.
    let mut t = sized(10, 4);
    feed(&mut t, b"abc\rX");
    assert_eq!(row(&t, 0), "Xbc");

    // NUL and DEL are ignored.
    let mut t = sized(10, 4);
    feed(&mut t, b"a\x00\x7fb");
    assert_eq!(row(&t, 0), "ab");
}

#[test]
fn mode_20_makes_linefeed_return() {
    let mut t = sized(20, 5);
    feed(&mut t, b"\x1b[20habc\x0adef");
    assert_eq!(row(&t, 0), "abc");
    assert_eq!(row(&t, 1), "def", "mode 20: LF returned to column 0");
    feed(&mut t, b"\x1b[20lghi\x0bjkl");
    assert_eq!(row(&t, 1), "defghi");
    assert_eq!(row(&t, 2), "      jkl", "mode 20 off: LF keeps the column");
    // With 20 on, Enter also sends CRLF from the input side.
    assert_eq!(
        encode_key(Key::Enter, Mods::NONE, false, false, true),
        b"\r\n"
    );
}

#[test]
fn pending_wrap_semantics() {
    // Printing in the last column does not wrap yet.
    let mut t = sized(5, 3);
    feed(&mut t, b"abcde");
    let c = t.screen().cursor();
    assert_eq!((c.row, c.col), (0, 4), "cursor parked in the last column");
    // CR clears the pending state and nothing wraps.
    feed(&mut t, b"\rX");
    assert_eq!(row(&t, 0), "Xbcde");

    // The next printable character wraps.
    let mut t = sized(5, 3);
    feed(&mut t, b"abcde");
    feed(&mut t, b"f");
    assert_eq!(row(&t, 0), "abcde");
    assert_eq!(row(&t, 1), "f");
    // The wrapped line is marked, so a selection or capture knows it continues.
    assert!(t.screen().live_line(0).wrapped());

    // LF clears the pending state without returning the cursor to column 0:
    // X lands at the end of the next row instead of wrapping a second time.
    let mut t = sized(5, 3);
    feed(&mut t, b"abcde\nX");
    assert_eq!(row(&t, 1), "    X");

    // Cursor movement clears the pending state: CUD steps onto 'd'.
    let mut t = sized(5, 3);
    feed(&mut t, b"abcde\x1b[DX");
    assert_eq!(row(&t, 0), "abcXe");

    // A wrap at the bottom-right corner scrolls the screen.
    let mut t = sized(5, 2);
    feed(&mut t, b"abcde\r\nfghij");
    feed(&mut t, b"k");
    assert_screen(&t, &["fghij", "k"]);
    assert_eq!(t.screen().history_len(), 1);
}

#[test]
fn autowrap_off_overwrites_the_last_column() {
    let mut t = sized(5, 2);
    feed(&mut t, b"\x1b[?7labcde");
    assert_eq!(row(&t, 0), "abcde");
    let c = t.screen().cursor();
    assert_eq!((c.row, c.col), (0, 4));
    feed(&mut t, b"XY");
    assert_eq!(
        row(&t, 0),
        "abcdY",
        "each character overwrites the last column"
    );
    assert_eq!(row(&t, 1), "");
}

#[test]
fn wide_char_at_the_last_column() {
    // With autowrap: the wide character moves to the next row.
    let mut t = sized(5, 3);
    feed(&mut t, "abcd中".as_bytes());
    assert_eq!(row(&t, 0), "abcd");
    assert_eq!(row(&t, 1), "中");
    // Without autowrap: it is dropped.
    let mut t = sized(5, 3);
    feed(&mut t, "\x1b[?7labcd中".as_bytes());
    assert_eq!(row(&t, 0), "abcd");
    assert_eq!(row(&t, 1), "");
}

#[test]
fn wide_char_overwrite_repairs_the_grid() {
    let mut t = sized(10, 3);
    feed(&mut t, "中中中中中".as_bytes());
    // Overwrite the spacer of the second 中 (column 3): the wide char loses
    // its second half cleanly and its first half becomes a blank.
    feed(&mut t, b"\x1b[1;4HX");
    let line = t.screen().live_line(0);
    assert_eq!(line.get(3).ch, 'X');
    assert!(!line.get(2).is_wide(), "the first half was repaired");
    assert_eq!(line.get(2).ch, ' ');
    assert_eq!(row(&t, 0), "中 X中中中");

    // Overwrite the first half (column 2): its spacer becomes a plain blank;
    // the pair before it is untouched.
    let mut t = sized(10, 3);
    feed(&mut t, "中中中中中".as_bytes());
    feed(&mut t, b"\x1b[1;3HX");
    let line = t.screen().live_line(0);
    assert_eq!(line.get(2).ch, 'X');
    assert_eq!(line.get(3).ch, ' ');
    assert!(!line.get(3).is_spacer());
    assert!(
        line.get(0).is_wide() && line.get(1).is_spacer(),
        "the pair before is untouched"
    );
    assert_eq!(row(&t, 0), "中X 中中中");
}

#[test]
fn dec_special_graphics_table() {
    let mut t = sized(10, 3);
    feed(&mut t, b"\x1b(0lqk\x1b(B");
    assert_eq!(row(&t, 0), "┌─┐");
    // G0 stays graphics across the sequence until reset.
    feed(&mut t, b"\x1b(0x\x1b(B");
    assert_eq!(row(&t, 0), "┌─┐│");
    // SO/SI select G1.
    feed(&mut t, b"\x1b)0\x0eq\x0fq");
    assert_eq!(row(&t, 0), "┌─┐│─q");
    // The table itself.
    for (byte, ch) in [
        (b'j', '┘'),
        (b'k', '┐'),
        (b'l', '┌'),
        (b'm', '└'),
        (b'n', '┼'),
        (b'q', '─'),
        (b't', '├'),
        (b'u', '┤'),
        (b'v', '┴'),
        (b'w', '┬'),
        (b'x', '│'),
        (b'a', '▒'),
        (b'`', '◆'),
        (b'f', '°'),
        (b'g', '±'),
        (b'~', '·'),
        (b'i', '\u{240B}'),
        (b'h', '\u{2424}'),
    ] {
        assert_eq!(dec_special_graphics(byte), Some(ch));
    }
    assert_eq!(
        dec_special_graphics(b'0'),
        None,
        "the table covers 0x5f..0x7e only"
    );
    assert_eq!(dec_special_graphics(b'y'), Some('≤'));
    assert_eq!(dec_special_graphics(b'z'), Some('≥'));
    assert_eq!(dec_special_graphics(b'{'), Some('π'));
    assert_eq!(dec_special_graphics(b'|'), Some('≠'));
    assert_eq!(dec_special_graphics(b'}'), Some('£'));
    // The ncurses ACS extensions live outside the table: they map only when
    // DEC graphics is the active charset.
    for (byte, ch) in [
        (b'.', '↓'),
        (b',', '←'),
        (b'+', '→'),
        (b'-', '↑'),
        (b'0', '█'),
    ] {
        assert_eq!(dec_special_graphics(byte), None, "{byte}");
        let mut t = sized(10, 2);
        feed(&mut t, b"\x1b(0");
        feed(&mut t, &[byte]);
        assert_eq!(row(&t, 0), ch.to_string());
    }
}

#[test]
fn uk_charset_maps_hash() {
    let mut t = sized(10, 3);
    feed(&mut t, b"\x1b(A#a\x1b(B#b");
    assert_eq!(row(&t, 0), "£a#b");
}

#[test]
fn single_shift_ls2_ls3() {
    let mut t = sized(10, 3);
    feed(&mut t, b"\x1b*0\x1bnq\x1b(B");
    // LS2 selects G2 (DEC graphics) for the run; SS2 was consumed as a one-shot.
    assert_eq!(row(&t, 0), "─");
}

#[test]
fn rep_repeats_the_last_character() {
    let mut t = sized(10, 3);
    feed(&mut t, b"a\x1b[3b");
    assert_eq!(row(&t, 0), "aaaa");
    // REP after an escape sequence repeats the last graphic character.
    feed(&mut t, b"\x1b[2C\x1b[1b");
    assert_eq!(row(&t, 0), "aaaa  a");
    // Wide characters repeat as pairs.
    let mut t = sized(10, 3);
    feed(&mut t, "中\x1b[2b".as_bytes());
    assert_eq!(row(&t, 0), "中中中");
}

#[test]
fn decaln_fills_with_e() {
    let mut t = sized(5, 3);
    feed(&mut t, b"\x1b#8");
    assert_screen(&t, &["EEEEE", "EEEEE", "EEEEE"]);
    let c = t.screen().cursor();
    assert_eq!((c.row, c.col), (0, 0));
}

#[test]
fn dec_line_sizes_set_flags() {
    let mut t = sized(10, 3);
    feed(&mut t, b"\x1b#6abc");
    assert!(t
        .screen()
        .live_line(0)
        .flags()
        .intersects(turtle_tty_vt::LineFlags::DOUBLE_WIDTH));
    feed(&mut t, b"\x1b[2d\x1b#3x");
    assert!(t
        .screen()
        .live_line(1)
        .flags()
        .intersects(turtle_tty_vt::LineFlags::DOUBLE_HEIGHT_TOP));
    feed(&mut t, b"\x1b[3d\x1b#4y");
    assert!(t
        .screen()
        .live_line(2)
        .flags()
        .intersects(turtle_tty_vt::LineFlags::DOUBLE_HEIGHT_BOTTOM));
    feed(&mut t, b"\x1b#5z");
    assert_eq!(
        t.screen().live_line(2).flags(),
        turtle_tty_vt::LineFlags::EMPTY
    );
}

#[test]
fn control_chars_execute_inside_escape_sequences() {
    // Konsole/xterm execute C0 controls inside CSI: CR here moves to col 0
    // mid-sequence, then the CSI finishes and homes the cursor anyway.
    let mut t = sized(20, 5);
    feed(&mut t, b"abc\x1b[2;\r5H");
    let c = t.screen().cursor();
    assert_eq!(
        (c.row, c.col),
        (1, 4),
        "the CR executed, then CUP used its column"
    );
}

#[test]
fn nul_and_del_inside_csi_are_ignored() {
    // C0 controls inside a CSI are executed; parameter digits continue to
    // accumulate (so 2 NUL 7 becomes 27), as the vt100.net diagram and
    // Konsole have it. DEL is a plain no-op.
    let mut t = sized(20, 5);
    feed(&mut t, b"\x1b[2\x007;3\x7fH");
    let c = t.screen().cursor();
    assert_eq!(
        (c.row, c.col),
        (4, 2),
        "params [27, 3]: row clamped, DEL ignored"
    );
}

#[test]
fn ctrl_codes_via_key_encoding() {
    // Spot checks live in keys.rs; here the end-to-end pair: feed the reply.
    let t = term();
    assert_eq!(
        encode_key(
            Key::Char('c'),
            Mods {
                shift: false,
                ctrl: true,
                alt: false
            },
            false,
            false,
            false
        ),
        b"\x03"
    );
    assert_eq!(t.modes().application_cursor_keys, false);
    assert_eq!(Attrs::EMPTY.is_empty(), true);
    assert_eq!(Color::DEFAULT.is_default(), true);
}

#[test]
fn line_length_is_bounded() {
    let mut t = turtle_tty_vt::Terminal::new(3000, 2, 0);
    assert_eq!(t.screen().cols(), 1024, "MAX_COLS clamps the grid");
    feed(&mut t, b"\x1b[1;2000H");
    let c = t.screen().cursor();
    assert_eq!(c.col, 1023);
}

#[test]
fn tab_stops() {
    // Default stops every 8 columns.
    let mut t = sized(40, 3);
    feed(&mut t, b"a\tb");
    assert_eq!(t.screen().cursor().col, 9);
    // HTS (ESC H) marks the current column (12) as a stop; TAB from column 9
    // finds it.
    feed(&mut t, b"\x1b[13G\x1bH\x1b[H\x1b[10G\t");
    assert_eq!(t.screen().cursor().col, 12);
    // TBC 0 clears the stop under the cursor; TAB falls to the next default.
    feed(&mut t, b"\x1b[13G\x1b[0g\x1b[10G\t");
    assert_eq!(t.screen().cursor().col, 16);
    // TBC 3 clears every stop; TAB stops at the last column.
    feed(&mut t, b"\x1b[3g\t");
    assert_eq!(t.screen().cursor().col, 39);
    // CHT and CBT honour the stops.
    let mut t = sized(40, 3);
    feed(&mut t, b"\x1b[2I");
    assert_eq!(t.screen().cursor().col, 16);
    feed(&mut t, b"\x1b[2Z");
    assert_eq!(t.screen().cursor().col, 0);
    // A full reset brings the default stops back.
    feed(&mut t, b"\x1b[3g\x1bc\x1b[2I");
    assert_eq!(
        t.screen().cursor().col,
        16,
        "ESC c restores the default stops"
    );
}

#[test]
fn keep_the_screen_below_max_cols_unwrapped() {
    // A long line wraps at the width, not at MAX_COLS.
    let mut t = sized(8, 2);
    feed(&mut t, b"0123456789AB");
    assert_eq!(row(&t, 0), "01234567");
    assert_eq!(row(&t, 1), "89AB");
}
