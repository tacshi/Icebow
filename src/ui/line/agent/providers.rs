//! The vertical provider rail on the left of the picker: Pinned first, then each provider by name
//! (with its remote computer quietly underneath when it runs on a paired host). A press only looks
//! at its models; the session changes hands when one of them is picked.

use nsh_base::theme;
use nsh_core::prelude::*;

use super::Taker;
use crate::{
    i18n::{Tr, tr},
    keybindings::NavZone,
    ui::{
        button::{NavFocusable, focus_ring},
        icons::{Icon, icon, icon_of},
        motion, room,
        text::{STRONG, Type, label},
    },
};

const RAIL_W: f32 = 146.0;
const RAIL_W_COMPACT: f32 = 126.0;

/// Which models the list shows while nothing is searched for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Shelf {
    Pinned,
    Chosen,
    Agent(SharedString),
}

impl Shelf {
    fn shows(&self, taker: &Taker) -> bool {
        match self {
            Self::Pinned => false,
            Self::Chosen => taker.chosen,
            Self::Agent(key) => *key == taker.key,
        }
    }
}

pub(super) fn provider_rail(
    takers: Memo<Vec<Taker>>,
    shelf: Signal<Shelf>,
    query: Signal<String>,
    pin_count: impl Fn() -> usize + Copy + 'static,
    on_take: impl Fn(&SharedString) + Copy + 'static,
) -> View {
    let searching = move || query.with(|q| !q.trim().is_empty());

    let pinned_selected = move || !searching() && shelf.get() == Shelf::Pinned;
    let pinned_press = move || {
        query.set(String::new());
        shelf.update(|now| *now = if *now == Shelf::Pinned { Shelf::Chosen } else { Shelf::Pinned });
    };
    let pinned_row = when(
        move || pin_count() > 0,
        move || {
            let row = rail_item(pinned_selected)
                .accessibility_label(tr("app.line_agent.pinned_models"))
                .on_press(pinned_press)
                .nav_focus_scoped(NavZone::Session, 1, 0, false, move || {
                    pinned_press();
                    true
                })
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .min_w(px(0.0))
                        .child(
                            view()
                                .size(px(14.0))
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .style_with(move |s| {
                                    if pinned_selected() {
                                        s.text_color(crate::ui::paint::ATTENTION_TEXT)
                                    } else {
                                        s.text_color(crate::ui::paint::MUTED_FG)
                                    }
                                })
                                .child(icon_of(
                                    move || if pinned_selected() { Icon::StarFilled } else { Icon::Star },
                                    14.0,
                                )),
                        )
                        .child(
                            label(Tr("app.line_agent.pinned"), Type::Meta)
                                .number_of_lines(1)
                                .flex_1()
                                .min_w(px(0.0))
                                .style_with(move |s| {
                                    if pinned_selected() {
                                        s.font_weight(STRONG).text_color(crate::ui::paint::FOREGROUND)
                                    } else {
                                        s.font_weight(FontWeight::MEDIUM).text_color(crate::ui::paint::FOREGROUND)
                                    }
                                }),
                        )
                        .child(
                            label(move || SharedString::from(pin_count().to_string()), Type::Micro)
                                .tabular_nums()
                                .flex_shrink_0()
                                .text_color(crate::ui::paint::MUTED_FG),
                        ),
                );
            let separator = view().h(px(1.0)).mx_1().my_1().flex_shrink_0().bg(crate::ui::paint::BORDER);
            view().gap_0p5().child(row).child(separator)
        },
    );

    let provider = move |taker: ReadSignal<Taker>, index: ReadSignal<usize>| {
        let key = stored(taker.with_untracked(|t| t.key.clone()));
        let logo = taker.with_untracked(|t| Icon::of_agent(&t.name));
        let selected = move || !searching() && taker.with(|t| shelf.with(|now| now.shows(t)));
        let spoken = move || {
            let (name, host, chosen) = taker.with(|t| (t.name.clone(), t.host.clone(), t.chosen));
            let mut parts = vec![name.to_string()];
            if let Some(host) = host.filter(|h| !h.is_empty()) {
                parts.push(host.to_string());
            }
            if chosen {
                parts.push("chosen".to_owned());
            }
            Some(SharedString::from(parts.join(", ")))
        };
        let press = move || {
            let key = key.get();
            let Some(taker) = takers.with_untracked(|all| all.iter().find(|t| t.key == key).cloned()) else { return };
            query.set(String::new());
            if taker.chosen {
                shelf.set(Shelf::Chosen);
            } else if taker.models.is_empty() {
                // Nothing to look at until it is taken and says what it has.
                shelf.set(Shelf::Chosen);
                on_take(&taker.key);
            } else {
                shelf.set(Shelf::Agent(taker.key));
            }
        };

        let top_row = view()
            .flex_row()
            .items_center()
            .gap_1p5()
            .min_w(px(0.0))
            .child(
                view()
                    .size(px(14.0))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .style_with(move |s| {
                        if selected() {
                            s.text_color(crate::ui::paint::FOREGROUND)
                        } else {
                            s.text_color(crate::ui::paint::MUTED_FG)
                        }
                    })
                    .child(icon(logo, 14.0)),
            )
            .child(
                label(move || taker.with(|t| t.name.clone()), Type::Meta)
                    .number_of_lines(1)
                    .flex_1()
                    .min_w(px(0.0))
                    .style_with(move |s| {
                        if selected() {
                            s.font_weight(STRONG).text_color(crate::ui::paint::FOREGROUND)
                        } else {
                            s.font_weight(FontWeight::MEDIUM).text_color(crate::ui::paint::FOREGROUND)
                        }
                    }),
            )
            .child(when(
                move || taker.with(|t| t.chosen),
                || view().size(px(5.0)).flex_shrink_0().rounded_full().bg(crate::ui::paint::LIVE),
            ));

        let host_line = when(
            move || taker.with(|t| t.host.as_ref().is_some_and(|h| !h.is_empty())),
            move || {
                label(move || taker.with(|t| t.host.clone().unwrap_or_default()), Type::Micro)
                    .text_size(px(10.0))
                    .pl(px(20.0))
                    .number_of_lines(1)
                    .text_color(crate::ui::paint::MUTED_FG)
            },
        );

        rail_item(selected)
            .gap(px(1.0))
            .accessibility_label(spoken)
            .on_press(press)
            .nav_focus_scoped(
                NavZone::Session,
                1,
                index.get_untracked().saturating_add(1).min(u16::MAX as usize) as u16,
                false,
                move || {
                    press();
                    true
                },
            )
            .child(top_row)
            .child(host_line)
    };

    view()
        .style_with(|s| s.w(px(if room::compact() { RAIL_W_COMPACT } else { RAIL_W })))
        .flex_shrink_0()
        .border_r(px(1.0))
        .border_color(crate::ui::paint::BORDER)
        .bg(|| theme().muted.opacity(0.30))
        .child(scroll().flex_1().min_h(px(0.0)).label(Tr("app.line_agent.which_agent")).child(
            view().p_1p5().gap_0p5().child(pinned_row).child(each(
                move || takers.get(),
                |t: &Taker| t.key.clone(),
                provider,
            )),
        ))
}

fn rail_item(selected: impl Fn() -> bool + Copy + 'static) -> nsh_base::ButtonElement {
    let scale = motion::press_scale(false);
    nsh_base::button()
        .px_2()
        .py_1p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .border_1()
        .border_color(|| theme().border.opacity(0.0))
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted.opacity(0.75)))
        .active(move |s| s.scale(scale))
        .focus_visible(focus_ring)
        .selected(selected)
        .style_when(selected, |s| {
            s.bg(crate::ui::paint::POPOVER)
                .border_color(crate::ui::paint::BORDER)
                .text_color(crate::ui::paint::FOREGROUND)
                .shadow_xs()
        })
}
