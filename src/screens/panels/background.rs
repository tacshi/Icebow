use crate::i18n::{Tr, tr, tr_args};
use std::{rc::Rc, time::Duration};

use icebow_proto::{Call, Task, TaskState};
use nsh_core::{prelude::*, time::unix_ms};

use crate::{
    host::Host,
    keybindings::{NavZone, focus_scope},
    timeline,
    ui::{Icon, NavFocusable, Type, dialog_frame, glyph_tile, label, note, printout, row_button, tile_row},
};

const LOOK_AGAIN: Duration = Duration::from_secs(2);
const TICKS: Duration = Duration::from_secs(1);

fn lasted(task: &Task, now_ms: f64) -> String {
    let to = if timeline::live(task) { now_ms as u64 } else { task.ended_ms };
    let lasted = (task.since_ms > 0 && to >= task.since_ms).then(|| timeline::lasted(to - task.since_ms));
    lasted.map(|lasted| format!(" \u{00b7} {lasted}")).unwrap_or_default()
}

const WATCHES: &str = "monitor";

/// How a task stands, in a word.
pub(in crate::screens) fn how(task: &Task) -> SharedString {
    match task.state {
        TaskState::Running if task.kind == WATCHES => tr("app.panels_background.watching"),
        TaskState::Running => tr("common.running"),
        TaskState::Paused => tr("app.panels_background.paused"),
        TaskState::Completed => tr("app.panels_background.finished"),
        TaskState::Failed => tr("app.sessions_team.failed"),
        TaskState::Stopped => tr("common.stopped"),
        TaskState::Unknown => tr("app.panels_background.not_known"),
    }
}

fn under(task: &Task, now_ms: f64) -> SharedString {
    let says = if task.says.is_empty() { String::new() } else { format!(" \u{00b7} {}", task.says) };
    format!("{}{}{says}", how(task), lasted(task, now_ms)).into()
}

fn printed(host: Host, task: ReadSignal<Task>) -> impl IntoElement {
    let id = task.with_untracked(|task| task.id.clone());
    let watched = id.clone();
    spawn(async move {
        loop {
            timer(LOOK_AGAIN).await;
            let open = host.background();
            let chosen = open.as_ref().is_some_and(|open| open.task.as_deref() == Some(watched.as_str()));
            let unseen = open.and_then(|open| open.printed).is_some_and(|printed| printed.unseen);
            if !chosen || unseen || !task.with_untracked(timeline::live) {
                return;
            }
            if untracked(lifecycle) != nsh_core::platform::Lifecycle::Background {
                host.look_at_task(Some(watched.clone()));
            }
        }
    });
    let id = stored(id);
    let shown = move || host.background().and_then(|open| open.printed).filter(|printed| printed.task == id.get());
    let text = move || shown().map(|printed| printed.text).unwrap_or_default();
    let words = move || match shown() {
        None => tr("app.panels_background.looking"),
        Some(printed) if printed.unseen => tr("app.panels_background.what_this_one_notices_goes_to_the_agent"),
        Some(printed) if printed.text.trim().is_empty() => tr("app.panels_background.nothing_printed_yet"),
        Some(printed) if printed.cut => tr("app.panels_background.the_last_of_what_it_printed"),
        Some(_) => tr("app.panels_background.what_it_printed"),
    };
    let alone = move || task.with(|task| timeline::live(task) && !task.can_stop);
    view()
        .gap_1p5()
        .pb_3()
        .child(note(words))
        .child(when(alone, || note(tr("app.panels_background.only_the_agent_can_stop_it"))))
        .child(when(move || !text().trim().is_empty(), move || printout(move || SharedString::from(text()))))
}

pub(in crate::screens) fn background(host: Host) -> impl IntoElement {
    when(
        move || host.background().is_some(),
        move || {
            let open = move || host.background();
            let id = move || open().map(|open| open.session);
            let session = move || id().and_then(|id| host.session(&id));
            let tasks = move || session().map(|session| session.tasks).unwrap_or_default();
            let title = move || SharedString::from(session().map(|session| session.title).unwrap_or_default());
            if open().is_some_and(|open| open.task.is_none())
                && let Some(first) = tasks().into_iter().next()
            {
                host.look_at_task(Some(first.id));
            }
            let now = signal(unix_ms());
            let should_tick = computed(move || {
                lifecycle() != nsh_core::platform::Lifecycle::Background && tasks().iter().any(timeline::live)
            });
            let ticking = std::rc::Rc::new(std::cell::Cell::new(false));
            effect(move || {
                if !should_tick.get() || ticking.get() {
                    return;
                }
                ticking.set(true);
                let _ = now.try_set(unix_ms());
                let ticking_guard = ticking.clone();
                spawn(async move {
                    loop {
                        timer(TICKS).await;
                        if !should_tick.get_untracked() || !now.try_set(unix_ms()) {
                            ticking_guard.set(false);
                            break;
                        }
                    }
                });
            });
            let task_row = move |task: ReadSignal<Task>, idx: ReadSignal<usize>| {
                let key = task.with_untracked(|task| task.id.clone());
                let row_num = idx.get_untracked().saturating_add(1).min(u8::MAX as usize) as u8;
                let chosen = {
                    let key = key.clone();
                    move || open().and_then(|open| open.task).as_deref() == Some(key.as_str())
                };
                let name = move || task.with(|task| SharedString::from(task.name.clone()));
                let says = move || task.with(|task| under(task, now.get()));
                let stop = {
                    let key = key.clone();
                    when(
                        move || task.with(|task| timeline::live(task) && task.can_stop),
                        move || {
                            let key = key.clone();
                            let key_remote = key.clone();
                            view().pr_2().child(
                                row_button(Tr("app.sessions_feed.stop"), false)
                                    .on_press(move || {
                                        if let Some(session) = id() {
                                            host.command(Call::StopTask { session, task: key.clone() });
                                        }
                                    })
                                    .nav_focus_in_trap(row_num, 10, false, move || {
                                        if let Some(session) = untracked(id) {
                                            host.command(Call::StopTask { session, task: key_remote.clone() });
                                        }
                                        true
                                    }),
                            )
                        },
                    )
                };
                let live = move || task.with(timeline::live);
                let under = label(says, Type::Micro).number_of_lines(1).style_with(move |s| {
                    if live() {
                        s.text_color(crate::ui::paint::LIVE)
                    } else {
                        s.text_color(|| nsh_base::theme().muted_foreground)
                    }
                });
                let pick = {
                    let key = key.clone();
                    let key_remote = key.clone();
                    tile_row(glyph_tile(Icon::Terminal), name, under, view())
                        .px_2()
                        .accessibility_label(move || {
                            Some(tr_args("app.panels_background.show_what_name_printed", &[("name", &name())]))
                        })
                        .on_press(move || host.look_at_task(Some(key.clone())))
                        .nav_focus_in_trap(row_num, 0, row_num == 1, move || {
                            host.look_at_task(Some(key_remote.clone()));
                            true
                        })
                };
                let head = view().flex_row().items_center().gap_2().mx(px(-8.0)).child(pick).child(stop);
                let shown = when(chosen, move || printed(host, task));
                view().child(head).child(shown).into_element()
            };
            focus_scope(
                NavZone::Session,
                move || host.background().is_some(),
                true,
                Some(Rc::new(move || {
                    host.close_background();
                    true
                })),
                move || {
                    let body = view().px(px(16.0)).pt_3().pb_1().gap_1().child(each(
                        tasks,
                        |task: &Task| task.id.clone(),
                        task_row,
                    ));
                    dialog_frame(
                        tr("app.panels_background.background_tasks"),
                        title,
                        move || host.close_background(),
                        body,
                    )
                },
            )
        },
    )
}
