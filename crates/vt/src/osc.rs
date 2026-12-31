//! OSC (Operating System Command) handling: titles, colours, clipboard,
//! notifications, shell-integration marks. Terminated by BEL or ST; the body
//! is capped at [`OSC_MAX`](crate::terminal::OSC_MAX) bytes.

use crate::base64;
use crate::events::Event;
use crate::terminal::Terminal;
use crate::Color;

impl Terminal {
    /// Acts on the collected OSC string. Called when the string ends, and by
    /// `leave_string` when ESC, CAN or SUB interrupt an unterminated one.
    pub(crate) fn osc_end(&mut self) {
        let osc = std::mem::take(&mut self.osc);
        let truncated = std::mem::take(&mut self.osc_truncated);
        if truncated || osc.is_empty() {
            return;
        }
        let text = String::from_utf8_lossy(&osc);
        let body = text.as_ref();
        let (code, rest) = match body.split_once(';') {
            Some((code, rest)) => (code, Some(rest)),
            None => (body, None),
        };
        let code = match code.parse::<u32>() {
            Ok(code) => code,
            // Unknown or malformed code: consume silently.
            Err(_) => return,
        };
        match code {
            0 => {
                let (title, icon) = rest.map(split_icon).unwrap_or_default();
                self.set_titles(title, icon);
            }
            1 => {
                let (title, icon) = rest.map(split_icon).unwrap_or_default();
                self.set_icon_title(icon);
                let _ = title;
            }
            2 => {
                let (title, icon) = rest.map(split_icon).unwrap_or_default();
                self.set_title(title);
                let _ = icon;
            }
            // 3: properties, 5: special colours — consumed silently.
            4 => self.osc_palette(rest),
            6 => {} // cursor colour: consumed
            7 => {
                if let Some(rest) = rest {
                    self.push_event(Event::CurrentDir(rest.trim().to_string()));
                }
            }
            // 8: hyperlinks: consumed silently.
            8 => {}
            9 => self.osc_conemu(rest),
            10 => self.osc_default_color(rest, true),
            11 => self.osc_default_color(rest, false),
            // 12: cursor colour — consumed.
            12 => {}
            52 => self.osc_clipboard(rest),
            104 => self.osc_reset_palette(rest),
            110 => self.push_event(Event::DefaultForeground(None)),
            111 => self.push_event(Event::DefaultBackground(None)),
            // 112: reset cursor colour — consumed.
            112 => {}
            133 => self.osc_shell_mark(rest),
            // File payloads switch states at the colon. Ignore other extensions.
            1337 => {}
            // VS Code shell integration: consumed silently.
            633 => {}
            777 => self.osc_777(rest),
            _ => {}
        }
    }

    /// OSC 4: `4;idx;spec` (set) and `4;idx;?` (query), several pairs at once.
    fn osc_palette(&mut self, rest: Option<&str>) {
        let Some(rest) = rest else { return };
        let mut parts = rest.split(';');
        while let (Some(idx), Some(spec)) = (parts.next(), parts.next()) {
            let Ok(index) = idx.trim().parse::<u8>() else {
                continue;
            };
            let spec = spec.trim();
            if spec == "?" {
                let current = self.palette_color(index);
                self.report_color(4, Some(u32::from(index)), current);
                continue;
            }
            if let Some(color) = parse_osc_color(spec) {
                self.set_palette_color(index, color);
                self.push_event(Event::PaletteColor { index, color });
            }
        }
    }

    /// OSC 9: ConEmu progress (`9;4;st;pr` — consumed) and
    /// `9;<message>` → a notification.
    fn osc_conemu(&mut self, rest: Option<&str>) {
        let Some(rest) = rest else { return };
        if rest.starts_with("4;") {
            return; // progress state: consumed
        }
        self.push_event(Event::Notify {
            title: String::new(),
            body: rest.to_string(),
        });
    }

    /// OSC 10/11: query (`?`) or set the default foreground/background.
    fn osc_default_color(&mut self, rest: Option<&str>, fg: bool) {
        let Some(rest) = rest else { return };
        let spec = rest.trim();
        if spec == "?" {
            let current = self.default_color(fg);
            if fg {
                self.report_color(10, None, current);
            } else {
                self.report_color(11, None, current);
            }
            return;
        }
        let Some(color) = parse_osc_color(spec) else {
            return;
        };
        if fg {
            self.fg = Some(color);
            self.push_event(Event::DefaultForeground(Some(color)));
        } else {
            self.bg = Some(color);
            self.push_event(Event::DefaultBackground(Some(color)));
        }
    }

    /// OSC 52: `52;<selections>;<data>`. `?` asks for the clipboard, base64
    /// data sets it. The data is capped at 1 MiB.
    fn osc_clipboard(&mut self, rest: Option<&str>) {
        let Some(rest) = rest else { return };
        let (selections, data) = rest.split_once(';').unwrap_or((rest, ""));
        let _ = selections;
        let data = data.trim();
        if data == "?" {
            self.push_event(Event::ReadClipboard);
            return;
        }
        // 1 MiB decoded; the base64 text is longer, and the OSC body cap
        // already bounds it.
        match base64::decode(data, 1024 * 1024) {
            Some(bytes) => self.push_event(Event::SetClipboard(bytes)),
            None => {}
        }
    }

    /// OSC 104: reset one palette slot (`104;idx`) or all of them.
    fn osc_reset_palette(&mut self, rest: Option<&str>) {
        match rest {
            None | Some("") => self.push_event(Event::PaletteReset),
            Some(rest) => {
                for idx in rest.split(';') {
                    if let Ok(index) = idx.trim().parse::<u8>() {
                        self.set_palette_color(
                            index,
                            crate::terminal::DEFAULT_PALETTE[index as usize],
                        );
                    }
                }
            }
        }
    }

    /// OSC 133: `133;A` prompt, `133;B` input start, `133;C` command start;
    /// `k=`/`c=` parameters are ignored. Marks the current line.
    fn osc_shell_mark(&mut self, rest: Option<&str>) {
        let Some(rest) = rest else { return };
        let first = rest.split(';').next().unwrap_or("").trim();
        let mark = match first {
            "A" => turtle_tty_model::mark::PROMPT,
            "B" => turtle_tty_model::mark::INPUT,
            "C" | "D" => turtle_tty_model::mark::OUTPUT,
            _ => return,
        };
        let row = self.screen.cursor.row;
        if let Some(line) = self.screen.live_line_mut(row) {
            line.set_mark(mark);
        }
    }

    /// OSC 777: `777;notify;Title;Body` → notification; the rest is consumed.
    fn osc_777(&mut self, rest: Option<&str>) {
        let Some(rest) = rest else { return };
        let mut parts = rest.split(';');
        let kind = parts.next().unwrap_or("").trim();
        if kind != "notify" {
            return; // container;push/pop, precmd, preexec, run: consumed
        }
        let title = parts.next().unwrap_or("").to_string();
        let body = parts.next().unwrap_or("").to_string();
        self.push_event(Event::Notify { title, body });
    }
}

fn split_icon(text: &str) -> (String, String) {
    match text.split_once(';') {
        Some((title, icon)) => (title.to_string(), icon.to_string()),
        None => (text.to_string(), text.to_string()),
    }
}

/// Parses an OSC colour spec: `rgb:R/G/B` (1–4 hex digits per channel),
/// `#rgb`, `#rrggbb`, `rgba:...`, or a decimal `r,g,b`. Uses the model's
/// parser, which understands all of these.
fn parse_osc_color(spec: &str) -> Option<Color> {
    Color::parse(spec)
}
