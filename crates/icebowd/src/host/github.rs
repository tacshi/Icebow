//! Interactive GitHub operations on a host: browsing PRs and issues, reading in-app details,
//! linking items to sessions, fetching CI logs, and safe `expectedHeadSha`-verified merge/review.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    Choice, ChoiceKind, ForgeAuthor, ForgeKind, ForgeRemote, GitHubApproval, GitHubDetail, GitHubKind, GitHubLink,
    GitHubList, ProjectId, Request, ReviewVerdict, SessionId,
};
use rusqlite::params;

use super::{
    git::{
        ci_watch::{CiHook, CiWatch, Merge},
        pictures::Pictures,
        pr_links::{place_link, remote_of},
    },
    sessions::Sessions,
    shared::{Change, Shared},
};
use crate::{
    files,
    files::forge::{ForgeCtx, ForgeFuture, ForgeProvider, ForgeRegistry, same_remote},
    files::github::ListQuery,
};

static APPROVALS: AtomicU64 = AtomicU64::new(1);
const DEFAULT_APPROVAL_WAIT: u64 = 50;
const MAX_APPROVAL_WAIT: u64 = 600;
/// How many pull requests or issues of each project are listed.
const LISTED: usize = 30;

pub(super) struct GitHub {
    shared: Arc<Shared>,
    forge: Arc<ForgeRegistry>,
    pictures: Pictures,
}

impl GitHub {
    pub(super) fn new(shared: Arc<Shared>, forge: Arc<ForgeRegistry>) -> Arc<Self> {
        Arc::new(Self { shared, forge, pictures: Pictures::new() })
    }

    /// Whether `port` is where the pictures of pull requests and issues are served.
    pub(super) fn serves(&self, port: u16) -> bool {
        self.pictures.serves(port)
    }

    pub(super) fn project_folder(&self, project: &ProjectId) -> Result<PathBuf> {
        let projects = self.shared.store().projects()?;
        let found = projects.into_iter().find(|p| p.id == *project).context("That project is not on this host.")?;
        if !found.repository {
            bail!("{} is not a git repository.", found.name);
        }
        Ok(PathBuf::from(found.path))
    }

    pub(super) fn session_folder(&self, session: &SessionId) -> Result<PathBuf> {
        let folders = self.shared.store().folders(session)?;
        files::repositories_in(&folders).into_iter().next().context("This session has no git repository.")
    }

    /// Resolves the local repository folder for `repo` (when non-empty) across `session`'s
    /// repositories (including nested repos inside non-git session folders) and registered host
    /// projects. Falls back to the session's first repository only when `repo` is empty.
    pub(super) fn session_folder_for(&self, session: &SessionId, repo: &str) -> Result<PathBuf> {
        let repo = repo.trim();
        let folders = self.shared.store().folders(session)?;
        let repos = files::repositories_in(&folders);
        if repo.is_empty() {
            return repos.into_iter().next().context("This session has no git repository.");
        }
        if let Some(found) =
            repos.into_iter().find(|f| self.forge.repo_slug(f).as_deref().is_some_and(|s| s.eq_ignore_ascii_case(repo)))
        {
            return Ok(found);
        }
        let projects = self.shared.store().projects()?;
        if let Some(found) = projects.into_iter().find(|p| {
            p.repository
                && (p.github_repo.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(repo))
                    || self
                        .forge
                        .repo_slug(Path::new(&p.path))
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(repo)))
        }) {
            return Ok(PathBuf::from(found.path));
        }
        bail!("No local repository matches {repo}.")
    }

    /// Lists open/all PRs or issues for `project`, or across every supported repository
    /// (newest first) when none, each annotated with its project, linked Icebow sessions and
    /// last-reviewed head SHA.
    pub(super) async fn list(
        &self,
        project: Option<&ProjectId>,
        kind: GitHubKind,
        state: &str,
        query: &str,
        author: Option<ForgeAuthor>,
        exclude_github: bool,
    ) -> Result<GitHubList> {
        let projects = self.shared.store().projects()?;
        let wanted: Vec<_> = match project {
            Some(id) => {
                let found = projects.into_iter().find(|p| p.id == *id).context("That project is not on this host.")?;
                if !found.repository {
                    bail!("{} is not a git repository.", found.name);
                }
                vec![found]
            }
            None => {
                let github = !exclude_github && super::setup::github_enabled(&self.shared);
                projects.into_iter().filter(|p| p.can_browse_forge(github)).collect()
            }
        };
        let Some(first) = wanted.first() else {
            return Ok(GitHubList { author, ..GitHubList::default() });
        };
        let quota_home = self.shared.home().to_path_buf();
        let quota_folder = PathBuf::from(&first.path);
        let quota_forge = self.forge.clone();
        let quota_task = tokio::spawn(async move { quota_forge.check_quota(&quota_home, &quota_folder).await });
        let mut asked = tokio::task::JoinSet::new();
        for (at, p) in wanted.iter().enumerate() {
            let (shared, forge, id, folder) =
                (self.shared.clone(), self.forge.clone(), p.id.clone(), PathBuf::from(&p.path));
            let (state, query, author) = (state.to_owned(), query.to_owned(), author.clone());
            asked.spawn(async move {
                let wanted = ListQuery { state: &state, query: &query, author: author.as_ref(), limit: LISTED };
                (at, list_in(&shared, &forge, &id, &folder, kind, wanted).await)
            });
        }
        let mut list = GitHubList { author, ..GitHubList::default() };
        let mut failed = Vec::new();
        let mut why = None;
        while let Some(done) = asked.join_next().await {
            let (at, heard) = done.context("Listing repository items stopped.")?;
            match heard {
                Ok(part) => {
                    list.pulls.extend(part.pulls);
                    list.issues.extend(part.issues);
                    list.capped |= part.capped;
                }
                Err(e) => {
                    failed.push(wanted[at].name.clone());
                    why = Some(e);
                }
            }
        }
        let quota = quota_task.await.ok().flatten();
        let (rate_limited, reset_minutes, mut note) = match quota {
            Some(ref q) if q.starved() => {
                let mins = q.reset_minutes();
                let note = match mins {
                    Some(m) => format!("GitHub quota is low (resets in {m}m). Background polling is paused."),
                    None => "GitHub quota is low. Background polling is paused.".to_owned(),
                };
                (true, mins, note)
            }
            _ => (false, None, String::new()),
        };
        list.rate_limited = rate_limited;
        list.reset_minutes = reset_minutes;
        if let Some(why) = why {
            if failed.len() == wanted.len() {
                return Err(why);
            }
            failed.sort();
            let missing = format!("Could not list items for {}.", failed.join(", "));
            note = if note.is_empty() { missing } else { format!("{note} {missing}") };
        }
        list.pulls.sort_by(|a, b| {
            cmp_listed(
                (a.updated_ms, a.number, &a.repo, a.project.as_ref()),
                (b.updated_ms, b.number, &b.repo, b.project.as_ref()),
            )
        });
        list.issues.sort_by(|a, b| {
            cmp_listed(
                (a.updated_ms, a.number, &a.repo, a.project.as_ref()),
                (b.updated_ms, b.number, &b.repo, b.project.as_ref()),
            )
        });
        list.note = note;
        Ok(list)
    }

    /// Fetches full in-app details for one PR or issue in `project`.
    pub(super) async fn detail(&self, project: &ProjectId, kind: GitHubKind, number: u64) -> Result<GitHubDetail> {
        let folder = self.project_folder(project)?;
        let forge = &self.forge;
        let remote = self.forge.detect_remote(&folder).unwrap_or_default();
        let mut detail = match kind {
            GitHubKind::Issue => {
                let mut detail = forge.issue_detail(ForgeCtx::of(&folder), number).await?;
                let linked = self.shared.store().linked_sessions_map(&remote, GitHubKind::Issue)?;
                if let Some(sessions) = linked.get(&number) {
                    detail.summary.linked_sessions = sessions.clone();
                }
                GitHubDetail::Issue(Box::new(detail))
            }
            _ => {
                let (mut detail, merged) = forge.pull(ForgeCtx::of(&folder), number).await?;
                if let Some(merged) = merged {
                    let folder = folder.clone();
                    let left = tokio::task::spawn_blocking(move || files::left_of(&folder, &merged));
                    detail.branch = left.await.unwrap_or_default();
                }
                let linked = self.shared.store().linked_sessions_map(&remote, GitHubKind::PullRequest)?;
                let reviewed = reviewed_shas(&self.shared, &remote)?;
                if let Some(sessions) = linked.get(&number) {
                    detail.summary.linked_sessions = sessions.clone();
                }
                detail.summary.reviewed_head_sha = reviewed.get(&number).cloned();
                GitHubDetail::Pull(Box::new(detail))
            }
        };
        self.pictures.place(&folder, &mut detail);
        Ok(detail)
    }

    /// Links a PR/MR or issue to `session`, hydrating title/url/repo/forge from the forge when omitted.
    pub(super) async fn link(&self, session: &SessionId, mut link: GitHubLink) -> Result<GitHubLink> {
        let registry = &self.forge;
        let forge = &self.forge;
        let told = registry.parse_item_url_remote(&link.url).is_some();
        if told {
            let remote = remote_of(registry, &link);
            place_link(&mut link, &remote);
        }
        if link.repo.is_empty() || link.title.is_empty() || link.url.is_empty() {
            // A repository of the same name on another forge is not the one the URL told.
            let folder = self.session_folder_for(session, &link.repo).ok().filter(|folder| {
                let here = registry.detect_remote(folder);
                !told || here.is_some_and(|here| same_remote(&here, &remote_of(registry, &link)))
            });
            if let Some(folder) = folder {
                if let Some(detected) = registry.detect_remote(&folder) {
                    place_link(&mut link, &detected);
                }
                match link.kind {
                    GitHubKind::Issue => {
                        if let Ok(detail) = forge.issue_detail(ForgeCtx::of(&folder), link.number).await {
                            if link.title.is_empty() {
                                link.title = detail.summary.title;
                            }
                            if link.url.is_empty() {
                                link.url = detail.summary.url;
                            }
                            if link.state.is_empty() {
                                link.state = detail.summary.state;
                            }
                        }
                    }
                    _ => {
                        if let Ok((detail, _)) = forge.pull(ForgeCtx::of(&folder), link.number).await {
                            if link.title.is_empty() {
                                link.title = detail.summary.title;
                            }
                            if link.url.is_empty() {
                                link.url = detail.summary.url;
                            }
                            if link.state.is_empty() {
                                link.state = detail.summary.state;
                            }
                            if link.head_sha.is_none() && !detail.summary.head_sha.is_empty() {
                                link.head_sha = Some(detail.summary.head_sha);
                            }
                            link.draft = detail.summary.draft;
                        }
                    }
                }
            } else if link.kind == GitHubKind::PullRequest
                && !link.repo.is_empty()
                && let remote = remote_of(registry, &link)
                && let Some(meta) = forge.pull_link_meta(ForgeCtx::at(self.shared.home(), &remote), link.number).await
            {
                if link.title.is_empty() {
                    link.title = meta.title;
                }
                if link.url.is_empty() {
                    link.url = meta.url;
                }
                if link.state.is_empty() {
                    link.state = meta.state;
                }
                if link.head_sha.is_none() && !meta.head_sha.is_empty() {
                    link.head_sha = Some(meta.head_sha);
                }
                link.draft = meta.draft;
            }
        }
        if link.state.is_empty() {
            link.state = "open".to_owned();
        }
        let event = self.shared.store().link_github_item(session, &link)?;
        self.shared.tell(Change::Shell(event));
        Ok(link)
    }

    pub(super) fn unlink(
        &self,
        session: &SessionId,
        kind: GitHubKind,
        number: u64,
        repo: Option<&str>,
        forge: Option<ForgeKind>,
        forge_host: Option<&str>,
    ) -> Result<()> {
        if let Some(event) = self.shared.store().unlink_github_item(session, kind, number, repo, forge, forge_host)? {
            self.shared.tell(Change::Shell(event));
        }
        Ok(())
    }

    /// Merges a pull request still at the commit `merge` names, updating linked sessions
    /// and returning every session associated with the PR or its head commit.
    pub(super) async fn merge_in(&self, merge: &Merge) -> Result<(String, Vec<SessionId>)> {
        let Merge { folder, number, head_sha, method, title } = merge;
        let number = *number;
        let merged_sha = self.forge.merge_pr(folder, number, head_sha, *method, title).await?;
        let remote = self.forge.detect_remote(folder).unwrap_or_default();
        let (mut sessions, events) = self.shared.store().update_github_link_state(
            &remote,
            GitHubKind::PullRequest,
            number,
            "merged",
            Some(&merged_sha),
        )?;
        for event in events {
            self.shared.tell(Change::Shell(event));
        }
        let by_head = self.shared.store().sessions_for_head(&merged_sha).unwrap_or_default();
        for s in by_head {
            if !sessions.contains(&s) && self.shared.store().open_pull_links(&s).is_empty() {
                sessions.push(s);
            }
        }
        Ok((merged_sha, sessions))
    }

    /// Deletes the branch merged PR `number` of `project` left, on GitHub and here.
    pub(super) async fn delete_branch(&self, project: &ProjectId, number: u64) -> Result<()> {
        let folder = self.project_folder(project)?;
        let forge = &self.forge;
        let merged = forge.merged_branch(&folder, number).await?;
        let merged = merged.with_context(|| {
            format!("PR #{number} is not merged from a branch of its own, so no branch is deleted.")
        })?;
        files::delete_left(&folder, &merged, forge.as_ref()).await
    }

    /// Opens a pull request that reverts merged PR `number` of `project`, and says which it is.
    pub(super) async fn revert(&self, project: &ProjectId, number: u64) -> Result<u64> {
        self.forge.revert_pr(&self.project_folder(project)?, number).await
    }

    /// Posts a conversation comment on a pull request or issue and returns its refreshed detail.
    pub(super) async fn comment(
        &self,
        project: &ProjectId,
        kind: GitHubKind,
        number: u64,
        body: &str,
    ) -> Result<GitHubDetail> {
        let folder = self.project_folder(project)?;
        self.forge.post_comment(&folder, kind, number, body).await?;
        self.detail(project, kind, number)
            .await
            .with_context(|| format!("Comment posted on #{number}, but GitHub did not say how it is now."))
    }

    /// Reads the trimmed failing CI log tail for a pull request check in `project`.
    pub(super) async fn check_log(
        &self,
        project: &ProjectId,
        commit: &str,
        check: &str,
        url: &str,
        tail_lines: Option<u32>,
    ) -> Result<String> {
        let folder = self.project_folder(project)?;
        self.forge.check_logs(&folder, commit, check, url, tail_lines).await
    }

    /// Lists changed files and unified diffs for PR `number` in `project`.
    pub(super) async fn pull_files(
        &self,
        project: &ProjectId,
        number: u64,
        head: &str,
    ) -> Result<(String, Vec<icebow_proto::PullFile>)> {
        let folder = self.project_folder(project)?;
        self.forge.pull_files(&folder, number, head).await
    }

    /// PR `number` of `project` as GitHub has it once what was `done` to it is done.
    pub(super) async fn after(&self, project: &ProjectId, number: u64, done: &str) -> Result<GitHubDetail> {
        let now = self.detail(project, GitHubKind::PullRequest, number).await;
        now.with_context(|| format!("{done}, but GitHub did not say how it is now."))
    }

    /// Submits a review on PR `number` in `folder` and records its reviewed head SHA.
    pub(super) async fn review_in(
        &self,
        folder: &Path,
        number: u64,
        verdict: ReviewVerdict,
        body: &str,
        expected_head_sha: Option<&str>,
        session: Option<&SessionId>,
    ) -> Result<String> {
        let forge = &self.forge;
        let sha = forge.submit_review(folder, number, verdict, body, expected_head_sha).await?;
        if let Some(remote) = self.forge.detect_remote(folder) {
            let _ = record_pr_review(&self.shared, &remote, number, &sha, session);
        }
        Ok(sha)
    }

    /// Reads the trimmed failing CI log tail for `session` (or its parent when called from a
    /// `@role` sidecar).
    pub(super) async fn ci_logs(
        &self,
        session: &SessionId,
        check: Option<&str>,
        tail_lines: Option<u32>,
    ) -> Result<String> {
        let (target, ci_pending, watch_rec, linked_pr) = {
            let store = self.shared.store();
            let target =
                store.summary(session)?.and_then(|s| s.role.map(|r| r.parent)).unwrap_or_else(|| session.clone());
            let ci_pending = store.ci_pending(&target)?;
            let watch_rec = store.pr_watch(&target)?;
            let linked_pr =
                store.summary(&target)?.and_then(|s| s.links.into_iter().find(|l| l.kind == GitHubKind::PullRequest));
            (target, ci_pending, watch_rec, linked_pr)
        };
        let from_ci = ci_pending.and_then(|(ci, f)| (!ci.commit.is_empty()).then_some((ci.commit, Some(f))));
        let from_watch = watch_rec.and_then(|w| {
            (!w.state.head_sha.is_empty()).then(|| {
                let folder = if w.folder.is_dir() && files::is_repository(&w.folder) {
                    Some(w.folder)
                } else if !w.repo.is_empty() {
                    self.session_folder_for(&target, &w.repo).ok()
                } else {
                    None
                };
                (w.state.head_sha, folder)
            })
        });
        let (commit, folder) = match from_ci.or(from_watch) {
            Some((sha, Some(f))) => (sha, f),
            Some((sha, None)) => (sha, self.session_folder(&target)?),
            None => {
                let Some(link) = linked_pr else {
                    bail!("No pushed commit or linked pull request found for this session.");
                };
                let folder = if !link.repo.is_empty() {
                    self.session_folder_for(&target, &link.repo).or_else(|_| self.session_folder(&target))?
                } else {
                    self.session_folder(&target)?
                };
                let sha = self.forge.pr_head_sha(&folder, link.number).await?;
                (sha, folder)
            }
        };
        self.forge.ci_logs(&folder, &commit, check, tail_lines).await
    }

    /// Surfaces a native Icebow confirmation card for an outward/irreversible GitHub action
    /// (merge or approve/request-changes) and executes it only on explicit approval while
    /// `expected_head_sha` still matches.
    pub(super) async fn request_approval(
        &self,
        sessions: &Arc<Sessions>,
        ci: &Arc<CiWatch>,
        session: &SessionId,
        approval: GitHubApproval,
        wait: u64,
    ) -> Result<String> {
        let pr_number = match &approval {
            GitHubApproval::Merge { number, .. } | GitHubApproval::Review { number, .. } => *number,
        };
        let (target, folder) = {
            let (target, watch_rec, matching_link) = {
                let store = self.shared.store();
                let target =
                    store.summary(session)?.and_then(|s| s.role.map(|r| r.parent)).unwrap_or_else(|| session.clone());
                let watch_rec = store.pr_watch(&target)?.filter(|w| w.state.number == pr_number);
                let matching_link = store.summary(&target)?.and_then(|s| {
                    s.links.into_iter().find(|l| l.kind == GitHubKind::PullRequest && l.number == pr_number)
                });
                (target, watch_rec, matching_link)
            };
            let folder = matching_link
                .as_ref()
                .filter(|l| !l.repo.is_empty())
                .and_then(|l| self.session_folder_for(&target, &l.repo).ok())
                .or_else(|| {
                    watch_rec.and_then(|w| {
                        if w.folder.is_dir() && files::is_repository(&w.folder) {
                            Some(w.folder)
                        } else if !w.repo.is_empty() {
                            self.session_folder_for(&target, &w.repo).ok()
                        } else {
                            None
                        }
                    })
                })
                .map_or_else(|| self.session_folder(&target), Ok)?;
            (target, folder)
        };
        let repo = self.forge.repo_slug(&folder);
        let pr_ref = |number: u64| match &repo {
            Some(slug) => format!("PR #{number} ({slug})"),
            None => format!("PR #{number}"),
        };
        let (title, what, allow_label) = match &approval {
            GitHubApproval::Merge { number, expected_head_sha, method, summary } => {
                let short = expected_head_sha.get(..7).unwrap_or(expected_head_sha);
                let target = pr_ref(*number);
                let title = format!("Merge {target} ({})?", method.label());
                let detail = if summary.trim().is_empty() {
                    format!("Head commit {short}. Refuses if new commits land first.")
                } else {
                    format!("{}\n\nHead commit {short}.", summary.trim())
                };
                (title, detail, format!("Merge {target}"))
            }
            GitHubApproval::Review { number, expected_head_sha, verdict, body, summary } => {
                let short = expected_head_sha.get(..7).unwrap_or(expected_head_sha);
                let target = pr_ref(*number);
                let verb = match verdict {
                    ReviewVerdict::Approve => "Approve",
                    ReviewVerdict::RequestChanges => "Request changes on",
                    ReviewVerdict::Comment => "Comment on",
                };
                let title = format!("{verb} {target}?");
                let preview = if !summary.trim().is_empty() {
                    summary.trim().to_owned()
                } else {
                    body.trim().chars().take(280).collect()
                };
                let detail = if preview.is_empty() {
                    format!("Head commit {short}.")
                } else {
                    format!("{preview}\n\nHead commit {short}.")
                };
                (title, detail, format!("{verb} {target}"))
            }
        };
        let id = format!("gh-{}", APPROVALS.fetch_add(1, Ordering::Relaxed));
        let request = Request {
            id,
            title,
            what: Some(what),
            choices: vec![
                Choice { id: "allow".into(), name: allow_label, kind: ChoiceKind::AllowOnce },
                Choice { id: "reject".into(), name: "Decline".into(), kind: ChoiceKind::RejectOnce },
            ],
            plan: None,
            questions: Vec::new(),
            details: Vec::new(),
            errand: None,
            url: None,
        };
        struct PendingApproval<'a>(&'a Arc<Sessions>, &'a SessionId, String);
        impl Drop for PendingApproval<'_> {
            fn drop(&mut self) {
                let _ = self.0.expire_approval(self.1, &self.2);
            }
        }
        let pending = PendingApproval(sessions, session, request.id.clone());
        let mut answered = sessions.raise(session, request)?;
        let secs = if wait == 0 { DEFAULT_APPROVAL_WAIT } else { wait.min(MAX_APPROVAL_WAIT) };
        let choice = match tokio::time::timeout(Duration::from_secs(secs), &mut answered).await {
            Ok(Ok(choice)) => choice,
            Ok(Err(_)) => return Ok("The approval request was cancelled.".to_owned()),
            Err(_) => {
                if sessions.expire_approval(session, &pending.2)? {
                    return Ok(format!("Approval expired after {secs}s. Nothing was changed on GitHub."));
                }
                answered.await.context("The approval request was cancelled.")?
            }
        };
        drop(pending);
        if choice != "allow" {
            return Ok("The person declined. Nothing was changed on GitHub.".to_owned());
        }
        match approval {
            GitHubApproval::Merge { number, expected_head_sha, method, .. } => {
                let title = String::new();
                let merge = Merge { folder: folder.clone(), number, head_sha: expected_head_sha, method, title };
                let (merged_sha, mut affected) = self.merge_in(&merge).await?;
                if !affected.contains(&target) && self.shared.store().open_pull_links(&target).is_empty() {
                    affected.push(target.clone());
                }
                for s in &affected {
                    ci.landed(s);
                    let _ = sessions.settle_seen(s);
                }
                ci.emit_hook(CiHook::PrMerged { session: target.clone(), pr: number, head_sha: merged_sha });
                let sync_folder = folder.clone();
                let busy = sessions.busy_paths();
                tokio::spawn(async move {
                    files::sync_trunk(&sync_folder, None, busy).await;
                });
                sessions.in_front();
                Ok(format!("Merged PR #{number} via {}.", method.label()))
            }
            GitHubApproval::Review { number, expected_head_sha, verdict, body, .. } => {
                let sha =
                    self.review_in(&folder, number, verdict, &body, Some(&expected_head_sha), Some(&target)).await?;
                Ok(format!("Submitted review on PR #{number} at {}.", sha.get(..7).unwrap_or(&sha)))
            }
        }
    }
}

/// The pull requests or issues of one project, in `folder`, stamped with it.
async fn list_in(
    shared: &Shared,
    forge: &ForgeRegistry,
    project: &ProjectId,
    folder: &Path,
    kind: GitHubKind,
    asked: ListQuery<'_>,
) -> Result<GitHubList> {
    let remote = forge.detect_remote(folder).unwrap_or_default();
    let mut list = GitHubList::default();
    match kind {
        GitHubKind::Issue => {
            let ask = |state| forge.list_issues(ForgeCtx::of(folder), ListQuery { state, ..asked });
            (list.issues, list.capped) = open_first(asked.state, ask, |issue| issue.number).await?;
            let linked = shared.store().linked_sessions_map(&remote, GitHubKind::Issue)?;
            for issue in &mut list.issues {
                issue.linked_sessions = linked.get(&issue.number).cloned().unwrap_or_default();
                issue.project = Some(project.clone());
            }
        }
        _ => {
            let ask = |state| forge.list_pulls(ForgeCtx::of(folder), ListQuery { state, ..asked });
            (list.pulls, list.capped) = open_first(asked.state, ask, |pull| pull.number).await?;
            let linked = shared.store().linked_sessions_map(&remote, GitHubKind::PullRequest)?;
            let reviewed = reviewed_shas(shared, &remote)?;
            for pull in &mut list.pulls {
                pull.linked_sessions = linked.get(&pull.number).cloned().unwrap_or_default();
                pull.reviewed_head_sha = reviewed.get(&pull.number).cloned();
                pull.project = Some(project.clone());
            }
        }
    }
    Ok(list)
}

/// What `ask` lists in `state`, and whether there may be more open ones than it does. Asked for all,
/// the open ones are listed on their own as well, as many closed since would leave no room for them.
async fn open_first<'a, T>(
    state: &'a str,
    ask: impl Fn(&'a str) -> ForgeFuture<'a, Result<Vec<T>>>,
    number: impl Fn(&T) -> u64,
) -> Result<(Vec<T>, bool)> {
    if state != "all" {
        let listed = ask(state).await?;
        let capped = listed.len() >= LISTED && !matches!(state, "closed" | "merged");
        return Ok((listed, capped));
    }
    let (open, any) = tokio::try_join!(ask("open"), ask("all"))?;
    let capped = open.len() >= LISTED;
    let known: HashSet<u64> = open.iter().map(&number).collect();
    let others = any.into_iter().filter(|item| !known.contains(&number(item)));
    Ok((open.into_iter().chain(others).collect(), capped))
}

fn cmp_listed(a: (u64, u64, &str, Option<&ProjectId>), b: (u64, u64, &str, Option<&ProjectId>)) -> std::cmp::Ordering {
    let cmp_ci =
        |x: &str, y: &str| x.bytes().map(|c| c.to_ascii_lowercase()).cmp(y.bytes().map(|c| c.to_ascii_lowercase()));
    b.0.cmp(&a.0)
        .then(b.1.cmp(&a.1))
        .then_with(|| cmp_ci(a.2, b.2))
        .then_with(|| a.3.map(|p| p.0.as_str()).cmp(&b.3.map(|p| p.0.as_str())))
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
}

/// The host reviews of `remote` are kept under: none for GitHub, which is one host.
fn review_host(remote: &ForgeRemote) -> &str {
    if remote.kind.is_github() { "" } else { &remote.host }
}

/// Records the PR/MR head SHA reviewed through this host in `pr_reviews` so the list shows
/// whether the current head has already been reviewed.
fn record_pr_review(
    shared: &Shared,
    remote: &ForgeRemote,
    number: u64,
    head_sha: &str,
    session: Option<&SessionId>,
) -> Result<()> {
    shared.store().write(|tx| {
        let sid: i64 = session
            .and_then(|s| crate::store::lookup_row(tx, s).ok().flatten().or_else(|| s.legacy_row_id()))
            .unwrap_or(0);
        tx.execute(
            "INSERT INTO pr_reviews (forge, forge_host, repo, number, head_sha, session_id, reviewed_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (forge, forge_host, repo, number) DO UPDATE SET
               head_sha = excluded.head_sha,
               session_id = excluded.session_id,
               reviewed_ms = excluded.reviewed_ms",
            params![remote.kind.as_str(), review_host(remote), remote.repo, number as i64, head_sha, sid, now_ms()],
        )?;
        Ok(())
    })
}

fn reviewed_shas(shared: &Shared, remote: &ForgeRemote) -> Result<HashMap<u64, String>> {
    shared.store().read(|db| {
        let mut stmt =
            db.prepare("SELECT number, head_sha FROM pr_reviews WHERE forge = ?1 AND forge_host = ?2 AND repo = ?3")?;
        let rows = stmt.query_map(params![remote.kind.as_str(), review_host(remote), remote.repo], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pr_reviews_records_and_updates_head_sha_per_repo() {
        let home = std::env::temp_dir().join(format!("icebow-pr-reviews-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = Shared::open(&home).unwrap();

        let at = |kind, host: &str, repo: &str| ForgeRemote { kind, host: host.into(), repo: repo.into() };
        assert!(reviewed_shas(&shared, &at(ForgeKind::GitHub, "", "studio/repo")).unwrap().is_empty());

        record_pr_review(&shared, &at(ForgeKind::GitHub, "", "studio/repo"), 12, "sha1", Some(&SessionId("w7".into())))
            .unwrap();
        record_pr_review(&shared, &at(ForgeKind::GitHub, "", "studio/repo"), 15, "sha2", None).unwrap();
        record_pr_review(&shared, &at(ForgeKind::GitHub, "", "other/repo"), 12, "other", None).unwrap();
        record_pr_review(&shared, &at(ForgeKind::GitHub, "", "studio/repo"), 12, "sha3", Some(&SessionId("w8".into())))
            .unwrap();
        record_pr_review(&shared, &at(ForgeKind::GitLab, "gitlab.com", "studio/repo"), 12, "gl-sha", None).unwrap();

        let shas = reviewed_shas(&shared, &at(ForgeKind::GitHub, "", "studio/repo")).unwrap();
        assert_eq!(shas.len(), 2);
        assert_eq!(shas.get(&12).map(String::as_str), Some("sha3"));
        assert_eq!(shas.get(&15).map(String::as_str), Some("sha2"));
        assert_eq!(
            reviewed_shas(&shared, &at(ForgeKind::GitHub, "", "other/repo")).unwrap().get(&12).map(String::as_str),
            Some("other")
        );
        assert_eq!(
            reviewed_shas(&shared, &at(ForgeKind::GitLab, "gitlab.com", "studio/repo"))
                .unwrap()
                .get(&12)
                .map(String::as_str),
            Some("gl-sha")
        );

        let _ = std::fs::remove_dir_all(&home);
    }

    async fn numbers(state: &str, open: std::ops::Range<u64>, any: &'static [u64]) -> (Vec<u64>, bool) {
        let ask = |state: &str| -> ForgeFuture<'_, Result<Vec<u64>>> {
            let told = if state == "all" { any.to_vec() } else { open.clone().collect() };
            Box::pin(async move { Ok(told) })
        };
        open_first(state, ask, |n| *n).await.unwrap()
    }

    #[tokio::test]
    async fn every_open_one_is_listed_beside_those_closed_since() {
        assert_eq!(numbers("all", 1..3, &[9, 2, 8]).await, (vec![1, 2, 9, 8], false));
        assert_eq!(numbers("open", 1..3, &[9]).await, (vec![1, 2], false));
        assert!(numbers("open", 0..LISTED as u64, &[]).await.1, "there may be more");
        assert!(numbers("all", 0..LISTED as u64, &[]).await.1);
    }
}
