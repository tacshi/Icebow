//! macOS `IOHIDManager` + `CGEventTap` backend for native HID TV remotes (Xiaomi `0x2717:0x32B8`
//! and compatible Bluetooth/USB TV remotes).
//!
//! Opens matched remote devices independently (`kIOHIDManagerOptionIndependentDevices`) with
//! `kIOHIDOptionsTypeSeizeDevice` while Icebow is active and exclusive capture is enabled. On
//! modern macOS, Bluetooth Low Energy HOGP remotes exposed as privileged `IOHIDUserDevice`s return
//! `kIOReturnNotPrivileged` (`0xe00002c1`) for kernel-level seize by non-root apps; in that case
//! Icebow opens the remote unseized and runs a `kCGSessionEventTap` on the same run loop that
//! swallows every downstream `KeyDown`/`KeyUp` (`F5` mic, Enter, Escape, arrows, Home) and
//! `NX_SYSDEFINED` system action (Volume Up/Down, Mute, Power, media keys) correlated to the
//! remote, while leaving the user's Mac keyboard untouched. Both kernel seize and the event tap
//! release cleanly whenever Icebow minimizes, resigns focus, pauses, or disables the plugin.

use std::{
    ffi::{CStr, c_char, c_void},
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::{
    EventSuppressor, RemoteControl, RemoteEvent, RemoteInfo, RemoteTracker, SuppressedEvent, atvv_macos::AtvvClient,
    is_supported_remote_device, map_hid_usage, remote_has_ble_mic, resolve_remote_name,
};

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOHIDManagerCreate(allocator: *const c_void, options: u32) -> *mut c_void;
    fn IOHIDManagerSetDeviceMatching(manager: *mut c_void, matching: *const c_void);
    fn IOHIDManagerRegisterDeviceMatchingCallback(
        manager: *mut c_void,
        callback: unsafe extern "C" fn(*mut c_void, i32, *mut c_void, *mut c_void),
        context: *mut c_void,
    );
    fn IOHIDManagerRegisterDeviceRemovalCallback(
        manager: *mut c_void,
        callback: unsafe extern "C" fn(*mut c_void, i32, *mut c_void, *mut c_void),
        context: *mut c_void,
    );
    fn IOHIDManagerScheduleWithRunLoop(manager: *mut c_void, run_loop: *mut c_void, mode: *const c_void);
    fn IOHIDManagerOpen(manager: *mut c_void, options: u32) -> i32;
    fn IOHIDManagerClose(manager: *mut c_void, options: u32) -> i32;

    fn IOHIDDeviceOpen(device: *mut c_void, options: u32) -> i32;
    fn IOHIDDeviceClose(device: *mut c_void, options: u32) -> i32;
    fn IOHIDDeviceGetProperty(device: *mut c_void, key: *const c_void) -> *const c_void;
    fn IOHIDDeviceRegisterInputValueCallback(
        device: *mut c_void,
        callback: unsafe extern "C" fn(*mut c_void, i32, *mut c_void, *mut c_void),
        context: *mut c_void,
    );
    fn IOHIDDeviceScheduleWithRunLoop(device: *mut c_void, run_loop: *mut c_void, mode: *const c_void);
    fn IOHIDDeviceUnscheduleFromRunLoop(device: *mut c_void, run_loop: *mut c_void, mode: *const c_void);

    fn IOHIDValueGetElement(value: *mut c_void) -> *mut c_void;
    fn IOHIDValueGetIntegerValue(value: *mut c_void) -> isize;
    fn IOHIDElementGetUsagePage(element: *mut c_void) -> u32;
    fn IOHIDElementGetUsage(element: *mut c_void) -> u32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: *const c_void;
    fn CFRunLoopGetCurrent() -> *mut c_void;
    fn CFRunLoopRun();
    fn CFRunLoopStop(rl: *mut c_void);
    fn CFRunLoopWakeUp(rl: *mut c_void);
    fn CFRunLoopSourceCreate(
        allocator: *const c_void,
        order: isize,
        context: *mut CFRunLoopSourceContext,
    ) -> *mut c_void;
    fn CFRunLoopSourceSignal(source: *mut c_void);
    fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopRemoveSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFMachPortCreateRunLoopSource(allocator: *const c_void, port: *mut c_void, order: isize) -> *mut c_void;
    fn CFMachPortInvalidate(port: *mut c_void);
    fn CFRunLoopTimerCreate(
        allocator: *const c_void,
        fire_date: f64,
        interval: f64,
        flags: usize,
        order: isize,
        callout: unsafe extern "C" fn(*mut c_void, *mut c_void),
        context: *mut CFRunLoopTimerContext,
    ) -> *mut c_void;
    fn CFRunLoopTimerSetNextFireDate(timer: *mut c_void, fire_date: f64);
    fn CFRunLoopTimerSetTolerance(timer: *mut c_void, tolerance: f64);
    fn CFRunLoopAddTimer(rl: *mut c_void, timer: *mut c_void, mode: *const c_void);
    fn CFRunLoopRemoveTimer(rl: *mut c_void, timer: *mut c_void, mode: *const c_void);
    fn CFAbsoluteTimeGetCurrent() -> f64;
    fn CFStringCreateWithCString(alloc: *const c_void, c_str: *const c_char, encoding: u32) -> *const c_void;
    fn CFStringGetCString(the_string: *const c_void, buf: *mut c_char, buf_size: isize, encoding: u32) -> bool;
    fn CFNumberGetValue(number: *const c_void, the_type: isize, value_ptr: *mut c_void) -> bool;
    fn CFBooleanGetValue(boolean: *const c_void) -> bool;
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFRetain(cf: *const c_void) -> *const c_void;
    fn CFRelease(cf: *const c_void);
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: unsafe extern "C" fn(*mut c_void, u32, *mut c_void, *mut c_void) -> *mut c_void,
        user_info: *mut c_void,
    ) -> *mut c_void;
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
    fn CGEventGetIntegerValueField(event: *mut c_void, field: u32) -> i64;
}

#[repr(C)]
struct CFRunLoopTimerContext {
    version: isize,
    info: *mut c_void,
    retain: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
    release: Option<unsafe extern "C" fn(*const c_void)>,
    copy_description: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
}

#[repr(C)]
struct CFRunLoopSourceContext {
    version: isize,
    info: *mut c_void,
    retain: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
    release: Option<unsafe extern "C" fn(*const c_void)>,
    copy_description: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
    equal: Option<unsafe extern "C" fn(*const c_void, *const c_void) -> u8>,
    hash: Option<unsafe extern "C" fn(*const c_void) -> usize>,
    schedule: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void)>,
    cancel: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void)>,
    perform: Option<unsafe extern "C" fn(*mut c_void)>,
}

/// Sentinel fire date (~300 years in the future) used to disarm the on-demand gesture timer so
/// the HID run loop sleeps with 0 Hz wakeups whenever no button is held or pending.
const DISTANT_FUTURE: f64 = 1.0e10;

/// Thread-safe handle for signaling the HID thread's `CFRunLoopSource` from `RemoteControl`.
struct WakeHandle {
    run_loop: *mut c_void,
    source: *mut c_void,
}

unsafe impl Send for WakeHandle {}

impl WakeHandle {
    fn wake(&self) {
        unsafe {
            CFRunLoopSourceSignal(self.source);
            CFRunLoopWakeUp(self.run_loop);
        }
    }
}

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT32_TYPE: isize = 3;
const K_IO_HID_OPTIONS_NONE: u32 = 0;
const K_IO_HID_OPTIONS_SEIZE_DEVICE: u32 = 1;
const K_IO_HID_MANAGER_OPTION_INDEPENDENT_DEVICES: u32 = 0x8;
const K_IO_RETURN_NOT_PRIVILEGED: i32 = 0xE000_02C1_u32 as i32;

const K_CG_SESSION_EVENT_TAP: u32 = 1;
const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
const K_CG_EVENT_TAP_OPTION_DEFAULT: u32 = 0;
const K_CG_EVENT_KEY_DOWN: u32 = 10;
const K_CG_EVENT_KEY_UP: u32 = 11;
const K_CG_EVENT_SYS_DEFINED: u32 = 14;
const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;
const K_CG_KEYBOARD_EVENT_KEYCODE: u32 = 9;
/// `NX_SYSDEFINED` payload fields. `CGEventTypes.h` doesn't name them; the unit test below checks
/// them against `NSEvent`'s `subtype` and `data1`.
const K_CG_SYS_DEFINED_EVENT_SUBTYPE: u32 = 99;
const K_CG_SYS_DEFINED_EVENT_DATA1: u32 = 149;

const NX_SUBTYPE_POWER_KEY: i16 = 1;
const NX_SUBTYPE_AUX_CONTROL_BUTTONS: i16 = 8;
const NX_SUBTYPE_SLEEP_EVENT: i16 = 11;

struct OpenRemote {
    device: *mut c_void,
    info: RemoteInfo,
    seized: bool,
    seize_denied: bool,
}

struct HidContext {
    tx: UnboundedSender<RemoteEvent>,
    control: Arc<RemoteControl>,
    reconfigure_dirty: Arc<AtomicBool>,
    run_loop: *mut c_void,
    timer: *mut c_void,
    tracker: RemoteTracker,
    devices: Vec<OpenRemote>,
    events_buf: Vec<RemoteEvent>,
    event_tap: *mut c_void,
    event_tap_source: *mut c_void,
    event_tap_enabled: bool,
}

impl HidContext {
    fn needs_event_tap(&self) -> bool {
        self.control.should_seize() && self.devices.iter().any(|d| !d.seized)
    }

    fn flush_events(&mut self) {
        for ev in self.events_buf.drain(..) {
            if matches!(ev, RemoteEvent::PausedChanged(true)) {
                self.control.set_paused(true);
            } else if matches!(ev, RemoteEvent::PausedChanged(false)) {
                self.control.set_paused(false);
            }
            if self.tx.send(ev).is_err() {
                unsafe { CFRunLoopStop(self.run_loop) };
                break;
            }
        }
    }

    fn sync_event_tap(&mut self, context: *mut c_void) {
        let want = self.needs_event_tap();
        if want {
            if self.event_tap.is_null() {
                let mask: u64 =
                    (1_u64 << K_CG_EVENT_KEY_DOWN) | (1_u64 << K_CG_EVENT_KEY_UP) | (1_u64 << K_CG_EVENT_SYS_DEFINED);
                unsafe {
                    let tap = CGEventTapCreate(
                        K_CG_SESSION_EVENT_TAP,
                        K_CG_HEAD_INSERT_EVENT_TAP,
                        K_CG_EVENT_TAP_OPTION_DEFAULT,
                        mask,
                        on_cgevent_tap,
                        context,
                    );
                    if !tap.is_null() {
                        let source = CFMachPortCreateRunLoopSource(ptr::null(), tap, 1);
                        if !source.is_null() {
                            CFRunLoopAddSource(self.run_loop, source, kCFRunLoopDefaultMode);
                            CGEventTapEnable(tap, true);
                            self.event_tap = tap;
                            self.event_tap_source = source;
                            self.event_tap_enabled = true;
                        } else {
                            CFMachPortInvalidate(tap);
                            CFRelease(tap);
                        }
                    }
                }
            } else if !self.event_tap_enabled {
                unsafe { CGEventTapEnable(self.event_tap, true) };
                self.event_tap_enabled = true;
            }
        } else {
            self.control.clear_suppressor();
            if !self.event_tap.is_null() && self.event_tap_enabled {
                unsafe { CGEventTapEnable(self.event_tap, false) };
                self.event_tap_enabled = false;
            }
        }
    }

    fn sync_seize_state(&mut self, context: *mut c_void) {
        let want_seize = self.control.should_seize();
        let mut changed = false;
        for entry in &mut self.devices {
            if entry.seized == want_seize || (want_seize && entry.seize_denied) {
                continue;
            }
            changed = true;
            let opts = if want_seize { K_IO_HID_OPTIONS_SEIZE_DEVICE } else { K_IO_HID_OPTIONS_NONE };
            unsafe {
                IOHIDDeviceUnscheduleFromRunLoop(entry.device, self.run_loop, kCFRunLoopDefaultMode);
                let _ = IOHIDDeviceClose(entry.device, K_IO_HID_OPTIONS_NONE);
                let rc = IOHIDDeviceOpen(entry.device, opts);
                if rc != 0 && want_seize {
                    let _ = IOHIDDeviceOpen(entry.device, K_IO_HID_OPTIONS_NONE);
                    entry.seized = false;
                    entry.seize_denied = rc == K_IO_RETURN_NOT_PRIVILEGED;
                } else {
                    entry.seized = want_seize && rc == 0;
                    if entry.seized {
                        entry.seize_denied = false;
                    }
                }
                IOHIDDeviceRegisterInputValueCallback(entry.device, on_input_value, context);
                IOHIDDeviceScheduleWithRunLoop(entry.device, self.run_loop, kCFRunLoopDefaultMode);
            }
        }
        if !want_seize {
            self.control.stop_ble_mic();
            if changed {
                self.control.clear_suppressor();
            }
        }
        self.sync_event_tap(context);
    }

    /// Arms the one-shot gesture timer for the exact next tracker deadline, or disarms it to
    /// [`DISTANT_FUTURE`] when idle so the run loop wakes 0 times/sec between button presses.
    fn arm_next_timer(&self, now: Instant) {
        if self.timer.is_null() {
            return;
        }
        let fire_date = match self.tracker.next_deadline() {
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(now).as_secs_f64();
                unsafe { CFAbsoluteTimeGetCurrent() + wait.max(0.005) }
            }
            None => DISTANT_FUTURE,
        };
        unsafe {
            CFRunLoopTimerSetNextFireDate(self.timer, fire_date);
        }
    }
}

pub(crate) fn start(
    exclusive: bool,
    wake_on_power: bool,
) -> Option<(UnboundedReceiver<RemoteEvent>, Arc<RemoteControl>)> {
    let (tx, rx) = unbounded_channel();
    let reconfigure_dirty = Arc::new(AtomicBool::new(false));
    let dirty_for_cb = Arc::clone(&reconfigure_dirty);
    let wake_slot: Arc<Mutex<Option<WakeHandle>>> = Arc::new(Mutex::new(None));
    let wake_for_cb = Arc::clone(&wake_slot);
    let atvv = AtvvClient::new();
    let control = Arc::new(RemoteControl {
        exclusive: AtomicBool::new(exclusive),
        app_active: AtomicBool::new(true),
        wake_on_power: AtomicBool::new(wake_on_power),
        paused: AtomicBool::new(false),
        stopped: AtomicBool::new(false),
        suppressor: Mutex::new(EventSuppressor::default()),
        notify_reconfigure: Box::new(move || {
            dirty_for_cb.store(true, Ordering::SeqCst);
            if let Ok(guard) = wake_for_cb.lock()
                && let Some(handle) = guard.as_ref()
            {
                handle.wake();
            }
        }),
        atvv,
    });
    let control_thread = Arc::clone(&control);
    let spawned = std::thread::Builder::new().name("icebow-remote-hid".to_owned()).spawn(move || {
        run_hid_loop(tx, control_thread, reconfigure_dirty, wake_slot);
    });
    spawned.ok().map(|_| (rx, control))
}

fn run_hid_loop(
    tx: UnboundedSender<RemoteEvent>,
    control: Arc<RemoteControl>,
    reconfigure_dirty: Arc<AtomicBool>,
    wake_slot: Arc<Mutex<Option<WakeHandle>>>,
) {
    unsafe {
        let manager = IOHIDManagerCreate(ptr::null(), K_IO_HID_MANAGER_OPTION_INDEPENDENT_DEVICES);
        if manager.is_null() {
            return;
        }
        let run_loop = CFRunLoopGetCurrent();
        let ctx = Box::into_raw(Box::new(HidContext {
            tx,
            control,
            reconfigure_dirty,
            run_loop,
            timer: ptr::null_mut(),
            tracker: RemoteTracker::default(),
            devices: Vec::new(),
            events_buf: Vec::with_capacity(8),
            event_tap: ptr::null_mut(),
            event_tap_source: ptr::null_mut(),
            event_tap_enabled: false,
        }));

        IOHIDManagerSetDeviceMatching(manager, ptr::null());
        IOHIDManagerRegisterDeviceMatchingCallback(manager, on_device_matched, ctx.cast());
        IOHIDManagerRegisterDeviceRemovalCallback(manager, on_device_removed, ctx.cast());
        IOHIDManagerScheduleWithRunLoop(manager, run_loop, kCFRunLoopDefaultMode);
        if IOHIDManagerOpen(manager, K_IO_HID_OPTIONS_NONE) != 0 {
            CFRelease(manager);
            drop(Box::from_raw(ctx));
            return;
        }

        // One-shot on-demand timer (interval = DISTANT_FUTURE, initially disarmed) armed only
        // while a remote button is held or a double-tap window is pending.
        let mut timer_ctx =
            CFRunLoopTimerContext { version: 0, info: ctx.cast(), retain: None, release: None, copy_description: None };
        let timer =
            CFRunLoopTimerCreate(ptr::null(), DISTANT_FUTURE, DISTANT_FUTURE, 0, 0, on_timer_tick, &mut timer_ctx);
        if !timer.is_null() {
            CFRunLoopTimerSetTolerance(timer, 0.005);
            (*ctx).timer = timer;
            CFRunLoopAddTimer(run_loop, timer, kCFRunLoopDefaultMode);
        }

        // Event-driven run-loop source woken immediately by `RemoteControl` state changes.
        let mut source_ctx = CFRunLoopSourceContext {
            version: 0,
            info: ctx.cast(),
            retain: None,
            release: None,
            copy_description: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: Some(on_reconfigure_signal),
        };
        let wake_source = CFRunLoopSourceCreate(ptr::null(), 0, &mut source_ctx);
        if !wake_source.is_null() {
            CFRunLoopAddSource(run_loop, wake_source, kCFRunLoopDefaultMode);
            if let Ok(mut slot) = wake_slot.lock() {
                *slot = Some(WakeHandle { run_loop, source: wake_source });
            }
            // Handle any reconfigure/stop that raced before the source was published.
            if (*ctx).reconfigure_dirty.load(Ordering::SeqCst) || (*ctx).control.is_stopped() {
                CFRunLoopSourceSignal(wake_source);
            }
        }

        CFRunLoopRun();

        // Clear wake handle before releasing `wake_source` so no caller signals a freed source.
        if let Ok(mut slot) = wake_slot.lock() {
            *slot = None;
        }
        if !wake_source.is_null() {
            CFRunLoopRemoveSource(run_loop, wake_source, kCFRunLoopDefaultMode);
            CFRelease(wake_source);
        }

        // Clean shutdown: disable event tap and release any seized remote devices before closing.
        let mut ctx_box = Box::from_raw(ctx);
        ctx_box.control.stop_ble_mic();
        ctx_box.control.clear_suppressor();
        if !ctx_box.event_tap.is_null() {
            CGEventTapEnable(ctx_box.event_tap, false);
            if !ctx_box.event_tap_source.is_null() {
                CFRunLoopRemoveSource(run_loop, ctx_box.event_tap_source, kCFRunLoopDefaultMode);
                CFRelease(ctx_box.event_tap_source);
            }
            CFMachPortInvalidate(ctx_box.event_tap);
            CFRelease(ctx_box.event_tap);
        }
        for entry in ctx_box.devices.drain(..) {
            IOHIDDeviceUnscheduleFromRunLoop(entry.device, run_loop, kCFRunLoopDefaultMode);
            let _ = IOHIDDeviceClose(entry.device, K_IO_HID_OPTIONS_NONE);
            CFRelease(entry.device);
        }
        if !timer.is_null() {
            CFRunLoopRemoveTimer(run_loop, timer, kCFRunLoopDefaultMode);
            CFRelease(timer);
        }
        let _ = IOHIDManagerClose(manager, K_IO_HID_OPTIONS_NONE);
        CFRelease(manager);
    }
}

unsafe extern "C" fn on_device_matched(context: *mut c_void, _result: i32, _sender: *mut c_void, device: *mut c_void) {
    if context.is_null() || device.is_null() {
        return;
    }
    let ctx = unsafe { &mut *context.cast::<HidContext>() };
    if ctx.control.is_stopped() {
        unsafe { CFRunLoopStop(ctx.run_loop) };
        return;
    }
    if ctx.devices.iter().any(|d| d.device == device) {
        return;
    }

    let vid = unsafe { device_int_prop(device, c"VendorID") }.unwrap_or(0) as u16;
    let pid = unsafe { device_int_prop(device, c"ProductID") }.unwrap_or(0) as u16;
    let product = unsafe { device_string_prop(device, c"Product") };
    let model_number = unsafe { device_string_prop(device, c"ModelNumber") };
    let name = resolve_remote_name(vid, pid, product, model_number);
    let built_in = unsafe { device_bool_prop(device, c"Built-In") }.unwrap_or(false);

    if !is_supported_remote_device(vid, pid, &name, built_in) {
        return;
    }

    let want_seize = ctx.control.should_seize();
    let opts = if want_seize { K_IO_HID_OPTIONS_SEIZE_DEVICE } else { K_IO_HID_OPTIONS_NONE };
    let (seized, seize_denied) = unsafe {
        CFRetain(device);
        let rc = IOHIDDeviceOpen(device, opts);
        let (actual_seized, denied) = if rc != 0 && want_seize {
            let fallback = IOHIDDeviceOpen(device, K_IO_HID_OPTIONS_NONE);
            if fallback != 0 {
                CFRelease(device);
                return;
            }
            (false, rc == K_IO_RETURN_NOT_PRIVILEGED)
        } else if rc != 0 {
            CFRelease(device);
            return;
        } else {
            (want_seize, false)
        };
        IOHIDDeviceRegisterInputValueCallback(device, on_input_value, context);
        IOHIDDeviceScheduleWithRunLoop(device, ctx.run_loop, kCFRunLoopDefaultMode);
        (actual_seized, denied)
    };

    let info = RemoteInfo { has_mic: remote_has_ble_mic(vid, pid, &name), name, vendor_id: vid, product_id: pid };
    ctx.devices.push(OpenRemote { device, info: info.clone(), seized, seize_denied });
    ctx.sync_event_tap(context);
    ctx.tracker.on_connected(info, &mut ctx.events_buf);
    ctx.flush_events();
}

unsafe extern "C" fn on_device_removed(context: *mut c_void, _result: i32, _sender: *mut c_void, device: *mut c_void) {
    if context.is_null() || device.is_null() {
        return;
    }
    let ctx = unsafe { &mut *context.cast::<HidContext>() };
    let Some(pos) = ctx.devices.iter().position(|d| d.device == device) else {
        return;
    };
    let removed = ctx.devices.remove(pos);
    unsafe {
        IOHIDDeviceUnscheduleFromRunLoop(removed.device, ctx.run_loop, kCFRunLoopDefaultMode);
        let _ = IOHIDDeviceClose(removed.device, K_IO_HID_OPTIONS_NONE);
        CFRelease(removed.device);
    }
    ctx.sync_event_tap(context);
    if let Some(next) = ctx.devices.first() {
        ctx.tracker.on_connected(next.info.clone(), &mut ctx.events_buf);
    } else {
        ctx.control.stop_ble_mic();
        ctx.tracker.on_disconnected(&mut ctx.events_buf);
    }
    ctx.flush_events();
}

unsafe extern "C" fn on_input_value(context: *mut c_void, _result: i32, _sender: *mut c_void, value: *mut c_void) {
    if context.is_null() || value.is_null() {
        return;
    }
    let ctx = unsafe { &mut *context.cast::<HidContext>() };
    if ctx.control.is_stopped() {
        unsafe { CFRunLoopStop(ctx.run_loop) };
        return;
    }
    let (usage_page, usage, pressed) = unsafe {
        let elem = IOHIDValueGetElement(value);
        if elem.is_null() {
            return;
        }
        let up = IOHIDElementGetUsagePage(elem);
        let u = IOHIDElementGetUsage(elem);
        let v = IOHIDValueGetIntegerValue(value);
        (up, u, v != 0)
    };
    let now = Instant::now();
    if ctx.control.should_seize() {
        ctx.control.record_hid_input(usage_page, usage, pressed, now);
    }
    let Some(button) = map_hid_usage(usage_page, usage) else {
        return;
    };
    let app_active = ctx.control.app_active();
    let wake_on_power = ctx.control.wake_on_power();
    ctx.tracker.on_button_change(button, pressed, now, app_active, wake_on_power, &mut ctx.events_buf);
    ctx.flush_events();
    ctx.arm_next_timer(now);
}

unsafe extern "C" fn on_cgevent_tap(
    _proxy: *mut c_void,
    event_type: u32,
    event: *mut c_void,
    user_info: *mut c_void,
) -> *mut c_void {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if user_info.is_null() {
            return event;
        }
        let ctx = unsafe { &mut *user_info.cast::<HidContext>() };
        if event_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT || event_type == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT {
            if !ctx.event_tap.is_null() && ctx.needs_event_tap() {
                unsafe { CGEventTapEnable(ctx.event_tap, true) };
                ctx.event_tap_enabled = true;
            }
            return event;
        }
        if event.is_null() || !ctx.needs_event_tap() {
            return event;
        }
        let now = Instant::now();
        let swallow = match event_type {
            K_CG_EVENT_KEY_DOWN | K_CG_EVENT_KEY_UP => {
                let keycode = unsafe { CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE) } as u16;
                ctx.control.should_suppress_event(SuppressedEvent::KeyCode(keycode), now)
            }
            K_CG_EVENT_SYS_DEFINED => match decode_sys_defined(event) {
                (NX_SUBTYPE_AUX_CONTROL_BUTTONS, data1) => {
                    let key_type = ((data1 as usize) >> 16) & 0xFFFF;
                    ctx.control.should_suppress_event(SuppressedEvent::AuxKey(key_type as u32), now)
                }
                (NX_SUBTYPE_POWER_KEY | NX_SUBTYPE_SLEEP_EVENT, _) => {
                    ctx.control.should_suppress_event(SuppressedEvent::PowerSleep, now)
                }
                _ => false,
            },
            _ => false,
        };
        if swallow { ptr::null_mut() } else { event }
    }))
    .unwrap_or_else(|_| {
        log::warn!("remote CGEventTap callback panicked for event_type={event_type}");
        event
    })
}

/// Reads an `NX_SYSDEFINED` event's `(subtype, data1)` straight from the `CGEvent`.
///
/// Don't go through `+[NSEvent eventWithCGEvent:]` here: for Caps Lock it calls Text Services, which
/// asserts it is on the main queue and kills the app when called from the HID thread.
fn decode_sys_defined(cg_event: *mut c_void) -> (i16, isize) {
    let field = |field| unsafe { CGEventGetIntegerValueField(cg_event, field) };
    (field(K_CG_SYS_DEFINED_EVENT_SUBTYPE) as i16, field(K_CG_SYS_DEFINED_EVENT_DATA1) as isize)
}

unsafe extern "C" fn on_reconfigure_signal(info: *mut c_void) {
    process_pending_work(info);
}

unsafe extern "C" fn on_timer_tick(_timer: *mut c_void, info: *mut c_void) {
    process_pending_work(info);
}

fn process_pending_work(info: *mut c_void) {
    if info.is_null() {
        return;
    }
    let ctx = unsafe { &mut *info.cast::<HidContext>() };
    if ctx.tx.is_closed() || ctx.control.is_stopped() {
        unsafe { CFRunLoopStop(ctx.run_loop) };
        return;
    }
    let now = Instant::now();
    if ctx.reconfigure_dirty.swap(false, Ordering::SeqCst) {
        let paused = ctx.control.paused();
        ctx.tracker.set_paused(paused, &mut ctx.events_buf);
        ctx.sync_seize_state(info);
    }
    let app_active = ctx.control.app_active();
    if !app_active {
        ctx.control.clear_suppressor();
    } else {
        ctx.control.prune_suppressor(now);
    }
    ctx.tracker.tick(now, app_active, &mut ctx.events_buf);
    ctx.flush_events();
    ctx.arm_next_timer(now);
}

unsafe fn cf_key(key: &CStr) -> *const c_void {
    unsafe { CFStringCreateWithCString(ptr::null(), key.as_ptr(), K_CF_STRING_ENCODING_UTF8) }
}

unsafe fn device_int_prop(device: *mut c_void, key: &CStr) -> Option<i32> {
    let k = unsafe { cf_key(key) };
    if k.is_null() {
        return None;
    }
    let prop = unsafe { IOHIDDeviceGetProperty(device, k) };
    unsafe { CFRelease(k) };
    if prop.is_null() || unsafe { CFGetTypeID(prop) != CFNumberGetTypeID() } {
        return None;
    }
    let mut out = 0_i32;
    let ok = unsafe { CFNumberGetValue(prop, K_CF_NUMBER_SINT32_TYPE, (&raw mut out).cast()) };
    ok.then_some(out)
}

unsafe fn device_bool_prop(device: *mut c_void, key: &CStr) -> Option<bool> {
    let k = unsafe { cf_key(key) };
    if k.is_null() {
        return None;
    }
    let prop = unsafe { IOHIDDeviceGetProperty(device, k) };
    unsafe { CFRelease(k) };
    if prop.is_null() {
        return None;
    }
    let tid = unsafe { CFGetTypeID(prop) };
    if tid == unsafe { CFBooleanGetTypeID() } {
        return Some(unsafe { CFBooleanGetValue(prop) });
    }
    if tid == unsafe { CFNumberGetTypeID() } {
        let mut out = 0_i32;
        if unsafe { CFNumberGetValue(prop, K_CF_NUMBER_SINT32_TYPE, (&raw mut out).cast()) } {
            return Some(out != 0);
        }
    }
    None
}

unsafe fn device_string_prop(device: *mut c_void, key: &CStr) -> Option<String> {
    let k = unsafe { cf_key(key) };
    if k.is_null() {
        return None;
    }
    let prop = unsafe { IOHIDDeviceGetProperty(device, k) };
    unsafe { CFRelease(k) };
    if prop.is_null() || unsafe { CFGetTypeID(prop) != CFStringGetTypeID() } {
        return None;
    }
    let mut buf = [0_u8; 256];
    let ok =
        unsafe { CFStringGetCString(prop, buf.as_mut_ptr().cast(), buf.len() as isize, K_CF_STRING_ENCODING_UTF8) };
    if !ok {
        return None;
    }
    let text = unsafe { CStr::from_ptr(buf.as_ptr().cast()) }.to_string_lossy().trim().to_owned();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use objc2::{msg_send, rc::autoreleasepool};

    use super::*;

    #[repr(C)]
    struct OpaqueCGEvent {
        _priv: [u8; 0],
    }

    unsafe impl objc2::encode::RefEncode for OpaqueCGEvent {
        const ENCODING_REF: objc2::encode::Encoding =
            objc2::encode::Encoding::Pointer(&objc2::encode::Encoding::Struct("__CGEvent", &[]));
    }

    #[test]
    fn decode_sys_defined_matches_nsevent_payload_off_main_thread() {
        let handle = std::thread::spawn(|| {
            autoreleasepool(|_| {
                use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
                use objc2_core_foundation::CGPoint;

                for (subtype, key_type, flags) in [
                    (NX_SUBTYPE_AUX_CONTROL_BUTTONS, 0_isize, 0x0A_isize),
                    (NX_SUBTYPE_AUX_CONTROL_BUTTONS, 0_isize, 0x0B_isize),
                    (NX_SUBTYPE_AUX_CONTROL_BUTTONS, 1_isize, 0x0A_isize),
                    (NX_SUBTYPE_AUX_CONTROL_BUTTONS, 1_isize, 0x0B_isize),
                    // Caps Lock (`NX_KEYTYPE_CAPS_LOCK`)
                    (NX_SUBTYPE_AUX_CONTROL_BUTTONS, 4_isize, 0x0A_isize),
                    (NX_SUBTYPE_AUX_CONTROL_BUTTONS, 4_isize, 0x0B_isize),
                    (NX_SUBTYPE_POWER_KEY, 0_isize, 0_isize),
                    (NX_SUBTYPE_SLEEP_EVENT, 0_isize, 0_isize),
                ] {
                    let data1 = (key_type << 16) | (flags << 8);
                    let ev = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                        NSEventType::SystemDefined,
                        CGPoint::new(0.0, 0.0),
                        NSEventModifierFlags::empty(),
                        0.0,
                        0,
                        None,
                        subtype,
                        data1,
                        -1,
                    )
                    .expect("synthetic NX_SYSDEFINED NSEvent");
                    let cg: *const OpaqueCGEvent = unsafe { msg_send![&*ev, CGEvent] };
                    assert!(!cg.is_null(), "NSEvent should yield a CGEvent");
                    let decoded = decode_sys_defined(cg.cast_mut().cast());
                    assert_eq!(decoded, (subtype, data1));
                }
            });
        });
        handle.join().expect("decode_sys_defined panicked on background thread");
    }
}
