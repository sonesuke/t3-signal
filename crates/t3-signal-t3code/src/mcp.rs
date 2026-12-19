//! Minimal MCP Streamable HTTP JSON-RPC 2.0 client for the T3 Code MCP server.
//!
//! Speaks the confirmed T3 Code MCP Streamable HTTP protocol:
//! 1. `initialize` (`protocolVersion: "2025-06-18"`), capturing `Mcp-Session-Id`.
//! 2. `notifications/initialized` with `Mcp-Session-Id`.
//! 3. `tools/call` with `Mcp-Session-Id`, reading both `application/json` and `text/event-stream`
//!    responses incrementally under a strict byte bound and finishing SSE as soon as the matching
//!    complete event arrives.
//!
//! When a server reports an expired session, the client invalidates its cached session and returns
//! the error to the caller so the delivery loop accounts for the rejection within its retry budget.
//! Every untrusted server response is parsed into named [`T3CodeError`] variants with zero panics
//! and with any reflected bearer token redacted before formatting or returning errors.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use t3_signal_core::ThreadId;
use tokio::sync::Mutex;
use url::Url;

use crate::config::{BearerToken, SendMode, T3CodeConfig};
use crate::error::{ConfigError, T3CodeError};
use crate::modes::{InteractionMode, RuntimeMode, ThreadInfo, ThreadModes};

const MCP_PROTOCOL_VERSION: &str = "2025-06-18";
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 2] = ["2025-06-18", "2025-03-26"];
const MCP_SESSION_ID_HEADER: &str = "Mcp-Session-Id";
const MCP_PROTOCOL_VERSION_HEADER: &str = "MCP-Protocol-Version";
const MAX_ERROR_BODY_BYTES: usize = 512;

/// Successful acknowledgement returned by `t3_thread_send`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendAck {
    /// The thread id accepted by T3 Code.
    pub thread_id: ThreadId,
    /// Identifier of the posted message.
    pub message_id: String,
    /// Identifier of the run created or steered by the post.
    pub run_id: String,
    /// Optional task identifier returned when messaging a finished child thread.
    pub task_id: Option<String>,
    /// Thread status after accepting the message.
    pub status: String,
    /// Delivery disposition (`started`, `queued`, `steered`, or `restarted`).
    pub delivery: String,
}

#[derive(Default)]
struct SessionState {
    initialized: bool,
    generation: u64,
    session_id: Option<String>,
    protocol_version: Option<String>,
}

impl fmt::Debug for SessionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionState")
            .field("initialized", &self.initialized)
            .field("generation", &self.generation)
            .field(
                "session_id",
                &self.session_id.as_ref().map(|_| "<redacted>"),
            )
            .field("protocol_version", &self.protocol_version)
            .finish()
    }
}

/// Snapshot of one initialized MCP session generation used to bind discovery, routing, and
/// dispatch within a single delivery attempt.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SessionHandle {
    generation: u64,
    session_id: Option<String>,
    protocol_version: String,
}

impl fmt::Debug for SessionHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionHandle")
            .field("generation", &self.generation)
            .field(
                "session_id",
                &self.session_id.as_ref().map(|_| "<redacted>"),
            )
            .field("protocol_version", &self.protocol_version)
            .finish()
    }
}

/// Stateful MCP Streamable HTTP client targeting one T3 Code MCP server endpoint.
#[derive(Debug)]
pub(crate) struct McpClient {
    http: reqwest::Client,
    endpoint: Url,
    bearer_token: BearerToken,
    auth_header: HeaderValue,
    environment_id: Option<String>,
    max_response_bytes: usize,
    next_id: AtomicU64,
    session: Mutex<SessionState>,
}

impl McpClient {
    pub(crate) fn new(config: &T3CodeConfig) -> Result<Self, ConfigError> {
        let mut builder = reqwest::Client::builder()
            .pool_idle_timeout(None)
            .redirect(reqwest::redirect::Policy::none());
        if let Some(timeout) = config.request_timeout {
            builder = builder.timeout(timeout);
        }
        let http = builder.build().map_err(ConfigError::HttpClient)?;
        let auth_header = config.bearer_token.authorization_header()?;
        Ok(Self {
            http,
            endpoint: config.endpoint.clone(),
            bearer_token: config.bearer_token.clone(),
            auth_header,
            environment_id: config.environment_id.clone(),
            max_response_bytes: config.max_response_bytes,
            next_id: AtomicU64::new(1),
            session: Mutex::new(SessionState::default()),
        })
    }

    /// Ensures an active MCP session exists and returns its generation handle.
    pub(crate) async fn acquire_session(&self) -> Result<SessionHandle, T3CodeError> {
        self.ensure_session().await
    }

    /// Queries `orchestrator_capabilities` to learn the caller's `(runtimeMode, interactionMode)`.
    pub(crate) async fn read_caller_modes(&self) -> Result<ThreadModes, T3CodeError> {
        let session = self.ensure_session().await?;
        self.read_caller_modes_in_session(&session).await
    }

    /// Queries `orchestrator_capabilities` bound to `session`.
    pub(crate) async fn read_caller_modes_in_session(
        &self,
        session: &SessionHandle,
    ) -> Result<ThreadModes, T3CodeError> {
        let mut args = serde_json::Map::new();
        if let Some(env_id) = &self.environment_id {
            args.insert("environmentId".to_string(), Value::String(env_id.clone()));
        }
        let payload: CapabilitiesPayload = self
            .call_tool_in_session(session, "orchestrator_capabilities", Value::Object(args))
            .await?;
        Ok(ThreadModes::new(
            payload.runtime_mode,
            payload.interaction_mode,
        ))
    }

    /// Calls `t3_thread_read` (`limit: 1`) to inspect a thread's modes, `readOnly` flag, and parent.
    pub(crate) async fn read_thread(
        &self,
        thread_id: &ThreadId,
    ) -> Result<ThreadInfo, T3CodeError> {
        let session = self.ensure_session().await?;
        self.read_thread_in_session(&session, thread_id).await
    }

    /// Calls `t3_thread_read` (`limit: 1`) bound to `session`.
    pub(crate) async fn read_thread_in_session(
        &self,
        session: &SessionHandle,
        thread_id: &ThreadId,
    ) -> Result<ThreadInfo, T3CodeError> {
        let mut args = serde_json::Map::new();
        args.insert(
            "threadId".to_string(),
            Value::String(thread_id.as_str().to_string()),
        );
        args.insert("limit".to_string(), Value::from(1));
        if let Some(env_id) = &self.environment_id {
            args.insert("environmentId".to_string(), Value::String(env_id.clone()));
        }
        let payload: ThreadReadPayload = self
            .call_tool_in_session(session, "t3_thread_read", Value::Object(args))
            .await?;
        let parsed_thread_id = ThreadId::new(payload.thread.thread_id).map_err(|_| {
            T3CodeError::InvalidToolPayload {
                tool: "t3_thread_read",
                detail: "response thread.threadId was empty".to_string(),
            }
        })?;
        if parsed_thread_id != *thread_id {
            return Err(self.redact_error(T3CodeError::InvalidToolPayload {
                tool: "t3_thread_read",
                detail: format!(
                    "response thread.threadId {parsed_thread_id} did not match requested threadId {thread_id}"
                ),
            }));
        }
        let parent_thread_id = match payload.thread.parent_thread_id {
            Some(parent) if !parent.is_empty() => {
                if self.bearer_token.is_present_in(&parent) {
                    return Err(T3CodeError::InvalidToolPayload {
                        tool: "t3_thread_read",
                        detail: "response thread.parentThreadId contained redacted credential"
                            .to_string(),
                    });
                }
                Some(
                    ThreadId::new(parent).map_err(|_| T3CodeError::InvalidToolPayload {
                        tool: "t3_thread_read",
                        detail: "response thread.parentThreadId was empty".to_string(),
                    })?,
                )
            }
            _ => None,
        };
        Ok(ThreadInfo {
            thread_id: parsed_thread_id,
            modes: ThreadModes::new(payload.thread.runtime_mode, payload.thread.interaction_mode),
            read_only: payload.thread.read_only.unwrap_or(false),
            parent_thread_id,
        })
    }

    /// Calls `t3_thread_send` bound to `session` with `threadId`, `message`, `mode`, and
    /// `clientRequestId`.
    pub(crate) async fn send_thread_in_session(
        &self,
        session: &SessionHandle,
        thread_id: &ThreadId,
        message: &str,
        mode: SendMode,
        client_request_id: &str,
    ) -> Result<SendAck, T3CodeError> {
        let mut args = serde_json::Map::new();
        args.insert(
            "threadId".to_string(),
            Value::String(thread_id.as_str().to_string()),
        );
        args.insert("message".to_string(), Value::String(message.to_string()));
        args.insert(
            "mode".to_string(),
            serde_json::to_value(mode).map_err(|err| T3CodeError::Protocol {
                detail: format!("failed to serialize send mode: {err}"),
            })?,
        );
        args.insert(
            "clientRequestId".to_string(),
            Value::String(client_request_id.to_string()),
        );
        if let Some(env_id) = &self.environment_id {
            args.insert("environmentId".to_string(), Value::String(env_id.clone()));
        }
        let payload: ThreadSendPayload = self
            .call_tool_in_session(session, "t3_thread_send", Value::Object(args))
            .await?;
        let ack_thread =
            ThreadId::new(payload.thread_id).map_err(|_| T3CodeError::InvalidToolPayload {
                tool: "t3_thread_send",
                detail: "response threadId was empty".to_string(),
            })?;
        if ack_thread != *thread_id {
            return Err(self.redact_error(T3CodeError::InvalidToolPayload {
                tool: "t3_thread_send",
                detail: format!(
                    "response threadId {ack_thread} did not match sent threadId {thread_id}"
                ),
            }));
        }
        Ok(SendAck {
            thread_id: ack_thread,
            message_id: self.bearer_token.redact(&payload.message_id),
            run_id: self.bearer_token.redact(&payload.run_id),
            task_id: payload.task_id.map(|t| self.bearer_token.redact(&t)),
            status: self.bearer_token.redact(&payload.status),
            delivery: self.bearer_token.redact(&payload.delivery),
        })
    }

    async fn call_tool_in_session<T: DeserializeOwned>(
        &self,
        session: &SessionHandle,
        tool: &'static str,
        arguments: Value,
    ) -> Result<T, T3CodeError> {
        {
            let guard = self.session.lock().await;
            if !guard.initialized || guard.generation != session.generation {
                return Err(T3CodeError::SessionChanged);
            }
        }
        match self
            .call_tool_once(
                tool,
                &arguments,
                session.session_id.as_deref(),
                &session.protocol_version,
            )
            .await
        {
            Ok(value) => Ok(value),
            Err(err) => {
                if session.session_id.is_some() && is_session_expired_error(&err) {
                    self.invalidate_session(&session.session_id).await;
                }
                Err(self.redact_error(err))
            }
        }
    }

    async fn invalidate_session(&self, expired: &Option<String>) {
        let mut guard = self.session.lock().await;
        if guard.session_id == *expired {
            guard.initialized = false;
            guard.session_id = None;
            guard.protocol_version = None;
        }
    }

    async fn invalidate_session_str(&self, expired: &str) {
        let mut guard = self.session.lock().await;
        if guard.session_id.as_deref() == Some(expired) {
            guard.initialized = false;
            guard.session_id = None;
            guard.protocol_version = None;
        }
    }

    async fn ensure_session(&self) -> Result<SessionHandle, T3CodeError> {
        let mut guard = self.session.lock().await;
        if guard.initialized
            && let Some(protocol_version) = &guard.protocol_version
        {
            return Ok(SessionHandle {
                generation: guard.generation,
                session_id: guard.session_id.clone(),
                protocol_version: protocol_version.clone(),
            });
        }
        let id = self.next_request_id();
        let init_req = JsonRpcRequest {
            jsonrpc: "2.0",
            id,
            method: "initialize",
            params: json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {
                    "name": "t3-signal",
                    "version": env!("CARGO_PKG_VERSION"),
                },
            }),
        };
        let (headers, response) = self
            .post_rpc(&init_req, None, None)
            .await
            .map_err(|err| self.redact_error(err))?;
        let raw_init_result: Value =
            extract_rpc_result(response, id).map_err(|err| self.redact_error(err))?;
        let init_result: InitializeResult =
            serde_json::from_value(raw_init_result).map_err(|err| {
                self.redact_error(T3CodeError::Protocol {
                    detail: format!("malformed initialize result: {err}"),
                })
            })?;
        if !SUPPORTED_PROTOCOL_VERSIONS.contains(&init_result.protocol_version.as_str()) {
            return Err(self.redact_error(T3CodeError::Protocol {
                detail: format!(
                    "unsupported MCP protocolVersion {:?}",
                    init_result.protocol_version
                ),
            }));
        }
        let protocol_version = init_result.protocol_version;
        let session_id = match headers.get(MCP_SESSION_ID_HEADER) {
            Some(raw) => {
                let text = raw.to_str().map_err(|err| {
                    self.redact_error(T3CodeError::InvalidHeader {
                        name: MCP_SESSION_ID_HEADER,
                        detail: err.to_string(),
                    })
                })?;
                if text.is_empty() {
                    return Err(T3CodeError::InvalidHeader {
                        name: MCP_SESSION_ID_HEADER,
                        detail: "header was empty".to_string(),
                    });
                }
                Some(text.to_string())
            }
            None => None,
        };

        let notif = JsonRpcNotification {
            jsonrpc: "2.0",
            method: "notifications/initialized",
        };
        self.post_notification(&notif, session_id.as_deref(), Some(&protocol_version))
            .await
            .map_err(|err| self.redact_error(err))?;

        guard.initialized = true;
        guard.generation = guard.generation.wrapping_add(1);
        guard.session_id = session_id.clone();
        guard.protocol_version = Some(protocol_version.clone());
        Ok(SessionHandle {
            generation: guard.generation,
            session_id,
            protocol_version,
        })
    }

    async fn call_tool_once<T: DeserializeOwned>(
        &self,
        tool: &'static str,
        arguments: &Value,
        session_id: Option<&str>,
        protocol_version: &str,
    ) -> Result<T, T3CodeError> {
        let id = self.next_request_id();
        let req = JsonRpcRequest {
            jsonrpc: "2.0",
            id,
            method: "tools/call",
            params: json!({
                "name": tool,
                "arguments": arguments,
            }),
        };
        let (_headers, response) = self
            .post_rpc(&req, session_id, Some(protocol_version))
            .await?;
        let raw_result = extract_rpc_result(response, id)?;
        let call_result: ToolCallResult =
            serde_json::from_value(raw_result).map_err(|err| T3CodeError::InvalidToolPayload {
                tool,
                detail: format!("failed to parse MCP tools/call result envelope: {err}"),
            })?;

        if call_result.is_error.unwrap_or(false) {
            let text = first_text_content(&call_result.content)
                .unwrap_or("tool returned isError=true without text content");
            let (code, message) = parse_tool_error_text(text);
            return Err(T3CodeError::ToolError {
                tool,
                code,
                message,
            });
        }

        if let Some(structured) = call_result.structured_content
            && !structured.is_null()
        {
            return serde_json::from_value(structured).map_err(|err| {
                T3CodeError::InvalidToolPayload {
                    tool,
                    detail: format!("failed to parse structuredContent: {err}"),
                }
            });
        }

        let text = first_text_content(&call_result.content).ok_or_else(|| {
            T3CodeError::InvalidToolPayload {
                tool,
                detail: "MCP tools/call result contained no text content item".to_string(),
            }
        })?;
        serde_json::from_str(text).map_err(|err| T3CodeError::InvalidToolPayload {
            tool,
            detail: format!("failed to parse tool JSON text: {err}"),
        })
    }

    async fn post_rpc(
        &self,
        body: &JsonRpcRequest<'_>,
        session_id: Option<&str>,
        protocol_version: Option<&str>,
    ) -> Result<(HeaderMap, JsonRpcResponse), T3CodeError> {
        let headers = self.request_headers(session_id, protocol_version)?;
        let mut resp = self
            .http
            .post(self.endpoint.clone())
            .headers(headers)
            .json(body)
            .send()
            .await
            .map_err(T3CodeError::Transport)?;

        let status = resp.status();
        let resp_headers = resp.headers().clone();

        if !status.is_success() {
            // Per MCP Streamable HTTP, HTTP 404 signals session expiration regardless of body
            // framing or size: invalidate the cached session immediately before any fallible body
            // read so an oversized or truncated 404 body cannot keep a stale session alive.
            if status == reqwest::StatusCode::NOT_FOUND
                && let Some(sid) = session_id
            {
                self.invalidate_session_str(sid).await;
            }
            let text = read_body_bounded(&mut resp, self.max_response_bytes).await?;
            // Preserve HttpStatus { status: 404 } for 404 responses; for other non-success codes
            // (such as HTTP 400 with a JSON-RPC error object), surface the JSON-RPC error only
            // when its id matches this request or is absent/null so a foreign-ID error cannot
            // falsely invalidate a valid session.
            if status != reqwest::StatusCode::NOT_FOUND
                && let Ok(rpc) = serde_json::from_str::<JsonRpcResponse>(&text)
                && let Some(err) = rpc.error
            {
                let matches_id = rpc.id.as_ref().and_then(Value::as_u64) == Some(body.id);
                let is_idless = rpc.id.as_ref().is_none_or(Value::is_null);
                if matches_id || is_idless {
                    return Err(self.redact_error(T3CodeError::JsonRpc {
                        code: err.code,
                        message: err.message,
                    }));
                }
            }
            let redacted = self.bearer_token.redact(&text);
            return Err(T3CodeError::HttpStatus {
                status: status.as_u16(),
                body: truncate_utf8(&redacted, MAX_ERROR_BODY_BYTES),
            });
        }

        let content_type = resp_headers
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let rpc = if content_type
            .to_ascii_lowercase()
            .contains("text/event-stream")
        {
            read_sse_rpc_response_bounded(&mut resp, body.id, self.max_response_bytes).await?
        } else {
            let text = read_body_bounded(&mut resp, self.max_response_bytes).await?;
            serde_json::from_str::<JsonRpcResponse>(&text).map_err(|err| T3CodeError::Protocol {
                detail: format!("malformed JSON-RPC response: {err}"),
            })?
        };
        Ok((resp_headers, rpc))
    }

    async fn post_notification(
        &self,
        body: &JsonRpcNotification<'_>,
        session_id: Option<&str>,
        protocol_version: Option<&str>,
    ) -> Result<(), T3CodeError> {
        let headers = self.request_headers(session_id, protocol_version)?;
        let mut resp = self
            .http
            .post(self.endpoint.clone())
            .headers(headers)
            .json(body)
            .send()
            .await
            .map_err(T3CodeError::Transport)?;
        let status = resp.status();
        if !status.is_success() {
            let text = read_body_bounded(&mut resp, self.max_response_bytes).await?;
            let redacted = self.bearer_token.redact(&text);
            return Err(T3CodeError::HttpStatus {
                status: status.as_u16(),
                body: truncate_utf8(&redacted, MAX_ERROR_BODY_BYTES),
            });
        }
        Ok(())
    }

    fn request_headers(
        &self,
        session_id: Option<&str>,
        protocol_version: Option<&str>,
    ) -> Result<HeaderMap, T3CodeError> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/json, text/event-stream"),
        );
        headers.insert(AUTHORIZATION, self.auth_header.clone());
        if let Some(sid) = session_id {
            let value = HeaderValue::from_str(sid).map_err(|err| T3CodeError::InvalidHeader {
                name: MCP_SESSION_ID_HEADER,
                detail: err.to_string(),
            })?;
            headers.insert(MCP_SESSION_ID_HEADER, value);
        }
        if let Some(version) = protocol_version {
            let value =
                HeaderValue::from_str(version).map_err(|err| T3CodeError::InvalidHeader {
                    name: MCP_PROTOCOL_VERSION_HEADER,
                    detail: err.to_string(),
                })?;
            headers.insert(MCP_PROTOCOL_VERSION_HEADER, value);
        }
        Ok(headers)
    }

    fn redact_error(&self, err: T3CodeError) -> T3CodeError {
        match err {
            T3CodeError::HttpStatus { status, body } => T3CodeError::HttpStatus {
                status,
                body: self.bearer_token.redact(&body),
            },
            T3CodeError::InvalidHeader { name, detail } => T3CodeError::InvalidHeader {
                name,
                detail: self.bearer_token.redact(&detail),
            },
            T3CodeError::Protocol { detail } => T3CodeError::Protocol {
                detail: self.bearer_token.redact(&detail),
            },
            T3CodeError::JsonRpc { code, message } => T3CodeError::JsonRpc {
                code,
                message: self.bearer_token.redact(&message),
            },
            T3CodeError::ToolError {
                tool,
                code,
                message,
            } => T3CodeError::ToolError {
                tool,
                code: code.map(|c| self.bearer_token.redact(&c)),
                message: self.bearer_token.redact(&message),
            },
            T3CodeError::InvalidToolPayload { tool, detail } => T3CodeError::InvalidToolPayload {
                tool,
                detail: self.bearer_token.redact(&detail),
            },
            other => other,
        }
    }

    fn next_request_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }
}

#[derive(Serialize)]
struct JsonRpcRequest<'a> {
    jsonrpc: &'static str,
    id: u64,
    method: &'a str,
    params: Value,
}

#[derive(Serialize)]
struct JsonRpcNotification<'a> {
    jsonrpc: &'static str,
    method: &'a str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitializeResult {
    protocol_version: String,
}

#[derive(Deserialize)]
struct JsonRpcResponse {
    jsonrpc: Option<String>,
    id: Option<Value>,
    #[serde(default)]
    method: Option<String>,
    result: Option<Value>,
    error: Option<JsonRpcErrorObject>,
}

#[derive(Deserialize)]
struct JsonRpcErrorObject {
    code: i64,
    message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToolCallResult {
    #[serde(default)]
    content: Vec<ToolContentItem>,
    #[serde(default)]
    is_error: Option<bool>,
    #[serde(default)]
    structured_content: Option<Value>,
}

#[derive(Deserialize)]
struct ToolContentItem {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CapabilitiesPayload {
    runtime_mode: RuntimeMode,
    interaction_mode: InteractionMode,
}

#[derive(Deserialize)]
struct ThreadReadPayload {
    thread: ThreadReadRecord,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadReadRecord {
    thread_id: String,
    runtime_mode: RuntimeMode,
    interaction_mode: InteractionMode,
    #[serde(default)]
    parent_thread_id: Option<String>,
    #[serde(default)]
    read_only: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadSendPayload {
    thread_id: String,
    message_id: String,
    run_id: String,
    #[serde(default)]
    task_id: Option<String>,
    status: String,
    delivery: String,
}

#[derive(Deserialize)]
struct StructuredToolError {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

async fn read_body_bounded(
    resp: &mut reqwest::Response,
    max_bytes: usize,
) -> Result<String, T3CodeError> {
    if let Some(content_len) = resp.content_length()
        && content_len > max_bytes as u64
    {
        return Err(T3CodeError::ResponseTooLarge { max_bytes });
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(T3CodeError::Transport)? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(T3CodeError::ResponseTooLarge { max_bytes });
        }
        buf.extend_from_slice(&chunk);
    }
    String::from_utf8(buf).map_err(|_| T3CodeError::Protocol {
        detail: "response body was not valid UTF-8".to_string(),
    })
}

struct SseParser {
    pending_line: Vec<u8>,
    data_lines: Vec<String>,
    skip_next_lf: bool,
    bom_checked: bool,
    bom_buf: [u8; 3],
    bom_len: usize,
}

impl SseParser {
    const fn new() -> Self {
        Self {
            pending_line: Vec::new(),
            data_lines: Vec::new(),
            skip_next_lf: false,
            bom_checked: false,
            bom_buf: [0; 3],
            bom_len: 0,
        }
    }

    fn feed(
        &mut self,
        bytes: &[u8],
        expected_id: u64,
    ) -> Result<Option<JsonRpcResponse>, T3CodeError> {
        let mut slice = bytes;
        if !self.bom_checked {
            let needed = 3usize.saturating_sub(self.bom_len);
            let take = slice.len().min(needed);
            for (idx, &b) in slice.iter().take(take).enumerate() {
                if let Some(slot) = self.bom_buf.get_mut(self.bom_len.saturating_add(idx)) {
                    *slot = b;
                }
            }
            self.bom_len = self.bom_len.saturating_add(take);
            slice = slice.get(take..).unwrap_or(&[]);
            if self.bom_len < 3
                && ![0xEF, 0xBB, 0xBF].starts_with(self.bom_buf.get(..self.bom_len).unwrap_or(&[]))
            {
                self.bom_checked = true;
                let prefix = self.bom_buf;
                let len = self.bom_len;
                if let Some(matched) =
                    self.feed_bytes(prefix.get(..len).unwrap_or(&[]), expected_id)?
                {
                    return Ok(Some(matched));
                }
            } else if self.bom_len == 3 {
                self.bom_checked = true;
                if self.bom_buf != [0xEF, 0xBB, 0xBF] {
                    let prefix = self.bom_buf;
                    if let Some(matched) = self.feed_bytes(&prefix, expected_id)? {
                        return Ok(Some(matched));
                    }
                }
            } else {
                return Ok(None);
            }
        }
        self.feed_bytes(slice, expected_id)
    }

    fn feed_bytes(
        &mut self,
        bytes: &[u8],
        expected_id: u64,
    ) -> Result<Option<JsonRpcResponse>, T3CodeError> {
        for &b in bytes {
            if self.skip_next_lf {
                self.skip_next_lf = false;
                if b == b'\n' {
                    continue;
                }
            }
            if b == b'\r' {
                self.skip_next_lf = true;
                if let Some(matched) = self.dispatch_line(expected_id)? {
                    return Ok(Some(matched));
                }
            } else if b == b'\n' {
                if let Some(matched) = self.dispatch_line(expected_id)? {
                    return Ok(Some(matched));
                }
            } else {
                self.pending_line.push(b);
            }
        }
        Ok(None)
    }

    fn dispatch_line(&mut self, expected_id: u64) -> Result<Option<JsonRpcResponse>, T3CodeError> {
        let line_bytes = std::mem::take(&mut self.pending_line);
        let line = std::str::from_utf8(&line_bytes).map_err(|_| T3CodeError::Protocol {
            detail: "SSE stream contained invalid UTF-8".to_string(),
        })?;
        process_sse_line(line, &mut self.data_lines, expected_id)
    }
}

async fn read_sse_rpc_response_bounded(
    resp: &mut reqwest::Response,
    expected_id: u64,
    max_bytes: usize,
) -> Result<JsonRpcResponse, T3CodeError> {
    let mut total_bytes = 0usize;
    let mut parser = SseParser::new();

    while let Some(chunk) = resp.chunk().await.map_err(T3CodeError::Transport)? {
        let remaining = max_bytes.saturating_sub(total_bytes);
        let overflowed = chunk.len() > remaining;
        let allowed = chunk.get(..chunk.len().min(remaining)).unwrap_or(&[]);
        total_bytes = total_bytes.saturating_add(allowed.len());

        if let Some(matched) = parser.feed(allowed, expected_id)? {
            return Ok(matched);
        }

        if overflowed {
            return Err(T3CodeError::ResponseTooLarge { max_bytes });
        }
    }

    // Per WHATWG SSE, any incomplete event not terminated by a blank line before EOF is discarded.
    Err(T3CodeError::Protocol {
        detail: format!(
            "SSE stream ended without a matching JSON-RPC response for id {expected_id}"
        ),
    })
}

fn process_sse_line(
    line: &str,
    data_lines: &mut Vec<String>,
    expected_id: u64,
) -> Result<Option<JsonRpcResponse>, T3CodeError> {
    if line.is_empty() {
        if !data_lines.is_empty() {
            let payload = data_lines.join("\n");
            data_lines.clear();
            let parsed: JsonRpcResponse =
                serde_json::from_str(&payload).map_err(|err| T3CodeError::Protocol {
                    detail: format!("malformed JSON-RPC event in SSE stream: {err}"),
                })?;
            // Server-initiated requests and notifications carry `method` and are never the
            // response to our pending client request, even when they share a numeric `id`.
            if parsed.method.is_some() {
                return Ok(None);
            }
            let matches_id = parsed.id.as_ref().and_then(Value::as_u64) == Some(expected_id);
            let is_idless_error =
                parsed.error.is_some() && parsed.id.as_ref().is_none_or(Value::is_null);
            if matches_id || is_idless_error {
                return Ok(Some(parsed));
            }
        }
        return Ok(None);
    }
    if let Some(rest) = line.strip_prefix("data:") {
        data_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
    }
    Ok(None)
}

fn extract_rpc_result(response: JsonRpcResponse, expected_id: u64) -> Result<Value, T3CodeError> {
    if let Some(version) = &response.jsonrpc
        && version != "2.0"
    {
        return Err(T3CodeError::Protocol {
            detail: format!("unexpected jsonrpc version {version:?}"),
        });
    }
    if response.method.is_some() {
        return Err(T3CodeError::Protocol {
            detail: "expected JSON-RPC response, received message with method".to_string(),
        });
    }
    let matches_id = response.id.as_ref().and_then(Value::as_u64) == Some(expected_id);
    let is_idless_error =
        response.error.is_some() && response.id.as_ref().is_none_or(Value::is_null);
    if !matches_id && !is_idless_error {
        return Err(T3CodeError::Protocol {
            detail: format!(
                "mismatched JSON-RPC response id: expected {expected_id}, got {:?}",
                response.id
            ),
        });
    }
    if let Some(err) = response.error {
        return Err(T3CodeError::JsonRpc {
            code: err.code,
            message: err.message,
        });
    }
    response.result.ok_or_else(|| T3CodeError::Protocol {
        detail: "JSON-RPC response contained neither result nor error".to_string(),
    })
}

fn first_text_content(content: &[ToolContentItem]) -> Option<&str> {
    content
        .iter()
        .find(|item| item.kind == "text")
        .and_then(|item| item.text.as_deref())
}

fn parse_tool_error_text(text: &str) -> (Option<String>, String) {
    if let Ok(parsed) = serde_json::from_str::<StructuredToolError>(text)
        && let Some(message) = parsed.message
    {
        return (parsed.code, message);
    }
    (None, text.to_string())
}

fn is_session_expired_error(err: &T3CodeError) -> bool {
    match err {
        T3CodeError::HttpStatus { status: 404, .. } => true,
        T3CodeError::JsonRpc {
            code: -32600,
            message,
        } => message.to_ascii_lowercase().contains("session"),
        _ => false,
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let next = idx.saturating_add(ch.len_utf8());
        if next > max_bytes {
            break;
        }
        end = next;
    }
    let mut out = text.get(..end).unwrap_or("").to_string();
    out.push('…');
    out
}
