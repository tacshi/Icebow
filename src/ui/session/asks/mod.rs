use crate::ui::room;
use std::rc::Rc;

use icebow_proto::RequestDetail;

use nsh_base::theme;
use nsh_core::{element::IntoChild, prelude::*};

use crate::{
    i18n::{l, tr, tr_args},
    ui::{
        button::{NavFocusable, focus_ring, small_icon_button_sized},
        icons::{Icon, icon, icon_of},
        motion,
        text::{STRONG, Type, code_tile, label},
        tokens::{self, Ink},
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
        .child(when(
            move || !has_command.get().is_empty(),
            move || {
                code_tile(command.clone())
                    .bg(|| theme().muted.opacity(0.55))
                    .border_1()
                    .border_color(|| theme().border.opacity(0.78))
            },
        ))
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
                .min_h(px(if room::fingers() { room::touch_target() } else { 28.0 }))
                .rounded(crate::ui::paint::CORNER_SM)
                .bg(|| theme().muted.opacity(0.42))
                .border_1()
                .border_color(|| theme().border.opacity(0.72))
                .text_color(crate::ui::paint::FOREGROUND)
                .transition_all()
                .duration(motion::INSTANT)
                .hover(|s| s.bg(crate::ui::paint::MUTED))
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
                        .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon_of(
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
                        .text_color(crate::ui::paint::MUTED_FG),
                );
            let expanded = when(
                move || open.get(),
                move || {
                    view()
                        .rounded(crate::ui::paint::CORNER_SM)
                        .bg(crate::ui::paint::BACKGROUND)
                        .border_1()
                        .border_color(|| theme().border.opacity(0.68))
                        .px_3()
                        .py_2p5()
                        .child(
                            label(move || body.get(), Type::Meta)
                                .text_pretty()
                                .selectable(true)
                                .text_color(crate::ui::paint::FOREGROUND),
                        )
                },
            );
            view().gap_1p5().child(toggle).child(expanded)
        })
        .collect();
    view().gap_1p5().children(items)
}

#[derive(Clone, Copy)]
enum CardTone {
    /// Blocking agent approval, plan review, errand launch, or questions.
    Attention,
    /// Optional non-blocking Icebow suggestion (e.g., watch CI, open PR).
    Offer,
}

impl CardTone {
    fn border(self) -> AdaptiveColor {
        match self {
            Self::Attention => tokens::ink(Ink::Attention).opacity(0.45),
            Self::Offer => tokens::ink(Ink::Live).opacity(0.30),
        }
    }

    fn header_bg(self) -> AdaptiveColor {
        match self {
            Self::Attention => tokens::ink(Ink::AttentionWash).opacity(0.52),
            Self::Offer => tokens::ink(Ink::LiveWash).opacity(0.38),
        }
    }

    fn emblem(self) -> View {
        let (glyph, bg, fg): (Icon, tokens::ColorFn, tokens::ColorFn) = match self {
            Self::Attention => (Icon::Shield, crate::ui::paint::ATTENTION_WASH, crate::ui::paint::ATTENTION_TEXT),
            Self::Offer => (Icon::Lightbulb, crate::ui::paint::LIVE_WASH, crate::ui::paint::LIVE),
        };
        view()
            .size(px(22.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .bg(bg)
            .text_color(fg)
            .accessibility_elements_hidden(true)
            .child(icon(glyph, 13.0))
    }
}

/// What the agent asks, about `what` it shows: its plan, or its questions.
pub fn asking_card<W, M>(
    title: impl IntoReactive<SharedString>,
    what: impl IntoChild<W>,
    place: impl IntoReactive<SharedString>,
    choices: impl IntoChild<M>,
    means: Vec<SharedString>,
) -> View {
    card(CardTone::Attention, title, None, what, place, choices, means)
}

/// What Icebow itself offers, like watching the CI of a push: a suggestion card with a quiet teal
/// header and an in-flow dismiss button so the person can ignore it and leave things as they are.
pub fn offer_card<M>(
    title: impl IntoReactive<SharedString>,
    command: impl IntoReactive<SharedString>,
    place: impl IntoReactive<SharedString>,
    choices: impl IntoChild<M>,
    on_ignore: impl Fn() + 'static,
) -> View {
    let on_ignore = Rc::new(on_ignore);
    let on_ignore_nav = Rc::clone(&on_ignore);
    let close_side = if room::fingers() { room::small() } else { 24.0 };
    let ignore = crate::ui::button::bindable(
        crate::keybindings::ActionId::CardReject,
        small_icon_button_sized(Icon::Close, close_side, l("common.ignore"))
            .on_press(move || on_ignore())
            .nav_focus_in_scope(10, 90, false, move || {
                on_ignore_nav();
                true
            }),
    );
    let command = command.into_reactive();
    let has_command = command.clone();
    let what = when(
        move || !has_command.get().is_empty(),
        move || {
            code_tile(command.clone())
                .bg(|| theme().muted.opacity(0.55))
                .border_1()
                .border_color(|| theme().border.opacity(0.78))
        },
    );
    card(CardTone::Offer, title, Some(ignore), what, place, choices, Vec::new())
}

fn card<W, M>(
    tone: CardTone,
    title: impl IntoReactive<SharedString>,
    trailing: Option<AnyElement>,
    what: impl IntoChild<W>,
    place: impl IntoReactive<SharedString>,
    choices: impl IntoChild<M>,
    means: Vec<SharedString>,
) -> View {
    let arrives = motion().entering(motion::request_arrives());
    let header = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2p5()
        .px_3p5()
        .py_2p5()
        .bg(move || tone.header_bg())
        .border_b(px(0.5))
        .border_color(|| theme().border.opacity(0.68))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_1()
                .min_w_0()
                .child(tone.emblem())
                .child(label(title, Type::Body).font_weight(STRONG).text_pretty().flex_1().min_w_0()),
        )
        .child(trailing);

    let place = place.into_reactive();
    let has_place = place.clone();
    let body = view().px_3p5().py_3().gap_2p5().child(what).child(when(
        move || !has_place.get().is_empty(),
        move || label(place.clone(), Type::Meta).text_pretty().text_color(crate::ui::paint::MUTED_FG),
    ));

    let choices = view().gap_2().style_when(|| !room::compact(), |s| s.flex_row().flex_wrap()).child(choices);
    let means = (!means.is_empty()).then(|| {
        let lines =
            means.into_iter().map(|line| label(line, Type::Meta).text_pretty().text_color(crate::ui::paint::MUTED_FG));
        view().gap_1().children(lines)
    });
    let footer = view()
        .px_3p5()
        .py_2p5()
        .gap_2()
        .border_t(px(0.5))
        .border_color(|| theme().border.opacity(0.68))
        .bg(|| theme().muted.opacity(0.28))
        .child(choices)
        .child(means);

    view()
        .bind_motion(&arrives)
        .rounded(crate::ui::paint::CORNER_LG)
        .overflow_hidden()
        .bg(crate::ui::paint::CARD)
        .border_1()
        .border_color(move || tone.border())
        .shadow_sm()
        .child(header)
        .child(body)
        .child(footer)
}
