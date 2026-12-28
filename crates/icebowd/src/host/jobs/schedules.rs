//! Work the host begins by itself at the times the person chose.

use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Datelike, Days, Local, NaiveTime, TimeDelta, TimeZone, Timelike};
use icebow_proto::{Missed, Saying, Schedule, SessionId, SessionState, Times};

use crate::{
    host::{
        sessions::Sessions,
        shared::{Change, Settings, Shared},
    },
    machine::time::now_ms,
};

const SCHEDULE: &str = "schedule/";
/// How often the host looks whether something is due. A timer until then would stand still while
/// the computer sleeps.
const LOOK_EVERY: Duration = Duration::from_secs(20);
/// The most the person can have.
const MOST: usize = 100;
/// How long what one says may be, in characters.
const LONGEST: usize = 20_000;

/// Whether a clock ever shows them.
fn are_real(times: &Times) -> bool {
    times.days.iter().all(|day| *day < 7) && times.hour.is_none_or(|hour| hour < 24) && times.minute < 60
}

fn is_on(times: &Times, day: &impl Datelike) -> bool {
    times.days.is_empty() || times.days.iter().any(|on| u32::from(*on) == day.weekday().num_days_from_monday())
}

/// The next time the clock shows `times` after `after`. One that the clocks skip as they go forward
/// comes an hour later, and one they show twice comes the first time alone.
fn next<Z: TimeZone>(times: &Times, after: &DateTime<Z>) -> Option<DateTime<Z>> {
    if !are_real(times) {
        return None;
    }
    let zone = after.timezone();
    if times.hour.is_none() && is_on(times, after) {
        let minutes = (i64::from(times.minute) - i64::from(after.minute())).rem_euclid(60);
        let minutes = if minutes == 0 { 60 } else { minutes };
        let into_the_minute =
            TimeDelta::seconds(i64::from(after.second())) + TimeDelta::nanoseconds(i64::from(after.nanosecond()));
        let at = after.clone() + TimeDelta::minutes(minutes) - into_the_minute;
        if is_on(times, &at) {
            return Some(at);
        }
    }
    (0..=8).find_map(|days| {
        let day = after.date_naive().checked_add_days(Days::new(days))?;
        if !is_on(times, &day) {
            return None;
        }
        let time = NaiveTime::from_hms_opt(u32::from(times.hour.unwrap_or(0)), u32::from(times.minute), 0)?;
        let at = day.and_time(time);
        let at = zone
            .from_local_datetime(&at)
            .earliest()
            .or_else(|| zone.from_local_datetime(&(at + TimeDelta::hours(1))).earliest())?;
        (at > *after).then_some(at)
    })
}

fn next_ms(times: &Times, after_ms: u64) -> Option<u64> {
    let after = Local.timestamp_millis_opt(i64::try_from(after_ms).ok()?).single()?;
    u64::try_from(next(times, &after)?.timestamp_millis()).ok()
}

pub(in crate::host) struct Schedules {
    shared: Arc<Shared>,
    sessions: Arc<Sessions>,
    /// Held from reading a schedule until it is kept as changed.
    changing: Mutex<()>,
}

/// How it went as a schedule's session was to begin.
struct Begun {
    at: Option<(SessionId, u64)>,
    missed: Option<Missed>,
}

impl Begun {
    fn told(self, schedule: &mut Schedule) {
        if let Some((session, begun_ms)) = self.at {
            (schedule.session, schedule.begun_ms) = (Some(session), Some(begun_ms));
        }
        schedule.missed = self.missed;
    }
}

impl Schedules {
    pub(in crate::host) fn new(shared: Arc<Shared>, sessions: Arc<Sessions>) -> Self {
        Self { shared, sessions, changing: Mutex::default() }
    }

    fn changing(&self) -> MutexGuard<'_, ()> {
        self.changing.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The work the person scheduled, the next first.
    pub(in crate::host) fn all(&self) -> Result<Vec<Schedule>> {
        let kept = Settings::read(&self.shared, |s| s.under(SCHEDULE))?;
        let mut schedules: Vec<Schedule> =
            kept.iter().filter_map(|(_, kept)| serde_json::from_str(kept).ok()).collect();
        schedules.sort_by_key(|one| (one.next_ms.unwrap_or(u64::MAX), one.id.clone()));
        Ok(schedules)
    }

    fn one(&self, id: &str) -> Result<Schedule> {
        let kept = Settings::read(&self.shared, |s| s.get(&format!("{SCHEDULE}{id}")))?;
        serde_json::from_str(&kept.context("That schedule is not there anymore.")?).context("it could not be read")
    }

    fn keep(&self, schedule: &Schedule) -> Result<()> {
        let kept = serde_json::to_string(schedule)?;
        Settings::write(&self.shared, |s| s.set(&format!("{SCHEDULE}{}", schedule.id), &kept))?;
        self.shared.tell(Change::Settings);
        Ok(())
    }

    /// Keeps `asked` as the person wrote it: a new one, or in place of the one of its id.
    pub(in crate::host) fn save(&self, asked: Schedule) -> Result<()> {
        let text = asked.text.trim().to_owned();
        if text.is_empty() {
            bail!("Say what the agent should do.")
        }
        if text.chars().count() > LONGEST {
            bail!("That is too long: what a schedule says is {LONGEST} characters at most.")
        }
        if !are_real(&asked.times) {
            bail!("There is no such time.")
        }
        let mut times = asked.times.clone();
        times.days.sort_unstable();
        times.days.dedup();
        let _changing = self.changing();
        let before = if asked.id.is_empty() {
            if self.all()?.len() >= MOST {
                bail!("There are {MOST} schedules already. Remove one first.")
            }
            let mut id = [0u8; 8];
            getrandom::fill(&mut id).map_err(|why| anyhow::anyhow!("the host could not make a name: {why}"))?;
            Schedule { id: id.iter().map(|byte| format!("{byte:02x}")).collect(), ..Schedule::default() }
        } else {
            self.one(&asked.id)?
        };
        let next_ms = if asked.paused { None } else { next_ms(&times, now_ms()) };
        self.keep(&Schedule {
            id: before.id,
            text,
            times,
            next_ms,
            begun_ms: before.begun_ms,
            session: before.session,
            missed: before.missed.filter(|_| !asked.paused),
            ..asked
        })
    }

    pub(in crate::host) fn remove(&self, id: &str) -> Result<()> {
        let _changing = self.changing();
        Settings::write(&self.shared, |s| s.unset(&format!("{SCHEDULE}{id}")))?;
        self.shared.tell(Change::Settings);
        Ok(())
    }

    /// Begins its session now, whenever it is next due.
    pub(in crate::host) fn begin(&self, id: &str) -> Result<()> {
        let (begun, why) = self.begin_session(&self.one(id)?);
        self.tell(id, begun)?;
        why
    }

    /// Notes how it went, unless the person removed the schedule meanwhile.
    fn tell(&self, id: &str, begun: Begun) -> Result<()> {
        let _changing = self.changing();
        let Ok(mut schedule) = self.one(id) else { return Ok(()) };
        begun.told(&mut schedule);
        self.keep(&schedule)
    }

    fn begin_session(&self, schedule: &Schedule) -> (Begun, Result<()>) {
        let said = Saying {
            text: schedule.text.clone(),
            projects: schedule.projects.clone(),
            agent: schedule.agent.clone(),
            branching: schedule.branching.clone(),
            ..Saying::default()
        };
        match self.sessions.send_automated(&said) {
            Ok(sent) => (Begun { at: Some((sent.session, now_ms())), missed: None }, Ok(())),
            Err(why) => (Begun { at: None, missed: Some(Missed::Failed { why: format!("{why:#}") }) }, Err(why)),
        }
    }

    /// The schedule of `id` as it is now, if it is due, once it is kept with its next time: a host
    /// that stops just then does not begin it again.
    fn taken_up(&self, id: &str, now: u64) -> Result<Option<Schedule>> {
        let _changing = self.changing();
        let Ok(mut schedule) = self.one(id) else { return Ok(None) };
        if schedule.paused || schedule.next_ms.is_none_or(|next| next > now) {
            return Ok(None);
        }
        schedule.next_ms = next_ms(&schedule.times, now);
        self.keep(&schedule)?;
        Ok(Some(schedule))
    }

    /// Begins what is due. What came due while the computer slept or the host was not running is
    /// begun once, however often its time passed.
    pub(in crate::host) fn begin_due(&self, now: u64) -> Result<()> {
        for Schedule { id, .. } in self.all()? {
            // Another may have taken long to begin, and the person may have changed this one since.
            let Some(schedule) = self.taken_up(&id, now)? else { continue };
            let before =
                schedule.session.as_ref().and_then(|session| self.shared.store().summary(session).ok().flatten());
            let begun = if before.is_some_and(|it| matches!(it.state, SessionState::Running | SessionState::Waiting)) {
                Begun { at: None, missed: Some(Missed::StillGoing) }
            } else {
                let (begun, why) = self.begin_session(&schedule);
                if let Err(why) = why {
                    eprintln!("icebowd: scheduled work did not begin: {why:#}");
                }
                begun
            };
            self.tell(&id, begun)?;
        }
        Ok(())
    }

    pub(in crate::host) fn watch(self: &Arc<Self>) {
        let schedules = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(schedules) = schedules.upgrade() else { return };
                let looked = tokio::task::spawn_blocking(move || schedules.begin_due(now_ms())).await;
                if let Ok(Err(why)) = looked {
                    eprintln!("icebowd: could not look for scheduled work: {why:#}");
                }
                tokio::time::sleep(LOOK_EVERY).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;

    fn after(times: &Times, from: &str) -> String {
        let from = DateTime::parse_from_rfc3339(from).unwrap().with_timezone(&Utc);
        next(times, &from).unwrap().format("%a %F %R").to_string()
    }

    #[test]
    fn the_next_time_is_the_first_the_clock_shows_after_now() {
        let daily = Times { hour: Some(9), minute: 30, ..Times::default() };
        assert_eq!(after(&daily, "2026-12-28T09:29:59Z"), "Mon 2026-12-28 09:30");
        assert_eq!(after(&daily, "2026-12-28T09:30:00Z"), "Tue 2026-12-29 09:30");
        let weekdays = Times { days: vec![0, 1, 2, 3, 4], ..daily.clone() };
        assert_eq!(after(&weekdays, "2027-01-01T10:00:00Z"), "Mon 2027-01-04 09:30");
        let sundays = Times { days: vec![6], ..daily };
        assert_eq!(after(&sundays, "2026-12-27T09:30:00Z"), "Sun 2027-01-03 09:30");
        let hourly = Times { minute: 15, ..Times::default() };
        assert_eq!(after(&hourly, "2026-12-28T09:15:20Z"), "Mon 2026-12-28 10:15");
        let within = DateTime::parse_from_rfc3339("2026-12-28T09:14:59.700Z").unwrap();
        assert_eq!(next(&hourly, &within).unwrap().to_rfc3339(), "2026-12-28T09:15:00+00:00");
        assert_eq!(after(&hourly, "2026-12-28T23:50:00Z"), "Tue 2026-12-29 00:15");
        let hourly_on_sundays = Times { days: vec![6], ..hourly };
        assert_eq!(after(&hourly_on_sundays, "2026-12-28T09:00:00Z"), "Sun 2027-01-03 00:15");
        assert_eq!(after(&hourly_on_sundays, "2027-01-03T23:20:00Z"), "Sun 2027-01-10 00:15");
        assert_eq!(next(&Times { hour: Some(24), ..Times::default() }, &Utc::now()), None);
    }
}
