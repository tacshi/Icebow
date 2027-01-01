//! What a host's reach says, the list of places it may be found at: how this computer's own is made, and
//! what there is to dial for another's.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    pin::Pin,
    str::FromStr,
    time::Duration,
};

use anyhow::{Context, Result};
use icebow_proto::HostId;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayUrl};

use crate::{
    carrier::{allows_ip_for_relays, connected_relay_urls, ipv6_port_of, port_of},
    relays::{PUBLIC_RELAY_HINT, Relays, is_public_relay_url, relay, relays_of},
    tailscale::{self, is_fake_tun_ip, on_tailnet},
};

const MAGIC_DNS_RESOLVE_WAIT: Duration = Duration::from_millis(1500);

/// What is known of where this computer is on a tailnet, besides what its endpoint tells.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Tailnet {
    pub(crate) ips: Vec<IpAddr>,
    pub(crate) dns: Option<String>,
    /// Its `tsnet:` entries.
    pub(crate) tsnet: Vec<String>,
}

/// Where the host behind `endpoint` is now.
pub(crate) fn own(endpoint: &Endpoint, relays: &Relays, on: &Tailnet) -> Vec<String> {
    made(endpoint, relays, &connected_relay_urls(endpoint), on)
}

/// Where the host will be once it goes by `next` from the port of `endpoint`, which goes by others yet.
pub(crate) fn upcoming(endpoint: &Endpoint, next: &Relays, on: &Tailnet) -> Vec<String> {
    made(endpoint, next, &[], on)
}

fn made(endpoint: &Endpoint, relays: &Relays, connected: &[RelayUrl], on: &Tailnet) -> Vec<String> {
    let mut reach = near(endpoint);
    let mut add = |place: String| {
        if !reach.contains(&place) {
            reach.push(place);
        }
    };
    match relays {
        Relays::Tailscale => {
            let entries = on.tsnet.iter().filter(|entry| tailscale::parse_tsnet_entry(entry).is_some());
            entries.cloned().for_each(&mut add);
            tailnet(endpoint).iter().map(ToString::to_string).for_each(&mut add);
            for ip in on.ips.iter().map(IpAddr::to_canonical).filter(|ip| on_tailnet(*ip)) {
                if let Some(port) = port_for_ip(endpoint, ip) {
                    add(SocketAddr::new(ip, port).to_string());
                }
            }
            if let (Some(port), Some(dns)) = (port_of(endpoint), &on.dns)
                && let Some(entry) = tailscale::magic_dns_entry(dns, port)
            {
                add(entry);
            }
        }
        Relays::Public => {
            let mut public = connected.iter().filter(|url| is_public_relay_url(url)).peekable();
            if public.peek().is_none() {
                add(PUBLIC_RELAY_HINT.to_owned());
            }
            public.map(ToString::to_string).for_each(&mut add);
        }
        Relays::Own(own) => {
            // As the person wrote it, with its token.
            let configured = relay(own).map(|(url, _)| url);
            if connected.is_empty() && configured.is_some() {
                add(own.clone());
            }
            for url in connected {
                add(if configured.as_ref() == Some(url) { own.clone() } else { url.to_string() });
            }
        }
        Relays::Off => {}
    }
    reach
}

pub(crate) fn collect_near_addrs(
    port: u16,
    outward: Option<IpAddr>,
    bound: impl IntoIterator<Item = IpAddr>,
) -> Vec<String> {
    let mut near = Vec::new();
    let mut push_unique = |addr: SocketAddr| {
        let text = addr.to_string();
        if !near.contains(&text) {
            near.push(text);
        }
    };
    if let Some(ip) = outward
        && !ip.is_loopback()
        && !ip.is_unspecified()
        && !on_tailnet(ip)
        && !is_fake_tun_ip(ip)
    {
        push_unique(SocketAddr::new(ip, port));
    }
    for ip in bound {
        if let IpAddr::V4(v4) = ip.to_canonical()
            && !v4.is_loopback()
            && !v4.is_unspecified()
            && !on_tailnet(IpAddr::V4(v4))
            && !is_fake_tun_ip(IpAddr::V4(v4))
        {
            push_unique(SocketAddr::from((v4, port)));
        }
    }
    push_unique(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
    near
}

pub(crate) fn near(endpoint: &Endpoint) -> Vec<String> {
    let Some(port) = port_of(endpoint) else { return Vec::new() };
    let outward = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .and_then(|socket| socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).and_then(|()| socket.local_addr()))
        .ok()
        .map(|addr| addr.ip());
    collect_near_addrs(port, outward, endpoint.addr().ip_addrs().map(SocketAddr::ip))
}

pub(crate) fn tailnet(endpoint: &Endpoint) -> Vec<SocketAddr> {
    endpoint.addr().ip_addrs().copied().filter(|at| on_tailnet(at.ip())).collect()
}

fn port_for_ip(endpoint: &Endpoint, ip: IpAddr) -> Option<u16> {
    match ip.to_canonical() {
        IpAddr::V4(_) => port_of(endpoint),
        IpAddr::V6(_) => ipv6_port_of(endpoint),
    }
}

pub(crate) fn address(host: &HostId, reach: &[String]) -> Result<EndpointAddr> {
    let id = EndpointId::from_str(&host.0).ok().context("that is not a host's key")?;
    let relays = relays_of(reach);
    let has_non_loopback = reach.iter().any(|place| {
        place == PUBLIC_RELAY_HINT
            || relay(place).is_some()
            || tailscale::parse_magic_dns(place).is_some()
            || tailscale::parse_tsnet_entry(place).is_some()
            || place
                .parse::<SocketAddr>()
                .is_ok_and(|sock| !sock.ip().is_loopback() && allows_ip_for_relays(sock.ip(), &relays))
    });
    let mut address = EndpointAddr::new(id);
    for place in reach {
        if let Ok(place) = place.parse::<SocketAddr>() {
            if allows_ip_for_relays(place.ip(), &relays) && (!has_non_loopback || !place.ip().is_loopback()) {
                address = address.with_ip_addr(place);
            }
        } else if let Some((relay, _)) = relay(place) {
            address = address.with_relay_url(relay);
        }
    }
    Ok(address)
}

/// Builds an [`EndpointAddr`] from `reach`, also resolving any `ts:<magic-dns>:<port>` entries
/// within a brief timeout when `Relays::Tailscale` is in use.
pub(crate) async fn resolve_address(host: &HostId, reach: &[String]) -> Result<EndpointAddr> {
    Ok(with_names(address(host, reach)?, names(reach)).await)
}

/// The MagicDNS names in `reach`, each with its port, where `Relays::Tailscale` is in use.
fn names(reach: &[String]) -> Vec<(String, u16)> {
    if relays_of(reach) != Relays::Tailscale {
        return Vec::new();
    }
    let named = reach.iter().filter_map(|place| tailscale::parse_magic_dns(place));
    named.map(|(host, port)| (host.to_owned(), port)).collect()
}

/// `known`, and where `names` lead, as far as that is heard within a brief timeout.
async fn with_names(mut known: EndpointAddr, names: Vec<(String, u16)>) -> EndpointAddr {
    if names.is_empty() {
        return known;
    }
    let lookup = async {
        let mut addrs = Vec::new();
        for (name, port) in names {
            #[cfg(test)]
            if let Some(found) = tailscale::test_mock::look_up(&name, port).await {
                addrs.extend(found);
                continue;
            }
            if let Ok(found) = tokio::net::lookup_host((name.as_str(), port)).await {
                addrs.extend(found);
            }
        }
        addrs
    };
    if let Ok(addrs) = tokio::time::timeout(MAGIC_DNS_RESOLVE_WAIT, lookup).await {
        let has_direct_ipv6_tailnet =
            known.ip_addrs().any(|sock| sock.ip().to_canonical().is_ipv6() && on_tailnet(sock.ip()));
        for addr in addrs {
            let ip = addr.ip().to_canonical();
            if ip.is_ipv6() && has_direct_ipv6_tailnet {
                continue;
            }
            if allows_ip_for_relays(ip, &Relays::Tailscale) {
                known = known.with_ip_addr(SocketAddr::new(ip, addr.port()));
            }
        }
    }
    known
}

type Candidate = Pin<Box<dyn Future<Output = Result<EndpointAddr>> + Send>>;

/// What to dial at the same time to reach a host: what is `known` of it from `reach`, at once, and where
/// its names lead, once that is heard. A name takes its time where Tailscale is off, and a host on the
/// local network is not to wait for it. `tsnet` says that it is dialed another way besides, so that it
/// need not be known at all.
pub(crate) fn candidates(known: EndpointAddr, reach: &[String], tsnet: bool) -> Vec<Candidate> {
    let names = names(reach);
    let mut all: Vec<Candidate> = Vec::with_capacity(2);
    if !known.addrs.is_empty() || (names.is_empty() && !tsnet) {
        all.push(Box::pin(std::future::ready(Ok(known.clone()))));
    }
    if !names.is_empty() {
        all.push(Box::pin(async move {
            let named = with_names(known.clone(), names).await;
            anyhow::ensure!(named != known, "its names lead nowhere else");
            Ok(named)
        }));
    }
    all
}

/// The public relays there are.
pub(crate) fn public_relays() -> Vec<RelayUrl> {
    iroh::defaults::prod::default_relay_map().urls()
}

/// The host of `known` on each relay of `pool` that it is not known to be on. This is for a host that goes
/// by the public relays: nobody else is to be looked for there.
pub(crate) fn on_other_relays(known: &EndpointAddr, pool: &[RelayUrl]) -> Vec<EndpointAddr> {
    let others = pool.iter().filter(|url| known.relay_urls().all(|of| of != *url));
    others.map(|url| EndpointAddr::new(known.id).with_relay_url(url.clone())).collect()
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use iroh::SecretKey;

    use super::*;
    use crate::private::name_of;

    #[tokio::test]
    async fn a_known_address_is_dialed_without_waiting_for_a_name() {
        let host = HostId(SecretKey::generate().public().to_string());
        let slow = Duration::from_millis(200);
        let _named = tailscale::test_mock::name("slow.tide.ts.net", slow, "100.99.42.95".parse().unwrap());
        let reach = |places: &[&str]| places.iter().map(|&place| place.to_owned()).collect::<Vec<_>>();
        let dialed = |places: &[&str], tsnet| {
            let reach = reach(places);
            candidates(address(&host, &reach).unwrap(), &reach, tsnet)
        };
        let ips = |to: &EndpointAddr| to.ip_addrs().map(ToString::to_string).collect::<Vec<_>>();

        let began = Instant::now();
        let mut all = dialed(&["ts:slow.tide.ts.net:44330", "192.168.1.20:44330"], true).into_iter();
        assert_eq!(ips(&all.next().unwrap().await.unwrap()), ["192.168.1.20:44330"]);
        assert!(began.elapsed() < slow);
        assert_eq!(ips(&all.next().unwrap().await.unwrap()), ["100.99.42.95:44330", "192.168.1.20:44330"]);
        assert!(all.next().is_none());

        // What leads nowhere new is not dialed again.
        let known = dialed(&["ts:slow.tide.ts.net:44330", "100.99.42.95:44330"], false);
        assert_eq!(known.len(), 2);
        assert!(known.into_iter().next_back().unwrap().await.is_err());
        assert_eq!(dialed(&["tsnet:slow.tide.ts.net:44330"], true).len(), 0);
        assert_eq!(dialed(&["ts:slow.tide.ts.net:44330"], false).len(), 1);
        assert_eq!(dialed(&["192.168.1.20:44330"], false).len(), 1);
    }

    #[test]
    fn a_pairing_codes_places_are_addresses_and_a_relay() {
        let host = HostId(name_of(SecretKey::generate().public()));
        let reach =
            ["10.0.0.5:4433".to_owned(), "192.168.1.20:4433".to_owned(), "https://relay.example.com/".to_owned()];
        let address = address(&host, &reach).unwrap();
        assert_eq!(address.ip_addrs().count(), 2);
        assert_eq!(address.relay_urls().map(ToString::to_string).collect::<Vec<_>>(), ["https://relay.example.com/"]);
        assert_eq!(relays_of(&reach), Relays::Own("https://relay.example.com/".into()));
        assert_eq!(relays_of(&reach[..2]), Relays::Off);
        assert!(super::address(&HostId("not a key".into()), &reach).is_err());
        let asking = ["https://s3cr3t@relay.example.com".to_owned()];
        let address = super::address(&host, &asking).unwrap();
        assert_eq!(address.relay_urls().map(ToString::to_string).collect::<Vec<_>>(), ["https://relay.example.com/"]);
        assert_eq!(relays_of(&asking), Relays::Own(asking[0].clone()));
    }

    #[test]
    fn public_n0_relays_and_tailscale_entries_classify_accurately() {
        let public = vec![
            "192.168.1.240:55399".to_owned(),
            "100.77.132.90:55399".to_owned(),
            "https://aps1-1.relay.n0.iroh.link./".to_owned(),
        ];
        assert_eq!(relays_of(&public), Relays::Public);
        assert_eq!(relays_of(&["192.168.1.240:55399".to_owned(), PUBLIC_RELAY_HINT.to_owned()]), Relays::Public);

        let ts_ip = vec!["192.168.1.240:55399".to_owned(), "100.77.132.90:55399".to_owned()];
        assert_eq!(relays_of(&ts_ip), Relays::Tailscale);

        let ts_dns = vec!["192.168.1.240:55399".to_owned(), "ts:rockypc.tail1234.ts.net:55399".to_owned()];
        assert_eq!(relays_of(&ts_dns), Relays::Tailscale);

        let host = HostId(name_of(SecretKey::generate().public()));
        let addr = address(&host, &public).unwrap();
        let others = on_other_relays(&addr, &public_relays());
        assert_eq!(others.len(), 3, "the other default n0 relays");
        assert!(others.iter().all(|other| other.id == addr.id && other.ip_addrs().next().is_none()));
        assert!(others.iter().flat_map(EndpointAddr::relay_urls).all(|url| !url.to_string().contains("aps1-1")));
    }

    #[test]
    fn lan_interface_discovery_keeps_outward_and_all_non_tailnet_ipv4s_without_duplicates() {
        let addrs = collect_near_addrs(
            55399,
            Some("172.24.0.1".parse().unwrap()),
            [
                "172.24.0.1".parse().unwrap(),
                "192.168.1.88".parse().unwrap(),
                "100.77.132.90".parse().unwrap(),
                "127.0.0.1".parse().unwrap(),
                "fe80::1".parse().unwrap(),
            ],
        );
        assert_eq!(addrs, vec!["172.24.0.1:55399", "192.168.1.88:55399", "127.0.0.1:55399"]);
    }

    #[test]
    fn remote_reach_strips_peer_loopback_while_preserving_pure_loopback_reach() {
        let host = HostId(name_of(SecretKey::generate().public()));
        let remote_reach = vec![
            "192.168.1.240:61880".to_owned(),
            "203.211.106.43:61880".to_owned(),
            "127.0.0.1:61880".to_owned(),
            "https://aps1-1.relay.n0.iroh.link./".to_owned(),
        ];
        let addr = address(&host, &remote_reach).unwrap();
        assert!(
            !addr.ip_addrs().any(|sock| sock.ip().is_loopback()),
            "remote reach with WAN/LAN/relay entries must strip peer 127.0.0.1 so dialer never probes its own loopback: {:?}",
            addr
        );

        let local_only = vec!["127.0.0.1:61880".to_owned()];
        let local_addr = address(&host, &local_only).unwrap();
        assert_eq!(local_addr.ip_addrs().map(ToString::to_string).collect::<Vec<_>>(), vec!["127.0.0.1:61880"]);
    }
}
