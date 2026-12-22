//! Schema-validated native NSH card for `Item::PluginCard` in the session timeline.

use std::rc::Rc;

use icebow_proto::{PluginCardAction, PluginCardTone};
use nsh_base::{text_view, theme};
use nsh_core::prelude::*;

use crate::{
    keybindings::{ActionId, CardHandlers, CardPriority, current_keybindings},
    timeline::{Going, PluginCardData},
    ui::{
        button::{NavFocusable, Size as ButtonSize, Variant, action_button, bindable},
        icons::{Icon, ProviderLogo, icon, provider_badge},
        text::{STRONG, Type, label},
        tokens::{self, Corner, Ink},
    },
};

fn tone_dot_color(tone: PluginCardTone) -> AdaptiveColor {
    match tone {
        PluginCardTone::Neutral | PluginCardTone::Unknown => theme().muted_foreground,
        PluginCardTone::Info => tokens::ink(Ink::Live),
        PluginCardTone::Success => tokens::ink(Ink::Success),
        PluginCardTone::Warning => tokens::ink(Ink::Attention),
        PluginCardTone::Danger => theme().destructive,
    }
}

fn plugin_display_label(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

pub(super) fn plugin_card(
    shown: impl Fn() -> PluginCardData + Copy + 'static,
    on_go: impl Fn(Going) + Copy + 'static,
) -> View {
    let title = move || shown().title;
    let subtitle = move || {
        let card = shown();
        let name = plugin_display_label(card.plugin.as_ref());
        if card.subtitle.is_empty() {
            name.into()
        } else if name.is_empty() {
            card.subtitle
        } else {
            format!("{name} \u{00b7} {}", card.subtitle).into()
        }
    };
    let body = move || shown().body;
    let has_body = move || !shown().body.is_empty();
    let actions = move || shown().actions;
    let has_actions = move || !shown().actions.is_empty();

    let lead_icon = dynamic(move || {
        let plugin = shown().plugin;
        if let Some(logo) = ProviderLogo::for_plugin(plugin.as_ref()) {
            view()
                .size(px(18.0))
                .flex_shrink_0()
                .overflow_hidden()
                .rounded(|| tokens::corner(Corner::Small))
                .child(provider_badge(logo, 18.0))
                .into_element()
        } else {
            view().text_color(|| theme().muted_foreground).child(icon(Icon::Plugin, 15.0)).into_element()
        }
    });

    let header = view()
        .flex_row()
        .items_center()
        .gap_2p5()
        .child(view().size(px(8.0)).rounded_full().flex_shrink_0().bg(move || tone_dot_color(shown().tone)))
        .child(lead_icon)
        .child(
            view()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(label(title, Type::Step).font_weight(STRONG))
                .child(label(subtitle, Type::Micro).text_color(|| theme().muted_foreground)),
        );

    let prose_body = when(has_body, move || {
        text_view()
            .text_size(px(tokens::prose() - 1.0))
            .line_height(px(tokens::prose_line() - 2.0))
            .text_color(|| theme().foreground)
            .markdown(move || Some(body()))
    });

    let active_sig = signal(false);
    let active = move || active_sig.get();
    if let Some(kb) = current_keybindings() {
        let fire_index = move |idx: usize| -> bool {
            let cur = untracked(shown);
            let Some(act) = cur.actions.get(idx) else { return false };
            on_go(Going::PluginCardAction {
                plugin: cur.plugin,
                card_id: cur.card_id,
                action_id: SharedString::from(act.id.clone()),
                open_canvas: SharedString::from(act.open_canvas.clone()),
            });
            true
        };
        let fire_primary = move || -> bool {
            let cur = untracked(shown);
            let target = cur.actions.iter().position(|a| a.primary).or_else(|| (!cur.actions.is_empty()).then_some(0));
            target.is_some_and(fire_index)
        };
        let fire_secondary = move || -> bool {
            let cur = untracked(shown);
            let primary_idx = cur.actions.iter().position(|a| a.primary).unwrap_or(0);
            let target = (0..cur.actions.len()).find(|&i| i != primary_idx);
            target.is_some_and(fire_index)
        };
        let choices: Vec<Rc<dyn Fn() -> bool>> =
            (0..5).map(|idx| Rc::new(move || fire_index(idx)) as Rc<dyn Fn() -> bool>).collect();
        let card_id = kb.register_card(
            CardPriority::Plugin,
            CardHandlers {
                primary: Some(Rc::new(fire_primary)),
                secondary: Some(Rc::new(fire_secondary)),
                choices,
                ..CardHandlers::default()
            },
        );
        effect(move || active_sig.set(kb.is_active_card(card_id)));
    }

    let action_row = when(has_actions, move || {
        let one = move |act: ReadSignal<PluginCardAction>, index: ReadSignal<usize>| {
            dynamic(move || {
                let current = act.get();
                let act_id = SharedString::from(current.id);
                let lbl_text = SharedString::from(current.label);
                let lbl = move || lbl_text.clone();
                let is_primary = current.primary;
                let idx = index.get();
                let has_any_primary = actions().iter().any(|a| a.primary);
                let slot = if is_primary || (idx == 0 && !has_any_primary) {
                    ActionId::CardPrimary
                } else if idx <= 1 {
                    ActionId::CardSecondary
                } else {
                    ActionId::card_choice(idx).unwrap_or(ActionId::CardSecondary)
                };
                let variant = if is_primary { Variant::Primary } else { Variant::Default };
                let act_id_nav = act_id.clone();
                let on_go_press = on_go;
                let on_go_nav = on_go;
                let trigger = move || {
                    let cur = untracked(shown);
                    let open_canvas = act.with_untracked(|a| SharedString::from(a.open_canvas.clone()));
                    on_go_press(Going::PluginCardAction {
                        plugin: cur.plugin,
                        card_id: cur.card_id,
                        action_id: act_id.clone(),
                        open_canvas,
                    });
                };
                let btn = action_button(variant, ButtonSize::Sm, lbl, slot, active).on_press(trigger);
                let order = (20 + idx * 10).min(u16::MAX as usize) as u16;
                let btn = if is_primary {
                    btn.nav_focus_ring_in_scope_when(
                        10,
                        order,
                        false,
                        || true,
                        move || {
                            let cur = untracked(shown);
                            let open_canvas = act.with_untracked(|a| SharedString::from(a.open_canvas.clone()));
                            on_go_nav(Going::PluginCardAction {
                                plugin: cur.plugin,
                                card_id: cur.card_id,
                                action_id: act_id_nav.clone(),
                                open_canvas,
                            });
                            true
                        },
                    )
                } else {
                    btn.nav_focus_in_scope(10, order, false, move || {
                        let cur = untracked(shown);
                        let open_canvas = act.with_untracked(|a| SharedString::from(a.open_canvas.clone()));
                        on_go_nav(Going::PluginCardAction {
                            plugin: cur.plugin,
                            card_id: cur.card_id,
                            action_id: act_id_nav.clone(),
                            open_canvas,
                        });
                        true
                    })
                };
                bindable(slot, btn)
            })
        };
        view().flex_row().flex_wrap().items_center().gap_2().pt_1().child(each(
            actions,
            |a: &PluginCardAction| a.id.clone(),
            one,
        ))
    });

    view()
        .w_full()
        .px_3p5()
        .py_3()
        .gap_2()
        .rounded(|| tokens::corner(Corner::Large))
        .bg(|| theme().card)
        .border_1()
        .border_color(|| theme().border)
        .child(header)
        .child(prose_body)
        .child(action_row)
}
