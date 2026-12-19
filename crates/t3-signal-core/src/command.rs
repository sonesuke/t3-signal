//! The transitions of `subscribe` and `unsubscribe` and the output of `list`, as values.
//!
//! Each function returns the exit status, the standard output, the standard error, and (for
//! `subscribe` and `unsubscribe`) the `subscriptions` after, as `docs/behaviors/subscribe.md`,
//! `unsubscribe.md`, and `list.md` state them for a reachable daemon. Standard output and
//! standard error are the exact text to write: every line ends with `\n`, and empty is `""`.

use serde::{Deserialize, Serialize};

use crate::channel::Response;
use crate::error::{InvalidExitStatus, RefusedInput};
use crate::subscription::{Format, Subscription, Subscriptions, ThreadId};

/// The exit status of a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub enum ExitStatus {
    /// `0`: success.
    Success,
    /// `1`: the request is well-formed but cannot be honored.
    NotHonored,
    /// `2`: a usage error or an operational error.
    Error,
}

impl ExitStatus {
    /// The numeric exit status.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Success => 0,
            Self::NotHonored => 1,
            Self::Error => 2,
        }
    }
}

impl TryFrom<u8> for ExitStatus {
    type Error = InvalidExitStatus;

    fn try_from(code: u8) -> Result<Self, InvalidExitStatus> {
        match code {
            0 => Ok(Self::Success),
            1 => Ok(Self::NotHonored),
            2 => Ok(Self::Error),
            other => Err(InvalidExitStatus(other)),
        }
    }
}

impl From<ExitStatus> for u8 {
    fn from(status: ExitStatus) -> Self {
        status.code()
    }
}

/// What a command does to `subscriptions`: the response the command writes and the
/// `subscriptions` after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    /// The exit status, standard output, and standard error.
    pub response: Response,
    /// The `subscriptions` after the command.
    pub subscriptions: Subscriptions,
}

/// `subscribe` with the `source` and `target` arguments for the resolved `thread`.
///
/// - The key's record not in `subscriptions`: it is added; exit `0`,
///   `subscribed <source> <target>` (`REQ-SUB-01`).
/// - The key's record in `subscriptions`: exit `0`, `already subscribed <source> <target>`
///   (`REQ-SUB-02`).
/// - An unknown `source` or an empty `target`: exit `2`, one `refused diagnostic`
///   (`REQ-SUB-03`, `REQ-SUB-04`).
#[must_use]
pub fn subscribe(
    mut subscriptions: Subscriptions,
    source: &str,
    target: &str,
    thread: ThreadId,
) -> Transition {
    let response = match Subscription::parse(source, target, thread) {
        Err(refused) => Response::refused(&refused),
        Ok(record) => {
            let line = format!("{} {}", record.source, record.target);
            if subscriptions.insert(record) {
                Response::stdout(format!("subscribed {line}"))
            } else {
                Response::stdout(format!("already subscribed {line}"))
            }
        }
    };
    Transition {
        response,
        subscriptions,
    }
}

/// `unsubscribe` with the `source` and `target` arguments for the resolved `thread`.
///
/// - The key's record in `subscriptions`: it is removed; exit `0`,
///   `unsubscribed <source> <target>` (`REQ-UNSUB-01`).
/// - The key's record not in `subscriptions`: exit `1`, `no subscription <source> <target>` on
///   standard error (`REQ-UNSUB-02`).
/// - An unknown `source` or an empty `target`: exit `2`, one `refused diagnostic`
///   (`REQ-UNSUB-03`, `REQ-UNSUB-04`).
#[must_use]
pub fn unsubscribe(
    mut subscriptions: Subscriptions,
    source: &str,
    target: &str,
    thread: ThreadId,
) -> Transition {
    let response = match Subscription::parse(source, target, thread) {
        Err(refused) => Response::refused(&refused),
        Ok(record) => {
            let line = format!("{} {}", record.source, record.target);
            if subscriptions.remove(&record) {
                Response::stdout(format!("unsubscribed {line}"))
            } else {
                Response {
                    exit_status: ExitStatus::NotHonored,
                    stdout: String::new(),
                    stderr: format!("no subscription {line}\n"),
                }
            }
        }
    };
    Transition {
        response,
        subscriptions,
    }
}

/// `list` with the `--format` value for the resolved `thread`. `--format` is checked first: an
/// unknown value is refused whatever `subscriptions` is (`REQ-LIST-04`). An omitted `--format`
/// is `text`, which the command line passes as `"text"`.
#[must_use]
pub fn list(subscriptions: &Subscriptions, thread: &ThreadId, format: &str) -> Response {
    match Format::parse(format) {
        Err(refused) => Response::refused(&refused),
        Ok(format) => list_records(subscriptions, thread, format),
    }
}

/// `list` with a parsed `--format`: the subscriptions of `thread`, ordered by `source`, then
/// `target`, then `thread` (`REQ-LIST-01`–`REQ-LIST-03`).
#[must_use]
pub fn list_records(subscriptions: &Subscriptions, thread: &ThreadId, format: Format) -> Response {
    let records: Vec<&Subscription> = subscriptions.of_thread(thread).collect();
    let stdout = match format {
        Format::Text => records
            .iter()
            .map(|record| format!("{}\t{}\t{}\n", record.source, record.target, record.thread))
            .collect(),
        Format::Json => match serde_json::to_string(&records) {
            Ok(array) => format!("{array}\n"),
            // A record has only string fields, so encoding it cannot fail.
            Err(error) => return Response::internal(&error),
        },
    };
    Response {
        exit_status: ExitStatus::Success,
        stdout,
        stderr: String::new(),
    }
}

impl Response {
    /// Exit `0` with one line on standard output.
    fn stdout(line: String) -> Self {
        Self {
            exit_status: ExitStatus::Success,
            stdout: format!("{line}\n"),
            stderr: String::new(),
        }
    }

    /// Exit `2` with the one diagnostic line of `refused` on standard error.
    #[must_use]
    pub fn refused(refused: &RefusedInput) -> Self {
        Self {
            exit_status: ExitStatus::Error,
            stdout: String::new(),
            stderr: format!("{}\n", refused.diagnostic()),
        }
    }

    /// Exit `2` with one line naming an error that only a programming error can cause.
    fn internal(error: &serde_json::Error) -> Self {
        Self {
            exit_status: ExitStatus::Error,
            stdout: String::new(),
            stderr: format!("internal error: {error}\n"),
        }
    }
}
