//! The branches the projects' repositories and the sessions' worktrees have checked out, looked at
//! every few seconds and kept in the store, which tells every device again when one is switched or
//! renamed, by the person in a terminal or by an agent.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};

use icebow_proto::ForgeRemote;

use crate::files::{self, forge::ForgeRegistry};
use crate::host::shared::{Change, Shared};

const EVERY_ACTIVE: Duration = Duration::from_secs(2);
const EVERY_IDLE: Duration = Duration::from_secs(5);
/// Coalesce bursts of `Change::Settings` (pairing, Rex, Tailscale) before clearing remote cache.
const SETTINGS_DEBOUNCE: Duration = Duration::from_secs(3);

#[derive(Default)]
struct RemoteCache(HashMap<PathBuf, (SystemTime, Option<SystemTime>, Option<ForgeRemote>)>);

impl RemoteCache {
    fn detect_with(
        &mut self,
        path: &Path,
        global_mtime: Option<SystemTime>,
        probe: impl FnOnce(&Path) -> Option<ForgeRemote>,
    ) -> Option<ForgeRemote> {
        // Only cache when `.git/config` exists at `path` (projects in a subfolder of a repo have no
        // direct `.git` file/dir here, so caching `None` would pin a stale result).
        let Some(config_mtime) = files::git_config_path(path).and_then(|p| std::fs::metadata(p).ok()?.modified().ok())
        else {
            self.0.remove(path);
            return probe(path);
        };
        if let Some((seen_mtime, seen_global, cached)) = self.0.get(path)
            && *seen_mtime == config_mtime
            && *seen_global == global_mtime
        {
            return cached.clone();
        }
        let detected = probe(path);
        self.0.insert(path.to_path_buf(), (config_mtime, global_mtime, detected.clone()));
        detected
    }

    fn detect(&mut self, path: &Path, forge: &ForgeRegistry, global_mtime: Option<SystemTime>) -> Option<ForgeRemote> {
        self.detect_with(path, global_mtime, |p| forge.detect_remote(p))
    }

    fn clear(&mut self) {
        self.0.clear();
    }

    fn retain_paths(&mut self, paths: &[PathBuf]) {
        self.0.retain(|k, _| paths.iter().any(|p| p == k));
    }
}

/// Waits until the next branch/worktree poll, coalescing `Change::Settings` bursts without
/// letting continuous settings events starve the regular check. Returns `None` when the channel
/// closes, or `Some(settings_dirty)` when it is time to run the next poll.
async fn wait_next_tick(heard: &mut tokio::sync::broadcast::Receiver<Change>, delay: Duration) -> Option<bool> {
    let mut deadline = tokio::time::Instant::now() + delay;
    let mut settings_dirty = false;
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(deadline) => return Some(settings_dirty),
            res = heard.recv() => match res {
                Ok(Change::Settings) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    if !settings_dirty {
                        settings_dirty = true;
                        deadline = deadline.min(tokio::time::Instant::now() + SETTINGS_DEBOUNCE);
                    }
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    }
}

pub(in crate::host) fn watch(shared: &Arc<Shared>, forge: Arc<ForgeRegistry>) {
    let mut heard = shared.listen();
    let shared = Arc::downgrade(shared);
    tokio::spawn(async move {
        let mut cache = RemoteCache::default();
        loop {
            let Some(now) = shared.upgrade() else { return };
            let forge = forge.clone();
            let (next_cache, changed) = tokio::task::spawn_blocking(move || {
                let c1 = look_cached(&now, &forge, &mut cache);
                let c2 = follow_worktrees(&now);
                (cache, c1 || c2)
            })
            .await
            .unwrap_or_else(|_| (RemoteCache::default(), false));
            cache = next_cache;
            let delay = if changed { EVERY_ACTIVE } else { EVERY_IDLE };
            match wait_next_tick(&mut heard, delay).await {
                Some(true) => cache.clear(),
                Some(false) => {}
                None => return,
            }
        }
    });
}

#[cfg(test)]
fn look(shared: &Shared, forge: &ForgeRegistry) {
    let mut cache = RemoteCache::default();
    look_cached(shared, forge, &mut cache);
}

fn look_cached(shared: &Shared, forge: &ForgeRegistry, cache: &mut RemoteCache) -> bool {
    let Ok(projects) = shared.store().projects() else { return false };
    let repositories: Vec<_> = projects
        .into_iter()
        .filter(|project| project.repository || files::is_repository(Path::new(&project.path)))
        .collect();
    let keep: Vec<PathBuf> = repositories.iter().map(|p| PathBuf::from(&p.path)).collect();
    cache.retain_paths(&keep);
    let global_mtime = files::global_git_config_mtime();
    let seen: HashMap<_, _> = repositories
        .into_iter()
        .map(|project| {
            let path = Path::new(&project.path);
            let branch = files::checked_out(path);
            let remote = cache.detect(path, forge, global_mtime);
            let slug = remote.as_ref().map(|r| r.repo.clone());
            let forge = remote.as_ref().map(|r| r.kind);
            let forge_host = remote.map(|r| r.host);
            (project.path, crate::store::Repository { branch, slug, forge, forge_host })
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
    fn remote_cache_skips_missing_git_config_and_invalidates_on_settings_or_global_config_change() {
        let root = std::env::temp_dir().join(format!(
            "icebow-remote-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let repo = root.join("repo");
        let subfolder = repo.join("packages/app");
        std::fs::create_dir_all(&subfolder).unwrap();
        git(&repo, &["init", "-b", "main"]);
        let gh = ForgeRemote { kind: ForgeKind::GitHub, host: "github.com".into(), repo: "tacshi/Icebow".into() };
        let gl = ForgeRemote { kind: ForgeKind::GitLab, host: "git.corp.local".into(), repo: "team/app".into() };

        let mut cache = RemoteCache::default();
        let mut calls = 0usize;
        let t1 = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let t2 = SystemTime::UNIX_EPOCH + Duration::from_secs(200);

        // Cache hit for repo root when mtimes are unchanged.
        let r1 = cache.detect_with(&repo, Some(t1), |_| {
            calls += 1;
            Some(gh.clone())
        });
        assert_eq!(r1, Some(gh.clone()));
        assert_eq!(calls, 1);
        let r2 = cache.detect_with(&repo, Some(t1), |_| {
            calls += 1;
            Some(gl.clone())
        });
        assert_eq!(r2, Some(gh.clone()));
        assert_eq!(calls, 1, "unchanged config mtimes must hit cache");

        // Changing global git config mtime invalidates cached entry (e.g., new `insteadOf` rule).
        let r3 = cache.detect_with(&repo, Some(t2), |_| {
            calls += 1;
            Some(gl.clone())
        });
        assert_eq!(r3, Some(gl.clone()));
        assert_eq!(calls, 2, "global git config change must re-probe");

        // Clearing cache (as on `Change::Settings` when a self-hosted/plugin forge is connected) re-probes.
        cache.clear();
        let r4 = cache.detect_with(&repo, Some(t2), |_| {
            calls += 1;
            Some(gh.clone())
        });
        assert_eq!(r4, Some(gh.clone()));
        assert_eq!(calls, 3, "cache.clear() must force re-probe");

        // Subfolder without direct `.git/config` must NEVER be pinned in the cache.
        let mut sub_calls = 0usize;
        let _ = cache.detect_with(&subfolder, Some(t2), |_| {
            sub_calls += 1;
            None
        });
        let s2 = cache.detect_with(&subfolder, Some(t2), |_| {
            sub_calls += 1;
            Some(gl.clone())
        });
        assert_eq!(sub_calls, 2, "subfolder with no `.git/config` must not cache None permanently");
        assert_eq!(s2, Some(gl));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(start_paused = true)]
    async fn continuous_settings_events_do_not_starve_branch_checks() {
        let (tx, mut rx) = tokio::sync::broadcast::channel(32);
        let ticks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let clears = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ticks_task = ticks.clone();
        let clears_task = clears.clone();

        let watcher = tokio::spawn(async move {
            while let Some(dirty) = wait_next_tick(&mut rx, EVERY_IDLE).await {
                ticks_task.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if dirty {
                    clears_task.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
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
        let seen_clears = clears.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            seen_ticks >= 2,
            "1 Hz Change::Settings over 10s must not starve branch ticks (got {seen_ticks} ticks)"
        );
        assert_eq!(seen_clears, seen_ticks, "each coalesced tick should mark the remote cache dirty");
        assert!(
            seen_ticks <= 4,
            "SETTINGS_DEBOUNCE should coalesce 10 settings events into at most 4 ticks (got {seen_ticks})"
        );
    }
}
