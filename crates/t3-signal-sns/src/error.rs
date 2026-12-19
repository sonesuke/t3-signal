//! Named error types for the AWS SNS I/O adapter and its pure change-detection module
//! (design rule **Explicit Error Handling**).

use std::fmt;

use t3_signal_core::UtcTimestamp;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("missing or empty environment variable {0}")]
    Missing(&'static str),
    #[error("invalid environment variable {0}")]
    Invalid(&'static str),
    #[error("failed to initialize HTTPS client: {0}")]
    HttpClientInit(String),
}

#[derive(Debug, thiserror::Error)]
pub enum QueueError {
    #[error("SQS request failed: {0}")]
    Request(#[from] reqwest::Error),
    #[error("SQS returned HTTP {0}")]
    Status(reqwest::StatusCode),
    #[error("invalid SQS response")]
    InvalidResponse,
    #[error("processing did not finish in time")]
    Timeout,
    #[error("SNS processing incomplete: {0}")]
    Incomplete(SnsError),
}

/// Failures validating or processing an SNS envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnsError {
    /// The queue message body exceeded the SQS limit.
    BodyTooLarge { limit_bytes: usize },
    /// The request body was not valid JSON for an SNS message envelope.
    InvalidJson(String),
    /// The `Type` field of the JSON envelope is not a known SNS message type.
    UnknownMessageType(String),
    /// The message carried an empty `TopicArn`.
    EmptyTopicArn,
    /// The message carried an empty `MessageId`.
    EmptyMessageId,
    /// `SigningCertURL` is not an HTTPS URL on an Amazon SNS host (`REQ-SNS-01`).
    UntrustedSigningCertUrl {
        /// The rejected URL string.
        url: String,
        /// Why the URL was rejected.
        reason: &'static str,
    },
    /// `SubscribeURL` is not an HTTPS URL on an Amazon SNS host (`REQ-SNS-03`).
    UntrustedSubscribeUrl {
        /// The rejected URL string.
        url: String,
        /// Why the URL was rejected.
        reason: &'static str,
    },
    /// `TopicArn` is not in the current set of subscribed `aws-sns` topics (`REQ-SNS-02`).
    UnsubscribedTopic(String),
    /// A certificate or confirmation request failed temporarily.
    TemporarilyUnavailable(u16),
    /// A certificate or confirmation request was refused.
    RequestRejected(u16),
    /// Fetching the signing certificate from `SigningCertURL` failed.
    CertFetchFailed {
        /// The validated `SigningCertURL` that could not be fetched.
        url: String,
        /// Reason the fetch failed.
        reason: String,
    },
    /// `SignatureVersion` is neither `"1"` (`SHA1withRSA`) nor `"2"` (`SHA256withRSA`).
    UnsupportedSignatureVersion(String),
    /// `Signature` is not valid standard Base64.
    InvalidSignatureEncoding,
    /// The PEM certificate at `SigningCertURL` could not be parsed or does not contain an RSA key.
    InvalidCertificate(String),
    /// The X.509 signing certificate is not valid at the receipt time.
    CertificateNotValidAt {
        /// Receipt time in Unix seconds.
        now_unix_secs: u64,
        /// Certificate `notBefore` in Unix seconds.
        not_before_unix_secs: u64,
        /// Certificate `notAfter` in Unix seconds.
        not_after_unix_secs: u64,
    },
    /// `Signature` did not verify against the string to sign and certificate public key
    /// (`REQ-SNS-01`).
    InvalidSignature,
    /// The SNS `Timestamp` field is not a valid ISO-8601 UTC timestamp.
    InvalidTimestamp(String),
    /// The `SubscriptionConfirmation` token is older than two days (`REQ-SNS-07`).
    ConfirmationTokenExpired {
        /// Timestamp from the `SubscriptionConfirmation` message.
        sent_at: UtcTimestamp,
        /// Receipt time used to check expiration.
        now: UtcTimestamp,
    },
    /// Fetching `SubscribeURL` to confirm a subscription failed (`REQ-SNS-03`).
    ConfirmationFailed {
        /// The validated `SubscribeURL` that failed.
        url: String,
        /// Reason confirmation failed.
        reason: String,
    },
    /// The internal channel that receives accepted `Change` values is closed.
    ChangeSinkClosed,
}

impl fmt::Display for SnsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BodyTooLarge { limit_bytes } => {
                write!(f, "queue body exceeds maximum size of {limit_bytes} bytes")
            }
            Self::InvalidJson(reason) => write!(f, "invalid SNS JSON payload: {reason}"),
            Self::UnknownMessageType(kind) => write!(f, "unknown SNS message type: {kind}"),
            Self::EmptyTopicArn => f.write_str("SNS message TopicArn must be non-empty"),
            Self::EmptyMessageId => f.write_str("SNS message MessageId must be non-empty"),
            Self::UntrustedSigningCertUrl { url, reason } => {
                write!(f, "untrusted SigningCertURL ({url:?}): {reason}")
            }
            Self::UntrustedSubscribeUrl { url, reason } => {
                write!(f, "untrusted SubscribeURL ({url:?}): {reason}")
            }
            Self::UnsubscribedTopic(topic) => {
                write!(f, "TopicArn {topic:?} is not a subscribed aws-sns topic")
            }
            Self::TemporarilyUnavailable(code) => {
                write!(f, "SNS temporarily unavailable (HTTP {code})")
            }
            Self::RequestRejected(code) => write!(f, "SNS rejected the request (HTTP {code})"),
            Self::CertFetchFailed { url, reason } => {
                write!(
                    f,
                    "failed to fetch signing certificate from {url:?}: {reason}"
                )
            }
            Self::UnsupportedSignatureVersion(version) => {
                write!(f, "unsupported SNS SignatureVersion: {version:?}")
            }
            Self::InvalidSignatureEncoding => f.write_str("SNS Signature is not valid Base64"),
            Self::InvalidCertificate(reason) => {
                write!(f, "invalid X.509 signing certificate: {reason}")
            }
            Self::CertificateNotValidAt {
                now_unix_secs,
                not_before_unix_secs,
                not_after_unix_secs,
            } => write!(
                f,
                "signing certificate is not valid at {now_unix_secs} (valid {not_before_unix_secs}..={not_after_unix_secs})"
            ),
            Self::InvalidSignature => f.write_str("SNS message signature verification failed"),
            Self::InvalidTimestamp(raw) => {
                write!(f, "invalid ISO-8601 UTC SNS Timestamp: {raw:?}")
            }
            Self::ConfirmationTokenExpired { sent_at, now } => write!(
                f,
                "SNS confirmation token sent at {sent_at} is expired at {now}"
            ),
            Self::ConfirmationFailed { url, reason } => {
                write!(
                    f,
                    "failed to confirm SNS subscription via {url:?}: {reason}"
                )
            }
            Self::ChangeSinkClosed => f.write_str("daemon change sink is closed"),
        }
    }
}

impl std::error::Error for SnsError {}
