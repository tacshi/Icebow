//! The links between this host and the other computers, over which either one opens what it wants.

use std::{collections::HashMap, sync::Arc};

use icebow_proto::HostId;
use tokio::sync::{mpsc, watch};

use crate::{
    Transport,
    conn::{ConnId, LinkConn},
};

/// Which of the two computers made a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Made {
    Here,
    There,
}

type Place = (HostId, Made);

/// One of each making at most.
#[derive(Clone, Default)]
pub(super) struct Peers(Arc<watch::Sender<HashMap<Place, LinkConn>>>);

/// A link that is kept for as long as this is held, or until another takes its place.
pub(super) struct Kept {
    peers: Peers,
    place: Place,
    id: ConnId,
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.peers.0.send_if_modified(|links| {
            links.get(&self.place).is_some_and(|link| link.stable_id() == self.id)
                && links.remove(&self.place).is_some()
        });
    }
}

impl Peers {
    /// The link that what is opened to `peer` goes by.
    pub(super) fn live(&self, peer: &HostId) -> Option<LinkConn> {
        let links = self.0.borrow();
        let made = |made| links.get(&(peer.clone(), made)).filter(|link| link.close_reason().is_none()).cloned();
        made(Made::There).or_else(|| made(Made::Here))
    }

    /// Keeps `link`, in place of an earlier one of the same making, which it closes.
    pub(super) fn keep(&self, peer: &HostId, made: Made, link: &LinkConn) -> Kept {
        let (place, id) = ((peer.clone(), made), link.stable_id());
        let mut replaced = None;
        self.0.send_modify(|links| replaced = links.insert(place.clone(), link.clone()));
        if let Some(old) = replaced.filter(|old| old.stable_id() != id) {
            old.close(0, b"replaced");
        }
        Kept { peers: self.clone(), place, id }
    }

    /// Says how what is opened to `peer` goes, now and each time that changes, also as another link
    /// takes over, until there is none. Nothing when there is none now.
    pub(super) fn ways(&self, peer: &HostId) -> Option<mpsc::UnboundedReceiver<Transport>> {
        self.live(peer)?;
        let (tell, told) = mpsc::unbounded_channel();
        let (peers, peer) = (self.clone(), peer.clone());
        tokio::spawn(async move {
            let mut changes = peers.0.subscribe();
            let follow = async {
                loop {
                    changes.mark_unchanged();
                    let Some(link) = peers.live(&peer) else { return };
                    let goes = async {
                        let tell = |way| {
                            let _ = tell.send(way);
                        };
                        link.clone().watch_transport(tell).await;
                        link.closed().await;
                    };
                    tokio::select! {
                        () = goes => {}
                        _ = changes.changed() => {}
                    }
                }
            };
            tokio::select! {
                () = tell.closed() => {}
                () = follow => {}
            }
        });
        Some(told)
    }
}
