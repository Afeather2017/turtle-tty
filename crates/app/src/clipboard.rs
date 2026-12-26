//! Unicode clipboard access (Win32).

use std::io;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

const CF_UNICODETEXT: u32 = 13;

/// Puts UTF-8 text on the clipboard as `CF_UNICODETEXT` (NUL-terminated).
pub fn set_text(hwnd: HWND, text: &str) -> io::Result<()> {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    units.push(0);
    let bytes = units.len() * 2;
    // SAFETY: plain clipboard open/close with our window as owner.
    unsafe {
        OpenClipboard(Some(hwnd)).map_err(win_err("OpenClipboard"))?;
        let result = (|| -> io::Result<()> {
            let hmem: HGLOBAL =
                GlobalAlloc(GMEM_MOVEABLE, bytes.max(1)).map_err(win_err("GlobalAlloc"))?;
            let locked = GlobalLock(hmem);
            if locked.is_null() {
                let _ = GlobalFree(Some(hmem));
                return Err(win_err("GlobalLock")(windows::core::Error::empty()));
            }
            // SAFETY: locked points at `bytes` writable bytes from GlobalAlloc.
            std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), locked.cast::<u8>(), bytes);
            let _ = GlobalUnlock(hmem);
            // The clipboard owns the allocation only after a successful transfer.
            if let Err(err) = EmptyClipboard()
                .and_then(|_| SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))))
            {
                let _ = GlobalFree(Some(hmem));
                return Err(win_err("SetClipboardData")(err));
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

/// Reads the clipboard as UTF-8 text (empty result when the clipboard holds
/// something else).
pub fn get_text(hwnd: HWND) -> Option<String> {
    // SAFETY: plain clipboard open/query/close.
    unsafe {
        OpenClipboard(Some(hwnd)).ok()?;
        let result = (|| {
            let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
            let size = windows::Win32::System::Memory::GlobalSize(HGLOBAL(handle.0));
            if size == 0 {
                return None;
            }
            let locked = GlobalLock(HGLOBAL(handle.0));
            if locked.is_null() {
                return None;
            }
            let units: &[u16] = std::slice::from_raw_parts(locked.cast::<u16>(), size / 2);
            let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
            let text = String::from_utf16_lossy(&units[..len]);
            let _ = GlobalUnlock(HGLOBAL(handle.0));
            Some(text)
        })();
        let _ = CloseClipboard();
        result.filter(|t| !t.is_empty())
    }
}

fn win_err(what: &'static str) -> impl Fn(windows::core::Error) -> io::Error {
    move |e| io::Error::new(io::ErrorKind::Other, format!("{what}: {e}"))
}
