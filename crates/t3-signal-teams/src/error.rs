//! The failures of the Microsoft Teams I/O adapter (design rule **Explicit Error Handling**).
//!
//! Every failure an input the daemon does not control can cause is a value of a named error
//! type carried in a [`Result`]: the error type of the module that detects the failure, wrapped
//! in [`AdapterError`] by the adapter. [`Adapter::poll`](crate::Adapter::poll) returns one value
//! per target, so a failure of one target is handled while the adapter goes on with the others
//! and with the next round.

use std::fmt;

use crate::delta::DeltaError;
use crate::message::{collapse_whitespace, excerpt};
use crate::target::{LinkError, MalformedTarget};
use crate::token::TokenError;

/// The most characters of the quoted link in the message of a link error.
const LINK_EXCERPT_LEN: usize = 240;

/// `url` as a Rust string literal (so a space, a line break, or a byte outside ASCII shows as
/// an escape and the message stays one line), cut to [`LINK_EXCERPT_LEN`] characters followed
/// by `…`.
fn quoted(url: &str) -> String {
    let escaped = format!("{url:?}");
    if escaped.chars().count() > LINK_EXCERPT_LEN {
        let mut out: String = escaped
            .chars()
            .take(LINK_EXCERPT_LEN.saturating_sub(1))
            .collect();
        out.push('…');
        out
    } else {
        escaped
    }
}

/// A failure of one round of polling one target.
#[derive(Debug)]
pub enum AdapterError {
    /// The target is not `<team-id>/<channel-id>`; no request was made for it.
    Target(MalformedTarget),
    /// The token endpoint gave no usable access token (`REQ-TEAMS-05`).
    Token(TokenError),
    /// A response of Microsoft Graph is not a page of a delta response.
    Page(DeltaError),
    /// Microsoft Graph answered a status the adapter does not handle: not 200, 410, or 429.
    /// `body` is the response body, with its whitespace collapsed and cut to one line.
    Status { status: u16, body: String },
    /// The request that restarted the synchronization after `410 Gone` got `410 Gone` too.
    /// No delta link is kept, so the next round is a new first synchronization.
    GoneAfterRestart,
    /// Microsoft Graph kept answering 429 after [`crate::MAX_THROTTLE_RETRIES`] retries
    /// (`REQ-TEAMS-06`).
    Throttled,
    /// A `@odata.nextLink` or `@odata.deltaLink` is not a URI the HTTP client can request (a
    /// space, a line break, a byte outside ASCII, no `scheme://authority`). It was neither
    /// followed nor kept, so it cannot fail every later round; the kept delta link is as it was.
    MalformedLink(String),
    /// A `@odata.nextLink` or `@odata.deltaLink` is not on the configured Microsoft Graph: another
    /// scheme or authority, or a path outside the base. It was not requested, so the bearer token
    /// did not reach another host; the kept delta link is as it was.
    ForeignLink(String),
    /// A round read `max_pages` pages ([`crate::Config::max_pages_per_round`]) without reaching
    /// `@odata.deltaLink`: the links do not advance. The kept delta link is as it was.
    TooManyPages { max_pages: usize },
    /// A request did not complete: no connection, a TLS failure, a timeout, or an invalid URL.
    Transport(ureq::Error),
}

impl fmt::Display for AdapterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Target(error) => write!(f, "the target is {error}"),
            Self::Token(error) => write!(f, "no access token: {error}"),
            Self::Page(error) => write!(f, "unexpected response of Microsoft Graph: {error}"),
            Self::Status { status, body } => {
                let text = collapse_whitespace(body);
                if text.is_empty() {
                    write!(f, "Microsoft Graph answered {status}")
                } else {
                    write!(f, "Microsoft Graph answered {status}: {}", excerpt(&text))
                }
            }
            Self::GoneAfterRestart => f.write_str(
                "Microsoft Graph answered 410 Gone again to the request that restarted the synchronization",
            ),
            Self::Throttled => write!(
                f,
                "Microsoft Graph kept answering 429 after {} retries",
                crate::MAX_THROTTLE_RETRIES
            ),
            Self::MalformedLink(url) => write!(
                f,
                "the link {} is not a URI the HTTP client can request",
                quoted(url)
            ),
            Self::ForeignLink(url) => write!(
                f,
                "the link {} is not on the configured Microsoft Graph",
                quoted(url)
            ),
            Self::TooManyPages { max_pages } => write!(
                f,
                "the round read {max_pages} pages without reaching @odata.deltaLink"
            ),
            Self::Transport(error) => write!(f, "the request did not complete: {error}"),
        }
    }
}

impl std::error::Error for AdapterError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Target(error) => Some(error),
            Self::Token(error) => Some(error),
            Self::Page(error) => Some(error),
            Self::Transport(error) => Some(error),
            Self::Status { .. }
            | Self::GoneAfterRestart
            | Self::Throttled
            | Self::MalformedLink(_)
            | Self::ForeignLink(_)
            | Self::TooManyPages { .. } => None,
        }
    }
}

impl From<DeltaError> for AdapterError {
    fn from(error: DeltaError) -> Self {
        Self::Page(error)
    }
}

impl From<LinkError> for AdapterError {
    fn from(error: LinkError) -> Self {
        match error {
            LinkError::Malformed(url) => Self::MalformedLink(url),
            LinkError::Foreign(url) => Self::ForeignLink(url),
        }
    }
}

impl From<MalformedTarget> for AdapterError {
    fn from(error: MalformedTarget) -> Self {
        Self::Target(error)
    }
}

impl From<TokenError> for AdapterError {
    fn from(error: TokenError) -> Self {
        Self::Token(error)
    }
}
