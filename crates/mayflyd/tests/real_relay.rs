//! A device on another network, through iroh's public relays. Not part of `make test`: it talks
//! to servers run by iroh's makers, which learn this machine's address and two keys made for
//! the test. The same through a relay of one's own, started beside the test, is in `link.rs`
//! and runs every time.
//!
//!     cargo test -p mayflyd --test real_relay -- --ignored --nocapture
#![cfg(unix)]

mod common;

#[test]
#[ignore = "talks to iroh's public relays: pass --ignored"]
fn a_device_that_knows_only_the_hosts_relay_pairs_and_works() {
    let relay = common::a_far_phone_pairs_and_works("relay", mayfly_link::Relays::Public);
    eprintln!("through {relay}");
}
