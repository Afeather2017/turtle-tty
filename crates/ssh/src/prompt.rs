//! Interactive prompts.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// One question for the user.
///
/// * `secret`: hide the input (passwords, passphrases).
/// * `default`: value to pre-fill, if any.
/// * `choices`: buttons `(label, value)`; the answer is the `value` of the
///   chosen button. `None` when the answer is free text.
///
/// The prompter returns `None` to cancel the connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptRequest {
    /// Short title of the dialog ("Password", "Host key", ...).
    pub title: String,
    /// The question or explanation, possibly several lines.
    pub message: String,
    /// Hide the text the user types.
    pub secret: bool,
    /// Text to pre-fill the input with.
    pub default: Option<String>,
    /// Buttons to offer instead of a text field.
    pub choices: Option<Vec<(String, String)>>,
}

/// Answer value for "yes" choices.
pub const ANSWER_YES: &str = "yes";
/// Answer value for "no" / cancel choices.
pub const ANSWER_NO: &str = "no";
/// Answer value for "accept this time only" choices.
pub const ANSWER_ONCE: &str = "once";
/// Answer value for "accept and replace the stored key" choices.
pub const ANSWER_REPLACE: &str = "replace";

impl PromptRequest {
    /// A plain (non-secret, free-text) question.
    pub fn new(title: impl Into<String>, message: impl Into<String>) -> Self {
        PromptRequest {
            title: title.into(),
            message: message.into(),
            secret: false,
            default: None,
            choices: None,
        }
    }

    /// Hides the typed text (passwords, passphrases).
    pub fn secret(mut self, secret: bool) -> Self {
        self.secret = secret;
        self
    }

    /// Pre-fills the answer.
    pub fn default(mut self, default: Option<String>) -> Self {
        self.default = default;
        self
    }

    /// Offers buttons `(label, value)` instead of a text field.
    pub fn choices(mut self, choices: Vec<(String, String)>) -> Self {
        self.choices = Some(choices);
        self
    }
}

/// Asks the user something while a connection is being established.
///
/// `prompt` is called from a background thread and must block until the
/// user answers; `None` cancels. Implementations must not use stdin/stderr:
/// show a dialog, or feed scripted answers.
pub trait Prompter: Send + Sync {
    /// Asks one question.
    fn prompt(&self, request: PromptRequest) -> Option<String>;
}

/// A [`Prompter`] with pre-programmed answers, in order. When no answer is
/// left it cancels (returns `None`). Clones share the answers and the log.
/// Meant for tests and automation.
#[derive(Clone)]
pub struct ScriptedPrompter {
    answers: Arc<Mutex<VecDeque<Option<String>>>>,
    log: Arc<Mutex<Vec<PromptRequest>>>,
}

impl std::fmt::Debug for ScriptedPrompter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the answers: they may be passwords.
        f.debug_struct("ScriptedPrompter")
            .field(
                "answers_left",
                &self.answers.lock().map(|a| a.len()).unwrap_or(0),
            )
            .field("requests", &self.requests().len())
            .finish()
    }
}

impl ScriptedPrompter {
    /// Answers are consumed in order; `None` in the list cancels that prompt.
    pub fn new(answers: Vec<Option<String>>) -> Self {
        ScriptedPrompter {
            answers: Arc::new(Mutex::new(answers.into())),
            log: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Cancels every prompt.
    pub fn cancel_all() -> Self {
        Self::new(Vec::new())
    }

    /// The questions asked so far.
    pub fn requests(&self) -> Vec<PromptRequest> {
        self.log.lock().map(|l| l.clone()).unwrap_or_default()
    }
}

impl Prompter for ScriptedPrompter {
    fn prompt(&self, request: PromptRequest) -> Option<String> {
        if let Ok(mut log) = self.log.lock() {
            log.push(request);
        }
        self.answers
            .lock()
            .ok()
            .and_then(|mut a| a.pop_front())
            .flatten()
    }
}
