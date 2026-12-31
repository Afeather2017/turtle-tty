//! CSI actions: cursor movement, erasing, editing, margins, and sequences
//! split across feed() calls.

mod common;

use common::*;

#[test]
fn cup_omitted_and_zero_params_mean_one() {
    let mut t = sized(20, 10);
    feed(&mut t, b"\x1b[5;7H"); // move somewhere
    assert_eq!((t.screen().cursor().row, t.screen().cursor().col), (4, 6));
    for seq in [
        "\x1b[H",
        "\x1b[;H",
        "\x1b[0;0H",
        "\x1b[1;1H",
        "\x1b[0;H",
        "\x1b[;0H",
    ] {
        feed(&mut t, seq.as_bytes());
        let c = t.screen().cursor();
        assert_eq!((c.row, c.col), (0, 0), "seq {seq}");
    }
    // HVP is the same addressing.
    feed(&mut t, b"\x1b[3;4f");
    assert_eq!((t.screen().cursor().row, t.screen().cursor().col), (2, 3));
}

#[test]
fn cursor_movement_defaults_and_clamps() {
    let mut t = sized(10, 6);
    // n omitted or 0 means 1.
    feed(&mut t, b"\x1b[3;5H");
    feed(&mut t, b"\x1b[A");
    assert_eq!((t.screen().cursor().row, t.screen().cursor().col), (1, 4));
    feed(&mut t, b"\x1b[0B\x1b[0C\x1b[0D");
    assert_eq!((t.screen().cursor().row, t.screen().cursor().col), (2, 4));
    // Clamp at the edges.
    feed(&mut t, b"\x1b[99A");
    assert_eq!(t.screen().cursor().row, 0);
    feed(&mut t, b"\x1b[99D");
    assert_eq!(t.screen().cursor().col, 0);
    feed(&mut t, b"\x1b[99B\x1b[99C");
    assert_eq!((t.screen().cursor().row, t.screen().cursor().col), (5, 9));

    // CUU stops at the top margin, CUD at the bottom margin.
    let mut t = sized(10, 10);
    feed(&mut t, b"\x1b[3;8r"); // margins rows 2..7 (0-based)
    feed(&mut t, b"\x1b[4;5H");
    feed(&mut t, b"\x1b[99A");
    assert_eq!(t.screen().cursor().row, 2, "CUU stops at the top margin");
    feed(&mut t, b"\x1b[99B");
    assert_eq!(t.screen().cursor().row, 7, "CUD stops at the bottom margin");
    // From the top of the screen (inside the region per xterm's marg rule)
    // CUD still stops at the bottom margin.
    feed(&mut t, b"\x1b[1;1H\x1b[99B");
    assert_eq!(t.screen().cursor().row, 7);
}

#[test]
fn cha_vpa_and_relative_moves() {
    let mut t = sized(20, 10);
    feed(&mut t, b"\x1b[4;6H"); // row 3, col 5
    feed(&mut t, b"\x1b[G"); // col 1
    assert_eq!(t.screen().cursor().col, 0);
    feed(&mut t, b"\x1b[8`"); // CHA
    assert_eq!(t.screen().cursor().col, 7);
    feed(&mut t, b"\x1b[7d"); // VPA
    assert_eq!(t.screen().cursor().row, 6);
    feed(&mut t, b"\x1b[2a"); // HPR: +2
    assert_eq!(t.screen().cursor().col, 9);
    feed(&mut t, b"\x1b[2e"); // VPR: +2
    assert_eq!(t.screen().cursor().row, 8);
    // CNL / CPL: down/up + column 0.
    feed(&mut t, b"\x1b[2E");
    assert_eq!((t.screen().cursor().row, t.screen().cursor().col), (9, 0));
    feed(&mut t, b"\x1b[3F");
    assert_eq!((t.screen().cursor().row, t.screen().cursor().col), (6, 0));
}

#[test]
fn el_ed_variants() {
    let mut t = sized(10, 4);
    feed(&mut t, b"\x1b[1;1Haaaa\r\nbbbb\r\ncccc\r\ndddd");
    // EL 0: cursor at 1;1 → clears from col 0 to end of row 0.
    feed(&mut t, b"\x1b[1;1H\x1b[2CX"); // cursor to col 2, overwrite
    feed(&mut t, b"\x1b[1;3H\x1b[K");
    assert_eq!(row(&t, 0), "aa");
    // EL 1: up to and including the cursor.
    let mut t = sized(10, 4);
    feed(&mut t, b"abcdefghij");
    feed(&mut t, b"\x1b[1;4H\x1b[1K");
    assert_eq!(row(&t, 0), "    efghij");
    // EL 2: whole line.
    feed(&mut t, b"\x1b[2K");
    assert_eq!(row(&t, 0), "");
    // ED 0: to end of screen.
    let mut t = sized(5, 3);
    feed(&mut t, b"aaaaa\r\nbbbbb\r\nccccc");
    feed(&mut t, b"\x1b[2;3H\x1b[J");
    assert_eq!(row(&t, 1), "bb");
    assert_eq!(row(&t, 2), "");
    // ED 1: start to cursor.
    let mut t = sized(5, 3);
    feed(&mut t, b"aaaaa\r\nbbbbb\r\nccccc");
    feed(&mut t, b"\x1b[2;3H\x1b[1J");
    assert_eq!(row(&t, 0), "");
    assert_eq!(row(&t, 1), "   bb");
    // ED 2: everything (and the scrollback for mode 3 is separate).
    let mut t = sized(5, 3);
    feed(&mut t, b"aaaaa\r\nbbbbb\r\nccccc\r\nx");
    feed(&mut t, b"\x1b[2J");
    assert_eq!(t.screen().text(), "");
    assert_eq!(t.screen().history_len(), 1, "ED 2 keeps the scrollback");
    // ED 3: clears the scrollback too.
    feed(&mut t, b"\x1b[3J");
    assert_eq!(t.screen().history_len(), 0);
}

#[test]
fn decsed_decsel_match_ed_el() {
    let mut t = sized(5, 3);
    feed(&mut t, b"aaaaa\r\nbbbbb");
    feed(&mut t, b"\x1b[2;3H\x1b[?J");
    assert_eq!(row(&t, 1), "bb");
    assert_eq!(row(&t, 2), "");
    let mut t = sized(5, 3);
    feed(&mut t, b"aaaaa");
    feed(&mut t, b"\x1b[1;4H\x1b[?K");
    assert_eq!(row(&t, 0), "aaa");
}

#[test]
fn il_dl_move_within_the_region() {
    let mut t = sized(5, 5);
    feed(&mut t, b"1\r\n2\r\n3\r\n4\r\n5");
    feed(&mut t, b"\x1b[2;1H\x1b[2L"); // insert 2 lines at row 1
    assert_screen(&t, &["1", "", "", "2", "3"]);
    feed(&mut t, b"\x1b[2;1H\x1b[99M"); // delete the rest of the region
    assert_screen(&t, &["1"]);
    // IL/DL outside the scroll region do nothing.
    let mut t = sized(5, 5);
    feed(&mut t, b"1\r\n2\r\n3\r\n4\r\n5");
    feed(&mut t, b"\x1b[2;3r");
    feed(&mut t, b"\x1b[1;1H\x1b[1L");
    assert_screen(&t, &["1", "2", "3", "4", "5"]);
    feed(&mut t, b"\x1b[1;1H\x1b[1M");
    assert_screen(&t, &["1", "2", "3", "4", "5"]);
}

#[test]
fn ich_dch_ech_edit_the_line() {
    let mut t = sized(10, 2);
    feed(&mut t, b"abcdefghij");
    feed(&mut t, b"\x1b[1;3H\x1b[2@"); // ICH 2 at col 2
    assert_eq!(row(&t, 0), "ab  cdefgh");
    feed(&mut t, b"\x1b[1;3H\x1b[3P"); // DCH 3 removes the two blanks and 'c'
    assert_eq!(row(&t, 0), "abdefgh");
    feed(&mut t, b"\x1b[1;3H\x1b[2X"); // ECH 2
    assert_eq!(row(&t, 0), "ab  fgh");
    // 0 counts as 1.
    let mut t = sized(10, 2);
    feed(&mut t, b"abc");
    feed(&mut t, b"\x1b[1;1H\x1b[0P");
    assert_eq!(row(&t, 0), "bc");
}

#[test]
fn su_sd_scroll_the_whole_region() {
    let mut t = sized(5, 4);
    feed(&mut t, b"1\r\n2\r\n3\r\n4");
    feed(&mut t, b"\x1b[2S");
    assert_screen(&t, &["3", "4", "", ""]);
    feed(&mut t, b"\x1b[1T");
    assert_screen(&t, &["", "3", "4", ""]);
    // SU honours the margins.
    let mut t = sized(5, 5);
    feed(&mut t, b"1\r\n2\r\n3\r\n4\r\n5");
    feed(&mut t, b"\x1b[2;4r");
    feed(&mut t, b"\x1b[1S");
    assert_screen(&t, &["1", "3", "4", "", "5"]);
}

#[test]
fn decstbm_sets_margins_and_homes() {
    let mut t = sized(10, 10);
    feed(&mut t, b"\x1b[5;5H");
    feed(&mut t, b"\x1b[2;5r");
    assert_eq!(t.margins(), (1, 4));
    let c = t.screen().cursor();
    assert_eq!((c.row, c.col), (0, 0), "DECSTBM homes the cursor");
    // Bad ranges are ignored, margins unchanged, cursor homed by the request.
    feed(&mut t, b"\x1b[6;2r");
    assert_eq!(t.margins(), (1, 4));
    feed(&mut t, b"\x1b[0;0r"); // full screen
    assert_eq!(t.margins(), (0, 9));
}

#[test]
fn origin_mode_addresses_within_the_region() {
    let mut t = sized(10, 10);
    feed(&mut t, b"\x1b[3;6r");
    feed(&mut t, b"\x1b[?6h");
    // CUP is relative to the top margin and clamped to the region.
    feed(&mut t, b"\x1b[1;1H");
    assert_eq!(t.screen().cursor().row, 2);
    feed(&mut t, b"\x1b[99;99H");
    assert_eq!(
        (t.screen().cursor().row, t.screen().cursor().col),
        (5, 9),
        "clamped to the region"
    );
    // Printing is unaffected in columns; VPA is region-relative.
    feed(&mut t, b"\x1b[1d");
    assert_eq!(t.screen().cursor().row, 2);
    feed(&mut t, b"\x1b[4d");
    assert_eq!(t.screen().cursor().row, 5);
    // Turning origin mode off homes the cursor and restores absolute addressing.
    feed(&mut t, b"\x1b[?6l\x1b[1;1H");
    assert_eq!(t.screen().cursor().row, 0);
}

#[test]
fn lf_at_region_bottom_scrolls_only_the_region() {
    let mut t = sized(5, 5);
    feed(&mut t, b"1\r\n2\r\n3\r\n4\r\n5");
    feed(&mut t, b"\x1b[2;4r"); // region rows 1..3
    feed(&mut t, b"\x1b[4;1H"); // bottom of region
    feed(&mut t, b"\r\nX");
    assert_screen(&t, &["1", "3", "4", "X", "5"]);
    assert_eq!(
        t.screen().history_len(),
        0,
        "region scrolls do not reach the scrollback"
    );
}

#[test]
fn saved_cursor_scosc_scorc() {
    let mut t = sized(10, 5);
    feed(&mut t, b"\x1b[3;4H\x1b[s");
    feed(&mut t, b"\x1b[1;1HXYZ");
    assert_eq!(row(&t, 0), "XYZ");
    feed(&mut t, b"\x1b[u");
    assert_eq!((t.screen().cursor().row, t.screen().cursor().col), (2, 3));
    // ESC 7 / ESC 8 are the same thing (plus the pen).
    feed(&mut t, b"\x1b[2;2H\x1b7");
    feed(&mut t, b"\x1b[1;1H\x1b[1mBOLD\x1b[m");
    feed(&mut t, b"\x1b8");
    assert_eq!((t.screen().cursor().row, t.screen().cursor().col), (1, 1));
    let cell = t.screen().live_line(4).get(4); // no output here; pen state only
    assert_eq!(cell.ch, ' ');
}

#[test]
fn decscusr_shapes() {
    let t = &mut sized(10, 5);
    for (param, shape, blink) in [
        (0, turtle_tty_vt::CursorShape::Block, true),
        (1, turtle_tty_vt::CursorShape::Block, true),
        (2, turtle_tty_vt::CursorShape::Block, false),
        (3, turtle_tty_vt::CursorShape::Underline, true),
        (4, turtle_tty_vt::CursorShape::Underline, false),
        (5, turtle_tty_vt::CursorShape::Bar, true),
        (6, turtle_tty_vt::CursorShape::Bar, false),
    ] {
        feed(t, format!("\x1b[{} q", param).as_bytes());
        let c = t.screen().cursor();
        assert_eq!((c.shape, c.blinking), (shape, blink), "param {}", param);
    }
    // Bare `CSI SP q` acts like `CSI 1 SP q`.
    feed(t, b"\x1b[ q");
    assert_eq!(t.screen().cursor().shape, turtle_tty_vt::CursorShape::Block);
}

#[test]
fn decstr_soft_reset() {
    let t = &mut sized(10, 6);
    feed(t, b"\x1b[3;5r\x1b[?6h\x1b[2m\x1b[?25l\x1b[4habc");
    feed(t, b"\x1b[!p");
    assert_eq!(t.margins(), (0, 5), "DECSTR resets the margins");
    assert_eq!(t.screen().cursor().visible, true);
    assert_eq!(t.screen().cursor().row, 0, "DECSTR homes the cursor");
    assert_eq!(row(t, 2), "abc", "DECSTR keeps the screen contents");
}

#[test]
fn unknown_csi_and_esc_are_consumed() {
    let mut t = sized(10, 5);
    feed(
        &mut t,
        b"a\x1b[?999999$}zb\x1b[=1!2wc\x1bT d\x1b[3\x1b[1;1He",
    );
    // The trailing CUP homes the cursor, so the last 'e' overwrites the 'a'.
    assert_eq!(
        row(&t, 0),
        "ezbc d",
        "unknown finals consume silently; nothing leaks"
    );
    let c = t.screen().cursor();
    assert_eq!((c.row, c.col), (0, 1), "the final H executed");
}

#[test]
fn long_param_lists_are_tolerated() {
    let mut t = sized(20, 5);
    let mut seq = String::from("\x1b[");
    for i in 0..64 {
        seq.push_str(&i.to_string());
        seq.push(';');
    }
    seq.push('H');
    feed(&mut t, seq.as_bytes());
    let c = t.screen().cursor();
    // CUP reads the first two params (0 and 1) and homes; the other 62 are
    // consumed without losing sync.
    assert_eq!(
        (c.row, c.col),
        (0, 0),
        "extra params ignored, sequence in sync"
    );
}

#[test]
fn huge_params_clamp() {
    let mut t = sized(10, 5);
    feed(&mut t, b"\x1b[99999999999999;99999999H");
    assert_eq!((t.screen().cursor().row, t.screen().cursor().col), (4, 9));
}

#[test]
fn sequences_split_across_feeds() {
    let mut t = sized(10, 5);
    for b in b"\x1b[3;5Hhi\x1b[1m!\x1b[0m" {
        feed(&mut t, &[*b]);
        assert_eq!(t.screen().text().lines().count() <= 5, true);
    }
    assert_eq!(row(&t, 2), "    hi!");
    assert_eq!(t.screen().cursor().col, 7);
    // An OSC split in the middle.
    let mut t = sized(10, 5);
    feed(&mut t, b"\x1b]2;par");
    assert_eq!(t.title(), "", "title arrives only when the string ends");
    feed(&mut t, b"tial\x07rest");
    assert_eq!(t.title(), "partial");
    assert_eq!(row(&t, 0), "rest");
    // An ESC split in the middle.
    let mut t = sized(10, 5);
    feed(&mut t, b"\x1b");
    feed(&mut t, b"(0q");
    assert_eq!(row(&t, 0), "─");
}

#[test]
fn can_sub_abort_sequences() {
    let mut t = sized(10, 5);
    feed(&mut t, b"\x1b[3;5\x18H");
    assert_ne!(t.screen().cursor().col, 4, "CAN aborted the sequence");
    feed(&mut t, b"H");
    assert_eq!(
        (t.screen().cursor().row, t.screen().cursor().col),
        (0, 2),
        "both Hs printed after CAN"
    );
}

#[test]
fn csi_interrupted_by_esc_restarts() {
    let mut t = sized(10, 5);
    feed(&mut t, b"\x1b[3\x1b[2;2H");
    let c = t.screen().cursor();
    assert_eq!((c.row, c.col), (1, 1), "the second sequence wins");
}

#[test]
fn insert_mode_pushes_text_right() {
    let mut t = sized(10, 2);
    feed(&mut t, b"abcdef");
    feed(&mut t, b"\x1b[1;2H\x1b[4hXY\x1b[4l");
    assert_eq!(row(&t, 0), "aXYbcdef");
}

#[test]
fn edit_operations_repair_wide_chars() {
    let mut t = sized(10, 2);
    feed(&mut t, "中中中中中".as_bytes());
    // DCH over the second half of the first pair leaves a space behind.
    feed(&mut t, b"\x1b[1;2H\x1b[1P");
    let line = t.screen().live_line(0);
    assert_eq!(row(&t, 0), " 中中中中");
    assert!(!line.get(0).is_wide(), "the orphaned half is blank");
    // ECH across a boundary: both orphaned halves become blanks.
    feed(&mut t, b"\x1b[1;3H\x1b[2X");
    let line = t.screen().live_line(0);
    assert_eq!(line.get(2).ch, ' ');
    assert_eq!(row(&t, 0), "     中中");
}
