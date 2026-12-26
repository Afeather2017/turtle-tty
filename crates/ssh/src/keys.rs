//! Private key files: OpenSSH (`-----BEGIN OPENSSH PRIVATE KEY-----`),
//! PEM (PKCS#1 `RSA PRIVATE KEY`, PKCS#5 encrypted RSA, PKCS#8 `PRIVATE
//! KEY` / `ENCRYPTED PRIVATE KEY`, SEC1 `EC PRIVATE KEY`) and PuTTY `.ppk`
//! v2 and v3 (Argon2id). The decoding itself is done by `russh`/`ssh-key`
//! (its `key-encryption` feature); this module adds passphrase prompts,
//! retries, readable errors and size limits.

use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use ssh_key::{HashAlg, LineEnding, PublicKey};
use zeroize::Zeroizing;

use crate::SecretString;

/// Largest key file we read (keys are a few kilobytes).
const MAX_KEY_FILE: u64 = 1024 * 1024;
/// Wrong passphrases tolerated before giving up.
const MAX_PASSPHRASE_ATTEMPTS: usize = 3;

/// A decrypted private key. The key material is zeroed when dropped.
#[derive(Clone)]
pub struct PrivateKey(ssh_key::PrivateKey);

impl fmt::Debug for PrivateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrivateKey")
            .field("algorithm", &self.algorithm())
            .field("fingerprint", &self.fingerprint())
            .finish()
    }
}

impl PrivateKey {
    /// The `ssh-key` key itself.
    pub fn inner(&self) -> &ssh_key::PrivateKey {
        &self.0
    }

    /// The public half of the key.
    pub fn public_key(&self) -> PublicKey {
        self.0.public_key().clone()
    }

    /// The key's algorithm (`ssh-ed25519`, `rsa-sha2-256`, ...).
    pub fn algorithm(&self) -> ssh_key::Algorithm {
        self.0.algorithm()
    }

    /// `SHA256:<base64>` fingerprint of the public key, as `ssh-keygen -lf`.
    pub fn fingerprint(&self) -> String {
        self.0.fingerprint(HashAlg::Sha256).to_string()
    }

    /// The comment stored in the key file (may be empty).
    pub fn comment(&self) -> &str {
        self.0.comment().as_str_lossy()
    }

    /// Serialises the key in the unencrypted OpenSSH format (LF line
    /// endings) — useful to convert a PEM or `.ppk` key for other tools.
    pub fn to_openssh(&self) -> Result<Zeroizing<String>, KeyError> {
        self.0.to_openssh(LineEnding::LF).map_err(|e| KeyError::Corrupt {
            path: PathBuf::new(),
            message: format!("could not serialise the key: {e}"),
        })
    }
}

impl From<ssh_key::PrivateKey> for PrivateKey {
    fn from(inner: ssh_key::PrivateKey) -> Self {
        PrivateKey(inner)
    }
}

/// Why a private key could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeyError {
    /// The file could not be read.
    Io {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        message: String,
    },
    /// The file is larger than 1 MiB — probably not a key.
    TooLarge {
        /// The file.
        path: PathBuf,
    },
    /// The file holds a public key, not a private one.
    IsPublicKey {
        /// The file.
        path: PathBuf,
    },
    /// The user cancelled the passphrase prompt.
    Cancelled,
    /// The passphrase was wrong too many times.
    WrongPassphrase {
        /// The file.
        path: PathBuf,
    },
    /// The key type or cipher is not supported.
    Unsupported {
        /// The file.
        path: PathBuf,
        /// What is unsupported.
        message: String,
    },
    /// The file is not a valid key.
    Corrupt {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        message: String,
    },
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyError::Io { path, message } => {
                write!(f, "Could not read {}: {message}", path.display())
            }
            KeyError::TooLarge { path } => {
                write!(f, "{} is too large to be a key file", path.display())
            }
            KeyError::IsPublicKey { path } => write!(
                f,
                "{} holds a public key, not a private key",
                path.display()
            ),
            KeyError::Cancelled => write!(f, "Cancelled by the user"),
            KeyError::WrongPassphrase { path } => {
                write!(f, "Wrong passphrase for {}", path.display())
            }
            KeyError::Unsupported { path, message } => {
                write!(f, "{}: {message}", path.display())
            }
            KeyError::Corrupt { path, message } => {
                write!(
                    f,
                    "{} is not a valid private key: {message}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for KeyError {}

/// Passed to the passphrase callback of [`load_private_key_ex`].
#[derive(Debug, Clone)]
pub struct PassphrasePrompt {
    /// The key being decrypted.
    pub path: PathBuf,
    /// The previous answer was wrong.
    pub retry: bool,
}

/// Loads a private key file, asking for the passphrase through `passphrase`
/// when the key is encrypted (and again, up to 3 times, while the answer is
/// wrong). `passphrase` returning `None` cancels with
/// [`KeyError::Cancelled`]. The callback runs on the calling thread.
pub fn load_private_key(
    path: &Path,
    passphrase: &dyn Fn() -> Option<String>,
) -> Result<PrivateKey, KeyError> {
    load_private_key_ex(path, &|_| passphrase())
}

/// Like [`load_private_key`], but the callback is told whether the previous
/// passphrase was wrong.
pub fn load_private_key_ex(
    path: &Path,
    passphrase: &dyn Fn(PassphrasePrompt) -> Option<String>,
) -> Result<PrivateKey, KeyError> {
    load_private_key_with(path, None, passphrase)
}

/// Internal variant with a passphrase to try first (from `AuthMode::Key`).
pub(crate) fn load_private_key_with(
    path: &Path,
    initial: Option<SecretString>,
    passphrase: &dyn Fn(PassphrasePrompt) -> Option<String>,
) -> Result<PrivateKey, KeyError> {
    let text = read_key_file(path)?;
    let head = text.trim_start();
    if looks_like_public_key(&text) {
        return Err(KeyError::IsPublicKey {
            path: path.to_path_buf(),
        });
    }
    if !head.starts_with("-----BEGIN ") && !head.starts_with("PuTTY-User-Key-File-") {
        return Err(KeyError::Corrupt {
            path: path.to_path_buf(),
            message: "not an OpenSSH, PEM or PuTTY key file".to_string(),
        });
    }
    if text.contains("DEK-Info: AES-256-CBC") {
        // russh's PEM decoder panics on this cipher instead of failing.
        return Err(KeyError::Unsupported {
            path: path.to_path_buf(),
            message: "PEM keys encrypted with AES-256-CBC are not supported \
                      (re-export the key with `ssh-keygen -p -m PEM -Z aes128-cbc` \
                      or in the OpenSSH format)"
                .to_string(),
        });
    }
    let encrypted = is_encrypted(&text);
    let mut pw: Option<SecretString> = initial;
    let mut attempts = 0;
    loop {
        let result = russh::keys::decode_secret_key(&text, pw.as_ref().map(|s| s.as_str()));
        match result {
            Ok(mut key) => {
                // Keys from PEM/PPK carry no comment; use the file name.
                if key.comment().is_empty() {
                    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                        key.set_comment(name);
                    }
                }
                return Ok(PrivateKey(key));
            }
            // OpenSSH / PKCS#5 formats without a password.
            Err(russh::keys::Error::KeyIsEncrypted) => {
                pw = ask_passphrase(path, false, passphrase)?;
            }
            Err(_e) if encrypted == Some(true) => {
                // An encrypted key that fails to decrypt: wrong passphrase
                // (or a corrupt file — indistinguishable). Only answers
                // count as attempts; asking for a passphrase is free.
                let had_passphrase = pw.is_some();
                if had_passphrase {
                    attempts += 1;
                    if attempts >= MAX_PASSPHRASE_ATTEMPTS {
                        return Err(KeyError::WrongPassphrase {
                            path: path.to_path_buf(),
                        });
                    }
                }
                pw = ask_passphrase(path, had_passphrase, passphrase)?;
            }
            Err(e) => return Err(classify(path, &e)),
        }
    }
}

fn ask_passphrase(
    path: &Path,
    retry: bool,
    passphrase: &dyn Fn(PassphrasePrompt) -> Option<String>,
) -> Result<Option<SecretString>, KeyError> {
    match passphrase(PassphrasePrompt {
        path: path.to_path_buf(),
        retry,
    }) {
        Some(p) => Ok(Some(Zeroizing::new(p))),
        None => Err(KeyError::Cancelled),
    }
}

fn read_key_file(path: &Path) -> Result<SecretString, KeyError> {
    let io_err = |e: &io::Error| KeyError::Io {
        path: path.to_path_buf(),
        message: crate::error::io_message(e),
    };
    let meta = fs::metadata(path).map_err(|e| io_err(&e))?;
    if meta.len() > MAX_KEY_FILE {
        return Err(KeyError::TooLarge {
            path: path.to_path_buf(),
        });
    }
    let mut bytes = Zeroizing::new(Vec::new());
    fs::File::open(path)
        .and_then(|mut f| f.read_to_end(&mut bytes))
        .map_err(|e| io_err(&e))?;
    if bytes.len() as u64 > MAX_KEY_FILE {
        return Err(KeyError::TooLarge {
            path: path.to_path_buf(),
        });
    }
    Ok(Zeroizing::new(
        String::from_utf8_lossy(&bytes).into_owned(),
    ))
}

fn looks_like_public_key(text: &str) -> bool {
    let t = text.trim_start();
    if t.starts_with("-----BEGIN ") && !t.contains("PRIVATE KEY") {
        return true;
    }
    if t.starts_with("---- BEGIN SSH2 PUBLIC KEY") {
        return true;
    }
    if !t.starts_with("-----BEGIN") && !t.starts_with("PuTTY-User-Key-File") {
        let first = t.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        if let Some(kind) = first.split_whitespace().next() {
            return kind.starts_with("ssh-")
                || kind.starts_with("ecdsa-")
                || kind.starts_with("sk-")
                || kind.starts_with("rsa-");
        }
    }
    false
}

/// `Some(true)` (encrypted) or `Some(false)` for recognised formats.
fn is_encrypted(text: &str) -> Option<bool> {
    let t = text.trim_start();
    if t.starts_with("PuTTY-User-Key-File-") {
        return Some(text.lines().any(|l| {
            l.starts_with("Encryption:") && l["Encryption:".len()..].trim() != "none"
        }));
    }
    if t.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----") {
        return openssh_cipher(text).map(|c| c != "none");
    }
    if t.starts_with("-----BEGIN ENCRYPTED PRIVATE KEY-----")
        || t.contains("Proc-Type: 4,ENCRYPTED")
    {
        return Some(true);
    }
    if t.starts_with("-----BEGIN ") {
        return Some(false);
    }
    None
}

/// The cipher name inside an OpenSSH private key block.
fn openssh_cipher(text: &str) -> Option<String> {
    let body: String = text
        .lines()
        .filter(|l| {
            !l.starts_with("-----")
                && l
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+/=".contains(c))
        })
        .collect();
    let der = B64.decode(body).ok()?;
    const MAGIC: &[u8] = b"openssh-key-v1\0";
    if !der.starts_with(MAGIC) {
        return None;
    }
    let rest = der.get(MAGIC.len()..)?;
    let len = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize;
    std::str::from_utf8(rest.get(4..4 + len)?).ok().map(str::to_string)
}

fn classify(path: &Path, e: &russh::keys::Error) -> KeyError {
    use russh::keys::Error;
    let p = path.to_path_buf();
    let unsupported = |what: String| KeyError::Unsupported {
        path: p.clone(),
        message: what,
    };
    let corrupt = |message: String| KeyError::Corrupt {
        path: p.clone(),
        message,
    };
    match e {
        Error::UnsupportedKeyType { key_type_string, .. } => {
            unsupported(format!("unsupported key type \"{key_type_string}\""))
        }
        Error::UnknownAlgorithm(oid) => unsupported(format!("unsupported key algorithm {oid}")),
        Error::SshKey(ssh_key::Error::AlgorithmUnknown)
        | Error::SshKey(ssh_key::Error::AlgorithmUnsupported { .. }) => {
            unsupported("unsupported key algorithm".to_string())
        }
        Error::IO(io) => KeyError::Io {
            path: p,
            message: crate::error::io_message(io),
        },
        _ => corrupt(e.to_string()),
    }
}
