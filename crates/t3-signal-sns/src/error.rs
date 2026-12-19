//! Named error types for the AWS SNS I/O adapter and its pure change-detection module
//! (design rule **Explicit Error Handling**).

use std::fmt;

use t3_signal_core::UtcTimestamp;

/// Configuration and startup failures for the AWS SNS I/O adapter.
#[derive(Debug)]
pub enum ConfigError {
    /// The listen-address environment variable is not set or is empty.
    MissingListenAddr {
        /// Name of the environment variable.
        var: &'static str,
    },
    /// The listen-address environment variable contains non-UTF-8 data.
    NonUnicodeListenAddr {
        /// Name of the environment variable.
        var: &'static str,
    },
    /// The listen-address string is not a valid socket address (`host:port`).
    InvalidListenAddr {
        /// Name of the environment variable, if loaded from the environment.
        var: Option<&'static str>,
        /// The rejected address value.
        value: String,
        /// The parser error message.
        reason: String,
    },
    /// The configured response timeout is zero or exceeds the 15-second SNS deadline
    /// (`REQ-SNS-04`).
    InvalidResponseTimeout {
        /// The requested timeout in milliseconds.
        timeout_ms: u128,
        /// The maximum allowed deadline in milliseconds.
        max_ms: u128,
    },
    /// The outbound HTTPS client could not be initialized.
    HttpClientInit(String),
    /// Binding the TCP listener failed.
    BindFailed {
        /// The address that could not be bound.
        addr: std::net::SocketAddr,
        /// The underlying OS error.
        source: std::io::Error,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingListenAddr { var } => {
                write!(f, "environment variable {var} is not set or is empty")
            }
            Self::NonUnicodeListenAddr { var } => {
                write!(f, "environment variable {var} is not valid UTF-8")
            }
            Self::InvalidListenAddr {
                var: Some(var),
                value,
                reason,
            } => write!(f, "invalid listen address in {var} ({value:?}): {reason}"),
            Self::InvalidListenAddr {
                var: None,
                value,
                reason,
            } => write!(f, "invalid listen address ({value:?}): {reason}"),
            Self::InvalidResponseTimeout { timeout_ms, max_ms } => write!(
                f,
                "invalid response timeout {timeout_ms}ms: must be between 1ms and {max_ms}ms"
            ),
            Self::HttpClientInit(reason) => {
                write!(f, "failed to initialize HTTPS client: {reason}")
            }
            Self::BindFailed { addr, source } => {
                write!(
                    f,
                    "failed to bind AWS SNS HTTP endpoint on {addr}: {source}"
                )
            }
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::BindFailed { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Failures raised while validating or processing an incoming AWS SNS HTTP delivery.
///
/// Every variant maps to an HTTP 4xx status code via [`SnsError::http_status_code`], so the
/// adapter answers every failed delivery with a status in 200–4xx (`REQ-SNS-04`) and continues
/// serving without panicking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnsError {
    /// The HTTP request method was not `POST`.
    MethodNotAllowed {
        /// The received HTTP method.
        method: String,
    },
    /// The HTTP request body exceeded the configured body size limit.
    BodyTooLarge {
        /// Maximum accepted HTTP body size in bytes.
        limit_bytes: usize,
    },
    /// Reading the HTTP request body failed.
    BodyReadFailed(String),
    /// The request body was not valid JSON for an SNS message envelope.
    InvalidJson(String),
    /// The `Type` field of the JSON envelope is not a known SNS message type.
    UnknownMessageType(String),
    /// An `x-amz-sns-*` HTTP header contained non-ASCII bytes.
    InvalidHeaderEncoding {
        /// Name of the invalid header.
        header: &'static str,
    },
    /// An `x-amz-sns-*` HTTP header disagreed with the corresponding JSON body field.
    HeaderMismatch {
        /// Name of the mismatched header.
        header: &'static str,
        /// Value carried by the HTTP header.
        header_value: String,
        /// Value carried by the JSON message body.
        body_value: String,
    },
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
    /// Processing the delivery did not finish within the response deadline (`REQ-SNS-04`).
    ProcessingTimeout,
    /// The internal channel that receives accepted `Change` values is closed.
    ChangeSinkClosed,
}

impl SnsError {
    /// The HTTP status code to return for this error. Every code is in 4xx (`400..=499`, never
    /// `429` or `5xx`), so every delivery receives a status in 200–4xx (`REQ-SNS-04`).
    #[must_use]
    pub const fn http_status_code(&self) -> u16 {
        match self {
            Self::MethodNotAllowed { .. } => 405,
            Self::BodyTooLarge { .. } => 413,
            Self::ProcessingTimeout => 408,
            Self::UntrustedSigningCertUrl { .. }
            | Self::UntrustedSubscribeUrl { .. }
            | Self::UnsubscribedTopic(_)
            | Self::InvalidCertificate(_)
            | Self::CertificateNotValidAt { .. }
            | Self::InvalidSignature => 403,
            Self::BodyReadFailed(_)
            | Self::InvalidJson(_)
            | Self::UnknownMessageType(_)
            | Self::InvalidHeaderEncoding { .. }
            | Self::HeaderMismatch { .. }
            | Self::EmptyTopicArn
            | Self::EmptyMessageId
            | Self::CertFetchFailed { .. }
            | Self::UnsupportedSignatureVersion(_)
            | Self::InvalidSignatureEncoding
            | Self::InvalidTimestamp(_)
            | Self::ConfirmationTokenExpired { .. }
            | Self::ConfirmationFailed { .. }
            | Self::ChangeSinkClosed => 400,
        }
    }
}

impl fmt::Display for SnsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MethodNotAllowed { method } => {
                write!(f, "HTTP method {method} is not allowed; expected POST")
            }
            Self::BodyTooLarge { limit_bytes } => {
                write!(
                    f,
                    "request body exceeds maximum size of {limit_bytes} bytes"
                )
            }
            Self::BodyReadFailed(reason) => write!(f, "failed to read request body: {reason}"),
            Self::InvalidJson(reason) => write!(f, "invalid SNS JSON payload: {reason}"),
            Self::UnknownMessageType(kind) => write!(f, "unknown SNS message type: {kind}"),
            Self::InvalidHeaderEncoding { header } => {
                write!(f, "SNS header {header} is not valid ASCII")
            }
            Self::HeaderMismatch {
                header,
                header_value,
                body_value,
            } => write!(
                f,
                "SNS header {header} ({header_value:?}) does not match body ({body_value:?})"
            ),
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
            Self::ProcessingTimeout => {
                f.write_str("SNS delivery processing timed out before the response deadline")
            }
            Self::ChangeSinkClosed => f.write_str("daemon change sink is closed"),
        }
    }
}

impl std::error::Error for SnsError {}
