//! Local HTTP/1.1 fake T3 Code MCP server for integration tests.

#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use t3_signal_t3code::{InteractionMode, RuntimeMode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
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

/// Scripted server reply for one `t3_thread_send` or custom RPC call.
#[derive(Debug, Clone)]
pub enum SendBehavior {
    AcceptJson,
    AcceptSse,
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
    RawResponse {
        status: u16,
        content_type: String,
        body: String,
    },
    MismatchedId,
    EmptyContent,
    MalformedToolJson,
    ExpireSessionOnce,
}

/// One HTTP request observed by the fake MCP server.
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub received_at: Instant,
    pub method: String,
    pub path: String,
    pub authorization: Option<String>,
    pub session_id: Option<String>,
    pub rpc_method: Option<String>,
    pub tool_name: Option<String>,
    pub tool_arguments: Option<Value>,
}

#[derive(Debug)]
struct ServerState {
    expected_token: String,
    session_counter: u64,
    active_session: Option<String>,
    require_session: bool,
    caller_modes: (RuntimeMode, InteractionMode),
    threads: HashMap<String, FakeThread>,
    send_script: VecDeque<SendBehavior>,
    default_send: SendBehavior,
    records: Vec<RecordedRequest>,
}

/// Running local fake MCP server.
pub struct FakeMcpServer {
    addr: SocketAddr,
    state: Arc<Mutex<ServerState>>,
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
            session_counter: 0,
            active_session: None,
            require_session: true,
            caller_modes: (RuntimeMode::Auto, InteractionMode::Default),
            threads: HashMap::new(),
            send_script: VecDeque::new(),
            default_send: SendBehavior::AcceptJson,
            records: Vec::new(),
        }));
        let accept_state = Arc::clone(&state);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let conn_state = Arc::clone(&accept_state);
                tokio::spawn(async move {
                    handle_connection(stream, conn_state).await;
                });
            }
        });
        Self {
            addr,
            state,
            handle,
        }
    }

    pub fn url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    pub fn set_caller_modes(&self, runtime_mode: RuntimeMode, interaction_mode: InteractionMode) {
        self.state.lock().unwrap().caller_modes = (runtime_mode, interaction_mode);
    }

    pub fn add_thread(&self, thread: FakeThread) {
        self.state
            .lock()
            .unwrap()
            .threads
            .insert(thread.thread_id.clone(), thread);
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
        self.handle.abort();
    }
}

async fn handle_connection(mut stream: TcpStream, state: Arc<Mutex<ServerState>>) {
    let Some(req) = read_http_request(&mut stream).await else {
        return;
    };
    let received_at = Instant::now();
    let response = dispatch_request(&state, req, received_at);
    let _ = stream.write_all(&response).await;
    let _ = stream.shutdown().await;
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
) -> Vec<u8> {
    let authorization = req.headers.get("authorization").cloned();
    let session_id = req.headers.get("mcp-session-id").cloned();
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
        rpc_method: rpc_method.clone(),
        tool_name: tool_name.clone(),
        tool_arguments: tool_arguments.clone(),
    });

    let expected_auth = format!("Bearer {}", guard.expected_token);
    if authorization.as_deref() != Some(expected_auth.as_str()) {
        return http_response(401, "application/json", None, r#"{"error":"unauthorized"}"#);
    }
    if req.path != "/mcp" {
        return http_response(404, "text/plain", None, "not found");
    }

    match rpc_method.as_deref() {
        Some("initialize") => {
            guard.session_counter += 1;
            let sid = format!("session-{}", guard.session_counter);
            guard.active_session = Some(sid.clone());
            let body = json!({
                "jsonrpc": "2.0",
                "id": rpc_id.unwrap_or(json!(1)),
                "result": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": { "tools": { "listChanged": true } },
                    "serverInfo": { "name": "T3 Code Fake", "version": "0.1.0" }
                }
            })
            .to_string();
            http_response(200, "application/json", Some(&sid), &body)
        }
        Some("notifications/initialized") => {
            if guard.require_session && session_id != guard.active_session {
                return http_response(400, "application/json", None, r#"{"error":"bad session"}"#);
            }
            http_response(202, "application/json", None, "")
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
                return http_response(400, "application/json", None, &body);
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
                    tool_ok_json(id, &text)
                }
                Some("t3_thread_read") => {
                    let tid = tool_arguments
                        .as_ref()
                        .and_then(|a| a.get("threadId"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    match guard.threads.get(tid) {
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
                            tool_ok_json(id, &text)
                        }
                        None => {
                            let text = json!({
                                "_tag": "OrchestratorMcpFailure",
                                "code": "thread_not_found",
                                "message": format!("Thread {tid} not found")
                            })
                            .to_string();
                            tool_err_json(id, &text)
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
                    let ack_text = json!({
                        "threadId": tid,
                        "messageId": "msg-1",
                        "runId": "run-1",
                        "taskId": null,
                        "status": "queued",
                        "delivery": "queued"
                    })
                    .to_string();
                    match behavior {
                        SendBehavior::AcceptJson => tool_ok_json(id, &ack_text),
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
                            http_response(200, "text/event-stream", None, &sse)
                        }
                        SendBehavior::ToolError { code, message } => {
                            let text = json!({
                                "code": code,
                                "message": message,
                            })
                            .to_string();
                            tool_err_json(id, &text)
                        }
                        SendBehavior::JsonRpcError { code, message } => {
                            let body = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": { "code": code, "message": message }
                            })
                            .to_string();
                            http_response(200, "application/json", None, &body)
                        }
                        SendBehavior::HttpError { status, body } => {
                            http_response(status, "text/plain", None, &body)
                        }
                        SendBehavior::RawResponse {
                            status,
                            content_type,
                            body,
                        } => http_response(status, &content_type, None, &body),
                        SendBehavior::MismatchedId => {
                            let body = json!({
                                "jsonrpc": "2.0",
                                "id": 999_999,
                                "result": {
                                    "content": [{ "type": "text", "text": ack_text }]
                                }
                            })
                            .to_string();
                            http_response(200, "application/json", None, &body)
                        }
                        SendBehavior::EmptyContent => {
                            let body = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "content": [] }
                            })
                            .to_string();
                            http_response(200, "application/json", None, &body)
                        }
                        SendBehavior::MalformedToolJson => tool_ok_json(id, "{not json"),
                        SendBehavior::ExpireSessionOnce => {
                            guard.active_session = Some("expired-replaced".to_string());
                            http_response(404, "text/plain", None, "session expired")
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
                    http_response(200, "application/json", None, &body)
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
            http_response(200, "application/json", None, &body)
        }
    }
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

fn http_response(status: u16, content_type: &str, session_id: Option<&str>, body: &str) -> Vec<u8> {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    };
    let mut header = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n",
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
