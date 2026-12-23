//! Settings pages for host-scoped workspace configuration (Instructions, Permissions, Projects)
//! and shared helpers used across settings views.

use crate::i18n::tr_string;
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
    i18n::{Tr, said, tr, tr_args, tr_args_string},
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
    if host.elsewhere() {
        host.host_name().unwrap_or_else(|| tr("settings.workspace.your_host"))
    } else {
        tr("settings.workspace.this_computer")
    }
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
        move || scope_pick("app.settings_workspace.computer", Icon::Computer, all, move || shown.get().key(), choose),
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
                    [one] => tr_args_string(
                        "app.settings_workspace.changes_will_sync_to_one_when_it_reconne",
                        &[("one", one)],
                    ),
                    [a, b] => tr_args_string(
                        "app.settings_workspace.changes_will_sync_to_a_and_b_when_they_r",
                        &[("a", a), ("b", b)],
                    ),
                    many => {
                        let list = many.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
                        tr_args_string(
                            "app.settings_workspace.changes_will_sync_to_list_when_they_reco",
                            &[("list", &list)],
                        )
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
        tr_args("settings.instructions.summary", &[("words", &words)])
    };
    let unheard = move || {
        let host = desk.current();
        let host_name = called(host);
        match host.settings() {
            None => tr_args("settings.instructions.asking", &[("host", &host_name)]),
            Some(_) => tr_args("settings.instructions.too_old", &[("host", &host_name)]),
        }
    };
    let heard = move || !pieces().is_empty();
    let file = move || {
        if desk.several() {
            return tr("settings.instructions.file_multi");
        }
        let home = desk.current().settings().map(|settings| settings.home).unwrap_or_default();
        let sep = if home.contains('\\') { '\\' } else { '/' };
        let file = if home.is_empty() {
            tr("settings.instructions.agents_md_fallback").to_string()
        } else {
            format!("{home}{sep}AGENTS.md")
        };
        tr_args("settings.instructions.file_single", &[("file", &file)])
    };
    let all = move || {
        let own_words = kept_words(
            tr("app.settings_workspace.your_own_words"),
            own,
            SharedString::default,
            Tr("settings.instructions.own_words_placeholder"),
            move |words| sync::set_synced_own_words(desk, words),
        );
        view()
            .child(group_of(Tr("settings.instructions.what_told"), habits(kind(true), keep, switch, delete, restore)))
            .child(group_of(
                Tr("settings.instructions.own_words"),
                spaced(view().gap_2().child(note(file)).child(own_words)),
            ))
            .child(group_of(Tr("settings.instructions.how_icebow_works"), workings(kind(false))))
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
            name: said(if plain { &permission.title } else { &permission.name }),
            about: said(&permission.about),
            known_as: if plain {
                tr_args("settings.permissions.macos_calls", &[("name", &permission.name)])
            } else {
                SharedString::default()
            },
            allowed: permission.allowed,
            how: if guided { SharedString::default() } else { permission.how.clone().into() },
            act: if changes && permission.askable && permission.allowed != Some(true) {
                if guided { tr("settings.permissions.set_up") } else { tr("settings.permissions.allow") }
            } else {
                SharedString::default()
            },
        }
    };
    stand.needed.iter().map(row).collect()
}

pub(super) fn standing(stand: Option<&Permissions>, called: &str) -> String {
    match stand {
        None => tr_args_string("settings.permissions.asking", &[("host", &called)]),
        Some(stand) if stand.needed.is_empty() => tr_args_string("settings.permissions.nothing", &[("host", &called)]),
        Some(stand) if stand.program.is_empty() => tr_args_string("settings.permissions.apply", &[("host", &called)]),
        Some(Permissions { program, .. }) => {
            tr_args_string("settings.permissions.apply_macos", &[("host", &called), ("program", &program)])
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
    let whose = move || tr_args("settings.permissions.elsewhere_note", &[("host", &called(host))]);
    let guiding = Guiding::new();
    let guided = move || host.permissions().is_some_and(|stand| stand.needed.iter().any(|one| !one.steps.is_empty()));
    view().child(guide(host, guiding)).child(group_of(
        Tr("settings.permissions.title"),
        spaced(
            view()
                .gap_2()
                .child(note(says))
                .child(allowances("app.line_sidecar.permissions", all, move |key: &SharedString| {
                    guiding.start(host, key)
                }))
                .child(when(guided, || note(Tr("settings.permissions.macos_hint"))))
                .child(when(elsewhere, move || note(whose))),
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
            tr_string("app.settings_workspace.1_worktree")
        } else {
            tr_args_string("app.settings_workspace.count_worktrees", &[("count", &status.worktrees)])
        });
    }
    if status.dirty_worktrees > 0 {
        parts.push(tr_string("app.settings_workspace.uncommitted_edits"));
    }
    if status.unpushed_commits > 0 {
        parts.push(if status.unpushed_commits == 1 {
            tr_string("app.settings_workspace.1_unpushed_commit")
        } else {
            tr_args_string("app.settings_workspace.count_unpushed_commits", &[("count", &status.unpushed_commits)])
        });
    }
    if status.stashes > 0 {
        parts.push(if status.stashes == 1 {
            tr_string("app.settings_workspace.1_stash")
        } else {
            tr_args_string("app.settings_workspace.count_stashes", &[("count", &status.stashes)])
        });
    }
    match parts.len() {
        0 => String::new(),
        1 => tr_args_string("app.settings_workspace.one_will_be_deleted", &[("one", &parts[0])]),
        2 => tr_args_string("app.settings_workspace.a_and_b_will_be_deleted", &[("a", &parts[0]), ("b", &parts[1])]),
        _ => {
            let last = parts.pop().unwrap_or_default();
            tr_args_string(
                "app.settings_workspace.list_and_last_will_be_deleted",
                &[("list", &parts.join(", ")), ("last", &last)],
            )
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
            return row_button(Tr("common.remove_ellipsis"), true)
                .disabled(move || !host.connected())
                .accessibility_label(move || {
                    Some(tr_args("app.settings_workspace.remove_managed_copy_of_name", &[("name", &name())]))
                })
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
        let cancel = button(Variant::Default, Size::Sm, Tr("common.cancel"))
            .on_press(move || confirming.set(false))
            .nav_focus_in_scope(2, 100, false, move || {
                confirming.set(false);
                true
            });
        let delete = button(Variant::Danger, Size::Sm, Tr("settings.projects.delete_local_copy"))
            .disabled(move || !host.connected() || active_blocked)
            .accessibility_label(move || {
                Some(tr_args("app.settings_workspace.delete_local_copy_of_name", &[("name", &name())]))
            })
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
            return label(Tr("settings.projects.checking_work"), Type::Micro)
                .text_color(|| theme().muted_foreground)
                .into_element();
        };
        if status.active_sessions > 0 {
            return label(Tr("settings.projects.stop_active_first"), Type::Micro)
                .text_color(|| theme().destructive)
                .into_element();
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
                    Tr("settings.projects.managed_repos"),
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
            Tr("settings.projects.github_shown"),
            "",
            toggle(GITHUB_SHOWN, github_on, move |on| host.set("github", if on { "true" } else { "false" })),
            false,
        );
        view()
            .child(group_of("GitHub", github_toggle))
            .child(group_of(Tr("settings.projects.folders"), spaced(listed.rows())))
            .child(managed_group)
    };
    view()
        .child(when(move || !host.has_host(), || note(Tr("settings.projects.pair_first"))))
        .child(when(move || host.has_host(), content))
}
