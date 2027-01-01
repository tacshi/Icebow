//! A session leaving this computer for another.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use icebow_client::Delivered;
use icebow_proto::{
    AGENT_AUTO, AGENT_CUSTOM, Call, HandedFile, HostId, Item, MoveInAct, MoveLook, MoveMet, MoveStage, MoveStop,
    MovedRepo, SessionId, SessionMove, SessionSummary, is_stopped_to_go_on, session_error::ensure_sentence,
    stopped_to_go_on,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    aside,
    copies::{LeftAs, LeftPlace},
    list::{ATTACHED, KEPT, List, PARCEL, Sent},
};
use crate::{
    agent::{self, memory::Memory},
    attached,
    files::{
        self,
        carry::{self, parcel::Parcel},
    },
    host::{
        sessions::{Sessions, recover::now_ms},
        shared::{Change, Going, Stands},
    },
    store::MemberGoesOn,
};

/// How often a turn that is waited for is looked at.
const LOOKS: Duration = Duration::from_millis(250);
/// How often it is told how much was sent.
const TELLS: Duration = Duration::from_millis(250);
/// How long the other computer has to say whether the session can go on there.
const MEETS: Duration = Duration::from_secs(45);
/// How long it has to get the repositories it has no copy of.
const FETCHES: Duration = Duration::from_secs(20 * 60);
/// How long it has to set the session up.
const SETS_UP: Duration = Duration::from_secs(15 * 60);
/// How long until it is asked again to go on with the session, at first and at most.
const ASKS_AGAIN: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(60));

/// What was asked of a move. It is kept with the move, which goes on after a restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Asked {
    to: HostId,
    computer: String,
    /// The agent to go on with, as the other computer finds it, and the name it gave that.
    agent: String,
    named: String,
    now: bool,
    left_out: bool,
    /// Its turn was stopped for this, and goes on wherever the session ends up.
    #[serde(default)]
    stopped: bool,
    /// What the other computer has the session's parcel by, once some of it was sent.
    #[serde(default)]
    parcel: Option<String>,
}

impl Asked {
    fn at(&self, stage: MoveStage) -> SessionMove {
        SessionMove {
            stage,
            host: self.to.clone(),
            computer: self.computer.clone(),
            agent: self.named.clone(),
            sent: 0,
            total: 0,
            why: None,
            at_ms: now_ms(),
        }
    }
}

/// The sessions that are seen off from here.
#[derive(Default)]
pub(super) struct Leaving(Mutex<HashMap<SessionId, Arc<Going<Asked>>>>);

impl Leaving {
    fn all(&self) -> MutexGuard<'_, HashMap<SessionId, Arc<Going<Asked>>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A repository a session works in, as it is before it leaves.
#[derive(Debug, Clone)]
struct Place {
    position: u32,
    path: PathBuf,
    origin: PathBuf,
    made: bool,
    repo: MovedRepo,
}

/// A parcel ready to be sent.
struct Packed {
    file: PathBuf,
    bytes: u64,
    left: LeftAs,
}

/// Keeps the files that wait to be said with a message where they go along from, and names those that
/// cannot: a folder outside of `places`, or a file that is gone.
fn files_to_say(home: &Path, packed: &mut crate::store::PackedSession, places: &[&Path]) -> Result<Vec<String>> {
    let mut stay = Vec::new();
    packed.change_held(|said| {
        for files in [&mut said.files, &mut said.host_files] {
            files.retain_mut(|file| {
                let path = Path::new(file.as_str());
                if path.starts_with(attached::folder(home)) || places.iter().any(|place| path.starts_with(place)) {
                    return true;
                }
                let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
                let taken =
                    attached::taken(home, std::slice::from_ref(file), true).ok().and_then(|mut taken| taken.pop());
                match taken.filter(|kept| kept.is_file()) {
                    Some(kept) => *file = kept.to_string_lossy().into_owned(),
                    None => {
                        stay.push(name);
                        return false;
                    }
                }
                true
            });
        }
    })?;
    Ok(stay)
}

impl Sessions {
    /// What would come along if `session` moved, and why it cannot, if so.
    pub(super) async fn look_at_move(self: &Arc<Self>, session: &SessionId) -> Result<MoveLook> {
        let known = self.store().summary(session)?.context("That session is no longer on this host.")?;
        let home = self.shared.home();
        let mut look = MoveLook {
            agent: self.agent_to_ask_for(session),
            remembers: self.memory_of(session).is_some(),
            refused: self.may_move(&known).err().map(|why| why.to_string()),
            stops: self.stops(&known),
            reaches: icebow_link::others(home).iter().filter_map(|folder| icebow_link::host_of(folder)).collect(),
            ..MoveLook::default()
        };
        let folders: Vec<PathBuf> = self.store().places(session)?.into_iter().map(|place| place.path).collect();
        tokio::task::spawn_blocking(move || {
            for along in folders.iter().map(|folder| carry::look(folder)) {
                look.files += along.files;
                look.commits += along.commits;
                look.left_out.extend(along.left_out);
            }
            look
        })
        .await
        .map_err(Into::into)
    }

    /// What runs for a session here and stops as it leaves.
    fn stops(&self, known: &SessionSummary) -> Vec<MoveStop> {
        let of_it = |shell: &icebow_proto::Shell| shell.session.as_ref() == Some(&known.id) && shell.ended.is_none();
        let served = self.terminals.list().into_iter().filter(of_it).filter_map(|shell| {
            let server = shell.dev_server.as_ref()?;
            Some(MoveStop { name: server.display_name(shell.command.as_deref()).to_owned(), port: server.port })
        });
        let tasks = known.tasks.iter().filter(|task| agent::live(task.state));
        served.chain(tasks.map(|task| MoveStop { name: task.name.clone(), port: None })).collect()
    }

    /// Refuses what cannot move, whichever computer it would go to.
    fn may_move(&self, known: &SessionSummary) -> Result<()> {
        if known.archived {
            bail!("This session is archived. Bring it back first.")
        }
        if known.role.is_some() {
            bail!("A session beside another stays where that one is.")
        }
        if known.team.as_ref().is_some_and(|team| team.is_root) {
            bail!(
                "This session leads a team, so it stays on {}, where the team\u{2019}s board is. Its teammates can move.",
                self.own_name()
            )
        }
        if known.moving.as_ref().is_some_and(SessionMove::is_copy) {
            return self.store().stays_here(&known.id);
        }
        // Stopped or failed on the way: what it would take along is the person's own folder.
        if !known.in_a_turn() && self.store().pending_prepare(&known.id)?.is_some() {
            bail!("The folder it works in was never made. Try that again first, then move it.")
        }
        for (name, path) in known.projects.iter().zip(&known.project_paths) {
            // A worktree cleared since is made again before it is packed.
            let path = Path::new(path);
            if path.is_dir() && !files::is_repository(path) {
                bail!("{name} is not a git repository, so there is no way yet to take it along.")
            }
        }
        Ok(())
    }

    pub(super) async fn begin_move(
        self: &Arc<Self>,
        session: &SessionId,
        to: HostId,
        agent: Option<String>,
        now: bool,
        left_out: bool,
    ) -> Result<()> {
        let known = self.store().summary(session)?.context("That session is no longer on this host.")?;
        self.may_move(&known)?;
        let there = icebow_link::other(self.shared.home(), &to);
        if !icebow_link::paired(&there) {
            bail!("This computer is not paired with that one. Pair them first.")
        }
        let computer = self.name_of(&to).unwrap_or_else(|| "the other computer".to_owned());
        let agent = agent.unwrap_or_else(|| self.agent_to_ask_for(session));
        let mut asked =
            Asked { to, computer, agent, named: String::new(), now, left_out, stopped: false, parcel: None };
        let places = self.places_to_send(session).await?;
        let met = self.meet(session, &asked, &places, false).await?;
        asked.named = met.agent;
        let going = self.moves.leaving.all().get(session).cloned();
        if let Some(going) = going {
            if !going.ask(asked.clone()) {
                bail!("This session is already moving to {}.", going.asked().computer)
            }
            self.keep_waiting_to_move(session, &asked)?;
            return Ok(());
        }
        self.follow_move(session, asked);
        Ok(())
    }

    pub(super) fn cancel_move(self: &Arc<Self>, session: &SessionId) -> Result<()> {
        let going = self.moves.leaving.all().get(session).cloned();
        if let Some(going) = going {
            if !going.becomes(Stands::Off) {
                bail!("It is already on {}.", going.asked().computer)
            }
            return Ok(());
        }
        // One that stayed, whose notice is put away.
        if self.store().move_of(session)?.is_some_and(|moved| moved.stage == MoveStage::Stayed) {
            let event = self.store().forget_move(session)?;
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    /// The agent of `session`, as another computer finds the same one.
    fn agent_to_ask_for(&self, session: &SessionId) -> String {
        let choice = self.setup.choice_for(session);
        if !matches!(choice.as_str(), AGENT_AUTO | AGENT_CUSTOM) {
            return choice;
        }
        // One started by a command of the person's own has a name alone.
        let by_name = || self.setup.taking_for(session).map(|(name, _)| name);
        self.setup.started_by(&choice).or_else(by_name).unwrap_or(choice)
    }

    /// The memory the agent of `session` still has of it, with the name it goes by there.
    fn memory_of(&self, session: &SessionId) -> Option<(Memory, String)> {
        let known_by = self.store().agent_session(session).ok().flatten()?;
        let memory = self.setup.memory_by(&self.setup.choice_for(session))?;
        memory.remembers(&known_by).then_some((memory, known_by))
    }

    async fn places_to_send(self: &Arc<Self>, session: &SessionId) -> Result<Vec<Place>> {
        let (host, session) = (Arc::clone(self), session.clone());
        tokio::task::spawn_blocking(move || {
            let (kept, worktrees) = {
                let store = host.store();
                (store.places(&session)?, store.worktrees(&session)?)
            };
            let place = |kept: crate::store::Kept| {
                let worktree = worktrees.iter().find(|worktree| worktree.at == kept.path);
                let origin = worktree.map_or_else(|| kept.path.clone(), |worktree| worktree.origin.clone());
                let branch = files::on_branch(&kept.path).or_else(|| Some(worktree?.branch.clone()));
                let repo = MovedRepo {
                    name: kept.name,
                    remote: host.forge.detect_remote(&origin),
                    root: files::first_commit(&origin),
                    branch,
                };
                let made = worktree.is_some_and(|worktree| worktree.made);
                Place { position: kept.position, path: kept.path, origin, made, repo }
            };
            Ok(kept.into_iter().map(place).collect())
        })
        .await?
    }

    /// Asks the computer `session` is to go to whether it can go on there, which gets the repositories
    /// it has no copy of first for `fetch`.
    async fn meet(&self, session: &SessionId, asked: &Asked, places: &[Place], fetch: bool) -> Result<MoveMet> {
        // What one agent remembers is not another's to go on from, even where both are Claude Code.
        let memory = self.memory_of(session).filter(|_| asked.agent == self.agent_to_ask_for(session));
        let team = self.team_to_keep(session)?;
        if let Some(team) = &team {
            self.ask_team_to_follow(session, team, &asked.to, &asked.computer).await?;
        }
        let has_team = team.is_some();
        let act = MoveInAct::Meet {
            repos: places.iter().map(|place| place.repo.clone()).collect(),
            fetch,
            agent: asked.agent.clone(),
            memory: memory.map(|(memory, _)| memory.kind().to_owned()),
            team,
        };
        let met = self.ask_there(session, asked, act, if fetch { FETCHES } else { MEETS }).await?;
        let met: MoveMet = serde_json::from_value(met).context("The other computer did not say how it can go on.")?;
        if met.have.len() != places.len() || (has_team && !met.keeps_team) {
            bail!("{} runs another version of Icebow. Update it, then try again.", asked.computer)
        }
        Ok(met)
    }

    async fn ask_there(&self, session: &SessionId, asked: &Asked, act: MoveInAct, within: Duration) -> Result<Value> {
        let call = Call::MoveIn { session: session.clone(), act };
        let answer = crate::vouch::ask_timeout(self.shared.home(), &asked.to, self.own_name(), call, within).await;
        answer.map_err(|why| anyhow!(why.to_string().replace("That computer", &asked.computer)))
    }

    /// Sees `session` off to where it is asked to go, in the background.
    fn follow_move(self: &Arc<Self>, session: &SessionId, asked: Asked) {
        let going = Arc::new(Going::new(asked));
        self.moves.leaving.all().insert(session.clone(), going.clone());
        let (host, session) = (Arc::clone(self), session.clone());
        tokio::spawn(async move {
            let mut asked = going.asked();
            let left = host.leave(&session, &going, &mut asked).await;
            let _ = std::fs::remove_dir_all(aside(host.shared.home(), "out", &session));
            host.moves.leaving.all().remove(&session);
            if let Err(why) = left {
                host.stays(&session, &asked, (!going.is_off()).then(|| format!("{why:#}"))).await;
            }
        });
    }

    fn keep_waiting_to_move(&self, session: &SessionId, asked: &Asked) -> Result<()> {
        self.tell_move(session, &asked.at(MoveStage::Waits))?;
        self.keep_asked(session, asked)
    }

    fn keep_asked(&self, session: &SessionId, asked: &Asked) -> Result<()> {
        self.store().keep_asked_move(session, &serde_json::to_string(asked)?)
    }

    /// Has `session` leave, with `asked` kept as it was asked for last and with what was done for it.
    async fn leave(self: &Arc<Self>, session: &SessionId, going: &Arc<Going<Asked>>, asked: &mut Asked) -> Result<()> {
        let (places, mut met) = self.set_out(session, going, asked).await?;
        if met.have.iter().any(Option::is_none) {
            met = going.unless_off(self.meet(session, asked, &places, true)).await?;
        }

        asked.stopped |= self.stop_to_move(session, asked)?;
        let mut moved = asked.at(MoveStage::Packing);
        self.tell_move(session, &moved)?;
        self.keep_asked(session, asked)?;
        // Its agent, which may still write, is gone before anything is packed.
        self.seats.next(session).hold(async {}).await;

        let packed = {
            let (host, session, asked) = (Arc::clone(self), session.clone(), asked.clone());
            tokio::task::spawn_blocking(move || host.pack(&session, &asked, &places, &met)).await??
        };
        (moved.stage, moved.total) = (MoveStage::Sending, packed.bytes);
        self.tell_move(session, &moved)?;
        let parcel = self.send_parcel(session, going, asked, &moved, packed.file).await?;

        (moved.stage, moved.sent) = (MoveStage::SettingUp, moved.total);
        self.tell_move(session, &moved)?;
        let take_in = MoveInAct::TakeIn { parcel: parcel.clone() };
        going.unless_off(self.ask_there(session, asked, take_in, SETS_UP)).await?;

        // It stands there. From here on it is no longer this computer's to go on with.
        if !going.becomes(Stands::Settled) {
            bail!("It was called off.")
        }
        self.store().keep_left_as(session, &serde_json::to_string(&packed.left)?)?;
        moved.stage = MoveStage::Starting;
        self.tell_move(session, &moved)?;
        self.have_it_go_on_there(session, asked, moved, parcel).await
    }

    /// Waits until `session` can leave, and has nothing new begin in it here from then on. `asked` is
    /// what was asked for last.
    async fn set_out(
        self: &Arc<Self>,
        session: &SessionId,
        going: &Going<Asked>,
        asked: &mut Asked,
    ) -> Result<(Vec<Place>, MoveMet)> {
        loop {
            *asked = going.asked();
            let known = self.store().summary(session)?.context("It is no longer on this computer.")?;
            if known.archived {
                going.becomes(Stands::Off);
                bail!("It was archived.");
            }
            // Folders that are still being made can be waited for only.
            let preparing = self.store().pending_prepare(session)?.is_some();
            if known.in_a_turn() && (preparing || !asked.now) {
                if known.moving.as_ref().is_none_or(|moved| moved.stage != MoveStage::Waits) {
                    self.keep_waiting_to_move(session, asked)?;
                }
                let look_again = async {
                    tokio::time::sleep(LOOKS).await;
                    Ok(())
                };
                going.unless_off(look_again).await?;
                continue;
            }
            // Both computers may have changed since it was asked for.
            self.may_move(&known)?;
            let places = going.unless_off(self.places_to_send(session)).await?;
            let met = going.unless_off(self.meet(session, asked, &places, false)).await?;
            // From here on it cannot be asked otherwise, so what it was asked last is what counts.
            if !going.becomes(Stands::Began) {
                bail!("It was called off.")
            }
            let fetches = met.have.iter().any(Option::is_none);
            let stage = if fetches { MoveStage::Fetching } else { MoveStage::Packing };
            let as_met = going.asked() == *asked;
            let begun = if as_met { self.store().set_out(session, &asked.at(stage), asked.now)? } else { None };
            let Some(event) = begun else {
                going.becomes(Stands::Waits);
                continue;
            };
            self.tell(Change::Shell(event));
            return Ok((places, met));
        }
    }

    /// Stops what `session` does here, and says whether a turn was stopped that goes on elsewhere.
    fn stop_to_move(self: &Arc<Self>, session: &SessionId, asked: &Asked) -> Result<bool> {
        let known = self.store().summary(session)?.context("It is no longer on this computer.")?;
        self.agent_leaves(session)?;
        if !known.in_a_turn() {
            return Ok(false);
        }
        let says = stopped_to_go_on(&asked.computer);
        if self.end_turn_for(session, &says, None)? {
            self.forget_recovery(session);
            return Ok(true);
        }
        // Between two tries there is no turn to end.
        let retried = self.store().retries_elsewhere(session, &says)?;
        let goes_on = retried.is_some();
        retried.into_iter().for_each(|retried| self.tell(Change::Shell(retried)));
        Ok(goes_on)
    }

    /// Packs all `session` takes along into one file, leaving out what the other computer has.
    fn pack(self: &Arc<Self>, session: &SessionId, asked: &Asked, places: &[Place], met: &MoveMet) -> Result<Packed> {
        let home = self.shared.home();
        let out = aside(home, "out", session);
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).with_context(|| format!("could not make {}", out.display()))?;
        {
            // One whose worktree was cleared goes on from its branch.
            let _guard = self.worktrees.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            for worktree in self.store().worktrees(session)? {
                worktree.make().map_err(|why| anyhow!("{why:#}"))?;
            }
        }
        let known = self.store().summary(session)?.context("It is no longer on this computer.")?;
        let mut packed = self.store().pack_session(session)?;
        let (mut parcel, mut sent, mut left) = (Parcel::default(), Vec::new(), LeftAs::default());
        left.held = known.held.iter().map(|held| held.id.clone()).collect();
        let mut left_behind = Vec::new();
        for (place, have) in places.iter().zip(&met.have) {
            let bundle = out.join(format!("{}.bundle", place.position));
            let snapshots = packed.snapshots(place.position);
            let have = have.as_deref().unwrap_or_default();
            let carry::Packed { carried, trees, left_out } =
                carry::pack(&out, &place.path, &session.0, &snapshots, have, &bundle)?;
            packed.name_snapshots(place.position, &trees);
            let (brought, stay) = if asked.left_out { (left_out, Vec::new()) } else { (Vec::new(), left_out) };
            left_behind.extend(stay);
            left.places.push(LeftPlace { path: place.path.clone(), carried: carried.clone() });
            let along = Sent {
                position: place.position,
                path: place.path.to_string_lossy().into_owned(),
                origin: place.origin.to_string_lossy().into_owned(),
                repo: place.repo.clone(),
                carried,
                made: place.made,
                brought,
            };
            parcel.needs(&along.bundle(), &bundle);
            for path in &along.brought {
                parcel.needs(&format!("{}/{path}", along.left_out()), &place.path.join(path));
            }
            sent.push(along);
        }
        packed.keep_turns_of(&places.iter().map(|place| place.position).collect());

        let mut too_large = Vec::new();
        for kept in KEPT {
            too_large.append(&mut parcel.takes(kept, &home.join(kept).join(&session.0)));
        }
        too_large.append(&mut self.pack_pictures(session, &mut packed, &mut parcel)?);
        let folders: Vec<&Path> = places.iter().map(|place| place.path.as_path()).collect();
        left_behind.append(&mut files_to_say(home, &mut packed, &folders)?);
        let said = serde_json::to_string(&packed)?;
        for id in attached::ids_in(&said) {
            let folder = attached::folder(home).join(id);
            too_large.append(&mut parcel.takes(&format!("{ATTACHED}/{id}"), &folder));
        }
        left_behind.append(&mut too_large);
        packed.owed = self.owes_report(&known);
        // After the person's own files, which come first where there is no room for all.
        let packed_memory = match self.memory_of(session).filter(|_| met.remembers) {
            Some((memory, known_by)) => memory.pack(&known_by, &out, &mut parcel)?,
            None => None,
        };
        let remembered = packed_memory.map(|(remembered, stay)| {
            match stay.len() {
                0 => {}
                1 => left_behind.push("a file its agent kept, too large to bring".to_owned()),
                stay => left_behind.push(format!("{stay} files its agent kept, too large to bring")),
            }
            remembered
        });

        let list = List {
            computer: self.own_name(),
            system: std::env::consts::OS.to_owned(),
            home: home.to_string_lossy().into_owned(),
            places: sent,
            session: packed,
            team: self.team_to_keep(session)?,
            agent: asked.agent.clone(),
            remembered,
            goes_on: asked.stopped || known.paused.is_some(),
            left_behind,
            stopped: self.stops(&known).into_iter().map(|stop| stop.name).collect(),
        };
        let file = out.join(PARCEL);
        let bytes = parcel.write(&file, &list)?;
        Ok(Packed { file, bytes, left })
    }

    /// Has the pictures that a session it was forked from keeps go along as the session's own, and names
    /// those too large for that.
    fn pack_pictures(
        &self,
        session: &SessionId,
        packed: &mut crate::store::PackedSession,
        parcel: &mut Parcel,
    ) -> Result<Vec<String>> {
        let home = self.shared.home();
        let mut too_large = Vec::new();
        let mut own = |file: &mut HandedFile| -> bool {
            let Some(owner) = file.at.strip_prefix("shown-").map(|id| SessionId(id.to_owned())) else { return false };
            if owner == *session || !attached::valid_session(&owner) {
                return false;
            }
            let from = home.join("shown").join(&owner.0).join(&file.name);
            file.name = format!("{}-{}", owner.0, file.name);
            file.at = "shown".to_owned();
            too_large.append(&mut parcel.takes(&format!("shown/{}", file.name), &from));
            true
        };
        packed.change_items(|item| match item {
            Item::Picture { file, .. } => own(file),
            Item::Message { text, .. } | Item::Note { text } => {
                let changed = icebow_proto::change_pictures(text, |address| {
                    let mut file = HandedFile::from_words(address)?;
                    own(&mut file).then(|| file.in_words())
                });
                let is_other = changed != *text;
                *text = changed;
                is_other
            }
            _ => false,
        })?;
        Ok(too_large)
    }

    /// Sends the parcel `file`, and gives what the other computer has it by. `asked` has that from the
    /// first of it on, for what was sent to be cleared there should the session stay.
    async fn send_parcel(
        self: &Arc<Self>,
        session: &SessionId,
        going: &Arc<Going<Asked>>,
        asked: &mut Asked,
        moved: &SessionMove,
        file: PathBuf,
    ) -> Result<String> {
        let there = icebow_client::Host::Linked {
            home: icebow_link::other(self.shared.home(), &moved.host),
            code: None,
            name: self.own_name(),
        };
        let (host, session, moved) = (Arc::clone(self), session.clone(), moved.clone());
        let (going, parcel, asks) = (Arc::clone(going), Arc::new(OnceLock::<String>::new()), asked.clone());
        let named = Arc::clone(&parcel);
        let sending = tokio::task::spawn_blocking(move || {
            let told = Mutex::new(Instant::now());
            icebow_client::attach_heard(&there, &file, &|id, sent| {
                if named.set(id.to_owned()).is_ok() {
                    let _ = host.keep_asked(&session, &Asked { parcel: Some(id.to_owned()), ..asks.clone() });
                }
                let mut told = told.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if told.elapsed() >= TELLS {
                    *told = Instant::now();
                    let _ = host.tell_move(&session, &SessionMove { sent, ..moved.clone() });
                }
                !going.is_off()
            })
        });
        let sent = sending.await?;
        asked.parcel = parcel.get().cloned();
        sent.map_err(|why| anyhow!(why.replace("That computer", &asked.computer)))?;
        asked.parcel.clone().context("Nothing was sent.")
    }

    /// Has the other computer go on with `session`, which it has all of, and leaves a copy here. It is
    /// asked until it answers: it may have begun already, so the session cannot go on here meanwhile.
    /// An error says that it refused. Once it took the session, whatever fails here has it stay there.
    async fn have_it_go_on_there(
        self: &Arc<Self>,
        session: &SessionId,
        asked: &Asked,
        moved: SessionMove,
        parcel: String,
    ) -> Result<()> {
        let call = Call::MoveIn { session: session.clone(), act: MoveInAct::GoOn { parcel } };
        let unreached = |why| {
            let _ = self.tell_move(session, &SessionMove { why: Some(why), ..moved.clone() });
        };
        self.answered(&moved.host, call, unreached).await.map_err(|why| anyhow!(why))?;

        self.have_its_team_follow(session, asked);
        self.watches.stop_all(session);
        self.terminals.forget(session);
        self.results.close_doors(session);
        self.ci.forget(session);
        let _ = self.store().release(session, None);
        let mut told = self.left_as(session).held;
        let left = SessionMove { stage: MoveStage::Left, at_ms: now_ms(), ..moved };
        let mut pause = ASKS_AGAIN.0;
        while let Err(why) = self.leave_copy(session, &left, &mut told).await {
            crate::host_log!("{} went on at {}, and is not let go of here yet: {why:#}", session.0, left.computer);
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(ASKS_AGAIN.1);
        }
        self.prune_empty_session_dirs(session);
        Ok(())
    }

    /// Has the team of `session` know where it goes on. A computer that is not reached is told later, also
    /// after a restart: what was asked is kept until then, and the copy here says that it waits.
    fn have_its_team_follow(self: &Arc<Self>, session: &SessionId, asked: &Asked) {
        let (weak, session, asked) = (Arc::downgrade(self), session.clone(), asked.clone());
        let Ok(kept) = serde_json::to_string(&asked) else { return };
        tokio::spawn(async move {
            let (mut pause, mut knows) = (ASKS_AGAIN.0, false);
            while let Some(host) = weak.upgrade() {
                let moved = host.store().move_of(&session).ok().flatten();
                let left = |moved: &SessionMove| matches!(moved.stage, MoveStage::Starting | MoveStage::Left);
                if !moved.is_some_and(|moved| left(&moved) && moved.host == asked.to) {
                    return;
                }
                let goes_on = MemberGoesOn {
                    member: &session,
                    from: None,
                    to: &asked.to,
                    computer: &asked.computer,
                    agent_id: &asked.agent,
                    agent_name: &asked.named,
                };
                let told = if knows { Ok(()) } else { host.tell_team_it_goes_on(goes_on).await };
                knows = told.is_ok();
                let why = told.err().map(|why| ensure_sentence(&format!("{why:#}")));
                if let Some(why) = &why {
                    crate::host_log!("the team of {} cannot follow it yet: {why}", session.0);
                }
                let waits = host.store().team_waits(&session, &kept, why.as_deref());
                if let Ok(Some(event)) = waits {
                    host.tell(Change::Shell(event));
                    if knows {
                        return;
                    }
                }
                drop(host);
                tokio::time::sleep(if knows { LOOKS } else { pause }).await;
                pause = (pause * 2).min(ASKS_AGAIN.1);
            }
        });
    }

    /// Leaves only a copy of `session` here. What was said as it was on its way follows it first, and
    /// is in `told` from then on.
    async fn leave_copy(&self, session: &SessionId, left: &SessionMove, told: &mut Vec<String>) -> Result<()> {
        loop {
            let Some(known) = self.store().summary(session)? else { return Ok(()) };
            let event = self.store().leave(session, left, told)?;
            if let Some(event) = event {
                self.tell(Change::Shell(event));
                return Ok(());
            }
            for held in known.held.into_iter().filter(|held| !told.contains(&held.id)).collect::<Vec<_>>() {
                self.say_there(session, &left.host, &held.id).await?;
                told.push(held.id);
            }
        }
    }

    /// Asks the computer `host` to do `call` until it answers, with `unreached` told each time it does
    /// not. An error is why it refused.
    async fn answered(&self, host: &HostId, call: Call, unreached: impl Fn(String)) -> Result<(), String> {
        let mut pause = ASKS_AGAIN.0;
        loop {
            match self.deliver_there(host, call.clone()).await {
                Ok(Delivered::Taken(_)) => return Ok(()),
                Ok(Delivered::Refused(why)) => return Err(why),
                Ok(Delivered::Unreached(why)) => unreached(why),
                Err(why) => unreached(format!("{why:#}")),
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(ASKS_AGAIN.1);
        }
    }

    async fn deliver_there(&self, host: &HostId, call: Call) -> Result<Delivered> {
        crate::vouch::deliver(self.shared.home(), host, self.own_name(), call).await
    }

    /// Says the message `held` of `session` on the computer it went to.
    async fn say_there(&self, session: &SessionId, host: &HostId, held: &str) -> Result<()> {
        let Some(sent) = self.store().held_message(session, held)? else { return Ok(()) };
        let Ok(Call::Send(mut said)) = serde_json::from_value::<Call>(sent["call"].clone()) else { return Ok(()) };
        said.once = Some(format!("{}-{held}", session.0));
        let files: Vec<PathBuf> = std::mem::take(&mut said.files)
            .into_iter()
            .chain(std::mem::take(&mut said.host_files))
            .map(PathBuf::from)
            .filter(|file| attached::can_put(file))
            .collect();
        if !files.is_empty() {
            let there = icebow_client::Host::Linked {
                home: icebow_link::other(self.shared.home(), host),
                code: None,
                name: self.own_name(),
            };
            let put = tokio::task::spawn_blocking(move || icebow_client::attach(&there, &files)).await?;
            said.files = put.map_err(|why| anyhow!(why))?;
        }
        if let Err(why) = self.answered(host, Call::Send(said), |_| {}).await {
            crate::host_log!("a message to {} did not follow it: {why}", session.0);
        }
        Ok(())
    }

    /// Goes on with `session` here after all: `why` is what kept it, none when the person called the
    /// move off.
    async fn stays(self: &Arc<Self>, session: &SessionId, asked: &Asked, why: Option<String>) {
        let told = match why {
            Some(why) => {
                crate::host_log!("{} did not move to {}: {why}", session.0, asked.computer);
                let why = Some(ensure_sentence(&why));
                self.tell_move(session, &SessionMove { why, ..asked.at(MoveStage::Stayed) })
            }
            None => self.store().forget_move(session).map(|event| self.tell(Change::Shell(event))),
        };
        if let Err(why) = told {
            crate::host_log!("{} could not say that it stayed: {why:#}", session.0);
        }
        if asked.stopped {
            self.go_on_by_itself(session, "Went on here", None);
        } else if let Err(why) = self.release(session) {
            crate::host_log!("{} did not go on where it stayed: {why:#}", session.0);
        }
        if let Some(parcel) = asked.parcel.clone() {
            let call = Call::MoveIn { session: session.clone(), act: MoveInAct::Drop { parcel } };
            let _ = self.deliver_there(&asked.to, call).await;
        }
    }

    /// Goes on with the moves a restart of this computer's Icebow came between.
    pub(super) fn go_on_with_moves(self: &Arc<Self>) {
        let moves = self.store().moves().unwrap_or_default();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        for (session, moved, asked) in moves {
            let asked = asked.and_then(|asked| serde_json::from_str::<Asked>(&asked).ok());
            match (moved.stage, asked) {
                (MoveStage::Waits, Some(asked)) => self.follow_move(&session, asked),
                (MoveStage::Starting, Some(asked)) => {
                    let host = Arc::clone(self);
                    runtime.spawn(async move {
                        let parcel = asked.parcel.clone().unwrap_or_default();
                        if let Err(why) = host.have_it_go_on_there(&session, &asked, moved, parcel).await {
                            host.stays(&session, &asked, Some(format!("{why:#}"))).await;
                        }
                    });
                }
                (MoveStage::Left, Some(asked)) => self.have_its_team_follow(&session, &asked),
                (MoveStage::Came | MoveStage::Stayed, _) => {
                    // The restart came right as its turn was to go on.
                    let known = self.store().summary(&session).ok().flatten();
                    if known.is_some_and(|known| is_stopped_to_go_on(&known.says)) {
                        self.does_not_go_on(&session, &format!("Icebow restarted on {}.", self.own_name()));
                    }
                    self.tell_what_is_owed(&session);
                }
                (_, asked) if moved.can_cancel() => {
                    let _ = std::fs::remove_dir_all(aside(self.shared.home(), "out", &session));
                    let host = Arc::clone(self);
                    runtime.spawn(async move {
                        let why = format!("Icebow restarted on {} before it was there.", host.own_name());
                        if let Some(asked) = asked {
                            host.stays(&session, &asked, Some(why)).await;
                        } else if let Ok(event) = host.store().forget_move(&session) {
                            host.tell(Change::Shell(event));
                        }
                    });
                }
                _ => {}
            }
        }
    }
}
