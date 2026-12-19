//! Table-driven tests of `list` against the Expected Values of `docs/behaviors/list.md`.
//!
//! Every row except the one with `daemon` `unreachable` (`REQ-LIST-05`, decided by the command
//! line I/O adapter) is a case for every level of `subscriptions` it names and every `source`
//! of the key. `source state` and `post acceptance` are not arguments of `list`, so every level
//! of them gives the same value. A `thread` that is `thread id` or `omitted` and resolved is the
//! same resolved thread id here.

mod common;

use common::{KEY_TARGET, KEY_THREAD, Level, OTHER_TARGET, is_one_line, levels, record, thread};
use t3_signal_core::{ExitStatus, Format, RefusedInput, Source, Subscriptions, list, list_records};

/// The records of the key's thread at `level`, in the expected order: `other-target` sorts
/// before `owner/repo`.
fn expected_records(level: Level, source: Source) -> Vec<(Source, &'static str)> {
    let mut records = Vec::new();
    if level.thread_has_others {
        records.push((source, OTHER_TARGET));
    }
    if level.subscribed {
        records.push((source, KEY_TARGET));
    }
    records
}

#[test]
fn req_list_01_none() {
    // Row 1: reachable, `not subscribed, thread has no others`, `text` (or omitted `--format`).
    assert_eq!(Format::default(), Format::Text);
    for level in levels(Some(false), Some(false), None) {
        for source in Source::ALL {
            let subscriptions = level.subscriptions(source);
            let response = list(&subscriptions, &thread(KEY_THREAD), "text");
            let context = format!("{} / {source}", level.name());
            assert_eq!(response.exit_status, ExitStatus::Success, "{context}");
            assert_eq!(response.stdout, "", "{context}");
            assert_eq!(response.stderr, "", "{context}");
            assert_eq!(
                list_records(&subscriptions, &thread(KEY_THREAD), Format::default()),
                response,
                "{context}"
            );
        }
    }
}

#[test]
fn req_list_03_json_output_is_an_empty_array_when_there_is_none() {
    // Row 2: reachable, `not subscribed, thread has no others`, `json`.
    for level in levels(Some(false), Some(false), None) {
        for source in Source::ALL {
            let subscriptions = level.subscriptions(source);
            let response = list(&subscriptions, &thread(KEY_THREAD), "json");
            let context = format!("{} / {source}", level.name());
            assert_eq!(response.exit_status.code(), 0, "{context}");
            assert_eq!(response.stdout, "[]\n", "{context}");
            assert_eq!(response.stderr, "", "{context}");
        }
    }
}

/// The levels of rows 3 and 4: `subscribed` or `thread has others`.
fn some_levels() -> Vec<Level> {
    common::all_levels()
        .into_iter()
        .filter(|level| level.subscribed || level.thread_has_others)
        .collect()
}

#[test]
fn req_list_02_text_output() {
    // Row 3: reachable, `subscribed` or `thread has others`, `text`.
    for level in some_levels() {
        for source in Source::ALL {
            let subscriptions = level.subscriptions(source);
            let response = list(&subscriptions, &thread(KEY_THREAD), "text");
            let expected: String = expected_records(level, source)
                .into_iter()
                .map(|(source, target)| format!("{source}\t{target}\t{KEY_THREAD}\n"))
                .collect();
            let context = format!("{} / {source}", level.name());
            assert_eq!(response.exit_status.code(), 0, "{context}");
            assert_eq!(response.stdout, expected, "{context}");
            assert_eq!(response.stderr, "", "{context}");
        }
    }
}

#[test]
fn req_list_03_json_output() {
    // Row 4: reachable, `subscribed` or `thread has others`, `json`.
    for level in some_levels() {
        for source in Source::ALL {
            let subscriptions = level.subscriptions(source);
            let response = list(&subscriptions, &thread(KEY_THREAD), "json");
            let objects: Vec<String> = expected_records(level, source)
                .into_iter()
                .map(|(source, target)| {
                    format!(
                        r#"{{"source":"{source}","target":"{target}","thread":"{KEY_THREAD}"}}"#
                    )
                })
                .collect();
            let context = format!("{} / {source}", level.name());
            assert_eq!(response.exit_status.code(), 0, "{context}");
            assert_eq!(
                response.stdout,
                format!("[{}]\n", objects.join(",")),
                "{context}"
            );
            assert_eq!(response.stderr, "", "{context}");
        }
    }
}

#[test]
fn req_list_04_unknown_format() {
    // Row 5: any level, `unknown` `--format`.
    for level in common::all_levels() {
        for source in Source::ALL {
            for format in ["xml", "TEXT", "Json", "", "json ", "text\n", "a\u{2029}b"] {
                let subscriptions = level.subscriptions(source);
                let response = list(&subscriptions, &thread(KEY_THREAD), format);
                let context = format!("{} / {source} / {format:?}", level.name());
                assert_eq!(response.exit_status, ExitStatus::Error, "{context}");
                assert_eq!(response.exit_status.code(), 2, "{context}");
                assert_eq!(response.stdout, "", "{context}");
                assert!(is_one_line(&response.stderr), "{context}");
                let refused = Format::parse(format).unwrap_err();
                assert_eq!(refused, RefusedInput::UnknownFormat(format.to_string()));
                assert_eq!(
                    response.stderr,
                    format!("{}\n", refused.diagnostic()),
                    "{context}"
                );
            }
        }
    }
}

#[test]
fn req_list_02_lines_are_ordered_by_source_then_target_then_thread() {
    let subscriptions: Subscriptions = [
        record(Source::MicrosoftTeams, "team/channel", KEY_THREAD),
        record(Source::Github, "zeta/repo", KEY_THREAD),
        record(Source::AwsSns, "arn:aws:sns:us-east-1:1:topic", KEY_THREAD),
        record(Source::Github, "alpha/repo", "T2"),
        record(Source::Github, "alpha/repo", KEY_THREAD),
    ]
    .into_iter()
    .collect();
    let ordered: Vec<_> = subscriptions
        .iter()
        .map(|r| (r.source, r.target.as_str(), r.thread.as_str()))
        .collect();
    assert_eq!(
        ordered,
        [
            (Source::AwsSns, "arn:aws:sns:us-east-1:1:topic", "T1"),
            (Source::Github, "alpha/repo", "T1"),
            (Source::Github, "alpha/repo", "T2"),
            (Source::Github, "zeta/repo", "T1"),
            (Source::MicrosoftTeams, "team/channel", "T1"),
        ]
    );
    let response = list(&subscriptions, &thread(KEY_THREAD), "text");
    assert_eq!(
        response.stdout,
        "aws-sns\tarn:aws:sns:us-east-1:1:topic\tT1\n\
         github\talpha/repo\tT1\n\
         github\tzeta/repo\tT1\n\
         microsoft-teams\tteam/channel\tT1\n"
    );
}

#[test]
fn req_list_03_objects_are_in_the_order_of_the_text_lines() {
    let subscriptions: Subscriptions = [
        record(Source::MicrosoftTeams, "team/channel", KEY_THREAD),
        record(Source::Github, "b", KEY_THREAD),
        record(Source::Github, "a", KEY_THREAD),
    ]
    .into_iter()
    .collect();
    let response = list_records(&subscriptions, &thread(KEY_THREAD), Format::Json);
    let parsed: serde_json::Value = serde_json::from_str(&response.stdout).unwrap();
    assert_eq!(
        parsed,
        serde_json::json!([
            {"source": "github", "target": "a", "thread": "T1"},
            {"source": "github", "target": "b", "thread": "T1"},
            {"source": "microsoft-teams", "target": "team/channel", "thread": "T1"},
        ])
    );
}

#[test]
fn req_list_03_json_escapes_the_values() {
    let subscriptions: Subscriptions = [record(Source::Github, "a\"b\\c", KEY_THREAD)]
        .into_iter()
        .collect();
    let response = list(&subscriptions, &thread(KEY_THREAD), "json");
    let parsed: serde_json::Value = serde_json::from_str(&response.stdout).unwrap();
    assert_eq!(parsed[0]["target"], "a\"b\\c");
    assert!(is_one_line(&response.stdout));
}
