//! Finding a host on the same network while it shows a code. The host says where it is by
//! Bonjour (mDNS) for as long as its code is good, and says nothing about the code. A device
//! that is given digits looks for a moment, and tries the code with each host it heard.

use std::{net::SocketAddr, time::Duration};

use tern_proto::HostId;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
use android as system;
#[cfg(target_vendor = "apple")]
mod apple;
#[cfg(target_vendor = "apple")]
use apple as system;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as system;
#[cfg(not(any(target_vendor = "apple", target_os = "android", windows)))]
mod other;
#[cfg(not(any(target_vendor = "apple", target_os = "android", windows)))]
use other as system;

/// What Tern's hosts are called on a network, as a kind of service.
const SERVICE: &str = "_tern._udp";

/// How long a device looks: at least long enough for a host that has just begun to announce
/// itself (the system checks its name is free first, in under a second), since what comes
/// first may be a record the system kept of a host that went; and at most a few seconds, or
/// until a moment after the last host it heard.
const LEAST: Duration = Duration::from_millis(1500);
const LOOK: Duration = Duration::from_secs(3);
const QUIET: Duration = Duration::from_millis(400);

/// What a host says of itself on its network: each key and its value.
type Said = Vec<(String, String)>;

/// The system may not look on the local network: the person said no when it asked them
/// (an iPhone, or a Mac from macOS 15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NotAllowed;

/// A host this device heard on its network: who it is, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Heard {
    pub host: HostId,
    pub reach: Vec<String>,
}

/// A host saying where it is on its network, until this is dropped.
pub(crate) struct Announced(#[allow(dead_code)] system::Announced);

/// A host's name among the others on a network: unique, and of no use to anyone reading it.
fn instance(host: &HostId) -> String {
    format!("tern-{}", host.0.get(..16).unwrap_or(&host.0))
}

/// Says on this machine's network that `host` is at `reach`, its addresses there. None if the
/// system will not say it, in which case only a long code finds the host.
pub(crate) fn announce(host: &HostId, reach: &[String]) -> Option<Announced> {
    let port = reach.iter().find_map(|place| place.parse::<SocketAddr>().ok())?.port();
    let said = [("id", host.0.clone()), ("at", reach.join(","))];
    system::announce(&instance(host), port, &said).map(Announced)
}

/// Asks the system, once a run, for leave to look on the local network, where it asks the
/// person first (an iPhone, and a Mac from macOS 15): a short look in the background, whose
/// findings are dropped, so that the question is answered before a code is typed. Elsewhere it
/// does nothing.
pub fn ask_leave_to_look() {
    #[cfg(target_vendor = "apple")]
    {
        static ASKED: std::sync::Once = std::sync::Once::new();
        ASKED.call_once(|| drop(std::thread::spawn(|| drop(system::look(Duration::ZERO, LEAST, Duration::ZERO)))));
    }
}

/// The hosts on this machine's network that show a code now. It waits a moment for them.
pub(crate) fn look() -> Result<Vec<Heard>, NotAllowed> {
    let mut heard: Vec<Heard> = Vec::new();
    for said in system::look(LEAST, LOOK, QUIET)? {
        let value = |key: &str| said.iter().find(|(named, _)| named == key).map(|(_, value)| value.as_str());
        let Some(host) = value("id").filter(|id| !id.is_empty()).map(|id| HostId(id.to_owned())) else { continue };
        let reach: Vec<String> = value("at")
            .unwrap_or_default()
            .split(',')
            .filter(|place| place.parse::<SocketAddr>().is_ok())
            .map(str::to_owned)
            .collect();
        // The same host is heard on each way the machine has onto its network.
        if !reach.is_empty() && !heard.iter().any(|known| known.host == host) {
            heard.push(Heard { host, reach });
        }
    }
    Ok(heard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_that_announces_itself_is_heard_until_it_stops() {
        let host = HostId(format!("{:064x}", std::process::id() as u128 * 7919));
        let reach = vec!["127.0.0.1:47011".to_owned(), "192.168.1.20:47011".to_owned()];
        let announced = announce(&host, &reach).expect("the system announced nothing");
        let heard = look().unwrap();
        assert!(heard.contains(&Heard { host: host.clone(), reach: reach.clone() }), "heard {heard:?}");
        drop(announced);
        // Given a moment, a host that stopped is no longer heard.
        let gone = (0..10).any(|_| {
            std::thread::sleep(Duration::from_millis(300));
            !look().unwrap().iter().any(|heard| heard.host == host)
        });
        assert!(gone, "the host was still heard after it stopped");
    }
}
