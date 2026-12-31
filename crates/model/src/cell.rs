#![expect(
    clippy::as_conversions,
    reason = "Packing and unpacking the four 32-bit cell fields uses explicit truncation."
)]

use core::fmt;

use crate::{Attrs, Color};

/// One grid cell: exactly 16 bytes, no padding.
///
/// A double-width character occupies two cells: the first carries the character
/// with [`Attrs::WIDE`], the second has `ch == '\0'` and [`Attrs::SPACER`] (and
/// the same background). Zero-width characters that follow a base character are
/// not stored here; see [`Line::extra`](crate::Line::extra).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(C)]
pub struct Cell {
    pub ch: char,
    pub fg: Color,
    pub bg: Color,
    pub attrs: Attrs,
}

impl Cell {
    /// A space with default colours and no attributes.
    pub const BLANK: Cell = Cell {
        ch: ' ',
        fg: Color::DEFAULT,
        bg: Color::DEFAULT,
        attrs: Attrs::EMPTY,
    };

    pub const fn blank() -> Cell {
        Cell::BLANK
    }

    pub const fn new(ch: char, fg: Color, bg: Color, attrs: Attrs) -> Cell {
        Cell { ch, fg, bg, attrs }
    }

    /// The same character with default colours and no attributes.
    pub const fn plain(ch: char) -> Cell {
        Cell::new(ch, Color::DEFAULT, Color::DEFAULT, Attrs::EMPTY)
    }

    pub const fn is_blank(self) -> bool {
        self.ch == ' ' && self.fg.is_default() && self.bg.is_default() && self.attrs.is_empty()
    }

    pub fn is_spacer(self) -> bool {
        self.attrs.intersects(Attrs::SPACER)
    }

    pub fn is_wide(self) -> bool {
        self.attrs.intersects(Attrs::WIDE)
    }

    /// Overwrites the cell with a space but keeps its colours and attributes
    /// (what erasing with BCE does).
    pub fn clear_char(&mut self) {
        self.ch = ' ';
        self.attrs = self.attrs.without(Attrs::WIDE.union(Attrs::SPACER));
    }

    /// The 128 raw bits of the cell, in memory order. Two cells are equal iff
    /// their bits are equal; this exists so callers can hash cells quickly.
    pub fn to_bits(self) -> u128 {
        ((self.ch as u128) << 96)
            | (u128::from(self.fg.to_bits()) << 64)
            | (u128::from(self.bg.to_bits()) << 32)
            | u128::from(self.attrs.to_bits())
    }

    pub fn from_bits(bits: u128) -> Cell {
        let chr = (bits >> 96) as u32;
        Cell {
            ch: char::from_u32(chr).unwrap_or('\0'),
            fg: Color::from_bits((bits >> 64) as u32),
            bg: Color::from_bits((bits >> 32) as u32),
            attrs: Attrs::from_bits(bits as u32),
        }
    }
}

impl fmt::Debug for Cell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Cell({:?}, fg={}, bg={}, {:?})",
            self.ch, self.fg, self.bg, self.attrs
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_and_layout() {
        assert_eq!(core::mem::size_of::<Cell>(), 16);
        assert_eq!(core::mem::align_of::<Cell>(), 4);
    }

    #[test]
    fn predicates() {
        assert!(Cell::BLANK.is_blank());
        assert!(Cell::plain(' ').is_blank());
        assert!(!Cell::plain('x').is_blank());
        assert!(!Cell::new(' ', Color::indexed(1), Color::DEFAULT, Attrs::EMPTY).is_blank());

        let wide = Cell::plain('中').attrs.union(Attrs::WIDE);
        let spacer = Cell::new('\0', Color::DEFAULT, Color::DEFAULT, Attrs::SPACER);
        assert!(wide.contains(Attrs::WIDE));
        assert!(spacer.is_spacer());
        assert!(!spacer.is_blank());
    }

    #[test]
    fn clear_char_keeps_style() {
        let mut c = Cell::new(
            'x',
            Color::indexed(3),
            Color::rgb(1, 2, 3),
            Attrs::BOLD.union(Attrs::WIDE),
        );
        c.clear_char();
        assert_eq!(c.ch, ' ');
        assert_eq!(c.attrs, Attrs::BOLD);
        assert_eq!(c.bg, Color::rgb(1, 2, 3));
    }

    #[test]
    fn bits_roundtrip() {
        for c in [
            Cell::BLANK,
            Cell::new(
                '中',
                Color::indexed(255),
                Color::rgb(9, 8, 7),
                Attrs::ITALIC.union(Attrs::SPACER),
            ),
            Cell::new('\0', Color::DEFAULT, Color::DEFAULT, Attrs::SPACER),
        ] {
            assert_eq!(Cell::from_bits(c.to_bits()), c);
        }
        assert_eq!(Cell::BLANK.to_bits(), u128::from(b' ') << 96);
    }
}
