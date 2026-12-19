//! Configuration and environment parsing for the AWS SNS I/O adapter.

use std::env;
use std::net::SocketAddr;
use std::time::Duration;

use crate::detect::DEFAULT_MAX_REMEMBERED_MESSAGE_IDS;
use crate::error::ConfigError;

/// Environment variable supplying the `host:port` address the AWS SNS HTTP endpoint listens on.
///
/// TLS is terminated upstream by the deployment; this endpoint serves plain HTTP on the
/// configured socket address.
pub const LISTEN_ADDR_ENV: &str = "T3_SIGNAL_SNS_LISTEN_ADDR";

/// Maximum time Amazon SNS waits for an HTTP delivery response (`REQ-SNS-04`).
pub const DELIVERY_RESPONSE_DEADLINE: Duration = Duration::from_secs(15);

/// Default per-delivery processing timeout, strictly below [`DELIVERY_RESPONSE_DEADLINE`].
pub const DEFAULT_RESPONSE_TIMEOUT: Duration = Duration::from_secs(12);

/// Default timeout for outbound HTTPS fetches (`SigningCertURL` and `SubscribeURL`).
pub const DEFAULT_OUTBOUND_HTTP_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum accepted HTTP request body size (2 MiB).
///
/// Amazon SNS HTTP/HTTPS endpoints accept `Message` plus `MessageAttributes` up to 256 KiB
/// (`REQ-SNS-09`); 2 MiB comfortably covers JSON escaping (up to 6x in the worst case) plus the
/// SNS JSON envelope metadata while still bounding memory use per request.
pub const MAX_HTTP_BODY_BYTES: usize = 2 * 1024 * 1024;

/// Maximum accepted PEM signing certificate size (64 KiB).
pub const MAX_CERT_PEM_BYTES: usize = 64 * 1024;

/// Default maximum number of signing certificates kept in the in-memory cache.
pub const DEFAULT_CERT_CACHE_CAPACITY: usize = 64;

/// Parses a `host:port` listen address string without reading the environment.
///
/// # Errors
///
/// [`ConfigError::InvalidListenAddr`] when `raw` is not a valid [`SocketAddr`].
pub fn parse_listen_addr(raw: &str) -> Result<SocketAddr, ConfigError> {
    raw.trim()
        .parse::<SocketAddr>()
        .map_err(|err| ConfigError::InvalidListenAddr {
            var: None,
            value: raw.to_string(),
            reason: err.to_string(),
        })
}

/// Reads and parses the listen address from [`LISTEN_ADDR_ENV`] (`T3_SIGNAL_SNS_LISTEN_ADDR`).
///
/// # Errors
///
/// - [`ConfigError::MissingListenAddr`] if [`LISTEN_ADDR_ENV`] is unset or empty.
/// - [`ConfigError::NonUnicodeListenAddr`] if [`LISTEN_ADDR_ENV`] contains non-UTF-8 data.
/// - [`ConfigError::InvalidListenAddr`] if the value is not a valid [`SocketAddr`].
pub fn listen_addr_from_env() -> Result<SocketAddr, ConfigError> {
    listen_addr_from_env_with(|var| env::var(var))
}

/// Parses the listen address obtained from a custom environment lookup function without touching
/// the process environment directly.
///
/// # Errors
///
/// - [`ConfigError::MissingListenAddr`] if the variable is unset or empty.
/// - [`ConfigError::NonUnicodeListenAddr`] if the variable contains non-UTF-8 data.
/// - [`ConfigError::InvalidListenAddr`] if the value is not a valid [`SocketAddr`].
pub fn listen_addr_from_env_with(
    get_var: impl FnOnce(&str) -> Result<String, env::VarError>,
) -> Result<SocketAddr, ConfigError> {
    let raw = match get_var(LISTEN_ADDR_ENV) {
        Ok(val) => val,
        Err(env::VarError::NotPresent) => {
            return Err(ConfigError::MissingListenAddr {
                var: LISTEN_ADDR_ENV,
            });
        }
        Err(env::VarError::NotUnicode(_)) => {
            return Err(ConfigError::NonUnicodeListenAddr {
                var: LISTEN_ADDR_ENV,
            });
        }
    };
    if raw.trim().is_empty() {
        return Err(ConfigError::MissingListenAddr {
            var: LISTEN_ADDR_ENV,
        });
    }
    raw.trim()
        .parse::<SocketAddr>()
        .map_err(|err| ConfigError::InvalidListenAddr {
            var: Some(LISTEN_ADDR_ENV),
            value: raw,
            reason: err.to_string(),
        })
}

/// Runtime settings for the AWS SNS HTTP adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnsConfig {
    /// Per-delivery processing timeout; always `> 0` and `<= DELIVERY_RESPONSE_DEADLINE`.
    response_timeout: Duration,
    /// Timeout for outbound HTTPS requests (`SigningCertURL` and `SubscribeURL`).
    outbound_http_timeout: Duration,
    /// Maximum accepted HTTP request body size in bytes.
    max_http_body_bytes: usize,
    /// Maximum number of signing certificates retained in the cache.
    cert_cache_capacity: usize,
    /// Maximum number of accepted `MessageId`s retained for deduplication (`0` = unbounded).
    max_remembered_message_ids: usize,
}

impl Default for SnsConfig {
    fn default() -> Self {
        Self {
            response_timeout: DEFAULT_RESPONSE_TIMEOUT,
            outbound_http_timeout: DEFAULT_OUTBOUND_HTTP_TIMEOUT,
            max_http_body_bytes: MAX_HTTP_BODY_BYTES,
            cert_cache_capacity: DEFAULT_CERT_CACHE_CAPACITY,
            max_remembered_message_ids: DEFAULT_MAX_REMEMBERED_MESSAGE_IDS,
        }
    }
}

impl SnsConfig {
    /// Creates a configuration with default settings.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the per-delivery response timeout (`REQ-SNS-04`).
    ///
    /// # Errors
    ///
    /// [`ConfigError::InvalidResponseTimeout`] if `timeout` is zero or exceeds
    /// [`DELIVERY_RESPONSE_DEADLINE`] (15 seconds).
    pub fn with_response_timeout(mut self, timeout: Duration) -> Result<Self, ConfigError> {
        if timeout.is_zero() || timeout > DELIVERY_RESPONSE_DEADLINE {
            return Err(ConfigError::InvalidResponseTimeout {
                timeout_ms: timeout.as_millis(),
                max_ms: DELIVERY_RESPONSE_DEADLINE.as_millis(),
            });
        }
        self.response_timeout = timeout;
        Ok(self)
    }

    /// Sets the outbound HTTPS timeout used when fetching certificates or confirming subscriptions.
    #[must_use]
    pub fn with_outbound_http_timeout(mut self, timeout: Duration) -> Self {
        self.outbound_http_timeout = timeout;
        self
    }

    /// Sets the maximum HTTP request body size in bytes.
    #[must_use]
    pub fn with_max_http_body_bytes(mut self, bytes: usize) -> Self {
        self.max_http_body_bytes = bytes;
        self
    }

    /// Sets the maximum number of cached signing certificates (`0` disables caching).
    #[must_use]
    pub fn with_cert_cache_capacity(mut self, capacity: usize) -> Self {
        self.cert_cache_capacity = capacity;
        self
    }

    /// Sets the maximum number of accepted `MessageId`s remembered (`0` disables eviction).
    #[must_use]
    pub fn with_max_remembered_message_ids(mut self, max: usize) -> Self {
        self.max_remembered_message_ids = max;
        self
    }

    /// The per-delivery processing timeout.
    #[must_use]
    pub const fn response_timeout(&self) -> Duration {
        self.response_timeout
    }

    /// The outbound HTTPS request timeout.
    #[must_use]
    pub const fn outbound_http_timeout(&self) -> Duration {
        self.outbound_http_timeout
    }

    /// The maximum accepted HTTP request body size in bytes.
    #[must_use]
    pub const fn max_http_body_bytes(&self) -> usize {
        self.max_http_body_bytes
    }

    /// The signing certificate cache capacity.
    #[must_use]
    pub const fn cert_cache_capacity(&self) -> usize {
        self.cert_cache_capacity
    }

    /// The maximum number of remembered accepted `MessageId`s.
    #[must_use]
    pub const fn max_remembered_message_ids(&self) -> usize {
        self.max_remembered_message_ids
    }
}
