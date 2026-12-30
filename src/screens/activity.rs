use crate::i18n::{tr, tr_args, tr_args_string, tr_string};
use std::rc::Rc;

use icebow_proto::{SessionId, SessionState};
use nsh_base::{PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use crate::{
    desk::{Desk, Listed, order::SidecarActivity},
    host::Host,
    keybindings::{NavMode, NavZone, focus_scope},
    screens::panels::rex,
    ui::{Ink, NavFocusable, STRONG, Type, ink, label, quiet_search},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    NeedsYou,
    Working,
    Done,
}

impl Kind {
    fn rank(self) -> u8 {
        match self {
            Kind::NeedsYou => 0,
            Kind::Working => 1,
            Kind::Done => 2,
        }
    }

    fn text(self) -> SharedString {
        match self {
            Kind::NeedsYou => tr("app.glance_tile.needs_you"),
            Kind::Working => tr("app.glance_tile.working"),
            Kind::Done => tr("common.done"),
        }
    }
}

#[derive(Clone, PartialEq)]
enum ActivityTarget {
    Session(SessionId),
    Rex(rex::RexSessionRow),
}

#[derive(Clone, PartialEq)]
struct ActivityItem {
    host: Host,
    target: ActivityTarget,
    id_label: String,
    title: String,
    folder: String,
    scheduled_in_place: bool,
    plugin_search: String,
    schedule_search: String,
    computer: SharedString,
    kind: Kind,
    updated_ms: u64,
}

fn classify(state: SessionState, settled: bool, archived: bool) -> Option<Kind> {
    if archived {
        return None;
    }
    match state {
        SessionState::Waiting => Some(Kind::NeedsYou),
        SessionState::Running => Some(Kind::Working),
        SessionState::Done | SessionState::Stopped if !settled => Some(Kind::Done),
        _ => None,
    }
}

fn classify_rex(state: rex::RexRowState) -> Option<Kind> {
    match state {
        rex::RexRowState::Blocked | rex::RexRowState::Error => Some(Kind::NeedsYou),
        rex::RexRowState::Working => Some(Kind::Working),
        rex::RexRowState::Done => Some(Kind::Done),
        rex::RexRowState::Idle => None,
    }
}

fn attention_count(needs: usize) -> String {
    if needs == 1 {
        tr_string("app.screens_activity.1_needs_you")
    } else {
        tr_args_string("app.screens_activity.needs_need_you", &[("needs", &needs)])
    }
}

fn activity_summary(needs: usize, working: usize, done: usize) -> String {
    let mut parts = Vec::new();
    if needs > 0 {
        parts.push(attention_count(needs));
    }
    if working > 0 {
        parts.push(format!("{working} working"));
    }
    if done > 0 {
        parts.push(format!("{done} done"));
    }
    if parts.is_empty() { tr_string("app.screens_activity.all_quiet") } else { parts.join(" \u{00b7} ") }
}

fn collect_activity(desk: Desk, rex_open: rex::Open) -> Vec<ActivityItem> {
    let sidecars = desk.sidecar_activity_map();
    let mut items: Vec<ActivityItem> = desk
        .sessions()
        .into_iter()
        .filter_map(|Listed { host, session }| {
            if session.role.is_some() {
                return None;
            }
            let key = (host.place().home().clone(), session.id.clone());
            let sc = sidecars.get(&key);
            let own_state = crate::timeline::shown_state(&session);
            let effective_state = sc.map_or(own_state, |s| s.effective_state(own_state));
            let settled = session.settled && !sc.is_some_and(SidecarActivity::is_active);
            let kind = classify(effective_state, settled, session.archived)?;
            let origin = crate::screens::plugin_origin(host, &session);
            let sched = crate::screens::schedule_origin(host, &session);
            let plugin_search = match (icebow_proto::session_plugin_origin(&session), origin.as_ref()) {
                (Some(id), Some(o)) => format!("{id} {}", o.name),
                (Some(id), None) => format!("{id} {}", icebow_proto::plugin_short_name(id)),
                (None, Some(o)) => o.name.to_string(),
                _ => String::new(),
            };
            let sched_label = tr_string("app.session_row.scheduled");
            let schedule_search =
                sched.as_ref().map(|s| format!("scheduled schedule {sched_label} {}", s.title)).unwrap_or_default();
            let has_folder_or_plugin = !session.projects.is_empty() || origin.is_some();
            let scheduled_in_place = sched.is_some() && has_folder_or_plugin;
            let folder = session
                .projects
                .first()
                .cloned()
                .or_else(|| origin.map(|o| o.name.to_string()))
                .or_else(|| sched.is_some().then_some(sched_label))
                .unwrap_or_else(|| tr_string("app.screens_activity.chat"));
            let title = session.display_title().to_owned();
            let id_label = session.id.0.clone();
            Some(ActivityItem {
                host,
                target: ActivityTarget::Session(session.id),
                id_label,
                title,
                folder,
                scheduled_in_place,
                plugin_search,
                schedule_search,
                computer: host.computer_name(),
                kind,
                updated_ms: session.updated_ms,
            })
        })
        .collect();
    for (host, group) in rex::collect_rex_servers(desk) {
        for row in group.sessions {
            if row.is_empty() {
                continue;
            }
            let state = rex_open.effective_session_state(host, &row);
            let Some(kind) = classify_rex(state) else { continue };
            let title = rex::sidebar_session_title(&row);
            let folder = tr_args_string("app.screens_activity.rex_name", &[("name", &row.host_display())]);
            let id_label = row.session_id.clone();
            let computer = SharedString::from(row.host_display().to_owned());
            items.push(ActivityItem {
                host,
                target: ActivityTarget::Rex(row),
                id_label,
                title,
                folder,
                scheduled_in_place: false,
                plugin_search: String::new(),
                schedule_search: String::new(),
                computer,
                kind,
                updated_ms: 0,
            });
        }
    }
    items.sort_by_key(|item| (item.kind.rank(), std::cmp::Reverse(item.updated_ms)));
    items
}

fn matches_filter(item: &ActivityItem, filter: &str) -> bool {
    let q = filter.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    q.split_whitespace().all(|token| {
        item.title.to_lowercase().contains(token)
            || item.folder.to_lowercase().contains(token)
            || item.plugin_search.to_lowercase().contains(token)
            || item.schedule_search.to_lowercase().contains(token)
            || item.id_label.to_lowercase().contains(token)
            || item.computer.to_lowercase().contains(token)
            || item.kind.text().to_lowercase().contains(token)
    })
}

fn pill_label(needs: usize, working: usize, done: usize) -> String {
    if needs > 0 {
        attention_count(needs)
    } else if working > 0 {
        format!("{working} working")
    } else if done > 0 {
        format!("{done} done")
    } else {
        String::new()
    }
}

/// Contextual top-bar live Activity pill & popover: only shown when `visible()` (sidebar hidden or
/// stage full-screen) and at least one session needs attention, is working, or is done
/// (unsettled).
pub(crate) fn button(desk: Desk, rex_open: rex::Open, visible: impl Fn() -> bool + Copy + 'static) -> impl IntoElement {
    let open = signal(false);
    let filter = signal(String::new());
    let items = computed(move || {
        if !visible() {
            return Vec::new();
        }
        collect_activity(desk, rex_open)
    });

    let counts = computed(move || {
        items.with(|all| {
            let needs = all.iter().filter(|i| i.kind == Kind::NeedsYou).count();
            let working = all.iter().filter(|i| i.kind == Kind::Working).count();
            let done = all.iter().filter(|i| i.kind == Kind::Done).count();
            (needs, working, done, all.len())
        })
    });

    when(
        move || visible() && counts.get().3 > 0,
        move || {
            let dot_tone = move || {
                let (needs, working, _, _) = counts.get();
                if needs > 0 {
                    ink(Ink::Attention)
                } else if working > 0 {
                    ink(Ink::Live)
                } else {
                    theme().muted_foreground
                }
            };
            let text_tone = move || {
                let (needs, working, _, _) = counts.get();
                if needs > 0 {
                    ink(Ink::AttentionText)
                } else if working > 0 {
                    ink(Ink::Live)
                } else {
                    theme().muted_foreground
                }
            };
            let trigger = crate::ui::pressable()
                .flex_row()
                .items_center()
                .gap_1p5()
                .h(px(24.0))
                .px_2p5()
                .rounded_full()
                .bg(|| theme().muted.opacity(0.75))
                .hover(|s| s.bg(crate::ui::paint::MUTED))
                .active(|s| s.bg(crate::ui::paint::BORDER))
                .style_when(move || open.get(), |s| s.bg(crate::ui::paint::MUTED))
                .test_id("open-activity")
                .nav_focus_scoped(NavZone::Session, 0, 200, false, move || {
                    open.update(|now| *now = !*now);
                    true
                })
                .accessibility_label(move || {
                    let (needs, working, done, _) = counts.get();
                    Some(tr_args(
                        "app.screens_activity.activity_what",
                        &[("what", &activity_summary(needs, working, done))],
                    ))
                })
                .child(view().size(px(6.0)).rounded_full().bg(dot_tone))
                .child(
                    label(
                        move || {
                            let (needs, working, done, _) = counts.get();
                            SharedString::from(pill_label(needs, working, done))
                        },
                        Type::Meta,
                    )
                    .tabular_nums()
                    .font_weight(STRONG)
                    .text_color(text_tone),
                );

            let content = move || {
                focus_scope(
                    NavZone::Session,
                    move || open.get(),
                    true,
                    Some(Rc::new(move || {
                        open.set(false);
                        filter.set(String::new());
                        true
                    })),
                    move || {
                        let summary = move || {
                            let (needs, working, done, _) = counts.get();
                            SharedString::from(activity_summary(needs, working, done))
                        };
                        let header = view()
                            .p_2()
                            .border_b_1()
                            .border_color(crate::ui::paint::BORDER)
                            .gap_1()
                            .child(
                                label(summary, Type::Meta)
                                    .px_2p5()
                                    .py_1()
                                    .tabular_nums()
                                    .text_color(crate::ui::paint::MUTED_FG),
                            )
                            .child(quiet_search(
                                element_ref(),
                                tr("app.screens_activity.search_activity"),
                                move || filter.get(),
                                move |text| filter.set(text),
                                move || filter.set(String::new()),
                            ));

                        let rows = scroll().max_h(px(280.0)).child(dynamic(move || {
                            let q = filter.get();
                            let filtered: Vec<ActivityItem> =
                                items.with(|all| all.iter().filter(|item| matches_filter(item, &q)).cloned().collect());
                            if filtered.is_empty() {
                                let empty = if q.trim().is_empty() {
                                    tr("app.screens_activity.no_active_sessions")
                                } else {
                                    tr("app.screens_activity.no_matching_sessions")
                                };
                                return view()
                                    .py_8()
                                    .px_4()
                                    .items_center()
                                    .child(label(empty, Type::Meta).text_color(crate::ui::paint::MUTED_FG))
                                    .into_element();
                            }
                            let several = desk.several();
                            let mut children = Vec::with_capacity(filtered.len());
                            for item in filtered {
                                let dot_color = match item.kind {
                                    Kind::NeedsYou => ink(Ink::Attention),
                                    Kind::Working => ink(Ink::Live),
                                    Kind::Done => theme().muted_foreground,
                                };
                                let status_color = match item.kind {
                                    Kind::NeedsYou => ink(Ink::AttentionText),
                                    Kind::Working => ink(Ink::Live),
                                    Kind::Done => theme().muted_foreground,
                                };
                                let place = match &item.target {
                                    ActivityTarget::Session(_) => {
                                        let mut parts = vec![item.folder.clone()];
                                        if item.scheduled_in_place {
                                            parts.push(tr_string("app.session_row.scheduled"));
                                        }
                                        parts.push(item.id_label.clone());
                                        if several {
                                            parts.push(item.computer.to_string());
                                        }
                                        parts.join(" \u{00b7} ")
                                    }
                                    ActivityTarget::Rex(_) => item.folder.clone(),
                                };
                                let host = item.host;
                                let target = item.target.clone();
                                let row_idx = children.len().min(u8::MAX as usize) as u8;
                                let pick_item = Rc::new(move || {
                                    open.set(false);
                                    filter.set(String::new());
                                    match &target {
                                        ActivityTarget::Session(id) => {
                                            rex_open.close();
                                            desk.open_on(&host, id);
                                        }
                                        ActivityTarget::Rex(session) => rex_open.pick_session(desk, host, session),
                                    }
                                });
                                let pick_press = Rc::clone(&pick_item);
                                let pick_remote = Rc::clone(&pick_item);
                                let row_a11y =
                                    SharedString::from(format!("{}, {}, {}", item.title, item.kind.text(), place));
                                let row = crate::ui::pressable()
                                    .flex_row()
                                    .items_center()
                                    .gap_2p5()
                                    .px_2p5()
                                    .py_2()
                                    .rounded(crate::ui::paint::CORNER_MD)
                                    .hover(|s| s.bg(crate::ui::paint::MUTED))
                                    .active(|s| s.bg(crate::ui::paint::BORDER))
                                    .accessibility_label(row_a11y)
                                    .on_press(move || pick_press())
                                    .nav_focus_scoped(NavZone::Session, row_idx, 0, row_idx == 0, move || {
                                        pick_remote();
                                        if let Some(kb) = crate::keybindings::current_keybindings() {
                                            kb.nav().set_mode(NavMode::Session);
                                        }
                                        true
                                    })
                                    .child(view().size(px(7.0)).rounded_full().flex_shrink_0().bg(dot_color))
                                    .child(
                                        view()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .gap_0p5()
                                            .child(label(item.title, Type::Step).font_weight(STRONG).number_of_lines(1))
                                            .child(
                                                label(place, Type::Meta)
                                                    .number_of_lines(1)
                                                    .text_color(crate::ui::paint::MUTED_FG),
                                            ),
                                    )
                                    .child(
                                        label(item.kind.text(), Type::Meta)
                                            .flex_shrink_0()
                                            .font_weight(STRONG)
                                            .text_color(status_color),
                                    );
                                children.push(row.into_element());
                            }
                            view().p_2().gap_0p5().child(children).into_element()
                        }));

                        view()
                            .style_with(|s| s.w(px(crate::ui::floating(320.0))))
                            .overflow_hidden()
                            .rounded(crate::ui::paint::CORNER_LG)
                            .border_1()
                            .border_color(crate::ui::paint::BORDER)
                            .bg(crate::ui::paint::POPOVER)
                            .text_color(crate::ui::paint::POPOVER_FG)
                            .shadow_lg()
                            .test_id("activity-popover")
                            .child(header)
                            .child(rows)
                    },
                )
            };

            crate::ui::animate_popover(
                popover()
                    .open(move || Some(open.get()))
                    .on_open_change(move |event: &PopoverEvent| {
                        if let PopoverEvent::OpenChange(now, _) = event {
                            open.set(*now);
                            if !*now {
                                filter.set(String::new());
                            }
                        }
                    })
                    .placement(Placement::Bottom)
                    .align(Align::End)
                    .offset(px(6.0))
                    .margin(px(8.0))
                    .trigger(trigger)
                    .child(dynamic(content)),
                Placement::Bottom,
                Align::End,
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_active_sessions_and_ignores_archived() {
        assert_eq!(classify(SessionState::Waiting, false, false), Some(Kind::NeedsYou));
        assert_eq!(classify(SessionState::Running, false, false), Some(Kind::Working));
        assert_eq!(classify(SessionState::Done, false, false), Some(Kind::Done));
        assert_eq!(classify(SessionState::Done, true, false), None);
        assert_eq!(classify(SessionState::Waiting, false, true), None);
    }

    #[test]
    fn summarizes_activity_counts_cleanly() {
        assert_eq!(activity_summary(0, 0, 0), "All quiet");
        assert_eq!(activity_summary(1, 2, 1), "1 needs you \u{00b7} 2 working \u{00b7} 1 done");
        assert_eq!(activity_summary(2, 0, 0), "2 need you");
        assert_eq!(pill_label(2, 1, 0), "2 need you");
        assert_eq!(pill_label(1, 2, 1), "1 needs you");
        assert_eq!(pill_label(0, 2, 1), "2 working");
        assert_eq!(pill_label(0, 0, 2), "2 done");
        assert_eq!(pill_label(0, 0, 0), "");
    }
}
