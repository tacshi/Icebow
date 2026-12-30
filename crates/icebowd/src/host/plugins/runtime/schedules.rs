//! What a running plugin asks about the schedules it keeps: `schedules.set`, `remove`, `list` and
//! `start`.

use anyhow::{Context, Result, bail};
use icebow_proto::{Schedule, SessionId};
use serde_json::{Value, json};

use crate::host::{
    schedule_words,
    shared::schedule_book::{ScheduleBook, ScheduledSession},
};

/// How many of its runs a plugin is told of each.
const RUNS_TOLD: u16 = 5;

/// The schedules of one plugin.
pub(in crate::host::plugins) struct KeptSchedules {
    plugin: String,
    name: String,
    book: ScheduleBook,
}

impl KeptSchedules {
    pub(in crate::host::plugins) fn new(plugin: &str, name: &str, book: ScheduleBook) -> Self {
        Self { plugin: plugin.to_owned(), name: name.to_owned(), book }
    }

    /// Answers the plugin's call of `method` with `params`. Each computer keeps its schedules, and
    /// the plugin is told whether they run on this one, as `runs_here` says. `begin` begins the
    /// session of the schedule the host calls so.
    pub(super) fn answer(
        &self,
        method: &str,
        params: &Value,
        runs_here: bool,
        begin: impl FnOnce(&str) -> Result<SessionId>,
    ) -> Result<Value> {
        let named = || {
            Ok::<_, anyhow::Error>(params["id"].as_str().with_context(|| format!("`{method}` requires `id`"))?.trim())
        };
        match method {
            "schedules.set" => self.set(params, runs_here),
            "schedules.remove" => Ok(json!({ "removed": self.book.cancel(&self.plugin, named()?)? })),
            "schedules.list" => self.list(runs_here),
            "schedules.start" => Ok(json!({ "session": begin(&self.startable(named()?)?)?.0 })),
            _ => bail!("Unknown Icebow host method `{method}`."),
        }
    }

    /// Adds the one `asked` describes, or changes it. It is off until the person turns it on, and
    /// again once it is to do something else, or at other times.
    fn set(&self, asked: &Value, runs_here: bool) -> Result<Value> {
        let asked: ScheduledSession = serde_json::from_value(asked.clone()).context("invalid schedule")?;
        Ok(told(&self.book.write(&self.plugin, &self.name, &asked)?, runs_here))
    }

    /// All it keeps, with how each went lately.
    fn list(&self, runs_here: bool) -> Result<Value> {
        let kept = self.book.of(&self.plugin)?;
        let schedules: Vec<Value> = kept
            .iter()
            .map(|schedule| {
                let mut one = told(schedule, runs_here);
                one["runs"] = json!(self.book.runs(&schedule.id, Some(RUNS_TOLD))?);
                Ok(one)
            })
            .collect::<Result<_>>()?;
        Ok(json!({ "schedules": schedules }))
    }

    /// What the host calls the plugin's `id`, if the plugin may start it now: the person has to have
    /// turned it on.
    fn startable(&self, id: &str) -> Result<String> {
        let schedule = self
            .book
            .called(&self.plugin, id)?
            .with_context(|| format!("Plugin `{}` keeps no schedule `{id}`.", self.plugin))?;
        if schedule.paused {
            bail!("Schedule `{id}` is off. Only the person turns it on, in Settings \u{2192} Schedules.");
        }
        Ok(schedule.id)
    }
}

/// `schedule` for the plugin that keeps it.
fn told(schedule: &Schedule, runs_here: bool) -> Value {
    json!({
        "id": schedule.plugin.as_ref().map(|keeper| &keeper.key),
        "title": schedule.title,
        "when": schedule_words::when(&schedule.when),
        "on": !schedule.paused,
        "runs_here": runs_here,
        "next_ms": schedule.next_ms,
        "session": schedule.session,
    })
}
