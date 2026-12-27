//! What GitHub says about a repository, asked through `gh` in its folder: pull requests, issues,
//! batched GraphQL watch snapshots, CI logs, safe head-SHA-checked mutations, and quota tracking.

use std::{
    path::Path,
    process::Stdio,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    BranchLeft, CheckItem, CheckRollup, ForgeRepo, GitHubComment, GitHubKind, IssueDetail, IssueSummary, MergeMethod,
    Mergeability, OpenPull, PullDetail, PullFile, PullRequest, PullSummary, ReviewDecision, ReviewThread,
    ReviewVerdict,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use super::{git, word};

const ASKS_FOR: Duration = Duration::from_secs(20);
const MUTATES_FOR: Duration = Duration::from_secs(30);
const RATE_TTL_MS: u64 = 5 * 60 * 1000;
const DEFAULT_MIN_QUOTA: u64 = 500;
const DEFAULT_TAIL_LINES: u32 = 200;
const MAX_TAIL_LINES: u32 = 2000;
const REPOS_PAGE: usize = 100;

fn gh() -> std::ffi::OsString {
    if let Some(explicit) = crate::current_host_overrides().and_then(|o| o.gh.clone()) {
        return explicit.into_os_string();
    }
    if let Some(explicit) = std::env::var_os("ICEBOW_GH").filter(|v| !v.is_empty()) {
        return explicit;
    }
    #[cfg(windows)]
    {
        if let Some(path) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path) {
                let candidate = dir.join("gh.exe");
                if candidate.is_file() {
                    return candidate.into_os_string();
                }
            }
        }
        let mut fallbacks = Vec::new();
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            fallbacks.push(std::path::PathBuf::from(pf).join("GitHub CLI").join("gh.exe"));
        }
        if let Some(pf86) = std::env::var_os("ProgramFiles(x86)") {
            fallbacks.push(std::path::PathBuf::from(pf86).join("GitHub CLI").join("gh.exe"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            fallbacks.push(std::path::PathBuf::from(local).join("Programs").join("GitHub CLI").join("gh.exe"));
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            fallbacks.push(std::path::PathBuf::from(profile).join("scoop").join("shims").join("gh.exe"));
        }
        fallbacks.push(std::path::PathBuf::from(r"C:\ProgramData\chocolatey\bin\gh.exe"));
        if let Some(found) = fallbacks.into_iter().find(|p| p.is_file()) {
            return found.into_os_string();
        }
    }
    "gh".into()
}

fn gh_command(folder: &Path, args: &[&str]) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(gh());
    crate::http::apply_proxy_env(&mut cmd);
    if let Some(fake_ci) = crate::current_host_overrides().and_then(|o| o.fake_ci.clone()) {
        cmd.env("ICEBOW_FAKE_CI", fake_ci);
    }
    cmd.args(args)
        .current_dir(folder)
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1")
        .env("GH_PAGER", "")
        .env("PAGER", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn min_quota() -> u64 {
    std::env::var("ICEBOW_GH_MIN_QUOTA").ok().and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_MIN_QUOTA)
}

/// Runs `gh` with `args` in `folder` and returns raw stdout on success, or an error with stderr.
async fn run_gh(folder: &Path, args: &[&str], timeout: Duration) -> Result<Vec<u8>> {
    let mut cmd = gh_command(folder, args);
    let asked = cmd.stdin(Stdio::null()).output();
    let told = tokio::time::timeout(timeout, asked)
        .await
        .context("GitHub (`gh`) did not answer in time.")?
        .context("Could not run `gh`. Install GitHub CLI and sign in with `gh auth login`.")?;
    if !told.status.success() {
        let err = String::from_utf8_lossy(&told.stderr).trim().to_owned();
        let msg = if err.is_empty() { "GitHub (`gh`) returned an error.".to_owned() } else { err };
        bail!("{msg}");
    }
    Ok(told.stdout)
}

/// What `gh` answers in `folder`, read as JSON; nothing when it could not be run, failed or took
/// too long.
pub(super) async fn ask(folder: &Path, args: &[&str]) -> Option<Value> {
    let stdout = run_gh(folder, args, ASKS_FOR).await.ok()?;
    serde_json::from_slice(&stdout).ok()
}

async fn ask_json(folder: &Path, args: &[&str]) -> Result<Value> {
    let stdout = run_gh(folder, args, ASKS_FOR).await?;
    serde_json::from_slice(&stdout).context("GitHub (`gh`) returned unexpected output.")
}

/// The file at `address`, a path of GitHub's API or a page of github.com, byte for byte.
pub(crate) async fn raw(folder: &Path, address: &str) -> Result<Vec<u8>> {
    // `gh` rewrites the bytes of an answer whose type says JSON, as `application/vnd.github.raw+json` does.
    run_gh(folder, &["api", "--method", "GET", "-H", "Accept: application/vnd.github.raw", address], ASKS_FOR).await
}

/// Extracts `owner/repo` from a GitHub SSH or HTTPS remote URL.
pub(crate) fn parse_github_slug(url: &str) -> Option<String> {
    fn valid_part(part: &str) -> bool {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    }
    let url = url.trim().trim_end_matches('/');
    let rest = url
        .strip_prefix("git@github.com:")
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))
        .or_else(|| url.strip_prefix("https://github.com/"))
        .or_else(|| url.strip_prefix("http://github.com/"))
        .or_else(|| {
            let after_at = url.strip_prefix("https://")?.split_once('@')?.1;
            after_at.strip_prefix("github.com/")
        })?;
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let mut parts = rest.split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    if !valid_part(owner) || !valid_part(name) || parts.next().is_some() {
        return None;
    }
    Some(format!("{owner}/{name}"))
}

/// Returns `owner/repo` when `folder`'s `origin` remote points at GitHub.
pub(crate) fn repo_slug(folder: &Path) -> Option<String> {
    let origin = word(git(folder).args(["remote", "get-url", "origin"])).ok()?;
    parse_github_slug(&origin)
}

/// Extracts `(owner/repo, kind, number)` from a GitHub pull request or issue URL.
pub(crate) fn parse_github_item_url(url: &str) -> Option<(String, icebow_proto::GitHubKind, u64)> {
    fn valid_part(part: &str) -> bool {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    }
    let trimmed = url.trim();
    let rest = if let Some(prefix) = trimmed.get(..8).filter(|s| s.eq_ignore_ascii_case("https://")) {
        &trimmed[prefix.len()..]
    } else {
        let prefix = trimmed.get(..7).filter(|s| s.eq_ignore_ascii_case("http://"))?;
        &trimmed[prefix.len()..]
    };
    let (host, path_and_more) = rest.split_once('/')?;
    if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("www.github.com") {
        return None;
    }
    let path = path_and_more.split(['#', '?']).next().unwrap_or("").trim_end_matches('/');
    let mut parts = path.split('/');
    let owner = parts.next().filter(|s| valid_part(s))?;
    let repo = parts.next().filter(|s| valid_part(s))?;
    let kind = match parts.next()? {
        "pull" => icebow_proto::GitHubKind::PullRequest,
        "issues" => icebow_proto::GitHubKind::Issue,
        _ => return None,
    };
    let number = parts.next()?.parse::<u64>().ok().filter(|&n| n > 0)?;
    if parts.next().is_some() {
        return None;
    }
    Some((format!("{owner}/{repo}"), kind, number))
}

/// Lightweight pull request metadata used for automatic session PR linking and status sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PrLinkMeta {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: String,
    pub head_ref: String,
    pub head_sha: String,
    pub draft: bool,
    pub created_ms: Option<u64>,
    pub authored_by_viewer: bool,
}

const PR_LINK_META_GRAPHQL: &str = "\
query($owner:String!, $name:String!, $number:Int!) {
  viewer { login }
  repository(owner:$owner, name:$name) {
    pullRequest(number:$number) {
      number title url state isDraft headRefName headRefOid createdAt
      author { login }
    }
  }
}";

/// Fetches lightweight metadata for PR `number` in `repo` (or `folder`'s origin when `repo` is
/// empty). Works from any working directory when `repo` is supplied.
pub(crate) async fn pull_link_meta(folder: &Path, repo: &str, number: u64) -> Option<PrLinkMeta> {
    let slug = if !repo.trim().is_empty() { repo.trim().to_owned() } else { repo_slug(folder).unwrap_or_default() };
    if let Some((owner, name)) = slug.split_once('/') {
        let owner_arg = format!("owner={owner}");
        let name_arg = format!("name={name}");
        let num_arg = format!("number={number}");
        if let Some(told) = ask(
            folder,
            &[
                "api",
                "graphql",
                "-f",
                &format!("query={PR_LINK_META_GRAPHQL}"),
                "-f",
                &owner_arg,
                "-f",
                &name_arg,
                "-F",
                &num_arg,
            ],
        )
        .await
            && let Some(meta) = parse_pr_link_meta_graphql(&told, &slug, number)
        {
            return Some(meta);
        }
    }
    let num = number.to_string();
    let fields = "number,title,url,state,isDraft,headRefName,headRefOid,createdAt";
    let args = if slug.is_empty() {
        vec!["pr", "view", &num, "--json", fields]
    } else {
        vec!["pr", "view", &num, "--repo", &slug, "--json", fields]
    };
    let told = ask(folder, &args).await?;
    parse_pr_link_meta_cli(&told, &slug, number)
}

fn normalize_pr_state(raw: Option<&str>) -> String {
    match raw.map(str::trim).unwrap_or_default().to_ascii_lowercase().as_str() {
        "merged" => "merged".to_owned(),
        "closed" => "closed".to_owned(),
        _ => "open".to_owned(),
    }
}

fn parse_pr_link_meta_graphql(told: &Value, fallback_repo: &str, fallback_number: u64) -> Option<PrLinkMeta> {
    let pr = &told["data"]["repository"]["pullRequest"];
    if pr.is_null() {
        return None;
    }
    let number = pr["number"].as_u64().filter(|&n| n > 0).unwrap_or(fallback_number);
    let url = pr["url"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("https://github.com/{fallback_repo}/pull/{number}"));
    let repo = parse_github_item_url(&url).map(|(r, _, _)| r).unwrap_or_else(|| fallback_repo.to_owned());
    let viewer = told["data"]["viewer"]["login"].as_str().unwrap_or_default().trim();
    let author = pr["author"]["login"].as_str().unwrap_or_default().trim();
    let authored_by_viewer = !viewer.is_empty() && !author.is_empty() && viewer.eq_ignore_ascii_case(author);
    let created = parse_iso_ms(pr["createdAt"].as_str());
    Some(PrLinkMeta {
        repo,
        number,
        title: pr["title"].as_str().unwrap_or_default().to_owned(),
        url,
        state: normalize_pr_state(pr["state"].as_str()),
        head_ref: pr["headRefName"].as_str().unwrap_or_default().to_owned(),
        head_sha: pr["headRefOid"].as_str().unwrap_or_default().to_owned(),
        draft: pr["isDraft"].as_bool().unwrap_or(false),
        created_ms: (created > 0).then_some(created),
        authored_by_viewer,
    })
}

fn parse_pr_link_meta_cli(told: &Value, fallback_repo: &str, fallback_number: u64) -> Option<PrLinkMeta> {
    if !told.is_object() {
        return None;
    }
    let number = told["number"].as_u64().filter(|&n| n > 0).unwrap_or(fallback_number);
    let url = told["url"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("https://github.com/{fallback_repo}/pull/{number}"));
    let repo = parse_github_item_url(&url).map(|(r, _, _)| r).unwrap_or_else(|| fallback_repo.to_owned());
    let created = parse_iso_ms(told["createdAt"].as_str());
    Some(PrLinkMeta {
        repo,
        number,
        title: told["title"].as_str().unwrap_or_default().to_owned(),
        url,
        state: normalize_pr_state(told["state"].as_str()),
        head_ref: told["headRefName"].as_str().unwrap_or_default().to_owned(),
        head_sha: told["headRefOid"].as_str().unwrap_or_default().to_owned(),
        draft: told["isDraft"].as_bool().unwrap_or(false),
        created_ms: (created > 0).then_some(created),
        authored_by_viewer: false,
    })
}

/// Cached GitHub rate-limit snapshot (kept in `HOME/github-rate.json`, refreshed via free call).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct QuotaStatus {
    pub core: u64,
    pub graphql: u64,
    pub reset_ms: u64,
    pub checked_ms: u64,
}

impl QuotaStatus {
    pub(crate) fn starved(&self) -> bool {
        let floor = min_quota();
        let now = now_ms();
        self.reset_ms > now && (self.core < floor || self.graphql < floor)
    }

    pub(crate) fn reset_minutes(&self) -> Option<u64> {
        let now = now_ms();
        (self.reset_ms > now).then(|| (self.reset_ms - now).div_ceil(60_000))
    }
}

/// Checks cached GitHub rate limit (refreshing at most once per 5 minutes via free `gh api rate_limit`).
pub(crate) async fn check_quota(home: &Path, folder: &Path) -> Option<QuotaStatus> {
    let cache_path = home.join("github-rate.json");
    let now = now_ms();
    if let Ok(raw) = std::fs::read_to_string(&cache_path)
        && let Ok(cached) = serde_json::from_str::<QuotaStatus>(&raw)
        && now.saturating_sub(cached.checked_ms) < RATE_TTL_MS
    {
        return Some(cached);
    }
    let told = ask(folder, &["api", "rate_limit"]).await?;
    let status = parse_rate_limit(&told, now)?;
    if let Ok(raw) = serde_json::to_string(&status) {
        let tmp = home.join(format!("github-rate.json.tmp.{}", std::process::id()));
        if std::fs::write(&tmp, raw).is_ok() {
            let _ = std::fs::rename(&tmp, &cache_path);
        }
    }
    Some(status)
}

fn parse_rate_limit(told: &Value, now: u64) -> Option<QuotaStatus> {
    let res = &told["resources"];
    let core = res["core"]["remaining"].as_u64()?;
    let graphql = res["graphql"]["remaining"].as_u64()?;
    let core_reset = res["core"]["reset"].as_u64().unwrap_or(0);
    let gql_reset = res["graphql"]["reset"].as_u64().unwrap_or(core_reset);
    let reset_ms = core_reset.min(gql_reset).saturating_mul(1000);
    Some(QuotaStatus { core, graphql, reset_ms, checked_ms: now })
}

/// The newest pull request GitHub knows for a branch: none open or merged (never opened, or
/// closed unmerged), one open with the commit at its head, or one merged with the commit it had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BranchPr {
    None,
    Open { pr: PullRequest, head: String },
    Merged { pr: Option<PullRequest>, head: String },
}

impl BranchPr {
    /// The pull request of `branch`, or nothing when GitHub could not be asked.
    pub(crate) async fn of(folder: &Path, branch: &str) -> Option<BranchPr> {
        let fields = "number,state,headRefOid,url,isCrossRepository";
        let told =
            ask(folder, &["pr", "list", "--head", branch, "--state", "all", "--limit", "20", "--json", fields]).await?;
        let own = told.as_array()?.iter().find(|pr| !pr["isCrossRepository"].as_bool().unwrap_or(false));
        Some(read_branch_pr(own))
    }

    /// Deletes the remote branch of a merged pull request opened from `branch`, when it is still
    /// on GitHub and the viewer can delete it. Returns whether it is now gone on GitHub.
    pub(crate) async fn delete_merged_ref(folder: &Path, branch: &str) -> bool {
        let Some(merged) = merged_branch_by_head(folder, branch).await else {
            return false;
        };
        if merged.fork {
            return false;
        }
        if let Some(id) = &merged.deletable_there
            && delete_ref(folder, id).await.is_ok()
        {
            return true;
        }
        !merged.there
    }
}

/// The open pull requests of the repository in `folder`, including forks.
pub(crate) async fn open_pulls(folder: &Path) -> Vec<OpenPull> {
    let fields = "number,title,headRefName,isCrossRepository,isDraft";
    let asked = ask(folder, &["pr", "list", "--state", "open", "--limit", "30", "--json", fields]).await;
    asked.as_ref().and_then(Value::as_array).map(|told| told.iter().filter_map(open_pull).collect()).unwrap_or_default()
}

fn open_pull(told: &Value) -> Option<OpenPull> {
    let title = told["title"].as_str()?.to_owned();
    let branch = told["headRefName"].as_str()?.to_owned();
    let fork = told["isCrossRepository"].as_bool().unwrap_or(false);
    let draft = told["isDraft"].as_bool().unwrap_or(false);
    Some(OpenPull { number: told["number"].as_u64()?, title, branch, fork, draft })
}

fn read_branch_pr(newest: Option<&Value>) -> BranchPr {
    let Some(newest) = newest else { return BranchPr::None };
    if newest["isCrossRepository"].as_bool().unwrap_or(false) {
        return BranchPr::None;
    }
    let text = |field: &str| newest[field].as_str().unwrap_or_default().to_owned();
    match (newest["state"].as_str(), newest["number"].as_u64()) {
        (Some("OPEN"), Some(number)) => {
            BranchPr::Open { pr: PullRequest { number, url: text("url") }, head: text("headRefOid") }
        }
        (Some("MERGED"), Some(number)) => {
            BranchPr::Merged { pr: Some(PullRequest { number, url: text("url") }), head: text("headRefOid") }
        }
        (Some("MERGED"), None) => BranchPr::Merged { pr: None, head: text("headRefOid") },
        _ => BranchPr::None,
    }
}

/// `args` with `repo` named in them, or as they are when it is empty and `gh` is to take the
/// repository from its folder.
fn in_repo<'a>(repo: &'a str, args: &[&'a str]) -> Vec<&'a str> {
    let named = (!repo.is_empty()).then_some(["--repo", repo]);
    args.iter().copied().chain(named.into_iter().flatten()).collect()
}

/// The repository meant: `repo`, or the one `folder` is a checkout of when it is empty.
fn slug_of(folder: &Path, repo: &str) -> String {
    if repo.is_empty() { repo_slug(folder).unwrap_or_default() } else { repo.to_owned() }
}

/// Whether GitHub CLI is on this computer. Whether it is signed in takes asking it.
pub(crate) fn gh_installed() -> bool {
    let gh = std::path::PathBuf::from(gh());
    let on_path =
        || std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|dir| dir.join(&gh).is_file()));
    gh.is_file() || on_path()
}

/// Page `page` of the repositories the person can reach, the most recently updated first, and
/// whether another may follow.
pub(crate) async fn repos_page(folder: &Path, page: u32) -> Result<(Vec<ForgeRepo>, bool)> {
    let path = format!(
        "/user/repos?affiliation=owner,collaborator,organization_member&sort=updated&per_page={REPOS_PAGE}&page={page}"
    );
    let told = ask_json(folder, &["api", "--hostname", "github.com", &path]).await?;
    let items = told.as_array().context("GitHub (`gh`) returned unexpected output.")?;
    Ok((items.iter().filter_map(parse_repo).collect(), items.len() == REPOS_PAGE))
}

fn parse_repo(repo: &Value) -> Option<ForgeRepo> {
    let text = |key: &str| repo[key].as_str().unwrap_or_default().to_owned();
    Some(ForgeRepo {
        kind: icebow_proto::ForgeKind::GitHub,
        host: "github.com".to_owned(),
        full_name: repo["full_name"].as_str()?.to_owned(),
        description: text("description"),
        private: repo["private"].as_bool().unwrap_or(false),
        archived: repo["archived"].as_bool().unwrap_or(false),
        default_branch: text("default_branch"),
        html_url: text("html_url"),
        updated_ms: parse_iso_ms(repo["updated_at"].as_str()),
    })
}

/// Lists up to `limit` pull requests of `repo`, or of `folder`'s own repository when it is empty.
pub(crate) async fn list_pulls(
    folder: &Path,
    repo: &str,
    state: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<PullSummary>> {
    let state = match state {
        "closed" | "merged" | "all" => state,
        _ => "open",
    };
    let fields = "number,title,url,state,author,isDraft,isCrossRepository,headRefName,baseRefName,headRefOid,\
                  mergeable,reviewDecision,statusCheckRollup,comments,updatedAt,labels";
    let limit = limit.to_string();
    let mut args = in_repo(repo, &["pr", "list", "--state", state, "--limit", &limit, "--json", fields]);
    let query = query.trim();
    if !query.is_empty() {
        args.extend(["--search", query]);
    }
    let told = ask_json(folder, &args).await?;
    let repo = slug_of(folder, repo);
    let items = told.as_array().map(Vec::as_slice).unwrap_or_default();
    Ok(items.iter().filter_map(|v| parse_pull_summary(v, &repo)).collect())
}

/// Lists up to `limit` issues of `repo`, or of `folder`'s own repository when it is empty.
pub(crate) async fn list_issues(
    folder: &Path,
    repo: &str,
    state: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<IssueSummary>> {
    let state = match state {
        "closed" | "all" => state,
        _ => "open",
    };
    let fields = "number,title,url,state,author,comments,updatedAt,labels";
    let limit = limit.to_string();
    let mut args = in_repo(repo, &["issue", "list", "--state", state, "--limit", &limit, "--json", fields]);
    let query = query.trim();
    if !query.is_empty() {
        args.extend(["--search", query]);
    }
    let told = ask_json(folder, &args).await?;
    let repo = slug_of(folder, repo);
    let items = told.as_array().map(Vec::as_slice).unwrap_or_default();
    Ok(items.iter().filter_map(|v| parse_issue_summary(v, &repo)).collect())
}

/// Pull request `number` as GitHub tells it: its full in-app details and, once it is merged, the
/// branch it was merged from.
pub(crate) async fn pull(folder: &Path, repo: &str, number: u64) -> Result<(PullDetail, Option<MergedBranch>)> {
    let slug = slug_of(folder, repo);
    if let Ok(mut told) = graphql_pull_detail(folder, &slug, number).await {
        load_older_thread_comments(folder, &mut told).await?;
        if let Some(detail) = parse_graphql_pull_detail(&told, &slug) {
            return Ok((detail, MergedBranch::of(&told["data"]["repository"])));
        }
    }
    let num = number.to_string();
    let fields = "number,title,url,state,author,body,isDraft,isCrossRepository,headRefName,baseRefName,headRefOid,\
                  mergeable,reviewDecision,statusCheckRollup,comments,updatedAt,labels,additions,deletions,changedFiles";
    let told = ask_json(folder, &in_repo(repo, &["pr", "view", &num, "--json", fields])).await?;
    let detail = parse_view_pull_detail(&told, &slug).context("Could not read pull request details.")?;
    Ok((detail, None))
}

/// Fetches full in-app details for issue `number`.
pub(crate) async fn issue_detail(folder: &Path, repo: &str, number: u64) -> Result<IssueDetail> {
    let num = number.to_string();
    let fields = "number,title,url,state,author,body,comments,updatedAt,labels";
    let told = ask_json(folder, &in_repo(repo, &["issue", "view", &num, "--json", fields])).await?;
    let repo = slug_of(folder, repo);
    let summary = parse_issue_summary(&told, &repo).context("Could not read issue details.")?;
    let body = told["body"].as_str().unwrap_or_default().to_owned();
    let comments = parse_comments(told["comments"].as_array().map(Vec::as_slice).unwrap_or_default());
    Ok(IssueDetail { summary, body, comments, ..IssueDetail::default() })
}

/// A single-request GraphQL snapshot used by PR Watch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PrSnapshot {
    pub number: u64,
    pub state: String,
    pub url: String,
    pub head_sha: String,
    pub base_branch: String,
    pub mergeable: Mergeability,
    pub review_decision: ReviewDecision,
    pub viewer: String,
    pub author: String,
    pub checks: Vec<CheckItem>,
    /// Whether there are more checks than `checks` lists.
    pub checks_unread: bool,
    pub remarks: Vec<PrRemark>,
}

impl PrSnapshot {
    /// Whether the authenticated forge viewer authored this pull request.
    pub(crate) fn authored_by_viewer(&self) -> bool {
        !self.viewer.is_empty() && !self.author.is_empty() && self.author.eq_ignore_ascii_case(&self.viewer)
    }
}

/// Normalized, forge-agnostic author trust level for unattended PR Watch auto-wakes.
///
/// Fails closed (`Untrusted`) by default so unknown associations, external contributors, and
/// unverified bot logins cannot wake a local coding session unattended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum AuthorTrust {
    #[default]
    Untrusted,
    Trusted,
}

pub(crate) fn github_author_trust(author: &str, author_is_bot: bool, association: Option<&str>) -> AuthorTrust {
    let login = author.trim().to_ascii_lowercase();
    let verified_bot = author_is_bot || login.ends_with("[bot]");
    let known_bot = verified_bot
        && matches!(
            login.as_str(),
            "coderabbitai"
                | "coderabbitai[bot]"
                | "copilot-pull-request-reviewer"
                | "copilot-pull-request-reviewer[bot]"
                | "github-actions"
                | "github-actions[bot]"
        );
    if known_bot {
        return AuthorTrust::Trusted;
    }
    match association {
        Some("OWNER" | "MEMBER" | "COLLABORATOR") => AuthorTrust::Trusted,
        _ => AuthorTrust::Untrusted,
    }
}

/// A review thread comment or PR conversation comment seen by PR Watch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PrRemark {
    pub id: String,
    pub author: String,
    pub trust: AuthorTrust,
    pub body: String,
    pub path: Option<String>,
    pub line: Option<u32>,
    pub updated_ms: u64,
}

impl PrRemark {
    /// Whether this remark comes from a trusted repository collaborator or known review bot
    /// eligible to wake a local session unattended when `auto_wake` is enabled.
    pub(crate) fn trusted_for_auto_wake(&self) -> bool {
        self.trust == AuthorTrust::Trusted
    }
}

const PR_DETAIL_GRAPHQL: &str = r#"
query($owner: String!, $name: String!, $number: Int!) {
  viewer { login }
  repository(owner: $owner, name: $name) {
    mergeCommitAllowed
    squashMergeAllowed
    rebaseMergeAllowed
    defaultBranchRef { name }
    pullRequest(number: $number) {
      id number title url state body isDraft isCrossRepository
      headRefName baseRefName headRefOid mergeable reviewDecision
      additions deletions changedFiles updatedAt
      viewerCanDeleteHeadRef headRef { id }
      author { login }
      labels(first: 20) { nodes { name } }
      commits(last: 1) {
        nodes {
          commit {
            statusCheckRollup {
              contexts(first: 100) {
                nodes {
                  __typename
                  ... on CheckRun {
                    name status conclusion detailsUrl startedAt completedAt isRequired(pullRequestNumber: $number)
                    checkSuite { workflowRun { workflow { name } } }
                  }
                  ... on StatusContext { context state targetUrl isRequired(pullRequestNumber: $number) }
                }
              }
            }
          }
        }
      }
      reviewThreads(first: 50) {
        nodes {
          id isResolved path line
          comments(last: 20) { pageInfo { hasPreviousPage startCursor } nodes { id body updatedAt author { login } } }
        }
      }
      comments(last: 30) {
        nodes { id body updatedAt author { login } }
      }
    }
  }
}
"#;

const PR_WATCH_GRAPHQL: &str = r#"
query($owner: String!, $name: String!, $number: Int!) {
  viewer { login }
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      number url state headRefOid baseRefName mergeable reviewDecision author { login }
      commits(last: 1) {
        nodes {
          commit {
            statusCheckRollup {
              contexts(first: 100) {
                pageInfo { hasNextPage }
                nodes {
                  __typename
                  ... on CheckRun {
                    name status conclusion detailsUrl startedAt completedAt isRequired(pullRequestNumber: $number)
                    checkSuite { workflowRun { workflow { name } } }
                  }
                  ... on StatusContext { context state targetUrl isRequired(pullRequestNumber: $number) }
                }
              }
            }
          }
        }
      }
      reviewThreads(first: 50) {
        nodes {
          id isResolved path line
          comments(last: 1) { nodes { id body updatedAt authorAssociation author { __typename login } } }
        }
      }
      comments(last: 20) {
        nodes { id body updatedAt authorAssociation author { __typename login } }
      }
    }
  }
}
"#;

const DELETE_REF_GRAPHQL: &str = "mutation($id: ID!) { deleteRef(input: {refId: $id}) { clientMutationId } }";

const PR_MERGED_BRANCH_GRAPHQL: &str = r#"
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    defaultBranchRef { name }
    pullRequest(number: $number) {
      state isCrossRepository headRefName headRefOid viewerCanDeleteHeadRef headRef { id }
    }
  }
}
"#;

const MERGED_BRANCH_BY_HEAD_GRAPHQL: &str = r#"
query($owner: String!, $name: String!, $branch: String!) {
  repository(owner: $owner, name: $name) {
    defaultBranchRef { name }
    pullRequests(headRefName: $branch, states: [MERGED], last: 20) {
      nodes {
        state isCrossRepository headRefName headRefOid viewerCanDeleteHeadRef headRef { id }
      }
    }
  }
}
"#;

const REVERT_GRAPHQL: &str = r#"
mutation($id: ID!, $title: String!, $body: String!) {
  revertPullRequest(input: {pullRequestId: $id, title: $title, body: $body}) {
    revertPullRequest { number url }
  }
}
"#;

/// What GitHub says of pull request `number` of `slug`, its repository, in one GraphQL answer.
async fn graphql_pull_detail(folder: &Path, slug: &str, number: u64) -> Result<Value> {
    let (owner, name) = slug.split_once('/').context("This repository is not on GitHub.")?;
    let owner_arg = format!("owner={owner}");
    let name_arg = format!("name={name}");
    let num_arg = format!("number={number}");
    ask_json(
        folder,
        &[
            "api",
            "graphql",
            "-f",
            &format!("query={PR_DETAIL_GRAPHQL}"),
            "-f",
            &owner_arg,
            "-f",
            &name_arg,
            "-F",
            &num_arg,
        ],
    )
    .await
}

async fn load_older_thread_comments(folder: &Path, detail: &mut Value) -> Result<()> {
    if let Some(threads) = detail["data"]["repository"]["pullRequest"]["reviewThreads"]["nodes"].as_array_mut() {
        for thread in threads {
            let mut page = thread["comments"]["pageInfo"].clone();
            while page["hasPreviousPage"] == true {
                let cursor = page["startCursor"].as_str().context("Missing review comment cursor.")?;
                let id = thread["id"].as_str().context("Missing review thread ID.")?;
                let query = "query($id:ID!, $cursor:String!) { node(id:$id) { ... on PullRequestReviewThread { comments(last:100,before:$cursor) { pageInfo { hasPreviousPage startCursor } nodes { id body updatedAt author { login } } } } } }";
                let older = ask_json(
                    folder,
                    &[
                        "api",
                        "graphql",
                        "-f",
                        &format!("query={query}"),
                        "-f",
                        &format!("id={id}"),
                        "-f",
                        &format!("cursor={cursor}"),
                    ],
                )
                .await?;
                let connection = &older["data"]["node"]["comments"];
                let mut nodes = connection["nodes"].as_array().context("Missing review comments.")?.clone();
                nodes.append(thread["comments"]["nodes"].as_array_mut().context("Missing thread comments.")?);
                thread["comments"]["nodes"] = Value::Array(nodes);
                let previous = &connection["pageInfo"];
                if previous["hasPreviousPage"] == true && previous["startCursor"] == cursor {
                    bail!("GitHub repeated a review comment page.");
                }
                page = previous.clone();
            }
        }
    }
    Ok(())
}

/// Fetches a batched GraphQL snapshot of PR `number` in `repo` (or `folder`'s origin when `repo`
/// is empty) for PR Watch. Works from any working directory when `repo` is supplied.
pub(crate) async fn pr_watch_snapshot_for_repo(folder: &Path, repo: &str, number: u64) -> Option<PrSnapshot> {
    let slug = if !repo.trim().is_empty() { repo.trim().to_owned() } else { repo_slug(folder)? };
    let (owner, name) = slug.split_once('/')?;
    let owner_arg = format!("owner={owner}");
    let name_arg = format!("name={name}");
    let num_arg = format!("number={number}");
    let told = ask(
        folder,
        &[
            "api",
            "graphql",
            "-f",
            &format!("query={PR_WATCH_GRAPHQL}"),
            "-f",
            &owner_arg,
            "-f",
            &name_arg,
            "-F",
            &num_arg,
        ],
    )
    .await?;
    parse_watch_snapshot(&told)
}

/// Reads the live head SHA of PR `number` to enforce `expectedHeadSha` safety before mutations.
pub(crate) async fn pr_head_sha(folder: &Path, number: u64) -> Result<String> {
    let num = number.to_string();
    let told = ask_json(folder, &["pr", "view", &num, "--json", "headRefOid"]).await?;
    let sha = told["headRefOid"].as_str().unwrap_or_default().trim();
    if sha.is_empty() {
        bail!("Could not read the current head commit of PR #{number}.");
    }
    Ok(sha.to_owned())
}

/// Lightweight lookup of the merged branch metadata for PR `number` (avoids fetching checks/comments).
pub(crate) async fn merged_branch(folder: &Path, number: u64) -> Result<Option<MergedBranch>> {
    let slug = repo_slug(folder).context("This repository is not on GitHub.")?;
    let (owner, name) = slug.split_once('/').context("This repository is not on GitHub.")?;
    let owner_arg = format!("owner={owner}");
    let name_arg = format!("name={name}");
    let num_arg = format!("number={number}");
    let told = ask_json(
        folder,
        &[
            "api",
            "graphql",
            "-f",
            &format!("query={PR_MERGED_BRANCH_GRAPHQL}"),
            "-f",
            &owner_arg,
            "-f",
            &name_arg,
            "-F",
            &num_arg,
        ],
    )
    .await?;
    Ok(MergedBranch::of(&told["data"]["repository"]))
}

async fn merged_branch_by_head(folder: &Path, branch: &str) -> Option<MergedBranch> {
    let slug = repo_slug(folder)?;
    let (owner, name) = slug.split_once('/')?;
    let owner_arg = format!("owner={owner}");
    let name_arg = format!("name={name}");
    let branch_arg = format!("branch={branch}");
    let told = ask(
        folder,
        &[
            "api",
            "graphql",
            "-f",
            &format!("query={MERGED_BRANCH_BY_HEAD_GRAPHQL}"),
            "-f",
            &owner_arg,
            "-f",
            &name_arg,
            "-f",
            &branch_arg,
        ],
    )
    .await?;
    let repo = &told["data"]["repository"];
    let pr = repo["pullRequests"]["nodes"]
        .as_array()?
        .iter()
        .rev()
        .find(|pr| !pr["isCrossRepository"].as_bool().unwrap_or(false))?;
    let default_branch = repo["defaultBranchRef"]["name"].as_str();
    MergedBranch::from_pr(pr, default_branch)
}

fn merge_method_gh_flag(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Squash => "--squash",
        MergeMethod::Merge => "--merge",
        MergeMethod::Rebase => "--rebase",
    }
}

fn review_verdict_gh_flag(verdict: ReviewVerdict) -> &'static str {
    match verdict {
        ReviewVerdict::Comment => "--comment",
        ReviewVerdict::Approve => "--approve",
        ReviewVerdict::RequestChanges => "--request-changes",
    }
}

/// Safely merges PR `number` only if its head commit still matches `expected_head_sha`, returning
/// the full head SHA that merged.
pub(crate) async fn merge_pr(
    folder: &Path,
    number: u64,
    expected_head_sha: &str,
    method: MergeMethod,
) -> Result<String> {
    let expected = expected_head_sha.trim();
    if expected.is_empty() {
        bail!("Merging a pull request requires expected_head_sha.");
    }
    let is_full_sha = expected.len() == 40 && expected.bytes().all(|b| b.is_ascii_hexdigit());
    let live = if is_full_sha {
        expected.to_owned()
    } else {
        let live = pr_head_sha(folder, number).await?;
        if !sha_matches(&live, expected) {
            bail!(
                "PR #{number} moved to {} (expected {}). Review the new commits before merging.",
                short_sha(&live),
                short_sha(expected)
            );
        }
        live
    };
    let num = number.to_string();
    match run_gh(
        folder,
        &["pr", "merge", &num, merge_method_gh_flag(method), "--match-head-commit", &live],
        MUTATES_FOR,
    )
    .await
    {
        Ok(_) => Ok(live),
        Err(err) if is_full_sha => {
            if let Ok(actual) = pr_head_sha(folder, number).await
                && !sha_matches(&actual, expected)
            {
                bail!(
                    "PR #{number} moved to {} (expected {}). Review the new commits before merging.",
                    short_sha(&actual),
                    short_sha(expected)
                );
            }
            Err(err)
        }
        Err(err) => Err(err),
    }
}

/// Deletes ref `id` on GitHub: a branch, as a merged pull request's ref names it.
pub(crate) async fn delete_ref(folder: &Path, id: &str) -> Result<()> {
    mutate(folder, DELETE_REF_GRAPHQL, &[("id", id)]).await.map(drop)
}

/// Opens a pull request that reverts merged pull request `number`, and says which it is.
pub(crate) async fn revert_pr(folder: &Path, number: u64) -> Result<u64> {
    let slug = repo_slug(folder).unwrap_or_default();
    let told = graphql_pull_detail(folder, &slug, number).await?;
    let pr = &told["data"]["repository"]["pullRequest"];
    if pr["state"].as_str() != Some("MERGED") {
        bail!("PR #{number} is not merged, so there is nothing to revert.");
    }
    let id = pr["id"].as_str().context("GitHub did not say which pull request this is.")?;
    let title = format!("Revert \"{}\"", pr["title"].as_str().unwrap_or_default());
    let body = format!("Reverts {slug}#{number}");
    let told = mutate(folder, REVERT_GRAPHQL, &[("id", id), ("title", &title), ("body", &body)]).await?;
    let reverting = &told["data"]["revertPullRequest"]["revertPullRequest"];
    reverting["number"].as_u64().context("GitHub did not say which pull request reverts it.")
}

/// Asks GitHub to make the change GraphQL `mutation` names, with `vars`, and what it answered.
async fn mutate(folder: &Path, mutation: &str, vars: &[(&str, &str)]) -> Result<Value> {
    let query = format!("query={mutation}");
    let vars: Vec<String> = vars.iter().map(|(name, value)| format!("{name}={value}")).collect();
    let mut args = vec!["api", "graphql", "-f", query.as_str()];
    for var in &vars {
        args.extend(["-f", var.as_str()]);
    }
    let told = run_gh(folder, &args, MUTATES_FOR).await?;
    serde_json::from_slice(&told).context("GitHub (`gh`) returned unexpected output.")
}

/// The branch a merged pull request was opened from, as GitHub tells it with the pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MergedBranch {
    pub name: String,
    /// The commit the pull request merged at.
    pub head: String,
    /// Still on GitHub.
    pub there: bool,
    /// Its ref on GitHub, while it is there for the viewer to delete.
    pub deletable_there: Option<String>,
    /// In a fork: a branch of that name here is another one.
    pub fork: bool,
}

impl MergedBranch {
    /// The branch the pull request in `repository`, part of a GraphQL answer, merged from; none
    /// when it is not merged, or was opened from the repository's default branch.
    fn of(repository: &Value) -> Option<MergedBranch> {
        Self::from_pr(&repository["pullRequest"], repository["defaultBranchRef"]["name"].as_str())
    }

    fn from_pr(pr: &Value, default_branch: Option<&str>) -> Option<MergedBranch> {
        if pr["state"].as_str() != Some("MERGED") {
            return None;
        }
        let name = pr["headRefName"].as_str().filter(|name| !name.is_empty())?.to_owned();
        let fork = pr["isCrossRepository"].as_bool().unwrap_or(false);
        if !fork && default_branch == Some(name.as_str()) {
            return None;
        }
        let there = pr["headRef"].is_object();
        let deletable = there && pr["viewerCanDeleteHeadRef"].as_bool().unwrap_or(false);
        let deletable_there = pr["headRef"]["id"].as_str().filter(|_| deletable).map(str::to_owned);
        let head = pr["headRefOid"].as_str().unwrap_or_default().to_owned();
        Some(MergedBranch { name, head, there, deletable_there, fork })
    }
}

/// Submits a review on PR `number`, verifying `expected_head_sha` when approving or requesting changes.
pub(crate) async fn submit_review(
    folder: &Path,
    number: u64,
    verdict: ReviewVerdict,
    body: &str,
    expected_head_sha: Option<&str>,
) -> Result<String> {
    let live = pr_head_sha(folder, number).await?;
    if let Some(expected) = expected_head_sha.map(str::trim).filter(|s| !s.is_empty()) {
        if !sha_matches(&live, expected) {
            bail!(
                "PR #{number} moved to {} (expected {}). Review the new commits before submitting.",
                short_sha(&live),
                short_sha(expected)
            );
        }
    } else if verdict != ReviewVerdict::Comment {
        bail!("Approving or requesting changes requires expected_head_sha.");
    }
    let trimmed = body.trim();
    if let Some(slug) = repo_slug(folder) {
        let event = match verdict {
            ReviewVerdict::Approve => "APPROVE",
            ReviewVerdict::RequestChanges => "REQUEST_CHANGES",
            ReviewVerdict::Comment => "COMMENT",
        };
        let mut payload = serde_json::json!({
            "commit_id": live,
            "event": event,
        });
        if !trimmed.is_empty() || verdict == ReviewVerdict::Comment {
            payload["body"] = Value::String(trimmed.to_owned());
        }
        let encoded = serde_json::to_vec(&payload).context("Could not encode pull request review payload.")?;
        let endpoint = format!("repos/{slug}/pulls/{number}/reviews");
        run_gh_stdin(folder, &["api", "--method", "POST", &endpoint, "--input", "-"], &encoded, MUTATES_FOR).await?;
        return Ok(live);
    }
    let num = number.to_string();
    let mut args = vec!["pr", "review", &num, review_verdict_gh_flag(verdict)];
    if !trimmed.is_empty() {
        args.extend(["--body", trimmed]);
    }
    run_gh(folder, &args, MUTATES_FOR).await?;
    Ok(live)
}

/// Runs `gh` with `args` in `folder`, piping `input` on stdin.
async fn run_gh_stdin(folder: &Path, args: &[&str], input: &[u8], timeout: Duration) -> Result<Vec<u8>> {
    let mut cmd = gh_command(folder, args);
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Could not run `gh`. Install GitHub CLI and sign in with `gh auth login`.")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input).await.context("Could not send input to `gh`.")?;
        drop(stdin);
    }
    let told = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .context("GitHub (`gh`) did not answer in time.")?
        .context("Could not read `gh` output.")?;
    if !told.status.success() {
        let err = String::from_utf8_lossy(&told.stderr).trim().to_owned();
        let msg = if err.is_empty() { "GitHub (`gh`) returned an error.".to_owned() } else { err };
        bail!("{msg}");
    }
    Ok(told.stdout)
}

/// Posts a conversation comment on a pull request or issue using `--body-file -` on stdin.
pub(crate) async fn post_comment(folder: &Path, kind: GitHubKind, number: u64, body: &str) -> Result<()> {
    let body = body.trim();
    if body.is_empty() {
        bail!("Comment cannot be empty.");
    }
    let sub = match kind {
        GitHubKind::PullRequest => "pr",
        GitHubKind::Issue => "issue",
        GitHubKind::Unknown => bail!("Unsupported GitHub item kind."),
    };
    let num = number.to_string();
    run_gh_stdin(folder, &[sub, "comment", &num, "--body-file", "-"], body.as_bytes(), MUTATES_FOR).await?;
    Ok(())
}

/// Extracts a GitHub Actions workflow run ID from a check URL like
/// `https://github.com/owner/repo/actions/runs/12345/job/67890`.
pub(crate) fn extract_actions_run_id(url: &str) -> Option<&str> {
    let after = url.split_once("/actions/runs/")?.1;
    let id = after.split(['/', '?', '#']).next()?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

/// Formats the trimmed tail of a `gh run view --log-failed` output.
fn format_log_tail(raw: &[u8], label: &str, id: &str, tail_lines: Option<u32>) -> String {
    let tail = tail_lines.unwrap_or(DEFAULT_TAIL_LINES).clamp(1, MAX_TAIL_LINES) as usize;
    let text = String::from_utf8_lossy(raw);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(tail);
    let truncated = if start > 0 {
        format!("(showing last {tail} of {} lines from {label}, run {id})\n", lines.len())
    } else {
        String::new()
    };
    format!("{truncated}{}", lines[start..].join("\n"))
}

/// The patch of one file, its `hunks` under the `---`/`+++` headers the diff view reads.
pub(crate) fn file_patch(status: &str, old_path: &str, path: &str, hunks: &str) -> String {
    let (old, new) = match status {
        "added" => ("/dev/null".to_owned(), format!("b/{path}")),
        "removed" => (format!("a/{old_path}"), "/dev/null".to_owned()),
        _ => (format!("a/{old_path}"), format!("b/{path}")),
    };
    format!("--- {old}\n+++ {new}\n{hunks}")
}

/// Parses GitHub's `/pulls/{number}/files` REST array into [`PullFile`] entries with unified
/// diff headers ready for `diff_view`.
fn parse_pull_files(told: &Value) -> Vec<PullFile> {
    told.as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|f| {
            let path = f["filename"].as_str()?.to_owned();
            let status = f["status"].as_str().unwrap_or("modified").to_lowercase();
            let additions = f["additions"].as_u64().unwrap_or(0) as u32;
            let deletions = f["deletions"].as_u64().unwrap_or(0) as u32;
            let patch = f["patch"]
                .as_str()
                .filter(|p| !p.trim().is_empty())
                .map(|raw| file_patch(&status, f["previous_filename"].as_str().unwrap_or(&path), &path, raw))
                .unwrap_or_default();
            Some(PullFile { path, status, additions, deletions, patch })
        })
        .collect()
}

/// Lists the changed files and unified diff patches for pull request `number`.
pub(crate) async fn pull_files(folder: &Path, number: u64, expected_head: &str) -> Result<(String, Vec<PullFile>)> {
    let slug = repo_slug(folder).context("This repository is not on GitHub.")?;
    let endpoint = format!("repos/{slug}/pulls/{number}/files?per_page=100");
    if !expected_head.is_empty() && pr_head_sha(folder, number).await? != expected_head {
        bail!("The pull request changed. Refresh its details to load the new diff.");
    }
    let pages = ask_json(folder, &["api", "--paginate", "--slurp", &endpoint]).await?;
    let files: Vec<_> =
        pages.as_array().context("Missing changed file pages.")?.iter().flat_map(parse_pull_files).collect();
    let pr = ask_json(folder, &["api", &format!("repos/{slug}/pulls/{number}")]).await?;
    if !expected_head.is_empty() && pr["head"]["sha"].as_str() != Some(expected_head) {
        bail!("The pull request changed. Refresh its details to load the new diff.");
    }
    if pr["changed_files"].as_u64() != Some(files.len() as u64) {
        bail!("GitHub returned an incomplete changed-file list. Open the pull request on GitHub.");
    }
    Ok((slug, files))
}

/// Reads the failing CI log tail for a specific check on `commit`, using the check's GitHub
/// Actions run URL directly when available and falling back to commit run lookup.
pub(crate) async fn check_logs(
    folder: &Path,
    commit: &str,
    check: &str,
    url: &str,
    tail_lines: Option<u32>,
) -> Result<String> {
    if let Some(run_id) = extract_actions_run_id(url) {
        let path = url.split(['?', '#']).next().unwrap_or(url);
        let job = path
            .split_once("/job/")
            .map(|(_, job)| job.trim_end_matches('/'))
            .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
        let mut args = vec!["run", "view", run_id, "--log-failed"];
        if let Some(job) = job {
            args.extend(["--job", job]);
        }
        let raw = run_gh(folder, &args, ASKS_FOR).await?;
        if job.is_none() {
            return Ok(format!("Workflow run {run_id}\n{}", format_log_tail(&raw, "workflow", run_id, tail_lines)));
        }
        let label = check.trim();
        return Ok(format_log_tail(&raw, label, run_id, tail_lines));
    }
    match ci_logs(folder, commit, Some(check), tail_lines).await {
        Ok(log) => Ok(format!("Workflow failure log\n{log}")),
        Err(_) if !commit.is_empty() => {
            Ok(format!("Workflow failure log\n{}", ci_logs(folder, commit, None, tail_lines).await?))
        }
        Err(err) => Err(err),
    }
}

/// Reads the trimmed failing CI log tail for a commit SHA (or one named check).
pub(crate) async fn ci_logs(
    folder: &Path,
    commit: &str,
    check: Option<&str>,
    tail_lines: Option<u32>,
) -> Result<String> {
    let fields = "databaseId,workflowName,status,conclusion,url";
    let runs = ask_json(folder, &["run", "list", "--commit", commit, "--json", fields, "--limit", "20"]).await?;
    let list = runs.as_array().map(Vec::as_slice).unwrap_or_default();
    let needle = check.map(|c| c.trim().to_lowercase()).filter(|c| !c.is_empty());
    let picked = list
        .iter()
        .filter(|run| matches!(run["conclusion"].as_str(), Some("failure" | "timed_out" | "startup_failure")))
        .find(|run| match &needle {
            Some(want) => run["workflowName"].as_str().unwrap_or_default().to_lowercase().contains(want),
            None => true,
        })
        .or_else(|| {
            list.iter().find(|run| {
                needle
                    .as_ref()
                    .is_some_and(|want| run["workflowName"].as_str().unwrap_or_default().to_lowercase().contains(want))
            })
        });
    let Some(run) = picked else {
        bail!("No failing CI runs found for commit {}.", short_sha(commit));
    };
    let id = run["databaseId"].as_u64().context("CI run has no databaseId.")?.to_string();
    let workflow = run["workflowName"].as_str().unwrap_or("CI");
    let raw = run_gh(folder, &["run", "view", &id, "--log-failed"], ASKS_FOR).await?;
    Ok(format_log_tail(&raw, workflow, &id, tail_lines))
}

pub(crate) fn sha_matches(live: &str, expected: &str) -> bool {
    live.eq_ignore_ascii_case(expected)
        || (expected.len() >= 7 && live.to_ascii_lowercase().starts_with(&expected.to_ascii_lowercase()))
}

/// Whether both are one commit, either of them perhaps abbreviated (Bitbucket lists them so).
pub(crate) fn same_commit(a: &str, b: &str) -> bool {
    sha_matches(a, b) || sha_matches(b, a)
}

pub(crate) fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn parse_mergeability(raw: Option<&str>) -> Mergeability {
    match raw {
        Some("MERGEABLE") => Mergeability::Mergeable,
        Some("CONFLICTING") => Mergeability::Conflicting,
        _ => Mergeability::Unknown,
    }
}

fn parse_review_decision(raw: Option<&str>) -> ReviewDecision {
    match raw {
        Some("APPROVED") => ReviewDecision::Approved,
        Some("CHANGES_REQUESTED") => ReviewDecision::ChangesRequested,
        Some("REVIEW_REQUIRED") => ReviewDecision::ReviewRequired,
        _ => ReviewDecision::None,
    }
}

fn parse_labels(val: &Value) -> Vec<String> {
    let nodes = val["nodes"].as_array().or_else(|| val.as_array());
    nodes.map(|items| items.iter().filter_map(|l| l["name"].as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

/// The checks of a commit, one for each check: a re-run of a check leaves its earlier runs on the
/// commit, and only its latest run, the one started last, says how it stands.
fn parse_checks_array(nodes: &[Value]) -> Vec<CheckItem> {
    let mut latest: Vec<(String, String, CheckItem)> = Vec::new();
    for node in nodes {
        let Some((workflow, started, check)) = parse_check(node) else { continue };
        match latest.iter_mut().find(|(w, _, kept)| *w == workflow && kept.name == check.name) {
            Some(kept) if started >= kept.1 => *kept = (workflow, started, check),
            Some(_) => {}
            None => latest.push((workflow, started, check)),
        }
    }
    latest.into_iter().map(|(_, _, check)| check).collect()
}

/// One check run or commit status, with the workflow it belongs to and when it started (an
/// RFC 3339 time, which orders as text), as `gh pr list` and GraphQL each tell them.
fn parse_check(node: &Value) -> Option<(String, String, CheckItem)> {
    let typename = node["__typename"].as_str().unwrap_or("");
    if typename == "StatusContext" || node.get("context").is_some() {
        let name = node["context"].as_str()?.to_owned();
        let state = node["state"].as_str().unwrap_or("").to_lowercase();
        let (status, conclusion) = match state.as_str() {
            "pending" | "expected" => ("in_progress".to_owned(), String::new()),
            "success" => ("completed".to_owned(), "success".to_owned()),
            other => ("completed".to_owned(), other.to_owned()),
        };
        let started = node["startedAt"].as_str().or_else(|| node["createdAt"].as_str()).unwrap_or("").to_owned();
        let check = CheckItem {
            name,
            status,
            conclusion,
            url: node["targetUrl"].as_str().unwrap_or_default().to_owned(),
            required: node["isRequired"].as_bool().unwrap_or(false),
            awaiting_approval: false,
        };
        return Some((String::new(), started, check));
    }
    let name = node["name"].as_str()?.to_owned();
    let status = node["status"].as_str().unwrap_or("").to_lowercase();
    let conclusion = node["conclusion"].as_str().unwrap_or("").to_lowercase();
    let awaiting_approval = status == "waiting" || conclusion == "action_required";
    let workflow = node["workflowName"]
        .as_str()
        .or_else(|| node["checkSuite"]["workflowRun"]["workflow"]["name"].as_str())
        .unwrap_or("")
        .to_owned();
    let started = node["startedAt"].as_str().or_else(|| node["completedAt"].as_str()).unwrap_or("").to_owned();
    let check = CheckItem {
        name,
        status,
        conclusion,
        url: node["detailsUrl"].as_str().or_else(|| node["url"].as_str()).unwrap_or_default().to_owned(),
        required: node["isRequired"].as_bool().unwrap_or(false),
        awaiting_approval,
    };
    Some((workflow, started, check))
}

pub(crate) fn rollup_checks(checks: &[CheckItem]) -> CheckRollup {
    if checks.is_empty() {
        return CheckRollup::None;
    }
    if checks.iter().any(|c| matches!(c.conclusion.as_str(), "failure" | "timed_out" | "startup_failure" | "error")) {
        return CheckRollup::Failed;
    }
    if checks.iter().any(|c| c.awaiting_approval) {
        return CheckRollup::AwaitingApproval;
    }
    if checks.iter().any(|c| c.status != "completed" && !c.status.is_empty()) {
        return CheckRollup::Pending;
    }
    if checks.iter().any(|c| matches!(c.conclusion.as_str(), "success" | "neutral" | "skipped")) {
        return CheckRollup::Passed;
    }
    CheckRollup::Unknown
}

fn parse_iso_ms(raw: Option<&str>) -> u64 {
    let Some(s) = raw else { return 0 };
    // Minimal RFC3339 UTC parser: YYYY-MM-DDTHH:MM:SSZ
    let bytes = s.as_bytes();
    if bytes.len() < 19 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[13] != b':' || bytes[16] != b':' {
        return 0;
    }
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (Some(y), Some(m), Some(d), Some(hh), Some(mm), Some(ss)) =
        (num(0, 4), num(5, 7), num(8, 10), num(11, 13), num(14, 16), num(17, 19))
    else {
        return 0;
    };
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * m + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let secs = days * 86400 + hh * 3600 + mm * 60 + ss;
    u64::try_from(secs).unwrap_or(0).saturating_mul(1000)
}

fn parse_comments(nodes: &[Value]) -> Vec<GitHubComment> {
    nodes
        .iter()
        .enumerate()
        .map(|(idx, c)| GitHubComment {
            id: c["id"].as_str().map(str::to_owned).unwrap_or_else(|| format!("c{idx}")),
            author: c["author"]["login"].as_str().unwrap_or_default().to_owned(),
            body: c["body"].as_str().unwrap_or_default().to_owned(),
            updated_ms: parse_iso_ms(c["updatedAt"].as_str().or_else(|| c["createdAt"].as_str())),
        })
        .collect()
}

fn parse_pull_summary(v: &Value, repo: &str) -> Option<PullSummary> {
    let number = v["number"].as_u64()?;
    let checks_raw = v["statusCheckRollup"].as_array().map(Vec::as_slice).unwrap_or_default();
    let checks = rollup_checks(&parse_checks_array(checks_raw));
    let comment_count = v["comments"]
        .as_array()
        .map(|a| a.len() as u32)
        .or_else(|| v["comments"]["totalCount"].as_u64().map(|n| n as u32))
        .unwrap_or(0);
    Some(PullSummary {
        forge: icebow_proto::ForgeKind::GitHub,
        forge_host: String::new(),
        number,
        title: v["title"].as_str().unwrap_or_default().to_owned(),
        url: v["url"].as_str().unwrap_or_default().to_owned(),
        state: v["state"].as_str().unwrap_or("OPEN").to_lowercase(),
        repo: repo.to_owned(),
        author: v["author"]["login"].as_str().unwrap_or_default().to_owned(),
        draft: v["isDraft"].as_bool().unwrap_or(false),
        fork: v["isCrossRepository"].as_bool().unwrap_or(false),
        head_branch: v["headRefName"].as_str().unwrap_or_default().to_owned(),
        base_branch: v["baseRefName"].as_str().unwrap_or_default().to_owned(),
        head_sha: v["headRefOid"].as_str().unwrap_or_default().to_owned(),
        mergeable: parse_mergeability(v["mergeable"].as_str()),
        review_decision: parse_review_decision(v["reviewDecision"].as_str()),
        checks,
        comment_count,
        updated_ms: parse_iso_ms(v["updatedAt"].as_str()),
        labels: parse_labels(&v["labels"]),
        linked_sessions: Vec::new(),
        reviewed_head_sha: None,
        project: None,
    })
}

fn parse_issue_summary(v: &Value, repo: &str) -> Option<IssueSummary> {
    let number = v["number"].as_u64()?;
    let comment_count = v["comments"].as_array().map(|a| a.len() as u32).unwrap_or(0);
    Some(IssueSummary {
        forge: icebow_proto::ForgeKind::GitHub,
        forge_host: String::new(),
        number,
        title: v["title"].as_str().unwrap_or_default().to_owned(),
        url: v["url"].as_str().unwrap_or_default().to_owned(),
        state: v["state"].as_str().unwrap_or("OPEN").to_lowercase(),
        repo: repo.to_owned(),
        author: v["author"]["login"].as_str().unwrap_or_default().to_owned(),
        comment_count,
        updated_ms: parse_iso_ms(v["updatedAt"].as_str()),
        labels: parse_labels(&v["labels"]),
        linked_sessions: Vec::new(),
        project: None,
    })
}

fn parse_view_pull_detail(v: &Value, repo: &str) -> Option<PullDetail> {
    let summary = parse_pull_summary(v, repo)?;
    let checks = parse_checks_array(v["statusCheckRollup"].as_array().map(Vec::as_slice).unwrap_or_default());
    let comments = parse_comments(v["comments"].as_array().map(Vec::as_slice).unwrap_or_default());
    Some(PullDetail {
        summary,
        body: v["body"].as_str().unwrap_or_default().to_owned(),
        additions: v["additions"].as_u64().unwrap_or(0) as u32,
        deletions: v["deletions"].as_u64().unwrap_or(0) as u32,
        changed_files: v["changedFiles"].as_u64().unwrap_or(0) as u32,
        checks,
        threads: Vec::new(),
        comments,
        allowed_merge_methods: vec![MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase],
        branch: BranchLeft::Kept,
        capabilities: icebow_proto::ForgeCapabilities::github(),
        ..PullDetail::default()
    })
}

fn graphql_checks(pr: &Value) -> Vec<CheckItem> {
    let nodes = pr["commits"]["nodes"]
        .as_array()
        .and_then(|n| n.first())
        .and_then(|c| c["commit"]["statusCheckRollup"]["contexts"]["nodes"].as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    parse_checks_array(nodes)
}

/// Whether the pull request has more checks than one answer lists.
fn graphql_checks_unread(pr: &Value) -> bool {
    pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["pageInfo"]["hasNextPage"] == true
}

fn graphql_threads(pr: &Value) -> Vec<ReviewThread> {
    pr["reviewThreads"]["nodes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|t| {
            let nodes = t["comments"]["nodes"].as_array()?;
            let comments = parse_comments(nodes);
            let last = nodes.last()?;
            Some(ReviewThread {
                id: last["id"].as_str().or_else(|| t["id"].as_str())?.to_owned(),
                path: t["path"].as_str().unwrap_or_default().to_owned(),
                line: t["line"].as_u64().map(|n| n as u32),
                author: last["author"]["login"].as_str().unwrap_or_default().to_owned(),
                body: last["body"].as_str().unwrap_or_default().to_owned(),
                resolved: t["isResolved"].as_bool().unwrap_or(false),
                updated_ms: parse_iso_ms(last["updatedAt"].as_str()),
                comments,
            })
        })
        .collect()
}

fn parse_graphql_pull_detail(told: &Value, repo: &str) -> Option<PullDetail> {
    let repo_node = &told["data"]["repository"];
    let pr = &repo_node["pullRequest"];
    if pr.is_null() {
        return None;
    }
    let checks = graphql_checks(pr);
    let threads = graphql_threads(pr);
    let comments = parse_comments(pr["comments"]["nodes"].as_array().map(Vec::as_slice).unwrap_or_default());
    let mut summary = parse_pull_summary(pr, repo)?;
    summary.checks = rollup_checks(&checks);
    summary.comment_count = comments.len() as u32 + threads.iter().filter(|t| !t.resolved).count() as u32;
    let mut allowed = Vec::new();
    if repo_node["squashMergeAllowed"].as_bool().unwrap_or(true) {
        allowed.push(MergeMethod::Squash);
    }
    if repo_node["mergeCommitAllowed"].as_bool().unwrap_or(true) {
        allowed.push(MergeMethod::Merge);
    }
    if repo_node["rebaseMergeAllowed"].as_bool().unwrap_or(true) {
        allowed.push(MergeMethod::Rebase);
    }
    if allowed.is_empty() {
        allowed.push(MergeMethod::Squash);
    }
    Some(PullDetail {
        summary,
        body: pr["body"].as_str().unwrap_or_default().to_owned(),
        additions: pr["additions"].as_u64().unwrap_or(0) as u32,
        deletions: pr["deletions"].as_u64().unwrap_or(0) as u32,
        changed_files: pr["changedFiles"].as_u64().unwrap_or(0) as u32,
        checks,
        threads,
        comments,
        allowed_merge_methods: allowed,
        branch: BranchLeft::Kept,
        capabilities: icebow_proto::ForgeCapabilities::github(),
        ..PullDetail::default()
    })
}

pub(crate) fn parse_watch_snapshot(told: &Value) -> Option<PrSnapshot> {
    let pr = &told["data"]["repository"]["pullRequest"];
    let number = pr["number"].as_u64()?;
    let viewer = told["data"]["viewer"]["login"].as_str().unwrap_or_default().to_owned();
    let checks = graphql_checks(pr);
    let mut remarks: Vec<PrRemark> = pr["reviewThreads"]["nodes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|t| !t["isResolved"].as_bool().unwrap_or(false))
        .filter_map(|t| {
            let last = t["comments"]["nodes"].as_array()?.last()?;
            let id = last["id"].as_str().or_else(|| t["id"].as_str())?.to_owned();
            let path = t["path"].as_str().unwrap_or_default().to_owned();
            let author = last["author"]["login"].as_str().unwrap_or_default().to_owned();
            let author_is_bot = last["author"]["__typename"].as_str() == Some("Bot");
            let trust = github_author_trust(&author, author_is_bot, last["authorAssociation"].as_str());
            Some(PrRemark {
                id,
                author,
                trust,
                body: last["body"].as_str().unwrap_or_default().to_owned(),
                path: (!path.is_empty()).then_some(path),
                line: t["line"].as_u64().map(|n| n as u32),
                updated_ms: parse_iso_ms(last["updatedAt"].as_str()),
            })
        })
        .collect();
    for node in pr["comments"]["nodes"].as_array().map(Vec::as_slice).unwrap_or_default() {
        let Some(id) = node["id"].as_str().filter(|id| !id.is_empty()) else { continue };
        let author = node["author"]["login"].as_str().unwrap_or_default().to_owned();
        let author_is_bot = node["author"]["__typename"].as_str() == Some("Bot");
        let trust = github_author_trust(&author, author_is_bot, node["authorAssociation"].as_str());
        remarks.push(PrRemark {
            id: id.to_owned(),
            author,
            trust,
            body: node["body"].as_str().unwrap_or_default().to_owned(),
            path: None,
            line: None,
            updated_ms: parse_iso_ms(node["updatedAt"].as_str()),
        });
    }
    Some(PrSnapshot {
        number,
        state: pr["state"].as_str().unwrap_or("OPEN").to_uppercase(),
        url: pr["url"].as_str().unwrap_or_default().to_owned(),
        head_sha: pr["headRefOid"].as_str().unwrap_or_default().to_owned(),
        base_branch: pr["baseRefName"].as_str().unwrap_or("main").to_owned(),
        mergeable: parse_mergeability(pr["mergeable"].as_str()),
        review_decision: parse_review_decision(pr["reviewDecision"].as_str()),
        viewer,
        author: pr["author"]["login"].as_str().unwrap_or_default().to_owned(),
        checks,
        checks_unread: graphql_checks_unread(pr),
        remarks,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_newest_pull_request_of_a_branch_is_open_merged_or_none_that_counts() {
        let url = "https://github.com/ada/storefront/pull/7";
        let newest = |state: &str| json!({ "number": 7, "state": state, "headRefOid": "f1ac048", "url": url });
        let open = BranchPr::Open { pr: PullRequest { number: 7, url: url.into() }, head: "f1ac048".into() };
        assert_eq!(read_branch_pr(Some(&newest("OPEN"))), open);
        assert_eq!(
            read_branch_pr(Some(&newest("MERGED"))),
            BranchPr::Merged { pr: Some(PullRequest { number: 7, url: url.into() }), head: "f1ac048".into() }
        );
        assert_eq!(read_branch_pr(Some(&newest("CLOSED"))), BranchPr::None, "one closed unmerged is as good as none");
        assert_eq!(read_branch_pr(None), BranchPr::None);
    }

    #[test]
    fn open_pull_requests_include_forks_and_mark_them() {
        let own = json!({ "number": 12, "title": "Fix the Tuesday times", "headRefName": "tide-fix", "isCrossRepository": false, "isDraft": false });
        let fork = json!({ "number": 13, "title": "Add Staithes", "headRefName": "main", "isCrossRepository": true, "isDraft": true });
        assert_eq!(
            open_pull(&own),
            Some(OpenPull {
                number: 12,
                title: "Fix the Tuesday times".into(),
                branch: "tide-fix".into(),
                fork: false,
                draft: false
            })
        );
        assert_eq!(
            open_pull(&fork),
            Some(OpenPull { number: 13, title: "Add Staithes".into(), branch: "main".into(), fork: true, draft: true })
        );
    }

    #[test]
    fn a_repository_named_is_asked_of_gh_by_name_and_an_unnamed_one_is_left_to_its_folder() {
        assert_eq!(in_repo("ada/dots", &["pr", "list"]), ["pr", "list", "--repo", "ada/dots"]);
        assert_eq!(in_repo("", &["pr", "list"]), ["pr", "list"]);
        assert_eq!(slug_of(Path::new("/nowhere"), "ada/dots"), "ada/dots");
        let told = json!({ "full_name": "ada/dots", "description": null, "private": true, "archived": false,
                           "default_branch": "main", "html_url": "https://github.com/ada/dots",
                           "updated_at": "2026-04-12T10:20:30Z" });
        let repo = parse_repo(&told).unwrap();
        assert!(repo.private && !repo.archived && repo.updated_ms > 0);
        assert_eq!((repo.full_name.as_str(), repo.host.as_str()), ("ada/dots", "github.com"));
    }

    #[test]
    fn github_remote_urls_extract_owner_and_repo() {
        assert_eq!(parse_github_slug("git@github.com:ada/icebow.git").as_deref(), Some("ada/icebow"));
        assert_eq!(parse_github_slug("https://github.com/ada/icebow.git").as_deref(), Some("ada/icebow"));
        assert_eq!(parse_github_slug("https://github.com/ada/icebow/").as_deref(), Some("ada/icebow"));
        assert_eq!(parse_github_slug("ssh://git@github.com/ada/icebow.git").as_deref(), Some("ada/icebow"));
        assert_eq!(parse_github_slug("https://gitlab.com/ada/icebow.git"), None);
        assert_eq!(parse_github_slug("https://github.com/ada/icebow?foo=bar"), None);
        assert_eq!(parse_github_slug("https://github.com/../icebow"), None);
        assert_eq!(parse_github_slug("https://github.com/ada/.."), None);
    }

    #[test]
    fn pr_remark_auto_wake_fails_closed_on_missing_association_and_unverified_bot_logins() {
        assert_eq!(github_author_trust("stranger", false, None), AuthorTrust::Untrusted);
        assert_eq!(github_author_trust("coderabbitai", false, Some("NONE")), AuthorTrust::Untrusted);
        assert_eq!(github_author_trust("coderabbitai", true, Some("NONE")), AuthorTrust::Trusted);
        assert_eq!(github_author_trust("ada", false, Some("MEMBER")), AuthorTrust::Trusted);

        let default_remark = PrRemark { author: "stranger".into(), ..Default::default() };
        assert!(!default_remark.trusted_for_auto_wake());

        let trusted_remark = PrRemark { author: "ada".into(), trust: AuthorTrust::Trusted, ..Default::default() };
        assert!(trusted_remark.trusted_for_auto_wake());
    }

    #[test]
    fn a_rerun_check_stands_as_its_latest_run_and_not_as_the_run_it_replaced() {
        // As `gh pr list` tells them: the failed run first, its passing re-run after it.
        let listed = [
            json!({ "__typename": "CheckRun", "name": "test", "workflowName": "CI", "status": "COMPLETED", "conclusion": "FAILURE", "startedAt": "2026-12-01T10:00:00Z", "completedAt": "2026-12-01T10:05:00Z" }),
            json!({ "__typename": "CheckRun", "name": "test", "workflowName": "CI", "status": "COMPLETED", "conclusion": "SUCCESS", "startedAt": "2026-12-01T11:00:00Z", "completedAt": "2026-12-01T11:05:00Z" }),
            json!({ "__typename": "CheckRun", "name": "lint", "workflowName": "CI", "status": "COMPLETED", "conclusion": "SUCCESS", "startedAt": "2026-12-01T10:00:00Z" }),
        ];
        let checks = parse_checks_array(&listed);
        assert_eq!(checks.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["test", "lint"]);
        assert_eq!(checks[0].conclusion, "success");
        assert_eq!(rollup_checks(&checks), CheckRollup::Passed, "the failure was re-run and passed");

        // As GraphQL may tell them, newest first, with the re-run still going.
        let workflow = json!({ "workflowRun": { "workflow": { "name": "CI" } } });
        let told = [
            json!({ "__typename": "CheckRun", "name": "test", "checkSuite": workflow, "status": "IN_PROGRESS", "conclusion": null, "startedAt": "2026-12-01T11:00:00Z" }),
            json!({ "__typename": "CheckRun", "name": "test", "checkSuite": workflow, "status": "COMPLETED", "conclusion": "FAILURE", "startedAt": "2026-12-01T10:00:00Z" }),
        ];
        let checks = parse_checks_array(&told);
        assert_eq!(checks.len(), 1);
        assert_eq!(rollup_checks(&checks), CheckRollup::Pending, "the re-run is what stands, still running");
    }

    #[test]
    fn checks_of_one_name_in_different_workflows_are_each_kept() {
        let listed = [
            json!({ "__typename": "CheckRun", "name": "test", "workflowName": "Linux", "status": "COMPLETED", "conclusion": "FAILURE", "startedAt": "2026-12-01T10:00:00Z" }),
            json!({ "__typename": "CheckRun", "name": "test", "workflowName": "macOS", "status": "COMPLETED", "conclusion": "SUCCESS", "startedAt": "2026-12-01T11:00:00Z" }),
        ];
        let checks = parse_checks_array(&listed);
        assert_eq!(checks.len(), 2);
        assert_eq!(rollup_checks(&checks), CheckRollup::Failed);
    }

    #[test]
    fn graphql_watch_snapshot_parses_checks_threads_and_comments() {
        let payload = json!({
            "data": {
                "viewer": { "login": "ada" },
                "repository": {
                    "pullRequest": {
                        "number": 42,
                        "url": "https://github.com/ada/icebow/pull/42",
                        "state": "OPEN",
                        "headRefOid": "abc123456789",
                        "baseRefName": "main",
                        "mergeable": "CONFLICTING",
                        "reviewDecision": "CHANGES_REQUESTED",
                        "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "contexts": { "nodes": [
                            { "__typename": "CheckRun", "name": "test", "status": "COMPLETED", "conclusion": "FAILURE", "detailsUrl": "https://github.com/ada/icebow/actions/runs/9", "isRequired": true },
                            { "__typename": "CheckRun", "name": "deploy", "status": "WAITING", "conclusion": "ACTION_REQUIRED", "detailsUrl": "https://github.com/ada/icebow/actions/runs/10", "isRequired": false }
                        ]}}}}]},
                        "reviewThreads": { "nodes": [
                            { "id": "t1", "isResolved": false, "path": "src/lib.rs", "line": 12, "comments": { "nodes": [{ "id": "rc1", "body": "Handle empty input", "updatedAt": "2026-12-01T10:00:00Z", "author": { "login": "bob" } }] } },
                            { "id": "t2", "isResolved": true, "path": "src/lib.rs", "line": 20, "comments": { "nodes": [{ "id": "rc2", "body": "Done", "updatedAt": "2026-12-01T10:01:00Z", "author": { "login": "bob" } }] } }
                        ]},
                        "comments": { "nodes": [
                            { "id": "ic1", "body": "Looks promising", "updatedAt": "2026-12-01T10:05:00Z", "author": { "login": "carol" } }
                        ]}
                    }
                }
            }
        });
        let snap = parse_watch_snapshot(&payload).unwrap();
        assert_eq!(snap.number, 42);
        assert_eq!(snap.mergeable, Mergeability::Conflicting);
        assert_eq!(snap.review_decision, ReviewDecision::ChangesRequested);
        assert_eq!(snap.checks.len(), 2);
        assert!(snap.checks[1].awaiting_approval);
        assert_eq!(snap.remarks.len(), 2);
        assert_eq!(snap.remarks[0].path.as_deref(), Some("src/lib.rs"));
        assert_eq!(rollup_checks(&snap.checks), CheckRollup::Failed);
    }

    #[test]
    fn a_merged_pull_requests_branch_is_read_with_whether_github_still_has_it_for_the_viewer_to_delete() {
        let repository = |state: &str, head: &str, fork: bool, head_ref: Value, can: bool| {
            json!({
                "defaultBranchRef": { "name": "main" },
                "pullRequest": {
                    "state": state,
                    "headRefName": head,
                    "headRefOid": "abc123456789",
                    "isCrossRepository": fork,
                    "headRef": head_ref,
                    "viewerCanDeleteHeadRef": can,
                }
            })
        };
        let there = json!({ "id": "REF_1" });
        let merged = MergedBranch::of(&repository("MERGED", "tide-fix", false, there.clone(), true)).unwrap();
        let expected = MergedBranch {
            name: "tide-fix".into(),
            head: "abc123456789".into(),
            there: true,
            deletable_there: Some("REF_1".into()),
            fork: false,
        };
        assert_eq!(merged, expected);
        let protected = MergedBranch::of(&repository("MERGED", "tide-fix", false, there.clone(), false)).unwrap();
        assert_eq!((protected.there, protected.deletable_there), (true, None), "there, but not the viewer's");
        let gone = MergedBranch::of(&repository("MERGED", "tide-fix", true, Value::Null, false)).unwrap();
        assert_eq!((gone.there, gone.fork), (false, true));
        assert_eq!(MergedBranch::of(&repository("OPEN", "tide-fix", false, there.clone(), true)), None);
        assert_eq!(MergedBranch::of(&repository("CLOSED", "tide-fix", false, there.clone(), true)), None);
        assert_eq!(MergedBranch::of(&repository("MERGED", "main", false, there, true)), None, "the default branch");
    }

    #[test]
    fn rate_limit_parsing_detects_low_quota() {
        let now = 1_700_000_000_000_u64;
        let payload = json!({
            "resources": {
                "core": { "remaining": 4800, "reset": (now / 1000) + 600 },
                "graphql": { "remaining": 200, "reset": (now / 1000) + 300 }
            }
        });
        let status = parse_rate_limit(&payload, now).unwrap();
        assert_eq!(status.graphql, 200);
        assert_eq!(status.reset_ms, ((now / 1000) + 300) * 1000);
    }

    #[test]
    fn graphql_threads_preserves_all_thread_comments_and_latest_summary() {
        let pr = json!({
            "reviewThreads": { "nodes": [
                {
                    "id": "t1",
                    "isResolved": false,
                    "path": "src/screens/github.rs",
                    "line": 42,
                    "comments": { "nodes": [
                        { "id": "c1", "body": "Initial question", "updatedAt": "2026-12-01T10:00:00Z", "author": { "login": "ada" } },
                        { "id": "c2", "body": "Updated with `fix`", "updatedAt": "2026-12-01T10:05:00Z", "author": { "login": "bob" } }
                    ]}
                }
            ]}
        });
        let threads = graphql_threads(&pr);
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].author, "bob");
        assert_eq!(threads[0].body, "Updated with `fix`");
        assert_eq!(threads[0].comments.len(), 2);
        assert_eq!(threads[0].comments[0].author, "ada");
        assert_eq!(threads[0].comments[1].body, "Updated with `fix`");
    }

    #[test]
    fn extracts_actions_run_id_from_check_urls() {
        assert_eq!(
            extract_actions_run_id("https://github.com/tacshi/Icebow/actions/runs/987654321/job/123456"),
            Some("987654321")
        );
        assert_eq!(
            extract_actions_run_id("https://github.com/tacshi/Icebow/actions/runs/42?check_suite_focus=true"),
            Some("42")
        );
        assert_eq!(extract_actions_run_id("https://vercel.com/example/deploy/abc"), None);
        assert_eq!(extract_actions_run_id("https://github.com/tacshi/Icebow/actions/runs/not-digits"), None);
    }

    #[test]
    fn parse_pull_files_builds_unified_patches_and_handles_binary_files() {
        let payload = json!([
            {
                "filename": "src/new.rs",
                "status": "added",
                "additions": 2,
                "deletions": 0,
                "patch": "@@ -0,0 +1,2 @@\n+fn a() {}\n+fn b() {}"
            },
            {
                "filename": "src/renamed.rs",
                "previous_filename": "src/old.rs",
                "status": "renamed",
                "additions": 1,
                "deletions": 1,
                "patch": "@@ -1 +1 @@\n-old\n+new"
            },
            {
                "filename": "assets/icon.png",
                "status": "modified",
                "additions": 0,
                "deletions": 0
            }
        ]);
        let files = parse_pull_files(&payload);
        assert_eq!(files.len(), 3);
        assert!(files[0].patch.starts_with("--- /dev/null\n+++ b/src/new.rs\n@@ -0,0 +1,2 @@"));
        assert!(files[1].patch.starts_with("--- a/src/old.rs\n+++ b/src/renamed.rs\n@@ -1 +1 @@"));
        assert!(files[2].patch.is_empty());
    }

    #[test]
    fn parse_github_item_url_reads_pull_requests_and_issues() {
        assert_eq!(
            parse_github_item_url("https://github.com/tacshi/115Lab/pull/150"),
            Some(("tacshi/115Lab".into(), icebow_proto::GitHubKind::PullRequest, 150))
        );
        assert_eq!(
            parse_github_item_url("https://github.com/tacshi/Portkey/issues/9#issuecomment-1"),
            Some(("tacshi/Portkey".into(), icebow_proto::GitHubKind::Issue, 9))
        );
    }

    #[test]
    fn parse_pr_link_meta_extracts_viewer_authorship_and_creation_timestamp() {
        let gql = json!({
            "data": {
                "viewer": { "login": "tacshi" },
                "repository": {
                    "pullRequest": {
                        "number": 4,
                        "title": "JDesire v2 signing",
                        "url": "https://github.com/tacshi/Portkey/pull/4",
                        "state": "OPEN",
                        "isDraft": false,
                        "headRefName": "feat/jdesire-v2-signing",
                        "headRefOid": "e8daac9",
                        "createdAt": "2026-12-16T07:09:30Z",
                        "author": { "login": "Tacshi" }
                    }
                }
            }
        });
        let meta = parse_pr_link_meta_graphql(&gql, "tacshi/Portkey", 4).expect("parsed");
        assert_eq!(meta.repo, "tacshi/Portkey");
        assert_eq!(meta.number, 4);
        assert_eq!(meta.title, "JDesire v2 signing");
        assert_eq!(meta.state, "open");
        assert_eq!(meta.head_ref, "feat/jdesire-v2-signing");
        assert_eq!(meta.head_sha, "e8daac9");
        assert!(meta.created_ms.is_some());
        assert!(meta.authored_by_viewer);
    }
}
