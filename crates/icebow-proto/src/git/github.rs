//! GitHub pull requests, issues, session links, and PR watch state shared between host and app.

use std::collections::BTreeMap;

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

/// Code-hosting forge behind a project repository, pull/merge request, or issue.
///
/// Explicit serde renames are required so `GitHub` and `GitLab` serialize as `"github"` /
/// `"gitlab"` (matching SQLite rows and wire values) rather than `"git_hub"` / `"git_lab"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ForgeKind {
    #[default]
    #[serde(rename = "github")]
    GitHub,
    #[serde(rename = "gitlab")]
    GitLab,
    #[serde(rename = "bitbucket")]
    Bitbucket,
    #[serde(rename = "gitea")]
    Gitea,
    #[serde(rename = "codeberg")]
    Codeberg,
    #[serde(rename = "plugin")]
    Plugin,
    #[serde(other)]
    #[serde(rename = "unknown")]
    Unknown,
}

impl ForgeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ForgeKind::GitHub => "github",
            ForgeKind::GitLab => "gitlab",
            ForgeKind::Bitbucket => "bitbucket",
            ForgeKind::Gitea => "gitea",
            ForgeKind::Codeberg => "codeberg",
            ForgeKind::Plugin => "plugin",
            ForgeKind::Unknown => "unknown",
        }
    }

    pub fn from_db(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "github" => ForgeKind::GitHub,
            "gitlab" => ForgeKind::GitLab,
            "bitbucket" => ForgeKind::Bitbucket,
            "gitea" | "forgejo" => ForgeKind::Gitea,
            "codeberg" => ForgeKind::Codeberg,
            "plugin" => ForgeKind::Plugin,
            _ => ForgeKind::Unknown,
        }
    }

    pub fn is_github(&self) -> bool {
        *self == ForgeKind::GitHub
    }

    pub fn display_name(self) -> &'static str {
        match self {
            ForgeKind::GitHub => "GitHub",
            ForgeKind::GitLab => "GitLab",
            ForgeKind::Bitbucket => "Bitbucket",
            ForgeKind::Gitea => "Gitea",
            ForgeKind::Codeberg => "Codeberg",
            ForgeKind::Plugin | ForgeKind::Unknown => "Forge",
        }
    }

    pub fn pr_term(self) -> &'static str {
        match self {
            ForgeKind::GitLab => "MR",
            _ => "PR",
        }
    }
}

/// Normalized forge remote identity for a repository (supports nested groups and self-hosted domains).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ForgeRemote {
    #[serde(default, skip_serializing_if = "ForgeKind::is_github")]
    pub kind: ForgeKind,
    /// Lowercase hostname without scheme, e.g. `"github.com"`, `"codeberg.org"`, `"git.corp.internal"`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
    /// Forge-native repository path, e.g. `"owner/repo"` or `"group/subgroup/repo"`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
}

/// Feature flags advertised by a forge adapter so the native UI only renders supported actions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeCapabilities {
    /// Always set by current adapters (including plugin forges) so an adapter with all optional
    /// flags off is distinguished from an older host that omitted `capabilities` altogether.
    #[serde(default, skip_serializing_if = "is_false")]
    pub declared: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub drafts: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub review_threads: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub check_logs: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub awaiting_approval_checks: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub revert_pr: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub delete_remote_branch: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub expected_head_sha_merge: bool,
}

impl ForgeCapabilities {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn github() -> Self {
        Self {
            declared: true,
            drafts: true,
            review_threads: true,
            check_logs: true,
            awaiting_approval_checks: true,
            revert_pr: true,
            delete_remote_branch: true,
            expected_head_sha_merge: true,
        }
    }

    pub fn gitlab() -> Self {
        Self {
            declared: true,
            drafts: true,
            review_threads: true,
            check_logs: true,
            awaiting_approval_checks: false,
            revert_pr: false,
            delete_remote_branch: true,
            expected_head_sha_merge: true,
        }
    }

    pub fn forgejo() -> Self {
        Self {
            declared: true,
            drafts: true,
            review_threads: true,
            check_logs: false,
            awaiting_approval_checks: false,
            revert_pr: false,
            delete_remote_branch: true,
            expected_head_sha_merge: true,
        }
    }

    pub fn bitbucket() -> Self {
        Self {
            declared: true,
            drafts: true,
            review_threads: true,
            check_logs: false,
            awaiting_approval_checks: false,
            revert_pr: false,
            delete_remote_branch: true,
            expected_head_sha_merge: false,
        }
    }
}

/// Write-only status of a configured forge host/token on the host (tokens never cross `icebow/2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeConnectionSummary {
    pub kind: ForgeKind,
    pub host: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub configured: bool,
    /// Verified username or account label (e.g. `alice`), if known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub account: String,
    /// Local secret version stored in this host's vault (`0` when no token is stored locally).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub secret_version: u64,
}

/// Result of probing a locally installed forge CLI (`gh`, `glab`) on a host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeCliStatus {
    pub kind: ForgeKind,
    pub host: String,
    /// CLI executable name (`"gh"`, `"glab"`).
    pub cli: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub installed: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub authenticated: bool,
    /// The CLI answered that no account is signed in (or its token was refused), as opposed to a
    /// check that could not finish, such as one cut off by a slow or missing network.
    #[serde(default, skip_serializing_if = "is_false")]
    pub signed_out: bool,
    /// Who is signed in; when the check could not finish, who was when it last did, if known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub account: String,
}

impl ForgeCliStatus {
    /// Whether an account is signed in, or `None` when the check could not finish. That is no sign
    /// of being signed out, so nothing already connected should be hidden or forgotten for it.
    pub fn signed_in(&self) -> Option<bool> {
        if self.authenticated {
            Some(true)
        } else if !self.installed || self.signed_out {
            Some(false)
        } else {
            None
        }
    }
}

/// Whether a forge item is a pull/merge request or an issue.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitHubKind {
    #[default]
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

/// A forge pull/merge request or issue linked to an Icebow session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubLink {
    #[serde(default, skip_serializing_if = "ForgeKind::is_github")]
    pub forge: ForgeKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub forge_host: String,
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
}

/// Review verdict submitted on a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewVerdict {
    Comment,
    Approve,
    RequestChanges,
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

/// Compact summary of a pull/merge request for browsing in a project's Forge view.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullSummary {
    #[serde(default, skip_serializing_if = "ForgeKind::is_github")]
    pub forge: ForgeKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub forge_host: String,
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

/// Compact summary of an issue for browsing in a project's Forge view.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueSummary {
    #[serde(default, skip_serializing_if = "ForgeKind::is_github")]
    pub forge: ForgeKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub forge_host: String,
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
    /// Whether `checks` is empty only because none has started yet: a code host lists the checks of
    /// new commits some seconds after it has the commits.
    #[serde(default, skip_serializing_if = "is_false")]
    pub checks_to_come: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<ReviewThread>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<GitHubComment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_merge_methods: Vec<MergeMethod>,
    #[serde(default, skip_serializing_if = "BranchLeft::is_kept")]
    pub branch: BranchLeft,
    #[serde(default, skip_serializing_if = "ForgeCapabilities::is_empty")]
    pub capabilities: ForgeCapabilities,
    /// Where the host serves the pictures the texts show that GitHub gives only to who is signed in,
    /// by the address each is written with.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pictures: BTreeMap<String, String>,
}

/// Full details of an issue shown in-app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueDetail {
    pub summary: IssueSummary,
    #[serde(default)]
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<GitHubComment>,
    /// Where the host serves the pictures the texts show that GitHub gives only to who is signed in,
    /// by the address each is written with.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pictures: BTreeMap<String, String>,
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

impl GitHubDetail {
    /// Where the host serves the pictures its texts show, by the address each is written with.
    pub fn pictures_mut(&mut self) -> &mut BTreeMap<String, String> {
        match self {
            Self::Pull(pull) => &mut pull.pictures,
            Self::Issue(issue) => &mut issue.pictures,
        }
    }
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

/// A merge the person agreed to while checks still ran: once they pass, the host merges the pull
/// request, and only at the commit agreed to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoMerge {
    pub head_sha: String,
    #[serde(default)]
    pub method: MergeMethod,
}

/// Why an [`AutoMerge`] was given up with nothing merged. Only the person sets another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AutoMergeStop {
    ChecksFailed {
        #[serde(default)]
        checks: Vec<String>,
    },
    NewCommit {
        #[serde(default)]
        head_sha: String,
    },
    ChangesRequested,
    Conflicts {
        #[serde(default)]
        base: String,
    },
    /// The code host would not merge it, in its words.
    Refused {
        #[serde(default)]
        why: String,
    },
    #[serde(other)]
    Unknown,
}

/// Rich PR watch state kept on a session alongside `ci`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrWatchState {
    #[serde(default, skip_serializing_if = "ForgeKind::is_github")]
    pub forge: ForgeKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub forge_host: String,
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
    /// Set while the pull request waits to merge by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_merge: Option<AutoMerge>,
    /// Why the last one was given up, until the pull request moves on or another is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_merge_stopped: Option<AutoMergeStop>,
}

/// Outward or irreversible GitHub mutation gated behind a native Icebow confirmation card.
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
            url: "https://github.com/ada/icebow/pull/42".into(),
            state: "open".into(),
            repo: "ada/icebow".into(),
            head_sha: Some("abc1234".into()),
            draft: false,
            ..GitHubLink::default()
        };
        let wire = serde_json::to_value(&link).unwrap();
        assert_eq!(wire["kind"], "pull_request");
        assert!(wire.get("draft").is_none());
        assert!(wire.get("forge").is_none(), "default GitHub forge is omitted on the wire for compat");
        assert_eq!(serde_json::from_value::<GitHubLink>(wire).unwrap(), link);

        // Legacy link without `forge`/`forge_host` deserializes as GitHub.
        let legacy: GitHubLink = serde_json::from_value(json!({
            "kind": "pull_request",
            "number": 9,
            "repo": "ada/icebow"
        }))
        .unwrap();
        assert_eq!(legacy.forge, ForgeKind::GitHub);
        assert!(legacy.forge_host.is_empty());

        // Explicit ForgeKind wire names avoid snake_case bugs (`git_hub` / `git_lab`).
        assert_eq!(serde_json::to_value(ForgeKind::GitHub).unwrap(), json!("github"));
        assert_eq!(serde_json::to_value(ForgeKind::GitLab).unwrap(), json!("gitlab"));
        assert_eq!(serde_json::to_value(ForgeKind::Bitbucket).unwrap(), json!("bitbucket"));
        assert_eq!(serde_json::to_value(ForgeKind::Gitea).unwrap(), json!("gitea"));
        assert_eq!(serde_json::to_value(ForgeKind::Codeberg).unwrap(), json!("codeberg"));
        assert_eq!(serde_json::to_value(ForgeKind::Plugin).unwrap(), json!("plugin"));
        assert_eq!(serde_json::from_value::<ForgeKind>(json!("github")).unwrap(), ForgeKind::GitHub);
        assert_eq!(serde_json::from_value::<ForgeKind>(json!("gitlab")).unwrap(), ForgeKind::GitLab);
        assert_eq!(serde_json::from_value::<ForgeKind>(json!("plugin")).unwrap(), ForgeKind::Plugin);
        assert_eq!(ForgeKind::from_db("plugin"), ForgeKind::Plugin);
        assert_eq!(serde_json::from_value::<ForgeKind>(json!("future_forge")).unwrap(), ForgeKind::Unknown);
        assert!(ForgeCapabilities::default().is_empty());
        assert!(!(ForgeCapabilities { declared: true, ..ForgeCapabilities::default() }).is_empty());
        assert_eq!(ForgeKind::GitLab.pr_term(), "MR");
        assert_eq!(ForgeKind::Codeberg.pr_term(), "PR");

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
