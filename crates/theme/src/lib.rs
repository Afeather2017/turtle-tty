//! turtle-tty-theme — colour themes and the resolved palette the renderer draws with.
//!
//! A [`Theme`] is the stored form (TOML file, built-in, or imported from
//! Konsole `.colorscheme` / Windows Terminal JSON). [`Palette::from_theme`]
//! resolves it to plain `0x00RRGGBB` values with the xterm defaults filling
//! every missing palette slot; live changes (OSC 4/10/11) are applied with
//! [`Palette::set_slot`] and friends, and tracked by [`Palette::generation`].
//!
//! * [`math`] — WCAG contrast maths used here and by the renderer.
//! * [`ThemeLibrary`] — built-in themes plus the user's theme directory.

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::indexing_slicing,
    reason = "Color math and palette lookup use packed RGB channels and 8-bit slot numbers."
)]

pub mod konsole;
pub mod library;
pub mod math;
pub mod wtjson;

pub use library::{ImportError, ThemeLibrary, DEFAULT_THEME_NAME};
pub use math::{adjust_for_contrast, blend, contrast_ratio, relative_luminance};

pub use turtle_tty_model::Color;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Error returned by every theme parser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThemeError {
    /// Invalid or unreadable TOML.
    Toml(String),
    /// Invalid or unreadable JSON.
    Json(String),
    /// Malformed KDE `.colorscheme` file.
    Konsole(String),
    /// Malformed Windows Terminal scheme JSON (a specific scheme entry).
    WindowsTerminal(String),
}

impl std::fmt::Display for ThemeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ThemeError::Toml(m) => write!(f, "invalid theme TOML: {m}"),
            ThemeError::Json(m) => write!(f, "invalid theme JSON: {m}"),
            ThemeError::Konsole(m) => write!(f, "invalid Konsole colorscheme: {m}"),
            ThemeError::WindowsTerminal(m) => write!(f, "invalid Windows Terminal scheme: {m}"),
        }
    }
}

impl std::error::Error for ThemeError {}

/// A theme as stored in TOML (one file per theme in the user's theme
/// directory) or embedded as a built-in. Unspecified colours fall back to
/// the values given by [`Theme::default`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Theme {
    /// Display name. Defaults to the file stem of the theme file.
    pub name: String,
    /// Attribution, shown by `turtle-tty theme show`.
    pub author: Option<String>,
    /// Where the palette comes from, e.g. "KDE Breeze", "https://draculatheme.com".
    pub source: Option<String>,
    pub background: Color,
    pub foreground: Color,
    /// Cursor colour; `None` uses the foreground.
    pub cursor: Option<Color>,
    /// Colour of the text under a block cursor; `None` uses the background.
    pub cursor_text: Option<Color>,
    /// Selection highlight; `None` blends the foreground into the background.
    pub selection_background: Option<Color>,
    /// Text colour inside the selection; `None` keeps the text colour.
    pub selection_foreground: Option<Color>,
    /// Palette slots 0–15 (black, red, green, yellow, blue, magenta, cyan,
    /// white, then the bright variants). Missing entries use the xterm defaults.
    pub ansi: Vec<Color>,
    /// Extra palette slots 16–255.
    pub palette: BTreeMap<u8, Color>,
    /// Minimum contrast ratio (WCAG) enforced between text and background.
    /// `1.0` disables it. A mild value such as `1.5` fixes "invisible" text
    /// without visibly changing a palette.
    pub minimum_contrast: f32,
}

impl Default for Theme {
    fn default() -> Theme {
        Theme {
            name: String::new(),
            author: None,
            source: None,
            background: Color::rgb(0x00, 0x00, 0x00),
            foreground: Color::rgb(0xFF, 0xFF, 0xFF),
            cursor: None,
            cursor_text: None,
            selection_background: None,
            selection_foreground: None,
            ansi: Vec::new(),
            palette: BTreeMap::new(),
            minimum_contrast: 1.0,
        }
    }
}

impl Theme {
    /// Parses a theme from TOML text (the format [`Theme::to_toml`] writes).
    pub fn from_toml_str(text: &str) -> Result<Theme, ThemeError> {
        // NOTE: unknown keys are deliberately ignored (forward compatibility).
        toml::from_str(text).map_err(|e| ThemeError::Toml(e.to_string()))
    }

    /// Parses a KDE Konsole `.colorscheme` file (INI-style `[Section]`
    /// plus `Key=Value` lines).
    ///
    /// Recognised sections: `[General]` (`Description` becomes the name),
    /// `[Background]`, `[Foreground]`, `[Color0]`…`[Color7]` and their
    /// `Intense` variants (slots 8–15). Values are `r,g,b` or `#rrggbb`.
    /// `*Faint`/`*Intense` variants of background/foreground have no place
    /// in the schema and are ignored. Konsole files carry no contrast
    /// setting, so the application's recommended
    /// [`DEFAULT_MINIMUM_CONTRAST`] is applied.
    pub fn parse_konsole(text: &str) -> Result<Theme, ThemeError> {
        konsole::parse(text)
    }

    /// Parses Windows Terminal scheme JSON and returns one [`Theme`] per
    /// entry of the `"schemes"` array. A single scheme object (no
    /// `"schemes"` wrapper) is also accepted. Unknown keys are ignored;
    /// `purple` fills the magenta slot.
    pub fn parse_windows_terminal_json(text: &str) -> Result<Vec<Theme>, ThemeError> {
        wtjson::parse(text)
    }

    /// Renders the theme as TOML with a stable key order and a `#` header
    /// comment carrying the attribution. `Theme::from_toml_str(to_toml(t))`
    /// always equals `t`.
    pub fn to_toml(&self) -> String {
        to_toml_string(self)
    }
}

/// Minimum contrast applied to formats that carry no contrast setting of
/// their own (Konsole, Windows Terminal imports).
pub const DEFAULT_MINIMUM_CONTRAST: f32 = 1.5;

/// Like [`Color::parse`], but also accepts decimal `r,g,b` triples written
/// without spaces (`35,38,39`, the Konsole style). `Color::parse`
/// alone misreads that form as an 8-digit hex string.
pub fn parse_color_relaxed(text: &str) -> Option<Color> {
    if let Some(c) = Color::parse(text) {
        return Some(c);
    }
    let t = text.trim();
    let mut parts = t.split(',');
    let r = parts.next()?.trim().parse::<u8>().ok()?;
    let g = parts.next()?.trim().parse::<u8>().ok()?;
    let b = parts.next()?.trim().parse::<u8>().ok()?;
    parts.next().is_none().then_some(Color::rgb(r, g, b))
}

/// Escapes a string as a TOML basic string body (without the quotes).
fn escape_toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // DEL is also forbidden unescaped in TOML basic strings.
            '\u{7f}' => out.push_str("\\u007F"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Formats a float so it always keeps a fractional part (TOML floats).
fn format_float(v: f32) -> String {
    let s = format!("{v}");
    if s.contains('.') || s.contains('e') || s.contains("inf") || s.contains("NaN") {
        s
    } else {
        format!("{s}.0")
    }
}

fn to_toml_string(theme: &Theme) -> String {
    let mut out = String::new();
    out.push_str("# turtle-tty theme\n");
    if let Some(author) = &theme.author {
        out.push_str(&format!("# author = {}\n", escape_toml_string(author)));
    }
    if let Some(source) = &theme.source {
        out.push_str(&format!("# source = {}\n", escape_toml_string(source)));
    }
    out.push('\n');

    let quoted = |s: &str| format!("\"{}\"", escape_toml_string(s));

    let mut emit = |key: &str, value: String| out.push_str(&format!("{key} = {value}\n"));
    emit("name", quoted(&theme.name));
    if let Some(author) = &theme.author {
        emit("author", quoted(author));
    }
    if let Some(source) = &theme.source {
        emit("source", quoted(source));
    }
    emit("background", quoted(&theme.background.to_string()));
    emit("foreground", quoted(&theme.foreground.to_string()));
    if let Some(c) = theme.cursor {
        emit("cursor", quoted(&c.to_string()));
    }
    if let Some(c) = theme.cursor_text {
        emit("cursor_text", quoted(&c.to_string()));
    }
    if let Some(c) = theme.selection_background {
        emit("selection_background", quoted(&c.to_string()));
    }
    if let Some(c) = theme.selection_foreground {
        emit("selection_foreground", quoted(&c.to_string()));
    }
    let ansi: Vec<String> = theme.ansi.iter().map(|c| quoted(&c.to_string())).collect();
    emit("ansi", format!("[{}]", ansi.join(", ")));
    emit("minimum_contrast", format_float(theme.minimum_contrast));

    if !theme.palette.is_empty() {
        out.push('\n');
        out.push_str("[palette]\n");
        for (slot, color) in &theme.palette {
            out.push_str(&format!("{slot} = \"{}\"\n", color));
        }
    }
    out
}

/// A theme resolved to plain `0x00RRGGBB` values, ready for the renderer.
///
/// This is also where live palette changes from the application (OSC 4, 10,
/// 11, 110, 111) are applied, so they take effect without rebuilding anything.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub background: u32,
    pub foreground: u32,
    pub cursor: u32,
    pub cursor_text: u32,
    pub selection_background: u32,
    pub selection_foreground: Option<u32>,
    /// All 256 palette slots.
    pub table: [u32; 256],
    pub minimum_contrast: f32,
    /// The theme's foreground, kept so [`Palette::set_default_fg`] can undo
    /// a live OSC 10 change.
    base_foreground: u32,
    /// The theme's background, kept so [`Palette::set_default_bg`] can undo
    /// a live OSC 11 change.
    base_background: u32,
    /// Incremented on every mutation, so renderers can cheaply detect
    /// palette changes.
    pub generation: u32,
}

/// The xterm defaults for palette slots 0–255: the 16 classic colours,
/// the 6×6×6 colour cube with levels 0/95/135/175/215/255 and the 24-step
/// grayscale ramp 8…238.
pub fn xterm_default_slot(index: u8) -> u32 {
    const BASE16: [u32; 16] = [
        0x000000, 0xCD0000, 0x00CD00, 0xCDCD00, 0x0000EE, 0xCD00CD, 0x00CDCD, 0xE5E5E5, //
        0x7F7F7F, 0xFF0000, 0x00FF00, 0xFFFF00, 0x5C5CFF, 0xFF00FF, 0x00FFFF, 0xFFFFFF,
    ];
    const CUBE_LEVELS: [u32; 6] = [0, 95, 135, 175, 215, 255];
    let i = u32::from(index);
    if i < 16 {
        return BASE16[i as usize];
    }
    if i < 232 {
        let n = i - 16;
        let r = CUBE_LEVELS[(n / 36) as usize];
        let g = CUBE_LEVELS[((n / 6) % 6) as usize];
        let b = CUBE_LEVELS[(n % 6) as usize];
        (r << 16) | (g << 8) | b
    } else {
        let grey = 8 + (i - 232) * 10;
        (grey << 16) | (grey << 8) | grey
    }
}

/// Resolves a theme-level colour to packed RGB: explicit RGB wins, a
/// palette index looks up `table`, `default` falls back to `fallback`.
fn resolve_color(color: Color, table: &[u32; 256], fallback: u32) -> u32 {
    color
        .packed_rgb()
        .or_else(|| color.index().map(|i| table[i as usize]))
        .unwrap_or(fallback)
}

impl Palette {
    /// Resolves a [`Theme`] into a render-ready palette. Missing ansi and
    /// palette slots get the xterm defaults; a missing cursor is the
    /// foreground, a missing cursor text the background, and a missing
    /// selection background blends the foreground 30 % over the background.
    pub fn from_theme(theme: &Theme) -> Palette {
        // Slot resolution precedence: theme.ansi[i], then theme.palette[i],
        // then the xterm default.
        let mut table = [0u32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let i = i as u8;
            *slot = theme
                .ansi
                .get(i as usize)
                .or_else(|| theme.palette.get(&i))
                .and_then(|c| c.packed_rgb())
                .unwrap_or_else(|| xterm_default_slot(i));
        }
        let background = resolve_color(theme.background, &table, 0x000000);
        let foreground = resolve_color(theme.foreground, &table, 0xFFFFFF);
        let cursor = theme
            .cursor
            .map_or(foreground, |c| resolve_color(c, &table, foreground));
        let cursor_text = theme
            .cursor_text
            .map_or(background, |c| resolve_color(c, &table, background));
        let selection_background = theme.selection_background.map_or_else(
            || blend(foreground, background, 0.3),
            |c| resolve_color(c, &table, 0),
        );
        let selection_foreground = theme
            .selection_foreground
            .map(|c| resolve_color(c, &table, foreground));
        let minimum_contrast = if theme.minimum_contrast.is_finite() {
            theme.minimum_contrast.max(1.0)
        } else {
            1.0
        };
        Palette::new(
            background,
            foreground,
            cursor,
            cursor_text,
            selection_background,
            selection_foreground,
            table,
            minimum_contrast,
        )
    }

    /// Builds a palette from resolved `0x00RRGGBB` colours directly. This is
    /// the only way to make one other than [`Palette::from_theme`]: the
    /// struct has private fields, so it cannot be built with struct literal
    /// syntax. `foreground` and `background` are also recorded as the
    /// defaults that [`Palette::set_default_fg`] and
    /// [`Palette::set_default_bg`] restore.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        background: u32,
        foreground: u32,
        cursor: u32,
        cursor_text: u32,
        selection_background: u32,
        selection_foreground: Option<u32>,
        table: [u32; 256],
        minimum_contrast: f32,
    ) -> Palette {
        Palette {
            background,
            foreground,
            cursor,
            cursor_text,
            selection_background,
            selection_foreground,
            table,
            minimum_contrast: if minimum_contrast.is_finite() {
                minimum_contrast.max(1.0)
            } else {
                1.0
            },
            base_foreground: foreground,
            base_background: background,
            generation: 0,
        }
    }

    /// Resolves a foreground colour to `0x00RRGGBB` (default = foreground).
    pub fn resolve(&self, color: Color) -> u32 {
        match color.index() {
            Some(i) => self.table[i as usize],
            None => color.packed_rgb().unwrap_or(self.foreground),
        }
    }

    /// Resolves a background colour (default = background).
    pub fn resolve_background(&self, color: Color) -> u32 {
        match color.index() {
            Some(i) => self.table[i as usize],
            None => color.packed_rgb().unwrap_or(self.background),
        }
    }

    /// Overwrites palette slot `index` (OSC 4). Non-RGB colours are resolved
    /// against the current table. Every call increments [`Palette::generation`].
    pub fn set_slot(&mut self, index: u8, color: Color) {
        self.table[index as usize] = self.resolve(color);
        self.generation = self.generation.wrapping_add(1);
    }

    /// Changes the default foreground (OSC 10). `None` restores the theme's
    /// own foreground. Increments [`Palette::generation`].
    pub fn set_default_fg(&mut self, color: Option<Color>) {
        self.foreground = color.map_or(self.base_foreground, |c| self.resolve(c));
        self.generation = self.generation.wrapping_add(1);
    }

    /// Changes the default background (OSC 11). `None` restores the theme's
    /// own background. Increments [`Palette::generation`].
    pub fn set_default_bg(&mut self, color: Option<Color>) {
        self.background = color.map_or(self.base_background, |c| self.resolve(c));
        self.generation = self.generation.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xterm_defaults_match_xterm() {
        assert_eq!(xterm_default_slot(0), 0x000000);
        assert_eq!(xterm_default_slot(4), 0x0000EE);
        assert_eq!(xterm_default_slot(15), 0xFFFFFF);
        // 16 = 16 + 36*0 + 6*0 + 0 -> level 0 everywhere.
        assert_eq!(xterm_default_slot(16), 0x000000);
        // 231 = 16 + 36*5 + 6*5 + 5 -> 255 everywhere.
        assert_eq!(xterm_default_slot(231), 0xFFFFFF);
        // 17 -> r=0,g=0,b=95.
        assert_eq!(xterm_default_slot(17), 0x00005F);
        // 196 -> r=5,g=0,b=0.
        assert_eq!(xterm_default_slot(196), 0xFF0000);
        // Grayscale: 232 -> 8, 255 -> 238, step 10.
        assert_eq!(xterm_default_slot(232), 0x080808);
        assert_eq!(xterm_default_slot(243), 0x767676); // 8 + 10*11
        assert_eq!(xterm_default_slot(244), 0x808080);
        assert_eq!(xterm_default_slot(255), 0xEEEEEE);
    }

    #[test]
    fn palette_defaults_fill_missing_slots() {
        let theme = Theme {
            name: "t".into(),
            ..Default::default()
        };
        let p = Palette::from_theme(&theme);
        assert_eq!(p.background, 0x000000);
        assert_eq!(p.foreground, 0xFFFFFF);
        assert_eq!(p.cursor, 0xFFFFFF); // = foreground
        assert_eq!(p.cursor_text, 0x000000); // = background
                                             // Selection: white blended 30 % over black.
        assert_eq!(p.selection_background, blend(0xFFFFFF, 0x000000, 0.3));
        assert_eq!(p.selection_foreground, None);
        assert_eq!(p.table[1], 0xCD0000);
        assert_eq!(p.table[16], 0x000000);
        assert_eq!(p.table[255], 0xEEEEEE);
        assert_eq!(p.minimum_contrast, 1.0);
        assert_eq!(p.generation, 0);
    }

    #[test]
    fn palette_ansi_overrides_palette_map_and_defaults() {
        let mut theme = Theme {
            ansi: vec![Color::rgb(1, 2, 3)],
            ..Default::default()
        };
        theme.palette.insert(1, Color::rgb(4, 5, 6));
        theme.palette.insert(16, Color::rgb(7, 8, 9));
        let p = Palette::from_theme(&theme);
        assert_eq!(p.table[0], 0x010203); // ansi wins
        assert_eq!(p.table[1], 0x040506); // palette map fills ansi gap
        assert_eq!(p.table[2], 0x00CD00); // xterm default
        assert_eq!(p.table[16], 0x070809);
        assert_eq!(p.table[17], 0x00005F);
    }

    #[test]
    fn live_overrides_track_generation() {
        let theme = Theme::default();
        let mut p = Palette::from_theme(&theme);
        let g0 = p.generation;

        p.set_slot(4, Color::rgb(0x11, 0x22, 0x33));
        assert_eq!(p.table[4], 0x112233);
        assert_eq!(p.generation, g0 + 1);

        // A palette-index colour resolves through the current table.
        p.set_slot(5, Color::indexed(4));
        assert_eq!(p.table[5], 0x112233);
        assert_eq!(p.generation, g0 + 2);

        p.set_default_fg(Some(Color::rgb(0xAA, 0xBB, 0xCC)));
        assert_eq!(p.foreground, 0xAABBCC);
        assert_eq!(p.generation, g0 + 3);
        p.set_default_fg(None);
        assert_eq!(p.foreground, 0xFFFFFF); // theme default restored
        assert_eq!(p.generation, g0 + 4);

        p.set_default_bg(Some(Color::rgb(1, 1, 1)));
        assert_eq!(p.background, 0x010101);
        p.set_default_bg(None);
        assert_eq!(p.background, 0x000000);
    }

    #[test]
    fn minimum_contrast_is_sanitised() {
        let mut theme = Theme {
            minimum_contrast: -3.0,
            ..Default::default()
        };
        assert_eq!(Palette::from_theme(&theme).minimum_contrast, 1.0);
        theme.minimum_contrast = f32::NAN;
        assert_eq!(Palette::from_theme(&theme).minimum_contrast, 1.0);
        theme.minimum_contrast = 2.25;
        assert_eq!(Palette::from_theme(&theme).minimum_contrast, 2.25);
    }

    #[test]
    fn toml_roundtrip_identity() {
        let mut theme = Theme {
            name: "Round Trip \"quoted\" \\slash\\ \u{7f}".into(),
            author: Some("A. Author".into()),
            source: Some("https://example.com/theme".into()),
            background: Color::rgb(0x1E, 0x1E, 0x2E),
            foreground: Color::rgb(0xCD, 0xD6, 0xF4),
            cursor: Some(Color::rgb(0xF5, 0xE0, 0xDC)),
            cursor_text: Some(Color::rgb(0x11, 0x11, 0x11)),
            selection_background: Some(Color::rgb(0x58, 0x5B, 0x70)),
            selection_foreground: Some(Color::rgb(0xFF, 0x00, 0x00)),
            ansi: (0..16).map(|i| Color::rgb(i * 3, i * 5, i * 7)).collect(),
            ..Default::default()
        };
        theme.palette.insert(16, Color::rgb(0, 0, 95));
        theme.palette.insert(255, Color::rgb(238, 238, 238));
        theme.palette.insert(100, Color::indexed(17)); // indexed form round-trips too
        theme.minimum_contrast = 1.5;
        let back = Theme::from_toml_str(&theme.to_toml()).expect("roundtrip");
        assert_eq!(back, theme);

        // Empty theme too (no optional fields, empty ansi/palette).
        let empty = Theme::default();
        assert_eq!(
            Theme::from_toml_str(&empty.to_toml()).expect("roundtrip"),
            empty
        );
    }

    #[test]
    fn toml_rejects_garbage() {
        assert!(Theme::from_toml_str("this is not toml =====").is_err());
        assert!(Theme::from_toml_str("background = \"nope\"").is_err());
        let err = Theme::from_toml_str("background = 3").unwrap_err();
        assert!(matches!(err, ThemeError::Toml(_)));
    }

    #[test]
    fn float_formatting_keeps_fraction() {
        assert_eq!(format_float(1.0), "1.0");
        assert_eq!(format_float(1.5), "1.5");
        assert_eq!(format_float(2.25), "2.25");
    }
}
