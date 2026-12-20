//! Workflow runs and their jobs as values. Parsing, detection, and the
//! `<one line>` of a run are pure; the adapter performs the requests.

use std::collections::BTreeSet;

use serde::Deserialize;
use t3_signal_core::{Change, Source, Target, UtcTimestamp};

/// Run conclusions whose failed jobs are named in the `<one line>`.
const FAILING: [&str; 3] = ["failure", "timed_out", "action_required"];

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("invalid GitHub workflow runs or jobs JSON")]
    Json(#[from] serde_json::Error),
    #[error("invalid workflow run ID, name, event, status, conclusion, actor or URL")]
    InvalidRun,
    #[error("invalid workflow job name or conclusion")]
    InvalidJob,
    #[error("304 without a conditional request")]
    UnexpectedNotModified,
}

/// One validated workflow run of a listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Run {
    pub id: u64,
    pub name: String,
    pub event: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub actor: String,
    pub html_url: String,
}

impl Run {
    /// REQ-GH-14: a run is completed only when its `status` is `completed`.
    pub fn is_completed(&self) -> bool {
        self.status == "completed"
    }

    /// Whether a completed run's failed jobs are read from its jobs listing.
    pub fn names_failed_jobs(&self) -> bool {
        self.is_completed()
            && self
                .conclusion
                .as_deref()
                .is_some_and(|c| FAILING.contains(&c))
    }
}

/// Why a run is a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Report {
    /// The run's `id` was not in the previous successful listing.
    Appeared,
    /// The run is first read as `completed`.
    Completed,
}

#[derive(Deserialize)]
struct RawRuns {
    workflow_runs: Vec<RawRun>,
}

#[derive(Deserialize)]
struct RawRun {
    id: u64,
    name: Option<String>,
    event: String,
    status: Option<String>,
    conclusion: Option<String>,
    triggering_actor: Option<RawActor>,
    actor: Option<RawActor>,
    html_url: String,
}

#[derive(Deserialize)]
struct RawActor {
    login: String,
}

#[derive(Deserialize)]
struct RawJobs {
    jobs: Vec<RawJob>,
}

#[derive(Deserialize)]
struct RawJob {
    name: String,
    conclusion: Option<String>,
}

/// One line of printable text: no control characters such as a line break.
fn line_text(s: &str) -> bool {
    !s.trim().is_empty() && !s.contains(char::is_control)
}

/// A printable value with no whitespace.
fn word(s: &str) -> bool {
    !s.is_empty() && !s.contains(|c: char| c.is_control() || c.is_whitespace())
}

/// Parse the body of `GET /repos/{owner}/{repo}/actions/runs`. One invalid
/// run rejects the whole listing.
pub(crate) fn parse_runs(body: &[u8]) -> Result<Vec<Run>, RunError> {
    let raw: RawRuns = serde_json::from_slice(body)?;
    raw.workflow_runs.into_iter().map(validate_run).collect()
}

fn validate_run(raw: RawRun) -> Result<Run, RunError> {
    let actor = raw
        .triggering_actor
        .or(raw.actor)
        .map(|actor| actor.login)
        .ok_or(RunError::InvalidRun)?;
    let run = Run {
        id: raw.id,
        name: raw.name.ok_or(RunError::InvalidRun)?,
        event: raw.event,
        status: raw.status.ok_or(RunError::InvalidRun)?,
        conclusion: raw.conclusion,
        actor,
        html_url: raw.html_url,
    };
    let valid = run.id != 0
        && line_text(&run.name)
        && [&run.event, &run.status, &run.actor, &run.html_url]
            .into_iter()
            .all(|s| word(s))
        && run.conclusion.as_deref().is_none_or(word)
        && (!run.is_completed() || run.conclusion.is_some());
    if valid {
        Ok(run)
    } else {
        Err(RunError::InvalidRun)
    }
}

/// Parse the body of `GET /repos/{owner}/{repo}/actions/runs/{run_id}/jobs`
/// and return the names of the failed jobs in listing order.
pub(crate) fn parse_failed_jobs(body: &[u8]) -> Result<Vec<String>, RunError> {
    let raw: RawJobs = serde_json::from_slice(body)?;
    let mut failed = Vec::new();
    for job in raw.jobs {
        if !line_text(&job.name) || !job.conclusion.as_deref().is_none_or(word) {
            return Err(RunError::InvalidJob);
        }
        if job
            .conclusion
            .as_deref()
            .is_some_and(|c| FAILING.contains(&c))
        {
            failed.push(job.name);
        }
    }
    Ok(failed)
}

/// The `<one line>` of a run change. `failed_jobs` is the suffix of a
/// completed failing run; `None` or an empty list leaves it out.
pub(crate) fn line(run: &Run, report: Report, failed_jobs: Option<&[String]>) -> String {
    let Run {
        id,
        name,
        event,
        status,
        conclusion,
        actor,
        ..
    } = run;
    let mut line = match (report, conclusion) {
        (Report::Completed, Some(conclusion)) => {
            format!("workflow run {name} ({event}) completed: {conclusion} by {actor} (run {id})")
        }
        _ => {
            let state = conclusion.as_deref().unwrap_or(status);
            format!("workflow run {name} ({event}) {state} by {actor} (run {id})")
        }
    };
    if let Some(jobs) = failed_jobs.filter(|jobs| !jobs.is_empty()) {
        line.push_str("; failed jobs: ");
        line.push_str(&jobs.join(", "));
    }
    line
}

/// The change of a run: its `<one line>` and, by REQ-GH-17, its `html_url`.
pub(crate) fn change(
    target: &Target,
    run: &Run,
    summary: String,
    noticed_at: UtcTimestamp,
) -> Change {
    Change {
        source: Source::Github,
        target: target.clone(),
        summary,
        link: Some(run.html_url.clone()),
        noticed_at,
    }
}

/// The previous successful listing of one repository.
#[derive(Default)]
pub(crate) struct RunHistory {
    pub etag: Option<String>,
    /// The run IDs of the previous successful listing.
    previous: BTreeSet<u64>,
    /// Every run ID read as completed while the repository is continuously
    /// watched, also after the run left the listing, so that a run that
    /// returns is never reported completed, nor its jobs read, a second time.
    completed: BTreeSet<u64>,
    initialized: bool,
}

impl RunHistory {
    /// Decide which runs are changes, oldest first. `None` is `304 Not
    /// Modified`. The first listing is the baseline. A run that appears
    /// already completed is one change. A run that returns to the listing
    /// after it was read as completed is an appearance, not a completion.
    pub fn detect(
        &mut self,
        listing: Option<Vec<Run>>,
        etag: Option<String>,
    ) -> Result<Vec<(Run, Report)>, RunError> {
        let Some(runs) = listing else {
            if self.etag.is_none() {
                return Err(RunError::UnexpectedNotModified);
            }
            if etag.is_some() {
                self.etag = etag;
            }
            return Ok(Vec::new());
        };
        let mut listed = BTreeSet::new();
        let mut changes = Vec::new();
        for run in runs.into_iter().rev() {
            if !listed.insert(run.id) {
                continue;
            }
            let appeared = !self.previous.contains(&run.id);
            let completed = run.is_completed() && self.completed.insert(run.id);
            let report = if completed {
                Some(Report::Completed)
            } else if appeared {
                Some(Report::Appeared)
            } else {
                None
            };
            if let Some(report) = report.filter(|_| self.initialized) {
                changes.push((run, report));
            }
        }
        self.previous = listed;
        self.etag = etag;
        self.initialized = true;
        Ok(changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(id: u64, status: &str, conclusion: Option<&str>) -> Run {
        Run {
            id,
            name: "Build & Verify".into(),
            event: "pull_request".into(),
            status: status.into(),
            conclusion: conclusion.map(str::to_owned),
            actor: "sonesuke".into(),
            html_url: format!("https://github.com/owner/repo/actions/runs/{id}"),
        }
    }

    fn ids(changes: &[(Run, Report)]) -> Vec<(u64, Report)> {
        changes
            .iter()
            .map(|(run, report)| (run.id, *report))
            .collect()
    }

    #[test]
    fn req_gh_13_baseline_is_not_reported() {
        let mut history = RunHistory::default();
        let found = history
            .detect(
                Some(vec![run(2, "queued", None), run(1, "in_progress", None)]),
                None,
            )
            .unwrap();
        assert!(found.is_empty());
    }

    #[test]
    fn req_gh_13_reports_appearance_and_first_completed_read() {
        let mut history = RunHistory::default();
        history
            .detect(Some(vec![run(1, "in_progress", None)]), None)
            .unwrap();
        let found = history
            .detect(
                Some(vec![
                    run(3, "queued", None),
                    run(2, "in_progress", None),
                    run(1, "in_progress", None),
                ]),
                None,
            )
            .unwrap();
        assert_eq!(ids(&found), [(2, Report::Appeared), (3, Report::Appeared)]);
        let found = history
            .detect(
                Some(vec![
                    run(3, "completed", Some("success")),
                    run(2, "in_progress", None),
                    run(1, "completed", Some("failure")),
                ]),
                None,
            )
            .unwrap();
        assert_eq!(
            ids(&found),
            [(1, Report::Completed), (3, Report::Completed)]
        );
        // A completed run is reported once, also across a re-run.
        let found = history
            .detect(
                Some(vec![
                    run(3, "completed", Some("success")),
                    run(2, "completed", Some("cancelled")),
                    run(1, "in_progress", None),
                ]),
                None,
            )
            .unwrap();
        assert_eq!(ids(&found), [(2, Report::Completed)]);
        let found = history
            .detect(Some(vec![run(1, "completed", Some("success"))]), None)
            .unwrap();
        assert!(found.is_empty());
    }

    #[test]
    fn req_gh_13_run_completed_when_it_appears_is_one_change() {
        let mut history = RunHistory::default();
        history.detect(Some(vec![]), None).unwrap();
        let found = history
            .detect(Some(vec![run(7, "completed", Some("success"))]), None)
            .unwrap();
        assert_eq!(ids(&found), [(7, Report::Completed)]);
    }

    #[test]
    fn req_gh_13_returning_completed_run_is_not_completed_again() {
        let mut history = RunHistory::default();
        history.detect(Some(vec![]), None).unwrap();
        let failed = || Some(vec![run(9, "completed", Some("failure"))]);
        assert_eq!(
            ids(&history.detect(failed(), None).unwrap()),
            [(9, Report::Completed)]
        );
        assert!(history.detect(Some(vec![]), None).unwrap().is_empty());
        // Absent from the previous listing: an appearance, never a second completion.
        assert_eq!(
            ids(&history.detect(failed(), None).unwrap()),
            [(9, Report::Appeared)]
        );
        assert!(history.detect(failed(), None).unwrap().is_empty());
    }

    #[test]
    fn req_gh_14_completed_only_when_status_is_completed() {
        let mut history = RunHistory::default();
        history
            .detect(Some(vec![run(1, "queued", None)]), None)
            .unwrap();
        // A conclusion without `completed` status is not a completion.
        let found = history
            .detect(Some(vec![run(1, "in_progress", Some("failure"))]), None)
            .unwrap();
        assert!(found.is_empty());
        assert!(!run(1, "in_progress", Some("failure")).is_completed());
        assert!(!run(1, "in_progress", Some("failure")).names_failed_jobs());
        let found = history
            .detect(Some(vec![run(1, "completed", Some("failure"))]), None)
            .unwrap();
        assert_eq!(ids(&found), [(1, Report::Completed)]);
    }

    #[test]
    fn req_gh_11_not_modified_keeps_listing_and_takes_new_validator() {
        let mut history = RunHistory::default();
        assert!(matches!(
            history.detect(None, None),
            Err(RunError::UnexpectedNotModified)
        ));
        history
            .detect(Some(vec![run(1, "queued", None)]), Some("one".into()))
            .unwrap();
        assert!(history.detect(None, Some("two".into())).unwrap().is_empty());
        assert_eq!(history.etag.as_deref(), Some("two"));
        let found = history
            .detect(Some(vec![run(1, "completed", Some("success"))]), None)
            .unwrap();
        assert_eq!(ids(&found), [(1, Report::Completed)]);
    }

    #[test]
    fn line_formats_for_appeared_and_completed_runs() {
        assert_eq!(
            line(&run(5, "queued", None), Report::Appeared, None),
            "workflow run Build & Verify (pull_request) queued by sonesuke (run 5)"
        );
        assert_eq!(
            line(
                &run(5, "completed", Some("success")),
                Report::Completed,
                None
            ),
            "workflow run Build & Verify (pull_request) completed: success by sonesuke (run 5)"
        );
        let jobs = ["build".to_owned(), "test (ubuntu)".to_owned()];
        assert_eq!(
            line(
                &run(5, "completed", Some("failure")),
                Report::Completed,
                Some(&jobs)
            ),
            "workflow run Build & Verify (pull_request) completed: failure by sonesuke (run 5); failed jobs: build, test (ubuntu)"
        );
        assert_eq!(
            line(
                &run(5, "completed", Some("failure")),
                Report::Completed,
                Some(&[])
            ),
            "workflow run Build & Verify (pull_request) completed: failure by sonesuke (run 5)"
        );
    }

    #[test]
    fn req_gh_17_run_change_links_html_url() {
        let target = Target::new(Source::Github, "owner/repo").unwrap();
        let at = UtcTimestamp::from_unix_seconds(9);
        let run = run(5, "queued", None);
        let change = change(&target, &run, line(&run, Report::Appeared, None), at);
        assert_eq!(
            change.link.as_deref(),
            Some("https://github.com/owner/repo/actions/runs/5")
        );
        assert_eq!(change.source, Source::Github);
        assert_eq!(change.noticed_at, at);
    }

    #[test]
    fn names_failed_jobs_only_for_failing_conclusions() {
        for (conclusion, expected) in [
            ("failure", true),
            ("timed_out", true),
            ("action_required", true),
            ("success", false),
            ("cancelled", false),
            ("skipped", false),
        ] {
            assert_eq!(
                run(1, "completed", Some(conclusion)).names_failed_jobs(),
                expected
            );
        }
    }

    #[test]
    fn parses_runs_and_rejects_invalid_ones() {
        let body = br#"{"total_count":2,"workflow_runs":[
            {"id":2,"name":"CI","event":"push","status":"completed","conclusion":"failure",
             "triggering_actor":{"login":"octocat"},"actor":{"login":"other"},"html_url":"https://h/2"},
            {"id":1,"name":"CI","event":"push","status":"queued","conclusion":null,
             "triggering_actor":null,"actor":{"login":"other"},"html_url":"https://h/1"}]}"#;
        let runs = parse_runs(body).unwrap();
        assert_eq!(runs[0].actor, "octocat");
        assert_eq!(runs[0].conclusion.as_deref(), Some("failure"));
        assert_eq!(runs[1].actor, "other");
        assert_eq!(runs[1].conclusion, None);

        let valid = r#"{"id":1,"name":"CI","event":"push","status":"queued","conclusion":null,"triggering_actor":{"login":"octocat"},"html_url":"https://h/1"}"#;
        for (from, to) in [
            (r#""name":"CI""#, r#""name":"C\nI""#),
            (r#""name":"CI""#, r#""name":null"#),
            (r#""event":"push""#, r#""event":"pu sh""#),
            (r#""status":"queued""#, r#""status":null"#),
            (r#""status":"queued""#, r#""status":"completed""#),
            (
                r#""triggering_actor":{"login":"octocat"}"#,
                r#""triggering_actor":null"#,
            ),
            (r#""html_url":"https://h/1""#, r#""html_url":"""#),
            (r#""id":1"#, r#""id":0"#),
        ] {
            let body = format!(r#"{{"workflow_runs":[{}]}}"#, valid.replace(from, to));
            assert!(
                matches!(parse_runs(body.as_bytes()), Err(RunError::InvalidRun)),
                "{to}"
            );
        }
        assert!(matches!(parse_runs(b"{"), Err(RunError::Json(_))));
    }

    #[test]
    fn req_gh_15_failed_jobs_are_parsed_from_the_jobs_listing() {
        let body = br#"{"total_count":4,"jobs":[
            {"name":"build","conclusion":"success"},
            {"name":"test (ubuntu)","conclusion":"failure"},
            {"name":"lint","conclusion":"timed_out"},
            {"name":"deploy","conclusion":null}]}"#;
        assert_eq!(parse_failed_jobs(body).unwrap(), ["test (ubuntu)", "lint"]);
        assert!(matches!(
            parse_failed_jobs(br#"{"jobs":[{"name":"a\nb","conclusion":"failure"}]}"#),
            Err(RunError::InvalidJob)
        ));
        assert!(matches!(parse_failed_jobs(b"[]"), Err(RunError::Json(_))));
    }
}
