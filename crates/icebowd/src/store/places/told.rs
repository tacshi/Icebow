//! What the agent of a session was told of its projects and its main session, and is still to be.

use std::path::PathBuf;

use anyhow::Result;
use icebow_proto::SessionId;
use rusqlite::{OptionalExtension, Transaction, params};

use crate::store::{Store, database::immediate_tx, items::Timed, lookup_row, row_in};

impl Store {
    /// What `session` is left to be told with its next words; empty when nothing is.
    pub(crate) fn untold(&self, session: &SessionId) -> Result<String> {
        Ok(self.left_untold(session, "text")?.unwrap_or_default())
    }

    pub(crate) fn set_untold(&mut self, session: &SessionId, text: &str) -> Result<()> {
        self.leave_untold(session, "text", text)
    }

    /// Whether the agent's session is still to be told what came before in `session`.
    pub(crate) fn before_waits(&self, session: &SessionId) -> Result<bool> {
        Ok(self.left_untold(session, "before_waits")?.unwrap_or_default())
    }

    pub(crate) fn keep_before_waits(&mut self, session: &SessionId, waits: bool) -> Result<()> {
        self.leave_untold(session, "before_waits", waits)
    }

    fn left_untold<T: rusqlite::types::FromSql>(&self, session: &SessionId, column: &'static str) -> Result<Option<T>> {
        let Some(id) = lookup_row(&self.db, session)? else { return Ok(None) };
        let of = format!("SELECT {column} FROM session_untold WHERE session_id = ?1");
        Ok(self.db.query_row(&of, [id], |row| row.get(0)).optional()?)
    }

    fn leave_untold(
        &mut self,
        session: &SessionId,
        column: &'static str,
        value: impl rusqlite::types::ToSql,
    ) -> Result<()> {
        let tx = immediate_tx(&mut self.db)?;
        let id = row_in(&tx, session)?;
        tx.execute(
            &format!(
                "INSERT INTO session_untold (session_id, {column}) VALUES (?1, ?2)
                 ON CONFLICT (session_id) DO UPDATE SET {column} = excluded.{column}"
            ),
            params![id, value],
        )?;
        tx.execute("DELETE FROM session_untold WHERE session_id = ?1 AND text = '' AND before_waits = 0", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// The folders of the projects the agent of `session` was last told of, or had been before the
    /// message `before`; none when that is not known.
    pub(crate) fn told_projects(&self, session: &SessionId, before: Option<u64>) -> Result<Option<Vec<PathBuf>>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let told: Option<String> = self
            .db
            .query_row(
                "SELECT folders FROM session_told_projects
                 WHERE session_id = ?1 AND (?2 IS NULL OR seq < ?2) ORDER BY seq DESC LIMIT 1",
                params![id, before.map(|before| before as i64)],
                |row| row.get(0),
            )
            .optional()?;
        Ok(told.map(|told| serde_json::from_str(&told)).transpose()?)
    }

    /// Keeps that the agent of `session` knows of the projects in `folders`: from the start when it
    /// opened its session `afresh`, or else from where the conversation is now.
    pub(crate) fn keep_told_projects(&mut self, session: &SessionId, folders: &[PathBuf], afresh: bool) -> Result<()> {
        let tx = immediate_tx(&mut self.db)?;
        let id = row_in(&tx, session)?;
        if afresh {
            Self::knows_from_the_start(&tx, id, folders)?;
        } else {
            let now = tx.query_row("SELECT items FROM sessions WHERE id = ?1", [id], |row| row.get(0))?;
            Self::knows_from(&tx, id, now, &serde_json::to_string(folders)?)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Has the agent of the session `id` know of the projects in `folders`, and of no others before.
    pub(in crate::store) fn knows_from_the_start(tx: &Transaction<'_>, id: i64, folders: &[PathBuf]) -> Result<()> {
        Self::forget_told_from(tx, id, 0)?;
        Self::knows_from(tx, id, 0, &serde_json::to_string(folders)?)
    }

    fn knows_from(tx: &Transaction<'_>, id: i64, place: i64, folders: &str) -> Result<()> {
        tx.execute(
            "INSERT OR REPLACE INTO session_told_projects (session_id, seq, folders) VALUES (?1, ?2, ?3)",
            params![id, place, folders],
        )?;
        Ok(())
    }

    /// Forgets what the agent of the session `id` was told from the place `to` on.
    pub(in crate::store) fn forget_told_from(tx: &Transaction<'_>, id: i64, to: u64) -> Result<()> {
        tx.execute("DELETE FROM session_told_projects WHERE session_id = ?1 AND seq >= ?2", params![id, to as i64])?;
        Ok(())
    }

    /// Has the fork `id` know what `source` did `before` the message it forks at, and be left to be told
    /// the same. The items `kept` are counted anew in a fork, and so are the places it was told at.
    pub(in crate::store) fn copy_told(
        tx: &Transaction<'_>,
        source: i64,
        id: i64,
        kept: &[Timed],
        before: Option<u64>,
    ) -> Result<()> {
        tx.execute(
            "INSERT INTO session_untold (session_id, text, before_waits)
             SELECT ?2, text, before_waits FROM session_untold WHERE session_id = ?1",
            params![source, id],
        )?;
        let mut told =
            tx.prepare_cached("SELECT seq, folders FROM session_told_projects WHERE session_id = ?1 ORDER BY seq")?;
        let told = told.query_map([source], |row| Ok((row.get::<_, i64>(0)? as u64, row.get::<_, String>(1)?)))?;
        for told in told {
            let (at, folders) = told?;
            if before.is_none_or(|before| at < before) {
                let place = kept.iter().filter(|timed| timed.seq.0 <= at).count();
                Self::knows_from(tx, id, place as i64, &folders)?;
            }
        }
        Ok(())
    }
}
