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

#[derive(Clone, Deserialize)]
pub(crate) struct Pull {
    pub number: u64,
    pub title: String,
}

impl Event {
    pub fn pull_number(&self) -> Option<u64> {
        let pull = self.payload.get("pull_request")?.as_object()?;
        self.payload
            .get("number")
            .or_else(|| pull.get("number"))?
            .as_u64()
    }

    pub fn change(&self, target: &Target, noticed_at: UtcTimestamp, pull: Option<&Pull>) -> Change {
        let (summary, link) = self.description(target.as_str(), pull);
        Change {
            source: Source::Github,
            target: target.clone(),
            summary,
            link,
            noticed_at,
        }
    }

    fn description(&self, repo: &str, pull: Option<&Pull>) -> (String, Option<String>) {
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
            link = word(payload, "compare").map(str::to_owned);
        } else if payload["issue"].is_object() || payload["pull_request"].is_object() {
            let (number, title) =
                if let Some(issue) = payload.get("issue").filter(|v| v.is_object()) {
                    link = word(issue, "html_url").map(str::to_owned);
                    (issue["number"].as_u64(), issue["title"].as_str())
                } else {
                    let number = self.pull_number();
                    link = number.map(|n| format!("https://github.com/{repo}/pull/{n}"));
                    (
                        number,
                        pull.filter(|p| Some(p.number) == number)
                            .map(|p| p.title.as_str()),
                    )
                };
            if let Some(action) = word(payload, "action") {
                line.push('.');
                line.push_str(action);
            }
            if let Some(number) = number {
                line.push_str(&format!(" #{number}"));
            }
            if let Some(title) = title.filter(|s| !s.is_empty()) {
                line.push(' ');
                line.push_str(
                    &title
                        .replace("\r\n", " ")
                        .replace(['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}'], " "),
                );
            }
        }
        line.push_str(&format!(" by {} (event {})", self.actor.login, self.id));
        (line, link)
    }
}

impl History {
    /// The CLI test feed has no pull request endpoint.
    #[cfg(test)]
    pub fn detect(
        &mut self,
        target: &Target,
        response: Response,
        etag: Option<String>,
        noticed_at: UtcTimestamp,
    ) -> Result<Vec<Change>, DetectionError> {
        Ok(self
            .new_events(response, etag)?
            .iter()
            .map(|event| event.change(target, noticed_at, None))
            .collect())
    }

    /// Validate the entire batch before committing either the validator or the IDs.
    /// The first snapshot establishes a baseline, even if it contains no events.
    pub fn new_events(
        &mut self,
        response: Response,
        etag: Option<String>,
    ) -> Result<Vec<Event>, DetectionError> {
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
                changes.push(event);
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
            event.description("owner/repo", None),
            (
                format!("{expected} by octocat (event 42)"),
                link.map(str::to_owned)
            )
        );
    }

    fn check_subject(kind: &str, action: &str) {
        let url = "https://github.com/owner/repo/issues/7";
        check(
            kind,
            json!({"action": action, "issue": {"number": 7, "title": "Fix it", "html_url": url}}),
            &format!("{kind}.{action} #7 Fix it"),
            Some(url),
        );
    }

    #[test]
    fn issues_event() {
        check_subject("IssuesEvent", "opened");
    }

    #[test]
    fn issue_comment_event() {
        check_subject("IssueCommentEvent", "created");
    }

    fn check_pull(kind: &str, action: &str, fetched: u64, suffix: &str) {
        let event: Event = serde_json::from_value(json!({
            "id":"42","type":kind,"actor":{"login":"octocat"},
            "payload":{"action":action,"number":7,"pull_request":{"number":7}}
        }))
        .unwrap();
        let pull = Pull {
            number: fetched,
            title: "Fix\nit".into(),
        };
        assert_eq!(
            event.description("owner/repo", Some(&pull)),
            (
                format!("{kind}.{action} #7{suffix} by octocat (event 42)"),
                Some("https://github.com/owner/repo/pull/7".into())
            )
        );
    }

    #[test]
    fn pull_request_event() {
        check_pull("PullRequestEvent", "closed", 7, " Fix it");
    }

    #[test]
    fn pull_request_review_event() {
        check_pull("PullRequestReviewEvent", "submitted", 7, " Fix it");
    }

    #[test]
    fn pull_request_review_comment_event() {
        check_pull("PullRequestReviewCommentEvent", "edited", 7, " Fix it");
    }

    #[test]
    fn mismatched_pull() {
        check_pull("PullRequestEvent", "opened", 8, "");
    }

    #[test]
    fn missing_pull_number() {
        check(
            "PullRequestEvent",
            json!({"action":"opened","pull_request":{}}),
            "PullRequestEvent.opened",
            None,
        );
    }

    #[test]
    fn payload_number_takes_precedence() {
        check(
            "PullRequestEvent",
            json!({"number":7,"pull_request":{"number":8}}),
            "PullRequestEvent #7",
            Some("https://github.com/owner/repo/pull/7"),
        );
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
    fn failed_or_timed_out_lookup() {
        check(
            "PullRequestEvent",
            json!({"action":"opened","number":7,"pull_request":{"number":7}}),
            "PullRequestEvent.opened #7",
            Some("https://github.com/owner/repo/pull/7"),
        );
    }

    #[test]
    fn nested_number_without_title() {
        check(
            "PullRequestEvent",
            json!({"pull_request":{"number":7}}),
            "PullRequestEvent #7",
            Some("https://github.com/owner/repo/pull/7"),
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
