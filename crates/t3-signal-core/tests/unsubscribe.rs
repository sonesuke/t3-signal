//! Table-driven tests of `unsubscribe` against the Expected Values of
//! `docs/behaviors/unsubscribe.md`.
//!
//! Every row with `daemon` `reachable` is a case for every level of `subscriptions` it names and
//! every `source` it lists. `source state` and `post acceptance` are not arguments of
//! `unsubscribe`, so every level of them gives the same value. A `thread` that is `thread id` or
//! `omitted` and resolved is the same resolved thread id here. The row with `daemon`
//! `unreachable` (`REQ-UNSUB-05`) is decided by the command line I/O adapter.

mod common;

use common::{KEY_TARGET, KEY_THREAD, is_one_line, levels, thread};
use t3_signal_core::{ExitStatus, RefusedInput, Source, unsubscribe};

const UNKNOWN_SOURCES: [&str; 6] = ["unknown", "GitHub", "slack", "", "aws-sns\r", "x\u{85}y"];

#[test]
fn req_unsub_01_removed_subscription() {
    // Row 1: reachable, `subscribed`, known source, non-empty target.
    for level in levels(Some(true), None, None) {
        for source in Source::ALL {
            let before = level.subscriptions(source);
            let after = unsubscribe(before, source.as_str(), KEY_TARGET, thread(KEY_THREAD));
            let context = format!("{} / {source}", level.name());
            assert_eq!(after.response.exit_status, ExitStatus::Success, "{context}");
            assert_eq!(after.response.exit_status.code(), 0, "{context}");
            assert_eq!(
                after.response.stdout,
                format!("unsubscribed {source} {KEY_TARGET}\n"),
                "{context}"
            );
            assert_eq!(after.response.stderr, "", "{context}");
            assert_eq!(
                after.subscriptions,
                level.with_subscribed(false).subscriptions(source),
                "{context}"
            );
        }
    }
}

#[test]
fn req_unsub_02_no_such_subscription() {
    // Row 2: reachable, `not subscribed`, known source, non-empty target.
    for level in levels(Some(false), None, None) {
        for source in Source::ALL {
            let before = level.subscriptions(source);
            let after = unsubscribe(
                before.clone(),
                source.as_str(),
                KEY_TARGET,
                thread(KEY_THREAD),
            );
            let context = format!("{} / {source}", level.name());
            assert_eq!(
                after.response.exit_status,
                ExitStatus::NotHonored,
                "{context}"
            );
            assert_eq!(after.response.exit_status.code(), 1, "{context}");
            assert_eq!(after.response.stdout, "", "{context}");
            assert_eq!(
                after.response.stderr,
                format!("no subscription {source} {KEY_TARGET}\n"),
                "{context}"
            );
            assert_eq!(after.subscriptions, before, "{context}");
        }
    }
}

#[test]
fn req_unsub_03_refused_source() {
    // Row 3: reachable, any level, unknown source, non-empty or empty target.
    for level in levels(None, None, None) {
        for key_source in Source::ALL {
            for source in UNKNOWN_SOURCES {
                for target in [KEY_TARGET, ""] {
                    let before = level.subscriptions(key_source);
                    let after = unsubscribe(before.clone(), source, target, thread(KEY_THREAD));
                    let context = format!("{} / {source:?} {target:?}", level.name());
                    assert_eq!(after.response.exit_status.code(), 2, "{context}");
                    assert_eq!(after.response.stdout, "", "{context}");
                    assert!(is_one_line(&after.response.stderr), "{context}");
                    let refused = Source::parse(source).unwrap_err();
                    assert_eq!(refused, RefusedInput::UnknownSource(source.to_string()));
                    assert_eq!(
                        after.response.stderr,
                        format!("{}\n", refused.diagnostic()),
                        "{context}"
                    );
                    assert_eq!(after.subscriptions, before, "{context}");
                }
            }
        }
    }
}

#[test]
fn req_unsub_04_refused_target() {
    // Row 4: reachable, any level, known source, empty target.
    for level in levels(None, None, None) {
        for source in Source::ALL {
            let before = level.subscriptions(source);
            let after = unsubscribe(before.clone(), source.as_str(), "", thread(KEY_THREAD));
            let context = format!("{} / {source}", level.name());
            assert_eq!(after.response.exit_status.code(), 2, "{context}");
            assert_eq!(after.response.stdout, "", "{context}");
            assert!(is_one_line(&after.response.stderr), "{context}");
            assert_eq!(
                after.response.stderr,
                format!("refused target \"\" for source {source}: the target must be non-empty\n"),
                "{context}"
            );
            assert_eq!(after.subscriptions, before, "{context}");
        }
    }
}
