//! Notification formatting: the six-line `notification` block of `REQ-WATCH-04`, at most
//! [`MAX_MESSAGE_LEN`] characters (`REQ-T3-06`) for any input.
//!
//! Every value of the block stays on its line: each line break in `<target>`, `<one line>`, or
//! `<URL or none>` (`\r\n`, `\n`, `\r`, vertical tab, form feed, U+0085, U+2028, U+2029) is
//! replaced by one space. When the block would still be longer than [`MAX_MESSAGE_LEN`],
//! `<one line>` is shortened first, then `<URL or none>`, then `<target>`: each is cut at a
//! character boundary and ends with `…` (U+2026), and a later value is cut only when cutting
//! the earlier ones to `…` is not enough. Length is counted in UTF-16 code units, which is
//! never less than the number of Unicode scalar values, so the bound holds under either way of
//! counting characters.

use std::fmt;

use crate::subscription::{Source, Target};

/// The most characters a `message` has (`REQ-T3-06`).
pub const MAX_MESSAGE_LEN: usize = 120_000;

/// The mark that ends a shortened value.
const ELLIPSIS: char = '\u{2026}';

const SECONDS_PER_DAY: u64 = 86_400;

/// A time in UTC, to the second, counted from the Unix epoch (1970-01-01T00:00:00Z). The daemon
/// reads the clock and passes the time as this value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UtcTimestamp(u64);

impl UtcTimestamp {
    /// The time `seconds` seconds after the Unix epoch.
    #[must_use]
    pub const fn from_unix_seconds(seconds: u64) -> Self {
        Self(seconds)
    }

    /// The seconds after the Unix epoch.
    #[must_use]
    pub const fn unix_seconds(self) -> u64 {
        self.0
    }
}

impl fmt::Display for UtcTimestamp {
    /// ISO-8601 in UTC, for example `2026-01-01T00:00:00Z`. The year has at least four digits.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let days = self.0 / SECONDS_PER_DAY;
        let second_of_day = self.0 % SECONDS_PER_DAY;
        let (year, month, day) = civil_from_days(days);
        write!(
            f,
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
            second_of_day / 3600,
            second_of_day % 3600 / 60,
            second_of_day % 60
        )
    }
}

/// The proleptic Gregorian date `days` days after 1970-01-01 (Howard Hinnant's
/// `civil_from_days`, for non-negative days). Every intermediate value is at most
/// `u64::MAX / 86_400 + 719_468`, so no operation overflows.
const fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

/// The values of one `notification`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification<'a> {
    /// `<source>`: the key's `source`.
    pub source: Source,
    /// `<target>`: the changed target.
    pub target: &'a Target,
    /// `<one line>`: what names the change.
    pub change: &'a str,
    /// `<ISO-8601 UTC timestamp>`: the time the daemon noticed the change.
    pub at: UtcTimestamp,
    /// `<URL or none>`: the URL of the change; `None` or an empty URL is written `none`.
    pub link: Option<&'a str>,
}

impl Notification<'_> {
    /// The six-line Markdown block, lines separated by `\n` with no line break after the last:
    ///
    /// ```text
    /// ### t3-signal: <source> change
    /// - source: <source>
    /// - target: <target>
    /// - change: <one line>
    /// - at: <ISO-8601 UTC timestamp>
    /// - link: <URL or none>
    /// ```
    #[must_use]
    pub fn render(&self) -> String {
        let source = self.source.as_str();
        let at = self.at.to_string();
        let mut target = one_line(self.target.as_str());
        let mut change = one_line(self.change);
        let mut link = match self.link {
            Some(url) if !url.is_empty() => one_line(url),
            _ => String::from("none"),
        };

        let fixed = [
            "### t3-signal: ",
            source,
            " change\n- source: ",
            source,
            "\n- target: ",
            "\n- change: ",
            "\n- at: ",
            &at,
            "\n- link: ",
        ]
        .iter()
        .map(|part| utf16_len(part))
        .fold(0usize, usize::saturating_add);

        let total = fixed
            .saturating_add(utf16_len(&target))
            .saturating_add(utf16_len(&change))
            .saturating_add(utf16_len(&link));
        let mut excess = total.saturating_sub(MAX_MESSAGE_LEN);
        for value in [&mut change, &mut link, &mut target] {
            if excess == 0 {
                break;
            }
            excess = shorten(value, excess);
        }

        format!(
            "### t3-signal: {source} change\n- source: {source}\n- target: {target}\n- change: {change}\n- at: {at}\n- link: {link}"
        )
    }
}

impl fmt::Display for Notification<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.render())
    }
}

/// Whether `c` breaks a line.
const fn is_line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// `value` with each line break (`\r\n` or a single line-breaking character) replaced by one space.
pub(crate) fn one_line(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push(' ');
        } else if is_line_break(c) {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

/// The length of `value` in UTF-16 code units.
fn utf16_len(value: &str) -> usize {
    value
        .chars()
        .map(char::len_utf16)
        .fold(0usize, usize::saturating_add)
}

/// Shortens `value` by at least `excess` UTF-16 code units where it can, keeping a prefix that
/// ends at a character boundary followed by `…`; returns the part of `excess` it could not
/// remove (non-zero only when `value` became `…` alone).
fn shorten(value: &mut String, excess: usize) -> usize {
    let len = utf16_len(value);
    let ellipsis_len = ELLIPSIS.len_utf16();
    if len <= ellipsis_len {
        return excess;
    }
    // The prefix may have at most `keep` units so that prefix + `…` is `excess` shorter.
    let keep = len.saturating_sub(excess).saturating_sub(ellipsis_len);
    let mut kept_units = 0usize;
    let mut cut = 0usize;
    for (index, c) in value.char_indices() {
        let next = kept_units.saturating_add(c.len_utf16());
        if next > keep {
            break;
        }
        kept_units = next;
        cut = index.saturating_add(c.len_utf8());
    }
    value.truncate(cut);
    value.push(ELLIPSIS);
    let removed = len.saturating_sub(kept_units.saturating_add(ellipsis_len));
    excess.saturating_sub(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_formats_the_epoch() {
        assert_eq!(
            UtcTimestamp::from_unix_seconds(0).to_string(),
            "1970-01-01T00:00:00Z"
        );
    }

    #[test]
    fn timestamp_formats_the_example_of_the_behavior() {
        assert_eq!(
            UtcTimestamp::from_unix_seconds(1_767_225_600).to_string(),
            "2026-01-01T00:00:00Z"
        );
    }

    #[test]
    fn timestamp_formats_a_leap_day_and_the_time_of_day() {
        // 2024-02-29T23:59:59Z
        assert_eq!(
            UtcTimestamp::from_unix_seconds(1_709_251_199).to_string(),
            "2024-02-29T23:59:59Z"
        );
        // 2000-03-01T12:34:56Z
        assert_eq!(
            UtcTimestamp::from_unix_seconds(951_914_096).to_string(),
            "2000-03-01T12:34:56Z"
        );
    }

    #[test]
    fn timestamp_formats_the_largest_value_without_overflow() {
        let text = UtcTimestamp::from_unix_seconds(u64::MAX).to_string();
        assert!(text.ends_with('Z'));
        assert!(!text.contains('\n'));
    }

    #[test]
    fn shorten_keeps_a_character_boundary() {
        let mut value = String::from("aé😀b");
        // len: a=1, é=1, 😀=2, b=1 -> 5 units; remove 2 -> keep 2 units + `…`.
        let rest = shorten(&mut value, 2);
        assert_eq!(value, "aé…");
        assert_eq!(rest, 0);
    }

    #[test]
    fn shorten_handles_surrogate_pair_at_boundary() {
        let mut value = String::from("😀a");
        // len: 😀=2, a=1 -> 3 units; remove 1 -> keep 1 unit, 😀 does not fit, becomes `…`.
        let rest = shorten(&mut value, 1);
        assert_eq!(value, "…");
        assert_eq!(rest, 0);
    }
}
