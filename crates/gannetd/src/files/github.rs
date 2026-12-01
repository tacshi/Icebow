//! What GitHub says about a repository, asked through `gh` in its folder: the pull request of a
//! branch here, and the CI runs of a commit for `ci`.

use std::{path::Path, process::Stdio, time::Duration};

use gannet_proto::PullRequest;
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
}
