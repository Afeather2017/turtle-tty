//! turtle-tty-model — the terminal grid data model.
//!
//! Shared by the VT emulator (`turtle-tty-vt`), the renderer (`turtle-tty-render`) and
//! everything that reads the screen back (capture, selection, search). It has
//! no platform dependencies.
//!
//! The line layout makes the following trade-off:
//!
//! * [`Cell`] is exactly 16 bytes and lines are contiguous `[Cell]` slices,
//!   so painting and hashing a row is a linear scan.
//! * A [`Line`] that has never been written to owns no heap allocation.
//! * Colours are stored symbolically ([`Color`] is default / palette index /
//!   RGB), so changing the theme or the palette never rewrites the grid.

pub mod attrs;
pub mod cell;
pub mod color;
pub mod line;

pub use attrs::{Attrs, Underline};
pub use cell::Cell;
pub use color::{parse_rgb, Color};
pub use line::{mark, Extra, Line, LineFlags, MAX_COLS};
