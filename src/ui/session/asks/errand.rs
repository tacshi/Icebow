//! Errand approval card body: interactive Provider · Model · Effort spec strip with quota glance,
//! inline override picker (so the person can swap model or provider right on the card before
//! tapping Start), readable prompt preview, and expandable full prompt details.

use crate::ui::room;
use std::rc::Rc;

use icebow_proto::{AgentOffer, Chosen, ErrandOffer, OptionKind, RequestDetail, active_option_name};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    i18n::{Tr, tr, tr_args, tr_string},
    ui::{
        button::{NavFocusable, focus_ring},
        icons::{Icon, icon, icon_of},
        motion,
        session::turn::brief_text,
        text::{STRONG, Type, label},
        tokens::{self, Ink},
    },
};

const LOW_QUOTA_PCT: u8 = 15;

/// Reactive provider/model/effort selection on an errand approval card.
#[derive(Clone, Copy)]
pub struct ErrandSelection {
    offer: Stored<ErrandOffer>,
    agent_id: Signal<String>,
    chosen: Signal<Vec<Chosen>>,
}

impl ErrandSelection {
    pub fn new(offer: ErrandOffer) -> Self {
        let agent_id = signal(offer.agent_id.clone());
        let chosen = signal(offer.chosen.clone());
        Self { offer: stored(offer), agent_id, chosen }
    }

    pub fn active_agent(&self) -> Option<AgentOffer> {
        let id = self.agent_id.get();
        self.offer.with(|offer| {
            offer
                .agents
                .iter()
                .find(|a| a.id == id || a.name.eq_ignore_ascii_case(&id))
                .or_else(|| offer.agents.first())
                .cloned()
        })
    }

    pub fn agent_name(&self) -> String {
        self.active_agent()
            .map(|a| a.name)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| self.offer.with(|o| o.agent_name.clone()))
    }

    pub fn model_name(&self) -> String {
        let chosen = self.chosen.get();
        if let Some(agent) = self.active_agent()
            && let Some(opt) = agent.options.iter().find(|o| o.kind() == Some(OptionKind::Model))
        {
            let name = active_option_name(opt, &chosen);
            if !name.is_empty() {
                return name;
            }
        }
        if !self.is_overridden() { self.offer.with(|o| o.model_name.clone()) } else { String::new() }
    }

    pub fn effort_name(&self) -> String {
        let chosen = self.chosen.get();
        if let Some(agent) = self.active_agent()
            && let Some(opt) = agent.options.iter().find(|o| o.kind() == Some(OptionKind::Effort))
        {
            return active_option_name(opt, &chosen);
        }
        if !self.is_overridden() { self.offer.with(|o| o.effort_name.clone()) } else { String::new() }
    }

    pub fn spec_line(&self) -> SharedString {
        let mut parts = Vec::new();
        let agent = self.agent_name();
        if !agent.is_empty() {
            parts.push(agent);
        }
        let model = self.model_name();
        if !model.is_empty() {
            parts.push(model);
        }
        let effort = self.effort_name();
        if !effort.is_empty() {
            parts.push(effort);
        }
        if parts.is_empty() { tr("sessions.asks.errand.default_agent") } else { parts.join(" \u{00b7} ").into() }
    }

    pub fn quota_pill(&self) -> Option<(SharedString, bool)> {
        let agent = self.active_agent()?;
        let quota = agent.quota.as_ref()?;
        let model = self.model_name();
        let win = quota.glance_window((!model.is_empty()).then_some(model.as_str()))?;
        let label =
            if win.label.is_empty() { tr_string("sessions.asks.errand.quota_short") } else { win.label.clone() };
        let text = SharedString::from(format!("{label} \u{00b7} {}%", win.remaining_pct));
        Some((text, win.remaining_pct <= LOW_QUOTA_PCT))
    }

    pub fn can_swap(&self) -> bool {
        self.offer.with(|o| {
            o.agents.len() > 1
                || o.agents.iter().any(|a| {
                    a.options.iter().any(|opt| {
                        (opt.kind() == Some(OptionKind::Model) || opt.kind() == Some(OptionKind::Effort))
                            && opt.choices.len() > 1
                    })
                })
        })
    }

    pub fn is_overridden(&self) -> bool {
        let id = self.agent_id.get();
        let chosen = self.chosen.get();
        self.offer.with(|o| id != o.agent_id || chosen != o.chosen)
    }

    pub fn override_payload(&self) -> Option<(Option<String>, Vec<Chosen>)> {
        let id = self.agent_id.get_untracked();
        let chosen = self.chosen.get_untracked();
        let changed = self.offer.with(|o| id != o.agent_id || chosen != o.chosen);
        changed.then(|| (Some(id).filter(|s| !s.is_empty()), chosen))
    }

    /// Primary button label: updates live when the person swaps model or provider on the card.
    pub fn primary_label(&self, fallback: &str) -> SharedString {
        if self.is_overridden() {
            let model = self.model_name();
            if !model.is_empty() {
                return tr_args("sessions.asks.errand.start_with", &[("target", &model)]);
            }
            let agent = self.agent_name();
            if !agent.is_empty() {
                return tr_args("sessions.asks.errand.start_with", &[("target", &agent)]);
            }
        }
        if fallback.eq_ignore_ascii_case("yes") { tr("sessions.asks.errand.start") } else { fallback.to_owned().into() }
    }

    pub fn caption(&self) -> Option<(SharedString, bool)> {
        if self.is_overridden() {
            let orig = self.offer.with(|o| {
                if o.agent_id != self.agent_id.get() && !o.agent_name.is_empty() {
                    if !o.model_name.is_empty() {
                        format!("{} \u{00b7} {}", o.agent_name, o.model_name)
                    } else {
                        o.agent_name.clone()
                    }
                } else if !o.model_name.is_empty() {
                    o.model_name.clone()
                } else {
                    o.agent_name.clone()
                }
            });
            if !orig.is_empty() {
                return Some((tr_args("sessions.asks.errand.swapped_from", &[("orig", &orig)]), false));
            }
            return None;
        }
        let low = self.quota_pill().is_some_and(|(_, is_low)| is_low);
        self.offer.with(|o| {
            if !o.pause_reason.is_empty() {
                Some((SharedString::from(o.pause_reason.clone()), low))
            } else if o.non_default && !o.default_model.is_empty() {
                Some((tr_args("sessions.asks.errand.requested_override", &[("default", &o.default_model)]), low))
            } else if self.can_swap() {
                Some((tr("sessions.asks.errand.tap_to_swap"), false))
            } else {
                None
            }
        })
    }

    fn select_agent(&self, id: String) {
        if self.agent_id.get_untracked() == id {
            return;
        }
        self.agent_id.set(id);
        self.chosen.set(Vec::new());
    }

    fn select_option(&self, option_id: String, value: String) {
        self.chosen.update(|all| {
            all.retain(|c| c.id != option_id);
            all.push(Chosen { id: option_id, value });
        });
    }

    fn option_active(&self, option_id: &str, default_val: &str, value: &str) -> bool {
        let chosen = self.chosen.get();
        let current = chosen
            .iter()
            .find(|c| c.id == option_id)
            .map(|c| c.value.as_str())
            .filter(|v| !v.is_empty())
            .unwrap_or(default_val);
        current == value
    }
}

fn choice_chip(
    text: SharedString,
    lead: Option<Icon>,
    selected: impl Fn() -> bool + Copy + 'static,
    spoken: SharedString,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let min_h = if room::fingers() { room::small() } else { 26.0 };
    let on_press = Rc::new(on_press);
    let on_press_nav = Rc::clone(&on_press);
    nsh_base::button()
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .py_1()
        .min_h(px(min_h))
        .rounded(crate::ui::paint::CORNER_SM)
        .border_1()
        .border_color(move || if selected() { tokens::ink(Ink::Live).opacity(0.34) } else { theme().border })
        .bg(move || if selected() { tokens::ink(Ink::LiveWash) } else { theme().card })
        .text_color(move || if selected() { tokens::ink(Ink::Live) } else { theme().muted_foreground })
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(move |s| {
            s.bg(move || if selected() { tokens::ink(Ink::LiveWash) } else { theme().muted })
                .text_color(move || if selected() { tokens::ink(Ink::Live) } else { theme().foreground })
        })
        .selected(selected)
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken.clone()))
        .on_press(move || on_press())
        .nav_focus_in_scope(10, 15, false, move || {
            on_press_nav();
            true
        })
        .child(lead.map(|ic| icon(ic, 13.0)))
        .child(label(move || text.clone(), Type::Micro).font_weight(STRONG))
        .child(when(selected, || icon(Icon::Check, 12.0)))
}

fn picker_panel(selection: ErrandSelection) -> View {
    let providers = move || selection.offer.with(|o| o.agents.clone());
    let providers_section = when(
        move || providers().len() > 1,
        move || {
            let chips: Vec<_> = providers()
                .into_iter()
                .map(|agent| {
                    let id = stored(agent.id.clone());
                    let name = SharedString::from(agent.name.clone());
                    let spoken = tr_args("sessions.asks.errand.use_provider_a11y", &[("name", &agent.name)]);
                    let ic = Icon::of_agent(&agent.name);
                    choice_chip(
                        name,
                        Some(ic),
                        move || selection.agent_id.get() == id.get(),
                        spoken,
                        move || selection.select_agent(id.get()),
                    )
                })
                .collect();
            view()
                .gap_1()
                .child(label(Tr("sessions.asks.errand.provider"), Type::Micro).text_color(crate::ui::paint::MUTED_FG))
                .child(view().flex_row().flex_wrap().gap_1p5().children(chips))
        },
    );

    let options_section = dynamic(move || {
        let Some(agent) = selection.active_agent() else {
            return view().into_element();
        };
        let mut sections = Vec::new();
        if let Some(model_opt) =
            agent.options.iter().find(|o| o.kind() == Some(OptionKind::Model) && !o.choices.is_empty())
        {
            let default_val =
                if !model_opt.chosen.is_empty() { model_opt.chosen.clone() } else { model_opt.current.clone() };
            let chips: Vec<_> = model_opt
                .choices
                .iter()
                .map(|choice| {
                    let opt_id = stored(model_opt.id.clone());
                    let val = stored(choice.value.clone());
                    let def = stored(default_val.clone());
                    let text = SharedString::from(choice.name.clone());
                    let spoken = tr_args("sessions.asks.errand.use_model_a11y", &[("name", &choice.name)]);
                    choice_chip(
                        text,
                        None,
                        move || selection.option_active(&opt_id.get(), &def.get(), &val.get()),
                        spoken,
                        move || selection.select_option(opt_id.get(), val.get()),
                    )
                })
                .collect();
            sections.push(
                view()
                    .gap_1()
                    .child(label(Tr("sessions.asks.errand.model"), Type::Micro).text_color(crate::ui::paint::MUTED_FG))
                    .child(view().flex_row().flex_wrap().gap_1p5().children(chips)),
            );
        }
        if let Some(effort_opt) =
            agent.options.iter().find(|o| o.kind() == Some(OptionKind::Effort) && !o.choices.is_empty())
        {
            let default_val =
                if !effort_opt.chosen.is_empty() { effort_opt.chosen.clone() } else { effort_opt.current.clone() };
            let chips: Vec<_> = effort_opt
                .choices
                .iter()
                .map(|choice| {
                    let opt_id = stored(effort_opt.id.clone());
                    let val = stored(choice.value.clone());
                    let def = stored(default_val.clone());
                    let text = crate::i18n::said(effort_opt.choice_display_name(choice));
                    let spoken = tr_args(
                        "sessions.asks.errand.set_option_a11y",
                        &[("option", &effort_opt.name), ("choice", &text)],
                    );
                    choice_chip(
                        text,
                        None,
                        move || selection.option_active(&opt_id.get(), &def.get(), &val.get()),
                        spoken,
                        move || selection.select_option(opt_id.get(), val.get()),
                    )
                })
                .collect();
            sections.push(
                view()
                    .gap_1()
                    .child(
                        label(SharedString::from(effort_opt.name.clone()), Type::Micro)
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
                    .child(view().flex_row().flex_wrap().gap_1p5().children(chips)),
            );
        }
        view().gap_2().children(sections).into_element()
    });

    view()
        .rounded(crate::ui::paint::CORNER_MD)
        .bg(|| theme().muted.opacity(0.38))
        .border_1()
        .border_color(|| theme().border.opacity(0.78))
        .p_2p5()
        .gap_2()
        .child(providers_section)
        .child(options_section)
}

/// Renders the errand launch spec strip, optional inline provider/model/effort swap panel,
/// readable prompt preview, and expandable full prompt details inside `asking_card`.
pub fn errand_request_body(selection: ErrandSelection, prompt: SharedString, details: Vec<RequestDetail>) -> View {
    let open = signal(false);
    let can_swap = selection.can_swap();
    let min_h = if room::fingers() { room::small().max(44.0) } else { 34.0 };

    let quota_badge = dynamic(move || match selection.quota_pill() {
        Some((text, low)) => view()
            .px_2()
            .py_0p5()
            .rounded(px(6.0))
            .border_1()
            .border_color(
                move || if low { tokens::ink(Ink::Attention).opacity(0.35) } else { theme().border.opacity(0.75) },
            )
            .bg(move || if low { tokens::ink(Ink::AttentionWash) } else { theme().card })
            .child(
                label(move || text.clone(), Type::Micro)
                    .font_weight(STRONG)
                    .tabular_nums()
                    .text_color(move || if low { tokens::ink(Ink::AttentionText) } else { theme().muted_foreground }),
            )
            .into_element(),
        None => view().into_element(),
    });

    let spec_strip = nsh_base::button()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .min_h(px(min_h))
        .rounded(crate::ui::paint::CORNER_MD)
        .bg(|| theme().muted.opacity(0.42))
        .border_1()
        .border_color(
            move || if open.get() { tokens::ink(Ink::Live).opacity(0.55) } else { theme().border.opacity(0.82) },
        )
        .text_color(crate::ui::paint::FOREGROUND)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(move |s| if can_swap { s.bg(crate::ui::paint::MUTED) } else { s })
        .disabled(move || !can_swap)
        .disabled_style(|s| s)
        .focus_visible(focus_ring)
        .test_id("errand-spec-strip")
        .accessibility_label(move || {
            let spec = selection.spec_line();
            Some(if can_swap {
                let key = if open.get() {
                    "sessions.asks.errand.hide_options_a11y"
                } else {
                    "sessions.asks.errand.swap_options_a11y"
                };
                tr_args(key, &[("spec", &spec)])
            } else {
                spec
            })
        })
        .on_press(move || {
            if can_swap {
                open.update(|v| *v = !*v);
            }
        })
        .nav_focus_in_scope_when(
            10,
            10,
            false,
            move || can_swap,
            move || {
                if can_swap {
                    open.update(|v| *v = !*v);
                }
                true
            },
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .min_w_0()
                .flex_1()
                .child(
                    view()
                        .size(px(20.0))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.0))
                        .bg(crate::ui::paint::CARD)
                        .border_1()
                        .border_color(|| theme().border.opacity(0.65))
                        .text_color(crate::ui::paint::FOREGROUND)
                        .child(icon_of(move || Icon::of_agent(&selection.agent_name()), 13.0)),
                )
                .child(
                    label(move || selection.spec_line(), Type::Step)
                        .font_weight(STRONG)
                        .number_of_lines(2)
                        .flex_1()
                        .min_w_0(),
                ),
        )
        .child(view().flex_row().items_center().gap_1p5().flex_shrink_0().child(quota_badge).child(can_swap.then(
            || {
                view()
                    .text_color(crate::ui::paint::MUTED_FG)
                    .child(icon_of(move || if open.get() { Icon::ChevronDown } else { Icon::ChevronRight }, 13.0))
            },
        )));

    let caption = dynamic(move || match selection.caption() {
        Some((text, attention)) => label(move || text.clone(), Type::Micro)
            .text_pretty()
            .text_color(move || if attention { tokens::ink(Ink::AttentionText) } else { theme().muted_foreground })
            .into_element(),
        None => view().into_element(),
    });

    let prompt_box = (!prompt.is_empty()).then(|| {
        let prompt = stored(prompt);
        view()
            .rounded(crate::ui::paint::CORNER_SM)
            .bg(|| theme().muted.opacity(0.36))
            .border_1()
            .border_color(|| theme().border.opacity(0.68))
            .px_3()
            .py_2()
            .child(brief_text(move || prompt.get(), Type::Step))
    });

    let has_details = !details.is_empty();
    view()
        .gap_2()
        .child(spec_strip)
        .child(caption)
        .child(when(move || open.get() && can_swap, move || picker_panel(selection)))
        .child(prompt_box)
        .child(has_details.then(|| super::request_details(details)))
}
