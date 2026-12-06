use nsh_base::{MenuButtonItem, PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use super::menu::{card, heading, row, tick};
use crate::ui::{
    button::{Size, Variant, button, system_menu},
    chip::{role_agent_chip, role_agent_spoken},
    icons::{Icon, icon},
    text::{STRONG, Type, label},
    tokens,
};

const CARD_W: f32 = 240.0;
const LIST_MAX_H: f32 = 260.0;

/// One installed agent available to power a leading `@role` in the Line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleAgentChoice {
    pub key: SharedString,
    pub name: SharedString,
    /// Optional quiet note shown beside the name (for example `"Auto"` or `"Main"`).
    pub note: SharedString,
    pub chosen: bool,
}

/// Quiet inline routing bar shown at the top of the Line when a draft starts with `@role`.
/// Aligns with the editor spine, mirrors [`crate::ui::chip::agent_chip`], opens an upward
/// [`super::menu`] card on desktop and the system menu on mobile, and separates from the editor
/// with a subtle hairline.
pub struct RoleRouteBar<Handle, Agent, Auto, Choices, Pick, Settings> {
    pub handle: Handle,
    pub agent: Agent,
    pub is_auto: Auto,
    pub choices: Choices,
    pub on_pick: Pick,
    pub on_open_settings: Settings,
}

impl<Handle, Agent, Auto, Choices, Pick, Settings> RoleRouteBar<Handle, Agent, Auto, Choices, Pick, Settings>
where
    Handle: Fn() -> SharedString + Copy + 'static,
    Agent: Fn() -> Option<SharedString> + Copy + 'static,
    Auto: Fn() -> bool + Copy + 'static,
    Choices: Fn() -> Vec<RoleAgentChoice> + Copy + 'static,
    Pick: Fn(&SharedString) + Copy + 'static,
    Settings: Fn() + Copy + 'static,
{
    pub fn build(self) -> AnyElement {
        let Self { handle, agent, is_auto, choices, on_pick, on_open_settings } = self;
        let has_agent = computed(move || agent().is_some());
        dynamic(move || {
            if !has_agent.get() {
                return untracked(|| missing_agent_bar(handle, on_open_settings));
            }
            untracked(|| {
                let agent_name = move || agent().unwrap_or_default();
                let picker = if !is_desktop() {
                    let chip = role_agent_chip(handle, agent_name, is_auto, || false);
                    let spoken = role_agent_spoken(handle, agent_name, is_auto);
                    let items = move || role_agent_items(&handle(), &choices());
                    let take = move |id: &str| on_pick(&SharedString::from(id.to_owned()));
                    system_menu(spoken, items, take, chip).flex_shrink(1.0).min_w(px(0.0)).into_element()
                } else {
                    let listed = signal(false);
                    let chip = role_agent_chip(handle, agent_name, is_auto, move || listed.get());
                    let choice_row = move |choice: ReadSignal<RoleAgentChoice>, _| {
                        let key = choice.with_untracked(|c| c.key.clone());
                        let logo = choice.with_untracked(|c| Icon::of_agent(&c.name));
                        let chosen = move || choice.with(|c| c.chosen);
                        let name = move || choice.with(|c| c.name.clone());
                        let note = move || choice.with(|c| c.note.clone());
                        let spoken = move || {
                            let (n, note, is_chosen) = choice.with(|c| (c.name.clone(), c.note.clone(), c.chosen));
                            let mut parts = vec![n.to_string()];
                            if !note.is_empty() {
                                parts.push(note.to_string());
                            }
                            if is_chosen {
                                parts.push("chosen".to_owned());
                            }
                            Some(SharedString::from(parts.join(", ")))
                        };
                        row()
                            .selected(chosen)
                            .style_when(chosen, |s| s.bg(|| theme().muted))
                            .active(|s| s.bg(|| theme().border.opacity(0.45)))
                            .accessibility_label(spoken)
                            .on_press(move || {
                                listed.set(false);
                                on_pick(&key);
                            })
                            .child(
                                view()
                                    .size(px(18.0))
                                    .flex_shrink_0()
                                    .items_center()
                                    .justify_center()
                                    .text_color(|| theme().foreground)
                                    .child(icon(logo, 15.0)),
                            )
                            .child(
                                label(name, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1).style_with(
                                    move |s| {
                                        if chosen() {
                                            s.font_weight(STRONG).text_color(|| theme().foreground)
                                        } else {
                                            s.font_weight(FontWeight::NORMAL).text_color(|| theme().foreground)
                                        }
                                    },
                                ),
                            )
                            .child(when(
                                move || !note().is_empty(),
                                move || {
                                    label(note, Type::Micro).flex_shrink_0().text_color(|| theme().muted_foreground)
                                },
                            ))
                            .child(tick(15.0, chosen))
                    };
                    let list = move || {
                        let title = move || SharedString::from(format!("Agent for @{}", handle()));
                        let rows = scroll()
                            .max_h(px(LIST_MAX_H))
                            .label(title)
                            .child(view().gap_0p5().child(each(choices, |c: &RoleAgentChoice| c.key.clone(), choice_row)));
                        card(CARD_W)
                            .test_id("role-agent-picker")
                            .child(view().gap_0p5().child(heading(title)).child(rows))
                    };
                    super::motion::animate_popover(
                        popover()
                            .open(move || Some(listed.get()))
                            .on_open_change(move |event: &PopoverEvent| {
                                if let PopoverEvent::OpenChange(open, _) = event {
                                    listed.set(*open);
                                }
                            })
                            .placement(Placement::Top)
                            .align(Align::Start)
                            .offset(px(8.0))
                            .margin(px(tokens::MARGIN))
                            .trigger(chip)
                            .child(dynamic(list)),
                        Placement::Top,
                        Align::Start,
                    )
                    .into_element()
                };

                let prefix = view()
                    .flex_row()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .child(
                        label(move || SharedString::from(format!("@{}", handle())), Type::Meta)
                            .font_weight(STRONG)
                            .text_color(|| theme().foreground),
                    )
                    .child(label("via", Type::Meta).text_color(|| theme().muted_foreground));

                let destination = view()
                    .flex_row()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .items_center()
                    .gap_1()
                    .child(label("\u{00b7}", Type::Meta).flex_shrink_0().text_color(|| theme().muted_foreground.opacity(0.65)))
                    .child(
                        label("Right pane", Type::Meta)
                            .number_of_lines(1)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .text_color(|| theme().muted_foreground),
                    );

                view()
                    .gap_1p5()
                    .test_id("role-route-pill")
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_0p5()
                            .px_3()
                            .min_w(px(0.0))
                            .child(prefix)
                            .child(picker)
                            .child(destination),
                    )
                    .child(hairline())
                    .into_element()
            })
        })
        .into_element()
    }
}

fn missing_agent_bar(
    handle: impl Fn() -> SharedString + Copy + 'static,
    on_open_settings: impl Fn() + Copy + 'static,
) -> AnyElement {
    view()
        .gap_1p5()
        .test_id("role-route-pill")
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .min_w(px(0.0))
                .child(
                    label(move || SharedString::from(format!("No agent installed for @{}", handle())), Type::Meta)
                        .number_of_lines(1)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .text_color(|| theme().muted_foreground),
                )
                .child(button(Variant::Default, Size::Sm, "Open Settings").on_press(on_open_settings)),
        )
        .child(hairline())
        .into_element()
}

fn hairline() -> View {
    view().mx_3().h(px(1.0)).bg(|| theme().border.opacity(0.55))
}

/// The role's agent choices as the system menu shows them on phones and tablets.
fn role_agent_items(handle: &str, choices: &[RoleAgentChoice]) -> Vec<MenuButtonItem> {
    let item = |choice: &RoleAgentChoice| {
        let item = MenuButtonItem::new(choice.key.clone(), choice.name.clone()).checked(choice.chosen);
        if choice.note.is_empty() { item } else { item.subtitle(choice.note.clone()) }
    };
    vec![MenuButtonItem::section(format!("Agent for @{handle}"), choices.iter().map(item)).single_selection(true)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_menu_lists_role_agents_in_one_single_selection_section() {
        let choices = [
            RoleAgentChoice { key: "claude".into(), name: "Claude Code".into(), note: "Auto".into(), chosen: true },
            RoleAgentChoice { key: "codex".into(), name: "Codex".into(), note: "Main".into(), chosen: false },
            RoleAgentChoice { key: "gemini".into(), name: "Gemini CLI".into(), note: "".into(), chosen: false },
        ];
        let [section] = role_agent_items("reviewer", &choices).try_into().expect("one section");
        assert_eq!(section.label, "Agent for @reviewer");
        assert!(section.inline && section.single_selection);
        assert_eq!(
            section.items.iter().map(|i| i.checked).collect::<Vec<_>>(),
            [Some(true), Some(false), Some(false)]
        );
        assert_eq!(section.items[0].subtitle.as_deref(), Some("Auto"));
        assert_eq!(section.items[1].subtitle.as_deref(), Some("Main"));
        assert_eq!(section.items[2].subtitle.as_deref(), None);
    }

    #[component]
    fn RoleRouteBench() -> impl IntoElement {
        let chosen = signal(SharedString::from("claude"));
        let auto = signal(true);
        let content = move || {
            let choices = move || {
                let current = chosen.get();
                let is_auto = auto.get();
                vec![
                    RoleAgentChoice {
                        key: "claude".into(),
                        name: "Claude Code".into(),
                        note: if current == "claude" && is_auto { "Auto".into() } else { SharedString::default() },
                        chosen: current == "claude",
                    },
                    RoleAgentChoice {
                        key: "codex".into(),
                        name: "Codex".into(),
                        note: "Main".into(),
                        chosen: current == "codex",
                    },
                ]
            };
            let agent = move || {
                let current = chosen.get();
                Some(if current == "codex" { SharedString::from("Codex") } else { SharedString::from("Claude Code") })
            };
            let bar = RoleRouteBar {
                handle: || "reviewer".into(),
                agent,
                is_auto: move || auto.get(),
                choices,
                on_pick: move |key: &SharedString| {
                    chosen.set(key.clone());
                    auto.set(false);
                },
                on_open_settings: || {},
            }
            .build();
            view().size_full().justify_end().p_4().child(bar)
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn desktop_role_route_picker_opens_upward_switches_agent_and_clears_auto() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<RoleRouteBench>());
        config.environment.os = Os::Windows;
        config.viewport = nsh_core::Size { width: px(640.0), height: px(400.0) };
        let mut app = Headless::start(config).unwrap();

        app.wait_for("id:role-route-pill").unwrap();
        let trigger_query = "label:Agent for @reviewer: Claude Code (Auto)";
        app.wait_for(trigger_query).unwrap();
        let trigger_bounds = app.screen().layout(trigger_query).unwrap().unwrap().bounds;
        assert!(trigger_bounds.size.height.0 <= 30.0, "inline desktop chip stays compact: {trigger_bounds:?}");

        app.press(trigger_query).unwrap();
        app.wait_for("id:role-agent-picker").unwrap();
        let picker_bounds = app.screen().layout("id:role-agent-picker").unwrap().unwrap().bounds;
        assert!(
            picker_bounds.origin.y.0 + picker_bounds.size.height.0 <= trigger_bounds.origin.y.0 + 1.0,
            "popover opens upward above the trigger: picker={picker_bounds:?} trigger={trigger_bounds:?}"
        );

        app.wait_for("label:Claude Code, Auto, chosen").unwrap();
        app.wait_for("label:Codex, Main").unwrap();
        app.press("label:Codex, Main").unwrap();
        app.wait_for_gone("id:role-agent-picker", std::time::Duration::from_secs(2)).unwrap();
        app.wait_for("label:Agent for @reviewer: Codex").unwrap();
    }

    #[component]
    fn MissingAgentBench() -> impl IntoElement {
        let opened = signal(false);
        let content = move || {
            let bar = RoleRouteBar {
                handle: || "reviewer".into(),
                agent: || None,
                is_auto: || false,
                choices: Vec::<RoleAgentChoice>::new,
                on_pick: |_: &SharedString| {},
                on_open_settings: move || opened.set(true),
            }
            .build();
            view()
                .size_full()
                .p_4()
                .child(bar)
                .child(when(move || opened.get(), || label("Opened settings", Type::Meta)))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn missing_agent_state_offers_settings_action() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<MissingAgentBench>());
        config.environment.os = Os::Windows;
        config.viewport = nsh_core::Size { width: px(640.0), height: px(300.0) };
        let mut app = Headless::start(config).unwrap();

        app.wait_for("text:/No agent installed for @reviewer/").unwrap();
        app.press("text:Open Settings").unwrap();
        app.wait_for("text:Opened settings").unwrap();
    }
}
