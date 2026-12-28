//! Two-layer editor form for Settings → Schedules: essential fields visible up front, with
//! pre-flight checks, power, and sleep policies behind `More options`.

use icebow_proto::{
    AgentOption, Base, Branching, Call, Chosen, Gate, GateCheck, GateVerdict, HourRange, Memory, OnMiss, OnOverlap,
    OptionKind, Schedule, When,
};
use nsh_core::prelude::*;

use super::{
    CUSTOM_DEFAULT_HOURS, DAILY, DAY_HOURS, EVERY_FEW, GATE_WAIT, HOUR_STEPS, HOURLY, HOURS_ALL, HOURS_CUSTOM,
    HOURS_DAY, HOURS_WORK, MINUTES, ONCE, SLOW, WEEKDAYS, WEEKLY, WORK_HOURS, clock_parts, day_name, default_once_date,
    hours_preset, is_custom_hours, is_subdaily, more_options_summary, parse_ymd, picks, repeating, repeats,
};
use crate::{
    host::Host,
    i18n::{Tr, said, tr, tr_args_string, tr_string},
    ui::{
        Icon, NavFocusable, Pick, PickStyle, Size, Type, Variant, button, compact, confirm_destructive, glides,
        group_of, label, note, pick, row_button, rule, setting, settings_input, soft_toggle_button, toggle,
        words_input,
    },
};

const GATE_ALWAYS: &str = "always";
const GATE_COMMITS: &str = "new_commits";
const GATE_COMMAND: &str = "command";

fn gate_kind(gate: Option<&Gate>) -> &'static str {
    match gate {
        Some(Gate::NewCommits) => GATE_COMMITS,
        Some(Gate::Command { .. }) => GATE_COMMAND,
        Some(Gate::Unknown) | None => GATE_ALWAYS,
    }
}

fn agent_option(host: Host, agent_id: &str, kind: OptionKind) -> Option<AgentOption> {
    host.agents()
        .into_iter()
        .find(|agent| agent.id == agent_id)
        .and_then(|agent| agent.options.into_iter().find(|opt| opt.kind() == Some(kind) && !opt.choices.is_empty()))
}

fn option_row(
    host: Host,
    written: Signal<Option<Schedule>>,
    kind: OptionKind,
    label_key: &'static str,
) -> impl IntoElement {
    let chosen_agent = move || written.with(|one| one.as_ref().and_then(|one| one.agent.clone()));
    dynamic(move || {
        let Some(agent_id) = chosen_agent() else {
            return view().into_element();
        };
        let Some(opt) = agent_option(host, &agent_id, kind) else {
            return view().into_element();
        };
        let opt_id = stored(opt.id.clone());
        let choices = stored(
            opt.choices
                .iter()
                .map(|c| (c.value.clone(), opt.choice_display_name(c).to_owned(), c.about.clone()))
                .collect::<Vec<_>>(),
        );
        let all_picks = move || {
            let default = Pick {
                key: SharedString::default(),
                name: tr("settings.schedules.default_option"),
                about: SharedString::default(),
            };
            std::iter::once(default)
                .chain(choices.get().into_iter().map(|(value, name, about)| Pick {
                    key: value.into(),
                    name: said(&name),
                    about: said(&about),
                }))
                .collect::<Vec<_>>()
        };
        let selected = move || {
            let id = opt_id.get();
            written.with(|one| {
                one.as_ref()
                    .and_then(|one| one.chosen.iter().find(|c| c.id == id))
                    .map(|c| SharedString::from(c.value.clone()))
                    .unwrap_or_default()
            })
        };
        let picker = pick(
            PickStyle::Standard,
            move || tr(label_key),
            all_picks,
            selected,
            || false,
            move |key| {
                let id = opt_id.get();
                written.update(|one| {
                    if let Some(schedule) = one.as_mut() {
                        schedule.chosen.retain(|c| c.id != id);
                        if !key.is_empty() {
                            schedule.chosen.push(Chosen { id: id.clone(), value: key.to_string() });
                        }
                    }
                });
            },
        );
        view().child(rule()).child(setting(Tr(label_key), "", picker, compact())).into_element()
    })
}

fn initial_date_str(when: &When, now_ms: u64, tz_offset_mins: i16) -> String {
    let (year, month, day) = match when {
        When::Once { year, month, day, .. } => (*year, *month, *day),
        _ => default_once_date(now_ms, tz_offset_mins),
    };
    format!("{year:04}-{month:02}-{day:02}")
}

#[derive(Clone, PartialEq, Eq)]
enum GateTestState {
    Idle,
    Running,
    Done(GateCheck),
    Error(String),
}

fn gate_section(host: Host, written: Signal<Option<Schedule>>) -> impl IntoElement {
    let testing = signal(GateTestState::Idle);
    let gate_picks = move || {
        let has_project = written.with(|one| one.as_ref().is_some_and(|s| !s.projects.is_empty()));
        let mut items = vec![(GATE_ALWAYS, tr("settings.schedules.gate_always"))];
        if has_project {
            items.push((GATE_COMMITS, tr("settings.schedules.gate_new_commits")));
        }
        items.push((GATE_COMMAND, tr("settings.schedules.gate_command")));
        picks(items)
    };
    let current_gate_kind =
        move || written.with(|one| SharedString::from(gate_kind(one.as_ref().and_then(|s| s.gate.as_ref()))));
    let gate_pick = pick(
        PickStyle::Standard,
        || tr("settings.schedules.gate"),
        gate_picks,
        current_gate_kind,
        || false,
        move |key| {
            testing.set(GateTestState::Idle);
            written.update(|one| {
                if let Some(schedule) = one.as_mut() {
                    schedule.gate = match key.as_str() {
                        GATE_COMMITS => Some(Gate::NewCommits),
                        GATE_COMMAND => {
                            let prev = match &schedule.gate {
                                Some(Gate::Command { run }) => run.clone(),
                                _ => String::new(),
                            };
                            Some(Gate::Command { run: prev })
                        }
                        _ => None,
                    };
                }
            });
        },
    );

    let run_test = move || {
        let Some(schedule) = written.get_untracked() else { return };
        let Some(gate) = schedule.gate.clone() else { return };
        if matches!(gate, Gate::Command { ref run } if run.trim().is_empty()) {
            return;
        }
        let call = Call::TestScheduleGate {
            id: (!schedule.id.is_empty()).then_some(schedule.id),
            projects: schedule.projects,
            branching: schedule.branching,
            gate,
        };
        let asker = host.asker();
        testing.set(GateTestState::Running);
        drop(spawn(async move {
            match asker.answer(call, GATE_WAIT).await {
                Ok(answer) => match serde_json::from_value::<GateCheck>(answer["check"].clone()) {
                    Ok(check) => {
                        let _ = testing.try_set(GateTestState::Done(check));
                    }
                    Err(why) => {
                        let _ = testing.try_set(GateTestState::Error(why.to_string()));
                    }
                },
                Err(why) => {
                    let _ = testing.try_set(GateTestState::Error(why));
                }
            }
        }));
    };

    let test_result = dynamic(move || match testing.get() {
        GateTestState::Idle => view().into_element(),
        GateTestState::Running => view()
            .pb_2()
            .child(label(Tr("settings.schedules.gate_testing"), Type::Micro).text_color(crate::ui::paint::MUTED_FG))
            .into_element(),
        GateTestState::Error(why) => view()
            .pb_2()
            .child(label(SharedString::from(why), Type::Micro).text_color(crate::ui::paint::DESTRUCTIVE))
            .into_element(),
        GateTestState::Done(check) => {
            let key = match check.verdict {
                GateVerdict::Run => "settings.schedules.gate_test_run",
                GateVerdict::Skip => "settings.schedules.gate_test_skip",
                GateVerdict::Fail | GateVerdict::Unknown => "settings.schedules.gate_test_fail",
            };
            let text = SharedString::from(tr_args_string(key, &[("ms", &check.elapsed_ms), ("detail", &check.detail)]));
            let tone = match check.verdict {
                GateVerdict::Run => crate::ui::paint::LIVE,
                GateVerdict::Skip => crate::ui::paint::MUTED_FG,
                GateVerdict::Fail | GateVerdict::Unknown => crate::ui::paint::DESTRUCTIVE,
            };
            view().pb_2().child(label(text, Type::Micro).text_pretty().text_color(tone)).into_element()
        }
    });

    let test_button = move || {
        let busy = move || matches!(testing.get(), GateTestState::Running);
        let disabled = move || {
            busy()
                || written.with(|one| match one.as_ref().and_then(|s| s.gate.as_ref()) {
                    None | Some(Gate::Unknown) => true,
                    Some(Gate::Command { run }) => run.trim().is_empty(),
                    Some(Gate::NewCommits) => false,
                })
        };
        row_button(Tr("settings.schedules.gate_test"), false)
            .test_id("schedule-gate-test")
            .disabled(disabled)
            .on_press(run_test)
            .nav_focus_in_trap(2, 19, false, move || {
                run_test();
                true
            })
    };

    let gate_control = view().flex_row().items_center().gap_2().child(gate_pick).child(when(
        move || written.with(|one| matches!(one.as_ref().and_then(|s| s.gate.as_ref()), Some(Gate::NewCommits))),
        test_button,
    ));

    let cmd_row = when(
        move || written.with(|one| matches!(one.as_ref().and_then(|s| s.gate.as_ref()), Some(Gate::Command { .. }))),
        move || {
            let cmd_input = settings_input(
                move || tr_string("settings.schedules.gate_cmd_placeholder"),
                tr("settings.schedules.gate_command"),
                false,
            )
            .auto_capitalize(AutoCapitalize::None)
            .auto_correct(false)
            .test_id("schedule-gate-cmd")
            .value(move || {
                written.with(|one| match one.as_ref().and_then(|s| s.gate.as_ref()) {
                    Some(Gate::Command { run }) => run.clone(),
                    _ => String::new(),
                })
            })
            .on_change(move |text: &str| {
                testing.set(GateTestState::Idle);
                written.update(|one| {
                    if let Some(schedule) = one.as_mut() {
                        schedule.gate = Some(Gate::Command { run: text.to_owned() });
                    }
                });
            });
            view()
                .pb_2p5()
                .gap_1p5()
                .child(view().flex_row().items_center().gap_2().child(cmd_input).child(test_button()))
                .child(note(Tr("settings.schedules.gate_cmd_hint")))
        },
    );

    view()
        .child(rule())
        .child(setting(Tr("settings.schedules.gate"), Tr("settings.schedules.gate_about"), gate_control, compact()))
        .child(cmd_row)
        .child(test_result)
}

pub(super) fn form(host: Host, written: Signal<Option<Schedule>>) -> impl IntoElement {
    let change = move |change: &dyn Fn(&mut Schedule)| written.update(|one| one.iter_mut().for_each(change));
    let of = move |read: fn(&Schedule) -> SharedString| {
        move || written.with(|one| one.as_ref().map(read).unwrap_or_default())
    };
    let when_val = move || written.with(|one| one.as_ref().map(|one| one.when.clone()).unwrap_or_default());
    let set_when = move |next: When| change(&|one| one.when = next.clone());
    let row =
        |name: &'static str, control: AnyElement| view().child(rule()).child(setting(Tr(name), "", control, compact()));
    let never = || false;

    let initial_when = untracked(when_val);
    let custom_hours = signal(is_custom_hours(clock_parts(&initial_when).4));
    let once_date_text = signal(initial_date_str(&initial_when, host.now_ms() as u64, host.tz_offset_mins()));
    let more_open = signal(false);

    let title_input =
        settings_input(move || tr_string("settings.schedules.name_placeholder"), tr("settings.schedules.name"), false)
            .w_full()
            .test_id("schedule-title")
            .value(move || written.with(|one| one.as_ref().map(|one| one.title.clone()).unwrap_or_default()))
            .on_change(move |text: &str| change(&|one| one.title = text.to_owned()));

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
                if one.projects.is_empty() {
                    one.branching = None;
                    if matches!(one.gate, Some(Gate::NewCommits)) {
                        one.gate = None;
                    }
                }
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
        move |key| {
            let next = (!key.is_empty()).then(|| key.to_string());
            change(&|one| {
                if one.agent != next {
                    one.agent = next.clone();
                    one.chosen.clear();
                }
            });
        },
    );
    let model = option_row(host, written, OptionKind::Model, "settings.schedules.model");
    let effort = option_row(host, written, OptionKind::Effort, "settings.schedules.effort");

    let often = pick(
        PickStyle::Standard,
        || tr("settings.schedules.repeats"),
        || {
            picks([
                (ONCE, tr("settings.schedules.once")),
                (HOURLY, tr("settings.schedules.hourly")),
                (EVERY_FEW, tr("settings.schedules.every_few_hours")),
                (DAILY, tr("settings.schedules.daily")),
                (WEEKDAYS, tr("settings.schedules.weekdays")),
                (WEEKLY, tr("settings.schedules.weekly")),
            ])
        },
        move || repeats(&when_val()).into(),
        never,
        move |key| {
            let next = repeating(&when_val(), key, host.now_ms() as u64, host.tz_offset_mins());
            if let When::Once { year, month, day, .. } = &next {
                once_date_text.set(format!("{year:04}-{month:02}-{day:02}"));
            }
            if !is_subdaily(&next) {
                custom_hours.set(false);
            }
            set_when(next);
        },
    );
    let once_date_row = when(
        move || repeats(&when_val()) == ONCE,
        move || {
            let date_input = settings_input(|| "YYYY-MM-DD".to_owned(), tr("settings.schedules.once_date"), false)
                .auto_capitalize(AutoCapitalize::None)
                .auto_correct(false)
                .test_id("schedule-once-date")
                .value(move || once_date_text.get())
                .on_change(move |text: &str| {
                    once_date_text.set(text.to_owned());
                    if let Some((year, month, day)) = parse_ymd(text) {
                        let (_, hour, minute, _, _) = clock_parts(&when_val());
                        set_when(When::Once { year, month, day, hour: hour.unwrap_or(9), minute });
                    }
                });
            let bad_date = move || parse_ymd(&once_date_text.get()).is_none();
            let field = view()
                .gap_1()
                .child(date_input)
                .child(when(bad_date, move || {
                    label(Tr("settings.schedules.once_date_invalid"), Type::Micro)
                        .text_color(crate::ui::paint::DESTRUCTIVE)
                }))
                .into_element();
            row("settings.schedules.once_date", field)
        },
    );
    let every_hours_row = when(
        move || repeats(&when_val()) == EVERY_FEW,
        move || {
            let steps = move || {
                let current = clock_parts(&when_val()).3.unwrap_or(3);
                let mut offered: Vec<u8> = HOUR_STEPS.to_vec();
                if current > 1 && !offered.contains(&current) {
                    offered.push(current);
                    offered.sort_unstable();
                }
                picks(offered.into_iter().map(|hours| {
                    (
                        hours.to_string(),
                        tr_args_string("settings.schedules.every_n_hours", &[("hours", &hours.to_string())]),
                    )
                }))
            };
            row(
                "settings.schedules.interval",
                pick(
                    PickStyle::Standard,
                    || tr("settings.schedules.interval"),
                    steps,
                    move || clock_parts(&when_val()).3.unwrap_or(3).to_string().into(),
                    never,
                    move |key| {
                        let (days, _, minute, _, between) = clock_parts(&when_val());
                        let step = key.parse::<u8>().ok().filter(|&s| s > 1);
                        set_when(When::Clock { days, hour: None, minute, every_hours: step, between });
                    },
                ),
            )
        },
    );
    let day = when(
        move || repeats(&when_val()) == WEEKLY,
        move || {
            row(
                "settings.schedules.day",
                pick(
                    PickStyle::Standard,
                    || tr("settings.schedules.day"),
                    || picks((0..7).map(|day| (day.to_string(), day_name(day)))),
                    move || clock_parts(&when_val()).0.first().copied().unwrap_or(0).to_string().into(),
                    never,
                    move |key| {
                        let (_, hour, minute, every_hours, between) = clock_parts(&when_val());
                        set_when(When::Clock {
                            days: key.parse().into_iter().collect(),
                            hour,
                            minute,
                            every_hours,
                            between,
                        });
                    },
                ),
            )
        },
    );
    let hour = when(
        move || !is_subdaily(&when_val()),
        move || {
            pick(
                PickStyle::Standard,
                || tr("settings.schedules.hour"),
                || picks((0..24).map(|hour| (hour.to_string(), format!("{hour:02}")))),
                move || clock_parts(&when_val()).1.unwrap_or(9).to_string().into(),
                never,
                move |key| {
                    let parsed = key.parse::<u8>().ok();
                    match when_val() {
                        When::Once { year, month, day, minute, .. } => {
                            set_when(When::Once { year, month, day, hour: parsed.unwrap_or(9), minute });
                        }
                        _ => {
                            let (days, _, minute, _, _) = clock_parts(&when_val());
                            set_when(When::Clock { days, hour: parsed, minute, every_hours: None, between: None });
                        }
                    }
                },
            )
        },
    );
    let minutes = move || {
        let now = clock_parts(&when_val()).2;
        let offered = (0..60).filter(|minute| minute % MINUTES == 0 || *minute == now);
        picks(offered.map(|minute| (minute.to_string(), format!(":{minute:02}"))))
    };
    let minute = pick(
        PickStyle::Standard,
        || tr("settings.schedules.minute"),
        minutes,
        move || clock_parts(&when_val()).2.to_string().into(),
        never,
        move |key| {
            let parsed = key.parse::<u8>().unwrap_or(0);
            match when_val() {
                When::Once { year, month, day, hour, .. } => {
                    set_when(When::Once { year, month, day, hour, minute: parsed });
                }
                _ => {
                    let (days, hour, _, every_hours, between) = clock_parts(&when_val());
                    set_when(When::Clock { days, hour, minute: parsed, every_hours, between });
                }
            }
        },
    );
    let active_hours = when(
        move || is_subdaily(&when_val()),
        move || {
            let preset = pick(
                PickStyle::Standard,
                || tr("settings.schedules.active_hours"),
                || {
                    picks([
                        (HOURS_ALL, tr("settings.schedules.active_hours_all")),
                        (HOURS_WORK, SharedString::from("09:00 \u{2013} 18:00")),
                        (HOURS_DAY, SharedString::from("07:00 \u{2013} 22:00")),
                        (HOURS_CUSTOM, tr("settings.schedules.active_hours_custom")),
                    ])
                },
                move || hours_preset(clock_parts(&when_val()).4, custom_hours.get()).into(),
                never,
                move |key| {
                    let (days, _, minute, every_hours, current_between) = clock_parts(&when_val());
                    let next_between = match key.as_str() {
                        HOURS_WORK => {
                            custom_hours.set(false);
                            Some(WORK_HOURS)
                        }
                        HOURS_DAY => {
                            custom_hours.set(false);
                            Some(DAY_HOURS)
                        }
                        HOURS_CUSTOM => {
                            custom_hours.set(true);
                            Some(current_between.unwrap_or(CUSTOM_DEFAULT_HOURS))
                        }
                        _ => {
                            custom_hours.set(false);
                            None
                        }
                    };
                    set_when(When::Clock { days, hour: None, minute, every_hours, between: next_between });
                },
            );
            let custom_bounds = when(
                move || hours_preset(clock_parts(&when_val()).4, custom_hours.get()) == HOURS_CUSTOM,
                move || {
                    let from_pick = pick(
                        PickStyle::Standard,
                        || tr("settings.schedules.active_hours_from"),
                        || picks((0..24u8).map(|h| (h.to_string(), format!("{h:02}:00")))),
                        move || clock_parts(&when_val()).4.unwrap_or(CUSTOM_DEFAULT_HOURS).start.to_string().into(),
                        never,
                        move |key| {
                            let (days, _, minute, every_hours, prev) = clock_parts(&when_val());
                            let start = key.parse::<u8>().unwrap_or(CUSTOM_DEFAULT_HOURS.start);
                            let mut end = prev.unwrap_or(CUSTOM_DEFAULT_HOURS).end;
                            if end == start {
                                end = if start < 23 { start + 1 } else { 24 };
                            }
                            set_when(When::Clock {
                                days,
                                hour: None,
                                minute,
                                every_hours,
                                between: Some(HourRange { start, end }),
                            });
                        },
                    );
                    let to_pick = pick(
                        PickStyle::Standard,
                        || tr("settings.schedules.active_hours_to"),
                        move || {
                            let start = clock_parts(&when_val()).4.unwrap_or(CUSTOM_DEFAULT_HOURS).start;
                            picks(
                                (1..=24u8).filter(move |&h| h != start).map(|h| (h.to_string(), format!("{h:02}:00"))),
                            )
                        },
                        move || clock_parts(&when_val()).4.unwrap_or(CUSTOM_DEFAULT_HOURS).end.to_string().into(),
                        never,
                        move |key| {
                            let (days, _, minute, every_hours, prev) = clock_parts(&when_val());
                            let start = prev.unwrap_or(CUSTOM_DEFAULT_HOURS).start;
                            let end = key.parse::<u8>().unwrap_or(CUSTOM_DEFAULT_HOURS.end);
                            if end != start {
                                set_when(When::Clock {
                                    days,
                                    hour: None,
                                    minute,
                                    every_hours,
                                    between: Some(HourRange { start, end }),
                                });
                            }
                        },
                    );
                    let controls = view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(from_pick)
                        .child(label("\u{2013}", Type::Step).text_color(crate::ui::paint::MUTED_FG))
                        .child(to_pick)
                        .into_element();
                    row("settings.schedules.active_hours_range", controls)
                },
            );
            view()
                .child(rule())
                .child(setting(
                    Tr("settings.schedules.active_hours"),
                    Tr("settings.schedules.active_hours_about"),
                    preset,
                    compact(),
                ))
                .child(custom_bounds)
        },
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

    let on_miss_key = move || {
        written.with(|one| match one.as_ref().map(|s| s.policy.on_miss).unwrap_or_default() {
            OnMiss::RunOnce | OnMiss::Unknown => SharedString::from("run"),
            OnMiss::SkipIfLate { mins } => SharedString::from(mins.to_string()),
        })
    };
    let on_miss_picks = move || {
        let mut items = vec![
            ("run".to_owned(), tr_string("settings.schedules.on_miss_run")),
            ("15".to_owned(), tr_args_string("settings.schedules.on_miss_skip_mins", &[("mins", &15u16)])),
            ("30".to_owned(), tr_args_string("settings.schedules.on_miss_skip_mins", &[("mins", &30u16)])),
            ("60".to_owned(), tr_string("settings.schedules.on_miss_skip_1h")),
        ];
        if let Some(OnMiss::SkipIfLate { mins }) = written.with(|one| one.as_ref().map(|s| s.policy.on_miss))
            && ![15, 30, 60].contains(&mins)
        {
            items.push((mins.to_string(), tr_args_string("settings.schedules.on_miss_skip_mins", &[("mins", &mins)])));
        }
        picks(items)
    };
    let more_summary = move || {
        written.with(|one| one.as_ref().map(|one| SharedString::from(more_options_summary(one))).unwrap_or_default())
    };
    let toggle_more = move || {
        glides();
        more_open.update(|open| *open = !*open);
    };
    let more_section = view()
        .child(rule())
        .child(
            view()
                .py_2p5()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    soft_toggle_button(
                        move || if more_open.get() { Icon::ChevronDown } else { Icon::ChevronRight },
                        Tr("settings.schedules.more_options"),
                        move || more_open.get(),
                    )
                    .test_id("schedule-more")
                    .on_press(toggle_more)
                    .nav_focus_in_trap(2, 18, false, move || {
                        toggle_more();
                        true
                    }),
                )
                .child(when(
                    move || !more_open.get() && !more_summary().is_empty(),
                    move || label(more_summary, Type::Micro).text_color(crate::ui::paint::MUTED_FG),
                )),
        )
        .child(when(
            move || more_open.get(),
            move || {
                let on_miss_pick = pick(
                    PickStyle::Standard,
                    || tr("settings.schedules.on_miss"),
                    on_miss_picks,
                    on_miss_key,
                    never,
                    move |key| {
                        let next = match key.as_str() {
                            "run" => OnMiss::RunOnce,
                            other => other.parse::<u16>().map_or(OnMiss::RunOnce, |mins| OnMiss::SkipIfLate { mins }),
                        };
                        written.update(|one| {
                            if let Some(schedule) = one.as_mut() {
                                schedule.policy.on_miss = next;
                            }
                        });
                    },
                );
                let ac_toggle = toggle(
                    Tr("settings.schedules.on_ac_power"),
                    move || written.with(|one| one.as_ref().is_some_and(|s| s.policy.on_ac_power)),
                    move |on| {
                        written.update(|one| {
                            if let Some(schedule) = one.as_mut() {
                                schedule.policy.on_ac_power = on;
                            }
                        });
                    },
                );
                let overlap_pick = pick(
                    PickStyle::Standard,
                    || tr("settings.schedules.on_overlap"),
                    || {
                        picks([
                            ("skip", tr("settings.schedules.on_overlap_skip")),
                            ("cancel", tr("settings.schedules.on_overlap_cancel")),
                        ])
                    },
                    move || {
                        written.with(|one| match one.as_ref().map(|s| s.policy.on_overlap).unwrap_or_default() {
                            OnOverlap::CancelPrevious => SharedString::from("cancel"),
                            OnOverlap::Skip | OnOverlap::Unknown => SharedString::from("skip"),
                        })
                    },
                    never,
                    move |key| {
                        let next = if key.as_str() == "cancel" { OnOverlap::CancelPrevious } else { OnOverlap::Skip };
                        written.update(|one| {
                            if let Some(schedule) = one.as_mut() {
                                schedule.policy.on_overlap = next;
                            }
                        });
                    },
                );
                let max_mins_picks = move || {
                    let mut items = vec![
                        (String::new(), tr_string("settings.schedules.max_mins_none")),
                        ("15".to_owned(), tr_args_string("settings.schedules.max_mins_val", &[("mins", &15u16)])),
                        ("30".to_owned(), tr_args_string("settings.schedules.max_mins_val", &[("mins", &30u16)])),
                        ("60".to_owned(), tr_string("settings.schedules.max_mins_1h")),
                        ("120".to_owned(), tr_string("settings.schedules.max_mins_2h")),
                    ];
                    if let Some(mins) = written.with(|one| one.as_ref().and_then(|s| s.policy.max_mins))
                        && ![15, 30, 60, 120].contains(&mins)
                    {
                        items.push((
                            mins.to_string(),
                            tr_args_string("settings.schedules.max_mins_val", &[("mins", &mins)]),
                        ));
                    }
                    picks(items)
                };
                let max_mins_pick = pick(
                    PickStyle::Standard,
                    || tr("settings.schedules.max_mins"),
                    max_mins_picks,
                    move || {
                        written.with(|one| {
                            one.as_ref()
                                .and_then(|s| s.policy.max_mins)
                                .map(|m| SharedString::from(m.to_string()))
                                .unwrap_or_default()
                        })
                    },
                    never,
                    move |key| {
                        let next = key.parse::<u16>().ok().filter(|&m| m > 0);
                        written.update(|one| {
                            if let Some(schedule) = one.as_mut() {
                                schedule.policy.max_mins = next;
                            }
                        });
                    },
                );
                let quiet_toggle = toggle(
                    Tr("settings.schedules.quiet_when_clear"),
                    move || written.with(|one| one.as_ref().is_some_and(|s| s.policy.quiet_when_clear)),
                    move |on| {
                        written.update(|one| {
                            if let Some(schedule) = one.as_mut() {
                                schedule.policy.quiet_when_clear = on;
                            }
                        });
                    },
                );
                let memory_pick = pick(
                    PickStyle::Standard,
                    || tr("settings.schedules.memory"),
                    || {
                        picks([
                            ("fresh", tr("settings.schedules.memory_fresh")),
                            ("last_summary", tr("settings.schedules.memory_last_summary")),
                        ])
                    },
                    move || {
                        written.with(|one| match one.as_ref().map(|s| s.policy.memory).unwrap_or_default() {
                            Memory::LastSummary => SharedString::from("last_summary"),
                            Memory::Fresh | Memory::Unknown => SharedString::from("fresh"),
                        })
                    },
                    never,
                    move |key| {
                        let next = if key.as_str() == "last_summary" { Memory::LastSummary } else { Memory::Fresh };
                        written.update(|one| {
                            if let Some(schedule) = one.as_mut() {
                                schedule.policy.memory = next;
                            }
                        });
                    },
                );
                view()
                    .child(gate_section(host, written))
                    .child(rule())
                    .child(setting(
                        Tr("settings.schedules.on_ac_power"),
                        Tr("settings.schedules.on_ac_power_about"),
                        ac_toggle,
                        false,
                    ))
                    .child(rule())
                    .child(setting(
                        Tr("settings.schedules.quiet_when_clear"),
                        Tr("settings.schedules.quiet_when_clear_about"),
                        quiet_toggle,
                        false,
                    ))
                    .child(rule())
                    .child(setting(
                        Tr("settings.schedules.memory"),
                        Tr("settings.schedules.memory_about"),
                        memory_pick,
                        compact(),
                    ))
                    .child(rule())
                    .child(setting(
                        Tr("settings.schedules.on_miss"),
                        Tr("settings.schedules.on_miss_about"),
                        on_miss_pick,
                        compact(),
                    ))
                    .child(rule())
                    .child(setting(
                        Tr("settings.schedules.on_overlap"),
                        Tr("settings.schedules.on_overlap_about"),
                        overlap_pick,
                        compact(),
                    ))
                    .child(rule())
                    .child(setting(
                        Tr("settings.schedules.max_mins"),
                        Tr("settings.schedules.max_mins_about"),
                        max_mins_pick,
                        compact(),
                    ))
            },
        ));

    let saving = signal(false);
    let can_save = move || {
        !saving.get()
            && written.with(|one| {
                one.as_ref().is_some_and(|one| {
                    let valid_when = match one.when {
                        When::Unknown => false,
                        When::Once { .. } => parse_ymd(&once_date_text.get()).is_some(),
                        When::Clock { .. } => true,
                    };
                    let valid_gate = match &one.gate {
                        Some(Gate::Command { run }) => !run.trim().is_empty(),
                        Some(Gate::Unknown) => false,
                        _ => true,
                    };
                    !one.text.trim().is_empty() && valid_when && valid_gate
                })
            })
    };
    let close = move || {
        let _ = written.try_set(None);
    };
    let ask = move |call: Call| {
        let asker = host.asker();
        saving.set(true);
        drop(spawn(async move {
            let answer = asker.answer(call, SLOW).await;
            let _ = saving.try_set(false);
            match answer {
                Ok(_) => close(),
                Err(why) => host.say(why),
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
    let named = view()
        .pt_3()
        .pb_2()
        .gap_1p5()
        .child(label(Tr("settings.schedules.name"), Type::Body).font_weight(FontWeight::MEDIUM))
        .child(title_input);
    let what = view()
        .pt_1()
        .pb_3()
        .gap_2()
        .child(label(Tr("settings.schedules.what"), Type::Body).font_weight(FontWeight::MEDIUM))
        .child(text);
    let content = view()
        .child(named)
        .child(what)
        .child(row("settings.schedules.project", project))
        .child(own_branch)
        .child(row("settings.schedules.agent", agent))
        .child(model)
        .child(effort)
        .child(row("settings.schedules.repeats", often))
        .child(once_date_row)
        .child(every_hours_row)
        .child(day)
        .child(row("settings.schedules.time", time))
        .child(active_hours)
        .child(more_section)
        .child(rule())
        .child(acts);
    let title = if is_new { "settings.schedules.new" } else { "settings.schedules.title" };
    view().child(group_of(Tr(title), content)).child(note(Tr("settings.schedules.about")))
}
