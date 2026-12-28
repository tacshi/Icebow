//! Built-in GitHub `ForgeProvider` backed by `files::github` (`gh` CLI / GraphQL).

use std::path::Path;

use anyhow::Result;
use icebow_proto::{
    ForgeRepo, GitHubKind, IssueDetail, IssueSummary, MergeMethod, OpenPull, PullDetail, PullFile, PullSummary,
    ReviewVerdict,
};

use super::{
    ForgeCtx, ForgeFuture, ForgeProvider, NewPull, OpenedPull,
    common::{first_matching, repo_named},
};
use crate::files::{
    self, BranchPr, PrLinkMeta,
    github::{self, MergedBranch, PrSnapshot, QuotaStatus},
};

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct GitHubProvider;

impl ForgeProvider for GitHubProvider {
    fn parse_repo_slug(&self, url: &str) -> Option<String> {
        github::parse_github_slug(url)
    }

    fn repo_slug(&self, folder: &Path) -> Option<String> {
        files::repo_slug(folder)
    }

    fn parse_item_url(&self, url: &str) -> Option<(String, GitHubKind, u64)> {
        github::parse_github_item_url(url)
    }

    fn check_quota<'a>(&'a self, home: &'a Path, folder: &'a Path) -> ForgeFuture<'a, Option<QuotaStatus>> {
        Box::pin(github::check_quota(home, folder))
    }

    fn branch_pr<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, Option<BranchPr>> {
        Box::pin(BranchPr::of(folder, branch))
    }

    fn delete_merged_ref<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, bool> {
        Box::pin(BranchPr::delete_merged_ref(folder, branch))
    }

    fn open_pulls<'a>(&'a self, folder: &'a Path) -> ForgeFuture<'a, Vec<OpenPull>> {
        Box::pin(github::open_pulls(folder))
    }

    fn list_repos<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        query: &'a str,
        limit: usize,
    ) -> ForgeFuture<'a, Result<Vec<ForgeRepo>>> {
        Box::pin(first_matching(
            limit,
            move |repo| repo_named(repo, query),
            move |page| github::repos_page(ctx.folder, page),
        ))
    }

    fn list_pulls<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        state: &'a str,
        query: &'a str,
        limit: usize,
    ) -> ForgeFuture<'a, Result<Vec<PullSummary>>> {
        Box::pin(github::list_pulls(ctx.folder, ctx.repo, state, query, limit))
    }

    fn list_issues<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        state: &'a str,
        query: &'a str,
        limit: usize,
    ) -> ForgeFuture<'a, Result<Vec<IssueSummary>>> {
        Box::pin(github::list_issues(ctx.folder, ctx.repo, state, query, limit))
    }

    fn pull<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        number: u64,
    ) -> ForgeFuture<'a, Result<(PullDetail, Option<MergedBranch>)>> {
        Box::pin(github::pull(ctx.folder, ctx.repo, number))
    }

    fn issue_detail<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Result<IssueDetail>> {
        Box::pin(github::issue_detail(ctx.folder, ctx.repo, number))
    }

    fn pull_link_meta<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrLinkMeta>> {
        Box::pin(github::pull_link_meta(ctx.folder, ctx.repo, number))
    }

    fn pull_files<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        expected_head: &'a str,
    ) -> ForgeFuture<'a, Result<(String, Vec<PullFile>)>> {
        Box::pin(github::pull_files(folder, number, expected_head))
    }

    fn pr_watch_snapshot<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrSnapshot>> {
        Box::pin(github::pr_watch_snapshot_for_repo(ctx.folder, ctx.repo, number))
    }

    fn pr_head_sha<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<String>> {
        Box::pin(github::pr_head_sha(folder, number))
    }

    fn merged_branch<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<Option<MergedBranch>>> {
        Box::pin(github::merged_branch(folder, number))
    }

    fn check_logs<'a>(
        &'a self,
        folder: &'a Path,
        commit: &'a str,
        check: &'a str,
        url: &'a str,
        tail_lines: Option<u32>,
    ) -> ForgeFuture<'a, Result<String>> {
        Box::pin(github::check_logs(folder, commit, check, url, tail_lines))
    }

    fn ci_logs<'a>(
        &'a self,
        folder: &'a Path,
        commit: &'a str,
        check: Option<&'a str>,
        tail_lines: Option<u32>,
    ) -> ForgeFuture<'a, Result<String>> {
        Box::pin(github::ci_logs(folder, commit, check, tail_lines))
    }

    fn merge_pr<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        expected_head_sha: &'a str,
        method: MergeMethod,
        title: &'a str,
    ) -> ForgeFuture<'a, Result<String>> {
        Box::pin(github::merge_pr(folder, number, expected_head_sha, method, title))
    }

    fn submit_review<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        verdict: ReviewVerdict,
        body: &'a str,
        expected_head_sha: Option<&'a str>,
    ) -> ForgeFuture<'a, Result<String>> {
        Box::pin(github::submit_review(folder, number, verdict, body, expected_head_sha))
    }

    fn post_comment<'a>(
        &'a self,
        folder: &'a Path,
        kind: GitHubKind,
        number: u64,
        body: &'a str,
    ) -> ForgeFuture<'a, Result<()>> {
        Box::pin(github::post_comment(folder, kind, number, body))
    }

    fn delete_ref<'a>(&'a self, folder: &'a Path, id: &'a str) -> ForgeFuture<'a, Result<()>> {
        Box::pin(github::delete_ref(folder, id))
    }

    fn opens_pulls(&self, _folder: &Path) -> bool {
        true
    }

    fn create_pull<'a>(&'a self, folder: &'a Path, new: &'a NewPull) -> ForgeFuture<'a, Result<OpenedPull>> {
        Box::pin(github::create_pull(folder, new))
    }

    fn revert_pr<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<u64>> {
        Box::pin(github::revert_pr(folder, number))
    }
}
