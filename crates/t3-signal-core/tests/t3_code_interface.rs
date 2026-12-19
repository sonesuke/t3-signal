//! Tests of the `message` of a notification against `docs/constraints/t3-code-interface.md`:
//! `REQ-T3-02` (the message is the fixed format) and `REQ-T3-06` (at most 120,000 characters).

mod common;

use common::{KEY_TARGET, record, target};
use t3_signal_core::{
    Change, MAX_MESSAGE_LEN, Source, SourceState, Subscriptions, UtcTimestamp, decide,
};

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn change(target_value: &str, summary: &str, link: Option<&str>) -> Change {
    Change {
        source: Source::MicrosoftTeams,
        target: target(Source::MicrosoftTeams, target_value),
        summary: summary.to_string(),
        link: link.map(str::to_string),
        noticed_at: UtcTimestamp::from_unix_seconds(u64::MAX),
    }
}

/// The six lines of `message` with their prefixes checked; returns the values.
fn values(message: &str) -> [String; 6] {
    let lines: Vec<&str> = message.split('\n').collect();
    assert_eq!(lines.len(), 6, "{} lines", lines.len());
    let prefixes = [
        "### t3-signal: ",
        "- source: ",
        "- target: ",
        "- change: ",
        "- at: ",
        "- link: ",
    ];
    let mut out: [String; 6] = Default::default();
    for (i, prefix) in prefixes.iter().enumerate() {
        out[i] = lines[i]
            .strip_prefix(prefix)
            .unwrap_or_else(|| panic!("line {i} lacks {prefix:?}"))
            .to_string();
    }
    out
}

#[test]
fn req_t3_02_the_message_is_the_fixed_format() {
    let subscriptions: Subscriptions = [record(Source::Github, KEY_TARGET, "T1")]
        .into_iter()
        .collect();
    let change = Change {
        source: Source::Github,
        target: target(Source::Github, KEY_TARGET),
        summary: "issue #1 closed".to_string(),
        link: None,
        noticed_at: UtcTimestamp::from_unix_seconds(1_767_225_600),
    };
    let deliveries = decide(&subscriptions, &SourceState::Changed(change.clone()));
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].message, change.notification().render());
    assert_eq!(
        deliveries[0].message,
        "### t3-signal: github change\n\
         - source: github\n\
         - target: owner/repo\n\
         - change: issue #1 closed\n\
         - at: 2026-01-01T00:00:00Z\n\
         - link: none"
    );
}

#[test]
fn req_t3_06_a_short_message_is_not_shortened() {
    let message = change("team/channel", "message posted", Some("https://x"))
        .notification()
        .render();
    let [_, _, target, change, _, link] = values(&message);
    assert_eq!(target, "team/channel");
    assert_eq!(change, "message posted");
    assert_eq!(link, "https://x");
}

#[test]
fn req_t3_06_a_message_is_at_most_120000_characters_for_any_input() {
    let long = "x".repeat(200_000);
    let emoji = "\u{1F600}".repeat(100_000);
    let broken = "a\r\nb".repeat(70_000);
    let cases: Vec<(&str, &str, Option<&str>)> = vec![
        ("team/channel", &long, None),
        ("team/channel", &emoji, Some("https://x")),
        ("team/channel", &broken, Some(&long)),
        (&long, &long, Some(&long)),
        (&emoji, &emoji, Some(&emoji)),
        (&long, "short", None),
        ("team/channel", "short", Some(&emoji)),
    ];
    for (i, (target_value, summary, link)) in cases.into_iter().enumerate() {
        let message = change(target_value, summary, link).notification().render();
        assert!(
            utf16_len(&message) <= MAX_MESSAGE_LEN,
            "case {i}: {} UTF-16 units",
            utf16_len(&message)
        );
        assert!(message.chars().count() <= MAX_MESSAGE_LEN, "case {i}");
        let [title, source, _, _, at, _] = values(&message);
        assert_eq!(title, "microsoft-teams change", "case {i}");
        assert_eq!(source, "microsoft-teams", "case {i}");
        assert_eq!(at, UtcTimestamp::from_unix_seconds(u64::MAX).to_string());
    }
}

#[test]
fn req_t3_06_the_change_is_shortened_first_and_ends_with_an_ellipsis() {
    let long = "y".repeat(200_000);
    let message = change("team/channel", &long, Some("https://x"))
        .notification()
        .render();
    assert_eq!(utf16_len(&message), MAX_MESSAGE_LEN);
    let [_, _, target, change, _, link] = values(&message);
    assert_eq!(target, "team/channel");
    assert_eq!(link, "https://x");
    assert!(change.ends_with('\u{2026}'));
    assert!(
        change
            .trim_end_matches('\u{2026}')
            .chars()
            .all(|c| c == 'y')
    );
}

#[test]
fn req_t3_06_the_link_then_the_target_are_shortened_when_the_change_is_not_enough() {
    let long = "z".repeat(200_000);
    let message = change(&long, "short", Some(&long)).notification().render();
    assert!(utf16_len(&message) <= MAX_MESSAGE_LEN);
    let [_, _, target, change, _, link] = values(&message);
    assert_eq!(change, "\u{2026}");
    assert_eq!(link, "\u{2026}");
    assert!(target.ends_with('\u{2026}'));
    assert!(target.len() > 100_000);
}
