use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use gannet_proto::{Ci, CiState, PullRequest};
use serde_json::Value;

use super::{Pushed, github::ask};

const FIRST_LOOK: Duration = Duration::from_secs(3);
const LOOK_EVERY: Duration = Duration::from_secs(20);
const APPEARS_WITHIN: u64 = 3 * 60 * 1000;
const WATCHED_FOR: u64 = 3 * 60 * 60 * 1000;
const FAILING: [&str; 3] = ["failure", "timed_out", "startup_failure"];
const MOST_RUNS: usize = 3;

pub(crate) const FIX: &str = "Fix CI";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Seen {
    Nothing,
    Running(String),
    Passed(String),
    Failed(Vec<String>),
    Cancelled,
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn seen(runs: &[Value]) -> Seen {
    let awaiting = |run: &Value| matches!(run["status"].as_str(), Some("waiting" | "action_required"));
    let failed: Vec<String> = runs
        .iter()
        .filter(|run| FAILING.contains(&run["conclusion"].as_str().unwrap_or_default()))
        .map(|run| text(&run["url"]))
        .collect();
    let first = runs.first().map(|run| text(&run["url"])).unwrap_or_default();
    if runs.is_empty() {
        Seen::Nothing
    } else if runs.iter().any(|run| run["status"] != "completed" && !awaiting(run)) {
        Seen::Running(first)
    } else if !failed.is_empty() {
        Seen::Failed(failed)
    } else if runs.iter().any(awaiting) {
        Seen::Cancelled
    } else if runs.iter().any(|run| run["conclusion"] == "success") {
        Seen::Passed(first)
    } else {
        Seen::Cancelled
    }
}

fn run_of(url: &str) -> &str {
    url.rsplit_once("/runs/")
        .map_or("", |(_, run)| run.split('/').next().unwrap_or_default())
        .split('?')
        .next()
        .filter(|run| !run.is_empty() && run.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or_default()
}

async fn look(folder: &Path, commit: &str) -> Option<Seen> {
    let fields = "databaseId,workflowName,status,conclusion,url";
    let runs = ask(folder, &["run", "list", "--commit", commit, "--json", fields, "--limit", "50"]).await?;
    Some(seen(runs.as_array()?))
}

async fn failed_jobs(folder: &Path, runs: &[String]) -> Vec<String> {
    let mut names = Vec::new();
    for url in runs.iter().take(MOST_RUNS) {
        let Some(told) = ask(folder, &["run", "view", run_of(url), "--json", "jobs"]).await else { continue };
        let jobs = told["jobs"].as_array().map(Vec::as_slice).unwrap_or_default();
        let failing = jobs.iter().filter(|job| FAILING.contains(&job["conclusion"].as_str().unwrap_or_default()));
        for name in failing.map(|job| text(&job["name"])) {
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// An offer that follows a push: `Offered` to watch its CI, or `PrOffered` to open a pull request.
pub(crate) fn offered(state: CiState, pushed: Pushed) -> Ci {
    let (branch, commit, since_ms) = (pushed.branch, pushed.commit, now_ms());
    Ci { state, branch, commit, failed: Vec::new(), url: String::new(), since_ms, pr: None }
}

pub(crate) fn watching(offered: Ci) -> Ci {
    Ci { state: CiState::Running, since_ms: now_ms(), ..offered }
}

/// The checks of the pull request open for a branch, followed from the commit at its head.
pub(crate) fn following(branch: &str, pr: PullRequest, head: String) -> Ci {
    let (branch, since_ms) = (branch.to_owned(), now_ms());
    Ci { state: CiState::Running, branch, commit: head, failed: Vec::new(), url: String::new(), since_ms, pr: Some(pr) }
}

/// What the session's agent is asked when the person agrees to open a pull request.
pub(crate) fn open_pr(ci: &Ci) -> String {
    format!("Open a pull request for {}.", ci.branch)
}

pub(crate) fn says(ci: &Ci) -> String {
    match ci.failed.as_slice() {
        [] if ci.branch.is_empty() => "CI failed".to_owned(),
        [] => format!("CI failed on {}", ci.branch),
        names => format!("CI failed: {}", names.join(", ")),
    }
}

pub(crate) fn told(ci: &Ci) -> String {
    let short: String = ci.commit.chars().take(7).collect();
    let on = if ci.branch.is_empty() { String::new() } else { format!(" on {}", ci.branch) };
    let what = if ci.failed.is_empty() { String::new() } else { format!(": {}", ci.failed.join(", ")) };
    let why = match run_of(&ci.url) {
        "" => String::new(),
        run => format!(" `gh run view {run} --log-failed` shows why."),
    };
    format!("(Gannet: CI failed for {short}{on}, which you pushed{what}. The run: {}.{why})", ci.url)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

const MOST_MISSED: u8 = 3;

pub(crate) struct Watch {
    ci: Ci,
    folder: PathBuf,
    looked: bool,
    over: bool,
    missed: u8,
}

impl Watch {
    pub(crate) fn new(ci: Ci, folder: PathBuf) -> Self {
        Watch { ci, folder, looked: false, over: false, missed: 0 }
    }

    pub(crate) fn commit(&self) -> &str {
        &self.ci.commit
    }

    pub(crate) async fn next(&mut self) -> Option<Option<Ci>> {
        if self.over {
            return None;
        }
        tokio::time::sleep(if self.looked { LOOK_EVERY } else { FIRST_LOOK }).await;
        self.looked = true;
        let (ci, folder) = (&self.ci, &self.folder);
        let waited = now_ms().saturating_sub(ci.since_ms);
        let heard = match look(folder, &ci.commit).await {
            None => {
                self.missed = self.missed.saturating_add(1);
                if self.missed < MOST_MISSED && waited < WATCHED_FOR { Some(ci.clone()) } else { None }
            }
            Some(seen) => {
                self.missed = 0;
                match seen {
                    Seen::Nothing if waited < APPEARS_WITHIN => Some(ci.clone()),
                    Seen::Nothing | Seen::Cancelled => None,
                    Seen::Running(url) if waited < WATCHED_FOR => Some(Ci { url, ..ci.clone() }),
                    Seen::Running(_) => None,
                    Seen::Passed(url) => Some(Ci { state: CiState::Passed, url, ..ci.clone() }),
                    Seen::Failed(runs) => {
                        let failed = failed_jobs(folder, &runs).await;
                        let url = runs.first().cloned().unwrap_or_default();
                        Some(Ci { state: CiState::Failed, failed, url, ..ci.clone() })
                    }
                }
            }
        };
        self.over = heard.as_ref().is_none_or(|heard| heard.state != CiState::Running);
        Some(heard)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn run(status: &str, conclusion: &str, id: u64) -> Value {
        let url = format!("https://github.com/ada/storefront/actions/runs/{id}");
        json!({ "databaseId": id, "workflowName": "CI", "status": status, "conclusion": conclusion, "url": url })
    }

    #[test]
    fn the_runs_of_a_commit_say_whether_its_ci_runs_passed_or_failed() {
        assert_eq!(seen(&[]), Seen::Nothing);
        let url = |id: u64| format!("https://github.com/ada/storefront/actions/runs/{id}");
        assert_eq!(seen(&[run("in_progress", "", 1), run("completed", "failure", 2)]), Seen::Running(url(1)));
        assert_eq!(seen(&[run("completed", "success", 1), run("completed", "failure", 2)]), Seen::Failed(vec![url(2)]));
        assert_eq!(seen(&[run("completed", "timed_out", 3)]), Seen::Failed(vec![url(3)]));
        assert_eq!(seen(&[run("completed", "success", 1), run("completed", "skipped", 2)]), Seen::Passed(url(1)));
        assert_eq!(seen(&[run("completed", "cancelled", 1)]), Seen::Cancelled);
        assert_eq!(seen(&[run("action_required", "", 1)]), Seen::Cancelled);
        assert_eq!(seen(&[run("completed", "success", 1), run("waiting", "", 2)]), Seen::Cancelled);
    }

    #[test]
    fn a_failure_says_which_jobs_failed_and_tells_the_agent_where_to_look() {
        let ci = Ci {
            state: CiState::Failed,
            branch: "main".into(),
            commit: "f1ac0483b81c5bcc".into(),
            failed: vec!["daemon (windows-latest)".into(), "app".into()],
            url: "https://github.com/ada/storefront/actions/runs/1234".into(),
            since_ms: 0,
            pr: None,
        };
        assert_eq!(says(&ci), "CI failed: daemon (windows-latest), app");
        assert_eq!(says(&Ci { failed: Vec::new(), ..ci.clone() }), "CI failed on main");
        assert_eq!(
            told(&ci),
            "(Gannet: CI failed for f1ac048 on main, which you pushed: daemon (windows-latest), app. The run: \
             https://github.com/ada/storefront/actions/runs/1234. `gh run view 1234 --log-failed` shows why.)"
        );
        assert_eq!(run_of("https://github.com/ada/storefront/actions/runs/1234/job/9"), "1234");
    }
}
