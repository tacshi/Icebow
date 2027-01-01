//! What is kept of a session itself: its name, its agent, the person's choices for it and its draft.

use anyhow::{Result, bail};
use icebow_proto::{
    Chosen, ContextUsage, Event, Handed, HandedFile, MAX_DRAFT_BYTES, Paused, Recovery, SessionDraft, SessionId,
    SessionSidecar, SessionSummary, Task,
};
use rusqlite::{OptionalExtension, Transaction, params};

use crate::store::{
    Store,
    database::immediate_tx,
    now_ms,
    summaries::{changed, summary_of, summed},
};

const MAX_DRAFT_ORIGIN_BYTES: usize = 128;

impl Store {
    pub(crate) fn summary(&self, session: &SessionId) -> Result<Option<SessionSummary>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        summary_of(&self.db, id)
    }

    pub(crate) fn session_changed(&mut self, session: &SessionId) -> Result<Event> {
        let id = self.row(session)?;
        let tx = immediate_tx(&mut self.db)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    pub(crate) fn name(&mut self, session: &SessionId, name: &str) -> Result<Option<Event>> {
        self.keep_column(session, "title", Some(name))
    }

    /// Applies an agent-reported session title (`session_info_update`) only while the session's
    /// title is unsettled and it is not a bound sidecar, settling the title once accepted.
    pub(crate) fn name_by_agent(&mut self, session: &SessionId, name: &str) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let current: Option<(String, i64)> = tx
            .query_row("SELECT title, title_settled FROM sessions WHERE id = ?1 AND role_meta IS NULL", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let Some((before, 0)) = current else { return Ok(None) };
        tx.execute("UPDATE sessions SET title = ?2, title_settled = 1 WHERE id = ?1", params![id, name])?;
        let event = (before != name).then(|| changed(&tx, id)).transpose()?;
        tx.commit()?;
        Ok(event)
    }

    /// Marks a session's title as settled so later agent `session_info_update` titles do not
    /// replace it.
    pub(crate) fn settle_title(&mut self, session: &SessionId) -> Result<()> {
        let Some(id) = self.lookup_row(session)? else { return Ok(()) };
        self.db.execute("UPDATE sessions SET title_settled = 1 WHERE id = ?1 AND title_settled = 0", [id])?;
        Ok(())
    }

    pub(crate) fn predict(&mut self, session: &SessionId, next: Option<&str>) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        if !Self::set_resting_prediction(&tx, id, next)? {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn handed(&mut self, session: &SessionId, files: &[HandedFile]) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let mut totals = summed(files);
        if let Some(current) = totals.as_mut() {
            let old: Option<Handed> = Self::json_column(&self.db, id, "handed")?;
            if old.is_some_and(|h| h.files == current.files && h.bytes == current.bytes) {
                return Ok(None);
            }
            current.changed_turn = Some(self.turn(session)?);
        }
        let now = totals.map(|h| serde_json::to_string(&h)).transpose()?;
        self.keep_column(session, "handed", now.as_deref())
    }

    pub(crate) fn attached(&self, session: &SessionId) -> Result<Vec<HandedFile>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        Self::json_column(&self.db, id, "attached")
    }

    pub(crate) fn attach(&mut self, session: &SessionId, files: &[HandedFile]) -> Result<Option<Event>> {
        if files.is_empty() {
            return Ok(None);
        }
        let mut all = self.attached(session)?;
        all.extend_from_slice(files);
        let id = self.row(session)?;
        let tx = immediate_tx(&mut self.db)?;
        tx.execute("UPDATE sessions SET attached = ?2 WHERE id = ?1", params![id, serde_json::to_string(&all)?])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn preferred(&self, session: &SessionId) -> Result<Vec<Chosen>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        Self::json_column(&self.db, id, "chosen")
    }

    pub(crate) fn prefer(&mut self, session: &SessionId, option: &str, value: Option<&str>) -> Result<Option<Event>> {
        let before = self.preferred(session)?;
        let mut now: Vec<Chosen> = before.iter().filter(|chosen| chosen.id != option).cloned().collect();
        now.extend(value.map(|value| Chosen { id: option.to_owned(), value: value.to_owned() }));
        if now.len() == before.len() && now.iter().all(|chosen| before.contains(chosen)) {
            return Ok(None);
        }
        let kept = (!now.is_empty()).then(|| serde_json::to_string(&now)).transpose()?;
        let id = self.row(session)?;
        let tx = immediate_tx(&mut self.db)?;
        tx.execute("UPDATE sessions SET chosen = ?2 WHERE id = ?1", params![id, kept])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn hops(&self, session: &SessionId) -> Result<u32> {
        let Some(id) = self.lookup_row(session)? else { return Ok(0) };
        let hops: Option<i64> =
            self.db.query_row("SELECT hops FROM sessions WHERE id = ?1", [id], |row| row.get(0)).optional()?;
        Ok(hops.unwrap_or(0) as u32)
    }

    pub(crate) fn agent_choice(&self, session: &SessionId) -> Result<Option<String>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        Self::column(&self.db, id, "agent_choice")
    }

    pub(crate) fn agent_session(&self, session: &SessionId) -> Result<Option<String>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        Self::column(&self.db, id, "agent_session")
    }

    pub(crate) fn keep_agent_session(&mut self, session: &SessionId, id: &str) -> Result<()> {
        let row_id = self.row(session)?;
        self.db.execute("UPDATE sessions SET agent_session = ?2 WHERE id = ?1", params![row_id, id])?;
        Ok(())
    }

    pub(crate) fn clear_agent_session(&mut self, session: &SessionId) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        tx.execute("UPDATE sessions SET agent_session = NULL, forks = 0, context_usage = NULL WHERE id = ?1", [id])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn keep_context_usage(
        &mut self,
        session: &SessionId,
        usage: Option<&ContextUsage>,
    ) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let kept = usage.map(serde_json::to_string).transpose()?;
        let tx = immediate_tx(&mut self.db)?;
        let prior: Option<String> =
            tx.query_row("SELECT context_usage FROM sessions WHERE id = ?1", [id], |r| r.get(0)).optional()?.flatten();
        if prior == kept {
            return Ok(None);
        }
        tx.execute("UPDATE sessions SET context_usage = ?2 WHERE id = ?1", params![id, kept])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn allowed(&self, session: &SessionId) -> Result<Vec<Vec<String>>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        Self::json_column(&self.db, id, "allowed")
    }

    pub(crate) fn keep_allowed(&mut self, session: &SessionId, allowed: &[Vec<String>]) -> Result<()> {
        let id = self.row(session)?;
        let kept = serde_json::to_string(allowed)?;
        self.db.execute("UPDATE sessions SET allowed = ?2 WHERE id = ?1", params![id, kept])?;
        Ok(())
    }

    pub(crate) fn keep_forks(&mut self, session: &SessionId, forks: bool) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        if tx.execute("UPDATE sessions SET forks = ?2 WHERE id = ?1 AND forks IS NOT ?2", params![id, forks])? == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn keep_tasks(&mut self, session: &SessionId, tasks: &[Task]) -> Result<Option<Event>> {
        let kept = (!tasks.is_empty()).then(|| serde_json::to_string(tasks)).transpose()?;
        self.keep_column(session, "tasks", kept.as_deref())
    }

    pub(crate) fn set_draft(&mut self, session: &SessionId, text: &str, origin: &str) -> Result<Option<Event>> {
        if text.len() > MAX_DRAFT_BYTES {
            bail!("Draft exceeds maximum synced size ({MAX_DRAFT_BYTES} bytes).");
        }
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let existing: Option<Option<String>> =
            tx.query_row("SELECT draft FROM sessions WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        let Some(raw_existing) = existing else {
            return Ok(None);
        };
        let prev = raw_existing.and_then(|kept| serde_json::from_str::<SessionDraft>(&kept).ok());
        let prev_text = prev.as_ref().map_or("", |d| d.text.as_str());
        if prev_text == text {
            return Ok(None);
        }
        let rev = prev.as_ref().map_or(0, |d| d.rev).saturating_add(1);
        let origin = origin.trim();
        let origin = &origin[..origin.floor_char_boundary(MAX_DRAFT_ORIGIN_BYTES)];
        let next =
            SessionDraft { text: text.to_owned(), rev, updated_ms: now_ms().max(0) as u64, origin: origin.to_owned() };
        let encoded = serde_json::to_string(&next)?;
        tx.execute("UPDATE sessions SET draft = ?2 WHERE id = ?1", params![id, encoded])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn set_sidecar_meta(&mut self, session: &SessionId, meta: &SessionSidecar) -> Result<Event> {
        let id = self.row(session)?;
        let encoded = serde_json::to_string(meta)?;
        self.write(|tx| {
            tx.execute("UPDATE sessions SET role_meta = ?2 WHERE id = ?1", params![id, encoded])?;
            changed(tx, id)
        })
    }

    pub(crate) fn paused_sessions(&self, name: Option<&str>) -> Result<Vec<(SessionId, Paused)>> {
        let mut asked = self.db.prepare_cached(
            "SELECT public_id, paused FROM sessions WHERE paused IS NOT NULL AND archived = 0 ORDER BY updated_ms",
        )?;
        let rows = asked.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let read = rows.filter_map(parse_paused_row);
        Ok(read.filter(|(_, paused)| name.is_none_or(|n| paused.name == n)).collect())
    }

    pub(crate) fn set_paused(&mut self, session: &SessionId, paused: Option<&Paused>) -> Result<Event> {
        let id = self.row(session)?;
        let raw = paused.map(serde_json::to_string).transpose()?;
        self.write(|tx| {
            tx.execute("UPDATE sessions SET paused = ?2 WHERE id = ?1", params![id, raw])?;
            changed(tx, id)
        })
    }

    /// Gives a session at rest another agent, with nothing left of the one before: a session stopped only
    /// until the new agent goes on keeps that `recovery` throughout, so no one sees it stopped for good.
    pub(crate) fn switch_resting_agent(
        &mut self,
        session: &SessionId,
        name: &str,
        choice: &str,
        recovery: Option<&Recovery>,
    ) -> Result<bool> {
        let Some(id) = self.lookup_row(session)? else { return Ok(false) };
        let recovery = recovery.map(serde_json::to_string).transpose()?;
        let switched = self.db.execute(
            "UPDATE sessions SET agent = ?2, agent_choice = ?3, agent_session = NULL, forks = 0, context_usage = NULL,
                 paused = NULL, recovery = ?4, stall_warning = NULL
             WHERE id = ?1 AND state NOT IN ('running', 'waiting')",
            params![id, name, choice, recovery],
        )?;
        Ok(switched > 0)
    }

    fn set_resting_prediction(tx: &Transaction<'_>, id: i64, next: Option<&str>) -> Result<bool> {
        let now = tx.execute(
            "UPDATE sessions SET next = ?2 WHERE id = ?1 AND state = 'done' AND next IS NOT ?2",
            params![id, next],
        )?;
        Ok(now > 0)
    }
}

fn parse_paused_row(found: rusqlite::Result<(String, String)>) -> Option<(SessionId, Paused)> {
    let (id, paused) = found.ok()?;
    Some((SessionId(id), serde_json::from_str(&paused).ok()?))
}
