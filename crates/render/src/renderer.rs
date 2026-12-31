//! [`Renderer`] — the frame engine: run-based text drawing, font fallback,
//! styles, selection, cursor and the partial-repaint logic.

use std::collections::HashMap;
use std::io;

use turtle_tty_model::{Attrs, Cell, Line, Underline};
use turtle_tty_theme::Palette;
use turtle_tty_vt::{CursorShape, Screen};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    CreatePen, DeleteObject, ExtTextOutW, LineTo, MoveToEx, Polyline, SelectObject, SetBkColor,
    SetBkMode, SetTextColor, ETO_CLIPPED, ETO_OPAQUE, ETO_OPTIONS, HGDIOBJ, HPEN, PEN_STYLE,
    PS_DASH, PS_DOT, PS_SOLID, TRANSPARENT,
};

use crate::contrast::{blend, contrasting, ensure_contrast};
use crate::font::{FontCache, TextQuality};
use crate::symbols::{Fit, Glyph};
use crate::{colorref, hash_word, Rect, Surface};

/// Font id meaning "no loaded font has this glyph": draw background only.
const NO_FONT: u16 = u16::MAX;

/// Style slot of a cell: index into the four font variants.
const SLOT_NORMAL: u8 = 0;
const SLOT_BOLD: u8 = 1;
const SLOT_ITALIC: u8 = 2;
const SLOT_BOLD_ITALIC: u8 = 3;

const FW_NORMAL: i32 = 400;
const FW_BOLD: i32 = 700;

/// How the terminal window presents the cursor and global video state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewSettings {
    /// Draw the cursor at all (DECTCEM plus the app's own focus policy).
    pub show_cursor: bool,
    /// Optional user override, independent of the application’s DECSCUSR.
    pub cursor_shape: Option<turtle_tty_vt::CursorShape>,
    /// Current phase of the cursor blink (toggles at the app's blink rate).
    pub cursor_blink_on: bool,
    /// The window has keyboard focus; an unfocused cursor is drawn dimmed.
    pub focused: bool,
    /// DECSCNM: swap foreground and background for every cell.
    pub reverse_video: bool,
    /// Current phase of the text (SGR 5/6) blink.
    pub blink_phase_on: bool,
}

impl Default for ViewSettings {
    fn default() -> ViewSettings {
        ViewSettings {
            show_cursor: true,
            cursor_shape: None,
            cursor_blink_on: true,
            focused: true,
            reverse_video: false,
            blink_phase_on: true,
        }
    }
}

/// Font and layout options for a [`Renderer`].
#[derive(Clone, Debug, PartialEq)]
pub struct RenderOptions {
    /// Primary font family, e.g. `"Consolas"`.
    pub font_family: String,
    /// Family for bold text; `None` synthesizes bold from the primary font.
    pub bold_font: Option<String>,
    /// Family for italic text; `None` synthesizes it.
    pub italic_font: Option<String>,
    /// Family for bold-italic text; `None` synthesizes it.
    pub bold_italic_font: Option<String>,
    /// Font size in points (the em height is `size * dpi / 72` pixels).
    pub font_size_pt: f32,
    pub quality: TextQuality,
    /// Families tried in order when the primary font lacks a glyph.
    pub fallback_fonts: Vec<String>,
    /// Multiplier on the font's natural line height (`1.0` = exact metrics).
    pub line_spacing: f32,
    /// DPI used to convert points to pixels (typically 96 or the monitor's).
    pub dpi: u32,
    /// Extra pixels left/right of the grid.
    pub pad_x: i32,
    /// Extra pixels above/below the grid.
    pub pad_y: i32,
}

impl Default for RenderOptions {
    fn default() -> RenderOptions {
        RenderOptions {
            font_family: "Consolas".to_string(),
            bold_font: None,
            italic_font: None,
            bold_italic_font: None,
            font_size_pt: 12.0,
            quality: TextQuality::ClearType,
            fallback_fonts: vec![
                "PowerlineExtraSymbols".to_string(),
                "Microsoft YaHei UI".to_string(),
                "Segoe UI Emoji".to_string(),
                "Segoe UI Symbol".to_string(),
            ],
            line_spacing: 1.0,
            dpi: 96,
            pad_x: 0,
            pad_y: 0,
        }
    }
}

/// The pixels in a buffer row. Rotate stamps together with the pixels
/// on a scroll. Logical line IDs alone are insufficient for scrollback,
/// reverse scrolling, and inserted or deleted lines in a partial region.
#[derive(Clone, Copy, PartialEq)]
struct RowStamp {
    /// Hash of the row's cells (`Cell::to_bits`) and line flags.
    content: u64,
    images: u64,
    /// Selected column range on this row (end clamped to the grid width).
    sel: Option<(u16, u16)>,
    /// Cursor mix (0 = no cursor painted on this row).
    cursor: u64,
    reverse: bool,
    /// Blink phase used when painted; constant for rows without blink cells.
    blink_phase: bool,
    palette_gen: u32,
    cols: u16,
}

/// Per-cell resolved paint information for the row being painted.
#[derive(Clone, Copy)]
struct CellPaint {
    ch: char,
    fg: u32,
    bg: u32,
    /// Draw glyphs (cell is visible and its font has the glyph).
    text: bool,
    /// First half of a double-width pair.
    wide_start: bool,
    /// Second half of a double-width pair (covered by the pair's rectangle).
    spacer: bool,
    /// The wide/spacer width kind, part of the run key.
    wide_kind: bool,
    font: u16,
    slot: u8,
    fit: Option<Fit>,
    underline: Option<Underline>,
    overline: bool,
    strike: bool,
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct RunKey {
    fg: u32,
    bg: u32,
    font: u16,
    fit: Option<Fit>,
    underline: Option<Underline>,
    overline: bool,
    strike: bool,
    /// Background-only (invisible, blink-off or missing glyph).
    bg_only: bool,
    wide_kind: bool,
}

/// Short terminal spans often recur with precisely the same colours and
/// styles (prompts, diffs, file names, tabular data). Cache the original
/// GDI pixels including ClearType, clipping, overhangs and decorations.
/// Two generations keep hot spans alive without an unbounded scroll log.
#[derive(Default)]
struct SpanCache {
    current: SpanMap,
    previous: SpanMap,
    bytes: usize,
    count: usize,
}

type SpanMap = HashMap<(RunKey, i32), HashMap<Box<[u16]>, Box<[u32]>>>;

impl SpanCache {
    fn get(&self, key: (RunKey, i32), units: &[u16]) -> Option<&[u32]> {
        self.current
            .get(&key)
            .and_then(|spans| spans.get(units))
            .or_else(|| self.previous.get(&key).and_then(|spans| spans.get(units)))
            .map(|pixels| &**pixels)
    }

    fn insert(&mut self, key: (RunKey, i32), units: &[u16], pixels: Box<[u32]>) {
        let size = pixels.len() * 4;
        if self.count == 4096 || self.bytes + size > 6 * 1024 * 1024 {
            self.previous = std::mem::take(&mut self.current);
            self.bytes = 0;
            self.count = 0;
        }
        if self
            .current
            .entry(key)
            .or_default()
            .insert(units.into(), pixels)
            .is_some()
        {
            return;
        }
        self.bytes += size;
        self.count += 1;
    }
}

/// Runs with compatible fonts and colours can be rasterised together
/// on a single scan line, separated by spaces. Copy only their clipped
/// rectangles back to the terminal, so overhangs never leak into neighbours.
#[derive(Clone, Copy)]
struct Field {
    key: RunKey,
    x: i32,
    y: i32,
    width: i32,
    offset: usize,
    count: usize,
    source_x: usize,
}

#[derive(Default)]
struct Batch {
    scratch: Option<Surface>,
    groups: HashMap<(u16, u32, u32, bool), Vec<Field>>,
    text: Vec<u16>,
    dx: Vec<i32>,
    enabled: bool,
}

struct Run {
    key: RunKey,
    x0: i32,
    x1: i32,
    unit_start: usize,
    unit_end: usize,
    /// The run needs an `lpDx` array (proportional font, wide or astral
    /// chars); monospace runs advance correctly without one.
    needs_dx: bool,
}

#[derive(Clone, Copy)]
struct CursorHere {
    col: u16,
    shape: CursorShape,
    drawn: bool,
    focused: bool,
}

enum Job {
    Line(PEN_STYLE, i32),
    Curly(i32),
}

/// Paints a [`turtle_tty_vt::Screen`] into an off-screen DIB section, one frame at
/// a time, tracking a dirty rectangle. Create one per terminal pane.
///
/// Not `Send`: GDI DCs are thread-affine, so create, render and drop the
/// renderer on the GUI thread.
pub struct Renderer {
    opts: RenderOptions,
    palette: Palette,
    palette_gen: u32,
    /// Effective selection background (blended default when the theme gave
    /// none) and foreground.
    sel_bg: u32,
    sel_fg: Option<u32>,
    highlights: std::collections::HashMap<u64, Vec<(std::ops::Range<u16>, bool)>>,

    surface: Surface,
    cache: FontCache,
    em_px: i32,
    cell_w: i32,
    cell_h: i32,
    /// Offset from the cell top to the glyph top (centres the line box).
    y_off: i32,
    tm_height: i32,

    /// (family index, slot) -> font id. Family 0 is the primary set, 1.. the
    /// fallbacks.
    slot_fonts: HashMap<(u8, u8), Option<u16>>,
    /// Most output is ASCII. Avoid hashing a (char, slot) pair for every cell.
    ascii_fonts: [[Option<u16>; 128]; 4],
    /// (char, slot) -> font id or `NO_FONT`.
    char_fonts: HashMap<(char, u8), u16>,

    buf_cols: u16,
    buf_rows: u16,
    stamps: Vec<Option<RowStamp>>,
    spans: SpanCache,
    atlas: crate::atlas::Atlas,
    atlas_hits: u64,
    use_cache: bool,
    batch: Batch,
    cache_hits: u64,
    contrast_cache: HashMap<u64, u32>,
    last_contrast: Option<(u64, u32)>,

    text_buf: Vec<u16>,
    dx_buf: Vec<i32>,
    row_paint: Vec<CellPaint>,
    row_extras: Vec<(u16, char, u16, u32)>, // col, char, font, fg

    runs_drawn: u64,
    dc_font: u16,
    dc_fg: u32,
    dc_bg: u32,
    pens: Vec<((u32, u8, i32), HPEN)>, // (colour, style, width) -> pen
    pad_dirty: bool,
    pad_reverse: bool,
    last_error: Option<String>,
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // SAFETY: select a stock pen before dropping our own pens.
        use windows::Win32::Graphics::Gdi::{GetStockObject, BLACK_PEN};
        unsafe {
            SelectObject(self.surface.hdc(), GetStockObject(BLACK_PEN));
        }
        unsafe {
            for &(_, pen) in &self.pens {
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
        }
    }
}

impl Renderer {
    /// Creates the fonts and a 1x1 back buffer. Errors with a readable
    /// message when the primary font family does not exist or GDI is not
    /// usable. Call [`Renderer::resize_pixels`] before the first frame.
    pub fn new(opts: &RenderOptions) -> Result<Renderer, String> {
        let opts = opts.clone();
        Self::validate_opts(&opts)?;
        let surface = Surface::new(1, 1)?;
        let cache = FontCache::new()?;
        let em_px = em_height(&opts);
        let mut renderer = Renderer {
            opts,
            palette: default_palette(),
            palette_gen: 0,
            sel_bg: 0xFFFFFF,
            sel_fg: None,
            highlights: Default::default(),
            cache,
            em_px,
            cell_w: 1,
            cell_h: 1,
            y_off: 0,
            tm_height: 1,
            slot_fonts: HashMap::new(),
            ascii_fonts: [[None; 128]; 4],
            char_fonts: HashMap::new(),
            surface,
            buf_cols: 0,
            buf_rows: 0,
            stamps: Vec::new(),
            spans: SpanCache::default(),
            atlas: Default::default(),
            atlas_hits: 0,
            use_cache: true,
            batch: Batch::default(),
            cache_hits: 0,
            contrast_cache: HashMap::new(),
            last_contrast: None,
            text_buf: Vec::with_capacity(256),
            dx_buf: Vec::with_capacity(256),
            row_paint: Vec::with_capacity(256),
            row_extras: Vec::new(),
            runs_drawn: 0,
            dc_font: NO_FONT,
            dc_fg: u32::MAX,
            dc_bg: u32::MAX,
            pens: Vec::new(),
            pad_dirty: true,
            pad_reverse: false,
            last_error: None,
        };
        renderer.sel_bg = renderer.palette.selection_background;
        renderer.rebuild_fonts()?;
        Ok(renderer)
    }

    fn validate_opts(opts: &RenderOptions) -> Result<(), String> {
        if !(opts.font_size_pt > 0.0) || opts.font_size_pt > 500.0 {
            return Err(format!(
                "font_size_pt {} is out of range",
                opts.font_size_pt
            ));
        }
        if opts.dpi == 0 || opts.dpi > 4096 {
            return Err(format!("dpi {} is out of range", opts.dpi));
        }
        if !(opts.line_spacing > 0.0) || opts.line_spacing > 5.0 {
            return Err(format!(
                "line_spacing {} is out of range",
                opts.line_spacing
            ));
        }
        if opts.pad_x < 0 || opts.pad_y < 0 {
            return Err("pad_x/pad_y must not be negative".to_string());
        }
        if opts.font_family.trim().is_empty() {
            return Err("font_family must not be empty".to_string());
        }
        Ok(())
    }

    /// The options this renderer was built with.
    pub fn options(&self) -> &RenderOptions {
        &self.opts
    }

    /// Replaces the options: recreates (or reuses cached) fonts, recomputes
    /// the cell metrics and invalidates the frame cache. The grid size is
    /// re-fitted to the current surface size.
    pub fn set_options(&mut self, opts: &RenderOptions) -> Result<(), String> {
        let opts = opts.clone();
        Self::validate_opts(&opts)?;
        // Only touch our state once every fallible step has a plan.
        let old = (self.opts.clone(), self.em_px);
        self.opts = opts;
        self.em_px = em_height(&self.opts);
        match self.rebuild_fonts() {
            Ok(()) => Ok(()),
            Err(e) => {
                self.opts = old.0;
                self.em_px = old.1;
                let _ = self.rebuild_fonts();
                Err(e)
            }
        }
    }

    /// (Re)loads the primary font set and recomputes cell metrics.
    fn rebuild_fonts(&mut self) -> Result<(), String> {
        self.spans = SpanCache::default();
        self.atlas = Default::default();
        self.slot_fonts.clear();
        let family = self.opts.font_family.clone();
        let quality = self.opts.quality;
        let em = self.em_px;
        let normal = self.cache.get_id(&family, em, FW_NORMAL, false, quality)?;
        let mut load_slot =
            |override_name: &Option<String>, weight: i32, italic: bool| -> Option<u16> {
                let name = override_name.clone().unwrap_or_else(|| family.clone());
                match self.cache.get_id(&name, em, weight, italic, quality) {
                    Ok(id) => Some(id),
                    // Explicit family missing: synthesize from the primary.
                    Err(_) => self.cache.try_get_id(&family, em, weight, italic, quality),
                }
            };
        self.slot_fonts.insert((0, SLOT_NORMAL), Some(normal));
        self.slot_fonts.insert(
            (0, SLOT_BOLD),
            load_slot(&self.opts.bold_font, FW_BOLD, false),
        );
        self.slot_fonts.insert(
            (0, SLOT_ITALIC),
            load_slot(&self.opts.italic_font, FW_NORMAL, true),
        );
        self.slot_fonts.insert(
            (0, SLOT_BOLD_ITALIC),
            load_slot(&self.opts.bold_italic_font, FW_BOLD, true),
        );

        self.cell_w = self.cache.measure_cell_width(normal);
        let tm_height = self.cache.font(normal).height.max(1);
        self.tm_height = tm_height;
        self.cell_h = ((tm_height as f32 * self.opts.line_spacing).round() as i32).max(1);
        self.y_off = ((self.cell_h - tm_height) / 2).max(0);
        if self.cell_w <= 0 || self.cell_h <= 0 {
            return Err(format!(
                "font '{}' produced unusable metrics ({}x{})",
                family, self.cell_w, self.cell_h
            ));
        }
        // Metrics may have changed: refit the grid and repaint.
        self.ascii_fonts = [[None; 128]; 4];
        self.char_fonts.clear();
        let (w, h) = (self.surface.width(), self.surface.height());
        let (cols, rows) = grid_fit(
            w,
            h,
            (self.cell_w, self.cell_h),
            (self.opts.pad_x, self.opts.pad_y),
        );
        self.buf_cols = cols;
        self.buf_rows = rows;
        self.stamps.clear();
        self.pad_dirty = true;
        self.dc_font = NO_FONT;
        Ok(())
    }

    /// The cell size in integer pixels (width, height).
    pub fn cell_size(&self) -> (i32, i32) {
        (self.cell_w, self.cell_h)
    }

    /// Sizes the back buffer to `w` x `h` pixels and returns the grid that
    /// fits inside the padding. Returns `(0, 0)` when the DIB section cannot
    /// be allocated; the error text is then available from `take_error`.
    pub fn resize_pixels(&mut self, w: i32, h: i32) -> (u16, u16) {
        if let Err(e) = self.surface.resize(w.max(1), h.max(1)) {
            self.last_error = Some(e);
            return (0, 0);
        }
        self.last_error = None;
        let (cols, rows) = grid_fit(
            self.surface.width(),
            self.surface.height(),
            (self.cell_w, self.cell_h),
            (self.opts.pad_x, self.opts.pad_y),
        );
        self.buf_cols = cols;
        self.buf_rows = rows;
        self.stamps.clear();
        self.pad_dirty = true;
        self.dc_font = NO_FONT;
        (cols, rows)
    }

    /// The last error from `resize_pixels`, if any.
    pub fn take_error(&mut self) -> Option<String> {
        self.last_error.take()
    }

    /// Exact client size (including padding) needed to show `cols x rows`
    /// cells — for sizing the window around the grid.
    pub fn pixel_size_for(&self, cols: u16, rows: u16) -> (i32, i32) {
        (
            self.opts.pad_x * 2 + cols as i32 * self.cell_w,
            self.opts.pad_y * 2 + rows as i32 * self.cell_h,
        )
    }

    /// Installs a palette. Cheap when unchanged; otherwise bumps the palette
    /// generation so every row is re-resolved next frame.
    pub fn set_palette(&mut self, palette: &Palette) {
        if *palette == self.palette {
            return;
        }
        self.palette = palette.clone();
        self.palette_gen = self.palette_gen.wrapping_add(1);
        self.spans = SpanCache::default();
        self.atlas = Default::default();
        self.contrast_cache.clear();
        self.last_contrast = None;
        self.pad_dirty = true;
        self.sel_bg = if palette.selection_background == palette.background {
            // The theme gave no selection colour: blend the foreground 30%
            // over the background.
            blend(palette.foreground, palette.background, 0.30)
        } else {
            palette.selection_background
        };
        self.sel_fg = palette.selection_foreground;
        self.stamps.clear();
    }

    /// The palette currently in use.
    pub fn palette(&self) -> &Palette {
        &self.palette
    }

    /// Forces a full repaint on the next frame.
    pub fn invalidate(&mut self) {
        self.stamps.clear();
        self.pad_dirty = true;
    }

    /// The back buffer. Present with `blit_to`.
    pub fn backbuffer(&self) -> &Surface {
        &self.surface
    }

    /// Number of text spans painted so far (including cache hits, extras and cursor text).
    /// For tests and profiling.
    pub fn runs_drawn(&self) -> u64 {
        self.runs_drawn
    }

    /// Test hook: forces the next frame to behave as if the screen had
    /// Number of short text spans served from the GDI pixel cache.
    pub fn cached_runs(&self) -> u64 {
        self.cache_hits
    }

    /// Short spans served by cached GDI glyphs since creation.
    pub fn atlas_hits(&self) -> u64 {
        self.atlas_hits
    }

    /// Paints a frame. Returns the dirty rectangle, or `None` when nothing
    /// changed (including while synchronized output is active — the frame is
    /// not consumed then).
    pub fn render(&mut self, screen: &mut Screen, view: &ViewSettings) -> io::Result<Option<Rect>> {
        if screen.frame_info().sync_active {
            return Ok(None); // do not consume the frame delta
        }
        let frame = screen.take_frame_info();
        self.paint_frame(screen, view, frame.scroll_delta)
    }

    pub fn highlight_search(&mut self, hits: &[turtle_tty_vt::SearchHit], current: usize) {
        self.highlights.clear();
        for (index, hit) in hits.iter().enumerate() {
            for span in &hit.spans {
                self.highlights
                    .entry(span.line)
                    .or_default()
                    .push((span.cols.clone(), index == current));
            }
        }
        self.invalidate();
    }

    fn paint_frame(
        &mut self,
        screen: &Screen,
        view: &ViewSettings,
        delta: i32,
    ) -> io::Result<Option<Rect>> {
        let grid_x = self.opts.pad_x;
        let grid_y = self.opts.pad_y;
        let cols = (screen.cols() as i32).min(self.buf_cols as i32).max(0) as u16;
        let rows = (screen.rows() as i32).min(self.buf_rows as i32).max(0) as u16;
        let grid_w = cols as i32 * self.cell_w;
        let grid_h = rows as i32 * self.cell_h;
        let mut dirty = Rect::EMPTY;

        // Margin bands (padding plus any area outside the grid) in the
        // (possibly reversed) default background.
        if self.pad_dirty || view.reverse_video != self.pad_reverse {
            let margin = if view.reverse_video {
                self.palette.foreground
            } else {
                self.palette.background
            };
            let (w, h) = (self.surface.width(), self.surface.height());
            let grid = Rect::new(grid_x, grid_y, grid_x + grid_w, grid_y + grid_h);
            for band in margin_bands(grid, w, h) {
                if !band.is_empty() {
                    self.surface.fill_rect(band, margin);
                    dirty = Rect::union(dirty, band);
                }
            }
            self.pad_dirty = false;
            self.pad_reverse = view.reverse_video;
        }

        // SAFETY: the surface DC is valid; transparent background mode makes
        // the run rectangle the only background painting (ETO_OPAQUE).
        unsafe {
            let _ = SetBkMode(self.surface.hdc(), TRANSPARENT);
        }

        self.stamps.resize(rows as usize, None);

        // Scroll shortcut: shift pixels up, repaint only the new rows.
        if delta > 0 && !screen.is_scrolled_back() && rows > 0 {
            let k = delta.min(rows as i32);
            if k > 0 {
                let dy = k * self.cell_h;
                let area = Rect::new(grid_x, grid_y, grid_x + grid_w, grid_y + grid_h);
                if !self.surface.scroll_up(dy, area) {
                    return Err(io::Error::new(io::ErrorKind::Other, "scroll BitBlt failed"));
                }
                self.stamps.rotate_left(k as usize);
                self.stamps[rows as usize - k as usize..].fill(None);
                dirty = Rect::union(
                    dirty,
                    Rect::new(grid_x, grid_y, grid_x + grid_w, grid_y + grid_h - dy),
                );
            }
        }

        // Cursor bookkeeping for this frame.
        let mut cur = screen.cursor();
        if let Some(shape) = view.cursor_shape {
            cur.shape = shape;
        }
        let drawn = view.show_cursor && cur.visible && (!cur.blinking || view.cursor_blink_on);
        let cursor_row =
            (view.show_cursor && cur.visible && (cur.row as i32) < rows as i32).then_some(cur.row);
        let mut cursor_mix = hash_word(0xcbf2_9ce4_8422_2325, self.palette_gen as u64);
        for word in [
            cur.col as u64,
            ((cur.shape as u64) << 32) | cur.row as u64,
            drawn as u64,
            view.focused as u64,
            view.cursor_blink_on as u64,
        ] {
            cursor_mix = hash_word(cursor_mix, word);
        }
        let cursor_here = cursor_row.map(|_| CursorHere {
            col: cur.col,
            shape: cur.shape,
            drawn,
            focused: view.focused,
        });

        // Row pass. Reuse a small DIB for a line of new short spans.
        let scratch_width = 4096;
        let batch = &mut self.batch;
        // Grayscale GDI can change antialiasing at run boundaries when
        // text is joined. Keep its original text calls.
        let group_spans = self.use_cache
            && self.opts.quality == TextQuality::ClearType
            && self.cell_h <= 48
            && cols >= 48
            && rows >= 4;
        if group_spans {
            if batch
                .scratch
                .as_ref()
                .is_none_or(|s| s.height() != self.cell_h)
            {
                batch.scratch = Surface::new(scratch_width, self.cell_h).ok();
            }
        }
        batch.enabled = group_spans
            && batch
                .scratch
                .as_ref()
                .is_some_and(|s| s.height() == self.cell_h);
        batch.text.clear();
        batch.dx.clear();
        let sel = screen.selection().copied();
        for r in 0..rows {
            let id = screen.line_id(r);
            let sel_range = sel
                .as_ref()
                .and_then(|s| s.range_on(id))
                .map(|rg| (rg.start, rg.end.min(cols)));
            let with_cursor = cursor_row == Some(r);
            let rect = self.paint_row(
                screen,
                view,
                r,
                sel_range,
                if with_cursor { cursor_mix } else { 0 },
                if with_cursor { cursor_here } else { None },
                cols,
                grid_x,
                grid_y,
            )?;
            if let Some(rect) = rect {
                dirty = Rect::union(dirty, rect);
            }
        }

        if !self.batch.text.is_empty() {
            self.paint_batch();
        }
        Ok((!dirty.is_empty()).then_some(dirty))
    }

    /// Paints one row if its stamp differs from the cached one.
    #[allow(clippy::too_many_arguments)]
    fn paint_row(
        &mut self,
        screen: &Screen,
        view: &ViewSettings,
        row: u16,
        sel_range: Option<(u16, u16)>,
        cursor_stamp: u64,
        cursor_here: Option<CursorHere>,
        cols: u16,
        grid_x: i32,
        grid_y: i32,
    ) -> io::Result<Option<Rect>> {
        let line = screen.visible_line(row);
        let (hash, has_blink) = row_signature(line, cols);
        let images = screen.image_strips(row).fold(0, |h, (p, offset)| {
            hash_word(
                hash_word(h, p.id),
                (u64::from(offset) << 1) | u64::from(p.data.is_some()),
            )
        });
        let stamp = RowStamp {
            images,
            content: hash,
            sel: sel_range,
            cursor: cursor_stamp,
            reverse: view.reverse_video,
            blink_phase: !has_blink || view.blink_phase_on,
            palette_gen: self.palette_gen,
            cols,
        };
        if self.stamps[row as usize] == Some(stamp) {
            return Ok(None);
        }

        let y = grid_y + row as i32 * self.cell_h;
        let row_rect = Rect::new(
            grid_x,
            y,
            grid_x + cols as i32 * self.cell_w,
            y + self.cell_h,
        );

        let id = screen.line_id(row);
        let blank = images == 0
            && !self.highlights.contains_key(&id)
            && sel_range.is_none()
            && !line.has_extras()
            && line.is_blank();
        if !blank || cursor_here.is_some() {
            self.analyze_row(line, cols, sel_range, view, id);
        }
        if blank {
            // Single fill; no runs, no extras.
            let bg = if view.reverse_video {
                self.palette.foreground
            } else {
                self.palette.background
            };
            self.surface.fill_rect(row_rect, bg);
        } else {
            let can_batch = self.batch.enabled;
            self.batch.enabled &=
                cursor_here.is_none() && self.row_extras.is_empty() && !line.has_extras();
            if images != 0 {
                for i in 0..cols as usize {
                    let x = grid_x + i as i32 * self.cell_w;
                    self.surface.fill_rect(
                        Rect::new(x, y, x + self.cell_w, y + self.cell_h),
                        self.row_paint[i].bg,
                    );
                }
                for (p, offset) in screen.image_strips(row) {
                    if let Some(data) = &p.data {
                        self.surface.image_strip(
                            data,
                            grid_x + i32::from(p.col) * self.cell_w,
                            y,
                            i32::from(p.cols) * self.cell_w,
                            p.target_rows.map(|n| i32::from(n) * self.cell_h),
                            i32::from(offset) * self.cell_h,
                            self.cell_h,
                            grid_x + i32::from(cols) * self.cell_w,
                        );
                    }
                }
                // Selected and highlighted cells use their resolved opaque
                // colours, with the same text contrast as ordinary rows.
                for i in 0..cols {
                    if sel_range.is_some_and(|(a, b)| (a..b).contains(&i))
                        || self
                            .highlights
                            .get(&id)
                            .is_some_and(|h| h.iter().any(|(r, _)| r.contains(&i)))
                    {
                        let x = grid_x + i32::from(i) * self.cell_w;
                        self.surface.fill_rect(
                            Rect::new(x, y, x + self.cell_w, y + self.cell_h),
                            self.row_paint[i as usize].bg,
                        );
                    }
                }
            }
            self.paint_row_content(grid_x, y, cols, images != 0);
            self.batch.enabled = can_batch;
            self.draw_extras(grid_x, y);
            for (col, tail) in line.extras() {
                if col < cols && turtle_tty_vt::emoji_cell(line, col) {
                    let cp = self.row_paint[col as usize];
                    if cp.text {
                        self.draw_cluster(
                            cp,
                            tail,
                            grid_x + i32::from(col) * self.cell_w,
                            y,
                            cp.fg,
                            cp.bg,
                        );
                    }
                }
            }
        }
        if let Some(cursor) = cursor_here {
            self.draw_cursor(&cursor, cols, grid_x, y, line);
        }
        self.stamps[row as usize] = Some(stamp);
        Ok(Some(row_rect))
    }

    /// Resolves the dirty row into `row_paint`/`row_extras`.
    fn analyze_row(
        &mut self,
        line: &Line,
        cols: u16,
        sel_range: Option<(u16, u16)>,
        view: &ViewSettings,
        id: u64,
    ) {
        self.row_paint.clear();
        self.row_extras.clear();
        let cells = line.cells();
        let blink_on = view.blink_phase_on;
        let reverse = view.reverse_video;
        for i in 0..cols as usize {
            let mut cell = cells.get(i).copied().unwrap_or(Cell::BLANK);
            // Clipping, resize or overwriting a spacer may leave a lone
            // wide lead. Never let that glyph overlap the next paint run.
            if cell.is_wide()
                && (i + 1 >= cols as usize || !cells.get(i + 1).is_some_and(|c| c.is_spacer()))
            {
                cell.clear_char();
            }
            let selected = sel_range.is_some_and(|rg| {
                i + usize::from(cell.is_wide()) >= rg.0 as usize && i < rg.1 as usize
            });
            let cp = self.resolve_cell(cell, selected, reverse, blink_on);
            self.row_paint.push(cp);
        }
        if let Some(spans) = self.highlights.get(&id) {
            for (range, active) in spans {
                for col in range.start..range.end.min(cols) {
                    if sel_range.is_some_and(|(x, y)| (x..y).contains(&col)) {
                        continue;
                    }
                    let cell = &mut self.row_paint[col as usize];
                    cell.bg = if *active { 0xffad42 } else { 0x93d9ed };
                    cell.fg = 0x15202b;
                }
            }
        }
        // Zero-width extras are drawn on top of their base cell.
        for (col, text) in line.extras() {
            let col = col as usize;
            if col >= cols as usize {
                continue;
            }
            let base = self.row_paint[col]; // Copy
            if !base.text || turtle_tty_vt::emoji_cell(line, col as u16) {
                continue; // invisible or blink-off base: skip the mark too
            }
            for ch in text.chars() {
                let font = self.font_for(ch, base.slot);
                if font != NO_FONT {
                    self.row_extras.push((col as u16, ch, font, base.fg));
                }
            }
        }
    }

    /// Resolves one cell to paint colours/style. Order: palette resolve,
    /// reverse video, selection (ignores INVERSE), inverse, faint,
    /// blink/invisible, minimum contrast.
    fn resolve_cell(
        &mut self,
        cell: Cell,
        selected: bool,
        reverse: bool,
        blink_on: bool,
    ) -> CellPaint {
        let mut fg = self.palette.resolve(cell.fg);
        let mut bg = self.palette.resolve_background(cell.bg);
        let attrs = cell.attrs;
        let wide_start = attrs.intersects(Attrs::WIDE);
        let spacer = attrs.intersects(Attrs::SPACER);
        if reverse {
            core::mem::swap(&mut fg, &mut bg);
        }
        if selected {
            bg = self.sel_bg;
            fg = self.sel_fg.unwrap_or(fg);
        } else if attrs.intersects(Attrs::INVERSE) {
            core::mem::swap(&mut fg, &mut bg);
        }
        if attrs.intersects(Attrs::FAINT) {
            fg = blend(fg, bg, 0.5);
        }
        let visible = !attrs.intersects(Attrs::INVISIBLE)
            && !(attrs.intersects(Attrs::ANY_BLINK) && !blink_on);
        let underline = attrs.underline();
        let overline = attrs.intersects(Attrs::OVERLINE);
        let strike = attrs.intersects(Attrs::STRIKE);
        let slot = slot_of(attrs);
        let ch = cell.ch;
        let (font, text) = if !visible || ch == '\0' {
            (NO_FONT, false)
        } else {
            let font = self.font_for(ch, slot);
            (font, font != NO_FONT)
        };
        let fit = if text && !ch.is_ascii() && !wide_start && !spacer {
            Fit::for_glyph(ch, &self.cache.font(font).family)
        } else {
            None
        };
        // A Powerline separator joins two backgrounds. Even identical
        // colours are intentional (e.g. an inactive tmux segment).
        if visible && fit != Some(Fit::Separator) {
            fg = self.ensure_contrast(fg, bg);
        }
        CellPaint {
            ch,
            fit,
            fg,
            bg,
            text,
            wide_start,
            spacer,
            wide_kind: wide_start || spacer,
            font,
            slot,
            underline: if visible { underline } else { None },
            overline: visible && overline,
            strike: visible && strike,
        }
    }

    /// Builds and draws the `ExtTextOutW` runs for the prepared row.
    fn paint_row_content(&mut self, grid_x: i32, y: i32, cols: u16, transparent: bool) {
        let cw = self.cell_w;
        self.text_buf.clear();
        self.dx_buf.clear();
        let mut run: Option<Run> = None;
        let mut prev_wide_start = false;
        for i in 0..cols as usize {
            let cp = self.row_paint[i]; // Copy
            let cell_x = grid_x + i as i32 * cw;
            // A spacer whose wide partner was just painted is covered by
            // that glyph's two-cell rectangle.
            let covered_spacer = cp.spacer && prev_wide_start;
            prev_wide_start = cp.wide_start;
            if covered_spacer {
                // The leading cell already advanced by two columns.
                continue;
            }

            let key = RunKey {
                fg: cp.fg,
                bg: cp.bg,
                font: cp.font,
                fit: cp.fit,
                underline: cp.underline,
                overline: cp.overline,
                strike: cp.strike,
                bg_only: !cp.text,
                wide_kind: cp.wide_kind,
            };
            let advance = if cp.wide_start { 2 * cw } else { cw };

            match run.as_mut() {
                Some(r) if key.fit.is_none() && r.key == key => r.x1 += advance,
                _ => {
                    if let Some(done) = run.take() {
                        self.flush_run(&done, y, transparent);
                    }
                    run = Some(Run {
                        key,
                        x0: cell_x,
                        x1: cell_x + advance,
                        unit_start: self.text_buf.len(),
                        unit_end: self.text_buf.len(),
                        needs_dx: false,
                    });
                }
            }
            if cp.text {
                if let Some(r) = run.as_mut() {
                    if self.push_units(cp) {
                        r.needs_dx = true;
                    }
                    r.unit_end = self.text_buf.len();
                }
            }
        }
        if let Some(done) = run.take() {
            self.flush_run(&done, y, transparent);
        }
    }

    /// Appends a cell's UTF-16 units and per-unit advances (`lpDx` forces
    /// every glyph to the cell advance, which keeps fallback and wide glyphs
    /// aligned to the grid). Returns whether this cell requires the array
    /// (proportional font, wide or astral char).
    fn push_units(&mut self, cp: CellPaint) -> bool {
        let mut units = [0u16; 2];
        let n = encode_units(cp.ch, &mut units);
        let wide = cp.wide_start;
        let dx_needed = wide || n > 1 || !self.cache.advances_by_cell_width(cp.font, self.cell_w);
        let adv = if wide { 2 * self.cell_w } else { self.cell_w };
        self.text_buf.extend_from_slice(&units[..n]);
        match n {
            1 => self.dx_buf.push(adv),
            _ => {
                self.dx_buf.push(adv);
                self.dx_buf.push(0);
            }
        }
        dx_needed
    }

    /// Draws one run: opaque background rectangle, glyphs with per-cell
    /// advances, then the decoration lines.
    fn flush_run(&mut self, run: &Run, y: i32, transparent: bool) {
        let rect = RECT {
            left: run.x0,
            top: y,
            right: run.x1,
            bottom: y + self.cell_h,
        };
        let units = run.unit_end - run.unit_start;
        let w = (run.x1 - run.x0) as usize;
        let h = self.cell_h as usize;
        let stride = self.surface.width() as usize;
        let start = y as usize * stride + run.x0 as usize;
        // A common glyph sequence must also occupy the same cell width.
        // Keep long runs on the native path. Thick pens and curls can
        // overhang the rectangle and are rendered directly.
        let cacheable = !transparent
            && self.use_cache
            && units > 0
            && units <= 40
            && w * h <= 8192
            && run.x1 <= self.surface.width()
            && y + self.cell_h <= self.surface.height()
            && (run.key.underline.is_none()
                || (h < 24 && h >= 12 && run.key.underline == Some(Underline::Single)))
            && !run.key.strike
            && !run.key.overline;
        let key = (run.key, run.x1 - run.x0);
        if cacheable {
            let text = &self.text_buf[run.unit_start..run.unit_end];
            if let Some(tile) = self.spans.get(key, text) {
                let pixels = self.surface.pixels_mut();
                for (dst, src) in pixels[start..].chunks_mut(stride).zip(tile.chunks_exact(w)) {
                    dst[..w].copy_from_slice(src);
                }
                self.cache_hits += 1;
                self.runs_drawn += 1;
                return;
            }
        }
        if cacheable
            && self.opts.quality != TextQuality::Grayscale
            && !run.needs_dx
            && run.key.underline.is_none()
            && units * self.cell_w as usize == w
            && self.atlas.draw(
                run.key.font,
                self.cache.font(run.key.font),
                run.key.fg,
                run.key.bg,
                &self.text_buf[run.unit_start..run.unit_end],
                &mut self.surface,
                start,
                self.cell_w,
                self.cell_h,
                self.y_off,
            )
        {
            self.runs_drawn += 1;
            self.atlas_hits += 1;
            return;
        }
        if cacheable
            && self.batch.enabled
            && w <= 1024
            && units <= 32
            && self.batch.text.len() < 65536
            && self.batch.groups.len() < 512
        {
            let text = &self.text_buf[run.unit_start..run.unit_end];
            // Shaped scripts, surrogate pairs and combining characters
            // keep their original GDI calls and shaping context.
            if text
                .iter()
                .all(|&c| matches!(c,0x20..=0x7e|0xa1..=0xff|0x4e00..=0x9fff))
            {
                let key = run.key;
                let field = Field {
                    key,
                    x: run.x0,
                    y,
                    width: w as i32,
                    offset: self.batch.text.len(),
                    count: units,
                    source_x: 0,
                };
                self.batch
                    .groups
                    .entry((key.font, key.fg, key.bg, run.needs_dx))
                    .or_default()
                    .push(field);
                self.batch.text.extend_from_slice(text);
                self.batch
                    .dx
                    .extend_from_slice(&self.dx_buf[run.unit_start..run.unit_end]);
                self.runs_drawn += 1;
                return;
            }
        }
        if units == 0 && transparent {
            self.draw_decorations(run, y);
            return;
        }
        if units == 0 {
            self.surface
                .fill_rect(Rect::new(run.x0, y, run.x1, y + self.cell_h), run.key.bg);
        } else if !run.key.fit.is_some_and(|fit| {
            self.draw_symbol(
                fit,
                run.key.font,
                self.text_buf[run.unit_start],
                Rect::new(run.x0, y, run.x1, y + self.cell_h),
                run.key.fg,
                (!transparent).then_some(run.key.bg),
            )
        }) {
            if self.dc_font != run.key.font {
                let handle = self.cache.font(run.key.font).handle;
                // SAFETY: valid HFONT from the cache, valid DC from the
                // surface.
                unsafe { SelectObject(self.surface.hdc(), HGDIOBJ(handle.0)) };
                self.dc_font = run.key.font;
                self.dc_fg = u32::MAX;
                self.dc_bg = u32::MAX;
            }
            self.set_dc_colors(run.key.fg, run.key.bg);
            // SAFETY: buffers and rect are valid for the duration of the
            // call; the DC has the run's font selected, TRANSPARENT background
            // mode, and ETO_OPAQUE fills the rectangle with the run bg. The
            // lpDx array is only passed when glyph advances must be forced.
            unsafe {
                let _ = ExtTextOutW(
                    self.surface.hdc(),
                    run.x0,
                    y + self.y_off,
                    if transparent {
                        ETO_CLIPPED
                    } else {
                        ETO_OPTIONS(ETO_OPAQUE.0 | ETO_CLIPPED.0)
                    },
                    Some(&rect),
                    PCWSTR(self.text_buf[run.unit_start..].as_ptr()),
                    units as u32,
                    if run.needs_dx {
                        Some(self.dx_buf[run.unit_start..].as_ptr())
                    } else {
                        None
                    },
                );
            }
            self.runs_drawn += 1;
        }
        self.draw_decorations(run, y);
        if cacheable {
            let pixels = self.surface.pixels_mut();
            let mut tile = Vec::with_capacity(w * h);
            for row in pixels[start..].chunks(stride).take(h) {
                tile.extend_from_slice(&row[..w]);
            }
            let text = &self.text_buf[run.unit_start..run.unit_end];
            self.spans.insert(key, text, tile.into_boxed_slice());
        }
    }

    fn paint_batch(&mut self) {
        let batch = &mut self.batch;
        let Some(dib) = batch.scratch.as_mut() else {
            return;
        };
        let stride = self.surface.width() as usize;
        let height = self.cell_h as usize;
        let gap = self.cell_w * 2;
        let line = &mut self.text_buf;
        let advances = &mut self.dx_buf;
        let capacity = dib.width();
        let pixels = self.surface.pixels_mut();
        for ((font, fg, bg, needs_dx), mut fields) in batch.groups.drain() {
            // Sort by content so one GDI span can supply any number of
            // identical newly visible runs in the same frame.
            let key = |field: &Field| {
                (
                    field.width,
                    &batch.text[field.offset..field.offset + field.count],
                )
            };
            if fields.len() > 1 {
                fields.sort_unstable_by(|a, b| key(a).cmp(&key(b)));
            }
            let font = self.cache.font(font);
            // SAFETY: the scratch DC is private to this renderer. The old
            // font is restored before leaving this loop iteration.
            let dc = dib.hdc();
            let old = unsafe {
                let old = SelectObject(dc, HGDIOBJ(font.handle.0));
                let _ = SetTextColor(dc, colorref(fg));
                let _ = SetBkColor(dc, colorref(bg));
                let _ = SetBkMode(dc, TRANSPARENT);
                old
            };
            let mut start = 0;
            while start < fields.len() {
                line.clear();
                advances.clear();
                let mut x = 0;
                let mut end = start;
                let mut prev = None;
                let mut previous_x = 0;
                for f in &mut fields[start..] {
                    if prev == Some(key(f)) {
                        f.source_x = previous_x;
                        end += 1;
                        continue;
                    }
                    if x + f.width > capacity {
                        break;
                    }
                    prev = Some(key(f));
                    f.source_x = x as usize;
                    previous_x = f.source_x;
                    let range = f.offset..f.offset + f.count;
                    line.extend_from_slice(&batch.text[range.clone()]);
                    advances.extend_from_slice(&batch.dx[range]);
                    line.extend([32, 32]);
                    advances.extend([self.cell_w, self.cell_w]);
                    x += f.width + gap;
                    end += 1;
                }
                let rect = RECT {
                    left: 0,
                    top: 0,
                    right: x - gap,
                    bottom: self.cell_h,
                };
                // SAFETY: the text and advances are the same length, with
                // a padded gap between independent clipped spans.
                unsafe {
                    let _ = ExtTextOutW(
                        dib.hdc(),
                        0,
                        self.y_off,
                        ETO_OPTIONS(ETO_OPAQUE.0 | ETO_CLIPPED.0),
                        Some(&rect),
                        PCWSTR(line.as_ptr()),
                        line.len() as u32,
                        needs_dx.then_some(advances.as_ptr()),
                    );
                }
                let data = dib.pixels_mut();
                for f in &fields[start..end] {
                    let w = f.width as usize;
                    let source_x = f.source_x;
                    let dest = f.y as usize * stride + f.x as usize;
                    let text = &batch.text[f.offset..f.offset + f.count];
                    if let Some(tile) = self.spans.get((f.key, f.width), text) {
                        for (d, s) in pixels[dest..].chunks_mut(stride).zip(tile.chunks_exact(w)) {
                            d[..w].copy_from_slice(s);
                        }
                        self.cache_hits += 1;
                        continue;
                    }
                    let mut tile = Vec::with_capacity(w * height);
                    for row in 0..height {
                        let src = row * capacity as usize + source_x;
                        let dst = dest + row * stride;
                        let target = &mut pixels[dst..dst + w];
                        if f.key.underline.is_some() && row == height * 8 / 10 {
                            target.fill(contrasting(fg, bg));
                        } else {
                            target.copy_from_slice(&data[src..src + w]);
                        }
                        tile.extend_from_slice(target);
                    }
                    self.spans
                        .insert((f.key, f.width), text, tile.into_boxed_slice());
                }
                start = end;
            }
            // SAFETY: restore this DC's original font.
            unsafe {
                SelectObject(dc, old);
            }
        }
    }

    /// Sets the text/background colour on the paint DC, skipping redundant
    /// calls (GDI state is sticky on our private DC).
    fn set_dc_colors(&mut self, fg: u32, bg: u32) {
        if self.dc_fg != fg {
            // SAFETY: valid DC.
            unsafe {
                let _ = SetTextColor(self.surface.hdc(), colorref(fg));
            }
            self.dc_fg = fg;
        }
        if self.dc_bg != bg {
            // SAFETY: valid DC.
            unsafe {
                let _ = SetBkColor(self.surface.hdc(), colorref(bg));
            }
            self.dc_bg = bg;
        }
    }

    /// Sets only the text colour (for transparent-background draws).
    fn set_dc_fg(&mut self, fg: u32) {
        if self.dc_fg != fg {
            // SAFETY: valid DC.
            unsafe {
                let _ = SetTextColor(self.surface.hdc(), colorref(fg));
            }
            self.dc_fg = fg;
        }
    }

    /// A cached GDI pen (created on first use, kept for the renderer's
    /// lifetime), already selected on the paint DC.
    fn pen_for(&mut self, colour: u32, style: PEN_STYLE, width: i32) {
        let key = (colour, style.0 as u8, width);
        let pen = match self.pens.iter().find(|(k, _)| *k == key) {
            Some(&(_, pen)) => pen,
            None => {
                if self.pens.len() >= 64 {
                    use windows::Win32::Graphics::Gdi::{GetStockObject, BLACK_PEN};
                    // SAFETY: deselect the last cached pen before deleting it.
                    unsafe {
                        SelectObject(self.surface.hdc(), GetStockObject(BLACK_PEN));
                    }
                    for &(_, pen) in &self.pens {
                        // SAFETY: owned pens, not selected anywhere (the
                        // surface DC keeps only the latest selection, which
                        // is replaced, never deleted while selected).
                        unsafe {
                            let _ = DeleteObject(HGDIOBJ(pen.0));
                        }
                    }
                    self.pens.clear();
                }
                // SAFETY: plain object creation, stored immediately.
                let pen = unsafe { CreatePen(style, width, colorref(colour)) };
                self.pens.push((key, pen));
                pen
            }
        };
        // SAFETY: valid pen (fresh or cached), valid DC.
        unsafe { SelectObject(self.surface.hdc(), HGDIOBJ(pen.0)) };
    }

    /// Underline / overline / strikeout lines for a run, in GDI.
    fn draw_decorations(&mut self, run: &Run, y: i32) {
        let key = &run.key;
        if key.underline.is_none() && !key.overline && !key.strike {
            return;
        }
        let ch = self.cell_h;
        let pen_colour = contrasting(key.fg, key.bg);
        let line_w = if ch >= 24 { 2 } else { 1 };
        let ul_y = y + (ch * 8) / 10;
        let mut jobs: Vec<Job> = Vec::new();
        if let Some(style) = key.underline {
            match style {
                Underline::Single | Underline::Curly => {
                    if style == Underline::Curly {
                        jobs.push(Job::Curly(ul_y));
                    } else {
                        jobs.push(Job::Line(PS_SOLID, ul_y));
                    }
                }
                Underline::Double => {
                    jobs.push(Job::Line(PS_SOLID, ul_y));
                    jobs.push(Job::Line(PS_SOLID, ul_y + 2));
                }
                Underline::Dotted => jobs.push(Job::Line(PS_DOT, ul_y)),
                Underline::Dashed => jobs.push(Job::Line(PS_DASH, ul_y)),
            }
        }
        if key.strike {
            jobs.push(Job::Line(PS_SOLID, y + (ch * 45) / 100));
        }
        if key.overline {
            jobs.push(Job::Line(PS_SOLID, y + 1));
        }
        let dc = self.surface.hdc();
        for job in jobs {
            match job {
                Job::Curly(py) => self.draw_curly(run.x0, run.x1, py, self.cell_w, ch, pen_colour),
                Job::Line(style, py) => {
                    self.pen_for(pen_colour, style, line_w);
                    let py = py + line_w / 2;
                    // SAFETY: valid DC with a pen selected (see pen_for).
                    unsafe {
                        let _ = MoveToEx(dc, run.x0, py, None);
                        let _ = LineTo(dc, run.x1, py);
                    }
                }
            }
        }
    }

    /// The curly underline: a small sine polyline across the run.
    fn draw_curly(&mut self, x0: i32, x1: i32, y: i32, cw: i32, ch: i32, colour: u32) {
        let amplitude = (ch / 10).clamp(1, 3) as f32;
        let wavelength = (cw as f32 * 1.5).max(4.0);
        let step = (cw / 4).clamp(1, 4);
        let mut pts: Vec<POINT> = Vec::new();
        let mut x = x0;
        while x <= x1 {
            let t = (x - x0) as f32;
            let py = y as f32 + amplitude * (t / wavelength * core::f32::consts::TAU).sin();
            pts.push(POINT {
                x,
                y: py.round() as i32,
            });
            x += step;
        }
        if pts.len() < 2 {
            return;
        }
        let dc = self.surface.hdc();
        self.pen_for(colour, PS_SOLID, 1);
        // SAFETY: valid DC with the pen selected above; points are a valid
        // slice for the duration of the call.
        unsafe {
            let _ = Polyline(dc, &pts);
        }
    }

    /// The terminal cursor: block (text redrawn in cursor-text colour),
    /// underline or bar; unfocused block becomes a 1px outline.
    fn draw_cursor(&mut self, cursor: &CursorHere, cols: u16, grid_x: i32, y: i32, line: &Line) {
        if !cursor.drawn || cols == 0 {
            return;
        }
        let mut col = (cursor.col as usize).min(cols as usize - 1);
        let (cw, ch) = (self.cell_w, self.cell_h);
        // Wide pair: draw over both cells.
        if self.row_paint[col].spacer && col > 0 && self.row_paint[col - 1].wide_start {
            col -= 1;
        }
        let wide = self.row_paint[col].wide_start;
        let w = if wide { 2 * cw } else { cw };
        let x = grid_x + col as i32 * cw;
        let cursor_rgb = self.palette.cursor;
        let cp = self.row_paint[col]; // Copy

        match cursor.shape {
            CursorShape::Block => {
                if cursor.focused {
                    self.surface
                        .fill_rect(Rect::new(x, y, x + w, y + ch), cursor_rgb);
                    if cp.text {
                        if let Some(tail) = line
                            .extra(col as u16)
                            .filter(|_| turtle_tty_vt::emoji_cell(line, col as u16))
                        {
                            self.draw_cluster(cp, tail, x, y, self.palette.cursor_text, cursor_rgb);
                        } else {
                            self.draw_cursor_text(cp, x, y, w);
                        }
                    }
                } else {
                    self.outline_rect(Rect::new(x, y, x + w, y + ch), cursor_rgb);
                }
            }
            CursorShape::Underline => {
                let h = (ch / 8).clamp(1, 3);
                let colour = if cursor.focused {
                    cursor_rgb
                } else {
                    blend(cursor_rgb, cp.bg, 0.5)
                };
                self.surface
                    .fill_rect(Rect::new(x, y + ch - h, x + w, y + ch), colour);
            }
            CursorShape::Bar => {
                let bw = (cw / 8).clamp(1, 3);
                let colour = if cursor.focused {
                    cursor_rgb
                } else {
                    blend(cursor_rgb, cp.bg, 0.5)
                };
                self.surface
                    .fill_rect(Rect::new(x, y, x + bw, y + ch), colour);
            }
        }
    }

    /// Let Windows shape the entire UTF-16 sequence without per-unit
    /// advances. Clipping keeps unsupported ligatures inside the cell pair.
    fn draw_cluster(&mut self, cp: CellPaint, tail: &str, x: i32, y: i32, fg: u32, bg: u32) {
        let family = astral_fallback_index(&self.opts.fallback_fonts);
        let font = self.font_id(family, cp.slot).unwrap_or(cp.font);
        let mut text = cp.ch.to_string();
        text.push_str(tail);
        // Segoe UI Emoji on Windows has no national flag ligatures.
        // Show both country letters instead of clipping off the second one.
        let regional = |c: char| ('\u{1f1e6}'..='\u{1f1ff}').contains(&c);
        let font = if text.chars().count() == 2 && text.chars().all(regional) {
            text = text
                .chars()
                .map(|c| (b'A' + (c as u32 - 0x1f1e6) as u8) as char)
                .collect();
            self.font_for('A', cp.slot)
        } else {
            font
        };
        if font == NO_FONT {
            return;
        }
        let units: Vec<_> = text.encode_utf16().collect();
        let rect = RECT {
            left: x,
            top: y,
            right: x + 2 * self.cell_w,
            bottom: y + self.cell_h,
        };
        self.set_dc_colors(fg, bg);
        // SAFETY: cache owns the font, surface owns the DC and units lives through the call.
        unsafe {
            SelectObject(self.surface.hdc(), HGDIOBJ(self.cache.font(font).handle.0));
            self.dc_font = font;
            let _ = ExtTextOutW(
                self.surface.hdc(),
                x,
                y + self.y_off,
                ETO_OPTIONS(ETO_OPAQUE.0 | ETO_CLIPPED.0),
                Some(&rect),
                PCWSTR(units.as_ptr()),
                units.len() as u32,
                None,
            );
        }
        self.runs_drawn += 1;
    }

    /// Both the normal span and the block cursor use the same glyph bounds.
    /// Fall back to ExtTextOutW if GDI cannot provide a coverage bitmap.
    fn draw_symbol(
        &mut self,
        fit: Fit,
        font: u16,
        ch: u16,
        cell: Rect,
        fg: u32,
        bg: Option<u32>,
    ) -> bool {
        let Some(glyph) = Glyph::read(&mut self.cache, font, ch, fit, cell.width()) else {
            return false;
        };
        glyph.paint(&mut self.surface, cell, fit, self.opts.quality, fg, bg);
        self.runs_drawn += 1;
        true
    }

    /// The glyphs under a focused block cursor, in cursor-text colour.
    fn draw_cursor_text(&mut self, cp: CellPaint, x: i32, y: i32, w: i32) {
        let mut units = [0u16; 2];
        let n = encode_units(cp.ch, &mut units);
        if n == 0 {
            return;
        }
        let font = cp.font;
        if cp.fit.is_some_and(|fit| {
            self.draw_symbol(
                fit,
                font,
                units[0],
                Rect::new(x, y, x + w, y + self.cell_h),
                self.palette.cursor_text,
                None,
            )
        }) {
            return;
        }
        if self.dc_font != font {
            let handle = self.cache.font(font).handle;
            // SAFETY: valid HFONT from the cache, valid DC from the surface.
            unsafe { SelectObject(self.surface.hdc(), HGDIOBJ(handle.0)) };
            self.dc_font = font;
        }
        self.set_dc_colors(self.palette.cursor_text, self.palette.cursor);
        let rect = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + self.cell_h,
        };
        let dx = [w, 0];
        // SAFETY: stack buffers and rect valid for the call; the font is
        // selected and the colours set just above.
        unsafe {
            let _ = ExtTextOutW(
                self.surface.hdc(),
                x,
                y + self.y_off,
                ETO_OPTIONS(ETO_OPAQUE.0 | ETO_CLIPPED.0),
                Some(&rect),
                PCWSTR(units.as_ptr()),
                n as u32,
                Some(dx.as_ptr()),
            );
        }
        self.runs_drawn += 1;
    }

    /// Extras (zero-width combining marks): drawn after the runs, clipped to
    /// their base cell.
    fn draw_extras(&mut self, grid_x: i32, y: i32) {
        if self.row_extras.is_empty() {
            return;
        }
        let (cw, ch) = (self.cell_w, self.cell_h);
        let extras = core::mem::take(&mut self.row_extras);
        for (col, chchar, font, fg) in &extras {
            let mut units = [0u16; 2];
            let n = encode_units(*chchar, &mut units);
            if n == 0 {
                continue;
            }
            if self.dc_font != *font {
                let handle = self.cache.font(*font).handle;
                // SAFETY: valid HFONT from the cache, valid DC from the
                // surface.
                unsafe { SelectObject(self.surface.hdc(), HGDIOBJ(handle.0)) };
                self.dc_font = *font;
            }
            self.set_dc_fg(*fg);
            let x = grid_x + *col as i32 * cw;
            let rect = RECT {
                left: x,
                top: y,
                right: x + cw,
                bottom: y + ch,
            };
            // SAFETY: buffers and rect valid for the call; font selected and
            // colour set just above.
            unsafe {
                let _ = ExtTextOutW(
                    self.surface.hdc(),
                    x,
                    y + self.y_off,
                    ETO_OPTIONS(ETO_CLIPPED.0),
                    Some(&rect),
                    PCWSTR(units.as_ptr()),
                    n as u32,
                    None,
                );
            }
            self.runs_drawn += 1;
        }
        self.row_extras = extras;
    }

    /// Unfocused block cursor: a 1px outline.
    fn outline_rect(&mut self, rect: Rect, colour: u32) {
        let t = 1;
        let (l, tp, r, b) = (rect.left, rect.top, rect.right, rect.bottom);
        self.surface
            .fill_rect(Rect::new(l, tp, r, (tp + t).min(b)), colour);
        self.surface
            .fill_rect(Rect::new(l, (b - t).max(tp), r, b), colour);
        self.surface
            .fill_rect(Rect::new(l, tp + t, l + t, (b - t).max(tp + t)), colour);
        self.surface.fill_rect(
            Rect::new((r - t).max(l), tp + t, r, (b - t).max(tp + t)),
            colour,
        );
    }

    /// The font for `(char, slot)`, probing the primary family then the
    /// fallback list, cached per pair.
    fn font_for(&mut self, ch: char, slot: u8) -> u16 {
        if ch.is_ascii() {
            if let Some(id) = self.ascii_fonts[slot as usize][ch as usize] {
                return id;
            }
            let id = self.probe_font(ch, slot);
            self.ascii_fonts[slot as usize][ch as usize] = Some(id);
            return id;
        }
        if let Some(&id) = self.char_fonts.get(&(ch, slot)) {
            return id;
        }
        let id = self.probe_font(ch, slot);
        if self.char_fonts.len() >= 16384 {
            self.char_fonts.clear();
        }
        self.char_fonts.insert((ch, slot), id);
        id
    }

    fn probe_font(&mut self, ch: char, slot: u8) -> u16 {
        let mut units = [0u16; 2];
        let n = encode_units(ch, &mut units);
        // Astral characters (emoji, U+1F300…): `GetGlyphIndicesW` maps
        // UTF-16 code units one by one, so a surrogate pair is always judged
        // "missing" and the existence check cannot decide. Route them to the
        // first installed emoji-capable fallback (or the last fallback when
        // there is none) and let `ExtTextOutW` draw the surrogate pair.
        if ch > '\u{FFFF}' {
            let mut order = vec![astral_fallback_index(&self.opts.fallback_fonts)];
            for fam in (1..=self.opts.fallback_fonts.len()).rev() {
                if !order.contains(&fam) {
                    order.push(fam);
                }
            }
            order.push(0);
            for fam in order {
                if let Some(id) = self.font_id(fam, slot) {
                    return id;
                }
            }
            return NO_FONT;
        }
        let families = self.opts.fallback_fonts.len() + 1;
        for fam in 0..families {
            let Some(id) = self.font_id(fam, slot) else {
                continue;
            };
            self.cache.select_probe(id);
            if self.cache.glyphs_exist(&units[..n]) {
                return id;
            }
        }
        NO_FONT
    }

    /// The font id for `(family index, slot)`, creating it on first use.
    fn font_id(&mut self, fam: usize, slot: u8) -> Option<u16> {
        let key = (fam as u8, slot);
        if let Some(&v) = self.slot_fonts.get(&key) {
            return v;
        }
        let family = self.family_for(fam, slot);
        let (weight, italic) = match slot {
            SLOT_BOLD => (FW_BOLD, false),
            SLOT_ITALIC => (FW_NORMAL, true),
            SLOT_BOLD_ITALIC => (FW_BOLD, true),
            _ => (FW_NORMAL, false),
        };
        let v = self
            .cache
            .try_get_id(&family, self.em_px, weight, italic, self.opts.quality);
        self.slot_fonts.insert(key, v);
        v
    }

    fn family_for(&self, fam: usize, slot: u8) -> String {
        if fam > 0 {
            return self
                .opts
                .fallback_fonts
                .get(fam - 1)
                .cloned()
                .unwrap_or_else(|| self.opts.font_family.clone());
        }
        let primary = self.opts.font_family.clone();
        match slot {
            SLOT_BOLD => self.opts.bold_font.clone().unwrap_or(primary),
            SLOT_ITALIC => self.opts.italic_font.clone().unwrap_or(primary),
            SLOT_BOLD_ITALIC => self.opts.bold_italic_font.clone().unwrap_or(primary),
            _ => primary,
        }
    }

    /// Minimum-contrast adjustment with a per-(fg, bg) cache.
    fn ensure_contrast(&mut self, fg: u32, bg: u32) -> u32 {
        let min = self.palette.minimum_contrast;
        if min <= 1.0 {
            return fg;
        }
        let key = ((fg as u64) << 32) | bg as u64;
        if let Some((k, v)) = self.last_contrast {
            if k == key {
                return v;
            }
        }
        if let Some(&v) = self.contrast_cache.get(&key) {
            self.last_contrast = Some((key, v));
            return v;
        }
        let v = ensure_contrast(fg, bg, min);
        if self.contrast_cache.len() >= 4096 {
            self.contrast_cache.clear();
        }
        self.contrast_cache.insert(key, v);
        self.last_contrast = Some((key, v));
        v
    }
}

/// Skip colour resolution, font lookup and run construction on clean rows.
/// Include combining marks: two otherwise identical lines can differ in
/// just one zero-width mark, e.g. after the next UTF-8 chunk arrives.
fn row_signature(line: &Line, cols: u16) -> (u64, bool) {
    let mut h = hash_word(0xcbf2_9ce4_8422_2325, line.flags().0 as u64);
    let mut blink = false;
    if line.is_materialised() {
        for cell in line.cells().iter().take(cols as usize) {
            let bits = cell.to_bits();
            h = hash_word(h, bits as u64);
            h = hash_word(h, (bits >> 64) as u64);
            blink |= cell.attrs.intersects(Attrs::ANY_BLINK);
        }
    }
    for (col, text) in line.extras() {
        h = hash_word(h, col as u64);
        for byte in text.bytes() {
            h = hash_word(h, byte as u64);
        }
    }
    (h, blink)
}

/// Chooses the fallback family index for a character above U+FFFF (whose
/// glyph existence `GetGlyphIndicesW` cannot decide): the first fallback
/// family whose name contains "emoji" (case-insensitive), else the last
/// fallback. The returned index is into `[primary, fallbacks…]` space:
/// `0` = the primary family, `1..` = `fallback_fonts[i - 1]`; `0` is also
/// returned when there is no fallback list at all.
fn astral_fallback_index(fallback_fonts: &[String]) -> usize {
    if let Some(i) = fallback_fonts
        .iter()
        .position(|f| f.to_lowercase().contains("emoji"))
    {
        return i + 1;
    }
    fallback_fonts.len()
}

fn slot_of(attrs: Attrs) -> u8 {
    match (
        attrs.intersects(Attrs::BOLD),
        attrs.intersects(Attrs::ITALIC),
    ) {
        (true, true) => SLOT_BOLD_ITALIC,
        (true, false) => SLOT_BOLD,
        (false, true) => SLOT_ITALIC,
        (false, false) => SLOT_NORMAL,
    }
}

/// Encodes a char to UTF-16 (at most 2 units fit a wide cell).
fn encode_units(ch: char, out: &mut [u16; 2]) -> usize {
    let mut n = 0;
    for _unit in ch.encode_utf16(&mut out[..]) {
        n += 1;
    }
    n
}

/// Grid dimensions that fit inside `w x h` minus padding.
fn grid_fit(w: i32, h: i32, cell: (i32, i32), pad: (i32, i32)) -> (u16, u16) {
    let (cw, ch) = (cell.0.max(1), cell.1.max(1));
    let avail_w = (w - 2 * pad.0).max(0) as i64;
    let avail_h = (h - 2 * pad.1).max(0) as i64;
    let cols = (avail_w / cw as i64).clamp(0, u16::MAX as i64) as u16;
    let rows = (avail_h / ch as i64).clamp(0, u16::MAX as i64) as u16;
    (cols, rows)
}

/// The four bands around the grid that make up the surface margins.
fn margin_bands(grid: Rect, w: i32, h: i32) -> [Rect; 4] {
    let top = grid.top.max(0);
    let bottom = grid.bottom.max(top);
    let left = grid.left.max(0);
    let right = grid.right.max(left);
    [
        Rect::new(0, 0, w, top),
        Rect::new(0, bottom, w, h),
        Rect::new(0, top, left, bottom),
        Rect::new(right, top, w, bottom),
    ]
}

/// A plain black-on-white palette used until the app installs the real one
/// with `set_palette`.
fn default_palette() -> Palette {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        *slot = match i {
            0 => 0x000000,
            1 => 0xAA0000,
            2 => 0x00AA00,
            3 => 0xAA5500,
            4 => 0x0000AA,
            5 => 0xAA00AA,
            6 => 0x00AAAA,
            7 => 0xAAAAAA,
            8 => 0x555555,
            9 => 0xFF5555,
            10 => 0x55FF55,
            11 => 0xFFFF55,
            12 => 0x5555FF,
            13 => 0xFF55FF,
            14 => 0x55FFFF,
            15 => 0xFFFFFF,
            _ => {
                let i = i as u32;
                if i < 232 {
                    let n = i - 16;
                    let r = (n / 36) * 51;
                    let g = ((n / 6) % 6) * 51;
                    let b = (n % 6) * 51;
                    (r << 16) | (g << 8) | b
                } else {
                    let v = 8 + (i - 232) * 10;
                    (v << 16) | (v << 8) | v
                }
            }
        };
    }
    // selection_background == background: the renderer blends 30 % itself.
    Palette::new(
        0x000000, 0xFFFFFF, 0xFFFFFF, 0x000000, 0x000000, None, table, 1.0,
    )
}

fn em_height(opts: &RenderOptions) -> i32 {
    ((opts.font_size_pt * opts.dpi as f32 / 72.0).round() as i32).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn astral_characters_route_to_the_emoji_fallback() {
        let fam = |s: &str| s.to_string();
        // An emoji-named fallback wins wherever it sits in the list.
        assert_eq!(
            astral_fallback_index(&[fam("Microsoft YaHei UI"), fam("Segoe UI Emoji")]),
            2,
            "1-based: primary is 0, so fallback 2"
        );
        assert_eq!(
            astral_fallback_index(&[fam("Segoe UI Emoji"), fam("Microsoft YaHei UI")]),
            1
        );
        assert_eq!(
            astral_fallback_index(&[fam("SimSun"), fam("Segoe UI Symbol"), fam("Segoe UI Emoji"),]),
            3
        );
        // No emoji family: the last fallback takes them.
        assert_eq!(
            astral_fallback_index(&[fam("SimSun"), fam("Segoe UI Symbol")]),
            2
        );
        assert_eq!(astral_fallback_index(&[fam("NSimSun")]), 1);
        // No fallback list at all: the primary family.
        assert_eq!(astral_fallback_index(&[]), 0);
        // Matching is case-insensitive on the family name.
        assert_eq!(astral_fallback_index(&[fam("segoe ui emoji")]), 1);
    }

    #[test]
    fn grid_fit_math() {
        // The sizes from the test plan: 6x12 up to 30x60 cells, pads 0 and 12.
        for (cw, chh) in [(6, 12), (10, 20), (30, 60)] {
            for pad in [0, 12] {
                let (cols, rows) = grid_fit(800, 600, (cw, chh), (pad, pad));
                let want_cols = ((800 - 2 * pad) / cw).max(0);
                let want_rows = ((600 - 2 * pad) / chh).max(0);
                assert_eq!(cols as i32, want_cols, "{cw}x{chh} pad {pad}");
                assert_eq!(rows as i32, want_rows, "{cw}x{chh} pad {pad}");
            }
        }
        assert_eq!(grid_fit(10, 10, (20, 20), (0, 0)), (0, 0), "nothing fits");
        assert_eq!(
            grid_fit(24, 20, (6, 12), (12, 12)),
            (0, 0),
            "padding swallows all"
        );
    }

    #[test]
    fn margin_bands_cover_everything_but_grid() {
        let grid = Rect::new(5, 3, 15, 10);
        let bands = margin_bands(grid, 20, 14);
        for b in &bands {
            assert!(
                !grid.intersect(*b).is_empty() == false,
                "band {b:?} overlaps grid"
            );
        }
        let area: i32 = bands.iter().map(|b| b.width() * b.height()).sum();
        assert_eq!(area, 20 * 14 - grid.width() * grid.height());
    }

    #[test]
    fn encode_units_basics() {
        let mut out = [0u16; 2];
        assert_eq!(encode_units('a', &mut out), 1);
        assert_eq!(out[0], 'a' as u16);
        assert_eq!(encode_units('中', &mut out), 1);
        assert_eq!(out[0], 0x4E2D);
        assert_eq!(encode_units('😀', &mut out), 2);
        assert_eq!(encode_units('\0', &mut out), 1);
    }
    #[test]
    fn cached_monospace_glyphs_match_native_text_runs() {
        for quality in [
            TextQuality::ClearType,
            TextQuality::Grayscale,
            TextQuality::Aliased,
        ] {
            for size in [10.0, 11.0, 12.0, 14.0] {
                let options = RenderOptions {
                    quality,
                    font_size_pt: size,
                    ..Default::default()
                };
                let mut cached = Renderer::new(&options).unwrap();
                let mut native = Renderer::new(&options).unwrap();
                native.use_cache = false;
                let (w, h) = cached.pixel_size_for(96, 24);
                for r in [&mut cached, &mut native] {
                    r.resize_pixels(w, h);
                }
                let mut screen = Screen::new(96, 24);
                for n in 0..24 {
                    let text: String = (0..32)
                        .map(|i| (32 + (n * 17 + i) % 95) as u8 as char)
                        .collect();
                    let num = format!("{n:08x}0123456789");
                    for (x, s, attrs) in [
                        (0, &text, Attrs::EMPTY),
                        (34, &num, Attrs::EMPTY),
                        (54, &text, Attrs::BOLD),
                    ] {
                        screen.put(
                            n,
                            x,
                            s,
                            turtle_tty_model::Color::rgb(191, 232, 255),
                            turtle_tty_model::Color::rgb(31, 41, 51),
                            attrs,
                        );
                    }
                }
                for n in 0..24 {
                    let attrs = if n % 2 == 0 {
                        Attrs::UNDERLINE
                    } else {
                        Attrs::ITALIC
                    };
                    screen.put(
                        n,
                        86,
                        "中é文xy",
                        turtle_tty_model::Color::indexed(2),
                        turtle_tty_model::Color::DEFAULT,
                        attrs,
                    );
                }
                let view = ViewSettings {
                    show_cursor: false,
                    ..Default::default()
                };
                for r in [&mut cached, &mut native] {
                    r.render(&mut screen, &view).unwrap();
                }
                let a = cached.backbuffer().pixels();
                let b = native.backbuffer().pixels();
                if let Some(i) = a.iter().zip(b).position(|(a, b)| a != b) {
                    panic!(
                        "quality={quality:?}, pt={size}, at ({},{}): {} vs {}",
                        i / 4 % w as usize,
                        i / 4 / w as usize,
                        a[i],
                        b[i]
                    );
                }
                eprintln!("{quality:?}, {size}: {} glyph spans", cached.atlas_hits);
            }
        }
    }
}
