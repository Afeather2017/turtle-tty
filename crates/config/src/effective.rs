//! Effective settings: what the GUI/CLI actually launches or connects with,
//! after all defaults have been applied.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::{AuthKind, General, HostKeyPolicy, Profile};

/// Everything an SSH connection needs, with defaults applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshConnectInfo {
    pub host: String,
    pub port: u16,
    /// Defaults to the current Windows user name.
    pub user: String,
    pub identity: Option<PathBuf>,
    pub auth: AuthKind,
    pub jump: Option<String>,
    pub host_key_policy: HostKeyPolicy,
    /// `TERM` to request from the server; default `xterm-256color`.
    pub term: String,
    /// Environment variables to request (`SendEnv`).
    pub env: BTreeMap<String, String>,
    /// Character encoding; default `utf-8`.
    pub encoding: String,
}

/// A process to start in a ConPTY.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// Extra environment variables (on top of the inherited environment).
    pub env: BTreeMap<String, String>,
}

/// Default port for SSH profiles.
pub const DEFAULT_SSH_PORT: u16 = 22;
/// `TERM` requested by default, remotely and for POSIX-ish local shells.
pub const DEFAULT_TERM: &str = "xterm-256color";
/// Default remote encoding.
pub const DEFAULT_ENCODING: &str = "utf-8";

impl Profile {
    /// Resolves the effective SSH connection parameters. Requires
    /// `kind = "ssh"` to be meaningful; a missing host yields an empty
    /// string (and a `validate()` issue).
    pub fn ssh_target(&self) -> SshConnectInfo {
        SshConnectInfo {
            host: self.host.clone().unwrap_or_default(),
            port: self.port.unwrap_or(DEFAULT_SSH_PORT),
            user: self
                .user
                .clone()
                .filter(|u| !u.trim().is_empty())
                .unwrap_or_else(current_username),
            identity: self.identity.clone(),
            auth: self.auth.unwrap_or(AuthKind::Auto),
            jump: self.jump.clone().filter(|j| !j.trim().is_empty()),
            host_key_policy: self.host_key_policy.unwrap_or(HostKeyPolicy::Tofu),
            term: self
                .term
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_TERM.to_string()),
            env: self.env.clone(),
            encoding: self
                .encoding
                .clone()
                .filter(|e| !e.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_ENCODING.to_string()),
        }
    }

    /// Resolves the process to start for `kind = "local"` / `"command"`
    /// profiles.
    ///
    /// * local: `shell` ?? `general.default_shell` ?? the first of
    ///   `pwsh.exe`, `powershell.exe`, `cmd.exe` found on `PATH`.
    ///   POSIX-flavoured shells (bash, sh, zsh, …) additionally get
    ///   `TERM=xterm-256color` in the environment.
    /// * command: `command` is split with the `CommandLineToArgvW` rules and
    ///   executed **directly** (CreateProcess-style), never through
    ///   `cmd /c` — so cmd metacharacters (`& | < > ^ %`) are *not*
    ///   interpreted; they arrive as ordinary argv bytes. A missing or
    ///   empty command falls back to the local shell.
    ///
    /// Both kinds get `COLORTERM=truecolor` so CLI tools emit 24-bit
    /// colour; `kind = "command"` also gets `COLUMNS`/`LINES` from `cols`/`rows`
    /// (local shells resize through the ConPTY instead).
    ///
    /// Infallible: if nothing resolvable exists, `cmd.exe` is used.
    pub fn local_spawn_spec(&self, general: &General, cols: u16, rows: u16) -> CommandSpec {
        let mut env = BTreeMap::new();
        env.insert("COLORTERM".to_string(), "truecolor".to_string());

        let program_and_args: (String, Vec<String>) = match self.kind {
            crate::ProfileKind::Command => {
                env.insert("COLUMNS".to_string(), cols.to_string());
                env.insert("LINES".to_string(), rows.to_string());
                let line = self.command.as_deref().map(str::trim).unwrap_or("");
                match split_command_line(line) {
                    Some((program, args)) if !program.is_empty() => (program, args),
                    _ => self.resolve_shell(general, &mut env),
                }
            }
            _ => self.resolve_shell(general, &mut env),
        };

        env.extend(self.env.clone());
        CommandSpec {
            program: program_and_args.0,
            args: program_and_args.1,
            cwd: self.cwd.clone(),
            env,
        }
    }

    /// Shell resolution for `kind = "local"` (and command profiles with no
    /// usable command). `env` receives `TERM` for POSIX-flavoured shells.
    fn resolve_shell(&self, general: &General, env: &mut BTreeMap<String, String>) -> (String, Vec<String>) {
        // Trimmed empty strings are treated as unset, at both levels.
        let from_profile = self.shell.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let from_general = general.default_shell.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let spec = from_profile.or(from_general);

        let (program, args) = match spec.and_then(split_shell_spec) {
            Some((p, a)) if !p.is_empty() => (p, a),
            _ => {
                let found = find_first_on_path(SHELL_SEARCH_ORDER)
                    .unwrap_or_else(|| PathBuf::from("cmd.exe"));
                (found.display().to_string(), Vec::new())
            }
        };
        if is_posix_shell(&program) {
            env.insert("TERM".to_string(), DEFAULT_TERM.to_string());
        }
        (program, args)
    }
}

/// The shells tried on `PATH`, in order, when no shell is configured.
pub const SHELL_SEARCH_ORDER: &[&str] = &["pwsh.exe", "powershell.exe", "cmd.exe"];

/// The current Windows user name (`USERNAME`), with a plain fallback.
fn current_username() -> String {
    std::env::var("USERNAME")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| "user".to_string())
}

/// File stems (lower-case, without `.exe`) that mean a POSIX-flavoured
/// shell and want `TERM` set.
const POSIX_SHELL_STEMS: &[&str] = &["bash", "sh", "zsh", "dash", "ksh", "mksh"];

/// True if `program` looks like a POSIX shell (bash / sh / zsh / …). Git
/// Bash installs land here via their `bash.exe` name.
pub fn is_posix_shell(program: &str) -> bool {
    let stem = Path::new(program)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    POSIX_SHELL_STEMS.contains(&stem.to_ascii_lowercase().as_str())
}

/// Finds the first of `names` that exists in a directory listed in `PATH`.
pub fn find_first_on_path(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    find_in_dirs(names, &std::env::split_paths(&path).collect::<Vec<_>>())
}

fn find_in_dirs(names: &[&str], dirs: &[PathBuf]) -> Option<PathBuf> {
    // Prefer the requested shell, then choose its first PATH entry.
    for name in names {
        for dir in dirs {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Splits a configured shell string into `(program, args)`.
///
/// A value containing a double quote (e.g. `"C:\Program Files\…\bash.exe"`
/// written with quotes) is parsed with the `CommandLineToArgvW` rules. A
/// plain value with spaces that exists as a file (e.g.
/// `C:\Program Files\Git\bin\bash.exe`) is the program, whole and unsplit;
/// anything else is argv-split, so `pwsh.exe -NoLogo` yields program
/// `pwsh.exe` plus one argument.
pub fn split_shell_spec(spec: &str) -> Option<(String, Vec<String>)> {
    let spec = spec.trim();
    if spec.is_empty() {
        return None;
    }
    if spec.contains('"') {
        return split_command_line(spec);
    }
    if spec.split_whitespace().count() > 1 && !Path::new(spec).is_file() {
        return split_command_line(spec);
    }
    Some((spec.to_string(), Vec::new()))
}

/// Splits a command line with the `CommandLineToArgvW` (MSVCRT) rules and
/// returns `(program, rest)`, or `None` for an empty / all-whitespace line.
///
/// Rules: space and tab separate arguments outside quotes; `"…"` toggles
/// in-quotes mode (whitespace inside does not separate); backslashes are
/// literal except directly before a quote, where `2n` backslashes + `"` is
/// `n` backslashes + a delimiter quote and `2n+1` backslashes + `"` is
/// `n` backslashes + a literal quote.
pub fn split_command_line(line: &str) -> Option<(String, Vec<String>)> {
    let mut args: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut has_current = false;
    let mut chars = line.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' if !in_quotes => {
                if has_current {
                    args.push(std::mem::take(&mut current));
                    has_current = false;
                }
            }
            '"' => {
                has_current = true;
                in_quotes = !in_quotes;
            }
            '\\' => {
                // Count consecutive backslashes.
                let mut backslashes = 1usize;
                while chars.peek() == Some(&'\\') {
                    chars.next();
                    backslashes += 1;
                }
                if chars.peek() == Some(&'"') {
                    // 2n backslashes + quote -> n backslashes + toggle;
                    // 2n+1 backslashes + quote -> n backslashes + literal quote.
                    let literal = backslashes % 2 == 1;
                    for _ in 0..backslashes / 2 {
                        current.push('\\');
                    }
                    chars.next(); // consume the quote
                    if literal {
                        current.push('"');
                        has_current = true;
                    } else {
                        in_quotes = !in_quotes;
                        has_current = true;
                    }
                } else {
                    for _ in 0..backslashes {
                        current.push('\\');
                    }
                    has_current = true;
                }
            }
            _ => {
                current.push(c);
                has_current = true;
            }
        }
    }
    if has_current || !current.is_empty() {
        args.push(current);
    }
    let program = args.first().cloned()?;
    Some((program, args.into_iter().skip(1).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn general() -> General {
        General::default()
    }

    #[test]
    fn ssh_target_defaults() {
        let profile = Profile { kind: crate::ProfileKind::Ssh, host: Some("h".into()), ..Default::default() };
        let info = profile.ssh_target();
        assert_eq!(info.host, "h");
        assert_eq!(info.port, 22);
        assert_eq!(info.auth, AuthKind::Auto);
        assert_eq!(info.host_key_policy, HostKeyPolicy::Tofu);
        assert_eq!(info.term, "xterm-256color");
        assert_eq!(info.encoding, "utf-8");
        assert!(info.env.is_empty());
        assert_eq!(info.identity, None);
        // Current username from the environment.
        assert!(!info.user.is_empty());
    }

    #[test]
    fn ssh_target_explicit_fields_win() {
        let mut env = BTreeMap::new();
        env.insert("LANG".to_string(), "de".to_string());
        let profile = Profile {
            kind: crate::ProfileKind::Ssh,
            host: Some("example.com".into()),
            port: Some(2022),
            user: Some("root".into()),
            identity: Some(PathBuf::from("k.ppk")),
            auth: Some(AuthKind::Password),
            jump: Some("bastion".into()),
            host_key_policy: Some(HostKeyPolicy::Strict),
            term: Some("vt100".into()),
            env,
            encoding: Some("gbk".into()),
            ..Default::default()
        };
        let info = profile.ssh_target();
        assert_eq!(info.port, 2022);
        assert_eq!(info.user, "root");
        assert_eq!(info.identity, Some(PathBuf::from("k.ppk")));
        assert_eq!(info.auth, AuthKind::Password);
        assert_eq!(info.jump, Some("bastion".into()));
        assert_eq!(info.host_key_policy, HostKeyPolicy::Strict);
        assert_eq!(info.term, "vt100");
        assert_eq!(info.encoding, "gbk");
        assert_eq!(info.env.get("LANG"), Some(&"de".to_string()));
    }

    #[test]
    fn local_spawn_uses_configured_shell() {
        let mut profile = Profile { kind: crate::ProfileKind::Local, ..Default::default() };
        // A path with spaces that exists: must stay whole (not argv-split).
        let dir = std::env::temp_dir().join(format!("putty-spawn-shell-{}", std::process::id()));
        let bash = dir.join("Program Dir").join("bash.exe");
        std::fs::create_dir_all(bash.parent().expect("parent")).expect("mkdir");
        std::fs::write(&bash, b"").expect("write");
        profile.shell = Some(bash.display().to_string());
        let spec = profile.local_spawn_spec(&general(), 80, 24);
        assert_eq!(spec.program, bash.display().to_string());
        assert!(spec.args.is_empty());
        assert_eq!(spec.env.get("COLORTERM"), Some(&"truecolor".to_string()));
        assert_eq!(spec.env.get("TERM"), Some(&"xterm-256color".to_string()), "POSIX shell gets TERM");
        assert!(spec.env.get("COLUMNS").is_none(), "local shells resize via ConPTY");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn local_spawn_falls_back_to_general_then_path() {
        let mut profile = Profile { kind: crate::ProfileKind::Local, ..Default::default() };
        let mut gen = general();
        gen.default_shell = Some("pwsh.exe -NoLogo".into());
        let spec = profile.local_spawn_spec(&gen, 80, 24);
        assert_eq!(spec.program, "pwsh.exe");
        assert_eq!(spec.args, vec!["-NoLogo"]);
        assert!(spec.env.get("TERM").is_none(), "pwsh is not POSIX");

        gen.default_shell = None;
        let spec = profile.local_spawn_spec(&gen, 80, 24);
        let shell = Path::new(&spec.program).file_name().unwrap().to_str().unwrap();
        assert!(SHELL_SEARCH_ORDER.contains(&shell), "got {}", spec.program);
        assert!(spec.env.get("TERM").is_none());

        profile.shell = Some("   ".into());
        assert_eq!(profile.local_spawn_spec(&gen, 80, 24).program, spec.program);
    }

    #[test]
    fn shell_preference_precedes_path_order() {
        let dir = std::env::temp_dir().join(format!("putty-shell-order-{}", std::process::id()));
        let dirs = [dir.join("system"), dir.join("legacy"), dir.join("modern")];
        for d in &dirs {
            std::fs::create_dir_all(d).unwrap();
        }
        for (i, name) in [(0, "cmd.exe"), (1, "powershell.exe"), (2, "pwsh.exe"), (1, "pwsh.exe")] {
            let path = dirs[i].join(name);
            std::fs::write(&path, b"").unwrap();
            assert_eq!(find_in_dirs(SHELL_SEARCH_ORDER, &dirs), Some(path));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn command_profile_is_split_and_gets_columns() {
        let mut profile = Profile { kind: crate::ProfileKind::Command, ..Default::default() };
        profile.command = Some(r#"wsl.exe -d "Ubuntu 22.04" ~"#.into());
        let spec = profile.local_spawn_spec(&general(), 132, 43);
        assert_eq!(spec.program, "wsl.exe");
        assert_eq!(spec.args, vec!["-d", "Ubuntu 22.04", "~"]);
        assert_eq!(spec.env.get("COLORTERM"), Some(&"truecolor".to_string()));
        assert_eq!(spec.env.get("COLUMNS"), Some(&"132".to_string()));
        assert_eq!(spec.env.get("LINES"), Some(&"43".to_string()));
        assert!(spec.env.get("TERM").is_none());

        // Empty command falls back to the shell resolution.
        profile.command = Some("   ".into());
        let spec = profile.local_spawn_spec(&general(), 80, 24);
        assert!(spec.program.ends_with("cmd.exe") || spec.program.ends_with("pwsh.exe")
            || spec.program.ends_with("powershell.exe"));
    }

    #[test]
    fn command_line_splitting_matches_commandlinetoargvw() {
        assert_eq!(split_command_line(""), None);
        assert_eq!(split_command_line("   "), None);

        let (p, a) = split_command_line(r#"prog a "b  c" "d\"e" "\\srv\path""#).expect("split");
        assert_eq!(p, "prog");
        assert_eq!(a, vec!["a", "b  c", "d\"e", r"\\srv\path"]);

        // Trailing backslash before closing quote; multiple backslash runs.
        let (p, a) = split_command_line(r#""C:\dir with space\x.exe" /a\\b "-x""#).expect("split");
        assert_eq!(p, r"C:\dir with space\x.exe");
        assert_eq!(a, vec![r"/a\\b", "-x"]);

        // Quotes inside a word toggle quoting (MSVCRT behaviour).
        let (p, a) = split_command_line("abc\"def ghi\"jkl mno").expect("split");
        assert_eq!(p, "abcdef ghijkl");
        assert_eq!(a, vec!["mno"]);

        // 3 backslashes + quote = 1 backslash + literal quote.
        let (_, a) = split_command_line(r#"x "a\\\"b""#).expect("split");
        assert_eq!(a, vec![r#"a\"b"#]);

        // Unterminated quote still yields the accumulated text.
        let (p, a) = split_command_line("prog \"unclosed arg").expect("split");
        assert_eq!(p, "prog");
        assert_eq!(a, vec!["unclosed arg"]);
    }

    #[test]
    fn posix_detection() {
        assert!(is_posix_shell(r"C:\Program Files\Git\bin\bash.exe"));
        assert!(is_posix_shell("sh"));
        assert!(is_posix_shell(r"/usr/bin/zsh"));
        assert!(!is_posix_shell("pwsh.exe"));
        assert!(!is_posix_shell(r"C:\Windows\System32\cmd.exe"));
        assert!(!is_posix_shell("fish")); // not sh-compatible enough to need TERM
    }

    #[test]
    fn shell_spec_splitting() {
        // Unquoted path with spaces that exists on disk: whole string.
        let dir = std::env::temp_dir().join(format!("putty-shell-spec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let spaced = dir.join("Program Dir").join("bash.exe");
        std::fs::create_dir_all(spaced.parent().expect("parent")).expect("mkdir");
        std::fs::write(&spaced, b"").expect("write");
        let spaced_text = spaced.display().to_string();
        assert_eq!(
            split_shell_spec(&spaced_text),
            Some((spaced_text.clone(), vec![])),
            "existing file with spaces stays whole"
        );
        // Quoted path with spaces: argv rules.
        assert_eq!(
            split_shell_spec(&format!(r#""{spaced_text}""#)),
            Some((spaced_text, vec![]))
        );
        // Same shape but NOT a file: plain argv-split (unquoted spaces
        // separate arguments, exactly like CommandLineToArgvW).
        assert_eq!(
            split_shell_spec(r"C:\No Such Dir\bash.exe -l"),
            Some((
                r"C:\No".to_string(),
                vec!["Such".to_string(), r"Dir\bash.exe".to_string(), "-l".to_string()]
            ))
        );
        // Program with arguments.
        assert_eq!(
            split_shell_spec("pwsh.exe -NoLogo"),
            Some(("pwsh.exe".to_string(), vec!["-NoLogo".to_string()]))
        );
        assert_eq!(split_shell_spec("cmd.exe"), Some(("cmd.exe".to_string(), vec![])));
        assert_eq!(split_shell_spec("   "), None);
        assert_eq!(split_shell_spec(""), None);
        std::fs::remove_dir_all(&dir).ok();
    }
}
