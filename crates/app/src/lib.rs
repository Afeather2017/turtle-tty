//! putty-app — the putty-rs GUI, exposed as a library so the smoke tests
//! can run the real window (message loop included) on a thread with test
//! paths and an injected prompter. The `putty-rs` binary is a thin wrapper.

pub mod app;
pub mod chrome;
pub mod clipboard;
mod ime;
pub mod inbox;
pub mod input;
pub mod paths;
pub mod png;
pub mod prompt;
pub mod settings;
pub mod tab;

use std::path::PathBuf;
use std::sync::Arc;

use putty_ssh::Prompter;

/// Everything a test (or an embedding program) may override. `None`
/// fields mean production behaviour.
pub struct AppOptions {
    /// Overrides `PUTTY_RS_CONFIG_DIR` for this run.
    pub config_dir: Option<PathBuf>,
    /// Overrides `PUTTY_RS_STATE_DIR` for this run.
    pub state_dir: Option<PathBuf>,
    /// The IPC pipe to serve (default: the per-user pipe).
    pub pipe_name: Option<String>,
    /// The IPC token file (default: `<state_dir>\ipc-token`).
    pub token_path: Option<PathBuf>,
    /// A profile to open at start (else `general.default_profile`, else a
    /// fresh `local` profile).
    pub profile: Option<String>,
    /// Injected prompter for tests (None = real dialogs on the UI thread).
    pub prompter: Option<Arc<dyn Prompter>>,
    /// Show the window (SW_SHOW) or keep it hidden.
    pub show_window: bool,
    /// Enforce the single-instance mutex + forward-to-running behaviour.
    pub single_instance: bool,
    /// Font family override (screenshot determinism).
    pub font_override: Option<String>,
}

impl Default for AppOptions {
    fn default() -> AppOptions {
        AppOptions {
            config_dir: None,
            state_dir: None,
            pipe_name: None,
            token_path: None,
            profile: None,
            prompter: None,
            show_window: true,
            single_instance: false,
            font_override: None,
        }
    }
}

impl AppOptions {
    /// Production options: user config, real pipe, shown window.
    pub fn production(profile: Option<String>) -> AppOptions {
        AppOptions {
            profile,
            single_instance: true,
            ..AppOptions::default()
        }
    }
}

/// Runs the GUI to completion; returns the process exit code.
pub fn run_app(options: AppOptions, ready: Option<std::sync::mpsc::Sender<isize>>) -> i32 {
    app::run_app(options, ready)
}
