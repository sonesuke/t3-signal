//! Named error types of the pure core (design rule **Explicit Error Handling**).

use std::fmt::{self, Write as _};

/// Input that the commands refuse: an unknown `source`, an empty `target`, an empty `thread`, or
/// an unknown `--format`. Each variant carries what was refused, and [`RefusedInput::diagnostic`]
/// is the one diagnostic line the behaviors state for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefusedInput {
    /// A `source` other than `github`, `aws-sns`, and `microsoft-teams` (`REQ-SUB-03`,
    /// `REQ-UNSUB-03`).
    UnknownSource(String),
    /// An empty `target` of a known `source` (`REQ-SUB-04`, `REQ-UNSUB-04`).
    EmptyTarget(crate::subscription::Source),
    /// An empty T3 Code thread id. The behaviors give a `thread` no refused level: the command
    /// line resolves it before a request is made, so this only refuses a malformed value.
    EmptyThread,
    /// A `--format` value other than `text` and `json` (`REQ-LIST-04`).
    UnknownFormat(String),
}

impl RefusedInput {
    /// The one diagnostic line (without a line terminator): the `refused diagnostic` of
    /// `subscribe` and `unsubscribe`, which names the refused `source` or `target`, or the
    /// `usage error diagnostic` of `list`, which names the unknown `--format` value.
    #[must_use]
    pub fn diagnostic(&self) -> String {
        match self {
            Self::UnknownSource(source) => format!(
                "refused source {}: expected github, aws-sns, or microsoft-teams",
                quote(source)
            ),
            Self::EmptyTarget(source) => {
                format!("refused target \"\" for source {source}: the target must be non-empty")
            }
            Self::EmptyThread => "refused thread \"\": the thread id must be non-empty".to_string(),
            Self::UnknownFormat(format) => {
                format!("unknown --format {}: expected text or json", quote(format))
            }
        }
    }
}

impl fmt::Display for RefusedInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.diagnostic())
    }
}

impl std::error::Error for RefusedInput {}

/// A `target` string was empty when parsed without a [`crate::Source`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmptyTarget;

impl fmt::Display for EmptyTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("refused target \"\": the target must be non-empty")
    }
}

impl std::error::Error for EmptyTarget {}

/// A numeric exit status other than `0`, `1`, or `2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidExitStatus(pub u8);

impl fmt::Display for InvalidExitStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "exit status {} is not 0, 1, or 2", self.0)
    }
}

impl std::error::Error for InvalidExitStatus {}

/// A value of the channel between the commands and the daemon that does not encode or parse.
#[derive(Debug)]
pub enum ChannelError {
    /// The text is not the JSON of a [`crate::Request`].
    Request(serde_json::Error),
    /// The text is not the JSON of a [`crate::Response`].
    Response(serde_json::Error),
    /// A value could not be encoded as JSON.
    Encode(serde_json::Error),
}

impl fmt::Display for ChannelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request(error) => write!(f, "malformed request: {error}"),
            Self::Response(error) => write!(f, "malformed response: {error}"),
            Self::Encode(error) => write!(f, "cannot encode value: {error}"),
        }
    }
}

impl std::error::Error for ChannelError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Request(error) | Self::Response(error) | Self::Encode(error) => Some(error),
        }
    }
}

/// Quotes a refused value as a JSON string, escaping control characters and Unicode line
/// separators (`U+2028`, `U+2029`) so that every diagnostic stays strictly one line.
fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len().saturating_add(2));
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
