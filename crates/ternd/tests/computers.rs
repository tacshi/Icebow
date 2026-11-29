//! Two computers, each a host with a screen of its own: one pairs with the other by a code, and
//! from then on each one's screen sees the other's sessions. Both are in this process, on loopback.

mod common;

use std::{path::Path, sync::mpsc::Receiver, time::Duration};

use common::{Person, connected, device, elsewhere, home, invited, link_when, sessions_when, until};
use tern_client::{Link, Update};
use tern_proto::{Call, Computer, Device, DeviceId, HostId, SessionState, SessionSummary};
use ternd::{Config, Running};

fn computer(home: &Path, agent: Option<Vec<String>>) -> Running {
    ternd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap()
}

fn ended(sessions: &[SessionSummary]) -> bool {
    sessions.first().is_some_and(|session| session.state == SessionState::Done)
}

/// Who a host is on the link and where it is, as its own screen is told.
fn whereabouts(own: &tern_client::Client, updates: &Receiver<Update>) -> (HostId, Vec<String>) {
    assert!(own.does(Call::Reach {}));
    until(updates, |update| match update {
        Update::Reach { host, reach, .. } => Some((host.clone(), reach.clone())),
        _ => None,
    })
}

#[test]
fn two_computers_pair_with_one_code_and_each_sees_the_others_sessions() {
    let (mac_home, pc_home) = (home("pair-mac"), home("pair-pc"));
    let _mac = computer(&mac_home, None);
    let _pc = computer(&pc_home, Some(common::scripted_agent()));
    let (mac_own, mac_updates) = device(&mac_home);
    let (pc_own, pc_updates) = device(&pc_home);
    connected(&mac_updates);
    connected(&pc_updates);
    let (mac_id, mac_reach) = whereabouts(&mac_own, &mac_updates);
    let (pc_id, _) = whereabouts(&pc_own, &pc_updates);
    // The PC's own screen makes a code, and the Mac's screen pairs with it: the Mac keeps the
    // PC in a folder of its own, beside the host it has on its own machine.
    assert!(pc_own.does(Call::Invite {}));
    let code = invited(&pc_updates);
    let pc_at_mac = tern_link::other(&mac_home, &pc_id);
    let (to_pc, to_pc_updates) = elsewhere(&pc_at_mac, "The Mac", Some(code));
    connected(&to_pc_updates);
    assert_eq!(tern_link::others(&mac_home), std::slice::from_ref(&pc_at_mac));
    // It brings its own host: the PC keeps the Mac the same way, and says who its own
    // screen will be there. A host's own screen has no host to bring.
    assert!(pc_own.does(Call::Join { host: mac_id.clone(), reach: mac_reach.clone(), name: "The Mac".into() }));
    let refused = until(&pc_updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "A host's own screen has no other host to bring.");
    assert!(to_pc.does(Call::Join { host: mac_id.clone(), reach: mac_reach, name: "The Mac".into() }));
    let pc_screen: DeviceId = until(&to_pc_updates, |update| match update {
        Update::Joined { screen, .. } => Some(screen.clone()),
        _ => None,
    });
    let mac_at_pc = tern_link::other(&pc_home, &mac_id);
    assert_eq!(tern_link::others(&pc_home), std::slice::from_ref(&mac_at_pc));
    assert!(tern_link::paired(&mac_at_pc));
    assert_eq!(tern_link::host_name(&mac_at_pc).as_deref(), Some("The Mac"));
    // Until the Mac trusts that screen, it is a stranger there. A device elsewhere cannot
    // have it trusted: only the Mac's own screen can.
    assert!(to_pc.does(Call::Trust { device: pc_screen.clone(), name: "The PC".into() }));
    let refused = until(&to_pc_updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "Devices are added and removed on the host's own screen.");
    assert!(mac_own.does(Call::Trust { device: pc_screen.clone(), name: "The PC".into() }));
    let trusted = until(&mac_updates, |update| match update {
        Update::Devices(devices) if !devices.is_empty() => Some(devices.clone()),
        _ => None,
    });
    assert_eq!((trusted[0].id.clone(), trusted[0].name.as_str()), (pc_screen, "The PC"));
    // The PC's screen dials the Mac with no code, by what was kept for it.
    let (to_mac, to_mac_updates) = elsewhere(&mac_at_pc, "The PC", None);
    connected(&to_mac_updates);
    // From the Mac: a session on the PC, which runs with the PC's agent and hands a file back
    // across the link.
    assert!(to_pc.send("Build the Windows version and deliver it", &[], None, None));
    let built = sessions_when(&to_pc_updates, |sessions| ended(sessions) && sessions[0].handed.is_some()).remove(0);
    assert!(built.says.starts_with("Looked."), "{}", built.says);
    assert!(to_pc.does(Call::Files { session: built.id.clone() }));
    let (from, files) = until(&to_pc_updates, |update| match update {
        Update::Files { from, files, .. } => Some((from.clone(), files.clone())),
        _ => None,
    });
    let saved = tern_client::save(&from, &files[0].name, &mac_home.join("downloads")).unwrap();
    assert_eq!(std::fs::read_to_string(saved).unwrap(), "Built in turn 1.\n");
    // The PC's own screen saw that session start and end: it is the PC's, to go on with there.
    let seen = sessions_when(&pc_updates, ended);
    assert_eq!(seen[0].title, "Build the Windows version and deliver it");
    assert!(pc_own.send("And once more", &[], Some(&seen[0].id), None));
    sessions_when(&to_pc_updates, |sessions| {
        sessions.first().is_some_and(|session| session.state == SessionState::Running)
    });
    // From the PC: a session on the Mac, which the Mac's own screen sees.
    assert!(to_mac.send("Check the Mac build", &[], None, None));
    assert_eq!(sessions_when(&mac_updates, ended)[0].title, "Check the Mac build");
    // A computer cannot be joined to itself.
    assert!(to_pc.does(Call::Join { host: pc_id, reach: Vec::new(), name: "Itself".into() }));
    let refused = until(&to_pc_updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "That is this computer itself.");
}

#[test]
fn one_call_pairs_two_computers_both_ways_and_says_why_when_it_cannot() {
    let (mac_home, pc_home) = (home("join-mac"), home("join-pc"));
    // Text that is no code is said to be none.
    let no_code = tern_client::join(&mac_home, "1234 567", "The Mac", true).unwrap_err();
    assert_eq!(no_code, "That is not a pairing code. A code is 8 digits.");
    let _pc = computer(&pc_home, None);
    let (pc_own, pc_updates) = device(&pc_home);
    connected(&pc_updates);
    let (pc_id, _) = whereabouts(&pc_own, &pc_updates);
    assert!(pc_own.does(Call::Invite {}));
    let (digits, long) = common::offered(&pc_updates);
    // With no host of its own running, a computer has none to bring.
    let not_running = tern_client::join(&mac_home, &digits, "The Mac", true).unwrap_err();
    assert_eq!(not_running, "Tern\u{2019}s host is not running on this computer.");
    let _mac = computer(&mac_home, None);
    let (mac_own, mac_updates) = device(&mac_home);
    connected(&mac_updates);
    let (mac_id, _) = whereabouts(&mac_own, &mac_updates);
    // A computer's own code is no use to it: its own host is passed over, and costs no try.
    assert!(mac_own.does(Call::Invite {}));
    let (own_digits, _) = common::offered(&mac_updates);
    let itself = tern_client::join(&mac_home, &own_digits, "The Mac", true).unwrap_err();
    assert!(itself.starts_with("That code is this computer\u{2019}s own"), "{itself}");
    // The PC's digits, given to `ternd pair 1234 5678` in the Mac's terminal, pair the two: each
    // keeps the other, and the PC's screen is trusted by the Mac without a code of the Mac's.
    let paired = std::process::Command::new(env!("CARGO_BIN_EXE_ternd"))
        .args(["pair", &digits[..4], &digits[4..]])
        .env("TERN_HOME", &mac_home)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&paired.stdout);
    assert!(paired.status.success(), "{said}{}", String::from_utf8_lossy(&paired.stderr));
    let pc_name = tern_link::machine_name().unwrap_or_else(|| "The other computer".into());
    assert_eq!(said.trim(), format!("{pc_name} and this computer now see each other's sessions."));
    assert_eq!(tern_link::others(&mac_home), [tern_link::other(&mac_home, &pc_id)]);
    let mac_at_pc = tern_link::other(&pc_home, &mac_id);
    assert_eq!(tern_link::others(&pc_home), std::slice::from_ref(&mac_at_pc));
    let (to_mac, to_mac_updates) = elsewhere(&mac_at_pc, "The PC", None);
    connected(&to_mac_updates);
    assert!(to_mac.send("Check the Mac build", &[], None, None));
    assert_eq!(sessions_when(&mac_updates, ended)[0].title, "Check the Mac build");
    // A computer already seen is not added twice: its long code names it.
    let again = tern_client::join(&mac_home, &long, "The Mac", true).unwrap_err();
    assert_eq!(again, "This device already sees that computer.");
    // A phone brings no host: it only pairs, in a folder beside its first host's.
    let phone_home = home("join-phone");
    assert!(pc_own.does(Call::Invite {}));
    let for_phone = invited(&pc_updates);
    let seen = tern_client::join(&phone_home, &for_phone, "A phone", false).unwrap();
    assert!(tern_link::paired(&seen.folder));
    // A code that was used takes nobody else, and nothing of that host is kept.
    let other_phone = home("join-phone-2");
    let spent = tern_client::join(&other_phone, &for_phone, "Another phone", false).unwrap_err();
    assert_eq!(spent, "That computer is not showing a code now. Make a new one there.");
    assert!(tern_link::others(&other_phone).is_empty());
}

/// The devices a host's own screen is told it trusts, once `wanted` holds of them.
fn devices_when(updates: &Receiver<Update>, wanted: impl Fn(&[Device]) -> bool) -> Vec<Device> {
    until(updates, |update| match update {
        Update::Devices(devices) if wanted(devices) => Some(devices.clone()),
        _ => None,
    })
}

fn named(devices: &[Device], name: &str) -> Option<DeviceId> {
    devices.iter().find(|device| device.name == name).map(|device| device.id.clone())
}

#[test]
fn a_phone_paired_with_one_computer_is_vouched_for_at_the_other_and_let_go_with_it() {
    let (mac_home, pc_home) = (home("vouch-mac"), home("vouch-pc"));
    let _mac = computer(&mac_home, None);
    let _pc = computer(&pc_home, None);
    let (mac_own, mac_updates) = device(&mac_home);
    let (pc_own, pc_updates) = device(&pc_home);
    connected(&mac_updates);
    connected(&pc_updates);
    let (pc_id, _) = whereabouts(&pc_own, &pc_updates);
    assert!(pc_own.does(Call::Invite {}));
    tern_client::join(&mac_home, &invited(&pc_updates), "The Mac", true).unwrap();
    // A phone pairs with the Mac alone, and asks it which computers it is paired with.
    let phone_home = home("vouch-phone");
    assert!(mac_own.does(Call::Invite {}));
    let mac = tern_client::join(&phone_home, &invited(&mac_updates), "The phone", false).unwrap();
    let via = tern_client::Host::Linked { home: mac.folder.clone(), code: None, name: "The phone".into() };
    let listed = tern_client::ask(&via, Call::Computers {}).unwrap();
    let computers: Vec<Computer> = serde_json::from_value(listed["computers"].clone()).unwrap();
    assert_eq!(computers.iter().map(|computer| computer.id.clone()).collect::<Vec<_>>(), std::slice::from_ref(&pc_id));
    assert!(!computers[0].reach.is_empty());
    // The Mac vouches for it at the PC: it sees the PC with no code of the PC's, and the PC's own
    // screen lists it among its devices.
    let pc = tern_client::introduce(&phone_home, &via, &computers[0], "The phone", false).unwrap();
    assert!(tern_link::paired(&pc.folder));
    let (to_pc, to_pc_updates) = elsewhere(&pc.folder, "The phone", None);
    connected(&to_pc_updates);
    assert!(pc_own.does(Call::Devices {}));
    devices_when(&pc_updates, |devices| named(devices, "The phone").is_some());
    let again = tern_client::introduce(&phone_home, &via, &computers[0], "The phone", false).unwrap_err();
    assert_eq!(again, "This device already sees that computer.");
    // Only a computer the PC is paired with vouches for a device there: not a phone.
    let stranger =
        Call::Vouch { device: DeviceId("a".repeat(64)), name: "A stranger".into(), of: DeviceId("b".into()) };
    assert!(to_pc.does(stranger));
    let refused = until(&to_pc_updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "Only a computer this host is paired with can vouch for a device.");
    // The Mac's owner removes the phone: the PC lets it go too.
    assert!(mac_own.does(Call::Devices {}));
    let at_mac = named(&devices_when(&mac_updates, |devices| named(devices, "The phone").is_some()), "The phone");
    assert!(mac_own.does(Call::RemoveDevice { device: at_mac.unwrap() }));
    link_when(&to_pc_updates, Link::Unpaired);
    devices_when(&pc_updates, |devices| named(devices, "The phone").is_none());
    drop(to_pc);
    // A second phone, vouched for the same way, is removed on the PC by the PC's owner: the
    // Mac cannot vouch for it there again. It can be paired there with a code.
    let other_home = home("vouch-phone-2");
    assert!(mac_own.does(Call::Invite {}));
    let mac = tern_client::join(&other_home, &invited(&mac_updates), "The tablet", false).unwrap();
    let via = tern_client::Host::Linked { home: mac.folder.clone(), code: None, name: "The tablet".into() };
    let pc = tern_client::introduce(&other_home, &via, &computers[0], "The tablet", false).unwrap();
    let at_pc = named(&devices_when(&pc_updates, |devices| named(devices, "The tablet").is_some()), "The tablet");
    assert!(pc_own.does(Call::RemoveDevice { device: at_pc.unwrap() }));
    devices_when(&pc_updates, |devices| named(devices, "The tablet").is_none());
    std::fs::remove_dir_all(&pc.folder).unwrap();
    let refused = tern_client::introduce(&other_home, &via, &computers[0], "The tablet", false).unwrap_err();
    assert!(refused.contains("That device was removed on"), "{refused}");
    assert!(!tern_link::paired(&pc.folder));
}
