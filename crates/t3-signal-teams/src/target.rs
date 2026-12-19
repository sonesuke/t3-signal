//! The form of a `microsoft-teams` `target` and the URLs of one channel (pure module).
//!
//! A `target` of the source `microsoft-teams` is `<team-id>/<channel-id>`: the id Microsoft Graph
//! uses for the team, one `/`, and the id it uses for one channel of that team, for example
//! `02bd9fd6-8f93-4758-87c3-1fb7b40457c5/19:2f9d5efd-12f9-4c0b-9c83-ecb1a6f4b3e4_thread.tacv2`.
//! Each id is non-empty and has no whitespace and no control character; the channel id has no
//! `/`. A target of any other form is a value of [`MalformedTarget`].
//!
//! [`check_link`] tells whether a `@odata.nextLink` or `@odata.deltaLink` of a page may be
//! followed or kept: it must parse with the URI parser of the HTTP client, and be on the
//! configured Microsoft Graph. A link that fails is a value of [`LinkError`].

use std::fmt;
use std::str::FromStr;

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use ureq::http::Uri;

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

/// Why a `@odata.nextLink` or `@odata.deltaLink` of a page is neither followed nor kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    /// Not a URI the HTTP client can request: a character no request can carry (a space, a line
    /// break, a byte outside ASCII), or a form its parser refuses (no `scheme://authority`, a
    /// path that does not start with `/`).
    Malformed(String),
    /// A URI that is not on the configured Microsoft Graph: another scheme or authority, or a
    /// path outside the base path. A URI without scheme or authority, such as `/v1.0/teams`, is
    /// `Foreign` too.
    Foreign(String),
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(url) => write!(f, "not a URI the HTTP client can request: {url:?}"),
            Self::Foreign(url) => {
                write!(f, "not on the configured Microsoft Graph: {url:?}")
            }
        }
    }
}

impl std::error::Error for LinkError {}

/// Checks the link `url` of a page before the adapter follows or keeps it.
///
/// `url` must be ASCII and must parse with the URI parser of the HTTP client (`http::Uri`, the
/// one `ureq` parses a request target with), so that a link with a character no request can carry
/// is refused here instead of failing every later request (`http::Uri` alone accepts bytes outside
/// ASCII, which a request line cannot carry unencoded); and it must be on the Microsoft Graph that
/// `graph_base_url` names: the same scheme, the same authority (`host` or `host:port`, compared
/// without case), and a path that is the base's path or under it. The query of `url` is not read
/// or changed: the state tokens in it are opaque and the adapter requests the link as it was
/// given. A base without a path accepts every path.
///
/// # Errors
///
/// [`LinkError::Malformed`] when `url` has a byte outside ASCII or does not parse;
/// [`LinkError::Foreign`] when `url` parses but is not on the configured Microsoft Graph, which
/// is also the answer for every link when `graph_base_url` does not parse.
pub fn check_link(graph_base_url: &str, url: &str) -> Result<(), LinkError> {
    if !url.is_ascii() {
        return Err(LinkError::Malformed(url.to_string()));
    }
    let link: Uri = url
        .parse()
        .map_err(|_| LinkError::Malformed(url.to_string()))?;
    let Ok(base): Result<Uri, _> = graph_base_url.trim_end_matches('/').parse() else {
        return Err(LinkError::Foreign(url.to_string()));
    };
    let same_scheme = link
        .scheme()
        .zip(base.scheme())
        .is_some_and(|(l, b)| l.as_str().eq_ignore_ascii_case(b.as_str()));
    let same_authority = link
        .authority()
        .zip(base.authority())
        .is_some_and(|(l, b)| l.as_str().eq_ignore_ascii_case(b.as_str()));
    let base_path = base.path();
    let path = link.path();
    let under_base =
        base_path == "/" || path == base_path || path.starts_with(&format!("{base_path}/"));
    if same_scheme && same_authority && under_base {
        Ok(())
    } else {
        Err(LinkError::Foreign(url.to_string()))
    }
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
