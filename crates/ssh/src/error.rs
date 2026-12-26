//! Error types with readable messages.

use std::fmt;
use std::io;

/// Why an SSH connection could not be established.
///
/// Every variant's `Display` is a sentence that can be shown to the user
/// as is (PuTTY's "Fatal error" dialog style).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConnectError {
    /// The target description is unusable (empty host, no user name, ...).
    InvalidTarget(String),
    /// The host name could not be resolved.
    Dns {
        /// Host name as given.
        host: String,
        /// What the resolver said.
        message: String,
    },
    /// The TCP connection failed (refused, unreachable, timed out).
    Tcp {
        /// Host name as given.
        host: String,
        /// Port.
        port: u16,
        /// "Connection refused", "Connection timed out", ...
        message: String,
    },
    /// A network phase did not complete within `connect_timeout`.
    Timeout {
        /// What was being waited for ("key exchange", "password authentication", ...).
        phase: &'static str,
    },
    /// The server's host key was rejected (unknown under a strict policy,
    /// changed, revoked, or the user said no).
    HostKeyRejected {
        /// Host name.
        host: String,
        /// Port.
        port: u16,
        /// Full explanation.
        reason: String,
    },
    /// The server sent `SSH_MSG_DISCONNECT` (for example after too many
    /// failed authentication attempts).
    Disconnected {
        /// The message the server sent.
        message: String,
    },
    /// No authentication method succeeded.
    Auth {
        /// Host name.
        host: String,
        /// User name.
        user: String,
        /// What we tried, in order.
        attempted: Vec<String>,
        /// What the server still offered after the last failure.
        remaining: Vec<String>,
        /// What the server said when it disconnected, if it did.
        detail: Option<String>,
    },
    /// The user cancelled a prompt.
    Cancelled,
    /// An identity file could not be used.
    Key {
        /// The [`KeyError`](crate::KeyError) message.
        message: String,
    },
    /// The server refused the session channel, the shell/exec request, or
    /// the jump host could not forward.
    Channel {
        /// Explanation.
        message: String,
    },
    /// A protocol or I/O error reported by the SSH library.
    Ssh {
        /// Explanation.
        message: String,
    },
}

impl ConnectError {
    /// True when the failure is an authentication failure (the GUI may
    /// re-open the password dialog).
    pub fn is_auth_failure(&self) -> bool {
        match self {
            ConnectError::Auth { .. } => true,
            // OpenSSH sends "Too many authentication failures" as a disconnect.
            ConnectError::Disconnected { message } => {
                message.to_ascii_lowercase().contains("auth")
            }
            _ => false,
        }
    }

    /// True when the server's host key was the problem.
    pub fn is_host_key_rejected(&self) -> bool {
        matches!(self, ConnectError::HostKeyRejected { .. })
    }

    /// True when the user cancelled a prompt.
    pub fn is_cancelled(&self) -> bool {
        matches!(self, ConnectError::Cancelled)
    }

    /// True when a network phase timed out.
    pub fn is_timeout(&self) -> bool {
        matches!(self, ConnectError::Timeout { .. })
    }
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConnectError::InvalidTarget(m) => write!(f, "Invalid SSH target: {m}"),
            ConnectError::Dns { host, message } => {
                write!(f, "Could not resolve host name \"{host}\": {message}")
            }
            ConnectError::Tcp {
                host,
                port,
                message,
            } => write!(f, "Could not connect to {host} port {port}: {message}"),
            ConnectError::Timeout { phase } => write!(f, "Timed out while waiting for {phase}"),
            ConnectError::HostKeyRejected { host, port, reason } => {
                write!(f, "Host key verification failed for {host}:{port}. {reason}")
            }
            ConnectError::Disconnected { message } => {
                if message.is_empty() {
                    write!(f, "The server disconnected")
                } else {
                    write!(f, "The server disconnected: {message}")
                }
            }
            ConnectError::Auth {
                host,
                user,
                attempted,
                remaining,
                detail,
            } => {
                write!(f, "Authentication failed for {user}@{host}")?;
                if !attempted.is_empty() {
                    write!(f, " (tried {})", attempted.join(", "))?;
                }
                if remaining.is_empty() {
                    write!(f, ". The server allows no further attempts")?;
                } else {
                    write!(f, ". The server accepts: {}", remaining.join(", "))?;
                }
                if let Some(detail) = detail {
                    write!(f, ". The server said: {detail}")?;
                }
                Ok(())
            }
            ConnectError::Cancelled => write!(f, "Cancelled by the user"),
            ConnectError::Key { message } => write!(f, "{message}"),
            ConnectError::Channel { message } => write!(f, "The server refused the session: {message}"),
            ConnectError::Ssh { message } => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for ConnectError {}

/// A short, user-readable description of an I/O error (Windows socket
/// errors are otherwise reported as "os error 10061").
pub(crate) fn io_message(e: &io::Error) -> String {
    use io::ErrorKind::*;
    match e.kind() {
        ConnectionRefused => "Connection refused".to_string(),
        TimedOut => "Connection timed out".to_string(),
        ConnectionReset => "Connection reset by peer".to_string(),
        ConnectionAborted => "Connection aborted".to_string(),
        NotConnected | BrokenPipe => "Connection closed".to_string(),
        HostUnreachable | NetworkUnreachable => "Network is unreachable".to_string(),
        AddrNotAvailable => "Address not available".to_string(),
        UnexpectedEof => "Connection closed unexpectedly".to_string(),
        _ => e.to_string(),
    }
}

fn kind_name(kind: &russh::AlgorithmKind) -> &'static str {
    match kind {
        russh::AlgorithmKind::Kex => "key exchange",
        russh::AlgorithmKind::Key => "host key",
        russh::AlgorithmKind::Cipher => "cipher",
        russh::AlgorithmKind::Compression => "compression",
        russh::AlgorithmKind::Mac => "MAC",
    }
}

/// A user-readable description of a `russh` error.
pub(crate) fn ssh_message(e: &russh::Error) -> String {
    use russh::Error::*;
    match e {
        CouldNotReadKey => "Could not read the key".to_string(),
        KexInit | Kex => "Key exchange failed".to_string(),
        UnknownAlgo => "Unknown algorithm".to_string(),
        NoCommonAlgo { kind, ours, theirs } => format!(
            "No common {} algorithm (we offer {}, the server offers {})",
            kind_name(kind),
            ours.join(","),
            theirs.join(",")
        ),
        Version => "The server does not speak the SSH protocol (invalid version string)".to_string(),
        PacketAuth => "Packet authentication failed (corrupted stream)".to_string(),
        Inconsistent | IndexOutOfBounds | WrongChannel => {
            "SSH protocol error (unexpected message)".to_string()
        }
        PacketSize(n) => format!("Bad packet size: {n}"),
        ChannelOpenFailure(f) => {
            format!("The server refused to open a channel: {}", f.description())
        }
        Disconnect | SendError | RecvError => "The connection was closed".to_string(),
        HUP => "The connection was closed by the remote host".to_string(),
        ConnectionTimeout => "The connection timed out".to_string(),
        KeepaliveTimeout => "The server stopped responding (keepalive timeout)".to_string(),
        InactivityTimeout => "The connection timed out (no data received)".to_string(),
        NoAuthMethod => "The server offers no authentication method that we support".to_string(),
        Pending => "Too much unacknowledged data".to_string(),
        DecryptionError => "Failed to decrypt a packet".to_string(),
        RequestDenied => "The server denied a request".to_string(),
        Keys(e) => format!("Key error: {e}"),
        IO(e) => io_message(e),
        Utf8(_) => "The server sent invalid UTF-8".to_string(),
        Compress(_) | Decompress(_) => "Compression error".to_string(),
        Join(_) => "The SSH session ended unexpectedly".to_string(),
        Elapsed(_) => "The operation timed out".to_string(),
        StrictKeyExchangeViolation { .. } => "Strict key exchange violation".to_string(),
        Signature(_) | SshKey(_) | SshEncoding(_) => format!("Key or signature error: {e}"),
        InvalidConfig(m) => format!("Invalid SSH configuration: {m}"),
        UnknownKey => "Host key verification failed".to_string(),
        WrongServerSig => {
            "The server failed to prove that it holds its host key (bad signature)".to_string()
        }
        KeyChanged { line } => {
            format!("The server's host key changed (known_hosts line {line})")
        }
        NoHomeDir => "No home directory found".to_string(),
        NotAuthenticated => "Not authenticated".to_string(),
        UnsupportedAuthMethod => "Unsupported authentication method".to_string(),
    }
}
