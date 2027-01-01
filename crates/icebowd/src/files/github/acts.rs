//! What the person has done to a pull request or an issue: opened, reviewed, merged, commented on.

use std::path::Path;

use anyhow::{Context, Result, bail};
use icebow_proto::{GitHubKind, MergeMethod, ReviewVerdict};
use serde_json::Value;

use super::{
    gh::{MUTATES_FOR, ask_json, graphql, graphql_of, run, run_fed},
    names::{parse_github_item_url, repo_slug, sha_matches, short_sha},
};

/// Reads the live head SHA of PR `number` to enforce `expectedHeadSha` safety before mutations.
pub(crate) async fn pr_head_sha(folder: &Path, number: u64) -> Result<String> {
    let num = number.to_string();
    let told = ask_json(folder, &["pr", "view", &num, "--json", "headRefOid"]).await?;
    let sha = told["headRefOid"].as_str().unwrap_or_default().trim();
    if sha.is_empty() {
        bail!("Could not read the current head commit of PR #{number}.");
    }
    Ok(sha.to_owned())
}

fn merge_method_gh_flag(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Squash => "--squash",
        MergeMethod::Merge => "--merge",
        MergeMethod::Rebase => "--rebase",
    }
}

/// Safely merges PR `number` only if its head commit still matches `expected_head_sha`, returning
/// the full head SHA that merged.
pub(crate) async fn merge_pr(
    folder: &Path,
    number: u64,
    expected_head_sha: &str,
    method: MergeMethod,
    title: &str,
) -> Result<String> {
    let expected = expected_head_sha.trim();
    if expected.is_empty() {
        bail!("Merging a pull request requires expected_head_sha.");
    }
    let is_full_sha = expected.len() == 40 && expected.bytes().all(|b| b.is_ascii_hexdigit());
    let live = if is_full_sha {
        expected.to_owned()
    } else {
        let live = pr_head_sha(folder, number).await?;
        if !sha_matches(&live, expected) {
            bail!(
                "PR #{number} moved to {} (expected {}). Review the new commits before merging.",
                short_sha(&live),
                short_sha(expected)
            );
        }
        live
    };
    let num = number.to_string();
    let mut args = vec!["pr", "merge", &num, merge_method_gh_flag(method), "--match-head-commit", &live];
    let title = title.trim();
    if !title.is_empty() && method != MergeMethod::Rebase {
        args.extend(["--subject", title]);
    }
    match run(folder, &args, MUTATES_FOR).await {
        Ok(_) => Ok(live),
        Err(err) if is_full_sha => {
            if let Ok(actual) = pr_head_sha(folder, number).await
                && !sha_matches(&actual, expected)
            {
                bail!(
                    "PR #{number} moved to {} (expected {}). Review the new commits before merging.",
                    short_sha(&actual),
                    short_sha(expected)
                );
            }
            Err(err)
        }
        Err(err) => Err(err),
    }
}

fn review_verdict_gh_flag(verdict: ReviewVerdict) -> &'static str {
    match verdict {
        ReviewVerdict::Comment => "--comment",
        ReviewVerdict::Approve => "--approve",
        ReviewVerdict::RequestChanges => "--request-changes",
    }
}

/// Submits a review on PR `number`, verifying `expected_head_sha` when approving or requesting changes.
pub(crate) async fn submit_review(
    folder: &Path,
    number: u64,
    verdict: ReviewVerdict,
    body: &str,
    expected_head_sha: Option<&str>,
) -> Result<String> {
    let live = pr_head_sha(folder, number).await?;
    if let Some(expected) = expected_head_sha.map(str::trim).filter(|s| !s.is_empty()) {
        if !sha_matches(&live, expected) {
            bail!(
                "PR #{number} moved to {} (expected {}). Review the new commits before submitting.",
                short_sha(&live),
                short_sha(expected)
            );
        }
    } else if verdict != ReviewVerdict::Comment {
        bail!("Approving or requesting changes requires expected_head_sha.");
    }
    let trimmed = body.trim();
    if let Some(slug) = repo_slug(folder) {
        let event = match verdict {
            ReviewVerdict::Approve => "APPROVE",
            ReviewVerdict::RequestChanges => "REQUEST_CHANGES",
            ReviewVerdict::Comment => "COMMENT",
        };
        let mut payload = serde_json::json!({
            "commit_id": live,
            "event": event,
        });
        if !trimmed.is_empty() || verdict == ReviewVerdict::Comment {
            payload["body"] = Value::String(trimmed.to_owned());
        }
        let encoded = serde_json::to_vec(&payload).context("Could not encode pull request review payload.")?;
        let endpoint = format!("repos/{slug}/pulls/{number}/reviews");
        run_fed(folder, &["api", "--method", "POST", &endpoint, "--input", "-"], Some(&encoded), MUTATES_FOR).await?;
        return Ok(live);
    }
    let num = number.to_string();
    let mut args = vec!["pr", "review", &num, review_verdict_gh_flag(verdict)];
    if !trimmed.is_empty() {
        args.extend(["--body", trimmed]);
    }
    run(folder, &args, MUTATES_FOR).await?;
    Ok(live)
}

/// Posts a conversation comment on a pull request or issue using `--body-file -` on stdin.
pub(crate) async fn post_comment(folder: &Path, kind: GitHubKind, number: u64, body: &str) -> Result<()> {
    let body = body.trim();
    if body.is_empty() {
        bail!("Comment cannot be empty.");
    }
    let sub = match kind {
        GitHubKind::PullRequest => "pr",
        GitHubKind::Issue => "issue",
        GitHubKind::Unknown => bail!("Unsupported GitHub item kind."),
    };
    let num = number.to_string();
    run_fed(folder, &[sub, "comment", &num, "--body-file", "-"], Some(body.as_bytes()), MUTATES_FOR).await?;
    Ok(())
}

/// A pull request to open, from a branch that is pushed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NewPull {
    pub title: String,
    pub body: String,
    pub head: String,
    pub base: String,
    pub draft: bool,
}

/// A pull request just opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenedPull {
    pub number: u64,
    pub url: String,
}

impl OpenedPull {
    /// What a code host answered with, its number and address under the names it gives them.
    pub(in crate::files) fn of(told: &Value, number: &str, url: &str) -> Result<Self> {
        let number = told[number].as_u64().context("It did not say which pull request was opened.")?;
        Ok(Self { number, url: told.pointer(url).and_then(|url| url.as_str()).unwrap_or_default().to_owned() })
    }
}

/// Opens a pull request from a branch that is pushed. `gh` is told which repository, as in a copy of
/// someone else's it would choose theirs.
pub(crate) async fn create_pull(folder: &Path, new: &NewPull) -> Result<OpenedPull> {
    let repo = repo_slug(folder).context("This repository is not pushed to GitHub.")?;
    let mut args = vec!["pr", "create", "--repo", &repo, "--title", &new.title];
    args.extend(["--head", &new.head, "--base", &new.base]);
    args.extend(["--body-file", "-"]);
    if new.draft {
        args.push("--draft");
    }
    let told = run_fed(folder, &args, Some(new.body.as_bytes()), MUTATES_FOR).await?;
    let told = String::from_utf8_lossy(&told);
    let opened = told.lines().rev().map(str::trim).find_map(|url| Some((parse_github_item_url(url)?.2, url)));
    let (number, url) = opened.context("GitHub did not say which pull request was opened.")?;
    Ok(OpenedPull { number, url: url.to_owned() })
}

const PR_REVERTED_GRAPHQL: &str = r#"
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) { id state title } }
}
"#;

const REVERT_GRAPHQL: &str = r#"
mutation($id: ID!, $title: String!, $body: String!) {
  revertPullRequest(input: {pullRequestId: $id, title: $title, body: $body}) {
    revertPullRequest { number url }
  }
}
"#;

/// Opens a pull request that reverts merged pull request `number`, and says which it is.
pub(crate) async fn revert_pr(folder: &Path, number: u64) -> Result<u64> {
    let slug = repo_slug(folder).unwrap_or_default();
    let told = graphql_of(folder, &slug, PR_REVERTED_GRAPHQL, number).await?;
    let pr = &told["data"]["repository"]["pullRequest"];
    if pr["state"].as_str() != Some("MERGED") {
        bail!("PR #{number} is not merged, so there is nothing to revert.");
    }
    let id = pr["id"].as_str().context("GitHub did not say which pull request this is.")?;
    let title = format!("Revert \"{}\"", pr["title"].as_str().unwrap_or_default());
    let body = format!("Reverts {slug}#{number}");
    let vars = [("id", id), ("title", title.as_str()), ("body", &body)];
    let told = graphql(folder, REVERT_GRAPHQL, &vars, None, MUTATES_FOR).await?;
    let reverting = &told["data"]["revertPullRequest"]["revertPullRequest"];
    reverting["number"].as_u64().context("GitHub did not say which pull request reverts it.")
}
