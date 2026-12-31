//! turtle-tty — the VT/ANSI terminal emulator: parser, screen model with
//! scrollback and alternate screen, and the input side (key, mouse and paste
//! encoding). Pure Rust, no platform dependencies.
//!
//! The layout mirrors Konsole's `Vt102Emulation`:
//!
//! * [`Terminal`] owns a [`Screen`], the parser state machine, the modes, the
//!   current SGR pen, tab stops, saved cursors, character sets and the queue
//!   of [`Event`]s. [`Terminal::feed`] is the hot path: it decodes the byte
//!   stream (UTF-8 incrementally, legacy encodings through `encoding_rs`),
//!   tokenizes it with the `vt100.net` state machine and applies the result.
//!   Replies to queries (DA, DSR, DECRQM, OSC 10/11 ...) are appended to the
//!   caller's `out` buffer.
//! * [`Screen`] is the grid plus the scrollback, with the alternate buffer and
//!   stable line ids.
//! * [`encode_key`], [`Terminal::encode_paste`], [`Terminal::encode_mouse`]
//!   and [`Terminal::encode_focus`] turn user input into bytes for the
//!   application.
//!
//! The crate is `Send` throughout and never panics on malformed input.

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::indexing_slicing,
    reason = "VT parsing and grid updates use bounded byte offsets and row and column coordinates."
)]

pub use turtle_tty_model::{mark, Attrs, Cell, Color, Line, LineFlags, Underline, MAX_COLS};

mod base64;
mod images;
pub use images::{encode_image, ImagePlacement};
pub use turtle_tty_image::ImageData;
mod charset;
mod decode;
mod events;
mod grapheme;
mod keys;
pub use grapheme::{cluster_width, clusters, emoji_cell};
mod osc;
mod parser;
mod reflow;
mod screen;
mod search;
pub use search::{SearchHit, SearchSpan};
mod terminal;

pub use events::{Event, Modes, MouseEvent, MouseKind, MouseMode};
pub use keys::{encode_key, Key, Mods};
pub use screen::Screen;
pub use terminal::{Encoding, Terminal, DEFAULT_PALETTE};

pub use charset::dec_special_graphics;

use std::ops::Range;

/// Shape of the text cursor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Bar,
}

/// Where and how the cursor is drawn. `visible` is the application's choice
/// (DECTCEM, `CSI ?25 h/l`); whether the window is focused is the app's
/// business, not the terminal's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub row: u16,
    pub col: u16,
    pub shape: CursorShape,
    pub blinking: bool,
    pub visible: bool,
}

impl Default for Cursor {
    fn default() -> Cursor {
        Cursor {
            row: 0,
            col: 0,
            shape: CursorShape::Block,
            blinking: true,
            visible: true,
        }
    }
}

/// What changed since the previous frame. Lets the renderer scroll pixels
/// with `BitBlt` instead of repainting every row when output scrolls the
/// main screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameInfo {
    /// Net number of lines the content moved up on screen since the previous
    /// `take_frame_info` (positive = scrolled up, e.g. 3 for three new
    /// lines at the bottom). `0` when nothing scrolled, in the alternate
    /// screen, or while the user is scrolled back into history.
    pub scroll_delta: i32,
    /// The application asked for synchronized output (`CSI ?2026 h`) and has
    /// not ended the frame yet (or the 150 ms safety timeout has not fired).
    /// The renderer should not paint until this clears.
    pub sync_active: bool,
}

/// A position in the scrollback or on screen, by stable line id.
///
/// A line keeps its id while it is on screen and after it scrolls into
/// history, until it falls off the end of the scrollback. Ids only ever
/// increase. See [`Screen::line_id`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pos {
    pub line: u64,
    pub col: u16,
}

impl Pos {
    pub const fn new(line: u64, col: u16) -> Pos {
        Pos { line, col }
    }
}

/// A linear or rectangular selection between two positions. `end` is exclusive. A selection
/// that spans several lines includes the ends of the intermediate lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub start: Pos,
    pub end: Pos,
    pub rectangular: bool,
}

impl Selection {
    /// A selection between `a` and `b`, in either order.
    pub fn new(a: Pos, b: Pos) -> Selection {
        if a <= b {
            Selection {
                start: a,
                end: b,
                rectangular: false,
            }
        } else {
            Selection {
                start: b,
                end: a,
                rectangular: false,
            }
        }
    }

    /// Same half-open column interval on every line between the endpoints.
    pub fn rectangle(a: Pos, b: Pos) -> Selection {
        Self {
            start: Pos::new(a.line.min(b.line), a.col.min(b.col)),
            end: Pos::new(a.line.max(b.line), a.col.max(b.col)),
            rectangular: true,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.start == self.end || (self.rectangular && self.start.col == self.end.col)
    }

    pub fn contains(&self, line: u64, col: u16) -> bool {
        self.range_on(line).is_some_and(|r| r.contains(&col))
    }

    /// The columns selected on `line`, or `None`. `u16::MAX` as the end means
    /// "up to the end of the line".
    pub fn range_on(&self, line: u64) -> Option<Range<u16>> {
        if self.is_empty() || line < self.start.line || line > self.end.line {
            return None;
        }
        if self.rectangular {
            return Some(self.start.col..self.end.col);
        }
        let from = if line == self.start.line {
            self.start.col
        } else {
            0
        };
        let to = if line == self.end.line {
            self.end.col
        } else {
            u16::MAX
        };
        (from < to).then_some(from..to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn put_and_read_text() {
        let mut s = Screen::new(20, 4);
        s.put_line(1, "hello", Color::indexed(1), Color::DEFAULT, Attrs::BOLD);
        s.put_line(
            2,
            "中文ab",
            Color::DEFAULT,
            Color::rgb(1, 2, 3),
            Attrs::EMPTY,
        );
        assert_eq!(s.cols(), 20);
        assert_eq!(s.rows(), 4);
        assert_eq!(s.text(), "\nhello\n中文ab");
        let row = s.visible_line(2);
        assert!(row.cells()[0].is_wide());
        assert!(row.cells()[1].is_spacer());
        assert!(row.cells()[2].is_wide());
        assert!(row.cells()[3].is_spacer());
        assert_eq!(row.cells()[4].ch, 'a');
    }

    #[test]
    fn selection_ranges() {
        let sel = Selection::new(Pos::new(10, 5), Pos::new(8, 3));
        assert_eq!((sel.start.line, sel.start.col), (8, 3));
        assert_eq!(sel.range_on(7), None);
        assert_eq!(sel.range_on(8), Some(3..u16::MAX));
        assert_eq!(sel.range_on(9), Some(0..u16::MAX));
        assert_eq!(sel.range_on(10), Some(0..5));
        assert_eq!(sel.range_on(11), None);
        assert!(sel.contains(9, 0));
        assert!(!sel.contains(10, 5));
        assert!(Selection::new(Pos::new(1, 1), Pos::new(1, 1)).is_empty());
    }

    #[test]
    fn resize_keeps_content() {
        let mut s = Screen::new(10, 2);
        s.put_line(
            0,
            "0123456789",
            Color::DEFAULT,
            Color::DEFAULT,
            Attrs::EMPTY,
        );
        s.resize(4, 3);
        assert_eq!(s.cols(), 4);
        assert_eq!(s.rows(), 3);
        assert_eq!(s.visible_line(0).text(), "0123");
    }

    #[test]
    fn terminal_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<Terminal>();
        assert_send::<Screen>();
        assert_send::<Event>();
    }
}
