//! Schema-validated native NSH card for `Item::PluginCard` in the session timeline.

use crate::ui::room;
use std::rc::Rc;

use icebow_proto::{ICEBOW, PluginCardAction};
use nsh_base::text_view;
use nsh_core::prelude::*;

use crate::{
    keybindings::{ActionId, CardHandlers, CardPriority, current_keybindings},
    timeline::{Going, PluginCardData},
    ui::{
        button::{NavFocusable, Size as ButtonSize, Variant, action_button, bindable},
        icons::{Emblem, Icon, emblem_of},
        text::{STRONG, Type, label},
    },
};

use super::card_blocks::{CardForm, tone_dot_color};

type PluginInfoFn = Rc<dyn Fn(&str) -> Option<(Emblem, SharedString)>>;

/// What stands for each plugin of the computer a timeline is from, by its id: its emblem and
/// concise display name.
#[derive(Clone)]
pub struct PluginEmblems(PluginInfoFn);

impl PluginEmblems {
    pub fn new(of: impl Fn(&str) -> Option<(Emblem, SharedString)> + 'static) -> Self {
        Self(Rc::new(of))
    }

    pub fn emblem(&self, plugin: &str) -> Option<Emblem> {
        (self.0)(plugin).map(|(emblem, _)| emblem)
    }

    pub fn name(&self, plugin: &str) -> SharedString {
        (self.0)(plugin)
            .map(|(_, name)| name)
            .unwrap_or_else(|| SharedString::from(icebow_proto::plugin_short_name(plugin)))
    }
}

pub(super) fn plugin_card(
    shown: impl Fn() -> PluginCardData + Copy + 'static,
    on_go: impl Fn(Going) + Copy + 'static,
) -> View {
    let emblems = use_context::<PluginEmblems>();
    let emblems_for_name = emblems.clone();
    let title = move || shown().title;
    let subtitle = move || {
        let card = shown();
        let name = emblems_for_name
            .as_ref()
            .map(|all| all.name(card.plugin.as_ref()))
            .unwrap_or_else(|| SharedString::from(icebow_proto::plugin_short_name(card.plugin.as_ref())));
        if card.subtitle.is_empty() {
            name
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

    let emblem = move || card_emblem(emblems.as_ref(), shown().plugin.as_ref());

    let header = view()
        .flex_row()
        .items_center()
        .gap_2p5()
        .child(view().size(px(8.0)).rounded_full().flex_shrink_0().bg(move || tone_dot_color(shown().tone)))
        .child(emblem_of(emblem, 18.0))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(label(title, Type::Step).font_weight(STRONG))
                .child(label(subtitle, Type::Micro).text_color(crate::ui::paint::MUTED_FG)),
        );

    let prose_body = when(has_body, move || {
        text_view()
            .text_size(px(room::prose() - 1.0))
            .line_height(px(room::prose_line() - 2.0))
            .text_color(crate::ui::paint::FOREGROUND)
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
        .rounded(crate::ui::paint::CORNER_LG)
        .bg(crate::ui::paint::CARD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .child(header)
        .child(prose_body)
        .child(form.blocks())
        .child(action_row)
}

fn card_emblem(emblems: Option<&PluginEmblems>, plugin: &str) -> Emblem {
    if plugin == ICEBOW {
        return Emblem::Glyph(Icon::Settings);
    }
    emblems.and_then(|all| all.emblem(plugin)).unwrap_or(Emblem::Glyph(Icon::Plugin))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::icons::ProviderLogo;

    #[test]
    fn settings_cards_use_settings_icon_and_plugins_keep_theirs() {
        let emblems = PluginEmblems::new(|id| match id {
            "linear" => Some((Emblem::Logo(ProviderLogo::Linear), SharedString::from("Linear"))),
            _ => None,
        });

        assert_eq!(card_emblem(None, ICEBOW), Emblem::Glyph(Icon::Settings));
        assert_eq!(card_emblem(Some(&emblems), ICEBOW), Emblem::Glyph(Icon::Settings));
        assert_eq!(card_emblem(Some(&emblems), "linear"), Emblem::Logo(ProviderLogo::Linear));
        assert_eq!(card_emblem(Some(&emblems), "unknown-plugin"), Emblem::Glyph(Icon::Plugin));
        assert_eq!(card_emblem(None, "unknown-plugin"), Emblem::Glyph(Icon::Plugin));
    }
}
