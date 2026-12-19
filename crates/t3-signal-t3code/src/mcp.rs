//! Minimal MCP Streamable HTTP JSON-RPC 2.0 client for the T3 Code MCP server.
//!
//! Speaks the confirmed T3 Code MCP Streamable HTTP protocol:
//! 1. `initialize` (`protocolVersion: "2025-06-18"`), capturing `Mcp-Session-Id`.
//! 2. `notifications/initialized` with `Mcp-Session-Id`.
//! 3. `tools/call` with `Mcp-Session-Id`, handling both `application/json` and `text/event-stream`
//!    responses and re-initializing once if a session expires.
//!
//! Every untrusted server response is parsed into named [`T3CodeError`] variants with zero panics.

use std::sync::atomic::{AtomicU64, Ordering};

use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use t3_signal_core::ThreadId;
use tokio::sync::Mutex;
use url::Url;

use crate::config::{SendMode, T3CodeConfig};
use crate::error::{ConfigError, T3CodeError};
use crate::modes::{InteractionMode, RuntimeMode, ThreadInfo, ThreadModes};

const MCP_PROTOCOL_VERSION: &str = "2025-06-18";
const MCP_SESSION_ID_HEADER: &str = "Mcp-Session-Id";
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

#[derive(Debug, Default)]
struct SessionState {
    initialized: bool,
    session_id: Option<String>,
}

/// Stateful MCP Streamable HTTP client targeting one T3 Code MCP server endpoint.
#[derive(Debug)]
pub(crate) struct McpClient {
    http: reqwest::Client,
    endpoint: Url,
    auth_header: HeaderValue,
    environment_id: Option<String>,
    next_id: AtomicU64,
    session: Mutex<SessionState>,
}

impl McpClient {
    pub(crate) fn new(config: &T3CodeConfig) -> Result<Self, ConfigError> {
        let mut builder = reqwest::Client::builder().pool_idle_timeout(None);
        if let Some(timeout) = config.request_timeout {
            builder = builder.timeout(timeout);
        }
        let http = builder.build().map_err(ConfigError::HttpClient)?;
        let auth_header = config.bearer_token.authorization_header()?;
        Ok(Self {
            http,
            endpoint: config.endpoint.clone(),
            auth_header,
            environment_id: config.environment_id.clone(),
            next_id: AtomicU64::new(1),
            session: Mutex::new(SessionState::default()),
        })
    }

    /// Queries `orchestrator_capabilities` to learn the caller's `(runtimeMode, interactionMode)`.
    pub(crate) async fn read_caller_modes(&self) -> Result<ThreadModes, T3CodeError> {
        let mut args = serde_json::Map::new();
        if let Some(env_id) = &self.environment_id {
            args.insert("environmentId".to_string(), Value::String(env_id.clone()));
        }
        let payload: CapabilitiesPayload = self
            .call_tool("orchestrator_capabilities", Value::Object(args))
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
            .call_tool("t3_thread_read", Value::Object(args))
            .await?;
        let parsed_thread_id = ThreadId::new(payload.thread.thread_id).map_err(|_| {
            T3CodeError::InvalidToolPayload {
                tool: "t3_thread_read",
                detail: "response thread.threadId was empty".to_string(),
            }
        })?;
        let parent_thread_id =
            match payload.thread.parent_thread_id {
                Some(parent) if !parent.is_empty() => Some(ThreadId::new(parent).map_err(
                    |_| T3CodeError::InvalidToolPayload {
                        tool: "t3_thread_read",
                        detail: "response thread.parentThreadId was empty".to_string(),
                    },
                )?),
                _ => None,
            };
        Ok(ThreadInfo {
            thread_id: parsed_thread_id,
            modes: ThreadModes::new(payload.thread.runtime_mode, payload.thread.interaction_mode),
            read_only: payload.thread.read_only.unwrap_or(false),
            parent_thread_id,
        })
    }

    /// Calls `t3_thread_send` with `threadId`, `message`, `mode`, and `clientRequestId`.
    pub(crate) async fn send_thread(
        &self,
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
            .call_tool("t3_thread_send", Value::Object(args))
            .await?;
        let ack_thread =
            ThreadId::new(payload.thread_id).map_err(|_| T3CodeError::InvalidToolPayload {
                tool: "t3_thread_send",
                detail: "response threadId was empty".to_string(),
            })?;
        Ok(SendAck {
            thread_id: ack_thread,
            message_id: payload.message_id,
            run_id: payload.run_id,
            task_id: payload.task_id,
            status: payload.status,
            delivery: payload.delivery,
        })
    }

    async fn call_tool<T: DeserializeOwned>(
        &self,
        tool: &'static str,
        arguments: Value,
    ) -> Result<T, T3CodeError> {
        let session_id = self.ensure_session(false).await?;
        match self
            .call_tool_once(tool, &arguments, session_id.as_deref())
            .await
        {
            Ok(value) => Ok(value),
            Err(err) if session_id.is_some() && is_session_expired_error(&err) => {
                let refreshed = self.ensure_session(true).await?;
                self.call_tool_once(tool, &arguments, refreshed.as_deref())
                    .await
            }
            Err(err) => Err(err),
        }
    }

    async fn ensure_session(&self, force_reinit: bool) -> Result<Option<String>, T3CodeError> {
        let mut guard = self.session.lock().await;
        if guard.initialized && !force_reinit {
            return Ok(guard.session_id.clone());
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
        let (headers, response) = self.post_rpc(&init_req, None).await?;
        let _init_result: Value = extract_rpc_result(response, id)?;
        let session_id = match headers.get(MCP_SESSION_ID_HEADER) {
            Some(raw) => {
                let text = raw.to_str().map_err(|err| T3CodeError::InvalidHeader {
                    name: MCP_SESSION_ID_HEADER,
                    detail: err.to_string(),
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
        self.post_notification(&notif, session_id.as_deref())
            .await?;

        guard.initialized = true;
        guard.session_id = session_id.clone();
        Ok(session_id)
    }

    async fn call_tool_once<T: DeserializeOwned>(
        &self,
        tool: &'static str,
        arguments: &Value,
        session_id: Option<&str>,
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
        let (_headers, response) = self.post_rpc(&req, session_id).await?;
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
    ) -> Result<(HeaderMap, JsonRpcResponse), T3CodeError> {
        let headers = self.request_headers(session_id)?;
        let resp = self
            .http
            .post(self.endpoint.clone())
            .headers(headers)
            .json(body)
            .send()
            .await
            .map_err(T3CodeError::Transport)?;

        let status = resp.status();
        let resp_headers = resp.headers().clone();
        let text = resp.text().await.map_err(T3CodeError::Transport)?;

        if !status.is_success() {
            // T3 Code may return HTTP 400 with a JSON-RPC error object (for example missing
            // `Mcp-Session-Id`). Surface the JSON-RPC error when present; otherwise HTTP status.
            if let Ok(rpc) = serde_json::from_str::<JsonRpcResponse>(&text)
                && let Some(err) = rpc.error
            {
                return Err(T3CodeError::JsonRpc {
                    code: err.code,
                    message: err.message,
                });
            }
            return Err(T3CodeError::HttpStatus {
                status: status.as_u16(),
                body: truncate_utf8(&text, MAX_ERROR_BODY_BYTES),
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
            parse_sse_rpc_response(&text, body.id)?
        } else {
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
    ) -> Result<(), T3CodeError> {
        let headers = self.request_headers(session_id)?;
        let resp = self
            .http
            .post(self.endpoint.clone())
            .headers(headers)
            .json(body)
            .send()
            .await
            .map_err(T3CodeError::Transport)?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.map_err(T3CodeError::Transport)?;
            return Err(T3CodeError::HttpStatus {
                status: status.as_u16(),
                body: truncate_utf8(&text, MAX_ERROR_BODY_BYTES),
            });
        }
        Ok(())
    }

    fn request_headers(&self, session_id: Option<&str>) -> Result<HeaderMap, T3CodeError> {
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
        Ok(headers)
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
struct JsonRpcResponse {
    jsonrpc: Option<String>,
    id: Option<Value>,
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

fn extract_rpc_result(response: JsonRpcResponse, expected_id: u64) -> Result<Value, T3CodeError> {
    if let Some(version) = &response.jsonrpc
        && version != "2.0"
    {
        return Err(T3CodeError::Protocol {
            detail: format!("unexpected jsonrpc version {version:?}"),
        });
    }
    if let Some(err) = response.error {
        return Err(T3CodeError::JsonRpc {
            code: err.code,
            message: err.message,
        });
    }
    match response.id.as_ref().and_then(Value::as_u64) {
        Some(actual) if actual == expected_id => {}
        other => {
            return Err(T3CodeError::Protocol {
                detail: format!(
                    "mismatched JSON-RPC response id: expected {expected_id}, got {other:?}"
                ),
            });
        }
    }
    response.result.ok_or_else(|| T3CodeError::Protocol {
        detail: "JSON-RPC response contained neither result nor error".to_string(),
    })
}

fn parse_sse_rpc_response(body: &str, expected_id: u64) -> Result<JsonRpcResponse, T3CodeError> {
    let mut data_lines: Vec<&str> = Vec::new();
    let mut candidate: Option<JsonRpcResponse> = None;

    for raw_line in body.lines().chain(std::iter::once("")) {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            if !data_lines.is_empty() {
                let payload = data_lines.join("\n");
                data_lines.clear();
                let parsed: JsonRpcResponse =
                    serde_json::from_str(&payload).map_err(|err| T3CodeError::Protocol {
                        detail: format!("malformed JSON-RPC event in SSE stream: {err}"),
                    })?;
                if parsed.id.as_ref().and_then(Value::as_u64) == Some(expected_id)
                    || parsed.error.is_some()
                {
                    return Ok(parsed);
                }
                if candidate.is_none() {
                    candidate = Some(parsed);
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
        }
    }

    candidate.ok_or_else(|| T3CodeError::Protocol {
        detail: "SSE stream contained no JSON-RPC response message".to_string(),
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
        } => {
            let lower = message.to_ascii_lowercase();
            lower.contains("session")
        }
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
