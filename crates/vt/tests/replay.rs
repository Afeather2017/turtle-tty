//! Realistic output replays with hand-written expected text.

mod common;

use common::*;
use turtle_tty_vt::{Attrs, Color};

/// (1) A tmux-like frame: alternate screen, a reverse-video status line with
/// 24-bit colour, box-drawing pane borders.
#[test]
fn tmux_like_frame() {
    let t = &mut sized(40, 8);
    const ESC: char = '\u{1b}';
    // Display width of the row content between the borders: wide for CJK
    // and fullwidth ranges, 1 otherwise.
    let pad = |s: &str| {
        let mut w = 0;
        for c in s.chars() {
            w += match c {
                '\u{1100}'..='\u{115F}'
                | '\u{2E80}'..='\u{A4CF}'
                | '\u{AC00}'..='\u{D7A3}'
                | '\u{F900}'..='\u{FAFF}'
                | '\u{FF00}'..='\u{FF60}' => 2,
                _ => 1,
            };
        }
        format!("{s}{}", " ".repeat(38 - w))
    };
    let dashes = "q".repeat(38); // q is DEC graphics for the horizontal rule
    let feed_row = |t: &mut turtle_tty_vt::Terminal, row: u16, content: &str| {
        feed(
            t,
            format!(
                "{esc}[{row};1H{esc}(0x{esc}(B{content}{esc}(0x{esc}(B",
                esc = ESC,
                row = row,
                content = pad(content)
            )
            .as_bytes(),
        );
    };
    feed(
        t,
        concat!("\x1b[?1049h\x1b[?1h\x1b=", "\x1b[2r", "\x1b[H").as_bytes(),
    );
    // top border
    feed(
        t,
        format!("{esc}(0l{d}k{esc}(B", esc = ESC, d = dashes).as_bytes(),
    );
    feed_row(t, 2, " vim: editing main.rs");
    feed_row(t, 3, " const N: usize = 64;");
    feed_row(t, 4, " let half = N / 2;");
    feed_row(t, 5, " 中文字符 too");
    feed(
        t,
        format!("{esc}[6;1H{esc}(0m{d}j{esc}(B", esc = ESC, d = dashes).as_bytes(),
    );
    // status line: reverse video, 24-bit colours
    feed(
        t,
        format!(
            "{esc}[7;1H{esc}[7m{esc}[38;2;0;0;0m{esc}[48;2;0;170;170m 0:main.rs{p}{esc}[27m{esc}[m",
            esc = ESC,
            p = " ".repeat(30)
        )
        .as_bytes(),
    );
    feed(
        t,
        format!(
            "{esc}[8;1H{esc}[7m{esc}[38;2;187;187;187m{esc}[48;2;68;68;68m 24x80 | utf-8 | 12:00{p}{esc}[27m{esc}[m",
            esc = ESC,
            p = " ".repeat(18)
        )
        .as_bytes(),
    );
    feed(t, b"\x1b[7;1H"); // cursor to the pane origin, like tmux leaves it
    let rule = "\u{2500}".repeat(38);
    let border = format!("\u{250c}{d}\u{2510}", d = rule);
    let bottom = format!("\u{2514}{d}\u{2518}", d = rule);
    let row2 = format!("\u{2502}{}\u{2502}", pad(" vim: editing main.rs"));
    assert_eq!(t.screen().visible_line(0).text(), border);
    assert_eq!(t.screen().visible_line(1).text(), row2);
    assert_eq!(t.screen().visible_line(5).text(), bottom);
    // The wide characters sit as [WIDE][SPACER] pairs.
    let line = t.screen().live_line(4);
    assert!(line.get(2).is_wide() && line.get(3).is_spacer());
    assert_eq!(line.get(2).ch, '\u{4e2d}');
    // Status line cells carry inverse + truecolour.
    let status = t.screen().live_line(6);
    assert!(status.get(1).attrs.contains(Attrs::INVERSE));
    assert_eq!(status.get(1).fg, Color::rgb(0, 0, 0));
    assert_eq!(status.get(1).bg, Color::rgb(0, 170, 170));
    // The alternate screen is active; DECCKM is on for the key encoder.
    assert!(t.screen().is_alternate());
    assert!(t.modes().application_cursor_keys);
    assert_eq!(
        t.screen().cursor(),
        turtle_tty_vt::Cursor {
            row: 6,
            col: 0,
            shape: turtle_tty_vt::CursorShape::Block,
            blinking: true,
            visible: true
        }
    );
    // Leaving tmux restores the primary screen.
    feed(t, b"\x1b[?1049l\x1b[?1l\x1b>");
    assert!(!t.screen().is_alternate());
    assert_eq!(t.screen().text(), "");
}

/// (2) An `ls --color=always` burst: a couple of lines of styled file names.
#[test]
fn ls_color_burst() {
    let t = &mut sized(60, 6);
    feed(
        t,
        concat!(
            "Cargo.toml  ",
            "\x1b[01;34msrc\x1b[0m  ",
            "\x1b[01;32mtarget\x1b[0m  ",
            "README.md  ",
            "\x1b[30;42mexecutable\x1b[0m  ",
            "\x1b[01;35mphoto.jpg\x1b[0m",
            "\r\n\x1b[01;36mnotes.txt\x1b[0m\r\n",
            "\r\n$ ",
        )
        .as_bytes(),
    );
    assert_screen(
        t,
        &[
            "Cargo.toml  src  target  README.md  executable  photo.jpg",
            "notes.txt",
            "",
            "$",
        ],
    );
    let line = t.screen().live_line(0);
    // src: bold + blue.
    let src = line.get(12);
    assert_eq!(src.ch, 's');
    assert!(src.attrs.contains(Attrs::BOLD));
    assert_eq!(src.fg, Color::indexed(4));
    // target: bold + green.
    let target = line.get(17);
    assert_eq!(target.fg, Color::indexed(2));
    assert!(target.attrs.contains(Attrs::BOLD));
    // Plain file names keep the default style.
    let plain = line.get(0);
    assert_eq!(plain.attrs, Attrs::EMPTY);
    assert!(plain.fg.is_default());
    // executable: black on green.
    let exe = line.get(36);
    assert_eq!(exe.fg, Color::indexed(0));
    assert_eq!(exe.bg, Color::indexed(2));
    assert!(!exe.attrs.contains(Attrs::BOLD));
    // photo.jpg: bold + magenta.
    let photo = line.get(48);
    assert_eq!(photo.fg, Color::indexed(5));
    assert!(photo.attrs.contains(Attrs::BOLD));
    // notes.txt on the second line: bold + cyan.
    let notes = t.screen().live_line(1).get(0);
    assert_eq!(notes.fg, Color::indexed(6));
    assert!(notes.attrs.contains(Attrs::BOLD));
    // After the reset the prompt is unstyled.
    let prompt = t.screen().live_line(3).get(0);
    assert_eq!(prompt.ch, '$');
    assert_eq!(prompt.attrs, Attrs::EMPTY);
}

/// (3) A Claude-Code-like spinner update: `\r`, clear the line, a braille
/// spinner frame, faint text and the ✻ glyph, all on one row.
#[test]
fn spinner_update() {
    let t = &mut sized(60, 4);
    // The spinner repaints one row many times.
    for (frame, glyph) in [('⠋', '✻'), ('⠙', '✻'), ('⠹', '✳'), ('⠸', '✳')] {
        feed(
            t,
            format!("\r\x1b[2K{glyph} Thinking… \x1b[2mframe {frame} (esc to interrupt)\x1b[0m")
                .as_bytes(),
        );
    }
    let line = t.screen().live_line(0);
    // The final frame replaced the previous ones in place.
    assert_eq!(line.get(0).ch, '✳');
    assert_eq!(line.get(2).ch, 'T');
    let text = t.screen().text();
    assert!(text.contains("frame ⠸ (esc to interrupt)"), "{text:?}");
    assert!(text.contains("Thinking…"), "{text:?}");
    // The braille character is narrow; the ellipsis is single-width too.
    assert!(!line.get(4).is_wide());
    // The faint run: "frame ⠸ (esc to interrupt)" carries FAINT until SGR 0.
    let faint_at = u16::try_from(text.find("frame").unwrap()).unwrap();
    let cell = line.get(faint_at);
    assert!(cell.attrs.contains(Attrs::FAINT), "{:?}", cell.attrs);
    // The leading glyph is styled (bright magenta in the real app; here just
    // check the previous clear did not leave residue).
    let line_len = text.chars().count();
    let mut residue = false;
    for c in u16::try_from(line_len).unwrap()..60 {
        residue |= !t.screen().live_line(0).get(c).is_blank();
    }
    assert!(!residue, "no leftovers after the shorter frames");
}

// Neovim 0.12.2 over ConPTY, reduced to the first row's output.
#[test]
fn nvim_cjk_insert_backspace() {
    let mut t = term();
    feed(&mut t, "你好啊\x1b[1;7H".as_bytes());
    // Two BS controls position the two spaces over the final wide glyph.
    feed(&mut t, b"\x08\x08  \x1b[1;5H");
    assert_eq!(row(&t, 0), "你好");
    let line = t.screen().live_line(0);
    assert!(line.get(2).is_wide() && line.get(3).is_spacer());
    assert!(line.get(4).is_blank() && line.get(5).is_blank());
}

#[test]
fn nvim_cjk_delete_middle() {
    let mut t = term();
    feed(&mut t, "你好啊\x1b[1;3H啊  ".as_bytes());
    // Normal mode hx moves the last glyph left, then returns to its first cell.
    feed(&mut t, b"\x08\x08\x08\x08");
    assert_eq!(row(&t, 0), "你啊");
    assert_eq!(t.cursor().col, 2);
}
