//! Where a link's relays are: the person's choice of them (`Relays`), the places a host's reach
//! names them by (`https://<token>@relay.example.com`, or the public ones), and the short-lived
//! invite tokens a host hands out for its own relay. Both the carrier, which dials through them,
//! and the proxy, which decides how to reach them, read it.

use std::{net::SocketAddr, str::FromStr};

use iroh::{RelayMap, RelayMode, RelayUrl};

use crate::tailscale::{self, on_tailnet};

pub(crate) const PUBLIC_RELAY_HINT: &str = "relay:public";

#[derive(Clone, PartialEq, Eq)]
pub enum Relays {
    Public,
    Tailscale,
    Own(String),
    Off,
}

impl std::fmt::Debug for Relays {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Relays::Public => out.write_str("Public"),
            Relays::Tailscale => out.write_str("Tailscale"),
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
            "tailscale" => Ok(Relays::Tailscale),
            "off" => Ok(Relays::Off),
            own if relay(own).is_some() => Ok(Relays::Own(own.to_owned())),
            other => Err(format!("`{other}` is not `public`, `tailscale`, `off` or a relay's address (https://…)")),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Relays::Public => "public",
            Relays::Tailscale => "tailscale",
            Relays::Off => "off",
            Relays::Own(own) => own,
        }
    }

    pub(crate) fn mode(&self) -> RelayMode {
        match self {
            Relays::Public => RelayMode::Default,
            Relays::Tailscale | Relays::Off => RelayMode::Disabled,
            Relays::Own(own) => match relay(own) {
                Some((own, Some(token))) => RelayMode::Custom(RelayMap::from(own).with_auth_token(token)),
                Some((own, None)) => RelayMode::Custom(RelayMap::from(own)),
                None => RelayMode::Disabled,
            },
        }
    }
}

pub(crate) fn relay(place: &str) -> Option<(RelayUrl, Option<&str>)> {
    let (scheme, rest) = place.split_once("://").filter(|(scheme, _)| matches!(*scheme, "http" | "https"))?;
    let (token, at) = match rest.split_once('@') {
        Some((token, at)) if !token.is_empty() && !token.contains('/') => (Some(token), at),
        _ => (None, rest),
    };
    let url = RelayUrl::from_str(&format!("{scheme}://{at}")).ok()?;
    Some((url, token))
}

pub(crate) fn relay_host_of(place: &str) -> Option<String> {
    let (url, _) = relay(place)?;
    url.host_str().map(str::to_owned)
}

pub(crate) fn is_public_relay_url(url: &RelayUrl) -> bool {
    let Some(host) = url.host_str() else { return false };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host.ends_with(".relay.n0.iroh.link")
        || host.ends_with(".staging-relay.n0.iroh.link")
        || host.ends_with(".relay.n0.iroh-canary.iroh.link")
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
                && !token.starts_with("dev_")
                && RelayUrl::from_str(&format!("{scheme}://{at}")).is_ok()
                && let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(token.as_bytes())
            {
                mac.update(format!("icebow-relay-invite:{bucket}").as_bytes());
                let full = mac.finalize().into_bytes();
                let tag: String = full[..16].iter().map(|b| format!("{b:02x}")).collect();
                format!("{scheme}://invite_{bucket}_{tag}@{at}")
            } else {
                place.clone()
            }
        })
        .collect()
}

/// Replaces any static self-hosted relay master token in `reach` with a per-device HMAC credential
/// bound to `device` (`dev_<device>_<hmac>`), so paired devices never receive the master relay
/// token and can be individually revoked on `icebow-relay`.
pub fn device_reach(reach: &[String], device: &icebow_proto::DeviceId) -> Vec<String> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let dev = device.0.trim();
    if dev.is_empty() || !dev.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.')) {
        return reach.to_vec();
    }
    reach
        .iter()
        .map(|place| {
            if let Some((scheme, rest)) = place.split_once("://")
                && matches!(scheme, "http" | "https")
                && let Some((token, at)) = rest.split_once('@')
                && !token.is_empty()
                && !token.contains('/')
                && !token.starts_with("invite_")
                && !token.starts_with("dev_")
                && RelayUrl::from_str(&format!("{scheme}://{at}")).is_ok()
                && let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(token.as_bytes())
            {
                mac.update(format!("icebow-relay-device:{dev}").as_bytes());
                let full = mac.finalize().into_bytes();
                let tag: String = full[..16].iter().map(|b| format!("{b:02x}")).collect();
                format!("{scheme}://dev_{dev}_{tag}@{at}")
            } else {
                place.clone()
            }
        })
        .collect()
}

pub(crate) fn relays_of(reach: &[String]) -> Relays {
    if let Some(own) = reach.iter().find(|place| matches!(relay(place), Some((_, Some(_))))) {
        return Relays::Own(own.clone());
    }
    if reach.iter().any(|place| {
        place == PUBLIC_RELAY_HINT || matches!(relay(place), Some((url, None)) if is_public_relay_url(&url))
    }) {
        return Relays::Public;
    }
    if let Some(own) = reach.iter().find(|place| relay(place).is_some()) {
        return Relays::Own(own.clone());
    }
    if reach.iter().any(|place| {
        tailscale::parse_magic_dns(place).is_some()
            || tailscale::parse_tsnet_entry(place).is_some()
            || place.parse::<SocketAddr>().is_ok_and(|addr| on_tailnet(addr.ip()))
    }) {
        return Relays::Tailscale;
    }
    Relays::Off
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_of_relays_reads_as_a_person_writes_it() {
        assert_eq!(Relays::named(" public\n"), Ok(Relays::Public));
        assert_eq!(Relays::named("tailscale"), Ok(Relays::Tailscale));
        assert_eq!(Relays::named("off"), Ok(Relays::Off));
        let own = "https://relay.example.com";
        assert_eq!(Relays::named(own), Ok(Relays::Own(own.into())));
        assert_eq!(Relays::named(own).unwrap().name(), own);
        assert!(Relays::named("relay.example.com").unwrap_err().contains("is not `public`, `tailscale`, `off`"));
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

        let scoped =
            device_reach(&[asking.to_owned(), "127.0.0.1:4433".to_owned()], &icebow_proto::DeviceId("phone-1".into()));
        assert_eq!(scoped[1], "127.0.0.1:4433");
        let (scoped_url, scoped_tok) = relay(&scoped[0]).unwrap();
        assert_eq!(scoped_url.to_string(), "https://relay.example.com/");
        let tok = scoped_tok.expect("per-device token");
        assert!(tok.starts_with("dev_phone-1_"), "unexpected token: {tok}");
        assert!(!tok.contains("00112233445566778899aabbccddeeff"));
    }
}
