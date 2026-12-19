//! Configuration of the T3 Code I/O adapter.

use std::fmt;
use std::time::Duration;

use reqwest::header::HeaderValue;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::ConfigError;
use crate::modes::ThreadModes;

/// Environment variable naming the T3 Code MCP server endpoint URL.
pub const ENV_T3_MCP_URL: &str = "T3_MCP_URL";

/// Environment variable carrying the bearer token for the T3 Code MCP server.
pub const ENV_T3_MCP_BEARER_TOKEN: &str = "T3_MCP_BEARER_TOKEN";

/// Optional environment variable specifying a linked T3 Code `environmentId`.
pub const ENV_T3_MCP_ENVIRONMENT_ID: &str = "T3_MCP_ENVIRONMENT_ID";

/// Default initial retry delay before the first retry (`REQ-WATCH-05`).
pub const DEFAULT_INITIAL_RETRY_WAIT: Duration = Duration::from_secs(1);

/// Default per-request HTTP timeout for calls to the T3 Code MCP server.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Default maximum number of response bytes buffered from the T3 Code MCP server (1 MiB).
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// A validated bearer token whose value is never exposed in [`fmt::Debug`].
#[derive(Clone, PartialEq, Eq)]
pub struct BearerToken(String);

impl BearerToken {
    /// Validates and wraps a bearer token for use in an `Authorization: Bearer <token>` header.
    ///
    /// # Errors
    ///
    /// [`ConfigError::InvalidBearerToken`] when `value` is empty, contains whitespace or control
    /// characters, or cannot form a valid HTTP header value.
    pub fn new(value: impl Into<String>) -> Result<Self, ConfigError> {
        let value = value.into();
        if value.is_empty() || value.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(ConfigError::InvalidBearerToken);
        }
        let header = format!("Bearer {value}");
        HeaderValue::from_str(&header).map_err(|_| ConfigError::InvalidBearerToken)?;
        Ok(Self(value))
    }

    /// Formats the `Authorization` header value (`Bearer <token>`).
    ///
    /// # Errors
    ///
    /// [`ConfigError::InvalidBearerToken`] if header construction fails.
    pub(crate) fn authorization_header(&self) -> Result<HeaderValue, ConfigError> {
        let mut header = HeaderValue::from_str(&format!("Bearer {}", self.0))
            .map_err(|_| ConfigError::InvalidBearerToken)?;
        header.set_sensitive(true);
        Ok(header)
    }

    /// Returns whether `text` contains the raw bearer token.
    #[must_use]
    pub(crate) fn is_present_in(&self, text: &str) -> bool {
        !self.0.is_empty() && text.contains(&self.0)
    }

    /// Replaces any occurrence of the bearer token in `text` with `<redacted>`.
    #[must_use]
    pub(crate) fn redact(&self, text: &str) -> String {
        if !self.is_present_in(text) {
            return text.to_string();
        }
        text.replace(&self.0, "<redacted>")
    }

    /// Replaces any occurrence of the bearer token inside a [`t3_signal_core::ThreadId`].
    #[must_use]
    pub(crate) fn redact_thread_id(
        &self,
        thread: t3_signal_core::ThreadId,
    ) -> t3_signal_core::ThreadId {
        if !self.is_present_in(thread.as_str()) {
            return thread;
        }
        let sanitized = self.redact(thread.as_str());
        t3_signal_core::ThreadId::new(sanitized).unwrap_or(thread)
    }
}

impl fmt::Debug for BearerToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BearerToken(<redacted>)")
    }
}

/// The `mode` argument of `t3_thread_send` (`docs/constraints/t3-code-interface.md`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SendMode {
    /// Starts an idle thread, steers a running turn, or queues.
    #[default]
    Auto,
    /// Queues a new turn.
    Queue,
    /// Steers a running turn between tool calls.
    Steer,
    /// Interrupts and restarts.
    Restart,
}

/// Configuration for [`crate::T3CodeAdapter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct T3CodeConfig {
    /// Endpoint URL of the T3 Code MCP server (for example `http://127.0.0.1:3773/mcp`).
    pub endpoint: Url,
    /// Bearer token for authenticating with the T3 Code MCP server.
    pub bearer_token: BearerToken,
    /// Optional T3 Code `environmentId` forwarded to `t3_thread_read`, `t3_thread_send`, and
    /// `orchestrator_capabilities`.
    pub environment_id: Option<String>,
    /// Daemon modes used to enforce `REQ-T3-05`. When `None`, the adapter discovers its modes
    /// from the T3 Code MCP server via `orchestrator_capabilities`.
    pub daemon_modes: Option<ThreadModes>,
    /// `mode` argument passed to `t3_thread_send` (defaults to [`SendMode::Auto`]).
    pub send_mode: SendMode,
    /// Wait before the first retry; subsequent retries double this duration via
    /// [`t3_signal_core::retry_waits`].
    pub initial_retry_wait: Duration,
    /// Optional per-request HTTP timeout. Defaults to [`DEFAULT_REQUEST_TIMEOUT`].
    pub request_timeout: Option<Duration>,
    /// Maximum number of response bytes read from the MCP server per HTTP call. Defaults to
    /// [`DEFAULT_MAX_RESPONSE_BYTES`].
    pub max_response_bytes: usize,
}

impl T3CodeConfig {
    /// Constructs a validated configuration from an endpoint URL string and bearer token.
    ///
    /// # Errors
    ///
    /// [`ConfigError::InvalidUrl`], [`ConfigError::UnsupportedScheme`], or
    /// [`ConfigError::InvalidBearerToken`].
    pub fn new(endpoint: &str, bearer_token: impl Into<String>) -> Result<Self, ConfigError> {
        let parsed = Url::parse(endpoint).map_err(ConfigError::InvalidUrl)?;
        match parsed.scheme() {
            "http" | "https" => {}
            other => return Err(ConfigError::UnsupportedScheme(other.to_string())),
        }
        let bearer_token = BearerToken::new(bearer_token)?;
        Ok(Self {
            endpoint: parsed,
            bearer_token,
            environment_id: None,
            daemon_modes: None,
            send_mode: SendMode::Auto,
            initial_retry_wait: DEFAULT_INITIAL_RETRY_WAIT,
            request_timeout: Some(DEFAULT_REQUEST_TIMEOUT),
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        })
    }

    /// Reads [`ENV_T3_MCP_URL`], [`ENV_T3_MCP_BEARER_TOKEN`], and optional
    /// [`ENV_T3_MCP_ENVIRONMENT_ID`] from the process environment.
    ///
    /// # Errors
    ///
    /// [`ConfigError`] when a required variable is missing or invalid.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_env_lookup(|name| std::env::var(name).ok())
    }

    /// Reads configuration through a caller-provided lookup function.
    ///
    /// # Errors
    ///
    /// [`ConfigError`] when a required variable is missing or invalid.
    pub fn from_env_lookup(
        mut lookup: impl FnMut(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        let url = lookup(ENV_T3_MCP_URL)
            .filter(|v| !v.is_empty())
            .ok_or(ConfigError::MissingEnv(ENV_T3_MCP_URL))?;
        let token = lookup(ENV_T3_MCP_BEARER_TOKEN)
            .filter(|v| !v.is_empty())
            .ok_or(ConfigError::MissingEnv(ENV_T3_MCP_BEARER_TOKEN))?;
        let mut config = Self::new(&url, token)?;
        config.environment_id = lookup(ENV_T3_MCP_ENVIRONMENT_ID).filter(|v| !v.is_empty());
        Ok(config)
    }

    /// Sets the daemon's mode ceiling for `REQ-T3-05`.
    #[must_use]
    pub const fn with_daemon_modes(mut self, modes: ThreadModes) -> Self {
        self.daemon_modes = Some(modes);
        self
    }

    /// Sets the optional T3 Code `environmentId`.
    #[must_use]
    pub fn with_environment_id(mut self, environment_id: impl Into<String>) -> Self {
        let value = environment_id.into();
        self.environment_id = if value.is_empty() { None } else { Some(value) };
        self
    }

    /// Sets the `mode` passed to `t3_thread_send`.
    #[must_use]
    pub const fn with_send_mode(mut self, mode: SendMode) -> Self {
        self.send_mode = mode;
        self
    }

    /// Sets the wait before the first retry.
    #[must_use]
    pub const fn with_initial_retry_wait(mut self, wait: Duration) -> Self {
        self.initial_retry_wait = wait;
        self
    }

    /// Sets the optional per-request HTTP timeout.
    #[must_use]
    pub const fn with_request_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Sets the maximum number of response bytes buffered per HTTP call.
    #[must_use]
    pub const fn with_max_response_bytes(mut self, max_bytes: usize) -> Self {
        self.max_response_bytes = max_bytes;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_token_redacts_debug_output() {
        let secret = "super-secret-token-value-12345";
        let token = BearerToken::new(secret).unwrap();
        let debug = format!("{token:?}");
        assert!(!debug.contains(secret));
        assert_eq!(debug, "BearerToken(<redacted>)");
        assert_eq!(
            token.redact(&format!("echoed {secret} twice {secret}")),
            "echoed <redacted> twice <redacted>"
        );
    }

    #[test]
    fn bearer_token_rejects_empty_and_control_characters() {
        assert!(matches!(
            BearerToken::new(""),
            Err(ConfigError::InvalidBearerToken)
        ));
        assert!(matches!(
            BearerToken::new("tok\r\nen"),
            Err(ConfigError::InvalidBearerToken)
        ));
        assert!(matches!(
            BearerToken::new("tok en"),
            Err(ConfigError::InvalidBearerToken)
        ));
    }

    #[test]
    fn config_from_env_lookup_validates_url_and_token() {
        let cfg = T3CodeConfig::from_env_lookup(|key| match key {
            ENV_T3_MCP_URL => Some("http://127.0.0.1:3773/mcp".to_string()),
            ENV_T3_MCP_BEARER_TOKEN => Some("tok_abc".to_string()),
            ENV_T3_MCP_ENVIRONMENT_ID => Some("env-1".to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(cfg.endpoint.as_str(), "http://127.0.0.1:3773/mcp");
        assert_eq!(cfg.environment_id.as_deref(), Some("env-1"));
        assert!(!format!("{cfg:?}").contains("tok_abc"));

        let missing_url = T3CodeConfig::from_env_lookup(|_| None);
        assert!(matches!(
            missing_url,
            Err(ConfigError::MissingEnv(ENV_T3_MCP_URL))
        ));

        let bad_scheme = T3CodeConfig::new("ftp://127.0.0.1/mcp", "tok_abc");
        assert!(matches!(bad_scheme, Err(ConfigError::UnsupportedScheme(_))));
    }
}
