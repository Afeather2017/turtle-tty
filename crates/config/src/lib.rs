//! putty-config — user configuration: profiles, general settings, where the
//! files live, and importers from other terminals.
//!
//! * The structs below are the on-disk schema (`%APPDATA%\putty-rs\config.toml`)
//!   and the contract between the GUI, the CLI and the importers.
//! * [`store::ConfigStore`] edits profiles in place without destroying the
//!   user's comments and formatting (it works on `toml_edit` documents).
//! * [`import_putty_sessions`] and [`import_ssh_config`] fill an in-memory
//!   [`Config`]; the caller saves it.
//!
//! All path helpers honour the `PUTTY_RS_CONFIG_DIR` environment variable
//! (so tests can redirect everything, state included); `PUTTY_RS_STATE_DIR`
//! redirects only [`state_dir`].

mod keys;
pub use keys::{Keys, Shortcut};
pub mod effective;
pub mod putty_import;
pub mod ssh_config;
pub mod store;

pub use effective::{CommandSpec, SshConnectInfo};
pub use putty_import::{import_putty_sessions, ImportReport, PuttyImport};
pub use ssh_config::{import_ssh_config, SshConfigImport};
pub use store::{ConfigStore, ProfileEntry, ProfilePatch, SetOpt};

pub use putty_theme::Theme;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Error type for every fallible operation in this crate.
#[derive(Debug)]
pub enum ConfigError {
    /// Filesystem failure.
    Io(std::io::Error),
    /// The file exists but is not valid TOML, or a value has the wrong type.
    Parse(String),
    /// A profile (or file) does not exist.
    NotFound(String),
    /// A profile with that name already exists.
    Exists(String),
    /// An unknown settings key was addressed.
    UnknownKey(String),
    /// Anything else invalid.
    Invalid(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Io(e) => write!(f, "config I/O error: {e}"),
            ConfigError::Parse(m) => write!(f, "config parse error: {m}"),
            ConfigError::NotFound(name) => write!(f, "not found: {name}"),
            ConfigError::Exists(name) => write!(f, "already exists: {name}"),
            ConfigError::UnknownKey(key) => write!(f, "unknown setting: {key}"),
            ConfigError::Invalid(m) => write!(f, "invalid: {m}"),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConfigError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ConfigError {
    fn from(e: std::io::Error) -> ConfigError {
        ConfigError::Io(e)
    }
}

/// The whole `config.toml`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub general: General,
    pub keys: Keys,
    /// `[profiles.<name>]`, ordered by name.
    pub profiles: BTreeMap<String, Profile>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontQuality {
    #[default]
    ClearType,
    Grayscale,
    Aliased,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RightClick {
    /// Paste the clipboard.
    Paste,
    /// Show the context menu.
    #[default]
    Menu,
}

/// When to ask for confirmation before closing a window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmClose {
    /// Only while the session is still running.
    Running,
    Always,
    #[default]
    Never,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BellMode {
    #[default]
    Sound,
    Visual,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorShapeSetting {
    #[default]
    Block,
    Underline,
    Bar,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SshSettings {
    /// OpenSSH-format known-hosts file; `None` = `~/.ssh/known_hosts`.
    pub known_hosts_file: Option<PathBuf>,
    /// Try keys from an SSH agent (Windows OpenSSH agent, Pageant).
    pub use_agent: bool,
    /// Named pipes to try for an agent, in order.
    pub agent_pipes: Vec<String>,
    pub keepalive_secs: u32,
    pub connect_timeout_secs: u32,
}

impl Default for SshSettings {
    fn default() -> SshSettings {
        SshSettings {
            known_hosts_file: None,
            use_agent: true,
            agent_pipes: vec![
                r"\\.\pipe\openssh-ssh-agent".into(),
                r"\\.\pipe\pageant".into(),
            ],
            keepalive_secs: 30,
            connect_timeout_secs: 10,
        }
    }
}

/// `[general]`. Every field has a default; an empty `[general]` is valid.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    /// Profile opened by a bare `putty-rs` and by "new window".
    pub default_profile: Option<String>,
    /// Theme name; `None` = the built-in default theme.
    pub theme: Option<String>,
    /// Monospace family; `None` = first installed of Cascadia Mono, Consolas, Courier New.
    pub font_family: Option<String>,
    pub bold_font: Option<String>,
    pub italic_font: Option<String>,
    pub bold_italic_font: Option<String>,
    /// Font size in points. Default 11.
    pub font_size: Option<f32>,
    pub font_quality: FontQuality,
    /// Fonts tried in order for characters the main font lacks (CJK, symbols).
    pub fallback_fonts: Vec<String>,
    /// Extra line spacing as a factor of the font height. Default 1.0.
    pub line_spacing: f32,
    /// Blank margin around the text area, in pixels at 96 dpi. Default 6.
    pub pad_x: u8,
    pub pad_y: u8,
    /// Lines kept in scrollback per window. Default 10000.
    pub scrollback_lines: usize,
    /// Copy the selection to the clipboard as soon as it is made. Default true.
    pub copy_on_select: bool,
    /// Permit terminal applications to retrieve clipboard text via OSC 52.
    pub allow_clipboard_read: bool,
    pub right_click: RightClick,
    pub confirm_close: ConfirmClose,
    /// Blink the cursor (when the application asks for a blinking cursor). Default true.
    pub cursor_blink: bool,
    /// Force a cursor shape; `None` follows the application (DECSCUSR).
    pub cursor: Option<CursorShapeSetting>,
    pub bell: BellMode,
    /// Jump to the bottom when a key is pressed. Default true.
    pub scroll_on_keystroke: bool,
    /// Jump to the bottom on new output while scrolled back. Default false.
    pub scroll_on_output: bool,
    /// Lines per mouse-wheel notch. Default 3.
    pub mouse_wheel_lines: u32,
    /// Send arrow keys for the wheel over full-screen apps that do not use the
    /// mouse themselves. Default true.
    pub alt_screen_scroll: bool,
    /// Use `PSEUDOCONSOLE_WIN32_INPUT_MODE` for local shells when the OS supports it. Default true.
    pub win32_input_mode: bool,
    /// Shell for `kind = "local"` profiles without `shell`; `None` = first of pwsh, powershell, cmd.
    pub default_shell: Option<String>,
    /// Initial window size in cells. Defaults 120 x 36.
    pub window_cols: u16,
    pub window_rows: u16,
    pub ssh: SshSettings,
}

impl Default for General {
    fn default() -> General {
        General {
            default_profile: None,
            theme: None,
            font_family: None,
            bold_font: None,
            italic_font: None,
            bold_italic_font: None,
            font_size: None,
            font_quality: FontQuality::ClearType,
            fallback_fonts: Vec::new(),
            line_spacing: 1.0,
            pad_x: 6,
            pad_y: 6,
            scrollback_lines: 10_000,
            copy_on_select: true,
            allow_clipboard_read: false,
            right_click: RightClick::Menu,
            confirm_close: ConfirmClose::Never,
            cursor_blink: true,
            cursor: None,
            bell: BellMode::Sound,
            scroll_on_keystroke: true,
            scroll_on_output: false,
            mouse_wheel_lines: 3,
            alt_screen_scroll: true,
            win32_input_mode: true,
            default_shell: None,
            window_cols: 120,
            window_rows: 36,
            ssh: SshSettings::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileKind {
    #[default]
    Ssh,
    /// A local shell in a ConPTY.
    Local,
    /// An arbitrary local command in a ConPTY (e.g. `wsl.exe`, `ssh.exe`).
    Command,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
    /// Try agent, then key, then password / keyboard-interactive.
    #[default]
    Auto,
    Agent,
    Key,
    Password,
    KeyboardInteractive,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostKeyPolicy {
    /// Ask on first contact, remember the answer, refuse on change.
    #[default]
    Tofu,
    /// Refuse unknown hosts.
    Strict,
    /// Silently trust and remember unknown hosts, refuse on change.
    AcceptNew,
}

/// `[profiles.<name>]`. Fields that do not apply to `kind` are ignored.
///
/// ```toml
/// [profiles.dev]
/// host = "192.168.2.97"
/// user = "root"
///
/// [profiles.wsl]
/// kind = "command"
/// command = "wsl.exe ~"
/// ```
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub kind: ProfileKind,
    // ---- ssh ----
    pub host: Option<String>,
    pub port: Option<u16>,
    pub user: Option<String>,
    /// Private key file (OpenSSH, PEM or PuTTY `.ppk`).
    pub identity: Option<PathBuf>,
    pub auth: Option<AuthKind>,
    /// Connect through another profile (`ProxyJump`).
    pub jump: Option<String>,
    /// SSH exec request with a PTY, in place of the login shell.
    pub remote_command: Option<String>,
    pub host_key_policy: Option<HostKeyPolicy>,
    pub keepalive_secs: Option<u32>,
    pub use_agent: Option<bool>,
    /// `TERM` requested for the remote pty. Default `xterm-256color`.
    pub term: Option<String>,
    /// Environment variables to request from the server (`SendEnv`).
    pub env: BTreeMap<String, String>,
    // ---- local ----
    /// Shell to start; `None` = `general.default_shell`, else auto-detect.
    pub shell: Option<String>,
    pub cwd: Option<PathBuf>,
    // ---- command ----
    /// Command line run through `cmd.exe /c`-style parsing (first token = program).
    pub command: Option<String>,
    // ---- appearance overrides ----
    pub theme: Option<String>,
    pub font_family: Option<String>,
    pub font_size: Option<f32>,
    /// Character encoding of the remote. `utf-8` (default), `gbk`, `gb18030`,
    /// `big5`, `shift_jis`, `latin1`, `windows-1252`, ...
    pub encoding: Option<String>,
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var(var).ok().and_then(|v| {
        let v = v.trim().to_string();
        (!v.is_empty()).then_some(PathBuf::from(v))
    })
}

/// The configuration root: `$PUTTY_RS_CONFIG_DIR`, else `%APPDATA%\putty-rs`.
pub fn config_dir() -> PathBuf {
    if let Some(dir) = env_dir("PUTTY_RS_CONFIG_DIR") {
        return dir;
    }
    let base = env_dir("APPDATA").unwrap_or_else(|| {
        env_dir("USERPROFILE")
            .map(|h| h.join("AppData").join("Roaming"))
            .unwrap_or_else(|| PathBuf::from("."))
    });
    base.join("putty-rs")
}

/// The main configuration file: `config_dir()\config.toml`.
pub fn config_file() -> PathBuf {
    config_dir().join("config.toml")
}

/// Themes the user installed: `config_dir()\themes`.
pub fn themes_dir() -> PathBuf {
    config_dir().join("themes")
}

/// Mutable state (window positions, host-key cache, …):
/// `$PUTTY_RS_STATE_DIR`, else `$PUTTY_RS_CONFIG_DIR` when that is set
/// (so tests stay isolated), else `%LOCALAPPDATA%\putty-rs`.
pub fn state_dir() -> PathBuf {
    if let Some(dir) = env_dir("PUTTY_RS_STATE_DIR") {
        return dir;
    }
    if let Some(dir) = env_dir("PUTTY_RS_CONFIG_DIR") {
        return dir;
    }
    let base = env_dir("LOCALAPPDATA").unwrap_or_else(|| {
        env_dir("USERPROFILE")
            .map(|h| h.join("AppData").join("Local"))
            .unwrap_or_else(|| PathBuf::from("."))
    });
    base.join("putty-rs")
}

// ---------------------------------------------------------------------------
// Load / save
// ---------------------------------------------------------------------------

/// A configuration plus the non-fatal problems found while loading it
/// (unknown keys in the file, which are warnings, not errors).
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedConfig {
    pub config: Config,
    /// `unknown key "general.bogus"` style messages.
    pub warnings: Vec<String>,
}

impl std::ops::Deref for LoadedConfig {
    type Target = Config;
    fn deref(&self) -> &Config {
        &self.config
    }
}

impl Config {
    /// Loads a configuration file. A missing file is not an error (fresh
    /// install): the default configuration is returned. Unknown keys are
    /// reported as warnings in [`LoadedConfig::warnings`].
    pub fn load_from(path: &Path) -> Result<LoadedConfig, ConfigError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(LoadedConfig { config: Config::default(), warnings: Vec::new() })
            }
            Err(e) => return Err(ConfigError::Io(e)),
        };
        let raw: toml::Table = text
            .parse()
            .map_err(|e| ConfigError::Parse(format!("{}: {e}", path.display())))?;
        let config: Config = toml::from_str(&text)
            .map_err(|e| ConfigError::Parse(format!("{}: {e}", path.display())))?;
        let warnings = collect_unknown_keys(&raw);
        Ok(LoadedConfig { config, warnings })
    }

    /// Loads from [`config_file`].
    pub fn load() -> Result<LoadedConfig, ConfigError> {
        Config::load_from(&config_file())
    }

    /// Writes the configuration atomically: the new content goes to a temp
    /// file in the same directory, which is then renamed over the target.
    /// The parent directory is created if needed.
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        write_atomic(
            path,
            &toml::to_string_pretty(self)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?,
        )
    }

    /// Saves to [`config_file`].
    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&config_file())
    }
}

/// Writes `text` to `path` via a temp file in the same directory plus a
/// rename (atomic for same-directory renames).
pub(crate) fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let mut text = text.to_string();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.toml".to_string());
    let tmp = path.with_file_name(format!(".{file_name}.tmp-{}", std::process::id()));
    let result = (|| {
        std::fs::write(&tmp, text)?;
        // Renaming over an existing file works on Windows (std's fs::rename
        // uses MoveFileEx with REPLACE_EXISTING).
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        // Best effort: do not leave temp files behind.
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

// ---------------------------------------------------------------------------
// Unknown-key detection
// ---------------------------------------------------------------------------

/// Known top-level keys of `config.toml`.
pub(crate) const KNOWN_TOP: &[&str] = &["general", "keys", "profiles"];
/// Known keys of `[general]`.
pub(crate) const KNOWN_GENERAL: &[&str] = &[
    "default_profile", "theme", "font_family", "bold_font", "italic_font", "bold_italic_font",
    "font_size", "font_quality", "fallback_fonts", "line_spacing", "pad_x", "pad_y",
    "scrollback_lines", "copy_on_select", "allow_clipboard_read", "right_click", "confirm_close", "cursor_blink",
    "cursor", "bell", "scroll_on_keystroke", "scroll_on_output", "mouse_wheel_lines",
    "alt_screen_scroll", "win32_input_mode", "default_shell", "window_cols", "window_rows", "ssh",
];
/// Known keys of `[general.ssh]`.
pub(crate) const KNOWN_SSH: &[&str] =
    &["known_hosts_file", "use_agent", "agent_pipes", "keepalive_secs", "connect_timeout_secs"];
/// Known keys of `[profiles.<name>]`.
pub(crate) const KNOWN_PROFILE: &[&str] = &[
    "kind", "host", "port", "user", "identity", "auth", "jump", "host_key_policy",
    "keepalive_secs", "use_agent", "term", "env", "remote_command", "shell", "cwd", "command",
    "theme", "font_family", "font_size", "encoding",
];

fn unknown_in(table: &toml::Table, known: &[&str], prefix: &str, warnings: &mut Vec<String>) {
    for key in table.keys() {
        if !known.contains(&key.as_str()) {
            warnings.push(format!("unknown key \"{prefix}{key}\""));
        }
    }
}

/// Walks a parsed `config.toml` and reports keys this schema does not know.
fn collect_unknown_keys(raw: &toml::Table) -> Vec<String> {
    let mut warnings = Vec::new();
    unknown_in(raw, KNOWN_TOP, "", &mut warnings);
    if let Some(toml::Value::Table(general)) = raw.get("general") {
        unknown_in(general, KNOWN_GENERAL, "general.", &mut warnings);
        if let Some(toml::Value::Table(ssh)) = general.get("ssh") {
            unknown_in(ssh, KNOWN_SSH, "general.ssh.", &mut warnings);
        }
    }
    if let Some(toml::Value::Table(profiles)) = raw.get("profiles") {
        for (name, value) in profiles {
            if let toml::Value::Table(profile) = value {
                unknown_in(profile, KNOWN_PROFILE, &format!("profiles.{name}."), &mut warnings);
            }
        }
    }
    warnings
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

/// One problem found by [`Config::validate`]. `path` is the dotted location
/// (e.g. `profiles.dev.port`), `message` the human-readable problem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigIssue {
    pub path: String,
    pub message: String,
}

impl fmt::Display for ConfigIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

impl Config {
    /// Checks the structural invariants the GUI and CLI rely on: the default
    /// profile exists, jump targets exist and form no cycle, SSH profiles
    /// have a host, ports are in 1..=65535, font sizes are positive and
    /// theme names are non-empty.
    pub fn validate(&self) -> Vec<ConfigIssue> {
        let mut issues = Vec::new();

        if let Some(default) = &self.general.default_profile {
            if default.trim().is_empty() {
                issues.push(ConfigIssue {
                    path: "general.default_profile".into(),
                    message: "default profile name is empty".into(),
                });
            } else if !self.profiles.contains_key(default) {
                issues.push(ConfigIssue {
                    path: "general.default_profile".into(),
                    message: format!("default profile \"{default}\" does not exist"),
                });
            }
        }
        if let Some(theme) = &self.general.theme {
            if theme.trim().is_empty() {
                issues.push(ConfigIssue {
                    path: "general.theme".into(),
                    message: "theme name is empty".into(),
                });
            }
        }
        if let Some(size) = self.general.font_size {
            if !(size > 0.0) {
                issues.push(ConfigIssue {
                    path: "general.font_size".into(),
                    message: format!("font size must be > 0, got {size}"),
                });
            }
        }

        for (name, profile) in &self.profiles {
            let path = format!("profiles.{name}");
            if name.trim().is_empty() {
                issues.push(ConfigIssue { path: path.clone(), message: "profile name is empty".into() });
            }
            if profile.kind == ProfileKind::Ssh {
                let host = profile.host.as_deref().map(str::trim).unwrap_or("");
                if host.is_empty() {
                    issues.push(ConfigIssue {
                        path: format!("{path}.host"),
                        message: "ssh profile has no host".into(),
                    });
                }
            }
            if let Some(port) = profile.port {
                if port == 0 {
                    issues.push(ConfigIssue {
                        path: format!("{path}.port"),
                        message: "port must be 1..=65535".into(),
                    });
                }
            }
            if let Some(jump) = &profile.jump {
                if jump.trim().is_empty() {
                    issues.push(ConfigIssue {
                        path: format!("{path}.jump"),
                        message: "jump profile name is empty".into(),
                    });
                } else if !self.profiles.contains_key(jump) {
                    issues.push(ConfigIssue {
                        path: format!("{path}.jump"),
                        message: format!("jump profile \"{jump}\" does not exist"),
                    });
                }
            }
            if let Some(size) = profile.font_size {
                if !(size > 0.0) {
                    issues.push(ConfigIssue {
                        path: format!("{path}.font_size"),
                        message: format!("font size must be > 0, got {size}"),
                    });
                }
            }
            if let Some(theme) = &profile.theme {
                if theme.trim().is_empty() {
                    issues.push(ConfigIssue {
                        path: format!("{path}.theme"),
                        message: "theme name is empty".into(),
                    });
                }
            }
        }

        // Jump cycles: iterative DFS over the jump graph. A node found on
        // the current stack means a cycle; it is reported once, from the
        // node where the loop closes.
        const WHITE: u8 = 0;
        const GREY: u8 = 1;
        let mut colour: BTreeMap<&str, u8> =
            self.profiles.keys().map(|k| (k.as_str(), WHITE)).collect();
        let mut stack: Vec<&str> = Vec::new();
        for name in self.profiles.keys() {
            if colour.get(name.as_str()).copied() != Some(WHITE) {
                continue;
            }
            let mut current = Some(name.as_str());
            while let Some(node) = current {
                match colour.get(node).copied() {
                    Some(GREY) => {
                        let start = stack.iter().position(|n| *n == node).unwrap_or(0);
                        let cycle: Vec<&str> = stack[start..].to_vec();
                        let chain = cycle.join(" -> ");
                        issues.push(ConfigIssue {
                            path: format!("profiles.{node}.jump"),
                            message: format!("jump chain forms a cycle: {chain} -> {node}"),
                        });
                        current = None;
                    }
                    Some(WHITE) => {
                        colour.insert(node, GREY);
                        stack.push(node);
                        current = self
                            .profiles
                            .get(node)
                            .and_then(|p| p.jump.as_deref())
                            .filter(|j| self.profiles.contains_key(*j));
                    }
                    _ => current = None, // already explored
                }
            }
            while let Some(top) = stack.pop() {
                colour.insert(top, 2); // BLACK
            }
        }

        issues
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("putty-config-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn paths_follow_the_env_override() {
        // Isolate these overrides from other tests and the caller's environment.
        const CHILD: &str = "PUTTY_RS_TEST_PATHS_CHILD";
        if let Some(root) = std::env::var_os(CHILD) {
            let dir = PathBuf::from(root);
            assert_eq!(config_dir(), dir);
            assert_eq!(config_file(), dir.join("config.toml"));
            assert_eq!(themes_dir(), dir.join("themes"));
            assert_eq!(state_dir(), dir);
            std::env::set_var("PUTTY_RS_STATE_DIR", dir.join("state"));
            assert_eq!(state_dir(), dir.join("state"));
            return;
        }
        let dir = temp_dir("paths");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::paths_follow_the_env_override"])
            .env(CHILD, &dir)
            .env("PUTTY_RS_CONFIG_DIR", &dir)
            .env_remove("PUTTY_RS_STATE_DIR")
            .output()
            .unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert!(status.status.success(), "{status:?}");
    }

    #[test]
    fn missing_file_yields_default() {
        let dir = temp_dir("missing");
        let path = dir.join("nope.toml");
        let loaded = Config::load_from(&path).expect("missing file is not an error");
        assert_eq!(loaded.config, Config::default());
        assert!(loaded.warnings.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_then_load_roundtrip_with_every_field_set() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("config.toml");

        let mut config = Config::default();
        config.general.default_profile = Some("web".into());
        config.general.theme = Some("Dracula".into());
        config.general.font_family = Some("Cascadia Mono".into());
        config.general.bold_font = Some("Cascadia Mono Bold".into());
        config.general.italic_font = Some("Cascadia Mono Italic".into());
        config.general.bold_italic_font = Some("Cascadia Mono BI".into());
        config.general.font_size = Some(12.5);
        config.general.font_quality = FontQuality::Grayscale;
        config.general.fallback_fonts = vec!["SimSun".into(), "Consolas".into()];
        config.general.line_spacing = 1.25;
        config.general.pad_x = 3;
        config.general.pad_y = 4;
        config.general.scrollback_lines = 500;
        config.general.copy_on_select = false;
        config.general.right_click = RightClick::Menu;
        config.general.confirm_close = ConfirmClose::Always;
        config.general.cursor_blink = false;
        config.general.cursor = Some(CursorShapeSetting::Bar);
        config.general.bell = BellMode::Visual;
        config.general.scroll_on_keystroke = false;
        config.general.scroll_on_output = true;
        config.general.mouse_wheel_lines = 7;
        config.general.alt_screen_scroll = false;
        config.general.win32_input_mode = false;
        config.general.default_shell = Some(r"C:\Windows\System32\cmd.exe".into());
        config.general.window_cols = 80;
        config.general.window_rows = 25;
        config.general.ssh.known_hosts_file = Some(PathBuf::from("kh"));
        config.general.ssh.use_agent = false;
        config.general.ssh.agent_pipes = vec!["pipe1".into()];
        config.general.ssh.keepalive_secs = 11;
        config.general.ssh.connect_timeout_secs = 12;

        let mut env = BTreeMap::new();
        env.insert("LANG".to_string(), "de_DE.UTF-8".to_string());
        config.profiles.insert(
            "web".into(),
            Profile {
                kind: ProfileKind::Ssh,
                host: Some("example.com".into()),
                port: Some(2222),
                user: Some("adm".into()),
                identity: Some(PathBuf::from(r"C:\keys\id_ed25519.ppk")),
                auth: Some(AuthKind::Key),
                jump: Some("bastion".into()),
                host_key_policy: Some(HostKeyPolicy::AcceptNew),
                keepalive_secs: Some(15),
                use_agent: Some(false),
                term: Some("xterm".into()),
                env,
                remote_command: Some("uname -a".into()),
                shell: None,
                cwd: None,
                command: None,
                theme: Some("Dracula".into()),
                font_family: Some("Consolas".into()),
                font_size: Some(10.0),
                encoding: Some("gbk".into()),
            },
        );
        config.profiles.insert(
            "bastion".into(),
            Profile { kind: ProfileKind::Ssh, host: Some("bastion.example.com".into()), port: Some(22), ..Profile::default() },
        );
        config.profiles.insert(
            "local".into(),
            Profile {
                kind: ProfileKind::Local,
                shell: Some(r"C:\Program Files\Git\bin\bash.exe".into()),
                cwd: Some(PathBuf::from(r"E:\tmp")),
                ..Profile::default()
            },
        );
        config.profiles.insert(
            "wsl".into(),
            Profile { kind: ProfileKind::Command, command: Some("wsl.exe ~".into()), ..Profile::default() },
        );

        config.save_to(&path).expect("save");
        let loaded = Config::load_from(&path).expect("load");
        assert_eq!(loaded.config, config);
        assert!(loaded.warnings.is_empty());

        // Default (all-None) config also round-trips.
        let path2 = dir.join("default.toml");
        Config::default().save_to(&path2).expect("save");
        let loaded2 = Config::load_from(&path2).expect("load");
        assert_eq!(loaded2.config, Config::default());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unknown_keys_become_warnings_not_errors() {
        let dir = temp_dir("unknown");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "\
[general]
theme = \"Dracula\"
bogus_setting = 1

[general.ssh]
use_agent = true
wat = false

[profiles.dev]
host = \"h\"
colur = \"red\"
",
        )
        .expect("write");
        let loaded = Config::load_from(&path).expect("load");
        assert_eq!(loaded.config.general.theme, Some("Dracula".into()));
        assert_eq!(loaded.warnings.len(), 3, "{:?}", loaded.warnings);
        assert!(loaded.warnings.iter().any(|w| w.contains("general.bogus_setting")));
        assert!(loaded.warnings.iter().any(|w| w.contains("general.ssh.wat")));
        assert!(loaded.warnings.iter().any(|w| w.contains("profiles.dev.colur")));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn broken_toml_is_a_parse_error() {
        let dir = temp_dir("broken");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[general\ntheme === 3").expect("write");
        let err = Config::load_from(&path).unwrap_err();
        assert!(matches!(err, ConfigError::Parse(_)));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_is_atomic_and_replaces_existing() {
        let dir = temp_dir("atomic");
        let path = dir.join("config.toml");
        let mut config = Config::default();
        config.general.theme = Some("one".into());
        config.save_to(&path).expect("first save");
        config.general.theme = Some("two".into());
        config.save_to(&path).expect("second save");
        let loaded = Config::load_from(&path).expect("load");
        assert_eq!(loaded.config.general.theme, Some("two".into()));
        // No temp files left behind.
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .expect("readdir")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left behind: {leftovers:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn validate_reports_structural_problems() {
        let mut config = Config::default();
        config.general.default_profile = Some("ghost".into());
        config.general.font_size = Some(0.0);
        config.general.theme = Some("  ".into());
        config.profiles.insert(
            "nossh".into(),
            Profile { kind: ProfileKind::Ssh, host: None, port: Some(0), ..Profile::default() },
        );
        config.profiles.insert("a".into(), Profile { jump: Some("b".into()), ..Profile::default() });
        config.profiles.insert("b".into(), Profile { jump: Some("a".into()), ..Profile::default() });
        config.profiles.insert("self".into(), Profile { jump: Some("self".into()), ..Profile::default() });
        config.profiles.insert(
            "emptytheme".into(),
            Profile { theme: Some("".into()), font_size: Some(-2.0), ..Profile::default() },
        );

        let issues = config.validate();
        let text: Vec<String> = issues.iter().map(|i| i.to_string()).collect();
        assert!(issues.iter().any(|i| i.path == "general.default_profile"), "{text:?}");
        assert!(issues.iter().any(|i| i.path == "general.font_size"), "{text:?}");
        assert!(issues.iter().any(|i| i.path == "general.theme"), "{text:?}");
        assert!(issues.iter().any(|i| i.path == "profiles.nossh.host"), "{text:?}");
        assert!(issues.iter().any(|i| i.path == "profiles.nossh.port"), "{text:?}");
        // a -> b -> a and self -> self: two cycles.
        let cycles = issues.iter().filter(|i| i.message.contains("cycle")).count();
        assert_eq!(cycles, 2, "cycles: {text:?}");
        // Jump targets exist here, so no jump issue says "does not exist"
        // (the default_profile issue legitimately does).
        assert!(
            !issues.iter().any(|i| i.path.ends_with(".jump") && i.message.contains("does not exist")),
            "{text:?}"
        );
        assert!(issues.iter().any(|i| i.path == "profiles.emptytheme.font_size"), "{text:?}");
        assert!(issues.iter().any(|i| i.path == "profiles.emptytheme.theme"), "{text:?}");

        let clean = Config::default();
        assert!(clean.validate().is_empty());
    }
}
