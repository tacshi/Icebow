//! Multi-forge dispatch router (`ForgeRegistry`) implementing [`ForgeProvider`].
//!
//! Routes every forge operation to the right built-in adapter (`GitHubProvider`, `GitLabProvider`,
//! `ForgejoProvider` for Codeberg/Gitea, and `BitbucketProvider`) based on the folder's `origin`
//! remote URL, explicit item URL, or configured custom hosts in [`ForgeConnectors`].

use std::{path::Path, sync::Arc};

use anyhow::{Result, bail};
use icebow_proto::{
    ForgeKind, ForgeRemote, ForgeRepo, GitHubKind, IssueDetail, IssueSummary, MergeMethod, OpenPull, PullDetail,
    PullFile, PullSummary, ReviewVerdict,
};

use super::{
    ForgeCtx, ForgeFuture, ForgeProvider, GitHubProvider, PullRef, auth::ForgeConnectors, bitbucket::BitbucketProvider,
    common::urls_in, forgejo::ForgejoProvider, gitlab::GitLabProvider,
};
use crate::files::{
    self, BranchPr, PrLinkMeta,
    github::{MergedBranch, PrSnapshot, QuotaStatus},
};

pub(crate) struct ForgeRegistry {
    github: GitHubProvider,
    gitlab: GitLabProvider,
    forgejo: ForgejoProvider,
    bitbucket: BitbucketProvider,
}

impl ForgeRegistry {
    pub(crate) fn new(connections: Arc<ForgeConnectors>) -> Arc<Self> {
        let gitlab = GitLabProvider::new(connections.clone());
        let forgejo = ForgejoProvider::new(connections.clone());
        let bitbucket = BitbucketProvider::new(connections);
        Arc::new(Self { github: GitHubProvider, gitlab, forgejo, bitbucket })
    }

    /// The forges as `home` has them set up.
    #[cfg(test)]
    pub(crate) fn open(home: &Path) -> Arc<Self> {
        Self::new(ForgeConnectors::open(home).unwrap())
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

    /// The provider of the forge at `ctx.host`, or of `ctx.folder`'s when none is named; none for a
    /// host no forge is known at, which must not be mistaken for GitHub.
    fn provider_for_ctx(&self, ctx: ForgeCtx<'_>) -> Option<&dyn ForgeProvider> {
        Some(match ctx.host {
            "" => self.provider_for_folder(ctx.folder),
            "github.com" => &self.github,
            host if self.gitlab.is_gitlab_host(host) => &self.gitlab,
            host if self.forgejo.kind_for_host(host).is_some() => &self.forgejo,
            host if self.bitbucket.is_bitbucket_host(host) => &self.bitbucket,
            _ => return None,
        })
    }

    /// The pull and merge requests whose URLs are in `text`, each once.
    pub(crate) fn pulls_in(&self, text: &str) -> Vec<PullRef> {
        let mut found: Vec<PullRef> = Vec::new();
        for url in urls_in(text) {
            let Some((remote, GitHubKind::PullRequest, number)) = self.parse_item_url_remote(url) else { continue };
            let pull = PullRef { remote, number, url: url.to_owned() };
            if !found.iter().any(|known| known.same_as(&pull)) {
                found.push(pull);
            }
        }
        found
    }
}

fn no_forge_at<T>(host: &str) -> ForgeFuture<'_, Result<T>> {
    Box::pin(async move { bail!("No code host is known at {host}. Connect it in Settings \u{2192} Connectors.") })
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

    fn list_repos<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        query: &'a str,
        limit: usize,
    ) -> ForgeFuture<'a, Result<Vec<ForgeRepo>>> {
        match self.provider_for_ctx(ctx) {
            Some(provider) => provider.list_repos(ctx, query, limit),
            None => no_forge_at(ctx.host),
        }
    }

    fn list_pulls<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        state: &'a str,
        query: &'a str,
        limit: usize,
    ) -> ForgeFuture<'a, Result<Vec<PullSummary>>> {
        match self.provider_for_ctx(ctx) {
            Some(provider) => provider.list_pulls(ctx, state, query, limit),
            None => no_forge_at(ctx.host),
        }
    }

    fn list_issues<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        state: &'a str,
        query: &'a str,
        limit: usize,
    ) -> ForgeFuture<'a, Result<Vec<IssueSummary>>> {
        match self.provider_for_ctx(ctx) {
            Some(provider) => provider.list_issues(ctx, state, query, limit),
            None => no_forge_at(ctx.host),
        }
    }

    fn pull<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        number: u64,
    ) -> ForgeFuture<'a, Result<(PullDetail, Option<MergedBranch>)>> {
        match self.provider_for_ctx(ctx) {
            Some(provider) => provider.pull(ctx, number),
            None => no_forge_at(ctx.host),
        }
    }

    fn issue_detail<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Result<IssueDetail>> {
        match self.provider_for_ctx(ctx) {
            Some(provider) => provider.issue_detail(ctx, number),
            None => no_forge_at(ctx.host),
        }
    }

    fn pull_link_meta<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrLinkMeta>> {
        match self.provider_for_ctx(ctx) {
            Some(provider) => provider.pull_link_meta(ctx, number),
            None => Box::pin(async { None }),
        }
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
        match self.provider_for_ctx(ctx) {
            Some(provider) => provider.pr_watch_snapshot(ctx, number),
            None => Box::pin(async { None }),
        }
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
        let conns = ForgeConnectors::open(&home).unwrap();
        conns.set(ForgeKind::GitLab, "git.acme.internal", Some("glpat-1"), None).unwrap();
        conns.set(ForgeKind::Gitea, "gitea.acme.internal", Some("gt-1"), None).unwrap();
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
            Some(ForgeRemote { kind: ForgeKind::Gitea, host: "gitea.acme.internal".into(), repo: "infra/ops".into() })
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
                ForgeRemote { kind: ForgeKind::Gitea, host: "gitea.acme.internal".into(), repo: "infra/ops".into() },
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
        let pulls = reg.pulls_in(
            "See **https://github.com/ada/icebow/pull/4**, [#4](https://github.com/ADA/icebow/pull/4), \
             https://git.acme.internal/eng/platform/api/-/merge_requests/9, \
             https://codeberg.org/ada/icebow/pulls/4, \
             https://gitea.acme.internal/infra/ops/pulls/3, https://unknown.example/a/b/pulls/3, \
             https://github.com/ada/icebow/issues/5 and https://bitbucket.org/acme/web/pull-requests/19.",
        );
        let told: Vec<_> = pulls.iter().map(|p| (p.remote.host.as_str(), p.remote.repo.as_str(), p.number)).collect();
        assert_eq!(
            told,
            vec![
                ("github.com", "ada/icebow", 4),
                ("git.acme.internal", "eng/platform/api", 9),
                ("codeberg.org", "ada/icebow", 4),
                ("gitea.acme.internal", "infra/ops", 3),
                ("bitbucket.org", "acme/web", 19),
            ]
        );

        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn a_host_no_forge_is_known_at_is_refused_rather_than_taken_for_github() {
        let home = std::env::temp_dir().join(format!("icebow-forge-unknown-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let reg = ForgeRegistry::open(&home);
        let at = |host: &str| ForgeRemote { kind: ForgeKind::Gitea, host: host.into(), repo: "ada/icebow".into() };
        let unknown = at("git.example");
        let ctx = ForgeCtx::at(&home, &unknown);
        for why in [
            reg.list_repos(ctx, "", 5).await.map(drop).unwrap_err(),
            reg.list_pulls(ctx, "open", "", 5).await.map(drop).unwrap_err(),
            reg.list_issues(ctx, "open", "", 5).await.map(drop).unwrap_err(),
            reg.pull(ctx, 1).await.map(drop).unwrap_err(),
            reg.issue_detail(ctx, 1).await.map(drop).unwrap_err(),
        ] {
            assert!(why.to_string().contains("No code host is known at git.example"), "{why}");
        }
        let _ = std::fs::remove_dir_all(&home);
    }
}
