//! Fixtures shared by the tests: the key and the eight levels of `subscriptions` for it.
//!
//! The key is the thread `T1`, a `source`, and the target `owner/repo`. A level is built from
//! its three parts:
//!
//! - `subscribed`: the key's record `(source, owner/repo, T1)` is in `subscriptions`.
//! - `thread has others`: the record `(source, other-target, T1)` is in `subscriptions`.
//! - `target has others`: the record `(source, owner/repo, T2)` is in `subscriptions`.

#![allow(dead_code)]

use t3_signal_core::{Source, Subscription, Subscriptions, Target, ThreadId};

pub const KEY_THREAD: &str = "T1";
pub const OTHER_THREAD: &str = "T2";
pub const KEY_TARGET: &str = "owner/repo";
pub const OTHER_TARGET: &str = "other-target";

pub fn thread(id: &str) -> ThreadId {
    ThreadId::new(id).unwrap()
}

pub fn target(source: Source, value: &str) -> Target {
    Target::new(source, value).unwrap()
}

pub fn record(source: Source, target_value: &str, thread_id: &str) -> Subscription {
    Subscription {
        source,
        target: target(source, target_value),
        thread: thread(thread_id),
    }
}

/// One level of the state factor `subscriptions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level {
    pub subscribed: bool,
    pub thread_has_others: bool,
    pub target_has_others: bool,
}

impl Level {
    /// The `subscriptions` of this level for the key with `source`.
    pub fn subscriptions(self, source: Source) -> Subscriptions {
        let mut subscriptions = Subscriptions::new();
        if self.subscribed {
            subscriptions.insert(record(source, KEY_TARGET, KEY_THREAD));
        }
        if self.thread_has_others {
            subscriptions.insert(record(source, OTHER_TARGET, KEY_THREAD));
        }
        if self.target_has_others {
            subscriptions.insert(record(source, KEY_TARGET, OTHER_THREAD));
        }
        subscriptions
    }

    /// This level with `subscribed` in place of `not subscribed`, or the reverse.
    pub fn with_subscribed(self, subscribed: bool) -> Self {
        Self { subscribed, ..self }
    }

    /// The level as the behaviors name it.
    pub fn name(self) -> String {
        format!(
            "{}, {}, {}",
            if self.subscribed {
                "subscribed"
            } else {
                "not subscribed"
            },
            if self.thread_has_others {
                "thread has others"
            } else {
                "thread has no others"
            },
            if self.target_has_others {
                "target has others"
            } else {
                "target has no others"
            },
        )
    }
}

/// Every level of `subscriptions`.
pub fn all_levels() -> Vec<Level> {
    let mut levels = Vec::new();
    for subscribed in [false, true] {
        for thread_has_others in [false, true] {
            for target_has_others in [false, true] {
                levels.push(Level {
                    subscribed,
                    thread_has_others,
                    target_has_others,
                });
            }
        }
    }
    levels
}

/// The levels that have the given parts; `None` matches both values of a part.
pub fn levels(
    subscribed: Option<bool>,
    thread_has_others: Option<bool>,
    target_has_others: Option<bool>,
) -> Vec<Level> {
    all_levels()
        .into_iter()
        .filter(|level| {
            subscribed.is_none_or(|v| level.subscribed == v)
                && thread_has_others.is_none_or(|v| level.thread_has_others == v)
                && target_has_others.is_none_or(|v| level.target_has_others == v)
        })
        .collect()
}

/// Whether `text` is exactly one line ending with `\n` and containing no other line-breaking
/// character.
pub fn is_one_line(text: &str) -> bool {
    let Some(body) = text.strip_suffix('\n') else {
        return false;
    };
    !body.chars().any(|c| {
        matches!(
            c,
            '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        )
    })
}
