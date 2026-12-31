//! Where the app keeps its files. Production resolves through
//! `turtle_tty_config` (which honours `TURTLE_TTY_CONFIG_DIR`/`TURTLE_TTY_STATE_DIR`);
//! tests pass explicit paths so they never touch the user's real data.

use std::path::PathBuf;

/// The resolved locations the running app uses.
#[derive(Clone, Debug)]
pub struct AppPaths {
    /// `config.toml` lives here.
    pub config_dir: PathBuf,
    /// Mutable state (the IPC token file lives here).
    pub state_dir: PathBuf,
    /// The user's installed themes.
    pub themes_dir: PathBuf,
    /// The IPC pipe and token file (tests override both).
    pub pipe_name: String,
    pub token_path: PathBuf,
}

impl AppPaths {
    /// Production paths: whatever `turtle_tty_config` resolves, the default
    /// per-window pipe and token file.
    pub fn production() -> AppPaths {
        let config_dir = turtle_tty_config::config_dir();
        let state_dir = turtle_tty_config::state_dir();
        let themes_dir = turtle_tty_config::themes_dir();
        let (pipe_name, token_path) =
            turtle_tty_ipc::window_endpoint(std::process::id()).unwrap_or_default();
        AppPaths {
            config_dir,
            state_dir,
            themes_dir,
            pipe_name,
            token_path,
        }
    }

    /// Resolves from the options (test overrides honoured).
    pub fn resolve(options: &crate::AppOptions) -> AppPaths {
        let mut paths = AppPaths::production();
        if let Some(dir) = &options.config_dir {
            paths.config_dir = dir.clone();
            paths.themes_dir = dir.join("themes");
        }
        if let Some(dir) = &options.state_dir {
            paths.state_dir = dir.clone();
            paths.token_path = dir.join("ipc-token");
        }
        if let Some(pipe) = &options.pipe_name {
            paths.pipe_name = pipe.clone();
        }
        if let Some(token) = &options.token_path {
            paths.token_path = token.clone();
        }
        paths
    }

    /// The main configuration file.
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
}
