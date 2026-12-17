//! Built-in Forgejo / Gitea `ForgeProvider` speaking Gitea REST API v1 over `reqwest`.
//!
//! One adapter covers both **Codeberg** (`codeberg.org`) and self-hosted **Gitea / Forgejo**
//! instances, with native `head_commit_id` SHA-guarded merges (Gitea 1.20+ / Forgejo), review
//! verdicts, commit statuses, branch cleanup, and fail-closed `AuthorTrust` via repository
//! collaborator permission checks.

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

pub(crate) struct ForgejoProvider {
    connections: Arc<ForgeConnections>,
    /// Optional explicit API origin override (e.g. `http://127.0.0.1:<port>`) for hermetic tests.
    api_base_override: Option<String>,
}

impl ForgejoProvider {
    pub(crate) fn new(connections: Arc<ForgeConnections>) -> Self {
        Self { connections, api_base_override: None }
    }

    #[cfg(test)]
    pub(crate) fn with_api_base(connections: Arc<ForgeConnections>, api_base: impl Into<String>) -> Self {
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
        let trimmed = url.trim().trim_matches(|c: char| {
            matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | '.' | ';' | ':')
        });
        let rest = trimmed.strip_prefix("https://").or_else(|| trimmed.strip_prefix("http://"))?;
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

    fn resolve_target(&self, folder: &Path, explicit_repo: &str) -> Result<ForgeRemote> {
        if let Some(detected) = self.detect_remote(folder) {
            if explicit_repo.trim().is_empty() {
                return Ok(detected);
            }
            return Ok(ForgeRemote {
                kind: detected.kind,
                host: detected.host,
                repo: explicit_repo.trim().to_owned(),
            });
        }
        let repo = explicit_repo.trim();
        if repo.is_empty() {
            bail!("This repository does not have a Codeberg or Gitea origin remote.");
        }
        Ok(ForgeRemote { kind: ForgeKind::Codeberg, host: "codeberg.org".to_owned(), repo: repo.to_owned() })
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

    fn require_token(&self, remote: &ForgeRemote) -> Result<String> {
        self.connections
            .token_for(remote.kind, &remote.host)
            .or_else(|| {
                if remote.kind == ForgeKind::Codeberg {
                    self.connections.token_for(ForgeKind::Gitea, &remote.host)
                } else {
                    None
                }
            })
            .with_context(|| {
                format!(
                    "{} token is not configured for {}. Add a Personal Access Token in Settings \u{2192} Connections.",
                    remote.kind.display_name(),
                    remote.host
                )
            })
    }

    async fn api_json(
        &self,
        remote: &ForgeRemote,
        method: reqwest::Method,
        path_and_query: &str,
        body: Option<Value>,
        timeout: Duration,
    ) -> Result<Value> {
        let token = self.require_token(remote)?;
        let url = format!("{}{path_and_query}", self.api_base(remote.kind, &remote.host));
        let client = http::client(timeout)?;
        let mut req = client
            .request(method, &url)
            .header("Authorization", format!("token {token}"))
            .header("Accept", "application/json");
        if let Some(payload) = body {
            req = req.json(&payload);
        }
        let resp = req
            .send()
            .await
            .with_context(|| format!("Could not reach {} ({}).", remote.kind.display_name(), remote.host))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let msg = extract_gitea_error(&text)
                .unwrap_or_else(|| format!("{} HTTP {}", remote.kind.display_name(), status.as_u16()));
            bail!("{msg}");
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text)
            .with_context(|| format!("{} returned unexpected JSON.", remote.kind.display_name()))
    }

    async fn fetch_pr_raw(&self, remote: &ForgeRemote, number: u64) -> Result<Value> {
        let (owner, name) = split_owner_repo(&remote.repo)?;
        self.api_json(remote, reqwest::Method::GET, &format!("/repos/{owner}/{name}/pulls/{number}"), None, API_TIMEOUT)
            .await
    }

    async fn fetch_commit_checks(&self, remote: &ForgeRemote, sha: &str) -> Vec<CheckItem> {
        if sha.is_empty() {
            return Vec::new();
        }
        let Ok((owner, name)) = split_owner_repo(&remote.repo) else { return Vec::new() };
        let Ok(v) = self
            .api_json(
                remote,
                reqwest::Method::GET,
                &format!("/repos/{owner}/{name}/commits/{sha}/status"),
                None,
                API_TIMEOUT,
            )
            .await
        else {
            return Vec::new();
        };
        parse_commit_statuses(&v)
    }

    async fn fetch_reviews(&self, remote: &ForgeRemote, number: u64) -> Vec<Value> {
        let Ok((owner, name)) = split_owner_repo(&remote.repo) else { return Vec::new() };
        self.api_json(
            remote,
            reqwest::Method::GET,
            &format!("/repos/{owner}/{name}/pulls/{number}/reviews"),
            None,
            API_TIMEOUT,
        )
        .await
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
    }

    async fn fetch_comments(&self, remote: &ForgeRemote, number: u64) -> Vec<Value> {
        let Ok((owner, name)) = split_owner_repo(&remote.repo) else { return Vec::new() };
        self.api_json(
            remote,
            reqwest::Method::GET,
            &format!("/repos/{owner}/{name}/issues/{number}/comments"),
            None,
            API_TIMEOUT,
        )
        .await
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
    }

    async fn fetch_viewer_login(&self, remote: &ForgeRemote) -> String {
        self.api_json(remote, reqwest::Method::GET, "/user", None, API_TIMEOUT)
            .await
            .ok()
            .and_then(|v| v["login"].as_str().or_else(|| v["username"].as_str()).map(str::to_owned))
            .unwrap_or_default()
    }

    async fn branch_status(&self, remote: &ForgeRemote, branch: &str) -> Result<Option<bool>> {
        let token = self.require_token(remote)?;
        let (owner, name) = split_owner_repo(&remote.repo)?;
        let b = encode_path_segment(branch);
        let url = format!("{}/repos/{owner}/{name}/branches/{b}", self.api_base(remote.kind, &remote.host));
        let client = http::client(API_TIMEOUT)?;
        let resp = client.get(&url).header("Authorization", format!("token {token}")).send().await?;
        if resp.status() == StatusCode::NOT_FOUND || !resp.status().is_success() {
            return Ok(None);
        }
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        Ok(Some(body["protected"].as_bool().unwrap_or(false)))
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
        let (there, deletable_there) = if fork {
            (false, None)
        } else {
            match self.branch_status(remote, &name).await.ok().flatten() {
                Some(protected) => (true, (!protected).then(|| name.clone())),
                None => (false, None),
            }
        };
        Some(MergedBranch { name, head, fork, there, deletable_there })
    }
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
            let matched = list.as_array()?.iter().find(|pr| pr["head"]["ref"].as_str() == Some(branch));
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
            let Some(pr) = list
                .as_array()
                .and_then(|arr| arr.iter().find(|p| p["head"]["ref"].as_str() == Some(branch) && p["merged"].as_bool().unwrap_or(false)))
            else {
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

    fn list_pulls<'a>(
        &'a self,
        folder: &'a Path,
        state: &'a str,
        query: &'a str,
    ) -> ForgeFuture<'a, Result<Vec<PullSummary>>> {
        Box::pin(async move {
            let remote = self.resolve_target(folder, "")?;
            let (owner, name) = split_owner_repo(&remote.repo)?;
            let gitea_state = match state {
                "all" => "all",
                "closed" | "merged" => "closed",
                _ => "open",
            };
            let list = self
                .api_json(
                    &remote,
                    reqwest::Method::GET,
                    &format!("/repos/{owner}/{name}/pulls?state={gitea_state}&sort=recentupdate&limit=30"),
                    None,
                    API_TIMEOUT,
                )
                .await?;
            let needle = query.trim().to_ascii_lowercase();
            let mut pulls: Vec<PullSummary> = list
                .as_array()
                .map(|arr| arr.iter().filter_map(|v| parse_pull_summary(v, &remote)).collect())
                .unwrap_or_default();
            if state == "merged" {
                pulls.retain(|p| p.state == "merged");
            }
            if !needle.is_empty() {
                pulls.retain(|p| {
                    p.title.to_ascii_lowercase().contains(&needle)
                        || p.head_branch.to_ascii_lowercase().contains(&needle)
                        || p.number.to_string() == needle
                });
            }
            Ok(pulls)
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
            let (owner, name) = split_owner_repo(&remote.repo)?;
            let gitea_state = match state {
                "all" => "all",
                "closed" => "closed",
                _ => "open",
            };
            let mut path = format!("/repos/{owner}/{name}/issues?type=issues&state={gitea_state}&limit=30");
            if !query.trim().is_empty() {
                path.push_str("&q=");
                path.push_str(&encode_path_segment(query.trim()));
            }
            let list = self.api_json(&remote, reqwest::Method::GET, &path, None, API_TIMEOUT).await?;
            Ok(list
                .as_array()
                .map(|arr| arr.iter().filter_map(|v| parse_issue_summary(v, &remote)).collect())
                .unwrap_or_default())
        })
    }

    fn pull<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<(PullDetail, Option<MergedBranch>)>> {
        Box::pin(async move {
            let remote = self.resolve_target(folder, "")?;
            let pr = self.fetch_pr_raw(&remote, number).await?;
            let mut summary = parse_pull_summary(&pr, &remote).context("Forgejo/Gitea returned an invalid pull request.")?;
            let (checks, reviews, raw_comments, merged) = tokio::join!(
                self.fetch_commit_checks(&remote, &summary.head_sha),
                self.fetch_reviews(&remote, number),
                self.fetch_comments(&remote, number),
                self.merged_branch_from_pr(&remote, &pr),
            );
            summary.review_decision = parse_review_decision(&reviews);
            if !checks.is_empty() {
                summary.checks = rollup_checks(&checks);
            }
            let comments: Vec<GitHubComment> = raw_comments.iter().filter_map(parse_comment).collect();
            let threads: Vec<ReviewThread> = reviews
                .iter()
                .filter_map(|r| {
                    let body = r["body"].as_str().unwrap_or_default().trim();
                    if body.is_empty() {
                        return None;
                    }
                    let id = r["id"].as_u64().map(|n| format!("rev-{n}"))?;
                    let author = r["user"]["login"].as_str().unwrap_or_default().to_owned();
                    let updated_ms = parse_iso_ms(r["submitted_at"].as_str());
                    Some(ReviewThread {
                        id: id.clone(),
                        path: String::new(),
                        line: None,
                        author: author.clone(),
                        body: body.to_owned(),
                        resolved: r["dismissed"].as_bool().unwrap_or(false),
                        updated_ms,
                        comments: vec![GitHubComment { id, author, body: body.to_owned(), updated_ms }],
                    })
                })
                .collect();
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
            };
            Ok((detail, merged))
        })
    }

    fn issue_detail<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<IssueDetail>> {
        Box::pin(async move {
            let remote = self.resolve_target(folder, "")?;
            let (owner, name) = split_owner_repo(&remote.repo)?;
            let issue = self
                .api_json(&remote, reqwest::Method::GET, &format!("/repos/{owner}/{name}/issues/{number}"), None, API_TIMEOUT)
                .await?;
            let summary = parse_issue_summary(&issue, &remote).context("Forgejo/Gitea returned an invalid issue.")?;
            let raw_comments = self.fetch_comments(&remote, number).await;
            let comments = raw_comments.iter().filter_map(parse_comment).collect();
            Ok(IssueDetail { summary, body: issue["body"].as_str().unwrap_or_default().to_owned(), comments })
        })
    }

    fn pull_link_meta<'a>(&'a self, ctx: ForgeCtx<'a>, number: u64) -> ForgeFuture<'a, Option<PrLinkMeta>> {
        Box::pin(async move {
            let remote = self.resolve_target(ctx.folder, ctx.repo).ok()?;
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
                created_ms: pr["created_at"].as_str().and_then(parse_iso_ms_opt),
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
            let live = pr["head"]["sha"].as_str().unwrap_or_default().to_owned();
            if !expected_head.is_empty() && !live.is_empty() && live != expected_head {
                let short = live.get(..7).unwrap_or(&live);
                bail!("PR #{number} moved to {short}. Refresh to inspect the latest diff.");
            }
            let (owner, name) = split_owner_repo(&remote.repo)?;
            let list = self
                .api_json(
                    &remote,
                    reqwest::Method::GET,
                    &format!("/repos/{owner}/{name}/pulls/{number}/files"),
                    None,
                    API_TIMEOUT,
                )
                .await?;
            let files: Vec<PullFile> = list
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|f| {
                            Some(PullFile {
                                path: f["filename"].as_str()?.to_owned(),
                                status: f["status"].as_str().unwrap_or("modified").to_owned(),
                                additions: f["additions"].as_u64().unwrap_or(0) as u32,
                                deletions: f["deletions"].as_u64().unwrap_or(0) as u32,
                                patch: f["patch"].as_str().unwrap_or_default().to_owned(),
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
            let head_sha = pr["head"]["sha"].as_str().unwrap_or_default().to_owned();
            let (checks, reviews, raw_comments, viewer) = tokio::join!(
                self.fetch_commit_checks(&remote, &head_sha),
                self.fetch_reviews(&remote, number),
                self.fetch_comments(&remote, number),
                self.fetch_viewer_login(&remote),
            );
            let mut trust_cache: HashMap<String, AuthorTrust> = HashMap::new();
            let mut remarks = Vec::new();
            for comment in &raw_comments {
                let Some(id) = comment["id"].as_u64().map(|n| n.to_string()) else { continue };
                let author = comment["user"]["login"].as_str().unwrap_or_default().to_owned();
                let trust = self.author_trust(&remote, &author, &mut trust_cache).await;
                remarks.push(PrRemark {
                    id,
                    author,
                    trust,
                    body: comment["body"].as_str().unwrap_or_default().to_owned(),
                    path: None,
                    line: None,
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
                checks,
                remarks,
            })
        })
    }

    fn pr_head_sha<'a>(&'a self, folder: &'a Path, number: u64) -> ForgeFuture<'a, Result<String>> {
        Box::pin(async move {
            let remote = self.resolve_target(folder, "")?;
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
    ) -> ForgeFuture<'a, Result<String>> {
        Box::pin(async move {
            let remote = self.resolve_target(folder, "")?;
            let live = self.pr_head_sha(folder, number).await?;
            if !expected_head_sha.is_empty() && live != expected_head_sha {
                let short = live.get(..7).unwrap_or(&live);
                bail!("PR #{number} moved to {short} since you viewed it. Refresh before merging.");
            }
            let (owner, name) = split_owner_repo(&remote.repo)?;
            let do_method = match method {
                MergeMethod::Squash => "squash",
                MergeMethod::Merge => "merge",
                MergeMethod::Rebase => "rebase",
            };
            let sha_guard = if expected_head_sha.is_empty() { live.as_str() } else { expected_head_sha };
            let payload = json!({
                "Do": do_method,
                "head_commit_id": sha_guard,
                "delete_branch_after_merge": false,
            });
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
            let remote = self.resolve_target(folder, "")?;
            let live = self.pr_head_sha(folder, number).await?;
            if let Some(expected) = expected_head_sha.filter(|s| !s.is_empty())
                && live != expected
            {
                let short = live.get(..7).unwrap_or(&live);
                bail!("PR #{number} moved to {short} since you reviewed it. Refresh first.");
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
            let remote = self.resolve_target(folder, "")?;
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
            let remote = self.resolve_target(folder, "")?;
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

fn parse_commit_statuses(v: &Value) -> Vec<CheckItem> {
    let list = v["statuses"].as_array().or_else(|| v.as_array()).map(Vec::as_slice).unwrap_or_default();
    list.iter()
        .filter_map(|s| {
            let name = s["context"].as_str().filter(|n| !n.is_empty())?.to_owned();
            let (status, conclusion) = match s["status"].as_str().unwrap_or_default() {
                "success" => ("completed", "success"),
                "failure" | "error" => ("completed", "failure"),
                "warning" => ("completed", "neutral"),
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
        if rev["dismissed"].as_bool().unwrap_or(false) {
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

fn parse_branch_pr(matched: Option<&Value>) -> BranchPr {
    let Some(pr) = matched else { return BranchPr::None };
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

    async fn spawn_mock_forgejo(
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
    fn forgejo_parses_codeberg_and_registered_gitea_hosts() {
        let home = std::env::temp_dir().join(format!("icebow-fj-parse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let conns = ForgeConnections::open(&home).unwrap();
        conns.set(ForgeKind::Gitea, "git.home.lan", Some("gt-tok")).unwrap();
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

        let conns = ForgeConnections::open(&home).unwrap();
        conns.set(ForgeKind::Codeberg, "codeberg.org", Some("cb-token")).unwrap();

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
                "/api/v1/repos/ada/icebow/commits/cafe1234/status".into(),
                200,
                json!({ "statuses": [{ "context": "woodpecker", "status": "success", "target_url": "https://ci.codeberg.org/1" }] }).to_string(),
            ),
            (
                "GET".into(),
                "/api/v1/repos/ada/icebow/pulls/7/reviews".into(),
                200,
                json!([{ "id": 10, "state": "APPROVED", "body": "LGTM", "dismissed": false, "submitted_at": "2026-04-12T10:21:00Z", "user": { "login": "collab" } }]).to_string(),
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

        let pulls = fj.list_pulls(&repo_dir, "open", "").await.unwrap();
        assert_eq!(pulls.len(), 1);
        assert_eq!(pulls[0].forge, ForgeKind::Codeberg);
        assert_eq!(pulls[0].forge_host, "codeberg.org");

        let (detail, _) = fj.pull(&repo_dir, 7).await.unwrap();
        assert_eq!(detail.summary.review_decision, ReviewDecision::Approved);
        assert_eq!(detail.summary.checks, CheckRollup::Passed);
        assert!(detail.capabilities.expected_head_sha_merge);
        assert!(!detail.capabilities.check_logs);

        let snap = fj.pr_watch_snapshot(ForgeCtx::new(&repo_dir, "ada/icebow"), 7).await.unwrap();
        assert!(snap.remarks.iter().find(|r| r.author == "collab").unwrap().trusted_for_auto_wake());
        assert!(!snap.remarks.iter().find(|r| r.author == "outsider").unwrap().trusted_for_auto_wake());

        // Stale SHA refused; matching SHA passes native `head_commit_id`.
        assert!(fj.merge_pr(&repo_dir, 7, "stale", MergeMethod::Squash).await.is_err());
        let sha = fj.merge_pr(&repo_dir, 7, "cafe1234", MergeMethod::Squash).await.unwrap();
        assert_eq!(sha, "cafe1234");
        let merge_body =
            seen.lock().unwrap().iter().find(|(m, p, _)| m == "POST" && p.ends_with("/merge")).unwrap().2.clone();
        assert!(merge_body.contains("\"head_commit_id\":\"cafe1234\""), "{merge_body}");
        assert!(merge_body.contains("\"Do\":\"squash\""), "{merge_body}");

        let rev_sha = fj.submit_review(&repo_dir, 7, ReviewVerdict::Approve, "Ship it", Some("cafe1234")).await.unwrap();
        assert_eq!(rev_sha, "cafe1234");

        let _ = std::fs::remove_dir_all(&home);
    }
}
