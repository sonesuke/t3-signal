//! Serial REST polling. Use one adapter for all repositories sharing a credential.
//! Each target keeps its own validators, event history, and workflow run listing
//! while continuously watched.

mod detection;
#[cfg(test)]
mod tests;
mod workflow;

use std::collections::BTreeMap;
use std::env::VarError;
use std::ffi::{OsStr, OsString};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub use detection::DetectionError;
use detection::{History, Pull, Response};
use t3_signal_core::{Change, Target, UtcTimestamp};
use ureq::http::{HeaderMap, HeaderValue};
pub use workflow::RunError;
use workflow::{Report, RunHistory};

const INTERVAL: Duration = Duration::from_secs(60);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("GitHub token is empty or malformed")]
    Token,
    #[error("failed to execute gh auth token")]
    GhSpawn(#[source] std::io::Error),
    #[error("gh auth token exited with status {0}")]
    GhExit(ExitStatus),
    #[error("expected an owner/repo target")]
    Target,
    #[error("GitHub transport failed")]
    Transport(#[from] ureq::Error),
    #[error("GitHub returned HTTP {0}")]
    Status(u16),
    #[error("missing or malformed GitHub header: {0}")]
    Header(&'static str),
    #[error("invalid GitHub events response")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Detection(#[from] DetectionError),
    #[error(transparent)]
    Run(#[from] RunError),
    #[error("a GitHub rate limit wait is in force")]
    Waiting,
    #[error("system time precedes the Unix epoch")]
    Clock(#[from] std::time::SystemTimeError),
}

trait Clock: Send {
    fn elapsed(&self) -> Duration;
    fn utc(&self) -> Result<u64, Error>;
    fn sleep(&self, delay: Duration);
}

impl Clock for Instant {
    fn elapsed(&self) -> Duration {
        Instant::elapsed(self)
    }

    fn utc(&self) -> Result<u64, Error> {
        Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
    }

    fn sleep(&self, delay: Duration) {
        std::thread::sleep(delay);
    }
}

#[derive(Default)]
struct PullCache {
    next: Duration,
    etag: Option<String>,
    pull: Option<Pull>,
    failed: bool,
}

#[derive(Default)]
struct Repository {
    pulls: BTreeMap<u64, PullCache>,
    history: History,
    next: Duration,
    runs: RunHistory,
    runs_next: Duration,
}

enum TokenSource {
    Env,
    GhCli { path: Option<OsString> },
}

pub struct Adapter {
    http: ureq::Agent,
    authorization: HeaderValue,
    token_source: TokenSource,
    base: String,
    clock: Box<dyn Clock>,
    resume: Duration,
    repositories: BTreeMap<Target, Repository>,
}

impl Adapter {
    /// Read the GitHub token from `T3_SIGNAL_GITHUB_TOKEN`, or run `gh auth token`
    /// when the environment variable is unset.
    pub fn from_env() -> Result<Self, Error> {
        Self::from_env_with(
            std::env::var("T3_SIGNAL_GITHUB_TOKEN"),
            None,
            "https://api.github.com".into(),
            Box::new(Instant::now()),
        )
    }

    fn from_env_with(
        env_token: Result<String, VarError>,
        path: Option<OsString>,
        base: String,
        clock: Box<dyn Clock>,
    ) -> Result<Self, Error> {
        let (authorization, token_source) = match env_token {
            Ok(token) => (authorization_header(&token)?, TokenSource::Env),
            Err(VarError::NotPresent) => {
                (read_gh_token(path.as_deref())?, TokenSource::GhCli { path })
            }
            Err(VarError::NotUnicode(_)) => return Err(Error::Token),
        };
        Ok(Self::with_authorization(
            authorization,
            token_source,
            base,
            clock,
        ))
    }

    #[cfg(test)]
    fn new(token: &str, base: String, clock: Box<dyn Clock>) -> Result<Self, Error> {
        Ok(Self::with_authorization(
            authorization_header(token)?,
            TokenSource::Env,
            base,
            clock,
        ))
    }

    fn with_authorization(
        authorization: HeaderValue,
        token_source: TokenSource,
        base: String,
        clock: Box<dyn Clock>,
    ) -> Self {
        // rustls deprecated ring because it lacks post-quantum key exchange.
        // This client accepts that limitation to build with the CI C compiler
        // without the extra build dependencies of aws-lc-rs.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let tls = ureq::tls::TlsConfig::builder()
            .unversioned_rustls_crypto_provider(provider.into())
            .build();
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .user_agent("t3-signal")
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .build();
        Self {
            http: ureq::Agent::new_with_config(config),
            authorization,
            token_source,
            base,
            clock,
            resume: Duration::ZERO,
            repositories: BTreeMap::new(),
        }
    }

    /// Visit the current targets every minute until the caller returns None.
    /// Supply the complete set of watched repositories each round. A target
    /// absent for a round starts from a fresh baseline when it returns.
    /// Each round reports twice per target: the event feed, then the workflow
    /// runs listing. A failed poll leaves the last valid snapshot intact.
    pub fn run(
        &mut self,
        mut targets: impl FnMut() -> Option<Vec<Target>>,
        mut report: impl FnMut(&Target, Result<Vec<Change>, Error>),
    ) {
        while let Some(round) = targets() {
            self.repositories.retain(|target, _| round.contains(target));
            for target in round {
                report(&target, self.poll(&target));
                report(&target, self.poll_runs(&target));
            }
            self.clock.sleep(INTERVAL);
        }
    }

    /// One non-waiting scheduling decision for the event feed. Returns no
    /// changes when a wait is still in force. The HTTP request itself is
    /// synchronous and bounded by a timeout.
    pub fn poll(&mut self, target: &Target) -> Result<Vec<Change>, Error> {
        let name = repository(target)?;
        let now = self.clock.elapsed();
        let repository = self.repositories.entry(target.clone()).or_default();
        if now < self.resume.max(repository.next) {
            return Ok(Vec::new());
        }
        repository.next = now.saturating_add(INTERVAL);
        let etag = repository.history.etag.clone();

        let url = format!("{}/repos/{name}/events?per_page=100", self.base);
        let (mut response, next) = self.get(&url, etag.as_deref())?;
        self.repositories.entry(target.clone()).or_default().next = next;
        let fetched = match response.status().as_u16() {
            304 => Response::NotModified,
            200 => Response::Events(serde_json::from_slice(&body(&mut response)?)?),
            status => return Err(Error::Status(status)),
        };
        let etag = etag_header(response.headers())?;
        let at = UtcTimestamp::from_unix_seconds(self.clock.utc()?);
        let repository = self.repositories.entry(target.clone()).or_default();
        let events = repository.history.new_events(fetched, etag)?;
        // Even a slow round must never retry a failed lookup.
        let mut round = BTreeMap::new();
        let mut changes = Vec::with_capacity(events.len());
        for event in events {
            let pull = event.pull_number().and_then(|number| {
                round
                    .entry(number)
                    .or_insert_with(|| self.pull(target, number))
                    .as_ref()
            });
            changes.push(event.change(target, at, pull));
        }
        Ok(changes)
    }

    fn pull(&mut self, target: &Target, number: u64) -> Option<Pull> {
        let now = self.clock.elapsed();
        let cache = self
            .repositories
            .entry(target.clone())
            .or_default()
            .pulls
            .entry(number)
            .or_default();
        if now < cache.next {
            return if cache.failed {
                None
            } else {
                cache.pull.clone()
            };
        }
        if now < self.resume {
            return None;
        }
        cache.next = now.saturating_add(INTERVAL);
        cache.failed = true;
        let etag = cache.etag.clone();
        let url = format!("{}/repos/{}/pulls/{number}", self.base, target.as_str());
        // A transport or validation failure costs only the title. Keep the last
        // successful validator and body together for a later conditional GET.
        let (mut response, next) = self.request(&url, etag.as_deref(), false).ok()?;
        let cache = self.repositories.get_mut(target)?.pulls.get_mut(&number)?;
        cache.next = next;
        let validator = etag_header(response.headers()).ok()?;
        match response.status().as_u16() {
            200 => {
                let pull: Pull = serde_json::from_slice(&body(&mut response).ok()?).ok()?;
                if pull.number != number {
                    return None;
                }
                cache.pull = Some(pull);
                cache.etag = validator;
            }
            304 if etag.is_some() => cache.etag = validator.or(etag),
            _ => return None,
        }
        cache.failed = false;
        cache.pull.clone()
    }

    /// One non-waiting scheduling decision for the workflow runs listing,
    /// with the validator and rate limit handling of the event feed. A completed
    /// failing run names its failed jobs from one read of its jobs listing; a
    /// jobs listing that fails leaves the line without them.
    pub fn poll_runs(&mut self, target: &Target) -> Result<Vec<Change>, Error> {
        let name = repository(target)?;
        let now = self.clock.elapsed();
        let repository = self.repositories.entry(target.clone()).or_default();
        if now < self.resume.max(repository.runs_next) {
            return Ok(Vec::new());
        }
        repository.runs_next = now.saturating_add(INTERVAL);
        let etag = repository.runs.etag.clone();

        let url = format!("{}/repos/{name}/actions/runs?per_page=100", self.base);
        let (mut response, next) = self.get(&url, etag.as_deref())?;
        self.repositories
            .entry(target.clone())
            .or_default()
            .runs_next = next;
        let listing = match response.status().as_u16() {
            304 => None,
            200 => Some(workflow::parse_runs(&body(&mut response)?)?),
            status => return Err(Error::Status(status)),
        };
        let etag = etag_header(response.headers())?;
        let repository = self.repositories.entry(target.clone()).or_default();
        let found = repository.runs.detect(listing, etag)?;
        let at = UtcTimestamp::from_unix_seconds(self.clock.utc()?);
        let mut changes = Vec::with_capacity(found.len());
        for (run, report) in found {
            let failed = (report == Report::Completed && run.names_failed_jobs())
                .then(|| self.failed_jobs(name, run.id))
                // A failed jobs listing costs only the suffix.
                .and_then(Result::ok);
            let summary = workflow::line(&run, report, failed.as_deref());
            changes.push(workflow::change(target, &run, summary, at));
        }
        Ok(changes)
    }

    /// Read a run's jobs listing once and return the names of its failed jobs.
    fn failed_jobs(&mut self, name: &str, run_id: u64) -> Result<Vec<String>, Error> {
        if self.clock.elapsed() < self.resume {
            return Err(Error::Waiting);
        }
        let url = format!(
            "{}/repos/{name}/actions/runs/{run_id}/jobs?per_page=100",
            self.base
        );
        let (mut response, _) = self.get(&url, None)?;
        match response.status().as_u16() {
            200 => Ok(workflow::parse_failed_jobs(&body(&mut response)?)?),
            status => Err(Error::Status(status)),
        }
    }

    /// One GET under the shared rate limit, retried once with a fresh GitHub
    /// CLI token after a 401. Returns the response and when the same endpoint
    /// may be requested next.
    fn get(
        &mut self,
        url: &str,
        etag: Option<&str>,
    ) -> Result<(ureq::http::Response<ureq::Body>, Duration), Error> {
        self.request(url, etag, true)
    }

    fn request(
        &mut self,
        url: &str,
        etag: Option<&str>,
        mut refresh_token: bool,
    ) -> Result<(ureq::http::Response<ureq::Body>, Duration), Error> {
        loop {
            let mut request = self
                .http
                .get(url)
                .header("Authorization", self.authorization.clone())
                .header("Accept", "application/vnd.github+json");
            if let Some(etag) = etag {
                request = request.header("If-None-Match", etag);
            }
            let response = request.call()?;
            let received = self.clock.elapsed();
            let status = response.status().as_u16();
            let headers = response.headers();
            // Record the credential-wide deadline before any body or validator error.
            let utc = self.clock.utc()?;
            let (wait, validation) = rate_limit(headers, status, utc);
            self.resume = received.saturating_add(wait);
            validation?;
            let interval = seconds(headers, "x-poll-interval")?.unwrap_or_default();
            let next = received.saturating_add(INTERVAL.max(Duration::from_secs(interval)));
            if status == 401
                && refresh_token
                && wait.is_zero()
                && let TokenSource::GhCli { path } = &self.token_source
            {
                self.authorization = read_gh_token(path.as_deref())?;
                refresh_token = false;
                continue;
            }
            return Ok((response, next));
        }
    }
}

/// The `owner/repo` path of a target, rejecting anything that could change
/// the request path.
fn repository(target: &Target) -> Result<&str, Error> {
    let name = target.as_str();
    let (owner, repo) = name.split_once('/').ok_or(Error::Target)?;
    for part in [owner, repo] {
        if matches!(part, "" | "." | "..")
            || !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return Err(Error::Target);
        }
    }
    Ok(name)
}

fn body(response: &mut ureq::http::Response<ureq::Body>) -> Result<Vec<u8>, Error> {
    Ok(response
        .body_mut()
        .with_config()
        .limit(16 * 1024 * 1024)
        .read_to_vec()?)
}

fn etag_header(headers: &HeaderMap) -> Result<Option<String>, Error> {
    headers
        .get("etag")
        .map(|value| {
            value
                .to_str()
                .ok()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .ok_or(Error::Header("etag"))
        })
        .transpose()
}

fn authorization_header(token: &str) -> Result<HeaderValue, Error> {
    if token.is_empty() || token.contains(char::is_whitespace) {
        return Err(Error::Token);
    }
    let mut authorization =
        HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| Error::Token)?;
    authorization.set_sensitive(true);
    Ok(authorization)
}

fn read_gh_token(path: Option<&OsStr>) -> Result<HeaderValue, Error> {
    let mut command = Command::new("gh");
    command.args(["auth", "token"]).stdin(Stdio::null());
    if let Some(path) = path {
        command.env("PATH", path);
    }
    let output = command.output().map_err(Error::GhSpawn)?;
    if !output.status.success() {
        return Err(Error::GhExit(output.status));
    }
    let stdout = String::from_utf8(output.stdout).map_err(|_| Error::Token)?;
    authorization_header(stdout.trim())
}

fn seconds(headers: &HeaderMap, name: &'static str) -> Result<Option<u64>, Error> {
    headers
        .get(name)
        .map(|value| {
            value
                .to_str()
                .ok()
                .and_then(|s| s.parse().ok())
                .ok_or(Error::Header(name))
        })
        .transpose()
}

/// Apply both limits even when one header is malformed. A missing reset with
/// exhausted quota costs one full primary window. Deadlines use monotonic time.
fn rate_limit(headers: &HeaderMap, status: u16, utc: u64) -> (Duration, Result<(), Error>) {
    let remaining = seconds(headers, "x-ratelimit-remaining");
    let reset = seconds(headers, "x-ratelimit-reset");
    let retry = seconds(headers, "retry-after");
    let mut wait = 0;
    if !matches!(remaining, Ok(Some(1..))) {
        wait = match reset {
            Ok(Some(epoch)) => epoch.saturating_sub(utc).saturating_add(1),
            _ => 3600,
        };
    }
    if matches!(status, 403 | 429) {
        wait = wait.max(match retry {
            Ok(Some(delay)) => delay,
            _ => 60,
        });
    }
    let validation = remaining
        .and_then(|n| n.ok_or(Error::Header("x-ratelimit-remaining")))
        .and_then(|_| reset?.ok_or(Error::Header("x-ratelimit-reset")))
        .and_then(|_| retry.map(|_| ()));
    (Duration::from_secs(wait), validation)
}
