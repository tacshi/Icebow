use std::rc::Rc;

use icebow_proto::RequestDetail;

use nsh_base::theme;
use nsh_core::{element::IntoChild, prelude::*};

use crate::{
    i18n::{l, tr, tr_args},
    ui::{
        button::{NavFocusable, focus_ring, small_icon_button},
        icons::{Icon, icon_of},
        motion,
        text::{STRONG, Type, code_tile, label},
        tokens::{self, Corner, Ink},
    },
};

mod asking;
mod errand;

pub use asking::{Answers, questions_form};
pub use errand::{ErrandSelection, errand_request_body};

pub fn request_card<M>(
    title: impl IntoReactive<SharedString>,
    command: impl IntoReactive<SharedString>,
    details: Vec<RequestDetail>,
    place: impl IntoReactive<SharedString>,
    choices: impl IntoChild<M>,
    means: Vec<SharedString>,
) -> View {
    let command = command.into_reactive();
    let has_command = command.clone();
    let has_details = !details.is_empty();
    let body = view()
        .gap_2()
        .child(when(move || !has_command.get().is_empty(), move || code_tile(command.clone()).bg(|| theme().card)))
        .child(has_details.then(|| request_details(details)));
    asking_card(title, body, place, choices, means)
}

pub(super) fn request_details(details: Vec<RequestDetail>) -> View {
    let items: Vec<View> = details
        .into_iter()
        .enumerate()
        .map(|(index, detail)| {
            let open = signal(false);
            let title = stored(SharedString::from(detail.label));
            let body = stored(SharedString::from(detail.text));
            let toggle = nsh_base::button()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2p5()
                .py_1p5()
                .min_h(px(if tokens::fingers() { tokens::touch_target() } else { 28.0 }))
                .rounded(|| tokens::corner(Corner::Small))
                .bg(|| theme().card)
                .border_1()
                .border_color(|| theme().border.opacity(0.75))
                .text_color(|| theme().foreground)
                .transition_all()
                .duration(motion::INSTANT)
                .hover(|s| s.bg(|| theme().muted))
                .focus_visible(focus_ring)
                .test_id(&format!("request-detail-{index}"))
                .accessibility_label(move || {
                    let key =
                        if open.get() { "sessions.asks.hide_detail_a11y" } else { "sessions.asks.show_detail_a11y" };
                    Some(tr_args(key, &[("title", &title.get())]))
                })
                .on_press(move || open.update(|v| *v = !*v))
                .nav_focus_in_scope(10, (10 + index).min(u16::MAX as usize) as u16, false, move || {
                    open.update(|v| *v = !*v);
                    true
                })
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .flex_1()
                        .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon_of(
                            move || if open.get() { Icon::ChevronDown } else { Icon::ChevronRight },
                            13.0,
                        )))
                        .child(
                            label(move || title.get(), Type::Meta)
                                .font_weight(STRONG)
                                .number_of_lines(1)
                                .flex_1()
                                .min_w_0(),
                        ),
                )
                .child(
                    label(move || if open.get() { tr("common.hide") } else { tr("common.show") }, Type::Micro)
                        .flex_shrink_0()
                        .text_color(|| theme().muted_foreground),
                );
            let expanded = when(
                move || open.get(),
                move || {
                    view()
                        .rounded(|| tokens::corner(Corner::Small))
                        .bg(|| theme().card)
                        .border_1()
                        .border_color(|| theme().border.opacity(0.6))
                        .px_3()
                        .py_2p5()
                        .child(
                            label(move || body.get(), Type::Meta)
                                .text_pretty()
                                .selectable(true)
                                .text_color(|| theme().foreground),
                        )
                },
            );
            view().gap_1p5().child(toggle).child(expanded)
        })
        .collect();
    view().gap_1p5().children(items)
}

/// What the agent asks, about `what` it shows: its plan, or its questions.
pub fn asking_card<W, M>(
    title: impl IntoReactive<SharedString>,
    what: impl IntoChild<W>,
    place: impl IntoReactive<SharedString>,
    choices: impl IntoChild<M>,
    means: Vec<SharedString>,
) -> View {
    card(label(title, Type::Body).font_weight(STRONG), what, place, choices, means)
}

/// What Icebow itself offers, like watching the CI of a push: a request card with a cross in its
/// corner, so the person can ignore it and leave things as they are.
pub fn offer_card<M>(
    title: impl IntoReactive<SharedString>,
    command: impl IntoReactive<SharedString>,
    place: impl IntoReactive<SharedString>,
    choices: impl IntoChild<M>,
    on_ignore: impl Fn() + 'static,
) -> View {
    let title = label(title, Type::Body).font_weight(STRONG).pr(px(tokens::small()));
    let on_ignore = Rc::new(on_ignore);
    let on_ignore_nav = Rc::clone(&on_ignore);
    let ignore = crate::ui::button::bindable(
        crate::keybindings::ActionId::CardReject,
        small_icon_button(Icon::Close, l("common.ignore")).on_press(move || on_ignore()).nav_focus_in_scope(
            10,
            90,
            false,
            move || {
                on_ignore_nav();
                true
            },
        ),
    );
    let ignore = view().absolute().top_2().right_2().child(ignore);
    let command = command.into_reactive();
    let has_command = command.clone();
    let what = when(move || !has_command.get().is_empty(), move || code_tile(command.clone()).bg(|| theme().card));
    card(title, what, place, choices, Vec::new()).relative().child(ignore)
}

fn card<W, M>(
    title: impl IntoElement,
    what: impl IntoChild<W>,
    place: impl IntoReactive<SharedString>,
    choices: impl IntoChild<M>,
    means: Vec<SharedString>,
) -> View {
    let arrives = motion().entering(motion::request_arrives());
    let choices = view().gap_2().style_when(|| !tokens::compact(), |s| s.flex_row().flex_wrap()).child(choices);
    let means = (!means.is_empty()).then(|| {
        let lines =
            means.into_iter().map(|line| label(line, Type::Meta).text_pretty().text_color(|| theme().muted_foreground));
        view().gap_1().children(lines)
    });
    let place = place.into_reactive();
    let has_place = place.clone();
    view()
        .bind_motion(&arrives)
        .p_3p5()
        .gap_3()
        .rounded(|| tokens::corner(Corner::Large))
        .bg(|| tokens::ink(Ink::AttentionWash))
        .child(title)
        .child(what)
        .child(when(
            move || !has_place.get().is_empty(),
            move || label(place.clone(), Type::Meta).text_color(|| theme().muted_foreground),
        ))
        .child(view().gap_2().child(choices).child(means))
}
