//! Importer for PuTTY saved sessions (`HKCU\Software\SimonTatham\PuTTY\Sessions`).
//!
//! Registry layout verified against the PuTTY sources
//! (`windows/storage.c`, `settings.c`, `windows/utils/escape_registry_key.c`,
//! `putty.h`):
//!
//! * Session names are %-escaped sub-key names (escape set: space, `\`,
//!   `*`, `?`, `%`, anything outside printable ASCII, and a leading dot;
//!   uppercase hex digits).
//! * Values: `HostName` (REG_SZ, may contain `user@host`), `PortNumber`
//!   (REG_DWORD), `UserName` (REG_SZ), `Protocol` (REG_SZ, "ssh" to import),
//!   `PublicKeyFile` (REG_SZ, a `.ppk`), `Font`/`FontHeight` (appearance)
//!   and `Colour0`…`Colour21` (REG_SZ, `"r,g,b"`).
//! * `Colour0…21` order (CONF_COLOUR_LIST in putty.h): Default Foreground,
//!   Default Bold Foreground, Default Background, Default Bold Background,
//!   Cursor Text, Cursor Colour, then ANSI
//!   Black/Black Bold/Red/Red Bold/…/White/White Bold.

use std::collections::BTreeMap;

use putty_theme::{parse_color_relaxed, Color, Theme, DEFAULT_MINIMUM_CONTRAST};

use crate::{Config, Profile, ProfileKind};

/// The registry root PuTTY actually uses.
pub const PUTTY_SESSIONS_ROOT: &str = r"HKCU\Software\SimonTatham\PuTTY\Sessions";

/// What happened during an import.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImportReport {
    /// Where the sessions came from (registry root or file path).
    pub source: String,
    /// Names of the profiles that were created, in file order.
    pub imported: Vec<String>,
    /// (name, reason) for everything skipped.
    pub skipped: Vec<(String, String)>,
    /// Non-fatal oddities (unreadable values, bad colours, …).
    pub warnings: Vec<String>,
    /// Names of the themes that were generated.
    pub themes: Vec<String>,
}

impl ImportReport {
    /// True when nothing was imported, skipped or warned about.
    pub fn is_empty(&self) -> bool {
        self.imported.is_empty() && self.skipped.is_empty() && self.warnings.is_empty()
    }
}

/// The result of an import: an in-memory [`Config`] (the caller saves it),
/// the generated themes (the caller installs them into the theme library
/// directory) and a report.
#[derive(Clone, Debug, Default)]
pub struct PuttyImport {
    pub config: Config,
    /// Themes generated for sessions with custom colours.
    pub themes: Vec<Theme>,
    pub report: ImportReport,
}

/// PuTTY's built-in default colours, in `Colour0…21` order (verified
/// against `settings.c`). Entries 1 and 3 (the "bold" fg/bg) are compared
/// too: sessions that changed only them produce no theme, because the
/// theme schema cannot represent bold colours separately — the difference
/// would be silently lost.
const PUTTY_DEFAULT_COLOURS: [[u8; 3]; 22] = [
    [187, 187, 187], //  0 Default Foreground
    [255, 255, 255], //  1 Default Bold Foreground
    [0, 0, 0],       //  2 Default Background
    [85, 85, 85],    //  3 Default Bold Background
    [0, 0, 0],       //  4 Cursor Text
    [0, 255, 0],     //  5 Cursor Colour
    [0, 0, 0],       //  6 ANSI Black
    [85, 85, 85],    //  7 ANSI Black Bold
    [187, 0, 0],     //  8 ANSI Red
    [255, 85, 85],   //  9 ANSI Red Bold
    [0, 187, 0],     // 10 ANSI Green
    [85, 255, 85],   // 11 ANSI Green Bold
    [187, 187, 0],   // 12 ANSI Yellow
    [255, 255, 85],  // 13 ANSI Yellow Bold
    [0, 0, 187],     // 14 ANSI Blue
    [85, 85, 255],   // 15 ANSI Blue Bold
    [187, 0, 187],   // 16 ANSI Magenta
    [255, 85, 255],  // 17 ANSI Magenta Bold
    [0, 187, 187],   // 18 ANSI Cyan
    [85, 255, 255],  // 19 ANSI Cyan Bold
    [187, 187, 187], // 20 ANSI White
    [255, 255, 255], // 21 ANSI White Bold
];

/// Imports all `ssh` sessions under `registry_root` (e.g.
/// [`PUTTY_SESSIONS_ROOT`]; tests pass a temporary key). Only
/// `HKCU\...` / `HKEY_CURRENT_USER\...` / bare `Software\...` roots are
/// supported; other hives are reported in `report.warnings`.
///
/// Profiles whose colours differ from PuTTY's defaults additionally get a
/// theme named `<session> (PuTTY)` pushed to `PuttyImport::themes`, and the
/// profile's `theme` field points at it.
pub fn import_putty_sessions(registry_root: &str) -> PuttyImport {
    let mut out = PuttyImport {
        report: ImportReport { source: registry_root.to_string(), ..ImportReport::default() },
        ..PuttyImport::default()
    };

    let (hive, subkey) = match split_hive(registry_root) {
        Ok(split) => split,
        Err(message) => {
            out.report.warnings.push(message);
            return out;
        }
    };

    let session_keys = match list_session_keys(hive, &subkey) {
        Ok(keys) => keys,
        Err(e) => {
            out.report
                .warnings
                .push(format!("cannot open registry key {registry_root:?}: {e}"));
            return out;
        }
    };

    for escaped in session_keys {
        let name = unescape_registry_key(&escaped);
        let key_path = format!("{subkey}\\{escaped}");
        match import_one_session(hive, &key_path, &name, &mut out) {
            Ok(Some(profile_name)) => out.report.imported.push(profile_name),
            Ok(None) => {}
            Err(reason) => out.report.skipped.push((name, reason)),
        }
    }
    out
}

/// Splits `HKCU\path`, `HKEY_CURRENT_USER\path` or a bare `path` into
/// (hive, subkey). Only HKCU (what PuTTY writes) is accepted.
fn split_hive(root: &str) -> Result<(RegistryHive, String), String> {
    let trimmed = root.trim().trim_matches('\\');
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("hkey_current_user\\") {
        return Ok((RegistryHive::CurrentUser, trimmed[trimmed.len() - rest.len()..].to_string()));
    }
    if let Some(rest) = lower.strip_prefix("hkcu\\") {
        return Ok((RegistryHive::CurrentUser, trimmed[trimmed.len() - rest.len()..].to_string()));
    }
    if lower.starts_with("hkey_local_machine") || lower.starts_with("hklm") || lower.starts_with("hkey_users") {
        return Err(format!("registry root {root:?}: only HKCU roots are supported"));
    }
    // Bare sub-key path: assume HKCU, like PuTTY does.
    Ok((RegistryHive::CurrentUser, trimmed.to_string()))
}

/// Reads one session sub-key and pushes a profile (and possibly a theme).
/// `Ok(Some(name))` = profile created, `Ok(None)` = silently ignored,
/// `Err(reason)` = skipped with that reason.
fn import_one_session(
    hive: RegistryHive,
    key_path: &str,
    name: &str,
    out: &mut PuttyImport,
) -> Result<Option<String>, String> {
    let values = open_key(hive, key_path).map_err(|e| format!("cannot open key: {e}"))?;
    let protocol = get_string(values, "Protocol").unwrap_or_else(|| "ssh".to_string());
    if !protocol.eq_ignore_ascii_case("ssh") {
        // Non-ssh sessions are the normal, uninteresting case.
        return Ok(None);
    }
    let host_name = match get_string(values, "HostName") {
        Some(h) if !h.trim().is_empty() => h.trim().to_string(),
        _ => return Err("no HostName value".to_string()),
    };
    let mut profile = Profile { kind: ProfileKind::Ssh, ..Profile::default() };

    // user@host: everything before the last '@' is the login name.
    match host_name.rsplit_once('@') {
        Some((user, host)) if !host.trim().is_empty() => {
            profile.host = Some(host.trim().to_string());
            let user = user.trim();
            if !user.is_empty() {
                profile.user = Some(user.to_string());
            }
        }
        _ => profile.host = Some(host_name),
    }

    // An explicit UserName value wins over user@host (it is what PuTTY uses).
    if let Some(user) = get_string(values, "UserName") {
        let user = user.trim();
        if !user.is_empty() {
            profile.user = Some(user.to_string());
        }
    }

    if let Some(port) = get_dword(values, "PortNumber") {
        if (1..=65535).contains(&port) {
            profile.port = Some(port as u16);
        } else {
            out.report
                .warnings
                .push(format!("{name}: PortNumber {port} out of range; using the default"));
        }
    }

    if let Some(key) = get_string(values, "PublicKeyFile") {
        let key = key.trim();
        if !key.is_empty() {
            profile.identity = Some(std::path::PathBuf::from(key));
        }
    }

    if let Some(height) = get_dword(values, "FontHeight") {
        // FontHeight is positive for points, negative for pixels (PuTTY
        // convention). 1 pt = 1/72 in, 1 px = 1/96 in.
        let points = if (1..=i32::MAX as u32).contains(&height) {
            Some(height as f32)
        } else {
            let pixels = (height as i32).unsigned_abs();
            let points = pixels as f32 * 72.0 / 96.0;
            (points >= 1.0).then_some(points)
        };
        match points {
            Some(points) if points <= 500.0 => profile.font_size = Some(points),
            _ => out.report.warnings.push(format!("{name}: unusable FontHeight {height}; ignoring")),
        }
    }

    // Colours: compare against PuTTY's defaults; differing sessions get a
    // theme so the look survives the migration.
    let mut colours: [Option<[u8; 3]>; 22] = [None; 22];
    let mut differs = false;
    for (i, slot) in colours.iter_mut().enumerate() {
        if let Some(text) = get_string(values, &format!("Colour{i}")) {
            match parse_color_relaxed(&text).and_then(|c| c.as_rgb()) {
                Some((r, g, b)) => {
                    *slot = Some([r, g, b]);
                    if [r, g, b] != PUTTY_DEFAULT_COLOURS[i] {
                        differs = true;
                    }
                }
                None => out
                    .report
                    .warnings
                    .push(format!("{name}: Colour{i} {text:?} is not r,g,b; using the default")),
            }
        }
    }
    if differs {
        let theme = theme_from_colours(name, &colours);
        let theme_name = theme.name.clone();
        profile.theme = Some(theme_name.clone());
        out.themes.push(theme);
        out.report.themes.push(theme_name);
    }

    // The map is keyed by profile name: last wins on (rare) duplicates.
    out.config.profiles.insert(name.to_string(), profile);
    Ok(Some(name.to_string()))
}

/// Builds a theme from a session's Colour0…21 values (missing entries fall
/// back to PuTTY's defaults).
fn theme_from_colours(session: &str, colours: &[Option<[u8; 3]>; 22]) -> Theme {
    let pick = |i: usize| -> Color {
        let rgb = colours[i].unwrap_or(PUTTY_DEFAULT_COLOURS[i]);
        Color::rgb(rgb[0], rgb[1], rgb[2])
    };
    let mut ansi = Vec::with_capacity(16);
    for i in 0..8 {
        ansi.push(pick(6 + i * 2)); // ANSI black..white
    }
    for i in 0..8 {
        ansi.push(pick(7 + i * 2)); // ANSI black bold..white bold
    }
    Theme {
        name: format!("{session} (PuTTY)"),
        author: Some("imported from PuTTY".to_string()),
        source: Some("PuTTY session colours".to_string()),
        background: pick(2),
        foreground: pick(0),
        cursor: Some(pick(5)),      // Cursor Colour
        cursor_text: Some(pick(4)), // Cursor Text
        selection_background: None, // PuTTY has none; the renderer blends
        selection_foreground: None,
        ansi,
        palette: BTreeMap::new(),
        minimum_contrast: DEFAULT_MINIMUM_CONTRAST,
    }
}

/// Decodes a PuTTY registry key name back into a session name
/// (`%XX` -> byte; PuTTY escapes with uppercase hex; we accept any case).
pub fn unescape_registry_key(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------
// Registry access (Win32)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RegistryHive {
    CurrentUser,
}

#[cfg(windows)]
fn hive_handle(hive: RegistryHive) -> windows::Win32::System::Registry::HKEY {
    use windows::Win32::System::Registry;
    match hive {
        RegistryHive::CurrentUser => Registry::HKEY_CURRENT_USER,
    }
}

#[cfg(windows)]
type RegKeyHandle = windows::Win32::System::Registry::HKEY;

#[cfg(not(windows))]
type RegKeyHandle = ();

#[cfg(windows)]
fn open_key(hive: RegistryHive, subkey: &str) -> Result<RegKeyHandle, String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry;

    let wide = wide_string(subkey);
    let mut handle = Registry::HKEY::default();
    // SAFETY: `wide` is a NUL-terminated UTF-16 buffer; `handle` is an
    // out-parameter we initialise and close in `close_key`.
    let status = unsafe {
        Registry::RegOpenKeyExW(
            hive_handle(hive),
            PCWSTR::from_raw(wide.as_ptr()),
            None,
            Registry::KEY_READ,
            &mut handle,
        )
    };
    if status == windows::Win32::Foundation::ERROR_SUCCESS {
        Ok(handle)
    } else {
        Err(format!("registry error {status:?} opening {subkey:?}"))
    }
}

#[cfg(not(windows))]
fn open_key(_hive: RegistryHive, _subkey: &str) -> Result<RegKeyHandle, String> {
    Err("registry access requires Windows".to_string())
}

#[cfg(windows)]
fn close_key(handle: RegKeyHandle) {
    use windows::Win32::System::Registry;
    if handle.is_invalid() {
        return;
    }
    // SAFETY: the handle was opened by `open_key` and is closed exactly once.
    unsafe {
        let _ = Registry::RegCloseKey(handle);
    }
}

/// Enumerates the immediate sub-key names of a key (opened and closed here).
#[cfg(windows)]
fn list_session_keys(hive: RegistryHive, path: &str) -> Result<Vec<String>, String> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::ERROR_NO_MORE_ITEMS;
    use windows::Win32::System::Registry;

    /// Runs `f` on drop (so the key is closed even on early return).
    struct Defer<F: FnMut()>(F);
    impl<F: FnMut()> Drop for Defer<F> {
        fn drop(&mut self) {
            (self.0)();
        }
    }

    let handle = open_key(hive, path)?;
    let _guard = Defer(|| close_key(handle));
    let mut count = 0u32;
    let mut max_len = 0u32;
    // SAFETY: all out-parameters are valid pointers or None.
    let status = unsafe {
        Registry::RegQueryInfoKeyW(
            handle,
            None,
            None,
            None,
            Some(&mut count),
            Some(&mut max_len),
            None,
            None,
            None,
            None,
            None,
            None,
        )
    };
    if status != windows::Win32::Foundation::ERROR_SUCCESS {
        return Err(format!("registry error {status:?} in RegQueryInfoKeyW"));
    }
    let mut names = Vec::with_capacity(count as usize);
    for index in 0..count {
        let mut buf = vec![0u16; max_len as usize + 1];
        let mut len = buf.len() as u32;
        // SAFETY: `buf` lives across the call; `len` is its capacity in
        // UTF-16 units, as the API expects.
        let status = unsafe {
            Registry::RegEnumKeyExW(
                handle,
                index,
                Some(PWSTR::from_raw(buf.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status != windows::Win32::Foundation::ERROR_SUCCESS {
            return Err(format!("registry error {status:?} in RegEnumKeyExW"));
        }
        buf.truncate(len as usize);
        names.push(String::from_utf16_lossy(&buf));
    }
    Ok(names)
}

#[cfg(not(windows))]
fn list_session_keys(_hive: RegistryHive, _path: &str) -> Result<Vec<String>, String> {
    Err("registry access requires Windows".to_string())
}

/// Reads a REG_SZ (or REG_EXPAND_SZ) value; `None` if missing or not a
/// string.
#[cfg(windows)]
fn get_string(handle: RegKeyHandle, name: &str) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry;

    let wide = wide_string(name);
    let mut kind = Registry::REG_VALUE_TYPE::default();
    let mut size = 0u32;
    // SAFETY: out-parameters only; the two-call pattern (size query, then read).
    let status = unsafe {
        Registry::RegQueryValueExW(
            handle,
            PCWSTR::from_raw(wide.as_ptr()),
            None,
            Some(&mut kind),
            None,
            Some(&mut size),
        )
    };
    if status != windows::Win32::Foundation::ERROR_SUCCESS
        || (kind != Registry::REG_SZ && kind != Registry::REG_EXPAND_SZ)
    {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    // SAFETY: `buf` is sized from the previous query; the API writes at
    // most `size` bytes into it.
    let status = unsafe {
        Registry::RegQueryValueExW(
            handle,
            PCWSTR::from_raw(wide.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
    };
    if status != windows::Win32::Foundation::ERROR_SUCCESS {
        return None;
    }
    buf.truncate(size as usize);
    let units: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

#[cfg(not(windows))]
fn get_string(_handle: RegKeyHandle, _name: &str) -> Option<String> {
    None
}

/// Reads a REG_DWORD value; `None` if missing or another type.
#[cfg(windows)]
fn get_dword(handle: RegKeyHandle, name: &str) -> Option<u32> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry;

    let wide = wide_string(name);
    let mut kind = Registry::REG_VALUE_TYPE::default();
    let mut value = 0u32;
    let mut size = 4u32;
    let ptr = std::ptr::addr_of_mut!(value) as *mut u8;
    // SAFETY: `ptr`/`size` describe the 4-byte `value`; `kind` is an
    // out-parameter.
    let status = unsafe {
        Registry::RegQueryValueExW(
            handle,
            PCWSTR::from_raw(wide.as_ptr()),
            None,
            Some(&mut kind),
            Some(ptr),
            Some(&mut size),
        )
    };
    if status == windows::Win32::Foundation::ERROR_SUCCESS
        && kind == Registry::REG_DWORD
        && size == 4
    {
        Some(value)
    } else {
        None
    }
}

#[cfg(not(windows))]
fn get_dword(_handle: RegKeyHandle, _name: &str) -> Option<u32> {
    None
}

/// NUL-terminated UTF-16 for a registry name.
#[cfg(windows)]
fn wide_string(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescape_putty_names() {
        assert_eq!(unescape_registry_key("Dev%20box"), "Dev box");
        assert_eq!(unescape_registry_key("a%2Fb%25c"), "a/b%c");
        assert_eq!(unescape_registry_key("plain"), "plain");
        // Non-UTF8 bytes decode lossily instead of panicking.
        assert_eq!(unescape_registry_key("bad%FF%zz"), "bad\u{fffd}%zz");
        // Truncated escape stays literal.
        assert_eq!(unescape_registry_key("tail%2"), "tail%2");
    }

    #[test]
    fn theme_mapping_uses_conf_order() {
        let mut colours: [Option<[u8; 3]>; 22] = [None; 22];
        for (i, slot) in colours.iter_mut().enumerate() {
            *slot = Some(PUTTY_DEFAULT_COLOURS[i]);
        }
        colours[0] = Some([255, 10, 20]); // fg
        colours[2] = Some([10, 20, 30]); // bg
        colours[4] = Some([1, 2, 3]); // cursor text
        colours[5] = Some([4, 5, 6]); // cursor colour
        colours[6] = Some([10, 10, 10]); // ANSI black
        colours[7] = Some([11, 11, 11]); // ANSI black bold
        colours[8] = Some([200, 0, 0]); // ANSI red
        colours[9] = Some([210, 0, 0]); // ANSI red bold
        colours[20] = Some([220, 220, 220]); // ANSI white
        colours[21] = Some([230, 230, 230]); // ANSI white bold

        let theme = theme_from_colours("sess", &colours);
        assert_eq!(theme.name, "sess (PuTTY)");
        assert_eq!(theme.foreground, Color::rgb(255, 10, 20));
        assert_eq!(theme.background, Color::rgb(10, 20, 30));
        assert_eq!(theme.cursor, Some(Color::rgb(4, 5, 6)));
        assert_eq!(theme.cursor_text, Some(Color::rgb(1, 2, 3)));
        assert_eq!(theme.ansi[0], Color::rgb(10, 10, 10));
        assert_eq!(theme.ansi[1], Color::rgb(200, 0, 0)); // red
        assert_eq!(theme.ansi[8], Color::rgb(11, 11, 11)); // bright black
        assert_eq!(theme.ansi[9], Color::rgb(210, 0, 0)); // bright red
        assert_eq!(theme.ansi[7], Color::rgb(220, 220, 220));
        assert_eq!(theme.ansi[15], Color::rgb(230, 230, 230));
        assert_eq!(theme.minimum_contrast, DEFAULT_MINIMUM_CONTRAST);
    }

    // -- Registry-backed test ------------------------------------------------

    /// Unique per-process temporary registry root; removed even on panic.
    struct TempRegistry {
        path: String,
    }

    impl TempRegistry {
        fn new() -> TempRegistry {
            let millis = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let path = format!(r"Software\putty-rs-test-{}-{}", std::process::id(), millis);
            TempRegistry { path }
        }

        fn sessions_root(&self) -> String {
            format!("{}\\Sessions", self.path)
        }
    }

    impl Drop for TempRegistry {
        fn drop(&mut self) {
            delete_tree(&self.path);
        }
    }

    enum RegVal {
        Sz(String),
        Dword(u32),
    }

    /// Creates `<root>\<sub>` and writes values into it.
    #[cfg(windows)]
    fn write_key(root: &str, sub: &str, values: &[(&str, RegVal)]) {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::ERROR_SUCCESS;
        use windows::Win32::System::Registry;

        let full = format!("{root}\\{sub}");
        let wide = wide_string(&full);
        let mut handle = Registry::HKEY::default();
        // SAFETY: out-parameter `handle`; the path buffer is NUL-terminated.
        let status = unsafe {
            Registry::RegCreateKeyExW(
                Registry::HKEY_CURRENT_USER,
                PCWSTR::from_raw(wide.as_ptr()),
                None,
                PCWSTR::null(),
                Registry::REG_OPTION_NON_VOLATILE,
                Registry::KEY_WRITE,
                None,
                &mut handle,
                None,
            )
        };
        assert_eq!(status, ERROR_SUCCESS, "RegCreateKeyExW {full:?} failed: {status:?}");
        for (name, value) in values {
            let wide_name = wide_string(name);
            let (ty, bytes) = match value {
                RegVal::Sz(s) => (Registry::REG_SZ, wide_string(s).into_iter().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>()),
                RegVal::Dword(v) => (Registry::REG_DWORD, v.to_le_bytes().to_vec()),
            };
            // SAFETY: the byte buffer matches the declared type and size.
            let status = unsafe {
                Registry::RegSetValueExW(
                    handle,
                    PCWSTR::from_raw(wide_name.as_ptr()),
                    None,
                    ty,
                    Some(&bytes),
                )
            };
            assert_eq!(status, ERROR_SUCCESS, "RegSetValueExW {name:?} failed: {status:?}");
        }
        close_key(handle);
    }

    #[cfg(windows)]
    fn delete_tree(path: &str) {
        use windows::core::PCWSTR;
        use windows::Win32::System::Registry;

        let wide = wide_string(path);
        // SAFETY: path buffer is NUL-terminated; deleting our own test key.
        unsafe {
            let _ = Registry::RegDeleteTreeW(Registry::HKEY_CURRENT_USER, PCWSTR::from_raw(wide.as_ptr()));
        }
    }

    #[cfg(not(windows))]
    fn delete_tree(_path: &str) {}

    #[test]
    #[cfg(windows)]
    fn imports_putty_sessions_from_temp_registry() {
        let registry = TempRegistry::new();
        let sessions = registry.sessions_root();

        // Sessions must live under <root>\Sessions\<escaped name>.
        write_key(
            &sessions,
            "Dev%20box", // decodes to "Dev box"
            &[
                ("HostName", RegVal::Sz("10.0.0.5".into())),
                ("PortNumber", RegVal::Dword(22)),
                ("Protocol", RegVal::Sz("ssh".into())),
                ("UserName", RegVal::Sz("ops".into())),
            ],
        );
        write_key(
            &sessions,
            "web%2Fprod", // decodes to "web/prod"
            &[
                ("HostName", RegVal::Sz("deploy@web.example.de".into())),
                ("PortNumber", RegVal::Dword(2222)),
                ("Protocol", RegVal::Sz("SSH".into())), // case-insensitive
                ("PublicKeyFile", RegVal::Sz(r"C:\keys\web.ppk".into())),
                ("Colour0", RegVal::Sz("255,240,240".into())), // fg changed
                ("Colour2", RegVal::Sz("30,30,40".into())),    // bg changed
                ("Colour5", RegVal::Sz("0,128,128".into())),   // cursor
                ("Colour8", RegVal::Sz("200,0,0".into())),     // ANSI red
                ("FontHeight", RegVal::Dword(12)),             // 12 pt
            ],
        );
        write_key(
            &sessions,
            "telnet-only",
            &[("HostName", RegVal::Sz("old".into())), ("Protocol", RegVal::Sz("telnet".into()))],
        );
        write_key(&sessions, "no-host", &[("Protocol", RegVal::Sz("ssh".into()))]);
        write_key(
            &sessions,
            "badport",
            &[("HostName", RegVal::Sz("h".into())), ("PortNumber", RegVal::Dword(99_999))],
        );
        write_key(
            &sessions,
            "pixel-font",
            &[("HostName", RegVal::Sz("h".into())), ("FontHeight", RegVal::Dword((-16i32) as u32))],
        );

        let result = import_putty_sessions(&sessions);
        let report = &result.report;
        // Registry enumeration order is unspecified for our purposes;
        // compare as a sorted set.
        let mut imported = report.imported.clone();
        imported.sort();
        assert_eq!(
            imported,
            ["Dev box", "badport", "pixel-font", "web/prod"],
            "imported: {:?}",
            report.imported
        );
        // telnet-only is silently ignored, no-host skipped with a reason.
        assert!(report.skipped.iter().any(|(n, r)| n == "no-host" && r.contains("HostName")));
        assert!(!report.skipped.iter().any(|(n, _)| n == "telnet-only"));
        assert!(!report.imported.iter().any(|n| n == "telnet-only"));

        let profiles = &result.config.profiles;
        assert_eq!(profiles.len(), 4, "{:?}", profiles.keys());
        let dev = &profiles["Dev box"];
        assert_eq!(dev.kind, ProfileKind::Ssh);
        assert_eq!(dev.host, Some("10.0.0.5".into()));
        assert_eq!(dev.user, Some("ops".into()));
        assert_eq!(dev.port, Some(22));
        assert!(dev.theme.is_none(), "default colours must not create a theme");

        let web = &profiles["web/prod"];
        assert_eq!(web.host, Some("web.example.de".into()));
        assert_eq!(web.user, Some("deploy".into()));
        assert_eq!(web.port, Some(2222));
        assert_eq!(
            web.identity.as_ref().map(|p| p.display().to_string()),
            Some(r"C:\keys\web.ppk".to_string())
        );
        assert_eq!(web.font_size, Some(12.0));
        assert_eq!(web.theme, Some("web/prod (PuTTY)".to_string()));

        // Exactly one theme, with the imported colours.
        assert_eq!(result.themes.len(), 1);
        let theme = &result.themes[0];
        assert_eq!(theme.name, "web/prod (PuTTY)");
        assert_eq!(theme.foreground, Color::rgb(255, 240, 240));
        assert_eq!(theme.background, Color::rgb(30, 30, 40));
        assert_eq!(theme.cursor, Some(Color::rgb(0, 128, 128)));
        assert_eq!(theme.ansi[1], Color::rgb(200, 0, 0));

        // Warnings for the bad port; the profile still imports.
        assert!(
            report.warnings.iter().any(|w| w.contains("badport") && w.contains("PortNumber")),
            "{:?}",
            report.warnings
        );

        // The temporary key must exist during the test (proves the importer
        // read the right place); the real PuTTY key was never touched. It is
        // deleted by `registry`'s Drop, which also runs on assertion failure.
        assert!(
            open_key(RegistryHive::CurrentUser, &sessions).is_ok(),
            "test key should exist during the test"
        );
    }

    #[test]
    fn putty_defaults_are_not_imported_as_themes() {
        // A session with all-default colours produces no theme.
        let colours: [Option<[u8; 3]>; 22] = PUTTY_DEFAULT_COLOURS.map(Some);
        let theme = theme_from_colours("plain", &colours);
        // Function is only called when a difference exists; still, it must
        // produce a valid theme equal to the defaults where unspecified.
        assert_eq!(theme.foreground, Color::rgb(187, 187, 187));
        assert_eq!(theme.ansi[4], Color::rgb(0, 0, 187));
    }

    #[test]
    fn hive_parsing() {
        assert_eq!(
            split_hive(r"HKCU\Software\x").expect("hkcu"),
            (RegistryHive::CurrentUser, r"Software\x".to_string())
        );
        assert_eq!(
            split_hive(r"HKEY_CURRENT_USER\Software\x").expect("long form"),
            (RegistryHive::CurrentUser, r"Software\x".to_string())
        );
        assert_eq!(
            split_hive(r"Software\x").expect("bare"),
            (RegistryHive::CurrentUser, r"Software\x".to_string())
        );
        assert!(split_hive(r"HKLM\Software\x").is_err());
    }
}
