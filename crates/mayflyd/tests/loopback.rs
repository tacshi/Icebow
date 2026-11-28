//! A host whose own screen reaches it on loopback: what a machine with no local sockets uses
//! (Windows). This file has one test, since it asks for loopback through the environment, which
//! the whole process shares.

mod common;

use common::{Person, connected, device, home, works_when};
use mayfly_proto::WorkState;

#[test]
fn a_host_on_loopback_is_a_host_like_any_other() {
    // SAFETY: nothing else runs in this process while the environment is written.
    unsafe { std::env::set_var("MAYFLY_LOCAL", "loopback") };
    let home = home("loopback");
    let host = common::host(&home, 0);
    assert!(home.join("mayflyd.local").is_file());
    assert!(!home.join("mayflyd.sock").exists());
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.send("Look around", &[], None, None));
    let done = works_when(&updates, |works| works.first().is_some_and(|work| work.state == WorkState::Done));
    assert_eq!(done[0].title, "Look around");
    // With the host gone its door is shut, and the device says there is no host here.
    drop(host);
    common::link_when(&updates, mayfly_client::Link::NoHost);
}
