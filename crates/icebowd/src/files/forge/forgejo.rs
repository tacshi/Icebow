//! Built-in Forgejo / Gitea `ForgeProvider` speaking Gitea REST API v1 over `reqwest`.
//!
//! One adapter covers both **Codeberg** (`codeberg.org`) and self-hosted **Gitea / Forgejo**
//! instances, with native `head_commit_id` SHA-guarded merges (Gitea 1.20+ / Forgejo), review
//! verdicts, commit statuses, branch cleanup, and fail-closed `AuthorTrust` via repository
//! collaborator permission checks.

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
        repo_named, split_git_remote, split_unified_diff,
    },
    glob::Glob,
};
use crate::{
    files::{
        self, BranchPr, PrLinkMeta,
        github::{
            AuthorTrust, MergedBranch, PrRemark, PrSnapshot, QuotaStatus,
            checks::{add_unreported, rollup_checks},
            opened_by, with_reviews,
        },
    },
    http,
};

const API_TIMEOUT: Duration = Duration::from_secs(20);
const MUTATE_TIMEOUT: Duration = Duration::from_secs(30);
/// How many checks of a commit are read.
const CHECKS_READ: usize = 50;
/// The most items a server gives a page unless it is set up otherwise.
const LARGEST_PAGE: usize = 50;
/// A server may give fewer a page than asked for, though hardly fewer than its default.
const DEFAULT_PAGE: usize = 30;

pub(crate) struct ForgejoProvider {
    connections: Arc<ForgeConnectors>,
    /// Optional explicit API origin override (e.g. `http://127.0.0.1:<port>`) for hermetic tests.
    api_base_override: Option<String>,
}

impl ForgejoProvider {
    pub(crate) fn new(connections: Arc<ForgeConnectors>) -> Self {
        Self { connections, api_base_override: None }
    }

    #[cfg(test)]
    pub(crate) fn with_api_base(connections: Arc<ForgeConnectors>, api_base: impl Into<String>) -> Self {
        Self { connections, api_base_override: Some(api_base.into()) }
    }

    pub(crate) fn kind_for_host(&self, host: &str) -> Option<ForgeKind> {
        let lower = host.trim().to_ascii_lowercase();
        if lower == "codeberg.org" {
            return Some(ForgeKind::Codeberg);
        }
        match self.connections.kind_for_host(&lower) {
            Some(ForgeKind::Gitea) => Some(ForgeKind::Gitea),
            Some(ForgeKind::Codeberg) => Some(ForgeKind::Codeberg),
            _ => None,
        }
    }

    /// Parses a Codeberg or registered Gitea/Forgejo remote URL (`owner/repo`).
    pub(crate) fn parse_remote(&self, url: &str) -> Option<ForgeRemote> {
        let (host, repo) = split_git_remote(url)?;
        // Gitea/Forgejo repos are strictly two segments (`owner/repo`).
        if repo.matches('/').count() != 1 {
            return None;
        }
        let kind = self.kind_for_host(&host)?;
        Some(ForgeRemote { kind, host, repo })
    }

    pub(crate) fn detect_remote(&self, folder: &Path) -> Option<ForgeRemote> {
        let origin = files::git_output(folder, &["remote", "get-url", "origin"])?;
        self.parse_remote(&origin)
    }

    /// Parses a Codeberg/Gitea PR (`/pulls/<n>`) or issue (`/issues/<n>`) URL.
    pub(crate) fn parse_item_url_remote(&self, url: &str) -> Option<(ForgeRemote, GitHubKind, u64)> {
        let url = url.trim();
        let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
        let rest = rest.split(['?', '#']).next()?;
        let (host_raw, path) = rest.split_once('/')?;
        let host = host_raw.to_ascii_lowercase();
        let kind = self.kind_for_host(&host)?;
        let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
        if segs.len() < 4 || segs[0].is_empty() || segs[1].is_empty() {
            return None;
        }
        let item_kind = match segs[2] {
            "pulls" => GitHubKind::PullRequest,
            "issues" => GitHubKind::Issue,
            _ => return None,
        };
        let number: u64 = segs[3].parse().ok()?;
        if number == 0 {
            return None;
        }
        Some((ForgeRemote { kind, host, repo: format!("{}/{}", segs[0], segs[1]) }, item_kind, number))
    }

    fn remote_of(&self, folder: &Path) -> Result<ForgeRemote> {
        self.detect_remote(folder).context("This repository does not have a Codeberg or Gitea origin remote.")
    }

    fn remote_at(&self, ctx: ForgeCtx<'_>) -> Result<ForgeRemote> {
        self.target(ctx).context("This repository does not have a Codeberg or Gitea origin remote.")
    }

    fn target(&self, ctx: ForgeCtx<'_>) -> Option<ForgeRemote> {
        ctx.target(self.detect_remote(ctx.folder), |host| self.kind_for_host(host))
    }

    fn api_base(&self, kind: ForgeKind, host: &str) -> String {
        if let Some(base) = &self.api_base_override {
            return format!("{}/api/v1", base.trim_end_matches('/'));
        }
        let env_key = match kind {
            ForgeKind::Codeberg => "ICEBOW_CODEBERG_API_URL",
            _ => "ICEBOW_GITEA_API_URL",
        };
        if let Ok(env_base) = std::env::var(env_key)
            && !env_base.trim().is_empty()
        {
            return format!("{}/api/v1", env_base.trim().trim_end_matches('/'));
        }
        format!("https://{host}/api/v1")
    }

    async fn require_token(&self, remote: &ForgeRemote) -> Result<(String, bool)> {
        self.connections.credential_with_kind(remote.kind, &remote.host).await.with_context(|| {
            format!(
                "{} is not connected for {}. Connect it in Settings \u{2192} Connectors.",
                remote.kind.display_name(),
                remote.host
            )
        })
    }

    fn auth_header(token: &str, is_oauth: bool) -> String {
        if is_oauth { format!("Bearer {token}") } else { format!("token {token}") }
    }

    async fn api_json(
        &self,
        remote: &ForgeRemote,
        method: reqwest::Method,
        path_and_query: &str,
        body: Option<Value>,
        timeout: Duration,
    ) -> Result<Value> {
        let text = self.api_text(remote, method, path_and_query, body, timeout).await?;
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).with_context(|| format!("{} returned unexpected JSON.", remote.kind.display_name()))
    }

    async fn api_text(
        &self,
        remote: &ForgeRemote,
        method: reqwest::Method,
        path_and_query: &str,
        body: Option<Value>,
        timeout: Duration,
    ) -> Result<String> {
        let (token, is_oauth) = self.require_token(remote).await?;
        let url = format!("{}{path_and_query}", self.api_base(remote.kind, &remote.host));
        let client = http::client(timeout)?;
        let mut req = client.request(method, &url).header("Authorization", Self::auth_header(&token, is_oauth));
        if let Some(payload) = body {
            req = req.json(&payload);
        }
        let unreached = || format!("Could not reach {} ({}).", remote.kind.display_name(), remote.host);
        let resp = req.send().await.with_context(unreached)?;
        let status = resp.status();
        let text = resp.text().await.with_context(unreached)?;
        if !status.is_success() {
            let msg = extract_gitea_error(&text)
                .unwrap_or_else(|| format!("{} HTTP {}", remote.kind.display_name(), status.as_u16()));
            bail!("{msg}");
        }
        Ok(text)
    }

    /// Every item of a paginated list.
    async fn all_pages(&self, remote: &ForgeRemote, path: &str) -> Result<Vec<Value>> {
        let mut all = Vec::new();
        for page in 1..=MAX_PAGES {
            let path = format!("{path}?limit=50&page={page}");
            let told = self.api_json(remote, reqwest::Method::GET, &path, None, API_TIMEOUT).await?;
            let items = told.as_array().map(Vec::as_slice).unwrap_or_default();
            all.extend_from_slice(items);
            if items.len() < DEFAULT_PAGE {
                break;
            }
        }
        Ok(all)
    }

    /// Page `page` of the list at `path`, which has a query already, and whether another may follow.
    async fn page(&self, remote: &ForgeRemote, path: &str, per_page: usize, page: u32) -> Result<(Vec<Value>, bool)> {
        let page_of = if page == 1 { String::new() } else { format!("&page={page}") };
        let path = format!("{path}&limit={per_page}{page_of}");
        let told = self.api_json(remote, reqwest::Method::GET, &path, None, API_TIMEOUT).await?;
        let Value::Array(items) = told else {
            bail!("{} returned unexpected JSON.", remote.kind.display_name());
        };
        let more = items.len() >= per_page.min(DEFAULT_PAGE);
        Ok((items, more))
    }

    async fn fetch_pr_raw(&self, remote: &ForgeRemote, number: u64) -> Result<Value> {
        let (owner, name) = split_owner_repo(&remote.repo)?;
        self.api_json(remote, reqwest::Method::GET, &format!("/repos/{owner}/{name}/pulls/{number}"), None, API_TIMEOUT)
            .await
    }

    /// The checks of the pull request's last commit, and while it is open, those its base branch asks
    /// for that nothing has reported yet.
    async fn fetch_checks(&self, remote: &ForgeRemote, pr: &Value) -> Result<Vec<CheckItem>> {
        let (owner, name) = split_owner_repo(&remote.repo)?;
        let mut checks = Vec::new();
        if let Some(sha) = pr["head"]["sha"].as_str().filter(|sha| !sha.is_empty()) {
            let path = format!("/repos/{owner}/{name}/commits/{sha}/status?limit={CHECKS_READ}");
            let told = self.api_json(remote, reqwest::Method::GET, &path, None, API_TIMEOUT).await?;
            checks = parse_commit_statuses(&told);
        }
        if let Some(base) = pr["base"]["ref"].as_str().filter(|_| pr["state"] == "open" && checks.len() < CHECKS_READ) {
            let path = format!("/repos/{owner}/{name}/branches/{}", encode_path_segment(base));
            let branch = self.api_json(remote, reqwest::Method::GET, &path, None, API_TIMEOUT).await?;
            add_unreported(&mut checks, required_contexts(&branch), context_matches);
        }
        Ok(checks)
    }

    /// The reviews of a pull request, and what each says about a line of it, which Gitea keeps apart.
    async fn fetch_reviews(&self, remote: &ForgeRemote, number: u64) -> Result<(Vec<Value>, Vec<Value>)> {
        let (owner, name) = split_owner_repo(&remote.repo)?;
        let path = format!("/repos/{owner}/{name}/pulls/{number}/reviews");
        let reviews = self.all_pages(remote, &path).await?;
        let mut inline = Vec::new();
        for review in reviews.iter().filter(|r| r["comments_count"].as_u64().unwrap_or(0) > 0) {
            let Some(id) = review["id"].as_u64() else { continue };
            let told = self
                .api_json(remote, reqwest::Method::GET, &format!("{path}/{id}/comments"), None, API_TIMEOUT)
                .await?;
            inline.extend(told.as_array().cloned().unwrap_or_default());
        }
        Ok((reviews, inline))
    }

    async fn fetch_comments(&self, remote: &ForgeRemote, number: u64) -> Result<Vec<Value>> {
        let (owner, name) = split_owner_repo(&remote.repo)?;
        let path = format!("/repos/{owner}/{name}/issues/{number}/comments");
        let told = self.api_json(remote, reqwest::Method::GET, &path, None, API_TIMEOUT).await?;
        Ok(told.as_array().cloned().unwrap_or_default())
    }

    async fn fetch_viewer_login(&self, remote: &ForgeRemote) -> String {
        self.api_json(remote, reqwest::Method::GET, "/user", None, API_TIMEOUT)
            .await
            .ok()
            .and_then(|v| v["login"].as_str().or_else(|| v["username"].as_str()).map(str::to_owned))
            .unwrap_or_default()
    }

    async fn branch_tip(&self, remote: &ForgeRemote, branch: &str) -> Result<BranchTip> {
        let (token, is_oauth) = self.require_token(remote).await?;
        let (owner, name) = split_owner_repo(&remote.repo)?;
        let b = encode_path_segment(branch);
        let url = format!("{}/repos/{owner}/{name}/branches/{b}", self.api_base(remote.kind, &remote.host));
        let req = http::client(API_TIMEOUT)?.get(&url).header("Authorization", Self::auth_header(&token, is_oauth));
        let resp = req.send().await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(BranchTip::Gone);
        }
        let body: Value = resp.error_for_status()?.json().await?;
        Ok(BranchTip::At {
            sha: body["commit"]["id"].as_str().unwrap_or_default().to_owned(),
            protected: body["protected"].as_bool().unwrap_or(true),
        })
    }

    async fn author_trust(
        &self,
        remote: &ForgeRemote,
        username: &str,
        cache: &mut HashMap<String, AuthorTrust>,
    ) -> AuthorTrust {
        let user = username.trim();
        if user.is_empty() {
            return AuthorTrust::Untrusted;
        }
        let key = user.to_ascii_lowercase();
        if let Some(&cached) = cache.get(&key) {
            return cached;
        }
        let Ok((owner, name)) = split_owner_repo(&remote.repo) else {
            return AuthorTrust::Untrusted;
        };
        let u = encode_path_segment(user);
        let trust = match self
            .api_json(
                remote,
                reqwest::Method::GET,
                &format!("/repos/{owner}/{name}/collaborators/{u}/permission"),
                None,
                API_TIMEOUT,
            )
            .await
        {
            Ok(v) if matches!(v["permission"].as_str(), Some("admin" | "write" | "owner")) => AuthorTrust::Trusted,
            _ => AuthorTrust::Untrusted,
        };
        cache.insert(key, trust);
        trust
    }

    async fn merged_branch_from_pr(&self, remote: &ForgeRemote, pr: &Value) -> Option<MergedBranch> {
        if !pr["merged"].as_bool().unwrap_or(false) {
            return None;
        }
        let name = pr["head"]["ref"].as_str().unwrap_or_default().to_owned();
        let base = pr["base"]["ref"].as_str().unwrap_or_default();
        if name.is_empty() || name == base {
            return None;
        }
        let head = pr["head"]["sha"].as_str().unwrap_or_default().to_owned();
        let fork = pr_is_fork(pr);
        let tip =
            if fork { BranchTip::Gone } else { self.branch_tip(remote, &name).await.unwrap_or(BranchTip::Unknown) };
        Some(merged_branch(name, head, fork, tip))
    }
}

/// The part of a list's query that asks for what `me` opened, by the `name` it has there. Anyone
/// else's name is not asked for: a server that does not know it refuses the whole list.
fn opened_by_me(name: &str, me: &str) -> String {
    if me.is_empty() { String::new() } else { format!("&{name}={}", encode_path_segment(me)) }
}

impl ForgeProvider for ForgejoProvider {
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
            let (owner, name) = split_owner_repo(&remote.repo).ok()?;
            let list = self
                .api_json(
                    &remote,
                    reqwest::Method::GET,
                    &format!("/repos/{owner}/{name}/pulls?state=all&sort=recentupdate&limit=30"),
                    None,
                    API_TIMEOUT,
                )
                .await
                .ok()?;
            let matched =
                list.as_array()?.iter().find(|pr| !pr_is_fork(pr) && pr["head"]["ref"].as_str() == Some(branch));
            Some(parse_branch_pr(matched))
        })
    }

    fn delete_merged_ref<'a>(&'a self, folder: &'a Path, branch: &'a str) -> ForgeFuture<'a, bool> {
        Box::pin(async move {
            let Some(remote) = self.detect_remote(folder) else { return false };
            let Ok((owner, name)) = split_owner_repo(&remote.repo) else { return false };
            let Ok(list) = self
                .api_json(
                    &remote,
                    reqwest::Method::GET,
                    &format!("/repos/{owner}/{name}/pulls?state=closed&sort=recentupdate&limit=30"),
                    None,
                    API_TIMEOUT,
                )
                .await
            else {
                return false;
            };
            let Some(pr) = list.as_array().and_then(|arr| {
                arr.iter().find(|p| {
                    !pr_is_fork(p)
                        && p["head"]["ref"].as_str() == Some(branch)
                        && p["merged"].as_bool().unwrap_or(false)
                })
            }) else {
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
            let Ok((owner, name)) = split_owner_repo(&remote.repo) else { return Vec::new() };
            let Ok(list) = self
                .api_json(
                    &remote,
                    reqwest::Method::GET,
                    &format!("/repos/{owner}/{name}/pulls?state=open&limit=30"),
                    None,
                    API_TIMEOUT,
                )
                .await
            else {
                return Vec::new();
            };
            list.as_array().map(|arr| arr.iter().filter_map(parse_open_pull).collect()).unwrap_or_default()
        })
    }

    fn list_repos<'a>(
        &'a self,
        ctx: ForgeCtx<'a>,
        query: &'a str,
        limit: usize,
    ) -> ForgeFuture<'a, Result<Vec<ForgeRepo>>> {
        Box::pin(async move {
            let kind = self.kind_for_host(ctx.host).context("That host is not Codeberg or a connected Gitea.")?;
            let remote = &ForgeRemote { kind, host: ctx.host.to_owned(), repo: String::new() };
            let per_page = if query.trim().is_empty() { limit.min(LARGEST_PAGE) } else { LARGEST_PAGE };
            // A server too old to know `order_by` ignores it.
            let mut repos = first_matching(
                limit,
                |repo| repo_named(repo, query),
                |page| async move {
                    let (items, more) = self.page(remote, "/user/repos?order_by=recentupdate", per_page, page).await?;
                    Ok((items.iter().filter_map(|v| parse_repo(v, remote)).collect(), more))
                },
            )
            .await?;
            repos.sort_by_key(|repo| std::cmp::Reverse(repo.updated_ms));
            Ok(repos)
        })
    }

    fn list_pulls<'a>(&'a self, ctx: ForgeCtx<'a>, asked: ListQuery<'a>) -> ForgeFuture<'a, Result<Vec<PullSummary>>> {
        Box::pin(async move {
            let remote = self.remote_at(ctx)?;
            let (owner, name) = split_owner_repo(&remote.repo)?;
            let gitea_state = match asked.state {
                "all" => "all",
                "closed" | "merged" => "closed",
                _ => "open",
            };
            let me = me_for(&asked, &remote.host, self.fetch_viewer_login(&remote)).await?;
            let needle = asked.query.trim().to_ascii_lowercase();
            // Gitea neither searches pull requests nor tells merged ones apart, so more are read.
            let filtered = asked.state == "merged" || !needle.is_empty() || asked.author.is_some();
            let wanted = |pull: &PullSummary| {
                (asked.state != "merged" || pull.state == "merged")
                    && asked.wants(&pull.author, &me)
                    && (needle.is_empty()
                        || pull.title.to_ascii_lowercase().contains(&needle)
                        || pull.head_branch.to_ascii_lowercase().contains(&needle)
                        || pull.number.to_string() == needle)
            };
            let mine = opened_by_me("poster", &me);
            let path = &format!("/repos/{owner}/{name}/pulls?state={gitea_state}&sort=recentupdate{mine}");
            let per_page = if filtered { LARGEST_PAGE } else { asked.limit.min(LARGEST_PAGE) };
            let remote = &remote;
            first_matching(asked.limit, wanted, |page| async move {
                let (items, more) = self.page(remote, path, per_page, page).await?;
                Ok((items.iter().filter_map(|v| parse_pull_summary(v, remote)).collect(), more))
            })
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
            let (owner, name) = split_owner_repo(&remote.repo)?;
            let gitea_state = match asked.state {
                "all" => "all",
                "closed" => "closed",
                _ => "open",
            };
            let me = me_for(&asked, &remote.host, self.fetch_viewer_login(&remote)).await?;
            let mine = opened_by_me("created_by", &me);
            let mut path = format!("/repos/{owner}/{name}/issues?type=issues&state={gitea_state}{mine}");
            if !asked.query.trim().is_empty() {
                path.push_str("&q=");
                path.push_str(&encode_path_segment(asked.query.trim()));
            }
            let per_page = if asked.author.is_none() { asked.limit.min(LARGEST_PAGE) } else { LARGEST_PAGE };
            let (remote, path) = (&remote, &path);
            first_matching(
                asked.limit,
                |issue: &IssueSummary| asked.wants(&issue.author, &me),
                |page| async move {
                    let (items, more) = self.page(remote, path, per_page, page).await?;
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
                parse_pull_summary(&pr, &remote).context("Forgejo/Gitea returned an invalid pull request.")?;
            let (checks, reviews, raw_comments, merged, viewer) = tokio::join!(
                self.fetch_checks(&remote, &pr),
                self.fetch_reviews(&remote, number),
                self.fetch_comments(&remote, number),
                self.merged_branch_from_pr(&remote, &pr),
                self.fetch_viewer_login(&remote),
            );
            let own = opened_by(Some(&summary.author), Some(&viewer));
            let (checks, raw_comments) = (checks.unwrap_or_default(), raw_comments.unwrap_or_default());
            let (reviews, inline) = reviews.unwrap_or_default();
            summary.review_decision = parse_review_decision(&reviews);
            if !checks.is_empty() {
                summary.checks = rollup_checks(&checks);
            }
            let threads = inline_threads(&inline);
            let comments = with_reviews(
                raw_comments.iter().filter_map(parse_comment).collect(),
                reviews.iter().filter_map(parse_review).collect(),
            );
            summary.comment_count = comments.len() as u32 + threads.iter().filter(|t| !t.resolved).count() as u32;
            let detail = PullDetail {
                summary,
                body: pr["body"].as_str().unwrap_or_default().to_owned(),
                additions: pr["additions"].as_u64().unwrap_or(0) as u32,
                deletions: pr["deletions"].as_u64().unwrap_or(0) as u32,
                changed_files: pr["changed_files"].as_u64().unwrap_or(0) as u32,
                checks,
                threads,
                comments,
                allowed_merge_methods: vec![MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase],
                branch: BranchLeft::Kept,
                capabilities: ForgeCapabilities::forgejo(),
                own,
                ..PullDetail::default()
            };
            Ok((detail, merged))
        })
    }

    fn issue_detail<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Result<IssueDetail>> {
        Box::pin(async move {
            let remote = self.remote_at(ctx)?;
            let (owner, name) = split_owner_repo(&remote.repo)?;
            let issue = self
                .api_json(
                    &remote,
                    reqwest::Method::GET,
                    &format!("/repos/{owner}/{name}/issues/{number}"),
                    None,
                    API_TIMEOUT,
                )
                .await?;
            let summary = parse_issue_summary(&issue, &remote).context("Forgejo/Gitea returned an invalid issue.")?;
            let raw_comments = self.fetch_comments(&remote, number).await.unwrap_or_default();
            let comments = raw_comments.iter().filter_map(parse_comment).collect();
            Ok(IssueDetail {
                summary,
                body: issue["body"].as_str().unwrap_or_default().to_owned(),
                comments,
                ..IssueDetail::default()
            })
        })
    }

    fn pull_link_meta<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrLinkMeta>> {
        Box::pin(async move {
            let remote = self.target(ctx)?;
            let pr = self.fetch_pr_raw(&remote, number).await.ok()?;
            let viewer = self.fetch_viewer_login(&remote).await;
            let author = pr["user"]["login"].as_str().unwrap_or_default();
            let authored_by_viewer = !viewer.is_empty() && author.eq_ignore_ascii_case(&viewer);
            Some(PrLinkMeta {
                repo: remote.repo,
                number,
                title: pr["title"].as_str().unwrap_or_default().to_owned(),
                url: pr["html_url"].as_str().unwrap_or_default().to_owned(),
                state: pr_state_str(&pr),
                head_sha: pr["head"]["sha"].as_str().unwrap_or_default().to_owned(),
                head_ref: pr["head"]["ref"].as_str().unwrap_or_default().to_owned(),
                draft: pr_is_draft(&pr),
                created_ms: pr["created_at"].as_str().and_then(crate::time::parse_rfc3339_ms),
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
            let live = pr["head"]["sha"].as_str().unwrap_or_default().to_owned();
            if !expected_head.is_empty() {
                ensure_head(&format!("PR #{number}"), &live, expected_head)?;
            }
            let (owner, name) = split_owner_repo(&remote.repo)?;
            // `/files` lists the files without their patches, so they come from the diff itself.
            let path = format!("/repos/{owner}/{name}/pulls/{number}.diff");
            let diff = self.api_text(&remote, reqwest::Method::GET, &path, None, API_TIMEOUT).await?;
            Ok((live, split_unified_diff(&diff)))
        })
    }

    fn pr_watch_snapshot<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrSnapshot>> {
        Box::pin(async move {
            let remote = self.target(ctx)?;
            let pr = self.fetch_pr_raw(&remote, number).await.ok()?;
            let head_sha = pr["head"]["sha"].as_str().unwrap_or_default().to_owned();
            let (checks, reviews, raw_comments, viewer) = tokio::join!(
                self.fetch_checks(&remote, &pr),
                self.fetch_reviews(&remote, number),
                self.fetch_comments(&remote, number),
                self.fetch_viewer_login(&remote),
            );
            // What could not be read is not taken for nothing: that would look like green checks, and
            // later bring every old comment back as a new one.
            let (checks, (reviews, inline), raw_comments) = (checks.ok()?, reviews.ok()?, raw_comments.ok()?);
            let mut trust_cache: HashMap<String, AuthorTrust> = HashMap::new();
            let mut remarks = Vec::new();
            let unresolved = inline.iter().filter(|c| !c["resolver"].is_object());
            for comment in raw_comments.iter().chain(unresolved) {
                let Some(id) = comment["id"].as_u64().map(|n| n.to_string()) else { continue };
                let author = comment["user"]["login"].as_str().unwrap_or_default().to_owned();
                let trust = self.author_trust(&remote, &author, &mut trust_cache).await;
                remarks.push(PrRemark {
                    id,
                    author,
                    trust,
                    body: comment["body"].as_str().unwrap_or_default().to_owned(),
                    path: comment["path"].as_str().filter(|p| !p.is_empty()).map(str::to_owned),
                    line: inline_line(comment),
                    updated_ms: parse_iso_ms(comment["updated_at"].as_str()),
                });
            }
            for rev in &reviews {
                let body = rev["body"].as_str().unwrap_or_default().trim();
                if body.is_empty() || rev["dismissed"].as_bool().unwrap_or(false) {
                    continue;
                }
                let Some(id) = rev["id"].as_u64().map(|n| format!("rev-{n}")) else { continue };
                let author = rev["user"]["login"].as_str().unwrap_or_default().to_owned();
                let trust = self.author_trust(&remote, &author, &mut trust_cache).await;
                remarks.push(PrRemark {
                    id,
                    author,
                    trust,
                    body: body.to_owned(),
                    path: None,
                    line: None,
                    updated_ms: parse_iso_ms(rev["submitted_at"].as_str()),
                });
            }
            let state = if pr["merged"].as_bool().unwrap_or(false) {
                "MERGED"
            } else if pr["state"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("closed")) {
                "CLOSED"
            } else {
                "OPEN"
            }
            .to_owned();
            Some(PrSnapshot {
                number,
                state,
                url: pr["html_url"].as_str().unwrap_or_default().to_owned(),
                head_sha,
                base_branch: pr["base"]["ref"].as_str().unwrap_or("main").to_owned(),
                mergeable: parse_mergeability(&pr),
                review_decision: parse_review_decision(&reviews),
                viewer,
                author: pr["user"]["login"].as_str().unwrap_or_default().to_owned(),
                checks_unread: checks.len() >= CHECKS_READ,
                checks,
                remarks,
            })
        })
    }

    fn pr_head_sha<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<String>> {
        Box::pin(async move {
            let remote = self.remote_of(folder)?;
            let pr = self.fetch_pr_raw(&remote, number).await?;
            let sha = pr["head"]["sha"].as_str().unwrap_or_default().to_owned();
            if sha.is_empty() {
                bail!("{} did not report a head commit SHA for PR #{number}.", remote.kind.display_name());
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
        Box::pin(async { bail!("Reading CI job logs directly from Icebow is not supported on Forgejo/Gitea yet.") })
    }

    fn ci_logs<'a>(
        &'a self,
        _folder: &'a Path,
        _commit: &'a str,
        _check: Option<&'a str>,
        _tail_lines: Option<u32>,
    ) -> ForgeFuture<'a, Result<String>> {
        Box::pin(async { bail!("Reading CI job logs directly from Icebow is not supported on Forgejo/Gitea yet.") })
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
            let (owner, name) = split_owner_repo(&remote.repo)?;
            let do_method = match method {
                MergeMethod::Squash => "squash",
                MergeMethod::Merge => "merge",
                MergeMethod::Rebase => "rebase",
            };
            let mut payload = json!({
                "Do": do_method,
                "head_commit_id": live,
                "delete_branch_after_merge": false,
            });
            let title = title.trim();
            if !title.is_empty() && method != MergeMethod::Rebase {
                payload["MergeTitleField"] = json!(title);
            }
            self.api_json(
                &remote,
                reqwest::Method::POST,
                &format!("/repos/{owner}/{name}/pulls/{number}/merge"),
                Some(payload),
                MUTATE_TIMEOUT,
            )
            .await?;
            Ok(live)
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
            let (owner, name) = split_owner_repo(&remote.repo)?;
            let event = match verdict {
                ReviewVerdict::Approve => "APPROVED",
                ReviewVerdict::RequestChanges => "REQUEST_CHANGES",
                ReviewVerdict::Comment => "COMMENT",
            };
            self.api_json(
                &remote,
                reqwest::Method::POST,
                &format!("/repos/{owner}/{name}/pulls/{number}/reviews"),
                Some(json!({ "event": event, "body": body.trim(), "commit_id": live })),
                MUTATE_TIMEOUT,
            )
            .await?;
            Ok(live)
        })
    }

    fn post_comment<'a>(
        &'a self,
        folder: &'a Path,
        _kind: GitHubKind,
        number: u64,
        body: &'a str,
    ) -> ForgeFuture<'a, Result<()>> {
        Box::pin(async move {
            if body.trim().is_empty() {
                bail!("Comment body cannot be empty.");
            }
            let remote = self.remote_of(folder)?;
            let (owner, name) = split_owner_repo(&remote.repo)?;
            self.api_json(
                &remote,
                reqwest::Method::POST,
                &format!("/repos/{owner}/{name}/issues/{number}/comments"),
                Some(json!({ "body": body.trim() })),
                MUTATE_TIMEOUT,
            )
            .await?;
            Ok(())
        })
    }

    fn delete_ref<'a>(&'a self, folder: &'a Path, id: &'a str) -> ForgeFuture<'a, Result<()>> {
        Box::pin(async move {
            let remote = self.remote_of(folder)?;
            let (owner, name) = split_owner_repo(&remote.repo)?;
            let branch = encode_path_segment(id);
            self.api_json(
                &remote,
                reqwest::Method::DELETE,
                &format!("/repos/{owner}/{name}/branches/{branch}"),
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
            let (owner, name) = split_owner_repo(&remote.repo)?;
            // A title that begins so is what makes one a draft there.
            let title = if new.draft { format!("WIP: {}", new.title) } else { new.title.clone() };
            let payload = json!({ "title": title, "body": new.body, "head": new.head, "base": new.base });
            let path = format!("/repos/{owner}/{name}/pulls");
            let told = self.api_json(&remote, reqwest::Method::POST, &path, Some(payload), MUTATE_TIMEOUT).await?;
            OpenedPull::of(&told, "number", "/html_url")
        })
    }

    fn revert_pr<'a>(&'a self, _folder: &'a Path, _number: u64) -> ForgeFuture<'a, Result<u64>> {
        Box::pin(async { bail!("Reverting pull requests directly from Icebow is not supported on Forgejo/Gitea yet.") })
    }
}

fn split_owner_repo(repo: &str) -> Result<(&str, &str)> {
    repo.split_once('/')
        .filter(|(o, n)| !o.is_empty() && !n.is_empty() && !n.contains('/'))
        .with_context(|| format!("Invalid Gitea/Codeberg repository `{repo}` (expected owner/repo)."))
}

fn extract_gitea_error(text: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text).ok()?;
    v["message"].as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

fn pr_state_str(pr: &Value) -> String {
    if pr["merged"].as_bool().unwrap_or(false) {
        "merged".to_owned()
    } else {
        pr["state"].as_str().unwrap_or("open").to_ascii_lowercase()
    }
}

fn pr_is_draft(pr: &Value) -> bool {
    pr["draft"].as_bool().unwrap_or(false)
        || pr["title"].as_str().is_some_and(|t| {
            let lower = t.trim_start().to_ascii_lowercase();
            lower.starts_with("wip:") || lower.starts_with("[wip]") || lower.starts_with("draft:")
        })
}

fn pr_is_fork(pr: &Value) -> bool {
    match (pr["head"]["repo_id"].as_u64(), pr["base"]["repo_id"].as_u64()) {
        (Some(h), Some(b)) => h != b,
        _ => false,
    }
}

fn parse_mergeability(pr: &Value) -> Mergeability {
    match pr["mergeable"].as_bool() {
        Some(true) => Mergeability::Mergeable,
        Some(false) => Mergeability::Conflicting,
        None => Mergeability::Unknown,
    }
}

fn required_contexts(branch: &Value) -> Vec<String> {
    let asked = branch["status_check_contexts"].as_array().filter(|_| branch["enable_status_check"] == true);
    asked.into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// Whether the check `name` is one that `pattern` asks for. What is no pattern asks for the check of
/// that very name.
fn context_matches(pattern: &str, name: &str) -> bool {
    pattern == name || Glob::parse(pattern).is_some_and(|glob| glob.matches(name))
}

fn parse_commit_statuses(v: &Value) -> Vec<CheckItem> {
    let list = v["statuses"].as_array().or_else(|| v.as_array()).map(Vec::as_slice).unwrap_or_default();
    list.iter()
        .filter_map(|s| {
            let name = s["context"].as_str().filter(|n| !n.is_empty())?.to_owned();
            let (status, conclusion) = match s["status"].as_str().unwrap_or_default() {
                "success" => ("completed", "success"),
                "failure" | "error" => ("completed", "failure"),
                "warning" => ("completed", "neutral"),
                "skipped" => ("completed", "skipped"),
                _ => ("in_progress", ""),
            };
            Some(CheckItem {
                name,
                status: status.to_owned(),
                conclusion: conclusion.to_owned(),
                url: s["target_url"].as_str().unwrap_or_default().to_owned(),
                required: false,
                awaiting_approval: false,
            })
        })
        .collect()
}

fn parse_review_decision(reviews: &[Value]) -> ReviewDecision {
    let mut latest_by_user: HashMap<&str, &str> = HashMap::new();
    for rev in reviews {
        // An approval is official only from someone whose approval counts for the branch.
        if rev["dismissed"].as_bool().unwrap_or(false) || rev["official"].as_bool() == Some(false) {
            continue;
        }
        let Some(user) = rev["user"]["login"].as_str() else { continue };
        let Some(state) = rev["state"].as_str() else { continue };
        if matches!(state, "APPROVED" | "REQUEST_CHANGES") {
            latest_by_user.insert(user, state);
        }
    }
    if latest_by_user.values().any(|s| *s == "REQUEST_CHANGES") {
        ReviewDecision::ChangesRequested
    } else if latest_by_user.values().any(|s| *s == "APPROVED") {
        ReviewDecision::Approved
    } else {
        ReviewDecision::None
    }
}

/// The line of the new file an inline comment is on, or of the old one when it is on a removed line.
fn inline_line(comment: &Value) -> Option<u32> {
    let line = |key: &str| comment[key].as_u64().filter(|n| *n > 0);
    line("position").or_else(|| line("original_position")).map(|n| n as u32)
}

/// Inline comments on the same line make one thread: Gitea files each reply as a review of its own.
fn inline_threads(inline: &[Value]) -> Vec<ReviewThread> {
    let mut threads: Vec<ReviewThread> = Vec::new();
    for raw in inline {
        let Some(comment) = parse_comment(raw) else { continue };
        let (path, line) = (raw["path"].as_str().unwrap_or_default(), inline_line(raw));
        let resolved = raw["resolver"].is_object();
        if let Some(thread) = threads.iter_mut().find(|t| t.path == path && t.line == line) {
            thread.author.clone_from(&comment.author);
            thread.body.clone_from(&comment.body);
            thread.updated_ms = comment.updated_ms;
            thread.resolved |= resolved;
            thread.comments.push(comment);
            continue;
        }
        threads.push(ReviewThread {
            id: comment.id.clone(),
            path: path.to_owned(),
            line,
            author: comment.author.clone(),
            body: comment.body.clone(),
            resolved,
            updated_ms: comment.updated_ms,
            comments: vec![comment],
        });
    }
    threads
}

fn parse_branch_pr(matched: Option<&Value>) -> BranchPr {
    let Some(pr) = matched else { return BranchPr::None };
    if pr_is_fork(pr) {
        return BranchPr::None;
    }
    let number = pr["number"].as_u64();
    let url = pr["html_url"].as_str().unwrap_or_default().to_owned();
    let head = pr["head"]["sha"].as_str().unwrap_or_default().to_owned();
    if pr["merged"].as_bool().unwrap_or(false) {
        BranchPr::Merged { pr: number.map(|n| PullRequest { number: n, url }), head }
    } else if pr["state"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("open")) {
        match number {
            Some(n) => BranchPr::Open { pr: PullRequest { number: n, url }, head },
            None => BranchPr::None,
        }
    } else {
        BranchPr::None
    }
}

fn parse_open_pull(pr: &Value) -> Option<OpenPull> {
    Some(OpenPull {
        number: pr["number"].as_u64()?,
        title: pr["title"].as_str()?.to_owned(),
        branch: pr["head"]["ref"].as_str()?.to_owned(),
        fork: pr_is_fork(pr),
        draft: pr_is_draft(pr),
    })
}

fn parse_repo(repo: &Value, remote: &ForgeRemote) -> Option<ForgeRepo> {
    let text = |key: &str| repo[key].as_str().unwrap_or_default().to_owned();
    Some(ForgeRepo {
        kind: remote.kind,
        host: remote.host.clone(),
        full_name: repo["full_name"].as_str()?.to_owned(),
        description: text("description"),
        // `internal` ones are for the people signed in to the server.
        private: repo["private"].as_bool().unwrap_or(false) || repo["internal"].as_bool().unwrap_or(false),
        archived: repo["archived"].as_bool().unwrap_or(false),
        default_branch: text("default_branch"),
        html_url: text("html_url"),
        updated_ms: parse_iso_ms(repo["updated_at"].as_str()),
    })
}

fn parse_pull_summary(pr: &Value, remote: &ForgeRemote) -> Option<PullSummary> {
    let number = pr["number"].as_u64()?;
    let labels = pr["labels"]
        .as_array()
        .map(|arr| arr.iter().filter_map(|l| l["name"].as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    Some(PullSummary {
        forge: remote.kind,
        forge_host: remote.host.clone(),
        number,
        title: pr["title"].as_str().unwrap_or_default().to_owned(),
        url: pr["html_url"].as_str().unwrap_or_default().to_owned(),
        state: pr_state_str(pr),
        repo: remote.repo.clone(),
        author: pr["user"]["login"].as_str().unwrap_or_default().to_owned(),
        draft: pr_is_draft(pr),
        fork: pr_is_fork(pr),
        head_branch: pr["head"]["ref"].as_str().unwrap_or_default().to_owned(),
        base_branch: pr["base"]["ref"].as_str().unwrap_or_default().to_owned(),
        head_sha: pr["head"]["sha"].as_str().unwrap_or_default().to_owned(),
        mergeable: parse_mergeability(pr),
        review_decision: ReviewDecision::None,
        checks: CheckRollup::None,
        comment_count: pr["comments"].as_u64().unwrap_or(0) as u32,
        updated_ms: parse_iso_ms(pr["updated_at"].as_str()),
        labels,
        linked_sessions: Vec::new(),
        reviewed_head_sha: None,
        project: None,
    })
}

fn parse_issue_summary(issue: &Value, remote: &ForgeRemote) -> Option<IssueSummary> {
    let number = issue["number"].as_u64()?;
    let labels = issue["labels"]
        .as_array()
        .map(|arr| arr.iter().filter_map(|l| l["name"].as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    Some(IssueSummary {
        forge: remote.kind,
        forge_host: remote.host.clone(),
        number,
        title: issue["title"].as_str().unwrap_or_default().to_owned(),
        url: issue["html_url"].as_str().unwrap_or_default().to_owned(),
        state: issue["state"].as_str().unwrap_or("open").to_ascii_lowercase(),
        repo: remote.repo.clone(),
        author: issue["user"]["login"].as_str().unwrap_or_default().to_owned(),
        comment_count: issue["comments"].as_u64().unwrap_or(0) as u32,
        updated_ms: parse_iso_ms(issue["updated_at"].as_str()),
        labels,
        linked_sessions: Vec::new(),
        project: None,
    })
}

fn parse_comment(c: &Value) -> Option<GitHubComment> {
    let id = c["id"].as_u64().map(|n| n.to_string())?;
    Some(GitHubComment {
        id,
        author: c["user"]["login"].as_str().unwrap_or_default().to_owned(),
        body: c["body"].as_str().unwrap_or_default().to_owned(),
        updated_ms: parse_iso_ms(c["updated_at"].as_str()),
    })
}

/// What a review says of the pull request as a whole.
fn parse_review(r: &Value) -> Option<GitHubComment> {
    Some(GitHubComment {
        id: r["id"].as_u64().map(|n| format!("rev-{n}"))?,
        author: r["user"]["login"].as_str().unwrap_or_default().to_owned(),
        body: r["body"].as_str().unwrap_or_default().trim().to_owned(),
        updated_ms: parse_iso_ms(r["submitted_at"].as_str()),
    })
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

    async fn spawn_mock_forgejo(routes: MockRoutes, seen: SeenRequests) -> String {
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
                    let (status, resp_body) = matched.unwrap_or((404, r#"{"message":"Not Found"}"#.to_owned()));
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
    fn a_required_check_is_found_by_its_pattern() {
        for (pattern, name) in [("ci / *", "ci / test (push)"), ("{ci,lint}", "lint"), ("ci [push]", "ci [push]")] {
            assert!(context_matches(pattern, name), "{pattern} {name}");
        }
        for (pattern, name) in [("ci / *", "lint"), ("{ci,lint}", "other"), ("ci[", "other")] {
            assert!(!context_matches(pattern, name), "{pattern} {name}");
        }
        assert_eq!(
            required_contexts(&json!({ "enable_status_check": false, "status_check_contexts": ["ci"] })),
            [""; 0]
        );
    }

    #[test]
    fn forgejo_parses_codeberg_and_registered_gitea_hosts() {
        let home = std::env::temp_dir().join(format!("icebow-fj-parse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let conns = ForgeConnectors::open(&home).unwrap();
        conns.set(ForgeKind::Gitea, "git.home.lan", Some("gt-tok"), None).unwrap();
        let fj = ForgejoProvider::new(conns);

        assert_eq!(
            fj.parse_remote("https://codeberg.org/ada/icebow.git"),
            Some(ForgeRemote { kind: ForgeKind::Codeberg, host: "codeberg.org".into(), repo: "ada/icebow".into() })
        );
        assert_eq!(
            fj.parse_remote("git@git.home.lan:ada/tools.git"),
            Some(ForgeRemote { kind: ForgeKind::Gitea, host: "git.home.lan".into(), repo: "ada/tools".into() })
        );
        assert_eq!(fj.parse_remote("https://github.com/ada/icebow.git"), None);
        assert_eq!(
            fj.parse_item_url_remote("https://codeberg.org/ada/icebow/pulls/7#issuecomment-2"),
            Some((
                ForgeRemote { kind: ForgeKind::Codeberg, host: "codeberg.org".into(), repo: "ada/icebow".into() },
                GitHubKind::PullRequest,
                7,
            ))
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn forgejo_provider_sends_head_commit_id_on_merge_and_enforces_author_trust() {
        let home = std::env::temp_dir().join(format!("icebow-fj-http-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo_dir = home.join("repo");
        init_repo(&repo_dir, "https://codeberg.org/ada/icebow.git");

        let conns = ForgeConnectors::open(&home).unwrap();
        conns.set(ForgeKind::Codeberg, "codeberg.org", Some("cb-token"), None).unwrap();

        let pr_json = json!({
            "number": 7,
            "title": "Add Codeberg adapter",
            "body": "Uses native head_commit_id.",
            "html_url": "https://codeberg.org/ada/icebow/pulls/7",
            "state": "open",
            "merged": false,
            "draft": false,
            "mergeable": true,
            "comments": 2,
            "additions": 40,
            "deletions": 5,
            "changed_files": 2,
            "updated_at": "2026-04-12T10:20:30Z",
            "user": { "login": "ada" },
            "head": { "ref": "feat/codeberg", "sha": "cafe1234", "repo_id": 1 },
            "base": { "ref": "main", "repo_id": 1 },
            "labels": [{ "name": "forge" }]
        })
        .to_string();

        let routes = Arc::new(Mutex::new(vec![
            (
                "GET".into(),
                "/api/v1/repos/ada/icebow/pulls?state=open&sort=recentupdate&limit=30".into(),
                200,
                format!("[{pr_json}]"),
            ),
            ("GET".into(), "/api/v1/repos/ada/icebow/pulls/7".into(), 200, pr_json.clone()),
            (
                "GET".into(),
                "/api/v1/repos/ada/icebow/commits/cafe1234/status?limit=50".into(),
                200,
                json!({ "statuses": [{ "context": "woodpecker", "status": "success", "target_url": "https://ci.codeberg.org/1" }] }).to_string(),
            ),
            (
                "GET".into(),
                "/api/v1/repos/ada/icebow/pulls/7/reviews/10/comments".into(),
                200,
                json!([
                    { "id": 301, "body": "Rename this", "path": "src/lib.rs", "position": 12, "updated_at": "2026-04-12T12:21:00+02:00", "user": { "login": "collab" }, "resolver": null },
                    { "id": 302, "body": "Done already", "path": "src/old.rs", "position": 3, "updated_at": "2026-04-12T10:21:00Z", "user": { "login": "collab" }, "resolver": { "login": "ada" } }
                ])
                .to_string(),
            ),
            (
                "GET".into(),
                "/api/v1/repos/ada/icebow/pulls/7.diff".into(),
                200,
                "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-a\n+b\n".into(),
            ),
            (
                "GET".into(),
                "/api/v1/repos/ada/icebow/pulls/7/reviews?limit=50&page=1".into(),
                200,
                json!([{ "id": 10, "comments_count": 2, "state": "APPROVED", "body": "LGTM", "dismissed": false, "submitted_at": "2026-04-12T10:21:00Z", "user": { "login": "collab" } }]).to_string(),
            ),
            (
                "GET".into(),
                "/api/v1/repos/ada/icebow/issues/7/comments".into(),
                200,
                json!([
                    { "id": 201, "body": "Looks solid", "updated_at": "2026-04-12T10:22:00Z", "user": { "login": "collab" } },
                    { "id": 202, "body": "Untrusted drive-by", "updated_at": "2026-04-12T10:23:00Z", "user": { "login": "outsider" } }
                ])
                .to_string(),
            ),
            (
                "GET".into(),
                "/api/v1/repos/ada/icebow/branches/main".into(),
                200,
                r#"{"enable_status_check":true,"status_check_contexts":["wood*","deploy / *"]}"#.into(),
            ),
            ("GET".into(), "/api/v1/user".into(), 200, r#"{"login":"ada"}"#.into()),
            (
                "GET".into(),
                "/api/v1/repos/ada/icebow/collaborators/collab/permission".into(),
                200,
                r#"{"permission":"write"}"#.into(),
            ),
            (
                "GET".into(),
                "/api/v1/repos/ada/icebow/collaborators/outsider/permission".into(),
                200,
                r#"{"permission":"read"}"#.into(),
            ),
            ("POST".into(), "/api/v1/repos/ada/icebow/pulls/7/merge".into(), 200, String::new()),
            ("POST".into(), "/api/v1/repos/ada/icebow/pulls/7/reviews".into(), 200, r#"{"id":11}"#.into()),
        ]));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let base = spawn_mock_forgejo(routes, seen.clone()).await;
        let fj = ForgejoProvider::with_api_base(conns, base);

        let pulls = fj.list_pulls(ForgeCtx::of(&repo_dir), ListQuery::open(30)).await.unwrap();
        assert_eq!(pulls.len(), 1);
        assert_eq!(pulls[0].forge, ForgeKind::Codeberg);
        assert_eq!(pulls[0].forge_host, "codeberg.org");

        let (detail, _) = fj.pull(ForgeCtx::of(&repo_dir), 7).await.unwrap();
        assert_eq!(detail.summary.review_decision, ReviewDecision::Approved);
        assert_eq!(detail.summary.checks, CheckRollup::Pending, "a required check has yet to report");
        assert!(detail.capabilities.expected_head_sha_merge);
        assert!(!detail.capabilities.check_logs);
        let inline = detail.threads.iter().find(|t| t.path == "src/lib.rs").unwrap();
        assert_eq!((inline.line, inline.resolved), (Some(12), false));
        let said: Vec<&str> = detail.comments.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(said, ["rev-10", "201", "202"], "what a review says is said of the whole");

        let (_, files) = fj.pull_files(&repo_dir, 7, "cafe1234").await.unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0].patch.ends_with("@@ -1 +1 @@\n-a\n+b"));

        let snap = fj.pr_watch_snapshot(ForgeCtx::new(&repo_dir, "ada/icebow"), 7).await.unwrap();
        assert!(snap.remarks.iter().find(|r| r.author == "collab").unwrap().trusted_for_auto_wake());
        assert!(!snap.remarks.iter().find(|r| r.author == "outsider").unwrap().trusted_for_auto_wake());

        let checks: Vec<_> = snap.checks.iter().map(|c| (c.name.as_str(), c.status.as_str())).collect();
        assert_eq!(checks, [("woodpecker", "completed"), ("deploy / *", "expected")]);

        let inline = snap.remarks.iter().find(|r| r.id == "301").unwrap();
        assert_eq!((inline.path.as_deref(), inline.line), (Some("src/lib.rs"), Some(12)));
        assert_eq!(inline.updated_ms, parse_iso_ms(Some("2026-04-12T10:21:00Z")));
        assert!(!snap.remarks.iter().any(|r| r.id == "302"), "resolved comments are not news");

        // Stale SHA refused; matching SHA passes native `head_commit_id`.
        assert!(fj.merge_pr(&repo_dir, 7, "stale", MergeMethod::Squash, "").await.is_err());
        let sha = fj.merge_pr(&repo_dir, 7, "cafe1234", MergeMethod::Squash, "Tides (#7)").await.unwrap();
        assert_eq!(sha, "cafe1234");
        let merge_body =
            seen.lock().unwrap().iter().find(|(m, p, _)| m == "POST" && p.ends_with("/merge")).unwrap().2.clone();
        assert!(merge_body.contains("\"head_commit_id\":\"cafe1234\""), "{merge_body}");
        assert!(merge_body.contains("\"Do\":\"squash\""), "{merge_body}");
        assert!(merge_body.contains("\"MergeTitleField\":\"Tides (#7)\""), "{merge_body}");

        let rev_sha =
            fj.submit_review(&repo_dir, 7, ReviewVerdict::Approve, "Ship it", Some("cafe1234")).await.unwrap();
        assert_eq!(rev_sha, "cafe1234");

        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn forgejo_reads_repositories_and_items_without_a_checkout_and_never_tells_the_token() {
        let home = std::env::temp_dir().join(format!("icebow-fj-repos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let conns = ForgeConnectors::open(&home).unwrap();
        conns.set(ForgeKind::Codeberg, "codeberg.org", Some("cb-secret"), None).unwrap();
        let repo = |n: usize| {
            json!({ "full_name": format!("ada/r{n}"), "description": "d", "private": n == 1, "archived": n == 2,
                    "default_branch": "main", "html_url": format!("https://codeberg.org/ada/r{n}"),
                    "updated_at": "2026-04-12T10:20:30Z" })
        };
        let page = |of: std::ops::RangeInclusive<usize>| json!(of.map(repo).collect::<Vec<_>>()).to_string();
        let issue = json!([{ "number": 4, "title": "Crash", "state": "open", "user": { "login": "bob" } }]);
        let pull = |n: usize, title: &str| json!({ "number": n, "title": title, "state": "open" });
        let get = |path: &str, status: u16, body: String| ("GET".to_owned(), format!("/api/v1{path}"), status, body);
        let list = "/user/repos?order_by=recentupdate";
        let routes = Arc::new(Mutex::new(vec![
            get(&format!("{list}&limit=2"), 200, page(1..=2)),
            get(&format!("{list}&limit=50"), 200, page(1..=50)),
            get(&format!("{list}&limit=50&page=2"), 200, page(51..=60)),
            get("/repos/ada/r1/issues?type=issues&state=open&q=cra%20sh&limit=30", 200, issue.to_string()),
            get(
                "/repos/ada/r1/pulls?state=open&sort=recentupdate&limit=50",
                200,
                json!([pull(1, "Fix it"), pull(2, "Other")]).to_string(),
            ),
            get("/repos/ada/gone/issues/1", 401, r#"{"message":"token is required"}"#.into()),
        ]));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let fj = ForgejoProvider::with_api_base(conns, spawn_mock_forgejo(routes, seen.clone()).await);

        let on = |repo: &str| ForgeRemote { kind: ForgeKind::Codeberg, host: "codeberg.org".into(), repo: repo.into() };
        let host = on("");
        let host = ForgeCtx::at(&home, &host);
        let two = fj.list_repos(host, "", 2).await.unwrap();
        assert_eq!(two.iter().map(|r| (r.private, r.archived)).collect::<Vec<_>>(), [(true, false), (false, true)]);
        assert_eq!((two[0].full_name.as_str(), two[0].host.as_str()), ("ada/r1", "codeberg.org"));
        // A filter looks past the first page.
        let found = fj.list_repos(host, "ADA/R6", 50).await.unwrap();
        assert_eq!(found.iter().map(|r| r.full_name.as_str()).collect::<Vec<_>>(), ["ada/r6", "ada/r60"]);

        let r1 = on("ada/r1");
        let issues = fj
            .list_issues(ForgeCtx::at(&home, &r1), ListQuery { query: "cra sh", ..ListQuery::open(30) })
            .await
            .unwrap();
        assert_eq!((issues[0].number, issues[0].repo.as_str()), (4, "ada/r1"));
        let pulls =
            fj.list_pulls(ForgeCtx::at(&home, &r1), ListQuery { query: "fix", ..ListQuery::open(30) }).await.unwrap();
        assert_eq!(pulls.iter().map(|p| p.number).collect::<Vec<_>>(), [1]);

        let refused = fj.issue_detail(ForgeCtx::at(&home, &on("ada/gone")), 1).await.unwrap_err();
        assert!(!format!("{refused:?}").contains("cb-secret"), "{refused:?}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn forgejo_lists_only_what_the_author_asked_for_opened() {
        let home = std::env::temp_dir().join(format!("icebow-fj-author-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let conns = ForgeConnectors::open(&home).unwrap();
        conns.set(ForgeKind::Codeberg, "codeberg.org", Some("cb-token"), None).unwrap();
        let item = |n: u64, by: &str| json!({ "number": n, "title": "t", "state": "open", "user": { "login": by } });
        let get = |path: &str, body: Value| ("GET".to_owned(), format!("/api/v1{path}"), 200, body.to_string());
        let all = json!([item(1, "ada"), item(2, "bob"), item(3, "Ada")]);
        let routes = Arc::new(Mutex::new(vec![
            get("/user", json!({ "login": "ada" })),
            // One too old to know of `poster` lists everyone's.
            get("/repos/ada/r1/pulls?state=open&sort=recentupdate&poster=ada&limit=50", all.clone()),
            get("/repos/ada/r1/issues?type=issues&state=open&created_by=ada&limit=50", json!([item(4, "ada")])),
            // It refuses a list by someone it does not know, so it is not asked for one.
            get("/repos/ada/r1/pulls?state=open&sort=recentupdate&limit=50", all),
        ]));
        let base = spawn_mock_forgejo(routes.clone(), Arc::new(Mutex::new(Vec::new()))).await;
        let fj = ForgejoProvider::with_api_base(conns, base);
        let r1 = ForgeRemote { kind: ForgeKind::Codeberg, host: "codeberg.org".into(), repo: "ada/r1".into() };
        let ctx = ForgeCtx::at(&home, &r1);
        let numbers = |pulls: Vec<PullSummary>| pulls.iter().map(|pull| pull.number).collect::<Vec<_>>();

        let mine = ListQuery { author: Some(&ForgeAuthor::Me), ..ListQuery::open(30) };
        assert_eq!(numbers(fj.list_pulls(ctx, mine).await.unwrap()), [1, 3]);
        assert_eq!(fj.list_issues(ctx, mine).await.unwrap()[0].number, 4);
        let bob = ForgeAuthor::Login("bob".into());
        assert_eq!(numbers(fj.list_pulls(ctx, ListQuery { author: Some(&bob), ..mine }).await.unwrap()), [2]);

        routes.lock().unwrap()[0].2 = 401;
        let untold = fj.list_pulls(ctx, mine).await.unwrap_err();
        assert!(untold.to_string().contains("who is signed in to codeberg.org"), "{untold:?}");
        let _ = std::fs::remove_dir_all(&home);
    }
}
