//! Has a host notice that the network changed, or that it lost its relay, when the system tells nothing.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use iroh::{Endpoint, EndpointAddr, Watcher};
use tokio::time::{Instant, MissedTickBehavior, interval_at, timeout};

use super::advert::Advert;
use crate::{
    carrier::{self, ALPN},
    nearby::lan,
    reach,
    relays::Relays,
};

pub(super) const INTERVAL: Duration = Duration::from_secs(30);
const LONGEST_WAIT: Duration = Duration::from_secs(300);
const SELF_PROBE_ONLINE: Duration = Duration::from_secs(15);
const SELF_PROBE_WAIT: Duration = Duration::from_secs(15);

/// Has all that depends on the network look again, for when this computer may be on another.
pub(super) async fn network_changed(endpoint: &Endpoint) {
    endpoint.network_change().await;
    lan::look_again();
}

/// The addresses that this computer has on its networks.
fn places(near: Vec<String>, tailnet: &[SocketAddr]) -> Vec<String> {
    let mut places = near;
    places.extend(tailnet.iter().map(SocketAddr::to_string));
    places.sort();
    places.dedup();
    places
}

struct Health {
    /// How often it is looked at.
    every: Duration,
    places: Vec<String>,
    /// How many times it was to no avail that all looked again, and until when it is left at that.
    in_vain: u32,
    rests_until: Option<Instant>,
}

impl Health {
    fn at(places: Vec<String>, every: Duration) -> Self {
        Self { every, places, in_vain: 0, rests_until: None }
    }

    /// Starts over, now that the endpoint is somewhere else. Gives whether this computer is.
    fn moves_to(&mut self, places: Vec<String>) -> bool {
        let moved = places != self.places;
        *self = Self::at(places, self.every);
        moved
    }

    fn recovered(&mut self) {
        (self.in_vain, self.rests_until) = (0, None);
    }

    /// Whether all is to look at the network again, now that this computer is at `places`, and with a relay
    /// where it is `relayed`. It is less and less often while that does not help.
    fn needs_look(&mut self, relays: &Relays, relayed: bool, places: Vec<String>, now: Instant) -> bool {
        let moved = places != self.places;
        if moved || relayed {
            self.recovered();
        }
        let lost = !relayed && matches!(relays, Relays::Public | Relays::Own(_));
        if !moved && (!lost || self.rests_until.is_some_and(|until| now < until)) {
            return false;
        }
        self.places = places;
        if lost {
            let rest = self.every.saturating_mul(1 << self.in_vain.min(4)).min(LONGEST_WAIT);
            self.in_vain += 1;
            self.rests_until = Some(now + rest);
        }
        true
    }
}

/// Keeps `advert` to where `endpoint` is, for as long as that is open.
pub(super) async fn look_after(endpoint: Endpoint, relays: Relays, advert: Arc<Advert>, every: Duration) {
    let places = || places(reach::near(&endpoint), &reach::tailnet(&endpoint));
    let (mut addresses, mut home_relay) = (endpoint.watch_addr(), endpoint.home_relay_status());
    let mut health = Health::at(places(), every);
    let mut looks = interval_at(Instant::now() + every, every);
    looks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = endpoint.closed() => return,
            moved = addresses.updated() => match moved {
                Ok(_) => {
                    if health.moves_to(places()) {
                        lan::look_again();
                    }
                }
                Err(_) => return,
            },
            changed = home_relay.updated() => match changed {
                Ok(_) if carrier::has_connected_relay(&endpoint) => health.recovered(),
                Ok(_) => {}
                Err(_) => return,
            },
            _ = looks.tick() => {
                let relayed = carrier::has_connected_relay(&endpoint);
                if !health.needs_look(&relays, relayed, places(), Instant::now()) {
                    continue;
                }
                network_changed(&endpoint).await;
            }
        }
        advert.refresh();
    }
}

/// Whether a stranger can reach `endpoint` through the relay it believes it is homed on.
///
/// `home_relay_status` only reports this endpoint's side of the relay session. When another
/// process registers the same key, `iroh-relay` deactivates this session with
/// `SameEndpointIdConnected` but keeps answering its pings, so the endpoint still reports
/// connected while every packet for this host goes elsewhere. This dials the host from a fresh
/// relay-only endpoint, as a remote computer would. Returns `None` when the answer is unknown:
/// no connected home relay, or the probe could not reach a relay itself.
pub(super) async fn reachable_through_relay(endpoint: &Endpoint, relays: &Relays) -> Option<bool> {
    let home = carrier::connected_relay_urls(endpoint).into_iter().next()?;
    let probe = carrier::relay_probe_endpoint(relays).await.ok()?;
    let reached = if timeout(SELF_PROBE_ONLINE, probe.online()).await.is_err() {
        None
    } else {
        let to = EndpointAddr::new(endpoint.id()).with_relay_url(home);
        let connection = timeout(SELF_PROBE_WAIT, probe.connect(to, ALPN)).await;
        Some(connection.is_ok_and(|connection| {
            connection.is_ok_and(|open| {
                open.close(0u32.into(), b"probe");
                true
            })
        }))
    };
    probe.close().await;
    reached
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_looks_again_once_it_moved_or_lost_its_relay_and_less_often_while_that_is_in_vain() {
        let near = vec!["192.168.1.240:61880".to_owned(), "127.0.0.1:61880".to_owned()];
        let with_tailscale = places(near.clone(), &["100.77.132.90:61880".parse().unwrap()]);
        let without = places(near, &[]);
        let every = Duration::from_secs(30);
        let began = Instant::now();
        let public = Relays::Public;
        let looks = |relays: &Relays, relayed, before: &Vec<String>, now: &Vec<String>| {
            Health::at(before.clone(), every).needs_look(relays, relayed, now.clone(), began)
        };
        assert!(looks(&public, true, &with_tailscale, &without), "Tailscale was turned off");
        assert!(looks(&public, false, &without, &without), "no relay is connected");
        assert!(looks(&Relays::Own("https://relay.example.com".into()), false, &without, &without));
        assert!(!looks(&public, true, &without, &without));
        assert!(!looks(&Relays::Off, false, &without, &without));
        assert!(!looks(&Relays::Tailscale, false, &with_tailscale, &with_tailscale));

        let mut health = Health::at(without.clone(), every);
        let looked: Vec<u64> = (0..40)
            .map(|nth| nth * 30)
            .filter(|at| health.needs_look(&public, false, without.clone(), began + Duration::from_secs(*at)))
            .collect();
        assert_eq!(looked, [0, 30, 90, 210, 450, 750, 1050]);
        assert!(health.needs_look(&public, false, with_tailscale, began + Duration::from_secs(1051)), "it moved");
    }
}
