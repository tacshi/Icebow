//! The logos the projects' folders give them, looked for again now and then and kept in the store,
//! which tells every device again when one is added, changed or gone.

use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};

use super::Sessions;
use crate::{files::Logos, host::shared::Change};

/// How often the projects are looked at for one added or removed, whose logo is looked for then.
const EVERY: Duration = Duration::from_secs(3);
/// How often every project's logo is looked for again, in case its files changed.
const AGAIN: Duration = Duration::from_secs(60);

impl Sessions {
    pub(in crate::host) fn watch_logos(self: &Arc<Self>) {
        let sessions = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut logos = Logos::default();
            let mut looked: Vec<String> = Vec::new();
            let mut since = Duration::MAX;
            loop {
                let Some(now) = sessions.upgrade() else { return };
                let paths = now.store().projects().map(|all| all.into_iter().map(|p| p.path).collect::<Vec<_>>());
                if let Ok(paths) = paths
                    && (paths != looked || since >= AGAIN)
                {
                    looked.clone_from(&paths);
                    since = Duration::ZERO;
                    logos = tokio::task::spawn_blocking(move || {
                        now.logos_seen(&mut logos, paths);
                        logos
                    })
                    .await
                    .unwrap_or_default();
                }
                tokio::time::sleep(EVERY).await;
                since = since.saturating_add(EVERY);
            }
        });
    }

    fn logos_seen(&self, logos: &mut Logos, paths: Vec<String>) {
        let seen: HashMap<String, String> =
            paths.into_iter().filter_map(|path| logos.of(Path::new(&path)).map(|logo| (path, logo))).collect();
        match self.store().logos_seen(seen) {
            Ok(Some(event)) => self.tell(Change::Shell(event)),
            Ok(None) => {}
            Err(why) => crate::host_log!("a project's logo changed, and the projects were not told again: {why:#}"),
        }
    }
}
