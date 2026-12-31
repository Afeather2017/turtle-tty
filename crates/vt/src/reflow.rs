//! Re-wrapping lines when the width of the terminal changes.
//!
//! A row flagged [`LineFlags::WRAPPED`] continues on the next row. Each run of
//! such rows is one logical line; when the width changes every logical line
//! is measured again at the new width, as Konsole's `resizeWithCupy` does.
//! The cursor follows the character it was in front of.

use std::collections::VecDeque;

use turtle_tty_model::{mark, Attrs, Cell, Line, LineFlags};

use crate::screen::Slot;

/// The DEC line-size flags: lines that carry them keep their shape.
const SIZED: LineFlags = LineFlags(
    LineFlags::DOUBLE_WIDTH.0 | LineFlags::DOUBLE_HEIGHT_TOP.0 | LineFlags::DOUBLE_HEIGHT_BOTTOM.0,
);

/// A cursor position: row (an index into the rows being re-wrapped), column,
/// and whether a wrap is pending at the end of the row.
type CursorPos = (usize, u16, bool);

/// Re-wraps `rows`, a run of physical rows each `old_cols` wide, for a width
/// of `new_cols`.
///
/// Rows keep their ids while they survive; rows created by re-wrapping take
/// new ids from `next_id`. `cursor` is the position to track. Returns its new
/// position, or `(0, 0, false)` if it was not inside `rows`.
pub(crate) fn reflow(
    rows: &mut Vec<Slot>,
    old_cols: u16,
    new_cols: u16,
    cursor: Option<CursorPos>,
    next_id: &mut u64,
) -> CursorPos {
    let mut ctx = Ctx {
        old_cols: old_cols as usize,
        new_cols: new_cols as usize,
        next_id,
        out: Vec::with_capacity(rows.len()),
    };
    let mut src = std::mem::take(rows);
    let mut result = None;
    let mut i = 0;
    while i < src.len() {
        // `i..=j` is one logical line: every row but the last continues.
        let mut j = i;
        while j + 1 < src.len() && src[j].line.wrapped() {
            j += 1;
        }
        let cur = cursor.filter(|(r, _, _)| *r >= i && *r <= j);
        let sized = src[i..=j]
            .iter()
            .any(|s| !s.strips.is_empty() || s.line.flags().intersects(SIZED));
        if new_cols == old_cols || sized || (j == i && new_cols > old_cols) {
            ctx.keep(&mut src[i..=j], i, cur, &mut result);
        } else {
            ctx.rewrap(&src[i..=j], i, cur, &mut result);
            for slot in &mut src[i..=j] {
                *slot = Slot::vacant();
            }
        }
        i = j + 1;
    }
    *rows = ctx.out;
    result.unwrap_or((0, 0, false))
}

struct Ctx<'a> {
    old_cols: usize,
    new_cols: usize,
    next_id: &'a mut u64,
    out: Vec<Slot>,
}

impl Ctx<'_> {
    fn fresh(&mut self) -> u64 {
        let id = *self.next_id;
        *self.next_id = id.saturating_add(1);
        id
    }

    /// Keeps the rows as they are (only padding or truncating them): when the
    /// width is unchanged, for DEC-sized lines, and for a standalone row that
    /// is being widened.
    fn keep(
        &mut self,
        src: &mut [Slot],
        first: usize,
        cur: Option<CursorPos>,
        result: &mut Option<CursorPos>,
    ) {
        for (t, slot) in src.iter_mut().enumerate() {
            let mut slot = slot.take();
            slot.line.resize(self.new_cols as u16);
            if let Some((r, col, pending)) = cur {
                if r == first + t {
                    let (oc, nc) = (self.old_cols as u16, self.new_cols as u16);
                    // The cursor's row does not move; its column does. A
                    // pending wrap at the old last column either becomes a
                    // plain position past the text (wider line) or stays
                    // pending at the new last column (narrower or equal).
                    // Earlier logical lines may have gained or lost rows.
                    let r = self.out.len();
                    *result = Some(if pending {
                        if oc < nc {
                            (r, oc, false)
                        } else {
                            (r, nc - 1, true)
                        }
                    } else {
                        (r, col.min(nc - 1), false)
                    });
                }
            }
            self.out.push(slot);
        }
    }

    /// Joins the rows of one logical line and splits them again at the new
    /// width.
    fn rewrap(
        &mut self,
        src: &[Slot],
        first: usize,
        cur: Option<CursorPos>,
        result: &mut Option<CursorPos>,
    ) {
        let (oc, nc) = (self.old_cols, self.new_cols);
        let count = src.len();

        // The logical line as one flat sequence of cells.
        let mut cells: Vec<Cell> = Vec::with_capacity(count * oc);
        let mut extras: VecDeque<(usize, Box<str>)> = VecDeque::new();
        for (r, slot) in src.iter().enumerate() {
            let line = &slot.line;
            let have = (line.len() as usize).min(oc);
            cells.extend_from_slice(&line.cells()[..have]);
            cells.resize((r + 1) * oc, Cell::BLANK);
            for (col, text) in line.extras() {
                if (col as usize) < oc {
                    extras.push_back((r * oc + col as usize, Box::from(text)));
                }
            }
        }
        // Trailing blanks carry nothing, unless zero-width text sits on them.
        let mut len = cells.len();
        while len > 0
            && cells[len - 1].is_blank()
            && !extras.back().is_some_and(|(i, _)| *i >= len - 1)
        {
            len -= 1;
        }
        // The cursor as a flat index: the cell it is in front of, one past
        // the row's end when a wrap is pending.
        let flat =
            cur.map(|(r, col, pending)| (r - first) * oc + col as usize + usize::from(pending));
        if let Some(f) = flat {
            if f > len {
                len = f.min(cells.len());
            }
        }

        type Row = (Vec<Cell>, Vec<(u16, Box<str>)>);
        let mut rows: Vec<Row> = Vec::new();
        let mut row: Option<Row> = None;
        let mut col = 0usize;
        let mut cur_result: Option<CursorPos> = None;
        let mut k = 0usize;
        while k < len {
            let wide = cells[k].is_wide();
            let width = if wide { 2 } else { 1 };
            if width > nc {
                // A wide character cannot fit on a one-column row at all:
                // both halves become blanks.
                if cur_result.is_none() && (flat == Some(k) || flat == Some(k + 1)) {
                    cur_result = Some((rows.len(), col as u16, false));
                }
                let mut blank = cells[k];
                blank.clear_char();
                if row.is_none() {
                    row = Some((Vec::with_capacity(nc), Vec::new()));
                }
                if let Some((cells_out, _)) = row.as_mut() {
                    cells_out.push(blank);
                }
                k += 2;
                col += 1;
                if col == nc {
                    if let Some(done) = row.take() {
                        rows.push(done);
                    }
                    col = 0;
                }
                continue;
            }
            if col + width > nc {
                // A wide character never straddles the margin: close this row
                // (padded with blanks) and continue on the next one.
                if let Some(done) = row.take() {
                    rows.push(done);
                }
                col = 0;
                continue;
            }
            if row.is_none() {
                row = Some((Vec::with_capacity(nc), Vec::new()));
            }
            // The cursor is recorded at the wide character's first half: a
            // spacer cell (or the half after it) maps in front of the pair.
            // The check runs after any wrap above, so the row index and
            // column are the ones the pair actually lands on, and it only
            // records once so the spacer iteration cannot move it.
            if cur_result.is_none() && (flat == Some(k) || (wide && flat == Some(k + 1))) {
                cur_result = Some((rows.len(), col as u16, false));
            }
            if let Some((cells_out, extras_out)) = row.as_mut() {
                // A spacer that lost its wide character reads as a blank.
                let cell = if cells[k].is_spacer() && !wide {
                    let mut c = cells[k];
                    c.clear_char();
                    c
                } else {
                    cells[k]
                };
                cells_out.push(cell);
                while extras.front().is_some_and(|(i, _)| *i == k) {
                    if let Some((_, text)) = extras.pop_front() {
                        extras_out.push((col as u16, text));
                    }
                }
                if wide {
                    cells_out.push(if k + 1 < cells.len() {
                        cells[k + 1]
                    } else {
                        spacer_like(cell)
                    });
                }
            }
            col += 1;
            k += 1;
            if wide {
                k += 1;
                col += 1;
            }
            if col == nc {
                if let Some(done) = row.take() {
                    rows.push(done);
                }
                col = 0;
            }
        }
        if flat.is_some() && cur_result.is_none() {
            // Right after the last cell: on the row being filled, or at the
            // very end of the last complete row.
            let r = rows.len();
            cur_result = if col > 0 {
                Some((r, col as u16, false))
            } else if rows.is_empty() {
                rows.push((Vec::new(), Vec::new()));
                Some((0, 0, false))
            } else {
                Some((r - 1, nc as u16 - 1, true))
            };
        }
        if let Some(open) = row {
            rows.push(open);
        }

        let last = rows.len().saturating_sub(1);
        let first_out = self.out.len();
        for (t, (mut cells, extras)) in rows.into_iter().enumerate() {
            cells.resize(nc, Cell::BLANK);
            let mut line = Line::from_vec(cells);
            for (col, text) in extras {
                line.set_extra(col, Some(text));
            }
            let mut flags = src[0].line.flags().without(LineFlags::WRAPPED);
            if t < last {
                flags = flags.union(LineFlags::WRAPPED);
            }
            line.set_flags(flags);
            line.set_mark(if t < count {
                src[t].line.mark()
            } else {
                mark::NONE
            });
            let id = if t < count { src[t].id } else { self.fresh() };
            self.out.push(Slot {
                line,
                id,
                strips: Vec::new(),
            });
        }
        if let Some((r, col, pending)) = cur_result {
            *result = Some((first_out + r, col, pending));
        }
    }
}

/// The second half of the wide character in `head`, should its real spacer be
/// missing.
fn spacer_like(head: Cell) -> Cell {
    let mut spacer = head;
    spacer.ch = '\0';
    spacer.attrs = Attrs(head.attrs.without(Attrs::WIDE).0 | Attrs::SPACER.0);
    spacer
}

#[cfg(test)]
mod tests {
    use super::*;
    use turtle_tty_model::Color;

    use unicode_width::UnicodeWidthChar;

    /// A row holding `text`, with wide characters as `[WIDE][SPACER]` pairs.
    fn row(text: &str, cols: u16, id: u64, wrapped: bool) -> Slot {
        let mut line = Line::new(cols);
        let mut c = 0u16;
        for ch in text.chars() {
            match ch.width().unwrap_or(0) {
                2 if c + 2 <= cols => {
                    line.write(
                        c,
                        Cell::new(ch, Color::DEFAULT, Color::DEFAULT, Attrs::WIDE),
                    );
                    line.write(
                        c + 1,
                        Cell::new('\0', Color::DEFAULT, Color::DEFAULT, Attrs::SPACER),
                    );
                    c += 2;
                }
                1 if c < cols => {
                    line.write(c, Cell::plain(ch));
                    c += 1;
                }
                _ => {}
            }
        }
        line.set_wrapped(wrapped);
        Slot {
            line,
            id,
            strips: Vec::new(),
        }
    }

    fn texts(rows: &[Slot]) -> Vec<String> {
        rows.iter().map(|s| s.line.text()).collect()
    }

    #[test]
    fn narrowing_splits_wrapped_lines() {
        let mut rows = vec![row("0123456789", 10, 7, false)];
        let cur = reflow(&mut rows, 10, 4, None, &mut 100);
        assert_eq!(cur, (0, 0, false));
        assert_eq!(texts(&rows), ["0123", "4567", "89"]);
        assert!(rows[0].line.wrapped() && rows[1].line.wrapped());
        assert!(!rows[2].line.wrapped());
        assert_eq!(rows[0].id, 7, "the first row keeps its id");
        assert!(
            rows[1].id >= 100 && rows[2].id > rows[1].id,
            "new rows get fresh ids"
        );
    }

    #[test]
    fn widening_joins_wrapped_lines() {
        let mut rows = vec![
            row("0123456789", 10, 1, true),
            row("abc", 10, 2, false),
            row("zz", 10, 3, false),
        ];
        let mut next = 50;
        let cur = reflow(&mut rows, 10, 20, Some((1, 2, false)), &mut next);
        assert_eq!(texts(&rows), ["0123456789abc", "zz"]);
        assert_eq!((cur.0, cur.1), (0, 12), "the cursor stays in front of 'c'");
        assert_eq!(rows[0].id, 1);
        assert_eq!(rows[1].id, 3);
        assert!(!rows[0].line.wrapped());
    }

    #[test]
    fn wide_characters_never_straddle() {
        // "ab中cd" at 4 columns: 中 fits exactly at columns 2–3 of the row.
        let mut rows = vec![row("ab中cd", 6, 1, false)];
        let cur = reflow(&mut rows, 6, 4, Some((0, 4, false)), &mut 10);
        assert_eq!(texts(&rows), ["ab中", "cd"]);
        assert!(rows[0].line.get(2).is_wide() && rows[0].line.get(3).is_spacer());
        // The cursor was in front of 'c' (column 4): now at column 0 of the second row.
        assert_eq!(cur, (1, 0, false));
        // At three columns there is a gap before the wide character, and a
        // cursor on its second half moves in front of it.
        let mut rows = vec![row("ab中cd", 6, 1, false)];
        let cur = reflow(&mut rows, 6, 3, Some((0, 3, false)), &mut 10);
        assert_eq!(texts(&rows), ["ab", "中c", "d"]);
        assert!(
            rows[0].line.get(2).is_blank(),
            "the gap before a wrapped wide char is blank"
        );
        assert_eq!(cur, (1, 0, false));
        // A one-column screen cannot show wide characters at all.
        let mut rows = vec![row("中a", 4, 1, false)];
        let cur = reflow(&mut rows, 4, 1, Some((0, 1, false)), &mut 10);
        assert_eq!(texts(&rows), ["", "a"]);
        assert_eq!(cur, (0, 0, false));
    }

    #[test]
    fn cursor_positions_map_forward() {
        // A wrap pending past the last character: after narrowing the cursor
        // sits right after that character, no longer pending.
        let mut rows = vec![row("0123456789", 10, 1, false)];
        let next = &mut 100;
        assert_eq!(
            reflow(&mut rows, 10, 4, Some((0, 9, true)), next),
            (2, 2, false)
        );
        // ... and moves past the text when widening.
        let mut rows = vec![row("0123456789", 10, 1, false)];
        assert_eq!(
            reflow(&mut rows, 10, 20, Some((0, 9, true)), next),
            (0, 10, false)
        );
        // A cursor in the blank tail of a short line ends up on the last row
        // of the line, at its end.
        let mut rows = vec![row("abc", 10, 1, false)];
        assert_eq!(
            reflow(&mut rows, 10, 4, Some((0, 8, false)), next),
            (1, 3, true)
        );
        assert_eq!(texts(&rows), ["abc", ""]);
        // A cursor inside the text keeps its distance from the start.
        let mut rows = vec![row("abc", 10, 1, false)];
        assert_eq!(
            reflow(&mut rows, 10, 2, Some((0, 2, false)), next),
            (1, 0, false)
        );
        // The cursor at the very start of an all-blank wrapped run.
        let mut rows = vec![row("", 10, 1, true), row("", 10, 2, false)];
        assert_eq!(
            reflow(&mut rows, 10, 4, Some((0, 0, false)), next),
            (0, 0, false)
        );
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn same_width_only_pads_or_truncates() {
        let mut rows = vec![row("abc", 5, 1, true), row("def", 5, 2, false)];
        let cur = reflow(&mut rows, 5, 5, Some((1, 1, false)), &mut 9);
        assert_eq!(cur, (1, 1, false));
        assert_eq!(texts(&rows), ["abc", "def"]);
        assert!(rows[0].line.wrapped(), "flags are untouched");
    }

    #[test]
    fn extras_follow_their_cell() {
        let mut line = Line::new(10);
        line.write(2, Cell::plain('e'));
        line.push_extra(2, "\u{301}");
        line.write(9, Cell::plain('z'));
        line.push_extra(9, "\u{300}");
        let mut rows = vec![Slot {
            line,
            id: 1,
            strips: Vec::new(),
        }];
        reflow(&mut rows, 10, 4, None, &mut 5);
        assert_eq!(texts(&rows), ["  e\u{301}", "", " z\u{300}"]);
    }
}
