use crate::i18n::said;
use crate::i18n::{Tr, tr, tr_args, tr_string};
use std::rc::Rc;

use icebow_proto::AgentQuota;
use nsh_base::{ButtonElement, MenuButtonItem, PopoverEvent, input, popover, theme};
use nsh_core::prelude::*;

mod providers;

use super::menu::tick;
use crate::{
    keybindings::{NavZone, focus_scope},
    ui::{
        button::{NavFocusable, focus_ring, hint_on, hint_with_detail, system_menu},
        chip::{agent_chip, agent_mark, agent_spoken, unpraised},
        icons::{Icon, icon, icon_of},
        motion,
        settings::choices::Pick,
        text::{STRONG, Type, label},
        tokens::{self, Corner, Ink},
        widgets::effort::{Effort, effort_control},
    },
};
use providers::{Shelf, provider_tabs};

const WIDTH: f32 = 440.0;
const WIDTH_SOLO: f32 = 360.0;
const HEADER_H: f32 = 38.0;
const MODELS_MAX_H: f32 = 236.0;
/// The effort area keeps this height for a model without one, so the models do not move.
const EFFORT_MIN_H: f32 = 88.0;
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

/// The agent with the model and effort among its `options`, only to be read.
pub fn agent_tag(
    agent: impl Fn() -> SharedString + Copy + 'static,
    options: impl Fn() -> Vec<Choosable> + Copy + 'static,
) -> impl IntoElement {
    let model = move || model_of(&options()).map(|option| option.says.clone()).unwrap_or_default();
    let effort = move || reasoning_of(&options()).map(|option| option.says.clone()).unwrap_or_default();
    let rank = move || reasoning_of(&options()).and_then(|option| effort_of(option).rank());
    agent_mark(agent, model, effort, rank)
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

fn card_width(compact: bool, several: bool) -> f32 {
    tokens::floating(if several && !compact { WIDTH } else { WIDTH_SOLO })
}

fn effort_of(option: &Choosable) -> Effort {
    Effort { levels: option.choices.clone(), chosen: option.chosen.clone(), default: option.default_value.clone() }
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
    shelf: &Shelf,
    current_agent_name: &str,
) -> Vec<ModelEntry> {
    let chosen = takers.iter().find(|t| t.chosen);
    let live = model_of(options);
    // What an agent offers: the chosen one by its live settings, another as it last listed them.
    let offered = |taker: Option<&Taker>| -> (SharedString, Vec<Pick>) {
        match (taker.filter(|t| !t.chosen), live) {
            (None, Some(live)) => (live.key.clone(), live.choices.clone()),
            _ => {
                let option = taker.map(|t| t.model_option.clone()).filter(|key| !key.is_empty());
                (option.unwrap_or_else(|| "model".into()), taker.map(|t| t.models.clone()).unwrap_or_default())
            }
        }
    };
    let entry = |taker: Option<&Taker>, option_key: &SharedString, choice: Pick, show_provider: bool| {
        let running = live.filter(|_| taker.is_none_or(|t| t.chosen));
        let agent_key = taker.map(|t| t.key.clone()).unwrap_or_default();
        let agent_name =
            taker.map(|t| t.name.clone()).unwrap_or_else(|| SharedString::from(current_agent_name.to_owned()));
        ModelEntry {
            id: format!("{agent_key}{PART}{}", choice.key).into(),
            option_key: option_key.clone(),
            active: running.is_some_and(|o| o.chosen == choice.key),
            is_default: running.is_some_and(|o| !o.default_value.is_empty() && o.default_value == choice.key),
            pinned: !agent_key.is_empty() && pinned.iter().any(|(a, m)| *a == agent_key && *m == choice.key),
            model_key: choice.key,
            name: choice.name,
            about: choice.about,
            agent_key,
            agent_name,
            show_provider,
        }
    };
    let all_of = |taker: Option<&Taker>, show_provider: bool| {
        let (option, choices) = offered(taker);
        choices.into_iter().map(|choice| entry(taker, &option, choice, show_provider)).collect::<Vec<_>>()
    };
    let several = takers.len() > 1;

    let query = query.trim();
    if !query.is_empty() {
        let everyone: Vec<Option<&Taker>> =
            if takers.is_empty() { vec![None] } else { takers.iter().map(Some).collect() };
        return everyone
            .into_iter()
            .flat_map(|taker| all_of(taker, several))
            .filter(|e| {
                let choice = Pick { key: e.model_key.clone(), name: e.name.clone(), about: e.about.clone() };
                matches_query(query, &e.agent_name, &choice)
            })
            .collect();
    }

    match shelf {
        Shelf::Chosen => all_of(chosen, false),
        Shelf::Agent(key) => all_of(takers.iter().find(|t| t.key == *key).or(chosen), false),
        Shelf::Pinned => pinned
            .iter()
            .filter_map(|(agent, model)| {
                let taker = takers.iter().find(|t| t.key == *agent)?;
                let (option, choices) = offered(Some(taker));
                let choice = choices.into_iter().find(|c| c.key == *model)?;
                Some(entry(Some(taker), &option, choice, several))
            })
            .collect(),
    }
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
        let rank = move || reasoning_of(&all()).and_then(|option| effort_of(option).rank());
        let chip = agent_chip(agent, model, effort, rank, move || listed.get());
        if !is_desktop() {
            let items = move || {
                untracked(on_open);
                agent_items(&takers(), &title(), &all())
            };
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
                && !visible_models(&initial_takers, &all(), &pinned(), "", &Shelf::Pinned, &agent()).is_empty();
            let shelf = signal(if has_saves { Shelf::Pinned } else { Shelf::Chosen });
            let highlighted = signal(0_usize);
            expanded_footer.set(None);
            let search_ref = element_ref();

            let compact = move || tokens::compact();
            let several = move || takers().len() > 1;
            let has_reasoning = computed(move || reasoning_of(&all()).is_some());
            let has_model = computed(move || model_of(&all()).is_some());
            let can_search = move || total_searchable_models(&takers(), &all()) >= 3 || several();

            let entries =
                computed(move || visible_models(&takers(), &all(), &pinned(), &query.get(), &shelf.get(), &agent()));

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
                                    .accessibility_label(tr("app.line_agent.clear_search"))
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
                        let composing = signal(false);
                        let field = input()
                            .element_ref(&search_ref)
                            .test_id("model-search")
                            .value(move || query.get())
                            .on_composition_change(move |comp: &Composition| composing.set(comp.composing))
                            .on_change(move |text: &str| {
                                query.set(text.to_owned());
                                highlighted.set(0);
                            })
                            .on_key_press(move |key: &str| {
                                if composing.get_untracked() {
                                    return;
                                }
                                match key {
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
                                    "Escape" if !query.with_untracked(String::is_empty) => {
                                        query.set(String::new());
                                        highlighted.set(0);
                                    }
                                    _ => {}
                                }
                            })
                            .placeholder(tr_string("app.line_agent.search_models"))
                            .placeholder_color(|| color(theme().muted_foreground))
                            .caret_color(|| color(theme().ring))
                            .label(Tr("app.line_agent.search_models_2"))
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
                            .child(
                                label(title, Type::Micro)
                                    .number_of_lines(1)
                                    .flex_shrink_0()
                                    .text_color(|| theme().muted_foreground),
                            )
                            .into_element()
                    } else {
                        let named = when(
                            move || takers().is_empty(),
                            move || {
                                label(agent, Type::Meta)
                                    .font_weight(STRONG)
                                    .number_of_lines(1)
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0))
                                    .text_color(|| theme().foreground)
                            },
                        );
                        view()
                            .h(px(HEADER_H))
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .border_b(px(1.0))
                            .border_color(|| theme().border)
                            .child(named)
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
                        label(Tr("common.default"), Type::Micro).flex_shrink_0().text_color(|| theme().muted_foreground)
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
                                let verb = if e.pinned { tr("app.line_agent.unpin") } else { tr("app.line_agent.pin") };
                                Some(SharedString::from(format!("{verb} {}", e.name)))
                            })
                        })
                        .child(hint_on(
                            move || {
                                if is_pinned() {
                                    tr("app.line_agent.unpin_model")
                                } else {
                                    tr("app.line_agent.pin_model")
                                }
                            },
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
                            tr("app.line_agent.no_matching_models")
                        } else if shelf.get() == Shelf::Pinned {
                            tr("app.line_agent.star_a_model_to_keep_it_here_across_prov")
                        } else {
                            tr("app.line_agent.this_agent_hasnt_listed_any_models_yet")
                        }
                    };
                    view()
                        .items_center()
                        .justify_center()
                        .px_4()
                        .py_6()
                        .gap_1p5()
                        .child(when(
                            move || shelf.get() == Shelf::Pinned && query.with(|q| q.trim().is_empty()),
                            || {
                                view()
                                    .text_color(|| theme().muted_foreground.opacity(0.5))
                                    .child(icon(Icon::Star, 18.0))
                            },
                        ))
                        .child(label(message, Type::Meta).text_pretty().text_color(|| theme().muted_foreground))
                },
            );

            let model_list = scroll().max_h(px(MODELS_MAX_H)).label(Tr("app.line_agent.models")).child(
                view()
                    .px_1p5()
                    .pt_1p5()
                    .pb_1p5()
                    .gap_0p5()
                    .child(each(move || entries.get(), |e: &ModelEntry| e.id.clone(), model_row))
                    .child(empty_models),
            );

            // The effort of the model in use, whichever provider's models are looked at.
            let effort_section = when(
                move || has_model.get() || has_reasoning.get(),
                move || {
                    let body = dynamic(move || {
                        if !has_reasoning.get() {
                            let none = move || {
                                let named = model();
                                tr_args("app.line_agent.no_effort", &[("model", &unpraised(&named))])
                            };
                            return label(none, Type::Meta).text_color(|| theme().muted_foreground).into_element();
                        }
                        untracked(move || {
                            let opt = move || reasoning_of(&all()).cloned();
                            let header =
                                move || opt().map(|o| said(&o.name)).unwrap_or_else(|| tr("app.line_agent.effort"));
                            let value = move || opt().map(|o| effort_of(&o)).unwrap_or_default();
                            let choose = move |key: &SharedString| {
                                if let Some(option) = untracked(opt) {
                                    on_choose(&option.key, key);
                                }
                            };
                            let of = move || SharedString::from(unpraised(&model()).to_owned());
                            effort_control(header, of, value, choose, 3).into_element()
                        })
                    });
                    view()
                        .min_h(px(EFFORT_MIN_H))
                        .justify_center()
                        .px_3()
                        .py_1p5()
                        .border_t(px(1.0))
                        .border_color(|| theme().border)
                        .child(body)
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
                        name: said(&m.name),
                        choices: m.choices.clone(),
                    });
                }
                for extra in extras_of(&options) {
                    out.push(FooterOption {
                        is_mode: false,
                        key: extra.key,
                        name: said(&extra.name),
                        choices: extra.choices,
                    });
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

            let providers =
                when(move || !takers().is_empty(), move || provider_tabs(takers, shelf, query, model, on_take));

            view()
                .style_with(move |s| s.w(px(card_width(compact(), several()))))
                .overflow_hidden()
                .rounded(|| tokens::corner(Corner::Large))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .shadow_lg()
                .test_id("agent-picker")
                .child(top_bar)
                .child(providers)
                .child(model_list)
                .child(effort_section)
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
        items.push(MenuButtonItem::section(tr("app.line_agent.which_agent"), agents).single_selection(true));
    }
    if !options.is_empty() {
        let option = |option: &Choosable| {
            let choice = |choice: &Pick| {
                let id = format!("{}{PART}{}", option.key, choice.key);
                MenuButtonItem::new(id, choice.name.clone()).checked(choice.key == option.chosen)
            };
            MenuButtonItem::submenu(said(&option.name), option.choices.iter().map(choice))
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
mod tests;
