//! Repository events as values. An empty change list means unchanged.

use std::collections::BTreeSet;

use serde::Deserialize;
use t3_signal_core::{Change, Source, Target, UtcTimestamp};

#[derive(Default)]
pub(crate) struct History {
    pub etag: Option<String>,
    seen: BTreeSet<String>,
    initialized: bool,
}

#[derive(Deserialize)]
pub(crate) struct Event {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    actor: Actor,
}

#[derive(Deserialize)]
struct Actor {
    login: String,
}

pub(crate) enum Response {
    NotModified,
    Events(Vec<Event>),
}

#[derive(Debug, thiserror::Error)]
pub enum DetectionError {
    #[error("304 without a conditional request")]
    UnexpectedNotModified,
    #[error("invalid event ID, type or actor login")]
    InvalidEvent,
}

impl History {
    /// Validate the entire batch before committing either the validator or the IDs.
    /// The first snapshot establishes a baseline, even if it contains no events.
    pub fn detect(
        &mut self,
        target: &Target,
        response: Response,
        etag: Option<String>,
        noticed_at: UtcTimestamp,
    ) -> Result<Vec<Change>, DetectionError> {
        let Response::Events(events) = response else {
            if self.etag.is_none() {
                return Err(DetectionError::UnexpectedNotModified);
            }
            if etag.is_some() {
                self.etag = etag;
            }
            return Ok(Vec::new());
        };
        for event in &events {
            if [&event.id, &event.kind, &event.actor.login]
                .iter()
                .any(|s| s.is_empty() || s.contains(|c: char| c.is_control() || c.is_whitespace()))
            {
                return Err(DetectionError::InvalidEvent);
            }
        }

        self.etag = etag;
        let mut changes = Vec::new();
        for event in events.into_iter().rev() {
            if self.seen.insert(event.id.clone()) && self.initialized {
                changes.push(Change {
                    source: Source::Github,
                    target: target.clone(),
                    summary: format!(
                        "{} by {} (event {})",
                        event.kind, event.actor.login, event.id
                    ),
                    link: None,
                    noticed_at,
                });
            }
        }
        self.initialized = true;
        Ok(changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(ids: &[&str]) -> Response {
        Response::Events(
            ids.iter()
                .map(|id| Event {
                    id: id.to_string(),
                    kind: "PushEvent".into(),
                    actor: Actor {
                        login: "octocat".into(),
                    },
                })
                .collect(),
        )
    }

    #[test]
    fn baseline_duplicates_overlap_and_reappearance() {
        let target = Target::new(Source::Github, "owner/repo").unwrap();
        let at = UtcTimestamp::from_unix_seconds(42);
        let mut history = History::default();
        assert!(
            history
                .detect(&target, events(&["1"]), None, at)
                .unwrap()
                .is_empty()
        );
        let changes = history
            .detect(
                &target,
                events(&["3", "2", "2", "1"]),
                Some("v2".into()),
                at,
            )
            .unwrap();
        assert_eq!(
            changes,
            ["2", "3"].map(|id| Change {
                source: Source::Github,
                target: target.clone(),
                summary: format!("PushEvent by octocat (event {id})"),
                link: None,
                noticed_at: at,
            })
        );
        assert!(
            history
                .detect(&target, Response::NotModified, None, at)
                .unwrap()
                .is_empty()
        );
        assert_eq!(history.etag.as_deref(), Some("v2"));
        assert!(
            history
                .detect(&target, events(&[]), None, at)
                .unwrap()
                .is_empty()
        );
        assert!(
            history
                .detect(&target, events(&["1"]), None, at)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn bad_batch_cannot_consume_a_change_or_replace_the_validator() {
        let target = Target::new(Source::Github, "owner/repo").unwrap();
        let at = UtcTimestamp::from_unix_seconds(1);
        let mut history = History::default();
        assert!(
            history
                .detect(&target, Response::NotModified, None, at)
                .is_err()
        );
        history
            .detect(&target, events(&[]), Some("first".into()), at)
            .unwrap();
        assert!(
            history
                .detect(&target, events(&["bad\nline", "2"]), Some("bad".into()), at)
                .is_err()
        );
        assert_eq!(history.etag.as_deref(), Some("first"));
        assert_eq!(
            history
                .detect(&target, events(&["2"]), None, at)
                .unwrap()
                .len(),
            1
        );
    }
}
