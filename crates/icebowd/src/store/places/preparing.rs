//! Folders that are still being made for a session, and why they could not be.

use anyhow::{Result, bail};
use icebow_proto::{Branching, Event, ForgeRemote, PrepareFailure, PrepareFailureKind, SessionId};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::store::{Store, database::immediate_tx, lookup_row, now_ms, row_in, summaries::changed};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PendingPrepare {
    #[serde(default)]
    pub repos: Vec<ForgeRemote>,
    pub branching: Branching,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_base: Option<String>,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
}

impl Store {
    /// Persists pending preparation metadata (repos, branching, preferred base, prompt) so retries
    /// survive network failures and daemon restarts.
    pub(crate) fn set_pending_prepare(&mut self, session: &SessionId, pending: &PendingPrepare) -> Result<()> {
        let tx = immediate_tx(&mut self.db)?;
        let id = row_in(&tx, session)?;
        let repos_json = serde_json::to_string(&pending.repos)?;
        let branching_json = serde_json::to_string(&pending.branching)?;
        let prompt_json = serde_json::to_string(&json!({
            "prompt": pending.prompt,
            "files": pending.files,
            "turn": pending.turn,
        }))?;
        tx.execute(
            "INSERT INTO session_pending_prepare (session_id, repos_json, branching_json, preferred_base, prompt_json)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (session_id) DO UPDATE SET
                 repos_json = excluded.repos_json,
                 branching_json = excluded.branching_json,
                 preferred_base = excluded.preferred_base,
                 prompt_json = excluded.prompt_json",
            params![id, repos_json, branching_json, pending.preferred_base, prompt_json],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn pending_prepare(&self, session: &SessionId) -> Result<Option<PendingPrepare>> {
        let Some(id) = lookup_row(&self.db, session)? else { return Ok(None) };
        let row: Option<(String, String, Option<String>, String)> = self
            .db
            .query_row(
                "SELECT repos_json, branching_json, preferred_base, prompt_json
                 FROM session_pending_prepare WHERE session_id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((repos_json, branching_json, preferred_base, prompt_json)) = row else {
            return Ok(None);
        };
        let repos: Vec<ForgeRemote> = serde_json::from_str(&repos_json)?;
        let branching: Branching = serde_json::from_str(&branching_json)?;
        let prompt_val: Value = serde_json::from_str(&prompt_json)?;
        let prompt = prompt_val["prompt"].as_str().unwrap_or_default().to_owned();
        let files = prompt_val["files"]
            .as_array()
            .map(|items| items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        let turn = prompt_val["turn"].as_u64();
        Ok(Some(PendingPrepare { repos, branching, preferred_base, prompt, files, turn }))
    }

    pub(crate) fn clear_pending_prepare(&mut self, session: &SessionId) -> Result<()> {
        let tx = immediate_tx(&mut self.db)?;
        let Some(id) = lookup_row(&tx, session)? else { return Ok(()) };
        tx.execute("DELETE FROM session_pending_prepare WHERE session_id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn set_prepare_failure(
        &mut self,
        session: &SessionId,
        failure: Option<&PrepareFailure>,
    ) -> Result<Event> {
        let tx = immediate_tx(&mut self.db)?;
        let id = row_in(&tx, session)?;
        let encoded = failure.map(serde_json::to_string).transpose()?;
        tx.execute("UPDATE sessions SET prepare_failure = ?2 WHERE id = ?1", params![id, encoded])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    /// Keeps `why` making the folders of `session` was cut off, if they were still being made.
    pub(crate) fn cut_off_prepare(&mut self, session: &SessionId, why: &str) -> Result<Option<Event>> {
        let Some(pending) = self.pending_prepare(session)? else { return Ok(None) };
        let first = pending.repos.first();
        let failure = PrepareFailure {
            message: why.to_owned(),
            kind: PrepareFailureKind::Interrupted,
            forge: first.map(|repo| repo.kind),
            forge_host: first.map(|repo| repo.host.clone()),
            retryable: true,
        };
        self.set_prepare_failure(session, Some(&failure)).map(Some)
    }

    /// Re-opens a stopped session back to `Running` for `sessions.retryPrepare`, clearing
    /// `prepare_failure` without duplicating turn 1's user message.
    pub(crate) fn reopen_for_prepare(&mut self, session: &SessionId, says: &str) -> Result<Event> {
        let tx = immediate_tx(&mut self.db)?;
        let id = row_in(&tx, session)?;
        let state: String = tx.query_row("SELECT state FROM sessions WHERE id = ?1", [id], |r| r.get(0))?;
        if state != "stopped" {
            bail!("This session is not stopped and cannot retry preparation.");
        }
        let now = now_ms();
        tx.execute(
            "UPDATE sessions
             SET state = 'running', says = ?2, prepare_failure = NULL, updated_ms = ?3, since_ms = ?3
             WHERE id = ?1",
            params![id, says, now],
        )?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }
}
