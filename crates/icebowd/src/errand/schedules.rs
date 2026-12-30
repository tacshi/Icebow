//! What agents read and change of the schedules of this computer and of those paired with it.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use icebow_proto::{
    AgentOffer, Base, Branching, Call, Choice, ChoiceKind, Chosen, Event, Gate, KeeperState, Memory, Missed, OnMiss,
    OnOverlap, OptionKind, Project, ProjectId, Request, Schedule, ScheduleAct, ScheduleWords, SessionId, When,
    match_option_choice,
};
use serde_json::Value;

use super::{NO, Place, YES, brief, door_of, place, prompt_preview, refused};
use crate::{
    agent::format_elapsed,
    attached,
    host::{Host, Screen, schedule_words},
    machine::time::now_ms,
};

/// How long another computer may take to say what is scheduled there, and to change it.
const READING: Duration = Duration::from_secs(12);
const CHANGING: Duration = Duration::from_secs(60);
/// How much of a request is told where several are listed, in characters.
const MOST_LISTED: usize = 300;

static ASKED: AtomicU64 = AtomicU64::new(1);

/// A computer, with what is scheduled there and what a schedule there can name.
struct On {
    place: Place,
    name: String,
    agents: Vec<AgentOffer>,
    projects: Vec<Project>,
    schedules: Vec<Schedule>,
}

impl On {
    async fn reached(host: &Host, computer: &str) -> Result<Self> {
        let place = place(host.name().as_deref(), host.computers(), computer)?;
        let (name, settings, projects) = match &place {
            Place::Here => {
                let projects = match host.recent_snapshot(None, 0, true)? {
                    Event::Snapshot { projects, .. } => projects,
                    _ => Vec::new(),
                };
                ("this computer".to_owned(), Some(host.settings()), projects)
            }
            Place::There(there) => {
                let door = door_of(host, there);
                let reading =
                    tokio::task::spawn_blocking(move || icebow_client::brief_settings_and_overview(&door, READING));
                let read = tokio::time::timeout(READING, reading)
                    .await
                    .map_err(|_| anyhow!("{} did not answer in time.", there.name))??
                    .map_err(|why| anyhow!("{}: {why}", there.name))?;
                let (settings, overview) = read.unzip();
                (there.name.clone(), settings, overview.flatten().map(|it| it.projects).unwrap_or_default())
            }
        };
        let (agents, schedules) = settings.map(|it| (it.agents, it.schedules)).unwrap_or_default();
        let schedules =
            schedules.with_context(|| format!("Icebow on {name} is too old for schedules. Update it there first."))?;
        Ok(Self { place, name, agents, projects, schedules })
    }

    fn one(&self, id: &str) -> Result<&Schedule> {
        let id = id.trim();
        self.schedules
            .iter()
            .find(|one| one.id == id)
            .with_context(|| format!("There is no schedule {id} on {}. list_schedules lists them.", self.name))
    }

    /// Has the computer make `call`, and answers with what is scheduled there then.
    async fn change(&self, host: &Host, call: Call) -> Result<Vec<Schedule>> {
        let answer = match &self.place {
            Place::Here => host.answer_on(call, None, Screen::Own).await?,
            Place::There(there) => {
                let door = door_of(host, there);
                tokio::task::spawn_blocking(move || icebow_client::ask_timeout(&door, call, CHANGING))
                    .await?
                    .map_err(|why| anyhow!("{}: {why}", there.name))?
            }
        };
        let Value::Array(schedules) = &answer["settings"]["schedules"] else { return Ok(Vec::new()) };
        Ok(schedules.iter().filter_map(|one| serde_json::from_value(one.clone()).ok()).collect())
    }

    /// The one of `now` that says `text` and was not there before.
    fn added<'a>(&self, now: &'a [Schedule], text: &str) -> Option<&'a Schedule> {
        now.iter().find(|one| one.text == text && self.schedules.iter().all(|had| had.id != one.id))
    }

    fn agent(&self, wanted: &str) -> Result<String> {
        let wanted = wanted.trim_start_matches('@');
        let offered = || self.agents.iter().filter(|it| it.found && !it.disabled);
        let found = offered().find(|it| it.id == wanted || it.name.eq_ignore_ascii_case(wanted));
        found.map(|it| it.id.clone()).with_context(|| {
            let known: Vec<&str> = offered().map(|it| it.name.as_str()).collect();
            format!("No enabled agent called {wanted} on {}. There is: {}.", self.name, known.join(", "))
        })
    }

    fn set_option(&self, schedule: &mut Schedule, kind: OptionKind, label: &str, wanted: &str) -> Result<()> {
        let wanted = wanted.trim();
        let agent_id = schedule.agent.as_deref();
        if wanted.is_empty() {
            if let Some(offer) = agent_id.and_then(|id| self.agents.iter().find(|it| it.id == id)) {
                let remove_ids: Vec<&str> =
                    offer.options.iter().filter(|opt| opt.kind() == Some(kind)).map(|opt| opt.id.as_str()).collect();
                schedule.chosen.retain(|c| !remove_ids.contains(&c.id.as_str()));
            }
            return Ok(());
        }
        let Some(agent_id) = agent_id else {
            bail!("Name an `agent` to set `{label}`.");
        };
        let Some(offer) = self.agents.iter().find(|it| it.id == agent_id) else {
            bail!("Agent `{agent_id}` is not offered on {}.", self.name);
        };
        let Some(opt) = offer.options.iter().find(|opt| opt.kind() == Some(kind)) else {
            bail!("{} does not advertise a {label} option on {}.", offer.name, self.name);
        };
        let Some(choice) = match_option_choice(opt, wanted) else {
            let valid: Vec<String> = opt.choices.iter().map(|c| format!("{} ({})", c.name, c.value)).collect();
            bail!("Unknown {label} `{wanted}` for {} on {}. Available: {}.", offer.name, self.name, valid.join(", "));
        };
        schedule.chosen.retain(|c| c.id != opt.id);
        schedule.chosen.push(Chosen { id: opt.id.clone(), value: choice.value.clone() });
        Ok(())
    }

    /// `before` with what `words` says of it changed.
    fn worded(&self, before: &Schedule, words: ScheduleWords) -> Result<Schedule> {
        let is_new = before.id.is_empty();
        let mut schedule = before.clone();
        let said =
            |words: &Option<String>| words.as_deref().map(str::trim).filter(|it| !it.is_empty()).map(str::to_owned);
        if let Some(title) = &words.title {
            schedule.title = title.trim().to_owned();
        }
        match said(&words.request) {
            Some(request) => schedule.text = request,
            None if is_new => bail!("A new schedule needs `request`: what each session is asked to do."),
            None => {}
        }
        if matches!(schedule.when, When::Unknown) && words.time.is_some() {
            bail!("Update Icebow on {} before changing this schedule.", self.name)
        }
        schedule_words::read_when(&mut schedule.when, &words, is_new)?;
        if let Some(project) = &words.project {
            schedule.projects = match project.trim() {
                "" => Vec::new(),
                wanted => vec![schedule_words::project_called(&self.projects, wanted, &self.name)?],
            };
        }
        match said(&words.worktree).as_deref() {
            None => {}
            Some("share") => schedule.branching = None,
            Some("new") if schedule.projects.is_empty() => bail!("A worktree is of a project: name one as `project`."),
            Some("new") => schedule.branching = Some(Branching::New { from: Base::Trunk }),
            Some(other) => bail!("Unknown worktree `{other}` (use \"share\" or \"new\")."),
        }
        // What a plugin asks for waits for another project instead.
        if words.project.is_some() && schedule.projects.is_empty() && schedule.plugin.is_none() {
            schedule.branching = None;
            if matches!(schedule.gate, Some(Gate::NewCommits)) {
                schedule.gate = None;
            }
        }
        if let Some(agent) = &words.agent {
            let next_agent = match agent.trim() {
                "" => None,
                wanted => Some(self.agent(wanted)?),
            };
            if next_agent != schedule.agent {
                schedule.agent = next_agent;
                schedule.chosen.clear();
            }
        }
        if let Some(model) = &words.model {
            self.set_option(&mut schedule, OptionKind::Model, "model", model)?;
        }
        if let Some(effort) = &words.effort {
            self.set_option(&mut schedule, OptionKind::Effort, "effort", effort)?;
        }
        let gate_cmd = words.gate_command.as_deref().map(|s| s.trim().to_owned());
        match words.only_if.as_deref().map(str::trim) {
            None => {
                if let Some(cmd) = gate_cmd {
                    if cmd.is_empty() {
                        if matches!(schedule.gate, Some(Gate::Command { .. })) {
                            schedule.gate = None;
                        }
                    } else {
                        schedule.gate = Some(Gate::Command { run: cmd });
                    }
                }
            }
            Some("" | "always") => schedule.gate = None,
            Some("new_commits") => {
                if schedule.projects.is_empty() {
                    bail!("Name a `project` to use `only_if: \"new_commits\"`.");
                }
                schedule.gate = Some(Gate::NewCommits);
            }
            Some("command") => {
                let run = match gate_cmd {
                    Some(cmd) if !cmd.is_empty() => cmd,
                    None => match &schedule.gate {
                        Some(Gate::Command { run }) if !run.trim().is_empty() => run.clone(),
                        _ => bail!("`only_if: \"command\"` needs `gate_command`."),
                    },
                    Some(_) => bail!("`only_if: \"command\"` needs a non-empty `gate_command`."),
                };
                schedule.gate = Some(Gate::Command { run });
            }
            Some(other) => bail!("Unknown `only_if` `{other}` (use \"always\", \"new_commits\", or \"command\")."),
        }
        schedule_words::read_policy(&mut schedule.policy, &words)?;
        schedule.paused = words.paused.unwrap_or(schedule.paused);
        if schedule.needs_project() {
            if words.paused == Some(false) {
                bail!("It watches a project for new commits: name one as `project` to turn it on.")
            }
            schedule.paused = true;
        }
        Ok(schedule)
    }

    fn chosen_names(&self, schedule: &Schedule) -> Vec<String> {
        let Some(agent_id) = schedule.agent.as_deref() else {
            return Vec::new();
        };
        let offer = self.agents.iter().find(|it| it.id == agent_id);
        schedule
            .chosen
            .iter()
            .map(|chosen| {
                offer
                    .and_then(|o| o.options.iter().find(|opt| opt.id == chosen.id))
                    .and_then(|opt| {
                        match_option_choice(opt, &chosen.value).map(|choice| opt.choice_display_name(choice).to_owned())
                    })
                    .unwrap_or_else(|| chosen.value.clone())
            })
            .collect()
    }

    /// When and where it runs, on one line.
    fn about(&self, schedule: &Schedule) -> String {
        let mut parts = vec![schedule_words::when(&schedule.when)];
        let project = |id: &ProjectId| {
            self.projects.iter().find(|it| it.id == *id).map_or_else(|| id.0.clone(), |it| it.name.clone())
        };
        if schedule.projects.is_empty() {
            parts.push("in no project".to_owned());
        } else {
            let names: Vec<String> = schedule.projects.iter().map(project).collect();
            parts.push(format!("in {}", attached::listed(&names)));
        }
        if schedule.branching.as_ref().is_some_and(|it| *it != Branching::Here) {
            parts.push("on a branch of its own".to_owned());
        }
        if let Some(agent) = &schedule.agent {
            let name = self.agents.iter().find(|it| it.id == *agent).map_or(agent, |it| &it.name);
            let chosen = self.chosen_names(schedule);
            if chosen.is_empty() {
                parts.push(format!("with {name}"));
            } else {
                parts.push(format!("with {name} ({})", chosen.join(", ")));
            }
        }
        if let Some(gate) = &schedule.gate {
            match gate {
                Gate::NewCommits => parts.push("only if new commits".to_owned()),
                Gate::Command { run } => parts.push(format!("only if `{run}` exits 0")),
                Gate::Unknown => parts.push("with a check from a newer Icebow".to_owned()),
            }
        }
        if schedule.policy.on_ac_power {
            parts.push("only on AC power".to_owned());
        }
        if let OnMiss::SkipIfLate { mins } = schedule.policy.on_miss {
            parts.push(format!("skip if > {mins}m late"));
        }
        if schedule.policy.on_overlap == OnOverlap::CancelPrevious {
            parts.push("stop previous if still open".to_owned());
        }
        if let Some(mins) = schedule.policy.max_mins {
            parts.push(format!("{mins}m limit"));
        }
        if schedule.policy.quiet_when_clear {
            parts.push("quiet when clear".to_owned());
        }
        if schedule.policy.memory == Memory::LastSummary {
            parts.push("includes last summary".to_owned());
        }
        if schedule.paused {
            parts.push("paused".to_owned());
        }
        if let Some(keeper) = &schedule.plugin {
            parts.push(format!("managed by the {} plugin", keeper.name));
        }
        parts.join(", ")
    }

    /// The schedule for an agent, with at most `most` characters of its request.
    fn told(&self, schedule: &Schedule, now: u64, most: usize) -> String {
        let label = if schedule.title.is_empty() {
            schedule.id.clone()
        } else {
            format!("{} ({})", schedule.id, schedule.title)
        };
        let mut head = format!("{label}: {}", self.about(schedule));
        if let Some(wait) = schedule.next_ms.and_then(|next| format_elapsed(next, now)) {
            head.push_str(&format!(", next in {wait}"));
        }
        let mut lines = vec![head];
        if let Some(keeper) = &schedule.plugin {
            lines.push("Only `paused`, `agent`, `model`, `effort` and `project` of it can change.".to_owned());
            match keeper.state {
                KeeperState::Off => lines.push(format!("{} is off, so it does not run.", keeper.name)),
                KeeperState::Gone => {
                    lines.push(format!("{} is not installed anymore: it can be removed.", keeper.name))
                }
                _ if keeper.new => lines.push("It is new: the person has not turned it on yet.".to_owned()),
                _ => {}
            }
        }
        if let Some(session) = &schedule.session {
            let ago = schedule.begun_ms.and_then(|begun| format_elapsed(now, begun));
            lines.push(format!("Last began {}{}.", session.0, ago.map(|it| format!(", {it} ago")).unwrap_or_default()));
        }
        match &schedule.missed {
            Some(Missed::StillGoing) => {
                lines.push("It was passed over last time: the session it began before was still going.".to_owned());
            }
            Some(Missed::Late) => {
                lines.push("It was skipped last time: the computer woke past its late window.".to_owned());
            }
            Some(Missed::SkippedGate) => {
                lines.push("It was skipped last time: its pre-flight check did not match.".to_owned());
            }
            Some(Missed::OnBattery) => {
                lines.push("It was skipped last time: this computer was on battery power.".to_owned());
            }
            Some(Missed::PausedAfterFailures) => {
                lines.push("It was automatically paused after 3 consecutive failures.".to_owned());
            }
            Some(Missed::Failed { why }) => lines.push(format!("It did not start last time: {why}")),
            Some(Missed::Unknown) | None => {}
        }
        lines.push(match schedule.text.char_indices().nth(most) {
            Some((cut, _)) => {
                format!("Request: {}\u{2026} (cut short: pass its `id` for all of it)", &schedule.text[..cut])
            }
            None => format!("Request: {}", schedule.text),
        });
        lines.join("\n  ")
    }

    fn told_all(&self, now: u64) -> String {
        if self.schedules.is_empty() {
            return format!("Nothing is scheduled on {}.", self.name);
        }
        let lines: Vec<String> =
            self.schedules.iter().map(|one| format!("- {}", self.told(one, now, MOST_LISTED))).collect();
        format!("Scheduled on {}, by its own clock:\n{}", self.name, lines.join("\n"))
    }
}

/// `schedule` as a person or an agent wrote it, without what its host says of how it goes.
fn as_written(schedule: &Schedule) -> Schedule {
    Schedule {
        next_ms: None,
        begun_ms: None,
        session: None,
        missed: None,
        recent: Vec::new(),
        fail_streak: 0,
        ..schedule.clone()
    }
}

/// What the person is asked to allow.
enum Change {
    Create(Schedule),
    Update { before: Schedule, after: Box<Schedule> },
    Remove(Schedule),
    Start(Schedule),
}

impl Change {
    fn asked(on: &On, act: ScheduleAct) -> Result<Self> {
        Ok(match act {
            ScheduleAct::Create(words) => Self::Create(on.worded(&Schedule::default(), words)?),
            ScheduleAct::Update { id, words } => {
                let before = on.one(&id)?.clone();
                let after = on.worded(&before, words)?;
                if after == before {
                    bail!("That is how schedule {id} is already: say what of it to change.")
                }
                if let Some(keeper) = &before.plugin
                    && after != before.with_choices_of(&after)
                {
                    bail!(
                        "Only `paused`, `agent`, `model`, `effort` and `project` of schedule {id} can change, as the \
                         {} plugin manages it. Create one of the person's own for anything else.",
                        keeper.name
                    )
                }
                Self::Update { before, after: Box::new(after) }
            }
            ScheduleAct::Remove { id } => {
                let one = on.one(&id)?;
                if let Some(keeper) = one.plugin.as_ref().filter(|keeper| keeper.state != KeeperState::Gone) {
                    bail!(
                        "Schedule {id} cannot be removed, as the {} plugin manages it. It can be paused.",
                        keeper.name
                    )
                }
                Self::Remove(one.clone())
            }
            ScheduleAct::Start { id } => {
                let one = on.one(&id)?;
                if let Some(keeper) = one.plugin.as_ref().filter(|keeper| keeper.state != KeeperState::On) {
                    bail!("Schedule {id} cannot start while the {} plugin is off.", keeper.name)
                }
                Self::Start(one.clone())
            }
        })
    }

    /// The schedule there is before it, none for a new one.
    fn before(&self) -> Option<&Schedule> {
        match self {
            Self::Create(_) => None,
            Self::Update { before: one, .. } | Self::Remove(one) | Self::Start(one) => Some(one),
        }
    }

    fn request(&self, on: &On) -> Request {
        let name = &on.name;
        let (title, schedule) = match self {
            Self::Create(one) => (format!("Do this on a schedule on {name}?"), one),
            Self::Update { after, .. } => (format!("Change this schedule on {name}?"), &**after),
            Self::Remove(one) => (format!("Remove this schedule from {name}?"), one),
            Self::Start(one) => (format!("Start this scheduled work on {name} now?"), one),
        };
        let capital = |line: String| match line.split_at_checked(1) {
            Some((first, rest)) => first.to_uppercase() + rest,
            None => line,
        };
        let described = |one: &Schedule| {
            let line = capital(on.about(one));
            if one.title.is_empty() { line } else { format!("{} — {line}", one.title) }
        };
        let mut about = described(schedule);
        if let Self::Update { before, .. } = self
            && (before.title != schedule.title || on.about(before) != on.about(schedule))
        {
            let was = if before.title.is_empty() {
                on.about(before)
            } else {
                format!("{} — {}", before.title, on.about(before))
            };
            about.push_str(&format!("\nIt was: {was}"));
        }
        let (preview, details) = prompt_preview(&schedule.text);
        let choice = |id: &str, name: &str, kind| Choice { id: id.to_owned(), name: name.to_owned(), kind };
        Request {
            id: format!("schedule-{}", ASKED.fetch_add(1, Ordering::Relaxed)),
            title,
            what: Some(format!("{about}\n\n{preview}")),
            choices: vec![choice(YES, "Yes", ChoiceKind::AllowOnce), choice(NO, "No", ChoiceKind::RejectOnce)],
            plan: None,
            questions: Vec::new(),
            details,
            errand: None,
            url: None,
        }
    }

    async fn made(self, host: &Host, session: &SessionId, on: &On) -> Result<String> {
        let name = &on.name;
        let now = now_ms();
        let told = |one: Option<&Schedule>| one.map(|one| on.told(one, now, MOST_LISTED)).unwrap_or_default();
        let (step, told) = match self {
            Self::Create(one) => {
                let step = format!("Scheduled {}: {}", schedule_words::when(&one.when), one.text);
                let text = one.text.clone();
                let all = on.change(host, Call::SaveSchedule { schedule: one }).await?;
                (step, format!("Scheduled on {name}.\n{}", told(on.added(&all, &text))))
            }
            Self::Update { after, .. } => {
                let (step, id) = (format!("Changed a schedule: {}", after.text), after.id.clone());
                let all = on.change(host, Call::SaveSchedule { schedule: *after }).await?;
                (step, format!("Changed on {name}.\n{}", told(all.iter().find(|one| one.id == id))))
            }
            Self::Remove(one) => {
                on.change(host, Call::RemoveSchedule { id: one.id.clone() }).await?;
                (format!("Removed a schedule: {}", one.text), format!("Removed schedule {} from {name}.", one.id))
            }
            Self::Start(one) => {
                let all = on.change(host, Call::BeginSchedule { id: one.id.clone() }).await?;
                let begun = all.into_iter().find(|now| now.id == one.id).and_then(|now| now.session);
                let session = begun.map(|session| format!(" as session {}", session.0)).unwrap_or_default();
                (format!("Started scheduled work: {}", one.text), format!("Started on {name}{session}."))
            }
        };
        host.step(session, &brief(&step));
        Ok(told)
    }
}

/// What is scheduled on `computer`, in words for an agent: all of it, or the one of `id` in full.
pub(crate) async fn list(host: &Arc<Host>, computer: &str, id: Option<&str>) -> Result<String> {
    let on = On::reached(host, computer).await?;
    match id {
        Some(id) => Ok(on.told(on.one(id)?, now_ms(), usize::MAX)),
        None => Ok(on.told_all(now_ms())),
    }
}

/// Does `act` on `computer` for the agent of `session` once the person allows it, and says in words
/// how it went. They are asked each time, also where agents start sessions unasked: a schedule goes
/// on long after the session that made it, and what it begins has nobody there who asked for it.
pub(crate) async fn act(
    host: &Arc<Host>,
    session: &SessionId,
    computer: &str,
    act: ScheduleAct,
    wait: u64,
) -> Result<String> {
    let on = On::reached(host, computer).await?;
    let change = Change::asked(&on, act)?;
    if let Some(why) = refused(host, session, change.request(&on), wait, "No schedule was changed.").await? {
        return Ok(why);
    }
    // They may have changed it themselves while they were asked.
    let on = On::reached(host, computer).await?;
    if let Some(before) = change.before()
        && as_written(on.one(&before.id)?) != as_written(before)
    {
        bail!("Schedule {} was changed while the person was asked. Look at it again first.", before.id)
    }
    change.made(host, session, &on).await
}

#[cfg(test)]
mod tests {
    use icebow_proto::{AgentOption, OptionChoice, SchedulePolicy};

    use super::*;

    const HOUR: u64 = 3_600_000;

    fn on(schedules: Vec<Schedule>) -> On {
        let project = |id: &str, name: &str, path: &str| {
            let known = serde_json::json!({ "id": id, "name": name, "path": path });
            serde_json::from_value(known).unwrap()
        };
        let choice =
            |value: &str, name: &str| OptionChoice { value: value.into(), name: name.into(), about: String::new() };
        let options = vec![
            AgentOption {
                id: "model".into(),
                name: "Model".into(),
                category: "model".into(),
                choices: vec![choice("opus", "Opus"), choice("sonnet", "Sonnet")],
                ..AgentOption::default()
            },
            AgentOption {
                id: "reasoning_effort".into(),
                name: "Reasoning".into(),
                category: "thought_level".into(),
                choices: vec![choice("medium", "Medium"), choice("high", "High")],
                ..AgentOption::default()
            },
        ];
        let agent = |id: &str, name: &str, disabled, options: Vec<AgentOption>| AgentOffer {
            id: id.into(),
            name: name.into(),
            found: true,
            disabled,
            options,
            ..AgentOffer::default()
        };
        On {
            place: Place::Here,
            name: "this computer".into(),
            agents: vec![agent("wren-acp", "Wren", false, options), agent("quill-acp", "Quill", true, Vec::new())],
            projects: vec![
                project("p1", "Tides", "/code/tides"),
                project("p2", "web", "/a/web"),
                project("p3", "web", "/b/web"),
            ],
            schedules,
        }
    }

    fn words(given: Value) -> ScheduleWords {
        serde_json::from_value(given).unwrap()
    }

    #[test]
    fn an_agents_words_make_a_schedule_and_change_only_what_they_name() {
        let on = on(Vec::new());
        let given = serde_json::json!({
            "title": " Nightly check ",
            "request": " Look for new failures ", "time": "9:30", "days": ["fri", "Monday", "fri"],
            "project": "tides", "worktree": "new", "agent": "@wren", "model": "Opus", "effort": "high",
            "skip_if_late_mins": 30
        });
        let made = on.worded(&Schedule::default(), words(given)).unwrap();
        assert_eq!(made.title, "Nightly check");
        assert_eq!(made.text, "Look for new failures");
        assert_eq!(
            made.when,
            When::Clock { days: vec![0, 4], hour: Some(9), minute: 30, every_hours: None, between: None }
        );
        assert_eq!(
            (made.projects.as_slice(), made.agent.as_deref()),
            (&[ProjectId("p1".into())][..], Some("wren-acp"))
        );
        assert_eq!(
            made.chosen,
            vec![
                Chosen { id: "model".into(), value: "opus".into() },
                Chosen { id: "reasoning_effort".into(), value: "high".into() },
            ]
        );
        assert_eq!(
            made.policy,
            SchedulePolicy { on_miss: OnMiss::SkipIfLate { mins: 30 }, ..SchedulePolicy::default() }
        );
        assert_eq!(
            on.about(&made),
            "every Monday and Friday at 09:30, in Tides, on a branch of its own, with Wren (Opus, High), skip if > 30m late"
        );

        let kept = Schedule { id: "a1".into(), ..made };
        let paused = on.worded(&kept, words(serde_json::json!({ "paused": true, "time": "", "request": "" }))).unwrap();
        assert_eq!(paused, Schedule { paused: true, ..kept.clone() });
        let cleared = serde_json::json!({
            "title": "", "project": "", "agent": "", "days": [], "time": ":05",
            "every_hours": 3, "between": "09:00-18:00", "skip_if_late_mins": 0
        });
        let cleared = on.worded(&kept, words(cleared)).unwrap();
        assert_eq!(
            (cleared.title.as_str(), cleared.branching.as_ref(), cleared.agent.as_ref(), cleared.chosen.is_empty()),
            ("", None, None, true),
            "clearing agent clears chosen options and clearing project clears branch"
        );
        assert_eq!(on.about(&cleared), "every 3 hours at :05 between 09:00 and 18:00, in no project");
    }

    #[test]
    fn words_that_mean_nothing_there_are_refused_with_what_does() {
        let on = on(Vec::new());
        let why = |more: Value| {
            let mut given = serde_json::json!({ "request": "Look", "time": "09:00" });
            given.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            on.worded(&Schedule::default(), words(given)).unwrap_err().to_string()
        };
        assert!(why(serde_json::json!({ "request": " " })).contains("`request`"));
        assert!(why(serde_json::json!({ "time": null })).contains("`time`"));
        for time in ["24:00", "9", "09:60", "nine:00"] {
            assert!(why(serde_json::json!({ "time": time })).contains(time));
        }
        assert!(why(serde_json::json!({ "every_hours": 3 })).contains("hourly"));
        assert!(why(serde_json::json!({ "between": "09:00-18:00" })).contains("hourly"));
        assert!(why(serde_json::json!({ "time": ":15", "between": "09:30-18:00" })).contains("09:30-18:00"));
        assert!(why(serde_json::json!({ "model": "opus" })).contains("`agent`"));
        assert!(why(serde_json::json!({ "agent": "Wren", "model": "unknown" })).contains("Opus"));
        assert!(why(serde_json::json!({ "skip_if_late_mins": 2000 })).contains("skip_if_late_mins"));
        assert!(why(serde_json::json!({ "once": "2026-12-30 09:00" })).contains("not both"));
        assert!(why(serde_json::json!({ "time": null, "once": "2026-02-30 09:00" })).contains("2026-02-30"));
        assert!(why(serde_json::json!({ "only_if": "new_commits" })).contains("`project`"));
        assert!(why(serde_json::json!({ "only_if": "command" })).contains("`gate_command`"));
        assert!(why(serde_json::json!({ "days": ["m"] })).contains("no day m"));
        assert!(why(serde_json::json!({ "project": "web" })).contains("/a/web, /b/web"));
        assert!(why(serde_json::json!({ "project": "moon" })).contains("Tides"));
        assert!(why(serde_json::json!({ "worktree": "new" })).contains("`project`"));
        assert!(
            why(serde_json::json!({ "agent": "Quill" })).ends_with("There is: Wren."),
            "one turned off is no choice"
        );
    }

    #[test]
    fn schedules_are_told_with_when_they_run_next_and_how_they_went() {
        assert_eq!(on(Vec::new()).told_all(0), "Nothing is scheduled on this computer.");
        let now = 100 * HOUR;
        let one = Schedule {
            id: "a1".into(),
            title: "Morning check".into(),
            text: "x".repeat(MOST_LISTED + 1),
            when: When::Clock { days: vec![0, 1, 2, 3, 4], hour: Some(7), minute: 5, every_hours: None, between: None },
            next_ms: Some(now + 3 * HOUR),
            begun_ms: Some(now - 21 * HOUR),
            session: Some(SessionId("w1".into())),
            missed: Some(Missed::StillGoing),
            ..Schedule::default()
        };
        let on = on(vec![one.clone()]);
        let told = on.told_all(now);
        assert!(told.contains(
            "- a1 (Morning check): every weekday at 07:05, in no project, next in 3h\n  Last began w1, 21h ago."
        ));
        assert!(told.contains("still going") && told.contains("cut short"), "{told}");
        assert!(on.told(&one, now, usize::MAX).ends_with(&one.text));
        assert!(on.one("b2").unwrap_err().to_string().contains("no schedule b2"));

        let late = Schedule { missed: Some(Missed::Late), ..one };
        assert!(on.told(&late, now, 20).contains("late window"));
    }

    #[test]
    fn the_person_is_shown_when_it_runs_what_it_does_and_what_it_was() {
        let before = Schedule {
            id: "a1".into(),
            text: "Look for new failures".into(),
            when: When::Clock { days: Vec::new(), hour: Some(9), minute: 0, every_hours: None, between: None },
            ..Schedule::default()
        };
        let on = on(vec![before]);
        let act = |given: Value| Change::asked(&on, serde_json::from_value(given).unwrap());
        let change = act(serde_json::json!({ "action": "update", "id": "a1", "time": ":15" })).unwrap();
        let request = change.request(&on);
        assert_eq!(request.title, "Change this schedule on this computer?");
        assert_eq!(
            request.what.as_deref(),
            Some(
                "Every hour at :15, in no project\nIt was: every day at 09:00, in no project\n\nLook for new failures"
            )
        );
        let long = "line\n".repeat(9);
        let created = act(serde_json::json!({ "action": "create", "request": long, "time": "09:00" })).unwrap();
        assert_eq!(created.request(&on).details[0].text, long.trim(), "all of a long request can be read");
        let gated = act(serde_json::json!({
            "action": "create",
            "request": "Run check",
            "once": "2026-12-30 02:15",
            "only_if": "command",
            "gate_command": "gh pr list --json number",
            "on_ac_power": true,
            "quiet_when_clear": true,
            "memory": "last_summary"
        }))
        .unwrap();
        let gated_what = gated.request(&on).what.unwrap();
        assert!(
            gated_what.contains("2026-12-30 at 02:15")
                && gated_what.contains("gh pr list --json number")
                && gated_what.contains("AC power")
                && gated_what.contains("quiet when clear")
                && gated_what.contains("includes last summary"),
            "{gated_what}"
        );
        assert!(act(serde_json::json!({ "action": "update", "id": "a1", "time": "09:00" })).is_err());
    }

    #[test]
    fn a_plugins_schedule_changes_only_in_what_is_the_persons() {
        let keeper = icebow_proto::ScheduleKeeper {
            plugin: "linear".into(),
            key: "triage".into(),
            name: "Linear".into(),
            new: true,
            ..Default::default()
        };
        let kept = Schedule {
            id: "linear:triage".into(),
            text: "Triage".into(),
            branching: Some(Branching::New { from: Base::Trunk }),
            gate: Some(Gate::NewCommits),
            paused: true,
            projects: vec![ProjectId("p1".into())],
            plugin: Some(keeper.clone()),
            ..Schedule::default()
        };
        let act = |on: &On, given: Value| Change::asked(on, serde_json::from_value(given).unwrap());
        let on_it = on(vec![kept.clone()]);
        let told = on_it.told_all(0);
        assert!(told.contains("managed by the Linear plugin") && told.contains("has not turned it on"), "{told}");
        let theirs = serde_json::json!({
            "action": "update", "id": "linear:triage", "paused": false, "agent": "Wren", "model": "opus"
        });
        let Ok(Change::Update { after, .. }) = act(&on_it, theirs) else { panic!("it is the person's to choose") };
        assert_eq!((&after.gate, &after.branching, after.paused), (&kept.gate, &kept.branching, false));
        let away = serde_json::json!({ "action": "update", "id": "linear:triage", "project": "" });
        let watching = on(vec![Schedule { paused: false, ..kept.clone() }]);
        let Ok(Change::Update { after, .. }) = act(&watching, away) else { panic!("its project is the person's") };
        assert!(after.paused && after.gate == kept.gate, "the person is shown that it turns off");
        let at_once = serde_json::json!({
            "action": "update", "id": "linear:triage", "project": "", "paused": false
        });
        assert!(act(&on_it, at_once).err().unwrap().to_string().contains("name one as `project`"));
        for refused in [
            serde_json::json!({ "action": "update", "id": "linear:triage", "request": "Else" }),
            serde_json::json!({ "action": "update", "id": "linear:triage", "paused": false, "time": "10:00" }),
            serde_json::json!({ "action": "remove", "id": "linear:triage" }),
        ] {
            let why = act(&on_it, refused).err().unwrap().to_string();
            assert!(why.contains("Linear plugin manages it"), "{why}");
        }

        let state =
            |state| Schedule { plugin: Some(icebow_proto::ScheduleKeeper { state, ..keeper.clone() }), ..kept.clone() };
        let start = serde_json::json!({ "action": "start", "id": "linear:triage" });
        assert!(act(&on(vec![state(KeeperState::Off)]), start).is_err());
        let remove = serde_json::json!({ "action": "remove", "id": "linear:triage" });
        assert!(act(&on(vec![state(KeeperState::Gone)]), remove).is_ok(), "nothing else removes what was left");
    }
}
