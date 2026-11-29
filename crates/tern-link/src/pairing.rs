//! Pairing a new device with a host (`docs/protocol.md`, "Pairing"): what a host offers, and
//! the exchange by which a device proves it was given that, without saying it.
//!
//! A host offers one pairing at a time, for five minutes, and whichever way it is used ends it:
//! eight digits for a device on its own network, which it announces there while they are good
//! (`nearby`), and the long code's secret for a computer anywhere. Three wrong tries end the
//! digits; the long code's 128 bits are not something to guess. Either is checked by SPAKE2
//! between the two link keys, so a wrong guess teaches nothing that helps the next, and
//! nothing between the two can pass a pairing on to the host.

use std::{
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use anyhow::Context;
use hmac::{Hmac, Mac};
use iroh::{
    Endpoint, EndpointAddr, TransportAddr,
    endpoint::{Connection, RecvStream, SendStream},
};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use tern_proto::{DeviceId, HostId};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{
    Code, Given, Relays,
    carrier::{self, ALPN, Open, address, endpoint, identity, name_of, relays_of, send_open},
    dial::{keep, runtime},
    nearby::{self, Heard},
};

/// How long a pairing is offered, and how many wrong tries end it.
const LASTS: Duration = Duration::from_secs(5 * 60);
const TRIES: u8 = 3;
/// How long a device gives a host to answer, and then to pair it: one that just started may
/// wait for its relay before it says where it can be reached.
const ANSWER: Duration = Duration::from_secs(5);
const PATIENCE: Duration = Duration::from_secs(20);
/// What the longest message in the exchange may be: SPAKE2's are 33 bytes, and where a host
/// can be reached is a few addresses and a relay.
const LONGEST: usize = 4096;

/// What a host answers first to a device that asks to pair.
const GO_ON: u8 = 1;
const NOTHING_OFFERED: u8 = 0;
/// The device brought the digits, and is not on the host's network.
const NOT_FROM_HERE: u8 = 2;

/// What each side proves with: a key both have only if both had the same code.
fn proof(key: &[u8], side: &[u8]) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("any key will do");
    mac.update(side);
    mac.finalize().into_bytes().into()
}

fn proves(key: &[u8], side: &[u8], given: &[u8]) -> bool {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("any key will do");
    mac.update(side);
    mac.verify_slice(given).is_ok()
}

const HOST: &[u8] = b"tern pairing: the host";
const DEVICE: &[u8] = b"tern pairing: the device";

/// What a pairing is checked with: the digits, or the long code's secret, each marked as what
/// it is, so that neither stands for the other.
fn password(far: bool, secret: &str) -> Password {
    Password::new(format!("tern pairing {} {secret}", if far { "far" } else { "near" }))
}

/// The two sides, by their keys: SPAKE2's identities, so that the key each ends with is for
/// these two link keys and no others.
fn sides(device: &DeviceId, host: &HostId) -> (Identity, Identity) {
    (Identity::new(device.0.as_bytes()), Identity::new(host.0.as_bytes()))
}

async fn send_bytes(send: &mut SendStream, bytes: &[u8]) -> anyhow::Result<()> {
    send.write_u16(u16::try_from(bytes.len())?).await?;
    send.write_all(bytes).await?;
    Ok(())
}

async fn recv_bytes(recv: &mut RecvStream) -> anyhow::Result<Vec<u8>> {
    let len = usize::from(recv.read_u16().await?);
    anyhow::ensure!(len <= LONGEST, "a pairing message is too long");
    let mut bytes = vec![0; len];
    recv.read_exact(&mut bytes).await?;
    Ok(bytes)
}

/// The pairing a host offers now. While its digits are good, with tries left, the host is
/// announced on its network.
struct Offer {
    /// None once three wrong tries have ended them.
    code: Option<Code>,
    secret: String,
    until: Instant,
    tries: u8,
    announced: Option<nearby::Announced>,
}

/// The one pairing a host offers, if it offers one.
#[derive(Default)]
pub(crate) struct Offers(Mutex<Option<Offer>>);

impl Offers {
    fn offered(&self) -> MutexGuard<'_, Option<Offer>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Offers a new pairing in place of any other, for `host`, which is announced at `near`,
    /// its addresses on its own network: the digits, and the long code's secret. Call it
    /// inside the host's runtime: at its end the offer is taken back.
    pub(crate) fn make(self: &Arc<Self>, host: &HostId, near: &[String]) -> (Code, String) {
        let (code, secret) = (Code::new(), carrier::secret());
        let until = Instant::now() + LASTS;
        // The offer before is taken back first, its record on the network with it, outside the
        // lock as that can take a moment: the new one has the same name, and Windows would give
        // the new record another ("tern-…(1)"), which it then keeps announcing after the host
        // has gone.
        let before = self.offered().take();
        drop(before);
        let announced = nearby::announce(host, near);
        let offer = Offer { code: Some(code.clone()), secret: secret.clone(), until, tries: TRIES, announced };
        *self.offered() = Some(offer);
        let (offers, made) = (Arc::downgrade(self), secret.clone());
        tokio::spawn(async move {
            tokio::time::sleep_until(until.into()).await;
            if let Some(offers) = offers.upgrade() {
                let mut offered = offers.offered();
                if offered.as_ref().is_some_and(|offer| offer.secret == made) {
                    *offered = None;
                }
            }
        });
        (code, secret)
    }

    /// Offers nothing more: the host is going.
    pub(crate) fn end(&self) {
        *self.offered() = None;
    }

    /// Takes one try at what is offered, for a device that brings the long code (`far`) or the
    /// digits, and is or is not on the host's own network (`near`): what to check it with, or
    /// what to say to it. A device with the digits from elsewhere is told so, at no cost.
    fn try_one(&self, far: bool, near: bool) -> Result<Password, u8> {
        let mut offered = self.offered();
        let Some(offer) = offered.as_mut().filter(|offer| offer.until > Instant::now()) else {
            return Err(NOTHING_OFFERED);
        };
        if far {
            return Ok(password(true, &offer.secret));
        }
        let Some(code) = offer.code.as_ref() else { return Err(NOTHING_OFFERED) };
        if !near {
            return Err(NOT_FROM_HERE);
        }
        offer.tries -= 1;
        Ok(password(false, code.digits()))
    }

    /// How a try came out. A device paired ends the offer; a last wrong try ends its digits,
    /// and the host is no longer announced. The tries left at the digits.
    fn tried(&self, paired: bool) -> u8 {
        let mut offered = self.offered();
        if paired {
            *offered = None;
            return 0;
        }
        let Some(offer) = offered.as_mut() else { return 0 };
        if offer.tries == 0 {
            offer.code = None;
            offer.announced = None;
        }
        offer.tries
    }
}

/// Whether the device on `connection` is on the host's own network: it reached the host
/// directly, from an address that is not out on the internet.
fn near(connection: &Connection) -> bool {
    let local = |ip: IpAddr| match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    };
    let paths = connection.paths();
    let path = paths.iter().find(|path| path.is_selected()).or_else(|| paths.iter().next());
    path.is_some_and(|path| matches!(path.remote_addr(), TransportAddr::Ip(at) if local(at.ip())))
}

impl Offers {
    /// A host's side, on a stream a device opened to pair on `connection`: the device is
    /// `device`, and brings the long code (`far`) or the digits. Once it has proved it,
    /// `admit` is asked to trust it, and answers where `host` can be reached from anywhere,
    /// which the device is told; or nothing, if it could not be trusted after all.
    pub(crate) async fn answer(
        &self,
        (host, device): (&HostId, &DeviceId),
        far: bool,
        connection: &Connection,
        (mut send, mut recv): (SendStream, RecvStream),
        admit: impl AsyncFnOnce() -> Option<Vec<String>>,
    ) -> anyhow::Result<()> {
        let theirs = recv_bytes(&mut recv).await?;
        let password = match self.try_one(far, near(connection)) {
            Ok(password) => password,
            Err(said) => {
                send.write_all(&[said]).await?;
                send.finish()?;
                return Ok(());
            }
        };
        let (device_side, host_side) = sides(device, host);
        let (spake, ours) = Spake2::<Ed25519Group>::start_b(&password, &device_side, &host_side);
        let Ok(key) = spake.finish(&theirs) else {
            self.tried(false);
            anyhow::bail!("a pairing message that is not one");
        };
        send.write_all(&[GO_ON]).await?;
        send_bytes(&mut send, &ours).await?;
        send.write_all(&proof(&key, HOST)).await?;
        let mut given = [0; 32];
        let proved = recv.read_exact(&mut given).await.is_ok() && proves(&key, DEVICE, &given);
        let reach = if proved { admit().await } else { None };
        let left = self.tried(reach.is_some());
        match reach {
            Some(reach) => {
                send.write_all(&[1]).await?;
                send_bytes(&mut send, &serde_json::to_vec(&reach)?).await?;
            }
            None => send.write_all(&[0, left]).await?,
        }
        send.finish()?;
        Ok(())
    }
}

/// Why a device is not paired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairError {
    /// No host on this device's network shows a code now.
    NoneNearby,
    /// This device may not look on its network: its owner said no when the system asked.
    NotAllowed,
    /// The one host heard is one this device would not pair with, and why.
    PassedOver(String),
    /// A host showing a code did not answer, or the host a long code names did not.
    Unreachable,
    /// The host shows no code now: it ran out, or was used.
    NothingOffered,
    /// The digits are for a device on the host's own network, and this one is not.
    NotFromHere,
    /// That is not the code the host shows, with how many tries are left at it.
    Wrong { left: u8 },
    /// This device did not get as far as asking: it could not keep its key, or open its own
    /// end of the link. Why, in words a person can read.
    Device(String),
}

impl PairError {
    /// Which of two reasons says more, for a code tried with several hosts. A host passed
    /// over says most: digits that this computer's own host shows, say, are wrong anywhere
    /// else.
    fn telling(&self) -> u8 {
        match self {
            PairError::PassedOver(_) => 6,
            PairError::Wrong { .. } => 5,
            PairError::NothingOffered => 4,
            PairError::NotFromHere => 3,
            PairError::Device(_) => 2,
            PairError::Unreachable => 1,
            PairError::NoneNearby | PairError::NotAllowed => 0,
        }
    }
}

/// A device's side with one host, from its own end of the link.
async fn ask(
    endpoint: &Endpoint,
    to: EndpointAddr,
    sides: (Identity, Identity),
    password: &Password,
    open: &Open,
) -> Result<Vec<String>, PairError> {
    let gone = |_| PairError::Unreachable;
    let connecting = tokio::time::timeout(ANSWER, endpoint.connect(to, ALPN));
    let connection = connecting.await.ok().and_then(Result::ok).ok_or(PairError::Unreachable)?;
    let (mut send, mut recv) = connection.open_bi().await.map_err(|_| PairError::Unreachable)?;
    send_open(&mut send, open).await.map_err(gone)?;
    let (spake, ours) = Spake2::<Ed25519Group>::start_a(password, &sides.0, &sides.1);
    send_bytes(&mut send, &ours).await.map_err(gone)?;
    match recv.read_u8().await.map_err(|_| PairError::Unreachable)? {
        GO_ON => {}
        NOT_FROM_HERE => return Err(PairError::NotFromHere),
        _ => return Err(PairError::NothingOffered),
    }
    let theirs = recv_bytes(&mut recv).await.map_err(gone)?;
    let mut given = [0; 32];
    recv.read_exact(&mut given).await.map_err(|_| PairError::Unreachable)?;
    // A message that is not one leaves no key, and the proof below fails as a wrong code does.
    let key = spake.finish(&theirs).unwrap_or_default();
    send.write_all(&proof(&key, DEVICE)).await.map_err(|_| PairError::Unreachable)?;
    let host_proved = proves(&key, HOST, &given);
    let taken = recv.read_u8().await.map_err(|_| PairError::Unreachable)?;
    let far = matches!(open, Open::Pair { far: true, .. });
    let answer = if taken == 1 && host_proved {
        let reach = recv_bytes(&mut recv).await.map_err(gone)?;
        serde_json::from_slice(&reach).map_err(|_| PairError::Unreachable)
    } else if far {
        // Nobody guesses a long code's secret: one that is not taken is one that was offered
        // before this one.
        Err(PairError::NothingOffered)
    } else {
        Err(PairError::Wrong { left: recv.read_u8().await.unwrap_or(0) })
    };
    connection.close(0u32.into(), b"paired");
    answer
}

/// Pairs with one host that was heard or named, keeping what this device needs of it in
/// `folder`: its own key for that host, and then who the host is and where it can be reached.
fn pair_at(folder: &Path, heard: &Heard, name: &str, password: &Password, far: bool) -> Result<(), PairError> {
    let key = identity(&folder.join("device.key")).map_err(|why| PairError::Device(format!("{why:#}")))?;
    let device = DeviceId(name_of(key.public()));
    let to = address(&heard.host, &heard.reach).map_err(|_| PairError::Unreachable)?;
    // The digits are for this network: a device asks for a pairing with them by no relay.
    let relays = if far { relays_of(&heard.reach) } else { Relays::Off };
    let open = Open::Pair { name: name.to_owned(), far };
    let reach = runtime().block_on(async {
        let endpoint = endpoint(key, false, &relays, None)
            .await
            .map_err(|why| PairError::Device(format!("it could not open its end of the link: {why:#}")))?;
        let asked = tokio::time::timeout(PATIENCE, ask(&endpoint, to, sides(&device, &heard.host), password, &open));
        let answer = asked.await.unwrap_or(Err(PairError::Unreachable));
        endpoint.close().await;
        answer
    })?;
    keep(folder, &heard.host, &reach)
        .context("could not keep the host")
        .map_err(|why| PairError::Device(format!("{why:#}")))
}

/// Pairs a device that calls itself `name` with the host `given` names. Given digits, it looks
/// on its network for a moment for the hosts showing a code, and tries the code with each.
/// `place` says where the device keeps each host it would pair with, its own folder for a
/// first host or a folder of its own for each more, or why it passes that host over (it is this
/// computer itself, or one this device already sees), which costs that host no try. A folder
/// made for a host that did not take the device is gone again. The folder of the host that did
/// comes back, holding who it is and where it can be reached. It waits for the host, so call
/// it off the thread that draws.
pub fn pair(
    given: &Given,
    name: &str,
    place: impl Fn(&HostId) -> Result<PathBuf, String>,
) -> Result<PathBuf, PairError> {
    let (heard, password, far) = match given {
        Given::Near(code) => {
            let heard = nearby::look().map_err(|nearby::NotAllowed| PairError::NotAllowed)?;
            (heard, password(false, code.digits()), false)
        }
        Given::Far(ticket) => {
            let named = Heard { host: ticket.host.clone(), reach: ticket.reach.clone() };
            (vec![named], password(true, &ticket.secret), true)
        }
    };
    let mut why = if far { PairError::Unreachable } else { PairError::NoneNearby };
    for heard in heard {
        let tried = match place(&heard.host) {
            Ok(folder) => {
                let made = !folder.exists();
                match pair_at(&folder, &heard, name, &password, far) {
                    Ok(()) => return Ok(folder),
                    Err(error) => {
                        if made {
                            let _ = std::fs::remove_dir_all(&folder);
                        }
                        error
                    }
                }
            }
            Err(passed) => PairError::PassedOver(passed),
        };
        if tried.telling() >= why.telling() {
            why = tried;
        }
    }
    Err(why)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_code_on_both_sides_makes_the_same_key_and_any_other_does_not() {
        let (device, host) = (DeviceId("device".into()), HostId("host".into()));
        let run = |theirs: &str, ours: &str, (device, host): (&DeviceId, &HostId)| {
            let (a, to_b) = Spake2::<Ed25519Group>::start_a(
                &password(false, theirs),
                &sides(device, host).0,
                &sides(device, host).1,
            );
            let (b, to_a) =
                Spake2::<Ed25519Group>::start_b(&password(false, ours), &sides(device, host).0, &sides(device, host).1);
            let (a, b) = (a.finish(&to_a).unwrap(), b.finish(&to_b).unwrap());
            proves(&b, DEVICE, &proof(&a, DEVICE)) && proves(&a, HOST, &proof(&b, HOST))
        };
        assert!(run("12345678", "12345678", (&device, &host)));
        assert!(!run("12345678", "12345679", (&device, &host)));
        // The digits as the long code's secret are not the same pairing.
        let (a, to_b) = Spake2::<Ed25519Group>::start_a(
            &password(true, "12345678"),
            &sides(&device, &host).0,
            &sides(&device, &host).1,
        );
        let (b, to_a) = Spake2::<Ed25519Group>::start_b(
            &password(false, "12345678"),
            &sides(&device, &host).0,
            &sides(&device, &host).1,
        );
        assert!(!proves(&b.finish(&to_b).unwrap(), DEVICE, &proof(&a.finish(&to_a).unwrap(), DEVICE)));
    }

    #[test]
    fn something_in_between_cannot_pass_a_pairing_on() {
        // Each end sees the other as the one in between, so each makes its key for other keys.
        let (code, between) = ("12345678", "the one in between");
        let (device, host) = (DeviceId("device".into()), HostId("host".into()));
        let (a, to_b) = Spake2::<Ed25519Group>::start_a(
            &password(false, code),
            &sides(&device, &HostId(between.into())).0,
            &sides(&device, &HostId(between.into())).1,
        );
        let (b, to_a) = Spake2::<Ed25519Group>::start_b(
            &password(false, code),
            &sides(&DeviceId(between.into()), &host).0,
            &sides(&DeviceId(between.into()), &host).1,
        );
        let (a, b) = (a.finish(&to_a).unwrap(), b.finish(&to_b).unwrap());
        assert!(!proves(&b, DEVICE, &proof(&a, DEVICE)));
    }

    #[test]
    fn three_wrong_tries_end_the_digits_which_are_for_the_hosts_network() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let offers = Arc::new(Offers::default());
            assert_eq!(offers.try_one(false, true).err(), Some(NOTHING_OFFERED));
            // Nothing is announced: the reach names no address.
            offers.make(&HostId("host".into()), &[]);
            // From elsewhere the digits are refused, and that costs no try.
            assert_eq!(offers.try_one(false, false).err(), Some(NOT_FROM_HERE));
            for left in [2, 1, 0] {
                assert!(offers.try_one(false, true).is_ok());
                assert_eq!(offers.tried(false), left);
            }
            assert_eq!(offers.try_one(false, true).err(), Some(NOTHING_OFFERED));
            // The long code is still good, from anywhere, until it is used.
            assert!(offers.try_one(true, false).is_ok());
            assert_eq!(offers.tried(true), 0);
            assert_eq!(offers.try_one(true, false).err(), Some(NOTHING_OFFERED));
            // A pairing by the digits ends the long code too, and a host that is going offers
            // nothing.
            offers.make(&HostId("host".into()), &[]);
            assert!(offers.try_one(false, true).is_ok());
            offers.tried(true);
            assert_eq!(offers.try_one(true, true).err(), Some(NOTHING_OFFERED));
            offers.make(&HostId("host".into()), &[]);
            offers.end();
            assert_eq!(offers.try_one(true, true).err(), Some(NOTHING_OFFERED));
        });
    }
}
