use core::fmt;
use core::hash::{Hash, Hasher};
use core::ops::Range;

use crate::Cell;

/// Upper bound on the cell count of a line. Keeps the shared blank-row slice small.
pub const MAX_COLS: u16 = 1024;

/// Attributes of a whole [`Line`] rather than of a single cell.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(transparent)]
pub struct LineFlags(pub u8);

impl LineFlags {
    pub const EMPTY: LineFlags = LineFlags(0);
    /// The line continues on the next one because of autowrap (so text
    /// extraction joins them and reflow can merge them).
    pub const WRAPPED: LineFlags = LineFlags(1 << 0);
    /// DEC double-width line (`ESC # 6`).
    pub const DOUBLE_WIDTH: LineFlags = LineFlags(1 << 1);
    /// DEC double-height, top half (`ESC # 3`).
    pub const DOUBLE_HEIGHT_TOP: LineFlags = LineFlags(1 << 2);
    /// DEC double-height, bottom half (`ESC # 4`).
    pub const DOUBLE_HEIGHT_BOTTOM: LineFlags = LineFlags(1 << 3);

    pub const fn contains(self, other: LineFlags) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn intersects(self, other: LineFlags) -> bool {
        self.0 & other.0 != 0
    }

    pub const fn union(self, other: LineFlags) -> LineFlags {
        LineFlags(self.0 | other.0)
    }

    pub const fn without(self, other: LineFlags) -> LineFlags {
        LineFlags(self.0 & !other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn names(self) -> impl Iterator<Item = &'static str> {
        const ALL: [(u8, &str); 4] = [
            (0, "wrapped"),
            (1, "double_width"),
            (2, "double_height_top"),
            (3, "double_height_bottom"),
        ];
        ALL.into_iter()
            .filter(move |&(bit, _)| self.0 & (1 << bit) != 0)
            .map(|(_, name)| name)
    }
}

impl fmt::Debug for LineFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            f.write_str("LineFlags()")
        } else {
            f.debug_tuple("LineFlags")
                .field(&self.names().collect::<Vec<_>>())
                .finish()
        }
    }
}

/// Shell-integration marks stored per line (OSC 133: `A` prompt start,
/// `B` input start, `C` command start / end of prompt).
pub mod mark {
    pub const NONE: u8 = 0;
    pub const PROMPT: u8 = 1;
    pub const INPUT: u8 = 2;
    pub const OUTPUT: u8 = 3;
}

/// Zero-width text attached to the character in column `col` of a line: the
/// combining marks and other zero-width code points that followed it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Extra {
    pub col: u16,
    pub text: Box<str>,
}

/// One row of the terminal grid.
///
/// Lines are sparse: a line that has only ever been read (or erased to
/// blanks) owns no heap allocation. All cells of such a line read as
/// [`Cell::BLANK`]. The first write materialises a contiguous `[Cell]`.
#[derive(Clone)]
pub struct Line {
    len: u16,
    flags: LineFlags,
    mark: u8,
    cells: Option<Vec<Cell>>,
    /// Sorted by `col`; at most one entry per column. Almost always `None`.
    extras: Option<Vec<Extra>>,
}

static BLANKS: [Cell; MAX_COLS as usize] = [Cell::BLANK; MAX_COLS as usize];

impl Line {
    /// A blank line of `len` cells, with no allocation.
    pub const fn new(len: u16) -> Line {
        Line {
            len: if len > MAX_COLS { MAX_COLS } else { len },
            flags: LineFlags::EMPTY,
            mark: mark::NONE,
            cells: None,
            extras: None,
        }
    }

    /// Takes ownership of `cells` (truncated to [`MAX_COLS`]).
    pub fn from_vec(cells: Vec<Cell>) -> Line {
        let mut cells = cells;
        cells.truncate(MAX_COLS as usize);
        let len = cells.len() as u16;
        Line {
            len,
            flags: LineFlags::EMPTY,
            mark: mark::NONE,
            cells: Some(cells),
            extras: None,
        }
    }

    /// A materialised line where every cell is `cell`.
    pub fn filled(len: u16, cell: Cell) -> Line {
        let mut line = Line::new(len);
        if !cell.is_blank() {
            line.cells = Some(vec![cell; line.len as usize]);
        }
        line
    }

    #[inline]
    pub fn len(&self) -> u16 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn flags(&self) -> LineFlags {
        self.flags
    }

    #[inline]
    pub fn set_flags(&mut self, flags: LineFlags) {
        self.flags = flags;
    }

    pub fn wrapped(&self) -> bool {
        self.flags.intersects(LineFlags::WRAPPED)
    }

    pub fn set_wrapped(&mut self, wrapped: bool) {
        self.set_flag(LineFlags::WRAPPED, wrapped);
    }

    pub fn set_flag(&mut self, flag: LineFlags, on: bool) {
        self.flags = if on {
            self.flags.union(flag)
        } else {
            self.flags.without(flag)
        };
    }

    pub fn mark(&self) -> u8 {
        self.mark
    }

    #[inline]
    pub fn set_mark(&mut self, mark: u8) {
        self.mark = mark;
    }

    /// True when every cell is [`Cell::BLANK`] and there are no extras.
    pub fn is_blank(&self) -> bool {
        let cells_blank = match &self.cells {
            Some(cells) => cells.iter().all(|c| c.is_blank()),
            None => true,
        };
        cells_blank && self.extras.as_ref().is_none_or(|e| e.is_empty())
    }

    /// True when the line currently owns a cell buffer.
    #[inline]
    pub fn is_materialised(&self) -> bool {
        self.cells.is_some()
    }

    /// All cells. For a sparse line this is a shared slice of blanks; do not
    /// rely on it staying valid across mutations of the line.
    pub fn cells(&self) -> &[Cell] {
        match &self.cells {
            Some(cells) => cells,
            None => &BLANKS[..self.len as usize],
        }
    }

    /// All cells, materialising the line if needed. Prefer the targeted
    /// writers (`write`, `erase`, `insert_cells`, `delete_cells`) when the
    /// character in a cell is replaced: they also drop the cell's extras.
    #[inline]
    pub fn cells_mut(&mut self) -> &mut [Cell] {
        self.materialise();
        self.cells.as_mut().expect("materialised")
    }

    pub fn get(&self, col: u16) -> Cell {
        self.cells()
            .get(col as usize)
            .copied()
            .unwrap_or(Cell::BLANK)
    }

    /// Replaces the cell at `col` (out of range columns are ignored) and
    /// forgets any zero-width text attached to it.
    pub fn write(&mut self, col: u16, cell: Cell) {
        if col >= self.len {
            return;
        }
        if cell.is_blank() {
            if let Some(cells) = &mut self.cells {
                cells[col as usize] = Cell::BLANK;
            }
            self.remove_extras(col..col + 1);
            return;
        }
        self.materialise();
        self.cells.as_mut().expect("materialised")[col as usize] = cell;
        self.remove_extras(col..col + 1);
    }

    /// Fills `range` (clamped to the line) with `fill` and drops the extras
    /// in it. This is the erase operation of EL / ED / DCH / ECH.
    pub fn erase(&mut self, range: Range<u16>, fill: Cell) {
        let range = self.clamp(range);
        if range.is_empty() {
            return;
        }
        if !fill.is_blank() {
            self.materialise();
            self.cells.as_mut().expect("materialised")[range.start as usize..range.end as usize]
                .fill(fill);
        } else if let Some(cells) = &mut self.cells {
            cells[range.start as usize..range.end as usize].fill(Cell::BLANK);
        }
        self.remove_extras(range);
    }

    pub fn erase_all(&mut self, fill: Cell) {
        self.erase(0..self.len, fill);
    }

    /// Inserts `count` blank-ish cells (filled with `fill`) at `at`, shifting
    /// the rest of the line right; what falls off the right end is lost.
    pub fn insert_cells(&mut self, at: u16, count: u16, fill: Cell) {
        if count == 0 || at >= self.len {
            return;
        }
        if self.is_blank() && fill.is_blank() {
            return;
        }
        self.materialise();
        let (len, at, count) = (
            self.len as usize,
            at as usize,
            (count.min(self.len - at)) as usize,
        );
        self.cells
            .as_mut()
            .expect("materialised")
            .copy_within(at..len - count, at + count);
        self.cells.as_mut().expect("materialised")[at..at + count].fill(fill);
        if let Some(extras) = &mut self.extras {
            extras.retain_mut(|e| {
                if e.col as usize >= at {
                    e.col = e.col.saturating_add(count as u16);
                }
                (e.col as usize) < len
            });
        }
    }

    /// Removes `count` cells starting at `at`, shifting the rest of the line
    /// left and filling the vacated tail with `fill`.
    pub fn delete_cells(&mut self, at: u16, count: u16, fill: Cell) {
        if count == 0 || at >= self.len {
            return;
        }
        if self.is_blank() && fill.is_blank() {
            return;
        }
        self.materialise();
        let count = (count.min(self.len - at)) as usize;
        let (len, at) = (self.len as usize, at as usize);
        self.cells
            .as_mut()
            .expect("materialised")
            .copy_within(at + count..len, at);
        self.cells.as_mut().expect("materialised")[len - count..].fill(fill);
        if let Some(extras) = &mut self.extras {
            let end = at + count;
            extras.retain_mut(|e| {
                let col = e.col as usize;
                if col >= end {
                    e.col -= count as u16;
                    true
                } else {
                    col < at
                }
            });
        }
    }

    /// Sets the line length, blanking new cells and dropping cells (and
    /// extras) that no longer fit.
    pub fn resize(&mut self, len: u16) {
        let len = len.min(MAX_COLS);
        if len == self.len {
            return;
        }
        if len < self.len {
            if let Some(extras) = &mut self.extras {
                extras.retain(|e| (e.col as usize) < len as usize);
            }
        }
        if let Some(cells) = &mut self.cells {
            cells.resize(len as usize, Cell::BLANK);
        }
        self.len = len;
    }

    pub fn into_vec(self) -> Vec<Cell> {
        match self.cells {
            Some(cells) => cells,
            None => vec![Cell::BLANK; self.len as usize],
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = Cell> + '_ {
        self.cells().iter().copied()
    }

    // ---- zero-width extras -------------------------------------------------

    #[inline]
    pub fn has_extras(&self) -> bool {
        self.extras.as_ref().is_some_and(|e| !e.is_empty())
    }

    /// The zero-width text attached to column `col`, if any.
    pub fn extra(&self, col: u16) -> Option<&str> {
        self.extras
            .as_deref()?
            .binary_search_by_key(&col, |e| e.col)
            .ok()
            .map(|i| self.extras.as_deref().unwrap()[i].text.as_ref())
    }

    /// All extras, in column order.
    pub fn extras(&self) -> impl Iterator<Item = (u16, &str)> + '_ {
        self.extras
            .iter()
            .flatten()
            .map(|e| (e.col, e.text.as_ref()))
    }

    /// Replaces the zero-width text attached to column `col` (`None` removes it).
    pub fn set_extra(&mut self, col: u16, text: Option<Box<str>>) {
        match text {
            Some(text) if !text.is_empty() && col < self.len => {
                let extras = self.extras.get_or_insert_with(Vec::new);
                match extras.binary_search_by_key(&col, |e| e.col) {
                    Ok(i) => extras[i].text = text,
                    Err(i) => extras.insert(i, Extra { col, text }),
                }
            }
            _ => self.remove_extras(col..col.saturating_add(1)),
        }
    }

    /// Appends zero-width text to the character in column `col`.
    pub fn push_extra(&mut self, col: u16, text: &str) {
        if text.is_empty() || col >= self.len {
            return;
        }
        let extras = self.extras.get_or_insert_with(Vec::new);
        match extras.binary_search_by_key(&col, |e| e.col) {
            Ok(i) => extras[i].text = format!("{}{}", extras[i].text, text).into_boxed_str(),
            Err(i) => extras.insert(
                i,
                Extra {
                    col,
                    text: text.into(),
                },
            ),
        }
    }

    fn remove_extras(&mut self, range: Range<u16>) {
        if let Some(extras) = &mut self.extras {
            extras.retain(|e| e.col < range.start || e.col >= range.end);
            if extras.is_empty() {
                self.extras = None;
            }
        }
    }

    // ---- text --------------------------------------------------------------

    /// Appends the line's text to `out`: each character followed by its
    /// zero-width text, with trailing blanks omitted.
    pub fn write_text(&self, out: &mut String) {
        let cells = self.cells();
        let mut end = 0usize;
        for (i, c) in cells.iter().enumerate() {
            if c.ch != ' ' && c.ch != '\0' || self.extra(i as u16).is_some() {
                end = i + 1;
            }
        }
        for (i, c) in cells.iter().enumerate().take(end) {
            if c.ch != '\0' {
                out.push(c.ch);
            }
            if let Some(extra) = self.extra(i as u16) {
                out.push_str(extra);
            }
        }
    }

    pub fn text(&self) -> String {
        let mut s = String::new();
        self.write_text(&mut s);
        s
    }

    fn clamp(&self, range: Range<u16>) -> Range<u16> {
        range.start.min(self.len)..range.end.min(self.len)
    }

    fn materialise(&mut self) {
        if self.cells.is_none() {
            self.cells = Some(vec![Cell::BLANK; self.len as usize]);
        }
    }
}

impl Default for Line {
    fn default() -> Line {
        Line::new(0)
    }
}

/// Equality by content: a sparse blank line equals a materialised one.
impl PartialEq for Line {
    fn eq(&self, other: &Line) -> bool {
        self.len == other.len
            && self.flags == other.flags
            && self.mark == other.mark
            && self.cells() == other.cells()
            && self.has_extras() == other.has_extras()
            && self
                .extras
                .iter()
                .flatten()
                .eq(other.extras.iter().flatten())
    }
}

impl Eq for Line {}

impl Hash for Line {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.len.hash(state);
        self.flags.hash(state);
        self.mark.hash(state);
        for c in self.cells() {
            state.write_u128(c.to_bits());
        }
        for e in self.extras.iter().flatten() {
            e.col.hash(state);
            e.text.hash(state);
        }
    }
}

impl fmt::Debug for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Line({:?}, len={}, {:?}, mark={}",
            self.text(),
            self.len,
            self.flags,
            self.mark
        )?;
        if self.has_extras() {
            f.write_str(", extras=[")?;
            for (i, (col, text)) in self.extras().enumerate() {
                if i > 0 {
                    f.write_str(", ")?;
                }
                write!(f, "{col}:{text:?}")?;
            }
            f.write_str("]")?;
        }
        f.write_str(")")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Attrs, Color};

    fn styled(ch: char) -> Cell {
        Cell::new(ch, Color::indexed(2), Color::indexed(17), Attrs::BOLD)
    }

    /// The characters of the cells only (spacers shown as blanks), ignoring extras.
    fn chars(line: &Line) -> String {
        line.cells()
            .iter()
            .map(|c| if c.ch == '\0' { ' ' } else { c.ch })
            .collect()
    }

    #[test]
    fn sparse_line_reads_as_blanks_without_allocating() {
        let line = Line::new(80);
        assert!(!line.is_materialised());
        assert!(line.is_blank());
        assert_eq!(line.len(), 80);
        assert_eq!(line.cells().len(), 80);
        assert_eq!(line.get(0), Cell::BLANK);
        assert_eq!(line.get(79), Cell::BLANK);
        assert_eq!(line.get(80), Cell::BLANK);
        assert_eq!(line.text(), "");
    }

    #[test]
    fn writing_materialises_only_once() {
        let mut line = Line::new(10);
        line.write(4, styled('x'));
        assert!(line.is_materialised());
        assert_eq!(line.cells()[3], Cell::BLANK);
        assert_eq!(line.cells()[4], styled('x'));
        assert!(!line.is_blank());
        line.write(4, Cell::BLANK);
        assert!(line.is_blank(), "erasing back to blanks is detected");
        line.write(20, styled('y'));
        assert!(line.is_blank(), "out of range writes are ignored");
    }

    #[test]
    fn erase_respects_bce_and_extras() {
        let mut line = Line::from_vec(vec![styled('a'); 10]);
        line.push_extra(2, "\u{301}");
        line.push_extra(7, "\u{301}");
        let bg = Cell::new(' ', Color::DEFAULT, Color::indexed(5), Attrs::EMPTY);
        line.erase(2..5, bg);
        assert_eq!(&line.cells()[..2], &[styled('a'), styled('a')][..]);
        assert_eq!(line.cells()[2], bg);
        assert_eq!(line.cells()[4], bg);
        assert_eq!(line.cells()[5], styled('a'));
        assert_eq!(line.extra(2), None);
        assert_eq!(line.extra(7), Some("\u{301}"));
        line.erase(0..1000, Cell::BLANK);
        assert!(line.is_blank());
        assert!(line.get(9) == Cell::BLANK);
    }

    #[test]
    fn erase_of_blank_range_on_sparse_line_stays_sparse() {
        let mut line = Line::new(10);
        line.erase(3..7, Cell::BLANK);
        assert!(!line.is_materialised());
        line.erase(3..7, styled(' '));
        assert!(line.is_materialised());
        assert_eq!(line.cells()[2], Cell::BLANK);
        assert_eq!(line.cells()[3].bg, Color::indexed(17));
    }

    #[test]
    fn insert_and_delete_shift_cells_and_extras() {
        let mut line = Line::from_vec("0123456789".chars().map(styled).collect());
        line.push_extra(4, "\u{301}");
        line.push_extra(1, "\u{300}");

        line.insert_cells(2, 3, Cell::BLANK);
        assert_eq!(chars(&line), "01   23456");
        assert_eq!(line.extra(1), Some("\u{300}"));
        assert_eq!(line.extra(4), None);
        assert_eq!(line.extra(7), Some("\u{301}"));

        line.delete_cells(2, 3, Cell::BLANK);
        assert_eq!(chars(&line), "0123456   ");
        assert_eq!(line.extra(1), Some("\u{300}"));
        assert_eq!(line.extra(4), Some("\u{301}"));

        // Removes columns 3 and 4, which drops the extra that lived in column 4.
        line.delete_cells(3, 2, styled('!'));
        assert_eq!(chars(&line), "01256   !!");
        assert_eq!(line.extra(1), Some("\u{300}"));
        assert_eq!(line.extra(4), None);

        line.insert_cells(9, 5, styled('.'));
        assert_eq!(chars(&line), "01256   !.");

        line.insert_cells(0, 3, styled('.'));
        assert_eq!(chars(&line), "...01256  ");

        let mut sparse = Line::new(5);
        sparse.insert_cells(0, 2, Cell::BLANK);
        sparse.delete_cells(0, 2, Cell::BLANK);
        assert!(!sparse.is_materialised());
        assert_eq!(sparse.text(), "");
    }

    #[test]
    fn resize_grows_and_shrinks() {
        let mut line = Line::from_vec("abcdef".chars().map(styled).collect());
        line.push_extra(5, "\u{301}");
        line.resize(4);
        assert_eq!(line.text(), "abcd");
        assert_eq!(line.extra(5), None);
        assert_eq!(line.len(), 4);
        line.resize(6);
        assert_eq!(line.text(), "abcd");
        assert_eq!(line.cells().len(), 6);
        let big = Line::new(u16::MAX);
        assert_eq!(big.len(), MAX_COLS);
    }

    #[test]
    fn extras_are_sorted_and_appended() {
        let mut line = Line::from_vec("abc".chars().map(styled).collect());
        line.push_extra(2, "z");
        line.push_extra(0, "x");
        line.push_extra(1, "y");
        line.push_extra(1, "y2");
        assert_eq!(
            line.extras().collect::<Vec<_>>(),
            vec![(0, "x"), (1, "yy2"), (2, "z")]
        );
        assert_eq!(line.text(), "axbyy2cz");
        assert!(line.has_extras());
        line.set_extra(1, None);
        assert_eq!(line.extra(1), None);
        assert_eq!(line.text(), "axbcz");
        line.set_extra(2, Some("!".into()));
        assert_eq!(line.text(), "axbc!");
        line.set_extra(2, Some("".into()));
        assert_eq!(line.text(), "axbc");
        assert!(line.has_extras(), "the extra in column 0 is still there");
        line.set_extra(0, None);
        assert!(!line.has_extras());
        assert_eq!(line.text(), "abc");
        assert_eq!(
            line,
            Line::from_vec("abc".chars().map(styled).collect()),
            "removing the last extra releases the list"
        );
        line.push_extra(3, "ignored");
        assert!(!line.has_extras());
    }

    #[test]
    fn write_clears_the_cells_extra() {
        let mut line = Line::from_vec("ab".chars().map(styled).collect());
        line.push_extra(1, "\u{301}");
        line.write(1, styled('c'));
        assert_eq!(line.extra(1), None);
        assert_eq!(line.text(), "ac");
    }

    #[test]
    fn text_skips_spacers_and_trims_blanks() {
        let wide = styled('中').attrs.union(Attrs::WIDE);
        let spacer = Cell::new('\0', Color::DEFAULT, Color::indexed(17), Attrs::SPACER);
        let mut line = Line::from_vec(vec![
            styled('a'),
            Cell::new('中', Color::indexed(2), Color::indexed(17), wide),
            spacer,
            styled(' '),
            styled(' '),
        ]);
        assert_eq!(line.text(), "a中");
        line.push_extra(3, "\u{301}");
        assert_eq!(line.text(), "a中 \u{301}");
    }

    #[test]
    fn equality_and_hash_agree_for_sparse_and_materialised() {
        use std::hash::{DefaultHasher, Hasher};
        let hash = |l: &Line| {
            let mut h = DefaultHasher::new();
            l.hash(&mut h);
            h.finish()
        };
        let sparse = Line::new(7);
        let mut materialised = Line::new(7);
        materialised.cells_mut();
        let mut filled = Line::filled(7, Cell::BLANK);
        filled.cells_mut();
        assert_eq!(sparse, materialised);
        assert_eq!(sparse, filled);
        assert_eq!(hash(&sparse), hash(&materialised));

        let mut a = Line::new(7);
        a.write(1, styled('q'));
        let mut b = Line::from_vec(vec![Cell::BLANK, styled('q'), Cell::BLANK]);
        b.resize(7);
        assert_eq!(a, b);
        assert_eq!(hash(&a), hash(&b));
        b.push_extra(1, "x");
        assert_ne!(a, b);
        assert_ne!(hash(&a), hash(&b));
        b.set_extra(1, None);
        assert_eq!(a, b);
    }

    #[test]
    fn debug_shows_text_and_flags() {
        let mut line = Line::new(4);
        line.write(0, styled('h'));
        line.set_wrapped(true);
        line.set_mark(mark::PROMPT);
        assert_eq!(
            format!("{line:?}"),
            "Line(\"h\", len=4, LineFlags([\"wrapped\"]), mark=1)"
        );
        line.push_extra(0, "e");
        assert_eq!(
            format!("{line:?}"),
            "Line(\"he\", len=4, LineFlags([\"wrapped\"]), mark=1, extras=[0:\"e\"])"
        );
        assert_eq!(format!("{:?}", LineFlags::EMPTY), "LineFlags()");
    }
}
