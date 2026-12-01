use std::{net::SocketAddr, time::Duration};

use gannet_proto::HostId;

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

const SERVICE: &str = "_gannet._udp";

const LEAST: Duration = Duration::from_millis(1500);
const LOOK: Duration = Duration::from_secs(3);
const QUIET: Duration = Duration::from_millis(400);

type Said = Vec<(String, String)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NotAllowed;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Heard {
    pub host: HostId,
    pub reach: Vec<String>,
}

pub(crate) struct Announced(#[allow(dead_code)] system::Announced);

fn instance(host: &HostId) -> String {
    format!("gannet-{}", host.0.get(..16).unwrap_or(&host.0))
}

pub(crate) fn announce(host: &HostId, reach: &[String]) -> Option<Announced> {
    let port = reach.iter().find_map(|place| place.parse::<SocketAddr>().ok())?.port();
    let said = [("id", host.0.clone()), ("at", reach.join(","))];
    system::announce(&instance(host), port, &said).map(Announced)
}

pub fn ask_leave_to_look() {
    #[cfg(target_vendor = "apple")]
    {
        static ASKED: std::sync::Once = std::sync::Once::new();
        ASKED.call_once(|| drop(std::thread::spawn(|| drop(system::look(Duration::ZERO, LEAST, Duration::ZERO)))));
    }
}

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
        let gone = (0..10).any(|_| {
            std::thread::sleep(Duration::from_millis(300));
            !look().unwrap().iter().any(|heard| heard.host == host)
        });
        assert!(gone, "the host was still heard after it stopped");
    }
}
