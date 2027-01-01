//! Inline New Session Team controls and shared picker of the models a team's lead may use:
//! - quiet `Team` toggle chip beside the agent picker (`team_toggle_chip`)
//! - unified multi-computer provider/model/effort picker (`teammate_picker_button` & native menus)
//! - collapsible Team draft strip in `Line.over` (desktop/tablet) and frosted floating strip above
//!   the phone capsule (`TeamDraftBar`)
//! - reusable editor of the chosen models (`team_member_rows`) shared with the mid-session Team setup panel.

use std::rc::Rc;

use nsh_base::{MenuButtonItem, PopoverEvent, input, popover, theme};
use nsh_core::prelude::*;

use super::super::menu::{card, heading, row, tick};
use crate::{
    i18n::{Tr, tr, tr_args, tr_args_string, tr_string},
    keybindings::{NavZone, focus_scope},
    ui::{
        button::{NavFocusable, Size as ButtonSize, Variant, button, focus_ring, hint_with_detail, small_icon_button},
        icons::{Icon, icon, icon_of},
        layout::system_menu,
        motion::{INSTANT, animate_popover, line_arrives, press_scale},
        room,
        settings::choices::Pick,
        text::{STRONG, Type, label},
        tokens::{Ink, ink},
        widgets::effort::{Effort, effort_slider_row},
    },
};

const CARD_W_SOLO: f32 = 284.0;
const CARD_W_MULTI: f32 = 340.0;
const LIST_MAX_H: f32 = 216.0;
const CHIP_MAX_W: f32 = 250.0;
const FOCUS_MIN_W: f32 = 148.0;

const PART: &str = "\u{1f}";
const EDIT_MODEL: &str = "m";
const EDIT_EFFORT: &str = "e";
const EDIT_COMPUTER: &str = "c";
const EDIT_AGENT: &str = "a";
const EDIT_FOCUS: &str = "focus";
const EDIT_REMOVE: &str = "rm";

/// One connected computer offering a provider, with its models, reasoning effort options, and
/// quota status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamProviderHost {
    /// Paired computer name, or `None` when running on the lead's current computer.
    pub computer: Option<SharedString>,
    /// Label shown on computer selector pills / menu sections (e.g. `"RockyMac"` or `"ROCKYPC"`).
    pub computer_label: SharedString,
    /// Model choices offered by this provider on this computer.
    pub models: Vec<Pick>,
    /// Default model value (empty if none listed).
    pub default_model: SharedString,
    /// Human-readable default model name.
    pub default_model_name: SharedString,
    /// Reasoning/effort choices offered by this provider on this computer.
    pub efforts: Vec<Pick>,
    /// Default effort value (empty if none listed).
    pub default_effort: SharedString,
    /// Human-readable default effort name.
    pub default_effort_name: SharedString,
    /// Compact quota note, if available.
    pub quota_note: SharedString,
    /// Whether this provider is globally `ManualOnly` (explicitly picking it allows it for this team).
    pub manual_only: bool,
}

impl TeamProviderHost {
    pub fn model_name_for(&self, model: Option<&str>) -> Option<SharedString> {
        let val = model.map(str::trim).filter(|m| !m.is_empty());
        match val {
            Some(v) => self
                .models
                .iter()
                .find(|p| p.key.as_str() == v || p.name.as_str() == v)
                .map(|p| p.name.clone())
                .or_else(|| Some(SharedString::from(v.to_owned()))),
            None => (!self.default_model_name.is_empty()).then(|| self.default_model_name.clone()),
        }
    }

    pub fn effort_name_for(&self, effort: Option<&str>) -> Option<SharedString> {
        let val = effort.map(str::trim).filter(|e| !e.is_empty());
        match val {
            Some(v) => self
                .efforts
                .iter()
                .find(|p| p.key.as_str() == v || p.name.as_str() == v)
                .map(|p| p.name.clone())
                .or_else(|| Some(SharedString::from(v.to_owned()))),
            None => (!self.default_effort_name.is_empty()).then(|| self.default_effort_name.clone()),
        }
    }

    /// `wanted` if this computer offers it, or else its default.
    fn model_or_default(&self, wanted: Option<SharedString>) -> Option<SharedString> {
        offered_or_default(wanted, &self.models, &self.default_model)
    }

    /// `wanted` if this computer offers it, or else its default.
    fn effort_or_default(&self, wanted: Option<SharedString>) -> Option<SharedString> {
        offered_or_default(wanted, &self.efforts, &self.default_effort)
    }

    fn subtitle(&self) -> SharedString {
        let mut parts: Vec<String> = Vec::new();
        if !self.default_model_name.is_empty() {
            parts.push(self.default_model_name.to_string());
        }
        if let Some(ref c) = self.computer
            && !c.is_empty()
        {
            parts.push(c.to_string());
        }
        if !self.quota_note.is_empty() {
            parts.push(self.quota_note.to_string());
        }
        if self.manual_only {
            parts.push(tr_string("app.line_team.manual_only_allowed_if_added"));
        }
        SharedString::from(parts.join(" \u{00b7} "))
    }
}

/// `wanted` if it is among `choices`, or if there are none to go by, or else `default`.
fn offered_or_default(wanted: Option<SharedString>, choices: &[Pick], default: &SharedString) -> Option<SharedString> {
    wanted
        .filter(|w| !w.is_empty() && (choices.is_empty() || choices.iter().any(|p| p.key == *w)))
        .or_else(|| (!default.is_empty()).then(|| default.clone()))
}

/// One enabled provider a team's lead can start teammates with, on one or more connected computers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamProviderChoice {
    pub agent_id: SharedString,
    pub agent_name: SharedString,
    /// Connected computers offering this provider (current computer first, then paired peers).
    pub hosts: Vec<TeamProviderHost>,
}

impl TeamProviderChoice {
    /// Looks up the host entry matching `computer`, falling back to the first available host.
    pub fn host_for(&self, computer: Option<&str>) -> Option<&TeamProviderHost> {
        self.hosts.iter().find(|h| h.computer.as_deref() == computer).or_else(|| self.hosts.first())
    }

    /// Builds a concrete [`TeamMemberPick`] using the defaults of `host`.
    pub fn default_pick(&self, computer: Option<&str>) -> TeamMemberPick {
        let Some(host) = self.host_for(computer) else {
            return TeamMemberPick {
                agent_id: self.agent_id.clone(),
                agent_name: self.agent_name.clone(),
                ..TeamMemberPick::default()
            };
        };
        let model = (!host.default_model.is_empty()).then(|| host.default_model.clone());
        let model_name = (!host.default_model_name.is_empty()).then(|| host.default_model_name.clone());
        let effort = (!host.default_effort.is_empty()).then(|| host.default_effort.clone());
        let effort_name = (!host.default_effort_name.is_empty()).then(|| host.default_effort_name.clone());
        TeamMemberPick {
            agent_id: self.agent_id.clone(),
            agent_name: self.agent_name.clone(),
            model,
            model_name,
            effort,
            effort_name,
            computer: host.computer.clone(),
        }
    }

    /// Concise secondary line summarizing this provider (model · computer(s) · quota).
    pub fn about(&self) -> SharedString {
        let Some(first) = self.hosts.first() else {
            return SharedString::default();
        };
        if self.hosts.len() == 1 {
            return first.subtitle();
        }
        let mut parts: Vec<String> = Vec::new();
        if !first.default_model_name.is_empty() {
            parts.push(first.default_model_name.to_string());
        }
        let names: Vec<&str> = self.hosts.iter().map(|h| h.computer_label.as_str()).collect();
        parts.push(names.join(", "));
        if self.hosts.iter().any(|h| h.manual_only) {
            parts.push(tr_string("app.line_team.manual_only_allowed_if_added"));
        }
        SharedString::from(parts.join(" \u{00b7} "))
    }
}

/// One model for a team's lead to use: provider, computer, model, and effort.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TeamMemberPick {
    pub agent_id: SharedString,
    pub agent_name: SharedString,
    pub model: Option<SharedString>,
    pub model_name: Option<SharedString>,
    pub effort: Option<SharedString>,
    pub effort_name: Option<SharedString>,
    pub computer: Option<SharedString>,
}

impl TeamMemberPick {
    /// Whether both offer the lead the same thing, so that one row is enough for them.
    pub fn same_model(&self, other: &Self) -> bool {
        (&self.agent_id, &self.model, &self.effort, &self.computer)
            == (&other.agent_id, &other.model, &other.effort, &other.computer)
    }

    /// Concise inline label: `Agent · Model · Effort · Computer`.
    pub fn summary_label(&self) -> SharedString {
        let mut parts: Vec<&str> = Vec::new();
        let name = self.agent_name.trim();
        if !name.is_empty() {
            parts.push(name);
        }
        if let Some(model) = self.model_name.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
            parts.push(model);
        }
        if let Some(effort) = self.effort_name.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
            parts.push(effort);
        }
        if let Some(comp) = self.computer.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
            parts.push(comp);
        }
        SharedString::from(parts.join(" \u{00b7} "))
    }
}

/// One model the lead may start teammates with, as shown by [`TeamDraftBar`] and [`team_member_rows`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamRow {
    pub uid: u64,
    pub pick: TeamMemberPick,
    /// What the lead is to use it for, if the person said.
    pub focus: SharedString,
}

/// How many models the lead may choose from, or that the choice is its own.
pub fn team_models(count: usize) -> SharedString {
    match count {
        0 => tr("common.auto"),
        1 => tr("app.line_team.one_model"),
        n => tr_args("app.line_team.n_models", &[("n", &n)]),
    }
}

fn encode_add_id(prefix: &str, agent_id: &str, computer: Option<&str>, model: Option<&str>) -> String {
    format!("{prefix}{agent_id}{PART}{}{PART}{}", computer.unwrap_or(""), model.unwrap_or(""))
}

/// Decodes a native menu item ID produced by [`teammate_add_menu_items`] into a [`TeamMemberPick`].
pub fn decode_teammate_add(providers: &[TeamProviderChoice], encoded: &str) -> Option<TeamMemberPick> {
    let mut parts = encoded.splitn(3, PART);
    let agent_id = parts.next()?;
    let comp_raw = parts.next().unwrap_or("");
    let model_raw = parts.next().unwrap_or("");
    let computer = (!comp_raw.is_empty()).then_some(comp_raw);
    let provider = providers.iter().find(|p| p.agent_id.as_str() == agent_id)?;
    let host = provider.host_for(computer)?;
    let model = if !model_raw.is_empty() {
        Some(SharedString::from(model_raw.to_owned()))
    } else {
        (!host.default_model.is_empty()).then(|| host.default_model.clone())
    };
    let model_name = host.model_name_for(model.as_deref());
    let effort = (!host.default_effort.is_empty()).then(|| host.default_effort.clone());
    let effort_name = (!host.default_effort_name.is_empty()).then(|| host.default_effort_name.clone());
    Some(TeamMemberPick {
        agent_id: provider.agent_id.clone(),
        agent_name: provider.agent_name.clone(),
        model,
        model_name,
        effort,
        effort_name,
        computer: host.computer.clone(),
    })
}

/// Builds native platform menu rows for adding a model across all providers and computers
/// (reused by `PhoneComposerMenu`, `TeamDraftBar`, and the mid-session Team setup panel).
pub fn teammate_add_menu_items(providers: &[TeamProviderChoice], prefix: &str) -> Vec<MenuButtonItem> {
    providers
        .iter()
        .map(|provider| {
            let svg = Icon::of_agent(&provider.agent_name).bar_symbol();
            let subtitle = provider.about();
            let build_host_models = |host: &TeamProviderHost| -> Vec<MenuButtonItem> {
                if host.models.is_empty() {
                    let id = encode_add_id(prefix, &provider.agent_id, host.computer.as_deref(), None);
                    let mut item = MenuButtonItem::new(id, provider.agent_name.clone()).svg(svg.clone());
                    if !host.quota_note.is_empty() {
                        item = item.subtitle(host.quota_note.clone());
                    }
                    return vec![item];
                }
                host.models
                    .iter()
                    .map(|m| {
                        let id = encode_add_id(prefix, &provider.agent_id, host.computer.as_deref(), Some(&m.key));
                        let mut item = MenuButtonItem::new(id, m.name.clone());
                        if !m.about.is_empty() {
                            item = item.subtitle(m.about.clone());
                        }
                        item
                    })
                    .collect()
            };

            if provider.hosts.len() == 1 {
                let host = &provider.hosts[0];
                if host.models.is_empty() {
                    let id = encode_add_id(prefix, &provider.agent_id, host.computer.as_deref(), None);
                    let mut item = MenuButtonItem::new(id, provider.agent_name.clone()).svg(svg);
                    if !subtitle.is_empty() {
                        item = item.subtitle(subtitle);
                    }
                    return item;
                }
                let mut sub = MenuButtonItem::submenu(provider.agent_name.clone(), build_host_models(host)).svg(svg);
                if !subtitle.is_empty() {
                    sub = sub.subtitle(subtitle);
                }
                return sub;
            }

            let sections: Vec<MenuButtonItem> = provider
                .hosts
                .iter()
                .map(|host| {
                    let heading = if host.manual_only {
                        SharedString::from(format!(
                            "{} \u{00b7} {}",
                            host.computer_label,
                            tr_string("app.line_team.manual_only_allowed_if_added")
                        ))
                    } else {
                        host.computer_label.clone()
                    };
                    MenuButtonItem::section(heading, build_host_models(host))
                })
                .collect();
            let mut sub = MenuButtonItem::submenu(provider.agent_name.clone(), sections).svg(svg);
            if !subtitle.is_empty() {
                sub = sub.subtitle(subtitle);
            }
            sub
        })
        .collect()
}

/// Native platform menu for editing a chosen model's row on phones/tablets: Model, Effort, Computer,
/// Change agent, what to use it for, and Remove.
fn teammate_edit_menu_items(
    providers: &[TeamProviderChoice],
    row: &TeamRow,
    show_focus_toggle: bool,
) -> Vec<MenuButtonItem> {
    let mut sections = Vec::new();
    let provider = providers.iter().find(|p| p.agent_id == row.pick.agent_id);
    let host = provider.and_then(|p| p.host_for(row.pick.computer.as_deref()));

    let mut config = Vec::new();
    if let Some(host) = host {
        if !host.models.is_empty() {
            let active_model = row.pick.model.as_deref().unwrap_or(&host.default_model);
            let rows: Vec<MenuButtonItem> = host
                .models
                .iter()
                .map(|m| {
                    let mut item = MenuButtonItem::new(format!("{EDIT_MODEL}{PART}{}", m.key), m.name.clone())
                        .checked(m.key.as_str() == active_model);
                    if !m.about.is_empty() {
                        item = item.subtitle(m.about.clone());
                    }
                    item
                })
                .collect();
            let mut sub = MenuButtonItem::submenu(tr("app.line_sidecar.model"), rows).single_selection(true);
            if let Some(name) = row.pick.model_name.as_ref().filter(|n| !n.is_empty()) {
                sub = sub.subtitle(name.clone());
            }
            config.push(sub);
        }
        if !host.efforts.is_empty() {
            let active_effort = row.pick.effort.as_deref().unwrap_or(&host.default_effort);
            let rows: Vec<MenuButtonItem> = host
                .efforts
                .iter()
                .map(|e| {
                    let mut item = MenuButtonItem::new(format!("{EDIT_EFFORT}{PART}{}", e.key), e.name.clone())
                        .checked(e.key.as_str() == active_effort);
                    if !e.about.is_empty() {
                        item = item.subtitle(e.about.clone());
                    }
                    item
                })
                .collect();
            let mut sub = MenuButtonItem::submenu(tr("app.line_agent.effort"), rows).single_selection(true);
            if let Some(name) = row.pick.effort_name.as_ref().filter(|n| !n.is_empty()) {
                sub = sub.subtitle(name.clone());
            }
            config.push(sub);
        }
    }
    if let Some(provider) = provider
        && provider.hosts.len() > 1
    {
        let rows: Vec<MenuButtonItem> = provider
            .hosts
            .iter()
            .map(|h| {
                let comp_key = h.computer.as_deref().unwrap_or("");
                let mut item =
                    MenuButtonItem::new(format!("{EDIT_COMPUTER}{PART}{comp_key}"), h.computer_label.clone())
                        .icon("desktopcomputer")
                        .svg(Icon::Computer.bar_symbol())
                        .checked(h.computer == row.pick.computer);
                if !h.quota_note.is_empty() {
                    item = item.subtitle(h.quota_note.clone());
                }
                item
            })
            .collect();
        let current_comp = host.map(|h| h.computer_label.clone()).unwrap_or_default();
        let mut sub = MenuButtonItem::submenu(tr("app.line_team.computer"), rows)
            .icon("desktopcomputer")
            .svg(Icon::Computer.bar_symbol())
            .single_selection(true);
        if !current_comp.is_empty() {
            sub = sub.subtitle(current_comp);
        }
        config.push(sub);
    }
    if providers.len() > 1 {
        let prefix = format!("{EDIT_AGENT}{PART}");
        config.push(
            MenuButtonItem::submenu(tr("app.line_team.change_agent"), teammate_add_menu_items(providers, &prefix))
                .icon("person.2")
                .svg(Icon::People.bar_symbol()),
        );
    }
    if !config.is_empty() {
        sections.push(MenuButtonItem::section(row.pick.agent_name.clone(), config));
    }

    if show_focus_toggle {
        let focus_sub = row.focus.trim();
        let mut item = MenuButtonItem::new(EDIT_FOCUS, tr("app.line_team.use_for"))
            .icon("text.alignleft")
            .svg(Icon::Plan.bar_symbol());
        if !focus_sub.is_empty() {
            item = item.subtitle(focus_sub.to_owned());
        }
        sections.push(MenuButtonItem::section("", vec![item]));
    }

    sections.push(MenuButtonItem::section(
        "",
        vec![
            MenuButtonItem::new(EDIT_REMOVE, tr("common.remove"))
                .icon("trash")
                .svg(Icon::Close.bar_symbol())
                .destructive(true),
        ],
    ));
    sections
}

fn apply_edit_menu_action(
    providers: &[TeamProviderChoice],
    row: &TeamRow,
    id: &str,
    on_pick: impl Fn(TeamMemberPick),
    on_edit_focus: impl Fn(),
    on_remove: impl Fn(),
) {
    if id == EDIT_FOCUS {
        on_edit_focus();
        return;
    }
    if id == EDIT_REMOVE {
        on_remove();
        return;
    }
    let prefix = format!("{EDIT_AGENT}{PART}");
    if let Some(rest) = id.strip_prefix(&prefix) {
        if let Some(pick) = decode_teammate_add(providers, rest) {
            on_pick(pick);
        }
        return;
    }
    let Some((kind, val)) = id.split_once(PART) else { return };
    let Some(provider) = providers.iter().find(|p| p.agent_id == row.pick.agent_id) else { return };
    let mut next = row.pick.clone();
    match kind {
        EDIT_MODEL => {
            if let Some(host) = provider.host_for(next.computer.as_deref()) {
                next.model = (!val.is_empty()).then(|| SharedString::from(val.to_owned()));
                next.model_name = host.model_name_for(next.model.as_deref());
                on_pick(next);
            }
        }
        EDIT_EFFORT => {
            if let Some(host) = provider.host_for(next.computer.as_deref()) {
                next.effort = (!val.is_empty()).then(|| SharedString::from(val.to_owned()));
                next.effort_name = host.effort_name_for(next.effort.as_deref());
                on_pick(next);
            }
        }
        EDIT_COMPUTER => {
            let computer = (!val.is_empty()).then_some(val);
            if let Some(host) = provider.host_for(computer) {
                next.computer = host.computer.clone();
                next.model = host.model_or_default(next.model.take());
                next.model_name = host.model_name_for(next.model.as_deref());
                next.effort = host.effort_or_default(next.effort.take());
                next.effort_name = host.effort_name_for(next.effort.as_deref());
                on_pick(next);
            }
        }
        _ => {}
    }
}

fn touch_slop(height: f32) -> EdgeInsets {
    let reach = ((room::touch_target() - height) / 2.0).max(0.0);
    EdgeInsets { top: px(reach), bottom: px(reach), left: px(0.0), right: px(0.0) }
}

fn square_touch_slop(size: f32) -> EdgeInsets {
    let reach = ((room::touch_target() - size) / 2.0).max(0.0);
    EdgeInsets::all(px(reach))
}

/// Quiet inline toggle chip beside the agent picker in the desktop/tablet Line composer.
pub fn team_toggle_chip(
    enabled: impl Fn() -> bool + Copy + 'static,
    model_count: impl Fn() -> usize + Copy + 'static,
    on_toggle: impl Fn() + Copy + 'static,
) -> AnyElement {
    let scale = press_scale(false);
    let height = room::small();
    let suffix = move || if enabled() { team_models(model_count()) } else { SharedString::default() };
    let spoken = move || {
        if !enabled() {
            return tr("app.line_team.start_as_a_team");
        }
        match model_count() {
            0 => tr("app.line_team.team_mode_auto_on"),
            n => tr_args("app.line_team.team_mode_models_on", &[("models", &team_models(n))]),
        }
    };
    let tip_detail = move || {
        if enabled() {
            tr("app.line_team.click_to_switch_back_to_solo")
        } else {
            tr("app.line_team.coordinate_multiple_agents_from_this_session")
        }
    };
    let mut chip = nsh_base::button()
        .h(px(height))
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1p5()
        .px_2()
        .rounded(crate::ui::paint::CORNER_SM)
        .border_1()
        .transition_all()
        .duration(INSTANT)
        .ease_out()
        .style_with(move |s| {
            if enabled() {
                s.bg(|| ink(Ink::LiveWash))
                    .border_color(|| ink(Ink::Live).opacity(0.32))
                    .text_color(crate::ui::paint::FOREGROUND)
            } else {
                s.bg(|| theme().background.opacity(0.0))
                    .border_color(|| theme().border.opacity(0.0))
                    .text_color(crate::ui::paint::MUTED_FG)
            }
        })
        .hover(move |s| {
            if enabled() {
                s.bg(|| ink(Ink::Live).opacity(0.18)).text_color(crate::ui::paint::FOREGROUND)
            } else {
                s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND)
            }
        })
        .active(move |s| s.scale(scale))
        .focus_visible(focus_ring)
        .selected(enabled)
        .test_id("composer-team-toggle")
        .accessibility_label(move || Some(spoken()))
        .on_press(on_toggle)
        .nav_focus_scoped(NavZone::Session, 1, 55, false, move || {
            on_toggle();
            true
        })
        .child(
            view()
                .flex_shrink_0()
                .style_with(move |s| {
                    if enabled() {
                        s.text_color(crate::ui::paint::LIVE)
                    } else {
                        s.text_color(crate::ui::paint::MUTED_FG)
                    }
                })
                .child(icon(Icon::People, 14.0)),
        )
        .child(
            label(Tr("app.sessions_team.team"), Type::Meta)
                .number_of_lines(1)
                .style_when(enabled, |s| s.font_weight(STRONG)),
        )
        // The strip above the field says which models the team may use; in a narrow window, saying it here too
        // would put the chip under the send button.
        .child(when(
            move || enabled() && !room::compact(),
            move || {
                view()
                    .flex_row()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .child(label("\u{00b7}", Type::Meta).text_color(|| theme().muted_foreground.opacity(0.65)))
                    .child(
                        label(suffix, Type::Micro).tabular_nums().number_of_lines(1).text_color(crate::ui::paint::LIVE),
                    )
            },
        ));
    if is_desktop() {
        chip = chip.child(hint_with_detail(
            || tr("app.sessions_team.team"),
            tip_detail,
            Placement::Top,
            Some("team-toggle-tooltip"),
        ));
    }
    chip.into_element()
}

/// Quick-add provider chip used as a one-click shortcut in the empty mid-session Team setup panel.
pub fn team_pick_chip(
    agent_name: SharedString,
    detail: SharedString,
    picked: impl Fn() -> bool + Copy + 'static,
    on_toggle: impl Fn() + Copy + 'static,
    nav_order: u16,
    test_id: &str,
) -> AnyElement {
    let scale = press_scale(false);
    let touch = room::fingers();
    let h = if touch { 36.0 } else { 28.0 };
    let spoken_name = agent_name.clone();
    let spoken = move || {
        if picked() {
            tr_args("app.line_team.remove_agent_from_team", &[("agent", &spoken_name)])
        } else {
            tr_args("app.line_team.add_agent_to_team", &[("agent", &spoken_name)])
        }
    };
    let mut chip = nsh_base::button()
        .h(px(h))
        .when(touch, |b| b.hit_slop(touch_slop(h)))
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .border_1()
        .transition_all()
        .duration(INSTANT)
        .ease_out()
        .style_with(move |s| {
            if picked() {
                s.bg(|| ink(Ink::LiveWash))
                    .border_color(|| ink(Ink::Live).opacity(0.38))
                    .text_color(crate::ui::paint::FOREGROUND)
            } else {
                s.bg(crate::ui::paint::CARD)
                    .border_color(crate::ui::paint::BORDER)
                    .text_color(crate::ui::paint::FOREGROUND)
            }
        })
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .active(move |s| s.scale(scale))
        .focus_visible(focus_ring)
        .selected(picked)
        .test_id(test_id)
        .accessibility_label(move || Some(spoken()))
        .on_press(on_toggle)
        .nav_focus_scoped(NavZone::Stage, 1, nav_order, false, move || {
            on_toggle();
            true
        })
        .child(
            view()
                .flex_shrink_0()
                .style_with(move |s| {
                    if picked() {
                        s.text_color(crate::ui::paint::LIVE)
                    } else {
                        s.text_color(crate::ui::paint::MUTED_FG)
                    }
                })
                .child(icon_of(move || if picked() { Icon::Check } else { Icon::Plus }, 12.5)),
        )
        .child(view().flex_shrink_0().child(icon(Icon::of_agent(&agent_name), 13.5)))
        .child(label(agent_name.clone(), Type::Meta).number_of_lines(1).style_when(picked, |s| s.font_weight(STRONG)));
    if is_desktop() && !detail.is_empty() {
        let name_tip = stored(agent_name);
        let detail_tip = stored(detail);
        chip = chip.child(hint_with_detail(move || name_tip.get(), move || detail_tip.get(), Placement::Top, None));
    }
    chip.into_element()
}

/// Shared desktop/mobile picker of a model for the team, supporting provider, computer, model, and
/// reasoning effort selection with reactive checkmark tracking. `taken` says whether another row has
/// a model already.
#[allow(clippy::too_many_arguments)]
fn teammate_picker_button(
    zone: NavZone,
    nav_col: u8,
    nav_order: u16,
    providers: Stored<Rc<dyn Fn() -> Vec<TeamProviderChoice>>>,
    current: impl Fn() -> Option<TeamMemberPick> + Copy + 'static,
    trigger_label: impl Fn() -> SharedString + Copy + 'static,
    trigger_icon: impl Fn() -> Icon + Copy + 'static,
    spoken: impl Fn() -> SharedString + Copy + 'static,
    test_id: &str,
    taken: impl Fn(&TeamMemberPick) -> bool + Copy + 'static,
    on_pick: impl Fn(TeamMemberPick) + Copy + 'static,
) -> AnyElement {
    let scale = press_scale(false);
    if !is_desktop() {
        let touch = room::fingers();
        let h = if touch { 32.0 } else { 24.0 };
        let chip = nsh_base::button()
            .h(px(h))
            .when(touch, |b| b.hit_slop(touch_slop(h)))
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .rounded(crate::ui::paint::CORNER_SM)
            .bg(crate::ui::paint::CARD)
            .border_1()
            .border_color(crate::ui::paint::BORDER)
            .text_color(crate::ui::paint::FOREGROUND)
            .active(move |s| s.scale(scale))
            .accessibility_label(move || Some(spoken()))
            .child(view().flex_shrink_0().child(icon_of(trigger_icon, 12.5)))
            .child(label(trigger_label, Type::Micro).font_weight(FontWeight::MEDIUM).number_of_lines(1));
        let items = move || {
            let list = providers.get()();
            vec![MenuButtonItem::section(tr("app.line_team.choose_model"), teammate_add_menu_items(&list, ""))]
        };
        let take = move |id: &str| {
            let list = untracked(|| providers.get()());
            if let Some(pick) = decode_teammate_add(&list, id) {
                on_pick(pick);
            }
        };
        return system_menu(spoken, items, take, chip).test_id(test_id).into_element();
    }

    let listed = signal(false);
    let trigger = nsh_base::button()
        .h(px(24.0))
        .max_w(px(CHIP_MAX_W))
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .px_2()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::CARD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .text_color(crate::ui::paint::FOREGROUND)
        .transition_all()
        .duration(INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .active(move |s| s.bg(|| theme().border.opacity(0.45)).scale(scale))
        .selected(move || listed.get())
        .style_when(move || listed.get(), |s| s.bg(crate::ui::paint::MUTED))
        .focus_visible(focus_ring)
        .test_id(test_id)
        .accessibility_label(move || Some(spoken()))
        .nav_focus_scoped(zone, nav_col, nav_order, false, move || {
            listed.update(|open| *open = !*open);
            true
        })
        .child(view().flex_shrink_0().child(icon_of(trigger_icon, 12.5)))
        .child(
            label(trigger_label, Type::Micro)
                .font_weight(FontWeight::MEDIUM)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0)),
        )
        .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronDown, 11.0)));

    let content = move || {
        let initial_list = untracked(|| providers.get()());
        let initial_cur = untracked(current);
        let init_agent = initial_cur
            .as_ref()
            .map(|c| c.agent_id.clone())
            .filter(|id| initial_list.iter().any(|p| p.agent_id == *id))
            .or_else(|| initial_list.first().map(|p| p.agent_id.clone()))
            .unwrap_or_default();
        let init_comp = initial_cur.as_ref().and_then(|c| c.computer.clone()).or_else(|| {
            initial_list
                .iter()
                .find(|p| p.agent_id == init_agent)
                .and_then(|p| p.hosts.first())
                .and_then(|h| h.computer.clone())
        });
        let init_effort = initial_cur.as_ref().and_then(|c| c.effort.clone()).or_else(|| {
            initial_list
                .iter()
                .find(|p| p.agent_id == init_agent)
                .and_then(|p| p.host_for(init_comp.as_deref()))
                .filter(|h| !h.default_effort.is_empty())
                .map(|h| h.default_effort.clone())
        });

        let viewed_agent = signal(init_agent);
        let viewed_computer = signal(init_comp);
        let draft_effort = signal(init_effort);

        let all_providers = computed(move || providers.get()());
        let active_provider = computed(move || {
            let list = all_providers.get();
            let wanted = viewed_agent.get();
            list.iter().find(|p| p.agent_id == wanted).or_else(|| list.first()).cloned()
        });
        let active_host = computed(move || {
            let provider = active_provider.get()?;
            let comp = viewed_computer.get();
            provider.host_for(comp.as_deref()).cloned()
        });

        // `model`, or else the row's own, on the computer shown and with the effort shown.
        let selection = move |model: Option<SharedString>| {
            let provider = active_provider.get_untracked()?;
            let host = active_host.get_untracked()?;
            let own = untracked(current).filter(|c| c.agent_id == provider.agent_id).and_then(|c| c.model);
            let model = host.model_or_default(model.or(own));
            let effort = host.effort_or_default(draft_effort.get_untracked());
            Some(TeamMemberPick {
                model_name: host.model_name_for(model.as_deref()),
                effort_name: host.effort_name_for(effort.as_deref()),
                agent_id: provider.agent_id,
                agent_name: provider.agent_name,
                model,
                effort,
                computer: host.computer,
            })
        };
        let pick_model = move |model: Option<SharedString>| {
            listed.set(false);
            if let Some(pick) = selection(model) {
                on_pick(pick);
            }
        };
        // Another computer or effort goes to the row at once. When another row has that model already,
        // it waits for the model picked next, which may be a different one.
        let adjust_row = move || {
            if let Some(pick) = selection(None).filter(|pick| !untracked(|| taken(pick))) {
                on_pick(pick);
            }
        };

        let provider_pills = when(
            move || all_providers.with(|l| l.len() > 1),
            move || {
                view().flex_row().flex_wrap().gap_1().px_1p5().pb_1().child(each(
                    move || all_providers.get(),
                    |p: &TeamProviderChoice| p.agent_id.clone(),
                    move |p, idx| {
                        let aid = p.with_untracked(|p| p.agent_id.clone());
                        let name = p.with_untracked(|p| p.agent_name.clone());
                        let aid_stored = stored(aid.clone());
                        let aid_click = aid.clone();
                        let aid_nav = aid.clone();
                        let is_viewed = move || viewed_agent.with(|v| aid_stored.with(|a| *v == *a));
                        let is_current = move || current().is_some_and(|c| aid_stored.with(|a| c.agent_id == *a));
                        let switch_to = move |target: &SharedString| {
                            viewed_agent.set(target.clone());
                            let list = all_providers.get_untracked();
                            if let Some(prov) = list.iter().find(|p| p.agent_id == *target) {
                                let cur = untracked(current);
                                let preferred_comp = cur
                                    .as_ref()
                                    .filter(|c| c.agent_id == *target)
                                    .and_then(|c| c.computer.clone())
                                    .or_else(|| prov.hosts.first().and_then(|h| h.computer.clone()));
                                viewed_computer.set(preferred_comp.clone());
                                let eff = cur
                                    .as_ref()
                                    .filter(|c| c.agent_id == *target)
                                    .and_then(|c| c.effort.clone())
                                    .or_else(|| {
                                        prov.host_for(preferred_comp.as_deref())
                                            .filter(|h| !h.default_effort.is_empty())
                                            .map(|h| h.default_effort.clone())
                                    });
                                draft_effort.set(eff);
                            }
                        };
                        let order = idx.get_untracked().min(u16::MAX as usize) as u16;
                        nsh_base::button()
                            .h(px(26.0))
                            .px_2()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .rounded(crate::ui::paint::CORNER_SM)
                            .border_1()
                            .transition_all()
                            .duration(INSTANT)
                            .ease_out()
                            .style_with(move |s| {
                                if is_viewed() {
                                    s.bg(crate::ui::paint::SELECTION)
                                        .border_color(crate::ui::paint::BORDER)
                                        .text_color(crate::ui::paint::FOREGROUND)
                                } else {
                                    s.bg(|| theme().background.opacity(0.0))
                                        .border_color(|| theme().border.opacity(0.0))
                                        .text_color(crate::ui::paint::MUTED_FG)
                                }
                            })
                            .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
                            .focus_visible(focus_ring)
                            .selected(is_viewed)
                            .test_id(&format!("team-picker-provider-{}", aid_click.as_str()))
                            .accessibility_label({
                                let name = name.clone();
                                move || Some(name.clone())
                            })
                            .on_press(move || switch_to(&aid_click))
                            .nav_focus_scoped(zone, 0, order, untracked(is_viewed), move || {
                                switch_to(&aid_nav);
                                true
                            })
                            .child(icon(Icon::of_agent(&name), 13.0))
                            .child(
                                label(name, Type::Micro)
                                    .number_of_lines(1)
                                    .style_when(is_viewed, |s| s.font_weight(STRONG)),
                            )
                            .child(when(is_current, || view().size(px(5.0)).rounded_full().bg(crate::ui::paint::LIVE)))
                    },
                ))
            },
        );

        let computer_pills = when(
            move || active_provider.with(|p| p.as_ref().is_some_and(|p| p.hosts.len() > 1)),
            move || {
                view().px_1p5().pb_1().gap_1().child(heading(tr("app.line_team.computer"))).child(
                    view().flex_row().flex_wrap().gap_1().child(each(
                        move || active_provider.get().map(|p| p.hosts).unwrap_or_default(),
                        |h: &TeamProviderHost| h.computer_label.clone(),
                        move |h, idx| {
                            let comp = h.with_untracked(|h| h.computer.clone());
                            let comp_label = h.with_untracked(|h| h.computer_label.clone());
                            let comp_stored = stored(comp.clone());
                            let comp_click = comp.clone();
                            let comp_nav = comp.clone();
                            let is_chosen = move || viewed_computer.with(|v| comp_stored.with(|c| *v == *c));
                            let pick_comp = move |target: &Option<SharedString>| {
                                viewed_computer.set(target.clone());
                                if let Some(prov) = active_provider.get_untracked()
                                    && let Some(host) = prov.host_for(target.as_deref())
                                {
                                    draft_effort.set(host.effort_or_default(draft_effort.get_untracked()));
                                    if untracked(current).is_some_and(|c| c.agent_id == prov.agent_id) {
                                        adjust_row();
                                    }
                                }
                            };
                            let order = idx.get_untracked().min(u16::MAX as usize) as u16;
                            nsh_base::button()
                                .h(px(24.0))
                                .px_2()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .rounded(crate::ui::paint::CORNER_SM)
                                .border_1()
                                .transition_all()
                                .duration(INSTANT)
                                .ease_out()
                                .style_with(move |s| {
                                    if is_chosen() {
                                        s.bg(crate::ui::paint::SELECTION)
                                            .border_color(crate::ui::paint::BORDER)
                                            .text_color(crate::ui::paint::FOREGROUND)
                                    } else {
                                        s.bg(|| theme().background.opacity(0.0))
                                            .border_color(|| theme().border.opacity(0.0))
                                            .text_color(crate::ui::paint::MUTED_FG)
                                    }
                                })
                                .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
                                .focus_visible(focus_ring)
                                .selected(is_chosen)
                                .test_id(&format!("team-picker-computer-{}", comp_label.as_str()))
                                .accessibility_label({
                                    let comp_label = comp_label.clone();
                                    move || Some(comp_label.clone())
                                })
                                .on_press(move || pick_comp(&comp_click))
                                .nav_focus_scoped(zone, 1, order, untracked(is_chosen), move || {
                                    pick_comp(&comp_nav);
                                    true
                                })
                                .child(icon(Icon::Computer, 12.0))
                                .child(
                                    label(comp_label, Type::Micro)
                                        .number_of_lines(1)
                                        .style_when(is_chosen, |s| s.font_weight(STRONG)),
                                )
                        },
                    )),
                )
            },
        );

        let models_list = dynamic(move || {
            let Some(provider) = active_provider.get() else {
                return view().into_element();
            };
            let Some(host) = active_host.get() else {
                return view().into_element();
            };
            let provider_id = provider.agent_id.clone();
            let (pid, here) = (stored(provider_id.clone()), stored(host.clone()));
            // The row, while the picker shows what it has.
            let row_shown = move || {
                current().filter(|c| {
                    pid.with(|p| c.agent_id == *p)
                        && here.with(|h| {
                            c.computer == h.computer
                                && h.effort_or_default(c.effort.clone()) == h.effort_or_default(draft_effort.get())
                        })
                })
            };
            let default_model = host.default_model.clone();
            let quota_note = host.quota_note.clone();
            if host.models.is_empty() {
                let is_chosen = move || row_shown().is_some();
                let agent_name = provider.agent_name.clone();
                let about = host.subtitle();
                return row()
                    .selected(is_chosen)
                    .style_when(is_chosen, |s| s.bg(crate::ui::paint::SELECTION))
                    .test_id(&format!("team-picker-model-default-{}", provider_id.as_str()))
                    .accessibility_label({
                        let agent_name = agent_name.clone();
                        move || Some(agent_name.clone())
                    })
                    .on_press(move || pick_model(None))
                    .nav_focus_scoped(zone, 2, 0, untracked(is_chosen), move || {
                        pick_model(None);
                        true
                    })
                    .child(view().flex_shrink_0().child(icon(Icon::of_agent(&agent_name), 14.0)))
                    .child(
                        view().flex_1().min_w(px(0.0)).child(label(agent_name, Type::Step).number_of_lines(1)).child(
                            when(
                                {
                                    let has = !about.is_empty();
                                    move || has
                                },
                                {
                                    let about = about.clone();
                                    move || {
                                        label(about.clone(), Type::Micro)
                                            .number_of_lines(1)
                                            .text_color(crate::ui::paint::MUTED_FG)
                                    }
                                },
                            ),
                        ),
                    )
                    .child(tick(14.0, is_chosen))
                    .into_element();
            }

            let rows: Vec<AnyElement> = host
                .models
                .iter()
                .enumerate()
                .map(|(idx, m)| {
                    let model_key = m.key.clone();
                    let model_name = m.name.clone();
                    let about = m.about.clone();
                    let is_default = !default_model.is_empty() && m.key == default_model;
                    let mk = stored(model_key.clone());
                    let dm = stored(default_model.clone());
                    let is_chosen = move || {
                        row_shown().is_some_and(|c| {
                            dm.with(|dm| {
                                let cur_model = c.model.as_deref().unwrap_or(dm.as_str());
                                mk.with(|mk| cur_model == mk.as_str())
                            })
                        })
                    };
                    let mk_press = model_key.clone();
                    let mk_nav = model_key.clone();
                    let order = idx.min(u16::MAX as usize) as u16;
                    row()
                        .selected(is_chosen)
                        .style_when(is_chosen, |s| s.bg(crate::ui::paint::SELECTION))
                        .test_id(&format!("team-picker-model-{}", model_key.as_str()))
                        .accessibility_label({
                            let model_name = model_name.clone();
                            move || Some(model_name.clone())
                        })
                        .on_press(move || pick_model(Some(mk_press.clone())))
                        .nav_focus_scoped(zone, 2, order, untracked(is_chosen), move || {
                            pick_model(Some(mk_nav.clone()));
                            true
                        })
                        .child(
                            view()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap_1p5()
                                        .min_w(px(0.0))
                                        .child(
                                            label(model_name, Type::Step)
                                                .number_of_lines(1)
                                                .flex_shrink(1.0)
                                                .min_w(px(0.0))
                                                .style_when(is_chosen, |s| s.font_weight(STRONG)),
                                        )
                                        .child(when(
                                            move || is_default && !is_chosen(),
                                            || {
                                                label(Tr("common.default"), Type::Micro)
                                                    .flex_shrink_0()
                                                    .text_color(crate::ui::paint::MUTED_FG)
                                            },
                                        )),
                                )
                                .child(when(
                                    {
                                        let has = !about.is_empty();
                                        move || has
                                    },
                                    {
                                        let about = about.clone();
                                        move || {
                                            label(about.clone(), Type::Micro)
                                                .number_of_lines(1)
                                                .text_color(crate::ui::paint::MUTED_FG)
                                        }
                                    },
                                )),
                        )
                        .child(tick(14.0, is_chosen))
                        .into_element()
                })
                .collect();

            let quota_footer = (!quota_note.is_empty()).then(|| {
                view()
                    .px_2()
                    .pt_1()
                    .child(label(quota_note, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG))
            });
            let manual_only_note = host.manual_only.then(|| {
                view().flex_row().items_center().px_2().pt_1().child(team_access_badge(
                    "team-picker-manual-only-note",
                    "app.line_team.manual_only_allowed_if_added",
                ))
            });
            view()
                .gap_0p5()
                .child(
                    scroll()
                        .max_h(px(LIST_MAX_H))
                        .label(Tr("app.line_agent.models"))
                        .child(view().gap_0p5().children(rows)),
                )
                .child(manual_only_note)
                .child(quota_footer)
                .into_element()
        });

        let effort_section = when(
            move || active_host.with(|h| h.as_ref().is_some_and(|h| !h.efforts.is_empty())),
            move || {
                let effort_value = move || {
                    let Some(host) = active_host.get() else { return Effort::default() };
                    let chosen =
                        draft_effort.get().filter(|e| !e.is_empty()).unwrap_or_else(|| host.default_effort.clone());
                    Effort { levels: host.efforts, chosen, default: host.default_effort }
                };
                let choose_effort = move |key: &SharedString| {
                    let next = (!key.is_empty()).then(|| key.clone());
                    draft_effort.set(next);
                    if let (Some(prov), Some(host)) = (active_provider.get_untracked(), active_host.get_untracked())
                        && untracked(current)
                            .is_some_and(|c| c.agent_id == prov.agent_id && c.computer == host.computer)
                    {
                        adjust_row();
                    }
                };
                view()
                    .mt_1()
                    .pt_1p5()
                    .px_1p5()
                    .border_t(px(1.0))
                    .border_color(crate::ui::paint::BORDER)
                    .child(effort_slider_row(|| tr("app.line_agent.effort"), effort_value, choose_effort, 3))
            },
        );

        let width = if all_providers.with_untracked(|l| l.len() > 1) { CARD_W_MULTI } else { CARD_W_SOLO };
        let body = view()
            .gap_0p5()
            .child(heading(tr("app.line_team.choose_model")))
            .child(provider_pills)
            .child(computer_pills)
            .child(models_list)
            .child(effort_section);
        card(width).test_id("team-agent-picker").child(body)
    };

    animate_popover(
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
            .trigger(trigger)
            .child(focus_scope(
                zone,
                move || listed.get(),
                true,
                Some(Rc::new(move || {
                    listed.set(false);
                    true
                })),
                move || dynamic(content),
            )),
        Placement::Top,
        Align::Start,
    )
    .into_element()
}

fn pick_is_manual_only(providers: &[TeamProviderChoice], pick: &TeamMemberPick) -> bool {
    providers
        .iter()
        .find(|p| p.agent_id.eq_ignore_ascii_case(&pick.agent_id))
        .and_then(|p| p.host_for(pick.computer.as_deref()))
        .is_some_and(|h| h.manual_only)
}

fn team_access_badge(test_id: &str, key: &'static str) -> View {
    view().flex_shrink_0().px_1p5().py(px(1.5)).rounded(px(5.0)).bg(crate::ui::paint::LIVE_WASH).test_id(test_id).child(
        label(Tr(key), Type::Micro)
            .font_weight(FontWeight::MEDIUM)
            .number_of_lines(1)
            .text_color(crate::ui::paint::LIVE),
    )
}

fn allowed_for_team_badge(test_id: &str) -> View {
    team_access_badge(test_id, "app.line_team.allowed_for_this_team")
}

fn use_for_spoken(model: &str) -> SharedString {
    SharedString::from(tr_args_string("app.line_team.what_to_use_for", &[("model", &model)]))
}

fn remove_spoken(model: &str) -> SharedString {
    tr_args("app.line_team.remove_agent_from_team", &[("agent", &model)])
}

/// Shared editable list of the models a team's lead may use (agent/model/effort/computer picker,
/// what to use it for, remove button), for both [`TeamDraftBar`] and the mid-session Team setup panel.
pub fn team_member_rows(
    zone: NavZone,
    rows: Memo<Vec<TeamRow>>,
    providers: Stored<Rc<dyn Fn() -> Vec<TeamProviderChoice>>>,
    on_change: impl Fn(u64, TeamMemberPick) + Copy + 'static,
    on_focus: impl Fn(u64, String) + Copy + 'static,
    on_remove: impl Fn(u64) + Copy + 'static,
) -> AnyElement {
    let member_row = move |row_sig: ReadSignal<TeamRow>, idx: ReadSignal<usize>| {
        let uid = row_sig.with_untracked(|r| r.uid);
        let row_slot = idx.get_untracked().min(50) as u16;
        let base_order = 100 + row_slot * 10;
        let current_pick = move || Some(row_sig.with(|r| r.pick.clone()));
        let agent_label = move || row_sig.with(|r| r.pick.summary_label());
        let agent_icon = move || row_sig.with(|r| Icon::of_agent(&r.pick.agent_name));
        let focus_spoken = move || use_for_spoken(&agent_label());
        let remove_spoken = move || remove_spoken(&agent_label());
        let scale = press_scale(false);

        let agent_btn = if !is_desktop() {
            let touch = room::fingers();
            let h = if touch { 32.0 } else { 24.0 };
            let chip = nsh_base::button()
                .h(px(h))
                .when(touch, |b| b.hit_slop(touch_slop(h)))
                .max_w(px(CHIP_MAX_W))
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .rounded(crate::ui::paint::CORNER_SM)
                .bg(crate::ui::paint::CARD)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .text_color(crate::ui::paint::FOREGROUND)
                .active(move |s| s.scale(scale))
                .accessibility_label(move || Some(agent_label()))
                .child(view().flex_shrink_0().child(icon_of(agent_icon, 12.5)))
                .child(
                    label(agent_label, Type::Micro)
                        .font_weight(FontWeight::MEDIUM)
                        .number_of_lines(1)
                        .flex_shrink(1.0)
                        .min_w(px(0.0)),
                )
                .child(
                    view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronDown, 11.0)),
                );
            let items = move || {
                let list = providers.get()();
                let r = row_sig.get();
                teammate_edit_menu_items(&list, &r, false)
            };
            let take = move |id: &str| {
                let list = untracked(|| providers.get()());
                let r = row_sig.get_untracked();
                apply_edit_menu_action(&list, &r, id, move |pick| on_change(uid, pick), || {}, move || on_remove(uid));
            };
            system_menu(agent_label, items, take, chip).test_id(&format!("team-member-agent-{uid}")).into_element()
        } else {
            teammate_picker_button(
                zone,
                2,
                base_order,
                providers,
                current_pick,
                agent_label,
                agent_icon,
                agent_label,
                &format!("team-member-agent-{uid}"),
                move |pick| rows.with(|rows| rows.iter().any(|r| r.uid != uid && r.pick.same_model(pick))),
                move |pick| on_change(uid, pick),
            )
        };

        let focus_field = input()
            .flex_1()
            .min_w(px(FOCUS_MIN_W))
            .h(px(if room::fingers() { 32.0 } else { 24.0 }))
            .px_2()
            .rounded(crate::ui::paint::CORNER_SM)
            .bg(|| theme().background.opacity(0.0))
            .focus(|s| s.bg(crate::ui::paint::CARD))
            .text_color(crate::ui::paint::FOREGROUND)
            .placeholder(Tr("app.line_team.use_for_optional"))
            .placeholder_color(|| color(theme().muted_foreground))
            .caret_color(|| color(theme().ring))
            .label(focus_spoken)
            .value(move || row_sig.with(|r| r.focus.to_string()))
            .on_change(move |v: &str| on_focus(uid, v.to_owned()))
            .test_id(&format!("team-member-focus-{uid}"));

        let remove_btn = small_icon_button(Icon::Close, remove_spoken)
            .test_id(&format!("team-member-remove-{uid}"))
            .on_press(move || on_remove(uid))
            .nav_focus_scoped(zone, 2, base_order + 4, false, move || {
                on_remove(uid);
                true
            });
        let is_manual_only = computed(move || {
            let list = providers.get()();
            row_sig.with(|r| pick_is_manual_only(&list, &r.pick))
        });

        view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .px_2()
            .py_1()
            .rounded(crate::ui::paint::CORNER_SM)
            .bg(|| theme().muted.opacity(0.55))
            .child(agent_btn)
            .child(when(
                move || is_manual_only.get(),
                move || allowed_for_team_badge(&format!("team-member-allowed-for-team-{uid}")),
            ))
            .child(focus_field)
            .child(remove_btn)
    };

    view().gap_1().child(each(move || rows.get(), |r: &TeamRow| r.uid, member_row)).into_element()
}

/// Button that picks another model for the team.
fn add_team_model_button(
    zone: NavZone,
    nav_order: u16,
    providers: Stored<Rc<dyn Fn() -> Vec<TeamProviderChoice>>>,
    test_id: &'static str,
    on_add: impl Fn(TeamMemberPick) + Copy + 'static,
) -> impl IntoElement {
    when(
        move || !providers.get()().is_empty(),
        move || {
            teammate_picker_button(
                zone,
                2,
                nav_order,
                providers,
                || None,
                || tr("app.line_team.add_model"),
                || Icon::Plus,
                || tr("app.line_team.add_model"),
                test_id,
                |_| false,
                on_add,
            )
        },
    )
}

/// What goes under the chosen models: the button that adds one, and that each is good for several
/// teammates.
pub fn add_team_model_row(
    zone: NavZone,
    providers: Stored<Rc<dyn Fn() -> Vec<TeamProviderChoice>>>,
    test_id: &'static str,
    on_add: impl Fn(TeamMemberPick) + Copy + 'static,
) -> AnyElement {
    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .pt_0p5()
        .child(add_team_model_button(zone, 900, providers, test_id, on_add))
        .child(several_of_each())
        .into_element()
}

fn several_of_each() -> impl IntoElement {
    label(Tr("app.line_team.lead_can_start_several_of_each"), Type::Micro).text_color(crate::ui::paint::MUTED_FG)
}

/// Inline New Session Team strip rendered inside `Line.over` (desktop/tablet) or as a frosted
/// floating pill above the phone capsule (`afloat`).
pub struct TeamDraftBar<Lead, Rows, Providers, Close, Add, Change, Focus, Remove> {
    pub lead: Lead,
    pub rows: Rows,
    pub providers: Providers,
    pub on_close: Close,
    pub on_add: Add,
    pub on_change: Change,
    pub on_focus: Focus,
    pub on_remove: Remove,
}

type AddPickFn = Stored<Rc<dyn Fn(TeamMemberPick)>>;
type ChangePickFn = Stored<Rc<dyn Fn(u64, TeamMemberPick)>>;
type FocusFn = Stored<Rc<dyn Fn(u64, String)>>;

struct TeamDraftBarInner {
    lead: Stored<Rc<dyn Fn() -> SharedString>>,
    rows: Stored<Rc<dyn Fn() -> Vec<TeamRow>>>,
    providers: Stored<Rc<dyn Fn() -> Vec<TeamProviderChoice>>>,
    on_close: Stored<Rc<dyn Fn()>>,
    on_add: AddPickFn,
    on_change: ChangePickFn,
    on_focus: FocusFn,
    on_remove: Stored<Rc<dyn Fn(u64)>>,
}

impl<Lead, Rows, Providers, Close, Add, Change, Focus, Remove>
    TeamDraftBar<Lead, Rows, Providers, Close, Add, Change, Focus, Remove>
where
    Lead: Fn() -> SharedString + 'static,
    Rows: Fn() -> Vec<TeamRow> + 'static,
    Providers: Fn() -> Vec<TeamProviderChoice> + 'static,
    Close: Fn() + 'static,
    Add: Fn(TeamMemberPick) + 'static,
    Change: Fn(u64, TeamMemberPick) + 'static,
    Focus: Fn(u64, String) + 'static,
    Remove: Fn(u64) + 'static,
{
    pub fn build(self) -> AnyElement {
        build_team_draft_bar(TeamDraftBarInner {
            lead: stored(Rc::new(self.lead)),
            rows: stored(Rc::new(self.rows)),
            providers: stored(Rc::new(self.providers)),
            on_close: stored(Rc::new(self.on_close)),
            on_add: stored(Rc::new(self.on_add)),
            on_change: stored(Rc::new(self.on_change)),
            on_focus: stored(Rc::new(self.on_focus)),
            on_remove: stored(Rc::new(self.on_remove)),
        })
    }
}

fn build_team_draft_bar(bar: TeamDraftBarInner) -> AnyElement {
    let TeamDraftBarInner { lead, rows, providers, on_close, on_add, on_change, on_focus, on_remove } = bar;

    let lead_text = move || lead.get()();
    let rows_memo = computed(move || rows.get()());
    let has_rows = computed(move || rows_memo.with(|r| !r.is_empty()));
    let has_providers = move || !providers.get()().is_empty();
    let close = move || on_close.get()();
    let add = move |pick: TeamMemberPick| on_add.get()(pick);
    let change = move |uid: u64, pick: TeamMemberPick| on_change.get()(uid, pick);
    let set_focus = move |uid: u64, text: String| on_focus.get()(uid, text);
    let remove = move |uid: u64| on_remove.get()(uid);

    let arrives = motion().entering(line_arrives());

    if super::super::afloat() {
        let editing_focus = signal(None::<u64>);
        let header = view()
            .flex_row()
            .items_center()
            .gap_1p5()
            .child(view().text_color(crate::ui::paint::LIVE).child(icon(Icon::People, 13.5)))
            .child(
                label(Tr("app.sessions_team.team"), Type::Meta).font_weight(STRONG).text_color(crate::ui::paint::LIVE),
            )
            .child(label("\u{00b7}", Type::Meta).text_color(|| theme().muted_foreground.opacity(0.65)))
            .child(
                label(move || tr_args("app.line_team.lead_name", &[("name", &lead_text())]), Type::Meta)
                    .number_of_lines(1)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .text_color(crate::ui::paint::MUTED_FG),
            )
            .child(view().flex_1().min_w(px(0.0)))
            .child(when(has_providers, move || {
                teammate_picker_button(
                    NavZone::Session,
                    2,
                    50,
                    providers,
                    || None,
                    || tr("common.add"),
                    || Icon::Plus,
                    || tr("app.line_team.add_model"),
                    "team-add-member",
                    |_| false,
                    add,
                )
            }))
            .child(
                small_icon_button(Icon::Close, || tr("app.line_team.switch_to_solo"))
                    .hit_slop(square_touch_slop(room::small()))
                    .test_id("team-strip-close")
                    .on_press(close),
            );

        let body = view()
            .child(when(
                move || !has_rows.get(),
                || {
                    label(Tr("app.line_team.auto_lead_plans_and_picks"), Type::Micro)
                        .text_color(crate::ui::paint::MUTED_FG)
                },
            ))
            .child(when(
                move || has_rows.get(),
                move || {
                    view()
                        .gap_1p5()
                        .child(each(
                            move || rows_memo.get(),
                            |r: &TeamRow| r.uid,
                            move |r, _| {
                                let uid = r.with_untracked(|row| row.uid);
                                let summary = move || r.with(|row| row.pick.summary_label());
                                let agent_icon = move || r.with(|row| Icon::of_agent(&row.pick.agent_name));
                                let remove_label = move || remove_spoken(&summary());
                                let focus_spoken = move || use_for_spoken(&summary());
                                let show_focus = computed(move || {
                                    editing_focus.get() == Some(uid) || r.with(|row| !row.focus.is_empty())
                                });
                                let chip_h = 32.0;
                                let chip_face = nsh_base::button()
                                    .h(px(chip_h))
                                    .hit_slop(touch_slop(chip_h))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .px_2()
                                    .rounded(crate::ui::paint::CORNER_SM)
                                    .bg(crate::ui::paint::MUTED)
                                    .text_color(crate::ui::paint::FOREGROUND)
                                    .accessibility_label(move || Some(summary()))
                                    .child(view().flex_shrink_0().child(icon_of(agent_icon, 12.5)))
                                    .child(
                                        label(summary, Type::Micro)
                                            .font_weight(FontWeight::MEDIUM)
                                            .number_of_lines(1)
                                            .flex_shrink(1.0)
                                            .min_w(px(0.0)),
                                    )
                                    .child(
                                        view()
                                            .flex_shrink_0()
                                            .text_color(crate::ui::paint::MUTED_FG)
                                            .child(icon(Icon::ChevronDown, 11.0)),
                                    );
                                let items = move || {
                                    let list = providers.get()();
                                    let row = r.get();
                                    teammate_edit_menu_items(&list, &row, true)
                                };
                                let take = move |id: &str| {
                                    let list = untracked(|| providers.get()());
                                    let row = r.get_untracked();
                                    apply_edit_menu_action(
                                        &list,
                                        &row,
                                        id,
                                        move |pick| change(uid, pick),
                                        move || {
                                            editing_focus
                                                .update(|cur| *cur = if *cur == Some(uid) { None } else { Some(uid) });
                                        },
                                        move || {
                                            if editing_focus.get_untracked() == Some(uid) {
                                                editing_focus.set(None);
                                            }
                                            remove(uid);
                                        },
                                    );
                                };
                                let chip = system_menu(summary, items, take, chip_face)
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .test_id(&format!("team-member-agent-{uid}"));
                                let focus_toggle = nsh_base::button()
                                    .size(px(chip_h))
                                    .hit_slop(square_touch_slop(chip_h))
                                    .flex_shrink_0()
                                    .items_center()
                                    .justify_center()
                                    .rounded(crate::ui::paint::CORNER_SM)
                                    .style_with(move |s| {
                                        if show_focus.get() {
                                            s.bg(crate::ui::paint::SELECTION).text_color(crate::ui::paint::FOREGROUND)
                                        } else {
                                            s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::MUTED_FG)
                                        }
                                    })
                                    .accessibility_label(move || Some(focus_spoken()))
                                    .test_id(&format!("team-member-focus-toggle-{uid}"))
                                    .on_press(move || {
                                        editing_focus
                                            .update(|cur| *cur = if *cur == Some(uid) { None } else { Some(uid) });
                                    })
                                    .child(icon(Icon::Plan, 13.0));
                                let remove_btn = nsh_base::button()
                                    .size(px(chip_h))
                                    .hit_slop(square_touch_slop(chip_h))
                                    .flex_shrink_0()
                                    .items_center()
                                    .justify_center()
                                    .rounded(crate::ui::paint::CORNER_SM)
                                    .bg(crate::ui::paint::MUTED)
                                    .text_color(crate::ui::paint::MUTED_FG)
                                    .accessibility_label(move || Some(remove_label()))
                                    .test_id(&format!("team-member-remove-{uid}"))
                                    .on_press(move || {
                                        if editing_focus.get_untracked() == Some(uid) {
                                            editing_focus.set(None);
                                        }
                                        remove(uid);
                                    })
                                    .child(icon(Icon::Close, 12.5));

                                let focus_input = when(
                                    move || show_focus.get(),
                                    move || {
                                        input()
                                            .w_full()
                                            .h(px(32.0))
                                            .px_2()
                                            .rounded(crate::ui::paint::CORNER_SM)
                                            .bg(crate::ui::paint::CARD)
                                            .border_1()
                                            .border_color(crate::ui::paint::BORDER)
                                            .text_color(crate::ui::paint::FOREGROUND)
                                            .placeholder(Tr("app.line_team.use_for_optional"))
                                            .placeholder_color(|| color(theme().muted_foreground))
                                            .caret_color(|| color(theme().ring))
                                            .label(focus_spoken)
                                            .value(move || r.with(|row| row.focus.to_string()))
                                            .on_change(move |v: &str| set_focus(uid, v.to_owned()))
                                            .test_id(&format!("team-member-focus-{uid}"))
                                    },
                                );

                                let is_manual_only = computed(move || {
                                    let list = providers.get()();
                                    r.with(|row| pick_is_manual_only(&list, &row.pick))
                                });

                                view()
                                    .gap_1()
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap_1()
                                            .child(chip)
                                            .child(focus_toggle)
                                            .child(remove_btn),
                                    )
                                    .child(when(
                                        move || is_manual_only.get(),
                                        move || {
                                            view().flex_row().items_center().child(allowed_for_team_badge(&format!(
                                                "team-member-allowed-for-team-{uid}"
                                            )))
                                        },
                                    ))
                                    .child(focus_input)
                            },
                        ))
                        .child(several_of_each())
                },
            ));

        let pill = view()
            .bind_motion(&arrives)
            .test_id("team-draft-strip")
            .px_3()
            .py_2()
            .gap_1p5()
            .rounded(crate::ui::paint::CORNER_LG)
            .child(header)
            .child(body);
        return super::super::afloat_surface(pill).into_element();
    }

    let header = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_3()
        .pt_1()
        .child(view().flex_shrink_0().text_color(crate::ui::paint::LIVE).child(icon(Icon::People, 13.5)))
        .child(label(Tr("app.sessions_team.team"), Type::Meta).font_weight(STRONG).text_color(crate::ui::paint::LIVE))
        .child(label("\u{00b7}", Type::Meta).text_color(|| theme().muted_foreground.opacity(0.65)))
        .child(
            label(move || tr_args("app.line_team.lead_name", &[("name", &lead_text())]), Type::Meta)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_color(crate::ui::paint::MUTED_FG),
        )
        .child(view().flex_1().min_w(px(0.0)))
        .child(
            small_icon_button(Icon::Close, || tr("app.line_team.switch_to_solo"))
                .test_id("team-strip-close")
                .on_press(close)
                .nav_focus_scoped(NavZone::Session, 2, 10, false, move || {
                    close();
                    true
                }),
        );

    let body = view()
        .px_3()
        .pb_1()
        .child(when(
            move || !has_rows.get(),
            move || {
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2p5()
                    .py_1p5()
                    .rounded(crate::ui::paint::CORNER_SM)
                    .bg(|| theme().muted.opacity(0.55))
                    .child(
                        label(Tr("app.line_team.auto_lead_plans_and_picks"), Type::Meta)
                            .flex_1()
                            .min_w(px(160.0))
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
                    .child(add_team_model_button(NavZone::Session, 50, providers, "team-add-member", add))
            },
        ))
        .child(when(
            move || has_rows.get(),
            move || {
                view()
                    .gap_1()
                    .child(team_member_rows(NavZone::Session, rows_memo, providers, change, set_focus, remove))
                    .child(add_team_model_row(NavZone::Session, providers, "team-add-member", add))
            },
        ));

    let hairline = view().mx_3().h(px(1.0)).bg(|| theme().border.opacity(0.55));
    view()
        .bind_motion(&arrives)
        .test_id("team-draft-strip")
        .gap_1p5()
        .child(header)
        .child(body)
        .child(hairline)
        .into_element()
}

/// Action button inside the empty mid-session Team panel for promoting a solo session.
pub fn promote_team_button(
    picked_count: impl Fn() -> usize + Copy + 'static,
    on_start: impl Fn() + Copy + 'static,
) -> AnyElement {
    let text = move || {
        if picked_count() == 0 {
            tr_string("app.line_team.start_team_auto")
        } else {
            tr_string("app.line_team.start_team")
        }
    };
    button(Variant::Primary, ButtonSize::Sm, move || SharedString::from(text()))
        .test_id("team-promote-start")
        .on_press(on_start)
        .nav_focus_scoped(NavZone::Stage, 3, 200, false, move || {
            on_start();
            true
        })
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_only_provider_menus_use_prospective_wording_for_single_and_multi_host() {
        let host = |label: &'static str, computer: Option<&'static str>, manual_only: bool| TeamProviderHost {
            computer: computer.map(Into::into),
            computer_label: label.into(),
            models: vec![Pick { key: "m1".into(), name: "Model 1".into(), about: "".into() }],
            default_model: "m1".into(),
            default_model_name: "Model 1".into(),
            efforts: Vec::new(),
            default_effort: "".into(),
            default_effort_name: "".into(),
            quota_note: "".into(),
            manual_only,
        };

        let single = TeamProviderChoice {
            agent_id: "grok".into(),
            agent_name: "Grok Build".into(),
            hosts: vec![host("This computer", None, true)],
        };
        assert!(
            single.about().contains("Manual only — allowed if added"),
            "single-host menu must use prospective wording: {}",
            single.about()
        );
        assert!(!single.about().contains("Allowed for this team"), "{}", single.about());

        let multi = TeamProviderChoice {
            agent_id: "codex-acp".into(),
            agent_name: "Codex".into(),
            hosts: vec![host("RockyMac", None, false), host("ROCKYPC", Some("ROCKYPC"), true)],
        };
        assert!(
            multi.about().contains("Manual only — allowed if added"),
            "multi-host provider summary must disclose manual-only host: {}",
            multi.about()
        );

        let items = teammate_add_menu_items(&[single, multi], "add:");
        assert_eq!(items.len(), 2);
        let multi_sub = &items[1];
        assert_eq!(multi_sub.items.len(), 2);
        assert_eq!(multi_sub.items[0].label.as_str(), "RockyMac");
        assert!(
            multi_sub.items[1].label.contains("ROCKYPC")
                && multi_sub.items[1].label.contains("Manual only — allowed if added"),
            "multi-host manual-only section must disclose prospective access: {}",
            multi_sub.items[1].label
        );
    }
}
