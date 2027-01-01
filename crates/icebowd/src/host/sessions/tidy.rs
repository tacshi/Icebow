//! Worktrees, branches, tidying and archiving: making a session's own branch and folder, sweeping
//! settled sessions' worktrees and merged branches, and archiving or pinning sessions.

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    Base, Branches, Branching, ForgeRemote, ManagedProjectStatus, PrepareFailure, PrepareFailureKind, ProjectId,
    SessionId, SessionState,
};
use tokio::sync::oneshot;

use super::{PREPARING, PrepareSpec, Sessions};
use crate::{
    agent::Ask,
    files::{self, Busy, Start, Worktree, forge::ForgeProvider},
    host::shared::Change,
};

impl Sessions {
    /// The folders sessions work in just now: unknown when the store cannot say, as then any may be one.
    pub(in crate::host) fn busy_paths(&self) -> Busy {
        match self.store().active_folders() {
            Ok(mut busy) => {
                busy.extend(self.file_locks.all().iter().cloned());
                Busy::of(busy)
            }
            Err(why) => {
                crate::host_log!("which folders are worked in is not known, so all are left alone: {why:#}");
                Busy::unknown()
            }
        }
    }

    /// Puts a new session in a folder of its own: in each repository it works in, on a new branch
    /// that starts from the trunk or from what the folder has checked out; or, in the first one, on
    /// a branch the person chose, the others staying as they are.
    pub(super) fn work_apart(&self, session: &SessionId, branching: &Branching) -> Result<()> {
        self.work_apart_with_preferred(session, branching, None)
    }

    pub(super) fn work_apart_with_preferred(
        &self,
        session: &SessionId,
        branching: &Branching,
        preferred_base: Option<&str>,
    ) -> Result<()> {
        let places = self.store().places(session)?;
        let mut moment = None;
        let mut skipped_hook_files: Vec<&'static str> = Vec::new();
        for (at, place) in places.into_iter().filter(|place| files::is_repository(&place.path)).enumerate() {
            if place.path.join(".git").is_file() {
                continue;
            }
            let home = self.shared.home();
            let managed = files::is_managed_origin(&place.path);
            if managed {
                let _ = files::managed::refresh_managed_config(home, &place.path, self.program().as_deref());
            }
            let of = |base| {
                (
                    Worktree::of(home, &session.0, &place.name, place.path.clone()),
                    Start::Branch { base, preferred: preferred_base },
                )
            };
            let (worktree, start) = match branching {
                Branching::Existing { branch } if at == 0 => (
                    Worktree::on(home, &session.0, &place.name, place.path.clone(), branch.clone()),
                    Start::Branch { base: if managed { Base::Trunk } else { Base::Current }, preferred: None },
                ),
                Branching::PullRequest { number, branch, fork } if at == 0 => {
                    let (number, fork) = (*number, *fork);
                    let origin = place.path.clone();
                    (
                        Worktree::for_pr(home, &session.0, &place.name, origin, number, branch.clone(), fork),
                        Start::Pull { number, fork },
                    )
                }
                Branching::New { .. }
                | Branching::Existing { .. }
                | Branching::PullRequest { .. }
                | Branching::Here
                    if managed =>
                {
                    of(Base::Trunk)
                }
                Branching::New { from } => of(*from),
                Branching::Existing { .. } | Branching::PullRequest { .. } | Branching::Here => continue,
            };
            if worktree.made && !files::has_commits(&place.path) {
                continue;
            }
            let named = worktree.make_on(start, &self.worktrees);
            let named = match named {
                Ok(named) => named,
                Err(why) => {
                    let detail = format!("{why:#}");
                    self.asking.end(session, SessionState::Stopped, &detail)?;
                    bail!("{detail}");
                }
            };
            if managed
                && let Some(hook_file) = files::worktree_has_skipped_setup_hooks(&worktree.at)
                && !skipped_hook_files.contains(&hook_file)
            {
                skipped_hook_files.push(hook_file);
            }
            let apart = self.store().work_apart(session, place.position, &worktree)?;
            self.tell(Change::Shell(apart));
            let branch = &worktree.branch;
            moment = Some(if worktree.made {
                let from = named.map(|named| format!(" from {named}")).unwrap_or_default();
                format!("Works on a new branch{from}, {branch}, in a folder of its own")
            } else {
                format!("Works on {branch} in a folder of its own")
            });
        }
        if let Some(moment) = moment {
            self.moment(session, &moment);
        }
        for hook_file in skipped_hook_files {
            self.moment(
                session,
                &format!("Skipped worktree setup hooks from {hook_file} for this managed repository."),
            );
        }
        Ok(())
    }

    /// What a project's repository says about its branches, its trunk fetched and fast-forwarded
    /// first when it can be.
    pub(in crate::host) async fn branches(&self, project: &ProjectId) -> Result<Branches> {
        let known = self.store().projects()?.into_iter().find(|known| known.id == *project);
        let folder = PathBuf::from(known.context("That project is no longer on this host.")?.path);
        files::branches(project.clone(), &folder, self.busy_paths(), self.forge.as_ref()).await
    }

    pub(super) fn retire_settled(&self, session: &SessionId) -> bool {
        let mut live = self.live();
        if !self.store().is_settled_or_archived(session).unwrap_or(false) {
            return false;
        }
        let stopped_watches = self.watches.stop_all(session) > 0;
        let retired = live.remove(session).is_some();
        drop(live);
        if retired || stopped_watches {
            let _ = self.sync_tasks(session);
        }
        retired
    }

    pub(super) fn clear_worktrees(self: &Arc<Self>, session: &SessionId) {
        if self.retire_settled(session) {
            return;
        }
        self.prune_empty_session_dirs(session);
        let home = self.shared.home().to_path_buf();
        let mirror_places = self.store().places(session).unwrap_or_default();
        let mirrors_root = files::bundle::sidecar_mirrors_root(&home);
        let mirrors_to_clean: Vec<PathBuf> =
            mirror_places.into_iter().map(|p| p.path).filter(|p| p.starts_with(&mirrors_root)).collect();
        if !mirrors_to_clean.is_empty() {
            tokio::task::spawn_blocking(move || {
                for dir in mirrors_to_clean {
                    files::bundle::remove_sidecar_mirror(&home, &dir);
                }
            });
        }
        let (has_wt, raw_made) = {
            let store = self.store();
            let wt = !store.worktrees_left(session).unwrap_or_default().is_empty();
            let made = store.made_places(session).unwrap_or_default();
            (wt, made)
        };
        let has_made = raw_made.iter().any(|place| files::is_repository(&place.folder));
        let links_merged = self.store().all_pull_links_merged(session);
        if !has_wt && !has_made && !links_merged {
            return;
        }
        let (host, session) = (Arc::downgrade(self), session.clone());
        tokio::spawn(async move {
            if let Some(host) = host.upgrade() {
                Self::tidy_session(host, session, true).await;
            }
        });
    }

    /// Sweeps settled or archived sessions that still have worktrees on disk, uncleared worktree
    /// entries, or session-made branches waiting to be deleted once landed.
    pub(super) fn tidy_settled(self: &Arc<Self>, ask_github: bool) {
        let weak = Arc::downgrade(self);
        tokio::task::spawn_blocking(move || {
            let Some(host) = weak.upgrade() else { return };
            host.sweep_empty_session_dirs();
            let ids = host.store().settled_to_tidy().unwrap_or_default();
            let mut repo_is: HashMap<PathBuf, bool> = HashMap::new();
            let mut repo_slugs: HashMap<PathBuf, Option<String>> = HashMap::new();
            let mut repo_refs: HashMap<PathBuf, files::RepoRefs> = HashMap::new();
            let mut needed = Vec::new();
            for session in ids {
                if host.live().contains_key(&session) {
                    continue;
                }
                let (wts, raw_places) = {
                    let store = host.store();
                    (
                        store.worktrees_left(&session).unwrap_or_default(),
                        store.made_places(&session).unwrap_or_default(),
                    )
                };
                let places: Vec<crate::store::MadePlace> = raw_places
                    .into_iter()
                    .filter_map(|raw| {
                        raw.resolve(
                            |folder| {
                                *repo_is.entry(folder.to_path_buf()).or_insert_with(|| files::is_repository(folder))
                            },
                            |folder| {
                                repo_slugs
                                    .entry(folder.to_path_buf())
                                    .or_insert_with(|| host.forge.repo_slug(folder))
                                    .clone()
                            },
                        )
                    })
                    .collect();
                let wt_needs = wts.iter().any(|wt| {
                    wt.at.is_dir() || wt.made || {
                        let refs =
                            repo_refs.entry(wt.origin.clone()).or_insert_with(|| files::RepoRefs::of(&wt.origin));
                        refs.trunk.as_deref() == Some(wt.branch.as_str()) || !refs.heads.contains_key(&wt.branch)
                    }
                });
                let place_needs = places.iter().any(|p| {
                    let refs = repo_refs.entry(p.folder.clone()).or_insert_with(|| files::RepoRefs::of(&p.folder));
                    p.branches.iter().any(|b| refs.has_branch(b))
                        || p.merged_prs.iter().any(|(_, sha)| refs.has_sha(sha))
                        || p.open_prs.iter().any(|(_, sha)| refs.has_sha(sha))
                });
                if wt_needs || place_needs {
                    needed.push(session);
                }
            }
            drop(host);
            tokio::runtime::Handle::current().spawn(async move {
                for session in needed {
                    let Some(host) = weak.upgrade() else { return };
                    Self::tidy_session(host, session, ask_github).await;
                }
            });
        });
    }

    pub(super) async fn tidy_session(host: Arc<Self>, session: SessionId, ask_github: bool) {
        let (mut left, raw_places, folders, created_ms) = {
            let store = host.store();
            if !store.is_settled_or_archived(&session).unwrap_or(false) {
                return;
            }
            (
                store.worktrees_left(&session).unwrap_or_default(),
                store.made_places(&session).unwrap_or_default(),
                store.folders(&session).unwrap_or_default(),
                store.summary(&session).ok().flatten().map_or(0, |s| s.created_ms),
            )
        };
        // Reconcile any branch switch that happened inside a worktree before `follow_worktrees`
        // polled, preserving the previous branch for cleanup if it was session-made.
        let mut extra_branches: HashMap<PathBuf, Vec<String>> = HashMap::new();
        if !left.is_empty() {
            let scan_session = session.clone();
            let scan_wts = left.clone();
            let (updated_wts, switches, prior_branches) = tokio::task::spawn_blocking(move || {
                let mut updated = scan_wts;
                let mut switches = Vec::new();
                let mut prior: HashMap<PathBuf, Vec<String>> = HashMap::new();
                for wt in &mut updated {
                    if wt.at.is_dir()
                        && let Some(actual) = files::on_branch(&wt.at)
                        && actual != wt.branch
                    {
                        let keep_made = if files::is_trunk(&wt.origin, &actual) {
                            None
                        } else {
                            Some(
                                actual == scan_session.0
                                    || files::branch_created_since(&wt.origin, &actual, &scan_session.0, created_ms),
                            )
                        };
                        let new_made = keep_made.unwrap_or(wt.made);
                        if wt.made {
                            prior.entry(wt.origin.clone()).or_default().push(wt.branch.clone());
                        }
                        switches.push((
                            scan_session.clone(),
                            wt.at.to_string_lossy().into_owned(),
                            actual.clone(),
                            keep_made,
                        ));
                        wt.branch = actual;
                        wt.made = new_made;
                    }
                }
                (updated, switches, prior)
            })
            .await
            .unwrap_or_else(|_| (left, Vec::new(), HashMap::new()));
            left = updated_wts;
            extra_branches = prior_branches;
            if !switches.is_empty()
                && let Ok(events) = host.store().worktree_branches_switched(&switches)
            {
                for event in events {
                    host.tell(Change::Shell(event));
                }
            }
        }
        let raw_places = if !extra_branches.is_empty() {
            host.store().made_places(&session).unwrap_or(raw_places)
        } else {
            raw_places
        };
        let mut made_places: Vec<crate::store::MadePlace> = if raw_places.is_empty() {
            Vec::new()
        } else {
            let forge = host.forge.clone();
            tokio::task::spawn_blocking(move || {
                let mut slugs: HashMap<PathBuf, Option<String>> = HashMap::new();
                raw_places
                    .into_iter()
                    .filter_map(|raw| {
                        raw.resolve(files::is_repository, |folder| {
                            slugs.entry(folder.to_path_buf()).or_insert_with(|| forge.repo_slug(folder)).clone()
                        })
                    })
                    .collect()
            })
            .await
            .unwrap_or_default()
        };
        for place in &mut made_places {
            if let Some(extras) = extra_branches.get(&place.folder) {
                for branch in extras {
                    if !branch.is_empty() && !place.held_elsewhere.contains(branch) && !place.branches.contains(branch)
                    {
                        place.branches.push(branch.clone());
                    }
                }
            }
        }
        let links_merged = host.store().all_pull_links_merged(&session);
        if left.is_empty() && made_places.is_empty() && !links_merged {
            return;
        }
        let forge = &host.forge;
        let ask_github = if ask_github {
            let sample = left
                .first()
                .map(|wt| wt.origin.as_path())
                .or_else(|| made_places.first().map(|p| p.folder.as_path()))
                .or_else(|| folders.iter().find(|f| files::is_repository(f)).map(PathBuf::as_path));
            match sample {
                Some(folder) => forge.check_quota(host.shared.home(), folder).await.is_none_or(|q| !q.starved()),
                None => false,
            }
        } else {
            false
        };
        let active_forge: Option<&dyn ForgeProvider> = ask_github.then_some(forge.as_ref());
        let mut merged_shas: Vec<String> = Vec::new();
        for p in &made_places {
            for (_, sha) in &p.merged_prs {
                if !sha.is_empty() && !merged_shas.contains(sha) {
                    merged_shas.push(sha.clone());
                }
            }
        }

        // What landed is asked before the worktrees lock is held, as GitHub and fetch may take seconds.
        let mut landed = HashMap::new();
        let mut head_landed = std::collections::HashSet::new();
        let mut sync_folders: Vec<PathBuf> = Vec::new();
        if links_merged {
            for wt in &left {
                if !sync_folders.contains(&wt.origin) {
                    sync_folders.push(wt.origin.clone());
                }
            }
            for folder in folders.into_iter().filter(|f| files::is_repository(f) && !f.join(".git").is_file()) {
                if !sync_folders.contains(&folder) {
                    sync_folders.push(folder);
                }
            }
        }
        for worktree in &left {
            let mut landed_at = merged_shas.clone();
            if let Some(branch) = worktree.landed_branch(&merged_shas, active_forge).await {
                if let Some(forge) = active_forge {
                    let _ = forge.delete_merged_ref(&worktree.origin, &branch.name).await;
                }
                if !sync_folders.contains(&worktree.origin) {
                    sync_folders.push(worktree.origin.clone());
                }
                landed_at.push(branch.head.clone());
                landed.insert(worktree.at.clone(), branch);
            }
            // Asked apart from its branch: the worktree may have moved on to commits of their own.
            if worktree.head_landed(&landed_at, active_forge).await {
                head_landed.insert(worktree.at.clone());
            }
        }

        let mut landed_made: Vec<(PathBuf, String, Option<String>, bool)> = Vec::new();
        for place in made_places {
            let folder = place.folder.clone();
            let refs = tokio::task::spawn_blocking(move || files::RepoRefs::of(&folder)).await.unwrap_or_default();
            let any_branch = place.branches.iter().any(|b| refs.has_branch(b));
            let any_sha = place.merged_prs.iter().any(|(_, sha)| refs.has_sha(sha))
                || place.open_prs.iter().any(|(_, sha)| refs.has_sha(sha));
            if !any_branch && !any_sha {
                continue;
            }
            let branches = place.branches;
            if let Some(forge) = active_forge {
                for (number, sha) in place.merged_prs.iter().chain(&place.open_prs) {
                    let relevant = refs.has_sha(sha) || branches.iter().any(|b| refs.remotes.contains_key(b));
                    if !relevant {
                        continue;
                    }
                    if let Ok(Some(merged)) = forge.merged_branch(&place.folder, *number).await
                        && !merged.fork
                    {
                        let owned = if refs.has_branch(&merged.name) {
                            merged.name == session.0
                                || files::branch_created_since(&place.folder, &merged.name, &session.0, created_ms)
                        } else {
                            branches.contains(&merged.name)
                        };
                        if !owned || place.held_elsewhere.contains(&merged.name) {
                            continue;
                        }
                        let mut remote_gone = !merged.there;
                        if let Some(id) = &merged.deletable_there
                            && forge.delete_ref(&place.folder, id).await.is_ok()
                        {
                            remote_gone = true;
                        }
                        if !sync_folders.contains(&place.folder) {
                            sync_folders.push(place.folder.clone());
                        }
                        if !landed_made.iter().any(|(f, n, _, _)| *f == place.folder && *n == merged.name) {
                            landed_made.push((place.folder.clone(), merged.name, Some(merged.head), remote_gone));
                        }
                    }
                }
            }
            for branch in &branches {
                if !refs.has_branch(branch)
                    || landed_made.iter().any(|(f, n, _, _)| *f == place.folder && n == branch)
                    || (*branch != session.0
                        && !files::branch_created_since(&place.folder, branch, &session.0, created_ms))
                {
                    continue;
                }
                if let Some(head) = refs.heads.get(branch).cloned() {
                    let candidate = files::Branch { name: branch.clone(), head: head.clone() };
                    let in_links = merged_shas.contains(&head);
                    let did_land = if in_links {
                        true
                    } else if let Some(forge) = active_forge {
                        candidate.landed(&place.folder, forge).await
                    } else {
                        candidate.landed_here(&place.folder).await
                    };
                    if did_land {
                        let mut remote_gone = !refs.remotes.contains_key(branch);
                        if !remote_gone
                            && let Some(forge) = active_forge
                            && forge.delete_merged_ref(&place.folder, branch).await
                        {
                            remote_gone = true;
                        }
                        if !sync_folders.contains(&place.folder) {
                            sync_folders.push(place.folder.clone());
                        }
                        landed_made.push((place.folder.clone(), branch.clone(), Some(head), remote_gone));
                    }
                } else if refs.remotes.contains_key(branch) {
                    let remote_gone = match active_forge {
                        Some(forge) => forge.delete_merged_ref(&place.folder, branch).await,
                        None => false,
                    };
                    if !sync_folders.contains(&place.folder) {
                        sync_folders.push(place.folder.clone());
                    }
                    if remote_gone {
                        landed_made.push((place.folder.clone(), branch.clone(), None, true));
                    }
                }
            }
        }

        let mut teardown_blocked = std::collections::HashSet::new();
        // Plugins had their say on a worktree already half removed.
        for wt in left.iter().filter(|wt| !wt.is_leftover()) {
            if let Some(reason) = host
                .plugins
                .intercept_worktree_teardown(&session, &wt.origin, &wt.at, &wt.branch, head_landed.contains(&wt.at))
                .await
            {
                crate::host_log!("plugin worktree teardown blocked {}: {reason}", wt.at.display());
                teardown_blocked.insert(wt.at.clone());
            }
        }

        let bg_host = host.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let _guard = host.worktrees.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if host.live().contains_key(&session) {
                return;
            }
            let busy = host.busy_paths();
            if !busy.is_known() {
                return;
            }
            let current = host.store().worktrees_left(&session).unwrap_or_default();
            for worktree in &current {
                if host.live().contains_key(&session) {
                    return;
                }
                if teardown_blocked.contains(&worktree.at) {
                    continue;
                }
                let landed_branch = landed.get(&worktree.at);
                if !worktree.remove_settled(head_landed.contains(&worktree.at)) {
                    continue;
                }
                let gone = worktree.forget_branch(landed_branch);
                if landed_branch.is_some() {
                    files::fast_forward_trunk(&worktree.origin, Some(&worktree.branch), &busy);
                }
                let told = host.store().cleared(worktree, gone).unwrap_or_default();
                for told in told {
                    host.tell(Change::Shell(told));
                }
            }
            if !landed_made.is_empty() && host.store().is_settled_or_archived(&session).unwrap_or(false) {
                for (folder, name, landed_head, remote_gone) in &landed_made {
                    if host.live().contains_key(&session) {
                        return;
                    }
                    files::tidy_landed_branch(folder, name, landed_head.as_deref(), *remote_gone, &busy);
                }
            }
        })
        .await;

        if !sync_folders.is_empty() {
            tokio::spawn(async move {
                for folder in &sync_folders {
                    files::sync_trunk(folder, None, bg_host.busy_paths()).await;
                }
            });
        }
    }

    pub(super) fn archive_with(
        self: &Arc<Self>,
        session: &SessionId,
        archived: bool,
        on_archived: impl FnOnce(),
    ) -> Result<()> {
        // One that only waits to move no longer does, once it is archived.
        if self.store().is_moving(session)? {
            self.store().stays_here(session)?;
        }
        if archived {
            self.terminals.forget(session);
            self.results.close_doors(session);
            self.ci.forget(session);
        }
        let places = if archived { self.store().places(session).unwrap_or_default() } else { Vec::new() };
        if let Some(event) = self.store().archive(session, archived)? {
            self.tell(Change::Shell(event));
        }
        if archived {
            on_archived();
            let _ = self.stage.clear(session);
            self.clear_worktrees(session);
            let session_id = session.0.clone();
            let home = self.shared.home().to_path_buf();
            std::thread::spawn(move || {
                for place in places {
                    files::prune_turn_refs(&place.path, &session_id);
                    files::bundle::remove_sidecar_mirror(&home, &place.path);
                }
            });
        }
        Ok(())
    }

    pub(in crate::host) async fn clear_archived(self: &Arc<Self>, requested: Vec<SessionId>) -> Result<(usize, usize)> {
        let host = self.clone();
        let result = tokio::task::spawn_blocking(move || -> Result<crate::store::ClearArchivedResult> {
            let _wt_guard = host.worktrees.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let only: Option<std::collections::HashSet<SessionId>> =
                (!requested.is_empty()).then(|| requested.into_iter().collect());
            let mut skip: std::collections::HashSet<SessionId> = host.live().keys().cloned().collect();
            let candidates = host.store().archived_candidates(only.as_ref())?;
            let mut repo_refs: HashMap<PathBuf, files::RepoRefs> = HashMap::new();
            for candidate in candidates {
                if skip.contains(&candidate) {
                    continue;
                }
                let (wts, raw_places) = {
                    let store = host.store();
                    (
                        store.worktrees_left(&candidate).unwrap_or_default(),
                        store.made_places(&candidate).unwrap_or_default(),
                    )
                };
                let has_worktree_or_branch = wts.iter().any(|wt| wt.at.is_dir() || wt.made)
                    || raw_places.iter().any(|place| {
                        if !files::is_repository(&place.folder) {
                            return false;
                        }
                        let refs =
                            repo_refs.entry(place.folder.clone()).or_insert_with(|| files::RepoRefs::of(&place.folder));
                        place.branches.iter().any(|branch| refs.has_branch(branch))
                    });
                if has_worktree_or_branch {
                    skip.insert(candidate);
                }
            }
            host.store().clear_archived(only.as_ref(), &skip)
        })
        .await??;

        let cleared_archived = result.cleared_archived;
        let kept = result.kept;
        if result.cleared.is_empty() {
            return Ok((cleared_archived, kept));
        }
        for entry in &result.cleared {
            self.terminals.forget(&entry.id);
            self.results.close_doors(&entry.id);
            self.ci.forget(&entry.id);
            self.watches.stop_all(&entry.id);
            let _ = self.stage.clear(&entry.id);
        }
        for event in result.events {
            self.tell(Change::Shell(event));
        }
        let home = self.shared.home().to_path_buf();
        let cleared = result.cleared;
        std::thread::spawn(move || {
            for entry in cleared {
                for place in entry.places {
                    files::prune_turn_refs(&place, &entry.id.0);
                    files::bundle::remove_sidecar_mirror(&home, &place);
                }
                let _ = std::fs::remove_dir_all(home.join("handed").join(&entry.id.0));
                let _ = std::fs::remove_dir_all(home.join("received").join(&entry.id.0));
                let _ = std::fs::remove_dir_all(home.join("shown").join(&entry.id.0));
            }
        });
        Ok((cleared_archived, kept))
    }

    pub(in crate::host) fn pin(self: &Arc<Self>, session: &SessionId, pinned: bool) -> Result<()> {
        if let Some(event) = self.store().pin(session, pinned)? {
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    pub(in crate::host) fn set_draft(self: &Arc<Self>, session: &SessionId, text: &str, origin: &str) -> Result<()> {
        if let Some(event) = self.store().set_draft(session, text, origin)? {
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    pub(super) fn clear_draft(self: &Arc<Self>, session: &SessionId) -> Result<()> {
        if let Some(event) = self.store().set_draft(session, "", "")? {
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    /// Retries managed repository fetch & worktree preparation for a stopped session without
    /// duplicating turn 1's user message.
    pub(in crate::host) fn retry_prepare(self: &Arc<Self>, session: &SessionId) -> Result<()> {
        let pending = self
            .store()
            .pending_prepare(session)?
            .context("There is no pending repository preparation to retry for this session.")?;
        let spec =
            PrepareSpec { repos: pending.repos, branching: pending.branching, preferred_base: pending.preferred_base };
        let reopened = self.store().reopen_for_prepare(session, &spec.initial_busy())?;
        self.tell(Change::Shell(reopened));
        let turn = pending.turn.unwrap_or(1);
        let agent = self.setup.taking_for(session).map(|(name, _)| name).unwrap_or_default();
        let chosen = self.chosen(session, &agent)?;
        let ask = Ask::Turn {
            turn,
            of: None,
            text: pending.prompt,
            files: pending.files.into_iter().map(PathBuf::from).collect(),
            chosen,
            origin_plugin: None,
            origin_meta: None,
        };
        self.hand(session, turn, ask, Some(spec))
    }

    pub(in crate::host) async fn managed_project_status(&self, project: &ProjectId) -> Result<ManagedProjectStatus> {
        let found = self
            .store()
            .projects()?
            .into_iter()
            .find(|p| p.id == *project)
            .context("That project is not on this host.")?;
        if !found.managed {
            bail!("{} is not a managed repository.", found.name);
        }
        let path = PathBuf::from(&found.path);
        let (active, archived) = self.store().session_counts_for_path(&path)?;
        tokio::task::spawn_blocking(move || files::managed::inspect_managed_repo(&path, active, archived)).await?
    }

    pub(in crate::host) async fn remove_managed_project(&self, project: &ProjectId, force: bool) -> Result<()> {
        let found = self
            .store()
            .projects()?
            .into_iter()
            .find(|p| p.id == *project)
            .context("That project is not on this host.")?;
        if !found.managed {
            bail!("{} is not a managed repository. Remove user folders with projects.remove instead.", found.name);
        }
        let path = PathBuf::from(&found.path);
        let (active, archived) = self.store().session_counts_for_path(&path)?;
        if active > 0 {
            bail!(
                "Stop {} active {} in {} before removing its managed copy.",
                active,
                if active == 1 { "session" } else { "sessions" },
                found.name
            );
        }
        let status = {
            let path_bg = path.clone();
            tokio::task::spawn_blocking(move || files::managed::inspect_managed_repo(&path_bg, active, archived))
                .await??
        };
        if !force && status.has_unsaved_work() {
            bail!(
                "{} still has local work ({} worktrees, {} dirty, {} unpushed commits, {} stashes). Confirm force removal to delete it.",
                found.name,
                status.worktrees,
                status.dirty_worktrees,
                status.unpushed_commits,
                status.stashes
            );
        }
        let path_rm = path.clone();
        tokio::task::spawn_blocking(move || files::managed::remove_managed_repo(&path_rm)).await??;
        if let Some(removed) = self.store().remove_project(project)? {
            self.tell(Change::Shell(removed));
        }
        Ok(())
    }

    /// Refreshes repo-local credential helper paths on all managed clones at daemon startup.
    pub(super) fn refresh_managed_configs(&self) {
        let Ok(projects) = self.store().projects() else { return };
        let managed_paths: Vec<PathBuf> =
            projects.into_iter().filter(|p| p.managed).map(|p| PathBuf::from(p.path)).collect();
        if managed_paths.is_empty() {
            return;
        }
        let home = self.shared.home().to_path_buf();
        let exe = self.program();
        std::thread::spawn(move || {
            for repo_dir in managed_paths {
                let _ = files::managed::refresh_managed_config(&home, &repo_dir, exe.as_deref());
            }
        });
    }

    /// Clones pending managed repositories and makes linked worktrees for a session before its
    /// agent starts. Returns `None` when the session was stopped/archived or preparation failed.
    pub(super) async fn prepare_managed_and_worktrees(
        self: &Arc<Self>,
        session: &SessionId,
        spec: PrepareSpec,
    ) -> Option<Vec<PathBuf>> {
        let mut last_remote: Option<ForgeRemote> = spec.repos.first().cloned();
        let is_still_running =
            || self.store().summary(session).ok().flatten().is_some_and(|now| now.state == SessionState::Running);
        let record_interrupted = |remote: Option<&ForgeRemote>| {
            let failure = PrepareFailure {
                message: "Stopped while preparing the repository.".into(),
                kind: PrepareFailureKind::Interrupted,
                forge: remote.map(|r| r.kind),
                forge_host: remote.map(|r| r.host.clone()),
                retryable: true,
            };
            if let Ok(event) = self.store().set_prepare_failure(session, Some(&failure)) {
                self.tell(Change::Shell(event));
            }
        };
        for remote in &spec.repos {
            if !is_still_running() {
                record_interrupted(Some(remote));
                return None;
            }
            last_remote = Some(remote.clone());
            let (cancel_tx, cancel_rx) = oneshot::channel();
            self.preparing_cancels.lock().unwrap_or_else(|p| p.into_inner()).insert(session.clone(), cancel_tx);
            let host_cb = self.clone();
            let session_cb = session.clone();
            let cloned = files::managed::ensure_cloned(
                self.shared.home(),
                remote,
                &self.managed_locks,
                self.program().as_deref(),
                None,
                Some(cancel_rx),
                move |text| {
                    host_cb.busy(&session_cb, |busy| busy.tell(Some(text.clone())));
                    host_cb.tell(Change::Busy { session: session_cb.clone(), text: Some(text) });
                },
            )
            .await;
            self.preparing_cancels.lock().unwrap_or_else(|p| p.into_inner()).remove(session);
            let repo_dir = match cloned {
                Ok(dir) => dir,
                Err(files::managed::ManagedCloneError::Cancelled) => {
                    record_interrupted(Some(remote));
                    return None;
                }
                Err(err) => {
                    let failure = err.to_prepare_failure(remote);
                    if let Ok(event) = self.store().set_prepare_failure(session, Some(&failure)) {
                        self.tell(Change::Shell(event));
                    }
                    let _ = self.asking.end(session, SessionState::Stopped, err.message());
                    return None;
                }
            };
            let name = files::repo_display_name(remote);
            let branch = files::managed_default_branch(&repo_dir);
            let registered = {
                let mut store = self.store();
                store.add_managed_project(&name, &repo_dir, remote, branch)
            };
            match registered {
                Ok((project, proj_event)) => {
                    if let Some(event) = proj_event {
                        self.tell(Change::Shell(event));
                    }
                    if let Ok(event) = self.store().attach_materialized_project(session, &project) {
                        self.tell(Change::Shell(event));
                    }
                }
                Err(why) => {
                    let msg = format!("Could not register managed repository {}: {why:#}", remote.repo);
                    let failure = PrepareFailure {
                        message: msg.clone(),
                        kind: PrepareFailureKind::Other,
                        forge: Some(remote.kind),
                        forge_host: Some(remote.host.clone()),
                        retryable: true,
                    };
                    if let Ok(event) = self.store().set_prepare_failure(session, Some(&failure)) {
                        self.tell(Change::Shell(event));
                    }
                    let _ = self.asking.end(session, SessionState::Stopped, &msg);
                    return None;
                }
            }
        }

        if !is_still_running() {
            record_interrupted(last_remote.as_ref());
            return None;
        }
        self.busy(session, |busy| busy.tell(Some(PREPARING.into())));
        self.tell(Change::Busy { session: session.clone(), text: Some(PREPARING.into()) });

        let (host, apart) = (self.clone(), session.clone());
        let branching = spec.branching.clone();
        let preferred_base = spec.preferred_base.clone();
        let made = tokio::task::spawn_blocking(move || {
            host.work_apart_with_preferred(&apart, &branching, preferred_base.as_deref())
        })
        .await;
        let folders = match made {
            Ok(Ok(())) => self.folders(session),
            Ok(Err(why)) => Err(why),
            Err(why) => Err(anyhow::anyhow!("{why}")),
        };
        let folders = match folders {
            Ok(folders) => folders,
            Err(why) => {
                let msg = format!("Could not make its worktree: {why:#}");
                let failure = PrepareFailure {
                    message: msg.clone(),
                    kind: PrepareFailureKind::Other,
                    forge: last_remote.as_ref().map(|r| r.kind),
                    forge_host: last_remote.as_ref().map(|r| r.host.clone()),
                    retryable: true,
                };
                if let Ok(event) = self.store().set_prepare_failure(session, Some(&failure)) {
                    self.tell(Change::Shell(event));
                }
                let _ = self.asking.end(session, SessionState::Stopped, &msg);
                return None;
            }
        };
        let Some(summary) = self.store().summary(session).ok().flatten() else {
            record_interrupted(last_remote.as_ref());
            return None;
        };
        if summary.state != SessionState::Running {
            record_interrupted(last_remote.as_ref());
            return None;
        }
        let _ = self.store().clear_pending_prepare(session);
        if let Ok(event) = self.store().set_prepare_failure(session, None) {
            self.tell(Change::Shell(event));
        }
        Some(folders)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::{repository, run};

    #[tokio::test]
    async fn no_folder_is_taken_for_idle_while_the_busy_ones_cannot_be_told() {
        let (home, repo) = repository("busy-unknown");
        let terminals = Arc::new(crate::machine::terminals::Terminals::default());
        let pace = std::time::Duration::ZERO;
        let host = crate::host::Host::open(&home, pace, None, vec![], vec![], None, terminals).unwrap();
        let worktree = Worktree::of(&home, "w9", "repo", repo.clone());
        worktree.make().unwrap();
        let head = run(&repo, &["rev-parse", "w9"]);
        let tidy = || files::tidy_landed_branch(&repo, "w9", Some(&head), false, &host.sessions.busy_paths());

        let beside = rusqlite::Connection::open(home.join("state.sqlite")).unwrap();
        beside.execute_batch("ALTER TABLE session_projects RENAME TO out_of_reach").unwrap();
        assert!(!tidy());
        assert!(worktree.at.is_dir(), "a session may be working in it");
        beside.execute_batch("ALTER TABLE out_of_reach RENAME TO session_projects").unwrap();
        assert!(tidy());
        assert!(!worktree.at.is_dir());
        drop(host);
        let _ = std::fs::remove_dir_all(home);
    }
}
