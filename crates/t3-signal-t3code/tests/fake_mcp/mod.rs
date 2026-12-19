//! Local HTTP/1.1 fake T3 Code MCP server for integration tests.

#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use t3_signal_t3code::{InteractionMode, RuntimeMode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::time::Instant;

/// Thread metadata served by `t3_thread_read`.
#[derive(Debug, Clone)]
pub struct FakeThread {
    pub thread_id: String,
    pub runtime_mode: String,
    pub interaction_mode: String,
    pub read_only: Option<bool>,
    pub parent_thread_id: Option<String>,
}

impl FakeThread {
    pub fn writable(
        thread_id: impl Into<String>,
        runtime_mode: RuntimeMode,
        interaction_mode: InteractionMode,
    ) -> Self {
        Self {
            thread_id: thread_id.into(),
            runtime_mode: runtime_mode.as_str().to_string(),
            interaction_mode: interaction_mode.as_str().to_string(),
            read_only: None,
            parent_thread_id: None,
        }
    }

    pub fn read_only(
        thread_id: impl Into<String>,
        runtime_mode: RuntimeMode,
        interaction_mode: InteractionMode,
        parent_thread_id: Option<&str>,
    ) -> Self {
        Self {
            thread_id: thread_id.into(),
            runtime_mode: runtime_mode.as_str().to_string(),
            interaction_mode: interaction_mode.as_str().to_string(),
            read_only: Some(true),
            parent_thread_id: parent_thread_id.map(str::to_string),
        }
    }
}

/// Scripted server reply for `notifications/initialized`.
#[derive(Debug, Clone)]
pub enum InitializedBehavior {
    Accept,
    HttpError { status: u16, body: String },
    OversizedChunkedError { status: u16, total_bytes: usize },
}

/// Scripted server reply for one `t3_thread_send` call.
#[derive(Debug, Clone)]
pub enum SendBehavior {
    AcceptJson,
    AcceptSse,
    /// Sends a valid chunked SSE acknowledgement and holds the TCP connection open until server drop.
    AcceptSseKeepOpen,
    /// Sends a chunked SSE stream containing an error for `foreign_id` followed by the matching
    /// acknowledgement, and holds the TCP connection open until server drop.
    AcceptSseWithPrefixedForeignErrorKeepOpen {
        foreign_id: u64,
    },
    /// Sends a valid acknowledgement claiming a different `threadId`.
    AcceptWithThreadId(String),
    /// Returns an HTTP redirect (for example 307 or 308) with a `Location` header.
    Redirect {
        status: u16,
        location: String,
    },
    ToolError {
        code: Option<String>,
        message: String,
    },
    JsonRpcError {
        code: i64,
        message: String,
    },
    HttpError {
        status: u16,
        body: String,
    },
    /// Fails with HTTP 503 and replaces the thread record for subsequent `t3_thread_read` calls.
    Fail503AndMutateThread(FakeThread),
    RawResponse {
        status: u16,
        content_type: String,
        body: String,
    },
    /// Streams a chunked body without `Content-Length` exceeding `total_bytes`.
    OversizedChunked {
        status: u16,
        content_type: String,
        total_bytes: usize,
    },
    MismatchedId,
    EmptyContent,
    MalformedToolJson,
    ExpireSessionOnce,
    /// Invalidates the active session and returns HTTP 404 carrying a JSON-RPC error envelope.
    ExpireSessionWithJsonRpc404 {
        code: i64,
        message: String,
    },
    /// Invalidates the active session, lowers caller modes, and returns HTTP 404.
    ExpireSessionAndSetCallerModes {
        runtime_mode: RuntimeMode,
        interaction_mode: InteractionMode,
    },
    /// Invalidates the active session and streams an oversized chunked HTTP 404 JSON-RPC body.
    ExpireSessionWithOversized404 {
        total_bytes: usize,
    },
    /// Sends an SSE stream containing only an error for `foreign_id` followed by EOF (session stays valid).
    ForeignSseErrorOnly {
        foreign_id: u64,
        code: i64,
        message: String,
    },
    /// Sends a successful SSE acknowledgement followed by a large trailing comment pushing total
    /// size past `max_response_bytes`, either in one chunk or split right after the event.
    AcceptSseWithTrailingComment {
        comment_bytes: usize,
        split_after_event: bool,
    },
    /// Sends an SSE stream with a large leading comment BEFORE the matching event.
    SseLeadingCommentBeforeMatch {
        comment_bytes: usize,
    },
    /// Returns HTTP 400 with a JSON-RPC error carrying an explicit foreign request ID (session stays valid).
    Http400ForeignJsonRpcError {
        foreign_id: u64,
        code: i64,
        message: String,
    },
    /// Sends an SSE stream containing a server-initiated `ping` request with the exact same
    /// numeric `id` followed by the valid matching acknowledgement, keeping the stream open.
    AcceptSseWithSameIdPingKeepOpen,
    /// Sends an SSE stream with `data: <ack>\r\r` padded to end at `exact_event_end_bytes`,
    /// followed by `: more\n` in the same chunk.
    AcceptSseCrCrAtExactBudget {
        exact_event_end_bytes: usize,
    },
    /// Sends a multi-line SSE event with `\r\n` split across chunk boundaries plus trailing bytes.
    AcceptSseSplitCrlfWithTrailing {
        trailing_bytes: usize,
    },
    /// Sends `data: <matching ack><line_ending>` followed immediately by EOF (no blank line).
    SseIncompleteEventEof {
        line_ending: String,
    },
    /// Sends a successful acknowledgement with custom server-supplied ack fields.
    AcceptWithCustomAck {
        message_id: String,
        run_id: String,
        task_id: Option<String>,
        status: String,
        delivery: String,
    },
}

/// One HTTP request observed by the fake MCP server.
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub received_at: Instant,
    pub method: String,
    pub path: String,
    pub authorization: Option<String>,
    pub session_id: Option<String>,
    pub protocol_version: Option<String>,
    pub rpc_method: Option<String>,
    pub tool_name: Option<String>,
    pub tool_arguments: Option<Value>,
}

#[derive(Debug)]
struct ServerState {
    expected_token: String,
    unauthorized_body: String,
    session_id_override: Option<String>,
    negotiated_protocol_version: String,
    session_counter: u64,
    active_session: Option<String>,
    require_session: bool,
    caller_modes: (RuntimeMode, InteractionMode),
    threads: HashMap<String, FakeThread>,
    pause_read_once: Option<(String, Arc<Notify>, Arc<Notify>)>,
    initialized_behavior: InitializedBehavior,
    send_script: VecDeque<SendBehavior>,
    default_send: SendBehavior,
    records: Vec<RecordedRequest>,
}

enum DispatchAction {
    SingleResponse(Vec<u8>),
    DelayedSingleResponse {
        response: Vec<u8>,
        entered: Arc<Notify>,
        release: Arc<Notify>,
    },
    StreamChunked {
        status: u16,
        content_type: String,
        chunks: Vec<Vec<u8>>,
        keep_open: bool,
    },
}

/// Running local fake MCP server.
pub struct FakeMcpServer {
    addr: SocketAddr,
    state: Arc<Mutex<ServerState>>,
    shutdown: Arc<Notify>,
    handle: tokio::task::JoinHandle<()>,
}

impl FakeMcpServer {
    pub async fn start(expected_token: impl Into<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local fake MCP port");
        let addr = listener.local_addr().expect("local addr");
        let state = Arc::new(Mutex::new(ServerState {
            expected_token: expected_token.into(),
            unauthorized_body: r#"{"error":"unauthorized"}"#.to_string(),
            session_id_override: None,
            negotiated_protocol_version: "2025-06-18".to_string(),
            session_counter: 0,
            active_session: None,
            require_session: true,
            caller_modes: (RuntimeMode::Auto, InteractionMode::Default),
            threads: HashMap::new(),
            pause_read_once: None,
            initialized_behavior: InitializedBehavior::Accept,
            send_script: VecDeque::new(),
            default_send: SendBehavior::AcceptJson,
            records: Vec::new(),
        }));
        let shutdown = Arc::new(Notify::new());
        let accept_state = Arc::clone(&state);
        let accept_shutdown = Arc::clone(&shutdown);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let conn_state = Arc::clone(&accept_state);
                let conn_shutdown = Arc::clone(&accept_shutdown);
                tokio::spawn(async move {
                    handle_connection(stream, conn_state, conn_shutdown).await;
                });
            }
        });
        Self {
            addr,
            state,
            shutdown,
            handle,
        }
    }

    pub fn url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    pub fn set_caller_modes(&self, runtime_mode: RuntimeMode, interaction_mode: InteractionMode) {
        self.state.lock().unwrap().caller_modes = (runtime_mode, interaction_mode);
    }

    pub fn set_unauthorized_body(&self, body: impl Into<String>) {
        self.state.lock().unwrap().unauthorized_body = body.into();
    }

    pub fn set_session_id_override(&self, session_id: impl Into<String>) {
        self.state.lock().unwrap().session_id_override = Some(session_id.into());
    }

    pub fn set_negotiated_protocol_version(&self, version: impl Into<String>) {
        self.state.lock().unwrap().negotiated_protocol_version = version.into();
    }

    /// Pauses the next `t3_thread_read` reply for `thread_id`: notifies `entered` once the read
    /// is received and waits for `release` before sending the HTTP response.
    pub fn pause_next_read_for(
        &self,
        thread_id: impl Into<String>,
        entered: Arc<Notify>,
        release: Arc<Notify>,
    ) {
        self.state.lock().unwrap().pause_read_once = Some((thread_id.into(), entered, release));
    }

    pub fn set_initialized_behavior(&self, behavior: InitializedBehavior) {
        self.state.lock().unwrap().initialized_behavior = behavior;
    }

    pub fn add_thread(&self, thread: FakeThread) {
        self.state
            .lock()
            .unwrap()
            .threads
            .insert(thread.thread_id.clone(), thread);
    }

    /// Registers a `t3_thread_read` entry under `lookup_key` whose returned `thread.threadId`
    /// may intentionally differ from `lookup_key` (for testing mismatch rejection).
    pub fn add_thread_under_key(&self, lookup_key: impl Into<String>, thread: FakeThread) {
        self.state
            .lock()
            .unwrap()
            .threads
            .insert(lookup_key.into(), thread);
    }

    pub fn set_default_send(&self, behavior: SendBehavior) {
        self.state.lock().unwrap().default_send = behavior;
    }

    pub fn push_send_behaviors(&self, behaviors: impl IntoIterator<Item = SendBehavior>) {
        self.state.lock().unwrap().send_script.extend(behaviors);
    }

    pub fn recorded_requests(&self) -> Vec<RecordedRequest> {
        self.state.lock().unwrap().records.clone()
    }

    pub fn send_calls(&self) -> Vec<RecordedRequest> {
        self.state
            .lock()
            .unwrap()
            .records
            .iter()
            .filter(|r| r.tool_name.as_deref() == Some("t3_thread_send"))
            .cloned()
            .collect()
    }
}

impl Drop for FakeMcpServer {
    fn drop(&mut self) {
        self.shutdown.notify_waiters();
        self.handle.abort();
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    state: Arc<Mutex<ServerState>>,
    shutdown: Arc<Notify>,
) {
    let Some(req) = read_http_request(&mut stream).await else {
        return;
    };
    let received_at = Instant::now();
    match dispatch_request(&state, req, received_at) {
        DispatchAction::SingleResponse(response) => {
            let _ = stream.write_all(&response).await;
            let _ = stream.shutdown().await;
        }
        DispatchAction::DelayedSingleResponse {
            response,
            entered,
            release,
        } => {
            entered.notify_waiters();
            release.notified().await;
            let _ = stream.write_all(&response).await;
            let _ = stream.shutdown().await;
        }
        DispatchAction::StreamChunked {
            status,
            content_type,
            chunks,
            keep_open,
        } => {
            let header = format!(
                "HTTP/1.1 {status} {}\r\n\
                 Content-Type: {content_type}\r\n\
                 Transfer-Encoding: chunked\r\n\
                 Connection: close\r\n\r\n",
                reason_phrase(status)
            );
            if stream.write_all(header.as_bytes()).await.is_err() {
                return;
            }
            for chunk in chunks {
                let frame = format!("{:x}\r\n", chunk.len());
                if stream.write_all(frame.as_bytes()).await.is_err()
                    || stream.write_all(&chunk).await.is_err()
                    || stream.write_all(b"\r\n").await.is_err()
                {
                    return;
                }
            }
            let _ = stream.flush().await;
            if keep_open {
                shutdown.notified().await;
            } else {
                let _ = stream.write_all(b"0\r\n\r\n").await;
            }
            let _ = stream.shutdown().await;
        }
    }
}

struct RawHttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

async fn read_http_request(stream: &mut TcpStream) -> Option<RawHttpRequest> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }

    let content_length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let body_start = header_end + 4;
    while buf.len().saturating_sub(body_start) < content_length {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body_end = body_start.saturating_add(content_length).min(buf.len());
    Some(RawHttpRequest {
        method,
        path,
        headers,
        body: buf[body_start..body_end].to_vec(),
    })
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn dispatch_request(
    state: &Arc<Mutex<ServerState>>,
    req: RawHttpRequest,
    received_at: Instant,
) -> DispatchAction {
    let authorization = req.headers.get("authorization").cloned();
    let session_id = req.headers.get("mcp-session-id").cloned();
    let protocol_version = req.headers.get("mcp-protocol-version").cloned();
    let body_json: Option<Value> = serde_json::from_slice(&req.body).ok();
    let rpc_method = body_json
        .as_ref()
        .and_then(|v| v.get("method"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let rpc_id = body_json.as_ref().and_then(|v| v.get("id")).cloned();
    let tool_name = body_json
        .as_ref()
        .and_then(|v| v.get("params"))
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let tool_arguments = body_json
        .as_ref()
        .and_then(|v| v.get("params"))
        .and_then(|p| p.get("arguments"))
        .cloned();

    let mut guard = state.lock().unwrap();
    guard.records.push(RecordedRequest {
        received_at,
        method: req.method.clone(),
        path: req.path.clone(),
        authorization: authorization.clone(),
        session_id: session_id.clone(),
        protocol_version,
        rpc_method: rpc_method.clone(),
        tool_name: tool_name.clone(),
        tool_arguments: tool_arguments.clone(),
    });

    let expected_auth = format!("Bearer {}", guard.expected_token);
    if authorization.as_deref() != Some(expected_auth.as_str()) {
        let body = guard.unauthorized_body.clone();
        return DispatchAction::SingleResponse(http_response(401, "application/json", None, &body));
    }
    if req.path != "/mcp" {
        return DispatchAction::SingleResponse(http_response(404, "text/plain", None, "not found"));
    }

    match rpc_method.as_deref() {
        Some("initialize") => {
            guard.session_counter += 1;
            let sid = guard
                .session_id_override
                .clone()
                .unwrap_or_else(|| format!("session-{}", guard.session_counter));
            guard.active_session = Some(sid.clone());
            let body = json!({
                "jsonrpc": "2.0",
                "id": rpc_id.unwrap_or(json!(1)),
                "result": {
                    "protocolVersion": guard.negotiated_protocol_version,
                    "capabilities": { "tools": { "listChanged": true } },
                    "serverInfo": { "name": "T3 Code Fake", "version": "0.1.0" }
                }
            })
            .to_string();
            DispatchAction::SingleResponse(http_response(
                200,
                "application/json",
                Some(&sid),
                &body,
            ))
        }
        Some("notifications/initialized") => {
            if guard.require_session && session_id != guard.active_session {
                return DispatchAction::SingleResponse(http_response(
                    400,
                    "application/json",
                    None,
                    r#"{"error":"bad session"}"#,
                ));
            }
            match guard.initialized_behavior.clone() {
                InitializedBehavior::Accept => {
                    DispatchAction::SingleResponse(http_response(202, "application/json", None, ""))
                }
                InitializedBehavior::HttpError { status, body } => {
                    DispatchAction::SingleResponse(http_response(status, "text/plain", None, &body))
                }
                InitializedBehavior::OversizedChunkedError {
                    status,
                    total_bytes,
                } => DispatchAction::StreamChunked {
                    status,
                    content_type: "text/plain".to_string(),
                    chunks: chunked_fill(b'E', total_bytes),
                    keep_open: false,
                },
            }
        }
        Some("tools/call") => {
            if guard.require_session && session_id != guard.active_session {
                let body = json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id.unwrap_or(json!(0)),
                    "error": {
                        "code": -32600,
                        "message": "MCP-Session-Id header is required; send initialize to start a session"
                    }
                })
                .to_string();
                return DispatchAction::SingleResponse(http_response(
                    400,
                    "application/json",
                    None,
                    &body,
                ));
            }
            let id = rpc_id.unwrap_or(json!(0));
            match tool_name.as_deref() {
                Some("orchestrator_capabilities") => {
                    let (rm, im) = guard.caller_modes;
                    let text = json!({
                        "runtimeMode": rm.as_str(),
                        "interactionMode": im.as_str(),
                    })
                    .to_string();
                    DispatchAction::SingleResponse(tool_ok_json(id, &text))
                }
                Some("t3_thread_read") => {
                    let tid = tool_arguments
                        .as_ref()
                        .and_then(|a| a.get("threadId"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    match guard.threads.get(tid).cloned() {
                        Some(thread) => {
                            let text = json!({
                                "thread": {
                                    "threadId": thread.thread_id,
                                    "runtimeMode": thread.runtime_mode,
                                    "interactionMode": thread.interaction_mode,
                                    "readOnly": thread.read_only,
                                    "parentThreadId": thread.parent_thread_id,
                                },
                                "recentRuns": [],
                                "items": [],
                                "nextPosition": null,
                                "hasMore": false
                            })
                            .to_string();
                            let resp = tool_ok_json(id, &text);
                            if let Some((target_tid, entered, release)) =
                                guard.pause_read_once.take()
                            {
                                if target_tid == tid {
                                    return DispatchAction::DelayedSingleResponse {
                                        response: resp,
                                        entered,
                                        release,
                                    };
                                }
                                guard.pause_read_once = Some((target_tid, entered, release));
                            }
                            DispatchAction::SingleResponse(resp)
                        }
                        None => {
                            let text = json!({
                                "_tag": "OrchestratorMcpFailure",
                                "code": "thread_not_found",
                                "message": format!("Thread {tid} not found")
                            })
                            .to_string();
                            DispatchAction::SingleResponse(tool_err_json(id, &text))
                        }
                    }
                }
                Some("t3_thread_send") => {
                    let behavior = guard
                        .send_script
                        .pop_front()
                        .unwrap_or_else(|| guard.default_send.clone());
                    let tid = tool_arguments
                        .as_ref()
                        .and_then(|a| a.get("threadId"))
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    let make_ack = |ack_tid: &str| {
                        json!({
                            "threadId": ack_tid,
                            "messageId": "msg-1",
                            "runId": "run-1",
                            "taskId": null,
                            "status": "queued",
                            "delivery": "queued"
                        })
                        .to_string()
                    };
                    let ack_text = make_ack(tid);
                    match behavior {
                        SendBehavior::AcceptJson => {
                            DispatchAction::SingleResponse(tool_ok_json(id, &ack_text))
                        }
                        SendBehavior::AcceptSse => {
                            let rpc = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "content": [{ "type": "text", "text": ack_text }]
                                }
                            })
                            .to_string();
                            let sse = format!("event: message\ndata: {rpc}\n\n");
                            DispatchAction::SingleResponse(http_response(
                                200,
                                "text/event-stream",
                                None,
                                &sse,
                            ))
                        }
                        SendBehavior::AcceptSseKeepOpen => {
                            let rpc = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "content": [{ "type": "text", "text": ack_text }]
                                }
                            })
                            .to_string();
                            let sse = format!("event: message\ndata: {rpc}\n\n");
                            DispatchAction::StreamChunked {
                                status: 200,
                                content_type: "text/event-stream".to_string(),
                                chunks: vec![sse.into_bytes()],
                                keep_open: true,
                            }
                        }
                        SendBehavior::AcceptWithThreadId(other_tid) => {
                            DispatchAction::SingleResponse(tool_ok_json(id, &make_ack(&other_tid)))
                        }
                        SendBehavior::ToolError { code, message } => {
                            let text = json!({
                                "code": code,
                                "message": message,
                            })
                            .to_string();
                            DispatchAction::SingleResponse(tool_err_json(id, &text))
                        }
                        SendBehavior::JsonRpcError { code, message } => {
                            let body = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": { "code": code, "message": message }
                            })
                            .to_string();
                            DispatchAction::SingleResponse(http_response(
                                200,
                                "application/json",
                                None,
                                &body,
                            ))
                        }
                        SendBehavior::HttpError { status, body } => DispatchAction::SingleResponse(
                            http_response(status, "text/plain", None, &body),
                        ),
                        SendBehavior::Fail503AndMutateThread(updated) => {
                            guard.threads.insert(updated.thread_id.clone(), updated);
                            DispatchAction::SingleResponse(http_response(
                                503,
                                "text/plain",
                                None,
                                "temporarily unavailable",
                            ))
                        }
                        SendBehavior::RawResponse {
                            status,
                            content_type,
                            body,
                        } => DispatchAction::SingleResponse(http_response(
                            status,
                            &content_type,
                            None,
                            &body,
                        )),
                        SendBehavior::OversizedChunked {
                            status,
                            content_type,
                            total_bytes,
                        } => DispatchAction::StreamChunked {
                            status,
                            content_type,
                            chunks: chunked_fill(b'A', total_bytes),
                            keep_open: false,
                        },
                        SendBehavior::MismatchedId => {
                            let body = json!({
                                "jsonrpc": "2.0",
                                "id": 999_999,
                                "result": {
                                    "content": [{ "type": "text", "text": ack_text }]
                                }
                            })
                            .to_string();
                            DispatchAction::SingleResponse(http_response(
                                200,
                                "application/json",
                                None,
                                &body,
                            ))
                        }
                        SendBehavior::EmptyContent => {
                            let body = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "content": [] }
                            })
                            .to_string();
                            DispatchAction::SingleResponse(http_response(
                                200,
                                "application/json",
                                None,
                                &body,
                            ))
                        }
                        SendBehavior::MalformedToolJson => {
                            DispatchAction::SingleResponse(tool_ok_json(id, "{not json"))
                        }
                        SendBehavior::ExpireSessionOnce => {
                            guard.active_session = Some("expired-replaced".to_string());
                            DispatchAction::SingleResponse(http_response(
                                404,
                                "text/plain",
                                None,
                                "session expired",
                            ))
                        }
                        SendBehavior::ExpireSessionWithJsonRpc404 { code, message } => {
                            guard.active_session = Some("expired-replaced".to_string());
                            let body = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": { "code": code, "message": message }
                            })
                            .to_string();
                            DispatchAction::SingleResponse(http_response(
                                404,
                                "application/json",
                                None,
                                &body,
                            ))
                        }
                        SendBehavior::AcceptSseWithPrefixedForeignErrorKeepOpen { foreign_id } => {
                            let foreign_err = json!({
                                "jsonrpc": "2.0",
                                "id": foreign_id,
                                "error": { "code": -32000, "message": "unrelated request failed" }
                            })
                            .to_string();
                            let matching = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "content": [{ "type": "text", "text": ack_text }]
                                }
                            })
                            .to_string();
                            let sse = format!(
                                "event: message\ndata: {foreign_err}\n\nevent: message\ndata: {matching}\n\n"
                            );
                            DispatchAction::StreamChunked {
                                status: 200,
                                content_type: "text/event-stream".to_string(),
                                chunks: vec![sse.into_bytes()],
                                keep_open: true,
                            }
                        }
                        SendBehavior::Redirect { status, location } => {
                            DispatchAction::SingleResponse(http_redirect_response(
                                status, &location,
                            ))
                        }
                        SendBehavior::ExpireSessionAndSetCallerModes {
                            runtime_mode,
                            interaction_mode,
                        } => {
                            guard.active_session = Some("expired-replaced".to_string());
                            guard.caller_modes = (runtime_mode, interaction_mode);
                            DispatchAction::SingleResponse(http_response(
                                404,
                                "text/plain",
                                None,
                                "session expired",
                            ))
                        }
                        SendBehavior::ExpireSessionWithOversized404 { total_bytes } => {
                            guard.active_session = Some("expired-replaced".to_string());
                            let padding = "x".repeat(total_bytes);
                            let body = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": { "code": -32001, "message": format!("Session not found: {padding}") }
                            })
                            .to_string();
                            DispatchAction::StreamChunked {
                                status: 404,
                                content_type: "application/json".to_string(),
                                chunks: body.into_bytes().chunks(512).map(|c| c.to_vec()).collect(),
                                keep_open: false,
                            }
                        }
                        SendBehavior::ForeignSseErrorOnly {
                            foreign_id,
                            code,
                            message,
                        } => {
                            let foreign_err = json!({
                                "jsonrpc": "2.0",
                                "id": foreign_id,
                                "error": { "code": code, "message": message }
                            })
                            .to_string();
                            let sse = format!("event: message\ndata: {foreign_err}\n\n");
                            DispatchAction::SingleResponse(http_response(
                                200,
                                "text/event-stream",
                                None,
                                &sse,
                            ))
                        }
                        SendBehavior::AcceptWithCustomAck {
                            message_id,
                            run_id,
                            task_id,
                            status,
                            delivery,
                        } => {
                            let custom_ack = json!({
                                "threadId": tid,
                                "messageId": message_id,
                                "runId": run_id,
                                "taskId": task_id,
                                "status": status,
                                "delivery": delivery,
                            })
                            .to_string();
                            DispatchAction::SingleResponse(tool_ok_json(id, &custom_ack))
                        }
                        SendBehavior::AcceptSseWithTrailingComment {
                            comment_bytes,
                            split_after_event,
                        } => {
                            let rpc = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "content": [{ "type": "text", "text": ack_text }]
                                }
                            })
                            .to_string();
                            let event = format!("event: message\ndata: {rpc}\n\n");
                            // Include multi-byte UTF-8 characters so the budget cut may land inside one.
                            let comment = format!(": {}\n", "é".repeat(comment_bytes / 2 + 1));
                            let chunks = if split_after_event {
                                vec![event.into_bytes(), comment.into_bytes()]
                            } else {
                                let mut combined = event.into_bytes();
                                combined.extend_from_slice(comment.as_bytes());
                                vec![combined]
                            };
                            DispatchAction::StreamChunked {
                                status: 200,
                                content_type: "text/event-stream".to_string(),
                                chunks,
                                keep_open: false,
                            }
                        }
                        SendBehavior::SseLeadingCommentBeforeMatch { comment_bytes } => {
                            let rpc = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "content": [{ "type": "text", "text": ack_text }]
                                }
                            })
                            .to_string();
                            let comment = format!(": {}\n", "é".repeat(comment_bytes / 2 + 1));
                            let event = format!("event: message\ndata: {rpc}\n\n");
                            let mut combined = comment.into_bytes();
                            combined.extend_from_slice(event.as_bytes());
                            DispatchAction::StreamChunked {
                                status: 200,
                                content_type: "text/event-stream".to_string(),
                                chunks: vec![combined],
                                keep_open: false,
                            }
                        }
                        SendBehavior::Http400ForeignJsonRpcError {
                            foreign_id,
                            code,
                            message,
                        } => {
                            let body = json!({
                                "jsonrpc": "2.0",
                                "id": foreign_id,
                                "error": { "code": code, "message": message }
                            })
                            .to_string();
                            DispatchAction::SingleResponse(http_response(
                                400,
                                "application/json",
                                None,
                                &body,
                            ))
                        }
                        SendBehavior::AcceptSseWithSameIdPingKeepOpen => {
                            let ping = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "method": "ping"
                            })
                            .to_string();
                            let matching = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "content": [{ "type": "text", "text": ack_text }]
                                }
                            })
                            .to_string();
                            let sse = format!(
                                "event: message\ndata: {ping}\n\nevent: message\ndata: {matching}\n\n"
                            );
                            DispatchAction::StreamChunked {
                                status: 200,
                                content_type: "text/event-stream".to_string(),
                                chunks: vec![sse.into_bytes()],
                                keep_open: true,
                            }
                        }
                        SendBehavior::AcceptSseCrCrAtExactBudget {
                            exact_event_end_bytes,
                        } => {
                            let matching = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "content": [{ "type": "text", "text": ack_text }]
                                }
                            })
                            .to_string();
                            let event = format!("data: {matching}\r\r");
                            let pad_needed = exact_event_end_bytes.saturating_sub(event.len());
                            let prefix = if pad_needed >= 3 {
                                format!(": {}\r", "p".repeat(pad_needed - 3))
                            } else {
                                String::new()
                            };
                            let combined = format!("{prefix}{event}: more trailing bytes\n");
                            assert_eq!(prefix.len() + event.len(), exact_event_end_bytes);
                            DispatchAction::StreamChunked {
                                status: 200,
                                content_type: "text/event-stream".to_string(),
                                chunks: vec![combined.into_bytes()],
                                keep_open: false,
                            }
                        }
                        SendBehavior::AcceptSseSplitCrlfWithTrailing { trailing_bytes } => {
                            let line1 = format!(r#"{{"jsonrpc":"2.0","id":{id},"#);
                            let line2 = format!(
                                r#""result":{{"content":[{{"type":"text","text":{}}}]}}}}"#,
                                serde_json::to_string(&ack_text).unwrap()
                            );
                            let trailing = format!(": {}\n", "z".repeat(trailing_bytes));
                            // Split `\r\n` right across chunk boundaries:
                            // Chunk 1 ends with `\r`, Chunk 2 starts with `\n` and ends with `\r`,
                            // Chunk 3 starts with `\n\r`, Chunk 4 starts with `\n` + trailing bytes.
                            DispatchAction::StreamChunked {
                                status: 200,
                                content_type: "text/event-stream".to_string(),
                                chunks: vec![
                                    format!("data: {line1}\r").into_bytes(),
                                    format!("\ndata: {line2}\r").into_bytes(),
                                    b"\n\r".to_vec(),
                                    format!("\n{trailing}").into_bytes(),
                                ],
                                keep_open: false,
                            }
                        }
                        SendBehavior::SseIncompleteEventEof { line_ending } => {
                            let matching = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "content": [{ "type": "text", "text": ack_text }]
                                }
                            })
                            .to_string();
                            let sse = format!("data: {matching}{line_ending}");
                            DispatchAction::SingleResponse(http_response(
                                200,
                                "text/event-stream",
                                None,
                                &sse,
                            ))
                        }
                    }
                }
                other => {
                    let body = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32601, "message": format!("unknown tool {other:?}") }
                    })
                    .to_string();
                    DispatchAction::SingleResponse(http_response(
                        200,
                        "application/json",
                        None,
                        &body,
                    ))
                }
            }
        }
        other => {
            let body = json!({
                "jsonrpc": "2.0",
                "id": rpc_id.unwrap_or(json!(0)),
                "error": { "code": -32601, "message": format!("unknown method {other:?}") }
            })
            .to_string();
            DispatchAction::SingleResponse(http_response(200, "application/json", None, &body))
        }
    }
}

fn chunked_fill(byte: u8, total_bytes: usize) -> Vec<Vec<u8>> {
    const CHUNK_SIZE: usize = 4096;
    let mut chunks = Vec::new();
    let mut remaining = total_bytes;
    while remaining > 0 {
        let size = remaining.min(CHUNK_SIZE);
        chunks.push(vec![byte; size]);
        remaining -= size;
    }
    chunks
}

fn tool_ok_json(id: Value, text: &str) -> Vec<u8> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": text }]
        }
    })
    .to_string();
    http_response(200, "application/json", None, &body)
}

fn tool_err_json(id: Value, text: &str) -> Vec<u8> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": text }],
            "isError": true
        }
    })
    .to_string();
    http_response(200, "application/json", None, &body)
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

fn http_redirect_response(status: u16, location: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status} {}\r\n\
         Location: {location}\r\n\
         Content-Length: 0\r\n\
         Connection: close\r\n\r\n",
        reason_phrase(status)
    )
    .into_bytes()
}

fn http_response(status: u16, content_type: &str, session_id: Option<&str>, body: &str) -> Vec<u8> {
    let mut header = format!(
        "HTTP/1.1 {status} {}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n",
        reason_phrase(status),
        body.len()
    );
    if let Some(sid) = session_id {
        header.push_str(&format!("Mcp-Session-Id: {sid}\r\n"));
    }
    header.push_str("\r\n");
    let mut out = header.into_bytes();
    out.extend_from_slice(body.as_bytes());
    out
}
