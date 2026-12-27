//! Shared helpers for the turtle-tty-vt integration tests.
#![allow(dead_code)]

use turtle_tty_vt::{Event, Terminal};

/// Feeds `bytes` to `t` and returns the terminal's replies.
pub fn feed(t: &mut Terminal, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    t.feed(bytes, &mut out);
    out
}

/// The replies to `bytes` as a lossy UTF-8 string (handy for OSC replies).
pub fn feed_str(t: &mut Terminal, bytes: &[u8]) -> String {
    String::from_utf8_lossy(&feed(t, bytes)).into_owned()
}

/// A fresh 80×24 terminal with 1000 lines of scrollback.
pub fn term() -> Terminal {
    Terminal::new(80, 24, 1000)
}

/// A fresh terminal of a given size.
pub fn sized(cols: u16, rows: u16) -> Terminal {
    Terminal::new(cols, rows, 1000)
}

/// The live text of row `r`.
pub fn row(t: &Terminal, r: u16) -> String {
    t.screen().live_line(r).text()
}

/// Asserts `t` produces exactly the expected screen rows (bottom blank rows
/// may be omitted, as `Screen::text` does).
pub fn assert_screen(t: &Terminal, expected: &[&str]) {
    let mut expected = expected.to_vec();
    while expected.last().is_some_and(|r| r.is_empty()) {
        expected.pop();
    }
    let got = t.screen().text();
    assert_eq!(got, expected.join("\n"), "screen mismatch");
}

/// Drains the events and asserts they equal `expected`.
pub fn assert_events(t: &mut Terminal, expected: &[Event]) {
    let got = t.drain_events();
    assert_eq!(got.as_slice(), expected, "events: got {got:?}");
}
