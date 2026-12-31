#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    reason = "RGB channel extraction and hex digit expansion operate on packed color values."
)]

use core::fmt;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A terminal colour: "default", one of the 256 palette slots, or 24-bit RGB.
///
/// Packed into a `u32` so that a [`Cell`](crate::Cell) stays at 16 bytes:
///
/// * `0` — the theme's default foreground / background
/// * `0x0100_0000 | index` — palette slot `index` (0–255)
/// * `0x0200_0000 | 0xRRGGBB` — a 24-bit colour
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(transparent)]
pub struct Color(u32);

impl Color {
    pub const DEFAULT: Color = Color(0);
    pub const BLACK: Color = Color::indexed(0);
    pub const RED: Color = Color::indexed(1);
    pub const GREEN: Color = Color::indexed(2);
    pub const YELLOW: Color = Color::indexed(3);
    pub const BLUE: Color = Color::indexed(4);
    pub const MAGENTA: Color = Color::indexed(5);
    pub const CYAN: Color = Color::indexed(6);
    pub const WHITE: Color = Color::indexed(7);

    pub const fn indexed(index: u8) -> Color {
        Color(0x0100_0000 | index as u32)
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color(0x0200_0000 | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
    }

    /// Builds a colour from a `0x00RRGGBB` value (the form the renderer works with).
    pub const fn from_packed_rgb(rgb: u32) -> Color {
        Color(0x0200_0000 | (rgb & 0x00FF_FFFF))
    }

    pub const fn is_default(self) -> bool {
        self.0 == 0
    }

    pub const fn index(self) -> Option<u8> {
        if self.0 >> 24 == 0x01 {
            Some((self.0 & 0xFF) as u8)
        } else {
            None
        }
    }

    pub const fn as_rgb(self) -> Option<(u8, u8, u8)> {
        if self.0 >> 24 == 0x02 {
            Some(((self.0 >> 16) as u8, (self.0 >> 8) as u8, self.0 as u8))
        } else {
            None
        }
    }

    /// The colour as `0x00RRGGBB`, or `None` unless it is a 24-bit colour.
    pub const fn packed_rgb(self) -> Option<u32> {
        if self.0 >> 24 == 0x02 {
            Some(self.0 & 0x00FF_FFFF)
        } else {
            None
        }
    }

    pub const fn to_bits(self) -> u32 {
        self.0
    }

    pub const fn from_bits(bits: u32) -> Color {
        Color(bits)
    }

    /// Parses the textual forms used in config and themes:
    /// `default`, `256:N`, `#rgb`, `#rrggbb`, `#rrggbbaa`, `0xrrggbb`, `rrggbb`,
    /// `rgb:R/G/B` (1–4 hex digits per channel, as in OSC 10/11 replies) and `r,g,b`.
    pub fn parse(text: &str) -> Option<Color> {
        let t = text.trim();
        if t.is_empty() {
            return None;
        }
        if t.eq_ignore_ascii_case("default") {
            return Some(Color::DEFAULT);
        }
        if let Some(rest) = t.strip_prefix("256:") {
            return rest.trim().parse::<u8>().ok().map(Color::indexed);
        }
        parse_rgb(t).map(|(r, g, b)| Color::rgb(r, g, b))
    }
}

/// Parses `#rgb`, `#rrggbb`, `#rrggbbaa`, `0xrrggbb`, `rrggbb`, `rgb:R/G/B` and
/// decimal `r,g,b` into an (r, g, b) triple. Alpha, when present, is discarded.
pub fn parse_rgb(text: &str) -> Option<(u8, u8, u8)> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_ascii_lowercase();

    if let Some(spec) = lower.strip_prefix("rgb:") {
        let mut parts = spec.split('/');
        let mut out = [0u8; 3];
        for slot in &mut out {
            let part = parts.next()?;
            if part.is_empty() || part.len() > 4 {
                return None;
            }
            let v = u16::from_str_radix(part, 16).ok()?;
            *slot = match part.len() {
                1 => (v as u8) * 17,
                2 => v as u8,
                3 => (v >> 4) as u8,
                _ => (v >> 8) as u8,
            };
        }
        return parts.next().is_none().then_some((out[0], out[1], out[2]));
    }

    let body = lower
        .strip_prefix("0x")
        .or_else(|| lower.strip_prefix('#'))
        .unwrap_or(&lower);

    let packed = match body.len() {
        3 => {
            let v = u16::from_str_radix(body, 16).ok()?;
            let (r, g, b) = ((v >> 8) & 0xF, (v >> 4) & 0xF, v & 0xF);
            return Some(((r * 17) as u8, (g * 17) as u8, (b * 17) as u8));
        }
        6 => u32::from_str_radix(body, 16).ok()?,
        8 => u32::from_str_radix(body, 16).ok()? >> 8,
        _ => {
            let mut it = body.split(',');
            let r = it.next()?.trim().parse::<u8>().ok()?;
            let g = it.next()?.trim().parse::<u8>().ok()?;
            let b = it.next()?.trim().parse::<u8>().ok()?;
            return it.next().is_none().then_some((r, g, b));
        }
    };
    Some(((packed >> 16) as u8, (packed >> 8) as u8, packed as u8))
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(i) = self.index() {
            write!(f, "256:{i}")
        } else if let Some((r, g, b)) = self.as_rgb() {
            write!(f, "#{r:02x}{g:02x}{b:02x}")
        } else {
            f.write_str("default")
        }
    }
}

impl fmt::Debug for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Color, D::Error> {
        let s = String::deserialize(deserializer)?;
        Color::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("invalid colour {s:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_roundtrip() {
        assert!(Color::DEFAULT.is_default());
        assert_eq!(Color::indexed(200).index(), Some(200));
        assert_eq!(Color::indexed(200).as_rgb(), None);
        assert_eq!(Color::rgb(1, 2, 3).as_rgb(), Some((1, 2, 3)));
        assert_eq!(Color::rgb(1, 2, 3).index(), None);
        assert_eq!(Color::from_packed_rgb(0x010203), Color::rgb(1, 2, 3));
        assert_eq!(Color::rgb(0xFF, 0xEE, 0xDD).packed_rgb(), Some(0xFFEEDD));
    }

    #[test]
    fn equality_is_by_bits() {
        assert_eq!(Color::BLACK, Color::indexed(0));
        assert_ne!(Color::rgb(0, 0, 0), Color::DEFAULT);
    }

    #[test]
    fn parses_every_supported_form() {
        let want = Color::rgb(0x1E, 0x1E, 0x2E);
        for text in [
            "#1e1e2e",
            "1E1E2E",
            "0x1e1e2e",
            "#1e1e2eff",
            "rgb:1e1e/1e1e/2e2e",
            "RGB:1e/1e/2e",
            "30, 30, 46",
        ] {
            assert_eq!(Color::parse(text), Some(want), "{text}");
        }
        assert_eq!(Color::parse("#fff"), Some(Color::rgb(255, 255, 255)));
        assert_eq!(Color::parse("256:17"), Some(Color::indexed(17)));
        assert_eq!(Color::parse(" default "), Some(Color::DEFAULT));
        for bad in [
            "",
            "nope",
            "#12345",
            "#gggggg",
            "rgb:1/2",
            "1,2",
            "rgb:12345/1/1",
        ] {
            assert_eq!(Color::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn display_and_serde_roundtrip() {
        for c in [
            Color::DEFAULT,
            Color::indexed(9),
            Color::rgb(0xAB, 0xCD, 0xEF),
        ] {
            let s = c.to_string();
            assert_eq!(Color::parse(&s), Some(c));
            let json = serde_json::to_string(&c).unwrap();
            assert_eq!(json, format!("\"{s}\""));
            let back: Color = serde_json::from_str(&json).unwrap();
            assert_eq!(back, c);
        }
    }
}
