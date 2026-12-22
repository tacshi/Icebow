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
    let repositories =
        projects.into_iter().filter(|project| project.repository || files::is_repository(Path::new(&project.path)));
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

#[cfg(test)]
mod tests {
    use std::process::Command;

    use icebow_proto::ForgeKind;

    use super::*;
    use crate::projects::Folder;

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git").args(args).current_dir(dir).output().expect("run git");
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn look_promotes_non_repository_project_after_git_init_and_remote_added() {
        let root = std::env::temp_dir().join(format!(
            "icebow-branches-promote-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let home = root.join("home");
        let project_dir = root.join("GPTVoice");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&project_dir).unwrap();

        let shared = Shared::open(&home).unwrap();
        let forge = ForgeRegistry::open(&home);
        let folder = Folder {
            path: project_dir.clone(),
            repository: false,
            branch: None,
            slug: None,
            forge: None,
            forge_host: None,
        };
        shared.store().add_project("GPTVoice", &folder).unwrap();

        // While it is not a git repo, look() leaves it alone.
        look(&shared, &forge);
        let before = &shared.store().projects().unwrap()[0];
        assert!(!before.repository);
        assert!(!before.github);
        assert_eq!(before.github_repo, None);

        // Initialize git and add a GitHub remote after the project was already registered.
        git(&project_dir, &["init", "-b", "main"]);
        git(&project_dir, &["remote", "add", "origin", "git@github.com:tacshi/GPTVoice.git"]);

        look(&shared, &forge);
        let after = &shared.store().projects().unwrap()[0];
        assert!(after.repository);
        assert_eq!(after.branch.as_deref(), Some("main"));
        assert!(after.github);
        assert_eq!(after.github_repo.as_deref(), Some("tacshi/GPTVoice"));
        assert_eq!(after.forge, Some(ForgeKind::GitHub));
        assert_eq!(after.forge_host.as_deref(), Some("github.com"));
        assert_eq!(after.forge_repo.as_deref(), Some("tacshi/GPTVoice"));

        // Reopening storage confirms the promoted metadata is persisted on disk.
        drop(shared);
        let reopened = Shared::open(&home).unwrap();
        let persisted = &reopened.store().projects().unwrap()[0];
        assert!(persisted.repository);
        assert!(persisted.github);
        assert_eq!(persisted.github_repo.as_deref(), Some("tacshi/GPTVoice"));
        assert_eq!(persisted.forge, Some(ForgeKind::GitHub));
        assert_eq!(persisted.forge_host.as_deref(), Some("github.com"));
        assert_eq!(persisted.forge_repo.as_deref(), Some("tacshi/GPTVoice"));

        drop(reopened);
        let _ = std::fs::remove_dir_all(&root);
    }
}
