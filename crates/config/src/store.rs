//! [`ConfigStore`] — profile editing that preserves the user's comments and
//! formatting by operating on `toml_edit` documents instead of reserializing
//! the whole file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, Table};

use crate::{write_atomic, Config, ConfigError, General, Profile, ProfileKind, KNOWN_GENERAL, KNOWN_SSH};

/// Tri-state patch value: leave the field alone, set it, or remove the key
/// entirely (which restores the schema default / `None`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetOpt<T> {
    Keep,
    Set(T),
    Unset,
}

impl<T> Default for SetOpt<T> {
    fn default() -> SetOpt<T> {
        SetOpt::Keep
    }
}

impl<T> From<T> for SetOpt<T> {
    fn from(v: T) -> SetOpt<T> {
        SetOpt::Set(v)
    }
}

impl<T> SetOpt<T> {
    /// True when the patch wants to change or remove the field.
    pub fn is_change(&self) -> bool {
        !matches!(self, SetOpt::Keep)
    }
}

/// A partial [`Profile`] update for [`ConfigStore::update_profile`]. Every
/// field is tri-state: unset by default (`Keep`), or `Set`/`Unset`.
/// `kind` is a plain `Option` (a profile always has a kind; `None` keeps it).
///
/// ```no_run
/// # use putty_config::{ProfilePatch, SetOpt};
/// let patch = ProfilePatch {
///     port: SetOpt::Set(2222),
///     user: SetOpt::Unset,
///     ..ProfilePatch::default()
/// };
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProfilePatch {
    pub kind: Option<ProfileKind>,
    pub host: SetOpt<String>,
    pub port: SetOpt<u16>,
    pub user: SetOpt<String>,
    pub identity: SetOpt<PathBuf>,
    pub auth: SetOpt<crate::AuthKind>,
    pub jump: SetOpt<String>,
    pub host_key_policy: SetOpt<crate::HostKeyPolicy>,
    pub keepalive_secs: SetOpt<u32>,
    pub use_agent: SetOpt<bool>,
    pub term: SetOpt<String>,
    pub env: SetOpt<BTreeMap<String, String>>,
    pub shell: SetOpt<String>,
    pub cwd: SetOpt<PathBuf>,
    pub command: SetOpt<String>,
    pub remote_command: SetOpt<String>,
    pub theme: SetOpt<String>,
    pub font_family: SetOpt<String>,
    pub font_size: SetOpt<f32>,
    pub encoding: SetOpt<String>,
}

/// One row of [`ConfigStore::list_profiles`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileEntry {
    pub name: String,
    pub kind: ProfileKind,
    pub host: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    /// `general.default_profile == name`.
    pub is_default: bool,
}

/// Edits `config.toml` in place. Every method reads the file as a
/// [`DocumentMut`], applies the change and writes it back atomically, so
/// comments, key order and formatting of untouched parts survive.
pub struct ConfigStore;

impl ConfigStore {
    /// Adds `profile` under `name`. Fails if the name is taken.
    pub fn add_profile(path: &Path, name: &str, profile: &Profile) -> Result<(), ConfigError> {
        validate_name(name)?;
        let (mut doc, _existed) = open_document(path)?;
        let profiles = profiles_table_mut(&mut doc)?;
        if profiles.contains_key(name) {
            return Err(ConfigError::Exists(name.to_string()));
        }
        let table = profile_to_table(profile)?;
        profiles.insert(name, Item::Table(table));
        save_document(path, &doc)
    }

    /// Applies `patch` to the profile `name`. Fields left as
    /// [`SetOpt::Keep`] are not touched; [`SetOpt::Unset`] removes the key.
    /// Fails if the profile does not exist.
    pub fn update_profile(path: &Path, name: &str, patch: &ProfilePatch) -> Result<(), ConfigError> {
        let (mut doc, _existed) = open_document(path)?;
        let profiles = profiles_table_mut(&mut doc)?;
        let Some(Item::Table(table)) = profiles.get_mut(name) else {
            return Err(ConfigError::NotFound(format!("profile \"{name}\"")));
        };
        apply_patch(table, patch)?;
        save_document(path, &doc)
    }

    /// Removes the profile `name` (and its table, comments included).
    pub fn remove_profile(path: &Path, name: &str) -> Result<(), ConfigError> {
        let (mut doc, _existed) = open_document(path)?;
        let profiles = profiles_table_mut(&mut doc)?;
        if profiles.remove(name).is_none() {
            return Err(ConfigError::NotFound(format!("profile \"{name}\"")));
        }
        save_document(path, &doc)
    }

    /// Renames a profile, keeping its position in the file. Fails if `old`
    /// is missing or `new` is taken.
    pub fn rename_profile(path: &Path, old: &str, new: &str) -> Result<(), ConfigError> {
        validate_name(new)?;
        let (mut doc, _existed) = open_document(path)?;
        let profiles = profiles_table_mut(&mut doc)?;
        // Check the source first: a missing `old` is the more useful error.
        let Some(item) = profiles.remove(old) else {
            return Err(ConfigError::NotFound(format!("profile \"{old}\"")));
        };
        if profiles.contains_key(new) {
            // Restore the old entry before failing so the file is not
            // mutated at all.
            profiles.insert(old, item);
            return Err(ConfigError::Exists(new.to_string()));
        }
        // The item carries its own `position`, so it stays where it was.
        profiles.insert(new, item);
        save_document(path, &doc)
    }

    /// Lists the profiles, ordered by name, with the default flag resolved
    /// against `general.default_profile`. A missing file yields an empty
    /// list.
    pub fn list_profiles(path: &Path) -> Result<Vec<ProfileEntry>, ConfigError> {
        let config = match Config::load_from(path) {
            Ok(loaded) => loaded.config,
            Err(ConfigError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(e),
        };
        let default = config.general.default_profile.as_deref();
        Ok(config
            .profiles
            .iter()
            .map(|(name, profile)| ProfileEntry {
                name: name.clone(),
                kind: profile.kind,
                host: profile.host.clone(),
                user: profile.user.clone(),
                port: profile.port,
                is_default: default == Some(name.as_str()),
            })
            .collect())
    }

    /// Mutates `[general]` in place. The closure receives the deserialized
    /// [`General`]; afterwards the changed struct is merged back into the
    /// existing `[general]` table key by key, so lines whose value did not
    /// change keep their exact formatting and comments (only changed lines
    /// are rewritten).
    pub fn set_general(path: &Path, f: impl FnOnce(&mut General)) -> Result<(), ConfigError> {
        let (mut doc, _existed) = open_document(path)?;
        let config: Config = toml::from_str(&doc.to_string())
            .map_err(|e| ConfigError::Parse(format!("{}: {e}", path.display())))?;
        let mut general = config.general;
        f(&mut general);

        let new_table = general_to_table(&general)?;
        let root = doc.as_table_mut();
        if !root.contains_key("general") {
            root.insert("general", Item::Table(new_table));
        } else {
            match root.get_mut("general") {
                Some(Item::Table(old)) => merge_table(old, new_table),
                Some(_) => return Err(ConfigError::Invalid("[general] is not a table".into())),
                None => unreachable!("contains_key said present"),
            }
        }
        save_document(path, &doc)
    }

    /// Sets one `[general]` setting by dotted key (`"theme"`,
    /// `"ssh.keepalive_secs"`). The `value` string is parsed according to
    /// the setting's type: booleans, integers, floats, comma-separated
    /// lists, and everything else as a string (enum values included:
    /// `"grayscale"`, `"menu"`, `"bar"`, …).
    pub fn set_general_value(path: &Path, key: &str, value: &str) -> Result<(), ConfigError> {
        let (mut doc, _existed) = open_document(path)?;
        let parts: Vec<&str> = key.split('.').map(str::trim).filter(|p| !p.is_empty()).collect();
        let (kind, path_len) = match parts.as_slice() {
            [name] => (value_kind(name)?, 1),
            ["ssh", name] => (ssh_value_kind(name)?, 2),
            _ => {
                return Err(ConfigError::UnknownKey(format!(
                    "{key} (expected a [general] key, optionally \"ssh.<key>\")"
                )))
            }
        };
        let root = doc.as_table_mut();
        let general = get_or_insert_table(root, "general")?;
        let table = if path_len == 2 {
            get_or_insert_table(general, "ssh")?
        } else {
            general
        };
        table.insert(parts[parts.len() - 1], parse_typed_value(value, kind)?);
        save_document(path, &doc)
    }
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

fn validate_name(name: &str) -> Result<(), ConfigError> {
    if name.trim().is_empty() {
        return Err(ConfigError::Invalid("profile name must not be empty".into()));
    }
    Ok(())
}

/// Reads the file as an editable document; a missing file yields a fresh
/// document (with a header comment) so creation just works.
fn open_document(path: &Path) -> Result<(DocumentMut, bool), ConfigError> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let doc: DocumentMut =
                text.parse().map_err(|e| ConfigError::Parse(format!("{}: {e}", path.display())))?;
            Ok((doc, true))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut doc = DocumentMut::new();
            doc.as_table_mut().decor_mut().set_prefix("# putty-rs configuration\n");
            Ok((doc, false))
        }
        Err(e) => Err(ConfigError::Io(e)),
    }
}

fn save_document(path: &Path, doc: &DocumentMut) -> Result<(), ConfigError> {
    write_atomic(path, &doc.to_string()).map_err(ConfigError::Io)
}

/// Gets (or creates) the root `profiles` table. A freshly created table is
/// marked *implicit*, so a new file renders `[profiles.dev]` directly and
/// never a dangling `[profiles]` header before the first profile.
fn profiles_table_mut(doc: &mut DocumentMut) -> Result<&mut Table, ConfigError> {
    let root = doc.as_table_mut();
    if !root.contains_key("profiles") {
        let mut table = toml_edit::Table::new();
        table.set_implicit(true);
        root.insert("profiles", Item::Table(table));
    }
    match root.get_mut("profiles") {
        Some(Item::Table(t)) => Ok(t),
        Some(_) => Err(ConfigError::Invalid("[profiles] is not a table".into())),
        None => unreachable!("just inserted"),
    }
}

fn get_or_insert_table<'a>(parent: &'a mut Table, key: &str) -> Result<&'a mut Table, ConfigError> {
    if !parent.contains_key(key) {
        parent.insert(key, toml_edit::table());
    }
    match parent.get_mut(key) {
        Some(Item::Table(t)) => Ok(t),
        Some(_) => Err(ConfigError::Invalid(format!("[{key}] is not a table"))),
        None => unreachable!("just inserted"),
    }
}

/// Serializes a [`Profile`] into a table that can be nested under
/// `[profiles.<name>]`. `None` fields are omitted (so the file stays
/// readable and defaults keep applying).
fn profile_to_table(profile: &Profile) -> Result<Table, ConfigError> {
    let doc = toml_edit::ser::to_document(profile)
        .map_err(|e| ConfigError::Invalid(format!("cannot serialize profile: {e}")))?;
    Ok(doc.into_table())
}

fn general_to_table(general: &General) -> Result<Table, ConfigError> {
    let doc = toml_edit::ser::to_document(general)
        .map_err(|e| ConfigError::Invalid(format!("cannot serialize general: {e}")))?;
    Ok(doc.into_table())
}

/// True when two items encode to the same TOML value (comments and
/// formatting ignored). Encoding into a scratch document and re-parsing
/// gives a decoration-free comparison.
fn content_equal(a: &Item, b: &Item) -> bool {
    let encode = |key: &str, item: &Item| -> Option<toml::Table> {
        let mut doc = DocumentMut::new();
        doc.as_table_mut().insert(key, item.clone());
        doc.to_string().parse::<toml::Table>().ok()
    };
    match (encode("k", a), encode("k", b)) {
        (Some(x), Some(y)) => x.get("k") == y.get("k"),
        _ => false,
    }
}

/// Updates `old` so it carries the same values as `new`, rewriting only
/// lines whose value actually changed.
fn merge_table(old: &mut Table, new: Table) {
    let mut new_keys: Vec<String> = Vec::new();
    for (key, new_item) in new.iter() {
        new_keys.push(key.to_string());
        let unchanged = old.get(key).map(|old_item| content_equal(old_item, new_item)).unwrap_or(false);
        if !unchanged {
            // `insert` on an existing key keeps the key (and its decor);
            // only the value is replaced.
            old.insert(key, new_item.clone());
        }
    }
    // Keys the new General no longer has (an Option that became None).
    let gone: Vec<String> = old
        .iter()
        .map(|(k, _)| k.to_string())
        .filter(|k| !new_keys.iter().any(|nk| nk == k))
        .collect();
    for key in gone {
        old.remove(&key);
    }
}

fn apply_patch(table: &mut Table, patch: &ProfilePatch) -> Result<(), ConfigError> {
    if let Some(kind) = patch.kind {
        table.insert("kind", toml_edit::value(kind_name(kind)));
    }
    macro_rules! opt_str {
        ($field:ident, $key:literal) => {
            match &patch.$field {
                SetOpt::Keep => {}
                SetOpt::Set(v) => {
                    table.insert($key, toml_edit::value(v.as_str()));
                }
                SetOpt::Unset => {
                    table.remove($key);
                }
            }
        };
    }
    macro_rules! opt_val {
        ($field:ident, $key:literal, $to:expr) => {
            match &patch.$field {
                SetOpt::Keep => {}
                SetOpt::Set(v) => {
                    table.insert($key, toml_edit::value($to(v)));
                }
                SetOpt::Unset => {
                    table.remove($key);
                }
            }
        };
    }
    opt_str!(host, "host");
    opt_val!(port, "port", |v: &u16| *v as i64);
    opt_str!(user, "user");
    opt_val!(identity, "identity", |v: &PathBuf| v.display().to_string());
    match &patch.auth {
        SetOpt::Keep => {}
        SetOpt::Set(v) => {
            table.insert("auth", toml_edit::value(auth_name(*v)));
        }
        SetOpt::Unset => {
            table.remove("auth");
        }
    }
    opt_str!(jump, "jump");
    match &patch.host_key_policy {
        SetOpt::Keep => {}
        SetOpt::Set(v) => {
            table.insert("host_key_policy", toml_edit::value(policy_name(*v)));
        }
        SetOpt::Unset => {
            table.remove("host_key_policy");
        }
    }
    opt_val!(keepalive_secs, "keepalive_secs", |v: &u32| *v as i64);
    opt_val!(use_agent, "use_agent", |v: &bool| *v);
    opt_str!(term, "term");
    match &patch.env {
        SetOpt::Keep => {}
        SetOpt::Set(v) => {
            let doc = toml_edit::ser::to_document(v)
                .map_err(|e| ConfigError::Invalid(format!("cannot serialize env: {e}")))?;
            table.insert("env", Item::Table(doc.into_table()));
        }
        SetOpt::Unset => {
            table.remove("env");
        }
    }
    opt_str!(shell, "shell");
    opt_val!(cwd, "cwd", |v: &PathBuf| v.display().to_string());
    opt_str!(command, "command");
    opt_str!(remote_command, "remote_command");
    opt_str!(theme, "theme");
    opt_str!(font_family, "font_family");
    opt_val!(font_size, "font_size", |v: &f32| *v as f64);
    opt_str!(encoding, "encoding");
    Ok(())
}

fn kind_name(kind: ProfileKind) -> &'static str {
    match kind {
        ProfileKind::Ssh => "ssh",
        ProfileKind::Local => "local",
        ProfileKind::Command => "command",
    }
}

fn auth_name(auth: crate::AuthKind) -> &'static str {
    match auth {
        crate::AuthKind::Auto => "auto",
        crate::AuthKind::Agent => "agent",
        crate::AuthKind::Key => "key",
        crate::AuthKind::Password => "password",
        crate::AuthKind::KeyboardInteractive => "keyboard_interactive",
    }
}

fn policy_name(policy: crate::HostKeyPolicy) -> &'static str {
    match policy {
        crate::HostKeyPolicy::Tofu => "tofu",
        crate::HostKeyPolicy::Strict => "strict",
        crate::HostKeyPolicy::AcceptNew => "accept_new",
    }
}

/// The value type a `[general]` key expects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ValueKind {
    Bool,
    Int,
    Float,
    Str,
    StrList,
}

fn value_kind(key: &str) -> Result<ValueKind, ConfigError> {
    let kind = match key {
        "copy_on_select" | "allow_clipboard_read" | "cursor_blink" | "scroll_on_keystroke" | "scroll_on_output"
        | "alt_screen_scroll" | "win32_input_mode" => ValueKind::Bool,
        "pad_x" | "pad_y" | "scrollback_lines" | "mouse_wheel_lines" | "window_cols"
        | "window_rows" => ValueKind::Int,
        "font_size" | "line_spacing" => ValueKind::Float,
        "fallback_fonts" => ValueKind::StrList,
        "default_profile" | "theme" | "font_family" | "bold_font" | "italic_font"
        | "bold_italic_font" | "default_shell" | "font_quality" | "right_click"
        | "confirm_close" | "cursor" | "bell" => ValueKind::Str,
        other => {
            return Err(ConfigError::UnknownKey(format!(
                "general.{other} (known keys: {KNOWN_GENERAL:?}, or \"ssh.<key>\")"
            )))
        }
    };
    Ok(kind)
}

fn ssh_value_kind(key: &str) -> Result<ValueKind, ConfigError> {
    let kind = match key {
        "use_agent" => ValueKind::Bool,
        "keepalive_secs" | "connect_timeout_secs" => ValueKind::Int,
        "known_hosts_file" => ValueKind::Str,
        "agent_pipes" => ValueKind::StrList,
        other => {
            return Err(ConfigError::UnknownKey(format!(
                "general.ssh.{other} (known keys: {KNOWN_SSH:?})"
            )))
        }
    };
    Ok(kind)
}

/// Parses `value` as the type `kind` says (for [`ConfigStore::set_general_value`]).
fn parse_typed_value(value: &str, kind: ValueKind) -> Result<Item, ConfigError> {
    let item = match kind {
        ValueKind::Bool => match value.trim().to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => toml_edit::value(true),
            "false" | "no" | "off" | "0" => toml_edit::value(false),
            _ => return Err(ConfigError::Invalid(format!("{value:?} is not a boolean"))),
        },
        ValueKind::Int => {
            let n: i64 = value
                .trim()
                .parse()
                .map_err(|_| ConfigError::Invalid(format!("{value:?} is not an integer")))?;
            toml_edit::value(n)
        }
        ValueKind::Float => {
            let f: f32 = value
                .trim()
                .parse()
                .map_err(|_| ConfigError::Invalid(format!("{value:?} is not a number")))?;
            toml_edit::value(f as f64)
        }
        ValueKind::Str => toml_edit::value(value),
        ValueKind::StrList => {
            let items: Vec<String> = value
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let mut array = toml_edit::Array::new();
            for s in items {
                array.push(s);
            }
            Item::Value(toml_edit::Value::Array(array))
        }
    };
    Ok(item)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AuthKind, HostKeyPolicy};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("putty-store-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    const WITH_COMMENTS: &str = "\
# my personal config
# (kept tidy by hand)

[general]
theme = \"Dracula\"   # favourite
default_profile = \"dev\"

[profiles.dev]
# the main dev box
host = \"10.0.0.5\"
port = 22
user = \"root\"

[profiles.old]
host = \"example.org\"
";

    #[test]
    fn add_profile_preserves_comments_and_order() {
        let dir = temp_dir("add");
        let path = dir.join("config.toml");
        std::fs::write(&path, WITH_COMMENTS).expect("write");

        let profile = Profile {
            kind: ProfileKind::Command,
            command: Some("wsl.exe ~".into()),
            ..Profile::default()
        };
        ConfigStore::add_profile(&path, "wsl", &profile).expect("add");
        let text = std::fs::read_to_string(&path).expect("read");
        for expect in [
            "# my personal config",
            "# (kept tidy by hand)",
            "# the main dev box",
            "theme = \"Dracula\"   # favourite",
            "[profiles.dev]",
            "[profiles.old]",
        ] {
            assert!(text.contains(expect), "lost {expect:?} in:\n{text}");
        }
        // The new profile comes after the existing ones.
        let dev = text.find("[profiles.dev]").expect("dev");
        let old = text.find("[profiles.old]").expect("old");
        let wsl = text.find("[profiles.wsl]").expect("wsl");
        assert!(dev < old && old < wsl, "new profile must be appended last:\n{text}");
        assert!(text.contains("command = \"wsl.exe ~\""));

        // Adding an existing name fails, file unchanged.
        let before = std::fs::read_to_string(&path).expect("read");
        assert!(matches!(
            ConfigStore::add_profile(&path, "dev", &Profile::default()),
            Err(ConfigError::Exists(_))
        ));
        assert_eq!(std::fs::read_to_string(&path).expect("read"), before);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn add_profile_creates_file_and_profiles_table() {
        let dir = temp_dir("addnew");
        let path = dir.join("sub").join("config.toml");
        let profile = Profile { kind: ProfileKind::Ssh, host: Some("h".into()), ..Profile::default() };
        ConfigStore::add_profile(&path, "first", &profile).expect("add");
        let loaded = Config::load_from(&path).expect("load");
        assert_eq!(loaded.config.profiles["first"].host, Some("h".into()));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn update_touches_only_patched_fields_and_keeps_comments() {
        let dir = temp_dir("update");
        let path = dir.join("config.toml");
        std::fs::write(&path, WITH_COMMENTS).expect("write");

        let patch = ProfilePatch {
            port: SetOpt::Set(2222),
            user: SetOpt::Unset,
            auth: SetOpt::Set(AuthKind::Key),
            ..ProfilePatch::default()
        };
        ConfigStore::update_profile(&path, "dev", &patch).expect("update");

        let loaded = Config::load_from(&path).expect("load");
        let dev = &loaded.config.profiles["dev"];
        assert_eq!(dev.port, Some(2222));
        assert_eq!(dev.user, None, "unset removes the key");
        assert_eq!(dev.auth, Some(AuthKind::Key));
        assert_eq!(dev.host, Some("10.0.0.5".into()), "untouched field stays");

        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("# the main dev box"), "comment lost:\n{text}");
        assert!(text.contains("theme = \"Dracula\"   # favourite"), "decor lost:\n{text}");
        assert!(!text.contains("user ="), "unset key still present:\n{text}");

        // Patching a missing profile fails.
        assert!(matches!(
            ConfigStore::update_profile(&path, "ghost", &patch),
            Err(ConfigError::NotFound(_))
        ));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn update_env_map() {
        let dir = temp_dir("env");
        let path = dir.join("config.toml");
        ConfigStore::add_profile(&path, "dev", &Profile::default()).expect("add");
        let mut env = BTreeMap::new();
        env.insert("LANG".to_string(), "zh_CN.UTF-8".to_string());
        env.insert("LC_ALL".to_string(), "zh_CN.UTF-8".to_string());
        ConfigStore::update_profile(&path, "dev", &ProfilePatch { env: SetOpt::Set(env.clone()), ..Default::default() })
            .expect("set env");
        let loaded = Config::load_from(&path).expect("load");
        assert_eq!(loaded.config.profiles["dev"].env, env);
        ConfigStore::update_profile(&path, "dev", &ProfilePatch { env: SetOpt::Unset, ..Default::default() })
            .expect("unset env");
        let loaded = Config::load_from(&path).expect("load");
        assert!(loaded.config.profiles["dev"].env.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn remove_and_rename_keep_the_rest() {
        let dir = temp_dir("rename");
        let path = dir.join("config.toml");
        std::fs::write(&path, WITH_COMMENTS).expect("write");

        ConfigStore::rename_profile(&path, "old", "legacy").expect("rename");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(!text.contains("[profiles.old]"));
        assert!(text.contains("[profiles.legacy]"));
        // `legacy` sits where `old` sat: after dev.
        let dev = text.find("[profiles.dev]").unwrap();
        let legacy = text.find("[profiles.legacy]").unwrap();
        assert!(dev < legacy, "position kept:\n{text}");
        assert!(text.contains("host = \"example.org\""));

        assert!(matches!(
            ConfigStore::rename_profile(&path, "old", "dev"),
            Err(ConfigError::NotFound(_))
        ));
        assert!(matches!(
            ConfigStore::rename_profile(&path, "legacy", "dev"),
            Err(ConfigError::Exists(_))
        ));

        ConfigStore::remove_profile(&path, "legacy").expect("remove");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(!text.contains("example.org"), "removed table still present:\n{text}");
        assert!(text.contains("[profiles.dev]"));
        assert!(matches!(
            ConfigStore::remove_profile(&path, "legacy"),
            Err(ConfigError::NotFound(_))
        ));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn list_profiles_reports_entries_and_default() {
        let dir = temp_dir("list");
        let path = dir.join("config.toml");
        std::fs::write(&path, WITH_COMMENTS).expect("write");
        let entries = ConfigStore::list_profiles(&path).expect("list");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "dev");
        assert_eq!(entries[0].kind, ProfileKind::Ssh);
        assert_eq!(entries[0].host, Some("10.0.0.5".into()));
        assert_eq!(entries[0].user, Some("root".into()));
        assert_eq!(entries[0].port, Some(22));
        assert!(entries[0].is_default, "general.default_profile = dev");
        assert_eq!(entries[1].name, "old");
        assert!(!entries[1].is_default);

        // Missing file: empty list.
        assert!(ConfigStore::list_profiles(&dir.join("none.toml")).expect("list").is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn set_general_preserves_profiles_and_comments() {
        let dir = temp_dir("general");
        let path = dir.join("config.toml");
        std::fs::write(&path, WITH_COMMENTS).expect("write");

        ConfigStore::set_general(&path, |general| {
            general.theme = Some("Solarized Light".into());
            general.font_size = Some(13.0);
            general.window_rows = 40;
            general.ssh.keepalive_secs = 60;
        })
        .expect("set_general");

        let loaded = Config::load_from(&path).expect("load");
        assert_eq!(loaded.config.general.theme, Some("Solarized Light".into()));
        assert_eq!(loaded.config.general.font_size, Some(13.0));
        assert_eq!(loaded.config.general.window_rows, 40);
        assert_eq!(loaded.config.general.ssh.keepalive_secs, 60);
        assert_eq!(loaded.config.general.window_cols, 120, "untouched default stays");
        assert_eq!(loaded.config.profiles["dev"].host, Some("10.0.0.5".into()));

        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("# my personal config"));
        assert!(text.contains("# the main dev box"));
        // [general] keeps its position (before [profiles.dev]).
        let general = text.find("[general]").unwrap();
        let dev = text.find("[profiles.dev]").unwrap();
        assert!(general < dev, "[general] must stay in place:\n{text}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn set_general_value_types() {
        let dir = temp_dir("generalvalue");
        let path = dir.join("config.toml");
        ConfigStore::add_profile(&path, "dev", &Profile::default()).expect("seed");

        ConfigStore::set_general_value(&path, "theme", "Breeze").expect("string");
        ConfigStore::set_general_value(&path, "font_size", "9.5").expect("float");
        ConfigStore::set_general_value(&path, "copy_on_select", "false").expect("bool");
        ConfigStore::set_general_value(&path, "mouse_wheel_lines", "5").expect("int");
        ConfigStore::set_general_value(&path, "font_quality", "grayscale").expect("enum");
        ConfigStore::set_general_value(&path, "fallback_fonts", "SimSun, Consolas").expect("list");
        ConfigStore::set_general_value(&path, "ssh.keepalive_secs", "45").expect("ssh int");

        let loaded = Config::load_from(&path).expect("load");
        let general = &loaded.config.general;
        assert_eq!(general.theme, Some("Breeze".into()));
        assert_eq!(general.font_size, Some(9.5));
        assert!(!general.copy_on_select);
        assert_eq!(general.mouse_wheel_lines, 5);
        assert_eq!(general.font_quality, crate::FontQuality::Grayscale);
        assert_eq!(general.fallback_fonts, vec!["SimSun".to_string(), "Consolas".to_string()]);
        assert_eq!(general.ssh.keepalive_secs, 45);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);

        // Unknown keys and bad values are errors.
        assert!(matches!(
            ConfigStore::set_general_value(&path, "nope", "1"),
            Err(ConfigError::UnknownKey(_))
        ));
        assert!(matches!(
            ConfigStore::set_general_value(&path, "ssh.nope", "1"),
            Err(ConfigError::UnknownKey(_))
        ));
        assert!(matches!(
            ConfigStore::set_general_value(&path, "copy_on_select", "maybe"),
            Err(ConfigError::Invalid(_))
        ));
        assert!(matches!(
            ConfigStore::set_general_value(&path, "pad_x", "12.5"),
            Err(ConfigError::Invalid(_))
        ));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn set_general_on_missing_file_creates_it() {
        let dir = temp_dir("generalnew");
        let path = dir.join("config.toml");
        ConfigStore::set_general(&path, |g| g.theme = Some("Nord".into())).expect("set");
        let loaded = Config::load_from(&path).expect("load");
        assert_eq!(loaded.config.general.theme, Some("Nord".into()));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn host_key_policy_value_round_trips() {
        let dir = temp_dir("policy");
        let path = dir.join("config.toml");
        ConfigStore::add_profile(&path, "dev", &Profile::default()).expect("add");
        ConfigStore::update_profile(
            &path,
            "dev",
            &ProfilePatch {
                host_key_policy: SetOpt::Set(HostKeyPolicy::AcceptNew),
                ..Default::default()
            },
        )
        .expect("update");
        let loaded = Config::load_from(&path).expect("load");
        assert_eq!(loaded.config.profiles["dev"].host_key_policy, Some(HostKeyPolicy::AcceptNew));
        std::fs::remove_dir_all(&dir).ok();
    }
}
