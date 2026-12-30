//! Settings → Schedules: work a computer begins by itself at the times the person chose.

mod form;
mod history;
mod managed;
mod runs_with;

use std::time::Duration;

use icebow_proto::{Call, Gate, HourRange, Memory, Missed, OnMiss, OnOverlap, Schedule, SchedulePolicy, When};
use nsh_core::prelude::*;

use super::{Open, per_computer};
use crate::{
    desk::Desk,
    host::Host,
    i18n::{Tr, tr, tr_args, tr_args_string, tr_string},
    timeline,
    ui::{
        Icon, NavFocusable, Pick, RowIconTone, Type, compact, glides, glyph_tile, group_of_with_action, grouped, label,
        marked_tile_row, note, row_ghost_icon_button, rule, spaced, suggestion,
    },
};

/// How long the computer may take to answer.
const SLOW: Duration = Duration::from_secs(20);
/// How long a gate check call may take (matches daemon's 30s timeout + buffer).
const GATE_WAIT: Duration = Duration::from_secs(38);
/// How long one that is started by hand may not be started again.
const STARTS: Duration = Duration::from_secs(3);
/// How far apart the minutes offered are.
const MINUTES: u8 = 5;
/// Multi-hour steps offered in the UI.
const HOUR_STEPS: [u8; 4] = [2, 3, 4, 6];

const HOURLY: &str = "hourly";
const EVERY_FEW: &str = "every_few";
const DAILY: &str = "daily";
const WEEKDAYS: &str = "weekdays";
const WEEKLY: &str = "weekly";
const ONCE: &str = "once";

const HOURS_ALL: &str = "all";
const HOURS_WORK: &str = "work";
const HOURS_DAY: &str = "day";
const HOURS_CUSTOM: &str = "custom";

const WORK_HOURS: HourRange = HourRange { start: 9, end: 18 };
const DAY_HOURS: HourRange = HourRange { start: 7, end: 22 };
const CUSTOM_DEFAULT_HOURS: HourRange = HourRange { start: 8, end: 20 };

fn ymd_from_unix_ms(ms: u64) -> (i32, u8, u8) {
    let days = (ms / 86_400_000) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + i64::from(m <= 2)) as i32;
    (year, m as u8, d as u8)
}

fn is_valid_ymd(year: i32, month: u8, day: u8) -> bool {
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let max_day = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    day <= max_day
}

fn parse_ymd(raw: &str) -> Option<(i32, u8, u8)> {
    let mut parts = raw.trim().split('-');
    let year = parts.next()?.parse::<i32>().ok()?;
    let month = parts.next()?.parse::<u8>().ok()?;
    let day = parts.next()?.parse::<u8>().ok()?;
    if parts.next().is_some() || !is_valid_ymd(year, month, day) {
        return None;
    }
    Some((year, month, day))
}

fn default_once_date(now_ms: u64, tz_offset_mins: i16) -> (i32, u8, u8) {
    let local_ms =
        (now_ms as i64).saturating_add(i64::from(tz_offset_mins) * 60_000).saturating_add(86_400_000).max(0) as u64;
    ymd_from_unix_ms(local_ms)
}

fn clock_parts(when: &When) -> (Vec<u8>, Option<u8>, u8, Option<u8>, Option<HourRange>) {
    match when {
        When::Clock { days, hour, minute, every_hours, between } => {
            (days.clone(), *hour, *minute, *every_hours, *between)
        }
        When::Once { hour, minute, .. } => (Vec::new(), Some(*hour), *minute, None, None),
        When::Unknown => (Vec::new(), Some(9), 0, None, None),
    }
}

fn is_subdaily(when: &When) -> bool {
    matches!(when, When::Clock { hour: None, .. })
}

/// How often `when` comes, as the person chooses it.
fn repeats(when: &When) -> &'static str {
    match when {
        When::Once { .. } => ONCE,
        When::Clock { hour: None, every_hours: Some(step), .. } if *step > 1 => EVERY_FEW,
        When::Clock { hour: None, .. } => HOURLY,
        When::Clock { days, .. } if days.is_empty() => DAILY,
        When::Clock { days, .. } if days.as_slice() == [0, 1, 2, 3, 4] => WEEKDAYS,
        _ => WEEKLY,
    }
}

/// `when` coming as often as `chosen` says, keeping the time of day where it applies.
fn repeating(when: &When, chosen: &str, now_ms: u64, tz_offset_mins: i16) -> When {
    let (prev_days, prev_hour, minute, prev_step, prev_between) = clock_parts(when);
    match chosen {
        ONCE => {
            let (year, month, day) = match when {
                When::Once { year, month, day, .. } => (*year, *month, *day),
                _ => default_once_date(now_ms, tz_offset_mins),
            };
            When::Once { year, month, day, hour: prev_hour.unwrap_or(9), minute }
        }
        HOURLY => When::Clock { days: Vec::new(), hour: None, minute, every_hours: None, between: prev_between },
        EVERY_FEW => When::Clock {
            days: Vec::new(),
            hour: None,
            minute,
            every_hours: Some(prev_step.filter(|&step| step > 1).unwrap_or(3)),
            between: prev_between,
        },
        WEEKDAYS => When::Clock {
            days: (0..5).collect(),
            hour: Some(prev_hour.unwrap_or(9)),
            minute,
            every_hours: None,
            between: None,
        },
        WEEKLY => When::Clock {
            days: vec![prev_days.first().copied().unwrap_or(0)],
            hour: Some(prev_hour.unwrap_or(9)),
            minute,
            every_hours: None,
            between: None,
        },
        _ => When::Clock {
            days: Vec::new(),
            hour: Some(prev_hour.unwrap_or(9)),
            minute,
            every_hours: None,
            between: None,
        },
    }
}

fn hours_preset(between: Option<HourRange>, custom_open: bool) -> &'static str {
    if custom_open {
        return HOURS_CUSTOM;
    }
    match between {
        None => HOURS_ALL,
        Some(range) if range == WORK_HOURS => HOURS_WORK,
        Some(range) if range == DAY_HOURS => HOURS_DAY,
        Some(_) => HOURS_CUSTOM,
    }
}

fn is_custom_hours(between: Option<HourRange>) -> bool {
    matches!(between, Some(range) if range != WORK_HOURS && range != DAY_HOURS)
}

fn day_name(day: u8) -> String {
    tr_string(match day {
        0 => "settings.schedules.days.monday",
        1 => "settings.schedules.days.tuesday",
        2 => "settings.schedules.days.wednesday",
        3 => "settings.schedules.days.thursday",
        4 => "settings.schedules.days.friday",
        5 => "settings.schedules.days.saturday",
        _ => "settings.schedules.days.sunday",
    })
}

fn display_title(schedule: &Schedule) -> String {
    let trimmed = schedule.title.trim();
    if !trimmed.is_empty() {
        return trimmed.to_owned();
    }
    schedule.text.lines().next().unwrap_or_default().to_owned()
}

pub(in crate::screens) fn says_when(when: &When) -> String {
    match when {
        When::Once { year, month, day, hour, minute } => {
            let date = format!("{year:04}-{month:02}-{day:02}");
            let time = format!("{hour:02}:{minute:02}");
            tr_args_string("settings.schedules.says.once", &[("date", &date), ("time", &time)])
        }
        When::Unknown => tr_string("settings.schedules.update_that_icebow"),
        When::Clock { days, hour, minute, every_hours, between } => {
            let Some(hour) = hour else {
                let min = format!("{minute:02}");
                let base = match every_hours {
                    Some(hours) if *hours > 1 => tr_args_string(
                        "settings.schedules.says.every_hours",
                        &[("hours", &hours.to_string()), ("minute", &min)],
                    ),
                    _ => tr_args_string("settings.schedules.says.hourly", &[("minute", &min)]),
                };
                let Some(range) = between else {
                    return base;
                };
                return tr_args_string(
                    "settings.schedules.says.between",
                    &[
                        ("when", &base),
                        ("start", &format!("{:02}:00", range.start)),
                        ("end", &format!("{:02}:00", range.end)),
                    ],
                );
            };
            let time = format!("{hour:02}:{minute:02}");
            match repeats(when) {
                DAILY => tr_args_string("settings.schedules.says.daily", &[("time", &time)]),
                WEEKDAYS => tr_args_string("settings.schedules.says.weekdays", &[("time", &time)]),
                _ => {
                    let days = days.iter().map(|day| day_name(*day)).collect::<Vec<_>>().join(", ");
                    tr_args_string("settings.schedules.says.weekly", &[("days", &days), ("time", &time)])
                }
            }
        }
    }
}

fn says_on_miss(on_miss: OnMiss) -> String {
    match on_miss {
        OnMiss::RunOnce | OnMiss::Unknown => String::new(),
        OnMiss::SkipIfLate { mins: 60 } => tr_string("settings.schedules.on_miss_skip_1h"),
        OnMiss::SkipIfLate { mins } => {
            tr_args_string("settings.schedules.on_miss_skip_mins", &[("mins", &mins.to_string())])
        }
    }
}

fn more_options_summary(schedule: &Schedule) -> String {
    let mut parts = Vec::new();
    match &schedule.gate {
        Some(Gate::NewCommits) => parts.push(tr_string("settings.schedules.gate_new_commits_short")),
        Some(Gate::Command { .. }) => parts.push(tr_string("settings.schedules.gate_command_short")),
        Some(Gate::Unknown) | None => {}
    }
    if schedule.policy.on_ac_power {
        parts.push(tr_string("settings.schedules.on_ac_power_short"));
    }
    let miss = says_on_miss(schedule.policy.on_miss);
    if !miss.is_empty() {
        parts.push(miss);
    }
    if schedule.policy.on_overlap == OnOverlap::CancelPrevious {
        parts.push(tr_string("settings.schedules.on_overlap_cancel_short"));
    }
    if let Some(mins) = schedule.policy.max_mins {
        parts.push(tr_args_string("settings.schedules.max_mins_short", &[("mins", &mins)]));
    }
    if schedule.policy.quiet_when_clear {
        parts.push(tr_string("settings.schedules.quiet_when_clear_short"));
    }
    if schedule.policy.memory == Memory::LastSummary {
        parts.push(tr_string("settings.schedules.memory_last_summary_short"));
    }
    parts.join(" \u{00b7} ")
}

fn capitalize_first(text: String) -> String {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return text;
    };
    let mut out = String::with_capacity(text.len());
    for ch in first.to_uppercase() {
        out.push(ch);
    }
    out.push_str(chars.as_str());
    out
}

fn schedule_timing(now_ms: f64, schedule: &Schedule) -> String {
    let mut timing = vec![says_when(&schedule.when)];
    if schedule.paused {
        if !matches!(schedule.missed, Some(Missed::PausedAfterFailures)) {
            timing.push(tr_string("settings.schedules.paused"));
        }
    } else if let Some(next) = schedule.next_ms.filter(|_| managed::runs(schedule)) {
        timing.push(tr_args_string("settings.schedules.next", &[("wait", &timeline::resets_in(now_ms, next))]));
    }
    timing.join(" \u{00b7} ")
}

fn schedule_status(missed: Option<&Missed>) -> Option<String> {
    match missed {
        Some(Missed::StillGoing) => Some(tr_string("settings.schedules.still_going")),
        Some(Missed::Late) => Some(tr_string("settings.schedules.missed_late")),
        Some(Missed::SkippedGate) => Some(tr_string("settings.schedules.missed_gate")),
        Some(Missed::OnBattery) => Some(tr_string("settings.schedules.missed_battery")),
        Some(Missed::PausedAfterFailures) => Some(tr_string("settings.schedules.missed_paused_failures")),
        Some(Missed::Failed { why }) => Some(tr_args_string("settings.schedules.did_not_start", &[("why", why)])),
        Some(Missed::Unknown) | None => None,
    }
    .map(capitalize_first)
}

fn starter_templates() -> [(&'static str, Schedule); 3] {
    [
        (
            "settings.schedules.templates.digest_name",
            Schedule {
                title: tr_string("settings.schedules.templates.digest_name"),
                text: tr_string("settings.schedules.templates.digest_text"),
                when: When::Clock {
                    days: (0..5).collect(),
                    hour: Some(8),
                    minute: 30,
                    every_hours: None,
                    between: None,
                },
                ..Schedule::default()
            },
        ),
        (
            "settings.schedules.templates.tests_name",
            Schedule {
                title: tr_string("settings.schedules.templates.tests_name"),
                text: tr_string("settings.schedules.templates.tests_text"),
                when: When::Clock { days: Vec::new(), hour: Some(2), minute: 0, every_hours: None, between: None },
                policy: SchedulePolicy {
                    on_ac_power: true,
                    on_miss: OnMiss::SkipIfLate { mins: 60 },
                    quiet_when_clear: true,
                    ..SchedulePolicy::default()
                },
                ..Schedule::default()
            },
        ),
        (
            "settings.schedules.templates.deps_name",
            Schedule {
                title: tr_string("settings.schedules.templates.deps_name"),
                text: tr_string("settings.schedules.templates.deps_text"),
                when: When::Clock { days: vec![0], hour: Some(9), minute: 0, every_hours: None, between: None },
                ..Schedule::default()
            },
        ),
    ]
}

fn picks<K: Into<SharedString>, N: Into<SharedString>>(all: impl IntoIterator<Item = (K, N)>) -> Vec<Pick> {
    all.into_iter()
        .map(|(key, name)| Pick { key: key.into(), name: name.into(), about: SharedString::default() })
        .collect()
}

/// What a schedule is called and when it comes, on one line.
pub(in crate::screens::settings) fn schedule_line(schedule: &Schedule) -> String {
    format!("{} \u{00b7} {}", display_title(schedule), says_when(&schedule.when))
}

/// `show_plugin` opens the plugin of that id in Settings.
pub(in crate::screens::settings) fn schedules(
    desk: Desk,
    open: Open,
    show_plugin: impl Fn(&str) + Copy + 'static,
) -> impl IntoElement {
    per_computer(desk, open, move |host, open| {
        // The one being written: with no id when it is new.
        let written = signal(None::<Schedule>);
        // The id of the plugin's one being looked at.
        let looked_at = signal(None::<String>);
        let shown = computed(move || (written.with(Option::is_some), looked_at.with(Option::is_some)));
        dynamic(move || {
            let shown = shown.get();
            untracked(|| match shown {
                (true, _) => form::form(host, written).into_element(),
                (false, true) => managed::page(host, looked_at, written, show_plugin).into_element(),
                (false, false) => list(desk, host, open, written, looked_at).into_element(),
            })
        })
        .into_element()
    })
}

fn list(
    desk: Desk,
    host: Host,
    open: Open,
    written: Signal<Option<Schedule>>,
    looked_at: Signal<Option<String>>,
) -> impl IntoElement {
    let kept = computed(move || host.settings().and_then(|settings| settings.schedules));
    let all = move || kept.get().unwrap_or_default();
    let expanded_history = signal(None::<String>);
    let history_state = signal(history::HistoryState::Loading);
    let row = move |one: ReadSignal<Schedule>, index: ReadSignal<usize>| {
        // A row's own place among those the arrow keys go through, after the header button and
        // before the starter templates below.
        let order = move |at: u16| 10 + (untracked(|| index.get()).min(200) as u16) * 5 + at;
        let title = move || one.with(|one| SharedString::from(display_title(one)));
        let timing = move || SharedString::from(one.with(|one| schedule_timing(host.now_ms(), one)));
        let status = move || one.with(managed::standing);
        let has_dots = move || one.with(|one| !one.recent.is_empty());
        let timing_line = view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .child(
                label(timing, Type::Micro)
                    .min_w(px(0.0))
                    .flex_shrink(1.0)
                    .number_of_lines(2)
                    .text_pretty()
                    .text_color(crate::ui::paint::MUTED_FG),
            )
            .child(when(has_dots, move || dynamic(move || history::recent_dots(one.with(|one| one.recent.clone())))));
        let status_line = when(
            move || status().is_some(),
            move || {
                label(move || status().unwrap_or_default(), Type::Micro)
                    .min_w(px(0.0))
                    .number_of_lines(2)
                    .text_pretty()
                    .text_color(crate::ui::paint::MUTED_FG)
            },
        );
        let under = view().min_w(px(0.0)).gap_0p5().child(timing_line).child(status_line);
        let edit = move || {
            let one = one.get_untracked();
            if one.plugin.is_some() {
                looked_at.set(Some(one.id));
            } else {
                written.set(Some(one));
            }
        };
        let spoken = move || {
            one.with(|one| match &one.plugin {
                Some(keeper) => {
                    let name = managed::keeper_name(keeper);
                    tr_args("settings.schedules.open_managed", &[("title", &title()), ("name", &name)])
                }
                None => tr_args("settings.schedules.edit", &[("title", &title())]),
            })
        };
        let marks = managed::marks(move || one.get());
        let edits = marked_tile_row(glyph_tile(Icon::CalendarClock), title, marks, under, view())
            .accessibility_label(move || Some(spoken()))
            .on_press(edit)
            .nav_focus_in_trap(2, order(0), false, move || {
                edit();
                true
            });
        let last = move || one.with(|one| one.session.clone());
        let has_history =
            move || one.with(|one| one.begun_ms.is_some() || !one.recent.is_empty() || one.missed.is_some());
        let is_history_open = move || {
            let id = one.with(|one| one.id.clone());
            expanded_history.with(|open_id| open_id.as_deref() == Some(id.as_str()))
        };
        let toggle_history = move || {
            let id = one.with_untracked(|one| one.id.clone());
            glides();
            if expanded_history.with_untracked(|open_id| open_id.as_deref() == Some(id.as_str())) {
                expanded_history.set(None);
            } else {
                expanded_history.set(Some(id.clone()));
                history::fetch_history(host, id, history_state);
            }
        };
        let open_last = move || {
            if let Some(session) = last() {
                open.set(None);
                desk.open_on(&host, &session);
            }
        };
        // Pressed twice, it would start two.
        let begins = signal(false);
        let begin = move || {
            if begins.get_untracked() || !one.with_untracked(managed::runs) {
                return;
            }
            begins.set(true);
            host.command(Call::BeginSchedule { id: one.with_untracked(|one| one.id.clone()) });
            drop(spawn(async move {
                timer(STARTS).await;
                let _ = begins.try_set(false);
            }));
        };
        let acts = view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap_1p5()
            .child(when(has_history, move || {
                row_ghost_icon_button(
                    || Icon::History,
                    RowIconTone::Neutral,
                    is_history_open,
                    || tr("settings.schedules.history"),
                    move || SharedString::from(format!("{}: {}", tr("settings.schedules.history"), title())),
                )
                .on_press(toggle_history)
                .nav_focus_in_trap(2, order(1), false, move || {
                    toggle_history();
                    true
                })
            }))
            .child(when(
                move || last().is_some(),
                move || {
                    row_ghost_icon_button(
                        || Icon::External,
                        RowIconTone::Neutral,
                        || false,
                        || tr("settings.schedules.open_last"),
                        move || SharedString::from(format!("{}: {}", tr("settings.schedules.open_last"), title())),
                    )
                    .on_press(open_last)
                    .nav_focus_in_trap(2, order(2), false, move || {
                        open_last();
                        true
                    })
                },
            ))
            .child(
                row_ghost_icon_button(
                    || Icon::Run,
                    RowIconTone::Neutral,
                    || false,
                    || tr("settings.schedules.start_now"),
                    move || SharedString::from(format!("{}: {}", tr("settings.schedules.start_now"), title())),
                )
                .disabled(move || begins.get() || !one.with(managed::runs))
                .on_press(begin)
                .nav_focus_in_trap_when(
                    2,
                    order(3),
                    false,
                    move || one.with(managed::runs),
                    move || {
                        begin();
                        true
                    },
                ),
            )
            .child(view().pl_0p5().child(managed::switch(host, move || one.get())));
        let across = !compact();
        view()
            .child(when(move || index.get() > 0, rule))
            .child(
                view()
                    .py_1()
                    .gap_2()
                    .when(across, |v| v.flex_row().items_center())
                    .child(view().when(across, |v| v.flex_1().min_w(px(0.0))).child(edits))
                    .child(acts),
            )
            .child(when(is_history_open, move || history::panel(desk, host, open, history_state, order(4))))
    };
    let begin_new = move || {
        written.set(Some(Schedule::default()));
    };
    let add_action = when(
        move || kept.with(Option::is_some),
        move || {
            row_ghost_icon_button(
                || Icon::Plus,
                RowIconTone::Neutral,
                || false,
                || tr("settings.schedules.new"),
                || tr("settings.schedules.new"),
            )
            .test_id("schedule-new")
            .on_press(begin_new)
            .nav_focus_in_trap(2, 5, false, move || {
                begin_new();
                true
            })
        },
    );
    let starters = when(
        move || kept.with(Option::is_some),
        move || {
            let mut chips = view().flex_row().flex_wrap().items_center().gap_2();
            for (idx, (label_key, preset)) in starter_templates().into_iter().enumerate() {
                let preset_click = preset.clone();
                let preset_key = preset;
                chips = chips.child(
                    suggestion(Tr(label_key))
                        .on_press(move || written.set(Some(preset_click.clone())))
                        .nav_focus_in_trap(2, 1001 + idx as u16, false, move || {
                            written.set(Some(preset_key.clone()));
                            true
                        }),
                );
            }
            view()
                .test_id("schedule-templates")
                .gap_2()
                .when(grouped(), |v| v.px_4().mt_4())
                .when(!grouped(), |v| v.px_1().mb_4())
                .child(
                    label(Tr("settings.schedules.templates_heading"), Type::Micro)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(crate::ui::paint::MUTED_FG),
                )
                .child(chips)
        },
    );
    let empty = when(
        move || all().is_empty(),
        move || {
            note(move || {
                tr(if kept.with(Option::is_some) {
                    "settings.schedules.empty"
                } else {
                    "settings.schedules.update_that_icebow"
                })
            })
        },
    );
    let content = view().test_id("schedules-list").child(empty).child(each(all, |one: &Schedule| one.id.clone(), row));
    let about = view()
        .test_id("schedule-about")
        .when(grouped(), |v| v.px_4().mt_3())
        .when(!grouped(), |v| v.px_1())
        .child(note(Tr("settings.schedules.about")));
    view()
        .child(group_of_with_action(Tr("settings.schedules.title"), add_action, spaced(content)))
        .child(starters)
        .child(about)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn how_often_it_repeats_is_changed_without_losing_the_time_of_day() {
        let now = 20_816 * 86_400_000; // 2026-12-29 00:00Z
        let at = When::Clock { days: Vec::new(), hour: Some(18), minute: 30, every_hours: None, between: None };
        for often in [HOURLY, EVERY_FEW, DAILY, WEEKDAYS, WEEKLY, ONCE] {
            let when = repeating(&at, often, now, 0);
            assert_eq!(clock_parts(&when).2, 30);
            assert_eq!(repeats(&when), often);
        }
        assert_eq!(repeating(&repeating(&at, WEEKLY, now, 0), DAILY, now, 0), at);
        assert_eq!(clock_parts(&repeating(&repeating(&at, HOURLY, now, 0), DAILY, now, 0)).1, Some(9));
        assert_eq!(repeating(&at, ONCE, now, 0), When::Once { year: 2026, month: 12, day: 30, hour: 18, minute: 30 });
        // In UTC+13 (+780m) at 2026-12-28T19:36Z (which is 2026-12-29 08:36 local), tomorrow must be 2026-12-30.
        let dec28_evening_utc = 20_815 * 86_400_000 + 19 * 3_600_000 + 36 * 60_000;
        assert_eq!(default_once_date(dec28_evening_utc, 780), (2026, 12, 30));
        let windowed =
            When::Clock { days: Vec::new(), hour: None, minute: 15, every_hours: None, between: Some(WORK_HOURS) };
        let few = repeating(&windowed, EVERY_FEW, now, 0);
        assert_eq!(clock_parts(&few).3, Some(3));
        assert_eq!(clock_parts(&few).4, Some(WORK_HOURS), "active hours survive switching hourly <-> every few hours");
        assert_eq!(clock_parts(&repeating(&few, DAILY, now, 0)).4, None, "active hours clear on fixed-hour repeat");
    }

    #[test]
    fn display_title_dates_active_hours_and_templates_behave_cleanly() {
        assert_eq!(ymd_from_unix_ms(20_816 * 86_400_000), (2026, 12, 29));
        assert_eq!(parse_ymd("2028-02-29"), Some((2028, 2, 29)));
        assert_eq!(parse_ymd("2026-02-29"), None);
        assert_eq!(parse_ymd("bad"), None);

        let untitled = Schedule { text: "First line\nSecond line".into(), ..Schedule::default() };
        assert_eq!(display_title(&untitled), "First line");
        let titled = Schedule { title: "  Morning check  ".into(), ..untitled };
        assert_eq!(display_title(&titled), "Morning check");

        assert_eq!(hours_preset(None, false), HOURS_ALL);
        assert_eq!(hours_preset(Some(WORK_HOURS), false), HOURS_WORK);
        assert_eq!(hours_preset(Some(DAY_HOURS), false), HOURS_DAY);
        assert_eq!(hours_preset(Some(HourRange { start: 10, end: 16 }), false), HOURS_CUSTOM);
        assert_eq!(hours_preset(Some(WORK_HOURS), true), HOURS_CUSTOM);

        let every_3h_work =
            When::Clock { days: Vec::new(), hour: None, minute: 15, every_hours: Some(3), between: Some(WORK_HOURS) };
        let rendered = says_when(&every_3h_work);
        assert!(
            rendered.contains('3')
                && rendered.contains("15")
                && rendered.contains("09:00")
                && rendered.contains("18:00"),
            "{rendered}"
        );
        let once_str = says_when(&When::Once { year: 2026, month: 12, day: 30, hour: 2, minute: 15 });
        assert!(once_str.contains("2026-12-30") && once_str.contains("02:15"), "{once_str}");

        assert!(says_on_miss(OnMiss::RunOnce).is_empty());
        assert!(!says_on_miss(OnMiss::SkipIfLate { mins: 30 }).is_empty());
        assert!(!says_on_miss(OnMiss::SkipIfLate { mins: 60 }).is_empty());

        let summary = more_options_summary(&Schedule {
            gate: Some(Gate::NewCommits),
            policy: SchedulePolicy {
                on_ac_power: true,
                on_miss: OnMiss::SkipIfLate { mins: 30 },
                on_overlap: OnOverlap::CancelPrevious,
                max_mins: Some(60),
                quiet_when_clear: true,
                memory: Memory::LastSummary,
            },
            ..Schedule::default()
        });
        assert!(!summary.is_empty() && summary.contains('\u{00b7}'), "{summary}");

        for (_, template) in starter_templates() {
            assert!(!template.title.is_empty());
            assert!(!template.text.is_empty());
            assert!(template.id.is_empty());
        }

        assert_eq!(capitalize_first("skipped last time".into()), "Skipped last time");
        assert_eq!(capitalize_first("上次已跳过".into()), "上次已跳过");
        assert_eq!(capitalize_first(String::new()), "");

        let daily_at_9 = When::Clock { days: Vec::new(), hour: Some(9), minute: 0, every_hours: None, between: None };
        let manual_paused = Schedule { when: daily_at_9.clone(), paused: true, ..Schedule::default() };
        assert!(schedule_timing(0.0, &manual_paused).contains("paused"));
        assert_eq!(schedule_status(manual_paused.missed.as_ref()), None);

        let auto_paused = Schedule {
            when: daily_at_9,
            paused: true,
            missed: Some(Missed::PausedAfterFailures),
            ..Schedule::default()
        };
        assert!(
            !schedule_timing(0.0, &auto_paused).contains("paused"),
            "auto-paused schedules must not repeat 'paused' on the timing line"
        );
        assert_eq!(schedule_status(auto_paused.missed.as_ref()).as_deref(), Some("Auto-paused after 3 failures"));
    }
}
