//! Transport tests with a paused Tokio clock and real HTTPS on loopback.

#[path = "common/cert_signer.rs"]
mod cert_signer;
mod common;
#[path = "common/queue.rs"]
mod queue;

use std::collections::BTreeSet;
use std::env::VarError;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use queue::{FakeQueue, URL};
use t3_signal_core::{Change, Source};
use t3_signal_sns::{
    ConfigError, FixedClock, QUEUE_URL_ENV, QueueError, SignatureVersion, SnsAdapter, SnsConfig,
    SnsError, SnsHttpClient, SnsMessage,
};
use tokio::{
    sync::mpsc,
    time::{Instant, advance},
};
use url::Url;

#[derive(Default)]
struct Sns {
    confirmations: Mutex<Vec<String>>,
    processing: tokio::sync::Notify,
    cert_failure: Mutex<Option<SnsError>>,
}

impl t3_signal_sns::TopicProvider for Sns {
    fn subscribed_topics(
        &self,
    ) -> Pin<Box<dyn Future<Output = BTreeSet<t3_signal_core::Target>> + Send + '_>> {
        Box::pin(async {
            self.processing.notify_one();
            BTreeSet::from([topic_target(TOPIC_A)])
        })
    }
}

impl SnsHttpClient for Sns {
    fn fetch_signing_cert<'a>(
        &'a self,
        url: &'a Url,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, SnsError>> + Send + 'a>> {
        Box::pin(async move {
            assert_eq!(url.as_str(), CERT_URL);
            if let Some(err) = self.cert_failure.lock().unwrap().take() {
                return Err(err);
            }
            Ok(primary_identity().cert_pem.clone())
        })
    }

    fn confirm_subscription<'a>(
        &'a self,
        url: &'a Url,
    ) -> Pin<Box<dyn Future<Output = Result<(), SnsError>> + Send + 'a>> {
        Box::pin(async move {
            self.confirmations.lock().unwrap().push(url.to_string());
            Ok(())
        })
    }
}

fn settings(key: &str) -> Result<String, VarError> {
    match key {
        QUEUE_URL_ENV => Ok(URL.into()),
        "AWS_ACCESS_KEY_ID" => Ok("test".into()),
        "AWS_SECRET_ACCESS_KEY" => Ok("secret".into()),
        "AWS_SESSION_TOKEN" => Ok("session".into()),
        "AWS_DEFAULT_REGION" => Ok("us-east-1".into()),
        _ => Err(VarError::NotPresent),
    }
}

#[test]
fn incomplete_settings_and_insecure_queue_urls_disable_sns() {
    for key in [
        QUEUE_URL_ENV,
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_DEFAULT_REGION",
    ] {
        for value in [Err(VarError::NotPresent), Ok("  ".into())] {
            let config = SnsConfig::from_lookup(|name| {
                if name == key {
                    value.clone()
                } else {
                    settings(name)
                }
            });
            assert!(matches!(config, Err(ConfigError::Missing(missing)) if missing == key));
        }
    }
    assert!(matches!(
        SnsConfig::from_lookup(|name| if name == QUEUE_URL_ENV {
            Ok(URL.replace("https:", "http:"))
        } else {
            settings(name)
        }),
        Err(ConfigError::Invalid(QUEUE_URL_ENV))
    ));
}

fn signed(message: SnsMessage) -> String {
    message_to_json(&sign_message(
        primary_identity(),
        SignatureVersion::V2,
        message,
    ))
}

fn notification(id: &str) -> String {
    signed(make_notification(
        TOPIC_A,
        id,
        None,
        "alert\nmore",
        Default::default(),
    ))
}

struct Fixture {
    adapter: SnsAdapter,
    queue: FakeQueue,
    changes: mpsc::Receiver<Change>,
    sns: Arc<Sns>,
    _freeze: std::sync::mpsc::Sender<()>,
}

impl Fixture {
    async fn new() -> Self {
        Self::configured(SnsConfig::from_lookup(settings).unwrap()).await
    }

    async fn configured(config: SnsConfig) -> Self {
        let queue = FakeQueue::start().await;
        // Prevent Tokio from advancing to a request timeout while the OS
        // schedules loopback I/O. Dropping the fixture releases the worker.
        let (freeze, release) = std::sync::mpsc::channel();
        tokio::task::spawn_blocking(move || release.recv_timeout(Duration::from_secs(15)));
        let sns = Arc::new(Sns::default());
        let (tx, changes) = mpsc::channel(1);
        let adapter = SnsAdapter::with_parts(
            config,
            queue::client(queue.addr, queue.cert),
            sns.clone(),
            sns.clone(),
            Arc::new(FixedClock(now_timestamp())),
            tx,
        )
        .unwrap();
        Self {
            adapter,
            queue,
            changes,
            sns,
            _freeze: freeze,
        }
    }

    async fn deliver(&mut self, id: &str, handle: &str, body: &str) {
        let (result, ()) = tokio::join!(self.adapter.poll_once(), async {
            self.queue.receive().await.deliver(id, handle, body);
            self.queue.delete(handle).await.reply(200, "");
        });
        result.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn req_sqs_01_req_sqs_02_req_sqs_07_req_sns_08_long_poll_continues_after_empty_queue() {
    let mut f = Fixture::new().await;
    // The queue policy and SNS retry policy are external. No delivery for
    // a denied or exhausted topic is assumed, even on a later poll.
    for empty in ["{}", r#"{"Messages":[]}"#] {
        let (result, ()) = tokio::join!(f.adapter.poll_once(), async {
            let request = f.queue.receive().await;
            assert_eq!(request.body["WaitTimeSeconds"], 20);
            assert_eq!(request.body["MaxNumberOfMessages"], 1);
            advance(Duration::from_secs(20)).await;
            request.reply(200, empty);
        });
        result.unwrap();
        assert!(f.changes.is_empty());
    }
    f.deliver("queue-1", "latest", &notification("first")).await;
    assert_eq!(f.changes.try_recv().unwrap().summary, "alert");
}

#[tokio::test(start_paused = true)]
async fn req_sqs_03_delete_after_processing_before_visibility_timeout_including_rejections() {
    let mut f = Fixture::new().await;
    let body = notification("one");
    let (result, ()) = tokio::join!(f.adapter.poll_once(), async {
        let request = f.queue.receive().await;
        let visibility = request.body["VisibilityTimeout"].as_u64().unwrap();
        let start = Instant::now();
        request.deliver("queue-1", "fresh", &body);
        let delete = f.queue.delete("fresh").await;
        assert!(start.elapsed() < Duration::from_secs(visibility));
        let change = f.changes.try_recv().unwrap();
        assert_eq!(change.source, Source::AwsSns);
        assert_eq!(change.target, topic_target(TOPIC_A));
        assert_eq!(change.noticed_at, now_timestamp());
        assert_eq!(change.link, None);
        delete.reply(200, "");
    });
    result.unwrap();
    f.deliver("queue-2", "bad", "not an envelope").await;
    assert!(f.changes.is_empty());
}

#[tokio::test(start_paused = true)]
async fn req_sqs_04_req_sqs_05_failed_delete_and_post_delete_copies_use_new_handles() {
    let mut f = Fixture::new().await;
    let body = notification("one");
    let (result, visibility) = tokio::join!(f.adapter.poll_once(), async {
        let request = f.queue.receive().await;
        let visibility = request.body["VisibilityTimeout"].as_u64().unwrap();
        request.deliver("same", "old", &body);
        f.queue
            .delete("old")
            .await
            .reply(400, "ReceiptHandleIsInvalid");
        visibility
    });
    assert!(matches!(result, Err(QueueError::Status(_))));
    assert!(f.changes.try_recv().is_ok());
    advance(Duration::from_secs(visibility)).await;
    f.deliver("same", "new", &body).await;
    f.deliver("same", "after-delete", &body).await;
    assert!(f.changes.is_empty());
}

#[tokio::test(start_paused = true)]
async fn req_sqs_04_unfinished_processing_leaves_receipt_for_redelivery() {
    let mut f = Fixture::new().await;
    f.deliver("one", "first", &notification("first")).await;
    f.sns.processing.notified().await;
    let body = notification("second");
    // The one-slot channel is full. A timed-out send must not commit either ID.
    let (result, ()) = tokio::join!(f.adapter.poll_once(), async {
        f.queue.receive().await.deliver("two", "blocked", &body);
        f.sns.processing.notified().await;
        advance(Duration::from_secs(70)).await;
    });
    assert!(matches!(result, Err(QueueError::Timeout)), "{result:?}");
    f.changes.try_recv().unwrap();
    advance(Duration::from_secs(20)).await;
    f.deliver("two", "again", &body).await;
    assert!(f.changes.try_recv().is_ok());
}

#[tokio::test(start_paused = true)]
async fn req_sqs_06_req_sns_09_accept_one_mib_envelope() {
    let mut f = Fixture::new().await;
    let envelope = |text: &str| {
        signed(make_notification(
            TOPIC_A,
            "large",
            None,
            text,
            Default::default(),
        ))
    };
    let size = 1_048_576 - envelope("").len();
    let body = envelope(&"x".repeat(size));
    assert_eq!(body.len(), 1_048_576);
    f.deliver("large", "handle", &body).await;
    assert_eq!(f.changes.try_recv().unwrap().summary.len(), size);
}

#[tokio::test(start_paused = true)]
async fn req_sqs_08_req_sns_06_signed_https_receive_and_delete() {
    // Independent HMAC-SHA256 vectors for the exact JSON requests, including
    // the temporary credentials case and AWS_REGION precedence.
    for (token, receive, delete) in [
        (
            true,
            "192a4217af6997fc79da7e59eaacc9f88056f9609582b1ba1f09c6c45bf92e08",
            "c462647ff09f44e57c83b1cffb03908276043dd958529e3bda0abbf150686b5c",
        ),
        (
            false,
            "73a24eb830b0892a4afc6cd83222b9431cb768c9a3139f6caa4822b8a3b330c3",
            "36caeef653cb277ea8aba59ce4f70332312ce9de27b43022797b927effebb9da",
        ),
    ] {
        let config = SnsConfig::from_lookup(|key| match key {
            "AWS_SESSION_TOKEN" if !token => Err(VarError::NotPresent),
            "AWS_REGION" if !token => Ok("us-east-1".into()),
            "AWS_DEFAULT_REGION" if !token => Ok("us-west-2".into()),
            _ => settings(key),
        })
        .unwrap();
        let mut f = Fixture::configured(config).await;
        let check = |call: &queue::Call, signature: &str| {
            assert_eq!(call.headers["x-amz-date"], "20260101T000000Z");
            assert_eq!(
                call.headers
                    .get("x-amz-security-token")
                    .map(|v| v.to_str().unwrap()),
                token.then_some("session")
            );
            let extra = if token { ";x-amz-security-token" } else { "" };
            assert_eq!(
                call.headers["authorization"],
                format!(
                    "AWS4-HMAC-SHA256 Credential=test/20260101/us-east-1/sqs/aws4_request, SignedHeaders=content-type;host;x-amz-date{extra};x-amz-target, Signature={signature}"
                )
            );
        };
        let (result, ()) = tokio::join!(f.adapter.poll_once(), async {
            let request = f.queue.receive().await;
            check(&request, receive);
            request.deliver("id", "receipt-1", &notification("signed"));
            let request = f.queue.delete("receipt-1").await;
            check(&request, delete);
            request.reply(200, "");
        });
        result.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn req_sns_01_req_sns_02_req_sns_05_verify_before_accepting_and_deduplicate_across_receipts()
{
    let mut f = Fixture::new().await;
    let valid = notification("id");
    f.deliver(
        "q1",
        "bad-host",
        &valid.replace(CERT_URL, "https://example.com/key.pem"),
    )
    .await;
    f.deliver("q2", "tampered", &valid.replace("more", "modified"))
        .await;
    let other = signed(make_notification(
        TOPIC_B,
        "id",
        None,
        "other",
        Default::default(),
    ));
    f.deliver("q3", "wrong-topic", &other).await;
    assert!(f.changes.is_empty());
    f.deliver("q4", "original", &valid).await;
    assert_eq!(f.changes.try_recv().unwrap().summary, "alert");
    f.deliver("q5", "sns-retry", &valid).await;
    assert!(f.changes.is_empty());
}

#[tokio::test(start_paused = true)]
async fn req_sns_03_req_sns_07_req_sqs_05_confirm_once_only_with_a_fresh_token() {
    let mut f = Fixture::new().await;
    let confirmation = |time| {
        signed(make_subscription_confirmation(
            TOPIC_A,
            "confirm",
            time,
            SUBSCRIBE_URL,
        ))
    };
    f.deliver("expired", "old", &confirmation("2025-12-29T23:59:59Z"))
        .await;
    assert!(f.sns.confirmations.lock().unwrap().is_empty());
    let fresh = confirmation(NOW_ISO);
    f.deliver("new", "first", &fresh).await;
    f.deliver("new", "second", &fresh).await;
    assert_eq!(*f.sns.confirmations.lock().unwrap(), [SUBSCRIBE_URL]);
    assert!(f.changes.is_empty());
    f.deliver("notice", "receipt", &notification("confirmed"))
        .await;
    assert!(f.changes.try_recv().is_ok());
}

#[tokio::test(start_paused = true)]
async fn req_sqs_03_req_sqs_04_delete_permanent_rejection_and_retry_incomplete_verification() {
    let mut f = Fixture::new().await;
    let body = notification("id");
    *f.sns.cert_failure.lock().unwrap() = Some(SnsError::RequestRejected(404));
    f.deliver("bad", "missing-cert", &body).await;
    *f.sns.cert_failure.lock().unwrap() = Some(SnsError::TemporarilyUnavailable(503));
    let (result, ()) = tokio::join!(f.adapter.poll_once(), async {
        f.queue.receive().await.deliver("retry", "outage", &body);
    });
    assert!(matches!(
        result,
        Err(QueueError::Incomplete(SnsError::TemporarilyUnavailable(
            503
        )))
    ));
    assert!(f.changes.is_empty());
    advance(Duration::from_secs(90)).await;
    f.deliver("retry", "recovered", &body).await;
    assert!(f.changes.try_recv().is_ok());
}

#[tokio::test(start_paused = true)]
async fn req_sqs_01_malformed_receive_responses_do_not_stop_polling_or_trigger_delete() {
    let mut f = Fixture::new().await;
    for invalid in [
        "bad json",
        r#"{"Messages":[{"MessageId":"id","Body":"missing handle"}]}"#,
    ] {
        let (result, ()) = tokio::join!(f.adapter.poll_once(), async {
            f.queue.receive().await.reply(200, invalid);
        });
        assert!(matches!(result, Err(QueueError::InvalidResponse)));
    }
    f.deliver("id", "valid", &notification("recovered")).await;
    assert!(f.changes.try_recv().is_ok());
}
