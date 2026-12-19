//! Serial long polling keeps only one receipt and one visibility deadline in flight.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use t3_signal_core::{Change, Target, UtcTimestamp};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, timeout_at};

use crate::client::{ReqwestSnsClient, SnsHttpClient};
use crate::detect::{
    NotificationOutcome, SnsState, check_confirmation_freshness, check_topic_subscribed,
    validate_signing_cert_url, validate_subscribe_url, verify_signature_with_pem,
};
use crate::sqs::{MAX_BODY, Queue, VISIBILITY};
use crate::{ConfigError, QueueError, SnsConfig, SnsError, SnsMessage};

/// Supplies the current receipt time in UTC to the I/O adapter.
pub trait Clock: Send + Sync {
    /// Returns the current UTC timestamp.
    fn now(&self) -> UtcTimestamp;
}

/// System-clock implementation backed by [`SystemTime::now`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> UtcTimestamp {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        UtcTimestamp::from_unix_seconds(secs)
    }
}

/// Fixed-time clock for deterministic tests.
#[derive(Debug, Clone, Copy)]
pub struct FixedClock(pub UtcTimestamp);

impl Clock for FixedClock {
    fn now(&self) -> UtcTimestamp {
        self.0
    }
}

/// Supplies the current set of subscribed `aws-sns` topic ARNs (`REQ-SNS-02`).
pub trait TopicProvider: Send + Sync {
    /// Returns a snapshot of the currently subscribed `aws-sns` topics.
    fn subscribed_topics(&self) -> Pin<Box<dyn Future<Output = BTreeSet<Target>> + Send + '_>>;
}

impl TopicProvider for BTreeSet<Target> {
    fn subscribed_topics(&self) -> Pin<Box<dyn Future<Output = BTreeSet<Target>> + Send + '_>> {
        let snapshot = self.clone();
        Box::pin(async move { snapshot })
    }
}

struct CertCache {
    capacity: usize,
    entries: HashMap<String, Vec<u8>>,
    order: VecDeque<String>,
}

impl CertCache {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get(&self, url: &str) -> Option<Vec<u8>> {
        self.entries.get(url).cloned()
    }

    fn insert(&mut self, url: String, pem: Vec<u8>) {
        if self.capacity == 0 {
            return;
        }
        if let Some(existing) = self.entries.get_mut(&url) {
            *existing = pem;
            return;
        }
        if self.entries.len() >= self.capacity
            && let Some(oldest) = self.order.pop_front()
        {
            self.entries.remove(&oldest);
        }
        self.order.push_back(url.clone());
        self.entries.insert(url, pem);
    }
}

pub struct SnsAdapter {
    queue: Queue,
    topics: Arc<dyn TopicProvider>,
    http_client: Arc<dyn SnsHttpClient>,
    clock: Arc<dyn Clock>,
    cert_cache: CertCache,
    sns_state: SnsState,
    // SQS IDs cover confirmations and rejections too. Distinct SQS messages
    // may still carry the same SNS MessageId, checked separately in SnsState.
    processed: BTreeSet<String>,
    changes: mpsc::Sender<Change>,
}

impl SnsAdapter {
    pub fn from_env(
        topics: Arc<dyn TopicProvider>,
        changes: mpsc::Sender<Change>,
    ) -> Result<Self, ConfigError> {
        Self::with_parts(
            SnsConfig::from_env()?,
            reqwest::Client::builder(),
            topics,
            Arc::new(ReqwestSnsClient::new(Duration::from_secs(10))?),
            Arc::new(SystemClock),
            changes,
        )
    }

    pub fn with_parts(
        config: SnsConfig,
        builder: reqwest::ClientBuilder,
        topics: Arc<dyn TopicProvider>,
        http_client: Arc<dyn SnsHttpClient>,
        clock: Arc<dyn Clock>,
        changes: mpsc::Sender<Change>,
    ) -> Result<Self, ConfigError> {
        Ok(Self {
            queue: Queue::new(config, builder)?,
            topics,
            http_client,
            clock,
            changes,
            cert_cache: CertCache::new(64),
            sns_state: SnsState::new(),
            processed: BTreeSet::new(),
        })
    }

    pub async fn run(mut self) {
        while !self.changes.is_closed() {
            if self.poll_once().await.is_err() {
                // A failed poll or acknowledgement must not spin or stop the source.
                sleep(Duration::from_secs(1)).await;
            }
        }
    }

    pub async fn poll_once(&mut self) -> Result<(), QueueError> {
        // Start before the long poll, so even a slow response spends our budget.
        let deadline = Instant::now() + VISIBILITY;
        let Some(receipt) = self.queue.receive(self.clock.now()).await? else {
            return Ok(());
        };
        let received_at = self.clock.now();
        if !self.processed.contains(&receipt.message_id) {
            // Leave time for the 10-second delete and a safety margin.
            let outcome = timeout_at(
                deadline - Duration::from_secs(20),
                self.process(&receipt.body, received_at),
            )
            .await
            .map_err(|_| QueueError::Timeout)?;
            match outcome {
                // No decision was made. Leave this receipt for redelivery.
                Err(
                    err @ (SnsError::ChangeSinkClosed
                    | SnsError::TemporarilyUnavailable(_)
                    | SnsError::CertFetchFailed { .. }
                    | SnsError::ConfirmationFailed { .. }),
                ) => return Err(QueueError::Incomplete(err)),
                // Both definitive rejections and successful deliveries are final.
                Ok(()) | Err(_) => {
                    self.processed.insert(receipt.message_id);
                }
            }
        }
        // Never reuse a handle after a failed delete. A subsequent receipt
        // skips processing and carries the only handle we should then use.
        if Instant::now() >= deadline - Duration::from_secs(10) {
            return Err(QueueError::Timeout);
        }
        self.queue
            .delete(&receipt.receipt_handle, self.clock.now())
            .await
    }

    async fn process(&mut self, body: &str, received_at: UtcTimestamp) -> Result<(), SnsError> {
        if body.len() > MAX_BODY {
            return Err(SnsError::BodyTooLarge {
                limit_bytes: MAX_BODY,
            });
        }
        let message = SnsMessage::from_json_bytes(body.as_bytes())?;
        let cert_url = validate_signing_cert_url(message.signing_cert_url())?;
        let topics = self.topics.subscribed_topics().await;
        check_topic_subscribed(message.topic_arn(), &topics)?;

        let pem = match self.cert_cache.get(cert_url.as_str()) {
            Some(pem) => pem,
            None => {
                let pem = self.http_client.fetch_signing_cert(&cert_url).await?;
                self.cert_cache.insert(cert_url.to_string(), pem.clone());
                pem
            }
        };
        verify_signature_with_pem(&message, &pem, received_at)?;

        match message {
            SnsMessage::SubscriptionConfirmation(confirm) => {
                let url = validate_subscribe_url(&confirm.subscribe_url)?;
                check_confirmation_freshness(&confirm.timestamp, self.clock.now())?;
                self.http_client.confirm_subscription(&url).await?;
            }
            SnsMessage::Notification(notification) => {
                if let NotificationOutcome::Accepted(change) =
                    self.sns_state
                        .check_notification(&notification, &topics, received_at)?
                {
                    self.changes
                        .send(change)
                        .await
                        .map_err(|_| SnsError::ChangeSinkClosed)?;
                    self.sns_state
                        .record_accepted_message_id(notification.message_id);
                }
            }
            SnsMessage::UnsubscribeConfirmation(_) => {}
        }
        Ok(())
    }
}
