//! What a schedule runs with, as the person picks it: its project, and its agent with the agent's
//! model and effort. A schedule being written and one a plugin keeps share these rows.

use icebow_proto::{AgentOption, Chosen, Gate, OptionKind, Schedule};
use nsh_core::{element::IntoChild, prelude::*};

use super::picks;
use crate::{
    host::Host,
    i18n::{Tr, said, tr, tr_string},
    ui::{Pick, PickStyle, compact, pick, rule, setting},
};

/// `control` under a rule, beside what it is called.
pub(super) fn row<C>(name: &'static str, control: impl IntoChild<C>) -> View {
    view().child(rule()).child(setting(Tr(name), "", control, compact()))
}

/// The project of the schedule `one` reads, picked with `change`.
pub(super) fn project_row(
    host: Host,
    one: impl Fn() -> Schedule + Copy + 'static,
    change: impl Fn(&dyn Fn(&mut Schedule)) + Copy + 'static,
) -> View {
    let projects = move || {
        let none = (String::new(), tr_string("settings.schedules.no_project"));
        let all = host.projects_by_recent().into_iter().map(|(project, _)| (project.id.0, project.name));
        picks(std::iter::once(none).chain(all))
    };
    let project = pick(
        PickStyle::Standard,
        || tr("settings.schedules.project"),
        projects,
        move || one().projects.first().map(|id| id.0.clone()).unwrap_or_default().into(),
        || false,
        move |key| {
            let chosen: Vec<_> = host
                .projects_by_recent()
                .into_iter()
                .map(|(project, _)| project.id)
                .filter(|id| *id.0 == **key)
                .collect();
            change(&|one| {
                one.projects = chosen.clone();
                if one.projects.is_empty() {
                    one.branching = None;
                    if matches!(one.gate, Some(Gate::NewCommits)) {
                        one.gate = None;
                    }
                }
            });
        },
    );
    row("settings.schedules.project", project)
}

/// The agent of the schedule `one` reads, with its model and effort, picked with `change`.
pub(super) fn agent_rows(
    host: Host,
    one: impl Fn() -> Schedule + Copy + 'static,
    change: impl Fn(&dyn Fn(&mut Schedule)) + Copy + 'static,
) -> View {
    let agents = move || {
        let usual = (String::new(), tr_string("settings.schedules.usual_agent"));
        picks(
            std::iter::once(usual)
                .chain(host.agents().iter().map(|agent| (agent.id.clone(), agent.called().to_owned()))),
        )
    };
    let agent = pick(
        PickStyle::Standard,
        || tr("settings.schedules.agent"),
        agents,
        move || one().agent.unwrap_or_default().into(),
        || false,
        move |key| {
            let next = (!key.is_empty()).then(|| key.to_string());
            change(&|one| {
                if one.agent != next {
                    one.agent = next.clone();
                    one.chosen.clear();
                }
            });
        },
    );
    view()
        .child(row("settings.schedules.agent", agent))
        .child(option_row(host, one, change, OptionKind::Model, "settings.schedules.model"))
        .child(option_row(host, one, change, OptionKind::Effort, "settings.schedules.effort"))
}

fn agent_option(host: Host, agent_id: &str, kind: OptionKind) -> Option<AgentOption> {
    host.agents()
        .into_iter()
        .find(|agent| agent.id == agent_id)
        .and_then(|agent| agent.options.into_iter().find(|opt| opt.kind() == Some(kind) && !opt.choices.is_empty()))
}

/// Nothing for an agent that has no option of this `kind`.
fn option_row(
    host: Host,
    one: impl Fn() -> Schedule + Copy + 'static,
    change: impl Fn(&dyn Fn(&mut Schedule)) + Copy + 'static,
    kind: OptionKind,
    name: &'static str,
) -> impl IntoElement {
    let option = computed(move || one().agent.and_then(|agent| agent_option(host, &agent, kind)));
    dynamic(move || {
        let option = option.get()?;
        let id = stored(option.id.clone());
        let choices = stored(
            option
                .choices
                .iter()
                .map(|choice| {
                    (choice.value.clone(), option.choice_display_name(choice).to_owned(), choice.about.clone())
                })
                .collect::<Vec<_>>(),
        );
        let offered = move || {
            let default = Pick {
                key: SharedString::default(),
                name: tr("settings.schedules.default_option"),
                about: SharedString::default(),
            };
            std::iter::once(default)
                .chain(choices.get().into_iter().map(|(value, name, about)| Pick {
                    key: value.into(),
                    name: said(&name),
                    about: said(&about),
                }))
                .collect::<Vec<_>>()
        };
        let picked = move || {
            let id = id.get();
            one()
                .chosen
                .into_iter()
                .find(|chosen| chosen.id == id)
                .map(|chosen| chosen.value)
                .unwrap_or_default()
                .into()
        };
        let picker = pick(
            PickStyle::Standard,
            move || tr(name),
            offered,
            picked,
            || false,
            move |key| {
                let id = id.get();
                change(&|one| {
                    one.chosen.retain(|chosen| chosen.id != id);
                    if !key.is_empty() {
                        one.chosen.push(Chosen { id: id.clone(), value: key.to_string() });
                    }
                });
            },
        );
        Some(row(name, picker))
    })
}
