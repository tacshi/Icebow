//! The branches the projects' repositories and the sessions' worktrees have checked out, looked at
//! every few seconds and kept in the store, which tells every device again when one is switched or
//! renamed, by the person in a terminal or by an agent.

use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};

use crate::files::{self, forge::ForgeRegistry};
use crate::host::shared::{Change, Shared};

const EVERY: Duration = Duration::from_secs(2);

pub(in crate::host) fn watch(shared: &Arc<Shared>, forge: Arc<ForgeRegistry>) {
    let shared = Arc::downgrade(shared);
    tokio::spawn(async move {
        loop {
            let Some(now) = shared.upgrade() else { return };
            let forge = forge.clone();
            let _ = tokio::task::spawn_blocking(move || {
                look(&now, &forge);
                follow_worktrees(&now);
            })
            .await;
            tokio::time::sleep(EVERY).await;
        }
    });
}

fn look(shared: &Shared, forge: &ForgeRegistry) {
    let Ok(projects) = shared.store().projects() else { return };
    let repositories = projects.into_iter().filter(|project| project.repository);
    let on_branch = |project: icebow_proto::Project| {
        let path = Path::new(&project.path);
        let branch = files::checked_out(path);
        let remote = forge.detect_remote(path);
        let slug = remote.as_ref().map(|r| r.repo.clone());
        let forge = remote.as_ref().map(|r| r.kind);
        let forge_host = remote.map(|r| r.host);
        (project.path, crate::store::Repository { branch, slug, forge, forge_host })
    };
    let seen: HashMap<_, _> = repositories.map(on_branch).collect();
    match shared.store().branches_seen(seen) {
        Ok(Some(event)) => shared.tell(Change::Shell(event)),
        Ok(None) => {}
        Err(why) => crate::host_log!("a branch was switched, and the projects were not told again: {why:#}"),
    }
}

/// A worktree keeps the branch it is on now, so its session shows it and is tidied up by that name.
/// One on no branch, or gone, keeps the name it had.
fn follow_worktrees(shared: &Shared) {
    let Ok(kept) = shared.store().worktree_branches() else { return };
    let now = |(session, created_ms, path, branch): (icebow_proto::SessionId, u64, String, String)| {
        let wt = Path::new(&path);
        let now = files::on_branch(wt)?;
        if now == branch {
            return None;
        }
        let keep_made = if files::is_trunk(wt, &now) {
            None
        } else {
            Some(now == session.0 || files::branch_created_since(wt, &now, &session.0, created_ms))
        };
        Some((session, path, now, keep_made))
    };
    let switched: Vec<_> = kept.into_iter().filter_map(now).collect();
    if switched.is_empty() {
        return;
    }
    match shared.store().worktree_branches_switched(&switched) {
        Ok(told) => told.into_iter().for_each(|event| shared.tell(Change::Shell(event))),
        Err(why) => crate::host_log!("a worktree's branch was switched, and its sessions were not told: {why:#}"),
    }
}
