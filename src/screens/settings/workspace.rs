//! Settings pages for host-scoped workspace configuration (Instructions, Permissions, Projects)
//! and shared helpers used across settings views.

use std::time::Duration;

use icebow_proto::{Call, ForgeKind, ManagedProjectStatus, Permissions, Project, ProjectId};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{
    guide::{Guiding, guide},
    sync,
};
use crate::{
    desk::Desk,
    host::Host,
    ui::{
        Allowance, FolderBrowser, Icon, Kept, Listing, NavFocusable, Pick, Projects, Size, Type, Variant, allowances,
        button, file_size, forge_tile, group_of, habits, kept_words, label, note, row_button, scope_pick, setting,
        spaced, toggle, workings,
    },
};

/// The switch for what GitHub adds to Icebow, here for one computer and in Connectors for all.
pub(super) const GITHUB_SHOWN: &str = "Show pull requests, issues, and checks";

pub(crate) type Open = Signal<Option<&'static str>>;

pub(super) fn called(host: Host) -> SharedString {
    if host.elsewhere() { host.host_name().unwrap_or_else(|| "your host".into()) } else { "this computer".into() }
}

/// A part about each computer's host: a pick among the computers with one, when there are
/// several, over what `part` shows of the one picked.
pub(super) fn per_computer(
    desk: Desk,
    open: Open,
    part: impl Fn(Host, Open) -> AnyElement + Copy + 'static,
) -> impl IntoElement {
    let shown = signal(untracked(|| desk.current()));
    let computers = move || {
        let at = shown.get();
        desk.hosts().into_iter().filter(|host| host.has_host() || *host == at).collect::<Vec<_>>()
    };
    let all = move || {
        let computer =
            |host: Host| Pick { key: host.key(), name: host.computer_name(), about: SharedString::default() };
        computers().into_iter().map(computer).collect()
    };
    let choose = move |key: &SharedString| {
        if let Some(host) = computers().into_iter().find(|host| host.key() == *key) {
            shown.set(host);
        }
    };
    let which = when(
        move || computers().len() > 1,
        move || scope_pick("Computer", Icon::Computer, all, move || shown.get().key(), choose),
    );
    view().child(which).child(dynamic(move || {
        let host = shown.get();
        untracked(|| part(host, open))
    }))
}

pub(super) fn offline_sync_note(desk: Desk) -> impl IntoElement {
    when(
        move || !sync::offline_computers(desk).is_empty(),
        move || {
            let text = move || {
                let names = sync::offline_computers(desk);
                let joined = match names.as_slice() {
                    [] => return SharedString::default(),
                    [one] => format!("Changes will sync to {one} when it reconnects."),
                    [a, b] => format!("Changes will sync to {a} and {b} when they reconnect."),
                    many => {
                        let list = many.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
                        format!("Changes will sync to {list} when they reconnect.")
                    }
                };
                SharedString::from(joined)
            };
            label(text, Type::Micro).text_color(|| theme().muted_foreground)
        },
    )
}

/// Settings → Instructions: unified across paired computers, with the pieces the person may turn
/// off or reword from any device; their own words, synced everywhere and followed by each
/// computer's AGENTS.md; and how Icebow works, which stays in Icebow's words.
pub(super) fn instructions(desk: Desk, _open: Open) -> impl IntoElement {
    sync::look_all_settings(desk);
    let pieces = move || sync::synced_instructions(desk);
    let kind =
        move |changeable: bool| move || pieces().into_iter().filter(|piece| piece.changeable == changeable).collect();
    let own = move || SharedString::from(sync::synced_own_words(desk));
    let keep = move |id: &str, words: String| sync::set_synced_instruction_words(desk, id, words);
    let switch = move |id: &str, off: bool| sync::set_synced_instruction_off(desk, id, off);
    let delete = move |id: &str| sync::set_synced_instruction_deleted(desk, id, true);
    let restore = move |id: &str| sync::set_synced_instruction_deleted(desk, id, false);
    let says = move || {
        let words: usize = pieces()
            .iter()
            .filter(|piece| !piece.off && !piece.deleted)
            .map(|piece| piece.yours.as_ref().unwrap_or(&piece.icebows).split_whitespace().count())
            .sum();
        SharedString::from(format!(
            "Added to each agent\u{2019}s own instructions when a session starts, up to {words} words. Synced across \
             your paired computers."
        ))
    };
    let unheard = move || {
        let host = desk.current();
        SharedString::from(match host.settings() {
            None => format!("Asking {} what it tells its agents\u{2026}", called(host)),
            Some(_) => {
                format!("Icebow on {} is too old to say what it tells its agents. Update it there.", called(host))
            }
        })
    };
    let heard = move || !pieces().is_empty();
    let file = move || {
        if desk.several() {
            return SharedString::from(
                "Added after the instructions above, then AGENTS.md in each computer\u{2019}s Icebow folder if there is one.",
            );
        }
        let home = desk.current().settings().map(|settings| settings.home).unwrap_or_default();
        let sep = if home.contains('\\') { '\\' } else { '/' };
        let file =
            if home.is_empty() { "AGENTS.md in the Icebow folder".to_owned() } else { format!("{home}{sep}AGENTS.md") };
        SharedString::from(format!("Added after the instructions above, then {file} if there is one."))
    };
    let all = move || {
        let own_words = kept_words(
            "Your own words".into(),
            own,
            SharedString::default,
            "Anything every agent here should know, such as \u{201c}Answer in French.\u{201d}",
            move |words| sync::set_synced_own_words(desk, words),
        );
        view()
            .child(group_of("What agents are told", habits(kind(true), keep, switch, delete, restore)))
            .child(group_of("Your own words", spaced(view().gap_2().child(note(file)).child(own_words))))
            .child(group_of("How Icebow works", workings(kind(false))))
    };
    view()
        .child(view().mb_6().gap_2().child(note(says)).child(offline_sync_note(desk)))
        .child(when(move || !heard(), move || note(unheard)))
        .child(when(heard, all))
}

const LOOK_AGAIN: Duration = Duration::from_secs(2);

pub(super) fn allowances_of(stand: &Permissions, changes: bool) -> Vec<Allowance> {
    let row = |permission: &icebow_proto::Permission| {
        // With steps the guide says how, and the row only offers to start it.
        let guided = !permission.steps.is_empty();
        let plain = !permission.title.is_empty();
        Allowance {
            key: permission.id.clone().into(),
            name: if plain { &permission.title } else { &permission.name }.clone().into(),
            about: permission.about.clone().into(),
            known_as: if plain {
                format!("macOS calls this \u{201c}{}\u{201d}", permission.name).into()
            } else {
                SharedString::default()
            },
            allowed: permission.allowed,
            how: if guided { SharedString::default() } else { permission.how.clone().into() },
            act: if changes && permission.askable && permission.allowed != Some(true) {
                if guided { "Set up\u{2026}".into() } else { "Allow\u{2026}".into() }
            } else {
                SharedString::default()
            },
        }
    };
    stand.needed.iter().map(row).collect()
}

pub(super) fn standing(stand: Option<&Permissions>, called: &str) -> String {
    match stand {
        None => format!("Asking {called} what its system allows\u{2026}"),
        Some(stand) if stand.needed.is_empty() => format!("Nothing to allow on {called}."),
        Some(stand) if stand.program.is_empty() => format!("These apply to every agent on {called}."),
        Some(Permissions { program, .. }) => {
            format!("These apply to every agent on {called}. macOS lists them all as \u{201c}{program}\u{201d}.")
        }
    }
}

pub(super) fn permissions(host: Host) -> impl IntoElement {
    let changes = !host.elsewhere();
    host.ask(Call::Permissions {});
    set_interval(LOOK_AGAIN, move || {
        host.ask(Call::Permissions {});
    });
    let says = move || SharedString::from(standing(host.permissions().as_ref(), &called(host)));
    let all = move || host.permissions().map(|stand| allowances_of(&stand, changes)).unwrap_or_default();
    let elsewhere =
        move || !changes && host.permissions().is_some_and(|stand| stand.needed.iter().any(|one| one.askable));
    let whose = SharedString::from(format!("These are allowed on the screen of {}.", called(host)));
    let guiding = Guiding::new();
    let guided = move || host.permissions().is_some_and(|stand| stand.needed.iter().any(|one| !one.steps.is_empty()));
    view().child(guide(host, guiding)).child(group_of(
        "What agents may do",
        spaced(
            view()
                .gap_2()
                .child(note(says))
                .child(allowances("Permissions", all, move |key: &SharedString| guiding.start(host, key)))
                .child(when(guided, || {
                    note("You can turn any of these off later in System Settings \u{203a} Privacy & Security.")
                }))
                .child(when(elsewhere, move || note(whose.clone()))),
        ),
    ))
}

pub(super) fn projects(desk: Desk, open: Open) -> impl IntoElement {
    per_computer(desk, open, |host, _| projects_on(host).into_element())
}

fn managed_loss_summary(status: &ManagedProjectStatus) -> String {
    let mut parts = Vec::new();
    if status.worktrees > 0 {
        parts.push(if status.worktrees == 1 {
            "1 worktree".to_owned()
        } else {
            format!("{} worktrees", status.worktrees)
        });
    }
    if status.dirty_worktrees > 0 {
        parts.push("uncommitted edits".to_owned());
    }
    if status.unpushed_commits > 0 {
        parts.push(if status.unpushed_commits == 1 {
            "1 unpushed commit".to_owned()
        } else {
            format!("{} unpushed commits", status.unpushed_commits)
        });
    }
    if status.stashes > 0 {
        parts.push(if status.stashes == 1 { "1 stash".to_owned() } else { format!("{} stashes", status.stashes) });
    }
    match parts.len() {
        0 => String::new(),
        1 => format!("{} will be deleted.", parts[0]),
        2 => format!("{} and {} will be deleted.", parts[0], parts[1]),
        _ => {
            let last = parts.pop().unwrap_or_default();
            format!("{}, and {last} will be deleted.", parts.join(", "))
        }
    }
}

fn managed_repo_row(host: Host, project: ReadSignal<Project>) -> impl IntoElement {
    let id = project.with_untracked(|p| p.id.clone());
    let name = move || SharedString::from(project.with(|p| p.name.clone()));
    let kind = project.with_untracked(|p| p.forge.unwrap_or(ForgeKind::Unknown));
    let confirming = signal(false);
    let id_for_status = id.clone();
    let id_for_look = id.clone();
    let id_for_remove = id.clone();
    let id_for_err = id.clone();

    // Load disk size / worktree status once when mounted on a connected host.
    effect(move || {
        if host.connected() && host.supports_managed_repos() {
            host.look_managed_project_status(&id_for_look);
        }
    });

    let detail = move || {
        let p = project.get();
        let slug = match (&p.forge_host, &p.forge_repo) {
            (Some(h), Some(r)) if !h.is_empty() && !r.is_empty() => format!("{h}/{r}"),
            (_, Some(r)) if !r.is_empty() => r.clone(),
            _ => p.path.clone(),
        };
        if let Some(status) = host.managed_project_status(&id_for_status)
            && status.bytes > 0
        {
            SharedString::from(format!("{slug} \u{00b7} {}", file_size(status.bytes)))
        } else {
            SharedString::from(slug)
        }
    };

    let start_confirm = {
        let id_check = id.clone();
        move || {
            host.look_managed_project_status(&id_check);
            confirming.set(true);
        }
    };

    let trail = dynamic(move || {
        if !confirming.get() {
            let start_nav = start_confirm.clone();
            return row_button("Remove\u{2026}", true)
                .disabled(move || !host.connected())
                .accessibility_label(move || Some(SharedString::from(format!("Remove managed copy of {}", name()))))
                .on_press(start_confirm.clone())
                .nav_focus_in_scope_when(
                    2,
                    100,
                    false,
                    move || host.connected(),
                    move || {
                        start_nav();
                        true
                    },
                )
                .into_element();
        }
        let id_act = id_for_remove.clone();
        let id_nav = id_for_remove.clone();
        let status = host.managed_project_status(&id_act);
        let active_blocked = status.as_ref().is_some_and(|s| s.active_sessions > 0);
        let needs_force = status.as_ref().is_some_and(ManagedProjectStatus::has_unsaved_work);
        let cancel = button(Variant::Default, Size::Sm, "Cancel")
            .on_press(move || confirming.set(false))
            .nav_focus_in_scope(2, 100, false, move || {
                confirming.set(false);
                true
            });
        let delete = button(Variant::Danger, Size::Sm, "Delete local copy")
            .disabled(move || !host.connected() || active_blocked)
            .accessibility_label(move || Some(SharedString::from(format!("Delete local copy of {}", name()))))
            .on_press(move || {
                host.remove_managed_project(&id_act, needs_force);
                confirming.set(false);
            })
            .nav_focus_in_scope_when(
                2,
                105,
                false,
                move || host.connected() && !active_blocked,
                move || {
                    host.remove_managed_project(&id_nav, needs_force);
                    confirming.set(false);
                    true
                },
            );
        view().flex_row().items_center().gap_1p5().child(cancel).child(delete).into_element()
    });

    let warning = dynamic(move || {
        let err = host.managed_project_error(&id_for_err);
        if let Some(err) = err {
            return label(err, Type::Micro).text_pretty().text_color(|| theme().destructive).into_element();
        }
        if !confirming.get() {
            return view().into_element();
        }
        let Some(status) = host.managed_project_status(&id_for_err) else {
            return label("Checking local work\u{2026}", Type::Micro)
                .text_color(|| theme().muted_foreground)
                .into_element();
        };
        if status.active_sessions > 0 {
            return label("Stop active session first.", Type::Micro).text_color(|| theme().destructive).into_element();
        }
        if status.has_unsaved_work() {
            return label(managed_loss_summary(&status), Type::Micro)
                .text_pretty()
                .text_color(|| theme().destructive)
                .into_element();
        }
        view().into_element()
    });

    view()
        .gap_1()
        .py_1()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2p5()
                .child(forge_tile(kind))
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap_0p5()
                        .child(label(name, Type::Step).number_of_lines(1))
                        .child(label(detail, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground)),
                )
                .child(trail),
        )
        .child(warning)
}

fn projects_on(host: Host) -> impl IntoElement {
    host.look_settings();
    let content = move || {
        let kept = move |(project, _): (Project, bool)| Kept {
            key: project.id.0.into(),
            name: project.name.into(),
            path: host.written(&project.path),
        };
        let listed = Projects {
            projects: move || host.projects().into_iter().filter(|(p, _)| !p.managed).map(kept).collect(),
            here: move || host.connected(),
            browsed: host.elsewhere(),
            on_remove: move |project: &SharedString| {
                host.command(Call::RemoveProject { project: ProjectId(project.to_string()) })
            },
            on_add: move || host.add_project(),
            browser: FolderBrowser {
                listing: move || host.listing().map(Listing::from),
                on_open: move |path: Option<SharedString>| host.browse(path.map(|path| path.to_string())),
                on_take: move |path: SharedString| host.add_folder(path.to_string()),
            },
        };
        let managed =
            move || host.projects().into_iter().filter(|(p, _)| p.managed).map(|(p, _)| p).collect::<Vec<_>>();
        let managed_group = when(
            move || !managed().is_empty(),
            move || {
                group_of(
                    "Managed repos",
                    spaced(view().gap_1().child(each(
                        managed,
                        |project: &Project| project.id.0.clone(),
                        move |project: ReadSignal<Project>, _| managed_repo_row(host, project),
                    ))),
                )
            },
        );
        let github_on = move || host.github_enabled();
        let github_toggle = setting(
            GITHUB_SHOWN,
            "",
            toggle(GITHUB_SHOWN, github_on, move |on| host.set("github", if on { "true" } else { "false" })),
            false,
        );
        view()
            .child(group_of("GitHub", github_toggle))
            .child(group_of("Folders", spaced(listed.rows())))
            .child(managed_group)
    };
    view()
        .child(when(move || !host.has_host(), || note("Pair a computer first to manage its projects.")))
        .child(when(move || host.has_host(), content))
}
