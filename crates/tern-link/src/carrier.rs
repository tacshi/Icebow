//! The carrier between machines: iroh, which gives each machine a key of its own and an
//! encrypted connection to a peer it can reach (`docs/protocol.md`, "The link"). Each machine
//! is known by its key and nothing else: no account, and no service in between on one network.
//!
//! One connection per device. Every stream on it starts with one small header ([`Open`]) that
//! says what the stream is, and then carries that thing's own bytes.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    path::Path,
    str::FromStr,
};

use anyhow::{Context, Result};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey,
    endpoint::{RecvStream, SendStream, presets},
};
use serde::{Deserialize, Serialize};
use tern_proto::HostId;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Which relays a machine uses on the link. Two machines on one network reach each other
/// directly. Across networks (a phone on mobile data) the first contact goes through a relay,
/// which carries bytes it cannot read and steps aside where a direct path can be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Relays {
    /// iroh's public relays, run by its makers.
    Public,
    /// A relay of one's own, by its address as the relay gives it: with the token it asks for,
    /// if it asks for one, before its name (`https://token@relay.example.com`).
    Own(String),
    /// None: the link works on one machine and one network only.
    Off,
}

impl Relays {
    /// Reads a choice as a person writes it: `public`, `off`, or a relay's address.
    pub fn named(text: &str) -> Result<Relays, String> {
        match text.trim() {
            "public" => Ok(Relays::Public),
            "off" => Ok(Relays::Off),
            own if relay(own).is_some() => Ok(Relays::Own(own.to_owned())),
            other => Err(format!("`{other}` is not `public`, `off` or a relay's address (https://…)")),
        }
    }

    /// The choice as [`Relays::named`] reads it.
    pub fn name(&self) -> &str {
        match self {
            Relays::Public => "public",
            Relays::Off => "off",
            Relays::Own(own) => own,
        }
    }

    /// The choice as the carrier takes it.
    pub(crate) fn mode(&self) -> RelayMode {
        match self {
            Relays::Public => RelayMode::Default,
            Relays::Off => RelayMode::Disabled,
            Relays::Own(own) => match relay(own) {
                Some((own, Some(token))) => RelayMode::Custom(RelayMap::from(own).with_auth_token(token)),
                Some((own, None)) => RelayMode::Custom(RelayMap::from(own)),
                None => RelayMode::Disabled,
            },
        }
    }
}

/// A relay's address as a person is given it and a pairing code carries it, taken apart: where
/// the relay is, and the token it asks for, which is written before its name. None if `place`
/// is not a relay's address (a host's own address has no `http` before it).
fn relay(place: &str) -> Option<(RelayUrl, Option<&str>)> {
    let (scheme, rest) = place.split_once("://").filter(|(scheme, _)| scheme.starts_with("http"))?;
    let (token, at) = match rest.split_once('@') {
        Some((token, at)) if !token.is_empty() && !token.contains('/') => (Some(token), at),
        _ => (None, rest),
    };
    let url = RelayUrl::from_str(&format!("{scheme}://{at}")).ok()?;
    Some((url, token))
}

/// The link's name in the connection's handshake.
pub(crate) const ALPN: &[u8] = b"tern/link/1";

/// The longest a stream's header may be.
const HEADER: usize = 4096;

/// What a stream is, said first on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "open", rename_all = "snake_case")]
pub(crate) enum Open {
    /// The control stream: after this, the same frames the host's own screen speaks, to a
    /// device the host trusts.
    Control {},
    /// A new device asks to be paired (`pairing`), by the digits the host shows or, `far`, by
    /// its long code. `name` is what the device calls itself.
    Pair {
        name: String,
        #[serde(default)]
        far: bool,
    },
    /// One TCP connection to a result's port on the host's loopback.
    Tcp { port: u16 },
}

pub(crate) async fn send_open(send: &mut SendStream, open: &Open) -> Result<()> {
    let body = serde_json::to_vec(open)?;
    send.write_u16(u16::try_from(body.len())?).await?;
    send.write_all(&body).await?;
    Ok(())
}

pub(crate) async fn recv_open(recv: &mut RecvStream) -> Result<Open> {
    let len = recv.read_u16().await? as usize;
    anyhow::ensure!(len <= HEADER, "a stream's header is too long");
    let mut body = vec![0; len];
    recv.read_exact(&mut body).await?;
    Ok(serde_json::from_slice(&body)?)
}

/// This machine's key on the link, kept in `path` and made the first time it is asked for.
/// Whoever holds it is this machine to its peers, so only the machine's user can read it.
pub(crate) fn identity(path: &Path) -> Result<SecretKey> {
    if let Ok(kept) = std::fs::read_to_string(path) {
        return SecretKey::from_str(kept.trim()).ok().with_context(|| format!("{} is not a key", path.display()));
    }
    let key = SecretKey::generate();
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).with_context(|| format!("could not make {}", folder.display()))?;
    }
    let hex: String = key.to_bytes().iter().map(|byte| format!("{byte:02x}")).collect();
    std::fs::write(path, hex).with_context(|| format!("could not write {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(key)
}

/// Thirty-two letters nobody could guess, from the same source a key is.
pub(crate) fn secret() -> String {
    SecretKey::generate().to_bytes()[..16].iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Who the machine whose key is kept in `path` is on the link. The key is made if there is none.
pub(crate) fn id_of(path: &Path) -> Result<String> {
    Ok(name_of(identity(path)?.public()))
}

/// An endpoint that reaches a peer at the addresses it is given, and through `relays` where it
/// has any: no service looks addresses up. One that `accepts` takes connections on the link.
/// With a `port` it listens there, and fails if that port is taken; with none, on any.
pub(crate) async fn endpoint(key: SecretKey, accepts: bool, relays: &Relays, port: Option<u16>) -> Result<Endpoint> {
    let mut builder = Endpoint::builder(presets::Minimal).secret_key(key).relay_mode(relays.mode());
    if let Some(port) = port {
        builder = builder.bind_addr((Ipv4Addr::UNSPECIFIED, port)).ok().context("that is not a port to listen on")?;
    }
    if accepts {
        builder = builder.alpns(vec![ALPN.to_vec()]);
    }
    Ok(builder.bind().await?)
}

/// The port `endpoint` listens on, which is where its addresses on this machine and its
/// network end.
pub(crate) fn port_of(endpoint: &Endpoint) -> Option<u16> {
    endpoint.bound_sockets().iter().find(|bound| bound.is_ipv4()).map(SocketAddr::port)
}

/// Who an endpoint is, as the protocol names a host or a device.
pub(crate) fn name_of(id: EndpointId) -> String {
    id.to_string()
}

/// Where `endpoint` can be reached on this machine's own network: this machine itself, and its
/// address on the network it reaches the world by.
pub(crate) fn near(endpoint: &Endpoint) -> Vec<String> {
    let Some(port) = port_of(endpoint) else { return Vec::new() };
    let mut near = vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port)).to_string()];
    // Which address this machine has on its network: the one a packet to anywhere would leave
    // by. Nothing is sent.
    let outward = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .and_then(|socket| socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).and_then(|()| socket.local_addr()));
    if let Ok(outward) = outward
        && !outward.ip().is_loopback()
        && !outward.ip().is_unspecified()
    {
        near.push(SocketAddr::new(outward.ip(), port).to_string());
    }
    near
}

/// Whether `ip` is an address on a tailnet. Tailscale gives each machine on one an address in
/// 100.64.0.0/10, and one in fd7a:115c:a1e0::/48, and carries what is sent to either to that
/// machine from whatever network the sender is on, as long as both are on the same tailnet.
fn on_tailnet(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => matches!(ip.octets(), [100, 64..=127, _, _]),
        IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

/// Where `endpoint` can be reached on a tailnet this machine is on: none if it is on none. The
/// endpoint listens on every way the machine has onto a network, and knows each of them, with
/// the port it listens on there.
pub(crate) fn tailnet(endpoint: &Endpoint) -> Vec<SocketAddr> {
    endpoint.addr().ip_addrs().copied().filter(|at| on_tailnet(at.ip())).collect()
}

/// Where `endpoint` can be reached, most direct first: on this machine's own network, on a
/// tailnet it is on, and then through the relay it is connected to, if it uses one of `relays`.
/// A relay of one's own is given as it was chosen, token and all: a device that is told where
/// the host's relay is has to be served by it too.
pub(crate) fn reach(endpoint: &Endpoint, relays: &Relays) -> Vec<String> {
    let mut reach = near(endpoint);
    for at in tailnet(endpoint).iter().map(ToString::to_string) {
        // The way out may be the tailnet itself, where Tailscale carries all of it.
        if !reach.contains(&at) {
            reach.push(at);
        }
    }
    let own = match relays {
        Relays::Own(own) => relay(own).map(|(url, _)| (url, own)),
        _ => None,
    };
    reach.extend(endpoint.addr().relay_urls().map(|connected| match &own {
        Some((url, chosen)) if url == connected => (*chosen).clone(),
        _ => connected.to_string(),
    }));
    reach
}

/// The relays a device uses to reach a host: the one the host's pairing code named, if any.
pub(crate) fn relays_of(reach: &[String]) -> Relays {
    reach.iter().find(|place| relay(place).is_some()).map_or(Relays::Off, |relay| Relays::Own(relay.clone()))
}

/// The address to dial for `host`, from where a pairing code said it can be reached.
pub(crate) fn address(host: &HostId, reach: &[String]) -> Result<EndpointAddr> {
    let id = EndpointId::from_str(&host.0).ok().context("that is not a host's key")?;
    let mut address = EndpointAddr::new(id);
    for place in reach {
        if let Ok(place) = place.parse::<SocketAddr>() {
            address = address.with_ip_addr(place);
        } else if let Some((relay, _)) = relay(place) {
            address = address.with_relay_url(relay);
        }
    }
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_of_relays_reads_as_a_person_writes_it() {
        assert_eq!(Relays::named(" public\n"), Ok(Relays::Public));
        assert_eq!(Relays::named("off"), Ok(Relays::Off));
        let own = "https://relay.example.com";
        assert_eq!(Relays::named(own), Ok(Relays::Own(own.into())));
        assert_eq!(Relays::named(own).unwrap().name(), own);
        assert!(Relays::named("relay.example.com").unwrap_err().contains("is not `public`, `off`"));
        assert!(Relays::named("").is_err());
        // One that asks for a token is written with it, as the relay itself prints it.
        let asking = "https://00112233445566778899aabbccddeeff@relay.example.com";
        assert_eq!(Relays::named(asking), Ok(Relays::Own(asking.into())));
        let (url, token) = relay(asking).unwrap();
        assert_eq!(
            (url.to_string().as_str(), token),
            ("https://relay.example.com/", Some("00112233445566778899aabbccddeeff"))
        );
        assert_eq!(relay(own).unwrap().1, None);
        assert!(relay("127.0.0.1:4433").is_none() && relay("ftp://relay.example.com").is_none());
    }

    #[test]
    fn a_tailnets_addresses_are_tailscales_two_ranges_and_no_others() {
        let on = |ip: &str| on_tailnet(ip.parse().unwrap());
        for tailnet in ["100.64.0.1", "100.77.132.90", "100.127.255.254", "fd7a:115c:a1e0::1", "::ffff:100.100.1.2"] {
            assert!(on(tailnet), "{tailnet} is on a tailnet");
        }
        for other in
            ["100.63.255.255", "100.128.0.1", "192.168.1.20", "10.0.0.1", "127.0.0.1", "fd7a:115c:a1e1::1", "::1"]
        {
            assert!(!on(other), "{other} is not on a tailnet");
        }
    }

    #[test]
    fn a_pairing_codes_places_are_addresses_and_a_relay() {
        let host = HostId(name_of(SecretKey::generate().public()));
        let reach =
            ["127.0.0.1:4433".to_owned(), "192.168.1.20:4433".to_owned(), "https://relay.example.com/".to_owned()];
        let address = address(&host, &reach).unwrap();
        assert_eq!(address.ip_addrs().count(), 2);
        assert_eq!(address.relay_urls().map(ToString::to_string).collect::<Vec<_>>(), ["https://relay.example.com/"]);
        // A device reaches its host through the relay the host named, or through none.
        assert_eq!(relays_of(&reach), Relays::Own("https://relay.example.com/".into()));
        assert_eq!(relays_of(&reach[..2]), Relays::Off);
        assert!(super::address(&HostId("not a key".into()), &reach).is_err());
        // A relay's token goes to the relay, and is no part of where the host is.
        let asking = ["https://s3cr3t@relay.example.com".to_owned()];
        let address = super::address(&host, &asking).unwrap();
        assert_eq!(address.relay_urls().map(ToString::to_string).collect::<Vec<_>>(), ["https://relay.example.com/"]);
        assert_eq!(relays_of(&asking), Relays::Own(asking[0].clone()));
    }
}
