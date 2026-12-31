//! OSC handling and every reply the terminal sends.

mod common;

use common::*;
use turtle_tty_vt::{Color, Event, Terminal};

#[test]
fn titles_and_terminators() {
    let t = &mut sized(10, 3);
    // BEL terminator.
    feed(t, b"\x1b]2;my title\x07");
    assert_eq!(t.title(), "my title");
    assert_eq!(t.icon_title(), "");
    assert_events(t, &[Event::Title("my title".into())]);
    // ST terminator.
    feed(t, b"\x1b]1;icon\x1b\\");
    assert_eq!(t.icon_title(), "icon");
    assert_events(t, &[Event::IconTitle("icon".into())]);
    // OSC 0 sets both, `text;icon` form.
    feed(t, b"\x1b]0;both;ic\x1b\\");
    assert_eq!(t.title(), "both");
    assert_eq!(t.icon_title(), "ic");
    // OSC without a semicolon at all is consumed.
    feed(t, b"\x1b]99\x07done");
    assert_eq!(row(t, 0), "done");
}

#[test]
fn osc_body_is_capped() {
    // A 200 KiB OSC body must not grow the terminal's memory without bound.
    let t = &mut sized(10, 3);
    feed(t, b"\x1b]2;");
    for _ in 0..40 {
        feed(t, &[0x61; 8192]); // 8 KiB of 'a'
    }
    feed(t, b"\x07");
    assert!(
        t.title().len() <= 64 * 1024,
        "body capped at 64 KiB, got {}",
        t.title().len()
    );
    // And the stream stays in sync afterwards.
    feed(t, b"ok");
    assert_eq!(row(t, 0), "ok");
}

#[test]
fn osc_default_colors_and_queries() {
    let t = &mut sized(10, 3);
    // With no theme seed the query reports the built-in fallback (a light
    // grey on black), so an application always gets an answer.
    let reply = feed(t, b"\x1b]11;?\x1b\\");
    assert_eq!(reply, b"\x1b]11;rgb:0000/0000/0000\x1b\\".to_vec());

    // Seed the theme; queries report the seed in xterm's 16-bit rgb form.
    let t = &mut sized(10, 3);
    t.set_default_colors(Color::rgb(0x18, 0x18, 0x18), Color::rgb(0x2E, 0x34, 0x40));
    let reply = feed(t, b"\x1b]10;?\x1b\\");
    assert_eq!(reply, b"\x1b]10;rgb:1818/1818/1818\x1b\\".to_vec());
    let reply = feed(t, b"\x1b]11;?\x1b\\");
    assert_eq!(reply, b"\x1b]11;rgb:2e2e/3434/4040\x1b\\".to_vec());

    // An application-set colour wins; a BEL query is answered with BEL.
    feed(t, b"\x1b]11;#123456\x07");
    assert_events(
        t,
        &[Event::DefaultBackground(Some(Color::rgb(0x12, 0x34, 0x56)))],
    );
    let reply = feed(t, b"\x1b]11;?\x07");
    assert_eq!(reply, b"\x1b]11;rgb:1212/3434/5656\x07".to_vec());
    // Named rgb forms parse too.
    feed(t, b"\x1b]10;rgb:2222/dede/eeee\x1b\\");
    assert_events(
        t,
        &[Event::DefaultForeground(Some(Color::rgb(0x22, 0xde, 0xee)))],
    );
    // OSC 110/111 reset to the theme.
    feed(t, b"\x1b]110\x1b\\\x1b]111\x1b\\");
    assert_events(
        t,
        &[
            Event::DefaultForeground(None),
            Event::DefaultBackground(None),
        ],
    );
}

#[test]
fn osc_palette_set_query_reset() {
    let t = &mut sized(10, 3);
    feed(t, b"\x1b]4;1;#ff0000\x1b\\");
    assert_eq!(t.palette_color(1), Color::rgb(0xff, 0, 0));
    assert_eq!(t.screen().is_alternate(), false);
    assert_events(
        t,
        &[Event::PaletteColor {
            index: 1,
            color: Color::rgb(0xff, 0, 0),
        }],
    );
    // Query reports the slot.
    let reply = feed(t, b"\x1b]4;1;?\x1b\\");
    assert_eq!(reply, b"\x1b]4;1;rgb:ffff/0000/0000\x1b\\".to_vec());
    // Indexed slots report the palette's RGB.
    let t = &mut sized(10, 3);
    let reply = feed(t, b"\x1b]4;3;?\x1b\\");
    let want = turtle_tty_vt::DEFAULT_PALETTE[3];
    let (r, g, b) = want.as_rgb().unwrap();
    let hex = format!("\x1b]4;3;rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x1b\\");
    assert_eq!(reply, hex.into_bytes());
    // Several pairs at once.
    let t = &mut sized(10, 3);
    feed(t, b"\x1b]4;5;#00ff00;6;#0000ff\x1b\\");
    assert_eq!(t.palette_color(5), Color::rgb(0, 0xff, 0));
    assert_eq!(t.palette_color(6), Color::rgb(0, 0, 0xff));
    // 104 resets to the default palette (slot or all).
    feed(t, b"\x1b]104;5\x1b\\");
    assert_eq!(t.palette_color(5), turtle_tty_vt::DEFAULT_PALETTE[5]);
}

#[test]
fn osc_clipboard_set_query() {
    let t = &mut sized(10, 3);
    // "hello" in base64.
    feed(t, b"\x1b]52;c;aGVsbG8=\x1b\\");
    assert_events(t, &[Event::SetClipboard(b"hello".to_vec())]);
    // Query.
    feed(t, b"\x1b]52;c;?\x1b\\");
    assert_events(t, &[Event::ReadClipboard]);
    // The reply helper mirrors the terminator style of the last OSC.
    let t = &mut sized(10, 3);
    feed(t, b"\x1b]52;c;?\x07"); // BEL-terminated query
    assert_events(t, &[Event::ReadClipboard]);
    let mut out = Vec::new();
    t.encode_clipboard_reply(b"hi", &mut out);
    assert_eq!(out, b"\x1b]52;c;aGk=\x07".to_vec());
    // Malformed base64 is ignored.
    feed(t, b"\x1b]52;c;aGVs!bG8=\x1b\\ok");
    assert_events(t, &[]);
    assert_eq!(row(t, 0), "ok");
    // An oversized payload is rejected.
    let big = "A".repeat(1024 * 1024 + 100);
    feed(t, format!("\x1b]52;c;{big}\x1b\\").as_bytes());
    assert_events(t, &[]);
}

#[test]
fn osc_notifications_and_cwd() {
    let t = &mut sized(10, 3);
    feed(t, b"\x1b]9;build done\x07");
    assert_events(
        t,
        &[Event::Notify {
            title: String::new(),
            body: "build done".into(),
        }],
    );
    // ConEmu progress is consumed silently.
    feed(t, b"\x1b]9;4;1;50\x07");
    assert_events(t, &[]);
    // OSC 777 notify.
    feed(t, b"\x1b]777;notify;Title;Body text\x07");
    assert_events(
        t,
        &[Event::Notify {
            title: "Title".into(),
            body: "Body text".into(),
        }],
    );
    // OSC 777 other subcommands are consumed.
    feed(t, b"\x1b]777;precmd;;\x07");
    assert_events(t, &[]);
    // OSC 7 cwd.
    feed(t, b"\x1b]7;file:///home/user\x1b\\");
    assert_events(t, &[Event::CurrentDir("file:///home/user".into())]);
}

#[test]
fn osc_shell_marks() {
    use turtle_tty_vt::{mark, LineFlags};
    let t = &mut sized(10, 3);
    feed(t, b"\x1b]133;A;k=c\x07prompt> ");
    assert_eq!(t.screen().live_line(0).mark(), mark::PROMPT);
    feed(t, b"\r\n\x1b]133;B\x07ls -l");
    assert_eq!(t.screen().live_line(1).mark(), mark::INPUT);
    feed(t, b"\r\n\x1b]133;C\x07");
    assert_eq!(t.screen().live_line(2).mark(), mark::OUTPUT);
    // Marks survive nowhere else; flags/mark are per line.
    assert_eq!(t.screen().live_line(0).flags(), LineFlags::EMPTY);
}

#[test]
fn osc_hyperlinks_and_consumed_codes() {
    let t = &mut sized(20, 3);
    // OSC 8 hyperlink is consumed; the link text prints.
    feed(t, b"\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\!");
    assert_eq!(row(t, 0), "link!");
    // 12 cursor colour, 1337, 633 are consumed.
    feed(
        t,
        b"\x1b]12;#ff0000\x07\x1b]1337;File=name\x07\x1b]633;P\x07zz",
    );
    assert_eq!(row(t, 0), "link!zz");
    // Unknown OSC codes are consumed.
    feed(t, b"\x1b]5000;anything\x07yy");
    assert_eq!(row(t, 0), "link!zzyy");
}

#[test]
fn da1_da2_da3_replies() {
    let t = &mut sized(10, 3);
    assert_eq!(feed(t, b"\x1b[c"), b"\x1b[?62;22c".to_vec());
    assert_eq!(feed(t, b"\x1b[0c"), b"\x1b[?62;22c".to_vec());
    assert_eq!(feed(t, b"\x1b[>c"), b"\x1b[>0;100;0c".to_vec());
    assert_eq!(feed(t, b"\x1b[>0c"), b"\x1b[>0;100;0c".to_vec());
    assert_eq!(feed(t, b"\x1b[=0c"), b"\x1bP!|00000000\x1b\\".to_vec());
    assert_eq!(feed(t, b"\x1b[=c"), b"\x1bP!|00000000\x1b\\".to_vec());
    // DECID via ESC Z answers like DA1.
    assert_eq!(feed(t, b"\x1bZ"), b"\x1b[?62;22c".to_vec());
    // A split sequence produces one reply, from the feed that saw the final
    // byte.
    let t = &mut sized(10, 3);
    feed(t, b"\x1b");
    let out = feed(t, b"[c");
    assert_eq!(out, b"\x1b[?62;22c".to_vec());
}

#[test]
fn dsr_and_cursor_reports() {
    let t = &mut sized(10, 5);
    feed(t, b"\x1b[3;4H");
    assert_eq!(feed(t, b"\x1b[5n"), b"\x1b[0n".to_vec());
    assert_eq!(feed(t, b"\x1b[6n"), b"\x1b[3;4R".to_vec());
    // 1-based, and origin mode reports relative rows.
    let t = &mut sized(10, 10);
    feed(t, b"\x1b[3;6r\x1b[?6h\x1b[1;1H");
    assert_eq!(feed(t, b"\x1b[6n"), b"\x1b[1;1R".to_vec());
    // DECDSR.
    let t = &mut sized(10, 5);
    feed(t, b"\x1b[2;2H");
    assert_eq!(feed(t, b"\x1b[?6n"), b"\x1b[?2;2R".to_vec());
    assert_eq!(
        feed(t, b"\x1b[?15n"),
        b"\x1b[?13n".to_vec(),
        "printer: none"
    );
    // Unknown DSR requests get no reply.
    assert_eq!(feed(t, b"\x1b[25n"), b"".to_vec());
}

#[test]
fn decrqm_reports_mode_state() {
    let t = &mut sized(10, 5);
    // DECAWM is on by default.
    assert_eq!(feed(t, b"\x1b[?7$p"), b"\x1b[?7;1$y");
    // Reset it, ask again.
    feed(t, b"\x1b[?7l");
    assert_eq!(feed(t, b"\x1b[?7$p"), b"\x1b[?7;2$y");
    // Unknown DEC mode.
    assert_eq!(feed(t, b"\x1b[?42$p"), b"\x1b[?42;0$y");
    // ANSI modes: no `?` in the reply.
    feed(t, b"\x1b[4h");
    assert_eq!(feed(t, b"\x1b[4$p"), b"\x1b[4;1$y");
    assert_eq!(feed(t, b"\x1b[9$p"), b"\x1b[9;0$y", "unknown ANSI mode");
}

#[test]
fn decrqm_startup_queries_return_two_complete_csi_reports() {
    // Codex probes bracketed paste and Win32 input together. A DCS or
    // stray terminator here can become editable text in the input box.
    let t = &mut sized(80, 24);
    let probe = b"\x1b[?2004h\x1b[?1004l\x1b[?2004$p\x1b[?9001$p";
    let mut replies = Vec::new();
    for byte in probe {
        t.feed(&[*byte], &mut replies);
    }
    assert_eq!(replies, b"\x1b[?2004;1$y\x1b[?9001;0$y");
    assert_eq!(t.screen().text(), "");
}

#[test]
fn xtversion_reply() {
    let t = &mut sized(10, 3);
    assert_eq!(feed(t, b"\x1b[>q"), b"\x1bP>|turtle-tty 0.1\x1b\\".to_vec());
    assert_eq!(
        feed(t, b"\x1b[>0q"),
        b"\x1bP>|turtle-tty 0.1\x1b\\".to_vec()
    );
}

#[test]
fn window_ops() {
    let t = &mut sized(80, 24);
    // CSI 18 t: report the size.
    assert_eq!(feed(t, b"\x1b[18t"), b"\x1b[8;24;80t".to_vec());
    // CSI 19 t: report the screen size in characters.
    assert_eq!(feed(t, b"\x1b[19t"), b"\x1b[9;24;80t".to_vec());
    // CSI 14/16 t: pixel sizes, driven by the cell size.
    let t = &mut sized(80, 24);
    t.set_cell_pixel_size(8, 16);
    assert_eq!(feed(t, b"\x1b[14t"), b"\x1b[4;384;640t".to_vec());
    assert_eq!(feed(t, b"\x1b[16t"), b"\x1b[6;16;8t".to_vec());
    // CSI 8 ; rows ; cols t asks for a resize.
    let t = &mut sized(80, 24);
    feed(t, b"\x1b[8;30;100t");
    assert_events(
        t,
        &[Event::RequestWindowResize {
            cols: 100,
            rows: 30,
        }],
    );
    // 0 means "keep the current size".
    feed(t, b"\x1b[8;0;0t");
    assert_events(t, &[Event::RequestWindowResize { cols: 80, rows: 24 }]);
    // CSI 11 t: the window is iconified-visible.
    assert_eq!(feed(t, b"\x1b[11t"), b"\x1b[1t".to_vec());
    // Title push/pop.
    let t = &mut sized(80, 24);
    feed(t, b"\x1b]2;outer\x07\x1b[22t\x1b]2;inner\x07");
    assert_eq!(t.title(), "inner");
    feed(t, b"\x1b[23t");
    assert_eq!(t.title(), "outer");
    use turtle_tty_vt::Event::Title;
    assert_events(
        t,
        &[
            Title("outer".into()),
            Title("inner".into()),
            Title("outer".into()),
            Event::IconTitle("".into()),
        ],
    );
}

#[test]
fn replies_split_across_feeds_are_ordered() {
    let t = &mut sized(10, 5);
    let mut out = Vec::new();
    t.feed(b"\x1b[c", &mut out);
    t.feed(b"\x1b[6n", &mut out);
    t.feed(b"\x1b[>q", &mut out);
    assert_eq!(
        out,
        b"\x1b[?62;22c\x1b[1;1R\x1bP>|turtle-tty 0.1\x1b\\".to_vec()
    );
}

#[test]
fn window_ops_unknown_are_silent() {
    let t = &mut sized(10, 3);
    assert_eq!(feed(t, b"\x1b[999;t"), b"".to_vec());
    assert_eq!(feed(t, b"\x1b[5t"), b"".to_vec());
    feed(t, b"ok");
    assert_eq!(row(t, 0), "ok");
}

#[test]
fn terminal_starts_clean() {
    let t = &mut Terminal::new(80, 24, 100);
    assert_eq!(t.title(), "");
    assert_eq!(t.icon_title(), "");
    assert_eq!(t.screen().text(), "");
    assert_eq!(t.screen().history_len(), 0);
    assert_eq!(t.drain_events().len(), 0);
    let mut out = Vec::new();
    t.tick(0, &mut out);
    assert!(out.is_empty());
}
