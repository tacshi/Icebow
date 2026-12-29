//! Inline New Session Team controls and shared teammate picker:
//! - quiet `Team` toggle chip beside the agent picker (`team_toggle_chip`)
//! - unified multi-computer provider/model/effort picker (`teammate_picker_button` & native menus)
//! - collapsible Team draft strip in `Line.over` (desktop/tablet) and frosted floating strip above
//!   the phone capsule (`TeamDraftBar`)
//! - reusable teammate rows editor (`TeamMemberRows`) shared with the mid-session Team setup panel.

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
const EDIT_WORKTREE: &str = "wt";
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

    fn subtitle(&self) -> SharedString {
        let mut parts: Vec<&str> = Vec::new();
        if !self.default_model_name.is_empty() {
            parts.push(&self.default_model_name);
        }
        if let Some(ref c) = self.computer
            && !c.is_empty()
        {
            parts.push(c);
        }
        if !self.quota_note.is_empty() {
            parts.push(&self.quota_note);
        }
        SharedString::from(parts.join(" \u{00b7} "))
    }
}

/// One enabled provider available as a teammate across one or more connected computers.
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
        SharedString::from(parts.join(" \u{00b7} "))
    }
}

/// One concrete teammate selection (provider, computer, model, and effort).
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

/// One teammate row shown inside [`TeamDraftBar`] or [`TeamMemberRows`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamRow {
    pub uid: u64,
    pub pick: TeamMemberPick,
    pub worktree: bool,
    pub focus: SharedString,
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

/// Builds native platform menu rows for adding a teammate across all providers, computers, and
/// models (reused by `PhoneComposerMenu`, `TeamDraftBar`, and the mid-session Team setup panel).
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
                .map(|host| MenuButtonItem::section(host.computer_label.clone(), build_host_models(host)))
                .collect();
            let mut sub = MenuButtonItem::submenu(provider.agent_name.clone(), sections).svg(svg);
            if !subtitle.is_empty() {
                sub = sub.subtitle(subtitle);
            }
            sub
        })
        .collect()
}

/// Native platform menu for editing an existing teammate row on phones/tablets: Model, Effort,
/// Computer, Change agent, Worktree toggle, Edit focus, and Remove.
fn teammate_edit_menu_items(
    providers: &[TeamProviderChoice],
    row: &TeamRow,
    can_branch: bool,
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

    let mut actions = Vec::new();
    if can_branch {
        actions.push(
            MenuButtonItem::new(EDIT_WORKTREE, tr("app.line_team.new_worktree"))
                .icon("arrow.triangle.branch")
                .svg(Icon::Branch.bar_symbol())
                .subtitle(if row.worktree {
                    tr("app.line_team.new_worktree")
                } else {
                    tr("app.line_team.shared_folder")
                })
                .checked(row.worktree),
        );
    }
    if show_focus_toggle {
        let focus_sub = row.focus.trim();
        let mut item = MenuButtonItem::new(EDIT_FOCUS, tr("app.line_team.edit_focus"))
            .icon("text.alignleft")
            .svg(Icon::Plan.bar_symbol());
        if !focus_sub.is_empty() {
            item = item.subtitle(focus_sub.to_owned());
        }
        actions.push(item);
    }
    if !actions.is_empty() {
        sections.push(MenuButtonItem::section("", actions));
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
    on_toggle_worktree: impl Fn(),
    on_edit_focus: impl Fn(),
    on_remove: impl Fn(),
) {
    if id == EDIT_WORKTREE {
        on_toggle_worktree();
        return;
    }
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
                // Keep model/effort if still valid on the new computer; otherwise adopt its defaults.
                if let Some(m) = next.model.as_deref()
                    && !host.models.is_empty()
                    && !host.models.iter().any(|p| p.key.as_str() == m)
                {
                    next.model = (!host.default_model.is_empty()).then(|| host.default_model.clone());
                }
                next.model_name = host.model_name_for(next.model.as_deref());
                if let Some(e) = next.effort.as_deref()
                    && !host.efforts.is_empty()
                    && !host.efforts.iter().any(|p| p.key.as_str() == e)
                {
                    next.effort = (!host.default_effort.is_empty()).then(|| host.default_effort.clone());
                }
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
    member_count: impl Fn() -> usize + Copy + 'static,
    on_toggle: impl Fn() + Copy + 'static,
) -> AnyElement {
    let scale = press_scale(false);
    let height = room::small();
    let suffix = move || -> SharedString {
        if !enabled() {
            return SharedString::default();
        }
        let n = member_count();
        if n == 0 { tr("common.auto") } else { SharedString::from((n + 1).to_string()) }
    };
    let spoken = move || {
        if !enabled() {
            tr("app.line_team.start_as_a_team")
        } else {
            let n = member_count();
            if n == 0 {
                tr("app.line_team.team_mode_auto_on")
            } else {
                tr_args("app.line_team.team_mode_n_members_on", &[("n", &(n + 1))])
            }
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
        // The strip above the field says who is on the team; in a narrow window, saying it here too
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

/// Shared desktop/mobile teammate picker trigger button supporting provider, computer, model, and
/// reasoning effort selection with reactive checkmark tracking.
#[allow(clippy::too_many_arguments)]
pub fn teammate_picker_button(
    zone: NavZone,
    nav_col: u8,
    nav_order: u16,
    providers: Stored<Rc<dyn Fn() -> Vec<TeamProviderChoice>>>,
    current: impl Fn() -> Option<TeamMemberPick> + Copy + 'static,
    trigger_label: impl Fn() -> SharedString + Copy + 'static,
    trigger_icon: impl Fn() -> Icon + Copy + 'static,
    spoken: impl Fn() -> SharedString + Copy + 'static,
    test_id: &str,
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
            vec![MenuButtonItem::section(tr("app.line_team.choose_teammate"), teammate_add_menu_items(&list, ""))]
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

        let commit_selection = move |model_override: Option<SharedString>, close_after: bool| {
            let Some(provider) = active_provider.get_untracked() else { return };
            let Some(host) = active_host.get_untracked() else { return };
            let cur = untracked(current);
            let same_provider_host =
                cur.as_ref().is_some_and(|c| c.agent_id == provider.agent_id && c.computer == host.computer);
            let model = model_override
                .or_else(|| same_provider_host.then(|| cur.as_ref().and_then(|c| c.model.clone())).flatten())
                .filter(|m| !m.is_empty())
                .or_else(|| (!host.default_model.is_empty()).then(|| host.default_model.clone()));
            let model_name = host.model_name_for(model.as_deref());
            let effort = draft_effort
                .get_untracked()
                .filter(|e| !e.is_empty() && (host.efforts.is_empty() || host.efforts.iter().any(|p| p.key == *e)))
                .or_else(|| (!host.default_effort.is_empty()).then(|| host.default_effort.clone()));
            let effort_name = host.effort_name_for(effort.as_deref());
            if close_after {
                listed.set(false);
            }
            on_pick(TeamMemberPick {
                agent_id: provider.agent_id,
                agent_name: provider.agent_name,
                model,
                model_name,
                effort,
                effort_name,
                computer: host.computer,
            });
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
                                    let valid_eff = draft_effort
                                        .get_untracked()
                                        .filter(|e| host.efforts.iter().any(|p| p.key == *e))
                                        .or_else(|| {
                                            (!host.default_effort.is_empty()).then(|| host.default_effort.clone())
                                        });
                                    draft_effort.set(valid_eff);
                                    if untracked(current).is_some_and(|c| c.agent_id == prov.agent_id) {
                                        commit_selection(None, false);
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
            let host_comp = host.computer.clone();
            let default_model = host.default_model.clone();
            let quota_note = host.quota_note.clone();
            if host.models.is_empty() {
                let pid_stored = stored(provider_id.clone());
                let hc_stored = stored(host_comp.clone());
                let is_chosen = move || {
                    current()
                        .is_some_and(|c| pid_stored.with(|p| c.agent_id == *p) && hc_stored.with(|h| c.computer == *h))
                };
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
                    .on_press(move || commit_selection(None, true))
                    .nav_focus_scoped(zone, 2, 0, untracked(is_chosen), move || {
                        commit_selection(None, true);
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
                    let pid = stored(provider_id.clone());
                    let hc = stored(host_comp.clone());
                    let mk = stored(model_key.clone());
                    let dm = stored(default_model.clone());
                    let is_chosen = move || {
                        current().is_some_and(|c| {
                            if !pid.with(|p| c.agent_id == *p) || !hc.with(|h| c.computer == *h) {
                                return false;
                            }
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
                        .on_press(move || commit_selection(Some(mk_press.clone()), true))
                        .nav_focus_scoped(zone, 2, order, untracked(is_chosen), move || {
                            commit_selection(Some(mk_nav.clone()), true);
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
            view()
                .gap_0p5()
                .child(
                    scroll()
                        .max_h(px(LIST_MAX_H))
                        .label(Tr("app.line_agent.models"))
                        .child(view().gap_0p5().children(rows)),
                )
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
                        commit_selection(None, false);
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
            .child(heading(tr("app.line_team.choose_teammate")))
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

/// Shared editable list of teammate rows (agent/model/effort/computer picker, optional worktree
/// toggle, optional focus input, remove button) used by both [`TeamDraftBar`] and the mid-session
/// Team setup panel.
#[allow(clippy::too_many_arguments)]
pub fn team_member_rows(
    zone: NavZone,
    can_branch: impl Fn() -> bool + Copy + 'static,
    rows: Memo<Vec<TeamRow>>,
    providers: Stored<Rc<dyn Fn() -> Vec<TeamProviderChoice>>>,
    on_change: impl Fn(u64, TeamMemberPick) + Copy + 'static,
    on_toggle_worktree: impl Fn(u64) + Copy + 'static,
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
        let is_wt = move || row_sig.with(|r| r.worktree);
        let wt_label = move || {
            if is_wt() { tr("app.line_team.new_worktree") } else { tr("app.line_team.shared_folder") }
        };
        let wt_spoken = move || {
            let who = row_sig.with(|r| r.pick.agent_name.clone());
            let mode = wt_label();
            SharedString::from(tr_args_string(
                "app.line_team.worktree_for_agent_mode",
                &[("agent", &who), ("mode", &mode)],
            ))
        };
        let focus_spoken = move || {
            let who = row_sig.with(|r| r.pick.agent_name.clone());
            SharedString::from(tr_args_string("app.line_team.optional_focus_for_agent", &[("agent", &who)]))
        };
        let remove_spoken = move || {
            let who = row_sig.with(|r| r.pick.agent_name.clone());
            tr_args("app.line_team.remove_agent_from_team", &[("agent", &who)])
        };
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
                teammate_edit_menu_items(&list, &r, can_branch(), false)
            };
            let take = move |id: &str| {
                let list = untracked(|| providers.get()());
                let r = row_sig.get_untracked();
                apply_edit_menu_action(
                    &list,
                    &r,
                    id,
                    move |pick| on_change(uid, pick),
                    move || on_toggle_worktree(uid),
                    || {},
                    move || on_remove(uid),
                );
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
                move |pick| on_change(uid, pick),
            )
        };

        let wt_btn = when(can_branch, move || {
            let touch = room::fingers();
            let h = if touch { 32.0 } else { 24.0 };
            nsh_base::button()
                .h(px(h))
                .when(touch, |b| b.hit_slop(touch_slop(h)))
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .px_1p5()
                .rounded(crate::ui::paint::CORNER_SM)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .text_color(crate::ui::paint::MUTED_FG)
                .transition_all()
                .duration(INSTANT)
                .ease_out()
                .hover(|s| s.bg(crate::ui::paint::CARD).text_color(crate::ui::paint::FOREGROUND))
                .active(move |s| s.scale(scale))
                .focus_visible(focus_ring)
                .test_id(&format!("team-member-worktree-{uid}"))
                .accessibility_label(move || Some(wt_spoken()))
                .on_press(move || on_toggle_worktree(uid))
                .nav_focus_scoped(zone, 2, base_order + 2, false, move || {
                    on_toggle_worktree(uid);
                    true
                })
                .child(icon(Icon::Branch, 11.5))
                .child(label(wt_label, Type::Micro).number_of_lines(1))
        });

        let focus_field = input()
            .flex_1()
            .min_w(px(FOCUS_MIN_W))
            .h(px(if room::fingers() { 32.0 } else { 24.0 }))
            .px_2()
            .rounded(crate::ui::paint::CORNER_SM)
            .bg(|| theme().background.opacity(0.0))
            .focus(|s| s.bg(crate::ui::paint::CARD))
            .text_color(crate::ui::paint::FOREGROUND)
            .placeholder(Tr("app.line_team.optional_focus_placeholder"))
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
            .child(wt_btn)
            .child(focus_field)
            .child(remove_btn)
    };

    view().gap_1().child(each(move || rows.get(), |r: &TeamRow| r.uid, member_row)).into_element()
}

/// Inline New Session Team strip rendered inside `Line.over` (desktop/tablet) or as a frosted
/// floating pill above the phone capsule (`afloat`).
pub struct TeamDraftBar<Lead, CanBranch, Rows, Providers, Close, Add, Change, ToggleWt, Focus, Remove> {
    pub lead: Lead,
    pub can_branch: CanBranch,
    pub rows: Rows,
    pub providers: Providers,
    pub on_close: Close,
    pub on_add: Add,
    pub on_change: Change,
    pub on_toggle_worktree: ToggleWt,
    pub on_focus: Focus,
    pub on_remove: Remove,
}

type AddPickFn = Stored<Rc<dyn Fn(TeamMemberPick)>>;
type ChangePickFn = Stored<Rc<dyn Fn(u64, TeamMemberPick)>>;
type FocusFn = Stored<Rc<dyn Fn(u64, String)>>;

struct TeamDraftBarInner {
    lead: Stored<Rc<dyn Fn() -> SharedString>>,
    can_branch: Stored<Rc<dyn Fn() -> bool>>,
    rows: Stored<Rc<dyn Fn() -> Vec<TeamRow>>>,
    providers: Stored<Rc<dyn Fn() -> Vec<TeamProviderChoice>>>,
    on_close: Stored<Rc<dyn Fn()>>,
    on_add: AddPickFn,
    on_change: ChangePickFn,
    on_toggle_worktree: Stored<Rc<dyn Fn(u64)>>,
    on_focus: FocusFn,
    on_remove: Stored<Rc<dyn Fn(u64)>>,
}

impl<Lead, CanBranch, Rows, Providers, Close, Add, Change, ToggleWt, Focus, Remove>
    TeamDraftBar<Lead, CanBranch, Rows, Providers, Close, Add, Change, ToggleWt, Focus, Remove>
where
    Lead: Fn() -> SharedString + 'static,
    CanBranch: Fn() -> bool + 'static,
    Rows: Fn() -> Vec<TeamRow> + 'static,
    Providers: Fn() -> Vec<TeamProviderChoice> + 'static,
    Close: Fn() + 'static,
    Add: Fn(TeamMemberPick) + 'static,
    Change: Fn(u64, TeamMemberPick) + 'static,
    ToggleWt: Fn(u64) + 'static,
    Focus: Fn(u64, String) + 'static,
    Remove: Fn(u64) + 'static,
{
    pub fn build(self) -> AnyElement {
        build_team_draft_bar(TeamDraftBarInner {
            lead: stored(Rc::new(self.lead)),
            can_branch: stored(Rc::new(self.can_branch)),
            rows: stored(Rc::new(self.rows)),
            providers: stored(Rc::new(self.providers)),
            on_close: stored(Rc::new(self.on_close)),
            on_add: stored(Rc::new(self.on_add)),
            on_change: stored(Rc::new(self.on_change)),
            on_toggle_worktree: stored(Rc::new(self.on_toggle_worktree)),
            on_focus: stored(Rc::new(self.on_focus)),
            on_remove: stored(Rc::new(self.on_remove)),
        })
    }
}

fn build_team_draft_bar(bar: TeamDraftBarInner) -> AnyElement {
    let TeamDraftBarInner {
        lead,
        can_branch,
        rows,
        providers,
        on_close,
        on_add,
        on_change,
        on_toggle_worktree,
        on_focus,
        on_remove,
    } = bar;

    let lead_text = move || lead.get()();
    let can_branch_fn = move || can_branch.get()();
    let rows_memo = computed(move || rows.get()());
    let has_rows = computed(move || rows_memo.with(|r| !r.is_empty()));
    let has_providers = move || !providers.get()().is_empty();
    let close = move || on_close.get()();
    let add = move |pick: TeamMemberPick| on_add.get()(pick);
    let change = move |uid: u64, pick: TeamMemberPick| on_change.get()(uid, pick);
    let toggle_wt = move |uid: u64| on_toggle_worktree.get()(uid);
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
                    || tr("app.line_team.add_teammate"),
                    "team-add-member",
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
                    view().gap_1p5().child(each(
                        move || rows_memo.get(),
                        |r: &TeamRow| r.uid,
                        move |r, _| {
                            let uid = r.with_untracked(|row| row.uid);
                            let summary = move || r.with(|row| row.pick.summary_label());
                            let agent_icon = move || r.with(|row| Icon::of_agent(&row.pick.agent_name));
                            let is_wt = move || r.with(|row| row.worktree);
                            let remove_label = move || {
                                let who = r.with(|row| row.pick.agent_name.clone());
                                tr_args("app.line_team.remove_agent_from_team", &[("agent", &who)])
                            };
                            let focus_spoken = move || {
                                let who = r.with(|row| row.pick.agent_name.clone());
                                SharedString::from(tr_args_string(
                                    "app.line_team.optional_focus_for_agent",
                                    &[("agent", &who)],
                                ))
                            };
                            let wt_spoken = move || {
                                let who = r.with(|row| row.pick.agent_name.clone());
                                let mode = if is_wt() {
                                    tr("app.line_team.new_worktree")
                                } else {
                                    tr("app.line_team.shared_folder")
                                };
                                SharedString::from(tr_args_string(
                                    "app.line_team.worktree_for_agent_mode",
                                    &[("agent", &who), ("mode", &mode)],
                                ))
                            };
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
                                teammate_edit_menu_items(&list, &row, can_branch_fn(), true)
                            };
                            let take = move |id: &str| {
                                let list = untracked(|| providers.get()());
                                let row = r.get_untracked();
                                apply_edit_menu_action(
                                    &list,
                                    &row,
                                    id,
                                    move |pick| change(uid, pick),
                                    move || toggle_wt(uid),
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
                            let wt_pill = when(can_branch_fn, move || {
                                nsh_base::button()
                                    .size(px(chip_h))
                                    .hit_slop(square_touch_slop(chip_h))
                                    .flex_shrink_0()
                                    .items_center()
                                    .justify_center()
                                    .rounded(crate::ui::paint::CORNER_SM)
                                    .border_1()
                                    .style_with(move |s| {
                                        if is_wt() {
                                            s.bg(|| ink(Ink::LiveWash))
                                                .border_color(|| ink(Ink::Live).opacity(0.35))
                                                .text_color(crate::ui::paint::LIVE)
                                        } else {
                                            s.bg(crate::ui::paint::MUTED)
                                                .border_color(crate::ui::paint::BORDER)
                                                .text_color(crate::ui::paint::MUTED_FG)
                                        }
                                    })
                                    .selected(is_wt)
                                    .accessibility_label(move || Some(wt_spoken()))
                                    .test_id(&format!("team-member-worktree-{uid}"))
                                    .on_press(move || toggle_wt(uid))
                                    .child(icon(Icon::Branch, 13.0))
                            });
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
                                    editing_focus.update(|cur| *cur = if *cur == Some(uid) { None } else { Some(uid) });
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
                                        .placeholder(Tr("app.line_team.optional_focus_placeholder"))
                                        .placeholder_color(|| color(theme().muted_foreground))
                                        .caret_color(|| color(theme().ring))
                                        .label(focus_spoken)
                                        .value(move || r.with(|row| row.focus.to_string()))
                                        .on_change(move |v: &str| set_focus(uid, v.to_owned()))
                                        .test_id(&format!("team-member-focus-{uid}"))
                                },
                            );

                            view()
                                .gap_1()
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap_1()
                                        .child(chip)
                                        .child(wt_pill)
                                        .child(focus_toggle)
                                        .child(remove_btn),
                                )
                                .child(focus_input)
                        },
                    ))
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

    let add_button = move |nav_order: u16| {
        when(has_providers, move || {
            teammate_picker_button(
                NavZone::Session,
                2,
                nav_order,
                providers,
                || None,
                || tr("app.line_team.add_teammate"),
                || Icon::Plus,
                || tr("app.line_team.add_teammate"),
                "team-add-member",
                add,
            )
        })
    };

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
                    .child(add_button(50))
            },
        ))
        .child(when(
            move || has_rows.get(),
            move || {
                view()
                    .gap_1()
                    .child(team_member_rows(
                        NavZone::Session,
                        can_branch_fn,
                        rows_memo,
                        providers,
                        change,
                        toggle_wt,
                        set_focus,
                        remove,
                    ))
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .pt_0p5()
                            .child(add_button(900))
                            .child(
                                label(Tr("app.line_team.focus_is_optional"), Type::Micro)
                                    .text_color(crate::ui::paint::MUTED_FG),
                            ),
                    )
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
