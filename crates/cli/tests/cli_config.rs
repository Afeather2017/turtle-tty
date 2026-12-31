//! The config-side commands (theme/profile/config) against a temp config directory.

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
        std::env::set_var("TURTLE_TTY_CONFIG_DIR", &dir);
        Guarded { dir, _lock: lock }
    }

    fn config_file(&self) -> PathBuf {
        self.dir.join("config.toml")
    }
}

impl Drop for Guarded {
    fn drop(&mut self) {
        std::env::remove_var("TURTLE_TTY_CONFIG_DIR");
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const WITH_COMMENTS: &str = "\
# my personal config
[general]
theme = \"Breeze\"   # favourite

[profiles.dev]
# the main dev box
shell = \"cmd.exe\"
theme = \"root\"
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
    assert!(
        !out.contains("[profiles]"),
        "no empty [profiles] header: {out}"
    );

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
    let (code, out, _) = run_cli(&link, &["config", "get", "profiles.dev.shell"]);
    assert_eq!(code, 0);
    assert_eq!(out.trim(), "cmd.exe");
    let (code, _, err) = run_cli(&link, &["config", "get", "no.such.key"]);
    assert_eq!(code, 2, "{err}");

    // set (general) keeps comments and notifies the GUI
    let (code, out, err) = run_cli(&link, &["config", "set", "theme", "Nord"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("theme"), "{out}");
    let text = std::fs::read_to_string(guard.config_file()).expect("read");
    assert!(
        text.contains("# my personal config"),
        "comments lost:\n{text}"
    );
    assert!(text.contains("Nord"), "{text}");
    assert!(matches!(
        link.borrow().seen.last(),
        Some(turtle_tty_ipc::Request::ReloadConfig)
    ));

    // unknown key -> error
    let (code, _, _) = run_cli(&link, &["config", "set", "nope", "1"]);
    assert_eq!(code, 5);

    // validate: valid config
    let (code, out, err) = run_cli(&link, &["config", "validate"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("is valid"), "{out}");

    for body in [
        "kind = 'ssh'",
        "host = 'example.org'",
        "remote_command = 'date'",
    ] {
        std::fs::write(guard.config_file(), format!("[profiles.bad]\n{body}\n")).unwrap();
        let (code, out, err) = run_cli(&link, &["config", "validate"]);
        assert_eq!(code, 5);
        assert!(format!("{out}{err}").contains("profiles.bad"), "{out}{err}");
    }
}

#[test]
fn profile_add_show_set_rename_default_remove() {
    let guard = Guarded::new("profile");
    let link = common::fake_link();

    // list on empty config
    let (code, out, _) = run_cli(&link, &["profile", "list"]);
    assert_eq!(code, 0);
    assert!(out.contains("no profiles"), "{out}");

    let (code, _, err) = run_cli(
        &link,
        &["profile", "add", "--name", "web", "--shell", "cmd.exe"],
    );
    assert_eq!(code, 0, "{err}");
    let text = std::fs::read_to_string(guard.config_file()).expect("read");
    assert!(text.contains("[profiles.web]"), "{text}");
    assert!(text.contains("cmd.exe"));
    assert!(matches!(
        link.borrow().seen.last(),
        Some(turtle_tty_ipc::Request::ReloadConfig)
    ));
    assert_eq!(run_cli(&link, &["profile", "set", "web", "port=0"]).0, 1);
    // A fresh file starts the profiles section directly at the first
    // profile: no dangling [profiles] header.
    let bare_header = text.contains("[profiles]\r\n") || text.contains("[profiles]\n");
    assert!(!bare_header, "no empty [profiles] header:\n{text}");

    // add with a comment-bearing config preserves the comments
    std::fs::write(guard.config_file(), WITH_COMMENTS).expect("write");
    let (code, _, err) = run_cli(
        &link,
        &[
            "profile",
            "add",
            "--name",
            "wsl",
            "--kind",
            "command",
            "--command",
            "wsl.exe ~",
        ],
    );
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
    assert!(out.contains("cmd.exe"), "{out}");
    let (code, _, _) = run_cli(&link, &["profile", "show", "ghost"]);
    assert_eq!(code, 2);

    // set keeps comments; empty value removes
    let (code, _, err) = run_cli(&link, &["profile", "set", "dev", "font_size=12"]);
    assert_eq!(code, 0, "{err}");
    let (code, out, _) = run_cli(&link, &["profile", "set", "dev", "theme="]);
    assert_eq!(code, 0, "{out}");
    let loaded = turtle_tty_config::Config::load_from(&guard.config_file()).expect("load");
    assert_eq!(loaded.config.profiles["dev"].font_size, Some(12.0));
    assert_eq!(loaded.config.profiles["dev"].theme, None);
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
    std::fs::write(
        guard.config_file(),
        "[general]
theme = \"Breeze\"
",
    )
    .expect("write");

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
    let loaded = turtle_tty_config::Config::load_from(&guard.config_file()).expect("load");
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
    let (code, out, err) = run_cli(
        &link,
        &["theme", "import", source.to_string_lossy().as_ref()],
    );
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("My Konsole Theme"), "{out}");
    let installed = themes_dir.join("My Konsole Theme.toml");
    assert!(installed.exists(), "theme file installed");
    let library = turtle_tty_theme::ThemeLibrary::load(&themes_dir);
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
