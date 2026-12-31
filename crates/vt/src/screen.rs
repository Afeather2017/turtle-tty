//! The screen grid with its scrollback, the alternate buffer and stable line ids.
//!
//! Both buffers are plain vectors of rows; the scrollback is a deque in front
//! of the primary screen. Rows are never copied while scrolling: the row that
//! leaves the top is moved into the history and its buffer is reused for the
//! blank row that appears at the bottom.

use std::collections::VecDeque;

use turtle_tty_model::{mark, Attrs, Cell, Color, Line, LineFlags, MAX_COLS};

use crate::reflow;
use crate::{Cursor, FrameInfo, Selection};

static EMPTY: Line = Line::new(0);

/// One row of the grid or of the scrollback: its cells and its stable id.
#[derive(Clone, Debug)]
pub(crate) struct Slot {
    pub line: Line,
    pub id: u64,
    /// Placement id and vertical offset in cells. Pixel ownership stays on Screen.
    pub strips: Vec<(u64, u16)>,
}

impl Slot {
    /// A blank, sparse line of `len` cells.
    pub fn blank(len: u16, id: u64) -> Slot {
        Slot {
            line: Line::new(len),
            id,
            strips: Vec::new(),
        }
    }

    /// A value to leave behind while a row is being moved.
    pub(crate) fn vacant() -> Slot {
        Slot {
            line: Line::new(0),
            id: 0,
            strips: Vec::new(),
        }
    }

    /// Makes the row a blank line of `len` cells with id `id`, reusing the cell
    /// buffer it already owns.
    #[inline]
    pub fn reuse(&mut self, len: u16, id: u64) {
        self.reuse_for_write(len, id, 0);
    }

    #[inline]
    pub(crate) fn reuse_for_write(&mut self, len: u16, id: u64, overwrite: u16) {
        self.line.set_flags(LineFlags::EMPTY);
        self.line.set_mark(mark::NONE);
        if self.line.len() != len {
            self.line.resize(len);
        }
        if self.line.has_extras() {
            self.line.erase_all(Cell::BLANK);
        } else if overwrite < len && self.line.is_materialised() {
            let tail = &mut self.line.cells_mut()[overwrite as usize..];
            // 16-byte stores avoid four independent scalar stores per
            // blank and are supported on every Windows x86-64 CPU.
            #[cfg(target_arch = "x86_64")]
            {
                use std::arch::x86_64::{_mm_loadu_si128, _mm_storeu_si128};
                const {
                    assert!(std::mem::size_of::<Cell>() == 16);
                }
                // SAFETY: Cell is repr(C), 16 bytes without padding. Read
                // the exact blank representation and store into whole cells.
                unsafe {
                    let blank = _mm_loadu_si128(std::ptr::from_ref(&Cell::BLANK).cast());
                    for cell in tail {
                        _mm_storeu_si128(std::ptr::from_mut(cell).cast(), blank);
                    }
                }
            }
            #[cfg(not(target_arch = "x86_64"))]
            tail.fill(Cell::BLANK);
        }
        self.id = id;
    }

    /// Takes the row out, leaving a vacant placeholder behind.
    pub(crate) fn take(&mut self) -> Slot {
        std::mem::replace(self, Slot::vacant())
    }
}

fn blank_rows(len: u16, count: u16, first_id: u64) -> VecDeque<Slot> {
    (0..u64::from(count))
        .map(|i| Slot::blank(len, first_id + i))
        .collect()
}

/// The terminal screen: the visible grid plus its scrollback.
///
/// Lines are addressed two ways:
///
/// * **by row** (`0..rows`, top to bottom) — what the renderer paints, and
///   the coordinate space of cursor movement.
/// * **by line id** — stable across scrolling and history trimming; used by
///   selections and by capture.
///
/// The user may be **scrolled back** into history by `scroll_offset` lines
/// (`0` = following the live screen). Row addressing is relative to the
/// scroll offset: row 0 is the top visible line.
///
/// Ids come from one counter that is shared by the primary and the alternate
/// screen, so a line of the alternate screen never shares an id with one of
/// the primary screen.
#[derive(Clone, Debug)]
pub struct Screen {
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    /// Live rows of the active buffer, top to bottom.
    pub(crate) lines: VecDeque<Slot>,
    /// Rows of the buffer that is not active.
    pub(crate) inactive: VecDeque<Slot>,
    /// True while the alternate screen is active.
    pub(crate) alternate: bool,
    /// Scrollback of the primary screen, oldest first.
    pub(crate) history: VecDeque<Slot>,
    pub(crate) history_cap: usize,
    pub(crate) next_id: u64,
    pub(crate) images: std::collections::BTreeMap<u64, crate::ImagePlacement>,
    /// Named Kitty uploads can outlive their placements.
    pub(crate) kitty_images: std::collections::BTreeMap<u64, crate::images::StoredImage>,
    /// Last decoded placement, shared with the renderer even if tmux redraws the grid.
    pub(crate) recent_image: Option<(u64, std::sync::Arc<crate::ImageData>)>,
    /// The cursor of the active buffer.
    pub(crate) cursor: Cursor,
    /// The cursor of the inactive buffer.
    pub(crate) inactive_cursor: Cursor,
    pub(crate) selection: Option<Selection>,
    pub(crate) scroll_offset: usize,
    pub(crate) scroll_delta: i32,
    pub(crate) sync_active: bool,
}

impl Screen {
    /// A screen of `cols`×`rows` without scrollback.
    pub fn new(cols: u16, rows: u16) -> Screen {
        Screen::with_history(cols, rows, 0)
    }

    /// A screen of `cols`×`rows` that keeps up to `history_lines` scrolled-off
    /// lines (`0` = none).
    pub fn with_history(cols: u16, rows: u16, history_lines: usize) -> Screen {
        let (cols, rows) = (cols.clamp(1, MAX_COLS), rows.max(1));
        Screen {
            cols,
            rows,
            lines: blank_rows(cols, rows, 0),
            inactive: VecDeque::new(),
            alternate: false,
            history: VecDeque::new(),
            history_cap: history_lines,
            next_id: u64::from(rows),
            images: Default::default(),
            kitty_images: Default::default(),
            recent_image: None,
            cursor: Cursor::default(),
            inactive_cursor: Cursor::default(),
            selection: None,
            scroll_offset: 0,
            scroll_delta: 0,
            sync_active: false,
        }
    }

    /// The next line id. Ids only ever increase.
    pub(crate) fn fresh_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    // ---- geometry ----------------------------------------------------------

    pub fn cols(&self) -> u16 {
        self.cols
    }

    pub fn rows(&self) -> u16 {
        self.rows
    }

    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    pub fn set_cursor(&mut self, cursor: Cursor) {
        self.cursor.row = cursor.row.min(self.rows.saturating_sub(1));
        self.cursor.col = cursor.col.min(self.cols.saturating_sub(1));
        self.cursor.shape = cursor.shape;
        self.cursor.blinking = cursor.blinking;
        self.cursor.visible = cursor.visible;
    }

    /// True while the alternate screen is active.
    pub fn is_alternate(&self) -> bool {
        self.alternate
    }

    // ---- scrollback --------------------------------------------------------

    /// Number of lines kept in the scrollback.
    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    /// How many scrolled-off lines are kept (`0` = no scrollback).
    pub fn history_capacity(&self) -> usize {
        self.history_cap
    }

    /// Changes how many scrolled-off lines are kept; older ones are dropped.
    pub fn set_history_lines(&mut self, history_lines: usize) {
        self.history_cap = history_lines;
        while self.history.len() > history_lines {
            if let Some(mut slot) = self.history.pop_front() {
                slot.drop_images(&mut self.images);
            }
        }
        self.clamp_scroll_offset();
    }

    /// Empties the scrollback (`CSI 3 J`).
    pub fn clear_history(&mut self) {
        self.recent_image = None;
        if !self.images.is_empty() {
            for slot in &mut self.history {
                slot.drop_images(&mut self.images);
            }
        }
        self.history.clear();
        self.scroll_to_bottom();
        // After returning to the live grid, only selections with both
        // endpoints on that grid still refer to existing rows.
        if self.selection.is_some_and(|sel| {
            self.row_of_line(sel.start.line).is_none() || self.row_of_line(sel.end.line).is_none()
        }) {
            self.selection = None;
        }
    }

    /// The `n`-th oldest line of the scrollback.
    pub fn history_line(&self, n: usize) -> &Line {
        self.history.get(n).map(|s| &s.line).unwrap_or(&EMPTY)
    }

    /// Adds `slot` to the end of the scrollback, dropping the oldest line if
    /// the history is full. Returns that dropped line, if any, so its buffer
    /// can be reused.
    pub(crate) fn push_history(&mut self, slot: Slot) -> Option<Slot> {
        let dropped = if self.history.len() >= self.history_cap {
            self.history.pop_front()
        } else {
            None
        };
        self.history.push_back(slot);
        dropped
    }

    pub(crate) fn clamp_scroll_offset(&mut self) {
        self.scroll_offset = self.scroll_offset.min(self.history.len());
    }

    /// How far the user is scrolled back into history (`0` = at the bottom).
    pub fn scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    pub fn is_scrolled_back(&self) -> bool {
        self.scroll_offset != 0
    }

    /// Scrolls the view by `lines` (negative = into history), clamped
    /// to the available history and to the bottom.
    pub fn scroll_lines(&mut self, lines: isize) {
        if self.alternate {
            return;
        }
        // Negative scrolls back into history (a larger offset).
        self.scroll_offset = if lines < 0 {
            self.scroll_offset
                .saturating_add(lines.unsigned_abs())
                .min(self.history.len())
        } else {
            self.scroll_offset.saturating_sub(lines as usize)
        };
        self.scroll_delta = 0;
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_offset = 0;
        self.scroll_delta = 0;
    }

    /// The stable id of the line shown in `row`, or `u64::MAX` if `row` is not
    /// on the screen.
    pub fn line_id(&self, row: u16) -> u64 {
        self.visible_slot(row).map_or(u64::MAX, |s| s.id)
    }

    /// The row currently showing the line with id `line`, if it is visible.
    pub fn row_of_line(&self, line: u64) -> Option<u16> {
        let shown = self.history.len() - self.scroll_offset;
        let rows = self.rows as usize;
        self.history
            .iter()
            .skip(shown)
            .chain(self.lines.iter())
            .take(rows)
            .position(|slot| slot.id == line)
            .map(|r| r as u16)
    }

    pub(crate) fn visible_slot(&self, row: u16) -> Option<&Slot> {
        let row = row as usize;
        let k = self.scroll_offset;
        if row < k {
            self.history.get(self.history.len() - k + row)
        } else {
            self.lines.get(row - k)
        }
    }

    /// Switches between the primary and the alternate screen.
    pub(crate) fn set_alternate(&mut self, on: bool) {
        if on == self.alternate {
            return;
        }
        if !self.alternate && self.inactive.is_empty() {
            // First use of the alternate screen: give it blank rows.
            let (cols, rows) = (self.cols, self.rows);
            let first = self.fresh_id();
            let count = u64::from(rows);
            self.next_id = self.next_id.saturating_add(count);
            self.inactive = blank_rows(cols, rows, first);
        }
        std::mem::swap(&mut self.lines, &mut self.inactive);
        std::mem::swap(&mut self.cursor, &mut self.inactive_cursor);
        self.selection = None;
        self.alternate = on;
        self.scroll_offset = 0;
        self.scroll_delta = 0;
    }

    // ---- reading -----------------------------------------------------------

    /// The line shown in `row` (relative to the scroll offset). A row outside
    /// the screen reads as an empty line.
    pub fn visible_line(&self, row: u16) -> &Line {
        self.visible_slot(row).map_or(&EMPTY, |s| &s.line)
    }

    /// The live screen row `row`, ignoring any scroll offset. This is the
    /// grid the parser writes to.
    pub fn live_line(&self, row: u16) -> &Line {
        self.lines.get(row as usize).map_or(&EMPTY, |s| &s.line)
    }

    /// [`live_line`](Self::live_line) for writing.
    pub fn live_line_mut(&mut self, row: u16) -> Option<&mut Line> {
        self.lines.get_mut(row as usize).map(|s| &mut s.line)
    }

    /// The line with id `line`, whether it is in history or on screen.
    pub fn line_by_id(&self, line: u64) -> Option<&Line> {
        let hit = |s: &&Slot| s.id == line;
        self.history
            .iter()
            .find(hit)
            .or_else(|| self.lines.iter().find(hit))
            .map(|s| &s.line)
    }

    /// Iterate in display order, including the history above the viewport.
    /// IDs may have gaps after reflow or region scrolling.
    pub fn lines_with_ids(&self) -> impl Iterator<Item = (u64, &Line)> + '_ {
        self.history
            .iter()
            .skip(if self.alternate {
                self.history.len()
            } else {
                0
            })
            .chain(self.lines.iter())
            .map(|slot| (slot.id, &slot.line))
    }

    /// All visible rows, top to bottom.
    pub fn iter_visible(&self) -> impl Iterator<Item = &Line> + '_ {
        (0..self.rows as usize).map(|r| self.visible_line(r as u16))
    }

    /// The visible screen as text: rows joined by `\n`, with the trailing
    /// blanks of each row and the empty rows at the bottom removed. So a
    /// screen whose last line is followed by blank lines yields no trailing
    /// newline, and an entirely blank screen yields the empty string.
    pub fn text(&self) -> String {
        let mut rows: Vec<String> = self.iter_visible().map(Line::text).collect();
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        rows.join("\n")
    }

    /// The scrollback as text, oldest line first (without trailing newline).
    pub fn history_text(&self) -> String {
        self.history
            .iter()
            .map(|s| s.line.text())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn selection(&self) -> Option<&Selection> {
        self.selection.as_ref()
    }

    pub fn set_selection(&mut self, selection: Option<Selection>) {
        self.selection = selection;
    }

    // ---- frames ------------------------------------------------------------

    pub fn frame_info(&self) -> FrameInfo {
        let scrolled = self.alternate || self.scroll_offset != 0;
        FrameInfo {
            scroll_delta: if scrolled { 0 } else { self.scroll_delta },
            sync_active: self.sync_active,
        }
    }

    /// Like [`frame_info`](Self::frame_info) but resets `scroll_delta`.
    pub fn take_frame_info(&mut self) -> FrameInfo {
        let info = self.frame_info();
        self.scroll_delta = 0;
        info
    }

    pub(crate) fn set_sync_active(&mut self, on: bool) {
        self.sync_active = on;
    }

    // ---- mutation ----------------------------------------------------------

    /// Resizes the grid, preserving the content that still fits. Lines of the
    /// primary screen that were wrapped are re-measured at the new width.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let mut pending = false;
        self.resize_inner(cols, rows, &mut pending);
    }

    /// [`resize`](Self::resize), keeping the terminal's "pending wrap" flag
    /// consistent with the cursor's new position.
    pub(crate) fn resize_inner(&mut self, cols: u16, rows: u16, pending: &mut bool) {
        let cols = cols.clamp(1, MAX_COLS);
        let rows = rows.max(1);
        if cols == self.cols && rows == self.rows {
            return;
        }
        // The flag belongs to the active buffer's cursor. The primary screen
        // is re-wrapped with its own cursor, so it only applies when the
        // primary screen is the active one.
        for slot in self
            .lines
            .iter_mut()
            .chain(&mut self.history)
            .chain(&mut self.inactive)
        {
            slot.strips.retain(|(id, _)| self.images.contains_key(id));
        }
        let mut primary_pending = !self.alternate && *pending;
        self.resize_primary(cols, rows, &mut primary_pending);
        self.resize_alternate(cols, rows);
        if !self.images.is_empty() {
            let mut surviving = std::collections::HashMap::new();
            for slot in self.history.iter().chain(&self.lines).chain(&self.inactive) {
                for &(id, _) in &slot.strips {
                    *surviving.entry(id).or_insert(0u16) += 1;
                }
            }
            self.images
                .retain(|id, img| surviving.get(id) == Some(&img.rows));
        }
        self.cols = cols;
        self.rows = rows;
        self.clamp_scroll_offset();
        self.scroll_delta = 0;
        *pending = if self.alternate {
            *pending && self.cursor.col == cols - 1
        } else {
            primary_pending
        };
    }

    /// Resizes the primary screen: re-wraps its lines at the new width, keeps
    /// the cursor on the same character and moves rows between the screen and
    /// the scrollback as the height requires.
    pub(crate) fn resize_primary(&mut self, new_cols: u16, new_rows: u16, pending: &mut bool) {
        let (old_cols, old_rows) = (self.cols, self.rows);
        let (buf, cursor) = if self.alternate {
            (&mut self.inactive, &mut self.inactive_cursor)
        } else {
            (&mut self.lines, &mut self.cursor)
        };
        // The cursor keeps its row index as far as that is possible: a prompt
        // at the bottom stays at the bottom.
        let wanted_row = (cursor.row as usize).min(new_rows as usize - 1);
        let hist = self.history.len();
        let mut all: Vec<Slot> = Vec::with_capacity(hist + old_rows as usize);
        all.extend(self.history.drain(..));
        all.extend(buf.drain(..));
        // Flat position of the cursor: before the cell it points at, or one
        // past the end of the row when a wrap is pending.
        let row = (hist + cursor.row as usize).min(all.len().saturating_sub(1));
        let mark = (row, cursor.col, *pending);
        let (cur_abs, cur_col, cur_pending) =
            reflow::reflow(&mut all, old_cols, new_cols, Some(mark), &mut self.next_id);

        let total = all.len();
        let mut top = total.saturating_sub(new_rows as usize);
        // Never push the cursor's line into the scrollback.
        if cur_abs < top {
            top = cur_abs;
        }
        let mut cur_row = cur_abs - top;
        // Pull lines back out of the scrollback only as far as needed to keep
        // the cursor at its old row.
        while cur_row < wanted_row && top > 0 {
            top -= 1;
            cur_row += 1;
        }
        let end = (top + new_rows as usize).min(total);
        buf.extend(all.drain(top..end));
        self.history.clear();
        self.history.extend(all.drain(..top));
        while self.history.len() > self.history_cap {
            self.history.pop_front();
        }
        let mut fresh = 0u64;
        while buf.len() < new_rows as usize {
            buf.push_back(Slot::blank(new_cols, self.next_id + fresh));
            fresh += 1;
        }
        self.next_id = self.next_id.saturating_add(fresh);
        cursor.row = cur_row as u16;
        cursor.col = cur_col;
        *pending = cur_pending;
    }

    /// Resizes the alternate screen: rows are truncated or padded, never re-wrapped.
    pub(crate) fn resize_alternate(&mut self, new_cols: u16, new_rows: u16) {
        // The buffer is taken out so ids can be allocated while it is filled.
        let alternate = self.alternate;
        let mut buf = if alternate {
            std::mem::take(&mut self.lines)
        } else {
            std::mem::take(&mut self.inactive)
        };
        let mut cursor = if alternate {
            self.cursor
        } else {
            self.inactive_cursor
        };
        if !buf.is_empty() {
            buf.truncate(new_rows as usize);
            while buf.len() < new_rows as usize {
                let id = self.fresh_id();
                buf.push_back(Slot::blank(new_cols, id));
            }
            for slot in buf.iter_mut() {
                slot.line.resize(new_cols);
            }
            cursor.row = cursor.row.min(new_rows - 1);
            cursor.col = cursor.col.min(new_cols - 1);
        }
        if alternate {
            self.lines = buf;
            self.cursor = cursor;
        } else {
            self.inactive = buf;
            self.inactive_cursor = cursor;
        }
    }

    /// Erases every row of both buffers and the scrollback, keeping line ids.
    pub(crate) fn clear_everything(&mut self) {
        self.recent_image = None;
        self.images.clear();
        self.kitty_images.clear();
        for slot in self.lines.iter_mut().chain(self.inactive.iter_mut()) {
            slot.strips.clear();
            slot.line.set_flags(LineFlags::EMPTY);
            slot.line.set_mark(mark::NONE);
            slot.line.erase_all(Cell::BLANK);
        }
        self.history.clear();
        self.scroll_offset = 0;
        self.scroll_delta = 0;
    }

    /// Writes `text` at (`row`, `col`) with the given style, without moving
    /// the cursor. Wide characters occupy two cells. Returns the number of
    /// cells written. This bypasses the parser: it is for tests, benchmarks
    /// and tests only.
    pub fn put(
        &mut self,
        row: u16,
        col: u16,
        text: &str,
        fg: Color,
        bg: Color,
        attrs: Attrs,
    ) -> u16 {
        let cols = self.cols;
        let Some(line) = self.live_line_mut(row) else {
            return 0;
        };
        let mut c = col;
        for cluster in crate::clusters(text) {
            let width = crate::cluster_width(cluster);
            if width == 0 {
                continue;
            }
            if c.saturating_add(width) > cols {
                break;
            }
            let Some(ch) = cluster.chars().next() else {
                continue;
            };
            let style = if width == 2 {
                attrs.union(Attrs::WIDE)
            } else {
                attrs
            };
            line.write(c, Cell::new(ch, fg, bg, style));
            if width == 2 {
                line.write(c + 1, Cell::new('\0', fg, bg, attrs.union(Attrs::SPACER)));
            }
            if cluster.len() > ch.len_utf8() {
                line.push_extra(c, &cluster[ch.len_utf8()..]);
            }
            c += width;
        }
        self.touch_images(row, col..c);
        c - col
    }

    /// Clears `row` and writes `text` at its first column.
    pub fn put_line(&mut self, row: u16, text: &str, fg: Color, bg: Color, attrs: Attrs) -> u16 {
        self.touch_images(row, 0..u16::MAX);
        if let Some(line) = self.live_line_mut(row) {
            line.erase_all(Cell::BLANK);
        }
        self.put(row, 0, text, fg, bg, attrs)
    }
}
