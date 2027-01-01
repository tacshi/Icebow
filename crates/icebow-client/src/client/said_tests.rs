//! What was said when a connection drops, against a fake host on pipes.

use std::{io::Write, time::Instant};

use icebow_link::Line;
use icebow_proto::{Feature, Hello, Reader, Saying, try_encode_wire};

use super::*;

/// A `Shared` with nothing asked, heard or kept, for a keeper under test.
pub(super) fn test_shared() -> Arc<Shared> {
    Arc::new(Shared {
        out: Mutex::new(None),
        code: Mutex::new(None),
        next_id: AtomicU64::new(1),
        watched: Mutex::new(Vec::new()),
        cursors: Mutex::new(HashMap::new()),
        shell_cursor: Mutex::new(None),
        subscribe_full: AtomicBool::new(false),
        subscribe_synced: AtomicBool::new(false),
        following: Mutex::new(Vec::new()),
        pushed: Mutex::new(None),
        asked: Mutex::new(Vec::new()),
        latest_read_file_id: AtomicU64::new(0),
        outbox: Outbox::default(),
        said_once: AtomicBool::new(false),
        asks_apps: AtomicBool::new(false),
        is_app: AtomicBool::new(false),
        incremental: AtomicBool::new(false),
        closed: AtomicBool::new(false),
        doors: Doors::default(),
        heard: AtomicU64::new(0),
        read_activity: Arc::new(AtomicU64::new(0)),
        conn_gen: AtomicU64::new(1),
        probing_gen: AtomicU64::new(0),
        again: AtomicBool::new(false),
        compress: AtomicBool::new(false),
        light_errand: AtomicBool::new(false),
        team_tasks: AtomicBool::new(false),
        team_start: AtomicBool::new(false),
        detached_start: AtomicBool::new(false),
        background: AtomicBool::new(false),
        wake_lock: Mutex::new(0),
        wake_cv: Condvar::new(),
        wd_lock: Mutex::new(0),
        wd_cv: Condvar::new(),
        watchdog_probing: AtomicU64::new(0),
        dial_cancel: Mutex::new(None),
    })
}

/// A fake host on a pair of pipes, for one connection of `keeper`.
struct FakeHost {
    read: std::io::PipeReader,
    write: Arc<Mutex<Option<std::io::PipeWriter>>>,
    reader: Reader,
    runner: std::thread::JoinHandle<(Keeper, Result<Link, String>)>,
}

impl FakeHost {
    fn connect(mut keeper: Keeper, hello: Hello) -> Self {
        let (peer_read, client_write) = std::io::pipe().unwrap();
        let (client_read, peer_write) = std::io::pipe().unwrap();
        let write = Arc::new(Mutex::new(Some(peer_write)));
        let hangup_writer = Arc::clone(&write);
        let runner = std::thread::spawn(move || {
            let line = Line {
                read: Box::new(client_read),
                write: Box::new(client_write),
                hang_up: Box::new(move || drop(hangup_writer.lock().unwrap().take())),
                way: None,
            };
            let link = keeper.run_line(line);
            (keeper, link)
        });
        let mut host = Self { read: peer_read, write, reader: Reader::default(), runner };
        assert!(matches!(host.next(), Frame::Hello(_)));
        host.send(&Frame::Hello(hello));
        host
    }

    fn next(&mut self) -> Frame {
        next(&mut self.read, &mut self.reader).unwrap()
    }

    fn send(&self, frame: &Frame) {
        let bytes = try_encode_wire(&serde_json::to_value(frame).unwrap(), false).unwrap();
        if let Some(write) = self.write.lock().unwrap().as_mut() {
            write.write_all(&bytes).unwrap();
        }
    }

    /// The next request that carries what was said, skipping any other.
    fn next_said(&mut self) -> (u64, Saying) {
        loop {
            if let Frame::Req { id, call: Call::Send(said) } = self.next() {
                return (id, said);
            }
        }
    }

    /// Drops the connection, as a network that loses it does.
    fn drop_connection(self) -> Keeper {
        self.write.lock().unwrap().take();
        drop(self.read);
        let (keeper, _) = self.runner.join().unwrap();
        let (unsent, _) = keeper.shared.unanswered();
        keeper.give_back(unsent);
        keeper
    }
}

fn said_keeper(heard: Arc<Mutex<Vec<Update>>>) -> Keeper {
    let host = Host::Linked { home: PathBuf::from("/tmp/icebow-said-once-test"), code: None, name: "test".into() };
    Keeper {
        host,
        subscribe: SubscribeMode::None,
        shared: test_shared(),
        hear: Arc::new(Mutex::new(Box::new(move |update| heard.lock().unwrap().push(update)))),
        sessions: Sessions::default(),
        timelines: HashMap::new(),
        dialed: None,
        watchdog: WatchdogConfig { keepalive_idle: Duration::from_secs(60), ..WatchdogConfig::default() },
        subscribe_synced: None,
        last_link: None,
    }
}

fn say(keeper: &Keeper, text: &str) -> Said {
    let id = keeper.shared.next_id.fetch_add(1, Ordering::Relaxed);
    keeper.shared.outbox.keep(id, Call::Send(Saying { text: text.into(), ..Saying::default() }));
    keeper.shared.give_said(Some(id));
    Said(id)
}

fn unsent(heard: &Mutex<Vec<Update>>) -> Vec<Said> {
    heard
        .lock()
        .unwrap()
        .iter()
        .filter_map(|update| if let Update::Unsent { said, .. } = update { Some(*said) } else { None })
        .collect()
}

#[test]
fn what_was_said_when_the_connection_dropped_is_said_again_to_a_host_that_takes_it_once() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let keeper = said_keeper(Arc::clone(&heard));
    let takes_once = Hello::ours("test").with(Feature::SaidOnce, true);
    let said = say(&keeper, "fix the build");

    let mut first = FakeHost::connect(keeper, takes_once.clone());
    let (first_id, first_said) = first.next_said();
    assert_eq!(Said(first_id), said);
    assert!(first_said.once.is_some());
    let keeper = first.drop_connection();
    assert!(unsent(&heard).is_empty(), "a host that takes it once is told again, not given back");

    let mut second = FakeHost::connect(keeper, takes_once);
    let (again_id, again_said) = second.next_said();
    assert_eq!((again_id, &again_said.once), (first_id, &first_said.once));
    second.send(&Frame::Res { id: again_id, answer: Answer::Ok(serde_json::json!({})) });
    let deadline = Instant::now() + Duration::from_secs(3);
    while !heard.lock().unwrap().iter().any(|update| matches!(update, Update::Taken(taken) if *taken == said)) {
        assert!(Instant::now() < deadline, "the answer to what was said again is heard as taken");
        std::thread::sleep(Duration::from_millis(10));
    }
    let keeper = second.drop_connection();
    assert!(unsent(&heard).is_empty());
    assert!(keeper.shared.outbox.clear().is_empty(), "what was taken is forgotten");
}

#[test]
fn what_was_said_to_a_host_that_may_take_it_twice_is_given_back_when_the_connection_drops() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let keeper = said_keeper(Arc::clone(&heard));
    let said = say(&keeper, "fix the build");
    let mut older = FakeHost::connect(keeper, Hello::ours("test"));
    older.next_said();
    let keeper = older.drop_connection();
    assert_eq!(unsent(&heard), vec![said]);
    assert!(keeper.shared.outbox.clear().is_empty());
}
