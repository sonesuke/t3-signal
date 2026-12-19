//! Table-driven tests of the decision of `watch-and-notify` against the Expected Values of
//! `docs/behaviors/watch-and-notify.md`, and of the `notification` block (`REQ-WATCH-04`).
//!
//! Every row is a case for every level of `subscriptions` it names and every `source` of the
//! key; `daemon` takes no part in the decision. Rows 1, 2, 3, and 6 hold for every level of
//! `post acceptance`, which the decision does not read. Rows 4 and 5 differ only in
//! `post acceptance`, which is observed by the T3 Code I/O adapter: here row 4 is checked as the
//! one delivery to the key's `thread` and row 5 as that delivery's failure values and retry
//! schedule.

mod common;

use std::time::Duration;

use common::{KEY_TARGET, KEY_THREAD, OTHER_THREAD, levels, record, target, thread};
use t3_signal_core::{
    Change, RETRY_COUNT, Source, SourceState, Subscriptions, UtcTimestamp, decide, retry_waits,
};

/// 2026-01-01T00:00:00Z
const NOTICED_AT: u64 = 1_767_225_600;

fn change(source: Source) -> Change {
    Change {
        source,
        target: target(source, KEY_TARGET),
        summary: "pull request #7 opened".to_string(),
        link: Some("https://example.com/owner/repo/pull/7".to_string()),
        noticed_at: UtcTimestamp::from_unix_seconds(NOTICED_AT),
    }
}

fn expected_message(source: Source) -> String {
    format!(
        "### t3-signal: {source} change\n\
         - source: {source}\n\
         - target: owner/repo\n\
         - change: pull request #7 opened\n\
         - at: 2026-01-01T00:00:00Z\n\
         - link: https://example.com/owner/repo/pull/7"
    )
}

#[test]
fn req_watch_01_no_change() {
    // Row 1 (`not subscribed, target has no others`, 2 levels) and Row 3 (`subscribed` or
    // `target has others`, 6 levels): `unchanged` at all 8 levels.
    let row_1 = levels(Some(false), None, Some(false));
    let row_3: Vec<_> = common::all_levels()
        .into_iter()
        .filter(|level| level.subscribed || level.target_has_others)
        .collect();
    assert_eq!(row_1.len(), 2);
    assert_eq!(row_3.len(), 6);
    for level in row_1.into_iter().chain(row_3) {
        for source in Source::ALL {
            let subscriptions = level.subscriptions(source);
            let deliveries = decide(&subscriptions, &SourceState::Unchanged);
            let context = format!("{} / {source}", level.name());
            assert!(deliveries.is_empty(), "{context}");
            assert_eq!(subscriptions, level.subscriptions(source), "{context}");
        }
    }
}

#[test]
fn req_watch_02_no_subscription() {
    // Row 2: `not subscribed, target has no others`, `changed`.
    for level in levels(Some(false), None, Some(false)) {
        for source in Source::ALL {
            let subscriptions = level.subscriptions(source);
            let deliveries = decide(&subscriptions, &SourceState::Changed(change(source)));
            let context = format!("{} / {source}", level.name());
            assert!(deliveries.is_empty(), "{context}");
            assert_eq!(subscriptions, level.subscriptions(source), "{context}");
        }
    }
}

#[test]
fn req_watch_03_delivered() {
    // Row 4: `subscribed`, `changed`: one `notification` in the fixed format to the key's thread.
    for level in levels(Some(true), None, None) {
        for source in Source::ALL {
            let subscriptions = level.subscriptions(source);
            let deliveries = decide(&subscriptions, &SourceState::Changed(change(source)));
            let context = format!("{} / {source}", level.name());
            let to_key: Vec<_> = deliveries
                .iter()
                .filter(|delivery| delivery.thread == thread(KEY_THREAD))
                .collect();
            assert_eq!(to_key.len(), 1, "{context}");
            assert_eq!(to_key[0].source, source, "{context}");
            assert_eq!(to_key[0].target, target(source, KEY_TARGET), "{context}");
            assert_eq!(to_key[0].message, expected_message(source), "{context}");
            assert_eq!(subscriptions, level.subscriptions(source), "{context}");
        }
    }
}

#[test]
fn req_watch_03_one_delivery_per_subscription_of_the_source_and_target() {
    // One run delivers to every subscription with the change's source and target, ordered by
    // thread, and to no other record.
    let subscriptions: Subscriptions = [
        record(Source::Github, KEY_TARGET, "T3"),
        record(Source::Github, KEY_TARGET, KEY_THREAD),
        record(Source::Github, KEY_TARGET, OTHER_THREAD),
        record(Source::Github, "other/repo", "T4"),
        record(Source::AwsSns, KEY_TARGET, "T5"),
    ]
    .into_iter()
    .collect();
    let deliveries = decide(
        &subscriptions,
        &SourceState::Changed(change(Source::Github)),
    );
    let threads: Vec<&str> = deliveries.iter().map(|d| d.thread.as_str()).collect();
    assert_eq!(threads, ["T1", "T2", "T3"]);
    assert!(
        deliveries
            .iter()
            .all(|d| d.message == expected_message(Source::Github))
    );
}

#[test]
fn watch_row_6_not_subscribed_target_has_others_gets_no_notification() {
    // Row 6: `not subscribed, target has others`, `changed`: no `notification` to the key's
    // thread; the other thread's subscription gets its own.
    for level in levels(Some(false), None, Some(true)) {
        for source in Source::ALL {
            let subscriptions = level.subscriptions(source);
            let deliveries = decide(&subscriptions, &SourceState::Changed(change(source)));
            let context = format!("{} / {source}", level.name());
            assert!(
                deliveries.iter().all(|d| d.thread != thread(KEY_THREAD)),
                "{context}"
            );
            let threads: Vec<&str> = deliveries.iter().map(|d| d.thread.as_str()).collect();
            assert_eq!(threads, [OTHER_THREAD], "{context}");
            assert_eq!(subscriptions, level.subscriptions(source), "{context}");
        }
    }
}

#[test]
fn req_watch_04_fixed_format() {
    for source in Source::ALL {
        let message = change(source).notification().render();
        assert_eq!(message, expected_message(source));
        let lines: Vec<&str> = message.split('\n').collect();
        assert_eq!(lines.len(), 6);
        assert_eq!(lines[0], format!("### t3-signal: {source} change"));
    }
}

#[test]
fn req_watch_04_link_none_when_the_change_has_no_url() {
    for link in [None, Some(String::new())] {
        let change = Change {
            link,
            ..change(Source::AwsSns)
        };
        let message = change.notification().render();
        assert!(message.ends_with("\n- link: none"), "{message}");
        assert_eq!(message.split('\n').count(), 6);
    }
}

#[test]
fn req_watch_04_values_have_no_line_break() {
    let change = Change {
        source: Source::MicrosoftTeams,
        target: target(Source::MicrosoftTeams, "team\nchannel"),
        summary: "first\r\nsecond\u{2028}third\u{85}fourth\rfifth".to_string(),
        link: Some("https://example.com/\nx".to_string()),
        noticed_at: UtcTimestamp::from_unix_seconds(0),
    };
    let message = change.notification().render();
    assert_eq!(
        message,
        "### t3-signal: microsoft-teams change\n\
         - source: microsoft-teams\n\
         - target: team channel\n\
         - change: first second third fourth fifth\n\
         - at: 1970-01-01T00:00:00Z\n\
         - link: https://example.com/ x"
    );
}

#[test]
fn req_watch_05_failed_delivery() {
    // Row 5: `subscribed`, `changed`, `rejects posts`: the delivery to the key's thread, its
    // `delivery failure line`, and 3 retries each waiting twice the one before; the
    // subscription is kept.
    for level in levels(Some(true), None, None) {
        for source in Source::ALL {
            let subscriptions = level.subscriptions(source);
            let deliveries = decide(&subscriptions, &SourceState::Changed(change(source)));
            let context = format!("{} / {source}", level.name());
            let delivery = deliveries
                .iter()
                .find(|d| d.thread == thread(KEY_THREAD))
                .unwrap();
            let line = delivery.failure().line();
            assert_eq!(
                line,
                format!("delivery failed: source {source}, target owner/repo, thread T1"),
                "{context}"
            );
            assert!(!line.contains('\n'), "{context}");
            assert_eq!(subscriptions, level.subscriptions(source), "{context}");
            assert!(subscriptions.contains(&record(source, KEY_TARGET, KEY_THREAD)));
        }
    }
}

#[test]
fn req_watch_05_retries_three_times_with_exponential_backoff() {
    assert_eq!(RETRY_COUNT, 3);
    assert_eq!(
        retry_waits(Duration::from_secs(1)),
        [
            Duration::from_secs(1),
            Duration::from_secs(2),
            Duration::from_secs(4)
        ]
    );
    let waits = retry_waits(Duration::from_millis(250));
    for pair in waits.windows(2) {
        assert_eq!(pair[1], pair[0] * 2);
    }
}

#[test]
fn req_watch_05_backoff_saturates_instead_of_overflowing() {
    let waits = retry_waits(Duration::MAX);
    assert_eq!(waits, [Duration::MAX; 3]);
}

#[test]
fn req_watch_05_failure_line_stays_one_line() {
    let failure = t3_signal_core::DeliveryFailure {
        source: Source::Github,
        target: target(Source::Github, "a\r\nb"),
        thread: thread("t\r1\u{2028}x"),
    };
    assert_eq!(
        failure.line(),
        "delivery failed: source github, target a b, thread t 1 x"
    );
}
