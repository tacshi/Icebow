mod common;

use std::{
    path::Path,
    sync::mpsc::channel,
    time::{Duration, Instant},
};

use alton_client::{Client, Host, Link, Update};
use alton_proto::{Call, Computer, HostId};
use altond::{Config, Running};
use common::{home, until, until_within};

fn linked_host(dir: &Path) -> Running {
    altond::start(Config {
        home: dir.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap()
}

fn invite_long(dir: &Path) -> String {
    let (own, updates) = common::device(dir);
    common::connected(&updates);
    assert!(own.ask(Call::Invite {}));
    let long = until(&updates, |update| match update {
        Update::Invited(inv) => Some(inv.long.to_text()),
        _ => None,
    });
    drop(own);
    long
}

fn computers_from_remote(client: &Client, updates: &std::sync::mpsc::Receiver<Update>) -> Vec<Computer> {
    assert!(client.ask(Call::Computers {}));
    until(updates, |update| match update {
        Update::Computers(list) => Some(list.clone()),
        _ => None,
    })
}

fn pair_two_hosts(mac_dir: &Path, pc_dir: &Path) {
    let pc_ticket = invite_long(pc_dir);
    let joined = alton_client::join(mac_dir, &pc_ticket, "RockyMac", true).expect("Mac joins PC");
    assert!(!joined.pending);
}

#[test]
fn iphone_paired_only_to_mac_can_revouch_pending_peer_and_wakes_immediately_when_pc_returns() {
    let mac_dir = home("trans-mac");
    let pc_dir = home("trans-pc");
    let phone_dir = home("trans-iphone");
    std::fs::create_dir_all(&phone_dir).unwrap();

    let mac = linked_host(&mac_dir);
    let pc = linked_host(&pc_dir);
    pair_two_hosts(&mac_dir, &pc_dir);
    let pc_id = alton_link::own_host(&pc_dir).expect("PC host id");

    // Pair iPhone ONLY to Mac (mobile/client-only).
    let mac_ticket = invite_long(&mac_dir);
    let (phone_mac, mac_updates) = {
        let (tx, rx) = channel();
        let client = Client::connect(
            Host::Linked { home: phone_dir.clone(), code: Some(mac_ticket), name: "iPhone".into() },
            move |u| {
                let _ = tx.send(u);
            },
        );
        (client, rx)
    };
    common::connected(&mac_updates);

    let computers = computers_from_remote(&phone_mac, &mac_updates);
    let pc_computer = computers.into_iter().find(|c| c.id == pc_id).expect("Mac lists PC");

    // Take PC offline so Mac queues a pending vouch when iPhone introduces itself.
    drop(pc);

    let via_mac = Host::Linked { home: phone_dir.clone(), code: None, name: "iPhone".into() };
    let joined = alton_client::introduce(&phone_dir, &via_mac, &pc_computer, "iPhone", false)
        .expect("introduce queues pending vouch while PC is offline");
    assert!(joined.pending, "expected queued pending vouch while PC is offline");
    let pc_folder = alton_link::other(&phone_dir, &pc_id);
    assert!(alton_link::paired(&pc_folder), "iPhone must keep PC folder while awaiting vouch");

    // Bring PC back online and let PC reconnect to Mac (simulating Mac <-> PC seeing each other).
    // Mac's `vouch_later` is currently sleeping for 15s (`VOUCH_AGAIN`); when PC reconnects to Mac,
    // `present()` must wake `vouch_later` immediately so iPhone connects within a few seconds.
    let pc = linked_host(&pc_dir);
    let pc_to_mac_folder = alton_link::other(&pc_dir, &alton_link::own_host(&mac_dir).unwrap());
    let (pc_mac_client, pc_mac_updates) = {
        let (tx, rx) = channel();
        let client =
            Client::connect(Host::Linked { home: pc_to_mac_folder, code: None, name: "ROCKYPC".into() }, move |u| {
                let _ = tx.send(u);
            });
        (client, rx)
    };
    common::connected(&pc_mac_updates);

    let woke_at = Instant::now();
    let (phone_pc, pc_updates) = {
        let (tx, rx) = channel();
        let client =
            Client::connect(Host::Linked { home: pc_folder.clone(), code: None, name: "iPhone".into() }, move |u| {
                let _ = tx.send(u);
            });
        (client, rx)
    };
    until_within(&pc_updates, Duration::from_secs(6), |u| (*u == Update::Link(Link::Connected)).then_some(()));
    assert!(
        woke_at.elapsed() < Duration::from_secs(6),
        "vouch_later should wake immediately when PC reconnects, took {:?}",
        woke_at.elapsed()
    );

    // Also test re-vouching a folder that still has `awaiting_vouch: true` (e.g. if voucher lost
    // its pending queue before PC accepted): `introduce` must re-submit the existing device key
    // instead of failing with "This device already sees that computer."
    drop(phone_pc);
    let pc_folder2 = home("trans-iphone-revouch");
    std::fs::create_dir_all(&pc_folder2).unwrap();
    let mac_ticket2 = invite_long(&mac_dir);
    let (phone2_mac, phone2_updates) = {
        let (tx, rx) = channel();
        let client = Client::connect(
            Host::Linked { home: pc_folder2.clone(), code: Some(mac_ticket2), name: "iPhone2".into() },
            move |u| {
                let _ = tx.send(u);
            },
        );
        (client, rx)
    };
    common::connected(&phone2_updates);
    let pending_folder = alton_link::other(&pc_folder2, &pc_id);
    alton_link::keep_pending_vouch(&pending_folder, &pc_id, &pc_computer.reach, "ROCKYPC").unwrap();
    let via_mac2 = Host::Linked { home: pc_folder2.clone(), code: None, name: "iPhone2".into() };
    let revouched = alton_client::introduce(&pc_folder2, &via_mac2, &pc_computer, "iPhone2", false)
        .expect("re-introducing an awaiting_vouch folder must succeed");
    assert!(!revouched.pending);

    // Also test introducing over the ALREADY-CONNECTED `Client::asker()` (zero secondary cold dial),
    // including when the advertised `Computer.reach` is stale (Mac returns fresh reach from its own
    // paired PC folder after `vouch::deliver` succeeds, and `!hosts` returns immediately without
    // blocking on a duplicate `reached()` client).
    let phone3_dir = home("trans-iphone-asker");
    std::fs::create_dir_all(&phone3_dir).unwrap();
    let mac_ticket3 = invite_long(&mac_dir);
    let (phone3_mac, phone3_updates) = {
        let (tx, rx) = channel();
        let client = Client::connect(
            Host::Linked { home: phone3_dir.clone(), code: Some(mac_ticket3), name: "iPhone3".into() },
            move |u| {
                let _ = tx.send(u);
            },
        );
        (client, rx)
    };
    common::connected(&phone3_updates);
    let stale_pc = Computer { reach: vec!["127.0.0.1:9".to_owned()], ..pc_computer.clone() };
    let asker = phone3_mac.asker();
    let started = Instant::now();
    let joined3 = alton_client::introduce_via(&phone3_dir, &asker, &stale_pc, "iPhone3", false)
        .expect("introduce_via succeeds over live client connection");
    assert!(!joined3.pending);
    assert!(started.elapsed() < Duration::from_secs(5), "mobile introduce_via must return quickly");
    let pc_folder3 = alton_link::other(&phone3_dir, &pc_id);
    assert!(alton_link::paired(&pc_folder3));
    assert_ne!(
        alton_link::reach_of(&pc_folder3),
        vec!["127.0.0.1:9".to_owned()],
        "Mac must return fresh PC reach so iPhone replaces stale reach immediately"
    );
    let (phone3_pc, pc3_updates) = {
        let (tx, rx) = channel();
        let client = Client::connect(Host::Linked { home: pc_folder3, code: None, name: "iPhone3".into() }, move |u| {
            let _ = tx.send(u);
        });
        (client, rx)
    };
    until_within(&pc3_updates, Duration::from_secs(6), |u| (*u == Update::Link(Link::Connected)).then_some(()));

    drop(phone3_pc);
    drop(phone3_mac);
    drop(phone2_mac);
    drop(pc_mac_client);
    drop(phone_mac);
    drop(pc);
    drop(mac);
    let _ = std::fs::remove_dir_all(&mac_dir);
    let _ = std::fs::remove_dir_all(&pc_dir);
    let _ = std::fs::remove_dir_all(&phone_dir);
    let _ = std::fs::remove_dir_all(&pc_folder2);
    let _ = std::fs::remove_dir_all(&phone3_dir);
}

#[test]
fn pairing_join_repairs_missing_screen_file_so_vouching_works() {
    let mac_dir = home("screen-repair-mac");
    let pc_dir = home("screen-repair-pc");
    let mac = linked_host(&mac_dir);
    let pc = linked_host(&pc_dir);

    let mac_id = alton_link::own_host(&mac_dir).unwrap();
    let pc_id = alton_link::own_host(&pc_dir).unwrap();

    // Simulate a broken half-paired state on PC: PC has `hosts/<mac_id>/host.json` without `screen`.
    let pc_mac_folder = alton_link::other(&pc_dir, &mac_id);
    let mac_reach = {
        let (own, updates) = common::device(&mac_dir);
        common::connected(&updates);
        assert!(own.ask(Call::Reach {}));
        until(&updates, |u| match u {
            Update::Reach { reach, .. } => Some(reach.clone()),
            _ => None,
        })
    };
    alton_link::pair_with(&pc_mac_folder, &mac_id, &mac_reach, "RockyMac").unwrap();
    assert!(alton_link::screen_of(&pc_mac_folder).is_none());

    // Now Mac freshly pairs with PC using PC's invite code: `Call::Join` must repair PC's missing
    // `screen` file instead of failing with "That computer is already paired with this host."
    let pc_ticket = invite_long(&pc_dir);
    let joined =
        alton_client::join(&mac_dir, &pc_ticket, "RockyMac", true).expect("fresh join must repair missing screen file");
    assert!(!joined.pending);
    assert!(
        alton_link::screen_of(&pc_mac_folder).is_some(),
        "PC must now record Mac's screen key so Mac can vouch for iPhone"
    );
    let _ = HostId(pc_id.0);

    drop(pc);
    drop(mac);
    let _ = std::fs::remove_dir_all(&mac_dir);
    let _ = std::fs::remove_dir_all(&pc_dir);
}
