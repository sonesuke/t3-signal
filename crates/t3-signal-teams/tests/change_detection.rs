//! Tests of the pure modules on values, with no I/O: the form of a `target`
//! ([`ChannelTarget`]), change detection ([`detect`], `REQ-TEAMS-08`), one message as a
//! `Change` ([`Message`]), the replacement of the access token ([`Token`], `REQ-TEAMS-05`), and
//! the wait after a 429 response (`REQ-TEAMS-06`).

mod common;

use std::time::Duration;

use common::{CHANNEL_ID, TEAM_ID};
use serde_json::{Value, json};
use t3_signal_core::{Source, UtcTimestamp};
use t3_signal_teams::{
    BACKOFF_FIRST_WAIT, ChannelTarget, DeltaError, DeltaPage, DeltaState, LinkError,
    MAX_THROTTLE_RETRIES, MalformedTarget, Message, Next, Part, REFRESH_MARGIN, Token, TokenError,
    backoff_wait, check_link, detect, retry_after, throttle_wait,
};

/// 2026-01-01T00:00:00Z
const NOTICED_AT: UtcTimestamp = UtcTimestamp::from_unix_seconds(1_767_225_600);

const DELTA_LINK: &str =
    "https://graph.microsoft.com/v1.0/teams/t/channels/c/messages/delta?$deltatoken=d1";
const NEXT_LINK: &str =
    "https://graph.microsoft.com/v1.0/teams/t/channels/c/messages/delta?$skiptoken=n1";

fn target() -> t3_signal_core::Target {
    t3_signal_core::Target::new(Source::MicrosoftTeams, format!("{TEAM_ID}/{CHANNEL_ID}")).unwrap()
}

/// A page whose link is `link` (its name in `name`) and whose messages are `messages`.
fn page(name: &str, link: Option<&str>, messages: Vec<Value>) -> DeltaPage {
    let mut object = json!({ "value": messages });
    if let Some(link) = link {
        object[name] = json!(link);
    }
    DeltaPage::parse(&object.to_string()).unwrap()
}

fn message(value: Value) -> Message {
    page("@odata.deltaLink", Some(DELTA_LINK), vec![value])
        .messages
        .pop()
        .unwrap()
}

/// A `chatMessage` as Microsoft Graph sends one, with the fields the adapter reads.
fn chat_message(fields: Value) -> Value {
    let mut value = json!({
        "id": "1697000000000",
        "createdDateTime": "2026-01-01T00:00:00.123Z",
        "lastModifiedDateTime": "2026-01-01T00:00:00.123Z",
        "from": { "user": { "displayName": "Alice" } },
        "body": { "contentType": "html", "content": "<p>Hello</p>" }
    });
    if let Value::Object(fields) = fields {
        for (name, field) in fields {
            value[name] = field;
        }
    }
    value
}

// ---------------------------------------------------------------------------------------
// The form of a target
// ---------------------------------------------------------------------------------------

#[test]
fn target_form_is_team_id_over_channel_id() {
    let channel = ChannelTarget::parse("team-1/19:abc@thread.tacv2").unwrap();
    assert_eq!(channel.team_id(), "team-1");
    assert_eq!(channel.channel_id(), "19:abc@thread.tacv2");
    assert_eq!(channel.to_string(), "team-1/19:abc@thread.tacv2");
    assert_eq!(
        ChannelTarget::parse(&format!("{TEAM_ID}/{CHANNEL_ID}"))
            .unwrap()
            .channel_id(),
        CHANNEL_ID
    );
}

#[test]
fn target_form_initial_delta_url_percent_encodes_the_ids() {
    let channel = ChannelTarget::parse("team+id/19:abc@thread.tacv2").unwrap();
    assert_eq!(
        channel.initial_delta_url("https://graph.microsoft.com/v1.0/"),
        "https://graph.microsoft.com/v1.0/teams/team%2Bid/channels/19%3Aabc%40thread.tacv2/messages/delta"
    );
    assert_eq!(
        ChannelTarget::parse("t/c")
            .unwrap()
            .initial_delta_url("https://example.com/graph"),
        "https://example.com/graph/teams/t/channels/c/messages/delta"
    );
}

#[test]
fn target_form_message_url_is_the_deep_link_of_the_message() {
    let channel = ChannelTarget::parse("team-1/19:abc@thread.tacv2").unwrap();
    assert_eq!(
        channel.message_url(
            "https://teams.microsoft.com/",
            "tenant-1",
            "1697000000000",
            None
        ),
        "https://teams.microsoft.com/l/message/19%3Aabc%40thread.tacv2/1697000000000?groupId=team-1&tenantId=tenant-1"
    );
    assert_eq!(
        channel.message_url(
            "https://teams.microsoft.com",
            "tenant 1",
            "1697000000001",
            Some("1697000000000")
        ),
        "https://teams.microsoft.com/l/message/19%3Aabc%40thread.tacv2/1697000000001/1697000000000?groupId=team-1&tenantId=tenant%201"
    );
    // An empty reply id adds no segment.
    assert_eq!(
        channel.message_url("https://teams.microsoft.com", "t", "m", Some("")),
        "https://teams.microsoft.com/l/message/19%3Aabc%40thread.tacv2/m?groupId=team-1&tenantId=t"
    );
}

#[test]
fn target_form_malformed_values_are_values_of_the_named_error_type() {
    let cases: Vec<(&str, MalformedTarget)> = vec![
        ("no-separator", MalformedTarget::NoSeparator),
        ("", MalformedTarget::NoSeparator),
        ("/channel", MalformedTarget::EmptyTeamId),
        ("team/", MalformedTarget::EmptyChannelId),
        ("team/", MalformedTarget::EmptyChannelId),
        ("a/b/c", MalformedTarget::ExtraSeparator),
        (
            "team id/channel",
            MalformedTarget::InvalidCharacter {
                part: Part::TeamId,
                character: ' ',
            },
        ),
        (
            "team/chan\u{2028}nel",
            MalformedTarget::InvalidCharacter {
                part: Part::ChannelId,
                character: '\u{2028}',
            },
        ),
        (
            "team/channel\u{85}",
            MalformedTarget::InvalidCharacter {
                part: Part::ChannelId,
                character: '\u{85}',
            },
        ),
    ];
    for (value, expected) in cases {
        let error = ChannelTarget::parse(value).unwrap_err();
        assert_eq!(error, expected, "{value:?}");
        let line = error.to_string();
        assert!(line.starts_with("not <team-id>/<channel-id>: "), "{line}");
        assert!(!line.contains('\n'), "{line}");
    }
}

#[test]
fn check_link_accepts_the_same_scheme_and_authority_and_a_path_under_the_base() {
    let base = "https://graph.microsoft.com/v1.0";
    for accepted in [
        "https://graph.microsoft.com/v1.0/teams/t/channels/c/messages/delta?$skiptoken=abc",
        "https://graph.microsoft.com/v1.0",
        "https://graph.microsoft.com/v1.0?x",
        "HTTPS://GRAPH.MICROSOFT.COM/v1.0/teams/t",
    ] {
        assert_eq!(check_link(base, accepted), Ok(()), "{accepted}");
    }
    assert_eq!(
        check_link(
            "https://graph.microsoft.com/v1.0/",
            "https://graph.microsoft.com/v1.0/teams"
        ),
        Ok(())
    );
    // A base without a path accepts every path of its origin.
    assert_eq!(
        check_link("http://127.0.0.1:4000", "http://127.0.0.1:4000/anything"),
        Ok(())
    );
    assert_eq!(
        check_link("http://127.0.0.1:4000/", "http://127.0.0.1:4000/anything"),
        Ok(())
    );
    assert_eq!(
        check_link(
            "https://graph.microsoft.com",
            "https://graph.microsoft.com/v1.0/teams"
        ),
        Ok(())
    );
    // The opaque query is neither read nor changed: it stays in the link the adapter requests.
    let link = "https://graph.microsoft.com/v1.0/teams/t/channels/c/messages/delta?$skiptoken=a%2Fb%3Dc&x=1";
    assert_eq!(check_link(base, link), Ok(()));
}

#[test]
fn check_link_refuses_a_uri_that_is_not_on_the_configured_graph() {
    let base = "https://graph.microsoft.com/v1.0";
    for foreign in [
        "http://graph.microsoft.com/v1.0/teams",
        "https://graph.microsoft.com:444/v1.0/teams",
        // An explicit port is another authority, the default one included.
        "https://graph.microsoft.com:443/v1.0/teams",
        "https://graph.microsoft.com.evil.example/v1.0/teams",
        "https://graph.microsoft.com@evil.example/v1.0/teams",
        "https://evil.example/v1.0/teams",
        "https://graph.microsoft.com/v1.0evil/teams",
        "https://graph.microsoft.com/v1",
        "https://graph.microsoft.com/v2.0/teams",
        "https://graph.microsoft.com/",
        "https://graph.microsoft.com",
        // A URI without scheme or authority.
        "/v1.0/teams",
    ] {
        assert_eq!(
            check_link(base, foreign),
            Err(LinkError::Foreign(foreign.to_string())),
            "{foreign}"
        );
    }
    // A base that is not an absolute URI puts every link outside the Graph.
    assert_eq!(
        check_link("graph.microsoft.com", "https://graph.microsoft.com/v1.0"),
        Err(LinkError::Foreign(
            "https://graph.microsoft.com/v1.0".to_string()
        ))
    );
    assert_eq!(
        check_link("", "https://graph.microsoft.com/v1.0"),
        Err(LinkError::Foreign(
            "https://graph.microsoft.com/v1.0".to_string()
        ))
    );
}

#[test]
fn check_link_refuses_a_uri_the_http_client_cannot_request_even_on_the_same_origin() {
    let base = "https://graph.microsoft.com/v1.0";
    for malformed in [
        // The example of the review: a same-origin link with a space and a newline.
        "https://graph.microsoft.com/v1.0/teams/invalid path\n",
        "https://graph.microsoft.com/v1.0/teams/a b",
        "https://graph.microsoft.com/v1.0/teams/tab\there",
        "https://graph.microsoft.com/v1.0/teams/<script>",
        // A byte outside ASCII: `http::Uri` accepts it, a request line cannot carry it.
        "https://graph.microsoft.com/v1.0/tëams",
        // A relative path without a leading `/` does not parse.
        "teams/t/channels/c/messages/delta",
        "",
        "https://",
    ] {
        assert_eq!(
            check_link(base, malformed),
            Err(LinkError::Malformed(malformed.to_string())),
            "{malformed:?}"
        );
    }
    // The messages stay one line and show the cause as an escape.
    let error = check_link(
        base,
        "https://graph.microsoft.com/v1.0/teams/invalid path\n",
    )
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        r#"not a URI the HTTP client can request: "https://graph.microsoft.com/v1.0/teams/invalid path\n""#
    );
    assert!(!error.to_string().contains('\n'));
    let error = check_link(base, "https://evil.example/v1.0").unwrap_err();
    assert_eq!(
        error.to_string(),
        r#"not on the configured Microsoft Graph: "https://evil.example/v1.0""#
    );
}

// ---------------------------------------------------------------------------------------
// Change detection
// ---------------------------------------------------------------------------------------

#[test]
fn delta_state_start_url_is_the_kept_delta_link_or_the_initial_request() {
    let initial = DeltaState::new();
    assert!(initial.is_initial());
    assert_eq!(initial.delta_link(), None);
    assert_eq!(initial.start_url("/initial"), "/initial");

    let kept = DeltaState::with_delta_link(DELTA_LINK);
    assert!(!kept.is_initial());
    assert_eq!(kept.delta_link(), Some(DELTA_LINK));
    assert_eq!(kept.start_url("/initial"), DELTA_LINK);
}

#[test]
fn detect_first_round_follows_the_next_link_and_reports_no_change() {
    let state = DeltaState::new();
    let fetched = page(
        "@odata.nextLink",
        Some(NEXT_LINK),
        vec![chat_message(json!({}))],
    );
    let detection = detect(&state, fetched).unwrap();
    assert!(detection.messages.is_empty());
    assert_eq!(detection.next, Next::More(NEXT_LINK.to_string()));
}

#[test]
fn detect_first_round_records_the_delta_link_and_reports_no_change() {
    let state = DeltaState::new();
    let fetched = page(
        "@odata.deltaLink",
        Some(DELTA_LINK),
        vec![chat_message(json!({}))],
    );
    let detection = detect(&state, fetched).unwrap();
    assert!(detection.messages.is_empty());
    assert_eq!(detection.next, Next::Complete(DELTA_LINK.to_string()));
}

#[test]
fn detect_later_round_reports_every_message_not_removed_in_the_order_of_the_page() {
    let state = DeltaState::with_delta_link(DELTA_LINK);
    let messages = vec![
        chat_message(json!({ "id": "1" })),
        chat_message(json!({ "id": "2", "@removed": { "reason": "deleted" } })),
        chat_message(json!({ "id": "3" })),
        chat_message(json!({ "id": "4", "@removed": { "reason": "changed" } })),
    ];
    let fetched = page("@odata.deltaLink", Some(DELTA_LINK), messages);
    let detection = detect(&state, fetched).unwrap();
    let ids: Vec<&str> = detection
        .messages
        .iter()
        .map(|message| message.id().unwrap())
        .collect();
    assert_eq!(ids, ["1", "3"]);
    assert_eq!(detection.next, Next::Complete(DELTA_LINK.to_string()));
}

#[test]
fn detect_later_round_follows_the_next_link_and_reports_the_messages_of_the_page() {
    let state = DeltaState::with_delta_link(DELTA_LINK);
    let fetched = page(
        "@odata.nextLink",
        Some(NEXT_LINK),
        vec![chat_message(json!({}))],
    );
    let detection = detect(&state, fetched).unwrap();
    assert_eq!(detection.messages.len(), 1);
    assert_eq!(detection.next, Next::More(NEXT_LINK.to_string()));
}

#[test]
fn detect_page_without_link_with_both_links_or_with_an_empty_link_is_an_error() {
    let state = DeltaState::with_delta_link(DELTA_LINK);
    let none = page("@odata.deltaLink", None, vec![]);
    assert!(matches!(detect(&state, none), Err(DeltaError::NoLink)));

    let both = DeltaPage::parse(
        &json!({ "value": [], "@odata.nextLink": NEXT_LINK, "@odata.deltaLink": DELTA_LINK })
            .to_string(),
    )
    .unwrap();
    assert!(matches!(detect(&state, both), Err(DeltaError::BothLinks)));

    let empty_next = page("@odata.nextLink", Some(""), vec![]);
    assert!(matches!(
        detect(&state, empty_next),
        Err(DeltaError::EmptyLink)
    ));

    let empty_delta = page("@odata.deltaLink", Some(""), vec![]);
    assert!(matches!(
        detect(&state, empty_delta),
        Err(DeltaError::EmptyLink)
    ));
}

#[test]
fn delta_page_unparsable_json_is_an_error_value() {
    for body in [
        "",
        "not json",
        "[]",
        "null",
        r#"{"value": {}}"#,
        r#"{"value": [1]}"#,
        r#"{"@odata.deltaLink": 5}"#,
    ] {
        let error = DeltaPage::parse(body).unwrap_err();
        assert!(matches!(error, DeltaError::Json(_)), "{body:?}: {error}");
        assert!(
            error
                .to_string()
                .starts_with("not the JSON of a delta page"),
            "{body:?}"
        );
    }
}

#[test]
fn delta_page_without_value_has_no_message() {
    let fetched = DeltaPage::parse(r#"{"@odata.deltaLink":"https://example.com/d"}"#).unwrap();
    assert!(fetched.messages.is_empty());
    assert_eq!(fetched.delta_link.as_deref(), Some("https://example.com/d"));
    assert_eq!(fetched.next_link, None);
}

// ---------------------------------------------------------------------------------------
// One message as a change
// ---------------------------------------------------------------------------------------

#[test]
fn message_change_has_the_source_the_target_the_time_and_the_link() {
    let channel = ChannelTarget::parse(&format!("{TEAM_ID}/{CHANNEL_ID}")).unwrap();
    let context = t3_signal_teams::ChangeContext {
        target: &target(),
        channel: &channel,
        teams_base_url: "https://teams.microsoft.com",
        tenant_id: "tenant-1",
    };
    let message = message(chat_message(
        json!({ "webUrl": "https://teams.microsoft.com/l/message/c/1" }),
    ));
    let change = message.to_change(&context, NOTICED_AT);
    assert_eq!(change.source, Source::MicrosoftTeams);
    assert_eq!(change.target, target());
    assert_eq!(change.summary, "new message from Alice: Hello");
    assert_eq!(
        change.link.as_deref(),
        Some("https://teams.microsoft.com/l/message/c/1")
    );
    assert_eq!(change.noticed_at, NOTICED_AT);
    assert_eq!(
        change.notification().render(),
        "### t3-signal: microsoft-teams change\n\
         - source: microsoft-teams\n\
         - target: 02bd9fd6-8f93-4758-87c3-1fb7b40457c5/19:2f9d5efd-12f9-4c0b-9c83-ecb1a6f4b3e4_thread.tacv2\n\
         - change: new message from Alice: Hello\n\
         - at: 2026-01-01T00:00:00Z\n\
         - link: https://teams.microsoft.com/l/message/c/1"
    );
}

#[test]
fn message_summary_is_one_line_with_the_sender_and_an_excerpt() {
    let message = message(chat_message(json!({
        "body": { "contentType": "html", "content": "<p><at id=\"0\">Bob</at>&nbsp;the deploy is <b>done</b>:</p><pre>3 hosts\n2 failed</pre>" }
    })));
    assert_eq!(
        message.summary(),
        "new message from Alice: Bob the deploy is done: 3 hosts 2 failed"
    );
    assert!(!message.summary().contains('\n'));
}

#[test]
fn message_summary_names_an_edited_message_when_modified_after_created() {
    let same = message(chat_message(json!({
        "createdDateTime": "2026-01-01T00:00:00Z",
        "lastModifiedDateTime": "2026-01-01T00:00:00Z"
    })));
    assert!(!same.is_edited());
    assert!(same.summary().starts_with("new message"));

    let edited = message(chat_message(json!({
        "createdDateTime": "2026-01-01T00:00:00.123Z",
        "lastModifiedDateTime": "2026-01-01T00:00:00.124Z"
    })));
    assert!(edited.is_edited());
    assert!(edited.summary().starts_with("edited message from Alice:"));

    // Later by seconds, minutes, or a later date in a different field.
    for (created, modified) in [
        ("2026-01-01T00:00:00Z", "2026-01-01T00:00:01Z"),
        ("2026-01-01T00:00:00Z", "2026-01-01T00:01:00Z"),
        ("2026-12-31T23:59:59Z", "2027-01-01T00:00:00Z"),
        ("2026-01-01T00:00:00.1Z", "2026-01-01T00:00:00.11Z"),
    ] {
        let value = message(chat_message(
            json!({ "createdDateTime": created, "lastModifiedDateTime": modified }),
        ));
        assert!(value.is_edited(), "{created} -> {modified}");
    }
    // Before, equal, missing, or in another form: not edited.
    for (created, modified) in [
        ("2026-01-01T00:00:01Z", "2026-01-01T00:00:00Z"),
        ("2026-01-01T00:00:00.1Z", "2026-01-01T00:00:00.1Z"),
        ("2026-01-01T00:00:00.100Z", "2026-01-01T00:00:00.09Z"),
        ("2026-01-01T00:00:00.1Z", "2026-01-01T00:00:00.10Z"),
    ] {
        let value = message(chat_message(
            json!({ "createdDateTime": created, "lastModifiedDateTime": modified }),
        ));
        assert!(!value.is_edited(), "{created} -> {modified}");
    }
    let missing = message(chat_message(json!({ "lastModifiedDateTime": null })));
    assert!(!missing.is_edited());
    let other_form = message(chat_message(
        json!({ "lastModifiedDateTime": "2026-01-01T00:00:00+00:00" }),
    ));
    assert!(!other_form.is_edited());
}

#[test]
fn message_summary_names_the_sender_of_each_kind_or_none() {
    let application = message(chat_message(
        json!({ "from": { "application": { "displayName": "Deploy Bot", "applicationIdentityType": "bot" } } }),
    ));
    assert_eq!(application.sender(), Some("Deploy Bot"));
    assert!(
        application
            .summary()
            .starts_with("new message from Deploy Bot:")
    );

    let device = message(chat_message(
        json!({ "from": { "device": { "displayName": "Room screen" } } }),
    ));
    assert_eq!(device.sender(), Some("Room screen"));

    let user_first = message(chat_message(
        json!({ "from": { "user": { "displayName": "Alice" }, "application": { "displayName": "App" } } }),
    ));
    assert_eq!(user_first.sender(), Some("Alice"));

    for from in [
        json!(null),
        json!({}),
        json!({ "user": { "displayName": "" } }),
    ] {
        let unknown = message(chat_message(json!({ "from": from })));
        assert_eq!(unknown.sender(), None);
        assert!(
            unknown
                .summary()
                .starts_with("new message from unknown sender:")
        );
    }

    let spaced = message(chat_message(
        json!({ "from": { "user": { "displayName": "Alice\n  Smith" } } }),
    ));
    assert!(
        spaced
            .summary()
            .starts_with("new message from Alice Smith:")
    );
}

#[test]
fn message_summary_has_an_excerpt_or_no_text() {
    let long = "é".repeat(201);
    let long_message = message(chat_message(json!({ "body": { "content": long } })));
    let summary = long_message.summary();
    let excerpt = summary.strip_prefix("new message from Alice: ").unwrap();
    assert_eq!(excerpt.chars().count(), 201);
    assert!(excerpt.ends_with('…'));

    let empty = message(chat_message(
        json!({ "body": { "content": "<attachment id=\"1\"></attachment>" } }),
    ));
    assert_eq!(empty.summary(), "new message from Alice: (no text)");

    let no_body = message(chat_message(json!({ "body": null })));
    assert_eq!(no_body.summary(), "new message from Alice: (no text)");

    let line_breaks = message(chat_message(
        json!({ "body": { "content": "a\r\nb\nc\rd\u{2028}e" } }),
    ));
    assert_eq!(line_breaks.summary(), "new message from Alice: a b c d e");
}

#[test]
fn message_link_prefers_web_url_then_builds_the_deep_link_then_none() {
    let channel = ChannelTarget::parse("team-1/19:abc@thread.tacv2").unwrap();
    let web_url = message(chat_message(
        json!({ "webUrl": "https://teams.microsoft.com/l/message/x/1", "id": "ignored" }),
    ));
    assert_eq!(
        web_url
            .link(&channel, "https://teams.microsoft.com", "tenant-1")
            .as_deref(),
        Some("https://teams.microsoft.com/l/message/x/1")
    );

    let built = message(chat_message(json!({ "id": "1697000000000" })));
    assert_eq!(
        built
            .link(&channel, "https://teams.microsoft.com", "tenant-1")
            .as_deref(),
        Some(
            "https://teams.microsoft.com/l/message/19%3Aabc%40thread.tacv2/1697000000000?groupId=team-1&tenantId=tenant-1"
        )
    );

    let reply = message(chat_message(
        json!({ "id": "1697000000001", "replyToId": "1697000000000" }),
    ));
    assert_eq!(
        reply
            .link(&channel, "https://teams.microsoft.com", "tenant-1")
            .as_deref(),
        Some(
            "https://teams.microsoft.com/l/message/19%3Aabc%40thread.tacv2/1697000000001/1697000000000?groupId=team-1&tenantId=tenant-1"
        )
    );

    for fields in [
        json!({ "id": null }),
        json!({ "id": "" }),
        json!({ "id": 5 }),
        json!({ "id": null, "webUrl": "" }),
    ] {
        let none = message(chat_message(fields.clone()));
        assert_eq!(
            none.link(&channel, "https://teams.microsoft.com", "tenant-1"),
            None,
            "{fields}"
        );
        let context = t3_signal_teams::ChangeContext {
            target: &target(),
            channel: &channel,
            teams_base_url: "https://teams.microsoft.com",
            tenant_id: "tenant-1",
        };
        assert_eq!(none.to_change(&context, NOTICED_AT).link, None);
    }
}

#[test]
fn message_is_removed_only_when_graph_marks_it() {
    assert!(message(chat_message(json!({ "@removed": { "reason": "deleted" } }))).is_removed());
    assert!(message(chat_message(json!({ "@removed": {} }))).is_removed());
    assert!(!message(chat_message(json!({ "@removed": null }))).is_removed());
    assert!(!message(chat_message(json!({}))).is_removed());
}

#[test]
fn plain_text_decodes_entities_strips_tags_and_collapses_whitespace() {
    use t3_signal_teams::message::{collapse_whitespace, decode_entities, excerpt, strip_tags};
    let html = "<p>a &amp; b &lt;c&gt; &quot;d&quot; &#39;e&#39; &nbsp;f&#160;&#x41;&#X42; &unknown; &</p><br/>\t<g";
    let text = collapse_whitespace(&decode_entities(&strip_tags(html)));
    assert_eq!(text, "a & b <c> \"d\" 'e' f AB &unknown; &");
    assert_eq!(strip_tags("<p>ab</p>"), " ab ");
    assert_eq!(strip_tags("a < b > c"), "a  c", "an inline tag vanishes");
    assert_eq!(
        strip_tags("<b>bold</b> <at id=\"1\">name</at>:"),
        "bold name:"
    );
    assert_eq!(strip_tags("<li>a<li>b"), " a b");
    assert_eq!(strip_tags("x<br/>y"), "x y");
    assert_eq!(
        strip_tags("<P>a</P><DIV>b</DIV>"),
        " a  b ",
        "tag names are case-insensitive"
    );
    assert_eq!(decode_entities("&amp;lt;"), "&lt;");
    assert_eq!(decode_entities("&#1114112;"), "&#1114112;");
    assert_eq!(decode_entities("&#xZZ;"), "&#xZZ;");
    assert_eq!(collapse_whitespace(" a\u{3000}\tb \nc "), "a b c");
    assert_eq!(excerpt(""), "(no text)");
    assert_eq!(
        excerpt(&"ab".repeat(100)),
        "ab".repeat(100),
        "EXCERPT_LEN characters are kept whole"
    );
    assert_eq!(excerpt(&"ab".repeat(101)), format!("{}…", "ab".repeat(100)));
    assert_eq!(
        excerpt(&"é".repeat(201)).chars().count(),
        201,
        "cut at a character boundary"
    );
}

#[test]
fn parse_instant_accepts_the_form_of_graph_and_refuses_any_other() {
    use t3_signal_teams::message::parse_instant;
    assert_eq!(
        parse_instant("2026-01-01T00:00:00Z"),
        parse_instant("2026-01-01T00:00:00.000Z")
    );
    assert!(parse_instant("2026-01-01T00:00:00.1Z") < parse_instant("2026-01-01T00:00:00.11Z"));
    assert_eq!(
        parse_instant("2026-01-01T00:00:00.1Z"),
        parse_instant("2026-01-01T00:00:00.10Z"),
        "a tenth of a second is a tenth of a second however it is written"
    );
    assert!(parse_instant("2026-01-01T00:00:00Z") < parse_instant("2026-01-01T00:00:01Z"));
    assert!(parse_instant("2026-12-31T23:59:59.999Z") < parse_instant("2027-01-01T00:00:00Z"));
    for other in [
        "",
        "2026-01-01",
        "2026-01-01T00:00:00",
        "2026-01-01 00:00:00Z",
        "2026-13-01T00:00:00Z",
        "2026-01-32T00:00:00Z",
        "2026-01-01T24:00:00Z",
        "2026-01-01T00:60:00Z",
        "2026-01-01T00:00:61Z",
        "2026-01-01T00:00:00+00:00",
        "2026-01-01T00:00:00.Z",
        "2026-01-01T00:00:00.abcZ",
        "2026-01-01T00:00:00.123",
        "2026-0a-01T00:00:00Z",
        "2026-01-01T00:00:0aZ",
    ] {
        assert_eq!(parse_instant(other), None, "{other:?}");
    }
}

// ---------------------------------------------------------------------------------------
// The access token (REQ-TEAMS-05)
// ---------------------------------------------------------------------------------------

#[test]
fn req_teams_05_token_is_replaced_before_it_expires() {
    let token = Token::parse_response(
        r#"{"token_type":"Bearer","expires_in":3599,"access_token":"t"}"#,
        1_000,
    )
    .unwrap();
    assert_eq!(token.access_token, "t");
    assert_eq!(token.expires_at(), 4_599);
    assert_eq!(token.replace_at(), 4_539);
    assert_eq!(REFRESH_MARGIN, Duration::from_secs(60));

    // Used until the margin before expiry, replaced from then on, and never after expiry.
    assert!(!token.needs_replacement_at(1_000));
    assert!(!token.needs_replacement_at(4_538));
    assert!(token.needs_replacement_at(4_539));
    assert!(token.needs_replacement_at(4_598));
    assert!(token.needs_replacement_at(4_599));
    assert!(token.needs_replacement_at(u64::MAX));

    // A token that lives shorter than the margin is replaced before every use after it was
    // obtained: it expires at 130 and is replaced from 70 on.
    let short = Token::parse_response(r#"{"expires_in":30,"access_token":"t"}"#, 100).unwrap();
    assert_eq!(short.expires_at(), 130);
    assert_eq!(short.replace_at(), 70);
    assert!(short.needs_replacement_at(100));
    let forever = Token::parse_response(
        r#"{"expires_in":18446744073709551615,"access_token":"t"}"#,
        100,
    )
    .unwrap();
    assert_eq!(forever.expires_at(), u64::MAX);
    assert!(!forever.needs_replacement_at(u64::MAX - 61));
    assert!(forever.needs_replacement_at(u64::MAX - 60));
    assert!(forever.needs_replacement_at(u64::MAX));
}

#[test]
fn token_response_that_is_not_a_token_response_is_an_error_value() {
    for body in [
        "",
        "not json",
        "{}",
        r#"{"access_token":"t"}"#,
        r#"{"expires_in":3600}"#,
        r#"{"access_token":"","expires_in":3600}"#,
        r#"{"access_token":5,"expires_in":3600}"#,
        r#"{"access_token":"t","expires_in":-1}"#,
        r#"{"access_token":"t","expires_in":"3600"}"#,
    ] {
        let error = Token::parse_response(body, 0).unwrap_err();
        match &error {
            TokenError::NoAccessToken => {
                assert_eq!(body, r#"{"access_token":"","expires_in":3600}"#)
            }
            TokenError::Json(_) => {}
            TokenError::Status(status) => panic!("status {status} for {body:?}"),
        }
        assert!(!error.to_string().contains('\n'), "{body:?}");
    }
    assert_eq!(
        TokenError::Status(500).to_string(),
        "the token endpoint answered 500"
    );
}

#[test]
fn token_request_body_is_form_encoded() {
    assert_eq!(
        Token::request_body(&[
            ("grant_type", "client_credentials"),
            ("client_id", "id"),
            ("client_secret", "s3cr3t+/="),
            ("scope", "https://graph.microsoft.com/.default"),
        ]),
        "grant_type=client_credentials&client_id=id&client_secret=s3cr3t%2B%2F%3D&scope=https%3A%2F%2Fgraph.microsoft.com%2F.default"
    );
    assert_eq!(Token::request_body(&[]), "");
}

// ---------------------------------------------------------------------------------------
// The wait after a 429 response (REQ-TEAMS-06)
// ---------------------------------------------------------------------------------------

#[test]
fn req_teams_06_retry_after_is_the_seconds_of_the_header_or_absent() {
    assert_eq!(retry_after(Some("7")), Some(Duration::from_secs(7)));
    assert_eq!(retry_after(Some(" 0 ")), Some(Duration::ZERO));
    assert_eq!(
        retry_after(Some("18446744073709551615")),
        Some(Duration::from_secs(u64::MAX))
    );
    for absent in [
        None,
        Some(""),
        Some("abc"),
        Some("-1"),
        Some("1.5"),
        Some("Wed, 21 Oct 2015 07:28:00 GMT"),
        Some("18446744073709551616"),
    ] {
        assert_eq!(retry_after(absent), None, "{absent:?}");
    }
}

#[test]
fn req_teams_06_backoff_doubles_each_time_and_saturates() {
    assert_eq!(BACKOFF_FIRST_WAIT, Duration::from_secs(2));
    let expected: Vec<Duration> = [2, 4, 8, 16, 32]
        .iter()
        .map(|s| Duration::from_secs(*s))
        .collect();
    let actual: Vec<Duration> = (1..=MAX_THROTTLE_RETRIES).map(backoff_wait).collect();
    assert_eq!(actual, expected);
    assert_eq!(backoff_wait(0), BACKOFF_FIRST_WAIT);
    assert_eq!(backoff_wait(u32::MAX), Duration::MAX);
    // 2 s doubled 62 times is 2^63 s; doubled once more it no longer fits in a Duration.
    assert_eq!(backoff_wait(63), Duration::from_secs(1 << 63));
    assert_eq!(backoff_wait(64), Duration::MAX);
    assert_eq!(backoff_wait(65), Duration::MAX);
}

#[test]
fn req_teams_06_wait_prefers_retry_after_and_backs_off_otherwise() {
    assert_eq!(throttle_wait(Some("7"), 3), Duration::from_secs(7));
    assert_eq!(throttle_wait(None, 1), Duration::from_secs(2));
    assert_eq!(throttle_wait(Some("later"), 2), Duration::from_secs(4));
}
