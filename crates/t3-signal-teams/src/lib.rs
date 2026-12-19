//! Microsoft Teams I/O adapter of `t3-signal`, the daemon that watches GitHub, AWS SNS, and
//! Microsoft Teams and notifies T3 Code threads in a fixed format when a change occurs.
//!
//! The daemon reads Microsoft Teams by polling (`docs/constraints/microsoft-teams-interface.md`,
//! `REQ-TEAMS-05`, `REQ-TEAMS-06`, `REQ-TEAMS-08`): for each `microsoft-teams` target (a team
//! and a channel), the adapter requests the channel's messages that changed since the last
//! round with a delta query and turns each new or changed message into a [`t3_signal_core::Change`].
//!
//! The crate follows the design rule **Pure Core and I/O Separation**
//! (`docs/rules/pure-core-and-io-separation.md`). The pure modules perform no I/O: every input
//! is an argument and every result is a return value.
//!
//! - [`target`]: the form of a `microsoft-teams` target, `<team-id>/<channel-id>`, the URLs of
//!   one channel, and the check a link of a page must pass to be followed or kept.
//! - [`delta`]: change detection. From the kept `@odata.deltaLink` and one fetched page, which
//!   messages are changes and what URL to request next (`REQ-TEAMS-08`).
//! - [`message`]: one message of a page as a `Change`: `<one line>` and `<URL or none>`.
//! - [`token`]: the access token of Microsoft Entra ID and when it must be replaced
//!   (`REQ-TEAMS-05`).
//! - [`throttle`]: the wait after a 429 response (`REQ-TEAMS-06`).
//!
//! The I/O adapter is [`adapter`]: the only module of `t3-signal` that talks to Microsoft Graph
//! and to Microsoft Entra ID. It performs the transport, the authentication, the time limits,
//! the rate limits, and the retries, and it depends on the pure modules above. The clock and the
//! waits are behind [`adapter::Clock`], so a test can pass paused time.
//!
//! Every failure an input the daemon does not control can cause is a value of a named error type
//! carried in a `Result` (design rule **Explicit Error Handling**, `docs/rules/explicit-error-handling.md`):
//! [`target::MalformedTarget`], [`delta::DeltaError`], [`token::TokenError`], and
//! [`error::AdapterError`], which the adapter's caller handles while it goes on.

pub mod adapter;
pub mod delta;
pub mod error;
pub mod message;
pub mod target;
pub mod throttle;
pub mod token;

pub use adapter::{
    Adapter, Clock, Config, ConfigError, DEFAULT_POLL_INTERVAL, MAX_PAGES_PER_ROUND, Outcome,
    SystemClock,
};
pub use delta::{DeltaError, DeltaPage, DeltaState, Detection, Next, detect};
pub use error::AdapterError;
pub use message::{ChangeContext, EXCERPT_LEN, Message};
pub use target::{ChannelTarget, LinkError, MalformedTarget, Part, check_link};
pub use throttle::{
    BACKOFF_FIRST_WAIT, MAX_THROTTLE_RETRIES, backoff_wait, retry_after, throttle_wait,
};
pub use token::{REFRESH_MARGIN, Token, TokenError};
