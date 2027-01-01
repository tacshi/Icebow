//! The branches the projects' repositories and the sessions' worktrees have checked out, looked at
//! every few seconds and kept in the store, which tells every device again when one is switched or
//! renamed, by the person in a terminal or by an agent.

use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};

use crate::files::{self, forge::ForgeRegistry};
use crate::host::shared::{Change, Shared};

const EVERY_ACTIVE: Duration = Duration::from_secs(2);
const EVERY_IDLE: Duration = Duration::from_secs(5);
/// How long after the settings change the folders are looked at again: a code host may have been
/// connected, and several changes (pairing, Rex, Tailscale) often come at once.
const SETTINGS_DEBOUNCE: Duration = Duration::from_secs(3);

/// Waits until the next branch/worktree poll, coalescing `Change::Settings` bursts without
/// letting continuous settings events starve the regular check. Says whether there is one: not once
/// the channel closes.
async fn wait_next_tick(heard: &mut tokio::sync::broadcast::Receiver<Change>, delay: Duration) -> bool {
    let mut deadline = tokio::time::Instant::now() + delay;
    let mut settings_dirty = false;
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(deadline) => return true,
            res = heard.recv() => match res {
                Ok(Change::Settings) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    if !settings_dirty {
                        settings_dirty = true;
                        deadline = deadline.min(tokio::time::Instant::now() + SETTINGS_DEBOUNCE);
                    }
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return false,
            }
        }
    }
}

pub(in crate::host) fn watch(shared: &Arc<Shared>, forge: Arc<ForgeRegistry>) {
    let mut heard = shared.listen();
    let shared = Arc::downgrade(shared);
    tokio::spawn(async move {
        loop {
            let Some(now) = shared.upgrade() else { return };
            let forge = forge.clone();
            let changed = tokio::task::spawn_blocking(move || {
                let switched = look(&now, &forge);
                follow_worktrees(&now) || switched
            });
            let delay = if changed.await.unwrap_or(false) { EVERY_ACTIVE } else { EVERY_IDLE };
            if !wait_next_tick(&mut heard, delay).await {
                return;
            }
        }
    });
}

/// What each project's repository has checked out, and which code host it is pushed to.
fn look(shared: &Shared, forge: &ForgeRegistry) -> bool {
    let Ok(projects) = shared.store().projects() else { return false };
    let seen: HashMap<_, _> = projects
        .into_iter()
        .filter(|project| project.repository || files::is_repository(Path::new(&project.path)))
        .map(|project| {
            let path = Path::new(&project.path);
            let branch = files::checked_out(path);
            let seen = match files::origin_as_kept(path).map(|origin| forge.parse_remote_url(&origin?)) {
                Ok(Some(remote)) => crate::store::Repository {
                    branch,
                    slug: Some(remote.repo),
                    forge: Some(remote.kind),
                    forge_host: Some(remote.host),
                },
                Ok(None) => crate::store::Repository { branch, ..Default::default() },
                // It stays on the code host it was last seen on until that can be told again.
                Err(_) => crate::store::Repository {
                    branch,
                    slug: project.forge_repo,
                    forge: project.forge,
                    forge_host: project.forge_host,
                },
            };
            (project.path, seen)
        })
        .collect();
    match shared.store().branches_seen(seen) {
        Ok(Some(event)) => {
            shared.tell(Change::Shell(event));
            true
        }
        Ok(None) => false,
        Err(why) => {
            crate::host_log!("a branch was switched, and the projects were not told again: {why:#}");
            false
        }
    }
}

/// A worktree keeps the branch it is on now, so its session shows it and is tidied up by that name.
/// One on no branch, or gone, keeps the name it had.
fn follow_worktrees(shared: &Shared) -> bool {
    let Ok(kept) = shared.store().worktree_branches() else { return false };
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
        return false;
    }
    match shared.store().worktree_branches_switched(&switched) {
        Ok(told) => {
            let any = !told.is_empty();
            told.into_iter().for_each(|event| shared.tell(Change::Shell(event)));
            any
        }
        Err(why) => {
            crate::host_log!("a worktree's branch was switched, and its sessions were not told: {why:#}");
            false
        }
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

    #[test]
    fn a_remote_that_moved_is_seen_at_the_next_look_from_a_folder_within_the_repository_too() {
        let root = std::env::temp_dir().join(format!("icebow-branches-moved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (repo, home) = (root.join("repo"), root.join("home"));
        let within = repo.join("packages/app");
        std::fs::create_dir_all(&within).unwrap();
        git(&repo, &["init", "-b", "main"]);
        let forge = ForgeRegistry::open(&home);
        assert_eq!(forge.detect_remote(&within), None);
        git(&repo, &["remote", "add", "origin", "gh:tacshi/Icebow.git"]);
        git(&repo, &["config", "url.git@github.com:.insteadOf", "gh:"]);
        for folder in [&repo, &within] {
            let remote = forge.detect_remote(folder).unwrap();
            assert_eq!((remote.kind, remote.repo.as_str()), (ForgeKind::GitHub, "tacshi/Icebow"));
        }
        git(&repo, &["config", "url.git@gitlab.com:.insteadOf", "gh:"]);
        git(&repo, &["config", "--unset", "url.git@github.com:.insteadOf"]);
        for folder in [&repo, &within] {
            assert_eq!(forge.detect_remote(folder).unwrap().kind, ForgeKind::GitLab);
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_remote_that_is_gone_or_of_no_code_host_is_forgotten_and_one_that_cannot_be_read_is_not() {
        let root = std::env::temp_dir().join(format!("icebow-branches-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (repo, home) = (root.join("repo"), root.join("home"));
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["remote", "add", "origin", "git@gitlab.com:tacshi/icebow.git"]);
        let forge = ForgeRegistry::open(&home);
        let folder =
            Folder { path: repo.clone(), repository: true, branch: None, slug: None, forge: None, forge_host: None };
        Shared::open(&home).unwrap().store().add_project("Icebow", &folder).unwrap();
        // Each time as the host starts anew, and then once more as it goes on.
        let seen = || {
            let shared = Shared::open(&home).unwrap();
            look(&shared, &forge);
            let of = |shared: &Shared| {
                let project = shared.store().projects().unwrap().remove(0);
                assert_eq!(project.github, project.github_repo.is_some());
                (project.forge, project.forge_host, project.forge_repo)
            };
            let found = of(&shared);
            look(&shared, &forge);
            assert_eq!(of(&shared), found);
            drop(shared);
            assert_eq!(of(&Shared::open(&home).unwrap()), found, "it is kept so");
            found
        };
        let gitlab = (Some(ForgeKind::GitLab), Some("gitlab.com".to_owned()), Some("tacshi/icebow".to_owned()));
        assert_eq!(seen(), gitlab);
        let config = repo.join(".git/config");
        let kept = std::fs::read_to_string(&config).unwrap();
        std::fs::write(&config, format!("{kept}[broken\n")).unwrap();
        assert_eq!(seen(), gitlab, "nobody can tell where it is now");
        std::fs::write(&config, &kept).unwrap();
        git(&repo, &["remote", "set-url", "origin", "https://git.example.com/tacshi/icebow.git"]);
        assert_eq!(seen(), (None, None, None), "it is on no code host");
        git(&repo, &["remote", "set-url", "origin", "git@gitlab.com:tacshi/icebow.git"]);
        assert_eq!(seen(), gitlab);
        git(&repo, &["remote", "remove", "origin"]);
        assert_eq!(seen(), (None, None, None), "it has no remote");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(start_paused = true)]
    async fn continuous_settings_events_do_not_starve_branch_checks() {
        let (tx, mut rx) = tokio::sync::broadcast::channel(32);
        let ticks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ticks_task = ticks.clone();

        let watcher = tokio::spawn(async move {
            while wait_next_tick(&mut rx, EVERY_IDLE).await {
                ticks_task.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });

        // Yield so the watcher enters `wait_next_tick` before events start arriving.
        tokio::task::yield_now().await;

        // Send `Change::Settings` every 1s for 10s (< SETTINGS_DEBOUNCE of 3s).
        for _ in 0..10 {
            let _ = tx.send(Change::Settings);
            tokio::time::advance(Duration::from_secs(1)).await;
            tokio::task::yield_now().await;
        }

        drop(tx);
        watcher.await.unwrap();

        let seen_ticks = ticks.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            seen_ticks >= 2,
            "1 Hz Change::Settings over 10s must not starve branch ticks (got {seen_ticks} ticks)"
        );
        assert!(
            seen_ticks <= 4,
            "SETTINGS_DEBOUNCE should coalesce 10 settings events into at most 4 ticks (got {seen_ticks})"
        );
    }
}
