//! Scrollback: the bounded history, stable line ids, the scroll offset and
//! the frame's scroll delta.

mod common;

use common::*;
use turtle_tty_vt::Terminal;

#[test]
fn history_is_bounded() {
    let mut t = Terminal::new(10, 5, 10);
    for i in 0..30 {
        feed(&mut t, format!("line {i}\r\n").as_bytes());
    }
    assert_eq!(
        t.screen().history_len(),
        10,
        "the history never exceeds its cap"
    );
    // The oldest lines are gone; the newest content is on screen.
    assert_eq!(row(&t, 4), "");
    let text = t.screen().text();
    assert!(text.contains("line 29"), "{text:?}");
    assert!(!text.contains("line 5"), "old lines dropped");
    // The scrollback as a whole reads in order.
    let hist = t.screen().history_text();
    assert!(hist.starts_with("line 16"), "{hist:?}");
    assert!(hist.ends_with("line 25"));
}

#[test]
fn zero_history_keeps_nothing() {
    let mut t = Terminal::new(10, 3, 0);
    for i in 0..10 {
        feed(&mut t, format!("l{i}\r\n").as_bytes());
    }
    assert_eq!(t.screen().history_len(), 0);
}

#[test]
fn line_ids_are_stable_and_increase() {
    let mut t = Terminal::new(10, 5, 100);
    feed(&mut t, b"a\r\nb\r\nc");
    // On screen: rows keep their ids while nothing scrolls.
    let id0 = t.screen().line_id(0);
    let id1 = t.screen().line_id(1);
    let id2 = t.screen().line_id(2);
    assert!(id0 < id1 && id1 < id2, "ids increase down the screen");
    assert_eq!(t.screen().row_of_line(id1), Some(1));

    // Scroll one line: the top line moves to the history and keeps its id.
    feed(&mut t, b"\r\nd\r\ne\r\nf");
    let hist0 = t.screen().history_line(0);
    assert_eq!(
        hist0.text(),
        "a",
        "the first screen line is the first history line"
    );
    // Its id survives: fetch it through line_by_id.
    assert_eq!(
        t.screen().line_by_id(id0).map(|l| l.text()),
        Some("a".into())
    );
    // The screen rows shifted up; the old row-1 line is now row 0 with the same id.
    assert_eq!(t.screen().line_id(0), id1);

    // Ids of history lines still increase with position.
    let idh0 = t.screen().line_id(0); // visible row 0 (scroll offset 0 → screen row 0)
    assert_eq!(idh0, id1);
    // New lines got higher ids than every previous one.
    assert!(t.screen().line_id(4) > id2);
}

#[test]
fn trimming_history_drops_oldest_ids() {
    let mut t = Terminal::new(10, 3, 2);
    feed(&mut t, b"a\r\nb\r\nc\r\nd\r\ne\r\nf");
    // History holds 2 lines; the earliest ids are gone.
    assert_eq!(t.screen().history_len(), 2);
    let hist = t.screen().history_text();
    // Three lines were pushed (a, b, c); the cap kept the last two.
    assert_eq!(hist, "b\nc", "{hist:?}");
    assert_eq!(
        t.screen().line_by_id(0),
        None,
        "the very first id has been trimmed"
    );
    // Screen rows keep their own ids.
    assert_eq!(row(&t, 0), "d");
}

#[test]
fn scroll_offset_and_visible_rows() {
    let mut t = Terminal::new(10, 4, 50);
    for i in 0..10 {
        feed(&mut t, format!("L{i}\r\n").as_bytes());
    }
    assert_eq!(t.screen().history_len(), 7);
    assert_eq!(t.screen().scroll_offset(), 0);
    assert_eq!(row(&t, 0), "L7");
    // Scroll back 3 lines: row 0 shows L4.
    t.screen_mut().scroll_lines(-3);
    assert_eq!(t.screen().scroll_offset(), 3);
    assert_eq!(
        t.screen().visible_line(0).text(),
        "L4",
        "the view moved back three lines"
    );
    assert_eq!(t.screen().is_scrolled_back(), true);
    // Row addressing covers history rows too.
    assert_eq!(t.screen().visible_line(0).text(), "L4");
    // line_id still answers for the on-screen line that is now hidden below.
    let id = t.screen().line_id(1); // L5
    assert_eq!(t.screen().row_of_line(id), Some(1));
    // Scroll to the bottom and beyond (clamped).
    t.screen_mut().scroll_lines(99);
    assert_eq!(t.screen().scroll_offset(), 0);
    t.screen_mut().scroll_lines(-99);
    assert_eq!(
        t.screen().scroll_offset(),
        7,
        "clamped to the history length"
    );
    t.screen_mut().scroll_to_bottom();
    assert_eq!(t.screen().scroll_offset(), 0);
    // The screen keeps writing while scrolled back: the view stays put.
    t.screen_mut().scroll_lines(-2);
    feed(&mut t, b"X");
    assert_eq!(row(&t, 3), "X", "the parser writes to the live screen");
    assert_eq!(
        t.screen().scroll_offset(),
        2,
        "the user's view did not jump"
    );
}

#[test]
fn alt_screen_has_no_history() {
    let mut t = Terminal::new(10, 4, 50);
    for i in 0..8 {
        feed(&mut t, format!("P{i}\r\n").as_bytes());
    }
    let before = t.screen().history_len();
    feed(&mut t, b"\x1b[?1049h");
    for i in 0..8 {
        feed(&mut t, format!("A{i}\r\n").as_bytes());
    }
    assert_eq!(
        t.screen().history_len(),
        before,
        "the alternate screen does not touch the history"
    );
    // Alt-screen ids are distinct from every primary id (one counter runs).
    let mut ids = Vec::new();
    for r in 0..4 {
        ids.push(t.screen().line_id(r));
    }
    ids.sort();
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "ids increase: {ids:?}");
    feed(&mut t, b"\x1b[?1049l");
    assert_eq!(row(&t, 0), "P5", "back to the primary screen");
}

#[test]
fn frame_scroll_delta_counts_primary_scrolls() {
    let mut t = Terminal::new(10, 3, 100);
    feed(&mut t, b"1\r\n2\r\n3\r\n4\r\n5");
    let info = t.screen_mut().take_frame_info();
    assert_eq!(info.scroll_delta, 2, "two LFs hit the bottom row");
    assert_eq!(
        t.screen_mut().take_frame_info().scroll_delta,
        0,
        "reset after taking"
    );
    // SU moves the content up: the same positive direction as a scroll.
    feed(&mut t, b"\x1b[2S"); // SU 2 in the default region
    let info = t.screen_mut().take_frame_info();
    assert_eq!(info.scroll_delta, 2);
    // SD moves the content down: negative.
    feed(&mut t, b"\x1b[1T");
    let info = t.screen_mut().take_frame_info();
    assert_eq!(info.scroll_delta, -1);
    // In the alternate screen there is no delta.
    feed(&mut t, b"\x1b[?1049h");
    for i in 0..10 {
        feed(&mut t, format!("x{i}\r\n").as_bytes());
    }
    assert_eq!(t.screen_mut().take_frame_info().scroll_delta, 0);
    feed(&mut t, b"\x1b[?1049l");
    // While the user is scrolled back the delta reads 0 (a stale view).
    feed(&mut t, b"6\r\n7\r\n8\r\n9\r\nA\r\nB");
    t.screen_mut().scroll_lines(-1);
    assert_eq!(
        t.screen().frame_info().scroll_delta,
        0,
        "scrolled back: no delta"
    );
    t.screen_mut().scroll_to_bottom();
    assert_eq!(
        t.screen_mut().take_frame_info().scroll_delta,
        0,
        "the counter was already consumed"
    );
}

#[test]
fn resize_preserves_history_and_ids() {
    let mut t = Terminal::new(20, 4, 100);
    feed(&mut t, b"long line that wraps around here\r\nshort");
    let hist_before = t.screen().history_len();
    let id = t.screen().line_id(0);
    t.resize(10, 4);
    assert!(t.screen().history_len() >= hist_before);
    // The wrapped text re-measures at 10 columns. The cursor was on the
    // "short" row, so the first re-wrapped row went to the scrollback.
    let text = t.screen().text();
    assert!(text.contains("that wraps"), "{text:?}");
    assert!(text.contains("short"), "{text:?}");
    assert!(
        t.screen().history_text().starts_with("long line"),
        "{:?}",
        t.screen().history_text()
    );
    // The first line's id survives somewhere, and the visible ids are unique
    // and increasing.
    assert!(
        t.screen().line_by_id(id).is_some(),
        "the first line's id survived the resize"
    );
    let mut seen = Vec::new();
    for r in 0..4 {
        seen.push(t.screen().line_id(r));
    }
    assert!(
        seen.windows(2).all(|w| w[0] != w[1]),
        "ids are unique: {seen:?}"
    );
    assert!(seen.iter().all(|i| *i > 0), "ids are sane: {seen:?}");
}

#[test]
fn clear_scrollback_only() {
    let mut t = Terminal::new(10, 3, 50);
    feed(&mut t, b"a\r\nb\r\nc\r\nd\r\ne");
    assert_eq!(t.screen().history_len(), 2);
    feed(&mut t, b"\x1b[3J");
    assert_eq!(t.screen().history_len(), 0);
    assert_eq!(row(&t, 0), "c", "the screen itself is untouched");
    assert_eq!(t.screen().scroll_offset(), 0);
}

#[test]
fn clear_history_preserves_live_selection_and_future_scrollback() {
    use turtle_tty_vt::{Pos, Selection};

    let mut t = Terminal::new(10, 3, 50);
    feed(&mut t, b"old\r\none\r\ntwo\r\nthree");
    let screen = t.screen_mut();
    let selection = Selection::new(
        Pos::new(screen.line_id(0), 0),
        Pos::new(screen.line_id(1), 3),
    );
    screen.set_selection(Some(selection));
    screen.clear_history();
    assert_eq!(screen.selection(), Some(&selection));
    assert_eq!(screen.frame_info().scroll_delta, 0);
    assert_eq!(screen.text(), "one\ntwo\nthree");
    feed(&mut t, b"\r\nfour");
    assert_eq!(t.screen().history_text(), "one");
}
