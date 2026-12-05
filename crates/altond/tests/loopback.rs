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
