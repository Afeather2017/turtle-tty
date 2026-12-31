use std::{env, fs, path::PathBuf, process::Command};

fn windows_rc() -> PathBuf {
    if let Some(path) = env::var_os("RC") {
        return path.into();
    }
    // Rust can locate link.exe without a Developer Command Prompt. Find
    // the matching Windows SDK resource compiler in that environment too.
    if let Some(program_files) = env::var_os("ProgramFiles(x86)") {
        let kits = PathBuf::from(program_files).join("Windows Kits/10/bin");
        if let Ok(entries) = fs::read_dir(kits) {
            let mut versions: Vec<_> = entries.flatten().map(|d| d.path()).collect();
            versions.sort_by_cached_key(|p| {
                p.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .split('.')
                    .filter_map(|s| s.parse::<u32>().ok())
                    .collect::<Vec<_>>()
            });
            for dir in versions.iter().rev() {
                let rc = dir.join("x64/rc.exe");
                if rc.is_file() {
                    return rc;
                }
            }
        }
    }
    "rc.exe".into()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-env-changed=RC");
    println!("cargo:rerun-if-changed=resources/terminal.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return Ok(());
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?);
    let script = out.join("terminal.rc");
    let resource = out.join("terminal.res");
    let ver = env!("CARGO_PKG_VERSION");
    let numbers = format!(
        "{},{},{},0",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH")
    );
    fs::write(
        &script,
        format!(
            r#"
101 ICON "resources\\terminal.ico"
1 VERSIONINFO
 FILEVERSION {numbers}
 PRODUCTVERSION {numbers}
 FILEOS 0x40004
 FILETYPE 1
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "040904B0"
  BEGIN
   VALUE "FileDescription", "Turtle TTY Windows Terminal\0"
   VALUE "FileVersion", "{ver}\0"
   VALUE "OriginalFilename", "turtle-tty.exe\0"
   VALUE "ProductName", "Turtle TTY\0"
   VALUE "ProductVersion", "{ver}\0"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x0409, 1200
 END
END
"#
        ),
    )?;
    let status = Command::new(windows_rc())
        .arg("/nologo")
        .arg("/fo")
        .arg(&resource)
        .arg(script)
        .status();
    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg-bin=turtle-tty={}", resource.display())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("cargo:warning=Windows SDK rc.exe unavailable, skipping the executable icon")
        }
        other => return Err(format!("Windows resource compilation failed: {other:?}").into()),
    }
    Ok(())
}
