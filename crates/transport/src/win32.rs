//! Win32 helper utilities shared by the ConPTY transport: `PATH` resolution
//! with `PATHEXT`, environment blocks, Windows command-line quoting, the OS
//! build number and the account name.

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::indexing_slicing,
    reason = "Win32 string and environment APIs use counted UTF-16 buffers and native sizes."
)]

use std::ffi::{OsStr, OsString};
use std::io;
use std::mem;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::OnceLock;

use windows::core::{s, w, PCWSTR, PWSTR};
use windows::Win32::Storage::FileSystem::SearchPathW;
use windows::Win32::System::Environment::{FreeEnvironmentStringsW, GetEnvironmentStringsW};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows::Win32::System::WindowsProgramming::GetUserNameW;

/// The `PATH`-search limit for a single file name (`CreateProcessW`'s command
/// line limit; `SearchPathW` results cannot be longer and still be usable).
const MAX_NAME: usize = 32_767;

/// UTF-16 code units of `s`, without a terminator.
pub(crate) fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().collect()
}

/// UTF-16 code units of `s`, NUL-terminated, as Win32 string parameters want.
pub(crate) fn wide_z(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Resolves `name` through the system search path, `SearchPathW` semantics
/// with the `%PATHEXT%` extensions applied: the name is tried as written
/// (`SearchPathW` appends `.exe` when the name has no extension), then with
/// every `%PATHEXT%` extension in order. Returns the first match that is a
/// regular file, or `None`.
///
/// `SearchPathW`'s default order is the application's directory, the current
/// directory (unless `NoDefaultCurrentDirectoryInExePath` is set), the system
/// directories, the Windows directory and then `%PATH%` — the same order
/// `CreateProcessW` uses when it resolves a bare command name.
pub fn find_on_path(name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.len() > MAX_NAME {
        return None;
    }
    if let Some(p) = search_path(name) {
        return Some(p);
    }
    for ext in pathext_entries() {
        if let Some(p) = search_path(&format!("{name}.{ext}")) {
            return Some(p);
        }
    }
    None
}

/// `%PATHEXT%` entries without their leading dots (lowercased), or the usual
/// defaults when the variable is unset or empty.
fn pathext_entries() -> Vec<String> {
    match std::env::var_os("PATHEXT") {
        Some(v) if !v.is_empty() => v
            .to_string_lossy()
            .split(';')
            .map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
            .filter(|e| !e.is_empty())
            .collect(),
        _ => ["com", "exe", "bat", "cmd"]
            .into_iter()
            .map(str::to_string)
            .collect(),
    }
}

/// One `SearchPathW` lookup with the default search path. Returns `None` when
/// the name is not found or the match is not a regular file.
fn search_path(name: &str) -> Option<PathBuf> {
    let name_w = wide_z(OsStr::new(name));
    let mut buf = vec![0u16; 1024];
    let mut filepart = PWSTR::null();

    // SAFETY: `name_w` is NUL-terminated and outlives the call; `buf`/`filepart`
    // are valid output buffers of the sizes the API was told about.
    let mut n = unsafe {
        SearchPathW(
            PCWSTR::null(),
            PCWSTR::from_raw(name_w.as_ptr()),
            PCWSTR::null(),
            Some(&mut buf),
            Some(&mut filepart),
        )
    };
    if n == 0 {
        return None;
    }
    if n as usize >= buf.len() {
        // The required size (in chars, including the terminator) came back.
        buf.resize(n as usize + 1, 0);
        // SAFETY: as above, with the resized buffer.
        n = unsafe {
            SearchPathW(
                PCWSTR::null(),
                PCWSTR::from_raw(name_w.as_ptr()),
                PCWSTR::null(),
                Some(&mut buf),
                Some(&mut filepart),
            )
        };
        if n == 0 {
            return None;
        }
    }
    let found = PathBuf::from(OsString::from_wide(&buf[..n as usize]));
    found.is_file().then_some(found)
}

/// The name of the account the process runs as (`GetUserNameW`), falling back
/// to the `USERNAME` environment variable, then to an empty string.
pub fn current_username() -> String {
    // UNLEN is 256; one extra char for the terminator.
    const BUF_CHARS: usize = 257;
    let mut size = BUF_CHARS as u32;
    let mut buf = vec![0u16; BUF_CHARS];
    // SAFETY: `buf` holds `size` chars, which is what the API is told; on
    // success `size` receives the number of chars written including the NUL.
    let ok = unsafe { GetUserNameW(Some(PWSTR::from_raw(buf.as_mut_ptr())), &mut size) };
    if ok.is_ok() {
        let written = (size as usize).min(BUF_CHARS);
        let end = buf[..written]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(written);
        return String::from_utf16_lossy(&buf[..end]);
    }
    std::env::var("USERNAME").unwrap_or_default()
}

/// The Windows build number via `ntdll!RtlGetVersion` (the version that is not
/// subject to the executable's compatibility manifest, unlike `GetVersionExW`),
/// or 0 if it cannot be determined.
pub(crate) fn os_build_number() -> u32 {
    static BUILD: OnceLock<u32> = OnceLock::new();
    *BUILD.get_or_init(|| {
        // SAFETY: `rtl_get_version` only reads a valid module address and
        // writes through a pointer to a correctly sized local struct.
        unsafe { rtl_get_version().map_or(0, |v| v.dwBuildNumber) }
    })
}

/// SAFETY: the caller must ensure this is only ever called from the
/// initialization inside [`os_build_number`]; the resolved function pointer is
/// the documented `NTSTATUS RtlGetVersion(OSVERSIONINFOW*)` signature.
unsafe fn rtl_get_version() -> Option<OSVERSIONINFOW> {
    let ntdll = GetModuleHandleW(PCWSTR::from_raw(w!("ntdll.dll").as_ptr())).ok()?;
    let proc = GetProcAddress(ntdll, s!("RtlGetVersion"));
    let f: unsafe extern "system" fn(*mut OSVERSIONINFOW) -> i32 = mem::transmute(proc?);
    let mut vi = OSVERSIONINFOW {
        dwOSVersionInfoSize: mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    if f(&mut vi) == 0 {
        Some(vi)
    } else {
        None
    }
}

/// Builds a NUL-terminated UTF-16 environment block: the current process
/// environment with `overrides` applied on top. Override names are matched
/// case-insensitively (as Windows does), an empty name is skipped, and an
/// empty value clears the variable to empty. Entries are sorted
/// case-insensitively by name, as `CreateProcessW` expects.
pub(crate) fn build_env_block(overrides: &[(OsString, OsString)]) -> io::Result<Vec<u16>> {
    let mut pairs: Vec<(Vec<u16>, Vec<u16>)> = current_env_pairs();
    for (name, value) in overrides {
        let name_w = wide(name.as_os_str());
        if name_w.is_empty() || name_w[0] == u16::from(b'=') {
            continue;
        }
        let key = env_key(&name_w);
        pairs.retain(|(n, _)| env_key(n) != key);
        pairs.push((name_w, wide(value.as_os_str())));
    }
    pairs.sort_by_key(|a| env_key(&a.0));

    let mut block = Vec::with_capacity(
        pairs
            .iter()
            .map(|(n, v)| n.len() + v.len() + 2)
            .sum::<usize>()
            + 1,
    );
    for (name, value) in &pairs {
        block.extend_from_slice(name);
        block.push(u16::from(b'='));
        block.extend_from_slice(value);
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

/// ASCII-uppercase of an env-var name, for case-insensitive matching.
fn env_key(name: &[u16]) -> Vec<u16> {
    name.iter()
        .map(|&c| {
            if c < 0x80 {
                u16::from((c as u8).to_ascii_uppercase())
            } else {
                c
            }
        })
        .collect()
}

/// The current process environment as (name, value) pairs in UTF-16. Entries
/// that begin with `=` (the hidden drive-lookup variables such as `=C:`) are
/// skipped: they need special ordering and nothing in turtle-tty reads them.
fn current_env_pairs() -> Vec<(Vec<u16>, Vec<u16>)> {
    let mut out = Vec::new();
    // SAFETY: the returned block is a NUL-terminated sequence of NUL-terminated
    // entries; we walk it with raw pointers exactly per that layout and free
    // it with `FreeEnvironmentStringsW` before returning owned copies.
    unsafe {
        let block = GetEnvironmentStringsW();
        let mut p = block.as_ptr();
        if !p.is_null() {
            loop {
                if *p == 0 {
                    break;
                }
                let start = p;
                while *p != 0 {
                    p = p.add(1);
                }
                let len = p.offset_from(start) as usize;
                let entry = std::slice::from_raw_parts(start, len);
                if let Some(eq) = entry.iter().position(|&c| c == u16::from(b'=')) {
                    if eq > 0 {
                        out.push((entry[..eq].to_vec(), entry[eq + 1..].to_vec()));
                    }
                }
                p = p.add(1);
            }
        }
        let _ = FreeEnvironmentStringsW(block);
    }
    out
}

/// Quotes `arg` for a Windows command line so that `CommandLineToArgvW` (what
/// every CRT and PowerShell use to split it) recovers the original string:
/// arguments that are empty or contain space, tab or quote are wrapped in
/// quotes, backslashes immediately before a quote are doubled, and literal
/// quotes are escaped as `\"`.
pub(crate) fn quote_arg(arg: &str) -> String {
    let needs_quotes = arg.is_empty() || arg.chars().any(|c| matches!(c, ' ' | '\t' | '"'));
    if !needs_quotes {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut slashes = 0usize;
    for c in arg.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        if c == '"' {
            // Each backslash before a quote is doubled, plus one more for
            // the quote itself (2n+1 total).
            for _ in 0..(2 * slashes + 1) {
                out.push('\\');
            }
            out.push('"');
        } else {
            for _ in 0..slashes {
                out.push('\\');
            }
            out.push(c);
        }
        slashes = 0;
    }
    for _ in 0..(slashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_matches_commandline_to_argv() {
        let bs = |n: usize| "\\".repeat(n);
        assert_eq!(quote_arg("plain"), "plain");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("a b"), "\"a b\"");
        assert_eq!(quote_arg("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote_arg("a\\b"), "a\\b");
        // Two backslashes before a quote: 2*2+1 = 5 backslashes.
        assert_eq!(quote_arg("a\\\\\"b"), format!("\"a{}\"b\"", bs(5)));
        // A backslash before a space is literal; only trailing ones double.
        assert_eq!(quote_arg("trail\\ "), format!("\"trail{} \"", bs(1)));
    }

    #[test]
    fn env_block_merges_case_insensitively_and_sorts() {
        let overrides = vec![
            (OsString::from("ZZ_TOP"), OsString::from("first")),
            (OsString::from("zz_top"), OsString::from("wins")),
            (
                OsString::from("TURTLE_TTY_NEW_VAR"),
                OsString::from("added"),
            ),
            // Overrides an existing variable of the current process.
            (OsString::from("PATH"), OsString::from("replaced")),
        ];
        let block = build_env_block(&overrides).unwrap();
        assert_eq!(block.last(), Some(&0));
        let text = String::from_utf16_lossy(&block[..block.len() - 1]);
        let entries: Vec<&str> = text.split('\0').filter(|e| !e.is_empty()).collect();

        // Sorted case-insensitively by name (name only, as the block builder does).
        let mut sorted: Vec<&str> = entries.clone();
        sorted.sort_by_key(|e| {
            e.split_once('=')
                .map(|(n, _)| n.to_uppercase())
                .unwrap_or_default()
        });
        assert_eq!(entries, sorted, "entries must be sorted");

        // Exactly one entry per name; the later override won.
        let zz: Vec<_> = entries
            .iter()
            .filter(|e| e.to_uppercase().starts_with("ZZ_TOP="))
            .collect();
        assert_eq!(zz, vec![&"zz_top=wins"]);
        assert!(entries.contains(&"TURTLE_TTY_NEW_VAR=added"));
        assert!(entries.contains(&"PATH=replaced"));
        assert_eq!(
            entries
                .iter()
                .filter(|e| e.to_uppercase().starts_with("PATH="))
                .count(),
            1,
            "PATH must appear exactly once"
        );
    }
}
