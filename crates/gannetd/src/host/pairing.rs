//! Which devices may reach this host and which computers it is paired with: a device is trusted
//! with a code or vouched for by a paired computer, and one removed here is disowned on the others.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use gannet_proto::{Call, Computer, Device, DeviceId, Event, HostId};
use serde_json::{Value, json};

use super::shared::{Change, Shared};
use crate::{store::Store, vouch};

const DEVICE_NAME: usize = 40;

const UNASKED: &str = "unasked:";
const VOUCHED: &str = "vouched:";
const VOUCHED_FOR: &str = "vouched-for:";
const REFUSED: &str = "refused:";
const DISOWN: &str = "disown:";
const DISOWN_AGAIN: Duration = Duration::from_secs(60);

pub(super) struct Pairing {
    shared: Arc<Shared>,
    linked: OnceLock<gannet_link::Linked>,
    here: Mutex<HashMap<DeviceId, u32>>,
    disowning: AtomicBool,
}

impl Pairing {
    pub(super) fn new(shared: Arc<Shared>) -> Arc<Self> {
        Arc::new(Self {
            shared,
            linked: OnceLock::new(),
            here: Mutex::new(HashMap::new()),
            disowning: AtomicBool::new(false),
        })
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.shared.store()
    }

    fn tell(&self, change: Change) {
        self.shared.tell(change);
    }

    pub(super) fn linked(&self, linked: gannet_link::Linked) {
        let _ = self.linked.set(linked);
    }

    pub(super) fn tailnet(&self) -> Vec<String> {
        let linked = self.linked.get().map(gannet_link::Linked::tailnet).unwrap_or_default();
        linked.iter().map(ToString::to_string).collect()
    }

    pub(super) fn computers(&self) -> Vec<Computer> {
        let computer = |folder: std::path::PathBuf| {
            let id = gannet_link::host_of(&folder)?;
            let name = gannet_link::host_name(&folder).unwrap_or_else(|| "Another computer".to_owned());
            Some(Computer { unasked: self.unasked(&id), reach: gannet_link::reach_of(&folder), id, name })
        };
        gannet_link::others(self.shared.home()).into_iter().filter_map(computer).collect()
    }

    pub(super) fn unasked(&self, computer: &HostId) -> bool {
        self.store().setting(&format!("{UNASKED}{}", computer.0)).ok().flatten().is_some()
    }

    pub(super) fn set_unasked(&self, computer: &HostId, unasked: bool) -> Result<()> {
        let key = format!("{UNASKED}{}", computer.0);
        if unasked { self.store().set(&key, "yes") } else { self.store().unset(&key) }
    }

    pub(super) async fn reach(&self) -> Result<Value> {
        let Some(linked) = self.linked.get() else { bail!("This host does not take other devices.") };
        Ok(json!({ "host": linked.host, "reach": linked.reach().await, "name": self.shared.name() }))
    }

    pub(super) fn whereabouts(&self) -> Option<impl Future<Output = Option<Vec<String>>> + Send + 'static> {
        let linked = self.linked.get()?.clone();
        Some(async move { linked.whereabouts().await })
    }

    pub(super) fn join(&self, asking: &DeviceId, host: &HostId, reach: &[String], name: &str) -> Result<DeviceId> {
        if self.linked.get().is_some_and(|linked| linked.host == *host) {
            bail!("That is this computer itself.")
        }
        if !gannet_link::valid_host(host) {
            bail!("That is not a valid computer address.")
        }
        let folder = gannet_link::other(self.shared.home(), host);
        if gannet_link::paired(&folder) && gannet_link::screen_of(&folder).as_ref() != Some(asking) {
            bail!("That computer is already paired with this host.")
        }
        if vouch::computer_screened_by(self.shared.home(), asking).is_some_and(|other| other != *host) {
            bail!("This device already belongs to another computer.")
        }
        let now_ms =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let fresh = self
            .store()
            .devices()?
            .into_iter()
            .find(|device| device.id == *asking)
            .is_some_and(|device| now_ms.saturating_sub(device.added_ms) <= 60_000);
        if !gannet_link::paired(&folder) && !fresh {
            bail!("A computer can only be joined right after it is paired.")
        }
        std::fs::create_dir_all(&folder).with_context(|| format!("could not make {}", folder.display()))?;
        let screen = gannet_link::pair_with(&folder, host, reach, name.trim())?;
        gannet_link::keep_screen(&folder, asking);
        self.tell_devices();
        Ok(screen)
    }

    pub(super) fn trust_device(&self, device: &DeviceId, name: &str) -> Result<()> {
        self.store().trust(device, name.trim())?;
        self.tell_devices();
        Ok(())
    }

    pub(super) async fn invite(&self) -> Result<Value> {
        let Some(linked) = self.linked.get() else { bail!("This host does not take other devices.") };
        let invitation = linked.invite().await;
        Ok(json!({ "code": invitation.code.digits(), "long": invitation.long.to_text() }))
    }

    pub(super) fn trusts(&self, device: &DeviceId) -> bool {
        self.store().trusts(device).unwrap_or(false)
    }

    pub(super) fn devices(&self) -> Result<Vec<Device>> {
        let here = self.here.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut devices = self.store().devices()?;
        for device in &mut devices {
            device.here = here.contains_key(&device.id);
        }
        Ok(devices)
    }

    fn tell_devices(&self) {
        if let (Ok(devices), Ok(seq)) = (self.devices(), self.store().place()) {
            self.tell(Change::Shell(Event::Devices { seq, devices }));
        }
    }

    pub(super) fn present(&self, device: &DeviceId, came: bool) {
        let mut here = self.here.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let connections = here.entry(device.clone()).or_default();
        *connections = if came { *connections + 1 } else { connections.saturating_sub(1) };
        if *connections == 0 {
            here.remove(device);
        }
        drop(here);
        self.tell_devices();
    }

    pub(super) fn name_device(&self, device: &DeviceId, name: &str) -> Result<()> {
        let name = name.trim();
        if name.chars().count() > DEVICE_NAME {
            bail!("That name is too long: a device's name is {DEVICE_NAME} characters at most.")
        }
        if !self.store().name_device(device, Some(name).filter(|name| !name.is_empty()))? {
            bail!("That device is not paired with this host.")
        }
        self.tell_devices();
        Ok(())
    }

    pub(super) fn remove_device(self: &Arc<Self>, device: &DeviceId) -> Result<()> {
        let vouched = self.store().setting(&format!("{VOUCHED}{}", device.0))?;
        if let Some((computer, of)) = vouched.as_deref().and_then(|vouched| vouched.split_once(' ')) {
            self.store().set(&format!("{REFUSED}{computer}:{of}"), "")?;
        }
        self.untrust(device)
    }

    fn untrust(self: &Arc<Self>, device: &DeviceId) -> Result<()> {
        if !self.store().untrust(device)? {
            bail!("That device is not paired with this host.")
        }
        if let Some(linked) = self.linked.get() {
            linked.disconnect(device);
        }
        self.forget_vouched(device)?;
        if let Some(computer) = vouch::computer_screened_by(self.shared.home(), device) {
            let folder = gannet_link::other(self.shared.home(), &computer);
            let _ = std::fs::remove_dir_all(&folder);
            let vouched: Vec<DeviceId> = self
                .store()
                .settings_under(VOUCHED)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(key, value)| {
                    let (by, _) = value.split_once(' ')?;
                    (by == computer.0).then_some(key.strip_prefix(VOUCHED)?).map(|id| DeviceId(id.to_owned()))
                })
                .collect();
            for other in vouched {
                let _ = self.untrust(&other);
            }
        }
        self.tell_devices();
        for computer in self.computers() {
            self.store().set(&format!("{DISOWN}{}:{}", computer.id.0, device.0), "")?;
        }
        self.disown_later();
        Ok(())
    }

    fn forget_vouched(&self, device: &DeviceId) -> Result<()> {
        let mut store = self.store();
        if let Some(vouched) = store.setting(&format!("{VOUCHED}{}", device.0))? {
            let (computer, of) = vouched.split_once(' ').unwrap_or_default();
            let key = format!("{VOUCHED_FOR}{computer}:{of}");
            let mut kept = Self::vouched_list(store.setting(&key)?.as_deref());
            kept.retain(|id| id != &device.0);
            if kept.is_empty() {
                store.unset(&key)?;
            } else {
                store.set(&key, &serde_json::to_string(&kept)?)?;
            }
            store.unset(&format!("{VOUCHED}{}", device.0))?;
        }
        Ok(())
    }

    fn vouched_list(raw: Option<&str>) -> Vec<String> {
        let Some(raw) = raw.filter(|raw| !raw.is_empty()) else { return Vec::new() };
        serde_json::from_str::<Vec<String>>(raw).unwrap_or_else(|_| vec![raw.to_owned()])
    }

    pub(super) async fn introduce(
        &self,
        of: &DeviceId,
        computer: &HostId,
        device: &DeviceId,
        name: &str,
    ) -> Result<()> {
        let Some(there) = self.computers().into_iter().find(|known| known.id == *computer) else {
            bail!("This computer is not paired with that one.")
        };
        let vouch = Call::Vouch { device: device.clone(), name: name.trim().to_owned(), of: of.clone() };
        let name = self.shared.name().unwrap_or_else(|| "Another computer".to_owned());
        match vouch::ask(self.shared.home(), computer, name, vouch).await {
            Ok(_) => Ok(()),
            Err(why) => bail!("{} did not take this device: {why:#}", there.name),
        }
    }

    pub(super) fn vouch(&self, by: &DeviceId, device: &DeviceId, name: &str, of: &DeviceId) -> Result<()> {
        let Some(computer) = vouch::computer_screened_by(self.shared.home(), by) else {
            bail!("Only a computer this host is paired with can vouch for a device.")
        };
        if !gannet_link::valid_host(&HostId(device.0.clone())) {
            bail!("That is not a valid device key.")
        }
        if self.store().setting(&format!("{REFUSED}{}:{}", computer.0, of.0))?.is_some() {
            let here = self.shared.name().unwrap_or_else(|| "this computer".to_owned());
            bail!("That device was removed on {here}. It can be paired there again with a code.")
        }
        let mut store = self.store();
        store.trust(device, name.trim())?;
        store.set(&format!("{VOUCHED}{}", device.0), &format!("{} {}", computer.0, of.0))?;
        let key = format!("{VOUCHED_FOR}{}:{}", computer.0, of.0);
        let mut kept = Self::vouched_list(store.setting(&key)?.as_deref());
        if !kept.contains(&device.0) {
            kept.push(device.0.clone());
        }
        store.set(&key, &serde_json::to_string(&kept)?)?;
        drop(store);
        self.tell_devices();
        Ok(())
    }

    pub(super) fn disown(self: &Arc<Self>, by: &DeviceId, of: &DeviceId) -> Result<()> {
        let Some(computer) = vouch::computer_screened_by(self.shared.home(), by) else {
            bail!("Only a computer this host is paired with can take back a device.")
        };
        self.store().unset(&format!("{REFUSED}{}:{}", computer.0, of.0))?;
        let raw = self.store().setting(&format!("{VOUCHED_FOR}{}:{}", computer.0, of.0))?;
        for device in Self::vouched_list(raw.as_deref()) {
            let _ = self.untrust(&DeviceId(device));
        }
        Ok(())
    }

    pub(super) fn disown_later(self: &Arc<Self>) {
        if self.disowning.swap(true, Ordering::AcqRel) {
            return;
        }
        let host = self.clone();
        tokio::spawn(async move {
            loop {
                let kept = host.store().settings_under(DISOWN).unwrap_or_default();
                let known: Vec<HostId> = host.computers().into_iter().map(|computer| computer.id).collect();
                let name = host.shared.name().unwrap_or_else(|| "Another computer".to_owned());
                for (key, _) in &kept {
                    let (computer, of) = key[DISOWN.len()..].split_once(':').unwrap_or_default();
                    let computer = HostId(computer.to_owned());
                    let told = !known.contains(&computer)
                        || vouch::ask(
                            host.shared.home(),
                            &computer,
                            name.clone(),
                            Call::Disown { of: DeviceId(of.to_owned()) },
                        )
                        .await
                        .is_ok();
                    if told {
                        let _ = host.store().unset(key);
                    }
                }
                let left = |host: &Pairing| host.store().settings_under(DISOWN).is_ok_and(|left| !left.is_empty());
                if !left(&host) {
                    host.disowning.store(false, Ordering::Release);
                    if !left(&host) || host.disowning.swap(true, Ordering::AcqRel) {
                        return;
                    }
                    continue;
                }
                tokio::time::sleep(DISOWN_AGAIN).await;
            }
        });
    }
}
