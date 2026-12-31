//! Parser for Windows Terminal colour schemes (`"schemes"` JSON array).

use super::{Color, Theme, ThemeError, DEFAULT_MINIMUM_CONTRAST};

/// Parses a Windows Terminal `settings.json` fragment (or full file) and
/// returns one theme per entry of `"schemes"`. Unknown keys are ignored;
/// a single scheme object without the `"schemes"` wrapper is also accepted.
/// `settings.json` is JSONC, so `//` and `/* */` comments are stripped
/// before parsing (outside string literals).
pub(super) fn parse(text: &str) -> Result<Vec<Theme>, ThemeError> {
    let value: serde_json::Value =
        serde_json::from_str(&strip_comments(text)).map_err(|e| ThemeError::Json(e.to_string()))?;
    let obj = value
        .as_object()
        .ok_or_else(|| ThemeError::Json("expected a JSON object".into()))?;

    let schemes = match obj.get("schemes") {
        Some(serde_json::Value::Array(a)) => a,
        Some(_) => {
            return Err(ThemeError::Json("\"schemes\" must be an array".into()));
        }
        // A bare scheme object.
        None => std::slice::from_ref(&value),
    };

    let mut out = Vec::with_capacity(schemes.len());
    for scheme in schemes {
        let obj = scheme.as_object().ok_or_else(|| {
            ThemeError::WindowsTerminal("each scheme must be a JSON object".into())
        })?;
        out.push(parse_scheme(obj)?);
    }
    Ok(out)
}

/// Removes `//` line comments and `/* */` block comments from JSONC text,
/// leaving string literals untouched.
fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            '/' if chars.peek() == Some(&'/') => {
                while let Some(n) = chars.peek() {
                    if *n == '\n' {
                        break;
                    }
                    chars.next();
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                while let Some(n) = chars.next() {
                    if n == '*' && chars.peek() == Some(&'/') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// Reads one scheme object. Colour values may be `#rgb`, `#rrggbb` or
/// `#rrggbbaa` (alpha discarded, as Windows Terminal does).
fn parse_scheme(obj: &serde_json::Map<String, serde_json::Value>) -> Result<Theme, ThemeError> {
    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let color = |key: &str| -> Result<Option<Color>, ThemeError> {
        match obj.get(key) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::String(s)) => Color::parse(s).map(Some).ok_or_else(|| {
                ThemeError::WindowsTerminal(format!("{name}: {key}: not a colour: {s:?}"))
            }),
            Some(other) => Err(ThemeError::WindowsTerminal(format!(
                "{name}: {key}: expected a string, got {other}"
            ))),
        }
    };

    let mut theme = Theme {
        name: name.clone(),
        source: Some("Windows Terminal".to_string()),
        minimum_contrast: DEFAULT_MINIMUM_CONTRAST,
        ..Theme::default()
    };
    if let Some(c) = color("background")? {
        theme.background = c;
    }
    if let Some(c) = color("foreground")? {
        theme.foreground = c;
    }
    theme.cursor = color("cursorColor")?;
    theme.selection_background = color("selectionBackground")?;
    theme.selection_foreground = None;

    // black…white -> slots 0–7; brightBlack…brightWhite -> slots 8–15.
    const NORMAL: [&str; 8] = [
        "black", "red", "green", "yellow", "blue", "purple", "cyan", "white",
    ];
    const BRIGHT: [&str; 8] = [
        "brightBlack",
        "brightRed",
        "brightGreen",
        "brightYellow",
        "brightBlue",
        "brightPurple",
        "brightCyan",
        "brightWhite",
    ];
    for (slot, key) in NORMAL.iter().enumerate() {
        if let Some(c) = color(key)? {
            set_slot(&mut theme, slot as u8, c);
        }
    }
    for (slot, key) in BRIGHT.iter().enumerate() {
        if let Some(c) = color(key)? {
            set_slot(&mut theme, slot as u8 + 8, c);
        }
    }
    // Non-standard but seen in the wild: "magenta" as an alias of "purple".
    if theme.ansi.get(5).map(|c| c.is_default()).unwrap_or(true) {
        if let Some(c) = color("magenta")? {
            set_slot(&mut theme, 5, c);
        }
    }
    theme.name = name;
    Ok(theme)
}

fn set_slot(theme: &mut Theme, slot: u8, color: Color) {
    if theme.ansi.len() <= slot as usize {
        theme.ansi.resize(slot as usize + 1, Color::DEFAULT);
    }
    theme.ansi[slot as usize] = color;
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"{
        // comments and unknown keys are tolerated by real settings.json too
        "profiles": { "list": [] },
        "schemes": [
            {
                "name": "Campbell",
                "background": "#0C0C0C",
                "foreground": "#CCCCCC",
                "cursorColor": "#FFFFFF",
                "selectionBackground": "#FFFFFF",
                "black": "#0C0C0C",
                "red": "#C50F1F",
                "green": "#13A10E",
                "yellow": "#C19C00",
                "blue": "#0037DA",
                "purple": "#881798",
                "cyan": "#3A9DDC",
                "white": "#CCCCCC",
                "brightBlack": "#767676",
                "brightRed": "#E74856",
                "brightGreen": "#16C60C",
                "brightYellow": "#F9F1C5",
                "brightBlue": "#3B78FF",
                "brightPurple": "#B4009E",
                "brightCyan": "#61D6D6",
                "brightWhite": "#F2F2F2",
                "someUnknownKey": { "nested": true }
            },
            {
                "name": "Half",
                "black": "#000000",
                "white": "#FFFFFF"
            }
        ]
    }"##;

    #[test]
    fn parses_schemes_array() {
        let themes = parse(SAMPLE).expect("parse");
        assert_eq!(themes.len(), 2);

        let campbell = &themes[0];
        assert_eq!(campbell.name, "Campbell");
        assert_eq!(campbell.source, Some("Windows Terminal".into()));
        assert_eq!(campbell.background, Color::rgb(0x0C, 0x0C, 0x0C));
        assert_eq!(campbell.foreground, Color::rgb(0xCC, 0xCC, 0xCC));
        assert_eq!(campbell.cursor, Some(Color::rgb(0xFF, 0xFF, 0xFF)));
        assert_eq!(
            campbell.selection_background,
            Some(Color::rgb(0xFF, 0xFF, 0xFF))
        );
        assert_eq!(campbell.ansi.len(), 16);
        assert_eq!(campbell.ansi[1], Color::rgb(0xC5, 0x0F, 0x1F));
        assert_eq!(campbell.ansi[8], Color::rgb(0x76, 0x76, 0x76));
        assert_eq!(campbell.ansi[15], Color::rgb(0xF2, 0xF2, 0xF2));
        assert_eq!(campbell.minimum_contrast, DEFAULT_MINIMUM_CONTRAST);

        let half = &themes[1];
        // Sparse scheme: only slots 0 and 7 present.
        assert_eq!(half.ansi.len(), 8);
        assert_eq!(half.ansi[0], Color::rgb(0, 0, 0));
        assert_eq!(half.ansi[7], Color::rgb(0xFF, 0xFF, 0xFF));
        assert_eq!(half.background, Color::rgb(0, 0, 0)); // theme default
        assert_eq!(half.foreground, Color::rgb(0xFF, 0xFF, 0xFF));
    }

    #[test]
    fn accepts_single_scheme_object() {
        let themes = parse(r##"{"name": "Solo", "background": "#101010"}"##).expect("parse");
        assert_eq!(themes.len(), 1);
        assert_eq!(themes[0].name, "Solo");
        assert_eq!(themes[0].background, Color::rgb(0x10, 0x10, 0x10));
    }

    #[test]
    fn accepts_rgba_and_short_hex() {
        let themes = parse(r##"{"schemes":[{"name":"A","background":"#1e1e2eff","red":"#f38"}]}"##)
            .expect("parse");
        assert_eq!(themes[0].background, Color::rgb(0x1E, 0x1E, 0x2E));
        assert_eq!(themes[0].ansi[1], Color::rgb(0xFF, 0x33, 0x88));
    }

    #[test]
    fn rejects_malformed() {
        assert!(matches!(parse("nope{"), Err(ThemeError::Json(_))));
        assert!(matches!(
            parse(r#"{"schemes": "not an array"}"#),
            Err(ThemeError::Json(m)) if m.contains("array")
        ));
        assert!(matches!(
            parse(r#"{"schemes": [42]}"#),
            Err(ThemeError::WindowsTerminal(_))
        ));
        assert!(matches!(
            parse(r##"{"schemes": [{"name": "bad", "red": "#zzzzzz"}]}"##),
            Err(ThemeError::WindowsTerminal(m)) if m.contains("not a colour")
        ));
        assert!(matches!(
            parse(r#"{"schemes": [{"name": "bad", "red": 5}]}"#),
            Err(ThemeError::WindowsTerminal(m)) if m.contains("expected a string")
        ));
    }

    #[test]
    fn empty_schemes_array_is_ok() {
        assert_eq!(parse(r#"{"schemes": []}"#).expect("parse").len(), 0);
    }

    #[test]
    fn strips_jsonc_comments() {
        let jsonc = r##"{
            // one line comment with "quotes" inside
            "schemes": [ /* block
                comment */ {"name": "C", /* nested */ "red": "#ff0000"} ]
        }"##;
        let themes = parse(jsonc).expect("parse");
        assert_eq!(themes.len(), 1);
        assert_eq!(themes[0].ansi[1], Color::rgb(0xFF, 0, 0));
        // Comment markers inside strings must be kept.
        let themes = parse(r#"{"schemes":[{"name":"a//b/*c"}]}"#).expect("parse");
        assert_eq!(themes[0].name, "a//b/*c");
    }
}
