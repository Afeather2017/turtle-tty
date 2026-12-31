//! Application bindings are parsed once on load, including config validate.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shortcut {
    Copy,
    Paste,
    SelectAll,
    OpenImage,
    Search,
    FindNext,
    FindPrevious,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    PageUp,
    PageDown,
    NewWindow,
    Fullscreen,
    Dismiss,
    CloseExited,
}
use Shortcut::*;

const DEFAULTS: &[(Shortcut, &str)] = &[
    (Copy, "Ctrl+Shift+C, Ctrl+Insert"),
    (Paste, "Ctrl+Shift+V, Shift+Insert"),
    (SelectAll, "Ctrl+Shift+A"),
    (OpenImage, "Ctrl+Shift+O"),
    (Search, "Ctrl+Shift+F"),
    (FindNext, "F3"),
    (FindPrevious, "Shift+F3"),
    (ZoomIn, "Ctrl+="),
    (ZoomOut, "Ctrl+-"),
    (ZoomReset, "Ctrl+0"),
    (PageUp, "Shift+PageUp"),
    (PageDown, "Shift+PageDown"),
    (NewWindow, "Ctrl+Shift+N"),
    (Fullscreen, "F11"),
    (Dismiss, "Esc"),
    (CloseExited, "Enter"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chord {
    vk: u32,
    shift: bool,
    ctrl: bool,
    alt: bool,
}

impl Chord {
    fn parse(s: &str) -> Result<Self, String> {
        let mut result = Self {
            vk: 0,
            shift: false,
            ctrl: false,
            alt: false,
        };
        let mut parts = s.split('+').map(str::trim);
        let name = parts.next_back().unwrap_or_default().to_ascii_uppercase();
        for part in parts {
            let flag = match part.to_ascii_uppercase().as_str() {
                "CTRL" => &mut result.ctrl,
                "ALT" => &mut result.alt,
                "SHIFT" => &mut result.shift,
                _ => return Err(format!("unknown modifier {part:?}")),
            };
            if std::mem::replace(flag, true) {
                return Err(format!("duplicate modifier {part:?}"));
            }
        }
        result.vk = match name.as_str() {
            "TAB" => 9,
            "ENTER" => 13,
            "ESC" | "ESCAPE" => 27,
            "SPACE" => 32,
            "BACKSPACE" => 8,
            "PAGEUP" | "PGUP" => 33,
            "PAGEDOWN" | "PGDN" => 34,
            "END" => 35,
            "HOME" => 36,
            "LEFT" => 37,
            "UP" => 38,
            "RIGHT" => 39,
            "DOWN" => 40,
            "INSERT" | "INS" => 45,
            "DELETE" | "DEL" => 46,
            "=" | "PLUS" => 0xbb,
            "-" | "MINUS" => 0xbd,
            key => match key.as_bytes() {
                [byte] if byte.is_ascii_alphanumeric() => u32::from(*byte),
                _ => key
                    .strip_prefix('F')
                    .and_then(|n| n.parse::<u32>().ok())
                    .filter(|n| (1..=24).contains(n))
                    .and_then(|n| n.checked_add(111))
                    .ok_or_else(|| format!("unknown key {key:?}"))?,
            },
        };
        if result.alt && matches!(result.vk, 32 | 0x73) {
            return Err("Alt+Space and Alt+F4 are reserved by Windows".into());
        }
        Ok(result)
    }
}

type Bindings = BTreeMap<Shortcut, String>;
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "Bindings")]
pub struct Keys {
    bindings: Bindings,
    #[serde(skip)]
    chords: Vec<(Chord, Shortcut)>,
}

impl Serialize for Keys {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.bindings.serialize(serializer)
    }
}

impl TryFrom<Bindings> for Keys {
    type Error = String;
    fn try_from(mut bindings: Bindings) -> Result<Self, String> {
        let mut chords = Vec::new();
        for &(action, default) in DEFAULTS {
            let value = bindings.entry(action).or_insert_with(|| default.into());
            for item in value.split(',') {
                let chord =
                    Chord::parse(item).map_err(|e| format!("keys.{action:?} {item:?}: {e}"))?;
                if let Some((_, other)) = chords.iter().find(|(key, _)| *key == chord) {
                    return Err(format!(
                        "duplicate shortcut {item:?} for {other:?} and {action:?}"
                    ));
                }
                chords.push((chord, action));
            }
        }
        Ok(Self { bindings, chords })
    }
}
impl Default for Keys {
    #[expect(
        clippy::expect_used,
        reason = "Only the built-in shortcuts are parsed here."
    )]
    fn default() -> Self {
        Bindings::new()
            .try_into()
            .expect("valid built-in shortcuts")
    }
}
impl Keys {
    pub fn lookup(&self, vk: u32, shift: bool, ctrl: bool, alt: bool) -> Option<Shortcut> {
        let chord = Chord {
            vk,
            shift,
            ctrl,
            alt,
        };
        self.chords
            .iter()
            .find(|(k, _)| *k == chord)
            .map(|(_, a)| *a)
    }
    pub fn label(&self, action: Shortcut) -> &str {
        self.bindings
            .get(&action)
            .and_then(|label| label.split(',').next())
            .unwrap_or_default()
            .trim()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    #[test]
    fn override_replaces_all_aliases_but_preserves_other_defaults() {
        let c: Config =
            toml::from_str("[keys]\ncopy='ctrl+alt+c'\nfullscreen='Shift+F10'").unwrap();
        assert_eq!(c.keys.lookup(67, false, true, true), Some(Copy));
        assert_eq!(c.keys.lookup(67, true, true, false), None);
        assert_eq!(c.keys.lookup(45, false, true, false), None);
        assert_eq!(c.keys.lookup(86, true, true, false), Some(Paste));
        assert_eq!(c.keys.lookup(121, true, false, false), Some(Fullscreen));
    }
    #[test]
    fn reject_unknown_actions_conflicts_and_invalid_keys() {
        for line in [
            "search='F3'",
            "cop='Ctrl+C'",
            "copy='Ctrl+Ctrl+X'",
            "paste='Ctrl+Shift+C'",
            "copy='Ctrl+'",
            "copy='F25'",
            "copy='Ctrl+Unknown'",
            "copy='Foo+K'",
        ] {
            assert!(
                toml::from_str::<Config>(&format!("[keys]\n{line}")).is_err(),
                "{line}"
            );
        }
    }
}
