//! Things the terminal reports to its owner: events parsed from the stream
//! and the settable modes.

use turtle_tty_model::Color;

/// Which mouse events the application asked for with `CSI ? 9`/`1000`/`1002`/`1003 h`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MouseMode {
    /// No mouse reporting.
    #[default]
    None,
    /// Mode 9: reports button presses only.
    X10,
    /// Mode 1000: presses and releases.
    Normal,
    /// Mode 1002: presses, releases and motion while a button is held.
    ButtonEvent,
    /// Mode 1003: all motion.
    AnyEvent,
}

impl MouseMode {
    /// True for any mode in which the application wants mouse reports.
    pub fn is_on(self) -> bool {
        self != MouseMode::None
    }
}

/// What the user did with the mouse.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseKind {
    /// A button went down.
    Down,
    /// A button went up.
    Up,
    /// The mouse moved.
    Move,
    /// The wheel was rolled up, by one notch per event.
    WheelUp,
    /// The wheel was rolled down, by one notch per event.
    WheelDown,
}

/// A mouse event to report to the application.
///
/// `col` and `row` are 0-based cell coordinates; `button` is 0 left, 1 middle,
/// 2 right and 3 "no button" for a plain move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MouseEvent {
    pub kind: MouseKind,
    pub button: u8,
    pub col: u16,
    pub row: u16,
    pub mods: crate::Mods,
}

/// The settable modes, as the application left them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Modes {
    /// DECCKM (1): arrows send `ESC O A`.. instead of `CSI A`..
    pub application_cursor_keys: bool,
    /// DECKPAM (`ESC =`): the keypad sends application sequences.
    pub application_keypad: bool,
    /// Mode 2004: pasted text is bracketed with `ESC [ 200 ~` / `ESC [ 201 ~`.
    pub bracketed_paste: bool,
    /// Mode 1004: focus changes are reported with `ESC [ I` / `ESC [ O`.
    pub focus_events: bool,
    /// DECOM (6): cursor addresses are relative to the scroll region.
    pub origin_mode: bool,
    /// DECAWM (7): printing wraps at the right margin. On by default.
    pub autowrap: bool,
    /// IRM (4): printed characters push existing ones to the right.
    pub insert_mode: bool,
    /// DECSCNM (5): reverse video; the renderer swaps every cell's colours.
    pub reverse_video: bool,
    /// LNM (20): LF, VT and FF also move the cursor to column 0.
    pub linefeed_newline: bool,
    /// DECTCEM (25): the cursor is drawn. Mirrors [`crate::Cursor::visible`].
    pub cursor_visible: bool,
    /// Mode 12: the cursor blinks. Mirrors [`crate::Cursor::blinking`].
    pub cursor_blink: bool,
    /// Mode 1007: in the alternate screen the wheel sends arrow keys (the GUI
    /// applies this; the terminal only records it).
    pub alternate_scroll: bool,
    /// Mouse reporting, if any.
    pub mouse: MouseMode,
    /// Mode 1006: SGR mouse encoding (`ESC [ < b ; x ; y M`).
    pub sgr_mouse: bool,
    /// Mode 1015: urxvt mouse encoding.
    pub urxvt_mouse: bool,
    /// Mode 1005: UTF-8 mouse encoding.
    pub utf8_mouse: bool,
}

impl Default for Modes {
    fn default() -> Modes {
        Modes {
            application_cursor_keys: false,
            application_keypad: false,
            bracketed_paste: false,
            focus_events: false,
            origin_mode: false,
            autowrap: true,
            insert_mode: false,
            reverse_video: false,
            linefeed_newline: false,
            cursor_visible: true,
            cursor_blink: true,
            alternate_scroll: false,
            mouse: MouseMode::None,
            sgr_mouse: false,
            urxvt_mouse: false,
            utf8_mouse: false,
        }
    }
}

impl Modes {
    /// The values a fresh terminal starts with (`Modes::default()`).
    pub fn initial() -> Modes {
        Modes::default()
    }
}

/// Something the stream asked for that is not a change to the grid. Collected
/// by `feed()` and returned by [`crate::Terminal::drain_events`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// Decode off-thread, then call Screen::complete_image with the same id.
    Image { id: u64, bytes: Vec<u8> },
    /// OSC 0/2: the window title.
    Title(String),
    /// OSC 0/1: the icon (task bar) title.
    IconTitle(String),
    /// BEL.
    Bell,
    /// OSC 52: the application put these (already base64-decoded) bytes on the
    /// clipboard. Decode them as UTF-8.
    SetClipboard(Vec<u8>),
    /// OSC 52 query: the application wants the clipboard. Answer with
    /// [`crate::Terminal::encode_clipboard_reply`].
    ReadClipboard,
    /// OSC 9 or `OSC 777;notify;title;body`: a desktop notification.
    Notify { title: String, body: String },
    /// OSC 7: the shell's current directory, usually a `file://` URL.
    CurrentDir(String),
    /// OSC 4: palette slot `index` was changed.
    PaletteColor { index: u8, color: Color },
    /// OSC 104: reset the whole palette to the theme's.
    PaletteReset,
    /// OSC 10: the default foreground was set (`Some`) or reset (`None`).
    DefaultForeground(Option<Color>),
    /// OSC 11: the default background was set (`Some`) or reset (`None`).
    DefaultBackground(Option<Color>),
    /// `CSI 8 ; rows ; cols t`: the application wants this grid size.
    RequestWindowResize { cols: u16, rows: u16 },
}
