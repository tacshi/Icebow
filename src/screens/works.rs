//! The home screen: the host's Works, newest activity first, and the Line under them
//! (DESIGN.md, "Structure"). Everything it shows is what the host last said.

use std::time::Duration;

use mayfly_client::Link;
use mayfly_proto::{Changes, Choice, ChoiceKind, Device, DeviceId, ProjectId, Request, WorkId, WorkState, WorkSummary};
use nsh_core::prelude::*;

use crate::{
    scanner::scans,
    session::Session,
    ui::{
        Devices, Icon, Line, Paired, Place, ProjectPicker, Reach, ResultKind, Size, Tone, Variant, WorkRow, answer,
        bar, button, code_tile, feed, fold, for_form, frame, group, home, host_mark, icon_text_button, listing, notice,
        open_in, pairing, panes, path_line, project_chip, project_mark, request_card, result_chip, result_frame, row,
        said, side_list, small_icon_button, stack, stacked, step_list, tile_row, toast, waiting,
    },
};

/// What a page of Mayfly's own tells the app once it has drawn its first frame.
const DRAWN: &str = "drawn";
/// How long a page that says nothing is given to draw after it has loaded.
const PAGE_DRAWS: Duration = Duration::from_millis(300);

/// What fills the middle of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Showing {
    Works,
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

fn showing(session: Session) -> Showing {
    // Works heard before the host went stay on screen: they are still what it last said.
    if session.has_works() {
        return Showing::Works;
    }
    match session.link() {
        Link::Connected => Showing::Nothing,
        Link::Connecting => Showing::Reaching,
        Link::NoHost => Showing::NoHost,
        Link::Lost(_) => Showing::Lost,
        Link::Unpaired => Showing::Unpaired,
        Link::Unreachable => Showing::Unreachable,
    }
}

/// How long ago `then_ms` was, in a Work row's words.
fn ago(now_ms: f64, then_ms: u64) -> String {
    let minutes = ((now_ms - then_ms as f64) / 60_000.0).max(0.0) as u64;
    match minutes {
        0 => "Just now".into(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        _ => format!("{} d ago", minutes / 1440),
    }
}

/// A Work's corner: that it is working or needs someone, or else when it last moved.
fn when_line(work: &WorkSummary, now_ms: f64) -> SharedString {
    match work.state {
        WorkState::Running => "Working".into(),
        WorkState::Waiting => "Needs you".into(),
        WorkState::Done | WorkState::Stopped => ago(now_ms, work.updated_ms).into(),
    }
}

fn projects_line(projects: &[String]) -> SharedString {
    if projects.is_empty() { "No folder".into() } else { projects.join(" · ").into() }
}

/// The screen's bar: the list's toggle where there are two panes, the host, the Work the Line
/// continues, and a way to start a new one.
fn top(session: Session, field: ElementRef) -> impl IntoElement {
    let reach = move || if session.connected() { Reach::Here } else { Reach::Away };
    let note = move || match session.link() {
        Link::Connected => "",
        Link::Connecting => "Connecting…",
        Link::NoHost => "Not running",
        Link::Lost(_) => "Disconnected",
        Link::Unpaired => "Not paired",
        Link::Unreachable => "Out of reach",
    };
    // While the host cannot be heard its name says so, and needs the room.
    let title = move || match session.open_work() {
        _ if !session.connected() => SharedString::default(),
        Some(work) => work.title.into(),
        None => "Mayfly".into(),
    };
    let toggle = panes().then(|| {
        let name = move || {
            SharedString::from(if session.side() { "Hide the list of Works" } else { "Show the list of Works" })
        };
        small_icon_button(Icon::Sidebar, name).mr_1().on_press(move || session.toggle_side())
    });
    // In one column the open Work stands where the list was: this is the way back to it. A
    // result that is open has its own bar and its own way back, and one arrow is enough.
    let back = (!panes()).then(|| {
        when(
            move || session.open_work().is_some() && session.shown().is_none(),
            move || {
                small_icon_button(Icon::Back, || "Back to Works".into()).mr_1().on_press(move || session.close_work())
            },
        )
    });
    // A device with no host yet has no Work to start.
    let new = when(
        move || session.has_host(),
        move || {
            small_icon_button(Icon::Plus, || "New Work".into()).on_press(move || {
                session.close_work();
                field.focus();
            })
        },
    );
    // The host's own screen is where its devices are added and removed.
    let devices = (!session.elsewhere()).then(|| {
        Devices {
            devices: move || {
                let paired =
                    |device: Device| Paired { key: device.id.0.into(), name: device.name.into(), here: device.here };
                session.devices().into_iter().map(paired).collect::<Vec<_>>()
            },
            code: move || session.invited(),
            on_invite: move || session.invite(),
            on_remove: move |device: &SharedString| session.remove_device(&DeviceId(device.to_string())),
            on_name: move |device: &SharedString, name: String| {
                session.name_device(&DeviceId(device.to_string()), name);
            },
            on_copy: move |code: SharedString| session.copy_code(code),
        }
        .build()
    });
    // A host elsewhere goes by the name it gave: its machine's. Until it has said, and on a
    // device with no host yet, it is only "your host".
    let host = move || match session.elsewhere() {
        true => session.host_name().unwrap_or_else(|| "Your host".into()),
        false => "This computer".into(),
    };
    let lead = view().flex_row().items_center().child(toggle).child(back).child(host_mark(host, reach, note));
    let trail = view().flex_row().items_center().gap_0p5().child(devices).child(new);
    bar(lead, title, move || session.open_work().is_none(), trail)
}

/// What a Work that is gone from the list is drawn from, for the moment before it is not drawn.
fn gone(id: &WorkId) -> WorkSummary {
    WorkSummary {
        id: id.clone(),
        title: String::new(),
        projects: Vec::new(),
        state: WorkState::Stopped,
        says: String::new(),
        updated_ms: 0,
        settled: true,
        next: None,
        request: None,
        changes: None,
    }
}

/// What a Work's agent asks to be allowed, with the agent's own choices as buttons: the first
/// that allows is the one to press, a refusal is marked as one, and the rest are plain.
fn asks(session: Session, work: WorkId, request: Request, place: SharedString) -> impl IntoElement {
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
            let (work, asked, chosen) = (work.clone(), request.id.clone(), offered.id.clone());
            button(variant, Size::Lg, name).on_press(move || session.choose(&work, &asked, &chosen))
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

/// How many files a Work changed, beside the names of its `projects` projects: "5 files", or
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

/// How many files a Work changed, and where: "2 files · tide-tables", "5 files · 3 projects".
fn files_in(changes: &Changes) -> SharedString {
    let files = files(changes);
    match changes.projects.as_slice() {
        [] => files.into(),
        [only] => format!("{files} · {only}").into(),
        several => format!("{files} · {} projects", several.len()).into(),
    }
}

/// The result that is open, over the Works: a Work's Changes, as the page its host serves.
fn result(session: Session) -> impl IntoElement {
    when(
        move || session.shown().is_some(),
        move || {
            let of = move || session.shown().and_then(|shown| session.work(&shown.work));
            let address = move || session.shown().and_then(|shown| shown.address);
            let files =
                move || of().and_then(|work| work.changes).map(|changes| files_in(&changes)).unwrap_or_default();
            // A page that cannot be shown says so, with the web view's own reason: a blank
            // frame tells a person nothing.
            let failed = signal(None::<SharedString>);
            // A web view is a blank white sheet until its page has loaded, which takes a second
            // or two the first time after the app starts. Until then it is not drawn, and a
            // wait long enough to notice says what it is.
            let loaded = signal(false);
            // Loaded is not drawn: for a few frames after its page has loaded a web view is
            // still that sheet, black in the dark. Mayfly's own pages say when they have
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
            let shown = move || session.shown();
            let places = move || {
                let openers = shown().map(|shown| shown.openers).unwrap_or_default();
                openers.into_iter().map(|opener| (opener.id.into(), opener.name.into())).collect::<Vec<_>>()
            };
            let chosen = move || shown().and_then(|shown| shown.opener).map(SharedString::from);
            // Another place to open it is a place on the host's own screen, so the host offers
            // none to a device elsewhere.
            let elsewhere = when(
                move || !places().is_empty(),
                move || open_in(places, chosen, move |opener: &SharedString| session.open_in(opener)),
            );
            result_frame(Icon::Changes, "Changes", files, move || session.close_result(), elsewhere, page)
        },
    )
}

/// What a Work shows wherever it is drawn. `of` is the Work as last heard.
fn face(
    session: Session,
    of: impl Fn() -> WorkSummary + Copy + 'static,
) -> WorkRow<
    impl Fn() -> WorkState + Copy + 'static,
    impl IntoReactive<SharedString>,
    impl IntoReactive<SharedString>,
    impl IntoReactive<SharedString>,
    impl IntoReactive<SharedString>,
> {
    WorkRow {
        state: move || of().state,
        title: move || SharedString::from(of().title),
        projects: move || projects_line(&of().projects),
        says: move || SharedString::from(of().says),
        when: move || when_line(&of(), session.now_ms()),
    }
}

/// One of the host's Works as a row of the list. Pressing it opens the Work, and pressing the
/// open one's leaves it.
fn listed(session: Session, id: WorkId) -> impl IntoElement {
    // A copy for each closure that needs it: what they call may come back to this Work.
    let id = stored(id);
    let id = move || id.get();
    let of = move || session.work(&id()).unwrap_or_else(|| gone(&id()));
    face(session, of).listed(move || session.is_open(&id()), move || session.toggle(&id()))
}

/// The open Work, with the room to itself: beside the list, or in its place.
fn opened(session: Session, id: WorkId) -> impl IntoElement {
    // A copy for each closure that needs it: what they call may come back to this Work.
    let id = stored(id);
    let id = move || id.get();
    let of = move || session.work(&id()).unwrap_or_else(|| gone(&id()));
    let state = move || of().state;
    let live = move || matches!(state(), WorkState::Running | WorkState::Waiting);
    // What its agent waits to be allowed. One request at a time, so the card is made when the
    // Work starts to wait and goes when it is answered.
    let waits = move || of().request.is_some();
    // It shows its latest turn: what the person said to continue it, if they did, what
    // the agent answered, and what it did to get there.
    let turn = move || session.turn(&id());
    let more = move || turn().said;
    let steps = move || turn().steps;
    // What the agent said in full takes the sentence's place once the turn has ended, when it
    // says more than the sentence does.
    let answered = move || session.answer(&id()).filter(|_| !live());
    let full = move || answered().is_some_and(|said| said.len() > of().says.len());
    let request = move || {
        when(waits, move || {
            let work = of();
            let place = SharedString::from(format!("In {}", projects_line(&work.projects).to_lowercase()));
            work.request.map(|request| asks(session, work.id, request, place))
        })
    };
    let tools = when(live, move || {
        row(icon_text_button(Variant::Default, Size::Sm, Icon::Stop, "Stop").on_press(move || session.stop(&id())))
    });
    // What it left behind: the files it changed, as a page the host serves.
    let changed = move || of().changes;
    let results = when(
        move || changed().is_some(),
        move || {
            // The line it stands on names the projects, so it says only how many files, unless
            // they are not in all of them.
            let says = move || changed().map(|changes| files_of(&changes, of().projects.len())).unwrap_or_default();
            result_chip(ResultKind::Changes, "Changes", says).on_press(move || session.open_changes(&id()))
        },
    );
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
                )
            },
        ))
        .child(when(full, move || {
            answer(move || answered().unwrap_or_default(), move |words| session.ask_about(&id(), words))
        }))
        // Until the first step is heard, the list takes no room.
        .child(when(move || !steps().is_empty(), move || step_list(steps, move || state() == WorkState::Running)))
        .child(tools);
    // Its answer in full and a request's card say what the sentence says.
    face(session, of).opened(move || full() || waits(), results, detail)
}

/// Which Works a group of the inbox holds.
type Holds = fn(&WorkSummary) -> bool;

fn ended(work: &WorkSummary) -> bool {
    matches!(work.state, WorkState::Done | WorkState::Stopped)
}

/// The inbox: the host's Works by what they ask of a person. What needs them is first; what
/// they have looked at and left is settled, and folds away.
fn inbox(session: Session) -> impl IntoElement {
    let held = move |holds: Holds| move || session.works().into_iter().filter(holds).collect::<Vec<_>>();
    let rows = move |works: fn(Session) -> Vec<WorkSummary>| {
        each(
            move || works(session),
            |work: &WorkSummary| work.id.clone(),
            move |work, _| work.with_untracked(|known| listed(session, known.id.clone())),
        )
    };
    let needs: Holds = |work| work.state == WorkState::Waiting;
    let working: Holds = |work| work.state == WorkState::Running;
    let done: Holds = |work| ended(work) && !work.settled;
    let settled: Holds = |work| ended(work) && work.settled;
    let count = move |holds: Holds| move || held(holds)().len();
    view()
        .gap_3()
        .child(when(
            move || count(needs)() > 0,
            move || {
                group(
                    "Needs you",
                    Tone::Attention,
                    count(needs),
                    None,
                    rows(|session| {
                        session.works().into_iter().filter(|work| work.state == WorkState::Waiting).collect()
                    }),
                )
            },
        ))
        // Always there, so that "is anything running?" has an answer to read.
        .child(group(
            "Working",
            Tone::Live,
            count(working),
            Some("Nothing is running"),
            rows(|session| session.works().into_iter().filter(|work| work.state == WorkState::Running).collect()),
        ))
        .child(when(
            move || count(done)() > 0,
            move || {
                group(
                    "Done",
                    Tone::Neutral,
                    count(done),
                    None,
                    rows(|session| session.works().into_iter().filter(|work| ended(work) && !work.settled).collect()),
                )
            },
        ))
        .child(when(
            move || count(settled)() > 0,
            move || {
                // Folded, the settled Works still show the one that is open.
                fold(
                    "Settled",
                    count(settled),
                    move || session.unfolded(),
                    move || session.fold(),
                    rows(|session| {
                        let shown = |work: &WorkSummary| {
                            ended(work) && work.settled && (session.unfolded() || session.is_open(&work.id))
                        };
                        session.works().into_iter().filter(shown).collect()
                    }),
                )
            },
        ))
}

/// What the screen says in place of the inbox when there is nothing to list.
fn nothing(session: Session, showing: Showing) -> AnyElement {
    match showing {
        Showing::Works | Showing::Reaching => view().flex_1().into_element(),
        Showing::Nothing => notice(
            "Nothing here yet",
            if session.elsewhere() {
                "Say what you want in the line below. It keeps going on your host when you put this down."
            } else {
                "Say what you want in the line below. It keeps going on this computer when you close this window."
            },
            None::<View>,
        )
        .into_element(),
        Showing::NoHost => notice(
            "No host is running here",
            "The host does the work, and keeps it going while this window is closed. Start it in a terminal and \
             this window finds it.",
            code_tile("mayflyd serve"),
        )
        .into_element(),
        Showing::Lost => notice(
            "The host cannot be reached",
            move || match session.link() {
                Link::Lost(why) => SharedString::from(why),
                _ => SharedString::default(),
            },
            None::<View>,
        )
        .into_element(),
        Showing::Unpaired => notice(
            "Pair this device with a host",
            if scans() {
                "On the host's own screen, open Devices and add a device. Scan the code it shows, or paste it here."
            } else if cfg!(target_os = "android") {
                "On the host's own screen, open Devices and add a device. Point this phone's camera at the code it \
                 shows, or paste it here."
            } else {
                "On the host's own screen, open Devices and add a device. Paste the code it shows here."
            },
            pairing(
                session.pairing(),
                move || session.pairing_now(),
                move || session.pair(),
                scans().then_some(move |text: &str| session.scanned(text)),
            ),
        )
        .into_element(),
        Showing::Unreachable => notice(
            "The host is out of reach",
            "This device is paired with a host that does not answer. It may be asleep, or on another network. \
             Mayfly keeps trying.",
            None::<View>,
        )
        .into_element(),
    }
}

/// One column's body: the inbox as a list, and over it the open Work as a page of its own.
/// The pages are the system's, so the way back is the system's too, as well as the bar's.
fn column(session: Session) -> impl IntoElement {
    let open = computed(move || session.open_work().map(|work| work.id));
    let showing = computed(move || showing(session));
    let list = dynamic(move || {
        let now = showing.get();
        untracked(|| match now {
            Showing::Works => feed(inbox(session)).into_element(),
            other => nothing(session, other),
        })
    });
    let work = dynamic(move || {
        let open = open.get();
        untracked(|| open.map(|id| stacked(id.0.clone(), move || session.close_work(), feed(opened(session, id)))))
    });
    stack(list, work)
}

/// How many projects and how many Works the page with no Work open offers to go back to.
const RECENT_PROJECTS: usize = 3;
const RECENT_WORKS: usize = 4;

/// The pane with no Work open, on a host that has something to go back to: what the Line is
/// for, and under it the projects worked in last, each a way to start in it, and the Works
/// that moved last, each a way back into it.
fn start(session: Session, field: ElementRef) -> impl IntoElement {
    let projects = move || session.recent_projects(RECENT_PROJECTS);
    let project = move |project: ReadSignal<mayfly_proto::Project>, _| {
        let known = project.get_untracked();
        let glyph = if known.repository { Icon::Branch } else { Icon::Folder };
        let name = SharedString::from(known.name.clone());
        let row = tile_row(glyph, name.clone(), path_line(SharedString::from(known.path)), view())
            .accessibility_label(SharedString::from(format!("Work in {name}")))
            .on_press(move || {
                session.close_work();
                session.work_in(&known.id);
                field.focus();
            });
        // Its tile stands under the list's name, as a Work's glyph does under its own.
        view().px_1().child(row)
    };
    let works = move || session.recent_works(RECENT_WORKS);
    let recent = view()
        .gap_5()
        .child(when(
            move || !projects().is_empty(),
            move || listing("Projects", each(projects, |project: &mayfly_proto::Project| project.id.clone(), project)),
        ))
        .child(when(
            move || !works().is_empty(),
            move || {
                listing(
                    "Recent",
                    each(
                        works,
                        |work: &WorkSummary| work.id.clone(),
                        move |work, _| work.with_untracked(|known| listed(session, known.id.clone())),
                    ),
                )
            },
        ));
    let words = if session.elsewhere() {
        "It runs on your host and keeps going when you put this down. A Work that needs you comes to the top of \
         the list."
    } else {
        "It runs on this computer and keeps going when this window is closed. A Work that needs you comes to \
         the top of the list."
    };
    home("Say what you want", words, recent)
}

/// Beside the inbox: the open Work, or, with none open, what the Line is for, what there is to
/// go back to, and where things stand with the host.
fn pane(session: Session, field: ElementRef) -> impl IntoElement {
    let open = computed(move || session.open_work().map(|work| work.id));
    let showing = computed(move || showing(session));
    // A host with nothing asked of it yet may still have projects to start in.
    let offers = computed(move || session.has_works() || !session.recent_projects(1).is_empty());
    dynamic(move || {
        let (open, showing, offers) = (open.get(), showing.get(), offers.get());
        untracked(|| match (open, showing) {
            (Some(id), _) => feed(opened(session, id)).into_element(),
            (None, Showing::Works | Showing::Nothing) if offers => start(session, field).into_element(),
            (None, other) => nothing(session, other),
        })
    })
}

/// Where the next thing said will run. With no Work open it opens the picker; with one open it
/// only says where that Work runs, which was settled when it started.
fn scope(session: Session) -> impl IntoElement {
    let continuing = computed(move || session.open_work().is_some());
    dynamic(move || {
        if continuing.get() {
            let names = move || {
                let of = session.open_work().map(|work| work.projects).unwrap_or_default();
                of.into_iter().map(SharedString::from).collect::<Vec<_>>()
            };
            return untracked(|| project_mark(names).into_element());
        }
        untracked(|| {
            let places = move || {
                let place = |(project, chosen): (mayfly_proto::Project, bool)| Place {
                    key: project.id.0.into(),
                    name: project.name.into(),
                    path: project.path.into(),
                    repository: project.repository,
                    chosen,
                };
                session.projects().into_iter().map(place).collect::<Vec<_>>()
            };
            ProjectPicker {
                places,
                on_toggle: move |key: &SharedString| session.toggle_project(&ProjectId(key.to_string())),
                on_remove: move |key: &SharedString| session.remove_project(&ProjectId(key.to_string())),
                // A folder is picked on the host's own screen: its files are not this device's.
                on_add: (!session.elsewhere()).then_some(move || session.add_project()),
            }
            .build(project_chip(move || session.chosen_names()))
            .into_element()
        })
    })
}

fn screen(session: Session) -> impl IntoElement {
    let field = element_ref();
    let trouble =
        when(move || session.trouble().is_some(), move || toast(move || session.trouble().unwrap_or_default()));
    // The Line is there whenever there is a host to say something to, heard just now or not.
    // A device that has not paired has none: its screen is the pairing, and nothing else.
    let line = when(
        move || session.has_host(),
        move || {
            Line {
                draft: session.draft(),
                quote: session.quote(),
                predicts: move || session.prediction(),
                asks: move || match (session.quote().with(Option::is_some), session.open_work().is_some()) {
                    (true, _) => "Ask about this…",
                    (false, true) => "Say more…",
                    (false, false) => "Say what you want…",
                },
                field,
                ready: move || session.can_send(),
                on_send: move |text: String| session.send(text),
                on_talk: None,
            }
            .build(Some(scope(session)), None::<View>)
        },
    );
    // In two panes the inbox is a list at the side and the open Work has the pane. In one
    // column the inbox is the body, and the open Work takes its place.
    if panes() {
        let list = when(move || session.has_works(), move || side_list(inbox(session)));
        let (bar, pane) = (top(session, field), pane(session, field));
        frame(bar, list, pane, move || session.side(), trouble, line, result(session), false)
    } else {
        // On a phone an open result takes the whole screen, the app's bar with it: its own
        // bar is the only one. A computer's bar is its window's own, and stays.
        let phone = cfg!(any(target_os = "ios", target_os = "android"));
        frame(top(session, field), column(session), None::<View>, || true, trouble, line, result(session), phone)
    }
}

/// The home screen. It connects once, whatever form the window takes.
pub(crate) fn works() -> impl IntoElement {
    let session = Session::start();
    for_form(move || screen(session))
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
        let alone = [offered("Allow every edit for the rest of this session", ChoiceKind::AllowAlways)];
        let whole = "Always allow: Allow every edit for the rest of this session";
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
    fn a_works_changes_say_how_many_files_and_where() {
        let changes = |files, projects: &[&str]| Changes {
            turn: 1,
            files,
            projects: projects.iter().map(|name| (*name).to_owned()).collect(),
        };
        assert_eq!(files_in(&changes(1, &["storefront"])), "1 file · storefront");
        // Beside the names of the Work's projects, only what the names do not say.
        assert_eq!(files_of(&changes(1, &["storefront"]), 1), "1 file");
        assert_eq!(files_of(&changes(5, &["storefront", "storefront-web", "storefront-ios"]), 3), "5 files");
        assert_eq!(files_of(&changes(2, &["storefront-web"]), 3), "2 files in storefront-web");
        assert_eq!(files_of(&changes(4, &["storefront", "storefront-web"]), 3), "4 files in 2 projects");
        assert_eq!(files_in(&changes(5, &["storefront", "storefront-web", "storefront-ios"])), "5 files · 3 projects");
    }

    #[test]
    fn a_work_with_no_project_says_so() {
        assert_eq!(projects_line(&[]), "No folder");
        assert_eq!(projects_line(&["storefront".into(), "storefront-web".into()]), "storefront · storefront-web");
    }
}
