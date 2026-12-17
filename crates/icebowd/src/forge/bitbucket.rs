//! Built-in Bitbucket Cloud `ForgeProvider` speaking Bitbucket REST API 2.0 over `reqwest`.
//!
//! Supports both Bearer tokens (Repository/Workspace Access Tokens & OAuth) and `username:app_password`
//! HTTP Basic credentials stored in Icebow's OS Keychain [`ForgeConnections`] vault.

use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    BranchLeft, CheckItem, CheckRollup, ForgeCapabilities, ForgeKind, ForgeRemote, GitHubComment, GitHubKind,
    IssueDetail, IssueSummary, MergeMethod, Mergeability, OpenPull, PullDetail, PullFile, PullRequest, PullSummary,
    ReviewDecision, ReviewThread, ReviewVerdict,
};
use reqwest::StatusCode;
use serde_json::{Value, json};

use super::{
    ForgeCtx, ForgeFuture, ForgeProvider,
    auth::ForgeConnections,
    gitlab::{encode_path_segment, parse_iso_ms, parse_iso_ms_opt, split_git_remote},
};
use crate::{
    files::{
        self, BranchPr, PrLinkMeta,
        github::{AuthorTrust, MergedBranch, PrRemark, PrSnapshot, QuotaStatus, rollup_checks},
    },
    http,
};

const API_TIMEOUT: Duration = Duration::from_secs(20);
const MUTATE_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) struct BitbucketProvider {
    connections: Arc<ForgeConnections>,
    /// Optional explicit API origin override (e.g. `http://127.0.0.1:<port>`) for hermetic tests.
    api_base_override: Option<String>,
}

impl BitbucketProvider {
    pub(crate) fn new(connections: Arc<ForgeConnections>) -> Self {
        Self { connections, api_base_override: None }
    }

    #[cfg(test)]
    pub(crate) fn with_api_base(connections: Arc<ForgeConnections>, api_base: impl Into<String>) -> Self {
        Self { connections, api_base_override: Some(api_base.into()) }
    }

    pub(crate) fn is_bitbucket_host(&self, host: &str) -> bool {
        let lower = host.trim().to_ascii_lowercase();
        lower == "bitbucket.org" || self.connections.kind_for_host(&lower) == Some(ForgeKind::Bitbucket)
    }

    pub(crate) fn parse_remote(&self, url: &str) -> Option<ForgeRemote> {
        let (host, repo) = split_git_remote(url)?;
        if repo.matches('/').count() != 1 || !self.is_bitbucket_host(&host) {
            return None;
        }
        Some(ForgeRemote { kind: ForgeKind::Bitbucket, host, repo })
    }

    pub(crate) fn detect_remote(&self, folder: &Path) -> Option<ForgeRemote> {
        let origin = files::git_output(folder, &["remote", "get-url", "origin"])?;
        self.parse_remote(&origin)
    }

    /// Parses a Bitbucket PR (`/pull-requests/<id>`) or issue (`/issues/<id>`) URL.
    pub(crate) fn parse_item_url_remote(&self, url: &str) -> Option<(ForgeRemote, GitHubKind, u64)> {
        let trimmed = url.trim().trim_matches(|c: char| {
            matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | '.' | ';' | ':')
        });
        let rest = trimmed.strip_prefix("https://").or_else(|| trimmed.strip_prefix("http://"))?;
        let rest = rest.split(['?', '#']).next()?;
        let (host_raw, path) = rest.split_once('/')?;
        let host = host_raw.to_ascii_lowercase();
        if !self.is_bitbucket_host(&host) {
            return None;
        }
        let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
        if segs.len() < 4 || segs[0].is_empty() || segs[1].is_empty() {
            return None;
        }
        let item_kind = match segs[2] {
            "pull-requests" => GitHubKind::PullRequest,
            "issues" => GitHubKind::Issue,
            _ => return None,
        };
        let number: u64 = segs[3].parse().ok()?;
        if number == 0 {
            return None;
        }
        Some((ForgeRemote { kind: ForgeKind::Bitbucket, host, repo: format!("{}/{}", segs[0], segs[1]) }, item_kind, number))
    }

    fn resolve_target(&self, folder: &Path, explicit_repo: &str) -> Result<ForgeRemote> {
        if let Some(detected) = self.detect_remote(folder) {
            if explicit_repo.trim().is_empty() {
                return Ok(detected);
            }
            return Ok(ForgeRemote {
                kind: ForgeKind::Bitbucket,
                host: detected.host,
                repo: explicit_repo.trim().to_owned(),
            });
        }
        let repo = explicit_repo.trim();
        if repo.is_empty() {
            bail!("This repository does not have a Bitbucket origin remote.");
        }
        Ok(ForgeRemote { kind: ForgeKind::Bitbucket, host: "bitbucket.org".to_owned(), repo: repo.to_owned() })
    }

    fn api_base(&self) -> String {
        if let Some(base) = &self.api_base_override {
            return format!("{}/2.0", base.trim_end_matches('/'));
        }
        if let Ok(env_base) = std::env::var("ICEBOW_BITBUCKET_API_URL")
            && !env_base.trim().is_empty()
        {
            return format!("{}/2.0", env_base.trim().trim_end_matches('/'));
        }
        "https://api.bitbucket.org/2.0".to_owned()
    }

    fn require_token(&self, host: &str) -> Result<String> {
        self.connections.token_for(ForgeKind::Bitbucket, host).with_context(|| {
            format!(
                "Bitbucket token is not configured for {host}. Add an Access Token (or username:app_password) in Settings \u{2192} Connections."
            )
        })
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder, token: &str) -> reqwest::RequestBuilder {
        if let Some((user, pass)) = token.split_once(':') {
            req.basic_auth(user, Some(pass))
        } else {
            req.bearer_auth(token)
        }
    }

    async fn api_json(
        &self,
        host: &str,
        method: reqwest::Method,
        path_and_query: &str,
        body: Option<Value>,
        timeout: Duration,
    ) -> Result<Value> {
        let token = self.require_token(host)?;
        let url = format!("{}{path_and_query}", self.api_base());
        let client = http::client(timeout)?;
        let mut req = self.apply_auth(client.request(method, &url), &token).header("Accept", "application/json");
        if let Some(payload) = body {
            req = req.json(&payload);
        }
        let resp = req.send().await.with_context(|| format!("Could not reach Bitbucket ({host})."))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let msg = extract_bb_error(&text).unwrap_or_else(|| format!("Bitbucket HTTP {}", status.as_u16()));
            bail!("{msg}");
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).context("Bitbucket returned unexpected JSON.")
    }

    async fn api_text(&self, host: &str, path_and_query: &str, timeout: Duration) -> Result<String> {
        let token = self.require_token(host)?;
        let url = format!("{}{path_and_query}", self.api_base());
        let client = http::client(timeout)?;
        let resp = self
            .apply_auth(client.get(&url), &token)
            .send()
            .await
            .with_context(|| format!("Could not reach Bitbucket ({host})."))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let msg = extract_bb_error(&text).unwrap_or_else(|| format!("Bitbucket HTTP {}", status.as_u16()));
            bail!("{msg}");
        }
        Ok(text)
    }

    async fn fetch_pr_raw(&self, remote: &ForgeRemote, number: u64) -> Result<Value> {
        let (ws, slug) = split_workspace_repo(&remote.repo)?;
        self.api_json(
            &remote.host,
            reqwest::Method::GET,
            &format!("/repositories/{ws}/{slug}/pullrequests/{number}"),
            None,
            API_TIMEOUT,
        )
        .await
    }

    async fn fetch_statuses(&self, remote: &ForgeRemote, number: u64) -> Vec<CheckItem> {
        let Ok((ws, slug)) = split_workspace_repo(&remote.repo) else { return Vec::new() };
        let Ok(v) = self
            .api_json(
                &remote.host,
                reqwest::Method::GET,
                &format!("/repositories/{ws}/{slug}/pullrequests/{number}/statuses?pagelen=50"),
                None,
                API_TIMEOUT,
            )
            .await
        else {
            return Vec::new();
        };
        parse_statuses(&v)
    }

    async fn fetch_comments(&self, remote: &ForgeRemote, number: u64) -> Vec<Value> {
        let Ok((ws, slug)) = split_workspace_repo(&remote.repo) else { return Vec::new() };
        self.api_json(
            &remote.host,
            reqwest::Method::GET,
            &format!("/repositories/{ws}/{slug}/pullrequests/{number}/comments?pagelen=100"),
            None,
            API_TIMEOUT,
        )
        .await
        .ok()
        .and_then(|v| v["values"].as_array().cloned())
        .unwrap_or_default()
    }

    async fn fetch_viewer_login(&self, host: &str) -> String {
        self.api_json(host, reqwest::Method::GET, "/user", None, API_TIMEOUT)
            .await
            .ok()
            .and_then(|v| {
                v["nickname"]
                    .as_str()
                    .or_else(|| v["username"].as_str())
                    .or_else(|| v["display_name"].as_str())
                    .map(str::to_owned)
            })
            .unwrap_or_default()
    }

    async fn branch_exists(&self, remote: &ForgeRemote, branch: &str) -> bool {
        let Ok(token) = self.require_token(&remote.host) else { return false };
        let Ok((ws, slug)) = split_workspace_repo(&remote.repo) else { return false };
        let b = encode_path_segment(branch);
        let url = format!("{}/repositories/{ws}/{slug}/refs/branches/{b}", self.api_base());
        let Ok(client) = http::client(API_TIMEOUT) else { return false };
        let Ok(resp) = self.apply_auth(client.get(&url), &token).send().await else { return false };
        resp.status().is_success() && resp.status() != StatusCode::NOT_FOUND
    }

    async fn author_trust(
        &self,
        remote: &ForgeRemote,
        account_id: Option<&str>,
        cache: &mut HashMap<String, AuthorTrust>,
    ) -> AuthorTrust {
        let Some(id) = account_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return AuthorTrust::Untrusted;
        };
        if let Some(&cached) = cache.get(id) {
            return cached;
        }
        let Ok((ws, _)) = split_workspace_repo(&remote.repo) else {
            return AuthorTrust::Untrusted;
        };
        let q = encode_path_segment(&format!("user.account_id=\"{id}\""));
        let trust = match self
            .api_json(
                &remote.host,
                reqwest::Method::GET,
                &format!("/workspaces/{ws}/members?q={q}"),
                None,
                API_TIMEOUT,
            )
            .await
        {
            Ok(v) if v["values"].as_array().is_some_and(|arr| !arr.is_empty()) => AuthorTrust::Trusted,
            _ => AuthorTrust::Untrusted,
        };
        cache.insert(id.to_owned(), trust);
        trust
    }

    async fn merged_branch_from_pr(&self, remote: &ForgeRemote, pr: &Value) -> Option<MergedBranch> {
        if !pr["state"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("MERGED")) {
            return None;
        }
        let name = pr["source"]["branch"]["name"].as_str().unwrap_or_default().to_owned();
        let dest = pr["destination"]["branch"]["name"].as_str().unwrap_or_default();
        if name.is_empty() || name == dest {
            return None;
        }
        let head = pr_head_sha(pr);
        let fork = pr_is_fork(pr);
        let (there, deletable_there) = if fork {
            (false, None)
        } else if self.branch_exists(remote, &name).await {
            (true, Some(name.clone()))
        } else {
            (false, None)
        };
        Some(MergedBranch { name, head, fork, there, deletable_there })
    }
}

impl ForgeProvider for BitbucketProvider {
    fn parse_repo_slug(&self, url: &str) -> Option<String> {
        self.parse_remote(url).map(|r| r.repo)
    }

    fn repo_slug(&self, folder: &Path) -> Option<String> {
        self.detect_remote(folder).map(|r| r.repo)
    }

    fn parse_item_url(&self, url: &str) -> Option<(String, GitHubKind, u64)> {
        self.parse_item_url_remote(url).map(|(r, kind, num)| (r.repo, kind, num))
    }

    fn extract_pull_urls(&self, text: &str) -> Vec<(String, u64)> {
        let mut found: Vec<(String, u64)> = Vec::new();
        for token in text.split_whitespace() {
            if let Some((remote, GitHubKind::PullRequest, num)) = self.parse_item_url_remote(token)
                && !found.iter().any(|(r, n)| *n == num && r.eq_ignore_ascii_case(&remote.repo))
            {
                found.push((remote.repo, num));
            }
        }
        found
    }

    fn check_quota<'a>(&'a self, _home: &'a Path, _folder: &'a Path) -> ForgeFuture<'a, Option<QuotaStatus>> {
        Box::pin(async { None })
    }

    fn branch_pr<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, Option<BranchPr>> {
        Box::pin(async move {
            let remote = self.detect_remote(folder)?;
            let (ws, slug) = split_workspace_repo(&remote.repo).ok()?;
            let q = encode_path_segment(&format!("source.branch.name=\"{branch}\""));
            let list = self
                .api_json(
                    &remote.host,
                    reqwest::Method::GET,
                    &format!("/repositories/{ws}/{slug}/pullrequests?state=OPEN&state=MERGED&q={q}&pagelen=5"),
                    None,
                    API_TIMEOUT,
                )
                .await
                .ok()?;
            let newest = list["values"].as_array()?.first();
            Some(parse_branch_pr(newest))
        })
    }

    fn delete_merged_ref<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, bool> {
        Box::pin(async move {
            let Some(remote) = self.detect_remote(folder) else { return false };
            let Ok((ws, slug)) = split_workspace_repo(&remote.repo) else { return false };
            let q = encode_path_segment(&format!("source.branch.name=\"{branch}\""));
            let Ok(list) = self
                .api_json(
                    &remote.host,
                    reqwest::Method::GET,
                    &format!("/repositories/{ws}/{slug}/pullrequests?state=MERGED&q={q}&pagelen=1"),
                    None,
                    API_TIMEOUT,
                )
                .await
            else {
                return false;
            };
            let Some(pr) = list["values"].as_array().and_then(|a| a.first()) else { return false };
            let Some(merged) = self.merged_branch_from_pr(&remote, pr).await else { return false };
            if merged.fork {
                return false;
            }
            if let Some(ref_name) = &merged.deletable_there
                && self.delete_ref(folder, ref_name).await.is_ok()
            {
                return true;
            }
            !merged.there
        })
    }

    fn open_pulls<'a>(&'a self, folder: &'a Path) -> ForgeFuture<'a, Vec<OpenPull>> {
        Box::pin(async move {
            let Some(remote) = self.detect_remote(folder) else { return Vec::new() };
            let Ok((ws, slug)) = split_workspace_repo(&remote.repo) else { return Vec::new() };
            let Ok(list) = self
                .api_json(
                    &remote.host,
                    reqwest::Method::GET,
                    &format!("/repositories/{ws}/{slug}/pullrequests?state=OPEN&pagelen=30"),
                    None,
                    API_TIMEOUT,
                )
                .await
            else {
                return Vec::new();
            };
            list["values"]
                .as_array()
                .map(|arr| arr.iter().filter_map(parse_open_pull).collect())
                .unwrap_or_default()
        })
    }

    fn list_pulls<'a>(
        &'a self,
        folder: &'a Path,
        state: &'a str,
        query: &'a str,
    ) -> ForgeFuture<'a, Result<Vec<PullSummary>>> {
        Box::pin(async move {
            let remote = self.resolve_target(folder, "")?;
            let (ws, slug) = split_workspace_repo(&remote.repo)?;
            let state_qs = match state {
                "all" => "state=OPEN&state=MERGED&state=DECLINED",
                "merged" => "state=MERGED",
                "closed" => "state=DECLINED",
                _ => "state=OPEN",
            };
            let mut path = format!("/repositories/{ws}/{slug}/pullrequests?{state_qs}&pagelen=30");
            if !query.trim().is_empty() {
                let escaped = query.trim().replace('"', "\\\"");
                path.push_str("&q=");
                path.push_str(&encode_path_segment(&format!("title ~ \"{escaped}\"")));
            }
            let list = self.api_json(&remote.host, reqwest::Method::GET, &path, None, API_TIMEOUT).await?;
            Ok(list["values"]
                .as_array()
                .map(|arr| arr.iter().filter_map(|v| parse_pull_summary(v, &remote)).collect())
                .unwrap_or_default())
        })
    }

    fn list_issues<'a>(
        &'a self,
        folder: &'a Path,
        state: &'a str,
        query: &'a str,
    ) -> ForgeFuture<'a, Result<Vec<IssueSummary>>> {
        Box::pin(async move {
            let remote = self.resolve_target(folder, "")?;
            let (ws, slug) = split_workspace_repo(&remote.repo)?;
            let mut filters = Vec::new();
            match state {
                "closed" => filters.push("(state = \"resolved\" OR state = \"closed\")".to_owned()),
                "all" => {}
                _ => filters.push("(state = \"new\" OR state = \"open\")".to_owned()),
            }
            if !query.trim().is_empty() {
                let escaped = query.trim().replace('"', "\\\"");
                filters.push(format!("title ~ \"{escaped}\""));
            }
            let mut path = format!("/repositories/{ws}/{slug}/issues?pagelen=30");
            if !filters.is_empty() {
                path.push_str("&q=");
                path.push_str(&encode_path_segment(&filters.join(" AND ")));
            }
            let list = self.api_json(&remote.host, reqwest::Method::GET, &path, None, API_TIMEOUT).await?;
            Ok(list["values"]
                .as_array()
                .map(|arr| arr.iter().filter_map(|v| parse_issue_summary(v, &remote)).collect())
                .unwrap_or_default())
        })
    }

    fn pull<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<(PullDetail, Option<MergedBranch>)>> {
        Box::pin(async move {
            let remote = self.resolve_target(folder, "")?;
            let pr = self.fetch_pr_raw(&remote, number).await?;
            let mut summary = parse_pull_summary(&pr, &remote).context("Bitbucket returned an invalid pull request.")?;
            let (checks, raw_comments, merged) = tokio::join!(
                self.fetch_statuses(&remote, number),
                self.fetch_comments(&remote, number),
                self.merged_branch_from_pr(&remote, &pr),
            );
            if !checks.is_empty() {
                summary.checks = rollup_checks(&checks);
            }
            let (threads, comments) = split_comments(&raw_comments);
            summary.comment_count = comments.len() as u32 + threads.iter().filter(|t| !t.resolved).count() as u32;
            let detail = PullDetail {
                summary,
                body: pr["description"].as_str().unwrap_or_default().to_owned(),
                additions: 0,
                deletions: 0,
                changed_files: 0,
                checks,
                threads,
                comments,
                allowed_merge_methods: vec![MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase],
                branch: BranchLeft::Kept,
                capabilities: ForgeCapabilities::bitbucket(),
            };
            Ok((detail, merged))
        })
    }

    fn issue_detail<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<IssueDetail>> {
        Box::pin(async move {
            let remote = self.resolve_target(folder, "")?;
            let (ws, slug) = split_workspace_repo(&remote.repo)?;
            let issue = self
                .api_json(
                    &remote.host,
                    reqwest::Method::GET,
                    &format!("/repositories/{ws}/{slug}/issues/{number}"),
                    None,
                    API_TIMEOUT,
                )
                .await?;
            let summary = parse_issue_summary(&issue, &remote).context("Bitbucket returned an invalid issue.")?;
            let raw_comments = self
                .api_json(
                    &remote.host,
                    reqwest::Method::GET,
                    &format!("/repositories/{ws}/{slug}/issues/{number}/comments?pagelen=100"),
                    None,
                    API_TIMEOUT,
                )
                .await
                .ok()
                .and_then(|v| v["values"].as_array().cloned())
                .unwrap_or_default();
            let comments = raw_comments.iter().filter_map(parse_comment).collect();
            Ok(IssueDetail {
                summary,
                body: issue["content"]["raw"].as_str().unwrap_or_default().to_owned(),
                comments,
            })
        })
    }

    fn pull_link_meta<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrLinkMeta>> {
        Box::pin(async move {
            let remote = self.resolve_target(ctx.folder, ctx.repo).ok()?;
            let pr = self.fetch_pr_raw(&remote, number).await.ok()?;
            let viewer = self.fetch_viewer_login(&remote.host).await;
            let author = pr_author_name(&pr);
            let authored_by_viewer = !viewer.is_empty() && author.eq_ignore_ascii_case(&viewer);
            Some(PrLinkMeta {
                repo: remote.repo,
                number,
                title: pr["title"].as_str().unwrap_or_default().to_owned(),
                url: pr["links"]["html"]["href"].as_str().unwrap_or_default().to_owned(),
                state: normalize_bb_state(pr["state"].as_str().unwrap_or("OPEN")),
                head_sha: pr_head_sha(&pr),
                head_ref: pr["source"]["branch"]["name"].as_str().unwrap_or_default().to_owned(),
                draft: pr["draft"].as_bool().unwrap_or(false),
                created_ms: pr["created_on"].as_str().and_then(parse_iso_ms_opt),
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
            let remote = self.resolve_target(folder, "")?;
            let pr = self.fetch_pr_raw(&remote, number).await?;
            let live = pr_head_sha(&pr);
            if !expected_head.is_empty() && !live.is_empty() && live != expected_head {
                let short = live.get(..7).unwrap_or(&live);
                bail!("PR #{number} moved to {short}. Refresh to inspect the latest diff.");
            }
            let (ws, slug) = split_workspace_repo(&remote.repo)?;
            let diffstat = self
                .api_json(
                    &remote.host,
                    reqwest::Method::GET,
                    &format!("/repositories/{ws}/{slug}/pullrequests/{number}/diffstat?pagelen=100"),
                    None,
                    API_TIMEOUT,
                )
                .await?;
            let raw_diff = self
                .api_text(&remote.host, &format!("/repositories/{ws}/{slug}/pullrequests/{number}/diff"), API_TIMEOUT)
                .await
                .unwrap_or_default();
            let patches = split_unified_diff_by_path(&raw_diff);
            let files: Vec<PullFile> = diffstat["values"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|entry| {
                            let path = entry["new"]["path"]
                                .as_str()
                                .or_else(|| entry["old"]["path"].as_str())?
                                .to_owned();
                            let patch = patches.get(&path).cloned().unwrap_or_default();
                            Some(PullFile {
                                path,
                                status: entry["status"].as_str().unwrap_or("modified").to_owned(),
                                additions: entry["lines_added"].as_u64().unwrap_or(0) as u32,
                                deletions: entry["lines_removed"].as_u64().unwrap_or(0) as u32,
                                patch,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Ok((live, files))
        })
    }

    fn pr_watch_snapshot<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrSnapshot>> {
        Box::pin(async move {
            let remote = self.resolve_target(ctx.folder, ctx.repo).ok()?;
            let pr = self.fetch_pr_raw(&remote, number).await.ok()?;
            let (checks, raw_comments, viewer) = tokio::join!(
                self.fetch_statuses(&remote, number),
                self.fetch_comments(&remote, number),
                self.fetch_viewer_login(&remote.host),
            );
            let mut trust_cache: HashMap<String, AuthorTrust> = HashMap::new();
            let mut remarks = Vec::new();
            for comment in &raw_comments {
                if comment["deleted"].as_bool().unwrap_or(false) || comment["resolution"].is_object() {
                    continue;
                }
                let Some(id) = comment["id"].as_u64().map(|n| n.to_string()) else { continue };
                let body = comment["content"]["raw"].as_str().unwrap_or_default().to_owned();
                if body.trim().is_empty() {
                    continue;
                }
                let author = user_name(&comment["user"]);
                let account_id = comment["user"]["account_id"].as_str();
                let trust = self.author_trust(&remote, account_id, &mut trust_cache).await;
                let path = comment["inline"]["path"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
                let line = comment["inline"]["to"]
                    .as_u64()
                    .or_else(|| comment["inline"]["from"].as_u64())
                    .map(|n| n as u32);
                remarks.push(PrRemark {
                    id,
                    author,
                    trust,
                    body,
                    path,
                    line,
                    updated_ms: parse_iso_ms(comment["updated_on"].as_str()),
                });
            }
            let state = match pr["state"].as_str().unwrap_or("OPEN").to_ascii_uppercase().as_str() {
                "MERGED" => "MERGED",
                "DECLINED" | "SUPERSEDED" => "CLOSED",
                _ => "OPEN",
            }
            .to_owned();
            Some(PrSnapshot {
                number,
                state,
                url: pr["links"]["html"]["href"].as_str().unwrap_or_default().to_owned(),
                head_sha: pr_head_sha(&pr),
                base_branch: pr["destination"]["branch"]["name"].as_str().unwrap_or("main").to_owned(),
                mergeable: Mergeability::Unknown,
                review_decision: parse_participants_decision(&pr),
                viewer,
                checks,
                remarks,
            })
        })
    }

    fn pr_head_sha<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<String>> {
        Box::pin(async move {
            let remote = self.resolve_target(folder, "")?;
            let pr = self.fetch_pr_raw(&remote, number).await?;
            let sha = pr_head_sha(&pr);
            if sha.is_empty() {
                bail!("Bitbucket did not report a head commit SHA for PR #{number}.");
            }
            Ok(sha)
        })
    }

    fn merged_branch<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<Option<MergedBranch>>> {
        Box::pin(async move {
            let remote = self.resolve_target(folder, "")?;
            let pr = self.fetch_pr_raw(&remote, number).await?;
            Ok(self.merged_branch_from_pr(&remote, &pr).await)
        })
    }

    fn check_logs<'a>(
        &'a self,
        _folder: &'a Path,
        _commit: &'a str,
        _check: &'a str,
        _url: &'a str,
        _tail_lines: Option<u32>,
    ) -> ForgeFuture<'a, Result<String>> {
        Box::pin(async { bail!("Reading CI logs directly from Icebow is not supported on Bitbucket yet.") })
    }

    fn ci_logs<'a>(
        &'a self,
        _folder: &'a Path,
        _commit: &'a str,
        _check: Option<&'a str>,
        _tail_lines: Option<u32>,
    ) -> ForgeFuture<'a, Result<String>> {
        Box::pin(async { bail!("Reading CI logs directly from Icebow is not supported on Bitbucket yet.") })
    }

    fn merge_pr<'a>(
        &'a self,
        folder: &'a Path,
        number: u64,
        expected_head_sha: &'a str,
        method: MergeMethod,
    ) -> ForgeFuture<'a, Result<String>> {
        Box::pin(async move {
            let remote = self.resolve_target(folder, "")?;
            let live = self.pr_head_sha(folder, number).await?;
            if !expected_head_sha.is_empty() && live != expected_head_sha {
                let short = live.get(..7).unwrap_or(&live);
                bail!("PR #{number} moved to {short} since you viewed it. Refresh before merging.");
            }
            let (ws, slug) = split_workspace_repo(&remote.repo)?;
            let strategy = match method {
                MergeMethod::Squash => "squash",
                MergeMethod::Merge => "merge_commit",
                MergeMethod::Rebase => "fast_forward",
            };
            let merged = self
                .api_json(
                    &remote.host,
                    reqwest::Method::POST,
                    &format!("/repositories/{ws}/{slug}/pullrequests/{number}/merge"),
                    Some(json!({ "merge_strategy": strategy })),
                    MUTATE_TIMEOUT,
                )
                .await?;
            let sha = pr_head_sha(&merged);
            Ok(if sha.is_empty() { live } else { sha })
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
            let remote = self.resolve_target(folder, "")?;
            let live = self.pr_head_sha(folder, number).await?;
            if let Some(expected) = expected_head_sha.filter(|s| !s.is_empty())
                && live != expected
            {
                let short = live.get(..7).unwrap_or(&live);
                bail!("PR #{number} moved to {short} since you reviewed it. Refresh first.");
            }
            let (ws, slug) = split_workspace_repo(&remote.repo)?;
            match verdict {
                ReviewVerdict::Approve => {
                    self.api_json(
                        &remote.host,
                        reqwest::Method::POST,
                        &format!("/repositories/{ws}/{slug}/pullrequests/{number}/approve"),
                        None,
                        MUTATE_TIMEOUT,
                    )
                    .await?;
                    if !body.trim().is_empty() {
                        self.post_comment(folder, GitHubKind::PullRequest, number, body.trim()).await?;
                    }
                }
                ReviewVerdict::RequestChanges => {
                    self.api_json(
                        &remote.host,
                        reqwest::Method::POST,
                        &format!("/repositories/{ws}/{slug}/pullrequests/{number}/request-changes"),
                        None,
                        MUTATE_TIMEOUT,
                    )
                    .await?;
                    if !body.trim().is_empty() {
                        self.post_comment(folder, GitHubKind::PullRequest, number, body.trim()).await?;
                    }
                }
                ReviewVerdict::Comment => {
                    if body.trim().is_empty() {
                        bail!("Review comment cannot be empty.");
                    }
                    self.post_comment(folder, GitHubKind::PullRequest, number, body.trim()).await?;
                }
            }
            Ok(live)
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
            let remote = self.resolve_target(folder, "")?;
            let (ws, slug) = split_workspace_repo(&remote.repo)?;
            let resource = match kind {
                GitHubKind::Issue => "issues",
                _ => "pullrequests",
            };
            self.api_json(
                &remote.host,
                reqwest::Method::POST,
                &format!("/repositories/{ws}/{slug}/{resource}/{number}/comments"),
                Some(json!({ "content": { "raw": body.trim() } })),
                MUTATE_TIMEOUT,
            )
            .await?;
            Ok(())
        })
    }

    fn delete_ref<'a>(&'a self, folder: &'a Path, id: &'a str) -> ForgeFuture<'a, Result<()>> {
        Box::pin(async move {
            let remote = self.resolve_target(folder, "")?;
            let (ws, slug) = split_workspace_repo(&remote.repo)?;
            let b = encode_path_segment(id);
            self.api_json(
                &remote.host,
                reqwest::Method::DELETE,
                &format!("/repositories/{ws}/{slug}/refs/branches/{b}"),
                None,
                MUTATE_TIMEOUT,
            )
            .await?;
            Ok(())
        })
    }

    fn revert_pr<'a>(&'a self, _folder: &'a Path, _number: u64) -> ForgeFuture<'a, Result<u64>> {
        Box::pin(async { bail!("Reverting pull requests directly from Icebow is not supported on Bitbucket yet.") })
    }
}

fn split_workspace_repo(repo: &str) -> Result<(&str, &str)> {
    repo.split_once('/')
        .filter(|(w, s)| !w.is_empty() && !s.is_empty() && !s.contains('/'))
        .with_context(|| format!("Invalid Bitbucket repository `{repo}` (expected workspace/repo)."))
}

fn extract_bb_error(text: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text).ok()?;
    v["error"]["message"].as_str().or_else(|| v["message"].as_str()).map(str::to_owned)
}

fn pr_head_sha(pr: &Value) -> String {
    pr["source"]["commit"]["hash"].as_str().unwrap_or_default().to_owned()
}

fn pr_is_fork(pr: &Value) -> bool {
    match (pr["source"]["repository"]["full_name"].as_str(), pr["destination"]["repository"]["full_name"].as_str()) {
        (Some(src), Some(dst)) => !src.eq_ignore_ascii_case(dst),
        _ => false,
    }
}

fn user_name(u: &Value) -> String {
    u["nickname"]
        .as_str()
        .or_else(|| u["username"].as_str())
        .or_else(|| u["display_name"].as_str())
        .unwrap_or_default()
        .to_owned()
}

fn pr_author_name(pr: &Value) -> String {
    user_name(&pr["author"])
}

fn normalize_bb_state(raw: &str) -> String {
    match raw.trim().to_ascii_uppercase().as_str() {
        "OPEN" | "NEW" => "open".to_owned(),
        "MERGED" => "merged".to_owned(),
        "DECLINED" | "SUPERSEDED" | "CLOSED" | "RESOLVED" => "closed".to_owned(),
        other => other.to_ascii_lowercase(),
    }
}

fn parse_participants_decision(pr: &Value) -> ReviewDecision {
    let participants = pr["participants"].as_array().map(Vec::as_slice).unwrap_or_default();
    if participants.iter().any(|p| p["state"].as_str() == Some("changes_requested")) {
        ReviewDecision::ChangesRequested
    } else if participants.iter().any(|p| p["approved"].as_bool().unwrap_or(false)) {
        ReviewDecision::Approved
    } else {
        ReviewDecision::None
    }
}

fn parse_statuses(v: &Value) -> Vec<CheckItem> {
    v["values"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|s| {
            let name = s["name"].as_str().or_else(|| s["key"].as_str())?.to_owned();
            let (status, conclusion) = match s["state"].as_str().unwrap_or_default() {
                "SUCCESSFUL" => ("completed", "success"),
                "FAILED" => ("completed", "failure"),
                "STOPPED" => ("completed", "cancelled"),
                _ => ("in_progress", ""),
            };
            Some(CheckItem {
                name,
                status: status.to_owned(),
                conclusion: conclusion.to_owned(),
                url: s["url"].as_str().unwrap_or_default().to_owned(),
                required: false,
                awaiting_approval: false,
            })
        })
        .collect()
}

fn parse_branch_pr(newest: Option<&Value>) -> BranchPr {
    let Some(pr) = newest else { return BranchPr::None };
    let number = pr["id"].as_u64();
    let url = pr["links"]["html"]["href"].as_str().unwrap_or_default().to_owned();
    let head = pr_head_sha(pr);
    match (pr["state"].as_str(), number) {
        (Some("OPEN"), Some(n)) => BranchPr::Open { pr: PullRequest { number: n, url }, head },
        (Some("MERGED"), Some(n)) => BranchPr::Merged { pr: Some(PullRequest { number: n, url }), head },
        (Some("MERGED"), None) => BranchPr::Merged { pr: None, head },
        _ => BranchPr::None,
    }
}

fn parse_open_pull(pr: &Value) -> Option<OpenPull> {
    Some(OpenPull {
        number: pr["id"].as_u64()?,
        title: pr["title"].as_str()?.to_owned(),
        branch: pr["source"]["branch"]["name"].as_str()?.to_owned(),
        fork: pr_is_fork(pr),
        draft: pr["draft"].as_bool().unwrap_or(false),
    })
}

fn parse_pull_summary(pr: &Value, remote: &ForgeRemote) -> Option<PullSummary> {
    let number = pr["id"].as_u64()?;
    Some(PullSummary {
        forge: ForgeKind::Bitbucket,
        forge_host: remote.host.clone(),
        number,
        title: pr["title"].as_str().unwrap_or_default().to_owned(),
        url: pr["links"]["html"]["href"].as_str().unwrap_or_default().to_owned(),
        state: normalize_bb_state(pr["state"].as_str().unwrap_or("OPEN")),
        repo: remote.repo.clone(),
        author: pr_author_name(pr),
        draft: pr["draft"].as_bool().unwrap_or(false),
        fork: pr_is_fork(pr),
        head_branch: pr["source"]["branch"]["name"].as_str().unwrap_or_default().to_owned(),
        base_branch: pr["destination"]["branch"]["name"].as_str().unwrap_or_default().to_owned(),
        head_sha: pr_head_sha(pr),
        mergeable: Mergeability::Unknown,
        review_decision: parse_participants_decision(pr),
        checks: CheckRollup::None,
        comment_count: pr["comment_count"].as_u64().unwrap_or(0) as u32,
        updated_ms: parse_iso_ms(pr["updated_on"].as_str()),
        labels: Vec::new(),
        linked_sessions: Vec::new(),
        reviewed_head_sha: None,
        project: None,
    })
}

fn parse_issue_summary(issue: &Value, remote: &ForgeRemote) -> Option<IssueSummary> {
    let number = issue["id"].as_u64()?;
    Some(IssueSummary {
        forge: ForgeKind::Bitbucket,
        forge_host: remote.host.clone(),
        number,
        title: issue["title"].as_str().unwrap_or_default().to_owned(),
        url: issue["links"]["html"]["href"].as_str().unwrap_or_default().to_owned(),
        state: normalize_bb_state(issue["state"].as_str().unwrap_or("open")),
        repo: remote.repo.clone(),
        author: user_name(&issue["reporter"]),
        comment_count: 0,
        updated_ms: parse_iso_ms(issue["updated_on"].as_str()),
        labels: Vec::new(),
        linked_sessions: Vec::new(),
        project: None,
    })
}

fn parse_comment(c: &Value) -> Option<GitHubComment> {
    if c["deleted"].as_bool().unwrap_or(false) {
        return None;
    }
    let id = c["id"].as_u64().map(|n| n.to_string())?;
    let body = c["content"]["raw"].as_str().unwrap_or_default().to_owned();
    Some(GitHubComment { id, author: user_name(&c["user"]), body, updated_ms: parse_iso_ms(c["updated_on"].as_str()) })
}

fn split_comments(raw: &[Value]) -> (Vec<ReviewThread>, Vec<GitHubComment>) {
    let mut threads = Vec::new();
    let mut comments = Vec::new();
    for c in raw {
        let Some(parsed) = parse_comment(c) else { continue };
        if let Some(inline) = c["inline"].as_object() {
            let path = inline.get("path").and_then(Value::as_str).unwrap_or_default().to_owned();
            let line = inline.get("to").or_else(|| inline.get("from")).and_then(Value::as_u64).map(|n| n as u32);
            let resolved = c["resolution"].is_object();
            threads.push(ReviewThread {
                id: parsed.id.clone(),
                path,
                line,
                author: parsed.author.clone(),
                body: parsed.body.clone(),
                resolved,
                updated_ms: parsed.updated_ms,
                comments: vec![parsed],
            });
        } else {
            comments.push(parsed);
        }
    }
    (threads, comments)
}

fn split_unified_diff_by_path(diff: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut current_path: Option<String> = None;
    let mut current_buf = String::new();
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(path) = current_path.take() {
                out.insert(path, std::mem::take(&mut current_buf));
            }
            if let Some((_, b_part)) = rest.split_once(" b/") {
                current_path = Some(b_part.trim().to_owned());
            }
            continue;
        }
        if current_path.is_some() {
            if !current_buf.is_empty() {
                current_buf.push('\n');
            }
            current_buf.push_str(line);
        }
    }
    if let Some(path) = current_path {
        out.insert(path, current_buf);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    fn init_repo(dir: &Path, remote_url: &str) {
        std::fs::create_dir_all(dir).unwrap();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        run(&["init", "--quiet"]);
        run(&["remote", "add", "origin", remote_url]);
    }

    async fn spawn_mock_bb(
        routes: Arc<Mutex<Vec<(String, String, u16, String)>>>,
        seen: Arc<Mutex<Vec<(String, String, String)>>>,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let routes = routes.clone();
                let seen = seen.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0_u8; 32_768];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first = req.lines().next().unwrap_or("");
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or("").to_owned();
                    let path = parts.next().unwrap_or("").to_owned();
                    let body = req.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()).unwrap_or_default();
                    seen.lock().unwrap().push((method.clone(), path.clone(), body));
                    let matched = routes
                        .lock()
                        .unwrap()
                        .iter()
                        .find(|(m, p, _, _)| m == &method && p == &path)
                        .map(|(_, _, status, body)| (*status, body.clone()));
                    let (status, resp_body) = matched.unwrap_or((404, r#"{"error":{"message":"Not Found"}}"#.to_owned()));
                    let raw = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                        resp_body.len()
                    );
                    let _ = sock.write_all(raw.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn bitbucket_parses_remotes_and_pull_request_urls() {
        let home = std::env::temp_dir().join(format!("icebow-bb-parse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let conns = ForgeConnections::open(&home).unwrap();
        let bb = BitbucketProvider::new(conns);

        assert_eq!(
            bb.parse_remote("git@bitbucket.org:acme/web.git"),
            Some(ForgeRemote { kind: ForgeKind::Bitbucket, host: "bitbucket.org".into(), repo: "acme/web".into() })
        );
        assert_eq!(
            bb.parse_item_url_remote("https://bitbucket.org/acme/web/pull-requests/33#comment-1"),
            Some((
                ForgeRemote { kind: ForgeKind::Bitbucket, host: "bitbucket.org".into(), repo: "acme/web".into() },
                GitHubKind::PullRequest,
                33,
            ))
        );
        assert_eq!(bb.parse_remote("https://github.com/acme/web.git"), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn bitbucket_provider_lists_details_checks_trust_and_guards_merge_sha() {
        let home = std::env::temp_dir().join(format!("icebow-bb-http-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo_dir = home.join("repo");
        init_repo(&repo_dir, "https://bitbucket.org/acme/web.git");

        let conns = ForgeConnections::open(&home).unwrap();
        conns.set(ForgeKind::Bitbucket, "bitbucket.org", Some("bb-bearer-token")).unwrap();

        let pr_json = json!({
            "id": 33,
            "title": "Add Bitbucket adapter",
            "description": "Cloud REST 2.0.",
            "state": "OPEN",
            "draft": false,
            "comment_count": 2,
            "updated_on": "2026-04-12T10:20:30+00:00",
            "links": { "html": { "href": "https://bitbucket.org/acme/web/pull-requests/33" } },
            "author": { "nickname": "ada", "account_id": "acc-1" },
            "source": { "branch": { "name": "feat/bb" }, "commit": { "hash": "babe5678" }, "repository": { "full_name": "acme/web" } },
            "destination": { "branch": { "name": "main" }, "repository": { "full_name": "acme/web" } },
            "participants": [{ "approved": true, "state": "approved" }]
        })
        .to_string();

        let routes = Arc::new(Mutex::new(vec![
            (
                "GET".into(),
                "/2.0/repositories/acme/web/pullrequests?state=OPEN&pagelen=30".into(),
                200,
                format!(r#"{{"values":[{pr_json}]}}"#),
            ),
            ("GET".into(), "/2.0/repositories/acme/web/pullrequests/33".into(), 200, pr_json.clone()),
            (
                "GET".into(),
                "/2.0/repositories/acme/web/pullrequests/33/statuses?pagelen=50".into(),
                200,
                json!({ "values": [{ "name": "pipelines", "state": "SUCCESSFUL", "url": "https://bitbucket.org/acme/web/pipelines/1" }] }).to_string(),
            ),
            (
                "GET".into(),
                "/2.0/repositories/acme/web/pullrequests/33/comments?pagelen=100".into(),
                200,
                json!({
                    "values": [
                        {
                            "id": 501,
                            "deleted": false,
                            "content": { "raw": "Nice patch" },
                            "updated_on": "2026-04-12T10:22:00Z",
                            "user": { "nickname": "teammate", "account_id": "acc-member" },
                            "inline": { "path": "src/main.rs", "to": 14 }
                        },
                        {
                            "id": 502,
                            "deleted": false,
                            "content": { "raw": "Stranger comment" },
                            "updated_on": "2026-04-12T10:23:00Z",
                            "user": { "nickname": "stranger", "account_id": "acc-stranger" }
                        }
                    ]
                })
                .to_string(),
            ),
            ("GET".into(), "/2.0/user".into(), 200, r#"{"nickname":"ada"}"#.into()),
            (
                "GET".into(),
                "/2.0/workspaces/acme/members?q=user.account_id%3D%22acc-member%22".into(),
                200,
                r#"{"values":[{"user":{"account_id":"acc-member"}}]}"#.into(),
            ),
            (
                "GET".into(),
                "/2.0/workspaces/acme/members?q=user.account_id%3D%22acc-stranger%22".into(),
                200,
                r#"{"values":[]}"#.into(),
            ),
            (
                "POST".into(),
                "/2.0/repositories/acme/web/pullrequests/33/merge".into(),
                200,
                r#"{"id":33,"state":"MERGED","source":{"commit":{"hash":"babe5678"}}}"#.into(),
            ),
            ("POST".into(), "/2.0/repositories/acme/web/pullrequests/33/approve".into(), 200, r#"{"approved":true}"#.into()),
        ]));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let base = spawn_mock_bb(routes, seen.clone()).await;
        let bb = BitbucketProvider::with_api_base(conns, base);

        let pulls = bb.list_pulls(&repo_dir, "open", "").await.unwrap();
        assert_eq!(pulls.len(), 1);
        assert_eq!(pulls[0].forge, ForgeKind::Bitbucket);
        assert_eq!(pulls[0].review_decision, ReviewDecision::Approved);

        let (detail, _) = bb.pull(&repo_dir, 33).await.unwrap();
        assert_eq!(detail.threads.len(), 1);
        assert_eq!(detail.threads[0].path, "src/main.rs");
        assert_eq!(detail.summary.checks, CheckRollup::Passed);
        assert!(!detail.capabilities.expected_head_sha_merge);

        let snap = bb.pr_watch_snapshot(ForgeCtx::new(&repo_dir, "acme/web"), 33).await.unwrap();
        assert!(snap.remarks.iter().find(|r| r.author == "teammate").unwrap().trusted_for_auto_wake());
        assert!(!snap.remarks.iter().find(|r| r.author == "stranger").unwrap().trusted_for_auto_wake());

        assert!(bb.merge_pr(&repo_dir, 33, "stale", MergeMethod::Squash).await.is_err());
        let sha = bb.merge_pr(&repo_dir, 33, "babe5678", MergeMethod::Squash).await.unwrap();
        assert_eq!(sha, "babe5678");
        let merge_body =
            seen.lock().unwrap().iter().find(|(m, p, _)| m == "POST" && p.ends_with("/merge")).unwrap().2.clone();
        assert!(merge_body.contains("\"merge_strategy\":\"squash\""), "{merge_body}");

        let rev_sha = bb.submit_review(&repo_dir, 33, ReviewVerdict::Approve, "", Some("babe5678")).await.unwrap();
        assert_eq!(rev_sha, "babe5678");

        let _ = std::fs::remove_dir_all(&home);
    }
}
