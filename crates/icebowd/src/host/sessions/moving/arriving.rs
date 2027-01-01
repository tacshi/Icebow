//! A session arriving on this computer from another.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{Event, HostId, Item, MoveInAct, MoveMet, MoveStage, MovedRepo, SessionId, SessionMove};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    aside,
    list::{ATTACHED, KEPT, List, PARCEL, Sent},
};
use crate::{
    agent::memory::{Memory, Remembered},
    attached,
    files::{
        self, Repath, Worktree,
        carry::{self, parcel},
    },
    host::{
        sessions::{Sessions, recover::now_ms},
        shared::Change,
    },
    store::{GoesOnWith, MemberGoesOn, PackedSession, Placed},
};

/// The file that says a session is set up, and how it goes on.
const READY: &str = "ready.json";

/// A session that is set up here and has not begun yet.
#[derive(Debug, Serialize, Deserialize)]
struct Ready {
    /// The parcel it came in, which tells one arrival from another.
    parcel: String,
    session: PackedSession,
    placed: Vec<Placed>,
    agent: GoesOnWith,
    remembered: Option<Remembered>,
    came: SessionMove,
    goes_on: bool,
    /// What the agent is told of the move.
    told: String,
    /// Where the places are here that its agent remembers, which only goes where the agent looks for
    /// it once the session is here: until then it would be taken for a session of its own.
    places: Repath,
    /// Whether its worktrees were made for it, rather than there from before.
    fresh: bool,
}

/// A session that is being set up here.
struct Arrival<'a> {
    session: &'a SessionId,
    from: &'a HostId,
    parcel: &'a str,
    /// Where the parcel is unpacked.
    into: PathBuf,
    /// Whether there is no copy of it here from before.
    fresh: bool,
}

/// How a system is called.
fn system_name(system: &str) -> &str {
    match system {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    }
}

/// What the agent is told of a move, which it would otherwise find out by surprise.
fn told_of_move(list: &List, here: &str, placed: &[Placed]) -> String {
    let (there, from) = (&list.computer, system_name(&list.system));
    let system = system_name(std::env::consts::OS);
    let mut told = format!("[Icebow] This session moved from {there} ({from}) to {here} ({system}) and goes on here.");
    for place in placed {
        told.push_str(&format!(" {} is now in {}, on branch {}.", place.name, place.path.display(), place.branch));
    }
    if !placed.is_empty() {
        told.push_str(
            " Its commits and the changes that were not committed came along. What git leaves out, such as builds and \
             installed packages, did not.",
        );
    }
    if !list.stopped.is_empty() {
        told.push_str(&format!(" Stopped as it left: {}.", list.stopped.join(", ")));
    }
    if !list.left_behind.is_empty() {
        told.push_str(&format!(" Still on {there} only: {}.", list.left_behind.join(", ")));
    }
    told
}

impl Sessions {
    /// Does what the computer `from` asks of a session that leaves it, to come here or as a member of a
    /// team led from here.
    pub(in crate::host) async fn move_in(
        self: &Arc<Self>,
        session: &SessionId,
        act: MoveInAct,
        from: HostId,
    ) -> Result<Value> {
        if !attached::valid_session(session) {
            bail!("That is not a session.")
        }
        if let MoveInAct::Meet { repos, fetch, agent, memory, team } = act {
            self.may_come(session)?;
            self.may_join(session, team.as_ref(), &from)?;
            let mut met = self.meet_session(session, repos, fetch, &agent, memory.as_deref()).await?;
            met.keeps_team = team.is_some();
            return Ok(serde_json::to_value(met)?);
        }
        if let MoveInAct::TeamFollows { root, to, computer, agent_id, agent_name, gone } = act {
            let goes_on = MemberGoesOn {
                member: session,
                from: Some(&from),
                to: &to,
                computer: &computer,
                agent_id: &agent_id,
                agent_name: &agent_name,
            };
            return self.has_team_follow(&root, &goes_on, gone);
        }
        let _turn = self.moves.arriving.turn(session).await;
        let goes_on = match &act {
            MoveInAct::GoOn { parcel } => Some(parcel.clone()),
            _ => None,
        };
        let (host, session) = (Arc::clone(self), session.clone());
        let of = session.clone();
        let done = tokio::task::spawn_blocking(move || match act {
            MoveInAct::Meet { .. } | MoveInAct::TeamFollows { .. } => Ok(()),
            MoveInAct::TakeIn { parcel } => {
                host.may_come(&session)?;
                let taken = host.take_in(&session, &from, &parcel);
                host.drop_parcel(&parcel);
                if taken.is_err() {
                    let _ = std::fs::remove_dir_all(aside(host.shared.home(), "in", &session));
                }
                taken
            }
            MoveInAct::GoOn { parcel } => host.go_on_from(&session, &from, &parcel),
            MoveInAct::Drop { parcel } => {
                host.drop_parcel(&parcel);
                host.drop_arrival(&session, &from, &parcel)
            }
        });
        let done = done.await.unwrap_or_else(|why| Err(why.into()));
        if let Err(why) = done {
            // The computer it came from goes on with it itself when told that it cannot go on here, so
            // that is never said of one that is here.
            if goes_on.is_none() || self.store().came_in(&of)? != goes_on {
                // A call is refused with the outermost words alone, and the cause is what helps.
                bail!("{why:#}")
            }
            crate::host_log!("{} is here, and did not go on as it should: {why:#}", of.0);
        }
        Ok(Value::Null)
    }

    /// Refuses a session that is here already, other than as the copy one leaves.
    fn may_come(&self, session: &SessionId) -> Result<()> {
        let Some(known) = self.store().summary(session)? else { return Ok(()) };
        if known.moving.as_ref().is_some_and(SessionMove::is_copy) {
            return Ok(());
        }
        bail!("It is on {} already.", self.own_name())
    }

    async fn meet_session(
        self: &Arc<Self>,
        session: &SessionId,
        repos: Vec<MovedRepo>,
        fetch: bool,
        agent: &str,
        memory: Option<&str>,
    ) -> Result<MoveMet> {
        let choice = self.setup.pin(Some(agent))?;
        let Some((name, _)) = self.setup.taking_by(&choice) else {
            bail!("{agent} would not start on {}.", self.own_name())
        };
        let mut have = Vec::new();
        for repo in repos {
            let (host, of, session) = (Arc::clone(self), repo.clone(), session.clone());
            let known = move || {
                let found = host.copy_of(&of)?;
                Ok::<_, anyhow::Error>(found.map(|at| carry::known_commits(&at, &session.0, of.branch.as_deref())))
            };
            let mut found = tokio::task::spawn_blocking(known.clone()).await??;
            if found.is_none() {
                let Some(remote) = repo.remote.as_ref() else {
                    bail!("{} has no copy of {}, and there is no remote to get one from.", self.own_name(), repo.name)
                };
                if fetch {
                    self.fetch_repository(remote).await?;
                    found = tokio::task::spawn_blocking(known).await??;
                }
            }
            have.push(found);
        }
        let own = self.setup.memory_by(&choice);
        let remembers = memory.is_some() && memory == own.as_ref().map(Memory::kind);
        Ok(MoveMet { have, agent: name, remembers, ..MoveMet::default() })
    }

    /// Where this computer has the repository `repo`: the person's own copy rather than one Icebow
    /// keeps.
    fn copy_of(&self, repo: &MovedRepo) -> Result<Option<PathBuf>> {
        let mut projects = self.store().projects()?;
        projects.retain(|project| project.repository && files::is_repository(Path::new(&project.path)));
        projects.sort_by_key(|project| (project.managed, project.name != repo.name));
        if let Some(key) = repo.remote.as_ref().map(files::managed::canonical_key) {
            let same = |project: &&icebow_proto::Project| project.canonical_repo_key().as_deref() == Some(&key);
            if let Some(project) = projects.iter().find(same) {
                return Ok(Some(PathBuf::from(&project.path)));
            }
        }
        let Some(root) = &repo.root else { return Ok(None) };
        let paths = projects.into_iter().map(|project| PathBuf::from(project.path));
        Ok(paths.into_iter().find(|path| files::first_commit(path).as_ref() == Some(root)))
    }

    async fn fetch_repository(&self, remote: &icebow_proto::ForgeRemote) -> Result<()> {
        let (home, program) = (self.shared.home(), self.program());
        let cloned =
            files::managed::ensure_cloned(home, remote, &self.managed_locks, program.as_deref(), None, None, |_| {});
        let at = cloned
            .await
            .map_err(|why| anyhow::anyhow!("{} could not get {}: {}", self.own_name(), remote.repo, why.message()))?;
        let branch = files::managed_default_branch(&at);
        let (_, event) = self.store().add_managed_project(&files::repo_display_name(remote), &at, remote, branch)?;
        if let Some(event) = event {
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    /// Sets up the session that came in `parcel`, all but beginning it.
    fn take_in(&self, session: &SessionId, from: &HostId, parcel: &str) -> Result<()> {
        let home = self.shared.home();
        let came = attached::kept_file(home, parcel, PARCEL).context("Nothing came to set up.")?;
        let fresh = self.store().summary(session)?.is_none();
        let arrival = Arrival { session, from, parcel, into: aside(home, "in", session), fresh };
        let into = &arrival.into;
        let _ = std::fs::remove_dir_all(into);
        std::fs::create_dir_all(into).with_context(|| format!("could not make {}", into.display()))?;
        let list: List = parcel::open(&came, into)?;
        self.may_join(session, list.team.as_ref(), from)?;
        let choice = self.setup.pin(Some(&list.agent))?;
        let (name, _) = self.setup.taking_by(&choice).context("Its agent would not start here.")?;

        let mut made: Vec<(Worktree, String)> = Vec::new();
        let setting_up = self.set_up(&arrival, list, (name, choice), &mut made);
        if setting_up.is_err() && fresh {
            for (worktree, head) in &made {
                worktree.discard(Some(head));
            }
        }
        setting_up
    }

    /// Sets up what was unpacked, with each worktree in `made` as soon as it is there.
    fn set_up(
        &self,
        arrival: &Arrival<'_>,
        mut list: List,
        (name, choice): (String, String),
        made: &mut Vec<(Worktree, String)>,
    ) -> Result<()> {
        let &Arrival { session, from, parcel, ref into, fresh } = arrival;
        let home = self.shared.home();
        let mut places = Repath::default().folder(&list.home, &home.to_string_lossy());
        let mut placed = Vec::new();
        for sent in std::mem::take(&mut list.places) {
            let (worktree, place) = self.set_up_place(session, into, &sent, &mut list.left_behind)?;
            places = places.folder(&sent.path, &worktree.at.to_string_lossy());
            if sent.origin != sent.path {
                places = places.folder(&sent.origin, &worktree.origin.to_string_lossy());
            }
            made.push((worktree, sent.carried.head.clone()));
            placed.push(place);
        }
        let computer = self.name_of(from).unwrap_or_else(|| list.computer.clone());
        let told = told_of_move(&list, &self.own_name(), &placed);
        let mut packed = list.session;
        packed.place_here(&places, list.remembered.is_none().then_some(name.as_str()));
        self.point_at_others(&mut packed, from, &computer)?;
        packed.join_team(list.team.as_ref(), icebow_link::own_host(home).as_ref(), &computer)?;
        let came = SessionMove {
            stage: MoveStage::Came,
            host: from.clone(),
            computer,
            agent: name.clone(),
            sent: 0,
            total: 0,
            why: None,
            at_ms: now_ms(),
        };
        let remembered = list.remembered;
        let agent = GoesOnWith { name, choice, session: remembered.as_ref().map(|kept| kept.session.clone()) };
        let ready = Ready {
            parcel: parcel.to_owned(),
            session: packed,
            placed,
            agent,
            remembered,
            came,
            goes_on: list.goes_on,
            told,
            places,
            fresh,
        };
        std::fs::write(into.join(READY), serde_json::to_vec(&ready)?).context("could not keep what came")
    }

    /// Makes the worktree of a repository that came, as the session had it.
    fn set_up_place(
        &self,
        session: &SessionId,
        into: &Path,
        sent: &Sent,
        left_behind: &mut Vec<String>,
    ) -> Result<(Worktree, Placed)> {
        let home = self.shared.home();
        let origin = self
            .copy_of(&sent.repo)?
            .with_context(|| format!("{} has no copy of {} any more.", self.own_name(), sent.repo.name))?;
        let path = origin.to_string_lossy().into_owned();
        let projects = self.store().projects()?;
        let name = projects.into_iter().find(|project| project.path == path).map(|project| project.name);
        let name = name.with_context(|| format!("{path} is no longer a project here."))?;
        carry::take_in(&origin, &session.0, &into.join(sent.bundle()))?;

        let branch = sent.carried.branch.clone().unwrap_or_default();
        let mut worktree = Worktree { branch, made: sent.made, ..Worktree::of(home, &session.0, &name, origin) };
        let left = self.left_as(session).places.into_iter().find(|place| place.path == worktree.at);
        let kept_aside = {
            let _guard = self.worktrees.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            worktree.make_carried(into, &session.0, &sent.carried, left.as_ref().map(|left| &left.carried))?
        };
        if let Some(kept) = kept_aside {
            crate::host_log!("what changed in {} since it left is kept at {kept}", worktree.at.display());
        }
        for path in &sent.brought {
            if let Err(why) = worktree.bring(&into.join(sent.left_out()), path) {
                crate::host_log!("{path} did not come along: {why:#}");
                left_behind.push(path.clone());
            }
        }
        let place = Placed {
            position: sent.position,
            name,
            path: worktree.at.clone(),
            origin: worktree.origin.clone(),
            branch: worktree.branch.clone(),
            made: worktree.made,
        };
        Ok((worktree, place))
    }

    /// Has what names a session on the computer it was said on name that computer, now that this is
    /// another.
    fn point_at_others(&self, packed: &mut PackedSession, from: &HostId, computer: &str) -> Result<()> {
        let own = icebow_link::own_host(self.shared.home());
        let own_name = self.own_name();
        packed.change_items(|item| match item {
            Item::Role { host, computer: on, .. } => {
                (*host, *on) = match host.take() {
                    None => (Some(from.clone()), Some(computer.to_owned())),
                    Some(there) if Some(&there) == own.as_ref() => (None, None),
                    Some(there) => (Some(there), on.take()),
                };
                true
            }
            Item::Spawned { here, computer: on, .. } => {
                if *here {
                    (*here, *on) = (false, computer.to_owned());
                } else if *on == own_name {
                    *here = true;
                }
                true
            }
            _ => false,
        })
    }

    /// What is set up of `session` from the `parcel` that the computer `from` sent, and in which folder.
    fn ready(&self, session: &SessionId, from: &HostId, parcel: &str) -> Option<(Ready, PathBuf)> {
        let into = aside(self.shared.home(), "in", session);
        let ready: Ready = serde_json::from_slice(&std::fs::read(into.join(READY)).ok()?).ok()?;
        (ready.parcel == parcel && ready.came.host == *from).then_some((ready, into))
    }

    /// Goes on with the session that was set up from `parcel`: the computer `from` has let go of it.
    /// Asked again, it has nothing more to do, whatever became of the session here since.
    fn go_on_from(self: &Arc<Self>, session: &SessionId, from: &HostId, parcel: &str) -> Result<()> {
        let is_here = self.store().came_in(session)?.as_deref() == Some(parcel);
        let Some((ready, into)) = self.ready(session, from, parcel) else {
            return if is_here { Ok(()) } else { bail!("It was not set up on {}.", self.own_name()) };
        };
        let put = if is_here { None } else { Some(self.put_in(session, &ready, &into)?) };
        self.goes_on_here(session, &ready, &into, put);
        Ok(())
    }

    /// Goes on with a session that is here from now on, and nowhere else, whatever fails of this: `put`
    /// tells of it, when that is news.
    fn goes_on_here(self: &Arc<Self>, session: &SessionId, ready: &Ready, into: &Path, put: Option<Event>) {
        let home = self.shared.home();
        for kept in KEPT {
            parcel::settle(into, kept, &home.join(kept).join(&session.0));
        }
        parcel::settle(into, ATTACHED, &attached::folder(home));
        if let Some(put) = put {
            if let Event::Session { session: known, .. } = &put {
                self.join_team_here(known);
            }
            self.tell(Change::Shell(put));
        }
        let _ = std::fs::remove_dir_all(into);
        for link in self.store().summary(session).ok().flatten().map(|known| known.links).unwrap_or_default() {
            self.ci.watch_linked(session, &link);
        }
        let moment = format!("Moved here from {}", ready.came.computer);
        if ready.goes_on {
            // What it was to be told of an earlier move is not so any more.
            if let Err(why) = self.store().set_untold(session, "") {
                crate::host_log!("{} may be told of an earlier move: {why:#}", session.0);
            }
            self.go_on_by_itself(session, &moment, Some(&ready.told));
        } else if let Err(why) = self.rests_here(session, moment, &ready.told) {
            crate::host_log!("{} did not go on with what waited: {why:#}", session.0);
            self.moment(session, &format!("Could not go on by itself: {why:#}"));
        }
    }

    /// Has a session that is not to go on by itself say that it moved, as `moment` does, have its agent
    /// `told` of that with its next words, and begin with what waited to be sent, if anything did.
    fn rests_here(self: &Arc<Self>, session: &SessionId, moment: String, told: &str) -> Result<()> {
        self.record_any(session, Item::Step { text: moment, moment: true, detail: None })?;
        self.store().set_untold(session, told)?;
        self.release(session).map(drop)
    }

    /// Has the session, and with it what its agent remembers, be one of this computer's.
    fn put_in(&self, session: &SessionId, ready: &Ready, into: &Path) -> Result<Event> {
        let Ready { session: packed, placed, agent, came, parcel, .. } = ready;
        let put = || self.store().put_in_session(session, packed, placed, agent, came, parcel);
        let Some(remembered) = &ready.remembered else { return put() };
        // Its agent finds its memory by the folder it is started in.
        let works_in = ready.placed.first().map(|place| place.path.clone());
        let works_in = works_in.unwrap_or_else(|| self.shared.home().join("general"));
        std::fs::create_dir_all(&works_in).with_context(|| format!("could not make {}", works_in.display()))?;
        let memory = self.setup.memory_by(&ready.agent.choice).context("Its agent would not start here.")?;
        let done = memory.unpack(remembered, &works_in, into, &ready.places);
        let done = done.and_then(|()| put());
        if done.is_err() && ready.fresh {
            memory.forget(remembered, &works_in);
        }
        done
    }

    /// Clears what was sent as `parcel`: it is unpacked by now, or not wanted any more.
    fn drop_parcel(&self, parcel: &str) {
        if let Some(sent) = attached::kept_file(self.shared.home(), parcel, PARCEL) {
            let _ = sent.parent().map(std::fs::remove_dir_all);
        }
    }

    /// Clears what was set up from `parcel` for a session that does not come after all.
    fn drop_arrival(&self, session: &SessionId, from: &HostId, parcel: &str) -> Result<()> {
        if self.store().came_in(session)?.as_deref() == Some(parcel) {
            bail!("It went on at {} already.", self.own_name())
        }
        let Some((ready, into)) = self.ready(session, from, parcel) else { return Ok(()) };
        for place in ready.placed.into_iter().filter(|_| ready.fresh) {
            let Placed { origin, path: at, branch, made, .. } = place;
            let worktree = Worktree { origin, at, branch, made };
            let head = files::git_output(&worktree.at, &["rev-parse", "HEAD"]);
            worktree.discard(head.as_deref());
            files::prune_turn_refs(&worktree.origin, &session.0);
        }
        let _ = std::fs::remove_dir_all(into);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_is_told_where_it_is_now_and_what_did_not_come() {
        let list = List {
            computer: "RockyMac".into(),
            system: "macos".into(),
            stopped: vec!["npm run dev".into()],
            left_behind: vec![".env.local".into()],
            ..List::default()
        };
        let place = Placed {
            position: 0,
            name: "tides".into(),
            path: "/w/tides".into(),
            origin: "/code/tides".into(),
            branch: "w1".into(),
            made: true,
        };
        let told = told_of_move(&list, "ROCKYPC", &[place]);
        assert!(told.starts_with("[Icebow] This session moved from RockyMac (macOS) to ROCKYPC ("), "{told}");
        assert!(told.contains(" tides is now in /w/tides, on branch w1."), "{told}");
        assert!(told.contains("Stopped as it left: npm run dev."), "{told}");
        assert!(told.ends_with("Still on RockyMac only: .env.local."), "{told}");
        let bare = told_of_move(&List { stopped: vec![], left_behind: vec![], ..list }, "ROCKYPC", &[]);
        assert!(bare.ends_with("goes on here."), "{bare}");
    }
}
