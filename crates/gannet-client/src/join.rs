use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, channel},
    time::{Duration, Instant},
};

use gannet_proto::{Call, Computer, HostId};

use crate::{
    client::{Client, Host},
    link::{Link, Update},
    pair,
};

const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Joined {
    pub folder: PathBuf,
    pub name: Option<String>,
}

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

struct Own {
    client: Client,
    updates: Receiver<Update>,
    host: HostId,
    reach: Vec<String>,
    name: Option<String>,
}

fn own_host(home: &Path) -> Result<Own, String> {
    let (client, updates) = connected(Host::Here(home.to_path_buf()));
    let reached = heard(&updates, |update| match update {
        Update::Link(Link::Connected) => Some(true),
        Update::Link(Link::NoHost | Link::Lost(_)) => Some(false),
        _ => None,
    });
    if reached != Ok(true) {
        return Err("Gannet\u{2019}s host is not running on this computer.".to_owned());
    }
    client.ask(Call::Reach {});
    let (host, reach, name) = heard(&updates, |update| match update {
        Update::Reach { host, reach, name } => Some((host.clone(), reach.clone(), name.clone())),
        _ => None,
    })?;
    Ok(Own { client, updates, host, reach, name })
}

fn reached(folder: &Path, name: &str) -> Result<(Client, Receiver<Update>, Option<String>), String> {
    let (other, updates) = connected(Host::Linked { home: folder.to_path_buf(), code: None, name: name.to_owned() });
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
        drop(other);
        let _ = std::fs::remove_dir_all(folder);
        return Err(why);
    }
    Ok((other, updates, called))
}

fn bring(
    own: Own,
    folder: &Path,
    other: &Client,
    updates: &Receiver<Update>,
    called: Option<String>,
    name: &str,
) -> Result<(), String> {
    other.ask(Call::Join { host: own.host, reach: own.reach, name: own.name.unwrap_or_else(|| name.to_owned()) });
    let screen = heard(updates, |update| match update {
        Update::Joined { screen, name } => Some((screen.clone(), name.clone())),
        _ => None,
    })?;
    let theirs = screen.1.or(called).unwrap_or_else(|| "Another computer".to_owned());
    gannet_link::keep_screen(folder, &screen.0);
    own.client.ask(Call::Trust { device: screen.0.clone(), name: theirs });
    heard(&own.updates, |update| match update {
        Update::Devices(devices) => devices.iter().any(|device| device.id == screen.0).then_some(()),
        _ => None,
    })
}

pub fn join(home: &Path, code: &str, name: &str, hosts: bool) -> Result<Joined, String> {
    let given = pair::given(code)?;
    let own = if hosts { Some(own_host(home)?) } else { None };
    let first = gannet_link::host_of(home);
    let place = |host: &HostId| {
        if own.as_ref().is_some_and(|own| own.host == *host) {
            return Err("That code is this computer\u{2019}s own. Use the code the other computer shows.".to_owned());
        }
        let folder = gannet_link::other(home, host);
        if first.as_ref() == Some(host) || gannet_link::paired(&folder) {
            return Err("This device already sees that computer.".to_owned());
        }
        Ok(folder)
    };
    let folder = pair::pair(&given, name, place)?;
    let (other, updates, called) = reached(&folder, name)?;
    if let Some(own) = own {
        bring(own, &folder, &other, &updates, called.clone(), name)?;
    }
    Ok(Joined { folder, name: called })
}

pub fn introduce(home: &Path, via: &Host, computer: &Computer, name: &str, hosts: bool) -> Result<Joined, String> {
    let own = if hosts { Some(own_host(home)?) } else { None };
    let itself = own.as_ref().map(|own| own.host.clone()).or_else(|| gannet_link::host_of(home));
    let folder = gannet_link::other(home, &computer.id);
    if itself.as_ref() == Some(&computer.id) || gannet_link::paired(&folder) {
        return Err("This device already sees that computer.".to_owned());
    }
    let device =
        gannet_link::device_of(&folder).map_err(|why| format!("This device could not keep its key: {why}."))?;
    crate::ask(via, Call::Introduce { host: computer.id.clone(), device, name: name.to_owned() })?;
    gannet_link::pair_with(&folder, &computer.id, &computer.reach, &computer.name)
        .map_err(|why| format!("This device could not keep that computer: {why}."))?;
    let (other, updates, called) = reached(&folder, name)?;
    if let Some(own) = own {
        bring(own, &folder, &other, &updates, called.clone(), name)?;
    }
    Ok(Joined { folder, name: called.or_else(|| Some(computer.name.clone())) })
}
