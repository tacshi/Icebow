//! Shared status notices, quota/update/tunnel footers, and session navigation helpers used across
//! the desktop, tablet, and phone session layouts.

use alton_client::Link;
use alton_proto::{HostSettings, SessionSummary};
use nsh_core::prelude::*;

use super::super::{
    github,
    panels::rex,
    settings::{self, Open},
};
use crate::{
    desk::Desk,
    host::Host,
    keybindings::ActionId,
    ui::{
        BarTitle, Corner, Icon, Ink, LineField, QuotaEntry, STRONG, TunnelRow, Type, Updates, Updating, action_tooltip,
        bindable, corner, foot_icon_button, hint_on, icon, ink, label, panes, pressable, quota_sheet, quota_strip,
        tunnels_card, update_button,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Showing {
    Sessions,
    Nothing,
    Reaching,
    NoHost,
    Lost,
    Unpaired,
    Unreachable,
}

pub(super) fn showing(host: Host) -> Showing {
    if host.has_sessions() {
        return Showing::Sessions;
    }
    match host.link() {
        Link::Connected => Showing::Nothing,
        Link::Connecting => Showing::Reaching,
        Link::NoHost => Showing::NoHost,
        Link::Lost(_) => Showing::Lost,
        Link::Unpaired => Showing::Unpaired,
        Link::Unreachable => Showing::Unreachable,
    }
}

/// Whether the list of where to work is open, from its chip or from All projects.
#[derive(Clone, Copy)]
pub(super) struct WhereListed(Signal<bool>);

impl WhereListed {
    pub(super) fn new() -> Self {
        Self(signal(false))
    }

    pub(super) fn open(self) {
        self.0.set(true);
    }

    pub(super) fn signal(self) -> Signal<bool> {
        self.0
    }
}

/// What the bar over the open session calls it on a computer or a tablet: the folder its agent
/// runs in, then its title (`Leaflet/Bump MyGo`). One in no folder goes by its title alone.
pub(super) fn bar_title(session: &SessionSummary) -> BarTitle {
    match session.projects.first() {
        Some(folder) => BarTitle::in_project(folder.clone(), session.title.clone()),
        None => BarTitle::plain(session.title.clone()),
    }
}

pub(super) fn link_note(desk: Desk, link: &Link) -> &'static str {
    match link {
        Link::Connected => "",
        Link::Connecting => "Connecting\u{2026}",
        Link::NoHost if desk.start_failed().is_none() => "Starting\u{2026}",
        Link::NoHost => "Not running",
        Link::Lost(_) => "Disconnected",
        Link::Unpaired => "Not paired",
        Link::Unreachable => "Out of reach",
    }
}

pub(super) fn on_computer(desk: Desk, host: Host) -> Option<SharedString> {
    desk.several().then(|| host.computer_name())
}

/// The computer a new session would start on, named only when it is not the one the person is
/// at: that one goes without saying.
pub(super) fn other_computer(desk: Desk, host: Host) -> Option<SharedString> {
    (desk.several() && host.elsewhere()).then(|| host.computer_name())
}

pub(super) fn away(desk: Desk) -> SharedString {
    let host = desk.current();
    let note = link_note(desk, &host.link());
    match on_computer(desk, host) {
        _ if note.is_empty() || !host.has_host() => SharedString::default(),
        Some(computer) => format!("{computer} \u{00b7} {note}").into(),
        None => note.into(),
    }
}

/// Pure link-status resolution for the unified multi-computer Sessions list header: empty whenever
/// at least one paired computer is connected so an offline peer does not hijack the shared title.
pub(super) fn list_away_for(links: &[Link], start_failed: bool) -> &'static str {
    if links.is_empty() || links.contains(&Link::Connected) {
        return "";
    }
    if links.len() == 1 {
        return match &links[0] {
            Link::Connected => "",
            Link::Connecting => "Connecting\u{2026}",
            Link::NoHost if !start_failed => "Starting\u{2026}",
            Link::NoHost => "Not running",
            Link::Lost(_) => "Disconnected",
            Link::Unpaired => "Not paired",
            Link::Unreachable => "Out of reach",
        };
    }
    if links.contains(&Link::Connecting) {
        return "Connecting\u{2026}";
    }
    "Out of reach"
}

/// Link notice for the unified multi-computer Sessions list header: empty whenever at least one
/// paired computer is connected (so another offline computer does not hijack the shared list title).
pub(super) fn list_away(desk: Desk) -> SharedString {
    let links: Vec<Link> = desk.hosts().into_iter().filter(Host::has_host).map(|host| host.link()).collect();
    list_away_for(&links, desk.start_failed().is_some()).into()
}

pub(super) fn beside(desk: Desk) -> bool {
    panes() && desk.side() && (desk.has_sessions() || showing(desk.current()) == Showing::Nothing)
}

pub(super) fn open_search(desk: Desk, finder: ElementRef) {
    if !panes() {
        desk.current().close_session();
    }
    let current = untracked(|| desk.searching()).unwrap_or_default();
    desk.set_search(Some(current));
    finder.focus();
}

pub(super) fn new_session(desk: Desk, field: LineField, composing: Signal<bool>) {
    batch(|| {
        desk.set_glancing(false);
        if !desk.current().connected()
            && let Some(connected) = desk.hosts().into_iter().find(|host| host.has_host() && host.connected())
        {
            desk.show(&connected);
        }
        if !panes() && !is_desktop() {
            composing.set(true);
        }
        desk.current().close_session();
    });
    field.focus();
}

fn settings_button(desk: Desk, open: Open) -> impl IntoElement {
    bindable(
        ActionId::NavSettings,
        foot_icon_button(Icon::Settings, action_tooltip(|| "Settings".into(), ActionId::NavSettings))
            .accessibility_label(|| Some("Settings".into()))
            .test_id("open-settings")
            .on_press(move || open.set(Some(settings::first(desk)))),
    )
}

fn github_button(desk: Desk, gh: github::Open) -> impl IntoElement {
    when(
        move || desk.current().github_shown(),
        move || {
            bindable(
                ActionId::NavGitHub,
                foot_icon_button(Icon::PullRequest, action_tooltip(|| "GitHub".into(), ActionId::NavGitHub))
                    .test_id("open-github")
                    .on_press(move || github::open_default(desk.current(), gh)),
            )
        },
    )
}

fn rex_footer_label(panes_count: usize) -> SharedString {
    if panes_count > 0 { SharedString::from(format!("Rex \u{00b7} {panes_count}")) } else { SharedString::from("Rex") }
}

fn rex_live_count(host: Host) -> usize {
    let cached = host.rex_cache().with(|r| r.list.as_ref().map(|l| rex::flatten_panes(l).len()));
    if let Some(count) = cached {
        return count;
    }
    host.settings().map_or(0, |st| {
        st.rex_hosts
            .iter()
            .filter(|h| h.enabled && h.state == alton_proto::RexHostState::Connected)
            .map(|h| h.session_count)
            .sum()
    })
}

fn rex_button(desk: Desk, rex_open: rex::Open) -> impl IntoElement {
    when(
        move || desk.current().rex_shown(),
        move || {
            let base = move || {
                let blocked = desk.current().rex_blocked_count();
                if blocked > 0 {
                    SharedString::from(format!("Rex \u{00b7} {blocked} needs attention"))
                } else {
                    SharedString::from("Open Rex")
                }
            };
            let tip = action_tooltip(base, ActionId::NavRex);
            let blocked = move || desk.current().rex_blocked_count() > 0;
            let count = move || rex_live_count(desk.current());
            let pill = pressable()
                .flex_row()
                .items_center()
                .gap_1p5()
                .h(px(28.0))
                .px_2()
                .rounded(|| corner(Corner::Medium))
                .border_1()
                .border_color(move || {
                    if blocked() { ink(Ink::Attention).opacity(0.45) } else { nsh_base::theme().border.opacity(0.55) }
                })
                .bg(move || {
                    if blocked() {
                        ink(Ink::AttentionWash)
                    } else if is_desktop() && panes() {
                        ink(Ink::SidebarAccent).opacity(0.55)
                    } else {
                        nsh_base::theme().muted.opacity(0.55)
                    }
                })
                .text_color(move || if blocked() { ink(Ink::AttentionText) } else { nsh_base::theme().foreground })
                .hover(|s| {
                    s.bg(|| if is_desktop() && panes() { ink(Ink::SidebarAccent) } else { nsh_base::theme().muted })
                })
                .accessibility_label(move || Some(base()))
                .test_id("open-rex")
                .on_press(move || {
                    let host = desk.current();
                    let has_blocked = untracked(|| host.rex_blocked_count() > 0);
                    rex::open_default(host, rex_open, has_blocked);
                })
                .child(hint_on(tip, Placement::Top))
                .child(icon(Icon::Rex, 14.0))
                .child(
                    label(move || rex_footer_label(count()), Type::Micro)
                        .tabular_nums()
                        .font_weight(STRONG)
                        .number_of_lines(1),
                )
                .child(when(blocked, || view().size(px(6.0)).rounded_full().bg(|| ink(Ink::Attention))));
            bindable(ActionId::NavRex, pill)
        },
    )
}

fn agents_update(desk: Desk) -> Option<impl IntoElement> {
    desk.own().map(|own| {
        let stands = move || own.settings().as_ref().map_or(Updates::Unheard, updates_of);
        update_button(stands, move || own.update_agents()).test_id("update-agents")
    })
}

/// Where the updates of a host's agents stand: one installing, how far it has come; the host
/// looking for them; updates waiting to be installed; or none heard of.
pub(super) fn updates_of(settings: &HostSettings) -> Updates {
    if let Some(agent) = settings.agents.iter().find(|agent| agent.installing) {
        let doing = if agent.version.is_empty() { "Installing" } else { "Updating" };
        let fetched = agent.fetched.unwrap_or_default();
        let share = fetched.share();
        let said = match share {
            Some(share) => format!("{}%", (share * 100.0).round()),
            None => settings::arrived(&fetched),
        };
        return Updates::Busy(Updating { doing: format!("{doing} {}", agent.name).into(), share, said: said.into() });
    }
    if settings.updating {
        return Updates::Busy(Updating { doing: "Checking for updates".into(), ..Updating::default() });
    }
    let waiting = settings.agents.iter().any(|agent| !agent.version.is_empty() && !agent.latest.is_empty());
    if waiting { Updates::Waiting } else { Updates::Unheard }
}

pub(super) fn show_in_quota_strip(agent: &alton_proto::AgentOffer) -> bool {
    agent.found
        && !agent.disabled
        && agent.signed_in != Some(false)
        && (agent.quota.is_some() || (agent.signed_in == Some(true) && agent.quota_supported))
}

pub(super) fn quota_entries(desk: Desk) -> Vec<QuotaEntry> {
    let Some(settings) = desk.current().settings() else { return Vec::new() };
    settings
        .agents
        .into_iter()
        .filter(show_in_quota_strip)
        .map(|agent| QuotaEntry {
            id: agent.id.into(),
            glyph: Icon::of_agent(&agent.name),
            name: agent.name.into(),
            quota: agent.quota,
        })
        .collect()
}

pub(super) fn agents_quota(desk: Desk, upward: bool) -> impl IntoElement {
    let prefs = desk.prefs();
    when(
        move || prefs.quota_strip(),
        move || {
            quota_strip(
                move || quota_entries(desk),
                move || desk.current().now_ms(),
                upward,
                move || desk.current().checking_agents(),
                move || desk.current().check_agents(),
            )
        },
    )
}

pub(super) fn agents_quota_sheet(desk: Desk, on_close: impl Fn() + Copy + 'static) -> impl IntoElement {
    quota_sheet(
        move || quota_entries(desk),
        move || desk.current().now_ms(),
        move || desk.current().checking_agents(),
        move || desk.current().check_agents(),
        on_close,
    )
}

fn active_tunnels(desk: Desk) -> impl IntoElement {
    let rows = move || -> Vec<TunnelRow> {
        if !is_desktop() {
            return Vec::new();
        }
        desk.hosts()
            .into_iter()
            .filter(Host::elsewhere)
            .flat_map(|host| {
                let host_key = host.key();
                let host_name = host.computer_name();
                let shells = host.shells();
                host.tunnels().into_iter().map(move |tunnel| TunnelRow {
                    key: SharedString::from(format!("{host_key}:{}", tunnel.remote)),
                    local: tunnel.local,
                    remote: tunnel.remote,
                    host: host_name.clone(),
                    service: shells.dev_server_on_port(tunnel.remote),
                })
            })
            .collect()
    };
    let on_open = |row: &TunnelRow| {
        drop(open_url(format!("http://127.0.0.1:{}", row.local)));
    };
    let on_stop = move |row: &TunnelRow| {
        for host in desk.hosts().into_iter().filter(Host::elsewhere) {
            if row.key.as_str() == format!("{}:{}", host.key(), row.remote) {
                host.stop_forward(row.remote);
                break;
            }
        }
    };
    let on_stop_all = move || {
        for host in desk.hosts().into_iter().filter(Host::elsewhere) {
            for tunnel in host.tunnels() {
                host.stop_forward(tunnel.remote);
            }
        }
    };
    tunnels_card(rows, on_open, on_stop, on_stop_all)
}

pub(super) fn side_foot(desk: Desk, open: Open, gh: github::Open, rex_open: rex::Open) -> impl IntoElement {
    let lead = view()
        .flex_row()
        .items_center()
        .gap_1()
        .child(settings_button(desk, open))
        .child(github_button(desk, gh))
        .child(rex_button(desk, rex_open));
    let bar = view().flex_row().items_center().justify_between().child(lead).child(agents_update(desk));
    view().flex_1().gap_2().child(active_tunnels(desk)).child(agents_quota(desk, true)).child(bar)
}

pub(super) fn tablet_foot(desk: Desk, dock: impl IntoElement) -> impl IntoElement {
    view().flex_1().gap_2().child(agents_quota(desk, true)).child(agents_update(desk)).child(dock)
}

pub(super) fn corner_foot(desk: Desk, open: Open, gh: github::Open, rex_open: rex::Open) -> impl IntoElement {
    view()
        .absolute()
        .left(px(8.0))
        .bottom(px(8.0))
        .flex_row()
        .items_center()
        .gap_1()
        .child(settings_button(desk, open))
        .child(github_button(desk, gh))
        .child(rex_button(desk, rex_open))
        .child(agents_update(desk))
}
