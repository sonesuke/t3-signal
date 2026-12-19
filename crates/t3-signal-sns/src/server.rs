//! HTTP endpoint I/O adapter for Amazon SNS deliveries.
//!
//! Serves plain HTTP on the configured listen address (TLS is terminated upstream by the
//! deployment), enforces `REQ-SNS-01`–`REQ-SNS-05`, `REQ-SNS-07`, `REQ-SNS-08`, and
//! `REQ-SNS-09`, maps every invalid or failed delivery to an HTTP 4xx status via
//! [`SnsError::http_status_code`], and emits each newly accepted `Notification` as a
//! [`t3_signal_core::Change`].

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use http_body_util::BodyExt as _;
use t3_signal_core::{Change, Subscriptions, Target, UtcTimestamp};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, Notify, RwLock, mpsc};
use tokio::time::timeout;

use crate::client::{ReqwestSnsClient, SnsHttpClient};
use crate::config::{SnsConfig, listen_addr_from_env};
use crate::detect::{
    NotificationOutcome, SnsState, check_confirmation_freshness, check_topic_subscribed,
    subscribed_sns_topics, validate_signing_cert_url, validate_subscribe_url,
    verify_signature_with_pem,
};
use crate::error::{ConfigError, SnsError};
use crate::message::{SnsHeaders, SnsMessage, check_headers};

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

impl TopicProvider for Subscriptions {
    fn subscribed_topics(&self) -> Pin<Box<dyn Future<Output = BTreeSet<Target>> + Send + '_>> {
        let snapshot = subscribed_sns_topics(self);
        Box::pin(async move { snapshot })
    }
}

/// Concurrency-safe, dynamically updatable set of subscribed `aws-sns` topic ARNs.
#[derive(Debug, Clone, Default)]
pub struct SharedTopics(Arc<RwLock<BTreeSet<Target>>>);

impl SharedTopics {
    /// Creates an empty topic set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a topic set initialized from `topics`.
    #[must_use]
    pub fn from_topics(topics: BTreeSet<Target>) -> Self {
        Self(Arc::new(RwLock::new(topics)))
    }

    /// Creates a topic set initialized from the `aws-sns` records of `subscriptions`.
    #[must_use]
    pub fn from_subscriptions(subscriptions: &Subscriptions) -> Self {
        Self::from_topics(subscribed_sns_topics(subscriptions))
    }

    /// Inserts a topic ARN into the subscribed set.
    pub async fn insert(&self, topic: Target) -> bool {
        self.0.write().await.insert(topic)
    }

    /// Removes a topic ARN from the subscribed set.
    pub async fn remove(&self, topic: &Target) -> bool {
        self.0.write().await.remove(topic)
    }

    /// Replaces the entire subscribed set with `topics`.
    pub async fn replace(&self, topics: BTreeSet<Target>) {
        *self.0.write().await = topics;
    }

    /// Replaces the subscribed set from the `aws-sns` records of `subscriptions`.
    pub async fn replace_from_subscriptions(&self, subscriptions: &Subscriptions) {
        self.replace(subscribed_sns_topics(subscriptions)).await;
    }

    /// Returns a cloned snapshot of the subscribed topics.
    pub async fn snapshot(&self) -> BTreeSet<Target> {
        self.0.read().await.clone()
    }
}

impl TopicProvider for SharedTopics {
    fn subscribed_topics(&self) -> Pin<Box<dyn Future<Output = BTreeSet<Target>> + Send + '_>> {
        Box::pin(async move { self.snapshot().await })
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

struct AppState {
    config: SnsConfig,
    topics: Arc<dyn TopicProvider>,
    http_client: Arc<dyn SnsHttpClient>,
    clock: Arc<dyn Clock>,
    cert_cache: Mutex<CertCache>,
    sns_state: Mutex<SnsState>,
    /// `MessageId`s whose delivery is currently reserving channel capacity. Concurrent copies
    /// wait on [`AppState::in_flight_done`] instead of competing for a second channel slot.
    in_flight: std::sync::Mutex<BTreeSet<String>>,
    in_flight_done: Notify,
    change_tx: mpsc::Sender<Change>,
}

/// Exclusive claim on delivering one `MessageId`; released on drop (success, error, or
/// cancellation) so waiting copies either observe the acceptance or take over.
struct InFlightClaim {
    state: Arc<AppState>,
    message_id: String,
}

impl InFlightClaim {
    fn try_claim(state: &Arc<AppState>, message_id: &str) -> Option<Self> {
        let mut set = state
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set.insert(message_id.to_string()).then(|| Self {
            state: Arc::clone(state),
            message_id: message_id.to_string(),
        })
    }
}

impl Drop for InFlightClaim {
    fn drop(&mut self) {
        self.state
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.message_id);
        self.state.in_flight_done.notify_waiters();
    }
}

/// Bound HTTP server for the AWS SNS I/O adapter.
pub struct SnsServer {
    listener: TcpListener,
    local_addr: SocketAddr,
    router: Router,
}

impl SnsServer {
    /// Binds an AWS SNS HTTP server using [`crate::config::LISTEN_ADDR_ENV`]
    /// (`T3_SIGNAL_SNS_LISTEN_ADDR`), [`ReqwestSnsClient`], and [`SystemClock`].
    ///
    /// # Errors
    ///
    /// [`ConfigError`] if the environment variable is missing or invalid, the HTTPS client cannot
    /// be constructed, or the TCP listener cannot be bound.
    pub async fn bind_from_env(
        config: SnsConfig,
        topics: Arc<dyn TopicProvider>,
        change_tx: mpsc::Sender<Change>,
    ) -> Result<Self, ConfigError> {
        let addr = listen_addr_from_env()?;
        let http_client = Arc::new(ReqwestSnsClient::new(config.outbound_http_timeout())?);
        Self::bind_with_parts(
            addr,
            config,
            topics,
            http_client,
            Arc::new(SystemClock),
            change_tx,
        )
        .await
    }

    /// Binds an AWS SNS HTTP server on `addr` using [`ReqwestSnsClient`] and [`SystemClock`].
    ///
    /// # Errors
    ///
    /// [`ConfigError`] if the HTTPS client cannot be constructed or the TCP listener cannot be
    /// bound.
    pub async fn bind(
        addr: SocketAddr,
        config: SnsConfig,
        topics: Arc<dyn TopicProvider>,
        change_tx: mpsc::Sender<Change>,
    ) -> Result<Self, ConfigError> {
        let http_client = Arc::new(ReqwestSnsClient::new(config.outbound_http_timeout())?);
        Self::bind_with_parts(
            addr,
            config,
            topics,
            http_client,
            Arc::new(SystemClock),
            change_tx,
        )
        .await
    }

    /// Binds an AWS SNS HTTP server on `addr` with injected outbound HTTP client and clock.
    ///
    /// # Errors
    ///
    /// [`ConfigError::BindFailed`] if the TCP listener cannot bind to `addr`.
    pub async fn bind_with_parts(
        addr: SocketAddr,
        config: SnsConfig,
        topics: Arc<dyn TopicProvider>,
        http_client: Arc<dyn SnsHttpClient>,
        clock: Arc<dyn Clock>,
        change_tx: mpsc::Sender<Change>,
    ) -> Result<Self, ConfigError> {
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|source| ConfigError::BindFailed { addr, source })?;
        let local_addr = listener
            .local_addr()
            .map_err(|source| ConfigError::BindFailed { addr, source })?;
        let cert_cache_cap = config.cert_cache_capacity();
        let app_state = Arc::new(AppState {
            config,
            topics,
            http_client,
            clock,
            cert_cache: Mutex::new(CertCache::new(cert_cache_cap)),
            sns_state: Mutex::new(SnsState::new()),
            in_flight: std::sync::Mutex::new(BTreeSet::new()),
            in_flight_done: Notify::new(),
            change_tx,
        });
        let router = Router::new()
            .fallback(any(handle_delivery))
            .with_state(app_state);
        Ok(Self {
            listener,
            local_addr,
            router,
        })
    }

    /// Returns the actual local socket address the server is bound to.
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Serves incoming SNS HTTP deliveries until the listener terminates.
    ///
    /// # Errors
    ///
    /// Returns any I/O error reported by the underlying HTTP server.
    pub async fn serve(self) -> Result<(), std::io::Error> {
        axum::serve(self.listener, self.router).await
    }

    /// Serves incoming SNS HTTP deliveries until `shutdown` completes.
    ///
    /// # Errors
    ///
    /// Returns any I/O error reported by the underlying HTTP server.
    pub async fn serve_with_shutdown<F>(self, shutdown: F) -> Result<(), std::io::Error>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        axum::serve(self.listener, self.router)
            .with_graceful_shutdown(shutdown)
            .await
    }
}

async fn handle_delivery(State(state): State<Arc<AppState>>, request: Request<Body>) -> Response {
    let deadline = state.config.response_timeout();
    let result = match timeout(deadline, process_request(Arc::clone(&state), request)).await {
        Ok(outcome) => outcome,
        Err(_) => Err(SnsError::ProcessingTimeout),
    };

    match result {
        Ok(()) => (StatusCode::OK, "ok\n").into_response(),
        Err(err) => (error_status(&err), format!("{err}\n")).into_response(),
    }
}

const fn error_status(err: &SnsError) -> StatusCode {
    match err.http_status_code() {
        403 => StatusCode::FORBIDDEN,
        405 => StatusCode::METHOD_NOT_ALLOWED,
        408 => StatusCode::REQUEST_TIMEOUT,
        413 => StatusCode::PAYLOAD_TOO_LARGE,
        _ => StatusCode::BAD_REQUEST,
    }
}

async fn process_request(state: Arc<AppState>, request: Request<Body>) -> Result<(), SnsError> {
    if request.method() != Method::POST {
        return Err(SnsError::MethodNotAllowed {
            method: request.method().to_string(),
        });
    }

    let (parts, body) = request.into_parts();
    let body_bytes = read_limited_body(body, state.config.max_http_body_bytes()).await?;
    let message = SnsMessage::from_json_bytes(&body_bytes)?;

    let headers = extract_headers(&parts.headers)?;
    check_headers(&headers, &message)?;

    // REQ-SNS-01: validate SigningCertURL before any network fetch.
    let cert_url = validate_signing_cert_url(message.signing_cert_url())?;

    // REQ-SNS-02: reject messages whose TopicArn is not in the current aws-sns subscriptions.
    let subscribed_topics = state.topics.subscribed_topics().await;
    let _topic = check_topic_subscribed(message.topic_arn(), &subscribed_topics)?;

    // REQ-SNS-01: fetch the X.509 certificate from the validated Amazon SNS host and verify.
    let cert_pem = fetch_cert_cached(&state, &cert_url).await?;
    let now = state.clock.now();
    verify_signature_with_pem(&message, &cert_pem, now)?;

    match message {
        SnsMessage::SubscriptionConfirmation(confirm) => {
            // REQ-SNS-03 & REQ-SNS-07: validate SubscribeURL and two-day token freshness before
            // confirming the subscription.
            let subscribe_url = validate_subscribe_url(&confirm.subscribe_url)?;
            check_confirmation_freshness(&confirm.timestamp, now)?;
            state
                .http_client
                .confirm_subscription(&subscribe_url)
                .await?;
            Ok(())
        }
        SnsMessage::Notification(notification) => {
            // Claim the MessageId before reserving channel capacity. A copy that finds the ID
            // already accepted answers success at once; a copy that finds it in flight waits for
            // that delivery to finish (accepted -> duplicate, failed or cancelled -> take over),
            // so duplicates never need a second free channel slot. A verified Notification from
            // Amazon SNS is itself proof that the subscription is confirmed (REQ-SNS-03).
            let _claim = loop {
                let notified = state.in_flight_done.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                {
                    let sns_state = state.sns_state.lock().await;
                    let precheck =
                        sns_state.check_notification(&notification, &subscribed_topics, now)?;
                    if matches!(precheck, NotificationOutcome::Duplicate { .. }) {
                        return Ok(());
                    }
                    if let Some(claim) = InFlightClaim::try_claim(&state, &notification.message_id)
                    {
                        break claim;
                    }
                }
                notified.await;
            };

            // Reserve capacity without holding the state lock; cancellation here drops the claim
            // and leaves accepted state untouched, and `permit.send` below is synchronous and
            // infallible.
            let permit = state
                .change_tx
                .reserve()
                .await
                .map_err(|_| SnsError::ChangeSinkClosed)?;

            let mut sns_state = state.sns_state.lock().await;
            if let NotificationOutcome::Accepted(change) =
                sns_state.accept_notification(&notification, &subscribed_topics, now)?
            {
                permit.send(change);
            }
            Ok(())
        }
        SnsMessage::UnsubscribeConfirmation(_) => {
            // Do not fetch SubscribeURL on an UnsubscribeConfirmation (that would re-subscribe).
            Ok(())
        }
    }
}

async fn read_limited_body(mut body: Body, limit_bytes: usize) -> Result<Vec<u8>, SnsError> {
    let mut bytes = Vec::new();
    while let Some(frame_result) = body.frame().await {
        let frame = frame_result.map_err(|err| SnsError::BodyReadFailed(err.to_string()))?;
        if let Ok(data) = frame.into_data() {
            if bytes.len().saturating_add(data.len()) > limit_bytes {
                return Err(SnsError::BodyTooLarge { limit_bytes });
            }
            bytes.extend_from_slice(&data);
        }
    }
    Ok(bytes)
}

fn extract_headers(headers: &HeaderMap) -> Result<SnsHeaders<'_>, SnsError> {
    Ok(SnsHeaders {
        message_type: header_str(headers, "x-amz-sns-message-type")?,
        message_id: header_str(headers, "x-amz-sns-message-id")?,
        topic_arn: header_str(headers, "x-amz-sns-topic-arn")?,
        subscription_arn: header_str(headers, "x-amz-sns-subscription-arn")?,
    })
}

fn header_str<'a>(headers: &'a HeaderMap, name: &'static str) -> Result<Option<&'a str>, SnsError> {
    match headers.get(name) {
        None => Ok(None),
        Some(value) => value
            .to_str()
            .map(Some)
            .map_err(|_| SnsError::InvalidHeaderEncoding { header: name }),
    }
}

async fn fetch_cert_cached(state: &AppState, cert_url: &url::Url) -> Result<Vec<u8>, SnsError> {
    let key = cert_url.as_str();
    if let Some(cached) = state.cert_cache.lock().await.get(key) {
        return Ok(cached);
    }
    let pem = state.http_client.fetch_signing_cert(cert_url).await?;
    state
        .cert_cache
        .lock()
        .await
        .insert(key.to_string(), pem.clone());
    Ok(pem)
}
