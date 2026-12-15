//! Unified phone composer `+` menu: combines Attachments (`Photos`, `Files`), Agent & Model
//! options, and Context window compaction into one native platform menu so the phone composer
//! stays a single capsule row matching the bottom tools dock height.

use alton_proto::CompactMode;
use nsh_base::MenuButtonItem;
use nsh_core::prelude::*;

use super::{
    agent::{Choosable, Picked, Taker, agent_items, picked},
    along::{Adding, add_items, added},
    context::{
        CONTEXT_MENU_ID, ContextSnapshot, context_alert_color, context_is_high, context_menu_item, context_sheet,
    },
};
use crate::ui::button::{capsule_plus_button, system_menu};

/// Builds the combined native platform menu items for the phone capsule `+` button:
/// Attachments, Agent & Model options, and (when available) the Context window sheet trigger.
pub(super) fn phone_menu_items(
    ways: &[Adding],
    takers: &[Taker],
    title: &str,
    options: &[Choosable],
    context: Option<&ContextSnapshot>,
) -> Vec<MenuButtonItem> {
    let mut items = Vec::new();
    if !ways.is_empty() {
        items.push(MenuButtonItem::section("Attach", add_items(ways)));
    }
    items.extend(agent_items(takers, title, options));
    if let Some(snap) = context {
        items.push(MenuButtonItem::section("", [context_menu_item(snap)]));
    }
    items
}

pub(super) fn phone_menu_spoken(context: Option<&ContextSnapshot>) -> SharedString {
    if let Some(snap) = context
        && let Some(pct) = snap.percent()
        && context_is_high(Some(pct))
    {
        return SharedString::from(format!("More actions, Context {pct}%"));
    }
    SharedString::from("More actions")
}

/// Unified `+` button beside the phone capsule composer. Opens one native platform menu for
/// attachments, agent/model options, and the context compaction sheet, with a quiet status dot
/// when context usage reaches the warning threshold.
pub struct PhoneComposerMenu<Ways, Add, Takers, Take, Title, All, Open, Choose, Context, Compact> {
    pub ways: Ways,
    pub on_add: Add,
    pub takers: Takers,
    pub on_take: Take,
    pub title: Title,
    pub options: All,
    pub on_open: Open,
    pub on_choose: Choose,
    pub context: Context,
    pub on_compact: Compact,
}

impl<Ways, Add, Takers, Take, Title, All, Open, Choose, Context, Compact>
    PhoneComposerMenu<Ways, Add, Takers, Take, Title, All, Open, Choose, Context, Compact>
where
    Ways: Fn() -> Vec<Adding> + 'static,
    Add: Fn(Adding) + Copy + 'static,
    Takers: Fn() -> Vec<Taker> + 'static,
    Take: Fn(&SharedString) + Copy + 'static,
    Title: Fn() -> SharedString + 'static,
    All: Fn() -> Vec<Choosable> + 'static,
    Open: Fn() + Copy + 'static,
    Choose: Fn(&SharedString, &SharedString) + Copy + 'static,
    Context: Fn() -> Option<ContextSnapshot> + Copy + 'static,
    Compact: Fn(Option<String>, CompactMode) + Copy + 'static,
{
    pub fn build(self) -> AnyElement {
        let Self { ways, on_add, takers, on_take, title, options, on_open, on_choose, context, on_compact } = self;
        untracked(on_open);
        let ways = computed(ways);
        let sheet_open = signal(false);

        let items = move || {
            let ways = ways.get();
            let takers = takers();
            let title = title();
            let options = options();
            let snap = context();
            phone_menu_items(&ways, &takers, &title, &options, snap.as_ref())
        };

        let on_select = move |id: &str| {
            if id == CONTEXT_MENU_ID {
                sheet_open.set(true);
                return;
            }
            if let Some(way) = ways.with_untracked(|ways| added(ways, id)) {
                on_add(way);
                return;
            }
            match picked(id) {
                Some(Picked::Agent(key)) => on_take(&key),
                Some(Picked::Choice(option, value)) => on_choose(&option, &value),
                None => {}
            }
        };

        let spoken = move || phone_menu_spoken(context().as_ref());
        let alert_dot = move || context_alert_color(context().and_then(|snap| snap.percent()));
        let trigger = capsule_plus_button(spoken, alert_dot);
        let menu = system_menu(spoken, items, on_select, trigger);

        let snapshot_for_sheet = move || {
            context().unwrap_or(ContextSnapshot {
                used: 0,
                size: 0,
                cost_micro: None,
                currency: None,
                compactions: 0,
                working: false,
            })
        };

        view()
            .flex_shrink_0()
            .child(menu)
            .child(context_sheet(snapshot_for_sheet, sheet_open, on_compact))
            .into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Pick;

    fn pick(key: &str, name: &str) -> Pick {
        Pick { key: key.to_owned().into(), name: name.to_owned().into(), about: SharedString::default() }
    }

    #[test]
    fn phone_menu_combines_attachments_agent_options_and_context_in_order() {
        let ways = vec![Adding::Photos, Adding::Files];
        let takers = vec![
            Taker {
                key: "agy".into(),
                name: "Antigravity".into(),
                chosen: true,
                quota: None,
                quota_note: SharedString::default(),
                model_option: "model".into(),
                models: Vec::new(),
            },
            Taker {
                key: "claude".into(),
                name: "Claude Code".into(),
                chosen: false,
                quota: None,
                quota_note: SharedString::default(),
                model_option: "model".into(),
                models: Vec::new(),
            },
        ];
        let options = vec![Choosable {
            key: "model".into(),
            name: "Model".into(),
            category: "model".into(),
            says: "Gemini 4 Neon".into(),
            own: false,
            default_value: "neon".into(),
            choices: vec![pick("neon", "Gemini 4 Neon")],
            chosen: "neon".into(),
        }];
        let snap = ContextSnapshot {
            used: 48_000,
            size: 200_000,
            cost_micro: None,
            currency: None,
            compactions: 0,
            working: false,
        };

        let items = phone_menu_items(&ways, &takers, "For this session", &options, Some(&snap));
        assert_eq!(items.len(), 4, "expected Attach, Which agent, For this session, and Context sections");
        assert_eq!(items[0].label, "Attach");
        assert_eq!(items[1].label, "Which agent");
        assert_eq!(items[2].label, "For this session");
        assert_eq!(items[3].items.len(), 1);
        assert_eq!(items[3].items[0].id, CONTEXT_MENU_ID);
        assert!(items[3].items[0].subtitle.as_deref().is_some_and(|s| s.starts_with("24%")));
    }

    #[test]
    fn phone_menu_spoken_includes_context_warning_when_high() {
        let low = ContextSnapshot {
            used: 40_000,
            size: 200_000,
            cost_micro: None,
            currency: None,
            compactions: 0,
            working: false,
        };
        let high = ContextSnapshot { used: 164_000, ..low.clone() };

        assert_eq!(phone_menu_spoken(None), "More actions");
        assert_eq!(phone_menu_spoken(Some(&low)), "More actions");
        assert_eq!(phone_menu_spoken(Some(&high)), "More actions, Context 82%");
    }
}
