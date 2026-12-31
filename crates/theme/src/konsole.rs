//! Parser for KDE Konsole `.colorscheme` files (INI-style).
//!
//! Format reference: `konsole/src/colorscheme/ColorScheme.cpp` in the local
//! Konsole source tree (`r,g,b` decimal values or `#rrggbb`, sections
//! `[Background]`, `[Foreground]`, `[Color0]`…`[Color7]`, `[General]`).

use super::{parse_color_relaxed, Color, Theme, ThemeError, DEFAULT_MINIMUM_CONTRAST};

/// Parses one Konsole `.colorscheme` document.
pub(super) fn parse(text: &str) -> Result<Theme, ThemeError> {
    let mut theme = Theme {
        source: Some("KDE Konsole".to_string()),
        minimum_contrast: DEFAULT_MINIMUM_CONTRAST,
        ..Theme::default()
    };
    let mut section = String::new();
    let mut saw_any_color = false;

    for (line_no, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            // Start of a new section.
            let Some(name) = rest.strip_suffix(']') else {
                return Err(ThemeError::Konsole(format!(
                    "line {}: malformed section header {line:?}",
                    line_no + 1
                )));
            };
            section = name.trim().to_string();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            // Ignore unrelated lines (e.g. wallpapers metadata) rather than
            // failing on files Konsole itself accepts.
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        if value.is_empty() {
            continue;
        }

        let parse_color = || -> Result<Color, ThemeError> {
            parse_color_relaxed(value).ok_or_else(|| {
                ThemeError::Konsole(format!(
                    "line {}: [{section}] {key}: not a colour: {value:?}",
                    line_no + 1
                ))
            })
        };

        match (section.to_ascii_lowercase().as_str(), key.as_str()) {
            ("general", "description") => theme.name = value.to_string(),
            ("background", "color") => {
                theme.background = parse_color()?;
                saw_any_color = true;
            }
            ("foreground", "color") => {
                theme.foreground = parse_color()?;
                saw_any_color = true;
            }
            (s, "color") if s.len() == 6 && s.starts_with("color") => {
                // [Color0]…[Color7]: normal slots 0–7.
                if let Some(n) = s.strip_prefix("color").and_then(|d| d.parse::<u8>().ok()) {
                    if n < 8 {
                        set_ansi(&mut theme, n, parse_color()?);
                        saw_any_color = true;
                    }
                }
            }
            (s, "color") if s.len() == 13 && s.starts_with("color") && s.ends_with("intense") => {
                // [Color0Intense]…[Color7Intense]: bright slots 8–15.
                let digits = &s["color".len()..s.len() - "intense".len()];
                if let Some(n) = digits.parse::<u8>().ok().filter(|n| *n < 8) {
                    set_ansi(&mut theme, n + 8, parse_color()?);
                    saw_any_color = true;
                }
            }
            // Everything else (Faint/Intense variants of fg/bg, Opacity,
            // Wallpaper, Anchor, …) is recognised but has no schema slot.
            _ => {}
        }
    }

    if !saw_any_color {
        return Err(ThemeError::Konsole(
            "no colour sections found (expected [Background], [Foreground] or [Color0..7])".into(),
        ));
    }
    Ok(theme)
}

fn set_ansi(theme: &mut Theme, slot: u8, color: Color) {
    if theme.ansi.len() <= slot as usize {
        theme.ansi.resize(slot as usize + 1, Color::DEFAULT);
    }
    theme.ansi[slot as usize] = color;
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
[Background]
Color=35,38,39

[BackgroundFaint]
Color=49,54,59

[BackgroundIntense]
Color=0,0,0

[Color0]
Color=35,38,39

[Color0Intense]
Color=127,140,141

[Color1]
Color=237,21,21

[Color1Intense]
Color=192,57,43

[Color7]
Color=252,252,252

[Color7Intense]
Color=255,255,255

[Foreground]
Color=252,252,252

[ForegroundIntense]
Color=61,174,233

[General]
Description=Breeze
Opacity=1
Wallpaper=
";

    #[test]
    fn parses_breeze_like_sample() {
        let t = parse(SAMPLE).expect("parse");
        assert_eq!(t.name, "Breeze");
        assert_eq!(t.source, Some("KDE Konsole".into()));
        assert_eq!(t.background, Color::rgb(35, 38, 39));
        assert_eq!(t.foreground, Color::rgb(252, 252, 252));
        // Sparse input: slots 0,1,7 and 8,9,15 are set; the gaps exist as
        // DEFAULT placeholders so the vector reaches slot 15.
        assert_eq!(t.ansi.len(), 16);
        assert_eq!(t.ansi[2], Color::DEFAULT);
        assert_eq!(t.ansi[5], Color::DEFAULT);
        assert_eq!(t.ansi[0], Color::rgb(35, 38, 39));
        assert_eq!(t.ansi[1], Color::rgb(237, 21, 21));
        assert_eq!(t.ansi[7], Color::rgb(252, 252, 252));
        assert_eq!(t.ansi[8], Color::rgb(127, 140, 141));
        assert_eq!(t.ansi[9], Color::rgb(192, 57, 43));
        assert_eq!(t.ansi[15], Color::rgb(255, 255, 255));
        assert_eq!(t.minimum_contrast, DEFAULT_MINIMUM_CONTRAST);
    }

    #[test]
    fn accepts_hex_values_and_crlf() {
        let t = parse("[Background]\r\nColor=#0c0c0c\r\n[Foreground]\r\nColor=#cccccc\r\n[General]\r\nDescription=Campbell\r\n").expect("parse");
        assert_eq!(t.background, Color::rgb(0x0c, 0x0c, 0x0c));
        assert_eq!(t.foreground, Color::rgb(0xcc, 0xcc, 0xcc));
        assert_eq!(t.name, "Campbell");
        assert!(t.ansi.is_empty());
    }

    #[test]
    fn sparse_ansi_keeps_gaps() {
        let t = parse(
            "[Color2]\nColor=1,2,3\n[Color2Intense]\nColor=4,5,6\n[Background]\nColor=0,0,0\n",
        )
        .expect("parse");
        assert_eq!(t.ansi.len(), 11);
        assert_eq!(t.ansi[0], Color::DEFAULT);
        assert_eq!(t.ansi[2], Color::rgb(1, 2, 3));
        assert_eq!(t.ansi[10], Color::rgb(4, 5, 6));
    }

    #[test]
    fn rejects_malformed() {
        // Not a colorscheme at all.
        let err = parse("just some random text\nwithout any sections\n").unwrap_err();
        assert!(matches!(err, ThemeError::Konsole(_)));
        // Bad colour value.
        let err = parse("[Background]\nColor=oops\n").unwrap_err();
        assert!(matches!(err, ThemeError::Konsole(m) if m.contains("not a colour")));
        // Malformed header.
        let err = parse("[Background\nColor=1,2,3\n").unwrap_err();
        assert!(matches!(err, ThemeError::Konsole(m) if m.contains("malformed section")));
    }
}
