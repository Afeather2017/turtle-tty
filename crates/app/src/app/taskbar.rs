//! Explorer handles middle-click on a taskbar button. Give it a clean GUI
//! launch command even when this instance was opened with CLI arguments.

use windows::Win32::Foundation::{HWND, PROPERTYKEY};
use windows::Win32::Storage::EnhancedStorage::{
    PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand,
    PKEY_AppUserModel_RelaunchDisplayNameResource, PKEY_AppUserModel_RelaunchIconResource,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::UI::Shell::PropertiesSystem::{
    IPropertyStore, PSCoerceToCanonicalValue, SHGetPropertyStoreForWindow,
};

// Set the ID last. Explorer reads the other properties when the ID changes.
const KEYS: [PROPERTYKEY; 4] = [
    PKEY_AppUserModel_RelaunchCommand,
    PKEY_AppUserModel_RelaunchDisplayNameResource,
    PKEY_AppUserModel_RelaunchIconResource,
    PKEY_AppUserModel_ID,
];

pub(super) struct Relaunch(IPropertyStore);

pub(super) fn configure(hwnd: HWND) -> Option<Relaunch> {
    let path = std::env::current_exe().ok()?;
    let exe = path.to_str()?;
    let command = format!(r#""{exe}""#);
    let icon = format!("{exe},-101");
    let values: [&str; KEYS.len()] = [&command, "Turtle TTY", &icon, "TurtleTTY.Terminal"];
    // SAFETY: this GUI thread owns the HWND and has initialized COM.
    let relaunch = Relaunch(unsafe { SHGetPropertyStoreForWindow(hwnd) }.ok()?);
    for (key, text) in KEYS.iter().zip(values) {
        let mut value = PROPVARIANT::from(text);
        // SAFETY: SetValue copies the canonical string immediately. On
        // failure, dropping relaunch rolls back the partial registration.
        unsafe {
            PSCoerceToCanonicalValue(key, &mut value).ok()?;
            relaunch.0.SetValue(key, &value).ok()?;
        }
    }
    Some(relaunch)
}

impl Drop for Relaunch {
    fn drop(&mut self) {
        // SAFETY: WM_DESTROY releases the properties with VT_EMPTY while
        // the HWND is still valid. The window store needs no explicit Commit.
        for key in KEYS.iter().rev() {
            let _ = unsafe { self.0.SetValue(key, &PROPVARIANT::default()) };
        }
    }
}
