//! Pairing with one more host by its code: what a phone does for a second computer, and what a
//! computer that is a host does for another. Two computers pair both ways from one code: the
//! one that was given the code becomes a device of the other, brings its own host, and has its
//! own host trust the other's screen in return.

use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, channel},
    time::{Duration, Instant},
};

use tern_proto::{Call, HostId};

use crate::{
    client::{Client, Host},
    link::{Link, Update},
    pair,
};

/// How long each step of a pairing is given.
const PATIENCE: Duration = Duration::from_secs(20);

/// A host this device now sees: the folder kept for it, and what it calls itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Joined {
    pub folder: PathBuf,
    pub name: Option<String>,
}

/// What `wanted` picks from what a connection hears, waited for. A refusal on the way is the
/// answer, in the host's own words.
fn heard<T>(updates: &Receiver<Update>, mut wanted: impl FnMut(&Update) -> Option<T>) -> Result<T, String> {
    let until = Instant::now() + PATIENCE;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match updates.recv_timeout(left) {
            Ok(Update::Refused(why)) => return Err(why),
            Ok(update) => {
                if let Some(found) = wanted(&update) {
                    return Ok(found);
                }
            }
            Err(_) => return Err("The other computer did not answer.".to_owned()),
        }
    }
}

fn connected(host: Host) -> (Client, Receiver<Update>) {
    let (hears, updates) = channel();
    let client = Client::connect(host, move |update| drop(hears.send(update)));
    (client, updates)
}

/// Pairs the device whose folder is `home` with one more host, by the `code` that host's own
/// screen shows: its digits, or its long code. The device calls itself `name` there. With
/// `hosts`, the device is the screen of a host of its own in `home`, which it brings: each
/// computer then sees the other's sessions. The host is kept in a folder of its own under `home`
/// (`tern_link::other`), which comes back with its name. It waits for the other host, so it is
/// called off the thread that draws.
pub fn join(home: &Path, code: &str, name: &str, hosts: bool) -> Result<Joined, String> {
    let given = pair::given(code)?;
    // Its own host first: who it is on the link, and where. A computer's own code would make
    // it a device of itself, which is no use to anyone.
    let own = if hosts {
        let (own, updates) = connected(Host::Here(home.to_path_buf()));
        let reached = heard(&updates, |update| match update {
            Update::Link(Link::Connected) => Some(true),
            Update::Link(Link::NoHost | Link::Lost(_)) => Some(false),
            _ => None,
        });
        if reached != Ok(true) {
            return Err("Tern\u{2019}s host is not running on this computer.".to_owned());
        }
        own.ask(Call::Reach {});
        let here = heard(&updates, |update| match update {
            Update::Reach { host, reach, name } => Some((host.clone(), reach.clone(), name.clone())),
            _ => None,
        })?;
        Some((own, updates, here))
    } else {
        None
    };
    // Each host heard or named is kept in a folder of its own, but for this computer itself and
    // a host this device already sees, which are passed over before the code is tried with them.
    let first = tern_link::host_of(home);
    let place = |host: &HostId| {
        if own.as_ref().is_some_and(|(_, _, (own, _, _))| own == host) {
            return Err("That code is this computer\u{2019}s own. Use the code the other computer shows.".to_owned());
        }
        let folder = tern_link::other(home, host);
        if first.as_ref() == Some(host) || tern_link::paired(&folder) {
            return Err("This device already sees that computer.".to_owned());
        }
        Ok(folder)
    };
    let folder = pair::pair(&given, name, place)?;
    let (other, updates) = connected(Host::Linked { home: folder.clone(), code: None, name: name.to_owned() });
    let mut called = None;
    let paired = heard(&updates, |update| match update {
        Update::Host(name) => {
            called = Some(name.clone());
            None
        }
        Update::Link(Link::Connected) => Some(()),
        _ => None,
    });
    if let Err(why) = paired {
        // Nothing of a host that took the code and was not heard from after is kept.
        drop(other);
        let _ = std::fs::remove_dir_all(&folder);
        return Err(why);
    }
    // The other half: this computer's host is the other one's to see, and trusts its screen.
    if let Some((own, own_updates, (host, reach, own_name))) = own {
        other.ask(Call::Join { host, reach, name: own_name.unwrap_or_else(|| name.to_owned()) });
        let screen = heard(&updates, |update| match update {
            Update::Joined { screen, name } => Some((screen.clone(), name.clone())),
            _ => None,
        })?;
        let theirs = screen.1.or_else(|| called.clone()).unwrap_or_else(|| "Another computer".to_owned());
        tern_link::keep_screen(&folder, &screen.0);
        own.ask(Call::Trust { device: screen.0.clone(), name: theirs });
        heard(&own_updates, |update| match update {
            Update::Devices(devices) => devices.iter().any(|device| device.id == screen.0).then_some(()),
            _ => None,
        })?;
    }
    Ok(Joined { folder, name: called })
}
