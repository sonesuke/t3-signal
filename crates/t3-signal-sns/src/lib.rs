//! AWS SNS I/O adapter and pure SNS change-detection module for `t3-signal`
//! (`docs/constraints/aws-sns-interface.md`).
//!
//! Following design rule **Pure Core and I/O Separation**, the crate separates pure functions on
//! values from network, clock, and environment I/O:
//!
//! - [`error`]: named error types ([`SnsError`], [`ConfigError`]) for all invalid inputs and
//!   delivery failures (design rule **Explicit Error Handling**).
//! - [`message`]: pure SNS HTTP/HTTPS JSON envelope types and parser.
//! - [`detect`]: pure SNS change detection — `SigningCertURL`/`SubscribeURL` host checks
//!   (`REQ-SNS-01`, `REQ-SNS-03`), canonical string-to-sign construction and X.509 RSA signature
//!   verification (`REQ-SNS-01`), `TopicArn` subscription check (`REQ-SNS-02`), two-day
//!   confirmation token freshness check (`REQ-SNS-07`), `MessageId` deduplication (`REQ-SNS-05`),
//!   payload size calculation (`REQ-SNS-09`), and pure-core [`t3_signal_core::Change`]
//!   construction.
//! - [`config`]: listen address environment variable ([`LISTEN_ADDR_ENV`]) and timeout/size limits.
//! - [`client`]: outbound HTTPS client fetching `SigningCertURL` certificates and `SubscribeURL`
//!   confirmations (no AWS SigV4 API requests are made, so `REQ-SNS-06` holds vacuously).
//! - [`server`]: HTTP endpoint serving Amazon SNS POST deliveries within the 15-second deadline
//!   (`REQ-SNS-04`).

pub mod client;
pub mod config;
pub mod detect;
pub mod error;
pub mod message;
pub mod server;

pub use client::{ReqwestSnsClient, SnsHttpClient};
pub use config::{
    DEFAULT_CERT_CACHE_CAPACITY, DEFAULT_OUTBOUND_HTTP_TIMEOUT, DEFAULT_RESPONSE_TIMEOUT,
    DELIVERY_RESPONSE_DEADLINE, LISTEN_ADDR_ENV, MAX_CERT_PEM_BYTES, MAX_HTTP_BODY_BYTES,
    SnsConfig, listen_addr_from_env, listen_addr_from_env_with, parse_listen_addr,
};
pub use detect::{
    CONFIRMATION_TOKEN_TTL_SECS, DEFAULT_MAX_REMEMBERED_MESSAGE_IDS,
    MAX_NOTIFICATION_PAYLOAD_BYTES, NotificationOutcome, SnsState, build_string_to_sign,
    check_confirmation_freshness, check_topic_subscribed, is_amazon_sns_host,
    notification_payload_bytes, notification_summary, notification_to_change, parse_sns_timestamp,
    subscribed_sns_topics, validate_signing_cert_url, validate_subscribe_url,
    verify_signature_with_pem,
};
pub use error::{ConfigError, SnsError};
pub use message::{
    ConfirmationMessage, MessageAttribute, NotificationMessage, SignatureVersion, SnsHeaders,
    SnsMessage, check_headers,
};
pub use server::{Clock, FixedClock, SharedTopics, SnsServer, SystemClock, TopicProvider};
