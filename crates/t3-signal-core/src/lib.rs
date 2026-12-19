//! Pure core of `t3-signal`, the daemon that watches GitHub, AWS SNS, and Microsoft Teams and
//! notifies T3 Code threads in a fixed format when a change occurs.
//!
//! This crate holds the pure modules of the design rule **Pure Core and I/O Separation**
//! (`docs/rules/pure-core-and-io-separation.md`):
//!
//! - [`subscription`]: the `subscriptions` set and its records.
//! - [`command`]: the transitions of `subscribe` and `unsubscribe` and the output of `list`
//!   (`docs/behaviors/subscribe.md`, `unsubscribe.md`, `list.md`).
//! - [`channel`]: the requests and responses of the channel between the commands and the daemon.
//! - [`watch`]: the decision of `watch-and-notify` and the values of a failed delivery
//!   (`docs/behaviors/watch-and-notify.md`).
//! - [`notification`]: the six-line `notification` block (`REQ-WATCH-04`, `REQ-T3-06`).
//! - [`error`]: the named error types of refused input and of the channel.
//!
//! No function of this crate reads or writes the file system, the network, the environment, or
//! the clock, exits the process, or uses shared mutable state: every input is an argument and
//! every result is a return value. The time of a `notification` is an argument.

pub mod channel;
pub mod command;
pub mod error;
pub mod notification;
pub mod subscription;
pub mod watch;

pub use channel::{Request, Response, respond};
pub use command::{ExitStatus, Transition, list, list_records, subscribe, unsubscribe};
pub use error::{ChannelError, EmptyTarget, InvalidExitStatus, RefusedInput};
pub use notification::{MAX_MESSAGE_LEN, Notification, UtcTimestamp};
pub use subscription::{Format, Source, Subscription, Subscriptions, Target, ThreadId};
pub use watch::{Change, Delivery, DeliveryFailure, RETRY_COUNT, SourceState, decide, retry_waits};
