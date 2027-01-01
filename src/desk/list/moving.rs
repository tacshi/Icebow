//! Moving a session to another of the person's computers: where it could go on, what the person
//! chose of that, and following it there once it is.

use std::{collections::HashMap, path::PathBuf, time::Duration};

use icebow_proto::{Call, HostId, MoveAct, MoveLook, MoveStage, Project, SessionId, SessionMove, SessionSummary};
use nsh_core::prelude::*;
use serde_json::Value;

use super::order::SessionKey;
use crate::{
    desk::{Desk, projects},
    host::Host,
    i18n::{tr, tr_args, tr_string},
};

/// Whether a computer has the repositories a session works in.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Repos {
    /// It works in none.
    Needless,
    Has(SharedString),
    /// It gets this one first.
    Fetches(SharedString),
    /// It has no copy of this one, and nowhere to get it from.
    Lacks(SharedString),
}

/// What there is to know of a computer a session could move to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Standing {
    online: bool,
    /// Its Icebow knows how to take a session in.
    takes: bool,
    /// The computer the session is on can reach it.
    reached: bool,
    /// The session was on it before, and it has not cleared its copy yet.
    has_copy: bool,
    repos: Repos,
    /// The agent the session has, by its name, and whether this computer has it.
    agent: (SharedString, bool),
    any_agent: bool,
}

impl Standing {
    /// What its row says, and whether it can be picked. `from` is the computer the session is on.
    fn says(&self, from: &str) -> (SharedString, bool) {
        if !self.online {
            return (tr("sessions.link.offline"), false);
        }
        if !self.takes {
            return (tr("app.moving.needs_an_update"), false);
        }
        if !self.reached {
            return (tr_args("app.moving.not_paired_with", &[("name", &from)]), false);
        }
        if let Repos::Lacks(name) = &self.repos {
            return (tr_args("app.moving.has_no_copy_of", &[("name", name)]), false);
        }
        if !self.any_agent {
            return (tr("app.moving.has_no_agent"), false);
        }
        let (agent, has_agent) = &self.agent;
        let without = |says: SharedString| match (has_agent, agent.is_empty()) {
            (false, false) => {
                format!("{says} \u{b7} {}", tr_args("app.moving.without_name", &[("name", agent)])).into()
            }
            _ => says,
        };
        let says = match &self.repos {
            _ if self.has_copy => without(tr("app.moving.still_has_its_copy")),
            Repos::Fetches(name) => without(tr_args("app.desk_projects.will_fetch_name", &[("name", name)])),
            Repos::Has(name) if *has_agent => {
                tr_args("app.moving.has_name_and_agent", &[("name", name), ("agent", agent)])
            }
            Repos::Has(name) => without(tr_args("app.desk_projects.has_name", &[("name", name)])),
            _ if *has_agent => tr_args("app.desk_projects.has_name", &[("name", agent)]),
            _ => tr_args("app.moving.has_no_name", &[("name", agent)]),
        };
        (says, true)
    }
}

/// A computer a session could move to, as the panel lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MoveTarget {
    pub id: HostId,
    pub name: SharedString,
    pub online: bool,
    /// What it has of what the session needs, or why it cannot take it.
    pub says: SharedString,
    pub can: bool,
    /// The agents that can go on with it there, by their ids and names.
    pub agents: Vec<(String, SharedString)>,
    /// Whether the session was there before.
    has_copy: bool,
    /// Whether it has the agent the session has.
    same_agent: bool,
}

impl MoveTarget {
    /// The agent to go on with unless the person picks another: the one the session has, if it can.
    fn agent(&self, own: &str) -> Option<&str> {
        let same = self.agents.iter().find(|(id, _)| id == own);
        same.or_else(|| self.agents.first()).map(|(id, _)| id.as_str())
    }
}

/// The one to pick for the person: where the session was before, else where its agent is too.
fn best(targets: &[MoveTarget]) -> Option<&MoveTarget> {
    let can = targets.iter().filter(|target| target.can);
    can.min_by_key(|target| (!target.has_copy, !target.same_agent))
}

/// How long the host has to answer: before it says yes, it asks the other computer.
const ANSWERS: Duration = Duration::from_secs(60);

async fn ask_move(host: Host, session: SessionId, act: MoveAct) -> Result<Value, String> {
    let asker = untracked(|| host.asker());
    asker.answer(Call::Move { session, act }, ANSWERS).await
}

/// How far `session` of `host` has moved, or that it is there from another computer or went to one.
fn move_of(host: &Host, session: &SessionId) -> Option<SessionMove> {
    host.session(session)?.moving
}

/// Leaves a session that moved in `all` only where it goes on, once that computer lists it. Until then
/// the copy that it left last stands for it, which says where it went.
pub(in crate::desk) fn list_where_they_go_on<T>(all: &mut Vec<T>, session: impl Fn(&T) -> &SessionSummary) {
    if all.iter().all(|one| goes_on(session(one))) {
        return;
    }
    let left_at = |session: &SessionSummary| session.moving.as_ref().map(|moved| moved.at_ms);
    let mut stands: HashMap<&SessionId, usize> = HashMap::new();
    for (at, one) in all.iter().map(&session).enumerate() {
        let best = stands.entry(&one.id).or_insert(at);
        let before = session(&all[*best]);
        if (goes_on(one), left_at(one)) > (goes_on(before), left_at(before)) {
            *best = at;
        }
    }
    let stays = all.iter().map(&session).enumerate().map(|(at, one)| goes_on(one) || stands[&one.id] == at);
    let mut stays = stays.collect::<Vec<bool>>().into_iter();
    all.retain(|_| stays.next() == Some(true));
}

/// Whether `session` goes on where it is listed, rather than being the copy it left there or leaves as
/// it starts elsewhere.
fn goes_on(session: &SessionSummary) -> bool {
    let left = |moved: &SessionMove| matches!(moved.stage, MoveStage::Left | MoveStage::Starting);
    !session.moving.as_ref().is_some_and(left)
}

/// The agents of `host` that can go on with a session, by their ids and names.
fn agents_at(host: Host) -> Vec<(String, SharedString)> {
    let signed_in = |agent: &icebow_proto::AgentOffer| agent.signed_in != Some(false);
    host.agents().into_iter().filter(signed_in).map(|agent| (agent.id, agent.name.into())).collect()
}

/// How a move was asked for from here: the agent to go on with, if another, whether to stop its turn,
/// and whether to bring what git leaves out.
#[derive(Default)]
struct Chosen {
    agent: Option<String>,
    now: bool,
    left_out: bool,
}

/// The panel that moves a session, and what is chosen in it.
#[derive(Clone, Copy)]
pub(crate) struct Moving {
    open: Signal<Option<SessionKey>>,
    look: Signal<Option<MoveLook>>,
    to: Signal<Option<HostId>>,
    agent: Signal<Option<String>>,
    pub(crate) now: Signal<bool>,
    pub(crate) left_out: Signal<bool>,
    asking: Signal<bool>,
    trouble: Signal<Option<SharedString>>,
    /// What was asked of each move from here, to try one again.
    asked: Stored<HashMap<SessionKey, MoveAct>>,
}

impl Moving {
    pub(in crate::desk) fn new() -> Self {
        Self {
            open: signal(None),
            look: signal(None),
            to: signal(None),
            agent: signal(None),
            now: signal(false),
            left_out: signal(false),
            asking: signal(false),
            trouble: signal(None),
            asked: stored(HashMap::new()),
        }
    }

    /// What would come along, once the computer the session is on has looked.
    pub(crate) fn look(self) -> Option<MoveLook> {
        self.look.get()
    }

    #[cfg(test)]
    pub(crate) fn looked_for_test(self, look: MoveLook) {
        batch(|| {
            self.look.set(Some(look));
            self.trouble.set(None);
        });
    }

    /// Whether the move was asked for, and not answered yet.
    pub(crate) fn asking(self) -> bool {
        self.asking.get()
    }

    /// Why the move did not begin.
    pub(crate) fn trouble(self) -> Option<SharedString> {
        self.trouble.get()
    }

    pub(crate) fn pick(self, to: &HostId) {
        batch(|| {
            self.to.set(Some(to.clone()));
            self.agent.set(None);
            self.trouble.set(None);
        });
    }

    pub(crate) fn pick_agent(self, agent: &str) {
        batch(|| {
            self.agent.set(Some(agent.to_owned()));
            self.trouble.set(None);
        });
    }
}

impl Desk {
    pub(crate) fn moving(&self) -> Moving {
        self.moving
    }

    /// Whether `session` on `host` is one that can move, were there a computer for it. The lead of a
    /// team stays where the team's board is, and a session beside another where that one is.
    pub(crate) fn can_move(&self, host: Host, session: &SessionSummary) -> bool {
        let free = session.role.is_none() && session.team.as_ref().is_none_or(|team| !team.is_root);
        let still = |moved: &SessionMove| matches!(moved.stage, MoveStage::Waits | MoveStage::Came | MoveStage::Stayed);
        let put = session.moving.as_ref().is_none_or(still);
        self.several() && host.moves_sessions() && free && put && !session.archived
    }

    /// Opens the panel that moves `session`, over that session.
    pub(crate) fn open_move(&self, host: Host, session: &SessionId) {
        self.open_on(&host, session);
        let moving = self.moving;
        let key = (host.place().home().clone(), session.clone());
        if moving.open.with_untracked(|open| open.as_ref() == Some(&key)) {
            return;
        }
        // One that waits to move, or did not get there, opens as it was chosen.
        let moved = untracked(|| move_of(&host, session));
        let moved = moved.filter(|moved| matches!(moved.stage, MoveStage::Waits | MoveStage::Stayed));
        let Chosen { agent, left_out, .. } =
            moved.as_ref().map(|moved| self.chosen_for(&key, moved)).unwrap_or_default();
        batch(|| {
            moving.look.set(None);
            moving.to.set(moved.map(|moved| moved.host));
            moving.agent.set(agent);
            moving.now.set(false);
            moving.left_out.set(left_out);
            moving.asking.set(false);
            moving.trouble.set(None);
            moving.open.set(Some(key.clone()));
        });
        for other in untracked(|| self.hosts()) {
            other.look_settings();
        }
        let session = session.clone();
        self.owner.run(|| {
            drop(spawn(async move {
                let look = ask_move(host, session, MoveAct::Look).await;
                if moving.open.with_untracked(|open| open.as_ref() != Some(&key)) {
                    return;
                }
                let look = look.and_then(|look| serde_json::from_value(look).map_err(|why| why.to_string()));
                match look {
                    Ok(look) => moving.look.set(Some(look)),
                    Err(why) => moving.trouble.set(Some(why.into())),
                }
            }))
        });
    }

    pub(crate) fn close_move(&self) {
        self.moving.open.set(None);
    }

    /// Whether `session` moves in the middle of its turn, so the person chooses when.
    pub(crate) fn moves_mid_turn(&self, session: &SessionSummary) -> bool {
        session.in_a_turn()
    }

    /// The session the panel is open for: only while it is the one open.
    pub(crate) fn moving_open(&self) -> Option<(Host, SessionSummary)> {
        let (home, id) = self.moving.open.get()?;
        let host = self.current();
        (host.home_eq(&home) && host.is_open(&id)).then(|| host.session(&id)).flatten().map(|session| (host, session))
    }

    /// The computers `session` on `from` could move to, in the order they are listed everywhere, so
    /// that picking one moves none.
    pub(crate) fn move_targets(&self, from: Host, session: &SessionSummary) -> Vec<MoveTarget> {
        let look = self.moving.look.get();
        let own = look.as_ref().map(|look| look.agent.clone()).filter(|agent| !agent.is_empty());
        let own = own.or_else(|| Some(from.agents().into_iter().find(|agent| agent.name == session.agent)?.id));
        let own = own.unwrap_or_default();
        let works_in = projects::of_session(session, &from.projects_added());
        let target = |host: Host| {
            let id = host.stable_host_id()?;
            let agents = agents_at(host);
            let same_agent = agents.iter().any(|(id, _)| *id == own);
            let has_copy = move_of(&host, &session.id).is_some_and(|moved| moved.is_copy());
            let standing = Standing {
                online: host.connected(),
                takes: host.moves_sessions(),
                reached: look.as_ref().is_none_or(|look| look.reaches.contains(&id)),
                has_copy,
                repos: repos_at(host, &works_in),
                agent: (session.agent.clone().into(), same_agent),
                any_agent: !agents.is_empty(),
            };
            let (says, can) = standing.says(&from.computer_name());
            let name = host.computer_name();
            Some(MoveTarget { id, name, online: standing.online, says, can, agents, has_copy, same_agent })
        };
        self.hosts().into_iter().filter(|host| *host != from && host.has_host()).filter_map(target).collect()
    }

    /// The computer picked of `targets`: the person's pick while it can take the session, else the best.
    pub(crate) fn move_target(&self, targets: &[MoveTarget]) -> Option<MoveTarget> {
        let picked = self.moving.to.get();
        let picked = targets.iter().find(|target| target.can && Some(&target.id) == picked.as_ref());
        picked.or_else(|| best(targets)).cloned()
    }

    /// The agent to go on with at `target`, by its id there, and whether it keeps all it knows.
    pub(crate) fn move_agent(&self, target: &MoveTarget) -> Option<(String, bool)> {
        let look = self.moving.look.get().unwrap_or_default();
        let picked = self.moving.agent.get().filter(|picked| target.agents.iter().any(|(id, _)| id == picked));
        let agent = picked.or_else(|| target.agent(&look.agent).map(str::to_owned))?;
        let keeps = look.remembers && agent == look.agent;
        Some((agent, keeps))
    }

    /// Moves the session the panel is open for as it is chosen there.
    pub(crate) fn begin_move(&self) {
        let moving = self.moving;
        let chosen = untracked(|| {
            let (host, session) = self.moving_open()?;
            let target = self.move_target(&self.move_targets(host, &session))?;
            let (agent, _) = self.move_agent(&target)?;
            let own = moving.look.get().is_some_and(|look| look.agent == agent);
            let act = MoveAct::Begin {
                to: target.id,
                agent: (!own).then_some(agent),
                now: moving.now.get() && session.in_a_turn(),
                left_out: moving.left_out.get(),
            };
            Some((host, session.id, act))
        });
        let Some((host, session, act)) = chosen else { return };
        if moving.asking.get_untracked() {
            return;
        }
        batch(|| {
            moving.asking.set(true);
            moving.trouble.set(None);
        });
        let desk = *self;
        self.owner.run(|| {
            drop(spawn(async move {
                let key = (host.place().home().clone(), session.clone());
                let begun = desk.ask_to_move(host, session, act).await;
                if moving.open.with_untracked(|open| open.as_ref() != Some(&key)) {
                    return;
                }
                batch(|| {
                    moving.asking.set(false);
                    match begun {
                        Ok(()) => desk.close_move(),
                        Err(why) => moving.trouble.set(Some(why.into())),
                    }
                });
            }))
        });
    }

    async fn ask_to_move(self, host: Host, session: SessionId, act: MoveAct) -> Result<(), String> {
        let key = (host.place().home().clone(), session.clone());
        self.moving.asked.with(|asked| asked.insert(key, act.clone()));
        ask_move(host, session, act).await.map(drop)
    }

    /// Asks `host` for `act` about the move of `session`, outside of the panel, and says what stops it.
    fn act_on_move(&self, host: Host, session: &SessionId, act: MoveAct) {
        let (desk, session) = (*self, session.clone());
        self.owner.run(|| {
            drop(spawn(async move {
                if let Err(why) = desk.ask_to_move(host, session, act).await {
                    host.say(why);
                }
            }))
        });
    }

    /// Has a move that waits for the turn of `session` to end stop that turn, and go.
    pub(crate) fn move_now(&self, host: Host, session: &SessionId) {
        if let Some(act) = untracked(|| self.move_again(host, session, true)) {
            self.act_on_move(host, session, act);
        }
    }

    /// Tries a move of `session` again that did not get there.
    pub(crate) fn retry_move(&self, host: Host, session: &SessionId) {
        if let Some(act) = untracked(|| self.move_again(host, session, false)) {
            self.act_on_move(host, session, act);
        }
    }

    /// What asks for the move of `session` anew: as it was asked from here, else as its host tells it.
    fn move_again(&self, host: Host, session: &SessionId, at_once: bool) -> Option<MoveAct> {
        let known = host.session(session)?;
        let moved = known.moving.as_ref()?;
        let key = (host.place().home().clone(), session.clone());
        let Chosen { agent, now, left_out } = self.chosen_for(&key, moved);
        let agent = agent.or_else(|| {
            let there = self.host_by_id(&moved.host).filter(|_| moved.agent != known.agent)?;
            there.agents().into_iter().find(|agent| agent.name == moved.agent).map(|agent| agent.id)
        });
        Some(MoveAct::Begin { to: moved.host.clone(), agent, now: now || at_once, left_out })
    }

    /// How the move `moved` of a session was asked for, when that was from here.
    fn chosen_for(&self, session: &SessionKey, moved: &SessionMove) -> Chosen {
        match self.moving.asked.with(|asked| asked.get(session).cloned()) {
            Some(MoveAct::Begin { to, agent, now, left_out }) if to == moved.host => Chosen { agent, now, left_out },
            _ => Chosen::default(),
        }
    }

    /// Calls the move of `session` off, or puts away that it did not get there.
    pub(crate) fn cancel_move(&self, host: Host, session: &SessionId) {
        let session = session.clone();
        self.owner.run(|| {
            drop(spawn(async move {
                if let Err(why) = ask_move(host, session, MoveAct::Cancel).await {
                    host.say(why);
                }
            }))
        });
    }

    /// Whether the computer `session` came from by `moved` is there to take it back, and has its copy yet.
    pub(crate) fn can_move_back(&self, session: &SessionId, moved: &SessionMove) -> bool {
        let has_copy = |there: Host| move_of(&there, session).is_some_and(|moved| moved.is_copy());
        self.host_by_id(&moved.host).is_some_and(|there| there.connected() && has_copy(there))
    }

    /// Moves `session` back to the computer it came from, once its turn ends. Where that has not got
    /// the agent it went on with, the panel opens to choose another.
    pub(crate) fn move_back(&self, host: Host, session: &SessionId) {
        let Some((known, moved)) = untracked(|| host.session(session)).and_then(|mut known| {
            let moved = known.moving.take()?;
            Some((known, moved))
        }) else {
            return;
        };
        let there = untracked(|| self.host_by_id(&moved.host).map(agents_at)).unwrap_or_default();
        if !there.is_empty() && !there.iter().any(|(_, name)| **name == *known.agent) {
            self.open_move(host, session);
            self.moving.pick(&moved.host);
            return;
        }
        self.act_on_move(host, session, MoveAct::Begin { to: moved.host, agent: None, now: false, left_out: false });
    }

    /// Whether the computer with the board of the team of `session` has not heard yet that it moved: the one
    /// it left still tells it.
    pub(crate) fn is_unheard_by_its_team(&self, session: &SessionId) -> bool {
        let waits = |moved: SessionMove| moved.stage == MoveStage::Left && moved.why.is_some();
        self.hosts().iter().filter_map(|host| move_of(host, session)).any(waits)
    }

    /// The other computer of a move, as this device names it.
    pub(crate) fn moved_name(&self, moved: &SessionMove) -> SharedString {
        self.host_by_id(&moved.host).map_or_else(|| moved.computer.clone().into(), |host| host.computer_name())
    }

    /// Has what is being written in the Stage to `session` go along from `from` to `to`, where it goes on.
    pub(crate) fn reply_goes_to(&self, session: &SessionId, from: Host, to: Host) {
        let key = |host: Host| (untracked(|| host.place().home().clone()), session.clone());
        self.replies.with(|replies| {
            if let Some(reply) = replies.remove(&key(from)) {
                replies.insert(key(to), reply);
            }
        });
    }

    /// How a move is going, in a few words.
    pub(crate) fn move_says(&self, moved: &SessionMove) -> SharedString {
        let name = self.moved_name(moved);
        match moved.stage {
            MoveStage::Fetching => tr_args("app.moving.name_gets_the_repository", &[("name", &name)]),
            MoveStage::Sending => {
                let (sent, total) = sent_of(moved.sent, moved.total);
                tr_args("app.moving.sending_sent_of_total", &[("sent", &sent), ("total", &total)])
            }
            MoveStage::SettingUp => tr_args("app.moving.setting_up_the_folder_on_name", &[("name", &name)]),
            MoveStage::Starting if moved.why.is_some() => {
                tr_args("app.moving.waiting_for_name_to_answer", &[("name", &name)])
            }
            MoveStage::Starting if !moved.agent.is_empty() => {
                tr_args("app.moving.starting_agent", &[("agent", &moved.agent)])
            }
            MoveStage::Starting => tr("app.moving.starting"),
            _ => tr("app.moving.packing"),
        }
    }

    /// Goes to the computer a session went on at when it is the one open, with what was being written
    /// to it.
    pub(in crate::desk) fn follow_moves(self) {
        effect(move || {
            let elsewhere = self.moving.open.with(|open| {
                let host = self.current();
                open.as_ref().is_some_and(|(home, id)| !(host.home_eq(home) && host.is_open(id)))
            });
            if elsewhere {
                self.close_move();
            }
        });
        let gone = computed(move || {
            let host = self.current();
            let session = host.open_session()?;
            let moved = session.moving.filter(SessionMove::is_copy)?;
            let there = self.host_by_id(&moved.host)?;
            there.session(&session.id).filter(goes_on).map(|_| (host, there, session.id))
        });
        effect(move || {
            let Some((host, there, session)) = gone.get() else { return };
            untracked(|| {
                batch(|| {
                    let (from, to): (PathBuf, PathBuf) = (host.place().home().clone(), there.place().home().clone());
                    self.drafts.goes_to(&session, &from, &to);
                    if self.is_muted(&host, &session) != self.is_muted(&there, &session) {
                        self.toggle_mute(&there, &session);
                    }
                    self.open_on(&there, &session);
                    self.flush_draft_for(&to, &session);
                });
            });
        });
    }
}

/// How `host` stands to the repositories a session works in: the first it has no copy of counts.
fn repos_at(host: Host, works_in: &[Project]) -> Repos {
    let there = host.projects_added();
    let Some(first) = works_in.first() else { return Repos::Needless };
    let mut fetches = None;
    for project in works_in.iter() {
        if projects::has_project(project, &there) {
            continue;
        }
        let name = SharedString::from(project.name.clone());
        let can_fetch = |remote| {
            projects::host_can_host_cloud_repo(&remote, &there, host.supports_managed_repos(), |forge| {
                host.has_forge_host(forge)
            })
        };
        if !projects::remote_of_project(project).is_some_and(can_fetch) {
            return Repos::Lacks(name);
        }
        fetches.get_or_insert(name);
    }
    if let Some(name) = fetches {
        return Repos::Fetches(name);
    }
    match works_in.len() {
        1 => Repos::Has(first.name.clone().into()),
        count => Repos::Has(tr_args("app.moving.count_folders", &[("count", &count)])),
    }
}

/// How much of the way of `moved` is behind it, of 1: what is sent takes most of it.
pub(crate) fn share_of(moved: &SessionMove) -> f32 {
    let sent = if moved.total == 0 { 0.0 } else { (moved.sent as f64 / moved.total as f64).min(1.0) as f32 };
    match moved.stage {
        MoveStage::Fetching => 0.05,
        MoveStage::Packing => 0.1,
        MoveStage::Sending => 0.15 + 0.6 * sent,
        MoveStage::SettingUp => 0.8,
        MoveStage::Starting => 0.95,
        _ => 0.0,
    }
}

/// How much was sent and how much there is, in the unit of the whole: `3.5`, `8.4 MB`.
fn sent_of(sent: u64, total: u64) -> (String, String) {
    const KB: f64 = 1000.0;
    let (unit, name, digits) = match total as f64 {
        total if total >= KB * KB * KB => (KB * KB * KB, "GB", 1),
        total if total >= KB * KB => (KB * KB, "MB", 1),
        _ => (KB, "KB", 0),
    };
    let sent = sent.min(total) as f64 / unit;
    (format!("{sent:.digits$}"), format!("{:.digits$} {name}", total as f64 / unit))
}

/// What comes along with a session, in a sentence.
pub(crate) fn comes_along(look: &MoveLook) -> SharedString {
    let files = match look.files {
        0 => None,
        1 => Some(tr_string("app.moving.changed_files_one")),
        n => Some(crate::i18n::tr_args_string("app.moving.changed_files", &[("count", &n)])),
    };
    let commits = match look.commits {
        0 => None,
        1 => Some(tr_string("app.moving.commits_one")),
        n => Some(crate::i18n::tr_args_string("app.moving.commits", &[("count", &n)])),
    };
    match (files, commits) {
        (None, None) => tr("app.moving.the_conversation_comes_along"),
        (Some(one), None) | (None, Some(one)) => {
            tr_args("app.moving.the_conversation_and_one_come_along", &[("one", &one)])
        }
        (Some(files), Some(commits)) => {
            tr_args("app.moving.the_conversation_files_and_commits_come", &[("files", &files), ("commits", &commits)])
        }
    }
}

/// What stops where the session is as it leaves, in a sentence: nothing when nothing does.
pub(crate) fn what_stops(look: &MoveLook) -> Option<SharedString> {
    let [first, rest @ ..] = look.stops.as_slice() else { return None };
    Some(match (rest.len(), first.port) {
        (0, Some(port)) => tr_args("app.moving.the_dev_server_on_port_stops", &[("port", &port)]),
        (0, None) => tr_args("app.moving.name_stops", &[("name", &first.name)]),
        (rest, _) => tr_args("app.moving.name_and_count_more_stop", &[("name", &first.name), ("count", &rest)]),
    })
}

#[cfg(test)]
mod tests {
    use icebow_proto::MoveStop;

    use super::*;

    fn standing() -> Standing {
        Standing {
            online: true,
            takes: true,
            reached: true,
            has_copy: false,
            repos: Repos::Has("tidepool".into()),
            agent: ("Claude Code".into(), true),
            any_agent: true,
        }
    }

    #[test]
    fn a_computer_says_what_it_has_or_why_it_cannot_take_the_session() {
        let says = |standing: Standing| standing.says("RockyMac");
        assert_eq!(says(standing()), ("Has tidepool and Claude Code".into(), true));
        let without = ("Claude Code".into(), false);
        let fetches = Standing { repos: Repos::Fetches("tidepool".into()), agent: without, ..standing() };
        assert_eq!(says(fetches), ("Will fetch tidepool \u{b7} no Claude Code".into(), true));
        assert_eq!(says(Standing { has_copy: true, ..standing() }), ("Still has its copy".into(), true));
        assert_eq!(says(Standing { repos: Repos::Needless, ..standing() }), ("Has Claude Code".into(), true));
        for (cannot, why) in [
            (Standing { online: false, ..standing() }, "Offline"),
            (Standing { takes: false, ..standing() }, "Needs a newer Icebow"),
            (Standing { reached: false, ..standing() }, "Not paired with RockyMac"),
            (Standing { repos: Repos::Lacks("tidepool".into()), ..standing() }, "No copy of tidepool"),
            (Standing { any_agent: false, ..standing() }, "No agent to go on with"),
        ] {
            assert_eq!(says(cannot), (why.into(), false));
        }
    }

    fn target(name: &str, can: bool, has_copy: bool, same_agent: bool) -> MoveTarget {
        MoveTarget {
            id: HostId(name.into()),
            name: name.to_owned().into(),
            online: can,
            says: SharedString::default(),
            can,
            agents: vec![("agy".into(), "agy".into()), ("claude-agent-acp".into(), "Claude Code".into())],
            has_copy,
            same_agent,
        }
    }

    #[test]
    fn where_it_was_before_is_picked_first_then_where_its_agent_is() {
        let picked = |targets: &[MoveTarget]| best(targets).map(|target| target.id.0.clone());
        let (attic, rocky) = (target("attic", true, false, false), target("rocky", true, false, true));
        assert_eq!(picked(&[attic.clone(), rocky.clone()]).as_deref(), Some("rocky"));
        assert_eq!(picked(&[target("bwg", true, true, false), rocky.clone()]).as_deref(), Some("bwg"));
        assert_eq!(picked(&[target("bwg", false, true, true), attic.clone()]).as_deref(), Some("attic"));
        assert_eq!(picked(&[target("bwg", false, false, true)]), None);
        assert_eq!(attic.agent("claude-agent-acp"), Some("claude-agent-acp"));
        assert_eq!(attic.agent("codex-acp"), Some("agy"));
    }

    #[test]
    fn what_comes_along_and_what_stops_are_told_in_a_sentence_each() {
        let look = |files, commits| MoveLook { files, commits, ..MoveLook::default() };
        assert_eq!(comes_along(&look(0, 0)), "The conversation comes along.");
        assert_eq!(comes_along(&look(1, 0)), "The conversation and 1 changed file come along.");
        assert_eq!(comes_along(&look(4, 2)), "The conversation, 4 changed files and 2 commits come along.");
        let stop = |name: &str, port| MoveStop { name: name.into(), port };
        let stops = |stops| what_stops(&MoveLook { stops, ..MoveLook::default() });
        assert_eq!(stops(Vec::new()), None);
        assert_eq!(stops(vec![stop("npm run dev", Some(5173))]).unwrap(), "The dev server on port 5173 stops.");
        assert_eq!(stops(vec![stop("Watch the tests", None)]).unwrap(), "\u{201c}Watch the tests\u{201d} stops.");
        let several = vec![stop("npm run dev", Some(5173)), stop("Watch the tests", None)];
        assert_eq!(stops(several).unwrap(), "\u{201c}npm run dev\u{201d} and 1 more stop.");
    }

    #[test]
    fn what_was_sent_is_told_in_the_unit_of_the_whole() {
        assert_eq!(sent_of(3_500_000, 8_400_000), ("3.5".into(), "8.4 MB".into()));
        assert_eq!(sent_of(900, 41_200), ("1".into(), "41 KB".into()));
        assert_eq!(sent_of(9, 8), ("0".into(), "0 KB".into()));
    }
}
