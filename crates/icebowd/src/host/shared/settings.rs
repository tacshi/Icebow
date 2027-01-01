//! The host's key-value `settings` table: preferences kept for this computer (`host::setup`,
//! `host::results`, its own name) and small durable bookkeeping (`host::devices`,
//! `host::sessions::brought`).

use std::collections::BTreeMap;

use anyhow::Result;

use super::Shared;

pub(in crate::host) const NAME: &str = "name";

/// The `settings` table as of one moment, and what is being changed of it.
///
/// [`Settings::read`] hands out `&Settings`, which only looks up keys; [`Settings::write`] hands out
/// `&mut Settings`, whose changes are all kept once it succeeds, or else none. The store holds on to
/// what is kept, so looking up a key asks nothing of the database.
pub(in crate::host) struct Settings<'a> {
    kept: &'a BTreeMap<String, String>,
    /// What each key changes to: nothing for one that goes.
    changes: BTreeMap<String, Option<String>>,
}

impl Settings<'_> {
    pub(in crate::host) fn read<T>(shared: &Shared, f: impl FnOnce(&Settings<'_>) -> Result<T>) -> Result<T> {
        f(&Settings { kept: shared.store().settings()?, changes: BTreeMap::new() })
    }

    pub(in crate::host) fn write<T>(shared: &Shared, f: impl FnOnce(&mut Settings<'_>) -> Result<T>) -> Result<T> {
        let mut store = shared.store();
        let mut settings = Settings { kept: store.settings()?, changes: BTreeMap::new() };
        let out = f(&mut settings)?;
        let changes = settings.changes;
        store.change_settings(changes)?;
        Ok(out)
    }

    pub(in crate::host) fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.changes.get(key).cloned().unwrap_or_else(|| self.kept.get(key).cloned()))
    }

    pub(in crate::host) fn under(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        let mut all: BTreeMap<&str, &str> = BTreeMap::new();
        let kept = self.kept.range(prefix.to_owned()..).take_while(|(key, _)| key.starts_with(prefix));
        all.extend(kept.map(|(key, value)| (key.as_str(), value.as_str())));
        for (key, change) in self.changes.range(prefix.to_owned()..).take_while(|(key, _)| key.starts_with(prefix)) {
            match change {
                Some(value) => all.insert(key, value),
                None => all.remove(key.as_str()),
            };
        }
        Ok(all.into_iter().map(|(key, value)| (key.to_owned(), value.to_owned())).collect())
    }

    pub(in crate::host) fn set(&mut self, key: &str, value: &str) -> Result<()> {
        self.changes.insert(key.to_owned(), Some(value.to_owned()));
        Ok(())
    }

    pub(in crate::host) fn unset(&mut self, key: &str) -> Result<()> {
        self.changes.insert(key.to_owned(), None);
        Ok(())
    }

    /// The name this computer goes by: the one given in its settings, or else the machine's.
    pub(in crate::host) fn host_name(shared: &Shared) -> Option<String> {
        let kept = Self::read(shared, |s| s.get(NAME)).ok().flatten();
        kept.or_else(icebow_link::machine_name)
    }
}

#[cfg(test)]
mod tests {
    use anyhow::bail;

    use super::*;

    fn temp_shared(tag: &str) -> (std::path::PathBuf, std::sync::Arc<Shared>) {
        let home = std::env::temp_dir().join(format!("icebow-settings-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = Shared::open(&home).unwrap();
        (home, shared)
    }

    #[test]
    fn get_set_unset_and_prefix_scan() {
        let (home, shared) = temp_shared("crud");
        assert_eq!(Settings::read(&shared, |s| s.get("name")).unwrap(), None);

        Settings::write(&shared, |s| {
            s.set("name", "Studio")?;
            s.set("agent-path:claude", "/usr/bin/claude")?;
            s.set("agent-path:codex", "/usr/bin/codex")?;
            s.set("agent-source:claude", "custom")
        })
        .unwrap();

        assert_eq!(Settings::read(&shared, |s| s.get("name")).unwrap().as_deref(), Some("Studio"));
        Settings::write(&shared, |s| s.set("name", "Laptop")).unwrap();
        assert_eq!(Settings::read(&shared, |s| s.get("name")).unwrap().as_deref(), Some("Laptop"));

        let mut paths = Settings::read(&shared, |s| s.under("agent-path:")).unwrap();
        paths.sort();
        assert_eq!(
            paths,
            vec![
                ("agent-path:claude".to_owned(), "/usr/bin/claude".to_owned()),
                ("agent-path:codex".to_owned(), "/usr/bin/codex".to_owned()),
            ]
        );

        Settings::write(&shared, |s| s.unset("name")).unwrap();
        assert_eq!(Settings::read(&shared, |s| s.get("name")).unwrap(), None);

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_change_is_seen_at_once_and_is_there_when_the_host_starts_again() {
        let (home, shared) = temp_shared("kept");
        Settings::write(&shared, |s| {
            s.set("agent-path:claude", "/usr/bin/claude")?;
            s.set("agent-path:codex", "/usr/bin/codex")?;
            s.set("name", "Studio")
        })
        .unwrap();
        Settings::write(&shared, |s| {
            s.unset("agent-path:claude")?;
            s.set("agent-path:codex", "/opt/codex")?;
            assert_eq!(s.get("agent-path:claude")?, None, "the changes made so far are seen");
            assert_eq!(s.under("agent-path:")?, [("agent-path:codex".to_owned(), "/opt/codex".to_owned())]);
            Ok(())
        })
        .unwrap();
        drop(shared);

        let again = Shared::open(&home).unwrap();
        let kept = Settings::read(&again, |s| s.under("")).unwrap();
        let kept: Vec<(&str, &str)> = kept.iter().map(|(key, value)| (key.as_str(), value.as_str())).collect();
        assert_eq!(kept, [("agent-path:codex", "/opt/codex"), ("name", "Studio")]);
        drop(again);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn failed_write_rolls_back_all_keys() {
        let (home, shared) = temp_shared("rollback");
        Settings::write(&shared, |s| s.set("proxy_mode", "system")).unwrap();

        let err: Result<()> = Settings::write(&shared, |s| {
            s.set("proxy_mode", "custom")?;
            s.set("proxy_url", "http://127.0.0.1:8080")?;
            bail!("abort")
        });
        assert!(err.is_err());

        let (mode, url) = Settings::read(&shared, |s| Ok((s.get("proxy_mode")?, s.get("proxy_url")?))).unwrap();
        assert_eq!(mode.as_deref(), Some("system"));
        assert_eq!(url, None);

        let _ = std::fs::remove_dir_all(&home);
    }
}
