//! Fixtures of the I/O tests: a fake Microsoft Graph and token endpoint on a local port, and
//! paused time.
//!
//! [`FakeServer`] answers each request with the next [`Scripted`] response of its script, in the
//! order the requests arrive, and records every request with the time the [`PausedClock`] reads
//! when the request arrives. A request with no response left in the script gets a 500 and is
//! recorded too, so an unexpected request fails an assertion instead of hanging the test.
//!
//! [`PausedClock`] moves only when the adapter waits ([`Clock::sleep`]) or when the test calls
//! [`PausedClock::advance`]; each wait of the adapter is recorded.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use t3_signal_core::{Source, Target};
use t3_signal_teams::Clock;

/// 2026-01-01T00:00:00Z
pub const T0: u64 = 1_767_225_600;

/// A team id, the form of the examples of Microsoft Graph.
pub const TEAM_ID: &str = "02bd9fd6-8f93-4758-87c3-1fb7b40457c5";

/// A channel id, the form Microsoft Graph uses for a standard channel.
pub const CHANNEL_ID: &str = "19:2f9d5efd-12f9-4c0b-9c83-ecb1a6f4b3e4_thread.tacv2";

/// The tenant id of the fake app registration.
pub const TENANT_ID: &str = "2f9d5efd-0000-4000-8000-000000000001";

/// The client id of the fake app registration.
pub const CLIENT_ID: &str = "client-id";

/// The client secret of the fake app registration, with characters form encoding must encode.
pub const CLIENT_SECRET: &str = "s3cr3t+/=";

/// [`CHANNEL_ID`] percent-encoded, as a URL path segment: the form of the URLs of Microsoft Graph.
pub const ENCODED_CHANNEL: &str = "19%3A2f9d5efd-12f9-4c0b-9c83-ecb1a6f4b3e4_thread.tacv2";

/// The `target` of the channel: `<TEAM_ID>/<CHANNEL_ID>`.
pub fn target() -> Target {
    Target::new(Source::MicrosoftTeams, format!("{TEAM_ID}/{CHANNEL_ID}")).unwrap()
}

/// Time that moves only when the adapter waits or when the test advances it.
#[derive(Debug)]
pub struct PausedClock {
    base: u64,
    elapsed: Mutex<Duration>,
    waits: Mutex<Vec<Duration>>,
}

impl PausedClock {
    /// A clock stopped at `base` seconds after the Unix epoch.
    pub fn at(base: u64) -> Arc<Self> {
        Arc::new(Self {
            base,
            elapsed: Mutex::new(Duration::ZERO),
            waits: Mutex::new(Vec::new()),
        })
    }

    /// The current time, in seconds after the Unix epoch.
    pub fn now(&self) -> u64 {
        self.base + self.elapsed.lock().unwrap().as_secs()
    }

    /// Lets `wait` pass without recording a wait of the adapter.
    pub fn advance(&self, wait: Duration) {
        *self.elapsed.lock().unwrap() += wait;
    }

    /// The waits the adapter asked for, in order.
    pub fn waits(&self) -> Vec<Duration> {
        self.waits.lock().unwrap().clone()
    }
}

impl Clock for PausedClock {
    fn unix_seconds(&self) -> u64 {
        self.now()
    }

    fn sleep(&self, wait: Duration) {
        self.waits.lock().unwrap().push(wait);
        self.advance(wait);
    }
}

/// One response the fake server sends.
#[derive(Debug, Clone)]
pub struct Scripted {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

/// A 200 response with a JSON body.
pub fn ok(body: impl Into<String>) -> Scripted {
    with_status(200, &[("Content-Type", "application/json")], &body.into())
}

/// A response of `status` with `headers` and `body`.
pub fn with_status(status: u16, headers: &[(&'static str, &str)], body: &str) -> Scripted {
    Scripted {
        status,
        headers: headers
            .iter()
            .map(|(name, value)| (*name, (*value).to_string()))
            .collect(),
        body: body.to_string(),
    }
}

/// A 200 response of the token endpoint: the Bearer token `access_token`, valid for `expires_in`
/// seconds.
pub fn token(access_token: &str, expires_in: u64) -> Scripted {
    ok(format!(
        "{{\"token_type\":\"Bearer\",\"expires_in\":{expires_in},\"access_token\":\"{access_token}\"}}"
    ))
}

/// No response: the server closes the connection without answering, so the request fails.
pub fn drop_connection() -> Scripted {
    Scripted {
        status: 0,
        headers: Vec::new(),
        body: String::new(),
    }
}

/// The path and the query of `url` with its leading `/`: what a request line carries.
pub fn path_of(url: &str) -> String {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    format!(
        "/{}",
        after_scheme.split_once('/').map_or("", |(_, path)| path)
    )
}

/// One request the fake server received.
#[derive(Debug, Clone)]
pub struct Recorded {
    /// The time of [`PausedClock`] when the request arrived, in seconds after the Unix epoch.
    pub at: u64,
    pub method: String,
    /// The request target: the path and the query.
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Recorded {
    /// The value of the header `name`, compared without case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(recorded, _)| recorded.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// The reason phrase of the status line for the statuses the tests use.
fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        410 => "Gone",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

#[derive(Debug)]
struct Shared {
    script: Mutex<VecDeque<Scripted>>,
    requests: Mutex<Vec<Recorded>>,
    clock: Arc<PausedClock>,
}

/// The fake Microsoft Graph and token endpoint: an HTTP/1.1 server on `127.0.0.1` and a local
/// port, scripted one response per request.
#[derive(Debug)]
pub struct FakeServer {
    /// `http://127.0.0.1:{port}`: the base URL of every endpoint.
    pub base_url: String,
    shared: Arc<Shared>,
}

impl FakeServer {
    /// Starts the server on a local port; its requests are stamped with `clock`.
    pub fn start(clock: Arc<PausedClock>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let shared = Arc::new(Shared {
            script: Mutex::new(VecDeque::new()),
            requests: Mutex::new(Vec::new()),
            clock,
        });
        let worker = Arc::clone(&shared);
        thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => serve(stream, &worker),
                    Err(_) => break,
                }
            }
        });
        Self { base_url, shared }
    }

    /// Adds `responses` at the end of the script.
    pub fn push_all(&self, responses: impl IntoIterator<Item = Scripted>) {
        self.shared.script.lock().unwrap().extend(responses);
    }

    /// The requests received so far, in the order they arrived.
    pub fn requests(&self) -> Vec<Recorded> {
        self.shared.requests.lock().unwrap().clone()
    }

    /// The requests received so far to the token endpoint.
    pub fn token_requests(&self) -> Vec<Recorded> {
        let token_path = format!("/{TENANT_ID}/oauth2/v2.0/token");
        self.requests()
            .into_iter()
            .filter(|request| request.target == token_path)
            .collect()
    }

    /// The requests received so far to Microsoft Graph (every request that is not to the token
    /// endpoint).
    pub fn graph_requests(&self) -> Vec<Recorded> {
        let token_path = format!("/{TENANT_ID}/oauth2/v2.0/token");
        self.requests()
            .into_iter()
            .filter(|request| request.target != token_path)
            .collect()
    }

    /// The URL of a next page on this server, with the state token `skip_token`, in the form
    /// of the `@odata.nextLink` of Microsoft Graph.
    pub fn next_url(&self, skip_token: &str) -> String {
        format!(
            "{base_url}/teams/{TEAM_ID}/channels/{ENCODED_CHANNEL}/messages/delta?$skiptoken={skip_token}",
            base_url = self.base_url
        )
    }

    /// The URL of the next round on this server, with the state token `delta_token`, in the form
    /// of the `@odata.deltaLink` of Microsoft Graph.
    pub fn delta_url(&self, delta_token: &str) -> String {
        format!(
            "{base_url}/teams/{TEAM_ID}/channels/{ENCODED_CHANNEL}/messages/delta?$deltatoken={delta_token}",
            base_url = self.base_url
        )
    }
}

struct HttpRequest {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: String,
}

/// Reads one request: the request line, the headers, and the body of `Content-Length` bytes.
fn read_request(stream: &mut TcpStream) -> Option<HttpRequest> {
    const MAX_HEADERS: usize = 128;
    const MAX_BODY: u64 = 1 << 20;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut request_line = line.trim_end_matches(['\r', '\n']).splitn(3, ' ');
    let method = request_line.next()?.to_string();
    let target = request_line.next()?.to_string();

    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':')?;
        headers.push((name.trim().to_string(), value.trim().to_string()));
        if headers.len() > MAX_HEADERS {
            return None;
        }
    }
    let length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<u64>().ok())
        .unwrap_or(0);
    if length > MAX_BODY {
        return None;
    }
    let mut body = vec![0u8; usize::try_from(length).ok()?];
    reader.read_exact(&mut body).ok()?;
    let body = String::from_utf8(body).ok()?;
    Some(HttpRequest {
        method,
        target,
        headers,
        body,
    })
}

/// Answers one request with the next response of the script and records it.
fn serve(mut stream: TcpStream, shared: &Shared) {
    let Some(request) = read_request(&mut stream) else {
        return;
    };
    let response = shared
        .script
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or_else(|| {
            with_status(
                500,
                &[("Content-Type", "text/plain")],
                "no scripted response",
            )
        });
    shared.requests.lock().unwrap().push(Recorded {
        at: shared.clock.now(),
        method: request.method,
        target: request.target,
        headers: request.headers,
        body: request.body,
    });
    if response.status == 0 {
        return;
    }
    let mut text = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        reason(response.status),
        response.body.len()
    );
    for (name, value) in &response.headers {
        text.push_str(name);
        text.push_str(": ");
        text.push_str(value);
        text.push_str("\r\n");
    }
    text.push_str("\r\n");
    text.push_str(&response.body);
    if stream.write_all(text.as_bytes()).is_ok() {
        let _ = stream.flush();
    }
}
