//! Schema-validated native NSH card for `Item::PluginCard` in the session timeline.

use std::rc::Rc;

use icebow_proto::PluginCardAction;
use nsh_base::{text_view, theme};
use nsh_core::prelude::*;

use crate::{
    keybindings::{ActionId, CardHandlers, CardPriority, current_keybindings},
    timeline::{Going, PluginCardData},
    ui::{
        button::{NavFocusable, Size as ButtonSize, Variant, action_button, bindable},
        icons::{Icon, ProviderLogo, icon, provider_badge},
        text::{STRONG, Type, label},
        tokens::{self, Corner},
    },
};

use super::card_blocks::{CardForm, tone_dot_color};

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

    let form = CardForm::new(shown);
    let press = move |action: &PluginCardAction| -> bool {
        if untracked(|| form.waits(action)) {
            return false;
        }
        let card = untracked(shown);
        on_go(Going::PluginCardAction {
            plugin: card.plugin,
            card_id: card.card_id,
            action_id: SharedString::from(action.id.clone()),
            open_canvas: SharedString::from(action.open_canvas.clone()),
            payload: untracked(|| form.payload()),
        });
        true
    };

    let active_sig = signal(false);
    let active = move || active_sig.get();
    if let Some(kb) = current_keybindings() {
        let fire_index = move |idx: usize| -> bool { untracked(shown).actions.get(idx).is_some_and(press) };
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
        form.reach_by_remote(kb, active, fire_primary);
    }

    let action_row = when(has_actions, move || {
        let one = move |act: ReadSignal<PluginCardAction>, index: ReadSignal<usize>| {
            dynamic(move || {
                let current = act.get();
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
                let waits = move || form.waits(&act.get());
                let fire = move || press(&act.get_untracked());
                let btn = action_button(variant, ButtonSize::Sm, lbl, slot, active)
                    .disabled(waits)
                    .disabled_style(|s| s.opacity(0.5))
                    .on_press(move || {
                        let _ = fire();
                    });
                let order = (20 + idx * 10).min(u16::MAX as usize) as u16;
                let btn = if is_primary {
                    btn.nav_focus_ring_in_scope_when(10, order, false, move || !waits(), fire)
                } else {
                    btn.nav_focus_in_scope(10, order, false, fire)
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
        .child(form.blocks())
        .child(action_row)
}
