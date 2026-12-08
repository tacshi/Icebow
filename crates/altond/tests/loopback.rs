mod common;

use alton_proto::SessionState;
use common::{Person, connected, device, home, sessions_when};

#[test]
fn a_host_on_loopback_is_a_host_like_any_other() {
    unsafe { std::env::set_var("ALTON_LOCAL", "loopback") };
    let home = home("loopback");
    let host = common::host(&home, 0);
    assert!(home.join("altond.local").is_file());
    assert!(!home.join("altond.sock").exists());
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.send("Look around", &[], None, None));
    let done =
        sessions_when(&updates, |sessions| sessions.first().is_some_and(|session| session.state == SessionState::Done));
    assert_eq!(done[0].title, "Look around");
    drop(host);
    common::link_when(&updates, alton_client::Link::NoHost);
}

#[test]
fn killing_old_daemon_and_restarting_via_altond_start_recovers_stale_loopback_cleanly() {
    use std::process::{Command, Stdio};

    unsafe { std::env::set_var("ALTON_LOCAL", "loopback") };
    let home = home("loopback-restart");
    let bin = env!("CARGO_BIN_EXE_altond");

    let mut old = Command::new(bin)
        .arg("serve")
        .env("ALTON_HOME", &home)
        .env("ALTON_LOCAL", "loopback")
        .env("ALTON_RELAY", "off")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn initial altond serve");

    let (own, updates) = device(&home);
    connected(&updates);
    assert!(home.join("altond.local").is_file());

    // Simulate force-killing the old process (leaving stale altond.local + altond.pid behind).
    let _ = old.kill();
    let _ = old.wait();
    common::link_when(&updates, alton_client::Link::NoHost);
    assert!(home.join("altond.local").is_file(), "killed daemon leaves stale altond.local on disk");

    // Restarting via `altond start` (what the app runs on startup/retry) must replace stale
    // altond.local atomically, wait until serving, and reconnect the app cleanly.
    let started = Command::new(bin)
        .arg("start")
        .env("ALTON_HOME", &home)
        .env("ALTON_LOCAL", "loopback")
        .env("ALTON_RELAY", "off")
        .output()
        .expect("run altond start");
    assert!(
        started.status.success(),
        "altond start failed: stdout={} stderr={}",
        String::from_utf8_lossy(&started.stdout),
        String::from_utf8_lossy(&started.stderr)
    );
    assert!(alton_link::reach_locally(&home).is_ok(), "host must already be reachable when altond start exits");
    connected(&updates);

    drop(own);
    let stopped = Command::new(bin)
        .arg("stop")
        .env("ALTON_HOME", &home)
        .env("ALTON_LOCAL", "loopback")
        .output()
        .expect("run altond stop");
    assert!(stopped.status.success());
    let _ = std::fs::remove_dir_all(&home);
}
