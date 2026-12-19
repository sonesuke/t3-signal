//! One message of a delta page (a `chatMessage` of Microsoft Graph) as the `Change` of the
//! pure core (pure module).
//!
//! [`Message::to_change`] makes the `Change` (`microsoft-teams`, the `target`, `<one line>`,
//! `<URL or none>`, and the time the daemon noticed the change):
//!
//! - `<one line>` is `{new|edited} message from {sender}: {excerpt}`. The message is `edited`
//!   when `lastModifiedDateTime` is later than `createdDateTime` and `new` otherwise. `{sender}`
//!   is the `displayName` of `from.user`, else of `from.application`, else of `from.device`, else
//!   `unknown sender`. `{excerpt}` is `body.content` as plain text, cut to [`EXCERPT_LEN`]
//!   characters followed by `…` when it is longer, or `(no text)` when nothing is left.
//! - `<URL or none>` is `webUrl` when the message has one; otherwise the deep link of the
//!   message, built from the ids of the channel, the message, the team, and the tenant; `none`
//!   when the message has neither a `webUrl` nor an `id`.
//!
//! The plain text of `body.content` removes every tag, putting one space in place of a
//! block-level or line-breaking tag (`p`, `div`, `br`, `li`, ...); decodes the entities
//! `&amp; &lt; &gt; &quot; &apos; &nbsp;` and the numeric character references (`&#160;`,
//! `&#x41;`), leaving any other entity as written; and collapses whitespace, so it has no line
//! break.

use serde_json::{Map, Value};
use t3_signal_core::{Change, Source, Target, UtcTimestamp};

use crate::target::ChannelTarget;

/// The most characters of a message's text in `<one line>`.
pub const EXCERPT_LEN: usize = 200;

/// `{sender}` when the message names none.
pub const UNKNOWN_SENDER: &str = "unknown sender";

/// `{excerpt}` when the message has no text.
pub const NO_TEXT: &str = "(no text)";

/// The mark that ends a shortened excerpt.
const ELLIPSIS: char = '…';

/// One message of a page, as Microsoft Graph sent it: a JSON object.
#[derive(Debug, Clone, PartialEq)]
pub struct Message(Map<String, Value>);

/// What a message needs to become the `Change` of a target besides the message itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangeContext<'a> {
    /// The `target` of the subscription, which the `Change` names.
    pub target: &'a Target,
    /// The parsed target: the team and the channel the message is in.
    pub channel: &'a ChannelTarget,
    /// `https://teams.microsoft.com`, for the deep link of a message without `webUrl`.
    pub teams_base_url: &'a str,
    /// The tenant of the subscription, for the deep link.
    pub tenant_id: &'a str,
}

impl Message {
    /// Makes the message of a JSON object of a page's `value`.
    pub(crate) const fn new(object: Map<String, Value>) -> Self {
        Self(object)
    }

    /// Whether Microsoft Graph marks the message `@removed`: it was deleted, so it is not a new
    /// or changed message.
    #[must_use]
    pub fn is_removed(&self) -> bool {
        self.0.get("@removed").is_some_and(|value| !value.is_null())
    }

    /// The `id` of the message, when it is a non-empty string.
    #[must_use]
    pub fn id(&self) -> Option<&str> {
        self.string(&["id"]).filter(|id| !id.is_empty())
    }

    /// The `Change` of this message, noticed at `noticed_at`.
    #[must_use]
    pub fn to_change(&self, context: &ChangeContext<'_>, noticed_at: UtcTimestamp) -> Change {
        Change {
            source: Source::MicrosoftTeams,
            target: context.target.clone(),
            summary: self.summary(),
            link: self.link(context.channel, context.teams_base_url, context.tenant_id),
            noticed_at,
        }
    }

    /// `<one line>`: `{new|edited} message from {sender}: {excerpt}`.
    #[must_use]
    pub fn summary(&self) -> String {
        let kind = if self.is_edited() { "edited" } else { "new" };
        let sender = self
            .sender()
            .map_or_else(|| UNKNOWN_SENDER.to_string(), collapse_whitespace);
        let text = collapse_whitespace(&decode_entities(&strip_tags(
            self.string(&["body", "content"]).unwrap_or(""),
        )));
        let excerpt = excerpt(&text);
        format!("{kind} message from {sender}: {excerpt}")
    }

    /// Whether `lastModifiedDateTime` is later than `createdDateTime`. Both must have the form
    /// Microsoft Graph sends, `YYYY-MM-DDThh:mm:ss[.fffffffff]Z` ([`parse_instant`]); when one
    /// of them is missing or has another form, the message is not `edited`.
    #[must_use]
    pub fn is_edited(&self) -> bool {
        let created = self.string(&["createdDateTime"]).and_then(parse_instant);
        let modified = self
            .string(&["lastModifiedDateTime"])
            .and_then(parse_instant);
        matches!((created, modified), (Some(created), Some(modified)) if modified > created)
    }

    /// The `displayName` of `from.user`, else of `from.application`, else of `from.device`.
    #[must_use]
    pub fn sender(&self) -> Option<&str> {
        ["user", "application", "device"]
            .into_iter()
            .filter_map(|kind| self.string(&["from", kind, "displayName"]))
            .find(|name| !name.is_empty())
    }

    /// `<URL or none>`: `webUrl` when the message has a non-empty one; otherwise the deep link
    /// [`ChannelTarget::message_url`] builds, when the message has an `id`; otherwise `None`.
    #[must_use]
    pub fn link(
        &self,
        channel: &ChannelTarget,
        teams_base_url: &str,
        tenant_id: &str,
    ) -> Option<String> {
        if let Some(web_url) = self.string(&["webUrl"]).filter(|url| !url.is_empty()) {
            return Some(web_url.to_string());
        }
        let id = self.id()?;
        Some(channel.message_url(teams_base_url, tenant_id, id, self.string(&["replyToId"])))
    }

    /// The string at `path`, a chain of object keys, when it is a JSON string.
    fn string(&self, path: &[&str]) -> Option<&str> {
        let (first, rest) = path.split_first()?;
        let mut value = self.0.get(*first)?;
        for key in rest {
            value = value.as_object()?.get(*key)?;
        }
        value.as_str()
    }
}

/// An ISO-8601 time of Microsoft Graph as its fields; two of them compare in time order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Instant {
    year: u16,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
    nanosecond: u32,
}

/// Parses `YYYY-MM-DDThh:mm:ss[.fffffffff]Z`, the form of `createdDateTime` and
/// `lastModifiedDateTime`; a value in any other form is `None`.
#[must_use]
pub fn parse_instant(text: &str) -> Option<Instant> {
    let bytes = text.as_bytes();
    // The separators at their positions, or `None` when the text is shorter or differs.
    let byte_at = |index: usize| bytes.get(index).copied();
    if byte_at(4) != Some(b'-')
        || byte_at(7) != Some(b'-')
        || byte_at(10) != Some(b'T')
        || byte_at(13) != Some(b':')
        || byte_at(16) != Some(b':')
    {
        return None;
    }
    let digits = |from: usize, to: usize| -> Option<u32> {
        let field = std::str::from_utf8(bytes.get(from..to)?).ok()?;
        if field.bytes().all(|b| b.is_ascii_digit()) {
            field.parse().ok()
        } else {
            None
        }
    };
    let year = u16::try_from(digits(0, 4)?).ok()?;
    let month = u8::try_from(digits(5, 7)?).ok()?;
    let day = u8::try_from(digits(8, 10)?).ok()?;
    let hour = u8::try_from(digits(11, 13)?).ok()?;
    let minute = u8::try_from(digits(14, 16)?).ok()?;
    let second = u8::try_from(digits(17, 19)?).ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    // Bytes 0..19 are ASCII, so 19 is a character boundary.
    let rest = text.get(19..)?;
    let nanosecond = if rest == "Z" {
        0
    } else {
        let fraction = rest.strip_prefix('.')?.strip_suffix('Z')?;
        if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let mut nanosecond = 0u32;
        for (index, digit) in fraction.bytes().take(9).enumerate() {
            nanosecond += u32::from(digit - b'0') * 10_u32.pow(8 - index as u32);
        }
        nanosecond
    };
    Some(Instant {
        year,
        month,
        day,
        hour,
        minute,
        second,
        nanosecond,
    })
}

/// `html` with every tag removed. A tag whose name is one of [`BLOCK_TAGS`] is replaced by one
/// space, so that the words on both sides stay apart; any other tag (`b`, `at`, `a`, ...)
/// vanishes. A `<` with no `>` after it ends the text, as an unterminated tag would.
#[must_use]
pub fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some((text, after)) = rest.split_once('<') {
        out.push_str(text);
        let Some((tag, after_tag)) = after.split_once('>') else {
            // An unterminated tag: nothing of it is text.
            rest = "";
            break;
        };
        if is_block_tag(tag) {
            out.push(' ');
        }
        rest = after_tag;
    }
    out.push_str(rest);
    out
}

/// The tags replaced by one space in [`strip_tags`]: block-level and line-breaking elements.
const BLOCK_TAGS: [&str; 23] = [
    "address",
    "blockquote",
    "br",
    "dd",
    "div",
    "dl",
    "dt",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "li",
    "ol",
    "p",
    "pre",
    "table",
    "td",
    "th",
    "tr",
    "ul",
];

/// Whether the tag `tag` (the text between `<` and `>`, case-insensitive) has the name of one
/// of [`BLOCK_TAGS`].
fn is_block_tag(tag: &str) -> bool {
    let after_spaces = tag.trim_start();
    let name = after_spaces.strip_prefix('/').unwrap_or(after_spaces);
    let name: String = name
        .chars()
        .take_while(char::is_ascii_alphanumeric)
        .collect();
    BLOCK_TAGS
        .iter()
        .any(|block| name.eq_ignore_ascii_case(block))
}

/// The HTML entities Microsoft Graph puts in `body.content`, decoded once; an entity of any
/// other name stays as written.
#[must_use]
pub fn decode_entities(text: &str) -> String {
    const NAMED: [(&str, char); 6] = [
        ("amp", '&'),
        ("lt", '<'),
        ("gt", '>'),
        ("quot", '"'),
        ("apos", '\''),
        ("nbsp", ' '),
    ];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let Some((entity, after_entity)) = after.split_once(';') else {
            out.push('&');
            rest = after;
            break;
        };
        let decoded = if let Some((_, c)) = NAMED.iter().find(|(name, _)| *name == entity) {
            Some(*c)
        } else {
            entity
                .strip_prefix('#')
                .and_then(|number| {
                    let (digits, radix) = number
                        .strip_prefix('x')
                        .or_else(|| number.strip_prefix('X'))
                        .map_or((number, 10), |hex| (hex, 16));
                    u32::from_str_radix(digits, radix).ok()
                })
                .and_then(char::from_u32)
        };
        match decoded {
            Some(c) => out.push(c),
            None => {
                out.push('&');
                out.push_str(entity);
                out.push(';');
            }
        }
        rest = after_entity;
    }
    out.push_str(rest);
    out
}

/// `text` with each run of whitespace replaced by one space, so it has no line break.
#[must_use]
pub fn collapse_whitespace(text: &str) -> String {
    text.split(char::is_whitespace)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The first [`EXCERPT_LEN`] characters of `text`, followed by `…` when `text` is longer;
/// [`NO_TEXT`] when `text` is empty.
#[must_use]
pub fn excerpt(text: &str) -> String {
    let mut chars = text.chars();
    let mut out: String = chars.by_ref().take(EXCERPT_LEN).collect();
    if chars.next().is_some() {
        out.push(ELLIPSIS);
    }
    if out.is_empty() {
        out.push_str(NO_TEXT);
    }
    out
}
