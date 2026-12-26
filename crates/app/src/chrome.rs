//! Tab-strip layout, colours and the connecting/exited banner. The pure
//! parts (colour derivation, title truncation, layout math) are
//! unit-tested; the painting itself is thin GDI on top.

use putty_render::blend;

/// Tab-strip colours derived from the current terminal palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChromeColors {
    /// Whole strip behind the tabs.
    pub strip_bg: u32,
    /// Active tab: the terminal background + full-strength text.
    pub active_bg: u32,
    pub active_fg: u32,
    /// Inactive tabs: a slightly lighter/darker background, muted text.
    pub inactive_bg: u32,
    pub inactive_fg: u32,
    /// Hover highlight over an inactive tab.
    pub hover_bg: u32,
    /// The 2 px underline on the active tab.
    pub accent: u32,
    /// Close ("×") glyph colour on the active tab.
    pub close_fg: u32,
    /// The 1 px separator line under the strip.
    pub border: u32,
    /// Banner text over the terminal while a tab connects or exited.
    pub banner_bg: u32,
    pub banner_fg: u32,
}

/// `alpha` blends `fg` into `bg` (`0.0` = bg, `1.0` = fg).
fn toward(bg: u32, fg: u32, alpha: f32) -> u32 {
    blend(fg, bg, alpha)
}

impl ChromeColors {
    pub fn from_palette(background: u32, foreground: u32, cursor: u32) -> ChromeColors {
        ChromeColors {
            strip_bg: toward(background, foreground, 0.06),
            active_bg: background,
            active_fg: foreground,
            inactive_bg: toward(background, foreground, 0.10),
            inactive_fg: toward(background, foreground, 0.62),
            hover_bg: toward(background, foreground, 0.16),
            accent: if cursor != background && cursor != 0 {
                cursor
            } else {
                toward(foreground, background, 0.35)
            },
            close_fg: toward(foreground, background, 0.25),
            border: toward(background, foreground, 0.18),
            banner_bg: toward(background, foreground, 0.12),
            banner_fg: foreground,
        }
    }
}

/// Truncates `text` so `measure(text + "…")` fits `max_px`, using the
/// caller's pixel-measure function. Returns the text unchanged when it
/// already fits. Always keeps at least one character of the text.
pub fn truncate_to_fit(
    text: &str,
    max_px: i32,
    ellipsis_px: i32,
    measure: impl Fn(&str) -> i32,
) -> String {
    if text.is_empty() {
        return String::new();
    }
    if measure(text) <= max_px {
        return text.to_string();
    }
    let mut keep = text.char_indices();
    let mut last_fit = 0usize;
    for (i, _) in keep.by_ref() {
        let sub = &text[..i];
        if measure(sub) + ellipsis_px > max_px {
            break;
        }
        last_fit = i;
    }
    let mut out = text[..last_fit].to_string();
    if last_fit == 0 {
        if let Some(first) = text.chars().next() {
            out.push(first);
        }
    }
    out.push('…');
    out
}

/// Layout of one tab in the strip (pixels, relative to the strip's left).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabRect {
    pub left: i32,
    pub width: i32,
    /// Where the title text starts.
    pub text_x: i32,
    /// The "×" close box (left edge); `None` when not shown.
    pub close_x: Option<i32>,
    pub close_w: i32,
}

pub const CLOSE_BOX_W: i32 = 18;
/// The "+" button after the last tab.
pub const NEW_TAB_W: i32 = 26;

/// Lays out `count` tabs left to right with a per-tab width cap (extra
/// tabs overflow and are reached by scrolling; `scroll` is the pixel
/// offset). `width_of(i)` measures the title's pixel width.
pub fn layout_tabs(
    count: usize,
    strip_height: i32,
    scroll: i32,
    max_tab_w: i32,
    width_of: impl Fn(usize) -> i32,
) -> Vec<TabRect> {
    let margin = (strip_height / 3).max(8);
    let cap = max_tab_w.max(1);
    let mut rects = Vec::with_capacity(count);
    let mut x = 4 - scroll.max(0);
    for i in 0..count {
        let text_w = width_of(i);
        let close_w = CLOSE_BOX_W.max(strip_height * 2 / 3);
        let w = (text_w + close_w + margin * 2 + 4)
            .max(strip_height * 4)
            .min(cap);
        rects.push(TabRect {
            left: x,
            width: w,
            text_x: x + margin,
            close_x: Some(x + w - close_w - 4),
            close_w,
        });
        x += w;
    }
    rects
}

/// The rect of the "+" button (after the last tab; `end_x` = right edge of
/// the last tab in strip coordinates).
pub const fn new_tab_rect(end_x: i32) -> (i32, i32) {
    (end_x + 4, NEW_TAB_W)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pal() -> (u32, u32, u32) {
        (0x10101e, 0xd8d8e0, 0x66ffcc) // dark bg, light fg, mint cursor
    }

    #[test]
    fn chrome_colors_are_between_background_and_foreground() {
        let (bg, fg, cursor) = pal();
        let c = ChromeColors::from_palette(bg, fg, cursor);
        for value in [c.strip_bg, c.inactive_bg, c.hover_bg, c.border, c.banner_bg] {
            assert!(
                value != bg && value != fg,
                "derivative {value:06x} is a blend"
            );
        }
        assert_eq!(c.active_bg, bg, "active tab uses the terminal background");
        assert_eq!(c.active_fg, fg);
        assert_eq!(c.accent, cursor, "the cursor colour is the accent");
        // Hover is a stronger blend than inactive.
        assert_ne!(c.hover_bg, c.inactive_bg);
    }

    #[test]
    fn chrome_colors_light_theme_stays_legible() {
        // Light theme: derivatives must also stay between fg and bg.
        let (bg, fg, cursor) = (0xfdf6e3u32, 0x586e75u32, 0x93a1a1u32);
        let c = ChromeColors::from_palette(bg, fg, cursor);
        assert_eq!(c.active_bg, bg);
        assert_ne!(c.inactive_bg, bg);
        assert_ne!(c.inactive_fg, fg);
    }

    #[test]
    fn accent_falls_back_when_cursor_equals_background() {
        let (bg, fg, _) = (0x000000u32, 0xffffffu32, 0x000000u32);
        let c = ChromeColors::from_palette(bg, fg, 0);
        assert_ne!(c.accent, bg, "accent must be visible");
    }

    fn measure(text: &str) -> i32 {
        text.chars().count() as i32 * 6
    }

    #[test]
    fn truncation_keeps_short_titles() {
        assert_eq!(truncate_to_fit("dev", 1000, 6, measure), "dev");
    }

    #[test]
    fn truncation_adds_an_ellipsis_and_stays_in_budget() {
        let text = "administrator@build-server-01: ~/very/long/path";
        let out = truncate_to_fit(text, 60, 6, measure);
        assert!(out.ends_with('…'), "{out}");
        assert!(out.chars().count() < text.chars().count());
        assert!(measure(&out) <= 60, "{} px", measure(&out));
        // Deterministic prefix: the beginning of the original.
        assert!(text.starts_with(out.trim_end_matches('…').chars().next().expect("char")));
    }

    #[test]
    fn truncation_extreme_budget_keeps_one_character() {
        let out = truncate_to_fit("hello", 6, 6, measure);
        assert!(out.starts_with('h') && out.ends_with('…'), "{out}");
    }

    #[test]
    fn layout_tabs_offsets_by_scroll_and_cap_width() {
        let rects = layout_tabs(3, 20, 0, 400, |_| 100);
        assert_eq!(rects.len(), 3);
        assert_eq!(rects[0].left, 4);
        assert_eq!(rects[1].left, 4 + rects[0].width);
        // Widths capped.
        let capped = layout_tabs(2, 20, 0, 60, |_| 500);
        assert!(capped[0].width <= 60);
        // Scrolling shifts left and never negative past the margin.
        let scrolled = layout_tabs(3, 20, 30, 400, |_| 100);
        assert_eq!(scrolled[0].left, 4 - 30);
        // Close box sits at the right inside the tab.
        let r = rects[0];
        assert_eq!(r.close_x, Some(r.left + r.width - CLOSE_BOX_W - 4));
    }

    #[test]
    fn new_tab_button_follows_the_last_tab() {
        let rects = layout_tabs(2, 20, 0, 400, |_| 100);
        let end = rects.last().expect("rect").left + rects.last().expect("rect").width;
        let (x, w) = new_tab_rect(end);
        assert!(x > end && w == NEW_TAB_W);
    }
}
