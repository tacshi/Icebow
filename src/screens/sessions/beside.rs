//! Companion Session surface hosted in the Right Stage.
//!
//! Displays a live session (typically a helper session created by the main session, or any session
//! opened via "Open beside") alongside the primary conversation, with inline approvals/requests,
//! a compact reply bar, and a one-click swap to the main pane.

use alton_proto::{Call, RoleAccess, SessionId, SessionState, SessionSummary};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use super::{
    github,
    inbox::{gone, shown_state},
    opened_feed,
};
use crate::{
    desk::Desk,
    host::Host,
    stage::{Surface, SurfaceBadge, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    ui::{Corner, INSTANT, Icon, Ink, LineField, STRONG, Type, corner, fingers, icon_of, ink, label, panes},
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
    let (host, id) = desk.beside()?;
    let summary = host.session(&id).unwrap_or_else(|| gone(&id));
    Some((host, summary))
}

fn origin_subtitle(desk: Desk, host: Host, session: &SessionSummary) -> SharedString {
    format_origin_subtitle(session, desk.several().then(|| host.computer_name()))
}

fn format_origin_subtitle(session: &SessionSummary, computer: Option<SharedString>) -> SharedString {
    if let Some(role) = &session.role {
        let mut parts: Vec<String> = Vec::new();
        if !session.agent.trim().is_empty() {
            parts.push(session.agent.clone());
        }
        parts.push(if role.access == RoleAccess::ReadOnly { "Read-only".to_owned() } else { "Workspace".to_owned() });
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
                    || SharedString::from("Session"),
                    |(_, s)| {
                        if let Some(role) = &s.role {
                            return role.label.clone().into();
                        }
                        let t = s.title.trim();
                        if t.is_empty() { s.id.0.into() } else { t.to_owned().into() }
                    },
                )
            }),
            close_label: computed(|| SharedString::from("Close side session")),
            icon: Icon::SideBySide,
            symbol: "session",
            min_width: 360.0,
            can_split_bottom: false,
            keep_alive: false,
            available: computed(move || desk.beside().is_some()),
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

    fn header_leading(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let desk = self.desk;
        let state = move || beside_summary(desk).map_or(SessionState::Done, |(_, s)| shown_state(&s));
        let title = move || {
            beside_summary(desk).map_or_else(
                || SharedString::from("Session"),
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
        Some(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_1p5()
                .pl_1p5()
                .child(view().size(px(7.0)).rounded(px(999.0)).flex_shrink_0().bg(move || state_dot_color(state())))
                .child(
                    label(title, Type::Meta).font_weight(STRONG).number_of_lines(1_u32).flex_shrink(1.0).min_w(px(0.0)),
                )
                .child(when(
                    move || !subtitle().is_empty(),
                    move || {
                        label(subtitle, Type::Micro)
                            .number_of_lines(1_u32)
                            .flex_shrink_0()
                            .tabular_nums()
                            .text_color(|| theme().muted_foreground)
                    },
                ))
                .into_element(),
        )
    }

    fn header_tools(&self, ctx: SurfaceContext) -> Option<AnyElement> {
        let desk = self.desk;
        let stage = ctx.stage;
        let is_role = computed(move || beside_summary(desk).and_then(|(h, s)| s.role.map(|r| (h, r))));
        Some(
            dynamic(move || {
                if let Some((host, role)) = is_role.get() {
                    let parent = role.parent.clone();
                    let handle = role.handle.clone();
                    crate::ui::pressable()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .h(px(24.0))
                        .px_2()
                        .rounded(|| corner(Corner::Small))
                        .transition_colors()
                        .duration(INSTANT)
                        .text_color(|| theme().muted_foreground)
                        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
                        .test_id("stage-role-reset")
                        .accessibility_label(|| Some(SharedString::from("Reset role for a fresh start")))
                        .on_press(move || {
                            host.ask(Call::ResetRole { session: parent.clone(), role: handle.clone() });
                            stage.close();
                        })
                        .child(label("Reset", Type::Meta).font_weight(STRONG))
                        .into_element()
                } else {
                    crate::ui::pressable()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .h(px(24.0))
                        .px_2()
                        .rounded(|| corner(Corner::Small))
                        .transition_colors()
                        .duration(INSTANT)
                        .text_color(|| theme().muted_foreground)
                        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
                        .test_id("stage-session-swap")
                        .accessibility_label(|| Some(SharedString::from("Swap with main session")))
                        .on_press(move || desk.swap_beside())
                        .child(icon_of(|| Icon::ChevronLeft, 12.0))
                        .child(label("Main", Type::Meta).font_weight(STRONG))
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
        let stage = ctx.stage;
        let target = computed(move || desk.beside());
        dynamic(move || {
            let Some((host, id)) = target.get() else {
                return view().flex_1().into_element();
            };
            untracked(|| {
                let role_meta = host.session(&id).and_then(|s| s.role);
                let feed = opened_feed(desk, host, id.clone(), field, gh, true);
                let send_to_main = role_meta
                    .as_ref()
                    .map(|role| send_to_main_bar(desk, host, id.clone(), role.handle.clone(), field, stage));
                let reply_placeholder = role_meta
                    .as_ref()
                    .map(|role| format!("Reply to @{}\u{2026}", role.handle))
                    .unwrap_or_else(|| format!("Message {}\u{2026}", id.0));
                let reply = compact_reply_bar(host, id, reply_placeholder);
                view()
                    .flex_1()
                    .min_h(px(0.0))
                    .test_id("stage-session-body")
                    .child(feed)
                    .child(send_to_main)
                    .child(reply)
                    .into_element()
            })
        })
        .into_element()
    }
}

/// Pre-fill bar docked above the Right Stage reply bar for bound `@role` sidecars.
fn send_to_main_bar(
    desk: Desk,
    host: Host,
    child: SessionId,
    handle: String,
    field: LineField,
    stage: crate::stage::Stage,
) -> impl IntoElement {
    let child = stored(child);
    let handle = stored(handle);
    let ready =
        move || host.session(&child.get()).is_some_and(|s| s.turns > 0 && !matches!(s.state, SessionState::Running));
    let caption = move || SharedString::from(format!("Send @{} to Main", handle.get()));
    view()
        .flex_shrink_0()
        .px_2p5()
        .pt_2()
        .pb_0p5()
        .border_t(px(1.0))
        .border_color(|| theme().border)
        .bg(|| theme().background)
        .child(
            crate::ui::pressable()
                .w_full()
                .flex_row()
                .items_center()
                .justify_center()
                .gap_1p5()
                .h(px(if fingers() { 36.0 } else { 30.0 }))
                .px_3()
                .rounded(|| corner(Corner::Medium))
                .transition_colors()
                .duration(INSTANT)
                .style_when(ready, |s| s.bg(|| theme().muted).text_color(|| theme().foreground))
                .style_when(
                    move || !ready(),
                    |s| s.bg(|| theme().muted.opacity(0.5)).text_color(|| theme().muted_foreground),
                )
                .hover(|s| s.bg(|| theme().border))
                .test_id("stage-role-send-to-main")
                .accessibility_label(move || {
                    Some(SharedString::from(format!("Pre-fill @{} in Main composer", handle.get())))
                })
                .on_press(move || {
                    let h = handle.get();
                    let draft = desk.draft();
                    let cur = draft.get_untracked();
                    if cur.trim().is_empty() {
                        let lead = match h.as_str() {
                            "reviewer" => format!("Address @{h}: "),
                            "brainstormer" => format!("Implement based on @{h}: "),
                            _ => format!("Use @{h}: "),
                        };
                        draft.set(lead);
                        field.focus();
                    } else if !field.insert_role(&h) {
                        let token = format!("@{h} ");
                        let next = if cur.ends_with(' ') { format!("{cur}{token}") } else { format!("{cur} {token}") };
                        draft.set(next);
                        field.focus();
                    }
                    if !panes() {
                        stage.close();
                    }
                })
                .child(icon_of(|| Icon::ChevronLeft, 12.0))
                .child(label(caption, Type::Meta).font_weight(STRONG)),
        )
}

/// Compact reply bar docked at the bottom of the Right Stage Session surface.
fn compact_reply_bar(host: Host, id: SessionId, placeholder: String) -> impl IntoElement {
    let id = stored(id);
    let id_get = move || id.get();
    let draft = signal(String::new());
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
        if host.send_to(&id_get(), text) {
            draft.set(String::new());
        }
    };
    let text_field = input()
        .element_ref(&input_ref)
        .test_id("stage-session-input")
        .value(move || draft.get())
        .on_change(move |text: &str| draft.set(text.to_owned()))
        .on_submit(move |_: &str| submit())
        .on_key_press(move |key: &str| {
            if key == "Escape" {
                input_ref.blur();
            }
        })
        .placeholder(placeholder)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label("Reply to side session")
        .return_key_type(ReturnKeyType::Send)
        .flex_1()
        .min_w(px(0.0))
        .h(px(if fingers() { 38.0 } else { 32.0 }))
        .text_size(px(if fingers() { 15.0 } else { 13.5 }));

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
                    .accessibility_label(|| Some(SharedString::from("Stop side session")))
                    .on_press(move || host.stop(&id_get()))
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
                    .accessibility_label(|| Some(SharedString::from("Send to side session")))
                    .on_press(submit)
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
        .border_color(|| theme().border)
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
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .focus_within(|s| s.border_color(|| theme().ring))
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

        session.from = Some(alton_proto::Asker {
            session: SessionId("w67".into()),
            on: "ROCKYPC".into(),
            hops: 1,
            title: String::new(),
        });
        assert_eq!(format_origin_subtitle(&session, None), "w72 \u{00b7} \u{2190} w67");
        assert_eq!(
            format_origin_subtitle(&session, Some("Mac Studio".into())),
            "w72 \u{00b7} \u{2190} w67 \u{00b7} Mac Studio"
        );
    }
}
