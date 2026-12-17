//! Multi-forge dispatch router (`ForgeRegistry`) implementing [`ForgeProvider`].
//!
//! Routes every forge operation to the right built-in adapter (`GitHubProvider`, `GitLabProvider`,
//! `ForgejoProvider` for Codeberg/Gitea, and `BitbucketProvider`) based on the folder's `origin`
//! remote URL, explicit item URL, or configured custom hosts in [`ForgeConnections`].

use std::{path::Path, sync::Arc};

use anyhow::Result;
use icebow_proto::{
    ForgeKind, ForgeRemote, GitHubKind, IssueDetail, IssueSummary, MergeMethod, OpenPull, PullDetail, PullFile,
    PullSummary, ReviewVerdict,
};

use super::{
    ForgeCtx, ForgeFuture, ForgeProvider, GitHubProvider, auth::ForgeConnections, bitbucket::BitbucketProvider,
    forgejo::ForgejoProvider, gitlab::GitLabProvider,
};
use crate::files::{
    self, BranchPr, PrLinkMeta,
    github::{MergedBranch, PrSnapshot, QuotaStatus},
};

pub(crate) struct ForgeRegistry {
    connections: Arc<ForgeConnections>,
    github: GitHubProvider,
    gitlab: GitLabProvider,
    forgejo: ForgejoProvider,
    bitbucket: BitbucketProvider,
}

impl ForgeRegistry {
    pub(crate) fn new(connections: Arc<ForgeConnections>) -> Arc<Self> {
        let gitlab = GitLabProvider::new(connections.clone());
        let forgejo = ForgejoProvider::new(connections.clone());
        let bitbucket = BitbucketProvider::new(connections.clone());
        Arc::new(Self { connections, github: GitHubProvider, gitlab, forgejo, bitbucket })
    }

    pub(crate) fn connections(&self) -> &Arc<ForgeConnections> {
        &self.connections
    }

    /// Detects the [`ForgeRemote`] of `folder`'s `origin` remote across all supported forges.
    pub(crate) fn detect_remote(&self, folder: &Path) -> Option<ForgeRemote> {
        let origin = files::git_output(folder, &["remote", "get-url", "origin"])?;
        self.parse_remote_url(&origin)
    }

    /// Parses a git remote URL into a [`ForgeRemote`] across all registered forges.
    pub(crate) fn parse_remote_url(&self, url: &str) -> Option<ForgeRemote> {
        if let Some(repo) = self.github.parse_repo_slug(url) {
            return Some(ForgeRemote { kind: ForgeKind::GitHub, host: "github.com".to_owned(), repo });
        }
        if let Some(remote) = self.gitlab.parse_remote(url) {
            return Some(remote);
        }
        if let Some(remote) = self.forgejo.parse_remote(url) {
            return Some(remote);
        }
        if let Some(remote) = self.bitbucket.parse_remote(url) {
            return Some(remote);
        }
        None
    }

    /// Parses a pull/merge request or issue URL across all registered forges.
    pub(crate) fn parse_item_url_remote(&self, url: &str) -> Option<(ForgeRemote, GitHubKind, u64)> {
        if let Some((repo, kind, number)) = self.github.parse_item_url(url) {
            return Some((ForgeRemote { kind: ForgeKind::GitHub, host: "github.com".to_owned(), repo }, kind, number));
        }
        if let Some(parsed) = self.gitlab.parse_item_url_remote(url) {
            return Some(parsed);
        }
        if let Some(parsed) = self.forgejo.parse_item_url_remote(url) {
            return Some(parsed);
        }
        if let Some(parsed) = self.bitbucket.parse_item_url_remote(url) {
            return Some(parsed);
        }
        None
    }

    fn provider_for_folder(&self, folder: &Path) -> &dyn ForgeProvider {
        if self.gitlab.detect_remote(folder).is_some() {
            &self.gitlab
        } else if self.forgejo.detect_remote(folder).is_some() {
            &self.forgejo
        } else if self.bitbucket.detect_remote(folder).is_some() {
            &self.bitbucket
        } else {
            &self.github
        }
    }

    fn provider_for_ctx(&self, ctx: ForgeCtx<'_>) -> &dyn ForgeProvider {
        if self.gitlab.detect_remote(ctx.folder).is_some() {
            return &self.gitlab;
        }
        if self.forgejo.detect_remote(ctx.folder).is_some() {
            return &self.forgejo;
        }
        if self.bitbucket.detect_remote(ctx.folder).is_some() {
            return &self.bitbucket;
        }
        if self.github.repo_slug(ctx.folder).is_some() {
            return &self.github;
        }
        // Nested group slugs (`org/sub/repo`) are GitLab-specific.
        if ctx.repo.matches('/').count() >= 2 {
            return &self.gitlab;
        }
        &self.github
    }
}

impl ForgeProvider for ForgeRegistry {
    fn parse_repo_slug(&self, url: &str) -> Option<String> {
        self.parse_remote_url(url).map(|r| r.repo)
    }

    fn repo_slug(&self, folder: &Path) -> Option<String> {
        self.detect_remote(folder).map(|r| r.repo)
    }

    fn parse_item_url(&self, url: &str) -> Option<(String, GitHubKind, u64)> {
        self.parse_item_url_remote(url).map(|(r, kind, num)| (r.repo, kind, num))
    }

    fn extract_pull_urls(&self, text: &str) -> Vec<(String, u64)> {
        let mut found = self.github.extract_pull_urls(text);
        for extra in [
            self.gitlab.extract_pull_urls(text),
            self.forgejo.extract_pull_urls(text),
            self.bitbucket.extract_pull_urls(text),
        ] {
            for (repo, num) in extra {
                if !found.iter().any(|(r, n)| *n == num && r.eq_ignore_ascii_case(&repo)) {
                    found.push((repo, num));
                }
            }
        }
        found
    }

    fn check_quota<'a>(&'a self, home: &'a Path, folder: &'a Path) -> ForgeFuture<'a, Option<QuotaStatus>> {
        self.provider_for_folder(folder).check_quota(home, folder)
    }

    fn branch_pr<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, Option<BranchPr>> {
        self.provider_for_folder(folder).branch_pr(folder, branch)
    }

    fn delete_merged_ref<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, bool> {
        self.provider_for_folder(folder).delete_merged_ref(folder, branch)
    }

    fn open_pulls<'a>(&'a self, folder: &'a Path) -> ForgeFuture<'a, Vec<OpenPull>> {
        self.provider_for_folder(folder).open_pulls(folder)
    }

    fn list_pulls<'a>(
        &'a self,
        folder: &'a Path,
        state: &'a str,
        query: &'a str,
    ) -> ForgeFuture<'a, Result<Vec<PullSummary>>> {
        self.provider_for_folder(folder).list_pulls(folder, state, query)
    }

    fn list_issues<'a>(
        &'a self,
        folder: &'a Path,
        state: &'a str,
        query: &'a str,
    ) -> ForgeFuture<'a, Result<Vec<IssueSummary>>> {
        self.provider_for_folder(folder).list_issues(folder, state, query)
    }

    fn pull<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<(PullDetail, Option<MergedBranch>)>> {
        self.provider_for_folder(folder).pull(folder, number)
    }

    fn issue_detail<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<IssueDetail>> {
        self.provider_for_folder(folder).issue_detail(folder, number)
    }

    fn pull_link_meta<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrLinkMeta>> {
        self.provider_for_ctx(ctx).pull_link_meta(ctx, number)
    }

    fn pull_files<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        expected_head: &'a str,
    ) -> ForgeFuture<'a, Result<(String, Vec<PullFile>)>> {
        self.provider_for_folder(folder).pull_files(folder, number, expected_head)
    }

    fn pr_watch_snapshot<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrSnapshot>> {
        self.provider_for_ctx(ctx).pr_watch_snapshot(ctx, number)
    }

    fn pr_head_sha<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<String>> {
        self.provider_for_folder(folder).pr_head_sha(folder, number)
    }

    fn merged_branch<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<Option<MergedBranch>>> {
        self.provider_for_folder(folder).merged_branch(folder, number)
    }

    fn check_logs<'a>(
        &'a self,
        folder: &'a Path,
        commit: &'a str,
        check: &'a str,
        url: &'a str,
        tail_lines: Option<u32>,
    ) -> ForgeFuture<'a, Result<String>> {
        self.provider_for_folder(folder).check_logs(folder, commit, check, url, tail_lines)
    }

    fn ci_logs<'a>(
        &'a self,
        folder: &'a Path,
        commit: &'a str,
        check: Option<&'a str>,
        tail_lines: Option<u32>,
    ) -> ForgeFuture<'a, Result<String>> {
        self.provider_for_folder(folder).ci_logs(folder, commit, check, tail_lines)
    }

    fn merge_pr<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        expected_head_sha: &'a str,
        method: MergeMethod,
    ) -> ForgeFuture<'a, Result<String>> {
        self.provider_for_folder(folder).merge_pr(folder, number, expected_head_sha, method)
    }

    fn submit_review<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        verdict: ReviewVerdict,
        body: &'a str,
        expected_head_sha: Option<&'a str>,
    ) -> ForgeFuture<'a, Result<String>> {
        self.provider_for_folder(folder).submit_review(folder, number, verdict, body, expected_head_sha)
    }

    fn post_comment<'a>(
        &'a self,
        folder: &'a Path,
        kind: GitHubKind,
        number: u64,
        body: &'a str,
    ) -> ForgeFuture<'a, Result<()>> {
        self.provider_for_folder(folder).post_comment(folder, kind, number, body)
    }

    fn delete_ref<'a>(&'a self, folder: &'a Path, id: &'a str) -> ForgeFuture<'a, Result<()>> {
        self.provider_for_folder(folder).delete_ref(folder, id)
    }

    fn revert_pr<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<u64>> {
        self.provider_for_folder(folder).revert_pr(folder, number)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_routes_all_forges_and_registered_self_hosted_domains() {
        let home = std::env::temp_dir().join(format!("icebow-forge-reg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let conns = ForgeConnections::open(&home).unwrap();
        conns.set(ForgeKind::GitLab, "git.acme.internal", Some("glpat-1")).unwrap();
        conns.set(ForgeKind::Gitea, "gitea.acme.internal", Some("gt-1")).unwrap();
        let reg = ForgeRegistry::new(conns);

        assert_eq!(
            reg.parse_remote_url("git@github.com:ada/icebow.git"),
            Some(ForgeRemote { kind: ForgeKind::GitHub, host: "github.com".into(), repo: "ada/icebow".into() })
        );
        assert_eq!(
            reg.parse_remote_url("https://gitlab.com/org/sub/app.git"),
            Some(ForgeRemote { kind: ForgeKind::GitLab, host: "gitlab.com".into(), repo: "org/sub/app".into() })
        );
        assert_eq!(
            reg.parse_remote_url("git@git.acme.internal:eng/platform/api.git"),
            Some(ForgeRemote {
                kind: ForgeKind::GitLab,
                host: "git.acme.internal".into(),
                repo: "eng/platform/api".into(),
            })
        );
        assert_eq!(
            reg.parse_remote_url("https://codeberg.org/ada/icebow.git"),
            Some(ForgeRemote { kind: ForgeKind::Codeberg, host: "codeberg.org".into(), repo: "ada/icebow".into() })
        );
        assert_eq!(
            reg.parse_remote_url("git@gitea.acme.internal:infra/ops.git"),
            Some(ForgeRemote {
                kind: ForgeKind::Gitea,
                host: "gitea.acme.internal".into(),
                repo: "infra/ops".into(),
            })
        );
        assert_eq!(
            reg.parse_remote_url("git@bitbucket.org:acme/web.git"),
            Some(ForgeRemote { kind: ForgeKind::Bitbucket, host: "bitbucket.org".into(), repo: "acme/web".into() })
        );
        assert_eq!(
            reg.parse_item_url_remote("https://codeberg.org/ada/icebow/pulls/12"),
            Some((
                ForgeRemote { kind: ForgeKind::Codeberg, host: "codeberg.org".into(), repo: "ada/icebow".into() },
                GitHubKind::PullRequest,
                12,
            ))
        );
        assert_eq!(
            reg.parse_item_url_remote("https://gitea.acme.internal/infra/ops/issues/5"),
            Some((
                ForgeRemote {
                    kind: ForgeKind::Gitea,
                    host: "gitea.acme.internal".into(),
                    repo: "infra/ops".into(),
                },
                GitHubKind::Issue,
                5,
            ))
        );
        assert_eq!(
            reg.parse_item_url_remote("https://bitbucket.org/acme/web/pull-requests/19"),
            Some((
                ForgeRemote { kind: ForgeKind::Bitbucket, host: "bitbucket.org".into(), repo: "acme/web".into() },
                GitHubKind::PullRequest,
                19,
            ))
        );
        assert_eq!(
            reg.extract_pull_urls(
                "See https://github.com/ada/icebow/pull/4, \
                 https://git.acme.internal/eng/platform/api/-/merge_requests/9, \
                 https://codeberg.org/ada/icebow/pulls/12, \
                 https://gitea.acme.internal/infra/ops/pulls/3, and \
                 https://bitbucket.org/acme/web/pull-requests/19"
            ),
            vec![
                ("ada/icebow".into(), 4),
                ("eng/platform/api".into(), 9),
                ("ada/icebow".into(), 12),
                ("infra/ops".into(), 3),
                ("acme/web".into(), 19),
            ]
        );

        let _ = std::fs::remove_dir_all(&home);
    }
}
