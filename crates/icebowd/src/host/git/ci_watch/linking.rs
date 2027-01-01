//! Which pull requests a session has, and which of them is watched for it.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{GitHubKind, GitHubLink, PrOffer, PrWatchState, SessionId};

use super::{CiWatch, evaluate::PR_WATCH_WAKE_LIMIT, now_ms};
use crate::{
    files::{
        self, ci,
        forge::{ForgeCtx, ForgeProvider, PullRef, same_remote},
    },
    host::{
        git::pr_links::{
            ProjectRepoHint, link_from_meta, link_matches_pr, place_link, project_repo_hints, remote_of,
            resolve_repo_folder, should_link_mentioned_pr,
        },
        shared::Change,
    },
    store::PrWatchRecord,
};

pub(super) fn open_pr_link(number: u64, url: &str, head_sha: &str) -> GitHubLink {
    GitHubLink {
        kind: GitHubKind::PullRequest,
        number,
        url: url.to_owned(),
        state: "open".to_owned(),
        head_sha: (!head_sha.is_empty()).then(|| head_sha.to_owned()),
        ..GitHubLink::default()
    }
}

impl CiWatch {
    /// Immediately links a pull request confirmed created by a command step (e.g. `gh pr create`)
    /// during an active turn, hydrating its metadata from its forge and attaching PR Watch when open.
    pub(in crate::host) fn link_created_pr(
        self: &Arc<Self>,
        session: &SessionId,
        pull: PullRef,
        cwd_hint: Option<PathBuf>,
        turn_started_ms: u64,
        strict_age: bool,
    ) {
        if !crate::host::setup::github_enabled(&self.shared) {
            return;
        }
        let (folders, projects, links) = self.known_of(session);
        if links.iter().any(|l| link_matches_pr(&self.forge, l, &pull)) {
            return;
        }
        let (watch, session) = (self.clone(), session.clone());
        let extra_cwds: Vec<PathBuf> = cwd_hint.into_iter().collect();
        tokio::spawn(async move {
            let (registry, remote) = (watch.forge.clone(), pull.remote.clone());
            let local_folder = tokio::task::spawn_blocking(move || {
                resolve_repo_folder(&registry, &folders, &extra_cwds, &projects, &remote)
            })
            .await
            .ok()
            .flatten();
            let run_dir = local_folder.as_deref().unwrap_or_else(|| watch.shared.home());
            let meta = watch.forge.pull_link_meta(ForgeCtx::at(run_dir, &pull.remote), pull.number).await;
            if strict_age
                && turn_started_ms > 0
                && let Some(ref meta) = meta
                && let Some(created_ms) = meta.created_ms
                && created_ms.saturating_add(60_000) < turn_started_ms
            {
                return;
            }
            let created_this_turn = match &meta {
                Some(meta) => {
                    turn_started_ms > 0
                        && meta.created_ms.is_some_and(|ms| ms.saturating_add(60_000) >= turn_started_ms)
                }
                None => true,
            };
            let link = match meta {
                Some(meta) => link_from_meta(&meta),
                None => GitHubLink {
                    kind: GitHubKind::PullRequest,
                    number: pull.number,
                    url: pull.url,
                    state: "open".to_owned(),
                    ..GitHubLink::default()
                },
            };
            watch.link_pr_for_session_owned(&session, &link, local_folder.as_deref(), None, created_this_turn);
        });
    }

    /// The session's folders, the host's projects, and the session's links.
    pub(super) fn known_of(&self, session: &SessionId) -> (Vec<PathBuf>, Vec<ProjectRepoHint>, Vec<GitHubLink>) {
        let store = self.store();
        let folders = store.folders(session).unwrap_or_default();
        let links = store.summary(session).ok().flatten().map(|s| s.links).unwrap_or_default();
        (folders, project_repo_hints(&store), links)
    }

    pub(super) fn check_mentioned_prs(
        self: &Arc<Self>,
        session: &SessionId,
        mentioned_prs: Vec<PullRef>,
        step_cwds: Vec<PathBuf>,
        turn_started_ms: u64,
        follow_new: bool,
    ) {
        let (folders, projects, existing_links) = self.known_of(session);
        let registry = self.forge.clone();
        let unlinked: Vec<PullRef> = mentioned_prs
            .into_iter()
            .filter(|pull| !existing_links.iter().any(|l| link_matches_pr(&registry, l, pull)))
            .take(16)
            .collect();
        if unlinked.is_empty() {
            return;
        }
        let (watch, session) = (self.clone(), session.clone());
        tokio::spawn(async move {
            let resolved = tokio::task::spawn_blocking(move || {
                let mut out = Vec::with_capacity(unlinked.len());
                for pull in unlinked {
                    let local_folder = resolve_repo_folder(&registry, &folders, &step_cwds, &projects, &pull.remote);
                    let checked_out_branch = local_folder.as_deref().and_then(|f| {
                        let branch = files::on_branch(f)?;
                        (!files::is_trunk(f, &branch)).then_some(branch)
                    });
                    let other_wt_branches =
                        local_folder.as_deref().map(files::other_worktree_branches).unwrap_or_default();
                    out.push((pull, local_folder, checked_out_branch, other_wt_branches));
                }
                out
            })
            .await
            .unwrap_or_default();
            for (pull, local_folder, checked_out_branch, other_wt_branches) in resolved {
                let run_dir = local_folder.as_deref().unwrap_or_else(|| watch.shared.home());
                let ctx = ForgeCtx::at(run_dir, &pull.remote);
                let Some(meta) = watch.forge.pull_link_meta(ctx, pull.number).await else { continue };
                let owned_by_other_worktree = !meta.head_ref.is_empty() && other_wt_branches.contains(&meta.head_ref);
                let linked_to_other_session =
                    watch.store().pr_linked_to_other_session(&session, &pull.remote, pull.number);
                if !should_link_mentioned_pr(
                    &meta,
                    local_folder.is_some(),
                    checked_out_branch.as_deref(),
                    turn_started_ms,
                    owned_by_other_worktree,
                    linked_to_other_session,
                ) {
                    continue;
                }
                let link = link_from_meta(&meta);
                watch.link_pr_for_session(&session, &link, local_folder.as_deref(), None);
                if follow_new
                    && meta.state == "open"
                    && let Some(folder) = local_folder
                    && !meta.head_ref.is_empty()
                    && !meta.head_sha.is_empty()
                {
                    let pr = icebow_proto::PullRequest { number: meta.number, url: meta.url };
                    watch.follow_pr(&session, ci::following(&meta.head_ref, pr, meta.head_sha), folder);
                }
            }
        });
    }

    /// Attaches rich PR watch (and links the PR if not already linked) to `session`.
    pub(in crate::host) fn attach_pr_for_session(
        &self,
        session: &SessionId,
        number: u64,
        url: &str,
        head_sha: &str,
        folder: &Path,
        auto_wake: Option<bool>,
    ) {
        let link = open_pr_link(number, url, head_sha);
        self.link_pr_for_session_owned(session, &link, Some(folder), auto_wake, false);
    }

    /// Attaches PR watch for a pull request the person linked, when the session has its repository.
    pub(in crate::host) fn watch_linked(&self, session: &SessionId, link: &GitHubLink) {
        let registry = &self.forge;
        let folders = self.store().folders(session).unwrap_or_default();
        if let Some(folder) = resolve_repo_folder(registry, &folders, &[], &[], &remote_of(registry, link)) {
            let head = link.head_sha.as_deref().unwrap_or_default();
            self.attach_pr_for_session(session, link.number, &link.url, head, &folder, None);
        }
    }

    /// Links `link` to `session` and, when open, attaches PR Watch for it (falling back to
    /// `shared.home()` as `gh`'s working directory when no local checkout exists for `link.repo`).
    pub(in crate::host) fn link_pr_for_session(
        &self,
        session: &SessionId,
        link: &GitHubLink,
        folder: Option<&Path>,
        auto_wake: Option<bool>,
    ) {
        self.link_pr_for_session_owned(session, link, folder, auto_wake, false);
    }

    pub(super) fn link_pr_for_session_owned(
        &self,
        session: &SessionId,
        link: &GitHubLink,
        folder: Option<&Path>,
        auto_wake: Option<bool>,
        created_by_session: bool,
    ) {
        let watch_folder = folder.filter(|f| f.is_dir()).unwrap_or_else(|| self.shared.home());
        let registry = &self.forge;
        let mut remote = remote_of(registry, link);
        if remote.repo.is_empty()
            && let Some(here) = registry.detect_remote(watch_folder)
        {
            remote = here;
        }
        let mut normalized = link.clone();
        place_link(&mut normalized, &remote);
        if normalized.url.is_empty() && remote.kind.is_github() && !remote.repo.is_empty() {
            normalized.url = format!("https://github.com/{}/pull/{}", remote.repo, normalized.number);
        }
        let linked = self.store().link_github_item(session, &normalized).ok();
        if let Some(ev) = linked {
            self.tell(Change::Shell(ev));
        }
        if !normalized.state.is_empty() && !normalized.state.eq_ignore_ascii_case("open") {
            return;
        }
        let mut store = self.store();
        let existing = store.pr_watch(session).ok().flatten();
        let mut record = match existing {
            Some(rec) if rec.state.number == normalized.number && same_remote(&rec.remote(), &remote) => rec,
            // The one that waits to merge is watched until it has: then the watch is handed on.
            Some(_) if store.awaits_merge(session).is_some() => return,
            _ => PrWatchRecord {
                state: PrWatchState {
                    number: normalized.number,
                    url: normalized.url.clone(),
                    head_sha: String::new(),
                    auto_wake: auto_wake.unwrap_or(false),
                    wake_limit: PR_WATCH_WAKE_LIMIT,
                    ..PrWatchState::default()
                },
                repo: remote.repo.clone(),
                folder: watch_folder.to_path_buf(),
                since_ms: now_ms(),
                ..PrWatchRecord::default()
            },
        };
        record.state.forge = normalized.forge;
        record.state.forge_host.clone_from(&normalized.forge_host);
        if record.repo.is_empty() {
            record.repo = remote.repo;
        }
        if record.folder.as_os_str().is_empty() || folder.is_some_and(|f| f.is_dir()) {
            record.folder = watch_folder.to_path_buf();
        }
        if let Some(aw) = auto_wake {
            record.state.auto_wake = aw;
        }
        if created_by_session {
            record.created_by_session = true;
        }
        if !normalized.url.is_empty() {
            record.state.url = normalized.url;
        }
        let watched = store.save_pr_watch(session, Some(&record), None).ok();
        drop(store);
        if let Some(ev) = watched {
            self.tell(Change::Shell(ev));
        }
        self.nudge_pr_watch();
    }

    /// Configures or stops rich PR watch for `session`.
    pub(in crate::host) fn configure_pr_watch(
        &self,
        session: &SessionId,
        number: Option<u64>,
        auto_wake: Option<bool>,
        watch: bool,
    ) -> Result<()> {
        let awaited = self.store().awaits_merge(session);
        if let Some(pr) = awaited.filter(|pr| !watch || number.is_some_and(|n| n != *pr)) {
            bail!("PR #{pr} merges once its checks pass, as the person set, so its watch stays until then.");
        }
        if !watch {
            let event = self.store().save_pr_watch(session, None, None)?;
            self.tell(Change::Shell(event));
            return Ok(());
        }
        let changed = {
            let mut store = self.store();
            match store.pr_watch(session)?.filter(|rec| number.is_none_or(|n| n == rec.state.number)) {
                Some(mut existing) => {
                    existing.state.auto_wake = auto_wake.unwrap_or(existing.state.auto_wake);
                    Some(store.save_pr_watch(session, Some(&existing), None)?)
                }
                None => None,
            }
        };
        if let Some(event) = changed {
            self.tell(Change::Shell(event));
            self.nudge_pr_watch();
            return Ok(());
        }
        let (summary, folders, projects) = {
            let store = self.store();
            (store.summary(session)?, store.folders(session)?, project_repo_hints(&store))
        };
        let (links, badge) = summary.map(|known| (known.links, known.ci.and_then(|ci| ci.pr))).unwrap_or_default();
        let asked = |link: &GitHubLink| {
            link.kind == GitHubKind::PullRequest && number.is_none_or(|number| number == link.number)
        };
        let link = links.into_iter().find(asked);
        let pr_number = number
            .or(link.as_ref().map(|link| link.number))
            .or(badge.as_ref().map(|pr| pr.number))
            .context("No pull request is linked to this session yet.")?;
        // Finding the repository reads disks and may ask Git, which the store must not wait for.
        let remote = link.as_ref().map(|link| remote_of(&self.forge, link)).unwrap_or_default();
        let folder = resolve_repo_folder(&self.forge, &folders, &[], &projects, &remote)
            .or_else(|| files::repositories_in(&folders).into_iter().next())
            .or_else(|| (!remote.repo.is_empty()).then(|| self.shared.home().to_path_buf()))
            .context("This session has no git repository.")?;
        let url = link.as_ref().map(|link| link.url.clone()).or(badge.map(|pr| pr.url)).unwrap_or_default();
        let head = link.and_then(|link| link.head_sha).unwrap_or_default();
        self.attach_pr_for_session(session, pr_number, &url, &head, &folder, auto_wake);
        Ok(())
    }

    pub(in crate::host) fn dismiss_pr_offer(&self, session: &SessionId) -> Result<()> {
        let mut store = self.store();
        let Some(mut rec) = store.pr_watch(session)? else { return Ok(()) };
        if let Some(offer) = rec.state.pending_offer.take() {
            if matches!(offer, PrOffer::FixCi { .. }) {
                rec.fix_ci_dismissed = true;
            }
            let event = store.save_pr_watch(session, Some(&rec), None)?;
            drop(store);
            self.tell(Change::Shell(event));
        }
        Ok(())
    }
}
