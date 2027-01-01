//! Deleting what was archived, and all that is kept of it.

use std::{collections::HashSet, path::PathBuf};

use anyhow::Result;
use icebow_proto::{Event, SessionId};
use rusqlite::Transaction;

use crate::store::{
    Store,
    database::{KEPT_BY_ID, KEPT_BY_ROW, KEPT_BY_SCOPE, canvas_scope, immediate_tx},
    searched,
    summaries::bump,
};

pub(crate) struct ClearedSession {
    pub(crate) id: SessionId,
    pub(crate) places: Vec<PathBuf>,
}

pub(crate) struct ClearArchivedResult {
    pub(crate) cleared: Vec<ClearedSession>,
    pub(crate) cleared_archived: usize,
    pub(crate) kept: usize,
    pub(crate) events: Vec<Event>,
}

impl Store {
    /// Lists archived session IDs (filtered to `only` when non-empty) together with their bound
    /// local sidecar IDs so callers can inspect worktrees and git branches before clearing.
    pub(crate) fn archived_candidates(&self, only: Option<&HashSet<SessionId>>) -> Result<Vec<SessionId>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT id, public_id
             FROM sessions
             WHERE archived = 1
             ORDER BY id",
        )?;
        let rows: Vec<(i64, SessionId)> = stmt
            .query_map([], |row| Ok((row.get::<_, i64>(0)?, SessionId(row.get::<_, String>(1)?))))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut sidecar_stmt = self.db.prepare_cached(
            "SELECT s.public_id
             FROM session_roles r
             JOIN sessions s ON s.id = r.child_session_id
             WHERE r.parent_session_id = ?1 AND r.remote_host = ''",
        )?;
        for (row_id, session_id) in rows {
            if only.is_some_and(|allowed| !allowed.contains(&session_id)) {
                continue;
            }
            if seen.insert(session_id.clone()) {
                out.push(session_id);
            }
            let sidecars: Vec<SessionId> = sidecar_stmt
                .query_map([row_id], |row| Ok(SessionId(row.get::<_, String>(0)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for child_id in sidecars {
                if seen.insert(child_id.clone()) {
                    out.push(child_id);
                }
            }
        }
        Ok(out)
    }

    /// Permanently deletes archived resting sessions (restricted to `only` when provided,
    /// excluding any in `skip`, any with an uncleaned session-made worktree branch, any with an
    /// active/skipped bound local sidecar, or any whose pictures are still inherited by a
    /// surviving session). Deletes bound local sidecars alongside their parent and emits one
    /// `Event::Gone` per deleted session.
    pub(crate) fn clear_archived(
        &mut self,
        only: Option<&HashSet<SessionId>>,
        skip: &HashSet<SessionId>,
    ) -> Result<ClearArchivedResult> {
        let tx = immediate_tx(&mut self.db)?;
        let targeted: Vec<(i64, SessionId, String)> = {
            let mut stmt = tx.prepare_cached(
                "SELECT id, public_id, state
                 FROM sessions
                 WHERE archived = 1
                 ORDER BY id",
            )?;
            let mapped = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, i64>(0)?, SessionId(row.get::<_, String>(1)?), row.get::<_, String>(2)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            mapped.into_iter().filter(|(_, id, _)| only.is_none_or(|allowed| allowed.contains(id))).collect()
        };
        let total_targeted = targeted.len();
        if total_targeted == 0 {
            return Ok(ClearArchivedResult { cleared: Vec::new(), cleared_archived: 0, kept: 0, events: Vec::new() });
        }

        let is_resting = |state: &str| !matches!(state, "running" | "waiting");
        let has_made_worktree = |tx: &Transaction<'_>, row_id: i64| -> Result<bool> {
            Ok(tx.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM session_projects
                    WHERE session_id = ?1 AND origin IS NOT NULL AND branch IS NOT NULL AND made = 1
                )",
                [row_id],
                |row| row.get(0),
            )?)
        };

        struct ClearGroup {
            row_id: i64,
            session_id: SessionId,
            sidecars: Vec<(i64, SessionId)>,
        }

        // Each group holds one archived session plus all of its bound local sidecars.
        let mut groups: Vec<ClearGroup> = Vec::new();
        for (row_id, session_id, state) in targeted {
            if !is_resting(&state) || skip.contains(&session_id) || has_made_worktree(&tx, row_id)? {
                continue;
            }
            let sidecars: Vec<(i64, SessionId, String)> = {
                let mut stmt = tx.prepare_cached(
                    "SELECT r.child_session_id, s.public_id, s.state
                     FROM session_roles r
                     JOIN sessions s ON s.id = r.child_session_id
                     WHERE r.parent_session_id = ?1 AND r.remote_host = ''",
                )?;
                stmt.query_map([row_id], |row| {
                    Ok((row.get::<_, i64>(0)?, SessionId(row.get::<_, String>(1)?), row.get::<_, String>(2)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
            };
            let mut sidecars_ok = true;
            let mut sidecar_ids = Vec::with_capacity(sidecars.len());
            for (child_row, child_id, child_state) in sidecars {
                if !is_resting(&child_state) || skip.contains(&child_id) || has_made_worktree(&tx, child_row)? {
                    sidecars_ok = false;
                    break;
                }
                sidecar_ids.push((child_row, child_id));
            }
            if sidecars_ok {
                groups.push(ClearGroup { row_id, session_id, sidecars: sidecar_ids });
            }
        }

        // Fixed-point filter: never delete a session (or a parent whose sidecar is) referenced by
        // `inherited_pictures.owner` from any surviving session outside the deletion set.
        loop {
            let mut deleting_rows: HashSet<i64> = HashSet::new();
            for group in &groups {
                deleting_rows.insert(group.row_id);
                for (child_row, _) in &group.sidecars {
                    deleting_rows.insert(*child_row);
                }
            }
            let before = groups.len();
            let mut kept_groups = Vec::with_capacity(groups.len());
            for group in groups {
                let mut has_surviving_dependent = false;
                let members =
                    std::iter::once(group.row_id).chain(group.sidecars.iter().map(|(child_row, _)| *child_row));
                for member_row in members {
                    let mut stmt = tx.prepare_cached("SELECT session_id FROM inherited_pictures WHERE owner = ?1")?;
                    let deps: Vec<i64> =
                        stmt.query_map([member_row], |row| row.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
                    if deps.into_iter().any(|dep| !deleting_rows.contains(&dep)) {
                        has_surviving_dependent = true;
                        break;
                    }
                }
                if !has_surviving_dependent {
                    kept_groups.push(group);
                }
            }
            groups = kept_groups;
            if groups.len() == before {
                break;
            }
        }

        let cleared_archived = groups.len();
        let kept = total_targeted.saturating_sub(cleared_archived);
        if cleared_archived == 0 {
            return Ok(ClearArchivedResult { cleared: Vec::new(), cleared_archived: 0, kept, events: Vec::new() });
        }

        let mut to_delete: Vec<(i64, SessionId)> = Vec::new();
        let mut seen_rows: HashSet<i64> = HashSet::new();
        for group in groups {
            if seen_rows.insert(group.row_id) {
                to_delete.push((group.row_id, group.session_id));
            }
            for (child_row, child_id) in group.sidecars {
                if seen_rows.insert(child_row) {
                    to_delete.push((child_row, child_id));
                }
            }
        }

        let team_impact = crate::store::team::team_impact_before_delete(&tx, &to_delete, &seen_rows)?;

        let mut cleared = Vec::with_capacity(to_delete.len());
        let mut events = Vec::with_capacity(to_delete.len());
        for (row_id, session_id) in to_delete {
            let places: Vec<PathBuf> = {
                let mut stmt = tx.prepare_cached("SELECT path FROM session_projects WHERE session_id = ?1")?;
                stmt.query_map([row_id], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
                    .into_iter()
                    .map(PathBuf::from)
                    .collect()
            };
            Self::forget_session(&tx, row_id, &session_id)?;

            events.push(Event::Gone { seq: bump(&tx)?, id: session_id.clone() });
            cleared.push(ClearedSession { id: session_id, places });
        }

        events.extend(crate::store::team::repair_team_meta_after_delete(&tx, team_impact)?);

        tx.commit()?;
        Ok(ClearArchivedResult { cleared, cleared_archived, kept, events })
    }

    /// Deletes a session and all that is kept of it. A team it was in keeps it as a member that is gone.
    fn forget_session(tx: &Transaction<'_>, row: i64, session: &SessionId) -> Result<()> {
        let forget = |kept: &[(&str, &str)], of: &dyn rusqlite::ToSql| -> Result<()> {
            for (table, whose) in kept {
                tx.execute(&format!("DELETE FROM {table} WHERE {whose} = ?1"), [of])?;
            }
            Ok(())
        };
        forget(KEPT_BY_ROW, &row)?;
        forget(KEPT_BY_ID, &session.0)?;
        forget(KEPT_BY_SCOPE, &canvas_scope(session))?;
        searched::forget(tx, row)?;
        tx.execute("DELETE FROM sessions WHERE id = ?1", [row])?;
        Ok(())
    }
}
