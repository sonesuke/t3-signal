use super::*;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use t3_signal_core::Source;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "t3-signal-github-{prefix}-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write_fake_gh(&self, script: &str) {
        let gh = self.0.join("gh");
        fs::write(&gh, script).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn path_env_first(&self) -> OsString {
        let mut paths = vec![self.0.clone()];
        if let Some(existing) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&existing));
        }
        std::env::join_paths(paths).unwrap()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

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
const NO_RUNS: &str = r#"{"total_count":0,"workflow_runs":[]}"#;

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

fn start_server(responses: Vec<(u16, u32, &str, &str)>) -> (String, Paused, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let time = Paused::default();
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
    (base, time, Requests { expected, received })
}

fn server(responses: Vec<(u16, u32, &str, &str)>) -> (Adapter, Paused, Requests) {
    let (base, time, requests) = start_server(responses);
    let adapter = Adapter::new("github_pat_test", base, Box::new(time.clone())).unwrap();
    (adapter, time, requests)
}

#[test]
fn req_gh_07_every_request_has_the_token_and_repository_path() {
    for token in [
        "github_pat_test",
        "ghp_classic_test",
        "gho_oauth_test",
        "ghs_installation_test",
        "custom_token_without_prefix",
    ] {
        let (base, time, requests) = start_server(vec![(200, 5, "", "[]"); 2]);
        let mut adapter =
            Adapter::from_env_with(Ok(token.into()), None, base, Box::new(time.clone())).unwrap();
        for _ in 0..2 {
            adapter.poll(&target()).unwrap();
            time.sleep(INTERVAL);
        }
        let expected_header = format!("\r\nauthorization: bearer {token}\r\n").to_ascii_lowercase();
        for (_, request) in requests.collect() {
            assert!(request.starts_with("GET /repos/owner/repo/events?per_page=100 HTTP/1.1"));
            assert!(request.to_ascii_lowercase().contains(&expected_header));
        }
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
    // Each round reads the event feed, then the workflow runs listing.
    let (mut adapter, _, requests) = server(vec![
        (200, 5, "ETag: \"good\"\r\n", "[]"),
        (200, 5, "", NO_RUNS),
        (200, 5, "ETag: \"bad\"\r\n", "{"),
        (200, 5, "", NO_RUNS),
        (502, 5, "", ""),
        (200, 5, "", NO_RUNS),
        (200, 5, "X-Poll-Interval: invalid\r\n", EVENT),
        (200, 5, "", NO_RUNS),
        (200, 5, "", EVENT),
        (200, 5, "", NO_RUNS),
    ]);
    let mut rounds = (0..5).map(|_| vec![target()]);
    let mut results = Vec::new();
    adapter.run(|| rounds.next(), |_, result| results.push(result));
    assert!(matches!(results[2], Err(Error::Json(_))));
    assert!(matches!(results[4], Err(Error::Status(502))));
    assert!(matches!(results[6], Err(Error::Header("x-poll-interval"))));
    assert!(results.iter().skip(1).step_by(2).all(Result::is_ok));
    let changes = results.swap_remove(8).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].noticed_at.unix_seconds(), 1240);
    assert!(
        requests.collect()[8]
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
    // The exhausted quota of the first event request also skips the runs listing.
    let (mut adapter, _, requests) = server(vec![
        (200, 0, "ETag: \"old\"\r\n", "[]"),
        (200, 5, "ETag: \"fresh\"\r\n", EVENT),
        (200, 5, "", NO_RUNS),
        (200, 5, "", &later),
        (200, 5, "", NO_RUNS),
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
        [0, 0, 0, 0, 0, 0, 1, 0]
    );
    assert_eq!(changes[6][0].summary, "PushEvent by octocat (event 43)");
    let requests = requests.collect();
    assert_eq!(requests[1].0, 1180);
    assert!(!requests[1].1.to_ascii_lowercase().contains("if-none-match"));
    assert!(
        requests[3]
            .1
            .to_ascii_lowercase()
            .contains("if-none-match: \"fresh\"")
    );
}

#[test]
fn req_gh_07_rejects_empty_and_whitespace_tokens() {
    let dir = TempDir::new("invalid-env");
    let marker = dir.path().join("gh-called");
    dir.write_fake_gh(&format!(
        "#!/bin/sh\ntouch '{}'\nprintf 'gho_should_not_be_used\\n'\n",
        marker.display()
    ));

    for token in [
        "",
        "   ",
        "ghp_bad token",
        "ghp_bad\ntoken",
        " ghp_leading",
        "ghp_trailing ",
        "github_pat_bad\ttoken",
    ] {
        let err = Adapter::from_env_with(
            Ok(token.into()),
            Some(dir.path_env_first()),
            String::new(),
            Box::new(Paused::default()),
        )
        .err()
        .unwrap();
        assert!(matches!(err, Error::Token));
        if !token.trim().is_empty() {
            assert!(!err.to_string().contains(token));
            assert!(!format!("{err:?}").contains(token));
        }
    }

    let non_unicode = Adapter::from_env_with(
        Err(VarError::NotUnicode(OsString::from("bad"))),
        Some(dir.path_env_first()),
        String::new(),
        Box::new(Paused::default()),
    );
    assert!(matches!(non_unicode, Err(Error::Token)));
    assert!(!marker.exists());
}

#[test]
fn req_gh_07_env_token_takes_precedence_over_gh_cli() {
    let dir = TempDir::new("env-precedence");
    let marker = dir.path().join("gh-called");
    dir.write_fake_gh(&format!(
        "#!/bin/sh\ntouch '{}'\nprintf 'gho_from_cli\\n'\n",
        marker.display()
    ));
    let (base, time, requests) = start_server(vec![(200, 5, "", "[]")]);
    let mut adapter = Adapter::from_env_with(
        Ok("ghp_from_env".into()),
        Some(dir.path_env_first()),
        base,
        Box::new(time),
    )
    .unwrap();
    adapter.poll(&target()).unwrap();
    let requests = requests.collect();
    assert!(
        requests[0]
            .1
            .to_ascii_lowercase()
            .contains("\r\nauthorization: bearer ghp_from_env\r\n")
    );
    assert!(!marker.exists());
}

#[test]
fn req_gh_07_reads_token_from_gh_auth_token_when_env_unset() {
    let dir = TempDir::new("gh-success");
    dir.write_fake_gh(
        "#!/bin/sh\nif [ \"$1\" != \"auth\" ] || [ \"$2\" != \"token\" ] || [ $# -ne 2 ]; then exit 2; fi\nprintf 'ignored stderr\\n' >&2\nprintf '  gho_from_cli_login  \\n'\n",
    );
    let (base, time, requests) = start_server(vec![(200, 5, "", "[]")]);
    let mut adapter = Adapter::from_env_with(
        Err(VarError::NotPresent),
        Some(dir.path_env_first()),
        base,
        Box::new(time),
    )
    .unwrap();
    adapter.poll(&target()).unwrap();
    let requests = requests.collect();
    assert!(
        requests[0]
            .1
            .to_ascii_lowercase()
            .contains("\r\nauthorization: bearer gho_from_cli_login\r\n")
    );
}

#[test]
fn req_gh_07_gh_cli_missing_nonzero_or_empty_is_named_error() {
    let empty_dir = TempDir::new("gh-missing");
    let missing = Adapter::from_env_with(
        Err(VarError::NotPresent),
        Some(empty_dir.path().as_os_str().to_os_string()),
        String::new(),
        Box::new(Paused::default()),
    );
    assert!(matches!(missing, Err(Error::GhSpawn(_))));

    let nonzero_dir = TempDir::new("gh-nonzero");
    nonzero_dir.write_fake_gh(
        "#!/bin/sh\nprintf 'gho_secret_stdout\\n'\nprintf 'gho_secret_stderr\\n' >&2\nexit 1\n",
    );
    let nonzero = Adapter::from_env_with(
        Err(VarError::NotPresent),
        Some(nonzero_dir.path_env_first()),
        String::new(),
        Box::new(Paused::default()),
    )
    .err()
    .unwrap();
    assert!(matches!(nonzero, Error::GhExit(_)));
    assert!(!nonzero.to_string().contains("gho_secret"));
    assert!(!format!("{nonzero:?}").contains("gho_secret"));

    for output in ["", "   \n"] {
        let empty_out_dir = TempDir::new("gh-empty-out");
        empty_out_dir.write_fake_gh(&format!("#!/bin/sh\nprintf '{output}'\n"));
        let empty = Adapter::from_env_with(
            Err(VarError::NotPresent),
            Some(empty_out_dir.path_env_first()),
            String::new(),
            Box::new(Paused::default()),
        );
        assert!(matches!(empty, Err(Error::Token)));
    }
}

#[test]
fn req_gh_07_re_reads_gh_token_on_401_and_retries_once_in_same_poll() {
    let dir = TempDir::new("gh-refresh");
    let count_file = dir.path().join("count");
    dir.write_fake_gh(&format!(
        "#!/bin/sh\ncount=$(cat '{}' 2>/dev/null || printf 0)\ncount=$((count + 1))\nprintf '%s' \"$count\" > '{}'\nprintf 'gho_token_%s\\n' \"$count\"\n",
        count_file.display(),
        count_file.display()
    ));
    let later = EVENT.replace("42", "43");
    let (base, time, requests) = start_server(vec![
        (401, 5, "", ""),
        (200, 5, "", EVENT),
        (200, 5, "", &later),
    ]);
    let mut adapter = Adapter::from_env_with(
        Err(VarError::NotPresent),
        Some(dir.path_env_first()),
        base,
        Box::new(time.clone()),
    )
    .unwrap();
    // First poll gets 401, refreshes via `gh auth token`, and succeeds in the same poll.
    assert!(adapter.poll(&target()).unwrap().is_empty());
    time.sleep(INTERVAL);
    let changes = adapter.poll(&target()).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].summary, "PushEvent by octocat (event 43)");

    let requests = requests.collect();
    assert_eq!(requests[0].0, 1000);
    assert_eq!(requests[1].0, 1000);
    assert_eq!(requests[2].0, 1060);
    assert!(
        requests[0]
            .1
            .to_ascii_lowercase()
            .contains("\r\nauthorization: bearer gho_token_1\r\n")
    );
    assert!(
        requests[1]
            .1
            .to_ascii_lowercase()
            .contains("\r\nauthorization: bearer gho_token_2\r\n")
    );
    assert!(
        requests[2]
            .1
            .to_ascii_lowercase()
            .contains("\r\nauthorization: bearer gho_token_2\r\n")
    );
    assert_eq!(fs::read_to_string(count_file).unwrap(), "2");
}

#[test]
fn req_gh_07_second_401_fails_poll_without_establishing_baseline() {
    let dir = TempDir::new("gh-second-401");
    let count_file = dir.path().join("count");
    dir.write_fake_gh(&format!(
        "#!/bin/sh\ncount=$(cat '{}' 2>/dev/null || printf 0)\ncount=$((count + 1))\nprintf '%s' \"$count\" > '{}'\nprintf 'gho_token_%s\\n' \"$count\"\n",
        count_file.display(),
        count_file.display()
    ));
    let later = EVENT.replace("42", "43");
    let (base, time, requests) = start_server(vec![
        (401, 5, "", ""),
        (401, 5, "", ""),
        (200, 5, "", EVENT),
        (200, 5, "", &later),
    ]);
    let mut adapter = Adapter::from_env_with(
        Err(VarError::NotPresent),
        Some(dir.path_env_first()),
        base,
        Box::new(time.clone()),
    )
    .unwrap();
    assert!(matches!(adapter.poll(&target()), Err(Error::Status(401))));
    time.sleep(INTERVAL);
    // First successful poll establishes the baseline and emits no changes.
    assert!(adapter.poll(&target()).unwrap().is_empty());
    time.sleep(INTERVAL);
    let changes = adapter.poll(&target()).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].summary, "PushEvent by octocat (event 43)");

    let requests = requests.collect();
    assert_eq!(requests[0].0, 1000);
    assert_eq!(requests[1].0, 1000);
    assert_eq!(requests[2].0, 1060);
    assert!(
        requests[0]
            .1
            .to_ascii_lowercase()
            .contains("\r\nauthorization: bearer gho_token_1\r\n")
    );
    assert!(
        requests[1]
            .1
            .to_ascii_lowercase()
            .contains("\r\nauthorization: bearer gho_token_2\r\n")
    );
    assert_eq!(fs::read_to_string(count_file).unwrap(), "2");
}

#[test]
fn req_gh_07_env_token_is_not_re_read_on_401() {
    let dir = TempDir::new("env-401");
    let marker = dir.path().join("gh-called");
    dir.write_fake_gh(&format!(
        "#!/bin/sh\ntouch '{}'\nprintf 'gho_from_cli\\n'\n",
        marker.display()
    ));
    let (base, time, requests) = start_server(vec![(401, 5, "", "")]);
    let mut adapter = Adapter::from_env_with(
        Ok("ghp_fixed_env".into()),
        Some(dir.path_env_first()),
        base,
        Box::new(time),
    )
    .unwrap();
    assert!(matches!(adapter.poll(&target()), Err(Error::Status(401))));
    let requests = requests.collect();
    assert!(
        requests[0]
            .1
            .to_ascii_lowercase()
            .contains("\r\nauthorization: bearer ghp_fixed_env\r\n")
    );
    assert!(!marker.exists());
}

#[test]
fn req_gh_10_401_retry_honors_rate_limits_and_does_not_bypass_waits() {
    // Retry after 401 receives 429 with Retry-After: subsequent poll must wait 90s.
    let dir = TempDir::new("gh-401-429");
    let count_file = dir.path().join("count");
    dir.write_fake_gh(&format!(
        "#!/bin/sh\ncount=$(cat '{}' 2>/dev/null || printf 0)\ncount=$((count + 1))\nprintf '%s' \"$count\" > '{}'\nprintf 'gho_token_%s\\n' \"$count\"\n",
        count_file.display(),
        count_file.display()
    ));
    let (base, time, requests) = start_server(vec![
        (401, 5, "", ""),
        (429, 4, "Retry-After: 90\r\n", ""),
        (200, 5, "", "[]"),
    ]);
    let mut adapter = Adapter::from_env_with(
        Err(VarError::NotPresent),
        Some(dir.path_env_first()),
        base,
        Box::new(time.clone()),
    )
    .unwrap();
    assert!(matches!(adapter.poll(&target()), Err(Error::Status(429))));
    let other = Target::new(Source::Github, "owner/other").unwrap();
    time.sleep(Duration::from_secs(89));
    adapter.poll(&other).unwrap();
    time.sleep(Duration::from_secs(1));
    adapter.poll(&other).unwrap();
    let requests = requests.collect();
    assert_eq!(requests[0].0, 1000);
    assert_eq!(requests[1].0, 1000);
    assert_eq!(requests[2].0, 1090);

    // 401 with exhausted primary quota (remaining=0) does not retry immediately
    // and blocks other targets until after x-ratelimit-reset (1151).
    let dir_zero = TempDir::new("gh-401-zero");
    let count_zero = dir_zero.path().join("count");
    dir_zero.write_fake_gh(&format!(
        "#!/bin/sh\ncount=$(cat '{}' 2>/dev/null || printf 0)\ncount=$((count + 1))\nprintf '%s' \"$count\" > '{}'\nprintf 'gho_zero_%s\\n' \"$count\"\n",
        count_zero.display(),
        count_zero.display()
    ));
    let (base, time, requests) = start_server(vec![(401, 0, "", ""), (200, 5, "", "[]")]);
    let mut adapter = Adapter::from_env_with(
        Err(VarError::NotPresent),
        Some(dir_zero.path_env_first()),
        base,
        Box::new(time.clone()),
    )
    .unwrap();
    assert!(matches!(adapter.poll(&target()), Err(Error::Status(401))));
    time.sleep(Duration::from_secs(150));
    adapter.poll(&other).unwrap();
    time.sleep(Duration::from_secs(1));
    adapter.poll(&other).unwrap();
    assert_eq!(requests.collect()[1].0, 1151);
    assert_eq!(fs::read_to_string(count_zero).unwrap(), "1");
}

fn run_json(id: u64, status: &str, conclusion: Option<&str>) -> String {
    let conclusion = conclusion.map_or("null".to_owned(), |c| format!("\"{c}\""));
    format!(
        r#"{{"id":{id},"name":"Build & Verify","event":"pull_request","status":"{status}","conclusion":{conclusion},"triggering_actor":{{"login":"sonesuke"}},"actor":{{"login":"other"}},"html_url":"https://github.com/owner/repo/actions/runs/{id}"}}"#
    )
}

fn runs(list: &[String]) -> String {
    format!(
        r#"{{"total_count":{},"workflow_runs":[{}]}}"#,
        list.len(),
        list.join(",")
    )
}

const FAILED_JOBS: &str = r#"{"total_count":3,"jobs":[{"name":"fmt","conclusion":"success"},{"name":"test","conclusion":"failure"},{"name":"build","conclusion":"timed_out"}]}"#;

#[test]
fn req_gh_12_reads_workflow_runs_from_the_runs_listing() {
    let (mut adapter, _, requests) = server(vec![(200, 5, "", "[]"), (200, 5, "", NO_RUNS)]);
    let mut rounds = std::iter::once(vec![target()]);
    let mut results = Vec::new();
    adapter.run(|| rounds.next(), |_, result| results.push(result.unwrap()));
    assert_eq!(results.len(), 2);
    let requests = requests.collect();
    assert!(
        requests[0]
            .1
            .starts_with("GET /repos/owner/repo/events?per_page=100 HTTP/1.1")
    );
    assert!(
        requests[1]
            .1
            .starts_with("GET /repos/owner/repo/actions/runs?per_page=100 HTTP/1.1")
    );
    assert!(
        requests[1]
            .1
            .to_ascii_lowercase()
            .contains("\r\nauthorization: bearer github_pat_test\r\n")
    );
}

#[test]
fn req_gh_13_reports_appearance_then_completion_after_the_baseline() {
    let baseline = runs(&[run_json(1, "in_progress", None)]);
    let appeared = runs(&[
        run_json(2, "queued", None),
        run_json(1, "in_progress", None),
    ]);
    let completed = runs(&[
        run_json(3, "completed", Some("success")),
        run_json(2, "completed", Some("success")),
        run_json(1, "in_progress", None),
    ]);
    let (mut adapter, time, requests) = server(vec![
        (200, 5, "", &baseline),
        (200, 5, "", &appeared),
        (200, 5, "", &completed),
    ]);
    assert!(adapter.poll_runs(&target()).unwrap().is_empty());
    time.sleep(INTERVAL);
    let changes = adapter.poll_runs(&target()).unwrap();
    assert_eq!(
        changes
            .iter()
            .map(|c| c.summary.as_str())
            .collect::<Vec<_>>(),
        ["workflow run Build & Verify (pull_request) queued by sonesuke (run 2)"]
    );
    time.sleep(INTERVAL);
    let changes = adapter.poll_runs(&target()).unwrap();
    // Run 3 appears already completed: one change, not two.
    assert_eq!(
        changes
            .iter()
            .map(|c| c.summary.as_str())
            .collect::<Vec<_>>(),
        [
            "workflow run Build & Verify (pull_request) completed: success by sonesuke (run 2)",
            "workflow run Build & Verify (pull_request) completed: success by sonesuke (run 3)",
        ]
    );
    assert_eq!(changes[0].noticed_at.unix_seconds(), 1120);
    assert_eq!(
        requests.collect().iter().map(|r| r.0).collect::<Vec<_>>(),
        [1000, 1060, 1120]
    );
}

#[test]
fn req_gh_14_conclusion_without_completed_status_is_not_reported() {
    let baseline = runs(&[run_json(1, "queued", None)]);
    let premature = runs(&[run_json(1, "in_progress", Some("failure"))]);
    let (mut adapter, time, requests) =
        server(vec![(200, 5, "", &baseline), (200, 5, "", &premature)]);
    adapter.poll_runs(&target()).unwrap();
    time.sleep(INTERVAL);
    assert!(adapter.poll_runs(&target()).unwrap().is_empty());
    // No jobs listing is read for a run that is not completed.
    assert_eq!(requests.collect().len(), 2);
}

#[test]
fn req_gh_15_failed_run_names_jobs_from_its_jobs_listing() {
    let baseline = runs(&[run_json(9, "in_progress", None)]);
    let failed = runs(&[run_json(9, "completed", Some("failure"))]);
    let (mut adapter, time, requests) = server(vec![
        (200, 5, "", &baseline),
        (200, 5, "", &failed),
        (200, 5, "", FAILED_JOBS),
    ]);
    adapter.poll_runs(&target()).unwrap();
    time.sleep(INTERVAL);
    let changes = adapter.poll_runs(&target()).unwrap();
    assert_eq!(
        changes[0].summary,
        "workflow run Build & Verify (pull_request) completed: failure by sonesuke (run 9); failed jobs: test, build"
    );
    let requests = requests.collect();
    assert!(
        requests[2]
            .1
            .starts_with("GET /repos/owner/repo/actions/runs/9/jobs?per_page=100 HTTP/1.1")
    );
}

#[test]
fn req_gh_15_failed_jobs_listing_leaves_the_line_without_the_suffix() {
    let failed = runs(&[
        run_json(12, "completed", Some("action_required")),
        run_json(11, "completed", Some("timed_out")),
    ]);
    let (mut adapter, time, requests) = server(vec![
        (200, 5, "", NO_RUNS),
        (200, 5, "ETag: \"runs\"\r\n", &failed),
        (502, 5, "", ""),
        (200, 5, "", "{"),
        (304, 5, "", ""),
    ]);
    adapter.poll_runs(&target()).unwrap();
    time.sleep(INTERVAL);
    let changes = adapter.poll_runs(&target()).unwrap();
    assert_eq!(
        changes
            .iter()
            .map(|c| c.summary.as_str())
            .collect::<Vec<_>>(),
        [
            "workflow run Build & Verify (pull_request) completed: timed_out by sonesuke (run 11)",
            "workflow run Build & Verify (pull_request) completed: action_required by sonesuke (run 12)",
        ]
    );
    // The runs listing was committed: the next poll reports nothing again.
    time.sleep(INTERVAL);
    assert!(adapter.poll_runs(&target()).unwrap().is_empty());
    assert_eq!(requests.collect().len(), 5);
}

#[test]
fn req_gh_16_returning_failed_run_reads_its_jobs_only_once() {
    let failed = runs(&[run_json(9, "completed", Some("failure"))]);
    let (mut adapter, time, requests) = server(vec![
        (200, 5, "", NO_RUNS),
        (200, 5, "", &failed),
        (200, 5, "ETag: \"jobs\"\r\n", FAILED_JOBS),
        (200, 5, "", NO_RUNS),
        (200, 5, "", &failed),
    ]);
    let mut summaries = Vec::new();
    for _ in 0..4 {
        summaries.extend(
            adapter
                .poll_runs(&target())
                .unwrap()
                .into_iter()
                .map(|change| change.summary),
        );
        time.sleep(INTERVAL);
    }
    // The run left the listing and returned: one appearance, no second
    // completion and no second jobs request.
    assert_eq!(
        summaries,
        [
            "workflow run Build & Verify (pull_request) completed: failure by sonesuke (run 9); failed jobs: test, build",
            "workflow run Build & Verify (pull_request) failure by sonesuke (run 9)",
        ]
    );
    let requests = requests.collect();
    let jobs: Vec<_> = requests
        .iter()
        .filter(|(_, request)| request.contains("/jobs"))
        .collect();
    assert_eq!(jobs.len(), 1);
}

#[test]
fn req_gh_16_runs_listing_uses_its_own_validator_and_keeps_listing_on_errors() {
    let first = runs(&[run_json(1, "queued", None)]);
    let done = runs(&[run_json(1, "completed", Some("success"))]);
    let (mut adapter, time, requests) = server(vec![
        (200, 5, "ETag: W/\"runs-one\"\r\n", &first),
        (304, 5, "ETag: W/\"runs-two\"\r\n", ""),
        (500, 5, "", ""),
        (200, 5, "", "{"),
        (200, 5, "", &done),
    ]);
    assert!(adapter.poll_runs(&target()).unwrap().is_empty());
    time.sleep(INTERVAL);
    assert!(adapter.poll_runs(&target()).unwrap().is_empty());
    time.sleep(INTERVAL);
    assert!(matches!(
        adapter.poll_runs(&target()),
        Err(Error::Status(500))
    ));
    time.sleep(INTERVAL);
    assert!(matches!(
        adapter.poll_runs(&target()),
        Err(Error::Run(RunError::Json(_)))
    ));
    time.sleep(INTERVAL);
    let changes = adapter.poll_runs(&target()).unwrap();
    assert_eq!(changes.len(), 1);
    let requests = requests.collect();
    assert!(!requests[0].1.to_ascii_lowercase().contains("if-none-match"));
    assert!(
        requests[1]
            .1
            .to_ascii_lowercase()
            .contains("if-none-match: w/\"runs-one\"")
    );
    for request in &requests[2..] {
        assert!(
            request
                .1
                .to_ascii_lowercase()
                .contains("if-none-match: w/\"runs-two\"")
        );
    }
}

#[test]
fn req_gh_16_runs_listing_rate_limit_blocks_events_and_jobs() {
    let failed = runs(&[run_json(5, "completed", Some("failure"))]);
    let (mut adapter, time, requests) = server(vec![
        (200, 5, "", NO_RUNS),
        (429, 4, "Retry-After: 90\r\n", ""),
        (200, 5, "", "[]"),
        (200, 0, "", &failed),
    ]);
    adapter.poll_runs(&target()).unwrap();
    time.sleep(INTERVAL);
    assert!(matches!(
        adapter.poll_runs(&target()),
        Err(Error::Status(429))
    ));
    // The secondary wait of the runs listing holds the event feed too.
    time.sleep(Duration::from_secs(89));
    assert!(adapter.poll(&target()).unwrap().is_empty());
    time.sleep(Duration::from_secs(1));
    adapter.poll(&target()).unwrap();
    // An exhausted quota skips the jobs listing: the line has no suffix.
    let changes = adapter.poll_runs(&target()).unwrap();
    assert_eq!(
        changes[0].summary,
        "workflow run Build & Verify (pull_request) completed: failure by sonesuke (run 5)"
    );
    let requests = requests.collect();
    assert_eq!(requests[2].0, 1150);
    assert_eq!(requests[3].0, 1150);
}

#[test]
fn req_gh_17_every_run_change_links_the_run() {
    let appeared = runs(&[run_json(4, "queued", None)]);
    let failed = runs(&[run_json(4, "completed", Some("failure"))]);
    let (mut adapter, time, _requests) = server(vec![
        (200, 5, "", NO_RUNS),
        (200, 5, "", &appeared),
        (200, 5, "", &failed),
        (200, 5, "", FAILED_JOBS),
    ]);
    adapter.poll_runs(&target()).unwrap();
    let mut changes = Vec::new();
    for _ in 0..2 {
        time.sleep(INTERVAL);
        changes.extend(adapter.poll_runs(&target()).unwrap());
    }
    assert_eq!(changes.len(), 2);
    for change in changes {
        assert_eq!(
            change.link.as_deref(),
            Some("https://github.com/owner/repo/actions/runs/4")
        );
    }
}

fn pull_events(ids: &[u64]) -> String {
    serde_json::to_string(
        &ids.iter()
            .map(|id| {
                serde_json::json!({
                    "id": id.to_string(), "type":"PullRequestEvent", "actor":{"login":"octocat"},
                    "payload":{"action":"opened","number":7,"pull_request":{"number":7}}
                })
            })
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

#[test]
fn conditional_pull_lookup_once_per_number_reuses_title_on_304() {
    let (mut adapter, time, requests) = server(vec![
        (200, 9, "", &pull_events(&[1])),
        (200, 8, "", &pull_events(&[3, 2])),
        (200, 7, "ETag: v1\r\n", r#"{"number":7,"title":"Fix it"}"#),
        (200, 6, "", &pull_events(&[4])),
        (304, 5, "ETag: v2\r\n", ""),
        (200, 4, "", &pull_events(&[5])),
        (500, 3, "", ""),
    ]);
    assert!(adapter.poll(&target()).unwrap().is_empty());
    for ids in [&[2, 3][..], &[4]] {
        time.sleep(INTERVAL);
        let changes = adapter.poll(&target()).unwrap();
        assert_eq!(changes.len(), ids.len());
        for (change, id) in changes.iter().zip(ids) {
            assert_eq!(
                change.summary,
                format!("PullRequestEvent.opened #7 Fix it by octocat (event {id})")
            );
            assert_eq!(
                change.link.as_deref(),
                Some("https://github.com/owner/repo/pull/7")
            );
        }
    }
    time.sleep(INTERVAL);
    assert_eq!(
        adapter.poll(&target()).unwrap()[0].summary,
        "PullRequestEvent.opened #7 by octocat (event 5)"
    );
    let log = requests.collect();
    for (index, validator) in [(2, None), (4, Some("v1")), (6, Some("v2"))] {
        let request = log[index].1.to_ascii_lowercase();
        assert!(request.starts_with("get /repos/owner/repo/pulls/7 http/1.1"));
        assert!(request.contains("authorization: bearer github_pat_test"));
        assert_eq!(
            request
                .lines()
                .find_map(|line| line.strip_prefix("if-none-match: ")),
            validator
        );
    }
}

#[test]
fn failed_or_mismatched_pull_keeps_both_changes_and_links() {
    for reply in [
        (500, 5, "", ""),
        (200, 5, "", r#"{"number":8,"title":"Wrong"}"#),
        (200, 5, "", "bad json"),
    ] {
        let (mut adapter, time, requests) = server(vec![
            (200, 7, "", "[]"),
            (200, 6, "", &pull_events(&[2, 1])),
            reply,
            (200, 4, "", EVENT),
        ]);
        adapter.poll(&target()).unwrap();
        time.sleep(INTERVAL);
        let changes = adapter.poll(&target()).unwrap();
        assert_eq!(changes.len(), 2);
        for (change, id) in changes.iter().zip(1..=2) {
            assert_eq!(
                change.summary,
                format!("PullRequestEvent.opened #7 by octocat (event {id})")
            );
            assert_eq!(
                change.link.as_deref(),
                Some("https://github.com/owner/repo/pull/7")
            );
        }
        time.sleep(INTERVAL);
        assert_eq!(adapter.poll(&target()).unwrap().len(), 1);
        assert!(
            requests.collect()[3]
                .1
                .starts_with("GET /repos/owner/repo/events")
        );
    }
}

#[test]
fn pull_lookup_observes_per_number_and_shared_deadlines() {
    let (mut adapter, time, requests) = server(vec![
        (200, 5, "", r#"{"number":7,"title":"First"}"#),
        (429, 4, "Retry-After: 90\r\n", ""),
        (200, 3, "", r#"{"number":7,"title":"Updated"}"#),
    ]);
    assert_eq!(adapter.pull(&target(), 7).unwrap().title, "First");
    time.sleep(Duration::from_secs(59));
    assert_eq!(adapter.pull(&target(), 7).unwrap().title, "First");
    assert!(adapter.pull(&target(), 8).is_none());
    time.sleep(Duration::from_secs(89));
    assert!(adapter.pull(&target(), 7).is_none());
    time.sleep(Duration::from_secs(1));
    assert_eq!(adapter.pull(&target(), 7).unwrap().title, "Updated");
    assert_eq!(
        requests
            .collect()
            .into_iter()
            .map(|(time, _)| time)
            .collect::<Vec<_>>(),
        [1000, 1059, 1149]
    );
}
