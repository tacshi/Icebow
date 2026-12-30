//! The schedules kept on this computer: those the person wrote, and those their plugins keep.
//! Everything that changes one reads and keeps it in one transaction.

mod clock;
mod managed;
mod rules;
pub(crate) mod words;
mod written;

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use icebow_proto::{Missed, RunRecord, Schedule, When};

use self::clock::{next_ms, once_target_ms};
pub(in crate::host) use self::{
    managed::Newcomers,
    written::{ScheduledSession, shipped},
};
use super::{Change, Settings, Shared};
use crate::machine::time::now_ms;

const SCHEDULE: &str = "schedule/";
/// The most the person can have, besides those of plugins.
const MOST: usize = 100;
/// Retry backoff when a one-shot (`When::Once`) schedule is temporarily skipped by battery,
/// overlap, or a pre-flight gate so a transient condition does not permanently consume it.
const ONCE_RETRY_MS: u64 = 5 * 60_000;
const DEFAULT_HISTORY_LIMIT: usize = 20;
const MAX_HISTORY_LIMIT: usize = 100;

#[derive(Clone)]
pub(in crate::host) struct ScheduleBook {
    shared: Arc<Shared>,
}

fn key(id: &str) -> String {
    format!("{SCHEDULE}{id}")
}

fn kept(settings: &Settings<'_>) -> Result<Vec<Schedule>> {
    Ok(settings.under(SCHEDULE)?.iter().filter_map(|(_, kept)| serde_json::from_str(kept).ok()).collect())
}

fn read(settings: &Settings<'_>, id: &str) -> Result<Option<Schedule>> {
    let kept = settings.get(&key(id))?;
    kept.map(|kept| serde_json::from_str(&kept).context("That schedule could not be read.")).transpose()
}

fn keep(settings: &mut Settings<'_>, schedule: &Schedule) -> Result<()> {
    settings.set(&key(&schedule.id), &serde_json::to_string(schedule)?)
}

/// When `schedule` is next due: never while it is off.
fn due_next(schedule: &Schedule) -> Result<Option<u64>> {
    if schedule.paused {
        return Ok(None);
    }
    let next = next_ms(&schedule.when, now_ms());
    if next.is_none() && matches!(schedule.when, When::Once { .. }) {
        bail!("That date and time has already passed. Pick a future time.");
    }
    Ok(next)
}

/// Moves `schedule` past the time it is due at `now`, and answers with that time if it is to run
/// then. One that `rests` is not, and does not catch up later.
fn move_on(schedule: &mut Schedule, now: u64, rests: bool) -> Option<u64> {
    let due_ms = schedule.next_ms.filter(|next| *next <= now && !schedule.paused)?;
    if rests {
        schedule.next_ms = next_ms(&schedule.when, now);
        if schedule.next_ms.is_none() {
            schedule.paused = true;
            schedule.missed = Some(Missed::Late);
        }
        return None;
    }
    if matches!(schedule.when, When::Once { .. }) {
        // It stays due, a little later each time, until its session begins or it is too late: what
        // keeps it from running now does not use it up.
        schedule.next_ms = Some(now.saturating_add(ONCE_RETRY_MS));
        Some(once_target_ms(&schedule.when).unwrap_or(due_ms))
    } else {
        schedule.next_ms = next_ms(&schedule.when, now);
        Some(due_ms)
    }
}

fn new_id() -> Result<String> {
    let mut id = [0u8; 8];
    getrandom::fill(&mut id).map_err(|why| anyhow::anyhow!("the host could not make a name: {why}"))?;
    Ok(id.iter().map(|byte| format!("{byte:02x}")).collect())
}

impl ScheduleBook {
    pub(in crate::host) fn new(shared: Arc<Shared>) -> Self {
        Self { shared }
    }

    /// Everything scheduled, the next first.
    pub(in crate::host) fn all(&self) -> Result<Vec<Schedule>> {
        let mut schedules = Settings::read(&self.shared, kept)?;
        schedules.sort_by_key(|one| (one.next_ms.unwrap_or(u64::MAX), one.id.clone()));
        Ok(schedules)
    }

    pub(in crate::host) fn one(&self, id: &str) -> Result<Schedule> {
        Settings::read(&self.shared, |s| read(s, id))?.context("That schedule is not there anymore.")
    }

    /// Has `change` change the schedule of `id`, and answers with what it says. None when there is
    /// no such schedule anymore.
    pub(in crate::host) fn change<T>(&self, id: &str, change: impl FnOnce(&mut Schedule) -> T) -> Result<Option<T>> {
        let (said, changed) = Settings::write(&self.shared, |s| {
            let Some(mut schedule) = read(s, id)? else { return Ok((None, false)) };
            let before = schedule.clone();
            let said = change(&mut schedule);
            let changed = schedule != before;
            if changed {
                keep(s, &schedule)?;
            }
            Ok((Some(said), changed))
        })?;
        self.tell_if(changed);
        Ok(said)
    }

    /// The schedule of `id` with the time it was due, if it is to run at `now`, once it is kept with
    /// its next time: a host that stops just then does not begin it again. One that `rests` only
    /// moves on.
    pub(in crate::host) fn take_up(&self, id: &str, now: u64, rests: bool) -> Result<Option<(Schedule, u64)>> {
        let taken =
            self.change(id, |schedule| move_on(schedule, now, rests).map(|due_ms| (schedule.clone(), due_ms)))?;
        Ok(taken.flatten())
    }

    /// Keeps `asked` as the person has it: a new one, or in place of the one of its id. Of a
    /// plugin's, only what is theirs to choose is taken.
    pub(in crate::host) fn save(&self, asked: Schedule) -> Result<()> {
        Settings::write(&self.shared, |s| {
            let before = if asked.id.is_empty() {
                if kept(s)?.iter().filter(|one| one.plugin.is_none()).count() >= MOST {
                    bail!("There are {MOST} schedules already. Remove one first.")
                }
                Schedule { id: new_id()?, ..Schedule::default() }
            } else {
                read(s, &asked.id)?.context("That schedule is not there anymore.")?
            };
            let written = if before.plugin.is_some() { managed::chosen(&before, &asked)? } else { asked };
            let plugin = before.plugin.map(|mut keeper| {
                keeper.new &= written.paused;
                keeper
            });
            let mut schedule = rules::checked(Schedule { plugin, ..written })?;
            schedule.next_ms = due_next(&schedule)?;
            let missed =
                before.missed.filter(|missed| !schedule.paused && !matches!(missed, Missed::PausedAfterFailures));
            let fail_streak = if schedule.paused { before.fail_streak } else { 0 };
            keep(
                s,
                &Schedule {
                    id: before.id,
                    begun_ms: before.begun_ms,
                    session: before.session,
                    recent: before.recent,
                    missed,
                    fail_streak,
                    ..schedule
                },
            )
        })?;
        self.shared.tell(Change::Settings);
        Ok(())
    }

    /// Removes the schedule of `id` with its history, whoever keeps it.
    pub(in crate::host) fn remove(&self, id: &str) -> Result<()> {
        Settings::write(&self.shared, |s| s.unset(&key(id)))?;
        self.drop_history(&[id.to_owned()]);
        self.shared.tell(Change::Settings);
        Ok(())
    }

    /// How the schedule of `id` went, the latest run first.
    pub(in crate::host) fn runs(&self, id: &str, limit: Option<u16>) -> Result<Vec<RunRecord>> {
        let limit = limit.map_or(DEFAULT_HISTORY_LIMIT, usize::from).clamp(1, MAX_HISTORY_LIMIT);
        let rows = self.shared.store().schedule_runs(id, limit)?;
        Ok(rows
            .into_iter()
            .map(|row| RunRecord {
                id: row.id,
                session: row.session_id,
                begun_ms: row.begun_ms,
                ended_ms: row.ended_ms,
                outcome: row.outcome,
                detail: row.detail,
                summary: row.summary,
            })
            .collect())
    }

    fn drop_history(&self, ids: &[String]) {
        for id in ids {
            let _ = self.shared.store().delete_schedule_runs(id);
        }
    }

    fn tell_if(&self, changed: bool) {
        if changed {
            self.shared.tell(Change::Settings);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_due_moves_on_to_its_next_time_and_what_rests_does_not_catch_up() {
        let now = now_ms();
        let hourly = When::Clock { days: Vec::new(), hour: None, minute: 0, every_hours: None, between: None };
        let due = Schedule { when: hourly.clone(), next_ms: Some(now - 1_000), ..Schedule::default() };

        let mut taken = due.clone();
        assert_eq!(move_on(&mut taken, now, false), Some(now - 1_000));
        assert_eq!(taken.next_ms, next_ms(&hourly, now));
        assert_eq!(move_on(&mut taken, now, false), None, "it is taken up once");

        let mut resting = due.clone();
        assert_eq!(move_on(&mut resting, now, true), None);
        assert_eq!((resting.next_ms, resting.paused), (next_ms(&hourly, now), false));

        let mut off = Schedule { paused: true, ..due };
        assert_eq!(move_on(&mut off, now, false), None);
        assert_eq!(off.next_ms, Some(now - 1_000));
    }

    #[test]
    fn a_one_time_schedule_stays_due_until_it_runs_unless_its_plugin_rests() {
        let now = now_ms();
        let past = When::Once { year: 2026, month: 1, day: 2, hour: 9, minute: 0 };
        let due = Schedule { when: past.clone(), next_ms: Some(now - 1_000), ..Schedule::default() };

        let mut taken = due.clone();
        assert_eq!(move_on(&mut taken, now, false), once_target_ms(&past));
        assert_eq!((taken.next_ms, taken.paused), (Some(now + ONCE_RETRY_MS), false));

        let mut resting = due;
        assert_eq!(move_on(&mut resting, now, true), None);
        assert!(resting.paused && resting.next_ms.is_none() && resting.missed == Some(Missed::Late));
    }
}
