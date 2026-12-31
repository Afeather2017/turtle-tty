//! Headless pixel tests and benchmarks for turtle-tty-render.
//!
//! Everything runs on memory DCs (the renderer's DIB-section back buffer);
//! no window is created or shown.

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::indexing_slicing,
    clippy::expect_used,
    reason = "Rendering fixtures require a working font and inspect pixel buffers by coordinate."
)]

use turtle_tty_model::{Attrs, Color};
use turtle_tty_render::{
    blend, contrast_ratio, draw_text_simple, FontCache, Rect, RenderOptions, Renderer, Surface,
    TextQuality, ViewSettings,
};
use turtle_tty_theme::Palette;
use turtle_tty_vt::{Cursor, Pos, Screen, Selection};

// ---- helpers ---------------------------------------------------------------

fn test_palette() -> Palette {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        *slot = match i {
            0 => 0x000000,
            1 => 0xAA0000,
            2 => 0x00AA00,
            3 => 0xAA5500,
            4 => 0x0000AA,
            5 => 0xAA00AA,
            6 => 0x00AAAA,
            7 => 0xAAAAAA,
            8 => 0x555555,
            9 => 0xFF5555,
            10 => 0x55FF55,
            11 => 0xFFFF55,
            12 => 0x5555FF,
            13 => 0xFF55FF,
            14 => 0x55FFFF,
            15 => 0xFFFFFF,
            _ => 0x404040,
        };
    }
    Palette::new(
        0x101020, 0xC0C0C0, 0x00FF00, 0x000000, 0x204080, None, table, 1.0,
    )
}

/// A renderer with aliased text (solid glyph pixels, exact colour sampling).
fn make_renderer(fallbacks: &[&str], pt: f32, pad: (i32, i32)) -> Renderer {
    let opts = RenderOptions {
        font_family: "Consolas".to_string(),
        font_size_pt: pt,
        quality: TextQuality::Aliased,
        fallback_fonts: fallbacks.iter().map(|s| s.to_string()).collect(),
        pad_x: pad.0,
        pad_y: pad.1,
        ..Default::default()
    };
    let mut r = Renderer::new(&opts).expect("renderer with Consolas");
    r.set_palette(&test_palette());
    r
}

fn view() -> ViewSettings {
    ViewSettings {
        show_cursor: false, // keep frames deterministic unless a test opts in
        ..Default::default()
    }
}

/// `0x00RRGGBB` of the pixel at (x, y); out of bounds reads as `0x1000000`.
fn px(surface: &Surface, x: i32, y: i32) -> u32 {
    let (w, h) = (surface.width(), surface.height());
    if x < 0 || y < 0 || x >= w || y >= h {
        return 0x100_0000;
    }
    let p = surface.pixels();
    let i = ((y * w + x) * 4) as usize;
    (u32::from(p[i + 2]) << 16) | (u32::from(p[i + 1]) << 8) | u32::from(p[i])
}

fn count_pixels(surface: &Surface, rect: Rect, pred: impl Fn(u32) -> bool) -> u32 {
    let mut n = 0;
    for y in rect.top..rect.bottom {
        for x in rect.left..rect.right {
            if pred(px(surface, x, y)) {
                n += 1;
            }
        }
    }
    n
}

/// Full repaint and returns the dirty rect.
fn frame(r: &mut Renderer, screen: &mut Screen, v: &ViewSettings) -> Rect {
    r.invalidate();
    r.render(screen, v)
        .expect("render ok")
        .expect("dirty after invalidate")
}

fn cell_rect(r: &Renderer, row: u16, col: i32, ncols: i32) -> Rect {
    let (cw, ch) = r.cell_size();
    let (gx, gy) = (r.options().pad_x, r.options().pad_y);
    Rect::new(
        gx + col * cw,
        gy + i32::from(row) * ch,
        gx + (col + ncols) * cw,
        gy + (i32::from(row) + 1) * ch,
    )
}

// ---- 1. blank background ---------------------------------------------------

#[test]
fn blank_screen_fills_theme_background() {
    let mut r = make_renderer(&[], 12.0, (0, 0));
    let mut screen = Screen::new(10, 4);
    let (w, h) = r.pixel_size_for(10, 4);
    r.resize_pixels(w, h);
    let dirty = frame(&mut r, &mut screen, &view());
    assert_eq!(
        dirty,
        Rect::new(0, 0, w, h),
        "first frame is a full repaint"
    );
    let surf = r.backbuffer();
    for (x, y) in [(0, 0), (w / 2, h / 2), (w - 1, h - 1)] {
        assert_eq!(px(surf, x, y), 0x101020, "background at {x},{y}");
    }
    assert_eq!(r.runs_drawn(), 0, "a blank screen draws no text");
}

// ---- 2. glyphs paint in the fg colour --------------------------------------

#[test]
fn text_row_paints_glyph_pixels_in_fg() {
    let mut r = make_renderer(&[], 12.0, (0, 0));
    let mut screen = Screen::new(20, 3);
    let red = Color::rgb(0xFF, 0x20, 0x10);
    screen.put_line(1, "████", red, Color::DEFAULT, Attrs::EMPTY);
    let (w, h) = r.pixel_size_for(20, 3);
    r.resize_pixels(w, h);
    frame(&mut r, &mut screen, &view());
    let area = cell_rect(&r, 1, 1, 2); // middle of the block
    let red_px = count_pixels(r.backbuffer(), area, |c| c == 0xFF2010);
    assert!(
        red_px as f32 > area.width() as f32 * area.height() as f32 * 0.5,
        "block glyph should fill most of the cells with fg (got {red_px})"
    );
    // Above the row: background, not fg.
    let above = Rect::new(area.left, area.top - r.cell_size().1, area.right, area.top);
    assert_eq!(count_pixels(r.backbuffer(), above, |c| c == 0xFF2010), 0);
}

// ---- 3. adjacent runs keep their own backgrounds ---------------------------

#[test]
fn adjacent_runs_have_their_own_backgrounds() {
    let mut r = make_renderer(&[], 12.0, (0, 0));
    let mut screen = Screen::new(20, 3);
    let bg1 = Color::rgb(0x30, 0x00, 0x00);
    let bg2 = Color::rgb(0x00, 0x00, 0x30);
    screen.put(1, 0, "xx", Color::rgb(0xFF, 0xFF, 0x00), bg1, Attrs::EMPTY);
    screen.put(1, 2, "yy", Color::rgb(0x00, 0xFF, 0xFF), bg2, Attrs::EMPTY);
    let (w, h) = r.pixel_size_for(20, 3);
    r.resize_pixels(w, h);
    frame(&mut r, &mut screen, &view());
    let surf = r.backbuffer();
    // Corners of cell 0 (run 1 bg) and cell 3 (run 2 bg).
    let rect1 = cell_rect(&r, 1, 0, 1);
    let rect2 = cell_rect(&r, 1, 3, 1);
    assert_eq!(px(surf, rect1.left + 1, rect1.top + 1), 0x300000);
    assert_eq!(px(surf, rect2.left + 1, rect2.top + 1), 0x000030);
}

// ---- 4. selection colours --------------------------------------------------

#[test]
fn selection_uses_theme_colours_and_ignores_inverse() {
    let mut r = make_renderer(&[], 12.0, (0, 0));
    let mut screen = Screen::new(20, 3);
    let fg = Color::rgb(0xE0, 0xE0, 0x00);
    screen.put_line(1, "abcdefghij", fg, Color::DEFAULT, Attrs::EMPTY);
    // The selection also covers an INVERSE cell to show it ignores inversion.
    screen.put(
        2,
        0,
        "kl",
        Color::rgb(1, 2, 3),
        Color::rgb(200, 200, 200),
        Attrs::INVERSE,
    );
    // Selection: row 1 cols 0..4 plus row 2 cols 0..2.
    screen.set_selection(Some(Selection::new(Pos::new(1, 0), Pos::new(2, 2))));
    let (w, h) = r.pixel_size_for(20, 3);
    r.resize_pixels(w, h);
    frame(&mut r, &mut screen, &view());
    let surf = r.backbuffer();
    let sel_cell = cell_rect(&r, 1, 0, 1);
    assert_eq!(
        px(surf, sel_cell.left + 1, sel_cell.top + 1),
        0x204080,
        "selection bg"
    );
    // Outside the selection (row 2 col 9): default background.
    let off = cell_rect(&r, 2, 9, 1);
    assert_eq!(px(surf, off.left + 1, off.top + 1), 0x101020);
    // Text keeps its fg colour inside the selection (no selection_fg).
    let fg_px = count_pixels(surf, sel_cell, |c| c == 0xE0E000);
    assert!(fg_px > 0, "selected text keeps its foreground");
    // INVERSE cell under selection: selection bg wins, no swap.
    let inv = cell_rect(&r, 2, 0, 1);
    assert_eq!(
        px(surf, inv.left + 1, inv.top + 1),
        0x204080,
        "selection beats inverse"
    );
}

// ---- 5. faint blends toward the background ---------------------------------

#[test]
fn faint_blends_foreground_toward_background() {
    let mut r = make_renderer(&[], 12.0, (0, 0));
    let mut screen = Screen::new(10, 2);
    screen.put_line(
        0,
        "█",
        Color::rgb(0xFF, 0xFF, 0xFF),
        Color::DEFAULT,
        Attrs::FAINT,
    );
    let (w, h) = r.pixel_size_for(10, 2);
    r.resize_pixels(w, h);
    frame(&mut r, &mut screen, &view());
    let area = cell_rect(&r, 0, 0, 1);
    let got = count_pixels(r.backbuffer(), area, |c| {
        c == blend(0xFFFFFF, 0x101020, 0.5)
    });
    assert!(
        got > 0,
        "faint glyph pixels = 50% blend onto the background"
    );
    assert_eq!(blend(0xFFFFFF, 0x101020, 0.5), 0x888890);
}

// ---- 6. minimum contrast ---------------------------------------------------

#[test]
fn minimum_contrast_lifts_dark_on_dark() {
    let mut pal = test_palette();
    pal.minimum_contrast = 2.0;
    let mut r = make_renderer(&[], 12.0, (0, 0));
    r.set_palette(&pal);
    let mut screen = Screen::new(10, 2);
    let dark = 0x1C1C1C;
    assert!(
        contrast_ratio(dark, 0x101020) < 2.0,
        "the test colour starts below 2.0"
    );
    screen.put_line(
        0,
        "█",
        Color::from_packed_rgb(dark),
        Color::DEFAULT,
        Attrs::EMPTY,
    );
    let (w, h) = r.pixel_size_for(10, 2);
    r.resize_pixels(w, h);
    frame(&mut r, &mut screen, &view());
    let area = cell_rect(&r, 0, 0, 1);
    let surf = r.backbuffer();
    let mut seen = 0u32;
    for y in area.top..area.bottom {
        for x in area.left..area.right {
            let c = px(surf, x, y);
            if c != 0x101020 {
                assert!(
                    contrast_ratio(c, 0x101020) >= 2.0 - 0.05,
                    "pixel {c:06x} vs bg below 2.0 contrast"
                );
                seen += 1;
            }
        }
    }
    assert!(seen > 0, "glyph must be visible after the contrast lift");
}

// ---- 7. scroll frames are pixel-identical to full repaints -----------------

type RowSpec = (String, Color, Color, Attrs);

fn make_rows(prefix: &str, rows: usize) -> Vec<RowSpec> {
    let colors = [
        (Color::indexed(1), Color::DEFAULT, Attrs::EMPTY),
        (Color::indexed(2), Color::DEFAULT, Attrs::BOLD),
        (Color::indexed(3), Color::indexed(4), Attrs::UNDERLINE),
        (Color::rgb(0x10, 0xB0, 0xFF), Color::DEFAULT, Attrs::EMPTY),
    ];
    (0..rows)
        .map(|i| {
            let (fg, bg, attrs) = colors[i % colors.len()];
            (
                format!("{prefix} line {i:03} the quick brown fox"),
                fg,
                bg,
                attrs,
            )
        })
        .collect()
}

/// Feeds `lines` into a real terminal (so `Screen::take_frame_info` reports
/// real scroll deltas) and returns it.
fn vt_with_lines(cols: u16, rows: u16, lines: &[String]) -> turtle_tty_vt::Terminal {
    let mut term = turtle_tty_vt::Terminal::new(cols, rows, 1000);
    let mut replies = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let mut text = line.clone();
        if i + 1 != lines.len() {
            text.push_str("\r\n");
        }
        term.feed(text.as_bytes(), &mut replies);
    }
    term
}

/// Fills both terminals with `make_rows(prefix, rows)` content and renders
/// one frame on each renderer (so their row stamps are in sync).
fn vt_pair(
    r_full: &mut Renderer,
    r_scroll: &mut Renderer,
    cols: u16,
    rows: u16,
    prefix: &str,
    v: &ViewSettings,
) -> (turtle_tty_vt::Terminal, turtle_tty_vt::Terminal) {
    let lines: Vec<String> = make_rows(prefix, rows as usize)
        .into_iter()
        .map(|(t, _, _, _)| t)
        .collect();
    let mut term_full = vt_with_lines(cols, rows, &lines);
    let mut term_scroll = vt_with_lines(cols, rows, &lines);
    let (w, h) = r_full.pixel_size_for(cols, rows);
    r_full.resize_pixels(w, h);
    r_scroll.resize_pixels(w, h);
    r_full.invalidate();
    r_full
        .render(term_full.screen_mut(), v)
        .expect("render ok")
        .expect("initial frame dirty");
    r_scroll.invalidate();
    r_scroll
        .render(term_scroll.screen_mut(), v)
        .expect("render ok")
        .expect("initial frame dirty");
    assert_eq!(r_full.backbuffer().pixels(), r_scroll.backbuffer().pixels());
    (term_full, term_scroll)
}

/// Appends `k` more lines (they scroll the screen up by `k` rows).
fn vt_append(term: &mut turtle_tty_vt::Terminal, k: usize, tag: &str) {
    let mut replies = Vec::new();
    for i in 0..k {
        let text = format!("{tag} new {i} appended line after scroll\r\n");
        term.feed(text.as_bytes(), &mut replies);
    }
}

#[test]
fn scroll_frame_matches_full_repaint_byte_for_byte() {
    let (cols, rows) = (40u16, 10u16);
    let mut r_full = make_renderer(&[], 12.0, (0, 0));
    let mut r_scroll = make_renderer(&[], 12.0, (0, 0));

    let (mut term_full, mut term_scroll) =
        vt_pair(&mut r_full, &mut r_scroll, cols, rows, "A", &view());

    // Three real lines scroll the screen up by three rows.
    vt_append(&mut term_full, 3, "B");
    vt_append(&mut term_scroll, 3, "B");
    assert!(
        term_full.screen().frame_info().scroll_delta > 0,
        "the vt must report a real scroll delta"
    );

    // Reference: full repaint (consume the delta without scrolling, then
    // invalidate every row stamp).
    {
        let screen = term_full.screen_mut();
        let _ = screen.take_frame_info();
        r_full.invalidate();
        r_full
            .render(screen, &view())
            .expect("render ok")
            .expect("dirty");
    }
    // Candidate: the scroll path (delta still pending).
    r_scroll
        .render(term_scroll.screen_mut(), &view())
        .expect("render ok")
        .expect("scroll frame is dirty");
    assert_eq!(
        r_full.backbuffer().pixels(),
        r_scroll.backbuffer().pixels(),
        "scroll blit must be pixel-identical to a full repaint"
    );
}

#[test]
fn scroll_frame_with_cursor_matches_full_repaint() {
    let (cols, rows) = (30u16, 8u16);
    let mut r_full = make_renderer(&[], 12.0, (0, 0));
    let mut r_scroll = make_renderer(&[], 12.0, (0, 0));
    let mut v = view();
    v.show_cursor = true;

    let (mut term_full, mut term_scroll) = vt_pair(&mut r_full, &mut r_scroll, cols, rows, "S", &v);

    vt_append(&mut term_full, 2, "n");
    vt_append(&mut term_scroll, 2, "n");
    // The cursor moves with the shell's output (after 2 scrolled lines the
    // cursor sits on the bottom area).
    for t in [&mut term_full, &mut term_scroll] {
        t.screen_mut().set_cursor(Cursor {
            row: 6,
            col: 3,
            ..Cursor::default()
        });
    }

    {
        let screen = term_full.screen_mut();
        let _ = screen.take_frame_info();
        r_full.invalidate();
        r_full
            .render(screen, &v)
            .expect("render ok")
            .expect("dirty");
    }
    r_scroll
        .render(term_scroll.screen_mut(), &v)
        .expect("render ok")
        .expect("dirty");
    assert_eq!(r_full.backbuffer().pixels(), r_scroll.backbuffer().pixels());
}

// ---- 8. unchanged rows are not repainted -----------------------------------

#[test]
fn unchanged_rows_are_not_repainted() {
    let mut r = make_renderer(&[], 12.0, (0, 0));
    let mut screen = Screen::new(20, 6);
    for i in 0..5u16 {
        screen.put_line(
            i,
            "hello world",
            Color::DEFAULT,
            Color::DEFAULT,
            Attrs::EMPTY,
        );
    }
    let (w, h) = r.pixel_size_for(20, 6);
    r.resize_pixels(w, h);
    let v = view();
    frame(&mut r, &mut screen, &v);
    let n1 = r.runs_drawn();
    assert_eq!(n1, 5, "one run per text row");

    // Nothing changed: no repaint at all.
    let res = r.render(&mut screen, &v).expect("render ok");
    assert!(res.is_none(), "no dirty rect");
    assert_eq!(r.runs_drawn(), n1, "unchanged screen draws nothing");

    // Change one row: exactly that row is redrawn (default colours, so the
    // trailing blank cells merge into the same single run).
    screen.put_line(
        2,
        "goodbye worl",
        Color::DEFAULT,
        Color::DEFAULT,
        Attrs::EMPTY,
    );
    let dirty = r
        .render(&mut screen, &v)
        .expect("render ok")
        .expect("dirty");
    assert_eq!(r.runs_drawn(), n1 + 1, "only the changed row redraws");
    let ch = r.cell_size().1;
    assert_eq!(
        dirty,
        Rect::new(0, 2 * ch, w, 3 * ch),
        "dirty = changed row"
    );
}

// ---- 9. cell size is integral and stable -----------------------------------

#[test]
fn cell_size_is_integral_and_stable() {
    let mut opts = RenderOptions {
        font_size_pt: 12.0,
        ..Default::default()
    };
    let a = Renderer::new(&opts).expect("renderer");
    let b = Renderer::new(&opts).expect("renderer");
    let (aw, ah) = a.cell_size();
    let (bw, bh) = b.cell_size();
    assert_eq!((aw, ah), (bw, bh));
    assert!(aw > 0 && ah > 0);
    opts.font_size_pt = 9.5;
    let c = Renderer::new(&opts).expect("renderer");
    let (cw, ch) = c.cell_size();
    assert!(
        (cw, ch) != (aw, ah),
        "different pt sizes give different cells"
    );
}

// ---- 10. padding and cell sizes --------------------------------------------

#[test]
fn padding_zero_and_twelve_across_cell_sizes() {
    for pt in [7.0f32, 12.0, 20.0] {
        for pad in [0, 12] {
            let mut r = make_renderer(&[], pt, (pad, pad));
            let (cw, ch) = r.cell_size();
            assert!(cw > 0 && ch > 0, "pt {pt}: sane cell");
            for (cols, rows) in [(1u16, 1u16), (10, 5), (37, 17)] {
                let (w, h) = r.pixel_size_for(cols, rows);
                let (got_cols, got_rows) = r.resize_pixels(w, h);
                assert_eq!((got_cols, got_rows), (cols, rows), "pt {pt} pad {pad}");
                // Screen smaller than the buffer still renders safely.
                let mut screen = Screen::new(5, 3);
                screen.put_line(0, "hi", Color::indexed(1), Color::DEFAULT, Attrs::EMPTY);
                frame(&mut r, &mut screen, &view());
            }
        }
    }
}

// ---- 11. wide chars and fallback keep the grid aligned ---------------------

#[test]
fn wide_char_and_fallback_do_not_disturb_the_grid() {
    let mut r = make_renderer(&["Microsoft YaHei UI"], 12.0, (0, 0));
    let mut screen = Screen::new(20, 2);
    let fg = Color::rgb(0xFF, 0xFF, 0xFF);
    screen.put_line(0, "a中b", fg, Color::DEFAULT, Attrs::EMPTY);
    let (w, h) = r.pixel_size_for(20, 2);
    r.resize_pixels(w, h);
    frame(&mut r, &mut screen, &view());
    let surf = r.backbuffer();

    let not_bg = |c: u32| c != 0x101020;
    // 'a' in cell 0, 'b' in cell 3: ink present.
    assert!(
        count_pixels(surf, cell_rect(&r, 0, 0, 1), not_bg) > 0,
        "'a' drawn"
    );
    assert!(
        count_pixels(surf, cell_rect(&r, 0, 3, 1), not_bg) > 0,
        "'b' drawn after the wide char"
    );
    // Cell 4 is empty: no ink.
    assert_eq!(
        count_pixels(surf, cell_rect(&r, 0, 4, 1), not_bg),
        0,
        "grid advanced by the pair"
    );
    // The CJK glyph (from the fallback font) fills the 2-cell rectangle.
    let p1 = cell_rect(&r, 0, 1, 1);
    let p2 = cell_rect(&r, 0, 2, 1);
    let pair = Rect::new(p1.left, p1.top, p2.right, p2.bottom);
    assert!(
        count_pixels(surf, pair, not_bg) > 20,
        "中 drawn via the fallback font"
    );
    // Cell 3's top-left corner stays background (no bleed from the pair).
    let r3 = cell_rect(&r, 0, 3, 1);
    assert_eq!(px(surf, r3.left + 1, r3.top + 2), 0x101020);
}

#[test]
fn powerline_joins_tmux_segments_without_changing_colours_or_cell_width() {
    let mut fonts = FontCache::new().unwrap();
    if fonts
        .try_get_id(
            "PowerlineExtraSymbols",
            15,
            400,
            false,
            TextQuality::ClearType,
        )
        .is_none()
    {
        eprintln!("PowerlineExtraSymbols is optional, skipping installed-font checks");
        return;
    }
    let fg = Color::from_packed_rgb(0x181818);
    let bg = Color::from_packed_rgb(0x080808);
    for (pt, spacing) in [(11.0, 1.0), (16.0, 1.35)] {
        let opts = RenderOptions {
            font_size_pt: pt,
            line_spacing: spacing,
            ..Default::default()
        };
        let mut r = Renderer::new(&opts).unwrap();
        let mut palette = test_palette();
        palette.minimum_contrast = 1.5;
        r.set_palette(&palette);
        let (w, h) = r.pixel_size_for(6, 1);
        r.resize_pixels(w, h);
        let cw = r.cell_size().0;
        let mut screen = Screen::new(6, 1);
        screen.put(0, 0, "\u{e0b0}\u{e0b2}", fg, bg, Attrs::EMPTY);
        screen.put(0, 2, "\u{e0b2}", bg, bg, Attrs::EMPTY);
        screen.put(0, 3, "\u{e0b4}\u{e0b6}", fg, bg, Attrs::BOLD);
        screen.put(0, 5, "A", fg, bg, Attrs::EMPTY);
        frame(&mut r, &mut screen, &view());
        let s = r.backbuffer();
        // The two flat edges touch the outer backgrounds. The tips face
        // each other and the corners opposite the edges are unpainted.
        for y in h / 4..3 * h / 4 {
            assert_eq!(px(s, 0, y), 0x181818);
            assert_eq!(px(s, 2 * cw - 1, y), 0x181818);
        }
        for x in [cw - 1, cw] {
            assert_eq!(px(s, x, 0), 0x080808);
            assert_ne!(px(s, x, h / 2), 0x080808);
        }
        assert_eq!(
            count_pixels(s, cell_rect(&r, 0, 2, 1), |p| p != 0x080808),
            0
        );
        for x in [3 * cw, 5 * cw - 1] {
            assert_eq!(px(s, x, h / 2), 0x181818);
            assert_ne!(px(s, x, h - 1), 0x080808);
        }
        // The neighbouring text still gets the theme's contrast adjustment.
        assert!(count_pixels(s, cell_rect(&r, 0, 5, 1), |p| p > 0x181818) > 0);
        let expected = s.pixels().to_vec();
        screen.set_cursor(Cursor {
            row: 0,
            col: 0,
            ..Cursor::default()
        });
        frame(&mut r, &mut screen, &ViewSettings::default());
        assert_eq!(px(r.backbuffer(), 0, h / 2), 0x000000);
        assert_eq!(px(r.backbuffer(), cw - 1, 0), 0x00FF00);
        frame(&mut r, &mut screen, &view());
        assert_eq!(r.backbuffer().pixels(), expected);
    }
}

// ---- reverse video, blink, cursor ------------------------------------------

#[test]
fn reverse_video_swaps_cells_and_margins() {
    let mut r = make_renderer(&[], 12.0, (0, 0));
    let mut screen = Screen::new(10, 3);
    screen.put_line(
        1,
        "█",
        Color::rgb(0xFF, 0xFF, 0xFF),
        Color::DEFAULT,
        Attrs::EMPTY,
    );
    let (w, h) = r.pixel_size_for(10, 3);
    r.resize_pixels(w, h);
    let mut v = view();
    v.reverse_video = true;
    frame(&mut r, &mut screen, &v);
    let surf = r.backbuffer();
    // The block glyph covers the whole cell, drawn in the swapped fg colour.
    let cell = cell_rect(&r, 1, 0, 1);
    let glyph = count_pixels(surf, cell, |c| c == 0x101020);
    assert!(
        glyph as f32 > cell.width() as f32 * cell.height() as f32 * 0.5,
        "block glyph drawn in the swapped fg colour"
    );
    // Margin/padding area uses the reversed default background (foreground).
    assert_eq!(px(surf, 1, 1), 0xC0C0C0, "margins swap too");
    // A blank cell gets the swapped default bg (the theme's foreground).
    let blank_cell = cell_rect(&r, 0, 5, 1);
    assert_eq!(px(surf, blank_cell.left + 1, blank_cell.top + 1), 0xC0C0C0);
}

#[test]
fn blink_cells_follow_the_blink_phase() {
    let mut r = make_renderer(&[], 12.0, (0, 0));
    let mut screen = Screen::new(10, 12);
    let red = Color::rgb(0xE0, 0x00, 0x00);
    screen.put_line(1, "█", red, Color::DEFAULT, Attrs::BLINK);
    screen.put_line(
        2,
        "█",
        Color::rgb(0x00, 0x00, 0xE0),
        Color::DEFAULT,
        Attrs::EMPTY,
    );
    for i in 3..12u16 {
        screen.put_line(i, "abcdefgh", Color::DEFAULT, Color::DEFAULT, Attrs::EMPTY);
    }
    let (w, h) = r.pixel_size_for(10, 12);
    r.resize_pixels(w, h);
    let mut v = view();
    v.blink_phase_on = true;
    frame(&mut r, &mut screen, &v);
    let blink_cell = cell_rect(&r, 1, 0, 1);
    let solid_cell = cell_rect(&r, 2, 0, 1);
    assert!(
        count_pixels(r.backbuffer(), blink_cell, |c| c == 0xE00000) > 0,
        "visible in phase on"
    );

    v.blink_phase_on = false;
    frame(&mut r, &mut screen, &v);
    assert_eq!(
        count_pixels(r.backbuffer(), blink_cell, |c| c == 0xE00000),
        0,
        "blink text hidden in phase off"
    );
    assert_eq!(
        px(r.backbuffer(), solid_cell.left + 1, solid_cell.top + 1),
        0x0000E0
    );
    // The non-blink row is untouched by the phase change: only the blink row
    // redraws per flip (measured with incremental renders; a full repaint of
    // this screen would cost 3 text runs).
    let full = {
        r.invalidate();
        let n0 = r.runs_drawn();
        let _ = r.render(&mut screen, &v).expect("render ok");
        r.runs_drawn() - n0
    };
    let n = r.runs_drawn();
    v.blink_phase_on = true;
    let _ = r.render(&mut screen, &v).expect("render ok");
    v.blink_phase_on = false;
    let _ = r.render(&mut screen, &v).expect("render ok");
    let delta = r.runs_drawn() - n;
    assert!(
        delta < full && delta <= 3,
        "phase flip repaints only the blink row ({delta} runs vs {full} for full)"
    );
}

#[test]
fn cursor_shapes_paint_correctly() {
    let mut r = make_renderer(&[], 12.0, (0, 0));
    let mut screen = Screen::new(10, 4);
    let white = Color::rgb(0xFF, 0xFF, 0xFF);
    screen.put_line(0, "█", white, Color::DEFAULT, Attrs::EMPTY);
    screen.put_line(1, "ab", white, Color::DEFAULT, Attrs::EMPTY);
    screen.put(3, 4, "中", white, Color::DEFAULT, Attrs::WIDE);
    let (w, h) = r.pixel_size_for(10, 4);
    r.resize_pixels(w, h);
    let mut v = view();
    v.show_cursor = true;

    // Focused block cursor over the full block glyph: the glyph is redrawn
    // in cursor_text colour (the block glyph covers every pixel).
    screen.set_cursor(Cursor {
        row: 0,
        col: 0,
        shape: turtle_tty_vt::CursorShape::Block,
        blinking: false,
        visible: true,
    });
    frame(&mut r, &mut screen, &v);
    let cell = cell_rect(&r, 0, 0, 1);
    assert_eq!(
        px(r.backbuffer(), cell.left + 1, cell.top + 1),
        0x000000,
        "glyph in cursor_text"
    );

    // Unfocused block over the glyph: outline in cursor colour, glyph keeps
    // its own colour in the interior.
    v.focused = false;
    frame(&mut r, &mut screen, &v);
    assert_eq!(
        px(r.backbuffer(), cell.left, cell.top),
        0x00FF00,
        "outline edge"
    );
    let interior = px(
        r.backbuffer(),
        cell.left + cell.width() / 2,
        cell.top + cell.height() / 2,
    );
    assert_eq!(
        interior, 0xFFFFFF,
        "interior keeps the normal glyph when unfocused"
    );
    v.focused = true;

    // Shapes over an EMPTY cell (row 3): the block fills the cell.
    screen.set_cursor(Cursor {
        row: 3,
        col: 0,
        shape: turtle_tty_vt::CursorShape::Block,
        blinking: false,
        visible: true,
    });
    frame(&mut r, &mut screen, &v);
    let blank = cell_rect(&r, 3, 0, 1);
    assert_eq!(
        px(r.backbuffer(), blank.left + 1, blank.top + 1),
        0x00FF00,
        "block fill"
    );

    // Underline cursor: bottom strip coloured, top of the cell untouched.
    screen.set_cursor(Cursor {
        row: 3,
        col: 1,
        shape: turtle_tty_vt::CursorShape::Underline,
        blinking: false,
        visible: true,
    });
    frame(&mut r, &mut screen, &v);
    let c1 = cell_rect(&r, 3, 1, 1);
    assert_eq!(
        px(r.backbuffer(), c1.left + 1, c1.bottom - 1),
        0x00FF00,
        "underline strip"
    );
    assert_eq!(
        px(r.backbuffer(), c1.left + 1, c1.top + 1),
        0x101020,
        "top not filled"
    );

    // Bar cursor: left edge coloured, rest untouched.
    screen.set_cursor(Cursor {
        row: 3,
        col: 2,
        shape: turtle_tty_vt::CursorShape::Bar,
        blinking: false,
        visible: true,
    });
    frame(&mut r, &mut screen, &v);
    let c2 = cell_rect(&r, 3, 2, 1);
    assert_eq!(
        px(r.backbuffer(), c2.left, c2.top + 1),
        0x00FF00,
        "bar at left edge"
    );
    assert_eq!(
        px(r.backbuffer(), c2.right - 2, c2.top + 1),
        0x101020,
        "bar is narrow"
    );

    // Block cursor over the first half of a wide char spans both cells.
    screen.set_cursor(Cursor {
        row: 3,
        col: 4,
        shape: turtle_tty_vt::CursorShape::Block,
        blinking: false,
        visible: true,
    });
    frame(&mut r, &mut screen, &v);
    let p4 = cell_rect(&r, 3, 4, 1);
    let p5 = cell_rect(&r, 3, 5, 1);
    let pair = Rect::new(p4.left, p4.top, p5.right, p5.bottom);
    let green = count_pixels(r.backbuffer(), pair, |c| c == 0x00FF00);
    assert!(
        green as f32 > pair.width() as f32 * pair.height() as f32 * 0.3,
        "block covers both cells of the wide char ({green})"
    );

    // Blinking cursor hidden while the phase is off.
    screen.set_cursor(Cursor {
        row: 0,
        col: 0,
        shape: turtle_tty_vt::CursorShape::Block,
        blinking: true,
        visible: true,
    });
    v.cursor_blink_on = false;
    frame(&mut r, &mut screen, &v);
    assert_eq!(
        px(r.backbuffer(), cell.left + 1, cell.top + 1),
        0xFFFFFF,
        "glyph visible, no cursor"
    );
    v.cursor_blink_on = true;
    frame(&mut r, &mut screen, &v);
    assert_eq!(
        px(r.backbuffer(), cell.left + 1, cell.top + 1),
        0x000000,
        "cursor back in phase on"
    );
}

// ---- public API surface ----------------------------------------------------

#[test]
fn api_surface_smoke() {
    // Surface + draw_text_simple + blit_to: the tab-strip/dialog path.
    let mut src = Surface::new(120, 40).expect("surface");
    src.fill_rect(Rect::new(0, 0, 120, 40), 0x202020);
    let mut cache = FontCache::new().expect("font cache");
    let id = cache
        .get_id("Consolas", 16, 400, false, TextQuality::Aliased)
        .expect("Consolas 16px");
    let font = cache.font(id).clone();
    draw_text_simple(src.hdc(), &font, 4, 4, 0xFFFFFF, "Tab");
    let ink = count_pixels(&src, Rect::new(4, 4, 40, 30), |c| c != 0x202020);
    assert!(ink > 10, "draw_text_simple drew glyphs ({ink} px)");

    let mut dst = Surface::new(300, 100).expect("surface 2");
    dst.fill_rect(Rect::new(0, 0, 300, 100), 0x000000);
    src.blit_to(dst.hdc(), 10, 5, Rect::new(0, 0, 120, 40))
        .expect("blit");
    assert_eq!(px(&dst, 14, 20), px(&src, 4, 15), "blit moved pixels");
    assert_eq!(px(&dst, 5, 5), 0x000000, "outside the blit stays black");

    // set_options: metrics and pixel_size_for follow the new size.
    let opts = RenderOptions {
        font_size_pt: 12.0,
        ..Default::default()
    };
    let mut r = Renderer::new(&opts).expect("renderer");
    let cell12 = r.cell_size();
    let mut opts14 = opts.clone();
    opts14.font_size_pt = 14.0;
    r.set_options(&opts14).expect("set_options 14pt");
    let cell14 = r.cell_size();
    assert!(cell14.1 > cell12.1, "14pt cells are taller than 12pt");
    let (pw, ph) = r.pixel_size_for(10, 5);
    assert_eq!(pw, cell14.0 * 10);
    assert_eq!(ph, cell14.1 * 5);

    // set_options with a bogus family fails and keeps the old options.
    let mut bad = opts.clone();
    bad.font_family = "Definitely Not A Font 123".to_string();
    assert!(r.set_options(&bad).is_err(), "unknown family errors out");
    assert_eq!(
        r.cell_size(),
        cell14,
        "old metrics survive a failed set_options"
    );
    assert_eq!(r.options().font_family, "Consolas");

    // Over-sized buffers fail cleanly and report via take_error.
    let (cols, rows) = r.resize_pixels(100_000, 100_000);
    assert_eq!((cols, rows), (0, 0), "huge DIB fails");
    assert!(r.take_error().is_some());
    assert!(r.take_error().is_none(), "error is consumed");

    // Still usable after the failed resize (old surface kept).
    let (w2, h2) = r.pixel_size_for(10, 5);
    let (cols, rows) = r.resize_pixels(w2, h2);
    assert_eq!((cols, rows), (10, 5));
    let mut screen = Screen::new(10, 5);
    screen.put_line(0, "ok", Color::indexed(2), Color::DEFAULT, Attrs::EMPTY);
    frame(&mut r, &mut screen, &view());
}

// ---- benchmarks ------------------------------------------------------------

fn mixed_screen(cols: u16, rows: u16) -> Screen {
    let mut screen = Screen::new(cols, rows);
    let mut rng: u32 = 0x1234_5678;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        rng
    };
    let chars = ['a', 'b', 'x', '9', '#', '中', 'é'];
    for row in 0..rows {
        let mut col = 0u16;
        while col < cols {
            let len = (next() % 6 + 2) as u16;
            let len = len.min(cols - col);
            let fg = Color::indexed((next() % 7 + 1) as u8);
            let bg = if next() % 5 == 0 {
                Color::indexed((next() % 8) as u8)
            } else {
                Color::DEFAULT
            };
            let mut attrs = Attrs::EMPTY;
            if next() % 3 == 0 {
                attrs = attrs.union(Attrs::BOLD);
            }
            if next() % 7 == 0 {
                attrs = attrs.union(Attrs::UNDERLINE);
            }
            if next() % 11 == 0 {
                attrs = attrs.union(Attrs::ITALIC);
            }
            let text: String = (0..len)
                .map(|_| chars[(next() as usize) % chars.len()])
                .collect();
            screen.put(row, col, &text, fg, bg, attrs);
            col += len;
        }
    }
    screen
}

/// A screen that looks like `ls --color` output: coloured directory/file
/// names separated by default-styled gaps (2-3 runs per entry).
fn ls_like_screen(cols: u16, rows: u16) -> Screen {
    let mut screen = Screen::new(cols, rows);
    let names = [
        ("src", 2u8, Attrs::BOLD),
        ("target", 2, Attrs::EMPTY),
        ("Cargo.toml", 7, Attrs::EMPTY),
        ("README.md", 7, Attrs::EMPTY),
        ("turtle-tty.exe", 1, Attrs::EMPTY),
        ("notes.txt", 7, Attrs::EMPTY),
        ("中文目录", 2, Attrs::BOLD),
        ("picture.png", 5, Attrs::EMPTY),
        ("main.rs", 6, Attrs::BOLD),
        ("theme.toml", 7, Attrs::EMPTY),
        ("lib/", 2, Attrs::BOLD),
        ("logs", 7, Attrs::EMPTY),
    ];
    for row in 0..rows {
        let mut col = 0u16;
        let mut k = 0usize;
        while col < cols {
            let (name, color, attrs) = names[(row as usize * 7 + k) % names.len()];
            let cells: u16 = name
                .chars()
                .map(|c| {
                    if (0x1100u32..0x3000).contains(&(c as u32)) || c as u32 >= 0xFF00 {
                        2
                    } else {
                        1
                    }
                })
                .sum();
            let width = (cells + 2).min(cols - col);
            screen.put(row, col, name, Color::indexed(color), Color::DEFAULT, attrs);
            col += width;
            if col < cols {
                let gap = 2u16.min(cols - col);
                screen.put(
                    row,
                    col,
                    &" ".repeat(gap as usize),
                    Color::DEFAULT,
                    Color::DEFAULT,
                    Attrs::EMPTY,
                );
                col += gap;
            }
            k += 1;
        }
    }
    screen
}

fn bench(name: &str, iters: u32, mut f: impl FnMut()) {
    let t = std::time::Instant::now();
    for _ in 0..iters {
        f();
    }
    let total = t.elapsed();
    println!(
        "{name}: {} frames, {:.0} us/frame",
        iters,
        total.as_secs_f64() / f64::from(iters) * 1e6
    );
}

#[test]
#[ignore]
fn benchmarks() {
    let (cols, rows) = (200u16, 50u16);
    // Benchmarks use the default quality (ClearType), like the app would.
    let mut opts = RenderOptions {
        fallback_fonts: vec!["Microsoft YaHei UI".to_string()],
        ..Default::default()
    };
    if let Ok(pt) = std::env::var("TURTLE_TTY_BENCH_PT") {
        opts.font_size_pt = pt.parse().expect("numeric benchmark point size");
    }

    let mut r = Renderer::new(&opts).expect("renderer");
    r.set_palette(&test_palette());
    let (w, h) = r.pixel_size_for(cols, rows);
    r.resize_pixels(w, h);
    let v = view();

    let mut ls = ls_like_screen(cols, rows);
    let start = std::time::Instant::now();
    frame(&mut r, &mut ls, &v);
    println!("first ls-like frame: {} us", start.elapsed().as_micros());
    let ls_runs = {
        r.invalidate();
        let n0 = r.runs_drawn();
        let _ = r.render(&mut ls, &v);
        r.runs_drawn() - n0
    };
    bench(
        &format!("full repaint 200x50 ls-like ({ls_runs} runs)"),
        100,
        || {
            r.invalidate();
            let _ = r.render(&mut ls, &v);
        },
    );

    let mut screen = mixed_screen(cols, rows);
    let start = std::time::Instant::now();
    let _ = frame(&mut r, &mut screen, &v);
    println!("first dense TUI frame: {} us", start.elapsed().as_micros());
    let mixed_runs = {
        r.invalidate();
        let n0 = r.runs_drawn();
        let _ = r.render(&mut screen, &v);
        r.runs_drawn() - n0
    };
    bench(
        &format!("full repaint 200x50 worst-case TUI ({mixed_runs} runs)"),
        100,
        || {
            r.invalidate();
            let _ = r.render(&mut screen, &v);
        },
    );

    // New numbers on every frame prevent an all-identical workload from
    // hiding the cost of frequently changing data.
    let mut n = 0;
    bench("changing numbers in 50 dense rows", 100, || {
        for row in 0..rows {
            let number = format!("{n:08}");
            ls.put(
                row,
                0,
                &number,
                Color::indexed(3),
                Color::DEFAULT,
                Attrs::EMPTY,
            );
            n += 1;
        }
        let _ = r.render(&mut ls, &v);
    });
    println!("{} cached runs out of {}", r.cached_runs(), r.runs_drawn());

    // Vary every group of digits. Exercise scrolling logs or a process
    // monitor rather than only redrawing the exact same strings.
    let mut dynamic = Screen::new(cols, rows);
    let mut rng: u32 = 0x1278_94ab;
    bench("all-new coloured numbers (1250 fields)", 20, || {
        for row in 0..rows {
            for field in 0..cols / 8 {
                rng ^= rng << 13;
                rng ^= rng >> 17;
                rng ^= rng << 5;
                let text = format!("{rng:08x}");
                dynamic.put(
                    row,
                    field * 8,
                    &text,
                    Color::indexed((field % 6 + 1) as u8),
                    Color::DEFAULT,
                    Attrs::EMPTY,
                );
            }
        }
        let _ = r.render(&mut dynamic, &v);
    });

    println!("{} glyph atlas runs", r.atlas_hits());
    // 10 changed rows per frame (like output trickling into a few lines).
    let variants = [
        ("changed alpha beta gamma", Color::indexed(1), Attrs::EMPTY),
        ("changed delta epsilon", Color::indexed(2), Attrs::BOLD),
        (
            "changed zeta eta theta",
            Color::indexed(3),
            Attrs::UNDERLINE,
        ),
        (
            "49,8 Millions of tokens/sec",
            Color::indexed(6),
            Attrs::EMPTY,
        ),
    ];
    let mut i = 0u32;
    bench("10 changed rows", 200, || {
        for k in 0..10u32 {
            let (text, fg, attrs) = variants[(i + k) as usize % variants.len()];
            screen.put_line(((i + k) as u16) % rows, text, fg, Color::DEFAULT, attrs);
        }
        i = i.wrapping_add(1);
        let _ = r.render(&mut screen, &v);
    });
    let _ = frame(&mut r, &mut screen, &v); // resync stamps

    // 3-line scroll frames on a real terminal: three fresh lines feed the
    // vt each frame, `take_frame_info` reports delta = 3, and the renderer
    // takes the scroll path (blit + repaint of the 3 new bottom rows).
    let mut vt = turtle_tty_vt::Terminal::new(cols, rows, 1000);
    let lines: Vec<String> = make_rows("L", rows as usize)
        .into_iter()
        .map(|(t, _, _, _)| t)
        .collect();
    {
        let mut replies = Vec::new();
        let body: String = lines.iter().map(|l| format!("{l}\r\n")).collect();
        vt.feed(body.as_bytes(), &mut replies);
    }
    r.invalidate();
    let _ = r.render(vt.screen_mut(), &v); // resync stamps
    let mut n = 0u32;
    bench("3-line scroll (real vt scroll path)", 200, || {
        let mut replies = Vec::new();
        let body: String = (0..3)
            .map(|k| format!("scroll tail {n} {k}: the quick brown fox\r\n"))
            .collect();
        vt.feed(body.as_bytes(), &mut replies);
        n += 1;
        let _ = r.render(vt.screen_mut(), &v);
    });
}

#[test]
#[ignore]
fn bench_phases() {
    // Diagnostic: splits a full-frame cost into the blank-screen floor
    // (hash + fills), single-run-per-row text, and many-run text.
    let (cols, rows) = (200u16, 50u16);
    let mut r = make_renderer(&[], 12.0, (0, 0));
    let (w, h) = r.pixel_size_for(cols, rows);
    r.resize_pixels(w, h);
    let v = view();

    let mut blank = Screen::new(cols, rows);
    frame(&mut r, &mut blank, &v);
    let t = std::time::Instant::now();
    for _ in 0..200 {
        r.invalidate();
        let _ = r.render(&mut blank, &v);
    }
    println!(
        "blank 200x50 frame: {:.0} us/frame",
        t.elapsed().as_secs_f64() / 200.0 * 1e6
    );

    let mut plain = Screen::new(cols, rows);
    for i in 0..rows {
        plain.put_line(
            i,
            &"abcdefghij".repeat(20),
            Color::DEFAULT,
            Color::DEFAULT,
            Attrs::EMPTY,
        );
    }
    frame(&mut r, &mut plain, &v);
    let t = std::time::Instant::now();
    for _ in 0..100 {
        r.invalidate();
        let _ = r.render(&mut plain, &v);
    }
    println!(
        "plain text 200x50 (50 long runs): {:.0} us/frame",
        t.elapsed().as_secs_f64() / 100.0 * 1e6
    );
}

// ---- decoration styles -----------------------------------------------------

#[test]
fn decoration_styles_paint_lines() {
    let mut r = make_renderer(&[], 12.0, (0, 0));
    let mut screen = Screen::new(20, 6);
    let styles = [
        (Attrs::UNDERLINE, "single"),
        (Attrs::DOUBLE_UNDERLINE, "double"),
        (Attrs::DOTTED_UNDERLINE, "dotted"),
        (Attrs::DASHED_UNDERLINE, "dashed"),
        (Attrs::CURLY_UNDERLINE, "curly"),
    ];
    for (row, (attr, _)) in styles.iter().enumerate() {
        screen.put_line(
            row as u16,
            "MMMM",
            Color::rgb(0xF0, 0xF0, 0x00),
            Color::DEFAULT,
            *attr,
        );
    }
    screen.put_line(
        5,
        "MMMM",
        Color::rgb(0xF0, 0xF0, 0x00),
        Color::DEFAULT,
        Attrs::OVERLINE.union(Attrs::STRIKE),
    );
    let (w, h) = r.pixel_size_for(20, 6);
    r.resize_pixels(w, h);
    frame(&mut r, &mut screen, &view());
    let fg = 0xF0F000;
    let (cw, ch) = r.cell_size();
    for (row, (attr, name)) in styles.iter().enumerate() {
        // Underlines sit at ~80% of the cell height, below the glyph core.
        let band = Rect::new(
            r.options().pad_x,
            r.options().pad_y + (row as i32) * ch + (ch * 3) / 4,
            r.options().pad_x + 4 * cw,
            r.options().pad_y + (row as i32 + 1) * ch,
        );
        let n = count_pixels(r.backbuffer(), band, |c| c == fg);
        assert!(n > 0, "{name} underline paints pixels in the fg colour");
        // The lower half of the glyph core band (40-70%) is fully inked by 'M'.
        let _ = attr;
    }
    // Overline: a line at the very top of row 5; strike: at ~45%.
    let top = Rect::new(
        r.options().pad_x,
        r.options().pad_y + 5 * ch,
        r.options().pad_x + 4 * cw,
        r.options().pad_y + 5 * ch + 2,
    );
    assert!(
        count_pixels(r.backbuffer(), top, |c| c == fg) > 0,
        "overline paints at the top"
    );
    let mid = Rect::new(
        r.options().pad_x,
        r.options().pad_y + 5 * ch + (ch * 2) / 5,
        r.options().pad_x + 4 * cw,
        r.options().pad_y + 5 * ch + (ch * 3) / 5,
    );
    assert!(
        count_pixels(r.backbuffer(), mid, |c| c == fg) > 0,
        "strike paints mid-cell"
    );
}

#[test]
fn cached_spans_preserve_gdi_pixels_and_scroll_position() {
    let mut r = make_renderer(&["Microsoft YaHei UI"], 12.0, (3, 4));
    let (w, h) = r.pixel_size_for(64, 8);
    r.resize_pixels(w, h);
    let mut vt = turtle_tty_vt::Terminal::new(64, 8, 128);
    let mut replies = vec![];
    for n in 0..20 {
        let line = format!("{n:02} \x1b[32m中文\x1b[0;3m italic\x1b[0;4m under\x1b[0m\r\n");
        vt.feed(line.as_bytes(), &mut replies);
    }
    frame(&mut r, vt.screen_mut(), &view());
    let original = r.backbuffer().pixels().to_vec();
    let hits = r.cached_runs();
    r.invalidate();
    frame(&mut r, vt.screen_mut(), &view());
    assert!(r.cached_runs() > hits);
    assert!(
        original == r.backbuffer().pixels(),
        "cached span differs from first paint"
    );
    for n in [-3, -2, 1, 4] {
        vt.screen_mut().scroll_lines(n);
        frame(&mut r, vt.screen_mut(), &view());
        let mut reference = make_renderer(&["Microsoft YaHei UI"], 12.0, (3, 4));
        reference.resize_pixels(w, h);
        frame(&mut reference, vt.screen_mut(), &view());
        assert!(
            reference.backbuffer().pixels() == r.backbuffer().pixels(),
            "stale scrollback after {n}"
        );
    }
}

#[test]
fn combining_mark_alone_dirties_the_row() {
    let mut r = make_renderer(&[], 12.0, (0, 0));
    let mut vt = turtle_tty_vt::Terminal::new(8, 3, 8);
    let (w, h) = r.pixel_size_for(8, 3);
    r.resize_pixels(w, h);
    vt.feed(b"e", &mut vec![]);
    frame(&mut r, vt.screen_mut(), &view());
    vt.feed("\u{301}".as_bytes(), &mut vec![]);
    assert!(r.render(vt.screen_mut(), &view()).unwrap().is_some());
}

#[test]
fn clear_type_batches_match_native_rows_including_wide_and_styled_text() {
    for pt in [10., 11., 12., 14., 16.] {
        let options = RenderOptions {
            font_size_pt: pt,
            ..Default::default()
        };
        let mut grouped = Renderer::new(&options).unwrap();
        let mut native = Renderer::new(&options).unwrap();
        let mut screen = mixed_screen(128, 16);
        let mut one_row = Screen::new(128, 1);
        let (w, h) = grouped.pixel_size_for(128, 16);
        grouped.resize_pixels(w, h);
        native.resize_pixels(w, h / 16);
        frame(&mut grouped, &mut screen, &view());
        for y in 0..16 {
            *one_row.live_line_mut(0).unwrap() = screen.visible_line(y).clone();
            frame(&mut native, &mut one_row, &view());
            let expected = native.backbuffer().pixels();
            let offset = y as usize * expected.len();
            let got = &grouped.backbuffer().pixels()[offset..offset + expected.len()];
            if let Some(i) = expected.iter().zip(got).position(|(a, b)| a != b) {
                let col = i / 4 % w as usize / grouped.cell_size().0 as usize;
                panic!("size {pt}, row {y}, col {col}, cell {:?}, at pixel {} row {}: {} vs {}, neighbours {:?}",screen.visible_line(y).get(col as u16), i/4%w as usize, i/4/w as usize,got[i],expected[i],&screen.visible_line(y).cells()[col.saturating_sub(2)..(col+3).min(128)]);
            }
        }
    }
}

#[test]
fn changing_coloured_digits_and_punctuation_match_native_pixels() {
    for quality in [
        TextQuality::ClearType,
        TextQuality::Aliased,
        TextQuality::Grayscale,
    ] {
        for pt in [11., 12.] {
            let options = RenderOptions {
                quality,
                font_size_pt: pt,
                ..Default::default()
            };
            let mut optimized = Renderer::new(&options).unwrap();
            let mut direct = Renderer::new(&options).unwrap();
            let (w, h) = optimized.pixel_size_for(48, 16);
            optimized.resize_pixels(w, h);
            direct.resize_pixels(w, h / 16);
            optimized.set_palette(&test_palette());
            let mut screen = Screen::new(48, 16);
            let mut one_row = Screen::new(48, 1);
            let mut rng = 123_u32;
            for n in 0..12 {
                for row in 0..16 {
                    for field in 0..6 {
                        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                        let text = if n < 5 {
                            format!("{rng:08x}")
                        } else {
                            (0..8)
                                .map(|j| (32 + ((rng >> (j * 3)) % 95) as u8) as char)
                                .collect()
                        };
                        screen.put(
                            row,
                            field * 8,
                            &text,
                            Color::indexed((field % 3 + 1) as u8),
                            Color::DEFAULT,
                            Attrs::EMPTY,
                        );
                    }
                }
                frame(&mut optimized, &mut screen, &view());
                for row in 0..16 {
                    *one_row.live_line_mut(0).unwrap() = screen.visible_line(row).clone();
                    // Compare against the same text rendered as a fresh
                    // span (one row with no cross-row batching).
                    let mut p = test_palette();
                    p.generation = (row + 1).into();
                    direct.set_palette(&p);
                    frame(&mut direct, &mut one_row, &view());
                    let expected = direct.backbuffer().pixels();
                    let offset = row as usize * expected.len();
                    let got = &optimized.backbuffer().pixels()[offset..offset + expected.len()];
                    if let Some(i) = expected.iter().zip(got).position(|(a, b)| a != b) {
                        panic!(
                            "{quality:?} {pt} pt row {row} frame {n} x {} y {}: {} vs {}",
                            i / 4 % w as usize,
                            i / 4 / w as usize,
                            got[i],
                            expected[i]
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn async_image_invalidates_a_blank_row_and_erase_restores_it() {
    let mut r = make_renderer(&[], 11.0, (0, 0));
    let (cw, ch) = r.cell_size();
    r.resize_pixels(cw * 10, ch * 5);
    let mut t = turtle_tty_vt::Terminal::new(10, 5, 0);
    t.set_cell_pixel_size(cw as u16, ch as u16);
    t.set_images_enabled(true);
    t.feed(b"\x1b]1337;File=inline=1;width=4:iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC\x07", &mut vec![]);
    let turtle_tty_vt::Event::Image { id, bytes } = t.drain_events().pop().unwrap() else {
        panic!()
    };
    r.render(t.screen_mut(), &view()).unwrap();
    assert_eq!(px(r.backbuffer(), 0, 0), 0x101020);
    t.screen_mut()
        .complete_image(id, Some(turtle_tty_image::decode(&bytes).unwrap()));
    assert!(r.render(t.screen_mut(), &view()).unwrap().is_some());
    assert_eq!(px(r.backbuffer(), 0, 0), 0xff0000);
    assert!(r.render(t.screen_mut(), &view()).unwrap().is_none());
    t.feed(b"\x1b[2J", &mut vec![]);
    assert!(r.render(t.screen_mut(), &view()).unwrap().is_some());
    assert_eq!(px(r.backbuffer(), 0, 0), 0x101020);
}

#[test]
fn kitty_preview_scales_to_the_requested_rectangle_and_leaves_no_ghosts() {
    let mut r = make_renderer(&[], 11.0, (0, 0));
    let (cw, ch) = r.cell_size();
    r.resize_pixels(cw * 10, ch * 5);
    let mut t = turtle_tty_vt::Terminal::new(10, 5, 0);
    t.set_cell_pixel_size(cw as u16, ch as u16);
    t.set_images_enabled(true);
    t.feed(concat!(
        "\x1b[2;2H\x1b_Ga=T,t=d,f=100,c=2,r=3,i=7,q=2,C=1;",
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC\x1b\\"
    ).as_bytes(), &mut vec![]);
    let turtle_tty_vt::Event::Image { id, bytes } = t.drain_events().pop().unwrap() else {
        panic!()
    };
    t.screen_mut()
        .complete_image(id, Some(turtle_tty_image::decode(&bytes).unwrap()));
    r.render(t.screen_mut(), &view()).unwrap();
    assert_eq!(px(r.backbuffer(), 3 * cw - 1, 4 * ch - 1), 0xff0000);
    assert_eq!(px(r.backbuffer(), 3 * cw, 4 * ch - 1), 0x101020);
    assert_eq!(px(r.backbuffer(), cw, 4 * ch), 0x101020);
    t.feed(
        b"\x1b[2;6H\x1b_Ga=d,d=i,i=7,q=2;\x1b\\\x1b_Ga=p,i=7,c=2,r=3,C=1,q=2;\x1b\\",
        &mut vec![],
    );
    r.render(t.screen_mut(), &view()).unwrap();
    assert_eq!(px(r.backbuffer(), cw, ch), 0x101020);
    assert_eq!(px(r.backbuffer(), 5 * cw, ch), 0xff0000);
    t.feed(b"\x1b_Ga=d,d=I,i=7,q=2;\x1b\\", &mut vec![]);
    r.render(t.screen_mut(), &view()).unwrap();
    assert_eq!(px(r.backbuffer(), 5 * cw, ch), 0x101020);
}
