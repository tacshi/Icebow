//! A host whose own screen reaches it on loopback: what a machine with no local sockets uses
//! (Windows). This file has one test, since it asks for loopback through the environment, which
//! the whole process shares.

mod common;

use common::{Person, connected, device, home, sessions_when};
use tern_proto::SessionState;

#[test]
fn a_host_on_loopback_is_a_host_like_any_other() {
    // SAFETY: nothing else runs in this process while the environment is written.
    unsafe { std::env::set_var("TERN_LOCAL", "loopback") };
    let home = home("loopback");
    let host = common::host(&home, 0);
    assert!(home.join("ternd.local").is_file());
    assert!(!home.join("ternd.sock").exists());
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.send("Look around", &[], None, None));
    let done =
        sessions_when(&updates, |sessions| sessions.first().is_some_and(|session| session.state == SessionState::Done));
    assert_eq!(done[0].title, "Look around");
    // With the host gone its door is shut, and the device says there is no host here.
    drop(host);
    common::link_when(&updates, tern_client::Link::NoHost);
}
