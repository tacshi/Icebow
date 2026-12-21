//! Worktrees, branches, tidying and archiving: making a session's own branch and folder, sweeping
//! settled sessions' worktrees and merged branches, and archiving or pinning sessions.

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use anyhow::{Context, Result, bail};
use icebow_proto::{Base, Branches, Branching, ProjectId, SessionId, SessionState};

use super::Sessions;
use crate::{
    files::{self, Worktree, forge::ForgeProvider},
    host::shared::Change,
};

impl Sessions {
    pub(in crate::host) fn busy_paths(&self) -> Vec<PathBuf> {
        self.store().active_folders().unwrap_or_default()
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
        let _guard = self.worktrees.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let places = self.store().places(session)?;
        let mut moment = None;
        for (at, place) in places.into_iter().filter(|place| files::is_repository(&place.path)).enumerate() {
            let home = self.shared.home();
            let (worktree, named) = match branching {
                Branching::New { from } => {
                    if !files::has_commits(&place.path) {
                        continue;
                    }
                    let wt = Worktree::of(home, &session.0, &place.name, place.path);
                    let named = wt.make_from_preferred_or(*from, preferred_base);
                    (wt, named)
                }
                Branching::Existing { branch } if at == 0 => {
                    let wt = Worktree::on(home, &session.0, &place.name, place.path, branch.clone());
                    let named = wt.make_from(Base::Current);
                    (wt, named)
                }
                Branching::PullRequest { number, branch, fork } if at == 0 => {
                    let wt =
                        Worktree::for_pr(home, &session.0, &place.name, place.path, *number, branch.clone(), *fork);
                    let named = wt.make_for_pr(*number, *fork).map(|()| None);
                    (wt, named)
                }
                Branching::Existing { .. } | Branching::PullRequest { .. } | Branching::Here => continue,
            };
            let named = match named {
                Ok(named) => named,
                Err(why) => {
                    let detail = format!("{why:#}");
                    self.asking.end(session, SessionState::Stopped, &detail)?;
                    bail!("{detail}");
                }
            };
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
            if needed.is_empty() {
                return;
            }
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
            if let Some(branch) = worktree.landed_branch(&merged_shas, active_forge).await {
                if let Some(forge) = active_forge {
                    let _ = forge.delete_merged_ref(&worktree.origin, &branch.name).await;
                }
                if !sync_folders.contains(&worktree.origin) {
                    sync_folders.push(worktree.origin.clone());
                }
                head_landed.insert(worktree.at.clone());
                landed.insert(worktree.at.clone(), branch);
            } else if worktree.head_landed(&merged_shas, active_forge).await {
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
        for wt in &left {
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
            let current = host.store().worktrees_left(&session).unwrap_or_default();
            for worktree in &current {
                if host.live().contains_key(&session) {
                    return;
                }
                if teardown_blocked.contains(&worktree.at) {
                    continue;
                }
                let landed_branch = landed.get(&worktree.at);
                let is_landed = landed_branch.is_some() || head_landed.contains(&worktree.at);
                if !worktree.remove_settled(is_landed) {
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
}
