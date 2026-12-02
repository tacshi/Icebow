//! The branches the projects' repositories and the sessions' worktrees have checked out, looked at
//! every few seconds and kept in the store, which tells every device again when one is switched or
//! renamed, by the person in a terminal or by an agent.

use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};

use super::shared::{Change, Shared};
use crate::files;

const EVERY: Duration = Duration::from_secs(2);

pub(super) fn watch(shared: &Arc<Shared>) {
    let shared = Arc::downgrade(shared);
    tokio::spawn(async move {
        loop {
            let Some(shared) = shared.upgrade() else { return };
            look(&shared);
            follow_worktrees(&shared);
            drop(shared);
            tokio::time::sleep(EVERY).await;
        }
    });
}

fn look(shared: &Shared) {
    let Ok(projects) = shared.store().projects() else { return };
    let repositories = projects.into_iter().filter(|project| project.repository);
    let on_branch = |project: gannet_proto::Project| {
        let branch = files::checked_out(Path::new(&project.path));
        let slug = files::repo_slug(Path::new(&project.path));
        (project.path, crate::store::Repository { branch, slug })
    };
    let seen: HashMap<_, _> = repositories.map(on_branch).collect();
    match shared.store().branches_seen(seen) {
        Ok(Some(event)) => shared.tell(Change::Shell(event)),
        Ok(None) => {}
        Err(why) => eprintln!("gannetd: a branch was switched, and the projects were not told again: {why:#}"),
    }
}

/// A worktree keeps the branch it is on now, so its session shows it and is tidied up by that name.
/// One on no branch, or gone, keeps the name it had.
fn follow_worktrees(shared: &Shared) {
    let Ok(kept) = shared.store().worktree_branches() else { return };
    let now = |(path, branch): (String, String)| {
        let now = files::on_branch(Path::new(&path))?;
        (now != branch).then_some((path, now))
    };
    let switched: Vec<(String, String)> = kept.into_iter().filter_map(now).collect();
    if switched.is_empty() {
        return;
    }
    match shared.store().worktree_branches_switched(&switched) {
        Ok(told) => told.into_iter().for_each(|event| shared.tell(Change::Shell(event))),
        Err(why) => eprintln!("gannetd: a worktree's branch was switched, and its sessions were not told: {why:#}"),
    }
}
