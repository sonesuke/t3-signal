//! The form of a `microsoft-teams` `target` and the URLs of one channel (pure module).
//!
//! A `target` of the source `microsoft-teams` is `<team-id>/<channel-id>`: the id Microsoft Graph
//! uses for the team, one `/`, and the id it uses for one channel of that team, for example
//! `02bd9fd6-8f93-4758-87c3-1fb7b40457c5/19:2f9d5efd-12f9-4c0b-9c83-ecb1a6f4b3e4_thread.tacv2`.
//! Each id is non-empty and has no whitespace and no control character; the channel id has no
//! `/`. A target of any other form is a value of [`MalformedTarget`].
//!
//! [`is_on_graph`] tells whether a `@odata.nextLink` or `@odata.deltaLink` of a page is on the
//! configured Microsoft Graph, which is the condition for sending it the bearer token.

use std::fmt;
use std::str::FromStr;

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

/// The path segments of a URL: `A-Z a-z 0-9 - . _ ~` are kept, every other byte is
/// percent-encoded (`:` and `@` of a channel id become `%3A` and `%40`).
const PATH_SEGMENT: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// A channel of Microsoft Teams: the two ids of a `microsoft-teams` target.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ChannelTarget {
    team_id: String,
    channel_id: String,
}

impl ChannelTarget {
    /// Parses a `target` of the source `microsoft-teams`.
    ///
    /// # Errors
    ///
    /// [`MalformedTarget`] when `value` is not `<team-id>/<channel-id>` with each id non-empty
    /// and without whitespace or a control character.
    pub fn parse(value: &str) -> Result<Self, MalformedTarget> {
        let (team_id, channel_id) = value.split_once('/').ok_or(MalformedTarget::NoSeparator)?;
        if team_id.is_empty() {
            return Err(MalformedTarget::EmptyTeamId);
        }
        if channel_id.is_empty() {
            return Err(MalformedTarget::EmptyChannelId);
        }
        if channel_id.contains('/') {
            return Err(MalformedTarget::ExtraSeparator);
        }
        if let Some(character) = team_id.chars().find(|c| is_forbidden(*c)) {
            return Err(MalformedTarget::InvalidCharacter {
                part: Part::TeamId,
                character,
            });
        }
        if let Some(character) = channel_id.chars().find(|c| is_forbidden(*c)) {
            return Err(MalformedTarget::InvalidCharacter {
                part: Part::ChannelId,
                character,
            });
        }
        Ok(Self {
            team_id: team_id.to_string(),
            channel_id: channel_id.to_string(),
        })
    }

    /// The id of the team.
    #[must_use]
    pub fn team_id(&self) -> &str {
        &self.team_id
    }

    /// The id of the channel.
    #[must_use]
    pub fn channel_id(&self) -> &str {
        &self.channel_id
    }

    /// The initial delta request of the channel,
    /// `{graph_base_url}/teams/{team-id}/channels/{channel-id}/messages/delta`: the request a
    /// round starts with when no delta link is kept, and the request that restarts the
    /// synchronization after `410 Gone` (`REQ-TEAMS-08`).
    #[must_use]
    pub fn initial_delta_url(&self, graph_base_url: &str) -> String {
        format!(
            "{}/teams/{}/channels/{}/messages/delta",
            graph_base_url.trim_end_matches('/'),
            utf8_percent_encode(&self.team_id, PATH_SEGMENT),
            utf8_percent_encode(&self.channel_id, PATH_SEGMENT)
        )
    }

    /// The deep link of one message of the channel in Microsoft Teams
    /// (<https://learn.microsoft.com/en-us/microsoftteams/platform/concepts/build-and-test/deep-links>):
    /// `{teams_base_url}/l/message/{channel-id}/{message-id}?groupId={team-id}&tenantId={tenant-id}`,
    /// with `/{reply-id}` after the message id for a reply. `none` of the message's link is
    /// built only when the message has neither a `webUrl` nor an `id`; see
    /// [`crate::message::Message::link`].
    #[must_use]
    pub fn message_url(
        &self,
        teams_base_url: &str,
        tenant_id: &str,
        message_id: &str,
        reply_id: Option<&str>,
    ) -> String {
        let channel = utf8_percent_encode(&self.channel_id, PATH_SEGMENT);
        let message = utf8_percent_encode(message_id, PATH_SEGMENT);
        let reply = reply_id
            .filter(|id| !id.is_empty())
            .map_or(String::new(), |id| {
                format!("/{}", utf8_percent_encode(id, PATH_SEGMENT))
            });
        format!(
            "{}/l/message/{channel}/{message}{reply}?groupId={}&tenantId={}",
            teams_base_url.trim_end_matches('/'),
            utf8_percent_encode(&self.team_id, PATH_SEGMENT),
            utf8_percent_encode(tenant_id, PATH_SEGMENT)
        )
    }
}

impl FromStr for ChannelTarget {
    type Err = MalformedTarget;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

impl fmt::Display for ChannelTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.team_id, self.channel_id)
    }
}

/// Whether `url` is on the Microsoft Graph that `graph_base_url` names: the same scheme and
/// the same authority (`host` or `host:port`, compared without case), and a path that is the
/// base's path or under it. The `@odata.nextLink` and `@odata.deltaLink` of a page are requested
/// with the bearer token only when this holds, so a link to another host never gets the token.
/// A base without a path accepts every path; a URL without `scheme://authority` is on no Graph.
#[must_use]
pub fn is_on_graph(graph_base_url: &str, url: &str) -> bool {
    let Some((base_scheme, base_authority, base_path)) =
        split_url(graph_base_url.trim_end_matches('/'))
    else {
        return false;
    };
    let Some((scheme, authority, path)) = split_url(url) else {
        return false;
    };
    scheme.eq_ignore_ascii_case(base_scheme)
        && authority.eq_ignore_ascii_case(base_authority)
        && (base_path == "/" || path == base_path || path.starts_with(&format!("{base_path}/")))
}

/// The `scheme`, the `authority`, and the path (with its leading `/`, without its query) of an
/// absolute URL `scheme://authority/path?query`; a URL with no scheme, no authority, or no
/// authority followed by `://` is `None`.
fn split_url(url: &str) -> Option<(&str, &str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let slash = rest.as_bytes().iter().position(|&b| b == b'/');
    let (authority, path) = match slash {
        Some(index) => rest.split_at(index),
        None => (rest, "/"),
    };
    if scheme.is_empty() || authority.is_empty() {
        return None;
    }
    let path = path.split('?').next().unwrap_or(path);
    Some((scheme, authority, path))
}

/// Whether `c` has no place in a team id or a channel id.
const fn is_forbidden(c: char) -> bool {
    c.is_whitespace() || c.is_control()
}

/// Which id of a target has the problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// The id before the `/`.
    TeamId,
    /// The id after the `/`.
    ChannelId,
}

/// A `target` of the source `microsoft-teams` that is not `<team-id>/<channel-id>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MalformedTarget {
    /// No `/` separates the team id from the channel id.
    NoSeparator,
    /// Nothing before the `/`.
    EmptyTeamId,
    /// Nothing after the `/`.
    EmptyChannelId,
    /// More than one `/`.
    ExtraSeparator,
    /// Whitespace or a control character in one of the two ids.
    InvalidCharacter { part: Part, character: char },
}

impl MalformedTarget {
    /// The one-line reason (without a line terminator).
    #[must_use]
    pub fn reason(&self) -> String {
        match self {
            Self::NoSeparator => "no \"/\" separates the team id from the channel id".to_string(),
            Self::EmptyTeamId => "the team id before \"/\" is empty".to_string(),
            Self::EmptyChannelId => "the channel id after \"/\" is empty".to_string(),
            Self::ExtraSeparator => "more than one \"/\"".to_string(),
            Self::InvalidCharacter { part, character } => {
                let part = match part {
                    Part::TeamId => "team id",
                    Part::ChannelId => "channel id",
                };
                format!("the {part} has a whitespace or control character {character:?}")
            }
        }
    }
}

impl fmt::Display for MalformedTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not <team-id>/<channel-id>: {}", self.reason())
    }
}

impl std::error::Error for MalformedTarget {}
