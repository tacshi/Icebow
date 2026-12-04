use gannet_proto::{SessionId, SessionState};
use nsh_base::{PopoverEvent, input, popover, theme};
use nsh_core::prelude::*;

use crate::{
    desk::{Desk, Listed},
    host::Host,
    ui::{Corner, Icon, Ink, STRONG, Type, corner, icon, ink, label},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    NeedsYou,
    Working,
    Unread,
    Done,
}

impl Kind {
    fn rank(self) -> u8 {
        match self {
            Kind::NeedsYou => 0,
            Kind::Working => 1,
            Kind::Unread => 2,
            Kind::Done => 3,
        }
    }

    fn text(self) -> &'static str {
        match self {
            Kind::NeedsYou => "Needs you",
            Kind::Working => "Working",
            Kind::Unread => "Unread",
            Kind::Done => "Done",
        }
    }
}

#[derive(Clone, PartialEq)]
struct ActivityItem {
    host: Host,
    id: SessionId,
    title: String,
    folder: String,
    computer: SharedString,
    kind: Kind,
    updated_ms: u64,
}

fn classify(state: SessionState, unread: bool, settled: bool, archived: bool) -> Option<Kind> {
    if archived {
        return None;
    }
    match state {
        SessionState::Waiting => Some(Kind::NeedsYou),
        SessionState::Running => Some(Kind::Working),
        _ if unread => Some(Kind::Unread),
        SessionState::Done | SessionState::Stopped if !settled => Some(Kind::Done),
        _ => None,
    }
}

fn activity_summary(needs: usize, working: usize, unread: usize, done: usize) -> String {
    let mut parts = Vec::new();
    if needs > 0 {
        parts.push(format!("{needs} needs you"));
    }
    if working > 0 {
        parts.push(format!("{working} working"));
    }
    if unread > 0 {
        parts.push(format!("{unread} unread"));
    }
    if done > 0 {
        parts.push(format!("{done} done"));
    }
    if parts.is_empty() { "All quiet".to_owned() } else { parts.join(" \u{00b7} ") }
}

fn collect_activity(desk: Desk) -> Vec<ActivityItem> {
    let mut items: Vec<ActivityItem> = desk
        .sessions()
        .into_iter()
        .filter_map(|Listed { host, session }| {
            let unread = desk.is_unread(&host, &session.id);
            let kind = classify(session.state, unread, session.settled, session.archived)?;
            let folder = session.projects.first().cloned().unwrap_or_else(|| "No folder".to_owned());
            let title = if session.title.is_empty() { session.id.0.clone() } else { session.title };
            Some(ActivityItem {
                host,
                id: session.id,
                title,
                folder,
                computer: host.computer_name(),
                kind,
                updated_ms: session.updated_ms,
            })
        })
        .collect();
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
            || item.id.0.to_lowercase().contains(token)
            || item.computer.to_lowercase().contains(token)
            || item.kind.text().to_lowercase().contains(token)
    })
}

fn pill_label(needs: usize, working: usize, unread: usize, done: usize) -> String {
    if needs > 0 {
        format!("{needs} needs you")
    } else if working > 0 {
        format!("{working} working")
    } else if unread > 0 {
        format!("{unread} unread")
    } else if done > 0 {
        format!("{done} done")
    } else {
        String::new()
    }
}

/// Contextual top-bar live Activity pill & popover: only shown when `visible()` (sidebar hidden or
/// stage full-screen) and at least one session needs attention, is working, is unread, or is done
/// (unsettled).
pub(crate) fn button(desk: Desk, visible: impl Fn() -> bool + Copy + 'static) -> impl IntoElement {
    let open = signal(false);
    let filter = signal(String::new());
    let items = computed(move || collect_activity(desk));

    let counts = computed(move || {
        items.with(|all| {
            let needs = all.iter().filter(|i| i.kind == Kind::NeedsYou).count();
            let working = all.iter().filter(|i| i.kind == Kind::Working).count();
            let unread = all.iter().filter(|i| i.kind == Kind::Unread).count();
            let done = all.iter().filter(|i| i.kind == Kind::Done).count();
            (needs, working, unread, done, all.len())
        })
    });

    when(
        move || visible() && counts.get().4 > 0,
        move || {
            let dot_tone = move || {
                let (needs, working, unread, _, _) = counts.get();
                if needs > 0 || unread > 0 {
                    ink(Ink::Attention)
                } else if working > 0 {
                    ink(Ink::Live)
                } else {
                    theme().muted_foreground
                }
            };
            let text_tone = move || {
                let (needs, working, unread, _, _) = counts.get();
                if needs > 0 || unread > 0 {
                    ink(Ink::AttentionText)
                } else if working > 0 {
                    ink(Ink::Live)
                } else {
                    theme().muted_foreground
                }
            };
            let trigger = nsh_base::button()
                .flex_row()
                .items_center()
                .gap_1p5()
                .h(px(24.0))
                .px_2p5()
                .rounded_full()
                .bg(|| theme().muted.opacity(0.75))
                .hover(|s| s.bg(|| theme().muted))
                .style_when(move || open.get(), |s| s.bg(|| theme().muted))
                .test_id("open-activity")
                .accessibility_label(move || {
                    let (needs, working, unread, done, _) = counts.get();
                    Some(SharedString::from(format!("Activity: {}", activity_summary(needs, working, unread, done))))
                })
                .child(view().size(px(6.0)).rounded_full().bg(dot_tone))
                .child(
                    label(
                        move || {
                            let (needs, working, unread, done, _) = counts.get();
                            SharedString::from(pill_label(needs, working, unread, done))
                        },
                        Type::Micro,
                    )
                    .tabular_nums()
                    .font_weight(STRONG)
                    .text_color(text_tone),
                );

            let content = move || {
                let summary = move || {
                    let (needs, working, unread, done, _) = counts.get();
                    SharedString::from(activity_summary(needs, working, unread, done))
                };
                let header = view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_3p5()
                    .py_2p5()
                    .border_b(px(1.0))
                    .border_color(|| theme().border)
                    .child(label("Activity", Type::Step).font_weight(STRONG))
                    .child(label(summary, Type::Micro).text_color(|| theme().muted_foreground));

                let rows = scroll().max_h(px(280.0)).child(dynamic(move || {
                    let q = filter.get();
                    let filtered: Vec<ActivityItem> =
                        items.with(|all| all.iter().filter(|item| matches_filter(item, &q)).cloned().collect());
                    if filtered.is_empty() {
                        let empty =
                            if q.trim().is_empty() { "No active sessions right now." } else { "No matching activity." };
                        return view()
                            .py_8()
                            .px_4()
                            .items_center()
                            .child(label(empty, Type::Meta).text_color(|| theme().muted_foreground))
                            .into_element();
                    }
                    let several = desk.several();
                    let mut children = Vec::with_capacity(filtered.len());
                    for item in filtered {
                        let dot_color = match item.kind {
                            Kind::NeedsYou | Kind::Unread => ink(Ink::Attention),
                            Kind::Working => ink(Ink::Live),
                            Kind::Done => theme().muted_foreground,
                        };
                        let status_color = match item.kind {
                            Kind::NeedsYou | Kind::Unread => ink(Ink::AttentionText),
                            Kind::Working => ink(Ink::Live),
                            Kind::Done => theme().muted_foreground,
                        };
                        let place = if several {
                            format!("{} \u{00b7} {} \u{00b7} {}", item.folder, item.id.0, item.computer)
                        } else {
                            format!("{} \u{00b7} {}", item.folder, item.id.0)
                        };
                        let host = item.host;
                        let id = item.id.clone();
                        let row = nsh_base::button()
                            .flex_row()
                            .items_center()
                            .gap_2p5()
                            .px_2p5()
                            .py_2()
                            .rounded(|| corner(Corner::Medium))
                            .hover(|s| s.bg(|| theme().muted))
                            .on_press(move || {
                                open.set(false);
                                desk.open_on(&host, &id);
                            })
                            .child(view().size(px(7.0)).rounded_full().flex_shrink_0().bg(dot_color))
                            .child(
                                view()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .gap_0p5()
                                    .child(label(item.title, Type::Step).font_weight(STRONG).number_of_lines(1))
                                    .child(
                                        label(place, Type::Micro)
                                            .number_of_lines(1)
                                            .text_color(|| theme().muted_foreground),
                                    ),
                            )
                            .child(
                                label(item.kind.text(), Type::Micro)
                                    .flex_shrink_0()
                                    .font_weight(STRONG)
                                    .text_color(status_color),
                            );
                        children.push(row.into_element());
                    }
                    view().p_2().gap_0p5().child(children).into_element()
                }));

                let filter_bar = view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_t(px(1.0))
                    .border_color(|| theme().border)
                    .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::Search, 12.0)))
                    .child(
                        input()
                            .flex_1()
                            .h(px(26.0))
                            .text_size(px(12.0))
                            .value(move || filter.get())
                            .placeholder("Filter activity\u{2026}")
                            .on_change(move |text: &str| filter.set(text.to_owned())),
                    );

                view()
                    .w(px(320.0))
                    .overflow_hidden()
                    .rounded(|| corner(Corner::Large))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
                    .shadow_lg()
                    .test_id("activity-popover")
                    .child(header)
                    .child(rows)
                    .child(filter_bar)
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
    fn classifies_active_and_unread_sessions_and_ignores_archived() {
        assert_eq!(classify(SessionState::Waiting, false, false, false), Some(Kind::NeedsYou));
        assert_eq!(classify(SessionState::Running, false, false, false), Some(Kind::Working));
        assert_eq!(classify(SessionState::Done, true, true, false), Some(Kind::Unread));
        assert_eq!(classify(SessionState::Done, false, false, false), Some(Kind::Done));
        assert_eq!(classify(SessionState::Done, false, true, false), None);
        assert_eq!(classify(SessionState::Waiting, true, false, true), None);
    }

    #[test]
    fn summarizes_activity_counts_cleanly() {
        assert_eq!(activity_summary(0, 0, 0, 0), "All quiet");
        assert_eq!(activity_summary(1, 2, 0, 1), "1 needs you \u{00b7} 2 working \u{00b7} 1 done");
        assert_eq!(activity_summary(0, 1, 3, 0), "1 working \u{00b7} 3 unread");
        assert_eq!(pill_label(1, 2, 0, 1), "1 needs you");
        assert_eq!(pill_label(0, 2, 1, 1), "2 working");
        assert_eq!(pill_label(0, 0, 3, 1), "3 unread");
        assert_eq!(pill_label(0, 0, 0, 2), "2 done");
        assert_eq!(pill_label(0, 0, 0, 0), "");
    }
}
