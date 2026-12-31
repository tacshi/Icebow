//! Indented vertical tree container and compact 1-line nested child session rows.

use std::rc::Rc;

use icebow_proto::SessionState;
use nsh_base::theme;
use nsh_core::{element::IntoChild, prelude::*};

use super::{
    Face, RECEDED, SettlesWith, meta::settle_hint, project_line, row_name, session_row_hero_key, sidebar_row_wash,
};
use crate::{
    i18n::tr,
    ui::{
        button::focus_ring,
        icons::{Icon, icon},
        motion, room,
        status::crisp_ring,
        text::{STRONG, Type, label, mono},
        tokens::{self, Ink},
    },
};

/// Indented vertical thread container whose `1.5px` rail drops directly from the center of the
/// parent row's `18px` leading badge (`10px` row padding + `9px` badge half-width = `19px`).
pub fn nested_tree<M>(content: impl IntoChild<M>) -> View {
    view()
        .ml(px(19.0))
        .pl(px(8.0))
        .mt_0p5()
        .mb_1()
        .border_l(px(1.5))
        .border_color(|| theme().foreground.opacity(0.15))
        .gap_0p5()
        .child(content)
}

/// Compact 1-line nested child session row sitting inside [`nested_tree`].
pub struct NestedSessionRow<Of>(pub Of);

impl<Of: Fn() -> Face + Copy + 'static> NestedSessionRow<Of> {
    pub fn listed(
        self,
        key: &str,
        via_parent: Option<SharedString>,
        open: impl Fn() -> bool + Copy + 'static,
        on_press: impl Fn() + 'static,
        settles_with: Option<SettlesWith>,
    ) -> View {
        let open = stored(Rc::new(open) as Rc<dyn Fn() -> bool>);
        nested_session_row_listed_inner(computed(self.0), key, via_parent, open, Box::new(on_press), settles_with)
    }
}

fn nested_session_row_listed_inner(
    face: Memo<Face>,
    key: &str,
    via_parent: Option<SharedString>,
    open: Stored<Rc<dyn Fn() -> bool>>,
    on_press: Box<dyn Fn()>,
    settles_with: Option<SettlesWith>,
) -> View {
    let open = move || open.get()();
    let state = move || face.with(|f| f.state);
    let quiet = move || face.with(|f| f.quiet);
    let beside = move || face.with(|f| f.beside);
    let recedes = move || face.with(|f| f.recedes) && !open() && !beside();
    let is_done = move || matches!(state(), SessionState::Done | SessionState::Stopped);
    let fingers = room::fingers();
    let wash = sidebar_row_wash;

    let status_kind = computed(move || match state() {
        SessionState::Waiting => 2u8,
        SessionState::Running if quiet() => 2u8,
        SessionState::Running => 1u8,
        SessionState::Done | SessionState::Stopped => 0u8,
    });
    let status_glyph =
        view().size(px(12.0)).flex_shrink_0().items_center().justify_center().child(dynamic(move || match status_kind
            .get()
        {
            1 => crisp_ring(Ink::Live, 11.0).into_element(),
            2 => view()
                .size(px(11.0))
                .rounded_full()
                .items_center()
                .justify_center()
                .bg(crate::ui::paint::ATTENTION_WASH)
                .child(view().size(px(6.0)).rounded_full().bg(crate::ui::paint::ATTENTION))
                .into_element(),
            _ => view().size(px(6.0)).rounded_full().bg(|| theme().muted_foreground.opacity(0.45)).into_element(),
        }));

    let via = via_parent.filter(|v| !v.is_empty()).map(|parent_id| {
        mono(SharedString::from(format!("\u{21b3} {parent_id}")), Type::Micro)
            .flex_shrink_0()
            .tabular_nums()
            .text_color(|| theme().muted_foreground.opacity(0.8))
    });

    let title = label(move || face.with(|f| f.title.clone()), if fingers { Type::Step } else { Type::Meta })
        .flex_1()
        .min_w(px(0.0))
        .font_weight(FontWeight::MEDIUM)
        .number_of_lines(1_u32)
        .text_color(move || if is_done() && !open() { theme().foreground.opacity(0.86) } else { theme().foreground });

    let plugin_project =
        move || face.with(|f| (f.plugin.is_some() && !f.folders.is_empty()).then(|| project_line(&f.folders)));
    let project_chip = when(
        move || plugin_project().is_some(),
        move || {
            view()
                .flex_shrink_0()
                .px_1()
                .h(px(16.0))
                .items_center()
                .justify_center()
                .rounded(crate::ui::paint::CORNER_SM)
                .bg(|| theme().foreground.opacity(0.055))
                .child(
                    label(move || plugin_project().unwrap_or_default(), Type::Micro)
                        .number_of_lines(1_u32)
                        .text_color(crate::ui::paint::MUTED_FG),
                )
        },
    );

    let remote_computer = move || face.with(|f| (f.remote && !f.computer.is_empty()).then(|| f.computer.clone()));
    let host_chip = when(
        move || remote_computer().is_some(),
        move || {
            view()
                .flex_shrink_0()
                .px_1()
                .h(px(16.0))
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .border_1()
                .border_color(|| theme().foreground.opacity(0.11))
                .bg(|| theme().foreground.opacity(0.055))
                .child(
                    mono(move || remote_computer().unwrap_or_default(), Type::Micro)
                        .number_of_lines(1_u32)
                        .text_color(crate::ui::paint::MUTED_FG),
                )
        },
    );

    let beside_mark = when(beside, || {
        view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::SideBySide, 11.0))
    });

    let (hinted, hint) = settle_hint(settles_with, Type::Micro);
    let active_state = move || match state() {
        SessionState::Waiting => Some((tr("app.session_row.needs"), true)),
        SessionState::Running => {
            let (when, is_quiet) = face.with(|f| (f.when.clone(), f.quiet));
            (!when.is_empty()).then_some((when, is_quiet))
        }
        SessionState::Done | SessionState::Stopped => None,
    };
    let show_id = move || !hinted() && active_state().is_none();
    let id_label = when(show_id, move || {
        mono(move || face.with(|f| f.id.clone()), Type::Micro)
            .flex_shrink_0()
            .tabular_nums()
            .number_of_lines(1_u32)
            .text_color(|| theme().muted_foreground.opacity(0.76))
    });

    let show_state = move || !hinted() && active_state().is_some();
    let state_label = when(show_state, move || {
        let is_waiting = move || active_state().is_some_and(|(_, w)| w);
        let text_value = move || active_state().map(|(text, _)| text).unwrap_or_default();
        view()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .style_when(is_waiting, |s| s.px_1p5().h(px(17.0)).rounded(px(4.5)).bg(crate::ui::paint::ATTENTION_WASH))
            .child(label(text_value, Type::Micro).tabular_nums().font_weight(STRONG).number_of_lines(1_u32).text_color(
                move || {
                    if is_waiting() { tokens::ink(Ink::AttentionText) } else { tokens::ink(Ink::Live) }
                },
            ))
    });

    let mut btn = nsh_base::button()
        .w_full()
        .flex_row()
        .items_center()
        .gap(px(7.0))
        .px_2()
        .py(px(if fingers { 9.0 } else { 6.0 }))
        .min_h(px(if fingers { room::touch_target() } else { 28.0 }))
        .rounded(crate::ui::paint::CORNER_SM)
        .when(!is_desktop(), |s| s.transition_all().duration(motion::INSTANT).ease_out())
        .hover(move |s| s.bg(move || wash().opacity(0.65)).opacity(1.0))
        .style_when(open, |s| s.bg(crate::ui::paint::SELECTION))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .style_when(move || beside() && !open(), move |s| s.bg(move || wash().opacity(0.45)))
        .style_when(recedes, |s| s.opacity(RECEDED))
        .focus_visible(|s| focus_ring(s).opacity(1.0))
        .test_id(key)
        .accessibility_label(move || Some(face.with(row_name)))
        .selected(open)
        .on_press(on_press)
        .child(status_glyph)
        .child(via)
        .child(title)
        .child(project_chip)
        .child(host_chip)
        .child(beside_mark)
        .child(id_label)
        .child(state_label)
        .child(hint);

    if !is_desktop() {
        btn = btn.min_h(px(room::touch_target()));
    }

    view().shared_bounds(session_row_hero_key(key)).child(btn)
}
