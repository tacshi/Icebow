//! Pluggable code-forge abstraction (`ForgeProvider`) and built-in adapters.
//!
//! Wraps Icebow's GitHub (`gh`) implementation with zero behavior change so multi-forge adapters
//! (GitLab, Forgejo/Codeberg, Bitbucket) can plug into the same native UI, PR Watch, and
//! auto-landing lifecycle.

pub(crate) mod auth;
mod bitbucket;
mod forgejo;
mod github;
mod gitlab;
mod registry;

use std::{future::Future, path::Path, pin::Pin};

use anyhow::Result;
use icebow_proto::{
    GitHubKind, IssueDetail, IssueSummary, MergeMethod, OpenPull, PullDetail, PullFile, PullSummary, ReviewVerdict,
};

pub(crate) use self::{auth::ForgeConnections, github::GitHubProvider, registry::ForgeRegistry};
use crate::files::{
    BranchPr, PrLinkMeta,
    github::{MergedBranch, PrSnapshot, QuotaStatus},
};

pub(crate) type ForgeFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Invocation context for forge operations that may run from an arbitrary working directory.
///
/// `folder` may be a local git checkout OR `icebow_home` / an unrelated directory (for example,
/// PR Watch and `pull_link_meta` querying by explicit `repo`). When `repo` is empty, providers
/// derive the repository slug from `folder`'s git remote.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ForgeCtx<'a> {
    pub folder: &'a Path,
    pub repo: &'a str,
}

impl<'a> ForgeCtx<'a> {
    pub(crate) fn new(folder: &'a Path, repo: &'a str) -> Self {
        Self { folder, repo }
    }
}

/// Code-hosting provider interface consumed by Icebow's browse UI, PR Watch, Landings, and tidy loop.
#[allow(dead_code)]
pub(crate) trait ForgeProvider: Send + Sync {
    // --- Parsing & URL extraction (sync) ---
    fn parse_repo_slug(&self, url: &str) -> Option<String>;
    fn repo_slug(&self, folder: &Path) -> Option<String>;
    fn parse_item_url(&self, url: &str) -> Option<(String, GitHubKind, u64)>;
    fn extract_pull_urls(&self, text: &str) -> Vec<(String, u64)>;

    // --- Quota & branch / landing queries ---
    fn check_quota<'a>(&'a self, home: &'a Path, folder: &'a Path) -> ForgeFuture<'a, Option<QuotaStatus>>;
    fn branch_pr<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, Option<BranchPr>>;
    fn delete_merged_ref<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, bool>;
    fn open_pulls<'a>(&'a self, folder: &'a Path) -> ForgeFuture<'a, Vec<OpenPull>>;

    // --- Browse, detail & watch ---
    fn list_pulls<'a>(
        &'a self,
        folder: &'a Path,
        state: &'a str,
        query: &'a str,
    ) -> ForgeFuture<'a, Result<Vec<PullSummary>>>;
    fn list_issues<'a>(
        &'a self,
        folder: &'a Path,
        state: &'a str,
        query: &'a str,
    ) -> ForgeFuture<'a, Result<Vec<IssueSummary>>>;
    fn pull<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<(PullDetail, Option<MergedBranch>)>>;
    fn issue_detail<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<IssueDetail>>;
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
    fn merge_pr<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        expected_head_sha: &'a str,
        method: MergeMethod,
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
        assert_eq!(
            forge.extract_pull_urls("Opened https://github.com/ada/icebow/pull/7."),
            vec![("ada/icebow".to_owned(), 7)]
        );
    }
}
