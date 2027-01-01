//! Pull requests and issues in full, as Icebow shows them.

use std::path::Path;

use anyhow::{Context, Result};
use icebow_proto::{BranchLeft, GitHubComment, IssueDetail, MergeMethod, PullDetail};
use serde_json::Value;

use super::{
    branches::MergedBranch,
    checks::{graphql_checks, graphql_checks_to_come, parse_checks_array, rollup_checks},
    gh::{ask_json, graphql_of},
    names::{in_repo, slug_of},
    quota::now_ms,
    reading::{opened_by, parse_comments, parse_issue_summary, parse_pull_summary, with_reviews},
    threads::{graphql_threads, load_more_threads, load_older_thread_comments, more_threads, with_threads},
};

/// Pull request `number` as GitHub tells it: its full in-app details and, once it is merged, the
/// branch it was merged from.
pub(crate) async fn pull(folder: &Path, repo: &str, number: u64) -> Result<(PullDetail, Option<MergedBranch>)> {
    let slug = slug_of(folder, repo);
    if let Ok(mut told) = graphql_of(folder, &slug, &with_threads(PR_DETAIL_GRAPHQL, 20), number).await {
        load_more_threads(&mut told, |after| more_threads(folder, &slug, number, after, 20)).await?;
        load_older_thread_comments(folder, &mut told).await?;
        if let Some(detail) = parse_graphql_pull_detail(&told, &slug) {
            return Ok((detail, MergedBranch::of(&told["data"]["repository"])));
        }
    }
    let num = number.to_string();
    let fields = "number,title,url,state,author,body,isDraft,isCrossRepository,headRefName,baseRefName,headRefOid,\
                  mergeable,reviewDecision,statusCheckRollup,comments,reviews,updatedAt,labels,additions,deletions,\
                  changedFiles";
    let told = ask_json(folder, &in_repo(repo, &["pr", "view", &num, "--json", fields])).await?;
    let detail = parse_view_pull_detail(&told, &slug).context("Could not read pull request details.")?;
    Ok((detail, None))
}

/// Fetches full in-app details for issue `number`.
pub(crate) async fn issue_detail(folder: &Path, repo: &str, number: u64) -> Result<IssueDetail> {
    let num = number.to_string();
    let fields = "number,title,url,state,author,body,comments,updatedAt,labels";
    let told = ask_json(folder, &in_repo(repo, &["issue", "view", &num, "--json", fields])).await?;
    let repo = slug_of(folder, repo);
    let summary = parse_issue_summary(&told, &repo).context("Could not read issue details.")?;
    let body = told["body"].as_str().unwrap_or_default().to_owned();
    let comments = parse_comments(told["comments"].as_array().map(Vec::as_slice).unwrap_or_default());
    Ok(IssueDetail { summary, body, comments, ..IssueDetail::default() })
}

const PR_DETAIL_GRAPHQL: &str = r#"
query($owner: String!, $name: String!, $number: Int!) {
  viewer { login }
  repository(owner: $owner, name: $name) {
    mergeCommitAllowed
    squashMergeAllowed
    rebaseMergeAllowed
    defaultBranchRef { name }
    recent: pullRequests(last: 10) { nodes { commits(last: 1) { nodes { commit { statusCheckRollup { state } } } } } }
    pullRequest(number: $number) {
      id number title url state body isDraft isCrossRepository
      headRefName baseRefName headRefOid mergeable reviewDecision
      additions deletions changedFiles createdAt updatedAt
      viewerCanDeleteHeadRef headRef { id }
      author { login }
      labels(first: 20) { nodes { name } }
      baseRef {
        refUpdateRule { requiredStatusCheckContexts }
        rules(first: 100) {
          nodes { parameters { ... on RequiredStatusChecksParameters { requiredStatusChecks { context } } } }
        }
      }
      commits(last: 1) {
        nodes {
          commit {
            committedDate
            statusCheckRollup {
              contexts(first: 100) {
                pageInfo { hasNextPage }
                nodes {
                  __typename
                  ... on CheckRun {
                    name status conclusion detailsUrl startedAt completedAt isRequired(pullRequestNumber: $number)
                    checkSuite { workflowRun { workflow { name } } }
                  }
                  ... on StatusContext { context state targetUrl isRequired(pullRequestNumber: $number) }
                }
              }
            }
          }
        }
      }
      THREADS
      comments(last: 30) {
        nodes { id body updatedAt author { login } }
      }
      reviews(last: 30, states: [APPROVED, CHANGES_REQUESTED, COMMENTED, DISMISSED]) {
        nodes { id body updatedAt author { login } }
      }
    }
  }
}
"#;

fn parse_view_pull_detail(v: &Value, repo: &str) -> Option<PullDetail> {
    let mut summary = parse_pull_summary(v, repo)?;
    let checks = parse_checks_array(v["statusCheckRollup"].as_array().map(Vec::as_slice).unwrap_or_default());
    let listed = |of: &str| v[of].as_array().cloned().unwrap_or_default();
    let mut reviews = listed("reviews");
    // One still being written is only for whoever writes it.
    reviews.retain(|review| review["state"] != "PENDING");
    let comments = with_reviews(parse_comments(&listed("comments")), parse_comments(&reviews));
    summary.comment_count = comments.len() as u32;
    Some(PullDetail {
        summary,
        body: v["body"].as_str().unwrap_or_default().to_owned(),
        additions: v["additions"].as_u64().unwrap_or(0) as u32,
        deletions: v["deletions"].as_u64().unwrap_or(0) as u32,
        changed_files: v["changedFiles"].as_u64().unwrap_or(0) as u32,
        checks,
        threads: Vec::new(),
        comments,
        allowed_merge_methods: vec![MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase],
        branch: BranchLeft::Kept,
        capabilities: icebow_proto::ForgeCapabilities::github(),
        ..PullDetail::default()
    })
}

fn graphql_comments(pr: &Value) -> Vec<GitHubComment> {
    let of = |said: &Value| parse_comments(said["nodes"].as_array().map(Vec::as_slice).unwrap_or_default());
    with_reviews(of(&pr["comments"]), of(&pr["reviews"]))
}

fn parse_graphql_pull_detail(told: &Value, repo: &str) -> Option<PullDetail> {
    let repo_node = &told["data"]["repository"];
    let pr = &repo_node["pullRequest"];
    if pr.is_null() {
        return None;
    }
    let checks = graphql_checks(pr);
    let threads = graphql_threads(pr);
    let comments = graphql_comments(pr);
    let mut summary = parse_pull_summary(pr, repo)?;
    summary.checks = rollup_checks(&checks);
    summary.comment_count = comments.len() as u32 + threads.iter().filter(|t| !t.resolved).count() as u32;
    let mut allowed = Vec::new();
    if repo_node["squashMergeAllowed"].as_bool().unwrap_or(true) {
        allowed.push(MergeMethod::Squash);
    }
    if repo_node["mergeCommitAllowed"].as_bool().unwrap_or(true) {
        allowed.push(MergeMethod::Merge);
    }
    if repo_node["rebaseMergeAllowed"].as_bool().unwrap_or(true) {
        allowed.push(MergeMethod::Rebase);
    }
    if allowed.is_empty() {
        allowed.push(MergeMethod::Squash);
    }
    Some(PullDetail {
        summary,
        body: pr["body"].as_str().unwrap_or_default().to_owned(),
        additions: pr["additions"].as_u64().unwrap_or(0) as u32,
        deletions: pr["deletions"].as_u64().unwrap_or(0) as u32,
        changed_files: pr["changedFiles"].as_u64().unwrap_or(0) as u32,
        checks_to_come: checks.is_empty() && graphql_checks_to_come(repo_node, now_ms()),
        checks,
        threads,
        comments,
        allowed_merge_methods: allowed,
        branch: BranchLeft::Kept,
        capabilities: icebow_proto::ForgeCapabilities::github(),
        own: opened_by(pr["author"]["login"].as_str(), told["data"]["viewer"]["login"].as_str()),
        ..PullDetail::default()
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn what_a_review_says_is_among_the_comments_by_when_it_was_said() {
        let said = |id: &str, body: &str, at: &str| json!({ "id": id, "body": body, "updatedAt": at, "author": { "login": "ada" } });
        let pr = json!({
            "comments": { "nodes": [
                said("c1", "Ready for a look", "2026-12-01T10:00:00Z"),
                said("c2", "Will do", "2026-12-01T12:00:00Z")
            ] },
            "reviews": { "nodes": [
                said("r1", "Star only one harbour", "2026-12-01T11:00:00Z"),
                said("r2", "", "2026-12-01T13:00:00Z")
            ] }
        });
        let ids: Vec<String> = graphql_comments(&pr).into_iter().map(|c| c.id).collect();
        assert_eq!(ids, ["c1", "r1", "c2"]);
        assert!(graphql_comments(&json!({})).is_empty());

        // As `gh` itself tells it, when GitHub's API could not.
        let review = |id: &str, state: &str, at: &str| json!({ "id": id, "body": "Star it", "state": state, "submittedAt": at, "author": { "login": "ada" } });
        let viewed = json!({
            "number": 7,
            "comments": [{ "id": "c1", "body": "Ready", "createdAt": "2026-12-01T10:00:00Z", "author": { "login": "bob" } }],
            "reviews": [
                review("r1", "DISMISSED", "2026-12-01T09:00:00Z"),
                review("r2", "PENDING", "2026-12-01T11:00:00Z")
            ]
        });
        let detail = parse_view_pull_detail(&viewed, "ada/tides").unwrap();
        let ids: Vec<&str> = detail.comments.iter().map(|c| c.id.as_str()).collect();
        assert_eq!((ids, detail.summary.comment_count), (vec!["r1", "c1"], 2));
    }
}
