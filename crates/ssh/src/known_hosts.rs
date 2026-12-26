//! Host key verification: OpenSSH `known_hosts` parsing, matching and
//! updating, plus the policy for unknown and changed keys.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use hmac::{Hmac, Mac};
use sha1::Sha1;
use ssh_key::{HashAlg, PublicKey};

use crate::prompt::{ANSWER_NO, ANSWER_ONCE, ANSWER_REPLACE, ANSWER_YES, PromptRequest, Prompter};

type HmacSha1 = Hmac<Sha1>;

/// Base64 with or without padding (OpenSSH writes padded entries).
fn b64_decode(s: &str) -> Option<Vec<u8>> {
    STANDARD
        .decode(s)
        .ok()
        .or_else(|| STANDARD_NO_PAD.decode(s.trim_end_matches('=')).ok())
}

/// What to do when the server presents a host key that is not recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HostKeyPolicy {
    /// Trust on first use: ask the user about unknown and changed keys
    /// (through the [`Prompter`]) and remember accepted ones.
    #[default]
    Tofu,
    /// Never accept an unknown or changed key.
    Strict,
    /// Silently accept and remember unknown hosts (like
    /// `StrictHostKeyChecking=accept-new`), but never changed keys.
    AcceptNew,
}

/// Result of a host key check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyDecision {
    /// The key is trusted for this connection.
    Accept,
    /// The key is trusted and has been recorded (the checker did it).
    AcceptAndRemember,
    /// Do not connect.
    Reject,
}

/// Decides whether a server's host key is trusted.
///
/// `check` runs on a background thread and may block (to ask the user, if
/// the checker has a prompter). It is called once per connection for each
/// hop (jump host and destination).
pub trait HostKeyChecker: Send + Sync {
    /// Verifies the key the server presented.
    fn check(&self, host: &str, port: u16, key: &PublicKey) -> HostKeyDecision;

    /// Human-readable explanation of the most recent `Reject`, for the
    /// `ConnectError` message.
    fn rejection_reason(&self) -> Option<String> {
        None
    }

    /// The checker as a [`KnownHosts`], if it is one, so that
    /// [`connect`](crate::connect) can apply the target's policy and prompter.
    fn as_known_hosts(&self) -> Option<&KnownHosts> {
        None
    }
}

impl<F> HostKeyChecker for F
where
    F: Fn(&str, u16, &PublicKey) -> HostKeyDecision + Send + Sync,
{
    fn check(&self, host: &str, port: u16, key: &PublicKey) -> HostKeyDecision {
        self(host, port, key)
    }
}

/// What `known_hosts` knows about a server's key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyLookup {
    /// The key is recorded for this host.
    Match,
    /// The host is recorded with a key of the same type, but a different key.
    Mismatch {
        /// 1-based line numbers of the conflicting entries.
        lines: Vec<usize>,
    },
    /// The host is recorded, but only with keys of other types.
    NewType {
        /// 1-based line numbers of the entries for this host.
        lines: Vec<usize>,
    },
    /// The key is marked `@revoked`.
    Revoked {
        /// 1-based line number of the revoked entry.
        line: usize,
    },
    /// Nothing is known about this host.
    Unknown,
}

/// An OpenSSH `known_hosts` file.
///
/// Supports plain and comma-separated host lists, `*` / `?` wildcards,
/// `!`-negated patterns, `[host]:port` for non-standard ports, hashed
/// `|1|base64(salt)|base64(HMAC-SHA1(salt, host))` entries, and the
/// `@cert-authority` / `@revoked` markers. Malformed lines are skipped,
/// as OpenSSH does.
///
/// A `KnownHosts` is the default [`HostKeyChecker`]. Its policy for unknown
/// and changed keys is a [`HostKeyPolicy`] plus an optional [`Prompter`];
/// [`crate::connect`] sets both from the [`SshTarget`](crate::SshTarget) and
/// the prompter it receives. With no prompter, `Tofu` rejects unknown and
/// changed keys (it cannot ask).
pub struct KnownHosts {
    path: PathBuf,
    entries: Mutex<Vec<Entry>>,
    policy: Mutex<HostKeyPolicy>,
    prompter: Mutex<Option<Arc<dyn Prompter>>>,
    last_rejection: Mutex<Option<String>>,
}

#[derive(Debug, Clone)]
struct Entry {
    line: usize,
    marker: Option<Marker>,
    patterns: String,
    key: PublicKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marker {
    CertAuthority,
    Revoked,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The user's home directory (`USERPROFILE`, `HOMEDRIVE`+`HOMEPATH`, or
/// Rust's `home_dir`).
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOMEDRIVE")
                .zip(std::env::var_os("HOMEPATH"))
                .map(|(d, p)| {
                    let mut s = d;
                    s.push(p);
                    PathBuf::from(s)
                })
        })
        .or_else(std::env::home_dir)
}

/// `~/.ssh/known_hosts`.
pub fn default_known_hosts_path() -> PathBuf {
    home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".ssh")
        .join("known_hosts")
}

/// The `ssh-keygen -lf` fingerprint: `SHA256:<base64 without padding>`.
pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

/// An `authorized_keys` line for `key`: `<type> <base64> <comment>` (the
/// comment is omitted when empty).
pub fn public_key_line(key: &PublicKey, comment: &str) -> String {
    let mut key = key.clone();
    key.set_comment(comment);
    key.to_openssh().unwrap_or_default()
}

/// How OpenSSH names a host in `known_hosts`: `host` for port 22,
/// `[host]:port` otherwise. A bracketed IPv6 literal (`[::1]`) is kept as
/// is, with the port appended for non-standard ports.
pub fn host_label(host: &str, port: u16) -> String {
    if port == 22 {
        host.to_string()
    } else if host.starts_with('[') {
        format!("{host}:{port}")
    } else {
        format!("[{host}]:{port}")
    }
}

fn parse_line(raw: &str, line: usize) -> Option<Entry> {
    let toks: Vec<&str> = raw.split_whitespace().collect();
    let mut i = 0;
    let mut marker = None;
    if let Some(first) = toks.first() {
        if first.starts_with('@') {
            marker = match *first {
                "@cert-authority" => Some(Marker::CertAuthority),
                "@revoked" => Some(Marker::Revoked),
                _ => return None,
            };
            i = 1;
        }
    }
    let patterns = *toks.get(i)?;
    let key = if toks.len() == i + 2 {
        // Old format: "<hosts> <base64>" (the key type is inside the blob).
        russh::keys::parse_public_key_base64(toks[i + 1]).ok()?
    } else {
        let key_type = *toks.get(i + 1)?;
        let blob = *toks.get(i + 2)?;
        PublicKey::from_openssh(&format!("{key_type} {blob}")).ok()?
    };
    Some(Entry {
        line,
        marker,
        patterns: patterns.to_string(),
        key,
    })
}

fn parse_entries(text: &str) -> Vec<Entry> {
    text.lines()
        .enumerate()
        .filter_map(|(i, raw)| {
            let raw = raw.trim_end_matches('\r');
            if raw.trim().is_empty() || raw.trim_start().starts_with('#') {
                return None;
            }
            parse_line(raw, i + 1)
        })
        .collect()
}

/// Glob match with `*` and `?`. Case-sensitive; callers lower-case host
/// names first, as OpenSSH does.
fn glob_match(pattern: &[char], text: &[char]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    // (pattern index to resume at, text index to retry at) after the last '*'
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p + 1, t));
            p += 1;
        } else if let Some((resume_p, retry_t)) = star {
            p = resume_p;
            t = retry_t + 1;
            star = Some((resume_p, retry_t + 1));
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

fn hashed_host_matches(pattern: &str, host: &str) -> bool {
    let Some(rest) = pattern.strip_prefix("|1|") else {
        return false;
    };
    let mut parts = rest.split('|');
    let (Some(salt_b64), Some(hash_b64), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let (Some(salt), Some(hash)) = (b64_decode(salt_b64), b64_decode(hash_b64)) else {
        return false;
    };
    let Ok(mut mac) = HmacSha1::new_from_slice(&salt) else {
        return false;
    };
    mac.update(host.as_bytes());
    mac.verify_slice(&hash).is_ok()
}

/// OpenSSH's `match_host_and_ip` with an empty address: a positive pattern
/// must match, and a negated pattern seen before it cancels the match.
fn patterns_match(patterns: &str, host: &str) -> bool {
    let host_lower: Vec<char> = host.to_lowercase().chars().collect();
    let mut matched = false;
    for p in patterns.split(',') {
        if p.is_empty() {
            continue;
        }
        if let Some(negated) = p.strip_prefix('!') {
            if matched {
                continue;
            }
            if one_pattern_matches(negated, &host_lower) {
                return false;
            }
        } else if one_pattern_matches(p, &host_lower) {
            matched = true;
        }
    }
    matched
}

fn one_pattern_matches(pattern: &str, host_lower: &[char]) -> bool {
    if pattern.starts_with("|1|") {
        let host: String = host_lower.iter().collect();
        hashed_host_matches(pattern, &host)
    } else {
        let pat: Vec<char> = pattern.to_lowercase().chars().collect();
        glob_match(&pat, host_lower)
    }
}

fn same_key(a: &PublicKey, b: &PublicKey) -> bool {
    a.algorithm() == b.algorithm() && a.key_data() == b.key_data()
}

fn key_type_name(key: &PublicKey) -> String {
    key.algorithm().to_string().to_uppercase()
}

fn read_file(path: &Path) -> io::Result<String> {
    let mut text = Vec::new();
    fs::File::open(path)?.read_to_end(&mut text)?;
    if text.len() > 64 * 1024 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "known_hosts file is too large",
        ));
    }
    match String::from_utf8(text) {
        Ok(s) => Ok(s),
        Err(e) => Ok(String::from_utf8_lossy(e.as_bytes()).into_owned()),
    }
}

fn openssh_line(key: &PublicKey) -> io::Result<String> {
    key.to_openssh()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

fn append_line(path: &Path, line: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut file = OpenOptions::new()
        .append(true)
        .read(true)
        .create(true)
        .open(path)?;
    // Terminate an unterminated last line, as OpenSSH does.
    let len = file.seek(SeekFrom::End(0))?;
    let needs_newline = if len > 0 {
        let mut last = [0u8; 1];
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
        last[0] != b'\n'
    } else {
        false
    };
    let mut out = String::new();
    if needs_newline {
        out.push('\n');
    }
    out.push_str(line);
    file.write_all(out.as_bytes())
}

fn write_atomically(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let stem = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("known_hosts"));
    let mut tmp = path.to_path_buf();
    tmp.set_file_name(format!("{}.putty-rs.tmp", stem.to_string_lossy()));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all().ok();
    }
    fs::rename(&tmp, path)
}

impl KnownHosts {
    /// Loads a `known_hosts` file. A missing file is treated as empty, so a
    /// fresh machine is not an error.
    pub fn load(path: &Path) -> io::Result<KnownHosts> {
        let entries = match fs::metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
            Ok(_) => parse_entries(&read_file(path)?),
        };
        Ok(KnownHosts {
            path: path.to_path_buf(),
            entries: Mutex::new(entries),
            policy: Mutex::new(HostKeyPolicy::default()),
            prompter: Mutex::new(None),
            last_rejection: Mutex::new(None),
        })
    }

    /// The file this checker uses.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Number of usable entries.
    pub fn len(&self) -> usize {
        lock(&self.entries).len()
    }

    /// Whether there are no usable entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Re-reads the file (after another process changed it).
    pub fn reload(&self) -> io::Result<()> {
        let entries = match fs::metadata(&self.path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
            Ok(_) => parse_entries(&read_file(&self.path)?),
        };
        *lock(&self.entries) = entries;
        Ok(())
    }

    /// Sets the policy for unknown / changed keys (builder style).
    pub fn with_policy(self, policy: HostKeyPolicy) -> Self {
        self.set_policy(policy);
        self
    }

    /// Sets the policy for unknown / changed keys.
    pub fn set_policy(&self, policy: HostKeyPolicy) {
        *lock(&self.policy) = policy;
    }

    /// Sets the prompter used under [`HostKeyPolicy::Tofu`] (builder style).
    pub fn with_prompter(self, prompter: Arc<dyn Prompter>) -> Self {
        self.set_prompter(prompter);
        self
    }

    /// Sets the prompter used under [`HostKeyPolicy::Tofu`]. Without one,
    /// `Tofu` rejects unknown and changed keys.
    pub fn set_prompter(&self, prompter: Arc<dyn Prompter>) {
        *lock(&self.prompter) = Some(prompter);
    }

    /// The policy in force.
    pub fn policy(&self) -> HostKeyPolicy {
        *lock(&self.policy)
    }

    /// Looks the key up without applying any policy.
    pub fn lookup(&self, host: &str, port: u16, key: &PublicKey) -> HostKeyLookup {
        let label = host_label(host, port);
        let entries = lock(&self.entries);
        let matching: Vec<&Entry> = entries
            .iter()
            .filter(|e| patterns_match(&e.patterns, &label))
            .collect();
        for e in &matching {
            // A `@cert-authority` entry vouches for certificates, never for
            // a bare host key (certificates are not verified here).
            if e.marker == Some(Marker::CertAuthority) {
                continue;
            }
            if same_key(&e.key, key) {
                if e.marker == Some(Marker::Revoked) {
                    return HostKeyLookup::Revoked { line: e.line };
                }
                return HostKeyLookup::Match;
            }
        }
        let same_type: Vec<usize> = matching
            .iter()
            .filter(|o| o.marker != Some(Marker::CertAuthority))
            .filter(|o| o.key.algorithm() == key.algorithm())
            .map(|o| o.line)
            .collect();
        if !same_type.is_empty() {
            return HostKeyLookup::Mismatch { lines: same_type };
        }
        let other: Vec<usize> = matching
            .iter()
            .filter(|o| o.marker != Some(Marker::CertAuthority))
            .map(|o| o.line)
            .collect();
        if other.is_empty() {
            HostKeyLookup::Unknown
        } else {
            HostKeyLookup::NewType { lines: other }
        }
    }

    /// Applies the policy (and prompts under `Tofu`), recording the key
    /// when it is accepted for good.
    pub fn check_and_maybe_remember(&self, host: &str, port: u16, key: &PublicKey) -> HostKeyDecision {
        *lock(&self.last_rejection) = None;
        self.decide(host, port, key)
    }

    fn reject(&self, reason: String) -> HostKeyDecision {
        *lock(&self.last_rejection) = Some(reason);
        HostKeyDecision::Reject
    }

    fn record(&self, host: &str, port: u16, key: &PublicKey, kind: &str, fp: &str) -> HostKeyDecision {
        match self.append(host, port, key) {
            Ok(()) => HostKeyDecision::AcceptAndRemember,
            Err(e) => self.reject(format!(
                "the server's {kind} key ({fp}) could not be recorded in {}: {e}",
                self.path.display()
            )),
        }
    }

    fn decide(&self, host: &str, port: u16, key: &PublicKey) -> HostKeyDecision {
        let label = host_label(host, port);
        let fp = fingerprint(key);
        let kind = key_type_name(key);
        let lookup = self.lookup(host, port, key);
        let policy = self.policy();
        let prompter: Option<Arc<dyn Prompter>> = lock(&self.prompter).clone();
        let answer = |title: &str, message: String, choices: Vec<(String, String)>| {
            prompter.as_ref().and_then(|p| {
                p.prompt(PromptRequest::new(title, message).choices(choices))
            })
        };
        match (lookup, policy) {
            (HostKeyLookup::Match, _) => HostKeyDecision::Accept,
            (HostKeyLookup::Revoked { line }, _) => self.reject(format!(
                "the server's {kind} key ({fp}) is marked as revoked in {} (line {line}).",
                self.path.display()
            )),
            (HostKeyLookup::Mismatch { lines }, HostKeyPolicy::Tofu) => {
                let first = lines.first().copied().unwrap_or(0);
                let chosen = answer(
                    "Host key has changed",
                    format!(
                        "WARNING: the host key for {label} has changed!\n\nThe server now presents a {kind} key with fingerprint\n  {fp}\nbut {} (line {first}) records a different key.\n\nThis could be a man-in-the-middle attack, or the server was reinstalled.\n\nAccept the new key?",
                        self.path.display()
                    ),
                    vec![
                        (
                            "Accept and replace the stored key".to_string(),
                            ANSWER_REPLACE.to_string(),
                        ),
                        (
                            "Connect once, do not update known_hosts".to_string(),
                            ANSWER_ONCE.to_string(),
                        ),
                        ("Cancel".to_string(), ANSWER_NO.to_string()),
                    ],
                );
                match chosen.as_deref() {
                    Some(ANSWER_REPLACE) => match self.replace(host, port, key, &lines) {
                        Ok(()) => HostKeyDecision::AcceptAndRemember,
                        Err(e) => self.reject(format!(
                            "the new {kind} key ({fp}) could not be recorded in {}: {e}",
                            self.path.display()
                        )),
                    },
                    Some(ANSWER_ONCE) => HostKeyDecision::Accept,
                    _ => self.reject(self.changed_message(&label, &kind, &fp, &lines)),
                }
            }
            (HostKeyLookup::Mismatch { lines }, _) => {
                self.reject(self.changed_message(&label, &kind, &fp, &lines))
            }
            (_, HostKeyPolicy::AcceptNew) => self.record(host, port, key, &kind, &fp),
            (_, HostKeyPolicy::Strict) => self.reject(format!(
                "no {kind} host key is known for {label} and strict host key checking is enabled. \
                 Add the key to {} if you trust it (fingerprint {fp}).",
                self.path.display()
            )),
            (_, HostKeyPolicy::Tofu) => {
                let chosen = answer(
                    "Unknown host key",
                    format!(
                        "The authenticity of host {label} can't be established.\n\n{kind} key fingerprint is\n  {fp}\n\nAre you sure you want to continue connecting?"
                    ),
                    vec![
                        (
                            "Trust and add to known_hosts".to_string(),
                            ANSWER_YES.to_string(),
                        ),
                        ("Connect once".to_string(), ANSWER_ONCE.to_string()),
                        ("Cancel".to_string(), ANSWER_NO.to_string()),
                    ],
                );
                match chosen.as_deref() {
                    Some(ANSWER_YES) => self.record(host, port, key, &kind, &fp),
                    Some(ANSWER_ONCE) => HostKeyDecision::Accept,
                    _ => self.reject(format!(
                        "the unknown {kind} host key of {label} (fingerprint {fp}) was not accepted by the user"
                    )),
                }
            }
        }
    }

    fn changed_message(&self, label: &str, kind: &str, fp: &str, lines: &[usize]) -> String {
        let line = lines.first().copied().unwrap_or(0);
        format!(
            "the {kind} host key for {label} has changed. The server now presents a key with fingerprint\n  {fp}\n\
             but {} (line {line}) records a different one. This could be a man-in-the-middle attack, \
             or the server was reinstalled. Remove the old entry (ssh-keygen -R {label}) if you trust the new key.",
            self.path.display()
        )
    }

    /// Appends the key to the file and to the in-memory list.
    pub fn remember(&mut self, host: &str, port: u16, key: &PublicKey) -> io::Result<()> {
        self.append(host, port, key)
    }

    fn append(&self, host: &str, port: u16, key: &PublicKey) -> io::Result<()> {
        let line = format!("{} {}\n", host_label(host, port), openssh_line(key)?);
        append_line(&self.path, &line)?;
        self.reload()
    }

    /// Removes the listed lines and records `key` in their place. The other
    /// lines are kept as they are (with the file's line endings).
    pub fn replace(&self, host: &str, port: u16, key: &PublicKey, old_lines: &[usize]) -> io::Result<()> {
        let old = read_file(&self.path).unwrap_or_default();
        let crlf = old.contains("\r\n");
        let mut out = String::new();
        for (i, line) in old.split_inclusive('\n').enumerate() {
            if !old_lines.contains(&(i + 1)) {
                out.push_str(line.trim_end_matches(['\r', '\n']));
                out.push_str(if crlf { "\r\n" } else { "\n" });
            }
        }
        out.push_str(&host_label(host, port));
        out.push(' ');
        out.push_str(&openssh_line(key)?);
        out.push_str(if crlf { "\r\n" } else { "\n" });
        write_atomically(&self.path, out.as_bytes())?;
        self.reload()
    }
}

impl std::fmt::Debug for KnownHosts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KnownHosts")
            .field("path", &self.path)
            .field("entries", &self.len())
            .field("policy", &self.policy())
            .field("prompter", &lock(&self.prompter).is_some())
            .finish()
    }
}

impl HostKeyChecker for KnownHosts {
    fn check(&self, host: &str, port: u16, key: &PublicKey) -> HostKeyDecision {
        self.check_and_maybe_remember(host, port, key)
    }

    fn as_known_hosts(&self) -> Option<&KnownHosts> {
        Some(self)
    }

    fn rejection_reason(&self) -> Option<String> {
        lock(&self.last_rejection).clone()
    }
}
