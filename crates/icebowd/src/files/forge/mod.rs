//! Pluggable code-forge abstraction (`ForgeProvider`) and built-in adapters.
//!
//! Wraps Icebow's GitHub (`gh`) implementation with zero behavior change so multi-forge adapters
//! (GitLab, Forgejo/Codeberg, Bitbucket) can plug into the same native UI, PR Watch, and
//! auto-landing lifecycle.

pub(crate) mod auth;
mod bitbucket;
mod common;
mod forgejo;
mod github;
mod gitlab;
mod glob;
pub(crate) mod pattern;
pub(crate) mod plugin;
pub(super) mod pr_detect;
mod registry;

use std::{future::Future, path::Path, pin::Pin};

use anyhow::Result;
use icebow_proto::{
    ForgeKind, ForgeRemote, ForgeRepo, GitHubKind, IssueDetail, IssueSummary, MergeMethod, OpenPull, PullDetail,
    PullFile, PullSummary, ReviewVerdict,
};

#[cfg(test)]
pub(crate) use self::bitbucket::BitbucketProvider;
pub(crate) use self::{
    auth::{ForgeConnectors, ForgeOAuthSource},
    common::urls_in,
    github::GitHubProvider,
    plugin::{ForgeBridge, ForgeCallError, PluginForgeDecl},
    registry::ForgeRegistry,
};
use crate::files::{
    BranchPr, PrLinkMeta,
    github::{MergedBranch, NewPull, OpenedPull, PrSnapshot, QuotaStatus},
};

pub(crate) type ForgeFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Invocation context for forge operations that may run from an arbitrary working directory.
///
/// `folder` may be a local git checkout OR `icebow_home` / an unrelated directory (for example,
/// PR Watch and `pull_link_meta` querying by explicit `repo`). What `host` or `repo` leaves empty,
/// providers take from `folder`'s git remote.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ForgeCtx<'a> {
    pub folder: &'a Path,
    pub repo: &'a str,
    pub host: &'a str,
}

impl<'a> ForgeCtx<'a> {
    #[cfg(test)]
    pub(crate) fn new(folder: &'a Path, repo: &'a str) -> Self {
        Self { folder, repo, host: "" }
    }

    /// Asks for the repository `folder` is a checkout of.
    pub(crate) fn of(folder: &'a Path) -> Self {
        Self { folder, repo: "", host: "" }
    }

    /// Asks for the repository at `remote`, run in `folder` whatever that has checked out.
    pub(crate) fn at(folder: &'a Path, remote: &'a ForgeRemote) -> Self {
        let host = if remote.kind.is_github() { "github.com" } else { remote.host.as_str() };
        Self { folder, repo: &remote.repo, host }
    }

    /// The repository meant, with `detected` the one `folder` is a checkout of and `kind_at` the kind
    /// of forge at a host, if it is the provider's.
    fn target(
        self,
        detected: Option<ForgeRemote>,
        kind_at: impl FnOnce(&str) -> Option<ForgeKind>,
    ) -> Option<ForgeRemote> {
        let repo = self.repo.trim();
        if !self.host.is_empty() && !repo.is_empty() {
            let kind = kind_at(self.host)?;
            return Some(ForgeRemote { kind, host: self.host.to_owned(), repo: repo.to_owned() });
        }
        let mut remote = detected.filter(|found| self.host.is_empty() || found.host == self.host)?;
        if !repo.is_empty() {
            repo.clone_into(&mut remote.repo);
        }
        Some(remote)
    }
}

/// A pull or merge request, and where it was said to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PullRef {
    pub remote: ForgeRemote,
    pub number: u64,
    pub url: String,
}

impl PullRef {
    pub(crate) fn same_as(&self, other: &PullRef) -> bool {
        self.number == other.number && same_remote(&self.remote, &other.remote)
    }
}

/// Whether both name one repository. A repository with no name yet is any one on the same forge, and
/// GitHub, which is only ever github.com, may leave its host out.
pub(crate) fn same_remote(a: &ForgeRemote, b: &ForgeRemote) -> bool {
    a.kind == b.kind
        && (a.kind.is_github() || a.host.is_empty() || b.host.is_empty() || a.host.eq_ignore_ascii_case(&b.host))
        && (a.repo.is_empty() || b.repo.is_empty() || a.repo.eq_ignore_ascii_case(&b.repo))
}

/// Code-hosting provider interface consumed by Icebow's browse UI, PR Watch, Landings, and tidy loop.
#[allow(dead_code)]
pub(crate) trait ForgeProvider: Send + Sync {
    // --- Parsing & URL extraction (sync) ---
    fn parse_repo_slug(&self, url: &str) -> Option<String>;
    fn repo_slug(&self, folder: &Path) -> Option<String>;
    fn parse_item_url(&self, url: &str) -> Option<(String, GitHubKind, u64)>;

    // --- Quota & branch / landing queries ---
    fn check_quota<'a>(&'a self, home: &'a Path, folder: &'a Path) -> ForgeFuture<'a, Option<QuotaStatus>>;
    fn branch_pr<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, Option<BranchPr>>;
    fn delete_merged_ref<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, bool>;
    fn open_pulls<'a>(&'a self, folder: &'a Path) -> ForgeFuture<'a, Vec<OpenPull>>;

    // --- Browse, detail & watch ---
    /// Up to `limit` of the repositories the connected account can reach at `ctx.host`, the most
    /// recently updated first, whose name has `query` in it.
    fn list_repos<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        query: &'a str,
        limit: usize,
    ) -> ForgeFuture<'a, Result<Vec<ForgeRepo>>>;
    fn list_pulls<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        state: &'a str,
        query: &'a str,
        limit: usize,
    ) -> ForgeFuture<'a, Result<Vec<PullSummary>>>;
    fn list_issues<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        state: &'a str,
        query: &'a str,
        limit: usize,
    ) -> ForgeFuture<'a, Result<Vec<IssueSummary>>>;
    fn pull<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        number: u64,
    ) -> ForgeFuture<'a, Result<(PullDetail, Option<MergedBranch>)>>;
    fn issue_detail<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Result<IssueDetail>>;
    fn pull_link_meta<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrLinkMeta>>;
    fn pull_files<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        expected_head: &'a str,
    ) -> ForgeFuture<'a, Result<(String, Vec<PullFile>)>>;
    fn pr_watch_snapshot<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrSnapshot>>;
    fn pr_head_sha<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<String>>;
    fn merged_branch<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<Option<MergedBranch>>>;

    // --- CI logs ---
    fn check_logs<'a>(
        &'a self,
        folder: &'a Path,
        commit: &'a str,
        check: &'a str,
        url: &'a str,
        tail_lines: Option<u32>,
    ) -> ForgeFuture<'a, Result<String>>;
    fn ci_logs<'a>(
        &'a self,
        folder: &'a Path,
        commit: &'a str,
        check: Option<&'a str>,
        tail_lines: Option<u32>,
    ) -> ForgeFuture<'a, Result<String>>;

    // --- Mutations ---
    /// Merges it only if it is still at `expected_head_sha`, and says which commit that was. `title`
    /// is that of the commit a squash or a merge makes, the code host's own when empty.
    fn merge_pr<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        expected_head_sha: &'a str,
        method: MergeMethod,
        title: &'a str,
    ) -> ForgeFuture<'a, Result<String>>;
    fn submit_review<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        verdict: ReviewVerdict,
        body: &'a str,
        expected_head_sha: Option<&'a str>,
    ) -> ForgeFuture<'a, Result<String>>;
    fn post_comment<'a>(
        &'a self,
        folder: &'a Path,
        kind: GitHubKind,
        number: u64,
        body: &'a str,
    ) -> ForgeFuture<'a, Result<()>>;
    fn delete_ref<'a>(&'a self, folder: &'a Path, id: &'a str) -> ForgeFuture<'a, Result<()>>;
    /// Whether Icebow can open a pull request itself on the forge `folder` is pushed to.
    fn opens_pulls(&self, folder: &Path) -> bool;
    fn create_pull<'a>(&'a self, folder: &'a Path, new: &'a NewPull) -> ForgeFuture<'a, Result<OpenedPull>>;
    fn revert_pr<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<u64>>;
}

/// Returns the default built-in forge provider (`GitHubProvider`).
#[cfg(test)]
pub(crate) fn default_provider() -> std::sync::Arc<dyn ForgeProvider> {
    std::sync::Arc::new(GitHubProvider)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_provider_parses_github_remotes_and_urls() {
        let forge = default_provider();
        assert_eq!(forge.parse_repo_slug("git@github.com:ada/icebow.git").as_deref(), Some("ada/icebow"));
        assert_eq!(forge.parse_repo_slug("https://gitlab.com/ada/icebow.git"), None);
        assert_eq!(
            forge.parse_item_url("https://github.com/ada/icebow/pull/42"),
            Some(("ada/icebow".to_owned(), GitHubKind::PullRequest, 42))
        );
    }
}
