//! The requests and responses of the channel between the commands and the daemon.
//!
//! A command sends one [`Request`] and receives one [`Response`]; both are JSON objects. The
//! daemon computes the response with [`respond`] from its `subscriptions`. `subscribe` and
//! `unsubscribe` send their `source` and `target` arguments as given, so the daemon refuses an
//! unknown `source` or an empty `target` (a refused argument is answered only by a reachable
//! daemon). `list` checks `--format` before it talks to the daemon, so its request carries a
//! parsed [`Format`].

use serde::{Deserialize, Serialize};

use crate::command::{self, ExitStatus, Transition};
use crate::error::ChannelError;
use crate::subscription::{Format, Subscriptions, ThreadId};

/// The request of a command to the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "kebab-case")]
pub enum Request {
    /// `subscribe <source> <target>` for the resolved `thread`.
    Subscribe {
        /// The `source` argument as given.
        source: String,
        /// The `target` argument as given.
        target: String,
        /// The resolved `thread`.
        thread: ThreadId,
    },
    /// `unsubscribe <source> <target>` for the resolved `thread`.
    Unsubscribe {
        /// The `source` argument as given.
        source: String,
        /// The `target` argument as given.
        target: String,
        /// The resolved `thread`.
        thread: ThreadId,
    },
    /// `list` for the resolved `thread`.
    List {
        /// The resolved `thread`.
        thread: ThreadId,
        /// The parsed `--format`.
        format: Format,
    },
}

/// The daemon's response: what the command writes and the status it exits with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response {
    /// The exit status of the command.
    pub exit_status: ExitStatus,
    /// The exact text the command writes on standard output.
    pub stdout: String,
    /// The exact text the command writes on standard error.
    pub stderr: String,
}

impl Request {
    /// Encodes the request as one line of JSON.
    ///
    /// # Errors
    ///
    /// [`ChannelError::Encode`] if `serde_json` cannot encode it.
    pub fn to_json(&self) -> Result<String, ChannelError> {
        serde_json::to_string(self).map_err(ChannelError::Encode)
    }

    /// Parses a request from JSON.
    ///
    /// # Errors
    ///
    /// [`ChannelError::Request`] when `text` is not the JSON of a request.
    pub fn from_json(text: &str) -> Result<Self, ChannelError> {
        serde_json::from_str(text).map_err(ChannelError::Request)
    }
}

impl Response {
    /// Encodes the response as one line of JSON.
    ///
    /// # Errors
    ///
    /// [`ChannelError::Encode`] if `serde_json` cannot encode it.
    pub fn to_json(&self) -> Result<String, ChannelError> {
        serde_json::to_string(self).map_err(ChannelError::Encode)
    }

    /// Parses a response from JSON.
    ///
    /// # Errors
    ///
    /// [`ChannelError::Response`] when `text` is not the JSON of a response.
    pub fn from_json(text: &str) -> Result<Self, ChannelError> {
        serde_json::from_str(text).map_err(ChannelError::Response)
    }
}

/// The daemon's response to `request` and the `subscriptions` after it.
#[must_use]
pub fn respond(subscriptions: Subscriptions, request: Request) -> Transition {
    match request {
        Request::Subscribe {
            source,
            target,
            thread,
        } => command::subscribe(subscriptions, &source, &target, thread),
        Request::Unsubscribe {
            source,
            target,
            thread,
        } => command::unsubscribe(subscriptions, &source, &target, thread),
        Request::List { thread, format } => Transition {
            response: command::list_records(&subscriptions, &thread, format),
            subscriptions,
        },
    }
}
