//! The config-side commands (theme/profile/config/import) against a temp
//! config dir (`PUTTY_RS_CONFIG_DIR`), including a PuTTY import from a
//! temporary registry key that is always deleted.

mod common;

use common::{run_cli, ENV_LOCK};

use std::path::PathBuf;

/// Sets up a fresh, isolated config dir for the duration of the test.
struct Guarded {
    dir: PathBuf,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Guarded {
    fn new(tag: &str) -> Guarded {
        let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = common::temp_config_dir(tag);
        std::env::set_var("PUTTY_RS_CONFIG_DIR", &dir);
        Guarded { dir, _lock: lock }
    }

    fn config_file(&self) -> PathBuf {
        self.dir.join("config.toml")
    }
}

impl Drop for Guarded {
    fn drop(&mut self) {
        std::env::remove_var("PUTTY_RS_CONFIG_DIR");
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const WITH_COMMENTS: &str = "\
# my personal config
[general]
theme = \"Breeze\"   # favourite

[profiles.dev]
# the main dev box
host = \"10.0.0.5\"
user = \"root\"
";

#[test]
fn config_path_show_get_set_validate() {
    let guard = Guarded::new("cfg");
    let link = common::fake_link();

    // path
    let (code, out, err) = run_cli(&link, &["config", "path"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("config.toml"), "{out}");
    assert!(out.contains(&guard.dir.to_string_lossy().as_ref()), "{out}");

    // show on a missing file -> defaults with a note
    let (code, out, _) = run_cli(&link, &["config", "show"]);
    assert_eq!(code, 0);
    assert!(out.contains("does not exist yet"), "{out}");
    assert!(out.contains("scrollback_lines"), "{out}");
    // No dangling [profiles] header for the (empty) profile map.
    assert!(!out.contains("[profiles]"), "no empty [profiles] header: {out}");

    // seed a config with comments
    std::fs::write(guard.config_file(), WITH_COMMENTS).expect("write");

    // show preserves the file verbatim
    let (code, out, _) = run_cli(&link, &["config", "show"]);
    assert_eq!(code, 0);
    assert!(out.contains("# my personal config"), "{out}");
    assert!(out.contains("# favourite"), "{out}");

    // get
    let (code, out, err) = run_cli(&link, &["config", "get", "theme"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "Breeze");
    let (code, out, _) = run_cli(&link, &["config", "get", "profiles.dev.host"]);
    assert_eq!(code, 0);
    assert_eq!(out.trim(), "10.0.0.5");
    let (code, out, _) = run_cli(&link, &["config", "get", "ssh.keepalive_secs"]);
    assert_eq!(code, 0);
    assert_eq!(out.trim(), "30");
    let (code, _, err) = run_cli(&link, &["config", "get", "no.such.key"]);
    assert_eq!(code, 2, "{err}");

    // set (general) keeps comments and notifies the GUI
    let (code, out, err) = run_cli(&link, &["config", "set", "theme", "Nord"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("theme"), "{out}");
    let text = std::fs::read_to_string(guard.config_file()).expect("read");
    assert!(text.contains("# my personal config"), "comments lost:\n{text}");
    assert!(text.contains("Nord"), "{text}");
    assert!(matches!(
        link.borrow().seen.last(),
        Some(putty_ipc::Request::ReloadConfig)
    ));

    // unknown key -> error
    let (code, _, _) = run_cli(&link, &["config", "set", "nope", "1"]);
    assert_eq!(code, 5);

    // validate: valid config
    let (code, out, err) = run_cli(&link, &["config", "validate"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("is valid"), "{out}");

    // validate: broken config (ssh profile without host)
    std::fs::write(
        guard.config_file(),
        "[profiles.bad]\nkind = \"ssh\"\n",
    )
    .expect("write");
    let (code, out, _) = run_cli(&link, &["config", "validate"]);
    assert_eq!(code, 5);
    assert!(out.contains("profiles.bad.host"), "{out}");
}

#[test]
fn profile_add_show_set_rename_default_remove() {
    let guard = Guarded::new("profile");
    let link = common::fake_link();

    // list on empty config
    let (code, out, _) = run_cli(&link, &["profile", "list"]);
    assert_eq!(code, 0);
    assert!(out.contains("no profiles"), "{out}");

    // add an ssh profile
    let (code, _, err) = run_cli(
        &link,
        &[
            "profile", "add", "--name", "web",
            "--host", "example.com", "--user", "root", "--port", "2222",
            "--auth", "key", "--identity", "C:\\keys\\id.ppk", "--term", "xterm",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let text = std::fs::read_to_string(guard.config_file()).expect("read");
    assert!(text.contains("[profiles.web]"), "{text}");
    assert!(text.contains("2222"), "{text}");
    assert!(matches!(link.borrow().seen.last(), Some(putty_ipc::Request::ReloadConfig)));
    assert_eq!(run_cli(&link, &["profile", "set", "web", "port=0"]).0, 1);
    // A fresh file starts the profiles section directly at the first
    // profile: no dangling [profiles] header.
    let bare_header = text.contains("[profiles]\r\n") || text.contains("[profiles]\n");
    assert!(!bare_header, "no empty [profiles] header:\n{text}");

    // add with a comment-bearing config preserves the comments
    std::fs::write(guard.config_file(), WITH_COMMENTS).expect("write");
    let (code, _, err) = run_cli(&link, &["profile", "add", "--name", "wsl", "--kind", "command", "--command", "wsl.exe ~"]);
    assert_eq!(code, 0, "{err}");
    let text = std::fs::read_to_string(guard.config_file()).expect("read");
    assert!(text.contains("# my personal config"), "{text}");
    assert!(text.contains("# the main dev box"), "{text}");

    // list shows the default marker once default is set
    let (code, _, err) = run_cli(&link, &["profile", "default", "dev"]);
    assert_eq!(code, 0, "{err}");
    let (code, out, _) = run_cli(&link, &["profile", "list"]);
    assert_eq!(code, 0);
    assert!(out.contains("* dev"), "{out}");
    assert!(out.contains("(default)"), "{out}");

    // show
    let (code, out, err) = run_cli(&link, &["profile", "show", "dev"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("[profiles.dev]"), "{out}");
    assert!(out.contains("10.0.0.5"), "{out}");
    let (code, _, _) = run_cli(&link, &["profile", "show", "ghost"]);
    assert_eq!(code, 2);

    // set keeps comments; empty value removes
    let (code, _, err) = run_cli(&link, &["profile", "set", "dev", "port=2223"]);
    assert_eq!(code, 0, "{err}");
    let (code, out, _) = run_cli(&link, &["profile", "set", "dev", "user="]);
    assert_eq!(code, 0, "{out}");
    let loaded = putty_config::Config::load_from(&guard.config_file()).expect("load");
    assert_eq!(loaded.config.profiles["dev"].port, Some(2223));
    assert_eq!(loaded.config.profiles["dev"].user, None);
    let text = std::fs::read_to_string(guard.config_file()).expect("read");
    assert!(text.contains("# the main dev box"), "{text}");
    let (code, _, _) = run_cli(&link, &["profile", "set", "dev", "wat=1"]);
    assert_eq!(code, 1);

    // rename keeps position and comments
    let (code, _, err) = run_cli(&link, &["profile", "rename", "wsl", "container"]);
    assert_eq!(code, 0, "{err}");
    let text = std::fs::read_to_string(guard.config_file()).expect("read");
    assert!(text.contains("[profiles.container]"), "{text}");
    assert!(!text.contains("[profiles.wsl]"), "{text}");
    let (code, _, _) = run_cli(&link, &["profile", "rename", "ghost", "x"]);
    assert_eq!(code, 5);

    // remove
    let (code, _, err) = run_cli(&link, &["profile", "remove", "container"]);
    assert_eq!(code, 0, "{err}");
    let (code, _, _) = run_cli(&link, &["profile", "remove", "container"]);
    assert_eq!(code, 5);

    // default with a missing profile -> 2
    let (code, _, _) = run_cli(&link, &["profile", "default", "ghost"]);
    assert_eq!(code, 2);

    // unknown subcommand
    let (code, _, _) = run_cli(&link, &["profile", "explode"]);
    assert_eq!(code, 1);
}

#[test]
fn theme_list_current_set_show_and_import() {
    let guard = Guarded::new("theme");
    let link = common::fake_link();
    std::fs::write(guard.config_file(), "[general]
theme = \"Breeze\"
").expect("write");

    // list shows the built-ins, current marked
    let (code, out, err) = run_cli(&link, &["theme", "list"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.to_lowercase().contains("breeze"), "{out}");
    assert!(out.contains("* "), "current theme marked: {out}");

    // current
    let (code, out, _) = run_cli(&link, &["theme", "current"]);
    assert_eq!(code, 0);
    assert!(out.to_lowercase().contains("breeze"), "{out}");

    // set an existing theme -> config updated + GUI notified
    let (code, out, err) = run_cli(&link, &["theme", "set", "Nord"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("theme set to Nord"), "{out}");
    assert!(out.contains("running GUI switched to Nord"), "{out}");
    let loaded = putty_config::Config::load_from(&guard.config_file()).expect("load");
    assert_eq!(loaded.config.general.theme.as_deref(), Some("Nord"));

    // set an unknown theme -> exit 2
    let (code, _, err) = run_cli(&link, &["theme", "set", "Not A Theme"]);
    assert_eq!(code, 2, "{err}");

    // show prints TOML
    let (code, out, _) = run_cli(&link, &["theme", "show", "Breeze"]);
    assert_eq!(code, 0);
    assert!(out.contains("name ="), "{out}");
    assert!(out.contains("background ="), "{out}");

    // import a Konsole colorscheme (installed into the themes dir)
    let themes_dir = guard.dir.join("themes");
    std::fs::create_dir_all(&themes_dir).expect("mkdir");
    let source = guard.dir.join("solarized.colorscheme");
    std::fs::write(
        &source,
        "[General]\nDescription=My Konsole Theme\n\n[Background]\nColor=0,43,54\n\n[Foreground]\nColor=147,161,161\n\n[Color1]\nColor=220,50,47\n",
    )
    .expect("write");
    let (code, out, err) = run_cli(&link, &["theme", "import", source.to_string_lossy().as_ref()]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("My Konsole Theme"), "{out}");
    let installed = themes_dir.join("My Konsole Theme.toml");
    assert!(installed.exists(), "theme file installed");
    let library = putty_theme::ThemeLibrary::load(&themes_dir);
    assert!(library.get("My Konsole Theme").is_some());

    // import a Windows Terminal JSON
    let wt = guard.dir.join("schemes.json");
    std::fs::write(
        &wt,
        r##"{"schemes":[{"name":"Campbell Night","background":"#0C0C0C","foreground":"#CCCCCC"}]}"##,
    )
    .expect("write");
    let (code, out, err) = run_cli(&link, &["theme", "install", wt.to_string_lossy().as_ref()]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Campbell Night"), "{out}");

    // broken file -> exit 5
    let bad = guard.dir.join("bad.toml");
    std::fs::write(&bad, "not toml [[[").expect("write");
    let (code, _, _) = run_cli(&link, &["theme", "import", bad.to_string_lossy().as_ref()]);
    assert_eq!(code, 5);

    // subcommand-less -> usage
    let (code, _, _) = run_cli(&link, &["theme"]);
    assert_eq!(code, 1);
}

// ---- PuTTY import from a temporary registry key ---------------------------

mod registry {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_WRITE, REG_CREATED_NEW_KEY, REG_DWORD, REG_OPTION_VOLATILE, REG_SZ,
        REG_CREATE_KEY_DISPOSITION,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// A temporary volatile registry key, deleted on drop.
    pub struct TempKey {
        pub path: String,
        root: HKEY,
    }

    impl TempKey {
        pub fn create(tag: &str) -> TempKey {
            let path = format!(r"Software\putty-rs-cli-test-{tag}-{}", std::process::id());
            let mut handle = HKEY::default();
            let mut disposition = REG_CREATE_KEY_DISPOSITION::default();
            // SAFETY: plain registry creation with an out-parameter we close
            // in Drop; volatile so a crash cannot leave it behind.
            let status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR::from_raw(wide(&path).as_ptr()),
                    Some(0),
                    PCWSTR::null(),
                    REG_OPTION_VOLATILE,
                    KEY_WRITE,
                    None,
                    &mut handle,
                    Some(&mut disposition),
                )
            };
            assert_eq!(status, ERROR_SUCCESS, "RegCreateKeyExW failed: {status:?}");
            assert_eq!(disposition, REG_CREATED_NEW_KEY);
            TempKey { path, root: handle }
        }

        pub fn set_string(&self, subkey: Option<&str>, name: &str, value: &str) {
            let mut handle = self.root;
            if let Some(subkey) = subkey {
                // SAFETY: as above; the subkey handle is closed here.
                let status = unsafe {
                    RegCreateKeyExW(
                        self.root,
                        PCWSTR::from_raw(wide(subkey).as_ptr()),
                        Some(0),
                        PCWSTR::null(),
                        REG_OPTION_VOLATILE,
                        KEY_WRITE,
                        None,
                        &mut handle,
                        None,
                    )
                };
                assert_eq!(status, ERROR_SUCCESS, "subkey create failed");
            }
            let data = wide(value);
            let mut bytes = Vec::with_capacity(data.len() * 2);
            for unit in &data {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            // SAFETY: `bytes` is the UTF-16 value including its NUL terminator,
            // exactly what REG_SZ expects.
            let status = unsafe {
                RegSetValueExW(
                    handle,
                    PCWSTR::from_raw(wide(name).as_ptr()),
                    Some(0),
                    REG_SZ,
                    Some(bytes.as_ref()),
                )
            };
            assert_eq!(status, ERROR_SUCCESS, "RegSetValueExW failed");
            if handle != self.root {
                // SAFETY: the subkey handle opened above.
                unsafe {
                    let _ = RegCloseKey(handle);
                }
            }
        }

        #[allow(dead_code)]
        pub fn set_dword(&self, subkey: Option<&str>, name: &str, value: u32) {
            let mut handle = self.root;
            if let Some(subkey) = subkey {
                // SAFETY: as in set_string.
                let status = unsafe {
                    RegCreateKeyExW(
                        self.root,
                        PCWSTR::from_raw(wide(subkey).as_ptr()),
                        Some(0),
                        PCWSTR::null(),
                        REG_OPTION_VOLATILE,
                        KEY_WRITE,
                        None,
                        &mut handle,
                        None,
                    )
                };
                assert_eq!(status, ERROR_SUCCESS, "subkey create failed");
            }
            let data = value.to_ne_bytes();
            // SAFETY: `data` is a valid DWORD-sized buffer.
            let status = unsafe {
                RegSetValueExW(
                    handle,
                    PCWSTR::from_raw(wide(name).as_ptr()),
                    Some(0),
                    REG_DWORD,
                    Some(data.as_ref()),
                )
            };
            assert_eq!(status, ERROR_SUCCESS, "RegSetValueExW failed");
            if handle != self.root {
                // SAFETY: the subkey handle opened above.
                unsafe {
                    let _ = RegCloseKey(handle);
                }
            }
        }
    }

    impl Drop for TempKey {
        fn drop(&mut self) {
            // SAFETY: deletes the key we created (and its subtree).
            unsafe {
                let status = RegDeleteTreeW(HKEY(HKEY_CURRENT_USER.0), PCWSTR::from_raw(wide(&self.path).as_ptr()));
                let _ = HANDLE(std::ptr::null_mut());
                assert_eq!(status, ERROR_SUCCESS, "RegDeleteTreeW failed: {status:?}");
            }
            // SAFETY: close the root handle opened in create().
            unsafe {
                let _ = RegCloseKey(self.root);
            }
        }
    }
}

#[test]
fn import_putty_dry_run_and_real_from_temp_registry_key() {
    let guard = Guarded::new("importputty");
    let link = common::fake_link();

    let key = registry::TempKey::create("sessions");
    // One ssh session with custom colours (-> also a generated theme) and
    // one non-ssh session that must be ignored.
    key.set_string(Some("devbox"), "Protocol", "ssh");
    key.set_string(Some("devbox"), "HostName", "dev.example.com");
    key.set_string(Some("devbox"), "UserName", "root");
    key.set_dword(Some("devbox"), "PortNumber", 2222);
    key.set_string(Some("devbox"), "Colour0", "255,0,0");
    key.set_string(Some("serial"), "Protocol", "serial");
    key.set_string(Some("serial"), "HostName", "COM3");

    let root = format!(r"HKCU\{}", key.path);
    // Dry run: reports, writes nothing.
    let (code, out, err) = run_cli(&link, &["import", "putty", "--dry-run", "--root", &root]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("devbox"), "{out}");
    assert!(out.contains("dry run"), "{out}");
    assert!(!guard.config_file().exists(), "dry run must not write config");

    // Real run: profile + theme land.
    let (code, out, err) = run_cli(&link, &["import", "putty", "--root", &root]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("imported profile \"devbox\""), "{out}");
    assert!(out.contains("theme"), "{out}");
    assert!(matches!(
        link.borrow().seen.last(),
        Some(putty_ipc::Request::ReloadConfig)
    ));

    let loaded = putty_config::Config::load_from(&guard.config_file()).expect("load");
    let dev = loaded.config.profiles.get("devbox").expect("profile imported");
    assert_eq!(dev.host.as_deref(), Some("dev.example.com"));
    assert_eq!(dev.user.as_deref(), Some("root"));
    assert_eq!(dev.port, Some(2222));
    assert!(dev.theme.is_some(), "custom colours produce a theme");

    // Importing again skips the existing profile.
    let (code, out, _) = run_cli(&link, &["import", "putty", "--root", &root]);
    assert_eq!(code, 0);
    assert!(out.contains("skipped \"devbox\""), "{out}");
    // TempKey::drop asserts the registry key is gone.
}

#[test]
fn import_ssh_config_from_temp_file() {
    let guard = Guarded::new("importssh");
    let link = common::fake_link();

    let file = guard.dir.join("ssh_config");
    std::fs::write(
        &file,
        "\
Host web
    HostName web.example.com
    User admin
    Port 2200

Host *
    ServerAliveInterval 30
",
    )
    .expect("write");
    let (code, out, err) =
        run_cli(&link, &["import", "ssh-config", "--file", file.to_string_lossy().as_ref()]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("web"), "{out}");
    let loaded = putty_config::Config::load_from(&guard.config_file()).expect("load");
    let web = loaded.config.profiles.get("web").expect("web imported");
    assert_eq!(web.host.as_deref(), Some("web.example.com"));
    assert_eq!(web.port, Some(2200));
    assert_eq!(web.user.as_deref(), Some("admin"));

    // dry-run writes nothing
    let dir2 = common::temp_config_dir("importssh2");
    std::env::set_var("PUTTY_RS_CONFIG_DIR", &dir2);
    let (code, out, _) = run_cli(&link, &["import", "ssh-config", "--file", file.to_string_lossy().as_ref(), "--dry-run"]);
    assert_eq!(code, 0);
    assert!(out.contains("dry run"), "{out}");
    assert!(!dir2.join("config.toml").exists());
    std::env::remove_var("PUTTY_RS_CONFIG_DIR");
    let _ = std::fs::remove_dir_all(dir2);
}
