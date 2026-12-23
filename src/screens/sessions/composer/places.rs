use super::*;
use crate::i18n::{tr, tr_args, tr_args_string, tr_string};

fn normalize_checkout_path(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() && !path.is_empty() { "/" } else { trimmed }
}

pub(super) fn same_checkout_path(a: &str, b: &str) -> bool {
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
        let path = if project.managed {
            tr_args("app.composer_places.managed_copy_on_name", &[("name", &host.computer_name())])
        } else {
            host.written(&project.path)
        };
        let place = SessionPlace { key: project.id.0.into(), name: project.name.into(), path, chosen, locked };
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

pub(super) fn session_folders_picker(
    desk: Desk,
    listed: Signal<bool>,
    trigger: Option<nsh_base::ButtonElement>,
) -> AnyElement {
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

pub(super) fn runs(desk: Desk) -> impl IntoElement {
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

pub(super) fn where_to_work(desk: Desk, gh: github::Open) -> impl IntoElement {
    let build_computers = move |by_recent: bool| {
        let current = desk.current();
        let active_chosen = if current.open_session().is_none() && !current.chose_none() {
            current.chosen_projects()
        } else {
            Vec::new()
        };
        let active_cloud = if current.open_session().is_none() { current.chosen_cloud_repo() } else { None };
        let computer = |host: Host| {
            let chosen = host == current;
            let place = |(project, ticked): (icebow_proto::Project, bool)| Place {
                key: project.id.0.into(),
                name: project.name.into(),
                path: if project.managed {
                    tr_args("app.composer_places.managed_copy_on_name", &[("name", &host.computer_name())])
                } else {
                    host.written(&project.path)
                },
                repository: project.repository,
                chosen: chosen && ticked,
            };
            let raw_places: Vec<(icebow_proto::Project, bool)> = if by_recent {
                host.recent_projects().into_iter().map(|(project, ticked, _)| (project, ticked)).collect()
            } else {
                host.projects()
            };
            let match_note = if active_chosen.is_empty() && active_cloud.is_none() {
                None
            } else {
                let target: Vec<icebow_proto::Project> =
                    raw_places.iter().map(|(project, _)| project.clone()).collect();
                crate::desk::matching_target_note(
                    &active_chosen,
                    active_cloud.as_ref(),
                    &target,
                    host.supports_managed_repos(),
                    |forge_host| host.has_forge_host(forge_host),
                )
            };
            let places = raw_places.into_iter().map(place).collect();
            Computer {
                key: host.key(),
                name: host.computer_name(),
                here: host.looks_connected(),
                says: link_note(desk, &host.shown_link(), host.offline_settled()),
                match_note,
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
        cloud: Some(crate::ui::CloudReposPicker {
            state: std::rc::Rc::new(move || {
                let host = desk.current();
                let cache = host.forge_repos_state();
                let status = if !host.connected() {
                    if !cache.repos.is_empty() && host.supports_managed_repos() && host.has_any_forge_connected() {
                        crate::ui::CloudReposStatus::Ready
                    } else {
                        crate::ui::CloudReposStatus::Offline
                    }
                } else if !host.supports_managed_repos() {
                    crate::ui::CloudReposStatus::Unsupported
                } else if !host.has_any_forge_connected() {
                    crate::ui::CloudReposStatus::NoCodeHost
                } else {
                    crate::ui::CloudReposStatus::Ready
                };
                if status != crate::ui::CloudReposStatus::Ready {
                    return crate::ui::CloudReposView { status, ..crate::ui::CloudReposView::default() };
                }
                let local_keys: std::collections::HashSet<String> =
                    host.projects_added().iter().filter_map(icebow_proto::Project::canonical_repo_key).collect();
                let chosen_local_keys: std::collections::HashSet<String> =
                    host.chosen_projects().iter().filter_map(icebow_proto::Project::canonical_repo_key).collect();
                let chosen_cloud = host.chosen_cloud_repo();
                let picked_key = chosen_cloud.as_ref().map(|r| crate::host::canonical_remote_key(&r.host, &r.repo));
                let chosen_name =
                    chosen_cloud.as_ref().map(|r| SharedString::from(crate::host::remote_short_name(&r.repo)));
                let hosts = host.connected_forge_hosts();
                let repos = cache
                    .repos
                    .into_iter()
                    .map(|repo| {
                        let key = crate::host::canonical_remote_key(&repo.host, &repo.full_name);
                        let local = local_keys.contains(&key);
                        let name = crate::host::remote_short_name(&repo.full_name);
                        let owner = repo.full_name.rsplit_once('/').map(|(prefix, _)| prefix).unwrap_or("");
                        let subtitle = if owner.is_empty() {
                            repo.host.clone()
                        } else {
                            format!("{owner} \u{00b7} {}", repo.host)
                        };
                        let chosen = if local {
                            chosen_local_keys.contains(&key)
                        } else {
                            picked_key.as_deref() == Some(key.as_str())
                        };
                        crate::ui::CloudRepo {
                            key: key.into(),
                            kind: repo.kind,
                            host: repo.host.into(),
                            full_name: repo.full_name.into(),
                            name: name.into(),
                            subtitle: subtitle.into(),
                            description: repo.description.into(),
                            local,
                            chosen,
                        }
                    })
                    .collect();
                crate::ui::CloudReposView {
                    status,
                    hosts,
                    repos,
                    chosen_name,
                    loading: cache.loading,
                    searching_remote: cache.searching_remote,
                    error: cache.error,
                }
            }),
            on_open: std::rc::Rc::new(move |refresh: bool| {
                desk.current().look_forge_repos(refresh);
            }),
            on_search_remote: std::rc::Rc::new(move |query: String| {
                desk.current().search_forge_repos_remote(query);
            }),
            on_pick: std::rc::Rc::new(move |picked: &crate::ui::CloudRepo| {
                let host = desk.current();
                desk.start_in_cloud_repo(
                    &host,
                    icebow_proto::ForgeRemote {
                        kind: picked.kind,
                        host: picked.host.to_string(),
                        repo: picked.full_name.to_string(),
                    },
                );
            }),
            on_connect: Some(std::rc::Rc::new(move || {
                gh.settings().open_connectors();
            })),
        }),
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
                        tr_args("app.composer_places.auto_name", &[("name", &routed.computer_name())])
                    } else {
                        tr("common.auto")
                    };
                    let says = if routed.connected() {
                        tr("app.composer_places.best_health_load_quota")
                    } else {
                        tr("app.composer_places.waiting_for_an_online_computer")
                    };
                    list.insert(
                        0,
                        Computer {
                            key: AUTO_MACHINE_KEY.into(),
                            name,
                            here: routed.connected(),
                            says,
                            match_note: None,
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

pub(super) const CHIP_GAP: f32 = 4.0;

/// Where the next session's work goes, beside its folders: the branch chip and its menu, or, with a
/// host from before the choice, the tick of a worktree.
pub(super) fn branching(desk: Desk) -> impl IntoElement {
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

pub(super) fn branch_menu(desk: Desk) -> AnyElement {
    let host = move || desk.current();
    let known = move || host().branches();
    let current = move || {
        let checked_out = known().and_then(|known| known.current);
        checked_out.or_else(|| host().chosen_branch().map(|branch| branch.to_string())).unwrap_or_default()
    };
    let trunk =
        move || known().and_then(|known| known.trunk).unwrap_or_else(|| tr_string("app.composer_places.the_trunk"));
    let choice = move |key: String, title: String, about: String, enabled: bool| {
        let chosen = branching_of(&key).as_ref() == Some(&host().branching());
        BranchChoice { key: key.into(), title: title.into(), about: about.into(), chosen, enabled }
    };
    let ways = move || {
        let apart = || tr_string("app.composer_places.in_a_folder_of_its_own");
        let here_about = if known().is_some_and(|known| known.dirty) {
            tr_string("app.composer_places.in_the_folder_itself_uncommitted_changes")
        } else {
            tr_string("app.composer_places.in_the_folder_itself")
        };
        let mut ways = vec![
            choice(
                FROM_TRUNK.to_owned(),
                tr_args_string("app.composer_places.a_new_branch_from_name", &[("name", &trunk())]),
                apart(),
                true,
            ),
            choice(
                HERE.to_owned(),
                tr_args_string("app.composer_places.here_on_name", &[("name", &current())]),
                here_about,
                true,
            ),
        ];
        if known().is_some_and(|known| known.own_work) {
            ways.push(choice(
                FROM_CURRENT.to_owned(),
                tr_args_string("app.composer_places.a_new_branch_from_name", &[("name", &current())]),
                apart(),
                true,
            ));
        }
        ways
    };
    let others = move || {
        let Some(known) = known().filter(|_| host().can_carry_on()) else { return Vec::new() };
        let taken = |branch: &str| {
            let here = known.local.iter().find(|local| local.name == branch);
            here.and_then(|local| local.checked_out.as_deref()).map(|folder| host().written(folder))
        };
        let in_folder =
            |folder: SharedString| tr_args_string("app.composer_places.checked_out_in_folder", &[("folder", &folder)]);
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
                (tr_args_string("app.composer_places.fork_pr_number", &[("number", &pull.number)]), true)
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
            choice(
                format!("{BRANCH}{}", branch.name),
                branch.name.clone(),
                tr_string("app.composer_places.on_the_remote"),
                true,
            )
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
            Branching::New { from: base } => {
                tr_args_string("app.composer_places.new_from_name", &[("name", &from(base))])
            }
            Branching::Existing { branch } => {
                tr_args_string("app.composer_places.carry_on_branch", &[("branch", &branch)])
            }
            Branching::PullRequest { number, .. } => format!("PR #{number}"),
        })
    };
    let spoken = move || {
        SharedString::from(match host().branching() {
            Branching::Here => {
                tr_args_string("app.composer_places.branch_name_in_the_folder_itself", &[("name", &current())])
            }
            Branching::New { from: base } => {
                tr_args_string("app.composer_places.branch_a_new_one_from_name_in_a_folder_o", &[("name", &from(base))])
            }
            Branching::Existing { branch } => {
                tr_args_string("app.composer_places.branch_carry_on_branch_in_a_folder_of_it", &[("branch", &branch)])
            }
            Branching::PullRequest { number, .. } => {
                tr_args_string("app.composer_places.pull_request_number_in_a_folder_of_its_o", &[("number", &number)])
            }
        })
    };
    BranchMenu { ways, others, on_take: take, on_open: move || host().look_branches() }.build(says, spoken)
}
