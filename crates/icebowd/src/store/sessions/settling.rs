//! How a turn ends, and where a session goes once it rests: settled, archived, or to be gone on with.

use anyhow::{Context, Result, bail};
use icebow_proto::{Event, Recovery, SessionId, SessionState, StallWarning};
use rusqlite::{OptionalExtension, Transaction, params};

use crate::store::{
    Store,
    database::immediate_tx,
    now_ms,
    summaries::{bump, changed, state_name, state_named},
};

/// A session whose turn the host's stopping interrupted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Interrupted {
    pub session: SessionId,
    /// When it last moved.
    pub moved_ms: u64,
    /// Its agent worked then, rather than waited on the person.
    pub worked: bool,
}

impl Store {
    pub(crate) fn settle(&mut self, session: &SessionId, state: SessionState, says: &str) -> Result<Option<Event>> {
        self.settle_inner(session, state, says, false)
    }

    /// Settles `session` and marks it archived in the same transaction so `Event::Session` already
    /// carries `archived: true` (suppressing push notifications for quiet scheduled runs).
    pub(crate) fn settle_archived(
        &mut self,
        session: &SessionId,
        state: SessionState,
        says: &str,
    ) -> Result<Option<Event>> {
        self.settle_inner(session, state, says, true)
    }

    fn settle_inner(
        &mut self,
        session: &SessionId,
        state: SessionState,
        says: &str,
        archive: bool,
    ) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        if !Self::finish_running_turn(&tx, id, state, says)? {
            return Ok(None);
        }
        if archive {
            let _ = Self::apply_archive_transition(&tx, id, &session.0, true)?;
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Stops the running turn that stopped by itself, saying `says`, and keeps Icebow's recovery of
    /// it with the stop, so that no one sees it stopped with no recovery in between.
    pub(crate) fn stop_by_itself(
        &mut self,
        session: &SessionId,
        says: &str,
        recovery: Option<&Recovery>,
    ) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let kept = recovery.map(serde_json::to_string).transpose()?;
        let tx = immediate_tx(&mut self.db)?;
        if !Self::finish_running_turn(&tx, id, SessionState::Stopped, says)? {
            return Ok(None);
        }
        if let Some(kept) = kept {
            tx.execute("UPDATE sessions SET recovery = ?2 WHERE id = ?1", params![id, kept])?;
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Marks `session` as `Stopped` with `says` (clearing pending requests, recovery, and quota
    /// pauses), even if its last turn had already transitioned to `Done` while background watches
    /// were still running.
    pub(crate) fn force_stop(&mut self, session: &SessionId, says: &str) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let updated = tx.execute(
            "UPDATE sessions
             SET state = 'stopped', says = ?2, updated_ms = ?3,
                 next = NULL, request = NULL, recovery = NULL, paused = NULL, stall_warning = NULL
             WHERE id = ?1",
            params![id, says, now_ms()],
        )?;
        if updated == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Stops the turns that ran when the host stopped, saying `says`, and names the sessions whose
    /// turns those were.
    pub(crate) fn interrupt(&mut self, says: &str) -> Result<Vec<Interrupted>> {
        let tx = immediate_tx(&mut self.db)?;
        let (interrupted, changed) = Self::interrupt_running_sessions(&tx, says)?;
        if changed {
            bump(&tx)?;
        }
        tx.commit()?;
        Ok(interrupted)
    }

    /// Keeps Icebow's recovery of the session's turn, or ends it with `None`.
    pub(crate) fn set_recovery(&mut self, session: &SessionId, recovery: Option<&Recovery>) -> Result<Option<Event>> {
        let kept = recovery.map(serde_json::to_string).transpose()?;
        self.keep_column(session, "recovery", kept.as_deref())
    }

    /// Keeps or clears a quiet-turn stall warning for `session`, emitting a shell event only when
    /// the stored warning actually changes.
    pub(crate) fn set_stall_warning(
        &mut self,
        session: &SessionId,
        warning: Option<&StallWarning>,
    ) -> Result<Option<Event>> {
        let kept = warning.map(serde_json::to_string).transpose()?;
        self.keep_column(session, "stall_warning", kept.as_deref())
    }

    pub(crate) fn unsettled(&self) -> Result<Vec<SessionId>> {
        let mut of = self.db.prepare_cached(
            "SELECT public_id FROM sessions AS s
             WHERE state NOT IN ('running', 'waiting') AND settled = 0 AND archived = 0
               AND (settled_turns IS NULL
                    OR EXISTS (SELECT 1 FROM turns WHERE session_id = s.id AND turn > s.settled_turns AND files > 0)
                    OR EXISTS (SELECT 1 FROM session_github_links
                               WHERE session_id = s.id AND kind = 'pull_request' AND linked_turn > s.settled_turns))
             ORDER BY id",
        )?;
        let ids = of.query_map([], |row| Ok(SessionId(row.get(0)?)))?;
        Ok(ids.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn settled(&mut self, session: &SessionId) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        if !Self::mark_session_settled(&tx, id)? {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn settle_explicit(&mut self, session: &SessionId) -> Result<Option<Event>> {
        let id = self.row(session)?;
        let tx = immediate_tx(&mut self.db)?;
        if Self::mark_session_settled(&tx, id)? {
            let event = changed(&tx, id)?;
            tx.commit()?;
            return Ok(Some(event));
        }
        let existing: Option<(String, bool)> = tx
            .query_row("SELECT state, settled != 0 FROM sessions WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((state, already_settled)) = existing else {
            bail!("no session {}", session.0);
        };
        if !matches!(state_named(&state), SessionState::Done | SessionState::Stopped) {
            bail!("A session that is going cannot be settled. Stop it first, or wait for it to finish.");
        }
        if already_settled {
            let event = changed(&tx, id)?;
            tx.commit()?;
            return Ok(Some(event));
        }
        Ok(None)
    }

    pub(crate) fn archive(&mut self, session: &SessionId, archived: bool) -> Result<Option<Event>> {
        let id = self.row(session)?;
        let tx = immediate_tx(&mut self.db)?;
        if !Self::apply_archive_transition(&tx, id, &session.0, archived)? {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn pin(&mut self, session: &SessionId, pinned: bool) -> Result<Option<Event>> {
        let id = self.row(session)?;
        let tx = immediate_tx(&mut self.db)?;
        if !Self::apply_pin_transition(&tx, id, &session.0, pinned)? {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Ends the running turn. A turn that ends well also ends Icebow's recovery of the turns before it.
    fn finish_running_turn(tx: &Transaction<'_>, id: i64, state: SessionState, says: &str) -> Result<bool> {
        let ended = tx.execute(
            "UPDATE sessions SET state = ?2, says = ?3, updated_ms = ?4, next = NULL, request = NULL,
             stall_warning = NULL,
             recovery = CASE WHEN ?2 = 'done' THEN NULL ELSE recovery END
             WHERE id = ?1 AND state IN ('running', 'waiting')",
            params![id, state_name(state), says, now_ms()],
        )?;
        if ended > 0 && state == SessionState::Done {
            tx.execute("DELETE FROM session_steers WHERE session_id = ?1 AND saw_step_done != 2", [id])?;
        }
        Ok(ended > 0)
    }

    /// Stops the sessions whose turns ran, saying `says`, and names them.
    fn interrupt_running_sessions(tx: &Transaction<'_>, says: &str) -> Result<(Vec<Interrupted>, bool)> {
        let mut running = tx.prepare_cached(
            "SELECT public_id, updated_ms, state = 'running' FROM sessions
             WHERE state IN ('running', 'waiting') AND archived = 0 AND settled = 0",
        )?;
        let rows = running.query_map([], |r| {
            Ok(Interrupted { session: SessionId(r.get(0)?), moved_ms: r.get::<_, i64>(1)? as u64, worked: r.get(2)? })
        })?;
        let interrupted = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        let changed_rows = tx.execute(
            "UPDATE sessions SET state = 'stopped', says = ?1, updated_ms = ?2, request = NULL, stall_warning = NULL
             WHERE state IN ('running', 'waiting')",
            params![says, now_ms()],
        )?;
        let forgotten = tx.execute("UPDATE sessions SET tasks = NULL WHERE tasks IS NOT NULL", [])?;
        let cleared_warnings =
            tx.execute("UPDATE sessions SET stall_warning = NULL WHERE stall_warning IS NOT NULL", [])?;
        Ok((interrupted, changed_rows + forgotten + cleared_warnings > 0))
    }

    fn mark_session_settled(tx: &Transaction<'_>, id: i64) -> Result<bool> {
        let now = tx.execute(
            "UPDATE sessions
             SET settled = 1,
                 settled_turns = turns,
                 recovery = NULL,
                 stall_warning = NULL,
                 state = CASE WHEN state = 'done' THEN 'done' ELSE 'stopped' END
             WHERE id = ?1 AND settled = 0 AND state NOT IN ('running', 'waiting')",
            [id],
        )?;
        Ok(now > 0)
    }

    fn apply_archive_transition(tx: &Transaction<'_>, id: i64, key: &str, archived: bool) -> Result<bool> {
        let state: String = tx
            .query_row("SELECT state FROM sessions WHERE id = ?1", [id], |row| row.get(0))
            .optional()?
            .with_context(|| format!("no session {key}"))?;
        if archived && !matches!(state_named(&state), SessionState::Done | SessionState::Stopped) {
            bail!("A session that is going cannot be archived. Stop it first, or wait for it to finish.")
        }
        let now = tx.execute(
            "UPDATE sessions
             SET archived = ?2,
                 settled = CASE WHEN ?2 THEN settled ELSE 0 END,
                 settled_turns = CASE WHEN ?2 THEN settled_turns ELSE turns END,
                 pinned = CASE WHEN ?2 THEN 0 ELSE pinned END,
                 recovery = CASE WHEN ?2 THEN NULL ELSE recovery END,
                 stall_warning = CASE WHEN ?2 THEN NULL ELSE stall_warning END
             WHERE id = ?1 AND archived != ?2",
            params![id, archived],
        )?;
        Ok(now > 0)
    }

    fn apply_pin_transition(tx: &Transaction<'_>, id: i64, key: &str, pinned: bool) -> Result<bool> {
        let (archived, role_meta): (bool, Option<String>) = tx
            .query_row("SELECT archived, role_meta FROM sessions WHERE id = ?1", [id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?
            .with_context(|| format!("no session {key}"))?;
        if pinned && archived {
            bail!("An archived session cannot be pinned. Bring it back first.");
        }
        if pinned && role_meta.is_some() {
            bail!("A role sidecar session cannot be pinned.");
        }
        let now = tx.execute("UPDATE sessions SET pinned = ?2 WHERE id = ?1 AND pinned != ?2", params![id, pinned])?;
        Ok(now > 0)
    }
}
