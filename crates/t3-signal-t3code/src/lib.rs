//! T3 Code I/O adapter of `t3-signal` (`docs/constraints/t3-code-interface.md`,
//! `docs/behaviors/watch-and-notify.md`).
//!
//! This crate is the only I/O adapter through which `t3-signal` communicates with T3 Code
//! (`REQ-T3-03`, design rule **Pure Core and I/O Separation**):
//!
//! - Every notification is posted as one `t3_thread_send` MCP tool call with `threadId` and the
//!   six-line `message` produced by `t3-signal-core` (`REQ-T3-01`, `REQ-T3-02`, `REQ-T3-06`).
//! - Before posting (and before every retry after backoff), the adapter inspects the thread via
//!   `t3_thread_read` to enforce `REQ-T3-05`: a `readOnly` thread is routed through its
//!   `parentThreadId`, and a thread whose modes are not within the daemon's modes is not messaged.
//! - Rejected deliveries are retried up to [`t3_signal_core::RETRY_COUNT`] (3) times using
//!   [`t3_signal_core::retry_waits`], carrying the same `clientRequestId` across retries
//!   (`REQ-T3-04`). When delivery still fails after the last retry (or is refused by `REQ-T3-05`),
//!   the adapter writes the pure core's `delivery failure line` to the provided stderr writer and
//!   returns without touching `subscriptions` (`REQ-WATCH-05`).
//! - Every untrusted MCP server failure is returned as a named [`T3CodeError`] value with zero
//!   panics (design rule **Explicit Error Handling**).

pub mod config;
pub mod error;
mod mcp;
pub mod modes;

use std::collections::HashSet;
use std::io::Write;

use t3_signal_core::{Delivery, MAX_MESSAGE_LEN, ThreadId, retry_waits};
use uuid::Uuid;

pub use config::{
    BearerToken, DEFAULT_INITIAL_RETRY_WAIT, DEFAULT_MAX_RESPONSE_BYTES, DEFAULT_REQUEST_TIMEOUT,
    ENV_T3_MCP_BEARER_TOKEN, ENV_T3_MCP_ENVIRONMENT_ID, ENV_T3_MCP_URL, SendMode, T3CodeConfig,
};
pub use error::{ConfigError, T3CodeError};
pub use mcp::SendAck;
pub use modes::{InteractionMode, MAX_PARENT_HOPS, RuntimeMode, ThreadInfo, ThreadModes};

use mcp::{McpClient, SessionHandle};

/// Confirmation of one delivered notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryReceipt {
    /// The subscription's `thread` (`REQ-T3-01`).
    pub requested_thread: ThreadId,
    /// The thread id actually messaged (equal to `requested_thread`, or its ancestor when
    /// `requested_thread` was `readOnly` per `REQ-T3-05`).
    pub delivered_thread: ThreadId,
    /// The `clientRequestId` sent with `t3_thread_send` (`REQ-T3-04`).
    pub client_request_id: String,
    /// The server acknowledgement returned by `t3_thread_send`.
    pub ack: SendAck,
}

/// The T3 Code I/O adapter.
#[derive(Debug)]
pub struct T3CodeAdapter {
    config: T3CodeConfig,
    client: McpClient,
}

impl T3CodeAdapter {
    /// Constructs a new T3 Code I/O adapter from validated configuration.
    ///
    /// # Errors
    ///
    /// [`ConfigError`] if the HTTP client or authentication header cannot be initialized.
    pub fn new(config: T3CodeConfig) -> Result<Self, ConfigError> {
        let client = McpClient::new(&config)?;
        Ok(Self { config, client })
    }

    /// Returns the adapter's configuration (with bearer token redacted in `Debug`).
    #[must_use]
    pub const fn config(&self) -> &T3CodeConfig {
        &self.config
    }

    /// Reads a thread's metadata (`runtimeMode`, `interactionMode`, `readOnly`, `parentThreadId`)
    /// through the T3 Code MCP server (`t3_thread_read`).
    ///
    /// # Errors
    ///
    /// [`T3CodeError`] on transport, protocol, JSON-RPC, or tool failure.
    pub async fn read_thread(&self, thread_id: &ThreadId) -> Result<ThreadInfo, T3CodeError> {
        self.client.read_thread(thread_id).await
    }

    /// Resolves the daemon's mode ceiling: returns configured `daemon_modes` when set, otherwise
    /// queries `orchestrator_capabilities` so caller mode changes across sessions or retries are
    /// always observed (`REQ-T3-05`).
    ///
    /// # Errors
    ///
    /// [`T3CodeError`] if mode discovery fails.
    pub async fn daemon_modes(&self) -> Result<ThreadModes, T3CodeError> {
        if let Some(modes) = self.config.daemon_modes {
            return Ok(modes);
        }
        self.client.read_caller_modes().await
    }

    /// Resolves the target thread to message for `requested` under `REQ-T3-05`:
    ///
    /// - Follows `parentThreadId` whenever a thread is `readOnly` (guarding against missing
    ///   parents, cycles, and excessive depth).
    /// - Refuses any resolved thread whose modes are not within the daemon's modes.
    ///
    /// # Errors
    ///
    /// [`T3CodeError`] on mode refusal, invalid parent chain, or MCP failure.
    pub async fn resolve_target_thread(
        &self,
        requested: &ThreadId,
    ) -> Result<ThreadId, T3CodeError> {
        let session = self.client.acquire_session().await?;
        self.resolve_target_thread_in_session(&session, requested)
            .await
    }

    async fn daemon_modes_in_session(
        &self,
        session: &SessionHandle,
    ) -> Result<ThreadModes, T3CodeError> {
        if let Some(modes) = self.config.daemon_modes {
            return Ok(modes);
        }
        self.client.read_caller_modes_in_session(session).await
    }

    async fn resolve_target_thread_in_session(
        &self,
        session: &SessionHandle,
        requested: &ThreadId,
    ) -> Result<ThreadId, T3CodeError> {
        let daemon_modes = self.daemon_modes_in_session(session).await?;
        let mut current = requested.clone();
        let mut visited = HashSet::new();
        visited.insert(current.as_str().to_string());

        for _hop in 0..=MAX_PARENT_HOPS {
            let info = self
                .client
                .read_thread_in_session(session, &current)
                .await?;
            if info.read_only {
                let Some(parent) = info.parent_thread_id else {
                    return Err(
                        self.sanitize_error(T3CodeError::ReadOnlyWithoutParent { thread: current })
                    );
                };
                if !visited.insert(parent.as_str().to_string()) {
                    return Err(self.sanitize_error(T3CodeError::ParentCycle {
                        thread: requested.clone(),
                    }));
                }
                current = parent;
                continue;
            }
            if !info.modes.is_within(daemon_modes) {
                return Err(self.sanitize_error(T3CodeError::ModesExceedDaemon {
                    thread: current,
                    thread_modes: info.modes,
                    daemon_modes,
                }));
            }
            return Ok(current);
        }

        Err(self.sanitize_error(T3CodeError::ParentDepthExceeded {
            thread: requested.clone(),
            max_hops: MAX_PARENT_HOPS,
        }))
    }

    /// Delivers one notification to its T3 Code thread, owning retries and failure recording
    /// (`REQ-T3-01`–`REQ-T3-06`, `REQ-WATCH-05`).
    ///
    /// Generates a fresh `clientRequestId` and reuses it across all retries of this delivery.
    /// Eligibility (`REQ-T3-05`) is revalidated before each retry without posting to a different
    /// destination than an earlier attempt. If delivery still fails after 3 retries (or is refused
    /// by `REQ-T3-05` / `REQ-T3-06`), writes one `delivery failure line` to `stderr` and returns
    /// the error.
    ///
    /// # Errors
    ///
    /// [`T3CodeError`] when the delivery is refused or rejected after all retries.
    pub async fn deliver(
        &self,
        delivery: &Delivery,
        stderr: &mut impl Write,
    ) -> Result<DeliveryReceipt, T3CodeError> {
        let client_request_id = format!("t3-signal-{}", Uuid::new_v4());
        self.deliver_with_request_id(delivery, &client_request_id, stderr)
            .await
    }

    /// Delivers one notification using an explicit `clientRequestId` retry key.
    ///
    /// # Errors
    ///
    /// [`T3CodeError`] when the delivery is refused or rejected after all retries.
    pub async fn deliver_with_request_id(
        &self,
        delivery: &Delivery,
        client_request_id: &str,
        stderr: &mut impl Write,
    ) -> Result<DeliveryReceipt, T3CodeError> {
        let msg_len = utf16_len(&delivery.message);
        if msg_len > MAX_MESSAGE_LEN {
            let err = T3CodeError::MessageTooLong {
                length: msg_len,
                max: MAX_MESSAGE_LEN,
            };
            return Err(record_failure(delivery, stderr, err));
        }

        let waits = retry_waits(self.config.initial_retry_wait);
        let mut dispatched_target: Option<ThreadId> = None;

        // Attempt 0 is the initial call; attempts 1..=RETRY_COUNT are the retries after each wait.
        let mut attempt = 0usize;
        loop {
            let session = match self.client.acquire_session().await {
                Ok(handle) => handle,
                Err(err) => {
                    if let Some(&wait) = waits.get(attempt).filter(|_| err.is_retryable()) {
                        tokio::time::sleep(wait).await;
                        attempt = attempt.saturating_add(1);
                        continue;
                    }
                    return Err(record_failure(delivery, stderr, err));
                }
            };

            let target = match self
                .resolve_target_thread_in_session(&session, &delivery.thread)
                .await
            {
                Ok(resolved) => {
                    if let Some(previous) = &dispatched_target
                        && previous != &resolved
                    {
                        let err = self.sanitize_error(T3CodeError::TargetChangedOnRetry {
                            requested: delivery.thread.clone(),
                            previous: previous.clone(),
                            current: resolved,
                        });
                        return Err(record_failure(delivery, stderr, err));
                    }
                    resolved
                }
                Err(err) => {
                    if let Some(&wait) = waits.get(attempt).filter(|_| err.is_retryable()) {
                        tokio::time::sleep(wait).await;
                        attempt = attempt.saturating_add(1);
                        continue;
                    }
                    return Err(record_failure(delivery, stderr, err));
                }
            };

            match self
                .client
                .send_thread_in_session(
                    &session,
                    &target,
                    &delivery.message,
                    self.config.send_mode,
                    client_request_id,
                )
                .await
            {
                Ok(ack) => {
                    return Ok(DeliveryReceipt {
                        requested_thread: delivery.thread.clone(),
                        delivered_thread: target,
                        client_request_id: client_request_id.to_string(),
                        ack,
                    });
                }
                Err(err) => {
                    if !matches!(err, T3CodeError::SessionChanged) {
                        dispatched_target = Some(target);
                    }
                    if let Some(&wait) = waits.get(attempt).filter(|_| err.is_retryable()) {
                        tokio::time::sleep(wait).await;
                        attempt = attempt.saturating_add(1);
                        continue;
                    }
                    return Err(record_failure(delivery, stderr, err));
                }
            }
        }
    }
    fn sanitize_error(&self, err: T3CodeError) -> T3CodeError {
        let token = &self.config.bearer_token;
        match err {
            T3CodeError::ModesExceedDaemon {
                thread,
                thread_modes,
                daemon_modes,
            } => T3CodeError::ModesExceedDaemon {
                thread: token.redact_thread_id(thread),
                thread_modes,
                daemon_modes,
            },
            T3CodeError::ReadOnlyWithoutParent { thread } => T3CodeError::ReadOnlyWithoutParent {
                thread: token.redact_thread_id(thread),
            },
            T3CodeError::ParentCycle { thread } => T3CodeError::ParentCycle {
                thread: token.redact_thread_id(thread),
            },
            T3CodeError::ParentDepthExceeded { thread, max_hops } => {
                T3CodeError::ParentDepthExceeded {
                    thread: token.redact_thread_id(thread),
                    max_hops,
                }
            }
            T3CodeError::TargetChangedOnRetry {
                requested,
                previous,
                current,
            } => T3CodeError::TargetChangedOnRetry {
                requested: token.redact_thread_id(requested),
                previous: token.redact_thread_id(previous),
                current: token.redact_thread_id(current),
            },
            other => other,
        }
    }
}

fn record_failure(delivery: &Delivery, stderr: &mut impl Write, err: T3CodeError) -> T3CodeError {
    if let Err(io_error) = writeln!(stderr, "{}", delivery.failure().line()) {
        return T3CodeError::FailureRecordWrite {
            io_error,
            delivery_error: Box::new(err),
        };
    }
    err
}

fn utf16_len(value: &str) -> usize {
    value
        .chars()
        .map(char::len_utf16)
        .fold(0usize, usize::saturating_add)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_error_redacts_token_in_all_routing_error_variants() {
        let secret = "secret-routing-token-98765";
        let cfg = T3CodeConfig::new("http://127.0.0.1:3773/mcp", secret).unwrap();
        let adapter = T3CodeAdapter::new(cfg).unwrap();
        let tainted = ThreadId::new(format!("parent-{secret}")).unwrap();
        let clean = ThreadId::new("T-clean").unwrap();
        let modes = ThreadModes::new(RuntimeMode::FullAccess, InteractionMode::Default);
        let limit = ThreadModes::new(RuntimeMode::Auto, InteractionMode::Default);

        let variants = [
            T3CodeError::ModesExceedDaemon {
                thread: tainted.clone(),
                thread_modes: modes,
                daemon_modes: limit,
            },
            T3CodeError::ReadOnlyWithoutParent {
                thread: tainted.clone(),
            },
            T3CodeError::ParentCycle {
                thread: tainted.clone(),
            },
            T3CodeError::ParentDepthExceeded {
                thread: tainted.clone(),
                max_hops: MAX_PARENT_HOPS,
            },
            T3CodeError::TargetChangedOnRetry {
                requested: clean.clone(),
                previous: clean,
                current: tainted,
            },
        ];

        for variant in variants {
            let sanitized = adapter.sanitize_error(variant);
            let display = format!("{sanitized}");
            let debug = format!("{sanitized:?}");
            assert!(!display.contains(secret), "Display leaked token: {display}");
            assert!(!debug.contains(secret), "Debug leaked token: {debug}");
            assert!(display.contains("<redacted>"));
        }
    }
}
