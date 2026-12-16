mod common;

use std::{
    path::Path,
    sync::mpsc::channel,
    time::{Duration, Instant},
};

use common::{home, until, until_within};
use icebow_client::{Client, Host, Link, Update};
use icebow_proto::{Call, Computer, HostId};
use icebowd::{Config, Running};

fn linked_host(dir: &Path) -> Running {
    icebowd::start(Config {
        home: dir.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(icebow_link::Relays::Off),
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
    let joined = icebow_client::join(mac_dir, &pc_ticket, "RockyMac", true).expect("Mac joins PC");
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
    let pc_id = icebow_link::own_host(&pc_dir).expect("PC host id");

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
    let joined = icebow_client::introduce(&phone_dir, &via_mac, &pc_computer, "iPhone", false)
        .expect("introduce queues pending vouch while PC is offline");
    assert!(joined.pending, "expected queued pending vouch while PC is offline");
    let pc_folder = icebow_link::other(&phone_dir, &pc_id);
    assert!(icebow_link::paired(&pc_folder), "iPhone must keep PC folder while awaiting vouch");

    // Bring PC back online and let PC reconnect to Mac (simulating Mac <-> PC seeing each other).
    // Mac's `vouch_later` is currently sleeping for 15s (`VOUCH_AGAIN`); when PC reconnects to Mac,
    // `present()` must wake `vouch_later` immediately so iPhone connects within a few seconds.
    let pc = linked_host(&pc_dir);
    let pc_to_mac_folder = icebow_link::other(&pc_dir, &icebow_link::own_host(&mac_dir).unwrap());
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
    let pending_folder = icebow_link::other(&pc_folder2, &pc_id);
    icebow_link::keep_pending_vouch(&pending_folder, &pc_id, &pc_computer.reach, "ROCKYPC").unwrap();
    let via_mac2 = Host::Linked { home: pc_folder2.clone(), code: None, name: "iPhone2".into() };
    let revouched = icebow_client::introduce(&pc_folder2, &via_mac2, &pc_computer, "iPhone2", false)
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
    let joined3 = icebow_client::introduce_via(&phone3_dir, &asker, &stale_pc, "iPhone3", false)
        .expect("introduce_via succeeds over live client connection");
    assert!(!joined3.pending);
    assert!(started.elapsed() < Duration::from_secs(5), "mobile introduce_via must return quickly");
    let pc_folder3 = icebow_link::other(&phone3_dir, &pc_id);
    assert!(icebow_link::paired(&pc_folder3));
    assert_ne!(
        icebow_link::reach_of(&pc_folder3),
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

    let mac_id = icebow_link::own_host(&mac_dir).unwrap();
    let pc_id = icebow_link::own_host(&pc_dir).unwrap();

    // Simulate a broken half-paired state on PC: PC has `hosts/<mac_id>/host.json` without `screen`.
    let pc_mac_folder = icebow_link::other(&pc_dir, &mac_id);
    let mac_reach = {
        let (own, updates) = common::device(&mac_dir);
        common::connected(&updates);
        assert!(own.ask(Call::Reach {}));
        until(&updates, |u| match u {
            Update::Reach { reach, .. } => Some(reach.clone()),
            _ => None,
        })
    };
    icebow_link::pair_with(&pc_mac_folder, &mac_id, &mac_reach, "RockyMac").unwrap();
    assert!(icebow_link::screen_of(&pc_mac_folder).is_none());

    // Now Mac freshly pairs with PC using PC's invite code: `Call::Join` must repair PC's missing
    // `screen` file instead of failing with "That computer is already paired with this host."
    let pc_ticket = invite_long(&pc_dir);
    let joined = icebow_client::join(&mac_dir, &pc_ticket, "RockyMac", true)
        .expect("fresh join must repair missing screen file");
    assert!(!joined.pending);
    assert!(
        icebow_link::screen_of(&pc_mac_folder).is_some(),
        "PC must now record Mac's screen key so Mac can vouch for iPhone"
    );
    let _ = HostId(pc_id.0);

    drop(pc);
    drop(mac);
    let _ = std::fs::remove_dir_all(&mac_dir);
    let _ = std::fs::remove_dir_all(&pc_dir);
}

#[test]
fn paired_computer_remains_reachable_over_reverse_peer_link_when_inbound_reach_is_blocked() {
    let mac_dir = home("reverse-link-mac");
    let pc_dir = home("reverse-link-pc");
    let phone_dir = home("reverse-link-iphone");
    std::fs::create_dir_all(&phone_dir).unwrap();

    let mac = linked_host(&mac_dir);
    let pc = linked_host(&pc_dir);
    pair_two_hosts(&mac_dir, &pc_dir);

    let pc_id = icebow_link::own_host(&pc_dir).expect("PC host id");
    let mac_to_pc = icebow_link::other(&mac_dir, &pc_id);

    // Simulate "PC can see Mac, Mac cannot see PC": overwrite Mac's stored reach for PC with an
    // unreachable closed port while PC retains Mac's live reach and runs headless `icebowd`.
    icebow_link::keep_reach(&mac_to_pc, &pc_id, &["127.0.0.1:9".to_owned()]);
    assert_eq!(icebow_link::reach_of(&mac_to_pc), vec!["127.0.0.1:9".to_owned()]);

    // Wait for PC's `maintain_peer_links` to establish the `Open::Reverse` bidirectional link to
    // Mac so Mac reports PC's device as `here: true` even with zero UI client open on PC.
    let (mac_local, mac_local_updates) = common::device(&mac_dir);
    common::connected(&mac_local_updates);
    common::eventually(|| {
        assert!(mac_local.ask(Call::Devices {}));
        until_within(&mac_local_updates, Duration::from_secs(2), |u| match u {
            Update::Devices(devs) => Some(devs.iter().any(|d| d.here)),
            _ => None,
        })
        .then_some(())
    });

    // 1) One-shot daemon/client RPCs from Mac to PC succeed immediately over the local daemon's
    // reverse peer bridge despite `mac_to_pc` having unreachable `["127.0.0.1:9"]` reach.
    let linked_pc_host = Host::Linked { home: mac_to_pc.clone(), code: None, name: "RockyMac".into() };
    let started = Instant::now();
    let settings =
        icebow_client::ask(&linked_pc_host, Call::Settings {}).expect("Settings succeeds over reverse peer link");
    assert!(started.elapsed() < Duration::from_secs(2), "reverse bridge ask_once took {:?}", started.elapsed());
    assert!(settings.is_object(), "expected Settings JSON object, got {settings}");

    // 2) Mac's persistent UI `Client::connect` to `hosts/<pc>` ALSO connects over `icebowd`'s
    // reverse peer bridge once primary dial times out its head-start against `127.0.0.1:9`.
    let (mac_ui_to_pc, mac_ui_pc_updates) = {
        let (tx, rx) = channel();
        let client = Client::connect(linked_pc_host, move |u| {
            let _ = tx.send(u);
        });
        (client, rx)
    };
    until_within(&mac_ui_pc_updates, Duration::from_secs(8), |u| (*u == Update::Link(Link::Connected)).then_some(()));

    // 3) An iPhone paired ONLY to Mac can still introduce itself to PC because Mac delivers
    // `Call::Vouch` to PC over the reverse peer link!
    let mac_ticket = invite_long(&mac_dir);
    let (phone_mac, phone_mac_updates) = {
        let (tx, rx) = channel();
        let client = Client::connect(
            Host::Linked { home: phone_dir.clone(), code: Some(mac_ticket), name: "iPhone".into() },
            move |u| {
                let _ = tx.send(u);
            },
        );
        (client, rx)
    };
    common::connected(&phone_mac_updates);
    let stale_pc =
        Computer { id: pc_id.clone(), name: "ROCKYPC".into(), unasked: false, reach: vec!["127.0.0.1:9".into()] };
    let joined = icebow_client::introduce_via(&phone_dir, &phone_mac.asker(), &stale_pc, "iPhone", false)
        .expect("Mac vouches iPhone to PC over reverse peer link");
    assert!(!joined.pending, "vouch must be delivered synchronously over reverse peer link, not queued");

    drop(phone_mac);
    drop(mac_ui_to_pc);
    drop(mac_local);
    drop(pc);
    drop(mac);
    let _ = std::fs::remove_dir_all(&mac_dir);
    let _ = std::fs::remove_dir_all(&pc_dir);
    let _ = std::fs::remove_dir_all(&phone_dir);
}

fn switchable_host(dir: &Path) -> Running {
    // Seed relays = "off" before starting with `relays: None` so the host never touches public
    // relays at startup, yet honors live `Call::Set { key: "relays", .. }` switches.
    let seed = icebowd::start(Config {
        home: dir.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    {
        let (own, updates) = common::device(dir);
        common::connected(&updates);
        assert!(own.ask(Call::Set { key: "relays".into(), value: "off".into() }));
        until(&updates, |u| match u {
            Update::Settings(s) if s.relays == "off" => Some(()),
            _ => None,
        });
    }
    drop(seed);

    icebowd::start(Config {
        home: dir.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: None,
    })
    .unwrap()
}

#[test]
fn switching_reachability_pushes_upcoming_reach_to_connected_device_and_paired_peer() {
    let mac_dir = home("reach-switch-mac");
    let pc_dir = home("reach-switch-pc");
    let phone_dir = home("reach-switch-iphone");
    std::fs::create_dir_all(&phone_dir).unwrap();

    let mac = switchable_host(&mac_dir);
    let pc = linked_host(&pc_dir);
    pair_two_hosts(&mac_dir, &pc_dir);

    let mac_id = icebow_link::own_host(&mac_dir).expect("Mac host id");
    let pc_to_mac = icebow_link::other(&pc_dir, &mac_id);
    let initial_port = std::fs::read_to_string(mac_dir.join("host.port")).expect("Mac initial host.port");

    // Connect iPhone live to Mac while Mac is in `off` mode.
    let mac_ticket = invite_long(&mac_dir);
    let (phone_mac, phone_updates) = {
        let (tx, rx) = channel();
        let client = Client::connect(
            Host::Linked { home: phone_dir.clone(), code: Some(mac_ticket), name: "iPhone".into() },
            move |u| {
                let _ = tx.send(u);
            },
        );
        (client, rx)
    };
    common::connected(&phone_updates);

    let custom_relay = "https://00112233445566778899aabbccddeeff@relay.example.invalid";
    let (mac_local, mac_local_updates) = common::device(&mac_dir);
    common::connected(&mac_local_updates);

    // Drain prior connection updates so we can observe the reconnect to Mac's new listener.
    while phone_updates.try_recv().is_ok() {}

    // Switch Mac's reachability mode from `off` -> custom relay.
    assert!(mac_local.ask(Call::Set { key: "relays".into(), value: custom_relay.into() }));
    until(&mac_local_updates, |u| match u {
        Update::Settings(s) if s.relays == custom_relay => Some(()),
        _ => None,
    });

    // 1) Connected iPhone receives the upcoming reach via `Frame::Reach` before the old listener
    //    closes and persists the new relay address in its `host.json`.
    common::eventually(|| {
        let reach = icebow_link::reach_of(&phone_dir);
        reach.iter().any(|entry| entry == custom_relay).then_some(())
    });

    // 2) Paired PC receives Mac's updated reach via `Call::Join` so offline devices connected to
    //    PC also learn Mac's new address through `Call::Computers`.
    common::eventually(|| {
        let reach = icebow_link::reach_of(&pc_to_mac);
        reach.iter().any(|entry| entry == custom_relay).then_some(())
    });

    // Wait for iPhone to reconnect to Mac's new listener before testing the switch back to `off`.
    common::connected(&phone_updates);
    assert_eq!(
        std::fs::read_to_string(mac_dir.join("host.port")).expect("Mac host.port after switch"),
        initial_port,
        "switching reachability modes must release the old socket first and keep host.port stable"
    );

    // Switch back to `off`: both iPhone and PC must drop the custom relay from their cached reach.
    assert!(mac_local.ask(Call::Set { key: "relays".into(), value: "off".into() }));
    until(&mac_local_updates, |u| match u {
        Update::Settings(s) if s.relays == "off" => Some(()),
        _ => None,
    });

    common::eventually(|| {
        let reach = icebow_link::reach_of(&phone_dir);
        (!reach.is_empty() && !reach.iter().any(|entry| entry == custom_relay)).then_some(())
    });
    common::eventually(|| {
        let reach = icebow_link::reach_of(&pc_to_mac);
        (!reach.is_empty() && !reach.iter().any(|entry| entry == custom_relay)).then_some(())
    });
    assert_eq!(
        std::fs::read_to_string(mac_dir.join("host.port")).expect("Mac host.port after switch back"),
        initial_port,
        "switching back to off must keep host.port stable"
    );

    drop(phone_mac);
    drop(mac_local);
    drop(pc);
    drop(mac);
    let _ = std::fs::remove_dir_all(&mac_dir);
    let _ = std::fs::remove_dir_all(&pc_dir);
    let _ = std::fs::remove_dir_all(&phone_dir);
}

#[test]
fn startup_port_change_syncs_new_port_to_paired_peer() {
    let mac_dir = home("port-change-mac");
    let pc_dir = home("port-change-pc");

    let mac = linked_host(&mac_dir);
    let pc = linked_host(&pc_dir);
    pair_two_hosts(&mac_dir, &pc_dir);

    let mac_id = icebow_link::own_host(&mac_dir).expect("Mac host id");
    let pc_to_mac = icebow_link::other(&pc_dir, &mac_id);
    let old_port: u16 = std::fs::read_to_string(mac_dir.join("host.port"))
        .expect("Mac saved host.port")
        .trim()
        .parse()
        .expect("valid old port");

    // Stop Mac, occupy its saved UDP port so restart must fall back to a new port, then restart Mac.
    drop(mac);
    let blocker = common::eventually(|| std::net::UdpSocket::bind(("0.0.0.0", old_port)).ok());
    let mac = linked_host(&mac_dir);

    let new_port: u16 = std::fs::read_to_string(mac_dir.join("host.port"))
        .expect("Mac updated host.port")
        .trim()
        .parse()
        .expect("valid new port");
    assert_ne!(new_port, old_port, "Mac must have bound a different port while old_port was held");

    // Mac must automatically push its new port to PC via `Call::Join` without needing a mode switch.
    let expected_suffix = format!(":{new_port}");
    let old_suffix = format!(":{old_port}");
    common::eventually(|| {
        let reach = icebow_link::reach_of(&pc_to_mac);
        (reach.iter().any(|entry| entry.ends_with(&expected_suffix))
            && !reach.iter().any(|entry| entry.ends_with(&old_suffix)))
        .then_some(())
    });

    drop(mac);
    drop(pc);
    drop(blocker);
    let _ = std::fs::remove_dir_all(&mac_dir);
    let _ = std::fs::remove_dir_all(&pc_dir);
}
