use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    Changes, Chosen, Event, HandedFile, HostId, Item, MAX_DRAFT_BYTES, Point, Request, Seq, SessionDraft, SessionId,
    SessionState, SessionSummary, StepDetail, StepKind, StepStatus, Task,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::{
    Interrupted, Kept, Landing, Left, LeftOver, RawMadePlace, SUMMARY, Store, Then, Timed, add, alloc_public_id,
    as_it_stands, bump, changed, held_in, lookup_row, now_ms, put, row_in, seq, state_name, state_named, summary,
    summed, write_held,
};
use crate::{attached, files::Worktree};

type ForkState = (Vec<Timed>, Vec<HandedFile>, Vec<(i64, String)>, u64);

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
    pub(crate) fn active_folders(&self) -> Result<Vec<PathBuf>> {
        query_active_folders(&self.db)
    }

    pub(crate) fn made_places(&self, session: &SessionId) -> Result<Vec<RawMadePlace>> {
        if !self.is_settled_or_archived(session)? {
            return Ok(Vec::new());
        }
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        build_made_places(&self.db, id, &session.0)
    }

    pub(crate) fn settled_to_tidy(&self) -> Result<Vec<SessionId>> {
        query_settled_to_tidy(&self.db)
    }

    pub(crate) fn sessions_for_head(&self, head_sha: &str) -> Result<Vec<SessionId>> {
        if head_sha.is_empty() {
            return Ok(Vec::new());
        }
        query_sessions_for_head(&self.db, head_sha)
    }

    pub(super) fn worktrees_where(&self, session: &SessionId, unless: &str) -> Result<Vec<Worktree>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        query_worktrees_where(&self.db, id, unless)
    }

    pub(crate) fn cleared(&mut self, worktree: &Worktree, branch_gone: bool) -> Result<Vec<Event>> {
        let (at, origin) = (worktree.at.to_string_lossy(), worktree.origin.to_string_lossy());
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let told = apply_cleared_worktree(&tx, &at, &origin, branch_gone)?;
        tx.commit()?;
        Ok(told)
    }

    pub(crate) fn place(&mut self) -> Result<Seq> {
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let place = bump(&tx)?;
        tx.commit()?;
        Ok(place)
    }

    pub(crate) fn turn(&self, session: &SessionId) -> Result<u64> {
        let id = self.row(session)?;
        query_session_turns(&self.db, id)
    }

    pub(crate) fn said(&self, session: &SessionId, turn: u64) -> Result<String> {
        let id = self.row(session)?;
        query_turn_said(&self.db, id, turn)
    }

    pub(crate) fn places(&self, session: &SessionId) -> Result<Vec<Kept>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        query_session_places(&self.db, id)
    }

    /// Keeps how a repository was as `turn` began, with the message `said` that began it.
    pub(crate) fn keep_before(&mut self, session: &SessionId, turn: u64, said: Option<u64>, kept: &Kept) -> Result<()> {
        let id = self.row(session)?;
        insert_turn_before(&self.db, id, turn, said, kept)
    }

    /// The repositories as each turn found and left them, from the turn the message `said` began on,
    /// the earliest first: empty when that message began none.
    pub(crate) fn kept_from(&self, session: &SessionId, said: u64) -> Result<Vec<Kept>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut of = self.db.prepare(
            "SELECT turn, position, name, path, before, after, files, shown FROM turns
             WHERE session_id = ?1 AND turn >= (SELECT min(turn) FROM turns WHERE session_id = ?1 AND said = ?2)
             ORDER BY turn, position",
        )?;
        let kept = of.query_map(params![id, said as i64], parse_kept_turn_row)?;
        Ok(kept.map(|row| row.map(|(_, kept)| kept)).collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn keep_after(&mut self, session: &SessionId, turn: u64, position: u32, left: &Left) -> Result<()> {
        let id = self.row(session)?;
        update_turn_after(&self.db, id, turn, position, left)
    }

    /// Notes that the files are again as they were before the turn the message `said` began: that
    /// turn, and all after it, changed nothing that is left.
    pub(crate) fn took_back(&mut self, session: &SessionId, said: u64) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        self.db.execute(
            "UPDATE turns SET after = before, files = 0, shown = NULL
             WHERE session_id = ?1 AND turn >= (SELECT min(turn) FROM turns WHERE session_id = ?1 AND said = ?2)",
            params![id, said as i64],
        )?;
        let changes = query_latest_changes(&self.db, id)?;
        let changes = changes.map(|changes| serde_json::to_string(&changes)).transpose()?;
        update_session_column_if_changed(&mut self.db, id, "changes", changes.as_deref())
    }

    /// The repository at `position` as each turn found and left it, the latest first.
    pub(crate) fn kept_at(&self, session: &SessionId, position: u32) -> Result<Vec<(u64, Kept)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut of = self.db.prepare(
            "SELECT turn, position, name, path, before, after, files, shown FROM turns
             WHERE session_id = ?1 AND position = ?2 ORDER BY turn DESC",
        )?;
        let kept = of.query_map(params![id, position], parse_kept_turn_row)?;
        Ok(kept.collect::<rusqlite::Result<_>>()?)
    }

    /// Notes the branch and commit a repository is on since a person did something there after `turn`.
    pub(crate) fn moved_on(
        &self,
        session: &SessionId,
        turn: u64,
        position: u32,
        on: Option<(String, String)>,
    ) -> Result<()> {
        let id = self.row(session)?;
        let (branch, head) = on.unzip();
        self.db.execute(
            "UPDATE turns SET branch = ?4, head = ?5 WHERE session_id = ?1 AND turn = ?2 AND position = ?3",
            params![id, turn as i64, position, branch, head],
        )?;
        Ok(())
    }

    /// Keeps what is left of the work in a repository since a person took some of it away, or brought
    /// it back, after `turn`.
    pub(crate) fn keep_left(
        &mut self,
        session: &SessionId,
        turn: u64,
        position: u32,
        left: &LeftOver,
    ) -> Result<Option<Event>> {
        let id = self.row(session)?;
        self.db.execute(
            "UPDATE turns SET shown = ?4, files = ?5 WHERE session_id = ?1 AND turn = ?2 AND position = ?3",
            params![id, turn as i64, position, left.shown, left.of_turn],
        )?;
        let elsewhere = query_kept_turns(&self.db, id, None)?.iter().any(|(_, kept)| kept.position != position);
        let changes = if left.in_all == 0 && !elsewhere {
            Changes { turn, files: 0, projects: Vec::new() }
        } else {
            let Some(changes) = query_latest_changes(&self.db, id)? else { return Ok(None) };
            changes
        };
        update_session_column_if_changed(&mut self.db, id, "changes", Some(&serde_json::to_string(&changes)?))
    }

    pub(crate) fn landings(&self, session: &SessionId) -> Result<Vec<Landing>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        query_session_landings(&self.db, id)
    }

    pub(crate) fn unsettled(&self) -> Result<Vec<SessionId>> {
        query_unsettled_sessions(&self.db)
    }

    pub(crate) fn kept(&self, session: &SessionId, turn: Option<u64>) -> Result<Vec<(u64, Kept)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        query_kept_turns(&self.db, id, turn)
    }

    pub(crate) fn changes(&mut self, session: &SessionId, changes: &Changes) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let kept = serde_json::to_string(changes)?;
        update_session_column_if_changed(&mut self.db, id, "changes", Some(&kept))
    }

    /// Keeps what waits to be committed or pushed in `repositories`, all those `session` works in.
    pub(crate) fn set_git_work(
        &mut self,
        session: &SessionId,
        repositories: &[icebow_proto::GitWork],
    ) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let encoded = icebow_proto::GitWork::together(repositories).as_ref().map(serde_json::to_string).transpose()?;
        update_session_column_if_changed(&mut self.db, id, "git_work", encoded.as_deref())
    }

    /// Repository paths where `session` either owns a dedicated worktree (`origin IS NOT NULL`) or
    /// itself changed files in a turn since it was last settled. Shared checkouts that the session
    /// never touched are excluded so unrelated dirty edits never surface quick-commit buttons.
    pub(crate) fn git_work_eligible_paths(&self, session: &SessionId) -> Result<std::collections::HashSet<PathBuf>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(std::collections::HashSet::new()) };
        let mut stmt = self.db.prepare(
            "SELECT path FROM session_projects WHERE session_id = ?1 AND origin IS NOT NULL
             UNION
             SELECT DISTINCT path FROM turns
             WHERE session_id = ?1 AND files > 0
               AND turn > COALESCE((SELECT settled_turns FROM sessions WHERE id = ?1), 0)",
        )?;
        let rows = stmt.query_map([id], |row| Ok(PathBuf::from(row.get::<_, String>(0)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Distinct `head_sha` values from merged pull requests linked to `session`, used to avoid
    /// re-offering squash-merged branches as unpushed after their remote ref is pruned.
    pub(crate) fn merged_pr_heads(&self, session: &SessionId) -> Result<Vec<String>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut stmt = self.db.prepare(
            "SELECT DISTINCT head_sha FROM session_github_links
             WHERE session_id = ?1 AND kind = 'pull_request' AND lower(state) = 'merged'
               AND head_sha IS NOT NULL AND head_sha != ''",
        )?;
        let rows = stmt.query_map([id], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn handed(&mut self, session: &SessionId, files: &[HandedFile]) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let mut totals = summed(files);
        if let Some(current) = totals.as_mut() {
            let old = query_session_opt_text(&self.db, id, "handed")?
                .and_then(|s| serde_json::from_str::<icebow_proto::Handed>(&s).ok());
            if old.is_some_and(|h| h.files == current.files && h.bytes == current.bytes) {
                return Ok(None);
            }
            current.changed_turn = Some(self.turn(session)?);
        }
        let now = totals.map(|h| serde_json::to_string(&h)).transpose()?;
        update_session_column_if_changed(&mut self.db, id, "handed", now.as_deref())
    }

    pub(crate) fn attached(&self, session: &SessionId) -> Result<Vec<HandedFile>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        query_session_json_vec(&self.db, id, "attached")
    }

    pub(crate) fn attach(&mut self, session: &SessionId, files: &[HandedFile]) -> Result<Option<Event>> {
        if files.is_empty() {
            return Ok(None);
        }
        let mut all = self.attached(session)?;
        all.extend_from_slice(files);
        let id = self.row(session)?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute("UPDATE sessions SET attached = ?2 WHERE id = ?1", params![id, serde_json::to_string(&all)?])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn preferred(&self, session: &SessionId) -> Result<Vec<Chosen>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        query_session_json_vec(&self.db, id, "chosen")
    }

    pub(crate) fn prefer(&mut self, session: &SessionId, option: &str, value: Option<&str>) -> Result<Option<Event>> {
        let before = self.preferred(session)?;
        let Some(now) = updated_preferences(&before, option, value) else {
            return Ok(None);
        };
        let kept = (!now.is_empty()).then(|| serde_json::to_string(&now)).transpose()?;
        let id = self.row(session)?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute("UPDATE sessions SET chosen = ?2 WHERE id = ?1", params![id, kept])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn summary(&self, session: &SessionId) -> Result<Option<SessionSummary>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        query_session_summary(&self.db, id)
    }

    pub(crate) fn hops(&self, session: &SessionId) -> Result<u32> {
        let Some(id) = self.lookup_row(session)? else { return Ok(0) };
        query_session_hops(&self.db, id)
    }

    pub(crate) fn agent_choice(&self, session: &SessionId) -> Result<Option<String>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        query_session_opt_text(&self.db, id, "agent_choice")
    }

    pub(crate) fn agent_session(&self, session: &SessionId) -> Result<Option<String>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        query_session_opt_text(&self.db, id, "agent_session")
    }

    pub(crate) fn keep_agent_session(&mut self, session: &SessionId, id: &str) -> Result<()> {
        let row_id = self.row(session)?;
        self.db.execute("UPDATE sessions SET agent_session = ?2 WHERE id = ?1", params![row_id, id])?;
        Ok(())
    }

    pub(crate) fn clear_agent_session(&mut self, session: &SessionId) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute("UPDATE sessions SET agent_session = NULL, forks = 0, context_usage = NULL WHERE id = ?1", [id])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn keep_context_usage(
        &mut self,
        session: &SessionId,
        usage: Option<&icebow_proto::ContextUsage>,
    ) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let kept = usage.map(serde_json::to_string).transpose()?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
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
        query_session_json_vec(&self.db, id, "allowed")
    }

    pub(crate) fn keep_allowed(&mut self, session: &SessionId, allowed: &[Vec<String>]) -> Result<()> {
        let id = self.row(session)?;
        let kept = serde_json::to_string(allowed)?;
        self.db.execute("UPDATE sessions SET allowed = ?2 WHERE id = ?1", params![id, kept])?;
        Ok(())
    }

    pub(crate) fn keep_forks(&mut self, session: &SessionId, forks: bool) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if tx.execute("UPDATE sessions SET forks = ?2 WHERE id = ?1 AND forks IS NOT ?2", params![id, forks])? == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn conversation(&self, session: &SessionId) -> Result<Vec<Timed>> {
        Ok(as_it_stands(self.items_after(session, None)?))
    }

    pub(crate) fn opening(&self, session: &SessionId) -> Result<(String, Vec<HandedFile>)> {
        let id = self.row(session)?;
        let asked = query_session_opening_text(&self.db, id)?;
        let files = initial_attachments(self.attached(session)?, &self.items_after(session, None)?);
        Ok((asked, files))
    }

    pub(crate) fn point(&self, session: &SessionId, of: u64) -> Result<Option<Point>> {
        let said = self.conversation(session)?.into_iter().any(|timed| timed.seq.0 == of);
        Ok(find_point_for_seq(&self.items_after(session, None)?, of).filter(|_| said))
    }

    pub(crate) fn mark_point(&mut self, session: &SessionId, of: u64, point: &Point) -> Result<Option<(Timed, Event)>> {
        if self.point(session, of)?.is_some_and(|known| known.cursor == point.cursor) {
            return Ok(None);
        }
        let id = self.row(session)?;
        let item = Item::Point { of, point: point.clone() };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let added = add(&tx, id, &item)?;
        tx.commit()?;
        Ok(Some(added))
    }

    pub(crate) fn rewind(&mut self, session: &SessionId, to: u64) -> Result<(Timed, Event)> {
        if !has_said_at_seq(&self.conversation(session)?, to) {
            bail!("That message is no longer in the conversation.")
        }
        let history = self.items_after(session, None)?;
        let mut surviving_attached = initial_attachments(self.attached(session)?, &history);
        for timed in as_it_stands(history) {
            if timed.seq.0 < to
                && let Item::Said { files, .. } = timed.item
            {
                surviving_attached.extend(files);
            }
        }
        let attached_json = serde_json::to_string(&surviving_attached)?;
        let id = self.row(session)?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute("UPDATE sessions SET attached = ?2, recovery = NULL WHERE id = ?1", params![id, attached_json])?;
        tx.execute("DELETE FROM session_steers WHERE session_id = ?1 AND seq >= ?2", params![id, to as i64])?;
        let added = add(&tx, id, &Item::Rewound { to })?;
        tx.commit()?;
        Ok(added)
    }

    /// The pictures the steps of `session` looked at, each where it is kept.
    pub(crate) fn looked_at(&self, session: &SessionId) -> Result<Vec<HandedFile>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        query_looked_at(&self.db, id)
    }

    pub(crate) fn picture_owner(&self, session: &SessionId, at: &str, name: &str) -> Result<Option<SessionId>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        query_picture_owner(&self.db, id, at, name)
    }

    pub(crate) fn fork(
        &mut self,
        from: &SessionId,
        before: Option<u64>,
        agent_session: &str,
        says: &str,
    ) -> Result<Event> {
        let (kept, attachments, pictures, turns) = self.prepare_fork_state(from, before)?;
        let Some(source) = self.lookup_row(from)? else { bail!("That session is no longer on this host.") };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let id = insert_forked_session(&tx, source, says, turns, agent_session, &kept, &attachments, &pictures)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    fn prepare_fork_state(&self, from: &SessionId, before: Option<u64>) -> Result<ForkState> {
        let history = self.items_after(from, None)?;
        let mut attachments = self.attached(from)?;
        if before.is_some() {
            attachments.retain(|file| file.place.is_empty());
        }
        let mut attachments = initial_attachments(attachments, &history);
        let mut kept = filter_fork_items(history, before);
        let mut pictures = Vec::new();
        for timed in &mut kept {
            if let Item::Said { files, delivery, .. } = &mut timed.item {
                *delivery = None;
                attachments.extend(files.iter().cloned());
            }
            let owner_of = |file: &HandedFile| self.picture_owner(from, &file.at, &file.name);
            for (owner, name) in attached::inherited(&mut timed.item, from, owner_of)? {
                pictures.push((row_in(&self.db, &owner)?, name));
            }
        }
        let turns = max_message_turn(&kept);
        Ok((kept, attachments, pictures, turns))
    }

    pub(crate) fn append(
        &mut self,
        session: &SessionId,
        item: &Item,
        says: Option<&str>,
    ) -> Result<Option<(Timed, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(place) = bump_running_item(&tx, id, says)? else { return Ok(None) };
        let timed = put(&tx, id, place, item)?;
        advance_session_steers(&tx, id, place, item)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((timed, event)))
    }

    pub(crate) fn append_any(&mut self, session: &SessionId, item: &Item) -> Result<Option<(Timed, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(place) = bump_any_item(&tx, id)? else { return Ok(None) };
        let timed = put(&tx, id, place, item)?;
        advance_session_steers(&tx, id, place, item)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((timed, event)))
    }

    pub(crate) fn steer(
        &mut self,
        session: &SessionId,
        before: Option<&Item>,
        said: &Item,
        hops: u32,
    ) -> Result<Option<(Vec<Timed>, Event)>> {
        self.steer_with_queue(session, before, said.clone(), hops, None)
    }

    pub(crate) fn steer_held(
        &mut self,
        session: &SessionId,
        before: Option<&Item>,
        said: Item,
        hops: u32,
        queued: &str,
    ) -> Result<Option<(Vec<Timed>, Event)>> {
        self.steer_with_queue(session, before, said, hops, Some(queued))
    }

    /// Mid-turn human steers that have not yet received a post-step reply or completed turn.
    pub(crate) fn unanswered_steers(&self, session: &SessionId) -> Result<Vec<Timed>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut stmt = self.db.prepare(
            "SELECT i.seq, i.at_ms, i.body
             FROM session_steers s
             JOIN items i ON i.session_id = s.session_id AND i.seq = s.seq
             WHERE s.session_id = ?1
             ORDER BY s.seq",
        )?;
        let rows = stmt.query_map([id], parse_timed_item_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Whether a mid-turn human steer arrived in the current turn before any tool step finished.
    pub(crate) fn has_pending_user_steer(&self, session: &SessionId) -> Result<bool> {
        let Some(id) = self.lookup_row(session)? else { return Ok(false) };
        let found: i64 = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM session_steers WHERE session_id = ?1 AND saw_step_done = 0)",
            [id],
            |r| r.get(0),
        )?;
        Ok(found != 0)
    }

    fn steer_with_queue(
        &mut self,
        session: &SessionId,
        before: Option<&Item>,
        said: Item,
        hops: u32,
        queued: Option<&str>,
    ) -> Result<Option<(Vec<Timed>, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(recorded) = record_steered_items(&tx, id, before, said, hops, queued)? else { return Ok(None) };
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((recorded, event)))
    }

    pub(crate) fn ask(
        &mut self,
        session: &SessionId,
        request: &Request,
        says: &str,
    ) -> Result<Option<(Event, Option<String>)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(said_before) = enter_waiting_state(&tx, id, request, says)? else { return Ok(None) };
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((event, said_before)))
    }

    pub(crate) fn answer(
        &mut self,
        session: &SessionId,
        request: &str,
        said: &str,
        detail: Option<StepDetail>,
        then: Then<'_>,
    ) -> Result<Option<(Vec<Timed>, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(timed) = apply_request_answer(&tx, id, request, said, detail, then)? else { return Ok(None) };
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((timed, event)))
    }

    pub(crate) fn session_changed(&mut self, session: &SessionId) -> Result<Event> {
        let id = self.row(session)?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    pub(crate) fn name(&mut self, session: &SessionId, name: &str) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        update_session_column_if_changed(&mut self.db, id, "title", Some(name))
    }

    /// Applies an agent-reported session title (`session_info_update`) only while the session's
    /// title is unsettled and it is not a bound sidecar, settling the title once accepted.
    pub(crate) fn name_by_agent(&mut self, session: &SessionId, name: &str) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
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
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !set_resting_prediction(&tx, id, next)? {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn archive(&mut self, session: &SessionId, archived: bool) -> Result<Option<Event>> {
        let id = self.row(session)?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !apply_archive_transition(&tx, id, &session.0, archived)? {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Lists archived session IDs (filtered to `only` when non-empty) together with their bound
    /// local sidecar IDs so callers can inspect worktrees and git branches before clearing.
    pub(crate) fn archived_candidates(&self, only: Option<&HashSet<SessionId>>) -> Result<Vec<SessionId>> {
        let mut stmt = self.db.prepare(
            "SELECT id, COALESCE(public_id, 'w' || id)
             FROM sessions
             WHERE archived = 1
             ORDER BY id",
        )?;
        let rows: Vec<(i64, SessionId)> = stmt
            .query_map([], |row| Ok((row.get::<_, i64>(0)?, SessionId(row.get::<_, String>(1)?))))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut sidecar_stmt = self.db.prepare(
            "SELECT COALESCE(s.public_id, 'w' || s.id)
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
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let targeted: Vec<(i64, SessionId, String)> = {
            let mut stmt = tx.prepare(
                "SELECT id, COALESCE(public_id, 'w' || id), state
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
                let mut stmt = tx.prepare(
                    "SELECT r.child_session_id, COALESCE(s.public_id, 'w' || s.id), s.state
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
                    let mut stmt = tx.prepare("SELECT session_id FROM inherited_pictures WHERE owner = ?1")?;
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

        let mut cleared = Vec::with_capacity(to_delete.len());
        let mut events = Vec::with_capacity(to_delete.len());
        for (row_id, session_id) in to_delete {
            let places: Vec<PathBuf> = {
                let mut stmt = tx.prepare("SELECT path FROM session_projects WHERE session_id = ?1")?;
                stmt.query_map([row_id], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
                    .into_iter()
                    .map(PathBuf::from)
                    .collect()
            };
            let canvas_scope = format!("session:{}", session_id.0);

            tx.execute("DELETE FROM inherited_pictures WHERE session_id = ?1 OR owner = ?1", [row_id])?;
            tx.execute("DELETE FROM turns WHERE session_id = ?1", [row_id])?;
            tx.execute("DELETE FROM session_pending_prepare WHERE session_id = ?1", [row_id])?;
            tx.execute("DELETE FROM session_projects WHERE session_id = ?1", [row_id])?;
            tx.execute("DELETE FROM items WHERE session_id = ?1", [row_id])?;
            tx.execute("DELETE FROM claims WHERE session_id = ?1", [row_id])?;
            tx.execute(
                "DELETE FROM session_children WHERE parent_session_id = ?1 OR child_session = ?2",
                params![row_id, &session_id.0],
            )?;
            tx.execute("DELETE FROM session_role_hooks WHERE session_id = ?1", [row_id])?;
            tx.execute("DELETE FROM session_roles WHERE parent_session_id = ?1 OR child_session_id = ?1", [row_id])?;
            tx.execute("DELETE FROM session_github_links WHERE session_id = ?1", [row_id])?;
            tx.execute("DELETE FROM brought WHERE session_id = ?1", [row_id])?;
            tx.execute("DELETE FROM pr_reviews WHERE session_id = ?1", [row_id])?;
            tx.execute("DELETE FROM session_plugin_origins WHERE session_id = ?1", [&session_id.0])?;
            tx.execute("DELETE FROM session_plugin_links WHERE session_id = ?1", [row_id])?;
            tx.execute("DELETE FROM team_posts WHERE root_session_id = ?1", [row_id])?;
            tx.execute("DELETE FROM team_members WHERE root_session_id = ?1", [row_id])?;
            tx.execute("UPDATE team_members SET member_session_id = NULL WHERE member_session_id = ?1", [row_id])?;
            tx.execute("DELETE FROM teams WHERE root_session_id = ?1", [row_id])?;
            tx.execute("DELETE FROM canvas_events WHERE scope = ?1", [&canvas_scope])?;
            tx.execute("DELETE FROM canvases WHERE scope = ?1", [&canvas_scope])?;
            tx.execute("DELETE FROM sessions WHERE id = ?1", [row_id])?;

            events.push(Event::Gone { seq: bump(&tx)?, id: session_id.clone() });
            cleared.push(ClearedSession { id: session_id, places });
        }

        tx.commit()?;
        Ok(ClearArchivedResult { cleared, cleared_archived, kept, events })
    }

    pub(crate) fn pin(&mut self, session: &SessionId, pinned: bool) -> Result<Option<Event>> {
        let id = self.row(session)?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !apply_pin_transition(&tx, id, &session.0, pinned)? {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn set_draft(&mut self, session: &SessionId, text: &str, origin: &str) -> Result<Option<Event>> {
        if text.len() > MAX_DRAFT_BYTES {
            bail!("Draft exceeds maximum synced size ({MAX_DRAFT_BYTES} bytes).");
        }
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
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
        let origin = truncate_draft_origin(origin);
        let next =
            SessionDraft { text: text.to_owned(), rev, updated_ms: now_ms().max(0) as u64, origin: origin.to_owned() };
        let encoded = serde_json::to_string(&next)?;
        tx.execute("UPDATE sessions SET draft = ?2 WHERE id = ?1", params![id, encoded])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn set_sidecar_meta(
        &mut self,
        session: &SessionId,
        meta: &icebow_proto::SessionSidecar,
    ) -> Result<Event> {
        let id = self.row(session)?;
        let encoded = serde_json::to_string(meta)?;
        self.write(|tx| {
            tx.execute("UPDATE sessions SET role_meta = ?2 WHERE id = ?1", params![id, encoded])?;
            changed(tx, id)
        })
    }

    pub(crate) fn settled(&mut self, session: &SessionId) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !mark_session_settled(&tx, id)? {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn settle_explicit(&mut self, session: &SessionId) -> Result<Option<Event>> {
        let id = self.row(session)?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if mark_session_settled(&tx, id)? {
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

    pub(crate) fn add_child(&mut self, parent: &SessionId, host: &HostId, child: &SessionId) -> Result<()> {
        let id = self.row(parent)?;
        insert_session_child(&self.db, id, &host.0, &child.0)
    }

    pub(crate) fn children(&self, parent: &SessionId) -> Result<Vec<(HostId, SessionId)>> {
        let Some(id) = self.lookup_row(parent)? else { return Ok(Vec::new()) };
        query_session_children(&self.db, id)
    }

    pub(crate) fn role_children(&self, parent: &SessionId) -> Result<Vec<SessionId>> {
        let Some(id) = self.lookup_row(parent)? else { return Ok(Vec::new()) };
        query_role_children(&self.db, id)
    }

    pub(crate) fn has_human_said(&self, session: &SessionId) -> Result<bool> {
        let Some(id) = self.lookup_row(session)? else { return Ok(false) };
        query_has_human_said(&self.db, id)
    }

    /// Marks `session` as `Stopped` with `says` (clearing pending requests, recovery, and quota
    /// pauses), even if its last turn had already transitioned to `Done` while background watches
    /// were still running.
    pub(crate) fn force_stop(&mut self, session: &SessionId, says: &str) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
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
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !finish_running_turn(&tx, id, state, says)? {
            return Ok(None);
        }
        if archive {
            let _ = apply_archive_transition(&tx, id, &session.0, true)?;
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
        recovery: Option<&icebow_proto::Recovery>,
    ) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let kept = recovery.map(serde_json::to_string).transpose()?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !finish_running_turn(&tx, id, SessionState::Stopped, says)? {
            return Ok(None);
        }
        if let Some(kept) = kept {
            tx.execute("UPDATE sessions SET recovery = ?2 WHERE id = ?1", params![id, kept])?;
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn items_after(&self, session: &SessionId, cursor: Option<Seq>) -> Result<Vec<Timed>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        query_items_after(&self.db, id, cursor)
    }

    pub(crate) fn woke(&mut self, session: &SessionId, says: &str) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !wake_done_session(&tx, id, says)? {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn keep_tasks(&mut self, session: &SessionId, tasks: &[Task]) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let kept = (!tasks.is_empty()).then(|| serde_json::to_string(tasks)).transpose()?;
        update_session_column_if_changed(&mut self.db, id, "tasks", kept.as_deref())
    }

    /// Stops the turns that ran when the host stopped, saying `says`, and names the sessions whose
    /// turns those were.
    pub(crate) fn interrupt(&mut self, says: &str) -> Result<Vec<Interrupted>> {
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (interrupted, changed) = interrupt_running_sessions(&tx, says)?;
        if changed {
            bump(&tx)?;
        }
        tx.commit()?;
        Ok(interrupted)
    }

    /// Keeps Icebow's recovery of the session's turn, or ends it with `None`.
    pub(crate) fn set_recovery(
        &mut self,
        session: &SessionId,
        recovery: Option<&icebow_proto::Recovery>,
    ) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let kept = recovery.map(serde_json::to_string).transpose()?;
        update_session_column_if_changed(&mut self.db, id, "recovery", kept.as_deref())
    }

    /// Keeps or clears a quiet-turn stall warning for `session`, emitting a shell event only when
    /// the stored warning actually changes.
    pub(crate) fn set_stall_warning(
        &mut self,
        session: &SessionId,
        warning: Option<&icebow_proto::StallWarning>,
    ) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let kept = warning.map(serde_json::to_string).transpose()?;
        update_session_column_if_changed(&mut self.db, id, "stall_warning", kept.as_deref())
    }

    /// Running, unarchived, unsettled sessions with their last `updated_ms`, for host-wide health sweeps.
    pub(crate) fn running_sessions_for_monitor(&self) -> Result<Vec<(SessionId, u64)>> {
        let mut stmt = self.db.prepare(
            "SELECT COALESCE(public_id, 'w' || id), updated_ms FROM sessions
             WHERE state = 'running' AND archived = 0 AND settled = 0",
        )?;
        let rows = stmt.query_map([], |r| Ok((SessionId(r.get(0)?), r.get::<_, i64>(1)? as u64)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

fn query_active_folders(db: &Connection) -> Result<Vec<PathBuf>> {
    let mut of = db.prepare(
        "SELECT DISTINCT sp.path FROM session_projects sp
         JOIN sessions s ON s.id = sp.session_id
         WHERE s.state IN ('running', 'waiting')
            OR (s.state = 'stopped' AND coalesce(json_extract(s.recovery, '$.retry_ms'), 0) > 0)",
    )?;
    let paths = of.query_map([], |r| r.get::<_, String>(0))?;
    Ok(paths.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().map(PathBuf::from).collect())
}

fn query_active_branches_elsewhere(db: &Connection, id: i64) -> Result<Vec<String>> {
    let mut active_stmt = db.prepare(
        "SELECT DISTINCT sp.branch FROM session_projects sp
         JOIN sessions s ON s.id = sp.session_id
         WHERE s.id != ?1 AND s.settled = 0 AND s.archived = 0 AND sp.branch IS NOT NULL
         UNION
         SELECT DISTINCT t.branch FROM turns t
         JOIN sessions s ON s.id = t.session_id
         WHERE s.id != ?1 AND s.settled = 0 AND s.archived = 0 AND t.branch IS NOT NULL",
    )?;
    Ok(active_stmt.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
}

fn query_made_project_rows(db: &Connection, id: i64) -> Result<Vec<(i64, String)>> {
    let mut sp_stmt = db.prepare(
        "SELECT position, coalesce(origin, path) FROM session_projects
         WHERE session_id = ?1 AND made != 0 ORDER BY position",
    )?;
    Ok(sp_stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
}

fn query_made_pr_links(db: &Connection, id: i64) -> Result<Vec<(String, u64, String, String)>> {
    let mut links_stmt = db.prepare(
        "SELECT repo, number, state, coalesce(head_sha, '') FROM session_github_links
         WHERE session_id = ?1 AND kind = 'pull_request' AND state IN ('merged', 'open')",
    )?;
    Ok(links_stmt
        .query_map([id], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

fn query_turn_branches(db: &Connection, id: i64, pos: i64) -> Result<Vec<String>> {
    let mut turn_stmt = db.prepare(
        "SELECT DISTINCT branch FROM turns
         WHERE session_id = ?1 AND position = ?2 AND branch IS NOT NULL",
    )?;
    Ok(turn_stmt.query_map(params![id, pos], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
}

fn build_made_places(db: &Connection, id: i64, session_key: &str) -> Result<Vec<RawMadePlace>> {
    let held_elsewhere = query_active_branches_elsewhere(db, id)?;
    let rows = query_made_project_rows(db, id)?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let links = query_made_pr_links(db, id)?;
    let own_branch = session_key.to_owned();
    let mut places = Vec::new();
    for (pos, raw_folder) in rows {
        let mut branches = Vec::new();
        if !held_elsewhere.contains(&own_branch) {
            branches.push(own_branch.clone());
        }
        for b in query_turn_branches(db, id, pos)? {
            if !b.is_empty() && !held_elsewhere.contains(&b) && !branches.contains(&b) {
                branches.push(b);
            }
        }
        places.push(RawMadePlace {
            folder: PathBuf::from(raw_folder),
            branches,
            links: links.clone(),
            held_elsewhere: held_elsewhere.clone(),
        });
    }
    Ok(places)
}

fn query_settled_to_tidy(db: &Connection) -> Result<Vec<SessionId>> {
    let mut of = db.prepare(
        "SELECT COALESCE(s.public_id, 'w' || s.id) FROM sessions s
         JOIN session_projects sp ON sp.session_id = s.id
         WHERE (s.settled != 0 OR s.archived != 0)
           AND s.state IN ('done', 'stopped')
           AND ((sp.origin IS NOT NULL AND sp.branch IS NOT NULL) OR sp.made != 0)
         GROUP BY s.id
         ORDER BY s.id DESC",
    )?;
    let ids = of.query_map([], |r| Ok(SessionId(r.get(0)?)))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

fn query_sessions_for_head(db: &Connection, head_sha: &str) -> Result<Vec<SessionId>> {
    let mut of = db.prepare(
        "SELECT DISTINCT COALESCE(s.public_id, 'w' || s.id) FROM turns AS t
         JOIN sessions AS s ON s.id = t.session_id
         WHERE t.head = ?1
           AND (s.settled != 0 OR s.settled_turns IS NULL OR t.turn > s.settled_turns)",
    )?;
    let ids = of.query_map([head_sha], |r| Ok(SessionId(r.get(0)?)))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

fn query_worktrees_where(db: &Connection, id: i64, unless: &str) -> Result<Vec<Worktree>> {
    let mut of = db.prepare(&format!(
        "SELECT path, origin, branch, made FROM session_projects AS mine
         WHERE session_id = ?1 AND origin IS NOT NULL AND branch IS NOT NULL {unless} ORDER BY position"
    ))?;
    let found = of.query_map([id], parse_worktree_row)?;
    Ok(found.collect::<rusqlite::Result<_>>()?)
}

fn parse_worktree_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Worktree> {
    Ok(Worktree {
        at: PathBuf::from(row.get::<_, String>(0)?),
        origin: PathBuf::from(row.get::<_, String>(1)?),
        branch: row.get(2)?,
        made: row.get(3)?,
    })
}

fn apply_cleared_worktree(tx: &Transaction<'_>, at: &str, origin: &str, branch_gone: bool) -> Result<Vec<Event>> {
    tx.execute("UPDATE turns SET path = ?2 WHERE path = ?1", params![at, origin])?;
    if !branch_gone {
        return Ok(Vec::new());
    }
    // The session keeps its folder and origin: its agent's conversation is kept by the folder it
    // began in, and going on makes the worktree there again on a branch of the session's own from
    // the trunk. Clearing `branch` while settled drops the deleted branch from summaries and skips
    // redundant tidy/poll passes until the session goes on.
    let mut sessions: Vec<i64> = tx
        .prepare(
            "UPDATE session_projects SET branch = NULL, made = 1
             WHERE path = ?1 AND origin = ?2 AND branch IS NOT NULL
             RETURNING session_id",
        )?
        .query_map(params![at, origin], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    sessions.sort_unstable();
    sessions.dedup();
    sessions.into_iter().map(|id| changed(tx, id)).collect()
}

fn query_session_turns(db: &Connection, id: i64) -> Result<u64> {
    let turns: i64 = db.query_row("SELECT turns FROM sessions WHERE id = ?1", [id], |row| row.get(0))?;
    Ok(turns as u64)
}

fn query_turn_said(db: &Connection, id: i64, turn: u64) -> Result<String> {
    let opening: String =
        db.query_row("SELECT coalesce(asked, title) FROM sessions WHERE id = ?1", [id], |row| row.get(0))?;
    if turn <= 1 {
        return Ok(opening);
    }
    let live = as_it_stands(query_items_after(db, id, None)?);
    let mut by_turn: HashMap<u64, Vec<String>> = HashMap::from([(1, vec![opening])]);
    let mut current_turn = 1_u64;
    let mut turn_answered = false;
    let mut last_unanswered_turn: Option<u64> = None;
    for timed in live {
        match timed.item {
            Item::Message { turn: msg_turn, .. } => {
                if let Some(prev) = last_unanswered_turn.take()
                    && prev != msg_turn
                    && !by_turn.contains_key(&msg_turn)
                    && let Some(said) = by_turn.remove(&prev)
                {
                    by_turn.insert(msg_turn, said);
                }
                current_turn = current_turn.max(msg_turn);
                turn_answered = true;
            }
            Item::Compacted { .. } => {
                last_unanswered_turn = None;
                current_turn = current_turn.saturating_add(1);
                turn_answered = true;
            }
            Item::Said { delivery, text, .. } => {
                let target_turn = match delivery {
                    Some(d) if d.turn > 0 => {
                        current_turn = d.turn;
                        turn_answered = false;
                        last_unanswered_turn = Some(d.turn);
                        d.turn
                    }
                    _ => {
                        if turn_answered || current_turn == 1 && !by_turn.contains_key(&2) {
                            current_turn = current_turn.saturating_add(1);
                            turn_answered = false;
                        }
                        last_unanswered_turn = Some(current_turn);
                        current_turn
                    }
                };
                by_turn.entry(target_turn).or_default().push(text);
            }
            _ => {}
        }
    }
    if let Some(parts) = by_turn.remove(&turn) {
        return Ok(parts.join("\n\n"));
    }
    if let Some(unanswered) = last_unanswered_turn.filter(|&u| u < turn)
        && let Some(parts) = by_turn.remove(&unanswered)
    {
        return Ok(parts.join("\n\n"));
    }
    Ok(String::new())
}

fn query_session_places(db: &Connection, id: i64) -> Result<Vec<Kept>> {
    let mut of =
        db.prepare("SELECT position, name, path FROM session_projects WHERE session_id = ?1 ORDER BY position")?;
    let places = of.query_map([id], parse_place_row)?;
    Ok(places.collect::<rusqlite::Result<_>>()?)
}

fn parse_place_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Kept> {
    Ok(Kept {
        position: row.get::<_, i64>(0)? as u32,
        name: row.get(1)?,
        path: PathBuf::from(row.get::<_, String>(2)?),
        before: String::new(),
        after: None,
        shown: None,
        files: 0,
    })
}

fn insert_turn_before(db: &Connection, id: i64, turn: u64, said: Option<u64>, kept: &Kept) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO turns (session_id, turn, position, name, path, before, said)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            id,
            turn as i64,
            kept.position,
            kept.name,
            kept.path.to_string_lossy(),
            kept.before,
            said.map(|said| said as i64)
        ],
    )?;
    Ok(())
}

fn update_turn_after(db: &Connection, id: i64, turn: u64, position: u32, left: &Left) -> Result<()> {
    db.execute(
        "UPDATE turns SET after = ?4, files = ?5, branch = ?6, head = ?7, shown = NULL
         WHERE session_id = ?1 AND turn = ?2 AND position = ?3",
        params![id, turn as i64, position, left.after, left.files, left.branch, left.head],
    )?;
    Ok(())
}

fn query_session_landings(db: &Connection, id: i64) -> Result<Vec<Landing>> {
    let mut of = db.prepare(
        "SELECT t.path, t.branch, t.head FROM turns AS t
         JOIN sessions AS s ON s.id = t.session_id
         WHERE t.session_id = ?1 AND t.branch IS NOT NULL AND t.head IS NOT NULL
           AND t.turn > coalesce(s.settled_turns, 0)
           AND t.turn = (SELECT max(turn) FROM turns WHERE session_id = t.session_id AND position = t.position
                         AND turn > coalesce(s.settled_turns, 0) AND branch IS NOT NULL)
           AND EXISTS (SELECT 1 FROM turns WHERE session_id = t.session_id AND position = t.position
                       AND turn > coalesce(s.settled_turns, 0) AND files > 0)
           AND NOT EXISTS (SELECT 1 FROM turns AS old WHERE old.session_id = t.session_id
                           AND old.position = t.position AND old.turn <= coalesce(s.settled_turns, 0)
                           AND old.head = t.head)
         ORDER BY t.position",
    )?;
    let landed = of.query_map([id], |row| {
        Ok(Landing { path: PathBuf::from(row.get::<_, String>(0)?), branch: row.get(1)?, head: row.get(2)? })
    })?;
    Ok(landed.collect::<rusqlite::Result<_>>()?)
}

fn query_unsettled_sessions(db: &Connection) -> Result<Vec<SessionId>> {
    let mut of = db.prepare(
        "SELECT COALESCE(public_id, 'w' || id) FROM sessions AS s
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

fn query_kept_turns(db: &Connection, id: i64, turn: Option<u64>) -> Result<Vec<(u64, Kept)>> {
    let mut of = db.prepare(
        "SELECT turn, position, name, path, before, after, files, shown FROM turns
         WHERE session_id = ?1 AND (turn = ?2 OR (?2 IS NULL AND (files > 0 OR shown IS NOT NULL)))
         ORDER BY turn DESC, position",
    )?;
    let kept = of.query_map(params![id, turn.map(|t| t as i64)], parse_kept_turn_row)?;
    Ok(kept.collect::<rusqlite::Result<_>>()?)
}

/// What the latest turn that left any file changed did.
fn query_latest_changes(db: &Connection, id: i64) -> Result<Option<Changes>> {
    let mut left = query_kept_turns(db, id, None)?;
    left.retain(|(_, kept)| kept.files > 0);
    let Some(turn) = left.first().map(|(turn, _)| *turn) else { return Ok(None) };
    left.retain(|(of, _)| *of == turn);
    Ok(Some(Changes {
        turn,
        files: left.iter().map(|(_, kept)| kept.files).sum(),
        projects: left.into_iter().map(|(_, kept)| kept.name).collect(),
    }))
}

fn parse_kept_turn_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(u64, Kept)> {
    Ok((
        row.get::<_, i64>(0)? as u64,
        Kept {
            position: row.get::<_, i64>(1)? as u32,
            name: row.get(2)?,
            path: PathBuf::from(row.get::<_, String>(3)?),
            before: row.get(4)?,
            after: row.get(5)?,
            files: row.get::<_, i64>(6)? as u32,
            shown: row.get(7)?,
        },
    ))
}

fn update_session_column_if_changed(
    db: &mut Connection,
    id: i64,
    column: &str,
    value: Option<&str>,
) -> Result<Option<Event>> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let sql = format!("UPDATE sessions SET {column} = ?2 WHERE id = ?1 AND {column} IS NOT ?2");
    if tx.execute(&sql, params![id, value])? == 0 {
        return Ok(None);
    }
    let event = changed(&tx, id)?;
    tx.commit()?;
    Ok(Some(event))
}

fn query_session_json_vec<T: serde::de::DeserializeOwned>(db: &Connection, id: i64, column: &str) -> Result<Vec<T>> {
    let sql = format!("SELECT {column} FROM sessions WHERE id = ?1");
    let kept: Option<Option<String>> = db.query_row(&sql, [id], |row| row.get(0)).optional()?;
    Ok(kept.flatten().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default())
}

fn query_session_opt_text(db: &Connection, id: i64, column: &str) -> Result<Option<String>> {
    let sql = format!("SELECT {column} FROM sessions WHERE id = ?1");
    Ok(db.query_row(&sql, [id], |row| row.get(0)).optional()?.flatten())
}

fn updated_preferences(before: &[Chosen], option: &str, value: Option<&str>) -> Option<Vec<Chosen>> {
    let mut now: Vec<Chosen> = before.iter().filter(|chosen| chosen.id != option).cloned().collect();
    if let Some(value) = value {
        now.push(Chosen { id: option.to_owned(), value: value.to_owned() });
    }
    if now.len() == before.len() && now.iter().all(|chosen| before.contains(chosen)) { None } else { Some(now) }
}

fn query_session_summary(db: &Connection, id: i64) -> Result<Option<SessionSummary>> {
    Ok(db.query_row(&format!("{SUMMARY} WHERE id = ?1"), [id], summary).optional()?)
}

fn query_session_hops(db: &Connection, id: i64) -> Result<u32> {
    let hops: Option<i64> =
        db.query_row("SELECT hops FROM sessions WHERE id = ?1", [id], |row| row.get(0)).optional()?;
    Ok(hops.unwrap_or(0) as u32)
}

fn query_session_opening_text(db: &Connection, id: i64) -> Result<String> {
    Ok(db.query_row("SELECT coalesce(asked, title) FROM sessions WHERE id = ?1", [id], |row| row.get(0))?)
}

fn initial_attachments(mut files: Vec<HandedFile>, history: &[Timed]) -> Vec<HandedFile> {
    if files.is_empty() {
        return files;
    }
    for timed in history {
        if let Item::Said { files: later, .. } = &timed.item {
            for file in later {
                if let Some(i) = files.iter().rposition(|f| f == file) {
                    files.remove(i);
                }
            }
        }
    }
    files
}

fn find_point_for_seq(items: &[Timed], of: u64) -> Option<Point> {
    items.iter().rev().find_map(|timed| match &timed.item {
        Item::Point { of: at, point } if *at == of => Some(point.clone()),
        _ => None,
    })
}

fn has_said_at_seq(conversation: &[Timed], to: u64) -> bool {
    conversation.iter().any(|timed| timed.seq.0 == to && matches!(timed.item, Item::Said { .. }))
}

fn query_looked_at(db: &Connection, id: i64) -> Result<Vec<HandedFile>> {
    let mut stmt = db.prepare_cached(
        "SELECT json_extract(body, '$.file') FROM items
         WHERE session_id = ?1 AND substr(body, 1, 17) = '{\"item\":\"picture\"'",
    )?;
    let kept = stmt.query_map([id], |row| row.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(kept.iter().filter_map(|file| serde_json::from_str(file).ok()).collect())
}

fn query_picture_owner(db: &Connection, id: i64, at: &str, name: &str) -> Result<Option<SessionId>> {
    let Some(raw_owner) = at.strip_prefix("shown-") else { return Ok(None) };
    let owner_session = SessionId(raw_owner.to_owned());
    if !owner_session.is_valid() {
        return Ok(None);
    }
    let Some(owner) = lookup_row(db, &owner_session)? else { return Ok(None) };
    let kept: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM inherited_pictures WHERE session_id = ?1 AND owner = ?2 AND name = ?3)",
        params![id, owner, name],
        |r| r.get(0),
    )?;
    Ok(kept.then_some(owner_session))
}

fn filter_fork_items(history: Vec<Timed>, before: Option<u64>) -> Vec<Timed> {
    as_it_stands(history).into_iter().filter(|timed| before.is_none_or(|before| timed.seq.0 < before)).collect()
}

fn max_message_turn(kept: &[Timed]) -> u64 {
    kept.iter()
        .filter_map(|timed| match timed.item {
            Item::Message { turn, .. } => Some(turn),
            _ => None,
        })
        .max()
        .unwrap_or(1)
}

#[allow(clippy::too_many_arguments)]
fn insert_forked_session(
    tx: &Transaction<'_>,
    source: i64,
    says: &str,
    turns: u64,
    agent_session: &str,
    kept: &[Timed],
    attachments: &[HandedFile],
    pictures: &[(i64, String)],
) -> Result<i64> {
    let now = now_ms();
    let public_id = alloc_public_id(tx)?;
    let (raw_title, raw_asked): (String, Option<String>) = tx
        .query_row("SELECT title, asked FROM sessions WHERE id = ?1", [source], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .context("That session is no longer on this host.")?;
    // A user-forked session is an independent local session, not a live bot-bridge thread; strip
    // any leading `[Plugin `<id>`]` wire prefix from its title and opening `asked` metadata so it
    // does not inherit the parent's plugin origin or fold into the bot's sidebar thread.
    let fork_title = icebow_proto::clean_message_text(&raw_title).to_owned();
    let fork_asked = icebow_proto::clean_message_text(raw_asked.as_deref().unwrap_or(&raw_title)).to_owned();
    let made = tx.execute(
        "INSERT INTO sessions (public_id, title, asked, state, says, updated_ms, turns, agent, agents, since_ms, agent_choice, hops,
             created_ms, agent_session, forks, items, attached, title_settled)
         SELECT ?8, ?9, ?10, 'done', ?2, ?3, ?4, agent, agents, ?3, agent_choice, 0, ?3, ?5, forks, ?6, ?7, 1
         FROM sessions WHERE id = ?1",
        params![
            source,
            says,
            now,
            turns as i64,
            agent_session,
            kept.len() as i64,
            serde_json::to_string(attachments)?,
            public_id.0,
            fork_title,
            fork_asked,
        ],
    )?;
    if made == 0 {
        bail!("That session is no longer on this host.")
    }
    let id = tx.last_insert_rowid();
    copy_forked_relations(tx, source, id, kept, pictures)?;
    Ok(id)
}

fn copy_forked_relations(
    tx: &Transaction<'_>,
    source: i64,
    id: i64,
    kept: &[Timed],
    pictures: &[(i64, String)],
) -> Result<()> {
    tx.execute(
        "INSERT INTO session_projects (session_id, position, name, path, origin, branch, made)
         SELECT ?2, position, name, path, origin, branch, made FROM session_projects WHERE session_id = ?1",
        params![source, id],
    )?;
    tx.execute(
        "INSERT INTO session_untold (session_id, text, before_waits)
         SELECT ?2, text, before_waits FROM session_untold WHERE session_id = ?1",
        params![source, id],
    )?;
    for (owner, name) in pictures {
        tx.execute(
            "INSERT OR IGNORE INTO inherited_pictures (session_id, owner, name) VALUES (?1, ?2, ?3)",
            params![id, owner, name],
        )?;
    }
    for (place, timed) in kept.iter().enumerate() {
        tx.execute(
            "INSERT INTO items (session_id, seq, body, at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![id, place as i64 + 1, serde_json::to_string(&timed.item)?, timed.at as i64],
        )?;
    }
    Ok(())
}

fn bump_running_item(tx: &Transaction<'_>, id: i64, says: Option<&str>) -> Result<Option<Seq>> {
    Ok(tx
        .query_row(
            "UPDATE sessions SET items = items + 1, updated_ms = ?3,
             says = CASE state WHEN 'waiting' THEN says ELSE coalesce(?2, says) END
             WHERE id = ?1 AND state IN ('running', 'waiting') RETURNING items",
            params![id, says, now_ms()],
            seq,
        )
        .optional()?)
}

fn bump_any_item(tx: &Transaction<'_>, id: i64) -> Result<Option<Seq>> {
    Ok(tx
        .query_row(
            "UPDATE sessions SET items = items + 1, updated_ms = ?2 WHERE id = ?1 RETURNING items",
            params![id, now_ms()],
            seq,
        )
        .optional()?)
}

fn record_steered_items(
    tx: &Transaction<'_>,
    id: i64,
    before: Option<&Item>,
    mut said: Item,
    hops: u32,
    queued: Option<&str>,
) -> Result<Option<Vec<Timed>>> {
    let mut held_after = None;
    if let Some(queued) = queued {
        let mut held = held_in(tx, id)?;
        if held.first().and_then(|entry| entry["id"].as_str()) != Some(queued) {
            return Ok(None);
        }
        held.remove(0);
        held_after = Some(held);
    }
    let added = 1 + i64::from(before.is_some());
    let sql = if queued.is_some() {
        "UPDATE sessions SET items = items + ?4, updated_ms = ?2, hops = ?3, stall_warning = NULL, title_settled = 1
         WHERE id = ?1 AND state = 'running' RETURNING items, turns"
    } else {
        "UPDATE sessions SET items = items + ?4, updated_ms = ?2, hops = ?3, stall_warning = NULL, title_settled = 1
         WHERE id = ?1 AND state IN ('running', 'waiting') RETURNING items, turns"
    };
    let updated: Option<(Seq, i64)> =
        tx.query_row(sql, params![id, now_ms(), hops, added], |row| Ok((seq(row)?, row.get(1)?))).optional()?;
    let Some((place, turn)) = updated else { return Ok(None) };
    if let (Some(queued), Some(held)) = (queued, held_after) {
        let Item::Said { delivery, .. } = &mut said else { bail!("Only a message can leave the queue.") };
        *delivery = Some(icebow_proto::Delivery { held: queued.to_owned(), turn: turn as u64 });
        write_held(tx, id, &held)?;
    }
    let mut recorded = Vec::with_capacity(added as usize);
    if let Some(before) = before {
        recorded.push(put(tx, id, Seq(place.0 - 1), before)?);
    }
    recorded.push(put(tx, id, place, &said)?);
    if matches!(&said, Item::Said { from: None, .. }) {
        tx.execute(
            "INSERT OR IGNORE INTO session_steers (session_id, seq, saw_step_done) VALUES (?1, ?2, 0)",
            params![id, place.0 as i64],
        )?;
    }
    Ok(Some(recorded))
}

/// Advances mid-turn steer tracking as the agent finishes steps and emits post-step responses.
fn advance_session_steers(tx: &Transaction<'_>, id: i64, place: Seq, item: &Item) -> Result<()> {
    match item {
        Item::Step { moment: false, detail: Some(detail), .. }
            if matches!(detail.status, StepStatus::Done | StepStatus::Failed)
                && detail.kind != Some(StepKind::Subagent) =>
        {
            tx.execute(
                "UPDATE session_steers SET saw_step_done = 1 WHERE session_id = ?1 AND seq < ?2 AND saw_step_done = 0",
                params![id, place.0 as i64],
            )?;
        }
        Item::Note { text } if !text.trim().is_empty() => {
            tx.execute(
                "DELETE FROM session_steers WHERE session_id = ?1 AND seq < ?2 AND saw_step_done != 0",
                params![id, place.0 as i64],
            )?;
        }
        Item::Proposal { .. } => {
            tx.execute(
                "DELETE FROM session_steers WHERE session_id = ?1 AND seq < ?2 AND saw_step_done != 0",
                params![id, place.0 as i64],
            )?;
        }
        _ => {}
    }
    Ok(())
}

fn enter_waiting_state(tx: &Transaction<'_>, id: i64, request: &Request, says: &str) -> Result<Option<Option<String>>> {
    let before: Option<(String, String)> = tx
        .query_row("SELECT state, says FROM sessions WHERE id = ?1 AND state IN ('running', 'done')", [id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?;
    let Some((state, said)) = before else { return Ok(None) };
    tx.execute(
        "UPDATE sessions SET state = 'waiting', request = ?2, says = ?3, updated_ms = ?4,
         stall_warning = NULL,
         settled = 0, settled_turns = CASE WHEN settled != 0 THEN turns ELSE settled_turns END, archived = 0
         WHERE id = ?1",
        params![id, serde_json::to_string(request)?, says, now_ms()],
    )?;
    Ok(Some((state == "done").then_some(said)))
}

fn apply_request_answer(
    tx: &Transaction<'_>,
    id: i64,
    request: &str,
    said: &str,
    detail: Option<StepDetail>,
    then: Then<'_>,
) -> Result<Option<Vec<Timed>>> {
    let asked: Option<String> = tx
        .query_row("SELECT request FROM sessions WHERE id = ?1 AND state = 'waiting'", [id], |row| row.get(0))
        .optional()?
        .flatten();
    let Some(answered) = asked.and_then(|raw| serde_json::from_str::<Request>(&raw).ok()).filter(|a| a.id == request)
    else {
        return Ok(None);
    };
    let (state, next_req, says) = resolve_then_transition(said, then)?;
    let items: Vec<Item> = answered
        .plan
        .map(|text| Item::Proposal { text })
        .into_iter()
        .chain([Item::Step { text: said.to_owned(), moment: true, detail }])
        .collect();
    let last = tx.query_row(
        "UPDATE sessions SET state = ?2, request = ?3, says = ?4, updated_ms = ?5, items = items + ?6
         WHERE id = ?1 RETURNING items",
        params![id, state, next_req, says, now_ms(), items.len() as i64],
        seq,
    )?;
    let first = last.0 + 1 - items.len() as u64;
    let timed = (first..).zip(&items).map(|(place, item)| put(tx, id, Seq(place), item)).collect::<Result<_>>()?;
    Ok(Some(timed))
}

fn resolve_then_transition<'a>(said: &str, then: Then<'a>) -> Result<(&'static str, Option<String>, String)> {
    Ok(match then {
        Then::Asks(next, says) => ("waiting", Some(serde_json::to_string(next)?), says.to_owned()),
        Then::GoesOn => {
            let trimmed = said.trim_end();
            let sep = if trimmed.ends_with(['.', '?', '!']) { " " } else { ". " };
            ("running", None, format!("{trimmed}{sep}Going on"))
        }
        Then::Rests(says) => ("done", None, says.to_owned()),
    })
}

fn set_resting_prediction(tx: &Transaction<'_>, id: i64, next: Option<&str>) -> Result<bool> {
    let now = tx.execute(
        "UPDATE sessions SET next = ?2 WHERE id = ?1 AND state = 'done' AND next IS NOT ?2",
        params![id, next],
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
        .query_row("SELECT archived, role_meta FROM sessions WHERE id = ?1", [id], |row| Ok((row.get(0)?, row.get(1)?)))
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

fn insert_session_child(db: &Connection, parent: i64, host: &str, child: &str) -> Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO session_children (parent_session_id, child_host, child_session) VALUES (?1, ?2, ?3)",
        params![parent, host, child],
    )?;
    Ok(())
}

fn query_session_children(db: &Connection, parent: i64) -> Result<Vec<(HostId, SessionId)>> {
    let mut of = db.prepare(
        "SELECT child_host, child_session FROM session_children WHERE parent_session_id = ?1 ORDER BY child_host, child_session",
    )?;
    let found = of.query_map([parent], |r| Ok((HostId(r.get(0)?), SessionId(r.get(1)?))))?;
    Ok(found.collect::<rusqlite::Result<_>>()?)
}

fn query_role_children(db: &Connection, parent: i64) -> Result<Vec<SessionId>> {
    let mut of = db.prepare(
        "SELECT COALESCE(s.public_id, 'w' || r.child_session_id)
         FROM session_roles r
         LEFT JOIN sessions s ON s.id = r.child_session_id
         WHERE r.parent_session_id = ?1 AND r.remote_host = ''
         ORDER BY r.role",
    )?;
    let found = of.query_map([parent], |r| Ok(SessionId(r.get(0)?)))?;
    Ok(found.collect::<rusqlite::Result<_>>()?)
}

fn query_has_human_said(db: &Connection, id: i64) -> Result<bool> {
    let found: i64 = db.query_row(
        "SELECT EXISTS (
            SELECT 1 FROM items
            WHERE session_id = ?1
              AND json_extract(body, '$.item') = 'said'
              AND json_extract(body, '$.from') IS NULL
        )",
        [id],
        |r| r.get(0),
    )?;
    Ok(found != 0)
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
        tx.execute("DELETE FROM session_steers WHERE session_id = ?1", [id])?;
    }
    Ok(ended > 0)
}

fn query_items_after(db: &Connection, id: i64, cursor: Option<Seq>) -> Result<Vec<Timed>> {
    let mut after = db.prepare("SELECT seq, at_ms, body FROM items WHERE session_id = ?1 AND seq > ?2 ORDER BY seq")?;
    let rows = after.query_map(params![id, cursor.map_or(0, |s| s.0 as i64)], parse_timed_item_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn parse_timed_item_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Timed> {
    let place = seq(row)?;
    let at: i64 = row.get(1)?;
    let body: String = row.get(2)?;
    Ok(Timed { seq: place, at: at as u64, item: serde_json::from_str(&body).unwrap_or(Item::Unknown) })
}

fn wake_done_session(tx: &Transaction<'_>, id: i64, says: &str) -> Result<bool> {
    let now = tx.execute(
        "UPDATE sessions SET state = 'running', settled = 0,
         settled_turns = CASE WHEN settled != 0 THEN turns ELSE settled_turns END,
         next = NULL, says = ?2, updated_ms = ?3, since_ms = ?3
         WHERE id = ?1 AND state = 'done'",
        params![id, says, now_ms()],
    )?;
    Ok(now > 0)
}

/// Stops the sessions whose turns ran, saying `says`, and names them.
fn interrupt_running_sessions(tx: &Transaction<'_>, says: &str) -> Result<(Vec<Interrupted>, bool)> {
    let mut running = tx.prepare(
        "SELECT COALESCE(public_id, 'w' || id), updated_ms, state = 'running' FROM sessions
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

const MAX_DRAFT_ORIGIN_BYTES: usize = 128;

fn truncate_draft_origin(origin: &str) -> &str {
    let trimmed = origin.trim();
    if trimmed.len() <= MAX_DRAFT_ORIGIN_BYTES {
        return trimmed;
    }
    let mut end = MAX_DRAFT_ORIGIN_BYTES;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    &trimmed[..end]
}
