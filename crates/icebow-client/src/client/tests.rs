use std::{io::Write, os::unix::net::UnixListener, sync::mpsc, time::Instant};

use icebow_link::Line;
use icebow_proto::{Event, GitHubDetail, GitHubKind, Hello, Item, Reader, try_encode_wire};

use super::{
    patience::{retry_backoff, wall_now_ms},
    said_tests::test_shared,
    *,
};

#[test]
fn a_local_peer_that_stops_reading_cannot_block_send_or_close() {
    let home = tempfile::tempdir().unwrap();
    let listener = UnixListener::bind(home.path().join("icebowd.sock")).unwrap();
    listener.set_nonblocking(true).unwrap();
    let (ready, connected) = mpsc::channel();
    let client = Client::connect(Host::Here(home.path().to_owned()), move |event| {
        if matches!(event, Update::Link(Link::Connected)) {
            let _ = ready.send(());
        }
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut peer = loop {
        match listener.accept() {
            Ok((peer, _)) => break peer,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => panic!("timed out waiting for local Unix socket client to connect: {err}"),
        }
    };
    peer.set_nonblocking(false).unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut reader = Reader::default();
    assert!(matches!(next(&mut peer, &mut reader), Ok(Frame::Hello(_))));
    let hello = serde_json::to_value(Frame::Hello(Hello::ours("test"))).unwrap();
    peer.write_all(&try_encode_wire(&hello, false).unwrap()).unwrap();
    connected.recv_timeout(Duration::from_secs(3)).unwrap();
    let (done, closed) = mpsc::channel();
    let sender = std::thread::spawn(move || {
        for _ in 0..16 {
            assert!(client.ask(Call::Input {
                terminal: TerminalId("t1".into()),
                data: icebow_proto::Bytes(vec![0; 128 * 1024])
            }));
        }
        client.close();
        done.send(()).unwrap();
    });
    closed.recv_timeout(Duration::from_secs(4)).expect("backpressure blocked the caller");
    sender.join().unwrap();
}

#[test]
fn subscribe_and_watch_are_queued_before_link_connected_callbacks_run() {
    let (peer_read, client_write) = std::io::pipe().unwrap();
    let (client_read, mut peer_write) = std::io::pipe().unwrap();
    let mut peer_read = peer_read;

    let host = Host::Here(PathBuf::from("/tmp/icebow-pipe-test"));
    let shared = test_shared();
    shared.watched.lock().unwrap().push(SessionId("w1".into()));
    let client = Client { host: host.clone(), shared: Arc::clone(&shared) };
    let client_for_cb = Client { host: host.clone(), shared: Arc::clone(&shared) };
    let (tx_connected, rx_connected) = mpsc::channel();

    let mut keeper = Keeper {
        host,
        subscribe: SubscribeMode::Full,
        shared,
        hear: Arc::new(Mutex::new(Box::new(move |event| {
            if matches!(event, Update::Link(Link::Connected)) {
                assert!(client_for_cb.ask(Call::Settings {}));
                let _ = tx_connected.send(());
            }
        }))),
        sessions: Sessions::default(),
        timelines: HashMap::new(),
        dialed: None,
        watchdog: WatchdogConfig::default(),
        subscribe_synced: None,
        last_link: None,
    };

    let runner = std::thread::spawn(move || {
        let line =
            Line { read: Box::new(client_read), write: Box::new(client_write), hang_up: Box::new(|| {}), way: None };
        let _ = keeper.run_line(line);
    });

    let mut reader = Reader::default();
    assert!(matches!(next(&mut peer_read, &mut reader), Ok(Frame::Hello(_))));
    let hello = serde_json::to_value(Frame::Hello(Hello::ours("test"))).unwrap();
    peer_write.write_all(&try_encode_wire(&hello, false).unwrap()).unwrap();

    rx_connected.recv_timeout(Duration::from_secs(3)).unwrap();

    // Read frames until we see `Call::Settings` and verify `Call::Subscribe` and `Call::Watch` preceded it.
    let mut saw_subscribe = false;
    let mut saw_watch = false;
    let mut saw_settings = false;
    for _ in 0..8 {
        if let Ok(Frame::Req { call, .. }) = next(&mut peer_read, &mut reader) {
            match call {
                Call::Subscribe { .. } => {
                    assert!(!saw_settings, "Call::Subscribe must arrive before Link::Connected requests");
                    saw_subscribe = true;
                }
                Call::Watch { session, .. } if session.0 == "w1" => {
                    assert!(saw_subscribe, "Call::Watch must follow Call::Subscribe");
                    assert!(!saw_settings, "initial Call::Watch must precede Link::Connected requests");
                    saw_watch = true;
                }
                Call::Settings {} => {
                    saw_settings = true;
                    break;
                }
                _ => {}
            }
        }
    }
    assert!(saw_subscribe && saw_watch && saw_settings);
    client.close();
    drop(peer_write);
    drop(peer_read);
    runner.join().unwrap();
}

#[test]
fn watch_confirms_empty_sessions_drops_failed_ones_quietly_and_reuses_saved_cursor() {
    let (peer_read, client_write) = std::io::pipe().unwrap();
    let (client_read, mut peer_write) = std::io::pipe().unwrap();
    let mut peer_read = peer_read;

    let host = Host::Here(PathBuf::from("/tmp/icebow-pipe-watch-test"));
    let shared = test_shared();
    let client = Client { host: host.clone(), shared: Arc::clone(&shared) };
    let (tx_updates, rx_updates) = mpsc::channel();

    let mut keeper = Keeper {
        host,
        subscribe: SubscribeMode::None,
        shared: Arc::clone(&shared),
        hear: Arc::new(Mutex::new(Box::new(move |event| {
            let _ = tx_updates.send(event);
        }))),
        sessions: Sessions::default(),
        timelines: HashMap::new(),
        dialed: None,
        watchdog: WatchdogConfig::default(),
        subscribe_synced: None,
        last_link: None,
    };

    let runner = std::thread::spawn(move || {
        let line =
            Line { read: Box::new(client_read), write: Box::new(client_write), hang_up: Box::new(|| {}), way: None };
        let _ = keeper.run_line(line);
    });

    let mut reader = Reader::default();
    assert!(matches!(next(&mut peer_read, &mut reader), Ok(Frame::Hello(_))));
    let hello = serde_json::to_value(Frame::Hello(Hello::ours("test"))).unwrap();
    peer_write.write_all(&try_encode_wire(&hello, false).unwrap()).unwrap();

    loop {
        if matches!(rx_updates.recv_timeout(Duration::from_secs(3)).unwrap(), Update::Link(Link::Connected)) {
            break;
        }
    }

    let send_frame = |peer_write: &mut std::io::PipeWriter, frame: Frame| {
        let val = serde_json::to_value(frame).unwrap();
        peer_write.write_all(&try_encode_wire(&val, false).unwrap()).unwrap();
    };

    // 1) Empty session watch emits Update::Steps([],) upon Answer::Ok.
    assert!(client.ask(Call::Watch { session: SessionId("empty".into()), cursor: None }));
    let Frame::Req { id: empty_id, call: Call::Watch { session, cursor } } = next(&mut peer_read, &mut reader).unwrap()
    else {
        panic!("expected Call::Watch for empty");
    };
    assert_eq!(session.0, "empty");
    assert_eq!(cursor, None);
    send_frame(&mut peer_write, Frame::Res { id: empty_id, answer: Answer::Ok(serde_json::json!({ "seq": 0 })) });
    let update = rx_updates.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(matches!(update, Update::Steps { session, steps } if session.0 == "empty" && steps.is_empty()));

    // 2) Failed watch quietly removes the session from watched without emitting Update::Refused.
    assert!(client.ask(Call::Watch { session: SessionId("gone".into()), cursor: None }));
    let Frame::Req { id: gone_id, call: Call::Watch { session, .. } } = next(&mut peer_read, &mut reader).unwrap()
    else {
        panic!("expected Call::Watch for gone");
    };
    assert_eq!(session.0, "gone");
    send_frame(&mut peer_write, Frame::Res { id: gone_id, answer: Answer::Error("not found".into()) });
    // Send a live item for "w1" so we know the previous error frame was processed without Refused.
    assert!(client.ask(Call::Watch { session: SessionId("w1".into()), cursor: None }));
    let Frame::Req { id: w1_id, call: Call::Watch { session, cursor } } = next(&mut peer_read, &mut reader).unwrap()
    else {
        panic!("expected Call::Watch for w1");
    };
    assert_eq!(session.0, "w1");
    assert_eq!(cursor, None);
    send_frame(
        &mut peer_write,
        Frame::Item {
            session: SessionId("w1".into()),
            seq: Seq(7),
            at: 100,
            item: Item::Message { text: "hello".into(), turn: 1 },
        },
    );
    send_frame(&mut peer_write, Frame::Res { id: w1_id, answer: Answer::Ok(serde_json::json!({ "seq": 7 })) });
    let mut saw_w1_steps = false;
    for _ in 0..4 {
        match rx_updates.recv_timeout(Duration::from_secs(3)).unwrap() {
            Update::Refused(why) => panic!("failed Call::Watch must not emit Refused: {why}"),
            Update::Steps { session, steps } if session.0 == "w1" => {
                assert_eq!(steps.len(), 1);
                saw_w1_steps = true;
                break;
            }
            _ => {}
        }
    }
    assert!(saw_w1_steps);
    assert!(
        !shared.watched.lock().unwrap().iter().any(|s| s.0 == "gone"),
        "failed Call::Watch must be removed from watched"
    );

    // 3) Evicting w1 from watched and re-watching it reuses its saved cursor (Seq(7)).
    shared.watched.lock().unwrap().retain(|s| s.0 != "w1");
    assert!(client.ask(Call::Watch { session: SessionId("w1".into()), cursor: None }));
    let Frame::Req { call: Call::Watch { session, cursor }, .. } = next(&mut peer_read, &mut reader).unwrap() else {
        panic!("expected re-watch for w1");
    };
    assert_eq!(session.0, "w1");
    assert_eq!(cursor, Some(Seq(7)), "re-watch must resume from saved cursor");

    client.close();
    drop(peer_write);
    drop(peer_read);
    runner.join().unwrap();
}

#[test]
fn subscribe_error_hangs_up_so_client_reconnects_instead_of_staying_empty() {
    let (mut peer_read, client_write) = std::io::pipe().unwrap();
    let (client_read, peer_write) = std::io::pipe().unwrap();
    let peer_write = Arc::new(Mutex::new(Some(peer_write)));
    let hangup_writer = Arc::clone(&peer_write);
    let hung_up = Arc::new(AtomicBool::new(false));
    let hung_up_flag = Arc::clone(&hung_up);

    let shared = test_shared();
    let host = Host::Linked { home: PathBuf::from("/tmp/icebow-subscribe-err-test"), code: None, name: "test".into() };
    let mut keeper = Keeper {
        host,
        subscribe: SubscribeMode::Full,
        shared: Arc::clone(&shared),
        hear: Arc::new(Mutex::new(Box::new(|_| {}))),
        sessions: Sessions::default(),
        timelines: HashMap::new(),
        dialed: None,
        watchdog: WatchdogConfig::default(),
        subscribe_synced: None,
        last_link: None,
    };

    let runner = std::thread::spawn(move || {
        let line = Line {
            read: Box::new(client_read),
            write: Box::new(client_write),
            hang_up: Box::new(move || {
                hung_up_flag.store(true, Ordering::Release);
                hangup_writer.lock().unwrap().take();
            }),
            way: None,
        };
        keeper.run_line(line)
    });

    let mut reader = Reader::default();
    assert!(matches!(next(&mut peer_read, &mut reader), Ok(Frame::Hello(_))));
    let hello = serde_json::to_value(Frame::Hello(Hello::ours("test"))).unwrap();
    peer_write.lock().unwrap().as_mut().unwrap().write_all(&try_encode_wire(&hello, false).unwrap()).unwrap();

    let Frame::Req { id: sub_id, call: Call::Subscribe { .. } } = next(&mut peer_read, &mut reader).unwrap() else {
        panic!("expected Call::Subscribe");
    };
    let err_frame = Frame::Res { id: sub_id, answer: Answer::Error("store busy".into()) };
    let bytes = try_encode_wire(&serde_json::to_value(err_frame).unwrap(), false).unwrap();
    peer_write.lock().unwrap().as_mut().unwrap().write_all(&bytes).unwrap();

    let _ = runner.join().unwrap();
    assert!(hung_up.load(Ordering::Acquire), "Subscribe error must hang up instead of remaining connected");
    assert!(shared.again.load(Ordering::Relaxed), "Subscribe error must request immediate reconnect");
}

#[test]
fn linked_watchdog_hangs_up_when_subscribe_snapshot_stalls() {
    let (mut peer_read, client_write) = std::io::pipe().unwrap();
    let (client_read, peer_write) = std::io::pipe().unwrap();
    let peer_write = Arc::new(Mutex::new(Some(peer_write)));
    let hangup_writer = Arc::clone(&peer_write);
    let hung_up = Arc::new(AtomicBool::new(false));
    let hung_up_flag = Arc::clone(&hung_up);

    let shared = test_shared();
    let host = Host::Linked { home: PathBuf::from("/tmp/icebow-sub-stall-test"), code: None, name: "test".into() };
    let mut keeper = Keeper {
        host,
        subscribe: SubscribeMode::Full,
        shared: Arc::clone(&shared),
        hear: Arc::new(Mutex::new(Box::new(|_| {}))),
        sessions: Sessions::default(),
        timelines: HashMap::new(),
        dialed: None,
        watchdog: WatchdogConfig {
            hello_timeout: Duration::from_secs(2),
            subscribe_idle_timeout: Duration::from_millis(120),
            keepalive_idle: Duration::from_secs(5),
            keepalive_response: Duration::from_millis(120),
            poll_interval: Duration::from_millis(20),
            ..WatchdogConfig::default()
        },
        subscribe_synced: None,
        last_link: None,
    };

    let runner = std::thread::spawn(move || {
        let line = Line {
            read: Box::new(client_read),
            write: Box::new(client_write),
            hang_up: Box::new(move || {
                hung_up_flag.store(true, Ordering::Release);
                hangup_writer.lock().unwrap().take();
            }),
            way: None,
        };
        keeper.run_line(line)
    });

    let mut reader = Reader::default();
    assert!(matches!(next(&mut peer_read, &mut reader), Ok(Frame::Hello(_))));
    let hello = serde_json::to_value(Frame::Hello(Hello::ours("test"))).unwrap();
    peer_write.lock().unwrap().as_mut().unwrap().write_all(&try_encode_wire(&hello, false).unwrap()).unwrap();

    // Peer accepts Hello but stalls forever before delivering the snapshot or Subscribe Ok.
    let started = Instant::now();
    let _ = runner.join().unwrap();
    assert!(hung_up.load(Ordering::Acquire), "stalled initial subscribe must trigger hang_up");
    assert!(shared.again.load(Ordering::Relaxed));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn linked_watchdog_probes_idle_connection_and_hangs_up_when_half_open() {
    let (mut peer_read, client_write) = std::io::pipe().unwrap();
    let (client_read, peer_write) = std::io::pipe().unwrap();
    let peer_write = Arc::new(Mutex::new(Some(peer_write)));
    let hangup_writer = Arc::clone(&peer_write);
    let hung_up = Arc::new(AtomicBool::new(false));
    let hung_up_flag = Arc::clone(&hung_up);

    let shared = test_shared();
    let host = Host::Linked { home: PathBuf::from("/tmp/icebow-keepalive-test"), code: None, name: "test".into() };
    let mut keeper = Keeper {
        host,
        subscribe: SubscribeMode::None,
        shared: Arc::clone(&shared),
        hear: Arc::new(Mutex::new(Box::new(|_| {}))),
        sessions: Sessions::default(),
        timelines: HashMap::new(),
        dialed: None,
        watchdog: WatchdogConfig {
            hello_timeout: Duration::from_secs(2),
            subscribe_idle_timeout: Duration::from_secs(2),
            keepalive_idle: Duration::from_millis(80),
            keepalive_response: Duration::from_millis(120),
            poll_interval: Duration::from_millis(20),
            ..WatchdogConfig::default()
        },
        subscribe_synced: None,
        last_link: None,
    };

    let runner = std::thread::spawn(move || {
        let line = Line {
            read: Box::new(client_read),
            write: Box::new(client_write),
            hang_up: Box::new(move || {
                hung_up_flag.store(true, Ordering::Release);
                hangup_writer.lock().unwrap().take();
            }),
            way: None,
        };
        keeper.run_line(line)
    });

    let mut reader = Reader::default();
    assert!(matches!(next(&mut peer_read, &mut reader), Ok(Frame::Hello(_))));
    let hello = serde_json::to_value(Frame::Hello(Hello::ours("test"))).unwrap();
    peer_write.lock().unwrap().as_mut().unwrap().write_all(&try_encode_wire(&hello, false).unwrap()).unwrap();

    // Watchdog should emit a lightweight Call::Devices keepalive probe after keepalive_idle.
    let probe = next(&mut peer_read, &mut reader).unwrap();
    assert!(matches!(probe, Frame::Req { call: Call::Devices {}, .. }), "expected keepalive Devices probe: {probe:?}");

    // Peer stays silent (half-open TCP/tsnet); watchdog must hang up promptly.
    let started = Instant::now();
    let _ = runner.join().unwrap();
    assert!(hung_up.load(Ordering::Acquire), "unanswered keepalive probe must hang up half-open link");
    assert!(shared.again.load(Ordering::Relaxed));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn awake_cancels_in_flight_dial_and_wakes_disconnected_keeper() {
    let shared = test_shared();
    let cancel = DialCancel::new();
    *shared.dial_cancel.lock().unwrap() = Some(cancel.clone());

    shared.look_again();

    assert!(cancel.is_cancelled(), "look_again while disconnected must cancel any in-flight dial");
    assert!(shared.again.load(Ordering::Relaxed), "look_again while disconnected must request immediate retry");
    assert_eq!(*shared.wake_lock.lock().unwrap(), 1, "look_again must bump wake_epoch to interrupt RETRY sleep");
}

#[test]
fn look_again_treats_incoming_read_activity_as_alive_without_waiting_for_full_frame() {
    let shared = test_shared();
    let (send, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(4);
    let hung_up = Arc::new(AtomicBool::new(false));
    let hung_up_flag = Arc::clone(&hung_up);
    *shared.out.lock().unwrap() =
        Some(Out { send: Some(send), hang_up: Arc::new(move || hung_up_flag.store(true, Ordering::Release)) });

    let heard = Arc::clone(&shared);
    let ticker = std::thread::spawn(move || {
        let _probe = rx.recv_timeout(Duration::from_secs(10)).expect("expected Devices probe");
        std::thread::sleep(Duration::from_millis(40));
        // Simulate raw wire bytes arriving mid-frame before `heard` increments.
        heard.read_activity.fetch_add(1, Ordering::Release);
        heard.notify_watchdog();
    });

    // Woken as soon as the bytes arrive, so the budget is only for a machine too busy to run the ticker.
    shared.look_again_within(Duration::from_secs(20));
    ticker.join().unwrap();

    assert!(
        !hung_up.load(Ordering::Acquire),
        "look_again must not hang up when raw read bytes are arriving on the stream"
    );
}

#[test]
fn look_again_retries_probe_halfway_and_survives_delayed_response() {
    let shared = test_shared();
    let (send, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(4);
    let hung_up = Arc::new(AtomicBool::new(false));
    let hung_up_flag = Arc::clone(&hung_up);
    *shared.out.lock().unwrap() =
        Some(Out { send: Some(send), hang_up: Arc::new(move || hung_up_flag.store(true, Ordering::Release)) });

    let heard = Arc::clone(&shared);
    let responder = std::thread::spawn(move || {
        // Ignore the first probe (simulating a stale direct UDP path before DERP failover).
        let _first = rx.recv_timeout(Duration::from_secs(10)).expect("expected first Devices probe");
        // Second probe must arrive around halfway through the budget.
        let _second = rx.recv_timeout(Duration::from_secs(10)).expect("expected retry Devices probe");
        heard.read_activity.fetch_add(1, Ordering::Release);
        heard.notify_watchdog();
    });

    // The retry comes after half of this, and the other half is left for a busy machine to answer it.
    shared.look_again_within(Duration::from_secs(3));
    responder.join().unwrap();

    assert!(
        !hung_up.load(Ordering::Acquire),
        "look_again must survive when the retry probe receives incoming read activity"
    );
}

#[test]
fn stale_look_again_does_not_hang_up_newer_connection() {
    let shared = test_shared();
    let (old_send, old_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(4);
    let old_hung_up = Arc::new(AtomicBool::new(false));
    let old_flag = Arc::clone(&old_hung_up);
    *shared.out.lock().unwrap() =
        Some(Out { send: Some(old_send), hang_up: Arc::new(move || old_flag.store(true, Ordering::Release)) });

    let probe_shared = Arc::clone(&shared);
    let probe = std::thread::spawn(move || probe_shared.look_again_within(Duration::from_millis(300)));

    let _first = old_rx.recv_timeout(Duration::from_secs(1)).expect("expected probe on old connection");

    // Rotate to a new connection generation before the old look_again times out.
    let (new_send, _new_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(4);
    let new_hung_up = Arc::new(AtomicBool::new(false));
    let new_flag = Arc::clone(&new_hung_up);
    {
        let mut slot = shared.out.lock().unwrap();
        shared.conn_gen.fetch_add(1, Ordering::AcqRel);
        *slot = Some(Out { send: Some(new_send), hang_up: Arc::new(move || new_flag.store(true, Ordering::Release)) });
    }

    probe.join().unwrap();

    assert!(
        !new_hung_up.load(Ordering::Acquire),
        "stale look_again from a prior connection generation must never hang up the replacement connection"
    );
}

#[test]
fn linked_watchdog_retries_keepalive_probe_and_survives_derp_failover() {
    // Half of this passes before the retry, and the other half is left for a busy machine to answer it.
    const RESPONSE: Duration = Duration::from_secs(3);
    let (mut peer_read, client_write) = std::io::pipe().unwrap();
    let (client_read, peer_write) = std::io::pipe().unwrap();
    let peer_write = Arc::new(Mutex::new(Some(peer_write)));
    let hangup_writer = Arc::clone(&peer_write);
    let hung_up = Arc::new(AtomicBool::new(false));
    let hung_up_flag = Arc::clone(&hung_up);

    let shared = test_shared();
    let host =
        Host::Linked { home: PathBuf::from("/tmp/icebow-keepalive-retry-test"), code: None, name: "test".into() };
    let mut keeper = Keeper {
        host,
        subscribe: SubscribeMode::None,
        shared: Arc::clone(&shared),
        hear: Arc::new(Mutex::new(Box::new(|_| {}))),
        sessions: Sessions::default(),
        timelines: HashMap::new(),
        dialed: None,
        watchdog: WatchdogConfig {
            hello_timeout: Duration::from_secs(2),
            subscribe_idle_timeout: Duration::from_secs(2),
            keepalive_idle: Duration::from_millis(80),
            keepalive_response: RESPONSE,
            poll_interval: Duration::from_millis(20),
            ..WatchdogConfig::default()
        },
        subscribe_synced: None,
        last_link: None,
    };

    let runner = std::thread::spawn(move || {
        let line = Line {
            read: Box::new(client_read),
            write: Box::new(client_write),
            hang_up: Box::new(move || {
                hung_up_flag.store(true, Ordering::Release);
                hangup_writer.lock().unwrap().take();
            }),
            way: None,
        };
        keeper.run_line(line)
    });

    let mut reader = Reader::default();
    assert!(matches!(next(&mut peer_read, &mut reader), Ok(Frame::Hello(_))));
    let hello = serde_json::to_value(Frame::Hello(Hello::ours("test"))).unwrap();
    peer_write.lock().unwrap().as_mut().unwrap().write_all(&try_encode_wire(&hello, false).unwrap()).unwrap();

    // First keepalive probe goes unanswered (simulating dead UDP before DERP failover).
    let Frame::Req { call: Call::Devices {}, .. } = next(&mut peer_read, &mut reader).unwrap() else {
        panic!("expected first keepalive Devices probe");
    };
    // Second retry probe arrives halfway through keepalive_response; answer it.
    let Frame::Req { id: second_id, call: Call::Devices {} } = next(&mut peer_read, &mut reader).unwrap() else {
        panic!("expected retry keepalive Devices probe");
    };
    let reply = Frame::Res { id: second_id, answer: Answer::Ok(serde_json::json!({ "devices": [] })) };
    let reply_bytes = try_encode_wire(&serde_json::to_value(reply).unwrap(), false).unwrap();
    peer_write.lock().unwrap().as_mut().unwrap().write_all(&reply_bytes).unwrap();

    // Connection must stay healthy past the original response deadline.
    std::thread::sleep(RESPONSE / 2 + Duration::from_millis(200));
    assert!(!hung_up.load(Ordering::Acquire), "connection must survive when retry keepalive probe is answered");

    shared.closed.store(true, Ordering::Relaxed);
    shared.hang_up(false);
    let _ = runner.join().unwrap();
}

#[test]
fn hung_local_socket_handshake_timeout_emits_no_host() {
    let home = tempfile::tempdir().unwrap();
    let _hung_listener = UnixListener::bind(home.path().join("icebowd.sock")).unwrap();

    let shared = test_shared();
    let (tx, rx) = mpsc::channel();
    let keeper = Keeper {
        host: Host::Here(home.path().to_path_buf()),
        subscribe: SubscribeMode::Full,
        shared: Arc::clone(&shared),
        hear: Arc::new(Mutex::new(Box::new(move |update| {
            if let Update::Link(link) = update {
                let _ = tx.send(link);
            }
        }))),
        sessions: Sessions::default(),
        timelines: HashMap::new(),
        dialed: None,
        watchdog: WatchdogConfig {
            hello_timeout: Duration::from_millis(120),
            subscribe_idle_timeout: Duration::from_secs(2),
            keepalive_idle: Duration::from_secs(5),
            keepalive_response: Duration::from_millis(120),
            poll_interval: Duration::from_millis(20),
            ..WatchdogConfig::default()
        },
        subscribe_synced: None,
        last_link: None,
    };

    let runner = std::thread::spawn(move || keeper.keep());
    let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(first, Link::Connecting);
    let second = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(second, Link::NoHost, "hung local Unix socket must emit Link::NoHost so Desk restarts icebowd");

    shared.closed.store(true, Ordering::Relaxed);
    shared.hang_up(false);
    shared.wake_keeper(true);
    runner.join().unwrap();
}

#[test]
fn local_watchdog_probes_idle_connection_and_hangs_up_when_hung() {
    let (mut peer_read, client_write) = std::io::pipe().unwrap();
    let (client_read, peer_write) = std::io::pipe().unwrap();
    let peer_write = Arc::new(Mutex::new(Some(peer_write)));
    let hangup_writer = Arc::clone(&peer_write);
    let hung_up = Arc::new(AtomicBool::new(false));
    let hung_up_flag = Arc::clone(&hung_up);

    let shared = test_shared();
    let mut keeper = Keeper {
        host: Host::Here(PathBuf::from("/tmp/icebow-local-keepalive-test")),
        subscribe: SubscribeMode::None,
        shared: Arc::clone(&shared),
        hear: Arc::new(Mutex::new(Box::new(|_| {}))),
        sessions: Sessions::default(),
        timelines: HashMap::new(),
        dialed: None,
        watchdog: WatchdogConfig {
            hello_timeout: Duration::from_secs(2),
            subscribe_idle_timeout: Duration::from_secs(2),
            keepalive_idle: Duration::from_millis(80),
            keepalive_response: Duration::from_millis(120),
            poll_interval: Duration::from_millis(20),
            ..WatchdogConfig::default()
        },
        subscribe_synced: None,
        last_link: None,
    };

    let runner = std::thread::spawn(move || {
        let line = Line {
            read: Box::new(client_read),
            write: Box::new(client_write),
            hang_up: Box::new(move || {
                hung_up_flag.store(true, Ordering::Release);
                hangup_writer.lock().unwrap().take();
            }),
            way: None,
        };
        keeper.run_line(line)
    });

    let mut reader = Reader::default();
    assert!(matches!(next(&mut peer_read, &mut reader), Ok(Frame::Hello(_))));
    let hello = serde_json::to_value(Frame::Hello(Hello::ours("test"))).unwrap();
    peer_write.lock().unwrap().as_mut().unwrap().write_all(&try_encode_wire(&hello, false).unwrap()).unwrap();

    let probe = next(&mut peer_read, &mut reader).unwrap();
    assert!(matches!(probe, Frame::Req { call: Call::Devices {}, .. }), "expected keepalive Devices probe: {probe:?}");

    let started = Instant::now();
    let _ = runner.join().unwrap();
    assert!(hung_up.load(Ordering::Acquire), "unanswered keepalive probe on Host::Here must hang up hung daemon");
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn repeat_disconnect_with_same_error_is_emitted_after_reconnect() {
    let home = tempfile::tempdir().unwrap();
    let listener = UnixListener::bind(home.path().join("icebowd.sock")).unwrap();

    let shared = test_shared();
    let (tx, rx) = mpsc::channel();
    let keeper = Keeper {
        host: Host::Here(home.path().to_path_buf()),
        subscribe: SubscribeMode::None,
        shared: Arc::clone(&shared),
        hear: Arc::new(Mutex::new(Box::new(move |update| {
            if let Update::Link(link) = update {
                let _ = tx.send(link);
            }
        }))),
        sessions: Sessions::default(),
        timelines: HashMap::new(),
        dialed: None,
        watchdog: WatchdogConfig::default(),
        subscribe_synced: None,
        last_link: None,
    };

    let runner = std::thread::spawn(move || keeper.keep());
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut peer, _) = listener.accept().unwrap();
            let mut reader = Reader::default();
            assert!(matches!(next(&mut peer, &mut reader), Ok(Frame::Hello(_))));
            let hello = serde_json::to_value(Frame::Hello(Hello::ours("test"))).unwrap();
            peer.write_all(&try_encode_wire(&hello, false).unwrap()).unwrap();
            let bye = serde_json::to_value(Frame::Bye { reason: "same failure".into() }).unwrap();
            peer.write_all(&try_encode_wire(&bye, false).unwrap()).unwrap();
        }
    });

    assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), Link::Connecting);
    assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), Link::Connected);
    assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), Link::Lost("same failure".into()));
    // Trigger immediate second connection; same failure reason must be emitted again after Connected.
    shared.wake_keeper(false);
    assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), Link::Connected);
    assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), Link::Lost("same failure".into()));

    shared.closed.store(true, Ordering::Relaxed);
    shared.hang_up(false);
    shared.wake_keeper(true);
    server.join().unwrap();
    runner.join().unwrap();
}

#[test]
fn look_again_on_synced_full_subscription_resyncs_shell_and_active_session_cursor() {
    let (mut peer_read, client_write) = std::io::pipe().unwrap();
    let (client_read, mut peer_write) = std::io::pipe().unwrap();

    let host = Host::Linked { home: PathBuf::from("/tmp/icebow-resync-test"), code: None, name: "test".into() };
    let shared = test_shared();
    let client = Client { host: host.clone(), shared: Arc::clone(&shared) };
    let (tx_updates, rx_updates) = mpsc::channel();

    let mut keeper = Keeper {
        host,
        subscribe: SubscribeMode::Full,
        shared: Arc::clone(&shared),
        hear: Arc::new(Mutex::new(Box::new(move |event| {
            let _ = tx_updates.send(event);
        }))),
        sessions: Sessions::default(),
        timelines: HashMap::new(),
        dialed: None,
        watchdog: WatchdogConfig { keepalive_idle: Duration::from_secs(60), ..WatchdogConfig::default() },
        subscribe_synced: None,
        last_link: None,
    };

    let runner = std::thread::spawn(move || {
        let line =
            Line { read: Box::new(client_read), write: Box::new(client_write), hang_up: Box::new(|| {}), way: None };
        let _ = keeper.run_line(line);
    });

    let send_frame = |peer_write: &mut std::io::PipeWriter, frame: Frame| {
        let val = serde_json::to_value(frame).unwrap();
        peer_write.write_all(&try_encode_wire(&val, false).unwrap()).unwrap();
    };

    let mut reader = Reader::default();
    assert!(matches!(next(&mut peer_read, &mut reader), Ok(Frame::Hello(_))));
    send_frame(&mut peer_write, Frame::Hello(Hello::ours("test")));

    // Complete initial full Subscribe (at Seq(4)), Devices, and Terminals.
    let Frame::Req { id: sub_id, call: Call::Subscribe { cursor: None } } = next(&mut peer_read, &mut reader).unwrap()
    else {
        panic!("expected initial Call::Subscribe");
    };
    let _ = next(&mut peer_read, &mut reader).unwrap(); // Devices
    let _ = next(&mut peer_read, &mut reader).unwrap(); // Terminals
    send_frame(
        &mut peer_write,
        Frame::Event(Event::Snapshot { seq: Seq(4), sessions: Vec::new(), projects: Vec::new() }),
    );
    send_frame(&mut peer_write, Frame::Res { id: sub_id, answer: Answer::Ok(serde_json::json!({ "seq": 4 })) });
    // Wait until the initial Snapshot is processed so `Heard::Everything` doesn't prune the
    // newly watched session below (empty snapshot has no known sessions).
    loop {
        if matches!(rx_updates.recv_timeout(Duration::from_secs(3)).unwrap(), Update::Sessions(_)) {
            break;
        }
    }

    // Watch session "w-q8hxkh" and advance its cursor to Seq(12).
    assert!(client.ask(Call::Watch { session: SessionId("w-q8hxkh".into()), cursor: None }));
    let Frame::Req { id: watch_id, call: Call::Watch { session, cursor: None } } =
        next(&mut peer_read, &mut reader).unwrap()
    else {
        panic!("expected initial Call::Watch");
    };
    assert_eq!(session.0, "w-q8hxkh");
    send_frame(
        &mut peer_write,
        Frame::Item {
            session: SessionId("w-q8hxkh".into()),
            seq: Seq(12),
            at: 100,
            item: Item::Note { text: "running".into() },
        },
    );
    send_frame(&mut peer_write, Frame::Res { id: watch_id, answer: Answer::Ok(serde_json::json!({ "seq": 12 })) });

    // Drain initial updates until we observe Steps for "w-q8hxkh".
    loop {
        if matches!(
            rx_updates.recv_timeout(Duration::from_secs(3)).unwrap(),
            Update::Steps { session, steps } if session.0 == "w-q8hxkh" && steps.len() == 1
        ) {
            break;
        }
    }

    // Trigger foreground wake resync on the live connection.
    let wake_shared = Arc::clone(&shared);
    let wake = std::thread::spawn(move || wake_shared.look_again_within(Duration::from_secs(2)));

    let Frame::Req { id: resync_sub_id, call: Call::Subscribe { cursor: sub_cursor } } =
        next(&mut peer_read, &mut reader).unwrap()
    else {
        panic!("expected foreground resync Call::Subscribe");
    };
    assert_eq!(sub_cursor, Some(Seq(4)), "resync Subscribe must carry the latest shell cursor");

    let Frame::Req { id: resync_watch_id, call: Call::Watch { session: watch_session, cursor: watch_cursor } } =
        next(&mut peer_read, &mut reader).unwrap()
    else {
        panic!("expected foreground resync Call::Watch for active session");
    };
    assert_eq!(watch_session.0, "w-q8hxkh");
    assert_eq!(watch_cursor, Some(Seq(12)), "resync Watch must carry the latest timeline cursor");

    // Host delivers missed completion item + clears Busy without dropping the connection.
    send_frame(&mut peer_write, Frame::Res { id: resync_sub_id, answer: Answer::Ok(serde_json::json!({ "seq": 4 })) });
    send_frame(
        &mut peer_write,
        Frame::Item {
            session: SessionId("w-q8hxkh".into()),
            seq: Seq(13),
            at: 200,
            item: Item::Message { text: "All done.".into(), turn: 1 },
        },
    );
    send_frame(&mut peer_write, Frame::Busy { session: SessionId("w-q8hxkh".into()), text: None, since_ms: None });
    send_frame(
        &mut peer_write,
        Frame::Res { id: resync_watch_id, answer: Answer::Ok(serde_json::json!({ "seq": 13 })) },
    );

    wake.join().unwrap();

    let mut saw_done_steps = false;
    let mut saw_busy_clear = false;
    for _ in 0..8 {
        match rx_updates.recv_timeout(Duration::from_secs(3)).unwrap() {
            Update::Steps { session, steps } if session.0 == "w-q8hxkh" && steps.len() == 2 => {
                saw_done_steps = true;
            }
            Update::Busy { session, text: None, .. } if session.0 == "w-q8hxkh" => {
                saw_busy_clear = true;
            }
            _ => {}
        }
        if saw_done_steps && saw_busy_clear {
            break;
        }
    }
    assert!(saw_done_steps && saw_busy_clear, "foreground resync must deliver missed steps and clear Busy");

    client.close();
    drop(peer_write);
    drop(peer_read);
    runner.join().unwrap();
}

#[test]
fn watchdog_detects_wall_clock_sleep_jump_and_resyncs_immediately() {
    static WALL_OFFSET_MS: AtomicU64 = AtomicU64::new(0);
    WALL_OFFSET_MS.store(0, Ordering::Release);
    fn fake_wall_ms() -> u64 {
        wall_now_ms().saturating_add(WALL_OFFSET_MS.load(Ordering::Acquire))
    }

    let (mut peer_read, client_write) = std::io::pipe().unwrap();
    let (client_read, peer_write) = std::io::pipe().unwrap();
    let peer_write = Arc::new(Mutex::new(Some(peer_write)));
    let hangup_writer = Arc::clone(&peer_write);
    let hung_up = Arc::new(AtomicBool::new(false));
    let hung_up_flag = Arc::clone(&hung_up);

    let shared = test_shared();
    let client = Client {
        host: Host::Linked { home: PathBuf::from("/tmp/icebow-sleep-jump-test"), code: None, name: "test".into() },
        shared: Arc::clone(&shared),
    };
    let (tx_updates, rx_updates) = mpsc::channel();
    let mut keeper = Keeper {
        host: Host::Linked { home: PathBuf::from("/tmp/icebow-sleep-jump-test"), code: None, name: "test".into() },
        subscribe: SubscribeMode::Full,
        shared: Arc::clone(&shared),
        hear: Arc::new(Mutex::new(Box::new(move |update| {
            let _ = tx_updates.send(update);
        }))),
        sessions: Sessions::default(),
        timelines: HashMap::new(),
        dialed: None,
        watchdog: WatchdogConfig {
            hello_timeout: Duration::from_secs(2),
            subscribe_idle_timeout: Duration::from_secs(2),
            // Large monotonic idle so only the wall-clock sleep jump can trigger the watchdog.
            keepalive_idle: Duration::from_secs(60),
            keepalive_response: Duration::from_millis(160),
            poll_interval: Duration::from_millis(20),
            wall_now_ms: fake_wall_ms,
        },
        subscribe_synced: None,
        last_link: None,
    };

    let runner = std::thread::spawn(move || {
        let line = Line {
            read: Box::new(client_read),
            write: Box::new(client_write),
            hang_up: Box::new(move || {
                hung_up_flag.store(true, Ordering::Release);
                hangup_writer.lock().unwrap().take();
            }),
            way: None,
        };
        keeper.run_line(line)
    });

    let send_frame = |frame: Frame| {
        let bytes = try_encode_wire(&serde_json::to_value(frame).unwrap(), false).unwrap();
        peer_write.lock().unwrap().as_mut().unwrap().write_all(&bytes).unwrap();
    };

    let mut reader = Reader::default();
    assert!(matches!(next(&mut peer_read, &mut reader), Ok(Frame::Hello(_))));
    send_frame(Frame::Hello(Hello::ours("test")));

    let Frame::Req { id: sub_id, call: Call::Subscribe { .. } } = next(&mut peer_read, &mut reader).unwrap() else {
        panic!("expected initial Call::Subscribe");
    };
    let _ = next(&mut peer_read, &mut reader).unwrap(); // Devices
    let _ = next(&mut peer_read, &mut reader).unwrap(); // Terminals
    send_frame(Frame::Event(Event::Snapshot { seq: Seq(3), sessions: Vec::new(), projects: Vec::new() }));
    send_frame(Frame::Res { id: sub_id, answer: Answer::Ok(serde_json::json!({ "seq": 3 })) });
    // Wait until the initial Snapshot is processed before watching so it isn't pruned as unknown.
    loop {
        if matches!(rx_updates.recv_timeout(Duration::from_secs(3)).unwrap(), Update::Sessions(_)) {
            break;
        }
    }

    assert!(client.ask(Call::Watch { session: SessionId("w-sleep".into()), cursor: None }));
    let Frame::Req { id: watch_id, call: Call::Watch { .. } } = next(&mut peer_read, &mut reader).unwrap() else {
        panic!("expected Call::Watch");
    };
    send_frame(Frame::Res { id: watch_id, answer: Answer::Ok(serde_json::json!({ "seq": 0 })) });

    // Wait for Watch Answer::Ok (Update::Steps) so all pre-sleep frames are drained.
    loop {
        if matches!(
            rx_updates.recv_timeout(Duration::from_secs(3)).unwrap(),
            Update::Steps { session, .. } if session.0 == "w-sleep"
        ) {
            break;
        }
    }

    // Simulate 1 hour of iOS OS sleep where wall clock jumps forward while Instant stays paused.
    let started = Instant::now();
    WALL_OFFSET_MS.store(3_600_000, Ordering::Release);

    let Frame::Req { call: Call::Subscribe { cursor }, .. } = next(&mut peer_read, &mut reader).unwrap() else {
        panic!("expected immediate sleep-wake resync Call::Subscribe");
    };
    assert_eq!(cursor, Some(Seq(3)));

    let Frame::Req { call: Call::Watch { session, .. }, .. } = next(&mut peer_read, &mut reader).unwrap() else {
        panic!("expected immediate sleep-wake resync Call::Watch");
    };
    assert_eq!(session.0, "w-sleep");

    // Host stays silent (dead post-sleep socket); watchdog must hang up promptly instead of waiting 60s.
    let _ = runner.join().unwrap();
    assert!(hung_up.load(Ordering::Acquire), "dead post-sleep socket must hang up promptly");
    assert!(shared.again.load(Ordering::Relaxed));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn retry_backoff_scales_exponentially_and_relaxes_in_background() {
    assert_eq!(retry_backoff(1, false), Duration::from_secs(1));
    assert_eq!(retry_backoff(2, false), Duration::from_secs(2));
    assert_eq!(retry_backoff(3, false), Duration::from_secs(4));
    assert_eq!(retry_backoff(6, false), Duration::from_secs(30));
    assert_eq!(retry_backoff(20, false), Duration::from_secs(30));

    assert_eq!(retry_backoff(1, true), Duration::from_secs(10));
    assert_eq!(retry_backoff(2, true), Duration::from_secs(20));
    assert_eq!(retry_backoff(5, true), Duration::from_secs(120));
    assert_eq!(retry_backoff(20, true), Duration::from_secs(120));
}

/// A client on a line whose host the test plays: what it asks can be read, and answered.
struct Played {
    client: Client,
    asks: std::io::PipeReader,
    says: std::io::PipeWriter,
    reader: Reader,
    updates: mpsc::Receiver<Update>,
    runner: std::thread::JoinHandle<()>,
}

impl Played {
    fn begin(name: &str) -> Self {
        let (asks, client_write) = std::io::pipe().unwrap();
        let (client_read, says) = std::io::pipe().unwrap();
        let host = Host::Here(PathBuf::from(format!("/tmp/icebow-pipe-{name}")));
        let shared = test_shared();
        let client = Client { host: host.clone(), shared: Arc::clone(&shared) };
        let (heard, updates) = mpsc::channel();
        let mut keeper = Keeper {
            host,
            subscribe: SubscribeMode::None,
            shared,
            hear: Arc::new(Mutex::new(Box::new(move |event| drop(heard.send(event))))),
            sessions: Sessions::default(),
            timelines: HashMap::new(),
            dialed: None,
            watchdog: WatchdogConfig::default(),
            subscribe_synced: None,
            last_link: None,
        };
        let runner = std::thread::spawn(move || {
            let (read, write) = (Box::new(client_read), Box::new(client_write));
            let _ = keeper.run_line(Line { read, write, hang_up: Box::new(|| {}), way: None });
        });
        let mut played = Self { client, asks, says, reader: Reader::default(), updates, runner };
        assert!(matches!(next(&mut played.asks, &mut played.reader), Ok(Frame::Hello(_))));
        played.say(Frame::Hello(Hello::ours("test")));
        while !matches!(played.hears(), Update::Link(Link::Connected)) {}
        played
    }

    fn say(&mut self, frame: Frame) {
        let frame = serde_json::to_value(frame).unwrap();
        self.says.write_all(&try_encode_wire(&frame, false).unwrap()).unwrap();
    }

    fn hears(&self) -> Update {
        self.updates.recv_timeout(Duration::from_secs(3)).unwrap()
    }

    fn answers(&mut self, call: Call, answer: Answer) -> Update {
        assert!(self.client.ask(call));
        let Ok(Frame::Req { id, .. }) = next(&mut self.asks, &mut self.reader) else { panic!("it asked nothing") };
        self.say(Frame::Res { id, answer });
        self.hears()
    }

    fn end(self) {
        self.client.close();
        drop((self.says, self.asks));
        self.runner.join().unwrap();
    }
}

#[test]
fn what_is_done_to_pull_requests_is_answered_for_the_one_it_was_asked_of() {
    let mut host = Played::begin("forge-acts");
    let project = ProjectId("p1".into());
    let item = |number| ForgeItem { project: ProjectId("p1".into()), kind: GitHubKind::PullRequest, number };
    let mut ask = |number| {
        assert!(host.client.act_on(item(number), Call::GitHubRevert { project: project.clone(), number }));
        let Ok(Frame::Req { id, .. }) = next(&mut host.asks, &mut host.reader) else { panic!("it asked nothing") };
        id
    };
    let (first, second, third) = (ask(1), ask(2), ask(3));

    // They are answered in whichever order they are done.
    host.say(Frame::Res { id: second, answer: Answer::Error("no".into()) });
    let heard = host.hears();
    assert!(matches!(&heard, Update::GitHubActed { on, done: Err(why) } if *on == item(2) && why == "no"), "{heard:?}");
    let pull = GitHubDetail::Pull(Box::default());
    host.say(Frame::Res { id: first, answer: Answer::Ok(serde_json::json!({ "acted": pull })) });
    let heard = host.hears();
    assert!(matches!(&heard, Update::GitHubActed { on, done: Ok(Some(_)) } if *on == item(1)), "{heard:?}");
    // An older host does not tell how it is now.
    host.say(Frame::Res { id: third, answer: Answer::Ok(serde_json::json!({ "head_sha": "abc" })) });
    let heard = host.hears();
    assert!(matches!(&heard, Update::GitHubActed { on, done: Ok(None) } if *on == item(3)), "{heard:?}");
    host.end();
}

#[test]
fn a_list_of_pull_requests_is_told_with_what_it_was_asked_for() {
    let mut host = Played::begin("forge-lists");
    let list_of = |query: &str| Call::GitHubList {
        exclude_github: false,
        project: None,
        kind: GitHubKind::PullRequest,
        state: "open".into(),
        query: query.into(),
        author: None,
    };
    let mut ask = |query| {
        assert!(host.client.ask(list_of(query)));
        let Ok(Frame::Req { id, .. }) = next(&mut host.asks, &mut host.reader) else { panic!("it asked nothing") };
        id
    };
    let (first, second) = (ask("first"), ask("second"));

    host.say(Frame::Res { id: second, answer: Answer::Ok(serde_json::json!({ "list": {} })) });
    let heard = host.hears();
    assert!(matches!(&heard, Update::GitHubList { asked, list: Ok(_) } if **asked == list_of("second")), "{heard:?}");
    host.say(Frame::Res { id: first, answer: Answer::Error("no".into()) });
    let heard = host.hears();
    assert!(
        matches!(&heard, Update::GitHubList { asked, list: Err(why) } if **asked == list_of("first") && why == "no"),
        "{heard:?}"
    );
    host.end();
}

#[test]
fn an_answer_the_host_refuses_names_the_request_it_was_for() {
    let mut host = Played::begin("answers");
    let (session, request) = (SessionId("w1".into()), "ask-1".to_owned());
    let choose = Call::Choose {
        session: session.clone(),
        request: request.clone(),
        choice: "no".into(),
        override_agent: None,
        override_chosen: Vec::new(),
    };
    let reply = Call::Reply { session: session.clone(), request: request.clone(), answers: Vec::new() };
    for call in [choose, reply] {
        let heard = host.answers(call, Answer::Error("too late".into()));
        assert!(
            matches!(&heard, Update::AnswerRefused { session: of, request: asked, why }
                if *of == session && *asked == request && why == "too late"),
            "{heard:?}"
        );
    }
    host.end();
}

#[test]
fn how_a_sessions_repositories_stand_never_opens_that_session() {
    let mut host = Played::begin("git-acts");
    let session = SessionId("w1".into());
    let status = || Call::GitStatus { session: SessionId("w1".into()) };
    let push = || Call::GitAct { session: SessionId("w1".into()), at: 0, act: icebow_proto::GitAct::Push };
    let stands = || Answer::Ok(serde_json::json!({ "session": "w1", "checkouts": [{ "at": 0, "name": "tides" }] }));

    // The first thing heard is what it is: nothing began, and nothing is to be shown.
    let heard = host.answers(status(), stands());
    assert!(matches!(heard, Update::Checkouts { session: of, checkouts } if of == session && checkouts.len() == 1));
    let heard = host.answers(push(), stands());
    assert!(matches!(heard, Update::GitActed { session: of, done: Ok(all) } if of == session && all.len() == 1));
    let read = Call::TeamRead { session: session.clone(), since_post: None };
    let heard = host.answers(read, Answer::Error("busy".into()));
    assert!(matches!(heard, Update::TeamReadFailed { root, why } if root == session && why == "busy"));
    let heard = host.answers(push(), Answer::Error("git said: no".into()));
    assert!(matches!(heard, Update::GitActed { session: of, done: Err(why) } if of == session && why.contains("no")));

    // One it looked for by itself that failed is not news to the person.
    assert!(host.client.ask(status()));
    let Ok(Frame::Req { id, .. }) = next(&mut host.asks, &mut host.reader) else { panic!("it asked nothing") };
    host.say(Frame::Res { id, answer: Answer::Error("gone".into()) });
    let heard = host.answers(status(), stands());
    assert!(matches!(heard, Update::Checkouts { .. }), "{heard:?}");
    host.end();
}

#[test]
fn evicted_unwatched_session_clears_cursor_so_rewatch_does_not_lose_history() {
    let shared = test_shared();
    let s = SessionId("w-evicted".into());
    shared.watched.lock().unwrap().push(s.clone());
    let mut keeper = Keeper {
        host: Host::Here(PathBuf::from("/tmp/icebow-evict-test")),
        subscribe: SubscribeMode::Full,
        shared: Arc::clone(&shared),
        hear: Arc::new(Mutex::new(Box::new(|_| {}))),
        sessions: Sessions::default(),
        timelines: HashMap::new(),
        dialed: None,
        watchdog: WatchdogConfig::for_host(&Host::Here(PathBuf::from("/tmp/icebow-evict-test"))),
        subscribe_synced: None,
        last_link: None,
    };
    keeper
        .take(Frame::Item {
            session: s.clone(),
            seq: Seq(5),
            at: 1_000,
            item: Item::Note { text: "earlier step".into() },
        })
        .unwrap();
    assert_eq!(shared.cursors.lock().unwrap().get(&s).copied(), Some(Seq(5)));

    // Evict from `watched` (e.g. LRU cap reached), then receive a trailing frame for `s`.
    shared.watched.lock().unwrap().clear();
    keeper
        .take(Frame::Item {
            session: s.clone(),
            seq: Seq(6),
            at: 2_000,
            item: Item::Note { text: "after eviction".into() },
        })
        .unwrap();
    assert!(!keeper.timelines.contains_key(&s));
    assert_eq!(
        shared.cursors.lock().unwrap().get(&s).copied(),
        None,
        "cursor must be cleared when timelines drops an unwatched session so re-watch replays 1..=N"
    );
}

#[test]
fn look_again_within_hangs_up_wedged_connection_when_send_queue_is_full() {
    let shared = test_shared();
    let (tx, _rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(1);
    tx.try_send(vec![1]).unwrap(); // Fill channel completely to simulate wedged TCP writer
    let hung_up = Arc::new(AtomicBool::new(false));
    let hung_up_flag = Arc::clone(&hung_up);
    *shared.out.lock().unwrap() = Some(Out {
        send: Some(tx),
        hang_up: Arc::new(move || {
            hung_up_flag.store(true, Ordering::SeqCst);
        }),
    });
    shared.look_again_within(Duration::from_millis(40));
    assert!(
        hung_up.load(Ordering::SeqCst),
        "look_again_within must hang up a wedged connection even when the outgoing sync_channel is full"
    );
}

#[test]
fn read_file_correlates_by_request_id_for_worktree_remap_and_drops_superseded_replies() {
    let mut host = Played::begin("read-file");
    let session = SessionId("w-wt".into());
    assert!(host.client.ask(Call::ReadFile { session: session.clone(), path: "/repo/src/lib.rs".into() }));
    let Ok(Frame::Req { id: first_id, .. }) = next(&mut host.asks, &mut host.reader) else {
        panic!("expected first ReadFile request");
    };

    // A second request supersedes the first before the first answers.
    assert!(host.client.ask(Call::ReadFile { session: session.clone(), path: "/repo/src/main.rs#L12".into() }));
    let Ok(Frame::Req { id: second_id, .. }) = next(&mut host.asks, &mut host.reader) else {
        panic!("expected second ReadFile request");
    };

    // The daemon answers the second request with a remapped worktree path, then answers the stale
    // first request out of order.
    let make_res = |path: &str, name: &str| {
        Answer::Ok(serde_json::json!({
            "of": "w-wt",
            "file": {
                "path": path,
                "name": name,
                "text": "fn main() {}",
                "markdown": false,
                "language": "rust",
                "cut": false,
                "can_open": true,
                "can_edit": true,
                "bytes": 12,
                "binary": false,
                "download": ""
            }
        }))
    };
    host.say(Frame::Res {
        id: second_id,
        answer: make_res("/Users/ada/.icebow/worktrees/w-wt/repo/src/main.rs", "main.rs"),
    });
    host.say(Frame::Res {
        id: first_id,
        answer: make_res("/Users/ada/.icebow/worktrees/w-wt/repo/src/lib.rs", "lib.rs"),
    });

    let heard = host.hears();
    match heard {
        Update::FileRead { session: of, requested, file, .. } => {
            assert_eq!(of, session);
            assert_eq!(requested.as_deref(), Some("/repo/src/main.rs#L12"));
            assert_eq!(file.path, "/Users/ada/.icebow/worktrees/w-wt/repo/src/main.rs");
        }
        other => panic!("expected correlated FileRead, got {other:?}"),
    }
    // Verify the superseded first_id reply was dropped instead of emitted after the second reply.
    assert!(
        host.updates.recv_timeout(Duration::from_millis(120)).is_err(),
        "superseded ReadFile reply must be dropped by icebow-client"
    );
    host.end();
}

#[test]
fn light_subscription_tracks_started_session_across_shell_gaps() {
    let (mut peer_read, client_write) = std::io::pipe().unwrap();
    let (client_read, mut peer_write) = std::io::pipe().unwrap();
    let host = Host::Here(PathBuf::from("/tmp/icebow-light-gap-test"));
    let shared = test_shared();
    let client = Client { host: host.clone(), shared: Arc::clone(&shared) };
    let (updates_tx, updates_rx) = mpsc::channel();

    let mut keeper = Keeper {
        host,
        subscribe: SubscribeMode::Light { session: None },
        shared,
        hear: Arc::new(Mutex::new(Box::new(move |event| {
            let _ = updates_tx.send(event);
        }))),
        sessions: Sessions::default(),
        timelines: HashMap::new(),
        dialed: None,
        watchdog: WatchdogConfig::default(),
        subscribe_synced: None,
        last_link: None,
    };

    let runner = std::thread::spawn(move || {
        let line =
            Line { read: Box::new(client_read), write: Box::new(client_write), hang_up: Box::new(|| {}), way: None };
        let _ = keeper.run_line(line);
    });

    let (reqs_tx, reqs_rx) = mpsc::channel();
    let reader_thread = std::thread::spawn(move || {
        let mut reader = Reader::default();
        while let Ok(frame) = next(&mut peer_read, &mut reader) {
            if reqs_tx.send(frame).is_err() {
                break;
            }
        }
    });
    let send = |out: &mut std::io::PipeWriter, frame: &Frame| {
        let wire = try_encode_wire(&serde_json::to_value(frame).unwrap(), false).unwrap();
        out.write_all(&wire).unwrap();
    };
    let next_req = || match reqs_rx.recv_timeout(Duration::from_secs(2)) {
        Ok(Frame::Req { id, call }) => (id, call),
        other => panic!("expected request frame, got {other:?}"),
    };

    assert!(matches!(reqs_rx.recv_timeout(Duration::from_secs(2)), Ok(Frame::Hello(_))));
    let ours = Hello::ours("test").with(icebow_proto::Feature::LightErrand, true);
    send(&mut peer_write, &Frame::Hello(ours));

    let (sub_id, sub_call) = next_req();
    assert_eq!(sub_call, Call::SubscribeLight { session: None });
    send(&mut peer_write, &Frame::Event(Event::Snapshot { seq: Seq(1), sessions: Vec::new(), projects: Vec::new() }));
    send(&mut peer_write, &Frame::Res { id: sub_id, answer: Answer::Ok(serde_json::Value::Null) });

    // Start a session via `ask(Call::Send)` as `errand::follow` does.
    assert!(client.ask(Call::Send(icebow_proto::Saying { text: "Please note it".into(), ..Default::default() })));
    let (send_id, send_call) = next_req();
    assert!(matches!(send_call, Call::Send(_)));
    let child = SessionId("w-child".into());
    send(
        &mut peer_write,
        &Frame::Res { id: send_id, answer: Answer::Ok(serde_json::json!({ "session": child.0, "turn": 1 })) },
    );

    // Starting the session must both watch its timeline and narrow SubscribeLight to `Some(child)`.
    let mut saw_watch = false;
    let mut narrowed_id = None;
    for _ in 0..2 {
        let (id, call) = next_req();
        match call {
            Call::Watch { session, .. } if session == child => saw_watch = true,
            Call::SubscribeLight { session } => {
                assert_eq!(session, Some(child.clone()), "light subscription must narrow to the started session");
                narrowed_id = Some(id);
            }
            other => panic!("unexpected call after starting session: {other:?}"),
        }
    }
    assert!(saw_watch && narrowed_id.is_some());
    send(&mut peer_write, &Frame::Event(Event::Snapshot { seq: Seq(2), sessions: Vec::new(), projects: Vec::new() }));
    send(&mut peer_write, &Frame::Res { id: narrowed_id.unwrap(), answer: Answer::Ok(serde_json::Value::Null) });

    // A later sequence gap must re-request `Some(child)`, not `None`.
    send(&mut peer_write, &Frame::Event(Event::Devices { seq: Seq(4), devices: Vec::new() }));
    let (_, gap_call) = next_req();
    assert_eq!(gap_call, Call::SubscribeLight { session: Some(child) });

    client.close();
    drop(peer_write);
    drop(updates_rx);
    runner.join().unwrap();
    reader_thread.join().unwrap();
}
