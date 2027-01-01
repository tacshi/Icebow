//! The repositories of a session as each of its turns found and left them.

use std::path::PathBuf;

use anyhow::Result;
use icebow_proto::{Changes, Event, GitWork, SessionId};
use rusqlite::{Connection, params};

use crate::store::{Store, places::Kept};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LeftOver {
    /// The files with that taken away, when they are not as the last turn left them.
    pub shown: Option<String>,
    /// How many files the last turn changed that still are.
    pub of_turn: u32,
    /// How many files all turns together changed that still are.
    pub in_all: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Left {
    pub after: String,
    pub files: u32,
    pub branch: Option<String>,
    pub head: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Landing {
    pub path: PathBuf,
    pub branch: String,
    pub head: String,
}

impl Store {
    pub(crate) fn turn(&self, session: &SessionId) -> Result<u64> {
        let id = self.row(session)?;
        let turns: i64 = self.db.query_row("SELECT turns FROM sessions WHERE id = ?1", [id], |row| row.get(0))?;
        Ok(turns as u64)
    }

    /// Keeps how a repository was as `turn` began, with the message `said` that began it.
    pub(crate) fn keep_before(&mut self, session: &SessionId, turn: u64, said: Option<u64>, kept: &Kept) -> Result<()> {
        let id = self.row(session)?;
        self.db.execute(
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

    /// The repositories as each turn found and left them, from the turn the message `said` began on,
    /// the earliest first: empty when that message began none. One that went on by itself counts from
    /// when it did: what the person wrote while it rested is not its work.
    pub(crate) fn kept_from(&self, session: &SessionId, said: u64) -> Result<Vec<Kept>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut of = self.db.prepare_cached(
            "SELECT turn, position, name, path, before, after, files, shown FROM turns
             WHERE session_id = ?1 AND turn >= (SELECT min(turn) FROM turns WHERE session_id = ?1 AND said = ?2)
             ORDER BY turn, position",
        )?;
        let kept = of.query_map(params![id, said as i64], parse_kept_turn_row)?;
        Ok(kept.map(|row| row.map(|(_, kept)| kept)).collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn keep_after(&mut self, session: &SessionId, turn: u64, position: u32, left: &Left) -> Result<()> {
        let id = self.row(session)?;
        self.db.execute(
            "UPDATE turns SET after = ?4, files = ?5, branch = ?6, head = ?7, shown = NULL
             WHERE session_id = ?1 AND turn = ?2 AND position = ?3",
            params![id, turn as i64, position, left.after, left.files, left.branch, left.head],
        )?;
        Ok(())
    }

    /// Notes that the files are again as they were before the turn the message `said` began: that
    /// turn, and all after it, changed nothing that is left, and the next go on from there.
    pub(crate) fn took_back(&mut self, session: &SessionId, said: u64) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        self.db.execute(
            "WITH back AS (SELECT turn, position, path, before FROM turns AS t
                           WHERE session_id = ?1
                             AND turn >= (SELECT min(turn) FROM turns WHERE session_id = ?1 AND said = ?2)),
                  was AS (SELECT position, path, before, min(turn) AS turn FROM back GROUP BY position, path)
             UPDATE turns SET before = was.before, after = was.before, files = 0, shown = NULL FROM was
             WHERE session_id = ?1 AND turns.turn >= was.turn AND turns.position = was.position AND turns.path = was.path",
            params![id, said as i64],
        )?;
        let changes = Self::query_latest_changes(&self.db, id)?;
        let changes = changes.map(|changes| serde_json::to_string(&changes)).transpose()?;
        self.keep_column(session, "changes", changes.as_deref())
    }

    /// The repository at `position` as each turn found and left it, the latest first.
    pub(crate) fn kept_at(&self, session: &SessionId, position: u32) -> Result<Vec<(u64, Kept)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut of = self
            .db
            .prepare_cached(&format!("{KEPT_TURNS} WHERE session_id = ?1 AND position = ?2 ORDER BY turn DESC"))?;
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
        let elsewhere = Self::query_kept_turns(&self.db, id, None)?.iter().any(|(_, kept)| kept.position != position);
        let changes = if left.in_all == 0 && !elsewhere {
            Changes { turn, files: 0, projects: Vec::new() }
        } else {
            let Some(changes) = Self::query_latest_changes(&self.db, id)? else { return Ok(None) };
            changes
        };
        self.keep_column(session, "changes", Some(&serde_json::to_string(&changes)?))
    }

    pub(crate) fn kept(&self, session: &SessionId, turn: Option<u64>) -> Result<Vec<(u64, Kept)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        Self::query_kept_turns(&self.db, id, turn)
    }

    pub(crate) fn changes(&mut self, session: &SessionId, changes: &Changes) -> Result<Option<Event>> {
        self.keep_column(session, "changes", Some(&serde_json::to_string(changes)?))
    }

    pub(crate) fn landings(&self, session: &SessionId) -> Result<Vec<Landing>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut of = self.db.prepare_cached(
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

    /// Keeps what waits to be committed or pushed in `repositories`, all those `session` works in.
    pub(crate) fn set_git_work(&mut self, session: &SessionId, repositories: &[GitWork]) -> Result<Option<Event>> {
        let encoded = GitWork::together(repositories).as_ref().map(serde_json::to_string).transpose()?;
        self.keep_column(session, "git_work", encoded.as_deref())
    }

    /// Distinct `head_sha` values from merged pull requests linked to `session`, used to avoid
    /// re-offering squash-merged branches as unpushed after their remote ref is pruned.
    pub(crate) fn merged_pr_heads(&self, session: &SessionId) -> Result<Vec<String>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut stmt = self.db.prepare_cached(
            "SELECT DISTINCT head_sha FROM session_github_links
             WHERE session_id = ?1 AND kind = 'pull_request' AND lower(state) = 'merged'
               AND head_sha IS NOT NULL AND head_sha != ''",
        )?;
        let rows = stmt.query_map([id], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn sessions_for_head(&self, head_sha: &str) -> Result<Vec<SessionId>> {
        if head_sha.is_empty() {
            return Ok(Vec::new());
        }
        let mut of = self.db.prepare_cached(
            "SELECT DISTINCT s.public_id FROM turns AS t
             JOIN sessions AS s ON s.id = t.session_id
             WHERE t.head = ?1
               AND (s.settled != 0 OR s.settled_turns IS NULL OR t.turn > s.settled_turns)",
        )?;
        let ids = of.query_map([head_sha], |r| Ok(SessionId(r.get(0)?)))?;
        Ok(ids.collect::<rusqlite::Result<_>>()?)
    }

    fn query_kept_turns(db: &Connection, id: i64, turn: Option<u64>) -> Result<Vec<(u64, Kept)>> {
        let mut of = db.prepare_cached(&format!(
            "{KEPT_TURNS} WHERE session_id = ?1 AND (turn = ?2 OR (?2 IS NULL AND (files > 0 OR shown IS NOT NULL)))
             ORDER BY turn DESC, position"
        ))?;
        let kept = of.query_map(params![id, turn.map(|t| t as i64)], parse_kept_turn_row)?;
        Ok(kept.collect::<rusqlite::Result<_>>()?)
    }

    /// What the latest turn that left any file changed did.
    fn query_latest_changes(db: &Connection, id: i64) -> Result<Option<Changes>> {
        let mut left = Self::query_kept_turns(db, id, None)?;
        left.retain(|(_, kept)| kept.files > 0);
        let Some(turn) = left.first().map(|(turn, _)| *turn) else { return Ok(None) };
        left.retain(|(of, _)| *of == turn);
        Ok(Some(Changes {
            turn,
            files: left.iter().map(|(_, kept)| kept.files).sum(),
            projects: left.into_iter().map(|(_, kept)| kept.name).collect(),
        }))
    }
}

/// The repositories as turns found and left them. One that went on by itself counts from the turn a
/// message last began, so that what is shown of its work is all there is since the person last asked.
/// The first turn is always begun by a message, though it is kept without the number of it.
const KEPT_TURNS: &str = "SELECT turn, position, name, path,
        CASE WHEN said IS NULL AND turn > 1 THEN (
            SELECT since.before FROM turns AS since
            WHERE since.session_id = of.session_id AND since.position = of.position AND since.path = of.path
              AND since.turn <= of.turn
              AND since.turn >= coalesce((SELECT max(asked.turn) FROM turns AS asked
                                          WHERE asked.session_id = of.session_id AND asked.turn < of.turn
                                            AND asked.said IS NOT NULL), 1)
            ORDER BY since.turn LIMIT 1) ELSE before END,
        after, files, shown
    FROM turns AS of";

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
