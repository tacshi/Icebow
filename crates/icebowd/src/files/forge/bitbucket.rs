//! Built-in Bitbucket Cloud `ForgeProvider` speaking Bitbucket REST API 2.0 over `reqwest`.
//!
//! Supports both Bearer tokens (Repository/Workspace Access Tokens & OAuth) and `username:app_password`
//! HTTP Basic credentials stored in Icebow's OS Keychain [`ForgeConnectors`] vault.

use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    BranchLeft, CheckItem, CheckRollup, ForgeCapabilities, ForgeKind, ForgeRemote, ForgeRepo, GitHubComment,
    GitHubKind, IssueDetail, IssueSummary, MergeMethod, Mergeability, OpenPull, PullDetail, PullFile, PullRequest,
    PullSummary, ReviewDecision, ReviewThread, ReviewVerdict,
};
use reqwest::StatusCode;
use serde_json::{Value, json};

use super::{
    ForgeCtx, ForgeFuture, ForgeProvider, ListQuery, NewPull, OpenedPull,
    auth::ForgeConnectors,
    common::{
        BranchTip, MAX_PAGES, encode_path_segment, ensure_head, first_matching, me_for, merged_branch, parse_iso_ms,
        split_git_remote, split_unified_diff,
    },
};
use crate::{
    files::{
        self, BranchPr, PrLinkMeta,
        checks::rollup_checks,
        github::{AuthorTrust, MergedBranch, PrRemark, PrSnapshot, QuotaStatus, opened_by},
    },
    http,
};

const API_TIMEOUT: Duration = Duration::from_secs(20);
const MUTATE_TIMEOUT: Duration = Duration::from_secs(30);
/// Bitbucket gives at most this many pull requests a page, and 100 of anything else.
const LARGEST_PULLS_PAGE: usize = 50;

pub(crate) struct BitbucketProvider {
    connections: Arc<ForgeConnectors>,
    /// Optional explicit API origin override (e.g. `http://127.0.0.1:<port>`) for hermetic tests.
    api_base_override: Option<String>,
}

impl BitbucketProvider {
    pub(crate) fn new(connections: Arc<ForgeConnectors>) -> Self {
        Self { connections, api_base_override: None }
    }

    #[cfg(test)]
    pub(crate) fn with_api_base(connections: Arc<ForgeConnectors>, api_base: impl Into<String>) -> Self {
        Self { connections, api_base_override: Some(api_base.into()) }
    }

    pub(crate) fn is_bitbucket_host(&self, host: &str) -> bool {
        // Bitbucket Cloud only: its API is always asked at api.bitbucket.org.
        host.trim().eq_ignore_ascii_case("bitbucket.org")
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
        let url = url.trim();
        let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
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
        Some((
            ForgeRemote { kind: ForgeKind::Bitbucket, host, repo: format!("{}/{}", segs[0], segs[1]) },
            item_kind,
            number,
        ))
    }

    fn remote_of(&self, folder: &Path) -> Result<ForgeRemote> {
        self.detect_remote(folder).context("This repository does not have a Bitbucket origin remote.")
    }

    fn remote_at(&self, ctx: ForgeCtx<'_>) -> Result<ForgeRemote> {
        self.target(ctx).context("This repository does not have a Bitbucket origin remote.")
    }

    fn target(&self, ctx: ForgeCtx<'_>) -> Option<ForgeRemote> {
        ctx.target(self.detect_remote(ctx.folder), |host| self.is_bitbucket_host(host).then_some(ForgeKind::Bitbucket))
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

    async fn require_token(&self, host: &str) -> Result<String> {
        self.connections.credential_for(ForgeKind::Bitbucket, host).await.with_context(|| {
            format!("Bitbucket is not connected for {host}. Connect it in Settings \u{2192} Connectors.")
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
        let token = self.require_token(host).await?;
        let url = format!("{}{path_and_query}", self.api_base());
        let client = http::client(timeout)?;
        let mut req = self.apply_auth(client.request(method, &url), &token).header("Accept", "application/json");
        if let Some(payload) = body {
            req = req.json(&payload);
        }
        let resp = req.send().await.with_context(|| format!("Could not reach Bitbucket ({host})."))?;
        let status = resp.status();
        let text = resp.text().await.with_context(|| format!("Could not reach Bitbucket ({host})."))?;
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
        let token = self.require_token(host).await?;
        let url = format!("{}{path_and_query}", self.api_base());
        let client = http::client(timeout)?;
        let resp = self
            .apply_auth(client.get(&url), &token)
            .send()
            .await
            .with_context(|| format!("Could not reach Bitbucket ({host})."))?;
        let status = resp.status();
        let text = resp.text().await.with_context(|| format!("Could not reach Bitbucket ({host})."))?;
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

    /// Page `page` of the list at `path`, which has a query already, and whether another follows.
    async fn page(&self, host: &str, path: &str, per_page: usize, page: u32) -> Result<(Vec<Value>, bool)> {
        let page_of = if page == 1 { String::new() } else { format!("&page={page}") };
        let and = if path.contains('?') { '&' } else { '?' };
        let path = format!("{path}{and}pagelen={per_page}{page_of}");
        let mut told = self.api_json(host, reqwest::Method::GET, &path, None, API_TIMEOUT).await?;
        let Value::Array(items) = told["values"].take() else { bail!("Bitbucket returned unexpected JSON.") };
        Ok((items, told["next"].is_string()))
    }

    /// Every item of a paginated list.
    async fn all_pages(&self, host: &str, path: &str) -> Result<Vec<Value>> {
        let mut all = Vec::new();
        for page in 1..=MAX_PAGES {
            let path = format!("{path}?pagelen=100&page={page}");
            let mut told = self.api_json(host, reqwest::Method::GET, &path, None, API_TIMEOUT).await?;
            if let Value::Array(items) = told["values"].take() {
                all.extend(items);
            }
            if !told["next"].is_string() {
                break;
            }
        }
        Ok(all)
    }

    async fn fetch_statuses(&self, remote: &ForgeRemote, number: u64) -> Result<Vec<CheckItem>> {
        let (ws, slug) = split_workspace_repo(&remote.repo)?;
        let path = format!("/repositories/{ws}/{slug}/pullrequests/{number}/statuses");
        Ok(parse_statuses(&self.all_pages(&remote.host, &path).await?))
    }

    async fn fetch_comments(&self, remote: &ForgeRemote, number: u64) -> Result<Vec<Value>> {
        let (ws, slug) = split_workspace_repo(&remote.repo)?;
        self.all_pages(&remote.host, &format!("/repositories/{ws}/{slug}/pullrequests/{number}/comments")).await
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

    async fn branch_tip(&self, remote: &ForgeRemote, branch: &str) -> Result<BranchTip> {
        let token = self.require_token(&remote.host).await?;
        let (ws, slug) = split_workspace_repo(&remote.repo)?;
        let b = encode_path_segment(branch);
        let url = format!("{}/repositories/{ws}/{slug}/refs/branches/{b}", self.api_base());
        let resp = self.apply_auth(http::client(API_TIMEOUT)?.get(&url), &token).send().await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(BranchTip::Gone);
        }
        let body: Value = resp.error_for_status()?.json().await?;
        // Which branches are restricted is not said here; Bitbucket refuses to delete one that is.
        Ok(BranchTip::At { sha: body["target"]["hash"].as_str().unwrap_or_default().to_owned(), protected: false })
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
        let q = encode_path_segment(&format!("user.account_id={}", quoted(id)));
        let trust = match self
            .api_json(&remote.host, reqwest::Method::GET, &format!("/workspaces/{ws}/members?q={q}"), None, API_TIMEOUT)
            .await
        {
            // The filter is the server's to honour, so the member it answers with is looked at too.
            Ok(v)
                if v["values"]
                    .as_array()
                    .is_some_and(|all| all.iter().any(|m| m["user"]["account_id"].as_str() == Some(id))) =>
            {
                AuthorTrust::Trusted
            }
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
        let tip =
            if fork { BranchTip::Gone } else { self.branch_tip(remote, &name).await.unwrap_or(BranchTip::Unknown) };
        Some(merged_branch(name, head, fork, tip))
    }
}

/// How many a page of a list has: those of one author are picked out of as many as it may have.
fn per_page(asked: &ListQuery<'_>) -> usize {
    if asked.author.is_none() { asked.limit.min(LARGEST_PULLS_PAGE) } else { LARGEST_PULLS_PAGE }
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

    fn check_quota<'a>(&'a self, _home: &'a Path, _folder: &'a Path) -> ForgeFuture<'a, Option<QuotaStatus>> {
        Box::pin(async { None })
    }

    fn branch_pr<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, Option<BranchPr>> {
        Box::pin(async move {
            let remote = self.detect_remote(folder)?;
            let (ws, slug) = split_workspace_repo(&remote.repo).ok()?;
            let q = encode_path_segment(&format!("source.branch.name={}", quoted(branch)));
            let list = self
                .api_json(
                    &remote.host,
                    reqwest::Method::GET,
                    &format!("/repositories/{ws}/{slug}/pullrequests?state=OPEN&state=MERGED&q={q}&pagelen=20"),
                    None,
                    API_TIMEOUT,
                )
                .await
                .ok()?;
            let newest = list["values"].as_array()?.iter().find(|pr| !pr_is_fork(pr));
            Some(parse_branch_pr(newest))
        })
    }

    fn delete_merged_ref<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, bool> {
        Box::pin(async move {
            let Some(remote) = self.detect_remote(folder) else { return false };
            let Ok((ws, slug)) = split_workspace_repo(&remote.repo) else { return false };
            let q = encode_path_segment(&format!("source.branch.name={}", quoted(branch)));
            let Ok(list) = self
                .api_json(
                    &remote.host,
                    reqwest::Method::GET,
                    &format!("/repositories/{ws}/{slug}/pullrequests?state=MERGED&q={q}&pagelen=20"),
                    None,
                    API_TIMEOUT,
                )
                .await
            else {
                return false;
            };
            let Some(pr) = list["values"].as_array().and_then(|a| a.iter().find(|pr| !pr_is_fork(pr))) else {
                return false;
            };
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
            list["values"].as_array().map(|arr| arr.iter().filter_map(parse_open_pull).collect()).unwrap_or_default()
        })
    }

    fn list_repos<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        query: &'a str,
        limit: usize,
    ) -> ForgeFuture<'a, Result<Vec<ForgeRepo>>> {
        Box::pin(async move {
            // Bitbucket lists the repositories of one workspace at a time, and no longer all of them.
            let spaces = self.all_pages(ctx.host, "/user/workspaces").await?;
            let filter = match query.trim() {
                "" => String::new(),
                query => format!("&q={}", encode_path_segment(&format!("name ~ {}", quoted(query)))),
            };
            let filter = &filter;
            let slugs = spaces.iter().filter_map(|space| space["workspace"]["slug"].as_str());
            let asked = slugs.map(|slug| async move {
                let path = format!("/repositories/{}?role=member&sort=-updated_on{filter}", encode_path_segment(slug));
                let told = self.page(ctx.host, &path, limit, 1).await;
                told.with_context(|| format!("Could not list the repositories of Bitbucket workspace {slug}."))
            });
            let told = futures_util::future::try_join_all(asked).await?;
            let mut repos: Vec<ForgeRepo> =
                told.iter().flat_map(|(items, _)| items).filter_map(|v| parse_repo(v, ctx.host)).collect();
            repos.sort_by_key(|repo| std::cmp::Reverse(repo.updated_ms));
            repos.truncate(limit);
            Ok(repos)
        })
    }

    fn list_pulls<'a>(&'a self, ctx: ForgeCtx<'a>, asked: ListQuery<'a>) -> ForgeFuture<'a, Result<Vec<PullSummary>>> {
        Box::pin(async move {
            let remote = self.remote_at(ctx)?;
            let (ws, slug) = split_workspace_repo(&remote.repo)?;
            let state_qs = match asked.state {
                "all" => "state=OPEN&state=MERGED&state=DECLINED",
                "merged" => "state=MERGED",
                "closed" => "state=DECLINED",
                _ => "state=OPEN",
            };
            let mut path = format!("/repositories/{ws}/{slug}/pullrequests?{state_qs}");
            if !asked.query.trim().is_empty() {
                path.push_str("&q=");
                path.push_str(&encode_path_segment(&format!("title ~ {}", quoted(asked.query.trim()))));
            }
            let me = me_for(&asked, &remote.host, self.fetch_viewer_login(&remote.host)).await?;
            let (remote, path) = (&remote, &path);
            first_matching(
                asked.limit,
                |pull: &PullSummary| asked.wants(&pull.author, &me),
                |page| async move {
                    let (items, more) = self.page(&remote.host, path, per_page(&asked), page).await?;
                    Ok((items.iter().filter_map(|v| parse_pull_summary(v, remote)).collect(), more))
                },
            )
            .await
        })
    }

    fn list_issues<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        asked: ListQuery<'a>,
    ) -> ForgeFuture<'a, Result<Vec<IssueSummary>>> {
        Box::pin(async move {
            let remote = self.remote_at(ctx)?;
            let (ws, slug) = split_workspace_repo(&remote.repo)?;
            let mut filters = Vec::new();
            match asked.state {
                "closed" => filters.push("(state = \"resolved\" OR state = \"closed\")".to_owned()),
                "all" => {}
                _ => filters.push("(state = \"new\" OR state = \"open\")".to_owned()),
            }
            if !asked.query.trim().is_empty() {
                filters.push(format!("title ~ {}", quoted(asked.query.trim())));
            }
            let mut params = Vec::new();
            if asked.author.is_some() {
                // Those of one author are picked out of the latest.
                params.push("sort=-updated_on".to_owned());
            }
            if !filters.is_empty() {
                params.push(format!("q={}", encode_path_segment(&filters.join(" AND "))));
            }
            let mut path = format!("/repositories/{ws}/{slug}/issues");
            if !params.is_empty() {
                path.push_str(&format!("?{}", params.join("&")));
            }
            let me = me_for(&asked, &remote.host, self.fetch_viewer_login(&remote.host)).await?;
            let (remote, path) = (&remote, &path);
            first_matching(
                asked.limit,
                |issue: &IssueSummary| asked.wants(&issue.author, &me),
                |page| async move {
                    let (items, more) = self.page(&remote.host, path, per_page(&asked), page).await?;
                    Ok((items.iter().filter_map(|v| parse_issue_summary(v, remote)).collect(), more))
                },
            )
            .await
        })
    }

    fn pull<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        number: u64,
    ) -> ForgeFuture<'a, Result<(PullDetail, Option<MergedBranch>)>> {
        Box::pin(async move {
            let remote = self.remote_at(ctx)?;
            let pr = self.fetch_pr_raw(&remote, number).await?;
            let mut summary =
                parse_pull_summary(&pr, &remote).context("Bitbucket returned an invalid pull request.")?;
            let (checks, raw_comments, merged, viewer) = tokio::join!(
                self.fetch_statuses(&remote, number),
                self.fetch_comments(&remote, number),
                self.merged_branch_from_pr(&remote, &pr),
                self.fetch_viewer_login(&remote.host),
            );
            let own = opened_by(Some(&summary.author), Some(&viewer));
            let (checks, raw_comments) = (checks.unwrap_or_default(), raw_comments.unwrap_or_default());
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
                own,
                ..PullDetail::default()
            };
            Ok((detail, merged))
        })
    }

    fn issue_detail<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Result<IssueDetail>> {
        Box::pin(async move {
            let remote = self.remote_at(ctx)?;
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
                ..IssueDetail::default()
            })
        })
    }

    fn pull_link_meta<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrLinkMeta>> {
        Box::pin(async move {
            let remote = self.target(ctx)?;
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
                created_ms: pr["created_on"].as_str().and_then(crate::time::parse_rfc3339_ms),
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
            let remote = self.remote_of(folder)?;
            let pr = self.fetch_pr_raw(&remote, number).await?;
            let live = pr_head_sha(&pr);
            if !expected_head.is_empty() {
                ensure_head(&format!("PR #{number}"), &live, expected_head)?;
            }
            let (ws, slug) = split_workspace_repo(&remote.repo)?;
            let diff = self
                .api_text(&remote.host, &format!("/repositories/{ws}/{slug}/pullrequests/{number}/diff"), API_TIMEOUT)
                .await?;
            Ok((live, split_unified_diff(&diff)))
        })
    }

    fn pr_watch_snapshot<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrSnapshot>> {
        Box::pin(async move {
            let remote = self.target(ctx)?;
            let pr = self.fetch_pr_raw(&remote, number).await.ok()?;
            let (checks, raw_comments, viewer) = tokio::join!(
                self.fetch_statuses(&remote, number),
                self.fetch_comments(&remote, number),
                self.fetch_viewer_login(&remote.host),
            );
            // What could not be read is not taken for nothing: that would look like green checks, and
            // later bring every old comment back as a new one.
            let (checks, raw_comments) = (checks.ok()?, raw_comments.ok()?);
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
                let line =
                    comment["inline"]["to"].as_u64().or_else(|| comment["inline"]["from"].as_u64()).map(|n| n as u32);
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
                author: pr_author_name(&pr),
                checks,
                checks_unread: false,
                remarks,
            })
        })
    }

    fn pr_head_sha<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<String>> {
        Box::pin(async move {
            let remote = self.remote_of(folder)?;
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
            let remote = self.remote_of(folder)?;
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
        title: &'a str,
    ) -> ForgeFuture<'a, Result<String>> {
        Box::pin(async move {
            let remote = self.remote_of(folder)?;
            let live = self.pr_head_sha(folder, number).await?;
            ensure_head(&format!("PR #{number}"), &live, expected_head_sha)?;
            let (ws, slug) = split_workspace_repo(&remote.repo)?;
            let strategy = match method {
                MergeMethod::Squash => "squash",
                MergeMethod::Merge => "merge_commit",
                MergeMethod::Rebase => "fast_forward",
            };
            let mut payload = json!({ "merge_strategy": strategy });
            let title = title.trim();
            if !title.is_empty() && method != MergeMethod::Rebase {
                payload["message"] = json!(title);
            }
            let merged = self
                .api_json(
                    &remote.host,
                    reqwest::Method::POST,
                    &format!("/repositories/{ws}/{slug}/pullrequests/{number}/merge"),
                    Some(payload),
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
            let remote = self.remote_of(folder)?;
            let live = self.pr_head_sha(folder, number).await?;
            let expected = expected_head_sha.unwrap_or_default();
            if verdict != ReviewVerdict::Comment || !expected.is_empty() {
                ensure_head(&format!("PR #{number}"), &live, expected)?;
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
            let remote = self.remote_of(folder)?;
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
            let remote = self.remote_of(folder)?;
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

    fn opens_pulls(&self, _folder: &Path) -> bool {
        true
    }

    fn create_pull<'a>(&'a self, folder: &'a Path, new: &'a NewPull) -> ForgeFuture<'a, Result<OpenedPull>> {
        Box::pin(async move {
            let remote = self.remote_of(folder)?;
            let (ws, slug) = split_workspace_repo(&remote.repo)?;
            let payload = json!({
                "title": new.title,
                "description": new.body,
                "source": { "branch": { "name": new.head } },
                "destination": { "branch": { "name": new.base } },
                "draft": new.draft,
            });
            let path = format!("/repositories/{ws}/{slug}/pullrequests");
            let told = self.api_json(&remote.host, reqwest::Method::POST, &path, Some(payload), MUTATE_TIMEOUT).await?;
            OpenedPull::of(&told, "id", "/links/html/href")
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

/// `text` as a string of Bitbucket's query language.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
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

fn parse_statuses(statuses: &[Value]) -> Vec<CheckItem> {
    statuses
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
    if pr_is_fork(pr) {
        return BranchPr::None;
    }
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

fn parse_repo(repo: &Value, host: &str) -> Option<ForgeRepo> {
    Some(ForgeRepo {
        kind: ForgeKind::Bitbucket,
        host: host.to_owned(),
        full_name: repo["full_name"].as_str()?.to_owned(),
        description: repo["description"].as_str().unwrap_or_default().to_owned(),
        private: repo["is_private"].as_bool().unwrap_or(false),
        archived: false,
        default_branch: repo["mainbranch"]["name"].as_str().unwrap_or_default().to_owned(),
        html_url: repo["links"]["html"]["href"].as_str().unwrap_or_default().to_owned(),
        updated_ms: parse_iso_ms(repo["updated_on"].as_str()),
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
            let line = [inline.get("to"), inline.get("from")].into_iter().flatten().find_map(Value::as_u64);
            let line = line.map(|n| n as u32);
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

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use icebow_proto::ForgeAuthor;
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

    type MockRoutes = Arc<Mutex<Vec<(String, String, u16, String)>>>;
    type SeenRequests = Arc<Mutex<Vec<(String, String, String)>>>;

    async fn spawn_mock_bb(routes: MockRoutes, seen: SeenRequests) -> String {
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
                    let (status, resp_body) =
                        matched.unwrap_or((404, r#"{"error":{"message":"Not Found"}}"#.to_owned()));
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
        let conns = ForgeConnectors::open(&home).unwrap();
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

        let conns = ForgeConnectors::open(&home).unwrap();
        conns.set(ForgeKind::Bitbucket, "bitbucket.org", Some("bb-bearer-token"), None).unwrap();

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
            "source": { "branch": { "name": "feat/bb" }, "commit": { "hash": "babe5678cafe" }, "repository": { "full_name": "acme/web" } },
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
                "/2.0/repositories/acme/web/pullrequests/33/statuses?pagelen=100&page=1".into(),
                200,
                json!({ "values": [{ "name": "pipelines", "state": "SUCCESSFUL", "url": "https://bitbucket.org/acme/web/pipelines/1" }] }).to_string(),
            ),
            (
                "GET".into(),
                "/2.0/repositories/acme/web/pullrequests/33/comments?pagelen=100&page=1".into(),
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
                r#"{"values":[{"user":{"account_id":"acc-member"}}]}"#.into(),
            ),
            (
                "POST".into(),
                "/2.0/repositories/acme/web/pullrequests/33/merge".into(),
                200,
                r#"{"id":33,"state":"MERGED","source":{"commit":{"hash":"babe5678cafe"}}}"#.into(),
            ),
            ("POST".into(), "/2.0/repositories/acme/web/pullrequests/33/approve".into(), 200, r#"{"approved":true}"#.into()),
        ]));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let base = spawn_mock_bb(routes, seen.clone()).await;
        let bb = BitbucketProvider::with_api_base(conns, base);

        let pulls = bb.list_pulls(ForgeCtx::of(&repo_dir), ListQuery::open(30)).await.unwrap();
        assert_eq!(pulls.len(), 1);
        assert_eq!(pulls[0].forge, ForgeKind::Bitbucket);
        assert_eq!(pulls[0].review_decision, ReviewDecision::Approved);

        let (detail, _) = bb.pull(ForgeCtx::of(&repo_dir), 33).await.unwrap();
        assert!(detail.own, "ada opened it, and is signed in");
        assert_eq!(detail.threads.len(), 1);
        assert_eq!(detail.threads[0].path, "src/main.rs");
        assert_eq!(detail.summary.checks, CheckRollup::Passed);
        assert!(!detail.capabilities.expected_head_sha_merge);

        let snap = bb.pr_watch_snapshot(ForgeCtx::new(&repo_dir, "acme/web"), 33).await.unwrap();
        assert!(snap.remarks.iter().find(|r| r.author == "teammate").unwrap().trusted_for_auto_wake());
        assert!(!snap.remarks.iter().find(|r| r.author == "stranger").unwrap().trusted_for_auto_wake());

        assert!(bb.merge_pr(&repo_dir, 33, "stale", MergeMethod::Squash, "").await.is_err());
        let sha = bb.merge_pr(&repo_dir, 33, "babe5678cafe", MergeMethod::Squash, "Tides (#33)").await.unwrap();
        assert_eq!(sha, "babe5678cafe");
        let merge_body =
            seen.lock().unwrap().iter().find(|(m, p, _)| m == "POST" && p.ends_with("/merge")).unwrap().2.clone();
        assert!(merge_body.contains("\"merge_strategy\":\"squash\""), "{merge_body}");
        assert!(merge_body.contains("\"message\":\"Tides (#33)\""), "{merge_body}");

        // Bitbucket abbreviates the commit; the full one the person has checked out is the same.
        let full = "babe5678cafebabe5678cafebabe5678cafebabe";
        assert!(bb.merge_pr(&repo_dir, 33, full, MergeMethod::Squash, "").await.is_ok());

        let rev_sha = bb.submit_review(&repo_dir, 33, ReviewVerdict::Approve, "", Some("babe5678cafe")).await.unwrap();
        assert_eq!(rev_sha, "babe5678cafe");

        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn bitbucket_gathers_the_repositories_of_every_workspace_and_pages_pull_requests() {
        let home = std::env::temp_dir().join(format!("icebow-bb-repos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let conns = ForgeConnectors::open(&home).unwrap();
        conns.set(ForgeKind::Bitbucket, "bitbucket.org", Some("bb-token"), None).unwrap();
        let repos = |name: &str, on: &str| {
            json!({ "values": [{
                "full_name": name, "is_private": true, "updated_on": on, "mainbranch": { "name": "main" },
                "links": { "html": { "href": format!("https://bitbucket.org/{name}") } }
            }] })
        };
        let pulls = |from: u64, next: bool| {
            let mut page =
                json!({ "values": (from..from + 50).map(|n| json!({ "id": n, "title": "t" })).collect::<Vec<_>>() });
            if next {
                page["next"] = json!("https://api.bitbucket.org/next");
            }
            page
        };
        let get = |path: &str, body: Value| ("GET".to_owned(), format!("/2.0{path}"), 200, body.to_string());
        let list = "role=member&sort=-updated_on&q=name%20~%20%22we%22&pagelen=20";
        let routes = Arc::new(Mutex::new(vec![
            get(
                "/user/workspaces?pagelen=100&page=1",
                json!({ "values": [{ "workspace": { "slug": "acme" } }, { "workspace": { "slug": "ada" } }] }),
            ),
            get(&format!("/repositories/acme?{list}"), repos("acme/web", "2026-04-12T10:20:30Z")),
            get(&format!("/repositories/ada?{list}"), repos("ada/web", "2026-05-12T10:20:30Z")),
            get("/repositories/acme/web/pullrequests?state=OPEN&pagelen=50", pulls(1, true)),
            get("/repositories/acme/web/pullrequests?state=OPEN&pagelen=50&page=2", pulls(51, false)),
        ]));
        let base = spawn_mock_bb(routes, Arc::new(Mutex::new(Vec::new()))).await;
        let bb = BitbucketProvider::with_api_base(conns, base);
        let web = ForgeRemote { kind: ForgeKind::Bitbucket, host: "bitbucket.org".into(), repo: "acme/web".into() };
        let ctx = ForgeCtx::at(&home, &web);
        let repos = bb.list_repos(ctx, "we", 20).await.unwrap();
        let told: Vec<_> = repos.iter().map(|r| (r.full_name.as_str(), r.private)).collect();
        assert_eq!(told, [("ada/web", true), ("acme/web", true)], "the most recently updated first");
        let pulls = bb.list_pulls(ctx, ListQuery::open(80)).await.unwrap();
        assert_eq!((pulls.len(), pulls[79].number), (80, 80));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn bitbucket_lists_only_what_the_author_asked_for_opened() {
        let home = std::env::temp_dir().join(format!("icebow-bb-author-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let conns = ForgeConnectors::open(&home).unwrap();
        conns.set(ForgeKind::Bitbucket, "bitbucket.org", Some("bb-token"), None).unwrap();
        let get = |path: &str, body: Value| ("GET".to_owned(), format!("/2.0{path}"), 200, body.to_string());
        let by = |field: &str, n: u64, who: &str| json!({ "id": n, "title": "t", field: { "nickname": who } });
        let issues = "/repositories/acme/web/issues";
        let routes = Arc::new(Mutex::new(vec![
            get("/user", json!({ "nickname": "ada" })),
            get(
                "/repositories/acme/web/pullrequests?state=OPEN&pagelen=50",
                json!({ "values": [by("author", 1, "ada"), by("author", 2, "bob")] }),
            ),
            get(
                &format!(
                    "{issues}?sort=-updated_on&q=%28state%20%3D%20%22new%22%20OR%20state%20%3D%20%22open%22%29&pagelen=50"
                ),
                json!({ "values": [by("reporter", 3, "ada"), by("reporter", 4, "bob")] }),
            ),
            get(&format!("{issues}?pagelen=30"), json!({ "values": [by("reporter", 5, "ada")] })),
        ]));
        let base = spawn_mock_bb(routes, Arc::new(Mutex::new(Vec::new()))).await;
        let bb = BitbucketProvider::with_api_base(conns, base);
        let web = ForgeRemote { kind: ForgeKind::Bitbucket, host: "bitbucket.org".into(), repo: "acme/web".into() };
        let ctx = ForgeCtx::at(&home, &web);
        let numbers = |issues: Vec<IssueSummary>| issues.iter().map(|issue| issue.number).collect::<Vec<_>>();

        let mine =
            bb.list_pulls(ctx, ListQuery { author: Some(&ForgeAuthor::Me), ..ListQuery::open(30) }).await.unwrap();
        assert_eq!(mine.iter().map(|pull| pull.number).collect::<Vec<_>>(), [1]);
        let bob = ForgeAuthor::Login("bob".into());
        let theirs = ListQuery { author: Some(&bob), ..ListQuery::open(30) };
        assert_eq!(numbers(bb.list_issues(ctx, theirs).await.unwrap()), [4]);
        let all = ListQuery { state: "all", ..ListQuery::open(30) };
        assert_eq!(numbers(bb.list_issues(ctx, all).await.unwrap()), [5]);
        let _ = std::fs::remove_dir_all(&home);
    }
}
