//! Integration tests of the T3 Code I/O adapter against a fake MCP server on a local port.
//!
//! Covers `REQ-T3-01`–`REQ-T3-06`, the retry and failure-line behavior of `REQ-WATCH-05`
//! under paused time, untrusted/malformed MCP server responses, and bearer-token redaction.

mod fake_mcp;

use std::time::{Duration, Instant as WallInstant};

use fake_mcp::{FakeMcpServer, FakeThread, SendBehavior};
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

#[tokio::test]
async fn req_t3_03_every_post_goes_through_t3_code_mcp_server() {
    let server = FakeMcpServer::start(TEST_TOKEN).await;
    server.add_thread(FakeThread::writable(
        "T1",
        RuntimeMode::Auto,
        InteractionMode::Default,
    ));
    // Verify both SSE responses and automatic re-init on expired session go through the MCP path.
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
            "tools/call", // t3_thread_read
            "tools/call", // t3_thread_send -> 404 expired session
            "initialize", // re-init
            "notifications/initialized",
            "tools/call", // t3_thread_send -> SSE accept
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
