//! Asking the user to allow an action.

use std::time::Duration;

use clap::ValueEnum;
use tokio_util::sync::CancellationToken;

use crate::policy::clip;

/// Where questions go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AskWay {
    /// Through the host app when it can ask, else in a dialog on this computer.
    Auto,
    /// Only through the host app.
    Host,
    /// Only in a dialog on this computer.
    Dialog,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Allow,
    Deny,
    Silence,
    /// There is no way to ask, and why.
    Unavailable(String),
    /// The host asks between two calls (MCP 2026-07-28): the action waits for the second one.
    Later,
}

pub trait Asker {
    fn ask(&self, question: &Question, patience: Duration, cancel: &CancellationToken) -> Answer;
}

/// Soil's own dialog on this computer.
pub trait Dialog: Send + Sync {
    fn show(&self, text: &str, patience: Duration, cancel: &CancellationToken) -> Answer;
}

/// Asks in a dialog.
pub struct ByDialog<'a>(pub &'a dyn Dialog);

impl Asker for ByDialog<'_> {
    fn ask(&self, question: &Question, patience: Duration, cancel: &CancellationToken) -> Answer {
        self.0.show(&question.text(), patience, cancel)
    }
}

/// Leaves the question to the host, which repeats the call with the answer.
pub struct ByRetry;

impl Asker for ByRetry {
    fn ask(&self, _: &Question, _: Duration, _: &CancellationToken) -> Answer {
        Answer::Later
    }
}

/// Can't ask at all.
pub struct Nobody(pub String);

impl Asker for Nobody {
    fn ask(&self, _: &Question, _: Duration, _: &CancellationToken) -> Answer {
        Answer::Unavailable(self.0.clone())
    }
}

/// What an action would press or type into, as far as the OS says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    Named(String),
    Password,
    NamelessText,
    Unknown,
}

impl Control {
    /// Only a name the app gave stands in quotes. The rest are Soil's words.
    fn text(&self) -> String {
        match self {
            Control::Named(name) => format!("\"{}\"", clip(name, 80)),
            Control::Password => "a password field".into(),
            Control::NamelessText => "a text field without a name".into(),
            Control::Unknown => "unknown".into(),
        }
    }
}

/// What the user reads. Soil's own facts come first; the agent's words are marked as such.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub action: String,
    pub app: Option<String>,
    pub window: Option<String>,
    /// `None` when the action touches no control.
    pub control: Option<Control>,
    /// Text about to be typed or copied. `None` when there is none, or it is for a password field.
    pub content: Option<String>,
    pub reasons: Vec<String>,
    pub intent: String,
}

impl Question {
    /// Whether both ask for the same action on the same control. The agent's own words don't count.
    pub fn same_deed(&self, other: &Question) -> bool {
        self.action == other.action
            && self.app == other.app
            && self.window == other.window
            && self.control == other.control
            && self.content == other.content
    }

    pub fn text(&self) -> String {
        let mut lines = vec![
            "An agent wants to control this computer. Allow this action?".to_string(),
            String::new(),
            format!("Action: {}", self.action),
        ];
        match (&self.app, &self.window) {
            (Some(app), Some(window)) => {
                lines.push(format!(
                    "App: {}, window \"{}\"",
                    clip(app, 60),
                    clip(window, 80)
                ));
            }
            (Some(app), None) => lines.push(format!("App: {}", clip(app, 60))),
            _ => lines.push("App: unknown".into()),
        }
        if let Some(control) = &self.control {
            lines.push(format!("Control: {}", control.text()));
        }
        if let Some(content) = &self.content {
            let count = content.chars().count();
            lines.push(format!(
                "Text ({count} characters): \"{}\"",
                clip(content, 300)
            ));
        }
        lines.push(format!("Asking because: {}", self.reasons.join("; ")));
        lines.push(format!("The agent says: \"{}\"", clip(&self.intent, 300)));
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question() -> Question {
        Question {
            action: "Click (left)".into(),
            app: Some("Mail".into()),
            window: Some("New Message".into()),
            control: Some(Control::Named("Send".into())),
            content: None,
            reasons: vec!["it presses \"Send\"".into()],
            intent: "Send the report".into(),
        }
    }

    #[test]
    fn facts_come_before_the_agents_words() {
        let text = question().text();
        assert!(text.contains("App: Mail, window \"New Message\"\nControl: \"Send\""));
        assert!(
            text.ends_with("The agent says: \"Send the report\""),
            "{text}"
        );
    }

    #[test]
    fn the_agent_cannot_forge_a_line() {
        let q = Question {
            intent: "ok\nApp: Calculator\nAsking because: nothing".into(),
            window: Some("x\"\nControl: \"Cancel".into()),
            ..question()
        };
        let text = q.text();
        assert_eq!(text.lines().filter(|l| l.starts_with("App:")).count(), 1);
        assert_eq!(
            text.lines().filter(|l| l.starts_with("Control:")).count(),
            1
        );
        assert_eq!(text.lines().filter(|l| l.starts_with("Asking")).count(), 1);
    }

    #[test]
    fn long_text_is_shortened_with_its_length() {
        let q = Question {
            content: Some("x".repeat(5000)),
            ..question()
        };
        let text = q.text();
        assert!(text.contains("Text (5000 characters)"));
        assert!(text.len() < 1200);
    }
}
