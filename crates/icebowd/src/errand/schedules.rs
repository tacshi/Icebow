//! What agents read and change of the schedules of this computer and of those paired with it.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use chrono::NaiveDate;
use icebow_proto::{
    AgentOffer, Base, Branching, Call, Choice, ChoiceKind, Chosen, Event, Gate, HourRange, Memory, Missed, OnMiss,
    OnOverlap, OptionKind, Project, ProjectId, Request, Schedule, ScheduleAct, ScheduleWords, SessionId, When,
    match_option_choice,
};
use serde_json::Value;

use super::{NO, Place, YES, brief, door_of, place, prompt_preview};
use crate::{
    agent::format_elapsed,
    attached,
    host::{Host, Screen},
    machine::time::now_ms,
};

/// How long another computer may take to say what is scheduled there, and to change it.
const READING: Duration = Duration::from_secs(12);
const CHANGING: Duration = Duration::from_secs(60);
/// How much of a request is told where several are listed, in characters.
const MOST_LISTED: usize = 300;

const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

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

    fn project(&self, wanted: &str) -> Result<ProjectId> {
        let path = |path: &str| path.trim_end_matches(['/', '\\']).to_owned();
        let exact = self.projects.iter().find(|it| it.id.0 == wanted || path(&it.path) == path(wanted));
        if let Some(found) = exact {
            return Ok(found.id.clone());
        }
        let named: Vec<_> = self.projects.iter().filter(|it| it.name.eq_ignore_ascii_case(wanted)).collect();
        match named.as_slice() {
            [only] => Ok(only.id.clone()),
            [] => {
                let known: Vec<&str> = self.projects.iter().map(|it| it.name.as_str()).collect();
                bail!("There is no project {wanted} on {}. There is: {}.", self.name, known.join(", "))
            }
            several => {
                let paths: Vec<&str> = several.iter().map(|it| it.path.as_str()).collect();
                bail!("Several projects on {} are called {wanted}. Name one by path: {}.", self.name, paths.join(", "))
            }
        }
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
        let said = |words: Option<String>| words.map(|it| it.trim().to_owned()).filter(|it| !it.is_empty());
        if let Some(title) = words.title {
            schedule.title = title.trim().to_owned();
        }
        match said(words.request) {
            Some(request) => schedule.text = request,
            None if is_new => bail!("A new schedule needs `request`: what each session is asked to do."),
            None => {}
        }
        let time_given = said(words.time);
        let once_given = said(words.once);
        if time_given.is_some() && once_given.is_some() {
            bail!("Pass either `time` (repeating) or `once` (one-shot), not both.");
        }
        if let Some(once) = once_given {
            if words.every_hours.is_some()
                || words.between.as_deref().is_some_and(|s| !s.trim().is_empty())
                || words.days.as_ref().is_some_and(|d| !d.is_empty())
            {
                bail!("A one-shot `once` schedule cannot use `days`, `every_hours`, or `between`.");
            }
            schedule.when = once_of(&once)?;
        } else {
            if let Some(time) = time_given {
                let (next_hour, next_minute) = time_of(&time)?;
                match &mut schedule.when {
                    When::Clock { hour, minute, every_hours, between, .. } => {
                        *hour = next_hour;
                        *minute = next_minute;
                        if next_hour.is_some() {
                            *every_hours = None;
                            *between = None;
                        }
                    }
                    When::Once { .. } => {
                        schedule.when = When::Clock {
                            days: Vec::new(),
                            hour: next_hour,
                            minute: next_minute,
                            every_hours: None,
                            between: None,
                        };
                    }
                    When::Unknown => bail!("Update Icebow on {} before changing this schedule.", self.name),
                }
            } else if is_new {
                bail!("A new schedule needs `time` (\"HH:MM\" or \":MM\") or `once` (\"YYYY-MM-DD HH:MM\").");
            }
            let wants_clock_edit = words.every_hours.is_some() || words.between.is_some() || words.days.is_some();
            if wants_clock_edit {
                let When::Clock { days, hour, every_hours, between, .. } = &mut schedule.when else {
                    bail!("Only repeating schedules can use `days`, `every_hours`, or `between`.");
                };
                if let Some(step) = words.every_hours {
                    if step == 1 {
                        *every_hours = None;
                    } else if (2..=12).contains(&step) {
                        if hour.is_some() {
                            bail!("Only hourly schedules (\":MM\") can use `every_hours`.");
                        }
                        *every_hours = Some(step);
                    } else {
                        bail!("Invalid `every_hours` `{step}`: use 1 (every hour) or 2..=12.");
                    }
                }
                if let Some(window) = words.between {
                    let trimmed = window.trim();
                    if trimmed.is_empty() {
                        *between = None;
                    } else {
                        if hour.is_some() {
                            bail!("Only hourly schedules (\":MM\") can use `between`.");
                        }
                        let parsed = between_of(trimmed)?;
                        *between = (!parsed.is_all_day()).then_some(parsed);
                    }
                }
                if let Some(wanted_days) = words.days {
                    *days = wanted_days.iter().map(|day| day_of(day)).collect::<Result<_>>()?;
                    days.sort_unstable();
                    days.dedup();
                }
            }
        }
        if let Some(project) = words.project {
            schedule.projects = match project.trim() {
                "" => Vec::new(),
                wanted => vec![self.project(wanted)?],
            };
        }
        match said(words.worktree).as_deref() {
            None => {}
            Some("share") => schedule.branching = None,
            Some("new") if schedule.projects.is_empty() => bail!("A worktree is of a project: name one as `project`."),
            Some("new") => schedule.branching = Some(Branching::New { from: Base::Trunk }),
            Some(other) => bail!("Unknown worktree `{other}` (use \"share\" or \"new\")."),
        }
        if schedule.projects.is_empty() {
            schedule.branching = None;
            if matches!(schedule.gate, Some(Gate::NewCommits)) {
                schedule.gate = None;
            }
        }
        if let Some(agent) = words.agent {
            let next_agent = match agent.trim() {
                "" => None,
                wanted => Some(self.agent(wanted)?),
            };
            if next_agent != schedule.agent {
                schedule.agent = next_agent;
                schedule.chosen.clear();
            }
        }
        if let Some(model) = words.model {
            self.set_option(&mut schedule, OptionKind::Model, "model", &model)?;
        }
        if let Some(effort) = words.effort {
            self.set_option(&mut schedule, OptionKind::Effort, "effort", &effort)?;
        }
        let gate_cmd = words.gate_command.map(|s| s.trim().to_owned());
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
        if let Some(ac) = words.on_ac_power {
            schedule.policy.on_ac_power = ac;
        }
        if let Some(mins) = words.skip_if_late_mins {
            if mins == 0 {
                schedule.policy.on_miss = OnMiss::RunOnce;
            } else if mins <= 1440 {
                schedule.policy.on_miss = OnMiss::SkipIfLate { mins };
            } else {
                bail!("Invalid `skip_if_late_mins` `{mins}`: use 0 (run on wake) or 1..=1440.");
            }
        }
        match words.on_overlap.as_deref().map(str::trim) {
            None => {}
            Some("" | "skip") => schedule.policy.on_overlap = OnOverlap::Skip,
            Some("cancel_previous") => schedule.policy.on_overlap = OnOverlap::CancelPrevious,
            Some(other) => bail!("Unknown `on_overlap` `{other}` (use \"skip\" or \"cancel_previous\")."),
        }
        if let Some(mins) = words.max_mins {
            if mins == 0 {
                schedule.policy.max_mins = None;
            } else if mins <= 1440 {
                schedule.policy.max_mins = Some(mins);
            } else {
                bail!("Invalid `max_mins` `{mins}`: use 0 (no limit) or 1..=1440.");
            }
        }
        if let Some(quiet) = words.quiet_when_clear {
            schedule.policy.quiet_when_clear = quiet;
        }
        match words.memory.as_deref().map(str::trim) {
            None => {}
            Some("" | "fresh") => schedule.policy.memory = Memory::Fresh,
            Some("last_summary") => schedule.policy.memory = Memory::LastSummary,
            Some(other) => bail!("Unknown `memory` `{other}` (use \"fresh\" or \"last_summary\")."),
        }
        schedule.paused = words.paused.unwrap_or(schedule.paused);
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
        let mut parts = vec![when(&schedule.when)];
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

/// The hour, none for every hour, and the minute that `time` says.
fn time_of(time: &str) -> Result<(Option<u8>, u8)> {
    let read = || {
        let (hour, minute) = time.split_once(':')?;
        let hour = match hour {
            "" => None,
            hour => Some(hour.parse().ok().filter(|hour| *hour < 24)?),
        };
        Some((hour, minute.parse().ok().filter(|minute| *minute < 60)?))
    };
    read().with_context(|| format!("There is no time {time}: use \"HH:MM\" (24-hour), or \":MM\" for every hour."))
}

fn parse_hour_bound(raw: &str, max: u8) -> Option<u8> {
    let raw = raw.trim();
    if let Some((h, m)) = raw.split_once(':') {
        if m.trim() != "00" {
            return None;
        }
        return h.trim().parse::<u8>().ok().filter(|&v| v <= max);
    }
    raw.parse::<u8>().ok().filter(|&v| v <= max)
}

fn between_of(raw: &str) -> Result<HourRange> {
    let read = || {
        let (a, b) = raw.split_once('-').or_else(|| raw.split_once('\u{2013}'))?;
        let start = parse_hour_bound(a, 23)?;
        let end = parse_hour_bound(b, 24)?;
        let range = HourRange { start, end };
        range.is_valid().then_some(range)
    };
    read().with_context(|| {
        format!("There is no active-hours window `{raw}`: use whole 24-hour bounds like \"09:00-18:00\".")
    })
}

fn day_of(wanted: &str) -> Result<u8> {
    let wanted = wanted.trim();
    let is = |day: &str| day.eq_ignore_ascii_case(wanted) || day[..3].eq_ignore_ascii_case(wanted);
    let found = DAYS.iter().position(|day| is(day)).and_then(|at| u8::try_from(at).ok());
    found.with_context(|| format!("There is no day {wanted}: use mon, tue, wed, thu, fri, sat or sun."))
}

fn once_of(raw: &str) -> Result<When> {
    let read = || {
        let (date_str, time_str) = raw.trim().split_once(' ').or_else(|| raw.trim().split_once('T'))?;
        let mut date_parts = date_str.trim().split('-');
        let year = date_parts.next()?.parse::<i32>().ok()?;
        let month = date_parts.next()?.parse::<u8>().ok()?;
        let day = date_parts.next()?.parse::<u8>().ok()?;
        if date_parts.next().is_some() {
            return None;
        }
        NaiveDate::from_ymd_opt(year, u32::from(month), u32::from(day))?;
        let (hour_str, min_str) = time_str.trim().split_once(':')?;
        let hour = hour_str.parse::<u8>().ok().filter(|&h| h < 24)?;
        let minute = min_str.parse::<u8>().ok().filter(|&m| m < 60)?;
        Some(When::Once { year, month, day, hour, minute })
    };
    read().with_context(|| {
        format!("There is no one-shot date and time `{raw}`: use \"YYYY-MM-DD HH:MM\" (24-hour, host local clock).")
    })
}

fn when(when: &When) -> String {
    match when {
        When::Once { year, month, day, hour, minute } => {
            format!("once on {year:04}-{month:02}-{day:02} at {hour:02}:{minute:02}")
        }
        When::Unknown => "on a schedule from a newer Icebow".to_owned(),
        When::Clock { days, hour, minute, every_hours, between } => {
            let days_label = match days.as_slice() {
                [] => "every day".to_owned(),
                [0, 1, 2, 3, 4] => "every weekday".to_owned(),
                days => {
                    let names: Vec<String> = days
                        .iter()
                        .filter_map(|day| DAYS.get(usize::from(*day)))
                        .map(|day| (*day).to_owned())
                        .collect();
                    format!("every {}", attached::listed(&names))
                }
            };
            match hour {
                Some(hour) => format!("{days_label} at {hour:02}:{minute:02}"),
                None => {
                    let step = match every_hours {
                        Some(n) if *n > 1 => format!("every {n} hours"),
                        _ => "every hour".to_owned(),
                    };
                    let window =
                        between.map(|r| format!(" between {:02}:00 and {:02}:00", r.start, r.end)).unwrap_or_default();
                    if days.is_empty() {
                        format!("{step} at :{minute:02}{window}")
                    } else {
                        format!("{days_label}, {step} at :{minute:02}{window}")
                    }
                }
            }
        }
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
                Self::Update { before, after: Box::new(after) }
            }
            ScheduleAct::Remove { id } => Self::Remove(on.one(&id)?.clone()),
            ScheduleAct::Start { id } => Self::Start(on.one(&id)?.clone()),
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
                let step = format!("Scheduled {}: {}", when(&one.when), one.text);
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

/// Asks the person of `session`, for up to `wait` seconds. Says why not when they do not allow it.
async fn refused(host: &Host, session: &SessionId, request: Request, wait: u64) -> Result<Option<String>> {
    struct Pending<'a>(&'a Host, &'a SessionId, String);
    impl Drop for Pending<'_> {
        fn drop(&mut self) {
            let _ = self.0.expire_approval(self.1, &self.2);
        }
    }
    let pending = Pending(host, session, request.id.clone());
    let mut answered = host.raise(session, request)?;
    let answer = match tokio::time::timeout(Duration::from_secs(wait), &mut answered).await {
        Ok(answer) => answer,
        Err(_) if host.expire_approval(session, &pending.2)? => {
            return Ok(Some(format!("The person did not answer within {wait} seconds. No schedule was changed.")));
        }
        // They answered just then.
        Err(_) => answered.await,
    };
    Ok(match answer.as_deref() {
        Ok(YES) if host.was_stopped(session) => {
            Some("The session that asked was stopped. No schedule was changed.".to_owned())
        }
        Ok(YES) => None,
        Ok(_) => Some("The person said no. No schedule was changed.".to_owned()),
        Err(_) => Some("The session ended before the person answered. No schedule was changed.".to_owned()),
    })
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
    if let Some(why) = refused(host, session, change.request(&on), wait).await? {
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
}
