mod common;

use common::{Person, connected, device, home, sessions_when};
use icebow_proto::SessionState;

#[test]
fn a_host_on_loopback_is_a_host_like_any_other() {
    unsafe { std::env::set_var("ICEBOW_LOCAL", "loopback") };
    let home = home("loopback");
    let host = common::host(&home, 0);
    assert!(home.join("icebowd.local").is_file());
    assert!(!home.join("icebowd.sock").exists());
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.send("Look around", &[], None, None));
    let done =
        sessions_when(&updates, |sessions| sessions.first().is_some_and(|session| session.state == SessionState::Done));
    assert_eq!(done[0].title, "Look around");
    drop(host);
    common::link_when(&updates, icebow_client::Link::NoHost);
}

#[test]
fn killing_old_daemon_and_restarting_via_icebowd_start_recovers_stale_loopback_cleanly() {
    use std::process::{Command, Stdio};

    unsafe { std::env::set_var("ICEBOW_LOCAL", "loopback") };
    let home = home("loopback-restart");
    let bin = env!("CARGO_BIN_EXE_icebowd");

    let mut old = Command::new(bin)
        .arg("serve")
        .env("ICEBOW_HOME", &home)
        .env("ICEBOW_LOCAL", "loopback")
        .env("ICEBOW_RELAY", "off")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn initial icebowd serve");

    let (own, updates) = device(&home);
    connected(&updates);
    assert!(home.join("icebowd.local").is_file());

    // Simulate force-killing the old process (leaving stale icebowd.local + icebowd.pid behind).
    let _ = old.kill();
    let _ = old.wait();
    common::link_when(&updates, icebow_client::Link::NoHost);
    assert!(home.join("icebowd.local").is_file(), "killed daemon leaves stale icebowd.local on disk");

    // Restarting via `icebowd start` (what the app runs on startup/retry) must replace stale
    // icebowd.local atomically, wait until serving, and reconnect the app cleanly.
    let started = Command::new(bin)
        .arg("start")
        .env("ICEBOW_HOME", &home)
        .env("ICEBOW_LOCAL", "loopback")
        .env("ICEBOW_RELAY", "off")
        .output()
        .expect("run icebowd start");
    assert!(
        started.status.success(),
        "icebowd start failed: stdout={} stderr={}",
        String::from_utf8_lossy(&started.stdout),
        String::from_utf8_lossy(&started.stderr)
    );
    assert!(icebow_link::reach_locally(&home).is_ok(), "host must already be reachable when icebowd start exits");
    connected(&updates);

    drop(own);
    let stopped = Command::new(bin)
        .arg("stop")
        .env("ICEBOW_HOME", &home)
        .env("ICEBOW_LOCAL", "loopback")
        .output()
        .expect("run icebowd stop");
    assert!(stopped.status.success());
    let _ = std::fs::remove_dir_all(&home);
}
