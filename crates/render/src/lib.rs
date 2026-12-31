//! turtle-tty-render — paints a [`turtle_tty_vt::Screen`] with GDI, CPU only.
//!
//! The renderer keeps a 32-bit top-down DIB section ([`Surface`]) as its back
//! buffer. [`Renderer::render`] paints only the rows whose content changed
//! since the previous frame (tracked by pixel row, with a `BitBlt` shortcut
//! when the screen scrolled), and returns the dirty rectangle the GUI should
//! present with [`Surface::blit_to`]. No Direct2D/Direct3D/DXGI is involved;
//! text is drawn with `ExtTextOutW` runs, styles with pens.
//!
//! Fonts: the primary family plus an ordered list of fallback families
//! ([`RenderOptions::fallback_fonts`]). A character's font is decided with
//! `GetGlyphIndicesW` and cached per `(char, style slot)`. Fallback glyphs are
//! forced to the cell advance with an `lpDx` array so the grid stays aligned.
//!
//! Typical frame:
//!
//! ```no_run
//! # use turtle_tty_render::{Renderer, RenderOptions, ViewSettings};
//! # use turtle_tty_theme::Palette;
//! # fn body(screen: &mut turtle_tty_vt::Screen, palette: &Palette) -> Result<(), Box<dyn std::error::Error>> {
//! let mut renderer = Renderer::new(&RenderOptions::default())?;
//! let (w, h) = renderer.pixel_size_for(screen.cols().max(1), screen.rows().max(1));
//! let (_got_cols, _got_rows) = renderer.resize_pixels(w, h);
//! renderer.set_palette(palette);
//! let view = ViewSettings::default();
//! if let Some(dirty) = renderer.render(screen, &view)? {
//!     // present: renderer.backbuffer().blit_to(window_dc, dirty.left, dirty.top, dirty);
//! }
//! # Ok(())
//! # }
//! ```

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::indexing_slicing,
    reason = "GDI rendering uses signed pixel coordinates and indexed pixel buffers."
)]

mod atlas;
mod contrast;
mod font;
mod images;
mod renderer;
mod surface;
mod symbols;

pub use font::{draw_text_simple, Font, FontCache, TextQuality};
pub use renderer::{RenderOptions, Renderer, ViewSettings};
pub use surface::Surface;

pub use contrast::{blend, contrast_ratio};

use windows::Win32::Foundation::COLORREF;

/// A rectangle in back-buffer pixels: `[left, right) x [top, bottom)`.
///
/// `right`/`bottom` are exclusive, so an empty rect has
/// `left == right || top == bottom`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    /// A rect spanning `[left, right) x [top, bottom)`.
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    /// The empty rectangle at the origin.
    pub const EMPTY: Rect = Rect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };

    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    pub const fn is_empty(&self) -> bool {
        self.left >= self.right || self.top >= self.bottom
    }

    /// Smallest rectangle covering both (empty rects are ignored).
    pub fn union(a: Rect, b: Rect) -> Rect {
        if a.is_empty() {
            return b;
        }
        if b.is_empty() {
            return a;
        }
        Rect {
            left: a.left.min(b.left),
            top: a.top.min(b.top),
            right: a.right.max(b.right),
            bottom: a.bottom.max(b.bottom),
        }
    }

    /// Clips to `bounds` (the result is empty when there is no overlap).
    pub fn intersect(&self, bounds: Rect) -> Rect {
        Rect {
            left: self.left.max(bounds.left),
            top: self.top.max(bounds.top),
            right: self.right.min(bounds.right),
            bottom: self.bottom.min(bounds.bottom),
        }
    }
}

/// Converts a `0x00RRGGBB` colour to a GDI [`COLORREF`] (`0x00BBGGRR`).
pub(crate) fn colorref(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0x00FF_0000) >> 16) | (rgb & 0x0000_FF00) | ((rgb & 0x0000_00FF) << 16))
}

/// FNV-1a style mix of a `u64` word into a running hash. Used for the cheap
/// per-row content stamps; not cryptographic.
#[inline]
pub(crate) fn hash_word(state: u64, word: u64) -> u64 {
    (state ^ word).wrapping_mul(0x0000_0100_0000_01b3)
}
