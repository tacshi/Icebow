//! What follows a session's push: the offer to watch its checks, the checks themselves, and
//! the pull request's landing. It lives on the session's row, so each change is a session change.

use std::path::{Path, PathBuf};

use anyhow::Result;
use icebow_proto::{Ci, CiState, Event, GitHubKind, GitHubLink, SessionId};
use rusqlite::{OptionalExtension, Transaction, params};

use super::Failed;
use crate::store::{
    Store,
    database::immediate_tx,
    now_ms,
    summaries::{changed, ci_from},
};

impl Store {
    /// Keeps what follows a push: an offer only while no turn runs (one made meanwhile was passed
    /// over, as if the person said no), the checks it followed at any time.
    pub(crate) fn keep_ci(&mut self, session: &SessionId, ci: &Ci, folder: &Path) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let offer = matches!(ci.state, CiState::Offered | CiState::PrOffered);
        let tx = immediate_tx(&mut self.db)?;
        if !Self::write_ci_offer_or_run(&tx, id, ci, folder, offer)? {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// What follows a push and is not followed yet, with its folder: an offer waiting for the
    /// person, or the pull request its agent was asked to open.
    pub(crate) fn ci_pending(&self, session: &SessionId) -> Result<Option<(Ci, PathBuf)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let kept: Option<(Option<String>, Option<String>)> = self
            .db
            .query_row("SELECT ci, ci_folder FROM sessions WHERE id = ?1", [id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let Some((ci, folder)) = kept else { return Ok(None) };
        let pending = ci_from(ci).filter(is_pending_ci);
        Ok(pending.zip(folder.map(PathBuf::from)))
    }

    pub(crate) fn ci(&self, session: &SessionId) -> Result<Option<Ci>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let kept = self.db.query_row("SELECT ci FROM sessions WHERE id = ?1", [id], |row| row.get(0));
        Ok(ci_from(kept.optional()?.flatten()))
    }

    /// The open pull request `session` still waits to merge, if any: its watch stays on that one.
    pub(crate) fn awaits_merge(&self, session: &SessionId) -> Option<u64> {
        let summary = self.summary(session).ok()??;
        let number = summary.pr_watch.filter(|watch| watch.auto_merge.is_some())?.number;
        let open = |l: &GitHubLink| {
            l.kind == GitHubKind::PullRequest && l.number == number && l.state.eq_ignore_ascii_case("open")
        };
        summary.links.iter().any(open).then_some(number)
    }

    pub(crate) fn ci_heard(
        &mut self,
        session: &SessionId,
        commit: &str,
        ci: Option<&Ci>,
        failed: Option<Failed<'_>>,
    ) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        if !Self::apply_ci_heard(&tx, id, commit, ci, failed)? {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Clears stale CI state (from an earlier commit or a `PrOpening` placeholder) before
    /// quietly watching a new commit on a pull request.
    pub(crate) fn clear_stale_ci(&mut self, session: &SessionId, commit: &str) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        if !Self::clear_stale_ci_in_tx(&tx, id, commit)? {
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
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        if !Self::apply_ci_appeared(&tx, id, ci, folder, failed)? {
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
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let failed = Self::take_untold_failed_ci(&tx, id)?;
        tx.commit()?;
        Ok(failed)
    }

    pub(crate) fn watching_ci(&self) -> Result<Vec<(SessionId, Ci, PathBuf)>> {
        let mut of = self.db.prepare_cached(
            "SELECT public_id, ci, ci_folder FROM sessions WHERE ci IS NOT NULL AND ci_folder IS NOT NULL",
        )?;
        let watched = of.query_map([], parse_watching_ci_row)?;
        Ok(watched.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().filter_map(keep_running_ci).collect())
    }

    fn write_ci_offer_or_run(tx: &Transaction<'_>, id: i64, ci: &Ci, folder: &Path, offer: bool) -> Result<bool> {
        let kept = tx.execute(
            "UPDATE sessions SET ci = ?2, ci_folder = ?3, ci_told = 0 WHERE id = ?1 AND NOT (?4 AND state = 'running')",
            params![id, serde_json::to_string(ci)?, folder.to_string_lossy(), offer],
        )?;
        Ok(kept > 0)
    }

    fn tx_ci(tx: &Transaction<'_>, id: i64) -> Result<Option<Ci>> {
        Ok(ci_from(tx.query_row("SELECT ci FROM sessions WHERE id = ?1", [id], |row| row.get(0))?))
    }

    fn write_ci_failure_alert(tx: &Transaction<'_>, id: i64, failed: Failed<'_>) -> Result<()> {
        tx.execute(
            "UPDATE sessions SET settled = 0,
                 settled_turns = CASE WHEN settled != 0 THEN turns ELSE settled_turns END,
                 updated_ms = ?2,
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
        let now = Self::tx_ci(tx, id)?;
        let over = |now: &Ci| now.commit != commit || now.state == CiState::Merged;
        if now.as_ref().is_none_or(over) || now.as_ref() == ci {
            return Ok(false);
        }
        let kept = ci.map(serde_json::to_string).transpose()?;
        tx.execute("UPDATE sessions SET ci = ?2 WHERE id = ?1", params![id, kept])?;
        if let Some(failed) = failed {
            Self::write_ci_failure_alert(tx, id, failed)?;
        }
        Ok(true)
    }

    fn clear_stale_ci_in_tx(tx: &Transaction<'_>, id: i64, commit: &str) -> Result<bool> {
        let now = Self::tx_ci(tx, id)?;
        let stale =
            |now: &Ci| now.state != CiState::Merged && (now.commit != commit || now.state == CiState::PrOpening);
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
        let now = Self::tx_ci(tx, id)?;
        if now.as_ref().is_some_and(|now| now.state == CiState::Merged) || now.as_ref() == Some(ci) {
            return Ok(false);
        }
        tx.execute(
            "UPDATE sessions SET ci = ?2, ci_folder = ?3, ci_told = 0 WHERE id = ?1",
            params![id, serde_json::to_string(ci)?, folder.to_string_lossy()],
        )?;
        if let Some(failed) = failed {
            Self::write_ci_failure_alert(tx, id, failed)?;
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
}

fn is_pending_ci(ci: &Ci) -> bool {
    matches!(ci.state, CiState::Offered | CiState::PrOffered | CiState::PrOpening)
}

fn is_followed_pr_ci(ci: &Ci) -> bool {
    ci.pr.is_some() && matches!(ci.state, CiState::Running | CiState::Passed | CiState::Failed)
}

fn parse_watching_ci_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(SessionId, Option<Ci>, PathBuf)> {
    Ok((SessionId(row.get(0)?), ci_from(row.get(1)?), PathBuf::from(row.get::<_, String>(2)?)))
}

fn keep_running_ci((session, ci, folder): (SessionId, Option<Ci>, PathBuf)) -> Option<(SessionId, Ci, PathBuf)> {
    Some((session, ci.filter(|ci| ci.state == CiState::Running)?, folder))
}
