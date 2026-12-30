//! A schedule a plugin keeps: how its row marks it, and its page. The person turns it on or off and
//! picks its agent and project. What it asks and when are the plugin's.

use icebow_proto::{Call, KeeperState, Schedule, ScheduleKeeper};
use nsh_core::prelude::*;

use super::{
    display_title, more_options_summary,
    runs_with::{agent_rows, project_row, row},
    says_when, schedule_status, schedule_timing,
};
use crate::{
    host::Host,
    i18n::{Tr, plugin_name, tr, tr_args, tr_args_string, tr_string},
    ui::{
        BadgeTone, Icon, NavFocusable, STRONG, Size, Type, Variant, badge, confirm_destructive, glyph_badge, group_of,
        icon_text_button, label, note, off_card, preview_box, row_button, rule, toggle_when,
    },
};

pub(super) fn keeper_name(keeper: &ScheduleKeeper) -> SharedString {
    plugin_name(&keeper.plugin, if keeper.name.is_empty() { &keeper.plugin } else { &keeper.name })
}

/// Whether nothing about the plugin that keeps it, if one does, holds it back.
pub(super) fn runs(schedule: &Schedule) -> bool {
    !schedule.plugin.as_ref().is_some_and(|keeper| matches!(keeper.state, KeeperState::Off | KeeperState::Gone))
}

/// What keeps a schedule from being turned on, for the person to read: its plugin, or that it has no
/// project to watch.
fn held_back(schedule: &Schedule) -> Option<String> {
    let by_plugin = schedule.plugin.as_ref().and_then(|keeper| {
        let says = match keeper.state {
            KeeperState::Off => "settings.schedules.plugin_off",
            KeeperState::Gone => "settings.schedules.plugin_gone",
            _ => return None,
        };
        Some(tr_args_string(says, &[("name", &keeper_name(keeper))]))
    });
    let waits = schedule.paused && schedule.needs_project();
    by_plugin.or_else(|| waits.then(|| tr_string("settings.schedules.wants_project")))
}

/// The line under its times: what holds it back, or else how its last time went.
pub(super) fn standing(schedule: &Schedule) -> Option<SharedString> {
    held_back(schedule).or_else(|| schedule_status(schedule.missed.as_ref())).map(SharedString::from)
}

/// The plugin's name, for one that a plugin keeps, and whether it is new.
pub(super) fn marks(one: impl Fn() -> Schedule + Copy + 'static) -> impl IntoElement {
    let keeper = computed(move || one().plugin);
    dynamic(move || {
        let keeper = keeper.get()?;
        let new = keeper.new && keeper.state == KeeperState::On;
        let marks = view()
            .max_w(relative(1.0))
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(glyph_badge(Icon::Plug, keeper_name(&keeper), None))
            .child(new.then(|| badge(Tr("settings.schedules.new_mark"), Some(BadgeTone::Live))));
        Some(marks)
    })
}

/// Turns the schedule `one` reads on or off: shown off, and not to be pressed, while it is held back.
pub(super) fn switch(host: Host, one: impl Fn() -> Schedule + Copy + 'static) -> impl IntoElement {
    toggle_when(
        move || SharedString::from(display_title(&one())),
        move || held_back(&one()).is_none(),
        move || {
            let one = one();
            runs(&one) && !one.paused
        },
        move |on| {
            host.command(Call::SaveSchedule { schedule: Schedule { paused: !on, ..untracked(one) } });
        },
    )
}

/// One of the person's own that starts as `schedule` is, turned off so the two do not both run.
fn copy_of(schedule: Schedule) -> Schedule {
    let title = match schedule.title.trim() {
        "" => String::new(),
        title => tr_args_string("settings.schedules.copy_title", &[("title", &title)]),
    };
    Schedule {
        title,
        text: schedule.text,
        when: schedule.when,
        agent: schedule.agent,
        chosen: schedule.chosen,
        projects: schedule.projects,
        branching: schedule.branching,
        gate: schedule.gate,
        policy: schedule.policy,
        paused: true,
        ..Schedule::default()
    }
}

/// The page of the schedule `looked_at` names, until it is closed or the schedule is no longer there.
/// `written` opens the form on a copy, and `show_plugin` the plugin that keeps it.
pub(super) fn page(
    host: Host,
    looked_at: Signal<Option<String>>,
    written: Signal<Option<Schedule>>,
    show_plugin: impl Fn(&str) + Copy + 'static,
) -> impl IntoElement {
    let id = stored(looked_at.get_untracked().unwrap_or_default());
    let kept = computed(move || host.settings().and_then(|settings| settings.schedules));
    let found = computed(move || {
        kept.with(|all| all.iter().flatten().find(|one| one.id == id.get()).cloned()).unwrap_or_default()
    });
    let one = move || found.get();
    let close = move || looked_at.set(None);
    effect(move || {
        if kept.with(|all| all.as_ref().is_some_and(|all| !all.iter().any(|one| one.id == id.get()))) {
            close();
        }
    });
    let change = move |change: &dyn Fn(&mut Schedule)| {
        let mut schedule = untracked(one);
        change(&mut schedule);
        host.command(Call::SaveSchedule { schedule });
    };
    let keeper = move || one().plugin.unwrap_or_default();
    let name = move || keeper_name(&keeper());
    let gone = move || keeper().state == KeeperState::Gone;

    let back = icon_text_button(Variant::Ghost, Size::Sm, Icon::ChevronLeft, Tr("settings.schedules.title"))
        .test_id("schedule-back")
        .on_press(close)
        .nav_focus_in_trap(2, 1, true, move || {
            close();
            true
        });

    let quiet =
        |says: Reactive<SharedString>| label(says, Type::Micro).text_pretty().text_color(crate::ui::paint::MUTED_FG);
    let head = view()
        .py_3()
        .flex_row()
        .items_center()
        .gap_3()
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap_1()
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_x_2()
                        .gap_y_1()
                        .child(
                            label(move || SharedString::from(display_title(&one())), Type::Body)
                                .font_weight(STRONG)
                                .flex_shrink(1.0)
                                .min_w(px(0.0)),
                        )
                        .child(marks(one)),
                )
                .child(quiet((move || SharedString::from(schedule_timing(host.now_ms(), &one()))).into_reactive()))
                .child(when(
                    move || standing(&one()).is_some(),
                    move || quiet((move || standing(&one()).unwrap_or_default()).into_reactive()),
                )),
        )
        .child(switch(host, one));

    let request = view()
        .py_3()
        .gap_2()
        .child(label(Tr("settings.schedules.request"), Type::Body).font_weight(FontWeight::MEDIUM))
        .child(preview_box(move || SharedString::from(one().text)));
    let times =
        view().gap_0p5().child(label(move || SharedString::from(says_when(&one().when)), Type::Step)).child(when(
            move || !more_options_summary(&one()).is_empty(),
            move || quiet((move || SharedString::from(more_options_summary(&one()))).into_reactive()),
        ));

    let copy = move || {
        written.set(Some(copy_of(untracked(one))));
        close();
    };
    let look = move || show_plugin(&untracked(keeper).plugin);
    let remove = move || {
        confirm_destructive(
            tr("settings.schedules.remove_title"),
            tr("settings.schedules.remove_about"),
            tr("common.remove"),
            move || host.command(Call::RemoveSchedule { id: id.get() }),
        );
    };
    // With its plugin gone there is nothing left to open, and nothing else that would remove it.
    let last = when(gone, move || {
        row_button(Tr("common.remove"), true).test_id("schedule-remove").on_press(remove).nav_focus_in_trap(
            2,
            21,
            false,
            move || {
                remove();
                true
            },
        )
    })
    .otherwise(move || {
        row_button(move || tr_args("settings.schedules.open_plugin", &[("name", &name())]), false)
            .test_id("schedule-open-plugin")
            .on_press(look)
            .nav_focus_in_trap(2, 21, false, move || {
                look();
                true
            })
    });
    let acts = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .py_3()
        .child(quiet((move || tr_args("settings.schedules.managed_by", &[("name", &name())])).into_reactive()).flex_1())
        .child(
            row_button(Tr("settings.schedules.copy"), false).test_id("schedule-copy").on_press(copy).nav_focus_in_trap(
                2,
                20,
                false,
                move || {
                    copy();
                    true
                },
            ),
        )
        .child(last);

    let content = view()
        .child(head)
        .child(rule())
        .child(request)
        .child(row("settings.schedules.repeats", times))
        .child(project_row(host, one, change))
        .child(agent_rows(host, one, change))
        .child(rule())
        .child(acts);
    view()
        .test_id("schedule-managed")
        .child(off_card(view().flex_row().pb_2().child(back)))
        .child(group_of(Tr("settings.schedules.title"), content))
        .child(off_card(note(move || tr_args("settings.schedules.managed_about", &[("name", &name())]))))
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Gate, ProjectId, SessionId};

    use super::*;

    fn kept(state: KeeperState) -> Schedule {
        let keeper =
            ScheduleKeeper { plugin: "standup".into(), key: "daily".into(), state, ..ScheduleKeeper::default() };
        Schedule { id: "standup:daily".into(), text: "Ask".into(), plugin: Some(keeper), ..Schedule::default() }
    }

    #[test]
    fn a_plugins_schedule_says_what_holds_it_back() {
        assert_eq!(held_back(&kept(KeeperState::On)), None);
        assert_eq!(held_back(&Schedule::default()), None);
        assert!(runs(&Schedule::default()) && runs(&kept(KeeperState::On)));
        for state in [KeeperState::Off, KeeperState::Gone] {
            assert!(!runs(&kept(state)));
            assert!(held_back(&kept(state)).is_some_and(|says| says.contains("standup")), "{state:?}");
        }

        let watching = Schedule { gate: Some(Gate::NewCommits), paused: true, ..kept(KeeperState::On) };
        assert!(held_back(&watching).is_some());
        let placed = Schedule { projects: vec![ProjectId("p1".into())], ..watching.clone() };
        assert_eq!(held_back(&placed), None);
        assert!(held_back(&Schedule { plugin: None, ..watching.clone() }).is_some(), "a copy of it waits too");
        assert_eq!(held_back(&Schedule { paused: false, ..watching }), None, "one that is on can be turned off");
    }

    #[test]
    fn a_copy_is_the_persons_own_and_starts_off() {
        let kept = Schedule {
            title: "Stand-up".into(),
            agent: Some("claude".into()),
            session: Some(SessionId("w-1".into())),
            next_ms: Some(5),
            fail_streak: 2,
            ..kept(KeeperState::On)
        };
        let copy = copy_of(kept.clone());
        assert!(copy.id.is_empty() && copy.plugin.is_none() && copy.paused);
        assert!(copy.title.contains("Stand-up") && copy.title != kept.title);
        assert_eq!((copy.text, copy.agent), (kept.text, kept.agent));
        assert_eq!((copy.session, copy.next_ms, copy.fail_streak), (None, None, 0));
    }
}
