//! The decision of `watch-and-notify` and the values of a failed delivery
//! (`docs/behaviors/watch-and-notify.md`). Posting and waiting are done by the I/O adapters.

use std::fmt;
use std::time::Duration;

use crate::notification::{Notification, UtcTimestamp, one_line};
use crate::subscription::{Source, Subscriptions, Target, ThreadId};

/// The number of retries of a failed delivery (`REQ-WATCH-05`).
pub const RETRY_COUNT: usize = 3;

/// One change of a `source` at a `target`, as the source's change detection produces it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The `source` that changed.
    pub source: Source,
    /// The changed `target`.
    pub target: Target,
    /// `<one line>`: what names the change.
    pub summary: String,
    /// `<URL or none>`: the URL of the change, if it has one.
    pub link: Option<String>,
    /// The time the daemon noticed the change.
    pub noticed_at: UtcTimestamp,
}

impl Change {
    /// The `notification` of this change.
    #[must_use]
    pub fn notification(&self) -> Notification<'_> {
        Notification {
            source: self.source,
            target: &self.target,
            change: &self.summary,
            at: self.noticed_at,
            link: self.link.as_deref(),
        }
    }
}

/// The `source state` of a `source` at a `target`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceState {
    /// The `source` did not change at the `target` since the last run.
    Unchanged,
    /// The `source` changed at the `target` since the last run.
    Changed(Change),
}

/// One `notification` to post to one `thread`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    /// The `source` of the change.
    pub source: Source,
    /// The changed `target`.
    pub target: Target,
    /// The subscribed `thread` that receives the `notification`.
    pub thread: ThreadId,
    /// The `notification` block, the `message` of the post.
    pub message: String,
}

impl Delivery {
    /// The failure to record when this delivery is still rejected after its retries.
    #[must_use]
    pub fn failure(&self) -> DeliveryFailure {
        DeliveryFailure {
            source: self.source,
            target: self.target.clone(),
            thread: self.thread.clone(),
        }
    }
}

/// The deliveries of one run of `watch-and-notify` for one `source state`: none when the source
/// is `unchanged`; otherwise one per subscription with the change's `source` and `target`, each
/// to that subscription's `thread`, ordered by `thread`. A `thread` not subscribed to that
/// `source` and `target` gets none. `subscriptions` is not changed.
#[must_use]
pub fn decide(subscriptions: &Subscriptions, state: &SourceState) -> Vec<Delivery> {
    let SourceState::Changed(change) = state else {
        return Vec::new();
    };
    let message = change.notification().render();
    subscriptions
        .of_target(change.source, &change.target)
        .map(|record| Delivery {
            source: change.source,
            target: change.target.clone(),
            thread: record.thread.clone(),
            message: message.clone(),
        })
        .collect()
}

/// A delivery that failed after its retries: the values the `delivery failure line` names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryFailure {
    /// The `source` of the failed delivery.
    pub source: Source,
    /// The `target` of the failed delivery.
    pub target: Target,
    /// The `thread` of the failed delivery.
    pub thread: ThreadId,
}

impl DeliveryFailure {
    /// The `delivery failure line` (without a line terminator): one line naming the `source`,
    /// the `target`, and the `thread`. A line break in the `target` or the `thread` is written
    /// as a space, so the line stays one line.
    #[must_use]
    pub fn line(&self) -> String {
        format!(
            "delivery failed: source {}, target {}, thread {}",
            self.source,
            one_line(self.target.as_str()),
            one_line(self.thread.as_str())
        )
    }
}

impl fmt::Display for DeliveryFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.line())
    }
}

/// The waits before the [`RETRY_COUNT`] retries of a failed delivery (`REQ-WATCH-05`): the
/// first is `first`, and each wait is twice the one before. A wait that would overflow
/// [`Duration`] is [`Duration::MAX`].
#[must_use]
pub fn retry_waits(first: Duration) -> [Duration; RETRY_COUNT] {
    let mut waits = [first; RETRY_COUNT];
    let mut wait = first;
    for slot in &mut waits {
        *slot = wait;
        wait = wait.saturating_mul(2);
    }
    waits
}
