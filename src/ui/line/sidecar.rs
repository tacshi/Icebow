//! Quiet minimal 2-chip inline route bar shown at the top of the Line when a draft starts with
//! `@provider`: `[Model ▾]` (with Effort tucked inside its popover) and `[Read-only ▾]` (with
//! Context mode tucked inside its popover).

use std::rc::Rc;

use icebow_proto::{SidecarAccess, SidecarContextMode};
use nsh_base::{MenuButtonItem, PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use super::menu::{card, heading, row, tick};
use crate::{
    keybindings::{NavZone, focus_scope},
    ui::{
        button::{NavFocusable, hint_with_detail, system_menu},
        chip::sidecar_option_chip,
        icons::{Icon, icon, icon_of},
        text::{STRONG, Type, label},
        tokens::{self, Ink},
    },
};

const CARD_W: f32 = 248.0;
const LIST_MAX_H: f32 = 280.0;
const MODEL_LIST_MAX_H: f32 = 200.0;
const EFFORT_LIST_MAX_H: f32 = 160.0;

/// One selectable model or effort option inside the `@provider` Model popover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarOptionChoice {
    pub key: SharedString,
    pub name: SharedString,
    pub about: SharedString,
    pub chosen: bool,
}

const ACCESS_ITEMS: [(SidecarAccess, &str, &str); 2] = [
    (SidecarAccess::ReadOnly, "Read-only", "Inspect files and diffs only"),
    (SidecarAccess::Workspace, "Workspace", "Can edit files and run commands"),
];

const CONTEXT_ITEMS: [(SidecarContextMode, &str, &str); 4] = [
    (SidecarContextMode::Auto, "Auto", "Diff when dirty, repo when clean"),
    (SidecarContextMode::DiffAndGoal, "Diff + Goal", "Git diff and session goal"),
    (SidecarContextMode::RepoOnly, "Repo only", "Workspace folders only"),
    (SidecarContextMode::RecentSummary, "Recent summary", "Bounded parent chat recap"),
];

/// Quiet 2-chip inline routing bar shown at the top of the Line when a draft starts with
/// `@provider`.
pub struct SidecarRouteBar<
    Handle,
    Agent,
    ModelLabel,
    Models,
    Efforts,
    Access,
    Context,
    Remote,
    PickModel,
    PickEffort,
    PickAccess,
    PickContext,
> {
    pub handle: Handle,
    pub agent_name: Agent,
    pub model_label: ModelLabel,
    pub models: Models,
    pub efforts: Efforts,
    pub access: Access,
    pub context_mode: Context,
    /// When set, names the paired computer running this sidecar and whether access is locked to
    /// `ReadOnly` (true for cross-host sidecars bound to a session on another computer).
    pub remote: Remote,
    pub on_pick_model: PickModel,
    pub on_pick_effort: PickEffort,
    pub on_pick_access: PickAccess,
    pub on_pick_context: PickContext,
}

impl<
    Handle,
    Agent,
    ModelLabel,
    Models,
    Efforts,
    Access,
    Context,
    Remote,
    PickModel,
    PickEffort,
    PickAccess,
    PickContext,
>
    SidecarRouteBar<
        Handle,
        Agent,
        ModelLabel,
        Models,
        Efforts,
        Access,
        Context,
        Remote,
        PickModel,
        PickEffort,
        PickAccess,
        PickContext,
    >
where
    Handle: Fn() -> SharedString + Copy + 'static,
    Agent: Fn() -> SharedString + Copy + 'static,
    ModelLabel: Fn() -> SharedString + Copy + 'static,
    Models: Fn() -> Vec<SidecarOptionChoice> + Copy + 'static,
    Efforts: Fn() -> Vec<SidecarOptionChoice> + Copy + 'static,
    Access: Fn() -> SidecarAccess + Copy + 'static,
    Context: Fn() -> SidecarContextMode + Copy + 'static,
    Remote: Fn() -> Option<(SharedString, bool)> + Copy + 'static,
    PickModel: Fn(Option<&str>) + Copy + 'static,
    PickEffort: Fn(Option<&str>) + Copy + 'static,
    PickAccess: Fn(SidecarAccess) + Copy + 'static,
    PickContext: Fn(SidecarContextMode) + Copy + 'static,
{
    pub fn build(self) -> AnyElement {
        let Self {
            handle,
            agent_name,
            model_label,
            models,
            efforts,
            access,
            context_mode,
            remote,
            on_pick_model,
            on_pick_effort,
            on_pick_access,
            on_pick_context,
        } = self;

        let prefix = view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .child(
                view()
                    .size(px(16.0))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .text_color(|| theme().foreground)
                    .child(icon_of(move || Icon::of_agent(&agent_name()), 14.0)),
            )
            .child(
                label(move || SharedString::from(format!("@{}", handle())), Type::Meta)
                    .font_weight(STRONG)
                    .text_color(|| theme().foreground),
            );

        let has_model_menu = computed(move || !models().is_empty() || !efforts().is_empty());
        let model_picker = when(
            move || has_model_menu.get(),
            move || build_model_picker(handle, model_label, models, efforts, on_pick_model, on_pick_effort),
        );

        let read_only_locked = move || remote().is_some_and(|(_, locked)| locked);
        let access_picker =
            build_access_picker(handle, access, context_mode, read_only_locked, on_pick_access, on_pick_context);

        let dest_text = move || match remote() {
            Some((computer, _)) if !computer.is_empty() => {
                SharedString::from(format!("{computer} \u{00b7} Right pane"))
            }
            _ => SharedString::from("Right pane"),
        };
        let destination = view().flex_row().flex_shrink(1.0).min_w(px(0.0)).items_center().gap_1().child(dot()).child(
            label(dest_text, Type::Meta)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_color(|| theme().muted_foreground),
        );

        let route = view()
            .flex_row()
            .items_center()
            .gap_0p5()
            .px_3()
            .min_w(px(0.0))
            .child(prefix)
            .child(when(move || has_model_menu.get(), dot))
            .child(model_picker)
            .child(dot())
            .child(access_picker)
            .child(destination);
        let bar = view().test_id("sidecar-route-pill");
        if super::afloat() {
            super::afloat_surface(bar.py_1p5().rounded_full().child(route)).into_element()
        } else {
            bar.gap_1p5().child(route).child(hairline()).into_element()
        }
    }
}

fn dot() -> View {
    view()
        .flex_shrink_0()
        .px_0p5()
        .child(label("\u{00b7}", Type::Meta).text_color(|| theme().muted_foreground.opacity(0.65)))
}

fn hairline() -> View {
    view().mx_3().h(px(1.0)).bg(|| theme().border.opacity(0.55))
}

fn section_rule() -> View {
    view().h(px(1.0)).mx_1p5().my_1().bg(|| theme().border.opacity(0.55))
}

fn access_chip_text(access: SidecarAccess, context: SidecarContextMode) -> SharedString {
    match context {
        SidecarContextMode::Auto => SharedString::from(access.label()),
        SidecarContextMode::DiffAndGoal => SharedString::from(format!("{} \u{00b7} Diff", access.label())),
        SidecarContextMode::RepoOnly => SharedString::from(format!("{} \u{00b7} Repo", access.label())),
        SidecarContextMode::RecentSummary => SharedString::from(format!("{} \u{00b7} Summary", access.label())),
    }
}

fn build_model_picker(
    handle: impl Fn() -> SharedString + Copy + 'static,
    model_label: impl Fn() -> SharedString + Copy + 'static,
    models: impl Fn() -> Vec<SidecarOptionChoice> + Copy + 'static,
    efforts: impl Fn() -> Vec<SidecarOptionChoice> + Copy + 'static,
    on_pick_model: impl Fn(Option<&str>) + Copy + 'static,
    on_pick_effort: impl Fn(Option<&str>) + Copy + 'static,
) -> AnyElement {
    let spoken = move || SharedString::from(format!("Model for @{}: {}", handle(), model_label()));
    if !is_desktop() {
        let chip = sidecar_option_chip(model_label, spoken, || false);
        let items = move || model_menu_items(&models(), &efforts());
        let take = move |id: &str| {
            if let Some(val) = id.strip_prefix("model:") {
                on_pick_model((!val.is_empty()).then_some(val));
            } else if let Some(val) = id.strip_prefix("effort:") {
                on_pick_effort((!val.is_empty()).then_some(val));
            }
        };
        return system_menu(spoken, items, take, chip)
            .test_id("sidecar-model-chip")
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .into_element();
    }

    let listed = signal(false);
    let chip = sidecar_option_chip(model_label, spoken, move || listed.get())
        .test_id("sidecar-model-chip")
        .child(
            hint_with_detail(model_label, SharedString::default, Placement::Top, Some("sidecar-model-chip-tooltip"))
                .disabled(move || listed.get() || model_label().is_empty()),
        )
        .nav_focus_scoped(NavZone::Session, 1, 60, false, move || {
            listed.update(|open| *open = !*open);
            true
        });
    let option_row = move |choice: ReadSignal<SidecarOptionChoice>, is_effort: bool| {
        let key = choice.with_untracked(|c| c.key.clone());
        let key_nav = key.clone();
        let chosen = move || choice.with(|c| c.chosen);
        let initial_chosen = untracked(chosen);
        let name = move || choice.with(|c| c.name.clone());
        let about = move || choice.with(|c| c.about.clone());
        let spoken_row = move || {
            let (n, is_chosen) = choice.with(|c| (c.name.clone(), c.chosen));
            Some(if is_chosen { SharedString::from(format!("{n}, chosen")) } else { n })
        };
        let mut item = row()
            .selected(chosen)
            .style_when(chosen, |s| s.bg(|| tokens::ink(Ink::Selection)))
            .active(|s| s.bg(|| theme().border.opacity(0.45)))
            .accessibility_label(spoken_row)
            .on_press(move || {
                listed.set(false);
                let picked = (!key.is_empty()).then_some(key.as_str());
                if is_effort {
                    on_pick_effort(picked);
                } else {
                    on_pick_model(picked);
                }
            })
            .nav_focus_scoped(
                NavZone::Session,
                if is_effort { 1 } else { 0 },
                0,
                !is_effort && initial_chosen,
                move || {
                    listed.set(false);
                    let picked = (!key_nav.is_empty()).then_some(key_nav.as_str());
                    if is_effort {
                        on_pick_effort(picked);
                    } else {
                        on_pick_model(picked);
                    }
                    true
                },
            )
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(label(name, Type::Step).number_of_lines(1).style_with(move |s| {
                        if chosen() {
                            s.font_weight(STRONG).text_color(|| theme().foreground)
                        } else {
                            s.font_weight(FontWeight::NORMAL).text_color(|| theme().foreground)
                        }
                    }))
                    .child(when(
                        move || !about().is_empty(),
                        move || label(about, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground),
                    )),
            )
            .child(tick(15.0, chosen));
        if !is_effort {
            item = item.child(hint_with_detail(name, about, Placement::Top, Some("sidecar-model-row-tooltip")));
        }
        item
    };

    let list = move || {
        let has_models = !models().is_empty();
        let has_efforts = !efforts().is_empty();
        let model_max_h = if has_efforts { MODEL_LIST_MAX_H } else { LIST_MAX_H };
        let body = view()
            .gap_0p5()
            .child(when(
                move || has_models,
                move || {
                    view().gap_0p5().child(heading("Model")).child(
                        scroll().max_h(px(model_max_h)).label("Model").child(view().gap_0p5().child(each(
                            models,
                            |c: &SidecarOptionChoice| c.key.clone(),
                            move |c, _| option_row(c, false),
                        ))),
                    )
                },
            ))
            .child(when(move || has_models && has_efforts, section_rule))
            .child(when(
                move || has_efforts,
                move || {
                    view().gap_0p5().child(heading("Reasoning effort")).child(
                        scroll().max_h(px(EFFORT_LIST_MAX_H)).label("Reasoning effort").child(view().gap_0p5().child(
                            each(efforts, |c: &SidecarOptionChoice| c.key.clone(), move |c, _| option_row(c, true)),
                        )),
                    )
                },
            ));
        card(CARD_W).test_id("sidecar-model-picker").child(body)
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
            .child(focus_scope(
                NavZone::Session,
                move || listed.get(),
                true,
                Some(Rc::new(move || {
                    listed.set(false);
                    true
                })),
                move || dynamic(list),
            )),
        Placement::Top,
        Align::Start,
    )
    .into_element()
}

fn build_access_picker(
    handle: impl Fn() -> SharedString + Copy + 'static,
    access: impl Fn() -> SidecarAccess + Copy + 'static,
    context_mode: impl Fn() -> SidecarContextMode + Copy + 'static,
    read_only_locked: impl Fn() -> bool + Copy + 'static,
    on_pick_access: impl Fn(SidecarAccess) + Copy + 'static,
    on_pick_context: impl Fn(SidecarContextMode) + Copy + 'static,
) -> AnyElement {
    let effective_access = move || if read_only_locked() { SidecarAccess::ReadOnly } else { access() };
    let text = move || access_chip_text(effective_access(), context_mode());
    let spoken = move || {
        SharedString::from(format!(
            "Permissions and context for @{}: {}, {}",
            handle(),
            effective_access().label(),
            context_mode().label()
        ))
    };
    if !is_desktop() {
        let chip = sidecar_option_chip(text, spoken, || false);
        let items = move || access_menu_items(effective_access(), context_mode(), read_only_locked());
        let take = move |id: &str| {
            if let Some(raw) = id.strip_prefix("access:")
                && let Some(parsed) = SidecarAccess::parse(raw)
                && (!read_only_locked() || parsed == SidecarAccess::ReadOnly)
            {
                on_pick_access(parsed);
            } else if let Some(raw) = id.strip_prefix("context:")
                && let Some(parsed) = SidecarContextMode::parse(raw)
            {
                on_pick_context(parsed);
            }
        };
        return system_menu(spoken, items, take, chip)
            .test_id("sidecar-access-chip")
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .into_element();
    }

    let listed = signal(false);
    let chip = sidecar_option_chip(text, spoken, move || listed.get()).test_id("sidecar-access-chip").nav_focus_scoped(
        NavZone::Session,
        1,
        65,
        false,
        move || {
            listed.update(|open| *open = !*open);
            true
        },
    );
    let list = move || {
        let locked = read_only_locked();
        let access_choices: Vec<(SidecarAccess, &str, &str)> = if locked {
            vec![(SidecarAccess::ReadOnly, "Read-only", "Cross-computer sidecar (read-only)")]
        } else {
            ACCESS_ITEMS.to_vec()
        };
        let access_rows = access_choices.into_iter().enumerate().map(move |(idx, (mode, title, about))| {
            let chosen = move || effective_access() == mode;
            let initial_chosen = untracked(chosen);
            let glyph = if mode == SidecarAccess::ReadOnly { Icon::Eye } else { Icon::Edit };
            row()
                .selected(chosen)
                .style_when(chosen, |s| s.bg(|| tokens::ink(Ink::Selection)))
                .active(|s| s.bg(|| theme().border.opacity(0.45)))
                .accessibility_label(move || {
                    Some(SharedString::from(if chosen() { format!("{title}, chosen") } else { title.to_owned() }))
                })
                .on_press(move || {
                    listed.set(false);
                    on_pick_access(mode);
                })
                .nav_focus_scoped(NavZone::Session, idx as u8, 0, initial_chosen, move || {
                    listed.set(false);
                    on_pick_access(mode);
                    true
                })
                .child(
                    view()
                        .size(px(16.0))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .text_color(|| theme().muted_foreground)
                        .child(icon(glyph, 13.0)),
                )
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(label(title, Type::Step).number_of_lines(1).style_with(move |s| {
                            if chosen() {
                                s.font_weight(STRONG).text_color(|| theme().foreground)
                            } else {
                                s.font_weight(FontWeight::NORMAL).text_color(|| theme().foreground)
                            }
                        }))
                        .child(label(about, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground)),
                )
                .child(tick(15.0, chosen))
        });

        let context_rows = CONTEXT_ITEMS.into_iter().enumerate().map(move |(idx, (mode, title, about))| {
            let chosen = move || context_mode() == mode;
            row()
                .selected(chosen)
                .style_when(chosen, |s| s.bg(|| tokens::ink(Ink::Selection)))
                .active(|s| s.bg(|| theme().border.opacity(0.45)))
                .accessibility_label(move || {
                    Some(SharedString::from(if chosen() { format!("{title}, chosen") } else { title.to_owned() }))
                })
                .on_press(move || {
                    listed.set(false);
                    on_pick_context(mode);
                })
                .nav_focus_scoped(NavZone::Session, (idx + 10) as u8, 0, false, move || {
                    listed.set(false);
                    on_pick_context(mode);
                    true
                })
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(label(title, Type::Step).number_of_lines(1).style_with(move |s| {
                            if chosen() {
                                s.font_weight(STRONG).text_color(|| theme().foreground)
                            } else {
                                s.font_weight(FontWeight::NORMAL).text_color(|| theme().foreground)
                            }
                        }))
                        .child(label(about, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground)),
                )
                .child(tick(15.0, chosen))
        });

        let body = view()
            .gap_0p5()
            .child(heading("Access"))
            .children(access_rows)
            .child(section_rule())
            .child(heading("Context packed"))
            .children(context_rows);

        card(CARD_W)
            .test_id("sidecar-access-picker")
            .child(scroll().max_h(px(LIST_MAX_H)).label("Access and context").child(body))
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
            .child(focus_scope(
                NavZone::Session,
                move || listed.get(),
                true,
                Some(Rc::new(move || {
                    listed.set(false);
                    true
                })),
                move || dynamic(list),
            )),
        Placement::Top,
        Align::Start,
    )
    .into_element()
}

fn model_menu_items(models: &[SidecarOptionChoice], efforts: &[SidecarOptionChoice]) -> Vec<MenuButtonItem> {
    let mut sections = Vec::new();
    if !efforts.is_empty() {
        sections.push(
            MenuButtonItem::section(
                "Reasoning effort",
                efforts.iter().map(|c| {
                    let item = MenuButtonItem::new(format!("effort:{}", c.key), c.name.clone()).checked(c.chosen);
                    if c.about.is_empty() { item } else { item.subtitle(c.about.clone()) }
                }),
            )
            .single_selection(true),
        );
    }
    if !models.is_empty() {
        sections.push(
            MenuButtonItem::section(
                "Model",
                models.iter().map(|c| {
                    let item = MenuButtonItem::new(format!("model:{}", c.key), c.name.clone()).checked(c.chosen);
                    if c.about.is_empty() { item } else { item.subtitle(c.about.clone()) }
                }),
            )
            .single_selection(true),
        );
    }
    sections
}

fn access_menu_items(
    access: SidecarAccess,
    context: SidecarContextMode,
    read_only_locked: bool,
) -> Vec<MenuButtonItem> {
    let access_choices: Vec<(SidecarAccess, &str, &str)> = if read_only_locked {
        vec![(SidecarAccess::ReadOnly, "Read-only", "Cross-computer sidecar (read-only)")]
    } else {
        ACCESS_ITEMS.to_vec()
    };
    vec![
        MenuButtonItem::section(
            "Access",
            access_choices.into_iter().map(|(mode, title, about)| {
                MenuButtonItem::new(format!("access:{}", mode.as_str()), title).subtitle(about).checked(access == mode)
            }),
        )
        .single_selection(true),
        MenuButtonItem::section(
            "Context packed",
            CONTEXT_ITEMS.into_iter().map(|(mode, title, about)| {
                MenuButtonItem::new(format!("context:{}", mode.as_str()), title)
                    .subtitle(about)
                    .checked(context == mode)
            }),
        )
        .single_selection(true),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_model_picker_keeps_effort_clickable_with_many_models() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn RouteBarHarness() -> impl IntoElement {
            let effort: Signal<Option<String>> = signal(None);
            let access = signal(SidecarAccess::ReadOnly);
            let context_mode = signal(SidecarContextMode::Auto);
            let models = move || {
                let mut list = vec![SidecarOptionChoice {
                    key: "".into(),
                    name: "Default".into(),
                    about: "Model 1".into(),
                    chosen: true,
                }];
                for i in 1..=12 {
                    list.push(SidecarOptionChoice {
                        key: format!("m{i}").into(),
                        name: format!("Model {i}").into(),
                        about: SharedString::default(),
                        chosen: false,
                    });
                }
                list
            };
            let efforts = move || {
                let current = effort.get();
                vec![
                    SidecarOptionChoice {
                        key: "".into(),
                        name: "Default".into(),
                        about: "High".into(),
                        chosen: current.is_none(),
                    },
                    SidecarOptionChoice {
                        key: "low".into(),
                        name: "Low".into(),
                        about: "Fastest".into(),
                        chosen: current.as_deref() == Some("low"),
                    },
                    SidecarOptionChoice {
                        key: "high".into(),
                        name: "High".into(),
                        about: "Deepest".into(),
                        chosen: current.as_deref() == Some("high"),
                    },
                ]
            };
            let model_label = move || {
                let eff = effort.get().unwrap_or_else(|| "High".into());
                SharedString::from(format!("Model 1 \u{00b7} {eff}"))
            };
            let content = move || {
                view().size_full().justify_end().p_4().child(
                    SidecarRouteBar {
                        handle: || "antigravity".into(),
                        agent_name: || "Antigravity".into(),
                        model_label,
                        models,
                        efforts,
                        access: move || access.get(),
                        context_mode: move || context_mode.get(),
                        remote: || None,
                        on_pick_model: |_: Option<&str>| {},
                        on_pick_effort: move |val: Option<&str>| effort.set(val.map(str::to_owned)),
                        on_pick_access: move |val: SidecarAccess| access.set(val),
                        on_pick_context: move |val: SidecarContextMode| context_mode.set(val),
                    }
                    .build(),
                )
            };
            nsh_core::element::desktop::window().id("main").open(true).content(content)
        }

        let mut config = EngineConfig::new(Root::of::<RouteBarHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(800.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:sidecar-model-chip").unwrap();
        app.hover("id:sidecar-model-chip").unwrap();
        app.wait_for("id:sidecar-model-chip-tooltip >> text:/^Model 1 \u{00b7} High$/").unwrap();

        app.press("id:sidecar-model-chip").unwrap();
        app.wait_for("id:sidecar-model-picker").unwrap();
        app.wait_for_gone("id:sidecar-model-chip-tooltip", std::time::Duration::from_secs(2)).unwrap();

        app.hover("id:sidecar-model-picker >> label:Model 1").unwrap();
        app.wait_for("id:sidecar-model-row-tooltip >> text:/^Model 1$/").unwrap();

        app.press("id:sidecar-model-picker >> label:Low").unwrap();
        app.wait_for("id:sidecar-model-chip >> text:/low/").unwrap();
        app.wait_for_gone("id:sidecar-model-picker", std::time::Duration::from_secs(2)).unwrap();

        // Reopening after a selection must show the popover again.
        app.press("id:sidecar-model-chip").unwrap();
        app.wait_for("id:sidecar-model-picker").unwrap();
        app.press("id:sidecar-model-picker >> label:High").unwrap();
        app.wait_for("id:sidecar-model-chip >> text:/high/").unwrap();
        app.wait_for_gone("id:sidecar-model-picker", std::time::Duration::from_secs(2)).unwrap();

        // Access/context popover must also reopen after a selection.
        app.press("id:sidecar-access-chip").unwrap();
        app.wait_for("id:sidecar-access-picker").unwrap();
        app.press("id:sidecar-access-picker >> label:Workspace").unwrap();
        app.wait_for("id:sidecar-access-chip >> text:/Workspace/").unwrap();
        app.wait_for_gone("id:sidecar-access-picker", std::time::Duration::from_secs(2)).unwrap();

        app.press("id:sidecar-access-chip").unwrap();
        app.wait_for("id:sidecar-access-picker").unwrap();
        app.press("id:sidecar-access-picker >> label:Diff + Goal").unwrap();
        app.wait_for("id:sidecar-access-chip >> text:/Workspace \u{00b7} Diff/").unwrap();
        app.wait_for_gone("id:sidecar-access-picker", std::time::Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn remote_sidecar_route_bar_locks_read_only_and_names_peer_computer() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn RemoteRouteBarHarness() -> impl IntoElement {
            let access = signal(SidecarAccess::Workspace);
            let context_mode = signal(SidecarContextMode::Auto);
            let content = move || {
                view().size_full().justify_end().p_4().child(
                    SidecarRouteBar {
                        handle: || "claude".into(),
                        agent_name: || "Claude Code".into(),
                        model_label: || "Sonnet".into(),
                        models: Vec::new,
                        efforts: Vec::new,
                        access: move || access.get(),
                        context_mode: move || context_mode.get(),
                        remote: || Some((SharedString::from("ROCKYPC"), true)),
                        on_pick_model: |_: Option<&str>| {},
                        on_pick_effort: |_: Option<&str>| {},
                        on_pick_access: move |val: SidecarAccess| access.set(val),
                        on_pick_context: move |val: SidecarContextMode| context_mode.set(val),
                    }
                    .build(),
                )
            };
            nsh_core::element::desktop::window().id("main").open(true).content(content)
        }

        let mut config = EngineConfig::new(Root::of::<RemoteRouteBarHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(800.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("text:ROCKYPC \u{00b7} Right pane").unwrap();
        app.wait_for("id:sidecar-access-chip >> text:/Read-only/").unwrap();

        app.press("id:sidecar-access-chip").unwrap();
        app.wait_for("id:sidecar-access-picker").unwrap();
        app.wait_for("text:Cross-computer sidecar (read-only)").unwrap();
        assert_eq!(app.screen().count("id:sidecar-access-picker >> label:Workspace").unwrap(), 0);
        app.press("id:sidecar-access-picker >> label:Diff + Goal").unwrap();
        app.wait_for("id:sidecar-access-chip >> text:/Read-only \u{00b7} Diff/").unwrap();
    }
}
