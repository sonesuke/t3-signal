use std::ffi::OsStr;
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const UNRESOLVED: &str = "cannot resolve thread: set T3CODE_THREAD_ID or pass a thread id\n";
const UNREACHABLE: &str = "daemon unreachable\n";
const SOURCE: &str = "refused source \"bad\": expected github, aws-sns, or microsoft-teams\n";
const TARGET: &str = "refused target \"\" for source github: the target must be non-empty\n";

struct Fixture {
    dir: PathBuf,
    daemon: Option<Child>,
}

impl Fixture {
    fn offline() -> Self {
        // Keep the pathname short enough for Unix sockets on macOS.
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = PathBuf::from(format!(
            "/tmp/t3-signal-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self { dir, daemon: None }
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("daemon.sock")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_t3-signal"));
        cmd.env_remove("T3CODE_THREAD_ID")
            .env("T3_SIGNAL_SOCKET", self.socket())
            .args(args);
        cmd
    }

    fn start() -> Self {
        let mut fixture = Self::offline();
        fixture.launch(fixture.command(&["daemon"]), &fixture.socket());
        fixture
    }

    fn launch(&mut self, mut cmd: Command, path: &Path) {
        self.daemon = Some(
            // A test daemon must never consume messages from a developer's queue.
            cmd.env_remove("T3_SIGNAL_SQS_QUEUE_URL")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let start = Instant::now();
        while UnixStream::connect(path).is_err() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "daemon startup timed out"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn check(&self, args: &[&str], code: i32, stdout: &str, stderr: &str) {
        let output = self
            .command(args)
            .env("T3CODE_THREAD_ID", "a")
            .output()
            .unwrap();
        check(output, code, stdout, stderr);
    }

    fn subscribe(&self) {
        self.check(
            &["subscribe", "github", "repo"],
            0,
            "subscribed github repo\n",
            "",
        );
    }

    fn unresolved(&self, args: &[&str]) {
        check(self.command(args).output().unwrap(), 2, "", UNRESOLVED);
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(mut child) = self.daemon.take() {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(
                output.stdout.is_empty() && output.stderr.is_empty(),
                "{output:?}"
            );
        }
        fs::remove_dir_all(&self.dir).unwrap();
    }
}

fn check(output: Output, code: i32, stdout: &str, stderr: &str) {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert_eq!(output.stdout, stdout.as_bytes(), "{output:?}");
    assert_eq!(output.stderr, stderr.as_bytes(), "{output:?}");
}

#[test]
fn req_sub_01_accepts_explicit_thread_over_environment() {
    let f = Fixture::start();
    f.check(
        &["subscribe", "github", "repo", "b"],
        0,
        "subscribed github repo\n",
        "",
    );
    f.check(&["list", "b"], 0, "github\trepo\tb\n", "");
    f.check(&["list"], 0, "", "");
}

#[test]
fn req_sub_02_existing_subscription() {
    let f = Fixture::start();
    f.subscribe();
    f.check(
        &["subscribe", "github", "repo", "a"],
        0,
        "already subscribed github repo\n",
        "",
    );
    f.check(&["list"], 0, "github\trepo\ta\n", "");
}

#[test]
fn req_sub_03_refused_source() {
    let f = Fixture::start();
    f.check(&["subscribe", "bad", "repo"], 2, "", SOURCE);
    f.check(&["list"], 0, "", "");
}

#[test]
fn req_sub_04_refused_target() {
    let f = Fixture::start();
    f.check(&["subscribe", "github", ""], 2, "", TARGET);
    f.check(&["list"], 0, "", "");
}

#[test]
fn req_sub_05_unreachable_even_with_invalid_input() {
    Fixture::offline().check(&["subscribe", "bad", ""], 2, "", UNREACHABLE);
}

#[test]
fn req_sub_06_unresolved_thread() {
    Fixture::start().unresolved(&["subscribe", "github", "repo"]);
}

#[test]
fn req_unsub_01_removes_only_requested_thread() {
    let f = Fixture::start();
    f.subscribe();
    f.check(
        &["subscribe", "github", "repo", "b"],
        0,
        "subscribed github repo\n",
        "",
    );
    f.check(
        &["unsubscribe", "github", "repo", "b"],
        0,
        "unsubscribed github repo\n",
        "",
    );
    f.check(&["list", "b"], 0, "", "");
    f.check(&["list"], 0, "github\trepo\ta\n", "");
}

#[test]
fn req_unsub_02_no_subscription() {
    Fixture::start().check(
        &["unsubscribe", "github", "repo"],
        1,
        "",
        "no subscription github repo\n",
    );
}

#[test]
fn req_unsub_03_refused_source() {
    let f = Fixture::start();
    f.subscribe();
    f.check(&["unsubscribe", "bad", "repo"], 2, "", SOURCE);
    f.check(&["list"], 0, "github\trepo\ta\n", "");
}

#[test]
fn req_unsub_04_refused_target() {
    let f = Fixture::start();
    f.subscribe();
    f.check(&["unsubscribe", "github", ""], 2, "", TARGET);
    f.check(&["list"], 0, "github\trepo\ta\n", "");
}

#[test]
fn req_unsub_05_unreachable() {
    Fixture::offline().check(&["unsubscribe", "github", "repo"], 2, "", UNREACHABLE);
}

#[test]
fn req_unsub_06_unresolved_thread() {
    Fixture::start().unresolved(&["unsubscribe", "github", "repo"]);
}

#[test]
fn req_list_01_none() {
    Fixture::start().check(&["list"], 0, "", "");
}

#[test]
fn req_list_02_ordered_text() {
    let f = Fixture::start();
    f.subscribe();
    f.check(
        &["subscribe", "aws-sns", "topic"],
        0,
        "subscribed aws-sns topic\n",
        "",
    );
    f.check(
        &["list", "a", "--format", "text"],
        0,
        "aws-sns\ttopic\ta\ngithub\trepo\ta\n",
        "",
    );
}

#[test]
fn req_list_03_json() {
    let f = Fixture::start();
    f.check(&["list", "--format", "json"], 0, "[]\n", "");
    f.subscribe();
    f.check(
        &["list", "--format", "json", "a"],
        0,
        "[{\"source\":\"github\",\"target\":\"repo\",\"thread\":\"a\"}]\n",
        "",
    );
}

#[test]
fn req_list_04_unknown_format_before_connect() {
    let f = Fixture::start();
    let args = ["list", "--format", "yaml"];
    let diagnostic = "unknown --format \"yaml\": expected text or json\n";
    f.check(&args, 2, "", diagnostic);
    let probe = Fixture::offline();
    let listener = UnixListener::bind(probe.socket()).unwrap();
    listener.set_nonblocking(true).unwrap();
    probe.check(&args, 2, "", diagnostic);
    probe.unresolved(&["list"]);
    probe.unresolved(&["subscribe", "github", "repo"]);
    probe.unresolved(&["unsubscribe", "github", "repo"]);
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
}

#[test]
fn req_list_05_unreachable() {
    Fixture::offline().check(&["list", "--format", "json"], 2, "", UNREACHABLE);
}

#[test]
fn req_list_06_unresolved_thread() {
    let f = Fixture::start();
    f.unresolved(&["list"]);
    for value in [OsStr::new(""), OsStr::from_bytes(&[0xff])] {
        check(
            f.command(&["list"])
                .env("T3CODE_THREAD_ID", value)
                .output()
                .unwrap(),
            2,
            "",
            UNRESOLVED,
        );
    }
}

#[test]
fn silent_peer_times_out() {
    let f = Fixture::offline();
    let _listener = UnixListener::bind(f.socket()).unwrap();
    f.check(&["list"], 2, "", UNREACHABLE);
}

#[test]
fn malformed_request_does_not_stop_daemon_or_lose_state() {
    let f = Fixture::start();
    f.subscribe();
    UnixStream::connect(f.socket())
        .unwrap()
        .write_all(b"bad json\n")
        .unwrap();
    f.check(&["list"], 0, "github\trepo\ta\n", "");
}

#[test]
fn default_socket_in_home() {
    let mut f = Fixture::offline();
    let command = |args: &[&str]| {
        let mut cmd = f.command(args);
        cmd.env_remove("T3_SIGNAL_SOCKET").env("HOME", &f.dir);
        cmd
    };
    let mut client = command(&["list", "a"]);
    f.launch(command(&["daemon"]), &f.dir.join(".t3-signal.sock"));
    check(client.output().unwrap(), 0, "", "");
}

#[test]
fn invalid_argument_encoding_is_a_usage_error() {
    let output = Fixture::offline()
        .command(&["list"])
        .arg(OsStr::from_bytes(&[0xff]))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.starts_with(b"usage: "));
}

#[test]
fn malformed_response_is_an_operational_error() {
    use std::io::{BufRead, BufReader};
    let f = Fixture::offline();
    let listener = UnixListener::bind(f.socket()).unwrap();
    let peer = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = String::new();
        BufReader::new(&stream).read_line(&mut request).unwrap();
        stream.write_all(b"{}\n").unwrap();
    });
    f.check(&["list"], 2, "", UNREACHABLE);
    peer.join().unwrap();
}
