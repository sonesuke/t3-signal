//! Table-driven tests of `subscribe` against the Expected Values of `docs/behaviors/subscribe.md`.
//!
//! Every row with `daemon` `reachable` is a case for every level of `subscriptions` it names and
//! every `source` it lists. `source state` and `post acceptance` are not arguments of
//! `subscribe`, so every level of them gives the same value. A `thread` that is `thread id` or
//! `omitted` and resolved is the same resolved thread id here. The row with `daemon`
//! `unreachable` (`REQ-SUB-05`) is decided by the command line I/O adapter.

mod common;

use common::{KEY_TARGET, KEY_THREAD, Level, is_one_line, levels, thread};
use t3_signal_core::{ExitStatus, RefusedInput, Source, Target, ThreadId, subscribe};

/// One case of a row: the level and the arguments.
struct Case {
    level: Level,
    key_source: Source,
    source: String,
    target: String,
}

/// The cases of a row: every level in `levels` x every known `source` x each `source`/`target`
/// argument pair `args` makes for that source.
fn cases(levels: &[Level], args: impl Fn(Source) -> Vec<(String, String)>) -> Vec<Case> {
    let mut cases = Vec::new();
    for &level in levels {
        for key_source in Source::ALL {
            for (source, target) in args(key_source) {
                cases.push(Case {
                    level,
                    key_source,
                    source,
                    target,
                });
            }
        }
    }
    cases
}

fn key_args(source: Source) -> Vec<(String, String)> {
    vec![(source.as_str().to_string(), KEY_TARGET.to_string())]
}

const UNKNOWN_SOURCES: [&str; 6] = ["unknown", "GitHub", "slack", "", "github\nx", "a\u{2028}b"];

#[test]
fn req_sub_01_accepted_subscription() {
    // Row 1: reachable, `not subscribed`, known source, non-empty target.
    for case in cases(&levels(Some(false), None, None), key_args) {
        let before = case.level.subscriptions(case.key_source);
        let after = subscribe(before, &case.source, &case.target, thread(KEY_THREAD));
        let context = format!("{} / {}", case.level.name(), case.key_source);
        assert_eq!(after.response.exit_status, ExitStatus::Success, "{context}");
        assert_eq!(after.response.exit_status.code(), 0, "{context}");
        assert_eq!(
            after.response.stdout,
            format!("subscribed {} {KEY_TARGET}\n", case.key_source),
            "{context}"
        );
        assert_eq!(after.response.stderr, "", "{context}");
        assert_eq!(
            after.subscriptions,
            case.level
                .with_subscribed(true)
                .subscriptions(case.key_source),
            "{context}"
        );
    }
}

#[test]
fn req_sub_02_existing_subscription() {
    // Row 2: reachable, `subscribed`, known source, non-empty target.
    for case in cases(&levels(Some(true), None, None), key_args) {
        let before = case.level.subscriptions(case.key_source);
        let after = subscribe(
            before.clone(),
            &case.source,
            &case.target,
            thread(KEY_THREAD),
        );
        let context = format!("{} / {}", case.level.name(), case.key_source);
        assert_eq!(after.response.exit_status.code(), 0, "{context}");
        assert_eq!(
            after.response.stdout,
            format!("already subscribed {} {KEY_TARGET}\n", case.key_source),
            "{context}"
        );
        assert_eq!(after.response.stderr, "", "{context}");
        assert_eq!(after.subscriptions, before, "{context}");
    }
}

#[test]
fn req_sub_03_refused_source() {
    // Row 3: reachable, any level, unknown source, non-empty or empty target.
    let args = |_| {
        UNKNOWN_SOURCES
            .iter()
            .flat_map(|source| {
                [
                    (source.to_string(), KEY_TARGET.to_string()),
                    (source.to_string(), String::new()),
                ]
            })
            .collect()
    };
    for case in cases(&levels(None, None, None), args) {
        let before = case.level.subscriptions(case.key_source);
        let after = subscribe(
            before.clone(),
            &case.source,
            &case.target,
            thread(KEY_THREAD),
        );
        let context = format!(
            "{} / {:?} {:?}",
            case.level.name(),
            case.source,
            case.target
        );
        assert_eq!(after.response.exit_status.code(), 2, "{context}");
        assert_eq!(after.response.stdout, "", "{context}");
        assert!(is_one_line(&after.response.stderr), "{context}");
        let refused = Source::parse(&case.source).unwrap_err();
        assert_eq!(refused, RefusedInput::UnknownSource(case.source.clone()));
        assert_eq!(
            after.response.stderr,
            format!("{}\n", refused.diagnostic()),
            "{context}"
        );
        assert_eq!(after.subscriptions, before, "{context}");
    }
}

#[test]
fn req_sub_04_refused_target() {
    // Row 4: reachable, any level, known source, empty target.
    let args = |source: Source| vec![(source.as_str().to_string(), String::new())];
    for case in cases(&levels(None, None, None), args) {
        let before = case.level.subscriptions(case.key_source);
        let after = subscribe(
            before.clone(),
            &case.source,
            &case.target,
            thread(KEY_THREAD),
        );
        let context = format!("{} / {}", case.level.name(), case.key_source);
        assert_eq!(after.response.exit_status.code(), 2, "{context}");
        assert_eq!(after.response.stdout, "", "{context}");
        assert!(is_one_line(&after.response.stderr), "{context}");
        assert_eq!(
            Target::new(case.key_source, "").unwrap_err(),
            RefusedInput::EmptyTarget(case.key_source)
        );
        assert_eq!(
            after.response.stderr,
            format!(
                "refused target \"\" for source {}: the target must be non-empty\n",
                case.key_source
            ),
            "{context}"
        );
        assert_eq!(after.subscriptions, before, "{context}");
    }
    assert_eq!(ThreadId::new("").unwrap_err(), RefusedInput::EmptyThread);
}

#[test]
fn req_sub_01_reads_a_request_for_another_key_for_the_key_made_of_it() {
    // A request whose thread, source, and target are not the key's is read for its own key:
    // subscribing T2 to the key's source and target adds only T2's record.
    let level = Level {
        subscribed: true,
        thread_has_others: false,
        target_has_others: false,
    };
    let before = level.subscriptions(Source::Github);
    let after = subscribe(before, "github", KEY_TARGET, thread("T2"));
    assert_eq!(after.response.stdout, "subscribed github owner/repo\n");
    assert_eq!(
        after.subscriptions,
        level
            .with_subscribed(true)
            .subscriptions(Source::Github)
            .into_iter()
            .cloned()
            .chain([common::record(Source::Github, KEY_TARGET, "T2")])
            .collect()
    );
}
