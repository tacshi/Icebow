//! Schedules in words: how agents and plugins write when one runs and how, and how it is told.

use anyhow::{Context, Result, bail};
use chrono::NaiveDate;
use icebow_proto::{HourRange, Memory, OnMiss, OnOverlap, Project, ProjectId, SchedulePolicy, ScheduleWords, When};

use crate::attached;

const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

fn said(words: &Option<String>) -> Option<&str> {
    words.as_deref().map(str::trim).filter(|it| !it.is_empty())
}

/// Changes `when` as `words` say. A new schedule has to say a time.
pub(crate) fn read_when(when: &mut When, words: &ScheduleWords, is_new: bool) -> Result<()> {
    let time_given = said(&words.time);
    let once_given = said(&words.once);
    if time_given.is_some() && once_given.is_some() {
        bail!("Pass either `time` (repeating) or `once` (one-shot), not both.");
    }
    if let Some(once) = once_given {
        if words.every_hours.is_some()
            || words.between.as_deref().is_some_and(|s| !s.trim().is_empty())
            || words.days.as_ref().is_some_and(|d| !d.is_empty())
        {
            bail!("A one-shot `once` schedule cannot use `days`, `every_hours`, or `between`.");
        }
        *when = once_of(once)?;
    } else {
        if let Some(time) = time_given {
            let (next_hour, next_minute) = time_of(time)?;
            match when {
                When::Clock { hour, minute, every_hours, between, .. } => {
                    *hour = next_hour;
                    *minute = next_minute;
                    if next_hour.is_some() {
                        *every_hours = None;
                        *between = None;
                    }
                }
                When::Once { .. } => {
                    *when = When::Clock {
                        days: Vec::new(),
                        hour: next_hour,
                        minute: next_minute,
                        every_hours: None,
                        between: None,
                    };
                }
                When::Unknown => bail!("Update Icebow before changing this schedule."),
            }
        } else if is_new {
            bail!("A new schedule needs `time` (\"HH:MM\" or \":MM\") or `once` (\"YYYY-MM-DD HH:MM\").");
        }
        let wants_clock_edit = words.every_hours.is_some() || words.between.is_some() || words.days.is_some();
        if wants_clock_edit {
            let When::Clock { days, hour, every_hours, between, .. } = when else {
                bail!("Only repeating schedules can use `days`, `every_hours`, or `between`.");
            };
            if let Some(step) = words.every_hours {
                if step == 1 {
                    *every_hours = None;
                } else if (2..=12).contains(&step) {
                    if hour.is_some() {
                        bail!("Only hourly schedules (\":MM\") can use `every_hours`.");
                    }
                    *every_hours = Some(step);
                } else {
                    bail!("Invalid `every_hours` `{step}`: use 1 (every hour) or 2..=12.");
                }
            }
            if let Some(window) = &words.between {
                let trimmed = window.trim();
                if trimmed.is_empty() {
                    *between = None;
                } else {
                    if hour.is_some() {
                        bail!("Only hourly schedules (\":MM\") can use `between`.");
                    }
                    let parsed = between_of(trimmed)?;
                    *between = (!parsed.is_all_day()).then_some(parsed);
                }
            }
            if let Some(wanted_days) = &words.days {
                *days = wanted_days.iter().map(|day| day_of(day)).collect::<Result<_>>()?;
                days.sort_unstable();
                days.dedup();
            }
        }
    }
    Ok(())
}

/// Changes `policy` as `words` say.
pub(crate) fn read_policy(policy: &mut SchedulePolicy, words: &ScheduleWords) -> Result<()> {
    if let Some(ac) = words.on_ac_power {
        policy.on_ac_power = ac;
    }
    if let Some(mins) = words.skip_if_late_mins {
        if mins == 0 {
            policy.on_miss = OnMiss::RunOnce;
        } else if mins <= 1440 {
            policy.on_miss = OnMiss::SkipIfLate { mins };
        } else {
            bail!("Invalid `skip_if_late_mins` `{mins}`: use 0 (run on wake) or 1..=1440.");
        }
    }
    match words.on_overlap.as_deref().map(str::trim) {
        None => {}
        Some("" | "skip") => policy.on_overlap = OnOverlap::Skip,
        Some("cancel_previous") => policy.on_overlap = OnOverlap::CancelPrevious,
        Some(other) => bail!("Unknown `on_overlap` `{other}` (use \"skip\" or \"cancel_previous\")."),
    }
    if let Some(mins) = words.max_mins {
        if mins == 0 {
            policy.max_mins = None;
        } else if mins <= 1440 {
            policy.max_mins = Some(mins);
        } else {
            bail!("Invalid `max_mins` `{mins}`: use 0 (no limit) or 1..=1440.");
        }
    }
    if let Some(quiet) = words.quiet_when_clear {
        policy.quiet_when_clear = quiet;
    }
    match words.memory.as_deref().map(str::trim) {
        None => {}
        Some("" | "fresh") => policy.memory = Memory::Fresh,
        Some("last_summary") => policy.memory = Memory::LastSummary,
        Some(other) => bail!("Unknown `memory` `{other}` (use \"fresh\" or \"last_summary\")."),
    }
    Ok(())
}

/// The project of `projects`, those of the computer called `computer`, that `wanted` names by id, path or
/// name.
pub(crate) fn project_called(projects: &[Project], wanted: &str, computer: &str) -> Result<ProjectId> {
    let path = |path: &str| path.trim_end_matches(['/', '\\']).to_owned();
    let exact = projects.iter().find(|it| it.id.0 == wanted || path(&it.path) == path(wanted));
    if let Some(found) = exact {
        return Ok(found.id.clone());
    }
    let named: Vec<_> = projects.iter().filter(|it| it.name.eq_ignore_ascii_case(wanted)).collect();
    match named.as_slice() {
        [only] => Ok(only.id.clone()),
        [] => {
            let known: Vec<&str> = projects.iter().map(|it| it.name.as_str()).collect();
            bail!("There is no project {wanted} on {}. There is: {}.", computer, known.join(", "))
        }
        several => {
            let paths: Vec<&str> = several.iter().map(|it| it.path.as_str()).collect();
            bail!("Several projects on {} are called {wanted}. Name one by path: {}.", computer, paths.join(", "))
        }
    }
}

/// The hour, none for every hour, and the minute that `time` says.
fn time_of(time: &str) -> Result<(Option<u8>, u8)> {
    let read = || {
        let (hour, minute) = time.split_once(':')?;
        let hour = match hour {
            "" => None,
            hour => Some(hour.parse().ok().filter(|hour| *hour < 24)?),
        };
        Some((hour, minute.parse().ok().filter(|minute| *minute < 60)?))
    };
    read().with_context(|| format!("There is no time {time}: use \"HH:MM\" (24-hour), or \":MM\" for every hour."))
}

fn parse_hour_bound(raw: &str, max: u8) -> Option<u8> {
    let raw = raw.trim();
    if let Some((h, m)) = raw.split_once(':') {
        if m.trim() != "00" {
            return None;
        }
        return h.trim().parse::<u8>().ok().filter(|&v| v <= max);
    }
    raw.parse::<u8>().ok().filter(|&v| v <= max)
}

fn between_of(raw: &str) -> Result<HourRange> {
    let read = || {
        let (a, b) = raw.split_once('-').or_else(|| raw.split_once('\u{2013}'))?;
        let start = parse_hour_bound(a, 23)?;
        let end = parse_hour_bound(b, 24)?;
        let range = HourRange { start, end };
        range.is_valid().then_some(range)
    };
    read().with_context(|| {
        format!("There is no active-hours window `{raw}`: use whole 24-hour bounds like \"09:00-18:00\".")
    })
}

fn day_of(wanted: &str) -> Result<u8> {
    let wanted = wanted.trim();
    let is = |day: &str| day.eq_ignore_ascii_case(wanted) || day[..3].eq_ignore_ascii_case(wanted);
    let found = DAYS.iter().position(|day| is(day)).and_then(|at| u8::try_from(at).ok());
    found.with_context(|| format!("There is no day {wanted}: use mon, tue, wed, thu, fri, sat or sun."))
}

fn once_of(raw: &str) -> Result<When> {
    let read = || {
        let (date_str, time_str) = raw.trim().split_once(' ').or_else(|| raw.trim().split_once('T'))?;
        let mut date_parts = date_str.trim().split('-');
        let year = date_parts.next()?.parse::<i32>().ok()?;
        let month = date_parts.next()?.parse::<u8>().ok()?;
        let day = date_parts.next()?.parse::<u8>().ok()?;
        if date_parts.next().is_some() {
            return None;
        }
        NaiveDate::from_ymd_opt(year, u32::from(month), u32::from(day))?;
        let (hour_str, min_str) = time_str.trim().split_once(':')?;
        let hour = hour_str.parse::<u8>().ok().filter(|&h| h < 24)?;
        let minute = min_str.parse::<u8>().ok().filter(|&m| m < 60)?;
        Some(When::Once { year, month, day, hour, minute })
    };
    read().with_context(|| {
        format!("There is no one-shot date and time `{raw}`: use \"YYYY-MM-DD HH:MM\" (24-hour, host local clock).")
    })
}

/// When it runs, for an agent or a person to read.
pub(crate) fn when(when: &When) -> String {
    match when {
        When::Once { year, month, day, hour, minute } => {
            format!("once on {year:04}-{month:02}-{day:02} at {hour:02}:{minute:02}")
        }
        When::Unknown => "on a schedule from a newer Icebow".to_owned(),
        When::Clock { days, hour, minute, every_hours, between } => {
            let days_label = match days.as_slice() {
                [] => "every day".to_owned(),
                [0, 1, 2, 3, 4] => "every weekday".to_owned(),
                days => {
                    let names: Vec<String> = days
                        .iter()
                        .filter_map(|day| DAYS.get(usize::from(*day)))
                        .map(|day| (*day).to_owned())
                        .collect();
                    format!("every {}", attached::listed(&names))
                }
            };
            match hour {
                Some(hour) => format!("{days_label} at {hour:02}:{minute:02}"),
                None => {
                    let step = match every_hours {
                        Some(n) if *n > 1 => format!("every {n} hours"),
                        _ => "every hour".to_owned(),
                    };
                    let window =
                        between.map(|r| format!(" between {:02}:00 and {:02}:00", r.start, r.end)).unwrap_or_default();
                    if days.is_empty() {
                        format!("{step} at :{minute:02}{window}")
                    } else {
                        format!("{days_label}, {step} at :{minute:02}{window}")
                    }
                }
            }
        }
    }
}
