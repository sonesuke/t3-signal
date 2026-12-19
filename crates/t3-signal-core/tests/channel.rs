//! Tests of the channel between the commands and the daemon: the requests and responses
//! serialize to and parse from JSON, the daemon's response is computed by the subscription
//! state, and text that does not parse is a value of `ChannelError`.

mod common;

use common::{KEY_TARGET, KEY_THREAD, Level, thread};
use t3_signal_core::{
    ChannelError, EmptyTarget, ExitStatus, Format, InvalidExitStatus, Request, Response, Source,
    Target, list, respond, subscribe, unsubscribe,
};

fn requests() -> Vec<Request> {
    vec![
        Request::Subscribe {
            source: "github".to_string(),
            target: KEY_TARGET.to_string(),
            thread: thread(KEY_THREAD),
        },
        Request::Unsubscribe {
            source: "unknown".to_string(),
            target: String::new(),
            thread: thread(KEY_THREAD),
        },
        Request::List {
            thread: thread(KEY_THREAD),
            format: Format::Json,
        },
    ]
}

#[test]
fn channel_requests_round_trip_through_json() {
    for request in requests() {
        let text = request.to_json().unwrap();
        assert!(!text.contains('\n'));
        assert_eq!(Request::from_json(&text).unwrap(), request);
    }
}

#[test]
fn channel_request_json_has_the_command_tag() {
    let text = requests()[0].to_json().unwrap();
    assert_eq!(
        text,
        r#"{"command":"subscribe","source":"github","target":"owner/repo","thread":"T1"}"#
    );
    let list = Request::from_json(r#"{"command":"list","thread":"T1","format":"text"}"#).unwrap();
    assert_eq!(
        list,
        Request::List {
            thread: thread(KEY_THREAD),
            format: Format::Text
        }
    );
}

#[test]
fn channel_responses_round_trip_through_json() {
    let response = Response {
        exit_status: ExitStatus::NotHonored,
        stdout: String::new(),
        stderr: "no subscription github owner/repo\n".to_string(),
    };
    let text = response.to_json().unwrap();
    assert_eq!(
        text,
        r#"{"exit_status":1,"stdout":"","stderr":"no subscription github owner/repo\n"}"#
    );
    assert_eq!(Response::from_json(&text).unwrap(), response);
}

#[test]
fn channel_malformed_requests_are_request_errors() {
    for text in [
        "",
        "not json",
        "{}",
        r#"{"command":"delete","thread":"T1"}"#,
        r#"{"command":"subscribe","source":"github","target":"o/r"}"#,
        r#"{"command":"subscribe","source":"github","target":"o/r","thread":""}"#,
        r#"{"command":"list","thread":"T1","format":"xml"}"#,
        r#"{"command":"list","thread":1,"format":"text"}"#,
    ] {
        let error = Request::from_json(text).unwrap_err();
        assert!(matches!(error, ChannelError::Request(_)), "{text:?}");
        assert!(error.to_string().starts_with("malformed request: "));
    }
}

#[test]
fn channel_malformed_responses_are_response_errors() {
    for text in [
        "",
        "[]",
        r#"{"exit_status":3,"stdout":"","stderr":""}"#,
        r#"{"exit_status":-1,"stdout":"","stderr":""}"#,
        r#"{"exit_status":0,"stdout":""}"#,
    ] {
        let error = Response::from_json(text).unwrap_err();
        assert!(matches!(error, ChannelError::Response(_)), "{text:?}");
    }
    assert_eq!(ExitStatus::try_from(3).unwrap_err(), InvalidExitStatus(3));
    assert_eq!(Target::try_from(String::new()).unwrap_err(), EmptyTarget);
}

#[test]
fn channel_the_daemon_response_is_computed_by_the_subscription_state() {
    for level in common::all_levels() {
        for source in Source::ALL {
            let subscriptions = level.subscriptions(source);
            for (source_arg, target_arg) in [
                (source.as_str(), KEY_TARGET),
                ("unknown", KEY_TARGET),
                (source.as_str(), ""),
            ] {
                let sub = respond(
                    subscriptions.clone(),
                    Request::Subscribe {
                        source: source_arg.to_string(),
                        target: target_arg.to_string(),
                        thread: thread(KEY_THREAD),
                    },
                );
                assert_eq!(
                    sub,
                    subscribe(
                        subscriptions.clone(),
                        source_arg,
                        target_arg,
                        thread(KEY_THREAD)
                    )
                );
                let unsub = respond(
                    subscriptions.clone(),
                    Request::Unsubscribe {
                        source: source_arg.to_string(),
                        target: target_arg.to_string(),
                        thread: thread(KEY_THREAD),
                    },
                );
                assert_eq!(
                    unsub,
                    unsubscribe(
                        subscriptions.clone(),
                        source_arg,
                        target_arg,
                        thread(KEY_THREAD)
                    )
                );
            }
            for (format, name) in [(Format::Text, "text"), (Format::Json, "json")] {
                let listed = respond(
                    subscriptions.clone(),
                    Request::List {
                        thread: thread(KEY_THREAD),
                        format,
                    },
                );
                assert_eq!(listed.subscriptions, subscriptions);
                assert_eq!(
                    listed.response,
                    list(&subscriptions, &thread(KEY_THREAD), name)
                );
            }
        }
    }
}

#[test]
fn channel_a_subscribe_request_changes_the_state_it_is_answered_from() {
    let level = Level {
        subscribed: false,
        thread_has_others: false,
        target_has_others: false,
    };
    let request = Request::from_json(
        r#"{"command":"subscribe","source":"aws-sns","target":"arn:aws:sns:us-east-1:1:t","thread":"T1"}"#,
    )
    .unwrap();
    let after = respond(level.subscriptions(Source::AwsSns), request);
    assert_eq!(
        after.response.stdout,
        "subscribed aws-sns arn:aws:sns:us-east-1:1:t\n"
    );
    assert_eq!(after.subscriptions.len(), 1);
    let again = respond(
        after.subscriptions,
        Request::from_json(
            r#"{"command":"subscribe","source":"aws-sns","target":"arn:aws:sns:us-east-1:1:t","thread":"T1"}"#,
        )
        .unwrap(),
    );
    assert_eq!(
        again.response.stdout,
        "already subscribed aws-sns arn:aws:sns:us-east-1:1:t\n"
    );
}
