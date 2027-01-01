//! Where this host tells others that it is: those it is linked with, whoever it invites, and those nearby.

use std::{net::IpAddr, time::Duration};

use icebow_proto::HostId;
use iroh::Endpoint;
use tokio::{sync::watch, task::spawn_blocking, time::timeout};

use crate::{
    nearby::{self, Announced},
    reach::{self, Tailnet},
    relays::Relays,
};

/// How long it waits for a relay before it tells where it is without one.
const RELAY_WAIT: Duration = Duration::from_secs(6);

pub(super) struct Advert {
    endpoint: Endpoint,
    relays: Relays,
    facts: watch::Sender<Facts>,
    reach: watch::Sender<Vec<String>>,
    near: watch::Sender<Vec<String>>,
}

/// What the endpoint does not know by itself.
#[derive(Clone, Default, PartialEq, Eq)]
struct Facts {
    tailnet: Tailnet,
    /// The `tsnet:` entries of the doors that it opened at the addresses of the system's Tailscale.
    fronts: Vec<String>,
}

/// The addresses of this computer on a tailnet, as it is told of them.
pub(super) struct TailnetIps(watch::Receiver<Facts>);

impl TailnetIps {
    /// What they are, at once at first, and then whenever something of it changes.
    pub(super) async fn next(&mut self) -> Option<Vec<IpAddr>> {
        self.0.changed().await.ok()?;
        Some(self.0.borrow_and_update().tailnet.ips.clone())
    }
}

impl Facts {
    fn all(&self) -> Tailnet {
        let mut all = self.tailnet.clone();
        add(&mut all.tsnet, &self.fronts);
        all
    }
}

fn add<T: Clone + PartialEq>(to: &mut Vec<T>, more: &[T]) {
    for one in more {
        if !to.contains(one) {
            to.push(one.clone());
        }
    }
}

/// Has `slot` hold what `next` finds, and whoever watches it told where that is something else. It is found
/// while nobody else can tell, so that of two at the same time the later one is also what stays.
fn tell<T: PartialEq>(slot: &watch::Sender<T>, next: impl FnOnce() -> T) -> bool {
    slot.send_if_modified(|now| {
        let next = next();
        let changes = *now != next;
        *now = next;
        changes
    })
}

impl Advert {
    pub(super) fn new(endpoint: Endpoint, relays: Relays) -> Self {
        let told = Self {
            endpoint,
            relays,
            facts: watch::Sender::default(),
            reach: watch::Sender::default(),
            near: watch::Sender::default(),
        };
        told.refresh();
        told
    }

    /// Looks where it is now. Gives whether that is elsewhere for those that it is linked with.
    pub(super) fn refresh(&self) -> bool {
        tell(&self.near, || reach::near(&self.endpoint));
        tell(&self.reach, || reach::own(&self.endpoint, &self.relays, &self.facts.borrow().all()))
    }

    fn learn(&self, change: impl FnOnce(&mut Facts)) -> bool {
        let learned = self.facts.send_if_modified(|facts| {
            let before = facts.clone();
            change(facts);
            *facts != before
        });
        learned && self.refresh()
    }

    /// Takes what is known of this computer on a tailnet, and what was known before for what `tsnet` lacks.
    pub(super) fn set_tailnet(&self, ips: Vec<IpAddr>, dns: Option<String>, tsnet: Option<Vec<String>>) -> bool {
        self.learn(|Facts { tailnet, .. }| {
            let tsnet = tsnet.unwrap_or_else(|| std::mem::take(&mut tailnet.tsnet));
            *tailnet = Tailnet { ips, dns, tsnet };
        })
    }

    pub(super) fn set_fronts(&self, fronts: Vec<String>) {
        self.learn(|facts| facts.fronts = fronts);
    }

    pub(super) fn tailnet_ips(&self) -> TailnetIps {
        let mut facts = self.facts.subscribe();
        facts.mark_changed();
        TailnetIps(facts)
    }

    /// Tells those that it is linked with where it will be once it listens by `next`, and with `more` known of
    /// it on a tailnet.
    pub(super) fn announce_for(&self, next: &Relays, more: Tailnet) -> Vec<String> {
        let mut on = self.facts.borrow().all();
        add(&mut on.ips, &more.ips);
        add(&mut on.tsnet, &more.tsnet);
        on.dns = more.dns.or(on.dns);
        let from = if *next == self.relays { reach::own } else { reach::upcoming };
        let will_be = from(&self.endpoint, next, &on);
        if !will_be.is_empty() {
            tell(&self.reach, || will_be.clone());
        }
        will_be
    }

    pub(super) fn watch(&self) -> watch::Receiver<Vec<String>> {
        self.reach.subscribe()
    }

    /// Where it is, once it had the time to find a relay where it goes by one.
    pub(super) async fn reach(&self) -> Vec<String> {
        if matches!(self.relays, Relays::Public | Relays::Own(_)) {
            let _ = timeout(RELAY_WAIT, self.endpoint.online()).await;
        }
        self.refresh();
        self.reach.borrow().clone()
    }

    /// Has those nearby find `host` where it is, until it is told to stop.
    pub(super) async fn announce_nearby(&self, host: HostId, mut stop: watch::Receiver<bool>) {
        let mut near = self.near.subscribe();
        let (mut at, mut announced) = (Vec::new(), None::<Announced>);
        loop {
            let now = near.borrow_and_update().clone();
            if now != at {
                at.clone_from(&now);
                let (host, before) = (host.clone(), announced.take());
                // The system may take a moment for either.
                let announces = spawn_blocking(move || {
                    before.into_iter().for_each(Announced::withdraw);
                    nearby::announce_host(&host, &now)
                });
                announced = announces.await.ok().flatten();
            }
            tokio::select! {
                _ = stop.wait_for(|stop| *stop) => break,
                moved = near.changed() => if moved.is_err() { break },
            }
        }
        let _ = spawn_blocking(move || announced.into_iter().for_each(Announced::withdraw)).await;
    }
}
