//! Session composer bar: voice dictation, the `Line` input, attachments, `@`/`/` offer menus,
//! project/branch/agent/model pickers, editing banner, role routing, context meter/nudge, and
//! pinned todos dock.

use std::rc::Rc;

use icebow_proto::{
    AgentCommand, ArtifactFile, Base, Branching, BrowseSort, Call, HandedFile, OptionKind, ProjectId, SessionId,
    SessionState, SidecarAccess, SidecarContextMode, active_option_name,
};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::super::{github, settings, tray};
use super::{
    chrome::{WhereListed, link_note, other_computer},
    feed::Known,
    inbox::when_line,
};
use crate::{
    desk::{self, AttachKind, Desk, Offered, ProviderOffer},
    host::Host,
    keybindings::NavZone,
    timeline::{self, is_picture, is_video, naming},
    ui::{
        AUTO_MACHINE_KEY, Adding, AgentMenu, Along, BranchChoice, BranchMenu, Choosable, Choosing, Computer,
        ContextMeter, ContextNudgeBar, ContextSnapshot, FolderBrowser, Given, Icon, Ink, Line, LineField, Listing,
        MachinePicker, NavFocusable, Offer, PhoneComposerMenu, Pick, PickedRemoteFile, Place, RemoteFilePicker,
        SessionContextPicker, SessionPlace, Shown, SidecarOptionChoice, SidecarRouteBar, Size as ButtonSize, Stop,
        Taker, Type, Variant, WherePicker, add_menu, along_row, branch_mark, button, compact, context_nudge_reason,
        file_size, fingers, icon_of, ink, label, offer_list, place_mark, quota_subtitle, quoted, session_place_chip,
        small_icon_button, this_device_label, todos_card, where_chip, where_chip_group, worktree_check,
    },
    voice,
};

fn normalize_checkout_path(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() && !path.is_empty() { "/" } else { trimmed }
}

fn same_checkout_path(a: &str, b: &str) -> bool {
    let (a, b) = (normalize_checkout_path(a), normalize_checkout_path(b));
    if a == b {
        return true;
    }
    let windows = a.as_bytes().get(1) == Some(&b':') || b.as_bytes().get(1) == Some(&b':');
    windows && a.eq_ignore_ascii_case(b)
}

fn session_places_for(
    host: Host,
    session: &icebow_proto::SessionSummary,
    recent: Vec<(icebow_proto::Project, bool, u64)>,
) -> Vec<SessionPlace> {
    let has_paths = !session.project_paths.is_empty();
    let has_locked = !session.locked_project_paths.is_empty();
    let mut locked_items = Vec::new();
    let mut active_items = Vec::new();
    let mut other_items = Vec::new();
    for (project, _, _) in recent {
        let chosen = if has_paths {
            session.project_paths.iter().any(|p| same_checkout_path(p, &project.path))
        } else {
            session.projects.iter().any(|name| name == &project.name)
        };
        let locked = if has_locked {
            session.locked_project_paths.iter().any(|p| same_checkout_path(p, &project.path))
        } else if !has_paths {
            session.projects.first().is_some_and(|name| name == &project.name)
        } else {
            false
        };
        let place = SessionPlace {
            key: project.id.0.into(),
            name: project.name.into(),
            path: host.written(&project.path),
            chosen,
            locked,
        };
        if locked {
            locked_items.push(place);
        } else if chosen {
            active_items.push(place);
        } else {
            other_items.push(place);
        }
    }
    locked_items.extend(active_items);
    locked_items.extend(other_items);
    locked_items
}

fn session_folders_picker(desk: Desk, listed: Signal<bool>, trigger: Option<nsh_base::ButtonElement>) -> AnyElement {
    let places = move || {
        let host = desk.current();
        let Some(session) = host.open_session() else { return Vec::new() };
        session_places_for(host, &session, host.recent_projects())
    };
    let working = move || {
        let host = desk.current();
        host.open_session().is_some_and(|session| {
            matches!(session.state, SessionState::Running | SessionState::Waiting) || host.is_sending_to(&session.id)
        })
    };
    let picker = SessionContextPicker {
        places,
        working,
        browsed: move || desk.own() != Some(desk.current()),
        on_toggle: move |place: &SharedString, include: bool| {
            let host = desk.current();
            if let Some(session) = host.open_session() {
                host.set_session_project(&session.id, &ProjectId(place.to_string()), include);
            }
        },
        on_add: move || desk.current().add_project(),
        browser: FolderBrowser {
            listing: move || desk.current().listing().map(Listing::from),
            on_open: move |path: Option<SharedString>| desk.current().browse(path.map(|path| path.to_string())),
            on_take: move |path: SharedString| desk.current().add_folder(path.to_string()),
        },
        listed,
    };
    match trigger {
        Some(button) => picker.build(button),
        None => picker.build_sheet(),
    }
}

fn runs(desk: Desk) -> impl IntoElement {
    let listed = signal(false);
    let archived = computed(move || desk.current().open_session().is_some_and(|session| session.archived));
    let names = move || {
        let projects = desk.current().open_session().map(|session| session.projects).unwrap_or_default();
        projects.into_iter().map(SharedString::from).collect::<Vec<_>>()
    };
    let branch = move || desk.current().open_branch();
    let chip = dynamic(move || {
        let is_archived = archived.get();
        untracked(|| {
            if is_archived {
                place_mark(move || other_computer(desk, desk.current()), names, branch).into_element()
            } else {
                let trigger =
                    session_place_chip(move || other_computer(desk, desk.current()), names, move || listed.get());
                view()
                    .flex_row()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .items_center()
                    .gap_1()
                    .child(session_folders_picker(desk, listed, Some(trigger)))
                    .child(branch_mark(branch))
                    .into_element()
            }
        })
    });
    view().flex_row().flex_wrap().flex_shrink(1.0).min_w(px(0.0)).items_center().gap_1p5().child(chip)
}

fn where_to_work(desk: Desk) -> impl IntoElement {
    let build_computers = move |by_recent: bool| {
        let current = desk.current();
        let computer = |host: Host| {
            let chosen = host == current;
            let place = |(project, ticked): (icebow_proto::Project, bool)| Place {
                key: project.id.0.into(),
                name: project.name.into(),
                path: host.written(&project.path),
                repository: project.repository,
                chosen: chosen && ticked,
            };
            let places = if by_recent {
                host.recent_projects().into_iter().map(|(project, ticked, _)| place((project, ticked))).collect()
            } else {
                host.projects().into_iter().map(place).collect()
            };
            Computer {
                key: host.key(),
                name: host.computer_name(),
                here: host.connected(),
                says: link_note(desk, &host.link(), host.offline_settled()).into(),
                chosen,
                browsed: desk.own() != Some(host),
                places,
            }
        };
        let reached = desk.hosts().into_iter().filter(|host| host.has_host() || *host == current);
        reached.map(computer).collect::<Vec<_>>()
    };
    let computers = move || build_computers(true);
    let machines = move || build_computers(false);
    let host_of = move |key: &SharedString| desk.hosts().into_iter().find(|host| host.key() == *key);
    let project = |place: &SharedString| ProjectId(place.to_string());
    let picker = WherePicker {
        computers,
        listed: use_context::<WhereListed>().map_or_else(|| signal(false), WhereListed::signal),
        on_choose: move |computer: &SharedString| {
            if let Some(host) = host_of(computer) {
                desk.work_on(&host);
            }
        },
        on_pick: move |computer: &SharedString, place: &SharedString| {
            if let Some(host) = host_of(computer) {
                let id = project(place);
                desk.start_in(&host, &id);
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
        on_chat: move || desk.chat_auto(),
        on_add: move || desk.current().add_project(),
        browser: FolderBrowser {
            listing: move || desk.current().listing().map(Listing::from),
            on_open: move |path: Option<SharedString>| desk.current().browse(path.map(|path| path.to_string())),
            on_take: move |path: SharedString| desk.current().add_folder(path.to_string()),
        },
    };
    let several_machines = computed(move || {
        let current = desk.current();
        desk.hosts().into_iter().filter(|host| host.has_host() || *host == current).count() > 1
    });
    let machine = when(
        move || several_machines.get(),
        move || {
            let picker_machines = move || {
                let mut list = machines();
                let current = desk.current();
                let show_auto =
                    current.open_session().is_none() && current.chose_none() && desk.remote_attachment_host().is_none();
                if show_auto {
                    let auto_active = desk.is_auto_routing();
                    if auto_active {
                        for item in &mut list {
                            item.chosen = false;
                        }
                    }
                    let requested = current.next_agent().or_else(|| desk.synced_default_agent());
                    let routed = desk.routed_host_for(requested.as_deref()).unwrap_or(current);
                    let name = if routed.connected() {
                        SharedString::from(format!("Auto \u{00b7} {}", routed.computer_name()))
                    } else {
                        SharedString::from("Auto")
                    };
                    let says = if routed.connected() {
                        SharedString::from("Best health, load & quota")
                    } else {
                        SharedString::from("Waiting for an online computer")
                    };
                    list.insert(
                        0,
                        Computer {
                            key: AUTO_MACHINE_KEY.into(),
                            name,
                            here: routed.connected(),
                            says,
                            chosen: auto_active,
                            browsed: false,
                            places: Vec::new(),
                        },
                    );
                }
                list
            };
            MachinePicker {
                computers: picker_machines,
                on_choose: move |computer: &SharedString| {
                    if computer.as_str() == AUTO_MACHINE_KEY {
                        desk.chat_auto();
                    } else if let Some(host) = host_of(computer) {
                        desk.pin_machine(&host);
                    }
                },
            }
            .build()
        },
    );
    let chip = where_chip(
        move || (!several_machines.get()).then(|| other_computer(desk, desk.current())).flatten(),
        move || desk.current().chosen_names(),
        move || (!desk.current().chooses_branches()).then(|| desk.current().chosen_branch()).flatten(),
    );
    let folder_chip =
        where_chip_group(picker.build(chip), move || !desk.current().chose_none(), move || desk.chat_auto());
    view().flex_row().flex_shrink(1.0).min_w(px(0.0)).items_center().gap(px(CHIP_GAP)).child(machine).child(folder_chip)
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
        Some((host, id)) => untracked(|| tray::running(host, gh, id, !fingers())).into_element(),
        None => view().into_element(),
    });
    let meter = context_meter(desk);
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
        .overflow_hidden()
        .items_center()
        .gap(px(CHIP_GAP))
        .child(chosen)
        .child(view().flex_1())
        .child(meter)
        .child(made)
}

/// Compact single-row workspace & branch chips shown above the phone capsule only while composing
/// a new session; disappears (`0pt`) once in an open session.
fn phone_new_session_scope(desk: Desk) -> impl IntoElement {
    let composing = computed(move || desk.current().open_session().is_none());
    when(
        move || composing.get(),
        move || {
            view()
                .flex_1()
                .flex_row()
                .min_w(px(0.0))
                .overflow_hidden()
                .items_center()
                .gap(px(CHIP_GAP))
                .child(where_to_work(desk))
                .child(branching(desk))
        },
    )
}

/// Active PR, dev-server, or background-task chips tucked above the phone capsule only when
/// present so open sessions without running tray items keep zero extra chrome.
fn phone_running(desk: Desk, gh: github::Open) -> impl IntoElement {
    let open = computed(move || desk.current().open_session().map(|session| (desk.current(), session.id)));
    dynamic(move || match open.get() {
        Some((host, id)) => untracked(|| {
            view().flex_row().flex_wrap().items_center().gap(px(CHIP_GAP)).child(tray::running(host, gh, id, true))
        })
        .into_element(),
        None => view().into_element(),
    })
}

fn context_snapshot(desk: Desk) -> Option<ContextSnapshot> {
    let host = desk.current();
    let session = host.open_session()?;
    let usage = session.context_usage?;
    let working = matches!(session.state, SessionState::Running | SessionState::Waiting);
    Some(ContextSnapshot {
        used: usage.used,
        size: usage.size,
        cost_micro: usage.cost_micro,
        currency: usage.currency.map(SharedString::from),
        compactions: host.compactions_of(&session.id),
        working,
    })
}

fn context_meter(desk: Desk) -> impl IntoElement {
    let has_usage = computed(move || desk.current().open_session().and_then(|s| s.context_usage).is_some());
    when(
        move || has_usage.get(),
        move || {
            let snapshot = move || {
                context_snapshot(desk).unwrap_or(ContextSnapshot {
                    used: 0,
                    size: 0,
                    cost_micro: None,
                    currency: None,
                    compactions: 0,
                    working: false,
                })
            };
            ContextMeter {
                snapshot,
                on_compact: move |instructions, mode| {
                    let host = desk.current();
                    if let Some(session) = host.open_session() {
                        host.command(Call::Compact { session: session.id, instructions, mode });
                    }
                },
            }
            .build()
        },
    )
}

fn ways_to_add(host: Host) -> Vec<Adding> {
    let computer = host.elsewhere().then(|| host.computer_name());
    let local = this_device_label();
    ways_on(is_desktop(), host.elsewhere(), computer, local)
}

pub(super) fn ways_on(
    desktop: bool,
    elsewhere: bool,
    computer: Option<SharedString>,
    local_label: &'static str,
) -> Vec<Adding> {
    match (desktop, elsewhere) {
        (false, true) => {
            vec![Adding::Photos, Adding::DeviceFiles(local_label), Adding::Computer(computer.unwrap_or_default())]
        }
        (false, false) => vec![Adding::Photos, Adding::Files],
        (true, false) => vec![Adding::Files, Adding::Folder],
        (true, true) => vec![Adding::Computer(computer.unwrap_or_default()), Adding::DeviceFiles(local_label)],
    }
}

fn add(desk: Desk, way: Adding, remote_files_open: Signal<bool>) {
    match way {
        Adding::Photos => desk.choose_attachment(AttachKind::Photos),
        Adding::Computer(_) => {
            desk.current().browse_files(None, false, BrowseSort::Recent);
            remote_files_open.set(true);
        }
        Adding::DeviceFiles(_) | Adding::Files => desk.choose_attachment(AttachKind::Files),
        Adding::Folder => desk.choose_attachment(AttachKind::Folder),
    }
}

fn along(thing: desk::Along) -> Along {
    let (key, name) = (thing.key().into(), thing.name());
    match thing.0 {
        crate::drafts::DraftAttachment::Local(file) => {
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
        crate::drafts::DraftAttachment::Remote(remote) => {
            if remote.is_dir {
                return Along::remote_folder(key, name, &remote.host_name);
            }
            let shown = if is_video(&name) { Shown::Video } else { Shown::File };
            Along::remote_file(key, name, remote.bytes, &remote.host_name, shown)
        }
    }
}

fn editing(desk: Desk) -> impl IntoElement {
    let editing = desk.drafts().editing();
    when(
        move || editing.with(Option::is_some),
        move || {
            let keep = small_icon_button(Icon::Close, || "Keep what you said".into())
                .on_press(move || {
                    desk.drafts().cancel_edit();
                })
                .nav_focus_scoped(NavZone::Session, 1, 70, false, move || {
                    desk.drafts().cancel_edit();
                    true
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

/// What a session offer says under its id: its title first, so a narrow phone row truncates the
/// computer and age before the title, then the computer when there are several, then when it ran.
pub(super) fn session_offer_under(title: &str, computer: Option<&str>, when: &str) -> SharedString {
    let parts = [title.trim(), computer.unwrap_or_default().trim(), when.trim()];
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" \u{00b7} ").into()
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
        Offered::Provider(offer) => match &offer.preset_model {
            Some((val, _)) => format!("provider {}:{}", offer.agent.id, val),
            None => format!("provider {}", offer.agent.id),
        },
        Offered::SourceTrigger(src) => format!("srctrig {}", src.prefix),
        Offered::SourceItem(item) => format!("srcitem {}:{}", item.prefix, item.id),
        Offered::Session(listed) => format!("{} {}", listed.host.place().home().display(), listed.session.id.0),
        Offered::File(file) => format!("file {}", file.path),
    };
    let offers = move || {
        let several = desk.several();
        let now = desk.current().now_ms();
        let offer = |offered: Offered| {
            let key = known(&offered).into();
            match offered {
                Offered::Provider(p) => {
                    let mut parts: Vec<String> = vec![p.agent.name.clone()];
                    if let Some((_, ref matched_model)) = p.preset_model {
                        parts.push(matched_model.clone());
                    } else {
                        if p.only_provider {
                            parts.push("Fresh sidecar".to_owned());
                        } else if p.is_main {
                            parts.push("Main".to_owned());
                        }
                        if let Some(model_name) = p
                            .agent
                            .options
                            .iter()
                            .find(|o| o.kind() == Some(OptionKind::Model))
                            .map(|o| active_option_name(o, &[]))
                            .filter(|name| !name.is_empty())
                        {
                            parts.push(model_name);
                        }
                    }
                    if let Some(ref quota) = p.agent.quota {
                        let note = quota_subtitle(quota, now);
                        if !note.is_empty() {
                            parts.push(note);
                        }
                    }
                    Offer {
                        key,
                        glyph: Icon::of_agent(&p.agent.name),
                        title: format!("@{}", p.handle).into(),
                        under: parts.join(" \u{00b7} ").into(),
                    }
                }
                Offered::SourceTrigger(src) => {
                    let hint = if src.placeholder.is_empty() {
                        src.label
                    } else {
                        format!("{} \u{00b7} {}", src.label, src.placeholder)
                    };
                    Offer { key, glyph: Icon::Plugin, title: format!("@{}:", src.prefix).into(), under: hint.into() }
                }
                Offered::SourceItem(item) => {
                    let under = if item.subtitle.is_empty() {
                        item.title
                    } else {
                        format!("{} \u{00b7} {}", item.title, item.subtitle)
                    };
                    Offer {
                        key,
                        glyph: Icon::Plugin,
                        title: format!("@{}:{}", item.prefix, item.id).into(),
                        under: under.into(),
                    }
                }
                Offered::Session(listed) => {
                    let when = when_line(&listed.session, listed.host.now_ms());
                    let computer = several.then(|| listed.host.computer_name());
                    let under = session_offer_under(&listed.session.title, computer.as_deref(), &when);
                    Offer { key, glyph: Icon::At, title: listed.session.id.0.into(), under }
                }
                Offered::File(file) => {
                    let glyph = Icon::of_file(&file.name);
                    Offer { key, glyph, title: file.name.into(), under: file.under.into() }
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
    let last_artifact_load = stored(None::<(std::path::PathBuf, SessionId)>);
    let last_artifact_query = stored(None::<String>);
    effect(move || {
        let query = desk.drafts().draft().with(|draft| desk::artifact_asked(draft).map(str::to_owned));
        if last_artifact_query.replace(query.clone()) != query {
            desk.reset_offered();
        }
        let active = query.and_then(|_| {
            let host = desk.current();
            let session = host.open_session()?;
            Some((host, session.id))
        });
        let key = active.as_ref().map(|(h, id)| (h.place().home().clone(), id.clone()));
        let prev = last_artifact_load.replace(key);
        if let Some((host, id)) = active
            && prev != Some((host.place().home().clone(), id.clone()))
        {
            untracked(|| host.load_artifacts(&id));
        }
    });
    let artifacts = move || {
        let offer = |artifact: ArtifactFile| {
            let kind = match artifact.source.as_str() {
                "handed" => "Handed",
                _ => "Artifact",
            };
            let under = if artifact.bytes > 0 {
                format!("{kind} \u{00b7} {}", file_size(artifact.bytes))
            } else {
                kind.to_owned()
            };
            Offer {
                key: artifact.path.into(),
                glyph: Icon::of_file(&artifact.name),
                title: artifact.name.into(),
                under: under.into(),
            }
        };
        desk.artifact_offers().into_iter().map(offer).collect::<Vec<_>>()
    };
    let pick_artifact = move |path: &SharedString| desk.open_offered_artifact(path);
    let (at, by) = (move || desk.offered(), move |step: isize| desk.step_offered(step));
    view()
        .gap_1p5()
        .child(offer_list("Use", commands, Choosing { at, by, field }, using))
        .child(offer_list("Artifacts", artifacts, Choosing { at, by, field }, pick_artifact))
        .child(offer_list("Point at", offers, Choosing { at, by, field }, pick))
        .child(along_row(all, move |key: &SharedString| desk.take_off(key), look))
}

fn model_picks(options: &[icebow_proto::AgentOption]) -> (SharedString, Vec<Pick>) {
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

fn agent_takers(desk: Desk) -> Vec<Taker> {
    let host = desk.current();
    let now = host.now_ms();
    // A session that is not working can go on with another agent, told what came before.
    if let Some(open) = host.open_session() {
        if matches!(open.state, SessionState::Running | SessionState::Waiting) {
            return Vec::new();
        }
        let taker = |agent: icebow_proto::AgentOffer| {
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
        return host.agents().into_iter().map(taker).collect();
    }
    let usual = host.settings().and_then(|settings| settings.taking);
    let next = host.next_agent();
    let synced_default = desk.synced_default_agent();
    let is_chosen = |agent: &icebow_proto::AgentOffer| -> bool {
        if let Some(next_id) = next.as_ref() {
            return *next_id == agent.id;
        }
        if let Some(default_id) = synced_default.as_ref()
            && desk.is_auto_routing()
        {
            return *default_id == agent.id;
        }
        usual.as_deref() == Some(agent.name.as_str())
    };
    if desk.is_auto_routing() {
        let current_home = host.place().home().clone();
        return desk
            .fleet_agents()
            .into_iter()
            .map(|entry| {
                let agent = entry.offer;
                let chosen = is_chosen(&agent);
                let base_quota = agent.quota.as_ref().map(|q| quota_subtitle(q, now)).unwrap_or_default();
                let quota_note = if entry.best_home != current_home {
                    if base_quota.is_empty() {
                        entry.best_name
                    } else {
                        SharedString::from(format!("{} \u{00b7} {base_quota}", entry.best_name))
                    }
                } else {
                    base_quota.into()
                };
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
            })
            .collect();
    }
    let taker = |agent: icebow_proto::AgentOffer| {
        let chosen = is_chosen(&agent);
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
    host.agents().into_iter().map(taker).collect()
}

fn take_agent(desk: Desk, key: &SharedString) {
    let mut host = desk.current();
    if host.open_session().is_some() {
        return host.switch_agent(key);
    }
    if untracked(|| desk.is_auto_routing())
        && let Some(target) = untracked(|| desk.routed_host_for(Some(key.as_str())))
        && target != host
    {
        desk.chat_on(&target);
        host = target;
    }
    let usual = host.settings().and_then(|settings| settings.taking);
    let usual = host.agents().into_iter().find(|agent| Some(&agent.name) == usual.as_ref()).map(|agent| agent.id);
    host.choose_agent(Some(key.to_string()).filter(|key| Some(key) != usual.as_ref()));
}

fn agent_options(desk: Desk) -> Vec<Choosable> {
    let host = desk.current();
    let preferred = host.preferred();
    let option = |option: icebow_proto::AgentOption| {
        let named = |value: &str| option.choices.iter().find(|choice| choice.value == value).map(|c| c.name.clone());
        let own = preferred.iter().find(|chosen| chosen.id == option.id).map(|chosen| chosen.value.clone());
        let usual = Some(option.chosen.clone()).filter(|usual| !usual.is_empty());
        let chosen = own.clone().or(usual).unwrap_or_else(|| option.current.clone());
        let choices = option
            .choices
            .iter()
            .map(|c| Pick { key: c.value.clone().into(), name: c.name.clone().into(), about: c.about.clone().into() })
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
    host.agent_options().into_iter().map(option).collect()
}

fn agent_menu_title(desk: Desk) -> SharedString {
    SharedString::from(if desk.current().open_session().is_some() {
        "For this session"
    } else {
        "For the next session"
    })
}

fn phone_folders_subtitle(desk: Desk) -> Option<SharedString> {
    let session = desk.current().open_session()?;
    if session.archived {
        return None;
    }
    let summary = match session.projects.as_slice() {
        [] => "No folder".to_owned(),
        [only] => only.clone(),
        [first, rest @ ..] => format!("{first} +{}", rest.len()),
    };
    Some(summary.into())
}

fn phone_menu(desk: Desk, remote_files_open: Signal<bool>) -> impl IntoElement {
    let host = move || desk.current();
    let folders_open = signal(false);
    let menu = PhoneComposerMenu {
        ways: move || ways_to_add(host()),
        on_add: move |way| add(desk, way, remote_files_open),
        takers: move || agent_takers(desk),
        on_take: move |key: &SharedString| take_agent(desk, key),
        title: move || agent_menu_title(desk),
        options: move || agent_options(desk),
        on_open: move || host().look_settings(),
        on_choose: move |option: &SharedString, value: &SharedString| host().prefer(option, value),
        folders: move || phone_folders_subtitle(desk),
        on_open_folders: move || folders_open.set(true),
        context: move || context_snapshot(desk),
        on_compact: move |instructions, mode| {
            let host = desk.current();
            if let Some(session) = host.open_session() {
                host.command(Call::Compact { session: session.id, instructions, mode });
            }
        },
    }
    .build();
    let sheet = session_folders_picker(desk, folders_open, None);
    view().flex_shrink_0().child(menu).child(sheet)
}

fn agent(desk: Desk) -> impl IntoElement {
    let host = move || desk.current();
    let prefs = desk.prefs();
    let takers = move || agent_takers(desk);
    let take = move |key: &SharedString| take_agent(desk, key);
    let all = move || agent_options(desk);
    let title = move || agent_menu_title(desk);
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
        _ if planned => "Describe how to revise the plan\u{2026}",
        (true, ..) => "Ask about this\u{2026}",
        (false, true, true) if short => "Say what to do next\u{2026}",
        (false, true, true) => "Add instructions while the agent works\u{2026}",
        (false, true, false) if short => "Say more\u{2026}",
        (false, true, false) => "Say more. Type @ to mention or / for commands",
        (false, false, _) if short => "Say what you want\u{2026}",
        (false, false, _) => "Say what you want. Type @ to mention or / for commands",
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
    let shown = computed(move || listed.get().then(|| open().map(|session| session.id)));
    view().gap_1p5().pointer_events(PointerEvents::BoxNone).child(dynamic(move || {
        shown.get().map(|_| {
            untracked(|| view().gap_1p5().pointer_events(PointerEvents::BoxNone).child(todos_card(todos, true, true)))
        })
    }))
}

fn take_offered(desk: Desk, field: LineField, offered: &Offered) {
    let inserted = match offered {
        Offered::Provider(offer) => {
            if let Some((model_val, _)) = &offer.preset_model {
                let val = model_val.clone();
                desk.update_sidecar_draft(&offer.agent.id, |d| d.model = Some(val));
            }
            field.insert_role(&offer.handle)
        }
        Offered::SourceTrigger(src) => field.insert_source_prefix(&src.prefix),
        Offered::SourceItem(item) => field.insert_source(&item.prefix, &item.id),
        Offered::Session(listed) => {
            let on = untracked(|| desk.session_on(listed));
            field.insert_session(&listed.session.id.0, on.as_deref())
        }
        Offered::File(file) => field.insert_file(&file.name, &file.path),
    };
    if !inserted {
        desk.take(offered);
    }
}

/// Leading `@provider` currently typed in the draft (used to display the minimal sidecar route bar).
fn leading_provider_in_draft(desk: Desk) -> Option<ProviderOffer> {
    // Gathering the providers copies every agent and its options: only a draft that starts with
    // `@` can name one, so the rest of what is typed skips it.
    if !desk.drafts().draft().with(|draft| draft.trim_start().starts_with('@')) {
        return None;
    }
    let draft = desk.drafts().draft().get();
    let providers = desk.providers();
    let mut tokens: Vec<&str> = Vec::new();
    for p in &providers {
        tokens.push(p.handle.as_str());
        for alias in &p.aliases {
            if !tokens.contains(&alias.as_str()) {
                tokens.push(alias.as_str());
            }
        }
    }
    let matched = naming::leading_role(&draft, &tokens)?.0.to_owned();
    Desk::match_provider(&matched, &providers).cloned()
}

fn sidecar_option_choices(
    options: &[icebow_proto::AgentOption],
    kind: OptionKind,
    selected: Option<&str>,
) -> Vec<SidecarOptionChoice> {
    let Some(opt) = options.iter().find(|o| o.kind() == Some(kind) && !o.choices.is_empty()) else {
        return Vec::new();
    };
    let default_name = active_option_name(opt, &[]);
    let mut out = Vec::with_capacity(opt.choices.len() + 1);
    out.push(SidecarOptionChoice {
        key: SharedString::default(),
        name: SharedString::from("Default"),
        about: SharedString::from(default_name),
        chosen: selected.is_none(),
    });
    for c in &opt.choices {
        let is_chosen = selected.is_some_and(|s| s == c.value || s.eq_ignore_ascii_case(&c.name));
        out.push(SidecarOptionChoice {
            key: SharedString::from(c.value.clone()),
            name: SharedString::from(c.name.clone()),
            about: SharedString::from(c.about.clone()),
            chosen: is_chosen,
        });
    }
    out
}

/// Quiet minimal 2-chip inline routing bar shown above the Line when the draft begins with
/// `@provider` (`Model` w/ Effort popover + `Read-only` w/ Context popover).
fn sidecar_route_pill(desk: Desk) -> impl IntoElement {
    let active = computed(move || leading_provider_in_draft(desk));
    when(
        move || active.with(Option::is_some),
        move || {
            let handle =
                move || active.with(|p| p.as_ref().map(|p| SharedString::from(p.handle.clone())).unwrap_or_default());
            let agent_name = move || {
                active.with(|p| p.as_ref().map(|p| SharedString::from(p.agent.name.clone())).unwrap_or_default())
            };
            let agent_id = move || active.with(|p| p.as_ref().map(|p| p.agent.id.clone()).unwrap_or_default());
            let draft_cfg = computed(move || desk.sidecar_draft_for(&agent_id()));
            let models = computed(move || {
                let selected = draft_cfg.with(|d| d.model.clone());
                active.with(|p| {
                    p.as_ref()
                        .map(|p| sidecar_option_choices(&p.agent.options, OptionKind::Model, selected.as_deref()))
                        .unwrap_or_default()
                })
            });
            let efforts = computed(move || {
                let selected = draft_cfg.with(|d| d.effort.clone());
                active.with(|p| {
                    p.as_ref()
                        .map(|p| sidecar_option_choices(&p.agent.options, OptionKind::Effort, selected.as_deref()))
                        .unwrap_or_default()
                })
            });
            let model_label = move || {
                let (sel_model, sel_effort) = draft_cfg.with(|d| (d.model.clone(), d.effort.clone()));
                active.with(|p| {
                    let Some(p) = p.as_ref() else { return SharedString::from("Default") };
                    let model_name = match sel_model.as_deref() {
                        Some(m) => OptionKind::Model.display_name(&p.agent.options, Some(m)),
                        None => p
                            .agent
                            .options
                            .iter()
                            .find(|o| o.kind() == Some(OptionKind::Model))
                            .map(|o| active_option_name(o, &[]))
                            .filter(|name| !name.is_empty())
                            .unwrap_or_else(|| "Default".to_owned()),
                    };
                    let effort_name = match sel_effort.as_deref() {
                        Some(e) => OptionKind::Effort.display_name(&p.agent.options, Some(e)),
                        None => p
                            .agent
                            .options
                            .iter()
                            .find(|o| o.kind() == Some(OptionKind::Effort))
                            .map(|o| active_option_name(o, &[]))
                            .unwrap_or_default(),
                    };
                    if effort_name.is_empty() {
                        SharedString::from(model_name)
                    } else {
                        SharedString::from(format!("{model_name} \u{00b7} {effort_name}"))
                    }
                })
            };
            let access = move || draft_cfg.with(|d| d.access);
            let context_mode = move || draft_cfg.with(|d| d.context_mode);

            SidecarRouteBar {
                handle,
                agent_name,
                model_label,
                models: move || models.get(),
                efforts: move || efforts.get(),
                access,
                context_mode,
                on_pick_model: move |val: Option<&str>| {
                    let id = untracked(agent_id);
                    if !id.is_empty() {
                        let next = val.map(str::to_owned);
                        desk.update_sidecar_draft(&id, |d| d.model = next);
                    }
                },
                on_pick_effort: move |val: Option<&str>| {
                    let id = untracked(agent_id);
                    if !id.is_empty() {
                        let next = val.map(str::to_owned);
                        desk.update_sidecar_draft(&id, |d| d.effort = next);
                    }
                },
                on_pick_access: move |next: SidecarAccess| {
                    let id = untracked(agent_id);
                    if !id.is_empty() {
                        desk.update_sidecar_draft(&id, |d| d.access = next);
                    }
                },
                on_pick_context: move |next: SidecarContextMode| {
                    let id = untracked(agent_id);
                    if !id.is_empty() {
                        desk.update_sidecar_draft(&id, |d| d.context_mode = next);
                    }
                },
            }
            .build()
        },
    )
}

/// Dismissible inline offer bar above the Line when a resting session has high context
/// utilization (>= 80%) or warning-level idle utilization (>= 70% and >= 100k tokens, idle >= 5 min).
fn context_nudge_pill(desk: Desk) -> impl IntoElement {
    let dismissed: Signal<Option<(SessionId, u64)>> = signal(None);
    let now = signal(nsh_core::time::unix_ms());
    spawn(async move {
        loop {
            timer(std::time::Duration::from_secs(60)).await;
            now.set(nsh_core::time::unix_ms());
        }
    });
    let nudge = computed(move || {
        let now_ms = now.get() as u64;
        let session = desk.current().open_session()?;
        let resting = matches!(session.state, SessionState::Done | SessionState::Stopped);
        let usage = session.context_usage?;
        let key = (session.id.clone(), usage.updated_ms);
        if dismissed.with(|d| d.as_ref() == Some(&key)) {
            return None;
        }
        let idle_ms = now_ms.saturating_sub(session.updated_ms);
        let reason = context_nudge_reason(usage.used, usage.size, resting, idle_ms)?;
        Some((session.id, usage.updated_ms, reason, usage.percent()))
    });
    when(
        move || nudge.with(Option::is_some),
        move || {
            let reason = move || nudge.with(|n| n.as_ref().map(|(_, _, r, _)| r.clone()).unwrap_or_default());
            let percent = move || nudge.with(|n| n.as_ref().and_then(|(_, _, _, p)| *p));
            ContextNudgeBar {
                reason,
                percent,
                on_compact: move || {
                    if let Some((session, updated_ms, _, _)) = nudge.get_untracked() {
                        dismissed.set(Some((session.clone(), updated_ms)));
                        desk.current().command(Call::Compact {
                            session,
                            instructions: None,
                            mode: icebow_proto::CompactMode::Auto,
                        });
                    }
                },
                on_dismiss: move || {
                    if let Some((session, updated_ms, _, _)) = nudge.get_untracked() {
                        dismissed.set(Some((session, updated_ms)));
                    }
                },
            }
            .build()
        },
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RemoteDraftKind {
    Dictated,
    Predicted,
}

pub(super) fn bar(
    desk: Desk,
    field: LineField,
    gh: github::Open,
    composing: Signal<bool>,
    composer_blocked: impl Fn() -> bool + Copy + 'static,
    phone: bool,
    phone_dock: Option<impl IntoElement>,
) -> View {
    let host = move || desk.current();
    let going = move || {
        let host = host();
        host.open_session().is_some_and(|session| {
            matches!(session.state, SessionState::Running | SessionState::Waiting) || host.is_sending_to(&session.id)
        })
    };
    let voice_owner = Owner::current();
    let listening = signal(false);
    let starting = signal(false);
    let finishing = signal(false);
    let voice_level = signal(0.0_f32);
    let remote_holding = signal(false);
    let remote_hands_free = signal(false);
    let remote_source: Signal<Option<&'static str>> = signal(None);
    let remote_draft_ready: Signal<Option<RemoteDraftKind>> = signal(None);
    let auto_send_seq = signal(0_u64);
    let auto_send_pending = signal(false);
    let voice_run_id = stored(0_u64);
    let kb = desk.keybindings();

    let cancel_voice_all = move || {
        remote_holding.set(false);
        remote_hands_free.set(false);
        remote_source.set(None);
        auto_send_pending.set(false);
        auto_send_seq.update(|s| *s = s.wrapping_add(1));
        if listening.get_untracked() || starting.get_untracked() || finishing.get_untracked() {
            listening.set(false);
            starting.set(false);
            finishing.set(false);
            voice_level.set(0.0);
            kb.stop_external_mic_pcm();
            voice::stop();
        }
    };

    // Clear "draft ready" pill once the draft is sent, cleared, or when switching sessions.
    effect(move || {
        let empty = desk.drafts().draft().with(|t| t.trim().is_empty());
        if empty {
            if remote_draft_ready.get_untracked().is_some() {
                remote_draft_ready.set(None);
            }
            if auto_send_pending.get_untracked() {
                auto_send_pending.set(false);
                auto_send_seq.update(|s| *s = s.wrapping_add(1));
            }
        }
    });
    let active_session = computed(move || host().shown_session().map(|s| (host(), s.id)));
    let last_session = stored(untracked(|| active_session.get()));
    effect(move || {
        let cur = active_session.get();
        let changed = last_session.with(|prev| {
            if *prev != cur {
                *prev = cur;
                true
            } else {
                false
            }
        });
        if changed {
            if remote_draft_ready.get_untracked().is_some() {
                remote_draft_ready.set(None);
            }
            if auto_send_pending.get_untracked() {
                auto_send_pending.set(false);
                auto_send_seq.update(|s| *s = s.wrapping_add(1));
            }
        }
    });

    // Keep IME composition status synchronized with Drafts so incoming remote draft updates
    // never interrupt active composition, and flush any dirty draft immediately on blur.
    effect(move || {
        desk.drafts().set_composing(field.is_composing());
    });
    let was_focused = stored(false);
    effect(move || {
        let focused = field.is_focused();
        let blurred = was_focused.with(|prev| {
            let was = *prev;
            *prev = focused;
            was && !focused
        });
        if blurred {
            untracked(|| desk.flush_current_draft());
        }
    });

    cleanup(move || {
        cancel_voice_all();
        desk.drafts().set_composing(false);
        desk.flush_current_draft();
    });

    // Helper that consumes a `voice::Event` stream into the Line draft and handles post-dictation
    // Confirm-with-OK vs Auto-Send behavior for remote walkie-talkie sessions.
    let drive_voice = move |mut events: tokio::sync::mpsc::UnboundedReceiver<voice::Event>,
                            prefix: String,
                            from_remote: bool,
                            run_id: u64| {
        starting.set(true);
        finishing.set(false);
        voice_level.set(0.0);
        let draft = desk.drafts().draft();
        voice_owner.run(|| {
            drop(spawn(async move {
                let mut got_final = false;
                while let Some(event) = events.recv().await {
                    if voice_run_id.with(|cur| *cur != run_id) {
                        return;
                    }
                    match event {
                        voice::Event::Started => {
                            starting.set(false);
                            finishing.set(false);
                            listening.set(true);
                        }
                        voice::Event::Level(level) => {
                            if listening.get_untracked() && !finishing.get_untracked() {
                                voice_level.set(level);
                            }
                        }
                        voice::Event::Partial(spoken) => {
                            if listening.get_untracked() && !spoken.trim().is_empty() {
                                draft.set(voice::merge_dictation(&prefix, &spoken));
                            }
                        }
                        voice::Event::Final(spoken) => {
                            let merged = if spoken.trim().is_empty() {
                                draft.get_untracked()
                            } else {
                                let merged = voice::merge_dictation(&prefix, &spoken);
                                draft.set(merged.clone());
                                merged
                            };
                            listening.set(false);
                            starting.set(false);
                            finishing.set(false);
                            remote_hands_free.set(false);
                            voice_level.set(0.0);
                            remote_source.set(None);
                            got_final = true;
                            if from_remote && !merged.trim().is_empty() {
                                if kb.external_mic_auto_send() {
                                    let next_seq = auto_send_seq.get_untracked().wrapping_add(1);
                                    auto_send_seq.set(next_seq);
                                    auto_send_pending.set(true);
                                    voice_owner.run(|| {
                                        drop(spawn(async move {
                                            timer(std::time::Duration::from_millis(1200)).await;
                                            if auto_send_seq.get_untracked() != next_seq
                                                || !auto_send_pending.get_untracked()
                                            {
                                                return;
                                            }
                                            auto_send_pending.set(false);
                                            let to_send = desk.drafts().draft().get_untracked().trim().to_owned();
                                            if !to_send.is_empty() && untracked(|| host().can_send()) {
                                                desk.drafts().draft().set(String::new());
                                                desk.send(to_send);
                                            }
                                        }));
                                    });
                                } else {
                                    remote_draft_ready.set(Some(RemoteDraftKind::Dictated));
                                }
                            }
                            break;
                        }
                        voice::Event::Stopped => {
                            listening.set(false);
                            starting.set(false);
                            finishing.set(false);
                            remote_hands_free.set(false);
                            voice_level.set(0.0);
                            remote_source.set(None);
                            break;
                        }
                        voice::Event::Error(why) => {
                            listening.set(false);
                            starting.set(false);
                            finishing.set(false);
                            remote_hands_free.set(false);
                            voice_level.set(0.0);
                            remote_source.set(None);
                            host().say(why);
                            break;
                        }
                    }
                }
                if voice_run_id.with(|cur| *cur == run_id) {
                    listening.set(false);
                    starting.set(false);
                    finishing.set(false);
                    remote_hands_free.set(false);
                    voice_level.set(0.0);
                    remote_source.set(None);
                    if from_remote
                        && !got_final
                        && !draft.get_untracked().trim().is_empty()
                        && !kb.external_mic_auto_send()
                    {
                        remote_draft_ready.set(Some(RemoteDraftKind::Dictated));
                    }
                }
            }));
        });
    };

    if is_desktop() && voice::available() {
        let start_remote_voice = move |hands_free: bool| {
            auto_send_pending.set(false);
            auto_send_seq.update(|s| *s = s.wrapping_add(1));
            remote_draft_ready.set(None);
            remote_holding.set(!hands_free);
            remote_hands_free.set(hands_free);

            let prefix = desk.drafts().draft().get_untracked();
            let run_id = voice_run_id.with(|id| {
                *id = id.wrapping_add(1);
                *id
            });

            if let Some((mut ble_rx, mic_label)) = kb.start_external_mic_pcm() {
                let (fwd_tx, fwd_rx) = tokio::sync::mpsc::unbounded_channel();
                let got_audio = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let got_audio_pump = std::sync::Arc::clone(&got_audio);
                voice_owner.run(|| {
                    drop(spawn(async move {
                        while let Some(chunk) = ble_rx.recv().await {
                            got_audio_pump.store(true, std::sync::atomic::Ordering::Relaxed);
                            if fwd_tx.send(chunk).is_err() {
                                break;
                            }
                        }
                    }));
                });

                match voice::start_pcm_stream(16_000.0, fwd_rx) {
                    Ok(events) => {
                        remote_source.set(Some(mic_label));
                        drive_voice(events, prefix.clone(), true, run_id);
                        voice_owner.run(|| {
                            drop(spawn(async move {
                                timer(std::time::Duration::from_millis(450)).await;
                                if got_audio.load(std::sync::atomic::Ordering::Relaxed)
                                    || (!remote_holding.get_untracked() && !remote_hands_free.get_untracked())
                                    || voice_run_id.with(|cur| *cur != run_id)
                                {
                                    return;
                                }
                                kb.stop_external_mic_pcm();
                                voice::stop();
                                let fallback_id = voice_run_id.with(|id| {
                                    *id = id.wrapping_add(1);
                                    *id
                                });
                                if let Ok(mac_events) = voice::start() {
                                    remote_source.set(Some("Mac mic"));
                                    drive_voice(mac_events, prefix, true, fallback_id);
                                }
                            }));
                        });
                        return;
                    }
                    Err(_) => {
                        kb.stop_external_mic_pcm();
                    }
                }
            }

            match voice::start() {
                Ok(events) => {
                    remote_source.set(Some("Mac mic"));
                    drive_voice(events, prefix, true, run_id);
                }
                Err(why) => {
                    remote_holding.set(false);
                    remote_hands_free.set(false);
                    host().say(why);
                }
            }
        };

        let on_mic_press = move || {
            if remote_hands_free.get_untracked() {
                remote_hands_free.set(false);
                kb.stop_external_mic_pcm();
                voice::finish();
                return;
            }
            if remote_holding.get_untracked() {
                return;
            }
            start_remote_voice(false);
        };

        let on_mic_release = move || {
            if !remote_holding.get_untracked() {
                return;
            }
            remote_holding.set(false);
            kb.stop_external_mic_pcm();
            voice::finish();
        };

        let on_mic_double_tap = move || {
            if remote_hands_free.get_untracked() {
                remote_hands_free.set(false);
                kb.stop_external_mic_pcm();
                voice::finish();
                return;
            }
            cancel_voice_all();
            start_remote_voice(true);
        };

        effect(move || {
            if lifecycle() != nsh_core::platform::Lifecycle::Active && remote_hands_free.get_untracked() {
                cancel_voice_all();
            }
        });

        kb.set_external_mic_handlers(on_mic_press, on_mic_release, on_mic_double_tap);
    }

    let remote_voice_pill = move || {
        when(
            move || remote_source.get().is_some() || auto_send_pending.get() || remote_draft_ready.get().is_some(),
            move || {
                let status_text = move || -> SharedString {
                    if let Some(src) = remote_source.get() {
                        if remote_hands_free.get() {
                            SharedString::from(format!("Listening ({src}) \u{00b7} Tap Mic to finish"))
                        } else {
                            SharedString::from(format!("Listening ({src}) \u{00b7} Release Mic to finish"))
                        }
                    } else if auto_send_pending.get() {
                        SharedString::from("Sending dictated prompt\u{2026}")
                    } else if remote_draft_ready.get() == Some(RemoteDraftKind::Predicted) {
                        SharedString::from("Suggested \u{00b7} Tap OK to send")
                    } else {
                        SharedString::from("Dictated \u{00b7} Tap OK to send")
                    }
                };
                let is_live = move || remote_source.get().is_some() || auto_send_pending.get();
                let pill_icon = move || {
                    if !is_live() && remote_draft_ready.get() == Some(RemoteDraftKind::Predicted) {
                        Icon::Remote
                    } else {
                        Icon::Talk
                    }
                };
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .rounded_full()
                    .border_1()
                    .border_color(move || if is_live() { ink(Ink::Live).opacity(0.45) } else { theme().border })
                    .bg(move || if is_live() { ink(Ink::LiveWash) } else { theme().card })
                    .test_id("remote-voice-pill")
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .child(
                                view()
                                    .text_color(
                                        move || {
                                            if is_live() { ink(Ink::Live) } else { theme().muted_foreground }
                                        },
                                    )
                                    .child(icon_of(pill_icon, 12.0)),
                            )
                            .child(
                                label(status_text, Type::Meta)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(|| theme().foreground),
                            ),
                    )
                    .child(when(
                        move || auto_send_pending.get() || remote_draft_ready.get().is_some(),
                        move || {
                            let cancel_voice = move || {
                                auto_send_pending.set(false);
                                auto_send_seq.update(|s| *s = s.wrapping_add(1));
                                remote_draft_ready.set(None);
                                desk.drafts().draft().set(String::new());
                            };
                            button(Variant::Ghost, ButtonSize::Xs, move || {
                                SharedString::from(if auto_send_pending.get() { "Cancel" } else { "Discard" })
                            })
                            .on_press(cancel_voice)
                            .nav_focus_scoped(NavZone::Session, 1, 80, false, move || {
                                cancel_voice();
                                true
                            })
                        },
                    ))
            },
        )
    };

    let welcoming =
        move || host().shown_session().is_none() && !composing.get() && settings::welcome_step(desk).is_some();
    let show_line =
        move || host().has_host() && !welcoming() && (!phone || host().shown_session().is_some() || composing.get());
    let line = when(show_line, move || {
        let talk_rc: Option<Rc<dyn Fn()>> = voice::available().then(|| {
            Rc::new(move || {
                if listening.get_untracked() {
                    if finishing.get_untracked() {
                        cancel_voice_all();
                    } else {
                        finishing.set(true);
                        voice_level.set(0.0);
                        kb.stop_external_mic_pcm();
                        voice::finish();
                    }
                    return;
                }
                if starting.get_untracked() || finishing.get_untracked() {
                    cancel_voice_all();
                    return;
                }
                let prefix = desk.drafts().draft().get_untracked();
                let run_id = voice_run_id.with(|id| {
                    *id = id.wrapping_add(1);
                    *id
                });
                match voice::start() {
                    Ok(events) => drive_voice(events, prefix, false, run_id),
                    Err(why) => host().say(why),
                }
            }) as Rc<dyn Fn()>
        });
        if let Some(talk_action) = talk_rc.clone() {
            desk.keybindings().register_action(crate::keybindings::ActionId::ComposerTalk, move || {
                talk_action();
                true
            });
        }
        // Tap Right (or custom binding) accepts the current ghost prompt prediction into the draft.
        desk.keybindings().register_action(crate::keybindings::ActionId::ComposerAcceptPrediction, move || {
            if untracked(composer_blocked) || untracked(|| field.is_composing()) {
                return false;
            }
            field.sync();
            if !desk.drafts().draft().with_untracked(|t| t.is_empty()) {
                return false;
            }
            let Some(predicted) = untracked(|| host().prediction()) else {
                return false;
            };
            auto_send_pending.set(false);
            auto_send_seq.update(|s| *s = s.wrapping_add(1));
            desk.drafts().draft().set(predicted.to_string());
            let from_remote = untracked(|| kb.has_active_input_plugin());
            if from_remote {
                remote_draft_ready.set(Some(RemoteDraftKind::Predicted));
            } else {
                field.focus();
            }
            true
        });
        // Double-tap Right accepts and immediately sends the current ghost prompt prediction.
        desk.keybindings().register_action(crate::keybindings::ActionId::ComposerSendPrediction, move || {
            if untracked(composer_blocked) || untracked(|| field.is_composing()) || !untracked(|| host().can_send()) {
                return false;
            }
            field.sync();
            if !desk.drafts().draft().with_untracked(|t| t.is_empty()) {
                return false;
            }
            let Some(predicted) = untracked(|| host().prediction()) else {
                return false;
            };
            let text = predicted.trim().to_owned();
            if text.is_empty() {
                return false;
            }
            remote_draft_ready.set(None);
            cancel_voice_all();
            desk.send(text);
            true
        });
        let send_current_draft = move || -> bool {
            if untracked(composer_blocked) || untracked(|| field.is_composing()) {
                return false;
            }
            field.sync();
            let text = desk.drafts().draft().get_untracked().trim().to_owned();
            let has_extra = untracked(|| {
                desk.drafts().has_attached()
                    || desk.drafts().quotes().with_untracked(|quotes| {
                        quotes.iter().any(|q| !q.reply.trim().is_empty() || q.quoted_sidecar().is_some())
                    })
            });
            if (text.is_empty() && !has_extra) || !untracked(|| host().can_send()) {
                return false;
            }
            batch(|| {
                remote_draft_ready.set(None);
                cancel_voice_all();
                desk.drafts().draft().set(String::new());
                desk.send(text);
            });
            true
        };
        let dismiss_remote_composer = move || -> bool {
            if untracked(composer_blocked) {
                return false;
            }
            if remote_hands_free.get_untracked() {
                cancel_voice_all();
                return true;
            }
            if auto_send_pending.get_untracked() {
                auto_send_pending.set(false);
                auto_send_seq.update(|s| *s = s.wrapping_add(1));
                return true;
            }
            if remote_draft_ready.get_untracked().is_some() {
                remote_draft_ready.set(None);
                desk.drafts().draft().set(String::new());
                return true;
            }
            false
        };
        effect(move || {
            let active = kb.nav().mode() == crate::keybindings::NavMode::Session
                && !composer_blocked()
                && (remote_draft_ready.get().is_some() || auto_send_pending.get());
            kb.set_composer_confirm_active(active);
        });
        cleanup(move || {
            kb.set_composer_confirm_active(false);
        });
        kb.nav().register_nav(
            crate::keybindings::NavPriority::Composer,
            move || {
                kb.nav().mode() == crate::keybindings::NavMode::Session
                    && !composer_blocked()
                    && (remote_draft_ready.get().is_some()
                        || auto_send_pending.get()
                        || remote_hands_free.get()
                        || field.is_focused())
            },
            crate::keybindings::NavHandlers {
                ok: Some(Rc::new(move || {
                    if remote_draft_ready.get_untracked().is_some()
                        || auto_send_pending.get_untracked()
                        || (untracked(|| field.is_focused()) && !listening.get_untracked() && !starting.get_untracked())
                    {
                        send_current_draft()
                    } else {
                        false
                    }
                })),
                back: Some(Rc::new(dismiss_remote_composer)),
                ..crate::keybindings::NavHandlers::default()
            },
        );
        kb.register_action(crate::keybindings::ActionId::ComposerSend, send_current_draft);
        // Back (<) cancels hands-free dictation, pending auto-send, or a freshly dictated/accepted draft.
        kb.register_action(crate::keybindings::ActionId::NavDismiss, dismiss_remote_composer);
        let on_talk: Option<Box<dyn Fn()>> = talk_rc.map(|rc| Box::new(move || rc()) as Box<dyn Fn()>);
        let built = Line {
            draft: desk.drafts().draft(),
            quotes: desk.drafts().quotes(),
            predicts: move || host().prediction(),
            asks: move || {
                let host = host();
                let open = host.shown_session();
                let planned =
                    open.as_ref().and_then(|open| open.request.as_ref()).is_some_and(|asks| asks.plan.is_some());
                let working = open.as_ref().is_some_and(|session| {
                    matches!(session.state, SessionState::Running | SessionState::Waiting)
                        || host.is_sending_to(&session.id)
                });
                placeholder(desk.drafts().quotes().with(|quotes| !quotes.is_empty()), open.is_some(), working, planned)
            },
            field,
            ready: move || host().can_send(),
            on_send: move |text: String| {
                remote_draft_ready.set(None);
                cancel_voice_all();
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
                    .child(remote_voice_pill())
                    .child(context_nudge_pill(desk))
                    .child(sidecar_route_pill(desk))
                    .child(editing(desk))
                    .child(phone.then(|| phone_running(desk, gh)))
                    .child(goes_along(desk, field))
                    .into_element(),
            ),
            has_files: Some(Box::new(move || desk.drafts().has_attached())),
            on_files: Some(Box::new(move |given: Given| {
                desk.drafts().attach(given.found);
                desk.paste(given.made, given.too_large);
            })),
            on_choose_files: Some(Box::new(move || desk.choose_attachment(AttachKind::Files))),
            takes_return: Some(Box::new(move || desk.take_offered(|offered| take_offered(desk, field, offered)))),
            naming: Some(Rc::new(Known::for_composer(desk))),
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
        };
        let remote_files_open = signal(false);
        let remote_file_picker = RemoteFilePicker {
            host_name: move || host().computer_name(),
            connected: move || host().connected(),
            listing: move || host().file_listing(),
            on_browse: move |path, show_hidden, sort| host().browse_files(path, show_hidden, sort),
            on_attach: move |picked: Vec<PickedRemoteFile>| {
                let target = host();
                let host_home = target.place().home().clone();
                let host_name = target.computer_name();
                let items = picked
                    .into_iter()
                    .map(|item| crate::drafts::RemoteAttachment {
                        host: host_home.clone(),
                        host_name: host_name.clone(),
                        path: item.path,
                        name: item.name,
                        is_dir: item.is_dir,
                        bytes: item.bytes,
                    })
                    .collect();
                desk.attach_remote(items);
            },
            open: remote_files_open,
        }
        .build();
        let composer_el = if phone {
            built.build_capsule(Some(phone_menu(desk, remote_files_open)), Some(phone_new_session_scope(desk)))
        } else {
            built.build(
                Some(add_menu(move || ways_to_add(host()), move |way| add(desk, way, remote_files_open))),
                Some(agent(desk)),
                Some(scope(desk, gh)),
            )
        };
        view().child(composer_el).child(remote_file_picker).into_element()
    });
    view()
        .gap(px(if phone { 6.0 } else { 8.0 }))
        .pointer_events(PointerEvents::BoxNone)
        .child(when(move || host().open_session().is_some(), move || dock(desk)))
        .child(line)
        .child(phone_dock)
}
