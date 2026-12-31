//! `turtle-tty bench parse` — feed generated streams through the VT
//! emulator and report throughput.

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::indexing_slicing,
    reason = "The benchmark generates bounded samples and converts byte counts to throughput."
)]

use std::io::Write;
use std::time::Instant;

use turtle_tty_vt::Terminal;

use crate::args::Args;
use crate::{exit, CliError};

/// Entry point.
pub fn run(args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match args.positional.get(1).map(String::as_str) {
        Some("parse") => bench_parse(out),
        Some(other) => {
            let _ = writeln!(
                err,
                "turtle-tty: unknown bench target {other:?} (only `parse` exists)"
            );
            CliError::usage("usage: turtle-tty bench parse").report(err)
        }
        None => CliError::usage("usage: turtle-tty bench parse").report(err),
    }
}

/// A tiny deterministic xorshift, so runs are reproducible.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn word(&mut self) -> String {
        let syllables = [
            "lo", "ips", "um", "do", "lor", "sit", "am", "et", "con", "sec",
        ];
        let a = syllables[(self.next() % syllables.len() as u64) as usize];
        let b = syllables[(self.next() % syllables.len() as u64) as usize];
        let c = syllables[(self.next() % syllables.len() as u64) as usize];
        format!("{a}{b}{c}")
    }
}

/// Feeds `data` through a fresh terminal in 16 KiB chunks, returns the
/// elapsed duration.
fn feed_all(data: &[u8]) -> std::time::Duration {
    let mut terminal = Terminal::new(80, 24, 1000);
    let mut replies = Vec::new();
    let start = Instant::now();
    for chunk in data.chunks(16 * 1024) {
        terminal.feed(chunk, &mut replies);
        replies.clear();
    }
    start.elapsed()
}

fn report(out: &mut dyn Write, label: &str, bytes: usize, elapsed: std::time::Duration) {
    let seconds = elapsed.as_secs_f64().max(1e-9);
    let mb = bytes as f64 / (1024.0 * 1024.0);
    let _ = writeln!(
        out,
        "{label:<14}: {mb:7.2} MB in {seconds:5.2} s -> {:8.1} MB/s",
        mb / seconds
    );
}

fn bench_parse(out: &mut dyn Write) -> i32 {
    if cfg!(debug_assertions) {
        let _ = writeln!(out, "(debug build — build with --release for real numbers)");
    }
    let mut rng = Rng(0x5EED_2026_1234_ABCD);

    // 1. Plain text: lines of words with newlines and some SGR colour.
    let mut plain = String::new();
    while plain.len() < 8 * 1024 * 1024 {
        let mut line = String::new();
        while line.len() < 66 {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(&rng.word());
        }
        plain.push_str(&line);
        plain.push_str("\r\n");
    }
    let plain_bytes = plain.as_bytes();
    let plain_elapsed = feed_all(plain_bytes);
    report(out, "plain text", plain_bytes.len(), plain_elapsed);

    // 2. Full-width repaints: per frame, every row is positioned and
    //    rewritten with colour changes (the scroll-back-buffer worst case).
    let mut repaint = String::new();
    let frames = 6_000usize;
    for frame in 0..frames {
        repaint.push_str(&format!("\x1b[H\x1b[2Jframe {frame}\r\n"));
        for row in 1..=24u16 {
            repaint.push_str(&format!("\x1b[{row};1H"));
            repaint.push_str(&format!("\x1b[{};{}m", 30 + (row % 8), (40 + row % 6)));
            let mut line_len = 0usize;
            while line_len < 76 {
                let word = rng.word();
                repaint.push_str(&word);
                line_len += word.len() + 1;
            }
            repaint.push_str("\r\n");
        }
    }
    let repaint_bytes = repaint.as_bytes();
    let repaint_elapsed = feed_all(repaint_bytes);
    report(out, "full repaints", repaint_bytes.len(), repaint_elapsed);

    exit::OK
}
