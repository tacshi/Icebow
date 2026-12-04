use std::rc::Rc;

use gannet_client::Link;
use gannet_proto::{
    AgentCommand, Base, Branching, CiState, HandedFile, HostSettings, ProjectId, Quote, RoleAccess, SessionId,
    SessionState, SessionSummary,
};
use nsh_base::theme;
use nsh_core::{keymap::When, prelude::*};

mod bars;
mod beside;
mod changes;
mod diff_comment;
mod glance;
mod inbox;

use bars::Bars;
use inbox::{gone, inbox, shown_state, when_line};

use super::{
    activity, background, canvas, file, github,
    history::{Go, History},
    looking, palette, requests, review,
    settings::{self, Open},
    simulator, stage, terminal, tray,
};
use crate::{
    desk::{self, Desk, Offered},
    host::{Host, Saved, this_device},
    scanner::scans,
    stage::SurfaceId,
    timeline::{self, Block, Going, is_picture, is_video},
    ui::{
        Adding, AgentMenu, Along, BarTitle, BranchChoice, BranchMenu, Choosable, Choosing, Computer, FolderBrowser,
        Given, HostGlowInput, Icon, Line, LineField, Listing, Mentions, Named, Offer, OpenLink, Pick, Place,
        Corner, QuotaEntry, Quoting, RoleCardStatus, RoleCards, STRONG, Shot, Shown, Size, Stop, TILE, Taker, Top,
        Type, Unfolded, Updates, Updating, Variant, Waiting, WherePicker, add_menu, along_row, away_mark, bar,
        border_glow, button, clear_where_chip, column_list, compact, corner, feed, file_size, fingers, following,
        following_in_stage, foot_icon_button, for_form, frame, glyph_tile, history, home, home_around_line, icon,
        label, leave_room_underneath, list_head, listed as named_row, listing_with, note, notice, offer_card,
        offer_list, pairing, panes, path_line, picked_tile_row, picture, pictures, place_mark, project_mark,
        quota_sheet, quota_strip, quota_subtitle, quoted, resolve_glow, result_frame, row, row_button, search_field,
        segmented_words, side_list, side_search, small_icon_button, stack, stacked, steps_aside, suggestion, toast,
        todos_card, unfolded, update_button, waiting, waiting_list, way_button, where_chip, worktree_check,
    },
    voice,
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

    /// Whether something lies over the pane and the list: Settings, Quota, Palette, a result, GitHub, pictures.
    fn over(&self) -> bool {
        let host = self.desk.current();
        let over = host.shown().is_some()
            || host.files().is_some()
            || host.background().is_some()
            || host.opened_file().is_some();
        let over = over
            || host.reviewed().is_some()
            || host.tray().is_some()
            || self.gh.with(Option::is_some)
            || self.quota.get()
            || self.palette.with(Option::is_some);
        self.open.with(Option::is_some) || over || host.pictures().is_some() || looking::active_host(self.desk).is_some()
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
        if !untracked(|| self.over()) {
            return self.desk.end_glance();
        }
        batch(|| {
            host.close_tray();
            github::close(host, self.gh);
            host.close_result();
            host.close_plan();
            host.close_file();
            host.close_files();
            host.close_background();
            looking::stop_all(self.desk);
        });
    }

    fn leave(&self) {
        if untracked(|| self.covered()) {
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
        if !panes() || untracked(|| self.covered()) {
            self.leave();
        }
    }

    fn takes_back(&self) -> bool {
        let (covered, open, composing, searching) = untracked(|| {
            (
                self.covered(),
                self.desk.current().shown_session().is_some(),
                self.composing.get(),
                self.desk.searching().is_some_and(|typed| !typed.is_empty()),
            )
        });
        if covered || (panes() && open) {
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
        None => BarTitle::plain("Gannet"),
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

fn show_in_quota_strip(agent: &gannet_proto::AgentOffer) -> bool {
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
    let tunnels = move || -> Vec<(Host, crate::host::Tunnel)> {
        desk.hosts()
            .into_iter()
            .filter(Host::elsewhere)
            .flat_map(|host| host.tunnels().into_iter().map(move |tunnel| (host, tunnel)))
            .collect()
    };
    when(
        move || is_desktop() && !tunnels().is_empty(),
        move || {
            let rows = each(
                tunnels,
                |(host, tunnel)| format!("{}:{}", host.key(), tunnel.remote),
                move |entry, _| {
                    let (host, tunnel) = entry.get_untracked();
                    let label = move || {
                        let where_to = host.computer_name();
                        if tunnel.local == tunnel.remote {
                            SharedString::from(format!(":{} \u{2192} {where_to}", tunnel.remote))
                        } else {
                            SharedString::from(format!(":{} \u{2192} {where_to}:{}", tunnel.local, tunnel.remote))
                        }
                    };
                    let url = format!("http://127.0.0.1:{}", tunnel.local);
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .py_1()
                        .child(note(label).flex_1().min_w(px(0.0)).number_of_lines(1))
                        .child(small_icon_button(Icon::External, || "Open in browser".into()).on_press(move || {
                            drop(open_url(&url));
                        }))
                        .child(small_icon_button(Icon::Close, || "Stop tunnel".into()).on_press(move || {
                            host.stop_forward(tunnel.remote);
                        }))
                },
            );
            view()
                .pb_2()
                .mb_1()
                .border_b(px(0.5))
                .border_color(|| nsh_base::theme().border)
                .gap_1()
                .child(note("Active tunnels"))
                .child(rows)
        },
    )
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

fn pushed_line(ci: &gannet_proto::Ci) -> SharedString {
    let short: String = ci.commit.chars().take(7).collect();
    if ci.branch.is_empty() {
        format!("Pushed {short}").into()
    } else {
        format!("Pushed {short} to {}", ci.branch).into()
    }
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
                    1 => file_size(all),
                    several => format!("{several} files \u{00b7} {}", file_size(all)),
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
                    let bytes = file_size(file.with(|file| file.bytes));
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
                            host.show_pictures(pictures, first, None);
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
            let (glyph, called) = if attached { (Icon::Attach, "Attached") } else { (Icon::File, "Files") };
            let list = feed(called, view().pt_3().child(each(files, known, file)));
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
            result_frame(glyph, called, of, move || host.close_files(), all, body)
        },
    )
}

/// Quotes the picture `shot`, from the conversation of `session`, in what is said next there,
/// pointed at where the host keeps it when it is one the host keeps, and puts the pictures away.
fn quote_picture(host: Host, session: SessionId, shot: Shot, field: LineField) {
    let kept = host.attached_from(&session).and_then(|from| timeline::kept_at(&from, &shot.src));
    host.ask_about(&session, Quote::picture(&shot.name, &kept.unwrap_or_else(|| shot.src.to_string())));
    host.close_pictures();
    field.focus();
}

fn looked_at(host: Host, field: LineField) -> impl IntoElement {
    when(
        move || host.pictures().is_some(),
        move || {
            let (first, said_in) = host.pictures().map_or((0, None), |shown| (shown.first, shown.said_in));
            let all = move || {
                let shown = host.pictures().map(|shown| shown.all).unwrap_or_default();
                shown.into_iter().map(|(name, src)| Shot { name, src }).collect::<Vec<_>>()
            };
            pictures(
                all,
                first,
                move |shot, on_copied| host.copy_picture(shot.src, on_copied),
                move |shot, on_saved| host.save_picture(shot.name, shot.src, on_saved),
                said_in.map(|session| move |shot| quote_picture(host, session.clone(), shot, field)),
                move || host.close_pictures(),
            )
        },
    )
}

fn result(host: Host) -> impl IntoElement {
    changes::result(host)
}

/// What words name, as the desk knows it: the sessions on their own computer by their id, those on
/// another by their id and that computer's name, and the files of the session they are said in.
struct Known {
    desk: Desk,
    /// The computer and the session the words are said in; `None` for the Line's, written on the
    /// computer it speaks to.
    said_in: Option<(Host, SessionId)>,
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
            if host.elsewhere() && is_desktop() {
                self.desk.open_remote_path(*host, session, path, None, None);
            } else {
                host.open_file(session, path);
            }
        }
    }
}

fn opened(desk: Desk, host: Host, id: SessionId, field: LineField, gh: github::Open) -> impl IntoElement {
    opened_feed(desk, host, id, field, gh, false)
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
    let failover_offer = when(
        move || paused_failover.with(Option::is_some),
        move || {
            let Some((sid, paused, candidates)) = paused_failover.get_untracked() else {
                return view().into_element();
            };
            let primary_name = candidates[0].name.clone();
            let what = paused_failover_note(&paused, host.now_ms(), &primary_name, candidates.len());
            let title = if candidates.len() == 1 {
                format!("Continue with {primary_name}?")
            } else {
                "Continue with another agent?".to_owned()
            };
            let buttons: Vec<AnyElement> = candidates
                .into_iter()
                .enumerate()
                .map(|(index, agent)| {
                    let variant = if index == 0 { Variant::Primary } else { Variant::Default };
                    let sid = sid.clone();
                    let agent_id = agent.id.clone();
                    button(variant, Size::Sm, format!("Continue with {}", agent.name))
                        .on_press(move || host.continue_with_agent(&sid, &agent_id))
                        .into_element()
                })
                .collect();
            let dismiss_sid = sid.clone();
            let dismiss_since = paused.since_ms;
            offer_card(title, "", what, buttons, move || {
                dismissed_pause.set(Some((dismiss_sid.clone(), dismiss_since)));
            })
            .test_id("failover-offer")
            .into_element()
        },
    );
    let quoting = Quoting::new();
    provide_context(quoting);
    provide_context(Unfolded(host.unfolded(&id())));
    provide_context(RoleCards {
        status: Rc::new(move |child: &SessionId| {
            let summary = host.session(child)?;
            Some(RoleCardStatus {
                state: shown_state(&summary),
                says: SharedString::from(summary.says),
                viewing: desk.is_beside(&host, child),
                read_only: summary.role.as_ref().is_none_or(|role| role.access == gannet_proto::RoleAccess::ReadOnly),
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
                Some(role) if !role.ready => desk.choose_role_agent(host, role, ask.to_owned()),
                Some(_) => host.run_role(&untracked(id), handle, ask.to_owned()),
                None => host.say(format!("@{handle} is no longer a role on this computer.")),
            }
        }),
        send_to_main: untracked(of).role.map(|role| {
            let parent = role.parent;
            let handle = role.handle;
            Rc::new(move |words: &str| {
                host.ask_about(&parent, gannet_proto::Quote::from(words.trim()));
                let draft = desk.draft();
                if draft.get_untracked().trim().is_empty() {
                    let lead = match handle.as_str() {
                        "reviewer" => format!("Address @{handle}'s findings:"),
                        "brainstormer" => format!("Implement based on @{handle}:"),
                        "debugger" => format!("Fix based on @{handle}'s diagnosis:"),
                        _ => format!("Use @{handle}:"),
                    };
                    draft.set(lead);
                }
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
                    "Brainstorming in the right pane \u{2014} reply there, or click Send to Main when you\u{2019}re \
                     ready to start.",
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
            Some(Rc::new(Known { desk, said_in: Some((host, id())) })),
            move |quote| {
                let target = untracked(of).role.map(|r| r.parent).unwrap_or_else(id);
                host.ask_about(&target, quote);
                field.focus();
            },
            move |all, first| host.show_pictures(all, first, Some(id())),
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
                move || row(button(Variant::Default, Size::Sm, "Send now").on_press(move || host.release(&id()))),
            );
            waiting_list(heading, held, move |key: &SharedString| host.withdraw(&id(), key), send)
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

fn nothing(desk: Desk, host: Host, field: LineField, composing: Signal<bool>, showing: Showing) -> AnyElement {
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
        Showing::Unpaired if desk.asking_mode() => settings::role(desk).into_element(),
        Showing::Unpaired => {
            let asking = desk.asking_mode();
            let title = if asking { "How will you use Gannet here?" } else { "Pair with your computer" };
            let about = if asking {
                "Connect to a computer that already runs Gannet, or start a local host on this one. You can change \
                 this anytime in Settings \u{2192} General."
                    .to_owned()
            } else if scans() {
                format!(
                    "On the computer, open Gannet\u{2019}s Settings, then Devices, and choose Add a device. Type the \
                     code it shows, or scan it. This {} needs to be on the same Wi\u{2011}Fi.",
                    this_device()
                )
            } else {
                "On the computer, open Gannet\u{2019}s Settings, then Devices, and choose Add a device. Type the code \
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
             Gannet keeps trying.",
            None::<View>,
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
    let open = computed(move || desk.current().shown_session().map(|session| session.id));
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
        untracked(|| nothing(desk, host, field, composing, now))
    });
    #[derive(Clone, PartialEq)]
    enum Page {
        Opened(Host, SessionId),
        Composing,
    }
    let page = computed(move || match open.get() {
        Some(id) => Some(Page::Opened(host.get(), id)),
        None if bars.is_some() && composing.get() => Some(Page::Composing),
        None => None,
    });
    let session = dynamic(move || {
        let target = page.get();
        untracked(|| match target {
            Some(Page::Opened(host, id)) => {
                let key = format!("{}/{}", host.place().home().display(), id.0);
                let bar = bars.map(|bars| bars.session(host, id.clone()));
                Some(stacked(key, bar, move || back_to_list(host), opened(desk, host, id, field, gh)))
            }
            Some(Page::Composing) => {
                let bar = bars.map(Bars::composing);
                Some(stacked("new-session", bar, move || stop_composing(composing), start(desk, field)))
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
        if settling.get() {
            kept.borrow_mut().clear();
        }
        let shown = keep_order(&mut kept.borrow_mut(), ranked, |(host, project, _)| (host.key(), project.id.clone()));
        shown.into_iter().take(RECENT).collect::<Vec<_>>()
    });
    let last_project: Signal<Option<(Host, ProjectId)>> = signal(None);
    let pick = move |there: Host, project: &ProjectId| {
        last_project.set(Some((there, project.clone())));
        desk.start_in(&there, project);
        field.focus();
    };
    let choose_chat = move || {
        let here = desk.current();
        if !here.chose_none()
            && let Some((project, _)) = here.projects().into_iter().find(|(_, ticked)| *ticked)
        {
            last_project.set(Some((here, project.id)));
        }
        here.work_in_no_folder();
        field.focus();
    };
    let choose_projects = move || {
        if desk.current().chose_none() {
            if let Some((there, id)) = last_project.get_untracked() {
                desk.start_in(&there, &id);
            } else if let Some((there, project, _)) = recent.get_untracked().first() {
                desk.start_in(there, &project.id);
            }
        }
        field.focus();
    };
    let looked = std::cell::Cell::new(false);
    effect(move || {
        if looked.get() {
            return;
        }
        let here = desk.current();
        if !here.chose_none() {
            return looked.set(true);
        }
        if let Some((_, latest, _)) = recent.get().into_iter().find(|(there, ..)| *there == here) {
            looked.set(true);
            untracked(|| {
                last_project.set(Some((here, latest.id.clone())));
                here.work_in(&latest.id);
            });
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
    let project = move |known: ReadSignal<(Host, gannet_proto::Project, u64)>, _| {
        let (there, project, _) = known.get_untracked();
        let (id, name) = (project.id.clone(), SharedString::from(project.name.clone()));
        let computer = on_computer(desk, there).map(|computer| note(computer).number_of_lines(1).flex_shrink_0());
        let path = path_line(there.written(&project.path)).flex_shrink(1.0);
        let under = view().flex_row().items_center().gap_1p5().min_w(px(0.0)).child(computer).child(path);
        let used = move || SharedString::from(timeline::brief(there.now_ms(), known.with(|known| known.2)));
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
    let key = |(host, project, _): &(Host, gannet_proto::Project, u64)| (host.key(), project.id.clone());
    let all = move || desk.projects().len();
    let more = move || SharedString::from(format!("All projects ({})", all()));
    let where_listed = use_context::<WhereListed>();
    let open_all = move || {
        if let Some(WhereListed(listed)) = where_listed {
            listed.set(true);
        }
    };
    let folderless = move || desk.current().chose_none();
    let mode_key = move || if folderless() { "chat" } else { "projects" };
    let on_mode = move |which: &'static str| match which {
        "chat" => choose_chat(),
        _ => choose_projects(),
    };
    let listed = move || {
        let switcher = segmented_words("Start in", vec![("projects", "Projects"), ("chat", "Chat")], mode_key, on_mode);
        let rows = dynamic(move || {
            if folderless() {
                let under = note("No folder \u{00b7} general assistant").number_of_lines(1);
                return picked_tile_row(glyph_tile(Icon::Chat), "Just chat", under, view(), folderless)
                    .accessibility_label("Just chat, no folder")
                    .on_press(choose_chat)
                    .into_element();
            }
            each(move || recent.get(), key, project).into_element()
        });
        let listed = listing_with(switcher, more, move || !folderless() && all() > RECENT, open_all, rows);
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
        Opened(Host, SessionId),
        Welcome(&'static str),
        Start,
        Nothing(Host, Showing),
    }
    let shown = computed(move || {
        let host = desk.current();
        if let Some(session) = host.shown_session() {
            return Pane::Opened(host, session.id);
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
            Pane::Opened(host, id) => opened(desk, host, id, field, gh).into_element(),
            Pane::Welcome(step) => settings::welcome(desk, step, settings_open),
            Pane::Start => start(desk, field).into_element(),
            Pane::Nothing(host, other) => nothing(desk, host, field, composing, other),
        })
    })
}

fn runs(desk: Desk) -> impl IntoElement {
    let names = move || {
        let projects = desk.current().open_session().map(|session| session.projects).unwrap_or_default();
        projects.into_iter().map(SharedString::from).collect::<Vec<_>>()
    };
    let paused = when(
        move || desk.current().open_session().is_some_and(|s| s.role.is_none() && s.role_hooks_muted),
        move || {
            nsh_base::button()
                .flex_row()
                .items_center()
                .gap_1()
                .h(px(22.0))
                .px_2()
                .rounded(|| corner(Corner::Small))
                .bg(|| theme().muted)
                .text_color(|| theme().muted_foreground)
                .hover(|s| s.bg(|| theme().border).text_color(|| theme().foreground))
                .test_id("role-hooks-paused-chip")
                .accessibility_label(|| Some(SharedString::from("Role hooks paused. Press to resume.")))
                .on_press(move || {
                    let host = desk.current();
                    if let Some(session) = host.open_session() {
                        host.mute_role_hooks(&session.id, false);
                    }
                })
                .child(label("Hooks paused", Type::Micro).font_weight(STRONG))
        },
    );
    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_1p5()
        .child(place_mark(names, move || desk.current().open_branch()))
        .child(paused)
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
        listed: use_context::<WhereListed>().map_or_else(|| signal(false), |WhereListed(listed)| listed),
        on_choose: move |computer: &SharedString| {
            if let Some(host) = host_of(computer) {
                desk.work_on(&host);
            }
        },
        on_toggle: move |computer: &SharedString, place: &SharedString| {
            if let Some(host) = host_of(computer) {
                let id = project(place);
                if untracked(|| desk.current()) != host {
                    desk.start_in(&host, &id);
                } else {
                    host.toggle_project(&id);
                }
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
    let clear = when(
        move || !desk.current().chose_none(),
        move || clear_where_chip().on_press(move || desk.current().work_in_no_folder()),
    );
    view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1()
        .child(picker.build(chip))
        .child(clear)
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
                host().choose_branching(if apart { Branching::New { from: Base::Trunk } } else { Branching::Here })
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
        let here_about = if known().is_some_and(|known| known.dirty) {
            "In the folder itself \u{b7} uncommitted changes".to_owned()
        } else {
            "In the folder itself".to_owned()
        };
        let mut ways = vec![
            choice(FROM_TRUNK.to_owned(), format!("A new branch from {}", trunk()), apart(), true),
            choice(HERE.to_owned(), format!("Here, on {}", current()), here_about, true),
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

fn scope(desk: Desk, gh: github::Open) -> impl IntoElement {
    let continuing = computed(move || desk.current().open_session().is_some());
    let shown = dynamic(move || {
        let continuing = continuing.get();
        untracked(|| if continuing { runs(desk).into_element() } else { where_to_work(desk).into_element() })
    });
    let open = computed(move || desk.current().open_session().map(|session| (desk.current(), session.id)));
    let made = dynamic(move || match open.get() {
        Some((host, id)) => untracked(|| tray::running(host, gh, id)).into_element(),
        None => view().into_element(),
    });
    let place = view().flex_row().flex_shrink(1.0).min_w(px(0.0)).child(shown);
    let chosen = view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap(px(CHIP_GAP))
        .child(place)
        .child(branching(desk));
    // On a phone each chip is a whole finger tall, so a second line of them
    // opens a gap a line high: the branch gives way instead, cut short.
    view()
        .flex_1()
        .flex_row()
        .when(!fingers(), |row| row.flex_wrap())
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

fn along(thing: desk::Along) -> Along {
    let (key, name) = (thing.key().into(), thing.name());
    let file = thing.0;
    if file.is_dir() {
        return Along::folder(key, name);
    }
    let bytes = std::fs::metadata(&file).ok().map(|about| about.len());
    let shown = if is_picture(&name) {
        Shown::Picture(file.to_string_lossy().into_owned().into())
    } else if is_video(&name) {
        Shown::Video
    } else {
        Shown::File
    };
    Along::file(key, name, bytes, shown)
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
    let all = move || desk.along().into_iter().map(along).collect::<Vec<_>>();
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
        desk.current().show_pictures(all, first, None);
    };
    let known = |offered: &Offered| match offered {
        Offered::Role(role) => format!("role {}", role.handle),
        Offered::Session(listed) => format!("{} {}", listed.host.place().home().display(), listed.session.id.0),
        Offered::File(file) => format!("file {}", file.path),
    };
    let offers = move || {
        let several = desk.several();
        let offer = |offered: Offered| {
            let key = known(&offered).into();
            match offered {
                Offered::Role(role) => {
                    let who = if role.ready && !role.agent_name.is_empty() {
                        role.agent_name
                    } else if role.agent.is_some() {
                        format!("{} (unavailable)", role.agent_name)
                    } else {
                        "Choose agent".to_owned()
                    };
                    let access = if role.access == RoleAccess::ReadOnly { "Read-only" } else { "Workspace" };
                    Offer {
                        key,
                        glyph: Icon::At,
                        title: format!("@{}", role.handle).into(),
                        under: format!("{} \u{00b7} {who} \u{00b7} {access}", role.label).into(),
                    }
                }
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
            take_offered(desk, field, &offered);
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

/// Healthy installed agents that can take over a paused session, ranked best-first:
/// configured `failover_order` first (when set), then healthy/unlimited quota over low quota,
/// confirmed signed-in over unknown, higher remaining % first, preserving the host's order on ties.
fn fallback_agents(
    agents: &[gannet_proto::AgentOffer],
    current_name: &str,
    paused_agent: &str,
    failover_order: &[String],
) -> Vec<gannet_proto::AgentOffer> {
    let mut ranked: Vec<(usize, gannet_proto::AgentOffer)> = agents
        .iter()
        .enumerate()
        .filter(|(_, agent)| {
            agent.found
                && !agent.disabled
                && agent.name != current_name
                && agent.id != paused_agent
                && agent.signed_in != Some(false)
                && agent.quota.as_ref().is_none_or(|quota| !quota.is_spent())
        })
        .map(|(index, agent)| (index, agent.clone()))
        .collect();
    ranked.sort_by_key(|(index, agent)| {
        let order_rank = failover_order.iter().position(|id| id == &agent.id).unwrap_or(usize::MAX);
        let low = agent
            .quota
            .as_ref()
            .is_some_and(|quota| crate::ui::QuotaTone::of_quota(quota) == crate::ui::QuotaTone::Low);
        let signed_in_rank = if agent.signed_in == Some(true) { 0u8 } else { 1u8 };
        let remaining_desc = agent
            .quota
            .as_ref()
            .and_then(|quota| quota.binding_window())
            .map(|window| u8::MAX.saturating_sub(window.remaining_pct))
            .unwrap_or(0);
        (order_rank, low, signed_in_rank, remaining_desc, *index)
    });
    ranked.into_iter().map(|(_, agent)| agent).collect()
}

fn paused_failover_note(paused: &gannet_proto::Paused, now_ms: f64, primary_name: &str, count: usize) -> String {
    let reset =
        (paused.until_ms > 0).then(|| timeline::resets_in(now_ms, paused.until_ms)).filter(|left| !left.is_empty());
    let head = match reset {
        Some(left) => format!("{} resets in {left}.", paused.name),
        None => format!("{} cannot work right now.", paused.name),
    };
    let tail = if count == 1 {
        format!("{primary_name} picks up from what came before.")
    } else {
        "The next agent picks up from what came before.".to_owned()
    };
    format!("{head} {tail}")
}

fn model_picks(options: &[gannet_proto::AgentOption]) -> (SharedString, Vec<Pick>) {
    let found = options.iter().find(|o| {
        o.category.eq_ignore_ascii_case("model")
            || o.id.eq_ignore_ascii_case("model")
            || o.name.eq_ignore_ascii_case("model")
    });
    match found {
        Some(opt) => (
            opt.id.clone().into(),
            opt.choices
                .iter()
                .map(|c| Pick {
                    key: c.value.clone().into(),
                    name: c.name.clone().into(),
                    about: c.about.clone().into(),
                })
                .collect(),
        ),
        None => (SharedString::default(), Vec::new()),
    }
}

fn agent(desk: Desk) -> impl IntoElement {
    let host = move || desk.current();
    let prefs = desk.prefs();
    let takers = move || {
        let host = host();
        let now = host.now_ms();
        // A session that is not working can go on with another agent, told what came before.
        if let Some(open) = host.open_session() {
            if matches!(open.state, SessionState::Running | SessionState::Waiting) {
                return Vec::new();
            }
            let taker = |agent: gannet_proto::AgentOffer| {
                let chosen = agent.name == open.agent;
                let quota_note = agent.quota.as_ref().map(|q| quota_subtitle(q, now)).unwrap_or_default().into();
                let (model_option, models) = model_picks(&agent.options);
                Taker {
                    key: agent.id.into(),
                    name: agent.name.into(),
                    chosen,
                    quota: agent.quota,
                    quota_note,
                    model_option,
                    models,
                }
            };
            return host.agents().into_iter().map(taker).collect::<Vec<_>>();
        }
        let usual = host.settings().and_then(|settings| settings.taking);
        let next = host.next_agent();
        let taker = |agent: gannet_proto::AgentOffer| {
            let is_usual = usual.as_deref() == Some(agent.name.as_str());
            let chosen = next.as_ref().map_or(is_usual, |next| *next == agent.id);
            let quota_note = agent.quota.as_ref().map(|q| quota_subtitle(q, now)).unwrap_or_default().into();
            let (model_option, models) = model_picks(&agent.options);
            Taker {
                key: agent.id.into(),
                name: agent.name.into(),
                chosen,
                quota: agent.quota,
                quota_note,
                model_option,
                models,
            }
        };
        host.agents().into_iter().map(taker).collect::<Vec<_>>()
    };
    let take = move |key: &SharedString| {
        let host = host();
        if host.open_session().is_some() {
            return host.switch_agent(key);
        }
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
                category: option.category.clone().into(),
                says: named(&chosen).unwrap_or_else(|| chosen.clone()).into(),
                own: own.is_some(),
                default_value: option.current.clone().into(),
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
    let pick_model = move |agent_key: &SharedString, option_key: &SharedString, model_key: &SharedString| {
        take(agent_key);
        host().prefer(option_key, model_key);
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
            on_pick_model: pick_model,
            pinned: move || prefs.pinned(),
            on_pin: move |agent_key: &SharedString, model_key: &SharedString| prefs.toggle_pin(agent_key, model_key),
        }
        .build(agent)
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
        let Some(session) = open() else { return Vec::new() };
        let turn = matches!(session.state, SessionState::Running | SessionState::Waiting);
        let pinned = turn || timeline::in_background(&session) > 0;
        if pinned { host().todos_of(&session.id, turn) } else { Vec::new() }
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

fn take_offered(desk: Desk, field: LineField, offered: &Offered) {
    let inserted = match offered {
        Offered::Role(role) => field.insert_role(&role.handle),
        Offered::Session(listed) => {
            let on = desk.session_on(listed);
            field.insert_session(&listed.session.id.0, on.as_deref())
        }
        Offered::File(file) => field.insert_file(&file.name, &file.path),
    };
    if !inserted {
        desk.take(offered);
    }
}

/// Subtle routing pill shown above the Line when the draft begins with `@role`, clarifying that
/// pressing Send invokes the right-side role without waking the main session.
fn role_route_pill(desk: Desk) -> impl IntoElement {
    let leading = computed(move || desk.leading_role_in_draft());
    when(
        move || leading.with(Option::is_some) && desk.pending_role().is_none(),
        move || {
            let text = move || {
                let Some(role) = leading.get() else { return SharedString::default() };
                if role.ready && !role.agent_name.is_empty() {
                    SharedString::from(format!(
                        "\u{2192} Sending to @{} ({} \u{00b7} right pane)",
                        role.handle, role.agent_name
                    ))
                } else {
                    SharedString::from(format!(
                        "\u{2192} @{} \u{00b7} choose an agent on send",
                        role.handle
                    ))
                }
            };
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .px_2p5()
                .py_1()
                .self_start()
                .rounded(|| corner(Corner::Small))
                .bg(|| theme().muted)
                .test_id("role-route-pill")
                .child(view().text_color(|| theme().primary).child(icon(Icon::At, 12.0)))
                .child(label(text, Type::Micro).font_weight(STRONG).text_color(|| theme().foreground))
        },
    )
}

/// Guided inline picker shown above the Line when the user invokes a `@role` that has no agent
/// configured yet.
fn role_setup_card(desk: Desk) -> impl IntoElement {
    let pending = computed(move || desk.pending_role());
    when(
        move || pending.with(Option::is_some),
        move || {
            let remember = signal(true);
            let Some(setup) = pending.get_untracked() else {
                return view().into_element();
            };
            let handle = setup.role.handle.clone();
            let host = setup.host;
            let main_agent = host.open_session().map(|s| s.agent).unwrap_or_default();
            let mut candidates: Vec<gannet_proto::AgentOffer> =
                host.agents().into_iter().filter(|a| a.found && !a.disabled).collect();
            // Put agents different from the main session first so cross-provider reviews are one click.
            candidates.sort_by_key(|a| usize::from(!main_agent.is_empty() && a.name.eq_ignore_ascii_case(&main_agent)));
            let title = SharedString::from(format!("Choose an agent for @{handle}"));
            let subtitle = SharedString::from(format!(
                "Pick which provider powers @{handle} in the right pane."
            ));
            let choices: Vec<AnyElement> = candidates
                .into_iter()
                .enumerate()
                .map(|(index, agent)| {
                    let diff = !main_agent.is_empty() && !agent.name.eq_ignore_ascii_case(&main_agent);
                    let caption = if diff {
                        format!("{} (different provider)", agent.name)
                    } else {
                        agent.name.clone()
                    };
                    let variant = if index == 0 { Variant::Primary } else { Variant::Default };
                    let id = agent.id.clone();
                    button(variant, Size::Sm, caption)
                        .test_id(&format!("role-setup-agent-{}", agent.id))
                        .on_press(move || desk.complete_pending_role(&id, remember.get_untracked()))
                        .into_element()
                })
                .collect();
            let body = if choices.is_empty() {
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        label("No installed agents are enabled on this host.", Type::Meta)
                            .text_color(|| theme().muted_foreground),
                    )
                    .child(button(Variant::Default, Size::Sm, "Open Settings").on_press(move || {
                        desk.cancel_pending_role();
                        host.look_settings();
                    }))
                    .into_element()
            } else {
                view().flex_row().flex_wrap().gap_2().children(choices).into_element()
            };
            let remember_label = SharedString::from(format!("Remember for @{handle}"));
            let toggle = nsh_base::button()
                .flex_row()
                .items_center()
                .gap_1p5()
                .py_0p5()
                .self_start()
                .test_id("role-setup-remember")
                .on_press(move || remember.update(|r| *r = !*r))
                .child(
                    view()
                        .size(px(14.0))
                        .items_center()
                        .justify_center()
                        .rounded(|| corner(Corner::Small))
                        .border_1()
                        .border_color(|| theme().border)
                        .bg(move || if remember.get() { theme().primary } else { theme().card })
                        .child(when(
                            move || remember.get(),
                            move || view().text_color(|| theme().primary_foreground).child(icon(Icon::Check, 10.0)),
                        )),
                )
                .child(label(remember_label, Type::Micro).text_color(|| theme().muted_foreground));
            view()
                .gap_2()
                .p_3()
                .rounded(|| corner(Corner::Large))
                .bg(|| theme().card)
                .border_1()
                .border_color(|| theme().border)
                .test_id("role-setup-card")
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            view()
                                .gap_0p5()
                                .flex_1()
                                .min_w_0()
                                .child(label(title, Type::Step).font_weight(STRONG))
                                .child(label(subtitle, Type::Micro).text_color(|| theme().muted_foreground)),
                        )
                        .child(
                            small_icon_button(Icon::Close, || SharedString::from("Cancel"))
                                .on_press(move || desk.cancel_pending_role()),
                        ),
                )
                .child(body)
                .child(toggle)
                .into_element()
        },
    )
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
    provide_context(right_stage);
    stage::controller(desk);
    canvas::sync_canvases(desk);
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
                    .child(role_setup_card(desk))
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
    let over_desk = move |part: fn(Desk, Host) -> AnyElement| {
        dynamic(move || {
            let host = desk.current();
            untracked(|| part(desk, host))
        })
    };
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
            untracked(|| github::screen(host, ways.gh).into_element())
        }))
        .child(over(|host| result(host).into_element()))
        .child(over(|host| review::review(host).into_element()))
        .child(over_desk(|desk, host| file::screen(desk, host).into_element()))
        .child(over(|host| handed(host).into_element()))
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
        frame(top, side, pane, move || beside(desk), docked_stage, stage_full, trouble, line, cover)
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
    let gh: github::Open = signal(None);
    provide_context(OpenLink(Rc::new(move |url, modifiers| {
        let browser = if matches!(os(), nsh_core::platform::Os::Ios | nsh_core::platform::Os::MacOs) {
            modifiers.cmd
        } else {
            modifiers.ctrl || modifiers.cmd
        };
        let host = desk.current();
        if file::is_file_link(url) {
            if let Some(session) = host.open_session() {
                if browser && !host.elsewhere() {
                    host.open_file(&session.id, url);
                } else if browser && host.elsewhere() && is_desktop() {
                    desk.open_remote_path(host, &session.id, url, None, None);
                } else {
                    host.read_file(&session.id, url);
                }
                return true;
            }
            return false;
        }
        if host.elsewhere()
            && is_desktop()
            && desk.prefs().preview_tunnels()
            && let Some((remote_port, rest)) = parse_localhost_url(url)
        {
            if !host.settings().is_some_and(|settings| settings.allow_tunnels) {
                let name = host.computer_name();
                host.say(format!(
                    "Turn on \u{201c}Allow localhost previews\u{201d} in {name}\u{2019}s Settings \u{2192} General to \
                     preview its local servers here."
                ));
                return true;
            }
            if let Some(local_port) = host.forward_port(remote_port) {
                drop(open_url(format!("http://127.0.0.1:{local_port}{rest}")));
            }
            return true;
        }
        false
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
        effect(move || {
            if ways.covered() {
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

fn parse_localhost_url(url: &str) -> Option<(u16, String)> {
    let trimmed = url.trim();
    let after = trimmed.strip_prefix("http://")?;
    let (authority, rest) = match after.find(['/', '?', '#']) {
        Some(at) => (&after[..at], &after[at..]),
        None => (after, ""),
    };
    let port_str = authority
        .strip_prefix("localhost:")
        .or_else(|| authority.strip_prefix("127.0.0.1:"))
        .or_else(|| authority.strip_prefix("[::1]:"))?;
    let port: u16 = port_str.parse().ok()?;
    (port >= 1024).then(|| (port, rest.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_foot_says_what_is_updating_and_how_much_of_it_has_come() {
        let agent = |name: &str, version: &str, latest: &str| gannet_proto::AgentOffer {
            name: name.into(),
            version: version.into(),
            latest: latest.into(),
            ..gannet_proto::AgentOffer::default()
        };
        let mut settings =
            HostSettings { agents: vec![agent("Claude Code", "0.113.0", "")], ..HostSettings::default() };
        assert_eq!(updates_of(&settings), Updates::Unheard);
        settings.agents[0].latest = "0.114.0".into();
        assert_eq!(updates_of(&settings), Updates::Waiting);
        settings.updating = true;
        let looking = Updating { doing: "Checking for updates".into(), share: None, said: "".into() };
        assert_eq!(updates_of(&settings), Updates::Busy(looking));
        settings.agents[0].installing = true;
        settings.agents[0].fetched = Some(gannet_proto::Fetched { done: 23_100_000, of: 46_200_000 });
        let updating = Updating { doing: "Updating Claude Code".into(), share: Some(0.5), said: "50%".into() };
        assert_eq!(updates_of(&settings), Updates::Busy(updating));
        settings.agents = vec![agent("Codex", "", "")];
        settings.agents[0].installing = true;
        let npm = Updating { doing: "Installing Codex".into(), share: None, said: "".into() };
        assert_eq!(updates_of(&settings), Updates::Busy(npm), "no size is said while npm installs it");
    }

    #[test]
    fn a_phone_attaches_photos_and_files_and_a_computer_files_and_its_own_folders() {
        assert_eq!(ways_on(false, false), [Adding::Photos, Adding::Files]);
        assert_eq!(ways_on(false, true), [Adding::Photos, Adding::Files]);
        assert_eq!(ways_on(true, false), [Adding::Files, Adding::Folder]);
        assert_eq!(ways_on(true, true), [Adding::Files], "a folder elsewhere is not this computer's to send");
    }

    #[test]
    fn a_session_with_no_project_says_so() {
        assert_eq!(projects_line(&[]), "No folder");
        assert_eq!(projects_line(&["storefront".into(), "storefront-web".into()]), "storefront · storefront-web");
    }

    #[test]
    fn quota_strip_shows_only_logged_in_providers() {
        let offer = |found, signed_in, has_quota: bool| gannet_proto::AgentOffer {
            found,
            signed_in,
            quota: has_quota.then(gannet_proto::AgentQuota::default),
            ..gannet_proto::AgentOffer::default()
        };
        assert!(!show_in_quota_strip(&offer(false, Some(true), true)), "uninstalled providers stay hidden");
        assert!(!show_in_quota_strip(&offer(true, Some(false), false)), "signed-out providers stay hidden");
        assert!(!show_in_quota_strip(&offer(true, Some(false), true)), "signed-out providers hide even stale quota");
        assert!(!show_in_quota_strip(&offer(true, None, false)), "installed providers never signed in stay hidden");
        assert!(show_in_quota_strip(&offer(true, Some(true), false)), "signed-in providers show while loading");
        assert!(show_in_quota_strip(&offer(true, Some(true), true)), "signed-in providers with quota show");
        assert!(show_in_quota_strip(&offer(true, None, true)), "passive quota snapshot still surfaces");
    }

    #[test]
    fn the_projects_shown_keep_their_places_and_new_ones_come_in_by_how_recent_they_are() {
        let mut kept = Vec::new();
        assert_eq!(keep_order(&mut kept, vec!["tides", "harbour"], |name| *name), ["tides", "harbour"]);
        let used = keep_order(&mut kept, vec!["harbour", "build", "tides"], |name| *name);
        assert_eq!(used, ["tides", "harbour", "build"], "harbour used since moves nothing, build comes after it");
        assert_eq!(keep_order(&mut kept, vec!["build", "tides"], |name| *name), ["tides", "build"], "one removed goes");
        let added = keep_order(&mut kept, vec!["gannet", "build", "tides"], |name| *name);
        assert_eq!(added, ["gannet", "tides", "build"], "one just added, ranked first, comes first");
        assert_eq!(kept, ["gannet", "tides", "build"]);
    }

    #[test]
    fn localhost_urls_extract_port_and_path_for_remote_tunneling() {
        assert_eq!(parse_localhost_url("http://localhost:3000"), Some((3000, String::new())));
        assert_eq!(
            parse_localhost_url("http://127.0.0.1:5173/app?tab=1#top"),
            Some((5173, "/app?tab=1#top".to_owned()))
        );
        assert_eq!(parse_localhost_url("http://[::1]:8080/api"), Some((8080, "/api".to_owned())));
        assert_eq!(parse_localhost_url("https://localhost:3000"), None);
        assert_eq!(parse_localhost_url("http://localhost:80"), None);
        assert_eq!(parse_localhost_url("http://example.com:3000"), None);
    }

    #[test]
    fn fallback_agents_filters_unavailable_and_ranks_healthiest_first() {
        let with_pct = |pct: u8, spent: bool| gannet_proto::AgentQuota {
            spent,
            windows: vec![gannet_proto::QuotaWindow {
                id: "5h".into(),
                label: "5h".into(),
                remaining_pct: pct,
                window_mins: 300,
                resets_at_ms: 0,
                ..Default::default()
            }],
            ..gannet_proto::AgentQuota::default()
        };
        let agent = |id: &str, name: &str, found: bool, disabled: bool, signed_in: Option<bool>, quota| {
            gannet_proto::AgentOffer {
                id: id.into(),
                name: name.into(),
                found,
                disabled,
                signed_in,
                quota,
                ..gannet_proto::AgentOffer::default()
            }
        };
        let agents = vec![
            agent("claude", "Claude Code", true, false, Some(true), Some(with_pct(0, true))),
            agent("uninstalled", "Missing", false, false, Some(true), None),
            agent("off", "Disabled", true, true, Some(true), None),
            agent("out", "Signed Out", true, false, Some(false), None),
            agent("spent", "Spent Agent", true, false, Some(true), Some(with_pct(0, true))),
            agent("low", "Low Quota", true, false, Some(true), Some(with_pct(15, false))),
            agent("unknown-login", "Unknown Login", true, false, None, Some(with_pct(90, false))),
            agent("codex", "Codex", true, false, Some(true), Some(with_pct(55, false))),
            agent("agy", "Antigravity", true, false, Some(true), Some(with_pct(85, false))),
        ];
        let picks: Vec<String> =
            fallback_agents(&agents, "Claude Code", "claude", &[]).into_iter().map(|a| a.id).collect();
        assert_eq!(picks, vec!["agy", "codex", "unknown-login", "low"]);

        let ordered: Vec<String> = fallback_agents(&agents, "Claude Code", "claude", &["low".into(), "codex".into()])
            .into_iter()
            .map(|a| a.id)
            .collect();
        assert_eq!(ordered, vec!["low", "codex", "agy", "unknown-login"]);
    }

    #[test]
    fn paused_failover_note_includes_reset_countdown_when_known() {
        let paused = gannet_proto::Paused {
            agent: "claude".into(),
            name: "Claude Code".into(),
            why: String::new(),
            since_ms: 1_000,
            until_ms: 1_000 + 45 * 60 * 1_000,
        };
        let with_reset = paused_failover_note(&paused, 1_000.0, "Codex", 1);
        assert_eq!(with_reset, "Claude Code resets in 45m. Codex picks up from what came before.");

        let no_reset = gannet_proto::Paused { until_ms: 0, ..paused };
        let multi = paused_failover_note(&no_reset, 1_000.0, "Codex", 2);
        assert_eq!(multi, "Claude Code cannot work right now. The next agent picks up from what came before.");
    }
}
