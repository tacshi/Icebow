//! What GitHub says about a repository, asked through `gh` in its folder: the pull request of a
//! branch here, the open ones to carry on, and the CI runs of a commit for `ci`.

use std::{path::Path, process::Stdio, time::Duration};

use gannet_proto::{OpenPull, PullRequest};
use serde_json::Value;

const ASKS_FOR: Duration = Duration::from_secs(20);

fn gh() -> std::ffi::OsString {
    std::env::var_os("GANNET_GH").unwrap_or_else(|| "gh".into())
}

/// What `gh` answers in `folder`, read as JSON; nothing when it could not be run, failed or took
/// too long.
pub(super) async fn ask(folder: &Path, args: &[&str]) -> Option<Value> {
    let asked = tokio::process::Command::new(gh())
        .args(args)
        .current_dir(folder)
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let told = tokio::time::timeout(ASKS_FOR, asked).await.ok()?.ok()?;
    if !told.status.success() {
        return None;
    }
    serde_json::from_slice(&told.stdout).ok()
}

/// The newest pull request GitHub knows for a branch: none open or merged (never opened, or
/// closed unmerged), one open with the commit at its head, or one merged with the commit it had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BranchPr {
    None,
    Open { pr: PullRequest, head: String },
    Merged { head: String },
}

impl BranchPr {
    /// The pull request of `branch`, or nothing when GitHub could not be asked.
    pub(crate) async fn of(folder: &Path, branch: &str) -> Option<BranchPr> {
        let fields = "number,state,headRefOid,url";
        let told =
            ask(folder, &["pr", "list", "--head", branch, "--state", "all", "--limit", "1", "--json", fields]).await?;
        Some(read(told.as_array()?.first()))
    }
}

/// The open pull requests of the repository in `folder` from branches of its own, a fork's left out;
/// none when GitHub could not be asked.
pub(super) async fn open_pulls(folder: &Path) -> Vec<OpenPull> {
    let fields = "number,title,headRefName,isCrossRepository";
    let asked = ask(folder, &["pr", "list", "--state", "open", "--limit", "30", "--json", fields]).await;
    asked.as_ref().and_then(Value::as_array).map(|told| told.iter().filter_map(pull).collect()).unwrap_or_default()
}

fn pull(told: &Value) -> Option<OpenPull> {
    if told["isCrossRepository"].as_bool().unwrap_or(false) {
        return None;
    }
    let (title, branch) = (told["title"].as_str()?.to_owned(), told["headRefName"].as_str()?.to_owned());
    Some(OpenPull { number: told["number"].as_u64()?, title, branch })
}

fn read(newest: Option<&Value>) -> BranchPr {
    let Some(newest) = newest else { return BranchPr::None };
    let text = |field: &str| newest[field].as_str().unwrap_or_default().to_owned();
    match (newest["state"].as_str(), newest["number"].as_u64()) {
        (Some("OPEN"), Some(number)) => {
            BranchPr::Open { pr: PullRequest { number, url: text("url") }, head: text("headRefOid") }
        }
        (Some("MERGED"), _) => BranchPr::Merged { head: text("headRefOid") },
        _ => BranchPr::None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_newest_pull_request_of_a_branch_is_open_merged_or_none_that_counts() {
        let url = "https://github.com/ada/storefront/pull/7";
        let newest = |state: &str| json!({ "number": 7, "state": state, "headRefOid": "f1ac048", "url": url });
        let open = BranchPr::Open { pr: PullRequest { number: 7, url: url.into() }, head: "f1ac048".into() };
        assert_eq!(read(Some(&newest("OPEN"))), open);
        assert_eq!(read(Some(&newest("MERGED"))), BranchPr::Merged { head: "f1ac048".into() });
        assert_eq!(read(Some(&newest("CLOSED"))), BranchPr::None, "one closed unmerged is as good as none");
        assert_eq!(read(None), BranchPr::None);
    }

    #[test]
    fn an_open_pull_request_is_carried_on_by_its_branch_and_a_forks_is_left_out() {
        let own = json!({ "number": 12, "title": "Fix the Tuesday times", "headRefName": "tide-fix", "isCrossRepository": false });
        let fork = json!({ "number": 13, "title": "Add Staithes", "headRefName": "main", "isCrossRepository": true });
        let fix = OpenPull { number: 12, title: "Fix the Tuesday times".into(), branch: "tide-fix".into() };
        assert_eq!(pull(&own), Some(fix));
        assert_eq!(pull(&fork), None);
    }
}
