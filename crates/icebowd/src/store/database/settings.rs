//! The `settings` table: read once, and again when another has written to the database. What the store
//! changes, it changes in both places.

use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::{Connection, params};

use super::immediate_tx;

/// What is kept in `settings`, once it was read.
#[derive(Default)]
pub(in crate::store) struct KeptSettings {
    all: BTreeMap<String, String>,
    /// What SQLite numbers the changes others made by, as they were when it was read.
    of: Option<i64>,
}

impl KeptSettings {
    pub(in crate::store) fn all(&mut self, db: &Connection) -> Result<&BTreeMap<String, String>> {
        // Before they are read: what changes in between then has them read once more.
        let now = db.prepare_cached("PRAGMA data_version")?.query_row([], |row| row.get(0))?;
        if self.of != Some(now) {
            let mut asked = db.prepare_cached("SELECT key, value FROM settings")?;
            let kept = asked.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            self.all = kept.collect::<rusqlite::Result<_>>()?;
            self.of = Some(now);
        }
        Ok(&self.all)
    }

    /// Keeps each of `changes`, or lets go of it where it has nothing: all of them, or none.
    pub(in crate::store) fn change(
        &mut self,
        db: &mut Connection,
        mut changes: BTreeMap<String, Option<String>>,
    ) -> Result<()> {
        let kept = self.all(db)?;
        if changes.iter().all(|(key, value)| kept.get(key) == value.as_ref()) {
            return Ok(());
        }
        // Nobody else changes them from here on.
        let tx = immediate_tx(db)?;
        let kept = self.all(&tx)?;
        changes.retain(|key, value| kept.get(key) != value.as_ref());
        for (key, value) in &changes {
            match value {
                Some(value) => tx.execute(
                    "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2",
                    params![key, value],
                )?,
                None => tx.execute("DELETE FROM settings WHERE key = ?1", [key])?,
            };
        }
        tx.commit()?;
        for (key, value) in changes {
            match value {
                Some(value) => self.all.insert(key, value),
                None => self.all.remove(&key),
            };
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::store::Store;

    #[test]
    fn what_another_keeps_in_the_same_database_is_seen_and_never_written_over_unseen() {
        let folder = std::env::temp_dir().join(format!("icebow-settings-beside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("state.sqlite");
        let (mut one, mut other) = (Store::open(&path).unwrap(), Store::open(&path).unwrap());
        let keep = |store: &mut Store, tide: &str| {
            store.change_settings([("tide".to_owned(), Some(tide.to_owned()))].into()).unwrap();
        };
        let tide = |store: &mut Store| store.settings().unwrap().get("tide").cloned();
        keep(&mut one, "high");
        assert_eq!(tide(&mut other).as_deref(), Some("high"));
        keep(&mut one, "low");
        assert_eq!(tide(&mut other).as_deref(), Some("low"));
        keep(&mut one, "high");
        // As it last saw it, which is no longer so.
        keep(&mut other, "low");
        assert_eq!((tide(&mut one).as_deref(), tide(&mut other).as_deref()), (Some("low"), Some("low")));
        other.change_settings([("tide".to_owned(), None)].into()).unwrap();
        assert_eq!((tide(&mut one), tide(&mut other)), (None, None));
        drop((one, other));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
