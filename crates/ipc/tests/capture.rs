//! `capture_screen` against the real emulator: trimming, scrollback,
//! last_command (OSC 133 marks + fallback), JSON cells.

use turtle_tty_ipc::{capture_screen, color_hex, CaptureFormat, CaptureOptions};
use turtle_tty_vt::{Attrs, Color, Terminal};

fn feed(terminal: &mut Terminal, text: &str) {
    let mut out = Vec::new();
    terminal.feed(text.as_bytes(), &mut out);
}

#[expect(
    clippy::expect_used,
    reason = "This test helper requires text capture."
)]
fn text_of(screen: &turtle_tty_vt::Screen, opts: &CaptureOptions) -> String {
    capture_screen(screen, opts).text.expect("text")
}

#[test]
fn trims_trailing_blanks_and_blank_rows() {
    let mut screen = turtle_tty_vt::Screen::new(20, 5);
    screen.put_line(0, "alpha", Color::DEFAULT, Color::DEFAULT, Attrs::EMPTY);
    screen.put_line(2, "beta", Color::DEFAULT, Color::DEFAULT, Attrs::EMPTY);
    let opts = CaptureOptions::default();
    assert_eq!(text_of(&screen, &opts), "alpha\n\nbeta");

    let opts = CaptureOptions {
        trailing_blank_rows: true,
        ..CaptureOptions::default()
    };
    let text = text_of(&screen, &opts);
    assert_eq!(
        text, "alpha\n\nbeta\n\n",
        "trailing blank rows kept: {text:?}"
    );
}

#[test]
fn scrollback_includes_history_lines_clamped() {
    // A real emulator: feed more lines than the screen height.
    let mut terminal = Terminal::new(20, 5, 100);
    let lines: Vec<String> = (0..12).map(|i| format!("line-{i:02}")).collect();
    feed(&mut terminal, &lines.join("\r\n"));
    let screen = terminal.screen();
    assert_eq!(
        screen.history_len(),
        7,
        "12 lines through 5 rows leave 7 in history"
    );

    let plain = text_of(screen, &CaptureOptions::default());
    assert!(
        plain.starts_with("line-07"),
        "top row is the 8th line: {plain:?}"
    );
    assert!(plain.ends_with("line-11"), "{plain:?}");

    let with_history = text_of(
        screen,
        &CaptureOptions {
            scrollback: 4,
            ..Default::default()
        },
    );
    assert!(
        with_history.starts_with("line-03"),
        "4 history lines prepended: {with_history:?}"
    );
    assert_eq!(with_history.lines().count(), 9);

    // Clamped by history_len.
    let all = text_of(
        screen,
        &CaptureOptions {
            scrollback: 100,
            ..Default::default()
        },
    );
    assert_eq!(all.lines().count(), 12, "7 history + 5 visible: {all:?}");
    assert!(all.starts_with("line-00"));
}

#[test]
fn last_command_cuts_at_the_output_mark() {
    let mut terminal = Terminal::new(30, 8, 100);
    // Prompt (A/B marks), the command, then C right before the newline —
    // exactly what real shell integration emits, so the OUTPUT mark sits
    // on the prompt line.
    feed(
        &mut terminal,
        "\x1b]133;A\x07$ \x1b]133;B\x07ls\x1b]133;C\x07\r\n",
    );
    feed(&mut terminal, "file1.txt\r\nfile2.txt\r\n");
    let screen = terminal.screen();

    // Capture starts at the OUTPUT-marked row and runs to the screen end.
    let opts = CaptureOptions {
        last_command: true,
        ..Default::default()
    };
    let text = text_of(screen, &opts);
    assert!(text.contains("file1.txt"), "{text:?}");
    assert!(text.contains("file2.txt"), "{text:?}");
    assert!(text.contains("$ ls"), "{text:?}");
    assert_eq!(
        text.lines().count(),
        3,
        "only from the OUTPUT mark: {text:?}"
    );

    // Without the mark option, the whole screen (trailing blanks removed).
    let full = text_of(screen, &CaptureOptions::default());
    assert!(
        full.contains("$ ls") && full.contains("file2.txt"),
        "{full:?}"
    );
}

#[test]
fn last_command_falls_back_to_the_whole_screen() {
    let mut terminal = Terminal::new(30, 6, 100);
    feed(&mut terminal, "plain output without marks\r\nmore\r\n");
    let screen = terminal.screen();
    let opts = CaptureOptions {
        last_command: true,
        ..Default::default()
    };
    assert_eq!(text_of(screen, &opts), "plain output without marks\nmore");
}

#[test]
fn json_cells_carry_colors_and_attributes() {
    let mut screen = turtle_tty_vt::Screen::new(20, 3);
    screen.put_line(
        0,
        "ab",
        Color::indexed(1),
        Color::rgb(0x10, 0x20, 0x30),
        Attrs::BOLD,
    );
    let opts = CaptureOptions {
        format: CaptureFormat::Json,
        ..Default::default()
    };
    let data = capture_screen(&screen, &opts);
    let cells = data.cells.expect("cells");
    assert_eq!(cells.len(), 1, "blank rows removed");
    let row = &cells[0];
    assert_eq!(row.len(), 2, "trailing blank cells trimmed");
    assert_eq!(row[0].ch, "a");
    // Indexed fg resolves against the default palette (slot 1 = dark red).
    assert_eq!(row[0].fg, color_hex(Color::indexed(1), true));
    assert_eq!(row[0].bg, "#102030");
    assert_eq!(row[0].attrs, vec!["bold".to_string()]);

    // A wide character: the base cell and its spacer.
    let mut screen = turtle_tty_vt::Screen::new(10, 2);
    screen.put_line(0, "中", Color::DEFAULT, Color::DEFAULT, Attrs::EMPTY);
    let cells = capture_screen(
        &screen,
        &CaptureOptions {
            format: CaptureFormat::Json,
            trailing_blank_rows: true,
            ..Default::default()
        },
    )
    .cells
    .expect("cells");
    assert_eq!(cells[0].len(), 2, "base + spacer");
    assert_eq!(cells[0][0].ch, "中");
    assert!(cells[0][0].attrs.contains(&"wide".to_string()));
    assert_eq!(cells[0][1].ch, " ", "spacer reads as a space");
    assert!(cells[0][1].attrs.contains(&"spacer".to_string()));
}

#[test]
fn color_hex_maps_defaults_and_palette() {
    assert_eq!(color_hex(Color::rgb(0xAB, 0xCD, 0xEF), true), "#abcdef");
    let palette_fg7 = color_hex(Color::DEFAULT, true);
    let palette_bg0 = color_hex(Color::DEFAULT, false);
    assert!(palette_fg7.starts_with('#') && palette_fg7.len() == 7);
    assert!(palette_bg0.starts_with('#') && palette_bg0.len() == 7);
    assert_eq!(color_hex(Color::indexed(200), true), "#ff00d7"); // xterm slot 200
}

#[test]
fn json_keeps_the_grapheme_in_the_leading_cell() {
    let mut screen = turtle_tty_vt::Screen::new(12, 2);
    screen.put_line(0, "👨‍👩‍👧‍👦❤️🇨🇳", Color::DEFAULT, Color::DEFAULT, Attrs::EMPTY);
    let data = capture_screen(
        &screen,
        &CaptureOptions {
            format: CaptureFormat::Json,
            ..Default::default()
        },
    );
    let cells = data.cells.unwrap();
    assert_eq!(cells[0].len(), 6);
    assert_eq!(cells[0][0].ch, "👨‍👩‍👧‍👦");
    assert_eq!(cells[0][2].ch, "❤️");
    assert_eq!(cells[0][4].ch, "🇨🇳");
}
