mod folders;
mod follow;
pub(crate) mod job;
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
    AGENT_AUTO, AgentModelChoice, AgentOffer, AgentTeamAccess, Asker, Branching, Choice, ChoiceKind, Chosen, Computer,
    Errand, ErrandOffer, ErrandState, HostId, HostSettings, OptionKind, RemoteJob, Request, RequestDetail, Saying,
    SessionId, SessionSummary, StartMode, THIS_COMPUTER, TeamStart, TeamTask, active_option_name, find_provider,
    match_option_choice,
};
use tokio::sync::{Notify, broadcast, mpsc, watch};

pub(crate) use job::AskedJob;
pub(crate) use survey::{here as here_described, list_agents, survey};

use crate::{
    agent::routing,
    host::{Awaited, Change, Host, MOST_HOPS, wait_user_steer},
};

const REACH: Duration = Duration::from_secs(20);
const USUAL: u64 = 50;
const LONGEST: u64 = 600;
const STEP: usize = 140;
const PROMPT_PREVIEW_CHARS: usize = 220;
const PROMPT_PREVIEW_LINES: usize = 3;

const YES: &str = "ask";
const ALWAYS: &str = "always";
const NO: &str = "no";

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
            return Ok(Some(format!("The person did not answer within {wait} seconds. {nothing}")));
        }
        // They answered just then.
        Err(_) => answered.await,
    };
    Ok(match answer.as_deref() {
        Ok(YES) if host.was_stopped(session) => Some(format!("The session that asked was stopped. {nothing}")),
        Ok(YES) => None,
        Ok(_) => Some(format!("The person said no. {nothing}")),
        Err(_) => Some(format!("The session ended before the person answered. {nothing}")),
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
    let TeamTask { id, title, details, .. } = task;
    let details = if details.is_empty() { String::new() } else { format!("\n{details}") };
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

#[derive(Debug, Clone)]
struct ResolvedLaunch {
    agent_id: String,
    agent_name: String,
    chosen: Vec<Chosen>,
    model_name: String,
    effort_name: String,
    default_model: String,
    non_default: bool,
    low_quota: Option<(String, u8)>,
    team_access: AgentTeamAccess,
    enabled_agents: Vec<AgentOffer>,
    routed_provider: bool,
    routing_note: Option<String>,
}

fn merge_caller_team_access(agents: &mut [AgentOffer], caller_access: &HashMap<String, AgentTeamAccess>) {
    if caller_access.is_empty() {
        return;
    }
    for agent in agents {
        if let Some(&access) = caller_access.get(&agent.id) {
            agent.team_access = agent.team_access.max(access);
        }
    }
}

fn healthy_alternatives(enabled: &[&AgentOffer], skip_id: &str) -> String {
    let mut allowed: Vec<String> = Vec::new();
    let mut asking: Vec<String> = Vec::new();
    for a in enabled {
        if a.id == skip_id
            || a.signed_in == Some(false)
            || a.quota.as_ref().is_some_and(icebow_proto::AgentQuota::is_spent)
            || a.team_access == AgentTeamAccess::ManualOnly
        {
            continue;
        }
        let model = OptionKind::Model.chosen_name(&a.options);
        let desc = match (model.is_empty(), a.team_access == AgentTeamAccess::Ask) {
            (true, false) => format!("{} ({})", a.name, a.id),
            (false, false) => format!("{} ({}, {model})", a.name, a.id),
            (true, true) => format!("{} ({}, asks first)", a.name, a.id),
            (false, true) => format!("{} ({}, {model}, asks first)", a.name, a.id),
        };
        if a.team_access == AgentTeamAccess::Allowed {
            allowed.push(desc);
        } else {
            asking.push(desc);
        }
    }
    allowed.extend(asking);
    if allowed.is_empty() {
        "No other healthy allowed provider is enabled on that computer.".to_owned()
    } else {
        format!("Healthy alternatives: {}.", allowed.join(", "))
    }
}

#[cfg(test)]
fn resolve_launch(
    aim: &Aim,
    settings: &HostSettings,
    active_load: &HashMap<String, usize>,
) -> Result<Option<ResolvedLaunch>> {
    resolve_launch_with_access(aim, settings, active_load, &HashMap::new())
}

fn resolve_launch_with_access(
    aim: &Aim,
    settings: &HostSettings,
    active_load: &HashMap<String, usize>,
    caller_access: &HashMap<String, AgentTeamAccess>,
) -> Result<Option<ResolvedLaunch>> {
    let mut effective_settings = settings.clone();
    merge_caller_team_access(&mut effective_settings.agents, caller_access);
    let enabled: Vec<&AgentOffer> = effective_settings.agents.iter().filter(|a| a.found && !a.disabled).collect();
    let explicit_agent = aim.agent.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let explicit_auto = explicit_agent.is_some_and(|s| s.eq_ignore_ascii_case(AGENT_AUTO));
    let has_option_request = aim.model.is_some() || aim.effort.is_some() || !aim.chosen.is_empty();

    if explicit_auto && has_option_request {
        bail!(
            "Cannot combine agent \"auto\" with model, effort, or provider-specific options; omit options or name a \
             provider."
        );
    }

    // When a host runs a custom/scripted agent (`AGENT_CUSTOM` or no built-in agents detected)
    // and the caller didn't specify a concrete provider or model, let `Saying` pass through.
    if !has_option_request
        && ((explicit_agent.is_none() && effective_settings.agent == icebow_proto::AGENT_CUSTOM)
            || (enabled.is_empty() && (explicit_agent.is_none() || explicit_auto)))
    {
        return Ok(None);
    }

    let (offer, routed_provider, routing_note) = match explicit_agent {
        Some(wanted) if !explicit_auto => {
            if let Some(found) = find_provider(enabled.iter().copied(), wanted, |a| (&a.id, &a.name)) {
                if found.team_access == AgentTeamAccess::ManualOnly {
                    bail!(
                        "{} is set to manual-only and cannot be started by agents. {}",
                        found.name,
                        healthy_alternatives(&enabled, &found.id)
                    );
                }
                (found, false, None)
            } else if let Some(known) = find_provider(&effective_settings.agents, wanted, |a| (&a.id, &a.name)) {
                let why = if !known.found { "is not installed" } else { "is turned off" };
                bail!("{} {why} on {}. {}", known.name, aim.computer, healthy_alternatives(&enabled, &known.id));
            } else {
                bail!("No enabled agent called `{wanted}` on {}. {}", aim.computer, healthy_alternatives(&enabled, ""));
            }
        }
        _ if explicit_auto || !has_option_request => {
            match routing::resolve_errand_route(&effective_settings, active_load, explicit_auto) {
                routing::ErrandRoute::Passthrough => return Ok(None),
                routing::ErrandRoute::Chosen(route) => {
                    let Some(found) = enabled.iter().copied().find(|a| a.id == route.id) else {
                        bail!("No enabled agent is installed on {}.", aim.computer);
                    };
                    let routed =
                        explicit_auto || route.diverted_from.is_some() || effective_settings.agent == AGENT_AUTO;
                    let note = routing::diversion_moment(&route);
                    (found, routed, note)
                }
                routing::ErrandRoute::AllRestricted => bail!(
                    "No provider is allowed for automatic or agent-started sessions on {}. Allow a provider in \
                     Settings \u{2192} Teams.",
                    aim.computer
                ),
                routing::ErrandRoute::Unavailable(why) => {
                    bail!("{why} {}", healthy_alternatives(&enabled, ""))
                }
            }
        }
        _ => {
            let fallback = effective_settings
                .taking
                .as_deref()
                .and_then(|taking| enabled.iter().copied().find(|a| a.name == taking || a.id == taking))
                .or_else(|| enabled.iter().copied().find(|a| a.team_access != AgentTeamAccess::ManualOnly))
                .or_else(|| enabled.first().copied())
                .ok_or_else(|| anyhow::anyhow!("No enabled agent is installed on {}.", aim.computer))?;
            if fallback.team_access == AgentTeamAccess::ManualOnly {
                bail!(
                    "{} is set to manual-only and cannot be started by agents. {}",
                    fallback.name,
                    healthy_alternatives(&enabled, &fallback.id)
                );
            }
            (fallback, true, None)
        }
    };

    // Fail fast (no dead approval card, no silent downgrade) when the target provider is signed out.
    if offer.signed_in == Some(false) {
        bail!("{} is signed out on {}. {}", offer.name, aim.computer, healthy_alternatives(&enabled, &offer.id));
    }

    // Resolve requested options (`chosen`, `model`, `effort`) against cached `offer.options`.
    let mut resolved_chosen: Vec<Chosen> = Vec::new();
    for given in &aim.chosen {
        let Some(opt) = offer.options.iter().find(|o| o.id == given.id || o.name.eq_ignore_ascii_case(&given.id))
        else {
            let valid: Vec<&str> = offer.options.iter().map(|o| o.id.as_str()).collect();
            let hint = if valid.is_empty() {
                "Call list_agents(refresh: true) first or omit options.".to_owned()
            } else {
                format!("Valid option IDs: {}.", valid.join(", "))
            };
            bail!("{} does not offer an option called `{}`. {hint}", offer.name, given.id);
        };
        let Some(choice) = match_option_choice(opt, &given.value) else {
            let valid: Vec<String> = opt.choices.iter().map(|c| format!("{} ({})", c.name, c.value)).collect();
            bail!(
                "Unknown value `{}` for {} on {}. Available: {}.",
                given.value,
                opt.name,
                offer.name,
                valid.join(", ")
            );
        };
        resolved_chosen.retain(|c| c.id != opt.id);
        resolved_chosen.push(Chosen { id: opt.id.clone(), value: choice.value.clone() });
    }

    if let Some(wanted_model) = aim.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let Some(opt) = offer.options.iter().find(|o| o.kind() == Some(OptionKind::Model)) else {
            bail!(
                "{} has no cached model list on {}. Call list_agents(refresh: true) or omit model to use its default.",
                offer.name,
                aim.computer
            );
        };
        let Some(choice) = match_option_choice(opt, wanted_model) else {
            let valid: Vec<String> = opt.choices.iter().map(|c| format!("{} ({})", c.name, c.value)).collect();
            bail!(
                "Unknown model `{wanted_model}` for {} on {}. Available: {}.",
                offer.name,
                aim.computer,
                valid.join(", ")
            );
        };
        resolved_chosen.retain(|c| c.id != opt.id);
        resolved_chosen.push(Chosen { id: opt.id.clone(), value: choice.value.clone() });
    }

    if let Some(wanted_effort) = aim.effort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let Some(opt) = offer.options.iter().find(|o| o.kind() == Some(OptionKind::Effort)) else {
            bail!("{} does not advertise a reasoning/effort option on {}.", offer.name, aim.computer);
        };
        let Some(choice) = match_option_choice(opt, wanted_effort) else {
            let valid: Vec<String> = opt.choices.iter().map(|c| format!("{} ({})", c.name, c.value)).collect();
            bail!(
                "Unknown effort `{wanted_effort}` for {} on {}. Available: {}.",
                offer.name,
                aim.computer,
                valid.join(", ")
            );
        };
        resolved_chosen.retain(|c| c.id != opt.id);
        resolved_chosen.push(Chosen { id: opt.id.clone(), value: choice.value.clone() });
    }

    let model_name = offer
        .options
        .iter()
        .find(|o| o.kind() == Some(OptionKind::Model))
        .map(|o| active_option_name(o, &resolved_chosen))
        .unwrap_or_default();
    let effort_name = offer
        .options
        .iter()
        .find(|o| o.kind() == Some(OptionKind::Effort))
        .map(|o| active_option_name(o, &resolved_chosen))
        .unwrap_or_default();
    let default_model = OptionKind::Model.chosen_name(&offer.options);

    // Check whether any chosen option deviates from the host's default for this provider.
    let non_default = resolved_chosen.iter().any(|c| {
        offer.options.iter().find(|o| o.id == c.id).is_some_and(|o| {
            let default_val = if !o.chosen.is_empty() { o.chosen.as_str() } else { o.current.as_str() };
            !default_val.is_empty() && c.value != default_val
        })
    });

    // Fail fast if the requested provider/model quota pool is completely spent (0%).
    let glance = offer.quota.as_ref().and_then(|q| q.glance_window((!model_name.is_empty()).then_some(&model_name)));
    let spent = offer.quota.as_ref().is_some_and(|q| q.spent) || glance.is_some_and(|w| w.remaining_pct == 0);
    if spent {
        bail!("{} has no quota left on {}. {}", offer.name, aim.computer, healthy_alternatives(&enabled, &offer.id));
    }
    let low_quota = glance.filter(|w| w.remaining_pct > 0 && w.remaining_pct <= routing::LOW_QUOTA_PCT).map(|w| {
        let label = if w.label.is_empty() { "quota".to_owned() } else { w.label.clone() };
        (label, w.remaining_pct)
    });

    Ok(Some(ResolvedLaunch {
        agent_id: offer.id.clone(),
        agent_name: offer.name.clone(),
        chosen: resolved_chosen,
        model_name,
        effort_name,
        default_model,
        non_default,
        low_quota,
        team_access: offer.team_access,
        enabled_agents: enabled.into_iter().cloned().collect(),
        routed_provider,
        routing_note,
    }))
}

fn pause_reason(launch: &ResolvedLaunch, models: AgentModelChoice) -> Option<String> {
    let mut parts = Vec::new();
    if launch.team_access == AgentTeamAccess::Ask {
        parts.push(format!("{} asks for your approval in Teams", launch.agent_name));
    }
    if let Some((label, pct)) = &launch.low_quota {
        parts.push(format!("{} {label} quota is at {pct}%", launch.agent_name));
    }
    if models >= AgentModelChoice::DefaultsOnly && launch.non_default {
        if !launch.model_name.is_empty()
            && !launch.default_model.is_empty()
            && launch.model_name != launch.default_model
        {
            parts.push(format!("Requested {} instead of default {}", launch.model_name, launch.default_model));
        } else if !launch.effort_name.is_empty() {
            parts.push(format!("Requested non-default option ({})", launch.effort_name));
        } else {
            parts.push("Requested a non-default model or option".to_owned());
        }
    }
    (!parts.is_empty()).then(|| parts.join(" \u{00b7} "))
}

fn build_errand_offer(aim: &Aim, launch: &ResolvedLaunch, reason: String) -> ErrandOffer {
    let folders = aim.folders.iter().map(|folder| folder_name(folder).to_owned()).collect();
    ErrandOffer {
        computer: aim.computer.clone(),
        here: matches!(aim.place, Place::Here),
        folders,
        agent_id: launch.agent_id.clone(),
        agent_name: launch.agent_name.clone(),
        chosen: launch.chosen.clone(),
        model_name: launch.model_name.clone(),
        effort_name: launch.effort_name.clone(),
        default_model: launch.default_model.clone(),
        non_default: launch.non_default,
        pause_reason: reason,
        agents: launch.enabled_agents.clone(),
    }
}

fn apply_override(
    aim: &mut Aim,
    launch: Option<&ResolvedLaunch>,
    override_agent: Option<String>,
    override_chosen: Vec<Chosen>,
) {
    let has_override = override_agent.as_deref().is_some_and(|a| !a.trim().is_empty()) || !override_chosen.is_empty();
    if !has_override {
        return;
    }
    let orig_agent = aim.resolved_agent_name();
    let orig_model = aim.model_name.clone();
    let orig_label = match (orig_agent.is_empty(), orig_model.is_empty()) {
        (false, false) => format!("{orig_agent} \u{00b7} {orig_model}"),
        (false, true) => orig_agent.clone(),
        (true, false) => orig_model.clone(),
        (true, true) => String::new(),
    };

    if let Some(new_agent) = override_agent.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) {
        aim.agent = Some(new_agent.clone());
        if let Some(found) = launch.and_then(|l| {
            l.enabled_agents.iter().find(|a| a.id == new_agent || a.name.eq_ignore_ascii_case(&new_agent))
        }) {
            aim.agent_name = found.name.clone();
        } else {
            aim.agent_name = new_agent;
        }
    }
    if !override_chosen.is_empty() {
        aim.chosen = override_chosen;
    } else if launch.is_some_and(|l| aim.agent.as_deref() != Some(l.agent_id.as_str())) {
        // When the person switched providers without picking specific options, clear stale option
        // overrides from the previous provider so the new provider uses its own defaults.
        aim.chosen.clear();
    }

    // Recompute resolved display names from the selected provider's cached options.
    if let Some(offer) = launch.and_then(|l| {
        let key = aim.agent.as_deref().unwrap_or(&l.agent_id);
        l.enabled_agents.iter().find(|a| a.id == key || a.name.eq_ignore_ascii_case(key))
    }) {
        aim.agent_name = offer.name.clone();
        aim.model_name = offer
            .options
            .iter()
            .find(|o| o.kind() == Some(OptionKind::Model))
            .map(|o| active_option_name(o, &aim.chosen))
            .unwrap_or_default();
        aim.effort_name = offer
            .options
            .iter()
            .find(|o| o.kind() == Some(OptionKind::Effort))
            .map(|o| active_option_name(o, &aim.chosen))
            .unwrap_or_default();
    }

    let same_agent = aim.resolved_agent_name() == orig_agent;
    let same_model = aim.model_name == orig_model;
    if !same_agent {
        aim.swapped_from = orig_label;
    } else if !same_model && !orig_model.is_empty() {
        aim.swapped_from = orig_model;
    }
}

async fn allowed(
    host: &Host,
    entry: &Entry,
    aim: &mut Aim,
    text: &str,
    launch: Option<&ResolvedLaunch>,
    models: AgentModelChoice,
) -> Result<(), String> {
    let rule = aim.rule();
    let is_unasked = host.unasked(&rule);
    let reason = launch.and_then(|l| pause_reason(l, models));
    let guarded = reason.is_some() || (models == AgentModelChoice::PersonPicks && launch.is_some());
    // Triggers 1 to 5, of which the last four are guardrails that "Always" cannot lift:
    // - Trigger 1: computer is not auto-allowed (`!is_unasked`).
    // - Trigger 2: guardrail is "My defaults only" and agent requested a non-default model/option.
    // - Trigger 3: requested model's quota pool is running low (<= 15%).
    // - Trigger 4: guardrail is "Let me pick" and a new session is started.
    // - Trigger 5: target provider is set to "Ask" in Settings -> Teams.
    if is_unasked && !guarded {
        return Ok(());
    }
    let id = entry.now.borrow().id.clone();
    let called = aim.called();
    let offer = launch.map(|l| build_errand_offer(aim, l, reason.clone().unwrap_or_default()));
    let include_always = !is_unasked && !guarded;
    let answered = host
        .raise_with_overrides(&entry.session, request(&id, aim, text, offer, include_always))
        .map_err(|why| format!("The person could not be asked, so nothing was passed to {called}: {why}"))?;
    match answered.await {
        Ok(reply) if reply.choice == YES => {
            apply_override(aim, launch, reply.override_agent, reply.override_chosen);
            Ok(())
        }
        Ok(reply) if reply.choice == ALWAYS => {
            let _ = host.set_unasked(&rule, true);
            apply_override(aim, launch, reply.override_agent, reply.override_chosen);
            Ok(())
        }
        Ok(_) => Err(format!("The person said no: nothing was passed to {called}.")),
        Err(_) => Err(format!("The session ended before the person answered: nothing was passed to {called}.")),
    }
}

async fn run(
    host: Arc<Host>,
    entry: Arc<Entry>,
    in_flight: Arc<Mutex<HashMap<String, (String, String)>>>,
    mut aim: Aim,
    text: String,
    from: Asker,
    _handing: Option<HandingGuard>,
) {
    let _tracking = host.track_errand(&entry.session);
    let failed = |why: anyhow::Error| {
        let why = format!("{why:#}");
        host.step(&entry.session, &brief(&why));
        entry.stands(ErrandState::Failed, why);
    };
    if aim.to.is_none()
        && !aim.mode.is_detached()
        && let Err(why) = host.check_team_live_limit_async(&entry.session).await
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
    let mut surveyed_load: Option<HashMap<String, usize>> = None;
    if aim.auto_computer {
        entry.stands(ErrandState::Reaching, "Selecting the best computer.".to_owned());
        let inherited = match folders::inherited_projects_for_auto(&host, &entry.session, &aim) {
            Ok(projects) => projects,
            Err(why) => return failed(why),
        };
        let computers = match survey::survey(&host, None).await {
            Ok(all) => all,
            Err(why) => return failed(why),
        };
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
        let matches: Vec<_> =
            computers.iter().filter(|comp| comp.sessions.iter().any(|s| s.id == target_session)).collect();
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
    entry.stands(ErrandState::Reaching, format!("Reaching {}.", aim.computer));
    let (heard, mut updates) = mpsc::unbounded_channel();
    let there =
        Client::connect_with(aim.door(&host), SubscribeMode::Light { session: aim.to.clone() }, move |update| {
            drop(heard.send(update))
        });
    let want_remote_settings = aim.to.is_none() && matches!(aim.place, Place::There(_));
    let need_remote_overview = want_remote_settings && surveyed_load.is_none();
    let (latest, remote_settings, remote_overview) =
        match follow::reached(&aim.computer, &there, want_remote_settings, need_remote_overview, &mut updates).await {
            Ok(got) => got,
            Err(why) => return failed(why),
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
            let resolved = match resolve_launch_with_access(&aim, settings, &active_load, &caller_access) {
                Ok(resolved) => resolved,
                Err(why) => {
                    drop(guard_map);
                    return failed(why);
                }
            };
            let route_guard = resolved.as_ref().map(|r| {
                guard_map.insert(errand_id.clone(), (computer_key.clone(), r.agent_name.trim().to_ascii_lowercase()));
                RouteGuard { in_flight: in_flight.clone(), errand_id, computer_key }
            });
            drop(guard_map);
            (resolved, route_guard)
        }
        None => (None, None),
    };
    if let Some(resolved) = &launch {
        aim.agent_name = resolved.agent_name.clone();
        aim.chosen = resolved.chosen.clone();
        aim.model_name = resolved.model_name.clone();
        aim.effort_name = resolved.effort_name.clone();
        if aim.agent.is_some() || resolved.routed_provider {
            aim.agent = Some(resolved.agent_id.clone());
        }
    }
    if let Err(why) = folders::resolve_folders(&host, &entry.session, &mut aim) {
        return failed(why);
    }
    let theirs = target_settings.as_ref().map(HostSettings::agent_model_choice).unwrap_or_default();
    let models = host.agent_model_choice().max(theirs);
    entry.stands(ErrandState::Asking, String::new());
    if let Err(why) = allowed(&host, &entry, &mut aim, &text, launch.as_ref(), models).await {
        return entry.stands(ErrandState::Refused, why);
    }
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
    if let Some(note) = launch.as_ref().and_then(|r| r.routing_note.as_deref())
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
        let mut following =
            follow::Following { host: &host, entry: &entry, aim: &aim, there: &there, updates: &mut updates };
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
    let mut following =
        follow::Following { host: &host, entry: &entry, aim: &aim, there: &there, updates: &mut updates };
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
        if asked.to.is_none() && !asked.mode.is_detached() {
            host.check_team_live_limit(session)?;
        }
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
        tokio::spawn(run(host.clone(), entry, self.in_flight.clone(), aim, text.to_owned(), from, handing));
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
        let wait = Duration::from_secs(if wait == 0 { USUAL } else { wait.min(LONGEST) });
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
        Computer { id: HostId(id.to_owned()), name: name.to_owned(), unasked: false, reach: Vec::new() }
    }

    fn aim(place: Place, to: Option<&str>) -> Aim {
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

    fn sample_settings() -> HostSettings {
        use icebow_proto::{AgentOption, AgentQuota, OptionChoice, QuotaWindow};
        HostSettings {
            taking: Some("Claude Code".into()),
            agents: vec![
                AgentOffer {
                    id: "claude-agent-acp".into(),
                    name: "Claude Code".into(),
                    found: true,
                    signed_in: Some(true),
                    options: vec![
                        AgentOption {
                            id: "model".into(),
                            name: "Model".into(),
                            category: "model".into(),
                            current: "claude-sonnet-4-6".into(),
                            chosen: "claude-sonnet-4-6".into(),
                            choices: vec![
                                OptionChoice {
                                    value: "claude-sonnet-4-6".into(),
                                    name: "Sonnet 4.6".into(),
                                    about: String::new(),
                                },
                                OptionChoice {
                                    value: "claude-opus-4-6".into(),
                                    name: "Opus 4.6".into(),
                                    about: String::new(),
                                },
                            ],
                            ..AgentOption::default()
                        },
                        AgentOption {
                            id: "effort".into(),
                            name: "Effort".into(),
                            category: "effort".into(),
                            current: "medium".into(),
                            chosen: String::new(),
                            choices: vec![
                                OptionChoice { value: "low".into(), name: "Low".into(), about: String::new() },
                                OptionChoice { value: "medium".into(), name: "Medium".into(), about: String::new() },
                                OptionChoice { value: "high".into(), name: "High".into(), about: String::new() },
                            ],
                            ..AgentOption::default()
                        },
                    ],
                    quota: Some(AgentQuota {
                        windows: vec![QuotaWindow {
                            id: "5h".into(),
                            label: "5h".into(),
                            remaining_pct: 60,
                            window_mins: 300,
                            ..QuotaWindow::default()
                        }],
                        ..AgentQuota::default()
                    }),
                    ..AgentOffer::default()
                },
                AgentOffer {
                    id: "codex".into(),
                    name: "Codex".into(),
                    found: true,
                    signed_in: Some(false),
                    ..AgentOffer::default()
                },
                AgentOffer {
                    id: "antigravity".into(),
                    name: "Antigravity".into(),
                    found: true,
                    disabled: true,
                    ..AgentOffer::default()
                },
            ],
            ..HostSettings::default()
        }
    }

    #[test]
    fn resolve_launch_validates_models_effort_disabled_and_signed_out_honestly() {
        let settings = sample_settings();

        // Matches model by display name and effort by value; marks non-default.
        let mut req = aim(Place::Here, None);
        req.agent = Some("Claude Code".into());
        req.model = Some("Opus 4.6".into());
        req.effort = Some("high".into());
        let empty = HashMap::new();
        let resolved = resolve_launch(&req, &settings, &empty).unwrap().unwrap();
        assert_eq!(resolved.agent_id, "claude-agent-acp");
        assert_eq!(resolved.model_name, "Opus 4.6");
        assert_eq!(resolved.effort_name, "High");
        assert_eq!(resolved.default_model, "Sonnet 4.6");
        assert!(resolved.non_default);
        assert!(resolved.low_quota.is_none());

        // Its handle, as agents are told it, names it too, also when it cannot be started.
        for handle in ["@claude", "claude"] {
            req.agent = Some(handle.into());
            let called = resolve_launch(&req, &settings, &empty).unwrap().unwrap();
            assert_eq!(called.agent_id, "claude-agent-acp", "{handle}");
        }
        let mut off = aim(Place::Here, None);
        off.agent = Some("@agy".into());
        let err = resolve_launch(&off, &settings, &empty).unwrap_err().to_string();
        assert!(err.contains("Antigravity is turned off"), "{err}");

        // Trigger 2 fires only when agents are kept to the defaults.
        assert!(pause_reason(&resolved, AgentModelChoice::Any).is_none());
        let reason = pause_reason(&resolved, AgentModelChoice::DefaultsOnly).unwrap();
        assert!(reason.contains("Opus 4.6") && reason.contains("Sonnet 4.6"), "{reason}");

        // Unknown model fails with available choices.
        let mut bad_model = aim(Place::Here, None);
        bad_model.model = Some("gpt-99".into());
        let err = resolve_launch(&bad_model, &settings, &empty).unwrap_err().to_string();
        assert!(err.contains("Sonnet 4.6") && err.contains("Opus 4.6"), "{err}");

        // Disabled provider is rejected with healthy alternatives.
        let mut disabled = aim(Place::Here, None);
        disabled.agent = Some("antigravity".into());
        let err = resolve_launch(&disabled, &settings, &empty).unwrap_err().to_string();
        assert!(err.contains("turned off") && err.contains("Claude Code"), "{err}");

        // Signed-out provider fails fast without silently downgrading.
        let mut signed_out = aim(Place::Here, None);
        signed_out.agent = Some("codex".into());
        let err = resolve_launch(&signed_out, &settings, &empty).unwrap_err().to_string();
        assert!(err.contains("signed out") && err.contains("Claude Code"), "{err}");
    }

    #[test]
    fn low_quota_triggers_pause_and_spent_quota_fails_fast() {
        let empty = HashMap::new();
        let mut settings = sample_settings();
        settings.agents[0].quota.as_mut().unwrap().windows[0].remaining_pct = 12;
        let req = aim(Place::Here, None);
        let resolved = resolve_launch(&req, &settings, &empty).unwrap().unwrap();
        assert_eq!(resolved.low_quota, Some(("5h".into(), 12)));
        let reason = pause_reason(&resolved, AgentModelChoice::Any).unwrap();
        assert!(reason.contains("12%"), "{reason}");

        settings.agents[0].quota.as_mut().unwrap().windows[0].remaining_pct = 0;
        let err = resolve_launch(&req, &settings, &empty).unwrap_err().to_string();
        assert!(err.contains("no quota left"), "{err}");
    }

    #[test]
    fn auto_agent_routes_around_spent_and_busy_providers_and_rejects_provider_options() {
        use icebow_proto::{AgentQuota, QuotaWindow};
        let mut settings = sample_settings();
        settings.agent = AGENT_AUTO.into();
        // Make Codex healthy with 90% quota.
        settings.agents[1].signed_in = Some(true);
        settings.agents[1].quota = Some(AgentQuota {
            windows: vec![QuotaWindow {
                id: "5h".into(),
                label: "5h".into(),
                remaining_pct: 90,
                window_mins: 300,
                ..QuotaWindow::default()
            }],
            ..AgentQuota::default()
        });
        // Claude at 0% -> omitted agent routes automatically to Codex instead of failing fast.
        settings.agents[0].quota.as_mut().unwrap().windows[0].remaining_pct = 0;
        settings.agents[0].quota.as_mut().unwrap().spent = true;
        let empty = HashMap::new();
        let req = aim(Place::Here, None);
        let resolved = resolve_launch(&req, &settings, &empty).unwrap().unwrap();
        assert_eq!(resolved.agent_id, "codex");
        assert!(resolved.routed_provider);
        assert!(resolved.routing_note.as_deref().is_some_and(|n| n.contains("no quota left")));

        // Both healthy, Claude busy -> explicit agent "auto" picks idle Codex.
        settings.agents[0].quota.as_mut().unwrap().windows[0].remaining_pct = 85;
        settings.agents[0].quota.as_mut().unwrap().spent = false;
        let mut busy = HashMap::new();
        busy.insert("claude code".into(), 2);
        let mut auto_req = aim(Place::Here, None);
        auto_req.agent = Some("auto".into());
        let balanced = resolve_launch(&auto_req, &settings, &busy).unwrap().unwrap();
        assert_eq!(balanced.agent_id, "codex");
        assert!(balanced.routed_provider);

        // Combining agent "auto" with provider-specific model fails clearly.
        auto_req.model = Some("Opus 4.6".into());
        let err = resolve_launch(&auto_req, &settings, &empty).unwrap_err().to_string();
        assert!(err.contains("Cannot combine agent \"auto\""), "{err}");

        // Requesting `model` or `effort` without an explicit `agent` pins the validated provider
        // (`routed_provider == true`) so `Saying.agent` cannot drift under load at send time.
        let mut model_only = aim(Place::Here, None);
        model_only.model = Some("Opus 4.6".into());
        let pinned = resolve_launch(&model_only, &settings, &busy).unwrap().unwrap();
        assert_eq!(pinned.agent_id, "claude-agent-acp");
        assert!(pinned.routed_provider, "option-validated launch must pin provider");
    }

    #[test]
    fn inline_override_updates_model_and_records_swapped_from() {
        let empty = HashMap::new();
        let settings = sample_settings();
        let mut req = aim(Place::Here, None);
        req.agent = Some("claude-agent-acp".into());
        req.model = Some("Opus 4.6".into());
        let resolved = resolve_launch(&req, &settings, &empty).unwrap().unwrap();
        req.agent_name = resolved.agent_name.clone();
        req.model_name = resolved.model_name.clone();
        req.chosen = resolved.chosen.clone();

        apply_override(
            &mut req,
            Some(&resolved),
            Some("claude-agent-acp".into()),
            vec![Chosen { id: "model".into(), value: "claude-sonnet-4-6".into() }],
        );
        assert_eq!(req.model_name, "Sonnet 4.6");
        assert_eq!(req.swapped_from, "Opus 4.6");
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

    #[test]
    fn team_access_blocks_manual_only_pauses_ask_and_honors_stricter_caller_policy() {
        let mut settings = sample_settings();
        settings.agents[1].signed_in = Some(true);
        settings.agents[1].team_access = AgentTeamAccess::ManualOnly;

        let empty = HashMap::new();
        let no_caller = HashMap::new();
        let mut req_codex = aim(Place::Here, None);
        req_codex.agent = Some("codex".into());
        let err = resolve_launch_with_access(&req_codex, &settings, &empty, &no_caller).unwrap_err().to_string();
        assert!(err.contains("manual-only") && err.contains("Claude Code"), "{err}");

        // Ask succeeds launch resolution and triggers a non-bypassable pause reason.
        settings.agents[1].team_access = AgentTeamAccess::Ask;
        let resolved = resolve_launch_with_access(&req_codex, &settings, &empty, &no_caller).unwrap().unwrap();
        assert_eq!(resolved.team_access, AgentTeamAccess::Ask);
        let reason = pause_reason(&resolved, AgentModelChoice::Any).unwrap();
        assert!(reason.contains("Codex") && reason.contains("approval"), "{reason}");

        // Caller's stricter ManualOnly policy overrides target's Ask/Allowed policy.
        let mut caller_access = HashMap::new();
        caller_access.insert("codex".into(), AgentTeamAccess::ManualOnly);
        let err = resolve_launch_with_access(&req_codex, &settings, &empty, &caller_access).unwrap_err().to_string();
        assert!(err.contains("manual-only"), "{err}");

        // Auto routing refuses cleanly when every enabled provider is restricted.
        settings.agent = AGENT_AUTO.into();
        settings.agents[0].team_access = AgentTeamAccess::ManualOnly;
        settings.agents[1].team_access = AgentTeamAccess::Ask;
        let mut auto_req = aim(Place::Here, None);
        auto_req.agent = Some("auto".into());
        let err = resolve_launch_with_access(&auto_req, &settings, &empty, &no_caller).unwrap_err().to_string();
        assert!(err.contains("Settings \u{2192} Teams"), "{err}");

        // Custom default agent passes through untouched even when other built-in providers exist.
        let mut custom = sample_settings();
        custom.agent = icebow_proto::AGENT_CUSTOM.into();
        custom.command = "my-custom-agent".into();
        let req_default = aim(Place::Here, None);
        assert!(resolve_launch_with_access(&req_default, &custom, &empty, &no_caller).unwrap().is_none());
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
}
