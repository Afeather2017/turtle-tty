//! Reading the screen back: the single source of truth for `turtle-tty
//! capture`, `turtle-tty run` and `turtle-tty bench`.

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::indexing_slicing,
    reason = "Capture uses bounded row and column indices and 8-bit palette indices."
)]

use turtle_tty_model::mark;
use turtle_tty_vt::{Color, Cursor, Screen, DEFAULT_PALETTE};

use crate::schema::{CaptureData, CaptureFormat, CellDto, CursorPos};

/// Options for [`capture_screen`], mirroring the fields of the `capture`
/// request. Defaults: no scrollback, no `last_command`, text format,
/// trailing blank rows removed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaptureOptions {
    /// Include up to this many history lines before the top live row
    /// (clamped by how much scrollback the session actually has).
    pub scrollback: usize,
    /// Cut the capture at the most recent shell-integration output mark
    /// (OSC 133) in the region; without such a mark the whole region is
    /// returned unchanged.
    pub last_command: bool,
    /// Text or per-cell JSON.
    pub format: CaptureFormat,
    /// Keep trailing blank rows instead of removing them.
    pub trailing_blank_rows: bool,
}

/// The colours for `format: "json"`: `Color::DEFAULT` resolves to the xterm
/// default foreground slot (7) when `is_foreground`, else the default
/// background slot (0); palette indices resolve against
/// [`DEFAULT_PALETTE`] (a capture has no access to the session's live
/// theme palette). RGB colours are exact.
pub fn color_hex(color: Color, is_foreground: bool) -> String {
    let resolved = match color.packed_rgb() {
        Some(_) => color,
        None => match color.index() {
            Some(i) => DEFAULT_PALETTE[i as usize],
            None => DEFAULT_PALETTE[if is_foreground { 7 } else { 0 }],
        },
    };
    match resolved.packed_rgb() {
        Some(rgb) => format!(
            "#{:02x}{:02x}{:02x}",
            rgb >> 16,
            (rgb >> 8) & 0xFF,
            rgb & 0xFF
        ),
        None => "#000000".to_string(),
    }
}

/// Captures the live screen (the user's scroll position does not matter)
/// plus, when asked, the requested number of history lines.
///
/// Rows are ordered oldest first; the text form is the rows joined by
/// `\n`, each row's trailing blanks trimmed ([`turtle_tty_vt::Line::text`]) and
/// trailing blank rows removed unless `opts.trailing_blank_rows`. The
/// cursor is reported in live-screen coordinates.
pub fn capture_screen(screen: &Screen, opts: &CaptureOptions) -> CaptureData {
    // The region: the last `scrollback` history lines (clamped), then the
    // live rows.
    let history = screen.history_len();
    let take_history = opts.scrollback.min(history);
    let mut rows: Vec<&turtle_tty_vt::Line> =
        Vec::with_capacity(take_history + screen.rows() as usize);
    for i in (history - take_history)..history {
        rows.push(screen.history_line(i));
    }
    for row in 0..screen.rows() {
        rows.push(screen.live_line(row));
    }

    if opts.last_command {
        if let Some(start) = rows.iter().rposition(|line| line.mark() == mark::OUTPUT) {
            rows.drain(..start);
        }
        // No output mark: keep everything (the documented fallback).
    }

    let cursor = screen.cursor();
    let (text, cells) = match opts.format {
        CaptureFormat::Text => {
            let mut lines: Vec<String> = rows.iter().map(|line| line.text()).collect();
            if !opts.trailing_blank_rows {
                while lines.last().is_some_and(String::is_empty) {
                    lines.pop();
                }
            }
            (Some(lines.join("\n")), None)
        }
        CaptureFormat::Json => {
            let mut table: Vec<Vec<CellDto>> = rows.iter().map(|line| line_cells(line)).collect();
            if !opts.trailing_blank_rows {
                while table.last().is_some_and(Vec::is_empty) {
                    table.pop();
                }
            }
            (None, Some(table))
        }
    };

    CaptureData {
        cols: screen.cols(),
        rows: screen.rows(),
        cursor: cursor_pos(cursor),
        exit: None,
        text,
        cells,
    }
}

/// The cells of one row with per-row trailing blank cells trimmed (so a
/// blank row is `[]` and agents do not pay for an empty screen).
fn line_cells(line: &turtle_tty_vt::Line) -> Vec<CellDto> {
    let cells = line.cells();
    let mut end = 0usize;
    for (i, cell) in cells.iter().enumerate() {
        if !cell.is_blank() {
            end = i + 1;
        }
    }
    cells[..end]
        .iter()
        .enumerate()
        .map(|(col, cell)| CellDto {
            ch: {
                let mut text = if cell.ch == '\0' { ' ' } else { cell.ch }.to_string();
                if let Some(tail) = line.extra(col as u16) {
                    text.push_str(tail);
                }
                text
            },
            fg: color_hex(cell.fg, true),
            bg: color_hex(cell.bg, false),
            attrs: cell.attrs.names().map(str::to_string).collect(),
        })
        .collect()
}

fn cursor_pos(cursor: Cursor) -> CursorPos {
    CursorPos {
        row: cursor.row,
        col: cursor.col,
    }
}
