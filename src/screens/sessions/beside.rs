//! Companion Session surface hosted in the Right Stage.
//!
//! Displays a live session (typically a helper session created by the main session, or any session
//! opened via "Open beside") alongside the primary conversation, with inline approvals/requests,
//! a compact reply bar, and a one-click swap to the main pane.

use crate::i18n::{Tr, tr, tr_args, tr_args_string};
use std::rc::Rc;

use icebow_proto::{Call, SessionId, SessionState, SessionSummary, SidecarAccess};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use super::super::github;
use super::{
    feed::opened_feed,
    inbox::{gone, shown_state},
};
use crate::{
    desk::Desk,
    host::Host,
    keybindings::NavZone,
    stage::{Surface, SurfaceBadge, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    ui::{
        Corner, INSTANT, Icon, Ink, NavFocusable, STRONG, SidecarAccessPicker, SidecarBlockedBar, Type, corner,
        fingers, hint_with_detail, icon_of, ink, label,
    },
};

/// Companion session registered as a built-in [`Surface`] inside the Right Stage.
pub(crate) struct SessionSurface {
    desk: Desk,
    gh: github::Open,
}

impl SessionSurface {
    pub(crate) fn new(desk: Desk, gh: github::Open) -> Self {
        Self { desk, gh }
    }
}

fn beside_summary(desk: Desk) -> Option<(Host, SessionSummary)> {
    let (host, id) = desk.stage().beside()?;
    let summary = host.session(&id).unwrap_or_else(|| gone(&id));
    Some((host, summary))
}

/// Swaps the main open session and the Right Stage companion session. If no main session is open,
/// promotes the companion session to main and closes the Session surface.
fn swap_beside(desk: Desk) {
    let stage = desk.stage();
    let Some((right_host, right_id)) = untracked(|| stage.beside()) else {
        return;
    };
    let left = untracked(|| {
        let current = desk.current();
        current.open_session().map(|s| (current, s.id))
    });
    batch(|| {
        desk.open_on(&right_host, &right_id);
        if let Some((left_host, left_id)) = left
            && (left_host != right_host || left_id != right_id)
        {
            stage.open_beside(right_host, &left_host, &left_id);
        }
    });
}

fn origin_subtitle(desk: Desk, host: Host, session: &SessionSummary) -> SharedString {
    format_origin_subtitle(session, desk.several().then(|| host.computer_name()))
}

fn format_origin_subtitle(session: &SessionSummary, computer: Option<SharedString>) -> SharedString {
    if let Some(sidecar) = &session.role {
        let mut parts: Vec<String> = Vec::new();
        if let Some(model) = sidecar.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
            parts.push(model.to_owned());
        } else if !session.agent.trim().is_empty() && !session.agent.eq_ignore_ascii_case(sidecar.label.trim()) {
            parts.push(session.agent.clone());
        }
        if let Some(effort) = sidecar.effort.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
            parts.push(effort.to_owned());
        }
        if let Some(computer) = computer
            && !computer.is_empty()
        {
            parts.push(computer.to_string());
        }
        return parts.join(" \u{00b7} ").into();
    }
    let mut parts: Vec<String> = Vec::new();
    parts.push(session.id.0.clone());
    if let Some(asker) = &session.from {
        parts.push(format!("\u{2190} {}", asker.session.0));
    }
    if let Some(computer) = computer
        && !computer.is_empty()
    {
        parts.push(computer.to_string());
    }
    parts.join(" \u{00b7} ").into()
}

fn state_dot_color(state: SessionState) -> AdaptiveColor {
    match state {
        SessionState::Waiting => ink(Ink::Attention),
        SessionState::Running => ink(Ink::Live),
        SessionState::Done | SessionState::Stopped => theme().muted_foreground.opacity(0.55),
    }
}

impl Surface for SessionSurface {
    fn spec(&self) -> SurfaceSpec {
        let desk = self.desk;
        SurfaceSpec {
            id: SurfaceId::session(),
            scope: SurfaceScope::Host,
            title: computed(move || {
                beside_summary(desk).map_or_else(
                    || tr("app.sessions_beside.session"),
                    |(_, s)| {
                        if let Some(role) = &s.role {
                            return role.label.clone().into();
                        }
                        let t = s.title.trim();
                        if t.is_empty() { s.id.0.into() } else { t.to_owned().into() }
                    },
                )
            }),
            close_label: computed(move || {
                if beside_summary(desk).is_some_and(|(_, s)| s.role.is_some()) {
                    tr("app.sessions_beside.close_sidecar")
                } else {
                    tr("app.sessions_beside.close_side_session")
                }
            }),
            icon: Icon::SideBySide,
            symbol: "session",
            min_width: 360.0,
            can_split_bottom: false,
            keep_alive: false,
            available: computed(move || desk.stage().beside().is_some()),
            badge: computed(move || {
                let (_, summary) = beside_summary(desk)?;
                match shown_state(&summary) {
                    SessionState::Waiting => Some(SurfaceBadge::Attention),
                    SessionState::Running => Some(SurfaceBadge::Live),
                    SessionState::Done | SessionState::Stopped => None,
                }
            }),
        }
    }

    fn tab_icon(&self) -> Option<Rc<dyn Fn() -> Icon>> {
        let desk = self.desk;
        Some(Rc::new(move || {
            let Some((_, summary)) = beside_summary(desk) else {
                return Icon::SideBySide;
            };
            let Some(role) = &summary.role else {
                return Icon::SideBySide;
            };
            let agent = if summary.agent.is_empty() { role.label.as_str() } else { summary.agent.as_str() };
            Icon::of_agent(agent)
        }))
    }

    fn header_leading(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let desk = self.desk;
        let state = move || beside_summary(desk).map_or(SessionState::Done, |(_, s)| shown_state(&s));
        let sidecar_agent = move || {
            beside_summary(desk).and_then(|(_, s)| {
                let role = s.role?;
                let agent = if s.agent.is_empty() { role.label } else { s.agent };
                Some(SharedString::from(agent))
            })
        };
        let title = move || {
            beside_summary(desk).map_or_else(
                || tr("app.sessions_beside.session"),
                |(_, s)| {
                    if let Some(role) = &s.role {
                        return role.label.clone().into();
                    }
                    let t = s.title.trim();
                    if t.is_empty() { s.id.0.into() } else { t.to_owned().into() }
                },
            )
        };
        let subtitle =
            move || beside_summary(desk).map(|(host, s)| origin_subtitle(desk, host, &s)).unwrap_or_default();
        let owner_detail = move || -> SharedString {
            let Some((host, s)) = beside_summary(desk) else {
                return SharedString::default();
            };
            let Some(role) = &s.role else {
                return SharedString::default();
            };
            let parent_name = desk
                .resolve_sidecar_parent_host(host, role)
                .and_then(|ph| ph.session(&role.parent))
                .map(|p| {
                    let t = p.title.trim();
                    if t.is_empty() { p.id.0 } else { t.to_owned() }
                })
                .unwrap_or_else(|| role.parent.0.clone());
            tr_args("app.sessions_beside.sidecar_for_parent_name", &[("parent_name", &parent_name)])
        };
        let mut header = view()
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .items_center()
            .gap_1p5()
            .pl_1p5()
            .child(when(
                move || sidecar_agent().is_some(),
                move || {
                    view()
                        .flex_shrink_0()
                        .text_color(|| theme().foreground)
                        .child(icon_of(move || Icon::of_agent(&sidecar_agent().unwrap_or_default()), 13.0))
                },
            ))
            .child(view().size(px(7.0)).rounded(px(999.0)).flex_shrink_0().bg(move || state_dot_color(state())))
            .child(label(title, Type::Meta).font_weight(STRONG).number_of_lines(1_u32).flex_shrink(1.0).min_w(px(0.0)))
            .child(when(
                move || !subtitle().is_empty(),
                move || {
                    label(subtitle, Type::Micro)
                        .number_of_lines(1_u32)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .max_w(px(160.0))
                        .tabular_nums()
                        .text_color(|| theme().muted_foreground)
                },
            ));
        if is_desktop() {
            header = header.child(
                hint_with_detail(title, owner_detail, Placement::Bottom, Some("stage-sidecar-owner-tooltip"))
                    .disabled(move || owner_detail().is_empty()),
            );
        }
        Some(header.into_element())
    }

    fn header_tools(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let desk = self.desk;
        let is_role = computed(move || beside_summary(desk).and_then(|(h, s)| s.role.map(|r| (h, s.id, r))));
        Some(
            dynamic(move || {
                if let Some((host, child_id, sidecar)) = is_role.get() {
                    let parent = sidecar.parent.clone();
                    let agent =
                        if sidecar.agent_id.is_empty() { sidecar.handle.clone() } else { sidecar.agent_id.clone() };
                    let parent_remote = parent.clone();
                    let agent_remote = agent.clone();
                    let child_for_reset = child_id.clone();
                    let child_for_reset_nav = child_id.clone();
                    let sidecar_press = sidecar.clone();
                    let sidecar_nav = sidecar.clone();
                    let child_for_access = stored(child_id.clone());
                    let handle_str = stored(SharedString::from(sidecar.handle.clone()));
                    let agent_for_draft = stored(sidecar.agent_id.clone());
                    let remote_comp = stored(sidecar.parent_host.is_some().then(|| host.computer_name()));
                    let access_picker = SidecarAccessPicker {
                        handle: move || handle_str.get(),
                        access: move || {
                            child_for_access
                                .with(|sid| host.session(sid).and_then(|s| s.role).map(|r| r.access))
                                .unwrap_or(SidecarAccess::ReadOnly)
                        },
                        computer: move || remote_comp.get().filter(|c| !c.is_empty()),
                        can_retry: move || {
                            child_for_access.with(|sid| {
                                let is_ro = host
                                    .session(sid)
                                    .and_then(|s| s.role)
                                    .is_none_or(|r| r.access == SidecarAccess::ReadOnly);
                                is_ro && host.read_only_blocks(sid).is_some()
                            })
                        },
                        align: Align::End,
                        zone: NavZone::Stage,
                        test_id: SharedString::from("stage-role-access"),
                        on_pick: move |next, retry| {
                            agent_for_draft.with(|agent_id| {
                                if !agent_id.is_empty() {
                                    desk.update_sidecar_draft(agent_id, |d| d.access = next);
                                }
                            });
                            let sid = child_for_access.get();
                            if !host.ask(Call::SetSidecarAccess { session: sid, access: next, retry }) {
                                host.say(tr("common.host_did_not_hear"));
                            }
                        },
                    }
                    .build();
                    let reset_btn = crate::ui::pressable()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .h(px(24.0))
                        .px_2()
                        .rounded(|| corner(Corner::Small))
                        .bg(|| theme().muted.opacity(0.55))
                        .transition_colors()
                        .duration(INSTANT)
                        .text_color(|| theme().foreground)
                        .hover(|s| s.bg(|| theme().muted))
                        .test_id("stage-role-reset")
                        .accessibility_label(|| Some(tr("app.sessions_beside.reset_sidecar_for_a_fresh_start")))
                        .on_press(move || {
                            let Some(parent_host) =
                                untracked(|| desk.resolve_sidecar_parent_host(host, &sidecar_press))
                            else {
                                host.say(tr("app.sessions_beside.main_runs_on_another_computer_this_devic"));
                                return;
                            };
                            desk.reset_sidecar(parent_host, &parent, &agent, host, &child_for_reset);
                        })
                        .nav_focus_scoped(NavZone::Stage, 0, 500, false, move || {
                            let Some(parent_host) = untracked(|| desk.resolve_sidecar_parent_host(host, &sidecar_nav))
                            else {
                                host.say(tr("app.sessions_beside.main_runs_on_another_computer_this_devic"));
                                return false;
                            };
                            desk.reset_sidecar(parent_host, &parent_remote, &agent_remote, host, &child_for_reset_nav);
                            true
                        })
                        .child(label(Tr("common.reset"), Type::Meta).font_weight(STRONG));
                    view().flex_row().items_center().gap_1p5().child(access_picker).child(reset_btn).into_element()
                } else {
                    crate::ui::pressable()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .h(px(24.0))
                        .px_2()
                        .rounded(|| corner(Corner::Small))
                        .bg(|| theme().muted.opacity(0.55))
                        .transition_colors()
                        .duration(INSTANT)
                        .text_color(|| theme().foreground)
                        .hover(|s| s.bg(|| theme().muted))
                        .test_id("stage-session-swap")
                        .accessibility_label(|| Some(tr("app.sessions_beside.swap_with_main_session")))
                        .on_press(move || swap_beside(desk))
                        .nav_focus_scoped(NavZone::Stage, 0, 500, false, move || {
                            swap_beside(desk);
                            true
                        })
                        .child(icon_of(|| Icon::ChevronLeft, 12.0))
                        .child(label(Tr("app.sessions_beside.main"), Type::Meta).font_weight(STRONG))
                        .into_element()
                }
            })
            .into_element(),
        )
    }

    fn body(&self, ctx: SurfaceContext) -> AnyElement {
        let desk = self.desk;
        let gh = self.gh;
        let field = ctx.field;
        let target = computed(move || desk.stage().beside());
        dynamic(move || {
            let Some((host, id)) = target.get() else {
                return view().flex_1().into_element();
            };
            untracked(|| {
                let id_for_role = stored(id.clone());
                let role_meta = computed(move || id_for_role.with(|sid| host.session(sid).and_then(|s| s.role)));
                let id_for_switcher = stored(id.clone());
                let switcher = dynamic(move || {
                    role_meta.get().map(|sidecar| {
                        let parent_host = desk.resolve_sidecar_parent_host(host, &sidecar).unwrap_or(host);
                        untracked(|| {
                            sidecar_switcher(desk, parent_host, sidecar.parent.clone(), host, id_for_switcher.get())
                        })
                    })
                });
                let feed = opened_feed(desk, host, id.clone(), field, gh, true);
                let id_for_blocked = stored(id.clone());
                let dismissed_seq = signal(0_u64);
                let active_blocks = computed(move || {
                    let sidecar = role_meta.get()?;
                    if sidecar.access != SidecarAccess::ReadOnly {
                        return None;
                    }
                    let blocks = id_for_blocked.with(|sid| host.read_only_blocks(sid))?;
                    (dismissed_seq.get() < blocks.latest_seq).then_some(blocks)
                });
                let blocked_bar = when(
                    move || active_blocks.with(Option::is_some),
                    move || {
                        SidecarBlockedBar {
                            count: move || active_blocks.with(|b| b.as_ref().map_or(0, |b| b.count)),
                            reason: move || {
                                active_blocks.with(|b| b.as_ref().map(|b| b.latest_reason.clone()).unwrap_or_default())
                            },
                            on_allow_retry: move || {
                                if let Some(agent_id) =
                                    untracked(|| role_meta.get().map(|r| r.agent_id)).filter(|a| !a.is_empty())
                                {
                                    desk.update_sidecar_draft(&agent_id, |d| d.access = SidecarAccess::Workspace);
                                }
                                let sid = id_for_blocked.get();
                                if !host.ask(Call::SetSidecarAccess {
                                    session: sid,
                                    access: SidecarAccess::Workspace,
                                    retry: true,
                                }) {
                                    host.say(tr("common.host_did_not_hear"));
                                }
                            },
                            on_dismiss: move || {
                                if let Some(seq) = untracked(|| active_blocks.get().map(|b| b.latest_seq)) {
                                    dismissed_seq.set(seq);
                                }
                            },
                        }
                        .build()
                    },
                );
                let id_for_placeholder = stored(id.clone());
                let reply_placeholder = computed(move || {
                    role_meta
                        .with(|meta| {
                            meta.as_ref().map(|sidecar| {
                                tr_args_string("app.sessions_beside.reply_to_name", &[("name", &sidecar.handle)])
                            })
                        })
                        .unwrap_or_else(|| {
                            tr_args_string(
                                "app.sessions_beside.message_name",
                                &[("name", &id_for_placeholder.with(|sid| sid.0.clone()))],
                            )
                        })
                });
                let reply = compact_reply_bar(desk, host, id, move || reply_placeholder.get());
                view()
                    .flex_1()
                    .min_h(px(0.0))
                    .test_id("stage-session-body")
                    .child(switcher)
                    .child(feed)
                    .child(blocked_bar)
                    .child(reply)
                    .into_element()
            })
        })
        .into_element()
    }
}

/// Quiet horizontal pill switcher shown above the Right Stage feed only when the parent session
/// has more than one active bound provider sidecar.
fn sidecar_switcher(
    desk: Desk,
    parent_host: Host,
    parent: SessionId,
    active_host: Host,
    active: SessionId,
) -> impl IntoElement {
    let parent = stored(parent);
    let active = stored(active);
    let siblings = computed(move || {
        let parent_id = parent.get();
        desk.sidecars_for(parent_host, &parent_id)
            .into_iter()
            .map(|entry| {
                let state = shown_state(&entry.session);
                let unread = desk.is_sidecar_unread(&entry.host, &entry.session.id);
                let agent = if entry.session.agent.is_empty() { entry.sidecar.label } else { entry.session.agent };
                (entry.host, entry.session.id, entry.sidecar.handle, agent, state, unread)
            })
            .collect::<Vec<_>>()
    });
    when(
        move || siblings.with(|list| list.len() > 1),
        move || {
            let pills = each(
                move || siblings.get(),
                |(sib_host, id, _, _, _, _): &(Host, SessionId, String, String, SessionState, bool)| {
                    (sib_host.key().to_string(), id.0.clone())
                },
                move |item, idx: ReadSignal<usize>| {
                    let (sib_host, id, handle, agent) =
                        item.with_untracked(|(h_ref, id, h, a, _, _)| (*h_ref, id.clone(), h.clone(), a.clone()));
                    let order = (10 + idx.get_untracked() * 10).min(u16::MAX as usize) as u16;
                    let is_active = sib_host == active_host && id == active.get();
                    let state = move || item.with(|(_, _, _, _, st, _)| *st);
                    let unread = move || item.with(|(_, _, _, _, _, u)| *u);
                    let id_press = id.clone();
                    let id_remote = id.clone();
                    let label_text = SharedString::from(format!("@{handle}"));
                    let handle_for_a11y = handle.clone();
                    crate::ui::pressable()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .h(px(24.0))
                        .px_2()
                        .flex_shrink_0()
                        .rounded(|| corner(Corner::Small))
                        .transition_colors()
                        .duration(INSTANT)
                        .style_when(move || is_active, |s| s.bg(|| theme().muted).text_color(|| theme().foreground))
                        .style_when(
                            move || !is_active,
                            |s| s.bg(|| theme().background).text_color(|| theme().muted_foreground),
                        )
                        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
                        .selected(move || is_active)
                        .test_id(&format!("stage-sidecar-tab-{handle}"))
                        .accessibility_label(move || {
                            if unread() && !is_active {
                                Some(tr_args(
                                    "app.sessions_beside.switch_sidecar_to_handle_new_reply",
                                    &[("handle", &handle_for_a11y)],
                                ))
                            } else {
                                Some(tr_args(
                                    "app.sessions_beside.switch_sidecar_to_handle",
                                    &[("handle", &handle_for_a11y)],
                                ))
                            }
                        })
                        .on_press(move || {
                            if !is_active {
                                desk.open_sidecar(&sib_host, &id_press);
                            }
                        })
                        .nav_focus_scoped(NavZone::Stage, 1, order, is_active, move || {
                            if !is_active {
                                desk.open_sidecar(&sib_host, &id_remote);
                            }
                            true
                        })
                        .child(view().size(px(6.0)).rounded_full().flex_shrink_0().bg(move || {
                            let st = state();
                            if unread() && matches!(st, SessionState::Done | SessionState::Stopped) {
                                ink(Ink::Live)
                            } else {
                                state_dot_color(st)
                            }
                        }))
                        .child(icon_of(move || Icon::of_agent(&agent), 12.0))
                        .child(
                            label(label_text, Type::Micro)
                                .font_weight(if is_active { STRONG } else { FontWeight::MEDIUM })
                                .number_of_lines(1_u32),
                        )
                },
            );
            scroll()
                .horizontal()
                .flex_shrink_0()
                .border_b(px(1.0))
                .border_color(|| theme().border.opacity(0.6))
                .bg(|| theme().background)
                .test_id("stage-sidecar-switcher")
                .child(view().flex_row().items_center().gap_1().px_2p5().py_1p5().child(pills))
        },
    )
}

/// Compact reply bar docked at the bottom of the Right Stage Session surface.
pub(super) fn compact_reply_bar(
    desk: Desk,
    host: Host,
    id: SessionId,
    placeholder: impl Fn() -> String + Copy + 'static,
) -> impl IntoElement {
    let initial = untracked(|| desk.sidecar_reply_draft(host, &id));
    let id = stored(id);
    let id_get = move || id.get();
    let draft = signal(initial);
    let input_ref = element_ref();
    let live = move || {
        host.session(&id_get()).is_some_and(|s| matches!(s.state, SessionState::Running | SessionState::Waiting))
    };
    let can_send = move || !draft.with(|t| t.trim().is_empty());
    let submit = move || {
        let text = draft.get_untracked();
        if text.trim().is_empty() {
            return;
        }
        let sid = id_get();
        if host.send_to(&sid, text) {
            draft.set(String::new());
            desk.set_sidecar_reply_draft(host, &sid, String::new());
        }
    };
    let text_field = input()
        .element_ref(&input_ref)
        .test_id("stage-session-input")
        .value(move || draft.get())
        .on_change(move |text: &str| {
            let owned = text.to_owned();
            draft.set(owned.clone());
            desk.set_sidecar_reply_draft(host, &id_get(), owned);
        })
        .on_submit(move |_: &str| submit())
        .on_key_press(move |key: &str| {
            if key == "Escape" {
                input_ref.blur();
            }
        })
        .placeholder(placeholder)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(Tr("app.sessions_beside.reply_to_side_session"))
        .return_key_type(ReturnKeyType::Send)
        .flex_1()
        .min_w(px(0.0))
        .h(move || px(if fingers() { 38.0 } else { 32.0 }))
        .text_size(move || px(if fingers() { 15.0 } else { 13.5 }));

    let action = dynamic(move || {
        let has_text = can_send();
        let running = live();
        untracked(move || {
            if running && !has_text {
                crate::ui::pressable()
                    .size(px(28.0))
                    .items_center()
                    .justify_center()
                    .rounded(|| corner(Corner::Small))
                    .transition_colors()
                    .duration(INSTANT)
                    .bg(|| theme().muted)
                    .text_color(|| theme().foreground)
                    .hover(|s| s.bg(|| theme().destructive).text_color(|| theme().primary_foreground))
                    .test_id("stage-session-stop")
                    .accessibility_label(|| Some(tr("app.sessions_beside.stop_side_session")))
                    .on_press(move || host.stop(&id_get()))
                    .nav_focus_scoped(NavZone::Stage, 3, 20, false, move || {
                        host.stop(&id_get());
                        true
                    })
                    .child(icon_of(|| Icon::Stop, 13.0))
                    .into_element()
            } else {
                crate::ui::pressable()
                    .size(px(28.0))
                    .items_center()
                    .justify_center()
                    .rounded(|| corner(Corner::Small))
                    .transition_colors()
                    .duration(INSTANT)
                    .style_when(
                        move || has_text,
                        |s| s.bg(|| theme().primary).text_color(|| theme().primary_foreground),
                    )
                    .style_when(
                        move || !has_text,
                        |s| s.bg(|| theme().muted.opacity(0.6)).text_color(|| theme().muted_foreground),
                    )
                    .disabled(!has_text)
                    .test_id("stage-session-send")
                    .accessibility_label(|| Some(tr("app.sessions_beside.send_to_side_session")))
                    .on_press(submit)
                    .nav_focus_scoped_when(
                        NavZone::Stage,
                        3,
                        20,
                        false,
                        move || has_text,
                        move || {
                            submit();
                            true
                        },
                    )
                    .child(icon_of(|| Icon::Send, 13.0))
                    .into_element()
            }
        })
    });

    view()
        .flex_shrink_0()
        .px_2p5()
        .py_2()
        .border_t(px(1.0))
        .border_color(|| theme().border.opacity(0.6))
        .bg(|| theme().background)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .pl_2p5()
                .pr_1()
                .py_0p5()
                .rounded(|| corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border.opacity(0.0))
                .bg(|| theme().muted.opacity(0.55))
                .focus_within(|s| s.bg(|| theme().card).border_color(|| theme().ring))
                .child(text_field)
                .child(action),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_subtitle_shows_id_caller_and_remote_computer() {
        let mut session = gone(&SessionId("w72".into()));
        assert_eq!(format_origin_subtitle(&session, None), "w72");

        session.from = Some(icebow_proto::Asker {
            session: SessionId("w67".into()),
            on: "ROCKYPC".into(),
            hops: 1,
            title: String::new(),
            team_root: None,
            team_host: None,
            team_computer: None,
            report: true,
        });
        assert_eq!(format_origin_subtitle(&session, None), "w72 \u{00b7} \u{2190} w67");
        assert_eq!(
            format_origin_subtitle(&session, Some("Mac Studio".into())),
            "w72 \u{00b7} \u{2190} w67 \u{00b7} Mac Studio"
        );
    }

    #[test]
    fn origin_subtitle_formats_sidecar_model_access_and_computer_without_duplicating_provider() {
        let mut sidecar = gone(&SessionId("w9".into()));
        sidecar.agent = "Codex".into();
        sidecar.role = Some(icebow_proto::SessionSidecar {
            agent_id: "codex-acp".into(),
            handle: "codex".into(),
            label: "Codex".into(),
            parent: SessionId("w1".into()),
            parent_host: None,
            access: SidecarAccess::ReadOnly,
            model: Some("o3".into()),
            effort: None,
        });
        assert_eq!(format_origin_subtitle(&sidecar, None), "o3");
        assert_eq!(format_origin_subtitle(&sidecar, Some("Mac Studio".into())), "o3 \u{00b7} Mac Studio");

        sidecar.role.as_mut().unwrap().effort = Some("Low".into());
        assert_eq!(format_origin_subtitle(&sidecar, None), "o3 \u{00b7} Low");

        sidecar.role.as_mut().unwrap().model = None;
        sidecar.role.as_mut().unwrap().access = SidecarAccess::Workspace;
        assert_eq!(format_origin_subtitle(&sidecar, None), "Low");

        sidecar.role.as_mut().unwrap().effort = None;
        assert_eq!(format_origin_subtitle(&sidecar, None), "");
    }
}
