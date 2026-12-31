//! Win32 input method support for the terminal's custom-drawn grid.

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    reason = "IME positioning maps Win32 virtual keys and cell coordinates to pixels."
)]

use turtle_tty_vt::Screen;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{DEFAULT_CHARSET, LOGFONTW};
use windows::Win32::UI::Input::Ime::{
    ImmGetContext, ImmNotifyIME, ImmReleaseContext, ImmSetCandidateWindow, ImmSetCompositionFontW,
    ImmSetCompositionWindow, CANDIDATEFORM, CFS_EXCLUDE, CFS_POINT, COMPOSITIONFORM, CPS_CANCEL,
    HIMC, NI_COMPOSITIONSTR,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_PACKET, VK_PROCESSKEY};
use windows::Win32::UI::WindowsAndMessaging::{WM_KEYDOWN, WM_SYSKEYDOWN};

/// Only these keystrokes belong to TranslateMessage. The terminal handles
/// ordinary keys itself, including shortcuts, Ctrl codes and Alt prefixes.
pub(crate) fn needs_translation(message: u32, key: usize) -> bool {
    matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN)
        && matches!(VIRTUAL_KEY(key as u16), VK_PROCESSKEY | VK_PACKET)
}

/// Match the renderer's cursor, including the trailing cell of a wide glyph.
/// If the live cursor has scrolled out of view, stay on the last visible row.
pub(crate) fn cursor_rect(screen: &Screen, origin: POINT, (cw, ch): (i32, i32)) -> RECT {
    let cursor = screen.cursor();
    let line = screen.live_line(cursor.row);
    let mut col = cursor.col;
    if col > 0 && line.get(col).is_spacer() && line.get(col - 1).is_wide() {
        col -= 1;
    }
    let row = (usize::from(cursor.row) + screen.scroll_offset())
        .min(usize::from(screen.rows().saturating_sub(1)));
    let left = origin.x + i32::from(col) * cw;
    let top = origin.y + row as i32 * ch;
    RECT {
        left,
        top,
        right: left + if line.get(col).is_wide() { 2 * cw } else { cw },
        bottom: top + ch,
    }
}

fn with_context(hwnd: HWND, f: impl FnOnce(HIMC)) {
    // SAFETY: called on the window thread. Only borrow the system's context
    // for the duration of the synchronous IMM calls.
    unsafe {
        let context = ImmGetContext(hwnd);
        if !context.is_invalid() {
            f(context);
            let _ = ImmReleaseContext(hwnd, context);
        }
    }
}

pub(crate) fn position(hwnd: HWND, rect: RECT, resize_font: bool) {
    let origin = POINT {
        x: rect.left,
        y: rect.top,
    };
    let composition = COMPOSITIONFORM {
        dwStyle: CFS_POINT,
        ptCurrentPos: origin,
        ..Default::default()
    };
    let candidate = CANDIDATEFORM {
        dwStyle: CFS_EXCLUDE,
        ptCurrentPos: origin,
        rcArea: rect,
        ..Default::default()
    };
    // SAFETY: the context and the client-coordinate forms live through all calls.
    with_context(hwnd, |context| unsafe {
        if resize_font {
            let font = LOGFONTW {
                lfHeight: rect.bottom - rect.top,
                lfCharSet: DEFAULT_CHARSET,
                ..Default::default()
            };
            let _ = ImmSetCompositionFontW(context, &font);
        }
        let _ = ImmSetCompositionWindow(context, &composition);
        let _ = ImmSetCandidateWindow(context, &candidate);
    });
}

pub(crate) fn cancel(hwnd: HWND) {
    // SAFETY: notify the outgoing tab's IME while the context is borrowed.
    with_context(hwnd, |context| unsafe {
        let _ = ImmNotifyIME(context, NI_COMPOSITIONSTR, CPS_CANCEL, 0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{WM_CHAR, WM_KEYUP};

    #[test]
    fn only_ime_and_packet_presses_need_windows_translation() {
        assert!(needs_translation(WM_KEYDOWN, 0xe5)); // IME
        assert!(needs_translation(WM_SYSKEYDOWN, 0xe5));
        assert!(needs_translation(WM_KEYDOWN, 0xe7)); // Unicode packet
        assert!(!needs_translation(WM_KEYUP, 0xe5));
        assert!(!needs_translation(WM_CHAR, 0xe5));
        for key in [b'N', b'1', b' ', b'\r', 0x1b] {
            assert!(!needs_translation(WM_KEYDOWN, key.into()));
            assert!(!needs_translation(WM_SYSKEYDOWN, key.into()));
        }
    }

    #[test]
    fn candidate_excludes_the_rendered_cursor_cell() {
        let mut terminal = turtle_tty_vt::Terminal::new(10, 3, 10);
        terminal.feed("a\r\n中文".as_bytes(), &mut Vec::new());
        let origin = POINT { x: 6, y: 41 };
        assert_eq!(
            cursor_rect(terminal.screen(), origin, (9, 20)),
            RECT {
                left: 42,
                top: 61,
                right: 51,
                bottom: 81
            }
        );
        // Move back onto the second half of 文, then zoom.
        terminal.feed(b"\x1b[D", &mut Vec::new());
        assert_eq!(
            cursor_rect(terminal.screen(), origin, (12, 27)),
            RECT {
                left: 30,
                top: 68,
                right: 54,
                bottom: 95
            }
        );
    }

    #[test]
    fn composition_stays_in_the_viewport_when_reading_history() {
        let mut terminal = turtle_tty_vt::Terminal::new(10, 3, 10);
        terminal.feed(b"1\r\n2\r\n3\r\n4\r\n5\x1b[2;1H", &mut Vec::new());
        let origin = POINT { x: 6, y: 41 };
        let top = |t: &turtle_tty_vt::Terminal| cursor_rect(t.screen(), origin, (9, 20)).top;
        assert_eq!(top(&terminal), 61);
        terminal.screen_mut().scroll_lines(-1);
        assert_eq!(top(&terminal), 81);
        terminal.screen_mut().scroll_lines(-1);
        assert_eq!(top(&terminal), 81);
    }
}
