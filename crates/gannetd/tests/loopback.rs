mod common;

use common::{Person, connected, device, home, sessions_when};
use gannet_proto::SessionState;

#[test]
fn a_host_on_loopback_is_a_host_like_any_other() {
    unsafe { std::env::set_var("GANNET_LOCAL", "loopback") };
    let home = home("loopback");
    let host = common::host(&home, 0);
    assert!(home.join("gannetd.local").is_file());
    assert!(!home.join("gannetd.sock").exists());
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.send("Look around", &[], None, None));
    let done =
        sessions_when(&updates, |sessions| sessions.first().is_some_and(|session| session.state == SessionState::Done));
    assert_eq!(done[0].title, "Look around");
    drop(host);
    common::link_when(&updates, gannet_client::Link::NoHost);
}
