//! The wait after a 429 response of Microsoft Graph (pure module, `REQ-TEAMS-06`).
//!
//! After a 429 response, no request is made before the seconds in `Retry-After` have elapsed,
//! or before an exponential backoff has elapsed when the header is absent: the first wait is
//! [`BACKOFF_FIRST_WAIT`] and each further wait of the same request is twice the one before.
//! A request is sent again at most [`MAX_THROTTLE_RETRIES`] times.

use std::time::Duration;

/// The most times one request is sent again after 429 responses before its round gives up.
pub const MAX_THROTTLE_RETRIES: u32 = 5;

/// The wait before the first retry of a request that got a 429 response without `Retry-After`.
pub const BACKOFF_FIRST_WAIT: Duration = Duration::from_secs(2);

/// Beyond this many doublings, the backoff is `Duration::MAX` anyway.
const MAX_DOUBLINGS: u32 = 64;

/// The seconds of a `Retry-After` header: `Some` only for a non-negative integer of seconds,
/// which is the form Microsoft Graph documents. A header of any other form, for example an
/// HTTP-date, counts as absent.
#[must_use]
pub fn retry_after(header: Option<&str>) -> Option<Duration> {
    let seconds = header?.trim().parse::<u64>().ok()?;
    Some(Duration::from_secs(seconds))
}

/// The exponential backoff before the `consecutive`-th retry of one request (`1` for the first):
/// [`BACKOFF_FIRST_WAIT`] doubled `consecutive - 1` times, at most [`Duration::MAX`].
#[must_use]
pub fn backoff_wait(consecutive: u32) -> Duration {
    let mut wait = BACKOFF_FIRST_WAIT;
    for _ in 1..consecutive.min(MAX_DOUBLINGS) {
        wait = wait.saturating_mul(2);
    }
    wait
}

/// The wait before sending a request again after its `consecutive`-th 429 response (`1` for the
/// first): the seconds of `Retry-After`, else the exponential backoff.
#[must_use]
pub fn throttle_wait(retry_after_header: Option<&str>, consecutive: u32) -> Duration {
    retry_after(retry_after_header).unwrap_or_else(|| backoff_wait(consecutive))
}
