//! Settings → Permissions: what this computer's system allows Icebow's host, and a guide through
//! allowing the rest.

mod guide;

use std::time::Duration;

use icebow_proto::{Call, Permissions};
use nsh_core::prelude::*;

use self::guide::{Guiding, guide};
use super::workspace::called;
use crate::{
    host::Host,
    i18n::{Tr, said, tr, tr_args, tr_args_string},
    ui::{Allowance, allowances, group_of, note, spaced},
};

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

fn standing(stand: Option<&Permissions>, called: &str) -> String {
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
        if untracked(lifecycle) != nsh_core::platform::Lifecycle::Background {
            host.ask(Call::Permissions {});
        }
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
