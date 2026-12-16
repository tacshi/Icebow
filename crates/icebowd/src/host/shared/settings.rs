//! The host's key-value `settings` table: preferences kept for this computer (`host::setup`,
//! `host::results`, its own name) and small durable bookkeeping (`host::devices`,
//! `host::sessions::brought`).

use anyhow::Result;
use rusqlite::{OptionalExtension, Transaction, params};

use super::Shared;

pub(in crate::host) const NAME: &str = "name";

/// One open transaction on the `settings` table.
///
/// [`Settings::read`] hands out `&Settings`, which only looks up keys in one consistent snapshot;
/// [`Settings::write`] hands out `&mut Settings`, which commits all changes in one transaction.
pub(in crate::host) struct Settings<'a>(&'a Transaction<'a>);

impl Settings<'_> {
    pub(in crate::host) fn read<T>(shared: &Shared, f: impl FnOnce(&Settings<'_>) -> Result<T>) -> Result<T> {
        shared.store().read(|tx| f(&Settings(tx)))
    }

    pub(in crate::host) fn write<T>(shared: &Shared, f: impl FnOnce(&mut Settings<'_>) -> Result<T>) -> Result<T> {
        shared.store().write(|tx| f(&mut Settings(tx)))
    }

    pub(in crate::host) fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.0.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0)).optional()?)
    }

    pub(in crate::host) fn under(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        let mut kept = self.0.prepare("SELECT key, value FROM settings WHERE substr(key, 1, length(?1)) = ?1")?;
        let rows = kept.query_map([prefix], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(in crate::host) fn set(&mut self, key: &str, value: &str) -> Result<()> {
        self.0.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2",
            params![key, value],
        )?;
        Ok(())
    }

    pub(in crate::host) fn unset(&mut self, key: &str) -> Result<()> {
        self.0.execute("DELETE FROM settings WHERE key = ?1", [key])?;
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
