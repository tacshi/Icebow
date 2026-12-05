use alton_proto::{Event, Paused, SessionId};
use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use super::{Store, changed, row};

fn session_id(id: i64) -> SessionId {
    SessionId(format!("w{id}"))
}

pub(crate) fn bind(store: &mut Store, parent: &SessionId, role: &str, child: &SessionId) -> Result<()> {
    let (p, c) = (row(parent)?, row(child)?);
    store.write_tx(|tx| {
        tx.execute(
            "INSERT INTO session_roles (parent_session_id, role, child_session_id) VALUES (?1, ?2, ?3)
             ON CONFLICT (parent_session_id, role) DO UPDATE SET child_session_id = excluded.child_session_id",
            params![p, role, c],
        )?;
        Ok(())
    })
}

pub(crate) fn child(store: &Store, parent: &SessionId, role: &str) -> Result<Option<SessionId>> {
    let p = row(parent)?;
    store.read_tx(|db| {
        let id: Option<i64> = db
            .query_row(
                "SELECT child_session_id FROM session_roles WHERE parent_session_id = ?1 AND role = ?2",
                params![p, role],
                |r| r.get(0),
            )
            .optional()?;
        Ok(id.map(session_id))
    })
}

pub(crate) fn children(store: &Store, parent: &SessionId) -> Result<Vec<(String, SessionId)>> {
    let p = row(parent)?;
    store.read_tx(|db| {
        let mut bound =
            db.prepare("SELECT role, child_session_id FROM session_roles WHERE parent_session_id = ?1 ORDER BY role")?;
        let rows = bound.query_map([p], |r| Ok((r.get::<_, String>(0)?, session_id(r.get(1)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

pub(crate) fn unbind(store: &mut Store, parent: &SessionId, role: &str) -> Result<Option<SessionId>> {
    let parent_row = row(parent)?;
    store.write_tx(|tx| {
        let was: Option<i64> = tx
            .query_row(
                "SELECT child_session_id FROM session_roles WHERE parent_session_id = ?1 AND role = ?2",
                params![parent_row, role],
                |r| r.get(0),
            )
            .optional()?;
        if was.is_some() {
            tx.execute(
                "DELETE FROM session_roles WHERE parent_session_id = ?1 AND role = ?2",
                params![parent_row, role],
            )?;
        }
        Ok(was.map(session_id))
    })
}

pub(crate) fn note_hook_diff(store: &mut Store, session: &SessionId, role: &str, hash: u64) -> Result<bool> {
    let id = row(session)?;
    let kept = hash.to_string();
    store.write_tx(|tx| {
        let was: Option<String> = tx
            .query_row(
                "SELECT diff FROM session_role_hooks WHERE session_id = ?1 AND role = ?2",
                params![id, role],
                |r| r.get(0),
            )
            .optional()?;
        if was.as_deref() == Some(kept.as_str()) {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO session_role_hooks (session_id, role, diff) VALUES (?1, ?2, ?3)
             ON CONFLICT (session_id, role) DO UPDATE SET diff = excluded.diff",
            params![id, role, kept],
        )?;
        Ok(true)
    })
}

pub(crate) fn set_hooks_muted(store: &mut Store, session: &SessionId, muted: bool) -> Result<Event> {
    let id = row(session)?;
    store.write_tx(|tx| {
        tx.execute("UPDATE sessions SET role_hooks_muted = ?2 WHERE id = ?1", params![id, muted])?;
        changed(tx, id)
    })
}

pub(crate) fn set_paused(store: &mut Store, session: &SessionId, paused: Option<&Paused>) -> Result<Event> {
    let id = row(session)?;
    let raw = paused.map(serde_json::to_string).transpose()?;
    store.write_tx(|tx| {
        tx.execute("UPDATE sessions SET paused = ?2 WHERE id = ?1", params![id, raw])?;
        changed(tx, id)
    })
}
