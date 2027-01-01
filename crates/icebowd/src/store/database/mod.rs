//! The database a store is kept in: how its file is opened, what it is made of, and who reads it
//! beside the one that writes.

mod readers;
mod schema;
mod settings;

use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, Transaction, TransactionBehavior};

pub(in crate::store) use self::{
    readers::{Serving, reader},
    schema::{KEPT_BY_ID, KEPT_BY_ROW, KEPT_BY_SCOPE, canvas_scope},
    settings::KeptSettings,
};

/// How many statements a connection keeps ready to run again.
const STATEMENTS: usize = 256;
/// How much of the file the one that writes keeps at hand, in KiB.
const WRITER_CACHE: i64 = 64_000;
/// How much of the file is read where it lies rather than copied, in bytes.
const MAPPED: i64 = 268_435_456;

/// Opens the database at `path` to write in it, made as it needs to be.
pub(in crate::store) fn open(path: &Path) -> Result<Connection> {
    let mut db = Connection::open(path).with_context(|| format!("could not open {}", path.display()))?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "synchronous", "NORMAL")?;
    db.pragma_update(None, "wal_autocheckpoint", 1000)?;
    db.pragma_update(None, "foreign_keys", "ON")?;
    tune(&db, WRITER_CACHE)?;
    let tx = immediate_tx(&mut db)?;
    tx.execute_batch(schema::SCHEMA)?;
    tx.commit()?;
    Ok(db)
}

/// Has `db` wait for its turn and keep `cache` KiB of the file at hand.
fn tune(db: &Connection, cache: i64) -> Result<()> {
    db.pragma_update(None, "busy_timeout", 5000)?;
    db.pragma_update(None, "temp_store", "MEMORY")?;
    db.pragma_update(None, "cache_size", -cache)?;
    db.pragma_update(None, "mmap_size", MAPPED)?;
    db.set_prepared_statement_cache_capacity(STATEMENTS);
    Ok(())
}

pub(in crate::store) fn immediate_tx(db: &mut Connection) -> Result<Transaction<'_>> {
    Ok(db.transaction_with_behavior(TransactionBehavior::Immediate)?)
}
