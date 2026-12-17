//! The sessions on this host: a person's or an agent's request starts or goes on with one, its
//! agent is started and heard, and each turn is kept, settled, forked or rewound.

mod approvals;
mod brought;
mod canvases;

pub(in crate::host) use canvases::Stage;
mod compact;
mod dev_servers;
#[cfg(test)]
mod exit_tests;
mod handover;
mod plugin_hooks;
mod recap;
mod recover;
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
    AGENT_AUTO, Base, Branching, Call, Event, HandedFile, Item, OptionKind, Point, Project, ProjectId, Quote, Saying,
    Seq, SessionId, SessionState, SessionSummary, StepDetail, StepStatus, Task, active_option_name,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::{
    activity::Activity,
    asking::{Answer, Asking, Ended},
    git::{ci_watch::CiWatch, landings::Landings, pr_links::TurnPrTracker},
    plugins::PluginManager,
    results::Results,
    setup::{Has, Setup},
    shared::{Change, Screen, Shared},
};
use crate::{
    agent::{self, Ask, Did, Start},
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
    store::{Begun, Store, Taken, Timed},
};

const REWINDING: Duration = Duration::from_secs(120);
/// How often, at most, a working agent's projects are compared again to show what it changed: each
/// look records the whole working tree, too slow in a large one to take at every step.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

/// What a new session says while its worktree is made, before its agent starts.
const PREPARING: &str = "Preparing worktree\u{2026}";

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

struct PendingRewind {
    operation: u64,
    to: u64,
    done: oneshot::Sender<Result<(), String>>,
}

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
    starts: AtomicU64,
    pace: Duration,
    tool: Option<Program>,
    asking: Asking,
    terminals: Arc<Terminals>,
    rewinds: Mutex<HashMap<SessionId, PendingRewind>>,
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
    /// Host-managed background watches (GitHub Actions runs or workspace commands) per session.
    watches: watches::SessionWatches,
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
            starts: AtomicU64::new(0),
            pace,
            tool,
            terminals,
            rewinds: Mutex::new(HashMap::new()),
            worktrees: Mutex::new(()),
            waiting: Mutex::new(HashSet::new()),
            failover_tried: Mutex::new(HashMap::new()),
            quota_doubted: Mutex::new(HashSet::new()),
            approved_preview_evals: Mutex::new(HashMap::new()),
            watches: watches::SessionWatches::default(),
        });
        sessions.sweep_empty_session_dirs();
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

    pub(super) fn snapshot(&self) -> Result<Event> {
        self.store().snapshot()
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
        let sent = self.send_inner(said, screen, QueueMode::Live, None)?;
        if said.from.is_none()
            && let Some(session) = &said.session
        {
            let _ = self.clear_draft(session);
        }
        Ok(sent)
    }

    pub(super) fn send_from_plugin(self: &Arc<Self>, said: &Saying, plugin: &str) -> Result<Sent> {
        self.send_inner(said, Screen::Own, QueueMode::Live, Some(plugin.to_owned()))
    }

    fn send_inner(
        self: &Arc<Self>,
        said: &Saying,
        screen: Screen,
        queue: QueueMode<'_, '_>,
        origin_plugin: Option<String>,
    ) -> Result<Sent> {
        let about: Vec<Quote> = said
            .about
            .iter()
            .map(|quote| Quote { words: quote.words.trim().to_owned(), reply: quote.reply.trim().to_owned() })
            .filter(|quote| !quote.words.is_empty())
            .collect();
        let replied = said.session.is_some() && about.iter().any(|quote| !quote.reply.is_empty());
        let has_sidecar_quote = about.iter().any(|quote| quote.quoted_sidecar().is_some());
        let has_files = said.files.iter().chain(&said.host_files).any(|file| !file.trim().is_empty());
        let text = said.text.trim();
        if text.is_empty() && !replied && !has_sidecar_quote && !has_files {
            bail!("There was nothing to do: the request was empty.")
        }
        let hops = said.from.as_ref().map_or(0, |asker| asker.hops + 1);
        if hops > MOST_HOPS {
            bail!(
                "Agents have passed this work along {MOST_HOPS} times since the person last said something: it \
                 goes no further. Say what is needed in your own answer instead."
            )
        }
        if said.session.is_some() && !said.folders.is_empty() {
            bail!("A session goes on in the folders it began in: other folders need a new session.")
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
        }
        // What the person says while the agent waits on a card (a plan, permission, or question)
        // dismisses the card and goes to the agent as soon as that turn finishes.
        if matches!(queue, QueueMode::Live)
            && said.from.is_none()
            && origin_plugin.is_none()
            && let Some(session) = &said.session
            && let Some((request, back)) = self.asking.dismiss_shown(session)
            && let Some(held) = self.hold(session, said, screen, None)?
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
            && let Some(held) = self.hold(session, said, screen, origin_plugin.as_deref())?
        {
            return Ok(Sent { session: session.clone(), turn: None, held: Some(held) });
        }
        let (release_claim, steer_held_id) = match queue {
            QueueMode::Live => (None, None),
            QueueMode::Release(claim) => (Some(claim), None),
            QueueMode::Steer(held) => (None, Some(held)),
        };
        if steering.is_none()
            && said.from.is_none()
            && origin_plugin.is_none()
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
                let said = Item::Said { delivery: None, text: text.to_owned(), about, from, files: sent };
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
                    None => (session.clone(), Some(self.again(session, said, hops, release_claim)?), None),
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
                let session = self.begin(text, &fallback, &projects, choice, hops, said)?;
                let carried_branching = matches!(branching, Branching::Existing { .. } | Branching::PullRequest { .. });
                let prepare = match branching {
                    Branching::Here => None,
                    Branching::New { .. } | Branching::PullRequest { .. } => {
                        let has_repo =
                            self.store().places(&session)?.into_iter().any(|place| files::is_repository(&place.path));
                        has_repo.then_some(branching)
                    }
                    Branching::Existing { .. } => {
                        self.work_apart(&session, &branching)?;
                        None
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
        let sidecar_sync = if said.session.is_some() {
            self.prepare_sidecar_followup(&session, None).map_err(fail_back)?
        } else {
            None
        };
        if let Some(ref sync) = sidecar_sync
            && !sync.addon.is_empty()
        {
            asked = format!("{}\n\nUser request:\n{asked}", sync.addon);
        }
        if let Some(turn) = steering {
            let steered = self.live().get(&session).is_some_and(|live| {
                live.asks.send(Ask::Steer { turn, text: asked.clone(), files: files.clone() }).is_ok()
            });
            if steered {
                if let Some(ref sync) = sidecar_sync {
                    self.commit_sidecar_sync(sync);
                }
                return Ok(Sent { session, turn: Some(turn), held: None });
            }
            // The live agent closed before the steer reached it; start a fresh turn instead of
            // overwriting the finished turn's before-snapshot.
            let sent = kept.clone();
            let item = Item::Said { delivery: None, text: text.to_owned(), about, from: asker, files: sent };
            let of = self.again(&session, item, hops, None)?;
            let turn = self.store().turn(&session);
            let turn = turn.inspect_err(|why| {
                let _ = self.asking.end(&session, SessionState::Stopped, &why.to_string());
            })?;
            self.ask(&session, &asked, files, Some(of), origin_plugin.clone()).inspect_err(|why| {
                let _ = self.asking.end(&session, SessionState::Stopped, &why.to_string());
            })?;
            if let Some(ref sync) = sidecar_sync {
                self.commit_sidecar_sync(sync);
            }
            return Ok(Sent { session, turn: Some(turn), held: None });
        }
        let turn = self.store().turn(&session);
        let turn = turn.map_err(fail_back)?;
        let (turn_of, ask) = self.turn_ask(&session, &asked, files, of, origin_plugin).map_err(fail_back)?;
        self.hand(&session, turn_of, ask, prepare).map_err(fail_back)?;
        if let Some(ref sync) = sidecar_sync {
            self.commit_sidecar_sync(sync);
        }
        Ok(Sent { session, turn: Some(turn), held: None })
    }

    fn hold(
        &self,
        session: &SessionId,
        said: &Saying,
        screen: Screen,
        origin_plugin: Option<&str>,
    ) -> Result<Option<String>> {
        let sent = Call::Send(Saying { projects: Vec::new(), session: Some(session.clone()), ..said.clone() });
        let sent = json!({ "own": screen == Screen::Own, "origin_plugin": origin_plugin, "call": sent });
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
                    attached::listed(&names)
                }
            }
            text => text.to_owned(),
        };
        let Some((held, event)) = self.store().hold(session, &shown, sent)? else { return Ok(None) };
        self.tell(Change::Shell(event));
        Ok(Some(held))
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
            let screen = if sent["own"].as_bool() == Some(true) { Screen::Own } else { Screen::Elsewhere };
            let origin_plugin = sent["origin_plugin"].as_str().map(str::to_owned);
            let call: Call = serde_json::from_value(sent["call"].clone())?;
            let Call::Send(said) = call else { bail!("The queued message could not be read.") };
            if said.session.as_ref() != Some(session) {
                bail!("The queued message belongs to another session.")
            }
            self.send_inner(&said, screen, QueueMode::Release(&mut claim), origin_plugin)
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
            let screen = if sent["own"].as_bool() == Some(true) { Screen::Own } else { Screen::Elsewhere };
            let Ok(Call::Send(said)) = serde_json::from_value::<Call>(sent["call"].clone()) else { break };
            if said.session.as_ref() != Some(session) || is_compact_slash(&said) {
                break;
            }
            match self.send_inner(&said, screen, QueueMode::Steer(queued), None) {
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

    fn begin(
        &self,
        text: &str,
        fallback: &str,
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
        let titled = if text.is_empty() { fallback.to_owned() } else { attached::titled(text) };
        let named = if titled == text { None } else { store.name(&id, &titled)? };
        drop(store);
        self.tell(Change::Shell(named.unwrap_or(started)));
        Ok(id)
    }

    fn again(&self, session: &SessionId, said: Item, hops: u32, queued: Option<&mut QueueClaim<'_>>) -> Result<u64> {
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
            let pending = self.rewinds();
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
        self.ci.pass_over(session);
        Ok(place)
    }

    /// The folders a session works in. Sessions with no primary project keep `home/general` as
    /// their first folder (`cwd`) so agent state stays stable even when extra context repositories
    /// are attached later.
    fn folders(&self, session: &SessionId) -> Result<Vec<PathBuf>> {
        let (has_primary, folders) = {
            let store = self.store();
            (store.has_primary_project(session)?, store.folders(session)?)
        };
        if has_primary {
            return Ok(folders);
        }
        let folder = self.shared.home().join("general");
        std::fs::create_dir_all(&folder).with_context(|| format!("could not make {}", folder.display()))?;
        let mut all = Vec::with_capacity(folders.len() + 1);
        all.push(folder);
        all.extend(folders);
        Ok(all)
    }

    /// Adds or removes an extra in-place context repository on an open session. Updates Icebow's
    /// roots immediately and notifies any live agent runner so permissions update right away and
    /// sandboxed ACP sessions auto-reconnect at the turn boundary.
    pub(in crate::host) fn set_session_project(
        &self,
        session: &SessionId,
        project: &ProjectId,
        include: bool,
    ) -> Result<()> {
        let changed = if include {
            self.store().add_session_project(session, project)?
        } else {
            self.store().remove_session_project(session, project)?
        };
        let Some((name, path, event)) = changed else {
            return Ok(());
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

    fn hand(self: &Arc<Self>, session: &SessionId, turn: u64, ask: Ask, prepare: Option<Branching>) -> Result<()> {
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
        let summary = self.store().summary(session)?;
        let role_meta = summary.as_ref().and_then(|summary| summary.role.clone());
        let from_agent = summary.as_ref().is_some_and(|summary| summary.from.is_some());
        let project_brief = if role_meta.is_none() {
            self.store().project_intelligence(session).unwrap_or_default()
        } else {
            String::new()
        };
        let has = Has { tools: tool.is_some(), git, handed: &outbox, received: &inbox, project: &project_brief };
        let mut told = self.setup.told(&has);
        let read_only = role_meta.as_ref().is_some_and(|r| r.access == icebow_proto::SidecarAccess::ReadOnly);
        let before = if turn > 1 {
            let now = match &ask {
                Ask::Turn { of, .. } => *of,
                _ => None,
            };
            let (opening, conversation) = {
                let store = self.store();
                let (text, files) = store.opening(session)?;
                (recap::Opening { text, files }, store.conversation(session)?)
            };
            recap::told(self.shared.home(), Some(opening), conversation, now)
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
            agent::Dialect::apply_compaction_env(command, compact_pct, compact_window, &mut env);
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
            before,
            guardian: self.setup.guardian(),
            read_only,
            skip_predictions: read_only || role_meta.is_some() || from_agent,
            env,
            disabled_tools,
            classifier: self.plugin_classifier(),
            words: agent::Words::default(),
        };
        let words = start.words.clone();
        let (asks, asked) = mpsc::unbounded_channel();
        let id = self.starts.fetch_add(1, Ordering::Relaxed);
        let _ = asks.send(ask);
        let command = taking.map(|(_, command)| command);
        let busy = match prepare {
            Some(_) => Busy { told: Some(PREPARING.into()), ..Busy::default() },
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
                busy,
                words,
                compaction: None,
                compaction_guard: compact::CompactionGuard::default(),
                last_progress: Instant::now(),
                quiet: recover::QuietControl::default(),
            },
        );
        drop(live);
        if prepare.is_some() {
            self.tell(Change::Busy { session: session.clone(), text: Some(PREPARING.into()) });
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
            let mut start = start;
            let initial_project = match prepare {
                Some(branching) => host.prepare_apart(&session, branching, &mut start).await,
                None => Some(project_brief),
            };
            if let Some(initial_project) = initial_project {
                host.plugin_before_agent_spawn(&session, &agent_name, &mut start).await;
                host.attend(&session, id, command, start, asked, initial_project).await;
            }
            guard.armed = false;
            host.agent_exited(session, id, browser).await;
        });
        Ok(())
    }

    /// Makes the worktrees a new session works in, after its first message was answered, and points
    /// `start` at them. `None` when the session is not to start after all: it was stopped or
    /// archived meanwhile, or making them failed, which stops it with why.
    async fn prepare_apart(
        self: &Arc<Self>,
        session: &SessionId,
        branching: Branching,
        start: &mut Start,
    ) -> Option<String> {
        let (host, apart) = (self.clone(), session.clone());
        let made = tokio::task::spawn_blocking(move || host.work_apart(&apart, &branching)).await;
        let folders = match made {
            Ok(Ok(())) => self.folders(session),
            Ok(Err(why)) => Err(why),
            Err(why) => Err(anyhow::anyhow!("{why}")),
        };
        let folders = match folders {
            Ok(folders) => folders,
            Err(why) => {
                let _ =
                    self.asking.end(session, SessionState::Stopped, &format!("Could not make its worktree: {why:#}"));
                return None;
            }
        };
        let summary = self.store().summary(session).ok().flatten();
        if !summary.as_ref().is_some_and(|now| now.state == SessionState::Running) {
            return None;
        }
        let git = folders.iter().any(|folder| files::is_repository(folder));
        let github = self.setup.github() && folders.iter().any(|folder| self.forge.repo_slug(folder).is_some());
        let project_brief = if summary.as_ref().is_some_and(|s| s.role.is_some()) {
            String::new()
        } else {
            self.store().project_intelligence(session).unwrap_or_default()
        };
        let has = Has {
            tools: start.tool.is_some(),
            git,
            handed: &start.outbox,
            received: &start.inbox,
            project: &project_brief,
        };
        start.told = self.setup.told(&has);
        let mut disabled_tools = self.setup.profile_for(session).map(|p| p.disabled_tools).unwrap_or_default();
        if let Some(sidecar) = summary.as_ref().and_then(|s| s.role.as_ref()) {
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
            return None;
        }
        self.busy(session, |busy| busy.told = None);
        Some(project_brief)
    }

    fn has_paired_computers(&self) -> bool {
        icebow_link::others(self.shared.home()).into_iter().any(|folder| icebow_link::host_of(&folder).is_some())
    }

    fn apply_context_disabled_tools(&self, disabled: &mut Vec<String>, github: bool) {
        extend_context_disabled_tools(disabled, github, self.has_paired_computers(), self.setup.has_rex_hosts());
    }

    async fn agent_exited(self: &Arc<Self>, session: SessionId, id: u64, browser: Option<agent::Browser>) {
        let replaced = self.finish_agent_exit_sync(&session, id, false);
        self.finish_agent_exit_async(session, browser, replaced).await;
    }

    fn finish_agent_exit_sync(self: &Arc<Self>, session: &SessionId, id: u64, panicked: bool) -> bool {
        let (own, replaced, had_busy) = {
            let mut pending = self.rewinds();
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

    async fn attend(
        self: &Arc<Self>,
        session: &SessionId,
        id: u64,
        command: Option<Vec<String>>,
        start: Start,
        mut asked: mpsc::UnboundedReceiver<Ask>,
        initial_project: String,
    ) {
        let browser = start.browser.clone();
        let (to_agent, asks) = mpsc::unbounded_channel();
        let mut to_agent = Some(to_agent);
        let (reports, mut reported) = mpsc::unbounded_channel();
        let report = move |turn: u64, did: Did| drop(reports.send((turn, did)));
        let agent = agent::run(command, self.pace, start, asks, report);
        tokio::pin!(agent);
        let (mut there, mut open) = (true, true);
        // The turn whose agent moved on since its files were last looked at: they are looked at
        // again a while after, so what it changed shows while it works, not only once it ends.
        let mut stepped: Option<u64> = None;
        let mut last_project = initial_project;
        let mut active_origin: Option<String> = None;
        let mut out_task: Option<tokio::task::JoinHandle<()>> = None;
        let mut pr_tracker = TurnPrTracker::default();
        let mut looks = tokio::time::interval(LOOK_AGAIN);
        looks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // A turn that goes quiet checks in once automatically when idle (no active tool), then
        // asks the person whether to keep waiting, check in, restart, or stop instead of forcibly
        // killing live work.
        let (stall_after, mut watch) = (self.stall_after(), recover::Watch::default());
        let mut warning_shown = false;
        let mut checks = tokio::time::interval(recover::STALL_CHECK);
        checks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = &mut agent, if there => there = false,
                _ = checks.tick(), if stall_after.is_some() => {
                    let (can_nudge, snooze_until, pending_check_in) = {
                        let mut live_map = self.live();
                        if let Some(live) = live_map.get_mut(session).filter(|l| l.id == id) {
                            live.last_progress = Instant::now();
                            (live.steers, live.quiet.snooze_until.take(), live.quiet.pending_check_in.is_some())
                        } else {
                            (false, None, false)
                        }
                    };
                    if let Some(until) = snooze_until {
                        watch.snooze_until(until);
                        warning_shown = false;
                    }
                    if pending_check_in {
                        warning_shown = false;
                        continue;
                    }
                    let has_fg_tool = watch.has_foreground_tool();
                    if self.turn_waits_or_works(session, id, has_fg_tool) {
                        watch.touch();
                        if warning_shown {
                            self.keep_stall_warning(session, None);
                            warning_shown = false;
                        }
                    } else {
                        let now = Instant::now();
                        match watch.evaluate(now, can_nudge) {
                            recover::WatchState::Active => {
                                if warning_shown {
                                    self.keep_stall_warning(session, None);
                                    warning_shown = false;
                                }
                            }
                            recover::WatchState::AutoCheckIn { turn } => {
                                watch.mark_check_in(now, true);
                                if warning_shown {
                                    self.keep_stall_warning(session, None);
                                    warning_shown = false;
                                }
                                if let Some(to) = to_agent.as_ref()
                                    && to
                                        .send(Ask::Steer {
                                            turn,
                                            text: recover::idle_check_in_prompt(),
                                            files: Vec::new(),
                                        })
                                        .is_ok()
                                {
                                    self.moment(session, "Checked in with agent");
                                }
                            }
                            recover::WatchState::Warn(warning) => {
                                self.keep_stall_warning(session, Some(&warning));
                                warning_shown = true;
                            }
                        }
                    }
                }
                _ = looks.tick(), if stepped.is_some() => {
                    if let Some(turn) = stepped.take()
                        && self.live().get(session).is_some_and(|live| live.id == id && live.turn == turn)
                    {
                        self.keep_after(session, turn, false).await;
                    }
                }
                ask = asked.recv(), if there && open => match ask {
                    Some(Ask::Turn { turn, of, text, files, chosen, origin_plugin }) => {
                        watch.began(turn);
                        if let Some(live) = self.live().get_mut(session).filter(|l| l.id == id) {
                            live.quiet = recover::QuietControl::default();
                        }
                        let continues = turn > 1 && of.is_none();
                        pr_tracker.began(continues);
                        if warning_shown {
                            self.keep_stall_warning(session, None);
                            warning_shown = false;
                        }
                        self.touch_live_progress(session, id);
                        active_origin = origin_plugin;
                        self.keep_before(session, turn, continues).await;
                        let mut text = self.plugin_before_turn(session, turn, text, active_origin.as_deref()).await;
                        text = self.refresh_project_context(session, text, &mut last_project);
                        self.touch_live_progress(session, id);
                        let _ = to_agent.as_ref().map(|to| {
                            to.send(Ask::Turn { turn, of, text, files, chosen, origin_plugin: active_origin.clone() })
                        });
                    }
                    Some(Ask::Compact { turn, compaction_id, instructions, mode, chosen }) => {
                        last_project.clear();
                        let instructions = self.plugin_before_compact(session, mode, instructions).await;
                        let _ = to_agent.as_ref().map(|to| {
                            to.send(Ask::Compact { turn, compaction_id, instructions, mode, chosen })
                        });
                    }
                    Some(Ask::Steer { turn, text, files }) => {
                        let check_in_at = self
                            .live()
                            .get_mut(session)
                            .filter(|live| live.id == id)
                            .and_then(|live| live.quiet.pending_check_in.take());
                        if let Some(at) = check_in_at {
                            watch.mark_check_in(at, false);
                            warning_shown = false;
                        } else {
                            watch.steered();
                        }
                        let _ = to_agent.as_ref().map(|to| to.send(Ask::Steer { turn, text, files }));
                    }
                    Some(other) => drop(to_agent.as_ref().map(|to| to.send(other))),
                    None => (open, to_agent) = (false, None),
                },
                report = reported.recv() => match report {
                    Some((turn, did)) => {
                        let asked_any = matches!(
                            did,
                            Did::Asked(_)
                                | Did::Allowed(_)
                                | Did::ApprovedPreviewEval
                                | Did::Rewound { .. }
                                | Did::ContextUsage(_)
                                | Did::Steers(_)
                        );
                        let current =
                            self.live().get(session).is_some_and(|live| live.id == id && (live.turn == turn || asked_any));
                        if !current {
                            continue;
                        }
                        watch.heard(&did);
                        if matches!(did, Did::Heartbeat) {
                            if warning_shown {
                                self.keep_stall_warning(session, None);
                                warning_shown = false;
                            }
                            continue;
                        }
                        if warning_shown && !matches!(did, Did::Steers(_) | Did::Offers(_) | Did::Commands(_)) {
                            self.keep_stall_warning(session, None);
                            warning_shown = false;
                        }
                        let ended = matches!(did, Did::Finished(_) | Did::Stopped | Did::Out { .. } | Did::Failed { .. });
                        let finished = matches!(did, Did::Finished(_));
                        match &did {
                            Did::Finished(text) | Did::Said(text) => {
                                pr_tracker.note_mentioned(self.forge.pulls_in(text));
                            }
                            Did::Step { detail: Some(detail), .. } => {
                                let cwd = detail.cwd.as_deref().and_then(|c| pr_tracker.note_cwd(c));
                                if detail.status == StepStatus::Done
                                    && detail.exit_code.is_none_or(|code| code == 0)
                                    && let Some(output) = detail.output.as_deref()
                                {
                                    let pulls = self.forge.pulls_in(output);
                                    if detail.command.as_deref().is_some_and(files::is_pr_create_command) {
                                        let strict_age = pulls.len() > 1;
                                        for pull in pr_tracker.take_new_created(pulls.clone()) {
                                            self.ci.link_created_pr(
                                                session,
                                                pull,
                                                cwd.clone(),
                                                pr_tracker.started_ms(),
                                                strict_age,
                                            );
                                        }
                                    }
                                    pr_tracker.note_mentioned(pulls);
                                }
                            }
                            _ => {}
                        }
                        let pushes = if ended {
                            stepped = None;
                            self.keep_after(session, turn, true).await
                        } else if matches!(did, Did::CompactionDone { .. }) {
                            stepped = None;
                            Vec::new()
                        } else {
                            if !matches!(did, Did::Saying(_) | Did::ContextUsage(_) | Did::Compaction(_)) {
                                stepped = Some(turn);
                            }
                            Vec::new()
                        };
                        // A file handed over is offered as it lands, while the turn goes on, not
                        // only once it ends: looked for as the agent moves on, not as it writes.
                        if !matches!(did, Did::Saying(_))
                            && let Some(files) = self.results.look_handed(session)
                        {
                            self.plugin_file_handed(session, files, active_origin.as_deref());
                        }
                        if let Some(task) = self.did(session, id, turn, did) {
                            out_task = Some(task);
                        }
                        if ended {
                            if let Some(browser) = &browser {
                                browser.close().await;
                                self.activity.refresh_now();
                            }
                            let (mentioned_prs, step_cwds, turn_started_ms) = pr_tracker.take_turn_end();
                            self.ci.turn_ended(session, pushes, mentioned_prs, step_cwds, turn_started_ms);
                            self.landings.turn_ended();
                            self.plugin_turn_ended(session, turn, finished, active_origin.as_deref());
                        }
                    }
                    None => break,
                },
            }
        }
        if let Some(task) = out_task {
            let _ = task.await;
        }
    }

    fn did(
        self: &Arc<Self>,
        session: &SessionId,
        agent: u64,
        turn: u64,
        did: Did,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let asked = matches!(
            did,
            Did::Asked(_)
                | Did::Allowed(_)
                | Did::ApprovedPreviewEval
                | Did::Rewound { .. }
                | Did::ContextUsage(_)
                | Did::Steers(_)
        );
        if !self.live().get(session).is_some_and(|live| live.id == agent && (live.turn == turn || asked)) {
            return None;
        }
        if matches!(
            did,
            Did::Finished(_) | Did::CompactionDone { .. } | Did::Stopped | Did::Out { .. } | Did::Failed { .. }
        ) {
            self.busy(session, |busy| *busy = Busy::default());
        }
        let outcome = match did {
            Did::Step { text, detail, update } => {
                let is_in_place_update = update && detail.as_ref().is_some_and(|d| !d.id.is_empty());
                let says = (!update).then_some(text.as_str());
                let item = Item::Step { text: text.clone(), moment: false, detail };
                if is_in_place_update { self.record_any(session, item) } else { self.record(session, item, says) }
            }
            Did::Moment(text) => self.record(session, Item::Step { text, moment: true, detail: None }, None),
            Did::Said(text) => {
                let text = self.pictures_kept(session, &text);
                let says = Some(agent::opening(&text)).filter(|says| !says.is_empty());
                self.record(session, Item::Note { text }, says.as_deref())
            }
            Did::Picture(picture) => {
                let allowed_read = match picture.read.as_deref() {
                    Some(raw) => match std::fs::canonicalize(raw) {
                        Ok(canon) => {
                            let roots: Vec<PathBuf> = self
                                .session_picture_roots(session)
                                .into_iter()
                                .filter_map(|r| std::fs::canonicalize(r).ok())
                                .collect();
                            roots.iter().any(|root| canon.starts_with(root)).then_some(Some(raw))
                        }
                        Err(_) => Some(Some(raw)),
                    },
                    None => Some(None),
                };
                match allowed_read {
                    Some(read) => {
                        let kept =
                            attached::keep_shown(self.shared.home(), session, &picture.kind, &picture.bytes, read);
                        kept.and_then(|file| {
                            file.map_or(Ok(()), |file| self.record(session, Item::Picture { file }, None))
                        })
                    }
                    None => Ok(()),
                }
            }
            Did::Todos(items) => self.record(session, Item::Todos { items }, None),
            Did::Proposal(text) => self.record(session, Item::Proposal { text }, None),
            Did::Planned { request, option } => self.put_plan(session, request, option),
            Did::AgentSession(id) => self.store().keep_agent_session(session, &id),
            Did::Allowed(allowed) => self.store().keep_allowed(session, &allowed),
            Did::ApprovedPreviewEval => {
                let mut map = self.approved_preview_evals.lock().unwrap_or_else(|e| e.into_inner());
                *map.entry(session.clone()).or_insert(0) += 1;
                Ok(())
            }
            Did::Named(name) => self.store().name(session, &name).map(|named| {
                if let Some(event) = named {
                    self.tell(Change::Shell(event));
                }
            }),
            Did::Offers(options) => {
                self.speaking(session).map_or(Ok(()), |agent| self.setup.keep_options(&agent, &options))
            }
            Did::Switched { option, value } => self.store().prefer(session, &option, Some(&value)).map(|kept| {
                if let Some(event) = kept {
                    self.tell(Change::Shell(event));
                }
            }),
            Did::Commands(commands) => {
                self.speaking(session).map_or(Ok(()), |agent| self.setup.keep_commands(&agent, &commands))
            }
            Did::ContextUsage(usage) => self.handle_context_usage(session, usage),
            Did::Compaction(event) => self.handle_compaction(session, event),
            Did::CompactionDone { handoff } => self.handle_compaction_done(session, handoff),
            Did::Finished(message) => {
                let message = self.pictures_kept(session, &message);
                let says = agent::opening(&message);
                let says = if says.is_empty() { "Done." } else { &says };
                if let Err(why) = self.record(session, Item::Message { text: message.clone(), turn }, None) {
                    crate::host_log!("finished message for {} was not kept: {why:#}", session.0);
                }
                if let Some(name) = self.speaking(session) {
                    self.go_on_with_after(&name, session);
                }
                self.clear_failover_tried(session);
                self.trust_quota(session);
                let choice = self.setup.choice_for(session);
                self.setup.refresh_agent_quota(&choice);
                self.asking.end(session, SessionState::Done, says).and_then(|ended| match ended {
                    Ended::Asks => Ok(()),
                    Ended::Now | Ended::Before => self.release(session).map(drop),
                })
            }
            Did::Asked(request) => self.asking.put(session, request.clone(), Answer::Agent).map(|asked| {
                if !asked {
                    self.decline(session, &request);
                }
            }),
            Did::Saying(text) => {
                self.tell(Change::Saying { session: session.clone(), text });
                Ok(())
            }
            Did::Busy(text) => {
                self.busy(session, |busy| busy.told = text);
                Ok(())
            }
            Did::Heartbeat => Ok(()),
            Did::Next(next) => self.store().predict(session, next.as_deref()).map(|predicted| {
                if let Some(event) = predicted {
                    self.tell(Change::Shell(event));
                }
            }),
            Did::Steers(steers) => {
                if let Some(live) = self.live().get_mut(session) {
                    live.steers = steers;
                }
                if steers && let Err(why) = self.steer_held(session) {
                    crate::host_log!("could not steer held messages for {}: {why:#}", session.0);
                }
                Ok(())
            }
            Did::Tasks(listed) => {
                let outputs: HashMap<_, _> =
                    listed.iter().map(|known| (known.task.id.clone(), known.output.clone())).collect();
                let tasks: Vec<Task> = listed.into_iter().map(|known| known.task).collect();
                if let Some(live) = self.live().get_mut(session) {
                    live.outputs = outputs;
                    live.agent_tasks = tasks;
                }
                self.sync_tasks(session)
            }
            Did::Woke(why) => {
                let says = if why.trim().is_empty() { "Going on" } else { why.trim() };
                self.asking.woke(session, &agent::opening(says))
            }
            Did::Ran(shown) => self.folders(session).map(|mut folders| {
                self.terminals.agent_ran(session, &folders.swap_remove(0), &shown);
            }),
            Did::Point { of, point } => self.mark(session, of, &point),
            Did::Replayed(said) => self.replayed(session, &said),
            Did::Forks(forks) => self
                .store()
                .keep_forks(session, forks)
                .map(|kept| kept.into_iter().for_each(|event| self.tell(Change::Shell(event)))),
            Did::Rewound { operation, outcome } => {
                let waiting = {
                    let mut pending = self.rewinds();
                    if pending.get(session).is_some_and(|p| p.operation == operation) {
                        pending.remove(session)
                    } else {
                        None
                    }
                };
                if let Some(waiting) = waiting {
                    let recorded = outcome.and_then(|()| {
                        let (timed, event) = self.store().rewind(session, waiting.to).map_err(|e| e.to_string())?;
                        self.tell(Change::Item { session: session.clone(), timed });
                        self.tell(Change::Shell(event));
                        self.plugin_rewound(session, waiting.to);
                        Ok(())
                    });
                    let _ = waiting.done.send(recorded);
                }
                Ok(())
            }
            Did::Stopped => Ok(()),
            Did::Out { out, said } => return Some(self.out(session, out, said)),
            Did::Failed { why, retryable } => self.end_by_itself(session, &why, retryable).map(drop),
        };
        if let Err(why) = outcome {
            crate::host_log!("an agent update for {} was not kept: {why:#}", session.0);
        }
        None
    }

    fn session_picture_roots(&self, session: &SessionId) -> Vec<PathBuf> {
        let mut roots = self.folders(session).unwrap_or_default();
        let read_only = self
            .store()
            .summary(session)
            .ok()
            .flatten()
            .and_then(|s| s.role)
            .is_some_and(|r| r.access == icebow_proto::SidecarAccess::ReadOnly);
        if !read_only {
            let (attached_files, agent_session) = {
                let store = self.store();
                (store.attached(session).unwrap_or_default(), store.agent_session(session).ok().flatten())
            };
            let user_home = crate::projects::home_dir();
            roots.extend(super::results::extra_readable_roots_scoped(
                self.shared.home(),
                user_home.as_deref(),
                session,
                agent_session.as_deref(),
            ));
            roots.extend(super::results::session_attached_roots(self.shared.home(), &attached_files));
        }
        roots
    }

    /// The agent's words with the pictures they show from this computer's files kept beside the
    /// session, so that each device shows them.
    fn pictures_kept(&self, session: &SessionId, text: &str) -> String {
        let folders = self.folders(session).unwrap_or_default();
        let roots = self.session_picture_roots(session);
        attached::keep_pictures_in(self.shared.home(), session, folders.first().map(PathBuf::as_path), &roots, text)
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

    fn rewinds(&self) -> MutexGuard<'_, HashMap<SessionId, PendingRewind>> {
        self.rewinds.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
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

    pub(super) async fn rewind(
        self: &Arc<Self>,
        session: &SessionId,
        to: u64,
        then: Option<Saying>,
        screen: Screen,
    ) -> Result<Value> {
        let (done, outcome) = oneshot::channel();
        let operation = self.starts.fetch_add(1, Ordering::Relaxed);
        {
            let mut pending = self.rewinds();
            if pending.contains_key(session) {
                bail!("This session is already going back to a message.")
            }
            let known = self.store().summary(session)?.context("That session is no longer on this host.")?;
            if matches!(known.state, SessionState::Running | SessionState::Waiting) {
                bail!("It is still working. Stop it first, or wait for it to finish.")
            }
            self.forget_recovery(session);
            let point = self.store().point(session, to)?.filter(|point| point.rewind);
            let cursor = point.context("Its agent cannot go back to that message.")?.cursor;
            let turn = known.turns;
            pending.insert(session.clone(), PendingRewind { operation, to, done });
            if let Err(why) = self.hand(session, turn, Ask::Rewind { turn, operation, cursor }, None) {
                pending.remove(session);
                return Err(why);
            }
        }
        struct OnDrop<F: FnOnce()>(Option<F>);
        impl<F: FnOnce()> Drop for OnDrop<F> {
            fn drop(&mut self) {
                if let Some(f) = self.0.take() {
                    f();
                }
            }
        }
        let rewinds_ref = self.clone();
        let session_ref = session.clone();
        let mut clear = OnDrop(Some(move || {
            let mut pending = rewinds_ref.rewinds();
            if pending.get(&session_ref).is_some_and(|p| p.operation == operation) {
                pending.remove(&session_ref);
            }
        }));
        match tokio::time::timeout(REWINDING, outcome).await {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(why))) => bail!(why),
            Ok(Err(_)) => bail!("The agent stopped before it confirmed the rewind."),
            Err(_) => {
                // Keep PendingRewind registered until Did::Rewound, stop(), or agent_exited() clears it.
                clear.0 = None;
                bail!("The agent has not confirmed the rewind yet.")
            }
        }
        drop(clear);
        match then {
            Some(said) => Ok(self.send(&Saying { session: Some(session.clone()), ..said }, screen)?.answer()),
            None => Ok(Value::Null),
        }
    }

    pub(super) fn sync_tasks(&self, session: &SessionId) -> Result<()> {
        let mut merged = self.live().get(session).map(|live| live.agent_tasks.clone()).unwrap_or_default();
        for task in self.watches.tasks_for(session) {
            merged.retain(|existing| existing.id != task.id);
            merged.push(task);
        }
        merged.sort_by_key(|task| (!agent::live(task.state), std::cmp::Reverse(task.since_ms)));
        self.keep_tasks(session, &merged)
    }

    pub(self) fn keep_tasks(&self, session: &SessionId, tasks: &[Task]) -> Result<()> {
        if let Some(event) = self.store().keep_tasks(session, tasks)? {
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    fn steering(&self, session: &SessionId) -> Option<u64> {
        let turn =
            self.live().get(session).filter(|live| live.steers && !live.asks.is_closed()).map(|live| live.turn)?;
        let state = self.store().summary(session).ok()??.state;
        let going = matches!(state, SessionState::Running);
        going.then_some(turn)
    }

    fn steered(&self, session: &SessionId, said: Item, hops: u32, queued: Option<&str>) -> Result<bool> {
        let taken = self.live().get(session).and_then(|live| live.words.take());
        let before = taken.map(|text| Item::Note { text: self.pictures_kept(session, &text) });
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

    pub(super) fn task_output(&self, session: &SessionId, task: &str) -> Result<Value> {
        if let Some(path) = self.watches.output_path(session, task) {
            let (text, cut) = agent::printed(&path)?;
            return Ok(json!({ "printed": { "session": session, "task": task, "text": text, "cut": cut } }));
        }
        let kept = self.live().get(session).map(|live| live.outputs.get(task).cloned());
        let kept = kept.context("What that task printed is no longer kept: its agent has stopped.")?;
        let Some(kept) = kept.context("That task is no longer listed.")? else {
            return Ok(json!({ "printed": { "session": session, "task": task, "text": "", "unseen": true } }));
        };
        let (text, cut) = agent::printed(&kept)?;
        Ok(json!({ "printed": { "session": session, "task": task, "text": text, "cut": cut } }))
    }

    pub(super) fn stop_task(&self, session: &SessionId, task: &str) -> Result<()> {
        if self.watches.stop_one(session, task) {
            let _ = self.sync_tasks(session);
            return Ok(());
        }
        let asked = self.live().get(session).map(|live| live.asks.send(Ask::StopTask(task.to_owned())).is_ok());
        if asked != Some(true) {
            bail!("That task's agent is no longer running.")
        }
        Ok(())
    }

    fn speaking(&self, session: &SessionId) -> Option<String> {
        self.live().get(session).map(|live| live.name.clone()).filter(|name| !name.is_empty())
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

    pub(super) fn stop(&self, session: &SessionId) -> Result<()> {
        let retrying_recovery =
            self.store().summary(session)?.filter(SessionSummary::retrying).and_then(|summary| summary.recovery);
        if let Some(mut recovery) = retrying_recovery {
            recovery.retry_ms = 0;
            recovery.given_up = true;
            self.keep_recovery(session, Some(&recovery));
            return Ok(());
        }
        let cancelled_rewind = self.rewinds().remove(session).is_some();
        let ended_turn = matches!(self.asking.end(session, SessionState::Stopped, "Stopped by you.")?, Ended::Now);
        if !ended_turn && !cancelled_rewind {
            bail!("That session is not running.")
        }
        self.busy(session, |busy| *busy = Busy::default());
        self.forget_recovery(session);
        self.results.look_handed(session);
        if let Some(agent) = self.live().get(session) {
            let _ = agent.asks.send(Ask::Stop);
        }
        Ok(())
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

fn extend_context_disabled_tools(
    disabled: &mut Vec<String>,
    github: bool,
    has_paired_computers: bool,
    has_rex_hosts: bool,
) {
    let mut disable = |tools: &[&str]| {
        for &name in tools {
            if !disabled.iter().any(|existing| existing == name) {
                disabled.push(name.to_owned());
            }
        }
    };
    if !github {
        disable(agent::GITHUB_TOOLS);
    }
    if !has_paired_computers {
        disable(agent::REMOTE_JOB_TOOLS);
    }
    if !has_rex_hosts {
        disable(agent::REX_TOOLS);
    }
}
