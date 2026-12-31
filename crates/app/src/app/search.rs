use super::{
    win, Action, App, CreateWindowExW, DestroyWindow, SetFocus, SetWindowTextW, Shortcut, HWND,
    LPARAM, PCWSTR, WPARAM,
};
use turtle_tty_vt::SearchHit;
use windows::core::w;

const EDIT: usize = 401;
const CASE: usize = 402;
const REGEX: usize = 403;
const PREV: usize = 404;
const NEXT: usize = 405;
const CLOSE: usize = 406;
const COUNT: usize = 407;

#[derive(Default)]
pub(super) struct Bar {
    children: Vec<HWND>,
    hits: Vec<SearchHit>,
    current: usize,
    pub(super) dirty: bool,
}

impl Bar {
    fn control(&self, id: usize) -> HWND {
        self.children[id - EDIT]
    }
    fn focus(&self) {
        // SAFETY: the edit is owned by this window on the GUI thread.
        unsafe {
            let _ = SetFocus(Some(self.control(EDIT)));
        }
    }

    fn show_count(&self, invalid: bool) {
        let count = self.hits.len();
        let text = if invalid {
            "正则无效".into()
        } else if count == 0 {
            "0 / 0".into()
        } else {
            format!("{} / {}", self.current + 1, count)
        };
        let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
        unsafe {
            let _ = SetWindowTextW(self.control(COUNT), PCWSTR(text.as_ptr()));
        }
    }
}

impl App {
    pub(super) fn open_search(&mut self) {
        if self.search.is_none() {
            let mut bar = Bar::default();
            // Standard Win32 classes. All controls are destroyed with the parent.
            for (id, class, label, style) in [
                (EDIT, w!("EDIT"), w!(""), win::WS_BORDER.0 | 0x80), // ES_AUTOHSCROLL
                (CASE, w!("BUTTON"), w!("区分大小写"), 3),           // BS_AUTOCHECKBOX
                (REGEX, w!("BUTTON"), w!("正则"), 3),
                (PREV, w!("BUTTON"), w!("上一个"), 0),
                (NEXT, w!("BUTTON"), w!("下一个"), 0),
                (CLOSE, w!("BUTTON"), w!("关闭"), 0),
                (COUNT, w!("STATIC"), w!("0 / 0"), 0x201), // centered
            ] {
                let child = unsafe {
                    CreateWindowExW(
                        win::WINDOW_EX_STYLE(0),
                        class,
                        label,
                        win::WS_CHILD | win::WS_VISIBLE | win::WINDOW_STYLE(style),
                        0,
                        0,
                        1,
                        1,
                        Some(self.hwnd),
                        Some(win::HMENU(id as _)),
                        None,
                        None,
                    )
                };
                match child {
                    Ok(hwnd) => bar.children.push(hwnd),
                    Err(e) => {
                        for child in bar.children {
                            unsafe {
                                let _ = DestroyWindow(child);
                            }
                        }
                        self.schedule(Action::Error(e.to_string()));
                        return;
                    }
                }
            }
            self.search = Some(bar);
            self.relayout();
        }
        if let Some(bar) = &self.search {
            bar.focus();
            unsafe {
                win::SendMessageW(bar.control(EDIT), 0xb1, Some(WPARAM(0)), Some(LPARAM(-1)));
            } // EM_SETSEL
        }
    }

    pub(super) fn close_search(&mut self) {
        if let Some(bar) = self.search.take() {
            unsafe {
                let _ = SetFocus(Some(self.hwnd));
                for child in bar.children {
                    let _ = DestroyWindow(child);
                }
            }
            self.renderer.highlight_search(&[], 0);
            self.relayout();
        }
    }

    pub(super) fn layout_search(&mut self) {
        let area = self.terminal_area();
        let font = self.ui_font();
        let Some(bar) = &self.search else { return };
        let gap = self.dip(3);
        let mut x = gap;
        let scale = (area.right as f32 / self.dip(540) as f32).min(1.0);
        let widths = [
            (COUNT, 94),
            (CASE, 98),
            (REGEX, 62),
            (PREV, 68),
            (NEXT, 68),
            (CLOSE, 54),
        ]
        .map(|(id, w)| (id, (self.dip(w) as f32 * scale) as i32));
        let edit = area.right - widths.iter().map(|p| p.1).sum::<i32>() - 8 * gap;
        for (id, width) in std::iter::once((EDIT, edit)).chain(widths) {
            let child = bar.control(id);
            unsafe {
                if let Some(f) = &font {
                    win::SendMessageW(
                        child,
                        win::WM_SETFONT,
                        Some(WPARAM(f.handle.0 as usize)),
                        Some(LPARAM(1)),
                    );
                }
                let _ = win::MoveWindow(
                    child,
                    x,
                    area.bottom + gap,
                    width.max(1),
                    self.dip(32),
                    true,
                );
            }
            x += width + gap;
        }
    }

    pub(super) fn search_command(&mut self, wp: usize) {
        match wp & 0xffff {
            EDIT if wp >> 16 == 0x300 => {
                self.update_search(true);
                self.request_paint();
            } // EN_CHANGE
            CASE | REGEX if wp >> 16 == 0 => {
                self.update_search(true);
                self.request_paint();
            }
            PREV | NEXT if wp >> 16 == 0 => self.step_search(wp & 0xffff == PREV),
            CLOSE if wp >> 16 == 0 => self.close_search(),
            _ => return,
        }
        if let Some(bar) = &self.search {
            bar.focus();
        }
    }

    pub(super) fn search_key(&mut self, vk: u32) -> bool {
        let mods = self.mods_now();
        match vk {
            27 => self.close_search(),
            13 => self.step_search(mods.shift),
            _ => match self.config.keys.lookup(vk, mods.shift, mods.ctrl, mods.alt) {
                Some(action @ (Shortcut::Search | Shortcut::FindNext | Shortcut::FindPrevious)) => {
                    self.run_shortcut(action)
                }
                _ => return false,
            },
        }
        true
    }

    pub(super) fn update_search(&mut self, reset: bool) {
        let (Some(bar), Some(pane)) = (&mut self.search, &mut self.pane) else {
            return;
        };
        bar.dirty = false;
        let edit = bar.control(EDIT);
        let mut buf = vec![0; unsafe { win::GetWindowTextLengthW(edit) } as usize + 1];
        let n = unsafe { win::GetWindowTextW(edit, &mut buf) };
        let query = String::from_utf16_lossy(&buf[..n as usize]);
        let checked = |id| unsafe { win::SendMessageW(bar.control(id), 0xf0, None, None).0 == 1 }; // BM_GETCHECK
        let screen = pane.terminal.screen_mut();
        let result = screen.search(&query, checked(CASE), checked(REGEX));
        let invalid = result.is_err();
        let hits = result.unwrap_or_default();
        bar.current = if reset {
            0
        } else {
            bar.hits
                .get(bar.current)
                .and_then(|current| hits.iter().position(|h| h == current))
                .unwrap_or(0)
        };
        bar.hits = hits;
        if reset {
            if let Some(hit) = bar.hits.first() {
                screen.reveal(hit);
            }
        }
        bar.show_count(invalid);
        self.renderer.highlight_search(&bar.hits, bar.current);
    }

    pub(super) fn step_search(&mut self, previous: bool) {
        let (Some(bar), Some(pane)) = (&mut self.search, &mut self.pane) else {
            return;
        };
        let n = bar.hits.len();
        if n == 0 {
            return;
        }
        bar.current = (bar.current + if previous { n - 1 } else { 1 }) % n;
        pane.terminal.screen_mut().reveal(&bar.hits[bar.current]);
        self.renderer.highlight_search(&bar.hits, bar.current);
        bar.show_count(false);
        self.request_paint();
    }
}
