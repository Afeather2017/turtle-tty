//! The description of a connection: [`SshTarget`] and its authentication modes.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use zeroize::Zeroizing;

use crate::agent::default_agent_pipes;
use crate::known_hosts::{HostKeyPolicy, default_known_hosts_path};

/// A string that is overwritten with zeros when dropped. Used for
/// passwords and passphrases.
pub type SecretString = Zeroizing<String>;

/// How to authenticate.
///
/// `Debug` output never contains the password.
#[derive(Clone)]
pub enum AuthMode {
    /// Try everything in OpenSSH's order: SSH agent, then the identity
    /// file(s), then password, then keyboard-interactive. Only methods the
    /// server offers are tried.
    Auto,
    /// Only the SSH agent (`SshTarget::agent_pipes`).
    Agent,
    /// Only this private key file. If the agent holds the same key, the
    /// agent is used first (no passphrase prompt). `passphrase` is used if
    /// given; otherwise the user is asked through the [`Prompter`](crate::Prompter).
    Key {
        /// Path to an OpenSSH, PEM or PuTTY `.ppk` private key file.
        path: PathBuf,
        /// Passphrase, if known in advance.
        passphrase: Option<SecretString>,
    },
    /// Only password authentication, with this password (never prompts).
    Password(SecretString),
    /// Password authentication with an interactive prompt after key verification.
    PromptPassword,
    /// Only keyboard-interactive; every prompt goes to the `Prompter`.
    KeyboardInteractive,
}

impl fmt::Debug for AuthMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuthMode::Auto => write!(f, "Auto"),
            AuthMode::Agent => write!(f, "Agent"),
            AuthMode::Key { path, passphrase } => f
                .debug_struct("Key")
                .field("path", path)
                .field(
                    "passphrase",
                    &if passphrase.is_some() { "Some(<redacted>)" } else { "None" },
                )
                .finish(),
            AuthMode::PromptPassword => write!(f, "PromptPassword"),
            AuthMode::Password(_) => write!(f, "Password(<redacted>)"),
            AuthMode::KeyboardInteractive => write!(f, "KeyboardInteractive"),
        }
    }
}

impl AuthMode {
    /// Short name for logs and the "tried ..." message.
    pub fn name(&self) -> &'static str {
        match self {
            AuthMode::Auto => "auto",
            AuthMode::Agent => "agent",
            AuthMode::Key { .. } => "publickey",
            AuthMode::Password(_) | AuthMode::PromptPassword => "password",
            AuthMode::KeyboardInteractive => "keyboard-interactive",
        }
    }

    /// Convenience constructor: key file without a passphrase.
    pub fn key(path: impl Into<PathBuf>) -> Self {
        AuthMode::Key {
            path: path.into(),
            passphrase: None,
        }
    }

    /// Convenience constructor: key file with a known passphrase.
    pub fn key_with_passphrase(path: impl Into<PathBuf>, passphrase: impl Into<String>) -> Self {
        AuthMode::Key {
            path: path.into(),
            passphrase: Some(Zeroizing::new(passphrase.into())),
        }
    }
}

/// Default terminal type requested from the server.
pub const DEFAULT_TERM: &str = "xterm-256color";

/// Everything needed to open one SSH connection.
///
/// `Debug` output never contains passwords.
#[derive(Clone)]
pub struct SshTarget {
    /// Host name or IP address.
    pub host: String,
    /// TCP port; `0` means 22.
    pub port: u16,
    /// User name; empty = the current Windows user name.
    pub user: String,
    /// How to authenticate.
    pub auth: AuthMode,
    /// Connect through another host first (OpenSSH `ProxyJump`): a
    /// `direct-tcpip` channel is opened on the jump session.
    pub jump: Option<Box<SshTarget>>,
    /// `known_hosts` file; `None` = `~/.ssh/known_hosts`.
    pub known_hosts_path: Option<PathBuf>,
    /// What to do with unknown / changed host keys (applied by [`KnownHosts`](crate::KnownHosts)).
    pub host_key_policy: HostKeyPolicy,
    /// Send a keepalive when nothing was received for this long; the
    /// connection is dropped after 3 unanswered keepalives. Zero disables.
    pub keepalive: Duration,
    /// Timeout for each network phase of `connect` (resolve, TCP, key
    /// exchange, each authentication round trip, channel setup).
    pub connect_timeout: Duration,
    /// A disabled agent must not fall back to probing the default pipes.
    pub use_agent: bool,
    /// Named pipes of SSH agents to try, in order. Empty = the default list
    /// ([`default_agent_pipes`]).
    pub agent_pipes: Vec<String>,
    /// Terminal type (`TERM`) requested with the pseudo-terminal. Empty =
    /// `xterm-256color`.
    pub term: String,
    /// Extra environment variables to request from the server.
    pub env: Vec<(String, String)>,
    /// Initial terminal width in columns (default 80).
    pub cols: u16,
    /// Initial terminal height in rows (default 24).
    pub rows: u16,
    /// Request a pseudo-terminal (default `true`).
    pub want_pty: bool,
    /// Run this command instead of a login shell.
    pub command: Option<String>,
    /// Under `AuthMode::Auto`: extra private key files tried after the SSH
    /// agent and before the default identity files.
    pub identity_files: Vec<PathBuf>,
    /// Under `AuthMode::Auto`: also try `~/.ssh/id_ed25519`, `id_ecdsa`
    /// and `id_rsa` when they exist (default `true`).
    pub use_default_identities: bool,
}

impl fmt::Debug for SshTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut d = f.debug_struct("SshTarget");
        d.field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("auth", &self.auth);
        if let Some(jump) = &self.jump {
            d.field("jump", jump);
        }
        d.field("known_hosts_path", &self.known_hosts_path)
            .field("host_key_policy", &self.host_key_policy)
            .field("keepalive", &self.keepalive)
            .field("connect_timeout", &self.connect_timeout)
            .field("agent_pipes", &self.agent_pipes)
            .field("term", &self.term)
            .field("env", &self.env)
            .field("cols", &self.cols)
            .field("rows", &self.rows)
            .field("want_pty", &self.want_pty)
            .field("command", &self.command)
            .field("identity_files", &self.identity_files)
            .field("use_default_identities", &self.use_default_identities)
            .finish()
    }
}

impl Default for SshTarget {
    fn default() -> Self {
        SshTarget {
            host: String::new(),
            port: 0,
            user: String::new(),
            auth: AuthMode::Auto,
            jump: None,
            known_hosts_path: None,
            host_key_policy: crate::HostKeyPolicy::default(),
            keepalive: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(15),
            use_agent: true,
            agent_pipes: Vec::new(),
            term: String::new(),
            env: Vec::new(),
            cols: 80,
            rows: 24,
            want_pty: true,
            command: None,
            identity_files: Vec::new(),
            use_default_identities: true,
        }
    }
}

impl SshTarget {
    /// A target with the given host and user and default settings
    /// (`Auto` authentication, 30 s keepalive, 15 s connect timeout).
    pub fn new(host: impl Into<String>, user: impl Into<String>) -> Self {
        SshTarget {
            host: host.into(),
            user: user.into(),
            ..Default::default()
        }
    }

    /// Sets the port (builder style).
    pub fn with_port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    /// Sets the authentication mode (builder style).
    pub fn with_auth(mut self, auth: AuthMode) -> Self {
        self.auth = auth;
        self
    }

    /// Sets the jump host (builder style).
    pub fn with_jump(mut self, jump: SshTarget) -> Self {
        self.jump = Some(Box::new(jump));
        self
    }

    /// Sets the initial terminal size (builder style).
    pub fn with_size(mut self, cols: u16, rows: u16) -> Self {
        self.cols = cols;
        self.rows = rows;
        self
    }

    /// The port to use (22 when unset or 0).
    pub fn port_or_default(&self) -> u16 {
        if self.port == 0 {
            22
        } else {
            self.port
        }
    }

    /// The user name to use (the current Windows user when empty).
    pub fn user_or_default(&self) -> String {
        if !self.user.is_empty() {
            return self.user.clone();
        }
        for var in ["USERNAME", "USER", "LOGNAME"] {
            if let Ok(v) = std::env::var(var) {
                if !v.is_empty() {
                    return v;
                }
            }
        }
        String::new()
    }

    /// The terminal type to request.
    pub fn term_or_default(&self) -> &str {
        if self.term.is_empty() {
            DEFAULT_TERM
        } else {
            &self.term
        }
    }

    /// The initial terminal size, at least 1x1.
    pub fn size(&self) -> (u16, u16) {
        (self.cols.max(1), self.rows.max(1))
    }

    /// The agent pipes to try: the configured list, or the default list
    /// when it is empty.
    pub fn effective_agent_pipes(&self) -> Vec<String> {
        if !self.use_agent {
            Vec::new()
        } else if self.agent_pipes.is_empty() {
            default_agent_pipes()
        } else {
            self.agent_pipes.clone()
        }
    }

    /// The `known_hosts` file to use.
    pub fn known_hosts_path_or_default(&self) -> PathBuf {
        self.known_hosts_path
            .clone()
            .unwrap_or_else(default_known_hosts_path)
    }

    /// `user@host` or `user@host:port`, as OpenSSH writes it in prompts.
    pub fn label(&self) -> String {
        let port = self.port_or_default();
        let user = self.user_or_default();
        if port == 22 {
            format!("{user}@{host}", host = self.host)
        } else {
            format!("{user}@{host}:{port}", host = self.host)
        }
    }

    /// Checks that the target can be used at all.
    pub(crate) fn validate(&self, depth: usize) -> Result<(), crate::ConnectError> {
        if depth > 8 {
            return Err(crate::ConnectError::InvalidTarget(
                "too many jump hosts (more than 8)".to_string(),
            ));
        }
        let host = self.host.trim();
        if host.is_empty() {
            return Err(crate::ConnectError::InvalidTarget(
                "no host name".to_string(),
            ));
        }
        let valid = if host.starts_with('[') {
            // Bracketed IPv6 literal, as in `[::1]`.
            host.strip_prefix('[')
                .and_then(|h| h.strip_suffix(']'))
                .and_then(|inner| inner.parse::<std::net::Ipv6Addr>().ok())
                .is_some()
        } else {
            !host.contains(['/', '\\', ':', ' ', '\t', '\r', '\n', '[', ']'])
        };
        if !valid {
            return Err(crate::ConnectError::InvalidTarget(format!(
                "invalid host name {host:?}"
            )));
        }
        if self.user_or_default().is_empty() {
            return Err(crate::ConnectError::InvalidTarget(
                "no user name (and USERNAME is not set)".to_string(),
            ));
        }
        if let Some(jump) = &self.jump {
            jump.validate(depth + 1)?;
        }
        Ok(())
    }
}
