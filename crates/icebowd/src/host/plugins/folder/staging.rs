//! Where a plugin is put together before it takes its place. It is not done in `plugins/`: whatever
//! lies there is installed, and nobody has agreed yet to what is still being put together.

use std::{
    ops::Deref,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result};
use icebow_proto::valid_plugin_id;

/// Beside `plugins/`, so that a plugin moves from one to the other without being copied.
const STAGING: &str = "plugin-staging";
/// What a plugin is called while another takes its place, before its id.
const REPLACED: &str = "replaced-";

static SEQ: AtomicU64 = AtomicU64::new(1);

/// A folder of its own to put a plugin together in, gone once this is dropped.
pub(in crate::host::plugins) struct Staged(PathBuf);

impl Staged {
    pub(in crate::host::plugins) fn new(plugins_root: &Path) -> Result<Self> {
        let folder = unused(plugins_root, "new-");
        std::fs::create_dir_all(&folder).with_context(|| format!("could not create {}", folder.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700));
        }
        Ok(Self(folder))
    }
}

impl Deref for Staged {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn unused(plugins_root: &Path, what: &str) -> PathBuf {
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    plugins_root.with_file_name(STAGING).join(format!("{what}{}-{seq}", std::process::id()))
}

/// Where the plugin `id` waits while another takes its place. [`recover`] puts it back if the host
/// stops before one has.
pub(in crate::host::plugins) fn aside(plugins_root: &Path, id: &str) -> Result<PathBuf> {
    let place = unused(plugins_root, &format!("{REPLACED}{id}-"));
    std::fs::create_dir_all(plugins_root.with_file_name(STAGING))?;
    let _ = std::fs::remove_dir_all(&place);
    Ok(place)
}

/// Clears what an earlier run of the host left half done, once every plugin it had moved aside is
/// back in its place.
pub(in crate::host::plugins) fn recover(plugins_root: &Path, was_installed: impl Fn(&str) -> bool) {
    let Ok(left) = std::fs::read_dir(plugins_root.with_file_name(STAGING)) else { return };
    for left in left.flatten().map(|entry| entry.path()) {
        let name = left.file_name().unwrap_or_default().to_string_lossy();
        let id = name.strip_prefix(REPLACED).and_then(|rest| rest.rsplitn(3, '-').nth(2));
        let id = id.filter(|id| valid_plugin_id(id) && was_installed(id));
        if let Some(place) = id.map(|id| plugins_root.join(id)).filter(|place| !place.exists()) {
            match std::fs::create_dir_all(plugins_root).and_then(|()| std::fs::rename(&left, &place)) {
                Ok(()) => crate::host_log!("put plugin {} back, which was being replaced", place.display()),
                Err(why) => crate::host_log!("could not put {} back: {why}", left.display()),
            }
            continue;
        }
        let _ = std::fs::remove_dir_all(&left);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        path::{Path, PathBuf},
        sync::Arc,
    };

    use crate::host::plugins::{
        manifest::{MANIFEST_FILE, PluginsState},
        tests::{FakeBridge, open_manager},
    };

    fn plugin(folder: &Path, id: &str) {
        std::fs::create_dir_all(folder).unwrap();
        let manifest = format!(r#"{{ "id": "{id}", "name": "{id}", "tier": "declarative" }}"#);
        std::fs::write(folder.join(MANIFEST_FILE), manifest).unwrap();
    }

    fn fresh(name: &str) -> PathBuf {
        let tmp = std::env::temp_dir().join(format!("icebow-plugin-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        tmp
    }

    #[tokio::test]
    async fn what_was_still_being_put_together_when_the_host_stopped_does_not_run() {
        let tmp = fresh("staged");
        let home = tmp.join("home");
        plugin(&home.join("plugins/.proposal-ghost-1-1"), "ghost");
        plugin(&home.join("plugin-staging/proposal-1-1"), "ghost");
        let (mgr, _) = open_manager(&tmp, Arc::new(FakeBridge::default()));
        assert!(mgr.list().iter().all(|one| one.id != "ghost"));
        assert!(!home.join("plugin-staging/proposal-1-1").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn a_plugin_moved_aside_when_the_host_stopped_is_put_back() {
        let tmp = fresh("aside");
        let home = tmp.join("home");
        plugin(&home.join("plugin-staging/replaced-my-demo-1-1"), "my-demo");
        plugin(&home.join("plugin-staging/replaced-other-1-2"), "other");
        plugin(&home.join("plugins/other"), "other");
        // Neither was ever installed here.
        plugin(&home.join("plugin-staging/replaced-stranger-1-3"), "stranger");
        plugin(&home.join("plugin-staging/replaced-No Name-1-4"), "no-name");
        let mut state = PluginsState::default();
        for id in ["my-demo", "other", "No Name"] {
            state.set_enabled(id, true);
        }
        state.save(&home.join("plugins")).unwrap();
        let (mgr, _) = open_manager(&tmp, Arc::new(FakeBridge::default()));
        let listed: Vec<String> = mgr.list().into_iter().map(|one| one.id).collect();
        assert!(listed.contains(&"my-demo".to_owned()) && listed.contains(&"other".to_owned()), "{listed:?}");
        assert!(!home.join("plugins/stranger").exists() && !home.join("plugins/No Name").exists());
        assert_eq!(std::fs::read_dir(home.join("plugin-staging")).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn a_plugin_moved_aside_is_put_back_though_nobody_can_say_that_it_was_installed() {
        let tmp = fresh("aside-unread");
        let home = tmp.join("home");
        plugin(&home.join("plugin-staging/replaced-my-demo-1-1"), "my-demo");
        std::fs::create_dir_all(home.join("plugins")).unwrap();
        std::fs::write(home.join("plugins/state.json"), "{").unwrap();
        let (mgr, _) = open_manager(&tmp, Arc::new(FakeBridge::default()));
        assert!(mgr.list().into_iter().any(|one| one.id == "my-demo" && !one.enabled));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn plugins_stay_off_when_what_says_so_cannot_be_read() {
        let tmp = fresh("unread");
        let source = tmp.join("source");
        plugin(&source, "quiet");
        let (mgr, shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
        mgr.add_from_dir(&source).await.unwrap();
        mgr.set_enabled("quiet", false).await.unwrap();
        drop((mgr, shared));

        let state = tmp.join("home/plugins/state.json");
        let kept = std::fs::read(&state).unwrap();
        std::fs::write(&state, &kept[..kept.len() / 2]).unwrap();
        let (mgr, _shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
        let quiet = mgr.list().into_iter().find(|one| one.id == "quiet").unwrap();
        assert!(!quiet.enabled);
        let aside = std::fs::read(tmp.join("home/plugins/state.json.unreadable")).unwrap();
        assert_eq!(aside, kept[..kept.len() / 2]);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
