//! Tests of the Microsoft Teams I/O adapter against a fake Microsoft Graph and token endpoint on
//! a local port, with paused time: the adapter's requests and waits are read from what the fake
//! server received and from what the paused clock was asked to wait (`REQ-TEAMS-05`,
//! `REQ-TEAMS-06`, `REQ-TEAMS-08`).
//!
//! Each test scripts the responses in the order the adapter's requests arrive, polls, and
//! checks the requests (method, target, headers, body, and the time of the paused clock when
//! they arrived), the waits the adapter asked for, the changes it reported, and the delta link
//! it kept.

mod common;

use std::cell::Cell;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use common::{
    CHANNEL_ID, CLIENT_ID, CLIENT_SECRET, ENCODED_CHANNEL, FakeServer, PausedClock, T0, TEAM_ID,
    TENANT_ID, drop_connection, ok, path_of, target, token, with_status,
};
use serde_json::{Value, json};
use t3_signal_core::{Source, Target, UtcTimestamp};
use t3_signal_teams::{
    Adapter, AdapterError, Config, ConfigError, DEFAULT_POLL_INTERVAL, DeltaError,
    MAX_PAGES_PER_ROUND, MAX_THROTTLE_RETRIES, MalformedTarget, Part, TokenError,
};

/// The interval of the fixture: a minute, so that a test can cover two rounds. The default of
/// the adapter is a day (Microsoft's polling requirements).
const TEST_INTERVAL: Duration = Duration::from_secs(60);

/// The initial delta request of [`target`], as a request target: the channel id is
/// percent-encoded in the path.
fn initial_target() -> String {
    format!("/teams/{TEAM_ID}/channels/{ENCODED_CHANNEL}/messages/delta")
}

/// Another channel of the same team, polled after [`target`] in a round.
fn other_target() -> Target {
    Target::new(
        Source::MicrosoftTeams,
        format!("{TEAM_ID}/19:other_channel@thread.tacv2"),
    )
    .unwrap()
}

/// The initial delta request of [`other_target`], as a request target.
fn other_initial_target() -> String {
    format!("/teams/{TEAM_ID}/channels/19%3Aother_channel%40thread.tacv2/messages/delta")
}

/// The deep link of the message `id` of [`target`] on the default Microsoft Teams host, with the
/// reply `reply` when given.
fn deep_link(id: &str, reply: Option<&str>) -> String {
    format!(
        "https://teams.microsoft.com/l/message/{ENCODED_CHANNEL}/{id}{reply}?groupId={TEAM_ID}&tenantId={TENANT_ID}",
        reply = reply.map_or(String::new(), |reply| format!("/{reply}"))
    )
}

/// The adapter on a fake server, with the clock the server stamps requests with.
struct Fixture {
    adapter: Adapter,
    clock: Arc<PausedClock>,
    server: FakeServer,
}

/// The adapter configured for the fake server: Graph and the token endpoint are on its local
/// port, and a round is one minute apart.
fn fixture() -> Fixture {
    fixture_configured(|_| {})
}

/// [`fixture`] with `tune` applied to the configuration before the adapter is built.
fn fixture_configured(tune: impl FnOnce(&mut Config)) -> Fixture {
    let clock = PausedClock::at(T0);
    let server = FakeServer::start(Arc::clone(&clock));
    let mut config = Config::new(TENANT_ID, CLIENT_ID, CLIENT_SECRET);
    config.graph_base_url = server.base_url.clone();
    config.login_base_url = server.base_url.clone();
    config.poll_interval = TEST_INTERVAL;
    config.request_timeout = Duration::from_secs(5);
    tune(&mut config);
    let adapter = Adapter::new(config, clock.clone());
    Fixture {
        adapter,
        clock,
        server,
    }
}

/// The body of a delta page with `value` = `messages` and the given links.
fn page(next: Option<&str>, delta: Option<&str>, messages: Vec<Value>) -> String {
    let mut object = json!({ "value": messages });
    if let Some(next) = next {
        object["@odata.nextLink"] = json!(next);
    }
    if let Some(delta) = delta {
        object["@odata.deltaLink"] = json!(delta);
    }
    object.to_string()
}

/// The body of a last page: `@odata.deltaLink` is `delta`.
fn delta_page(delta: &str, messages: Vec<Value>) -> String {
    page(None, Some(delta), messages)
}

/// The body of a page followed by another: `@odata.nextLink` is `next`.
fn next_page(next: &str, messages: Vec<Value>) -> String {
    page(Some(next), None, messages)
}

/// A `chatMessage` as Microsoft Graph sends one. `edited` sets `lastModifiedDateTime` after
/// `createdDateTime`.
fn message(id: &str, sender: &str, content: &str, edited: bool) -> Value {
    json!({
        "id": id,
        "createdDateTime": "2026-01-01T00:00:00Z",
        "lastModifiedDateTime": if edited { "2026-01-01T00:01:00Z" } else { "2026-01-01T00:00:00Z" },
        "from": { "user": { "displayName": sender } },
        "body": { "contentType": "html", "content": content }
    })
}

/// The request targets of Microsoft Graph, as the fake server received them.
fn graph_targets(f: &Fixture) -> Vec<String> {
    f.server
        .graph_requests()
        .into_iter()
        .map(|request| request.target)
        .collect()
}

/// The times of the requests to Microsoft Graph, as the fake server received them.
fn graph_times(f: &Fixture) -> Vec<u64> {
    f.server
        .graph_requests()
        .into_iter()
        .map(|request| request.at)
        .collect()
}

/// The `Authorization` headers of the requests to Microsoft Graph.
fn graph_authorizations(f: &Fixture) -> Vec<Option<String>> {
    f.server
        .graph_requests()
        .into_iter()
        .map(|request| request.header("Authorization").map(str::to_string))
        .collect()
}

/// Polls `target` once and returns the error of the round.
fn poll_error(f: &mut Fixture) -> AdapterError {
    match f.adapter.poll(&[target()]).remove(0).result {
        Err(error) => error,
        Ok(changes) => panic!("expected a failure, got {changes:?}"),
    }
}

/// Polls `target` once and returns the changes of the round.
fn poll_changes(f: &mut Fixture) -> Vec<t3_signal_core::Change> {
    match f.adapter.poll(&[target()]).remove(0).result {
        Ok(changes) => changes,
        Err(error) => panic!("expected changes, got {error}"),
    }
}

// ---------------------------------------------------------------------------------------
// REQ-TEAMS-05: the access token
// ---------------------------------------------------------------------------------------

#[test]
fn req_teams_05_token_is_obtained_with_the_client_credentials_flow_and_sent_as_bearer() {
    let mut f = fixture();
    let d1 = f.server.delta_url("d1");
    f.server
        .push_all([token("token-1", 3599), ok(delta_page(&d1, vec![]))]);

    assert!(poll_changes(&mut f).is_empty());
    assert_eq!(f.adapter.delta_link(&target()), Some(d1.as_str()));

    // The token endpoint gets one POST of the client credentials flow.
    let token_requests = f.server.token_requests();
    assert_eq!(token_requests.len(), 1);
    assert_eq!(token_requests[0].method, "POST");
    assert_eq!(token_requests[0].at, T0);
    assert_eq!(
        token_requests[0].header("Content-Type"),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(
        token_requests[0].body,
        format!(
            "grant_type=client_credentials&client_id={CLIENT_ID}&client_secret=s3cr3t%2B%2F%3D&scope=https%3A%2F%2Fgraph.microsoft.com%2F.default"
        )
    );

    // The request to Microsoft Graph is the initial delta request of the channel with the token
    // as a Bearer token.
    let graph = f.server.graph_requests();
    assert_eq!(graph.len(), 1);
    assert_eq!(graph[0].method, "GET");
    assert_eq!(graph[0].target, initial_target());
    assert_eq!(graph[0].header("Authorization"), Some("Bearer token-1"));
    assert_eq!(f.server.requests().len(), 2);
    assert!(f.clock.waits().is_empty());
}

#[test]
fn req_teams_05_token_is_replaced_before_it_expires() {
    let mut f = fixture();
    let (d1, d2, d3) = (
        f.server.delta_url("d1"),
        f.server.delta_url("d2"),
        f.server.delta_url("d3"),
    );
    f.server.push_all([
        token("token-1", 3599),
        ok(delta_page(&d1, vec![])),
        ok(delta_page(&d2, vec![])),
        token("token-2", 3599),
        ok(delta_page(&d3, vec![])),
    ]);

    // T0: token-1, which expires 3599 seconds later and is replaced from 3539 seconds later.
    assert!(poll_changes(&mut f).is_empty());
    // One second before the replacement: token-1 is still used and no token is requested.
    f.clock.advance(Duration::from_secs(3538));
    assert!(poll_changes(&mut f).is_empty());
    assert_eq!(f.server.token_requests().len(), 1);
    assert_eq!(
        graph_authorizations(&f),
        [
            Some("Bearer token-1".to_string()),
            Some("Bearer token-1".to_string())
        ]
    );
    // From the replacement on: a new token is requested and sent.
    f.clock.advance(Duration::from_secs(1));
    assert!(poll_changes(&mut f).is_empty());
    let token_requests = f.server.token_requests();
    assert_eq!(token_requests.len(), 2);
    assert_eq!(token_requests[1].at, T0 + 3539);
    assert_eq!(
        token_requests[1].body.split('&').next(),
        Some("grant_type=client_credentials")
    );
    assert_eq!(
        graph_authorizations(&f),
        [
            Some("Bearer token-1".to_string()),
            Some("Bearer token-1".to_string()),
            Some("Bearer token-2".to_string())
        ]
    );
    assert!(f.clock.waits().is_empty());
}

#[test]
fn req_teams_05_unexpected_token_response_is_an_error_value_and_no_graph_request_is_made() {
    let mut f = fixture();
    f.server.push_all([
        with_status(500, &[], "oops"),
        with_status(200, &[("Content-Type", "application/json")], "not json"),
        ok(r#"{"access_token":"","expires_in":3600}"#),
        token("token-1", 3599),
        ok(delta_page(&f.server.delta_url("d1"), vec![])),
    ]);

    let expected: [fn(&AdapterError) -> bool; 3] = [
        |e| matches!(e, AdapterError::Token(TokenError::Status(500))),
        |e| matches!(e, AdapterError::Token(TokenError::Json(_))),
        |e| matches!(e, AdapterError::Token(TokenError::NoAccessToken)),
    ];
    for (round, expected) in expected.iter().enumerate() {
        let error = poll_error(&mut f);
        assert!(expected(&error), "round {round}: {error}");
        assert!(!error.to_string().contains('\n'), "round {round}");
        assert_eq!(f.adapter.delta_link(&target()), None);
    }
    assert!(f.server.graph_requests().is_empty());

    // A good token response after the failures lets the round complete.
    assert!(poll_changes(&mut f).is_empty());
    assert_eq!(f.server.graph_requests().len(), 1);
}

#[test]
fn req_teams_05_token_is_replaced_before_a_retried_request_after_429_responses() {
    let mut f = fixture();
    let (d1, d2) = (f.server.delta_url("d1"), f.server.delta_url("d2"));
    let mut script = vec![token("token-1", 3599), ok(delta_page(&d1, vec![]))];
    script.extend((0..MAX_THROTTLE_RETRIES).map(|_| with_status(429, &[], "")));
    script.push(token("token-2", 3599));
    script.push(ok(delta_page(&d2, vec![])));
    f.server.push_all(script);

    // Round 1 at T0: token-1, valid for 3599 seconds and replaced from T0 + 3539 on.
    assert!(poll_changes(&mut f).is_empty());
    // The round starts 31 seconds before the replacement. Five 429 responses without
    // `Retry-After` make the adapter wait 2, 4, 8, 16, and 32 seconds; the fifth retry goes out
    // 31 seconds after the replacement began, so it must carry a new token.
    f.clock.advance(Duration::from_secs(3539 - 31));
    assert!(poll_changes(&mut f).is_empty());
    assert_eq!(
        graph_times(&f),
        [
            T0,
            T0 + 3508,
            T0 + 3510,
            T0 + 3514,
            T0 + 3522,
            T0 + 3538,
            T0 + 3570
        ]
    );
    assert_eq!(
        f.clock.waits(),
        [
            Duration::from_secs(2),
            Duration::from_secs(4),
            Duration::from_secs(8),
            Duration::from_secs(16),
            Duration::from_secs(32)
        ]
    );
    assert_eq!(
        graph_authorizations(&f),
        [
            Some("Bearer token-1".to_string()),
            Some("Bearer token-1".to_string()),
            Some("Bearer token-1".to_string()),
            Some("Bearer token-1".to_string()),
            Some("Bearer token-1".to_string()),
            Some("Bearer token-1".to_string()),
            Some("Bearer token-2".to_string())
        ],
        "the request at T0 + 3538 still carries token-1 (one second before the replacement) and the retry at T0 + 3570 carries token-2"
    );
    // The new token was requested after the fifth 429 response and before the retry that
    // carries it.
    let requests = f.server.requests();
    assert_eq!(requests.len(), 2 + 5 + 2);
    assert!(
        requests[7]
            .target
            .starts_with(&format!("/{TENANT_ID}/oauth2/"))
    );
    assert_eq!(requests[7].at, T0 + 3570);
    assert!(requests[8].target.starts_with("/teams/"));
    assert_eq!(requests[8].header("Authorization"), Some("Bearer token-2"));
    assert_eq!(f.server.token_requests().len(), 2);
    assert_eq!(f.adapter.delta_link(&target()), Some(d2.as_str()));
}

// ---------------------------------------------------------------------------------------
// REQ-TEAMS-06: the wait after a 429 response
// ---------------------------------------------------------------------------------------

#[test]
fn req_teams_06_waits_the_retry_after_seconds_before_requesting_again() {
    let mut f = fixture();
    let d1 = f.server.delta_url("d1");
    f.server.push_all([
        token("token-1", 3599),
        with_status(
            429,
            &[("Retry-After", "7"), ("Content-Type", "application/json")],
            r#"{"error":{"code":"TooManyRequests","message":"Please wait"}}"#,
        ),
        ok(delta_page(&d1, vec![])),
    ]);

    assert!(poll_changes(&mut f).is_empty());
    assert_eq!(
        graph_times(&f),
        [T0, T0 + 7],
        "the request again after 7 seconds"
    );
    assert_eq!(
        graph_targets(&f),
        [initial_target(), initial_target()],
        "the same request again"
    );
    assert_eq!(f.clock.waits(), [Duration::from_secs(7)]);
    assert_eq!(f.adapter.delta_link(&target()), Some(d1.as_str()));
}

#[test]
fn req_teams_06_backs_off_exponentially_when_retry_after_is_absent() {
    let mut f = fixture();
    let d1 = f.server.delta_url("d1");
    f.server.push_all([
        token("token-1", 3599),
        with_status(429, &[], ""),
        with_status(429, &[], ""),
        ok(delta_page(&d1, vec![])),
    ]);

    assert!(poll_changes(&mut f).is_empty());
    assert_eq!(graph_times(&f), [T0, T0 + 2, T0 + 6], "2 s, then 4 s");
    assert_eq!(
        graph_targets(&f),
        [initial_target(), initial_target(), initial_target()]
    );
    assert_eq!(
        f.clock.waits(),
        [Duration::from_secs(2), Duration::from_secs(4)]
    );
    assert_eq!(f.adapter.delta_link(&target()), Some(d1.as_str()));
}

#[test]
fn req_teams_06_retry_after_is_used_when_present_and_the_backoff_grows_only_when_absent() {
    let mut f = fixture();
    let d1 = f.server.delta_url("d1");
    f.server.push_all([
        token("token-1", 3599),
        with_status(429, &[("Retry-After", "3")], ""),
        with_status(429, &[], ""),
        with_status(429, &[("Retry-After", "later")], ""),
        ok(delta_page(&d1, vec![])),
    ]);

    assert!(poll_changes(&mut f).is_empty());
    // Retry-After 3 s; the second consecutive 429 without a usable header backs off 4 s; the
    // third one 8 s.
    assert_eq!(graph_times(&f), [T0, T0 + 3, T0 + 7, T0 + 15]);
    assert_eq!(
        f.clock.waits(),
        [
            Duration::from_secs(3),
            Duration::from_secs(4),
            Duration::from_secs(8)
        ]
    );
    assert_eq!(f.adapter.delta_link(&target()), Some(d1.as_str()));
}

#[test]
fn req_teams_06_gives_up_after_too_many_429_responses_without_a_panic() {
    let mut f = fixture();
    let retries = usize::try_from(MAX_THROTTLE_RETRIES).unwrap();
    let mut script = vec![token("token-1", 3599)];
    script.extend((0..=retries).map(|_| with_status(429, &[("Retry-After", "1")], "")));
    f.server.push_all(script);

    let error = poll_error(&mut f);
    assert!(matches!(&error, AdapterError::Throttled), "{error}");
    assert_eq!(
        error.to_string(),
        format!("Microsoft Graph kept answering 429 after {MAX_THROTTLE_RETRIES} retries")
    );
    // The request and its retries, and the wait after each 429 response, the last one included.
    assert_eq!(f.server.graph_requests().len(), retries + 1);
    assert_eq!(f.clock.waits(), vec![Duration::from_secs(1); retries + 1]);
    assert_eq!(f.clock.now(), T0 + u64::try_from(retries + 1).unwrap());
    assert_eq!(f.adapter.delta_link(&target()), None);

    // The next round goes on, with the token still kept.
    f.server
        .push_all([ok(delta_page(&f.server.delta_url("d1"), vec![]))]);
    assert!(poll_changes(&mut f).is_empty());
    assert_eq!(f.server.token_requests().len(), 1);
}

#[test]
fn req_teams_06_the_wait_of_the_last_429_with_retry_after_is_honored_before_any_next_request() {
    // The scenario of the review: five headerless 429s put the sixth request at T0 + 62; it is
    // answered 429 with `Retry-After: 120`. The round ends `Throttled`, but only at T0 + 182:
    // another target polled right after, and the next round of this target, are requested no
    // earlier than that.
    let mut f = fixture();
    let (d_other, d2) = (f.server.delta_url("o1"), f.server.delta_url("d2"));
    let mut script = vec![token("token-1", 3599)];
    script.extend((0..MAX_THROTTLE_RETRIES).map(|_| with_status(429, &[], "")));
    script.extend([
        with_status(429, &[("Retry-After", "120")], ""),
        ok(delta_page(&d_other, vec![])),
        ok(delta_page(&d2, vec![])),
    ]);
    f.server.push_all(script);

    let outcomes = f.adapter.poll(&[target(), other_target()]);
    assert!(
        matches!(&outcomes[0].result, Err(AdapterError::Throttled)),
        "{:?}",
        outcomes[0].result
    );
    assert!(
        matches!(&outcomes[1].result, Ok(changes) if changes.is_empty()),
        "{:?}",
        outcomes[1].result
    );
    assert_eq!(
        graph_times(&f),
        [T0, T0 + 2, T0 + 6, T0 + 14, T0 + 30, T0 + 62, T0 + 182],
        "the other target is requested once the Retry-After of the last 429 has elapsed"
    );
    assert_eq!(graph_targets(&f).last(), Some(&other_initial_target()));
    assert_eq!(
        f.clock.waits(),
        [
            Duration::from_secs(2),
            Duration::from_secs(4),
            Duration::from_secs(8),
            Duration::from_secs(16),
            Duration::from_secs(32),
            Duration::from_secs(120)
        ]
    );
    assert_eq!(f.adapter.delta_link(&target()), None);
    assert_eq!(
        f.adapter.delta_link(&other_target()),
        Some(d_other.as_str())
    );

    // The next round of the throttled target starts no earlier than T0 + 182.
    assert!(poll_changes(&mut f).is_empty());
    assert_eq!(graph_times(&f).last(), Some(&(T0 + 182)));
    assert_eq!(f.adapter.delta_link(&target()), Some(d2.as_str()));
}

#[test]
fn req_teams_06_the_wait_of_the_last_429_without_retry_after_is_honored_before_any_next_request() {
    // Without `Retry-After`, the backoff of the sixth 429 (64 s) is slept before the round ends.
    let mut f = fixture();
    let d_other = f.server.delta_url("o1");
    let mut script = vec![token("token-1", 3599)];
    script.extend((0..=MAX_THROTTLE_RETRIES).map(|_| with_status(429, &[], "")));
    script.push(ok(delta_page(&d_other, vec![])));
    f.server.push_all(script);

    let outcomes = f.adapter.poll(&[target(), other_target()]);
    assert!(
        matches!(&outcomes[0].result, Err(AdapterError::Throttled)),
        "{:?}",
        outcomes[0].result
    );
    assert!(outcomes[1].result.is_ok(), "{:?}", outcomes[1].result);
    assert_eq!(
        graph_times(&f),
        [T0, T0 + 2, T0 + 6, T0 + 14, T0 + 30, T0 + 62, T0 + 126],
        "the other target is requested once the backoff of the last 429 has elapsed"
    );
    assert_eq!(
        f.clock.waits(),
        [
            Duration::from_secs(2),
            Duration::from_secs(4),
            Duration::from_secs(8),
            Duration::from_secs(16),
            Duration::from_secs(32),
            Duration::from_secs(64)
        ]
    );
    assert_eq!(
        f.server.token_requests().len(),
        1,
        "the token is kept across the waits"
    );
}

// ---------------------------------------------------------------------------------------
// REQ-TEAMS-08: the delta query
// ---------------------------------------------------------------------------------------

#[test]
fn req_teams_08_first_round_follows_next_links_and_records_the_delta_link_without_a_change() {
    let mut f = fixture();
    let (n1, n2, d1) = (
        f.server.next_url("n1"),
        f.server.next_url("n2"),
        f.server.delta_url("d1"),
    );
    f.server.push_all([
        token("token-1", 3599),
        ok(next_page(
            &n1,
            vec![message("1", "Alice", "old one", false)],
        )),
        ok(next_page(
            &n2,
            vec![message("2", "Alice", "old two", false)],
        )),
        ok(delta_page(
            &d1,
            vec![message("3", "Alice", "old three", false)],
        )),
    ]);

    let changes = poll_changes(&mut f);
    assert!(
        changes.is_empty(),
        "the first round reports no change: {changes:?}"
    );
    assert_eq!(
        graph_targets(&f),
        [initial_target(), path_of(&n1), path_of(&n2)],
        "the initial delta request, then each @odata.nextLink as it was given"
    );
    assert_eq!(f.adapter.delta_link(&target()), Some(d1.as_str()));
    assert_eq!(f.clock.now(), T0, "a round waits nothing by itself");
}

#[test]
fn req_teams_08_next_round_reads_from_the_delta_link_and_reports_new_and_edited_messages() {
    let mut f = fixture();
    let (d1, d2) = (f.server.delta_url("d1"), f.server.delta_url("d2"));
    let web_url = "https://teams.microsoft.com/l/message/19%3Ax%40thread.tacv2%2F1697000000001?groupId=t&tenantId=t";
    f.server.push_all([
        token("token-1", 3599),
        ok(delta_page(&d1, vec![message("1697000000000", "Alice", "old", false)])),
        ok(delta_page(
            &d2,
            vec![
                // No sender, no text, a reply: the deep link with the reply.
                json!({
                    "id": "1697000000009",
                    "createdDateTime": "2026-01-01T00:00:00Z",
                    "lastModifiedDateTime": "2026-01-01T00:00:00Z",
                    "from": {},
                    "body": { "contentType": "html", "content": "<attachment id=\"1\"></attachment>" },
                    "replyToId": "1697000000000"
                }),
                // A new message with the `webUrl` of Microsoft Graph.
                json!({
                    "id": "1697000000001",
                    "createdDateTime": "2026-01-01T00:00:00Z",
                    "lastModifiedDateTime": "2026-01-01T00:00:00Z",
                    "from": { "user": { "displayName": "Alice" } },
                    "body": { "contentType": "html", "content": "<p>Deploy <b>done</b></p>" },
                    "webUrl": web_url
                }),
                // An edited message without `webUrl`: the deep link.
                message("1697000000002", "Bob", "<p>Rolling back</p>", true),
                // A deleted message is not a new or changed message.
                json!({ "id": "1697000000003", "@removed": { "reason": "deleted" } }),
            ],
        )),
    ]);

    // First round: the baseline, no change.
    assert!(poll_changes(&mut f).is_empty());
    // One interval later: the changes since the baseline.
    f.clock.advance(TEST_INTERVAL);
    let noticed_at = UtcTimestamp::from_unix_seconds(T0 + 60);
    let changes = poll_changes(&mut f);
    let summaries: Vec<&str> = changes
        .iter()
        .map(|change| change.summary.as_str())
        .collect();
    assert_eq!(
        summaries,
        [
            "new message from unknown sender: (no text)",
            "new message from Alice: Deploy done",
            "edited message from Bob: Rolling back",
        ]
    );
    assert_eq!(
        changes[0].link.as_deref(),
        Some(deep_link("1697000000009", Some("1697000000000")).as_str())
    );
    assert_eq!(changes[1].link.as_deref(), Some(web_url));
    assert_eq!(
        changes[2].link.as_deref(),
        Some(deep_link("1697000000002", None).as_str())
    );
    for change in &changes {
        assert_eq!(change.source, Source::MicrosoftTeams);
        assert_eq!(change.target, target());
        assert_eq!(change.noticed_at, noticed_at, "the time of the round");
    }
    assert_eq!(
        changes[1].notification().render(),
        format!(
            "### t3-signal: microsoft-teams change\n\
             - source: microsoft-teams\n\
             - target: {TEAM_ID}/{CHANNEL_ID}\n\
             - change: new message from Alice: Deploy done\n\
             - at: 2026-01-01T00:01:00Z\n\
             - link: {web_url}"
        )
    );

    assert_eq!(
        graph_targets(&f),
        [initial_target(), path_of(&d1)],
        "the round starts from the kept delta link"
    );
    assert_eq!(f.adapter.delta_link(&target()), Some(d2.as_str()));
    assert_eq!(f.server.token_requests().len(), 1);
}

#[test]
fn req_teams_08_410_gone_restarts_with_a_new_initial_delta_request() {
    let mut f = fixture();
    let (d1, d2, d3) = (
        f.server.delta_url("d1"),
        f.server.delta_url("d2"),
        f.server.delta_url("d3"),
    );
    let location = f.server.next_url("resync");
    f.server.push_all([
        token("token-1", 3599),
        ok(delta_page(
            &d1,
            vec![message("0", "Alice", "baseline", false)],
        )),
        with_status(
            410,
            &[
                ("Location", location.as_str()),
                ("Content-Type", "application/json"),
            ],
            r#"{"error":{"code":"resyncChangesApplyDeltas","message":"The sync state is lost"}}"#,
        ),
        ok(delta_page(
            &d2,
            vec![message(
                "1",
                "Alice",
                "a message of the new baseline",
                false,
            )],
        )),
        ok(delta_page(
            &d3,
            vec![message("2", "Alice", "after the restart", false)],
        )),
    ]);

    // First round: the baseline and its delta link.
    assert!(poll_changes(&mut f).is_empty());
    assert_eq!(f.adapter.delta_link(&target()), Some(d1.as_str()));

    // Second round: the delta link is answered 410 Gone; the adapter restarts with the initial
    // delta request, which is a new first synchronization: no change, a new delta link.
    assert!(poll_changes(&mut f).is_empty());
    assert_eq!(
        graph_targets(&f),
        [initial_target(), path_of(&d1), initial_target()],
        "the delta link, 410 Gone, then the initial delta request again"
    );
    assert_eq!(f.adapter.delta_link(&target()), Some(d2.as_str()));

    // Third round: from the new delta link.
    let changes = poll_changes(&mut f);
    let summaries: Vec<&str> = changes
        .iter()
        .map(|change| change.summary.as_str())
        .collect();
    assert_eq!(summaries, ["new message from Alice: after the restart"]);
    assert_eq!(
        graph_targets(&f)[3],
        path_of(&d2),
        "from the new delta link"
    );
    assert_eq!(f.adapter.delta_link(&target()), Some(d3.as_str()));
    assert!(f.clock.waits().is_empty(), "a 410 is not waited for");
}

#[test]
fn req_teams_08_messages_read_before_a_410_gone_are_kept_and_the_restart_reports_none() {
    let mut f = fixture();
    let (n1, d1, d2) = (
        f.server.next_url("n1"),
        f.server.delta_url("d1"),
        f.server.delta_url("d2"),
    );
    f.server.push_all([
        token("token-1", 3599),
        ok(delta_page(
            &d1,
            vec![message("0", "Alice", "baseline", false)],
        )),
        ok(next_page(
            &n1,
            vec![message("1", "Alice", "read before the restart", false)],
        )),
        with_status(410, &[], ""),
        ok(delta_page(
            &d2,
            vec![message(
                "2",
                "Alice",
                "a message of the new baseline",
                false,
            )],
        )),
    ]);

    assert!(poll_changes(&mut f).is_empty());
    let changes = poll_changes(&mut f);
    let summaries: Vec<&str> = changes
        .iter()
        .map(|change| change.summary.as_str())
        .collect();
    assert_eq!(
        summaries,
        ["new message from Alice: read before the restart"]
    );
    assert_eq!(
        graph_targets(&f),
        [
            initial_target(),
            path_of(&d1),
            path_of(&n1),
            initial_target()
        ]
    );
    assert_eq!(f.adapter.delta_link(&target()), Some(d2.as_str()));
}

#[test]
fn req_teams_08_failed_restart_reports_changes_once_alongside_the_error() {
    let mut f = fixture();
    let d1 = f.server.delta_url("d1");
    let next = f.server.next_url("next");
    let recovered = f.server.delta_url("recovered");
    let first = message("1", "Alice", "first", false);
    f.server.push_all([
        token("token", 3599),
        ok(delta_page(&d1, vec![])),
        ok(next_page(
            &next,
            vec![first.clone(), message("2", "Bob", "second", true)],
        )),
        with_status(410, &[], ""),
        with_status(503, &[], "unavailable"),
        ok(delta_page(&f.server.delta_url("other"), vec![])),
        ok(delta_page(
            &recovered,
            vec![first, message("3", "Bob", "baseline", false)],
        )),
        ok(delta_page(
            &f.server.delta_url("end"),
            vec![message("4", "Alice", "later", false)],
        )),
    ]);

    assert!(poll_changes(&mut f).is_empty());
    f.clock.advance(TEST_INTERVAL);
    let outcomes = f.adapter.poll(&[target(), other_target()]);
    assert!(matches!(
        outcomes[0].result,
        Err(AdapterError::Status { status: 503, .. })
    ));
    assert!(outcomes[1].result.is_ok());
    assert_eq!(f.adapter.delta_link(&target()), None);
    let changes = &outcomes[0].changes_before_failed_restart;
    assert_eq!(changes.len(), 2);
    for (change, id, summary) in [
        (&changes[0], "1", "new message from Alice: first"),
        (&changes[1], "2", "edited message from Bob: second"),
    ] {
        assert_eq!(change.target, target());
        assert_eq!(change.summary, summary);
        assert_eq!(change.link, Some(deep_link(id, None)));
        assert_eq!(change.noticed_at, UtcTimestamp::from_unix_seconds(T0 + 60));
    }

    f.clock.advance(TEST_INTERVAL);
    assert!(poll_changes(&mut f).is_empty());
    let later = poll_changes(&mut f);
    assert_eq!(later.len(), 1);
    assert_eq!(later[0].summary, "new message from Alice: later");
    assert_eq!(
        graph_targets(&f),
        [
            initial_target(),
            path_of(&d1),
            path_of(&next),
            initial_target(),
            other_initial_target(),
            initial_target(),
            path_of(&recovered),
        ]
    );
}

#[test]
fn req_teams_08_410_gone_of_the_restarting_request_is_an_error_and_the_next_round_starts_over() {
    let mut f = fixture();
    let (d1, d2) = (f.server.delta_url("d1"), f.server.delta_url("d2"));
    f.server.push_all([
        token("token-1", 3599),
        ok(delta_page(&d1, vec![])),
        with_status(410, &[], ""),
        with_status(410, &[], ""),
        ok(delta_page(
            &d2,
            vec![message("1", "Alice", "baseline", false)],
        )),
    ]);

    assert!(poll_changes(&mut f).is_empty());
    assert_eq!(f.adapter.delta_link(&target()), Some(d1.as_str()));
    let error = poll_error(&mut f);
    assert!(matches!(&error, AdapterError::GoneAfterRestart), "{error}");
    assert_eq!(
        graph_targets(&f),
        [initial_target(), path_of(&d1), initial_target()]
    );
    assert_eq!(f.adapter.delta_link(&target()), None, "nothing is kept");

    // The next round is a new first synchronization from the initial delta request.
    assert!(poll_changes(&mut f).is_empty());
    assert_eq!(graph_targets(&f)[3], initial_target());
    assert_eq!(f.adapter.delta_link(&target()), Some(d2.as_str()));
}

#[test]
fn req_teams_08_a_link_to_another_host_is_never_requested_with_the_token_nor_kept() {
    let mut f = fixture();
    let (d1, d2) = (f.server.delta_url("d1"), f.server.delta_url("d2"));
    let elsewhere = "https://elsewhere.example/teams/t/channels/c/messages/delta";
    let other_scheme = format!(
        "https://{}",
        f.server.base_url.trim_start_matches("http://")
    );
    f.server.push_all([
        token("token-1", 3599),
        ok(delta_page(&d1, vec![])),
        // A next link to another host, with a message on the page.
        ok(next_page(
            &format!("{elsewhere}?$skiptoken=n1"),
            vec![message("1", "Alice", "read before the link", false)],
        )),
        // A next link to the same host under another scheme.
        ok(next_page(&other_scheme, vec![])),
        // A delta link to another host.
        ok(delta_page(&format!("{elsewhere}?$deltatoken=d2"), vec![])),
        ok(delta_page(
            &d2,
            vec![message("2", "Alice", "after the bad links", false)],
        )),
    ]);

    assert!(poll_changes(&mut f).is_empty());
    let expected: [String; 3] = [
        format!("{elsewhere}?$skiptoken=n1"),
        other_scheme.clone(),
        format!("{elsewhere}?$deltatoken=d2"),
    ];
    for (round, link) in expected.iter().enumerate() {
        let error = poll_error(&mut f);
        assert!(
            matches!(&error, AdapterError::ForeignLink(url) if url == link),
            "round {}: {error}",
            round
        );
        assert_eq!(
            error.to_string(),
            format!("the link {link:?} is not on the configured Microsoft Graph")
        );
        assert!(!error.to_string().contains('\n'));
        assert_eq!(
            f.adapter.delta_link(&target()),
            Some(d1.as_str()),
            "round {round}"
        );
        // Nothing was requested beyond the kept delta link: the token went to no other host.
        assert_eq!(f.server.requests().len(), 2 + round + 1, "round {round}");
        assert_eq!(
            graph_targets(&f).last(),
            Some(&path_of(&d1)),
            "round {round}"
        );
    }
    // A failed round reports nothing and keeps d1, so Microsoft Graph would answer the next
    // round from d1 with the same changes again; here the page scripted for d1 carries one.
    let changes = poll_changes(&mut f);
    let summaries: Vec<&str> = changes
        .iter()
        .map(|change| change.summary.as_str())
        .collect();
    assert_eq!(summaries, ["new message from Alice: after the bad links"]);
    assert_eq!(f.adapter.delta_link(&target()), Some(d2.as_str()));
}

#[test]
fn req_teams_08_a_malformed_link_is_refused_and_the_next_round_uses_the_kept_link() {
    // The scenario of the review: a same-origin delta link with a literal space and a newline.
    // It used to be kept, and every later round then failed before reaching the server.
    let mut f = fixture();
    let (d1, d2) = (f.server.delta_url("d1"), f.server.delta_url("d2"));
    let malformed = format!("{}/teams/invalid path\n", f.server.base_url);
    f.server.push_all([
        token("token-1", 3599),
        ok(delta_page(&d1, vec![])),
        // Round 2: the malformed link as a delta link.
        ok(delta_page(
            &malformed,
            vec![message("1", "Alice", "not reported", false)],
        )),
        // Round 3: the malformed link as a next link.
        ok(next_page(
            &malformed,
            vec![message("2", "Alice", "not reported", false)],
        )),
        // Round 4: a good page from the kept link.
        ok(delta_page(
            &d2,
            vec![message("3", "Alice", "after the bad links", false)],
        )),
    ]);

    assert!(poll_changes(&mut f).is_empty());
    for round in 2..=3 {
        let error = poll_error(&mut f);
        assert!(
            matches!(&error, AdapterError::MalformedLink(url) if url.as_str() == malformed),
            "round {round}: {error}"
        );
        assert_eq!(
            error.to_string(),
            format!(
                "the link {:?} is not a URI the HTTP client can request",
                malformed
            )
        );
        assert!(!error.to_string().contains('\n'), "round {round}");
        assert_eq!(
            f.adapter.delta_link(&target()),
            Some(d1.as_str()),
            "round {round}: the good link is kept"
        );
        // Every request went to the kept good link; the malformed one reached no server.
        assert_eq!(f.server.requests().len(), 1 + round, "round {round}");
        assert!(
            graph_targets(&f)[1..].iter().all(|t| *t == path_of(&d1)),
            "round {round}: {:?}",
            graph_targets(&f)
        );
    }
    let changes = poll_changes(&mut f);
    let summaries: Vec<&str> = changes
        .iter()
        .map(|change| change.summary.as_str())
        .collect();
    assert_eq!(summaries, ["new message from Alice: after the bad links"]);
    assert_eq!(f.adapter.delta_link(&target()), Some(d2.as_str()));
}

// ---------------------------------------------------------------------------------------
// Explicit Error Handling: an unexpected response is a value, and the adapter goes on
// ---------------------------------------------------------------------------------------

#[test]
fn an_unparsable_or_unexpected_page_is_an_error_value_and_the_kept_delta_link_stays() {
    let mut f = fixture();
    let (d1, d2) = (f.server.delta_url("d1"), f.server.delta_url("d2"));
    f.server.push_all([
        token("token-1", 3599),
        ok(delta_page(&d1, vec![])),
        ok("not json"),
        ok(r#"{"value":[1],"@odata.deltaLink":"https://example.com/d"}"#),
        ok(r#"{"value":[]}"#),
        ok(r#"{"value":[],"@odata.nextLink":"https://example.com/n","@odata.deltaLink":"https://example.com/d"}"#),
        ok(r#"{"value":[],"@odata.deltaLink":""}"#),
        ok(delta_page(&d2, vec![message("1", "Alice", "after the failures", false)])),
    ]);

    assert!(poll_changes(&mut f).is_empty());
    let expected: [fn(&AdapterError) -> bool; 5] = [
        |e| matches!(e, AdapterError::Page(DeltaError::Json(_))),
        |e| matches!(e, AdapterError::Page(DeltaError::Json(_))),
        |e| matches!(e, AdapterError::Page(DeltaError::NoLink)),
        |e| matches!(e, AdapterError::Page(DeltaError::BothLinks)),
        |e| matches!(e, AdapterError::Page(DeltaError::EmptyLink)),
    ];
    for (round, expected) in expected.iter().enumerate() {
        let error = poll_error(&mut f);
        assert!(expected(&error), "round {}: {error}", round + 2);
        assert!(
            error
                .to_string()
                .starts_with("unexpected response of Microsoft Graph: "),
            "round {round}"
        );
        assert!(!error.to_string().contains('\n'), "round {round}");
        assert_eq!(
            f.adapter.delta_link(&target()),
            Some(d1.as_str()),
            "round {round}"
        );
    }
    // A good page after the failures lets the round complete from the kept delta link.
    assert_eq!(poll_changes(&mut f).len(), 1);
    assert_eq!(f.adapter.delta_link(&target()), Some(d2.as_str()));
    // Every round after the first one started from the kept delta link.
    let d1_path = path_of(&d1);
    let targets = graph_targets(&f);
    assert_eq!(targets.len(), 1 + expected.len() + 1);
    assert!(targets[1..].iter().all(|t| *t == d1_path), "{targets:?}");
}

#[test]
fn a_graph_error_status_is_an_error_value_with_a_one_line_body() {
    let mut f = fixture();
    let d1 = f.server.delta_url("d1");
    let body = "{\n  \"error\": \"Forbidden\"\n}";
    f.server.push_all([
        token("token-1", 3599),
        ok(delta_page(&d1, vec![])),
        with_status(403, &[("Content-Type", "application/json")], body),
        with_status(503, &[], ""),
        with_status(302, &[("Location", "https://elsewhere.example/")], ""),
        ok(delta_page(&f.server.delta_url("d2"), vec![])),
    ]);

    assert!(poll_changes(&mut f).is_empty());
    let error = poll_error(&mut f);
    assert!(
        matches!(&error, AdapterError::Status { status: 403, body } if body == "{\n  \"error\": \"Forbidden\"\n}"),
        "{error}"
    );
    assert_eq!(
        error.to_string(),
        "Microsoft Graph answered 403: { \"error\": \"Forbidden\" }"
    );
    let error = poll_error(&mut f);
    assert!(matches!(&error, AdapterError::Status { status: 503, body } if body.is_empty()));
    assert_eq!(error.to_string(), "Microsoft Graph answered 503");
    // A redirect is not followed: the status is the adapter's answer.
    let error = poll_error(&mut f);
    assert!(
        matches!(&error, AdapterError::Status { status: 302, .. }),
        "{error}"
    );
    assert_eq!(f.adapter.delta_link(&target()), Some(d1.as_str()));
    assert!(poll_changes(&mut f).is_empty());
    assert_eq!(
        f.server.requests().len(),
        6,
        "no request to the redirect target"
    );
}

#[test]
fn a_request_that_does_not_complete_is_an_error_value_and_the_next_round_goes_on() {
    let mut f = fixture();
    let (d1, d2) = (f.server.delta_url("d1"), f.server.delta_url("d2"));
    f.server.push_all([
        drop_connection(),
        token("token-2", 3599),
        ok(delta_page(&d1, vec![])),
        drop_connection(),
        ok(delta_page(
            &d2,
            vec![message("1", "Alice", "after the failure", false)],
        )),
    ]);

    // The token request that does not complete is a failure of the round; no token is kept.
    let error = poll_error(&mut f);
    assert!(matches!(&error, AdapterError::Transport(_)), "{error}");
    assert!(
        error
            .to_string()
            .starts_with("the request did not complete: ")
    );
    assert!(f.server.graph_requests().is_empty());

    assert!(poll_changes(&mut f).is_empty());
    // A page request that does not complete fails the round; the delta link stays.
    let error = poll_error(&mut f);
    assert!(matches!(&error, AdapterError::Transport(_)), "{error}");
    assert_eq!(f.adapter.delta_link(&target()), Some(d1.as_str()));
    assert_eq!(poll_changes(&mut f).len(), 1);
    assert_eq!(f.adapter.delta_link(&target()), Some(d2.as_str()));
    assert_eq!(
        f.server.token_requests().len(),
        2,
        "the kept token is reused"
    );
}

#[test]
fn a_round_that_reads_more_pages_than_the_bound_is_an_error_value() {
    let bound = 3;
    let mut f = fixture_configured(|config| config.max_pages_per_round = bound);
    let (n1, d1) = (f.server.next_url("n1"), f.server.delta_url("d1"));
    // Every page says the next page is `n1`: the links do not advance.
    f.server.push_all([
        token("token-1", 3599),
        ok(next_page(
            &n1,
            vec![message("1", "Alice", "first page", false)],
        )),
        ok(next_page(&n1, vec![])),
        ok(next_page(&n1, vec![])),
        ok(delta_page(&d1, vec![message("2", "Alice", "after", false)])),
    ]);

    let error = poll_error(&mut f);
    assert!(
        matches!(&error, AdapterError::TooManyPages { max_pages } if *max_pages == bound),
        "{error}"
    );
    assert_eq!(
        error.to_string(),
        format!("the round read {bound} pages without reaching @odata.deltaLink")
    );
    // The initial request, then the two following pages, both to `n1`.
    assert_eq!(
        graph_targets(&f),
        [initial_target(), path_of(&n1), path_of(&n1)]
    );
    assert_eq!(f.adapter.delta_link(&target()), None, "nothing is kept");

    // The next round starts again from the initial delta request and goes on.
    assert!(poll_changes(&mut f).is_empty());
    assert_eq!(graph_targets(&f)[3], initial_target());
    assert_eq!(f.adapter.delta_link(&target()), Some(d1.as_str()));
}

#[test]
fn a_401_drops_the_kept_token_so_the_next_round_obtains_a_new_one() {
    let mut f = fixture();
    let (d1, d2) = (f.server.delta_url("d1"), f.server.delta_url("d2"));
    f.server.push_all([
        token("token-1", 3599),
        ok(delta_page(&d1, vec![])),
        with_status(401, &[], ""),
        token("token-2", 3599),
        ok(delta_page(
            &d2,
            vec![message("1", "Alice", "after the new token", false)],
        )),
    ]);
    assert!(poll_changes(&mut f).is_empty());
    let error = poll_error(&mut f);
    assert!(
        matches!(&error, AdapterError::Status { status: 401, .. }),
        "{error}"
    );
    // The token was still valid for the clock; the 401 alone made the adapter replace it.
    assert_eq!(f.clock.now(), T0);
    assert_eq!(poll_changes(&mut f).len(), 1);
    assert_eq!(f.server.token_requests().len(), 2);
    assert_eq!(
        graph_authorizations(&f),
        [
            Some("Bearer token-1".to_string()),
            Some("Bearer token-1".to_string()),
            Some("Bearer token-2".to_string())
        ]
    );
}

// ---------------------------------------------------------------------------------------
// The target form, the interval, the configuration
// ---------------------------------------------------------------------------------------

#[test]
fn req_teams_08_a_malformed_target_does_not_stop_the_other_targets() {
    let mut f = fixture();
    let d1 = f.server.delta_url("d1");
    f.server
        .push_all([token("token-1", 3599), ok(delta_page(&d1, vec![]))]);
    let no_separator = Target::new(Source::MicrosoftTeams, "no-slash").unwrap();
    let spaced = Target::new(Source::MicrosoftTeams, "team/channel name").unwrap();

    let outcomes = f
        .adapter
        .poll(&[no_separator.clone(), target(), spaced.clone()]);
    assert_eq!(outcomes.len(), 3);
    assert_eq!(outcomes[0].target, no_separator);
    let error = outcomes[0].result.as_ref().unwrap_err();
    assert!(
        matches!(error, AdapterError::Target(MalformedTarget::NoSeparator)),
        "{error}"
    );
    assert_eq!(
        error.to_string(),
        "the target is not <team-id>/<channel-id>: no \"/\" separates the team id from the channel id"
    );
    assert!(matches!(&outcomes[1].result, Ok(changes) if changes.is_empty()));
    assert!(
        matches!(
            outcomes[2].result.as_ref().unwrap_err(),
            AdapterError::Target(MalformedTarget::InvalidCharacter {
                part: Part::ChannelId,
                character: ' '
            })
        ),
        "{:?}",
        outcomes[2].result
    );
    // Only the well-formed target got a request to Microsoft Graph.
    assert_eq!(f.server.graph_requests().len(), 1);
    assert_eq!(f.adapter.delta_link(&target()), Some(d1.as_str()));
    assert_eq!(f.adapter.delta_link(&no_separator), None);
    assert_eq!(f.adapter.delta_link(&spaced), None);
}

#[test]
fn polling_waits_the_stated_interval_between_rounds() {
    let mut f = fixture();
    let (d1, d2) = (f.server.delta_url("d1"), f.server.delta_url("d2"));
    f.server.push_all([
        token("token-1", 3599),
        ok(delta_page(&d1, vec![])),
        ok(delta_page(
            &d2,
            vec![message("1", "Alice", "second round", false)],
        )),
    ]);
    assert_eq!(f.adapter.config().poll_interval, TEST_INTERVAL);

    let rounds = Cell::new(0);
    let mut summaries = Vec::new();
    f.adapter.run(
        &[target()],
        &mut |outcomes| {
            rounds.set(rounds.get() + 1);
            if let Ok(round) = &outcomes[0].result {
                summaries.extend(round.iter().map(|change| change.summary.clone()));
            }
        },
        &mut || rounds.get() == 2,
    );

    assert_eq!(rounds.get(), 2);
    assert_eq!(
        f.clock.waits(),
        [TEST_INTERVAL],
        "one interval between the two rounds"
    );
    assert_eq!(graph_times(&f), [T0, T0 + 60]);
    assert_eq!(summaries, ["new message from Alice: second round"]);
    assert_eq!(
        f.server.token_requests().len(),
        1,
        "the token outlives the interval"
    );
}

#[test]
fn configuration_is_read_from_the_environment_and_refuses_missing_or_empty_values() {
    let config = Config::new("tenant", "client", "secret");
    assert_eq!(config.graph_base_url, "https://graph.microsoft.com/v1.0");
    assert_eq!(config.graph_scope, "https://graph.microsoft.com/.default");
    assert_eq!(config.login_base_url, "https://login.microsoftonline.com");
    assert_eq!(config.teams_base_url, "https://teams.microsoft.com");
    assert_eq!(config.poll_interval, Duration::from_secs(86_400));
    assert_eq!(DEFAULT_POLL_INTERVAL, Duration::from_secs(24 * 60 * 60));
    assert_eq!(config.request_timeout, Duration::from_secs(30));
    assert_eq!(config.max_pages_per_round, MAX_PAGES_PER_ROUND);
    assert_eq!(
        config.token_url(),
        "https://login.microsoftonline.com/tenant/oauth2/v2.0/token"
    );

    let read = Config::from_lookup(|name| match name {
        "T3_SIGNAL_TEAMS_TENANT_ID" => Some("tenant".to_string()),
        "T3_SIGNAL_TEAMS_CLIENT_ID" => Some("client".to_string()),
        "T3_SIGNAL_TEAMS_CLIENT_SECRET" => Some("secret".to_string()),
        _ => None,
    })
    .unwrap();
    assert_eq!(read, config);

    let missing = Config::from_lookup(|_| None).unwrap_err();
    assert_eq!(missing, ConfigError::Missing("T3_SIGNAL_TEAMS_TENANT_ID"));
    assert_eq!(
        missing.to_string(),
        "the environment variable T3_SIGNAL_TEAMS_TENANT_ID is not set"
    );
    let empty = Config::from_lookup(|name| {
        Some(if name == "T3_SIGNAL_TEAMS_CLIENT_ID" {
            String::new()
        } else {
            "x".to_string()
        })
    })
    .unwrap_err();
    assert_eq!(empty, ConfigError::Empty("T3_SIGNAL_TEAMS_CLIENT_ID"));

    let mut trailing = Config::new("tenant", "client", "secret");
    trailing.login_base_url = "https://login.example.com/".to_string();
    assert_eq!(
        trailing.token_url(),
        "https://login.example.com/tenant/oauth2/v2.0/token"
    );
}

#[test]
fn adapter_debug_shows_the_state_and_not_the_token_or_the_secret() {
    let mut f = fixture();
    let d1 = f.server.delta_url("d1");
    f.server.push_all([
        token("secret-token-value", 3599),
        ok(delta_page(&d1, vec![])),
    ]);
    assert!(poll_changes(&mut f).is_empty());
    let debug = format!("{:?}", f.adapter);
    let mut expected = String::new();
    let _ = write!(
        expected,
        "Adapter {{ config: Config {{ tenant_id: \"{TENANT_ID}\""
    );
    assert!(debug.starts_with(&expected), "{debug}");
    assert!(debug.contains("client_secret: \"Some(_)\""), "{debug}");
    assert!(debug.contains("token_kept: true"), "{debug}");
    assert!(debug.contains(&path_of(&d1)), "{debug}");
    assert!(!debug.contains("secret-token-value"), "{debug}");
    assert!(!debug.contains(common::CLIENT_SECRET), "{debug}");
}
