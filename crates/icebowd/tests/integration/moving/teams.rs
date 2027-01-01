//! A team whose members move between paired computers, while its lead and its board stay.

use std::time::Instant;

use icebow_proto::{Request, TeamMember, TeamMemberState, TeamSnapshot, TeamTaskStatus};
use serde_json::{Value, json};

use super::*;

/// What has the scripted agent use a tool of Icebow's.
pub(super) fn uses(tool: &str, given: Value) -> String {
    format!("use icebow.{tool} {given}")
}

impl Computer {
    pub(super) fn team(&self, lead: &SessionId) -> TeamSnapshot {
        let call = Call::TeamRead { session: lead.clone(), since_post: None };
        let answer = icebow_client::ask_once(&self.home, call).unwrap();
        serde_json::from_value(answer["team"].clone()).unwrap()
    }

    /// The member `session` of the team of `lead`, once `done` says so of it.
    #[track_caller]
    pub(super) fn member(
        &self,
        lead: &SessionId,
        session: &SessionId,
        done: impl Fn(&TeamMember) -> bool,
    ) -> TeamMember {
        eventually(|| self.team(lead).members.into_iter().find(|member| member.session == *session && done(member)))
    }

    /// Begins a session in a worktree of `folder` whose agent starts a teammate, which for `reports`
    /// tells it how each of its turns ended.
    pub(super) fn leads(&self, folder: &Path, reports: bool) -> (SessionId, SessionId) {
        let here = HostId(icebow_proto::THIS_COMPUTER.into());
        assert!(self.device.does(Call::Unasked { host: here, unasked: true }));
        let asks = json!({ "request": "Please note it", "folders": [folder], "worktree": "new", "report": reports });
        let lead = self.begins(folder, &uses("start_session", asks));
        let team = eventually(|| {
            let call = Call::TeamRead { session: lead.clone(), since_post: None };
            let answer = icebow_client::ask_once(&self.home, call).ok()?;
            let team = serde_json::from_value::<TeamSnapshot>(answer["team"].clone()).ok()?;
            (!team.members.is_empty()).then_some(team)
        });
        self.when(&lead, |known| known.state == SessionState::Done);
        (lead, team.members[0].session.clone())
    }

    /// Posts `words` on the board of the team of `lead`, as the person.
    fn posts(&self, lead: &SessionId, words: &str) {
        let post = Call::BoardPost { session: lead.clone(), body: words.into(), from_user: true, author_session: None };
        icebow_client::ask_once(&self.home, post).unwrap();
    }

    /// Has the agent of `session` do as `words` say, and waits until it says `all` of this at once.
    #[track_caller]
    pub(super) fn hears(&self, session: &SessionId, words: &str, all: &[&str]) {
        assert!(self.device.send(words, &[], Some(session), None));
        let heard = |(by, text): &(By, String)| *by != By::Person && all.iter().all(|said| text.contains(said));
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            let told = self.told(session, "");
            if told.iter().any(heard) {
                break;
            }
            assert!(Instant::now() < until, "{all:?} was not said on {}: {told:#?}", self.name);
            std::thread::sleep(Duration::from_millis(50));
        }
        self.when(session, |known| known.state == SessionState::Done);
    }

    #[track_caller]
    pub(super) fn asked(&self, session: &SessionId) -> Request {
        self.when(session, |known| known.request.is_some()).request.unwrap()
    }
}

/// Checks that the team of `lead` on `root` and its member on `at` reach each other: a mention on the
/// board wakes the member where it is, it posts from there, and a message to it is answered from there.
#[track_caller]
fn reach_each_other(root: &Computer, lead: &SessionId, at: &Computer, member: &SessionId, word: &str) {
    let turns = at.known(member).unwrap().turns;
    // Its agent may begin there from a recap, so it is asked for the same each time.
    let posted = || {
        let posts = root.team(lead).posts;
        posts.iter().filter(|post| post.author == member.0 && post.body == "The ebb is low.").count()
    };
    let before = posted();
    let post = uses("board", json!({ "action": "post", "message": "The ebb is low." }));
    root.posts(lead, &format!("@{}\n\n{post}", member.0));
    eventually(|| (posted() == before + 1).then_some(()));
    at.when(member, |known| known.turns == turns + 1 && known.state == SessionState::Done);

    let message = json!({ "session": member.0, "message": format!("Is it {word} at the flood, too?") });
    let answers = [&format!("It is done, on {}", at.name), &format!("Is it {word} at the flood, too?")];
    root.hears(lead, &uses("message_session", message), &answers.map(String::as_str));
    at.when(member, |known| known.turns == turns + 2 && known.state == SessionState::Done);
}

/// Checks that the member is listed once by its team, as one that is on `at`.
#[track_caller]
pub(super) fn is_on(root: &Computer, lead: &SessionId, at: &Computer, member: &SessionId) {
    let on = (root.name != at.name).then(|| at.id());
    let known = root.member(lead, member, |known| known.host == on && known.state == TeamMemberState::Waiting);
    assert_eq!(known.computer, if on.is_some() { at.name.as_str() } else { "" });
    assert_eq!(known.agent_name, "Quill");
    assert_eq!(root.team(lead).members.len(), 1);
    let team = at.known(member).unwrap().team.expect("it is in its team");
    assert_eq!((&team.root, team.is_root), (lead, false));
    assert_eq!(team.root_host, on.as_ref().map(|_| root.id()));
    assert_eq!(team.root_computer, on.map(|_| root.name.clone()));
    let asker = at.known(member).unwrap().from.expect("its lead asked it");
    assert_eq!((&asker.session, asker.team_host), (lead, team.root_host));
}

#[test]
fn a_teammate_goes_on_in_its_team_on_each_computer_it_moves_to() {
    let (mac, pc) = (Computer::new("RockyMac", "Quill"), Computer::new("ROCKYPC", "Quill"));
    let mini = Computer::new("Mini", "Quill");
    pair(&mac, &pc);
    pair(&mac, &mini);
    pair(&pc, &mini);
    let there = tides(&mac);
    for computer in [&pc, &mini] {
        computer.adds(&copied(&there, computer));
        let id = computer.id();
        assert!(mac.device.does(Call::Unasked { host: id, unasked: true }));
    }
    let (lead, member) = mac.leads(&there, false);
    is_on(&mac, &lead, &mac, &member);
    let task = json!({ "action": "task", "title": "Store the ebb", "owner": member.0 });
    mac.hears(&lead, &uses("board", task), &["Added task 1: Store the ebb"]);

    let refused = mac.moves(&lead, &pc, false).unwrap_err();
    assert_eq!(
        refused,
        "This session leads a team, so it stays on RockyMac, where the team\u{2019}s board is. Its teammates can move."
    );

    // To another computer, from there to a third one, home again, and out once more.
    for (from, to, word) in [(&mac, &pc, "low"), (&pc, &mini, "late"), (&mini, &mac, "early"), (&mac, &pc, "high")] {
        from.moves(&member, to, false).unwrap();
        from.moved(&member, MoveStage::Left);
        to.moved(&member, MoveStage::Came);
        is_on(&mac, &lead, to, &member);
        reach_each_other(&mac, &lead, to, &member, word);
        is_on(&mac, &lead, to, &member);
    }

    // Its task went along, and it ends it from where it is.
    let ends = uses("board", json!({ "action": "task", "task": 1, "status": "done" }));
    assert!(pc.device.send(&ends, &[], Some(&member), None));
    eventually(|| {
        let team = mac.team(&lead);
        let task = &team.tasks[0];
        assert_eq!(task.owner.as_ref(), Some(&member));
        (task.status == TeamTaskStatus::Done).then_some(())
    });
}

#[test]
fn a_teammate_moves_only_where_its_team_can_follow() {
    let (mac, pc) = (Computer::new("RockyMac", "Quill"), Computer::new("ROCKYPC", "Quill"));
    let mini = Computer::new("Mini", "Quill");
    pair(&mac, &pc);
    pair(&pc, &mini);
    assert!(mac.device.does(Call::Unasked { host: pc.id(), unasked: true }));
    let there = tides(&mac);
    for computer in [&pc, &mini] {
        computer.adds(&copied(&there, computer));
    }
    let (lead, member) = mac.leads(&there, true);
    let refused = mac.moves(&member, &mini, false).unwrap_err();
    assert_eq!(refused, "This computer is not paired with that one. Pair them first.");

    mac.moves(&member, &pc, false).unwrap();
    mac.moved(&member, MoveStage::Left);
    is_on(&mac, &lead, &pc, &member);
    let refused = pc.moves(&member, &mini, false).unwrap_err();
    assert_eq!(
        refused,
        "The team\u{2019}s board is on RockyMac, which has to know where its teammates are. RockyMac is not paired with \
         Mini. Pair the two first."
    );
    assert!(mini.known(&member).is_none());
    assert_eq!(pc.known(&member).unwrap().moving.unwrap().stage, MoveStage::Came, "it is where it was");

    // Its lead hears once how each of its turns there ends, and of none again that ended before.
    let turns = mac.when(&lead, |known| known.state == SessionState::Done).turns;
    assert!(pc.device.send("echo prompt: the ebb is low", &[], Some(&member), None));
    mac.when(&lead, |known| known.turns == turns + 1 && known.state == SessionState::Done);
    let posts = mac.team(&lead).posts;
    let told = |words: &str| posts.iter().filter(|post| post.author == member.0 && post.body.contains(words)).count();
    assert_eq!((told("the ebb is low"), told("")), (1, 2), "{posts:#?}");
}

#[test]
fn a_lead_has_a_teammate_move_once_the_person_allows_it() {
    let (mac, pc, there, here) = two(("Quill", "Quill"));
    pc.adds(&here);
    let (lead, member) = mac.leads(&there, false);
    let moves = |session: &SessionId, computer: &str| {
        uses("move_session", json!({ "session": session.0, "computer": computer }))
    };
    let choose = |choice: &str| {
        let asked = mac.asked(&lead);
        assert_eq!(asked.title, "Move \u{201c}Please note it\u{201d} to ROCKYPC?");
        assert!(mac.device.choose(&lead, &asked.id, choice));
    };

    // Only the lead moves its teammates, and nobody else.
    mac.hears(&member, &moves(&lead, "ROCKYPC"), &["Only the lead of your team", &lead.0]);
    mac.hears(&lead, &moves(&lead, "ROCKYPC"), &["You lead this team, so you stay"]);
    mac.hears(&lead, &moves(&SessionId("w-nobody".into()), "ROCKYPC"), &["w-nobody is no teammate of yours"]);
    mac.hears(&lead, &moves(&member, "here"), &["is on RockyMac already"]);

    assert!(mac.device.send(&moves(&member, "ROCKYPC"), &[], Some(&lead), None));
    choose("no");
    mac.told(&lead, "The person said no. It stays where it is.");
    mac.when(&lead, |known| known.state == SessionState::Done);
    assert!(mac.known(&member).unwrap().moving.is_none());

    assert!(mac.device.send(&moves(&member, "ROCKYPC"), &[], Some(&lead), None));
    choose("always");
    let told = mac.told(&lead, "goes on at ROCKYPC now");
    let steps: Vec<&str> = told.iter().map(|(_, text)| text.as_str()).collect();
    assert!(steps.contains(&"Moving \u{201c}Please note it\u{201d} to ROCKYPC"), "{steps:?}");
    assert!(steps.contains(&"\u{201c}Please note it\u{201d} goes on at ROCKYPC"), "{steps:?}");
    is_on(&mac, &lead, &pc, &member);
    mac.when(&lead, |known| known.state == SessionState::Done);

    // From the other computer, too, and back there without asking, in the middle of its turn.
    assert!(mac.device.send(&moves(&member, "here"), &[], Some(&lead), None));
    let asked = mac.asked(&lead);
    assert_eq!(asked.title, "Move \u{201c}Please note it\u{201d} to RockyMac?");
    assert!(mac.device.choose(&lead, &asked.id, "ask"));
    mac.told(&lead, "goes on at RockyMac now");
    is_on(&mac, &lead, &mac, &member);
    mac.when(&lead, |known| known.state == SessionState::Done);

    assert!(mac.device.send("Work slowly", &[], Some(&member), None));
    mac.told(&member, "Run sleep 600");
    let waits = json!({ "session": member.0, "computer": "ROCKYPC", "seconds": 1 });
    mac.hears(&lead, &uses("move_session", waits), &["by itself once its turn ends"]);
    mac.moved(&member, MoveStage::Waits);
    let now = json!({ "session": member.0, "computer": "ROCKYPC", "now": true });
    assert!(mac.device.send(&uses("move_session", now), &[], Some(&lead), None));
    mac.moved(&member, MoveStage::Left);
    // It goes on with its turn there, which its team sees, and nobody hears that it was stopped for that.
    pc.told(&member, "Run sleep 600");
    let on_pc = |known: &TeamMember| known.host == Some(pc.id()) && known.state == TeamMemberState::Working;
    mac.member(&lead, &member, on_pc);
    mac.when(&lead, |known| known.state == SessionState::Done);
    let posts = mac.team(&lead).posts;
    assert!(!posts.iter().any(|post| post.body.contains("topped to go on")), "{posts:?}");
    assert!(pc.device.stop(&member));
    mac.member(&lead, &member, |known| known.state == TeamMemberState::Stopped);
}

#[test]
fn files_that_git_leaves_out_come_along_only_once_the_person_says_so() {
    let (mac, pc, there, here) = two(("Quill", "Quill"));
    pc.adds(&here);
    let (lead, member) = mac.leads(&there, false);
    assert!(mac.device.does(Call::MovesUnasked { host: pc.id(), unasked: true }));
    std::fs::write(mac.worktree(&member).join(".env.local"), "PORT=5173\n").unwrap();
    let moves = json!({ "session": member.0, "computer": "ROCKYPC", "left_out": true });
    let moves = || assert!(mac.device.send(&uses("move_session", moves.clone()), &[], Some(&lead), None));

    moves();
    let asked = mac.asked(&lead);
    let what = asked.what.unwrap();
    assert!(what.contains("The files git leaves out come along too") && what.contains(".env"), "{what}");
    assert!(mac.device.choose(&lead, &asked.id, "no"));
    mac.told(&lead, "The person said no. It stays where it is.");
    mac.when(&lead, |known| known.state == SessionState::Done);
    assert!(mac.known(&member).unwrap().moving.is_none());

    moves();
    let asked = mac.asked(&lead);
    assert!(mac.device.choose(&lead, &asked.id, "ask"));
    mac.told(&lead, "goes on at ROCKYPC now");
    assert_eq!(std::fs::read_to_string(pc.worktree(&member).join(".env.local")).unwrap(), "PORT=5173\n");
}
