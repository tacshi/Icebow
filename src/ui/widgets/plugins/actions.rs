//! One menu button listing all enabled plugins' actions for a place (reply, selection, file,
//! diff, or pull request). Absent when no plugin declares an action for that place.

use std::{rc::Rc, time::Duration};

use nsh_base::{MenuButtonItem, theme};
use nsh_core::prelude::*;

use crate::{
    i18n::tr,
    ui::{
        NavFocusable,
        button::{message_act_side, small_button_sized},
        icons::{Icon, icon_of},
        layout::{anchored_menu_placed, system_menu},
        paint, room, status,
    },
};

const TICK_LASTS: Duration = Duration::from_millis(1500);

/// One menu row contributed by an enabled plugin's `"actions"` manifest entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginActionChoice {
    pub key: SharedString,
    pub label: SharedString,
    pub icon: Icon,
    pub symbol: &'static str,
}

/// Visual fit of the single actions menu button in its host surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginActionsStyle {
    /// Matches `small_icon_button` in Stage / PR / diff toolbars and file quote bar.
    Toolbar,
    /// Matches `message_act` (Copy / Fork) under a reply.
    Message,
    /// Matches the floating `Quote` button over selected prose.
    SelectionPill,
}

/// How a plugin action invocation ended, reported once to its completion callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginActionOutcome {
    /// Plugin answered `{}` (nothing more): button shows a brief check tick.
    Ticked,
    /// Plugin answered with `{ "draft": ... }` (or a declarative template/prompt expanded to a draft).
    Drafted,
    /// Plugin answered with `{ "say": ... }` or `{ "open_canvas": ... }`.
    Done,
    /// The call failed or returned an unexpected response.
    Failed,
}

/// Callback invoked once when a plugin action finishes.
pub type PluginActionDoneFn = Rc<dyn Fn(PluginActionOutcome)>;

/// Callback invoked when the user chooses a plugin action: `(key, on_done)`.
pub type RunPluginActionFn = Rc<dyn Fn(&str, PluginActionDoneFn)>;

/// Callback invoked when a reply plugin action is chosen: `(key, turn, on_done)`.
pub type ReplyPluginActionFn = Rc<dyn Fn(&str, Option<u64>, PluginActionDoneFn)>;

/// Callback invoked when a selection plugin action is chosen: `(key, selected_text, on_done)`.
pub type SelectionPluginActionFn = Rc<dyn Fn(&str, SharedString, Option<PluginActionDoneFn>)>;

/// Context provided by the session feed so `reply_acts` stays decoupled from `Desk`/`Host`.
#[derive(Clone)]
pub struct ReplyPluginActions {
    pub items: Rc<dyn Fn() -> Vec<PluginActionChoice>>,
    pub run: ReplyPluginActionFn,
}

/// Context provided by the session feed and file markdown reader so `prose::quotable` stays
/// decoupled from `Desk`/`Host`.
#[derive(Clone)]
pub struct SelectionPluginActions {
    pub items: Rc<dyn Fn() -> Vec<PluginActionChoice>>,
    pub run: SelectionPluginActionFn,
}

fn to_menu_items(choices: &[PluginActionChoice]) -> Vec<MenuButtonItem> {
    choices
        .iter()
        .map(|choice| {
            MenuButtonItem::new(choice.key.clone(), choice.label.clone())
                .icon(choice.symbol)
                .svg(choice.icon.bar_symbol())
        })
        .collect()
}

/// Renders one menu button for `items`, absent when `items` is empty.
///
/// - On desktop: opens an anchored popover menu on `placement` (e.g. `Placement::Top` when placed
///   above selected text or at the bottom of a panel so it never covers the selection).
/// - On phones/tablets: uses `system_menu` (native `UIMenu` / Material 3 popup / bottom sheet).
/// - Shows a brief `Icon::Check` tick on [`PluginActionOutcome::Ticked`] (`{}` answer) and disables while busy.
pub fn plugin_actions_button(
    style: PluginActionsStyle,
    items: impl Fn() -> Vec<PluginActionChoice> + Copy + 'static,
    on_pick: RunPluginActionFn,
    placement: impl Fn() -> Placement + Copy + 'static,
    align: Align,
    open_out: Option<Signal<bool>>,
    test_id: &'static str,
) -> AnyElement {
    when(
        move || !items().is_empty(),
        move || {
            let open = open_out.unwrap_or_else(|| signal(false));
            let busy = signal(false);
            let ticked = signal(false);
            let on_pick = stored(on_pick.clone());

            let run_picked = move |key: &str| {
                if busy.get_untracked() {
                    return;
                }
                busy.set(true);
                let on_done: PluginActionDoneFn = Rc::new(move |outcome| {
                    let _ = busy.try_set(false);
                    if outcome == PluginActionOutcome::Ticked {
                        let _ = ticked.try_set(true);
                        spawn(async move {
                            timer(TICK_LASTS).await;
                            let _ = ticked.try_set(false);
                        });
                    }
                });
                on_pick.with(|f| f(key, on_done));
            };

            let menu_items = move || to_menu_items(&items());
            let name = || tr("app.plugins_actions.actions");
            let glyph = move || {
                if ticked.get() { Icon::Check } else { Icon::Sparkles }
            };
            let glyph_color = move || {
                if ticked.get() {
                    paint::LIVE()
                } else if open.get() {
                    theme().foreground
                } else {
                    theme().muted_foreground
                }
            };

            let (side, icon_size, radius) = match style {
                PluginActionsStyle::Toolbar => (room::small(), 16.0, paint::CORNER_SM()),
                PluginActionsStyle::Message => (message_act_side(), 15.0, paint::CORNER_SM()),
                PluginActionsStyle::SelectionPill => (30.0, 14.0, paint::CORNER_MD()),
            };
            let face = dynamic(move || match busy.get() {
                true => status::ring_with(glyph_color, icon_size).into_element(),
                false => icon_of(glyph, icon_size).into_element(),
            });
            let slop = if room::fingers() { ((room::touch_target() - side) / 2.0).max(0.0) } else { 0.0 };

            if !is_desktop() {
                let trigger = view()
                    .size(px(side))
                    .when(slop > 0.0, |v| v.hit_slop(EdgeInsets::all(px(slop))))
                    .items_center()
                    .justify_center()
                    .rounded(radius)
                    .when(style == PluginActionsStyle::SelectionPill, |v| {
                        v.border_1().border_color(paint::BORDER).bg(paint::CARD).shadow_lg()
                    })
                    .text_color(glyph_color)
                    .child(face);
                return system_menu(name, menu_items, run_picked, trigger)
                    .disabled(move || busy.get())
                    .on_shown(move |shown: &bool| open.set(*shown))
                    .test_id(test_id)
                    .into_element();
            }

            let trigger = small_button_sized(side, name, Placement::Bottom)
                .rounded(radius)
                .when(style == PluginActionsStyle::SelectionPill, |b| {
                    b.border_1().border_color(paint::BORDER).bg(paint::CARD).shadow_lg()
                })
                .text_color(glyph_color)
                .style_when(move || open.get(), |s| s.bg(paint::MUTED).text_color(paint::FOREGROUND))
                .disabled(move || busy.get())
                .test_id(test_id)
                .child(face);
            let trigger = match style {
                PluginActionsStyle::Toolbar => trigger.nav_focus_in_scope_when(
                    0,
                    60,
                    false,
                    move || !busy.get(),
                    move || {
                        open.set(true);
                        true
                    },
                ),
                PluginActionsStyle::Message | PluginActionsStyle::SelectionPill => trigger,
            };
            anchored_menu_placed(menu_items, open, placement, align, run_picked, trigger).into_element()
        },
    )
    .into_element()
}

#[cfg(test)]
mod tests {
    use nsh_core::{
        geometry::{Points, Size},
        platform::Os,
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;

    fn sample_choices() -> Vec<PluginActionChoice> {
        vec![
            PluginActionChoice {
                key: "reader:read".into(),
                label: "Read aloud".into(),
                icon: Icon::Sparkles,
                symbol: "sparkles",
            },
            PluginActionChoice {
                key: "helper:explain".into(),
                label: "Explain this".into(),
                icon: Icon::File,
                symbol: "doc.text",
            },
        ]
    }

    #[test]
    fn plugin_actions_button_hidden_when_empty_opens_menu_and_invokes_picked_action() -> Result<(), String> {
        #[component]
        fn ActionsBench() -> impl IntoElement {
            let items = signal(Vec::<PluginActionChoice>::new());
            let picked = signal(String::new());
            let on_pick: RunPluginActionFn = Rc::new(move |key, on_done| {
                picked.set(key.to_owned());
                on_done(PluginActionOutcome::Ticked);
            });
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .size_full()
                    .p_4()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .test_id("populate-actions")
                            .on_press(move || items.set(sample_choices()))
                            .child(text("Populate")),
                    )
                    .child(plugin_actions_button(
                        PluginActionsStyle::Toolbar,
                        move || items.get(),
                        on_pick.clone(),
                        || Placement::Bottom,
                        Align::Start,
                        None,
                        "test-actions",
                    ))
                    .child(text(move || format!("picked:{}", picked.get())))
            })
        }

        let mut cfg = EngineConfig::new(Root::of::<ActionsBench>());
        cfg.environment.os = Os::MacOs;
        cfg.viewport = Size::new(Points(640.0), Points(480.0));
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("id:populate-actions")?;
        assert!(app.screen().layout("id:test-actions")?.is_none(), "button must be absent when there are no actions");

        app.press("id:populate-actions")?;
        app.wait_for("id:test-actions")?;
        app.press("id:test-actions")?;
        app.wait_for("text:Read aloud")?;
        app.wait_for("text:Explain this")?;

        app.press("text:Read aloud")?;
        app.wait_for("text:picked:reader:read")?;
        Ok(())
    }

    #[test]
    fn selection_actions_popover_opens_away_from_selection_on_phone_width() -> Result<(), String> {
        #[component]
        fn PlacementBench() -> impl IntoElement {
            let above = signal(true);
            let on_pick: RunPluginActionFn = Rc::new(|_, on_done| on_done(PluginActionOutcome::Done));
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let sel_top = move || if above.get() { 260.0_f32 } else { 20.0_f32 };
                let sel_bottom = move || sel_top() + 40.0;
                let bar_top = move || if above.get() { sel_top() - 38.0 } else { sel_bottom() + 8.0 };
                view()
                    .size_full()
                    .relative()
                    .child(
                        nsh_base::button()
                            .test_id("flip-placement")
                            .on_press(move || above.update(|v| *v = !*v))
                            .child(text("Flip")),
                    )
                    .child(
                        view()
                            .test_id("mock-selection")
                            .absolute()
                            .left(px(16.0))
                            .top(move || px(sel_top()))
                            .w(px(358.0))
                            .h(px(40.0)),
                    )
                    .child(view().absolute().left(px(140.0)).top(move || px(bar_top())).child(plugin_actions_button(
                        PluginActionsStyle::SelectionPill,
                        sample_choices,
                        on_pick.clone(),
                        move || if above.get() { Placement::Top } else { Placement::Bottom },
                        Align::End,
                        None,
                        "sel-actions-placement",
                    )))
            })
        }

        let mut cfg = EngineConfig::new(Root::of::<PlacementBench>());
        cfg.environment.os = Os::MacOs;
        cfg.viewport = Size::new(Points(390.0), Points(844.0));
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("id:sel-actions-placement")?;

        // 1. Bar above selection -> menu opens upward (`Placement::Top`), strictly above selection.
        app.press("id:sel-actions-placement")?;
        app.wait_for("text:Read aloud")?;
        let sel = app.screen().layout("id:mock-selection")?.expect("selection bounds").bounds;
        let item = app.screen().layout("text:Explain this")?.expect("menu item bounds").bounds;
        assert!(
            item.bottom().0 <= sel.top().0,
            "menu opened above must not cover selection: item={item:?}, sel={sel:?}"
        );

        // Close and flip to selection near top edge -> bar below selection, menu opens downward.
        app.press("text:Read aloud")?;
        app.wait_for_gone("text:Explain this", Duration::from_secs(2))?;
        app.press("id:flip-placement")?;
        app.settle();
        app.press("id:sel-actions-placement")?;
        app.wait_for("text:Read aloud")?;
        let sel = app.screen().layout("id:mock-selection")?.expect("selection bounds").bounds;
        let item = app.screen().layout("text:Read aloud")?.expect("menu item bounds").bounds;
        assert!(
            item.top().0 >= sel.bottom().0,
            "menu opened below must not cover selection: item={item:?}, sel={sel:?}"
        );
        Ok(())
    }
}
