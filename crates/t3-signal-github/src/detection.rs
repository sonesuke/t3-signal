//! Repository events as values. An empty change list means unchanged.

use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::Value;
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
    #[serde(default)]
    payload: Value,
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

fn word<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str().filter(|s| {
        !s.is_empty() && !s.contains(char::is_whitespace) && !s.contains(char::is_control)
    })
}

impl Event {
    fn description(&self) -> (String, Option<String>) {
        let mut line = self.kind.clone();
        let payload = &self.payload;
        let mut link = None;
        if self.kind == "PushEvent" {
            let reference = word(payload, "ref");
            if let Some(reference) = reference {
                line.push_str(&format!(" {reference}"));
            }
            // GitHub can truncate the commits array on a large push.
            let count = payload
                .get("size")
                .and_then(Value::as_u64)
                .or_else(|| Some(payload.get("commits")?.as_array()?.len() as u64));
            if let Some(n) = count {
                let unit = if n == 1 { "commit" } else { "commits" };
                if reference.is_some() {
                    line.push(',');
                }
                line.push_str(&format!(" {n} {unit}"));
            }
            link = word(payload, "compare");
        } else if let Some(subject) = ["issue", "pull_request"]
            .into_iter()
            .filter_map(|key| payload.get(key))
            .find(|value| value.is_object())
        {
            if let Some(action) = word(payload, "action") {
                line.push('.');
                line.push_str(action);
            }
            if let Some(number) = subject.get("number").and_then(Value::as_u64) {
                line.push_str(&format!(" #{number}"));
            }
            if let Some(title) = subject
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                line.push(' ');
                line.push_str(
                    &title
                        .replace("\r\n", " ")
                        .replace(['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}'], " "),
                );
            }
            link = word(subject, "html_url");
        }
        line.push_str(&format!(" by {} (event {})", self.actor.login, self.id));
        (line, link.map(str::to_owned))
    }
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
                let (summary, link) = event.description();
                changes.push(Change {
                    source: Source::Github,
                    target: target.clone(),
                    summary,
                    link,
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

    use serde_json::json;

    fn check(kind: &str, payload: Value, expected: &str, link: Option<&str>) {
        let event: Event = serde_json::from_value(json!({
            "id": "42", "type": kind, "actor": {"login": "octocat"}, "payload": payload
        }))
        .unwrap();
        assert_eq!(
            event.description(),
            (
                format!("{expected} by octocat (event 42)"),
                link.map(str::to_owned)
            )
        );
    }

    fn check_subject(kind: &str, key: &str, action: &str) {
        let url = "https://github.com/owner/repo/issues/7";
        check(
            kind,
            json!({"action": action, (key): {"number": 7, "title": "Fix it", "html_url": url}}),
            &format!("{kind}.{action} #7 Fix it"),
            Some(url),
        );
    }

    #[test]
    fn issues_event() {
        check_subject("IssuesEvent", "issue", "opened");
    }

    #[test]
    fn issue_comment_event() {
        check_subject("IssueCommentEvent", "issue", "created");
    }

    #[test]
    fn pull_request_event() {
        check_subject("PullRequestEvent", "pull_request", "closed");
    }

    #[test]
    fn pull_request_review_event() {
        check_subject("PullRequestReviewEvent", "pull_request", "submitted");
    }

    #[test]
    fn pull_request_review_comment_event() {
        check_subject("PullRequestReviewCommentEvent", "pull_request", "edited");
    }

    #[test]
    fn push_event() {
        check(
            "PushEvent",
            json!({"ref":"refs/heads/main", "size":2, "commits":[{}], "compare":"https://h/compare/a...b"}),
            "PushEvent refs/heads/main, 2 commits",
            Some("https://h/compare/a...b"),
        );
    }

    #[test]
    fn unrelated_event_ignores_action() {
        check(
            "WatchEvent",
            json!({"action":"started"}),
            "WatchEvent",
            None,
        );
    }

    #[test]
    fn missing_subject() {
        check(
            "IssuesEvent",
            json!({"action":"opened"}),
            "IssuesEvent",
            None,
        );
    }

    #[test]
    fn missing_action_and_multiline_title() {
        check(
            "IssuesEvent",
            json!({"issue":{"number":7,"title":"a\r\nb\rc\nd","html_url":"https://h/7"}}),
            "IssuesEvent #7 a b c d",
            Some("https://h/7"),
        );
    }

    #[test]
    fn missing_number() {
        check(
            "IssuesEvent",
            json!({"issue":{"title":"Fix it"}}),
            "IssuesEvent Fix it",
            None,
        );
    }

    #[test]
    fn missing_title() {
        check(
            "PullRequestEvent",
            json!({"pull_request":{"number":7,"html_url":"https://h/7"}}),
            "PullRequestEvent #7",
            Some("https://h/7"),
        );
    }

    #[test]
    fn missing_url() {
        check(
            "IssuesEvent",
            json!({"issue":{"number":7,"title":"Fix it"}}),
            "IssuesEvent #7 Fix it",
            None,
        );
    }

    #[test]
    fn missing_ref() {
        check(
            "PushEvent",
            json!({"commits":[]}),
            "PushEvent 0 commits",
            None,
        );
    }

    #[test]
    fn missing_commit_count() {
        check(
            "PushEvent",
            json!({"ref":"refs/heads/main"}),
            "PushEvent refs/heads/main",
            None,
        );
    }

    #[test]
    fn missing_compare_and_size() {
        check(
            "PushEvent",
            json!({"ref":"refs/heads/main","commits":[{}]}),
            "PushEvent refs/heads/main, 1 commit",
            None,
        );
    }

    #[test]
    fn wrong_field_types_are_absent() {
        check(
            "IssuesEvent",
            json!({"action":1,"issue":{"number":false,"title":[],"html_url":{}}}),
            "IssuesEvent",
            None,
        );
        check(
            "PushEvent",
            json!({"ref":1,"commits":false,"size":"2","compare":[]}),
            "PushEvent",
            None,
        );
        check(
            "PullRequestEvent",
            json!({"pull_request":false}),
            "PullRequestEvent",
            None,
        );
    }

    fn events(ids: &[&str]) -> Response {
        Response::Events(
            ids.iter()
                .map(|id| Event {
                    id: id.to_string(),
                    kind: "PushEvent".into(),
                    payload: Value::Null,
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
