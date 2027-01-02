//! What goes wrong on the way of a session, or once it is there, and what its team hears of that.

use std::{
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    time::Instant,
};

use icebow_proto::TeamMemberState;
use serde_json::json;
use sha2::{Digest, Sha256};

use super::{
    teams::{is_on, uses},
    *,
};

impl Computer {
    /// Has what this computer keeps its sessions in do as `how` says, such as fail.
    #[track_caller]
    fn keeps(&self, how: &str) {
        rusqlite::Connection::open(self.home.join("state.sqlite")).unwrap().execute_batch(how).unwrap();
    }

    /// How often `member` told the team of `lead` something with `words`.
    fn heard(&self, lead: &SessionId, member: &SessionId, words: &str) -> usize {
        let posts = self.team(lead).posts;
        posts.iter().filter(|post| post.author == member.0 && post.body.contains(words)).count()
    }
}

/// Has no turn of `member` begin any more where it is kept.
fn no_turn_of(member: &SessionId) -> String {
    format!(
        "CREATE TRIGGER no_turn BEFORE UPDATE OF state ON sessions
         WHEN NEW.state = 'running' AND NEW.public_id = '{}'
         BEGIN SELECT RAISE(ABORT, 'the disk is full'); END",
        member.0
    )
}

/// A computer repositories come from that does not answer until it is dropped.
struct Silent(Arc<Mutex<Option<Vec<TcpStream>>>>, String);

impl Silent {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}/ada/tides.git", listener.local_addr().unwrap());
        let held = Arc::new(Mutex::new(Some(Vec::new())));
        let asked = Arc::clone(&held);
        std::thread::spawn(move || {
            for one in listener.incoming().flatten() {
                match asked.lock().unwrap().as_mut() {
                    Some(held) => held.push(one),
                    None => return,
                }
            }
        });
        Self(held, at)
    }

    /// Has `computer` keep a copy of the repository in `folder` by itself, which it brings up to date
    /// from here before a session goes on in it there.
    fn is_asked_by(&self, computer: &Computer, folder: &Path) {
        let key = Sha256::digest("github.com/ada/tides");
        let key: String = key[..4].iter().map(|byte| format!("{byte:02x}")).collect();
        let kept = computer.home.join("repos/github.com").join(format!("tides-{key}"));
        clone(folder, computer, &kept, &["--no-checkout"]);
        git(&kept, &["remote", "set-url", "origin", &self.1]);
    }

    /// Waits until something asked for the repository.
    #[track_caller]
    fn heard(&self) {
        eventually(|| self.0.lock().unwrap().as_ref().is_some_and(|held| !held.is_empty()).then_some(()));
    }
}

impl Drop for Silent {
    fn drop(&mut self) {
        self.0.lock().unwrap().take();
    }
}

#[test]
fn a_session_that_is_there_is_there_alone_whatever_fails_of_it_next() {
    let (mac, pc, there, here) = two(("Quill", "Quill"));
    pc.adds(&here);
    let session = mac.begins(&there, "Please note it");
    mac.when(&session, |known| known.state == SessionState::Done);
    // Once it is there, nothing of it can be read any more.
    pc.keeps(
        "CREATE TRIGGER breaks AFTER INSERT ON session_untold WHEN NEW.text LIKE '%moved from RockyMac%'
         BEGIN UPDATE sessions SET held = x'00' WHERE id = NEW.session_id; END",
    );
    mac.moves(&session, &pc, false).unwrap();
    mac.moved(&session, MoveStage::Left);
    pc.keeps("DROP TRIGGER breaks; UPDATE sessions SET held = NULL");
    assert_eq!(pc.known(&session).unwrap().moving.unwrap().stage, MoveStage::Came);
    assert!(mac.moves(&session, &pc, false).unwrap_err().contains("moved to ROCKYPC"));
}

#[test]
fn a_turn_that_cannot_go_on_is_over_and_its_team_hears_why_once() {
    let (mac, pc, there, here) = two(("Quill", "Quill"));
    pc.adds(&here);
    let (lead, member) = mac.leads(&there, true);
    let failed = |on: &Computer, host: Option<HostId>| {
        let known = mac.member(&lead, &member, |known| known.host == host && known.state == TeamMemberState::Failed);
        assert!(known.activity.starts_with("Could not go on by itself: "), "{}", known.activity);
        let known = on.known(&member).unwrap();
        assert_eq!(known.state, SessionState::Stopped);
        assert!(known.says.contains("the disk is full"), "{}", known.says);
    };
    let works = || {
        assert!(mac.device.send("Work slowly", &[], Some(&member), None));
        mac.when(&member, |known| known.state == SessionState::Running && known.says.contains("sleep 600"));
    };

    // The other computer does not take it in the end, and here it cannot go on either.
    works();
    mac.keeps(&no_turn_of(&member));
    pc.keeps("CREATE TRIGGER full BEFORE INSERT ON session_moves BEGIN SELECT RAISE(ABORT, 'no room'); END");
    mac.moves(&member, &pc, true).unwrap();
    let why = mac.moved(&member, MoveStage::Stayed).moving.unwrap().why.unwrap();
    assert!(why.starts_with("No room"), "{why}");
    failed(&mac, None);
    eventually(|| (mac.heard(&lead, &member, "Could not go on by itself") == 1).then_some(()));
    mac.keeps("DROP TRIGGER no_turn");

    works();
    pc.keeps(&format!("DROP TRIGGER full; {}", no_turn_of(&member)));
    mac.moves(&member, &pc, true).unwrap();
    mac.when(&member, |known| known.moving.as_ref().is_some_and(|moved| moved.stage == MoveStage::Left));
    failed(&pc, Some(pc.id()));
    eventually(|| (mac.heard(&lead, &member, "Could not go on by itself") == 2).then_some(()));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(mac.heard(&lead, &member, "Could not go on by itself"), 2);
}

#[test]
fn a_turn_that_ends_before_its_session_leaves_is_told_of_once() {
    let (mac, pc) = (Computer::new("RockyMac", "Quill"), Computer::new("ROCKYPC", "Quill"));
    pair(&mac, &pc);
    let there = tides(&mac);
    git(&there, &["remote", "add", "origin", "https://github.com/ada/tides.git"]);
    let (lead, member) = mac.leads(&there, true);
    eventually(|| (mac.heard(&lead, &member, "") == 1).then_some(()));
    // Its turn ends by itself while the other computer gets the repository.
    let ends_on_the_way = |word: &str| {
        let before = mac.heard(&lead, &member, "");
        assert!(mac.device.send(&format!("Please allow it, {word}"), &[], Some(&member), None));
        let asked = mac.asked(&member);
        mac.moves(&member, &pc, true).unwrap();
        mac.moved(&member, MoveStage::Fetching);
        assert!(mac.device.choose(&member, &asked.id, "yes"));
        mac.when(&member, |known| known.state == SessionState::Done);
        before + 1
    };

    let silent = Silent::new();
    silent.is_asked_by(&pc, &there);
    let heard = ends_on_the_way("at the ebb");
    mac.asks(&member, MoveAct::Cancel).unwrap();
    mac.when(&member, |known| known.moving.is_none());
    eventually(|| (mac.heard(&lead, &member, "") == heard).then_some(()));

    let heard = ends_on_the_way("at the flood");
    drop(silent);
    mac.moved(&member, MoveStage::Left);
    is_on(&mac, &lead, &pc, &member);
    eventually(|| (mac.heard(&lead, &member, "") == heard).then_some(()));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(mac.heard(&lead, &member, ""), heard, "{:#?}", mac.team(&lead).posts);
}

#[test]
fn a_board_that_was_away_catches_up_with_a_teammate_and_its_last_turn() {
    let (mut mac, mut pc) = (Computer::new("RockyMac", "Quill"), Computer::new("ROCKYPC", "Quill"));
    let mut mini = Computer::new("Mini", "Quill");
    pair(&mac, &pc);
    pair(&mac, &mini);
    pair(&pc, &mini);
    let there = tides(&mac);
    git(&there, &["remote", "add", "origin", "https://github.com/ada/tides.git"]);
    let here = copied(&there, &pc);
    git(&here, &["remote", "add", "origin", "https://github.com/ada/tides.git"]);
    pc.adds(&here);
    let silent = Silent::new();
    silent.is_asked_by(&mini, &there);
    let (lead, member) = mac.leads(&there, true);
    mac.moves(&member, &pc, false).unwrap();
    mac.moved(&member, MoveStage::Left);
    is_on(&mac, &lead, &pc, &member);
    let heard = mac.heard(&lead, &member, "");

    // The board goes away as a repository is fetched, and a turn ends before the member leaves.
    assert!(pc.device.send("Please allow it", &[], Some(&member), None));
    let asked = pc.asked(&member);
    pc.moves(&member, &mini, true).unwrap();
    pc.moved(&member, MoveStage::Fetching);
    silent.heard();
    drop(mac.host.take());
    assert!(pc.device.choose(&member, &asked.id, "yes"));
    pc.when(&member, |known| known.state == SessionState::Done);
    drop(silent);
    mini.moved(&member, MoveStage::Came);
    let waits = |known: &SessionSummary| {
        known.moving.as_ref().is_some_and(|moved| moved.stage == MoveStage::Left && moved.why.is_some())
    };
    let why = pc.when(&member, waits).moving.unwrap().why.unwrap();
    assert!(why.contains("RockyMac did not answer"), "{why}");

    // Until the board knows where it is, it goes nowhere else, and what waits outlasts a restart.
    let refused = mini.moves(&member, &pc, false).unwrap_err();
    assert!(refused.starts_with("The team\u{2019}s board is on RockyMac"), "{refused}");
    for computer in [&mut pc, &mut mini] {
        drop(computer.host.take());
        computer.host = Some(start(&computer.home, "Quill"));
    }
    pc.when(&member, waits);
    mini.when(&member, |known| known.state == SessionState::Done);

    mac.host = Some(start(&mac.home, "Quill"));
    is_on(&mac, &lead, &mini, &member);
    pc.when(&member, |known| known.moving.as_ref().is_some_and(|moved| moved.why.is_none()));
    eventually(|| (mac.heard(&lead, &member, "") == heard + 1).then_some(()));
    mini.moves(&member, &pc, false).unwrap();
    mini.moved(&member, MoveStage::Left);
    is_on(&mac, &lead, &pc, &member);
    assert_eq!(mac.heard(&lead, &member, ""), heard + 1, "{:#?}", mac.team(&lead).posts);
}

#[test]
fn a_lead_is_told_what_is_still_to_come_and_no_later_than_it_asked_to_be() {
    let (mac, mut pc, there, here) = two(("Quill", "Quill"));
    pc.adds(&here);
    let (lead, member) = mac.leads(&there, false);
    let another = json!({ "request": "Please note it, too", "folders": [there], "worktree": "new" });
    mac.hears(&lead, &uses("start_session", another), &["Please note it, too"]);
    let other = eventually(|| {
        let of = |known: &icebow_proto::TeamMember| known.session != member && known.state == TeamMemberState::Waiting;
        mac.team(&lead).members.into_iter().find(of)
    });
    let other = other.session;
    let on_this = HostId(icebow_proto::THIS_COMPUTER.into());
    for host in [on_this, pc.id()] {
        assert!(mac.device.does(Call::MovesUnasked { host, unasked: true }));
    }
    let moves = |more: serde_json::Value| {
        let mut asked = json!({ "session": member.0, "computer": "ROCKYPC", "seconds": 10 });
        asked.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        uses("move_session", asked)
    };

    // It is there, and its team cannot know it there yet.
    mac.keeps(
        "CREATE TRIGGER lost BEFORE UPDATE OF remote_host ON team_members
         BEGIN SELECT RAISE(ABORT, 'the disk is full'); END",
    );
    mac.hears(&lead, &moves(json!({})), &["goes on at ROCKYPC", "your board does not have it there yet"]);
    mac.moved(&member, MoveStage::Left);
    // Start waiting before removing the fault so the background retry cannot update the board first.
    assert!(mac.device.send(&moves(json!({ "seconds": 90 })), &[], Some(&lead), None));
    eventually(|| {
        let arrived = mac
            .told(&lead, "")
            .into_iter()
            .filter(|(by, text)| *by == By::Agent && text == "\u{201c}Please note it\u{201d} goes on at ROCKYPC")
            .count();
        (arrived >= 2).then_some(())
    });
    mac.keeps("DROP TRIGGER lost");
    let told = mac.told(&lead, "goes on at ROCKYPC now");
    assert!(
        told.iter().any(|(by, text)| {
            *by != By::Person && text.contains("goes on at ROCKYPC now") && text.contains("reach it there")
        }),
        "{told:#?}"
    );
    mac.when(&lead, |known| known.state == SessionState::Done);
    assert_eq!(mac.member(&lead, &member, |_| true).host, Some(pc.id()));

    // The computer it is on does not answer, and then the one it is to go to.
    drop(pc.host.take());
    let asks = |member: &SessionId, computer: &str| {
        let call = Call::MoveMember {
            session: lead.clone(),
            member: member.clone(),
            computer: computer.into(),
            agent: None,
            now: false,
            left_out: false,
            wait: 3,
        };
        let asked = Instant::now();
        let told = icebow_client::ask_once_with_timeout(&mac.home, call, Duration::from_secs(60));
        assert!(asked.elapsed() < Duration::from_secs(5), "it took {:?}: {told:?}", asked.elapsed());
        told
    };
    let refused = asks(&member, "here").unwrap_err();
    assert!(refused.starts_with("ROCKYPC did not answer within 3 seconds"), "{refused}");
    let told = asks(&other, "ROCKYPC").unwrap();
    assert!(told["told"].as_str().unwrap().contains("did not say within 3 seconds whether it can"), "{told}");
    assert!(mac.known(&other).unwrap().moving.is_none());
}
