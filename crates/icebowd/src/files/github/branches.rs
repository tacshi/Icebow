//! The pull requests of branches, and what is left of the branches once they are merged.

use std::path::Path;

use anyhow::{Context, Result};
use icebow_proto::{OpenPull, PullRequest};
use serde_json::Value;

use super::{
    gh::{ASKS_FOR, MUTATES_FOR, ask, graphql, graphql_of},
    names::repo_slug,
};

/// The newest pull request GitHub knows for a branch: none open or merged (never opened, or
/// closed unmerged), one open with the commit at its head, or one merged with the commit it had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BranchPr {
    None,
    Open { pr: PullRequest, head: String },
    Merged { pr: Option<PullRequest>, head: String },
}

impl BranchPr {
    /// The pull request of `branch`, or nothing when GitHub could not be asked.
    pub(crate) async fn of(folder: &Path, branch: &str) -> Option<BranchPr> {
        let fields = "number,state,headRefOid,url,isCrossRepository";
        let told =
            ask(folder, &["pr", "list", "--head", branch, "--state", "all", "--limit", "20", "--json", fields]).await?;
        let own = told.as_array()?.iter().find(|pr| !pr["isCrossRepository"].as_bool().unwrap_or(false));
        Some(read_branch_pr(own))
    }

    /// Deletes the remote branch of a merged pull request opened from `branch`, when it is still
    /// on GitHub and the viewer can delete it. Returns whether it is now gone on GitHub.
    pub(crate) async fn delete_merged_ref(folder: &Path, branch: &str) -> bool {
        let Some(merged) = merged_branch_by_head(folder, branch).await else {
            return false;
        };
        if merged.fork {
            return false;
        }
        if let Some(id) = &merged.deletable_there
            && delete_ref(folder, id).await.is_ok()
        {
            return true;
        }
        !merged.there
    }
}

fn read_branch_pr(newest: Option<&Value>) -> BranchPr {
    let Some(newest) = newest else { return BranchPr::None };
    if newest["isCrossRepository"].as_bool().unwrap_or(false) {
        return BranchPr::None;
    }
    let text = |field: &str| newest[field].as_str().unwrap_or_default().to_owned();
    match (newest["state"].as_str(), newest["number"].as_u64()) {
        (Some("OPEN"), Some(number)) => {
            BranchPr::Open { pr: PullRequest { number, url: text("url") }, head: text("headRefOid") }
        }
        (Some("MERGED"), Some(number)) => {
            BranchPr::Merged { pr: Some(PullRequest { number, url: text("url") }), head: text("headRefOid") }
        }
        (Some("MERGED"), None) => BranchPr::Merged { pr: None, head: text("headRefOid") },
        _ => BranchPr::None,
    }
}

/// The open pull requests of the repository in `folder`, including forks.
pub(crate) async fn open_pulls(folder: &Path) -> Vec<OpenPull> {
    let fields = "number,title,headRefName,isCrossRepository,isDraft";
    let asked = ask(folder, &["pr", "list", "--state", "open", "--limit", "30", "--json", fields]).await;
    asked.as_ref().and_then(Value::as_array).map(|told| told.iter().filter_map(open_pull).collect()).unwrap_or_default()
}

fn open_pull(told: &Value) -> Option<OpenPull> {
    let title = told["title"].as_str()?.to_owned();
    let branch = told["headRefName"].as_str()?.to_owned();
    let fork = told["isCrossRepository"].as_bool().unwrap_or(false);
    let draft = told["isDraft"].as_bool().unwrap_or(false);
    Some(OpenPull { number: told["number"].as_u64()?, title, branch, fork, draft })
}

/// The branch a merged pull request was opened from, as GitHub tells it with the pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MergedBranch {
    pub name: String,
    /// The commit the pull request merged at.
    pub head: String,
    /// Still on GitHub.
    pub there: bool,
    /// Its ref on GitHub, while it is there for the viewer to delete.
    pub deletable_there: Option<String>,
    /// In a fork: a branch of that name here is another one.
    pub fork: bool,
}

impl MergedBranch {
    /// The branch the pull request in `repository`, part of a GraphQL answer, merged from; none
    /// when it is not merged, or was opened from the repository's default branch.
    pub(super) fn of(repository: &Value) -> Option<MergedBranch> {
        Self::from_pr(&repository["pullRequest"], repository["defaultBranchRef"]["name"].as_str())
    }

    fn from_pr(pr: &Value, default_branch: Option<&str>) -> Option<MergedBranch> {
        if pr["state"].as_str() != Some("MERGED") {
            return None;
        }
        let name = pr["headRefName"].as_str().filter(|name| !name.is_empty())?.to_owned();
        let fork = pr["isCrossRepository"].as_bool().unwrap_or(false);
        if !fork && default_branch == Some(name.as_str()) {
            return None;
        }
        let there = pr["headRef"].is_object();
        let deletable = there && pr["viewerCanDeleteHeadRef"].as_bool().unwrap_or(false);
        let deletable_there = pr["headRef"]["id"].as_str().filter(|_| deletable).map(str::to_owned);
        let head = pr["headRefOid"].as_str().unwrap_or_default().to_owned();
        Some(MergedBranch { name, head, there, deletable_there, fork })
    }
}

/// Lightweight lookup of the merged branch metadata for PR `number` (avoids fetching checks/comments).
pub(crate) async fn merged_branch(folder: &Path, number: u64) -> Result<Option<MergedBranch>> {
    let slug = repo_slug(folder).context("This repository is not on GitHub.")?;
    let told = graphql_of(folder, &slug, PR_MERGED_BRANCH_GRAPHQL, number).await?;
    Ok(MergedBranch::of(&told["data"]["repository"]))
}

async fn merged_branch_by_head(folder: &Path, branch: &str) -> Option<MergedBranch> {
    let slug = repo_slug(folder)?;
    let (owner, name) = slug.split_once('/')?;
    let vars = [("owner", owner), ("name", name), ("branch", branch)];
    let told = graphql(folder, MERGED_BRANCH_BY_HEAD_GRAPHQL, &vars, None, ASKS_FOR).await.ok()?;
    let repo = &told["data"]["repository"];
    let pr = repo["pullRequests"]["nodes"]
        .as_array()?
        .iter()
        .rev()
        .find(|pr| !pr["isCrossRepository"].as_bool().unwrap_or(false))?;
    let default_branch = repo["defaultBranchRef"]["name"].as_str();
    MergedBranch::from_pr(pr, default_branch)
}

/// Deletes ref `id` on GitHub: a branch, as a merged pull request's ref names it.
pub(crate) async fn delete_ref(folder: &Path, id: &str) -> Result<()> {
    graphql(folder, DELETE_REF_GRAPHQL, &[("id", id)], None, MUTATES_FOR).await.map(drop)
}

const PR_MERGED_BRANCH_GRAPHQL: &str = r#"
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    defaultBranchRef { name }
    pullRequest(number: $number) {
      state isCrossRepository headRefName headRefOid viewerCanDeleteHeadRef headRef { id }
    }
  }
}
"#;

const MERGED_BRANCH_BY_HEAD_GRAPHQL: &str = r#"
query($owner: String!, $name: String!, $branch: String!) {
  repository(owner: $owner, name: $name) {
    defaultBranchRef { name }
    pullRequests(headRefName: $branch, states: [MERGED], last: 20) {
      nodes {
        state isCrossRepository headRefName headRefOid viewerCanDeleteHeadRef headRef { id }
      }
    }
  }
}
"#;

const DELETE_REF_GRAPHQL: &str = "mutation($id: ID!) { deleteRef(input: {refId: $id}) { clientMutationId } }";

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_newest_pull_request_of_a_branch_is_open_merged_or_none_that_counts() {
        let url = "https://github.com/ada/storefront/pull/7";
        let newest = |state: &str| json!({ "number": 7, "state": state, "headRefOid": "f1ac048", "url": url });
        let open = BranchPr::Open { pr: PullRequest { number: 7, url: url.into() }, head: "f1ac048".into() };
        assert_eq!(read_branch_pr(Some(&newest("OPEN"))), open);
        assert_eq!(
            read_branch_pr(Some(&newest("MERGED"))),
            BranchPr::Merged { pr: Some(PullRequest { number: 7, url: url.into() }), head: "f1ac048".into() }
        );
        assert_eq!(read_branch_pr(Some(&newest("CLOSED"))), BranchPr::None, "one closed unmerged is as good as none");
        assert_eq!(read_branch_pr(None), BranchPr::None);
    }

    #[test]
    fn open_pull_requests_include_forks_and_mark_them() {
        let own = json!({ "number": 12, "title": "Fix the Tuesday times", "headRefName": "tide-fix", "isCrossRepository": false, "isDraft": false });
        let fork = json!({ "number": 13, "title": "Add Staithes", "headRefName": "main", "isCrossRepository": true, "isDraft": true });
        assert_eq!(
            open_pull(&own),
            Some(OpenPull {
                number: 12,
                title: "Fix the Tuesday times".into(),
                branch: "tide-fix".into(),
                fork: false,
                draft: false
            })
        );
        assert_eq!(
            open_pull(&fork),
            Some(OpenPull { number: 13, title: "Add Staithes".into(), branch: "main".into(), fork: true, draft: true })
        );
    }

    #[test]
    fn a_merged_pull_requests_branch_is_read_with_whether_github_still_has_it_for_the_viewer_to_delete() {
        let repository = |state: &str, head: &str, fork: bool, head_ref: Value, can: bool| {
            json!({
                "defaultBranchRef": { "name": "main" },
                "pullRequest": {
                    "state": state,
                    "headRefName": head,
                    "headRefOid": "abc123456789",
                    "isCrossRepository": fork,
                    "headRef": head_ref,
                    "viewerCanDeleteHeadRef": can,
                }
            })
        };
        let there = json!({ "id": "REF_1" });
        let merged = MergedBranch::of(&repository("MERGED", "tide-fix", false, there.clone(), true)).unwrap();
        let expected = MergedBranch {
            name: "tide-fix".into(),
            head: "abc123456789".into(),
            there: true,
            deletable_there: Some("REF_1".into()),
            fork: false,
        };
        assert_eq!(merged, expected);
        let protected = MergedBranch::of(&repository("MERGED", "tide-fix", false, there.clone(), false)).unwrap();
        assert_eq!((protected.there, protected.deletable_there), (true, None), "there, but not the viewer's");
        let gone = MergedBranch::of(&repository("MERGED", "tide-fix", true, Value::Null, false)).unwrap();
        assert_eq!((gone.there, gone.fork), (false, true));
        assert_eq!(MergedBranch::of(&repository("OPEN", "tide-fix", false, there.clone(), true)), None);
        assert_eq!(MergedBranch::of(&repository("CLOSED", "tide-fix", false, there.clone(), true)), None);
        assert_eq!(MergedBranch::of(&repository("MERGED", "main", false, there, true)), None, "the default branch");
    }
}
