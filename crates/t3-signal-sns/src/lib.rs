//! AWS SNS over a single Amazon SQS queue. The envelope, change detection
//! and SigV4 signer operate on values supplied by the polling adapter.

mod adapter;
pub mod client;
pub mod config;
pub mod detect;
pub mod error;
pub mod message;
mod sigv4;
mod sqs;

pub use adapter::{Clock, FixedClock, SnsAdapter, SystemClock, TopicProvider};
pub use client::{ReqwestSnsClient, SnsHttpClient};
pub use config::{QUEUE_URL_ENV, SnsConfig};
pub use detect::{
    CONFIRMATION_TOKEN_TTL_SECS, NotificationOutcome, SnsState, build_string_to_sign,
    check_confirmation_freshness, check_topic_subscribed, is_amazon_sns_host, notification_summary,
    notification_to_change, parse_sns_timestamp, subscribed_sns_topics, validate_signing_cert_url,
    validate_subscribe_url, verify_signature_with_pem,
};
pub use error::{ConfigError, QueueError, SnsError};
pub use message::{
    ConfirmationMessage, MessageAttribute, NotificationMessage, SignatureVersion, SnsMessage,
};
