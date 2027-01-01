use std::{net::SocketAddr, time::Duration};

use icebow_proto::HostId;

pub(crate) mod lan;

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

const SERVICE: &str = "_icebow._udp";

const LEAST: Duration = Duration::from_millis(1500);
const LOOK: Duration = Duration::from_secs(3);
const QUIET: Duration = Duration::from_millis(400);

const HOST_LEAST: Duration = Duration::from_millis(400);
const HOST_LOOK: Duration = Duration::from_millis(1200);
const HOST_QUIET: Duration = Duration::from_millis(200);

type Said = Vec<(String, String)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NotAllowed;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Heard {
    pub host: HostId,
    pub reach: Vec<String>,
}

pub(crate) struct Announced(#[allow(dead_code)] system::Announced);

impl Announced {
    /// Takes the announcement back, as letting go of it does. The system may take a moment.
    pub(crate) fn withdraw(self) {}
}

fn instance(host: &HostId) -> String {
    format!("icebow-{}", host.0.get(..16).unwrap_or(&host.0))
}

fn host_instance(host: &HostId) -> String {
    format!("icebow-host-{}", host.0.get(..16).unwrap_or(&host.0))
}

/// Caps an mDNS `"at"` comma-joined socket list on whole-address boundaries so `"at=<value>"`
/// always fits within the 255-byte DNS-SD single TXT string limit (RFC 6763 §6.1).
fn join_addrs_within_txt_limit(addrs: &[String]) -> String {
    const MAX_AT_VALUE_BYTES: usize = 255 - 3; // `"at="`
    let mut out = String::new();
    for addr in addrs {
        if addr.parse::<SocketAddr>().is_err() {
            continue;
        }
        let sep = usize::from(!out.is_empty());
        if out.len() + sep + addr.len() > MAX_AT_VALUE_BYTES {
            break;
        }
        if sep > 0 {
            out.push(',');
        }
        out.push_str(addr);
    }
    out
}

pub(crate) fn announce(host: &HostId, reach: &[String]) -> Option<Announced> {
    let port = reach.iter().find_map(|place| place.parse::<SocketAddr>().ok())?.port();
    let at = join_addrs_within_txt_limit(reach);
    if at.is_empty() {
        return None;
    }
    let said = [("id", host.0.clone()), ("at", at), ("pair", "1".to_owned())];
    system::announce(&instance(host), port, &said).map(Announced)
}

/// Announces continuous LAN presence for an already-paired host so peers whose cached IP went stale
/// can rediscover its current LAN socket on `_icebow._udp` without colliding with active 8-digit offers.
pub(crate) fn announce_host(host: &HostId, reach: &[String]) -> Option<Announced> {
    if cfg!(test) || std::env::var_os("ICEBOW_NO_MDNS").is_some() {
        return None;
    }
    let lan: Vec<String> = reach
        .iter()
        .filter(|place| place.parse::<SocketAddr>().is_ok_and(|addr| !addr.ip().is_loopback()))
        .cloned()
        .collect();
    let port = lan.iter().find_map(|place| place.parse::<SocketAddr>().ok())?.port();
    let at = join_addrs_within_txt_limit(&lan);
    if at.is_empty() {
        return None;
    }
    let said = [("id", host.0.clone()), ("at", at), ("pair", "0".to_owned())];
    system::announce(&host_instance(host), port, &said).map(Announced)
}

pub fn ask_leave_to_look() {
    #[cfg(target_vendor = "apple")]
    {
        static ASKED: std::sync::Once = std::sync::Once::new();
        ASKED.call_once(|| drop(std::thread::spawn(|| drop(system::look(Duration::ZERO, LEAST, Duration::ZERO)))));
    }
}

fn parse_offers(records: Vec<Said>) -> Vec<Heard> {
    let mut heard: Vec<Heard> = Vec::new();
    for said in records {
        let value = |key: &str| said.iter().find(|(named, _)| named == key).map(|(_, value)| value.as_str());
        if value("pair") == Some("0") {
            continue;
        }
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
    heard
}

fn parse_host_reach(records: Vec<Said>, target: &HostId) -> Option<Vec<String>> {
    let mut found: Vec<String> = Vec::new();
    for said in records {
        let value = |key: &str| said.iter().find(|(named, _)| named == key).map(|(_, value)| value.as_str());
        if value("id") != Some(target.0.as_str()) {
            continue;
        }
        for place in value("at").unwrap_or_default().split(',') {
            if let Ok(addr) = place.parse::<SocketAddr>()
                && !addr.ip().is_loopback()
            {
                let text = addr.to_string();
                if !found.contains(&text) {
                    found.push(text);
                }
            }
        }
    }
    (!found.is_empty()).then_some(found)
}

pub(crate) fn look() -> Result<Vec<Heard>, NotAllowed> {
    system::look(LEAST, LOOK, QUIET).map(parse_offers)
}

pub(crate) fn look_host(target: &HostId) -> Option<Vec<String>> {
    if cfg!(test) || std::env::var_os("ICEBOW_NO_MDNS").is_some() {
        return None;
    }
    let records = system::look(HOST_LEAST, HOST_LOOK, HOST_QUIET).ok()?;
    parse_host_reach(records, target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(entries: &[(&str, &str)]) -> Said {
        entries.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn parse_offers_ignores_presence_records_while_keeping_active_and_legacy_offers() {
        let presence = rec(&[("id", "host-a"), ("at", "192.168.1.10:4433"), ("pair", "0")]);
        let active = rec(&[("id", "host-b"), ("at", "192.168.1.11:4433,127.0.0.1:4433"), ("pair", "1")]);
        let legacy = rec(&[("id", "host-c"), ("at", "192.168.1.12:4433")]);

        let offers = parse_offers(vec![presence.clone(), active.clone(), legacy]);
        assert_eq!(offers.len(), 2);
        assert_eq!(offers[0].host, HostId("host-b".into()));
        assert_eq!(offers[1].host, HostId("host-c".into()));

        assert_eq!(parse_offers(vec![presence.clone()]), Vec::new());
        assert_eq!(
            parse_host_reach(vec![presence, active], &HostId("host-a".into())),
            Some(vec!["192.168.1.10:4433".into()])
        );
    }

    #[test]
    fn parse_host_reach_merges_non_loopback_sockets_for_matching_host_only() {
        let r1 = rec(&[("id", "rockypc"), ("at", "192.168.1.50:5500,127.0.0.1:5500"), ("pair", "0")]);
        let r2 = rec(&[("id", "rockypc"), ("at", "192.168.1.50:5500,10.0.0.8:5500"), ("pair", "1")]);
        let other = rec(&[("id", "rockymac"), ("at", "192.168.1.99:5500"), ("pair", "0")]);

        assert_eq!(
            parse_host_reach(vec![other, r1, r2], &HostId("rockypc".into())),
            Some(vec!["192.168.1.50:5500".into(), "10.0.0.8:5500".into()])
        );
        assert_eq!(parse_host_reach(vec![], &HostId("rockypc".into())), None);
    }

    #[test]
    fn txt_at_field_truncates_on_whole_socket_addr_boundaries_under_255_bytes() {
        let many: Vec<String> = (1..=30).map(|i| format!("192.168.100.{i}:55399")).collect();
        let joined = join_addrs_within_txt_limit(&many);
        assert!(joined.len() + 3 <= 255, "at=<val> must fit in 255-byte DNS-SD TXT entry");
        assert!(joined.split(',').all(|s| s.parse::<SocketAddr>().is_ok()));
    }
}
