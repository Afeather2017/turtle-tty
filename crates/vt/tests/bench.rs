//! Performance: measured with the standard test harness, no extra deps.
//!
//! Run with:
//!   cargo test --release -p turtle-tty-vt -- --ignored bench --nocapture

#![expect(
    clippy::as_conversions,
    reason = "Throughput measurements use floating-point byte counts."
)]

use std::time::Instant;
use turtle_tty_vt::Terminal;

#[test]
#[ignore = "bench"]
fn bench_plain_text_throughput() {
    // One 80-column row of plain ASCII + CR LF, repeated.
    let line = "The quick brown fox jumps over the lazy dog. 0123456789 ABCDEFGHIJKLMNOPQRSTUVWXYZ abcdefghij".as_bytes();
    assert!(line.len() > 80, "the bench line must wrap");
    let mut payload = Vec::with_capacity(64 * 1024 * 1024);
    while payload.len() < 48 * 1024 * 1024 {
        payload.extend_from_slice(line);
        payload.push(b'\r');
        payload.push(b'\n');
    }
    let total = payload.len() as u64;

    let mut t = Terminal::new(80, 24, 1000);
    let mut out = Vec::new();
    // One big feed: the realistic bulk path.
    let start = Instant::now();
    t.feed(&payload, &mut out);
    let single = start.elapsed();
    let mbps = total as f64 / (1024.0 * 1024.0) / single.as_secs_f64();
    println!("plain text, one 48 MiB feed: {mbps:.0} MB/s ({single:?} for {total} bytes)");
    assert!(
        mbps >= 200.0,
        "plain text throughput {mbps:.0} MB/s is below the 200 MB/s target"
    );

    // Chunked feeds (8 KiB), closer to a real socket.
    let mut t = Terminal::new(80, 24, 1000);
    let start = Instant::now();
    for chunk in payload.chunks(8 * 1024) {
        t.feed(chunk, &mut out);
    }
    let chunked = start.elapsed();
    let mbps = total as f64 / (1024.0 * 1024.0) / chunked.as_secs_f64();
    println!("plain text, 8 KiB chunks:    {mbps:.0} MB/s ({chunked:?})");
    assert!(
        mbps >= 200.0,
        "chunked throughput {mbps:.0} MB/s is below the 200 MB/s target"
    );
}

#[test]
#[ignore = "bench"]
fn bench_full_width_repaints() {
    // A Claude-Code-style full-width repaint: `\r` + `CSI 2 K` + a line of
    // full-width (CJK) text, repeated — the worst case for a weak CPU.
    let cjk: String =
        "中文测试数据完整的一行整八十列宽度中文中文中文中文中文中文中文中文中文中文中文中文中文"
            .chars()
            .take(40)
            .collect();
    assert_eq!(cjk.chars().count(), 40); // 80 cells
    let mut payload = Vec::new();
    while payload.len() < 16 * 1024 * 1024 {
        payload.extend_from_slice("\r\x1b[2K".as_bytes());
        payload.extend_from_slice(cjk.as_bytes());
    }
    let total = payload.len() as u64;

    let mut t = Terminal::new(80, 24, 1000);
    let mut out = Vec::new();
    let start = Instant::now();
    t.feed(&payload, &mut out);
    let elapsed = start.elapsed();
    let mbps = total as f64 / (1024.0 * 1024.0) / elapsed.as_secs_f64();
    println!("full-width repaints (CJK + EL): {mbps:.0} MB/s ({elapsed:?} for {total} bytes)");
    assert!(
        mbps >= 50.0,
        "full-width throughput {mbps:.0} MB/s is below the 50 MB/s target"
    );
}

#[test]
#[ignore = "bench"]
fn bench_print_ascii_path_has_no_allocations() {
    // Zero heap allocations per printed character is observable indirectly:
    // the allocator counters are not portable, so measure a scan that would
    // be allocation-bound. Feeding must not slow down as history fills, which
    // is the practical symptom of per-character allocation.
    let line = b"0123456789";
    let mut t = Terminal::new(80, 24, 2000);
    let mut out = Vec::new();
    // Fill the scrollback completely first.
    let mut warm = Vec::new();
    for _ in 0..2000 * 24 {
        warm.extend_from_slice(line);
        warm.push(b'\r');
        warm.push(b'\n');
    }
    t.feed(&warm, &mut out);
    let mut payload = Vec::new();
    for _ in 0..200_000 {
        payload.extend_from_slice(line);
    }
    let total = payload.len() as u64;
    let start = Instant::now();
    t.feed(&payload, &mut out);
    let elapsed = start.elapsed();
    let mbps = total as f64 / (1024.0 * 1024.0) / elapsed.as_secs_f64();
    println!("ASCII into a full-scrollback terminal: {mbps:.0} MB/s ({elapsed:?})");
    assert!(
        mbps >= 100.0,
        "throughput with full scrollback {mbps:.0} MB/s"
    );
}

#[test]
#[ignore = "bench"]
fn bench_sgr_mixed_text() {
    // A realistic mixed stream: SGR attribute changes every few characters.
    let mut payload = Vec::new();
    while payload.len() < 16 * 1024 * 1024 {
        payload.extend_from_slice(
            b"\x1b[1;32mok\x1b[0m \x1b[38;5;100midx\x1b[0m \x1b[38;2;10;20;30mrgb\x1b[0m ",
        );
    }
    let total = payload.len() as u64;
    let mut t = Terminal::new(80, 24, 1000);
    let mut out = Vec::new();
    let start = Instant::now();
    t.feed(&payload, &mut out);
    let elapsed = start.elapsed();
    let mbps = total as f64 / (1024.0 * 1024.0) / elapsed.as_secs_f64();
    println!("SGR-heavy text: {mbps:.0} MB/s ({elapsed:?})");
}
