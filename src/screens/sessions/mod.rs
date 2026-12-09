use std::rc::Rc;

use alton_client::Link;
use alton_proto::{
    AgentCommand, Base, Branching, Call, CiState, HandedFile, HostSettings, InvokeRole, ProjectId, Quote, RoleAccess,
    SessionId, SessionState, SessionSummary,
};
use nsh_base::theme;
use nsh_core::{
    keymap::{Modifiers, When},
    prelude::*,
};

mod bars;
mod beside;
mod changes;
mod diff_comment;
mod glance;
mod inbox;

mod composer;
mod files;
mod preview;
use bars::Bars;
use inbox::{gone, inbox, shown_state, when_line};
pub(in crate::screens) use preview::open_host_localhost_url;

use super::{
    activity, canvas, github, looking, palette,
    panels::{
        background, file,
        history::{Go, History},
        requests, review,
    },
    settings::{self, Open},
    simulator, stage, terminal, tray,
};
use crate::{
    desk::{self, Desk, Offered},
    host::{Host, Saved, ShownPage, this_device},
    scanner::scans,
    stage::SurfaceId,
    timeline::{self, Block, Going, is_picture, is_video},
    ui::{
        Adding, AgentMenu, Along, BarTitle, BranchChoice, BranchMenu, Choosable, Choosing, Computer, ContextMeter,
        ContextNudgeBar, ContextSnapshot, Corner, FolderBrowser, Given, HostGlowInput, Icon, Line, LineField, Listing,
        Mentions, Named, Offer, OpenLink, PaneSwipes, Pick, Place, QuotaEntry, QuoteCover, Quoting, RoleAgentChoice,
        RoleCardStatus, RoleCards, RoleRouteBar, STRONG, Shot, Shown, Size, Stop, TILE, Taker, Top, TunnelRow, Type,
        Unfolded, Updates, Updating, Variant, Waiting, WherePicker, add_menu, along_row, away_mark, bar, border_glow,
        button, column_list, compact, context_nudge_reason, corner, file_size, fingers, following, following_in_stage,
        foot_icon_button, for_form, frame, frame_with_swipes, glyph_tile, history, home, home_around_line, label,
        leave_room_underneath, list_head, listed as named_row, listing_with, note, notice, offer_card, offer_list,
        pairing, panes, path_line, picked_tile_row, picture, pictures, place_mark, project_mark, quota_sheet,
        quota_strip, quota_subtitle, quoted, resolve_glow, row, row_button, rule, search_field, side_list, side_search,
        small_icon_button, stack, stacked, steps_aside, suggestion, toast, todos_card, tunnels_card, unfolded,
        update_button, waiting, waiting_list, way_button, where_chip, where_chip_group, worktree_check,
    },
    voice,
};
#[cfg(test)]
use composer::ways_on;
use composer::{
    add, agent, context_nudge_pill, dock, editing, fallback_agents, goes_along, paused_failover_note, placeholder,
    role_route_pill, scope, take_offered, ways_to_add,
};
use files::looked_at;
#[cfg(test)]
use preview::parse_localhost_url;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Showing {
    Sessions,
    Nothing,
    Reaching,
    NoHost,
    Lost,
    Unpaired,
    Unreachable,
}

fn showing(host: Host) -> Showing {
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

fn projects_line(projects: &[String]) -> SharedString {
    if projects.is_empty() { "No folder".into() } else { projects.join(" · ").into() }
}

/// What the bar over the open session calls it on a computer or a tablet: the folder its agent
/// runs in, then its title (`Leaflet/Bump MyGo`). One in no folder goes by its title alone.
fn bar_title(session: &SessionSummary) -> BarTitle {
    match session.projects.first() {
        Some(folder) => BarTitle::in_project(folder.clone(), session.title.clone()),
        None => BarTitle::plain(session.title.clone()),
    }
}

fn link_note(desk: Desk, link: &Link) -> &'static str {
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

fn request_place(desk: Desk, host: Host, projects: &[String]) -> SharedString {
    let folders = projects_line(projects).to_lowercase();
    if !desk.several() {
        return format!("In {folders}").into();
    }
    let computer = if host.elsewhere() { host.computer_name().to_string() } else { "this computer".to_owned() };
    format!("On {computer}, in {folders}").into()
}

fn on_computer(desk: Desk, host: Host) -> Option<SharedString> {
    desk.several().then(|| host.computer_name())
}

/// The computer a new session would start on, named only when it is not the one the person is
/// at: that one goes without saying.
fn other_computer(desk: Desk, host: Host) -> Option<SharedString> {
    (desk.several() && host.elsewhere()).then(|| host.computer_name())
}

#[derive(Clone, Copy)]
struct Ways {
    desk: Desk,
    open: Open,
    gh: github::Open,
    history: History,
    composing: Signal<bool>,
    quota: Signal<bool>,
    palette: palette::Open,
}

impl Ways {
    /// Whether something lies over the pane: Glance, or what lies over the list too.
    fn covered(&self) -> bool {
        self.over() || self.desk.glancing()
    }

    /// Whether the Right Stage is open as a sheet over a single-column screen (`!panes()`).
    fn stage_sheet(&self) -> bool {
        !panes() && self.desk.stage().is_open()
    }

    /// Whether something lies over the pane and the list: Settings, Quota, Palette, a result, GitHub, pictures.
    fn over(&self) -> bool {
        let host = self.desk.current();
        let over = host.background().is_some();
        let over = over
            || host.tray().is_some()
            || self.gh.is_open()
            || self.quota.get()
            || self.palette.with(Option::is_some);
        self.open.with(Option::is_some)
            || over
            || host.pictures().is_some()
            || looking::active_host(self.desk).is_some()
    }

    /// Whether a higher overlay (Settings, Quota, Palette, Background, pictures, or screen look)
    /// lies over a result-level overlay such as a file view, plan review, or GitHub screen.
    fn over_result(&self) -> bool {
        let host = self.desk.current();
        self.open.with(Option::is_some)
            || self.quota.get()
            || self.palette.with(Option::is_some)
            || host.background().is_some()
            || host.pictures().is_some()
            || looking::active_host(self.desk).is_some()
    }

    /// Bitmask of non-palette overlays currently open, so opening any overlay (including one
    /// stacked over another, such as Settings over a file view) blurs any focused input beneath it.
    fn non_palette_overlays(&self) -> u16 {
        let host = self.desk.current();
        let flags = [
            self.open.with(Option::is_some),
            self.quota.get(),
            self.gh.is_open(),
            self.desk.glancing(),
            host.background().is_some(),
            host.tray().is_some(),
            host.pictures().is_some(),
            looking::active_host(self.desk).is_some(),
        ];
        flags.into_iter().enumerate().fold(0_u16, |mask, (bit, on)| mask | (u16::from(on) << bit))
    }

    fn can(&self, go: Go) -> bool {
        match (go, self.covered() || self.stage_sheet()) {
            (Go::Back, true) => true,
            (Go::Forward, true) => false,
            (_, false) => self.history.can(go),
        }
    }

    fn go(&self, go: Go) {
        let (covered, stage_sheet) = untracked(|| (self.covered(), self.stage_sheet()));
        if !covered && !stage_sheet {
            return self.history.go(go);
        }
        if go == Go::Forward {
            return;
        }
        if self.palette.with_untracked(Option::is_some) {
            return self.palette.set(None);
        }
        if self.open.with_untracked(Option::is_some) {
            return settings::back(self.open);
        }
        if self.quota.get_untracked() {
            return self.quota.set(false);
        }
        let host = self.desk.current();
        if untracked(|| host.pictures().is_some()) {
            return host.close_pictures();
        }
        if !covered {
            self.desk.stage().close();
            if !is_desktop() {
                dismiss_keyboard();
            }
            return;
        }
        if !untracked(|| self.over()) {
            return self.desk.end_glance();
        }
        batch(|| {
            host.close_tray();
            github::close(host, self.gh);
            host.close_background();
            looking::stop_all(self.desk);
        });
    }

    fn leave(&self) {
        if untracked(|| self.covered() || self.stage_sheet()) {
            return self.go(Go::Back);
        }
        self.desk.current().close_session();
    }

    fn escape(&self) {
        if untracked(|| self.desk.stage().is_full()) && !untracked(|| self.over()) {
            self.desk.stage().exit_full();
            return;
        }
        if !panes() && untracked(|| self.desk.stage().is_open()) && !untracked(|| self.over()) {
            self.desk.stage().close();
            return;
        }
        if !untracked(|| self.over())
            && let Some(dismiss) = untracked(|| {
                let stage = self.desk.stage();
                stage.is_docked().then(|| stage.primary()).flatten().filter(|id| {
                    *id == crate::stage::SurfaceId::file()
                        || *id == crate::stage::SurfaceId::github()
                        || *id == crate::stage::SurfaceId::plan()
                        || *id == crate::stage::SurfaceId::changes()
                        || *id == crate::stage::SurfaceId::files()
                })
            })
        {
            self.desk.stage().close_surface(&dismiss);
            return;
        }
        if !panes() || untracked(|| self.covered()) {
            self.leave();
        }
    }

    fn takes_back(&self) -> bool {
        let (covered, stage_sheet, open, composing, searching) = untracked(|| {
            (
                self.covered(),
                self.stage_sheet(),
                self.desk.current().shown_session().is_some(),
                self.composing.get(),
                self.desk.searching().is_some_and(|typed| !typed.is_empty()),
            )
        });
        if covered || stage_sheet || (panes() && open) {
            self.leave();
        } else if searching && !open && !composing {
            self.desk.end_search();
        } else {
            return false;
        }
        true
    }
}

fn open_search(desk: Desk, finder: ElementRef) {
    if !panes() {
        desk.current().close_session();
    }
    desk.search();
    finder.focus();
}

fn top(
    desk: Desk,
    field: LineField,
    open: Open,
    ways: Ways,
    finder: ElementRef,
    terminal_host: Signal<Option<Host>>,
) -> impl IntoElement {
    let host = move || desk.current();
    let title = move || match host().shown_session() {
        _ if desk.glancing() => BarTitle::plain(glance::title(desk)),
        _ if !host().connected() => BarTitle::default(),
        Some(session) => bar_title(&session),
        None => BarTitle::plain("Alton"),
    };
    let toggle = panes().then(|| {
        let name = move || {
            SharedString::from(if desk.side() { "Hide the list of sessions" } else { "Show the list of sessions" })
        };
        let side = small_icon_button(Icon::Sidebar, name)
            .test_id("toggle-sessions")
            .on_press(move || glance::toggle_side(desk));
        view().flex_row().items_center().gap_0p5().mr_1().child(side).child(glance::button(desk)).child(new_button(
            desk,
            field,
            ways.composing,
        ))
    });
    let way = move |go: Go, glyph: Icon, name: &'static str, key: &str| {
        way_button(glyph, name, move || ways.can(go)).test_id(key).on_press(move || ways.go(go))
    };
    let back = way(Go::Back, Icon::ChevronLeft, "Back", "go-back");
    let forward = way(Go::Forward, Icon::ChevronRight, "Forward", "go-forward");
    let arrows = view().flex_row().items_center().mr_1().child(back).child(forward);
    // New session and Search top the list beside the open session, and are hidden with it; only a
    // window with no room for that list has them in its bar.
    let starts = (!panes()).then(|| {
        let search = when(
            move || desk.has_sessions(),
            move || {
                let named = || "Search sessions".into();
                small_icon_button(Icon::Search, named)
                    .test_id("search-sessions")
                    .on_press(move || open_search(desk, finder))
            },
        );
        view().flex_row().items_center().gap_0p5().mr_1().child(new_button(desk, field, ways.composing)).child(search)
    });
    let screen = looking::toolbar_button(desk);
    let gear = (!panes()).then(|| {
        view()
            .flex_row()
            .items_center()
            .gap_0p5()
            .child(
                small_icon_button(Icon::Settings, || "Settings".into())
                    .test_id("open-settings")
                    .on_press(move || open.set(Some(settings::first(desk)))),
            )
            .child(when(
                move || desk.current().github_shown(),
                move || {
                    small_icon_button(Icon::PullRequest, || "GitHub".into())
                        .test_id("open-github")
                        .on_press(move || github::open_default(desk.current(), ways.gh))
                },
            ))
    });
    let away = move || away(desk);
    let away = when(move || !away().is_empty(), move || away_mark(away));
    let lead = view().flex_row().items_center().min_w(px(0.0)).child(toggle).child(arrows).child(starts).child(away);
    let tools = tools(desk, terminal_host, field);
    let results = tray::button(host, ways.gh);
    let live = activity::button(desk, move || !beside(desk) || desk.stage().is_full());
    let cmd = palette::button(ways.palette);
    let trail = view()
        .flex_row()
        .items_center()
        .gap_0p5()
        .child(live)
        .child(results)
        .child(cmd)
        .child(screen)
        .child(tools)
        .child(gear);
    bar(lead, title, move || host().shown_session().is_none() && !desk.glancing(), trail)
}

/// The tools that open the terminal and the simulator in the Right Stage.
fn tools(desk: Desk, terminal_host: Signal<Option<Host>>, field: LineField) -> impl IntoElement {
    let stage = desk.stage();
    let speaks_to = computed(move || desk.current());
    let term_host = computed(move || terminal_host.get().unwrap_or_else(|| desk.current()));
    let terminal = dynamic(move || {
        let host = term_host.get();
        untracked(|| terminal::button(stage, host.shells(), field).into_element())
    });
    let simulator = dynamic(move || {
        let host = speaks_to.get();
        untracked(|| simulator::button(stage, host.simulators()).into_element())
    });
    view().flex_row().items_center().child(simulator).child(terminal)
}

fn new_session(desk: Desk, field: LineField, composing: Signal<bool>) {
    batch(|| {
        desk.end_glance();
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

/// New session, on a computer: at the top of the list beside the open session, or in the bar of a
/// window with no room for that list.
fn new_button(desk: Desk, field: LineField, composing: Signal<bool>) -> impl IntoElement {
    when(
        move || desk.current().has_host(),
        move || {
            small_icon_button(Icon::Compose, || "New session".into())
                .test_id("new-session")
                .on_press(move || new_session(desk, field, composing))
        },
    )
}

fn away(desk: Desk) -> SharedString {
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
fn list_away_for(links: &[Link], start_failed: bool) -> &'static str {
    if links.is_empty() || links.iter().any(|link| *link == Link::Connected) {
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
    if links.iter().any(|link| *link == Link::Connecting) {
        return "Connecting\u{2026}";
    }
    "Out of reach"
}

/// Link notice for the unified multi-computer Sessions list header: empty whenever at least one
/// paired computer is connected (so another offline computer does not hijack the shared list title).
fn list_away(desk: Desk) -> SharedString {
    let links: Vec<Link> = desk.hosts().into_iter().filter(Host::has_host).map(|host| host.link()).collect();
    list_away_for(&links, desk.start_failed().is_some()).into()
}

fn back_to_list(host: Host) {
    if !is_desktop() {
        dismiss_keyboard();
    }
    host.close_session();
}

fn stop_composing(composing: Signal<bool>) {
    if !is_desktop() {
        dismiss_keyboard();
    }
    composing.set(false);
}

fn beside(desk: Desk) -> bool {
    panes() && desk.side() && (desk.has_sessions() || showing(desk.current()) == Showing::Nothing)
}

fn settings_button(desk: Desk, open: Open) -> impl IntoElement {
    foot_icon_button(Icon::Settings, || "Settings".into())
        .test_id("open-settings")
        .on_press(move || open.set(Some(settings::first(desk))))
}

fn github_button(desk: Desk, gh: github::Open) -> impl IntoElement {
    when(
        move || desk.current().github_shown(),
        move || {
            foot_icon_button(Icon::PullRequest, || "GitHub".into())
                .test_id("open-github")
                .on_press(move || github::open_default(desk.current(), gh))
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
fn updates_of(settings: &HostSettings) -> Updates {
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

fn show_in_quota_strip(agent: &alton_proto::AgentOffer) -> bool {
    agent.found
        && !agent.disabled
        && (agent.signed_in == Some(true) || (agent.signed_in != Some(false) && agent.quota.is_some()))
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

fn agents_quota(desk: Desk, upward: bool) -> impl IntoElement {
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

fn agents_quota_sheet(desk: Desk, on_close: impl Fn() + Copy + 'static) -> impl IntoElement {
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

fn side_foot(desk: Desk, open: Open, gh: github::Open) -> impl IntoElement {
    let lead =
        view().flex_row().items_center().gap_1().child(settings_button(desk, open)).child(github_button(desk, gh));
    let bar = view().flex_row().items_center().justify_between().child(lead).child(agents_update(desk));
    view().flex_1().gap_2().child(active_tunnels(desk)).child(agents_quota(desk, true)).child(bar)
}

fn corner_foot(desk: Desk, open: Open, gh: github::Open) -> impl IntoElement {
    view()
        .absolute()
        .left(px(8.0))
        .bottom(px(8.0))
        .flex_row()
        .items_center()
        .gap_1()
        .child(settings_button(desk, open))
        .child(github_button(desk, gh))
        .child(agents_update(desk))
}

fn pushed_line(ci: &alton_proto::Ci) -> SharedString {
    let short: String = ci.commit.chars().take(7).collect();
    if ci.branch.is_empty() {
        format!("Pushed {short}").into()
    } else {
        format!("Pushed {short} to {}", ci.branch).into()
    }
}

/// What words name, as the desk knows it: the sessions on their own computer by their id, those on
/// another by their id and that computer's name, and the files of the session they are said in.
struct Known {
    desk: Desk,
    /// The computer and the session the words are said in; `None` for the Line's, written on the
    /// computer it speaks to.
    said_in: Option<(Host, Rc<dyn Fn() -> SessionId>)>,
}

impl Known {
    /// The computer called `on`, or the words' own.
    fn on(&self, on: Option<&str>) -> Option<Host> {
        match (on, &self.said_in) {
            (Some(on), _) => self.desk.host_called(on),
            (None, Some((host, _))) => Some(*host),
            (None, None) => Some(self.desk.current()),
        }
    }
}

impl Mentions for Known {
    fn computers(&self) -> Vec<SharedString> {
        self.desk.computers()
    }

    fn named(&self, id: &str, on: Option<&str>) -> Option<Named> {
        let session = self.on(on)?.session(&SessionId(id.to_owned()))?;
        Some(Named {
            title: session.title.clone().into(),
            folders: session.projects.iter().cloned().map(SharedString::from).collect(),
            state: shown_state(&session),
        })
    }

    fn open(&self, id: &str, on: Option<&str>) {
        if let Some(host) = self.on(on) {
            let target = SessionId(id.to_owned());
            if panes() && untracked(|| self.desk.current().open_session().is_some()) {
                self.desk.open_beside(&host, &target);
            } else {
                self.desk.open(host.place().home(), &target);
            }
        }
    }

    fn opens_files(&self) -> bool {
        self.said_in.as_ref().is_some_and(|(host, _)| !host.elsewhere() || is_desktop())
    }

    fn open_file(&self, path: &str) {
        if let Some((host, session)) = &self.said_in {
            let session = untracked(|| session());
            if host.elsewhere() && is_desktop() {
                self.desk.open_remote_path(*host, &session, path, None, None);
            } else {
                host.open_file(&session, path);
            }
        }
    }
}

fn page_session_id(host: Host, page: ShownPage) -> Memo<SessionId> {
    let initial = untracked(|| host.page_session_id(&page).unwrap_or_else(|| SessionId(String::new())));
    let last = stored(initial);
    computed(move || match host.page_session_id(&page) {
        Some(current) => {
            last.replace(current.clone());
            current
        }
        None => last.get(),
    })
}

fn opened(desk: Desk, host: Host, id: Memo<SessionId>, field: LineField, gh: github::Open) -> impl IntoElement {
    opened_feed_live(desk, host, move || id.get(), field, gh, false)
}

pub(super) fn opened_feed(
    desk: Desk,
    host: Host,
    id: SessionId,
    field: LineField,
    gh: github::Open,
    in_stage: bool,
) -> AnyElement {
    let id = stored(id);
    opened_feed_live(desk, host, move || id.get(), field, gh, in_stage)
}

fn opened_feed_live(
    desk: Desk,
    host: Host,
    id: impl Fn() -> SessionId + Copy + 'static,
    field: LineField,
    gh: github::Open,
    in_stage: bool,
) -> AnyElement {
    provide_context(OpenLink(Rc::new(move |url, message, modifiers| {
        open_session_link(desk, host, Some(id()), url, message, modifiers)
    })));
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    let state = move || of().state;
    let live = move || matches!(state(), SessionState::Running | SessionState::Waiting);
    let blocks = computed(move || host.timeline(&of()));
    let sent_along = computed(move || of().attached.map_or(0, |attached| attached.files));
    let pictured = computed(move || host.shows_pictures(&id()));
    effect(move || {
        if sent_along.get() > 0 || pictured.get() {
            untracked(|| {
                host.ask(Call::Attached { session: id() });
            });
        }
    });
    let sent = move || blocks.with(|blocks| blocks.iter().filter(|block| matches!(block, Block::Said(_))).count());
    let request = move || {
        let asked = computed(move || of().request.into_iter().collect::<Vec<_>>());
        each(
            move || asked.get(),
            |request| request.id.clone(),
            move |request, _| {
                let request = request.get_untracked();
                let session = untracked(of);
                let place = request_place(desk, host, &session.projects);
                requests::asks(desk, host, session.id, request, place)
            },
        )
    };
    let offered = move |state: CiState| computed(move || of().ci.filter(|ci| ci.state == state));
    let (watch_offered, pr_offered) = (offered(CiState::Offered), offered(CiState::PrOffered));
    let ci_offer = when(
        move || watch_offered.with(Option::is_some),
        move || {
            let pushed = move || watch_offered.get().map(|ci| pushed_line(&ci)).unwrap_or_default();
            let watch = button(Variant::Primary, Size::Sm, "Watch CI")
                .on_press(move || host.command(Call::WatchCi { session: id(), watch: true }));
            let what = "Alton asks GitHub how its checks went, says if they fail, and offers to fix them.";
            offer_card("Watch the CI of this push?", pushed, what, watch, move || {
                host.command(Call::WatchCi { session: id(), watch: false })
            })
        },
    );
    let pr_offer = when(
        move || pr_offered.with(Option::is_some),
        move || {
            let pushed = move || pr_offered.get().map(|ci| pushed_line(&ci)).unwrap_or_default();
            let open = button(Variant::Primary, Size::Sm, "Open PR")
                .on_press(move || host.command(Call::OpenPr { session: id(), open: true }));
            let what = "The agent writes it. Alton follows its checks, and settles this session once it is merged.";
            offer_card("Open a pull request for this branch?", pushed, what, open, move || {
                host.command(Call::OpenPr { session: id(), open: false })
            })
        },
    );
    let pr_watch_offer = github::offer_banner(host, gh, of);
    let why = move || Some(of()).filter(|session| session.state == SessionState::Stopped).map(|session| session.says);
    let stopped = when(
        move || why().is_some_and(|why| !why.is_empty()),
        move || note(move || SharedString::from(why().unwrap_or_default())).test_id("stopped"),
    );
    let dismissed_pause: Signal<Option<(SessionId, u64)>> = signal(None);
    let paused_failover = computed(move || {
        let session = of();
        if session.state != SessionState::Stopped {
            return None;
        }
        let paused = session.paused?;
        if dismissed_pause.get().is_some_and(|(sid, since)| sid == session.id && since == paused.since_ms) {
            return None;
        }
        let order = host.settings().map(|s| s.failover_order).unwrap_or_default();
        let candidates = fallback_agents(&host.agents(), &session.agent, &paused.agent, &order);
        if candidates.is_empty() {
            return None;
        }
        Some((session.id, paused, candidates))
    });
    let failover_shape = computed(move || {
        let (sid, paused, candidates) = paused_failover.get()?;
        let list: Vec<(String, String)> = candidates.into_iter().map(|a| (a.id, a.name)).collect();
        Some((sid, paused.since_ms, list))
    });
    let failover_offer = when(
        move || failover_shape.with(Option::is_some),
        move || {
            dynamic(move || {
                let Some((sid, dismiss_since, candidates)) = failover_shape.get() else {
                    return view().into_element();
                };
                let primary_name = candidates[0].1.clone();
                let title = if candidates.len() == 1 {
                    format!("Continue with {primary_name}?")
                } else {
                    "Continue with another agent?".to_owned()
                };
                let what = move || {
                    paused_failover
                        .get()
                        .map(|(_, paused, list)| {
                            SharedString::from(paused_failover_note(&paused, host.now_ms(), &list[0].name, list.len()))
                        })
                        .unwrap_or_default()
                };
                let buttons: Vec<AnyElement> = candidates
                    .into_iter()
                    .enumerate()
                    .map(|(index, (agent_id, agent_name))| {
                        let variant = if index == 0 { Variant::Primary } else { Variant::Default };
                        let sid = sid.clone();
                        button(variant, Size::Sm, format!("Continue with {agent_name}"))
                            .on_press(move || {
                                host.command(Call::SwitchAgent {
                                    session: sid.clone(),
                                    agent: agent_id.clone(),
                                    resume: true,
                                })
                            })
                            .into_element()
                    })
                    .collect();
                let dismiss_sid = sid.clone();
                offer_card(title, "", what, buttons, move || {
                    dismissed_pause.set(Some((dismiss_sid.clone(), dismiss_since)));
                })
                .test_id("failover-offer")
                .into_element()
            })
        },
    );
    let quoting = Quoting::new();
    provide_context(quoting);
    provide_context(Unfolded(host.unfolded(&untracked(id))));
    provide_context(RoleCards {
        status: Rc::new(move |child: &SessionId| {
            let summary = host.session(child)?;
            Some(RoleCardStatus {
                state: shown_state(&summary),
                says: SharedString::from(summary.says),
                viewing: desk.is_beside(&host, child),
                read_only: summary.role.as_ref().is_none_or(|role| role.access == alton_proto::RoleAccess::ReadOnly),
            })
        }),
        open: Rc::new(move |child: &SessionId| desk.open_beside(&host, child)),
        ran_since: Rc::new(move |handle: &str, at: u64| {
            let parent = id();
            let ran = |summary: &SessionSummary| {
                summary.role.as_ref().is_some_and(|role| role.parent == parent && role.handle == handle)
                    && !summary.archived
                    && summary.since_ms >= at
            };
            host.sessions().into_iter().find(ran).map(|summary| summary.id)
        }),
        run: Rc::new(move |handle: &str, ask: &str| {
            let roles = untracked(|| host.roles());
            match roles.into_iter().find(|role| role.handle == handle) {
                Some(_) => host.command(Call::InvokeRole(InvokeRole {
                    session: Some(untracked(id)),
                    role: handle.to_owned(),
                    text: ask.to_owned(),
                    ..InvokeRole::default()
                })),
                None => host.say(format!("@{handle} is no longer a role on this computer.")),
            }
        }),
        send_to_main: untracked(of).role.map(|role| {
            let parent = role.parent;
            let handle = role.handle;
            Rc::new(move |words: &str| {
                let trimmed = words.trim();
                if trimmed.is_empty() {
                    return;
                }
                host.ask_about(&parent, alton_proto::Quote::role(&handle, trimmed));
                field.focus();
                if !panes() {
                    desk.stage().close();
                }
            }) as Rc<dyn Fn(&str)>
        }),
    });
    let draft_hint = when(
        move || {
            let s = of();
            s.turns == 0 && s.role.is_none()
        },
        move || {
            note(move || {
                SharedString::from(
                    "Brainstorming in the right pane \u{2014} reply there, or quote a reply in Main when \
                     you\u{2019}re ready to start.",
                )
            })
            .test_id("draft-role-hint")
        },
    );
    let detail = view()
        .gap_4()
        .child(draft_hint)
        .child(history(
            move || blocks.get(),
            Some(Rc::new(Known { desk, said_in: Some((host, Rc::new(id))) })),
            move |quote| {
                let target = untracked(of).role.map(|r| r.parent).unwrap_or_else(id);
                host.ask_about(&target, quote);
                field.focus();
            },
            move |all, first| host.show_pictures(all, first, Some(id())),
            move |going: Going| {
                if let Going::File(path) = going {
                    desk.open_file_in_stage(host, &id(), path.as_ref());
                    return;
                }
                if let Going::Canvas { producer, id: canvas_id } = going {
                    let scope = alton_proto::CanvasScope::Session { session: id() };
                    desk.stage().open(crate::stage::SurfaceId::canvas_scoped(
                        &scope,
                        producer.as_ref(),
                        canvas_id.as_ref(),
                    ));
                    return;
                }
                if let Going::PluginCardAction { ref plugin, ref open_canvas, .. } = going
                    && !open_canvas.is_empty()
                {
                    desk.stage().open(crate::stage::SurfaceId::canvas_scoped(
                        &alton_proto::CanvasScope::Host,
                        plugin.as_ref(),
                        open_canvas.as_ref(),
                    ));
                }
                let edits = matches!(going, Going::Edit(..));
                host.go_back(going);
                if edits {
                    field.focus();
                }
            },
            move |command| host.run(&id(), command),
            move |plan| desk.read_plan_in_stage(host, &id(), plan),
        ))
        .child(stopped)
        .child(failover_offer)
        .child(request())
        .child(ci_offer)
        .child(pr_offer)
        .child(pr_watch_offer)
        .child(queued(host, id, live));
    let hide_latest = move || quoting.active() || (!in_stage && desk.quotes().with(|quotes| !quotes.is_empty()));
    if in_stage {
        following_in_stage(unfolded(detail), sent, live, hide_latest).into_element()
    } else {
        following(unfolded(detail), sent, live, hide_latest).into_element()
    }
}

fn queued(
    host: Host,
    id: impl Fn() -> SessionId + Copy + 'static,
    live: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let held = move || {
        let session = host.session(&id()).map(|session| session.held).unwrap_or_default();
        session.into_iter().map(|held| Waiting { key: held.id.into(), text: held.text.into() }).collect::<Vec<_>>()
    };
    when(
        move || !held().is_empty(),
        move || {
            let heading = move || {
                if live() {
                    return SharedString::from("Next, once this turn ends");
                }
                host.session(&id())
                    .and_then(|s| s.held.into_iter().next()?.error)
                    .map(SharedString::from)
                    .unwrap_or_else(|| "Waiting to be sent".into())
            };
            let send = when(
                move || !live(),
                move || {
                    row(button(Variant::Default, Size::Sm, "Send now")
                        .on_press(move || host.command(Call::Release { session: id() })))
                },
            );
            waiting_list(
                heading,
                held,
                move |key: &SharedString| host.command(Call::Withdraw { session: id(), held: key.to_string() }),
                send,
            )
        },
    )
}

/// Above the sessions in one column on a computer: the field, while they are searched.
fn search_head(desk: Desk, finder: ElementRef) -> impl IntoElement {
    when(
        move || desk.searching().is_some(),
        move || {
            let typed = move || desk.searching().unwrap_or_default();
            let field = search_field(finder, typed, move |typed| desk.search_for(typed), move || desk.end_search());
            view().mt_1().mb_1p5().child(field)
        },
    )
}

/// Above the sessions on a phone or a tablet: the quiet search field, always at the top.
fn quiet_head(desk: Desk, finder: ElementRef) -> impl IntoElement {
    let typed = move || desk.searching().unwrap_or_default();
    let search = side_search(finder, typed, move |typed| desk.search_for(typed), move || desk.end_search());
    view().mt_1().mb_1p5().child(search)
}

/// Above the sessions beside the open one on a computer: the field that searches them.
/// (New session sits in the top bar beside Glance so it stays reachable when the list hides.)
fn side_head(desk: Desk, finder: ElementRef) -> impl IntoElement {
    let typed = move || desk.searching().unwrap_or_default();
    let search = side_search(finder, typed, move |typed| desk.search_for(typed), move || desk.end_search());
    list_head(search, None::<View>)
}

const TRY: [&str; 3] = [
    "What can you do for me here?",
    "Find the largest files in my Downloads folder",
    "Summarise the PDFs in my Documents folder",
];

fn nothing(
    desk: Desk,
    host: Host,
    field: LineField,
    composing: Signal<bool>,
    settings_open: Open,
    showing: Showing,
) -> AnyElement {
    match showing {
        Showing::Sessions | Showing::Reaching => view().flex_1().into_element(),
        Showing::Nothing => {
            let offer = move |says: &'static str| {
                suggestion(says).self_center().on_press(move || {
                    desk.draft().set(says.to_owned());
                    if !panes() && !is_desktop() {
                        composing.set(true);
                    }
                    field.focus();
                })
            };
            let tries = view().gap_2().child(TRY.into_iter().map(offer).collect::<Vec<_>>());
            home("Nothing here yet", tries).into_element()
        }
        Showing::NoHost => dynamic(move || match desk.start_failed() {
            Some(why) => untracked(|| {
                let again = button(Variant::Primary, Size::Md, "Try again").on_press(move || desk.start_host());
                notice("Alton\u{2019}s host did not start", why, again).into_element()
            }),
            None => untracked(|| view().flex_1().child(waiting("Starting Alton\u{2019}s host\u{2026}")).into_element()),
        })
        .into_element(),
        Showing::Lost => notice(
            "The host cannot be reached",
            move || match host.link() {
                Link::Lost(why) => SharedString::from(why),
                _ => SharedString::default(),
            },
            None::<View>,
        )
        .into_element(),
        Showing::Unpaired if desk.asking_mode() => settings::role(desk).into_element(),
        Showing::Unpaired => {
            let asking = desk.asking_mode();
            let title = if asking { "How will you use Alton here?" } else { "Pair with your computer" };
            let about = if asking {
                "Connect to a computer that already runs Alton, or start a local host on this one. You can change \
                 this anytime in Settings \u{2192} General."
                    .to_owned()
            } else if scans() {
                format!(
                    "On the computer, open Alton\u{2019}s Settings, then Devices, and choose Add a device. Type the \
                     code it shows, or scan it. This {} needs to be on the same Wi\u{2011}Fi.",
                    this_device()
                )
            } else {
                "On the computer, open Alton\u{2019}s Settings, then Devices, and choose Add a device. Type the code \
                 it shows. On another network, paste its long code instead."
                    .to_owned()
            };
            let local_option = is_desktop().then(|| {
                let label = if asking { "Start local host" } else { "Start local host instead" };
                let hint = if asking {
                    "Or run agents directly on this computer\u{2019}s folders."
                } else {
                    "You can also run a local host on this computer."
                };
                view()
                    .mt_5()
                    .pt_4()
                    .border_t(px(1.0))
                    .border_color(|| nsh_base::theme().border)
                    .gap_2()
                    .items_start()
                    .child(note(hint))
                    .child(row_button(label).on_press(move || desk.set_local_host(true)))
            });
            notice(
                title,
                SharedString::from(about),
                view()
                    .child(pairing(
                        host.pairing(),
                        move || host.pairing_now(),
                        move || host.pair(),
                        move |text: &str| host.given(text),
                    ))
                    .child(local_option),
            )
            .into_element()
        }
        Showing::Unreachable => notice(
            "Your computer is out of reach",
            "This device is paired with a computer that does not answer. It may be asleep, or on another network. \
             Alton keeps trying.",
            button(Variant::Default, Size::Md, "Add another computer")
                .on_press(move || settings_open.set(Some(settings::PAIRED))),
        )
        .into_element(),
    }
}

fn filling(desk: Desk) -> Showing {
    if desk.has_sessions() { Showing::Sessions } else { showing(desk.current()) }
}

fn column(
    desk: Desk,
    field: LineField,
    finder: ElementRef,
    bars: Option<Bars>,
    gh: github::Open,
    composing: Signal<bool>,
    settings_open: Open,
) -> impl IntoElement {
    let host = computed(move || desk.current());
    let open = computed(move || desk.current().shown_page());
    let filling = computed(move || filling(desk));
    let welcoming = computed(move || settings::welcome_step(desk));
    let list = dynamic(move || {
        if let Some(step) = welcoming.get() {
            return untracked(|| settings::welcome(desk, step, settings_open));
        }
        let now = filling.get();
        if now == Showing::Sessions {
            return untracked(|| {
                let (groups, folds) = inbox(desk);
                let head = if bars.is_some() {
                    quiet_head(desk, finder).into_element()
                } else {
                    let search = search_head(desk, finder);
                    let quota = when(
                        move || desk.searching().is_none() && desk.prefs().quota_strip(),
                        move || view().pb_1().child(agents_quota(desk, false)),
                    );
                    view().gap_1p5().child(search).child(quota).into_element()
                };
                column_list(head, groups, folds).into_element()
            });
        }
        let host = host.get();
        untracked(|| nothing(desk, host, field, composing, settings_open, now))
    });
    #[derive(Clone, PartialEq)]
    #[allow(clippy::large_enum_variant)]
    enum Page {
        Opened(Host, ShownPage),
        Composing,
    }
    let page = computed(move || match open.get() {
        Some(shown) => Some(Page::Opened(host.get(), shown)),
        None if bars.is_some() && composing.get() => Some(Page::Composing),
        None => None,
    });
    let stage = desk.stage();
    let collapse_sheet = move || {
        if untracked(|| stage.is_open()) {
            stage.close();
            if !is_desktop() {
                dismiss_keyboard();
            }
        }
    };
    let session = dynamic(move || {
        let target = page.get();
        untracked(|| match target {
            Some(Page::Opened(host, shown)) => {
                let key = shown.key(host);
                let id = page_session_id(host, shown);
                let bar = bars.map(|bars| bars.session(host, move || id.get()));
                Some(
                    stacked(key, bar, move || back_to_list(host), opened(desk, host, id, field, gh))
                        .pop_on_back(move || !is_desktop() && !stage.is_open())
                        .on_back_press(collapse_sheet),
                )
            }
            Some(Page::Composing) => {
                let bar = bars.map(Bars::composing);
                Some(
                    stacked("new-session", bar, move || stop_composing(composing), start(desk, field))
                        .pop_on_back(move || !is_desktop() && !stage.is_open())
                        .on_back_press(collapse_sheet),
                )
            }
            None => None,
        })
    });
    stack(stacked("under", bars.map(Bars::list), || {}, list), session)
}

/// How many projects the start page offers, the latest used first: the rest are under All
/// projects.
const RECENT: usize = 5;

/// How long the start page takes what comes in before its projects keep their places.
const SETTLES: std::time::Duration = std::time::Duration::from_secs(2);

/// Whether the list of where to work is open, from its chip or from All projects.
#[derive(Clone, Copy)]
struct WhereListed(Signal<bool>);

impl WhereListed {
    fn signal(self) -> Signal<bool> {
        self.0
    }
}

/// `ranked` in the order `kept` already shows, so that using a project while the page shows moves
/// none; one new comes after the one shown ranked just above it, or first. `kept` becomes what is
/// shown.
fn keep_order<T, K: PartialEq>(kept: &mut Vec<K>, ranked: Vec<T>, key: impl Fn(&T) -> K) -> Vec<T> {
    let (mut first, mut known) = (Vec::new(), Vec::<(usize, T, Vec<T>)>::new());
    for one in ranked {
        match (kept.iter().position(|seen| *seen == key(&one)), known.last_mut()) {
            (Some(at), _) => known.push((at, one, Vec::new())),
            (None, Some((_, _, after))) => after.push(one),
            (None, None) => first.push(one),
        }
    }
    known.sort_by_key(|(at, ..)| *at);
    first.extend(known.into_iter().flat_map(|(_, one, after)| std::iter::once(one).chain(after)));
    *kept = first.iter().map(&key).collect();
    first
}

fn shortcut_hint() -> &'static str {
    if os() == nsh_core::platform::Os::MacOs {
        "\u{2318}0 for Just chat \u{00b7} \u{2318}1 to \u{2318}5 picks a project"
    } else {
        "Ctrl+0 for Just chat \u{00b7} Ctrl+1 to Ctrl+5 picks a project"
    }
}

fn start(desk: Desk, field: LineField) -> impl IntoElement {
    let kept = std::cell::RefCell::new(Vec::new());
    // While what the computers know comes in, the projects go as ranked; then they keep their
    // places, so that sessions working elsewhere move none under the pointer.
    let settling = signal(true);
    set_timeout(SETTLES, move || {
        let _ = settling.try_set(false);
    });
    let recent = computed(move || {
        let ranked = desk.recent_projects();
        let unheard = desk.hosts().into_iter().any(|host| host.connected() && !host.sessions_heard());
        if settling.get() || unheard {
            kept.borrow_mut().clear();
        }
        let shown = keep_order(&mut kept.borrow_mut(), ranked, |(host, project, _)| (host.key(), project.id.clone()));
        shown.into_iter().take(RECENT).collect::<Vec<_>>()
    });
    let pick = move |there: Host, project: &ProjectId| {
        desk.start_in(&there, project);
        field.focus();
    };
    let choose_chat = move || {
        let here = desk.current();
        if !here.connected()
            && let Some(online) = desk.hosts().into_iter().find(Host::connected)
        {
            desk.work_on(&online);
        } else {
            here.work_in_no_folder();
        }
        field.focus();
    };
    let looked = std::cell::Cell::new(false);
    effect(move || {
        if looked.get() {
            return;
        }
        let here = desk.current();
        if !here.chose_none() && !here.chosen_used() {
            return looked.set(true);
        }
        let list = recent.get();
        if here.connected() {
            if !here.sessions_heard() {
                return;
            }
            if let Some((_, latest, _)) = list.iter().find(|(there, ..)| *there == here) {
                looked.set(true);
                let id = latest.id.clone();
                untracked(|| here.work_in(&id));
            }
        } else if let Some((there, latest, _)) = list.into_iter().find(|(there, ..)| there.connected()) {
            if !there.sessions_heard() {
                return;
            }
            looked.set(true);
            untracked(|| desk.start_in(&there, &latest.id));
        }
    });
    let desktop = is_desktop();
    if desktop {
        let first = KeyOptions { over_focused: true.into(), ..KeyOptions::default() };
        on_key_with("mod+0", first, move |_| choose_chat());
        for at in 0..RECENT {
            on_key_with(&format!("mod+{}", at + 1), first, move |_| {
                if let Some((there, project, _)) = recent.get_untracked().get(at) {
                    pick(*there, &project.id);
                }
            });
        }
    }
    let project = move |known: ReadSignal<(Host, alton_proto::Project, u64)>| {
        let (there, project, _) = known.get_untracked();
        let (id, name) = (project.id.clone(), SharedString::from(project.name.clone()));
        let computer = on_computer(desk, there).map(|computer| note(computer).number_of_lines(1).flex_shrink_0());
        let path = path_line(there.written(&project.path)).flex_shrink(1.0);
        let under = view().flex_row().items_center().gap_1p5().min_w(px(0.0)).child(computer).child(path);
        let used = move || {
            let at = known.with(|known| known.2);
            if at == 0 { SharedString::from("") } else { SharedString::from(timeline::brief(there.now_ms(), at)) }
        };
        let ago = note(used).number_of_lines(1).tabular_nums();
        let picked = {
            let id = id.clone();
            move || desk.current() == there && there.works_in(&id)
        };
        let picked = computed(picked);
        picked_tile_row(project_mark(&name, TILE), name.clone(), under, ago, move || picked.get())
            .accessibility_label(SharedString::from(format!("Work in {name}")))
            .on_press(move || pick(there, &id))
    };
    let pinned = computed(move || {
        let here = desk.current();
        if here.chose_none() {
            return None;
        }
        let active = here.projects().into_iter().find(|(_, ticked)| *ticked).map(|(p, _)| p)?;
        let in_recent = recent.with(|list| list.iter().any(|(h, p, _)| *h == here && p.id == active.id));
        if in_recent {
            return None;
        }
        let used = desk
            .recent_projects()
            .into_iter()
            .find(|(h, p, _)| *h == here && p.id == active.id)
            .map(|(_, _, at)| at)
            .unwrap_or(0);
        Some((here, active, used))
    });
    let key = |(host, project, _): &(Host, alton_proto::Project, u64)| (host.key(), project.id.clone());
    let all = move || desk.projects().len();
    let more = move || SharedString::from(format!("All projects ({})", all()));
    let where_listed = use_context::<WhereListed>();
    let open_all = move || {
        if let Some(WhereListed(listed)) = where_listed {
            listed.set(true);
        }
    };
    let folderless = move || desk.current().chose_none();
    let listed = move || {
        let head = label("Where to run", Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground);
        let chat_under = note("General assistant, no folder").number_of_lines(1);
        let chat_key = desktop.then(|| {
            let shortcut = if os() == nsh_core::platform::Os::MacOs { "\u{2318}0" } else { "Ctrl+0" };
            note(shortcut).number_of_lines(1)
        });
        let just_chat =
            picked_tile_row(glyph_tile(Icon::Chat), "Just chat", chat_under, view().child(chat_key), folderless)
                .accessibility_label("Just chat, no folder")
                .on_press(choose_chat);
        let pinned_row = dynamic(move || pinned.get().map(|entry| project(signal(entry).read_only()).into_element()));
        let rows = view()
            .gap_0p5()
            .child(just_chat)
            .child(view().px_2().py_0p5().child(rule()))
            .child(each(move || recent.get(), key, move |known, _| project(known)))
            .child(pinned_row);
        let listed = listing_with(head, more, move || all() > RECENT, open_all, rows);
        let hint = desktop.then(|| note(shortcut_hint()).text_center().px_2p5());
        view().gap_3().child(listed).child(hint)
    };
    let listed = view().child(when(move || !recent.with(Vec::is_empty), listed));
    if panes() {
        home_around_line("Say what you want", listed).into_element()
    } else {
        home("Say what you want", listed).into_element()
    }
}

fn pane(
    desk: Desk,
    field: LineField,
    gh: github::Open,
    composing: Signal<bool>,
    settings_open: Open,
) -> impl IntoElement {
    #[derive(Clone, PartialEq)]
    enum Pane {
        Opened(Host, ShownPage),
        Welcome(&'static str),
        Start,
        Nothing(Host, Showing),
    }
    let shown = computed(move || {
        let host = desk.current();
        if let Some(page) = host.shown_page() {
            return Pane::Opened(host, page);
        }
        if let Some(step) = settings::welcome_step(desk) {
            return Pane::Welcome(step);
        }
        match showing(host) {
            Showing::Sessions | Showing::Nothing if desk.has_sessions() || !desk.projects().is_empty() => Pane::Start,
            other => Pane::Nothing(host, other),
        }
    });
    dynamic(move || {
        let shown = shown.get();
        untracked(|| match shown {
            Pane::Opened(host, page) => {
                let id = page_session_id(host, page);
                opened(desk, host, id, field, gh).into_element()
            }
            Pane::Welcome(step) => settings::welcome(desk, step, settings_open),
            Pane::Start => start(desk, field).into_element(),
            Pane::Nothing(host, other) => nothing(desk, host, field, composing, settings_open, other),
        })
    })
}

fn screen(desk: Desk, open: Open, ways: Ways) -> impl IntoElement {
    leave_room_underneath();
    provide_context(WhereListed(signal(false)));
    let field = LineField::default();
    effect(move || desk.set_asked(field.asked()));
    let finder = element_ref();
    let host = move || desk.current();
    let trouble = when(move || desk.trouble().is_some(), move || toast(move || desk.trouble().unwrap_or_default()));
    let going = move || {
        host()
            .open_session()
            .is_some_and(|session| matches!(session.state, SessionState::Running | SessionState::Waiting))
    };
    let speaks_to = computed(move || desk.current());
    let terminal_host: Signal<Option<Host>> = signal(None);
    let active_terminal = computed(move || terminal_host.get().unwrap_or_else(|| desk.current()));
    let right_stage = desk.stage();
    effect(move || {
        let _ = speaks_to.get();
        untracked(|| {
            if let Some(picked) = terminal_host.get_untracked()
                && !right_stage.is_surface_open(&SurfaceId::terminal())
            {
                let _ = picked;
                terminal_host.set(None);
            }
        });
    });
    let pick_terminal_host = move |target: Host| {
        let prev = active_terminal.get_untracked();
        if prev != target {
            terminal_host.set(Some(target));
            right_stage.open(SurfaceId::terminal());
        }
    };
    // Reveal Terminal in the Stage whenever a host starts a command (`run`) or agent `sign_in`.
    let seen_reveals = stored(std::collections::HashMap::<String, u64>::new());
    effect(move || {
        let hosts = desk.hosts();
        let ticks: Vec<(Host, String, u64)> =
            hosts.into_iter().map(|h| (h, h.key().to_string(), h.shells().reveal_tick())).collect();
        untracked(|| {
            let mut reveal = None;
            seen_reveals.with(|map| {
                for (host, key, tick) in ticks {
                    let prev = map.insert(key, tick);
                    if prev.is_some_and(|p| p != tick) {
                        reveal = Some(host);
                    }
                }
            });
            if let Some(host) = reveal {
                if host != desk.current() {
                    terminal_host.set(Some(host));
                } else {
                    terminal_host.set(None);
                }
                right_stage.open(SurfaceId::terminal());
            }
        });
    });
    let visit_terminal_session = move |session: &SessionId| {
        let host = active_terminal.get_untracked();
        desk.open(host.place().home(), session);
    };
    let quote_from_terminal = move |quote: Quote| {
        desk.quote(quote);
        if is_desktop() {
            field.focus();
        }
    };
    right_stage.register(terminal::TerminalSurface::new(
        desk,
        active_terminal,
        pick_terminal_host,
        visit_terminal_session,
        quote_from_terminal,
    ));
    right_stage.register(simulator::SimulatorSurface::new(desk));
    right_stage.register(beside::SessionSurface::new(desk, ways.gh));
    right_stage.register(file::FileSurface::new(desk));
    right_stage.register(github::GitHubSurface::new(desk, ways.gh));
    right_stage.register(review::PlanSurface::new(desk));
    right_stage.register(changes::ChangesSurface::new(desk));
    right_stage.register(files::HandedFilesSurface::new(desk));
    right_stage.register(crate::screens::preview::PreviewSurface::new(desk));
    provide_context(desk);
    provide_context(right_stage);
    provide_context(QuoteCover::new(move || ways.covered()));
    stage::controller(desk);
    canvas::sync_canvases(desk);
    crate::screens::preview::sync_preview(desk);
    let composing = ways.composing;
    let quota = ways.quota;
    let (phone, bars) =
        (!panes() && !is_desktop(), Bars { desk, field, open, gh: ways.gh, composing, quota, terminal_host });
    if !phone {
        composing.set(false);
        quota.set(false);
    } else {
        effect(move || {
            let host = desk.current();
            if host.shown_session().is_some() || !host.has_host() {
                composing.set(false);
            }
        });
    }
    let listening = signal(false);
    let starting = signal(false);
    let voice_level = signal(0.0_f32);
    cleanup(move || {
        if listening.get_untracked() || starting.get_untracked() {
            listening.set(false);
            starting.set(false);
            voice_level.set(0.0);
            voice::stop();
        }
    });
    let welcoming =
        move || host().shown_session().is_none() && !composing.get() && settings::welcome_step(desk).is_some();
    let show_line =
        move || host().has_host() && !welcoming() && (!phone || host().shown_session().is_some() || composing.get());
    let line = when(show_line, move || {
        let on_talk: Option<Box<dyn Fn()>> = voice::available().then(|| {
            Box::new(move || {
                if listening.get_untracked() || starting.get_untracked() {
                    listening.set(false);
                    starting.set(false);
                    voice_level.set(0.0);
                    voice::stop();
                    return;
                }
                let prefix = desk.draft().get_untracked();
                match voice::start() {
                    Ok(mut events) => {
                        starting.set(true);
                        voice_level.set(0.0);
                        let draft = desk.draft();
                        spawn(async move {
                            while let Some(event) = events.recv().await {
                                match event {
                                    voice::Event::Started => {
                                        starting.set(false);
                                        listening.set(true);
                                    }
                                    voice::Event::Level(level) => {
                                        if listening.get_untracked() {
                                            voice_level.set(level);
                                        }
                                    }
                                    voice::Event::Partial(spoken) => {
                                        if listening.get_untracked() {
                                            draft.set(voice::merge_dictation(&prefix, &spoken));
                                        }
                                    }
                                    voice::Event::Final(spoken) => {
                                        draft.set(voice::merge_dictation(&prefix, &spoken));
                                        listening.set(false);
                                        starting.set(false);
                                        voice_level.set(0.0);
                                        break;
                                    }
                                    voice::Event::Stopped => {
                                        listening.set(false);
                                        starting.set(false);
                                        voice_level.set(0.0);
                                        break;
                                    }
                                    voice::Event::Error(why) => {
                                        listening.set(false);
                                        starting.set(false);
                                        voice_level.set(0.0);
                                        host().say(why);
                                        break;
                                    }
                                }
                            }
                            listening.set(false);
                            starting.set(false);
                            voice_level.set(0.0);
                        });
                    }
                    Err(why) => host().say(why),
                }
            }) as Box<dyn Fn()>
        });
        Line {
            draft: desk.draft(),
            quotes: desk.quotes(),
            predicts: move || host().prediction(),
            asks: move || {
                let open = host().shown_session();
                let planned =
                    open.as_ref().and_then(|open| open.request.as_ref()).is_some_and(|asks| asks.plan.is_some());
                placeholder(desk.quotes().with(|quotes| !quotes.is_empty()), open.is_some(), going(), planned)
            },
            field,
            ready: move || host().can_send(),
            on_send: move |text: String| {
                if listening.get_untracked() || starting.get_untracked() {
                    listening.set(false);
                    starting.set(false);
                    voice_level.set(0.0);
                    voice::stop();
                }
                desk.send(text);
            },
            on_talk,
            talking: voice::available().then_some(listening),
            voice_level: voice::available().then_some(voice_level),
            stop: Some(Stop {
                going: Box::new(going),
                on_stop: Box::new(move || {
                    let host = host();
                    if let Some(session) = host.open_session() {
                        host.stop(&session.id);
                    }
                }),
            }),
            over: Some(
                view()
                    .gap_1()
                    .child(context_nudge_pill(desk))
                    .child(role_route_pill(desk))
                    .child(editing(desk))
                    .child(goes_along(desk, field))
                    .into_element(),
            ),
            has_files: Some(Box::new(move || desk.has_along())),
            on_files: Some(Box::new(move |given: Given| {
                desk.attach(given.found);
                desk.paste(given.made, given.too_large);
            })),
            on_choose_files: Some(Box::new(move || desk.choose_files())),
            takes_return: Some(Box::new(move || desk.take_offered(|offered| take_offered(desk, field, offered)))),
            naming: Some(Rc::new(Known { desk, said_in: None })),
            spell_check: Some(Rc::new(move || desk.prefs().spell_check())),
            picture_at: Some(Rc::new(move |address: &str| {
                if HandedFile::from_words(address).is_some() {
                    let host = host();
                    let open = host.open_session()?;
                    let from = host.attached_from(&open.id)?;
                    timeline::loads_at(&from, address).map(SharedString::from)
                } else {
                    Some(SharedString::from(address.to_owned()))
                }
            })),
        }
        .build(
            Some(add_menu(move || ways_to_add(host()), move |way| add(desk, way))),
            Some(agent(desk)),
            Some(scope(desk, ways.gh)),
        )
    });
    let line = view()
        .gap_2()
        .pointer_events(PointerEvents::BoxNone)
        .child(when(move || host().open_session().is_some(), move || dock(desk)))
        .child(line)
        .child(phone.then(|| bars.dock()));
    if !(is_desktop() && panes()) {
        desk.end_glance();
    }
    let over_result = QuoteCover::new(move || ways.over_result());
    let over = move |part: fn(Host) -> AnyElement| {
        dynamic(move || {
            let host = speaks_to.get();
            provide_context(over_result);
            untracked(|| part(host))
        })
    };
    let cover = view()
        .absolute()
        .inset(px(0.0))
        .pointer_events(PointerEvents::BoxNone)
        .child(when(
            move || is_desktop() && panes() && desk.side() && !beside(desk) && !right_stage.is_full(),
            move || corner_foot(desk, open, ways.gh),
        ))
        .child(dynamic(move || {
            let host = speaks_to.get();
            untracked(|| tray::sheet(host, ways.gh).into_element())
        }))
        .child(dynamic(move || {
            let host = speaks_to.get();
            provide_context(over_result);
            untracked(|| github::screen(host, ways.gh).into_element())
        }))
        .child(over(|host| background::background(host).into_element()))
        .child(dynamic(move || {
            let host = speaks_to.get();
            untracked(|| looked_at(host, field).into_element())
        }))
        .child((!panes()).then(|| stage::sheet(desk, field)))
        .child(looking::screen(desk))
        .child(when(move || quota.get(), move || agents_quota_sheet(desk, move || quota.set(false))))
        .child(settings::settings(desk, open))
        .child(palette::screen(
            ways.palette,
            palette::Actions { desk, field, settings: open, gh: ways.gh, composing, terminal_host },
        ));
    terminal::toggle_keys(
        right_stage,
        move || active_terminal.get().shells(),
        move || {
            let h = active_terminal.get();
            if h == desk.current() { h.shell_start() } else { crate::terminal::Start::default() }
        },
        field,
    );
    if is_desktop() {
        let escape = KeyOptions { when: When::NotEditing, pass_through: true, ..KeyOptions::default() };
        on_key_with("escape", escape, move |_| ways.escape());
        let covered_open = computed(move || ways.covered());
        effect(move || {
            if covered_open.get() {
                untracked(|| {
                    let close = KeyOptions { when: When::NotEditing, ..KeyOptions::default() };
                    on_key_with("escape", close, move |_| ways.escape());
                });
            }
        });
        let settings_open = computed(move || open.with(Option::is_some));
        effect(move || {
            if settings_open.get() {
                untracked(|| {
                    let close = KeyOptions { when: When::NotEditing, ..KeyOptions::default() };
                    on_key_with("escape", close, move |_| ways.escape());
                });
            }
        });
        let prev_overlays = std::cell::Cell::new(0_u16);
        effect(move || {
            let now = ways.non_palette_overlays();
            let opened = now & !prev_overlays.replace(now);
            if opened != 0 {
                dismiss_keyboard();
            }
        });
        let first = KeyOptions { over_focused: true.into(), ..KeyOptions::default() };
        on_key_with("mod+f", first, move |_| {
            if desk.has_sessions() || beside(desk) {
                open_search(desk, finder);
            }
        });
        on_key_with("mod+n", first, move |_| {
            if untracked(|| desk.current().has_host() && !ways.over()) {
                new_session(desk, field, composing);
            }
        });
        on_key_with("mod+shift+p", first, move |_| {
            ways.palette.set(Some(palette::Mode::All));
        });
        on_key_with("mod+k", first, move |_| {
            ways.palette.set(Some(palette::Mode::Sessions));
        });
        if panes() {
            on_key_with("mod+shift+\\", first, move |_| desk.glance());
        }
        let was = std::cell::Cell::new(false);
        effect(move || {
            let covered = ways.covered() || right_stage.is_full();
            if was.replace(covered) != covered {
                field.covered(covered);
            }
        });
    }
    let stage_full = move || right_stage.is_full() && !desk.glancing();
    if panes() && !is_desktop() {
        let (groups, folds) = inbox(desk);
        let foot =
            view().flex_1().gap_2().child(agents_quota(desk, true)).child(agents_update(desk)).child(bars.side_dock());
        let list = side_list(quiet_head(desk, finder), groups, folds, foot);
        let side = stacked("side", Some(bars.side()), || {}, list);
        let pane = stacked("pane", Some(bars.pane()), || {}, pane(desk, field, ways.gh, composing, open));
        let (side, pane) = (stack(side, None::<View>), stack(pane, None::<View>));
        let top = Top::<View>::System;
        let docked_stage = stage::docked(desk, move || beside(desk), field);
        let swipes = PaneSwipes {
            on_hide_side: Some(Rc::new(move || {
                if untracked(|| beside(desk)) {
                    desk.toggle_side();
                }
            })),
            on_show_side: Some(Rc::new(move || {
                if !untracked(|| beside(desk)) {
                    desk.toggle_side();
                }
            })),
            on_open_stage: Some(Rc::new(move || {
                let _ = desk.stage().reopen_last();
            })),
            stage_open: Some(Rc::new(move || desk.stage().is_open())),
        };
        frame_with_swipes(top, side, pane, move || beside(desk), docked_stage, stage_full, trouble, line, cover, swipes)
    } else if panes() {
        let bar = top(desk, field, open, ways, finder, terminal_host);
        let pane = glance::over(desk, pane(desk, field, ways.gh, composing, open));
        let (groups, folds) = inbox(desk);
        let side = side_list(side_head(desk, finder), groups, folds, side_foot(desk, open, ways.gh));
        let line = steps_aside(move || desk.glancing(), line);
        let docked_stage = stage::docked(desk, move || beside(desk), field);
        frame(Top::Own(bar), side, pane, move || beside(desk), docked_stage, stage_full, trouble, line, cover)
    } else if is_desktop() {
        let bar = top(desk, field, open, ways, finder, terminal_host);
        frame(
            Top::Own(bar),
            column(desk, field, finder, None, ways.gh, composing, open),
            None::<View>,
            || true,
            None::<View>,
            || false,
            trouble,
            line,
            cover,
        )
    } else {
        let top = Top::<View>::System;
        frame(
            top,
            column(desk, field, finder, Some(bars), ways.gh, composing, open),
            None::<View>,
            || true,
            None::<View>,
            || false,
            trouble,
            line,
            cover,
        )
    }
}

pub(crate) fn sessions(desk: Desk) -> impl IntoElement {
    let open: Open = signal(None);
    let gh = github::Open::new(desk);
    provide_context(OpenLink(Rc::new(move |url, message, modifiers| {
        let host = desk.current();
        let session = host.open_session().map(|session| session.id);
        open_session_link(desk, host, session, url, message, modifiers)
    })));
    let ways = Ways {
        desk,
        open,
        gh,
        history: History::start(desk),
        composing: signal(false),
        quota: signal(false),
        palette: signal(None),
    };
    effect(move || {
        if let Some(section) = desk.take_settings_request() {
            open.set(Some(section.unwrap_or_else(|| settings::first(desk))));
        }
    });
    effect(move || {
        if desk.take_quota_request() {
            ways.quota.set(true);
        }
    });
    if is_desktop() {
        let first = KeyOptions { over_focused: true.into(), ..KeyOptions::default() };
        on_key_with("mod+,", first, move |_| open.set(Some(settings::first(desk))));
        let mut keys = vec![("mod+[", Go::Back), ("mod+]", Go::Forward)];
        if os() != nsh_core::platform::Os::MacOs {
            keys.extend([("alt+left", Go::Back), ("alt+right", Go::Forward)]);
        }
        for (key, go) in keys {
            on_key_with(key, first, move |_| ways.go(go));
        }
    } else {
        on_back_press(move || ways.takes_back());
        let prev_overlays = std::cell::Cell::new(0_u16);
        effect(move || {
            let now = ways.non_palette_overlays();
            let opened = now & !prev_overlays.replace(now);
            if opened != 0 {
                dismiss_keyboard();
            }
        });
    }
    let whole = view().relative().flex_1().test_id("screen");
    let whole = match is_desktop() {
        true => whole.on_mouse_up(move |up: &MouseEvent| match up.button {
            Some(MouseButton::Back) => ways.go(Go::Back),
            Some(MouseButton::Forward) => ways.go(Go::Forward),
            _ => {}
        }),
        false => whole,
    };
    let glow = border_glow(
        move || {
            let hosts: Vec<HostGlowInput> = desk
                .hosts()
                .into_iter()
                .map(|host| HostGlowInput {
                    home: host.place().home().to_path_buf(),
                    computer_name: host.computer_name(),
                    elsewhere: host.elsewhere(),
                    activity: host.activity(),
                })
                .collect();
            resolve_glow(&hosts, desk.several())
        },
        move |home, id| desk.open(&home, &id),
    );
    whole.child(for_form(move || screen(desk, open, ways))).child(glow)
}

fn open_session_link(
    desk: Desk,
    host: Host,
    session: Option<SessionId>,
    url: &str,
    message: Option<&str>,
    modifiers: Modifiers,
) -> bool {
    let browser = if matches!(os(), nsh_core::platform::Os::Ios | nsh_core::platform::Os::MacOs) {
        modifiers.cmd
    } else {
        modifiers.ctrl || modifiers.cmd
    };
    if file::is_file_link(url) {
        if let Some(session) = session {
            if browser && !host.elsewhere() {
                host.open_file(&session, url);
            } else if browser && host.elsewhere() && is_desktop() {
                desk.open_remote_path(host, &session, url, None, None);
            } else {
                desk.open_file_in_stage(host, &session, url);
            }
            return true;
        }
        return false;
    }
    preview::handle_localhost_link(desk, host, session, url, message)
}

#[cfg(test)]
mod tests;
