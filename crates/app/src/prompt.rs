//! SSH questions are asked on the UI thread. Only the connector waits
//! for a reply. The native dialog manager owns focus and keyboard traversal.
use crate::inbox::{PromptJob, PromptQueue};
use std::sync::Arc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging as win;

pub struct GuiPrompter {
    pub queue: Arc<PromptQueue>,
    pub tab: u32,
}

impl putty_ssh::Prompter for GuiPrompter {
    fn prompt(&self, request: putty_ssh::PromptRequest) -> Option<String> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.queue.push(PromptJob {
            tab: self.tab,
            request,
            reply: tx,
        });
        rx.recv().ok().flatten()
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.replace('\0', "�").encode_utf16().chain(Some(0)).collect()
}

pub fn confirm_dialog(owner: HWND, title: &str, message: &str) -> bool {
    // SAFETY: the temporary strings live until the message box returns.
    unsafe {
        win::MessageBoxW(
            Some(owner),
            PCWSTR(wide(message).as_ptr()),
            PCWSTR(wide(title).as_ptr()),
            win::MB_YESNO | win::MB_ICONWARNING | win::MB_DEFBUTTON2,
        ) == win::IDYES
    }
}

pub fn show_error(owner: Option<HWND>, message: &str) {
    // SAFETY: both UTF-16 strings are NUL terminated.
    unsafe {
        win::MessageBoxW(
            owner,
            PCWSTR(wide(message).as_ptr()),
            windows::core::w!("putty-rs"),
            win::MB_OK | win::MB_ICONERROR,
        );
    }
}

// Standard Win32 DLGTEMPLATE, measured in dialog units. Items must
// start on DWORD boundaries. Use Vec<u32> as the final backing store.
struct Template(Vec<u16>);
impl Template {
    fn dword(&mut self, v: u32) {
        self.0.extend([v as u16, (v >> 16) as u16]);
    }
    fn control(&mut self, id: u16, class: u16, text: &str, style: u32, rect: [u16; 4]) {
        if self.0.len() % 2 != 0 {
            self.0.push(0);
        }
        self.dword(win::WS_VISIBLE.0 | win::WS_CHILD.0 | style);
        self.dword(0);
        self.0.extend(rect);
        self.0.extend([id, 0xffff, class]);
        self.0.extend(wide(text));
        self.0.push(0);
        self.0[4] += 1;
    }

    fn build(req: &putty_ssh::PromptRequest) -> Vec<u32> {
        let mut buf = Self(Vec::new());
        let width = 320;
        let lines: usize = req
            .message
            .lines()
            .map(|s| s.chars().count().max(1).div_ceil(60))
            .sum();
        let body = (lines.clamp(1, 15) as u16 + 1) * 11;
        let choices = req.choices.as_deref().unwrap_or_default();
        let buttons = choices.len().min(12) as u16;
        let height = body + 22 + if buttons == 0 { 45 } else { buttons * 21 };
        buf.dword(
            win::WS_POPUP.0
                | win::WS_CAPTION.0
                | win::WS_SYSMENU.0
                | win::DS_SETFONT as u32
                | win::DS_MODALFRAME as u32
                | win::DS_CENTER as u32,
        );
        buf.dword(0);
        buf.0.extend([0, 0, 0, width, height, 0, 0]);
        buf.0.extend(wide(&req.title));
        buf.0.push(10);
        buf.0.extend(wide("Microsoft YaHei UI"));
        let message = req.message.replace("\r\n", "\n").replace('\n', "\r\n");
        // SS_NOPREFIX preserves ampersands in hostnames and paths.
        buf.control(10, 0x82, &message, 0x80, [10, 9, width - 20, body]);
        let y = body + 12;
        let tab = win::WS_TABSTOP.0;
        if buttons == 0 {
            let masked = if req.secret {
                win::ES_PASSWORD as u32
            } else {
                0
            };
            buf.control(
                100,
                0x81,
                req.default.as_deref().unwrap_or_default(),
                tab | masked | win::ES_AUTOHSCROLL as u32 | win::WS_BORDER.0,
                [10, y, width - 20, 16],
            );
            buf.control(
                1,
                0x80,
                "确定",
                tab | win::BS_DEFPUSHBUTTON as u32,
                [width - 132, y + 23, 58, 17],
            );
            buf.control(2, 0x80, "取消", tab, [width - 68, y + 23, 58, 17]);
        } else {
            for (idx, (label, value)) in choices.iter().take(12).enumerate() {
                let caption = match value.as_str() {
                    "yes" => "信任并保存主机密钥",
                    "replace" => "接受并替换原有主机密钥",
                    "once" => "仅连接这一次",
                    "no" => "取消",
                    _ => label.as_str(),
                };
                buf.control(
                    200 + idx as u16,
                    0x80,
                    caption,
                    tab,
                    [10, y + idx as u16 * 21, width - 20, 17],
                );
            }
        }
        if buf.0.len() % 2 != 0 {
            buf.0.push(0);
        }
        buf.0
            .chunks_exact(2)
            .map(|p| u32::from(p[0]) | (u32::from(p[1]) << 16))
            .collect()
    }
}

struct Reply {
    input: Option<String>,
    choices: usize,
}

unsafe extern "system" fn dialog_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    // SAFETY: DialogBoxIndirectParamW owns this synchronous callback's lifetime.
    // Store the caller's pointer once, and only access it for this dialog.
    unsafe {
        if msg == win::WM_INITDIALOG {
            win::SetWindowLongPtrW(hwnd, win::GWLP_USERDATA, lp.0);
            let count = (*(lp.0 as *const Reply)).choices;
            if count > 0 {
                // Never accept an unknown or changed key by pressing Enter accidentally.
                if let Ok(cancel) = win::GetDlgItem(Some(hwnd), 199 + count as i32) {
                    let _ = SetFocus(Some(cancel));
                    return 0;
                }
            }
            return 1;
        }
        if msg == win::WM_CLOSE {
            let _ = win::EndDialog(hwnd, 0);
            return 1;
        }
        if msg != win::WM_COMMAND {
            return 0;
        }
        let ptr = win::GetWindowLongPtrW(hwnd, win::GWLP_USERDATA) as *mut Reply;
        if ptr.is_null() {
            return 0;
        }
        let id = (wp.0 & 0xffff) as isize;
        match id {
            1 if (*ptr).choices == 0 => {
                let Ok(edit) = win::GetDlgItem(Some(hwnd), 100) else {
                    return 0;
                };
                let mut units = vec![0u16; win::GetWindowTextLengthW(edit).max(0) as usize + 1];
                let len = win::GetWindowTextW(edit, &mut units).max(0) as usize;
                (*ptr).input = Some(String::from_utf16_lossy(&units[..len]));
                units.fill(0);
            }
            2 | 200..=211 => (),
            _ => return 0,
        }
        let _ = win::EndDialog(hwnd, id);
        1
    }
}

pub fn run_prompt_dialog(owner: HWND, request: &putty_ssh::PromptRequest) -> Option<String> {
    let buf = Template::build(request);
    let mut reply = Reply {
        input: None,
        choices: request.choices.as_ref().map_or(0, |c| c.len().min(12)),
    };
    // SAFETY: the aligned dialog template and reply outlive the entire modal loop.
    let result = unsafe {
        win::DialogBoxIndirectParamW(
            None,
            buf.as_ptr().cast(),
            Some(owner),
            Some(dialog_proc),
            LPARAM(std::ptr::from_mut(&mut reply) as isize),
        )
    };
    if result >= 200 {
        return request
            .choices
            .as_ref()?
            .get((result - 200) as usize)
            .map(|v| v.1.clone());
    }
    reply.input
}
