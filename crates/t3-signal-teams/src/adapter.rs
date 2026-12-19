//! The Microsoft Teams I/O adapter: the only module of `t3-signal` that talks to Microsoft Graph
//! and to Microsoft Entra ID (design rule **Pure Core and I/O Separation**).
//!
//! One round ([`Adapter::poll`]) reads every `microsoft-teams` target once, in order. For one
//! target the round starts with the kept `@odata.deltaLink`, or with the initial delta request
//! of the channel when none is kept, and follows `@odata.nextLink` until a page carries
//! `@odata.deltaLink`, which is kept for the next round; a `410 Gone` response restarts the
//! synchronization with a new initial delta request (`REQ-TEAMS-08`). Which messages of a page
//! are changes is decided by the pure [`crate::delta::detect`].
//!
//! - **Authentication (`REQ-TEAMS-05`):** the access token is obtained with the OAuth 2.0 client
//!   credentials flow (`grant_type=client_credentials`, `scope=https://graph.microsoft.com/.default`,
//!   which asks for the application permissions granted to the app, `ChannelMessage.Read.All`
//!   among them) from `T3_SIGNAL_TEAMS_TENANT_ID`, `T3_SIGNAL_TEAMS_CLIENT_ID`, and
//!   `T3_SIGNAL_TEAMS_CLIENT_SECRET`, and is replaced [`crate::REFRESH_MARGIN`] before it expires.
//! - **Throttling (`REQ-TEAMS-06`):** after a 429 response, the request is sent again once the
//!   seconds of `Retry-After` have elapsed, or once the exponential backoff has elapsed when the
//!   header is absent ([`crate::throttle`]).
//! - **Interval:** [`Adapter::run`] waits [`Config::poll_interval`] between two rounds; the
//!   default is one round a day, the most that Microsoft's polling requirements allow.
//! - **Links and pages:** a `@odata.nextLink` or `@odata.deltaLink` is followed or kept only when
//!   it passes [`crate::target::check_link`]: it parses with the URI parser of the HTTP client,
//!   and it is on the configured Microsoft Graph, so the bearer token is never sent to another
//!   host and no link that cannot be requested is ever kept. A round reads at most
//!   [`Config::max_pages_per_round`] pages, so links that do not advance end in
//!   [`AdapterError::TooManyPages`].
//!
//! The time and the waits go through [`Clock`], so that a test can pass paused time. The
//! failures of a round are values of [`AdapterError`]: one target failing does not stop the
//! others. A failed restart leaves no link to retry, so its outcome also carries the changes
//! detected before the expired link.

use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use t3_signal_core::{Change, Target, UtcTimestamp};
use ureq::http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER};

use crate::delta::{DeltaPage, DeltaState, Next, detect};
use crate::error::AdapterError;
use crate::message::ChangeContext;
use crate::target::{ChannelTarget, check_link};
use crate::throttle::{MAX_THROTTLE_RETRIES, throttle_wait};
use crate::token::{Token, TokenError};

/// The time between two rounds of polling: one round a day. Microsoft's Teams API overview
/// limits polling to see whether a resource has changed to once per day (only
/// `teamsAsyncOperation` may be polled more often) and names change notifications (webhooks) as
/// the way to hear of changes more often; apps that poll more "will be considered in violation of
/// the Microsoft APIs Terms of Use"
/// (<https://learn.microsoft.com/en-us/graph/api/resources/teams-api-overview#polling-requirements>).
/// The request ceilings of Microsoft Graph's throttling limits are a separate, higher bound.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(86_400);

/// The time limit of one HTTP request.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The most pages one round reads: the initial or delta request and the `@odata.nextLink` that
/// follow it, restarts included. Ten thousand pages hold more messages than any channel has,
/// so a round that reaches the bound has links that do not advance.
pub const MAX_PAGES_PER_ROUND: usize = 10_000;

/// The environment variable of the tenant id.
pub const ENV_TENANT_ID: &str = "T3_SIGNAL_TEAMS_TENANT_ID";

/// The environment variable of the client (application) id.
pub const ENV_CLIENT_ID: &str = "T3_SIGNAL_TEAMS_CLIENT_ID";

/// The environment variable of the client secret.
pub const ENV_CLIENT_SECRET: &str = "T3_SIGNAL_TEAMS_CLIENT_SECRET";

/// `https://graph.microsoft.com/v1.0`: the base URL of Microsoft Graph.
pub const GRAPH_BASE_URL: &str = "https://graph.microsoft.com/v1.0";

/// `https://graph.microsoft.com/.default`: the scope of the token request, which asks for every
/// application permission granted to the app.
pub const GRAPH_SCOPE: &str = "https://graph.microsoft.com/.default";

/// `https://login.microsoftonline.com`: the base URL of Microsoft Entra ID.
pub const LOGIN_BASE_URL: &str = "https://login.microsoftonline.com";

/// `https://teams.microsoft.com`: the base URL of the deep link of a message.
pub const TEAMS_BASE_URL: &str = "https://teams.microsoft.com";

const OK: u16 = 200;
const UNAUTHORIZED: u16 = 401;
const GONE: u16 = 410;
const TOO_MANY_REQUESTS: u16 = 429;

/// The configuration of the adapter: the credentials and the endpoints.
#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    /// The tenant of Microsoft Entra ID, the `{tenant}` of the token endpoint.
    pub tenant_id: String,
    /// The client (application) id of the app registration.
    pub client_id: String,
    /// The client secret of the app registration.
    pub client_secret: String,
    /// The base URL of Microsoft Graph requests: [`GRAPH_BASE_URL`].
    pub graph_base_url: String,
    /// The `scope` of the token request: [`GRAPH_SCOPE`].
    pub graph_scope: String,
    /// The base URL of the token endpoint: [`LOGIN_BASE_URL`].
    pub login_base_url: String,
    /// The base URL of the deep link of a message: [`TEAMS_BASE_URL`].
    pub teams_base_url: String,
    /// The time between two rounds: [`DEFAULT_POLL_INTERVAL`].
    pub poll_interval: Duration,
    /// The time limit of one HTTP request: [`DEFAULT_REQUEST_TIMEOUT`].
    pub request_timeout: Duration,
    /// The most pages one round reads before [`AdapterError::TooManyPages`]:
    /// [`MAX_PAGES_PER_ROUND`].
    pub max_pages_per_round: usize,
}

impl fmt::Debug for Config {
    /// Every field but the value of the client secret, which is shown as `Some(_)`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("tenant_id", &self.tenant_id)
            .field("client_id", &self.client_id)
            .field("client_secret", &"Some(_)")
            .field("graph_base_url", &self.graph_base_url)
            .field("graph_scope", &self.graph_scope)
            .field("login_base_url", &self.login_base_url)
            .field("teams_base_url", &self.teams_base_url)
            .field("poll_interval", &self.poll_interval)
            .field("request_timeout", &self.request_timeout)
            .field("max_pages_per_round", &self.max_pages_per_round)
            .finish()
    }
}

impl Config {
    /// The configuration of the credentials with the endpoints of Microsoft's cloud and the
    /// default interval and time limit.
    #[must_use]
    pub fn new(
        tenant_id: impl Into<String>,
        client_id: impl Into<String>,
        client_secret: impl Into<String>,
    ) -> Self {
        Self {
            tenant_id: tenant_id.into(),
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            graph_base_url: GRAPH_BASE_URL.to_string(),
            graph_scope: GRAPH_SCOPE.to_string(),
            login_base_url: LOGIN_BASE_URL.to_string(),
            teams_base_url: TEAMS_BASE_URL.to_string(),
            poll_interval: DEFAULT_POLL_INTERVAL,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            max_pages_per_round: MAX_PAGES_PER_ROUND,
        }
    }

    /// The configuration read from [`ENV_TENANT_ID`], [`ENV_CLIENT_ID`], and
    /// [`ENV_CLIENT_SECRET`], with the defaults of [`Config::new`].
    ///
    /// # Errors
    ///
    /// As [`Config::from_lookup`].
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|name| env::var(name).ok())
    }

    /// The configuration read through `lookup`, which gives the value of an environment
    /// variable, with the defaults of [`Config::new`].
    ///
    /// # Errors
    ///
    /// [`ConfigError::Missing`] for a variable `lookup` does not give, and [`ConfigError::Empty`]
    /// for one whose value is the empty string.
    pub fn from_lookup(
        mut lookup: impl FnMut(&'static str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        let mut variable = |name: &'static str| -> Result<String, ConfigError> {
            let value = lookup(name).ok_or(ConfigError::Missing(name))?;
            if value.is_empty() {
                return Err(ConfigError::Empty(name));
            }
            Ok(value)
        };
        Ok(Self::new(
            variable(ENV_TENANT_ID)?,
            variable(ENV_CLIENT_ID)?,
            variable(ENV_CLIENT_SECRET)?,
        ))
    }

    /// The token endpoint, `POST {login_base_url}/{tenant}/oauth2/v2.0/token`.
    #[must_use]
    pub fn token_url(&self) -> String {
        format!(
            "{}/{}/oauth2/v2.0/token",
            self.login_base_url.trim_end_matches('/'),
            self.tenant_id
        )
    }
}

/// A configuration that cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// The environment variable is not set.
    Missing(&'static str),
    /// The environment variable is the empty string.
    Empty(&'static str),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(name) => write!(f, "the environment variable {name} is not set"),
            Self::Empty(name) => write!(f, "the environment variable {name} is empty"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// The time and the waits of the adapter. The daemon passes [`SystemClock`]; a test passes
/// paused time, which moves only when the adapter waits.
pub trait Clock: Send + Sync {
    /// The current time, in seconds after the Unix epoch.
    fn unix_seconds(&self) -> u64;

    /// Returns after `wait` has elapsed.
    fn sleep(&self, wait: Duration);
}

/// The clock of the system: the wall clock and the sleep of the thread.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn unix_seconds(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since_epoch| since_epoch.as_secs())
    }

    fn sleep(&self, wait: Duration) {
        std::thread::sleep(wait);
    }
}

/// The Microsoft Teams I/O adapter.
///
/// It keeps the delta link of every target it has read and one access token, which it replaces
/// before it expires. The clock and the waits are those of the [`Clock`] it was built with.
pub struct Adapter {
    config: Config,
    clock: Arc<dyn Clock>,
    http: ureq::Agent,
    token: Option<Token>,
    states: BTreeMap<Target, DeltaState>,
}

impl fmt::Debug for Adapter {
    /// The configuration (without the client secret), whether a token is kept, and the kept delta
    /// links; the token, the HTTP client, and the clock are not shown.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Adapter")
            .field("config", &self.config)
            .field("token_kept", &self.token.is_some())
            .field("states", &self.states)
            .finish_non_exhaustive()
    }
}

/// The result of one round for one target.
#[derive(Debug)]
pub struct Outcome {
    /// The target that was read.
    pub target: Target,
    /// The changes read for the target (none during its first synchronization), or the failure
    /// that ended the round. Only a 410 invalidates the kept link on failure.
    pub result: Result<Vec<Change>, AdapterError>,
    /// Deliver these changes even on failure. Only a failed restart can leave changes
    /// that the next round cannot reread from the kept link.
    pub changes_before_failed_restart: Vec<Change>,
}

impl Adapter {
    /// The adapter with `config`, reading the time and waiting through `clock`.
    #[must_use]
    pub fn new(config: Config, clock: Arc<dyn Clock>) -> Self {
        let http = agent(config.request_timeout);
        Self {
            config,
            clock,
            http,
            token: None,
            states: BTreeMap::new(),
        }
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// The `@odata.deltaLink` kept for `target`, when a round reached one.
    #[must_use]
    pub fn delta_link(&self, target: &Target) -> Option<&str> {
        self.states.get(target)?.delta_link()
    }

    /// One round: every target is read once, in order. A target that is not of the form
    /// `<team-id>/<channel-id>` is [`AdapterError::Target`] and gets no request; a failure of
    /// one target does not stop the others.
    pub fn poll(&mut self, targets: &[Target]) -> Vec<Outcome> {
        targets
            .iter()
            .map(|target| self.poll_kept(target))
            .collect()
    }

    /// Polls until `stop` returns true: the outcomes of each round go to `on_outcomes`, then,
    /// unless `stop` returns true, the adapter waits [`Config::poll_interval`]. The first round
    /// is always read.
    pub fn run(
        &mut self,
        targets: &[Target],
        on_outcomes: &mut dyn FnMut(Vec<Outcome>),
        stop: &mut dyn FnMut() -> bool,
    ) {
        loop {
            let outcomes = self.poll(targets);
            on_outcomes(outcomes);
            if stop() {
                return;
            }
            self.clock.sleep(self.config.poll_interval);
        }
    }

    /// One round for `target` with its kept state.
    fn poll_kept(&mut self, target: &Target) -> Outcome {
        let mut state = self.states.remove(target).unwrap_or_default();
        let mut changes = Vec::new();
        let result = self.poll_target(target, &mut state, &mut changes);
        // With a valid cursor the next poll retries the same pages. After a 410
        // it builds a silent baseline instead, so these changes must go out now.
        let changes_before_failed_restart = if result.is_err() && state.is_initial() {
            std::mem::take(&mut changes)
        } else {
            Vec::new()
        };
        self.states.insert(target.clone(), state);
        Outcome {
            target: target.clone(),
            result: result.map(|()| changes),
            changes_before_failed_restart,
        }
    }

    /// One round for `target`: reads pages until one carries `@odata.deltaLink` and collects the
    /// changes read. The messages read before a restart are kept, since they are changes the
    /// kept delta link had not covered; the pages of the restart are a first synchronization and
    /// report none.
    fn poll_target(
        &mut self,
        target: &Target,
        state: &mut DeltaState,
        changes: &mut Vec<Change>,
    ) -> Result<(), AdapterError> {
        let channel = ChannelTarget::parse(target.as_str())?;
        let initial = channel.initial_delta_url(&self.config.graph_base_url);
        let mut url = state.start_url(&initial).to_string();
        let mut restarted = false;
        let mut pages = 0usize;
        loop {
            if pages >= self.config.max_pages_per_round {
                return Err(AdapterError::TooManyPages {
                    max_pages: self.config.max_pages_per_round,
                });
            }
            pages += 1;
            let response = self.get(&url)?;
            match response.status {
                OK => {
                    let page = DeltaPage::parse(&response.body)?;
                    let noticed_at = UtcTimestamp::from_unix_seconds(self.clock.unix_seconds());
                    let detection = detect(state, page)?;
                    let context = ChangeContext {
                        target,
                        channel: &channel,
                        teams_base_url: &self.config.teams_base_url,
                        tenant_id: &self.config.tenant_id,
                    };
                    changes.extend(
                        detection
                            .messages
                            .iter()
                            .map(|message| message.to_change(&context, noticed_at)),
                    );
                    // A link of the page is followed or kept only when it passes `check_link`:
                    // a link that is not a requestable URI is neither followed nor kept, so it
                    // cannot make every later round fail; a link to another host is never
                    // requested with the token.
                    let link = match &detection.next {
                        Next::More(link) | Next::Complete(link) => link,
                    };
                    check_link(&self.config.graph_base_url, link)?;
                    match detection.next {
                        Next::More(next) => url = next,
                        Next::Complete(delta) => {
                            *state = DeltaState::with_delta_link(delta);
                            return Ok(());
                        }
                    }
                }
                GONE if !restarted => {
                    restarted = true;
                    *state = DeltaState::new();
                    url = initial.clone();
                }
                GONE => return Err(AdapterError::GoneAfterRestart),
                status => {
                    return Err(AdapterError::Status {
                        status,
                        body: response.body,
                    });
                }
            }
        }
    }

    /// Sends `GET url` and returns the response. `url` must pass [`check_link`], or it is
    /// [`AdapterError::MalformedLink`] or [`AdapterError::ForeignLink`] and is not requested: a
    /// `@odata.nextLink` or `@odata.deltaLink` of a page never sends the bearer token to another
    /// host. This is the one place that attaches the token, so it makes the check itself.
    ///
    /// After a 429 response the request is sent again once the wait of `REQ-TEAMS-06` has
    /// elapsed, at most [`MAX_THROTTLE_RETRIES`] times. Every 429 response is waited for before
    /// anything else happens, the one after which the retries end too: the wait of that one is
    /// slept before [`AdapterError::Throttled`] is returned, so that no request, to this target
    /// or to another, is made before the seconds of `Retry-After` or the backoff have elapsed.
    /// The access token is taken before every attempt, so that a retry after a wait re-checks
    /// whether the token must be replaced before it expires (`REQ-TEAMS-05`). A 401 response
    /// drops the kept token, so that the next request obtains a new one.
    fn get(&mut self, url: &str) -> Result<HttpResponse, AdapterError> {
        check_link(&self.config.graph_base_url, url)?;
        let mut throttled = 0u32;
        loop {
            let token = self.access_token()?;
            let response = HttpResponse::read(
                self.http
                    .get(url)
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .header(ACCEPT, "application/json")
                    .call(),
            )?;
            if response.status != TOO_MANY_REQUESTS {
                if response.status == UNAUTHORIZED {
                    self.token = None;
                }
                return Ok(response);
            }
            self.clock.sleep(throttle_wait(
                response.retry_after.as_deref(),
                throttled + 1,
            ));
            throttled += 1;
            if throttled > MAX_THROTTLE_RETRIES {
                return Err(AdapterError::Throttled);
            }
        }
    }

    /// The access token to send: the kept one while it need not be replaced; otherwise a new one
    /// from the token endpoint, obtained with the client credentials flow (`REQ-TEAMS-05`).
    fn access_token(&mut self) -> Result<String, AdapterError> {
        let now = self.clock.unix_seconds();
        if let Some(token) = &self.token
            && !token.needs_replacement_at(now)
        {
            return Ok(token.access_token.clone());
        }
        let url = self.config.token_url();
        let body = Token::request_body(&[
            ("grant_type", "client_credentials"),
            ("client_id", self.config.client_id.as_str()),
            ("client_secret", self.config.client_secret.as_str()),
            ("scope", self.config.graph_scope.as_str()),
        ]);
        let response = HttpResponse::read(
            self.http
                .post(&url)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .send(&body),
        )?;
        if response.status != OK {
            return Err(AdapterError::Token(TokenError::Status(response.status)));
        }
        let token = Token::parse_response(&response.body, self.clock.unix_seconds())
            .map_err(AdapterError::Token)?;
        let access_token = token.access_token.clone();
        self.token = Some(token);
        Ok(access_token)
    }
}

/// One response as the adapter reads it.
struct HttpResponse {
    status: u16,
    retry_after: Option<String>,
    body: String,
}

impl HttpResponse {
    /// The response of a request, or [`AdapterError::Transport`] when the request did not
    /// complete. Every status is returned as it is; the adapter decides which ones it handles.
    fn read(
        response: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> Result<Self, AdapterError> {
        let mut response = response.map_err(AdapterError::Transport)?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(AdapterError::Transport)?;
        Ok(Self {
            status,
            retry_after,
            body,
        })
    }
}

/// The HTTP client: `ring` for TLS, every status returned as a response, no redirect followed
/// (Microsoft Graph and the token endpoint answer a request with its own status), and a time
/// limit on the whole request.
fn agent(timeout: Duration) -> ureq::Agent {
    // `ring` is the crypto provider because it builds with the C compiler of the CI shell alone.
    // rustls deprecates it because it has no post-quantum key exchange, which reading Microsoft
    // Graph does not need. The provider is installed once per process; when one is installed
    // already, the result says so and nothing changes.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let _ = provider.install_default();
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(timeout))
        .build();
    ureq::Agent::new_with_config(config)
}
