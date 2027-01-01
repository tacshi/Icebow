//! A session moving between paired computers.

mod teams;
mod trouble;

use std::{
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
    time::Duration,
};

use icebow_client::{By, Client, Update};
use icebow_proto::{
    Base, Branching, Call, GitAct, HostId, MoveAct, MoveInAct, MoveLook, MoveStage, Saying, SessionId, SessionState,
    SessionSummary,
};
use icebowd::{Config, KnownAgent, Program, Running};

use crate::common::{Person, connected, device, eventually, git, home, scripted_agent, until};

/// A computer with Icebow, whose only agent is the scripted one under a name of its own.
struct Computer {
    name: String,
    home: PathBuf,
    host: Option<Running>,
    device: Client,
    updates: Receiver<Update>,
}

/// Starts the host at `home`. Its agent is called by the first word of `agent`, and started with the rest.
fn start(home: &Path, agent: &str) -> Running {
    let mut words = agent.split(' ').map(str::to_owned);
    let name = words.next().unwrap();
    let known = KnownAgent {
        id: format!("{}-acp", name.to_lowercase()),
        name,
        command: scripted_agent().into_iter().chain(words).collect(),
        found: true,
        listed: None,
    };
    icebowd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::from_millis(5),
        agent: None,
        agents: vec![known],
        editors: Vec::new(),
        tool: Some(Program::At(env!("CARGO_BIN_EXE_icebowd").into())),
        link: true,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap()
}

impl Computer {
    fn new(name: &str, agent: &str) -> Self {
        let home = home(&format!("move-{name}"));
        let host = Some(start(&home, agent));
        let (device, updates) = device(&home);
        connected(&updates);
        assert!(device.does(Call::Set { key: "name".into(), value: name.into() }));
        Self { name: name.into(), home, host, device, updates }
    }

    fn id(&self) -> HostId {
        icebow_link::own_host(&self.home).expect("a host that links has an id")
    }

    fn known(&self, session: &SessionId) -> Option<SessionSummary> {
        let (_device, updates) = device(&self.home);
        let all = until(&updates, |update| match update {
            Update::Sessions(sessions) => Some(sessions.clone()),
            _ => None,
        });
        all.into_iter().find(|known| known.id == *session)
    }

    #[track_caller]
    fn when(&self, session: &SessionId, done: impl Fn(&SessionSummary) -> bool) -> SessionSummary {
        eventually(|| self.known(session).filter(|known| done(known)))
    }

    #[track_caller]
    fn moved(&self, session: &SessionId, stage: MoveStage) -> SessionSummary {
        self.when(session, |known| {
            let moving = known.moving.as_ref();
            assert!(
                stage == MoveStage::Stayed || moving.is_none_or(|moved| moved.stage != MoveStage::Stayed),
                "it stayed: {:?}",
                moving.and_then(|moved| moved.why.clone())
            );
            moving.is_some_and(|moved| moved.stage == stage)
        })
    }

    fn asks(&self, session: &SessionId, act: MoveAct) -> Result<serde_json::Value, String> {
        icebow_client::ask_once(&self.home, Call::Move { session: session.clone(), act })
    }

    fn moves(&self, session: &SessionId, to: &Self, now: bool) -> Result<serde_json::Value, String> {
        self.asks(session, MoveAct::Begin { to: to.id(), agent: None, now, left_out: false })
    }

    /// Whether the agent of `session` would still know it where it moves to.
    fn remembers(&self, session: &SessionId) -> bool {
        let look = self.asks(session, MoveAct::Look).unwrap();
        serde_json::from_value::<MoveLook>(look).unwrap().remembers
    }

    /// Adds the repository in `folder` and begins a session with `text` in a worktree of it.
    fn begins(&self, folder: &Path, text: &str) -> SessionId {
        self.begins_with(None, folder, text)
    }

    fn begins_with(&self, agent: Option<&str>, folder: &Path, text: &str) -> SessionId {
        self.adds(folder);
        let project = until(&self.updates, |update| match update {
            Update::Projects(projects) => projects.first().cloned(),
            _ => None,
        });
        assert!(self.device.ask(Call::Send(Saying {
            text: text.into(),
            agent: agent.map(str::to_owned),
            projects: vec![project.id],
            branching: Some(Branching::New { from: Base::Current }),
            ..Saying::default()
        })));
        until(&self.updates, |update| match update {
            Update::Started(session) => Some(session.clone()),
            _ => None,
        })
    }

    fn adds(&self, folder: &Path) {
        assert!(self.device.add_project(folder.to_str().unwrap()));
    }

    fn worktree(&self, session: &SessionId) -> PathBuf {
        self.home.join("worktrees").join(&session.0).join("tides")
    }

    /// All that was said and done in `session`, once `wanted` is in it.
    #[track_caller]
    fn told(&self, session: &SessionId, wanted: &str) -> Vec<(By, String)> {
        self.told_when(session, |text| text.contains(wanted))
    }

    #[track_caller]
    fn told_when(&self, session: &SessionId, wanted: impl Fn(&str) -> bool) -> Vec<(By, String)> {
        let (reader, updates) = device(&self.home);
        connected(&updates);
        assert!(reader.watch(session));
        until(&updates, |update| match update {
            Update::Steps { session: of, steps } if of == session && steps.iter().any(|step| wanted(&step.text)) => {
                Some(steps.iter().map(|step| (step.by, step.text.clone())).collect())
            }
            _ => None,
        })
    }
}

/// Has two computers of the same person know each other.
fn pair(one: &Computer, other: &Computer) {
    assert!(other.device.does(Call::Invite {}));
    let ticket = until(&other.updates, |update| match update {
        Update::Invited(offered) => Some(offered.long.to_text()),
        _ => None,
    });
    icebow_client::join(&one.home, &ticket, &one.name, true).expect("the two are paired");
    eventually(|| {
        let known =
            icebow_link::others(&other.home).iter().any(|folder| icebow_link::host_of(folder) == Some(one.id()));
        known.then_some(())
    });
}

/// The repository `tides` on `computer`.
fn tides(computer: &Computer) -> PathBuf {
    let folder = computer.home.join("code/tides");
    std::fs::create_dir_all(&folder).unwrap();
    git(&folder, &["init", "--quiet"]);
    std::fs::write(folder.join("tides.csv"), "day,high\nmon,04:12\ntue,05:03\n").unwrap();
    std::fs::write(folder.join(".gitignore"), ".env.local\n").unwrap();
    git(&folder, &["add", "--all"]);
    git(&folder, &["commit", "--quiet", "-m", "first"]);
    folder.canonicalize().unwrap()
}

/// Clones the repository in `folder` to `copy` on `computer`, with `more` options.
#[track_caller]
fn clone(folder: &Path, computer: &Computer, copy: &Path, more: &[&str]) {
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    let from = folder.to_str().unwrap();
    // A canonical path on Windows starts with `\\?\`, and git takes that for the name of a computer.
    let from = from.strip_prefix(r"\\?\").unwrap_or(from);
    git(&computer.home, &[&["clone", "--quiet", "--no-local"], more, &[from, copy.to_str().unwrap()]].concat());
}

/// A copy on `computer` of the repository in `folder`, with no remote.
fn copied(folder: &Path, computer: &Computer) -> PathBuf {
    let copy = computer.home.join("work/tides");
    clone(folder, computer, &copy, &[]);
    git(&copy, &["remote", "remove", "origin"]);
    copy.canonicalize().unwrap()
}

/// Two computers of the same person that know each other, each with a copy of the repository `tides`.
fn two(agents: (&str, &str)) -> (Computer, Computer, PathBuf, PathBuf) {
    let (mac, pc) = (Computer::new("RockyMac", agents.0), Computer::new("ROCKYPC", agents.1));
    pair(&mac, &pc);
    let there = tides(&mac);
    let here = copied(&there, &pc);
    (mac, pc, there, here)
}

#[test]
fn a_session_moves_with_its_work_goes_on_there_and_moves_back() {
    let (mac, pc, there, here) = two(("Quill", "Quill"));
    pc.adds(&here);
    let session = mac.begins(&there, "Please note it");
    mac.when(&session, |known| known.state == SessionState::Done);
    let tree = mac.worktree(&session);
    git(&tree, &["add", "tides.csv"]);
    git(&tree, &["commit", "--quiet", "-m", "tuesday is later"]);
    std::fs::write(tree.join(".env.local"), "PORT=5173\n").unwrap();
    let plan = |computer: &Computer| computer.home.join("handed").join(&session.0).join("plan.md");
    std::fs::create_dir_all(plan(&mac).parent().unwrap()).unwrap();
    std::fs::write(plan(&mac), "First the ebb.\n").unwrap();

    let look: MoveLook = serde_json::from_value(mac.asks(&session, MoveAct::Look).unwrap()).unwrap();
    assert_eq!((look.files, look.commits, look.refused), (1, 1, None));
    assert_eq!((look.left_out, look.reaches), (vec![".env.local".to_owned()], vec![pc.id()]));

    let begin = MoveAct::Begin { to: pc.id(), agent: None, now: false, left_out: true };
    mac.asks(&session, begin).unwrap();
    let left = mac.moved(&session, MoveStage::Left);
    assert_eq!(left.moving.unwrap().computer, "ROCKYPC");
    let came = pc.moved(&session, MoveStage::Came);
    assert_eq!((came.title.as_str(), came.turns, came.agent.as_str()), ("Please note it", 1, "Quill"));
    assert_eq!(came.moving.unwrap().computer, "RockyMac");
    assert_eq!(came.worktree_branch.as_ref(), Some(&session.0));

    let moved = pc.worktree(&session);
    assert_eq!(git(&moved, &["log", "-1", "--format=%s"]), "tuesday is later");
    assert_eq!(git(&moved, &["status", "--porcelain"]), "?? notes.txt");
    assert_eq!(std::fs::read_to_string(moved.join(".env.local")).unwrap(), "PORT=5173\n");
    assert_eq!(git(&here, &["status", "--porcelain"]), "", "the person's own folder is as it was");
    assert!(tree.join("notes.txt").is_file(), "and so is the one it left");

    // The copy left behind does not go on.
    let said = Saying { session: Some(session.clone()), text: "Still there?".into(), ..Saying::default() };
    let refused = icebow_client::ask_once(&mac.home, Call::Send(said)).unwrap_err();
    assert_eq!(refused, "This session moved to ROCKYPC. Go on with it there.");
    assert!(mac.moves(&session, &pc, false).unwrap_err().contains("moved to ROCKYPC"));

    assert!(pc.device.send("echo prompt: and now?", &[], Some(&session), None));
    let told = pc.told(&session, "User request:\necho prompt: and now?");
    let answer = &told.iter().rfind(|(_, text)| text.contains("User request:")).unwrap().1;
    assert!(answer.contains("[Icebow] This session moved from RockyMac"), "{answer}");
    assert!(answer.contains(&format!("tides is now in {}", moved.display())), "{answer}");
    assert!(told.iter().any(|(_, text)| text == "Moved here from RockyMac"), "{told:?}");
    pc.when(&session, |known| known.state == SessionState::Done && known.turns == 2);

    std::fs::write(moved.join("there.txt"), "done on the other one\n").unwrap();
    assert_eq!(std::fs::read_to_string(plan(&pc)).unwrap(), "First the ebb.\n");
    std::fs::write(plan(&pc), "First the flood.\n").unwrap();
    pc.moves(&session, &mac, false).unwrap();
    pc.moved(&session, MoveStage::Left);
    let back = mac.moved(&session, MoveStage::Came);
    assert_eq!(back.turns, 2);
    // Git writes line endings as it is set to on the computer, as `\r\n` on many with Windows.
    let came_back = std::fs::read_to_string(tree.join("there.txt")).unwrap();
    assert_eq!(came_back.replace("\r\n", "\n"), "done on the other one\n");
    assert_eq!(std::fs::read_to_string(plan(&mac)).unwrap(), "First the flood.\n");
    let told = mac.told(&session, "Moved here from ROCKYPC");
    let asked = told.iter().filter(|(by, _)| *by == By::Person).map(|(_, text)| text.as_str());
    assert_eq!(asked.collect::<Vec<_>>(), ["echo prompt: and now?"], "each message is there once: {told:?}");
}

#[test]
fn a_session_stays_where_it_went_whatever_is_asked_again_and_its_copy_goes_in_time() {
    let (mut mac, pc, there, here) = two(("Quill", "Quill"));
    pc.adds(&here);
    let session = mac.begins(&there, "Please note it");
    mac.when(&session, |known| known.state == SessionState::Done);
    let database = |home: &Path| rusqlite::Connection::open(home.join("state.sqlite")).unwrap();

    // One from before sessions kept their agent is known there by the agent's id all the same.
    let unpinned = "UPDATE sessions SET agent_choice = ?1";
    assert_eq!(database(&mac.home).execute(unpinned, [icebow_proto::AGENT_AUTO]).unwrap(), 1);
    let look: MoveLook = serde_json::from_value(mac.asks(&session, MoveAct::Look).unwrap()).unwrap();
    assert_eq!(look.agent, "quill-acp");
    mac.moves(&session, &pc, false).unwrap();
    mac.moved(&session, MoveStage::Left);
    let parcel: String =
        database(&pc.home).query_row("SELECT parcel FROM session_moves", [], |row| row.get(0)).unwrap();
    assert!(!pc.home.join("attached").join(&parcel).exists(), "what was unpacked is not kept twice");

    // An answer that was lost has the same asked again, however late.
    let home = icebow_link::other(&mac.home, &pc.id());
    let link = icebow_client::Host::Linked { home, code: None, name: "RockyMac".into() };
    let asks = |act: MoveInAct| icebow_client::ask(&link, Call::MoveIn { session: session.clone(), act });
    assert!(pc.device.send("echo prompt: and now?", &[], Some(&session), None));
    pc.when(&session, |known| known.state == SessionState::Done && known.turns == 2);
    asks(MoveInAct::GoOn { parcel: parcel.clone() }).unwrap();
    let refused = asks(MoveInAct::Drop { parcel }).unwrap_err();
    assert_eq!(refused, "It went on at ROCKYPC already.");
    let refused = asks(MoveInAct::GoOn { parcel: "0123456789abcdef".into() }).unwrap_err();
    assert_eq!(refused, "It was not set up on ROCKYPC.");
    assert_eq!(pc.known(&session).unwrap().turns, 2);
    assert!(pc.worktree(&session).join("notes.txt").is_file());

    // Nothing goes on in the copy.
    let commit = GitAct::Commit { message: "late".into(), push: false };
    for call in
        [Call::GitAct { session: session.clone(), at: 0, act: commit }, Call::Resume { session: session.clone() }]
    {
        let refused = icebow_client::ask_once(&mac.home, call).unwrap_err();
        assert_eq!(refused, "This session moved to ROCKYPC. Go on with it there.");
    }

    // Once it was kept for long enough it is cleared, and nothing of it is left.
    drop(mac.host.take());
    let long_ago = "UPDATE session_moves SET told = json_set(told, '$.at_ms', 1)";
    assert_eq!(database(&mac.home).execute(long_ago, []).unwrap(), 1);
    mac.host = Some(start(&mac.home, "Quill"));
    eventually(|| mac.known(&session).is_none().then_some(()));
    assert!(!mac.worktree(&session).exists());
    assert_eq!(git(&there, &["branch", "--list", &session.0]), "");
    assert_eq!(git(&there, &["for-each-ref", "refs/icebow/turns"]), "");
}

#[test]
fn files_given_to_another_computer_are_kept_there_whole() {
    let (mac, pc, _there, _here) = two(("Quill", "Quill"));
    let link = icebow_client::Host::Linked {
        home: icebow_link::other(&mac.home, &pc.id()),
        code: None,
        name: "RockyMac".into(),
    };
    let tides: Vec<u8> = (0..5_000_003_u32).map(|n| (n % 251) as u8).collect();
    let (chart, empty) = (mac.home.join("tides.bin"), mac.home.join("empty.txt"));
    std::fs::write(&chart, &tides).unwrap();
    std::fs::write(&empty, "").unwrap();
    let kept = icebow_client::attach(&link, &[chart.clone(), empty]).unwrap();
    assert!(kept.iter().all(|path| Path::new(path).starts_with(pc.home.join("attached"))), "{kept:?}");
    assert!(std::fs::read(&kept[0]).unwrap() == tides, "every byte of it came");
    assert_eq!(std::fs::read(&kept[1]).unwrap(), b"");

    // Stopped halfway, nothing of it stays there.
    let all = || std::fs::read_dir(pc.home.join("attached")).unwrap().count();
    let before = all();
    let stopped = icebow_client::attach_heard(&link, &chart, &|_, sent| sent == 0).unwrap_err();
    assert!(stopped.starts_with("tides.bin was not sent to the end."), "{stopped}");
    eventually(|| (all() == before).then_some(()));
}

#[test]
fn a_move_waits_for_the_turn_or_stops_it_to_go_on_with_it_there() {
    let (mac, pc, there, here) = two(("Quill", "Quill"));
    pc.adds(&here);
    let session = mac.begins(&there, "Work slowly");
    mac.when(&session, |known| known.state == SessionState::Running);
    mac.moves(&session, &pc, false).unwrap();
    mac.moved(&session, MoveStage::Waits);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(mac.known(&session).unwrap().state, SessionState::Running, "its turn goes on");
    mac.asks(&session, MoveAct::Cancel).unwrap();
    mac.when(&session, |known| known.moving.is_none() && known.state == SessionState::Running);
    assert!(pc.known(&session).is_none());

    // What was said to the turn that is stopped, and not answered, is not lost on the way.
    mac.told(&session, "Run sleep 600");
    assert!(mac.device.send("echo prompt: and the neap tides? You can answer later", &[], Some(&session), None));
    mac.told(&session, "and the neap tides?");
    mac.moves(&session, &pc, false).unwrap();
    mac.moved(&session, MoveStage::Waits);
    mac.moves(&session, &pc, true).unwrap();
    mac.moved(&session, MoveStage::Left);
    let there = pc.when(&session, |known| known.turns == 2);
    assert_eq!(there.moving.unwrap().stage, MoveStage::Came);
    let told = pc.told(&session, "Moved here from RockyMac");
    assert!(told.iter().any(|(_, text)| text == "Moved here from RockyMac"), "{told:?}");
    let told = pc.told(&session, "may not have been answered yet");
    let asked = "(oldest first):\n\necho prompt: and the neap tides? You can answer later\n\nAddress these";
    assert!(told.iter().any(|(_, text)| text.contains(asked)), "{told:?}");
}

#[test]
fn what_was_left_to_tell_of_an_earlier_move_is_not_told_once_it_goes_on_elsewhere() {
    let (mac, pc, there, here) = two(("Quill", "Quill"));
    pc.adds(&here);
    let session = mac.begins(&there, "Please note it");
    mac.when(&session, |known| known.state == SessionState::Done);
    mac.moves(&session, &pc, false).unwrap();
    mac.moved(&session, MoveStage::Left);
    let database = |home: &Path| rusqlite::Connection::open(home.join("state.sqlite")).unwrap();
    let untold = |computer: &Computer| -> Vec<String> {
        let database = database(&computer.home);
        let mut kept = database.prepare("SELECT text FROM session_untold WHERE text != ''").unwrap();
        kept.query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
    };
    let earlier = eventually(|| untold(&pc).pop());
    assert!(earlier.contains("moved from RockyMac") && earlier.contains("to ROCKYPC"), "{earlier}");

    // It leaves in a turn that its agent was to be told of that with, and was not.
    assert!(pc.device.send("Work slowly", &[], Some(&session), None));
    pc.told(&session, "Run sleep 600");
    let left = "INSERT OR REPLACE INTO session_untold (session_id, text) SELECT id, ?1 FROM sessions";
    assert_eq!(database(&pc.home).execute(left, [&earlier]).unwrap(), 1);
    pc.moves(&session, &mac, true).unwrap();
    pc.moved(&session, MoveStage::Left);
    mac.when(&session, |known| known.turns == 3);
    assert_eq!(untold(&mac), Vec::<String>::new(), "it is on RockyMac now, and was told that as it went on");
}

#[test]
fn a_session_that_cannot_go_on_there_stays_as_it_was() {
    let (mac, mut pc, there, here) = two(("Quill", "Ink"));
    let session = mac.begins(&there, "Please note it");
    mac.when(&session, |known| known.state == SessionState::Done);
    let refused = mac.moves(&session, &pc, false).unwrap_err();
    assert!(refused.contains("no agent called quill-acp"), "{refused}");
    let with_ink = || MoveAct::Begin { to: pc.id(), agent: Some("ink-acp".into()), now: false, left_out: false };
    let refused = mac.asks(&session, with_ink()).unwrap_err();
    assert_eq!(refused, "ROCKYPC has no copy of tides, and there is no remote to get one from.");
    assert!(mac.known(&session).unwrap().moving.is_none(), "nothing began");

    // What came cannot be taken in there: where its ref goes, a file is in the way.
    pc.adds(&here);
    std::fs::write(here.join(".git/refs/icebow"), "in the way").unwrap();
    mac.asks(&session, with_ink()).unwrap();
    let why = mac.moved(&session, MoveStage::Stayed).moving.unwrap().why.unwrap();
    assert!(why.starts_with("Could not take in what came") && why.contains("git said"), "{why}");
    assert!(pc.known(&session).is_none());
    std::fs::remove_file(here.join(".git/refs/icebow")).unwrap();

    // One that was stopped while its folder was being made waits for the person, not for the folder.
    let database = rusqlite::Connection::open(mac.home.join("state.sqlite")).unwrap();
    let pending = "INSERT INTO session_pending_prepare (session_id, repos_json, branching_json, prompt_json)
                       SELECT id, '[]', ?1, '{}' FROM sessions";
    let here_itself = serde_json::to_string(&Branching::Here).unwrap();
    assert_eq!(database.execute(pending, [here_itself]).unwrap(), 1);
    let refused = mac.asks(&session, with_ink()).unwrap_err();
    assert_eq!(refused, "The folder it works in was never made. Try that again first, then move it.");
    database.execute("DELETE FROM session_pending_prepare", []).unwrap();

    // The other computer goes away before the turn that is waited for ends.
    assert!(mac.device.send("Work slowly", &[], Some(&session), None));
    mac.when(&session, |known| known.state == SessionState::Running);
    eventually(|| mac.asks(&session, with_ink()).ok());
    mac.moved(&session, MoveStage::Waits);
    drop(pc.host.take());
    assert!(mac.device.stop(&session));
    let stayed = mac.moved(&session, MoveStage::Stayed);
    assert!(stayed.moving.unwrap().why.unwrap().contains("ROCKYPC did not answer"));
    assert!(mac.device.send("echo prompt: still here", &[], Some(&session), None));
    mac.when(&session, |known| known.state == SessionState::Done);
    mac.asks(&session, MoveAct::Cancel).unwrap();
    mac.when(&session, |known| known.moving.is_none());
}

#[test]
fn an_agent_whose_memory_can_be_taken_along_still_knows_what_was_said() {
    let (mac, pc, there, here) = two(("Quill", "Quill"));
    pc.adds(&here);
    let command = [scripted_agent(), vec!["--claude-acp".to_owned()]].concat();
    for computer in [&mac, &pc] {
        let env = serde_json::json!({ "CLAUDE_CONFIG_DIR": computer.home.join("claude") });
        let profile = serde_json::json!({ "command": command, "env": env });
        let profiles = serde_json::json!({ "profiles": { "claude-here": profile, "claude-too": profile } });
        std::fs::write(computer.home.join("profiles.json"), profiles.to_string()).unwrap();
    }
    let session = mac.begins_with(Some("claude-here"), &there, "Note the ebb at 04:12");
    mac.when(&session, |known| known.state == SessionState::Done);
    assert!(mac.remembers(&session));
    mac.moves(&session, &pc, false).unwrap();
    mac.moved(&session, MoveStage::Left);
    assert!(pc.device.send("What do you remember?", &[], Some(&session), None));
    let told = pc.told(&session, "Remembered:");
    let knows = |(_, text): &(By, String)| text.contains("a session picked up again") && text.contains("ebb at 04:12");
    assert!(told.iter().any(knows), "{told:?}");
    assert!(!told.iter().any(|(_, text)| text.contains("What came before, oldest first")), "no recap: {told:?}");

    // Another profile starts from a recap, as the panel says, though it is Claude Code all the same.
    let act = MoveAct::Begin { to: mac.id(), agent: Some("claude-too".into()), now: false, left_out: false };
    pc.when(&session, |known| known.state == SessionState::Done);
    pc.asks(&session, act).unwrap();
    pc.moved(&session, MoveStage::Left);
    assert!(mac.device.send("echo prompt: and now?", &[], Some(&session), None));
    let told = mac.told(&session, "User request:\necho prompt: and now?");
    assert!(told.iter().any(|(_, text)| text.contains("What came before, oldest first")), "{told:?}");

    // An agent clears what is old by itself, and then a recap is all there is to go on from.
    assert!(pc.remembers(&session));
    std::fs::remove_dir_all(pc.home.join("claude")).unwrap();
    assert!(!pc.remembers(&session));
}

/// Two computers like [`two`], and a session with Antigravity on the first that was told of the ebb.
fn with_antigravity() -> (Computer, Computer, SessionId) {
    let (mac, pc, there, here) = two(("Quill", "Quill"));
    pc.adds(&here);
    for computer in [&mac, &pc] {
        // Antigravity is known by the name of its program.
        let agy = computer.home.join(format!("agy{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(&scripted_agent()[0], &agy).unwrap();
        let command = serde_json::json!([agy, "--antigravity", "--gemini-dir", computer.home.join("gemini")]);
        let profiles = serde_json::json!({ "profiles": { "agy-here": { "command": command } } });
        std::fs::write(computer.home.join("profiles.json"), profiles.to_string()).unwrap();
    }
    let session = mac.begins_with(Some("agy-here"), &there, "Note the ebb at 04:12");
    mac.when(&session, |known| known.state == SessionState::Done);
    assert!(mac.remembers(&session));
    (mac, pc, session)
}

/// Asks Antigravity on `computer` for what it remembers: `all` of this, without being told it again.
#[track_caller]
fn knows(computer: &Computer, session: &SessionId, asked: &str, all: &[&str]) {
    assert!(computer.device.send(asked, &[], Some(session), None));
    let answers = |text: &str| text.contains("Remembered:") && text.contains(asked);
    let told = computer.told_when(session, answers);
    let whole = |(_, text): &(By, String)| answers(text) && all.iter().all(|said| text.contains(said));
    assert!(told.iter().any(whole), "{told:?}");
    assert!(!told.iter().any(|(_, text)| text.contains("What came before, oldest first")), "no recap: {told:?}");
    computer.when(session, |known| known.state == SessionState::Done);
}

#[test]
fn antigravity_still_knows_what_was_said_and_has_what_it_kept_there_and_back() {
    let (mac, pc, session) = with_antigravity();
    let kept = |computer: &Computer| computer.home.join("gemini").join("antigravity-cli");
    let conversation = std::fs::read_dir(kept(&mac).join("conversations")).unwrap().flatten().next().unwrap();
    let known_by = conversation.path().file_stem().unwrap().to_owned();
    let brain = |computer: &Computer| kept(computer).join("brain").join(&known_by);
    let output = Path::new(".system_generated").join("steps").join("1").join("output.txt");
    std::fs::create_dir_all(brain(&mac).join(&output).parent().unwrap()).unwrap();
    std::fs::write(brain(&mac).join(&output), "04:12").unwrap();
    let huge = brain(&mac).join("huge.log");
    std::fs::File::create(&huge).unwrap().set_len(129 * 1024 * 1024).unwrap();

    mac.moves(&session, &pc, false).unwrap();
    mac.moved(&session, MoveStage::Left);
    assert_eq!(std::fs::read_to_string(brain(&pc).join(&output)).unwrap(), "04:12");
    assert!(!brain(&pc).join("huge.log").exists());
    assert!(pc.remembers(&session));
    knows(&pc, &session, "What do you remember?", &["ebb at 04:12", "a file its agent kept, too large to bring"]);

    // What was said and kept there is here again, beside what could not go along.
    std::fs::write(brain(&pc).join(&output), "05:03").unwrap();
    pc.moves(&session, &mac, false).unwrap();
    pc.moved(&session, MoveStage::Left);
    assert_eq!(std::fs::read_to_string(brain(&mac).join(&output)).unwrap(), "05:03");
    assert!(huge.is_file(), "it is nowhere else");
    knows(&mac, &session, "What do you remember now?", &["ebb at 04:12", "What do you remember?"]);
}

#[test]
fn antigravity_goes_on_with_a_turn_that_was_stopped_and_from_a_recap_once_its_memory_is_gone() {
    let (mac, pc, session) = with_antigravity();
    assert!(mac.device.send("Work slowly on the flood", &[], Some(&session), None));
    mac.told(&session, "Run sleep 600");
    mac.moves(&session, &pc, true).unwrap();
    mac.moved(&session, MoveStage::Left);
    let told = pc.told(&session, "a session picked up again");
    assert!(told.iter().any(|(_, text)| text == "Moved here from RockyMac"), "{told:?}");
    pc.when(&session, |known| known.state == SessionState::Done);
    knows(&pc, &session, "What do you remember?", &["ebb at 04:12", "slowly on the flood"]);

    pc.moves(&session, &mac, false).unwrap();
    pc.moved(&session, MoveStage::Left);
    std::fs::remove_dir_all(mac.home.join("gemini")).unwrap();
    assert!(!mac.remembers(&session));
    assert!(mac.device.send("echo prompt: and now?", &[], Some(&session), None));
    let told = mac.told(&session, "User request:\necho prompt: and now?");
    let recap = |(_, text): &(By, String)| {
        text.contains("What came before, oldest first") && text.contains("Note the ebb at 04:12")
    };
    assert!(told.iter().any(recap), "{told:?}");
}

#[test]
fn another_agent_goes_on_from_a_recap_and_what_waited_to_be_said_comes_along() {
    let (mac, pc, there, here) = two(("Quill --no-steering", "Ink"));
    pc.adds(&here);
    let session = mac.begins(&there, "Work slowly on the ebb tables");
    // It works, and its folder is made: one stopped before that has nothing to take along.
    mac.told(&session, "Run sleep 600");
    let act = MoveAct::Begin { to: pc.id(), agent: Some("ink-acp".into()), now: false, left_out: false };
    mac.asks(&session, act).unwrap();
    mac.moved(&session, MoveStage::Waits);
    let notes = mac.home.join("high water.txt");
    std::fs::write(&notes, "High water at 04:12.\n").unwrap();
    assert!(mac.device.send_with("echo prompt: read this", Some(&session), &[notes.to_str().unwrap()], &[]));
    mac.when(&session, |known| known.held.len() == 1);
    assert!(mac.device.stop(&session));
    mac.moved(&session, MoveStage::Left);
    let told = pc.told(&session, "User request:\necho prompt: read this");
    assert!(told.iter().any(|(_, text)| text.contains("Work slowly on the ebb tables")), "a recap: {told:?}");
    let attached = std::fs::read_dir(pc.home.join("attached")).unwrap().flatten();
    let came: Vec<_> =
        attached.filter_map(|at| std::fs::read_to_string(at.path().join("high water.txt")).ok()).collect();
    assert_eq!(came, ["High water at 04:12.\n"]);
    let known = pc.when(&session, |known| known.state == SessionState::Done);
    assert_eq!((known.agent.as_str(), known.held.len(), known.turns), ("Ink", 0, 2));
}
