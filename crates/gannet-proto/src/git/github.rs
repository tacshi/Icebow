//! GitHub pull requests, issues, session links, and PR watch state shared between host and app.

use serde::{Deserialize, Serialize};

use crate::{ProjectId, SessionId};

fn is_false(flag: &bool) -> bool {
    !*flag
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

/// Whether a GitHub item is a pull request or an issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitHubKind {
    PullRequest,
    Issue,
    #[serde(other)]
    Unknown,
}

impl GitHubKind {
    pub fn as_str(self) -> &'static str {
        match self {
            GitHubKind::PullRequest => "pull_request",
            GitHubKind::Issue => "issue",
            GitHubKind::Unknown => "unknown",
        }
    }
}

/// A GitHub pull request or issue linked to a Gannet session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubLink {
    pub kind: GitHubKind,
    pub number: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub draft: bool,
}

/// How a pull request is merged on GitHub.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeMethod {
    #[default]
    Squash,
    Merge,
    Rebase,
}

impl MergeMethod {
    pub fn label(self) -> &'static str {
        match self {
            MergeMethod::Squash => "Squash and merge",
            MergeMethod::Merge => "Merge commit",
            MergeMethod::Rebase => "Rebase and merge",
        }
    }

    pub fn gh_flag(self) -> &'static str {
        match self {
            MergeMethod::Squash => "--squash",
            MergeMethod::Merge => "--merge",
            MergeMethod::Rebase => "--rebase",
        }
    }
}

/// Review verdict submitted on a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewVerdict {
    Comment,
    Approve,
    RequestChanges,
}

impl ReviewVerdict {
    pub fn gh_flag(self) -> &'static str {
        match self {
            ReviewVerdict::Comment => "--comment",
            ReviewVerdict::Approve => "--approve",
            ReviewVerdict::RequestChanges => "--request-changes",
        }
    }
}

/// Summary rollup of a pull request's checks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckRollup {
    #[default]
    None,
    Pending,
    Passed,
    Failed,
    AwaitingApproval,
    #[serde(other)]
    Unknown,
}

/// Whether a pull request merges cleanly into its base branch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mergeability {
    Mergeable,
    Conflicting,
    #[default]
    #[serde(other)]
    Unknown,
}

/// Overall review decision on a pull request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    #[default]
    None,
    Approved,
    ChangesRequested,
    ReviewRequired,
    #[serde(other)]
    Unknown,
}

/// Compact summary of a pull request for browsing in a project's GitHub view.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullSummary {
    pub number: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub author: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub draft: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fork: bool,
    #[serde(default)]
    pub head_branch: String,
    #[serde(default)]
    pub base_branch: String,
    #[serde(default)]
    pub head_sha: String,
    #[serde(default)]
    pub mergeable: Mergeability,
    #[serde(default)]
    pub review_decision: ReviewDecision,
    #[serde(default)]
    pub checks: CheckRollup,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub comment_count: u32,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked_sessions: Vec<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_head_sha: Option<String>,
    /// The host's project it is in, so a list across all of them knows where each one is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
}

/// Compact summary of an issue for browsing in a project's GitHub view.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueSummary {
    pub number: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub author: String,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub comment_count: u32,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked_sessions: Vec<SessionId>,
    /// The host's project it is in, so a list across all of them knows where each one is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
}

/// One CI check run or commit status on a pull request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckItem {
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub conclusion: String,
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub awaiting_approval: bool,
}

/// An inline review thread on a pull request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewThread {
    pub id: String,
    #[serde(default)]
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub body: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub resolved: bool,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub updated_ms: u64,
    /// Full chronological comments in this thread; empty when sent by an older daemon, in which
    /// case `(author, body, updated_ms)` holds the latest comment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<GitHubComment>,
}

impl ReviewThread {
    /// Returns the chronological comments in this thread, falling back to the single latest
    /// comment when sent by an older daemon that did not populate [`Self::comments`].
    pub fn entries(&self) -> Vec<GitHubComment> {
        if !self.comments.is_empty() {
            return self.comments.clone();
        }
        if self.body.is_empty() && self.author.is_empty() {
            return Vec::new();
        }
        vec![GitHubComment {
            id: self.id.clone(),
            author: self.author.clone(),
            body: self.body.clone(),
            updated_ms: self.updated_ms,
        }]
    }
}

/// A conversation comment on an issue or pull request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubComment {
    pub id: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub body: String,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub updated_ms: u64,
}

/// What is left of a merged pull request's branch, on GitHub and in the repository on the host.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchLeft {
    /// Still on GitHub or here, holding nothing the merged pull request lacks: it can be deleted.
    Deletable,
    /// Gone from GitHub and from here.
    Deleted,
    /// Not for the GitHub view to delete: the pull request is not merged, the branch is in a fork
    /// or protected, or the copy here holds work the pull request lacks or is checked out.
    #[default]
    #[serde(other)]
    Kept,
}

impl BranchLeft {
    fn is_kept(&self) -> bool {
        *self == BranchLeft::Kept
    }
}

/// Full details of a pull request shown in-app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullDetail {
    pub summary: PullSummary,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub additions: u32,
    #[serde(default)]
    pub deletions: u32,
    #[serde(default)]
    pub changed_files: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<ReviewThread>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<GitHubComment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_merge_methods: Vec<MergeMethod>,
    #[serde(default, skip_serializing_if = "BranchLeft::is_kept")]
    pub branch: BranchLeft,
}

/// Full details of an issue shown in-app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueDetail {
    pub summary: IssueSummary,
    #[serde(default)]
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<GitHubComment>,
}

/// One changed file in a pull request, with its diff stats and unified patch when available.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    #[serde(default)]
    pub additions: u32,
    #[serde(default)]
    pub deletions: u32,
    /// Unified diff patch ready for rendering; empty for binary or oversized files omitted by GitHub.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub patch: String,
}

/// Response from `github.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubList {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pulls: Vec<PullSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<IssueSummary>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub rate_limited: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_minutes: Option<u64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl GitHubList {
    /// Takes in what GitHub told of one of its pull requests or issues since it was listed.
    pub fn freshen(&mut self, detail: &GitHubDetail) {
        // A summary without its repository is matched by its number alone.
        let same = |repo: &str, number: u64, of: &str, at: u64| {
            number == at && (repo.is_empty() || of.is_empty() || repo == of)
        };
        match detail {
            GitHubDetail::Pull(pull) => {
                let fresh = &pull.summary;
                let listed = self.pulls.iter_mut().find(|p| same(&p.repo, p.number, &fresh.repo, fresh.number));
                if let Some(listed) = listed {
                    let project = listed.project.take();
                    *listed = fresh.clone();
                    listed.project = project;
                }
            }
            GitHubDetail::Issue(issue) => {
                let fresh = &issue.summary;
                let listed = self.issues.iter_mut().find(|i| same(&i.repo, i.number, &fresh.repo, fresh.number));
                if let Some(listed) = listed {
                    let project = listed.project.take();
                    *listed = fresh.clone();
                    listed.project = project;
                }
            }
        }
    }
}

/// Response from `github.detail`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitHubDetail {
    Pull(Box<PullDetail>),
    Issue(Box<IssueDetail>),
}

/// One-tap offer surfaced on a session by PR Watch when `auto_wake` is off (or always for merge).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PrOffer {
    FixCi {
        #[serde(default)]
        failed: Vec<String>,
        #[serde(default)]
        url: String,
    },
    ResolveConflicts {
        #[serde(default)]
        base: String,
    },
    AddressComments {
        count: u32,
        #[serde(default)]
        preview: String,
    },
    ChecksAwaitingApproval {
        #[serde(default)]
        checks: Vec<String>,
        #[serde(default)]
        url: String,
    },
    ReadyToMerge {
        pr: u64,
        #[serde(default)]
        head_sha: String,
    },
    #[serde(other)]
    Unknown,
}

/// Rich PR watch state kept on a session alongside `ci`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrWatchState {
    pub number: u64,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub head_sha: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_wake: bool,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub wake_count: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub wake_limit: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub conflicts: bool,
    #[serde(default)]
    pub mergeable: Mergeability,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub unaddressed_comments: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub awaiting_approval: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ready_to_merge: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_offer: Option<PrOffer>,
}

/// Outward or irreversible GitHub mutation gated behind a native Gannet confirmation card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum GitHubApproval {
    Merge {
        number: u64,
        expected_head_sha: String,
        #[serde(default)]
        method: MergeMethod,
        #[serde(default)]
        summary: String,
    },
    Review {
        number: u64,
        expected_head_sha: String,
        verdict: ReviewVerdict,
        #[serde(default)]
        body: String,
        #[serde(default)]
        summary: String,
    },
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_list_takes_in_what_github_told_of_one_of_its_pull_requests_since() {
        let listed = |number, repo: &str| PullSummary {
            number,
            repo: repo.into(),
            state: "open".into(),
            mergeable: Mergeability::Conflicting,
            checks: CheckRollup::Failed,
            ..PullSummary::default()
        };
        let mut list =
            GitHubList { pulls: vec![listed(7, "ada/tides"), listed(12, "ada/tides")], ..GitHubList::default() };
        let merged = PullSummary {
            state: "merged".into(),
            mergeable: Mergeability::Mergeable,
            checks: CheckRollup::Passed,
            ..listed(12, "ada/tides")
        };
        list.freshen(&GitHubDetail::Pull(Box::new(PullDetail { summary: merged.clone(), ..PullDetail::default() })));
        assert_eq!(list.pulls[1], merged);
        assert_eq!(list.pulls[0], listed(7, "ada/tides"), "the others are as they were");

        let elsewhere = PullSummary { state: "closed".into(), ..listed(7, "bob/tides") };
        list.freshen(&GitHubDetail::Pull(Box::new(PullDetail { summary: elsewhere, ..PullDetail::default() })));
        assert_eq!(list.pulls[0].state, "open", "#7 of another repository is not this one");
    }

    #[test]
    fn github_links_and_offers_round_trip_and_tolerate_future_variants() {
        let link = GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 42,
            title: "Add GitHub browser".into(),
            url: "https://github.com/ada/gannet/pull/42".into(),
            state: "open".into(),
            repo: "ada/gannet".into(),
            head_sha: Some("abc1234".into()),
            draft: false,
        };
        let wire = serde_json::to_value(&link).unwrap();
        assert_eq!(wire["kind"], "pull_request");
        assert!(wire.get("draft").is_none());
        assert_eq!(serde_json::from_value::<GitHubLink>(wire).unwrap(), link);

        let offer = PrOffer::ReadyToMerge { pr: 42, head_sha: "abc1234".into() };
        let wire = serde_json::to_value(&offer).unwrap();
        assert_eq!(wire, json!({ "kind": "ready_to_merge", "pr": 42, "head_sha": "abc1234" }));
        assert_eq!(serde_json::from_value::<PrOffer>(wire).unwrap(), offer);

        let future = json!({ "kind": "merge_queue_stalled", "pr": 42 });
        assert_eq!(serde_json::from_value::<PrOffer>(future).unwrap(), PrOffer::Unknown);
    }

    #[test]
    fn approval_actions_serialize_with_expected_head_sha() {
        let merge = GitHubApproval::Merge {
            number: 12,
            expected_head_sha: "deadbeef".into(),
            method: MergeMethod::Squash,
            summary: "All checks green".into(),
        };
        let wire = serde_json::to_value(&merge).unwrap();
        assert_eq!(wire["action"], "merge");
        assert_eq!(wire["expected_head_sha"], "deadbeef");
        assert_eq!(serde_json::from_value::<GitHubApproval>(wire).unwrap(), merge);
    }

    #[test]
    fn review_thread_entries_returns_full_thread_or_falls_back_to_latest() {
        let legacy = ReviewThread {
            id: "rc1".into(),
            path: "src/lib.rs".into(),
            line: Some(12),
            author: "ada".into(),
            body: "Nit: rename".into(),
            resolved: false,
            updated_ms: 1000,
            comments: Vec::new(),
        };
        assert_eq!(legacy.entries().len(), 1);
        assert_eq!(legacy.entries()[0].body, "Nit: rename");

        let full = ReviewThread {
            comments: vec![
                GitHubComment { id: "rc1".into(), author: "ada".into(), body: "First".into(), updated_ms: 1000 },
                GitHubComment { id: "rc2".into(), author: "bob".into(), body: "Fixed".into(), updated_ms: 2000 },
            ],
            ..legacy
        };
        assert_eq!(full.entries().len(), 2);
        assert_eq!(full.entries()[0].body, "First");
        assert_eq!(full.entries()[1].body, "Fixed");
    }
}
