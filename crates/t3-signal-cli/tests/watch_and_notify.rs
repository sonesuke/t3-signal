//! Process tests of watch-and-notify. Run the production daemon module in a
//! separate process with loopback endpoints. All client commands use the binary.
// The outer crate supplies endpoints in place of the production defaults.
#[allow(dead_code)]
#[path = "../src/main.rs"]
mod cli;
#[path = "watch/endpoints.rs"]
mod endpoints;

#[path = "../../t3-signal-sns/tests/common/cert_signer.rs"]
mod cert_signer;
#[path = "../../t3-signal-t3code/tests/fake_mcp/mod.rs"]
mod fake_mcp;
#[path = "../../t3-signal-sns/tests/common/queue.rs"]
mod queue;
#[path = "../../t3-signal-sns/tests/common/mod.rs"]
mod sns;
use base64::{Engine as _, engine::general_purpose::STANDARD};
#[path = "../../t3-signal-teams/tests/common/mod.rs"]
mod teams;

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use fake_mcp::{FakeMcpServer, FakeThread, SendBehavior};
use serde_json::json;
use sns::{TOPIC_A, TOPIC_B};
use t3_signal_sns::SignatureVersion;
use t3_signal_t3code::{InteractionMode, RuntimeMode};
use teams::{FakeServer, PausedClock, ok};
use tokio::time::{sleep, timeout};

const CLI: &str = env!("CARGO_BIN_EXE_t3-signal");
const TOKEN: &str = "local-test-token";

// The integration-test executable supplies the otherwise private test endpoints.
// Using a subprocess keeps environment, stdout and stderr isolated per test.
#[test]
fn daemon() {
    if std::env::var_os("T3_SIGNAL_TEST_GRAPH").is_some() {
        assert_eq!(cli::main(), std::process::ExitCode::SUCCESS);
    }
}

async fn until(mut ready: impl FnMut() -> bool) {
    timeout(Duration::from_secs(15), async {
        while !ready() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for daemon");
}

struct Fixture {
    child: Option<Child>,
    socket: PathBuf,
    queue: queue::FakeQueue,
    sequence: usize,
    mcp: FakeMcpServer,
    github: FakeServer,
    graph: FakeServer,
    production: bool,
}

impl Fixture {
    async fn start(production: bool) -> Self {
        let mcp = FakeMcpServer::start(TOKEN).await;
        for thread in ["a", "b", "c"] {
            mcp.add_thread(FakeThread::writable(
                thread,
                RuntimeMode::Auto,
                InteractionMode::Default,
            ));
        }
        let graph = FakeServer::start(PausedClock::at(teams::T0));
        let github = FakeServer::start(PausedClock::at(teams::T0));
        let certificates = FakeServer::start(PausedClock::at(teams::T0));
        certificates.push_all([ok(String::from_utf8(
            sns::primary_identity().cert_pem.clone(),
        )
        .unwrap())]);
        let queue = queue::FakeQueue::start().await;
        let socket = PathBuf::from(format!(
            "/tmp/t3-watch-{}-{}",
            std::process::id(),
            queue.addr.port()
        ));
        let mut command = if production {
            let mut cmd = Command::new(CLI);
            cmd.env_remove("T3_SIGNAL_TEAMS_TENANT_ID")
                .env_remove("AWS_SECRET_ACCESS_KEY");
            cmd
        } else {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            // Keep the harness startup banner identical even on one-core hosts.
            cmd.env("RUST_TEST_THREADS", "2")
                // Equivalent to --nocapture without passing a libtest flag to cli::main.
                .env("RUST_TEST_NOCAPTURE", "1")
                .env("T3_SIGNAL_TEST_GITHUB", &github.base_url)
                .env("T3_SIGNAL_TEST_GRAPH", &graph.base_url)
                .env("T3_SIGNAL_TEST_SNS", &certificates.base_url)
                .env("AWS_SECRET_ACCESS_KEY", "test-secret")
                .env("T3_SIGNAL_TEST_SQS_ADDR", queue.addr.to_string())
                .env("T3_SIGNAL_TEST_SQS_CERT", STANDARD.encode(queue.cert))
                .env("T3_SIGNAL_TEAMS_TENANT_ID", teams::TENANT_ID)
                .env("T3_SIGNAL_TEAMS_CLIENT_ID", teams::CLIENT_ID)
                .env("T3_SIGNAL_TEAMS_CLIENT_SECRET", teams::CLIENT_SECRET);
            cmd
        };
        let child = command
            .arg("daemon")
            .env("T3_SIGNAL_SOCKET", &socket)
            .env("T3_SIGNAL_SQS_QUEUE_URL", queue::URL)
            .env("AWS_ACCESS_KEY_ID", "test-key")
            .env("AWS_REGION", "us-east-1")
            .env_remove("AWS_SESSION_TOKEN")
            .env("T3_MCP_URL", mcp.url())
            .env("T3_MCP_BEARER_TOKEN", TOKEN)
            .env("T3_SIGNAL_GITHUB_TOKEN", "github_pat_test")
            .env("ALL_PROXY", &github.base_url)
            .env("HTTPS_PROXY", &github.base_url)
            .env("NO_PROXY", "127.0.0.1")
            .env_remove("all_proxy")
            .env_remove("https_proxy")
            .env_remove("no_proxy")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let f = Self {
            child: Some(child),
            socket,
            queue,
            sequence: 0,
            mcp,
            github,
            graph,
            production,
        };
        until(|| std::os::unix::net::UnixStream::connect(&f.socket).is_ok()).await;
        f
    }

    fn command(&self, args: &[&str]) -> String {
        let out = Command::new(CLI)
            .args(args)
            .env("T3_SIGNAL_SOCKET", &self.socket)
            .output()
            .unwrap();
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    async fn enqueue(&mut self, topic: &str, id: &str) {
        let message = sns::sign_message(
            sns::primary_identity(),
            SignatureVersion::V2,
            sns::make_notification(topic, id, None, "deploy complete", Default::default()),
        );
        self.sequence += 1;
        let handle = format!("receipt-{}", self.sequence);
        self.queue.receive().await.deliver(
            &format!("sqs-{}", self.sequence),
            &handle,
            &sns::message_to_json(&message),
        );
        self.queue.delete(&handle).await.reply(200, "");
    }

    fn finish(mut self, stderr: &str) {
        if !stderr.is_empty() {
            use std::io::BufRead;
            let pipe = self.child.as_mut().unwrap().stderr.take().unwrap();
            let (send, line) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut reader = std::io::BufReader::new(pipe);
                let mut text = String::new();
                reader.read_line(&mut text).unwrap();
                send.send((text, reader)).unwrap();
            });
            let (text, reader) = line.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(text, stderr);
            assert!(reader.buffer().is_empty());
            self.child.as_mut().unwrap().stderr = Some(reader.into_inner());
        }
        let mut child = self.child.take().unwrap();
        child.kill().unwrap();
        let output = child.wait_with_output().unwrap();
        // The only output of the test runner itself is its startup banner.
        let banner = if self.production {
            ""
        } else {
            "\nrunning 1 test\n"
        };
        assert_eq!(String::from_utf8_lossy(&output.stdout), banner);
        assert!(output.stderr.is_empty(), "{output:?}");
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_file(&self.socket);
    }
}

#[tokio::test]
async fn req_watch_01() {
    let f = Fixture::start(false).await;
    let channel = teams::target();
    let page = json!({"@odata.deltaLink": f.graph.delta_url("1"), "value": []});
    f.graph.push_all([
        teams::token("token", 3600),
        ok(page.to_string()),
        ok(page.to_string()),
    ]);
    f.command(&["subscribe", "microsoft-teams", channel.as_str(), "a"]);
    until(|| f.graph.graph_requests().len() >= 2).await;
    assert_eq!(
        f.command(&["list", "a"]),
        format!("microsoft-teams\t{channel}\ta\n")
    );
    f.command(&["unsubscribe", "microsoft-teams", channel.as_str(), "a"]);
    let count = f.graph.graph_requests().len();
    sleep(Duration::from_millis(250)).await;
    assert_eq!(f.graph.graph_requests().len(), count);
    assert!(f.mcp.send_calls().is_empty());
    f.finish("");
}

#[tokio::test]
async fn req_watch_02() {
    let f = Fixture::start(true).await;
    // The real GitHub client uses a fixed HTTPS origin. The local proxy
    // rejects its CONNECT, isolating a transport failure without live traffic.
    f.command(&["subscribe", "github", "owner/repo", "c"]);
    until(|| !f.github.requests().is_empty()).await;
    assert_eq!(f.github.requests()[0].target, "api.github.com:443");
    f.command(&["subscribe", "microsoft-teams", "team/channel", "b"]);
    assert_eq!(
        f.command(&["list", "b"]),
        "microsoft-teams\tteam/channel\tb\n"
    );

    f.command(&["subscribe", "aws-sns", TOPIC_A, "a"]);
    f.command(&["unsubscribe", "aws-sns", TOPIC_A, "a"]);
    // The production daemon lacks the AWS secret. No SQS CONNECT reaches the proxy.
    assert_eq!(f.command(&["list", "a"]), "");
    // Without Teams credentials there was no connection to Entra or Graph.
    // GitHub reads both the event feed and the workflow runs listing.
    assert!(
        f.github
            .requests()
            .iter()
            .all(|request| request.target == "api.github.com:443")
    );
    assert!(f.mcp.send_calls().is_empty());
    f.finish("");
}

#[tokio::test]
async fn req_watch_02_unsubscribed_sns_message_is_deleted_without_a_post() {
    let mut f = Fixture::start(false).await;
    f.command(&["subscribe", "aws-sns", TOPIC_A, "a"]);
    f.command(&["unsubscribe", "aws-sns", TOPIC_A, "a"]);
    f.enqueue(TOPIC_A, "unwatched").await;
    assert!(f.mcp.send_calls().is_empty());
    assert_eq!(f.command(&["list", "a"]), "");
    f.finish("");
}

#[tokio::test]
async fn req_watch_02_returning_targets_skip_gap_even_after_a_failed_baseline() {
    let f = Fixture::start(false).await;
    let channel = teams::target();
    let page = |id: &str| {
        ok(json!({
            "@odata.deltaLink": f.graph.delta_url(id),
            "value": [{"id": id, "body": {"content": id}}]
        })
        .to_string())
    };
    let event = |id: &str| {
        ok(json!([{"id": id, "type": "PushEvent", "actor": {"login": "octocat"}}]).to_string())
    };
    f.github.push_all([ok("[]")]);
    f.graph
        .push_all([teams::token("token", 3600), page("initial")]);
    let targets = [
        ("github", "owner/repo"),
        ("microsoft-teams", channel.as_str()),
    ];
    for (source, target) in targets {
        f.command(&["subscribe", source, target, "a"]);
    }
    until(|| !f.github.requests().is_empty() && !f.graph.graph_requests().is_empty()).await;
    for (source, target) in targets {
        f.command(&["unsubscribe", source, target, "a"]);
    }

    let failed = teams::with_status(500, &[], "unavailable");
    f.github
        .push_all([failed.clone(), event("gap"), event("later")]);
    f.graph.push_all([failed, page("gap"), page("later")]);
    for (source, target) in targets {
        f.command(&["subscribe", source, target, "b"]);
    }
    until(|| f.github.requests().len() >= 4 && f.graph.graph_requests().len() >= 4).await;
    until(|| f.mcp.send_calls().len() >= 2).await;
    let sends = f.mcp.send_calls();
    assert_eq!(sends.len(), 2);
    for source in ["github", "microsoft-teams"] {
        assert!(
            sends.iter().any(|send| {
                let args = send.tool_arguments.as_ref().unwrap();
                let message = args["message"].as_str().unwrap();
                args["threadId"] == "b"
                    && message.contains(&format!("- source: {source}\n"))
                    && message.contains("later")
            }),
            "{sends:?}"
        );
    }
    // Overlapping subscriptions keep the baseline, even if the original
    // subscriber leaves before the next change.
    for (source, target) in targets {
        f.command(&["subscribe", source, target, "c"]);
        f.command(&["unsubscribe", source, target, "b"]);
    }
    f.github.push_all([event("continuous")]);
    f.graph.push_all([page("continuous")]);
    until(|| f.mcp.send_calls().len() >= 4).await;
    let sends = f.mcp.send_calls();
    assert_eq!(sends.len(), 4);
    for send in &sends[2..] {
        let args = send.tool_arguments.as_ref().unwrap();
        assert_eq!(args["threadId"], "c");
        assert!(args["message"].as_str().unwrap().contains("continuous"));
    }
    f.finish("");
}

#[tokio::test]
async fn req_watch_03_failed_restart_delivers_once_per_continuous_thread() {
    check_failed_restart(false).await;
}

#[tokio::test]
async fn req_watch_02_failed_restart_does_not_replay_across_a_gap() {
    check_failed_restart(true).await;
}

fn failed_round(graph: &FakeServer) {
    let page = json!({
        "@odata.nextLink": graph.next_url("next"),
        "value": [{"id": "observed", "body": {"content": "observed"}}]
    });
    graph.push_all([
        ok(page.to_string()),
        teams::with_status(410, &[], ""),
        teams::with_status(503, &[], "unavailable"),
    ]);
}

#[tokio::test]
async fn req_watch_02_new_watch_skips_changes_from_a_failed_first_round() {
    let f = Fixture::start(false).await;
    let channel = teams::target();
    let page = |id| {
        ok(json!({
            "@odata.deltaLink": f.graph.delta_url(id),
            "value": [{"id": id, "body": {"content": id}}]
        })
        .to_string())
    };
    f.graph
        .push_all([teams::token("token", 3600), page("initial")]);
    f.command(&["subscribe", "microsoft-teams", channel.as_str(), "a"]);
    until(|| !f.graph.graph_requests().is_empty()).await;
    f.command(&["unsubscribe", "microsoft-teams", channel.as_str(), "a"]);

    // The new watch reads the old cursor before it can establish its own baseline.
    failed_round(&f.graph);
    f.graph.push_all([page("observed"), page("later")]);
    f.command(&["subscribe", "microsoft-teams", channel.as_str(), "c"]);
    until(|| {
        f.mcp.send_calls().iter().any(|send| {
            send.tool_arguments.as_ref().unwrap()["message"]
                .as_str()
                .unwrap()
                .contains("later")
        })
    })
    .await;
    let sends = f.mcp.send_calls();
    assert_eq!(sends.len(), 1, "{sends:?}");
    assert_eq!(sends[0].tool_arguments.as_ref().unwrap()["threadId"], "c");
    f.finish("");
}

#[tokio::test]
async fn req_watch_05_failed_restart_retries_one_delivery() {
    let f = Fixture::start(false).await;
    let channel = teams::target();
    f.mcp.set_default_send(SendBehavior::HttpError {
        status: 503,
        body: String::new(),
    });
    let baseline = ok(json!({"@odata.deltaLink": f.graph.delta_url("initial")}).to_string());
    f.graph
        .push_all([teams::token("token", 3600), baseline.clone()]);
    failed_round(&f.graph);
    f.graph.push_all([baseline]);
    f.command(&["subscribe", "microsoft-teams", channel.as_str(), "a"]);
    until(|| f.mcp.send_calls().len() >= 4).await;
    let sends = f.mcp.send_calls();
    assert_eq!(sends.len(), 4);
    assert!(
        sends
            .iter()
            .all(|s| s.tool_arguments == sends[0].tool_arguments)
    );
    assert_eq!(
        f.command(&["list", "a"]),
        format!("microsoft-teams\t{channel}\ta\n")
    );
    f.finish(&format!(
        "delivery failed: source microsoft-teams, target {channel}, thread a\n"
    ));
}

async fn check_failed_restart(gap: bool) {
    let f = Fixture::start(false).await;
    let channel = teams::target();
    let command =
        |action, thread| f.command(&[action, "microsoft-teams", channel.as_str(), thread]);
    let message = |id| json!({"id": id, "body": {"content": id}});
    let page = |id, values| {
        ok(json!({
            "@odata.deltaLink": f.graph.delta_url(id), "value": values
        })
        .to_string())
    };
    // Hold back the delta until both threads are subscribed.
    f.graph
        .push_all([teams::token("token", 3600), page("initial", vec![])]);
    command("subscribe", "a");
    command("subscribe", "b");
    failed_round(&f.graph);
    until(|| f.mcp.send_calls().len() >= 2).await;

    if gap {
        command("unsubscribe", "a");
        command("unsubscribe", "b");
        command("subscribe", "c");
    }
    f.graph.push_all([
        page("recovered", vec![message("observed"), message("baseline")]),
        page("end", vec![message("later")]),
    ]);
    let mut expected = vec![("a", "observed"), ("b", "observed")];
    if gap {
        expected.push(("c", "later"));
    } else {
        expected.extend([("a", "later"), ("b", "later")]);
    }
    until(|| f.mcp.send_calls().len() >= expected.len()).await;
    let sends = f.mcp.send_calls();
    assert_eq!(sends.len(), expected.len());
    for (thread, text) in expected {
        assert!(
            sends.iter().any(|send| {
                let args = send.tool_arguments.as_ref().unwrap();
                let body = args["message"].as_str().unwrap();
                args["threadId"] == thread
                    && body.contains(&format!("- target: {channel}\n"))
                    && body
                        .lines()
                        .any(|line| line.starts_with("- change: ") && line.ends_with(text))
            }),
            "{sends:?}"
        );
    }
    f.finish("");
}

#[tokio::test]
async fn req_watch_03() {
    let mut f = Fixture::start(false).await;
    f.github.push_all([teams::with_status(500, &[], "failed")]);
    f.command(&["subscribe", "github", "owner/repo", "c"]);
    until(|| !f.github.requests().is_empty()).await;
    for thread in ["a", "b"] {
        f.command(&["subscribe", "aws-sns", TOPIC_A, thread]);
    }
    f.command(&["subscribe", "aws-sns", TOPIC_B, "c"]);
    f.enqueue(TOPIC_A, "one").await;
    f.enqueue(TOPIC_A, "one").await;
    until(|| f.mcp.send_calls().len() >= 2).await;
    f.command(&["unsubscribe", "aws-sns", TOPIC_A, "a"]);
    f.enqueue(TOPIC_A, "two").await;
    until(|| f.mcp.send_calls().len() >= 3).await;
    let mut threads: Vec<_> = f
        .mcp
        .send_calls()
        .into_iter()
        .map(|r| {
            r.tool_arguments.unwrap()["threadId"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    threads.sort();
    assert_eq!(threads, ["a", "b", "b"]);
    f.command(&["unsubscribe", "aws-sns", TOPIC_A, "b"]);
    f.enqueue(TOPIC_A, "three").await;
    f.finish("");
}

#[tokio::test]
async fn req_watch_04() {
    let mut f = Fixture::start(false).await;
    f.command(&["subscribe", "aws-sns", TOPIC_A, "a"]);
    f.enqueue(TOPIC_A, "format").await;
    until(|| !f.mcp.send_calls().is_empty()).await;
    let expected = format!(
        "### t3-signal: aws-sns change\n- source: aws-sns\n- target: {TOPIC_A}\n- change: deploy complete\n- at: 2026-01-01T00:00:00Z\n- link: none"
    );
    assert_eq!(
        f.mcp.send_calls()[0].tool_arguments.as_ref().unwrap()["message"],
        expected
    );
    f.github.push_all([
        ok("[]"),
        ok(r#"[{"id":"42","type":"PushEvent","actor":{"login":"octocat"}}]"#),
    ]);
    f.command(&["subscribe", "github", "owner/repo", "b"]);
    until(|| f.mcp.send_calls().len() >= 2).await;
    let expected = "### t3-signal: github change\n- source: github\n- target: owner/repo\n- change: PushEvent by octocat (event 42)\n- at: 2026-01-01T00:00:00Z\n- link: none";
    assert_eq!(
        f.mcp.send_calls()[1].tool_arguments.as_ref().unwrap()["message"],
        expected
    );
    f.command(&["unsubscribe", "github", "owner/repo", "b"]);
    let polls = f.github.requests().len();
    sleep(Duration::from_millis(250)).await;
    assert_eq!(f.github.requests().len(), polls);
    f.finish("");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn req_watch_05() {
    let mut f = Fixture::start(false).await;
    f.mcp.set_default_send(SendBehavior::HttpError {
        status: 503,
        body: String::new(),
    });
    f.command(&["subscribe", "aws-sns", TOPIC_A, "a"]);
    f.enqueue(TOPIC_A, "reject").await;
    until(|| !f.mcp.send_calls().is_empty()).await;
    // A Teams change can reach another thread during the failed delivery's backoff.
    f.mcp.push_send_behaviors([SendBehavior::AcceptJson]);
    let channel = teams::target();
    let changed = json!({
        "@odata.deltaLink": f.graph.delta_url("2"),
        "value": [{"id":"1", "body":{"content":"hello"}}]
    });
    f.graph.push_all([
        teams::token("token", 3600),
        ok(json!({"@odata.deltaLink": f.graph.delta_url("1")}).to_string()),
        ok(changed.to_string()),
    ]);
    f.command(&["subscribe", "microsoft-teams", channel.as_str(), "b"]);
    until(|| f.mcp.send_calls().len() >= 5).await;
    let sends = f.mcp.send_calls();
    assert_eq!(sends[1].tool_arguments.as_ref().unwrap()["threadId"], "b");
    let failed: Vec<_> = sends
        .iter()
        .filter(|r| r.tool_arguments.as_ref().unwrap()["threadId"] == "a")
        .collect();
    assert_eq!(failed.len(), 4);
    for (pair, seconds) in failed.windows(2).zip([1, 2, 4]) {
        assert!(pair[1].received_at - pair[0].received_at >= Duration::from_secs(seconds));
        assert_eq!(pair[0].tool_arguments, pair[1].tool_arguments);
    }
    assert_eq!(
        f.command(&["list", "a"]),
        format!("aws-sns\t{TOPIC_A}\ta\n")
    );
    f.finish(&format!(
        "delivery failed: source aws-sns, target {TOPIC_A}, thread a\n"
    ));
}
