mod folders;
mod follow;
pub(crate) mod job;
mod launch;
pub(crate) mod moving;
pub(crate) mod schedules;
pub(crate) mod settings;
mod survey;

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_client::{Client, SubscribeMode};
use icebow_proto::{
    AGENT_AUTO, AgentModelChoice, Asker, Branching, Choice, ChoiceKind, Chosen, Computer, Errand, ErrandOffer,
    ErrandState, HostId, HostSettings, RemoteJob, Request, RequestDetail, Saying, SessionId, SessionMove,
    SessionSummary, StartMode, THIS_COMPUTER, TeamStart, TeamTask, TeamTaskStatus,
};
use tokio::sync::{Notify, broadcast, mpsc, watch};

pub(crate) use job::AskedJob;
use launch::Launch;
pub(crate) use survey::{here as here_described, list_agents, survey};

use crate::{
    agent::{routing, waits_for},
    host::{Awaited, Change, Host, MOST_HOPS, Reply, Tallied, wait_user_steer},
};

const REACH: Duration = Duration::from_secs(20);
/// How many moves of a session are followed to where it is now.
const MOST_MOVES: usize = 4;
const STEP: usize = 140;
const PROMPT_PREVIEW_CHARS: usize = 220;
const PROMPT_PREVIEW_LINES: usize = 3;

const YES: &str = "ask";
const ALWAYS: &str = "always";
const NO: &str = "no";

/// Whether `session` went on at another computer, and what is left of it is a copy.
fn is_copy(session: &SessionSummary) -> bool {
    session.moving.as_ref().is_some_and(SessionMove::is_copy)
}

fn over(state: ErrandState) -> bool {
    matches!(state, ErrandState::Done | ErrandState::Refused | ErrandState::Failed)
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Asked {
    pub computer: String,
    pub capability: Option<String>,
    pub to: Option<SessionId>,
    pub folders: Vec<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub chosen: Vec<Chosen>,
    pub branching: Option<Branching>,
    pub report: bool,
    /// The team's task a new session is to do.
    pub task: Option<u32>,
    pub mode: StartMode,
    pub no_folders: bool,
    pub text: String,
}

#[derive(Debug, Clone)]
pub(super) enum Place {
    Here,
    There(Computer),
}

#[derive(Debug, Clone)]
pub(super) struct Aim {
    pub(super) place: Place,
    pub(super) auto_computer: bool,
    pub(super) auto_locate_session: bool,
    pub(super) capability: Option<String>,
    pub(super) computer: String,
    pub(super) to: Option<SessionId>,
    pub(super) title: String,
    pub(super) folders: Vec<String>,
    pub(super) agent: Option<String>,
    pub(super) agent_name: String,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) chosen: Vec<Chosen>,
    pub(super) branching: Option<Branching>,
    pub(super) model_name: String,
    pub(super) effort_name: String,
    pub(super) swapped_from: String,
    pub(super) asked_text: String,
    pub(super) task: Option<u32>,
    pub(super) mode: StartMode,
    pub(super) no_folders: bool,
}

fn folder_name(path: &str) -> &str {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().filter(|name| !name.is_empty()).unwrap_or(path)
}

impl Aim {
    fn rule(&self) -> HostId {
        match &self.place {
            Place::Here => HostId(THIS_COMPUTER.to_owned()),
            Place::There(computer) => computer.id.clone(),
        }
    }

    fn called(&self) -> String {
        let title = format!("\u{201c}{}\u{201d}", brief(&self.title));
        match (&self.place, &self.to) {
            (Place::There(_), None) => self.computer.clone(),
            (Place::Here, None) if self.mode.is_new_team() => "a new team".to_owned(),
            (Place::Here, None) => "a new session".to_owned(),
            (Place::Here, Some(_)) => title,
            (Place::There(_), Some(_)) => format!("{title} on {}", self.computer),
        }
    }

    fn within(&self) -> String {
        let mut within = String::new();
        if !self.folders.is_empty() {
            let names: Vec<String> = self.folders.iter().map(|folder| folder_name(folder).to_owned()).collect();
            within.push_str(&format!(" in {}", crate::attached::listed(&names)));
        }
        let agent = self.resolved_agent_name();
        if self.agent.is_some() && !agent.trim().is_empty() {
            within.push_str(&format!(" with {}", agent.trim()));
        }
        within
    }

    fn resolved_agent_name(&self) -> String {
        if !self.agent_name.is_empty() { self.agent_name.clone() } else { self.agent.clone().unwrap_or_default() }
    }

    fn question(&self) -> String {
        match (&self.place, &self.to, self.mode) {
            (Place::Here, None, StartMode::NewTeam) => {
                format!("Start a new team on this computer{} to do this?", self.within())
            }
            (Place::There(_), None, StartMode::NewTeam) => {
                format!("Start a new team on {}{} to do this?", self.computer, self.within())
            }
            (Place::Here, None, _) => format!("Start a session on this computer{} to do this?", self.within()),
            (Place::There(_), None, _) => format!("Ask {}{} to do this?", self.computer, self.within()),
            (_, Some(_), _) => format!("Pass this to {}?", self.called()),
        }
    }

    fn always(&self) -> String {
        match &self.place {
            Place::Here => {
                "Yes, and let agents here start and message sessions on this computer without asking you".to_owned()
            }
            Place::There(to) => {
                format!("Yes, and let agents on this computer ask {} without asking you first", to.name)
            }
        }
    }

    fn asked(&self, text: &str) -> String {
        match (&self.place, &self.to, self.mode) {
            (Place::There(_), None, StartMode::NewTeam) => {
                format!("Started a new team on {}: {}", self.computer, brief(text))
            }
            (Place::Here, None, StartMode::NewTeam) => format!("Started a new team: {}", brief(text)),
            (Place::There(_), None, StartMode::Standalone) => {
                format!("Started a session on {}: {}", self.computer, brief(text))
            }
            (Place::There(_), None, StartMode::Teammate) => format!("Asked {}: {}", self.computer, brief(text)),
            (Place::Here, None, _) => format!("Started a session: {}", brief(text)),
            (_, Some(_), _) => format!("Passed to {}: {}", self.called(), brief(text)),
        }
    }

    fn finished(&self, says: &str) -> String {
        let who = match (&self.place, &self.to) {
            (Place::Here, None) => "The new session".to_owned(),
            _ => self.called(),
        };
        format!("{who} finished: {}", brief(says))
    }

    fn door(&self, host: &Host) -> icebow_client::Host {
        match &self.place {
            Place::Here => icebow_client::Host::Here(host.home().to_path_buf()),
            Place::There(to) => door_of(host, to),
        }
    }

    /// Aims at where its session went on, as the copy it left where this aimed at says.
    fn goes_on(&mut self, host: &Host, entry: &Entry, moved: &SessionMove) -> Result<()> {
        self.place = if icebow_link::own_host(host.home()).as_ref() == Some(&moved.host) {
            self.computer = host.name().unwrap_or_else(|| "this computer".to_owned());
            Place::Here
        } else {
            let there = host.computers().into_iter().find(|computer| computer.id == moved.host);
            let there = there.with_context(|| {
                format!(
                    "That session went on at {}, which is not paired with this computer. Pair the two to reach it.",
                    moved.computer
                )
            })?;
            self.computer = there.name.clone();
            Place::There(there)
        };
        entry.here.store(matches!(self.place, Place::Here), Ordering::Release);
        entry.now.send_modify(|errand| errand.computer = self.computer.clone());
        Ok(())
    }
}

fn door_of(host: &Host, to: &Computer) -> icebow_client::Host {
    let folder = icebow_link::other(host.home(), &to.id);
    let name = host.name().unwrap_or_else(|| "Another computer".to_owned());
    icebow_client::Host::Linked { home: folder, code: None, name }
}

pub(super) struct Entry {
    pub(super) session: SessionId,
    pub(super) here: AtomicBool,
    pub(super) now: watch::Sender<Errand>,
    pub(super) awaited: Arc<Awaited>,
}

impl Entry {
    fn stands(&self, state: ErrandState, says: impl Into<String>) {
        let says = says.into();
        self.now.send_modify(|errand| {
            errand.state = state;
            errand.says = says;
        });
        if over(state) {
            let answer = self.now.borrow().answer.clone().unwrap_or_default();
            self.awaited.ended((state == ErrandState::Done).then_some(answer.as_str()));
        }
    }
}

struct RouteGuard {
    in_flight: Arc<Mutex<HashMap<String, (String, String)>>>,
    errand_id: String,
    computer_key: String,
}

impl RouteGuard {
    fn update_agent(&self, agent_name: &str) {
        let key = agent_name.trim().to_ascii_lowercase();
        if key.is_empty() {
            return;
        }
        let mut map = self.in_flight.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = map.get_mut(&self.errand_id) {
            *entry = (self.computer_key.clone(), key);
        }
    }
}

impl Drop for RouteGuard {
    fn drop(&mut self) {
        self.in_flight.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.errand_id);
    }
}

/// The tasks that sessions here are starting a session for, or have one working on.
type Handing = Arc<Mutex<HashSet<(SessionId, u32)>>>;

/// Keeps a session from handing out the same task twice at once.
struct HandingGuard {
    handing: Handing,
    of: (SessionId, u32),
}

impl HandingGuard {
    fn new(handing: &Handing, session: &SessionId, task: u32) -> Result<Self> {
        let of = (session.clone(), task);
        if !handing.lock().unwrap_or_else(|p| p.into_inner()).insert(of.clone()) {
            bail!("You started a session for task {task} already.")
        }
        Ok(Self { handing: handing.clone(), of })
    }
}

impl Drop for HandingGuard {
    fn drop(&mut self) {
        self.handing.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.of);
    }
}

/// What is kept for an errand while it is on its way.
struct Kept {
    _handing: Option<HandingGuard>,
    /// The place of a new session in the team, until it has joined that.
    place: Option<Tallied>,
}

#[derive(Default)]
pub(crate) struct Errands {
    all: Mutex<HashMap<String, Arc<Entry>>>,
    jobs: Mutex<HashMap<String, Arc<job::JobEntry>>>,
    in_flight: Arc<Mutex<HashMap<String, (String, String)>>>,
    handing: Handing,
    made: AtomicU64,
}

fn named(computers: Vec<Computer>, wanted: &str) -> Result<Computer> {
    let wanted = wanted.trim();
    let names: Vec<String> = computers.iter().map(|computer| computer.name.clone()).collect();
    let is = |computer: &Computer| computer.id.0 == wanted || computer.name.trim().eq_ignore_ascii_case(wanted);
    match computers.into_iter().find(is) {
        Some(found) => Ok(found),
        None if names.is_empty() => bail!("No other computer is paired with this one."),
        None => bail!("No computer called {wanted} is paired with this one. There is: {}.", names.join(", ")),
    }
}

fn place(own: Option<&str>, computers: Vec<Computer>, wanted: &str) -> Result<Place> {
    let wanted = wanted.trim();
    let is_own = own.is_some_and(|own| own.trim().eq_ignore_ascii_case(wanted));
    if wanted.is_empty()
        || wanted.eq_ignore_ascii_case("here")
        || wanted.eq_ignore_ascii_case("this computer")
        || is_own
    {
        return Ok(Place::Here);
    }
    named(computers, wanted).map(Place::There)
}

fn brief(text: &str) -> String {
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= STEP {
        return one;
    }
    let cut: String = one.chars().take(STEP).collect();
    format!("{}\u{2026}", cut.rsplit_once(' ').map_or(cut.as_str(), |(kept, _)| kept))
}

/// Asks the person of `session`, for up to `wait` seconds. Says why not when they do not allow it, and
/// that `nothing` came of it.
async fn refused(
    host: &Host,
    session: &SessionId,
    request: Request,
    wait: u64,
    nothing: &str,
) -> Result<Option<String>> {
    Ok(chosen(host, session, request, wait, nothing).await?.err())
}

/// As [`refused`], and with which of [`YES`] and [`ALWAYS`] the person chose where they allow it.
async fn chosen(
    host: &Host,
    session: &SessionId,
    request: Request,
    wait: u64,
    nothing: &str,
) -> Result<std::result::Result<String, String>> {
    Ok(match host.ask_person(session, request, Duration::from_secs(wait)).await? {
        Reply::Chose(choice) if choice == YES || choice == ALWAYS => match host.was_stopped(session) {
            true => Err(format!("The session that asked was stopped. {nothing}")),
            false => Ok(choice),
        },
        Reply::Chose(_) => Err(format!("The person said no. {nothing}")),
        Reply::Expired => Err(format!("The person did not answer within {wait} seconds. {nothing}")),
        Reply::Ended => Err(format!("The session ended before the person answered. {nothing}")),
    })
}

fn prompt_preview(text: &str) -> (String, Vec<RequestDetail>) {
    let line_count = text.lines().count();
    let char_count = text.chars().count();
    if line_count <= PROMPT_PREVIEW_LINES && char_count <= PROMPT_PREVIEW_CHARS {
        return (text.to_owned(), Vec::new());
    }
    let mut preview = text.lines().take(PROMPT_PREVIEW_LINES).collect::<Vec<_>>().join("\n");
    if preview.chars().count() > PROMPT_PREVIEW_CHARS {
        let cut: String = preview.chars().take(PROMPT_PREVIEW_CHARS).collect();
        preview = cut.rsplit_once(' ').map_or(cut.as_str(), |(kept, _)| kept).to_owned();
    }
    preview.push('\u{2026}');
    let detail = RequestDetail { label: format!("Full prompt ({line_count} lines)"), text: text.to_owned() };
    (preview, vec![detail])
}

/// What a session started for `task` is asked, which is `text` with what it needs to know of the
/// task. `marks` is whether it can change tasks itself, which an older Icebow has no way to.
fn for_task(text: &str, task: &TeamTask, marks: bool) -> String {
    let TeamTask { id, title, details, status, .. } = task;
    let details = if details.is_empty() { String::new() } else { format!("\n{details}") };
    if *status == TeamTaskStatus::Review {
        let end = if marks {
            format!(
                "post your review on the `board` and update task {id} with the `board` tool \
                 (action \"task\", task {id}) if appropriate."
            )
        } else {
            format!("post your review in your answer: the session that assigned task {id} updates the board.")
        };
        return format!(
            "{text}\n\nThis is task {id} on your team's board (currently in review), and you are reviewing it: \
             {title}{details}\nOnce your review is finished, {end}"
        );
    }
    let end = if marks {
        format!("mark it done with the `board` tool: action \"task\", task {id}, status \"done\".")
    } else {
        format!("say so in your answer: the session that gave you task {id} marks it done.")
    };
    format!(
        "{text}\n\nThis is task {id} on your team's board, and it is yours: {title}{details}\nOnce it is finished, {end}"
    )
}

fn request(errand: &str, aim: &Aim, text: &str, offer: Option<ErrandOffer>, include_always: bool) -> Request {
    let choice = |id: &str, name: String, kind| Choice { id: id.to_owned(), name, kind };
    let (what, details) = if offer.is_some() { prompt_preview(text) } else { (text.to_owned(), Vec::new()) };
    let mut choices = vec![choice(YES, "Yes".to_owned(), ChoiceKind::AllowOnce)];
    if include_always {
        choices.push(choice(ALWAYS, aim.always(), ChoiceKind::AllowAlways));
    }
    choices.push(choice(NO, "No".to_owned(), ChoiceKind::RejectOnce));
    Request {
        id: format!("errand-{errand}"),
        title: aim.question(),
        what: Some(what),
        choices,
        plan: None,
        questions: Vec::new(),
        details,
        errand: offer,
        url: None,
    }
}

struct ApprovalOutcome {
    asked_person: bool,
    overrode_agent: bool,
}

async fn allowed(
    host: &Host,
    entry: &Entry,
    aim: &mut Aim,
    text: &str,
    launch: Option<&Launch>,
    models: AgentModelChoice,
) -> Result<ApprovalOutcome, String> {
    let rule = aim.rule();
    let is_unasked = host.unasked(&rule);
    let reason = launch.and_then(|l| l.pause_reason(models));
    let guarded = reason.is_some() || (models == AgentModelChoice::PersonPicks && launch.is_some());
    // Triggers 1 to 5, of which the last four are guardrails that "Always" cannot lift:
    // - Trigger 1: computer is not auto-allowed (`!is_unasked`).
    // - Trigger 2: guardrail is "My defaults only" and agent requested a non-default model/option.
    // - Trigger 3: requested model's quota pool is running low (<= 15%).
    // - Trigger 4: guardrail is "Let me pick" and a new session is started.
    // - Trigger 5: target provider is set to "Ask" in Settings -> Teams.
    if is_unasked && !guarded {
        return Ok(ApprovalOutcome { asked_person: false, overrode_agent: false });
    }
    let id = entry.now.borrow().id.clone();
    let called = aim.called();
    let offer = launch.map(|l| l.offer(aim, reason.clone().unwrap_or_default()));
    let include_always = !is_unasked && !guarded;
    let answered = host
        .raise_with_overrides(&entry.session, request(&id, aim, text, offer, include_always))
        .map_err(|why| format!("The person could not be asked, so nothing was passed to {called}: {why}"))?;
    let changed_agent = |override_agent: Option<&str>| {
        override_agent
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .is_some_and(|a| launch.is_none_or(|l| !l.agent_id().eq_ignore_ascii_case(a)))
    };
    match answered.await {
        Ok(reply) if reply.choice == YES => {
            let overrode_agent = changed_agent(reply.override_agent.as_deref());
            launch::apply_override(aim, launch, reply.override_agent, reply.override_chosen);
            Ok(ApprovalOutcome { asked_person: true, overrode_agent })
        }
        Ok(reply) if reply.choice == ALWAYS => {
            let _ = host.set_unasked(&rule, true);
            let overrode_agent = changed_agent(reply.override_agent.as_deref());
            launch::apply_override(aim, launch, reply.override_agent, reply.override_chosen);
            Ok(ApprovalOutcome { asked_person: true, overrode_agent })
        }
        Ok(_) => Err(format!("The person said no: nothing was passed to {called}.")),
        Err(_) => Err(format!("The session ended before the person answered: nothing was passed to {called}.")),
    }
}

/// Revalidates team roster grants and global access policy immediately before starting a new
/// session, fetching fresh target settings via `fetch_remote` for remote computers instead of
/// reusing a stale pre-approval snapshot.
#[allow(clippy::too_many_arguments)]
async fn revalidate_before_launch<F, Fut>(
    place: &Place,
    launch: Option<&Launch>,
    host: &Arc<Host>,
    session: &SessionId,
    detached: bool,
    asked_person: bool,
    fetch_remote: F,
) -> Result<()>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<HostSettings>>,
{
    let Some(launch) = launch else { return Ok(()) };
    let fresh_settings = match place {
        Place::Here => host.settings(),
        Place::There(_) => fetch_remote().await?,
    };
    let fresh_team_allowed = if !detached { host.team_allowed_agents(session).await } else { HashSet::new() };
    let fresh_caller_access = host.team_access_map();
    launch::revalidate_prelaunch_access(
        Some(launch),
        &fresh_settings,
        &fresh_caller_access,
        &fresh_team_allowed,
        asked_person,
    )
}

async fn run(
    host: Arc<Host>,
    entry: Arc<Entry>,
    in_flight: Arc<Mutex<HashMap<String, (String, String)>>>,
    mut aim: Aim,
    text: String,
    from: Asker,
    mut kept: Kept,
) {
    let _tracking = host.track_errand(&entry.session);
    let failed = |why: anyhow::Error| {
        let why = format!("{why:#}");
        host.step(&entry.session, &brief(&why));
        entry.stands(ErrandState::Failed, why);
    };
    if let Some(place) = &kept.place
        && let Err(why) = host.check_team_place(&entry.session, place).await
    {
        return failed(why);
    }
    let task = match aim.task {
        Some(id) => match host.task_to_hand(&entry.session, id).await {
            Ok(task) => Some(task),
            Err(why) => return failed(why),
        },
        None => None,
    };
    let team_allowed = if aim.to.is_none() && !aim.mode.is_detached() {
        host.team_allowed_agents(&entry.session).await
    } else {
        HashSet::new()
    };
    let mut surveyed_load: Option<HashMap<String, usize>> = None;
    if aim.auto_computer {
        entry.stands(ErrandState::Reaching, "Selecting the best computer.".to_owned());
        let inherited = match folders::inherited_projects_for_auto(&host, &entry.session, &aim) {
            Ok(projects) => projects,
            Err(why) => return failed(why),
        };
        let mut computers = match survey::survey(&host, None).await {
            Ok(all) => all,
            Err(why) => return failed(why),
        };
        let caller_access = host.team_access_map();
        launch::apply_survey_team_access(&mut computers, aim.agent.as_deref(), &caller_access, &team_allowed);
        let folders::FilteredComputers { eligible: computers, remote_folders, skipped } =
            match folders::filter_computers_for_projects(computers, &inherited) {
                Ok(filtered) => filtered,
                Err(why) => return failed(why),
            };
        let in_flight_counts: HashMap<String, usize> = {
            let guard = in_flight.lock().unwrap_or_else(|p| p.into_inner());
            let mut counts = HashMap::new();
            for (comp, _) in guard.values() {
                *counts.entry(comp.clone()).or_insert(0) += 1;
            }
            counts
        };
        let route = match routing::rank_computers_with_in_flight(
            &computers,
            aim.capability.as_deref(),
            aim.agent.as_deref(),
            &aim.folders,
            &in_flight_counts,
        ) {
            Ok(route) => route,
            Err(why) if !skipped.is_empty() => {
                let names: Vec<&str> = inherited.iter().map(|p| p.name.as_str()).collect();
                return failed(anyhow::anyhow!(
                    "{why:#} (Skipped computers without {}: {}.)",
                    names.join(", "),
                    skipped.join(", ")
                ));
            }
            Err(why) => return failed(why),
        };
        let own = host.name();
        let resolved_place = if route.here {
            Place::Here
        } else {
            if let Some(paths) = remote_folders.get(&route.name) {
                aim.folders = paths.clone();
            }
            match place(own.as_deref(), host.computers(), &route.name) {
                Ok(p) => p,
                Err(why) => return failed(why),
            }
        };
        aim.place = resolved_place;
        aim.computer = route.name.clone();
        surveyed_load = Some(route.active_load);
        entry.here.store(matches!(aim.place, Place::Here), Ordering::Release);
        entry.now.send_modify(|errand| errand.computer = aim.computer.clone());
        host.step(&entry.session, &format!("Selected {} ({})", route.name, route.reason));
    } else if aim.auto_locate_session
        && let Some(target_session) = aim.to.clone()
    {
        entry.stands(ErrandState::Reaching, format!("Locating session {}.", target_session.0));
        let computers = match survey::survey(&host, None).await {
            Ok(all) => all,
            Err(why) => return failed(why),
        };
        let matches: Vec<_> = computers
            .iter()
            .filter(|comp| comp.sessions.iter().any(|s| s.id == target_session && !is_copy(s)))
            .collect();
        match matches.as_slice() {
            [found] => {
                let own = host.name();
                let resolved_place = if found.here {
                    Place::Here
                } else {
                    match place(own.as_deref(), host.computers(), &found.name) {
                        Ok(p) => p,
                        Err(why) => return failed(why),
                    }
                };
                aim.place = resolved_place;
                aim.computer = found.name.clone();
                entry.here.store(matches!(aim.place, Place::Here), Ordering::Release);
                entry.now.send_modify(|errand| errand.computer = aim.computer.clone());
            }
            [] => {
                return failed(anyhow::anyhow!(
                    "There is no session {} on this computer or any reachable paired computer. list_computers lists \
                     the sessions of each computer.",
                    target_session.0
                ));
            }
            many => {
                let names: Vec<&str> = many.iter().map(|c| c.name.as_str()).collect();
                return failed(anyhow::anyhow!(
                    "Session {} exists on multiple computers ({}). Pass `computer` to pick one.",
                    target_session.0,
                    names.join(", ")
                ));
            }
        }
    }
    let mut from = from;
    let want_remote_settings = aim.to.is_none() && matches!(aim.place, Place::There(_));
    let need_remote_overview = want_remote_settings && surveyed_load.is_none();
    let mut moves = 0;
    let (there, mut updates, latest, remote_settings, remote_overview) = loop {
        entry.stands(ErrandState::Reaching, format!("Reaching {}.", aim.computer));
        let (heard, mut updates) = mpsc::unbounded_channel();
        let there =
            Client::connect_with(aim.door(&host), SubscribeMode::Light { session: aim.to.clone() }, move |update| {
                drop(heard.send(update))
            });
        let got =
            follow::reached(&aim.computer, &there, want_remote_settings, need_remote_overview, &mut updates).await;
        let (latest, settings, overview) = match got {
            Ok(got) => got,
            Err(why) => return failed(why),
        };
        let known = aim.to.as_ref().and_then(|to| latest.iter().find(|session| session.id == *to));
        match known.and_then(|session| session.moving.as_ref()).filter(|moving| moving.is_copy()) {
            Some(moved) if moves < MOST_MOVES => {
                moves += 1;
                if let Err(why) = aim.goes_on(&host, &entry, moved) {
                    return failed(why);
                }
            }
            _ => break (there, updates, latest, settings, overview),
        }
    };
    if aim.mode.is_detached() && !there.supports_detached_start() {
        return failed(anyhow::anyhow!(
            "{} runs an older Icebow that cannot start separate sessions or new teams yet; update Icebow there first.",
            aim.computer
        ));
    }
    let text = match &task {
        Some(task) => for_task(&text, task, there.supports_team_tasks()),
        None if aim.mode.is_new_team() && !there.supports_team_start() => {
            format!(
                "{text}\n\nWork as a team lead using the team board (`board`) and `start_session`. Plan tasks on the \
                 board and start teammates as needed, with `worktree: \"new\"` for those that edit files in parallel."
            )
        }
        None => text,
    };
    if let Some(to) = &aim.to {
        let Some(session) = latest.iter().find(|session| session.id == *to) else {
            let none = anyhow::anyhow!(
                "There is no session {} on {}. list_computers lists the sessions of each computer.",
                to.0,
                aim.computer
            );
            return failed(none);
        };
        aim.title = session.title.clone();
    }
    let target_settings = if aim.to.is_none() {
        match &aim.place {
            Place::Here => Some(host.settings()),
            Place::There(_) => remote_settings,
        }
    } else {
        None
    };
    if let (Some(cap), Some(settings)) = (aim.capability.as_deref(), target_settings.as_ref())
        && !routing::settings_matches_capability(settings, cap)
    {
        let hint = if matches!(aim.place, Place::Here) {
            "Pass computer: \"auto\" to route to a matching paired computer, or inspect list_computers."
        } else {
            "Pass computer: \"auto\" or inspect list_computers."
        };
        return failed(anyhow::anyhow!("{} does not advertise capability `{cap}`. {hint}", aim.computer));
    }
    let (launch, route_guard) = match target_settings.as_ref() {
        Some(settings) => {
            let computer_key = aim.computer.trim().to_ascii_lowercase();
            let errand_id = entry.now.borrow().id.clone();
            let mut active_load = match &aim.place {
                Place::Here => host.active_agent_load(),
                Place::There(_) => surveyed_load
                    .or_else(|| remote_overview.as_ref().map(|d| routing::active_load_from_sessions(&d.sessions)))
                    .unwrap_or_else(|| routing::active_load_from_sessions(&latest)),
            };
            let mut guard_map = in_flight.lock().unwrap_or_else(|p| p.into_inner());
            for (comp, agent_key) in guard_map.values() {
                if *comp == computer_key {
                    *active_load.entry(agent_key.clone()).or_insert(0) += 1;
                }
            }
            let caller_access = host.team_access_map();
            let resolved = match launch::resolve(&aim, settings, &active_load, &caller_access, &team_allowed) {
                Ok(resolved) => resolved,
                Err(why) => {
                    drop(guard_map);
                    return failed(why);
                }
            };
            let route_guard = resolved.as_ref().map(|r| {
                guard_map.insert(errand_id.clone(), (computer_key.clone(), r.agent_name().trim().to_ascii_lowercase()));
                RouteGuard { in_flight: in_flight.clone(), errand_id, computer_key }
            });
            drop(guard_map);
            (resolved, route_guard)
        }
        None => (None, None),
    };
    if let Some(resolved) = &launch {
        resolved.settle(&mut aim);
    }
    if let Err(why) = folders::resolve_folders(&host, &entry.session, &mut aim) {
        return failed(why);
    }
    let theirs = target_settings.as_ref().map(HostSettings::agent_model_choice).unwrap_or_default();
    let models = host.agent_model_choice().max(theirs);
    entry.stands(ErrandState::Asking, String::new());
    let approval = match allowed(&host, &entry, &mut aim, &text, launch.as_ref(), models).await {
        Ok(outcome) => outcome,
        Err(why) => return entry.stands(ErrandState::Refused, why),
    };
    if let Some(guard) = &route_guard {
        guard.update_agent(&aim.resolved_agent_name());
    }
    let mut here = host.listen();
    if host.was_stopped(&entry.session) {
        let called = aim.called();
        return entry.stands(
            ErrandState::Refused,
            format!("The session that asked was stopped: nothing was passed to {called}."),
        );
    }
    if aim.to.is_none()
        && !approval.overrode_agent
        && let Err(why) = revalidate_before_launch(
            &aim.place,
            launch.as_ref(),
            &host,
            &entry.session,
            aim.mode.is_detached(),
            approval.asked_person,
            || follow::fresh_settings(&aim.computer, &there),
        )
        .await
    {
        return failed(why);
    }
    if let Some(note) = launch.as_ref().and_then(Launch::routing_note)
        && aim.swapped_from.is_empty()
    {
        host.step(&entry.session, note);
    }
    let mut preferred_base_branch = None;
    if aim.to.is_none()
        && matches!(aim.branching, Some(Branching::New { from: icebow_proto::Base::Current }))
        && matches!(aim.place, Place::There(_))
    {
        preferred_base_branch = host.primary_branch(&entry.session);
        aim.branching = Some(Branching::New { from: icebow_proto::Base::Trunk });
    }
    if aim.mode.is_detached() {
        host.step(&entry.session, &aim.asked(&text));
        entry.stands(ErrandState::Working, format!("Starting on {}.", aim.computer));
        let started_by = Asker { team_root: None, team_host: None, team_computer: None, report: false, ..from };
        let said = Saying {
            text,
            folders: aim.folders.clone(),
            agent: aim.agent.clone(),
            chosen: aim.chosen.clone(),
            branching: aim.branching.clone(),
            preferred_base_branch,
            team: (aim.mode.is_new_team() && there.supports_team_start()).then(TeamStart::default),
            started_by: Some(started_by),
            ..Saying::default()
        };
        let mut following = follow::Following {
            host: &host,
            entry: &entry,
            aim: &aim,
            there: &there,
            updates: &mut updates,
            place: kept.place.take(),
        };
        match following.started_detached(said, &mut here, route_guard).await {
            Ok(session) => {
                let says = if aim.mode.is_new_team() {
                    format!("Started a new team in {} on {}.", session.0, aim.computer)
                } else {
                    format!("Started {} on {}.", session.0, aim.computer)
                };
                entry.stands(ErrandState::Done, says);
            }
            Err(why) => failed(why),
        }
        return;
    }
    if aim.to.is_none() {
        let (team_root, team_host, team_computer) =
            host.asker_team_context(&entry.session, matches!(aim.place, Place::Here));
        from.team_root = team_root;
        from.team_host = team_host;
        from.team_computer = team_computer;
    }
    // Taken only now, for the person may have taken their time to allow it.
    let taken = match &task {
        Some(task) => match host.take_task(&entry.session, task).await {
            Ok(taken) => Some(taken),
            Err(why) => return failed(why),
        },
        None => None,
    };
    host.step(&entry.session, &aim.asked(&text));
    let said = Saying {
        text,
        session: aim.to.clone(),
        folders: aim.folders.clone(),
        agent: aim.agent.clone(),
        chosen: aim.chosen.clone(),
        branching: aim.branching.clone(),
        preferred_base_branch,
        from: Some(from),
        ..Saying::default()
    };
    let mut following = follow::Following {
        host: &host,
        entry: &entry,
        aim: &aim,
        there: &there,
        updates: &mut updates,
        place: kept.place.take(),
    };
    let went = async {
        let (done, answer) = following.carried(said, &mut here, latest, route_guard).await?;
        let files = match done.handed {
            Some(_) => following.fetched(&done.id).await?,
            None => Vec::new(),
        };
        anyhow::Ok((done.says, answer, files))
    };
    match went.await {
        Ok((says, answer, files)) => {
            host.step(&entry.session, &aim.finished(&says));
            if !files.is_empty() {
                let what = if files.len() == 1 { "a file".to_owned() } else { format!("{} files", files.len()) };
                host.step(&entry.session, &format!("Brought {what} back from {}", aim.computer));
            }
            entry.now.send_modify(|errand| {
                errand.answer = answer;
                errand.files = files;
            });
            entry.stands(ErrandState::Done, says);
        }
        Err(why) => {
            let started = entry.now.borrow().session.is_some();
            if let (Some(was), Some(taken), false) = (&task, &taken, started) {
                host.give_back_task(&entry.session, was, taken).await;
            }
            failed(why);
        }
    }
}

impl Errands {
    pub(crate) fn ask(&self, host: &Arc<Host>, session: &SessionId, asked: Asked) -> Result<String> {
        let text = asked.text.trim();
        if text.is_empty() {
            bail!("There was nothing to ask: the request was empty.")
        }
        if !host.attended(session) {
            bail!("Only the agent of a session that is running can pass work to another session.")
        }
        if asked.to.is_some()
            && (!asked.folders.is_empty()
                || asked.agent.is_some()
                || asked.model.is_some()
                || asked.effort.is_some()
                || !asked.chosen.is_empty()
                || asked.branching.is_some())
        {
            bail!(
                "A session goes on in its own folders, with its own agent and model: name those for a new session only."
            )
        }
        if asked.to.is_some() && asked.task.is_some() {
            bail!("A task is handed to a new session only.")
        }
        if asked.to.is_some() && asked.mode.is_detached() {
            bail!("A separate session or new team must be started as a new session, not by messaging an existing one.")
        }
        if asked.mode.is_detached() && asked.task.is_some() {
            bail!("A board task belongs to this team and cannot be handed to a separate session.")
        }
        if asked.no_folders
            && let Some(kind) = folders::worktree_kind(asked.branching.as_ref())
        {
            bail!("worktree \"{kind}\" requires a git repository folder and cannot be combined with `folders: []`.")
        }
        let joins = asked.to.is_none() && !asked.mode.is_detached();
        let place_kept = joins.then(|| host.take_team_place(session)).transpose()?;
        let hops = host.hops(session)?;
        if hops >= MOST_HOPS {
            bail!(
                "Agents have passed this work along {MOST_HOPS} times since the person last said something: it goes \
                 no further from here. Say what is needed in your own answer instead."
            )
        }
        if asked.mode.is_new_team() && hops + 1 >= MOST_HOPS {
            bail!(
                "This session is already {hops} agent hops from the person, so a new team started here would hit the \
                 {MOST_HOPS}-hop limit before it could start any teammates. Ask the person to start the new team \
                 directly."
            )
        }
        let capability = asked.capability.map(|c| c.trim().to_owned()).filter(|c| !c.is_empty());
        let computer_trimmed = asked.computer.trim();
        let auto_computer = computer_trimmed.eq_ignore_ascii_case(AGENT_AUTO);
        if asked.to.is_some() && (auto_computer || capability.is_some()) {
            bail!("Cannot use computer \"auto\" or capability routing when messaging an existing session.");
        }
        let own = host.name();
        let auto_locate_session = asked.to.as_ref().is_some_and(|target| {
            computer_trimmed.is_empty()
                && *target != *session
                && !host.computers().is_empty()
                && host.summary(target).ok().flatten().is_none()
        });
        let (place, computer) = if auto_computer {
            (Place::Here, AGENT_AUTO.to_owned())
        } else if auto_locate_session {
            (Place::Here, String::new())
        } else {
            let p = place(own.as_deref(), host.computers(), &asked.computer)?;
            if matches!(p, Place::Here) && asked.to.as_ref() == Some(session) {
                bail!("message_session cannot target its own session; reply directly instead.");
            }
            let name = match &p {
                Place::Here => own.clone().unwrap_or_else(|| "this computer".to_owned()),
                Place::There(to) => to.name.clone(),
            };
            (p, name)
        };
        let asking = host.summary(session)?.context("The session that asks is not on this host.")?;
        let (team_root, team_host, team_computer) =
            host.asker_team_context(session, !auto_computer && !auto_locate_session && matches!(place, Place::Here));
        let from = Asker {
            session: session.clone(),
            title: asking.title,
            on: own.unwrap_or_else(|| "another computer".to_owned()),
            hops,
            team_root,
            team_host,
            team_computer,
            report: asked.report,
        };
        let handing = asked.task.map(|task| HandingGuard::new(&self.handing, session, task)).transpose()?;
        let kept = Kept { _handing: handing, place: place_kept };
        let id = format!("e{}", self.made.fetch_add(1, Ordering::Relaxed) + 1);
        let first = Errand {
            id: id.clone(),
            computer: computer.clone(),
            session: asked.to.clone(),
            state: ErrandState::Reaching,
            says: String::new(),
            answer: None,
            files: Vec::new(),
            mode: asked.mode,
        };
        let here = !auto_computer && !auto_locate_session && matches!(place, Place::Here);
        let entry = Arc::new(Entry {
            session: session.clone(),
            here: AtomicBool::new(here),
            now: watch::channel(first).0,
            awaited: host.awaits(session, asked.to.as_ref()),
        });
        {
            let mut all = self.lock();
            evict_oldest_over(&mut all, 128, |existing| over(existing.now.borrow().state));
            all.insert(id.clone(), entry.clone());
        }
        let aim = Aim {
            place,
            auto_computer,
            auto_locate_session,
            capability,
            computer,
            to: asked.to,
            title: String::new(),
            folders: asked
                .folders
                .into_iter()
                .map(|folder| folder.trim().to_owned())
                .filter(|f| !f.is_empty())
                .collect(),
            agent: asked.agent.map(|agent| agent.trim().to_owned()).filter(|agent| !agent.is_empty()),
            agent_name: String::new(),
            model: asked.model.map(|model| model.trim().to_owned()).filter(|m| !m.is_empty()),
            effort: asked.effort.map(|effort| effort.trim().to_owned()).filter(|e| !e.is_empty()),
            chosen: asked.chosen,
            branching: asked.branching,
            model_name: String::new(),
            effort_name: String::new(),
            swapped_from: String::new(),
            asked_text: text.to_owned(),
            task: asked.task,
            mode: asked.mode,
            no_folders: asked.no_folders,
        };
        tokio::spawn(run(host.clone(), entry, self.in_flight.clone(), aim, text.to_owned(), from, kept));
        Ok(id)
    }

    /// The sessions on this computer that `session` works for now: those whose errand to it, or to
    /// a session working for them, is still going.
    pub(crate) fn asking(&self, session: &SessionId) -> Vec<SessionId> {
        let all = self.lock();
        let mut found: Vec<SessionId> = Vec::new();
        let mut next = vec![session.clone()];
        while let Some(of) = next.pop() {
            for entry in all.values().filter(|entry| entry.here.load(Ordering::Acquire)) {
                let now = entry.now.borrow();
                let to_it = !over(now.state) && now.session.as_ref() == Some(&of);
                if to_it && entry.session != *session && !found.contains(&entry.session) {
                    found.push(entry.session.clone());
                    next.push(entry.session.clone());
                }
            }
        }
        found
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Entry>>> {
        self.all.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) async fn standing(
        &self,
        id: &str,
        wait: u64,
        mut changes: Option<broadcast::Receiver<Change>>,
        has_pending_steer: impl FnOnce(&SessionId) -> bool,
    ) -> Result<(Errand, bool)> {
        let entry = self.lock().get(id).cloned();
        let entry = entry.with_context(|| format!("There is no errand {id} on this host."))?;
        let wait = waits_for(wait);
        let mut now = entry.now.subscribe();
        {
            let errand = entry.now.borrow().clone();
            if self::over(errand.state) {
                entry.awaited.given();
                return Ok((errand, false));
            }
            if has_pending_steer(&entry.session) {
                return Ok((errand, true));
            }
        }
        let mut interrupted_by_user = false;
        let sleep = tokio::time::sleep(wait);
        tokio::pin!(sleep);
        tokio::select! {
            biased;
            _ = now.wait_for(|errand| over(errand.state)) => {}
            () = async {
                if let Some(rx) = changes.as_mut() {
                    wait_user_steer(rx, &entry.session).await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                interrupted_by_user = true;
            }
            () = &mut sleep => {}
        }
        let errand = entry.now.borrow().clone();
        let still_running = !self::over(errand.state);
        if !still_running {
            entry.awaited.given();
        }
        Ok((errand, interrupted_by_user && still_running))
    }

    pub(crate) fn ask_job(&self, host: &Arc<Host>, session: &SessionId, asked: AskedJob) -> Result<String> {
        if asked.command.trim().is_empty() {
            bail!("There was no command to run.");
        }
        if !host.attended(session) {
            bail!("Only the agent of a session that is running can run a command on another computer.")
        }
        self.spawn_job(host, session.clone(), asked)
    }

    /// Starts a remote command requested from a connected Rex bridge, honoring Icebow's auto-allow
    /// policy: if the target computer is pre-approved (`unasked`), it runs directly; otherwise it
    /// requires an active Icebow `session` so Icebow can show a one-tap approval card to the user.
    pub(crate) fn ask_job_from_rex(
        &self,
        host: &Arc<Host>,
        session: Option<&SessionId>,
        mut asked: AskedJob,
    ) -> Result<String> {
        if asked.command.trim().is_empty() {
            bail!("There was no command to run.");
        }
        let own = host.name();
        let target = place(own.as_deref(), host.computers(), &asked.computer)?;
        let computer = match &target {
            Place::Here => own.unwrap_or_else(|| "this computer".to_owned()),
            Place::There(to) => to.name.clone(),
        };
        let rule = match &target {
            Place::Here => HostId(THIS_COMPUTER.to_owned()),
            Place::There(to) => to.id.clone(),
        };
        let owner = if host.unasked(&rule) {
            if let Some(sid) = session.filter(|s| host.attended(s)) {
                sid.clone()
            } else {
                asked.sync = false;
                SessionId("rex".into())
            }
        } else {
            let Some(sid) = session.filter(|s| host.attended(s)) else {
                bail!(
                    "{computer} requires approval before running commands. Pass an active Icebow `session` ID (from icebow.list_sessions) so Icebow can prompt for approval, or enable auto-allow for {computer} in Icebow Settings."
                );
            };
            sid.clone()
        };
        self.spawn_job(host, owner, asked)
    }

    fn spawn_job(&self, host: &Arc<Host>, session: SessionId, asked: AskedJob) -> Result<String> {
        let own = host.name();
        let place = place(own.as_deref(), host.computers(), &asked.computer)?;
        let computer = match &place {
            Place::Here => own.unwrap_or_else(|| "this computer".to_owned()),
            Place::There(to) => to.name.clone(),
        };
        let id = format!("j{}", self.made.fetch_add(1, Ordering::Relaxed) + 1);
        let first = RemoteJob {
            id: id.clone(),
            computer: computer.clone(),
            job: None,
            state: ErrandState::Asking,
            exit_code: None,
            says: String::new(),
            tail: String::new(),
            cut: false,
            files: Vec::new(),
        };
        let entry = Arc::new(job::JobEntry {
            session,
            label: job::job_label(&asked),
            now: watch::channel(first).0,
            cancel: Notify::new(),
            cancelled: std::sync::atomic::AtomicBool::new(false),
        });
        {
            let mut jobs = self.jobs.lock().unwrap_or_else(|p| p.into_inner());
            evict_oldest_over(&mut jobs, 128, |existing| over(existing.now.borrow().state));
            jobs.insert(id.clone(), entry.clone());
        }
        tokio::spawn(job::run(host.clone(), entry, place, computer, asked));
        Ok(id)
    }

    /// How job `id` stands once it is over, or after `wait` seconds, and whether the person cut the
    /// wait short. `waits` is the host of the session whose agent waits: the session shows
    /// what it waits for meanwhile, and a message from the person ends the wait.
    pub(crate) async fn job_standing(
        &self,
        id: &str,
        wait: u64,
        caller: Option<&SessionId>,
        waits: Option<&Host>,
    ) -> Result<(RemoteJob, bool)> {
        let entry = self
            .jobs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
            .with_context(|| format!("There is no remote job {id} on this host."))?;
        if let Some(caller) = caller
            && entry.session != *caller
        {
            bail!("Remote job {id} belongs to another session.");
        }
        let _shown = waits.map(|host| host.shows_wait(&entry.session, &entry.label));
        let changes = waits.map(Host::listen);
        let pending = waits.is_some_and(|host| host.has_pending_user_steer(&entry.session));
        Ok(job::wait_for(entry, wait, changes, pending).await)
    }

    pub(crate) async fn stop_job(&self, id: &str, caller: Option<&SessionId>) -> Result<RemoteJob> {
        let entry = self
            .jobs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
            .with_context(|| format!("There is no remote job {id} on this host."))?;
        if let Some(caller) = caller
            && entry.session != *caller
        {
            bail!("Remote job {id} belongs to another session.");
        }
        entry.cancelled.store(true, Ordering::Release);
        entry.cancel.notify_waiters();
        Ok(job::wait_for(entry, 5, None, false).await.0)
    }
}

fn evict_oldest_over<V>(map: &mut HashMap<String, V>, cap: usize, is_over: impl Fn(&V) -> bool) {
    if map.len() < cap {
        return;
    }
    let need_free = (map.len() + 1).saturating_sub(cap);
    let mut finished: Vec<(u64, String)> = map
        .iter()
        .filter(|(_, v)| is_over(v))
        .map(|(k, _)| {
            let seq = k.trim_start_matches(|c: char| !c.is_ascii_digit()).parse::<u64>().unwrap_or(0);
            (seq, k.clone())
        })
        .collect();
    finished.sort_by_key(|(seq, _)| *seq);
    for (_, key) in finished.into_iter().take(need_free) {
        map.remove(&key);
    }
}

type Latest = Vec<SessionSummary>;

#[cfg(test)]
mod tests {
    use super::*;

    fn computer(id: &str, name: &str) -> Computer {
        Computer {
            id: HostId(id.to_owned()),
            name: name.to_owned(),
            unasked: false,
            moves_unasked: false,
            reach: Vec::new(),
        }
    }

    pub(super) fn aim(place: Place, to: Option<&str>) -> Aim {
        let computer = match &place {
            Place::Here => "The Mac".to_owned(),
            Place::There(to) => to.name.clone(),
        };
        Aim {
            place,
            auto_computer: false,
            auto_locate_session: false,
            capability: None,
            computer,
            to: to.map(|to| SessionId(to.to_owned())),
            title: "Fix the tax totals".to_owned(),
            folders: Vec::new(),
            agent: None,
            agent_name: String::new(),
            model: None,
            effort: None,
            chosen: Vec::new(),
            branching: None,
            model_name: String::new(),
            effort_name: String::new(),
            swapped_from: String::new(),
            asked_text: String::new(),
            task: None,
            mode: StartMode::Teammate,
            no_folders: false,
        }
    }

    #[test]
    fn a_computer_is_asked_by_its_name_however_it_is_written_or_by_its_id() {
        let both = || vec![computer("aa11", "The studio PC"), computer("bb22", "Mini")];
        assert_eq!(named(both(), " the Studio pc ").unwrap().id.0, "aa11");
        assert_eq!(named(both(), "bb22").unwrap().name, "Mini");
        let unknown = named(both(), "The laptop").unwrap_err().to_string();
        assert_eq!(unknown, "No computer called The laptop is paired with this one. There is: The studio PC, Mini.");
        assert_eq!(named(Vec::new(), "Mini").unwrap_err().to_string(), "No other computer is paired with this one.");
    }

    #[test]
    fn this_computer_is_named_by_nothing_by_its_own_name_or_as_this_computer() {
        let both = || vec![computer("aa11", "The studio PC")];
        for here in ["", "  ", "here", "HERE", "this computer", "The MAC"] {
            assert!(matches!(place(Some("The Mac"), both(), here).unwrap(), Place::Here), "{here:?}");
        }
        assert!(matches!(place(Some("The Mac"), both(), "the studio pc").unwrap(), Place::There(_)));
        assert!(place(None, both(), "The Mac").is_err());
    }

    #[test]
    fn the_person_is_asked_with_the_request_in_full_where_it_goes_and_three_answers() {
        let pc = || Place::There(computer("aa11", "The studio PC"));
        let asked = request("e1", &aim(pc(), None), "Build the Windows version", None, true);
        assert_eq!(asked.title, "Ask The studio PC to do this?");
        assert_eq!(asked.what.as_deref(), Some("Build the Windows version"));
        let kinds: Vec<_> = asked.choices.iter().map(|choice| (choice.id.as_str(), choice.kind)).collect();
        assert_eq!(
            kinds,
            [(YES, ChoiceKind::AllowOnce), (ALWAYS, ChoiceKind::AllowAlways), (NO, ChoiceKind::RejectOnce)]
        );
        let mut new = aim(Place::Here, None);
        new.folders = vec!["/Users/me/Code/web/".into(), "C:\\src\\api".into()];
        new.agent = Some("Codex".into());
        assert_eq!(new.question(), "Start a session on this computer in web and api with Codex to do this?");
        assert!(new.always().contains("on this computer"));
        assert_eq!(aim(Place::Here, Some("w2")).question(), "Pass this to \u{201c}Fix the tax totals\u{201d}?");
        assert_eq!(
            aim(pc(), Some("w2")).question(),
            "Pass this to \u{201c}Fix the tax totals\u{201d} on The studio PC?"
        );
        assert_eq!(aim(pc(), None).rule().0, "aa11");
        assert_eq!(aim(Place::Here, None).rule().0, THIS_COMPUTER);
    }

    #[test]
    fn a_long_request_is_one_short_line_in_a_step() {
        assert_eq!(brief("Build it\nand hand it over"), "Build it and hand it over");
        let long = brief(&"word ".repeat(60));
        assert!(long.chars().count() <= STEP + 1 && long.ends_with('\u{2026}'), "{long}");
    }

    #[test]
    fn long_prompts_collapse_into_expandable_detail() {
        let (short, details) = prompt_preview("Run the unit tests.");
        assert_eq!(short, "Run the unit tests.");
        assert!(details.is_empty());

        let long = "Line 1\nLine 2\nLine 3\nLine 4\nLine 5";
        let (preview, details) = prompt_preview(long);
        assert!(preview.ends_with('\u{2026}') && !preview.contains("Line 4"));
        assert_eq!(details.len(), 1);
        assert_eq!(details[0].text, long);
    }

    #[tokio::test]
    async fn standing_yields_immediately_when_user_steer_is_already_pending_on_entry() {
        let home = std::env::temp_dir().join(format!("icebow-errand-pending-steer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let host = Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(crate::Terminals::default()))
            .unwrap();
        let errands = Errands::default();
        let owner = SessionId("w-errand-owner".into());
        let first = Errand {
            id: "e1".into(),
            computer: "ROCKYPC".into(),
            session: None,
            state: ErrandState::Working,
            says: "Working.".into(),
            answer: None,
            files: Vec::new(),
            mode: StartMode::Teammate,
        };
        let entry = Arc::new(Entry {
            session: owner.clone(),
            here: AtomicBool::new(true),
            awaited: host.awaits(&owner, None),
            now: watch::channel(first).0,
        });
        errands.lock().insert("e1".into(), Arc::clone(&entry));

        let (_tx, rx) = broadcast::channel::<Change>(8);
        let (standing, interrupted) =
            tokio::time::timeout(Duration::from_secs(1), errands.standing("e1", 30, Some(rx), |sid| sid == &owner))
                .await
                .expect("pending steer on entry must return immediately")
                .unwrap();
        assert!(interrupted);
        assert_eq!(standing.state, ErrandState::Working);

        drop(host);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn detached_modes_phrase_questions_and_steps_for_new_teams_and_sessions() {
        let mut local_team = aim(Place::Here, None);
        local_team.mode = StartMode::NewTeam;
        local_team.folders = vec!["/code/Icebow".into()];
        assert_eq!(local_team.question(), "Start a new team on this computer in Icebow to do this?");
        assert_eq!(local_team.asked("Build six abilities"), "Started a new team: Build six abilities");
        assert_eq!(local_team.called(), "a new team");

        let mut remote_team = aim(Place::There(computer("aa11", "Studio PC")), None);
        remote_team.mode = StartMode::NewTeam;
        assert_eq!(remote_team.question(), "Start a new team on Studio PC to do this?");
        assert_eq!(remote_team.asked("Build six abilities"), "Started a new team on Studio PC: Build six abilities");

        let mut remote_solo = aim(Place::There(computer("aa11", "Studio PC")), None);
        remote_solo.mode = StartMode::Standalone;
        assert_eq!(remote_solo.asked("Audit logs"), "Started a session on Studio PC: Audit logs");
    }

    #[tokio::test]
    async fn remote_prelaunch_revalidation_refetches_settings_and_fails_closed_on_manual_only_or_vanished_provider() {
        use std::sync::atomic::AtomicUsize;

        use icebow_proto::{AgentOffer, AgentTeamAccess};

        let home = std::env::temp_dir().join(format!("icebow-remote-reval-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let host = Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(crate::Terminals::default()))
            .unwrap();
        let session = SessionId("w-caller".into());
        let remote_place = Place::There(computer("aa11", "Studio PC"));

        let settings_with = |access: AgentTeamAccess| HostSettings {
            agent: "codex-acp".into(),
            agents: vec![AgentOffer {
                id: "codex-acp".into(),
                name: "Codex".into(),
                found: true,
                signed_in: Some(true),
                team_access: access,
                ..AgentOffer::default()
            }],
            ..HostSettings::default()
        };

        let mut req = aim(remote_place.clone(), None);
        req.agent = Some("codex-acp".into());
        let initial = settings_with(AgentTeamAccess::Allowed);
        let resolved = launch::resolve(&req, &initial, &HashMap::new(), &HashMap::new(), &HashSet::new())
            .unwrap()
            .expect("initial remote launch resolves while Allowed");

        // 1. Fresh remote settings tighten Codex to ManualOnly after approval -> fails closed!
        let fetches = AtomicUsize::new(0);
        let err_manual = revalidate_before_launch(&remote_place, Some(&resolved), &host, &session, false, true, || {
            fetches.fetch_add(1, Ordering::SeqCst);
            let updated = settings_with(AgentTeamAccess::ManualOnly);
            async move { Ok(updated) }
        })
        .await
        .unwrap_err()
        .to_string();
        assert_eq!(fetches.load(Ordering::SeqCst), 1, "must re-fetch remote settings before launch");
        assert!(err_manual.contains("manual-only"), "{err_manual}");

        // 2. Fresh remote settings drop the provider offer completely -> fails closed!
        let err_vanished =
            revalidate_before_launch(&remote_place, Some(&resolved), &host, &session, false, true, || {
                fetches.fetch_add(1, Ordering::SeqCst);
                async { Ok(HostSettings::default()) }
            })
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(fetches.load(Ordering::SeqCst), 2);
        assert!(err_vanished.contains("no longer available"), "{err_vanished}");

        // 3. Remote settings RPC failure -> fails closed!
        let err_rpc =
            revalidate_before_launch(&remote_place, Some(&resolved), &host, &session, false, true, || async {
                bail!("Studio PC could not re-check settings before launch: disconnected")
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(err_rpc.contains("could not re-check settings"), "{err_rpc}");

        drop(host);
        let _ = std::fs::remove_dir_all(home);
    }
}
