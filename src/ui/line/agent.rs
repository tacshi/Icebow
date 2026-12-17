use std::rc::Rc;

use icebow_proto::AgentQuota;
use nsh_base::{ButtonElement, MenuButtonItem, PopoverEvent, input, popover, theme};
use nsh_core::prelude::*;

use super::menu::tick;
use crate::{
    keybindings::{NavZone, focus_scope},
    ui::{
        button::{NavFocusable, focus_ring, hint_on, hint_with_detail, system_menu},
        chip::{agent_chip, agent_spoken, unpraised},
        icons::{Icon, icon, icon_of},
        motion,
        settings::choices::Pick,
        text::{STRONG, Type, label},
        tokens::{self, Corner, Ink},
        widgets::quota::quota_glance,
    },
};

const RAIL_W: f32 = 48.0;
const MODELS_W: f32 = 296.0;
const MODELS_SOLO_W: f32 = 340.0;
const REASONING_W: f32 = 192.0;
const HEADER_H: f32 = 38.0;
const MODELS_MAX_H: f32 = 264.0;
const INLINE_MAX_CHOICES: usize = 4;
const INLINE_MAX_CHARS: usize = 36;
/// How wide a setting's name grows, beside its choices in the footer, before it truncates.
const CAPTION_MAX_W: f32 = 132.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taker {
    pub key: SharedString,
    pub name: SharedString,
    pub chosen: bool,
    pub quota: Option<AgentQuota>,
    pub quota_note: SharedString,
    pub model_option: SharedString,
    pub models: Vec<Pick>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choosable {
    pub key: SharedString,
    pub name: SharedString,
    pub category: SharedString,
    pub says: SharedString,
    pub own: bool,
    pub default_value: SharedString,
    pub choices: Vec<Pick>,
    pub chosen: SharedString,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OptionKind {
    Model,
    Reasoning,
    Mode,
    Extra,
}

pub(crate) fn classify(option: &Choosable) -> OptionKind {
    let cat = option.category.to_lowercase();
    let id = option.key.to_lowercase();
    let name = option.name.to_lowercase();
    if cat == "model" || id == "model" || name == "model" {
        return OptionKind::Model;
    }
    if cat == "thought_level"
        || cat == "reasoning"
        || cat == "effort"
        || id.contains("thought")
        || id.contains("reason")
        || id.contains("effort")
        || id.contains("think")
        || name.contains("reason")
        || name.contains("thought")
        || name.contains("effort")
        || name.contains("think")
    {
        return OptionKind::Reasoning;
    }
    if cat == "mode"
        || id == "mode"
        || id.contains("permission")
        || id.contains("approval")
        || name == "mode"
        || name.contains("permission")
        || name.contains("approval")
    {
        return OptionKind::Mode;
    }
    OptionKind::Extra
}

pub struct AgentMenu<Takers, Take, Title, All, Open, Choose, PickModel, Pinned, Pin> {
    pub takers: Takers,
    pub on_take: Take,
    pub title: Title,
    pub options: All,
    pub on_open: Open,
    pub on_choose: Choose,
    pub on_pick_model: PickModel,
    pub pinned: Pinned,
    pub on_pin: Pin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelEntry {
    id: SharedString,
    agent_key: SharedString,
    agent_name: SharedString,
    option_key: SharedString,
    model_key: SharedString,
    name: SharedString,
    about: SharedString,
    active: bool,
    is_default: bool,
    pinned: bool,
    show_provider: bool,
}

fn model_of(options: &[Choosable]) -> Option<&Choosable> {
    options.iter().find(|option| classify(option) == OptionKind::Model)
}

fn reasoning_of(options: &[Choosable]) -> Option<&Choosable> {
    options.iter().find(|option| classify(option) == OptionKind::Reasoning)
}

fn mode_of(options: &[Choosable]) -> Option<&Choosable> {
    options.iter().find(|option| classify(option) == OptionKind::Mode)
}

fn extras_of(options: &[Choosable]) -> Vec<Choosable> {
    options.iter().filter(|option| classify(option) == OptionKind::Extra).cloned().collect()
}

fn fits_inline(choices: &[Pick]) -> bool {
    let chars: usize = choices.iter().map(|c| c.name.chars().count()).sum();
    choices.len() <= INLINE_MAX_CHOICES && chars <= INLINE_MAX_CHARS
}

fn card_width(compact: bool, has_rail: bool, has_reasoning: bool) -> f32 {
    if compact {
        return tokens::floating(360.0);
    }
    let rail = if has_rail { RAIL_W } else { 0.0 };
    let body = if has_reasoning {
        MODELS_W + REASONING_W
    } else if has_rail {
        MODELS_W + 32.0
    } else {
        MODELS_SOLO_W
    };
    tokens::floating(rail + body)
}

fn matches_query(query: &str, agent_name: &str, choice: &Pick) -> bool {
    let hay = format!("{} {} {} {}", agent_name, choice.name, choice.about, choice.key).to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| hay.contains(word))
}

fn visible_models(
    takers: &[Taker],
    options: &[Choosable],
    pinned: &[(SharedString, SharedString)],
    query: &str,
    starred_only: bool,
    current_agent_name: &str,
) -> Vec<ModelEntry> {
    let active_taker = takers.iter().find(|t| t.chosen);
    let active_agent_key = active_taker.map(|t| t.key.clone()).unwrap_or_default();
    let active_agent_name =
        active_taker.map(|t| t.name.clone()).unwrap_or_else(|| SharedString::from(current_agent_name.to_owned()));
    let active_model_opt = model_of(options);
    let active_model_key = active_model_opt.map(|o| o.chosen.as_str()).unwrap_or("");
    let active_model_default = active_model_opt.map(|o| o.default_value.as_str()).unwrap_or("");
    let active_model_opt_key = active_model_opt.map(|o| o.key.clone()).unwrap_or_else(|| SharedString::from("model"));
    let is_pinned = |agent_key: &str, model_key: &str| {
        !agent_key.is_empty() && pinned.iter().any(|(a, m)| a.as_str() == agent_key && m.as_str() == model_key)
    };
    let trimmed = query.trim();

    if !trimmed.is_empty() {
        let mut out = Vec::new();
        let multi = takers.len() > 1;
        if !takers.is_empty() {
            for taker in takers {
                let choices: &[Pick] = if taker.chosen {
                    active_model_opt.map(|o| o.choices.as_slice()).unwrap_or(&taker.models)
                } else {
                    &taker.models
                };
                let opt_key = if taker.chosen {
                    active_model_opt_key.clone()
                } else if !taker.model_option.is_empty() {
                    taker.model_option.clone()
                } else {
                    SharedString::from("model")
                };
                for choice in choices {
                    if !matches_query(trimmed, &taker.name, choice) {
                        continue;
                    }
                    let active = taker.chosen && choice.key.as_str() == active_model_key;
                    let is_default =
                        taker.chosen && !active_model_default.is_empty() && choice.key.as_str() == active_model_default;
                    out.push(ModelEntry {
                        id: format!("{}{PART}{}", taker.key, choice.key).into(),
                        agent_key: taker.key.clone(),
                        agent_name: taker.name.clone(),
                        option_key: opt_key.clone(),
                        model_key: choice.key.clone(),
                        name: choice.name.clone(),
                        about: choice.about.clone(),
                        active,
                        is_default,
                        pinned: is_pinned(&taker.key, &choice.key),
                        show_provider: multi,
                    });
                }
            }
        } else if let Some(model_opt) = active_model_opt {
            for choice in &model_opt.choices {
                if !matches_query(trimmed, &active_agent_name, choice) {
                    continue;
                }
                out.push(ModelEntry {
                    id: format!("{}{PART}{}", active_agent_key, choice.key).into(),
                    agent_key: active_agent_key.clone(),
                    agent_name: active_agent_name.clone(),
                    option_key: model_opt.key.clone(),
                    model_key: choice.key.clone(),
                    name: choice.name.clone(),
                    about: choice.about.clone(),
                    active: choice.key == model_opt.chosen,
                    is_default: !model_opt.default_value.is_empty() && choice.key == model_opt.default_value,
                    pinned: is_pinned(&active_agent_key, &choice.key),
                    show_provider: false,
                });
            }
        }
        return out;
    }

    if starred_only {
        let mut out = Vec::new();
        let multi = takers.len() > 1;
        for (pin_agent, pin_model) in pinned {
            if let Some(taker) = takers.iter().find(|t| t.key == *pin_agent) {
                let choices: &[Pick] = if taker.chosen {
                    active_model_opt.map(|o| o.choices.as_slice()).unwrap_or(&taker.models)
                } else {
                    &taker.models
                };
                let opt_key = if taker.chosen {
                    active_model_opt_key.clone()
                } else if !taker.model_option.is_empty() {
                    taker.model_option.clone()
                } else {
                    SharedString::from("model")
                };
                if let Some(choice) = choices.iter().find(|c| c.key == *pin_model) {
                    let active = taker.chosen && choice.key.as_str() == active_model_key;
                    let is_default =
                        taker.chosen && !active_model_default.is_empty() && choice.key.as_str() == active_model_default;
                    out.push(ModelEntry {
                        id: format!("{}{PART}{}", taker.key, choice.key).into(),
                        agent_key: taker.key.clone(),
                        agent_name: taker.name.clone(),
                        option_key: opt_key,
                        model_key: choice.key.clone(),
                        name: choice.name.clone(),
                        about: choice.about.clone(),
                        active,
                        is_default,
                        pinned: true,
                        show_provider: multi,
                    });
                }
            }
        }
        return out;
    }

    let Some(model_opt) = active_model_opt else { return Vec::new() };
    model_opt
        .choices
        .iter()
        .map(|choice| ModelEntry {
            id: format!("{}{PART}{}", active_agent_key, choice.key).into(),
            agent_key: active_agent_key.clone(),
            agent_name: active_agent_name.clone(),
            option_key: model_opt.key.clone(),
            model_key: choice.key.clone(),
            name: choice.name.clone(),
            about: choice.about.clone(),
            active: choice.key == model_opt.chosen,
            is_default: !model_opt.default_value.is_empty() && choice.key == model_opt.default_value,
            pinned: is_pinned(&active_agent_key, &choice.key),
            show_provider: false,
        })
        .collect()
}

fn total_searchable_models(takers: &[Taker], options: &[Choosable]) -> usize {
    let active_count = model_of(options).map_or(0, |o| o.choices.len());
    if takers.is_empty() {
        return active_count;
    }
    takers
        .iter()
        .map(|taker| if taker.chosen { active_count.max(taker.models.len()) } else { taker.models.len() })
        .sum()
}

fn model_row_tip_detail(entry: &ModelEntry) -> SharedString {
    match (entry.show_provider && !entry.agent_name.is_empty(), !entry.about.is_empty()) {
        (true, true) => format!("{} \u{00b7} {}", entry.agent_name, entry.about).into(),
        (true, false) => entry.agent_name.clone(),
        (false, true) => entry.about.clone(),
        (false, false) => SharedString::default(),
    }
}

fn rail_tile(
    selected: impl Fn() -> bool + Copy + 'static,
    spoken: impl Fn() -> SharedString + Copy + 'static,
    tip_text: impl Fn() -> SharedString + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let scale = motion::press_scale(true);
    let on_press = Rc::new(on_press);
    let on_press_remote = Rc::clone(&on_press);
    nsh_base::button()
        .relative()
        .size(px(34.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| tokens::corner(Corner::Small))
        .border_1()
        .border_color(|| theme().border.opacity(0.0))
        .text_color(|| theme().muted_foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().card.opacity(0.65)).text_color(|| theme().foreground))
        .active(move |s| s.scale(scale))
        .focus_visible(focus_ring)
        .selected(selected)
        .style_when(selected, |s| {
            s.bg(|| theme().card).border_color(|| theme().border).text_color(|| theme().foreground).shadow_xs()
        })
        .accessibility_label(move || Some(spoken()))
        .child(hint_on(tip_text, Placement::Left))
        .on_press(move || on_press())
        .nav_focus_scoped(NavZone::Session, 1, 0, false, move || {
            on_press_remote();
            true
        })
}

fn segment_button(
    name: SharedString,
    chosen: impl Fn() -> bool + Clone + 'static,
    spoken: impl Fn() -> SharedString + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let chosen_style = chosen.clone();
    let chosen_weight = chosen.clone();
    let on_press = Rc::new(on_press);
    let on_press_remote = Rc::clone(&on_press);
    nsh_base::button()
        .h(px(24.0))
        .px_2()
        .flex_row()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .border_1()
        .border_color(|| theme().border.opacity(0.0))
        .text_color(|| theme().muted_foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.text_color(|| theme().foreground))
        .active(|s| s.bg(|| theme().muted))
        .focus_visible(focus_ring)
        .selected(chosen)
        .style_when(chosen_style, |s| {
            s.bg(|| tokens::ink(Ink::SegmentActive))
                .border_color(|| theme().border)
                .text_color(|| theme().foreground)
                .shadow_xs()
        })
        .accessibility_label(move || Some(spoken()))
        .on_press(move || on_press())
        .nav_focus_scoped(NavZone::Session, 4, 0, false, move || {
            on_press_remote();
            true
        })
        .child(label(name, Type::Micro).number_of_lines(1).style_with(move |s| {
            if chosen_weight() { s.font_weight(STRONG) } else { s.font_weight(FontWeight::NORMAL) }
        }))
}

impl<Takers, Take, Title, All, Open, Choose, PickModel, Pinned, Pin>
    AgentMenu<Takers, Take, Title, All, Open, Choose, PickModel, Pinned, Pin>
where
    Takers: Fn() -> Vec<Taker> + Copy + 'static,
    Take: Fn(&SharedString) + Copy + 'static,
    Title: Fn() -> SharedString + Copy + 'static,
    All: Fn() -> Vec<Choosable> + Copy + 'static,
    Open: Fn() + Copy + 'static,
    Choose: Fn(&SharedString, &SharedString) + Copy + 'static,
    PickModel: Fn(&SharedString, &SharedString, &SharedString) + Copy + 'static,
    Pinned: Fn() -> Vec<(SharedString, SharedString)> + Copy + 'static,
    Pin: Fn(&SharedString, &SharedString) + Copy + 'static,
{
    pub fn build(self, agent: impl Fn() -> SharedString + Copy + 'static) -> AnyElement {
        let Self { takers, on_take, title, options: all, on_open, on_choose, on_pick_model, pinned, on_pin } = self;
        let model = move || model_of(&all()).map(|option| option.says.clone()).unwrap_or_default();
        let effort = move || reasoning_of(&all()).map(|option| option.says.clone()).unwrap_or_default();
        let listed = signal(false);
        let expanded_footer = signal(None::<SharedString>);
        let chip = agent_chip(agent, model, effort, move || listed.get());
        if !is_desktop() {
            untracked(on_open);
            let items = move || agent_items(&takers(), &title(), &all());
            let select = move |id: &str| match picked(id) {
                Some(Picked::Agent(key)) => on_take(&key),
                Some(Picked::Choice(option, value)) => on_choose(&option, &value),
                None => {}
            };
            return system_menu(agent_spoken(agent, model, effort), items, select, chip)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .into_element();
        }

        let content = move || {
            let query = signal(String::new());
            let initial_takers = takers();
            let has_saves = initial_takers.len() > 1
                && !visible_models(&initial_takers, &all(), &pinned(), "", true, &agent()).is_empty();
            let starred = signal(has_saves);
            let highlighted = signal(0_usize);
            expanded_footer.set(None);
            let search_ref = element_ref();

            let compact = move || tokens::compact();
            let several = move || takers().len() > 1;
            let has_reasoning = move || reasoning_of(&all()).is_some();
            let can_search = move || total_searchable_models(&takers(), &all()) >= 3 || several();

            let entries =
                computed(move || visible_models(&takers(), &all(), &pinned(), &query.get(), starred.get(), &agent()));

            effect(move || {
                let len = entries.with(Vec::len);
                if len == 0 {
                    highlighted.set(0);
                } else if highlighted.get_untracked() >= len {
                    highlighted.set(len - 1);
                }
            });

            let activate_entry = move |entry: &ModelEntry| {
                let active_agent = takers().into_iter().find(|t| t.chosen).map(|t| t.key);
                if !entry.agent_key.is_empty() && active_agent.as_ref() != Some(&entry.agent_key) {
                    on_pick_model(&entry.agent_key, &entry.option_key, &entry.model_key);
                } else {
                    on_choose(&entry.option_key, &entry.model_key);
                }
            };

            // Left provider rail (wide desktop, >1 agent)
            let provider_rail = move || {
                let star_selected = move || starred.get() && query.with(|q| q.trim().is_empty());
                let star_btn = rail_tile(
                    star_selected,
                    || SharedString::from("Pinned models"),
                    || SharedString::from("Pinned models"),
                    move || {
                        query.set(String::new());
                        starred.update(|on| *on = !*on);
                    },
                )
                .child(icon_of(move || if star_selected() { Icon::StarFilled } else { Icon::Star }, 16.0));

                let taker_btn = move |taker: ReadSignal<Taker>, _| {
                    let key = taker.with_untracked(|t| t.key.clone());
                    let logo = taker.with_untracked(|t| Icon::of_agent(&t.name));
                    let is_selected =
                        move || !starred.get() && query.with(|q| q.trim().is_empty()) && taker.with(|t| t.chosen);
                    let spoken = move || {
                        let (name, note, chosen) = taker.with(|t| (t.name.clone(), t.quota_note.clone(), t.chosen));
                        let mut parts = vec![name.to_string()];
                        if !note.is_empty() {
                            parts.push(note.to_string());
                        }
                        if chosen {
                            parts.push("chosen".to_owned());
                        }
                        SharedString::from(parts.join(", "))
                    };
                    let tip_label = move || {
                        let (name, note) = taker.with(|t| (t.name.clone(), t.quota_note.clone()));
                        if note.is_empty() { name } else { format!("{name} \u{00b7} {note}").into() }
                    };
                    rail_tile(is_selected, spoken, tip_label, move || {
                        starred.set(false);
                        query.set(String::new());
                        expanded_footer.set(None);
                        on_take(&key);
                    })
                    .child(icon(logo, 18.0))
                };

                view()
                    .w(px(RAIL_W))
                    .flex_shrink_0()
                    .items_center()
                    .p_1p5()
                    .gap_1()
                    .bg(|| theme().muted.opacity(0.45))
                    .border_r(px(1.0))
                    .border_color(|| theme().border)
                    .child(star_btn)
                    .child(view().w_6().h(px(1.0)).my_0p5().bg(|| theme().border))
                    .child(each(takers, |t: &Taker| t.key.clone(), taker_btn))
            };

            // Compact top provider strip (narrow window, >1 agent)
            let compact_providers = move || {
                let star_selected = move || starred.get() && query.with(|q| q.trim().is_empty());
                let star_pill = nsh_base::button()
                    .h(px(28.0))
                    .px_2()
                    .flex_row()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .rounded(|| tokens::corner(Corner::Small))
                    .border_1()
                    .border_color(|| theme().border.opacity(0.0))
                    .text_color(|| theme().muted_foreground)
                    .transition_all()
                    .duration(motion::INSTANT)
                    .ease_out()
                    .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
                    .focus_visible(focus_ring)
                    .selected(star_selected)
                    .style_when(star_selected, |s| {
                        s.bg(|| theme().card).border_color(|| theme().border).text_color(|| theme().foreground)
                    })
                    .accessibility_label("Pinned models")
                    .on_press(move || {
                        query.set(String::new());
                        starred.update(|on| *on = !*on);
                    })
                    .nav_focus_scoped(NavZone::Session, 0, 10, false, move || {
                        query.set(String::new());
                        starred.update(|on| *on = !*on);
                        true
                    })
                    .child(icon_of(move || if star_selected() { Icon::StarFilled } else { Icon::Star }, 13.0));

                let pill = move |taker: ReadSignal<Taker>, _| {
                    let key = taker.with_untracked(|t| t.key.clone());
                    let key_remote = key.clone();
                    let logo = taker.with_untracked(|t| Icon::of_agent(&t.name));
                    let is_selected = move || !starred.get() && taker.with(|t| t.chosen);
                    let spoken = move || {
                        let (name, chosen) = taker.with(|t| (t.name.clone(), t.chosen));
                        SharedString::from(if chosen { format!("{name}, chosen") } else { name.to_string() })
                    };
                    nsh_base::button()
                        .h(px(28.0))
                        .px_2()
                        .flex_row()
                        .flex_shrink_0()
                        .items_center()
                        .gap_1p5()
                        .rounded(|| tokens::corner(Corner::Small))
                        .border_1()
                        .border_color(|| theme().border.opacity(0.0))
                        .text_color(|| theme().muted_foreground)
                        .transition_all()
                        .duration(motion::INSTANT)
                        .ease_out()
                        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
                        .focus_visible(focus_ring)
                        .selected(is_selected)
                        .style_when(is_selected, |s| {
                            s.bg(|| theme().card).border_color(|| theme().border).text_color(|| theme().foreground)
                        })
                        .accessibility_label(move || Some(spoken()))
                        .on_press(move || {
                            starred.set(false);
                            query.set(String::new());
                            expanded_footer.set(None);
                            on_take(&key);
                        })
                        .nav_focus_scoped(NavZone::Session, 0, 20, false, move || {
                            starred.set(false);
                            query.set(String::new());
                            expanded_footer.set(None);
                            on_take(&key_remote);
                            true
                        })
                        .child(icon(logo, 14.0))
                        .child(label(move || taker.with(|t| t.name.clone()), Type::Meta).number_of_lines(1))
                };

                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1p5()
                    .bg(|| theme().muted.opacity(0.45))
                    .border_b(px(1.0))
                    .border_color(|| theme().border)
                    .child(star_pill)
                    .child(each(takers, |t: &Taker| t.key.clone(), pill))
            };

            // Header band: always HEADER_H (38pt) so the horizontal hairline runs straight
            // across to the Reasoning column when present.
            let top_bar = dynamic(move || {
                let searchable = can_search();
                untracked(move || {
                    if searchable {
                        let clear = when(
                            move || !query.with(String::is_empty),
                            move || {
                                nsh_base::button()
                                    .size(px(22.0))
                                    .flex_shrink_0()
                                    .items_center()
                                    .justify_center()
                                    .rounded(|| tokens::corner(Corner::Small))
                                    .text_color(|| theme().muted_foreground)
                                    .transition_all()
                                    .duration(motion::INSTANT)
                                    .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
                                    .focus_visible(focus_ring)
                                    .accessibility_label("Clear search")
                                    .on_press(move || {
                                        query.set(String::new());
                                        search_ref.focus();
                                    })
                                    .nav_focus_scoped(NavZone::Session, 0, 50, false, move || {
                                        query.set(String::new());
                                        search_ref.focus();
                                        true
                                    })
                                    .child(icon(Icon::Close, 12.0))
                            },
                        );
                        let field = input()
                            .element_ref(&search_ref)
                            .test_id("model-search")
                            .value(move || query.get())
                            .on_change(move |text: &str| {
                                query.set(text.to_owned());
                                highlighted.set(0);
                            })
                            .on_key_press(move |key: &str| match key {
                                "ArrowDown" => {
                                    let len = entries.with_untracked(Vec::len);
                                    if len > 0 {
                                        highlighted.update(|i| *i = (*i + 1).min(len - 1));
                                    }
                                }
                                "ArrowUp" => {
                                    highlighted.update(|i| *i = i.saturating_sub(1));
                                }
                                "Enter" => {
                                    let at = highlighted.get_untracked();
                                    if let Some(entry) = entries.with_untracked(|list| list.get(at).cloned()) {
                                        activate_entry(&entry);
                                    }
                                }
                                _ => {}
                            })
                            .placeholder("Search models\u{2026}")
                            .placeholder_color(|| color(theme().muted_foreground))
                            .caret_color(|| color(theme().ring))
                            .label("Search models")
                            .auto_correct(false)
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .text_size(px(13.0));
                        view()
                            .h(px(HEADER_H))
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .border_b(px(1.0))
                            .border_color(|| theme().border)
                            .child(
                                view()
                                    .flex_shrink_0()
                                    .text_color(|| theme().muted_foreground)
                                    .child(icon(Icon::Search, 14.0)),
                            )
                            .child(field)
                            .child(clear)
                            .into_element()
                    } else {
                        let active_quota = dynamic(move || {
                            let quota = takers().into_iter().find(|t| t.chosen).and_then(|t| t.quota);
                            untracked(move || quota.as_ref().map(quota_glance))
                        });
                        view()
                            .h(px(HEADER_H))
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .border_b(px(1.0))
                            .border_color(|| theme().border)
                            .child(
                                label(agent, Type::Meta)
                                    .font_weight(STRONG)
                                    .number_of_lines(1)
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0))
                                    .text_color(|| theme().foreground),
                            )
                            .child(active_quota)
                            .child(view().flex_1())
                            .child(
                                label(title, Type::Micro)
                                    .number_of_lines(1)
                                    .flex_shrink_0()
                                    .text_color(|| theme().muted_foreground),
                            )
                            .into_element()
                    }
                })
            });

            // Context eyebrow below search bar (only when search bar occupies the top bar)
            let context_bar = when(can_search, move || {
                let heading_text = move || {
                    if !query.with(|q| q.trim().is_empty()) {
                        let count = entries.with(Vec::len);
                        return SharedString::from(match count {
                            0 => "No matches".to_owned(),
                            1 => "1 model".to_owned(),
                            n => format!("{n} models"),
                        });
                    }
                    if starred.get() {
                        return SharedString::from("Pinned");
                    }
                    agent()
                };
                let active_quota = dynamic(move || {
                    let show = !starred.get() && query.with(|q| q.trim().is_empty());
                    let quota = show.then(|| takers().into_iter().find(|t| t.chosen).and_then(|t| t.quota)).flatten();
                    untracked(move || quota.as_ref().map(quota_glance))
                });
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .child(
                        label(heading_text, Type::Meta)
                            .font_weight(STRONG)
                            .number_of_lines(1)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .text_color(|| theme().foreground),
                    )
                    .child(active_quota)
                    .child(view().flex_1())
                    .child(
                        label(title, Type::Micro)
                            .number_of_lines(1)
                            .flex_shrink_0()
                            .text_color(|| theme().muted_foreground),
                    )
            });

            // Model row renderer
            let model_row = move |entry: ReadSignal<ModelEntry>, index: ReadSignal<usize>| {
                let active = move || entry.with(|e| e.active);
                let is_highlighted = move || !query.with(|q| q.trim().is_empty()) && highlighted.get() == index.get();
                let can_pin = move || entry.with(|e| !e.agent_key.is_empty());
                let is_pinned = move || entry.with(|e| e.pinned);
                let show_provider = move || entry.with(|e| e.show_provider);
                let has_about = move || entry.with(|e| !e.about.is_empty());
                let show_default = move || entry.with(|e| e.is_default && !e.active);

                let provider_slot = when(show_provider, move || {
                    view()
                        .size(px(16.0))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .text_color(|| theme().muted_foreground)
                        .child(icon_of(move || Icon::of_agent(&entry.with(|e| e.agent_name.clone())), 14.0))
                });

                let title_line = view()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .min_w(px(0.0))
                    .child(
                        label(move || entry.with(|e| e.name.clone()), Type::Step)
                            .number_of_lines(1)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .style_with(move |s| {
                                if active() {
                                    s.font_weight(STRONG).text_color(|| theme().foreground)
                                } else {
                                    s.font_weight(FontWeight::MEDIUM).text_color(|| theme().foreground)
                                }
                            }),
                    )
                    .child(when(show_default, || {
                        label("Default", Type::Micro).flex_shrink_0().text_color(|| theme().muted_foreground)
                    }));

                let words =
                    view().flex_1().min_w(px(0.0)).gap_0p5().child(title_line).child(when(has_about, move || {
                        label(move || entry.with(|e| e.about.clone()), Type::Micro)
                            .number_of_lines(1)
                            .text_color(|| theme().muted_foreground)
                    }));

                let select_spoken = move || {
                    entry.with(|e| {
                        let mut parts = vec![e.name.to_string()];
                        if e.show_provider {
                            parts.push(e.agent_name.to_string());
                        }
                        if e.active {
                            parts.push("chosen".to_owned());
                        }
                        Some(SharedString::from(parts.join(", ")))
                    })
                };

                let tip_title = move || entry.with(|e| e.name.clone());
                let tip_detail = move || entry.with(model_row_tip_detail);

                let select_btn = nsh_base::button()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .pl_1p5()
                    .pr_1()
                    .py_1p5()
                    .rounded(|| tokens::corner(Corner::Small))
                    .transition_all()
                    .duration(motion::INSTANT)
                    .ease_out()
                    .active(|s| s.bg(|| theme().border.opacity(0.45)))
                    .focus_visible(focus_ring)
                    .selected(active)
                    .accessibility_label(select_spoken)
                    .child(hint_with_detail(tip_title, tip_detail, Placement::Top, Some("model-row-tooltip")))
                    .on_press(move || {
                        let current = entry.get_untracked();
                        activate_entry(&current);
                    })
                    .nav_focus_scoped(
                        NavZone::Session,
                        2,
                        index.get_untracked().min(u16::MAX as usize) as u16,
                        entry.with_untracked(|e| e.active),
                        move || {
                            let current = entry.get_untracked();
                            activate_entry(&current);
                            true
                        },
                    )
                    .child(provider_slot)
                    .child(words);

                let pin_btn = when(can_pin, move || {
                    let scale = motion::press_scale(true);
                    let do_pin = move || {
                        let (a, m) = entry.with_untracked(|e| (e.agent_key.clone(), e.model_key.clone()));
                        on_pin(&a, &m);
                    };
                    nsh_base::button()
                        .size(px(24.0))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .rounded(|| tokens::corner(Corner::Small))
                        .transition_all()
                        .duration(motion::INSTANT)
                        .ease_out()
                        .style_with(move |s| {
                            if is_pinned() {
                                s.text_color(|| tokens::ink(Ink::AttentionText))
                            } else {
                                s.text_color(|| theme().muted_foreground.opacity(0.38))
                            }
                        })
                        .hover(|s| s.bg(|| theme().border.opacity(0.4)).text_color(|| theme().foreground))
                        .active(move |s| s.scale(scale))
                        .focus_visible(focus_ring)
                        .accessibility_label(move || {
                            entry.with(|e| {
                                let verb = if e.pinned { "Unpin" } else { "Pin" };
                                Some(SharedString::from(format!("{verb} {}", e.name)))
                            })
                        })
                        .child(hint_on(
                            move || SharedString::from(if is_pinned() { "Unpin model" } else { "Pin model" }),
                            Placement::Top,
                        ))
                        .on_press(do_pin)
                        .nav_focus_scoped(NavZone::Session, 2, 500, false, move || {
                            do_pin();
                            true
                        })
                        .child(icon_of(move || if is_pinned() { Icon::StarFilled } else { Icon::Star }, 12.5))
                });

                let check_lane = view()
                    .w(px(22.0))
                    .pr_1p5()
                    .flex_shrink_0()
                    .items_end()
                    .justify_center()
                    .pointer_events(PointerEvents::None)
                    .child(tick(15.0, active));

                view()
                    .flex_row()
                    .items_center()
                    .rounded(|| tokens::corner(Corner::Small))
                    .transition_all()
                    .duration(motion::INSTANT)
                    .ease_out()
                    .hover(|s| s.bg(|| theme().muted.opacity(0.65)))
                    .style_when(is_highlighted, |s| s.bg(|| theme().muted.opacity(0.85)))
                    .style_when(active, |s| s.bg(|| tokens::ink(Ink::Selection)))
                    .child(select_btn)
                    .child(pin_btn)
                    .child(check_lane)
            };

            let empty_models = when(
                move || entries.with(Vec::is_empty),
                move || {
                    let message = move || {
                        if !query.with(|q| q.trim().is_empty()) {
                            SharedString::from("No matching models.")
                        } else if starred.get() {
                            SharedString::from("Star a model to keep it here across providers.")
                        } else {
                            SharedString::from("This agent hasn\u{2019}t listed any models yet.")
                        }
                    };
                    view()
                        .items_center()
                        .justify_center()
                        .px_4()
                        .py_6()
                        .gap_1p5()
                        .child(when(
                            move || starred.get() && query.with(|q| q.trim().is_empty()),
                            || {
                                view()
                                    .text_color(|| theme().muted_foreground.opacity(0.5))
                                    .child(icon(Icon::Star, 18.0))
                            },
                        ))
                        .child(label(message, Type::Meta).text_pretty().text_color(|| theme().muted_foreground))
                },
            );

            let model_list = scroll().max_h(px(MODELS_MAX_H)).label("Models").child(
                view()
                    .px_1p5()
                    .pt_1p5()
                    .pb_1p5()
                    .gap_0p5()
                    .child(each(move || entries.get(), |e: &ModelEntry| e.id.clone(), model_row))
                    .child(empty_models),
            );

            let model_pane = view().flex_1().min_w(px(0.0)).child(top_bar).child(context_bar).child(model_list);

            // Right companion column (wide) or inline section (compact) for Reasoning / Effort
            let reasoning_wide = when(
                move || !compact() && has_reasoning(),
                move || {
                    let opt = move || reasoning_of(&all()).cloned();
                    let header_name = move || opt().map(|o| o.name).unwrap_or_else(|| SharedString::from("Reasoning"));
                    let model_short = move || {
                        let current = model();
                        if current.is_empty() {
                            SharedString::default()
                        } else {
                            SharedString::from(unpraised(&current).to_owned())
                        }
                    };
                    let choices = move || opt().map(|o| o.choices).unwrap_or_default();
                    let choice_row = move |one: ReadSignal<Pick>, idx: ReadSignal<usize>| {
                        let value = stored(one.with_untracked(|p| p.key.clone()));
                        let is_chosen = move || opt().is_some_and(|o| o.chosen == value.get());
                        let is_default = move || {
                            opt().is_some_and(|o| !o.default_value.is_empty() && o.default_value == value.get())
                        };
                        let name = move || one.with(|p| p.name.clone());
                        let spoken = move || {
                            let n = name();
                            Some(SharedString::from(if is_chosen() { format!("{n}, chosen") } else { n.to_string() }))
                        };
                        let pick_choice = move || {
                            if let Some(option) = opt() {
                                on_choose(&option.key, &value.get());
                            }
                        };
                        nsh_base::button()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .px_1p5()
                            .py_1p5()
                            .rounded(|| tokens::corner(Corner::Small))
                            .transition_all()
                            .duration(motion::INSTANT)
                            .ease_out()
                            .hover(|s| s.bg(|| theme().muted.opacity(0.65)))
                            .active(|s| s.bg(|| theme().border.opacity(0.45)))
                            .focus_visible(focus_ring)
                            .selected(is_chosen)
                            .style_when(is_chosen, |s| s.bg(|| tokens::ink(Ink::Selection)))
                            .accessibility_label(spoken)
                            .on_press(pick_choice)
                            .nav_focus_scoped(
                                NavZone::Session,
                                3,
                                idx.get_untracked().min(u16::MAX as usize) as u16,
                                false,
                                move || {
                                    pick_choice();
                                    true
                                },
                            )
                            .child(label(name, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1).style_with(
                                move |s| {
                                    if is_chosen() {
                                        s.font_weight(STRONG).text_color(|| theme().foreground)
                                    } else {
                                        s.font_weight(FontWeight::NORMAL).text_color(|| theme().foreground)
                                    }
                                },
                            ))
                            .child(when(
                                move || is_default() && !is_chosen(),
                                || {
                                    label("Default", Type::Micro)
                                        .flex_shrink_0()
                                        .text_color(|| theme().muted_foreground)
                                },
                            ))
                            .child(tick(15.0, is_chosen))
                    };

                    let header = view()
                        .h(px(HEADER_H))
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_3()
                        .border_b(px(1.0))
                        .border_color(|| theme().border)
                        .child(
                            label(header_name, Type::Meta)
                                .font_weight(STRONG)
                                .flex_shrink_0()
                                .text_color(|| theme().muted_foreground),
                        )
                        .child(when(
                            move || !model_short().is_empty(),
                            move || {
                                view()
                                    .flex_row()
                                    .items_center()
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0))
                                    .test_id("reasoning-model-label")
                                    .child(
                                        label(model_short, Type::Micro)
                                            .number_of_lines(1)
                                            .flex_shrink(1.0)
                                            .min_w(px(0.0))
                                            .text_color(|| theme().muted_foreground),
                                    )
                                    .child(hint_with_detail(
                                        model_short,
                                        SharedString::default,
                                        Placement::Top,
                                        Some("reasoning-model-tooltip"),
                                    ))
                            },
                        ));

                    view()
                        .w(px(REASONING_W))
                        .flex_shrink_0()
                        .border_l(px(1.0))
                        .border_color(|| theme().border)
                        .child(header)
                        .child(
                            scroll().max_h(px(MODELS_MAX_H)).label("Reasoning").child(
                                view().p_1p5().gap_0p5().child(each(choices, |p: &Pick| p.key.clone(), choice_row)),
                            ),
                        )
                },
            );

            // Compact reasoning bar (narrow windows)
            let reasoning_compact = when(
                move || compact() && has_reasoning(),
                move || {
                    let opt = move || reasoning_of(&all()).cloned();
                    let header_name = move || opt().map(|o| o.name).unwrap_or_else(|| SharedString::from("Reasoning"));
                    let choices = move || opt().map(|o| o.choices).unwrap_or_default();
                    let pill = move |one: ReadSignal<Pick>, _| {
                        let value = stored(one.with_untracked(|p| p.key.clone()));
                        let name = one.with_untracked(|p| p.name.clone());
                        let is_chosen = move || opt().is_some_and(|o| o.chosen == value.get());
                        let spoken = {
                            let name = name.clone();
                            move || {
                                SharedString::from(if is_chosen() {
                                    format!("{name}, chosen")
                                } else {
                                    name.to_string()
                                })
                            }
                        };
                        segment_button(name, is_chosen, spoken, move || {
                            if let Some(option) = opt() {
                                on_choose(&option.key, &value.get());
                            }
                        })
                    };
                    view()
                        .px_2p5()
                        .py_2()
                        .gap_1p5()
                        .border_t(px(1.0))
                        .border_color(|| theme().border)
                        .child(
                            label(header_name, Type::Micro).font_weight(STRONG).text_color(|| theme().muted_foreground),
                        )
                        .child(
                            view()
                                .flex_row()
                                .flex_wrap()
                                .gap_0p5()
                                .p_0p5()
                                .rounded(|| tokens::corner(Corner::Small))
                                .border_1()
                                .border_color(|| theme().border.opacity(0.45))
                                .bg(|| tokens::ink(Ink::Stage).opacity(0.75))
                                .child(each(choices, |p: &Pick| p.key.clone(), pill)),
                        )
                },
            );

            // Footer bar for Mode + any extra ACP select options (zero stacked popovers!)
            #[derive(Clone, PartialEq, Eq)]
            struct FooterOption {
                is_mode: bool,
                key: SharedString,
                name: SharedString,
                choices: Vec<Pick>,
            }
            let footer_options = computed(move || {
                let options = all();
                let mut out = Vec::new();
                if let Some(m) = mode_of(&options) {
                    out.push(FooterOption {
                        is_mode: true,
                        key: m.key.clone(),
                        name: m.name.clone(),
                        choices: m.choices.clone(),
                    });
                }
                for extra in extras_of(&options) {
                    out.push(FooterOption { is_mode: false, key: extra.key, name: extra.name, choices: extra.choices });
                }
                out
            });
            let has_footer = move || footer_options.with(|items| !items.is_empty());
            let footer = when(has_footer, move || {
                let render_option = move |option: FooterOption| {
                    let FooterOption { is_mode, key: opt_key, name: opt_name, choices } = option;
                    let inline = fits_inline(&choices);
                    // The setting's own name, as its agent gives it, before its choices: "Off | On"
                    // alone says nothing of what it turns off. The mode has its shield instead.
                    let caption = (!is_mode && !opt_name.is_empty()).then(|| {
                        label(opt_name.clone(), Type::Micro)
                            .number_of_lines(1)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .max_w(px(CAPTION_MAX_W))
                            .text_color(|| theme().muted_foreground)
                    });

                    if inline {
                        let pills: Vec<ButtonElement> = choices
                            .into_iter()
                            .map(|choice| {
                                let opt_k = stored(opt_key.clone());
                                let val = stored(choice.key.clone());
                                let label_name = choice.name.clone();
                                let chosen_now =
                                    move || all().into_iter().any(|o| o.key == opt_k.get() && o.chosen == val.get());
                                let spoken = {
                                    let label_name = label_name.clone();
                                    let opt_name = opt_name.clone();
                                    move || {
                                        if chosen_now() {
                                            SharedString::from(format!("{opt_name}: {label_name}"))
                                        } else {
                                            label_name.clone()
                                        }
                                    }
                                };
                                segment_button(label_name, chosen_now, spoken, move || {
                                    on_choose(&opt_k.get(), &val.get())
                                })
                            })
                            .collect();
                        let lead = is_mode.then(|| {
                            view()
                                .flex_shrink_0()
                                .text_color(|| theme().muted_foreground)
                                .child(icon(Icon::Shield, 13.0))
                        });
                        let track = view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_0p5()
                            .p_0p5()
                            .rounded(|| tokens::corner(Corner::Small))
                            .border_1()
                            .border_color(|| theme().border.opacity(0.45))
                            .bg(|| tokens::ink(Ink::Stage).opacity(0.75))
                            .child(pills);
                        return view()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .child(lead)
                            .child(caption)
                            .child(track)
                            .into_element();
                    }

                    // Inline expandable pill when an option has >4 choices or very long labels
                    let toggle_key = stored(opt_key.clone());
                    let is_open = move || expanded_footer.get().as_ref() == Some(&toggle_key.get());
                    let current_says = move || {
                        let key = toggle_key.get();
                        all().into_iter().find(|o| o.key == key).map(|o| o.says).unwrap_or_default()
                    };
                    let spoken = {
                        let opt_name = opt_name.clone();
                        move || Some(SharedString::from(format!("{opt_name}: {}", current_says())))
                    };
                    let toggle_pill = move || {
                        let key = toggle_key.get();
                        motion::glides();
                        expanded_footer.update(|curr| {
                            if curr.as_ref() == Some(&key) {
                                *curr = None;
                            } else {
                                *curr = Some(key);
                            }
                        });
                    };
                    let pill =
                        nsh_base::button()
                            .h(px(28.0))
                            .px_2()
                            .min_w(px(0.0))
                            .flex_shrink(1.0)
                            .max_w(relative(1.0))
                            .overflow_hidden()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .rounded(|| tokens::corner(Corner::Small))
                            .border_1()
                            .border_color(|| theme().border)
                            .bg(|| theme().card)
                            .text_color(|| theme().foreground)
                            .transition_all()
                            .duration(motion::INSTANT)
                            .ease_out()
                            .hover(|s| s.bg(|| theme().muted))
                            .focus_visible(focus_ring)
                            .selected(is_open)
                            .style_when(is_open, |s| s.bg(|| theme().muted))
                            .accessibility_label(spoken)
                            .on_press(toggle_pill)
                            .nav_focus_scoped(NavZone::Session, 4, 100, false, move || {
                                toggle_pill();
                                true
                            })
                            .child(is_mode.then(|| {
                                view()
                                    .flex_shrink_0()
                                    .text_color(|| theme().muted_foreground)
                                    .child(icon(Icon::Shield, 13.0))
                            }))
                            .child(
                                label(current_says, Type::Micro)
                                    .font_weight(STRONG)
                                    .number_of_lines(1)
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0)),
                            )
                            .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon_of(
                                move || if is_open() { Icon::ChevronUp } else { Icon::ChevronDown },
                                12.0,
                            )));
                    view()
                        .flex_row()
                        .min_w(px(0.0))
                        .max_w(relative(1.0))
                        .items_center()
                        .gap_1p5()
                        .child(caption)
                        .child(pill)
                        .into_element()
                };

                let bar = dynamic(move || {
                    let items = footer_options.get();
                    untracked(move || {
                        let controls: Vec<AnyElement> = items.into_iter().map(render_option).collect();
                        view().flex_row().flex_wrap().items_center().gap_x_5().gap_y_2().px_2p5().py_2().child(controls)
                    })
                });

                let expanded_drawer = dynamic(move || {
                    let Some(open_key) = expanded_footer.get() else {
                        return view().into_element();
                    };
                    let Some(option) = all().into_iter().find(|o| o.key == open_key) else {
                        return view().into_element();
                    };
                    untracked(move || {
                        let opt_key = option.key.clone();
                        let rows: Vec<ButtonElement> = option
                            .choices
                            .into_iter()
                            .map(|choice| {
                                let opt_k = opt_key.clone();
                                let val = choice.key.clone();
                                let opt_k_remote = opt_k.clone();
                                let val_remote = val.clone();
                                let is_chosen = choice.key == option.chosen;
                                let name = choice.name.clone();
                                let about = choice.about.clone();
                                let spoken = SharedString::from(if is_chosen {
                                    format!("{name}, chosen")
                                } else {
                                    name.to_string()
                                });
                                nsh_base::button()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .px_2()
                                    .py_1p5()
                                    .rounded(|| tokens::corner(Corner::Small))
                                    .transition_all()
                                    .duration(motion::INSTANT)
                                    .ease_out()
                                    .hover(|s| s.bg(|| theme().muted.opacity(0.65)))
                                    .style_when(move || is_chosen, |s| s.bg(|| tokens::ink(Ink::Selection)))
                                    .focus_visible(focus_ring)
                                    .selected(is_chosen)
                                    .accessibility_label(spoken)
                                    .on_press(move || {
                                        on_choose(&opt_k, &val);
                                        motion::glides();
                                        expanded_footer.set(None);
                                    })
                                    .nav_focus_scoped(NavZone::Session, 5, 100, is_chosen, move || {
                                        on_choose(&opt_k_remote, &val_remote);
                                        motion::glides();
                                        expanded_footer.set(None);
                                        true
                                    })
                                    .child(
                                        view()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .child(label(name, Type::Step).font_weight(if is_chosen {
                                                STRONG
                                            } else {
                                                FontWeight::NORMAL
                                            }))
                                            .child((!about.is_empty()).then(|| {
                                                label(about, Type::Micro)
                                                    .number_of_lines(1)
                                                    .text_color(|| theme().muted_foreground)
                                            })),
                                    )
                                    .child(tick(15.0, move || is_chosen))
                            })
                            .collect();
                        view()
                            .px_1p5()
                            .pb_1p5()
                            .gap_0p5()
                            .border_t(px(1.0))
                            .border_color(|| theme().border)
                            .child(rows)
                            .into_element()
                    })
                });

                view()
                    .bg(|| theme().muted.opacity(0.28))
                    .border_t(px(1.0))
                    .border_color(|| theme().border)
                    .child(bar)
                    .child(expanded_drawer)
            });

            let main_band = view()
                .flex_row()
                .child(when(move || !compact() && several(), provider_rail))
                .child(model_pane)
                .child(reasoning_wide);

            view()
                .style_with(move |s| s.w(px(card_width(compact(), several(), has_reasoning()))))
                .overflow_hidden()
                .rounded(|| tokens::corner(Corner::Large))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .shadow_lg()
                .test_id("agent-picker")
                .child(when(move || compact() && several(), compact_providers))
                .child(main_band)
                .child(reasoning_compact)
                .child(footer)
        };

        motion::animate_popover(
            popover()
                .open(move || Some(listed.get()))
                .on_open_change(move |event: &PopoverEvent| {
                    if let PopoverEvent::OpenChange(open, _) = event {
                        if *open {
                            on_open();
                        }
                        listed.set(*open);
                    }
                })
                .placement(Placement::Top)
                .align(Align::Start)
                .offset(px(8.0))
                .margin(px(tokens::MARGIN))
                .trigger(chip.nav_focus_scoped(crate::keybindings::NavZone::Session, 1, 200, false, move || {
                    let next = !listed.get_untracked();
                    if next {
                        on_open();
                    }
                    listed.set(next);
                    true
                }))
                .child(dynamic(move || {
                    focus_scope(
                        NavZone::Session,
                        move || listed.get(),
                        true,
                        Some(Rc::new(move || {
                            if expanded_footer.get_untracked().is_some() {
                                motion::glides();
                                expanded_footer.set(None);
                            } else {
                                listed.set(false);
                            }
                            true
                        })),
                        move || untracked(content),
                    )
                })),
            Placement::Top,
            Align::Start,
        )
        .into_element()
    }
}

const PART: char = '\u{1f}';

/// The agent's menu as the system shows it (phones and tablets): which agent, if there are
/// several, then a submenu of each of its settings, each one choice.
pub(super) fn agent_items(takers: &[Taker], title: &str, options: &[Choosable]) -> Vec<MenuButtonItem> {
    let mut items = Vec::new();
    if takers.len() > 1 {
        let agent = |taker: &Taker| {
            let item = MenuButtonItem::new(format!("{PART}{}", taker.key), taker.name.clone()).checked(taker.chosen);
            if taker.quota_note.is_empty() { item } else { item.subtitle(taker.quota_note.clone()) }
        };
        let agents = takers.iter().map(agent);
        items.push(MenuButtonItem::section("Which agent", agents).single_selection(true));
    }
    if !options.is_empty() {
        let option = |option: &Choosable| {
            let choice = |choice: &Pick| {
                let id = format!("{}{PART}{}", option.key, choice.key);
                MenuButtonItem::new(id, choice.name.clone()).checked(choice.key == option.chosen)
            };
            MenuButtonItem::submenu(option.name.clone(), option.choices.iter().map(choice))
                .subtitle(option.says.clone())
                .single_selection(true)
        };
        items.push(MenuButtonItem::section(title.to_owned(), options.iter().map(option)));
    }
    items
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Picked {
    Agent(SharedString),
    Choice(SharedString, SharedString),
}

pub(super) fn picked(id: &str) -> Option<Picked> {
    match id.split_once(PART)? {
        ("", agent) => Some(Picked::Agent(agent.to_owned().into())),
        (option, value) => Some(Picked::Choice(option.to_owned().into(), value.to_owned().into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(key: &str, name: &str) -> Pick {
        Pick { key: key.to_owned().into(), name: name.to_owned().into(), about: SharedString::default() }
    }

    fn option(key: &str, name: &str, category: &str, choices: Vec<Pick>, chosen: &str) -> Choosable {
        Choosable {
            key: key.to_owned().into(),
            name: name.to_owned().into(),
            category: category.to_owned().into(),
            says: chosen.to_owned().into(),
            own: false,
            default_value: choices.first().map(|c| c.key.clone()).unwrap_or_default(),
            choices,
            chosen: chosen.to_owned().into(),
        }
    }

    fn taker(key: &str, name: &str, chosen: bool, models: Vec<Pick>) -> Taker {
        Taker {
            key: key.to_owned().into(),
            name: name.to_owned().into(),
            chosen,
            quota: None,
            quota_note: SharedString::default(),
            model_option: "model".into(),
            models,
        }
    }

    #[test]
    fn options_classify_by_category_and_fallback_name() {
        let model = option("model", "Model", "model", vec![pick("opus", "Opus")], "opus");
        let thought = option("thought_level", "Reasoning", "thought_level", vec![pick("high", "High")], "high");
        let effort_legacy = option("reasoning_effort", "Effort", "", vec![pick("max", "Max")], "max");
        let mode = option("mode", "Mode", "mode", vec![pick("auto", "Auto")], "auto");
        let speed = option("fast_mode", "Speed", "", vec![pick("std", "Standard"), pick("fast", "Fast")], "std");
        assert_eq!(classify(&model), OptionKind::Model);
        assert_eq!(classify(&thought), OptionKind::Reasoning);
        assert_eq!(classify(&effort_legacy), OptionKind::Reasoning);
        assert_eq!(classify(&mode), OptionKind::Mode);
        assert_eq!(classify(&speed), OptionKind::Extra);
    }

    #[test]
    fn search_and_pinned_models_span_all_providers_while_provider_view_hides_redundant_icons() {
        let claude = taker(
            "claude-agent-acp",
            "Claude Code",
            true,
            vec![pick("opus", "Claude Opus 4.6"), pick("sonnet", "Claude Sonnet 4.6")],
        );
        let codex = taker("codex-acp", "Codex", false, vec![pick("gpt-5.4", "GPT-5.4"), pick("o3", "o3")]);
        let takers = [claude, codex];
        let options = [option(
            "model",
            "Model",
            "model",
            vec![pick("opus", "Claude Opus 4.6"), pick("sonnet", "Claude Sonnet 4.6")],
            "opus",
        )];
        let pins = [(SharedString::from("codex-acp"), SharedString::from("gpt-5.4"))];

        // Default single-provider view: only Claude's models, no redundant provider icons.
        let active = visible_models(&takers, &options, &pins, "", false, "Claude Code");
        assert_eq!(active.len(), 2);
        assert!(active.iter().all(|m| !m.show_provider));
        assert!(active[0].active && !active[1].active);

        // Cross-provider search: finds Codex's GPT-5.4 while on Claude, with provider icon shown.
        let found = visible_models(&takers, &options, &pins, "gpt", false, "Claude Code");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].agent_key.as_str(), "codex-acp");
        assert!(found[0].show_provider && found[0].pinned);

        // Pinned tab: lists pinned models across providers with provider icons.
        let starred = visible_models(&takers, &options, &pins, "", true, "Claude Code");
        assert_eq!(starred.len(), 1);
        assert_eq!(starred[0].model_key.as_str(), "gpt-5.4");
        assert!(starred[0].show_provider && starred[0].pinned);
    }

    #[test]
    fn the_system_menu_offers_the_agents_then_each_setting_as_one_choice_and_says_which_was_picked() {
        let takers = ["Claude", "Codex"].map(|name| taker(&name.to_lowercase(), name, name == "Codex", Vec::new()));
        let model = option("model", "Model", "model", vec![pick("opus", "Opus"), pick("sonnet", "Sonnet")], "opus");
        let items = agent_items(&takers, "For the next session", std::slice::from_ref(&model));
        let [agents, settings] = items.as_slice() else { panic!("two sections: {items:?}") };
        assert!(agents.inline && agents.single_selection);
        assert_eq!(agents.items.iter().map(|item| item.checked).collect::<Vec<_>>(), [Some(false), Some(true)]);
        assert_eq!(settings.label, "For the next session");
        let [models] = settings.items.as_slice() else { panic!("one setting") };
        assert!(!models.inline && models.single_selection);
        assert_eq!(models.items.iter().map(|item| item.checked).collect::<Vec<_>>(), [Some(true), Some(false)]);
        assert_eq!(picked(&agents.items[0].id), Some(Picked::Agent("claude".into())));
        assert_eq!(picked(&models.items[1].id), Some(Picked::Choice("model".into(), "sonnet".into())));
        assert_eq!(picked("nothing"), None);
    }

    #[test]
    fn one_agent_is_not_offered_and_an_agent_with_no_settings_offers_none() {
        let only = [taker("claude", "Claude", true, Vec::new())];
        assert!(agent_items(&only, "For this session", &[]).is_empty());
    }

    #[component]
    fn PickerBench() -> impl IntoElement {
        let current_agent = signal(SharedString::from("claude-agent-acp"));
        let claude_model = signal(SharedString::from("opus"));
        let claude_effort = signal(SharedString::from("extra_high"));
        let claude_mode = signal(SharedString::from("auto"));
        let claude_speed = signal(SharedString::from("standard"));
        let codex_model = signal(SharedString::from("gpt-5.4"));
        let codex_mode = signal(SharedString::from("auto"));
        let pins = signal(Vec::<(SharedString, SharedString)>::new());

        let claude_models = vec![
            Pick { key: "opus".into(), name: "Claude Opus 4.6".into(), about: "Deepest reasoning".into() },
            Pick { key: "sonnet".into(), name: "Claude Sonnet 4.6".into(), about: "Fast everyday coding".into() },
            Pick { key: "haiku".into(), name: "Claude Haiku 4.5".into(), about: "Quick edits".into() },
        ];
        let codex_models = vec![
            Pick { key: "gpt-5.4".into(), name: "GPT-5.4".into(), about: "Flagship coding".into() },
            Pick { key: "o3".into(), name: "o3".into(), about: "Hard reasoning".into() },
        ];
        let takers = {
            let claude_models = claude_models.clone();
            let codex_models = codex_models.clone();
            move || {
                let active = current_agent.get();
                vec![
                    Taker {
                        key: "claude-agent-acp".into(),
                        name: "Claude Code".into(),
                        chosen: active.as_str() == "claude-agent-acp",
                        quota: None,
                        quota_note: SharedString::default(),
                        model_option: "model".into(),
                        models: claude_models.clone(),
                    },
                    Taker {
                        key: "codex-acp".into(),
                        name: "Codex".into(),
                        chosen: active.as_str() == "codex-acp",
                        quota: None,
                        quota_note: SharedString::default(),
                        model_option: "model".into(),
                        models: codex_models.clone(),
                    },
                ]
            }
        };
        let options = move || {
            if current_agent.get().as_str() == "claude-agent-acp" {
                let m = claude_model.get();
                let e = claude_effort.get();
                let md = claude_mode.get();
                let sp = claude_speed.get();
                let name_of = |list: &[Pick], key: &str| {
                    list.iter().find(|p| p.key.as_str() == key).map(|p| p.name.clone()).unwrap_or_default()
                };
                let efforts = vec![
                    pick("low", "Low"),
                    pick("medium", "Medium"),
                    pick("high", "High"),
                    pick("extra_high", "Extra High"),
                    pick("max", "Max"),
                ];
                let modes = vec![pick("ask", "Ask"), pick("plan", "Plan"), pick("auto", "Auto")];
                let speeds = vec![pick("standard", "Standard"), pick("fast", "Fast")];
                vec![
                    Choosable {
                        key: "model".into(),
                        name: "Model".into(),
                        category: "model".into(),
                        says: name_of(&claude_models, &m),
                        own: true,
                        default_value: "sonnet".into(),
                        choices: claude_models.clone(),
                        chosen: m,
                    },
                    Choosable {
                        key: "thought_level".into(),
                        name: "Reasoning".into(),
                        category: "thought_level".into(),
                        says: name_of(&efforts, &e),
                        own: true,
                        default_value: "medium".into(),
                        choices: efforts,
                        chosen: e,
                    },
                    Choosable {
                        key: "mode".into(),
                        name: "Mode".into(),
                        category: "mode".into(),
                        says: name_of(&modes, &md),
                        own: true,
                        default_value: "auto".into(),
                        choices: modes,
                        chosen: md,
                    },
                    Choosable {
                        key: "speed".into(),
                        name: "Speed".into(),
                        category: "".into(),
                        says: name_of(&speeds, &sp),
                        own: false,
                        default_value: "standard".into(),
                        choices: speeds,
                        chosen: sp,
                    },
                ]
            } else {
                let m = codex_model.get();
                let md = codex_mode.get();
                let modes = vec![pick("read", "Read only"), pick("auto", "Auto"), pick("full", "Full")];
                let model_name = codex_models.iter().find(|p| p.key == m).map(|p| p.name.clone()).unwrap_or_default();
                let mode_name = modes.iter().find(|p| p.key == md).map(|p| p.name.clone()).unwrap_or_default();
                vec![
                    Choosable {
                        key: "model".into(),
                        name: "Model".into(),
                        category: "model".into(),
                        says: model_name,
                        own: true,
                        default_value: "gpt-5.4".into(),
                        choices: codex_models.clone(),
                        chosen: m,
                    },
                    Choosable {
                        key: "mode".into(),
                        name: "Mode".into(),
                        category: "mode".into(),
                        says: mode_name,
                        own: true,
                        default_value: "auto".into(),
                        choices: modes,
                        chosen: md,
                    },
                ]
            }
        };
        let on_take = move |key: &SharedString| current_agent.set(key.clone());
        let on_choose = move |opt: &SharedString, val: &SharedString| {
            if current_agent.get_untracked().as_str() == "claude-agent-acp" {
                match opt.as_str() {
                    "model" => claude_model.set(val.clone()),
                    "thought_level" => claude_effort.set(val.clone()),
                    "mode" => claude_mode.set(val.clone()),
                    "speed" => claude_speed.set(val.clone()),
                    _ => {}
                }
            } else {
                match opt.as_str() {
                    "model" => codex_model.set(val.clone()),
                    "mode" => codex_mode.set(val.clone()),
                    _ => {}
                }
            }
        };
        let on_pick_model = move |agent_key: &SharedString, opt: &SharedString, val: &SharedString| {
            current_agent.set(agent_key.clone());
            on_choose(opt, val);
        };
        let on_pin = move |a: &SharedString, m: &SharedString| {
            pins.update(|list| {
                let entry = (a.clone(), m.clone());
                if let Some(at) = list.iter().position(|x| *x == entry) {
                    list.remove(at);
                } else {
                    list.push(entry);
                }
            });
        };
        let takers_stored = stored(takers);
        let options_stored = stored(options);
        let content = move || {
            view().flex_1().items_start().justify_end().p_6().bg(|| theme().background).child(
                AgentMenu {
                    takers: move || takers_stored.with(|f| f()),
                    on_take,
                    title: || SharedString::from("For this session"),
                    options: move || options_stored.with(|f| f()),
                    on_open: || {},
                    on_choose,
                    on_pick_model,
                    pinned: move || pins.get(),
                    on_pin,
                }
                .build(move || {
                    if current_agent.get().as_str() == "claude-agent-acp" {
                        SharedString::from("Claude Code")
                    } else {
                        SharedString::from("Codex")
                    }
                }),
            )
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn multi_pane_picker_switches_providers_reasoning_mode_search_and_pins() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<PickerBench>());
        config.environment.os = Os::MacOs;
        config.viewport = Size { width: px(900.0), height: px(640.0) };
        let mut app = Headless::start(config).unwrap();

        // Trigger chip shows agent, model, and effort level.
        app.wait_for("label:Agent: Claude Code \u{00b7} Claude Opus 4.6 \u{00b7} Extra High").unwrap();
        app.wait_for("label:/^Agent: Claude Code/").unwrap();
        app.press("label:/^Agent: Claude Code/").unwrap();
        app.wait_for("id:agent-picker").unwrap();

        // Models, Reasoning companion column, Mode segmented bar, and Speed segmented bar all visible flat.
        app.wait_for("label:Claude Opus 4.6, chosen").unwrap();
        app.wait_for("label:Extra High, chosen").unwrap();
        app.wait_for("label:Mode: Auto").unwrap();
        app.wait_for("label:Speed: Standard").unwrap();
        // An extra setting says its own name beside its choices; the mode has its shield instead.
        app.wait_for("text:/^Speed$/").unwrap();
        assert_eq!(app.screen().count("text:/^Mode$/").unwrap(), 0, "the mode is not named twice");

        // 1-click reasoning, mode, and speed updates without drill-down.
        app.press("label:High").unwrap();
        app.wait_for("label:High, chosen").unwrap();
        app.wait_for("label:Agent: Claude Code \u{00b7} Claude Opus 4.6 \u{00b7} High").unwrap();
        app.press("label:Plan").unwrap();
        app.wait_for("label:Mode: Plan").unwrap();
        app.press("label:Fast").unwrap();
        app.wait_for("label:Speed: Fast").unwrap();

        // Pin a Claude model, switch to Codex (no reasoning pane), then jump back via Pinned tab.
        app.press("label:Pin Claude Sonnet 4.6").unwrap();
        app.wait_for("label:Unpin Claude Sonnet 4.6").unwrap();
        app.press("label:Codex").unwrap();
        app.wait_for("label:Codex, chosen").unwrap();
        app.wait_for("label:GPT-5.4, chosen").unwrap();
        assert_eq!(app.screen().count("label:Extra High").unwrap(), 0, "Codex hides the reasoning column");

        // Cross-provider search finds Claude Haiku while on Codex and switches both provider + model in 1 click.
        app.type_text("id:model-search", "haiku").unwrap();
        app.wait_for("label:Claude Haiku 4.5, Claude Code").unwrap();
        app.press("label:Claude Haiku 4.5, Claude Code").unwrap();
        app.wait_for("label:/^Agent: Claude Code \u{00b7} Claude Haiku 4.5/").unwrap();

        // Pinned tab shows pinned Sonnet across providers.
        app.press("label:Clear search").unwrap();
        app.press("label:Pinned models").unwrap();
        app.wait_for("label:Claude Sonnet 4.6, Claude Code").unwrap();
        app.press("label:Claude Sonnet 4.6, Claude Code").unwrap();
        app.wait_for("label:/^Agent: Claude Code \u{00b7} Claude Sonnet 4.6/").unwrap();

        // Switch away from Pinned, close and reopen: with saves present it defaults back to Pinned.
        app.press("label:Codex").unwrap();
        app.wait_for("label:GPT-5.4, chosen").unwrap();
        app.press("label:/^Agent: Codex/").unwrap();
        app.wait_for_gone("id:agent-picker", std::time::Duration::from_secs(2)).unwrap();
        app.press("label:/^Agent: Codex/").unwrap();
        app.wait_for("id:agent-picker").unwrap();
        app.wait_for("text:/^Pinned$/").unwrap();
        app.wait_for("label:Claude Sonnet 4.6, Claude Code").unwrap();
    }

    #[test]
    fn compact_window_stacks_provider_and_reasoning_without_clipping() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<PickerBench>());
        config.environment.os = Os::MacOs;
        config.viewport = Size { width: px(390.0), height: px(640.0) };
        let mut app = Headless::start(config).unwrap();

        app.wait_for("label:/^Agent: Claude Code/").unwrap();
        app.press("label:/^Agent: Claude Code/").unwrap();
        app.wait_for("id:agent-picker").unwrap();
        app.wait_for("label:Claude Opus 4.6, chosen").unwrap();
        app.wait_for("label:Extra High, chosen").unwrap();
        let picker = app.screen().layout("id:agent-picker").unwrap().unwrap().bounds;
        assert!(picker.size.width.0 <= 390.0, "compact picker stays inside 390pt viewport: {picker:?}");
    }

    #[test]
    fn model_row_tip_detail_combines_provider_and_about_cleanly() {
        let base = ModelEntry {
            id: "a".into(),
            agent_key: "opencode".into(),
            agent_name: "OpenCode".into(),
            option_key: "model".into(),
            model_key: "deep-research".into(),
            name: "Google / Deep Research Max Preview (Apr-2026)".into(),
            about: SharedString::default(),
            active: false,
            is_default: false,
            pinned: false,
            show_provider: false,
        };
        assert_eq!(model_row_tip_detail(&base), "");

        let with_about = ModelEntry { about: "Deep research mode".into(), ..base.clone() };
        assert_eq!(model_row_tip_detail(&with_about), "Deep research mode");

        let with_provider = ModelEntry { show_provider: true, ..base.clone() };
        assert_eq!(model_row_tip_detail(&with_provider), "OpenCode");

        let with_both = ModelEntry { show_provider: true, about: "Deep research mode".into(), ..base };
        assert_eq!(model_row_tip_detail(&with_both), "OpenCode \u{00b7} Deep research mode");
    }

    #[component]
    fn LongModelPickerBench() -> impl IntoElement {
        let chosen_model = signal(SharedString::from("deepseek-v41"));
        let chosen_effort = signal(SharedString::from("high"));
        let models = vec![
            Pick {
                key: "deepseek-v41".into(),
                name: "OpenCode Go / DeepSeek V4.1 Flash 1214".into(),
                about: SharedString::default(),
            },
            Pick {
                key: "deep-research-max".into(),
                name: "Google / Deep Research Max Preview (Apr-2026)".into(),
                about: "Long-horizon web and code research".into(),
            },
        ];
        let options = {
            let models = models.clone();
            move || {
                let m = chosen_model.get();
                let e = chosen_effort.get();
                let efforts = vec![pick("low", "Low"), pick("high", "High"), pick("max", "Max")];
                let model_name = models.iter().find(|p| p.key == m).map(|p| p.name.clone()).unwrap_or_default();
                let effort_name = efforts.iter().find(|p| p.key == e).map(|p| p.name.clone()).unwrap_or_default();
                vec![
                    Choosable {
                        key: "model".into(),
                        name: "Model".into(),
                        category: "model".into(),
                        says: model_name,
                        own: true,
                        default_value: "deepseek-v41".into(),
                        choices: models.clone(),
                        chosen: m,
                    },
                    Choosable {
                        key: "effort".into(),
                        name: "Effort".into(),
                        category: "effort".into(),
                        says: effort_name,
                        own: true,
                        default_value: "high".into(),
                        choices: efforts,
                        chosen: e,
                    },
                ]
            }
        };
        let options_stored = stored(options);
        let content = move || {
            view().flex_1().items_start().justify_end().p_6().bg(|| theme().background).child(
                AgentMenu {
                    takers: Vec::new,
                    on_take: |_: &SharedString| {},
                    title: || SharedString::from("For this session"),
                    options: move || options_stored.with(|f| f()),
                    on_open: || {},
                    on_choose: move |opt: &SharedString, val: &SharedString| match opt.as_str() {
                        "model" => chosen_model.set(val.clone()),
                        "effort" => chosen_effort.set(val.clone()),
                        _ => {}
                    },
                    on_pick_model: |_: &SharedString, _: &SharedString, _: &SharedString| {},
                    pinned: Vec::new,
                    on_pin: |_: &SharedString, _: &SharedString| {},
                }
                .build(|| SharedString::from("OpenCode")),
            )
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn hover_tooltips_reveal_full_model_names_on_chip_rows_and_effort_header() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<LongModelPickerBench>());
        config.environment.os = Os::MacOs;
        config.viewport = Size { width: px(900.0), height: px(640.0) };
        let mut app = Headless::start(config).unwrap();

        let trigger_sel = "label:/^Agent: OpenCode/";
        app.wait_for(trigger_sel).unwrap();

        // 1. Hovering the composer trigger chip while closed shows the full model + agent/effort tooltip.
        app.hover(trigger_sel).unwrap();
        app.wait_for("id:agent-chip-tooltip >> text:/^OpenCode Go \\/ DeepSeek V4\\.1 Flash 1214$/").unwrap();
        app.wait_for("id:agent-chip-tooltip >> text:/^OpenCode \u{00b7} High$/").unwrap();

        // 2. Opening the model picker suppresses the trigger chip tooltip so it never overlaps the popover.
        app.press(trigger_sel).unwrap();
        app.wait_for("id:agent-picker").unwrap();
        app.wait_for_gone("id:agent-chip-tooltip", std::time::Duration::from_secs(2)).unwrap();

        // 3. Hovering a model row shows a tooltip with the full model name and optional description.
        let row_sel = "id:agent-picker >> label:Google / Deep Research Max Preview (Apr-2026)";
        app.wait_for(row_sel).unwrap();
        app.hover(row_sel).unwrap();
        app.wait_for("id:model-row-tooltip >> text:/^Google \\/ Deep Research Max Preview \\(Apr-2026\\)$/").unwrap();
        app.wait_for("id:model-row-tooltip >> text:/^Long-horizon web and code research$/").unwrap();

        // 4. Hovering the truncated model label in the Effort column header shows the full model name.
        app.hover("id:reasoning-model-label").unwrap();
        app.wait_for("id:reasoning-model-tooltip >> text:/^OpenCode Go \\/ DeepSeek V4\\.1 Flash 1214$/").unwrap();
    }
}
