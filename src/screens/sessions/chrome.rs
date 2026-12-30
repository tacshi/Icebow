//! Shared status notices, quota/update/tunnel footers, and session navigation helpers used across
//! the desktop, tablet, and phone session layouts.

use icebow_client::Link;
use icebow_proto::{HostSettings, RexHostState, SessionSummary};
use nsh_core::prelude::*;

use super::super::{
    github, looking,
    panels::rex,
    settings::{self, Open},
};
use super::{dock, update_strip::update_strip};
use crate::{
    desk::Desk,
    host::Host,
    i18n::{l, tr, tr_args, tr_args_string},
    keybindings::{ActionId, NavZone},
    ui::{
        BarTitle, Icon, LineField, NavFocusable, QuotaEntry, SidebarTabBadge, Tone, TunnelRow, Updates, Updating,
        action_tooltip, bindable, foot_icon_button, nav_bar_tabs, offline_peers_strip, panes, quota_sheet, quota_strip,
        rex_filter_button, side_search_with, sidebar_tabs, tunnels_card, update_button,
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
}

pub(super) fn showing(host: Host) -> Showing {
    if host.has_sessions() {
        return Showing::Sessions;
    }
    match host.shown_link() {
        Link::Connected => Showing::Nothing,
        Link::Connecting | Link::Unreachable => Showing::Reaching,
        Link::NoHost => Showing::NoHost,
        Link::Lost(_) => Showing::Lost,
        Link::Unpaired => Showing::Unpaired,
    }
}

/// Whether the list of where to work is open, from its chip or from All projects.
#[derive(Clone, Copy)]
pub(super) struct WhereListed {
    listed: Signal<bool>,
    all_devices: Signal<bool>,
}

impl WhereListed {
    pub(super) fn new() -> Self {
        Self { listed: signal(false), all_devices: signal(false) }
    }

    #[allow(dead_code)]
    pub(super) fn open(self) {
        self.all_devices.set(false);
        self.listed.set(true);
    }

    pub(super) fn open_all(self) {
        self.all_devices.set(true);
        self.listed.set(true);
    }

    pub(super) fn signal(self) -> Signal<bool> {
        self.listed
    }

    pub(super) fn all_devices(self) -> Signal<bool> {
        self.all_devices
    }
}

pub(super) use crate::screens::plugin_origin;

/// What the bar over the open session calls it on a computer or a tablet: the folder its agent
/// runs in, then its title (`Leaflet/Bump MyGo`). One in no folder wears its plugin's emblem when
/// started by a plugin, or the schedule glyph tile when started by a schedule, or goes by its
/// title alone.
pub(super) fn bar_title(host: Host, session: &SessionSummary) -> BarTitle {
    let title = SharedString::from(session.clean_title().to_owned());
    match session.projects.first() {
        Some(folder) => BarTitle::in_project(folder.clone(), title),
        None => match plugin_origin(host, session) {
            Some(origin) => BarTitle::with_emblem(origin.emblem, origin.name, title),
            None if session.is_scheduled() => BarTitle::with_schedule(
                crate::ui::Emblem::Glyph(Icon::CalendarClock),
                tr("app.session_row.scheduled"),
                title,
            ),
            None => BarTitle::plain(title),
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LinkBadge {
    pub text: SharedString,
    pub loading: bool,
}

impl LinkBadge {
    pub(super) fn into_bar_title(self) -> BarTitle {
        if self.loading { BarTitle::loading(self.text) } else { BarTitle::plain(self.text) }
    }
}

pub(super) fn link_badge(desk: Desk, link: &Link, settled: bool) -> Option<LinkBadge> {
    let (key, loading) = match link {
        Link::Connected => return None,
        Link::Unreachable if settled => ("sessions.link.offline", false),
        Link::Connecting | Link::Unreachable => ("sessions.link.connecting", true),
        Link::NoHost if desk.start_failed().is_none() => ("settings.host_status.starting", true),
        Link::NoHost => ("settings.host_status.not_running", false),
        Link::Lost(_) => ("sessions.link.disconnected", false),
        Link::Unpaired => ("sessions.link.not_paired", false),
    };
    Some(LinkBadge { text: tr(key), loading })
}

pub(super) fn link_note(desk: Desk, link: &Link, settled: bool) -> SharedString {
    match link {
        Link::Connected => SharedString::default(),
        Link::Connecting => tr("sessions.link.connecting"),
        Link::Unreachable if !settled => tr("sessions.link.connecting"),
        Link::Unreachable => tr("sessions.link.offline"),
        Link::NoHost if desk.start_failed().is_none() => tr("settings.host_status.starting"),
        Link::NoHost => tr("settings.host_status.not_running"),
        Link::Lost(_) => tr("sessions.link.disconnected"),
        Link::Unpaired => tr("sessions.link.not_paired"),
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

pub(super) fn away_badge_for(desk: Desk, host: Host) -> Option<LinkBadge> {
    if !host.has_host() {
        return None;
    }
    let badge = link_badge(desk, &host.shown_link(), host.offline_settled())?;
    match on_computer(desk, host) {
        Some(computer) => {
            Some(LinkBadge { text: format!("{computer} \u{00b7} {}", badge.text).into(), loading: badge.loading })
        }
        None => Some(badge),
    }
}

pub(super) fn away_badge(desk: Desk) -> Option<LinkBadge> {
    away_badge_for(desk, desk.current())
}

/// Pure link-status resolution for the unified multi-computer Sessions list header: `None`
/// whenever at least one paired computer is connected so an offline peer does not hijack the
/// shared title. Returns `(label, loading)`.
pub(super) fn list_away_for(links: &[Link], start_failed: bool, settled: bool) -> Option<(SharedString, bool)> {
    if links.is_empty() || links.contains(&Link::Connected) {
        return None;
    }
    if links.len() == 1 {
        return match &links[0] {
            Link::Connected => None,
            Link::Unreachable if settled => Some((tr("sessions.link.offline"), false)),
            Link::Connecting | Link::Unreachable => Some((tr("sessions.link.connecting"), true)),
            Link::NoHost if !start_failed => Some((tr("settings.host_status.starting"), true)),
            Link::NoHost => Some((tr("settings.host_status.not_running"), false)),
            Link::Lost(_) => Some((tr("sessions.link.disconnected"), false)),
            Link::Unpaired => Some((tr("sessions.link.not_paired"), false)),
        };
    }
    if links.iter().any(|link| matches!(link, Link::Connecting | Link::Unreachable)) {
        if settled && links.iter().all(|link| matches!(link, Link::Unreachable | Link::Lost(_))) {
            return Some((tr("sessions.link.offline"), false));
        }
        return Some((tr("sessions.link.connecting"), true));
    }
    if links.contains(&Link::NoHost) && !start_failed {
        return Some((tr("settings.host_status.starting"), true));
    }
    Some((tr("sessions.link.disconnected"), false))
}

/// Link notice for the unified multi-computer Sessions list header: `None` whenever at least one
/// paired computer is connected (so another offline computer does not hijack the shared list title).
pub(super) fn list_away_badge(desk: Desk) -> Option<LinkBadge> {
    let hosts: Vec<Host> = desk.hosts().into_iter().filter(Host::has_host).collect();
    let links: Vec<Link> = hosts.iter().map(Host::shown_link).collect();
    let settled = !hosts.is_empty() && hosts.iter().all(Host::offline_settled);
    list_away_for(&links, desk.start_failed().is_some(), settled).map(|(text, loading)| LinkBadge { text, loading })
}

/// True while the full-page `connecting_notice` is taking the Sessions surface (no sessions or Rex
/// tabs yet and the current host is still reaching). Used to keep top bars quiet instead of
/// repeating a second "Connecting…" spinner right above the full-page notice.
pub(super) fn list_showing_connecting(desk: Desk) -> bool {
    settings::welcome_step(desk).is_none()
        && !desk.has_sessions()
        && !any_rex_shown(desk)
        && showing(desk.current()) == Showing::Reaching
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OfflinePeersSummary {
    pub text: SharedString,
    pub settled: bool,
}

/// Pure formatter for the quiet multi-computer offline peer strip shown when at least one paired
/// computer is connected while one or more other paired computers are offline.
pub(super) fn format_offline_peers(peers: &[(&str, bool)]) -> Option<OfflinePeersSummary> {
    if peers.is_empty() {
        return None;
    }
    let settled = peers.iter().all(|(_, is_settled)| *is_settled);
    let names = match peers {
        [(only, _)] => (*only).to_owned(),
        [(first, _), (second, _)] => format!("{first}, {second}"),
        [(first, _), rest @ ..] => {
            tr_args_string("sessions.link.and_others", &[("first", first), ("count", &rest.len())])
        }
        [] => return None,
    };
    let text = if settled {
        tr_args("sessions.link.peers_offline", &[("names", &names)])
    } else {
        tr_args("sessions.link.connecting_to", &[("names", &names)])
    };
    Some(OfflinePeersSummary { text, settled })
}

/// Quiet tappable banner naming offline paired computer(s) while at least one paired computer is
/// connected. Tapping opens Settings → Computers.
pub(super) fn offline_peers_banner(desk: Desk, open: Open) -> impl IntoElement {
    let summary = computed(move || {
        let hosts: Vec<Host> = desk.hosts().into_iter().filter(Host::has_host).collect();
        if hosts.len() < 2 || !hosts.iter().any(Host::connected) {
            return None;
        }
        let offline: Vec<(SharedString, bool)> = hosts
            .into_iter()
            .filter(|host| !host.connected() && host.link() != Link::Unpaired)
            .map(|host| (host.computer_name(), host.offline_settled()))
            .collect();
        let refs: Vec<(&str, bool)> = offline.iter().map(|(name, settled)| (name.as_str(), *settled)).collect();
        format_offline_peers(&refs)
    });
    when(
        move || summary.with(Option::is_some),
        move || {
            offline_peers_strip(
                move || summary.with(|s| s.as_ref().map(|s| s.text.clone()).unwrap_or_default()),
                move || summary.with(|s| s.as_ref().is_some_and(|s| s.settled)),
                move || open.set(Some(settings::PAIRED)),
            )
        },
    )
}

pub(super) fn beside(desk: Desk) -> bool {
    panes()
        && desk.side()
        && (desk.has_sessions() || showing(desk.current()) == Showing::Nothing || any_rex_shown(desk))
}

pub(super) fn any_rex_shown(desk: Desk) -> bool {
    desk.any_rex_shown()
}

pub(super) fn rex_total_blocked_count(desk: Desk) -> usize {
    rex::collect_rex_blocked_count(desk)
}

/// Effective sidebar tab: falls back to `Sessions` whenever no Rex server is configured.
pub(super) fn effective_sidebar_tab(desk: Desk, rex_open: rex::Open) -> rex::SidebarTab {
    if any_rex_shown(desk) { rex_open.sidebar_tab() } else { rex::SidebarTab::Sessions }
}

/// Computes the compact count badge for the `Rex` sidebar tab:
/// 1. `Attention` count when any Rex session is `Blocked` or `Error` (falling back to
///    `host.rex_blocked_count()` before the first list snapshot arrives);
/// 2. `Live` count when any Rex session is `Working`;
/// 3. Quiet `Neutral` total count when only `Done`/`Idle` sessions exist.
pub(super) fn rex_tab_badge(desk: Desk, rex_open: rex::Open) -> Option<SidebarTabBadge> {
    let (servers, fallback_blocked) = rex::collect_rex_servers_with_fallback(desk);
    let mut attention = fallback_blocked;
    let mut working = 0_usize;
    let mut total = 0_usize;
    for (host, group) in servers {
        for row in group.sessions {
            if row.is_empty() {
                continue;
            }
            total += 1;
            let state = rex_open.effective_session_state(host, &row);
            if state.is_attention() {
                attention += 1;
            } else if state == rex::RexRowState::Working {
                working += 1;
            }
        }
    }
    if attention > 0 {
        Some(SidebarTabBadge { count: attention, tone: Tone::Attention })
    } else if working > 0 {
        Some(SidebarTabBadge { count: working, tone: Tone::Live })
    } else if total > 0 {
        Some(SidebarTabBadge { count: total, tone: Tone::Neutral })
    } else {
        None
    }
}

/// Shared `Sessions | Rex` sidebar tab switcher for desktop, rendered only when a Rex server is
/// configured.
pub(super) fn sidebar_tab_bar(desk: Desk, rex_open: rex::Open) -> impl IntoElement {
    when(
        move || any_rex_shown(desk),
        move || {
            sidebar_tabs(
                move || effective_sidebar_tab(desk, rex_open) == rex::SidebarTab::Rex,
                move || rex_tab_badge(desk, rex_open),
                move |on_rex| {
                    rex_open.set_sidebar_tab(if on_rex { rex::SidebarTab::Rex } else { rex::SidebarTab::Sessions });
                },
            )
        },
    )
}

/// The field that searches the tab shown, `Sessions` or `Rex`, and at its end the filter of `Rex`:
/// beside the tabs, it would push them aside as it comes and goes.
pub(super) fn list_search(
    desk: Desk,
    finder: ElementRef,
    rex_open: rex::Open,
    on_sidebar: impl Fn() -> bool + Copy + 'static,
) -> View {
    let on_rex = move || effective_sidebar_tab(desk, rex_open) == rex::SidebarTab::Rex;
    let field = side_search_with(
        finder,
        move || if on_rex() { tr("sessions.search.rex") } else { tr("common.search") },
        move || if on_rex() { tr("sessions.search.rex_sessions") } else { tr("sessions.search.sessions") },
        move || desk.searching().unwrap_or_default(),
        move |typed| desk.set_search(Some(typed)),
        move || desk.set_search(None),
    )
    .flex_1()
    .min_w(px(0.0));
    view().flex_row().items_center().gap_1().child(field).child(rex_filter_control(desk, rex_open, on_sidebar))
}

/// Compact `ListFilter` button of the Rex search row, shown only on the `Rex` tab when at least one
/// Rex server is connected.
fn rex_filter_control(
    desk: Desk,
    rex_open: rex::Open,
    on_sidebar: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let counts = computed(move || {
        let servers = rex::collect_rex_servers(desk);
        let has_servers = !servers.is_empty();
        let (active, empty) = rex::rex_filter_counts(&servers, rex_open);
        (has_servers, active, empty)
    });
    when(
        move || effective_sidebar_tab(desk, rex_open) == rex::SidebarTab::Rex && counts.with(|(has, _, _)| *has),
        move || {
            rex_filter_button(
                move || rex_open.filter() == rex::RexFilter::Active,
                move || counts.with(|(_, active, _)| *active),
                move || rex_open.hide_empty(),
                move || counts.with(|(_, _, empty)| *empty),
                move |active| {
                    rex_open.set_filter(if active { rex::RexFilter::Active } else { rex::RexFilter::All });
                },
                move || rex_open.toggle_hide_empty(),
                on_sidebar,
            )
        },
    )
}

/// Compact `Sessions | Rex` switcher sized for the mobile/tablet system navigation bar title slot.
pub(super) fn nav_bar_tab_bar(desk: Desk, rex_open: rex::Open) -> impl IntoElement {
    nav_bar_tabs(
        move || effective_sidebar_tab(desk, rex_open) == rex::SidebarTab::Rex,
        move || rex_tab_badge(desk, rex_open),
        move |on_rex| {
            rex_open.set_sidebar_tab(if on_rex { rex::SidebarTab::Rex } else { rex::SidebarTab::Sessions });
        },
    )
}

pub(super) fn open_search(desk: Desk, finder: ElementRef) {
    if !panes() {
        desk.current().close_session();
    }
    let current = untracked(|| desk.searching()).unwrap_or_default();
    desk.set_search(Some(current));
    finder.focus();
}

pub(super) fn new_session_label(_desk: Desk, _rex_open: rex::Open) -> SharedString {
    tr("sessions.new_session")
}

pub(super) fn start_new_rex(desk: Desk, rex_open: rex::Open) {
    let target_host = untracked(|| {
        desk.hosts()
            .into_iter()
            .find(|h| {
                h.rex_list().with_untracked(|list| {
                    list.as_ref().is_some_and(|l| l.hosts.iter().any(|rh| rh.state == RexHostState::Connected))
                })
            })
            .or_else(|| desk.hosts().into_iter().find(|h| h.rex_shown()))
            .unwrap_or_else(|| desk.current())
    });
    rex_open.start_creating(desk, target_host);
}

pub(super) fn new_session(desk: Desk, field: LineField, composing: Signal<bool>, rex_open: rex::Open) {
    batch(|| {
        desk.set_glancing(false);
        rex_open.close();
        rex_open.set_sidebar_tab(rex::SidebarTab::Sessions);
        let before = desk.current();
        let was_in_session = before.shown_session().is_some();
        let open_projects =
            before.open_session().map(|session| before.session_project_ids(&session)).unwrap_or_default();
        if !before.connected()
            && let Some(connected) = desk.hosts().into_iter().find(|host| host.has_host() && host.connected())
        {
            desk.work_on(&connected);
        }
        let target = desk.current();
        if !target.chose_none_explicit() {
            if was_in_session {
                if let Some((latest, _)) = target.projects_by_recent().into_iter().next() {
                    target.work_in(&latest.id);
                } else if target == before && !open_projects.is_empty() {
                    target.work_in_projects(open_projects);
                }
            } else if target.chose_none()
                && let Some((latest, _)) = target.projects_by_recent().into_iter().next()
            {
                target.work_in(&latest.id);
            }
        }
        if !panes() && !is_desktop() {
            composing.set(true);
        }
        target.close_session();
    });
    field.focus();
}

fn settings_button(desk: Desk, open: Open) -> impl IntoElement {
    let open_settings = move || open.set(Some(settings::first(desk)));
    bindable(
        ActionId::NavSettings,
        foot_icon_button(Icon::Settings, action_tooltip(l("settings.title"), ActionId::NavSettings))
            .accessibility_label(|| Some(tr("app.screens_sessions.settings")))
            .test_id("open-settings")
            .on_press(open_settings)
            .nav_focus_scoped(NavZone::Sidebar, 30, 10, true, move || {
                open_settings();
                true
            }),
    )
}

fn github_button(desk: Desk, gh: github::Open) -> impl IntoElement {
    when(
        move || desk.github_shown(),
        move || {
            let open_gh = move || gh.open_default();
            bindable(
                ActionId::NavGitHub,
                foot_icon_button(Icon::PullRequest, action_tooltip(github::browser_title, ActionId::NavGitHub))
                    .test_id("open-github")
                    .on_press(open_gh)
                    .nav_focus_scoped(NavZone::Sidebar, 30, 20, false, move || {
                        open_gh();
                        true
                    }),
            )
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
        let fetched = agent.fetched.unwrap_or_default();
        let share = fetched.share();
        let said = match share {
            Some(share) => format!("{}%", (share * 100.0).round()),
            None => settings::arrived(&fetched),
        };
        let doing = if agent.version.is_empty() {
            tr_args("sessions.updates.installing", &[("name", &agent.name)])
        } else {
            tr_args("sessions.updates.updating", &[("name", &agent.name)])
        };
        return Updates::Busy(Updating { doing, share, said: said.into() });
    }
    if settings.updating {
        return Updates::Busy(Updating { doing: tr("sessions.updates.checking"), ..Updating::default() });
    }
    let waiting = settings.agents.iter().any(|agent| !agent.version.is_empty() && !agent.latest.is_empty());
    if waiting { Updates::Waiting } else { Updates::Unheard }
}

pub(super) fn show_in_quota_strip(agent: &icebow_proto::AgentOffer) -> bool {
    agent.found
        && !agent.disabled
        && agent.signed_in != Some(false)
        && (agent.quota.is_some() || (agent.signed_in == Some(true) && agent.quota_supported))
}

pub(super) fn quota_entries(desk: Desk) -> Vec<QuotaEntry> {
    let several = desk.several();
    desk.fleet_quota_agents()
        .into_iter()
        .filter(|entry| show_in_quota_strip(&entry.offer))
        .map(|entry| QuotaEntry {
            id: if entry.several_accounts {
                format!("{}-{}", entry.offer.id, entry.source_host).into()
            } else {
                entry.offer.id.into()
            },
            glyph: Icon::of_agent(&entry.offer.name),
            name: entry.offer.name.into(),
            quota: entry.offer.quota,
            host: (several && (entry.several_accounts || !entry.on_current_host) && !entry.source_host.is_empty())
                .then_some(entry.source_host),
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
                move || desk.checking_fleet_agents(),
                move || desk.check_fleet_agents(),
            )
        },
    )
}

pub(super) fn agents_quota_sheet(desk: Desk, on_close: impl Fn() + Copy + 'static) -> impl IntoElement {
    quota_sheet(
        move || quota_entries(desk),
        move || desk.current().now_ms(),
        move || desk.checking_fleet_agents(),
        move || desk.check_fleet_agents(),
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
            host.stop_all_forwards();
        }
    };
    tunnels_card(rows, on_open, on_stop, on_stop_all)
}

pub(super) fn side_foot(desk: Desk, open: Open, gh: github::Open) -> impl IntoElement {
    let lead = view()
        .flex_row()
        .items_center()
        .gap_1()
        .child(settings_button(desk, open))
        .child(github_button(desk, gh))
        .child(looking::list_button(desk, looking::ListPlace::Foot))
        .child(dock::side_foot_dock(desk));
    let bar = view().flex_row().items_center().justify_between().child(lead).child(agents_update(desk));
    view()
        .flex_1()
        .gap_2()
        .child(offline_peers_banner(desk, open))
        .child(update_strip(desk, move || open.set(Some(settings::ABOUT))))
        .child(active_tunnels(desk))
        .child(agents_quota(desk, true))
        .child(bar)
}

pub(super) fn tablet_foot(desk: Desk, dock: impl IntoElement) -> impl IntoElement {
    view().flex_1().gap_2().child(agents_quota(desk, true)).child(agents_update(desk)).child(dock)
}

pub(super) fn corner_foot(desk: Desk, open: Open, gh: github::Open) -> impl IntoElement {
    view()
        .absolute()
        .left(px(8.0))
        .bottom(px(8.0))
        .flex_row()
        .items_center()
        .gap_1()
        .child(settings_button(desk, open))
        .child(github_button(desk, gh))
        .child(looking::list_button(desk, looking::ListPlace::Foot))
        .child(dock::corner_foot_dock(desk))
        .child(agents_update(desk))
}
