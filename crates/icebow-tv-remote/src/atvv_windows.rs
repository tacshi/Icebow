//! Windows (WinRT GATT) client for Android TV Voice over BLE (ATVV) remote microphones.
//!
//! One worker thread owns the Bluetooth objects and the voice session. Everything reaches it as a
//! [`Cmd`], button presses and Bluetooth notifications alike, so they are handled in order.

use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, Sender},
};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use windows::{
    Devices::{
        Bluetooth::{
            BluetoothConnectionStatus, BluetoothLEDevice,
            GenericAttributeProfile::{
                GattCharacteristic, GattCharacteristicProperties, GattClientCharacteristicConfigurationDescriptorValue,
                GattCommunicationStatus, GattDeviceService, GattValueChangedEventArgs, GattWriteOption,
            },
        },
        Enumeration::DeviceInformation,
    },
    Foundation::TypedEventHandler,
    Storage::Streams::{DataReader, DataWriter},
    Win32::{
        Foundation::{E_FAIL, ERROR_NOT_FOUND},
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
    },
    core::{Error, GUID, Result},
};

use crate::atvv::{CMD_GET_CAPS, CMD_MIC_OPEN, ControlReply, VoiceSession};

const SERVICE: GUID = GUID::from_u128(0xAB5E0001_5A21_4F05_BC7D_AF01F617B664);
const TX: GUID = GUID::from_u128(0xAB5E0002_5A21_4F05_BC7D_AF01F617B664);
const RX: GUID = GUID::from_u128(0xAB5E0003_5A21_4F05_BC7D_AF01F617B664);
const CTL: GUID = GUID::from_u128(0xAB5E0004_5A21_4F05_BC7D_AF01F617B664);

enum Cmd {
    /// Connect ahead of the first press, which would otherwise wait for Bluetooth.
    Prepare,
    Start(UnboundedSender<Vec<f32>>),
    Stop,
    Audio(Vec<u8>),
    Control(Vec<u8>),
    LinkLost,
    Shutdown,
}

/// Thread-safe handle to the ATVV worker, which starts with the first command.
pub(crate) struct AtvvClient {
    worker: Mutex<Option<Sender<Cmd>>>,
    active: AtomicBool,
}

impl AtvvClient {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self { worker: Mutex::new(None), active: AtomicBool::new(false) })
    }

    /// Connects if it isn't yet. Does nothing on a link that is up.
    pub(crate) fn prepare(&self) {
        self.send(Cmd::Prepare);
    }

    pub(crate) fn start_stream(&self) -> Option<UnboundedReceiver<Vec<f32>>> {
        let (pcm, heard) = unbounded_channel();
        if !self.send(Cmd::Start(pcm)) {
            return None;
        }
        self.active.store(true, Ordering::SeqCst);
        Some(heard)
    }

    pub(crate) fn stop_stream(&self) {
        if self.active.swap(false, Ordering::SeqCst) {
            self.send(Cmd::Stop);
        }
    }

    fn send(&self, cmd: Cmd) -> bool {
        let mut worker = self.worker.lock().unwrap_or_else(PoisonError::into_inner);
        if worker.is_none() {
            let (cmds, inbox) = mpsc::channel();
            let notify = cmds.clone();
            let spawned = std::thread::Builder::new()
                .name("icebow-remote-mic".to_owned())
                .spawn(move || Worker::new(notify).run(&inbox));
            if spawned.is_err() {
                return false;
            }
            *worker = Some(cmds);
        }
        worker.as_ref().is_some_and(|cmds| cmds.send(cmd).is_ok())
    }
}

impl Drop for AtvvClient {
    fn drop(&mut self) {
        // The worker's own notification handlers hold senders, so it has to be told.
        if let Some(cmds) = self.worker.get_mut().unwrap_or_else(PoisonError::into_inner).take() {
            let _ = cmds.send(Cmd::Shutdown);
        }
    }
}

struct Worker {
    notify: Sender<Cmd>,
    link: Option<Link>,
    session: VoiceSession,
    pcm: Option<UnboundedSender<Vec<f32>>>,
}

impl Worker {
    fn new(notify: Sender<Cmd>) -> Self {
        Self { notify, link: None, session: VoiceSession::default(), pcm: None }
    }

    fn run(mut self, inbox: &Receiver<Cmd>) {
        let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        while let Ok(cmd) = inbox.recv() {
            match cmd {
                Cmd::Prepare => {
                    if let Err(why) = self.linked() {
                        log::debug!("remote mic is not reachable yet: {why}");
                    }
                }
                Cmd::Start(pcm) => {
                    self.pcm = Some(pcm);
                    self.session.open();
                    if let Err(why) = self.open_mic() {
                        log::warn!("couldn't open the remote's mic: {why}");
                        self.hang_up();
                    }
                }
                Cmd::Stop => self.hang_up(),
                Cmd::Audio(bytes) => {
                    if let Some(pcm) = self.session.audio(&bytes)
                        && self.pcm.as_ref().is_some_and(|heard| heard.send(pcm).is_err())
                    {
                        self.hang_up();
                    }
                }
                Cmd::Control(bytes) => match self.session.control(&bytes) {
                    ControlReply::OpenMic => {
                        if let Some(link) = &self.link {
                            let _ = link.write(&CMD_MIC_OPEN);
                        }
                    }
                    ControlReply::Ended => self.pcm = None,
                    ControlReply::Nothing => {}
                },
                Cmd::LinkLost => {
                    let _ = self.session.close();
                    self.pcm = None;
                    self.link = None;
                }
                Cmd::Shutdown => break,
            }
        }
        self.hang_up();
        // The Bluetooth objects have to go before COM does.
        self.link = None;
        if com.is_ok() {
            unsafe { CoUninitialize() };
        }
    }

    fn linked(&mut self) -> Result<&Link> {
        if self.link.is_none() {
            self.link = Some(Link::connect(&self.notify)?);
        }
        self.link.as_ref().ok_or_else(|| Error::from(E_FAIL))
    }

    fn open_mic(&mut self) -> Result<()> {
        let kept = self.link.is_some();
        match self.linked()?.write(&CMD_MIC_OPEN) {
            // A link kept from an earlier press can be stale after the remote slept.
            Err(_) if kept => {
                self.link = None;
                self.linked()?.write(&CMD_MIC_OPEN)
            }
            opened => opened,
        }
    }

    fn hang_up(&mut self) {
        if self.pcm.take().is_none() {
            return;
        }
        let close = self.session.close();
        if let Some(link) = &self.link {
            let _ = link.write(&close);
        }
    }
}

/// A connected remote's voice service, listening until it is dropped.
struct Link {
    service: GattDeviceService,
    device: BluetoothLEDevice,
    lost: i64,
    commands: GattCharacteristic,
    write_option: GattWriteOption,
    subscriptions: Vec<(GattCharacteristic, i64)>,
}

impl Link {
    fn connect(notify: &Sender<Cmd>) -> Result<Self> {
        let selector = GattDeviceService::GetDeviceSelectorFromUuid(SERVICE)?;
        let found = DeviceInformation::FindAllAsyncAqsFilter(&selector)?.join()?;
        let mut last = Error::from(ERROR_NOT_FOUND);
        for info in &found {
            match Self::to_service(&GattDeviceService::FromIdAsync(&info.Id()?)?.join()?, notify) {
                Ok(link) => return Ok(link),
                Err(why) => last = why,
            }
        }
        Err(last)
    }

    fn to_service(service: &GattDeviceService, notify: &Sender<Cmd>) -> Result<Self> {
        let commands = characteristic(service, TX)?;
        let write_option =
            if commands.CharacteristicProperties()?.contains(GattCharacteristicProperties::WriteWithoutResponse) {
                GattWriteOption::WriteWithoutResponse
            } else {
                GattWriteOption::WriteWithResponse
            };
        let device = BluetoothLEDevice::FromIdAsync(&service.Session()?.DeviceId()?.Id()?)?.join()?;
        let gone = notify.clone();
        let lost = device.ConnectionStatusChanged(&TypedEventHandler::new(
            move |device: windows::core::Ref<BluetoothLEDevice>, _| {
                if device.ok()?.ConnectionStatus()? == BluetoothConnectionStatus::Disconnected {
                    let _ = gone.send(Cmd::LinkLost);
                }
                Ok(())
            },
        ))?;
        let mut link =
            Self { service: service.clone(), device, lost, commands, write_option, subscriptions: Vec::new() };
        link.subscribe(RX, notify.clone(), Cmd::Audio)?;
        link.subscribe(CTL, notify.clone(), Cmd::Control)?;
        link.write(&CMD_GET_CAPS)?;
        Ok(link)
    }

    fn subscribe(&mut self, uuid: GUID, notify: Sender<Cmd>, cmd: fn(Vec<u8>) -> Cmd) -> Result<()> {
        let source = characteristic(&self.service, uuid)?;
        let token = source.ValueChanged(&TypedEventHandler::new(
            move |_, args: windows::core::Ref<GattValueChangedEventArgs>| {
                let value = args.ok()?.CharacteristicValue()?;
                let mut bytes = vec![0_u8; value.Length()? as usize];
                DataReader::FromBuffer(&value)?.ReadBytes(&mut bytes)?;
                let _ = notify.send(cmd(bytes));
                Ok(())
            },
        ))?;
        self.subscriptions.push((source.clone(), token));
        succeeded(
            source
                .WriteClientCharacteristicConfigurationDescriptorAsync(
                    GattClientCharacteristicConfigurationDescriptorValue::Notify,
                )?
                .join()?,
        )
    }

    fn write(&self, bytes: &[u8]) -> Result<()> {
        let writer = DataWriter::new()?;
        writer.WriteBytes(bytes)?;
        succeeded(self.commands.WriteValueWithOptionAsync(&writer.DetachBuffer()?, self.write_option)?.join()?)
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        for (source, token) in &self.subscriptions {
            let _ = source.RemoveValueChanged(*token);
        }
        let _ = self.device.RemoveConnectionStatusChanged(self.lost);
        let _ = self.service.Close();
        let _ = self.device.Close();
    }
}

fn characteristic(service: &GattDeviceService, uuid: GUID) -> Result<GattCharacteristic> {
    let found = service.GetCharacteristicsForUuidAsync(uuid)?.join()?;
    succeeded(found.Status()?)?;
    found.Characteristics()?.GetAt(0)
}

fn succeeded(status: GattCommunicationStatus) -> Result<()> {
    if status == GattCommunicationStatus::Success { Ok(()) } else { Err(Error::from(E_FAIL)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_with_no_remote_in_reach_ends_instead_of_hanging() {
        let client = AtvvClient::new();
        // On a computer that does have a voice remote paired, stopping is what ends the stream.
        let mut heard = client.start_stream().expect("the worker starts");
        client.stop_stream();
        while heard.blocking_recv().is_some() {}
    }
}
