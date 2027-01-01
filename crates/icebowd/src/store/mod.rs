//! What a host keeps of its sessions, in one database: each module below keeps one part of it, and adds
//! to [`Store`] what is asked of that.
//!
//! `database` is the file itself; `items` is what was said and done, and `searched` what can be found of
//! it; `summaries` is how a session stands, which every change of one is told with. The others build on
//! these.

mod claims;
mod database;
mod forges;
mod items;
mod moves;
mod places;
pub(crate) mod plugins;
mod schedules;
mod searched;
mod sessions;
mod summaries;
mod team;
#[cfg(test)]
mod tests;
mod words;

use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Result, bail};
use icebow_proto::{Event, Project, Seq, SessionId, SessionSummary};
use rusqlite::{Connection, OptionalExtension, Transaction};

pub(crate) use self::{
    claims::{Claimed, Holding},
    forges::{Failed, PrWatchRecord},
    items::Timed,
    moves::{Brought, GoesOnWith, Grown, PackedSession, Placed},
    places::{Kept, MadePlace, PendingPrepare, Repository},
    schedules::NewScheduleRun,
    sessions::{Begun, ClearArchivedResult, Interrupted, Landing, Left, LeftOver, Taken, Then, WakeKind},
    team::{
        MemberGoesOn, RemoteMemberRegistration, TaskEdited, TeamInfo, TeamMemberRow, TeamMembership, TeamMut, TeamOp,
        TeamQuery, posts_at_once,
    },
    words::{
        PastChange, PastChanges, PastFailure, PastFound, PastRead, PastSaid, PastSession, Reach, past_changed,
        past_failed, past_found, past_read, said_in,
    },
};
use self::{
    database::{KeptSettings, Serving, immediate_tx},
    items::seq,
    places::Seen,
    summaries::{Which, bump, summaries},
};

pub(crate) struct Store {
    /// Goes before the database does, so that its last connection is the one that writes.
    _serving: Serving,
    db: Connection,
    seen: Seen,
    settings: KeptSettings,
}

impl Store {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let mut db = database::open(path)?;
        let tx = immediate_tx(&mut db)?;
        items::fill(&tx)?;
        tx.commit()?;
        Ok(Self { _serving: Serving::of(path), db, seen: Seen::default(), settings: KeptSettings::default() })
    }

    fn row(&self, session: &SessionId) -> Result<i64> {
        row_in(&self.db, session)
    }

    fn lookup_row(&self, session: &SessionId) -> Result<Option<i64>> {
        lookup_row(&self.db, session)
    }

    /// Changes `session` as `change` does, and tells how it stands then: nothing when there is no such
    /// session, or `change` says that it did nothing.
    fn change(
        &mut self,
        session: &SessionId,
        change: impl FnOnce(&Transaction<'_>, i64) -> Result<bool>,
    ) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        if !change(&tx, id)? {
            return Ok(None);
        }
        let event = summaries::changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// What is kept in `settings`, by its key. Only [`Store::change_settings`] changes it.
    pub(crate) fn settings(&mut self) -> Result<&BTreeMap<String, String>> {
        self.settings.all(&self.db)
    }

    /// Keeps each of `changes` in `settings`, or lets go of it where it has nothing: all, or none.
    pub(crate) fn change_settings(&mut self, changes: BTreeMap<String, Option<String>>) -> Result<()> {
        self.settings.change(&mut self.db, changes)
    }

    /// Reads tables kept apart from the session timeline, as of one moment.
    pub(crate) fn read<T>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let tx = self.db.unchecked_transaction()?;
        f(&tx)
    }

    /// Changes tables kept apart from the session timeline in one transaction, committed only
    /// when `f` succeeds.
    pub(crate) fn write<T>(&mut self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let tx = immediate_tx(&mut self.db)?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }
}

/// All sessions and projects as they stand at one moment, or the ones that matter to who asks.
impl Store {
    /// The sequence number of the latest shell event, or 0 before the first.
    pub(super) fn shell_seq(&self) -> Result<Seq> {
        let mut at = self.db.prepare_cached("SELECT value FROM meta WHERE key = 'shell_seq'")?;
        Ok(at.query_row([], seq).optional()?.unwrap_or(Seq(0)))
    }

    /// The number of a shell event that tells of something kept elsewhere.
    pub(crate) fn place(&mut self) -> Result<Seq> {
        let tx = immediate_tx(&mut self.db)?;
        let place = bump(&tx)?;
        tx.commit()?;
        Ok(place)
    }

    pub(crate) fn snapshot(&self) -> Result<Event> {
        let at = self.shell_seq()?;
        let mut all = summaries(&self.db, Which::All)?;
        all.sort_unstable_by_key(|(row, session)| std::cmp::Reverse((session.updated_ms, *row)));
        let sessions = all.into_iter().map(|(_, session)| session).collect();
        Ok(Event::Snapshot { seq: at, sessions, projects: self.projects()? })
    }

    /// Lightweight snapshot carrying only `session` (if specified) and the current `shell_seq`,
    /// avoiding scanning or transferring the full session history on errand connections.
    pub(crate) fn light_snapshot(&self, session: Option<&SessionId>) -> Result<Event> {
        let at = self.shell_seq()?;
        let sessions = match session {
            Some(id) => self.summary(id)?.into_iter().collect(),
            None => Vec::new(),
        };
        Ok(Event::Snapshot { seq: at, sessions, projects: Vec::new() })
    }

    /// Compact snapshot carrying all active/claimed sessions plus the `limit` most recent
    /// non-archived sessions (and `extra` if given), plus projects when `include_projects` is set.
    pub(crate) fn recent_snapshot(
        &self,
        extra: Option<&SessionId>,
        limit: usize,
        include_projects: bool,
    ) -> Result<Event> {
        let at = self.shell_seq()?;
        let extra = extra.map(|session| self.lookup_row(session)).transpose()?.flatten();
        let mut rows = self.db.prepare_cached(
            "SELECT id FROM sessions WHERE state IN ('running', 'waiting') AND archived = 0
             UNION SELECT c.session_id FROM claims AS c JOIN sessions AS s ON s.id = c.session_id WHERE s.archived = 0
             UNION SELECT id FROM (SELECT id FROM sessions WHERE archived = 0
                                   ORDER BY updated_ms DESC, id DESC LIMIT ?1)
             UNION SELECT id FROM sessions WHERE id = ?2",
        )?;
        let rows = rows.query_map((limit as i64, extra), |row| row.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?;
        let all = summaries(&self.db, Which::These(&rows))?;
        let mut sessions: Vec<SessionSummary> = all.into_iter().map(|(_, session)| session).collect();
        sessions.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms).then_with(|| b.id.0.cmp(&a.id.0)));
        let projects: Vec<Project> = if include_projects { self.projects()? } else { Vec::new() };
        Ok(Event::Snapshot { seq: at, sessions, projects })
    }
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
}

pub(crate) fn lookup_row(db: &Connection, session: &SessionId) -> Result<Option<i64>> {
    if !session.is_valid() {
        bail!("no session {}", session.0);
    }
    let mut row = db.prepare_cached("SELECT id FROM sessions WHERE public_id = ?1")?;
    Ok(row.query_row([&session.0], |r| r.get(0)).optional()?)
}

pub(crate) fn row_in(db: &Connection, session: &SessionId) -> Result<i64> {
    lookup_row(db, session)?.with_context(|| format!("no session {}", session.0))
}
