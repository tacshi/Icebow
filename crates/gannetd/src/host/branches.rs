//! The branches the projects' repositories have checked out, looked at every few seconds and kept
//! in the store, which tells every device the projects again when one is switched, by the person
//! in a terminal or by an agent.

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
        (project.path, branch)
    };
    let seen: HashMap<String, Option<String>> = repositories.map(on_branch).collect();
    match shared.store().branches_seen(seen) {
        Ok(Some(event)) => shared.tell(Change::Shell(event)),
        Ok(None) => {}
        Err(why) => eprintln!("gannetd: a branch was switched, and the projects were not told again: {why:#}"),
    }
}
