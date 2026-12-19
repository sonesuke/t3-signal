//! Change detection of Microsoft Teams (pure module, `REQ-TEAMS-08`).
//!
//! Microsoft Graph answers a delta request with a page: `value`, the messages that changed, and
//! either `@odata.nextLink`, when more pages remain, or `@odata.deltaLink`, which reports the
//! changes after the page's state. From the kept delta link and one fetched page,
//! [`detect`] decides which messages are changes and what URL to request next:
//!
//! - No delta link is kept: this is the first synchronization of the target. Every page is read
//!   and no message is a change; the `@odata.deltaLink` of the last page is kept.
//! - A delta link is kept: every message of every page that is not `@removed` is a change, and
//!   the `@odata.deltaLink` of the last page replaces the kept one.

use std::fmt;

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::message::Message;

/// What the adapter keeps for one target between rounds: the `@odata.deltaLink` of the last
/// round that reached it, when a round did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeltaState {
    delta_link: Option<String>,
}

impl DeltaState {
    /// The state of a target never read: the next round is its first synchronization.
    #[must_use]
    pub const fn new() -> Self {
        Self { delta_link: None }
    }

    /// The state after a round that reached `delta_link`.
    #[must_use]
    pub fn with_delta_link(delta_link: impl Into<String>) -> Self {
        Self {
            delta_link: Some(delta_link.into()),
        }
    }

    /// The kept `@odata.deltaLink`.
    #[must_use]
    pub fn delta_link(&self) -> Option<&str> {
        self.delta_link.as_deref()
    }

    /// Whether no delta link is kept, so that the next round is the first synchronization of
    /// the target.
    #[must_use]
    pub fn is_initial(&self) -> bool {
        self.delta_link.is_none()
    }

    /// The URL the next round starts with: the kept delta link, or `initial` (the initial delta
    /// request of the target) when none is kept.
    #[must_use]
    pub fn start_url<'a>(&'a self, initial: &'a str) -> &'a str {
        self.delta_link.as_deref().unwrap_or(initial)
    }
}

/// One page of a delta response, as Microsoft Graph sent it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeltaPage {
    /// `@odata.nextLink`: the request of the next page of this round.
    pub next_link: Option<String>,
    /// `@odata.deltaLink`: the request of the next round; the page is the last of this round.
    pub delta_link: Option<String>,
    /// `value`: the messages of the page, in the order of the page.
    pub messages: Vec<Message>,
}

impl DeltaPage {
    /// Parses the body of a delta response. `value` must be an array of objects and the two
    /// links, when present, must be strings; a page that has both links or none is not refused
    /// here but by [`detect`].
    ///
    /// # Errors
    ///
    /// [`DeltaError::Json`] when `body` is not the JSON of a page.
    pub fn parse(body: &str) -> Result<Self, DeltaError> {
        #[derive(Deserialize)]
        struct Raw {
            #[serde(rename = "@odata.nextLink")]
            next_link: Option<String>,
            #[serde(rename = "@odata.deltaLink")]
            delta_link: Option<String>,
            #[serde(default)]
            value: Vec<Map<String, Value>>,
        }
        let raw: Raw = serde_json::from_str(body).map_err(DeltaError::Json)?;
        Ok(Self {
            next_link: raw.next_link,
            delta_link: raw.delta_link,
            messages: raw.value.into_iter().map(Message::new).collect(),
        })
    }
}

/// What URL to request after a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// More pages remain in this round: request this `@odata.nextLink` as it is.
    More(String),
    /// This page is the last of the round: keep this `@odata.deltaLink` for the next round.
    Complete(String),
}

/// The decision for one page.
#[derive(Debug, Clone, PartialEq)]
pub struct Detection {
    /// The messages of the page that are changes, in the order of the page: none during the
    /// first synchronization; otherwise every message not marked `@removed`.
    pub messages: Vec<Message>,
    /// What to request next.
    pub next: Next,
}

/// Decides, from the kept `state` and the fetched `page`, which messages of the page are
/// changes and what URL to request next.
///
/// # Errors
///
/// [`DeltaError::NoLink`] when the page has neither link, [`DeltaError::BothLinks`] when it has
/// both, and [`DeltaError::EmptyLink`] when a link is the empty string.
pub fn detect(state: &DeltaState, page: DeltaPage) -> Result<Detection, DeltaError> {
    let next = match (page.next_link, page.delta_link) {
        (Some(next), None) if !next.is_empty() => Next::More(next),
        (None, Some(delta)) if !delta.is_empty() => Next::Complete(delta),
        (None, None) => return Err(DeltaError::NoLink),
        (Some(_), Some(_)) => return Err(DeltaError::BothLinks),
        (Some(_), None) | (None, Some(_)) => return Err(DeltaError::EmptyLink),
    };
    let messages = if state.is_initial() {
        Vec::new()
    } else {
        page.messages
            .into_iter()
            .filter(|message| !message.is_removed())
            .collect()
    };
    Ok(Detection { messages, next })
}

/// A response of Microsoft Graph that is not a page of a delta response.
#[derive(Debug)]
pub enum DeltaError {
    /// The body is not the JSON of a page.
    Json(serde_json::Error),
    /// The page has neither `@odata.nextLink` nor `@odata.deltaLink`.
    NoLink,
    /// The page has both links.
    BothLinks,
    /// A link is the empty string.
    EmptyLink,
}

impl fmt::Display for DeltaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(error) => write!(f, "not the JSON of a delta page: {error}"),
            Self::NoLink => {
                f.write_str("the delta page has neither @odata.nextLink nor @odata.deltaLink")
            }
            Self::BothLinks => {
                f.write_str("the delta page has both @odata.nextLink and @odata.deltaLink")
            }
            Self::EmptyLink => f.write_str("a link of the delta page is empty"),
        }
    }
}

impl std::error::Error for DeltaError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Json(error) => Some(error),
            Self::NoLink | Self::BothLinks | Self::EmptyLink => None,
        }
    }
}
