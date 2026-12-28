//! The browsers that open Icebow on this host. An address with a key lets one in, once and within
//! minutes. From then on it is a paired device, known by a secret that it keeps.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use icebow_proto::{DeviceId, WebDoor};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use super::Pairing;
use crate::{
    host::shared::{Change, Settings, Shared},
    router::same,
};

const DOOR: &str = "web";
/// How long an address lets a browser in.
const KEPT: Duration = Duration::from_secs(5 * 60);
const MOST_KEYS: usize = 16;
/// How long the door takes to open at most, once it was asked to.
const OPENS: Duration = Duration::from_secs(3);
const LONGEST_NAME: usize = 60;

/// A browser that was let in.
pub(crate) struct LetIn {
    pub(crate) device: DeviceId,
    /// What it shows from now on, when this was its first time.
    pub(crate) secret: Option<String>,
}

pub(crate) struct Browsers {
    shared: Arc<Shared>,
    pairing: Arc<Pairing>,
    keys: Mutex<Vec<(String, Instant)>>,
    /// What each browser that was let in shows with a result it asks for, which it cannot do with its
    /// secret: a picture or a download is only an address.
    passes: Mutex<HashMap<DeviceId, String>>,
    /// Where it is to open, and where it did.
    wanted: watch::Sender<Option<WebDoor>>,
    opened: watch::Sender<Option<WebDoor>>,
}

fn secret() -> Result<String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|why| anyhow::anyhow!("the host could not make a secret: {why}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// The device a browser with `secret` is. The secret itself is kept only by the browser.
fn device_of(secret: &str) -> DeviceId {
    let hash = Sha256::digest(secret.as_bytes());
    DeviceId(format!("web-{}", hash.iter().map(|byte| format!("{byte:02x}")).collect::<String>()))
}

/// `address` as a browser says where a page is from: `https://`, a name, and a port if it has one.
fn origin(address: &str) -> Result<String> {
    let address = address.trim().trim_end_matches('/');
    if address.is_empty() {
        return Ok(String::new());
    }
    let read = reqwest::Url::parse(address).ok().filter(|url| {
        url.scheme() == "https" && url.path() == "/" && url.query().is_none() && url.username().is_empty()
    });
    match read.map(|url| url.origin().ascii_serialization()) {
        Some(origin) => Ok(origin),
        None => bail!("Give the address of your proxy as https://name, with nothing after the name."),
    }
}

/// `door` as it is kept, when Icebow can open there.
pub fn door_at(door: WebDoor) -> Result<WebDoor> {
    match door {
        WebDoor { port: 0, .. } => bail!("Choose a port from 1 to 65535."),
        WebDoor { port, address } => Ok(WebDoor { port, address: origin(&address)? }),
    }
}

impl Browsers {
    pub(in crate::host) fn new(shared: Arc<Shared>, pairing: Arc<Pairing>) -> Self {
        let kept = Settings::read(&shared, |s| s.get(DOOR)).ok().flatten();
        let door = kept.and_then(|kept| serde_json::from_str(&kept).ok());
        let (wanted, opened) = (watch::channel(door).0, watch::channel(None).0);
        Self { shared, pairing, keys: Mutex::default(), passes: Mutex::default(), wanted, opened }
    }

    fn keys(&self) -> MutexGuard<'_, Vec<(String, Instant)>> {
        let mut keys = self.keys.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        keys.retain(|(_, made)| made.elapsed() < KEPT);
        keys
    }

    /// Where the person wants it open, now and as that changes.
    pub(crate) fn watch(&self) -> watch::Receiver<Option<WebDoor>> {
        self.wanted.subscribe()
    }

    /// Says that it opened at `door`, or closed.
    pub(crate) fn opened(&self, door: Option<WebDoor>) {
        self.opened.send_replace(door);
    }

    pub(in crate::host) fn door(&self) -> Option<WebDoor> {
        self.wanted.borrow().clone()
    }

    pub(in crate::host) fn set_door(&self, door: Option<WebDoor>) -> Result<()> {
        let door = door.map(door_at).transpose()?;
        if let Some(WebDoor { port, .. }) = door {
            let open_there = self.opened.borrow().as_ref().is_some_and(|door| door.port == port);
            if !open_there && std::net::TcpListener::bind(("127.0.0.1", port)).is_err() {
                bail!("Something else uses port {port} on this computer. Choose another.")
            }
        }
        // Moving the door ends every browser's connection, so one that stays is left alone.
        if door != self.door() {
            Settings::write(&self.shared, |s| match &door {
                Some(door) => s.set(DOOR, &serde_json::to_string(door)?),
                None => s.unset(DOOR),
            })?;
            self.keys().clear();
            self.wanted.send_replace(door);
        }
        self.shared.tell(Change::Settings);
        Ok(())
    }

    /// The address that lets one browser in.
    pub(in crate::host) async fn invite(&self) -> Result<String> {
        let Some(wanted) = self.door() else { bail!("Icebow is not open in browsers on this computer.") };
        let mut opened = self.opened.subscribe();
        let is_open = opened.wait_for(|door| door.as_ref() == Some(&wanted));
        if !tokio::time::timeout(OPENS, is_open).await.is_ok_and(|open| open.is_ok()) {
            bail!("Something else uses port {} on this computer. Choose another.", wanted.port)
        }
        let key = secret()?;
        let mut keys = self.keys();
        if keys.len() >= MOST_KEYS {
            keys.remove(0);
        }
        keys.push((key.clone(), Instant::now()));
        let place = match wanted.address.is_empty() {
            true => format!("http://127.0.0.1:{}", wanted.port),
            false => wanted.address,
        };
        // After `#`, a browser sends it to no one: not to a proxy, nor in what it says it came from.
        Ok(format!("{place}/#key={key}"))
    }

    /// Lets the browser that opened an address with `key` in, as `name`. The key is spent.
    pub(crate) fn admit(&self, key: &str, name: &str) -> Result<LetIn> {
        {
            let mut keys = self.keys();
            let Some(at) = keys.iter().position(|(kept, _)| same(key, kept)) else {
                bail!("This address was used already, or is too old.")
            };
            keys.remove(at);
        }
        self.trust(name)
    }

    /// Lets the browser in where the digits of an invitation were typed, as `name`, or tells how many
    /// tries are left.
    pub(crate) fn admit_by_code(&self, code: &str, name: &str) -> Result<LetIn, u8> {
        self.pairing.take_code(code)?;
        self.trust(name).map_err(|_| 0)
    }

    fn trust(&self, name: &str) -> Result<LetIn> {
        let name: String = name.chars().filter(|c| !c.is_control()).take(LONGEST_NAME).collect();
        let name = Some(name.trim()).filter(|name| !name.is_empty()).unwrap_or("Browser");
        let secret = secret()?;
        let device = device_of(&secret);
        self.pairing.trust_device(&device, name)?;
        Ok(LetIn { device, secret: Some(secret) })
    }

    /// The browser that has `secret`, while it is still paired.
    pub(crate) fn known(&self, secret: &str) -> Option<LetIn> {
        if secret.len() != 64 || !secret.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let device = device_of(secret);
        self.pairing.trusts(&device).then_some(LetIn { device, secret: None })
    }

    /// The pass of the browser that `device` is, the same for as long as this host runs.
    pub(crate) fn pass(&self, device: &DeviceId) -> Result<String> {
        let mut passes = self.passes.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(pass) = passes.get(device) {
            return Ok(pass.clone());
        }
        let pass = secret()?;
        passes.insert(device.clone(), pass.clone());
        Ok(pass)
    }

    /// Whether `pass` is that of a browser that is still paired.
    pub(crate) fn passes(&self, pass: &str) -> bool {
        let whose = {
            let passes = self.passes.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            passes.iter().find(|(_, kept)| same(pass, kept)).map(|(device, _)| device.clone())
        };
        whose.is_some_and(|device| self.pairing.trusts(&device))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proxys_address_is_a_secure_name_alone() {
        assert_eq!(origin("https://Icebow.example.com/").unwrap(), "https://icebow.example.com");
        assert_eq!(origin(" https://home.example:8443 ").unwrap(), "https://home.example:8443");
        assert_eq!(origin("").unwrap(), "");
        for wrong in ["http://home.example", "home.example", "https://home.example/icebow", "https://me@home.example"] {
            assert!(origin(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_browsers_device_does_not_tell_its_secret() {
        let (one, other) = (secret().unwrap(), secret().unwrap());
        assert_ne!(one, other);
        assert!(!device_of(&one).0.contains(&one));
        assert_eq!(device_of(&one), device_of(&one));
        assert_ne!(device_of(&one), device_of(&other));
    }
}
