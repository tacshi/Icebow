//! macOS `IOHIDManager` backend for native HID TV remotes (Xiaomi `0x2717:0x32B8` and compatible
//! Bluetooth/USB TV remotes).
//!
//! Opens matched remote devices with `kIOHIDOptionsTypeSeizeDevice` while Alton is active and
//! exclusive capture is enabled—preventing Xiaomi's `🎙` button (`F5`) from leaking stuck keys
//! into macOS—and releases the seize cleanly when Alton minimizes or resigns focus.

use std::{
    ffi::{CStr, c_char, c_void},
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::{
    RemoteControl, RemoteEvent, RemoteInfo, RemoteTracker, atvv_macos::AtvvClient, is_supported_remote_device,
    map_hid_usage, remote_has_ble_mic,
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
    fn CFRunLoopTimerCreate(
        allocator: *const c_void,
        fire_date: f64,
        interval: f64,
        flags: usize,
        order: isize,
        callout: unsafe extern "C" fn(*mut c_void, *mut c_void),
        context: *mut CFRunLoopTimerContext,
    ) -> *mut c_void;
    fn CFRunLoopAddTimer(rl: *mut c_void, timer: *mut c_void, mode: *const c_void);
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

#[repr(C)]
struct CFRunLoopTimerContext {
    version: isize,
    info: *mut c_void,
    retain: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
    release: Option<unsafe extern "C" fn(*const c_void)>,
    copy_description: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
}

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT32_TYPE: isize = 3;
const K_IO_HID_OPTIONS_NONE: u32 = 0;
const K_IO_HID_OPTIONS_SEIZE_DEVICE: u32 = 1;
const TICK_INTERVAL_SECS: f64 = 0.04;

struct OpenRemote {
    device: *mut c_void,
    info: RemoteInfo,
    seized: bool,
}

struct HidContext {
    tx: UnboundedSender<RemoteEvent>,
    control: Arc<RemoteControl>,
    reconfigure_dirty: Arc<AtomicBool>,
    run_loop: *mut c_void,
    tracker: RemoteTracker,
    devices: Vec<OpenRemote>,
    events_buf: Vec<RemoteEvent>,
}

impl HidContext {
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

    fn sync_seize_state(&mut self) {
        let want_seize = self.control.should_seize();
        let mut changed = false;
        for entry in &mut self.devices {
            if entry.seized == want_seize {
                continue;
            }
            changed = true;
            let opts = if want_seize { K_IO_HID_OPTIONS_SEIZE_DEVICE } else { K_IO_HID_OPTIONS_NONE };
            unsafe {
                IOHIDDeviceUnscheduleFromRunLoop(entry.device, self.run_loop, kCFRunLoopDefaultMode);
                let _ = IOHIDDeviceClose(entry.device, K_IO_HID_OPTIONS_NONE);
                let rc = IOHIDDeviceOpen(entry.device, opts);
                if rc != 0 && want_seize {
                    // Fallback to unseized open if macOS denies exclusive seize (e.g., missing permission).
                    let _ = IOHIDDeviceOpen(entry.device, K_IO_HID_OPTIONS_NONE);
                    entry.seized = false;
                } else {
                    entry.seized = want_seize && rc == 0;
                }
                IOHIDDeviceScheduleWithRunLoop(entry.device, self.run_loop, kCFRunLoopDefaultMode);
            }
        }
        if changed && !want_seize {
            self.control.stop_ble_mic();
        }
    }
}

pub(super) fn start(
    exclusive: bool,
    wake_on_power: bool,
) -> Option<(UnboundedReceiver<RemoteEvent>, Arc<RemoteControl>)> {
    let (tx, rx) = unbounded_channel();
    let reconfigure_dirty = Arc::new(AtomicBool::new(false));
    let dirty_for_cb = Arc::clone(&reconfigure_dirty);
    let atvv = AtvvClient::new();
    let control = Arc::new(RemoteControl {
        exclusive: AtomicBool::new(exclusive),
        app_active: AtomicBool::new(true),
        wake_on_power: AtomicBool::new(wake_on_power),
        paused: AtomicBool::new(false),
        notify_reconfigure: Box::new(move || {
            dirty_for_cb.store(true, Ordering::SeqCst);
        }),
        atvv,
    });
    let control_thread = Arc::clone(&control);
    let spawned = std::thread::Builder::new().name("alton-remote-hid".to_owned()).spawn(move || {
        run_hid_loop(tx, control_thread, reconfigure_dirty);
    });
    spawned.ok().map(|_| (rx, control))
}

fn run_hid_loop(tx: UnboundedSender<RemoteEvent>, control: Arc<RemoteControl>, reconfigure_dirty: Arc<AtomicBool>) {
    unsafe {
        let manager = IOHIDManagerCreate(ptr::null(), K_IO_HID_OPTIONS_NONE);
        if manager.is_null() {
            return;
        }
        let run_loop = CFRunLoopGetCurrent();
        let ctx = Box::into_raw(Box::new(HidContext {
            tx,
            control,
            reconfigure_dirty,
            run_loop,
            tracker: RemoteTracker::default(),
            devices: Vec::new(),
            events_buf: Vec::with_capacity(8),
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

        let mut timer_ctx =
            CFRunLoopTimerContext { version: 0, info: ctx.cast(), retain: None, release: None, copy_description: None };
        let timer = CFRunLoopTimerCreate(
            ptr::null(),
            CFAbsoluteTimeGetCurrent() + TICK_INTERVAL_SECS,
            TICK_INTERVAL_SECS,
            0,
            0,
            on_timer_tick,
            &mut timer_ctx,
        );
        if !timer.is_null() {
            CFRunLoopAddTimer(run_loop, timer, kCFRunLoopDefaultMode);
        }

        CFRunLoopRun();

        // Clean shutdown: release any seized remote devices before closing manager.
        let mut ctx_box = Box::from_raw(ctx);
        for entry in ctx_box.devices.drain(..) {
            IOHIDDeviceUnscheduleFromRunLoop(entry.device, run_loop, kCFRunLoopDefaultMode);
            let _ = IOHIDDeviceClose(entry.device, K_IO_HID_OPTIONS_NONE);
            CFRelease(entry.device);
        }
        if !timer.is_null() {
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
    if ctx.devices.iter().any(|d| d.device == device) {
        return;
    }

    let vid = unsafe { device_int_prop(device, c"VendorID") }.unwrap_or(0) as u16;
    let pid = unsafe { device_int_prop(device, c"ProductID") }.unwrap_or(0) as u16;
    let name = unsafe { device_string_prop(device, c"Product") }.unwrap_or_else(|| "TV Remote".to_owned());
    let built_in = unsafe { device_bool_prop(device, c"Built-In") }.unwrap_or(false);

    if !is_supported_remote_device(vid, pid, &name, built_in) {
        return;
    }

    let want_seize = ctx.control.should_seize();
    let opts = if want_seize { K_IO_HID_OPTIONS_SEIZE_DEVICE } else { K_IO_HID_OPTIONS_NONE };
    let seized = unsafe {
        CFRetain(device);
        let rc = IOHIDDeviceOpen(device, opts);
        let actual_seized = if rc != 0 && want_seize {
            let fallback = IOHIDDeviceOpen(device, K_IO_HID_OPTIONS_NONE);
            if fallback != 0 {
                CFRelease(device);
                return;
            }
            false
        } else if rc != 0 {
            CFRelease(device);
            return;
        } else {
            want_seize
        };
        IOHIDDeviceRegisterInputValueCallback(device, on_input_value, context);
        IOHIDDeviceScheduleWithRunLoop(device, ctx.run_loop, kCFRunLoopDefaultMode);
        actual_seized
    };

    let info = RemoteInfo { has_mic: remote_has_ble_mic(vid, pid, &name), name, vendor_id: vid, product_id: pid };
    ctx.devices.push(OpenRemote { device, info: info.clone(), seized });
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
    let Some(button) = map_hid_usage(usage_page, usage) else {
        return;
    };
    let app_active = ctx.control.app_active();
    let wake_on_power = ctx.control.wake_on_power();
    ctx.tracker.on_button_change(button, pressed, Instant::now(), app_active, wake_on_power, &mut ctx.events_buf);
    ctx.flush_events();
}

unsafe extern "C" fn on_timer_tick(_timer: *mut c_void, info: *mut c_void) {
    if info.is_null() {
        return;
    }
    let ctx = unsafe { &mut *info.cast::<HidContext>() };
    if ctx.tx.is_closed() {
        unsafe { CFRunLoopStop(ctx.run_loop) };
        return;
    }
    if ctx.reconfigure_dirty.swap(false, Ordering::SeqCst) {
        let paused = ctx.control.paused();
        ctx.tracker.set_paused(paused, &mut ctx.events_buf);
        ctx.sync_seize_state();
    }
    let app_active = ctx.control.app_active();
    ctx.tracker.tick(Instant::now(), app_active, &mut ctx.events_buf);
    ctx.flush_events();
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
