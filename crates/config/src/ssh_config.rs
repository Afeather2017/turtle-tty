//! Importer for OpenSSH client configuration (`~/.ssh/config`).
//!
//! Semantics follow `ssh_config(5)`: options apply to the first block whose
//! `Host` patterns match the alias, and the *first* obtained value wins
//! (later blocks cannot override earlier ones). Patterns support `*`, `?`
//! and `!` negation, comma-separated. `Match` blocks are evaluated for the
//! simple criteria `all`, `host`, `originalhost`, `user`, `localuser`
//! (with `!` negation); any other criterion (`exec`, `canonical`, …) marks
//! the whole block unsupported and it is skipped with a warning.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::{Config, Profile, ProfileKind};

/// Result of an OpenSSH config import.
#[derive(Clone, Debug, Default)]
pub struct SshConfigImport {
    pub config: Config,
    pub report: crate::putty_import::ImportReport,
}

/// Imports profiles from an OpenSSH config file. One profile is created per
/// explicit alias (patterns containing `*` or `?` never create profiles on
/// their own, but their options still apply to matching aliases).
pub fn import_ssh_config(path: &Path) -> SshConfigImport {
    let mut out = SshConfigImport {
        report: crate::putty_import::ImportReport {
            source: path.display().to_string(),
            ..Default::default()
        },
        config: Config::default(),
    };
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => {
            out.report
                .warnings
                .push(format!("cannot read {}: {e}", path.display()));
            return out;
        }
    };
    let blocks = parse_blocks(&text, &mut out.report);
    apply_blocks(blocks, &mut out);
    out
}

/// One `Host` / `Match` block with its options.
struct Block {
    /// Host patterns (empty for Match blocks).
    patterns: Vec<String>,
    /// Match criteria, as (criterion, argument) pairs; `all` has no argument.
    criteria: Vec<(String, String)>,
    /// True when some criterion could not be evaluated (`exec`, `final`, …).
    unsupported: bool,
    options: Vec<(String, String)>,
}

/// Splits the file into blocks, expanding `~` and resolving nothing else.
fn parse_blocks(text: &str, report: &mut crate::putty_import::ImportReport) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut current: Option<Block> = None;

    for (line_no, raw) in text.lines().enumerate() {
        let line = strip_comment(raw).trim().to_string();
        if line.is_empty() {
            continue;
        }
        let tokens = tokenize(&line);
        if tokens.is_empty() {
            continue;
        }
        let keyword = tokens[0].to_ascii_lowercase();
        let args = &tokens[1..];

        if keyword == "host" {
            if let Some(block) = current.take() {
                blocks.push(block);
            }
            current = Some(Block {
                patterns: args.iter().map(|s| s.to_string()).collect(),
                criteria: Vec::new(),
                unsupported: false,
                options: Vec::new(),
            });
            continue;
        }
        if keyword == "match" {
            if let Some(block) = current.take() {
                blocks.push(block);
            }
            let mut criteria = Vec::new();
            let mut unsupported = false;
            let mut unsupported_criterion: Option<String> = None;
            let mut i = 0;
            while i < args.len() {
                let criterion = args[i].to_ascii_lowercase();
                let value = args.get(i + 1).cloned().unwrap_or_default();
                match criterion.as_str() {
                    "all" => {
                        criteria.push((criterion, String::new()));
                        i += 1;
                    }
                    "host" | "originalhost" | "user" | "localuser" => {
                        criteria.push((criterion, value.to_string()));
                        i += 2;
                    }
                    "final" | "canonical" => {
                        unsupported = true;
                        unsupported_criterion.get_or_insert(criterion);
                        i += 1;
                    }
                    // `!`-prefixed criteria and anything unknown.
                    _ => {
                        unsupported = true;
                        unsupported_criterion.get_or_insert(criterion);
                        i += 2; // assume a value follows
                    }
                }
            }
            if let Some(criterion) = unsupported_criterion {
                report.warnings.push(format!(
                    "{}:{}: Match block with unsupported criterion {:?} skipped",
                    report.source,
                    line_no + 1,
                    criterion
                ));
            }
            current = Some(Block { patterns: Vec::new(), criteria, unsupported, options: Vec::new() });
            continue;
        }

        // An option line inside (or before!) any block.
        let value = args.join(" ");
        match &mut current {
            Some(block) => {
                if is_known_option(&keyword) {
                    block.options.push((keyword, value));
                } else {
                    // Note the *original* spelling in the warning.
                    report
                        .warnings
                        .push(format!("{}:{}: option {keyword:?} is not imported", report.source, line_no + 1));
                }
            }
            None => report
                .warnings
                .push(format!("{}:{}: option before any Host/Match block ignored", report.source, line_no + 1)),
        }
    }
    if let Some(block) = current.take() {
        blocks.push(block);
    }
    blocks
}

/// Options this importer understands.
fn is_known_option(keyword: &str) -> bool {
    matches!(
        keyword,
        "hostname" | "user" | "port" | "identityfile" | "proxyjump"
    )
}

/// Whether an alias matches a block: any non-negated pattern matches, and
/// no negated pattern matches (OpenSSH: negated patterns win over
/// positive ones for the same block).
fn block_matches_alias(block: &Block, alias: &str) -> bool {
    if !block.patterns.is_empty() {
        let mut any_positive = false;
        for pattern in &block.patterns {
            let (negated, pattern) = match pattern.strip_prefix('!') {
                Some(rest) => (true, rest),
                None => (false, pattern.as_str()),
            };
            let matched = pattern_glob_matches(pattern, alias);
            if negated && matched {
                return false;
            }
            if !negated && matched {
                any_positive = true;
            }
        }
        if !any_positive {
            return false;
        }
    }
    if block.unsupported {
        return false;
    }
    for (criterion, value) in &block.criteria {
        match criterion.as_str() {
            "all" => continue,
            "host" | "originalhost" => {
                // `!pattern` inside the value negates this criterion.
                let matched = match value.strip_prefix('!') {
                    Some(pattern) => !pattern_glob_matches(pattern, alias),
                    None => pattern_glob_matches(value, alias),
                };
                if !matched {
                    return false;
                }
            }
            "localuser" => {
                if !value.eq_ignore_ascii_case(&current_username()) {
                    return false;
                }
            }
            // `user` names the *remote* login, which does not exist at
            // import time: conservatively treat it as not matching.
            "user" => return false,
            _ => return false, // defensive; `unsupported` already filters
        }
    }
    true
}

/// Shell-style glob: `*` matches any run, `?` any single character.
fn pattern_glob_matches(pattern: &str, text: &str) -> bool {
    fn inner(p: &[u8], t: &[u8]) -> bool {
        match (p.first(), t.first()) {
            (None, None) => true,
            (Some(b'*'), _) => {
                for i in 0..=t.len() {
                    if inner(&p[1..], &t[i..]) {
                        return true;
                    }
                }
                false
            }
            (Some(b'?'), Some(_)) => inner(&p[1..], &t[1..]),
            (Some(&c), Some(&d)) => c.eq_ignore_ascii_case(&d) && inner(&p[1..], &t[1..]),
            _ => false,
        }
    }
    inner(pattern.as_bytes(), text.as_bytes())
}

fn current_username() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| "user".to_string())
}

/// Applies the parsed blocks in file order: for every explicit alias, the
/// first obtained value of each option wins.
fn apply_blocks(blocks: Vec<Block>, out: &mut SshConfigImport) {
    // Collect all explicit aliases in order of first appearance.
    let mut aliases: Vec<String> = Vec::new();
    for block in &blocks {
        for pattern in &block.patterns {
            if !pattern.contains('*') && !pattern.contains('?') && !pattern.starts_with('!') {
                let alias = pattern.to_string();
                if !aliases.iter().any(|a| a.eq_ignore_ascii_case(&alias)) {
                    aliases.push(alias);
                }
            } else if pattern.contains('*') || pattern.contains('?') {
                // Report wildcard-only blocks once, at info level.
                if aliases.is_empty() && out.report.imported.is_empty() {
                    // (no-op: wildcards are normal, not worth reporting)
                }
            }
        }
    }

    let mut profiles: BTreeMap<String, Profile> = BTreeMap::new();
    for alias in &aliases {
        let mut profile = Profile { kind: ProfileKind::Ssh, host: Some(alias.clone()), ..Profile::default() };
        let mut identities: Vec<PathBuf> = Vec::new();
        let mut seen: Vec<String> = Vec::new();

        for block in &blocks {
            if !block_matches_alias(block, alias) {
                continue;
            }
            for (keyword, value) in &block.options {
                if seen.iter().any(|s| s == keyword) {
                    continue; // first obtained value wins
                }
                match keyword.as_str() {
                    "hostname" => {
                        let expanded = value.replace("%h", alias);
                        if !expanded.trim().is_empty() {
                            profile.host = Some(expanded);
                            seen.push(keyword.clone());
                        }
                    }
                    "user" => {
                        if !value.trim().is_empty() {
                            profile.user = Some(value.trim().to_string());
                            seen.push(keyword.clone());
                        }
                    }
                    "port" => match value.trim().parse::<u16>() {
                        Ok(port @ 1..=65535) => {
                            profile.port = Some(port);
                            seen.push(keyword.clone());
                        }
                        _ => out.report.warnings.push(format!(
                            "{alias}: invalid port {value:?}; using the default"
                        )),
                    },
                    "identityfile" => {
                        let expanded = expand_tilde(value.trim());
                        if let Some(expanded) = expanded {
                            identities.push(expanded);
                        }
                        // Multiple IdentityFiles are legal (tried in order);
                        // we keep the first but remember we saw the option
                        // so later ones do not override it.
                        seen.push(keyword.clone());
                    }
                    "proxyjump" => {
                        let target = value.trim();
                        if target.is_empty() {
                            continue;
                        }
                        // An alias we know becomes a profile reference;
                        // anything else is kept as a raw host spec.
                        let known = aliases.iter().any(|a| a.eq_ignore_ascii_case(target));
                        profile.jump = Some(target.to_string());
                        if !known {
                            out.report.warnings.push(format!(
                                "{alias}: ProxyJump {target:?} is not a profile name; kept as a raw host spec"
                            ));
                        }
                        seen.push(keyword.clone());
                    }
                    _ => {}
                }
            }
        }
        if let Some(first) = identities.first() {
            profile.identity = Some(first.clone());
        }
        profiles.insert(alias.clone(), profile);
    }

    // Names starting with '-' or containing only whitespace cannot be
    // meaningfully referenced; report them instead of importing.
    let junk: Vec<String> = profiles
        .keys()
        .filter(|a| a.trim().is_empty() || a.starts_with('-'))
        .cloned()
        .collect();
    for name in junk {
        profiles.remove(&name);
        out.report.skipped.push((name, "alias is not usable as a profile name".into()));
    }

    out.report.imported = profiles.keys().cloned().collect();
    out.config.profiles = profiles;
}

/// Removes `#` comments, respecting the fact that they must start outside
/// of quotes (OpenSSH only treats unquoted `#` at the start of a token as a
/// comment; inside-argument `#` is rare — we cut at the first unquoted `#`).
fn strip_comment(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'#') => {
                out.push('#');
                chars.next();
            }
            '"' => {
                in_quotes = !in_quotes;
                out.push(c);
            }
            '#' if !in_quotes => break,
            _ => out.push(c),
        }
    }
    out
}

/// Splits a line into whitespace-separated tokens, honouring double quotes
/// (OpenSSH config uses them for values containing spaces).
fn tokenize(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'"') => {
                current.push('"');
                has_token = true;
                chars.next();
            }
            '\\' if chars.peek() == Some(&'\\') => {
                current.push('\\');
                has_token = true;
                chars.next();
            }
            '"' => {
                in_quotes = !in_quotes;
                has_token = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if has_token {
                    tokens.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            c => {
                current.push(c);
                has_token = true;
            }
        }
    }
    if has_token || !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Expands a leading `~` (and `~/`) to the user's home directory.
fn expand_tilde(value: &str) -> Option<PathBuf> {
    if value == "~" {
        return home_dir();
    }
    if let Some(rest) = value.strip_prefix("~/") {
        return home_dir().map(|home| home.join(rest));
    }
    Some(PathBuf::from(value))
}

fn home_dir() -> Option<PathBuf> {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("putty-sshcfg-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn import_text(tag: &str, text: &str) -> SshConfigImport {
        let dir = temp_dir(tag);
        let path = dir.join("config");
        std::fs::write(&path, text).expect("write fixture");
        let result = import_ssh_config(&path);
        std::fs::remove_dir_all(&dir).ok();
        result
    }

    #[test]
    fn imports_explicit_aliases_and_wildcard_defaults() {
        let result = import_text(
            "basic",
            "\
# global defaults
Host *
    Compression yes
    ServerAliveInterval 42

# the web box
Host web
    HostName web.example.de
    User deploy
    Port 2222
    IdentityFile ~/.ssh/web_ed25519

Host db
    hostname 192.168.2.97
    user root

Host bastion
    HostName bastion.example.com

Host web
    Port 2200
",
        );
        let profiles = &result.config.profiles;
        assert_eq!(profiles.len(), 3, "wildcard Host * creates no profile");
        let web = &profiles["web"];
        assert_eq!(web.host, Some("web.example.de".into()));
        assert_eq!(web.user, Some("deploy".into()));
        assert_eq!(web.port, Some(2222), "first obtained value wins");
        assert_eq!(web.identity, Some(PathBuf::from(format!("{}/.ssh/web_ed25519", home_dir().expect("home").display()))));
        assert_eq!(profiles["db"].host, Some("192.168.2.97".into()));
        assert_eq!(profiles["db"].user, Some("root".into()));
        // Bastion has an explicit HostName; it replaces the alias as host.
        assert_eq!(profiles["bastion"].host, Some("bastion.example.com".into()));
        assert_eq!(result.report.imported, ["bastion", "db", "web"]);
        // Unknown options are reported, not imported.
        assert!(
            result.report.warnings.iter().any(|w| w.contains("compression")),
            "{:?}",
            result.report.warnings
        );
        assert!(result.report.warnings.iter().any(|w| w.contains("serveraliveinterval")));
    }

    #[test]
    fn match_blocks_and_negation() {
        let result = import_text(
            "match",
            "\
Match user deploy
    Port 2222

Match user deploy host !web
    Port 2323

Match host web
    User webby

Match exec \"ping -c1 %h\"
    Port 2400

Match final
    Port 2500

Host web
Host db
    User root
",
        );
        let profiles = &result.config.profiles;
        // web: `Match user deploy` cannot match (remote user unknown at
        // import time), `Match host web` matches -> user webby.
        assert_eq!(profiles["web"].user, Some("webby".into()));
        assert_ne!(profiles["web"].port, Some(2400), "exec Match must be skipped");
        assert_ne!(profiles["web"].port, Some(2500), "final Match must be skipped");
        assert_eq!(profiles["db"].user, Some("root".into()));
        // exec/final blocks reported as unsupported.
        assert!(
            result
                .report
                .warnings
                .iter()
                .any(|w| w.contains("unsupported criterion \"exec\"")),
            "{:?}",
            result.report.warnings
        );
        assert!(result.report.warnings.iter().any(|w| w.contains("\"final\"")));
    }

    #[test]
    fn match_negated_host_criterion() {
        let result = import_text(
            "matchneg",
            "\
Match host !web
    Port 2222

Host web
Host db
",
        );
        let profiles = &result.config.profiles;
        assert_eq!(profiles["web"].port, None, "!web must not match web");
        assert_eq!(profiles["db"].port, Some(2222), "!web must match db");
    }

    #[test]
    fn proxyjump_and_identityfile() {
        let result = import_text(
            "jump",
            "\
Host bastion
    HostName bastion.example.com

Host web
    HostName web.example.de
    ProxyJump bastion
    IdentityFile ~/.ssh/one
    IdentityFile ~/.ssh/two

Host other
    ProxyJump jump.example.com:2222
",
        );
        let profiles = &result.config.profiles;
        assert_eq!(profiles["web"].jump, Some("bastion".into()));
        assert_eq!(
            profiles["web"].identity,
            Some(PathBuf::from(format!("{}/.ssh/one", home_dir().expect("home").display())))
        );
        // Non-alias ProxyJump kept as raw spec + warning.
        assert_eq!(profiles["other"].jump, Some("jump.example.com:2222".into()));
        assert!(result.report.warnings.iter().any(|w| w.contains("jump.example.com")));
    }

    #[test]
    fn quoted_values_and_comments() {
        let result = import_text(
            "quotes",
            "\
Host \"my server\"
    HostName 10.0.0.9 # trailing comment
    # full line comment
    User \"ops #2\"
",
        );
        let profiles = &result.config.profiles;
        assert_eq!(profiles["my server"].host, Some("10.0.0.9".into()));
        assert_eq!(profiles["my server"].user, Some("ops #2".into()));
    }

    #[test]
    fn invalid_values_and_unreadable_file() {
        let result = import_text(
            "invalid",
            "\
Host bad
    Port not-a-number
",
        );
        assert_eq!(result.config.profiles["bad"].port, None);
        assert!(result.report.warnings.iter().any(|w| w.contains("invalid port")));

        let dir = temp_dir("unreadable");
        let missing = dir.join("does-not-exist");
        let result = import_ssh_config(&missing);
        assert!(result.config.profiles.is_empty());
        assert_eq!(result.report.warnings.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn glob_and_negation_patterns() {
        assert!(pattern_glob_matches("web*", "web01"));
        assert!(pattern_glob_matches("web0?", "web01"));
        assert!(!pattern_glob_matches("web0?", "web012"));
        assert!(pattern_glob_matches("*", "anything"));
        assert!(pattern_glob_matches("WEB*", "web01"), "host matching is case-insensitive");
    }
}
