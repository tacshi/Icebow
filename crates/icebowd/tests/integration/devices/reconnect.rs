//! What a device that comes back after its connection dropped is told, on raw connections.

use crate::common;

use std::{io::Read, path::Path};

use common::{eventually, home};
use icebow_link::Line;
use icebow_proto::{
    Answer, Call, Event, Feature, Frame, Hello, Reader, Saying, Seq, SessionId, SessionState, TeamSnapshot,
    try_encode_wire,
};

/// A connection to the host, frame by frame.
struct Raw {
    line: Line,
    reader: Reader,
    next_id: u64,
}

impl Raw {
    fn open(home: &Path) -> Self {
        Self::open_as(home, Hello::ours("test"))
    }

    fn open_as(home: &Path, hello: Hello) -> Self {
        let line = eventually(|| icebow_link::reach_locally(home).ok());
        let mut raw = Self { line, reader: Reader::default(), next_id: 1 };
        raw.write(&Frame::Hello(hello));
        assert!(matches!(raw.next(), Frame::Hello(_)));
        raw
    }

    fn write(&mut self, frame: &Frame) {
        let bytes = try_encode_wire(&serde_json::to_value(frame).unwrap(), false).unwrap();
        self.line.write.write_all(&bytes).unwrap();
    }

    fn next(&mut self) -> Frame {
        let mut chunk = [0u8; 8192];
        loop {
            if let Some(value) = self.reader.next_frame().unwrap()
                && let Ok(frame) = serde_json::from_value(value)
            {
                return frame;
            }
            let read = self.line.read.read(&mut chunk).unwrap();
            assert!(read > 0, "the host hung up");
            self.reader.feed(&chunk[..read]);
        }
    }

    /// Asks `call` and returns its answer, with the shell events heard before it.
    fn ask(&mut self, call: Call) -> (Answer, Vec<Event>) {
        let id = self.next_id;
        self.next_id += 1;
        self.write(&Frame::Req { id, call });
        let mut events = Vec::new();
        loop {
            match self.next() {
                Frame::Res { id: answered, answer } if answered == id => return (answer, events),
                Frame::Event(event) => events.push(event),
                _ => {}
            }
        }
    }
}

fn answered(answer: Answer) -> serde_json::Value {
    match answer {
        Answer::Ok(value) => value,
        Answer::Error(why) => panic!("the host refused: {why}"),
    }
}

fn subscribe(raw: &mut Raw, cursor: Option<Seq>) -> (Seq, Vec<Event>) {
    let (answer, events) = raw.ask(Call::Subscribe { cursor });
    (Seq(answered(answer)["seq"].as_u64().unwrap()), events)
}

fn saying(text: &str, once: Option<&str>) -> Call {
    Call::Send(Saying { text: text.into(), once: once.map(str::to_owned), ..Saying::default() })
}

#[test]
fn a_device_that_comes_back_with_its_cursor_is_told_only_what_changed() {
    let home = home("reconnect-since");
    let _host = common::host(&home, 0);

    let mut first = Raw::open(&home);
    let (heard, events) = subscribe(&mut first, None);
    assert!(matches!(events.as_slice(), [Event::Snapshot { .. }]));
    answered(first.ask(saying("Look around", None)).0);
    while !matches!(first.next(), Frame::Event(Event::Session { session, .. }) if session.state == SessionState::Done) {
    }
    drop(first);

    let mut back = Raw::open(&home);
    let (now, events) = subscribe(&mut back, Some(heard));
    assert!(now > heard, "sending started a session, which the shell was told of");
    let seqs: Vec<u64> = events.iter().map(|event| event.seq().0).collect();
    assert!(!events.iter().any(|event| matches!(event, Event::Snapshot { .. })), "no snapshot: {seqs:?}");
    assert_eq!(seqs, ((heard.0 + 1)..=now.0).collect::<Vec<_>>());

    let (_, events) = subscribe(&mut back, Some(Seq(now.0 + 1000)));
    let snapshots = events.iter().filter(|event| matches!(event, Event::Snapshot { .. })).count();
    assert_eq!(snapshots, 1, "a cursor it never gave is sent a snapshot");
}

#[test]
fn what_is_said_again_with_the_same_key_is_taken_once() {
    let home = home("reconnect-once");
    let _host = common::host(&home, 0);

    let mut first = Raw::open(&home);
    let taken = answered(first.ask(saying("Only once", Some("device-1"))).0);
    drop(first);

    let mut again = Raw::open(&home);
    let retaken = answered(again.ask(saying("Only once", Some("device-1"))).0);
    assert_eq!(taken["session"], retaken["session"], "said again, it is answered as the first time");
    let other = answered(again.ask(saying("Only once", Some("device-2"))).0);
    assert_ne!(taken["session"], other["session"], "another key is another message");

    let (_, events) = subscribe(&mut again, None);
    let [Event::Snapshot { sessions, .. }] = events.as_slice() else { panic!("a snapshot") };
    assert_eq!(sessions.iter().filter(|session| session.title == "Only once").count(), 2);
}

#[test]
fn disconnecting_mid_send_does_not_create_a_duplicate_session_on_retry() {
    let home = home("reconnect-once-mid-send");
    let _host = common::host(&home, 0);

    // Subscribe on the first connection, send a keyed prompt, and hang up as soon as the host
    // broadcasts the new session (while `sessions.send` is still finishing before `Frame::Res`).
    let mut first = Raw::open(&home);
    let _ = subscribe(&mut first, None);
    let id = first.next_id;
    first.next_id += 1;
    first.write(&Frame::Req { id, call: saying("Only once mid-send", Some("device-mid-1")) });
    let created = loop {
        match first.next() {
            Frame::Event(Event::Session { session, .. }) if session.title == "Only once mid-send" => {
                break session.id;
            }
            Frame::Res { id: answered, .. } if answered == id => {
                // Finished faster than we could observe the shell event; still valid to verify.
                break icebow_proto::SessionId(String::new());
            }
            _ => {}
        }
    };
    drop(first);

    // Give the dropped connection's teardown a moment to run before reconnecting, just as a real
    // mobile reconnect takes a beat.
    std::thread::sleep(std::time::Duration::from_millis(50));

    let mut again = Raw::open(&home);
    let retaken = answered(again.ask(saying("Only once mid-send", Some("device-mid-1"))).0);
    if !created.0.is_empty() {
        assert_eq!(
            retaken["session"].as_str(),
            Some(created.0.as_str()),
            "retry after mid-send disconnect must return the original session"
        );
    }

    let (_, events) = subscribe(&mut again, None);
    let [Event::Snapshot { sessions, .. }] = events.as_slice() else { panic!("a snapshot") };
    let matching: Vec<_> = sessions.iter().filter(|session| session.title == "Only once mid-send").collect();
    assert_eq!(matching.len(), 1, "mid-send disconnect and retry must not duplicate the session: {matching:?}");
}

#[test]
fn a_device_is_told_of_a_team_without_its_posts_and_an_older_one_with_them() {
    let home = home("reconnect-board");
    let _host = common::host(&home, 0);
    let next_team = |raw: &mut Raw| -> TeamSnapshot {
        loop {
            if let Frame::Team(team) = raw.next() {
                return *team;
            }
        }
    };

    let mut first = Raw::open(&home);
    let started = answered(first.ask(saying("Lead the team", None)).0);
    let session = SessionId(started["session"].as_str().unwrap().into());
    let body = "Line\n".repeat(3000);
    for _ in 0..80 {
        let post =
            Call::BoardPost { session: session.clone(), body: body.clone(), from_user: true, author_session: None };
        answered(first.ask(post).0);
    }

    let mut device = Raw::open(&home);
    device.write(&Frame::Req { id: 1, call: Call::Subscribe { cursor: None } });
    let told = next_team(&mut device);
    assert_eq!((told.posts.len(), told.newest_post), (0, 80));

    // All of them together are longer than a frame. An older one gets those that fit and stays connected.
    let older = Hello::ours("test").without(Feature::BoardReads).without(Feature::FrameParts);
    let mut older = Raw::open_as(&home, older);
    older.write(&Frame::Req { id: 1, call: Call::Subscribe { cursor: None } });
    let told = next_team(&mut older);
    assert!(told.posts.len() > 50 && told.posts.last().unwrap().seq == 80, "{}", told.posts.len());
    older.next_id = 2;
    answered(older.ask(Call::Watch { session, cursor: None }).0);
}
