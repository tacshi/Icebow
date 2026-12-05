use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    path::Path,
    str::FromStr,
    sync::OnceLock,
};

use alton_proto::HostId;
use anyhow::{Context, Result};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey,
    endpoint::{RecvStream, SendStream, presets},
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("alton-link")
            .enable_all()
            .build()
            .expect("a runtime for the link")
    })
}

#[derive(Clone, PartialEq, Eq)]
pub enum Relays {
    Public,
    Own(String),
    Off,
}

impl std::fmt::Debug for Relays {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Relays::Public => out.write_str("Public"),
            Relays::Off => out.write_str("Off"),
            Relays::Own(own) => {
                if let Some((scheme, rest)) = own.split_once("://")
                    && let Some((_, at)) = rest.split_once('@')
                {
                    write!(out, "Own({scheme}://<redacted>@{at})")
                } else {
                    write!(out, "Own({own})")
                }
            }
        }
    }
}

impl Relays {
    pub fn named(text: &str) -> Result<Relays, String> {
        match text.trim() {
            "public" => Ok(Relays::Public),
            "off" => Ok(Relays::Off),
            own if relay(own).is_some() => Ok(Relays::Own(own.to_owned())),
            other => Err(format!("`{other}` is not `public`, `off` or a relay's address (https://…)")),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Relays::Public => "public",
            Relays::Off => "off",
            Relays::Own(own) => own,
        }
    }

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

fn relay(place: &str) -> Option<(RelayUrl, Option<&str>)> {
    let (scheme, rest) = place.split_once("://").filter(|(scheme, _)| matches!(*scheme, "http" | "https"))?;
    let (token, at) = match rest.split_once('@') {
        Some((token, at)) if !token.is_empty() && !token.contains('/') => (Some(token), at),
        _ => (None, rest),
    };
    let url = RelayUrl::from_str(&format!("{scheme}://{at}")).ok()?;
    Some((url, token))
}

pub(crate) const ALPN: &[u8] = b"alton/link/1";

const HEADER: usize = 4096;

pub(crate) const PROBE_CLOSED: u8 = 0;
pub(crate) const PROBE_OPEN: u8 = 1;
pub(crate) const PROBE_DENIED: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "open", rename_all = "snake_case")]
pub(crate) enum Open {
    Control {},
    Pair {
        name: String,
        #[serde(default)]
        far: bool,
    },
    Tcp {
        port: u16,
    },
    Probe {
        port: u16,
    },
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

pub fn valid_host(host: &HostId) -> bool {
    EndpointId::from_str(&host.0).is_ok()
}

pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(folder) = path.parent() {
        if !folder.exists() {
            std::fs::create_dir_all(folder).with_context(|| format!("could not make {}", folder.display()))?;
        }
        #[cfg(unix)]
        if let Ok(meta) = std::fs::metadata(folder) {
            use std::os::unix::fs::PermissionsExt;
            let tightened = meta.permissions().mode() & 0o700;
            if (meta.permissions().mode() & 0o777) != tightened {
                let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(tightened));
            }
        }
    }
    #[cfg(unix)]
    {
        use std::{
            io::Write,
            os::unix::fs::{OpenOptionsExt, PermissionsExt},
        };
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("could not write {}", path.display()))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        file.write_all(bytes).with_context(|| format!("could not write {}", path.display()))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes).with_context(|| format!("could not write {}", path.display()))?;
    }
    Ok(())
}

pub(crate) fn identity(path: &Path) -> Result<SecretKey> {
    if let Ok(kept) = std::fs::read_to_string(path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Some(folder) = path.parent()
                && let Ok(meta) = std::fs::metadata(folder)
            {
                let tightened = meta.permissions().mode() & 0o700;
                if (meta.permissions().mode() & 0o777) != tightened {
                    let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(tightened));
                }
            }
            if let Ok(meta) = std::fs::metadata(path) {
                let tightened = meta.permissions().mode() & 0o600;
                if (meta.permissions().mode() & 0o777) != tightened {
                    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(tightened));
                }
            }
        }
        return SecretKey::from_str(kept.trim()).ok().with_context(|| format!("{} is not a key", path.display()));
    }
    let key = SecretKey::generate();
    let hex: String = key.to_bytes().iter().map(|byte| format!("{byte:02x}")).collect();
    write_private(path, hex.as_bytes())?;
    Ok(key)
}

pub(crate) fn secret() -> String {
    SecretKey::generate().to_bytes()[..16].iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn id_of(path: &Path) -> Result<String> {
    Ok(name_of(identity(path)?.public()))
}

pub(crate) async fn endpoint(key: SecretKey, accepts: bool, relays: &Relays, port: Option<u16>) -> Result<Endpoint> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut builder = Endpoint::builder(presets::Minimal).secret_key(key).relay_mode(relays.mode());
    if let Some(port) = port {
        builder = builder.bind_addr((Ipv4Addr::UNSPECIFIED, port)).ok().context("that is not a port to listen on")?;
    }
    if accepts {
        builder = builder.alpns(vec![ALPN.to_vec()]);
    }
    Ok(builder.bind().await?)
}

pub(crate) fn port_of(endpoint: &Endpoint) -> Option<u16> {
    endpoint.bound_sockets().iter().find(|bound| bound.is_ipv4()).map(SocketAddr::port)
}

pub(crate) fn name_of(id: EndpointId) -> String {
    id.to_string()
}

pub(crate) fn near(endpoint: &Endpoint) -> Vec<String> {
    let Some(port) = port_of(endpoint) else { return Vec::new() };
    let mut near = vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port)).to_string()];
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

fn on_tailnet(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => matches!(ip.octets(), [100, 64..=127, _, _]),
        IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

pub(crate) fn tailnet(endpoint: &Endpoint) -> Vec<SocketAddr> {
    endpoint.addr().ip_addrs().copied().filter(|at| on_tailnet(at.ip())).collect()
}

pub(crate) fn reach(endpoint: &Endpoint, relays: &Relays) -> Vec<String> {
    let mut reach = near(endpoint);
    for at in tailnet(endpoint).iter().map(ToString::to_string) {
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

pub(crate) fn invite_reach(reach: &[String]) -> Vec<String> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let now_secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let bucket = now_secs / 300;
    reach
        .iter()
        .map(|place| {
            if let Some((scheme, rest)) = place.split_once("://")
                && matches!(scheme, "http" | "https")
                && let Some((token, at)) = rest.split_once('@')
                && !token.is_empty()
                && !token.contains('/')
                && !token.starts_with("invite_")
                && RelayUrl::from_str(&format!("{scheme}://{at}")).is_ok()
                && let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(token.as_bytes())
            {
                mac.update(format!("alton-relay-invite:{bucket}").as_bytes());
                let full = mac.finalize().into_bytes();
                let tag: String = full[..16].iter().map(|b| format!("{b:02x}")).collect();
                format!("{scheme}://invite_{bucket}_{tag}@{at}")
            } else {
                place.clone()
            }
        })
        .collect()
}

pub(crate) fn relays_of(reach: &[String]) -> Relays {
    reach
        .iter()
        .find(|place| matches!(relay(place), Some((_, Some(_)))))
        .or_else(|| reach.iter().find(|place| relay(place).is_some()))
        .map_or(Relays::Off, |relay| Relays::Own(relay.clone()))
}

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
        assert_eq!(relays_of(&reach), Relays::Own("https://relay.example.com/".into()));
        assert_eq!(relays_of(&reach[..2]), Relays::Off);
        assert!(super::address(&HostId("not a key".into()), &reach).is_err());
        let asking = ["https://s3cr3t@relay.example.com".to_owned()];
        let address = super::address(&host, &asking).unwrap();
        assert_eq!(address.relay_urls().map(ToString::to_string).collect::<Vec<_>>(), ["https://relay.example.com/"]);
        assert_eq!(relays_of(&asking), Relays::Own(asking[0].clone()));
    }
}
