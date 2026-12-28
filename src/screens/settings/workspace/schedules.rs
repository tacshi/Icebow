//! Settings → Schedules: work a computer begins by itself at the times the person chose.

use std::time::Duration;

use icebow_proto::{Base, Branching, Call, Missed, Schedule, Times};
use nsh_core::prelude::*;

use super::{Open, per_computer};
use crate::{
    desk::Desk,
    host::{Host, off_thread},
    i18n::{Tr, tr, tr_args, tr_args_string, tr_string},
    timeline,
    ui::{
        Icon, NavFocusable, Pick, PickStyle, Size, Type, Variant, button, compact, confirm_destructive, glyph_tile,
        group_of, label, note, pick, row_button, rule, setting, spaced, tile_row, toggle, words_input,
    },
};

/// How long the computer may take to answer.
const SLOW: Duration = Duration::from_secs(20);
/// How long one that is started by hand may not be started again.
const STARTS: Duration = Duration::from_secs(3);
/// How far apart the minutes offered are.
const MINUTES: u8 = 5;

const HOURLY: &str = "hourly";
const DAILY: &str = "daily";
const WEEKDAYS: &str = "weekdays";
const WEEKLY: &str = "weekly";

/// How often `times` come, as the person chooses it.
fn repeats(times: &Times) -> &'static str {
    match (times.hour, times.days.as_slice()) {
        (None, _) => HOURLY,
        (_, []) => DAILY,
        (_, [0, 1, 2, 3, 4]) => WEEKDAYS,
        _ => WEEKLY,
    }
}

/// `times` coming as often as `chosen` says, at the same time of day where they had one.
fn repeating(times: &Times, chosen: &str) -> Times {
    let hour = (chosen != HOURLY).then(|| times.hour.unwrap_or(9));
    let days = match chosen {
        WEEKDAYS => (0..5).collect(),
        WEEKLY => vec![times.days.first().copied().unwrap_or(0)],
        _ => Vec::new(),
    };
    Times { days, hour, minute: times.minute }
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

fn says_when(times: &Times) -> String {
    let Some(hour) = times.hour else {
        return tr_args_string("settings.schedules.says.hourly", &[("minute", &format!("{:02}", times.minute))]);
    };
    let time = format!("{hour:02}:{:02}", times.minute);
    match repeats(times) {
        DAILY => tr_args_string("settings.schedules.says.daily", &[("time", &time)]),
        WEEKDAYS => tr_args_string("settings.schedules.says.weekdays", &[("time", &time)]),
        _ => {
            let days = times.days.iter().map(|day| day_name(*day)).collect::<Vec<_>>().join(", ");
            tr_args_string("settings.schedules.says.weekly", &[("days", &days), ("time", &time)])
        }
    }
}

fn says(host: Host, schedule: &Schedule) -> String {
    let mut parts = vec![says_when(&schedule.times)];
    if schedule.paused {
        parts.push(tr_string("settings.schedules.paused"));
    } else if let Some(next) = schedule.next_ms {
        parts.push(tr_args_string("settings.schedules.next", &[("wait", &timeline::resets_in(host.now_ms(), next))]));
    }
    match &schedule.missed {
        Some(Missed::StillGoing) => parts.push(tr_string("settings.schedules.still_going")),
        Some(Missed::Failed { why }) => {
            parts.push(tr_args_string("settings.schedules.did_not_start", &[("why", why)]));
        }
        Some(Missed::Unknown) | None => {}
    }
    parts.join(" \u{00b7} ")
}

pub(in crate::screens::settings) fn schedules(desk: Desk, open: Open) -> impl IntoElement {
    per_computer(desk, open, move |host, open| {
        // The one being written: with no id when it is new.
        let written = signal(None::<Schedule>);
        dynamic(move || {
            let writing = written.with(Option::is_some);
            untracked(|| {
                if writing {
                    form(host, written).into_element()
                } else {
                    list(desk, host, open, written).into_element()
                }
            })
        })
        .into_element()
    })
}

fn list(desk: Desk, host: Host, open: Open, written: Signal<Option<Schedule>>) -> impl IntoElement {
    let kept = computed(move || host.settings().and_then(|settings| settings.schedules));
    let all = move || kept.get().unwrap_or_default();
    let row = move |one: ReadSignal<Schedule>, index: ReadSignal<usize>| {
        // A row's own place among those the arrow keys go through, before the button below them.
        let order = move |at: u16| 10 + (untracked(|| index.get()).min(200) as u16) * 4 + at;
        let title = move || one.with(|one| SharedString::from(one.text.lines().next().unwrap_or_default().to_owned()));
        let under = label(move || SharedString::from(one.with(|one| says(host, one))), Type::Micro)
            .number_of_lines(2)
            .text_color(crate::ui::paint::MUTED_FG);
        let edit = move || written.set(Some(one.get_untracked()));
        let edits = tile_row(glyph_tile(Icon::Calendar), title, under, view())
            .accessibility_label(move || Some(tr_args("settings.schedules.edit", &[("title", &title())])))
            .on_press(edit)
            .nav_focus_in_trap(2, order(0), false, move || {
                edit();
                true
            });
        let last = move || one.with(|one| one.session.clone());
        let open_last = move || {
            if let Some(session) = last() {
                open.set(None);
                desk.open_on(&host, &session);
            }
        };
        // Pressed twice, it would start two.
        let begins = signal(false);
        let begin = move || {
            if begins.get_untracked() {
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
            .gap_2()
            .child(when(
                move || last().is_some(),
                move || {
                    row_button(Tr("settings.schedules.open_last"), false).on_press(open_last).nav_focus_in_trap(
                        2,
                        order(1),
                        false,
                        move || {
                            open_last();
                            true
                        },
                    )
                },
            ))
            .child(
                row_button(Tr("settings.schedules.start_now"), false)
                    .disabled(move || begins.get())
                    .on_press(begin)
                    .nav_focus_in_trap(2, order(2), false, move || {
                        begin();
                        true
                    }),
            )
            .child(toggle(
                title,
                move || !one.with(|one| one.paused),
                move |on| {
                    host.command(Call::SaveSchedule { schedule: Schedule { paused: !on, ..one.get_untracked() } })
                },
            ));
        let across = !compact();
        view().child(when(move || index.get() > 0, rule)).child(
            view()
                .py_1()
                .gap_2()
                .when(across, |v| v.flex_row().items_center())
                .child(view().when(across, |v| v.flex_1().min_w(px(0.0))).child(edits))
                .child(acts),
        )
    };
    let begin_new = move || {
        let times = Times { hour: Some(9), ..Times::default() };
        written.set(Some(Schedule { times, ..Schedule::default() }));
    };
    let add = when(
        move || kept.with(Option::is_some),
        move || {
            view().flex_row().py_2().child(
                row_button(Tr("settings.schedules.new"), false)
                    .test_id("schedule-new")
                    .on_press(begin_new)
                    .nav_focus_in_trap(2, 1000, false, move || {
                        begin_new();
                        true
                    }),
            )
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
    let content = view().child(empty).child(each(all, |one: &Schedule| one.id.clone(), row)).child(add);
    view().child(group_of(Tr("settings.schedules.title"), spaced(content))).child(note(Tr("settings.schedules.about")))
}

fn picks<K: Into<SharedString>, N: Into<SharedString>>(all: impl IntoIterator<Item = (K, N)>) -> Vec<Pick> {
    all.into_iter()
        .map(|(key, name)| Pick { key: key.into(), name: name.into(), about: SharedString::default() })
        .collect()
}

fn form(host: Host, written: Signal<Option<Schedule>>) -> impl IntoElement {
    let change = move |change: &dyn Fn(&mut Schedule)| written.update(|one| one.iter_mut().for_each(change));
    let of = move |read: fn(&Schedule) -> SharedString| {
        move || written.with(|one| one.as_ref().map(read).unwrap_or_default())
    };
    let times = move || written.with(|one| one.as_ref().map(|one| one.times.clone()).unwrap_or_default());
    let set_times = move |times: Times| change(&|one| one.times = times.clone());
    let row =
        |name: &'static str, control: AnyElement| view().child(rule()).child(setting(Tr(name), "", control, compact()));
    let never = || false;

    let text = words_input(
        of(|one| one.text.clone().into()),
        move |text| change(&|one| one.text = text.to_owned()),
        tr("settings.schedules.what"),
        move || tr_string("settings.schedules.what_for_example"),
    )
    .test_id("schedule-text");

    let projects = move || {
        let none = (String::new(), tr_string("settings.schedules.no_project"));
        let all = host.projects_by_recent().into_iter().map(|(project, _)| (project.id.0, project.name));
        picks(std::iter::once(none).chain(all))
    };
    let project = pick(
        PickStyle::Standard,
        || tr("settings.schedules.project"),
        projects,
        of(|one| one.projects.first().map(|id| id.0.clone()).unwrap_or_default().into()),
        never,
        move |key| {
            let chosen: Vec<_> = host
                .projects_by_recent()
                .into_iter()
                .map(|(project, _)| project.id)
                .filter(|id| *id.0 == **key)
                .collect();
            change(&|one| {
                one.projects = chosen.clone();
                // A branch is of a project.
                one.branching = one.branching.take().filter(|_| !one.projects.is_empty());
            });
        },
    );
    let agents = move || {
        let usual = (String::new(), tr_string("settings.schedules.usual_agent"));
        picks(std::iter::once(usual).chain(host.agents().into_iter().map(|agent| (agent.id, agent.name))))
    };
    let agent = pick(
        PickStyle::Standard,
        || tr("settings.schedules.agent"),
        agents,
        of(|one| one.agent.clone().unwrap_or_default().into()),
        never,
        move |key| change(&|one| one.agent = (!key.is_empty()).then(|| key.to_string())),
    );
    let often = pick(
        PickStyle::Standard,
        || tr("settings.schedules.repeats"),
        || {
            picks([
                (HOURLY, tr("settings.schedules.hourly")),
                (DAILY, tr("settings.schedules.daily")),
                (WEEKDAYS, tr("settings.schedules.weekdays")),
                (WEEKLY, tr("settings.schedules.weekly")),
            ])
        },
        move || repeats(&times()).into(),
        never,
        move |key| set_times(repeating(&times(), key)),
    );
    let day = when(
        move || repeats(&times()) == WEEKLY,
        move || {
            row(
                "settings.schedules.day",
                pick(
                    PickStyle::Standard,
                    || tr("settings.schedules.day"),
                    || picks((0..7).map(|day| (day.to_string(), day_name(day)))),
                    move || times().days.first().copied().unwrap_or(0).to_string().into(),
                    never,
                    move |key| set_times(Times { days: key.parse().into_iter().collect(), ..times() }),
                ),
            )
        },
    );
    let hour = when(
        move || times().hour.is_some(),
        move || {
            pick(
                PickStyle::Standard,
                || tr("settings.schedules.hour"),
                || picks((0..24).map(|hour| (hour.to_string(), format!("{hour:02}")))),
                move || times().hour.unwrap_or(0).to_string().into(),
                never,
                move |key| set_times(Times { hour: key.parse().ok(), ..times() }),
            )
        },
    );
    let minutes = move || {
        let now = times().minute;
        let offered = (0..60).filter(|minute| minute % MINUTES == 0 || *minute == now);
        picks(offered.map(|minute| (minute.to_string(), format!(":{minute:02}"))))
    };
    let minute = pick(
        PickStyle::Standard,
        || tr("settings.schedules.minute"),
        minutes,
        move || times().minute.to_string().into(),
        never,
        move |key| set_times(Times { minute: key.parse().unwrap_or(0), ..times() }),
    );
    let own_branch = when(
        move || written.with(|one| one.as_ref().is_some_and(|one| !one.projects.is_empty())),
        move || {
            view().child(rule()).child(setting(
                Tr("settings.schedules.own_branch"),
                Tr("settings.schedules.own_branch_about"),
                toggle(
                    Tr("settings.schedules.own_branch"),
                    move || written.with(|one| one.as_ref().is_some_and(|one| one.branching.is_some())),
                    move |on| change(&|one| one.branching = on.then_some(Branching::New { from: Base::Trunk })),
                ),
                false,
            ))
        },
    );

    let saving = signal(false);
    let can_save =
        move || !saving.get() && written.with(|one| one.as_ref().is_some_and(|one| !one.text.trim().is_empty()));
    let close = move || {
        let _ = written.try_set(None);
    };
    // What was written stays until the computer has it.
    let ask = move |call: Call| {
        let asker = host.asker();
        saving.set(true);
        drop(spawn(async move {
            let answer = off_thread(move || asker.ask(call, SLOW)).await;
            let _ = saving.try_set(false);
            match answer {
                Some(Ok(_)) => close(),
                Some(Err(why)) => host.say(why),
                None => {}
            }
        }));
    };
    let save = move || {
        if let Some(schedule) = written.get_untracked().filter(|_| untracked(can_save)) {
            dismiss_keyboard();
            ask(Call::SaveSchedule { schedule });
        }
    };
    let id = untracked(|| written.with(|one| one.as_ref().map(|one| one.id.clone()).unwrap_or_default()));
    let is_new = id.is_empty();
    let id = stored(id);
    let remove = move || {
        confirm_destructive(
            tr("settings.schedules.remove_title"),
            tr("settings.schedules.remove_about"),
            tr("common.remove"),
            move || ask(Call::RemoveSchedule { id: id.get() }),
        );
    };
    let remove = (!is_new).then(|| {
        row_button(Tr("common.remove"), true).on_press(remove).nav_focus_in_trap(2, 20, false, move || {
            remove();
            true
        })
    });
    let acts = view()
        .flex_row()
        .items_center()
        .gap_2()
        .py_3()
        .child(remove)
        .child(view().flex_1())
        .child(row_button(Tr("common.cancel"), false).on_press(close).nav_focus_in_trap(2, 21, false, move || {
            close();
            true
        }))
        .child(
            button(Variant::Primary, Size::Sm, Tr("common.save"))
                .test_id("schedule-save")
                .disabled(move || !can_save())
                .on_press(save)
                .nav_focus_in_trap(2, 22, false, move || {
                    save();
                    true
                }),
        );
    let time = view().flex_row().items_center().gap_2().child(hour).child(minute).into_element();
    let what = view()
        .py_3()
        .gap_2()
        .child(label(Tr("settings.schedules.what"), Type::Body).font_weight(FontWeight::MEDIUM))
        .child(text);
    let content = view()
        .child(what)
        .child(row("settings.schedules.project", project))
        .child(own_branch)
        .child(row("settings.schedules.agent", agent))
        .child(row("settings.schedules.repeats", often))
        .child(day)
        .child(row("settings.schedules.time", time))
        .child(rule())
        .child(acts);
    let title = if is_new { "settings.schedules.new" } else { "settings.schedules.title" };
    view().child(group_of(Tr(title), content)).child(note(Tr("settings.schedules.about")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn how_often_it_repeats_is_changed_without_losing_the_time_of_day() {
        let at = Times { hour: Some(18), minute: 30, ..Times::default() };
        for often in [HOURLY, DAILY, WEEKDAYS, WEEKLY] {
            let times = repeating(&at, often);
            assert!(times.minute == 30);
            assert_eq!(repeats(&times), often);
        }
        assert_eq!(repeating(&repeating(&at, WEEKLY), DAILY), at);
        assert_eq!(repeating(&repeating(&at, HOURLY), DAILY).hour, Some(9), "an hourly one has no hour to keep");
    }
}
