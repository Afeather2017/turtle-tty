//! Microsoft.Windows.Console.ConPTY from the Cargo-locked, embedded package.
//! Its DLL starts the adjacent OpenConsole.exe. Keep both images verified
//! and open for reading only while the process can launch new sessions.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

use conpty_bin_vendored as package;
use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::FreeLibrary;
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

use crate::win32;

pub(super) struct Api {
    pub create: package::ConptyCreatePseudoConsoleFn,
    pub resize: package::ConptyResizePseudoConsoleFn,
    pub release: package::ConptyReleasePseudoConsoleFn,
    pub close: package::ConptyClosePseudoConsoleFn,
    _files: [File; 2],
}

pub(super) fn api() -> Option<&'static Api> {
    static API: std::sync::OnceLock<Option<Api>> = std::sync::OnceLock::new();
    API.get_or_init(|| Api::load().ok()).as_ref()
}

impl Api {
    fn load() -> io::Result<Self> {
        let base = std::path::absolute(turtle_tty_config::state_dir())?;
        let dir = base
            .join("conpty")
            .join(package::VERSION)
            .join(std::env::consts::ARCH);
        fs::create_dir_all(&dir)?;
        install(
            &dir.join("LICENSE-MICROSOFT"),
            package::MICROSOFT_LICENSE.as_bytes(),
        )?;
        install(
            &dir.join("LICENSE-conpty-bin-vendored"),
            include_bytes!("LICENSE-conpty-bin-vendored"),
        )?;
        let library = dir.join("conpty.dll");
        let files = [
            install(&dir.join("OpenConsole.exe"), package::OPENCONSOLE_EXE)?,
            install(&library, package::CONPTY_DLL)?,
        ];
        let path = win32::wide_z(library.as_os_str());
        // SAFETY: absolute, NUL-terminated path to the verified package DLL.
        // Only search System32 for its dependencies.
        let module =
            unsafe { LoadLibraryExW(PCWSTR(path.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }?;
        macro_rules! resolve {
            ($name:ident, $ty:ty) => {{
                let name = PCSTR(package::export::$name.as_ptr().cast());
                // SAFETY: the names and function types are paired by conpty.h
                // from the same package as the loaded binary.
                let Some(proc) = (unsafe { GetProcAddress(module, name) }) else {
                    let err = io::Error::last_os_error();
                    // SAFETY: no function pointers have escaped on this path.
                    unsafe {
                        let _ = FreeLibrary(module);
                    }
                    return Err(err);
                };
                unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(proc) }
            }};
        }
        // The successful load is retained for the lifetime of this process.
        Ok(Self {
            create: resolve!(
                ConptyCreatePseudoConsole,
                package::ConptyCreatePseudoConsoleFn
            ),
            resize: resolve!(
                ConptyResizePseudoConsole,
                package::ConptyResizePseudoConsoleFn
            ),
            release: resolve!(
                ConptyReleasePseudoConsole,
                package::ConptyReleasePseudoConsoleFn
            ),
            close: resolve!(
                ConptyClosePseudoConsole,
                package::ConptyClosePseudoConsoleFn
            ),
            _files: files,
        })
    }
}

fn install(path: &Path, bytes: &[u8]) -> io::Result<File> {
    let verified = || -> io::Result<File> {
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(path)?;
        if file.metadata()?.len() == bytes.len() as u64 {
            let mut contents = vec![0; bytes.len()];
            file.read_exact(&mut contents)?;
            if contents == bytes {
                return Ok(file);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "ConPTY cache mismatch",
        ))
    };
    if let Ok(file) = verified() {
        return Ok(file);
    }
    // Publish whole files, including when two GUI/CLI processes start at
    // once. A peer may already have installed and locked the same image.
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing cache directory"))?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    let result = temp.into_temp_path().persist(path);
    verified().map_err(|e| result.err().map_or(e, |err| err.error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repair_a_corrupt_cache_and_share_verified_files_across_launches() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("host");
        fs::write(&path, b"old").unwrap();
        let first = install(&path, b"new").unwrap();
        let second = install(&path, b"new").unwrap();
        assert!(install(&path, b"bad").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"new");
        drop((first, second));
        install(&path, b"replacement").unwrap();
        assert_eq!(fs::read(path).unwrap(), b"replacement");
    }
}
