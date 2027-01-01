//! Windows raw input backend for native HID TV remotes (Xiaomi `0x2717:0x32B8` and compatible
//! Bluetooth/USB TV remotes).
//!
//! Windows never lets an app open a keyboard, which is what these remotes are, so nothing can be
//! seized. Raw input does say which device each key came from, and that is used in two ways:
//!
//! - A `WH_GETMESSAGE` hook on the app's own message queue drops the remote's keystrokes before the
//!   app sees them, by looking each one up in [`KeyGate`]. While exclusive capture is on the app is
//!   in front, so that queue is where all of them go.
//! - A low-level keyboard hook swallows the few keys that act on the whole computer whichever app
//!   is in front: power, volume and media. It runs before raw input and can't name a device, so
//!   media keys wait briefly for the remote's own HID report, and power and sleep, which few
//!   keyboards have, are taken as the remote's.
//!
//! Raw input only carries keys Windows has a scan code for. A remote that sends Back (`0xF1`) or
//! Volume (`0x80`/`0x81`) on the keyboard page, as the Xiaomi RC003 does, is never heard on those.

use std::{
    cell::RefCell,
    collections::VecDeque,
    ffi::c_void,
    mem::{offset_of, size_of},
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicIsize, Ordering},
    },
    time::Duration,
};

use web_time::Instant;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use windows::{
    Win32::{
        Devices::HumanInterfaceDevice::{
            HIDD_ATTRIBUTES, HIDP_STATUS_SUCCESS, HidD_GetAttributes, HidD_GetProductString, HidP_GetUsagesEx,
            HidP_Input, HidP_MaxUsageListLength, PHIDP_PREPARSED_DATA, USAGE_AND_PAGE,
        },
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WPARAM},
        Storage::FileSystem::{
            CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::Threading::{GetCurrentThreadId, INFINITE},
        UI::{
            Input::{
                GetRawInputData, GetRawInputDeviceInfoW, GetRawInputDeviceList, GetRegisteredRawInputDevices,
                HRAWINPUT, KeyboardAndMouse::VK_SLEEP, RAWHID, RAWINPUT, RAWINPUTDEVICE, RAWINPUTDEVICELIST,
                RAWINPUTHEADER, RID_INPUT, RIDEV_DEVNOTIFY, RIDEV_INPUTSINK, RIDEV_REMOVE, RIDI_DEVICENAME,
                RIDI_PREPARSEDDATA, RIM_TYPEHID, RIM_TYPEKEYBOARD, RegisterRawInputDevices,
            },
            WindowsAndMessaging::{
                CallNextHookEx, CreateWindowExW, DestroyWindow, DispatchMessageW, GIDC_ARRIVAL, HC_ACTION, HHOOK,
                HWND_MESSAGE, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED, MSG, MWMO_INPUTAVAILABLE,
                MsgWaitForMultipleObjectsEx, PEEK_MESSAGE_REMOVE_TYPE, PM_REMOVE, PeekMessageW, PostMessageW,
                QS_ALLINPUT, QS_RAWINPUT, RI_KEY_BREAK, RI_KEY_E0, SetWindowsHookExW, UnhookWindowsHookEx,
                WH_GETMESSAGE, WH_KEYBOARD_LL, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_INPUT, WM_INPUT_DEVICE_CHANGE,
                WM_KEYDOWN, WM_KEYUP, WM_NULL, WM_SYSKEYDOWN, WM_SYSKEYUP,
            },
        },
    },
    core::{PCWSTR, w},
};

use crate::{
    AtvvClient, EventSuppressor, RemoteButton, RemoteControl, RemoteEvent, RemoteInfo, RemoteTracker,
    SUPPRESS_HOLD_WATCHDOG, SUPPRESS_RELEASE_GRACE, is_supported_remote_device, map_hid_usage, remote_has_ble_mic,
    resolve_remote_name,
};

/// How long the app's queue waits for raw input to name the device behind one of its keystrokes.
/// The two are posted together, so it is only ever spent on keystrokes another program made up.
const GATE_WAIT: Duration = Duration::from_millis(12);
/// How far apart the two may be stamped, in milliseconds.
const GATE_SKEW_MS: u32 = 30;
const GATE_KEYS: usize = 64;
/// How long a media key waits for a remote's own report of it.
const MEDIA_WAIT: Duration = Duration::from_millis(15);

const KEYBOARD_PAGE: u32 = 0x07;
const WM_RECONFIGURE: u32 = WM_APP;
/// The keyboards, consumer controls and system controls remotes are made of, as `(page, usage)`.
const LISTENED: [(u16, u16); 3] = [(0x01, 0x06), (0x0C, 0x01), (0x01, 0x80)];

/// Raw input is registered for the whole process, so an old listener mustn't remove a newer one's.
static REGISTRATION: Mutex<()> = Mutex::new(());
/// The gate the app's message hook asks. Hooks take no context of their own.
static GATE: Mutex<Option<Arc<KeyGate>>> = Mutex::new(None);

thread_local! {
    static LISTENER: RefCell<Option<Listener>> = const { RefCell::new(None) };
}

pub(crate) fn start(
    exclusive: bool,
    wake_on_power: bool,
) -> Option<(UnboundedReceiver<RemoteEvent>, Arc<RemoteControl>)> {
    let (tx, rx) = unbounded_channel();
    let window = Arc::new(AtomicIsize::new(0));
    let window_for_cb = Arc::clone(&window);
    let control = Arc::new(RemoteControl {
        exclusive: AtomicBool::new(exclusive),
        app_active: AtomicBool::new(true),
        wake_on_power: AtomicBool::new(wake_on_power),
        paused: AtomicBool::new(false),
        stopped: AtomicBool::new(false),
        suppressor: Mutex::new(EventSuppressor::default()),
        notify_reconfigure: Box::new(move || {
            let hwnd = window_for_cb.load(Ordering::SeqCst);
            if hwnd != 0 {
                let _ = unsafe { PostMessageW(Some(HWND(hwnd as *mut c_void)), WM_RECONFIGURE, WPARAM(0), LPARAM(0)) };
            }
        }),
        atvv: AtvvClient::new(),
    });
    let control_thread = Arc::clone(&control);
    let app_thread = unsafe { GetCurrentThreadId() };
    let spawned = std::thread::Builder::new()
        .name("icebow-remote-hid".to_owned())
        .spawn(move || run(tx, control_thread, &window, app_thread));
    spawned.ok().map(|_| (rx, control))
}

fn run(tx: UnboundedSender<RemoteEvent>, control: Arc<RemoteControl>, window: &AtomicIsize, app_thread: u32) {
    // A message-only window of a class every process has, there to receive raw input.
    let created = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
    };
    let hwnd = match created {
        Ok(hwnd) => hwnd,
        Err(why) => {
            log::warn!("couldn't listen for TV remotes: {why}");
            return;
        }
    };
    LISTENER.set(Some(Listener::new(tx, control, hwnd, app_thread)));
    if let Err(why) = register(hwnd) {
        log::warn!("couldn't listen for TV remotes: {why}");
    } else {
        with_listener(Listener::add_present_devices);
        // From here a change of settings wakes the loop. One made before is caught by its first pass.
        window.store(hwnd.0 as isize, Ordering::SeqCst);
        message_loop();
    }
    window.store(0, Ordering::SeqCst);
    if let Some(mut listener) = LISTENER.take() {
        listener.release();
    }
    unregister(hwnd);
    let _ = unsafe { DestroyWindow(hwnd) };
}

fn message_loop() {
    loop {
        let Some(Some(sleep)) = with_listener(Listener::settle) else {
            return;
        };
        let millis = sleep.map_or(INFINITE, |d| d.as_millis().min(60_000) as u32 + 1);
        unsafe { MsgWaitForMultipleObjectsEx(None, millis, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            receive(&msg);
        }
    }
}

fn receive(msg: &MSG) {
    match msg.message {
        WM_INPUT => {
            if let Some(input) = RawPacket::read(msg.lParam) {
                with_listener(|l| l.on_raw_input(&input, msg.time));
            }
        }
        WM_INPUT_DEVICE_CHANGE => {
            let handle = msg.lParam.0;
            if msg.wParam.0 as u32 == GIDC_ARRIVAL {
                with_listener(|l| l.add_device(handle));
            } else {
                with_listener(|l| l.remove_device(handle));
            }
        }
        _ => {}
    }
    // `DefWindowProc` frees the raw input.
    unsafe { DispatchMessageW(msg) };
}

/// Runs `f` on this thread's listener. `None` once it is gone, or while it is already in use, which
/// a hook called back in the middle of other work would find.
fn with_listener<R>(f: impl FnOnce(&mut Listener) -> R) -> Option<R> {
    LISTENER.with(|slot| slot.try_borrow_mut().ok()?.as_mut().map(f))
}

fn register(hwnd: HWND) -> windows::core::Result<()> {
    let _guard = REGISTRATION.lock().unwrap_or_else(PoisonError::into_inner);
    let devices = LISTENED.map(|(page, usage)| RAWINPUTDEVICE {
        usUsagePage: page,
        usUsage: usage,
        dwFlags: RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
        hwndTarget: hwnd,
    });
    unsafe { RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32) }
}

fn unregister(hwnd: HWND) {
    let _guard = REGISTRATION.lock().unwrap_or_else(PoisonError::into_inner);
    let mut registered = [RAWINPUTDEVICE::default(); 16];
    let mut len = registered.len() as u32;
    let found = unsafe {
        GetRegisteredRawInputDevices(Some(registered.as_mut_ptr()), &mut len, size_of::<RAWINPUTDEVICE>() as u32)
    };
    let ours: Vec<RAWINPUTDEVICE> = registered
        .iter()
        .take(if found == u32::MAX { 0 } else { found as usize })
        .filter(|device| device.hwndTarget == hwnd)
        .map(|device| RAWINPUTDEVICE { dwFlags: RIDEV_REMOVE, hwndTarget: HWND::default(), ..*device })
        .collect();
    if !ours.is_empty() {
        let _ = unsafe { RegisterRawInputDevices(&ours, size_of::<RAWINPUTDEVICE>() as u32) };
    }
}

/// One of the devices a remote shows up as. Most are a keyboard, a consumer control, or both.
struct Device {
    handle: isize,
    info: RemoteInfo,
    /// How to read its reports, for anything but a keyboard. Kept in `u64`s to be aligned.
    preparsed: Option<Vec<u64>>,
    /// What each report ID last said was pressed.
    pressed: Vec<(u8, Vec<(u16, u16)>)>,
}

/// A key that acts on the whole computer, last reported by the remote.
#[derive(Debug, Clone, Copy)]
struct MediaKey {
    vk: u32,
    held: bool,
    at: Instant,
}

struct Listener {
    tx: UnboundedSender<RemoteEvent>,
    control: Arc<RemoteControl>,
    window: HWND,
    app_thread: u32,
    tracker: RemoteTracker,
    /// Whether the app last had the remote paused.
    paused: bool,
    devices: Vec<Device>,
    media: Vec<MediaKey>,
    events: Vec<RemoteEvent>,
    gate: Arc<KeyGate>,
    app_hook: Option<HHOOK>,
    system_hook: Option<HHOOK>,
}

impl Listener {
    fn new(tx: UnboundedSender<RemoteEvent>, control: Arc<RemoteControl>, window: HWND, app_thread: u32) -> Self {
        Self {
            tx,
            control,
            window,
            app_thread,
            tracker: RemoteTracker::default(),
            paused: false,
            devices: Vec::new(),
            media: Vec::new(),
            events: Vec::with_capacity(8),
            gate: Arc::new(KeyGate::default()),
            app_hook: None,
            system_hook: None,
        }
    }

    /// Catches up with the settings and the clock. Returns how long nothing will happen by itself
    /// (`None` inside for ever), or `None` when it is time to stop.
    fn settle(&mut self) -> Option<Option<Duration>> {
        if self.control.is_stopped() || self.tx.is_closed() {
            return None;
        }
        // Only a change is passed on: holding Power pauses the tracker alone, which keeps the keys of
        // a remote in a pocket from reaching the app.
        let paused = self.control.paused();
        if std::mem::replace(&mut self.paused, paused) != paused {
            self.tracker.set_paused(paused, &mut self.events);
        }
        self.sync_hooks();
        let now = Instant::now();
        self.tracker.tick(now, self.control.app_active(), &mut self.events);
        self.flush();
        Some(self.tracker.next_deadline().map(|at| at.saturating_duration_since(now)))
    }

    fn flush(&mut self) {
        let mut paused_changed = None;
        for event in self.events.drain(..) {
            if let RemoteEvent::PausedChanged(paused) = event {
                paused_changed = Some(paused);
            }
            let _ = self.tx.send(event);
        }
        if let Some(paused) = paused_changed {
            self.paused = paused;
            self.control.set_paused(paused);
            self.sync_hooks();
        }
    }

    /// Whether the keys that act on the whole computer are kept from doing so. Goes on while the
    /// remote is paused, as Power is what resumes it.
    fn guards_system_keys(&self) -> bool {
        !self.control.is_stopped() && self.control.exclusive() && self.control.app_active() && !self.devices.is_empty()
    }

    fn sync_hooks(&mut self) {
        let guard_app = self.control.should_seize() && !self.devices.is_empty();
        if guard_app && self.app_hook.is_none() {
            *GATE.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&self.gate));
            self.app_hook =
                hooked(unsafe { SetWindowsHookExW(WH_GETMESSAGE, Some(on_app_message), None, self.app_thread) });
        } else if !guard_app {
            self.unhook_app();
        }

        let guard_system = self.guards_system_keys();
        if guard_system && self.system_hook.is_none() {
            self.system_hook = hooked(unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_system_key), None, 0) });
        } else if !guard_system {
            self.media.clear();
            if let Some(hook) = self.system_hook.take() {
                let _ = unsafe { UnhookWindowsHookEx(hook) };
            }
        }
    }

    fn unhook_app(&mut self) {
        if let Some(hook) = self.app_hook.take() {
            let _ = unsafe { UnhookWindowsHookEx(hook) };
        }
        let mut current = GATE.lock().unwrap_or_else(PoisonError::into_inner);
        if current.as_ref().is_some_and(|gate| Arc::ptr_eq(gate, &self.gate)) {
            *current = None;
        }
        drop(current);
        self.gate.clear();
    }

    fn release(&mut self) {
        self.unhook_app();
        if let Some(hook) = self.system_hook.take() {
            let _ = unsafe { UnhookWindowsHookEx(hook) };
        }
        self.control.stop_ble_mic();
    }

    /// Arrivals are announced from registration on. What was there before has to be looked up.
    fn add_present_devices(&mut self) {
        let size = size_of::<RAWINPUTDEVICELIST>() as u32;
        let mut len = 0_u32;
        unsafe { GetRawInputDeviceList(None, &mut len, size) };
        // Room for a few plugged in between the two calls.
        len += 8;
        let mut list = vec![RAWINPUTDEVICELIST::default(); len as usize];
        let found = unsafe { GetRawInputDeviceList(Some(list.as_mut_ptr()), &mut len, size) };
        if found == u32::MAX {
            return;
        }
        for device in list.iter().take(found as usize) {
            self.add_device(device.hDevice.0 as isize);
        }
    }

    fn add_device(&mut self, handle: isize) {
        if self.devices.iter().any(|d| d.handle == handle) {
            return;
        }
        let Some((vendor_id, product_id, product)) = identify(handle) else {
            return;
        };
        let name = resolve_remote_name(vendor_id, product_id, product, None);
        if !is_supported_remote_device(vendor_id, product_id, &name, false) {
            return;
        }
        let info =
            RemoteInfo { has_mic: remote_has_ble_mic(vendor_id, product_id, &name), name, vendor_id, product_id };
        self.devices.push(Device {
            handle,
            info: info.clone(),
            preparsed: preparsed_data(handle),
            pressed: Vec::new(),
        });
        // One remote is several devices, and is announced once.
        if self.devices.len() == 1 {
            if info.has_mic {
                self.control.atvv.prepare();
            }
            self.tracker.on_connected(info, &mut self.events);
            self.flush();
        }
    }

    fn remove_device(&mut self, handle: isize) {
        let before = self.devices.len();
        self.devices.retain(|d| d.handle != handle);
        if before > 0 && self.devices.is_empty() {
            self.control.stop_ble_mic();
            self.tracker.on_disconnected(&mut self.events);
            self.flush();
        }
    }

    fn on_raw_input(&mut self, input: &RawPacket, time: u32) {
        let header = input.header();
        let device = self.devices.iter().position(|d| d.handle == header.hDevice.0 as isize);
        if header.dwType == RIM_TYPEKEYBOARD.0 {
            let key = unsafe { input.raw().data.keyboard };
            let flags = u32::from(key.Flags);
            let scan = Scan { code: key.MakeCode, e0: flags & RI_KEY_E0 != 0 };
            let pressed = flags & RI_KEY_BREAK == 0;
            let button = scan.button().or((key.VKey == VK_SLEEP.0).then_some(RemoteButton::Power));
            if button.is_some() && self.app_hook.is_some() {
                self.gate.record(RawKey { scan, pressed, time, remote: device.is_some() });
            }
            if let (Some(_), Some(button)) = (device, button) {
                self.on_button(button, pressed);
            }
        } else if header.dwType == RIM_TYPEHID.0
            && let Some(index) = device
        {
            for report in input.hid_reports() {
                self.on_report(index, report);
            }
        }
    }

    fn on_report(&mut self, index: usize, report: &[u8]) {
        let device = &mut self.devices[index];
        let (Some(preparsed), Some(&id)) = (&device.preparsed, report.first()) else {
            return;
        };
        let Some(now_pressed) = usages(preparsed, report) else {
            return;
        };
        let was_pressed = match device.pressed.iter_mut().find(|(known, _)| *known == id) {
            Some((_, usages)) => std::mem::replace(usages, now_pressed.clone()),
            None => {
                device.pressed.push((id, now_pressed.clone()));
                Vec::new()
            }
        };
        for (usage, pressed) in edges(&was_pressed, &now_pressed) {
            let (page, usage) = (u32::from(usage.0), u32::from(usage.1));
            if let Some(vk) = media_key(page, usage) {
                self.media.retain(|key| key.vk != vk);
                self.media.push(MediaKey { vk, held: pressed, at: Instant::now() });
            }
            if let Some(button) = map_hid_usage(page, usage) {
                self.on_button(button, pressed);
            }
        }
    }

    fn on_button(&mut self, button: RemoteButton, pressed: bool) {
        // A press means the remote is awake, so its mic can be reached before it is wanted.
        if pressed && self.devices.first().is_some_and(|d| d.info.has_mic) {
            self.control.atvv.prepare();
        }
        let (active, wake) = (self.control.app_active(), self.control.wake_on_power());
        self.tracker.on_button_change(button, pressed, Instant::now(), active, wake, &mut self.events);
        self.flush();
    }

    fn reports_media(&self) -> bool {
        self.devices.iter().any(|d| d.preparsed.is_some())
    }

    fn sent_media_key(&self, vk: u32) -> bool {
        self.media.iter().any(|key| {
            let limit = if key.held { SUPPRESS_HOLD_WATCHDOG } else { SUPPRESS_RELEASE_GRACE };
            key.vk == vk && key.at.elapsed() <= limit
        })
    }
}

fn hooked(hook: windows::core::Result<HHOOK>) -> Option<HHOOK> {
    hook.inspect_err(|why| log::warn!("couldn't keep the TV remote's keys to Icebow: {why}")).ok()
}

/// Runs on the app's thread as it takes each message off its queue.
unsafe extern "system" fn on_app_message(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        let msg = unsafe { &mut *(lparam.0 as *mut MSG) };
        if from_remote(msg) {
            msg.message = WM_NULL;
            msg.wParam = WPARAM(0);
            msg.lParam = LPARAM(0);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn from_remote(msg: &MSG) -> bool {
    let pressed = match msg.message {
        WM_KEYDOWN | WM_SYSKEYDOWN => true,
        WM_KEYUP | WM_SYSKEYUP => false,
        _ => return false,
    };
    let scan = Scan::from_key_message(msg.lParam);
    if scan.button().is_none() {
        return false;
    }
    let gate = GATE.lock().unwrap_or_else(PoisonError::into_inner).clone();
    gate.is_some_and(|gate| gate.is_from_remote(scan, pressed, msg.time))
}

/// Runs on the listener's thread for every key pressed anywhere, before it goes anywhere.
unsafe extern "system" fn on_system_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        let key = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let pressed = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        if swallows_system_key(key, pressed) {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn swallows_system_key(key: &KBDLLHOOKSTRUCT, pressed: bool) -> bool {
    let scan = Scan { code: key.scanCode as u16, e0: key.flags.contains(LLKHF_EXTENDED) };
    if (scan.is_power() || key.vkCode == u32::from(VK_SLEEP.0)) && !key.flags.contains(LLKHF_INJECTED) {
        // Swallowed here, it never becomes raw input, so this is where it is heard.
        return with_listener(|l| {
            let guarded = l.guards_system_keys();
            if guarded {
                l.on_button(RemoteButton::Power, pressed);
            }
            guarded
        })
        .unwrap_or(false);
    }
    if !MEDIA_KEYS.iter().any(|(_, _, vk)| *vk == key.vkCode) {
        return false;
    }
    let Some(Some(window)) = with_listener(|l| (l.control.should_seize() && l.reports_media()).then_some(l.window))
    else {
        return false;
    };
    let deadline = Instant::now() + MEDIA_WAIT;
    loop {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, Some(window), WM_INPUT, WM_INPUT, raw_input_only()) }.as_bool() {
            receive(&msg);
        }
        if with_listener(|l| l.sent_media_key(key.vkCode)).unwrap_or(false) {
            return true;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        unsafe { MsgWaitForMultipleObjectsEx(None, left.as_millis() as u32 + 1, QS_RAWINPUT, MWMO_INPUTAVAILABLE) };
    }
}

/// Leaves everything but raw input alone, sent messages included: one of those could be another key
/// for the hook that is waiting.
fn raw_input_only() -> PEEK_MESSAGE_REMOVE_TYPE {
    PEEK_MESSAGE_REMOVE_TYPE(PM_REMOVE.0 | (QS_RAWINPUT.0 << 16))
}

/// A key as the hardware names it, the one thing raw input, window messages and hooks agree on. An
/// input method can change a key's virtual code on its way to the app, but not this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Scan {
    code: u16,
    e0: bool,
}

impl Scan {
    fn from_key_message(lparam: LPARAM) -> Self {
        Self { code: ((lparam.0 >> 16) & 0xFF) as u16, e0: (lparam.0 >> 24) & 1 != 0 }
    }

    /// A remote's Power button is the power key by its usage, and has been seen to arrive as Sleep.
    fn is_power(self) -> bool {
        matches!((self.code, self.e0), (0x5E | 0x5F, true))
    }

    /// The remote button Windows turned into this key.
    fn button(self) -> Option<RemoteButton> {
        if self.is_power() {
            return Some(RemoteButton::Power);
        }
        SCAN_USAGES
            .iter()
            .find(|(code, e0, _)| (*code, *e0) == (self.code, self.e0))
            .and_then(|(_, _, usage)| map_hid_usage(KEYBOARD_PAGE, *usage))
    }
}

/// `(scan code, E0 prefix, keyboard-page usage)` for the usages remotes send.
const SCAN_USAGES: [(u16, bool, u32); 15] = [
    (0x1C, false, 0x28),
    (0x01, false, 0x29),
    (0x0E, false, 0x2A),
    (0x29, false, 0x35),
    (0x3B, false, 0x3A),
    (0x3F, false, 0x3E),
    (0x58, false, 0x45),
    (0x47, true, 0x4A),
    (0x4D, true, 0x4F),
    (0x4B, true, 0x50),
    (0x50, true, 0x51),
    (0x48, true, 0x52),
    (0x1C, true, 0x58),
    (0x5D, true, 0x65),
    (0x5E, true, 0x66),
];

/// `(page, usage, virtual key)` for the reports Windows itself acts on.
const MEDIA_KEYS: [(u32, u32, u32); 11] = [
    (0x0C, 0x0032, 0x5F),
    (0x01, 0x0082, 0x5F),
    (0x0C, 0x00B5, 0xB0),
    (0x0C, 0x00B6, 0xB1),
    (0x0C, 0x00B7, 0xB2),
    (0x0C, 0x00CD, 0xB3),
    (0x0C, 0x00E2, 0xAD),
    (0x0C, 0x00E9, 0xAF),
    (0x0C, 0x00EA, 0xAE),
    (0x0C, 0x0223, 0xAC),
    (0x0C, 0x0224, 0xA6),
];

fn media_key(page: u32, usage: u32) -> Option<u32> {
    MEDIA_KEYS.iter().find(|(p, u, _)| (*p, *u) == (page, usage)).map(|(_, _, vk)| *vk)
}

/// One keyboard event as raw input told it.
#[derive(Debug, Clone, Copy)]
struct RawKey {
    scan: Scan,
    pressed: bool,
    time: u32,
    remote: bool,
}

/// Tells the app's thread which of its keystrokes came from a remote. The listener's thread writes
/// down each key it hears, and the app's thread looks its own up by key and time.
#[derive(Default)]
struct KeyGate {
    heard: Mutex<VecDeque<RawKey>>,
    news: Condvar,
}

impl KeyGate {
    fn record(&self, key: RawKey) {
        let mut heard = self.heard.lock().unwrap_or_else(PoisonError::into_inner);
        if heard.len() == GATE_KEYS {
            heard.pop_front();
        }
        heard.push_back(key);
        drop(heard);
        self.news.notify_all();
    }

    fn clear(&self) {
        self.heard.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    /// Waits for the listener if it hasn't got to this keystroke yet. A keystroke nobody heard of
    /// is not the remote's.
    fn is_from_remote(&self, scan: Scan, pressed: bool, time: u32) -> bool {
        let find = |heard: &VecDeque<RawKey>| {
            heard
                .iter()
                .filter(|key| key.scan == scan && key.pressed == pressed)
                .map(|key| (tick_distance(key.time, time), key.remote))
                .filter(|(skew, _)| *skew <= GATE_SKEW_MS)
                .min_by_key(|(skew, _)| *skew)
        };
        let heard = self.heard.lock().unwrap_or_else(PoisonError::into_inner);
        let (heard, _) = self
            .news
            .wait_timeout_while(heard, GATE_WAIT, |heard| find(heard).is_none())
            .unwrap_or_else(PoisonError::into_inner);
        find(&heard).is_some_and(|(_, remote)| remote)
    }
}

/// Milliseconds between two tick counts, which wrap every 49 days.
fn tick_distance(a: u32, b: u32) -> u32 {
    a.wrapping_sub(b).min(b.wrapping_sub(a))
}

/// What was released and what was pressed between two reports, releases first.
fn edges(before: &[(u16, u16)], after: &[(u16, u16)]) -> Vec<((u16, u16), bool)> {
    let released = before.iter().filter(|usage| !after.contains(usage)).map(|usage| (*usage, false));
    let pressed = after.iter().filter(|usage| !before.contains(usage)).map(|usage| (*usage, true));
    released.chain(pressed).collect()
}

/// A `WM_INPUT` payload, kept in `u64`s to be aligned and never shorter than a whole [`RAWINPUT`].
struct RawPacket {
    buffer: Vec<u64>,
    len: usize,
}

impl RawPacket {
    fn read(lparam: LPARAM) -> Option<Self> {
        let source = HRAWINPUT(lparam.0 as *mut c_void);
        let header = size_of::<RAWINPUTHEADER>() as u32;
        let mut len = 0_u32;
        unsafe { GetRawInputData(source, RID_INPUT, None, &mut len, header) };
        if (len as usize) < size_of::<RAWINPUTHEADER>() {
            return None;
        }
        let mut buffer = vec![0_u64; (len as usize).max(size_of::<RAWINPUT>()).div_ceil(size_of::<u64>())];
        let read = unsafe { GetRawInputData(source, RID_INPUT, Some(buffer.as_mut_ptr().cast()), &mut len, header) };
        (read != u32::MAX && read > 0).then_some(Self { buffer, len: read as usize })
    }

    fn raw(&self) -> &RAWINPUT {
        // SAFETY: the buffer is aligned, zeroed where Windows wrote nothing, and at least this big.
        unsafe { &*self.buffer.as_ptr().cast::<RAWINPUT>() }
    }

    fn header(&self) -> &RAWINPUTHEADER {
        &self.raw().header
    }

    /// The reports of a packet that isn't from a keyboard or mouse.
    fn hid_reports(&self) -> impl Iterator<Item = &[u8]> {
        let hid = unsafe { self.raw().data.hid };
        let start = offset_of!(RAWINPUT, data) + offset_of!(RAWHID, bRawData);
        // SAFETY: `len` bytes were written to the buffer, which is no shorter.
        let bytes = unsafe { std::slice::from_raw_parts(self.buffer.as_ptr().cast::<u8>(), self.len) };
        let reports = bytes.get(start..).unwrap_or_default();
        reports.chunks_exact((hid.dwSizeHid as usize).max(1)).take(hid.dwCount as usize)
    }
}

fn usages(preparsed: &[u64], report: &[u8]) -> Option<Vec<(u16, u16)>> {
    let preparsed = PHIDP_PREPARSED_DATA(preparsed.as_ptr() as isize);
    let mut len = unsafe { HidP_MaxUsageListLength(HidP_Input, None, preparsed) };
    let mut list = vec![USAGE_AND_PAGE::default(); len as usize];
    let status = unsafe { HidP_GetUsagesEx(HidP_Input, None, list.as_mut_ptr(), &mut len, preparsed, report) };
    if status != HIDP_STATUS_SUCCESS {
        return None;
    }
    list.truncate(len as usize);
    Some(list.iter().map(|found| (found.UsagePage, found.Usage)).filter(|(_, usage)| *usage != 0).collect())
}

fn preparsed_data(handle: isize) -> Option<Vec<u64>> {
    let device = Some(HANDLE(handle as *mut c_void));
    let mut len = 0_u32;
    unsafe { GetRawInputDeviceInfoW(device, RIDI_PREPARSEDDATA, None, &mut len) };
    if len == 0 {
        return None;
    }
    let mut data = vec![0_u64; (len as usize).div_ceil(size_of::<u64>())];
    let read = unsafe { GetRawInputDeviceInfoW(device, RIDI_PREPARSEDDATA, Some(data.as_mut_ptr().cast()), &mut len) };
    (read != u32::MAX && read > 0).then_some(data)
}

/// A HID device's vendor, product and product name. `None` for anything that isn't HID, such as a
/// laptop's own keyboard.
fn identify(handle: isize) -> Option<(u16, u16, Option<String>)> {
    let device = Some(HANDLE(handle as *mut c_void));
    let mut len = 0_u32;
    unsafe { GetRawInputDeviceInfoW(device, RIDI_DEVICENAME, None, &mut len) };
    let mut path = vec![0_u16; len as usize + 1];
    let read = unsafe { GetRawInputDeviceInfoW(device, RIDI_DEVICENAME, Some(path.as_mut_ptr().cast()), &mut len) };
    if read == u32::MAX || read == 0 {
        return None;
    }
    unsafe {
        // No access rights: Windows opens a keyboard for questions about it, never to be read.
        let file = CreateFileW(
            PCWSTR(path.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .ok()?;
        let mut attributes = HIDD_ATTRIBUTES { Size: size_of::<HIDD_ATTRIBUTES>() as u32, ..Default::default() };
        let known = HidD_GetAttributes(file, &mut attributes);
        let mut name = [0_u16; 127];
        let named = HidD_GetProductString(file, name.as_mut_ptr().cast(), size_of_val(&name) as u32);
        let _ = CloseHandle(file);
        known.then(|| {
            let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
            let name = String::from_utf16_lossy(&name[..end]).trim().to_owned();
            (attributes.VendorID, attributes.ProductID, (named && !name.is_empty()).then_some(name))
        })
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Devices::HumanInterfaceDevice::{
        HIDP_KEYBOARD_MODIFIER_STATE, HidP_Keyboard_Make, HidP_TranslateUsagesToI8042ScanCodes,
    };

    use windows::core::PCSTR;

    use super::*;

    const ENTER: Scan = Scan { code: 0x1C, e0: false };

    fn heard(scan: Scan, pressed: bool, time: u32, remote: bool) -> RawKey {
        RawKey { scan, pressed, time, remote }
    }

    /// What Windows' keyboard driver turns a usage into, or `None` when it drops it.
    fn translated(usage: u16) -> Option<Scan> {
        unsafe extern "system" fn insert(context: *const c_void, codes: PCSTR, len: u32) -> bool {
            let out = unsafe { &mut *context.cast_mut().cast::<Vec<u8>>() };
            out.extend(unsafe { std::slice::from_raw_parts(codes.0, len as usize) });
            true
        }
        let mut codes: Vec<u8> = Vec::new();
        let mut modifiers = HIDP_KEYBOARD_MODIFIER_STATE::default();
        let _ = unsafe {
            HidP_TranslateUsagesToI8042ScanCodes(
                &[usage],
                HidP_Keyboard_Make,
                &mut modifiers,
                Some(insert),
                Some((&raw mut codes).cast()),
            )
        };
        match codes[..] {
            [0xE0, code] => Some(Scan { code: code.into(), e0: true }),
            [code] => Some(Scan { code: code.into(), e0: false }),
            _ => None,
        }
    }

    #[test]
    fn scan_codes_match_the_ones_windows_makes_of_each_usage() {
        for (code, e0, usage) in SCAN_USAGES {
            assert_eq!(translated(usage as u16), Some(Scan { code, e0 }), "usage {usage:#x}");
            assert!(Scan { code, e0 }.button().is_some(), "usage {usage:#x} is a button");
        }
        // Why the Xiaomi RC003's Back and Volume can't be heard. Should Windows ever learn them,
        // they belong in the table and Hold Left need no longer stand in for Back.
        for usage in [0xF1, 0x80, 0x81] {
            assert_eq!(translated(usage), None, "usage {usage:#x}");
        }
    }

    #[test]
    fn a_key_message_names_the_same_key_as_raw_input() {
        assert_eq!(Scan::from_key_message(LPARAM(0x001C_0001)), ENTER);
        assert_eq!(Scan::from_key_message(LPARAM(0xC148_0001_u32 as isize)).button(), Some(RemoteButton::Up));
        assert_eq!(Scan::from_key_message(LPARAM(0x001E_0001)).button(), None, "A is no remote's");
        for sleep_or_power in [0x5E, 0x5F] {
            assert_eq!(Scan { code: sleep_or_power, e0: true }.button(), Some(RemoteButton::Power));
        }
    }

    #[test]
    fn gate_takes_the_remotes_keys_and_leaves_the_keyboards() {
        let gate = KeyGate::default();
        gate.record(heard(ENTER, true, 1_000, true));
        gate.record(heard(ENTER, false, 1_080, true));
        gate.record(heard(ENTER, true, 1_500, false));

        assert!(gate.is_from_remote(ENTER, true, 1_000));
        assert!(gate.is_from_remote(ENTER, false, 1_081));
        assert!(!gate.is_from_remote(ENTER, true, 1_500), "the keyboard's own Enter gets through");
        assert!(!gate.is_from_remote(ENTER, true, 9_000), "a keystroke nobody heard gets through");
        assert!(!gate.is_from_remote(Scan { code: 0x1C, e0: true }, true, 1_000), "keypad Enter is another key");
        gate.clear();
        assert!(!gate.is_from_remote(ENTER, true, 1_000));
    }

    #[test]
    fn gate_waits_for_the_listener_and_survives_the_clock_wrapping() {
        let gate = Arc::new(KeyGate::default());
        let listener = Arc::clone(&gate);
        let told = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(2));
            listener.record(heard(ENTER, true, u32::MAX, true));
        });
        // The listener may be late on a busy computer, and then the second look finds it.
        let first = gate.is_from_remote(ENTER, true, 3);
        told.join().unwrap();
        assert!(first || gate.is_from_remote(ENTER, true, 3));
    }

    #[test]
    fn reports_become_presses_and_releases() {
        let (volume_up, home) = ((0x0C, 0xE9), (0x0C, 0x223));
        assert_eq!(edges(&[], &[volume_up]), vec![(volume_up, true)]);
        assert_eq!(edges(&[volume_up], &[volume_up]), vec![]);
        assert_eq!(edges(&[volume_up], &[home]), vec![(volume_up, false), (home, true)]);
        assert_eq!(edges(&[home], &[]), vec![(home, false)]);
        assert_eq!(media_key(0x0C, 0xE9), Some(0xAF));
        assert_eq!(media_key(0x0C, 0x41), None);
    }

    #[test]
    fn listener_starts_and_stops_with_its_control() {
        let (mut events, control) = start(true, false).expect("the listener starts");
        control.set_app_active(false);
        control.stop();
        while events.blocking_recv().is_some() {}
    }
}
