//! Open a user-selected preview with the Windows PNG association.
use super::{Action, App, SessionEvent};
use std::collections::VecDeque;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;
use tempfile::TempPath;
use turtle_tty_image::ImageData;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

#[derive(Default)]
pub(super) struct Viewer {
    pub(super) busy: bool,
    files: VecDeque<TempPath>,
}

impl Viewer {
    // Photos may open the file asynchronously in an existing process. Keep a
    // bounded set of recent exports alive until the terminal window closes.
    pub(super) fn retain(&mut self, path: TempPath) {
        self.files.push_front(path);
        self.files.truncate(8);
    }
}

impl App {
    pub(super) fn image_at(&self, x: i32, y: i32) -> Option<Arc<ImageData>> {
        let screen = self.pane.as_ref()?.terminal.screen();
        let (w, h) = self.renderer.cell_size();
        let options = self.renderer.options();
        let col = (x - options.pad_x).div_euclid(w.max(1));
        let row = (y - options.pad_y).div_euclid(h.max(1));
        if !(0..i32::from(screen.cols())).contains(&col)
            || !(0..i32::from(screen.rows())).contains(&row)
        {
            return None;
        }
        screen.image_at(col as u16, row as u16)
    }

    pub(super) fn recent_image(&self) -> Option<Arc<ImageData>> {
        self.pane.as_ref()?.terminal.screen().recent_image()
    }

    pub(super) fn open_image(&mut self, image: Arc<ImageData>) {
        if self.viewer.busy || !self.config.general.images {
            return;
        }
        let inbox = Arc::clone(&self.inbox);
        match std::thread::Builder::new()
            .name("turtle-tty-export".into())
            .spawn(move || inbox.push(SessionEvent::ImageFile(export(&image))))
        {
            Ok(_) => self.viewer.busy = true,
            Err(err) => self.schedule(Action::Error(format!("无法导出图片。\n{err}"))),
        }
    }
}

fn export(image: &ImageData) -> Result<TempPath, String> {
    let mut file = tempfile::Builder::new()
        .prefix("turtle-tty-")
        .suffix(".png")
        .tempfile()
        .map_err(|e| e.to_string())?;
    image.write_png(&mut file)?;
    Ok(file.into_temp_path())
}

pub(super) fn launch(hwnd: HWND, path: &Path) -> windows::core::Result<()> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        hwnd,
        fMask: SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("open"),
        lpFile: PCWSTR(wide.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: the UI thread has initialized COM. The path is a NUL-terminated
    // local temporary filename, and no remote strings are passed to the shell.
    unsafe { ShellExecuteExW(&mut info) }
}
