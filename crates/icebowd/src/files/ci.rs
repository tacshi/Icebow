use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use icebow_proto::{Ci, CiState, PullRequest};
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
    format!("(Icebow: CI failed for {short}{on}, which you pushed{what}. The run: {}.{why})", ci.url)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

const MOST_MISSED: u8 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Poll {
    /// Still polling without a new state to publish (quietly waiting for a run, or tolerating a transient miss).
    Waiting,
    /// A concrete check state to publish (`None` clears a previously published running state).
    Heard(Option<Ci>),
}

fn has_workflows(folder: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(folder.join(".github").join("workflows")) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry
            .path()
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml"))
    })
}

pub(crate) struct Watch {
    ci: Ci,
    folder: PathBuf,
    looked: bool,
    over: bool,
    announced: bool,
    seen_run: bool,
    missed: u8,
}

impl Watch {
    /// Watches a push that is already shown as running (explicit trunk watch or restored after restart).
    pub(crate) fn new(ci: Ci, folder: PathBuf) -> Self {
        let seen_run = !ci.url.is_empty();
        Watch { ci, folder, looked: false, over: false, announced: true, seen_run, missed: 0 }
    }

    /// Quietly polls for a pull request's checks and only publishes `Running` once GitHub reports an actual run.
    pub(crate) fn quiet(ci: Ci, folder: PathBuf) -> Self {
        Watch { ci, folder, looked: false, over: false, announced: false, seen_run: false, missed: 0 }
    }

    pub(crate) fn commit(&self) -> &str {
        &self.ci.commit
    }

    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    pub(crate) async fn next(&mut self) -> Option<Poll> {
        if self.over {
            return None;
        }
        tokio::time::sleep(if self.looked { LOOK_EVERY } else { FIRST_LOOK }).await;
        self.looked = true;
        let waited = now_ms().saturating_sub(self.ci.since_ms);
        let saw = look(&self.folder, &self.ci.commit).await;
        let failed = match &saw {
            Some(Seen::Failed(runs)) => failed_jobs(&self.folder, runs).await,
            _ => Vec::new(),
        };
        let workflows = has_workflows(&self.folder);
        self.advance(saw, failed, waited, workflows)
    }

    fn advance(&mut self, saw: Option<Seen>, failed: Vec<String>, waited: u64, workflows: bool) -> Option<Poll> {
        let ci = &self.ci;
        match saw {
            None => {
                self.missed = self.missed.saturating_add(1);
                if self.missed < MOST_MISSED && waited < WATCHED_FOR {
                    Some(Poll::Waiting)
                } else {
                    self.over = true;
                    self.announced.then_some(Poll::Heard(None))
                }
            }
            Some(seen) => {
                self.missed = 0;
                match seen {
                    Seen::Nothing if !self.seen_run && workflows && waited < APPEARS_WITHIN => Some(Poll::Waiting),
                    Seen::Nothing | Seen::Cancelled => {
                        self.over = true;
                        self.announced.then_some(Poll::Heard(None))
                    }
                    Seen::Running(url) if waited < WATCHED_FOR => {
                        self.seen_run = true;
                        self.announced = true;
                        Some(Poll::Heard(Some(Ci { state: CiState::Running, url, ..ci.clone() })))
                    }
                    Seen::Running(_) => {
                        self.over = true;
                        self.announced.then_some(Poll::Heard(None))
                    }
                    Seen::Passed(url) => {
                        self.seen_run = true;
                        self.announced = true;
                        self.over = true;
                        Some(Poll::Heard(Some(Ci { state: CiState::Passed, url, ..ci.clone() })))
                    }
                    Seen::Failed(runs) => {
                        self.seen_run = true;
                        self.announced = true;
                        self.over = true;
                        let url = runs.first().cloned().unwrap_or_default();
                        Some(Poll::Heard(Some(Ci { state: CiState::Failed, failed, url, ..ci.clone() })))
                    }
                }
            }
        }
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
            "(Icebow: CI failed for f1ac048 on main, which you pushed: daemon (windows-latest), app. The run: \
             https://github.com/ada/storefront/actions/runs/1234. `gh run view 1234 --log-failed` shows why.)"
        );
        assert_eq!(run_of("https://github.com/ada/storefront/actions/runs/1234/job/9"), "1234");
    }

    #[test]
    fn quiet_pr_watch_stays_silent_without_runs_and_stops_when_repo_has_no_workflows() {
        let pr = PullRequest { number: 183, url: "https://github.com/ada/storefront/pull/183".into() };
        let initial = following("icebow/w1155", pr, "7691847".into());

        // Repo without `.github/workflows`: first `Seen::Nothing` ends silently without publishing Running.
        let mut no_wf = Watch::quiet(initial.clone(), PathBuf::from("/tmp/none"));
        assert_eq!(no_wf.advance(Some(Seen::Nothing), Vec::new(), 3_000, false), None);
        assert!(no_wf.over);

        // Repo with `.github/workflows`: waits quietly until a real run appears, then publishes Running -> Passed.
        let mut with_wf = Watch::quiet(initial.clone(), PathBuf::from("/tmp/with-wf"));
        assert_eq!(with_wf.advance(Some(Seen::Nothing), Vec::new(), 3_000, true), Some(Poll::Waiting));
        assert!(!with_wf.over);
        let run_url = "https://github.com/ada/storefront/actions/runs/99".to_owned();
        assert_eq!(
            with_wf.advance(Some(Seen::Running(run_url.clone())), Vec::new(), 10_000, true),
            Some(Poll::Heard(Some(Ci { state: CiState::Running, url: run_url.clone(), ..initial.clone() })))
        );
        assert_eq!(
            with_wf.advance(Some(Seen::Passed(run_url.clone())), Vec::new(), 30_000, true),
            Some(Poll::Heard(Some(Ci { state: CiState::Passed, url: run_url, ..initial.clone() })))
        );
        assert!(with_wf.over);

        // Already-announced watch (e.g. explicit trunk watch or restored after restart) clears immediately
        // when the repo has no workflows and GitHub reports no runs.
        let mut announced = Watch::new(initial, PathBuf::from("/tmp/none"));
        assert_eq!(announced.advance(Some(Seen::Nothing), Vec::new(), 3_000, false), Some(Poll::Heard(None)));
        assert!(announced.over);
    }
}
