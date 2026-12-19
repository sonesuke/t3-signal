//! Subscription state: the `source`, the `target`, the `thread`, a subscription record, and the
//! `subscriptions` set.

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{EmptyTarget, RefusedInput};

/// The source that is watched.
///
/// The variants are declared in the order of their names (`aws-sns`, `github`,
/// `microsoft-teams`), so the derived order is the order of the names, which `list` uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    /// `aws-sns`
    AwsSns,
    /// `github`
    Github,
    /// `microsoft-teams`
    MicrosoftTeams,
}

impl Source {
    /// Every source, in order.
    pub const ALL: [Self; 3] = [Self::AwsSns, Self::Github, Self::MicrosoftTeams];

    /// The name of the source as the commands and the `notification` write it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AwsSns => "aws-sns",
            Self::Github => "github",
            Self::MicrosoftTeams => "microsoft-teams",
        }
    }

    /// Parses a `source` argument.
    ///
    /// # Errors
    ///
    /// [`RefusedInput::UnknownSource`] when `value` is not `github`, `aws-sns`, or
    /// `microsoft-teams`.
    pub fn parse(value: &str) -> Result<Self, RefusedInput> {
        Self::ALL
            .into_iter()
            .find(|source| source.as_str() == value)
            .ok_or_else(|| RefusedInput::UnknownSource(value.to_string()))
    }
}

impl FromStr for Source {
    type Err = RefusedInput;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A non-empty string identifying what is watched, for example `owner/repo`, an SNS topic ARN,
/// or a team and channel. Targets are ordered by their strings.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Target(String);

impl Target {
    /// Makes a target of a known `source`; the `source` is what the refusal names.
    ///
    /// # Errors
    ///
    /// [`RefusedInput::EmptyTarget`] when `value` is empty.
    pub fn new(source: Source, value: impl Into<String>) -> Result<Self, RefusedInput> {
        let value = value.into();
        if value.is_empty() {
            Err(RefusedInput::EmptyTarget(source))
        } else {
            Ok(Self(value))
        }
    }

    /// The target as a string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Target {
    type Error = EmptyTarget;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.is_empty() {
            Err(EmptyTarget)
        } else {
            Ok(Self(value))
        }
    }
}

impl From<Target> for String {
    fn from(target: Target) -> Self {
        target.0
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A T3 Code thread id: the `thread` that receives notifications. Thread ids are ordered by
/// their strings.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ThreadId(String);

impl ThreadId {
    /// Makes a thread id.
    ///
    /// # Errors
    ///
    /// [`RefusedInput::EmptyThread`] when `value` is empty.
    pub fn new(value: impl Into<String>) -> Result<Self, RefusedInput> {
        let value = value.into();
        if value.is_empty() {
            Err(RefusedInput::EmptyThread)
        } else {
            Ok(Self(value))
        }
    }

    /// The thread id as a string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ThreadId {
    type Error = RefusedInput;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<ThreadId> for String {
    fn from(thread: ThreadId) -> Self {
        thread.0
    }
}

impl fmt::Display for ThreadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A subscription record. The field order gives the derived order: by `source`, then `target`,
/// then `thread`, the order of the `list` lines and of the JSON array.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Subscription {
    /// The source that is watched.
    pub source: Source,
    /// What is watched.
    pub target: Target,
    /// The T3 Code thread that receives notifications.
    pub thread: ThreadId,
}

impl Subscription {
    /// Parses the `source` and `target` arguments of `subscribe` or `unsubscribe` into the key's
    /// record for `thread`. The `source` is checked first, so an unknown `source` is refused
    /// whatever the `target` is.
    ///
    /// # Errors
    ///
    /// [`RefusedInput::UnknownSource`] or [`RefusedInput::EmptyTarget`].
    pub fn parse(source: &str, target: &str, thread: ThreadId) -> Result<Self, RefusedInput> {
        let source = Source::parse(source)?;
        let target = Target::new(source, target)?;
        Ok(Self {
            source,
            target,
            thread,
        })
    }
}

/// The `subscriptions` set the daemon holds, iterated in the order of its records.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Subscriptions(BTreeSet<Subscription>);

impl Subscriptions {
    /// The empty set.
    #[must_use]
    pub const fn new() -> Self {
        Self(BTreeSet::new())
    }

    /// Whether `record` is in the set.
    #[must_use]
    pub fn contains(&self, record: &Subscription) -> bool {
        self.0.contains(record)
    }

    /// Adds `record`; returns whether it was not in the set before.
    pub fn insert(&mut self, record: Subscription) -> bool {
        self.0.insert(record)
    }

    /// Removes `record`; returns whether it was in the set before.
    pub fn remove(&mut self, record: &Subscription) -> bool {
        self.0.remove(record)
    }

    /// The number of records.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the set has no record.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Every record, ordered by `source`, then `target`, then `thread`.
    pub fn iter(&self) -> impl Iterator<Item = &Subscription> {
        self.0.iter()
    }

    /// The records of `thread`, ordered by `source`, then `target`.
    pub fn of_thread<'a>(&'a self, thread: &'a ThreadId) -> impl Iterator<Item = &'a Subscription> {
        self.0.iter().filter(move |record| &record.thread == thread)
    }

    /// The records with `source` and `target`, ordered by `thread`.
    pub fn of_target<'a>(
        &'a self,
        source: Source,
        target: &'a Target,
    ) -> impl Iterator<Item = &'a Subscription> {
        self.0
            .iter()
            .filter(move |record| record.source == source && &record.target == target)
    }
}

impl FromIterator<Subscription> for Subscriptions {
    fn from_iter<I: IntoIterator<Item = Subscription>>(records: I) -> Self {
        Self(records.into_iter().collect())
    }
}

impl<'a> IntoIterator for &'a Subscriptions {
    type Item = &'a Subscription;
    type IntoIter = std::collections::btree_set::Iter<'a, Subscription>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// The output format of `list`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Format {
    /// `--format` omitted, or `--format text`: one line per subscription.
    #[default]
    Text,
    /// `--format json`: one JSON array with one object per subscription.
    Json,
}

impl Format {
    /// Parses a `--format` value. An omitted `--format` is [`Format::default`], `text`.
    ///
    /// # Errors
    ///
    /// [`RefusedInput::UnknownFormat`] when `value` is not `text` or `json`.
    pub fn parse(value: &str) -> Result<Self, RefusedInput> {
        match value {
            "text" => Ok(Self::Text),
            "json" => Ok(Self::Json),
            other => Err(RefusedInput::UnknownFormat(other.to_string())),
        }
    }
}

impl FromStr for Format {
    type Err = RefusedInput;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}
