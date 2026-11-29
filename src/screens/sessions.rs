//! The home screen: the sessions of every host this device sees as one list, newest activity
//! first, and the Line under them (DESIGN.md, "Structure"). Everything it shows is what a host
//! last said.

use std::time::Duration;

use nsh_core::{keymap::When, prelude::*};
use tern_client::Link;
use tern_proto::{
    AgentCommand, Changes, Choice, ChoiceKind, Device, DeviceId, Handed, HandedFile, ProjectId, Request, SessionId,
    SessionState, SessionSummary,
};

use super::settings::{self, Open};
use crate::{
    desk::{self, Desk, Folds, Listed},
    history::{Go, History},
    host::{Host, Saved},
    scanner::scans,
    ui::{
        Act, Adding, AgentPicker, Along, COMMANDS_OFFERED, Choosable, Computer, ComputerPicker, Devices, Folder,
        FolderBrowser, Icon, Line, Listing, Offer, Paired, Pick, Place, ResultKind, SESSIONS_OFFERED, SessionRow, Size,
        Step, Stop, Taker, Tone, Updates, Variant, Waiting, WherePicker, agent_chip, along_row, answer, attach_button,
        bar, button, column_list, feed, fold, foot_icon_button, for_form, frame, group, home, listed as named_row,
        listing, note, notice, offer_list, offering, open_in, options_menu, pairing, panes, path_line, picture,
        place_mark, request_card, result_chip, result_frame, row, row_button, said, side_list, small_icon_button,
        stack, stacked, step_list, suggestion, tile_row, toast, update_button, waiting, waiting_list, way_button,
        where_chip,
    },
};

/// What a page of Tern's own tells the app once it has drawn its first frame.
const DRAWN: &str = "drawn";
/// How long a page that says nothing is given to draw after it has loaded.
const PAGE_DRAWS: Duration = Duration::from_millis(300);

/// What fills the middle of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Showing {
    Sessions,
    /// A host, and nothing asked of it yet.
    Nothing,
    /// Still finding out whether there is a host.
    Reaching,
    NoHost,
    Lost,
    /// This device has no host yet: it needs a pairing code.
    Unpaired,
    /// The host it paired with does not answer.
    Unreachable,
}

fn showing(host: Host) -> Showing {
    // Sessions heard before the host went stay on screen: they are still what it last said.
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

/// How long ago `then_ms` was, in a session row's words.
fn ago(now_ms: f64, then_ms: u64) -> String {
    let minutes = ((now_ms - then_ms as f64) / 60_000.0).max(0.0) as u64;
    match minutes {
        0 => "Just now".into(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        _ => format!("{} d ago", minutes / 1440),
    }
}

/// How long a turn that began at `since_ms` has run, in a session row's words: nothing for the
/// first minute, or a turn whose start the host did not say.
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

/// A session's corner: that it is working, and for how long, or needs someone, or else when it
/// last moved.
fn when_line(session: &SessionSummary, now_ms: f64) -> SharedString {
    match session.state {
        SessionState::Running => format!("Working{}", for_how_long(now_ms, session.since_ms)).into(),
        SessionState::Waiting => "Needs you".into(),
        SessionState::Done | SessionState::Stopped => ago(now_ms, session.updated_ms).into(),
    }
}

fn projects_line(projects: &[String]) -> SharedString {
    if projects.is_empty() { "No folder".into() } else { projects.join(" · ").into() }
}

/// A few words for a host that cannot be heard, and none for one that can. The host on this
/// machine is started whenever there is none, so it is starting until a start fails.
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

/// What a host is called in the bar. The host on this machine is "This computer". A host
/// elsewhere goes by the name it gave, its machine's: until it has said, and on a device with
/// no host yet, it is only "your host".
fn host_name(host: Host) -> SharedString {
    match host.elsewhere() {
        true => host.host_name().unwrap_or_else(|| "Your host".into()),
        false => "This computer".into(),
    }
}

/// Where a session runs, as it says under its title: its folders and the agent that took its
/// latest turn, and before them its computer on a device that sees several.
fn place_line(desk: Desk, host: Host, projects: &[String], agent: &str) -> SharedString {
    let folders = projects_line(projects);
    let with = if agent.is_empty() { folders.to_string() } else { format!("{folders} \u{00b7} {agent}") };
    if desk.several() { format!("{} \u{00b7} {with}", host_name(host)).into() } else { with.into() }
}

/// Where a request's session runs, as its card says.
fn request_place(desk: Desk, host: Host, projects: &[String]) -> SharedString {
    let folders = projects_line(projects).to_lowercase();
    if !desk.several() {
        return format!("In {folders}").into();
    }
    let computer = if host.elsewhere() { host_name(host).to_string() } else { "this computer".to_owned() };
    format!("On {computer}, in {folders}").into()
}

/// What a computer is called in the bar and its list: the name it gives itself, or else as
/// the list of sessions calls it.
fn computer_name(host: Host) -> SharedString {
    host.host_name().unwrap_or_else(|| host_name(host))
}

/// The computer the Line speaks to, and the list that chooses it: every computer this device
/// sees, a way to add one, and on a host's own screen the devices it trusts.
fn computer_picker(desk: Desk) -> impl IntoElement {
    // Whether the list is open: it closes once a computer has been added from it.
    let shown = signal(false);
    let key = |host: Host| SharedString::from(host.place().home().to_string_lossy().into_owned());
    let computers = move || {
        let current = desk.current();
        let seen = |host: Host| Computer {
            key: key(host),
            name: computer_name(host),
            here: host.connected(),
            says: match link_note(desk, &host.link()) {
                "" if !host.elsewhere() => "This computer".into(),
                note => note.into(),
            },
            chosen: host == current,
        };
        desk.hosts().into_iter().map(seen).collect::<Vec<_>>()
    };
    // Another computer takes the Line there: a session open here is left, for a new one there.
    let on_choose = move |chosen: &SharedString| {
        let Some(host) = desk.hosts().into_iter().find(|host| key(*host) == *chosen) else { return };
        let current = desk.current();
        if host != current {
            current.close_session();
            desk.show(&host);
        }
    };
    let devices = desk.own().map(|own| {
        move || {
            Devices {
                devices: move || {
                    let paired = |device: Device| Paired {
                        key: device.id.0.into(),
                        name: device.name.into(),
                        here: device.here,
                    };
                    desk.devices().into_iter().map(paired).collect::<Vec<_>>()
                },
                code: move || own.invited(),
                on_invite: move || own.invite(),
                on_remove: move |device: &SharedString| own.remove_device(&DeviceId(device.to_string())),
                on_name: move |device: &SharedString, name: String| {
                    own.name_device(&DeviceId(device.to_string()), name);
                },
                on_copy: move |long: &tern_link::Ticket| own.copy_long(long),
            }
            .rows()
        }
    });
    let add = move || settings::add_computer(desk, move || shown.set(false));
    ComputerPicker { computers, on_choose }.build(shown, add, devices)
}

/// Back and forward, by the bar's arrows or their keys: through what was open, as a browser goes
/// through its pages, and back first out of what lies over the sessions with a way back of its
/// own. `Copy`: made once, with the screen.
#[derive(Clone, Copy)]
struct Ways {
    desk: Desk,
    open: Open,
    history: History,
}

impl Ways {
    /// Whether something lies over the sessions: Settings, or a result or files of the host the
    /// Line speaks to.
    fn covered(&self) -> bool {
        let host = self.desk.current();
        self.open.with(Option::is_some) || host.shown().is_some() || host.files().is_some()
    }

    /// Whether there is somewhere to go `go`. While something lies over the sessions back can
    /// always go, out of that first, and forward waits until nothing does.
    fn can(&self, go: Go) -> bool {
        match (go, self.covered()) {
            (Go::Back, true) => true,
            (Go::Forward, true) => false,
            (_, false) => self.history.can(go),
        }
    }

    /// Goes `go`. Back from what lies over the sessions closes it, as its own back arrow does:
    /// Settings first, which lies over the rest.
    fn go(&self, go: Go) {
        if !untracked(|| self.covered()) {
            return self.history.go(go);
        }
        if go == Go::Forward {
            return;
        }
        if self.open.with_untracked(Option::is_some) {
            return self.open.set(None);
        }
        let host = self.desk.current();
        batch(|| {
            host.close_result();
            host.close_files();
        });
    }

    /// Leaves the open session for the list, as Escape does in one column: out of what lies
    /// over the sessions first, as back is.
    fn leave(&self) {
        if untracked(|| self.covered()) {
            return self.go(Go::Back);
        }
        self.desk.current().close_session();
    }
}

/// The screen's bar: the list's toggle where there are two panes, on a computer back and forward,
/// the computer the Line speaks to with the list that chooses it, the session the Line continues,
/// a way to start a new session, and in one column Settings.
fn top(desk: Desk, field: ElementRef, open: Open, ways: Ways) -> impl IntoElement {
    // The host the Line speaks to: the open session's, or the one the next session will run on.
    let host = move || desk.current();
    // While that host cannot be heard its name says so, and needs the room.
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
    // On a computer the bar goes back and forward through what was open, as a browser goes
    // through its pages: in one column that is the way back to the list too.
    let arrows = is_desktop().then(|| {
        let way = move |go: Go, glyph: Icon, name: &'static str| {
            way_button(glyph, name, move || ways.can(go)).on_press(move || ways.go(go))
        };
        let (back, forward) =
            (way(Go::Back, Icon::ChevronLeft, "Back"), way(Go::Forward, Icon::ChevronRight, "Forward"));
        view().flex_row().items_center().mr_1().child(back).child(forward)
    });
    // On a phone, in one column, the open session stands where the list was: this is the way back
    // to it. A result that is open has its own bar and its own way back, and one arrow is enough.
    let back = (!panes() && !is_desktop()).then(|| {
        when(
            move || {
                let host = host();
                host.open_session().is_some() && host.shown().is_none() && host.files().is_none()
            },
            move || {
                small_icon_button(Icon::Back, || "Back to sessions".into())
                    .mr_1()
                    .on_press(move || host().close_session())
            },
        )
    });
    // A device with no host yet has no session to start, and no computer to name.
    let new = when(
        move || host().has_host(),
        move || {
            small_icon_button(Icon::Plus, || "New session".into()).on_press(move || {
                host().close_session();
                field.focus();
            })
        },
    );
    let computer = when(move || host().has_host(), move || computer_picker(desk));
    // Where there are two panes Settings stands at the bottom left, with the list or without
    // it; in one column, here.
    let gear = (!panes()).then(|| {
        small_icon_button(Icon::Settings, || "Settings".into()).on_press(move || open.set(Some(settings::first(desk))))
    });
    let lead = view().flex_row().items_center().child(toggle).child(arrows).child(back).child(computer);
    // What starts something leads; what is only looked at now and then follows it.
    let trail = view().flex_row().items_center().gap_0p5().child(new).child(gear);
    bar(lead, title, move || host().open_session().is_none(), trail)
}

/// Whether the sessions are listed at the side: in two panes, unless the person folded the list
/// away. It is there as soon as there is a host to say something to, with sessions or without: a
/// column that came in with the first session would push what was just said across the window.
/// Only a screen with no host to hear has no list beside it.
fn beside(desk: Desk) -> bool {
    panes() && desk.side() && (desk.has_sessions() || showing(desk.current()) == Showing::Nothing)
}

/// Settings, at the foot of the list at the side or where that foot would be.
fn settings_button(desk: Desk, open: Open) -> impl IntoElement {
    foot_icon_button(Icon::Settings, || "Settings".into()).on_press(move || open.set(Some(settings::first(desk))))
}

/// On a computer that is a host, the button that finds out which of the agents it installed
/// have newer versions and brings them.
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

/// The foot of the list at the side: Settings, and the agents' updates.
fn side_foot(desk: Desk, open: Open) -> impl IntoElement {
    view()
        .flex_1()
        .flex_row()
        .items_center()
        .justify_between()
        .child(settings_button(desk, open))
        .child(agents_update(desk))
}

/// The same where the list is not at the side, folded away or not there yet: at the window's
/// bottom left, where the list's foot stands, so that Settings does not move.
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

/// What a session that is gone from the list is drawn from, for the moment before it is not drawn.
fn gone(id: &SessionId) -> SessionSummary {
    SessionSummary {
        id: id.clone(),
        title: String::new(),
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
    }
}

/// What a session's agent asks to be allowed, with the agent's own choices as buttons: the first
/// that allows is the one to press, a refusal is marked as one, and the rest are plain.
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
            button(variant, Size::Lg, name).on_press(move || host.choose(&session, &asked, &chosen))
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

/// A name this long or shorter fits a button on a line with the others.
const SHORT: usize = 16;

/// What each of a request's choices is called on its button, and what is said under the
/// choices for it. A choice is called what its agent calls it. One that stands for more than
/// this once says in its name how much it covers, which is a sentence, not a button: its button
/// says "always", after the plain choice it goes further than where there is one ("Yes" and
/// "Yes, always"), and the agent's own words stand under the choices in full.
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
            // "Yes, and allow …" beside a plain "Yes": the same answer, for more than this once.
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
            // Two buttons that would say the same keep their agent's names, however long.
            let alone = named.iter().filter(|(other, _)| other == button).count() == 1;
            match means {
                Some(means) if alone => (button.clone().into(), Some(format!("{button}: {means}").into())),
                _ => (offered.name.trim().to_owned().into(), None),
            }
        })
        .collect()
}

fn files(changes: &Changes) -> String {
    if changes.files == 1 { "1 file".to_owned() } else { format!("{} files", changes.files) }
}

/// How many files a session changed, beside the names of its `projects` projects: "5 files", or
/// "2 files in storefront-web" when they are not in every one of them.
fn files_of(changes: &Changes, projects: usize) -> SharedString {
    let files = files(changes);
    match changes.projects.as_slice() {
        [only] if projects > 1 => format!("{files} in {only}").into(),
        several if several.len() < projects && !several.is_empty() => {
            format!("{files} in {} projects", several.len()).into()
        }
        _ => files.into(),
    }
}

/// How many files a session changed, and where: "2 files · tide-tables", "5 files · 3 projects".
fn files_in(changes: &Changes) -> SharedString {
    let files = files(changes);
    match changes.projects.as_slice() {
        [] => files.into(),
        [only] => format!("{files} · {only}").into(),
        several => format!("{files} · {} projects", several.len()).into(),
    }
}

/// How much a file is, as a person reads it: "17 bytes", "1.2 MB".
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

/// What a session handed over, beside the names of its projects: the file's name when there is
/// one, or how many there are to save.
fn handed_says(handed: &Handed) -> SharedString {
    if handed.files == 1 { handed.name.clone().into() } else { format!("{} files to save", handed.files).into() }
}

/// Whether a file is a picture a device can show, by its name.
fn is_picture(name: &str) -> bool {
    let ending = name.rsplit_once('.').map(|(_, ending)| ending.to_lowercase()).unwrap_or_default();
    matches!(ending.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic")
}

/// Files of a session, open over the sessions: the ones it handed over, or the ones that were
/// attached to what was said in it. Each by name with how much it is, and a way to save it on
/// this device. A picture among them is shown, whichever device it came from.
fn handed(host: Host) -> impl IntoElement {
    when(
        move || host.files().is_some(),
        move || {
            let open = move || host.files();
            let files = move || open().map(|open| open.files).unwrap_or_default();
            // Which of the two they are does not change while they are open.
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
                // A folder that was attached where it is: named, with where that is on its
                // computer. The host keeps no copy of it, so there is nothing here to save.
                let place = file.with_untracked(|file| file.place.clone());
                if !place.is_empty() {
                    let named = move || SharedString::from(name.get());
                    return named_row(Icon::Folder, named, SharedString::from(place), || false, None::<View>)
                        .into_element();
                }
                // What the host is asked for it by, which tells two attached files of one name apart.
                let key = stored(file.with_untracked(tern_client::asked_by));
                let state = computed(move || host.saved(&key.get()));
                // What it offers follows what became of saving it.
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
                            // Said only when it was saved under another name than its own.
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
                // A picture is shown under its name, from where its host serves it.
                let shown = when(
                    move || is_picture(&name.get()) && open().is_some_and(|open| open.from.is_some()),
                    move || {
                        let address = move || {
                            let from = open().and_then(|open| open.from).unwrap_or_default();
                            SharedString::from(file.with(|file| tern_client::address(&from, file)))
                        };
                        view().pb_2().child(picture(address, move || SharedString::from(name.get())))
                    },
                );
                view().child(named).child(shown).into_element()
            };
            // What tells one row from another: a folder by where it is, a file by what it is
            // asked for by.
            let known = |file: &HandedFile| {
                if file.place.is_empty() { tern_client::asked_by(file) } else { file.place.clone() }
            };
            let to_save = move || files().into_iter().filter(|file| file.place.is_empty()).collect::<Vec<_>>();
            let waits = when(move || open().is_some_and(|open| open.from.is_none()), || waiting("Opening\u{2026}"));
            let words = match (attached, phone) {
                (true, true) => "What was attached to what was said in this session. Save puts a file on this phone.",
                (true, false) => {
                    "What was attached to what was said in this session. Save puts a file in this computer\u{2019}s \
                     Downloads folder."
                }
                (false, true) => "Save puts a file on this phone and offers where it goes from there.",
                (false, false) => "Save puts a file in this computer\u{2019}s Downloads folder.",
            };
            let list = feed(view().gap_1().pt_3().child(note(words)).child(view().child(each(files, known, file))));
            let body = view().flex_1().child(list).child(waits);
            // Every one of them at once, where there are several.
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

/// The result that is open, over the sessions: a session's Changes, as the page its host serves.
fn result(host: Host) -> impl IntoElement {
    when(
        move || host.shown().is_some(),
        move || {
            let of = move || host.shown().and_then(|shown| host.session(&shown.session));
            let address = move || host.shown().and_then(|shown| shown.address);
            let files =
                move || of().and_then(|session| session.changes).map(|changes| files_in(&changes)).unwrap_or_default();
            // A page that cannot be shown says so, with the web view's own reason: a blank
            // frame tells a person nothing.
            let failed = signal(None::<SharedString>);
            // A web view is a blank white sheet until its page has loaded, which takes a second
            // or two the first time after the app starts. Until then it is not drawn, and a
            // wait long enough to notice says what it is.
            let loaded = signal(false);
            // Loaded is not drawn: for a few frames after its page has loaded a web view is
            // still that sheet, black in the dark. Tern's own pages say when they have
            // drawn; a page that does not is given a moment.
            let finished = signal(false);
            effect(move || {
                if finished.get() && !loaded.get_untracked() {
                    spawn(async move {
                        timer(PAGE_DRAWS).await;
                        loaded.set(true);
                    });
                }
            });
            let waits = when(move || !loaded.get() && failed.with(Option::is_none), || waiting("Opening…"));
            let trouble = when(
                move || failed.with(Option::is_some),
                move || notice("This could not be shown here", move || failed.get().unwrap_or_default(), None::<View>),
            );
            // Until the host has said where, there is nothing to load.
            let page = when(
                move || address().is_some(),
                move || {
                    web_view(move || address().unwrap_or_default())
                        .flex_1()
                        .on_load(move |_: &WebNavigation| {
                            failed.set(None);
                            finished.set(true);
                        })
                        .on_message(move |said: &str| {
                            if said == DRAWN {
                                loaded.set(true);
                            }
                        })
                        .on_error(move |why: &str| failed.set(Some(SharedString::from(why.to_owned()))))
                        .on_unavailable(move |why: &str| failed.set(Some(SharedString::from(why.to_owned()))))
                        .style_when(move || !loaded.get(), |s| s.opacity(0.0))
                        .style_when(move || failed.with(Option::is_some), |s| s.hidden())
                },
            );
            let page = view().flex_1().child(trouble).child(page).child(waits);
            // Where else it opens: the host says, once it has said where the page is.
            let shown = move || host.shown();
            let places = move || {
                let openers = shown().map(|shown| shown.openers).unwrap_or_default();
                openers.into_iter().map(|opener| (opener.id.into(), opener.name.into())).collect::<Vec<_>>()
            };
            let chosen = move || shown().and_then(|shown| shown.opener).map(SharedString::from);
            // Another place to open it is a place on the host's own screen, so the host offers
            // none to a device elsewhere.
            let elsewhere = when(
                move || !places().is_empty(),
                move || open_in(places, chosen, move |opener: &SharedString| host.open_in(opener)),
            );
            result_frame(Icon::Changes, "Changes", files, move || host.close_result(), elsewhere, page)
        },
    )
}

/// What a session shows wherever it is drawn. `of` is the session as its host last said.
fn face(
    desk: Desk,
    host: Host,
    of: impl Fn() -> SessionSummary + Copy + 'static,
) -> SessionRow<
    impl Fn() -> SessionState + Copy + 'static,
    impl IntoReactive<SharedString>,
    impl IntoReactive<SharedString>,
    impl IntoReactive<SharedString>,
    impl IntoReactive<SharedString>,
> {
    SessionRow {
        state: move || of().state,
        title: move || SharedString::from(of().title),
        projects: move || {
            let session = of();
            place_line(desk, host, &session.projects, &session.agent)
        },
        says: move || SharedString::from(of().says),
        when: move || when_line(&of(), host.now_ms()),
    }
}

/// One of a host's sessions as a row of the list. Pressing it opens the session, and pressing the
/// open one's leaves it.
fn listed(desk: Desk, host: Host, id: SessionId) -> impl IntoElement {
    // A copy for each closure that needs it: what they call may come back to this session.
    let id = stored(id);
    let id = move || id.get();
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    let row = face(desk, host, of).listed(move || host.is_open(&id()), move || desk.toggle(&host, &id()));
    let act = move |key: &'static str| match key {
        SETTLE => host.settle(&id()),
        ARCHIVE => host.archive(&id(), true),
        _ => host.archive(&id(), false),
    };
    offering(row, move || acts(&of()), act)
}

/// What a row's menu says it settles, puts away and brings back by.
const SETTLE: &str = "settle";
const ARCHIVE: &str = "archive";
const RESTORE: &str = "restore";

/// What a session's row offers to do from its menu: one that is done and not yet looked at is
/// settled or put away, one that is settled is put away, and one that was put away is brought
/// back. A session that is going offers nothing there.
fn acts(session: &SessionSummary) -> Vec<Act> {
    let act = |key, name| Act { key, name };
    match (session.archived, ended(session), session.settled) {
        (true, ..) => vec![act(RESTORE, "Bring back")],
        (false, true, false) => vec![act(SETTLE, "Settle"), act(ARCHIVE, "Archive")],
        (false, true, true) => vec![act(ARCHIVE, "Archive")],
        (false, false, _) => Vec::new(),
    }
}

/// A session of the list as its row: what the list is made of, whichever group it is in.
fn listed_row(desk: Desk) -> impl Fn(ReadSignal<Listed>, ReadSignal<usize>) -> AnyElement + Copy {
    move |row, _| row.with_untracked(|known| listed(desk, known.host, known.session.id.clone()).into_element())
}

/// The open session, with the room to itself: beside the list, or in its place.
fn opened(desk: Desk, host: Host, id: SessionId) -> impl IntoElement {
    // A copy for each closure that needs it: what they call may come back to this session.
    let id = stored(id);
    let id = move || id.get();
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    let state = move || of().state;
    let live = move || matches!(state(), SessionState::Running | SessionState::Waiting);
    // What its agent waits to be allowed. One request at a time, so the card is made when the
    // Session starts to wait and goes when it is answered.
    let waits = move || of().request.is_some();
    // It shows its latest turn: what the person said to continue it, if they did, what
    // the agent answered, and what it did to get there.
    let turn = move || host.turn(&id());
    let more = move || turn().said;
    let steps = move || turn().steps.into_iter().map(|did| Step { text: did.text, said: did.said }).collect::<Vec<_>>();
    // What the agent said in full takes the sentence's place once the turn has ended, when it
    // says more than the sentence does.
    let answered = move || host.answer(&id()).filter(|_| !live());
    let full = move || answered().is_some_and(|said| said.len() > of().says.len());
    let request = move || {
        when(waits, move || {
            let session = of();
            let place = request_place(desk, host, &session.projects);
            session.request.map(|request| asks(host, session.id, request, place))
        })
    };
    // What it left behind: the files it changed, as a page the host serves.
    let changed = move || of().changes;
    let changes = when(
        move || changed().is_some(),
        move || {
            // The line it stands on names the projects, so it says only how many files, unless
            // they are not in all of them.
            let says = move || changed().map(|changes| files_of(&changes, of().projects.len())).unwrap_or_default();
            result_chip(ResultKind::Changes, "Changes", says).on_press(move || host.open_changes(&id()))
        },
    );
    // And what it handed over for the person to keep: files to save on the device in hand.
    let gave = move || of().handed;
    let files = when(
        move || gave().is_some(),
        move || {
            let says = move || gave().map(|handed| handed_says(&handed)).unwrap_or_default();
            result_chip(ResultKind::File, "Files", says).on_press(move || host.open_files(&id(), false))
        },
    );
    // And what was attached to what was said in it: for any device that sees the session to look at.
    let went = move || of().attached;
    let attached = when(
        move || went().is_some(),
        move || {
            let says = move || {
                went()
                    .map(|attached| match attached.files {
                        1 => SharedString::from(attached.name),
                        several => format!("{several} attached").into(),
                    })
                    .unwrap_or_default()
            };
            result_chip(ResultKind::Attached, "Attached", says).on_press(move || host.open_files(&id(), true))
        },
    );
    let results =
        view().flex_row().flex_wrap().items_center().gap_x_2().gap_y_1().child(changes).child(files).child(attached);
    let detail = view()
        .gap_3()
        // What it asks leads: the rest is what it did before it had to ask.
        .child(request())
        .child(when(
            move || more().is_some(),
            move || {
                said(
                    move || more().map(|said| said.text).unwrap_or_default(),
                    move || more().and_then(|said| said.about),
                    move || more().and_then(|said| said.from),
                )
            },
        ))
        .child(when(full, move || {
            answer(move || answered().unwrap_or_default(), move |words| host.ask_about(&id(), words))
        }))
        // Until the first step is heard, the list takes no room.
        .child(when(move || !steps().is_empty(), move || step_list(steps, move || state() == SessionState::Running)))
        .child(queued(host, id, live));
    // Its answer in full and a request's card say what the sentence says.
    face(desk, host, of).opened(move || full() || waits(), results, detail)
}

/// What was said to a session while it ran: it waits under the steps, to be sent when the turn
/// ends. A session that was stopped keeps it until the person sends it.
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
            let heading =
                move || SharedString::from(if live() { "Next, once this turn ends" } else { "Waiting to be sent" });
            let send = when(
                move || !live(),
                move || row(button(Variant::Default, Size::Sm, "Send now").on_press(move || host.release(&id()))),
            );
            waiting_list(heading, held, move |key: &SharedString| host.withdraw(&id(), key), send)
        },
    )
}

/// Which sessions a group of the inbox holds.
type Holds = fn(Desk, &Listed) -> bool;

fn ended(session: &SessionSummary) -> bool {
    matches!(session.state, SessionState::Done | SessionState::Stopped)
}

/// The inbox: the sessions of every host this device sees, by what they ask of a person, in two
/// parts for the list to hold apart. First the groups, with what needs them at their head; then
/// the folds, at the list's bottom: what they have looked at and left is settled, and folds away
/// there, and what they put away under it.
fn inbox(desk: Desk) -> (impl IntoElement, impl IntoElement) {
    let held = move |holds: Holds| {
        move || desk.sessions().into_iter().filter(|listed| holds(desk, listed)).collect::<Vec<_>>()
    };
    let rows = move |holds: Holds| each(held(holds), Listed::key, listed_row(desk));
    let count = move |holds: Holds| move || held(holds)().len();
    let needs: Holds = |_, listed| listed.session.state == SessionState::Waiting;
    let working: Holds = |_, listed| listed.session.state == SessionState::Running;
    let done: Holds = |_, listed| ended(&listed.session) && !listed.session.settled && !listed.session.archived;
    let settled: Holds = |_, listed| ended(&listed.session) && listed.session.settled && !listed.session.archived;
    let archived: Holds = |_, listed| listed.session.archived;
    // Folded, a group still shows the session that is open.
    let settled_shown: Holds = |desk, listed| {
        let open = desk.unfolded(Folds::Settled) || listed.host.is_open(&listed.session.id);
        ended(&listed.session) && listed.session.settled && !listed.session.archived && open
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
        // Always there, so that "is anything running?" has an answer to read.
        .child(group("Working", Tone::Live, count(working), Some("Nothing is running"), rows(working)))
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
        // What was put away, kept to be brought back: folded until it is looked for.
        .child(when(
            move || count(archived)() > 0,
            move || {
                let open = move || desk.unfolded(Folds::Archived);
                fold("Archived", count(archived), open, move || desk.fold(Folds::Archived), rows(archived_shown))
            },
        ));
    (groups, folds)
}

/// Things a person new to this might say: each asks for nothing to be changed, and works
/// with no folder chosen.
const TRY: [&str; 3] = [
    "What can you do for me here?",
    "Find the largest files in my Downloads folder",
    "Summarise the PDFs in my Documents folder",
];

/// What the screen says in place of the inbox when there is nothing to list.
fn nothing(desk: Desk, host: Host, field: ElementRef, showing: Showing) -> AnyElement {
    match showing {
        Showing::Sessions | Showing::Reaching => view().flex_1().into_element(),
        Showing::Nothing => {
            // Pressed, one of them is in the Line to change or send: nothing is sent for it.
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
        // The host on this machine is started whenever there is none (`Desk::start`): the
        // person sees that it is starting, or why it did not and a way to try again.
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
            if scans() {
                "On the computer, open Tern\u{2019}s Settings, then Devices, and choose Add a device. Type the code \
                 it shows, or scan it. This phone needs to be on the same Wi\u{2011}Fi."
            } else if cfg!(target_os = "android") {
                "On the computer, open Tern\u{2019}s Settings, then Devices, and choose Add a device. Type the code \
                 it shows, or point this phone\u{2019}s camera at it. This phone needs to be on the same \
                 Wi\u{2011}Fi."
            } else {
                "On the computer, open Tern\u{2019}s Settings, then Devices, and choose Add a device. Type the code \
                 it shows. On another network, paste its long code instead."
            },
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

/// What fills the middle of the screen: the list while any host has sessions, or else where
/// things stand with the host the Line speaks to.
fn filling(desk: Desk) -> Showing {
    if desk.has_sessions() { Showing::Sessions } else { showing(desk.current()) }
}

/// One column's body: the inbox as a list, and over it the open session as a page of its own.
/// The pages are the system's, so on a phone the way back is the system's too, as well as the
/// bar's.
fn column(desk: Desk, field: ElementRef) -> impl IntoElement {
    let host = computed(move || desk.current());
    let open = computed(move || desk.current().open_session().map(|session| session.id));
    let filling = computed(move || filling(desk));
    let list = dynamic(move || {
        let now = filling.get();
        // The list is every host's: which of them the Line speaks to does not build it again.
        if now == Showing::Sessions {
            return untracked(|| {
                let (groups, folds) = inbox(desk);
                column_list(groups, folds).into_element()
            });
        }
        let host = host.get();
        untracked(|| nothing(desk, host, field, now))
    });
    let session = dynamic(move || {
        let (host, open) = (host.get(), open.get());
        untracked(|| {
            open.map(|id| {
                // Two hosts may give two sessions one id: the page is named for both.
                let key = format!("{}/{}", host.place().home().display(), id.0);
                stacked(key, move || host.close_session(), feed(opened(desk, host, id)))
            })
        })
    });
    stack(list, session)
}

/// How many projects and how many sessions the page with no session open offers to go back to.
const RECENT_PROJECTS: usize = 3;
const RECENT_SESSIONS: usize = 4;

/// The pane with no session open, on a host that has something to go back to: what the Line is
/// for, and under it the projects worked in last, each a way to start in it, and the sessions
/// that moved last, each a way back into it.
fn start(desk: Desk, host: Host, field: ElementRef) -> impl IntoElement {
    let projects = move || host.recent_projects(RECENT_PROJECTS);
    let project = move |project: ReadSignal<tern_proto::Project>, _| {
        let known = project.get_untracked();
        let glyph = if known.repository { Icon::Branch } else { Icon::Folder };
        let name = SharedString::from(known.name.clone());
        let row = tile_row(glyph, name.clone(), path_line(SharedString::from(known.path)), view())
            .accessibility_label(SharedString::from(format!("Work in {name}")))
            .on_press(move || {
                host.close_session();
                host.work_in(&known.id);
                field.focus();
            });
        // Its tile stands under the list's name, as a session's glyph does under its own.
        view().px_1().child(row)
    };
    let sessions = move || desk.recent_sessions(RECENT_SESSIONS);
    let recent = view()
        .gap_5()
        .child(when(
            move || !projects().is_empty(),
            move || listing("Projects", each(projects, |project: &tern_proto::Project| project.id.clone(), project)),
        ))
        .child(when(
            move || !sessions().is_empty(),
            move || listing("Recent", each(sessions, Listed::key, listed_row(desk))),
        ));
    // Which computer that is, by its name where it is another, and what the person holds.
    let words = move || {
        let on = match host.elsewhere() {
            true => host.host_name().unwrap_or_else(|| "your host".into()),
            false => "this computer".into(),
        };
        let phone = cfg!(any(target_os = "ios", target_os = "android"));
        let leaves = if phone { "when you put this down" } else { "when this window is closed" };
        SharedString::from(format!(
            "It runs on {on} and keeps going {leaves}. A session that needs you comes to the top of the list."
        ))
    };
    home("Say what you want", words, recent)
}

/// Beside the inbox: the open session, or, with none open, what the Line is for, what there is to
/// go back to, and where things stand with the host the Line speaks to.
fn pane(desk: Desk, field: ElementRef) -> impl IntoElement {
    let host = computed(move || desk.current());
    let open = computed(move || desk.current().open_session().map(|session| session.id));
    let showing = computed(move || showing(desk.current()));
    // A host with nothing asked of it yet may still have projects to start in, and another
    // host may have sessions to go back to.
    let offers = computed(move || desk.has_sessions() || !desk.current().recent_projects(1).is_empty());
    dynamic(move || {
        let (host, open, showing, offers) = (host.get(), open.get(), showing.get(), offers.get());
        untracked(|| match (open, showing) {
            (Some(id), _) => feed(opened(desk, host, id)).into_element(),
            (None, Showing::Sessions | Showing::Nothing) if offers => start(desk, host, field).into_element(),
            (None, other) => nothing(desk, host, field, other),
        })
    })
}

/// Where an open session runs, said and not chosen: that was settled when it started.
fn runs(desk: Desk) -> impl IntoElement {
    let names = move || {
        let projects = desk.current().open_session().map(|session| session.projects).unwrap_or_default();
        projects.into_iter().map(SharedString::from).collect::<Vec<_>>()
    };
    place_mark(names)
}

/// The host's folders as the browser lists them.
fn folder_listing(host: Host) -> Option<Listing> {
    let said = host.listing()?;
    let folder = |entry: tern_proto::FolderEntry| Folder {
        name: entry.name.into(),
        path: entry.path.into(),
        repository: entry.repository,
        project: entry.project,
    };
    Some(Listing {
        at: said.at.map(Into::into),
        up: said.up.map(Into::into),
        folders: said.folders.into_iter().map(folder).collect(),
        unreadable: said.unreadable.map(Into::into),
    })
}

/// Where the next thing said will run: folders of `host`, the computer the bar names. A folder
/// of this computer's is added with this device's own picker; one of another computer's is
/// found among that computer's folders, as it lists them, since its files are not this device's.
fn place(desk: Desk, host: Host) -> impl IntoElement {
    let places = move || {
        let place = |(project, chosen): (tern_proto::Project, bool)| Place {
            key: project.id.0.into(),
            name: project.name.into(),
            path: project.path.into(),
            repository: project.repository,
            chosen,
        };
        host.projects().into_iter().map(place).collect::<Vec<_>>()
    };
    let picker = WherePicker {
        places,
        on_toggle: move |place: &SharedString| host.toggle_project(&ProjectId(place.to_string())),
        on_remove: move |place: &SharedString| host.remove_project(&ProjectId(place.to_string())),
        adding: match desk.own().filter(|own| *own == host) {
            Some(own) => Adding::Here(move || own.add_project()),
            None => Adding::There(FolderBrowser {
                listing: move || folder_listing(host),
                on_open: move |path: Option<SharedString>| host.browse(path.map(|path| path.to_string())),
                on_take: move |path: SharedString| host.add_folder(path.to_string()),
            }),
        },
    };
    view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1()
        .child(picker.build(where_chip(move || host.chosen_names())))
        .child(agent(host))
}

/// Which agent the next session goes to, among those installed on `host`: there only where
/// there is more than one to choose from. The one Settings has is chosen until another is.
fn agent(host: Host) -> impl IntoElement {
    let takers = move || {
        let usual = host.settings().and_then(|settings| settings.taking);
        let next = host.next_agent();
        let taker = |agent: tern_proto::AgentOffer| {
            let is_usual = usual.as_deref() == Some(agent.name.as_str());
            let chosen = next.as_ref().map_or(is_usual, |next| *next == agent.id);
            let under = match (is_usual, agent.version.is_empty()) {
                (true, _) => "As in Settings".to_owned(),
                (false, true) => "Installed".to_owned(),
                (false, false) => format!("Version {}", agent.version),
            };
            Taker { key: agent.id.into(), name: agent.name.into(), under: under.into(), chosen }
        };
        host.agents().into_iter().map(taker).collect::<Vec<_>>()
    };
    let named = move || {
        takers().into_iter().find(|taker| taker.chosen).map_or_else(|| SharedString::from("Agent"), |taker| taker.name)
    };
    // The one Settings has is no choice of the next session's own.
    let choose = move |key: &SharedString| {
        let usual = host.settings().and_then(|settings| settings.taking);
        let usual = host.agents().into_iter().find(|agent| Some(&agent.name) == usual.as_ref()).map(|agent| agent.id);
        host.choose_agent(Some(key.to_string()).filter(|key| Some(key) != usual.as_ref()));
    };
    when(move || takers().len() > 1, move || AgentPicker { takers, on_choose: choose }.build(agent_chip(named)))
}

/// Where the next thing said will run, on the computer the bar names, or with a session open
/// where that one runs.
fn scope(desk: Desk) -> impl IntoElement {
    let continuing = computed(move || desk.current().open_session().is_some());
    let speaks_to = computed(move || desk.current());
    let shown = dynamic(move || {
        let (continuing, host) = (continuing.get(), speaks_to.get());
        untracked(|| if continuing { runs(desk).into_element() } else { place(desk, host).into_element() })
    });
    view().flex_row().flex_shrink(1.0).min_w(px(0.0)).items_center().child(shown)
}

/// What stands over what is typed in the Line: the files and sessions that go with it, each
/// with a way to take it off, and the sessions an "@" being typed may mean.
fn goes_along(desk: Desk) -> impl IntoElement {
    let all = move || {
        let thing = |thing: desk::Along| Along {
            key: thing.key().into(),
            name: thing.name(),
            session: matches!(thing, desk::Along::Session(_)),
        };
        desk.along().into_iter().map(thing).collect::<Vec<_>>()
    };
    // An offer is known by its host and its session's id: two hosts may give two sessions one id.
    let known = |offered: &Listed| format!("{} {}", offered.host.place().home().display(), offered.session.id.0);
    let offers = move || {
        let several = desk.several();
        let offer = |offered: Listed| {
            let when = when_line(&offered.session, offered.host.now_ms());
            // Which computer it is on, where there is more than one it could be.
            let under = if several { format!("{} \u{00b7} {when}", host_name(offered.host)).into() } else { when };
            Offer { key: known(&offered).into(), title: offered.session.title.clone().into(), under }
        };
        desk.offers().into_iter().map(offer).collect::<Vec<_>>()
    };
    let pick = move |key: &SharedString| {
        if let Some(offered) = desk.offers().into_iter().find(|offered| known(offered) == key.as_str()) {
            desk.point_at(&offered);
        }
    };
    // The agent's own commands, while what is typed is a "/" and a word at its start.
    let commands = move || {
        let command = |command: AgentCommand| {
            let under = match (command.about.is_empty(), command.hint.is_empty()) {
                (_, true) => command.about,
                (true, false) => command.hint,
                (false, false) => format!("{} \u{00b7} {}", command.about, command.hint),
            };
            Offer { key: command.name.clone().into(), title: format!("/{}", command.name).into(), under: under.into() }
        };
        desk.commands().into_iter().map(command).collect::<Vec<_>>()
    };
    let using = move |name: &SharedString| desk.use_command(name);
    view()
        .gap_1p5()
        .child(offer_list(COMMANDS_OFFERED, commands, using))
        .child(offer_list(SESSIONS_OFFERED, offers, pick))
        .child(along_row(all, move |key: &SharedString| desk.take_off(key)))
}

/// What stands at the end of the Line before Send: the agent's own options for this session,
/// where its agent offers any, and the way to attach files.
fn line_tools(desk: Desk) -> impl IntoElement {
    let host = move || desk.current();
    let all = move || {
        let host = host();
        let preferred = host.preferred();
        let option = |option: tern_proto::AgentOption| {
            let named =
                |value: &str| option.choices.iter().find(|choice| choice.value == value).map(|c| c.name.clone());
            let own = preferred.iter().find(|chosen| chosen.id == option.id).map(|chosen| chosen.value.clone());
            // What Settings has for every session: the owner's choice, or nothing chosen there.
            let usual = named(&option.chosen);
            let unset = Pick {
                key: SharedString::default(),
                name: "As in Settings".into(),
                about: usual.clone().unwrap_or_else(|| "Left to the agent".to_owned()).into(),
            };
            let offered = option.choices.iter().map(|c| Pick {
                key: c.value.clone().into(),
                name: c.name.clone().into(),
                about: c.about.clone().into(),
            });
            // This session's choice, else Settings', else what the agent has.
            let says = own
                .as_deref()
                .and_then(named)
                .or(usual)
                .unwrap_or_else(|| named(&option.current).unwrap_or_else(|| option.current.clone()));
            Choosable {
                key: option.id.clone().into(),
                name: option.name.clone().into(),
                says: says.into(),
                own: own.is_some(),
                choices: std::iter::once(unset).chain(offered).collect(),
                chosen: own.unwrap_or_default().into(),
            }
        };
        host.agent_options().into_iter().map(option).collect::<Vec<_>>()
    };
    let title = move || {
        SharedString::from(if host().open_session().is_some() { "For this session" } else { "For the next session" })
    };
    let options = options_menu(
        title,
        all,
        move || host().look_settings(),
        move |option: &SharedString, value: &SharedString| host().prefer(option, value),
    );
    view()
        .flex_row()
        .items_center()
        .gap_0p5()
        .child(options)
        .child(attach_button().on_press(move || desk.choose_files()))
}

fn screen(desk: Desk, open: Open, ways: Ways) -> impl IntoElement {
    let field = element_ref();
    // The host the Line speaks to: the open session's, or the one the next session will run on.
    let host = move || desk.current();
    let trouble = when(move || desk.trouble().is_some(), move || toast(move || desk.trouble().unwrap_or_default()));
    // What is said to an open session that is going waits for its turn to end.
    let going = move || {
        host()
            .open_session()
            .is_some_and(|session| matches!(session.state, SessionState::Running | SessionState::Waiting))
    };
    // The Line is there whenever there is a host to say something to, heard just now or not.
    // A device that has not paired has none: its screen is the pairing, and nothing else.
    let line = when(
        move || host().has_host(),
        move || {
            Line {
                draft: desk.draft(),
                quote: desk.quote(),
                predicts: move || host().prediction(),
                asks: move || match (desk.quote().with(Option::is_some), host().open_session().is_some()) {
                    (true, _) => "Ask about this…",
                    (false, true) if going() => "Say what to do next…",
                    (false, true) => "Say more…",
                    (false, false) => "Say what you want…",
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
                over: Some(goes_along(desk).into_element()),
                on_drop: Some(Box::new(move |files| desk.attach(files))),
                takes_return: Some(Box::new(move || desk.take_first())),
            }
            .build(Some(scope(desk)), Some(line_tools(desk)))
        },
    );
    // What lies over the sessions: a result that is open, of the host the Line speaks to, and
    // over that Settings.
    let speaks_to = computed(move || desk.current());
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
        .child(when(move || panes() && !beside(desk), move || corner_foot(desk, open)))
        .child(over(|host| result(host).into_element()))
        .child(over(|host| handed(host).into_element()))
        .child(settings::settings(desk, open));
    // In two panes the inbox is a list at the side and the open session has the pane. In one
    // column the inbox is the body, and the open session takes its place.
    if panes() {
        let (bar, pane) = (top(desk, field, open, ways), pane(desk, field));
        let (groups, folds) = inbox(desk);
        let side = side_list(groups, folds, side_foot(desk, open));
        frame(bar, side, pane, move || beside(desk), trouble, line, cover, false)
    } else {
        // On a computer Escape leaves the open session for the list, as it did while the system's
        // way back popped its page, which the mouse's back button no longer does (`stacked`). A
        // field being typed in and an open popover keep Escape for themselves.
        if is_desktop() {
            let escape = KeyOptions { when: When::NotEditing, pass_through: true, ..KeyOptions::default() };
            on_key_with("escape", escape, move |_| ways.leave());
        }
        // On a phone what lies over the sessions takes the whole screen, the app's bar with it:
        // its own bar is the only one. A computer's bar is its window's own, and stays.
        let phone = cfg!(any(target_os = "ios", target_os = "android"));
        let bar = top(desk, field, open, ways);
        frame(bar, column(desk, field), None::<View>, || true, trouble, line, cover, phone)
    }
}

/// The home screen. It connects once, whatever form the window takes, and is one screen for
/// every host the device sees: built again only for another form.
pub(crate) fn sessions() -> impl IntoElement {
    let desk = Desk::start();
    crate::notices::watch(desk);
    let open: Open = signal(None);
    let ways = Ways { desk, open, history: History::start(desk) };
    // Command and comma opens Settings, as it does in any app on a Mac. Back and forward have a
    // browser's keys: Command and a bracket on a Mac, Control and a bracket or Alt and an arrow
    // elsewhere. On a Mac Option and an arrow moves through what is typed, and is left to that.
    if is_desktop() {
        on_key("mod+,", move |_| open.set(Some(settings::first(desk))));
        let mut keys = vec![("mod+[", Go::Back), ("mod+]", Go::Forward)];
        if os() != nsh_core::platform::Os::MacOs {
            keys.extend([("alt+left", Go::Back), ("alt+right", Go::Forward)]);
        }
        for (key, go) in keys {
            on_key(key, move |_| ways.go(go));
        }
    }
    // The mouse's own back and forward buttons, anywhere over the window, heard as they are let
    // go of. The system takes the back button's press as its way back, which on a computer pops
    // no page of the one column: going back is this screen's own there.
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
    fn a_time_reads_as_how_long_ago() {
        let now = 1_000_000_000.0;
        let before = |minutes: f64| (now - minutes * 60_000.0) as u64;
        assert_eq!(ago(now, before(0.5)), "Just now");
        assert_eq!(ago(now, before(1.0)), "1 min ago");
        assert_eq!(ago(now, before(59.9)), "59 min ago");
        assert_eq!(ago(now, before(60.0)), "1 h ago");
        assert_eq!(ago(now, before(23.0 * 60.0 + 59.0)), "23 h ago");
        assert_eq!(ago(now, before(24.0 * 60.0)), "1 d ago");
        assert_eq!(ago(now, before(9.0 * 24.0 * 60.0)), "9 d ago");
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
        // A host that did not say when the turn began.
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
        // With no plain choice to go further than, it is named for what it is.
        let alone = [offered("Allow every edit for the rest of this host", ChoiceKind::AllowAlways)];
        let whole = "Always allow: Allow every edit for the rest of this host";
        assert_eq!(names(&alone), [("Always allow".into(), Some(whole.into()))]);
    }

    #[test]
    fn a_choice_keeps_its_agents_name_where_a_short_one_would_not_tell_it_apart() {
        let short = [offered("Allow", ChoiceKind::AllowOnce), offered("Always allow", ChoiceKind::AllowAlways)];
        assert_eq!(names(&short), [("Allow".into(), None), ("Always allow".into(), None)]);
        // A long name that is not an "always" says something a short one cannot.
        let told = [offered("No, and tell it what to do differently", ChoiceKind::RejectOnce)];
        assert_eq!(names(&told), [("No, and tell it what to do differently".into(), None)]);
        // Two that would both be "Always allow" keep their own names.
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
        // Beside the names of the session's projects, only what the names do not say.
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
