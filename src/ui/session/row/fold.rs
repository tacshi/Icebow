//! The pill on a row that folds and unfolds the sessions started from it.

use std::rc::Rc;

use nsh_base::theme;
use nsh_core::prelude::*;

use super::sidebar_row_wash;
use crate::{
    i18n::tr,
    ui::{
        button::{focus_ring, mobile_hit_slop},
        icons::{Icon, icon, icon_of},
        motion, room,
        text::{STRONG, Type, label},
        tokens::{self, Ink},
    },
};

/// Urgency tone of hidden sub-sessions surfaced on a parent session's disclosure pill or status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionFoldTone {
    Neutral,
    Live,
    Attention,
}

/// Reactive promoted status summary surfaced on a resting parent's top line when a child is active.
pub type FoldSummary = Rc<dyn Fn() -> Option<(SharedString, SessionFoldTone)>>;

/// Interactive fold controls for a parent session row that owns spawned sub-sessions.
#[derive(Clone)]
pub struct SessionFold {
    pub count: Rc<dyn Fn() -> usize>,
    pub expanded: Rc<dyn Fn() -> bool>,
    pub tone: Rc<dyn Fn() -> SessionFoldTone>,
    pub summary: FoldSummary,
    pub on_toggle: Rc<dyn Fn()>,
}

/// Surfaces a collapsed team's urgent (`Live` / `Attention`) summary on Line 1 without duplicating
/// neutral member counts (already shown by the inline Line 3 toggle) or repeating active statuses
/// while child rows are visible below.
pub(super) fn collapsed_urgent_summary(fold: &SessionFold) -> FoldSummary {
    let expanded = Rc::clone(&fold.expanded);
    let summary = Rc::clone(&fold.summary);
    Rc::new(move || {
        if expanded() {
            return None;
        }
        summary().filter(|(_, tone)| *tone != SessionFoldTone::Neutral)
    })
}

pub(super) fn fold_toggle_button(
    key: &str,
    fold: SessionFold,
    row_open: impl Fn() -> bool + Copy + 'static,
    fingers: bool,
    bottom_inset: f32,
    right_inset: impl Fn() -> f32 + Copy + 'static,
    measured_w: Signal<f32>,
) -> impl IntoElement {
    let toggle_key = stored(format!("{key}-toggle"));
    let count = fold.count;
    let expanded = fold.expanded;
    let tone = fold.tone;
    let on_toggle = fold.on_toggle;
    let has_children = {
        let count = Rc::clone(&count);
        move || count() > 0
    };
    when(has_children, move || {
        let toggle_h = if fingers { 24.0 } else { 19.0 };
        let count_for_label = Rc::clone(&count);
        let expanded_for_label = Rc::clone(&expanded);
        let tone_for_label = Rc::clone(&tone);
        let count_for_text = Rc::clone(&count);
        let expanded_for_icon = Rc::clone(&expanded);
        let expanded_for_lead = Rc::clone(&expanded);
        let tone_for_lead = Rc::clone(&tone);
        let expanded_for_bg = Rc::clone(&expanded);
        let tone_for_bg = Rc::clone(&tone);
        let expanded_for_border = Rc::clone(&expanded);
        let tone_for_border = Rc::clone(&tone);
        let expanded_for_fg = Rc::clone(&expanded);
        let tone_for_fg = Rc::clone(&tone);
        let expanded_for_hover = Rc::clone(&expanded);
        let tone_for_hover = Rc::clone(&tone);
        let on_toggle = Rc::clone(&on_toggle);

        let lead_kind = computed(move || {
            if !expanded_for_lead() {
                match tone_for_lead() {
                    SessionFoldTone::Attention => 2u8,
                    SessionFoldTone::Live => 1u8,
                    SessionFoldTone::Neutral => 0u8,
                }
            } else {
                0u8
            }
        });
        let lead = dynamic(move || match lead_kind.get() {
            2 => view().size(px(5.5)).flex_shrink_0().rounded_full().bg(crate::ui::paint::ATTENTION).into_element(),
            1 => view().size(px(5.5)).flex_shrink_0().rounded_full().bg(crate::ui::paint::LIVE).into_element(),
            _ => icon(Icon::People, 11.0).flex_shrink_0().into_element(),
        });

        let mut btn = nsh_base::button()
            .absolute()
            .bottom(px(bottom_inset))
            .right(move || px(right_inset()))
            .flex_shrink_0()
            .h(px(toggle_h))
            .px_1p5()
            .flex_row()
            .items_center()
            .gap(px(3.0))
            .rounded(px(5.5))
            .border_1()
            .on_layout(move |bounds: &Bounds<Points>| {
                let w = bounds.size.width.0;
                if (measured_w.get_untracked() - w).abs() > 0.5 {
                    measured_w.set(w);
                }
            })
            .bg(move || {
                if !expanded_for_bg() {
                    match tone_for_bg() {
                        SessionFoldTone::Attention => tokens::ink(Ink::AttentionWash),
                        SessionFoldTone::Live => tokens::ink(Ink::LiveWash),
                        SessionFoldTone::Neutral => {
                            if row_open() {
                                theme().card.opacity(0.65)
                            } else {
                                theme().foreground.opacity(0.055)
                            }
                        }
                    }
                } else if row_open() {
                    theme().card.opacity(0.65)
                } else {
                    theme().foreground.opacity(0.055)
                }
            })
            .border_color(move || {
                if !expanded_for_border() {
                    match tone_for_border() {
                        SessionFoldTone::Attention => tokens::ink(Ink::Attention).opacity(0.42),
                        SessionFoldTone::Live => tokens::ink(Ink::Live).opacity(0.28),
                        SessionFoldTone::Neutral => {
                            if row_open() {
                                tokens::ink(Ink::Live).opacity(0.18)
                            } else {
                                theme().foreground.opacity(0.10)
                            }
                        }
                    }
                } else if row_open() {
                    tokens::ink(Ink::Live).opacity(0.18)
                } else {
                    theme().foreground.opacity(0.10)
                }
            })
            .text_color(move || {
                if !expanded_for_fg() {
                    match tone_for_fg() {
                        SessionFoldTone::Attention => tokens::ink(Ink::AttentionText),
                        SessionFoldTone::Live => tokens::ink(Ink::Live),
                        SessionFoldTone::Neutral => {
                            if row_open() {
                                theme().foreground.opacity(0.85)
                            } else {
                                theme().muted_foreground
                            }
                        }
                    }
                } else if row_open() {
                    theme().foreground.opacity(0.85)
                } else {
                    theme().muted_foreground
                }
            })
            .transition_colors()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(move |s| {
                let expanded_for_hover = Rc::clone(&expanded_for_hover);
                let tone_for_hover = Rc::clone(&tone_for_hover);
                s.bg(move || {
                    if !expanded_for_hover() && tone_for_hover() != SessionFoldTone::Neutral {
                        match tone_for_hover() {
                            SessionFoldTone::Attention => tokens::ink(Ink::Attention).opacity(0.22),
                            SessionFoldTone::Live => tokens::ink(Ink::Live).opacity(0.18),
                            SessionFoldTone::Neutral => sidebar_row_wash(),
                        }
                    } else if row_open() {
                        theme().card
                    } else {
                        sidebar_row_wash()
                    }
                })
                .text_color(crate::ui::paint::FOREGROUND)
            })
            .active(|s| s.bg(crate::ui::paint::BORDER))
            .focus_visible(focus_ring)
            .test_id(&toggle_key.get())
            .accessibility_label(move || {
                let n = count_for_label();
                let verb = if expanded_for_label() { tr("common.hide") } else { tr("common.show") };
                let noun = tr(if n == 1 { "app.row.sub_session" } else { "app.row.sub_sessions" });
                let note = if expanded_for_label() {
                    SharedString::default()
                } else {
                    match tone_for_label() {
                        SessionFoldTone::Attention => tr("app.session_row.needs_attention"),
                        SessionFoldTone::Live => tr("app.row.live_note"),
                        SessionFoldTone::Neutral => SharedString::default(),
                    }
                };
                Some(SharedString::from(format!("{verb} {n} {noun}{note}")))
            })
            .on_press(move || on_toggle())
            .child(lead)
            .child(
                label(move || SharedString::from(count_for_text().to_string()), Type::Micro)
                    .tabular_nums()
                    .font_weight(STRONG),
            )
            .child(icon_of(move || if expanded_for_icon() { Icon::ChevronDown } else { Icon::ChevronRight }, 10.5));
        if !is_desktop() {
            btn = btn.hit_slop(mobile_hit_slop(toggle_h, room::touch_target()));
        }
        btn
    })
}
