use core::fmt;

/// Rendition flags of a [`Cell`](crate::Cell), packed into a `u32` bitmask.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(transparent)]
pub struct Attrs(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Underline {
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

impl Underline {
    /// The single [`Attrs`] bit that selects this underline style.
    pub const fn attrs(self) -> Attrs {
        match self {
            Underline::Single => Attrs::UNDERLINE,
            Underline::Double => Attrs::DOUBLE_UNDERLINE,
            Underline::Curly => Attrs::CURLY_UNDERLINE,
            Underline::Dotted => Attrs::DOTTED_UNDERLINE,
            Underline::Dashed => Attrs::DASHED_UNDERLINE,
        }
    }
}

impl Attrs {
    pub const EMPTY: Attrs = Attrs(0);

    pub const BOLD: Attrs = Attrs(1 << 0);
    pub const ITALIC: Attrs = Attrs(1 << 1);
    pub const FAINT: Attrs = Attrs(1 << 2);
    pub const UNDERLINE: Attrs = Attrs(1 << 3);
    pub const DOUBLE_UNDERLINE: Attrs = Attrs(1 << 4);
    pub const CURLY_UNDERLINE: Attrs = Attrs(1 << 5);
    pub const DOTTED_UNDERLINE: Attrs = Attrs(1 << 6);
    pub const DASHED_UNDERLINE: Attrs = Attrs(1 << 7);
    pub const OVERLINE: Attrs = Attrs(1 << 8);
    pub const STRIKE: Attrs = Attrs(1 << 9);
    pub const BLINK: Attrs = Attrs(1 << 10);
    pub const RAPID_BLINK: Attrs = Attrs(1 << 11);
    pub const INVERSE: Attrs = Attrs(1 << 12);
    pub const INVISIBLE: Attrs = Attrs(1 << 13);
    /// The cell holds the first half of a double-width character.
    pub const WIDE: Attrs = Attrs(1 << 14);
    /// The cell is the second half of a double-width character; its `ch` is `'\0'`.
    pub const SPACER: Attrs = Attrs(1 << 15);

    /// All five underline style bits.
    pub const ANY_UNDERLINE: Attrs = Attrs(0b1111_1000);
    pub const ANY_BLINK: Attrs = Attrs(0b1100_0000_0000);

    pub const fn contains(self, other: Attrs) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn intersects(self, other: Attrs) -> bool {
        self.0 & other.0 != 0
    }

    pub const fn union(self, other: Attrs) -> Attrs {
        Attrs(self.0 | other.0)
    }

    pub const fn without(self, other: Attrs) -> Attrs {
        Attrs(self.0 & !other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The underline style, giving preference to the most specific bit when
    /// several are set. `SGR 4:0` is expected to have cleared all of them.
    pub const fn underline(self) -> Option<Underline> {
        if self.intersects(Attrs::DASHED_UNDERLINE) {
            Some(Underline::Dashed)
        } else if self.intersects(Attrs::DOTTED_UNDERLINE) {
            Some(Underline::Dotted)
        } else if self.intersects(Attrs::CURLY_UNDERLINE) {
            Some(Underline::Curly)
        } else if self.intersects(Attrs::DOUBLE_UNDERLINE) {
            Some(Underline::Double)
        } else if self.intersects(Attrs::UNDERLINE) {
            Some(Underline::Single)
        } else {
            None
        }
    }

    pub const fn to_bits(self) -> u32 {
        self.0
    }

    pub const fn from_bits(bits: u32) -> Attrs {
        Attrs(bits)
    }

    pub fn names(self) -> impl Iterator<Item = &'static str> {
        const ALL: [(u32, &str); 16] = [
            (0, "bold"),
            (1, "italic"),
            (2, "faint"),
            (3, "underline"),
            (4, "double_underline"),
            (5, "curly_underline"),
            (6, "dotted_underline"),
            (7, "dashed_underline"),
            (8, "overline"),
            (9, "strike"),
            (10, "blink"),
            (11, "rapid_blink"),
            (12, "inverse"),
            (13, "invisible"),
            (14, "wide"),
            (15, "spacer"),
        ];
        ALL.into_iter()
            .filter(move |&(bit, _)| self.0 & (1 << bit) != 0)
            .map(|(_, name)| name)
    }
}

impl fmt::Debug for Attrs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            f.write_str("Attrs()")
        } else {
            f.debug_tuple("Attrs")
                .field(&self.names().collect::<Vec<_>>())
                .finish()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_operations() {
        let a = Attrs(Attrs::BOLD.0 | Attrs::UNDERLINE.0 | Attrs::SPACER.0);
        assert!(a.contains(Attrs::BOLD.union(Attrs::SPACER)));
        assert!(!a.contains(Attrs::ITALIC));
        assert!(a.intersects(Attrs::ANY_UNDERLINE));
        assert!(!a.intersects(Attrs::BLINK));
        assert_eq!(
            a.without(Attrs::ANY_UNDERLINE),
            Attrs(Attrs::BOLD.0 | Attrs::SPACER.0)
        );
        assert_eq!(a.union(Attrs::ITALIC).without(a), Attrs::ITALIC);
        assert!(Attrs::EMPTY.is_empty());
    }

    #[test]
    fn underline_priority_and_inverse() {
        assert_eq!(Attrs::EMPTY.underline(), None);
        for style in [
            Underline::Single,
            Underline::Double,
            Underline::Curly,
            Underline::Dotted,
            Underline::Dashed,
        ] {
            assert_eq!(style.attrs().underline(), Some(style));
            assert!(Attrs::ANY_UNDERLINE.contains(style.attrs()));
            assert_eq!(
                Attrs::BOLD
                    .union(style.attrs())
                    .without(Attrs::ANY_UNDERLINE),
                Attrs::BOLD
            );
        }
        assert_eq!(
            Attrs::from_bits(Underline::Single.attrs().0 | Underline::Curly.attrs().0).underline(),
            Some(Underline::Curly)
        );
        assert_eq!(Attrs::DASHED_UNDERLINE.underline(), Some(Underline::Dashed));
    }

    #[test]
    fn names_and_bits() {
        let a = Attrs::BOLD.union(Attrs::INVERSE);
        assert_eq!(format!("{a:?}"), "Attrs([\"bold\", \"inverse\"])");
        assert_eq!(format!("{:?}", Attrs::EMPTY), "Attrs()");
        assert_eq!(Attrs::from_bits(a.to_bits()), a);
    }
}
