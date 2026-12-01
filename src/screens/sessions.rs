use std::rc::Rc;

use gannet_client::Link;
use gannet_proto::{
    AgentCommand, Base, Branching, CiState, HandedFile, PatchedTurn, PrOffer, ProjectId, SessionId, SessionState,
    SessionSummary,
};
use nsh_base::{DiffLayout, diff_view};
use nsh_core::{keymap::When, prelude::*};

use super::{
    background, github,
    history::{Go, History},
    looking, notices, requests, review,
    settings::{self, Open},
    simulator, terminal, tray,
};
use crate::{
    desk::{self, Desk, Folds, Listed, Offered},
    host::{Host, Saved, this_device},
    scanner::scans,
    timeline::{self, Block, Going, brief, is_picture},
    ui::{
        Act, Adding, AgentMenu, Along, BarButton, BranchChoice, BranchMenu, Choosable, Choosing, Computer, Face,
        FolderBrowser, Given, Icon, Line, LineField, Listing, Named, Offer, PageBar, Pick, Place, SessionRow, Sessions,
        Shot, Shown, Size, Stop, TILE, Taker, Tone, Top, Updates, Variant, Waiting, WherePicker, add_menu, along_row,
        away_mark, bar, button, column_list, compact, feed, fold, following, foot_icon_button, for_form, frame,
        github_chip, group, history, home, leave_room_underneath, list_head, listed as named_row, listing, note,
        notice, offer_card, offer_list, offering, open_in, pairing, panels_hang, panes, path_line, pick, picture,
        pictures, place_mark, project_mark, quoted, result_frame, row, row_button, search_field, segmented, side_list,
        side_search, small_icon_button, stack, stacked, suggestion, tile_row, toast, todos_card, unfolded,
        update_button, waiting, waiting_icon_button, waiting_list, way_button, where_chip, worktree_check,
    },
};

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

/// What a row says of a session's time: how long its turn has run, that it needs the person, or
/// how long ago it finished.
fn when_line(session: &SessionSummary, now_ms: f64) -> SharedString {
    match session.state {
        SessionState::Running if session.since_ms == 0 => SharedString::default(),
        SessionState::Running => brief(now_ms, session.since_ms).into(),
        SessionState::Waiting => "Needs you".into(),
        SessionState::Done | SessionState::Stopped if timeline::in_background(session) > 0 => {
            "In the background".into()
        }
        SessionState::Done | SessionState::Stopped => brief(now_ms, session.updated_ms).into(),
    }
}

fn shown_state(session: &SessionSummary) -> SessionState {
    match session.state {
        SessionState::Done | SessionState::Stopped if timeline::in_background(session) > 0 => SessionState::Running,
        state => state,
    }
}

fn projects_line(projects: &[String]) -> SharedString {
    if projects.is_empty() { "No folder".into() } else { projects.join(" · ").into() }
}

/// What the bar over the open session calls it on a computer or a tablet: the folder its agent
/// runs in, then its title (`Leaflet/Bump MyGo`). One in no folder goes by its title alone.
fn bar_title(session: &SessionSummary) -> SharedString {
    match session.projects.first() {
        Some(folder) => format!("{folder}/{}", session.title).into(),
        None => session.title.clone().into(),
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
}

impl Ways {
    fn covered(&self) -> bool {
        let host = self.desk.current();
        let over = host.shown().is_some() || host.files().is_some() || host.background().is_some();
        let over = over || host.reviewed().is_some() || host.tray().is_some() || self.gh.with(Option::is_some);
        self.open.with(Option::is_some) || over || host.pictures().is_some() || host.looking().is_some()
    }

    fn can(&self, go: Go) -> bool {
        match (go, self.covered()) {
            (Go::Back, true) => true,
            (Go::Forward, true) => false,
            (_, false) => self.history.can(go),
        }
    }

    fn go(&self, go: Go) {
        if !untracked(|| self.covered()) {
            return self.history.go(go);
        }
        if go == Go::Forward {
            return;
        }
        if self.open.with_untracked(Option::is_some) {
            return settings::back(self.open);
        }
        let host = self.desk.current();
        if untracked(|| host.pictures().is_some()) {
            return host.close_pictures();
        }
        batch(|| {
            host.close_tray();
            github::close(host, self.gh);
            host.close_result();
            host.close_plan();
            host.close_files();
            host.close_background();
            host.stop_looking();
        });
    }

    fn leave(&self) {
        if untracked(|| self.covered()) {
            return self.go(Go::Back);
        }
        self.desk.current().close_session();
    }

    fn escape(&self) {
        if !panes() || untracked(|| self.covered()) {
            self.leave();
        }
    }

    fn takes_back(&self) -> bool {
        let (covered, open, searching) = untracked(|| {
            (self.covered(), self.desk.current().open_session().is_some(), self.desk.searching().is_some())
        });
        if covered || (panes() && open) {
            self.leave();
        } else if searching && !open {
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

fn top(desk: Desk, field: LineField, open: Open, ways: Ways, finder: ElementRef) -> impl IntoElement {
    let host = move || desk.current();
    let title = move || match host().open_session() {
        _ if !host().connected() => SharedString::default(),
        Some(session) => bar_title(&session),
        None => "Gannet".into(),
    };
    let toggle = panes().then(|| {
        let name = move || {
            SharedString::from(if desk.side() { "Hide the list of sessions" } else { "Show the list of sessions" })
        };
        small_icon_button(Icon::Sidebar, name).mr_1().on_press(move || desk.toggle_side())
    });
    let way = move |go: Go, glyph: Icon, name: &'static str| {
        way_button(glyph, name, move || ways.can(go)).on_press(move || ways.go(go))
    };
    let (back, forward) = (way(Go::Back, Icon::ChevronLeft, "Back"), way(Go::Forward, Icon::ChevronRight, "Forward"));
    let arrows = view().flex_row().items_center().mr_1().child(back).child(forward);
    let starts = when(
        move || !beside(desk),
        move || {
            let search = when(
                move || desk.has_sessions(),
                move || {
                    let named = || "Search sessions".into();
                    small_icon_button(Icon::Search, named).on_press(move || open_search(desk, finder))
                },
            );
            view().flex_row().items_center().gap_0p5().mr_1().child(new_button(desk, field)).child(search)
        },
    );
    let screen = when(
        move || shows_screen(host()),
        move || {
            let name = move || screen_name(host());
            waiting_icon_button(Icon::Screen, name, move || host().asking()).on_press(move || host().look_at_screen())
        },
    );
    let gear = (!panes()).then(|| {
        small_icon_button(Icon::Settings, || "Settings".into()).on_press(move || open.set(Some(settings::first(desk))))
    });
    let away = move || away(desk);
    let away = when(move || !away().is_empty(), move || away_mark(away));
    let lead = view().flex_row().items_center().min_w(px(0.0)).child(toggle).child(arrows).child(starts).child(away);
    let tools = panels_hang().then(|| tools(desk, field));
    let results = tray::button(host, ways.gh);
    let trail = view().flex_row().items_center().gap_0p5().child(results).child(tools).child(screen).child(gear);
    bar(lead, title, move || host().open_session().is_none(), trail)
}

/// The tools that open the terminal and the simulator of the computer spoken to
/// (see [`panels_hang`] for where they sit).
fn tools(desk: Desk, field: LineField) -> impl IntoElement {
    let speaks_to = computed(move || desk.current());
    let terminal = dynamic(move || {
        let host = speaks_to.get();
        untracked(|| terminal::button(host.shells(), move || host.shell_start(), field).into_element())
    });
    let simulator = dynamic(move || {
        let host = speaks_to.get();
        untracked(|| simulator::button(host.simulators()).into_element())
    });
    view().flex_row().items_center().child(simulator).child(terminal)
}

fn new_session(desk: Desk, field: LineField) {
    desk.current().close_session();
    field.focus();
}

/// New session, on a computer: at the top of the list beside the open session, or in the bar while
/// that list is away.
fn new_button(desk: Desk, field: LineField) -> impl IntoElement {
    when(
        move || desk.current().has_host(),
        move || small_icon_button(Icon::Compose, || "New session".into()).on_press(move || new_session(desk, field)),
    )
}

fn shows_screen(host: Host) -> bool {
    host.elsewhere() && host.connected() && host.shows_screen()
}

fn screen_name(host: Host) -> SharedString {
    SharedString::from(if host.asking() { "Screen: its system is asking" } else { "Screen" })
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

/// What the system's bar over the list and over a session holds (phones).
#[derive(Clone, Copy)]
struct Bars {
    desk: Desk,
    field: LineField,
    open: Open,
    finder: ElementRef,
}

impl Bars {
    fn new_session(self) -> BarButton {
        let Self { desk, field, .. } = self;
        BarButton::new(
            "new-session",
            Icon::Compose,
            "square.and.pencil",
            || "New session".into(),
            move || new_session(desk, field),
        )
        .shown_when(move || desk.current().has_host())
    }

    fn screen(self) -> BarButton {
        let host = move || self.desk.current();
        BarButton::new(
            "look-at-screen",
            Icon::Screen,
            "display",
            move || screen_name(host()),
            move || host().look_at_screen(),
        )
        .shown_when(move || shows_screen(host()))
        .waiting(move || host().asking(), "display.trianglebadge.exclamationmark")
    }

    fn settings(self) -> BarButton {
        let Self { desk, open, .. } = self;
        let first = move || open.set(Some(settings::first(desk)));
        BarButton::new("open-settings", Icon::Settings, "gearshape", || "Settings".into(), first)
    }

    fn search(self) -> BarButton {
        let Self { desk, finder, .. } = self;
        let named = || "Search sessions".into();
        BarButton::new("search-sessions", Icon::Search, "magnifyingglass", named, move || open_search(desk, finder))
            .shown_when(move || desk.has_sessions())
    }

    fn sessions(self, trail: impl IntoIterator<Item = BarButton>) -> PageBar {
        let desk = self.desk;
        let title = move || match away(desk) {
            _ if !desk.current().has_host() => SharedString::default(),
            away if !away.is_empty() => away,
            _ => "Sessions".into(),
        };
        PageBar::new(title).lead(self.settings()).trail(trail)
    }

    fn list(self) -> PageBar {
        self.sessions([self.screen(), self.search(), self.new_session()])
    }

    /// The sessions beside the open one (tablets), whose bar holds the screen.
    fn side(self) -> PageBar {
        self.sessions([self.search(), self.new_session()])
    }

    /// The open session beside the sessions (tablets): its title, the button
    /// that shows or hides the sessions, and while they are hidden what
    /// their bar holds.
    fn pane(self) -> PageBar {
        let desk = self.desk;
        let named = move || {
            SharedString::from(if desk.side() { "Hide the list of sessions" } else { "Show the list of sessions" })
        };
        let toggle =
            BarButton::new("toggle-sessions", Icon::Sidebar, "sidebar.left", named, move || desk.toggle_side());
        let title = move || match away(desk) {
            away if !away.is_empty() => away,
            _ => desk.current().open_session().as_ref().map(bar_title).unwrap_or_default(),
        };
        let hidden = move || !beside(desk);
        let new = self.new_session().shown_when(move || desk.current().has_host() && hidden());
        let open = move || {
            let host = desk.current();
            host.open_session().map(|session| (host, session.id))
        };
        let results = tray::bar_button(open);
        PageBar::new(title).lead(toggle).trail([self.screen(), results, self.settings().shown_when(hidden), new])
    }

    fn session(self, host: Host, id: SessionId) -> PageBar {
        let desk = self.desk;
        let id = stored(id);
        let title = move || match away(desk) {
            away if !away.is_empty() => away,
            _ => host.session(&id.get()).map(|session| SharedString::from(session.title)).unwrap_or_default(),
        };
        let results = tray::bar_button(move || Some((host, id.get())));
        PageBar::new(title).trail([self.screen(), results, self.new_session()])
    }
}

fn back_to_list(host: Host) {
    if !is_desktop() {
        dismiss_keyboard();
    }
    host.close_session();
}

fn beside(desk: Desk) -> bool {
    panes() && desk.side() && (desk.has_sessions() || showing(desk.current()) == Showing::Nothing)
}

fn settings_button(desk: Desk, open: Open) -> impl IntoElement {
    foot_icon_button(Icon::Settings, || "Settings".into()).on_press(move || open.set(Some(settings::first(desk))))
}

fn agents_update(desk: Desk) -> Option<impl IntoElement> {
    desk.own().map(|own| {
        let stands = move || {
            let Some(settings) = own.settings() else { return Updates::Unheard };
            let busy = settings.updating || settings.agents.iter().any(|agent| agent.installing);
            let waiting = settings.agents.iter().any(|agent| !agent.version.is_empty() && !agent.latest.is_empty());
            if busy {
                Updates::Busy
            } else if waiting {
                Updates::Waiting
            } else {
                Updates::Unheard
            }
        };
        update_button(stands, move || own.update_agents())
    })
}

fn side_foot(desk: Desk, open: Open) -> impl IntoElement {
    view()
        .flex_1()
        .flex_row()
        .items_center()
        .justify_between()
        .child(settings_button(desk, open))
        .child(agents_update(desk))
}

fn corner_foot(desk: Desk, open: Open) -> impl IntoElement {
    view()
        .absolute()
        .left(px(8.0))
        .bottom(px(8.0))
        .flex_row()
        .items_center()
        .gap_1()
        .child(settings_button(desk, open))
        .child(agents_update(desk))
}

fn gone(id: &SessionId) -> SessionSummary {
    SessionSummary {
        id: id.clone(),
        title: String::new(),
        asked: None,
        projects: Vec::new(),
        state: SessionState::Stopped,
        says: String::new(),
        updated_ms: 0,
        settled: true,
        next: None,
        request: None,
        changes: None,
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: String::new(),
        since_ms: 0,
        turns: 0,
        archived: false,
        created_ms: 0,
        tasks: Vec::new(),
        ci: None,
        forks: false,
        worktree_branch: None,
        claims: Vec::new(),
        links: Vec::new(),
        pr_watch: None,
    }
}

fn pushed_line(ci: &gannet_proto::Ci) -> SharedString {
    let short: String = ci.commit.chars().take(7).collect();
    if ci.branch.is_empty() {
        format!("Pushed {short}").into()
    } else {
        format!("Pushed {short} to {}", ci.branch).into()
    }
}

fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return if bytes == 1 { "1 byte".to_owned() } else { format!("{bytes} bytes") };
    }
    let (mut amount, mut unit) = (bytes as f64 / 1000.0, 0);
    while amount >= 1000.0 && unit + 1 < UNITS.len() {
        amount /= 1000.0;
        unit += 1;
    }
    if amount >= 100.0 { format!("{amount:.0} {}", UNITS[unit]) } else { format!("{amount:.1} {}", UNITS[unit]) }
}

fn handed(host: Host) -> impl IntoElement {
    when(
        move || host.files().is_some(),
        move || {
            let open = move || host.files();
            let files = move || open().map(|open| open.files).unwrap_or_default();
            let attached = host.files().is_some_and(|open| open.attached);
            let of = move || {
                let files = files();
                let all: u64 = files.iter().map(|file| file.bytes).sum();
                SharedString::from(match files.len() {
                    0 => String::new(),
                    1 => size(all),
                    several => format!("{several} files \u{00b7} {}", size(all)),
                })
            };
            let phone = cfg!(any(target_os = "ios", target_os = "android"));
            let file = move |file: ReadSignal<HandedFile>, _| {
                let name = stored(file.with_untracked(|file| file.name.clone()));
                let place = file.with_untracked(|file| file.place.clone());
                if !place.is_empty() {
                    let named = move || SharedString::from(name.get());
                    return named_row(Icon::Folder, named, SharedString::from(place), || false, None::<View>)
                        .into_element();
                }
                let key = stored(file.with_untracked(gannet_client::asked_by));
                let state = computed(move || host.saved(&key.get()));
                let end = dynamic(move || {
                    let state = state.get();
                    untracked(|| {
                        let says = match &state {
                            None => "Save",
                            Some(Saved::Saving) => return note("Saving\u{2026}").into_element(),
                            Some(Saved::At(_)) if phone => "Share",
                            Some(Saved::At(_)) => "Show in folder",
                            Some(Saved::Failed) => "Try again",
                        };
                        let saved = matches!(state, Some(Saved::At(_)));
                        row_button(says)
                            .accessibility_label(move || Some(SharedString::from(format!("{says} {}", name.get()))))
                            .on_press(move || if saved { host.show_saved(&key.get()) } else { host.save(&key.get()) })
                            .into_element()
                    })
                });
                let under = move || {
                    let bytes = size(file.with(|file| file.bytes));
                    SharedString::from(match state.get() {
                        Some(Saved::At(place)) => {
                            let saved = place.file_name().map(|name| name.to_string_lossy().into_owned());
                            match saved.filter(|saved| *saved != name.get()) {
                                Some(saved) => format!("{bytes} \u{00b7} saved as {saved}"),
                                None => format!("{bytes} \u{00b7} saved"),
                            }
                        }
                        _ => bytes,
                    })
                };
                let kept = move || matches!(state.get(), Some(Saved::At(_)));
                let glyph = if attached { Icon::Attach } else { Icon::File };
                let named = named_row(glyph, move || SharedString::from(name.get()), under, kept, end);
                let shown = when(
                    move || is_picture(&name.get()) && open().is_some_and(|open| open.from.is_some()),
                    move || {
                        let address = move || {
                            let from = open().and_then(|open| open.from).unwrap_or_default();
                            SharedString::from(file.with(|file| gannet_client::address(&from, file)))
                        };
                        let look = move || {
                            let from = open().and_then(|open| open.from).unwrap_or_default();
                            let pictures: Vec<(SharedString, SharedString)> = files()
                                .iter()
                                .filter(|file| file.place.is_empty() && is_picture(&file.name))
                                .map(|file| (file.name.clone().into(), gannet_client::address(&from, file).into()))
                                .collect();
                            let first =
                                pictures.iter().position(|(known, _)| known.as_ref() == name.get()).unwrap_or(0);
                            host.show_pictures(pictures, first);
                        };
                        let shown = picture(address, move || SharedString::from(name.get()));
                        let pressed = nsh_base::button()
                            .accessibility_label(move || Some(SharedString::from(format!("Look at {}", name.get()))))
                            .on_press(look)
                            .child(shown);
                        view().pb_2().child(pressed)
                    },
                );
                view().child(named).child(shown).into_element()
            };
            let known = |file: &HandedFile| {
                if file.place.is_empty() { gannet_client::asked_by(file) } else { file.place.clone() }
            };
            let to_save = move || files().into_iter().filter(|file| file.place.is_empty()).collect::<Vec<_>>();
            let waits = when(move || open().is_some_and(|open| open.from.is_none()), || waiting("Opening\u{2026}"));
            let list = feed(view().pt_3().child(each(files, known, file)));
            let body = view().flex_1().child(list).child(waits);
            let all = when(
                move || to_save().len() > 1,
                move || {
                    button(Variant::Default, Size::Sm, "Save all").on_press(move || {
                        for file in to_save() {
                            let key = gannet_client::asked_by(&file);
                            if !matches!(host.saved(&key), Some(Saved::At(_) | Saved::Saving)) {
                                host.save(&key);
                            }
                        }
                    })
                },
            );
            let (glyph, called) = if attached { (Icon::Attach, "Attached") } else { (Icon::File, "Files") };
            result_frame(glyph, called, of, move || host.close_files(), all, body)
        },
    )
}

fn looked_at(host: Host) -> impl IntoElement {
    when(
        move || host.pictures().is_some(),
        move || {
            let first = host.pictures().map_or(0, |shown| shown.first);
            let all = move || {
                let shown = host.pictures().map(|shown| shown.all).unwrap_or_default();
                shown.into_iter().map(|(name, src)| Shot { name, src }).collect::<Vec<_>>()
            };
            pictures(all, first, move || host.close_pictures())
        },
    )
}

fn result(host: Host) -> impl IntoElement {
    when(
        move || host.shown().is_some(),
        move || {
            let of = move || host.shown().and_then(|shown| host.session(&shown.session));
            let files = move || {
                of().and_then(|session| session.changes).map(|changes| tray::files_in(&changes)).unwrap_or_default()
            };
            let shown = move || host.shown();
            let places = move || {
                let openers = shown().map(|shown| shown.openers).unwrap_or_default();
                openers.into_iter().map(|opener| (opener.id.into(), opener.name.into())).collect::<Vec<_>>()
            };
            let chosen = move || shown().and_then(|shown| shown.opener).map(SharedString::from);
            let elsewhere = when(
                move || !places().is_empty(),
                move || open_in(places, chosen, move |opener: &SharedString| host.open_in(opener)),
            );
            let page = view()
                .flex_1()
                .child(when(move || host.patched().is_none(), || waiting("Opening\u{2026}")))
                .child(when(move || host.patched().is_some(), move || changed(host)));
            result_frame(Icon::Changes, "Changes", files, move || host.close_result(), elsewhere, page)
        },
    )
}

const BESIDE: &str = "beside";
const INLINE: &str = "inline";

fn changed(host: Host) -> impl IntoElement {
    let patched = computed(move || host.patched());
    let beside = move || host.side_by_side().unwrap_or(!compact());
    let turns = move || {
        let turns = patched.with(|patched| patched.as_ref().map(|patched| patched.turns.clone()).unwrap_or_default());
        let named = |(at, turn): (usize, PatchedTurn)| {
            let said = turn.said.lines().next().unwrap_or_default().to_owned();
            let name = if at == 0 { format!("Latest: {said}") } else { format!("Turn {}: {said}", turn.turn) };
            Pick { key: turn.turn.to_string().into(), name: name.into(), about: SharedString::default() }
        };
        turns.into_iter().enumerate().map(named).collect::<Vec<_>>()
    };
    let turn =
        move || patched.with(|patched| patched.as_ref().map(|patched| patched.turn.to_string()).unwrap_or_default());
    let picked = move |key: &SharedString| host.show_turn(key.parse().unwrap_or_default());
    let turn_pick =
        when(move || turns().len() > 1, move || pick(|| "Turn".into(), turns, move || turn().into(), picked));
    let ways = vec![(BESIDE, Icon::SideBySide, "Side by side"), (INLINE, Icon::Stacked, "Inline")];
    let laid = segmented(
        "How the changes are laid out",
        ways,
        move || if beside() { BESIDE } else { INLINE },
        move |way| host.lay_side_by_side(way == BESIDE),
    );
    let projects =
        move || patched.with(|patched| patched.as_ref().map(|patched| patched.projects.clone()).unwrap_or_default());
    let at = signal(0_usize);
    let place = move || {
        let all = projects();
        all.get(at.get()).or(all.first()).cloned()
    };
    let named = move || {
        projects().into_iter().enumerate().map(|(index, place)| Pick {
            key: index.to_string().into(),
            name: place.name.into(),
            about: SharedString::default(),
        })
    };
    let project_pick = when(
        move || projects().len() > 1,
        move || {
            pick(
                || "Project".into(),
                move || named().collect(),
                move || {
                    let count = projects().len();
                    let current = if at.get() < count { at.get() } else { 0 };
                    current.to_string().into()
                },
                move |key: &SharedString| at.set(key.parse().unwrap_or_default()),
            )
        },
    );
    let controls = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(turn_pick)
        .child(project_pick)
        .child(view().flex_1())
        .child(laid);
    let cut = when(
        move || place().is_some_and(|place| place.cut),
        || note("Only the start of these changes shows here: the rest is too long to show at once."),
    );
    let layout = move || if beside() { DiffLayout::Split } else { DiffLayout::Unified };
    let shown = diff_view()
        .patch(move || place().map(|place| SharedString::from(place.text)))
        .layout(layout)
        .soft_wrap(true)
        .flex_1()
        .min_h(px(0.0));
    view().flex_1().min_h(px(0.0)).gap_3().pt_3().px_4().child(controls).child(cut).child(shown)
}

fn face(host: Host, of: impl Fn() -> SessionSummary + Copy + 'static) -> impl Fn() -> Face + Copy {
    move || {
        let session = of();
        Face {
            state: shown_state(&session),
            folders: session.projects.iter().cloned().map(SharedString::from).collect(),
            id: session.id.0.clone().into(),
            title: session.title.clone().into(),
            computer: host.computer_name(),
            agent: session.agent.clone().into(),
            when: when_line(&session, host.now_ms()),
            settles: acts(&session).iter().any(|act| act.key == SETTLE),
            recedes: resting(&session) && (session.settled || session.archived),
            holds: session.claims.iter().map(|claim| claim.what.as_str()).collect::<Vec<_>>().join(", ").into(),
        }
    }
}

/// The sessions the words of a session on `host` name: those on its own computer by their id, those
/// on another by their id and that computer's name.
struct Known {
    desk: Desk,
    host: Host,
}

impl Known {
    /// The computer called `on`, or the words' own.
    fn on(&self, on: Option<&str>) -> Option<Host> {
        let Some(on) = on else { return Some(self.host) };
        let on = on.to_lowercase();
        self.desk.hosts().into_iter().find(|host| host.computer_name().to_lowercase() == on)
    }
}

impl Sessions for Known {
    fn computers(&self) -> Vec<SharedString> {
        self.desk.hosts().iter().map(Host::computer_name).collect()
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
            self.desk.open(host.place().home(), &SessionId(id.to_owned()));
        }
    }
}

fn listed(desk: Desk, host: Host, id: SessionId) -> impl IntoElement {
    let id = stored(id);
    let id = move || id.get();
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    let row = SessionRow(face(host, of)).listed(
        move || host.is_open(&id()),
        move || desk.toggle(&host, &id()),
        move || host.settle(&id()),
    );
    let act = move |key: &'static str| match key {
        SETTLE => host.settle(&id()),
        ARCHIVE => host.archive(&id(), true),
        _ => host.archive(&id(), false),
    };
    offering(row, move || acts(&of()), act)
}

const SETTLE: &str = "settle";
const ARCHIVE: &str = "archive";
const RESTORE: &str = "restore";

fn acts(session: &SessionSummary) -> Vec<Act> {
    let act = |key, name, symbol| Act { key, name, symbol };
    let archive = act(ARCHIVE, "Archive", "archivebox");
    match (session.archived, ended(session), session.settled) {
        (true, ..) => vec![act(RESTORE, "Bring back", "arrow.uturn.backward")],
        (false, true, false) => vec![act(SETTLE, "Settle", "checkmark.circle"), archive],
        (false, true, true) => vec![archive],
        (false, false, _) => Vec::new(),
    }
}

fn listed_row(desk: Desk) -> impl Fn(ReadSignal<Listed>, ReadSignal<usize>) -> AnyElement + Copy {
    move |row, _| row.with_untracked(|known| listed(desk, known.host, known.session.id.clone()).into_element())
}

fn opened(desk: Desk, host: Host, id: SessionId, field: LineField, gh: github::Open) -> impl IntoElement {
    let id = stored(id);
    let id = move || id.get();
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    let state = move || of().state;
    let live = move || matches!(state(), SessionState::Running | SessionState::Waiting);
    let blocks = computed(move || host.timeline(&of()));
    let sent_along = computed(move || of().attached.map_or(0, |attached| attached.files));
    let pictured = computed(move || host.shows_pictures(&id()));
    effect(move || {
        if sent_along.get() > 0 || pictured.get() {
            untracked(|| host.look_at_attached(&id()));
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
                requests::asks(host, session.id, request, place)
            },
        )
    };
    let offered = move |state: CiState| computed(move || of().ci.filter(|ci| ci.state == state));
    let (watch_offered, pr_offered) = (offered(CiState::Offered), offered(CiState::PrOffered));
    let ci_offer = when(
        move || watch_offered.with(Option::is_some),
        move || {
            let pushed = watch_offered.get_untracked().map(|ci| pushed_line(&ci)).unwrap_or_default();
            let watch = button(Variant::Primary, Size::Sm, "Watch CI").on_press(move || host.watch_ci(&id(), true));
            let what = "Gannet asks GitHub how its checks went, says if they fail, and offers to fix them.";
            offer_card("Watch the CI of this push?", pushed, what, watch, move || host.watch_ci(&id(), false))
        },
    );
    let pr_offer = when(
        move || pr_offered.with(Option::is_some),
        move || {
            let pushed = pr_offered.get_untracked().map(|ci| pushed_line(&ci)).unwrap_or_default();
            let open = button(Variant::Primary, Size::Sm, "Open PR").on_press(move || host.open_pr(&id(), true));
            let what = "The agent writes it. Gannet follows its checks, and settles this session once it is merged.";
            offer_card("Open a pull request for this branch?", pushed, what, open, move || host.open_pr(&id(), false))
        },
    );
    let watch_offer = computed(move || of().pr_watch.and_then(|w| w.pending_offer.map(|offer| (w.number, offer))));
    let pr_watch_offer = when(
        move || watch_offer.with(Option::is_some),
        move || {
            let Some((pr_num, offer)) = watch_offer.get_untracked() else { return view().into_element() };
            let (title, detail, what, primary_label) = match &offer {
                PrOffer::FixCi { failed, .. } => (
                    format!("CI failed on PR #{pr_num}"),
                    if failed.is_empty() { "Checks failed".to_owned() } else { failed.join(", ") },
                    "Ask the agent to inspect the failing logs, fix the issue, and push.".to_owned(),
                    "Fix CI",
                ),
                PrOffer::ResolveConflicts { base } => (
                    format!("PR #{pr_num} has merge conflicts"),
                    format!("Conflicting with {base}"),
                    "Ask the agent to merge the base branch, resolve conflicts, test, and push.".to_owned(),
                    "Resolve conflicts",
                ),
                PrOffer::AddressComments { count, preview } => (
                    if *count == 1 {
                        format!("New review comment on PR #{pr_num}")
                    } else {
                        format!("{count} new review comments on PR #{pr_num}")
                    },
                    if preview.is_empty() { format!("PR #{pr_num}") } else { preview.clone() },
                    "Ask the agent to review and address the new feedback.".to_owned(),
                    "Address comments",
                ),
                PrOffer::ChecksAwaitingApproval { checks, .. } => (
                    format!("Checks on PR #{pr_num} await approval"),
                    if checks.is_empty() { "GitHub Actions".to_owned() } else { checks.join(", ") },
                    "A maintainer needs to approve workflow runs on GitHub.".to_owned(),
                    "Open on GitHub",
                ),
                PrOffer::ReadyToMerge { pr, head_sha } => (
                    format!("PR #{pr} is ready to merge"),
                    format!("Approved \u{b7} checks passed \u{b7} {}", head_sha.get(..7).unwrap_or(head_sha)),
                    "Review and confirm merge with head-commit safety check.".to_owned(),
                    "Review & Merge",
                ),
                PrOffer::Unknown => return view().into_element(),
            };
            let act_offer = offer.clone();
            let act = button(Variant::Primary, Size::Sm, primary_label).on_press(move || {
                let session = untracked(of);
                github::act_on_offer(host, gh, &session, &act_offer);
            });
            offer_card(title, detail, what, act, move || {
                github::dismiss_offer(host, &id());
            })
            .into_element()
        },
    );
    let why = move || Some(of()).filter(|session| session.state == SessionState::Stopped).map(|session| session.says);
    let stopped = when(
        move || why().is_some_and(|why| !why.is_empty()),
        move || note(move || SharedString::from(why().unwrap_or_default())).test_id("stopped"),
    );
    let detail = view()
        .gap_4()
        .child(history(
            move || blocks.get(),
            Some(Rc::new(Known { desk, host })),
            move |quote| {
                host.ask_about(&id(), quote);
                field.focus();
            },
            move |all, first| host.show_pictures(all, first),
            move |going: Going| {
                let edits = matches!(going, Going::Edit(..));
                host.go_back(going);
                if edits {
                    field.focus();
                }
            },
            move |command| host.run(&id(), command),
            move |plan| host.read_plan(&id(), plan),
        ))
        .child(stopped)
        .child(request())
        .child(ci_offer)
        .child(pr_offer)
        .child(pr_watch_offer)
        .child(queued(host, id, live));
    following(unfolded(detail), sent, live)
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
                move || row(button(Variant::Default, Size::Sm, "Send now").on_press(move || host.release(&id()))),
            );
            waiting_list(heading, held, move |key: &SharedString| host.withdraw(&id(), key), send)
        },
    )
}

type Holds = fn(Desk, &Listed) -> bool;

fn ended(session: &SessionSummary) -> bool {
    matches!(session.state, SessionState::Done | SessionState::Stopped)
}

fn begun(session: &SessionSummary) -> u64 {
    if session.created_ms > 0 { session.created_ms } else { session.since_ms }
}

fn resting(session: &SessionSummary) -> bool {
    ended(session) && timeline::in_background(session) == 0
}

fn inbox(desk: Desk) -> (impl IntoElement, impl IntoElement) {
    let all_sessions = computed(move || desk.sessions());
    let held = move |holds: Holds| {
        move || all_sessions.with(|all| all.iter().filter(|listed| holds(desk, listed)).cloned().collect::<Vec<_>>())
    };
    let rows = move |holds: Holds| each(held(holds), Listed::key, listed_row(desk));
    let begun = move |holds: Holds| {
        move || {
            let mut all = held(holds)();
            all.sort_by_key(|listed| std::cmp::Reverse(begun(&listed.session)));
            all
        }
    };
    let count = move |holds: Holds| move || held(holds)().len();
    let needs: Holds = |_, listed| listed.session.state == SessionState::Waiting;
    let working: Holds = |_, listed| shown_state(&listed.session) == SessionState::Running && !listed.session.archived;
    let done: Holds = |_, listed| resting(&listed.session) && !listed.session.settled && !listed.session.archived;
    let settled: Holds = |_, listed| resting(&listed.session) && listed.session.settled && !listed.session.archived;
    let archived: Holds = |_, listed| listed.session.archived;
    let settled_shown: Holds = |desk, listed| {
        let open = desk.unfolded(Folds::Settled) || listed.host.is_open(&listed.session.id);
        resting(&listed.session) && listed.session.settled && !listed.session.archived && open
    };
    let archived_shown: Holds = |desk, listed| {
        listed.session.archived && (desk.unfolded(Folds::Archived) || listed.host.is_open(&listed.session.id))
    };
    let groups = view()
        .gap_3()
        .child(when(
            move || count(needs)() > 0,
            move || group("Needs you", Tone::Attention, count(needs), None, rows(needs)),
        ))
        .child(when(
            move || count(working)() > 0,
            move || {
                group("Working", Tone::Live, count(working), None, each(begun(working), Listed::key, listed_row(desk)))
            },
        ))
        .child(when(move || count(done)() > 0, move || group("Done", Tone::Neutral, count(done), None, rows(done))));
    let folds = view()
        .gap_3()
        .child(when(
            move || count(settled)() > 0,
            move || {
                let open = move || desk.unfolded(Folds::Settled);
                fold("Settled", count(settled), open, move || desk.fold(Folds::Settled), rows(settled_shown))
            },
        ))
        .child(when(
            move || count(archived)() > 0,
            move || {
                let open = move || desk.unfolded(Folds::Archived);
                fold("Archived", count(archived), open, move || desk.fold(Folds::Archived), rows(archived_shown))
            },
        ));
    let found = computed(move || desk.found());
    let looking = move || found.with(Option::is_some);
    let matches = move || found.with(|found| found.as_ref().map_or(0, Vec::len));
    let results = move || {
        let rows = each(move || found.get().unwrap_or_default(), Listed::key, listed_row(desk));
        group("Found", Tone::Neutral, matches, Some("No session matches"), rows)
    };
    let groups =
        view().child(view().gap_3().style_when(looking, |s| s.hidden()).child(groups)).child(when(looking, results));
    let folds = view().style_when(looking, |s| s.hidden()).child(folds);
    (groups, folds)
}

/// Above the sessions on a phone, a tablet or in one column: the field, while they are searched.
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

/// Above the sessions beside the open one on a computer: the field that searches them, and New
/// session.
fn side_head(desk: Desk, field: LineField, finder: ElementRef) -> impl IntoElement {
    let typed = move || desk.searching().unwrap_or_default();
    let search = side_search(finder, typed, move |typed| desk.search_for(typed), move || desk.end_search());
    list_head(search, new_button(desk, field))
}

const TRY: [&str; 3] = [
    "What can you do for me here?",
    "Find the largest files in my Downloads folder",
    "Summarise the PDFs in my Documents folder",
];

fn nothing(desk: Desk, host: Host, field: LineField, showing: Showing) -> AnyElement {
    match showing {
        Showing::Sessions | Showing::Reaching => view().flex_1().into_element(),
        Showing::Nothing => {
            let offer = move |says: &'static str| {
                suggestion(says).self_center().on_press(move || {
                    desk.draft().set(says.to_owned());
                    field.focus();
                })
            };
            let tries = view().gap_2().child(TRY.into_iter().map(offer).collect::<Vec<_>>());
            home("Nothing here yet", tries).into_element()
        }
        Showing::NoHost => dynamic(move || match desk.start_failed() {
            Some(why) => untracked(|| {
                let again = button(Variant::Primary, Size::Md, "Try again").on_press(move || desk.start_host());
                notice("Gannet\u{2019}s host did not start", why, again).into_element()
            }),
            None => {
                untracked(|| view().flex_1().child(waiting("Starting Gannet\u{2019}s host\u{2026}")).into_element())
            }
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
        Showing::Unpaired => notice(
            "Pair with your computer",
            SharedString::from(if scans() {
                format!(
                    "On the computer, open Gannet\u{2019}s Settings, then Devices, and choose Add a device. Type the \
                     code it shows, or scan it. This {} needs to be on the same Wi\u{2011}Fi.",
                    this_device()
                )
            } else if cfg!(target_os = "android") {
                format!(
                    "On the computer, open Gannet\u{2019}s Settings, then Devices, and choose Add a device. Type the \
                     code it shows, or point this {0}\u{2019}s camera at it. This {0} needs to be on the same \
                     Wi\u{2011}Fi.",
                    this_device()
                )
            } else {
                "On the computer, open Gannet\u{2019}s Settings, then Devices, and choose Add a device. Type the code \
                 it shows. On another network, paste its long code instead."
                    .to_owned()
            }),
            pairing(
                host.pairing(),
                move || host.pairing_now(),
                move || host.pair(),
                move |text: &str| host.given(text),
            ),
        )
        .into_element(),
        Showing::Unreachable => notice(
            "Your computer is out of reach",
            "This device is paired with a computer that does not answer. It may be asleep, or on another network. \
             Gannet keeps trying.",
            None::<View>,
        )
        .into_element(),
    }
}

fn filling(desk: Desk) -> Showing {
    if desk.has_sessions() { Showing::Sessions } else { showing(desk.current()) }
}

fn column(desk: Desk, field: LineField, finder: ElementRef, bars: Option<Bars>, gh: github::Open) -> impl IntoElement {
    let host = computed(move || desk.current());
    let open = computed(move || desk.current().open_session().map(|session| session.id));
    let filling = computed(move || filling(desk));
    let list = dynamic(move || {
        let now = filling.get();
        if now == Showing::Sessions {
            return untracked(|| {
                let (groups, folds) = inbox(desk);
                column_list(search_head(desk, finder), groups, folds).into_element()
            });
        }
        let host = host.get();
        untracked(|| nothing(desk, host, field, now))
    });
    let session = dynamic(move || {
        let (host, open) = (host.get(), open.get());
        untracked(|| {
            open.map(|id| {
                let key = format!("{}/{}", host.place().home().display(), id.0);
                let bar = bars.map(|bars| bars.session(host, id.clone()));
                stacked(key, bar, move || back_to_list(host), opened(desk, host, id, field, gh))
            })
        })
    });
    stack(stacked("under", bars.map(Bars::list), || {}, list), session)
}

const RECENT_PROJECTS: usize = 3;

fn start(desk: Desk, field: LineField) -> impl IntoElement {
    let projects = move || desk.recent_projects(RECENT_PROJECTS);
    let project = move |known: ReadSignal<(Host, gannet_proto::Project)>, _| {
        let (there, known) = known.get_untracked();
        let name = SharedString::from(known.name.clone());
        let path = path_line(there.written(&known.path));
        let on =
            view().flex_shrink_0().child(on_computer(desk, there).map(|computer| note(computer).number_of_lines(1)));
        let row = tile_row(project_mark(&name, TILE), name.clone(), path, on)
            .accessibility_label(SharedString::from(format!("Work in {name}")))
            .on_press(move || {
                there.close_session();
                desk.work_on(&there);
                there.work_in(&known.id);
                field.focus();
            });
        view().px_1().child(row)
    };
    let key = |(host, project): &(Host, gannet_proto::Project)| (host.key(), project.id.clone());
    let recent = view()
        .gap_5()
        .child(when(move || !projects().is_empty(), move || listing("Projects", each(projects, key, project))));
    home("Say what you want", recent)
}

fn pane(desk: Desk, field: LineField, gh: github::Open) -> impl IntoElement {
    let host = computed(move || desk.current());
    let open = computed(move || desk.current().open_session().map(|session| session.id));
    let showing = computed(move || showing(desk.current()));
    let offers = computed(move || desk.has_sessions() || !desk.recent_projects(1).is_empty());
    dynamic(move || {
        let (host, open, showing, offers) = (host.get(), open.get(), showing.get(), offers.get());
        untracked(|| match (open, showing) {
            (Some(id), _) => opened(desk, host, id, field, gh).into_element(),
            (None, Showing::Sessions | Showing::Nothing) if offers => start(desk, field).into_element(),
            (None, other) => nothing(desk, host, field, other),
        })
    })
}

fn runs(desk: Desk) -> impl IntoElement {
    let names = move || {
        let projects = desk.current().open_session().map(|session| session.projects).unwrap_or_default();
        projects.into_iter().map(SharedString::from).collect::<Vec<_>>()
    };
    place_mark(names, move || desk.current().open_branch())
}

fn where_to_work(desk: Desk) -> impl IntoElement {
    let computers = move || {
        let current = desk.current();
        let computer = |host: Host| {
            let chosen = host == current;
            let place = |(project, ticked): (gannet_proto::Project, bool)| Place {
                key: project.id.0.into(),
                name: project.name.into(),
                path: host.written(&project.path),
                repository: project.repository,
                chosen: chosen && ticked,
            };
            Computer {
                key: host.key(),
                name: host.computer_name(),
                here: host.connected(),
                says: link_note(desk, &host.link()).into(),
                chosen,
                browsed: desk.own() != Some(host),
                places: host.projects().into_iter().map(place).collect(),
            }
        };
        let reached = desk.hosts().into_iter().filter(|host| host.has_host() || *host == current);
        reached.map(computer).collect::<Vec<_>>()
    };
    let host_of = move |key: &SharedString| desk.hosts().into_iter().find(|host| host.key() == *key);
    let project = |place: &SharedString| ProjectId(place.to_string());
    let picker = WherePicker {
        computers,
        on_choose: move |computer: &SharedString| {
            if let Some(host) = host_of(computer) {
                desk.work_on(&host);
            }
        },
        on_toggle: move |computer: &SharedString, place: &SharedString| {
            if let Some(host) = host_of(computer) {
                desk.work_on(&host);
                host.toggle_project(&project(place));
            }
        },
        on_add: move || desk.current().add_project(),
        browser: FolderBrowser {
            listing: move || desk.current().listing().map(Listing::from),
            on_open: move |path: Option<SharedString>| desk.current().browse(path.map(|path| path.to_string())),
            on_take: move |path: SharedString| desk.current().add_folder(path.to_string()),
        },
    };
    let chip = where_chip(
        move || other_computer(desk, desk.current()),
        move || desk.current().chosen_names(),
        move || (!desk.current().chooses_branches()).then(|| desk.current().chosen_branch()).flatten(),
    );
    view().flex_row().flex_shrink(1.0).min_w(px(0.0)).items_center().gap_1().child(picker.build(chip))
}

const CHIP_GAP: f32 = 4.0;

/// Where the next session's work goes, beside its folders: the branch chip and its menu, or, with a
/// host from before the choice, the tick of a worktree.
fn branching(desk: Desk) -> impl IntoElement {
    let host = move || desk.current();
    let shown = computed(move || host().can_branch().then(|| host().chooses_branches()));
    dynamic(move || match shown.get() {
        None => view().into_element(),
        Some(true) => untracked(|| branch_menu(desk)),
        Some(false) => untracked(|| {
            let apart = move || matches!(host().branching(), Branching::New { .. });
            let tick = move |apart: bool| {
                host().choose_branching(if apart { Branching::New { from: Base::Current } } else { Branching::Here })
            };
            worktree_check(apart, tick).into_element()
        }),
    })
}

const HERE: &str = "here";
const FROM_TRUNK: &str = "trunk";
const FROM_CURRENT: &str = "current";
const BRANCH: &str = "branch:";
const PULL: &str = "pull:";
const FORK_PULL: &str = "fork-pull:";

/// The choice a key of the branch menu names: a pull request's says its number, then its branch.
fn branching_of(key: &str) -> Option<Branching> {
    let existing = |branch: &str| Some(Branching::Existing { branch: branch.to_owned() });
    match key {
        HERE => Some(Branching::Here),
        FROM_TRUNK => Some(Branching::New { from: Base::Trunk }),
        FROM_CURRENT => Some(Branching::New { from: Base::Current }),
        _ => {
            if let Some(branch) = key.strip_prefix(BRANCH) {
                return existing(branch);
            }
            if let Some((num, branch)) = key.strip_prefix(FORK_PULL).and_then(|pull| pull.split_once(':')) {
                let number = num.parse().ok()?;
                return Some(Branching::PullRequest { number, branch: branch.to_owned(), fork: true });
            }
            if let Some((num, branch)) = key.strip_prefix(PULL).and_then(|pull| pull.split_once(':')) {
                let number = num.parse().ok()?;
                return Some(Branching::PullRequest { number, branch: branch.to_owned(), fork: false });
            }
            None
        }
    }
}

fn branch_menu(desk: Desk) -> AnyElement {
    let host = move || desk.current();
    let known = move || host().branches();
    let current = move || {
        let checked_out = known().and_then(|known| known.current);
        checked_out.or_else(|| host().chosen_branch().map(|branch| branch.to_string())).unwrap_or_default()
    };
    let trunk = move || known().and_then(|known| known.trunk).unwrap_or_else(|| "the trunk".to_owned());
    let choice = move |key: String, title: String, about: String, enabled: bool| {
        let chosen = branching_of(&key).as_ref() == Some(&host().branching());
        BranchChoice { key: key.into(), title: title.into(), about: about.into(), chosen, enabled }
    };
    let ways = move || {
        let apart = || "In a folder of its own".to_owned();
        let mut ways = vec![
            choice(HERE.to_owned(), format!("Here, on {}", current()), "In the folder itself".to_owned(), true),
            choice(FROM_TRUNK.to_owned(), format!("A new branch from {}", trunk()), apart(), true),
        ];
        if known().is_some_and(|known| known.own_work) {
            ways.push(choice(FROM_CURRENT.to_owned(), format!("A new branch from {}", current()), apart(), true));
        }
        ways
    };
    let others = move || {
        let Some(known) = known().filter(|_| host().can_carry_on()) else { return Vec::new() };
        let taken = |branch: &str| {
            let here = known.local.iter().find(|local| local.name == branch);
            here.and_then(|local| local.checked_out.as_deref()).map(|folder| host().written(folder))
        };
        let in_folder = |folder: SharedString| format!("Checked out in {folder}");
        let mut shown: Vec<String> = known.current.iter().cloned().collect();
        let mut others = Vec::new();
        for pull in &known.pulls {
            if !pull.fork && shown.contains(&pull.branch) {
                continue;
            }
            let prefix = if pull.fork { FORK_PULL } else { PULL };
            let (key, title) =
                (format!("{prefix}{}:{}", pull.number, pull.branch), format!("#{} {}", pull.number, pull.title));
            let (about, enabled) = if pull.fork {
                (format!("Fork \u{b7} pr/{}", pull.number), true)
            } else {
                (taken(&pull.branch).map_or_else(|| pull.branch.clone(), in_folder), taken(&pull.branch).is_none())
            };
            others.push(choice(key, title, about, enabled));
            if !pull.fork {
                shown.push(pull.branch.clone());
            }
        }
        for branch in known.local.iter().filter(|branch| !shown.contains(&branch.name)) {
            let taken = taken(&branch.name);
            let about = taken.clone().map(in_folder).unwrap_or_default();
            others.push(choice(format!("{BRANCH}{}", branch.name), branch.name.clone(), about, taken.is_none()));
        }
        let remote = known.remote.iter().filter(|branch| !shown.contains(&branch.name));
        others.extend(remote.map(|branch| {
            choice(format!("{BRANCH}{}", branch.name), branch.name.clone(), "On the remote".to_owned(), true)
        }));
        others
    };
    let take = move |key: &SharedString| {
        if let Some(branching) = branching_of(key) {
            host().choose_branching(branching);
        }
    };
    let from = move |from: Base| match from {
        Base::Trunk => trunk(),
        Base::Current => current(),
    };
    let says = move || {
        SharedString::from(match host().branching() {
            Branching::Here => current(),
            Branching::New { from: base } => format!("New from {}", from(base)),
            Branching::Existing { branch } => format!("Carry on {branch}"),
            Branching::PullRequest { number, .. } => format!("PR #{number}"),
        })
    };
    let spoken = move || {
        SharedString::from(match host().branching() {
            Branching::Here => format!("Branch: {}, in the folder itself", current()),
            Branching::New { from: base } => format!("Branch: a new one from {}, in a folder of its own", from(base)),
            Branching::Existing { branch } => format!("Branch: carry on {branch}, in a folder of its own"),
            Branching::PullRequest { number, .. } => format!("Pull request #{number}, in a folder of its own"),
        })
    };
    BranchMenu { ways, others, on_take: take, on_open: move || host().look_branches() }.build(says, spoken)
}

fn scope(desk: Desk, gh_open: github::Open) -> impl IntoElement {
    let continuing = computed(move || desk.current().open_session().is_some());
    let shown = dynamic(move || {
        let continuing = continuing.get();
        untracked(|| if continuing { runs(desk).into_element() } else { where_to_work(desk).into_element() })
    });
    let open = computed(move || desk.current().open_session().map(|session| (desk.current(), session.id)));
    let made = dynamic(move || match open.get() {
        Some((host, id)) => untracked(|| tray::running(host, id)).into_element(),
        None => view().into_element(),
    });
    let place = view().flex_row().flex_shrink(1.0).min_w(px(0.0)).child(shown);
    let gh_project = move |host: Host| {
        let mut gh = host.projects().into_iter().filter_map(|(p, chosen)| (chosen && p.github).then_some(p));
        let first = gh.next()?;
        gh.next().is_none().then_some(first)
    };
    let gh = when(
        move || !continuing.get() && gh_project(desk.current()).is_some(),
        move || {
            github_chip(|| "Browse GitHub pull requests and issues".into()).on_press(move || {
                let host = desk.current();
                if let Some(project) = untracked(|| gh_project(host)) {
                    github::open_list(host, gh_open, project.id);
                }
            })
        },
    );
    let chosen = view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap(px(CHIP_GAP))
        .child(place)
        .child(branching(desk))
        .child(gh);
    view()
        .flex_1()
        .flex_row()
        .flex_wrap()
        .min_w(px(0.0))
        .items_center()
        .gap(px(CHIP_GAP))
        .child(chosen)
        .child(view().flex_1())
        .child(made)
}

fn ways_to_add(host: Host) -> Vec<Adding> {
    ways_on(is_desktop(), host.elsewhere())
}

fn ways_on(desktop: bool, elsewhere: bool) -> Vec<Adding> {
    match (desktop, elsewhere) {
        (false, _) => vec![Adding::Photos, Adding::Files],
        (true, false) => vec![Adding::Files, Adding::Folder],
        (true, true) => vec![Adding::Files],
    }
}

fn add(desk: Desk, way: Adding) {
    match way {
        Adding::Photos => desk.choose_photos(),
        Adding::Files => desk.choose_files(),
        Adding::Folder => desk.choose_folder(),
    }
}

fn along(thing: desk::Along, several: bool) -> Along {
    let (key, name) = (thing.key().into(), thing.name());
    let (under, shown) = match thing {
        desk::Along::Session(at) if several => (format!("Session \u{00b7} {}", at.on).into(), Shown::Session),
        desk::Along::Session(_) => ("Session".into(), Shown::Session),
        desk::Along::File(file) if file.is_dir() => ("Folder".into(), Shown::Folder),
        desk::Along::File(file) => {
            let kind =
                file.extension().map_or_else(|| "File".to_owned(), |ending| ending.to_string_lossy().to_uppercase());
            let under = match std::fs::metadata(&file) {
                Ok(about) => format!("{kind} \u{00b7} {}", size(about.len())),
                Err(_) => kind,
            };
            let shown = if is_picture(&name) {
                Shown::Picture(file.to_string_lossy().into_owned().into())
            } else {
                Shown::File
            };
            (under.into(), shown)
        }
    };
    Along { key, name, under, shown }
}

fn editing(desk: Desk) -> impl IntoElement {
    let editing = desk.editing();
    when(
        move || editing.with(Option::is_some),
        move || {
            let keep = small_icon_button(Icon::Close, || "Keep what you said".into()).on_press(move || {
                editing.set(None);
                desk.draft().set(String::new());
            });
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .pl_3()
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(quoted("Changing what you said. Sending takes its place, and all after it.")),
                )
                .child(keep)
        },
    )
}

fn goes_along(desk: Desk, field: LineField) -> impl IntoElement {
    let all = move || {
        let several = desk.several();
        desk.along().into_iter().map(|thing| along(thing, several)).collect::<Vec<_>>()
    };
    let look = move |key: &SharedString| {
        let pictures: Vec<(SharedString, SharedString, SharedString)> = all()
            .into_iter()
            .filter_map(|thing| match thing.shown {
                Shown::Picture(src) => Some((thing.key, thing.name, src)),
                _ => None,
            })
            .collect();
        let first = pictures.iter().position(|(known, ..)| known == key).unwrap_or(0);
        let all = pictures.into_iter().map(|(_, name, src)| (name, src)).collect();
        desk.current().show_pictures(all, first);
    };
    let known = |offered: &Offered| match offered {
        Offered::Session(listed) => format!("{} {}", listed.host.place().home().display(), listed.session.id.0),
        Offered::File(file) => format!("file {}", file.path),
    };
    let offers = move || {
        let several = desk.several();
        let offer = |offered: Offered| {
            let key = known(&offered).into();
            match offered {
                Offered::Session(listed) => {
                    let when = when_line(&listed.session, listed.host.now_ms());
                    let under =
                        if several { format!("{} \u{00b7} {when}", listed.host.computer_name()).into() } else { when };
                    Offer { key, glyph: Icon::At, title: listed.session.title.into(), under }
                }
                Offered::File(file) => {
                    Offer { key, glyph: Icon::File, title: file.name.into(), under: file.under.into() }
                }
            }
        };
        desk.offers().into_iter().map(offer).collect::<Vec<_>>()
    };
    let pick = move |key: &SharedString| {
        if let Some(offered) = desk.offers().into_iter().find(|offered| known(offered) == key.as_str()) {
            desk.take(&offered);
        }
    };
    let commands = move || {
        let command = |command: AgentCommand| {
            let under = match (command.about.is_empty(), command.hint.is_empty()) {
                (_, true) => command.about,
                (true, false) => command.hint,
                (false, false) => format!("{} \u{00b7} {}", command.about, command.hint),
            };
            Offer {
                key: command.name.clone().into(),
                glyph: Icon::Terminal,
                title: format!("/{}", command.name).into(),
                under: under.into(),
            }
        };
        desk.commands().into_iter().map(command).collect::<Vec<_>>()
    };
    let using = move |name: &SharedString| desk.use_command(name);
    let (at, by) = (move || desk.offered(), move |step: isize| desk.step_offered(step));
    view()
        .gap_1p5()
        .child(offer_list("Use", commands, Choosing { at, by, field }, using))
        .child(offer_list("Point at", offers, Choosing { at, by, field }, pick))
        .child(along_row(all, move |key: &SharedString| desk.take_off(key), look))
}

fn agent(desk: Desk) -> impl IntoElement {
    let host = move || desk.current();
    let takers = move || {
        let host = host();
        if host.open_session().is_some() {
            return Vec::new();
        }
        let usual = host.settings().and_then(|settings| settings.taking);
        let next = host.next_agent();
        let taker = |agent: gannet_proto::AgentOffer| {
            let is_usual = usual.as_deref() == Some(agent.name.as_str());
            let chosen = next.as_ref().map_or(is_usual, |next| *next == agent.id);
            Taker { key: agent.id.into(), name: agent.name.into(), chosen }
        };
        host.agents().into_iter().map(taker).collect::<Vec<_>>()
    };
    let take = move |key: &SharedString| {
        let host = host();
        let usual = host.settings().and_then(|settings| settings.taking);
        let usual = host.agents().into_iter().find(|agent| Some(&agent.name) == usual.as_ref()).map(|agent| agent.id);
        host.choose_agent(Some(key.to_string()).filter(|key| Some(key) != usual.as_ref()));
    };
    let all = move || {
        let host = host();
        let preferred = host.preferred();
        let option = |option: gannet_proto::AgentOption| {
            let named =
                |value: &str| option.choices.iter().find(|choice| choice.value == value).map(|c| c.name.clone());
            let own = preferred.iter().find(|chosen| chosen.id == option.id).map(|chosen| chosen.value.clone());
            let usual = Some(option.chosen.clone()).filter(|usual| !usual.is_empty());
            let chosen = own.clone().or(usual).unwrap_or_else(|| option.current.clone());
            let choices = option
                .choices
                .iter()
                .map(|c| Pick {
                    key: c.value.clone().into(),
                    name: c.name.clone().into(),
                    about: c.about.clone().into(),
                })
                .collect();
            Choosable {
                key: option.id.clone().into(),
                name: option.name.clone().into(),
                says: named(&chosen).unwrap_or_else(|| chosen.clone()).into(),
                own: own.is_some(),
                choices,
                chosen: chosen.into(),
            }
        };
        host.agent_options().into_iter().map(option).collect::<Vec<_>>()
    };
    let title = move || {
        SharedString::from(if host().open_session().is_some() { "For this session" } else { "For the next session" })
    };
    let named = move || match host().open_session() {
        Some(session) => SharedString::from(session.agent),
        None => {
            let takers = takers();
            let only = (takers.len() == 1).then(|| takers[0].name.clone());
            takers.into_iter().find(|taker| taker.chosen).map(|taker| taker.name).or(only).unwrap_or_default()
        }
    };
    let agent = move || match named() {
        name if name.is_empty() => SharedString::from("Agent"),
        name => name,
    };
    let model = move || {
        all()
            .into_iter()
            .find(|option| option.name.eq_ignore_ascii_case("model"))
            .map(|option| option.says)
            .unwrap_or_default()
    };
    let shows = move || !named().is_empty() || takers().len() > 1 || !all().is_empty();
    when(shows, move || {
        AgentMenu {
            takers,
            on_take: take,
            title,
            options: all,
            on_open: move || host().look_settings(),
            on_choose: move |option: &SharedString, value: &SharedString| host().prefer(option, value),
        }
        .build(agent, model)
    })
}

/// What the line asks for: `planned` when the open session waits on its agent's plan, which what
/// is said then changes.
fn placeholder(quoting: bool, open: bool, going: bool, planned: bool) -> &'static str {
    let short = compact();
    match (quoting, open, going) {
        (true, ..) if planned => "Say what to change about this\u{2026}",
        _ if planned && short => "Say what to change in the plan\u{2026}",
        _ if planned => "Say what to change in the plan, and it plans again",
        (true, ..) => "Ask about this\u{2026}",
        (false, true, true) if short => "Say what to do next\u{2026}",
        (false, true, true) => "Say what to do next. It hears you while it works",
        (false, true, false) if short => "Say more\u{2026}",
        (false, true, false) => "Say more. @ another session, / the agent\u{2019}s commands, or drop in files",
        (false, false, _) if short => "Say what you want\u{2026}",
        (false, false, _) => "Say what you want. @ another session, / the agent\u{2019}s commands, or drop in files",
    }
}

fn dock(desk: Desk) -> impl IntoElement {
    let host = move || desk.current();
    let open = move || host().open_session();
    let todos = move || {
        let session =
            open().filter(|session| matches!(shown_state(session), SessionState::Running | SessionState::Waiting));
        let turn = |session: &SessionSummary| matches!(session.state, SessionState::Running | SessionState::Waiting);
        session.map(|session| host().todos_of(&session.id, turn(&session))).unwrap_or_default()
    };
    let listed = computed(move || !todos().is_empty());
    let shown = computed(move || open().map(|session| session.id));
    view().gap_1p5().pointer_events(PointerEvents::BoxNone).child(dynamic(move || {
        drop(shown.get());
        untracked(|| {
            view()
                .gap_1p5()
                .pointer_events(PointerEvents::BoxNone)
                .child(when(move || listed.get(), move || todos_card(todos, true, true)))
        })
    }))
}

fn screen(desk: Desk, open: Open, ways: Ways) -> impl IntoElement {
    leave_room_underneath();
    let field = LineField::default();
    let finder = element_ref();
    let host = move || desk.current();
    let trouble = when(move || desk.trouble().is_some(), move || toast(move || desk.trouble().unwrap_or_default()));
    let going = move || {
        host()
            .open_session()
            .is_some_and(|session| matches!(session.state, SessionState::Running | SessionState::Waiting))
    };
    let speaks_to = computed(move || desk.current());
    let line = when(
        move || host().has_host(),
        move || {
            Line {
                draft: desk.draft(),
                quotes: desk.quotes(),
                predicts: move || host().prediction(),
                asks: move || {
                    let open = host().open_session();
                    let planned =
                        open.as_ref().and_then(|open| open.request.as_ref()).is_some_and(|asks| asks.plan.is_some());
                    placeholder(desk.quotes().with(|quotes| !quotes.is_empty()), open.is_some(), going(), planned)
                },
                field,
                ready: move || host().can_send(),
                on_send: move |text: String| host().send(text),
                on_talk: None,
                stop: Some(Stop {
                    going: Box::new(going),
                    on_stop: Box::new(move || {
                        let host = host();
                        if let Some(session) = host.open_session() {
                            host.stop(&session.id);
                        }
                    }),
                }),
                over: Some(view().gap_1().child(editing(desk)).child(goes_along(desk, field)).into_element()),
                on_files: Some(Box::new(move |given: Given| {
                    desk.attach(given.found);
                    desk.paste(given.made, given.too_large);
                })),
                on_choose_files: Some(Box::new(move || desk.choose_files())),
                takes_return: Some(Box::new(move || desk.take_offered())),
            }
            .build(
                Some(add_menu(move || ways_to_add(host()), move |way| add(desk, way))),
                Some(agent(desk)),
                Some(scope(desk, ways.gh)),
                (!panels_hang()).then(|| tools(desk, field)),
            )
        },
    );
    let line = view().gap_2().pointer_events(PointerEvents::BoxNone).child(dock(desk)).child(line);
    let over = move |part: fn(Host) -> AnyElement| {
        dynamic(move || {
            let host = speaks_to.get();
            untracked(|| part(host))
        })
    };
    let cover = view()
        .absolute()
        .inset(px(0.0))
        .pointer_events(PointerEvents::BoxNone)
        .child(when(move || is_desktop() && panes() && desk.side() && !beside(desk), move || corner_foot(desk, open)))
        .child(dynamic(move || {
            let host = speaks_to.get();
            untracked(|| tray::sheet(host, ways.gh).into_element())
        }))
        .child(dynamic(move || {
            let host = speaks_to.get();
            untracked(|| github::screen(host, ways.gh).into_element())
        }))
        .child(over(|host| result(host).into_element()))
        .child(over(|host| review::review(host).into_element()))
        .child(over(|host| handed(host).into_element()))
        .child(over(|host| background::background(host).into_element()))
        .child(over(|host| looked_at(host).into_element()))
        .child(dynamic(move || {
            let host = speaks_to.get();
            let visit = move |session: &SessionId| desk.open(host.place().home(), session);
            untracked(|| terminal::panel(host, visit, field).into_element())
        }))
        .child(over(|host| simulator::panel(host.simulators(), terminal::stands(host.shells())).into_element()))
        .child(over(|host| looking::screen(host).into_element()))
        .child(settings::settings(desk, open));
    terminal::toggle_keys(move || host().shells(), move || host().shell_start(), field);
    if is_desktop() {
        let escape = KeyOptions { when: When::NotEditing, pass_through: true, ..KeyOptions::default() };
        on_key_with("escape", escape, move |_| ways.escape());
        let first = KeyOptions { over_focused: true, ..KeyOptions::default() };
        on_key_with("mod+f", first, move |_| {
            if desk.has_sessions() || beside(desk) {
                open_search(desk, finder);
            }
        });
        let was = std::cell::Cell::new(false);
        effect(move || {
            let covered = ways.covered();
            if was.replace(covered) != covered {
                field.covered(covered);
            }
        });
    }
    if panes() && !is_desktop() {
        let bars = Bars { desk, field, open, finder };
        let (groups, folds) = inbox(desk);
        let list = side_list(search_head(desk, finder), groups, folds, agents_update(desk));
        let side = stacked("side", Some(bars.side()), || {}, list);
        let pane = stacked("pane", Some(bars.pane()), || {}, pane(desk, field, ways.gh));
        let (side, pane) = (stack(side, None::<View>), stack(pane, None::<View>));
        let top = Top::<View>::System;
        frame(top, side, pane, move || beside(desk), trouble, line, cover)
    } else if panes() {
        let (bar, pane) = (top(desk, field, open, ways, finder), pane(desk, field, ways.gh));
        let (groups, folds) = inbox(desk);
        let side = side_list(side_head(desk, field, finder), groups, folds, side_foot(desk, open));
        frame(Top::Own(bar), side, pane, move || beside(desk), trouble, line, cover)
    } else if is_desktop() {
        let bar = top(desk, field, open, ways, finder);
        frame(Top::Own(bar), column(desk, field, finder, None, ways.gh), None::<View>, || true, trouble, line, cover)
    } else {
        let bars = Bars { desk, field, open, finder };
        let top = Top::<View>::System;
        frame(top, column(desk, field, finder, Some(bars), ways.gh), None::<View>, || true, trouble, line, cover)
    }
}

pub(crate) fn sessions() -> impl IntoElement {
    terminal::emulators();
    let desk = Desk::start();
    notices::watch(desk);
    let open: Open = signal(None);
    let gh: github::Open = signal(None);
    let ways = Ways { desk, open, gh, history: History::start(desk) };
    if is_desktop() {
        let first = KeyOptions { over_focused: true, ..KeyOptions::default() };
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
        effect(move || {
            if ways.covered() {
                dismiss_keyboard();
            }
        });
    }
    let whole = view().flex_1().test_id("screen");
    let whole = match is_desktop() {
        true => whole.on_mouse_up(move |up: &MouseEvent| match up.button {
            Some(MouseButton::Back) => ways.go(Go::Back),
            Some(MouseButton::Forward) => ways.go(Go::Forward),
            _ => {}
        }),
        false => whole,
    };
    whole.child(for_form(move || screen(desk, open, ways)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_attaches_photos_and_files_and_a_computer_files_and_its_own_folders() {
        assert_eq!(ways_on(false, false), [Adding::Photos, Adding::Files]);
        assert_eq!(ways_on(false, true), [Adding::Photos, Adding::Files]);
        assert_eq!(ways_on(true, false), [Adding::Files, Adding::Folder]);
        assert_eq!(ways_on(true, true), [Adding::Files], "a folder elsewhere is not this computer's to send");
    }

    #[test]
    fn a_row_says_how_long_a_turn_has_run_and_how_long_ago_it_ended() {
        let now = 1_000_000_000.0;
        let since = |minutes: f64| (now - minutes * 60_000.0) as u64;
        let of = |state, since_ms, updated_ms| SessionSummary {
            state,
            since_ms,
            updated_ms,
            ..gone(&SessionId("w1".into()))
        };
        assert_eq!(when_line(&of(SessionState::Running, since(0.5), 0), now), "now");
        assert_eq!(when_line(&of(SessionState::Running, since(12.0), 0), now), "12m");
        assert_eq!(when_line(&of(SessionState::Running, since(95.0), 0), now), "1h");
        assert_eq!(when_line(&of(SessionState::Running, 0, 0), now), "");
        assert_eq!(when_line(&of(SessionState::Waiting, since(5.0), 0), now), "Needs you");
        assert_eq!(when_line(&of(SessionState::Done, 0, since(3.0 * 24.0 * 60.0)), now), "3d");
    }

    #[test]
    fn a_clock_that_runs_behind_the_hosts_still_says_now() {
        assert_eq!(brief(1_000.0, 90_000), "now");
    }

    #[test]
    fn a_session_with_no_project_says_so() {
        assert_eq!(projects_line(&[]), "No folder");
        assert_eq!(projects_line(&["storefront".into(), "storefront-web".into()]), "storefront · storefront-web");
    }
}
