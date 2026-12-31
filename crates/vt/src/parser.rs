//! The parser: the state machine that turns characters into screen operations.
//!
//! Follows the `vt100.net` state diagram. Every state accepts `ESC`, `CAN`,
//! `SUB` and the C1 controls that start or end a control string; C0 controls
//! are executed inside escape and CSI sequences (as Konsole does) and ignored
//! inside OSC strings. Unknown sequences are consumed silently.

use turtle_tty_model::Attrs;

use crate::charset::designator;
use crate::events::{Event, MouseMode};
use crate::terminal::{State, Terminal, OSC_MAX, VERSION_TEXT};
use crate::Color;

impl Terminal {
    // ---- state machine -----------------------------------------------------

    /// Feeds one decoded scalar value to the parser.
    pub(crate) fn process_char(&mut self, c: u32) {
        if matches!(self.state, State::ImageEscape | State::ApcEscape) {
            if c == u32::from(b'\\') {
                if self.state == State::ApcEscape {
                    self.finish_apc();
                } else {
                    self.finish_image();
                }
                return;
            }
            // ESC was not ST. Cancel the image and parse this as a new escape.
            self.image = None;
            self.kitty_upload = None;
            self.clear_seq();
            self.state = State::Escape;
        } else if self.state == State::Apc {
            match c {
                0x9c => {
                    self.finish_apc();
                    return;
                }
                0x1b => {
                    self.state = State::ApcEscape;
                    return;
                }
                0x18 | 0x1a | 0x90 | 0x98 | 0x9b | 0x9d..=0x9f => self.kitty_upload = None,
                _ => {
                    self.apc_put(c);
                    return;
                }
            }
        } else if self.state == State::Image {
            match c {
                0x07 | 0x9c => {
                    self.finish_image();
                    return;
                }
                0x1b => {
                    self.state = State::ImageEscape;
                    return;
                }
                0x18 | 0x1a | 0x90 | 0x98 | 0x9b | 0x9d..=0x9f => self.image = None,
                _ => {
                    if self.image.as_mut().is_some_and(|image| !image.push(c)) {
                        self.image = None; // discard through the terminator
                    }
                    return;
                }
            }
        }
        // Transitions that apply in every state.
        match c {
            0x1B => {
                self.leave_string();
                self.clear_seq();
                self.state = State::Escape;
                return;
            }
            0x18 | 0x1A => {
                self.leave_string();
                self.kitty_upload = None;
                self.state = State::Ground;
                return;
            }
            0x9B => {
                self.leave_string();
                self.clear_seq();
                self.state = State::CsiEntry;
                return;
            }
            0x9D => {
                self.leave_string();
                self.osc_bel = false;
                self.osc_start();
                return;
            }
            0x90 => {
                self.leave_string();
                self.state = State::Dcs;
                return;
            }
            0x9F => {
                self.leave_string();
                self.apc_start();
                return;
            }
            0x98 | 0x9E => {
                self.leave_string();
                self.state = State::SosPmApc;
                return;
            }
            0x9C => {
                self.leave_string();
                self.state = State::Ground;
                return;
            }
            _ => {}
        }
        let control = c < 0x20;
        match self.state {
            State::Ground => match c {
                0x7F => {}
                0x84 => self.index(),
                0x85 => {
                    self.screen_mut_col0();
                    self.index();
                }
                0x88 => {
                    let col = self.cursor_col();
                    self.set_tab_stop(col, true);
                }
                0x8D => self.reverse_index(),
                _ if control => self.control(c as u8),
                // Everything printable, ASCII or not.
                _ => {
                    let ch = self.charsets.map(char::from_u32(c).unwrap_or('\u{FFFD}'));
                    self.print(ch);
                }
            },
            State::Escape => match c {
                0x20..=0x2F => {
                    self.collect(c as u8);
                    self.state = State::EscapeIntermediate;
                }
                0x5B => {
                    self.clear_seq();
                    self.state = State::CsiEntry;
                }
                0x5D => {
                    self.osc_bel = false;
                    self.osc_start();
                }
                0x50 => self.state = State::Dcs,
                0x5F => self.apc_start(),
                0x58 | 0x5E => self.state = State::SosPmApc,
                0x30..=0x4F | 0x51..=0x57 | 0x59..=0x5A | 0x5C | 0x60..=0x7E => {
                    self.esc_dispatch(c as u8);
                    self.state = State::Ground;
                }
                0x7F => {}
                _ if control => self.control(c as u8),
                _ => {}
            },
            State::EscapeIntermediate => match c {
                0x20..=0x2F => self.collect(c as u8),
                0x30..=0x7E => {
                    self.esc_dispatch(c as u8);
                    self.state = State::Ground;
                }
                0x7F => {}
                _ if control => self.control(c as u8),
                _ => {}
            },
            State::CsiEntry => match c {
                0x40..=0x7E => {
                    self.csi_dispatch(c as u8);
                    self.state = State::Ground;
                }
                0x30..=0x3B => {
                    self.param(c as u8);
                    self.state = State::CsiParam;
                }
                0x3C..=0x3F => {
                    self.private = c as u8;
                    self.state = State::CsiParam;
                }
                0x20..=0x2F => {
                    self.collect(c as u8);
                    self.state = State::CsiIntermediate;
                }
                0x7F => {}
                _ if control => self.control(c as u8),
                _ => {}
            },
            State::CsiParam => match c {
                0x40..=0x7E => {
                    self.csi_dispatch(c as u8);
                    self.state = State::Ground;
                }
                0x30..=0x3B => self.param(c as u8),
                // A private marker after the parameters: not a known sequence.
                0x3C..=0x3F => self.state = State::CsiIgnore,
                0x20..=0x2F => {
                    self.collect(c as u8);
                    self.state = State::CsiIntermediate;
                }
                0x7F => {}
                _ if control => self.control(c as u8),
                _ => {}
            },
            State::CsiIntermediate => match c {
                0x40..=0x7E => {
                    self.csi_dispatch(c as u8);
                    self.state = State::Ground;
                }
                0x20..=0x2F => self.collect(c as u8),
                // A parameter after an intermediate: not a known sequence.
                0x30..=0x3F => self.state = State::CsiIgnore,
                0x7F => {}
                _ if control => self.control(c as u8),
                _ => {}
            },
            State::CsiIgnore => match c {
                0x40..=0x7E => self.state = State::Ground,
                _ if control => self.control(c as u8),
                _ => {}
            },
            State::Image | State::ImageEscape | State::Apc | State::ApcEscape => unreachable!(),
            State::OscString => match c {
                // BEL ends an OSC string too (xterm).
                0x07 => {
                    self.osc_bel = true;
                    self.osc_end();
                    self.state = State::Ground;
                }
                // Other C0 controls are dropped, not executed.
                _ if !control => self.osc_put(c),
                _ => {}
            },
            // Drop unhandled control strings up to ST, CAN, SUB or ESC.
            State::Dcs | State::SosPmApc => {}
        }
    }

    pub(crate) fn clear_seq(&mut self) {
        self.params.clear();
        self.private = 0;
        self.n_inter = 0;
    }

    pub(crate) fn collect(&mut self, b: u8) {
        if (self.n_inter as usize) < self.inter.len() {
            self.inter[self.n_inter as usize] = b;
            self.n_inter += 1;
        }
    }

    pub(crate) fn param(&mut self, b: u8) {
        match b {
            b'0'..=b'9' => self.params.digit((b - b'0') as u32),
            b';' => self.params.next(),
            _ => self.params.colon(),
        }
    }

    pub(crate) fn osc_start(&mut self) {
        self.osc.clear();
        self.osc_truncated = false;
        self.state = State::OscString;
    }

    pub(crate) fn osc_put(&mut self, c: u32) {
        if c == u32::from(b':') && self.osc.starts_with(b"1337;File=") {
            self.start_image();
            return;
        }
        if self.osc.len() + 4 > OSC_MAX {
            self.osc_truncated = true;
            return;
        }
        let mut buf = [0u8; 4];
        let text = char::from_u32(c)
            .unwrap_or('\u{FFFD}')
            .encode_utf8(&mut buf);
        self.osc.extend_from_slice(text.as_bytes());
    }

    /// Ends a control string that `ESC`, `CAN`, `SUB` or ST interrupt. An OSC
    /// is acted on as if it had been terminated properly.
    pub(crate) fn leave_string(&mut self) {
        if self.state == State::OscString {
            self.osc_end();
        }
    }

    pub(crate) fn cursor_col(&self) -> u16 {
        self.screen.cursor.col
    }

    pub(crate) fn screen_mut_col0(&mut self) {
        self.screen.cursor.col = 0;
        self.pending_wrap = false;
    }

    // ---- ESC ---------------------------------------------------------------

    pub(crate) fn esc_dispatch(&mut self, f: u8) {
        let i0 = self.inter[0];
        match (self.n_inter, i0, f) {
            (0, _, b'D') => self.index(),
            (0, _, b'E') => {
                self.screen_mut_col0();
                self.index();
            }
            (0, _, b'H') => {
                let col = self.cursor_col();
                self.set_tab_stop(col, true);
            }
            (0, _, b'M') => self.reverse_index(),
            // DECID: the same answer as DA1.
            (0, _, b'Z') => self.reply.extend_from_slice(b"\x1b[?62;22c"),
            (0, _, b'c') => self.reset_full(),
            (0, _, b'n') => self.charsets.shift(2),
            (0, _, b'o') => self.charsets.shift(3),
            (0, _, b'7') => self.save_cursor(),
            (0, _, b'8') => self.restore_cursor(),
            (0, _, b'=') => self.modes.application_keypad = true,
            (0, _, b'>') => self.modes.application_keypad = false,
            (0, _, b'N') => self.charsets.single_shift(2),
            (0, _, b'O') => self.charsets.single_shift(3),
            (1, b'(', c)
            | (1, b')', c)
            | (1, b'*', c)
            | (1, b'+', c)
            | (1, b'-', c)
            | (1, b'.', c)
            | (1, b'/', c) => {
                let slot = match i0 {
                    b'(' => 0,
                    b')' | b'-' => 1,
                    b'*' | b'.' => 2,
                    _ => 3,
                };
                // Unknown designators leave the slot alone.
                if let Some(set) = designator(c) {
                    self.charsets.designate(slot, set);
                }
            }
            (1, b'#', b'3' | b'4' | b'5' | b'6') => self.dec_line_size(f),
            (1, b'#', b'8') => self.decaln(),
            (1, b'%', b'G') => self.set_encoding(crate::Encoding::Utf8),
            (1, b'%', b'@') => self.set_encoding(crate::Encoding::Latin1),
            // ST and anything else: nothing to do.
            _ => {}
        }
    }

    // ---- CSI ---------------------------------------------------------------

    pub(crate) fn csi_dispatch(&mut self, f: u8) {
        let i0 = if self.n_inter == 0 { 0 } else { self.inter[0] };
        let i1 = if self.n_inter > 1 { self.inter[1] } else { 0 };
        match self.private {
            0 => {}
            // DECSED and DECSEL: the same as ED and EL for a terminal without
            // protected areas.
            b'?' if f == b'J' || f == b'K' => {}
            b'?' => {
                match (i0, i1, f) {
                    (0, 0, b'h') => self.set_modes(true, true),
                    (0, 0, b'l') => self.set_modes(false, true),
                    (0, 0, b'n') => self.dec_dsr(),
                    // DECRQM: `CSI ? Ps $ p`.
                    (b'$', 0, b'p') => self.decrqm(true),
                    _ => {}
                }
                return;
            }
            b'>' => {
                match (i0, i1, f) {
                    (0, 0, b'c') => self.reply.extend_from_slice(b"\x1b[>0;100;0c"),
                    (0, 0, b'q') => {
                        self.reply.extend_from_slice(b"\x1bP>|");
                        self.reply.extend_from_slice(VERSION_TEXT.as_bytes());
                        self.reply.extend_from_slice(b"\x1b\\");
                    }
                    _ => {}
                }
                return;
            }
            b'=' => {
                if i0 == 0 && f == b'c' {
                    self.reply.extend_from_slice(b"\x1bP!|00000000\x1b\\");
                }
                return;
            }
            _ => return,
        }
        let n = self.params.one(0);
        match (i0, i1, f) {
            (0, 0, b'@') => self.insert_chars(n),
            (0, 0, b'A') => self.cursor_up(n),
            (0, 0, b'B') | (0, 0, b'e') => self.cursor_down(n),
            (0, 0, b'C') | (0, 0, b'a') => self.cursor_right(n),
            (0, 0, b'D') => self.cursor_left(n),
            (0, 0, b'E') => {
                self.cursor_down(n);
                self.screen_mut_col0();
            }
            (0, 0, b'F') => {
                self.cursor_up(n);
                self.screen_mut_col0();
            }
            (0, 0, b'G') | (0, 0, b'`') => {
                let col = self.params.one(0) - 1;
                self.move_to(self.screen.cursor.row, col.min(u32::from(u16::MAX)) as u16);
            }
            (0, 0, b'H') | (0, 0, b'f') => self.cup(self.params.one(0), self.params.one(1)),
            (0, 0, b'I') => self.tab_forward(n),
            (0, 0, b'J') => self.erase_display(self.params.get(0)),
            (0, 0, b'K') => self.erase_line(self.params.get(0)),
            (0, 0, b'L') => self.insert_lines(n),
            (0, 0, b'M') => self.delete_lines(n),
            (0, 0, b'P') => self.delete_chars(n),
            (0, 0, b'S') => {
                let (top, bottom) = (self.top, self.bottom);
                self.scroll_up(top, bottom, n as u16);
            }
            // `CSI T` with more parameters is xterm's mouse-tracking init.
            (0, 0, b'T') if self.params.count() <= 1 => {
                let (top, bottom) = (self.top, self.bottom);
                self.scroll_down(top, bottom, n as u16);
            }
            (0, 0, b'X') => self.erase_chars(n),
            (0, 0, b'Z') => self.tab_back(n),
            (0, 0, b'b') => self.repeat(n),
            (0, 0, b'c') => self.reply.extend_from_slice(b"\x1b[?62;22c"),
            (0, 0, b'd') => self.vpa(n),
            (0, 0, b'g') => self.clear_tabs(self.params.get(0)),
            (0, 0, b'h') => self.set_modes(true, false),
            (0, 0, b'l') => self.set_modes(false, false),
            (0, 0, b'm') => self.sgr(),
            (0, 0, b'n') => self.dsr(),
            (0, 0, b'r') => self.set_margins(self.params.get(0), self.params.get(1)),
            (0, 0, b's') => self.save_cursor(),
            (0, 0, b't') => self.window_ops(),
            (0, 0, b'u') => self.restore_cursor(),
            (b' ', 0, b'q') => self.set_cursor_style(),
            (b'!', 0, b'p') => self.soft_reset(),
            (b'$', 0, b'p') => self.decrqm(false),
            // Unknown: consumed silently.
            _ => {}
        }
    }

    /// VPA: to row `n` (1-based), origin-aware.
    pub(crate) fn vpa(&mut self, n: u32) {
        let rows = u32::from(self.screen.rows);
        let (top, bottom) = (u32::from(self.top), u32::from(self.bottom));
        let r = n - 1;
        let r = if self.modes.origin_mode {
            (r + top).clamp(top, bottom)
        } else {
            r.min(rows - 1)
        };
        self.move_to(r as u16, self.screen.cursor.col);
    }

    /// DECSTBM: `top` and `bottom` are 1-based; 0 means the screen edge.
    /// Homes the cursor and leaves origin mode alone.
    pub(crate) fn set_margins(&mut self, top: u32, bottom: u32) {
        let rows = u32::from(self.screen.rows);
        let top = top.max(1);
        let bottom = if bottom == 0 { rows } else { bottom.min(rows) };
        if top >= bottom {
            return;
        }
        self.top = (top - 1) as u16;
        self.bottom = (bottom - 1) as u16;
        self.cup(1, 1);
    }

    // ---- modes -------------------------------------------------------------

    pub(crate) fn set_modes(&mut self, on: bool, private: bool) {
        let count = self.params.count();
        for i in 0..count.max(1) {
            self.set_mode(private, self.params.get(i), on);
        }
    }

    pub(crate) fn set_mode(&mut self, private: bool, m: u32, on: bool) {
        if !private {
            match m {
                4 => self.modes.insert_mode = on,
                20 => self.modes.linefeed_newline = on,
                _ => {}
            }
            return;
        }
        if matches!(m, 47 | 1047 | 1049) && self.screen.is_alternate() != on {
            self.kitty_upload = None;
        }
        match m {
            1 => self.modes.application_cursor_keys = on,
            // DECCOLM: the screen is cleared and the cursor homed; the
            // terminal keeps its width.
            3 => {
                if on {
                    self.erase_display(2);
                    self.top = 0;
                    self.bottom = self.screen.rows - 1;
                    self.cup(1, 1);
                }
            }
            5 => self.modes.reverse_video = on,
            // Setting or resetting DECOM homes the cursor.
            6 => {
                self.modes.origin_mode = on;
                self.cup(1, 1);
            }
            7 => self.modes.autowrap = on,
            9 => self.set_mouse(MouseMode::X10, on),
            12 => {
                self.screen.cursor.blinking = on;
                self.modes.cursor_blink = on;
            }
            25 => {
                self.screen.cursor.visible = on;
                self.modes.cursor_visible = on;
            }
            47 | 1047 => {
                if on {
                    self.enter_alternate();
                } else if self.screen.is_alternate() {
                    self.erase_display(2);
                    self.screen.set_alternate(false);
                    self.pending_wrap = false;
                }
            }
            1048 => {
                if on {
                    self.save_cursor();
                } else {
                    self.restore_cursor();
                }
            }
            1049 => {
                if on {
                    self.save_cursor();
                    self.enter_alternate();
                    self.erase_display(2);
                } else {
                    self.screen.set_alternate(false);
                    self.pending_wrap = false;
                    self.restore_cursor();
                }
            }
            1000 | 1001 => self.set_mouse(MouseMode::Normal, on),
            1002 => self.set_mouse(MouseMode::ButtonEvent, on),
            1003 => self.set_mouse(MouseMode::AnyEvent, on),
            1004 => self.modes.focus_events = on,
            1005 | 1006 | 1015 => self.set_mouse_encoding(m, on),
            1007 => self.modes.alternate_scroll = on,
            2004 => self.modes.bracketed_paste = on,
            2026 => self.set_sync(on),
            _ => {}
        }
    }

    /// DECRQM requests a DECRPM report: CSI [ ? ] Ps ; Pm $ y.
    /// An unrecognized mode has status 0 and the same final byte.
    pub(crate) fn decrqm(&mut self, private: bool) {
        let ps = self.params.get(0);
        let (known, set) = self.mode_status(private, ps);
        self.reply.extend_from_slice(b"\x1b[");
        if private {
            self.reply.push(b'?');
        }
        self.push_decimal(ps);
        self.reply.push(b';');
        self.push_decimal(match (known, set) {
            (true, true) => 1,
            (true, false) => 2,
            (false, _) => 0,
        });
        self.reply.extend_from_slice(b"$y");
    }

    pub(crate) fn mode_status(&self, private: bool, m: u32) -> (bool, bool) {
        let modes = &self.modes;
        let alternate = self.screen.is_alternate();
        if !private {
            return match m {
                4 => (true, modes.insert_mode),
                20 => (true, modes.linefeed_newline),
                _ => (false, false),
            };
        }
        match m {
            1 => (true, modes.application_cursor_keys),
            // DECCOLM and DECSCLM are known but never on.
            3 | 4 => (true, false),
            5 => (true, modes.reverse_video),
            6 => (true, modes.origin_mode),
            7 => (true, modes.autowrap),
            9 => (true, modes.mouse == MouseMode::X10),
            12 => (true, modes.cursor_blink),
            25 => (true, modes.cursor_visible),
            47 | 1047 | 1049 => (true, alternate),
            // 1048 only saves the cursor; the mode itself is never set.
            1048 => (true, false),
            1000 => (true, modes.mouse == MouseMode::Normal),
            1001 => (true, false),
            1002 => (true, modes.mouse == MouseMode::ButtonEvent),
            1003 => (true, modes.mouse == MouseMode::AnyEvent),
            1004 => (true, modes.focus_events),
            1005 => (true, modes.utf8_mouse),
            1006 => (true, modes.sgr_mouse),
            1007 => (true, modes.alternate_scroll),
            1015 => (true, modes.urxvt_mouse),
            2004 => (true, modes.bracketed_paste),
            2026 => (true, self.screen.sync_active),
            _ => (false, false),
        }
    }

    // ---- SGR ---------------------------------------------------------------

    /// SGR, in the `;` and the `:` form.
    pub(crate) fn sgr(&mut self) {
        if self.params.count() == 0 {
            self.pen = Default::default();
            return;
        }
        let mut i = 0;
        while i < self.params.count() {
            let v = self.params.get(i);
            // 38/48/58 consume further parameters: decode them before the pen
            // is borrowed.
            let mut used = 0;
            if matches!(v, 38 | 48 | 58) {
                let (color, u) = self.extended_color(i);
                used = u;
                // 58 (underline colour) is parsed to stay in step, then dropped.
                if v != 58 {
                    if let Some(color) = color {
                        if v == 38 {
                            self.pen.fg = color;
                        } else {
                            self.pen.bg = color;
                        }
                    }
                }
            } else {
                let pen = &mut self.pen;
                match v {
                    0 => *pen = Default::default(),
                    1 => pen.attrs = pen.attrs.union(Attrs::BOLD),
                    2 => pen.attrs = pen.attrs.union(Attrs::FAINT),
                    3 => pen.attrs = pen.attrs.union(Attrs::ITALIC),
                    4 => {
                        pen.attrs = pen.attrs.without(Attrs::ANY_UNDERLINE);
                        // `4` alone: single. `4:n`: none, single, double, curly, dotted, dashed.
                        let style = match self.params.sub_count(i) {
                            0 => Some(1),
                            _ => self.params.sub(i, 0),
                        };
                        if let Some(style) = crate::terminal::underline_style(style.unwrap_or(1)) {
                            pen.attrs = pen.attrs.union(style.attrs());
                        }
                    }
                    5 => pen.attrs = pen.attrs.union(Attrs::BLINK),
                    6 => pen.attrs = pen.attrs.union(Attrs::BLINK.union(Attrs::RAPID_BLINK)),
                    7 => pen.attrs = pen.attrs.union(Attrs::INVERSE),
                    8 => pen.attrs = pen.attrs.union(Attrs::INVISIBLE),
                    9 => pen.attrs = pen.attrs.union(Attrs::STRIKE),
                    21 => {
                        pen.attrs = pen
                            .attrs
                            .without(Attrs::ANY_UNDERLINE)
                            .union(Attrs::DOUBLE_UNDERLINE)
                    }
                    22 => pen.attrs = pen.attrs.without(Attrs::BOLD.union(Attrs::FAINT)),
                    23 => pen.attrs = pen.attrs.without(Attrs::ITALIC),
                    24 => pen.attrs = pen.attrs.without(Attrs::ANY_UNDERLINE),
                    25 => pen.attrs = pen.attrs.without(Attrs::ANY_BLINK),
                    27 => pen.attrs = pen.attrs.without(Attrs::INVERSE),
                    28 => pen.attrs = pen.attrs.without(Attrs::INVISIBLE),
                    29 => pen.attrs = pen.attrs.without(Attrs::STRIKE),
                    53 => pen.attrs = pen.attrs.union(Attrs::OVERLINE),
                    55 => pen.attrs = pen.attrs.without(Attrs::OVERLINE),
                    30..=37 => pen.fg = Color::indexed((v - 30) as u8),
                    39 => pen.fg = Color::DEFAULT,
                    40..=47 => pen.bg = Color::indexed((v - 40) as u8),
                    49 => pen.bg = Color::DEFAULT,
                    90..=97 => pen.fg = Color::indexed((v - 90 + 8) as u8),
                    100..=107 => pen.bg = Color::indexed((v - 100 + 8) as u8),
                    // 59 (underline colour off), fonts, framed, encircled,
                    // proportional spacing and the rest: nothing to draw.
                    _ => {}
                }
            }
            i += 1 + used;
        }
    }

    /// The colour of an SGR `38`, `48` or `58` at parameter `i`, and how many
    /// further parameters it used.
    ///
    /// Both spellings are understood: `38;5;n`, `38;2;r;g;b` and the colon
    /// forms `38:5:n`, `38:2:r:g:b`, `38:2:<colour space>:r:g:b`.
    pub(crate) fn extended_color(&self, i: usize) -> (Option<Color>, usize) {
        fn byte(v: u32) -> u8 {
            v.min(255) as u8
        }
        fn rgb(r: Option<u32>, g: Option<u32>, b: Option<u32>) -> Option<Color> {
            match (r, g, b) {
                (Some(r), Some(g), Some(b)) => Some(Color::rgb(byte(r), byte(g), byte(b))),
                _ => None,
            }
        }
        let p = &self.params;
        if p.sub_count(i) > 0 {
            match p.sub(i, 0) {
                Some(5) => (p.sub(i, 1).map(|n| Color::indexed(byte(n))), 0),
                Some(2) if p.sub_count(i) >= 5 => (rgb(p.sub(i, 2), p.sub(i, 3), p.sub(i, 4)), 0),
                Some(2) if p.sub_count(i) == 4 => (rgb(p.sub(i, 1), p.sub(i, 2), p.sub(i, 3)), 0),
                _ => (None, 0),
            }
        } else {
            match p.get(i + 1) {
                // `38;5;n`, and `38;5:n` (an index with the colon spelling).
                5 if p.sub_count(i + 1) >= 1 => {
                    (p.sub(i + 1, 0).map(|n| Color::indexed(byte(n))), 0)
                }
                5 => {
                    let index = if p.count() > i + 2 { p.get(i + 2) } else { 0 };
                    (
                        Some(Color::indexed(byte(index))),
                        if p.count() > i + 2 { 2 } else { 1 },
                    )
                }
                // `38;2;r;g;b`; missing components read as 0, as xterm does.
                2 => {
                    let n = p.count();
                    let comp = |k: usize| if k < n { p.get(k) } else { 0 };
                    let avail = n.saturating_sub(i + 2).min(3);
                    (
                        rgb(Some(comp(i + 2)), Some(comp(i + 3)), Some(comp(i + 4))),
                        avail + 1,
                    )
                }
                _ => (None, 0),
            }
        }
    }

    // ---- status reports ----------------------------------------------------

    /// DSR: 5 operating status, 6 cursor position.
    pub(crate) fn dsr(&mut self) {
        match self.params.get(0) {
            5 => self.reply.extend_from_slice(b"\x1b[0n"),
            6 => self.report_cursor(false),
            _ => {}
        }
    }

    /// DECDSR: `CSI ? 6 n` cursor position, `CSI ? 15 n` printer status.
    pub(crate) fn dec_dsr(&mut self) {
        match self.params.get(0) {
            6 => self.report_cursor(true),
            15 => self.reply.extend_from_slice(b"\x1b[?13n"),
            _ => {}
        }
    }

    // ---- window operations -------------------------------------------------

    /// `CSI Ps ; ... t`.
    pub(crate) fn window_ops(&mut self) {
        let (rows, cols) = (u32::from(self.screen.rows), u32::from(self.screen.cols));
        let (w, h) = (u32::from(self.cell_px.0), u32::from(self.cell_px.1));
        match self.params.get(0) {
            8 => {
                let r = or_current(self.params.get(1), rows);
                let c = or_current(self.params.get(2), cols);
                self.events.push(Event::RequestWindowResize {
                    cols: c as u16,
                    rows: r as u16,
                });
            }
            11 => self.reply.extend_from_slice(b"\x1b[1t"),
            14 => self.reply_pair(b"4;", h.saturating_mul(rows), w.saturating_mul(cols), b't'),
            16 => self.reply_pair(b"6;", h, w, b't'),
            18 => self.reply_pair(b"8;", rows, cols, b't'),
            19 => self.reply_pair(b"9;", rows, cols, b't'),
            20 => {
                let title = std::mem::take(&mut self.icon_title);
                self.osc_text(b'L', &title);
                self.icon_title = title;
            }
            21 => {
                let title = std::mem::take(&mut self.title);
                self.osc_text(b'l', &title);
                self.title = title;
            }
            22 => {
                self.title_stack
                    .push((self.title.clone(), self.icon_title.clone()));
                let extra = self.title_stack.len().saturating_sub(TITLE_STACK_MAX);
                self.title_stack.drain(..extra);
            }
            23 => {
                if let Some((title, icon)) = self.title_stack.pop() {
                    self.set_titles(title, icon);
                }
            }
            _ => {}
        }
    }

    /// `ESC [ <prefix> a ; b <final>`: the shape of the window-size reports.
    pub(crate) fn reply_pair(&mut self, prefix: &[u8], a: u32, b: u32, final_byte: u8) {
        self.reply.extend_from_slice(b"\x1b[");
        self.reply.extend_from_slice(prefix);
        self.push_decimal(a);
        self.reply.push(b';');
        self.push_decimal(b);
        self.reply.push(final_byte);
    }

    pub(crate) fn osc_text(&mut self, code: u8, text: &str) {
        self.reply.extend_from_slice(&[0x1B, b']', code, b';']);
        self.reply.extend_from_slice(text.as_bytes());
        self.osc_terminator();
    }

    /// Stores both titles and reports them as events.
    pub(crate) fn set_titles(&mut self, title: String, icon: String) {
        self.events.push(Event::Title(title.clone()));
        self.events.push(Event::IconTitle(icon.clone()));
        self.title = title;
        self.icon_title = icon;
    }

    pub(crate) fn set_title(&mut self, title: String) {
        self.events.push(Event::Title(title.clone()));
        self.title = title;
    }

    pub(crate) fn set_icon_title(&mut self, icon: String) {
        self.events.push(Event::IconTitle(icon.clone()));
        self.icon_title = icon;
    }

    /// Pushes an event. Used by the OSC handlers.
    pub(crate) fn push_event(&mut self, event: Event) {
        self.events.push(event);
    }
}

/// Saved title stacks are bounded.
const TITLE_STACK_MAX: usize = 16;

fn or_current(value: u32, current: u32) -> u32 {
    if value == 0 {
        current
    } else {
        value.min(65535)
    }
}
