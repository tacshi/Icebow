use nsh_base::{DiffLayout, diff_view};
use nsh_core::{keymap::When, prelude::*};
use tern_client::Link;
use tern_proto::{
    AgentCommand, Changes, Choice, ChoiceKind, CiState, Handed, HandedFile, PatchedTurn, ProjectId, Request, SessionId,
    SessionState, SessionSummary,
};

use super::{
    background,
    history::{Go, History},
    looking, notices,
    settings::{self, Open},
    simulator, terminal,
};
use crate::{
    desk::{self, Desk, Folds, Listed, Offered},
    host::{Host, Saved, this_device},
    scanner::scans,
    timeline::{self, Block, Going, ago, is_picture},
    ui::{
        Act, Adding, AgentMenu, Along, BarButton, Choosable, Choosing, Computer, Face, FolderBrowser, Given, Icon,
        LEAST_AGENT, Line, LineField, Listing, Offer, PageBar, Pick, Place, ResultKind, SessionRow, Shot, Shown, Size,
        Stop, TILE, Taker, Tone, Top, Updates, Variant, Waiting, WherePicker, add_menu, along_row, away_mark, bar,
        button, column_list, compact, feed, fold, following, foot_icon_button, for_form, frame, group, history, home,
        in_background, leave_room_underneath, listed as named_row, listing, note, notice, offer_list, offering,
        open_in, pairing, panels_hang, panes, path_line, pick, picture, pictures, place_mark, plan_card, project_mark,
        quoted, request_card, result_chip, result_frame, row, row_button, search_field, segmented, side_list,
        small_icon_button, stack, stacked, suggestion, tile_row, toast, unfolded, update_button, waiting,
        waiting_icon_button, waiting_list, way_button, where_chip, worktree_check,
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

fn for_how_long(now_ms: f64, since_ms: u64) -> String {
    if since_ms == 0 {
        return String::new();
    }
    let minutes = ((now_ms - since_ms as f64) / 60_000.0).max(0.0) as u64;
    match minutes {
        0 => String::new(),
        1..=59 => format!(" {minutes} min"),
        _ if minutes.is_multiple_of(60) => format!(" {} h", minutes / 60),
        _ => format!(" {} h {} min", minutes / 60, minutes % 60),
    }
}

fn when_line(session: &SessionSummary, now_ms: f64) -> SharedString {
    match session.state {
        SessionState::Running => format!("Working{}", for_how_long(now_ms, session.since_ms)).into(),
        SessionState::Waiting => "Needs you".into(),
        SessionState::Done | SessionState::Stopped if timeline::in_background(session) > 0 => {
            "In the background".into()
        }
        SessionState::Done | SessionState::Stopped => ago(now_ms, session.updated_ms).into(),
    }
}

fn shown_state(session: &SessionSummary) -> SessionState {
    match session.state {
        SessionState::Done | SessionState::Stopped if timeline::in_background(session) > 0 => SessionState::Running,
        state => state,
    }
}

fn background_says(session: &SessionSummary) -> Option<(SharedString, u64)> {
    let live: Vec<&tern_proto::Task> = session.tasks.iter().filter(|task| timeline::live(task)).collect();
    match live.as_slice() {
        [one] => Some((format!("Running in the background \u{00b7} {}", one.name).into(), one.since_ms.max(1))),
        [] => {
            let last = session.tasks.first()?;
            let how = match last.state {
                tern_proto::TaskState::Failed => "Failed",
                tern_proto::TaskState::Stopped => "Stopped",
                _ => "Finished",
            };
            Some((format!("{how} in the background \u{00b7} {}", last.name).into(), 0))
        }
        many => {
            let since = many.iter().map(|task| task.since_ms).min().unwrap_or_default().max(1);
            Some((format!("{} running in the background", many.len()).into(), since))
        }
    }
}

fn projects_line(projects: &[String]) -> SharedString {
    if projects.is_empty() { "No folder".into() } else { projects.join(" · ").into() }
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

fn place_line(desk: Desk, host: Host, projects: &[String]) -> SharedString {
    let folders = projects_line(projects);
    if desk.several() { format!("{} \u{00b7} {folders}", host.computer_name()).into() } else { folders }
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

#[derive(Clone, Copy)]
struct Ways {
    desk: Desk,
    open: Open,
    history: History,
}

impl Ways {
    fn covered(&self) -> bool {
        let host = self.desk.current();
        let over = host.shown().is_some() || host.files().is_some() || host.background().is_some();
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
            host.close_result();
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
        Some(session) => session.title.into(),
        None => "Tern".into(),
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
    let new = when(
        move || host().has_host(),
        move || small_icon_button(Icon::Plus, || "New session".into()).on_press(move || new_session(desk, field)),
    );
    let search = when(
        move || desk.has_sessions(),
        move || {
            small_icon_button(Icon::Search, || "Search sessions".into()).on_press(move || open_search(desk, finder))
        },
    );
    let starts = view().flex_row().items_center().gap_0p5().mr_1().child(new).child(search);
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
    let trail = view().flex_row().items_center().gap_0p5().child(tools).child(screen).child(gear);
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
            Icon::Plus,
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
            _ => desk.current().open_session().map(|session| SharedString::from(session.title)).unwrap_or_default(),
        };
        let hidden = move || !beside(desk);
        let new = self.new_session().shown_when(move || desk.current().has_host() && hidden());
        PageBar::new(title).lead(toggle).trail([self.screen(), self.settings().shown_when(hidden), new])
    }

    fn session(self, host: Host, id: SessionId) -> PageBar {
        let desk = self.desk;
        let title = move || match away(desk) {
            away if !away.is_empty() => away,
            _ => host.session(&id).map(|session| SharedString::from(session.title)).unwrap_or_default(),
        };
        PageBar::new(title).trail([self.screen(), self.new_session()])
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
    }
}

fn asks(host: Host, session: SessionId, request: Request, place: SharedString) -> impl IntoElement {
    let first_yes = request
        .choices
        .iter()
        .position(|offered| matches!(offered.kind, ChoiceKind::AllowOnce | ChoiceKind::AllowAlways));
    let named = named(&request.choices);
    let means = named.iter().filter_map(|(_, means)| means.clone()).collect();
    let choices: Vec<_> = request
        .choices
        .iter()
        .zip(named)
        .enumerate()
        .map(|(at, (offered, (name, _)))| {
            let variant = match offered.kind {
                ChoiceKind::RejectOnce | ChoiceKind::RejectAlways => Variant::Danger,
                _ if Some(at) == first_yes => Variant::Primary,
                _ => Variant::Default,
            };
            let (session, asked, chosen) = (session.clone(), request.id.clone(), offered.id.clone());
            button(variant, Size::Md, name).on_press(move || host.choose(&session, &asked, &chosen))
        })
        .collect();
    request_card(
        SharedString::from(request.title),
        SharedString::from(request.what.unwrap_or_default()),
        place,
        choices,
        means,
    )
}

const SHORT: usize = 16;

fn named(choices: &[Choice]) -> Vec<(SharedString, Option<SharedString>)> {
    let short = |name: &str| name.chars().count() <= SHORT;
    let named: Vec<(String, Option<String>)> = choices
        .iter()
        .map(|offered| {
            let name = offered.name.trim();
            let never = match offered.kind {
                ChoiceKind::AllowAlways => false,
                ChoiceKind::RejectAlways => true,
                _ => return (name.to_owned(), None),
            };
            if short(name) {
                return (name.to_owned(), None);
            }
            let further = choices.iter().map(|other| other.name.trim()).find_map(|plain| {
                let more =
                    name.strip_prefix(plain).filter(|_| !plain.is_empty() && short(plain))?.strip_prefix(", ")?;
                Some((plain, more.strip_prefix("and ").unwrap_or(more)))
            });
            match further {
                Some((plain, more)) => (format!("{plain}, always"), Some(more.to_owned())),
                None if never => ("Never allow".to_owned(), Some(name.to_owned())),
                None => ("Always allow".to_owned(), Some(name.to_owned())),
            }
        })
        .collect();
    named
        .iter()
        .zip(choices)
        .map(|((button, means), offered)| {
            let alone = named.iter().filter(|(other, _)| other == button).count() == 1;
            match means {
                Some(means) if alone => (button.clone().into(), Some(format!("{button}: {means}").into())),
                _ => (offered.name.trim().to_owned().into(), None),
            }
        })
        .collect()
}

fn pushed_line(ci: &tern_proto::Ci) -> SharedString {
    let short: String = ci.commit.chars().take(7).collect();
    if ci.branch.is_empty() {
        format!("Pushed {short}").into()
    } else {
        format!("Pushed {short} to {}", ci.branch).into()
    }
}

fn file_count(count: u32) -> String {
    if count == 1 { "1 file".to_owned() } else { format!("{count} files") }
}

fn files_of(changes: &Changes, projects: usize) -> SharedString {
    let files = file_count(changes.files);
    match changes.projects.as_slice() {
        [only] if projects > 1 => format!("{files} in {only}").into(),
        several if several.len() < projects && !several.is_empty() => {
            format!("{files} in {} projects", several.len()).into()
        }
        _ => files.into(),
    }
}

fn files_in(changes: &Changes) -> SharedString {
    let files = file_count(changes.files);
    match changes.projects.as_slice() {
        [] => files.into(),
        [only] => format!("{files} · {only}").into(),
        several => format!("{files} · {} projects", several.len()).into(),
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

fn handed_says(handed: &Handed) -> SharedString {
    format!("{} to save", file_count(handed.files)).into()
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
                let key = stored(file.with_untracked(tern_client::asked_by));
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
                            SharedString::from(file.with(|file| tern_client::address(&from, file)))
                        };
                        let look = move || {
                            let from = open().and_then(|open| open.from).unwrap_or_default();
                            let pictures: Vec<(SharedString, SharedString)> = files()
                                .iter()
                                .filter(|file| file.place.is_empty() && is_picture(&file.name))
                                .map(|file| (file.name.clone().into(), tern_client::address(&from, file).into()))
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
                if file.place.is_empty() { tern_client::asked_by(file) } else { file.place.clone() }
            };
            let to_save = move || files().into_iter().filter(|file| file.place.is_empty()).collect::<Vec<_>>();
            let waits = when(move || open().is_some_and(|open| open.from.is_none()), || waiting("Opening\u{2026}"));
            let here = this_device();
            let words = SharedString::from(match (attached, phone) {
                (true, true) => {
                    format!("What was attached to what was said in this session. Save puts a file on this {here}.")
                }
                (true, false) => "What was attached to what was said in this session. Save puts a file in this \
                                  computer\u{2019}s Downloads folder."
                    .to_owned(),
                (false, true) => format!("Save puts a file on this {here} and offers where it goes from there."),
                (false, false) => "Save puts a file in this computer\u{2019}s Downloads folder.".to_owned(),
            });
            let list = feed(view().gap_1().pt_3().child(note(words)).child(view().child(each(files, known, file))));
            let body = view().flex_1().child(list).child(waits);
            let all = when(
                move || to_save().len() > 1,
                move || {
                    button(Variant::Default, Size::Sm, "Save all").on_press(move || {
                        for file in to_save() {
                            let key = tern_client::asked_by(&file);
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
            let files =
                move || of().and_then(|session| session.changes).map(|changes| files_in(&changes)).unwrap_or_default();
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
                move || at.get().to_string().into(),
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

fn face(desk: Desk, host: Host, of: impl Fn() -> SessionSummary + Copy + 'static) -> impl Fn() -> Face + Copy {
    move || {
        let session = of();
        let says =
            match background_says(&session).filter(|(_, since)| *since > 0 && session.state != SessionState::Running) {
                Some((says, _)) => says,
                None => SharedString::from(session.says.clone()),
            };
        Face {
            state: shown_state(&session),
            folders: session.projects.iter().cloned().map(SharedString::from).collect(),
            title: session.title.clone().into(),
            place: place_line(desk, host, &session.projects),
            agent: session.agent.clone().into(),
            says,
            when: when_line(&session, host.now_ms()),
            settles: acts(&session).iter().any(|act| act.key == SETTLE),
        }
    }
}

fn listed(desk: Desk, host: Host, id: SessionId) -> impl IntoElement {
    let id = stored(id);
    let id = move || id.get();
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    let row = SessionRow(face(desk, host, of)).listed(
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

fn opened(desk: Desk, host: Host, id: SessionId, field: LineField) -> impl IntoElement {
    let id = stored(id);
    let id = move || id.get();
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    let state = move || of().state;
    let live = move || matches!(state(), SessionState::Running | SessionState::Waiting);
    let waits = move || of().request.is_some();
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
        when(waits, move || {
            let session = of();
            let place = request_place(desk, host, &session.projects);
            session.request.map(|request| asks(host, session.id, request, place))
        })
    };
    let offered = computed(move || of().ci.filter(|ci| ci.state == CiState::Offered));
    let ci_offer = when(
        move || offered.with(Option::is_some),
        move || {
            let pushed = offered.get_untracked().map(|ci| pushed_line(&ci)).unwrap_or_default();
            let watch = button(Variant::Primary, Size::Md, "Watch CI").on_press(move || host.watch_ci(&id(), true));
            let no = button(Variant::Default, Size::Md, "No").on_press(move || host.watch_ci(&id(), false));
            let what = "Tern asks GitHub how its checks went, says if they fail, and offers to fix them.";
            request_card("Watch the CI of this push?", pushed, what, vec![watch, no], Vec::new())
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
        ))
        .child(stopped)
        .child(request())
        .child(ci_offer)
        .child(queued(host, id, live));
    following(unfolded(detail), sent, live)
}

fn results(host: Host, id: SessionId) -> View {
    let id = stored(id);
    let id = move || id.get();
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    let changed = move || of().changes;
    let changes = when(
        move || changed().is_some(),
        move || {
            let says = move || changed().map(|changes| files_of(&changes, of().projects.len())).unwrap_or_default();
            result_chip(ResultKind::Changes, "Changes", says).on_press(move || host.open_changes(&id()))
        },
    );
    let gave = move || of().handed;
    let files = when(
        move || gave().is_some(),
        move || {
            let says = move || gave().map(|handed| handed_says(&handed)).unwrap_or_default();
            result_chip(ResultKind::File, "Files", says).on_press(move || host.open_files(&id(), false))
        },
    );
    let went = move || of().attached;
    let attached = when(
        move || went().is_some(),
        move || {
            let says = move || {
                went().map(|attached| SharedString::from(format!("{} attached", attached.files))).unwrap_or_default()
            };
            result_chip(ResultKind::Attached, "Attached", says).on_press(move || host.open_files(&id(), true))
        },
    );
    let ci = computed(move || of().ci);
    let checks = dynamic(move || match ci.get() {
        Some(ci) if matches!(ci.state, CiState::Running | CiState::Passed | CiState::Failed) => untracked(|| {
            let says = match ci.state {
                CiState::Running => "Running",
                CiState::Passed => "Passed",
                _ => "Failed",
            };
            let url = ci.url;
            result_chip(ResultKind::Ci(ci.state), "CI", move || says.into())
                .on_press(move || {
                    if !url.is_empty() {
                        drop(open_url(url.clone()));
                    }
                })
                .into_element()
        }),
        _ => view().into_element(),
    });
    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_x_2()
        .gap_y_1()
        .child(changes)
        .child(files)
        .child(attached)
        .child(checks)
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

fn inbox(desk: Desk, finder: ElementRef) -> (impl IntoElement, impl IntoElement, impl IntoElement) {
    let held = move |holds: Holds| {
        move || desk.sessions().into_iter().filter(|listed| holds(desk, listed)).collect::<Vec<_>>()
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
        .child(group(
            "Working",
            Tone::Live,
            count(working),
            Some("Nothing is running"),
            each(begun(working), Listed::key, listed_row(desk)),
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
    let field = move || {
        let typed = move || desk.searching().unwrap_or_default();
        search_field(finder, typed, move |typed| desk.search_for(typed), move || desk.end_search())
    };
    (when(move || desk.searching().is_some(), field), groups, folds)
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
            let tries = view()
                .gap_2()
                .pt_2()
                .child(note("Not sure what to say? Try one of these.").text_center())
                .child(TRY.into_iter().map(offer).collect::<Vec<_>>());
            notice(
                "Nothing here yet",
                if host.elsewhere() {
                    "Say what you want in the line below. It keeps going on your host when you put this down."
                } else {
                    "Say what you want in the line below. It keeps going on this computer when you close this window."
                },
                tries,
            )
            .into_element()
        }
        Showing::NoHost => dynamic(move || match desk.start_failed() {
            Some(why) => untracked(|| {
                let again = button(Variant::Primary, Size::Md, "Try again").on_press(move || desk.start_host());
                notice("Tern\u{2019}s host did not start", why, again).into_element()
            }),
            None => untracked(|| view().flex_1().child(waiting("Starting Tern\u{2019}s host\u{2026}")).into_element()),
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
                    "On the computer, open Tern\u{2019}s Settings, then Devices, and choose Add a device. Type the \
                     code it shows, or scan it. This {} needs to be on the same Wi\u{2011}Fi.",
                    this_device()
                )
            } else if cfg!(target_os = "android") {
                format!(
                    "On the computer, open Tern\u{2019}s Settings, then Devices, and choose Add a device. Type the \
                     code it shows, or point this {0}\u{2019}s camera at it. This {0} needs to be on the same \
                     Wi\u{2011}Fi.",
                    this_device()
                )
            } else {
                "On the computer, open Tern\u{2019}s Settings, then Devices, and choose Add a device. Type the code \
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
             Tern keeps trying.",
            None::<View>,
        )
        .into_element(),
    }
}

fn filling(desk: Desk) -> Showing {
    if desk.has_sessions() { Showing::Sessions } else { showing(desk.current()) }
}

fn column(desk: Desk, field: LineField, finder: ElementRef, bars: Option<Bars>) -> impl IntoElement {
    let host = computed(move || desk.current());
    let open = computed(move || desk.current().open_session().map(|session| session.id));
    let filling = computed(move || filling(desk));
    let list = dynamic(move || {
        let now = filling.get();
        if now == Showing::Sessions {
            return untracked(|| {
                let (head, groups, folds) = inbox(desk, finder);
                column_list(head, groups, folds).into_element()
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
                stacked(key, bar, move || back_to_list(host), opened(desk, host, id, field))
            })
        })
    });
    stack(stacked("under", bars.map(Bars::list), || {}, list), session)
}

const RECENT_PROJECTS: usize = 3;

fn start(desk: Desk, host: Host, field: LineField) -> impl IntoElement {
    let projects = move || desk.recent_projects(RECENT_PROJECTS);
    let project = move |known: ReadSignal<(Host, tern_proto::Project)>, _| {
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
    let key = |(host, project): &(Host, tern_proto::Project)| (host.key(), project.id.clone());
    let recent = view()
        .gap_5()
        .child(when(move || !projects().is_empty(), move || listing("Projects", each(projects, key, project))));
    let words = move || {
        let phone = cfg!(any(target_os = "ios", target_os = "android"));
        let leaves = if phone { "when you put this down" } else { "when this window is closed" };
        let on = match host.elsewhere() {
            _ if desk.several() => "the computer whose folder you choose".into(),
            true => host.host_name().unwrap_or_else(|| "your host".into()),
            false => "this computer".into(),
        };
        SharedString::from(format!(
            "It runs on {on} and keeps going {leaves}. A session that needs you comes to the top of the list."
        ))
    };
    home("Say what you want", words, recent)
}

fn pane(desk: Desk, field: LineField) -> impl IntoElement {
    let host = computed(move || desk.current());
    let open = computed(move || desk.current().open_session().map(|session| session.id));
    let showing = computed(move || showing(desk.current()));
    let offers = computed(move || desk.has_sessions() || !desk.recent_projects(1).is_empty());
    dynamic(move || {
        let (host, open, showing, offers) = (host.get(), open.get(), showing.get(), offers.get());
        untracked(|| match (open, showing) {
            (Some(id), _) => opened(desk, host, id, field).into_element(),
            (None, Showing::Sessions | Showing::Nothing) if offers => start(desk, host, field).into_element(),
            (None, other) => nothing(desk, host, field, other),
        })
    })
}

fn runs(desk: Desk) -> impl IntoElement {
    let names = move || {
        let projects = desk.current().open_session().map(|session| session.projects).unwrap_or_default();
        projects.into_iter().map(SharedString::from).collect::<Vec<_>>()
    };
    place_mark(move || on_computer(desk, desk.current()), names, move || desk.current().open_branch())
}

fn where_to_work(desk: Desk) -> impl IntoElement {
    let computers = move || {
        let current = desk.current();
        let computer = |host: Host| {
            let chosen = host == current;
            let place = |(project, ticked): (tern_proto::Project, bool)| Place {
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
        move || on_computer(desk, desk.current()),
        move || desk.current().chosen_names(),
        move || desk.current().chosen_branch(),
    );
    view().flex_row().flex_shrink(1.0).min_w(px(0.0)).items_center().gap_1().child(picker.build(chip))
}

const CHIP_GAP: f32 = 4.0;
const ROOMY: f32 = 10_000.0;

fn worktree(desk: Desk) -> impl IntoElement {
    when(
        move || desk.current().can_work_apart(),
        move || worktree_check(move || desk.current().works_apart(), move |apart| desk.current().work_apart(apart)),
    )
}

fn scope(desk: Desk) -> impl IntoElement {
    let continuing = computed(move || desk.current().open_session().is_some());
    let shown = dynamic(move || {
        let continuing = continuing.get();
        untracked(|| if continuing { runs(desk).into_element() } else { where_to_work(desk).into_element() })
    });
    let open = computed(move || desk.current().open_session().map(|session| (desk.current(), session.id)));
    let made = dynamic(move || match open.get() {
        Some((host, id)) => untracked(|| results(host, id)).into_element(),
        None => view().into_element(),
    });
    let room = signal(ROOMY);
    let place = view()
        .flex_row()
        .flex_shrink(0.0)
        .min_w(px(0.0))
        .max_w(move || px((room.get() - LEAST_AGENT - CHIP_GAP).max(0.0)))
        .child(shown);
    let chosen = view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap(px(CHIP_GAP))
        .child(place)
        .child(agent(desk))
        .child(worktree(desk));
    view()
        .flex_1()
        .flex_row()
        .flex_wrap()
        .min_w(px(0.0))
        .items_center()
        .gap(px(CHIP_GAP))
        .on_layout(move |bounds: &Bounds<Points>| room.set(bounds.size.width.0))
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

fn goes_along(desk: Desk) -> impl IntoElement {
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
        .child(offer_list("Use", commands, Choosing { at, by }, using))
        .child(offer_list("Point at", offers, Choosing { at, by }, pick))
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
        let taker = |agent: tern_proto::AgentOffer| {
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
        let option = |option: tern_proto::AgentOption| {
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

fn placeholder(quoting: bool, open: bool, going: bool) -> &'static str {
    let short = compact();
    match (quoting, open, going) {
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
    let live =
        move || open().is_some_and(|session| matches!(session.state, SessionState::Running | SessionState::Waiting));
    let plan = move || open().filter(|_| live()).map(|session| host().plan_of(&session.id)).unwrap_or_default();
    let planned = computed(move || !plan().is_empty());
    let tasks = computed(move || open().is_some_and(|session| !session.tasks.is_empty()));
    let says = move || open().and_then(|session| background_says(&session));
    let details = move || {
        if let Some(session) = open() {
            host().open_background(&session.id);
        }
    };
    let shown = computed(move || open().map(|session| session.id));
    view().gap_1p5().pointer_events(PointerEvents::BoxNone).child(dynamic(move || {
        drop(shown.get());
        untracked(|| {
            view()
                .gap_1p5()
                .pointer_events(PointerEvents::BoxNone)
                .child(when(move || planned.get(), move || plan_card(plan, true, true)))
                .child(when(move || tasks.get(), move || in_background(says, details)))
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
                    placeholder(
                        desk.quotes().with(|quotes| !quotes.is_empty()),
                        host().open_session().is_some(),
                        going(),
                    )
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
                over: Some(view().gap_1().child(editing(desk)).child(goes_along(desk)).into_element()),
                on_files: Some(Box::new(move |given: Given| {
                    desk.attach(given.found);
                    desk.paste(given.made, given.too_large);
                })),
                on_choose_files: Some(Box::new(move || desk.choose_files())),
                takes_return: Some(Box::new(move || desk.take_offered())),
            }
            .build(
                Some(add_menu(move || ways_to_add(host()), move |way| add(desk, way))),
                Some(scope(desk)),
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
        .child(over(|host| result(host).into_element()))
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
            if desk.has_sessions() {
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
        let (head, groups, folds) = inbox(desk, finder);
        let side = stacked("side", Some(bars.side()), || {}, side_list(head, groups, folds, agents_update(desk)));
        let pane = stacked("pane", Some(bars.pane()), || {}, pane(desk, field));
        let (side, pane) = (stack(side, None::<View>), stack(pane, None::<View>));
        let top = Top::<View>::System;
        frame(top, side, pane, move || beside(desk), trouble, line, cover)
    } else if panes() {
        let (bar, pane) = (top(desk, field, open, ways, finder), pane(desk, field));
        let (head, groups, folds) = inbox(desk, finder);
        let side = side_list(head, groups, folds, side_foot(desk, open));
        frame(Top::Own(bar), side, pane, move || beside(desk), trouble, line, cover)
    } else if is_desktop() {
        let bar = top(desk, field, open, ways, finder);
        frame(Top::Own(bar), column(desk, field, finder, None), None::<View>, || true, trouble, line, cover)
    } else {
        let bars = Bars { desk, field, open, finder };
        let top = Top::<View>::System;
        frame(top, column(desk, field, finder, Some(bars)), None::<View>, || true, trouble, line, cover)
    }
}

pub(crate) fn sessions() -> impl IntoElement {
    terminal::emulators();
    let desk = Desk::start();
    notices::watch(desk);
    let open: Open = signal(None);
    let ways = Ways { desk, open, history: History::start(desk) };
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
    fn a_running_session_says_how_long_its_turn_has_run() {
        let now = 1_000_000_000.0;
        let since = |minutes: f64| (now - minutes * 60_000.0) as u64;
        let running =
            |since_ms: u64| SessionSummary { state: SessionState::Running, since_ms, ..gone(&SessionId("w1".into())) };
        assert_eq!(when_line(&running(since(0.5)), now), "Working");
        assert_eq!(when_line(&running(since(12.0)), now), "Working 12 min");
        assert_eq!(when_line(&running(since(60.0)), now), "Working 1 h");
        assert_eq!(when_line(&running(since(95.0)), now), "Working 1 h 35 min");
        assert_eq!(when_line(&running(0), now), "Working");
    }

    #[test]
    fn a_clock_that_runs_behind_the_hosts_still_says_just_now() {
        assert_eq!(ago(1_000.0, 90_000), "Just now");
    }

    fn offered(name: &str, kind: ChoiceKind) -> Choice {
        Choice { id: name.into(), name: name.into(), kind }
    }

    fn names(choices: &[Choice]) -> Vec<(String, Option<String>)> {
        named(choices)
            .into_iter()
            .map(|(button, means)| (button.to_string(), means.map(|means| means.to_string())))
            .collect()
    }

    #[test]
    fn a_choice_for_more_than_this_once_is_short_on_its_button_and_whole_under_it() {
        let claude = [
            offered("Yes", ChoiceKind::AllowOnce),
            offered("Yes, and allow access to tide-tables/ and similar commands", ChoiceKind::AllowAlways),
            offered("No", ChoiceKind::RejectOnce),
        ];
        let always = "Yes, always: allow access to tide-tables/ and similar commands";
        assert_eq!(
            names(&claude),
            [("Yes".into(), None), ("Yes, always".into(), Some(always.into())), ("No".into(), None)]
        );
        let alone = [offered("Allow every edit for the rest of this host", ChoiceKind::AllowAlways)];
        let whole = "Always allow: Allow every edit for the rest of this host";
        assert_eq!(names(&alone), [("Always allow".into(), Some(whole.into()))]);
    }

    #[test]
    fn a_choice_keeps_its_agents_name_where_a_short_one_would_not_tell_it_apart() {
        let short = [offered("Allow", ChoiceKind::AllowOnce), offered("Always allow", ChoiceKind::AllowAlways)];
        assert_eq!(names(&short), [("Allow".into(), None), ("Always allow".into(), None)]);
        let told = [offered("No, and tell it what to do differently", ChoiceKind::RejectOnce)];
        assert_eq!(names(&told), [("No, and tell it what to do differently".into(), None)]);
        let two = [
            offered("Allow every edit in this folder", ChoiceKind::AllowAlways),
            offered("Allow every edit on this computer", ChoiceKind::AllowAlways),
        ];
        assert_eq!(
            names(&two),
            [("Allow every edit in this folder".into(), None), ("Allow every edit on this computer".into(), None)]
        );
    }

    #[test]
    fn a_sessions_changes_say_how_many_files_and_where() {
        let changes = |files, projects: &[&str]| Changes {
            turn: 1,
            files,
            projects: projects.iter().map(|name| (*name).to_owned()).collect(),
        };
        assert_eq!(files_in(&changes(1, &["storefront"])), "1 file · storefront");
        assert_eq!(files_of(&changes(1, &["storefront"]), 1), "1 file");
        assert_eq!(files_of(&changes(5, &["storefront", "storefront-web", "storefront-ios"]), 3), "5 files");
        assert_eq!(files_of(&changes(2, &["storefront-web"]), 3), "2 files in storefront-web");
        assert_eq!(files_of(&changes(4, &["storefront", "storefront-web"]), 3), "4 files in 2 projects");
        assert_eq!(files_in(&changes(5, &["storefront", "storefront-web", "storefront-ios"])), "5 files · 3 projects");
    }

    #[test]
    fn a_session_with_no_project_says_so() {
        assert_eq!(projects_line(&[]), "No folder");
        assert_eq!(projects_line(&["storefront".into(), "storefront-web".into()]), "storefront · storefront-web");
    }
}
