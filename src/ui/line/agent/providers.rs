//! The providers across the top of the picker: each by name, with what it has left. A press only
//! looks at its models; the session changes hands when one of them is picked.

use nsh_base::theme;
use nsh_core::prelude::*;

use super::Taker;
use crate::{
    i18n::tr,
    keybindings::NavZone,
    ui::{
        button::{NavFocusable, focus_ring, hint_on},
        icons::{Icon, icon, icon_of},
        motion,
        text::{STRONG, Type, label},
        widgets::quota::quota_meter,
    },
};

const TAB_MIN_W: f32 = 112.0;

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

pub(super) fn provider_tabs(
    takers: impl Fn() -> Vec<Taker> + Copy + 'static,
    shelf: Signal<Shelf>,
    query: Signal<String>,
    model: impl Fn() -> SharedString + Copy + 'static,
    on_take: impl Fn(&SharedString) + Copy + 'static,
) -> View {
    let searching = move || query.with(|q| !q.trim().is_empty());
    let pinned_tab = when(
        move || takers().len() > 1,
        move || {
            let selected = move || !searching() && shelf.get() == Shelf::Pinned;
            let press = move || {
                query.set(String::new());
                shelf.update(|now| *now = if *now == Shelf::Pinned { Shelf::Chosen } else { Shelf::Pinned });
            };
            tab(selected)
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .w(px(40.0))
                .accessibility_label(tr("app.line_agent.pinned_models"))
                .child(hint_on(|| tr("app.line_agent.pinned_models"), Placement::Top))
                .on_press(press)
                .nav_focus_scoped(NavZone::Session, 1, 0, false, move || {
                    press();
                    true
                })
                .child(icon_of(move || if selected() { Icon::StarFilled } else { Icon::Star }, 16.0))
        },
    );

    let provider = move |taker: ReadSignal<Taker>, index: ReadSignal<usize>| {
        let key = stored(taker.with_untracked(|t| t.key.clone()));
        let logo = taker.with_untracked(|t| Icon::of_agent(&t.name));
        let selected = move || !searching() && taker.with(|t| shelf.with(|now| now.shows(t)));
        let spoken = move || {
            let (name, note, chosen) = taker.with(|t| (t.name.clone(), t.quota_note.clone(), t.chosen));
            let mut parts = vec![name.to_string()];
            if !note.is_empty() {
                parts.push(note.to_string());
            }
            if chosen {
                parts.push("chosen".to_owned());
            }
            Some(SharedString::from(parts.join(", ")))
        };
        let press = move || {
            let Some(taker) = untracked(takers).into_iter().find(|t| t.key == key.get()) else { return };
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

        let name_line = view()
            .flex_row()
            .items_center()
            .gap_1p5()
            .child(view().flex_shrink_0().child(icon(logo, 14.0)))
            .child(
                label(move || taker.with(|t| t.name.clone()), Type::Meta)
                    .font_weight(STRONG)
                    .number_of_lines(1)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .text_color(crate::ui::paint::FOREGROUND),
            )
            // Whose session this is, while another's models are looked at.
            .child(when(
                move || taker.with(|t| t.chosen) && !selected(),
                || view().flex_shrink_0().child(icon(Icon::Check, 11.0)),
            ));

        let meter = dynamic(move || {
            let (quota, chosen) = taker.with(|t| (t.quota.clone(), t.chosen));
            let running = if chosen { model() } else { SharedString::default() };
            let running = Some(running.as_str()).filter(|model| !model.is_empty());
            let left = quota.as_ref().and_then(|quota| {
                let window = quota.binding_window_for(running)?;
                Some((window.remaining_pct, quota.spent || window.remaining_pct == 0))
            });
            match left {
                Some((pct, spent)) => quota_meter(pct, spent, None).into_element(),
                None => view().into_element(),
            }
        });

        tab(selected)
            .flex_1()
            .min_w(px(TAB_MIN_W))
            .gap_1()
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
            .child(name_line)
            .child(meter)
            .child(when(
                move || taker.with(|t| !t.quota_note.is_empty()),
                move || {
                    label(move || taker.with(|t| t.quota_note.clone()), Type::Micro)
                        .number_of_lines(1)
                        .text_color(crate::ui::paint::MUTED_FG)
                },
            ))
    };

    view()
        .flex_row()
        .flex_wrap()
        .items_stretch()
        .gap_1()
        .p_1p5()
        .border_b(px(1.0))
        .border_color(crate::ui::paint::BORDER)
        .child(pinned_tab)
        .child(each(takers, |t: &Taker| t.key.clone(), provider))
}

fn tab(selected: impl Fn() -> bool + Copy + 'static) -> nsh_base::ButtonElement {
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
        .hover(|s| s.bg(|| theme().muted.opacity(0.65)))
        .active(move |s| s.scale(scale))
        .focus_visible(focus_ring)
        .selected(selected)
        .style_when(selected, |s| {
            s.bg(crate::ui::paint::MUTED)
                .border_color(crate::ui::paint::BORDER)
                .text_color(crate::ui::paint::FOREGROUND)
        })
}
