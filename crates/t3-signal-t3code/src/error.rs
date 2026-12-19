//! Named error types of the T3 Code I/O adapter (design rule **Explicit Error Handling**).

use std::fmt;
use std::io;

use t3_signal_core::ThreadId;

use crate::modes::ThreadModes;

/// Configuration error when constructing [`crate::T3CodeConfig`] or [`crate::T3CodeAdapter`].
#[derive(Debug)]
pub enum ConfigError {
    /// A required environment variable was missing or empty.
    MissingEnv(&'static str),
    /// The T3 Code MCP server URL could not be parsed.
    InvalidUrl(url::ParseError),
    /// The T3 Code MCP server URL did not use `http` or `https`.
    UnsupportedScheme(String),
    /// The bearer token was empty or contained invalid HTTP header characters.
    InvalidBearerToken,
    /// The HTTP client could not be constructed.
    HttpClient(reqwest::Error),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingEnv(name) => write!(f, "missing or empty environment variable {name}"),
            Self::InvalidUrl(err) => write!(f, "invalid T3 Code MCP server URL: {err}"),
            Self::UnsupportedScheme(scheme) => {
                write!(
                    f,
                    "unsupported T3 Code MCP server URL scheme {scheme:?}: expected http or https"
                )
            }
            Self::InvalidBearerToken => {
                f.write_str("invalid T3 Code MCP bearer token: must be non-empty ASCII header text")
            }
            Self::HttpClient(err) => write!(f, "failed to construct HTTP client: {err}"),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidUrl(err) => Some(err),
            Self::HttpClient(err) => Some(err),
            Self::MissingEnv(_) | Self::UnsupportedScheme(_) | Self::InvalidBearerToken => None,
        }
    }
}

/// A failure raised while talking to the T3 Code MCP server or delivering a notification.
#[derive(Debug)]
pub enum T3CodeError {
    /// Transport-level HTTP failure (connection refused, DNS, TLS, timeout, broken stream).
    Transport(reqwest::Error),
    /// The MCP server responded with a non-success HTTP status code.
    HttpStatus {
        /// HTTP status code returned by the MCP server.
        status: u16,
        /// Short bounded excerpt of the response body, with credentials redacted.
        body: String,
    },
    /// The active MCP session generation changed between validation and dispatch on this attempt.
    SessionChanged,
    /// The MCP server returned an invalid or unexpected HTTP header value.
    InvalidHeader {
        /// Header name.
        name: &'static str,
        /// Description of what was invalid.
        detail: String,
    },
    /// The MCP server response exceeded the maximum allowed byte size.
    ResponseTooLarge {
        /// Maximum permitted response size in bytes.
        max_bytes: usize,
    },
    /// The MCP server returned a response body that was not valid JSON-RPC / MCP framing.
    Protocol {
        /// Description of the protocol violation.
        detail: String,
    },
    /// The MCP server returned a JSON-RPC 2.0 error object.
    JsonRpc {
        /// JSON-RPC error code.
        code: i64,
        /// JSON-RPC error message, with credentials redacted.
        message: String,
    },
    /// An MCP tool invocation returned `isError: true`.
    ToolError {
        /// Name of the MCP tool that reported an error.
        tool: &'static str,
        /// Optional structured error code returned by the tool, with credentials redacted.
        code: Option<String>,
        /// Error text reported by the tool, with credentials redacted.
        message: String,
    },
    /// An MCP tool returned a payload that did not match the expected JSON structure or identity.
    InvalidToolPayload {
        /// Name of the MCP tool whose payload failed to parse or validate.
        tool: &'static str,
        /// Description of the parse or validation failure.
        detail: String,
    },
    /// The target thread's modes are not within the daemon's modes (`REQ-T3-05`).
    ModesExceedDaemon {
        /// The thread whose modes exceeded the daemon's modes.
        thread: ThreadId,
        /// The thread's observed modes.
        thread_modes: ThreadModes,
        /// The daemon's allowed modes.
        daemon_modes: ThreadModes,
    },
    /// A `readOnly` thread had no `parentThreadId` to route the notification to (`REQ-T3-05`).
    ReadOnlyWithoutParent {
        /// The `readOnly` thread that lacked a parent.
        thread: ThreadId,
    },
    /// Following `parentThreadId` for a `readOnly` thread encountered a cycle (`REQ-T3-05`).
    ParentCycle {
        /// The thread where the cycle was detected.
        thread: ThreadId,
    },
    /// Following `parentThreadId` for a `readOnly` thread exceeded the maximum hop limit.
    ParentDepthExceeded {
        /// The originally requested `readOnly` thread.
        thread: ThreadId,
        /// Maximum number of parent hops allowed.
        max_hops: usize,
    },
    /// Revalidating eligibility before a retry resolved to a different destination thread than the
    /// one already messaged on an earlier attempt (for example, a thread became `readOnly`), so
    /// the adapter refused to post to a different destination under the same retry key.
    TargetChangedOnRetry {
        /// The subscription's originally requested thread.
        requested: ThreadId,
        /// The thread messaged on the previous attempt.
        previous: ThreadId,
        /// The thread resolved when revalidating before retry.
        current: ThreadId,
    },
    /// The notification message exceeded `REQ-T3-06`'s 120,000-character bound.
    MessageTooLong {
        /// Observed length in UTF-16 code units.
        length: usize,
        /// Maximum permitted length.
        max: usize,
    },
    /// Writing the `delivery failure line` to the provided stderr writer failed after delivery
    /// itself failed.
    FailureRecordWrite {
        /// The underlying I/O error writing the failure line.
        io_error: io::Error,
        /// The delivery error that triggered the failure line.
        delivery_error: Box<T3CodeError>,
    },
}

impl T3CodeError {
    /// Whether this failure is eligible for delivery retry (`REQ-WATCH-05`, `REQ-T3-04`).
    ///
    /// Local policy refusals (`REQ-T3-05` mode/parent/destination violations, `REQ-T3-06` length
    /// violation) are never retried and never result in an additional `t3_thread_send` call.
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::Transport(_)
            | Self::HttpStatus { .. }
            | Self::SessionChanged
            | Self::InvalidHeader { .. }
            | Self::ResponseTooLarge { .. }
            | Self::Protocol { .. }
            | Self::JsonRpc { .. }
            | Self::ToolError { .. }
            | Self::InvalidToolPayload { .. } => true,
            Self::ModesExceedDaemon { .. }
            | Self::ReadOnlyWithoutParent { .. }
            | Self::ParentCycle { .. }
            | Self::ParentDepthExceeded { .. }
            | Self::TargetChangedOnRetry { .. }
            | Self::MessageTooLong { .. }
            | Self::FailureRecordWrite { .. } => false,
        }
    }
}

impl fmt::Display for T3CodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(err) => write!(f, "T3 Code MCP transport error: {err}"),
            Self::HttpStatus { status, body } => {
                if body.is_empty() {
                    write!(f, "T3 Code MCP server returned HTTP {status}")
                } else {
                    write!(f, "T3 Code MCP server returned HTTP {status}: {body}")
                }
            }
            Self::SessionChanged => {
                f.write_str("T3 Code MCP session changed during delivery attempt")
            }
            Self::InvalidHeader { name, detail } => {
                write!(f, "invalid HTTP header {name}: {detail}")
            }
            Self::ResponseTooLarge { max_bytes } => {
                write!(
                    f,
                    "T3 Code MCP server response exceeded maximum size of {max_bytes} bytes"
                )
            }
            Self::Protocol { detail } => write!(f, "T3 Code MCP protocol error: {detail}"),
            Self::JsonRpc { code, message } => {
                write!(f, "T3 Code MCP JSON-RPC error {code}: {message}")
            }
            Self::ToolError {
                tool,
                code: Some(code),
                message,
            } => write!(f, "T3 Code MCP tool {tool} failed ({code}): {message}"),
            Self::ToolError {
                tool,
                code: None,
                message,
            } => write!(f, "T3 Code MCP tool {tool} failed: {message}"),
            Self::InvalidToolPayload { tool, detail } => {
                write!(f, "invalid payload from T3 Code MCP tool {tool}: {detail}")
            }
            Self::ModesExceedDaemon {
                thread,
                thread_modes,
                daemon_modes,
            } => write!(
                f,
                "thread {thread} modes ({thread_modes}) exceed daemon modes ({daemon_modes})"
            ),
            Self::ReadOnlyWithoutParent { thread } => {
                write!(f, "readOnly thread {thread} has no parentThreadId")
            }
            Self::ParentCycle { thread } => {
                write!(
                    f,
                    "cycle detected while following parent of thread {thread}"
                )
            }
            Self::ParentDepthExceeded { thread, max_hops } => write!(
                f,
                "parent chain for readOnly thread {thread} exceeded {max_hops} hops"
            ),
            Self::TargetChangedOnRetry {
                requested,
                previous,
                current,
            } => write!(
                f,
                "retry target for thread {requested} changed from {previous} to {current}"
            ),
            Self::MessageTooLong { length, max } => {
                write!(
                    f,
                    "notification message length {length} exceeds maximum {max}"
                )
            }
            Self::FailureRecordWrite {
                io_error,
                delivery_error,
            } => write!(
                f,
                "failed to write delivery failure line ({io_error}) after delivery error: {delivery_error}"
            ),
        }
    }
}

impl std::error::Error for T3CodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(err) => Some(err),
            Self::FailureRecordWrite { io_error, .. } => Some(io_error),
            Self::HttpStatus { .. }
            | Self::SessionChanged
            | Self::InvalidHeader { .. }
            | Self::ResponseTooLarge { .. }
            | Self::Protocol { .. }
            | Self::JsonRpc { .. }
            | Self::ToolError { .. }
            | Self::InvalidToolPayload { .. }
            | Self::ModesExceedDaemon { .. }
            | Self::ReadOnlyWithoutParent { .. }
            | Self::ParentCycle { .. }
            | Self::ParentDepthExceeded { .. }
            | Self::TargetChangedOnRetry { .. }
            | Self::MessageTooLong { .. } => None,
        }
    }
}
