//! Integration tests of the T3 Code I/O adapter against a fake MCP server on a local port.
//!
//! Covers `REQ-T3-01`–`REQ-T3-06`, the retry and failure-line behavior of `REQ-WATCH-05`
//! under paused time, thread identity checks, retry eligibility revalidation, bounded incremental
//! response and SSE streaming, untrusted/malformed MCP server responses, and reflected bearer
//! token redaction.

mod fake_mcp;

use std::time::{Duration, Instant as WallInstant};

use fake_mcp::{FakeMcpServer, FakeThread, InitializedBehavior, SendBehavior};
use t3_signal_core::{
    Change, Delivery, MAX_MESSAGE_LEN, RETRY_COUNT, Source, SourceState, Subscription,
    Subscriptions, Target, ThreadId, UtcTimestamp, decide, retry_waits,
};
use t3_signal_t3code::{
    InteractionMode, RuntimeMode, T3CodeAdapter, T3CodeConfig, T3CodeError, ThreadModes,
};

const TEST_TOKEN: &str = "test-bearer-token-do-not-leak";
const NOTICED_AT: u64 = 1_767_225_600; // 2026-01-01T00:00:00Z

fn make_delivery(source: Source, target_str: &str, thread_str: &str) -> (Subscriptions, Delivery) {
    let target = Target::new(source, target_str).unwrap();
    let thread = ThreadId::new(thread_str).unwrap();
    let subscriptions: Subscriptions = [Subscription {
        source,
        target: target.clone(),
        thread,
    }]
    .into_iter()
    .collect();
    let change = Change {
        source,
        target,
        summary: "pull request #7 opened".to_string(),
        link: Some("https://example.com/owner/repo/pull/7".to_string()),
        noticed_at: UtcTimestamp::from_unix_seconds(NOTICED_AT),
    };
    let deliveries = decide(&subscriptions, &SourceState::Changed(change));
    assert_eq!(deliveries.len(), 1);
    (subscriptions, deliveries.into_iter().next().unwrap())
}

fn adapter_for(server: &FakeMcpServer, daemon_modes: Option<ThreadModes>) -> T3CodeAdapter {
    let mut cfg = T3CodeConfig::new(&server.url(), TEST_TOKEN)
        .unwrap()
        .with_initial_retry_wait(Duration::from_secs(1))
        .with_request_timeout(None);
    if let Some(modes) = daemon_modes {
        cfg = cfg.with_daemon_modes(modes);
    }
    T3CodeAdapter::new(cfg).unwrap()
}

#[tokio::test]
async fn req_t3_01_thread_is_addressed_by_thread_id() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "thread-alpha-42",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "thread-alpha-42");

    let mut stderr = Vec::new();
    let receipt = adapter.deliver(&delivery, &mut stderr).await.unwrap();

    assert_eq!(receipt.requested_thread.as_str(), "thread-alpha-42");
    assert_eq!(receipt.delivered_thread.as_str(), "thread-alpha-42");
    assert!(stderr.is_empty());

    let sends = server.send_calls();
    assert_eq!(sends.len(), 1);
    let args = sends[0].tool_arguments.as_ref().unwrap();
    assert_eq!(args["threadId"], "thread-alpha-42");
    assert_eq!(
        sends[0].authorization.as_deref(),
        Some("Bearer test-bearer-token-do-not-leak")
    );
    assert!(sends[0].session_id.is_some());
}

#[tokio::test]
async fn req_t3_02_notification_is_one_t3_thread_send_with_fixed_format_message() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T1",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );

    for (idx, source) in Source::ALL.into_iter().enumerate() {
        let (_subs, delivery) = make_delivery(source, "owner/repo", "T1");
        let mut stderr = Vec::new();
        adapter.deliver(&delivery, &mut stderr).await.unwrap();
        assert!(stderr.is_empty(), "source {source}");

        let sends = server.send_calls();
        assert_eq!(
            sends.len(),
            idx + 1,
            "exactly one t3_thread_send per delivery"
        );
        let args = sends[idx].tool_arguments.as_ref().unwrap();
        assert_eq!(args["threadId"], "T1");
        assert_eq!(args["mode"], "auto");
        assert_eq!(
            args["message"],
            format!(
                "### t3-signal: {source} change\n\
                 - source: {source}\n\
                 - target: owner/repo\n\
                 - change: pull request #7 opened\n\
                 - at: 2026-01-01T00:00:00Z\n\
                 - link: https://example.com/owner/repo/pull/7"
            )
        );
    }
}

#[tokio::test(start_paused = true)]
async fn req_t3_03_every_post_goes_through_t3_code_mcp_server() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T1",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    // First send expires the session; the scheduled retry re-initializes and receives an SSE reply.
    server.push_send_behaviors([SendBehavior::ExpireSessionOnce, SendBehavior::AcceptSse]);

    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T1");
    let mut stderr = Vec::new();
    let receipt = adapter.deliver(&delivery, &mut stderr).await.unwrap();
    assert_eq!(receipt.ack.delivery, "queued");
    assert!(stderr.is_empty());

    let sends = server.send_calls();
    assert_eq!(sends.len(), 2);
    assert_eq!(
        sends[1].received_at.duration_since(sends[0].received_at),
        Duration::from_secs(1),
        "session expiry retry must be scheduled through the delivery backoff loop"
    );
    assert_eq!(
        sends[0].tool_arguments.as_ref().unwrap()["clientRequestId"],
        sends[1].tool_arguments.as_ref().unwrap()["clientRequestId"]
    );

    let requests = server.recorded_requests();
    assert!(
        requests
            .iter()
            .all(|r| r.method == "POST" && r.path == "/mcp")
    );
    let methods: Vec<&str> = requests
        .iter()
        .filter_map(|r| r.rpc_method.as_deref())
        .collect();
    assert_eq!(
        methods,
        [
            "initialize",
            "notifications/initialized",
            "tools/call", // t3_thread_read (attempt 0)
            "tools/call", // t3_thread_send -> 404 expired session (attempt 0)
            "initialize", // re-init on scheduled retry (attempt 1)
            "notifications/initialized",
            "tools/call", // t3_thread_read (attempt 1 revalidation)
            "tools/call", // t3_thread_send -> SSE accept (attempt 1)
        ]
    );

    // An unauthorized token is rejected by the MCP server with a named HttpStatus error.
    let bad_cfg = T3CodeConfig::new(&server.url(), "wrong-token")
        .unwrap()
        .with_daemon_modes(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        ))
        .with_initial_retry_wait(Duration::from_millis(1))
        .with_request_timeout(None);
    let bad_adapter = T3CodeAdapter::new(bad_cfg).unwrap();
    let mut bad_stderr = Vec::new();
    let err = bad_adapter
        .deliver(&delivery, &mut bad_stderr)
        .await
        .unwrap_err();
    assert!(matches!(err, T3CodeError::HttpStatus { status: 401, .. }));
}

#[tokio::test(start_paused = true)]
async fn req_t3_04_retried_t3_thread_send_carries_same_client_request_id() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T1",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.push_send_behaviors([
        SendBehavior::ToolError {
            code: Some("transient".to_string()),
            message: "busy".to_string(),
        },
        SendBehavior::HttpError {
            status: 503,
            body: "temporarily unavailable".to_string(),
        },
        SendBehavior::AcceptJson,
    ]);

    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs, delivery) = make_delivery(Source::AwsSns, "arn:aws:sns:us-east-1:1:topic", "T1");

    let mut stderr = Vec::new();
    let receipt = adapter.deliver(&delivery, &mut stderr).await.unwrap();
    assert!(stderr.is_empty());

    let sends = server.send_calls();
    assert_eq!(
        sends.len(),
        3,
        "1 initial call + 2 retries before acceptance"
    );
    let ids: Vec<&str> = sends
        .iter()
        .map(|s| {
            s.tool_arguments.as_ref().unwrap()["clientRequestId"]
                .as_str()
                .unwrap()
        })
        .collect();
    assert!(!ids[0].is_empty());
    assert_eq!(ids[0], ids[1]);
    assert_eq!(ids[1], ids[2]);
    assert_eq!(ids[0], receipt.client_request_id);

    // Measured waits under paused time: 1s then 2s.
    let wait_1 = sends[1].received_at.duration_since(sends[0].received_at);
    let wait_2 = sends[2].received_at.duration_since(sends[1].received_at);
    assert_eq!(wait_1, Duration::from_secs(1));
    assert_eq!(wait_2, Duration::from_secs(2));

    // A second delivery uses a distinct clientRequestId.
    let receipt2 = adapter.deliver(&delivery, &mut stderr).await.unwrap();
    assert_ne!(receipt.client_request_id, receipt2.client_request_id);
}

#[tokio::test]
async fn req_t3_05_thread_outside_daemon_modes_is_not_messaged() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    // Discover daemon modes via orchestrator_capabilities: (auto, default).
    server.set_caller_modes(RuntimeMode::Auto, InteractionMode::Default);
    server.add_thread(FakeThread::writable(
        "T-full",
        RuntimeMode::FullAccess,
        InteractionMode::Default,
    ));

    let adapter = adapter_for(&server, None);
    let (subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-full");
    let before = subs.clone();

    let mut stderr = Vec::new();
    let err = adapter.deliver(&delivery, &mut stderr).await.unwrap_err();
    assert!(matches!(err, T3CodeError::ModesExceedDaemon { .. }));
    assert_eq!(
        server.send_calls().len(),
        0,
        "must never call t3_thread_send"
    );
    assert_eq!(
        String::from_utf8(stderr).unwrap(),
        format!("{}\n", delivery.failure().line())
    );
    assert_eq!(subs, before);

    // Also verify interactionMode ceiling (daemon=plan, thread=default).
    server.add_thread(FakeThread::writable(
        "T-default-interaction",
        RuntimeMode::ApprovalRequired,
        InteractionMode::Default,
    ));
    let plan_adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::FullAccess,
            InteractionMode::Plan,
        )),
    );
    let (_subs2, delivery2) = make_delivery(Source::Github, "owner/repo", "T-default-interaction");
    let mut stderr2 = Vec::new();
    let err2 = plan_adapter
        .deliver(&delivery2, &mut stderr2)
        .await
        .unwrap_err();
    assert!(matches!(err2, T3CodeError::ModesExceedDaemon { .. }));
    assert_eq!(server.send_calls().len(), 0);
    assert_eq!(
        String::from_utf8(stderr2).unwrap(),
        format!("{}\n", delivery2.failure().line())
    );
}

#[tokio::test]
async fn req_t3_05_read_only_thread_is_messaged_through_parent() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T-root",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.add_thread(FakeThread::read_only(
        "T-sub-1",
        RuntimeMode::Auto,
        InteractionMode::Default,
        Some("T-root"),
    ));
    server.add_thread(FakeThread::read_only(
        "T-sub-2",
        RuntimeMode::Auto,
        InteractionMode::Default,
        Some("T-sub-1"),
    ));
    server.add_thread(FakeThread::read_only(
        "T-orphan",
        RuntimeMode::Auto,
        InteractionMode::Default,
        None,
    ));
    server.add_thread(FakeThread::read_only(
        "T-cycle-a",
        RuntimeMode::Auto,
        InteractionMode::Default,
        Some("T-cycle-b"),
    ));
    server.add_thread(FakeThread::read_only(
        "T-cycle-b",
        RuntimeMode::Auto,
        InteractionMode::Default,
        Some("T-cycle-a"),
    ));
    server.add_thread(FakeThread::writable(
        "T-parent-full",
        RuntimeMode::FullAccess,
        InteractionMode::Default,
    ));
    server.add_thread(FakeThread::read_only(
        "T-child-of-full",
        RuntimeMode::Auto,
        InteractionMode::Default,
        Some("T-parent-full"),
    ));

    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );

    // Direct readOnly child routes to its parent.
    let (_subs, d1) = make_delivery(Source::Github, "owner/repo", "T-sub-1");
    let mut stderr = Vec::new();
    let r1 = adapter.deliver(&d1, &mut stderr).await.unwrap();
    assert_eq!(r1.requested_thread.as_str(), "T-sub-1");
    assert_eq!(r1.delivered_thread.as_str(), "T-root");
    assert!(stderr.is_empty());

    // Nested readOnly grandchild routes up the chain to the writable root parent.
    let (_subs, d2) = make_delivery(Source::Github, "owner/repo", "T-sub-2");
    let r2 = adapter.deliver(&d2, &mut stderr).await.unwrap();
    assert_eq!(r2.delivered_thread.as_str(), "T-root");
    assert!(stderr.is_empty());

    let sends = server.send_calls();
    assert_eq!(sends.len(), 2);
    assert!(
        sends
            .iter()
            .all(|s| s.tool_arguments.as_ref().unwrap()["threadId"] == "T-root")
    );

    // readOnly without parent is refused without messaging.
    let (_subs, d_orphan) = make_delivery(Source::Github, "owner/repo", "T-orphan");
    let mut err_buf = Vec::new();
    let err = adapter.deliver(&d_orphan, &mut err_buf).await.unwrap_err();
    assert!(matches!(err, T3CodeError::ReadOnlyWithoutParent { .. }));
    assert_eq!(server.send_calls().len(), 2);
    assert_eq!(
        String::from_utf8(err_buf).unwrap(),
        format!("{}\n", d_orphan.failure().line())
    );

    // readOnly cycle is refused without messaging.
    let (_subs, d_cycle) = make_delivery(Source::Github, "owner/repo", "T-cycle-a");
    let mut err_buf = Vec::new();
    let err = adapter.deliver(&d_cycle, &mut err_buf).await.unwrap_err();
    assert!(matches!(err, T3CodeError::ParentCycle { .. }));
    assert_eq!(server.send_calls().len(), 2);

    // readOnly whose parent exceeds daemon modes is refused without messaging either thread.
    let (_subs, d_hi) = make_delivery(Source::Github, "owner/repo", "T-child-of-full");
    let mut err_buf = Vec::new();
    let err = adapter.deliver(&d_hi, &mut err_buf).await.unwrap_err();
    assert!(matches!(err, T3CodeError::ModesExceedDaemon { .. }));
    assert_eq!(server.send_calls().len(), 2);
}

#[tokio::test]
async fn req_t3_06_overlong_message_is_rejected_without_posting() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T1",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );

    // Manually constructed Delivery exceeding 120,000 characters is refused before any send.
    let overlong = Delivery {
        source: Source::Github,
        target: Target::new(Source::Github, "owner/repo").unwrap(),
        thread: ThreadId::new("T1").unwrap(),
        message: "x".repeat(MAX_MESSAGE_LEN + 1),
    };
    let mut stderr = Vec::new();
    let err = adapter.deliver(&overlong, &mut stderr).await.unwrap_err();
    assert!(matches!(
        err,
        T3CodeError::MessageTooLong {
            length,
            max: MAX_MESSAGE_LEN
        } if length == MAX_MESSAGE_LEN + 1
    ));
    assert_eq!(server.send_calls().len(), 0);
    assert_eq!(
        String::from_utf8(stderr).unwrap(),
        format!("{}\n", overlong.failure().line())
    );

    // A pure-core Delivery from a 200,000-char change is bounded to <= 120,000 chars and posted.
    let target = Target::new(Source::Github, "owner/repo").unwrap();
    let subs: Subscriptions = [Subscription {
        source: Source::Github,
        target: target.clone(),
        thread: ThreadId::new("T1").unwrap(),
    }]
    .into_iter()
    .collect();
    let huge_change = Change {
        source: Source::Github,
        target,
        summary: "a".repeat(200_000),
        link: None,
        noticed_at: UtcTimestamp::from_unix_seconds(NOTICED_AT),
    };
    let bounded = decide(&subs, &SourceState::Changed(huge_change))
        .into_iter()
        .next()
        .unwrap();
    let mut ok_stderr = Vec::new();
    adapter.deliver(&bounded, &mut ok_stderr).await.unwrap();
    assert!(ok_stderr.is_empty());
    let sends = server.send_calls();
    assert_eq!(sends.len(), 1);
    let sent_msg = sends[0].tool_arguments.as_ref().unwrap()["message"]
        .as_str()
        .unwrap();
    assert!(sent_msg.encode_utf16().count() <= MAX_MESSAGE_LEN);
}

#[tokio::test(start_paused = true)]
async fn req_watch_05_rejected_delivery_retries_three_times_with_exponential_backoff_and_writes_failure_line()
 {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T1",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.set_default_send(SendBehavior::ToolError {
        code: Some("rejected".to_string()),
        message: "thread rejects posts".to_string(),
    });

    let initial_wait = Duration::from_secs(1);
    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (subscriptions, delivery) = make_delivery(Source::Github, "owner/repo", "T1");
    let snapshot = subscriptions.clone();

    let wall_start = WallInstant::now();
    let mut stderr = Vec::new();
    let err = adapter.deliver(&delivery, &mut stderr).await.unwrap_err();
    let wall_elapsed = wall_start.elapsed();

    // Paused time: 7 seconds of virtual backoff must complete far faster than real waiting.
    assert!(
        wall_elapsed < Duration::from_secs(2),
        "expected paused time, wall elapsed was {wall_elapsed:?}"
    );
    assert!(matches!(
        err,
        T3CodeError::ToolError {
            tool: "t3_thread_send",
            ..
        }
    ));

    let sends = server.send_calls();
    assert_eq!(
        sends.len(),
        1 + RETRY_COUNT,
        "1 initial call + exactly 3 retries"
    );

    // Every wait matches pure core's retry_waits and is strictly twice the previous.
    let expected_waits = retry_waits(initial_wait);
    let observed_waits: Vec<Duration> = sends
        .windows(2)
        .map(|pair| pair[1].received_at.duration_since(pair[0].received_at))
        .collect();
    assert_eq!(observed_waits, expected_waits);
    for pair in observed_waits.windows(2) {
        assert_eq!(pair[1], pair[0] * 2);
    }

    // Identical non-empty clientRequestId across initial call and all 3 retries.
    let first_id = sends[0].tool_arguments.as_ref().unwrap()["clientRequestId"]
        .as_str()
        .unwrap();
    assert!(!first_id.is_empty());
    for call in &sends[1..] {
        assert_eq!(
            call.tool_arguments.as_ref().unwrap()["clientRequestId"]
                .as_str()
                .unwrap(),
            first_id
        );
    }

    // Exactly one delivery failure line written to stderr; subscriptions untouched.
    let stderr_text = String::from_utf8(stderr).unwrap();
    let lines: Vec<&str> = stderr_text.lines().collect();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0], delivery.failure().line());
    assert_eq!(
        lines[0],
        "delivery failed: source github, target owner/repo, thread T1"
    );
    assert_eq!(subscriptions, snapshot);
}

#[tokio::test(start_paused = true)]
async fn req_watch_05_session_expiry_counts_against_retry_budget() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T-expire",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.set_default_send(SendBehavior::ExpireSessionOnce);

    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-expire");
    let mut stderr = Vec::new();
    let err = adapter.deliver(&delivery, &mut stderr).await.unwrap_err();
    assert!(matches!(err, T3CodeError::HttpStatus { status: 404, .. }));

    // Exactly 4 calls total (initial + 3 retries), no silent inner retries.
    let sends = server.send_calls();
    assert_eq!(sends.len(), 1 + RETRY_COUNT);
    let observed_waits: Vec<Duration> = sends
        .windows(2)
        .map(|pair| pair[1].received_at.duration_since(pair[0].received_at))
        .collect();
    assert_eq!(
        observed_waits,
        [
            Duration::from_secs(1),
            Duration::from_secs(2),
            Duration::from_secs(4)
        ]
    );

    let first_id = sends[0].tool_arguments.as_ref().unwrap()["clientRequestId"]
        .as_str()
        .unwrap();
    for call in &sends[1..] {
        assert_eq!(
            call.tool_arguments.as_ref().unwrap()["clientRequestId"]
                .as_str()
                .unwrap(),
            first_id
        );
    }

    let stderr_text = String::from_utf8(stderr).unwrap();
    assert_eq!(stderr_text.lines().count(), 1);
    assert_eq!(stderr_text, format!("{}\n", delivery.failure().line()));
}

#[tokio::test(start_paused = true)]
async fn req_t3_01_05_mismatched_thread_read_id_is_rejected_without_sending() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    // Server returns metadata for OTHER when asked to read T-read.
    server.add_thread_under_key(
        "T-read",
        FakeThread::writable("OTHER", RuntimeMode::Auto, InteractionMode::Default),
    );
    // Also test a mismatched readOnly record that would otherwise redirect to an unrelated parent.
    server.add_thread(FakeThread::writable(
        "UNRELATED-PARENT",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.add_thread_under_key(
        "T-read-ro",
        FakeThread::read_only(
            "OTHER-RO",
            RuntimeMode::Auto,
            InteractionMode::Default,
            Some("UNRELATED-PARENT"),
        ),
    );

    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );

    for tid in ["T-read", "T-read-ro"] {
        let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", tid);
        let mut stderr = Vec::new();
        let err = adapter.deliver(&delivery, &mut stderr).await.unwrap_err();
        assert!(
            matches!(
                err,
                T3CodeError::InvalidToolPayload {
                    tool: "t3_thread_read",
                    ..
                }
            ),
            "tid {tid}: got {err:?}"
        );
        assert_eq!(
            server.send_calls().len(),
            0,
            "no t3_thread_send may occur on mismatched t3_thread_read id ({tid})"
        );
        assert_eq!(
            String::from_utf8(stderr).unwrap(),
            format!("{}\n", delivery.failure().line())
        );
    }
}

#[tokio::test(start_paused = true)]
async fn req_t3_01_mismatched_send_acknowledgement_thread_id_is_rejected_and_retried() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T-ack",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.set_default_send(SendBehavior::AcceptWithThreadId("OTHER".to_string()));

    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-ack");

    let mut stderr = Vec::new();
    let err = adapter.deliver(&delivery, &mut stderr).await.unwrap_err();
    assert!(matches!(
        err,
        T3CodeError::InvalidToolPayload {
            tool: "t3_thread_send",
            ..
        }
    ));

    let sends = server.send_calls();
    assert_eq!(sends.len(), 1 + RETRY_COUNT);
    let observed_waits: Vec<Duration> = sends
        .windows(2)
        .map(|pair| pair[1].received_at.duration_since(pair[0].received_at))
        .collect();
    assert_eq!(observed_waits, retry_waits(Duration::from_secs(1)));
    assert_eq!(
        String::from_utf8(stderr).unwrap(),
        format!("{}\n", delivery.failure().line())
    );
}

#[tokio::test(start_paused = true)]
async fn req_t3_05_retry_revalidates_mode_increase_and_newly_read_only_target() {
    // 1) Mode increase between attempt 0 and retry 1: auto -> full-access under auto ceiling.
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T-grow",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.push_send_behaviors([
        SendBehavior::Fail503AndMutateThread(FakeThread::writable(
            "T-grow",
            RuntimeMode::FullAccess,
            InteractionMode::Default,
        )),
        SendBehavior::AcceptJson,
    ]);
    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs, d_grow) = make_delivery(Source::Github, "owner/repo", "T-grow");
    let mut stderr = Vec::new();
    let err = adapter.deliver(&d_grow, &mut stderr).await.unwrap_err();
    assert!(matches!(err, T3CodeError::ModesExceedDaemon { .. }));
    assert_eq!(
        server.send_calls().len(),
        1,
        "must not resend once target mode exceeds daemon ceiling"
    );
    assert_eq!(
        String::from_utf8(stderr).unwrap(),
        format!("{}\n", d_grow.failure().line())
    );

    // 2) Target becomes readOnly with a parent between attempt 0 and retry 1: must neither resend
    //    to the readOnly thread nor post a duplicate to a different destination thread.
    let server2 = FakeMcpServer::start(TEST_TOKEN).await;
    server2.add_thread(FakeThread::writable(
        "T-parent",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server2.add_thread(FakeThread::writable(
        "T-flip",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server2.push_send_behaviors([
        SendBehavior::Fail503AndMutateThread(FakeThread::read_only(
            "T-flip",
            RuntimeMode::Auto,
            InteractionMode::Default,
            Some("T-parent"),
        )),
        SendBehavior::AcceptJson,
    ]);
    let adapter2 = adapter_for(
        &server2,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs2, d_flip) = make_delivery(Source::Github, "owner/repo", "T-flip");
    let mut stderr2 = Vec::new();
    let err2 = adapter2.deliver(&d_flip, &mut stderr2).await.unwrap_err();
    assert!(matches!(
        err2,
        T3CodeError::TargetChangedOnRetry {
            ref previous,
            ref current,
            ..
        } if previous.as_str() == "T-flip" && current.as_str() == "T-parent"
    ));
    assert_eq!(
        server2.send_calls().len(),
        1,
        "must not send again to readOnly thread or duplicate to parent"
    );
    assert_eq!(
        String::from_utf8(stderr2).unwrap(),
        format!("{}\n", d_flip.failure().line())
    );

    // 3) Target becomes readOnly without parent between attempt 0 and retry 1.
    let server3 = FakeMcpServer::start(TEST_TOKEN).await;
    server3.add_thread(FakeThread::writable(
        "T-flip-orphan",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server3.push_send_behaviors([
        SendBehavior::Fail503AndMutateThread(FakeThread::read_only(
            "T-flip-orphan",
            RuntimeMode::Auto,
            InteractionMode::Default,
            None,
        )),
        SendBehavior::AcceptJson,
    ]);
    let adapter3 = adapter_for(
        &server3,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs3, d_orphan) = make_delivery(Source::Github, "owner/repo", "T-flip-orphan");
    let mut stderr3 = Vec::new();
    let err3 = adapter3.deliver(&d_orphan, &mut stderr3).await.unwrap_err();
    assert!(matches!(err3, T3CodeError::ReadOnlyWithoutParent { .. }));
    assert_eq!(server3.send_calls().len(), 1);
    assert_eq!(
        String::from_utf8(stderr3).unwrap(),
        format!("{}\n", d_orphan.failure().line())
    );
}

#[tokio::test(start_paused = true)]
async fn oversized_chunked_responses_without_content_length_return_response_too_large() {
    let max_bytes = 8 * 1024;
    let oversized_bytes = 32 * 1024;

    // 1) Oversized chunked HTTP 200 JSON body on t3_thread_send.
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T1",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.set_default_send(SendBehavior::OversizedChunked {
        status: 200,
        content_type: "application/json".to_string(),
        total_bytes: oversized_bytes,
    });
    let cfg = T3CodeConfig::new(&server.url(), TEST_TOKEN)
        .unwrap()
        .with_daemon_modes(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        ))
        .with_initial_retry_wait(Duration::from_secs(1))
        .with_request_timeout(None)
        .with_max_response_bytes(max_bytes);
    let adapter = T3CodeAdapter::new(cfg).unwrap();
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T1");
    let mut stderr = Vec::new();
    let err = adapter.deliver(&delivery, &mut stderr).await.unwrap_err();
    assert!(matches!(
        err,
        T3CodeError::ResponseTooLarge { max_bytes: limit } if limit == max_bytes
    ));
    assert_eq!(server.send_calls().len(), 1 + RETRY_COUNT);

    // 2) Oversized chunked SSE stream on t3_thread_send.
    let server_sse = FakeMcpServer::start(TEST_TOKEN).await;
    server_sse.add_thread(FakeThread::writable(
        "T1",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server_sse.set_default_send(SendBehavior::OversizedChunked {
        status: 200,
        content_type: "text/event-stream".to_string(),
        total_bytes: oversized_bytes,
    });
    let cfg_sse = T3CodeConfig::new(&server_sse.url(), TEST_TOKEN)
        .unwrap()
        .with_daemon_modes(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        ))
        .with_initial_retry_wait(Duration::from_secs(1))
        .with_request_timeout(None)
        .with_max_response_bytes(max_bytes);
    let adapter_sse = T3CodeAdapter::new(cfg_sse).unwrap();
    let mut stderr_sse = Vec::new();
    let err_sse = adapter_sse
        .deliver(&delivery, &mut stderr_sse)
        .await
        .unwrap_err();
    assert!(matches!(
        err_sse,
        T3CodeError::ResponseTooLarge { max_bytes: limit } if limit == max_bytes
    ));

    // 3) Oversized chunked error body on notifications/initialized.
    let server_init = FakeMcpServer::start(TEST_TOKEN).await;
    server_init.set_initialized_behavior(InitializedBehavior::OversizedChunkedError {
        status: 500,
        total_bytes: oversized_bytes,
    });
    let cfg_init = T3CodeConfig::new(&server_init.url(), TEST_TOKEN)
        .unwrap()
        .with_daemon_modes(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        ))
        .with_initial_retry_wait(Duration::from_secs(1))
        .with_request_timeout(None)
        .with_max_response_bytes(max_bytes);
    let adapter_init = T3CodeAdapter::new(cfg_init).unwrap();
    let mut stderr_init = Vec::new();
    let err_init = adapter_init
        .deliver(&delivery, &mut stderr_init)
        .await
        .unwrap_err();
    assert!(matches!(
        err_init,
        T3CodeError::ResponseTooLarge { max_bytes: limit } if limit == max_bytes
    ));
    assert_eq!(server_init.send_calls().len(), 0);
}

#[tokio::test]
async fn sse_stream_kept_open_after_matching_event_completes_without_timeout_or_retry() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T-sse-open",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.set_default_send(SendBehavior::AcceptSseKeepOpen);

    // Use a real short request timeout: if SSE waited for EOF, this would time out and retry.
    let cfg = T3CodeConfig::new(&server.url(), TEST_TOKEN)
        .unwrap()
        .with_daemon_modes(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        ))
        .with_initial_retry_wait(Duration::from_millis(50))
        .with_request_timeout(Some(Duration::from_millis(500)));
    let adapter = T3CodeAdapter::new(cfg).unwrap();
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-sse-open");

    let mut stderr = Vec::new();
    let receipt = adapter.deliver(&delivery, &mut stderr).await.unwrap();
    assert_eq!(receipt.delivered_thread.as_str(), "T-sse-open");
    assert_eq!(receipt.ack.delivery, "queued");
    assert!(stderr.is_empty());
    assert_eq!(
        server.send_calls().len(),
        1,
        "keep-open SSE stream must complete on the matching event without timing out or retrying"
    );
}

#[tokio::test(start_paused = true)]
async fn reflected_bearer_token_is_redacted_from_display_and_debug_errors() {
    // 1) Reflected token in HTTP 401 body (including straddling the 512-byte excerpt boundary).
    let server_401 = FakeMcpServer::start("different-expected-token").await;
    let boundary_padding = "p".repeat(500);
    server_401.set_unauthorized_body(format!(
        "rejected bearer {TEST_TOKEN} {boundary_padding}{TEST_TOKEN}"
    ));
    let adapter_401 = adapter_for(
        &server_401,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T1");
    let mut stderr = Vec::new();
    let err_401 = adapter_401
        .deliver(&delivery, &mut stderr)
        .await
        .unwrap_err();
    assert!(matches!(
        err_401,
        T3CodeError::HttpStatus { status: 401, .. }
    ));
    assert!(!format!("{err_401}").contains(TEST_TOKEN));
    assert!(!format!("{err_401:?}").contains(TEST_TOKEN));
    assert!(format!("{err_401}").contains("<redacted>"));

    // 2) Reflected token in JSON-RPC error message and MCP tool error code/message.
    let reflected_behaviors = [
        SendBehavior::JsonRpcError {
            code: -32000,
            message: format!("auth failed for {TEST_TOKEN}"),
        },
        SendBehavior::ToolError {
            code: Some(format!("err_{TEST_TOKEN}")),
            message: format!("denied token {TEST_TOKEN}"),
        },
    ];
    for behavior in reflected_behaviors {
        let server = FakeMcpServer::start(TEST_TOKEN).await;
        server.add_thread(FakeThread::writable(
            "T1",
            RuntimeMode::Auto,
            InteractionMode::Default,
        ));
        server.set_default_send(behavior);
        let adapter = adapter_for(
            &server,
            Some(ThreadModes::new(
                RuntimeMode::Auto,
                InteractionMode::Default,
            )),
        );
        let mut buf = Vec::new();
        let err = adapter.deliver(&delivery, &mut buf).await.unwrap_err();
        assert!(!format!("{err}").contains(TEST_TOKEN));
        assert!(!format!("{err:?}").contains(TEST_TOKEN));
        assert!(format!("{err}").contains("<redacted>"));
    }

    // 3) Reflected token in notifications/initialized HTTP 500 error body.
    let server_init = FakeMcpServer::start(TEST_TOKEN).await;
    server_init.set_initialized_behavior(InitializedBehavior::HttpError {
        status: 500,
        body: format!("init failed with {TEST_TOKEN}"),
    });
    let adapter_init = adapter_for(
        &server_init,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let mut buf_init = Vec::new();
    let err_init = adapter_init
        .deliver(&delivery, &mut buf_init)
        .await
        .unwrap_err();
    assert!(!format!("{err_init}").contains(TEST_TOKEN));
    assert!(!format!("{err_init:?}").contains(TEST_TOKEN));
    assert!(format!("{err_init}").contains("<redacted>"));
}

#[tokio::test(start_paused = true)]
async fn unreachable_mcp_server_and_failing_stderr_writer_return_named_errors() {
    // Bind and immediately drop a local listener to obtain an unused localhost port.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let unused_addr = listener.local_addr().unwrap();
    drop(listener);

    let cfg = T3CodeConfig::new(&format!("http://{unused_addr}/mcp"), TEST_TOKEN)
        .unwrap()
        .with_daemon_modes(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        ))
        .with_initial_retry_wait(Duration::from_secs(1))
        .with_request_timeout(None);
    let adapter = T3CodeAdapter::new(cfg).unwrap();
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T1");

    let mut stderr = Vec::new();
    let err = adapter.deliver(&delivery, &mut stderr).await.unwrap_err();
    assert!(matches!(err, T3CodeError::Transport(_)));
    assert_eq!(
        String::from_utf8(stderr).unwrap(),
        format!("{}\n", delivery.failure().line())
    );

    // A failing stderr writer returns FailureRecordWrite rather than panicking.
    struct FailingWriter;
    impl std::io::Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "closed",
            ))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let err2 = adapter
        .deliver(&delivery, &mut FailingWriter)
        .await
        .unwrap_err();
    assert!(matches!(err2, T3CodeError::FailureRecordWrite { .. }));
}

#[tokio::test]
async fn req_t3_05_read_only_parent_chain_exceeding_max_hops_is_refused() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    let total = t3_signal_t3code::MAX_PARENT_HOPS + 2;
    for i in 0..total {
        let next = format!("T-hop-{}", i + 1);
        server.add_thread(FakeThread::read_only(
            format!("T-hop-{i}"),
            RuntimeMode::Auto,
            InteractionMode::Default,
            Some(&next),
        ));
    }
    server.add_thread(FakeThread::writable(
        format!("T-hop-{total}"),
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));

    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-hop-0");
    let mut stderr = Vec::new();
    let err = adapter.deliver(&delivery, &mut stderr).await.unwrap_err();
    assert!(matches!(err, T3CodeError::ParentDepthExceeded { .. }));
    assert_eq!(server.send_calls().len(), 0);
}

#[tokio::test(start_paused = true)]
async fn untrusted_mcp_responses_return_named_errors_without_panicking_or_leaking_token() {
    let cases = [
        SendBehavior::JsonRpcError {
            code: -32000,
            message: "internal server error".to_string(),
        },
        SendBehavior::HttpError {
            status: 500,
            body: "boom".to_string(),
        },
        SendBehavior::RawResponse {
            status: 200,
            content_type: "application/json".to_string(),
            body: "not even json".to_string(),
        },
        SendBehavior::RawResponse {
            status: 200,
            content_type: "text/event-stream".to_string(),
            body: "data: {bad sse json\n\n".to_string(),
        },
        SendBehavior::MismatchedId,
        SendBehavior::EmptyContent,
        SendBehavior::MalformedToolJson,
    ];

    for behavior in cases {
        let server = FakeMcpServer::start(TEST_TOKEN).await;
        server.add_thread(FakeThread::writable(
            "T1",
            RuntimeMode::Auto,
            InteractionMode::Default,
        ));
        server.set_default_send(behavior.clone());
        let adapter = adapter_for(
            &server,
            Some(ThreadModes::new(
                RuntimeMode::Auto,
                InteractionMode::Default,
            )),
        );
        let (_subs, delivery) = make_delivery(Source::MicrosoftTeams, "team/channel", "T1");
        let mut stderr = Vec::new();
        let err = adapter.deliver(&delivery, &mut stderr).await.unwrap_err();

        // Error formatting must never leak the bearer token.
        assert!(!format!("{err}").contains(TEST_TOKEN), "{behavior:?}");
        assert!(!format!("{err:?}").contains(TEST_TOKEN), "{behavior:?}");
        assert!(!format!("{adapter:?}").contains(TEST_TOKEN), "{behavior:?}");
        assert_eq!(
            String::from_utf8(stderr).unwrap(),
            format!("{}\n", delivery.failure().line()),
            "{behavior:?}"
        );
        assert_eq!(server.send_calls().len(), 1 + RETRY_COUNT, "{behavior:?}");
    }

    // Unknown mode value returned by t3_thread_read produces InvalidToolPayload without panicking.
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread {
        thread_id: "T-unknown-mode".to_string(),
        runtime_mode: "super-root-unknown".to_string(),
        interaction_mode: "default".to_string(),
        read_only: None,
        parent_thread_id: None,
    });
    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-unknown-mode");
    let mut stderr = Vec::new();
    let err = adapter.deliver(&delivery, &mut stderr).await.unwrap_err();
    assert!(matches!(
        err,
        T3CodeError::InvalidToolPayload {
            tool: "t3_thread_read",
            ..
        }
    ));
    assert_eq!(server.send_calls().len(), 0);
}

#[tokio::test(start_paused = true)]
async fn req_watch_05_http_redirects_are_not_followed_and_respect_retry_budget() {
    for status in [307u16, 308u16] {
        let server = FakeMcpServer::start(TEST_TOKEN).await;
        server.add_thread(FakeThread::writable(
            "T-redir",
            RuntimeMode::Auto,
            InteractionMode::Default,
        ));
        server.set_default_send(SendBehavior::Redirect {
            status,
            location: "/mcp".to_string(),
        });

        let adapter = adapter_for(
            &server,
            Some(ThreadModes::new(
                RuntimeMode::Auto,
                InteractionMode::Default,
            )),
        );
        let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-redir");
        let mut stderr = Vec::new();
        let err = adapter.deliver(&delivery, &mut stderr).await.unwrap_err();
        assert!(
            matches!(err, T3CodeError::HttpStatus { status: code, .. } if code == status),
            "status {status}: got {err:?}"
        );

        let sends = server.send_calls();
        assert_eq!(
            sends.len(),
            1 + RETRY_COUNT,
            "HTTP {status} must not be followed automatically; expected 4 total sends"
        );
        let observed_waits: Vec<Duration> = sends
            .windows(2)
            .map(|pair| pair[1].received_at.duration_since(pair[0].received_at))
            .collect();
        assert_eq!(observed_waits, retry_waits(Duration::from_secs(1)));

        let first_id = sends[0].tool_arguments.as_ref().unwrap()["clientRequestId"]
            .as_str()
            .unwrap();
        assert!(!first_id.is_empty());
        for call in &sends[1..] {
            assert_eq!(
                call.tool_arguments.as_ref().unwrap()["clientRequestId"]
                    .as_str()
                    .unwrap(),
                first_id
            );
        }

        let stderr_text = String::from_utf8(stderr).unwrap();
        assert_eq!(stderr_text.lines().count(), 1);
        assert_eq!(stderr_text, format!("{}\n", delivery.failure().line()));
    }
}

#[tokio::test(start_paused = true)]
async fn http_404_with_json_rpc_error_invalidates_session_for_next_scheduled_attempt() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T-404-rpc",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.push_send_behaviors([
        SendBehavior::ExpireSessionWithJsonRpc404 {
            code: -32001,
            message: "Session not found".to_string(),
        },
        SendBehavior::AcceptJson,
    ]);

    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-404-rpc");
    let mut stderr = Vec::new();
    let receipt = adapter.deliver(&delivery, &mut stderr).await.unwrap();
    assert!(stderr.is_empty());
    assert_eq!(receipt.delivered_thread.as_str(), "T-404-rpc");

    let init_count = server
        .recorded_requests()
        .iter()
        .filter(|r| r.rpc_method.as_deref() == Some("initialize"))
        .count();
    assert_eq!(
        init_count, 2,
        "HTTP 404 must trigger a fresh initialize handshake"
    );

    let sends = server.send_calls();
    assert_eq!(sends.len(), 2);
    assert_eq!(
        sends[1].received_at.duration_since(sends[0].received_at),
        Duration::from_secs(1)
    );
    assert_ne!(
        sends[0].session_id, sends[1].session_id,
        "retry must use the refreshed Mcp-Session-Id"
    );
    assert_eq!(
        sends[0].tool_arguments.as_ref().unwrap()["clientRequestId"],
        sends[1].tool_arguments.as_ref().unwrap()["clientRequestId"]
    );
}

#[tokio::test]
async fn sse_ignores_foreign_request_id_error_before_matching_acknowledgement() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T-sse-foreign",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.set_default_send(SendBehavior::AcceptSseWithPrefixedForeignErrorKeepOpen {
        foreign_id: 999,
    });

    let cfg = T3CodeConfig::new(&server.url(), TEST_TOKEN)
        .unwrap()
        .with_daemon_modes(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        ))
        .with_initial_retry_wait(Duration::from_millis(50))
        .with_request_timeout(Some(Duration::from_millis(500)));
    let adapter = T3CodeAdapter::new(cfg).unwrap();
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-sse-foreign");

    let mut stderr = Vec::new();
    let receipt = adapter.deliver(&delivery, &mut stderr).await.unwrap();
    assert_eq!(receipt.delivered_thread.as_str(), "T-sse-foreign");
    assert!(stderr.is_empty());
    assert_eq!(
        server.send_calls().len(),
        1,
        "foreign SSE error event must be ignored while waiting for the matching acknowledgement"
    );
}

#[tokio::test(start_paused = true)]
async fn reflected_bearer_token_in_parent_thread_id_is_rejected_without_leaking() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    // Register a full-access parent whose ID is the bearer token, referenced by a readOnly child.
    server.add_thread(FakeThread::writable(
        TEST_TOKEN,
        RuntimeMode::FullAccess,
        InteractionMode::Default,
    ));
    server.add_thread(FakeThread::read_only(
        "T-ro-secret-parent",
        RuntimeMode::Auto,
        InteractionMode::Default,
        Some(TEST_TOKEN),
    ));

    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-ro-secret-parent");
    let mut stderr = Vec::new();
    let err = adapter.deliver(&delivery, &mut stderr).await.unwrap_err();

    assert_eq!(server.send_calls().len(), 0);
    assert!(matches!(
        err,
        T3CodeError::InvalidToolPayload {
            tool: "t3_thread_read",
            ..
        }
    ));
    let display = format!("{err}");
    let debug = format!("{err:?}");
    assert!(
        !display.contains(TEST_TOKEN),
        "Display leaked token: {display}"
    );
    assert!(!debug.contains(TEST_TOKEN), "Debug leaked token: {debug}");

    let stderr_text = String::from_utf8(stderr).unwrap();
    assert!(!stderr_text.contains(TEST_TOKEN));
    assert_eq!(stderr_text, format!("{}\n", delivery.failure().line()));

    // Ensure the adapter never sent a follow-up t3_thread_read using the bearer token as threadId.
    let recorded = server.recorded_requests();
    let read_ids: Vec<&str> = recorded
        .iter()
        .filter(|r| r.tool_name.as_deref() == Some("t3_thread_read"))
        .filter_map(|r| r.tool_arguments.as_ref()?.get("threadId")?.as_str())
        .collect();
    assert!(
        read_ids.iter().all(|id| *id != TEST_TOKEN),
        "must reject reflected token in parentThreadId before traversing it"
    );
}

#[tokio::test(start_paused = true)]
async fn req_t3_05_discovered_caller_modes_are_rechecked_on_retry_across_sessions() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.set_caller_modes(RuntimeMode::Auto, InteractionMode::Default);
    server.add_thread(FakeThread::writable(
        "T-auto",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.push_send_behaviors([
        SendBehavior::ExpireSessionAndSetCallerModes {
            runtime_mode: RuntimeMode::ApprovalRequired,
            interaction_mode: InteractionMode::Default,
        },
        SendBehavior::AcceptJson,
    ]);

    // daemon_modes is unset (discovered via orchestrator_capabilities).
    let adapter = adapter_for(&server, None);
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-auto");
    let mut stderr = Vec::new();
    let err = adapter.deliver(&delivery, &mut stderr).await.unwrap_err();

    assert!(matches!(err, T3CodeError::ModesExceedDaemon { .. }));
    assert_eq!(
        server.send_calls().len(),
        1,
        "downgraded caller modes on retry must stop before a second send"
    );
    let cap_calls = server
        .recorded_requests()
        .iter()
        .filter(|r| r.tool_name.as_deref() == Some("orchestrator_capabilities"))
        .count();
    assert_eq!(
        cap_calls, 2,
        "caller modes must be rechecked after session reinitialization"
    );
    let stderr_text = String::from_utf8(stderr).unwrap();
    assert_eq!(stderr_text.lines().count(), 1);
    assert_eq!(stderr_text, format!("{}\n", delivery.failure().line()));
}

#[tokio::test(start_paused = true)]
async fn oversized_http_404_still_invalidates_session_for_first_scheduled_retry() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T-404-big",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.push_send_behaviors([
        SendBehavior::ExpireSessionWithOversized404 { total_bytes: 4096 },
        SendBehavior::AcceptJson,
    ]);

    let cfg = T3CodeConfig::new(&server.url(), TEST_TOKEN)
        .unwrap()
        .with_daemon_modes(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        ))
        .with_initial_retry_wait(Duration::from_secs(1))
        .with_request_timeout(None)
        .with_max_response_bytes(1024);
    let adapter = T3CodeAdapter::new(cfg).unwrap();
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-404-big");

    let mut stderr = Vec::new();
    let receipt = adapter.deliver(&delivery, &mut stderr).await.unwrap();
    assert!(stderr.is_empty());
    assert_eq!(receipt.delivered_thread.as_str(), "T-404-big");

    let init_count = server
        .recorded_requests()
        .iter()
        .filter(|r| r.rpc_method.as_deref() == Some("initialize"))
        .count();
    assert_eq!(
        init_count, 2,
        "oversized HTTP 404 must invalidate session before body read fails"
    );

    let sends = server.send_calls();
    assert_eq!(sends.len(), 2);
    assert_eq!(
        sends[1].received_at.duration_since(sends[0].received_at),
        Duration::from_secs(1)
    );
    assert_ne!(sends[0].session_id, sends[1].session_id);
    assert_eq!(
        sends[0].tool_arguments.as_ref().unwrap()["clientRequestId"],
        sends[1].tool_arguments.as_ref().unwrap()["clientRequestId"]
    );
}

#[tokio::test(start_paused = true)]
async fn foreign_sse_error_before_eof_returns_protocol_error_and_preserves_session() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T-sse-eof",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.push_send_behaviors([
        SendBehavior::ForeignSseErrorOnly {
            foreign_id: 999,
            code: -32600,
            message: "Session not found".to_string(),
        },
        SendBehavior::AcceptJson,
    ]);

    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-sse-eof");
    let mut stderr = Vec::new();
    let receipt = adapter.deliver(&delivery, &mut stderr).await.unwrap();
    assert!(stderr.is_empty());
    assert_eq!(receipt.delivered_thread.as_str(), "T-sse-eof");

    let init_count = server
        .recorded_requests()
        .iter()
        .filter(|r| r.rpc_method.as_deref() == Some("initialize"))
        .count();
    assert_eq!(
        init_count, 1,
        "foreign SSE error must not invalidate a valid session"
    );

    let sends = server.send_calls();
    assert_eq!(sends.len(), 2);
    assert_eq!(sends[0].session_id, sends[1].session_id);
    assert_eq!(
        sends[0].tool_arguments.as_ref().unwrap()["clientRequestId"],
        sends[1].tool_arguments.as_ref().unwrap()["clientRequestId"]
    );
    assert_eq!(
        sends[1].received_at.duration_since(sends[0].received_at),
        Duration::from_secs(1)
    );
}

#[tokio::test]
async fn reflected_bearer_token_in_session_id_and_receipt_ack_is_redacted() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.set_session_id_override(format!("sid-{TEST_TOKEN}"));
    server.add_thread(FakeThread::writable(
        "T-ack-secret",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.set_default_send(SendBehavior::AcceptWithCustomAck {
        message_id: format!("msg-{TEST_TOKEN}"),
        run_id: format!("run-{TEST_TOKEN}"),
        task_id: Some(format!("task-{TEST_TOKEN}")),
        status: format!("queued-{TEST_TOKEN}"),
        delivery: format!("queued-{TEST_TOKEN}"),
    });

    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-ack-secret");
    let mut stderr = Vec::new();
    let receipt = adapter.deliver(&delivery, &mut stderr).await.unwrap();
    assert!(stderr.is_empty());

    let adapter_debug = format!("{adapter:?}");
    let receipt_debug = format!("{receipt:?}");
    assert!(
        !adapter_debug.contains(TEST_TOKEN),
        "Adapter Debug leaked session token: {adapter_debug}"
    );
    assert!(
        !receipt_debug.contains(TEST_TOKEN),
        "Receipt Debug leaked ack token: {receipt_debug}"
    );
    assert!(!receipt.ack.message_id.contains(TEST_TOKEN));
    assert!(!receipt.ack.run_id.contains(TEST_TOKEN));
    assert!(
        !receipt
            .ack
            .task_id
            .as_deref()
            .unwrap_or("")
            .contains(TEST_TOKEN)
    );
    assert!(!receipt.ack.status.contains(TEST_TOKEN));
    assert!(!receipt.ack.delivery.contains(TEST_TOKEN));
    assert!(receipt.ack.message_id.contains("<redacted>"));
}

#[tokio::test(start_paused = true)]
async fn req_t3_05_concurrent_session_downgrade_stops_in_flight_delivery_without_sending() {
    use std::sync::Arc;
    use tokio::sync::Notify;

    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.set_caller_modes(RuntimeMode::Auto, InteractionMode::Default);
    server.add_thread(FakeThread::writable(
        "T-A",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.add_thread(FakeThread::writable(
        "T-B",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    // Delivery B's first send expires session 1 and downgrades caller modes to approval-required.
    server.push_send_behaviors([
        SendBehavior::ExpireSessionAndSetCallerModes {
            runtime_mode: RuntimeMode::ApprovalRequired,
            interaction_mode: InteractionMode::Default,
        },
        SendBehavior::AcceptJson,
    ]);

    let entered_read_a = Arc::new(Notify::new());
    let release_read_a = Arc::new(Notify::new());
    server.pause_next_read_for(
        "T-A",
        Arc::clone(&entered_read_a),
        Arc::clone(&release_read_a),
    );

    let adapter = Arc::new(adapter_for(&server, None));
    let (_subs_a, delivery_a) = make_delivery(Source::Github, "owner/repo", "T-A");
    let (_subs_b, delivery_b) = make_delivery(Source::Github, "owner/repo", "T-B");

    // Start delivery A and wait until it is inside session 1's t3_thread_read("T-A").
    let adapter_a = Arc::clone(&adapter);
    let delivery_a_clone = delivery_a.clone();
    let task_a = tokio::spawn(async move {
        let mut stderr_a = Vec::new();
        let res = adapter_a.deliver(&delivery_a_clone, &mut stderr_a).await;
        (res, stderr_a)
    });
    entered_read_a.notified().await;

    // Run concurrent delivery B on the same adapter: hits 404 + downgrade -> initializes session 2
    // and fails with ModesExceedDaemon.
    let mut stderr_b = Vec::new();
    let err_b = adapter
        .deliver(&delivery_b, &mut stderr_b)
        .await
        .unwrap_err();
    assert!(matches!(err_b, T3CodeError::ModesExceedDaemon { .. }));
    assert_eq!(
        String::from_utf8(stderr_b).unwrap(),
        format!("{}\n", delivery_b.failure().line())
    );

    // Resume delivery A: its session 1 validation must not dispatch into downgraded session 2.
    release_read_a.notify_one();
    let (res_a, stderr_a) = task_a.await.unwrap();
    let err_a = res_a.unwrap_err();
    assert!(
        matches!(err_a, T3CodeError::ModesExceedDaemon { .. }),
        "expected ModesExceedDaemon after session downgrade, got {err_a:?}"
    );
    assert_eq!(
        String::from_utf8(stderr_a).unwrap(),
        format!("{}\n", delivery_a.failure().line())
    );

    // Zero t3_thread_send calls may ever be made for delivery A.
    let sends_a: Vec<_> = server
        .send_calls()
        .into_iter()
        .filter(|call| {
            call.tool_arguments
                .as_ref()
                .and_then(|a| a.get("threadId"))
                .and_then(|v| v.as_str())
                == Some("T-A")
        })
        .collect();
    assert_eq!(
        sends_a.len(),
        0,
        "delivery A must not send after concurrent session expiry and caller downgrade"
    );
}

#[tokio::test(start_paused = true)]
async fn sse_matching_event_within_byte_budget_succeeds_with_or_without_chunk_boundary() {
    let max_bytes = 1024usize;
    let trailing_comment_bytes = 1100usize;

    for split_after_event in [false, true] {
        let server = FakeMcpServer::start(TEST_TOKEN).await;
        server.add_thread(FakeThread::writable(
            "T-sse-prefix",
            RuntimeMode::Auto,
            InteractionMode::Default,
        ));
        server.set_default_send(SendBehavior::AcceptSseWithTrailingComment {
            comment_bytes: trailing_comment_bytes,
            split_after_event,
        });

        let cfg = T3CodeConfig::new(&server.url(), TEST_TOKEN)
            .unwrap()
            .with_daemon_modes(ThreadModes::new(
                RuntimeMode::Auto,
                InteractionMode::Default,
            ))
            .with_initial_retry_wait(Duration::from_secs(1))
            .with_request_timeout(None)
            .with_max_response_bytes(max_bytes);
        let adapter = T3CodeAdapter::new(cfg).unwrap();
        let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-sse-prefix");

        let mut stderr = Vec::new();
        let receipt = adapter
            .deliver(&delivery, &mut stderr)
            .await
            .expect("matching SSE event inside byte budget must succeed");
        assert_eq!(receipt.delivered_thread.as_str(), "T-sse-prefix");
        assert!(stderr.is_empty());
        assert_eq!(
            server.send_calls().len(),
            1,
            "split_after_event={split_after_event}: expected exactly 1 send"
        );
    }

    // Overflow occurring BEFORE any matching event still returns ResponseTooLarge.
    let server_overflow = FakeMcpServer::start(TEST_TOKEN).await;
    server_overflow.add_thread(FakeThread::writable(
        "T-sse-overflow",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server_overflow.set_default_send(SendBehavior::SseLeadingCommentBeforeMatch {
        comment_bytes: trailing_comment_bytes,
    });
    let cfg_overflow = T3CodeConfig::new(&server_overflow.url(), TEST_TOKEN)
        .unwrap()
        .with_daemon_modes(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        ))
        .with_initial_retry_wait(Duration::from_secs(1))
        .with_request_timeout(None)
        .with_max_response_bytes(max_bytes);
    let adapter_overflow = T3CodeAdapter::new(cfg_overflow).unwrap();
    let (_subs, delivery_ov) = make_delivery(Source::Github, "owner/repo", "T-sse-overflow");
    let mut stderr_ov = Vec::new();
    let err_ov = adapter_overflow
        .deliver(&delivery_ov, &mut stderr_ov)
        .await
        .unwrap_err();
    assert!(matches!(
        err_ov,
        T3CodeError::ResponseTooLarge { max_bytes: limit } if limit == max_bytes
    ));
    assert_eq!(server_overflow.send_calls().len(), 1 + RETRY_COUNT);
}

#[tokio::test(start_paused = true)]
async fn http_400_with_foreign_json_rpc_id_preserves_valid_session() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T-400-foreign",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.push_send_behaviors([
        SendBehavior::Http400ForeignJsonRpcError {
            foreign_id: 999,
            code: -32600,
            message: "Session not found".to_string(),
        },
        SendBehavior::AcceptJson,
    ]);

    let adapter = adapter_for(
        &server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-400-foreign");

    let mut stderr = Vec::new();
    let receipt = adapter.deliver(&delivery, &mut stderr).await.unwrap();
    assert!(stderr.is_empty());
    assert_eq!(receipt.delivered_thread.as_str(), "T-400-foreign");

    let init_count = server
        .recorded_requests()
        .iter()
        .filter(|r| r.rpc_method.as_deref() == Some("initialize"))
        .count();
    assert_eq!(
        init_count, 1,
        "HTTP 400 with foreign JSON-RPC id must not invalidate a valid session"
    );

    let sends = server.send_calls();
    assert_eq!(sends.len(), 2);
    assert_eq!(sends[0].session_id, sends[1].session_id);
    assert_eq!(
        sends[0].tool_arguments.as_ref().unwrap()["clientRequestId"],
        sends[1].tool_arguments.as_ref().unwrap()["clientRequestId"]
    );
    assert_eq!(
        sends[1].received_at.duration_since(sends[0].received_at),
        Duration::from_secs(1)
    );
}

#[tokio::test]
async fn sse_ignores_server_request_with_same_id_before_matching_response() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T-sse-ping",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server.set_default_send(SendBehavior::AcceptSseWithSameIdPingKeepOpen);

    let cfg = T3CodeConfig::new(&server.url(), TEST_TOKEN)
        .unwrap()
        .with_daemon_modes(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        ))
        .with_initial_retry_wait(Duration::from_millis(50))
        .with_request_timeout(Some(Duration::from_millis(500)));
    let adapter = T3CodeAdapter::new(cfg).unwrap();
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-sse-ping");

    let mut stderr = Vec::new();
    let receipt = adapter.deliver(&delivery, &mut stderr).await.unwrap();
    assert_eq!(receipt.delivered_thread.as_str(), "T-sse-ping");
    assert!(stderr.is_empty());
    assert_eq!(
        server.send_calls().len(),
        1,
        "server ping sharing the same numeric id must not be treated as the tool response"
    );
}

#[tokio::test(start_paused = true)]
async fn sse_cr_and_split_crlf_delimiters_complete_at_budget_and_eof_without_blank_line_fails() {
    let max_bytes = 1024usize;

    // 1) `data: <matching ack>\r\r` ending at exact byte 1024 followed by `: more\n` in same chunk.
    let server_cr = FakeMcpServer::start(TEST_TOKEN).await;
    server_cr.add_thread(FakeThread::writable(
        "T-sse-cr",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server_cr.set_default_send(SendBehavior::AcceptSseCrCrAtExactBudget {
        exact_event_end_bytes: max_bytes,
    });
    let cfg_cr = T3CodeConfig::new(&server_cr.url(), TEST_TOKEN)
        .unwrap()
        .with_daemon_modes(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        ))
        .with_initial_retry_wait(Duration::from_secs(1))
        .with_request_timeout(None)
        .with_max_response_bytes(max_bytes);
    let adapter_cr = T3CodeAdapter::new(cfg_cr).unwrap();
    let (_subs, d_cr) = make_delivery(Source::Github, "owner/repo", "T-sse-cr");
    let mut stderr_cr = Vec::new();
    let r_cr = adapter_cr.deliver(&d_cr, &mut stderr_cr).await.unwrap();
    assert_eq!(r_cr.delivered_thread.as_str(), "T-sse-cr");
    assert!(stderr_cr.is_empty());
    assert_eq!(server_cr.send_calls().len(), 1);

    // 2) Multi-line event with `\r\n` split across chunk boundaries + trailing bytes past budget.
    let server_split = FakeMcpServer::start(TEST_TOKEN).await;
    server_split.add_thread(FakeThread::writable(
        "T-sse-split",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    server_split.set_default_send(SendBehavior::AcceptSseSplitCrlfWithTrailing {
        trailing_bytes: 1200,
    });
    let cfg_split = T3CodeConfig::new(&server_split.url(), TEST_TOKEN)
        .unwrap()
        .with_daemon_modes(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        ))
        .with_initial_retry_wait(Duration::from_secs(1))
        .with_request_timeout(None)
        .with_max_response_bytes(max_bytes);
    let adapter_split = T3CodeAdapter::new(cfg_split).unwrap();
    let (_subs, d_split) = make_delivery(Source::Github, "owner/repo", "T-sse-split");
    let mut stderr_split = Vec::new();
    let r_split = adapter_split
        .deliver(&d_split, &mut stderr_split)
        .await
        .unwrap();
    assert_eq!(r_split.delivered_thread.as_str(), "T-sse-split");
    assert!(stderr_split.is_empty());
    assert_eq!(server_split.send_calls().len(), 1);

    // 3) `data: <matching ack>\n` (and `\r\n` / `\r`) followed by EOF without a blank line must fail.
    for line_ending in ["\n", "\r\n", "\r", ""] {
        let server_eof = FakeMcpServer::start(TEST_TOKEN).await;
        server_eof.add_thread(FakeThread::writable(
            "T-sse-eof-incomplete",
            RuntimeMode::Auto,
            InteractionMode::Default,
        ));
        server_eof.set_default_send(SendBehavior::SseIncompleteEventEof {
            line_ending: line_ending.to_string(),
        });
        let adapter_eof = adapter_for(
            &server_eof,
            Some(ThreadModes::new(
                RuntimeMode::Auto,
                InteractionMode::Default,
            )),
        );
        let (_subs, d_eof) = make_delivery(Source::Github, "owner/repo", "T-sse-eof-incomplete");
        let mut stderr_eof = Vec::new();
        let err = adapter_eof
            .deliver(&d_eof, &mut stderr_eof)
            .await
            .unwrap_err();
        assert!(
            matches!(err, T3CodeError::Protocol { .. }),
            "line_ending {line_ending:?}: expected Protocol error, got {err:?}"
        );
        assert_eq!(server_eof.send_calls().len(), 1 + RETRY_COUNT);
        assert_eq!(
            String::from_utf8(stderr_eof).unwrap(),
            format!("{}\n", d_eof.failure().line())
        );
    }
}

#[tokio::test(start_paused = true)]
async fn mcp_initialize_validates_protocol_version_and_forwards_header() {
    for negotiated in ["2025-06-18", "2025-03-26"] {
        let server = FakeMcpServer::start(TEST_TOKEN).await;
        server.set_negotiated_protocol_version(negotiated);
        server.add_thread(FakeThread::writable(
            "T-proto",
            RuntimeMode::Auto,
            InteractionMode::Default,
        ));

        let adapter = adapter_for(
            &server,
            Some(ThreadModes::new(
                RuntimeMode::Auto,
                InteractionMode::Default,
            )),
        );
        let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-proto");
        let mut stderr = Vec::new();
        adapter.deliver(&delivery, &mut stderr).await.unwrap();
        assert!(stderr.is_empty());

        let requests = server.recorded_requests();
        assert_eq!(requests.len(), 4);
        // initialize does not carry MCP-Protocol-Version before negotiation.
        assert_eq!(requests[0].rpc_method.as_deref(), Some("initialize"));
        assert_eq!(requests[0].protocol_version, None);
        // notifications/initialized, t3_thread_read, and t3_thread_send all forward the negotiated version.
        for req in &requests[1..] {
            assert_eq!(
                req.protocol_version.as_deref(),
                Some(negotiated),
                "method {:?} missing MCP-Protocol-Version={negotiated}",
                req.rpc_method
            );
        }
    }

    // Unsupported protocolVersion returned by initialize is rejected as Protocol error with 0 sends.
    let bad_server = FakeMcpServer::start(TEST_TOKEN).await;
    bad_server.set_negotiated_protocol_version("1999-01-01");
    let bad_adapter = adapter_for(
        &bad_server,
        Some(ThreadModes::new(
            RuntimeMode::Auto,
            InteractionMode::Default,
        )),
    );
    let (_subs, delivery) = make_delivery(Source::Github, "owner/repo", "T-proto");
    let mut bad_stderr = Vec::new();
    let err = bad_adapter
        .deliver(&delivery, &mut bad_stderr)
        .await
        .unwrap_err();
    assert!(matches!(err, T3CodeError::Protocol { .. }));
    assert_eq!(bad_server.send_calls().len(), 0);
    assert_eq!(
        String::from_utf8(bad_stderr).unwrap(),
        format!("{}\n", delivery.failure().line())
    );
}
