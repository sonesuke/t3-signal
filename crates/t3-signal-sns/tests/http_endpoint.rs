//! Real HTTP endpoint tests on a local port (`127.0.0.1:0`) covering `REQ-SNS-01`–`REQ-SNS-05`,
//! `REQ-SNS-07`, `REQ-SNS-08`, and `REQ-SNS-09`.

mod common;

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::http::Uri;
use axum::routing::get;
use common::{
    CERT_URL, NOW_ISO, NOW_SECS, SUBSCRIBE_URL, TOPIC_A, TOPIC_B, UNSUBSCRIBED_TOPIC,
    make_notification, make_subscription_confirmation, make_unsubscribe_confirmation,
    message_to_json, now_timestamp, primary_identity, secondary_identity, sign_message,
    topic_target,
};
use t3_signal_core::{Change, MAX_MESSAGE_LEN, Source, UtcTimestamp};
use t3_signal_sns::{
    CONFIRMATION_TOKEN_TTL_SECS, DELIVERY_RESPONSE_DEADLINE, FixedClock, MAX_HTTP_BODY_BYTES,
    MAX_NOTIFICATION_PAYLOAD_BYTES, MessageAttribute, SharedTopics, SignatureVersion, SnsConfig,
    SnsError, SnsHttpClient, SnsMessage, SnsServer,
};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, mpsc, oneshot};
use url::Url;

struct MockSnsHttpClient {
    certs: HashMap<String, Vec<u8>>,
    cert_fetches: AtomicUsize,
    confirmed_urls: Mutex<Vec<String>>,
    /// Optional local HTTP server URL that receives forwarded `SubscribeURL` GET requests so the
    /// confirmation path performs real HTTP GET I/O on localhost.
    confirm_forward_base: Option<String>,
    http: reqwest::Client,
    delay: Option<Duration>,
}

impl MockSnsHttpClient {
    fn new(certs: HashMap<String, Vec<u8>>, confirm_forward_base: Option<String>) -> Self {
        Self {
            certs,
            cert_fetches: AtomicUsize::new(0),
            confirmed_urls: Mutex::new(Vec::new()),
            confirm_forward_base,
            http: reqwest::Client::new(),
            delay: None,
        }
    }

    fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }

    fn cert_fetch_count(&self) -> usize {
        self.cert_fetches.load(Ordering::SeqCst)
    }

    async fn confirmed_urls(&self) -> Vec<String> {
        self.confirmed_urls.lock().await.clone()
    }
}

impl SnsHttpClient for MockSnsHttpClient {
    fn fetch_signing_cert<'a>(
        &'a self,
        url: &'a Url,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, SnsError>> + Send + 'a>> {
        Box::pin(async move {
            self.cert_fetches.fetch_add(1, Ordering::SeqCst);
            if let Some(delay) = self.delay {
                tokio::time::sleep(delay).await;
            }
            self.certs
                .get(url.as_str())
                .cloned()
                .ok_or_else(|| SnsError::CertFetchFailed {
                    url: url.to_string(),
                    reason: "certificate not found in mock".to_string(),
                })
        })
    }

    fn confirm_subscription<'a>(
        &'a self,
        url: &'a Url,
    ) -> Pin<Box<dyn Future<Output = Result<(), SnsError>> + Send + 'a>> {
        Box::pin(async move {
            if let Some(delay) = self.delay {
                tokio::time::sleep(delay).await;
            }
            if let Some(base) = &self.confirm_forward_base {
                let mut target = format!("{base}{}", url.path());
                if let Some(query) = url.query() {
                    target.push('?');
                    target.push_str(query);
                }
                let resp = self.http.get(&target).send().await.map_err(|err| {
                    SnsError::ConfirmationFailed {
                        url: url.to_string(),
                        reason: err.to_string(),
                    }
                })?;
                if !resp.status().is_success() {
                    return Err(SnsError::ConfirmationFailed {
                        url: url.to_string(),
                        reason: format!("confirmation server returned {}", resp.status().as_u16()),
                    });
                }
            }
            self.confirmed_urls.lock().await.push(url.to_string());
            Ok(())
        })
    }
}

struct TestHarness {
    endpoint_url: String,
    topics: SharedTopics,
    mock_client: Arc<MockSnsHttpClient>,
    http: reqwest::Client,
    changes: mpsc::Receiver<Change>,
    local_confirm_hits: Arc<Mutex<Vec<String>>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    confirm_shutdown_tx: Option<oneshot::Sender<()>>,
}

impl TestHarness {
    async fn start(
        initial_topics: &[&str],
        config: SnsConfig,
        clock_time: UtcTimestamp,
        outbound_delay: Option<Duration>,
    ) -> Self {
        Self::start_with_capacity(initial_topics, config, clock_time, outbound_delay, 32).await
    }

    async fn start_with_capacity(
        initial_topics: &[&str],
        config: SnsConfig,
        clock_time: UtcTimestamp,
        outbound_delay: Option<Duration>,
        channel_capacity: usize,
    ) -> Self {
        // Local HTTP server acting as the remote SubscribeURL confirmation target.
        let local_confirm_hits = Arc::new(Mutex::new(Vec::<String>::new()));
        let confirm_router = Router::new()
            .fallback(get(
                |State(hits): State<Arc<Mutex<Vec<String>>>>, uri: Uri| async move {
                    hits.lock().await.push(uri.to_string());
                    "<ConfirmSubscriptionResponse/>"
                },
            ))
            .with_state(Arc::clone(&local_confirm_hits));
        let confirm_listener =
            TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
                .await
                .expect("bind local confirmation server");
        let confirm_addr = confirm_listener.local_addr().expect("confirm local addr");
        let (confirm_shutdown_tx, confirm_shutdown_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = axum::serve(confirm_listener, confirm_router)
                .with_graceful_shutdown(async move {
                    let _ = confirm_shutdown_rx.await;
                })
                .await;
        });

        let mut certs = HashMap::new();
        certs.insert(CERT_URL.to_string(), primary_identity().cert_pem.clone());
        let mut mock = MockSnsHttpClient::new(certs, Some(format!("http://{confirm_addr}")));
        if let Some(delay) = outbound_delay {
            mock = mock.with_delay(delay);
        }
        let mock_client = Arc::new(mock);

        let topics = SharedTopics::new();
        for arn in initial_topics {
            topics.insert(topic_target(arn)).await;
        }
        let (change_tx, changes) = mpsc::channel(channel_capacity);

        let server = SnsServer::bind_with_parts(
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            config,
            Arc::new(topics.clone()),
            Arc::clone(&mock_client) as Arc<dyn SnsHttpClient>,
            Arc::new(FixedClock(clock_time)),
            change_tx,
        )
        .await
        .expect("bind SNS test server");
        let endpoint_url = format!("http://{}/sns", server.local_addr());
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = server
                .serve_with_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        Self {
            endpoint_url,
            topics,
            mock_client,
            http: reqwest::Client::new(),
            changes,
            local_confirm_hits,
            shutdown_tx: Some(shutdown_tx),
            confirm_shutdown_tx: Some(confirm_shutdown_tx),
        }
    }

    async fn post_sns(&self, message: &SnsMessage) -> reqwest::Response {
        let body = message_to_json(message);
        let mut req = self
            .http
            .post(&self.endpoint_url)
            .header("content-type", "text/plain; charset=UTF-8")
            .header("x-amz-sns-message-type", message.message_type())
            .header("x-amz-sns-message-id", message.message_id())
            .header("x-amz-sns-topic-arn", message.topic_arn());
        if matches!(
            message,
            SnsMessage::Notification(_) | SnsMessage::UnsubscribeConfirmation(_)
        ) {
            req = req.header(
                "x-amz-sns-subscription-arn",
                format!("{}:sub-1", message.topic_arn()),
            );
        }
        req.body(body).send().await.expect("send HTTP POST")
    }

    async fn confirm_topic(&self, topic_arn: &str, message_id: &str) {
        let confirm = sign_message(
            primary_identity(),
            SignatureVersion::V2,
            make_subscription_confirmation(topic_arn, message_id, NOW_ISO, SUBSCRIBE_URL),
        );
        let resp = self.post_sns(&confirm).await;
        assert_eq!(resp.status().as_u16(), 200);
    }
}

impl Drop for TestHarness {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(tx) = self.confirm_shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

#[tokio::test]
async fn req_sns_01_endpoint_verifies_signature_and_rejects_untrusted_cert_host() {
    let mut harness = TestHarness::start(&[TOPIC_A], SnsConfig::new(), now_timestamp(), None).await;

    // 1. Untrusted SigningCertURL host is rejected with 4xx BEFORE fetching any certificate.
    let mut evil_host = make_subscription_confirmation(TOPIC_A, "sub-evil", NOW_ISO, SUBSCRIBE_URL);
    if let SnsMessage::SubscriptionConfirmation(ref mut m) = evil_host {
        m.signing_cert_url = "https://evil.example.com/SimpleNotificationService-fake.pem".into();
    }
    let evil_host = sign_message(primary_identity(), SignatureVersion::V2, evil_host);
    let resp = harness.post_sns(&evil_host).await;
    assert_eq!(resp.status().as_u16(), 403);
    assert_eq!(harness.mock_client.cert_fetch_count(), 0);

    // 2. Non-HTTPS SigningCertURL on an Amazon host is also rejected without fetching.
    let mut plain_http =
        make_subscription_confirmation(TOPIC_A, "sub-http", NOW_ISO, SUBSCRIBE_URL);
    if let SnsMessage::SubscriptionConfirmation(ref mut m) = plain_http {
        m.signing_cert_url =
            "http://sns.us-east-1.amazonaws.com/SimpleNotificationService-test-key.pem".into();
    }
    let plain_http = sign_message(primary_identity(), SignatureVersion::V2, plain_http);
    let resp = harness.post_sns(&plain_http).await;
    assert_eq!(resp.status().as_u16(), 403);
    assert_eq!(harness.mock_client.cert_fetch_count(), 0);

    // 3. Valid Amazon SNS host but signed with the wrong private key -> 403.
    let wrong_key = sign_message(
        secondary_identity(),
        SignatureVersion::V2,
        make_subscription_confirmation(TOPIC_A, "sub-wrong-key", NOW_ISO, SUBSCRIBE_URL),
    );
    let resp = harness.post_sns(&wrong_key).await;
    assert_eq!(resp.status().as_u16(), 403);
    assert_eq!(harness.mock_client.cert_fetch_count(), 1);

    // 4. Adapter keeps running and accepts valid SignatureVersion 1 (SHA1withRSA) and 2 (SHA256withRSA).
    let confirm_v1 = sign_message(
        primary_identity(),
        SignatureVersion::V1,
        make_subscription_confirmation(TOPIC_A, "sub-v1", NOW_ISO, SUBSCRIBE_URL),
    );
    assert_eq!(harness.post_sns(&confirm_v1).await.status().as_u16(), 200);

    let notif_v1 = sign_message(
        primary_identity(),
        SignatureVersion::V1,
        make_notification(
            TOPIC_A,
            "notif-v1",
            Some("V1 alert"),
            "body",
            BTreeMap::new(),
        ),
    );
    assert_eq!(harness.post_sns(&notif_v1).await.status().as_u16(), 200);

    let notif_v2 = sign_message(
        primary_identity(),
        SignatureVersion::V2,
        make_notification(
            TOPIC_A,
            "notif-v2",
            Some("V2 alert"),
            "body",
            BTreeMap::new(),
        ),
    );
    assert_eq!(harness.post_sns(&notif_v2).await.status().as_u16(), 200);

    let c1 = harness.changes.recv().await.expect("v1 change");
    let c2 = harness.changes.recv().await.expect("v2 change");
    assert_eq!(c1.summary, "V1 alert");
    assert_eq!(c2.summary, "V2 alert");
    // Certificate was cached after the first fetch.
    assert_eq!(harness.mock_client.cert_fetch_count(), 1);
}

#[tokio::test]
async fn req_sns_02_endpoint_rejects_unsubscribed_topic_arn() {
    let mut harness = TestHarness::start(&[TOPIC_A], SnsConfig::new(), now_timestamp(), None).await;

    // Unsubscribed topic is rejected for both SubscriptionConfirmation and Notification.
    let unsub_confirm = sign_message(
        primary_identity(),
        SignatureVersion::V2,
        make_subscription_confirmation(UNSUBSCRIBED_TOPIC, "sub-other", NOW_ISO, SUBSCRIBE_URL),
    );
    assert_eq!(
        harness.post_sns(&unsub_confirm).await.status().as_u16(),
        403
    );
    assert!(harness.mock_client.confirmed_urls().await.is_empty());

    let unsub_notif = sign_message(
        primary_identity(),
        SignatureVersion::V2,
        make_notification(
            UNSUBSCRIBED_TOPIC,
            "notif-other",
            Some("Ignored"),
            "body",
            BTreeMap::new(),
        ),
    );
    assert_eq!(harness.post_sns(&unsub_notif).await.status().as_u16(), 403);

    // Confirm and accept for TOPIC_A, then remove TOPIC_A dynamically: subsequent notifications fail.
    harness.confirm_topic(TOPIC_A, "sub-a").await;
    let ok_notif = sign_message(
        primary_identity(),
        SignatureVersion::V2,
        make_notification(
            TOPIC_A,
            "notif-a-1",
            Some("Subscribed"),
            "body",
            BTreeMap::new(),
        ),
    );
    assert_eq!(harness.post_sns(&ok_notif).await.status().as_u16(), 200);
    assert!(harness.changes.recv().await.is_some());

    harness.topics.remove(&topic_target(TOPIC_A)).await;
    let after_removal = sign_message(
        primary_identity(),
        SignatureVersion::V2,
        make_notification(
            TOPIC_A,
            "notif-a-2",
            Some("Unsubscribed"),
            "body",
            BTreeMap::new(),
        ),
    );
    assert_eq!(
        harness.post_sns(&after_removal).await.status().as_u16(),
        403
    );
    assert!(harness.changes.try_recv().is_err());
}

#[tokio::test]
async fn req_sns_03_endpoint_confirms_subscription_via_subscribe_url_before_accepting_notification()
{
    let mut harness =
        TestHarness::start(&[TOPIC_A, TOPIC_B], SnsConfig::new(), now_timestamp(), None).await;

    // SubscriptionConfirmation with an untrusted SubscribeURL is rejected without fetching.
    let bad_subscribe_url = sign_message(
        primary_identity(),
        SignatureVersion::V2,
        make_subscription_confirmation(
            TOPIC_A,
            "sub-bad-url",
            NOW_ISO,
            "https://evil.example.com/?Action=ConfirmSubscription",
        ),
    );
    assert_eq!(
        harness.post_sns(&bad_subscribe_url).await.status().as_u16(),
        403
    );
    assert!(harness.mock_client.confirmed_urls().await.is_empty());

    // SubscriptionConfirmation fetches SubscribeURL over HTTP GET so Amazon SNS confirms the
    // subscription before delivering Notifications.
    harness.confirm_topic(TOPIC_A, "sub-a").await;
    assert_eq!(
        harness.mock_client.confirmed_urls().await,
        vec![SUBSCRIBE_URL]
    );
    assert_eq!(harness.local_confirm_hits.lock().await.len(), 1);

    // Subsequent signed Notification for TOPIC_A is accepted and becomes a pure-core Change.
    let notif = sign_message(
        primary_identity(),
        SignatureVersion::V2,
        make_notification(
            TOPIC_A,
            "msg-after-confirm",
            Some("Confirmed alert"),
            "body",
            BTreeMap::new(),
        ),
    );
    assert_eq!(harness.post_sns(&notif).await.status().as_u16(), 200);
    let change = harness.changes.recv().await.expect("accepted change");
    assert_eq!(change.source, Source::AwsSns);
    assert_eq!(change.target, topic_target(TOPIC_A));
    assert_eq!(change.summary, "Confirmed alert");
    assert_eq!(change.link, None);
    assert_eq!(change.noticed_at, now_timestamp());

    // UnsubscribeConfirmation is acknowledged with 200 OK without fetching SubscribeURL (does
    // not re-subscribe).
    let unsub = sign_message(
        primary_identity(),
        SignatureVersion::V2,
        make_unsubscribe_confirmation(TOPIC_A, "unsub-a", NOW_ISO),
    );
    assert_eq!(harness.post_sns(&unsub).await.status().as_u16(), 200);
    assert_eq!(harness.mock_client.confirmed_urls().await.len(), 1);
}

#[tokio::test]
async fn req_sns_03_endpoint_accepts_signed_notification_after_restart_without_reconfirmation() {
    // Regression test: a freshly started server (e.g. after daemon restart or out-of-band
    // manual confirmation) has not seen a SubscriptionConfirmation in this process, yet must
    // accept a validly signed Notification for a subscribed topic rather than permanently
    // rejecting it with 403.
    let mut harness = TestHarness::start(&[TOPIC_B], SnsConfig::new(), now_timestamp(), None).await;

    let notif = sign_message(
        primary_identity(),
        SignatureVersion::V2,
        make_notification(
            TOPIC_B,
            "msg-post-restart",
            Some("After restart"),
            "body",
            BTreeMap::new(),
        ),
    );
    assert_eq!(harness.post_sns(&notif).await.status().as_u16(), 200);
    assert!(harness.mock_client.confirmed_urls().await.is_empty());

    let change = harness
        .changes
        .recv()
        .await
        .expect("change accepted after restart");
    assert_eq!(change.source, Source::AwsSns);
    assert_eq!(change.target, topic_target(TOPIC_B));
    assert_eq!(change.summary, "After restart");
    assert_eq!(change.link, None);
    assert_eq!(change.noticed_at, now_timestamp());
}

#[tokio::test]
async fn req_sns_04_endpoint_answers_every_delivery_with_200_to_4xx_within_15_seconds() {
    // 1. Various invalid deliveries all return 4xx promptly and keep the endpoint healthy.
    let harness = TestHarness::start(&[TOPIC_A], SnsConfig::new(), now_timestamp(), None).await;

    let start = Instant::now();
    let get_resp = harness
        .http
        .get(&harness.endpoint_url)
        .send()
        .await
        .expect("send GET");
    assert_eq!(get_resp.status().as_u16(), 405);

    let bad_json = harness
        .http
        .post(&harness.endpoint_url)
        .header("content-type", "text/plain; charset=UTF-8")
        .body("{not json")
        .send()
        .await
        .expect("send malformed JSON");
    assert_eq!(bad_json.status().as_u16(), 400);

    let unknown_type = harness
        .http
        .post(&harness.endpoint_url)
        .body(r#"{"Type":"SomethingElse"}"#)
        .send()
        .await
        .expect("send unknown type");
    assert_eq!(unknown_type.status().as_u16(), 400);

    // Header mismatch -> 400.
    let valid_confirm = sign_message(
        primary_identity(),
        SignatureVersion::V2,
        make_subscription_confirmation(TOPIC_A, "sub-hdr", NOW_ISO, SUBSCRIBE_URL),
    );
    let header_mismatch = harness
        .http
        .post(&harness.endpoint_url)
        .header("x-amz-sns-message-type", "Notification")
        .body(message_to_json(&valid_confirm))
        .send()
        .await
        .expect("send mismatched header");
    assert_eq!(header_mismatch.status().as_u16(), 400);
    assert!(start.elapsed() < DELIVERY_RESPONSE_DEADLINE);

    // 2. Slow upstream fetch hits the configured response deadline and answers 408 (4xx) within
    //    the 15-second SNS deadline.
    let fast_timeout_config = SnsConfig::new()
        .with_response_timeout(Duration::from_millis(120))
        .expect("valid response timeout");
    let slow_harness = TestHarness::start(
        &[TOPIC_A],
        fast_timeout_config,
        now_timestamp(),
        Some(Duration::from_secs(2)),
    )
    .await;

    let timeout_start = Instant::now();
    let resp = slow_harness.post_sns(&valid_confirm).await;
    let elapsed = timeout_start.elapsed();
    let status = resp.status().as_u16();
    assert_eq!(status, 408);
    assert!((200..500).contains(&status));
    assert!(elapsed < DELIVERY_RESPONSE_DEADLINE);
    assert!(elapsed < Duration::from_secs(1));
}

#[tokio::test]
async fn req_sns_05_endpoint_deduplicates_notification_by_message_id() {
    let mut harness = TestHarness::start(&[TOPIC_A], SnsConfig::new(), now_timestamp(), None).await;
    harness.confirm_topic(TOPIC_A, "sub-dedup").await;

    let notif = sign_message(
        primary_identity(),
        SignatureVersion::V2,
        make_notification(
            TOPIC_A,
            "same-message-id",
            Some("Build failed"),
            "details",
            BTreeMap::new(),
        ),
    );
    assert_eq!(harness.post_sns(&notif).await.status().as_u16(), 200);
    // Retry with identical MessageId returns 200 OK but emits no second Change.
    assert_eq!(harness.post_sns(&notif).await.status().as_u16(), 200);

    let first = harness.changes.recv().await.expect("first change");
    assert_eq!(first.summary, "Build failed");
    assert!(harness.changes.try_recv().is_err());

    // A distinct MessageId is processed normally.
    let notif2 = sign_message(
        primary_identity(),
        SignatureVersion::V2,
        make_notification(
            TOPIC_A,
            "new-message-id",
            Some("Build recovered"),
            "details",
            BTreeMap::new(),
        ),
    );
    assert_eq!(harness.post_sns(&notif2).await.status().as_u16(), 200);
    let second = harness.changes.recv().await.expect("second change");
    assert_eq!(second.summary, "Build recovered");
}

#[tokio::test]
async fn req_sns_05_endpoint_concurrent_duplicates_under_backpressure_get_200_and_one_change() {
    // One-slot channel with daemon defaults: fill it with a different notification so that
    // both copies of the retried notification must wait for capacity.
    let mut harness = TestHarness::start_with_capacity(
        &[TOPIC_A],
        SnsConfig::default(),
        now_timestamp(),
        None,
        1,
    )
    .await;
    harness.confirm_topic(TOPIC_A, "sub-backpressure").await;

    let make = |id: &str, subject: &str| {
        sign_message(
            primary_identity(),
            SignatureVersion::V2,
            make_notification(TOPIC_A, id, Some(subject), "details", BTreeMap::new()),
        )
    };
    let filler = make("filler-id", "Filler");
    let dup = make("backpressure-id", "Backpressure");
    assert_eq!(harness.post_sns(&filler).await.status().as_u16(), 200);

    let mut changes = std::mem::replace(&mut harness.changes, mpsc::channel(1).1);
    let drain = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let first = changes.recv().await.expect("filler change");
        assert_eq!(first.summary, "Filler");
    };
    let (r1, r2, ()) = tokio::join!(harness.post_sns(&dup), harness.post_sns(&dup), drain);
    assert_eq!(r1.status().as_u16(), 200);
    assert_eq!(r2.status().as_u16(), 200);

    let change = changes.recv().await.expect("one change");
    assert_eq!(change.summary, "Backpressure");
    assert!(changes.try_recv().is_err());
}

#[tokio::test]
async fn req_sns_07_endpoint_rejects_expired_confirmation_token_over_two_days() {
    // Clock is two days + 1 second after NOW_ISO.
    let expired_now = UtcTimestamp::from_unix_seconds(NOW_SECS + CONFIRMATION_TOKEN_TTL_SECS + 1);
    let harness = TestHarness::start(&[TOPIC_A], SnsConfig::new(), expired_now, None).await;

    let stale_confirm = sign_message(
        primary_identity(),
        SignatureVersion::V2,
        make_subscription_confirmation(TOPIC_A, "sub-expired", NOW_ISO, SUBSCRIBE_URL),
    );
    assert_eq!(
        harness.post_sns(&stale_confirm).await.status().as_u16(),
        400
    );
    assert!(harness.mock_client.confirmed_urls().await.is_empty());

    // A fresh confirmation at the two-day boundary is accepted.
    let boundary_now = UtcTimestamp::from_unix_seconds(NOW_SECS + CONFIRMATION_TOKEN_TTL_SECS);
    let boundary_harness =
        TestHarness::start(&[TOPIC_A], SnsConfig::new(), boundary_now, None).await;
    assert_eq!(
        boundary_harness
            .post_sns(&stale_confirm)
            .await
            .status()
            .as_u16(),
        200
    );
    assert_eq!(
        boundary_harness.mock_client.confirmed_urls().await,
        vec![SUBSCRIBE_URL]
    );
}

#[tokio::test]
async fn req_sns_08_endpoint_does_not_stall_or_expect_redelivery_after_failed_delivery() {
    let mut harness = TestHarness::start(&[TOPIC_A], SnsConfig::new(), now_timestamp(), None).await;
    harness.confirm_topic(TOPIC_A, "sub-08").await;

    // A failed delivery (e.g., invalid signature) never arrives again; the next independent
    // notification is processed immediately without waiting on the failed one.
    let failed = sign_message(
        secondary_identity(),
        SignatureVersion::V2,
        make_notification(
            TOPIC_A,
            "failed-msg-1",
            Some("Never redelivered"),
            "body",
            BTreeMap::new(),
        ),
    );
    assert_eq!(harness.post_sns(&failed).await.status().as_u16(), 403);

    let next = sign_message(
        primary_identity(),
        SignatureVersion::V2,
        make_notification(
            TOPIC_A,
            "independent-msg-2",
            Some("Independent change"),
            "body",
            BTreeMap::new(),
        ),
    );
    assert_eq!(harness.post_sns(&next).await.status().as_u16(), 200);
    let change = harness.changes.recv().await.expect("independent change");
    assert_eq!(change.summary, "Independent change");
}

#[tokio::test]
async fn req_sns_09_endpoint_accepts_256_kib_message_and_message_attributes() {
    let mut harness = TestHarness::start(&[TOPIC_A], SnsConfig::new(), now_timestamp(), None).await;
    harness.confirm_topic(TOPIC_A, "sub-256k").await;

    // Build a Notification whose Message + MessageAttributes equal exactly 256 KiB (262,144 bytes),
    // including JSON-escaped characters (`"`, `\n`, `\\`) so the wire JSON exceeds 256 KiB.
    let mut attrs = BTreeMap::new();
    let attr_key = "payload-kind".to_string();
    let attr = MessageAttribute {
        data_type: "String".to_string(),
        value: "large-event-256kib".to_string(),
    };
    let attr_bytes = attr_key.len() + attr.data_type.len() + attr.value.len();
    attrs.insert(attr_key, attr);

    let target_msg_bytes = MAX_NOTIFICATION_PAYLOAD_BYTES - attr_bytes;
    let prefix = "first line \"quoted\" \\ ok\n";
    let mut body = String::with_capacity(target_msg_bytes);
    body.push_str(prefix);
    while body.len() + 2 <= target_msg_bytes {
        body.push_str("a\"");
    }
    while body.len() < target_msg_bytes {
        body.push('a');
    }
    assert_eq!(body.len() + attr_bytes, MAX_NOTIFICATION_PAYLOAD_BYTES);

    let big_notif = sign_message(
        primary_identity(),
        SignatureVersion::V2,
        make_notification(TOPIC_A, "msg-256kib", None, &body, attrs),
    );
    let wire_json = message_to_json(&big_notif);
    assert!(wire_json.len() > MAX_NOTIFICATION_PAYLOAD_BYTES);

    let resp = harness.post_sns(&big_notif).await;
    assert_eq!(resp.status().as_u16(), 200);

    let change = harness.changes.recv().await.expect("256 KiB change");
    assert_eq!(change.source, Source::AwsSns);
    assert_eq!(change.target, topic_target(TOPIC_A));
    assert_eq!(change.summary, "first line \"quoted\" \\ ok");
    assert_eq!(change.link, None);
    let rendered = change.notification().render();
    let utf16_len: usize = rendered.chars().map(char::len_utf16).sum();
    assert!(utf16_len <= MAX_MESSAGE_LEN);

    // An oversized body (> MAX_HTTP_BODY_BYTES) is rejected with 413 Payload Too Large and the
    // adapter continues serving afterwards.
    let oversized = vec![b'x'; MAX_HTTP_BODY_BYTES + 1];
    let resp = harness
        .http
        .post(&harness.endpoint_url)
        .body(oversized)
        .send()
        .await
        .expect("send oversized body");
    assert_eq!(resp.status().as_u16(), 413);

    let followup = sign_message(
        primary_identity(),
        SignatureVersion::V2,
        make_notification(
            TOPIC_A,
            "msg-after-413",
            Some("Still alive"),
            "ok",
            BTreeMap::new(),
        ),
    );
    assert_eq!(harness.post_sns(&followup).await.status().as_u16(), 200);
    let change2 = harness.changes.recv().await.expect("followup change");
    assert_eq!(change2.summary, "Still alive");
}
