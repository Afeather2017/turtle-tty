//! A tiny argument scanner: `--flag value`, `--flag=value`, bare `--flag`,
//! and positional arguments, in any order (except that the first positional
//! is the subcommand).

use std::collections::BTreeMap;
use std::ffi::OsString;

/// Parsed command-line arguments.
#[derive(Debug, Default, Clone)]
pub struct Args {
    /// Positional arguments (`positional[0]` is the subcommand).
    pub positional: Vec<String>,
    flags: BTreeMap<String, Vec<String>>,
}

impl Args {
    pub fn check_flags(&self, allowed: &[&str]) -> Result<(), crate::CliError> {
        if let Some(key) = self.flags.keys().find(|k| !allowed.contains(&k.as_str())) {
            return Err(crate::CliError::usage(format!("unknown option --{key}")));
        }
        Ok(())
    }
    /// Scans `args` (arguments after the executable name). Non-UTF-8
    /// arguments are lossily converted (paths in this CLI are textual
    /// anyway).
    pub fn parse(args: &[OsString]) -> Args {
        let mut out = Args::default();
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            let text = arg.to_string_lossy().into_owned();
            if let Some(rest) = text.strip_prefix("--") {
                if let Some((name, value)) = rest.split_once('=') {
                    out.flags
                        .entry(name.to_string())
                        .or_default()
                        .push(value.to_string());
                } else {
                    // A following non-flag argument is this flag's value.
                    let next = iter.clone().next();
                    let takes_value = next
                        .map(|n| !n.to_string_lossy().starts_with("--"))
                        .unwrap_or(false);
                    if takes_value {
                        match iter.next() {
                            Some(value) => out
                                .flags
                                .entry(rest.to_string())
                                .or_default()
                                .push(value.to_string_lossy().into_owned()),
                            // A trailing `--flag` with no value is a bare flag.
                            None => {
                                out.flags.entry(rest.to_string()).or_default();
                            }
                        }
                    } else {
                        out.flags.entry(rest.to_string()).or_default();
                    }
                }
            } else {
                out.positional.push(text);
            }
        }
        out
    }

    /// True when the flag was given (with or without a value).
    pub fn has(&self, name: &str) -> bool {
        self.flags.contains_key(name)
    }

    /// The first value of `--name` (or `--name=value`).
    pub fn value(&self, name: &str) -> Option<&str> {
        self.flags
            .get(name)
            .and_then(|values| values.first())
            .map(String::as_str)
    }

    /// All values given for `--name` (repeatable flags, e.g. `--key K`).
    pub fn values(&self, name: &str) -> &[String] {
        self.flags.get(name).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Positional arguments from index `from` on.
    pub fn positional_from(&self, from: usize) -> &[String] {
        self.positional.get(from..).unwrap_or(&[])
    }

    /// The value of `--name` parsed as an integer; `None` when the flag is
    /// absent, `Err` when it does not parse (reported as usage).
    pub fn int_value(&self, name: &str) -> Result<Option<i64>, String> {
        match self.value(name) {
            None => Ok(None),
            Some(text) => text
                .parse::<i64>()
                .map(Some)
                .map_err(|_| format!("--{name} needs an integer, got {text:?}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn scans_flags_and_positionals() {
        let args = Args::parse(&os(&[
            "capture",
            "s1",
            "--scrollback",
            "5",
            "--json",
            "--no-trim",
        ]));
        assert_eq!(args.positional, vec!["capture", "s1"]);
        assert_eq!(args.value("scrollback"), Some("5"));
        assert!(args.has("json"));
        assert!(args.has("no-trim"));
        assert!(!args.has("last-command"));
    }

    #[test]
    fn equals_form_and_repeats() {
        let args = Args::parse(&os(&["send", "s", "--text=hi", "--key", "a", "--key", "b"]));
        assert_eq!(args.value("text"), Some("hi"));
        assert_eq!(args.values("key"), &["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn flag_without_value_before_next_flag() {
        let args = Args::parse(&os(&["wait", "s", "re", "--absent", "--timeout", "2"]));
        assert!(args.has("absent"));
        assert_eq!(args.value("timeout"), Some("2"));
        assert_eq!(args.positional, vec!["wait", "s", "re"]);
    }
}
