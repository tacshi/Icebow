//! macOS `CoreBluetooth` GATT client for Android TV Voice over BLE (ATVV) remote microphones
//! (such as Xiaomi Bluetooth Voice Remote `0x2717:0x32B8`).
//!
//! Lazily initializes `CBCentralManager` only when a BLE-mic remote actually requests audio, so
//! keyboard-only users never see a Bluetooth permission prompt.

use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use dispatch2::DispatchQueue;
use objc2::{
    MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject, Bool, NSObject, NSObjectProtocol},
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSError, NSNumber, NSString};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::{
    adpcm::{ImaAdpcmDecoder, parse_audio_sync},
    atvv::{
        CMD_GET_CAPS, CMD_MIC_CLOSE, CMD_MIC_OPEN, CTL_AUDIO_START, CTL_AUDIO_STOP, CTL_AUDIO_SYNC, CTL_START_SEARCH,
    },
};

#[link(name = "CoreBluetooth", kind = "framework")]
unsafe extern "C" {}

const ATVV_SERVICE_UUID: &str = "AB5E0001-5A21-4F05-BC7D-AF01F617B664";
const ATVV_TX_UUID: &str = "AB5E0002-5A21-4F05-BC7D-AF01F617B664";
const ATVV_RX_UUID: &str = "AB5E0003-5A21-4F05-BC7D-AF01F617B664";
const ATVV_CTL_UUID: &str = "AB5E0004-5A21-4F05-BC7D-AF01F617B664";

const CB_MANAGER_STATE_POWERED_ON: isize = 5;
const CB_INIT_OPTION_SHOW_POWER_ALERT: &str = "kCBInitOptionShowPowerAlert";
const CB_CHAR_PROP_WRITE_WITHOUT_RESPONSE: usize = 0x04;
const CB_WRITE_WITH_RESPONSE: usize = 0;
const CB_WRITE_WITHOUT_RESPONSE: usize = 1;

/// Thread-safe handle to the main-thread `CoreBluetooth` ATVV client.
#[derive(Debug, Default)]
pub(crate) struct AtvvClient {
    generation: AtomicU64,
    active: AtomicBool,
}

impl AtvvClient {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self { generation: AtomicU64::new(0), active: AtomicBool::new(false) })
    }

    pub(crate) fn start_stream(&self) -> Option<UnboundedReceiver<Vec<f32>>> {
        let (tx, rx) = mpsc::unbounded_channel();
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.active.store(true, Ordering::SeqCst);
        DispatchQueue::main().exec_async(move || {
            if let Some(mtm) = MainThreadMarker::new() {
                start_on_main(mtm, generation, tx);
            }
        });
        Some(rx)
    }

    pub(crate) fn stop_stream(&self) {
        if !self.active.swap(false, Ordering::SeqCst) {
            return;
        }
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        DispatchQueue::main().exec_async(move || {
            if MainThreadMarker::new().is_some() {
                stop_on_main(generation);
            }
        });
    }
}

struct AtvvState {
    central: Option<Retained<AnyObject>>,
    delegate: Option<Retained<AtvvDelegate>>,
    peripheral: Option<Retained<AnyObject>>,
    tx_char: Option<Retained<AnyObject>>,
    rx_char: Option<Retained<AnyObject>>,
    ctl_char: Option<Retained<AnyObject>>,
    want_mic: bool,
    generation: u64,
    session_id: Option<u8>,
    pcm_tx: Option<UnboundedSender<Vec<f32>>>,
    decoder: ImaAdpcmDecoder,
    caps_sent: bool,
}

impl Default for AtvvState {
    fn default() -> Self {
        Self {
            central: None,
            delegate: None,
            peripheral: None,
            tx_char: None,
            rx_char: None,
            ctl_char: None,
            want_mic: false,
            generation: 0,
            session_id: None,
            pcm_tx: None,
            decoder: ImaAdpcmDecoder::new(),
            caps_sent: false,
        }
    }
}

thread_local! {
    static STATE: RefCell<AtvvState> = RefCell::new(AtvvState::default());
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "IcebowAtvvBleDelegate"]
    #[ivars = ()]
    struct AtvvDelegate;

    unsafe impl NSObjectProtocol for AtvvDelegate {}

    impl AtvvDelegate {
        #[unsafe(method(centralManagerDidUpdateState:))]
        fn central_manager_did_update_state(&self, central: &AnyObject) {
            let state: isize = unsafe { msg_send![central, state] };
            if state == CB_MANAGER_STATE_POWERED_ON {
                connect_known_remote(central);
            }
        }

        #[unsafe(method(centralManager:didConnectPeripheral:))]
        fn did_connect_peripheral(&self, _central: &AnyObject, peripheral: &AnyObject) {
            let Some(service_uuid) = cb_uuid(ATVV_SERVICE_UUID) else { return };
            let services = NSArray::<AnyObject>::from_retained_slice(&[service_uuid]);
            unsafe {
                let _: () = msg_send![peripheral, discoverServices: &*services];
            }
        }

        #[unsafe(method(centralManager:didDisconnectPeripheral:error:))]
        fn did_disconnect_peripheral(&self, _central: &AnyObject, _peripheral: &AnyObject, _error: *mut NSError) {
            STATE.with_borrow_mut(|st| {
                st.tx_char = None;
                st.rx_char = None;
                st.ctl_char = None;
                st.caps_sent = false;
                st.session_id = None;
                st.pcm_tx = None;
                st.want_mic = false;
            });
        }

        #[unsafe(method(peripheral:didDiscoverServices:))]
        fn did_discover_services(&self, peripheral: &AnyObject, error: *mut NSError) {
            if !error.is_null() {
                return;
            }
            let services: Option<Retained<NSArray<AnyObject>>> = unsafe { msg_send![peripheral, services] };
            let Some(services) = services else { return };
            let chars: Vec<Retained<AnyObject>> =
                [ATVV_TX_UUID, ATVV_RX_UUID, ATVV_CTL_UUID].into_iter().filter_map(cb_uuid).collect();
            let char_array = NSArray::<AnyObject>::from_retained_slice(&chars);
            for service in services.iter() {
                if uuid_matches(&service, ATVV_SERVICE_UUID) {
                    unsafe {
                        let _: () = msg_send![peripheral, discoverCharacteristics: &*char_array, forService: &*service];
                    }
                }
            }
        }

        #[unsafe(method(peripheral:didDiscoverCharacteristicsForService:error:))]
        fn did_discover_characteristics(&self, peripheral: &AnyObject, service: &AnyObject, error: *mut NSError) {
            if !error.is_null() {
                return;
            }
            let chars: Option<Retained<NSArray<AnyObject>>> = unsafe { msg_send![service, characteristics] };
            let Some(chars) = chars else { return };
            let mut tx_found = None;
            let mut rx_found = None;
            let mut ctl_found = None;
            for ch in chars.iter() {
                if uuid_matches(&ch, ATVV_TX_UUID) {
                    tx_found = Some(ch);
                } else if uuid_matches(&ch, ATVV_RX_UUID) {
                    unsafe {
                        let _: () = msg_send![peripheral, setNotifyValue: Bool::YES, forCharacteristic: &*ch];
                    }
                    rx_found = Some(ch);
                } else if uuid_matches(&ch, ATVV_CTL_UUID) {
                    unsafe {
                        let _: () = msg_send![peripheral, setNotifyValue: Bool::YES, forCharacteristic: &*ch];
                    }
                    ctl_found = Some(ch);
                }
            }

            let mut caps_now = None;
            let mut open_now = None;
            STATE.with_borrow_mut(|st| {
                if let Some(tx) = tx_found {
                    st.tx_char = Some(tx);
                }
                if let Some(rx) = rx_found {
                    st.rx_char = Some(rx);
                }
                if let Some(ctl) = ctl_found {
                    st.ctl_char = Some(ctl);
                }
                if let Some(tx) = st.tx_char.clone() {
                    if !st.caps_sent {
                        st.caps_sent = true;
                        caps_now = Some(tx.clone());
                    }
                    if st.want_mic {
                        st.decoder.reset();
                        open_now = Some(tx);
                    }
                }
            });
            if let Some(tx) = caps_now {
                write_bytes(peripheral, &tx, &CMD_GET_CAPS);
            }
            if let Some(tx) = open_now {
                write_bytes(peripheral, &tx, &CMD_MIC_OPEN);
            }
        }

        #[unsafe(method(peripheral:didUpdateValueForCharacteristic:error:))]
        fn did_update_value(&self, peripheral: &AnyObject, characteristic: &AnyObject, error: *mut NSError) {
            if !error.is_null() {
                return;
            }
            let value: Option<Retained<NSData>> = unsafe { msg_send![characteristic, value] };
            let Some(data) = value else { return };
            let bytes = unsafe { data.as_bytes_unchecked() };
            if bytes.is_empty() {
                return;
            }

            if uuid_matches(characteristic, ATVV_RX_UUID) {
                STATE.with_borrow_mut(|st| {
                    if !st.want_mic {
                        return;
                    }
                    let Some(tx) = st.pcm_tx.as_ref() else { return };
                    let mut pcm = Vec::with_capacity(bytes.len() * 2);
                    st.decoder.decode_atvv_bytes(bytes, &mut pcm);
                    if !pcm.is_empty() && tx.send(pcm).is_err() {
                        st.pcm_tx = None;
                        st.want_mic = false;
                    }
                });
            } else if uuid_matches(characteristic, ATVV_CTL_UUID) {
                let mut reply_open = None;
                STATE.with_borrow_mut(|st| match bytes[0] {
                    CTL_START_SEARCH => {
                        if st.want_mic {
                            st.decoder.reset();
                            reply_open = st.tx_char.clone();
                        }
                    }
                    CTL_AUDIO_START => {
                        st.decoder.reset();
                        st.session_id = bytes.get(3).copied();
                    }
                    CTL_AUDIO_SYNC => {
                        if let Some((pred, idx)) = parse_audio_sync(bytes) {
                            st.decoder.sync(pred, idx);
                        }
                    }
                    CTL_AUDIO_STOP => {
                        st.pcm_tx = None;
                        st.want_mic = false;
                        st.session_id = None;
                    }
                    _ => {}
                });
                if let Some(tx) = reply_open {
                    write_bytes(peripheral, &tx, &CMD_MIC_OPEN);
                }
            }
        }
    }
);

impl AtvvDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

fn start_on_main(mtm: MainThreadMarker, generation: u64, pcm_tx: UnboundedSender<Vec<f32>>) {
    let mut need_central = false;
    let mut maybe_pair = None;
    let mut existing_central = None;

    STATE.with_borrow_mut(|st| {
        st.generation = generation;
        st.want_mic = true;
        st.pcm_tx = Some(pcm_tx);
        st.decoder.reset();
        need_central = st.central.is_none();
        if let (Some(periph), Some(tx)) = (st.peripheral.clone(), st.tx_char.clone()) {
            maybe_pair = Some((periph, tx));
        }
        existing_central = st.central.clone();
    });

    if need_central && let Some(central_cls) = AnyClass::get(c"CBCentralManager") {
        let delegate = AtvvDelegate::new(mtm);
        STATE.with_borrow_mut(|st| {
            if st.delegate.is_none() {
                st.delegate = Some(delegate.clone());
            }
        });
        let show_alert_key = NSString::from_str(CB_INIT_OPTION_SHOW_POWER_ALERT);
        let no = NSNumber::new_bool(false);
        let opts = NSDictionary::<NSString, AnyObject>::from_slices(&[&*show_alert_key], &[no.as_ref()]);
        // Release `STATE` before `initWithDelegate:` because CoreBluetooth may synchronously invoke
        // `centralManagerDidUpdateState:` on the main thread during initialization.
        let central: Option<Retained<AnyObject>> = unsafe {
            let alloc: Allocated<AnyObject> = msg_send![central_cls, alloc];
            msg_send![alloc, initWithDelegate: &*delegate, queue: None::<&AnyObject>, options: &*opts]
        };
        if let Some(central) = central {
            STATE.with_borrow_mut(|st| {
                st.delegate = Some(delegate);
                st.central = Some(central.clone());
            });
            existing_central = Some(central);
        }
    }

    if let Some((periph, tx)) = maybe_pair {
        let conn_state: isize = unsafe { msg_send![&*periph, state] };
        if conn_state == 2 {
            write_bytes(&periph, &tx, &CMD_MIC_OPEN);
            return;
        }
    }

    if let Some(central) = existing_central {
        let ble_state: isize = unsafe { msg_send![&*central, state] };
        if ble_state == CB_MANAGER_STATE_POWERED_ON {
            connect_known_remote(&central);
        }
    }
}

fn stop_on_main(generation: u64) {
    let mut candidate = None;
    STATE.with_borrow_mut(|st| {
        if generation < st.generation {
            return;
        }
        st.want_mic = false;
        st.pcm_tx = None;
        if let (Some(periph), Some(tx)) = (st.peripheral.clone(), st.tx_char.clone()) {
            let sid = st.session_id.take();
            candidate = Some((periph, tx, sid));
        }
    });
    if let Some((periph, tx, sid)) = candidate {
        let conn_state: isize = unsafe { msg_send![&*periph, state] };
        if conn_state == 2 {
            let payload = match sid {
                Some(sid) => vec![CMD_MIC_CLOSE, sid],
                None => vec![CMD_MIC_CLOSE],
            };
            write_bytes(&periph, &tx, &payload);
        }
    }
}

fn connect_known_remote(central: &AnyObject) {
    let Some(service_uuid) = cb_uuid(ATVV_SERVICE_UUID) else { return };
    let services = NSArray::<AnyObject>::from_retained_slice(&[service_uuid]);
    let found: Option<Retained<NSArray<AnyObject>>> =
        unsafe { msg_send![central, retrieveConnectedPeripheralsWithServices: &*services] };
    let Some(found) = found else { return };
    let Some(periph) = found.iter().next() else { return };

    let delegate = STATE.with_borrow_mut(|st| {
        st.peripheral = Some(periph.clone());
        st.delegate.clone()
    });
    if let Some(delegate) = delegate {
        unsafe {
            let _: () = msg_send![&*periph, setDelegate: &*delegate];
        }
    }
    unsafe {
        let _: () = msg_send![central, connectPeripheral: &*periph, options: None::<&AnyObject>];
    }
}

fn cb_uuid(text: &str) -> Option<Retained<AnyObject>> {
    let cls = AnyClass::get(c"CBUUID")?;
    let s = NSString::from_str(text);
    unsafe { msg_send![cls, UUIDWithString: &*s] }
}

fn uuid_matches(obj: &AnyObject, expected: &str) -> bool {
    let uuid: Option<Retained<AnyObject>> = unsafe { msg_send![obj, UUID] };
    let Some(uuid) = uuid else { return false };
    let uuid_str: Option<Retained<NSString>> = unsafe { msg_send![&*uuid, UUIDString] };
    uuid_str.is_some_and(|s| s.to_string().eq_ignore_ascii_case(expected))
}

fn write_bytes(peripheral: &AnyObject, characteristic: &AnyObject, bytes: &[u8]) {
    let data = NSData::with_bytes(bytes);
    let props: usize = unsafe { msg_send![characteristic, properties] };
    let write_type = if (props & CB_CHAR_PROP_WRITE_WITHOUT_RESPONSE) != 0 {
        CB_WRITE_WITHOUT_RESPONSE
    } else {
        CB_WRITE_WITH_RESPONSE
    };
    unsafe {
        let _: () = msg_send![
            peripheral,
            writeValue: &*data,
            forCharacteristic: characteristic,
            type: write_type
        ];
    }
}
