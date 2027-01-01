//! The sessions that a session began, here and elsewhere.

use anyhow::Result;
use icebow_proto::{HostId, SessionId};
use rusqlite::params;

use crate::store::Store;

impl Store {
    pub(crate) fn add_child(&mut self, parent: &SessionId, host: &HostId, child: &SessionId) -> Result<()> {
        let id = self.row(parent)?;
        self.db.execute(
            "INSERT OR IGNORE INTO session_children (parent_session_id, child_host, child_session) VALUES (?1, ?2, ?3)",
            params![id, &host.0, &child.0],
        )?;
        Ok(())
    }

    pub(crate) fn children(&self, parent: &SessionId) -> Result<Vec<(HostId, SessionId)>> {
        let Some(id) = self.lookup_row(parent)? else { return Ok(Vec::new()) };
        let mut of = self.db.prepare_cached(
            "SELECT child_host, child_session FROM session_children WHERE parent_session_id = ?1 ORDER BY child_host, child_session",
        )?;
        let found = of.query_map([id], |r| Ok((HostId(r.get(0)?), SessionId(r.get(1)?))))?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn role_children(&self, parent: &SessionId) -> Result<Vec<SessionId>> {
        let Some(id) = self.lookup_row(parent)? else { return Ok(Vec::new()) };
        let mut of = self.db.prepare_cached(
            "SELECT s.public_id
             FROM session_roles r
             JOIN sessions s ON s.id = r.child_session_id
             WHERE r.parent_session_id = ?1 AND r.remote_host = ''
             ORDER BY r.role",
        )?;
        let found = of.query_map([id], |r| Ok(SessionId(r.get(0)?)))?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }
}
