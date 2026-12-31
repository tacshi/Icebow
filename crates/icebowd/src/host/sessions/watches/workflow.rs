//! Watching a GitHub Actions run, by asking GitHub how it goes. It is only looked at, so the person is
//! not asked.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::TaskState;
use serde_json::{Value, json};
use tokio::{process::Command, time::Instant};

use super::{WatchRequest, under_way::Watching};

const POLL_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
struct WorkflowRunSnapshot {
    id: u64,
    title: String,
    workflow: String,
    branch: String,
    status: String,
    conclusion: String,
    url: String,
    jobs: Vec<(String, String, String)>,
}

impl WorkflowRunSnapshot {
    fn is_completed(&self) -> bool {
        self.status.eq_ignore_ascii_case("completed")
    }

    fn succeeded(&self) -> bool {
        matches!(self.conclusion.to_ascii_lowercase().as_str(), "success" | "neutral" | "skipped")
    }

    /// How its task ends, once it is completed.
    fn outcome(&self) -> TaskState {
        if self.succeeded() { TaskState::Completed } else { TaskState::Failed }
    }

    fn summary_line(&self) -> String {
        if self.is_completed() {
            let result = if self.conclusion.is_empty() { "completed" } else { self.conclusion.as_str() };
            return format!("Finished ({result})");
        }
        if !self.jobs.is_empty() {
            let done = self.jobs.iter().filter(|(_, status, _)| status.eq_ignore_ascii_case("completed")).count();
            let total = self.jobs.len();
            return format!("{} \u{00b7} {done}/{total} jobs", self.status.replace('_', " "));
        }
        self.status.replace('_', " ")
    }

    fn render_log(&self) -> String {
        let mut out = String::new();
        if !self.workflow.is_empty() {
            out.push_str(&format!("Workflow: {}\n", self.workflow));
        }
        if !self.title.is_empty() {
            out.push_str(&format!("Run: {} (#{})\n", self.title, self.id));
        } else {
            out.push_str(&format!("Run: #{}\n", self.id));
        }
        if !self.branch.is_empty() {
            out.push_str(&format!("Branch/Tag: {}\n", self.branch));
        }
        if !self.url.is_empty() {
            out.push_str(&format!("URL: {}\n", self.url));
        }
        let status_line = if self.conclusion.is_empty() {
            self.status.clone()
        } else {
            format!("{} ({})", self.status, self.conclusion)
        };
        out.push_str(&format!("Status: {status_line}\n"));
        if !self.jobs.is_empty() {
            out.push_str("\nJobs:\n");
            for (name, status, conclusion) in &self.jobs {
                if conclusion.is_empty() {
                    out.push_str(&format!("- {name}: {status}\n"));
                } else {
                    out.push_str(&format!("- {name}: {status} ({conclusion})\n"));
                }
            }
        }
        out
    }
}

fn parse_workflow_run(val: &Value) -> Option<WorkflowRunSnapshot> {
    let id = val["databaseId"].as_u64().or_else(|| val["id"].as_u64())?;
    let title = val["displayTitle"].as_str().or_else(|| val["name"].as_str()).unwrap_or_default().trim().to_owned();
    let workflow = val["workflowName"].as_str().unwrap_or_default().trim().to_owned();
    let branch = val["headBranch"].as_str().unwrap_or_default().trim().to_owned();
    let status = val["status"].as_str().unwrap_or("unknown").trim().to_owned();
    let conclusion = val["conclusion"].as_str().unwrap_or_default().trim().to_owned();
    let url = val["url"].as_str().unwrap_or_default().trim().to_owned();
    let jobs = val["jobs"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|job| {
                    let name = job["name"].as_str()?.trim().to_owned();
                    let status = job["status"].as_str().unwrap_or("unknown").trim().to_owned();
                    let conclusion = job["conclusion"].as_str().unwrap_or_default().trim().to_owned();
                    Some((name, status, conclusion))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(WorkflowRunSnapshot { id, title, workflow, branch, status, conclusion, url, jobs })
}

async fn run_gh(cwd: &Path, args: &[String]) -> Result<String> {
    let output = Command::new("gh")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .context("Failed to execute `gh` CLI; ensure GitHub CLI (`gh`) is installed and authenticated.")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        bail!("`gh {}` failed: {detail}", args.join(" "));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

async fn fetch_workflow_run_by_id(cwd: &Path, repo: Option<&str>, run_id: u64) -> Result<WorkflowRunSnapshot> {
    let mut args = vec![
        "run".to_owned(),
        "view".to_owned(),
        run_id.to_string(),
        "--json".to_owned(),
        "databaseId,displayTitle,workflowName,headBranch,status,conclusion,url,jobs".to_owned(),
    ];
    if let Some(repo) = repo.map(str::trim).filter(|r| !r.is_empty()) {
        args.push("--repo".to_owned());
        args.push(repo.to_owned());
    }
    let raw = run_gh(cwd, &args).await?;
    let parsed: Value = serde_json::from_str(&raw).context("Could not parse `gh run view` JSON output.")?;
    parse_workflow_run(&parsed).context("`gh run view` returned no workflow run id.")
}

async fn find_latest_workflow_run(
    cwd: &Path,
    repo: Option<&str>,
    workflow: Option<&str>,
    branch: Option<&str>,
) -> Result<WorkflowRunSnapshot> {
    let mut args = vec![
        "run".to_owned(),
        "list".to_owned(),
        "--limit".to_owned(),
        "5".to_owned(),
        "--json".to_owned(),
        "databaseId,displayTitle,workflowName,headBranch,status,conclusion,url".to_owned(),
    ];
    if let Some(repo) = repo.map(str::trim).filter(|r| !r.is_empty()) {
        args.push("--repo".to_owned());
        args.push(repo.to_owned());
    }
    if let Some(wf) = workflow.map(str::trim).filter(|w| !w.is_empty()) {
        args.push("--workflow".to_owned());
        args.push(wf.to_owned());
    }
    if let Some(branch) = branch.map(str::trim).filter(|b| !b.is_empty()) {
        args.push("--branch".to_owned());
        args.push(branch.to_owned());
    }
    let raw = run_gh(cwd, &args).await?;
    let runs: Vec<Value> = serde_json::from_str(&raw).context("Could not parse `gh run list` JSON output.")?;
    let picked = runs
        .iter()
        .filter_map(parse_workflow_run)
        .find(|run| !run.is_completed())
        .or_else(|| runs.iter().filter_map(parse_workflow_run).next())
        .context("No matching GitHub Actions workflow runs found.")?;
    fetch_workflow_run_by_id(cwd, repo, picked.id).await
}

fn format_workflow_wakeup(name: &str, snap: &WorkflowRunSnapshot, on_done: Option<&str>) -> String {
    let outcome = if snap.conclusion.is_empty() { snap.status.as_str() } else { snap.conclusion.as_str() };
    let mut msg = format!("Background watch finished: {name} ({outcome}).");
    if !snap.url.is_empty() {
        msg.push_str(&format!("\nRun #{}: {}", snap.id, snap.url));
    }
    if !snap.jobs.is_empty() {
        let failed: Vec<&str> = snap
            .jobs
            .iter()
            .filter(|(_, _, c)| {
                !c.is_empty()
                    && !matches!(
                        c.to_ascii_lowercase().as_str(),
                        "success" | "neutral" | "skipped" | "cancelled" | "canceled"
                    )
            })
            .map(|(n, _, _)| n.as_str())
            .collect();
        if !failed.is_empty() {
            msg.push_str(&format!("\nFailed jobs: {}", failed.join(", ")));
        } else if snap.succeeded() {
            msg.push_str(&format!("\nAll {} jobs finished cleanly.", snap.jobs.len()));
        }
    }
    if let Some(note) = on_done.map(str::trim).filter(|n| !n.is_empty()) {
        msg.push_str(&format!("\n\nNext step you noted: {note}"));
    }
    msg
}

/// A run, and where to ask how it goes.
pub(super) struct WorkflowRun {
    folder: PathBuf,
    repo: Option<String>,
    now: WorkflowRunSnapshot,
}

impl WorkflowRun {
    /// The run `req` names, else the latest that fits it, of the repository in `folder`.
    pub(super) async fn find(folder: PathBuf, req: &WatchRequest) -> Result<Self> {
        let repo = req.repo.clone().or_else(|| crate::files::repo_slug(&folder));
        let (of, workflow, branch) = (repo.as_deref(), req.workflow.as_deref(), req.branch.as_deref());
        let now = match req.run_id {
            Some(run_id) => fetch_workflow_run_by_id(&folder, of, run_id).await?,
            None => find_latest_workflow_run(&folder, of, workflow, branch).await?,
        };
        Ok(Self { folder, repo, now })
    }

    pub(super) fn name(&self) -> String {
        let names = [&self.now.title, &self.now.workflow];
        let named = names.into_iter().find(|name| !name.is_empty()).cloned();
        named.unwrap_or_else(|| format!("Workflow run #{}", self.now.id))
    }

    pub(super) fn says(&self) -> String {
        self.now.summary_line()
    }

    /// What the agent hears of it as it stands, without the watch it is given.
    pub(super) fn told(&self, name: &str) -> Value {
        let WorkflowRunSnapshot { id, status, conclusion, url, .. } = &self.now;
        let mut told = json!({ "run_id": id, "status": status, "url": url });
        if self.now.is_completed() {
            let outcome = if conclusion.is_empty() { status } else { conclusion };
            told["conclusion"] = json!(conclusion);
            told["told"] = json!(format!("Workflow run #{id} ({name}) already completed ({outcome}). {url}"));
        }
        told
    }

    /// Sees it to its end. One that has ended already is no news.
    pub(super) async fn follow(self, mut watching: Watching, name: String, timeout: Duration, on_done: Option<String>) {
        let Self { folder, repo, now } = self;
        watching.show(&now.render_log());
        if now.is_completed() {
            return watching.end(now.outcome(), now.summary_line(), None);
        }
        let deadline = Instant::now() + timeout;
        loop {
            tokio::select! {
                () = watching.stopped() => return,
                () = tokio::time::sleep(POLL_INTERVAL) => {}
            }
            if Instant::now() >= deadline {
                let news =
                    format!("Background watch timed out after {}s: {name} (run #{}).", timeout.as_secs(), now.id);
                return watching.end(TaskState::Failed, "Timed out".to_owned(), Some(news));
            }
            match fetch_workflow_run_by_id(&folder, repo.as_deref(), now.id).await {
                Ok(snap) => {
                    watching.show(&snap.render_log());
                    if snap.is_completed() {
                        let news = format_workflow_wakeup(&name, &snap, on_done.as_deref());
                        return watching.end(snap.outcome(), snap.summary_line(), Some(news));
                    }
                    watching.says(snap.summary_line());
                }
                Err(why) => watching.says(format!("Poll retry: {why}")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_snapshot_formats_progress_log_and_wakeup() {
        let raw = json!({
            "databaseId": 987654,
            "displayTitle": "Release v2026.12.1",
            "workflowName": "Release",
            "headBranch": "v2026.12.1",
            "status": "in_progress",
            "conclusion": "",
            "url": "https://github.com/tacshi/Leaflet/actions/runs/987654",
            "jobs": [
                { "name": "build-macos", "status": "completed", "conclusion": "success" },
                { "name": "build-windows", "status": "in_progress", "conclusion": "" }
            ]
        });
        let snap = parse_workflow_run(&raw).expect("parses workflow run");
        assert!(!snap.is_completed());
        assert_eq!(snap.summary_line(), "in progress \u{00b7} 1/2 jobs");
        let log = snap.render_log();
        assert!(log.contains("Workflow: Release"));
        assert!(log.contains("- build-macos: completed (success)"));
        assert!(log.contains("- build-windows: in_progress"));

        let done = WorkflowRunSnapshot {
            status: "completed".into(),
            conclusion: "success".into(),
            jobs: vec![
                ("build-macos".into(), "completed".into(), "success".into()),
                ("build-windows".into(), "completed".into(), "success".into()),
            ],
            ..snap
        };
        assert!(done.is_completed() && done.succeeded());
        assert_eq!(done.summary_line(), "Finished (success)");
        let wake = format_workflow_wakeup("Release v2026.12.1", &done, Some("Upload iOS build to App Store"));
        assert!(wake.contains("Background watch finished: Release v2026.12.1 (success)."));
        assert!(wake.contains("All 2 jobs finished cleanly."));
        assert!(wake.contains("Next step you noted: Upload iOS build to App Store"));

        let cancelled = WorkflowRunSnapshot {
            status: "completed".into(),
            conclusion: "cancelled".into(),
            jobs: vec![
                ("build-macos".into(), "completed".into(), "cancelled".into()),
                ("build-windows".into(), "completed".into(), "cancelled".into()),
            ],
            ..done
        };
        let cancelled_wake = format_workflow_wakeup("Release v2026.12.1", &cancelled, None);
        assert!(cancelled_wake.contains("Background watch finished: Release v2026.12.1 (cancelled)."));
        assert!(!cancelled_wake.contains("Failed jobs:"));
        assert!(!cancelled_wake.contains("finished cleanly"));
    }
}
