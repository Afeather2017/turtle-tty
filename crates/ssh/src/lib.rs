//! putty-ssh — an SSH client session for putty-rs, implemented on top of
//! `russh` and exposed through the synchronous `putty-transport` traits.
//!
//! # Overview
//!
//! * [`connect`] turns an [`SshTarget`] into a `putty_transport::Session`
//!   (`reader` / `writer` / `control`). It is synchronous; all async work runs
//!   on a private runtime on one background thread that is joined when the
//!   last handle of the session is dropped.
//! * Interactive questions (passwords, key passphrases, keyboard-interactive
//!   prompts, unknown or changed host keys) go through the [`Prompter`]
//!   trait — nothing is ever read from stdin or written to stderr.
//! * Host keys are verified with a [`HostKeyChecker`]; [`KnownHosts`] is the
//!   OpenSSH `known_hosts` implementation (plain, wildcard and hashed
//!   `|1|salt|hash` entries).
//! * [`load_private_key`] reads OpenSSH, PEM (PKCS#1 / PKCS#5 / PKCS#8 / SEC1)
//!   and PuTTY `.ppk` v2/v3 key files.
//! * [`list_agent_identities`] talks to an SSH agent over Windows named pipes
//!   (Windows OpenSSH agent, Pageant).
//!
//! # Threading and teardown
//!
//! `reader` is meant for a reader thread, `writer` and `control` for the UI
//! thread, exactly as `putty-transport` prescribes. Dropping all three
//! handles sends `SSH_MSG_CHANNEL_CLOSE` + `SSH_MSG_DISCONNECT` (best effort,
//! bounded), cancels every task and joins the background thread. Calling
//! `Control::terminate` does the same while keeping the handles usable
//! (`read` then returns `Ok(0)`).
//!
//! The `ssh-key` types used in signatures are re-exported as [`ssh_key`] so
//! callers do not need their own copy of that crate.
//!
//! # Example
//!
//! ```no_run
//! use std::sync::Arc;
//! use putty_ssh::{
//!     AuthMode, HostKeyPolicy, KnownHosts, PromptRequest, Prompter, SecretString, SshTarget,
//!     connect,
//! };
//!
//! struct Gui;
//! impl Prompter for Gui {
//!     fn prompt(&self, request: PromptRequest) -> Option<String> {
//!         // Show a dialog here; `request.secret` says "hide the input".
//!         None
//!     }
//! }
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let mut target = SshTarget::new("192.168.2.97", "root");
//!     target.auth = AuthMode::Password(SecretString::new("1".into()));
//!     target.host_key_policy = HostKeyPolicy::AcceptNew;
//!     let known_hosts = KnownHosts::load(target.known_hosts_path_or_default().as_path())?;
//!     let mut session = connect(&target, Arc::new(Gui), Arc::new(known_hosts))?;
//!     let _ = session.writer.write_all(b"uname -a\r");
//!     Ok(())
//! }
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![warn(rust_2018_idioms)]

mod agent;
mod connect;
mod error;
mod handler;
mod keys;
mod known_hosts;
mod prompt;
mod runtime;
mod session;
mod target;

pub use agent::{OPENSSH_AGENT_PIPE, PAGEANT, default_agent_pipes, list_agent_identities};
pub use connect::{connect, connect_with_info};
pub use error::ConnectError;
pub use keys::{KeyError, PrivateKey, load_private_key, load_private_key_ex};
pub use known_hosts::{
    HostKeyChecker, HostKeyDecision, HostKeyLookup, HostKeyPolicy, KnownHosts,
    default_known_hosts_path, fingerprint, home_dir, host_label, public_key_line,
};
pub use prompt::{PromptRequest, Prompter, ScriptedPrompter};
pub use session::SshSessionInfo;
pub use target::{AuthMode, SecretString, SshTarget};

/// The `ssh-key` crate, as used by this crate (re-exported so callers share
/// the exact same types).
pub use russh::keys::ssh_key;

/// The `russh` crate, for callers that need lower-level types.
pub use russh;

pub use putty_transport::{ExitStatus, Session};
