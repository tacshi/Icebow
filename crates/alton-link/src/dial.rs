use std::{
    io::{Read, Write},
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use alton_proto::{DeviceId, HostId};
use serde::{Deserialize, Serialize};

use crate::{
    carrier::{
        ALPN, Open, Relays, address, allows_public_fallback, endpoint, id_of, identity, public_fallback_addrs,
        relays_of, resolve_address, runtime, send_open,
    },
    doors::Way,
    nearby,
};

const PRIMARY_HEAD_START: Duration = Duration::from_secs(3);
const FALLBACK_PATIENCE: Duration = Duration::from_secs(8);
/// Grace window for reverse-paired hosts created via `pair_with` (`Call::Join`), where the remote
/// computer may not have finished calling `Call::Trust` on its own host yet.
const JOIN_GRACE: Duration = Duration::from_secs(20);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialError {
    Unpaired,
    Unreachable,
    Device(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Paired {
    host: HostId,
    reach: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    joining_until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    awaiting_vouch: bool,
}

fn kept(home: &Path) -> std::path::PathBuf {
    home.join("host.json")
}

pub fn paired(home: &Path) -> bool {
    kept(home).is_file()
}

pub fn host_of(home: &Path) -> Option<HostId> {
    let kept = std::fs::read(kept(home)).ok()?;
    serde_json::from_slice::<Paired>(&kept).ok().map(|paired| paired.host)
}

pub fn own_host(home: &Path) -> Option<HostId> {
    let key = home.join("host.key");
    key.is_file().then(|| id_of(&key).ok().map(HostId)).flatten()
}

pub fn reach_of(home: &Path) -> Vec<String> {
    let Ok(kept) = std::fs::read(kept(home)) else { return Vec::new() };
    serde_json::from_slice::<Paired>(&kept).map(|paired| paired.reach).unwrap_or_default()
}

pub fn device_of(home: &Path) -> anyhow::Result<DeviceId> {
    Ok(DeviceId(id_of(&home.join("device.key"))?))
}

fn named(home: &Path) -> std::path::PathBuf {
    home.join("host.name")
}

pub fn host_name(home: &Path) -> Option<String> {
    let name = std::fs::read_to_string(named(home)).ok()?;
    Some(name.trim().to_owned()).filter(|name| !name.is_empty())
}

pub fn keep_host_name(home: &Path, name: &str) {
    let _ = std::fs::write(named(home), name.trim());
}

fn keep_paired(
    home: &Path,
    host: &HostId,
    reach: &[String],
    joining_until_ms: Option<u64>,
    awaiting_vouch: bool,
) -> anyhow::Result<()> {
    let paired = Paired { host: host.clone(), reach: reach.to_vec(), joining_until_ms, awaiting_vouch };
    crate::carrier::write_private(&kept(home), &serde_json::to_vec(&paired)?)?;
    Ok(())
}

pub(crate) fn keep(home: &Path, host: &HostId, reach: &[String]) -> anyhow::Result<()> {
    keep_paired(home, host, reach, None, false)
}

pub fn keep_reach(home: &Path, host: &HostId, reach: &[String]) {
    let Ok(kept_host) = std::fs::read(kept(home)) else { return };
    let Ok(paired) = serde_json::from_slice::<Paired>(&kept_host) else { return };
    if paired.host == *host && !reach.is_empty() && paired.reach != reach {
        let _ = keep_paired(home, host, reach, paired.joining_until_ms, paired.awaiting_vouch);
    }
}

pub fn pair_with(home: &Path, host: &HostId, reach: &[String], name: &str) -> anyhow::Result<DeviceId> {
    let device = device_of(home)?;
    let grace_until = now_ms().saturating_add(JOIN_GRACE.as_millis() as u64);
    keep_paired(home, host, reach, Some(grace_until), false)?;
    keep_host_name(home, name);
    Ok(device)
}

/// Saves a paired computer whose voucher queued `Call::Vouch` while that computer was offline.
/// Preserves `host.json` across untrusted dial attempts until the peer comes online and accepts it.
pub fn keep_pending_vouch(home: &Path, host: &HostId, reach: &[String], name: &str) -> anyhow::Result<DeviceId> {
    let device = device_of(home)?;
    keep_paired(home, host, reach, None, true)?;
    keep_host_name(home, name);
    Ok(device)
}

fn screen(home: &Path) -> std::path::PathBuf {
    home.join("screen")
}

pub fn keep_screen(home: &Path, device: &DeviceId) {
    let _ = std::fs::write(screen(home), &device.0);
}

pub fn screen_of(home: &Path) -> Option<DeviceId> {
    let kept = std::fs::read_to_string(screen(home)).ok()?;
    Some(DeviceId(kept.trim().to_owned())).filter(|device| !device.0.is_empty())
}

pub fn unpair(home: &Path) {
    let _ = std::fs::remove_file(kept(home));
    let _ = std::fs::remove_file(named(home));
}

pub struct Line {
    pub read: Box<dyn Read + Send>,
    pub write: Box<dyn Write + Send>,
    pub hang_up: Box<dyn Fn() + Send + Sync>,
    pub way: Option<Way>,
}

struct FromHost {
    heard: tokio::sync::mpsc::Receiver<Vec<u8>>,
    rest: Vec<u8>,
    cursor: usize,
    connection: iroh::endpoint::Connection,
}

impl Drop for FromHost {
    fn drop(&mut self) {
        self.connection.close(0u32.into(), b"bye");
    }
}

impl Read for FromHost {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        if self.cursor >= self.rest.len() {
            let Some(heard) = self.heard.blocking_recv() else { return Ok(0) };
            self.rest = heard;
            self.cursor = 0;
        }
        let avail = &self.rest[self.cursor..];
        let taken = into.len().min(avail.len());
        into[..taken].copy_from_slice(&avail[..taken]);
        self.cursor += taken;
        if self.cursor >= self.rest.len() {
            self.rest.clear();
            self.cursor = 0;
        }
        Ok(taken)
    }
}

struct ToHost(tokio::sync::mpsc::Sender<Vec<u8>>);

impl Write for ToHost {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.blocking_send(bytes.to_vec()).map_err(|_| std::io::ErrorKind::BrokenPipe)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Dialed {
    used_primary: bool,
    connection: iroh::endpoint::Connection,
    send: iroh::endpoint::SendStream,
    recv: iroh::endpoint::RecvStream,
    taken: bool,
    discovered_reach: Vec<String>,
}

async fn connect_control(
    endpoint: &iroh::Endpoint,
    to: iroh::EndpointAddr,
) -> anyhow::Result<(iroh::endpoint::Connection, iroh::endpoint::SendStream, iroh::endpoint::RecvStream, bool)> {
    let connection = endpoint.connect(to, ALPN).await?;
    let (mut send, mut recv) = connection.open_bi().await?;
    send_open(&mut send, &Open::Control {}).await?;
    let mut taken = [0];
    recv.read_exact(&mut taken).await?;
    Ok((connection, send, recv, taken[0] == 1))
}

async fn connect_candidate(
    endpoint: iroh::Endpoint,
    used_primary: bool,
    to: iroh::EndpointAddr,
    discovered_reach: Vec<String>,
) -> anyhow::Result<Dialed> {
    let (connection, send, recv, taken) = connect_control(&endpoint, to).await?;
    Ok(Dialed { used_primary, connection, send, recv, taken, discovered_reach })
}

fn healed_reach(
    before: &[String],
    relays: &Relays,
    discovered: &[String],
    connection: &iroh::endpoint::Connection,
) -> Vec<String> {
    let mut next = Vec::new();
    let mut push_unique = |entry: String| {
        if !entry.is_empty() && !next.contains(&entry) {
            next.push(entry);
        }
    };
    for place in discovered {
        push_unique(place.clone());
    }
    let paths = connection.paths();
    let selected = paths.iter().find(|p| p.is_selected()).or_else(|| paths.iter().next());
    if let Some(iroh::TransportAddr::Ip(sock)) = selected.as_ref().map(|p| p.remote_addr())
        && (!sock.ip().is_loopback() || before.iter().all(|p| p.starts_with("127.0.0.1:")))
    {
        push_unique(sock.to_string());
    }
    for place in before {
        push_unique(place.clone());
    }
    if allows_public_fallback(relays)
        && let Some(iroh::TransportAddr::Relay(url)) = selected.as_ref().map(|p| p.remote_addr())
    {
        push_unique(url.to_string());
    }
    next
}

pub fn dial(home: &Path) -> Result<Line, DialError> {
    dial_with(home, PRIMARY_HEAD_START, FALLBACK_PATIENCE, !cfg!(test), nearby::look_host)
}

fn dial_with<F>(
    home: &Path,
    head_start: Duration,
    fallback_patience: Duration,
    allow_public_upgrade: bool,
    discover_lan: F,
) -> Result<Line, DialError>
where
    F: FnOnce(&HostId) -> Option<Vec<String>> + Send + 'static,
{
    let kept_host = std::fs::read(kept(home)).map_err(|_| DialError::Unpaired)?;
    let Paired { host, reach, joining_until_ms, awaiting_vouch } =
        serde_json::from_slice(&kept_host).map_err(|_| DialError::Unpaired)?;
    let key = identity(&home.join("device.key")).map_err(|why| DialError::Device(format!("{why:#}")))?;
    let relays = relays_of(&reach);
    let home_owned = home.to_path_buf();
    let host_for_clear = host.clone();
    let reach_for_clear = reach.clone();
    runtime().block_on(async move {
        let to = resolve_address(&host, &reach).await.map_err(|_| DialError::Unpaired)?;
        let primary_ep = endpoint(key.clone(), false, &relays, None)
            .await
            .map_err(|why| DialError::Device(format!("it could not open its end of the link: {why:#}")))?;

        let mut race: tokio::task::JoinSet<anyhow::Result<Dialed>> = tokio::task::JoinSet::new();
        race.spawn(connect_candidate(primary_ep.clone(), true, to.clone(), Vec::new()));

        let mut winner = match tokio::time::timeout(head_start, race.join_next()).await {
            Ok(Some(Ok(Ok(dialed)))) => Some(dialed),
            _ => None,
        };

        let mut extra_ep: Option<iroh::Endpoint> = None;
        if winner.is_none() {
            let lan_ep = primary_ep.clone();
            let lan_host = host.clone();
            let lan_host_lookup = host.clone();
            let known_reach = reach.clone();
            race.spawn(async move {
                let found = tokio::task::spawn_blocking(move || discover_lan(&lan_host_lookup))
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let fresh: Vec<String> = found.into_iter().filter(|p| !known_reach.contains(p)).collect();
                if fresh.is_empty() {
                    anyhow::bail!("no fresh LAN reach discovered");
                }
                let lan_addr = address(&lan_host, &fresh)?;
                connect_candidate(lan_ep, true, lan_addr, fresh).await
            });

            if relays == Relays::Public {
                for addr in public_fallback_addrs(&to) {
                    race.spawn(connect_candidate(primary_ep.clone(), true, addr, Vec::new()));
                }
            } else if allow_public_upgrade
                && allows_public_fallback(&relays)
                && std::env::var_os("ALTON_DISABLE_PUBLIC_FALLBACK").is_none()
                && let Ok(pub_ep) = endpoint(key, false, &Relays::Public, None).await
            {
                for addr in public_fallback_addrs(&to) {
                    race.spawn(connect_candidate(pub_ep.clone(), false, addr, Vec::new()));
                }
                extra_ep = Some(pub_ep);
            }

            winner = tokio::time::timeout(fallback_patience, async {
                while let Some(joined) = race.join_next().await {
                    if let Ok(Ok(dialed)) = joined {
                        return Some(dialed);
                    }
                }
                None
            })
            .await
            .ok()
            .flatten();
        }
        race.abort_all();

        let Some(dialed) = winner else {
            primary_ep.close().await;
            if let Some(ep) = extra_ep {
                ep.close().await;
            }
            return Err(DialError::Unreachable);
        };

        let active_ep = if dialed.used_primary {
            if let Some(ep) = extra_ep {
                ep.close().await;
            }
            primary_ep
        } else {
            primary_ep.close().await;
            extra_ep.unwrap_or(primary_ep)
        };

        let Dialed { connection, mut send, mut recv, taken, discovered_reach, .. } = dialed;
        if !taken {
            connection.close(0u32.into(), b"bye");
            active_ep.close().await;
            if awaiting_vouch || joining_until_ms.is_some_and(|until| now_ms() < until) {
                return Err(DialError::Unreachable);
            }
            let _ = std::fs::remove_file(kept(&home_owned));
            return Err(DialError::Unpaired);
        }
        let healed = healed_reach(&reach_for_clear, &relays, &discovered_reach, &connection);
        if awaiting_vouch || joining_until_ms.is_some() || healed != reach_for_clear {
            let _ = keep(&home_owned, &host_for_clear, &healed);
        }
        let (heard, from_host) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
        let (to_host, mut said) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
        tokio::spawn(async move {
            let mut chunk = vec![0; 8192];
            while let Ok(Some(read)) = recv.read(&mut chunk).await {
                if heard.send(chunk[..read].to_vec()).await.is_err() {
                    break;
                }
            }
            active_ep.close().await;
        });
        tokio::spawn(async move {
            while let Some(bytes) = said.recv().await {
                if send.write_all(&bytes).await.is_err() {
                    break;
                }
            }
        });
        let way = Way(connection.clone());
        let for_read = connection.clone();
        let hang_up = move || connection.close(0u32.into(), b"bye");
        Ok(Line {
            read: Box::new(FromHost { heard: from_host, rest: Vec::new(), cursor: 0, connection: for_read }),
            write: Box::new(ToHost(to_host)),
            hang_up: Box::new(hang_up),
            way: Some(way),
        })
    })
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("mf-dial-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn where_a_host_is_now_is_kept_for_that_host_alone() {
        let home = folder("moved");
        let (host, other) = (HostId("a".repeat(64)), HostId("b".repeat(64)));
        let (then, now) = (vec!["192.168.1.20:4433".to_owned()], vec!["100.77.132.90:4433".to_owned()]);
        keep_reach(&home, &host, &now);
        assert!(!paired(&home));
        keep(&home, &host, &then).unwrap();
        keep_reach(&home, &other, &now);
        keep_reach(&home, &host, &[]);
        assert_eq!((host_of(&home), reach_of(&home)), (Some(host.clone()), then));
        keep_reach(&home, &host, &now);
        assert_eq!((host_of(&home), reach_of(&home)), (Some(host), now));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    #[cfg(unix)]
    fn a_device_that_cannot_keep_its_key_says_so_and_not_that_its_host_is_silent() {
        let home = std::env::temp_dir().join(format!("mf-dial-nokey-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let paired = Paired {
            host: HostId("0".repeat(64)),
            reach: vec!["127.0.0.1:9".to_owned()],
            joining_until_ms: None,
            awaiting_vouch: false,
        };
        std::fs::write(kept(&home), serde_json::to_vec(&paired).unwrap()).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o555)).unwrap();
        let said = dial(&home).err();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let Some(DialError::Device(why)) = said else { panic!("it said {said:?}") };
        assert!(why.contains("device.key"), "{why}");
    }

    #[test]
    fn pair_with_grace_window_survives_early_untrusted_dial_and_clears_after_connect() {
        use std::{
            pin::Pin,
            sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            },
        };

        use tokio::io::AsyncWriteExt;

        struct ToggleGate {
            trusted: Arc<AtomicBool>,
            payload: Arc<Vec<u8>>,
        }

        impl crate::Gate for ToggleGate {
            fn trusts(&self, _device: &DeviceId) -> bool {
                self.trusted.load(Ordering::SeqCst)
            }

            fn trust(&self, _device: &DeviceId, _name: &str) -> bool {
                self.trusted.store(true, Ordering::SeqCst);
                true
            }

            fn speak(
                &self,
                _device: DeviceId,
                _hears: crate::Hears,
                mut says: crate::Says,
            ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
                let payload = self.payload.clone();
                Box::pin(async move {
                    let _ = says.write_all(&payload).await;
                    let _ = says.shutdown().await;
                })
            }

            fn opens(&self, _device: &DeviceId, _port: u16) -> bool {
                false
            }
        }

        let host_dir = folder("grace-host");
        let client_dir = folder("grace-client");
        let trusted = Arc::new(AtomicBool::new(false));
        // >1 MiB exceeds the 64-chunk (512 KiB) dial channel to exercise async backpressure.
        let payload = Arc::new(vec![0x5Au8; 1024 * 1024 + 137]);
        let gate = ToggleGate { trusted: trusted.clone(), payload: payload.clone() };
        let listening = runtime()
            .block_on(crate::listen(&host_dir.join("host.key"), Arc::new(gate), &crate::Relays::Off))
            .expect("listen on loopback");
        let reach = runtime().block_on(listening.linked().reach());
        let host_id = listening.linked().host.clone();

        pair_with(&client_dir, &host_id, &reach, "Peer").unwrap();

        // 1. Peer has not yet committed Call::Trust -> must NOT delete host.json or report Unpaired.
        assert_eq!(dial(&client_dir).err(), Some(DialError::Unreachable));
        assert!(paired(&client_dir), "host.json must survive an early untrusted dial during join grace");

        // Also verify keep_pending_vouch survives untrusted dials without a 20s expiry, then clears once trusted.
        keep_pending_vouch(&client_dir, &host_id, &reach, "Peer").unwrap();
        assert_eq!(dial(&client_dir).err(), Some(DialError::Unreachable));
        assert!(paired(&client_dir), "host.json must survive untrusted dials while awaiting queued vouch");

        // 2. Peer commits Call::Trust -> dial succeeds, streams >1 MiB cleanly, and clears grace.
        trusted.store(true, Ordering::SeqCst);
        let mut line = dial(&client_dir).expect("trusted dial succeeds");
        let mut received = Vec::new();
        std::io::Read::read_to_end(&mut line.read, &mut received).unwrap();
        assert_eq!(received.len(), payload.len());
        assert_eq!(received, *payload);
        drop(line);

        // 3. After first trusted connection, revoking trust immediately reports Unpaired and unpairs.
        trusted.store(false, Ordering::SeqCst);
        assert_eq!(dial(&client_dir).err(), Some(DialError::Unpaired));
        assert!(!paired(&client_dir), "revoked device must unpair immediately after grace cleared");

        drop(listening);
        let _ = std::fs::remove_dir_all(&host_dir);
        let _ = std::fs::remove_dir_all(&client_dir);
    }

    #[test]
    fn stale_host_reach_reconnects_via_discovered_fallback_and_heals_host_json() {
        use std::{pin::Pin, sync::Arc};
        use tokio::io::AsyncWriteExt;

        struct TrustAllGate;
        impl crate::Gate for TrustAllGate {
            fn trusts(&self, _device: &DeviceId) -> bool {
                true
            }
            fn trust(&self, _device: &DeviceId, _name: &str) -> bool {
                true
            }
            fn speak(
                &self,
                _device: DeviceId,
                _hears: crate::Hears,
                mut says: crate::Says,
            ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
                Box::pin(async move {
                    let _ = says.write_all(b"reconnected").await;
                    let _ = says.shutdown().await;
                })
            }
            fn opens(&self, _device: &DeviceId, _port: u16) -> bool {
                false
            }
        }

        let host_dir = folder("stale-host");
        let client_dir = folder("stale-client");
        let listening = runtime()
            .block_on(crate::listen(&host_dir.join("host.key"), Arc::new(TrustAllGate), &crate::Relays::Off))
            .expect("listen on loopback");
        let live_reach = runtime().block_on(listening.linked().reach());
        let live_loopback = live_reach
            .iter()
            .find(|p| p.starts_with("127.0.0.1:"))
            .expect("loopback in reach")
            .clone();
        let host_id = listening.linked().host.clone();

        // Ensure client device.key exists, then write a stale unreachable socket into host.json.
        let _ = device_of(&client_dir).unwrap();
        let stale = vec!["127.0.0.1:9".to_owned()];
        keep(&client_dir, &host_id, &stale).unwrap();

        // Without fallback discovery, dialing the dead port fails fast.
        let failed = dial_with(
            &client_dir,
            Duration::from_millis(80),
            Duration::from_millis(120),
            false,
            |_| None,
        );
        assert_eq!(failed.err(), Some(DialError::Unreachable));

        // With fallback discovery supplying the host's live socket, dial succeeds and heals host.json.
        let expected_id = host_id.clone();
        let discovered = live_loopback.clone();
        let mut line = dial_with(
            &client_dir,
            Duration::from_millis(80),
            Duration::from_secs(3),
            false,
            move |asked| (*asked == expected_id).then(|| vec![discovered]),
        )
        .expect("fallback discovery reconnects");
        let mut received = Vec::new();
        std::io::Read::read_to_end(&mut line.read, &mut received).unwrap();
        assert_eq!(received, b"reconnected");
        drop(line);

        let healed = reach_of(&client_dir);
        assert_eq!(healed.first(), Some(&live_loopback), "live discovered socket should be persisted first: {healed:?}");

        drop(listening);
        let _ = std::fs::remove_dir_all(&host_dir);
        let _ = std::fs::remove_dir_all(&client_dir);
    }
}
