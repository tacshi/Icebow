//! Persistent run history, gate commit tracking, quiet signaling, and human-takeover flags for
//! scheduled work (`schedule_runs` table).

use anyhow::Result;
use icebow_proto::{RunOutcome, SessionId};
use rusqlite::{Connection, OptionalExtension, params};

use super::Store;

/// Input to insert a new run row in `schedule_runs`.
#[derive(Debug, Clone)]
pub(crate) struct NewScheduleRun<'a> {
    pub schedule_id: &'a str,
    pub session_id: Option<&'a SessionId>,
    pub begun_ms: u64,
    pub ended_ms: Option<u64>,
    pub outcome: RunOutcome,
    pub detail: &'a str,
    pub summary: &'a str,
    pub commit_sha: &'a str,
}

/// One persisted row from `schedule_runs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScheduleRunRow {
    pub id: i64,
    pub schedule_id: String,
    pub session_id: Option<SessionId>,
    pub begun_ms: u64,
    pub ended_ms: Option<u64>,
    pub outcome: RunOutcome,
    pub detail: String,
    pub summary: String,
    pub commit_sha: String,
    pub quiet_reported: Option<bool>,
    pub taken_over: bool,
}

fn outcome_name(outcome: RunOutcome) -> &'static str {
    match outcome {
        RunOutcome::Running => "running",
        RunOutcome::Quiet => "quiet",
        RunOutcome::Attention => "attention",
        RunOutcome::Failed => "failed",
        RunOutcome::Skipped => "skipped",
        RunOutcome::Missed => "missed",
        RunOutcome::Unknown => "unknown",
    }
}

fn parse_outcome(name: &str) -> RunOutcome {
    match name {
        "running" => RunOutcome::Running,
        "quiet" => RunOutcome::Quiet,
        "attention" => RunOutcome::Attention,
        "failed" => RunOutcome::Failed,
        "skipped" => RunOutcome::Skipped,
        "missed" => RunOutcome::Missed,
        _ => RunOutcome::Unknown,
    }
}

fn parse_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduleRunRow> {
    let session_id: Option<String> = row.get(2)?;
    let begun_ms: i64 = row.get(3)?;
    let ended_ms: Option<i64> = row.get(4)?;
    let outcome: String = row.get(5)?;
    let quiet_reported: Option<i64> = row.get(9)?;
    let taken_over: i64 = row.get(10)?;
    Ok(ScheduleRunRow {
        id: row.get(0)?,
        schedule_id: row.get(1)?,
        session_id: session_id.filter(|s| !s.is_empty()).map(SessionId),
        begun_ms: u64::try_from(begun_ms).unwrap_or(0),
        ended_ms: ended_ms.and_then(|ms| u64::try_from(ms).ok()),
        outcome: parse_outcome(&outcome),
        detail: row.get(6)?,
        summary: row.get(7)?,
        commit_sha: row.get(8)?,
        quiet_reported: quiet_reported.map(|v| v != 0),
        taken_over: taken_over != 0,
    })
}

const SELECT_RUNS: &str = "SELECT id, schedule_id, session_id, begun_ms, ended_ms, outcome, detail, summary, \
                           commit_sha, quiet_reported, taken_over FROM schedule_runs";
const MAX_KEPT_SCHEDULE_RUNS: i64 = 100;

fn insert_run_row(db: &Connection, run: &NewScheduleRun<'_>) -> Result<i64> {
    db.execute(
        "INSERT INTO schedule_runs (schedule_id, session_id, begun_ms, ended_ms, outcome, detail, summary, commit_sha)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            run.schedule_id,
            run.session_id.map(|s| s.0.as_str()),
            run.begun_ms as i64,
            run.ended_ms.map(|ms| ms as i64),
            outcome_name(run.outcome),
            run.detail,
            run.summary,
            run.commit_sha,
        ],
    )?;
    Ok(db.last_insert_rowid())
}

fn prune_schedule_runs_in(db: &Connection, schedule_id: &str) -> Result<()> {
    db.execute(
        "DELETE FROM schedule_runs
         WHERE schedule_id = ?1
           AND ended_ms IS NOT NULL
           AND id NOT IN (
               SELECT id FROM schedule_runs
               WHERE schedule_id = ?1
               ORDER BY begun_ms DESC, id DESC
               LIMIT ?2
           )
           AND id != COALESCE((
               SELECT id FROM schedule_runs
               WHERE schedule_id = ?1 AND commit_sha != ''
               ORDER BY begun_ms DESC, id DESC
               LIMIT 1
           ), -1)",
        params![schedule_id, MAX_KEPT_SCHEDULE_RUNS],
    )?;
    Ok(())
}

fn latest_run_for_session(db: &Connection, session: &SessionId) -> Result<Option<ScheduleRunRow>> {
    Ok(db
        .query_row(&format!("{SELECT_RUNS} WHERE session_id = ?1 ORDER BY id DESC LIMIT 1"), [&session.0], parse_row)
        .optional()?)
}

fn update_finished_run(
    db: &Connection,
    row: &ScheduleRunRow,
    ended_ms: u64,
    outcome: RunOutcome,
    detail: &str,
    summary: &str,
) -> Result<()> {
    let final_summary = if summary.trim().is_empty() { row.summary.as_str() } else { summary.trim() };
    let final_detail = if detail.trim().is_empty() { row.detail.as_str() } else { detail.trim() };
    db.execute(
        "UPDATE schedule_runs SET ended_ms = ?2, outcome = ?3, detail = ?4, summary = ?5 WHERE id = ?1",
        params![row.id, ended_ms as i64, outcome_name(outcome), final_detail, final_summary],
    )?;
    Ok(())
}

fn query_runs_for_schedule(db: &Connection, schedule_id: &str, limit: usize) -> Result<Vec<ScheduleRunRow>> {
    let mut stmt =
        db.prepare_cached(&format!("{SELECT_RUNS} WHERE schedule_id = ?1 ORDER BY begun_ms DESC, id DESC LIMIT ?2"))?;
    let rows = stmt.query_map(params![schedule_id, limit as i64], parse_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn query_recent_notable_outcomes(db: &Connection, schedule_id: &str, limit: usize) -> Result<Vec<RunOutcome>> {
    let mut stmt = db.prepare_cached(
        "SELECT outcome FROM schedule_runs
         WHERE schedule_id = ?1 AND outcome NOT IN ('skipped', 'running')
         ORDER BY begun_ms DESC, id DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![schedule_id, limit as i64], |r| {
        let name: String = r.get(0)?;
        Ok(parse_outcome(&name))
    })?;
    let mut outcomes: Vec<RunOutcome> = rows.collect::<rusqlite::Result<_>>()?;
    outcomes.reverse();
    Ok(outcomes)
}

impl Store {
    pub(crate) fn record_schedule_run(&self, run: &NewScheduleRun<'_>) -> Result<i64> {
        let row_id = insert_run_row(&self.db, run)?;
        prune_schedule_runs_in(&self.db, run.schedule_id)?;
        Ok(row_id)
    }

    pub(crate) fn open_schedule_runs(&self) -> Result<Vec<ScheduleRunRow>> {
        let mut stmt = self.db.prepare_cached(&format!("{SELECT_RUNS} WHERE ended_ms IS NULL ORDER BY id ASC"))?;
        let rows = stmt.query_map([], parse_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub(crate) fn last_schedule_commit(&self, schedule_id: &str) -> Result<Option<String>> {
        let sha: Option<String> = self
            .db
            .query_row(
                "SELECT commit_sha FROM schedule_runs
                 WHERE schedule_id = ?1 AND commit_sha != ''
                 ORDER BY begun_ms DESC, id DESC LIMIT 1",
                [schedule_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(sha)
    }

    pub(crate) fn last_schedule_summary(&self, schedule_id: &str) -> Result<Option<(u64, String)>> {
        let row: Option<(i64, String)> = self
            .db
            .query_row(
                "SELECT COALESCE(ended_ms, begun_ms), summary FROM schedule_runs
                 WHERE schedule_id = ?1 AND outcome IN ('quiet', 'attention') AND summary != ''
                 ORDER BY begun_ms DESC, id DESC LIMIT 1",
                [schedule_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.map(|(ms, summary)| (u64::try_from(ms).unwrap_or(0), summary)))
    }

    pub(crate) fn schedule_run_for_session(&self, session: &SessionId) -> Result<Option<ScheduleRunRow>> {
        latest_run_for_session(&self.db, session)
    }

    pub(crate) fn finish_schedule_run_by_session(
        &self,
        session: &SessionId,
        ended_ms: u64,
        outcome: RunOutcome,
        detail: &str,
        summary: &str,
    ) -> Result<Option<String>> {
        let Some(row) = latest_run_for_session(&self.db, session)?.filter(|r| r.ended_ms.is_none()) else {
            return Ok(None);
        };
        update_finished_run(&self.db, &row, ended_ms, outcome, detail, summary)?;
        Ok(Some(row.schedule_id))
    }

    pub(crate) fn report_schedule_quiet(&self, session: &SessionId, quiet: bool, summary: &str) -> Result<bool> {
        let Some(row) = latest_run_for_session(&self.db, session)?.filter(|r| r.ended_ms.is_none()) else {
            return Ok(false);
        };
        let summary = summary.trim();
        let kept_summary = if summary.is_empty() { row.summary.as_str() } else { summary };
        self.db.execute(
            "UPDATE schedule_runs SET quiet_reported = ?2, summary = ?3 WHERE id = ?1",
            params![row.id, i64::from(quiet), kept_summary],
        )?;
        Ok(true)
    }

    pub(crate) fn mark_schedule_run_taken_over(&self, session: &SessionId) -> Result<()> {
        self.db.execute("UPDATE schedule_runs SET taken_over = 1 WHERE session_id = ?1", [&session.0])?;
        Ok(())
    }

    pub(crate) fn schedule_runs(&self, schedule_id: &str, limit: usize) -> Result<Vec<ScheduleRunRow>> {
        query_runs_for_schedule(&self.db, schedule_id, limit)
    }

    /// Last `limit` notable outcomes (excluding routine pre-flight skips) for compact list dots,
    /// oldest-to-newest so dots read left-to-right in chronological order.
    pub(crate) fn recent_schedule_outcomes(&self, schedule_id: &str, limit: usize) -> Result<Vec<RunOutcome>> {
        query_recent_notable_outcomes(&self.db, schedule_id, limit)
    }

    pub(crate) fn delete_schedule_runs(&self, schedule_id: &str) -> Result<()> {
        self.db.execute("DELETE FROM schedule_runs WHERE schedule_id = ?1", [schedule_id])?;
        Ok(())
    }
}
