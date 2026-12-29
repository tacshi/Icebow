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
    ForgeCtx, ForgeFuture, ForgeProvider, GitHubProvider, NewPull, OpenedPull, PullRef,
    auth::ForgeConnectors,
    bitbucket::BitbucketProvider,
    common::urls_in,
    forgejo::ForgejoProvider,
    gitlab::GitLabProvider,
    plugin::{ForgeBridge, PluginForgeProvider},
};
use crate::files::{
    self, BranchPr, PrLinkMeta,
    github::{MergedBranch, PrSnapshot, QuotaStatus},
};

pub(crate) struct ForgeRegistry {
    github: Arc<GitHubProvider>,
    gitlab: Arc<GitLabProvider>,
    forgejo: Arc<ForgejoProvider>,
    bitbucket: Arc<BitbucketProvider>,
    plugin: Arc<PluginForgeProvider>,
}

impl ForgeRegistry {
    pub(crate) fn new(connections: Arc<ForgeConnectors>) -> Arc<Self> {
        let gitlab = Arc::new(GitLabProvider::new(connections.clone()));
        let forgejo = Arc::new(ForgejoProvider::new(connections.clone()));
        let bitbucket = Arc::new(BitbucketProvider::new(connections));
        let plugin = Arc::new(PluginForgeProvider::new());
        Arc::new(Self { github: Arc::new(GitHubProvider), gitlab, forgejo, bitbucket, plugin })
    }

    /// Connects the host plugin runtime so enabled plugin forges join dispatch and URL parsing.
    pub(crate) fn attach_plugin_bridge(&self, bridge: Arc<dyn ForgeBridge>) {
        self.plugin.attach_bridge(bridge);
    }

    /// Enabled plugin forges whose declared connector currently has a signed-in account.
    pub(crate) fn connected_plugin_forges(&self) -> Vec<icebow_proto::ForgeConnectionSummary> {
        self.plugin.connected_forges()
    }

    /// Whether an enabled plugin forge declares `host`.
    #[allow(dead_code)]
    pub(crate) fn has_plugin_host(&self, host: &str) -> bool {
        self.plugin.has_host(host)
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
        if let Some(remote) = self.plugin.parse_remote(url) {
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
        if let Some(parsed) = self.plugin.parse_item_url_remote(url) {
            return Some(parsed);
        }
        None
    }

    fn provider_for_folder(&self, folder: &Path) -> Arc<dyn ForgeProvider> {
        if self.gitlab.detect_remote(folder).is_some() {
            self.gitlab.clone()
        } else if self.forgejo.detect_remote(folder).is_some() {
            self.forgejo.clone()
        } else if self.bitbucket.detect_remote(folder).is_some() {
            self.bitbucket.clone()
        } else if self.plugin.detect_remote(folder).is_some() {
            self.plugin.clone()
        } else {
            self.github.clone()
        }
    }

    /// The provider of the forge at `ctx.host`, or of `ctx.folder`'s when none is named; none for a
    /// host no forge is known at, which must not be mistaken for GitHub.
    fn provider_for_ctx(&self, ctx: ForgeCtx<'_>) -> Option<Arc<dyn ForgeProvider>> {
        Some(match ctx.host {
            "" => self.provider_for_folder(ctx.folder),
            "github.com" => self.github.clone(),
            host if self.gitlab.is_gitlab_host(host) => self.gitlab.clone(),
            host if self.forgejo.kind_for_host(host).is_some() => self.forgejo.clone(),
            host if self.bitbucket.is_bitbucket_host(host) => self.bitbucket.clone(),
            host if self.plugin.has_host(host) => self.plugin.clone(),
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
        let provider = self.provider_for_folder(folder);
        Box::pin(async move { provider.check_quota(home, folder).await })
    }

    fn branch_pr<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, Option<BranchPr>> {
        let provider = self.provider_for_folder(folder);
        Box::pin(async move { provider.branch_pr(folder, branch).await })
    }

    fn delete_merged_ref<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, bool> {
        let provider = self.provider_for_folder(folder);
        Box::pin(async move { provider.delete_merged_ref(folder, branch).await })
    }

    fn open_pulls<'a>(&'a self, folder: &'a Path) -> ForgeFuture<'a, Vec<OpenPull>> {
        let provider = self.provider_for_folder(folder);
        Box::pin(async move { provider.open_pulls(folder).await })
    }

    fn list_repos<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        query: &'a str,
        limit: usize,
    ) -> ForgeFuture<'a, Result<Vec<ForgeRepo>>> {
        match self.provider_for_ctx(ctx) {
            Some(provider) => Box::pin(async move { provider.list_repos(ctx, query, limit).await }),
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
            Some(provider) => Box::pin(async move { provider.list_pulls(ctx, state, query, limit).await }),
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
            Some(provider) => Box::pin(async move { provider.list_issues(ctx, state, query, limit).await }),
            None => no_forge_at(ctx.host),
        }
    }

    fn pull<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        number: u64,
    ) -> ForgeFuture<'a, Result<(PullDetail, Option<MergedBranch>)>> {
        match self.provider_for_ctx(ctx) {
            Some(provider) => Box::pin(async move { provider.pull(ctx, number).await }),
            None => no_forge_at(ctx.host),
        }
    }

    fn issue_detail<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Result<IssueDetail>> {
        match self.provider_for_ctx(ctx) {
            Some(provider) => Box::pin(async move { provider.issue_detail(ctx, number).await }),
            None => no_forge_at(ctx.host),
        }
    }

    fn pull_link_meta<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrLinkMeta>> {
        match self.provider_for_ctx(ctx) {
            Some(provider) => Box::pin(async move { provider.pull_link_meta(ctx, number).await }),
            None => Box::pin(async { None }),
        }
    }

    fn pull_files<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        expected_head: &'a str,
    ) -> ForgeFuture<'a, Result<(String, Vec<PullFile>)>> {
        let provider = self.provider_for_folder(folder);
        Box::pin(async move { provider.pull_files(folder, number, expected_head).await })
    }

    fn pr_watch_snapshot<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrSnapshot>> {
        match self.provider_for_ctx(ctx) {
            Some(provider) => Box::pin(async move { provider.pr_watch_snapshot(ctx, number).await }),
            None => Box::pin(async { None }),
        }
    }

    fn pr_head_sha<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<String>> {
        let provider = self.provider_for_folder(folder);
        Box::pin(async move { provider.pr_head_sha(folder, number).await })
    }

    fn merged_branch<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<Option<MergedBranch>>> {
        let provider = self.provider_for_folder(folder);
        Box::pin(async move { provider.merged_branch(folder, number).await })
    }

    fn check_logs<'a>(
        &'a self,
        folder: &'a Path,
        commit: &'a str,
        check: &'a str,
        url: &'a str,
        tail_lines: Option<u32>,
    ) -> ForgeFuture<'a, Result<String>> {
        let provider = self.provider_for_folder(folder);
        Box::pin(async move { provider.check_logs(folder, commit, check, url, tail_lines).await })
    }

    fn ci_logs<'a>(
        &'a self,
        folder: &'a Path,
        commit: &'a str,
        check: Option<&'a str>,
        tail_lines: Option<u32>,
    ) -> ForgeFuture<'a, Result<String>> {
        let provider = self.provider_for_folder(folder);
        Box::pin(async move { provider.ci_logs(folder, commit, check, tail_lines).await })
    }

    fn merge_pr<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        expected_head_sha: &'a str,
        method: MergeMethod,
        title: &'a str,
    ) -> ForgeFuture<'a, Result<String>> {
        let provider = self.provider_for_folder(folder);
        Box::pin(async move { provider.merge_pr(folder, number, expected_head_sha, method, title).await })
    }

    fn submit_review<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        verdict: ReviewVerdict,
        body: &'a str,
        expected_head_sha: Option<&'a str>,
    ) -> ForgeFuture<'a, Result<String>> {
        let provider = self.provider_for_folder(folder);
        Box::pin(async move { provider.submit_review(folder, number, verdict, body, expected_head_sha).await })
    }

    fn post_comment<'a>(
        &'a self,
        folder: &'a Path,
        kind: GitHubKind,
        number: u64,
        body: &'a str,
    ) -> ForgeFuture<'a, Result<()>> {
        let provider = self.provider_for_folder(folder);
        Box::pin(async move { provider.post_comment(folder, kind, number, body).await })
    }

    fn delete_ref<'a>(&'a self, folder: &'a Path, id: &'a str) -> ForgeFuture<'a, Result<()>> {
        let provider = self.provider_for_folder(folder);
        Box::pin(async move { provider.delete_ref(folder, id).await })
    }

    fn opens_pulls(&self, folder: &Path) -> bool {
        self.provider_for_folder(folder).opens_pulls(folder)
    }

    fn create_pull<'a>(&'a self, folder: &'a Path, new: &'a NewPull) -> ForgeFuture<'a, Result<OpenedPull>> {
        let provider = self.provider_for_folder(folder);
        Box::pin(async move { provider.create_pull(folder, new).await })
    }

    fn revert_pr<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<u64>> {
        let provider = self.provider_for_folder(folder);
        Box::pin(async move { provider.revert_pr(folder, number).await })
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
