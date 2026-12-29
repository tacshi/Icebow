//! The sessions on this host: a person's or an agent's request starts or goes on with one, its
//! agent is started and heard, and each turn is kept, settled, forked or rewound.

mod attend;
mod brought;
mod canvases;

pub(in crate::host) use canvases::Stage;
mod compact;
use compact::recap;
mod dev_servers;
#[cfg(test)]
mod exit_tests;
mod gates;
mod recover;
mod rewind;
mod settle;
mod sidecars;
mod tidy;
mod waiting;
mod watches;

pub(in crate::host) use watches::WatchRequest;

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    AGENT_AUTO, Base, Branching, Call, Event, ForgeRemote, HandedFile, Item, OptionKind, Point, Project, ProjectId,
    Quote, Saying, Seq, SessionId, SessionState, SessionSummary, StepDetail, StepStatus, Task, active_option_name,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use self::rewind::{FileLocks, Rewinds};
use super::{
    activity::Activity,
    asking::{Asking, Ended},
    git::{ci_watch::CiWatch, landings::Landings},
    plugins::PluginManager,
    results::Results,
    setup::{Has, Setup},
    shared::{Awaited, Change, OneEach, Returns, SaidOnce, Screen, Shared},
};
use crate::{
    agent::{self, Ask, Start},
    attached::{self, Pointed},
    files::{
        self, ci,
        forge::{ForgeProvider, ForgeRegistry},
    },
    machine::{
        program::Program,
        terminals::{Terminals, run},
    },
    projects,
    store::{Begun, PendingPrepare, Store, Taken, Timed},
};

/// What a new session says while its worktree is made, before its agent starts.
const PREPARING: &str = "Preparing worktree\u{2026}";
/// What a session says while the agent that another takes over from is still there.
const LEAVING: &str = "Waiting for the previous agent to stop\u{2026}";

#[derive(Debug, Clone)]
pub(super) struct PrepareSpec {
    pub(super) repos: Vec<ForgeRemote>,
    pub(super) branching: Branching,
    pub(super) preferred_base: Option<String>,
}

impl PrepareSpec {
    pub(super) fn initial_busy(&self) -> String {
        if let Some(first) = self.repos.first() {
            format!("Fetching {} from {}\u{2026}", first.repo, first.host)
        } else {
            PREPARING.to_owned()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Sent {
    pub session: SessionId,
    pub turn: Option<u64>,
    pub held: Option<String>,
}

struct QueueClaim<'a> {
    id: &'a str,
    begun: Option<Begun>,
}

enum QueueMode<'a, 'b> {
    Live,
    Release(&'b mut QueueClaim<'a>),
    Steer(&'a str),
}

/// Who initiated a turn sent into a session, so automated/plugin wakes never masquerade as
/// direct user input (resetting CI-fix/team wake caps or erasing unsent drafts).
#[derive(Debug, Clone, PartialEq, Eq)]
enum TurnOrigin {
    User,
    Automated,
    Plugin(String),
}

impl TurnOrigin {
    fn plugin(&self) -> Option<&str> {
        match self {
            Self::Plugin(plugin) => Some(plugin.as_str()),
            Self::User | Self::Automated => None,
        }
    }

    fn from_held(sent: &Value) -> Self {
        if let Some(plugin) = sent["origin_plugin"].as_str() {
            Self::Plugin(plugin.to_owned())
        } else if sent["automated"].as_bool() == Some(true) {
            Self::Automated
        } else {
            Self::User
        }
    }
}

impl Sent {
    pub(super) fn answer(&self) -> Value {
        let mut answer = json!({ "session": self.session });
        if let Some(turn) = self.turn {
            answer["turn"] = json!(turn);
        }
        if let Some(held) = &self.held {
            answer["held"] = json!(held);
            answer["tracks_delivery"] = json!(true);
        }
        answer
    }
}

fn first_repository(mut folders: Vec<PathBuf>, is_repository: impl Fn(&Path) -> bool) -> PathBuf {
    let at = folders.iter().position(|folder| is_repository(folder)).unwrap_or(0);
    folders.swap_remove(at)
}

/// Where a new session's work goes: as explicitly requested, or for a human-started session on a
/// new branch from the latest trunk so work never lands on a dirty checkout. Agent-spawned sessions
/// (`said.from.is_some()`) stay in the folder they were given so collaborating sessions share the
/// same working tree unless they explicitly ask for a worktree.
fn branching(said: &Saying) -> Branching {
    if let Some(branching) = &said.branching {
        return branching.clone();
    }
    if said.from.is_some() {
        return Branching::Here;
    }
    Branching::New { from: Base::Trunk }
}

pub(crate) const MOST_HOPS: u32 = 3;

struct Live {
    id: u64,
    name: String,
    asks: mpsc::UnboundedSender<Ask>,
    turn: u64,
    steers: bool,
    outputs: HashMap<String, Option<PathBuf>>,
    agent_tasks: Vec<Task>,
    user_stops: HashSet<String>,
    busy: Busy,
    words: agent::Words,
    compaction: Option<compact::ActiveCompaction>,
    compaction_guard: compact::CompactionGuard,
    /// Last time this live runner started or ticked its `attend()` monitor loop, used by the
    /// host-wide sweep monitor to catch turns wedged before `attend()` begins.
    last_progress: Instant,
    /// Pending user quiet-turn actions ("Keep waiting" snooze / "Ask agent" check-in).
    quiet: recover::QuietControl,
}

/// Ensures `Live` detachment and stuck-turn recovery still run if a session's spawned agent task
/// panics or is aborted before reaching normal `agent_exited`.
struct AgentExitGuard {
    host: Arc<Sessions>,
    session: SessionId,
    id: u64,
    browser: Option<agent::Browser>,
    armed: bool,
}

impl Drop for AgentExitGuard {
    fn drop(&mut self) {
        if !self.armed || !std::thread::panicking() {
            return;
        }
        let host = Arc::clone(&self.host);
        let session = self.session.clone();
        let id = self.id;
        let browser = self.browser.take();
        let replaced = host.finish_agent_exit_sync(&session, id, true);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                host.finish_agent_exit_async(session, browser, replaced).await;
            });
        }
    }
}

#[derive(Default)]
struct Busy {
    told: Option<String>,
    job: Option<String>,
    tools: Vec<(Option<String>, String)>,
}

impl Busy {
    fn shown(&self) -> Option<String> {
        self.job.clone().or_else(|| self.tools.last().map(|(_, t)| t.clone())).or_else(|| self.told.clone())
    }

    pub(super) fn has_tool(&self) -> bool {
        self.job.is_some() || !self.tools.is_empty()
    }

    fn set_tool(&mut self, text: Option<String>, call: Option<String>) {
        match text {
            Some(text) => {
                match call.as_ref().and_then(|id| self.tools.iter_mut().find(|(c, _)| c.as_ref() == Some(id))) {
                    Some((_, kept)) => *kept = text,
                    None => self.tools.push((call, text)),
                }
            }
            None => {
                let pos = match &call {
                    Some(id) => self.tools.iter().rposition(|(c, _)| c.as_ref() == Some(id)),
                    None => self.tools.iter().rposition(|(c, _)| c.is_none()).or(self.tools.len().checked_sub(1)),
                };
                if let Some(pos) = pos {
                    self.tools.remove(pos);
                }
            }
        }
    }
}

type OnDoneHook = Box<dyn Fn(&SessionId, &str) -> bool + Send + Sync>;

pub(super) struct Sessions {
    shared: Arc<Shared>,
    forge: Arc<ForgeRegistry>,
    setup: Arc<Setup>,
    results: Arc<Results>,
    ci: Arc<CiWatch>,
    plugins: Arc<PluginManager>,
    activity: Arc<Activity>,
    landings: Arc<Landings>,
    stage: Stage,
    live: Mutex<HashMap<SessionId, Live>>,
    /// Also those let go, which are no longer in `live`, until their processes are gone.
    seats: attend::Seats,
    starts: AtomicU64,
    pace: Duration,
    tool: Option<Program>,
    asking: Asking,
    terminals: Arc<Terminals>,
    rewinds: Rewinds,
    file_locks: FileLocks,
    /// What was said with a `once` key, so a client that says it again after a drop is answered
    /// as the first time instead of starting a second turn.
    said_once: SaidOnce,
    worktrees: Mutex<()>,
    /// The agents sessions wait for, by name, each tried now and then until it works.
    waiting: Mutex<HashSet<String>>,
    /// Agents already tried in the current automatic failover chain for each session, so failover
    /// never loops back to an agent that just failed. Cleared when a turn completes normally.
    failover_tried: Mutex<HashMap<SessionId, HashSet<String>>>,
    /// Sessions that quota left does not show can work (`waiting::resume_from_quota`).
    quota_doubted: Mutex<HashSet<SessionId>>,
    /// Per-session `preview_act(eval)` approvals already granted through ACP `request_permission`.
    approved_preview_evals: Mutex<HashMap<SessionId, usize>>,
    /// The results that sessions which asked for them already have.
    returns: Returns,
    /// Members of teams being given what they have not read. It is one delivery at a time for each:
    /// what a second one finds read, the first one brought.
    board_deliveries: OneEach,
    /// Optional hook invoked right before `asking.end(session, Done, says)` (returns `true` to
    /// silently archive the session before notifying).
    on_done_hook: std::sync::OnceLock<OnDoneHook>,
    /// Team members being woken with what is new on their board.
    wakes: sidecars::Wakes,
    /// Monotonic per-host sequence counter for ordered `Call::TeamRemoteSync` peer updates.
    team_remote_sync_seq: AtomicU64,
    /// Host-managed background watches (GitHub Actions runs or workspace commands) per session.
    watches: watches::SessionWatches,
    /// Per-repository locks serializing concurrent managed clones/fetches.
    managed_locks: files::ManagedRepoLocks,
    /// Per-session cancellation triggers for in-flight managed repository clones/fetches.
    preparing_cancels: Mutex<HashMap<SessionId, oneshot::Sender<()>>>,
}

impl Sessions {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open(
        shared: Arc<Shared>,
        forge: Arc<ForgeRegistry>,
        setup: Arc<Setup>,
        results: Arc<Results>,
        ci: Arc<CiWatch>,
        plugins: Arc<PluginManager>,
        activity: Arc<Activity>,
        pace: Duration,
        tool: Option<Program>,
        terminals: Arc<Terminals>,
    ) -> Result<Arc<Self>> {
        let interrupted = shared.store().interrupt(recover::INTERRUPTED)?;
        let sync_seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| (d.as_millis() as u64).saturating_mul(1024).max(1));
        let sessions = Arc::new(Self {
            asking: Asking::new(shared.clone()),
            landings: Landings::new(shared.clone(), forge.clone()),
            stage: Stage::new(shared.clone()),
            shared,
            forge,
            setup,
            results,
            ci,
            plugins,
            activity,
            live: Mutex::new(HashMap::new()),
            seats: attend::Seats::default(),
            starts: AtomicU64::new(0),
            pace,
            tool,
            terminals,
            rewinds: Rewinds::default(),
            file_locks: FileLocks::default(),
            said_once: SaidOnce::default(),
            worktrees: Mutex::new(()),
            waiting: Mutex::new(HashSet::new()),
            failover_tried: Mutex::new(HashMap::new()),
            quota_doubted: Mutex::new(HashSet::new()),
            approved_preview_evals: Mutex::new(HashMap::new()),
            returns: Returns::default(),
            board_deliveries: OneEach::default(),
            on_done_hook: std::sync::OnceLock::new(),
            wakes: sidecars::Wakes::default(),
            team_remote_sync_seq: AtomicU64::new(sync_seed),
            watches: watches::SessionWatches::default(),
            managed_locks: files::ManagedRepoLocks::default(),
            preparing_cancels: Mutex::new(HashMap::new()),
        });
        sessions.sweep_empty_session_dirs();
        sessions.refresh_managed_configs();
        let going: Vec<SessionId> = interrupted.iter().map(|one| one.session.clone()).collect();
        sessions.start_team_listener(&going);
        sessions.recover_interrupted(interrupted);
        sessions.start_health_monitor();
        Ok(sessions)
    }

    pub(super) fn prune_empty_session_dirs(&self, session: &SessionId) {
        let live = self.live();
        if !live.contains_key(session) {
            self.results.prune_empty_session_dirs(session);
        }
    }

    pub(super) fn sweep_empty_session_dirs(&self) {
        for (session, path) in self.results.session_dir_candidates() {
            let live = self.live();
            if !live.contains_key(&session) {
                let _ = std::fs::remove_dir(&path);
            }
        }
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.shared.store()
    }

    fn tell(&self, change: Change) {
        self.shared.tell(change);
    }

    fn live(&self) -> MutexGuard<'_, HashMap<SessionId, Live>> {
        self.live.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn shell_folder(&self, session: Option<&SessionId>, chosen: &[ProjectId]) -> Result<PathBuf> {
        if let Some(session) = session {
            return Ok(first_repository(self.folders(session)?, |folder| folder.join(".git").exists()));
        }
        let known = self.store().projects()?;
        let picked: Vec<&Project> = known.iter().filter(|project| chosen.contains(&project.id)).collect();
        match picked.iter().find(|project| project.repository).or(picked.first()) {
            Some(project) => Ok(PathBuf::from(&project.path)),
            None => Ok(projects::home_dir().unwrap_or_else(|| self.shared.home().to_path_buf())),
        }
    }

    /// Resolves and validates a dev server working directory inside `session`'s workspace folders.
    pub(in crate::host) fn dev_server_folder(&self, session: &SessionId, requested: Option<&str>) -> Result<PathBuf> {
        let roots = self.folders(session)?;
        let base = first_repository(roots.clone(), |folder| folder.join(".git").exists());
        let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(base);
        };
        let path = Path::new(raw);
        let candidate = if path.is_absolute() { path.to_path_buf() } else { base.join(path) };
        let canonical = std::fs::canonicalize(&candidate)
            .with_context(|| format!("Dev server folder does not exist: {}", candidate.display()))?;
        if !canonical.is_dir() {
            bail!("Dev server folder is not a directory: {}", canonical.display());
        }
        let allowed =
            roots.iter().filter_map(|root| std::fs::canonicalize(root).ok()).any(|root| canonical.starts_with(&root));
        if !allowed {
            bail!("Dev server folder must stay inside this session's workspace folders.");
        }
        Ok(canonical)
    }

    /// Where the host's icebowd is now.
    pub(super) fn program(&self) -> Option<PathBuf> {
        self.tool.as_ref()?.now()
    }

    /// What the person chose of the agent's own options for a session, which its agent is told at
    /// once if it is running, even in the middle of a turn.
    pub(super) fn prefer(&self, session: &SessionId, option: &str, value: &str) -> Result<()> {
        let agent = self.setup.taking_for(session).map(|(agent, _)| agent).unwrap_or_default();
        self.setup.offered(&agent, option, value)?;
        let value = Some(value).filter(|value| !value.is_empty());
        if let Some(event) = self.store().prefer(session, option, value)? {
            self.tell(Change::Shell(event));
        }
        let chosen = self.chosen(session, &agent)?;
        if let Some(live) = self.live().get(session).filter(|live| !live.name.is_empty()) {
            let _ = live.asks.send(Ask::Choose(chosen));
        }
        Ok(())
    }

    /// Each of the agent's options as the session has it: its own choice, else what Settings has.
    /// Model options come first so model-dependent options such as reasoning effort are applied
    /// afterward and never reset by a model switch.
    fn chosen(&self, session: &SessionId, agent: &str) -> Result<Vec<(String, String)>> {
        let own = self.store().preferred(session)?;
        let mut ordered = self.setup.options_of(agent);
        ordered.sort_by_key(|opt| usize::from(opt.kind() != Some(icebow_proto::OptionKind::Model)));
        let chosen = |option: icebow_proto::AgentOption| {
            let offers = |value: &String| option.choices.iter().any(|choice| choice.value == *value);
            let for_this = own.iter().find(|chosen| chosen.id == option.id).map(|chosen| chosen.value.clone());
            let value = for_this.filter(offers).or(Some(option.chosen).filter(|value| !value.is_empty()))?;
            Some((option.id, value))
        };
        Ok(ordered.into_iter().filter_map(chosen).collect())
    }

    pub(super) fn light_snapshot(&self, session: Option<&SessionId>) -> Result<Event> {
        self.store().light_snapshot(session)
    }

    pub(super) fn recent_snapshot(
        &self,
        extra: Option<&SessionId>,
        limit: usize,
        include_projects: bool,
    ) -> Result<Event> {
        self.store().recent_snapshot(extra, limit, include_projects)
    }

    pub(super) fn summary(&self, session: &SessionId) -> Result<Option<SessionSummary>> {
        self.store().summary(session)
    }

    pub(super) fn reject_if_read_only_role(&self, session: &SessionId, tool: &str) -> Result<()> {
        if let Some(summary) = self.summary(session)?
            && let Some(sidecar) = summary.role
            && sidecar.access == icebow_proto::SidecarAccess::ReadOnly
        {
            bail!("Read-only sidecar `@{}` cannot call `{tool}`.", sidecar.handle);
        }
        Ok(())
    }

    pub(super) fn hops(&self, session: &SessionId) -> Result<u32> {
        self.store().hops(session)
    }

    pub(super) fn items_after(&self, session: &SessionId, cursor: Option<Seq>) -> Result<Vec<Timed>> {
        self.store().items_after(session, cursor)
    }

    pub(super) fn add_project(&self, path: &str) -> Result<()> {
        let mut folder = projects::look_project(path)?;
        if folder.repository
            && let Some(remote) = self.forge.detect_remote(&folder.path)
        {
            folder.slug = Some(remote.repo);
            folder.forge = Some(remote.kind);
            folder.forge_host = Some(remote.host);
        }
        let mut store = self.store();
        let taken: Vec<String> = store.projects()?.into_iter().map(|project| project.name).collect();
        let name = projects::name(&folder.path, &taken);
        let added = store.add_project(&name, &folder)?;
        drop(store);
        let Some(added) = added else { bail!("That folder is already a project.") };
        self.tell(Change::Shell(added));
        Ok(())
    }

    fn pointed(&self, session: &SessionId) -> Result<Pointed> {
        let store = self.store();
        let Event::Snapshot { sessions, .. } = store.snapshot()? else { bail!("a snapshot is a snapshot") };
        let known = sessions.into_iter().find(|known| known.id == *session);
        let known = known.context("A session that was pointed at is not on this host.")?;
        let (mut more, mut last) = (Vec::new(), None);
        for timed in store.conversation(session)? {
            match timed.item {
                Item::Said { text, .. } => more.push(text),
                Item::Message { text, .. } => last = Some(text),
                Item::Step { .. }
                | Item::Mentions { .. }
                | Item::Note { .. }
                | Item::Visual { .. }
                | Item::Canvas { .. }
                | Item::Role { .. }
                | Item::Spawned { .. }
                | Item::Picture { .. }
                | Item::Todos { .. }
                | Item::Proposal { .. }
                | Item::PluginCard { .. }
                | Item::Point { .. }
                | Item::Rewound { .. }
                | Item::Compacted { .. }
                | Item::Withdrawn { .. }
                | Item::CompletionReview { .. }
                | Item::Unknown => {}
            }
        }
        let unfinished = (known.state != SessionState::Done).then_some(known.says);
        Ok(Pointed {
            id: session.0.clone(),
            title: known.title,
            folders: store.folders(session)?,
            more,
            last,
            unfinished,
        })
    }

    pub(super) fn describe(&self, session: &SessionId) -> Result<Value> {
        let pointed = self.pointed(session)?;
        Ok(json!({ "title": pointed.title, "told": pointed.told() }))
    }

    pub(super) fn attach(&self, id: Option<&str>, name: &str, at: u64, data: &[u8]) -> Result<Value> {
        attached::put(self.shared.home(), id, name, at, data)
    }

    pub(super) fn send(self: &Arc<Self>, said: &Saying, screen: Screen) -> Result<Sent> {
        let sent = self.send_inner(said, screen, QueueMode::Live, TurnOrigin::User)?;
        if said.from.is_none()
            && let Some(session) = &said.session
        {
            let _ = self.clear_draft(session);
        }
        Ok(sent)
    }

    /// Sends an automated internal wake (PR Watch, background watch, or task-stop notice) without
    /// clearing the user's unsent draft or resetting human-turn wake budgets.
    pub(in crate::host) fn send_automated(self: &Arc<Self>, said: &Saying) -> Result<Sent> {
        self.send_inner_titled(said, Screen::Own, QueueMode::Live, TurnOrigin::Automated, None)
    }

    /// Starts a new scheduled session with an explicit clean display `title` so prepended run
    /// context (`Memory::LastSummary`) never pollutes the session title.
    pub(in crate::host) fn send_scheduled(self: &Arc<Self>, said: &Saying, title: &str) -> Result<Sent> {
        self.send_inner_titled(said, Screen::Own, QueueMode::Live, TurnOrigin::Automated, Some(title))
    }

    pub(super) fn send_from_plugin(self: &Arc<Self>, said: &Saying, plugin: &str) -> Result<Sent> {
        self.send_inner_titled(said, Screen::Own, QueueMode::Live, TurnOrigin::Plugin(plugin.to_owned()), None)
    }

    fn send_inner(
        self: &Arc<Self>,
        said: &Saying,
        screen: Screen,
        queue: QueueMode<'_, '_>,
        origin: TurnOrigin,
    ) -> Result<Sent> {
        self.send_inner_titled(said, screen, queue, origin, None)
    }

    fn send_inner_titled(
        self: &Arc<Self>,
        said: &Saying,
        screen: Screen,
        queue: QueueMode<'_, '_>,
        origin: TurnOrigin,
        explicit_title: Option<&str>,
    ) -> Result<Sent> {
        let origin_plugin = origin.plugin().map(str::to_owned);
        let is_user_turn = matches!(origin, TurnOrigin::User) && said.from.is_none();
        if is_user_turn && let Some(session) = &said.session {
            let _ = self.store().mark_schedule_run_taken_over(session);
        }
        let about: Vec<Quote> = said
            .about
            .iter()
            .map(|quote| Quote { words: quote.words.trim().to_owned(), reply: quote.reply.trim().to_owned() })
            .filter(|quote| !quote.words.is_empty())
            .collect();
        let replied = said.session.is_some() && about.iter().any(|quote| !quote.reply.is_empty());
        let has_sidecar_quote = about.iter().any(|quote| quote.quoted_sidecar().is_some());
        let has_files = said.files.iter().chain(&said.host_files).any(|file| !file.trim().is_empty());
        let promoting_team = said.session.is_some() && said.team.is_some();
        let text = said.text.trim();
        if text.is_empty() && !replied && !has_sidecar_quote && !has_files && !promoting_team {
            bail!("There was nothing to do: the request was empty.")
        }
        let hops = said.from.as_ref().map_or(0, |asker| asker.hops + 1);
        if hops > MOST_HOPS {
            bail!(
                "Agents have passed this work along {MOST_HOPS} times since the person last said something: it \
                 goes no further. Say what is needed in your own answer instead."
            )
        }
        if said.session.is_some() && (!said.folders.is_empty() || !said.repos.is_empty()) {
            bail!("A session goes on in the folders it began in: other folders need a new session.")
        }
        if let (Some(session), Some(_)) = (&said.session, &said.team) {
            self.validate_team_start(session)?;
        }
        let (choice, route_note) = match (&said.session, &said.agent) {
            (Some(_), Some(_)) => bail!("A session keeps the agent it began with: another agent needs a new session."),
            (Some(_), None) => (None, None),
            (None, asked) => {
                let (pinned, note) = self.setup.route_session(asked.as_deref())?;
                (Some(pinned), note)
            }
        };
        let agent = match (&said.session, &choice) {
            (Some(session), _) => self.setup.taking_for(session),
            (None, choice) => choice.as_deref().and_then(|choice| self.setup.taking_by(choice)),
        };
        let agent = agent.map(|(agent, _)| agent).unwrap_or_default();
        for chosen in &said.chosen {
            self.setup.offered(&agent, &chosen.id, &chosen.value)?;
        }
        let pointed: Vec<Pointed> = said.mentions.iter().map(|session| self.pointed(session)).collect::<Result<_>>()?;
        // Whatever is said to a session goes on in place of Icebow's retries of its turn.
        if let Some(session) = &said.session {
            self.forget_recovery(session);
            if is_user_turn {
                self.reset_team_wakes_on_user_message(session);
            }
        }
        // What the person says while the agent waits on a card (a plan, permission, or question)
        // dismisses the card and goes to the agent as soon as that turn finishes.
        if matches!(queue, QueueMode::Live)
            && is_user_turn
            && let Some(session) = &said.session
            && let Some((request, back)) = self.asking.dismiss_shown(session)
            && let Some(held) = self.hold(session, said, screen, &origin)?
        {
            let _ = self.choose(session, &request, &back, None, &[]);
            return Ok(Sent { session: session.clone(), turn: None, held: Some(held) });
        }
        let is_release = matches!(queue, QueueMode::Release(_));
        let steering = said
            .session
            .as_ref()
            .filter(|_| !is_release && origin_plugin.is_none())
            .and_then(|session| self.steering(session));
        if let QueueMode::Steer(held) = queue
            && steering.is_none()
            && let Some(session) = &said.session
        {
            return Ok(Sent { session: session.clone(), turn: None, held: Some(held.to_owned()) });
        }
        if matches!(queue, QueueMode::Live)
            && steering.is_none()
            && let Some(session) = &said.session
            && let Some(held) = self.hold(session, said, screen, &origin)?
        {
            return Ok(Sent { session: session.clone(), turn: None, held: Some(held) });
        }
        let (release_claim, steer_held_id) = match queue {
            QueueMode::Live => (None, None),
            QueueMode::Release(claim) => (Some(claim), None),
            QueueMode::Steer(held) => (None, Some(held)),
        };
        if steering.is_none()
            && is_user_turn
            && about.is_empty()
            && !has_files
            && said.mentions.is_empty()
            && said.providers.is_empty()
            && said.brought.is_empty()
            && said.ran.is_none()
            && let Some(session) = &said.session
            && let Some(instructions) = compact::parse_compact_slash(text)
        {
            let turn = self.compact_inner(session, instructions, icebow_proto::CompactMode::Auto, release_claim)?;
            return Ok(Sent { session: session.clone(), turn: Some(turn), held: None });
        }
        let mut files = attached::taken(self.shared.home(), &said.files, screen == Screen::Own)?;
        if !said.host_files.is_empty() {
            files.extend(attached::taken_host(self.shared.home(), &said.host_files)?);
        }
        let kept: Vec<HandedFile> =
            files.iter().filter_map(|file| attached::listed_file(self.shared.home(), file)).collect();
        let names: Vec<String> =
            files.iter().filter_map(|file| Some(file.file_name()?.to_string_lossy().into_owned())).collect();
        let asker =
            said.from.as_ref().map(|asker| format!("\u{201c}{}\u{201d} on {}", asker.title.trim(), asker.on.trim()));
        let (session, of, prepare) = match (&said.session, &choice) {
            (Some(session), _) => {
                let sent = kept.clone();
                let (about, from) = (about.clone(), asker.clone());
                let shown_text = match (text.is_empty(), &said.team) {
                    (true, Some(team_start)) => sidecars::team_start_moment(team_start),
                    _ => text.to_owned(),
                };
                let said = Item::Said { delivery: None, text: shown_text, about, from, files: sent };
                match steering {
                    Some(_) => {
                        if !self.steered(session, said, hops, steer_held_id)? {
                            return Ok(Sent {
                                session: session.clone(),
                                turn: None,
                                held: steer_held_id.map(str::to_owned),
                            });
                        }
                        (session.clone(), None, None)
                    }
                    None => {
                        let pending_spec = self.store().pending_prepare(session)?.map(|pending| PrepareSpec {
                            repos: pending.repos,
                            branching: pending.branching,
                            preferred_base: pending.preferred_base,
                        });
                        if pending_spec.is_some()
                            && let Ok(event) = self.store().set_prepare_failure(session, None)
                        {
                            self.tell(Change::Shell(event));
                        }
                        (
                            session.clone(),
                            Some(self.again(session, said, hops, release_claim, is_user_turn)?),
                            pending_spec,
                        )
                    }
                }
            }
            (None, choice) => {
                let branching = branching(said);
                let mut projects: Vec<(ProjectId, Option<files::Worktree>)> =
                    said.projects.iter().cloned().map(|id| (id, None)).collect();
                for folder in &said.folders {
                    let path = projects::look(folder)?.path;
                    let existing_tree = self.store().worktree_for_checkout(&path)?;
                    if let Some(tree) = existing_tree {
                        let origin = tree.origin.to_string_lossy();
                        let project_id = self.project_at(&origin)?;
                        let share_tree = matches!(branching, Branching::Here).then_some(tree);
                        projects.push((project_id, share_tree));
                    } else {
                        projects.push((self.project_at(folder)?, None));
                    }
                }
                let mut pending_repos: Vec<ForgeRemote> = Vec::new();
                if !said.repos.is_empty() {
                    let known = self.store().projects()?;
                    for remote in &said.repos {
                        let key = files::managed::canonical_key(remote);
                        if let Some(existing) =
                            known.iter().find(|project| project.canonical_repo_key().as_deref() == Some(key.as_str()))
                        {
                            if !projects.iter().any(|(id, _)| *id == existing.id) {
                                projects.push((existing.id.clone(), None));
                            }
                        } else if !pending_repos.iter().any(|seen| files::managed::canonical_key(seen) == key) {
                            pending_repos.push(remote.clone());
                        }
                    }
                }
                let choice = choice.as_deref().unwrap_or(AGENT_AUTO);
                let fallback = if !names.is_empty() {
                    attached::listed(&names)
                } else {
                    about
                        .iter()
                        .find_map(|quote| {
                            quote.quoted_sidecar().map(|(handle, body)| {
                                let lead = agent::opening(body);
                                if lead.is_empty() { format!("@{handle}") } else { lead }
                            })
                        })
                        .unwrap_or_default()
                };
                let session = self.begin_titled(text, &fallback, explicit_title, &projects, choice, hops, said)?;
                let carried_branching = matches!(branching, Branching::Existing { .. } | Branching::PullRequest { .. });
                let places = self.store().places(&session)?;
                let has_repo = places.iter().any(|place| files::is_repository(&place.path));
                let has_managed = places.iter().any(|place| files::is_managed_origin(&place.path));
                let prepare = if !pending_repos.is_empty() || has_managed {
                    Some(PrepareSpec {
                        repos: pending_repos,
                        branching,
                        preferred_base: said.preferred_base_branch.clone(),
                    })
                } else {
                    match branching {
                        Branching::Here => None,
                        Branching::New { .. } | Branching::PullRequest { .. } => has_repo.then(|| PrepareSpec {
                            repos: Vec::new(),
                            branching,
                            preferred_base: said.preferred_base_branch.clone(),
                        }),
                        Branching::Existing { .. } => {
                            self.work_apart(&session, &branching)?;
                            None
                        }
                    }
                };
                if carried_branching || said.links.iter().any(|link| link.kind == icebow_proto::GitHubKind::PullRequest)
                {
                    let _ = self.store().keep_carried(&session);
                }
                for link in &said.links {
                    let linked_ev = self.store().link_github_item(&session, link).ok();
                    if let Some(ev) = linked_ev {
                        self.tell(Change::Shell(ev));
                    }
                    if link.kind == icebow_proto::GitHubKind::PullRequest {
                        self.ci.watch_linked(&session, link);
                    }
                }
                if let Some(note) = &route_note {
                    self.moment(&session, note);
                }
                if let Some(ref from_asker) = said.from {
                    self.bind_remote_child_team_if_needed(&session, from_asker);
                }
                if let Some(asker) = &asker {
                    let options = self.setup.options_of(&agent);
                    let model = options
                        .iter()
                        .find(|o| o.kind() == Some(OptionKind::Model))
                        .map(|o| active_option_name(o, &said.chosen))
                        .unwrap_or_default();
                    let label = if !said.chosen.is_empty() && !agent.is_empty() && !model.is_empty() {
                        format!("Asked by the agent of {asker} ({agent} \u{00b7} {model})")
                    } else {
                        format!("Asked by the agent of {asker}")
                    };
                    self.moment(&session, &label);
                }
                (session, None, prepare)
            }
        };
        let fail_back = |why: anyhow::Error| -> anyhow::Error {
            if steering.is_none() && !is_release {
                let _ = self.asking.end(&session, SessionState::Stopped, &why.to_string());
            }
            why
        };
        for chosen in &said.chosen {
            self.prefer(&session, &chosen.id, &chosen.value).map_err(fail_back)?;
        }
        let attached = self.store().attach(&session, &kept);
        if let Some(event) = attached.map_err(fail_back)? {
            self.tell(Change::Shell(event));
        }
        if !names.is_empty() {
            self.moment(&session, &format!("Attached {}", attached::listed(&names)));
        }
        let (told_about, quoted) = self.quoted_pictures(said.session.as_ref(), &about);
        let files: Vec<PathBuf> = files.into_iter().chain(quoted).collect();
        let mut asked = attached::asked_about(&told_about, text);
        if let Some(ref team_start) = said.team {
            let (team_words, _) =
                self.apply_team_start(&session, team_start, said.session.is_some(), true).map_err(fail_back)?;
            if asked.trim().is_empty() {
                asked = team_words;
            } else {
                asked = format!("{asked}\n\n{team_words}");
            }
        }
        if let Some(ran) = &said.ran {
            asked = format!("{asked}\n\n{}", run::told(ran));
        }
        for other in &pointed {
            asked = format!("{asked}\n\n{}", other.told());
        }
        if !said.providers.is_empty() {
            for provider_output in self.provider_context_for_main(&session, &said.providers).map_err(fail_back)? {
                asked = format!("{asked}\n\n{provider_output}");
            }
        }
        for other in &said.brought {
            asked = format!("{asked}\n\n{}", attached::elsewhere(&other.text, &other.on));
        }
        if said.session.is_some()
            && let Ok(Some(failed)) = self.store().ci_to_tell(&session)
        {
            asked = format!("{asked}\n\n{}", ci::told(&failed));
        }
        if let Some(asker) = &said.from {
            asked = format!("{}\n\n{asked}", attached::asked_by(asker));
        }
        let telling = match &said.session {
            Some(_) => Some(self.tell_followup(&session, None, &asked).map_err(fail_back)?),
            None => None,
        };
        if let Some(telling) = &telling {
            asked.clone_from(&telling.asked);
        }
        if let Some(turn) = steering {
            let steered = {
                let mut live_map = self.live();
                if let Some(live) = live_map.get_mut(&session) {
                    let now = Instant::now();
                    let now_ms = recover::now_ms();
                    live.quiet.snooze_until = None;
                    live.quiet.pending_check_in = None;
                    live.quiet.pending_steer = Some((now, now_ms));
                    live.last_progress = now;
                    if live.asks.send(Ask::Steer { turn, text: asked.clone(), files: files.clone() }).is_ok() {
                        true
                    } else {
                        live.quiet.pending_steer = None;
                        false
                    }
                } else {
                    false
                }
            };
            if steered {
                if let Some(telling) = &telling {
                    self.commit_telling(telling);
                }
                return Ok(Sent { session, turn: Some(turn), held: None });
            }
            // The live agent closed before the steer reached it; start a fresh turn instead of
            // overwriting the finished turn's before-snapshot.
            let sent = kept.clone();
            let shown_text = match (text.is_empty(), &said.team) {
                (true, Some(team_start)) => sidecars::team_start_moment(team_start),
                _ => text.to_owned(),
            };
            let item = Item::Said { delivery: None, text: shown_text, about, from: asker, files: sent };
            let of = self.again(&session, item, hops, None, is_user_turn)?;
            let turn = self.store().turn(&session);
            let turn = turn.inspect_err(|why| {
                let _ = self.asking.end(&session, SessionState::Stopped, &why.to_string());
            })?;
            self.ask(&session, &asked, files, Some(of), origin_plugin.clone()).inspect_err(|why| {
                let _ = self.asking.end(&session, SessionState::Stopped, &why.to_string());
            })?;
            if let Some(telling) = &telling {
                self.commit_telling(telling);
            }
            return Ok(Sent { session, turn: Some(turn), held: None });
        }
        let turn = self.store().turn(&session);
        let turn = turn.map_err(fail_back)?;
        if let Some(ref spec) = prepare {
            let pending = PendingPrepare {
                repos: spec.repos.clone(),
                branching: spec.branching.clone(),
                preferred_base: spec.preferred_base.clone(),
                prompt: asked.clone(),
                files: files.iter().map(|path| path.to_string_lossy().into_owned()).collect(),
                turn: Some(turn),
            };
            self.store().set_pending_prepare(&session, &pending).map_err(fail_back)?;
        }
        let (turn_of, ask) = self.turn_ask(&session, &asked, files, of, origin_plugin).map_err(fail_back)?;
        self.hand(&session, turn_of, ask, prepare).map_err(fail_back)?;
        if let Some(telling) = &telling {
            self.commit_telling(telling);
        }
        Ok(Sent { session, turn: Some(turn), held: None })
    }

    fn hold(&self, session: &SessionId, said: &Saying, screen: Screen, origin: &TurnOrigin) -> Result<Option<String>> {
        let sent = Call::Send(Saying { projects: Vec::new(), session: Some(session.clone()), ..said.clone() });
        let sent = json!({
            "own": screen == Screen::Own,
            "origin_plugin": origin.plugin(),
            "automated": matches!(origin, TurnOrigin::Automated),
            "call": sent,
        });
        let replies = said.about.iter().map(|quote| quote.reply.trim()).filter(|reply| !reply.is_empty());
        let shown = match said.text.trim() {
            "" => {
                let replied = replies.collect::<Vec<_>>().join(" ");
                if !replied.is_empty() {
                    replied
                } else {
                    let names: Vec<String> = said
                        .files
                        .iter()
                        .chain(&said.host_files)
                        .filter_map(|file| Path::new(file).file_name().map(|n| n.to_string_lossy().into_owned()))
                        .collect();
                    if !names.is_empty() {
                        attached::listed(&names)
                    } else if let Some(ref team_start) = said.team {
                        sidecars::team_start_moment(team_start)
                    } else {
                        String::new()
                    }
                }
            }
            text => text.to_owned(),
        };
        let Some((held, event)) = self.store().hold(session, &shown, sent)? else { return Ok(None) };
        self.tell(Change::Shell(event));
        Ok(Some(held))
    }

    fn team_step_item(moment: &str) -> Item {
        let detail = icebow_proto::StepDetail {
            kind: Some(icebow_proto::StepKind::Plan),
            ..icebow_proto::StepDetail::default()
        };
        Item::Step { text: moment.to_owned(), moment: true, detail: Some(detail) }
    }

    fn hold_team_prompt(
        &self,
        session: &SessionId,
        moment: &str,
        prompt: &str,
        screen: Screen,
    ) -> Result<Option<String>> {
        let sent = json!({
            "own": screen == Screen::Own,
            "origin_plugin": Value::Null,
            "automated": false,
            "team_prompt": prompt,
            "team_moment": moment,
        });
        let Some((held, event)) = self.store().hold(session, moment, sent)? else { return Ok(None) };
        self.tell(Change::Shell(event));
        Ok(Some(held))
    }

    /// Promotes an existing solo session into a team lead: marks it planned, seeds explicit focus
    /// tasks onto the board, emits `Frame::Team`, and delivers or queues lead instructions without
    /// ever dismissing an open approval, permission, plan, or question card.
    pub(in crate::host) fn start_team(
        self: &Arc<Self>,
        session: &SessionId,
        team: &icebow_proto::TeamStart,
        screen: Screen,
    ) -> Result<Sent> {
        let summary =
            self.store().summary(session)?.ok_or_else(|| anyhow::anyhow!("That session is no longer on this host."))?;
        if summary.archived {
            bail!("Bring this session back before starting a team in it.");
        }
        if summary.role.is_some() {
            bail!("Sidecar sessions cannot lead a team.");
        }
        self.validate_team_start(session)?;
        self.forget_recovery(session);
        self.reset_team_wakes_on_user_message(session);

        let (team_words, moment) = self.apply_team_start(session, team, true, false)?;
        let waiting = self.asking.dismiss_shown(session).is_some() || summary.state == SessionState::Waiting;
        if waiting {
            if let Some(held) = self.hold_team_prompt(session, &moment, &team_words, screen)? {
                return Ok(Sent { session: session.clone(), turn: None, held: Some(held) });
            }
        } else if self.steering(session).is_none()
            && let Some(held) = self.hold_team_prompt(session, &moment, &team_words, screen)?
        {
            return Ok(Sent { session: session.clone(), turn: None, held: Some(held) });
        }
        self.run_team_prompt(session, &team_words, &moment, QueueMode::Live)
    }

    fn run_team_prompt(
        self: &Arc<Self>,
        session: &SessionId,
        prompt: &str,
        moment: &str,
        queue: QueueMode<'_, '_>,
    ) -> Result<Sent> {
        let is_release = matches!(queue, QueueMode::Release(_));
        let steering = (!is_release).then(|| self.steering(session)).flatten();
        if let QueueMode::Steer(held) = queue
            && steering.is_none()
        {
            return Ok(Sent { session: session.clone(), turn: None, held: Some(held.to_owned()) });
        }
        let (release_claim, steer_held_id) = match queue {
            QueueMode::Live => (None, None),
            QueueMode::Release(claim) => (Some(claim), None),
            QueueMode::Steer(held) => (None, Some(held)),
        };
        let fail_back = |why: anyhow::Error| -> anyhow::Error {
            if steering.is_none() && !is_release {
                let _ = self.asking.end(session, SessionState::Stopped, &why.to_string());
            }
            why
        };
        let telling = self.tell_followup(session, None, prompt).map_err(fail_back)?;
        let asked = telling.asked.clone();
        if let Some(turn) = steering {
            if !self.steered(session, Self::team_step_item(moment), 0, steer_held_id)? {
                return Ok(Sent { session: session.clone(), turn: None, held: steer_held_id.map(str::to_owned) });
            }
            let steered = {
                let mut live_map = self.live();
                if let Some(live) = live_map.get_mut(session) {
                    let now = Instant::now();
                    let now_ms = recover::now_ms();
                    live.quiet.snooze_until = None;
                    live.quiet.pending_check_in = None;
                    live.quiet.pending_steer = Some((now, now_ms));
                    live.last_progress = now;
                    if live.asks.send(Ask::Steer { turn, text: asked.clone(), files: Vec::new() }).is_ok() {
                        true
                    } else {
                        live.quiet.pending_steer = None;
                        false
                    }
                } else {
                    false
                }
            };
            if steered {
                self.commit_telling(&telling);
                return Ok(Sent { session: session.clone(), turn: Some(turn), held: None });
            }
            // The live agent closed before the steer reached it; open a fresh turn instead.
            let of = self.again(session, Self::team_step_item(moment), 0, None, true)?;
            let turn = self.store().turn(session).inspect_err(|why| {
                let _ = self.asking.end(session, SessionState::Stopped, &why.to_string());
            })?;
            self.ask(session, &asked, Vec::new(), Some(of), None).inspect_err(|why| {
                let _ = self.asking.end(session, SessionState::Stopped, &why.to_string());
            })?;
            self.commit_telling(&telling);
            return Ok(Sent { session: session.clone(), turn: Some(turn), held: None });
        }
        let of = self.again(session, Self::team_step_item(moment), 0, release_claim, true)?;
        let turn = self.store().turn(session).map_err(fail_back)?;
        self.ask(session, &asked, Vec::new(), Some(of), None).map_err(fail_back)?;
        self.commit_telling(&telling);
        Ok(Sent { session: session.clone(), turn: Some(turn), held: None })
    }

    pub(super) fn withdraw(&self, session: &SessionId, held: &str) -> Result<()> {
        let Some((timed, event)) = self.store().withdraw(session, held)? else {
            bail!("That is no longer waiting to be sent.")
        };
        self.tell(Change::Item { session: session.clone(), timed });
        self.tell(Change::Shell(event));
        Ok(())
    }

    pub(super) fn release(self: &Arc<Self>, session: &SessionId) -> Result<bool> {
        let Some(entry) = self.store().next_held(session)? else { return Ok(false) };
        let queued = entry["id"].as_str().context("The queued message has no ID.")?;
        let mut claim = QueueClaim { id: queued, begun: None };
        let mut send = || {
            let sent = &entry["sent"];
            if let Some(prompt) = sent["team_prompt"].as_str() {
                let moment = sent["team_moment"].as_str().unwrap_or("Started team (Auto)");
                return self.run_team_prompt(session, prompt, moment, QueueMode::Release(&mut claim));
            }
            let screen = if sent["own"].as_bool() == Some(true) { Screen::Own } else { Screen::Elsewhere };
            let origin = TurnOrigin::from_held(sent);
            let call: Call = serde_json::from_value(sent["call"].clone())?;
            let Call::Send(said) = call else { bail!("The queued message could not be read.") };
            if said.session.as_ref() != Some(session) {
                bail!("The queued message belongs to another session.")
            }
            self.send_inner(&said, screen, QueueMode::Release(&mut claim), origin)
        };
        match send() {
            Ok(_) => Ok(true),
            Err(why) => {
                if let Some((rewound, event)) =
                    self.store().held_error(session, &entry, claim.begun, &why.to_string())?
                {
                    if let Some(timed) = rewound {
                        self.tell(Change::Item { session: session.clone(), timed });
                    }
                    self.tell(Change::Shell(event));
                }
                Err(why)
            }
        }
    }

    fn steer_held(self: &Arc<Self>, session: &SessionId) -> Result<()> {
        while self.steering(session).is_some() && self.asking.dismiss_shown(session).is_none() {
            let Some(entry) = self.store().next_held_running(session)? else { break };
            if entry["error"].is_string() {
                break;
            }
            let Some(queued) = entry["id"].as_str() else { break };
            let sent = &entry["sent"];
            if sent["origin_plugin"].as_str().is_some() {
                break;
            }
            if let Some(prompt) = sent["team_prompt"].as_str() {
                let moment = sent["team_moment"].as_str().unwrap_or("Started team (Auto)");
                match self.run_team_prompt(session, prompt, moment, QueueMode::Steer(queued)) {
                    Ok(sent) if sent.held.is_none() => continue,
                    Ok(_) => break,
                    Err(why) => {
                        if let Some((rewound, event)) =
                            self.store().held_error(session, &entry, None, &why.to_string())?
                        {
                            if let Some(timed) = rewound {
                                self.tell(Change::Item { session: session.clone(), timed });
                            }
                            self.tell(Change::Shell(event));
                        }
                        return Err(why);
                    }
                }
            }
            let screen = if sent["own"].as_bool() == Some(true) { Screen::Own } else { Screen::Elsewhere };
            let Ok(Call::Send(said)) = serde_json::from_value::<Call>(sent["call"].clone()) else { break };
            if said.session.as_ref() != Some(session) || is_compact_slash(&said) {
                break;
            }
            let origin = TurnOrigin::from_held(sent);
            match self.send_inner(&said, screen, QueueMode::Steer(queued), origin) {
                Ok(sent) if sent.held.is_none() => {}
                Ok(_) => break,
                Err(why) => {
                    if let Some((rewound, event)) = self.store().held_error(session, &entry, None, &why.to_string())? {
                        if let Some(timed) = rewound {
                            self.tell(Change::Item { session: session.clone(), timed });
                        }
                        self.tell(Change::Shell(event));
                    }
                    return Err(why);
                }
            }
        }
        Ok(())
    }

    fn project_at(&self, path: &str) -> Result<ProjectId> {
        let folder = projects::look_project(path)?;
        let at = folder.path.to_string_lossy().into_owned();
        let found = || -> Result<Option<ProjectId>> {
            Ok(self.store().projects()?.into_iter().find(|project| project.path == at).map(|project| project.id))
        };
        if let Some(project) = found()? {
            return Ok(project);
        }
        self.add_project(&at)?;
        found()?.context("That folder became a project, and then was not one.")
    }

    #[cfg(test)]
    fn begin(
        &self,
        text: &str,
        fallback: &str,
        projects: &[(ProjectId, Option<files::Worktree>)],
        choice: &str,
        hops: u32,
        said: &Saying,
    ) -> Result<SessionId> {
        self.begin_titled(text, fallback, None, projects, choice, hops, said)
    }

    #[allow(clippy::too_many_arguments)]
    fn begin_titled(
        &self,
        text: &str,
        fallback: &str,
        explicit_title: Option<&str>,
        projects: &[(ProjectId, Option<files::Worktree>)],
        choice: &str,
        hops: u32,
        said: &Saying,
    ) -> Result<SessionId> {
        let agent = self.setup.taking_by(choice).map(|(name, _)| name).unwrap_or_default();
        let mut store = self.store();
        let known = store.projects()?;
        let chosen: Vec<Project> = projects
            .iter()
            .map(|(id, _)| {
                known
                    .iter()
                    .find(|project| project.id == *id)
                    .cloned()
                    .context("That project is no longer on this host.")
            })
            .collect::<Result<_>>()?;
        let shared: Vec<_> =
            projects.iter().enumerate().filter_map(|(i, (_, tree))| tree.clone().map(|t| (i, t))).collect();
        let started = store.start_with_shared(
            text,
            "Starting",
            &chosen,
            Taken { agent: &agent, choice, hops },
            said.from.as_ref(),
            &shared,
        )?;
        let Event::Session { session, .. } = &started else { bail!("a new session is a session") };
        let id = session.id.clone();
        // It keeps the words asked, and is called by them as a title reads them.
        let titled = match explicit_title.map(str::trim).filter(|t| !t.is_empty()) {
            Some(custom) => attached::titled(custom),
            None if text.is_empty() => fallback.to_owned(),
            None => attached::titled(text),
        };
        let named = if titled == text { None } else { store.name(&id, &titled)? };
        drop(store);
        self.tell(Change::Shell(named.unwrap_or(started)));
        Ok(id)
    }

    fn again(
        &self,
        session: &SessionId,
        said: Item,
        hops: u32,
        queued: Option<&mut QueueClaim<'_>>,
        user_turn: bool,
    ) -> Result<u64> {
        {
            let _guard = self.worktrees.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let worktrees = self.store().worktrees(session)?;
            for worktree in worktrees {
                worktree.make().map_err(|why| anyhow::anyhow!("{why:#}"))?;
            }
        }
        let live = self.live().get(session).map(|agent| agent.name.clone()).filter(|name| !name.is_empty());
        let agent = live.or_else(|| self.setup.taking_for(session).map(|(name, _)| name)).unwrap_or_default();
        let taken = Taken { agent: &agent, choice: "", hops };
        let begun = {
            let pending = self.rewinds.all();
            if pending.contains_key(session) {
                bail!("This session is going back to a message. Wait for it to finish.")
            }
            self.store().again(session, said, "Starting", taken, queued.as_ref().map(|claim| claim.id))?
        };
        let Some((timed, event)) = begun else {
            bail!("That session is still going. Stop it first, or wait for it to finish.")
        };
        let place = timed.seq.0;
        if let (Some(claim), Event::Session { session, .. }) = (queued, &event) {
            claim.begun = Some(Begun { turn: session.turns, said: place });
        }
        self.tell(Change::Item { session: session.clone(), timed });
        self.tell(Change::Shell(event));
        self.ci.pass_over(session, user_turn);
        Ok(place)
    }

    /// The folders a session works in. Sessions with no attached project fall back to
    /// `home/general` so the agent always has a working directory.
    fn folders(&self, session: &SessionId) -> Result<Vec<PathBuf>> {
        let folders = self.store().folders(session)?;
        if !folders.is_empty() {
            return Ok(folders);
        }
        let folder = self.shared.home().join("general");
        std::fs::create_dir_all(&folder).with_context(|| format!("could not make {}", folder.display()))?;
        Ok(vec![folder])
    }

    /// Adds or removes a project folder on an open session. Updates Icebow's roots immediately and
    /// notifies any live agent runner so permissions update right away and ACP sessions reconnect
    /// when idle or at the turn boundary.
    pub(in crate::host) fn set_session_project(
        self: &Arc<Self>,
        session: &SessionId,
        project: &ProjectId,
        include: bool,
    ) -> Result<()> {
        let (name, path, event, detached_worktree) = if include {
            let Some((name, path, event)) = self.store().add_session_project(session, project)? else {
                return Ok(());
            };
            (name, path, event, None)
        } else {
            let Some(removed) = self.store().remove_session_project(session, project)? else {
                return Ok(());
            };
            let detached = (!removed.active_turn).then_some(removed.worktree).flatten();
            (removed.name, removed.path, removed.event, detached)
        };
        self.tell(Change::Shell(event));
        let notice =
            if include { format!("Added {name} to this session") } else { format!("Removed {name} from this session") };
        self.moment(session, &notice);
        let folders = self.folders(session)?;
        let (added, removed) =
            if include { (vec![(name, path)], Vec::new()) } else { (Vec::new(), vec![(name, path)]) };
        if let Some(agent) = self.live().get(session) {
            let _ = agent.asks.send(Ask::Folders { folders, added, removed });
        }
        if let Some(worktree) = detached_worktree {
            let host = Arc::clone(self);
            let session = session.clone();
            tokio::spawn(async move {
                if let Some(reason) = host
                    .plugins
                    .intercept_worktree_teardown(&session, &worktree.origin, &worktree.at, &worktree.branch, false)
                    .await
                {
                    crate::host_log!("plugin worktree teardown blocked {}: {reason}", worktree.at.display());
                    return;
                }
                let landed = worktree.landed_branch(&[], None).await;
                let merged = host.store().merged_pr_heads(&session).unwrap_or_default();
                let head_landed = worktree.head_landed(&merged, None).await;
                let _ = tokio::task::spawn_blocking(move || {
                    let _guard = host.worktrees.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if !worktree.remove_settled(head_landed) {
                        return;
                    }
                    let gone = worktree.forget_branch(landed.as_ref());
                    let _ = host.store().cleared(&worktree, gone);
                })
                .await;
            });
        }
        Ok(())
    }

    /// `about` as the agent reads it, each picture quoted pointed at where it is on this computer,
    /// and those pictures, which go to the agent with what is said.
    fn quoted_pictures(&self, session: Option<&SessionId>, about: &[Quote]) -> (Vec<Quote>, Vec<PathBuf>) {
        let mut found = Vec::new();
        let told = about
            .iter()
            .map(|quote| {
                quote.picture_at(|address| {
                    let file = HandedFile::from_words(address)?;
                    let path = self.results.kept_for(session?, &file.at, &file.name)?;
                    if !found.contains(&path) {
                        found.push(path.clone());
                    }
                    Some(path.to_string_lossy().into_owned())
                })
            })
            .collect();
        (told, found)
    }

    fn ask(
        self: &Arc<Self>,
        session: &SessionId,
        text: &str,
        files: Vec<PathBuf>,
        of: Option<u64>,
        origin_plugin: Option<String>,
    ) -> Result<()> {
        let (turn, ask) = self.turn_ask(session, text, files, of, origin_plugin)?;
        self.hand(session, turn, ask, None)
    }

    fn turn_ask(
        &self,
        session: &SessionId,
        text: &str,
        files: Vec<PathBuf>,
        of: Option<u64>,
        origin_plugin: Option<String>,
    ) -> Result<(u64, Ask)> {
        let turn = self.store().turn(session)?;
        let agent = self.setup.taking_for(session).map(|(name, _)| name).unwrap_or_default();
        let chosen = self.chosen(session, &agent)?;
        Ok((turn, Ask::Turn { turn, of, text: text.to_owned(), files, chosen, origin_plugin }))
    }

    fn hand(self: &Arc<Self>, session: &SessionId, turn: u64, ask: Ask, prepare: Option<PrepareSpec>) -> Result<()> {
        self.busy(session, |busy| *busy = Busy::default());
        let taking = self.setup.taking_for(session);
        let agent = taking.as_ref().map(|(name, _)| name.clone()).unwrap_or_default();
        let mut live = self.live();
        // The stand-in that answered while no agent was there gives way to one found since.
        let stood_in = |running: &&mut Live| running.name.is_empty() && taking.is_some();
        if let Some(agent) = live.get_mut(session).filter(|running| !stood_in(running)) {
            agent.turn = turn;
            agent.last_progress = Instant::now();
            if agent.asks.send(ask.clone()).is_ok() {
                return Ok(());
            }
        }
        let home = self.shared.home().to_string_lossy().into_owned();
        let tool = self.program().map(|program| {
            let program = program.to_string_lossy().into_owned();
            [program, "tool".into(), "--home".into(), home, "--session".into(), session.0.clone()].into()
        });
        let (agent_session, allowed) = {
            let store = self.store();
            (store.agent_session(session)?, store.allowed(session)?)
        };
        let browser = agent::Browser::for_session(session);
        let desktop = agent::Desktop::for_session(session);
        let (outbox, inbox) = (self.results.outbox(session)?, self.results.inbox(session)?);
        let folders = self.folders(session)?;
        let git = folders.iter().any(|folder| files::is_repository(folder));
        let github = self.setup.github() && folders.iter().any(|folder| self.forge.repo_slug(folder).is_some());
        let role_meta = self.store().summary(session)?.and_then(|summary| summary.role);
        let has = Has { tools: tool.is_some(), git, handed: &outbox, received: &inbox };
        let mut told = self.setup.told(&has);
        let read_only = role_meta.as_ref().is_some_and(|r| r.access == icebow_proto::SidecarAccess::ReadOnly);
        let before = if turn > 1 {
            let now = match &ask {
                Ask::Turn { of, .. } => *of,
                _ => None,
            };
            let (opening, conversation, waits) = {
                let store = self.store();
                let (text, files) = store.opening(session)?;
                (recap::Opening { text, files }, store.conversation(session)?, store.before_waits(session)?)
            };
            recap::told(self.shared.home(), Some(opening), conversation, now)
                .map(|before| agent::Before { waits, ..before })
        } else {
            None
        };
        let mut env = self.setup.agent_env_for(session);
        let profile = self.setup.profile_for(session);
        let mut disabled_tools = Vec::new();
        let (mut compact_pct, mut compact_window) = (None, None);
        if let Some(p) = profile {
            env.extend(p.env);
            (compact_pct, compact_window) = (p.auto_compact_pct, p.auto_compact_window);
            disabled_tools = p.disabled_tools;
        }
        if let Some((_, command)) = &taking {
            agent::Dialect::apply_compaction_env(
                command,
                compact_pct,
                compact_window,
                self.setup.compact_at(),
                &mut env,
            );
        }
        if let Some(sidecar) = &role_meta {
            let (sidecar_extra, sidecar_disabled) = self.sidecar_system_prompt(sidecar);
            told.push_str(&sidecar_extra);
            for name in sidecar_disabled {
                if !disabled_tools.contains(&name) {
                    disabled_tools.push(name);
                }
            }
        } else {
            for &name in agent::SIDECAR_ONLY_TOOLS {
                if !disabled_tools.iter().any(|existing| existing == name) {
                    disabled_tools.push(name.to_owned());
                }
            }
        }
        self.apply_context_disabled_tools(&mut disabled_tools, github);
        let workspace_conflict = role_meta
            .as_ref()
            .filter(|sidecar| sidecar.parent_host.is_none())
            .map(|sidecar| self.shared_workspace_conflict_check(sidecar.parent.clone()));
        let start = Start {
            folders,
            agent_session,
            outbox,
            inbox,
            attached: attached::folder(self.shared.home()),
            tool,
            allowed,
            browser: browser.clone(),
            desktop,
            told,
            instructions: self.setup.scoped_words(session),
            before,
            guardian: self.setup.guardian(),
            read_only,
            env,
            disabled_tools,
            classifier: self.plugin_classifier(),
            workspace_conflict,
            words: agent::Words::default(),
        };
        let words = start.words.clone();
        let (asks, asked) = mpsc::unbounded_channel();
        let id = self.starts.fetch_add(1, Ordering::Relaxed);
        let _ = asks.send(ask);
        let command = taking.map(|(_, command)| command);
        let seat = self.seats.next(session);
        let leaving = seat.is_taken().then(|| LEAVING.to_owned());
        let initial_busy = prepare.as_ref().map(PrepareSpec::initial_busy).or(leaving);
        let busy = match &initial_busy {
            Some(text) => Busy { told: Some(text.clone()), ..Busy::default() },
            None => Busy::default(),
        };
        let agent_name = agent.clone();
        live.insert(
            session.clone(),
            Live {
                id,
                name: agent,
                asks,
                turn,
                steers: false,
                outputs: HashMap::new(),
                agent_tasks: Vec::new(),
                user_stops: Default::default(),
                busy,
                words,
                compaction: None,
                compaction_guard: compact::CompactionGuard::default(),
                last_progress: Instant::now(),
                quiet: recover::QuietControl::default(),
            },
        );
        drop(live);
        if let Some(text) = initial_busy {
            self.tell(Change::Busy { session: session.clone(), text: Some(text) });
        }
        let (host, session) = (self.clone(), session.clone());
        tokio::spawn(async move {
            let mut guard = AgentExitGuard {
                host: Arc::clone(&host),
                session: session.clone(),
                id,
                browser: browser.clone(),
                armed: true,
            };
            let work = async {
                // It may have been let go itself while it waited.
                if host.live().get(&session).is_none_or(|live| live.id != id) {
                    return;
                }
                host.busy(&session, |busy| drop(busy.told.take_if(|told| *told == LEAVING)));
                let mut start = start;
                let ready = match prepare {
                    Some(spec) => host.prepare_apart(&session, spec, &mut start).await,
                    None => true,
                };
                if ready {
                    let words = start.instructions.read().all_models.text;
                    if !words.trim().is_empty() {
                        start.told.push_str("\n\n");
                        start.told.push_str(words.trim());
                    }
                    host.plugin_before_agent_spawn(&session, &agent_name, &mut start).await;
                    host.attend(&session, id, command, start, asked).await;
                }
            };
            seat.hold(work).await;
            guard.armed = false;
            host.agent_exited(session, id, browser).await;
        });
        Ok(())
    }

    async fn prepare_apart(self: &Arc<Self>, session: &SessionId, spec: PrepareSpec, start: &mut Start) -> bool {
        let Some((summary, folders)) = self.prepare_managed_and_worktrees(session, spec).await else {
            return false;
        };
        let git = folders.iter().any(|folder| files::is_repository(folder));
        let github = self.setup.github() && folders.iter().any(|folder| self.forge.repo_slug(folder).is_some());
        let has = Has { tools: start.tool.is_some(), git, handed: &start.outbox, received: &start.inbox };
        start.told = self.setup.told(&has);
        let mut disabled_tools = self.setup.profile_for(session).map(|p| p.disabled_tools).unwrap_or_default();
        if let Some(sidecar) = summary.role.as_ref() {
            let (sidecar_extra, sidecar_disabled) = self.sidecar_system_prompt(sidecar);
            start.told.push_str(&sidecar_extra);
            for name in sidecar_disabled {
                if !disabled_tools.contains(&name) {
                    disabled_tools.push(name);
                }
            }
        } else {
            for &name in agent::SIDECAR_ONLY_TOOLS {
                if !disabled_tools.iter().any(|existing| existing == name) {
                    disabled_tools.push(name.to_owned());
                }
            }
        }
        self.apply_context_disabled_tools(&mut disabled_tools, github);
        start.disabled_tools = disabled_tools;
        start.folders = folders;
        if !self.plugin_prepare_worktree(session, start).await {
            self.clear_worktrees(session);
            return false;
        }
        self.busy(session, |busy| busy.told = None);
        true
    }

    fn has_paired_computers(&self) -> bool {
        icebow_link::others(self.shared.home()).into_iter().any(|folder| icebow_link::host_of(&folder).is_some())
    }

    fn apply_context_disabled_tools(&self, disabled: &mut Vec<String>, github: bool) {
        let has = Reaches {
            github,
            forges: self.setup.has_forges(),
            computers: self.has_paired_computers(),
            rex: self.setup.has_rex_hosts(),
        };
        extend_context_disabled_tools(disabled, &has);
    }

    /// Stops the agent `old`, already taken out of `live`, which leaves the session to another: what
    /// it still reports is not heard, and what it ran in the background goes with it.
    fn let_go(&self, session: &SessionId, old: Live) {
        if old.busy.shown().is_some() {
            self.tell(Change::Busy { session: session.clone(), text: None });
        }
        let _ = old.asks.send(Ask::Stop);
        let _ = self.sync_tasks(session);
        self.end_subagents(session);
    }

    /// Ends the subagents still shown at work, as a stop its agent reports itself does.
    fn end_subagents(&self, session: &SessionId) {
        let conversation = self.store().conversation(session).unwrap_or_default();
        let mut at_work: Vec<(String, StepDetail)> = Vec::new();
        for timed in conversation {
            let Item::Step { text, detail: Some(detail), .. } = timed.item else { continue };
            at_work.retain(|(_, earlier)| earlier.id != detail.id);
            if detail.subagent.is_some() && detail.status == StepStatus::Running && !detail.id.is_empty() {
                at_work.push((text, detail));
            }
        }
        for (text, mut detail) in at_work {
            detail.status = StepStatus::Done;
            let _ = self.record_any(session, Item::Step { text, moment: false, detail: Some(detail) });
        }
    }

    async fn agent_exited(self: &Arc<Self>, session: SessionId, id: u64, browser: Option<agent::Browser>) {
        let replaced = self.finish_agent_exit_sync(&session, id, false);
        self.finish_agent_exit_async(session, browser, replaced).await;
    }

    fn finish_agent_exit_sync(self: &Arc<Self>, session: &SessionId, id: u64, panicked: bool) -> bool {
        let (own, replaced, had_busy) = {
            let mut pending = self.rewinds.all();
            let mut live = self.live();
            let running = live.get(session).map(|agent| agent.id);
            let own = running == Some(id);
            let had_busy = if own {
                pending.remove(session);
                live.remove(session).is_some_and(|removed| removed.busy.shown().is_some())
            } else {
                false
            };
            (own, running.is_some_and(|running| running != id), had_busy)
        };
        if own {
            if had_busy {
                self.tell(Change::Busy { session: session.clone(), text: None });
            }
            let _ = self.sync_tasks(session);
            self.ci.forget(session);
            if let Ok((_, Some(event))) = self.store().release(session, None) {
                self.tell(Change::Shell(event));
            }
            // If the session is still Running (or Waiting after a task panic) once its own agent
            // task exits, settle it out of Running so it never wedges permanently on "Working".
            let state = self.store().summary(session).ok().flatten().map(|summary| summary.state);
            let stuck = match state {
                Some(SessionState::Running) => true,
                Some(SessionState::Waiting) if panicked => true,
                _ => false,
            };
            if stuck {
                let why = if panicked {
                    "The agent task failed unexpectedly. Say more to continue."
                } else {
                    "The agent stopped unexpectedly."
                };
                match self.end_by_itself(session, why, true) {
                    Ok(Ended::Before) => drop(self.release(session)),
                    Ok(Ended::Now | Ended::Asks) => {}
                    Err(why) => crate::host_log!("{} was not retried after its agent went: {why:#}", session.0),
                }
            }
        }
        replaced
    }

    async fn finish_agent_exit_async(
        self: &Arc<Self>,
        session: SessionId,
        browser: Option<agent::Browser>,
        replaced: bool,
    ) {
        // The browsers go with their agent, also when archiving ended the agent, but stay for a
        // newer agent of the session. They go before the worktrees: on Windows, a browser started
        // in one keeps it from being removed.
        if let Some(browser) = browser.filter(|_| !replaced) {
            browser.close().await;
            self.activity.refresh_now();
        }
        if !replaced {
            self.prune_empty_session_dirs(&session);
            if self.store().is_settled_or_archived(&session).unwrap_or(false) {
                Self::tidy_session(self.clone(), session, true).await;
            }
        }
    }

    fn busy(&self, session: &SessionId, change: impl FnOnce(&mut Busy)) {
        let told = self.live().get_mut(session).and_then(|live| {
            let before = live.busy.shown();
            change(&mut live.busy);
            let after = live.busy.shown();
            (after != before).then_some(after)
        });
        if let Some(text) = told {
            self.tell(Change::Busy { session: session.clone(), text });
        }
    }

    pub(super) fn tool_busy(&self, session: &SessionId, text: Option<String>, call: Option<String>) {
        if let (Some(busy), Some(id)) = (&text, call.as_deref())
            && !id.starts_with(agent::ANON_CALL_PREFIX)
            && let Some(live) = self.live().get(session)
        {
            let _ = live.asks.send(Ask::Ours { call: id.to_owned(), busy: busy.clone() });
        }
        self.busy(session, |busy| busy.set_tool(text, call));
    }

    pub(super) fn busy_now(&self, session: &SessionId) -> Option<String> {
        self.live().get(session).and_then(|live| live.busy.shown())
    }

    fn mark(&self, session: &SessionId, of: u64, point: &Point) -> Result<()> {
        if let Some((timed, event)) = self.store().mark_point(session, of, point)? {
            self.tell(Change::Item { session: session.clone(), timed });
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    fn replayed(&self, session: &SessionId, said: &[(String, Point)]) -> Result<()> {
        let people: Vec<(u64, String)> = self
            .store()
            .conversation(session)?
            .into_iter()
            .filter_map(|timed| match timed.item {
                Item::Said { text, .. } => Some((timed.seq.0, text.trim().to_owned())),
                _ => None,
            })
            .collect();
        let mut from = 0;
        for (words, point) in said {
            let found = people[from..].iter().position(|(_, text)| !text.is_empty() && words.contains(text.as_str()));
            if let Some(found) = found {
                self.mark(session, people[from + found].0, point)?;
                from += found + 1;
            }
        }
        Ok(())
    }

    pub(super) async fn fork(self: &Arc<Self>, session: &SessionId, before: Option<u64>) -> Result<Value> {
        let known = self.store().summary(session)?.context("That session is no longer on this host.")?;
        if !known.forks {
            bail!("Its agent cannot fork a session.")
        }
        let cursor = match before {
            Some(before) => {
                let point = self.store().point(session, before)?.filter(|point| point.fork);
                Some(point.context("Its agent cannot go back to that message.")?.cursor)
            }
            None if matches!(known.state, SessionState::Running | SessionState::Waiting) => {
                bail!("It is still working. Fork from an earlier message, or wait for it to finish.")
            }
            None => None,
        };
        let agent_session = self.store().agent_session(session)?;
        let agent_session = agent_session.context("Its agent has not begun, so there is nothing to fork yet.")?;
        let (_, command) =
            self.setup.taking_for(session).context("The agent of that session is no longer on this host.")?;
        let env = self.setup.effective_agent_env_by(&self.setup.choice_for(session));
        let folder = self.folders(session)?.into_iter().next().context("a session has a folder to work in")?;
        let forked = agent::fork(&command, &folder, &env, &agent_session, cursor.as_deref()).await?;
        let mut store = self.store();
        if before.is_none()
            && store
                .summary(session)?
                .is_some_and(|now| matches!(now.state, SessionState::Running | SessionState::Waiting))
        {
            bail!("It started working again while forking. Fork from an earlier message, or wait for it to finish.")
        }
        let says = format!("Forked from \u{201c}{}\u{201d}", known.title);
        let made = store.fork(session, before, &forked, &says)?;
        drop(store);
        let Event::Session { session: fork, .. } = &made else { bail!("a fork is a session") };
        let fork = fork.id.clone();
        self.tell(Change::Shell(made));
        self.plugin_forked(session, &fork, before);
        Ok(json!({ "session": fork }))
    }

    /// Takes what was said, once for each `once` key it carries.
    pub(super) async fn take_said(self: &Arc<Self>, said: Saying, screen: Screen) -> Result<Value> {
        let once = said.once.clone();
        let sessions = Arc::clone(self);
        self.said_once
            .take(once.as_deref(), async move {
                Ok(tokio::task::spawn_blocking(move || sessions.send(&said, screen)).await??.answer())
            })
            .await
    }

    fn steering(&self, session: &SessionId) -> Option<u64> {
        let turn =
            self.live().get(session).filter(|live| live.steers && !live.asks.is_closed()).map(|live| live.turn)?;
        let state = self.store().summary(session).ok()??.state;
        let going = matches!(state, SessionState::Running);
        going.then_some(turn)
    }

    fn shared_workspace_conflict_check(self: &Arc<Self>, parent: SessionId) -> agent::WorkspaceConflictCheck {
        let weak = Arc::downgrade(self);
        agent::WorkspaceConflictCheck(Arc::new(move |sidecar_folders: &[PathBuf]| {
            weak.upgrade().is_some_and(|sessions| sessions.is_parent_running_in_shared_folder(&parent, sidecar_folders))
        }))
    }

    fn is_parent_running_in_shared_folder(&self, parent: &SessionId, sidecar_folders: &[PathBuf]) -> bool {
        if sidecar_folders.is_empty() {
            return false;
        }
        let parent_running =
            self.store().summary(parent).ok().flatten().is_some_and(|summary| summary.state == SessionState::Running);
        if !parent_running {
            return false;
        }
        let Ok(parent_folders) = self.folders(parent) else {
            return false;
        };
        let norm = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let parent_norm: Vec<PathBuf> = parent_folders.iter().map(|p| norm(p)).collect();
        sidecar_folders
            .iter()
            .map(|p| norm(p))
            .any(|sf| parent_norm.iter().any(|pf| sf == *pf || sf.starts_with(pf) || pf.starts_with(&sf)))
    }

    /// What the agent was saying and had not finished, taken out of `words` as a note of the session.
    fn unfinished(&self, session: &SessionId, words: &agent::Words) -> Option<Item> {
        words.take().map(|text| Item::Note { text: self.pictures_kept(session, &text) })
    }

    fn steered(&self, session: &SessionId, said: Item, hops: u32, queued: Option<&str>) -> Result<bool> {
        let words = self.live().get(session).map(|live| live.words.clone());
        let before = words.and_then(|words| self.unfinished(session, &words));
        let recorded = match queued {
            Some(queued) => self.store().steer_held(session, before.as_ref(), said, hops, queued)?,
            None => self.store().steer(session, before.as_ref(), &said, hops)?,
        };
        let Some((recorded, event)) = recorded else {
            if queued.is_some() {
                return Ok(false);
            }
            bail!("That session's turn ended as this was said: say it again.")
        };
        for timed in recorded {
            self.tell(Change::Item { session: session.clone(), timed });
        }
        self.tell(Change::Shell(event));
        Ok(true)
    }

    fn speaking(&self, session: &SessionId) -> Option<String> {
        self.live().get(session).map(|live| live.name.clone()).filter(|name| !name.is_empty())
    }

    pub(super) fn awaits(&self, asker: &SessionId, to: Option<&SessionId>) -> Arc<Awaited> {
        self.returns.awaits(asker, to)
    }

    pub(super) fn was_stopped(&self, session: &SessionId) -> bool {
        self.store()
            .summary(session)
            .ok()
            .flatten()
            .is_some_and(|known| known.state == SessionState::Stopped && !known.recovering())
    }

    pub(super) fn attended(&self, session: &SessionId) -> bool {
        self.live().contains_key(session)
    }

    pub(super) fn step(&self, session: &SessionId, text: &str) {
        let _ = self.record(session, Item::Step { text: text.to_owned(), moment: false, detail: None }, Some(text));
    }

    pub(super) fn step_detail(&self, session: &SessionId, text: &str, detail: Option<StepDetail>, update: bool) {
        let says = (!update).then_some(text);
        let _ = self.record(session, Item::Step { text: text.to_owned(), moment: false, detail }, says);
    }

    pub(super) fn set_job_busy(&self, session: &SessionId, text: Option<String>) {
        self.busy(session, |busy| {
            busy.job = text.clone();
            if text.is_none() {
                busy.told = None;
            }
        });
    }

    pub(super) fn record_spawned(&self, session: &SessionId, item: Item) {
        if let Ok(Some((timed, event))) = self.store().append_any(session, &item) {
            self.tell(Change::Item { session: session.clone(), timed });
            self.tell(Change::Shell(event));
        }
    }

    pub(super) fn moment(&self, session: &SessionId, text: &str) {
        let _ = self.record(session, Item::Step { text: text.to_owned(), moment: true, detail: None }, None);
    }

    pub(self) fn record(&self, session: &SessionId, item: Item, says: Option<&str>) -> Result<()> {
        if let Some((timed, event)) = self.store().append(session, &item, says)? {
            self.tell(Change::Item { session: session.clone(), timed });
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    pub(self) fn record_any(&self, session: &SessionId, item: Item) -> Result<()> {
        if let Some((timed, event)) = self.store().append_any(session, &item)? {
            self.tell(Change::Item { session: session.clone(), timed });
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    pub(super) fn keep_recovery(&self, session: &SessionId, recovery: Option<&icebow_proto::Recovery>) {
        match self.store().set_recovery(session, recovery) {
            Ok(Some(event)) => self.tell(Change::Shell(event)),
            Ok(None) => {}
            Err(why) => crate::host_log!("{} did not keep its recovery: {why:#}", session.0),
        }
    }

    pub(super) fn keep_stall_warning(&self, session: &SessionId, warning: Option<&icebow_proto::StallWarning>) {
        match self.store().set_stall_warning(session, warning) {
            Ok(Some(event)) => self.tell(Change::Shell(event)),
            Ok(None) => {}
            Err(why) => crate::host_log!("{} did not keep its stall warning: {why:#}", session.0),
        }
    }

    fn touch_live_progress(&self, session: &SessionId, id: u64) {
        if let Some(live) = self.live().get_mut(session)
            && live.id == id
        {
            live.last_progress = Instant::now();
        }
    }

    /// The person or an agent took the session over: Icebow no longer retries its turn.
    pub(super) fn forget_recovery(&self, session: &SessionId) {
        let kept = self.store().summary(session).ok().flatten().is_some_and(|summary| summary.recovery.is_some());
        if kept {
            self.keep_recovery(session, None);
        }
    }
}

fn is_compact_slash(said: &Saying) -> bool {
    said.from.is_none()
        && said.about.iter().all(|q| q.words.trim().is_empty())
        && said.files.iter().chain(&said.host_files).all(|f| f.trim().is_empty())
        && said.mentions.is_empty()
        && said.providers.is_empty()
        && said.brought.is_empty()
        && said.ran.is_none()
        && compact::parse_compact_slash(said.text.trim()).is_some()
}

/// What there is for a session's tools to reach; those with nothing to are kept from its agent.
#[derive(Default)]
struct Reaches {
    /// A repository of its own on a forge.
    github: bool,
    /// Code hosts connected here, whether or not it has a repository.
    forges: bool,
    computers: bool,
    rex: bool,
}

fn extend_context_disabled_tools(disabled: &mut Vec<String>, has: &Reaches) {
    let mut disable = |tools: &[&str]| {
        for &name in tools {
            if !disabled.iter().any(|existing| existing == name) {
                disabled.push(name.to_owned());
            }
        }
    };
    if !has.github {
        disable(agent::GITHUB_TOOLS);
    }
    if !has.forges {
        disable(agent::FORGE_TOOLS);
    }
    if !has.computers {
        disable(agent::REMOTE_JOB_TOOLS);
    }
    if !has.rex {
        disable(agent::REX_TOOLS);
    }
}
