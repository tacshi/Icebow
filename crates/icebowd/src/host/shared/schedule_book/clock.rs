//! When a schedule is due, by the clock of this computer.

use anyhow::{Result, bail};
use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveTime, TimeDelta, TimeZone};
use icebow_proto::{HourRange, When};

fn matches_hour(hour: Option<u8>, every_hours: Option<u8>, between: Option<HourRange>, candidate: u8) -> bool {
    if let Some(fixed) = hour {
        return candidate == fixed;
    }
    if !between.is_none_or(|range| range.contains(candidate)) {
        return false;
    }
    let anchor = between.map_or(0, |range| range.start);
    let step = every_hours.unwrap_or(1);
    ((candidate + 24 - anchor) % 24).is_multiple_of(step)
}

/// Whether a clock ever shows `when`.
fn are_real(when: &When) -> bool {
    match when {
        When::Clock { days, hour, minute, every_hours, between } => {
            days.iter().all(|day| *day < 7)
                && hour.is_none_or(|h| h < 24)
                && *minute < 60
                && every_hours.is_none_or(|step| hour.is_none() && (1..=12).contains(&step))
                && between.is_none_or(|range| hour.is_none() && range.is_valid())
        }
        When::Once { year, month, day, hour, minute } => {
            NaiveDate::from_ymd_opt(*year, u32::from(*month), u32::from(*day)).is_some() && *hour < 24 && *minute < 60
        }
        When::Unknown => false,
    }
}

/// `when` as it is kept, or why no clock shows it.
pub(super) fn checked(when: &When) -> Result<When> {
    if !are_real(when) {
        bail!("There is no such time.");
    }
    match when {
        When::Clock { days, hour, minute, every_hours, between } => {
            let mut days = days.clone();
            days.sort_unstable();
            days.dedup();
            Ok(When::Clock {
                days,
                hour: *hour,
                minute: *minute,
                every_hours: every_hours.filter(|&step| step > 1),
                between: between.filter(|range| !range.is_all_day()),
            })
        }
        When::Once { year, month, day, hour, minute } => {
            Ok(When::Once { year: *year, month: *month, day: *day, hour: *hour, minute: *minute })
        }
        When::Unknown => bail!("Update Icebow on this computer to use this schedule."),
    }
}

fn is_on(days: &[u8], day: &impl Datelike) -> bool {
    days.is_empty() || days.iter().any(|on| u32::from(*on) == day.weekday().num_days_from_monday())
}

fn resolve_local<Z: TimeZone>(zone: &Z, day: NaiveDate, hour: u8, minute: u8) -> Option<DateTime<Z>> {
    let time = NaiveTime::from_hms_opt(u32::from(hour), u32::from(minute), 0)?;
    let naive = day.and_time(time);
    zone.from_local_datetime(&naive)
        .earliest()
        .or_else(|| zone.from_local_datetime(&(naive + TimeDelta::hours(1))).earliest())
}

/// The next time the clock shows `when` after `after`. One that the clocks skip as they go forward
/// comes an hour later, and one they show twice comes the first time alone.
fn next<Z: TimeZone>(when: &When, after: &DateTime<Z>) -> Option<DateTime<Z>> {
    if !are_real(when) {
        return None;
    }
    let zone = after.timezone();
    match when {
        When::Clock { days, hour, minute, every_hours, between } => {
            for day_offset in 0..=8 {
                let day = after.date_naive().checked_add_days(Days::new(day_offset))?;
                if !is_on(days, &day) {
                    continue;
                }
                for candidate_hour in 0..24u8 {
                    if !matches_hour(*hour, *every_hours, *between, candidate_hour) {
                        continue;
                    }
                    let at = resolve_local(&zone, day, candidate_hour, *minute)?;
                    if at > *after {
                        return Some(at);
                    }
                }
            }
            None
        }
        When::Once { year, month, day, hour, minute } => {
            let date = NaiveDate::from_ymd_opt(*year, u32::from(*month), u32::from(*day))?;
            let at = resolve_local(&zone, date, *hour, *minute)?;
            (at > *after).then_some(at)
        }
        When::Unknown => None,
    }
}

/// `next`, in milliseconds since 1970, by this computer's clock.
pub(super) fn next_ms(when: &When, after_ms: u64) -> Option<u64> {
    let after = Local.timestamp_millis_opt(i64::try_from(after_ms).ok()?).single()?;
    u64::try_from(next(when, &after)?.timestamp_millis()).ok()
}

/// When a one-shot `when` is due, also once that has passed.
pub(super) fn once_target_ms(when: &When) -> Option<u64> {
    let When::Once { year, month, day, hour, minute } = when else { return None };
    let date = NaiveDate::from_ymd_opt(*year, u32::from(*month), u32::from(*day))?;
    let at = resolve_local(&Local, date, *hour, *minute)?;
    u64::try_from(at.timestamp_millis()).ok()
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;

    fn clock(days: Vec<u8>, hour: Option<u8>, minute: u8, every_hours: Option<u8>, between: Option<HourRange>) -> When {
        When::Clock { days, hour, minute, every_hours, between }
    }

    fn after(when: &When, from: &str) -> String {
        let from = DateTime::parse_from_rfc3339(from).unwrap().with_timezone(&Utc);
        next(when, &from).unwrap().format("%a %F %R").to_string()
    }

    #[test]
    fn the_next_time_is_the_first_the_clock_shows_after_now() {
        let daily = clock(vec![], Some(9), 30, None, None);
        assert_eq!(after(&daily, "2026-12-28T09:29:59Z"), "Mon 2026-12-28 09:30");
        assert_eq!(after(&daily, "2026-12-28T09:30:00Z"), "Tue 2026-12-29 09:30");
        let weekdays = clock(vec![0, 1, 2, 3, 4], Some(9), 30, None, None);
        assert_eq!(after(&weekdays, "2027-01-01T10:00:00Z"), "Mon 2027-01-04 09:30");
        let sundays = clock(vec![6], Some(9), 30, None, None);
        assert_eq!(after(&sundays, "2026-12-27T09:30:00Z"), "Sun 2027-01-03 09:30");
        let hourly = clock(vec![], None, 15, None, None);
        assert_eq!(after(&hourly, "2026-12-28T09:15:20Z"), "Mon 2026-12-28 10:15");
        let within = DateTime::parse_from_rfc3339("2026-12-28T09:14:59.700Z").unwrap();
        assert_eq!(next(&hourly, &within).unwrap().to_rfc3339(), "2026-12-28T09:15:00+00:00");
        assert_eq!(after(&hourly, "2026-12-28T23:50:00Z"), "Tue 2026-12-29 00:15");
        let hourly_on_sundays = clock(vec![6], None, 15, None, None);
        assert_eq!(after(&hourly_on_sundays, "2026-12-28T09:00:00Z"), "Sun 2027-01-03 00:15");
        assert_eq!(after(&hourly_on_sundays, "2027-01-03T23:20:00Z"), "Sun 2027-01-10 00:15");
        assert_eq!(next(&clock(vec![], Some(24), 0, None, None), &Utc::now()), None);
    }

    #[test]
    fn active_hours_multi_hour_steps_and_once_pick_the_right_slots() {
        let work_hours = Some(HourRange { start: 9, end: 18 });
        let hourly_work = clock(vec![0, 1, 2, 3, 4], None, 15, None, work_hours);
        assert_eq!(after(&hourly_work, "2026-12-28T08:30:00Z"), "Mon 2026-12-28 09:15");
        assert_eq!(after(&hourly_work, "2026-12-28T17:15:00Z"), "Tue 2026-12-29 09:15");
        assert_eq!(after(&hourly_work, "2027-01-01T17:30:00Z"), "Mon 2027-01-04 09:15");

        let every_3h_work = clock(vec![], None, 0, Some(3), work_hours);
        assert_eq!(after(&every_3h_work, "2026-12-28T08:00:00Z"), "Mon 2026-12-28 09:00");
        assert_eq!(after(&every_3h_work, "2026-12-28T09:00:00Z"), "Mon 2026-12-28 12:00");
        assert_eq!(after(&every_3h_work, "2026-12-28T12:00:00Z"), "Mon 2026-12-28 15:00");
        assert_eq!(after(&every_3h_work, "2026-12-28T15:00:00Z"), "Tue 2026-12-29 09:00");

        let every_4h = clock(vec![], None, 30, Some(4), None);
        assert_eq!(after(&every_4h, "2026-12-28T01:00:00Z"), "Mon 2026-12-28 04:30");
        assert_eq!(after(&every_4h, "2026-12-28T20:30:00Z"), "Tue 2026-12-29 00:30");

        let night = clock(vec![], None, 0, Some(2), Some(HourRange { start: 22, end: 6 }));
        assert_eq!(after(&night, "2026-12-28T21:30:00Z"), "Mon 2026-12-28 22:00");
        assert_eq!(after(&night, "2026-12-28T22:00:00Z"), "Tue 2026-12-29 00:00");
        assert_eq!(after(&night, "2026-12-29T04:00:00Z"), "Tue 2026-12-29 22:00");

        let once = When::Once { year: 2026, month: 12, day: 30, hour: 2, minute: 15 };
        assert_eq!(after(&once, "2026-12-29T23:00:00Z"), "Wed 2026-12-30 02:15");
        let past = DateTime::parse_from_rfc3339("2026-12-30T02:15:00Z").unwrap().with_timezone(&Utc);
        assert_eq!(next(&once, &past), None);
        assert_eq!(
            next(&When::Once { year: 2026, month: 2, day: 30, hour: 9, minute: 0 }, &Utc::now()),
            None,
            "invalid calendar date is rejected"
        );

        assert_eq!(next(&clock(vec![], Some(9), 0, Some(2), None), &Utc::now()), None);
        assert_eq!(next(&clock(vec![], Some(9), 0, None, work_hours), &Utc::now()), None);
        assert_eq!(next(&clock(vec![], None, 0, Some(0), None), &Utc::now()), None);
        assert_eq!(next(&clock(vec![], None, 0, Some(13), None), &Utc::now()), None);
        assert_eq!(next(&When::Unknown, &Utc::now()), None);
    }

    #[test]
    fn what_changes_nothing_of_when_it_is_due_is_not_kept() {
        let asked = clock(vec![4, 1, 4], None, 15, Some(1), Some(HourRange { start: 0, end: 24 }));
        assert_eq!(checked(&asked).unwrap(), clock(vec![1, 4], None, 15, None, None));
        assert!(checked(&clock(vec![7], Some(9), 0, None, None)).is_err());
        assert!(checked(&When::Unknown).is_err());
    }
}
