use super::*;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use t3_signal_core::Source;

#[derive(Clone, Default)]
struct Paused(Arc<AtomicU64>);

impl Clock for Paused {
    fn elapsed(&self) -> Duration {
        Duration::from_secs(self.0.load(Ordering::Relaxed))
    }

    fn utc(&self) -> Result<u64, Error> {
        Ok(1000 + self.elapsed().as_secs())
    }

    fn sleep(&self, delay: Duration) {
        self.0.fetch_add(delay.as_secs(), Ordering::Relaxed);
    }
}

const EVENT: &str = r#"[{"id":"42","type":"PushEvent","actor":{"login":"octocat"}}]"#;

fn target() -> Target {
    Target::new(Source::Github, "owner/repo").unwrap()
}

struct Requests {
    expected: usize,
    received: mpsc::Receiver<(u64, String)>,
}

impl Requests {
    fn collect(self) -> Vec<(u64, String)> {
        let requests: Vec<_> = self.received.try_iter().collect();
        assert_eq!(requests.len(), self.expected);
        requests
    }
}

fn server(responses: Vec<(u16, u32, &str, &str)>) -> (Adapter, Paused, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let time = Paused::default();
    let adapter = Adapter::new("github_pat_test", base, Box::new(time.clone())).unwrap();
    let clock = time.clone();
    let replies: Vec<_> = responses.into_iter().map(|(status, remaining, extra, body)| {
        format!("HTTP/1.1 {status} Test\r\nConnection: close\r\nX-RateLimit-Remaining: {remaining}\r\nX-RateLimit-Reset: 1150\r\n{extra}Content-Length: {}\r\n\r\n{body}", body.len())
    }).collect();
    let (send, received) = mpsc::channel();
    let expected = replies.len();
    std::thread::spawn(move || {
        for reply in replies {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = String::new();
            let mut reader = BufReader::new(&socket);
            while !request.ends_with("\r\n\r\n") {
                assert_ne!(reader.read_line(&mut request).unwrap(), 0);
            }
            send.send((clock.utc().unwrap(), request)).unwrap();
            socket.write_all(reply.as_bytes()).unwrap();
        }
    });
    (adapter, time, Requests { expected, received })
}

#[test]
fn req_gh_07_every_request_has_the_pat_and_repository_path() {
    let (mut adapter, time, requests) = server(vec![(200, 5, "", "[]"); 2]);
    for _ in 0..2 {
        adapter.poll(&target()).unwrap();
        time.sleep(INTERVAL);
    }
    for (_, request) in requests.collect() {
        assert!(request.starts_with("GET /repos/owner/repo/events?per_page=100 HTTP/1.1"));
        assert!(
            request
                .to_ascii_lowercase()
                .contains("\r\nauthorization: bearer github_pat_test\r\n")
        );
    }
}

#[test]
fn req_gh_09_zero_on_success_blocks_other_targets_through_reset() {
    let (mut adapter, time, requests) = server(vec![(200, 0, "", "[]"), (200, 5, "", "[]")]);
    adapter.poll(&target()).unwrap();
    let other = Target::new(Source::Github, "owner/other").unwrap();
    time.sleep(Duration::from_secs(150));
    adapter.poll(&other).unwrap();
    time.sleep(Duration::from_secs(1));
    adapter.poll(&other).unwrap();
    assert_eq!(requests.collect()[1].0, 1151);
}

#[test]
fn req_gh_10_secondary_waits_and_primary_reset_use_the_later_deadline() {
    for (status, remaining, headers, delay) in [
        (403, 4, "", 60),
        (429, 4, "Retry-After: 90\r\n", 90),
        (403, 0, "Retry-After: 70\r\n", 151),
        (429, 0, "Retry-After: 180\r\n", 180),
    ] {
        let (mut adapter, time, requests) =
            server(vec![(status, remaining, headers, ""), (200, 5, "", "[]")]);
        assert!(matches!(adapter.poll(&target()), Err(Error::Status(code)) if code == status));
        let other = Target::new(Source::Github, "owner/other").unwrap();
        time.sleep(Duration::from_secs(delay - 1));
        adapter.poll(&other).unwrap();
        time.sleep(Duration::from_secs(1));
        adapter.poll(&other).unwrap();
        assert_eq!(requests.collect()[1].0, 1000 + delay);
    }
}

#[test]
fn req_gh_11_conditional_get_preserves_history_and_uses_latest_validator() {
    let (mut adapter, time, requests) = server(vec![
        (200, 5, "ETag: W/\"one\"\r\nX-Poll-Interval: 75\r\n", EVENT),
        (304, 5, "ETag: W/\"two\"\r\n", ""),
        (200, 5, "", EVENT),
    ]);
    for delay in [0, 60, 15, 60] {
        time.sleep(Duration::from_secs(delay));
        assert!(adapter.poll(&target()).unwrap().is_empty());
    }
    let requests = requests.collect();
    assert_eq!(requests[1].0, 1075);
    for (index, tag) in [(1, "one"), (2, "two")] {
        assert!(
            requests[index]
                .1
                .to_ascii_lowercase()
                .contains(&format!("if-none-match: w/\"{tag}\""))
        );
    }
}

#[test]
fn polling_continues_after_bad_json_unexpected_status_and_bad_headers() {
    let (mut adapter, _, requests) = server(vec![
        (200, 5, "ETag: \"good\"\r\n", "[]"),
        (200, 5, "ETag: \"bad\"\r\n", "{"),
        (502, 5, "", ""),
        (200, 5, "X-Poll-Interval: invalid\r\n", EVENT),
        (200, 5, "", EVENT),
    ]);
    let mut rounds = (0..5).map(|_| vec![target()]);
    let mut results = Vec::new();
    adapter.run(|| rounds.next(), |_, result| results.push(result));
    assert!(matches!(results[1], Err(Error::Json(_))));
    assert!(matches!(results[2], Err(Error::Status(502))));
    assert!(matches!(results[3], Err(Error::Header("x-poll-interval"))));
    let changes = results.pop().unwrap().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].noticed_at.unix_seconds(), 1240);
    assert!(
        requests.collect()[4]
            .1
            .to_ascii_lowercase()
            .contains("if-none-match: \"good\"")
    );
}

#[test]
fn req_gh_10_malformed_retry_after_does_not_erase_primary_reset() {
    let (mut adapter, time, requests) = server(vec![
        (429, 0, "Retry-After: invalid\r\n", ""),
        (200, 5, "", "[]"),
    ]);
    assert!(matches!(
        adapter.poll(&target()),
        Err(Error::Header("retry-after"))
    ));
    time.sleep(Duration::from_secs(150));
    adapter.poll(&target()).unwrap();
    time.sleep(Duration::from_secs(1));
    adapter.poll(&target()).unwrap();
    assert_eq!(requests.collect()[1].0, 1151);
}

#[test]
fn invalid_targets_cannot_change_the_request_path() {
    let (mut adapter, _, requests) = server(vec![]);
    for name in ["owner", "/repo", "owner/..", "a/b/c", "a/b?query", "a/%2e"] {
        let target = Target::new(Source::Github, name).unwrap();
        assert!(matches!(adapter.poll(&target), Err(Error::Target)));
    }
    assert!(requests.collect().is_empty());
}

#[test]
fn returning_target_starts_fresh_after_the_shared_rate_limit_expires() {
    let later = EVENT.replace("42", "43");
    let (mut adapter, _, requests) = server(vec![
        (200, 0, "ETag: \"old\"\r\n", "[]"),
        (200, 5, "ETag: \"fresh\"\r\n", EVENT),
        (200, 5, "", &later),
    ]);
    // The target returns at 1120, while the credential is blocked through 1150.
    let mut rounds = [
        vec![target()],
        vec![],
        vec![target()],
        vec![target()],
        vec![target()],
    ]
    .into_iter();
    let mut changes = Vec::new();
    adapter.run(|| rounds.next(), |_, result| changes.push(result.unwrap()));
    assert_eq!(
        changes.iter().map(Vec::len).collect::<Vec<_>>(),
        [0, 0, 0, 1]
    );
    assert_eq!(changes[3][0].summary, "PushEvent by octocat (event 43)");
    let requests = requests.collect();
    assert_eq!(requests[1].0, 1180);
    assert!(!requests[1].1.to_ascii_lowercase().contains("if-none-match"));
    assert!(
        requests[2]
            .1
            .to_ascii_lowercase()
            .contains("if-none-match: \"fresh\"")
    );
}

#[test]
fn req_gh_07_rejects_other_token_types_and_empty_or_malformed_pats() {
    for token in [
        "",
        "ghp_test",
        "ghs_test",
        "github_pat_",
        "github_pat_bad token",
    ] {
        assert!(matches!(
            Adapter::new(token, String::new(), Box::new(Paused::default())),
            Err(Error::Token)
        ));
    }
}
