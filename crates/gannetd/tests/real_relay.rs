#![cfg(unix)]

mod common;

#[test]
#[ignore = "talks to iroh's public relays: pass --ignored"]
fn a_device_that_knows_only_the_hosts_relay_pairs_and_works() {
    let relay = common::a_far_phone_pairs_and_works("relay", gannet_link::Relays::Public);
    eprintln!("through {relay}");
}
