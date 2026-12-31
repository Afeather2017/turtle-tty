//! The key-stroke notation: a small, readable way for agents to "type".
//!
//! `parse_key_stroke("ctrl+shift+left")` → `KeyStroke { key: "left", ctrl:
//! true, shift: true, alt: false }`. A single character is itself (`a`,
//! `A`, `?`, ` `); named keys are `enter`, `tab`, `esc`/`escape`,
//! `backspace`, `space`, `up`, `down`, `left`, `right`, `home`, `end`,
//! `pageup`, `pagedown`, `insert`, `delete`, `f1`..`f12` and `plus` (a
//! literal `+` needs `plus`, because `+` separates modifiers). Modifier
//! names are `ctrl`, `shift`, `alt` and (accepted but not supported yet)
//! `win`; they are case-insensitive and must precede the key. The GUI maps
//! a `KeyStroke` to bytes with the emulator's key encoder
//! (`turtle_tty_vt::encode_key`).

use std::fmt;

/// One key press. `key` is a named key (`"enter"`, `"left"`, `"f5"`) or a
/// single character (`"a"`, `"?"`, `" "`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyStroke {
    pub key: String,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl KeyStroke {
    /// A plain key without modifiers.
    pub fn plain(key: impl Into<String>) -> KeyStroke {
        KeyStroke {
            key: key.into(),
            ctrl: false,
            shift: false,
            alt: false,
        }
    }

    /// The canonical notation (`Display`): modifiers in `ctrl+shift+alt`
    /// order, then the key, e.g. `ctrl+c`, `shift+enter`, `a`.
    pub fn to_notation(&self) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(4);
        if self.ctrl {
            parts.push("ctrl");
        }
        if self.shift {
            parts.push("shift");
        }
        if self.alt {
            parts.push("alt");
        }
        parts.push(&self.key);
        parts.join("+")
    }
}

impl fmt::Display for KeyStroke {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_notation())
    }
}

/// The named keys of the notation (lower-case).
const NAMED_KEYS: &[&str] = &[
    "enter",
    "tab",
    "esc",
    "escape",
    "backspace",
    "space",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
    "insert",
    "delete",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
    "plus",
];

/// Parses one stroke such as `ctrl+shift+left`, `enter` or `?`.
///
/// Errors name the problem and the accepted grammar; the message is meant
/// to be shown to the caller of `turtle-tty send` as-is.
pub fn parse_key_stroke(text: &str) -> Result<KeyStroke, String> {
    // Trimmed, so " ctrl+c " works; a bare space key is written "space".
    let text = text.trim();
    if text.is_empty() {
        return Err("empty key stroke".to_string());
    }
    let mut stroke = KeyStroke {
        key: String::new(),
        ctrl: false,
        shift: false,
        alt: false,
    };
    let parts: Vec<&str> = text.split('+').collect();
    for (i, part) in parts.iter().enumerate() {
        let part = part.trim();
        let last = i + 1 == parts.len();
        let lower = part.to_ascii_lowercase();
        if !last {
            // Every part before the last one must be a modifier.
            match lower.as_str() {
                "ctrl" | "control" => stroke.ctrl = true,
                "shift" => stroke.shift = true,
                "alt" => stroke.alt = true,
                "win" | "windows" => {
                    return Err(format!(
                        "the 'win' modifier is not supported yet (in {text:?})"
                    ))
                }
                "" => return Err(format!("empty modifier in key stroke {text:?}")),
                _ => {
                    return Err(format!(
                        "{part:?} is not a modifier (modifiers: ctrl, shift, alt; \
                         only the last part of a stroke may be a key) in {text:?}"
                    ))
                }
            }
            continue;
        }
        // The last part is the key itself.
        if lower.is_empty() {
            return Err(format!("no key after the modifiers in {text:?}"));
        }
        if NAMED_KEYS.contains(&lower.as_str()) {
            // Canonical names: `esc` -> `escape`, `plus` -> `+`.
            stroke.key = match lower.as_str() {
                "esc" => "escape".to_string(),
                "plus" => "+".to_string(),
                other => other.to_string(),
            };
        } else {
            let mut chars = part.chars();
            let (first, second) = (chars.next(), chars.next());
            match (first, second) {
                (Some(c), None) => stroke.key = c.to_string(),
                _ => {
                    return Err(format!(
                        "unknown key {part:?} in {text:?} (named keys: {})",
                        NAMED_KEYS.join(", ")
                    ))
                }
            }
        }
    }
    Ok(stroke)
}

/// Parses a comma-separated list of strokes (`"ctrl+c,enter"`). Empty
/// items are skipped, so `"ctrl+c, enter"` and `",a,"` are fine.
pub fn parse_key_strokes(text: &str) -> Result<Vec<KeyStroke>, String> {
    let mut out = Vec::new();
    for part in text.split(',') {
        if part.trim().is_empty() {
            continue;
        }
        out.push(parse_key_stroke(part)?);
    }
    Ok(out)
}

/// The notation as a help text (used by `turtle-tty help` and `turtle-tty send --help-keys`).
pub fn key_notation_help() -> &'static str {
    "Key stroke notation: \"ctrl+c\", \"shift+enter\", \"ctrl+shift+left\", \
     or a plain key such as \"a\", \"A\", \"?\". \
     Named keys: enter tab esc escape backspace space up down left right \
     home end pageup pagedown insert delete f1..f12 plus. \
     Modifiers: ctrl, shift, alt (case-insensitive, combined with '+'; \
     a literal '+' is written 'plus')."
}
