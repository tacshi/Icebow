use std::path::{Path, PathBuf};

use alton_proto::{Ci, CiState, Event, SessionId};
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::{Failed, Store, changed, ci_from, now_ms, row};

impl Store {
    /// Keeps what follows a push: an offer only while no turn runs (one made meanwhile was passed
    /// over, as if the person said no), the checks it followed at any time.
    pub(crate) fn keep_ci(&mut self, session: &SessionId, ci: &Ci, folder: &Path) -> Result<Option<Event>> {
        let id = row(session)?;
        let offer = matches!(ci.state, CiState::Offered | CiState::PrOffered);
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !write_ci_offer_or_run(&tx, id, ci, folder, offer)? {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// What follows a push and is not followed yet, with its folder: an offer waiting for the
    /// person, or the pull request its agent was asked to open.
    pub(crate) fn ci_pending(&self, session: &SessionId) -> Result<Option<(Ci, PathBuf)>> {
        read_ci_pending(&self.db, row(session)?)
    }

    pub(crate) fn ci(&self, session: &SessionId) -> Result<Option<Ci>> {
        read_session_ci(&self.db, row(session)?)
    }

    pub(crate) fn ci_heard(
        &mut self,
        session: &SessionId,
        commit: &str,
        ci: Option<&Ci>,
        failed: Option<Failed<'_>>,
    ) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !apply_ci_heard(&tx, id, commit, ci, failed)? {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Clears stale CI state (from an earlier commit or a `PrOpening` placeholder) before
    /// quietly watching a new commit on a pull request.
    pub(crate) fn clear_stale_ci(&mut self, session: &SessionId, commit: &str) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !clear_stale_ci_in_tx(&tx, id, commit)? {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Records the first observed CI run for a quietly followed pull request commit, along with any
    /// immediate failure notice. Never overwrites an already-merged pull request.
    pub(crate) fn ci_appeared(
        &mut self,
        session: &SessionId,
        ci: &Ci,
        folder: &Path,
        failed: Option<Failed<'_>>,
    ) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !apply_ci_appeared(&tx, id, ci, folder, failed)? {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// The session's work landed: the checks of its pull request, merged, are over.
    pub(crate) fn ci_landed(&mut self, session: &SessionId) -> Result<Option<Event>> {
        let Some(ci) = self.ci(session)?.filter(is_followed_pr_ci) else { return Ok(None) };
        let merged = Ci { state: CiState::Merged, failed: Vec::new(), ..ci.clone() };
        self.ci_heard(session, &ci.commit, Some(&merged), None)
    }

    pub(crate) fn ci_to_tell(&mut self, session: &SessionId) -> Result<Option<Ci>> {
        let id = row(session)?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let failed = take_untold_failed_ci(&tx, id)?;
        tx.commit()?;
        Ok(failed)
    }

    pub(crate) fn watching_ci(&self) -> Result<Vec<(SessionId, Ci, PathBuf)>> {
        query_watching_ci(&self.db)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn upsert_canvas(
        &mut self,
        scope: &alton_proto::CanvasScope,
        producer: &str,
        id: &str,
        title: &str,
        html: &str,
        state: &serde_json::Value,
        focus: alton_proto::CanvasFocus,
    ) -> Result<(alton_proto::Canvas, bool)> {
        upsert_canvas_row(&self.db, scope, producer, id, title, html, state, focus)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update_canvas(
        &mut self,
        scope: &alton_proto::CanvasScope,
        producer: &str,
        id: &str,
        title: Option<&str>,
        html: Option<&str>,
        patches: &[alton_proto::CanvasPatch],
        state: Option<serde_json::Value>,
    ) -> Result<alton_proto::Canvas> {
        let mut current = self
            .canvas(scope, producer, id)?
            .ok_or_else(|| anyhow::anyhow!("No canvas `{id}` exists in this scope."))?;
        apply_canvas_mutations(&mut current, id, title, html, patches, state)?;
        let state_text = validate_canvas_limits(&current)?;
        persist_canvas_update(&mut current, &self.db, scope, producer, id, &state_text)?;
        Ok(current)
    }

    pub(crate) fn canvas(
        &self,
        scope: &alton_proto::CanvasScope,
        producer: &str,
        id: &str,
    ) -> Result<Option<alton_proto::Canvas>> {
        query_canvas(&self.db, &canvas_scope_key(scope), producer, id)
    }

    pub(crate) fn canvases(&self, session: Option<&SessionId>) -> Result<Vec<alton_proto::Canvas>> {
        query_canvases(&self.db, session)
    }

    pub(crate) fn record_canvas_event(
        &mut self,
        scope: &alton_proto::CanvasScope,
        producer: &str,
        id: &str,
        action: &str,
        payload: &serde_json::Value,
    ) -> Result<alton_proto::CanvasEvent> {
        insert_and_prune_canvas_event(&self.db, &canvas_scope_key(scope), producer, id, action, payload)
    }

    pub(crate) fn canvas_events(
        &self,
        scope: &alton_proto::CanvasScope,
        producer: &str,
        id: &str,
        limit: usize,
    ) -> Result<Vec<alton_proto::CanvasEvent>> {
        query_canvas_events(&self.db, &canvas_scope_key(scope), producer, id, limit)
    }

    pub(crate) fn delete_session_canvases(&mut self, session: &SessionId) -> Result<()> {
        let scope_key = canvas_scope_key(&alton_proto::CanvasScope::session(session.clone()));
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        delete_scope_canvases(&tx, &scope_key)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn delete_canvas(&mut self, scope: &alton_proto::CanvasScope, producer: &str, id: &str) -> Result<bool> {
        let scope_key = canvas_scope_key(scope);
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let removed = delete_single_canvas(&tx, &scope_key, producer, id)?;
        tx.commit()?;
        Ok(removed)
    }
}

fn write_ci_offer_or_run(tx: &Transaction<'_>, id: i64, ci: &Ci, folder: &Path, offer: bool) -> Result<bool> {
    let kept = tx.execute(
        "UPDATE sessions SET ci = ?2, ci_folder = ?3, ci_told = 0 WHERE id = ?1 AND NOT (?4 AND state = 'running')",
        params![id, serde_json::to_string(ci)?, folder.to_string_lossy(), offer],
    )?;
    Ok(kept > 0)
}

fn read_ci_pending(db: &Connection, id: i64) -> Result<Option<(Ci, PathBuf)>> {
    let kept: Option<(Option<String>, Option<String>)> = db
        .query_row("SELECT ci, ci_folder FROM sessions WHERE id = ?1", [id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    let Some((ci, folder)) = kept else { return Ok(None) };
    let pending = ci_from(ci).filter(is_pending_ci);
    Ok(pending.zip(folder.map(PathBuf::from)))
}

fn is_pending_ci(ci: &Ci) -> bool {
    matches!(ci.state, CiState::Offered | CiState::PrOffered | CiState::PrOpening)
}

fn is_followed_pr_ci(ci: &Ci) -> bool {
    ci.pr.is_some() && matches!(ci.state, CiState::Running | CiState::Passed | CiState::Failed)
}

fn read_session_ci(db: &Connection, id: i64) -> Result<Option<Ci>> {
    let kept = db.query_row("SELECT ci FROM sessions WHERE id = ?1", [id], |row| row.get(0));
    Ok(ci_from(kept.optional()?.flatten()))
}

fn tx_ci(tx: &Transaction<'_>, id: i64) -> Result<Option<Ci>> {
    Ok(ci_from(tx.query_row("SELECT ci FROM sessions WHERE id = ?1", [id], |row| row.get(0))?))
}

fn write_ci_failure_alert(tx: &Transaction<'_>, id: i64, failed: Failed<'_>) -> Result<()> {
    tx.execute(
        "UPDATE sessions SET settled = 0, updated_ms = ?2,
             says = CASE WHEN state IN ('done', 'stopped') THEN ?3 ELSE says END,
             next = CASE WHEN state = 'done' THEN ?4 ELSE next END
         WHERE id = ?1",
        params![id, now_ms(), failed.says, failed.next],
    )?;
    Ok(())
}

fn apply_ci_heard(
    tx: &Transaction<'_>,
    id: i64,
    commit: &str,
    ci: Option<&Ci>,
    failed: Option<Failed<'_>>,
) -> Result<bool> {
    let now = tx_ci(tx, id)?;
    let over = |now: &Ci| now.commit != commit || now.state == CiState::Merged;
    if now.as_ref().is_none_or(over) || now.as_ref() == ci {
        return Ok(false);
    }
    let kept = ci.map(serde_json::to_string).transpose()?;
    tx.execute("UPDATE sessions SET ci = ?2 WHERE id = ?1", params![id, kept])?;
    if let Some(failed) = failed {
        write_ci_failure_alert(tx, id, failed)?;
    }
    Ok(true)
}

fn clear_stale_ci_in_tx(tx: &Transaction<'_>, id: i64, commit: &str) -> Result<bool> {
    let now = tx_ci(tx, id)?;
    let stale = |now: &Ci| now.state != CiState::Merged && (now.commit != commit || now.state == CiState::PrOpening);
    if !now.as_ref().is_some_and(stale) {
        return Ok(false);
    }
    tx.execute("UPDATE sessions SET ci = NULL WHERE id = ?1", [id])?;
    Ok(true)
}

fn apply_ci_appeared(
    tx: &Transaction<'_>,
    id: i64,
    ci: &Ci,
    folder: &Path,
    failed: Option<Failed<'_>>,
) -> Result<bool> {
    let now = tx_ci(tx, id)?;
    if now.as_ref().is_some_and(|now| now.state == CiState::Merged) || now.as_ref() == Some(ci) {
        return Ok(false);
    }
    tx.execute(
        "UPDATE sessions SET ci = ?2, ci_folder = ?3, ci_told = 0 WHERE id = ?1",
        params![id, serde_json::to_string(ci)?, folder.to_string_lossy()],
    )?;
    if let Some(failed) = failed {
        write_ci_failure_alert(tx, id, failed)?;
    }
    Ok(true)
}

fn take_untold_failed_ci(tx: &Transaction<'_>, id: i64) -> Result<Option<Ci>> {
    let (kept, told): (Option<String>, bool) =
        tx.query_row("SELECT ci, ci_told FROM sessions WHERE id = ?1", [id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let failed = ci_from(kept).filter(|ci| ci.state == CiState::Failed && !told);
    if failed.is_some() {
        tx.execute("UPDATE sessions SET ci_told = 1 WHERE id = ?1", [id])?;
    }
    Ok(failed)
}

fn query_watching_ci(db: &Connection) -> Result<Vec<(SessionId, Ci, PathBuf)>> {
    let mut of = db.prepare("SELECT id, ci, ci_folder FROM sessions WHERE ci IS NOT NULL AND ci_folder IS NOT NULL")?;
    let watched = of.query_map([], parse_watching_ci_row)?;
    Ok(watched.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().filter_map(keep_running_ci).collect())
}

fn parse_watching_ci_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(SessionId, Option<Ci>, PathBuf)> {
    Ok((
        SessionId(format!("w{}", row.get::<_, i64>(0)?)),
        ci_from(row.get(1)?),
        PathBuf::from(row.get::<_, String>(2)?),
    ))
}

fn keep_running_ci((session, ci, folder): (SessionId, Option<Ci>, PathBuf)) -> Option<(SessionId, Ci, PathBuf)> {
    Some((session, ci.filter(|ci| ci.state == CiState::Running)?, folder))
}

#[allow(clippy::too_many_arguments)]
fn upsert_canvas_row(
    db: &Connection,
    scope: &alton_proto::CanvasScope,
    producer: &str,
    id: &str,
    title: &str,
    html: &str,
    state: &serde_json::Value,
    focus: alton_proto::CanvasFocus,
) -> Result<(alton_proto::Canvas, bool)> {
    let scope_key = canvas_scope_key(scope);
    let state_text = serde_json::to_string(state)?;
    let focus_text = canvas_focus_str(focus);
    let now = now_ms();
    let existing_rev: Option<i64> = db
        .query_row(
            "SELECT rev FROM canvases WHERE scope = ?1 AND producer = ?2 AND id = ?3",
            params![scope_key, producer, id],
            |row| row.get(0),
        )
        .optional()?;
    let (rev, created) = match existing_rev {
        Some(prev) => ((prev.max(0) as u64) + 1, false),
        None => (1, true),
    };
    db.execute(
        "INSERT INTO canvases (scope, producer, id, title, rev, html, state, focus, updated_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(scope, producer, id) DO UPDATE SET
             title = excluded.title,
             rev = excluded.rev,
             html = excluded.html,
             state = excluded.state,
             focus = excluded.focus,
             updated_ms = excluded.updated_ms",
        params![scope_key, producer, id, title, rev as i64, html, state_text, focus_text, now],
    )?;
    let canvas = alton_proto::Canvas {
        id: id.to_owned(),
        producer: producer.to_owned(),
        scope: scope.clone(),
        title: title.to_owned(),
        rev,
        html: html.to_owned(),
        state: state.clone(),
        updated_at: now as u64,
        focus,
    };
    Ok((canvas, created))
}

fn apply_canvas_mutations(
    current: &mut alton_proto::Canvas,
    id: &str,
    title: Option<&str>,
    html: Option<&str>,
    patches: &[alton_proto::CanvasPatch],
    state: Option<serde_json::Value>,
) -> Result<()> {
    if let Some(title) = title.map(str::trim).filter(|t| !t.is_empty()) {
        current.title = title.to_owned();
    }
    if let Some(html) = html {
        current.html = html.to_owned();
    }
    for patch in patches {
        if patch.find.is_empty() {
            bail!("A canvas patch's `find` string cannot be empty.");
        }
        if !current.html.contains(&patch.find) {
            bail!("Could not find patch target in canvas `{id}` HTML.");
        }
        current.html = current.html.replacen(&patch.find, &patch.replace, 1);
    }
    if let Some(patch_state) = state {
        alton_proto::merge_json_state(&mut current.state, patch_state);
    }
    Ok(())
}

fn validate_canvas_limits(current: &alton_proto::Canvas) -> Result<String> {
    if current.html.len() > alton_proto::MAX_CANVAS_HTML {
        bail!("Canvas HTML is too large: keep it under {} KB.", alton_proto::MAX_CANVAS_HTML / 1024);
    }
    let state_text = serde_json::to_string(&current.state)?;
    if state_text.len() > alton_proto::MAX_CANVAS_STATE {
        bail!("Canvas state is too large: keep it under {} KB.", alton_proto::MAX_CANVAS_STATE / 1024);
    }
    Ok(state_text)
}

fn persist_canvas_update(
    current: &mut alton_proto::Canvas,
    db: &Connection,
    scope: &alton_proto::CanvasScope,
    producer: &str,
    id: &str,
    state_text: &str,
) -> Result<()> {
    current.rev += 1;
    let now = now_ms();
    current.updated_at = now as u64;
    let scope_key = canvas_scope_key(scope);
    db.execute(
        "UPDATE canvases SET title = ?1, rev = ?2, html = ?3, state = ?4, updated_ms = ?5
         WHERE scope = ?6 AND producer = ?7 AND id = ?8",
        params![current.title, current.rev as i64, current.html, state_text, now, scope_key, producer, id],
    )?;
    Ok(())
}

fn query_canvas(db: &Connection, scope_key: &str, producer: &str, id: &str) -> Result<Option<alton_proto::Canvas>> {
    db.query_row(
        "SELECT scope, producer, id, title, rev, html, state, focus, updated_ms
         FROM canvases WHERE scope = ?1 AND producer = ?2 AND id = ?3",
        params![scope_key, producer, id],
        canvas_row,
    )
    .optional()
    .map_err(Into::into)
}

fn query_canvases(db: &Connection, session: Option<&SessionId>) -> Result<Vec<alton_proto::Canvas>> {
    let mut all = match session {
        Some(session) => {
            let session_key = canvas_scope_key(&alton_proto::CanvasScope::session(session.clone()));
            let mut stmt = db.prepare(
                "SELECT scope, producer, id, title, rev, html, state, focus, updated_ms
                 FROM canvases WHERE scope = ?1 OR scope = 'host'
                 ORDER BY updated_ms ASC, id ASC",
            )?;
            stmt.query_map([session_key], canvas_row)?.collect::<rusqlite::Result<Vec<_>>>()?
        }
        None => {
            let mut stmt = db.prepare(
                "SELECT scope, producer, id, title, rev, html, state, focus, updated_ms
                 FROM canvases WHERE scope = 'host'
                 ORDER BY updated_ms ASC, id ASC",
            )?;
            stmt.query_map([], canvas_row)?.collect::<rusqlite::Result<Vec<_>>>()?
        }
    };
    all.retain(|c| !c.id.is_empty());
    Ok(all)
}

fn insert_and_prune_canvas_event(
    db: &Connection,
    scope_key: &str,
    producer: &str,
    id: &str,
    action: &str,
    payload: &serde_json::Value,
) -> Result<alton_proto::CanvasEvent> {
    let payload_text = serde_json::to_string(payload)?;
    let now = now_ms();
    db.execute(
        "INSERT INTO canvas_events (scope, producer, canvas_id, action, payload, at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![scope_key, producer, id, action, payload_text, now],
    )?;
    let seq = db.last_insert_rowid().max(0) as u64;
    prune_canvas_events(db, scope_key, producer, id);
    Ok(alton_proto::CanvasEvent { seq, action: action.to_owned(), payload: payload.clone(), at: now as u64 })
}

fn prune_canvas_events(db: &Connection, scope_key: &str, producer: &str, id: &str) {
    let _ = db.execute(
        "DELETE FROM canvas_events
         WHERE scope = ?1 AND producer = ?2 AND canvas_id = ?3
           AND seq <= COALESCE((
               SELECT seq FROM canvas_events
               WHERE scope = ?1 AND producer = ?2 AND canvas_id = ?3
               ORDER BY seq DESC LIMIT 1 OFFSET 200
           ), -1)",
        params![scope_key, producer, id],
    );
}

fn query_canvas_events(
    db: &Connection,
    scope_key: &str,
    producer: &str,
    id: &str,
    limit: usize,
) -> Result<Vec<alton_proto::CanvasEvent>> {
    let mut stmt = db.prepare(
        "SELECT seq, action, payload, at_ms FROM (
             SELECT seq, action, payload, at_ms FROM canvas_events
             WHERE scope = ?1 AND producer = ?2 AND canvas_id = ?3
             ORDER BY seq DESC LIMIT ?4
         ) ORDER BY seq ASC",
    )?;
    let rows = stmt
        .query_map(params![scope_key, producer, id, limit as i64], canvas_event_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn canvas_event_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<alton_proto::CanvasEvent> {
    let seq: i64 = row.get(0)?;
    let action: String = row.get(1)?;
    let payload_text: String = row.get(2)?;
    let at_ms: i64 = row.get(3)?;
    let payload = serde_json::from_str(&payload_text).unwrap_or(serde_json::Value::Null);
    Ok(alton_proto::CanvasEvent { seq: seq.max(0) as u64, action, payload, at: at_ms.max(0) as u64 })
}

fn delete_scope_canvases(tx: &Transaction<'_>, scope_key: &str) -> Result<()> {
    tx.execute("DELETE FROM canvas_events WHERE scope = ?1", [scope_key])?;
    tx.execute("DELETE FROM canvases WHERE scope = ?1", [scope_key])?;
    Ok(())
}

fn delete_single_canvas(tx: &Transaction<'_>, scope_key: &str, producer: &str, id: &str) -> Result<bool> {
    tx.execute(
        "DELETE FROM canvas_events WHERE scope = ?1 AND producer = ?2 AND canvas_id = ?3",
        params![scope_key, producer, id],
    )?;
    let removed = tx.execute(
        "DELETE FROM canvases WHERE scope = ?1 AND producer = ?2 AND id = ?3",
        params![scope_key, producer, id],
    )?;
    Ok(removed > 0)
}

fn canvas_scope_key(scope: &alton_proto::CanvasScope) -> String {
    match scope {
        alton_proto::CanvasScope::Session { session } => format!("session:{}", session.0),
        alton_proto::CanvasScope::Host => "host".to_owned(),
    }
}

fn parse_canvas_scope(raw: &str) -> alton_proto::CanvasScope {
    match raw.strip_prefix("session:") {
        Some(session) if !session.is_empty() => alton_proto::CanvasScope::session(SessionId(session.to_owned())),
        _ => alton_proto::CanvasScope::Host,
    }
}

fn canvas_focus_str(focus: alton_proto::CanvasFocus) -> &'static str {
    match focus {
        alton_proto::CanvasFocus::Auto => "auto",
        alton_proto::CanvasFocus::Passive => "passive",
    }
}

fn parse_canvas_focus(raw: &str) -> alton_proto::CanvasFocus {
    match raw {
        "passive" => alton_proto::CanvasFocus::Passive,
        _ => alton_proto::CanvasFocus::Auto,
    }
}

fn canvas_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<alton_proto::Canvas> {
    let scope_raw: String = row.get(0)?;
    let producer: String = row.get(1)?;
    let id: String = row.get(2)?;
    let title: String = row.get(3)?;
    let rev: i64 = row.get(4)?;
    let html: String = row.get(5)?;
    let state_raw: String = row.get(6)?;
    let focus_raw: String = row.get(7)?;
    let updated_ms: i64 = row.get(8)?;
    let state = serde_json::from_str(&state_raw).unwrap_or_else(|_| serde_json::json!({}));
    Ok(alton_proto::Canvas {
        id,
        producer,
        scope: parse_canvas_scope(&scope_raw),
        title,
        rev: rev.max(1) as u64,
        html,
        state,
        updated_at: updated_ms.max(0) as u64,
        focus: parse_canvas_focus(&focus_raw),
    })
}
