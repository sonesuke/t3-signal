//! Serial REST polling. Use one adapter for all repositories sharing a credential.
//! Each target keeps its own validator and event history while continuously watched.

mod detection;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::env::VarError;
use std::ffi::{OsStr, OsString};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub use detection::DetectionError;
use detection::{History, Response};
use t3_signal_core::{Change, Target, UtcTimestamp};
use ureq::http::{HeaderMap, HeaderValue};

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
struct Repository {
    history: History,
    next: Duration,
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
    /// A failed poll leaves the last valid snapshot intact for the next round.
    pub fn run(
        &mut self,
        mut targets: impl FnMut() -> Option<Vec<Target>>,
        mut report: impl FnMut(&Target, Result<Vec<Change>, Error>),
    ) {
        while let Some(round) = targets() {
            self.repositories.retain(|target, _| round.contains(target));
            for target in round {
                report(&target, self.poll(&target));
            }
            self.clock.sleep(INTERVAL);
        }
    }

    /// One non-waiting scheduling decision. Returns no changes when a wait is still
    /// in force. The HTTP request itself is synchronous and bounded by a timeout.
    pub fn poll(&mut self, target: &Target) -> Result<Vec<Change>, Error> {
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
        let now = self.clock.elapsed();
        let (next, etag) = {
            let repository = self.repositories.entry(target.clone()).or_default();
            (repository.next, repository.history.etag.clone())
        };
        if now < self.resume.max(next) {
            return Ok(Vec::new());
        }
        self.repositories.entry(target.clone()).or_default().next = now.saturating_add(INTERVAL);

        let mut retried = false;
        let (mut response, status) = loop {
            let mut request = self
                .http
                .get(format!("{}/repos/{name}/events?per_page=100", self.base))
                .header("Authorization", self.authorization.clone())
                .header("Accept", "application/vnd.github+json");
            if let Some(etag) = &etag {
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
            self.repositories.entry(target.clone()).or_default().next =
                received.saturating_add(INTERVAL.max(Duration::from_secs(interval)));
            if status == 401
                && !retried
                && wait.is_zero()
                && let TokenSource::GhCli { path } = &self.token_source
            {
                self.authorization = read_gh_token(path.as_deref())?;
                retried = true;
                continue;
            }
            break (response, status);
        };
        let fetched = match status {
            304 => Response::NotModified,
            200 => {
                let body = response
                    .body_mut()
                    .with_config()
                    .limit(16 * 1024 * 1024)
                    .read_to_vec()?;
                Response::Events(serde_json::from_slice(&body)?)
            }
            _ => return Err(Error::Status(status)),
        };
        let etag = response
            .headers()
            .get("etag")
            .map(|value| {
                value
                    .to_str()
                    .ok()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .ok_or(Error::Header("etag"))
            })
            .transpose()?;
        let at = UtcTimestamp::from_unix_seconds(self.clock.utc()?);
        let repository = self.repositories.entry(target.clone()).or_default();
        Ok(repository.history.detect(target, fetched, etag, at)?)
    }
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
