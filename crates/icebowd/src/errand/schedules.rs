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
    AgentOffer, Base, Branching, Call, Choice, ChoiceKind, Event, Missed, Project, ProjectId, Request, Schedule,
    ScheduleAct, ScheduleWords, SessionId, Times,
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

    /// `before` with what `words` says of it changed.
    fn worded(&self, before: &Schedule, words: ScheduleWords) -> Result<Schedule> {
        let is_new = before.id.is_empty();
        let mut schedule = before.clone();
        let said = |words: Option<String>| words.map(|it| it.trim().to_owned()).filter(|it| !it.is_empty());
        match said(words.request) {
            Some(request) => schedule.text = request,
            None if is_new => bail!("A new schedule needs `request`: what each session is asked to do."),
            None => {}
        }
        match said(words.time) {
            Some(time) => (schedule.times.hour, schedule.times.minute) = time_of(&time)?,
            None if is_new => bail!("A new schedule needs `time`: \"HH:MM\" once a day, or \":MM\" every hour."),
            None => {}
        }
        if let Some(days) = words.days {
            schedule.times.days = days.iter().map(|day| day_of(day)).collect::<Result<_>>()?;
            schedule.times.days.sort_unstable();
            schedule.times.days.dedup();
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
        }
        if let Some(agent) = words.agent {
            schedule.agent = match agent.trim() {
                "" => None,
                wanted => Some(self.agent(wanted)?),
            };
        }
        schedule.paused = words.paused.unwrap_or(schedule.paused);
        Ok(schedule)
    }

    /// When and where it runs, on one line.
    fn about(&self, schedule: &Schedule) -> String {
        let mut parts = vec![when(&schedule.times)];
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
            parts.push(format!("with {name}"));
        }
        if schedule.paused {
            parts.push("paused".to_owned());
        }
        parts.join(", ")
    }

    /// The schedule for an agent, with at most `most` characters of its request.
    fn told(&self, schedule: &Schedule, now: u64, most: usize) -> String {
        let mut head = format!("{}: {}", schedule.id, self.about(schedule));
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

fn day_of(wanted: &str) -> Result<u8> {
    let wanted = wanted.trim();
    let is = |day: &str| day.eq_ignore_ascii_case(wanted) || day[..3].eq_ignore_ascii_case(wanted);
    let found = DAYS.iter().position(|day| is(day)).and_then(|at| u8::try_from(at).ok());
    found.with_context(|| format!("There is no day {wanted}: use mon, tue, wed, thu, fri, sat or sun."))
}

fn when(times: &Times) -> String {
    let days = match times.days.as_slice() {
        [] => "every day".to_owned(),
        [0, 1, 2, 3, 4] => "every weekday".to_owned(),
        days => {
            let names: Vec<String> =
                days.iter().filter_map(|day| DAYS.get(usize::from(*day))).map(|day| (*day).to_owned()).collect();
            format!("every {}", attached::listed(&names))
        }
    };
    match times.hour {
        Some(hour) => format!("{days} at {hour:02}:{:02}", times.minute),
        None if times.days.is_empty() => format!("every hour at :{:02}", times.minute),
        None => format!("{days}, every hour at :{:02}", times.minute),
    }
}

/// `schedule` as a person or an agent wrote it, without what its host says of how it goes.
fn as_written(schedule: &Schedule) -> Schedule {
    Schedule { next_ms: None, begun_ms: None, session: None, missed: None, ..schedule.clone() }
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
        let mut about = capital(on.about(schedule));
        if let Self::Update { before, .. } = self
            && on.about(before) != on.about(schedule)
        {
            about.push_str(&format!("\nIt was: {}", on.about(before)));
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
                let step = format!("Scheduled {}: {}", when(&one.times), one.text);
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
    use super::*;

    const HOUR: u64 = 3_600_000;

    fn on(schedules: Vec<Schedule>) -> On {
        let project = |id: &str, name: &str, path: &str| {
            let known = serde_json::json!({ "id": id, "name": name, "path": path });
            serde_json::from_value(known).unwrap()
        };
        let agent = |id: &str, name: &str, disabled| AgentOffer {
            id: id.into(),
            name: name.into(),
            found: true,
            disabled,
            ..AgentOffer::default()
        };
        On {
            place: Place::Here,
            name: "this computer".into(),
            agents: vec![agent("wren-acp", "Wren", false), agent("quill-acp", "Quill", true)],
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
            "request": " Look for new failures ", "time": "9:30", "days": ["fri", "Monday", "fri"],
            "project": "tides", "worktree": "new", "agent": "@wren"
        });
        let made = on.worded(&Schedule::default(), words(given)).unwrap();
        assert_eq!(made.text, "Look for new failures");
        assert_eq!(made.times, Times { days: vec![0, 4], hour: Some(9), minute: 30 });
        assert_eq!(
            (made.projects.as_slice(), made.agent.as_deref()),
            (&[ProjectId("p1".into())][..], Some("wren-acp"))
        );
        assert_eq!(on.about(&made), "every Monday and Friday at 09:30, in Tides, on a branch of its own, with Wren");

        let kept = Schedule { id: "a1".into(), ..made };
        let paused = on.worded(&kept, words(serde_json::json!({ "paused": true, "time": "", "request": "" }))).unwrap();
        assert_eq!(paused, Schedule { paused: true, ..kept.clone() });
        let cleared = serde_json::json!({ "project": "", "agent": "", "days": [], "time": ":05" });
        let cleared = on.worded(&kept, words(cleared)).unwrap();
        assert_eq!((cleared.branching.as_ref(), cleared.agent.as_ref()), (None, None), "a branch is of a project");
        assert_eq!(on.about(&cleared), "every hour at :05, in no project");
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
            text: "x".repeat(MOST_LISTED + 1),
            times: Times { days: vec![0, 1, 2, 3, 4], hour: Some(7), minute: 5 },
            next_ms: Some(now + 3 * HOUR),
            begun_ms: Some(now - 21 * HOUR),
            session: Some(SessionId("w1".into())),
            missed: Some(Missed::StillGoing),
            ..Schedule::default()
        };
        let on = on(vec![one.clone()]);
        let told = on.told_all(now);
        assert!(told.contains("- a1: every weekday at 07:05, in no project, next in 3h\n  Last began w1, 21h ago."));
        assert!(told.contains("still going") && told.contains("cut short"), "{told}");
        assert!(on.told(&one, now, usize::MAX).ends_with(&one.text));
        assert!(on.one("b2").unwrap_err().to_string().contains("no schedule b2"));
    }

    #[test]
    fn the_person_is_shown_when_it_runs_what_it_does_and_what_it_was() {
        let before = Schedule {
            id: "a1".into(),
            text: "Look for new failures".into(),
            times: Times { hour: Some(9), ..Times::default() },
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
        assert!(act(serde_json::json!({ "action": "update", "id": "a1", "time": "09:00" })).is_err());
    }
}
