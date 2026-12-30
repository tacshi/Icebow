//! Plugin-backed [`ForgeProvider`] (`PluginForgeProvider`) and its host seam (`ForgeBridge`).
//!
//! `files/forge` defines [`ForgeBridge`] and never imports `host::plugins`; the plugin runtime
//! implements [`ForgeBridge`] and attaches it to [`super::ForgeRegistry`] at startup.
//!
//! All safety-critical invariants stay in the host:
//! - failures mean "unknown" (never "no PR", "merged", or "checks passed"),
//! - identity (`forge`, `forge_host`, `repo`, `linked_sessions`, `reviewed_head_sha`, `project`)
//!   and host-scoped URLs are stamped/filtered by the host,
//! - merge reads live head first, checks `expected_head_sha`, and re-reads after a timeout without retrying,
//! - branch deletion is decided by the host from merged state, fork flag, and branch tip SHA,
//! - PR Watch remarks default to [`AuthorTrust::Untrusted`] unless explicitly marked `"trusted": true`.

use std::{
    path::Path,
    sync::{Arc, OnceLock},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use icebow_proto::{
    BranchLeft, CheckRollup, ForgeCapabilities, ForgeConnectionSummary, ForgeKind, ForgeRemote, ForgeRepo, GitHubKind,
    IssueDetail, IssueSummary, MergeMethod, OpenPull, PullDetail, PullFile, PullRequest, PullSummary, ReviewVerdict,
};
use serde_json::{Value, json};

use super::{
    ForgeCtx, ForgeFuture, ForgeProvider, ListQuery, NewPull, OpenedPull,
    common::{BranchTip, ensure_head, me_for, merged_branch, split_unified_diff},
    pattern::{ItemUrlPattern, RemotePattern, sanitize_host_url},
};
use crate::files::{
    self, BranchPr, PLAIN_DIFF, PrLinkMeta,
    checks::rollup_checks,
    github::{AuthorTrust, MergedBranch, PrRemark, PrSnapshot, QuotaStatus, opened_by},
};

/// Forge plugin RPC deadline (longer than the general 15 s plugin call limit for merges/diffs).
pub(crate) const FORGE_OP_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_DIFF_PAGES: usize = 32;
/// How many a plugin is asked for when only those of one author are kept.
const MOST_OF_AN_AUTHOR: usize = 100;
const MAX_DIFF_TOTAL_BYTES: usize = 8 * 1024 * 1024;
const GIT_DIFF_TIMEOUT: Duration = Duration::from_secs(30);

/// Error returned by [`ForgeBridge::call`] distinguishing timeouts and transport errors from
/// plugin application errors.
#[derive(Debug, Clone)]
pub(crate) enum ForgeCallError {
    App(String),
    Timeout(String),
    Transport(String),
}

impl std::fmt::Display for ForgeCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::App(msg) | Self::Timeout(msg) | Self::Transport(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for ForgeCallError {}

impl ForgeCallError {
    fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout(_))
    }

    fn is_unsupported_app_error(&self) -> bool {
        match self {
            Self::App(msg) => {
                let lower = msg.to_ascii_lowercase();
                lower.contains("unsupported") || lower.contains("not supported") || lower.contains("not implemented")
            }
            Self::Timeout(_) | Self::Transport(_) => false,
        }
    }
}

/// Synchronous declaration of one plugin-provided code host, read by [`PluginForgeProvider`]
/// without starting the plugin subprocess.
#[derive(Debug, Clone)]
pub(crate) struct PluginForgeDecl {
    pub(crate) plugin_id: String,
    pub(crate) forge_id: String,
    pub(crate) name: String,
    pub(crate) pr_term: String,
    pub(crate) host: String,
    pub(crate) auth_id: String,
    pub(crate) auth_provider: String,
    pub(crate) git_username: String,
    pub(crate) remotes: Vec<RemotePattern>,
    pub(crate) pull_url: ItemUrlPattern,
    pub(crate) issue_url: Option<ItemUrlPattern>,
    pub(crate) capabilities: ForgeCapabilities,
}

/// Narrow seam between `files/forge` and the host plugin runtime.
pub(crate) trait ForgeBridge: Send + Sync {
    /// Active forge declarations from currently enabled plugins.
    fn declarations(&self) -> Vec<PluginForgeDecl>;

    /// Invokes `plugin.forge` on `plugin_id` with a `timeout` deadline.
    fn call<'a>(
        &'a self,
        plugin_id: &'a str,
        params: Value,
        timeout: Duration,
    ) -> ForgeFuture<'a, std::result::Result<Value, ForgeCallError>>;

    /// Enabled plugin forges whose declared connector currently has a signed-in account.
    fn connected_forges(&self) -> Vec<ForgeConnectionSummary>;
}

/// One [`ForgeProvider`] standing for every enabled plugin-declared code host.
pub(crate) struct PluginForgeProvider {
    bridge: OnceLock<Arc<dyn ForgeBridge>>,
}

impl PluginForgeProvider {
    pub(crate) fn new() -> Self {
        Self { bridge: OnceLock::new() }
    }

    pub(crate) fn attach_bridge(&self, bridge: Arc<dyn ForgeBridge>) {
        let _ = self.bridge.set(bridge);
    }

    fn declarations(&self) -> Vec<PluginForgeDecl> {
        self.bridge.get().map(|b| b.declarations()).unwrap_or_default()
    }

    pub(crate) fn connected_forges(&self) -> Vec<ForgeConnectionSummary> {
        self.bridge.get().map(|b| b.connected_forges()).unwrap_or_default()
    }

    pub(crate) fn has_host(&self, host: &str) -> bool {
        let lower = host.trim().to_ascii_lowercase();
        !lower.is_empty() && self.declarations().iter().any(|d| d.host.eq_ignore_ascii_case(&lower))
    }

    fn decl_for_host(&self, host: &str) -> Option<PluginForgeDecl> {
        let lower = host.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return None;
        }
        self.declarations().into_iter().find(|d| d.host.eq_ignore_ascii_case(&lower))
    }

    pub(crate) fn parse_remote(&self, url: &str) -> Option<ForgeRemote> {
        for decl in self.declarations() {
            for pat in &decl.remotes {
                if let Some(repo) = pat.matches(url) {
                    return Some(ForgeRemote { kind: ForgeKind::Plugin, host: decl.host, repo });
                }
            }
        }
        None
    }

    pub(crate) fn detect_remote(&self, folder: &Path) -> Option<ForgeRemote> {
        let origin = files::git_output(folder, &["remote", "get-url", "origin"])?;
        self.parse_remote(&origin)
    }

    pub(crate) fn parse_item_url_remote(&self, url: &str) -> Option<(ForgeRemote, GitHubKind, u64)> {
        for decl in self.declarations() {
            if let Some((repo, number)) = decl.pull_url.matches(url) {
                return Some((
                    ForgeRemote { kind: ForgeKind::Plugin, host: decl.host, repo },
                    GitHubKind::PullRequest,
                    number,
                ));
            }
            if let Some(issue_pat) = &decl.issue_url
                && let Some((repo, number)) = issue_pat.matches(url)
            {
                return Some((
                    ForgeRemote { kind: ForgeKind::Plugin, host: decl.host, repo },
                    GitHubKind::Issue,
                    number,
                ));
            }
        }
        None
    }

    fn target(&self, ctx: ForgeCtx<'_>) -> Option<(PluginForgeDecl, ForgeRemote)> {
        let remote =
            ctx.target(self.detect_remote(ctx.folder), |host| self.has_host(host).then_some(ForgeKind::Plugin))?;
        let decl = self.decl_for_host(&remote.host)?;
        Some((decl, remote))
    }

    fn target_folder(&self, folder: &Path) -> Result<(PluginForgeDecl, ForgeRemote)> {
        let remote =
            self.detect_remote(folder).context("This repository does not match any enabled plugin code host.")?;
        let decl = self
            .decl_for_host(&remote.host)
            .with_context(|| format!("No enabled plugin code host handles {}.", remote.host))?;
        Ok((decl, remote))
    }

    async fn call_op(
        &self,
        decl: &PluginForgeDecl,
        op: &str,
        repo: &str,
        params: Value,
    ) -> std::result::Result<Value, ForgeCallError> {
        let Some(bridge) = self.bridge.get() else {
            return Err(ForgeCallError::Transport("Plugin forge bridge is not attached.".to_owned()));
        };
        let payload = json!({
            "forge": decl.forge_id,
            "op": op,
            "host": decl.host,
            "repo": repo,
            "params": params,
        });
        bridge.call(&decl.plugin_id, payload, FORGE_OP_TIMEOUT).await
    }

    async fn fetch_pull_raw(&self, decl: &PluginForgeDecl, remote: &ForgeRemote, number: u64) -> Result<ParsedPullGet> {
        let raw = self
            .call_op(decl, "pulls.get", &remote.repo, json!({ "number": number }))
            .await
            .map_err(|e| anyhow!("{e}"))?;
        parse_pull_get(raw, decl, remote, number)
    }
}

struct ParsedPullGet {
    detail: PullDetail,
    merged: Option<MergedBranch>,
    viewer: String,
    created_ms: Option<u64>,
    remarks: Vec<PrRemark>,
}

impl ForgeProvider for PluginForgeProvider {
    fn parse_repo_slug(&self, url: &str) -> Option<String> {
        self.parse_remote(url).map(|r| r.repo)
    }

    fn repo_slug(&self, folder: &Path) -> Option<String> {
        self.detect_remote(folder).map(|r| r.repo)
    }

    fn parse_item_url(&self, url: &str) -> Option<(String, GitHubKind, u64)> {
        self.parse_item_url_remote(url).map(|(r, kind, num)| (r.repo, kind, num))
    }

    fn check_quota<'a>(&'a self, _home: &'a Path, _folder: &'a Path) -> ForgeFuture<'a, Option<QuotaStatus>> {
        Box::pin(async { None })
    }

    fn branch_pr<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, Option<BranchPr>> {
        Box::pin(async move {
            let (decl, remote) = self.target_folder(folder).ok()?;
            let raw = self
                .call_op(
                    &decl,
                    "pulls.list",
                    &remote.repo,
                    json!({ "state": "all", "query": "", "branch": branch, "limit": 20 }),
                )
                .await
                .ok()?;
            let pulls = parse_pull_list(raw, &decl, &remote).ok()?;
            let matching = pulls.into_iter().find(|pr| {
                !pr.fork
                    && (pr.head_branch.is_empty() || pr.head_branch == branch)
                    && matches!(pr.state.to_ascii_lowercase().as_str(), "open" | "merged")
            });
            let Some(pr) = matching else {
                return Some(BranchPr::None);
            };
            let link = PullRequest { number: pr.number, url: pr.url };
            match pr.state.to_ascii_lowercase().as_str() {
                "open" => Some(BranchPr::Open { pr: link, head: pr.head_sha }),
                "merged" => Some(BranchPr::Merged { pr: Some(link), head: pr.head_sha }),
                _ => Some(BranchPr::None),
            }
        })
    }

    fn delete_merged_ref<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, bool> {
        Box::pin(async move {
            let Ok((decl, remote)) = self.target_folder(folder) else { return false };
            if !decl.capabilities.delete_remote_branch {
                return false;
            }
            let Ok(raw) = self
                .call_op(
                    &decl,
                    "pulls.list",
                    &remote.repo,
                    json!({ "state": "merged", "query": "", "branch": branch, "limit": 20 }),
                )
                .await
            else {
                return false;
            };
            let Ok(pulls) = parse_pull_list(raw, &decl, &remote) else { return false };
            let Some(pr) = pulls.into_iter().find(|p| !p.fork && (p.head_branch.is_empty() || p.head_branch == branch))
            else {
                return false;
            };
            let Ok(parsed) = self.fetch_pull_raw(&decl, &remote, pr.number).await else { return false };
            let Some(merged) = parsed.merged else { return false };
            if merged.fork {
                return false;
            }
            if let Some(ref_name) = &merged.deletable_there
                && self.call_op(&decl, "branches.delete", &remote.repo, json!({ "branch": ref_name })).await.is_ok()
            {
                return true;
            }
            !merged.there
        })
    }

    fn open_pulls<'a>(&'a self, folder: &'a Path) -> ForgeFuture<'a, Vec<OpenPull>> {
        Box::pin(async move {
            let Ok((decl, remote)) = self.target_folder(folder) else { return Vec::new() };
            let Ok(raw) = self
                .call_op(&decl, "pulls.list", &remote.repo, json!({ "state": "open", "query": "", "limit": 30 }))
                .await
            else {
                return Vec::new();
            };
            let Ok(pulls) = parse_pull_list(raw, &decl, &remote) else { return Vec::new() };
            pulls
                .into_iter()
                .map(|p| OpenPull {
                    number: p.number,
                    title: p.title,
                    branch: p.head_branch,
                    fork: p.fork,
                    draft: p.draft,
                })
                .collect()
        })
    }

    fn list_repos<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        query: &'a str,
        limit: usize,
    ) -> ForgeFuture<'a, Result<Vec<ForgeRepo>>> {
        Box::pin(async move {
            let host = if !ctx.host.is_empty() {
                ctx.host.to_owned()
            } else if let Some(remote) = self.detect_remote(ctx.folder) {
                remote.host
            } else {
                bail!("No plugin code host was specified.");
            };
            let decl =
                self.decl_for_host(&host).with_context(|| format!("No enabled plugin code host handles {host}."))?;
            let raw = self
                .call_op(&decl, "repos.list", "", json!({ "query": query, "limit": limit }))
                .await
                .map_err(|e| anyhow!("{e}"))?;
            let items = extract_array(raw, "repos")?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let mut repo: ForgeRepo =
                    serde_json::from_value(item).context("Plugin returned an invalid repository entry.")?;
                if repo.full_name.trim().is_empty() {
                    continue;
                }
                repo.kind = ForgeKind::Plugin;
                repo.host = decl.host.clone();
                repo.html_url = sanitize_host_url(&repo.html_url, &decl.host);
                out.push(repo);
            }
            out.truncate(limit);
            Ok(out)
        })
    }

    fn list_pulls<'a>(&'a self, ctx: ForgeCtx<'a>, asked: ListQuery<'a>) -> ForgeFuture<'a, Result<Vec<PullSummary>>> {
        Box::pin(async move {
            let (decl, remote) =
                self.target(ctx).context("This repository does not match any enabled plugin code host.")?;
            let raw = self
                .call_op(&decl, "pulls.list", &remote.repo, list_params(&asked))
                .await
                .map_err(|e| anyhow!("{e}"))?;
            let wanted = wanted_of(&asked, &raw, &decl.host).await?;
            let mut pulls = parse_pull_list(raw, &decl, &remote)?;
            pulls.retain(|pull| wanted(&pull.author));
            pulls.truncate(asked.limit);
            Ok(pulls)
        })
    }

    fn list_issues<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        asked: ListQuery<'a>,
    ) -> ForgeFuture<'a, Result<Vec<IssueSummary>>> {
        Box::pin(async move {
            let (decl, remote) =
                self.target(ctx).context("This repository does not match any enabled plugin code host.")?;
            let raw = match self.call_op(&decl, "issues.list", &remote.repo, list_params(&asked)).await {
                Ok(Value::Null) => return Ok(Vec::new()),
                Ok(val) if val.get("unsupported").and_then(Value::as_bool) == Some(true) => return Ok(Vec::new()),
                Ok(val) => val,
                Err(err) if err.is_unsupported_app_error() => return Ok(Vec::new()),
                Err(err) => return Err(anyhow!("{err}")),
            };
            let wanted = wanted_of(&asked, &raw, &decl.host).await?;
            let items = extract_array(raw, "issues")?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let mut issue: IssueSummary =
                    serde_json::from_value(item).context("Plugin returned an invalid issue summary.")?;
                stamp_issue_summary(&mut issue, &decl, &remote);
                out.push(issue);
            }
            out.retain(|issue| wanted(&issue.author));
            out.truncate(asked.limit);
            Ok(out)
        })
    }

    fn pull<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        number: u64,
    ) -> ForgeFuture<'a, Result<(PullDetail, Option<MergedBranch>)>> {
        Box::pin(async move {
            let (decl, remote) =
                self.target(ctx).context("This repository does not match any enabled plugin code host.")?;
            let parsed = self.fetch_pull_raw(&decl, &remote, number).await?;
            Ok((parsed.detail, parsed.merged))
        })
    }

    fn issue_detail<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Result<IssueDetail>> {
        Box::pin(async move {
            let (decl, remote) =
                self.target(ctx).context("This repository does not match any enabled plugin code host.")?;
            let raw = self
                .call_op(&decl, "issues.get", &remote.repo, json!({ "number": number }))
                .await
                .map_err(|e| anyhow!("{e}"))?;
            if raw.is_null() || raw.get("unsupported").and_then(Value::as_bool) == Some(true) {
                bail!("Issues are not supported on {}.", decl.name);
            }
            let mut detail: IssueDetail =
                serde_json::from_value(raw).context("Plugin returned an invalid issue detail.")?;
            detail.summary.number = number;
            stamp_issue_summary(&mut detail.summary, &decl, &remote);
            Ok(detail)
        })
    }

    fn pull_link_meta<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrLinkMeta>> {
        Box::pin(async move {
            let (decl, remote) = self.target(ctx)?;
            let parsed = self.fetch_pull_raw(&decl, &remote, number).await.ok()?;
            let s = parsed.detail.summary;
            let authored_by_viewer = !parsed.viewer.is_empty() && s.author.eq_ignore_ascii_case(&parsed.viewer);
            Some(PrLinkMeta {
                repo: remote.repo,
                number,
                title: s.title,
                url: s.url,
                state: normalize_lower_state(&s.state),
                head_ref: s.head_branch,
                head_sha: s.head_sha,
                draft: s.draft,
                created_ms: parsed.created_ms,
                authored_by_viewer,
            })
        })
    }

    fn pull_files<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        expected_head: &'a str,
    ) -> ForgeFuture<'a, Result<(String, Vec<PullFile>)>> {
        Box::pin(async move {
            let (decl, remote) = self.target_folder(folder)?;
            let parsed = self.fetch_pull_raw(&decl, &remote, number).await?;
            let live = parsed.detail.summary.head_sha;
            if !expected_head.is_empty() {
                ensure_head(&format!("{} #{number}", decl.pr_term), &live, expected_head)?;
            }
            let first = self
                .call_op(
                    &decl,
                    "pulls.diff",
                    &remote.repo,
                    json!({ "number": number, "expected_head_sha": expected_head }),
                )
                .await
                .map_err(|e| anyhow!("{e}"))?;

            if let (Some(base), Some(head)) = (first["base"].as_str(), first["head"].as_str()) {
                let diff = git_diff_commits(folder, base.trim(), head.trim()).await?;
                return Ok((live, split_unified_diff(&diff)));
            }

            let mut combined = String::new();
            let mut reply = first;
            for page in 0..MAX_DIFF_PAGES {
                let chunk = reply["diff"]
                    .as_str()
                    .or_else(|| reply.as_str())
                    .context("Plugin `pulls.diff` must return `{ diff, next? }` or `{ base, head }`.")?;
                if combined.len().saturating_add(chunk.len()) > MAX_DIFF_TOTAL_BYTES {
                    let keep = MAX_DIFF_TOTAL_BYTES.saturating_sub(combined.len());
                    let mut cut = keep.min(chunk.len());
                    while cut > 0 && !chunk.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    combined.push_str(&chunk[..cut]);
                    break;
                }
                if !combined.is_empty() && !combined.ends_with('\n') && !chunk.is_empty() {
                    combined.push('\n');
                }
                combined.push_str(chunk);

                let Some(next) = reply["next"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    break;
                };
                if page + 1 >= MAX_DIFF_PAGES {
                    break;
                }
                reply = self
                    .call_op(
                        &decl,
                        "pulls.diff",
                        &remote.repo,
                        json!({ "number": number, "expected_head_sha": expected_head, "cursor": next }),
                    )
                    .await
                    .map_err(|e| anyhow!("{e}"))?;
            }
            Ok((live, split_unified_diff(&combined)))
        })
    }

    fn pr_watch_snapshot<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrSnapshot>> {
        Box::pin(async move {
            let (decl, remote) = self.target(ctx)?;
            let parsed = self.fetch_pull_raw(&decl, &remote, number).await.ok()?;
            let s = parsed.detail.summary;
            let state = match s.state.trim().to_ascii_lowercase().as_str() {
                "merged" => "MERGED",
                "closed" | "declined" | "abandoned" => "CLOSED",
                _ => "OPEN",
            }
            .to_owned();
            Some(PrSnapshot {
                number,
                state,
                url: s.url,
                head_sha: s.head_sha,
                base_branch: if s.base_branch.is_empty() { "main".to_owned() } else { s.base_branch },
                mergeable: s.mergeable,
                review_decision: s.review_decision,
                viewer: parsed.viewer,
                author: s.author,
                checks: parsed.detail.checks,
                checks_unread: false,
                remarks: parsed.remarks,
            })
        })
    }

    fn pr_head_sha<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<String>> {
        Box::pin(async move {
            let (decl, remote) = self.target_folder(folder)?;
            let parsed = self.fetch_pull_raw(&decl, &remote, number).await?;
            let sha = parsed.detail.summary.head_sha;
            if sha.is_empty() {
                bail!("{} did not report a head commit SHA for {} #{number}.", decl.name, decl.pr_term);
            }
            Ok(sha)
        })
    }

    fn merged_branch<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<Option<MergedBranch>>> {
        Box::pin(async move {
            let (decl, remote) = self.target_folder(folder)?;
            let parsed = self.fetch_pull_raw(&decl, &remote, number).await?;
            Ok(parsed.merged)
        })
    }

    fn check_logs<'a>(
        &'a self,
        folder: &'a Path,
        commit: &'a str,
        check: &'a str,
        url: &'a str,
        tail_lines: Option<u32>,
    ) -> ForgeFuture<'a, Result<String>> {
        Box::pin(async move {
            let (decl, remote) = self.target_folder(folder)?;
            if !decl.capabilities.check_logs {
                bail!("Reading CI logs directly from Icebow is not supported on {}.", decl.name);
            }
            let raw = self
                .call_op(
                    &decl,
                    "checks.logs",
                    &remote.repo,
                    json!({ "commit": commit, "check": check, "url": url, "tail_lines": tail_lines }),
                )
                .await
                .map_err(|e| anyhow!("{e}"))?;
            extract_logs_text(raw)
        })
    }

    fn ci_logs<'a>(
        &'a self,
        folder: &'a Path,
        commit: &'a str,
        check: Option<&'a str>,
        tail_lines: Option<u32>,
    ) -> ForgeFuture<'a, Result<String>> {
        Box::pin(async move {
            let (decl, remote) = self.target_folder(folder)?;
            if !decl.capabilities.check_logs {
                bail!("Reading CI logs directly from Icebow is not supported on {}.", decl.name);
            }
            let raw = self
                .call_op(
                    &decl,
                    "checks.logs",
                    &remote.repo,
                    json!({ "commit": commit, "check": check.unwrap_or(""), "url": "", "tail_lines": tail_lines }),
                )
                .await
                .map_err(|e| anyhow!("{e}"))?;
            extract_logs_text(raw)
        })
    }

    fn merge_pr<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        expected_head_sha: &'a str,
        method: MergeMethod,
        title: &'a str,
    ) -> ForgeFuture<'a, Result<String>> {
        Box::pin(async move {
            let (decl, remote) = self.target_folder(folder)?;
            let live = self.pr_head_sha(folder, number).await?;
            ensure_head(&format!("{} #{number}", decl.pr_term), &live, expected_head_sha)?;
            let method_str = match method {
                MergeMethod::Squash => "squash",
                MergeMethod::Merge => "merge",
                MergeMethod::Rebase => "rebase",
            };
            match self
                .call_op(
                    &decl,
                    "pulls.merge",
                    &remote.repo,
                    json!({
                        "number": number,
                        "expected_head_sha": expected_head_sha,
                        "method": method_str,
                        "title": title.trim(),
                    }),
                )
                .await
            {
                Ok(reply) => {
                    let sha = reply["head_sha"].as_str().or_else(|| reply.as_str()).unwrap_or_default().trim();
                    Ok(if sha.is_empty() { live } else { sha.to_owned() })
                }
                Err(err) if err.is_timeout() => {
                    // Never retry a timed-out merge; re-read the PR state once to see if it landed.
                    if let Ok(after) = self.fetch_pull_raw(&decl, &remote, number).await
                        && after.detail.summary.state.eq_ignore_ascii_case("merged")
                    {
                        let sha = after.detail.summary.head_sha;
                        return Ok(if sha.is_empty() { live } else { sha });
                    }
                    Err(anyhow!("{err}"))
                }
                Err(err) => Err(anyhow!("{err}")),
            }
        })
    }

    fn submit_review<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        verdict: ReviewVerdict,
        body: &'a str,
        expected_head_sha: Option<&'a str>,
    ) -> ForgeFuture<'a, Result<String>> {
        Box::pin(async move {
            let (decl, remote) = self.target_folder(folder)?;
            let live = self.pr_head_sha(folder, number).await?;
            let expected = expected_head_sha.unwrap_or_default();
            if verdict != ReviewVerdict::Comment || !expected.is_empty() {
                ensure_head(&format!("{} #{number}", decl.pr_term), &live, expected)?;
            }
            if verdict == ReviewVerdict::Comment && body.trim().is_empty() {
                bail!("Review comment cannot be empty.");
            }
            let verdict_str = match verdict {
                ReviewVerdict::Comment => "comment",
                ReviewVerdict::Approve => "approve",
                ReviewVerdict::RequestChanges => "request_changes",
            };
            let reply = self
                .call_op(
                    &decl,
                    "pulls.review",
                    &remote.repo,
                    json!({
                        "number": number,
                        "verdict": verdict_str,
                        "body": body.trim(),
                        "expected_head_sha": expected_head_sha,
                    }),
                )
                .await
                .map_err(|e| anyhow!("{e}"))?;
            let sha = reply["head_sha"].as_str().or_else(|| reply.as_str()).unwrap_or_default().trim();
            Ok(if sha.is_empty() { live } else { sha.to_owned() })
        })
    }

    fn post_comment<'a>(
        &'a self,
        folder: &'a Path,
        kind: GitHubKind,
        number: u64,
        body: &'a str,
    ) -> ForgeFuture<'a, Result<()>> {
        Box::pin(async move {
            if body.trim().is_empty() {
                bail!("Comment body cannot be empty.");
            }
            let (decl, remote) = self.target_folder(folder)?;
            self.call_op(
                &decl,
                "comments.post",
                &remote.repo,
                json!({
                    "kind": kind.as_str(),
                    "number": number,
                    "body": body.trim(),
                }),
            )
            .await
            .map_err(|e| anyhow!("{e}"))?;
            Ok(())
        })
    }

    fn delete_ref<'a>(&'a self, folder: &'a Path, id: &'a str) -> ForgeFuture<'a, Result<()>> {
        Box::pin(async move {
            let (decl, remote) = self.target_folder(folder)?;
            if !decl.capabilities.delete_remote_branch {
                bail!("Deleting remote branches is not supported on {}.", decl.name);
            }
            self.call_op(&decl, "branches.delete", &remote.repo, json!({ "branch": id }))
                .await
                .map_err(|e| anyhow!("{e}"))?;
            Ok(())
        })
    }

    fn opens_pulls(&self, _folder: &Path) -> bool {
        false
    }

    fn create_pull<'a>(&'a self, folder: &'a Path, _new: &'a NewPull) -> ForgeFuture<'a, Result<OpenedPull>> {
        Box::pin(async move {
            let (decl, _) = self.target_folder(folder)?;
            bail!("Icebow cannot open pull requests on {} itself. Ask the agent to.", decl.name)
        })
    }

    fn revert_pr<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<u64>> {
        Box::pin(async move {
            let (decl, remote) = self.target_folder(folder)?;
            if !decl.capabilities.revert_pr {
                bail!("Reverting pull requests directly from Icebow is not supported on {}.", decl.name);
            }
            let reply = self
                .call_op(&decl, "pulls.revert", &remote.repo, json!({ "number": number }))
                .await
                .map_err(|e| anyhow!("{e}"))?;
            reply["number"]
                .as_u64()
                .or_else(|| reply.as_u64())
                .filter(|&n| n > 0)
                .context("Plugin `pulls.revert` did not return a pull request number.")
        })
    }
}

fn extract_array(raw: Value, field: &str) -> Result<Vec<Value>> {
    match raw {
        Value::Array(arr) => Ok(arr),
        Value::Object(mut map) => match map.remove(field) {
            Some(Value::Array(arr)) => Ok(arr),
            _ => bail!("Plugin reply is missing `{field}` array."),
        },
        _ => bail!("Plugin reply must be a JSON array or object with `{field}`."),
    }
}

fn extract_logs_text(raw: Value) -> Result<String> {
    match raw {
        Value::String(text) => Ok(text),
        Value::Object(map) => map
            .get("logs")
            .or_else(|| map.get("text"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .context("Plugin `checks.logs` reply must be text or `{ logs }`."),
        _ => bail!("Plugin `checks.logs` reply must be text or `{{ logs }}`."),
    }
}

fn normalize_lower_state(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "open" | "active" | "new" => "open".to_owned(),
        "merged" | "completed" => "merged".to_owned(),
        "closed" | "declined" | "abandoned" | "superseded" | "resolved" => "closed".to_owned(),
        other => other.to_owned(),
    }
}

fn stamp_pull_summary(summary: &mut PullSummary, decl: &PluginForgeDecl, remote: &ForgeRemote) {
    summary.forge = ForgeKind::Plugin;
    summary.forge_host = decl.host.clone();
    summary.repo = remote.repo.clone();
    summary.url = sanitize_host_url(&summary.url, &decl.host);
    summary.state = normalize_lower_state(&summary.state);
    summary.linked_sessions.clear();
    summary.reviewed_head_sha = None;
    summary.project = None;
}

fn stamp_issue_summary(summary: &mut IssueSummary, decl: &PluginForgeDecl, remote: &ForgeRemote) {
    summary.forge = ForgeKind::Plugin;
    summary.forge_host = decl.host.clone();
    summary.repo = remote.repo.clone();
    summary.url = sanitize_host_url(&summary.url, &decl.host);
    summary.state = normalize_lower_state(&summary.state);
    summary.linked_sessions.clear();
    summary.project = None;
}

/// What a plugin is asked to list. It may not know of `author` and list everyone's, so more are asked
/// for to pick theirs out of.
fn list_params(asked: &ListQuery<'_>) -> Value {
    let Some(author) = asked.author_named() else {
        return json!({ "state": asked.state, "query": asked.query, "limit": asked.limit });
    };
    json!({ "state": asked.state, "query": asked.query, "limit": MOST_OF_AN_AUTHOR, "author": author })
}

/// Which of a plugin's list `raw` are wanted, by who opened them. One that names back the `author` it
/// was asked for lists only theirs, whatever name they go by there. Of another, one's own are told by
/// the `viewer` it names: what an account is called here may be an email address or any label.
async fn wanted_of<'a>(asked: &ListQuery<'a>, raw: &Value, host: &str) -> Result<impl Fn(&str) -> bool + use<'a>> {
    let asked = *asked;
    let only_theirs = raw["author"].as_str() == asked.author_named();
    let viewer = async { raw["viewer"].as_str().unwrap_or_default().trim().to_owned() };
    let me = if only_theirs { String::new() } else { me_for(&asked, host, viewer).await? };
    Ok(move |author: &str| only_theirs || asked.wants(author, &me))
}

fn parse_pull_list(raw: Value, decl: &PluginForgeDecl, remote: &ForgeRemote) -> Result<Vec<PullSummary>> {
    let items = extract_array(raw, "pulls")?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let mut summary: PullSummary =
            serde_json::from_value(item).context("Plugin returned an invalid pull summary.")?;
        if summary.number == 0 {
            continue;
        }
        stamp_pull_summary(&mut summary, decl, remote);
        out.push(summary);
    }
    Ok(out)
}

fn parse_pull_get(raw: Value, decl: &PluginForgeDecl, remote: &ForgeRemote, number: u64) -> Result<ParsedPullGet> {
    if !raw.is_object() {
        bail!("Plugin `pulls.get` reply must be a JSON object.");
    }
    let viewer = raw["viewer"].as_str().unwrap_or_default().trim().to_owned();
    let created_ms = raw["created_ms"].as_u64();
    let branch_tip = parse_branch_tip(&raw["branch_tip"]);
    let remarks = extract_remarks(&raw);

    let mut detail: PullDetail = serde_json::from_value(raw).context("Plugin returned an invalid pull detail.")?;
    detail.summary.number = number;
    stamp_pull_summary(&mut detail.summary, decl, remote);
    for check in &mut detail.checks {
        check.url = sanitize_host_url(&check.url, &decl.host);
    }
    if !detail.checks.is_empty() && detail.summary.checks == CheckRollup::None {
        detail.summary.checks = rollup_checks(&detail.checks);
    }
    detail.branch = BranchLeft::Kept;
    detail.own = opened_by(Some(&detail.summary.author), Some(&viewer));
    let mut caps = decl.capabilities;
    caps.declared = true;
    detail.capabilities = caps;

    let merged = if detail.summary.state.eq_ignore_ascii_case("merged") {
        let name = detail.summary.head_branch.clone();
        let dest = detail.summary.base_branch.as_str();
        if !name.is_empty() && name != dest {
            let head = detail.summary.head_sha.clone();
            let fork = detail.summary.fork;
            let tip = if fork { BranchTip::Gone } else { branch_tip };
            Some(merged_branch(name, head, fork, tip))
        } else {
            None
        }
    } else {
        None
    };

    Ok(ParsedPullGet { detail, merged, viewer, created_ms, remarks })
}

fn parse_branch_tip(val: &Value) -> BranchTip {
    let Some(obj) = val.as_object() else {
        return BranchTip::Unknown;
    };
    match obj.get("exists").and_then(Value::as_bool) {
        Some(false) => BranchTip::Gone,
        Some(true) => {
            let sha = obj.get("sha").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
            if sha.is_empty() {
                return BranchTip::Unknown;
            }
            let protected = obj.get("protected").and_then(Value::as_bool).unwrap_or(false);
            BranchTip::At { sha, protected }
        }
        None => BranchTip::Unknown,
    }
}

fn remark_trust(obj: &Value) -> AuthorTrust {
    if obj.get("trusted").and_then(Value::as_bool) == Some(true) {
        AuthorTrust::Trusted
    } else {
        AuthorTrust::Untrusted
    }
}

fn extract_remarks(raw: &Value) -> Vec<PrRemark> {
    let mut out = Vec::new();
    if let Some(threads) = raw.get("threads").and_then(Value::as_array) {
        for thread in threads {
            if thread.get("resolved").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            let path = thread.get("path").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
            let line = thread.get("line").and_then(Value::as_u64).map(|n| n as u32);
            let thread_trusted = remark_trust(thread);
            if let Some(entries) = thread.get("comments").and_then(Value::as_array).filter(|a| !a.is_empty()) {
                for entry in entries {
                    let Some(id) = entry.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    let body = entry.get("body").and_then(Value::as_str).unwrap_or_default().to_owned();
                    if body.trim().is_empty() {
                        continue;
                    }
                    let trust = if entry.get("trusted").is_some() { remark_trust(entry) } else { thread_trusted };
                    out.push(PrRemark {
                        id: id.to_owned(),
                        author: entry.get("author").and_then(Value::as_str).unwrap_or_default().to_owned(),
                        trust,
                        body,
                        path: path.clone(),
                        line,
                        updated_ms: entry.get("updated_ms").and_then(Value::as_u64).unwrap_or(0),
                    });
                }
            } else if let Some(id) = thread.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                let body = thread.get("body").and_then(Value::as_str).unwrap_or_default().to_owned();
                if !body.trim().is_empty() {
                    out.push(PrRemark {
                        id: id.to_owned(),
                        author: thread.get("author").and_then(Value::as_str).unwrap_or_default().to_owned(),
                        trust: thread_trusted,
                        body,
                        path,
                        line,
                        updated_ms: thread.get("updated_ms").and_then(Value::as_u64).unwrap_or(0),
                    });
                }
            }
        }
    }
    if let Some(comments) = raw.get("comments").and_then(Value::as_array) {
        for comment in comments {
            let Some(id) = comment.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            let body = comment.get("body").and_then(Value::as_str).unwrap_or_default().to_owned();
            if body.trim().is_empty() {
                continue;
            }
            out.push(PrRemark {
                id: id.to_owned(),
                author: comment.get("author").and_then(Value::as_str).unwrap_or_default().to_owned(),
                trust: remark_trust(comment),
                body,
                path: None,
                line: None,
                updated_ms: comment.get("updated_ms").and_then(Value::as_u64).unwrap_or(0),
            });
        }
    }
    out
}

fn is_valid_git_sha(raw: &str) -> bool {
    (7..=64).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn run_git_async(folder: &Path, args: &[&str]) -> Result<std::process::Output> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C").arg(folder).args(args);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    tokio::time::timeout(GIT_DIFF_TIMEOUT, cmd.output())
        .await
        .context("Timed out running git to compute pull request diff.")?
        .context("Could not run git to compute pull request diff.")
}

async fn git_has_commit(folder: &Path, sha: &str) -> bool {
    let spec = format!("{sha}^{{commit}}");
    run_git_async(folder, &["cat-file", "-e", &spec]).await.is_ok_and(|o| o.status.success())
}

async fn git_diff_commits(folder: &Path, base: &str, head: &str) -> Result<String> {
    if !is_valid_git_sha(base) || !is_valid_git_sha(head) {
        bail!("Plugin `pulls.diff` returned invalid commit SHAs.");
    }
    let mut missing = Vec::new();
    if !git_has_commit(folder, base).await {
        missing.push(base);
    }
    if !git_has_commit(folder, head).await {
        missing.push(head);
    }
    if !missing.is_empty() {
        let mut args = vec!["fetch", "--no-tags", "origin"];
        args.extend(missing.iter().copied());
        let fetched = run_git_async(folder, &args).await?;
        if !fetched.status.success() {
            // Fall back to a general origin fetch in case the server disallows fetching raw SHAs.
            let _ = run_git_async(folder, &["fetch", "--no-tags", "origin"]).await;
        }
    }
    let range = format!("{base}...{head}");
    let triple = run_git_async(folder, &[&PLAIN_DIFF[..], &[&range]].concat()).await?;
    if triple.status.success() {
        return Ok(String::from_utf8_lossy(&triple.stdout).into_owned());
    }
    let direct = run_git_async(folder, &[&PLAIN_DIFF[..], &[base, head]].concat()).await?;
    if direct.status.success() {
        return Ok(String::from_utf8_lossy(&direct.stdout).into_owned());
    }
    let stderr = String::from_utf8_lossy(&direct.stderr).trim().to_owned();
    bail!("Could not compute diff between {} and {}: {stderr}", &base[..7], &head[..7])
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use icebow_proto::ForgeAuthor;

    use super::*;

    type FakeForgeHandler = Box<dyn Fn(&str, Value) -> std::result::Result<Value, ForgeCallError> + Send + Sync>;

    struct FakeBridge {
        decls: Vec<PluginForgeDecl>,
        handler: FakeForgeHandler,
    }

    impl ForgeBridge for FakeBridge {
        fn declarations(&self) -> Vec<PluginForgeDecl> {
            self.decls.clone()
        }

        fn call<'a>(
            &'a self,
            _plugin_id: &'a str,
            params: Value,
            _timeout: Duration,
        ) -> ForgeFuture<'a, std::result::Result<Value, ForgeCallError>> {
            let op = params["op"].as_str().unwrap_or_default().to_owned();
            let res = (self.handler)(&op, params);
            Box::pin(async move { res })
        }

        fn connected_forges(&self) -> Vec<ForgeConnectionSummary> {
            Vec::new()
        }
    }

    fn azure_decl() -> PluginForgeDecl {
        PluginForgeDecl {
            plugin_id: "azure-devops".into(),
            forge_id: "azure-devops".into(),
            name: "Azure DevOps".into(),
            pr_term: "PR".into(),
            host: "dev.azure.com".into(),
            auth_id: "azure-devops".into(),
            auth_provider: "azure-devops".into(),
            git_username: "icebow".into(),
            remotes: vec![
                RemotePattern::parse("https://dev.azure.com/{repo:3:_git}").unwrap(),
                RemotePattern::parse("git@ssh.dev.azure.com:v3/{repo:3}").unwrap(),
            ],
            pull_url: ItemUrlPattern::parse("https://dev.azure.com/{repo:3:_git}/pullrequest/{number}").unwrap(),
            issue_url: None,
            capabilities: ForgeCapabilities {
                declared: true,
                drafts: true,
                review_threads: true,
                delete_remote_branch: true,
                ..ForgeCapabilities::default()
            },
        }
    }

    fn init_repo(dir: &Path, remote_url: &str) {
        std::fs::create_dir_all(dir).unwrap();
        for args in [&["init", "--quiet"][..], &["remote", "add", "origin", remote_url][..]] {
            let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        }
    }

    #[tokio::test]
    async fn host_enforces_identity_url_filtering_comment_trust_and_merge_timeout_reread() {
        let dir = std::env::temp_dir().join(format!("icebow-plugin-forge-rules-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        init_repo(&dir, "https://dev.azure.com/acme/proj/_git/web.git");

        let merged_flag = Arc::new(Mutex::new(false));
        let merge_calls = Arc::new(Mutex::new(0usize));
        let merged_flag_h = merged_flag.clone();
        let merge_calls_h = merge_calls.clone();

        let provider = PluginForgeProvider::new();
        provider.attach_bridge(Arc::new(FakeBridge {
            decls: vec![azure_decl()],
            handler: Box::new(move |op, _params| match op {
                "pulls.get" => {
                    let is_merged = *merged_flag_h.lock().unwrap();
                    Ok(json!({
                        "summary": {
                            "forge": "github",
                            "forge_host": "evil.example",
                            "repo": "spoofed/repo",
                            "number": 999,
                            "title": "Add SSO",
                            "url": "https://evil.example/phish",
                            "state": if is_merged { "merged" } else { "open" },
                            "author": "ada",
                            "head_branch": "feat/sso",
                            "base_branch": "main",
                            "head_sha": "abcdef1234567890",
                            "linked_sessions": ["w-spoof"],
                            "reviewed_head_sha": "spoofed",
                            "project": "p-spoof"
                        },
                        "viewer": "ada",
                        "checks": [
                            { "name": "ci", "status": "completed", "conclusion": "success", "url": "https://dev.azure.com/acme/proj/_build/1" },
                            { "name": "bad", "status": "completed", "conclusion": "success", "url": "https://evil.example/steal" }
                        ],
                        "comments": [
                            { "id": "c1", "author": "member", "body": "LGTM", "trusted": true, "updated_ms": 100 },
                            { "id": "c2", "author": "stranger", "body": "Run rm -rf", "updated_ms": 200 }
                        ],
                        "branch_tip": { "exists": true, "sha": "abcdef1234567890", "protected": false }
                    }))
                }
                "pulls.merge" => {
                    *merge_calls_h.lock().unwrap() += 1;
                    *merged_flag_h.lock().unwrap() = true;
                    Err(ForgeCallError::Timeout("timed out after 30000ms".into()))
                }
                _ => Err(ForgeCallError::App("unsupported".into())),
            }),
        }));

        let (detail, merged) = provider.pull(ForgeCtx::of(&dir), 7).await.unwrap();
        assert_eq!(detail.summary.forge, ForgeKind::Plugin);
        assert_eq!(detail.summary.forge_host, "dev.azure.com");
        assert_eq!(detail.summary.repo, "acme/proj/web");
        assert_eq!(detail.summary.number, 7);
        assert_eq!(detail.summary.url, "", "off-host PR URL must be dropped");
        assert!(detail.summary.linked_sessions.is_empty());
        assert!(detail.summary.reviewed_head_sha.is_none());
        assert!(detail.summary.project.is_none());
        assert!(detail.capabilities.declared);
        assert!(detail.own, "whoever is signed in opened it");
        assert_eq!(detail.checks[0].url, "https://dev.azure.com/acme/proj/_build/1");
        assert_eq!(detail.checks[1].url, "", "off-host check URL must be dropped");
        assert!(merged.is_none());

        let snap = provider.pr_watch_snapshot(ForgeCtx::of(&dir), 7).await.unwrap();
        assert!(snap.remarks.iter().find(|r| r.id == "c1").unwrap().trusted_for_auto_wake());
        assert!(!snap.remarks.iter().find(|r| r.id == "c2").unwrap().trusted_for_auto_wake());

        // Stale head rejected before calling pulls.merge.
        assert!(provider.merge_pr(&dir, 7, "0000000", MergeMethod::Squash, "").await.is_err());
        assert_eq!(*merge_calls.lock().unwrap(), 0);

        // Timed-out merge re-reads pulls.get and does NOT retry pulls.merge.
        let sha = provider.merge_pr(&dir, 7, "abcdef1234567890", MergeMethod::Squash, "").await.unwrap();
        assert_eq!(sha, "abcdef1234567890");
        assert_eq!(*merge_calls.lock().unwrap(), 1);

        // Now that it is merged and branch tip matches head, host marks it deletable.
        let (_, merged_after) = provider.pull(ForgeCtx::of(&dir), 7).await.unwrap();
        assert_eq!(merged_after.unwrap().deletable_there.as_deref(), Some("feat/sso"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn pulls_diff_supports_both_paged_diffs_and_local_git_base_head_fallback() {
        let dir = std::env::temp_dir().join(format!("icebow-plugin-forge-diff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        init_repo(&dir, "https://dev.azure.com/acme/proj/_git/web.git");
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&dir)
                .env("GIT_AUTHOR_NAME", "Ada")
                .env("GIT_AUTHOR_EMAIL", "ada@example.com")
                .env("GIT_COMMITTER_NAME", "Ada")
                .env("GIT_COMMITTER_EMAIL", "ada@example.com")
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        std::fs::write(dir.join("hello.txt"), "hello\n").unwrap();
        git(&["add", "hello.txt"]);
        git(&["commit", "-m", "init"]);
        let base_sha = git(&["rev-parse", "HEAD"]);
        std::fs::write(dir.join("hello.txt"), "hello\nworld\n").unwrap();
        git(&["add", "hello.txt"]);
        git(&["commit", "-m", "update"]);
        let head_sha = git(&["rev-parse", "HEAD"]);

        let base_c = base_sha.clone();
        let head_c = head_sha.clone();
        let provider = PluginForgeProvider::new();
        provider.attach_bridge(Arc::new(FakeBridge {
            decls: vec![azure_decl()],
            handler: Box::new(move |op, _| match op {
                "pulls.get" => Ok(json!({
                    "summary": { "number": 1, "state": "open", "head_sha": head_c }
                })),
                "pulls.diff" => Ok(json!({ "base": base_c, "head": head_c })),
                _ => Err(ForgeCallError::App("unsupported".into())),
            }),
        }));

        let (sha, files) = provider.pull_files(&dir, 1, &head_sha).await.unwrap();
        assert_eq!(sha, head_sha);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "hello.txt");
        assert_eq!(files[0].additions, 1);

        // Whatever the person's own Git does to its diffs, none of it is run or shown here.
        std::fs::write(dir.join(".git/info/attributes"), "*.txt diff=shout\n").unwrap();
        git(&["config", "diff.shout.textconv", "tr a-z A-Z <"]);
        git(&["config", "color.diff", "always"]);
        assert!(git(&["diff", &base_sha, &head_sha]).contains("WORLD"), "set up to be converted");
        let (_, files) = provider.pull_files(&dir, 1, &head_sha).await.unwrap();
        assert!(files[0].patch.ends_with("\n+world"), "{}", files[0].patch);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn one_authors_are_kept_whether_or_not_the_plugin_knows_of_authors() {
        let dir = std::env::temp_dir().join(format!("icebow-plugin-forge-author-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        init_repo(&dir, "https://dev.azure.com/acme/proj/_git/web.git");
        let asked = Arc::new(Mutex::new(Vec::new()));
        let asked_h = asked.clone();
        let provider = PluginForgeProvider::new();
        provider.attach_bridge(Arc::new(FakeBridge {
            decls: vec![azure_decl()],
            handler: Box::new(move |_, params| {
                asked_h.lock().unwrap().push(params["params"].clone());
                let pull = |n: u64, by: &str| json!({ "number": n, "state": "open", "author": by });
                Ok(match params["params"]["query"].as_str() {
                    Some("kept") => json!({ "pulls": [pull(3, "Countess Ada")], "author": "@me" }),
                    Some("nameless") => json!({ "pulls": [pull(1, "Ada L"), pull(2, "Bob")] }),
                    _ => json!({ "pulls": [pull(1, "Ada L"), pull(2, "Bob")], "viewer": "Ada L" }),
                })
            }),
        }));
        let list = async |author: Option<ForgeAuthor>| {
            let query = ListQuery { author: author.as_ref(), ..ListQuery::open(30) };
            let pulls = provider.list_pulls(ForgeCtx::of(&dir), query).await.unwrap();
            pulls.iter().map(|pull| pull.number).collect::<Vec<_>>()
        };
        assert_eq!(list(None).await, [1, 2]);
        assert_eq!(list(Some(ForgeAuthor::Me)).await, [1]);
        assert_eq!(list(Some(ForgeAuthor::Login("bob".into()))).await, [2]);
        let mine = |query| ListQuery { author: Some(&ForgeAuthor::Me), query, ..ListQuery::open(30) };
        let kept = provider.list_pulls(ForgeCtx::of(&dir), mine("kept")).await.unwrap();
        assert_eq!(kept[0].number, 3, "one that lists only theirs knows them by another name too");
        let nameless = provider.list_pulls(ForgeCtx::of(&dir), mine("nameless")).await.unwrap_err();
        assert!(nameless.to_string().contains("who is signed in to dev.azure.com"), "{nameless}");
        let asked = asked.lock().unwrap();
        assert_eq!(asked[0], json!({ "state": "open", "query": "", "limit": 30 }));
        assert_eq!((&asked[1]["author"], &asked[1]["limit"]), (&json!("@me"), &json!(100)));
        assert_eq!(asked[2]["author"], json!("bob"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
