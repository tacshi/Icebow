//! How a plugin writes the schedules it keeps among the person's own in Settings: those that come
//! with it, as `scheduled_sessions` in its manifest, and those it adds as it runs. Each starts a
//! session, unlike the timers of `schedules`, which call the plugin itself.

use anyhow::{Context, Result, bail};
use icebow_proto::{Base, Branching, Gate, ProjectId, Schedule, ScheduleKeeper, ScheduleWords, valid_plugin_tool_name};
use serde::Deserialize;

use super::{ScheduleBook, managed::MOST_OF_A_PLUGIN, rules, words};

/// A session to start on a schedule, as a plugin writes it.
#[derive(Debug, Clone, Deserialize)]
pub(in crate::host) struct ScheduledSession {
    id: String,
    /// The file of the plugin that has the request, in place of `request`.
    #[serde(default)]
    prompt: Option<String>,
    #[serde(flatten)]
    words: ScheduleWords,
}

impl ScheduledSession {
    /// The schedule it describes, kept by `keeper` and off, or what is wrong with it.
    fn read(&self, keeper: ScheduleKeeper, projects: Vec<ProjectId>) -> Result<Schedule> {
        let asked = &self.words;
        if !valid_plugin_tool_name(&self.id) {
            bail!("It needs an `id` of 1..=40 lowercase letters, digits, `-`, or `_`.");
        }
        let theirs =
            [("paused", asked.paused.is_some()), ("model", asked.model.is_some()), ("effort", asked.effort.is_some())];
        if let Some((word, _)) = theirs.iter().find(|(_, is_set)| *is_set) {
            bail!("It cannot set `{word}`: that is the person's to choose.");
        }
        if asked.gate_command.is_some() {
            bail!("It cannot run a command as its check. `only_if` can be \"always\" or \"new_commits\".");
        }
        let gate = match asked.only_if.as_deref().map(str::trim) {
            None | Some("" | "always") => None,
            Some("new_commits") => Some(Gate::NewCommits),
            Some(other) => bail!("Unknown `only_if` `{other}` (use \"always\" or \"new_commits\")."),
        };
        let branching = match asked.worktree.as_deref().map(str::trim) {
            None | Some("" | "share") => None,
            Some("new") => Some(Branching::New { from: Base::Trunk }),
            Some(other) => bail!("Unknown `worktree` `{other}` (use \"share\" or \"new\")."),
        };
        let mut schedule = Schedule {
            title: asked.title.clone().unwrap_or_default(),
            text: asked.request.clone().unwrap_or_default(),
            agent: asked.agent.as_deref().map(|agent| agent.trim().trim_start_matches('@').to_owned()),
            projects,
            branching,
            gate,
            paused: true,
            plugin: Some(keeper),
            ..Schedule::default()
        };
        words::read_when(&mut schedule.when, asked, true)?;
        words::read_policy(&mut schedule.policy, asked)?;
        rules::checked(schedule)
    }
}

/// The schedules of `sessions`, which come with the plugin of `id` called `name`. `file` reads one of
/// its files.
pub(in crate::host) fn shipped(
    id: &str,
    name: &str,
    sessions: &[ScheduledSession],
    file: impl Fn(&str) -> Result<String>,
) -> Result<Vec<Schedule>> {
    if sessions.len() > MOST_OF_A_PLUGIN {
        bail!("Plugin `{id}` declares more than {MOST_OF_A_PLUGIN} `scheduled_sessions`.");
    }
    let mut schedules: Vec<Schedule> = Vec::with_capacity(sessions.len());
    for session in sessions {
        let read = || {
            if session.words.project.is_some() || session.words.once.is_some() {
                bail!("One that comes with a plugin repeats, and leaves its `project` to the person.");
            }
            let mut session = session.clone();
            if let Some(path) = &session.prompt {
                if session.words.request.is_some() {
                    bail!("It cannot set both `request` and `prompt`.");
                }
                session.words.request = Some(file(path).with_context(|| format!("`{path}`"))?);
            }
            session.read(keeper(id, name, &session.id, true), Vec::new())
        };
        let schedule = read().with_context(|| format!("plugin `{id}` scheduled session `{}`", session.id))?;
        if schedules.iter().any(|one| one.plugin == schedule.plugin) {
            bail!("Plugin `{id}` declares duplicate scheduled session `{}`.", session.id);
        }
        schedules.push(schedule);
    }
    Ok(schedules)
}

impl ScheduleBook {
    /// Keeps `asked` as the running `plugin`, for people `name`, writes it: a new one, off until the
    /// person turns it on, or in place of the one of its id.
    pub(in crate::host) fn write(&self, plugin: &str, name: &str, asked: &ScheduledSession) -> Result<Schedule> {
        if asked.prompt.is_some() {
            bail!("`schedules.set` takes what to ask as `request`.");
        }
        let projects = match asked.words.project.as_deref().map(str::trim).filter(|it| !it.is_empty()) {
            Some(wanted) => vec![words::project_called(&self.shared.store().projects()?, wanted, "this computer")?],
            None => Vec::new(),
        };
        self.add(plugin, asked.read(keeper(plugin, name, &asked.id, false), projects)?)
    }
}

fn keeper(plugin: &str, name: &str, key: &str, shipped: bool) -> ScheduleKeeper {
    ScheduleKeeper {
        plugin: plugin.to_owned(),
        key: key.to_owned(),
        name: name.to_owned(),
        shipped,
        ..ScheduleKeeper::default()
    }
}
