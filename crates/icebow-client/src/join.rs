use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, channel},
    time::Duration,
};

use web_time::Instant;

use icebow_proto::{Call, Computer, HostId};

use crate::{
    client::{Asker, Client, Host},
    link::{Link, Update},
    pair,
};

const PATIENCE: Duration = Duration::from_secs(25);
const INTRODUCE_PATIENCE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Joined {
    pub folder: PathBuf,
    pub name: Option<String>,
    pub pending: bool,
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
        return Err("Icebow\u{2019}s host is not running on this computer.".to_owned());
    }
    client.ask(Call::Reach {});
    let (host, reach, name) = heard(&updates, |update| match update {
        Update::Reach { host, reach, name } => Some((host.clone(), reach.clone(), name.clone())),
        _ => None,
    })?;
    Ok(Own { client, updates, host, reach, name })
}

fn reached(
    folder: &Path,
    name: &str,
    remove_if_unpaired: bool,
) -> Result<(Client, Receiver<Update>, Option<String>), String> {
    let (other, updates) = connected(Host::Linked { home: folder.to_path_buf(), code: None, name: name.to_owned() });
    let mut called = None;
    let mut unpaired = false;
    let paired = heard(&updates, |update| match update {
        Update::Host(name) => {
            called = Some(name.clone());
            None
        }
        Update::Link(Link::Connected) => Some(Ok(())),
        Update::Link(Link::Unpaired) => {
            unpaired = true;
            Some(Err("That computer did not keep this device.".to_owned()))
        }
        _ => None,
    });
    match paired {
        Ok(Ok(())) => Ok((other, updates, called)),
        Ok(Err(why)) | Err(why) => {
            drop(other);
            if unpaired && remove_if_unpaired {
                let _ = std::fs::remove_dir_all(folder);
            }
            Err(why)
        }
    }
}

fn bring(
    home: &Path,
    own: Own,
    folder: &Path,
    other: &Client,
    updates: &Receiver<Update>,
    called: Option<String>,
    name: &str,
) -> Result<(), String> {
    let target_host =
        icebow_link::host_of(folder).ok_or_else(|| "This device has not recorded that computer yet.".to_owned())?;
    let allowed_screen =
        icebow_link::device_of(folder).map_err(|why| format!("This device could not read its key: {why}."))?;
    let join_name = own.name.unwrap_or_else(|| name.to_owned());
    let (proof, proof_ts_ms) =
        icebow_link::sign_host_join_proof(home, &target_host, &allowed_screen, &own.host, &own.reach, &join_name)
            .map_err(|why| format!("This computer could not sign its pairing proof: {why}."))?;
    other.ask(Call::Join {
        host: own.host,
        reach: own.reach,
        name: join_name,
        screen: Some(allowed_screen),
        proof: Some(proof),
        proof_ts_ms: Some(proof_ts_ms),
    });
    let screen = heard(updates, |update| match update {
        Update::Joined { screen, name } => Some((screen.clone(), name.clone())),
        _ => None,
    })?;
    let theirs = screen.1.or(called).unwrap_or_else(|| "Another computer".to_owned());
    icebow_link::keep_screen(folder, &screen.0);
    own.client.ask(Call::Trust { device: screen.0.clone(), name: theirs });
    heard(&own.updates, |update| match update {
        Update::Devices(devices) => devices.iter().any(|device| device.id == screen.0).then_some(()),
        _ => None,
    })
}

pub fn join(home: &Path, code: &str, name: &str, hosts: bool) -> Result<Joined, String> {
    let given = pair::given(code)?;
    let own = if hosts { Some(own_host(home)?) } else { None };
    let first = icebow_link::host_of(home);
    let place = |host: &HostId| {
        if own.as_ref().is_some_and(|own| own.host == *host) {
            return Err("That code is this computer\u{2019}s own. Use the code the other computer shows.".to_owned());
        }
        let folder = icebow_link::other(home, host);
        if first.as_ref() == Some(host) || icebow_link::paired(&folder) {
            return Err("This device already sees that computer.".to_owned());
        }
        Ok(folder)
    };
    let existed = match &given {
        icebow_link::Given::Far(t) => icebow_link::other(home, &t.host).exists(),
        icebow_link::Given::Near(_) => false,
    };
    let folder = pair::pair(&given, name, place)?;
    let (other, updates, called) = reached(&folder, name, !existed)?;
    if let Some(own) = own {
        bring(home, own, &folder, &other, &updates, called.clone(), name)?;
    }
    Ok(Joined { folder, name: called, pending: false })
}

fn introduce_with(
    home: &Path,
    computer: &Computer,
    name: &str,
    hosts: bool,
    ask: impl FnOnce(Call) -> Result<serde_json::Value, String>,
) -> Result<Joined, String> {
    let own = if hosts { Some(own_host(home)?) } else { None };
    let itself = own.as_ref().map(|own| own.host.clone()).or_else(|| icebow_link::host_of(home));
    let folder = icebow_link::other(home, &computer.id);
    let revouching = !hosts && icebow_link::awaiting_vouch(&folder);
    if itself.as_ref() == Some(&computer.id) || (icebow_link::paired(&folder) && !revouching) {
        return Err("This device already sees that computer.".to_owned());
    }
    let existed = folder.exists();
    let cleanup_if_new = || {
        if !existed {
            let _ = std::fs::remove_dir_all(&folder);
        }
    };
    let device = icebow_link::device_of(&folder).map_err(|why| {
        cleanup_if_new();
        format!("This device could not keep its key: {why}.")
    })?;
    let res = match ask(Call::Introduce { host: computer.id.clone(), device, name: name.to_owned() }) {
        Ok(res) => res,
        Err(why) => {
            cleanup_if_new();
            return Err(why);
        }
    };
    let reach: Vec<String> = serde_json::from_value(res["reach"].clone())
        .ok()
        .filter(|fresh: &Vec<String>| !fresh.is_empty())
        .unwrap_or_else(|| computer.reach.clone());
    if !hosts {
        if res["queued"] == true {
            icebow_link::keep_pending_vouch(&folder, &computer.id, &reach, &computer.name).map_err(|why| {
                cleanup_if_new();
                format!("This device could not keep that computer: {why}.")
            })?;
            return Ok(Joined { folder, name: Some(computer.name.clone()), pending: true });
        }
        icebow_link::pair_with(&folder, &computer.id, &reach, &computer.name).map_err(|why| {
            cleanup_if_new();
            format!("This device could not keep that computer: {why}.")
        })?;
        return Ok(Joined { folder, name: Some(computer.name.clone()), pending: false });
    }
    if res["queued"] == true {
        cleanup_if_new();
        return Err(format!("{} is offline right now. Wake or connect it first to link two computers.", computer.name));
    }
    icebow_link::pair_with(&folder, &computer.id, &reach, &computer.name).map_err(|why| {
        cleanup_if_new();
        format!("This device could not keep that computer: {why}.")
    })?;
    let (other, updates, called) = match reached(&folder, name, !existed) {
        Ok(ok) => ok,
        Err(why) => {
            cleanup_if_new();
            return Err(why);
        }
    };
    if let Some(own) = own
        && let Err(why) = bring(home, own, &folder, &other, &updates, called.clone(), name)
    {
        drop(other);
        cleanup_if_new();
        return Err(why);
    }
    Ok(Joined { folder, name: called.or_else(|| Some(computer.name.clone())), pending: false })
}

pub fn introduce(home: &Path, via: &Host, computer: &Computer, name: &str, hosts: bool) -> Result<Joined, String> {
    introduce_with(home, computer, name, hosts, |call| crate::ask(via, call))
}

/// Introduces this device to `computer` over an already-connected [`Asker`] to its voucher host,
/// avoiding a cold secondary dial.
pub fn introduce_via(home: &Path, via: &Asker, computer: &Computer, name: &str, hosts: bool) -> Result<Joined, String> {
    introduce_with(home, computer, name, hosts, |call| via.ask(call, INTRODUCE_PATIENCE))
}
