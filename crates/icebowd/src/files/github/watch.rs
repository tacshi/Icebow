//! A pull request as PR Watch looks at it: its checks, and who said what of it lately.

use std::path::Path;

use icebow_proto::{CheckItem, Mergeability, ReviewDecision};
use serde_json::Value;

use super::{
    checks::{graphql_checks, graphql_checks_unread},
    gh::graphql_of,
    names::repo_slug,
    reading::{parse_iso_ms, parse_mergeability, parse_review_decision},
    threads::{load_more_threads, more_threads, with_threads},
};

/// A single-request GraphQL snapshot used by PR Watch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PrSnapshot {
    pub number: u64,
    pub state: String,
    pub url: String,
    pub head_sha: String,
    pub base_branch: String,
    pub mergeable: Mergeability,
    pub review_decision: ReviewDecision,
    pub viewer: String,
    pub author: String,
    pub checks: Vec<CheckItem>,
    /// Whether there are more checks than `checks` lists.
    pub checks_unread: bool,
    pub remarks: Vec<PrRemark>,
}

impl PrSnapshot {
    /// Whether the authenticated forge viewer authored this pull request.
    pub(crate) fn authored_by_viewer(&self) -> bool {
        !self.viewer.is_empty() && !self.author.is_empty() && self.author.eq_ignore_ascii_case(&self.viewer)
    }
}

/// Normalized, forge-agnostic author trust level for unattended PR Watch auto-wakes.
///
/// Fails closed (`Untrusted`) by default so unknown associations, external contributors, and
/// unverified bot logins cannot wake a local coding session unattended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum AuthorTrust {
    #[default]
    Untrusted,
    Trusted,
}

pub(crate) fn github_author_trust(author: &str, author_is_bot: bool, association: Option<&str>) -> AuthorTrust {
    let login = author.trim().to_ascii_lowercase();
    let verified_bot = author_is_bot || login.ends_with("[bot]");
    let known_bot = verified_bot
        && matches!(
            login.as_str(),
            "coderabbitai"
                | "coderabbitai[bot]"
                | "copilot-pull-request-reviewer"
                | "copilot-pull-request-reviewer[bot]"
                | "github-actions"
                | "github-actions[bot]"
        );
    if known_bot {
        return AuthorTrust::Trusted;
    }
    match association {
        Some("OWNER" | "MEMBER" | "COLLABORATOR") => AuthorTrust::Trusted,
        _ => AuthorTrust::Untrusted,
    }
}

/// A review thread comment or PR conversation comment seen by PR Watch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PrRemark {
    pub id: String,
    pub author: String,
    pub trust: AuthorTrust,
    pub body: String,
    pub path: Option<String>,
    pub line: Option<u32>,
    pub updated_ms: u64,
}

impl PrRemark {
    /// Whether this remark comes from a trusted repository collaborator or known review bot
    /// eligible to wake a local session unattended when `auto_wake` is enabled.
    pub(crate) fn trusted_for_auto_wake(&self) -> bool {
        self.trust == AuthorTrust::Trusted
    }
}

const PR_WATCH_GRAPHQL: &str = r#"
query($owner: String!, $name: String!, $number: Int!) {
  viewer { login }
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      number url state headRefOid baseRefName mergeable reviewDecision author { login }
      baseRef {
        refUpdateRule { requiredStatusCheckContexts }
        rules(first: 100) {
          nodes { parameters { ... on RequiredStatusChecksParameters { requiredStatusChecks { context } } } }
        }
      }
      commits(last: 1) {
        nodes {
          commit {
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
      comments(last: 20) {
        nodes { id body updatedAt authorAssociation author { __typename login } }
      }
    }
  }
}
"#;

/// Fetches a batched GraphQL snapshot of PR `number` in `repo` (or `folder`'s origin when `repo`
/// is empty) for PR Watch. Works from any working directory when `repo` is supplied.
pub(crate) async fn pr_watch_snapshot_for_repo(folder: &Path, repo: &str, number: u64) -> Option<PrSnapshot> {
    let slug = if !repo.trim().is_empty() { repo.trim().to_owned() } else { repo_slug(folder)? };
    let mut told = graphql_of(folder, &slug, &with_threads(PR_WATCH_GRAPHQL, 1), number).await.ok()?;
    load_more_threads(&mut told, |after| more_threads(folder, &slug, number, after, 1)).await.ok()?;
    parse_watch_snapshot(&told)
}

pub(crate) fn parse_watch_snapshot(told: &Value) -> Option<PrSnapshot> {
    let pr = &told["data"]["repository"]["pullRequest"];
    let number = pr["number"].as_u64()?;
    let viewer = told["data"]["viewer"]["login"].as_str().unwrap_or_default().to_owned();
    let checks = graphql_checks(pr);
    let mut remarks: Vec<PrRemark> = pr["reviewThreads"]["nodes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|t| !t["isResolved"].as_bool().unwrap_or(false))
        .filter_map(|t| {
            let last = t["comments"]["nodes"].as_array()?.last()?;
            let id = last["id"].as_str().or_else(|| t["id"].as_str())?.to_owned();
            let path = t["path"].as_str().unwrap_or_default().to_owned();
            let author = last["author"]["login"].as_str().unwrap_or_default().to_owned();
            let author_is_bot = last["author"]["__typename"].as_str() == Some("Bot");
            let trust = github_author_trust(&author, author_is_bot, last["authorAssociation"].as_str());
            Some(PrRemark {
                id,
                author,
                trust,
                body: last["body"].as_str().unwrap_or_default().to_owned(),
                path: (!path.is_empty()).then_some(path),
                line: t["line"].as_u64().map(|n| n as u32),
                updated_ms: parse_iso_ms(last["updatedAt"].as_str()),
            })
        })
        .collect();
    for node in pr["comments"]["nodes"].as_array().map(Vec::as_slice).unwrap_or_default() {
        let Some(id) = node["id"].as_str().filter(|id| !id.is_empty()) else { continue };
        let author = node["author"]["login"].as_str().unwrap_or_default().to_owned();
        let author_is_bot = node["author"]["__typename"].as_str() == Some("Bot");
        let trust = github_author_trust(&author, author_is_bot, node["authorAssociation"].as_str());
        remarks.push(PrRemark {
            id: id.to_owned(),
            author,
            trust,
            body: node["body"].as_str().unwrap_or_default().to_owned(),
            path: None,
            line: None,
            updated_ms: parse_iso_ms(node["updatedAt"].as_str()),
        });
    }
    Some(PrSnapshot {
        number,
        state: pr["state"].as_str().unwrap_or("OPEN").to_uppercase(),
        url: pr["url"].as_str().unwrap_or_default().to_owned(),
        head_sha: pr["headRefOid"].as_str().unwrap_or_default().to_owned(),
        base_branch: pr["baseRefName"].as_str().unwrap_or("main").to_owned(),
        mergeable: parse_mergeability(pr["mergeable"].as_str()),
        review_decision: parse_review_decision(pr["reviewDecision"].as_str()),
        viewer,
        author: pr["author"]["login"].as_str().unwrap_or_default().to_owned(),
        checks,
        checks_unread: graphql_checks_unread(pr),
        remarks,
    })
}

#[cfg(test)]
mod tests {
    use icebow_proto::CheckRollup;
    use serde_json::json;

    use super::{super::checks::rollup_checks, *};

    #[test]
    fn pr_remark_auto_wake_fails_closed_on_missing_association_and_unverified_bot_logins() {
        assert_eq!(github_author_trust("stranger", false, None), AuthorTrust::Untrusted);
        assert_eq!(github_author_trust("coderabbitai", false, Some("NONE")), AuthorTrust::Untrusted);
        assert_eq!(github_author_trust("coderabbitai", true, Some("NONE")), AuthorTrust::Trusted);
        assert_eq!(github_author_trust("ada", false, Some("MEMBER")), AuthorTrust::Trusted);

        let default_remark = PrRemark { author: "stranger".into(), ..Default::default() };
        assert!(!default_remark.trusted_for_auto_wake());

        let trusted_remark = PrRemark { author: "ada".into(), trust: AuthorTrust::Trusted, ..Default::default() };
        assert!(trusted_remark.trusted_for_auto_wake());
    }

    #[test]
    fn graphql_watch_snapshot_parses_checks_threads_and_comments() {
        let payload = json!({
            "data": {
                "viewer": { "login": "ada" },
                "repository": {
                    "pullRequest": {
                        "number": 42,
                        "url": "https://github.com/ada/icebow/pull/42",
                        "state": "OPEN",
                        "headRefOid": "abc123456789",
                        "baseRefName": "main",
                        "mergeable": "CONFLICTING",
                        "reviewDecision": "CHANGES_REQUESTED",
                        "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "contexts": { "nodes": [
                            { "__typename": "CheckRun", "name": "test", "status": "COMPLETED", "conclusion": "FAILURE", "detailsUrl": "https://github.com/ada/icebow/actions/runs/9", "isRequired": true },
                            { "__typename": "CheckRun", "name": "deploy", "status": "WAITING", "conclusion": "ACTION_REQUIRED", "detailsUrl": "https://github.com/ada/icebow/actions/runs/10", "isRequired": false }
                        ]}}}}]},
                        "reviewThreads": { "nodes": [
                            { "id": "t1", "isResolved": false, "path": "src/lib.rs", "line": 12, "comments": { "nodes": [{ "id": "rc1", "body": "Handle empty input", "updatedAt": "2026-12-01T10:00:00Z", "author": { "login": "bob" } }] } },
                            { "id": "t2", "isResolved": true, "path": "src/lib.rs", "line": 20, "comments": { "nodes": [{ "id": "rc2", "body": "Done", "updatedAt": "2026-12-01T10:01:00Z", "author": { "login": "bob" } }] } }
                        ]},
                        "comments": { "nodes": [
                            { "id": "ic1", "body": "Looks promising", "updatedAt": "2026-12-01T10:05:00Z", "author": { "login": "carol" } }
                        ]}
                    }
                }
            }
        });
        let snap = parse_watch_snapshot(&payload).unwrap();
        assert_eq!(snap.number, 42);
        assert_eq!(snap.mergeable, Mergeability::Conflicting);
        assert_eq!(snap.review_decision, ReviewDecision::ChangesRequested);
        assert_eq!(snap.checks.len(), 2);
        assert!(snap.checks[1].awaiting_approval);
        assert_eq!(snap.remarks.len(), 2);
        assert_eq!(snap.remarks[0].path.as_deref(), Some("src/lib.rs"));
        assert_eq!(rollup_checks(&snap.checks), CheckRollup::Failed);
    }
}
