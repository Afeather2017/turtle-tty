//! [`ThemeLibrary`] — the built-in themes plus themes from a user directory.

use std::fmt;
use std::path::{Path, PathBuf};

use super::{Theme, ThemeError};

/// The theme a fresh installation uses.
pub const DEFAULT_THEME_NAME: &str = "Breeze";

/// Every built-in theme, embedded at compile time. (name, file stem, text.)
static BUILTIN_SOURCES: &[(&str, &str)] = &[
    ("ayu-dark", include_str!("themes/ayu-dark.toml")),
    ("breeze", include_str!("themes/breeze.toml")),
    ("campbell", include_str!("themes/campbell.toml")),
    (
        "catppuccin-latte",
        include_str!("themes/catppuccin-latte.toml"),
    ),
    (
        "catppuccin-mocha",
        include_str!("themes/catppuccin-mocha.toml"),
    ),
    ("dracula", include_str!("themes/dracula.toml")),
    (
        "everforest-dark",
        include_str!("themes/everforest-dark.toml"),
    ),
    ("gruvbox-dark", include_str!("themes/gruvbox-dark.toml")),
    ("gruvbox-light", include_str!("themes/gruvbox-light.toml")),
    ("kanagawa", include_str!("themes/kanagawa.toml")),
    ("nord", include_str!("themes/nord.toml")),
    ("one-dark", include_str!("themes/one-dark.toml")),
    ("rose-pine", include_str!("themes/rose-pine.toml")),
    ("solarized-dark", include_str!("themes/solarized-dark.toml")),
    (
        "solarized-light",
        include_str!("themes/solarized-light.toml"),
    ),
    ("tokyo-night", include_str!("themes/tokyo-night.toml")),
    ("ubuntu", include_str!("themes/ubuntu.toml")),
];

/// Why loading or importing a theme file failed.
#[derive(Debug)]
pub enum ImportError {
    /// The file could not be read.
    Io(std::io::Error),
    /// The file was read but its contents are not a usable theme.
    Parse { path: PathBuf, reason: String },
    /// The file type could not be determined.
    Unsupported { path: PathBuf, reason: String },
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImportError::Io(e) => write!(f, "cannot read theme: {e}"),
            ImportError::Parse { path, reason } => {
                write!(f, "cannot parse {}: {reason}", path.display())
            }
            ImportError::Unsupported { path, reason } => {
                write!(f, "cannot import {}: {reason}", path.display())
            }
        }
    }
}

impl std::error::Error for ImportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ImportError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ImportError {
    fn from(e: std::io::Error) -> ImportError {
        ImportError::Io(e)
    }
}

/// The built-in themes, parsed once. A broken embedded file must never take
/// the application down, so a parse failure yields a default theme instead.
pub fn builtin_themes() -> &'static [Theme] {
    static BUILTINS: std::sync::OnceLock<Vec<Theme>> = std::sync::OnceLock::new();
    BUILTINS.get_or_init(|| {
        BUILTIN_SOURCES
            .iter()
            .map(|(_, text)| Theme::from_toml_str(text).unwrap_or_default())
            .collect()
    })
}

/// Turns a theme name into a safe file stem: alphanumerics, space, `-`,
/// `_` and `.` are kept, everything else becomes `-`; the result is
/// trimmed and never empty (and never `.`/`..`).
pub fn safe_file_stem(name: &str) -> String {
    let mut stem: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    stem = stem
        .trim_matches(|c: char| c == '-' || c.is_whitespace())
        .to_string();
    if stem.is_empty() || stem == "." || stem == ".." {
        stem = "unnamed".to_string();
    }
    stem
}

/// Detects the format of a theme file from its text (used when the file
/// extension is unknown): JSONC objects are Windows Terminal schemes,
/// `Key=Value` lines under `[Section]` headers are Konsole schemes,
/// everything else is treated as TOML.
fn detect_format(text: &str, path: &Path) -> Result<Theme, ImportError> {
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') {
        return match Theme::parse_windows_terminal_json(text) {
            Ok(mut themes) if !themes.is_empty() => Ok(themes.remove(0)),
            Ok(_) => Err(ImportError::Parse {
                path: path.to_path_buf(),
                reason: "no schemes found in JSON".into(),
            }),
            Err(e) => Err(ImportError::Parse {
                path: path.to_path_buf(),
                reason: e.to_string(),
            }),
        };
    }
    let looks_like_konsole = text.lines().any(|l| {
        let l = l.trim();
        l.starts_with('[') && l.ends_with(']')
    }) && text.lines().any(|l| {
        let l = l.trim();
        let lower = l.to_ascii_lowercase();
        lower.starts_with("color") && lower.contains("color=")
    });
    if looks_like_konsole {
        return match Theme::parse_konsole(text) {
            Ok(t) => Ok(t),
            Err(e) => Err(ImportError::Parse {
                path: path.to_path_buf(),
                reason: e.to_string(),
            }),
        };
    }
    // TOML last: it produces the most specific error message for text that
    // is supposed to be TOML.
    Theme::from_toml_str(text).map_err(|e| {
        if matches!(e, ThemeError::Toml(_)) {
            ImportError::Parse {
                path: path.to_path_buf(),
                reason: e.to_string(),
            }
        } else {
            ImportError::Unsupported {
                path: path.to_path_buf(),
                reason: format!("unrecognised theme format: {e}"),
            }
        }
    })
}

/// All the themes the application can use: the built-ins plus every theme
/// file found in the user's theme directory. Broken user files are
/// collected in `errors` and never make loading fail.
pub struct ThemeLibrary {
    builtins: &'static [Theme],
    user: Vec<Theme>,
    /// Problems found while loading the user directory.
    errors: Vec<ImportError>,
}

impl Default for ThemeLibrary {
    fn default() -> ThemeLibrary {
        ThemeLibrary::load(Path::new(""))
    }
}

impl ThemeLibrary {
    /// Loads built-ins plus every `.toml`, `.json` and `.colorscheme` file
    /// in `user_dir`. A missing directory is not an error; a broken file is
    /// reported in `errors()` and skipped.
    pub fn load(user_dir: &Path) -> ThemeLibrary {
        let mut library = ThemeLibrary {
            builtins: builtin_themes(),
            user: Vec::new(),
            errors: Vec::new(),
        };
        let entries = match std::fs::read_dir(user_dir) {
            Ok(entries) => entries,
            // A missing theme directory is fine (fresh install).
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return library,
            Err(e) => {
                library.errors.push(ImportError::Io(e));
                return library;
            }
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && matches!(
                        p.extension()
                            .and_then(|e| e.to_str())
                            .map(|e| e.to_ascii_lowercase())
                            .as_deref(),
                        Some("toml") | Some("json") | Some("colorscheme")
                    )
            })
            .collect();
        files.sort();
        for path in files {
            match library.import_file(&path) {
                Ok(mut theme) => {
                    // The display name defaults to the file stem.
                    if theme.name.is_empty() {
                        theme.name = path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("unnamed")
                            .to_string();
                    }
                    library.user.push(theme);
                }
                Err(e) => library.errors.push(e),
            }
        }
        library
    }

    /// All theme names (built-ins and user themes), sorted
    /// case-insensitively. If a user theme shadows a built-in name it is
    /// listed once, under its own name.
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .builtins
            .iter()
            .filter(|t| {
                !self
                    .user
                    .iter()
                    .any(|u| u.name.eq_ignore_ascii_case(&t.name))
            })
            .map(|t| t.name.clone())
            .chain(self.user.iter().map(|t| t.name.clone()))
            .collect();
        names.sort_by_key(|a| a.to_lowercase());
        names
    }

    /// Looks a theme up by name, case-insensitively. User themes shadow
    /// built-ins with the same name.
    pub fn get(&self, name: &str) -> Option<&Theme> {
        if let Some(t) = self.user.iter().find(|t| t.name.eq_ignore_ascii_case(name)) {
            return Some(t);
        }
        self.builtins
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(name))
    }

    /// The default theme ("Breeze"), always present.
    pub fn default(&self) -> &'static Theme {
        static FALLBACK: std::sync::OnceLock<Theme> = std::sync::OnceLock::new();
        // Built-ins are compile-time constants; get() cannot fail. The
        // fallback only exists so this function can return &'static.
        self.builtins
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(DEFAULT_THEME_NAME))
            .unwrap_or_else(|| FALLBACK.get_or_init(Theme::default))
    }

    /// Problems found while loading the user theme directory.
    pub fn errors(&self) -> &[ImportError] {
        &self.errors
    }

    /// Writes `theme` into `dir` as `<safe name>.toml` and returns the
    /// path. Refuses to overwrite a built-in theme (they are immutable);
    /// an existing *user* file with the same name is replaced. The parent
    /// directory is created if needed.
    pub fn install(&self, theme: &Theme, dir: &Path) -> std::io::Result<PathBuf> {
        if self
            .builtins
            .iter()
            .any(|t| t.name.eq_ignore_ascii_case(&theme.name))
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!(
                    "\"{}\" is a built-in theme and cannot be overwritten",
                    theme.name
                ),
            ));
        }
        std::fs::create_dir_all(dir)?;
        let stem = safe_file_stem(&theme.name);
        let path = dir.join(format!("{stem}.toml"));
        std::fs::write(&path, theme.to_toml())?;
        Ok(path)
    }

    /// Reads one theme file, auto-detecting the format from the extension
    /// (`.colorscheme` / `.json` / `.toml`) or, for unknown extensions,
    /// from the content.
    pub fn import_file(&self, path: &Path) -> Result<Theme, ImportError> {
        let text = std::fs::read_to_string(path).map_err(ImportError::Io)?;
        match path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref()
        {
            Some("colorscheme") => Theme::parse_konsole(&text)
                .map(|mut t| {
                    if t.name.is_empty() {
                        t.name = stem_of(path);
                    }
                    t
                })
                .map_err(|e| ImportError::Parse {
                    path: path.to_path_buf(),
                    reason: e.to_string(),
                }),
            Some("json") => Theme::parse_windows_terminal_json(&text)
                .map_err(|e| ImportError::Parse {
                    path: path.to_path_buf(),
                    reason: e.to_string(),
                })
                .and_then(|mut themes| {
                    themes.pop().ok_or_else(|| ImportError::Parse {
                        path: path.to_path_buf(),
                        reason: "no schemes found in JSON".into(),
                    })
                }),
            Some("toml") => Theme::from_toml_str(&text).map_err(|e| ImportError::Parse {
                path: path.to_path_buf(),
                reason: e.to_string(),
            }),
            _ => detect_format(&text, path),
        }
    }
}

fn stem_of(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unnamed")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Color;

    #[test]
    fn safe_stems() {
        assert_eq!(safe_file_stem("Catppuccin Mocha"), "Catppuccin Mocha");
        assert_eq!(safe_file_stem("A/B\\C:D"), "A-B-C-D");
        assert_eq!(safe_file_stem("  --..--  "), "unnamed");
        assert_eq!(safe_file_stem(""), "unnamed");
        assert_eq!(safe_file_stem("dot.ok"), "dot.ok");
    }

    #[test]
    fn missing_user_dir_is_not_an_error() {
        let lib = ThemeLibrary::load(Path::new("Z:/definitely/not/here"));
        assert!(lib.errors().is_empty());
        assert_eq!(lib.names().len(), 17);
        assert!(lib.default().name.eq_ignore_ascii_case(DEFAULT_THEME_NAME));
    }

    #[test]
    fn user_dir_roundtrip_and_errors() {
        let dir =
            std::env::temp_dir().join(format!("turtle-tty-theme-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let cleanup = || std::fs::remove_dir_all(&dir);

        // A good user theme shadows nothing; a broken file is reported.
        let theme = Theme {
            name: "My Theme".into(),
            background: Color::rgb(1, 2, 3),
            ..Default::default()
        };
        std::fs::write(dir.join("my-theme.toml"), theme.to_toml()).expect("write");
        std::fs::write(dir.join("broken.toml"), "not toml [[[ = ==").expect("write");

        let lib = ThemeLibrary::load(&dir);
        assert_eq!(lib.errors().len(), 1, "broken file must be reported");
        assert!(lib.get("my theme").is_some(), "lookup is case-insensitive");
        assert!(lib.names().contains(&"My Theme".to_string()));

        // Import detection by content.
        let imported = lib.import_file(&dir.join("my-theme.toml")).expect("import");
        assert_eq!(imported.background, Color::rgb(1, 2, 3));

        cleanup().expect("cleanup");
    }

    #[test]
    fn install_refuses_builtins_and_writes_safe_names() {
        let dir =
            std::env::temp_dir().join(format!("turtle-tty-theme-install-{}", std::process::id()));
        let lib = ThemeLibrary::load(Path::new(""));

        let mut clone = lib.default().clone();
        clone.name = "Breeze".into(); // built-in name
        assert!(lib.install(&clone, &dir).is_err());

        let theme = Theme {
            name: "Weird: name? *".into(),
            ..Default::default()
        };
        let path = lib.install(&theme, &dir).expect("install");
        assert!(path.ends_with("Weird- name.toml"));
        let text = std::fs::read_to_string(&path).expect("read");
        assert_eq!(Theme::from_toml_str(&text).expect("parse"), theme);

        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn user_theme_shadows_builtin() {
        let dir =
            std::env::temp_dir().join(format!("turtle-tty-theme-shadow-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let theme = Theme {
            name: "Nord".into(),
            background: Color::rgb(9, 9, 9),
            ..Default::default()
        };
        std::fs::write(dir.join("nord.toml"), theme.to_toml()).expect("write");
        let lib = ThemeLibrary::load(&dir);
        assert_eq!(
            lib.get("nord").expect("get").background,
            Color::rgb(9, 9, 9)
        );
        assert_eq!(
            lib.names()
                .iter()
                .filter(|n| n.eq_ignore_ascii_case("nord"))
                .count(),
            1
        );
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
}
