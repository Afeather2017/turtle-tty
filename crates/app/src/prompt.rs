use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging as win;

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
            windows::core::w!("Turtle TTY"),
            win::MB_OK | win::MB_ICONERROR,
        );
    }
}
