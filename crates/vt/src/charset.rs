//! Character sets (ISO 2022 designations) and the DEC Special Graphics map.
//!
//! Four slots (`G0`..`G3`) each hold a designated set. The `GL` shift selects
//! the one used for 7-bit characters (`SO`/`SI`, `ESC n`, `ESC o`); a single
//! shift (`ESC N`, `ESC O`) borrows `G2`/`G3` for one character only. Only
//! affects characters below U+0080: UTF-8 text is never remapped.

/// A designated 94-character set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Charset {
    /// US ASCII.
    #[default]
    Ascii,
    /// British: `#` is the pound sign.
    Uk,
    /// DEC Special Graphics (line drawing).
    DecGraphics,
}

/// DEC Special Graphics: the glyph for each of `0x5f..=0x7e`, in order.
///
/// Verified against Konsole's `vt100_graphics`.
const DEC_GRAPHICS: [char; 32] = [
    '\u{0020}', // 0x5f  blank
    '\u{25C6}', // 0x60  black diamond
    '\u{2592}', // 0x61  medium shade
    '\u{2409}', // 0x62  symbol for horizontal tab
    '\u{240C}', // 0x63  symbol for form feed
    '\u{240D}', // 0x64  symbol for carriage return
    '\u{240A}', // 0x65  symbol for line feed
    '\u{00B0}', // 0x66  degree sign
    '\u{00B1}', // 0x67  plus-minus sign
    '\u{2424}', // 0x68  symbol for newline
    '\u{240B}', // 0x69  symbol for vertical tab
    '\u{2518}', // 0x6a  box drawings light up and left
    '\u{2510}', // 0x6b  box drawings light down and left
    '\u{250C}', // 0x6c  box drawings light down and right
    '\u{2514}', // 0x6d  box drawings light up and right
    '\u{253C}', // 0x6e  box drawings light vertical and horizontal
    '\u{23BA}', // 0x6f  scan line 1
    '\u{23BB}', // 0x70  scan line 3
    '\u{2500}', // 0x71  box drawings light horizontal
    '\u{23BC}', // 0x72  scan line 7
    '\u{23BD}', // 0x73  scan line 9
    '\u{251C}', // 0x74  box drawings light vertical and right
    '\u{2524}', // 0x75  box drawings light vertical and left
    '\u{2534}', // 0x76  box drawings light up and horizontal
    '\u{252C}', // 0x77  box drawings light down and horizontal
    '\u{2502}', // 0x78  box drawings light vertical
    '\u{2264}', // 0x79  less-than or equal to
    '\u{2265}', // 0x7a  greater-than or equal to
    '\u{03C0}', // 0x7b  greek small letter pi
    '\u{2260}', // 0x7c  not equal to
    '\u{00A3}', // 0x7d  pound sign
    '\u{00B7}', // 0x7e  middle dot
];

/// The glyph that DEC Special Graphics substitutes for `byte` (`0x5f..=0x7e`),
/// or `None` outside that range.
pub fn dec_special_graphics(byte: u8) -> Option<char> {
    DEC_GRAPHICS
        .get((byte as usize).wrapping_sub(0x5f))
        .copied()
}

/// The character set state of the terminal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Charsets {
    /// Designated sets for `G0`..`G3`.
    sets: [Charset; 4],
    /// Which of `G0`..`G3` is shifted into `GL`.
    gl: u8,
    /// Slot borrowed by a pending single shift (`ESC N`/`ESC O`).
    single: Option<u8>,
}

impl Charsets {
    /// All slots ASCII, `G0` in `GL`, no pending single shift.
    pub fn reset(&mut self) {
        *self = Charsets::default();
    }

    /// Designates `set` for slot `slot` (0–3), as `ESC ( F` .. `ESC + F` do.
    pub fn designate(&mut self, slot: u8, set: Charset) {
        if let Some(s) = self.sets.get_mut(slot as usize) {
            *s = set;
        }
    }

    /// `SO`/`SI` (`G1`/`G0` into `GL`) and `ESC n`/`ESC o` (LS2/LS3): select
    /// `slot` into `GL` and drop a pending single shift.
    pub fn shift(&mut self, slot: u8) {
        self.gl = slot & 3;
        self.single = None;
    }

    /// `ESC N`/`ESC O` (SS2/SS3): the next character uses `slot`.
    pub fn single_shift(&mut self, slot: u8) {
        self.single = Some(slot & 3);
    }

    /// True when no mapping applies: every candidate set is ASCII.
    #[inline]
    pub fn is_plain(&self) -> bool {
        self.sets[self.gl as usize] == Charset::Ascii && self.single.is_none()
    }

    /// The set a printable 7-bit character is taken from right now.
    pub fn active(&self) -> Charset {
        let slot = self.single.unwrap_or(self.gl);
        self.sets[slot as usize & 3]
    }

    /// Maps a printable character through the active set, consuming a pending
    /// single shift.
    #[inline]
    pub fn map(&mut self, c: char) -> char {
        let active = self.active();
        self.single = None;
        match active {
            Charset::Ascii => c,
            Charset::Uk => {
                if c == '#' {
                    '\u{00A3}'
                } else {
                    c
                }
            }
            Charset::DecGraphics => {
                // ncurses draws ACS_BLOCK and the four ACS arrows as plain
                // '0', '-', '+', '.' with the alternate charset active;
                // xterm maps them (Konsole misses these).
                match c {
                    '0' => '\u{2588}',
                    ',' => '\u{2190}',
                    '+' => '\u{2192}',
                    '.' => '\u{2193}',
                    '-' => '\u{2191}',
                    _ if c as u32 <= 0x7E => dec_special_graphics(c as u8).unwrap_or(c),
                    _ => c,
                }
            }
        }
    }
}

/// Parses a charset designator byte: `0` DEC Special Graphics, `A` UK, `B`
/// ASCII. Anything else is `None` (the slot is left alone, as Konsole does).
pub(crate) fn designator(b: u8) -> Option<Charset> {
    match b {
        b'0' => Some(Charset::DecGraphics),
        b'A' => Some(Charset::Uk),
        b'B' => Some(Charset::Ascii),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphics_table() {
        assert_eq!(dec_special_graphics(b'`'), Some('\u{25C6}'));
        assert_eq!(dec_special_graphics(b'a'), Some('\u{2592}'));
        assert_eq!(dec_special_graphics(b'f'), Some('\u{00B0}'));
        assert_eq!(dec_special_graphics(b'g'), Some('\u{00B1}'));
        assert_eq!(dec_special_graphics(b'~'), Some('\u{00B7}'));
        assert_eq!(dec_special_graphics(b'j'), Some('\u{2518}'));
        assert_eq!(dec_special_graphics(b'k'), Some('\u{2510}'));
        assert_eq!(dec_special_graphics(b'l'), Some('\u{250C}'));
        assert_eq!(dec_special_graphics(b'm'), Some('\u{2514}'));
        assert_eq!(dec_special_graphics(b'n'), Some('\u{253C}'));
        assert_eq!(dec_special_graphics(b'q'), Some('\u{2500}'));
        assert_eq!(dec_special_graphics(b't'), Some('\u{251C}'));
        assert_eq!(dec_special_graphics(b'u'), Some('\u{2524}'));
        assert_eq!(dec_special_graphics(b'v'), Some('\u{2534}'));
        assert_eq!(dec_special_graphics(b'w'), Some('\u{252C}'));
        assert_eq!(dec_special_graphics(b'x'), Some('\u{2502}'));
        assert_eq!(dec_special_graphics(b'o'), Some('\u{23BA}'));
        assert_eq!(dec_special_graphics(b'p'), Some('\u{23BB}'));
        assert_eq!(dec_special_graphics(b'r'), Some('\u{23BC}'));
        assert_eq!(dec_special_graphics(b's'), Some('\u{23BD}'));
        assert_eq!(dec_special_graphics(b'y'), Some('\u{2264}'));
        assert_eq!(dec_special_graphics(b'z'), Some('\u{2265}'));
        assert_eq!(dec_special_graphics(b'{'), Some('\u{03C0}'));
        assert_eq!(dec_special_graphics(b'|'), Some('\u{2260}'));
        assert_eq!(dec_special_graphics(b'}'), Some('\u{00A3}'));
        assert_eq!(dec_special_graphics(b'_'), Some(' '));
        assert_eq!(dec_special_graphics(b'^'), None);
        assert_eq!(dec_special_graphics(0x7f), None);
        // The corners compose the classic box (separators are not in the table).
        let line = |s: &str| {
            s.bytes()
                .filter_map(dec_special_graphics)
                .collect::<String>()
        };
        assert_eq!(line("lqk"), "┌─┐");
        assert_eq!(line("x"), "│");
        assert_eq!(line("mqj"), "└─┘");
        assert_eq!(line("tqn"), "├─┼");
    }

    #[test]
    fn shifts_and_designations() {
        let mut cs = Charsets::default();
        assert!(cs.is_plain());
        cs.designate(1, Charset::DecGraphics);
        assert!(cs.is_plain(), "G1 is not active until SO");
        cs.shift(1);
        assert_eq!(cs.map('q'), '\u{2500}');
        assert_eq!(cs.map('a'), '\u{2592}');
        cs.shift(0);
        assert_eq!(cs.map('q'), 'q');

        cs.designate(2, Charset::Uk);
        cs.single_shift(2);
        assert_eq!(cs.map('#'), '\u{00A3}');
        assert_eq!(cs.map('#'), '#', "single shift lasts one character");

        cs.designate(0, Charset::Uk);
        cs.shift(0);
        assert_eq!(cs.map('#'), '\u{00A3}');
        assert_eq!(cs.map('z'), 'z');

        assert_eq!(designator(b'0'), Some(Charset::DecGraphics));
        assert_eq!(designator(b'A'), Some(Charset::Uk));
        assert_eq!(designator(b'B'), Some(Charset::Ascii));
        assert_eq!(designator(b'K'), None);

        cs.reset();
        assert_eq!(cs, Charsets::default());
        assert!(cs.is_plain());
    }
}
