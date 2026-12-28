use std::{
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use anyhow::Context;
use hmac::{Hmac, Mac};
use icebow_proto::{DeviceId, HostId};
use iroh::{Endpoint, EndpointAddr, TransportAddr};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{
    Code, Given, PairError, Relays,
    carrier::{self, ALPN, Open, endpoint, identity, name_of, resolve_address, runtime, send_open},
    conn::{LinkConn, LinkRecv, LinkSend},
    kept::keep,
    nearby::{self, Heard},
    relays::relays_of,
    tailscale,
};

const LASTS: Duration = Duration::from_secs(5 * 60);
const TRIES: u8 = 3;
const ANSWER: Duration = Duration::from_secs(5);
const PATIENCE: Duration = Duration::from_secs(20);
const LONGEST: usize = 4096;

const GO_ON: u8 = 1;
const NOTHING_OFFERED: u8 = 0;
const NOT_FROM_HERE: u8 = 2;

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

fn decode_hex_32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Derives a host-specific 32-byte sealing key (as 64 lowercase hex chars) from the device's master
/// `notices.key` so one paired host can never read or forge pushes attributed to another paired host.
pub fn push_host_key(master_hex: &str, host: &HostId) -> Option<String> {
    let master = decode_hex_32(master_hex)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(&master).ok()?;
    mac.update(b"icebow-push-host:");
    mac.update(host.0.as_bytes());
    Some(encode_hex(&mac.finalize().into_bytes()))
}

fn update_push_action_mac(
    mac: &mut Hmac<Sha256>,
    host: &HostId,
    session: &icebow_proto::SessionId,
    request: &str,
    allow: &str,
    deny: &str,
) {
    mac.update(b"icebow-push-verified-v2");
    for field in [host.0.as_str(), session.0.as_str(), request, allow, deny] {
        mac.update(b":");
        mac.update(field.len().to_string().as_bytes());
        mac.update(b":");
        mac.update(field.as_bytes());
    }
}

/// Computes the local verification tag that `NotificationService` attaches to decrypted interactive
/// push actions so `apple.rs` rejects unsealed or tampered APNs `userInfo` action payloads.
pub fn push_action_tag(
    master_hex: &str,
    host: &HostId,
    session: &icebow_proto::SessionId,
    request: &str,
    allow: &str,
    deny: &str,
) -> Option<String> {
    let master = decode_hex_32(master_hex)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(&master).ok()?;
    update_push_action_mac(&mut mac, host, session, request, allow, deny);
    Some(encode_hex(&mac.finalize().into_bytes()))
}

/// Verifies `given_hex` in constant time against [`push_action_tag`].
pub fn verify_push_action(
    master_hex: &str,
    host: &HostId,
    session: &icebow_proto::SessionId,
    request: &str,
    allow: &str,
    deny: &str,
    given_hex: &str,
) -> bool {
    let (Some(master), Some(given)) = (decode_hex_32(master_hex), decode_hex_32(given_hex)) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(&master) else { return false };
    update_push_action_mac(&mut mac, host, session, request, allow, deny);
    mac.verify_slice(&given).is_ok()
}

fn decode_hex_64(hex: &str) -> Option<[u8; 64]> {
    if hex.len() != 128 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 64];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

fn join_proof_message(
    target_host: &HostId,
    allowed_screen: &DeviceId,
    claiming_host: &HostId,
    reach: &[String],
    name: &str,
    ts_ms: u64,
) -> Vec<u8> {
    let mut msg = Vec::from(&b"icebow-host-join-v1\0"[..]);
    let push_field = |buf: &mut Vec<u8>, s: &str| {
        let len = u32::try_from(s.len()).unwrap_or(u32::MAX);
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
    };
    push_field(&mut msg, &target_host.0);
    push_field(&mut msg, &allowed_screen.0);
    push_field(&mut msg, &claiming_host.0);
    let reach_count = u32::try_from(reach.len()).unwrap_or(u32::MAX);
    msg.extend_from_slice(&reach_count.to_le_bytes());
    for entry in reach {
        push_field(&mut msg, entry);
    }
    push_field(&mut msg, name.trim());
    msg.extend_from_slice(&ts_ms.to_le_bytes());
    msg
}

/// Signs an Ed25519 proof-of-possession using `home/host.key` proving that the caller controls
/// `claiming_host`'s private key when registering with `target_host` via `Call::Join`.
pub fn sign_host_join_proof(
    home: &Path,
    target_host: &HostId,
    allowed_screen: &DeviceId,
    claiming_host: &HostId,
    reach: &[String],
    name: &str,
) -> anyhow::Result<(String, u64)> {
    let key_path = home.join("host.key");
    anyhow::ensure!(key_path.is_file(), "this computer's host key (`host.key`) does not exist");
    let key = identity(&key_path)?;
    anyhow::ensure!(
        name_of(key.public()) == claiming_host.0,
        "this computer's `host.key` does not match the claimed HostId"
    );
    let ts_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let msg = join_proof_message(target_host, allowed_screen, claiming_host, reach, name, ts_ms);
    let sig = key.sign(&msg);
    Ok((encode_hex(&sig.to_bytes()), ts_ms))
}

/// Verifies an Ed25519 `Call::Join` proof against `claiming_host`'s public key (`EndpointId`).
#[allow(clippy::too_many_arguments)]
pub fn verify_host_join_proof(
    target_host: &HostId,
    asking: &DeviceId,
    allowed_screen: Option<&DeviceId>,
    claiming_host: &HostId,
    reach: &[String],
    name: &str,
    ts_ms: u64,
    sig_hex: &str,
) -> bool {
    use std::str::FromStr;

    let screen = allowed_screen.unwrap_or(asking);
    if asking != screen && asking.0 != claiming_host.0 {
        return false;
    }
    let Ok(pubkey) = iroh::EndpointId::from_str(&claiming_host.0) else {
        return false;
    };
    let Some(sig_bytes) = decode_hex_64(sig_hex.trim()) else {
        return false;
    };
    let sig = iroh::Signature::from_bytes(&sig_bytes);
    let msg = join_proof_message(target_host, screen, claiming_host, reach, name, ts_ms);
    pubkey.verify(&msg, &sig).is_ok()
}

const HOST: &[u8] = b"icebow pairing: the host";
const DEVICE: &[u8] = b"icebow pairing: the device";

fn password(far: bool, secret: &str) -> Password {
    Password::new(format!("icebow pairing {} {secret}", if far { "far" } else { "near" }))
}

fn sides(device: &DeviceId, host: &HostId) -> (Identity, Identity) {
    (Identity::new(device.0.as_bytes()), Identity::new(host.0.as_bytes()))
}

async fn send_bytes(send: &mut LinkSend, bytes: &[u8]) -> anyhow::Result<()> {
    send.write_u16(u16::try_from(bytes.len())?).await?;
    send.write_all(bytes).await?;
    Ok(())
}

async fn recv_bytes(recv: &mut LinkRecv) -> anyhow::Result<Vec<u8>> {
    let len = usize::from(recv.read_u16().await?);
    anyhow::ensure!(len <= LONGEST, "a pairing message is too long");
    let mut bytes = vec![0; len];
    recv.read_exact(&mut bytes).await?;
    Ok(bytes)
}

struct Offer {
    generation: u64,
    code: Option<Code>,
    secret: String,
    until: Instant,
    tries: u8,
    announced: Option<nearby::Announced>,
}

#[derive(Default)]
pub(crate) struct Offers {
    current: Mutex<Option<Offer>>,
    generations: std::sync::atomic::AtomicU64,
}

impl Offers {
    fn offered(&self) -> MutexGuard<'_, Option<Offer>> {
        self.current.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn make(self: &Arc<Self>, host: &HostId, near: &[String]) -> (Code, String) {
        let generation = self.generations.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let (code, secret) = (Code::new(), carrier::secret());
        let until = Instant::now() + LASTS;
        let before = self.offered().take();
        drop(before);
        let announced = nearby::announce(host, near);
        let offer =
            Offer { generation, code: Some(code.clone()), secret: secret.clone(), until, tries: TRIES, announced };
        *self.offered() = Some(offer);
        let offers = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep_until(until.into()).await;
            if let Some(offers) = offers.upgrade() {
                let mut offered = offers.offered();
                if offered.as_ref().is_some_and(|offer| offer.generation == generation) {
                    *offered = None;
                }
            }
        });
        (code, secret)
    }

    pub(crate) fn end(&self) {
        *self.offered() = None;
    }

    fn try_one(&self, far: bool, near: bool) -> Result<(Password, String), u8> {
        let mut offered = self.offered();
        let Some(offer) = offered.as_mut().filter(|offer| offer.until > Instant::now()) else {
            return Err(NOTHING_OFFERED);
        };
        if far {
            return Ok((password(true, &offer.secret), offer.secret.clone()));
        }
        let Some(code) = offer.code.as_ref() else { return Err(NOTHING_OFFERED) };
        if !near {
            return Err(NOT_FROM_HERE);
        }
        if offer.tries == 0 {
            offer.code = None;
            offer.announced = None;
            return Err(NOTHING_OFFERED);
        }
        offer.tries -= 1;
        let digits = code.digits().to_owned();
        if offer.tries == 0 {
            offer.code = None;
            offer.announced = None;
        }
        Ok((password(false, &digits), offer.secret.clone()))
    }

    /// Spends the offer on who gave its digits, or tells how many tries are left. For a browser, whose
    /// own link to the host already keeps what it types to the two of them.
    pub(crate) fn take(&self, typed: &str) -> Result<(), u8> {
        let mut offered = self.offered();
        let Some(offer) = offered.as_mut().filter(|offer| offer.until > Instant::now()) else { return Err(0) };
        let Some(code) = &offer.code else { return Err(0) };
        // What is no code at all is not a try at one.
        let Some(typed) = Code::parse(typed) else { return Err(offer.tries) };
        if carrier::same(code.digits().as_bytes(), typed.digits().as_bytes()) {
            *offered = None;
            return Ok(());
        }
        offer.tries = offer.tries.saturating_sub(1);
        if offer.tries == 0 {
            offer.code = None;
            offer.announced = None;
        }
        Err(offer.tries)
    }

    /// Atomically consumes the active offer if it still matches `secret` and has not expired.
    fn claim(&self, secret: &str) -> bool {
        let mut offered = self.offered();
        if offered.as_ref().is_some_and(|offer| offer.secret == secret && offer.until > Instant::now()) {
            *offered = None;
            return true;
        }
        false
    }

    fn tried(&self, secret: &str, paired: bool) -> u8 {
        let mut offered = self.offered();
        if offered.as_ref().is_none_or(|offer| offer.secret != secret) {
            return 0;
        }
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

impl Offers {
    pub(crate) async fn answer(
        &self,
        (host, device): (&HostId, &DeviceId),
        far: bool,
        connection: &LinkConn,
        (mut send, mut recv): (LinkSend, LinkRecv),
        admit: impl AsyncFnOnce() -> Option<Vec<String>>,
    ) -> anyhow::Result<()> {
        let theirs = tokio::time::timeout(PATIENCE, recv_bytes(&mut recv)).await.context("pairing timed out")??;
        if theirs.len() < 32 {
            anyhow::bail!("a pairing message that is not one");
        }
        let (password, secret) = match self.try_one(far, connection.is_near_lan()) {
            Ok(tried) => tried,
            Err(said) => {
                send.write_all(&[said]).await?;
                send.finish().await?;
                return Ok(());
            }
        };
        let (device_side, host_side) = sides(device, host);
        let (spake, ours) = Spake2::<Ed25519Group>::start_b(&password, &device_side, &host_side);
        let Ok(key) = spake.finish(&theirs) else {
            self.tried(&secret, false);
            anyhow::bail!("a pairing message that is not one");
        };
        send.write_all(&[GO_ON]).await?;
        send_bytes(&mut send, &ours).await?;
        send.write_all(&proof(&key, HOST)).await?;
        let mut given = [0; 32];
        let heard = tokio::time::timeout(PATIENCE, recv.read_exact(&mut given)).await;
        let proved = matches!(heard, Ok(Ok(_))) && proves(&key, DEVICE, &given);
        let (reach, left) =
            if proved && self.claim(&secret) { (admit().await, 0) } else { (None, self.tried(&secret, false)) };
        match reach {
            Some(reach) => {
                send.write_all(&[1]).await?;
                send_bytes(&mut send, &serde_json::to_vec(&reach)?).await?;
            }
            None => send.write_all(&[0, left]).await?,
        }
        send.finish().await?;
        Ok(())
    }
}

impl PairError {
    fn telling(&self) -> u8 {
        match self {
            PairError::Wrong { .. } => 6,
            PairError::PassedOver(_) => 5,
            PairError::NothingOffered => 4,
            PairError::NotFromHere => 3,
            PairError::Device(_) => 2,
            PairError::Unreachable => 1,
            PairError::NoneNearby | PairError::NotAllowed => 0,
        }
    }
}

async fn connect_for_pair(endpoint: &Endpoint, to: EndpointAddr) -> Option<LinkConn> {
    let loopback_port = {
        let mut has_loopback = false;
        let mut first_port = None;
        for addr in &to.addrs {
            if let TransportAddr::Ip(sock) = addr {
                if sock.ip().is_loopback() {
                    has_loopback = true;
                } else if first_port.is_none() {
                    first_port = Some(sock.port());
                }
            }
        }
        if has_loopback { None } else { first_port }
    };
    let Some(port) = loopback_port else {
        return tokio::time::timeout(ANSWER, endpoint.connect(to, ALPN)).await.ok()?.ok().map(LinkConn::Quic);
    };
    let loopback_to = EndpointAddr::from_parts(
        to.id,
        [TransportAddr::Ip(std::net::SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), port))],
    );
    let raced = async {
        let primary = endpoint.connect(to, ALPN);
        tokio::pin!(primary);
        let delay = tokio::time::sleep(Duration::from_millis(350));
        tokio::pin!(delay);
        tokio::select! {
            res = &mut primary => match res {
                Ok(conn) => Some(LinkConn::Quic(conn)),
                Err(_) => endpoint.connect(loopback_to, ALPN).await.ok().map(LinkConn::Quic),
            },
            () = &mut delay => {
                let fallback = endpoint.connect(loopback_to, ALPN);
                tokio::pin!(fallback);
                let mut primary_done = false;
                let mut fallback_done = false;
                loop {
                    tokio::select! {
                        res = &mut primary, if !primary_done => match res {
                            Ok(conn) => return Some(LinkConn::Quic(conn)),
                            Err(_) => {
                                primary_done = true;
                                if fallback_done {
                                    return None;
                                }
                            }
                        },
                        res = &mut fallback, if !fallback_done => match res {
                            Ok(conn) => return Some(LinkConn::Quic(conn)),
                            Err(_) => {
                                fallback_done = true;
                                if primary_done {
                                    return None;
                                }
                            }
                        },
                    }
                }
            }
        }
    };
    tokio::time::timeout(ANSWER, raced).await.ok().flatten()
}

async fn connect_any_for_pair(
    folder: &Path,
    key: &iroh::SecretKey,
    endpoint: &Endpoint,
    host: &HostId,
    reach: &[String],
    far: bool,
) -> Option<LinkConn> {
    let tsnet_targets: Vec<(String, u16)> =
        if far { reach.iter().filter_map(|p| tailscale::parse_tsnet_entry(p)).collect() } else { Vec::new() };
    if tsnet_targets.is_empty() {
        let to = resolve_address(host, reach).await.ok()?;
        return connect_for_pair(endpoint, to).await;
    }
    let static_to = crate::carrier::address(host, reach).ok()?;
    let target_id = static_to.id;
    let mut race: tokio::task::JoinSet<Option<LinkConn>> = tokio::task::JoinSet::new();
    // Start `tsnet:` pairing dials immediately without waiting on OS MagicDNS resolution.
    for (host, port) in tsnet_targets {
        let folder = folder.to_path_buf();
        let key = key.clone();
        race.spawn(async move {
            tokio::time::timeout(ANSWER, tailscale::dial_tsnet_target(&folder, &key, target_id, &host, port))
                .await
                .ok()?
                .ok()
                .map(LinkConn::Tsnet)
        });
    }
    let ep = endpoint.clone();
    let host_owned = host.clone();
    let reach_owned = reach.to_vec();
    race.spawn(async move {
        let to = resolve_address(&host_owned, &reach_owned).await.ok()?;
        if to.addrs.is_empty() {
            return None;
        }
        connect_for_pair(&ep, to).await
    });
    while let Some(joined) = race.join_next().await {
        if let Ok(Some(conn)) = joined {
            race.abort_all();
            return Some(conn);
        }
    }
    None
}

async fn ask(
    connection: LinkConn,
    sides: (Identity, Identity),
    password: &Password,
    open: &Open,
) -> Result<Vec<String>, PairError> {
    let gone = |_| PairError::Unreachable;
    let (mut send, mut recv) = connection.open_bi().await.map_err(|_| PairError::Unreachable)?;
    send_open(&mut send, open).await.map_err(gone)?;
    let (spake, ours) = Spake2::<Ed25519Group>::start_a(password, &sides.0, &sides.1);
    send_bytes(&mut send, &ours).await.map_err(gone)?;
    let reply =
        tokio::time::timeout(PATIENCE, recv.read_u8()).await.ok().and_then(Result::ok).ok_or(PairError::Unreachable)?;
    match reply {
        GO_ON => {}
        NOT_FROM_HERE => return Err(PairError::NotFromHere),
        _ => return Err(PairError::NothingOffered),
    }
    let theirs = tokio::time::timeout(PATIENCE, recv_bytes(&mut recv))
        .await
        .map_err(|_| PairError::Unreachable)?
        .map_err(gone)?;
    let mut given = [0; 32];
    tokio::time::timeout(PATIENCE, recv.read_exact(&mut given))
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(PairError::Unreachable)?;
    let Ok(key) = spake.finish(&theirs) else {
        connection.close(0, b"paired");
        return Err(PairError::Unreachable);
    };
    if key.is_empty() {
        connection.close(0, b"paired");
        return Err(PairError::Unreachable);
    }
    let host_proved = proves(&key, HOST, &given);
    if host_proved {
        send.write_all(&proof(&key, DEVICE)).await.map_err(|_| PairError::Unreachable)?;
    } else {
        let _ = send.finish().await;
    }
    let taken =
        tokio::time::timeout(PATIENCE, recv.read_u8()).await.ok().and_then(Result::ok).ok_or(PairError::Unreachable)?;
    let far = matches!(open, Open::Pair { far: true, .. });
    let answer = if taken == 1 && host_proved {
        let reach = tokio::time::timeout(PATIENCE, recv_bytes(&mut recv))
            .await
            .map_err(|_| PairError::Unreachable)?
            .map_err(gone)?;
        serde_json::from_slice(&reach).map_err(|_| PairError::Unreachable)
    } else if far {
        Err(PairError::NothingOffered)
    } else {
        let left = tokio::time::timeout(PATIENCE, recv.read_u8()).await.ok().and_then(Result::ok).unwrap_or(0);
        Err(PairError::Wrong { left })
    };
    connection.close(0, b"paired");
    answer
}

fn pair_at(folder: &Path, heard: &Heard, name: &str, password: &Password, far: bool) -> Result<(), PairError> {
    let key = identity(&folder.join("device.key")).map_err(|why| PairError::Device(format!("{why:#}")))?;
    let device = DeviceId(name_of(key.public()));
    let relays = if far { relays_of(&heard.reach) } else { Relays::Off };
    let open = Open::Pair { name: name.to_owned(), far };
    let reach = runtime().block_on(async {
        let endpoint = endpoint(key.clone(), false, &relays, None)
            .await
            .map_err(|why| PairError::Device(format!("it could not open its end of the link: {why:#}")))?;
        let answer = match connect_any_for_pair(folder, &key, &endpoint, &heard.host, &heard.reach, far).await {
            Some(conn) => tokio::time::timeout(PATIENCE, ask(conn, sides(&device, &heard.host), password, &open))
                .await
                .unwrap_or(Err(PairError::Unreachable)),
            None => Err(PairError::Unreachable),
        };
        endpoint.close().await;
        answer
    })?;
    keep(folder, &heard.host, &reach)
        .context("could not keep the host")
        .map_err(|why| PairError::Device(format!("{why:#}")))
}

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
    let deadline = Instant::now() + Duration::from_secs(30);
    for heard in heard.into_iter().take(16) {
        if Instant::now() >= deadline {
            break;
        }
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
            offers.make(&HostId("host".into()), &[]);
            assert_eq!(offers.try_one(false, false).err(), Some(NOT_FROM_HERE));
            for left in [2, 1, 0] {
                let (_, secret) = offers.try_one(false, true).unwrap();
                assert_eq!(offers.tried(&secret, false), left);
            }
            assert_eq!(offers.try_one(false, true).err(), Some(NOTHING_OFFERED));
            let (_, secret) = offers.try_one(true, false).unwrap();
            assert_eq!(offers.tried(&secret, true), 0);
            assert_eq!(offers.try_one(true, false).err(), Some(NOTHING_OFFERED));
            offers.make(&HostId("host".into()), &[]);
            let (_, secret) = offers.try_one(false, true).unwrap();
            offers.tried(&secret, true);
            assert_eq!(offers.try_one(true, true).err(), Some(NOTHING_OFFERED));
            offers.make(&HostId("host".into()), &[]);
            offers.end();
            assert_eq!(offers.try_one(true, true).err(), Some(NOTHING_OFFERED));
        });
    }

    #[test]
    fn typed_digits_are_taken_once_and_three_wrong_ones_end_them() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let offers = Arc::new(Offers::default());
            let host = HostId("host".into());
            let other = |code: &Code| {
                code.digits().chars().map(|digit| if digit == '0' { '1' } else { '0' }).collect::<String>()
            };
            let (code, _) = offers.make(&host, &[]);
            assert_eq!(offers.take(&other(&code)), Err(2));
            assert_eq!(offers.take("1234"), Err(2));
            assert_eq!(offers.take(&code.to_string()), Ok(()));
            assert_eq!(offers.take(code.digits()), Err(0), "a code lets one in");
            let (code, _) = offers.make(&host, &[]);
            for left in [2, 1, 0] {
                assert_eq!(offers.take(&other(&code)), Err(left));
            }
            assert_eq!(offers.take(code.digits()), Err(0));
            assert!(offers.try_one(false, true).is_err(), "nor does a phone pair with those digits");
        });
    }

    #[test]
    fn concurrent_attempts_cannot_underflow_or_clobber_a_newer_offer() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let offers = Arc::new(Offers::default());
            offers.make(&HostId("host".into()), &[]);
            let (_, s1) = offers.try_one(false, true).unwrap();
            let (_, s2) = offers.try_one(false, true).unwrap();
            let (_, s3) = offers.try_one(false, true).unwrap();
            assert_eq!(offers.try_one(false, true).err(), Some(NOTHING_OFFERED));
            // A fresh offer must not be invalidated when stale attempts finish.
            offers.make(&HostId("host".into()), &[]);
            assert_eq!(offers.tried(&s1, true), 0);
            assert_eq!(offers.tried(&s2, false), 0);
            assert_eq!(offers.tried(&s3, false), 0);
            assert!(offers.try_one(false, true).is_ok());
        });
    }

    #[test]
    fn push_action_tag_uses_length_prefixed_domain_separation() {
        let master = "11".repeat(32);
        let host = HostId("h1".into());
        let session = icebow_proto::SessionId("w1".into());
        let tag = push_action_tag(&master, &host, &session, "r1:yes", "no", "deny").unwrap();
        assert!(verify_push_action(&master, &host, &session, "r1:yes", "no", "deny", &tag));
        assert!(
            !verify_push_action(&master, &host, &session, "r1", "yes:no", "deny", &tag),
            "colon boundary shift must not collide"
        );
    }

    #[test]
    fn host_join_proof_verifies_ed25519_key_and_rejects_wrong_host_or_screen() {
        let dir = std::env::temp_dir().join(format!("icebow-join-proof-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let key = identity(&dir.join("host.key")).unwrap();
        let claiming_host = HostId(name_of(key.public()));
        let target_host = HostId(name_of(iroh::SecretKey::generate().public()));
        let screen = DeviceId(name_of(iroh::SecretKey::generate().public()));
        let other_screen = DeviceId(name_of(iroh::SecretKey::generate().public()));
        let reach = vec!["192.168.1.10:44330".to_owned(), "tsnet:100.64.0.2:44330".to_owned()];

        let (sig, ts_ms) =
            sign_host_join_proof(&dir, &target_host, &screen, &claiming_host, &reach, "StudioPC").unwrap();

        assert!(verify_host_join_proof(
            &target_host,
            &screen,
            Some(&screen),
            &claiming_host,
            &reach,
            "StudioPC",
            ts_ms,
            &sig
        ));
        // Reverse peer connection authenticated directly with `claiming_host`'s Ed25519 TLS cert is also accepted.
        assert!(verify_host_join_proof(
            &target_host,
            &DeviceId(claiming_host.0.clone()),
            Some(&screen),
            &claiming_host,
            &reach,
            "StudioPC",
            ts_ms,
            &sig
        ));
        // Wrong asking screen, wrong target host, or tampered reach must fail verification.
        assert!(!verify_host_join_proof(
            &target_host,
            &other_screen,
            Some(&screen),
            &claiming_host,
            &reach,
            "StudioPC",
            ts_ms,
            &sig
        ));
        assert!(!verify_host_join_proof(
            &claiming_host,
            &screen,
            Some(&screen),
            &claiming_host,
            &reach,
            "StudioPC",
            ts_ms,
            &sig
        ));
        assert!(!verify_host_join_proof(
            &target_host,
            &screen,
            Some(&screen),
            &claiming_host,
            &["tsnet:100.64.0.2:6379".to_owned()],
            "StudioPC",
            ts_ms,
            &sig
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
