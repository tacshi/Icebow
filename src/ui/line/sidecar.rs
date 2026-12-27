//! Quiet minimal 2-chip inline route bar shown at the top of the Line when a draft starts with
//! `@provider`: `[Model ▾]` (with Effort tucked inside its popover) and `[Auto context ▾]`
//! (choosing which parent context is packed).

use crate::i18n::{Tr, said, tr, tr_args, tr_args_string, tr_string};
use crate::ui::room;
use std::rc::Rc;

use icebow_proto::{SidecarAccess, SidecarContextMode};
use nsh_base::{MenuButtonItem, PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use super::menu::{card, heading, row, tick};
use crate::{
    keybindings::{NavZone, focus_scope},
    ui::{
        button::{
            NavFocusable, Size as ButtonSize, Variant, button, hint_with_detail, pressable, small_icon_button,
            system_menu,
        },
        chip::sidecar_option_chip,
        icons::{Icon, icon, icon_of},
        motion::{INSTANT, press_scale, words_rise},
        settings::choices::Pick,
        text::{STRONG, Type, label},
        widgets::effort::{Effort, effort_control},
    },
};

const CARD_W: f32 = 248.0;
const LIST_MAX_H: f32 = 280.0;
const MODEL_LIST_MAX_H: f32 = 200.0;

/// One selectable model or effort option inside the `@provider` Model popover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarOptionChoice {
    pub key: SharedString,
    pub name: SharedString,
    pub about: SharedString,
    pub chosen: bool,
}

fn access_item_about(mode: SidecarAccess, remote_mirror_computer: Option<&str>) -> String {
    match mode {
        SidecarAccess::ReadOnly => tr_string("app.line_sidecar.inspect_files_diffs_and_web_search_only"),
        SidecarAccess::Workspace => match remote_mirror_computer.map(str::trim).filter(|c| !c.is_empty()) {
            Some(comp) => {
                tr_args_string("app.line_sidecar.runs_on_comp_edits_stay_on_comp", &[("comp", &comp), ("comp", &comp)])
            }
            None => tr_string("app.line_sidecar.can_edit_files_and_run_commands"),
        },
    }
}

fn access_choices(remote_mirror_computer: Option<&str>) -> Vec<(SidecarAccess, SharedString, String)> {
    [SidecarAccess::ReadOnly, SidecarAccess::Workspace]
        .into_iter()
        .map(|mode| (mode, said(mode.label()), access_item_about(mode, remote_mirror_computer)))
        .collect()
}

const CONTEXT_ITEMS: [(SidecarContextMode, &str, &str); 4] = [
    (SidecarContextMode::Auto, "common.auto", "app.line_sidecar.diff_when_dirty_repo_when_clean"),
    (SidecarContextMode::DiffAndGoal, "app.line_sidecar.diff_goal", "app.line_sidecar.git_diff_and_session_goal"),
    (SidecarContextMode::RepoOnly, "app.line_sidecar.repo_only", "app.line_sidecar.workspace_folders_only"),
    (
        SidecarContextMode::RecentSummary,
        "app.line_sidecar.recent_summary",
        "app.line_sidecar.bounded_parent_chat_recap",
    ),
];

/// Quiet 2-chip inline routing bar shown at the top of the Line when a draft starts with
/// `@provider`.
pub struct SidecarRouteBar<
    Handle,
    Agent,
    ModelLabel,
    Models,
    Efforts,
    Context,
    Remote,
    PickModel,
    PickEffort,
    PickContext,
> {
    pub handle: Handle,
    pub agent_name: Agent,
    pub model_label: ModelLabel,
    pub models: Models,
    pub efforts: Efforts,
    pub context_mode: Context,
    /// When set, names the paired computer running this sidecar.
    pub remote: Remote,
    pub on_pick_model: PickModel,
    pub on_pick_effort: PickEffort,
    pub on_pick_context: PickContext,
}

type PickOptStrFn = Stored<Rc<dyn Fn(Option<&str>)>>;
type PickAccessFn = Stored<Rc<dyn Fn(SidecarAccess, bool)>>;

struct SidecarRouteBarInner {
    handle: Stored<Rc<dyn Fn() -> SharedString>>,
    agent_name: Stored<Rc<dyn Fn() -> SharedString>>,
    model_label: Stored<Rc<dyn Fn() -> SharedString>>,
    models: Stored<Rc<dyn Fn() -> Vec<SidecarOptionChoice>>>,
    efforts: Stored<Rc<dyn Fn() -> Vec<SidecarOptionChoice>>>,
    context_mode: Stored<Rc<dyn Fn() -> SidecarContextMode>>,
    remote: Stored<Rc<dyn Fn() -> Option<SharedString>>>,
    on_pick_model: PickOptStrFn,
    on_pick_effort: PickOptStrFn,
    on_pick_context: Stored<Rc<dyn Fn(SidecarContextMode)>>,
}

impl<Handle, Agent, ModelLabel, Models, Efforts, Context, Remote, PickModel, PickEffort, PickContext>
    SidecarRouteBar<Handle, Agent, ModelLabel, Models, Efforts, Context, Remote, PickModel, PickEffort, PickContext>
where
    Handle: Fn() -> SharedString + Copy + 'static,
    Agent: Fn() -> SharedString + Copy + 'static,
    ModelLabel: Fn() -> SharedString + Copy + 'static,
    Models: Fn() -> Vec<SidecarOptionChoice> + Copy + 'static,
    Efforts: Fn() -> Vec<SidecarOptionChoice> + Copy + 'static,
    Context: Fn() -> SidecarContextMode + Copy + 'static,
    Remote: Fn() -> Option<SharedString> + Copy + 'static,
    PickModel: Fn(Option<&str>) + Copy + 'static,
    PickEffort: Fn(Option<&str>) + Copy + 'static,
    PickContext: Fn(SidecarContextMode) + Copy + 'static,
{
    pub fn build(self) -> AnyElement {
        let Self {
            handle,
            agent_name,
            model_label,
            models,
            efforts,
            context_mode,
            remote,
            on_pick_model,
            on_pick_effort,
            on_pick_context,
        } = self;
        build_sidecar_route_bar(SidecarRouteBarInner {
            handle: stored(Rc::new(handle)),
            agent_name: stored(Rc::new(agent_name)),
            model_label: stored(Rc::new(model_label)),
            models: stored(Rc::new(models)),
            efforts: stored(Rc::new(efforts)),
            context_mode: stored(Rc::new(context_mode)),
            remote: stored(Rc::new(remote)),
            on_pick_model: stored(Rc::new(on_pick_model)),
            on_pick_effort: stored(Rc::new(on_pick_effort)),
            on_pick_context: stored(Rc::new(on_pick_context)),
        })
    }
}

fn build_sidecar_route_bar(bar: SidecarRouteBarInner) -> AnyElement {
    let SidecarRouteBarInner {
        handle,
        agent_name,
        model_label,
        models,
        efforts,
        context_mode,
        remote,
        on_pick_model,
        on_pick_effort,
        on_pick_context,
    } = bar;
    let handle = move || handle.get()();
    let agent_name = move || agent_name.get()();
    let model_label = move || model_label.get()();
    let models = move || models.get()();
    let efforts = move || efforts.get()();
    let context_mode = move || context_mode.get()();
    let remote = move || remote.get()();
    let on_pick_model = move |choice: Option<&str>| on_pick_model.get()(choice);
    let on_pick_effort = move |choice: Option<&str>| on_pick_effort.get()(choice);
    let on_pick_context = move |mode| on_pick_context.get()(mode);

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
                .text_color(crate::ui::paint::FOREGROUND)
                .child(icon_of(move || Icon::of_agent(&agent_name()), 14.0)),
        )
        .child(
            label(move || SharedString::from(format!("@{}", handle())), Type::Meta)
                .font_weight(STRONG)
                .text_color(crate::ui::paint::FOREGROUND),
        );

    let has_model_menu = computed(move || !models().is_empty() || !efforts().is_empty());
    let model_picker = when(
        move || has_model_menu.get(),
        move || build_model_picker(handle, model_label, models, efforts, on_pick_model, on_pick_effort),
    );

    let context_picker = build_context_picker(handle, context_mode, on_pick_context);

    let dest_text = move || match remote() {
        Some(computer) if !computer.is_empty() => {
            tr_args("app.line_sidecar.computer_right_pane", &[("computer", &computer)])
        }
        _ => tr("app.line_sidecar.right_pane"),
    };
    let destination = view().flex_row().flex_shrink(1.0).min_w(px(0.0)).items_center().gap_1().child(dot()).child(
        label(dest_text, Type::Meta)
            .number_of_lines(1)
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .text_color(crate::ui::paint::MUTED_FG),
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
        .child(context_picker)
        .child(destination);
    let bar = view().test_id("sidecar-route-pill");
    if super::afloat() {
        super::afloat_surface(bar.py_1p5().rounded_full().child(route)).into_element()
    } else {
        bar.gap_1p5().child(route).child(hairline()).into_element()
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

fn context_chip_text(context: SidecarContextMode) -> SharedString {
    match context {
        SidecarContextMode::Auto => tr("app.line_sidecar.auto_context"),
        SidecarContextMode::DiffAndGoal => tr("app.line_sidecar.diff_goal"),
        SidecarContextMode::RepoOnly => tr("app.line_sidecar.repo_only"),
        SidecarContextMode::RecentSummary => tr("app.line_sidecar.recent_summary"),
    }
}

/// The side agent's effort levels as the slider takes them. Its "Default" entry says which level
/// the agent starts at by name.
fn sidecar_effort(choices: &[SidecarOptionChoice]) -> Effort {
    let starts = choices.iter().find(|c| c.key.is_empty()).map(|c| c.about.clone()).unwrap_or_default();
    let default = choices.iter().find(|c| !c.key.is_empty() && c.name == starts).map(|c| c.key.clone());
    Effort {
        levels: choices
            .iter()
            .map(|c| {
                let about = if c.key.is_empty() { SharedString::default() } else { c.about.clone() };
                Pick { key: c.key.clone(), name: c.name.clone(), about }
            })
            .collect(),
        chosen: choices.iter().find(|c| c.chosen).map(|c| c.key.clone()).unwrap_or_default(),
        default: default.unwrap_or_default(),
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
    let spoken =
        move || tr_args("app.line_sidecar.model_for_name_model", &[("name", &handle()), ("model", &model_label())]);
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
    let model_row = move |choice: ReadSignal<SidecarOptionChoice>| {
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
        row()
            .selected(chosen)
            .style_when(chosen, |s| s.bg(crate::ui::paint::SELECTION))
            .active(|s| s.bg(|| theme().border.opacity(0.45)))
            .accessibility_label(spoken_row)
            .on_press(move || {
                listed.set(false);
                on_pick_model((!key.is_empty()).then_some(key.as_str()));
            })
            .nav_focus_scoped(NavZone::Session, 0, 0, initial_chosen, move || {
                listed.set(false);
                on_pick_model((!key_nav.is_empty()).then_some(key_nav.as_str()));
                true
            })
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(label(name, Type::Step).number_of_lines(1).style_with(move |s| {
                        if chosen() {
                            s.font_weight(STRONG).text_color(crate::ui::paint::FOREGROUND)
                        } else {
                            s.font_weight(FontWeight::NORMAL).text_color(crate::ui::paint::FOREGROUND)
                        }
                    }))
                    .child(when(
                        move || !about().is_empty(),
                        move || label(about, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG),
                    )),
            )
            .child(tick(15.0, chosen))
            .child(hint_with_detail(name, about, Placement::Top, Some("sidecar-model-row-tooltip")))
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
                    view().gap_0p5().child(heading(tr("app.line_sidecar.model"))).child(
                        scroll().max_h(px(model_max_h)).label(Tr("app.line_sidecar.model")).child(
                            view().gap_0p5().child(each(
                                models,
                                |c: &SidecarOptionChoice| c.key.clone(),
                                move |c, _| model_row(c),
                            )),
                        ),
                    )
                },
            ))
            .child(when(move || has_models && has_efforts, section_rule))
            .child(when(
                move || has_efforts,
                move || {
                    let choose = move |key: &SharedString| on_pick_effort((!key.is_empty()).then_some(key.as_str()));
                    view().px_1p5().py_1().child(effort_control(
                        || tr("app.line_sidecar.reasoning_effort"),
                        SharedString::default,
                        move || sidecar_effort(&efforts()),
                        choose,
                        1,
                    ))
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
            .margin(px(room::MARGIN))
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

fn build_context_picker(
    handle: impl Fn() -> SharedString + Copy + 'static,
    context_mode: impl Fn() -> SidecarContextMode + Copy + 'static,
    on_pick_context: impl Fn(SidecarContextMode) + Copy + 'static,
) -> AnyElement {
    let text = move || context_chip_text(context_mode());
    let spoken = move || {
        tr_args(
            "app.line_sidecar.context_for_name_mode",
            &[("name", &handle()), ("context", &context_chip_text(context_mode()))],
        )
    };
    if !is_desktop() {
        let chip = sidecar_option_chip(text, spoken, || false);
        let items = move || context_menu_items(context_mode());
        let take = move |id: &str| {
            if let Some(raw) = id.strip_prefix("context:")
                && let Some(parsed) = SidecarContextMode::parse(raw)
            {
                on_pick_context(parsed);
            }
        };
        return system_menu(spoken, items, take, chip)
            .test_id("sidecar-context-chip")
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .into_element();
    }

    let listed = signal(false);
    let chip = sidecar_option_chip(text, spoken, move || listed.get())
        .test_id("sidecar-context-chip")
        .nav_focus_scoped(NavZone::Session, 1, 65, false, move || {
            listed.update(|open| *open = !*open);
            true
        });
    let list = move || {
        let context_rows = CONTEXT_ITEMS.into_iter().enumerate().map(move |(idx, (mode, title, about))| {
            let (title, about) = (tr(title), tr(about));
            let chosen = move || context_mode() == mode;
            let initial_chosen = untracked(chosen);
            row()
                .selected(chosen)
                .style_when(chosen, |s| s.bg(crate::ui::paint::SELECTION))
                .active(|s| s.bg(|| theme().border.opacity(0.45)))
                .accessibility_label({
                    let title = title.clone();
                    move || {
                        Some(if chosen() {
                            tr_args("app.line_sidecar.title_chosen", &[("title", &title)])
                        } else {
                            title.clone()
                        })
                    }
                })
                .on_press(move || {
                    listed.set(false);
                    on_pick_context(mode);
                })
                .nav_focus_scoped(NavZone::Session, idx as u8, 0, initial_chosen, move || {
                    listed.set(false);
                    on_pick_context(mode);
                    true
                })
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(label(title.clone(), Type::Step).number_of_lines(1).style_with(move |s| {
                            if chosen() {
                                s.font_weight(STRONG).text_color(crate::ui::paint::FOREGROUND)
                            } else {
                                s.font_weight(FontWeight::NORMAL).text_color(crate::ui::paint::FOREGROUND)
                            }
                        }))
                        .child(label(about, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG)),
                )
                .child(tick(15.0, chosen))
        });

        let body = view().gap_0p5().child(heading(tr("app.line_sidecar.context_packed"))).children(context_rows);

        card(CARD_W)
            .test_id("sidecar-context-picker")
            .child(scroll().max_h(px(LIST_MAX_H)).label(Tr("app.line_sidecar.context_packed")).child(body))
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
            .margin(px(room::MARGIN))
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
                tr("app.line_sidecar.reasoning_effort"),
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
                tr("app.line_sidecar.model"),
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

fn context_menu_items(context: SidecarContextMode) -> Vec<MenuButtonItem> {
    vec![
        MenuButtonItem::section(
            tr("app.line_sidecar.context_packed"),
            CONTEXT_ITEMS.into_iter().map(|(mode, title, about)| {
                let (title, about) = (tr(title), tr(about));
                MenuButtonItem::new(format!("context:{}", mode.as_str()), title)
                    .subtitle(about)
                    .checked(context == mode)
            }),
        )
        .single_selection(true),
    ]
}

fn live_access_menu_items(
    access: SidecarAccess,
    remote_computer: Option<&str>,
    can_retry: bool,
) -> Vec<MenuButtonItem> {
    let choices = access_choices(remote_computer);
    let mut sections = vec![
        MenuButtonItem::section(
            tr("app.line_sidecar.permissions"),
            choices.into_iter().map(|(mode, title, about)| {
                MenuButtonItem::new(format!("access:{}", mode.as_str()), title).subtitle(about).checked(access == mode)
            }),
        )
        .single_selection(true),
    ];
    if can_retry {
        sections.push(MenuButtonItem::section(
            tr("app.line_sidecar.recovery"),
            [MenuButtonItem::new("retry:workspace", tr("app.line_sidecar.switch_to_workspace_retry"))
                .subtitle(tr("app.line_sidecar.allow_edits_and_commands_in_place_then_r"))],
        ));
    }
    sections
}

/// Interactive permission switcher chip (`Read-only` / `Workspace`) for a live sidecar, used on
/// inline Role cards in the main timeline and in the Right Stage Session header.
pub struct SidecarAccessPicker<Handle, Access, Computer, CanRetry, Pick> {
    pub handle: Handle,
    pub access: Access,
    pub computer: Computer,
    pub can_retry: CanRetry,
    pub align: Align,
    pub zone: NavZone,
    pub test_id: SharedString,
    pub on_pick: Pick,
}

struct SidecarAccessPickerInner {
    handle: Stored<Rc<dyn Fn() -> SharedString>>,
    access: Stored<Rc<dyn Fn() -> SidecarAccess>>,
    computer: Stored<Rc<dyn Fn() -> Option<SharedString>>>,
    can_retry: Stored<Rc<dyn Fn() -> bool>>,
    align: Align,
    zone: NavZone,
    test_id: SharedString,
    on_pick: PickAccessFn,
}

impl<Handle, Access, Computer, CanRetry, Pick> SidecarAccessPicker<Handle, Access, Computer, CanRetry, Pick>
where
    Handle: Fn() -> SharedString + Copy + 'static,
    Access: Fn() -> SidecarAccess + Copy + 'static,
    Computer: Fn() -> Option<SharedString> + Copy + 'static,
    CanRetry: Fn() -> bool + Copy + 'static,
    Pick: Fn(SidecarAccess, bool) + Copy + 'static,
{
    pub fn build(self) -> AnyElement {
        let Self { handle, access, computer, can_retry, align, zone, test_id, on_pick } = self;
        build_sidecar_access_picker(SidecarAccessPickerInner {
            handle: stored(Rc::new(handle)),
            access: stored(Rc::new(access)),
            computer: stored(Rc::new(computer)),
            can_retry: stored(Rc::new(can_retry)),
            align,
            zone,
            test_id,
            on_pick: stored(Rc::new(on_pick)),
        })
    }
}

fn build_sidecar_access_picker(picker: SidecarAccessPickerInner) -> AnyElement {
    let SidecarAccessPickerInner { handle, access, computer, can_retry, align, zone, test_id, on_pick } = picker;
    let handle = move || handle.get()();
    let access = move || access.get()();
    let computer = move || computer.get()();
    let can_retry = move || can_retry.get()();
    let on_pick = move |next, retry| on_pick.get()(next, retry);
    let spoken = move || {
        let who = handle();
        let who = who.trim_start_matches('@');
        tr_args("app.line_sidecar.permissions_for_who_access", &[("who", &who), ("access", &said(access().label()))])
    };
    let scale = press_scale(false);
    let trigger_id = test_id.clone();
    let trigger = move |open: Signal<bool>| {
        let tid = trigger_id.clone();
        let desktop = is_desktop();
        let chip_h = if desktop { 22.0 } else { 30.0 };
        let v_slop = if desktop { 0.0 } else { ((room::touch_target() - chip_h) * 0.5).max(0.0) };
        let mut chip = pressable()
            .flex_row()
            .items_center()
            .gap_1()
            .h(px(chip_h))
            .px_1p5()
            .flex_shrink_0()
            .hit_slop(EdgeInsets { top: px(v_slop), right: px(0.0), bottom: px(v_slop), left: px(0.0) })
            .rounded(crate::ui::paint::CORNER_SM)
            .transition_all()
            .duration(INSTANT)
            .style_when(move || open.get(), |s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
            .style_when(
                move || !open.get(),
                |s| s.bg(|| theme().muted.opacity(0.45)).text_color(crate::ui::paint::MUTED_FG),
            )
            .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
            .active(move |s| s.scale(scale))
            .accessibility_label(move || Some(spoken()))
            .child(icon_of(move || if access() == SidecarAccess::ReadOnly { Icon::Eye } else { Icon::Edit }, 11.0))
            .child(
                label(move || said(access().label()), Type::Micro).font_weight(FontWeight::MEDIUM).number_of_lines(1),
            )
            .child(icon(Icon::ChevronDown, 10.0));
        if !tid.is_empty() {
            chip = chip.test_id(&tid);
        }
        chip
    };

    if !is_desktop() {
        let dummy = signal(false);
        let chip = trigger(dummy);
        let items = move || live_access_menu_items(access(), computer().as_deref(), can_retry());
        let take = move |id: &str| {
            if id == "retry:workspace" {
                on_pick(SidecarAccess::Workspace, true);
            } else if let Some(raw) = id.strip_prefix("access:")
                && let Some(parsed) = SidecarAccess::parse(raw)
            {
                on_pick(parsed, false);
            }
        };
        return system_menu(spoken, items, take, chip).flex_shrink_0().into_element();
    }

    let listed = signal(false);
    let chip = trigger(listed).nav_focus_scoped(zone, 0, 490, false, move || {
        listed.update(|open| *open = !*open);
        true
    });
    let popover_id = if test_id.is_empty() {
        SharedString::from("sidecar-live-access-picker")
    } else {
        SharedString::from(format!("{test_id}-popover"))
    };
    let list = move || {
        let remote_comp = computer();
        let choices = access_choices(remote_comp.as_deref());
        let access_rows = choices.into_iter().enumerate().map(move |(idx, (mode, title, about))| {
            let chosen = move || access() == mode;
            let initial_chosen = untracked(chosen);
            let glyph = if mode == SidecarAccess::ReadOnly { Icon::Eye } else { Icon::Edit };
            row()
                .selected(chosen)
                .style_when(chosen, |s| s.bg(crate::ui::paint::SELECTION))
                .active(|s| s.bg(|| theme().border.opacity(0.45)))
                .accessibility_label({
                    let title = title.clone();
                    move || {
                        Some(if chosen() {
                            tr_args("app.line_sidecar.title_chosen", &[("title", &title)])
                        } else {
                            title.clone()
                        })
                    }
                })
                .on_press(move || {
                    listed.set(false);
                    on_pick(mode, false);
                })
                .nav_focus_scoped(zone, idx as u8, 0, initial_chosen, move || {
                    listed.set(false);
                    on_pick(mode, false);
                    true
                })
                .child(
                    view()
                        .size(px(16.0))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .text_color(crate::ui::paint::MUTED_FG)
                        .child(icon(glyph, 13.0)),
                )
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(label(title.clone(), Type::Step).number_of_lines(1).style_with(move |s| {
                            if chosen() {
                                s.font_weight(STRONG).text_color(crate::ui::paint::FOREGROUND)
                            } else {
                                s.font_weight(FontWeight::NORMAL).text_color(crate::ui::paint::FOREGROUND)
                            }
                        }))
                        .child(label(about, Type::Micro).number_of_lines(2).text_color(crate::ui::paint::MUTED_FG)),
                )
                .child(tick(15.0, chosen))
        });

        let retry_block = when(can_retry, move || {
            view().gap_0p5().child(section_rule()).child(
                row()
                    .test_id("sidecar-access-retry")
                    .active(|s| s.bg(|| theme().border.opacity(0.45)))
                    .accessibility_label(|| Some(tr("app.line_sidecar.switch_to_workspace_and_retry")))
                    .on_press(move || {
                        listed.set(false);
                        on_pick(SidecarAccess::Workspace, true);
                    })
                    .nav_focus_scoped(zone, 10, 0, false, move || {
                        listed.set(false);
                        on_pick(SidecarAccess::Workspace, true);
                        true
                    })
                    .child(
                        view()
                            .size(px(16.0))
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .text_color(crate::ui::paint::FOREGROUND)
                            .child(icon(Icon::Refresh, 13.0)),
                    )
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(
                                label(Tr("app.line_sidecar.workspace_retry"), Type::Step)
                                    .font_weight(STRONG)
                                    .number_of_lines(1)
                                    .text_color(crate::ui::paint::FOREGROUND),
                            )
                            .child(
                                label(Tr("app.line_sidecar.allow_edits_commands_then_retry"), Type::Micro)
                                    .number_of_lines(1)
                                    .text_color(crate::ui::paint::MUTED_FG),
                            ),
                    ),
            )
        });

        let body = view()
            .gap_0p5()
            .child(heading(tr("app.line_sidecar.permissions")))
            .children(access_rows)
            .child(retry_block);
        card(CARD_W).test_id(&popover_id).child(body)
    };

    super::motion::animate_popover(
        popover()
            .open(move || Some(listed.get()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    listed.set(*open);
                }
            })
            .placement(Placement::Bottom)
            .align(align)
            .offset(px(6.0))
            .margin(px(room::MARGIN))
            .trigger(chip)
            .child(focus_scope(
                zone,
                move || listed.get(),
                true,
                Some(Rc::new(move || {
                    listed.set(false);
                    true
                })),
                list,
            )),
        Placement::Bottom,
        align,
    )
    .into_element()
}

/// Contextual recovery strip docked above the Right Stage sidecar reply bar whenever the latest
/// turn hit one or more read-only permission blocks.
pub struct SidecarBlockedBar<Count, Reason, AllowRetry, Dismiss> {
    pub count: Count,
    pub reason: Reason,
    pub on_allow_retry: AllowRetry,
    pub on_dismiss: Dismiss,
}

struct SidecarBlockedBarInner {
    count: Stored<Rc<dyn Fn() -> usize>>,
    reason: Stored<Rc<dyn Fn() -> SharedString>>,
    on_allow_retry: Stored<Rc<dyn Fn()>>,
    on_dismiss: Stored<Rc<dyn Fn()>>,
}

impl<Count, Reason, AllowRetry, Dismiss> SidecarBlockedBar<Count, Reason, AllowRetry, Dismiss>
where
    Count: Fn() -> usize + Copy + 'static,
    Reason: Fn() -> SharedString + Copy + 'static,
    AllowRetry: Fn() + Copy + 'static,
    Dismiss: Fn() + Copy + 'static,
{
    pub fn build(self) -> AnyElement {
        let Self { count, reason, on_allow_retry, on_dismiss } = self;
        build_sidecar_blocked_bar(SidecarBlockedBarInner {
            count: stored(Rc::new(count)),
            reason: stored(Rc::new(reason)),
            on_allow_retry: stored(Rc::new(on_allow_retry)),
            on_dismiss: stored(Rc::new(on_dismiss)),
        })
    }
}

fn build_sidecar_blocked_bar(bar: SidecarBlockedBarInner) -> AnyElement {
    let SidecarBlockedBarInner { count, reason, on_allow_retry, on_dismiss } = bar;
    let count = move || count.get()();
    let reason = move || reason.get()();
    let on_allow_retry = move || on_allow_retry.get()();
    let on_dismiss = move || on_dismiss.get()();
    let summary = move || {
        let n = count();
        if n <= 1 {
            tr("app.line_sidecar.blocked_in_read_only")
        } else {
            tr_args("app.line_sidecar.blocked_n_actions_in_read_only", &[("n", &n)])
        }
    };
    let detail = move || {
        let why = reason();
        if why.is_empty() { summary() } else { SharedString::from(format!("{} \u{00b7} {why}", summary())) }
    };
    let strip = view()
        .test_id("sidecar-blocked-bar")
        .w_full()
        .flex_row()
        .items_center()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .border_t_1()
        .border_color(|| theme().border.opacity(0.65))
        .bg(|| theme().muted.opacity(0.4))
        .child(view().flex_shrink_0().text_color(crate::ui::paint::DESTRUCTIVE).child(icon(Icon::ShieldBlocked, 13.0)))
        .child(
            label(detail, Type::Micro)
                .flex_1()
                .min_w(px(0.0))
                .number_of_lines(1)
                .text_color(crate::ui::paint::FOREGROUND),
        )
        .child(
            button(Variant::Default, ButtonSize::Sm, || tr("app.line_sidecar.allow_retry"))
                .test_id("sidecar-blocked-allow-retry")
                .on_press(on_allow_retry)
                .nav_focus_scoped(NavZone::Stage, 1, 70, false, move || {
                    on_allow_retry();
                    true
                }),
        )
        .child(
            small_icon_button(Icon::Close, || tr("app.line_sidecar.dismiss_read_only_notice"))
                .test_id("sidecar-blocked-dismiss")
                .on_press(on_dismiss)
                .nav_focus_scoped(NavZone::Stage, 1, 72, false, move || {
                    on_dismiss();
                    true
                }),
        );
    let rises = motion().entering(words_rise());
    strip.bind_motion(&rises).into_element()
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
                        context_mode: move || context_mode.get(),
                        remote: || None,
                        on_pick_model: |_: Option<&str>| {},
                        on_pick_effort: move |val: Option<&str>| effort.set(val.map(str::to_owned)),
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

        // Effort is set in place: the picker stays for the next change.
        app.press("id:sidecar-model-picker >> label:Low").unwrap();
        app.wait_for("id:sidecar-model-chip >> text:/low/").unwrap();
        app.press("id:sidecar-model-picker >> label:High").unwrap();
        app.wait_for("id:sidecar-model-chip >> text:/high/").unwrap();
        app.press("id:sidecar-model-picker >> label:Use default").unwrap();
        app.wait_for_gone("id:sidecar-model-picker >> label:Use default", std::time::Duration::from_secs(2)).unwrap();

        // Picking a model closes it, and it opens again.
        app.press("id:sidecar-model-picker >> label:Model 2").unwrap();
        app.wait_for_gone("id:sidecar-model-picker", std::time::Duration::from_secs(2)).unwrap();
        app.press("id:sidecar-model-chip").unwrap();
        app.wait_for("id:sidecar-model-picker").unwrap();
        app.press("id:sidecar-model-picker >> label:Model 3").unwrap();
        app.wait_for_gone("id:sidecar-model-picker", std::time::Duration::from_secs(2)).unwrap();

        // Context popover must open, switch cleanly, and reopen after a selection.
        app.press("id:sidecar-context-chip").unwrap();
        app.wait_for("id:sidecar-context-picker").unwrap();
        app.press("id:sidecar-context-picker >> label:Diff + Goal").unwrap();
        app.wait_for("id:sidecar-context-chip >> text:/Diff \\+ Goal/").unwrap();
        app.wait_for_gone("id:sidecar-context-picker", std::time::Duration::from_secs(2)).unwrap();

        app.press("id:sidecar-context-chip").unwrap();
        app.wait_for("id:sidecar-context-picker").unwrap();
        app.press("id:sidecar-context-picker >> label:Repo only").unwrap();
        app.wait_for("id:sidecar-context-chip >> text:/Repo only/").unwrap();
        app.wait_for_gone("id:sidecar-context-picker", std::time::Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn remote_sidecar_route_bar_packs_context_and_names_peer_computer() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn RemoteRouteBarHarness() -> impl IntoElement {
            let context_mode = signal(SidecarContextMode::Auto);
            let content = move || {
                view().size_full().justify_end().p_4().child(
                    SidecarRouteBar {
                        handle: || "claude".into(),
                        agent_name: || "Claude Code".into(),
                        model_label: || "Sonnet".into(),
                        models: Vec::new,
                        efforts: Vec::new,
                        context_mode: move || context_mode.get(),
                        remote: || Some(SharedString::from("ROCKYPC")),
                        on_pick_model: |_: Option<&str>| {},
                        on_pick_effort: |_: Option<&str>| {},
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
        app.wait_for("id:sidecar-context-chip >> text:/Auto context/").unwrap();

        app.press("id:sidecar-context-chip").unwrap();
        app.wait_for("id:sidecar-context-picker").unwrap();
        app.press("id:sidecar-context-picker >> label:Diff + Goal").unwrap();
        app.wait_for("id:sidecar-context-chip >> text:/Diff \\+ Goal/").unwrap();
    }

    #[test]
    fn live_access_picker_and_blocked_bar_upgrade_and_retry_in_place() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn LiveSidecarAccessHarness() -> impl IntoElement {
            let access = signal(SidecarAccess::ReadOnly);
            let retries = signal(0_u32);
            let dismissed = signal(false);
            let content = move || {
                view()
                    .size_full()
                    .justify_between()
                    .p_4()
                    .child(
                        view().flex_row().justify_end().child(
                            SidecarAccessPicker {
                                handle: || "claude".into(),
                                access: move || access.get(),
                                computer: || Some(SharedString::from("ROCKYPC")),
                                can_retry: move || access.get() == SidecarAccess::ReadOnly,
                                align: Align::End,
                                zone: NavZone::Stage,
                                test_id: SharedString::from("stage-role-access"),
                                on_pick: move |next, retry| {
                                    access.set(next);
                                    if retry {
                                        retries.update(|n| *n += 1);
                                    }
                                },
                            }
                            .build(),
                        ),
                    )
                    .child(when(
                        move || access.get() == SidecarAccess::ReadOnly && !dismissed.get(),
                        move || {
                            SidecarBlockedBar {
                                count: || 3,
                                reason: || SharedString::from("edit is blocked."),
                                on_allow_retry: move || {
                                    access.set(SidecarAccess::Workspace);
                                    retries.update(|n| *n += 1);
                                },
                                on_dismiss: move || dismissed.set(true),
                            }
                            .build()
                        },
                    ))
                    .child(
                        label(move || SharedString::from(format!("retries={}", retries.get())), Type::Micro)
                            .test_id("retry-count"),
                    )
            };
            nsh_core::element::desktop::window().id("main").open(true).content(content)
        }

        let mut config = EngineConfig::new(Root::of::<LiveSidecarAccessHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(800.0), Points(600.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:stage-role-access >> text:/Read-only/").unwrap();
        app.wait_for("id:sidecar-blocked-bar >> text:/Blocked 3 actions in Read-only/").unwrap();

        // Open the live permission popover and verify remote scope note + Workspace & retry action.
        app.press("id:stage-role-access").unwrap();
        app.wait_for("id:stage-role-access-popover").unwrap();
        app.wait_for("text:Runs on ROCKYPC \u{2014} edits stay on ROCKYPC").unwrap();
        app.wait_for("id:sidecar-access-retry").unwrap();
        app.press("id:sidecar-access-retry").unwrap();
        app.wait_for("id:stage-role-access >> text:/Workspace/").unwrap();
        app.wait_for("text:/retries=1/").unwrap();
        app.wait_for_gone("id:sidecar-blocked-bar", std::time::Duration::from_secs(2)).unwrap();

        // Switch back to Read-only and test Allow & retry from the contextual blocked bar.
        app.press("id:stage-role-access").unwrap();
        app.wait_for("id:stage-role-access-popover").unwrap();
        app.press("id:stage-role-access-popover >> label:Read-only").unwrap();
        app.wait_for("id:sidecar-blocked-bar").unwrap();
        app.press("id:sidecar-blocked-allow-retry").unwrap();
        app.wait_for("id:stage-role-access >> text:/Workspace/").unwrap();
        app.wait_for("text:/retries=2/").unwrap();
    }
}
