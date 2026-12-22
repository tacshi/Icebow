//! Settings pages for host-scoped workspace configuration (Instructions, Permissions, Projects)
//! and shared helpers used across settings views.

use std::time::Duration;

use icebow_proto::{Call, Permissions, Project, ProjectId};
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
        Allowance, FolderBrowser, Icon, Kept, Listing, Pick, Projects, Type, allowances, group_of, habits, kept_words,
        label, note, scope_pick, setting, spaced, toggle, workings,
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

fn projects_on(host: Host) -> impl IntoElement {
    host.look_settings();
    let content = move || {
        let kept = move |(project, _): (Project, bool)| Kept {
            key: project.id.0.into(),
            name: project.name.into(),
            path: host.written(&project.path),
        };
        let listed = Projects {
            projects: move || host.projects().into_iter().map(kept).collect(),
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
        let github_on = move || host.github_enabled();
        let github_toggle = setting(
            GITHUB_SHOWN,
            "",
            toggle(GITHUB_SHOWN, github_on, move |on| host.set("github", if on { "true" } else { "false" })),
            false,
        );
        view().child(group_of("GitHub", github_toggle)).child(group_of("Folders", spaced(listed.rows())))
    };
    view()
        .child(when(move || !host.has_host(), || note("Pair a computer first to manage its projects.")))
        .child(when(move || host.has_host(), content))
}
