//! Robustness: malformed and random input must never panic, must leave the
//! parser in sync, and `ESC c` must recover.

#![expect(
    clippy::as_conversions,
    reason = "The generator deliberately takes part of each random word."
)]

mod common;

use common::*;
use turtle_tty_vt::Encoding;

/// A tiny deterministic PRNG (xorshift64*), so failures reproduce.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed.max(1))
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn byte(&mut self) -> u8 {
        (self.next() >> 33) as u8
    }
}

#[test]
fn one_megabyte_of_pseudo_random_bytes_never_panics() {
    let mut rng = Rng::new(0x5EED_1234);
    let mut t = sized(80, 24);
    let mut chunk = [0u8; 8192];
    let mut fed = 0usize;
    while fed < 1024 * 1024 {
        let len = chunk.len().min(1024 * 1024 - fed);
        for b in chunk.iter_mut().take(len) {
            *b = rng.byte();
        }
        feed(&mut t, &chunk[..len]);
        fed += len;
    }
    // `ESC c` brings the terminal back to a clean state.
    feed(&mut t, b"\x1bc");
    assert_eq!(t.screen().text(), "", "RIS cleared the screen");
    assert_eq!(t.screen().history_len(), 0);
    assert_eq!(t.screen().cursor().row, 0);
    assert_eq!(t.screen().cursor().col, 0);
    assert!(!t.modes().bracketed_paste);
    // And the parser still works.
    feed(&mut t, b"hello");
    assert_eq!(row(&t, 0), "hello");
}

#[test]
fn structured_fuzz_mixed_with_random() {
    let mut rng = Rng::new(99);
    // Hand-picked sequence fragments, spliced with random bytes.
    let fragments: &[&[u8]] = &[
        b"\x1b[",
        b"\x1b]",
        b"\x1b(",
        b"\x1bP",
        b"\x1b_",
        b"\x1b^",
        b"\x1b[?",
        b"\x1b[>",
        b"38;2;",
        b"4:3",
        b"?1049h",
        b"?2026l",
        b"999999999999999999;",
        b"\x07",
        b"\x1b\\",
        b"m",
        b"H",
        b"J",
        b"K",
        b"r",
        b"t",
        b"$p",
        b" q",
        "你好中文字".as_bytes(),
        b"\xe4\xb8",
        b"\xff\xfe\x80",
        b"\x1b[2J\x1b[H",
        b"\x1b[38:2::1:2:3m",
        b"\x1b]52;c;?\x1b\\",
        b"\x1b]4;1;?\x07",
    ];
    let mut t = sized(80, 24);
    for round in 0..2000 {
        let mut buf: Vec<u8> = Vec::new();
        let n = 1 + (rng.next() % 8) as usize;
        for _ in 0..n {
            let f = fragments[(rng.next() as usize) % fragments.len()];
            buf.extend_from_slice(f);
            if rng.next() & 1 == 0 {
                buf.push(rng.byte());
            }
        }
        feed(&mut t, &buf);
        if round % 500 == 499 {
            feed(&mut t, b"\x1bc");
            assert_eq!(t.screen().text(), "", "RIS recovered in round {round}");
            assert_eq!(t.screen().cursor().col, 0);
        }
    }
    feed(&mut t, b"still alive\x1bc");
    assert_eq!(t.screen().text(), "");
}

#[test]
fn byte_by_byte_feeding_matches_whole_feeding() {
    // Feeding a stream in tiny chunks must produce the same screen as feeding
    // it all at once, replies excepted (they arrive per chunk).
    let script: &[&[u8]] = &[
        b"\x1b[2J\x1b[1;1H",
        b"hello \xe4\xb8\xad\xe6\x96\x87 world",
        b"\x1b[1;33m\x1b[7m styled \x1b[0m",
        b"\x1b[2;1H\x1b(0lqqk\x1b(B",
        b"\x1b]0;the title\x07",
        b"\x1b[?1049h\x1b[1;1Halt\x1b[?1049l",
        b"\x1b[5;3H\x1b[1;4;7mX",
    ];
    let whole = &mut sized(20, 6);
    for part in script {
        feed(whole, part);
    }
    let bytewise = &mut sized(20, 6);
    for part in script {
        for b in *part {
            feed(bytewise, &[*b]);
        }
    }
    assert_eq!(
        whole.screen().text(),
        bytewise.screen().text(),
        "same screen either way"
    );
    assert_eq!(whole.title(), bytewise.title());
    assert_eq!(whole.screen().cursor().row, bytewise.screen().cursor().row);
    assert_eq!(whole.screen().cursor().col, bytewise.screen().cursor().col);
    assert_eq!(
        whole.screen().is_alternate(),
        bytewise.screen().is_alternate()
    );
}

#[test]
fn osc_interrupted_by_escape_stays_in_sync() {
    let t = &mut sized(10, 3);
    feed(t, b"\x1b]52;c;aGVSbG8"); // unterminated OSC with junk
    feed(t, b"\x1b[2J\x1b[Hok"); // ESC aborts the OSC; the CSI runs
    assert_eq!(row(t, 0), "ok");
}

#[test]
fn truncated_csi_at_chunk_end() {
    let t = &mut sized(10, 3);
    feed(t, b"\x1b[38;2");
    feed(t, b";10;20;30mA");
    let cell = t.screen().live_line(0).get(0);
    assert_eq!(cell.ch, 'A');
    assert_eq!(cell.fg, turtle_tty_vt::Color::rgb(10, 20, 30));
}

#[test]
fn legacy_encodings_survive_chunk_splits() {
    // GBK 你好 split in the middle.
    let t = &mut sized(10, 3);
    t.set_encoding(Encoding::Gbk);
    feed(t, b"\xc4");
    feed(t, b"\xe3\xba\xc3");
    assert_eq!(row(t, 0), "你好");
    // Latin-1 (decoded as Windows-1252, a superset).
    let t = &mut sized(10, 3);
    t.set_encoding(Encoding::Latin1);
    feed(t, b"caf\xe9");
    assert_eq!(row(t, 0), "café");
    // Windows-1252 euro sign.
    let t = &mut sized(10, 3);
    t.set_encoding(Encoding::Windows1252);
    feed(t, b"\x8099");
    assert_eq!(row(t, 0), "€99");
    // Names resolve.
    assert_eq!(Encoding::from_name("UTF-8"), Some(Encoding::Utf8));
    assert_eq!(Encoding::from_name("gbk"), Some(Encoding::Gbk));
    assert_eq!(
        Encoding::from_name("windows-1252"),
        Some(Encoding::Windows1252)
    );
    assert_eq!(Encoding::from_name("nope"), None);
    // Switching back to UTF-8 on a fresh terminal.
    let t = &mut sized(10, 3);
    t.set_encoding(Encoding::Utf8);
    feed(t, "中".as_bytes());
    assert_eq!(row(t, 0), "中");
}
