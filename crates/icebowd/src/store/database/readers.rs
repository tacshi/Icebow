//! Connections that only read, so that a long history holds nothing up: a few stay open between two
//! searches, with what they have at hand.

use std::{
    collections::HashMap,
    ops::Deref,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
};

use anyhow::Result;
use rusqlite::{Connection, OpenFlags};

use super::tune;

/// How many connections stay open for the next to read.
const IDLE: usize = 4;
/// How much of the file each keeps at hand, in KiB, beside what it reads where it lies.
const READER_CACHE: i64 = 8_000;

/// The connections at rest to each database that is open here.
static OPEN: LazyLock<Mutex<HashMap<PathBuf, Arc<Idle>>>> = LazyLock::new(Mutex::default);

/// Those at rest to one database; none once it is closed.
struct Idle(Mutex<Option<Vec<Connection>>>);

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps connections to the database at a path for as long as a store has it open: the file is let go
/// of with the store.
pub(in crate::store) struct Serving {
    path: PathBuf,
    idle: Arc<Idle>,
}

impl Serving {
    pub(in crate::store) fn of(path: &Path) -> Self {
        let idle = Arc::new(Idle(Mutex::new(Some(Vec::new()))));
        held(&OPEN).insert(path.to_owned(), idle.clone());
        Self { path: path.to_owned(), idle }
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        let mut open = held(&OPEN);
        // The same file may have been opened again meanwhile.
        if open.get(&self.path).is_some_and(|idle| Arc::ptr_eq(idle, &self.idle)) {
            open.remove(&self.path);
        }
        drop(open);
        held(&self.idle.0).take();
    }
}

/// A connection that only reads, all of it as of the moment it first does. It goes back to rest once it
/// is done with.
pub(in crate::store) struct Reader {
    db: Option<Connection>,
    idle: Option<Arc<Idle>>,
}

impl Deref for Reader {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.db.as_ref().expect("a reader has its connection until it is dropped")
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let (Some(db), Some(idle)) = (self.db.take(), &self.idle) else { return };
        // What is still read from an old moment keeps the log of changes from being taken in.
        if db.execute_batch("ROLLBACK").is_err() {
            return;
        }
        if let Some(idle) = held(&idle.0).as_mut().filter(|idle| idle.len() < IDLE) {
            idle.push(db);
        }
    }
}

/// A connection that only reads the database at `path`, apart from the store's own.
pub(in crate::store) fn reader(path: &Path) -> Result<Reader> {
    let idle = held(&OPEN).get(path).cloned();
    let rested = idle.as_ref().and_then(|idle| held(&idle.0).as_mut()?.pop());
    let db = match rested {
        Some(db) => db,
        None => {
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let db = Connection::open_with_flags(path, flags)?;
            tune(&db, READER_CACHE)?;
            db
        }
    };
    db.execute_batch("BEGIN DEFERRED")?;
    Ok(Reader { db: Some(db), idle })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_rest(path: &Path) -> Option<usize> {
        let idle = held(&OPEN).get(path).cloned()?;
        held(&idle.0).as_ref().map(Vec::len)
    }

    #[test]
    fn readers_rest_between_searches_and_let_go_of_the_file_with_its_store() {
        let folder = std::env::temp_dir().join(format!("icebow-readers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("state.sqlite");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode = WAL; CREATE TABLE tides (height INTEGER); INSERT INTO tides VALUES (4)",
        )
        .unwrap();
        let height =
            |of: &Connection| of.query_row("SELECT height FROM tides", [], |row| row.get::<_, i64>(0)).unwrap();

        let alone = reader(&path).unwrap();
        assert_eq!((height(&alone), at_rest(&path)), (4, None), "no store has it open");
        drop(alone);

        let serving = Serving::of(&path);
        let (one, two) = (reader(&path).unwrap(), reader(&path).unwrap());
        assert_eq!((height(&one), height(&two)), (4, 4));
        drop(one);
        assert_eq!(at_rest(&path), Some(1));
        db.execute("UPDATE tides SET height = 5", []).unwrap();
        let again = reader(&path).unwrap();
        assert_eq!((height(&again), at_rest(&path)), (5, Some(0)), "the one at rest reads what was written since");
        assert_eq!(height(&two), 4, "one that reads goes on as of when it began");
        assert!(again.execute("DELETE FROM tides", []).is_err(), "it only reads");
        let many: Vec<Reader> = (0..IDLE + 2).map(|_| reader(&path).unwrap()).collect();
        drop(many);
        assert_eq!(at_rest(&path), Some(IDLE));

        drop(serving);
        drop((two, again));
        assert_eq!(at_rest(&path), None, "one that was still reading does not stay behind");
        drop(db);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
