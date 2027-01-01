//! What failing checks wrote.

use std::path::Path;

use anyhow::{Context, Result, bail};

use super::{
    gh::{self, ASKS_FOR, ask_json},
    names::short_sha,
};

const DEFAULT_TAIL_LINES: u32 = 200;

const MAX_TAIL_LINES: u32 = 2000;

/// Reads the failing CI log tail for a specific check on `commit`, using the check's GitHub
/// Actions run URL directly when available and falling back to commit run lookup.
pub(crate) async fn check_logs(
    folder: &Path,
    commit: &str,
    check: &str,
    url: &str,
    tail_lines: Option<u32>,
) -> Result<String> {
    if let Some(run_id) = extract_actions_run_id(url) {
        let path = url.split(['?', '#']).next().unwrap_or(url);
        let job = path
            .split_once("/job/")
            .map(|(_, job)| job.trim_end_matches('/'))
            .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
        let mut args = vec!["run", "view", run_id, "--log-failed"];
        if let Some(job) = job {
            args.extend(["--job", job]);
        }
        let raw = gh::run(folder, &args, ASKS_FOR).await?;
        if job.is_none() {
            return Ok(format!("Workflow run {run_id}\n{}", format_log_tail(&raw, "workflow", run_id, tail_lines)));
        }
        let label = check.trim();
        return Ok(format_log_tail(&raw, label, run_id, tail_lines));
    }
    match ci_logs(folder, commit, Some(check), tail_lines).await {
        Ok(log) => Ok(format!("Workflow failure log\n{log}")),
        Err(_) if !commit.is_empty() => {
            Ok(format!("Workflow failure log\n{}", ci_logs(folder, commit, None, tail_lines).await?))
        }
        Err(err) => Err(err),
    }
}

/// Reads the trimmed failing CI log tail for a commit SHA (or one named check).
pub(crate) async fn ci_logs(
    folder: &Path,
    commit: &str,
    check: Option<&str>,
    tail_lines: Option<u32>,
) -> Result<String> {
    let fields = "databaseId,workflowName,status,conclusion,url";
    let runs = ask_json(folder, &["run", "list", "--commit", commit, "--json", fields, "--limit", "20"]).await?;
    let list = runs.as_array().map(Vec::as_slice).unwrap_or_default();
    let needle = check.map(|c| c.trim().to_lowercase()).filter(|c| !c.is_empty());
    let picked = list
        .iter()
        .filter(|run| matches!(run["conclusion"].as_str(), Some("failure" | "timed_out" | "startup_failure")))
        .find(|run| match &needle {
            Some(want) => run["workflowName"].as_str().unwrap_or_default().to_lowercase().contains(want),
            None => true,
        })
        .or_else(|| {
            list.iter().find(|run| {
                needle
                    .as_ref()
                    .is_some_and(|want| run["workflowName"].as_str().unwrap_or_default().to_lowercase().contains(want))
            })
        });
    let Some(run) = picked else {
        bail!("No failing CI runs found for commit {}.", short_sha(commit));
    };
    let id = run["databaseId"].as_u64().context("CI run has no databaseId.")?.to_string();
    let workflow = run["workflowName"].as_str().unwrap_or("CI");
    let raw = gh::run(folder, &["run", "view", &id, "--log-failed"], ASKS_FOR).await?;
    Ok(format_log_tail(&raw, workflow, &id, tail_lines))
}

/// Extracts a GitHub Actions workflow run ID from a check URL like
/// `https://github.com/owner/repo/actions/runs/12345/job/67890`.
pub(crate) fn extract_actions_run_id(url: &str) -> Option<&str> {
    let after = url.split_once("/actions/runs/")?.1;
    let id = after.split(['/', '?', '#']).next()?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

/// Formats the trimmed tail of a `gh run view --log-failed` output.
fn format_log_tail(raw: &[u8], label: &str, id: &str, tail_lines: Option<u32>) -> String {
    let tail = tail_lines.unwrap_or(DEFAULT_TAIL_LINES).clamp(1, MAX_TAIL_LINES) as usize;
    let text = String::from_utf8_lossy(raw);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(tail);
    let truncated = if start > 0 {
        format!("(showing last {tail} of {} lines from {label}, run {id})\n", lines.len())
    } else {
        String::new()
    };
    format!("{truncated}{}", lines[start..].join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_actions_run_id_from_check_urls() {
        assert_eq!(
            extract_actions_run_id("https://github.com/tacshi/Icebow/actions/runs/987654321/job/123456"),
            Some("987654321")
        );
        assert_eq!(
            extract_actions_run_id("https://github.com/tacshi/Icebow/actions/runs/42?check_suite_focus=true"),
            Some("42")
        );
        assert_eq!(extract_actions_run_id("https://vercel.com/example/deploy/abc"), None);
        assert_eq!(extract_actions_run_id("https://github.com/tacshi/Icebow/actions/runs/not-digits"), None);
    }
}
