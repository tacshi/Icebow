//! macOS native game controller haptics (`GameController.framework` + `CoreHaptics.framework`)
//! and raw `IOKit.hid` DualSense rumble + adaptive triggers.
//!
//! Lazily initialized on first call so unused installs spawn zero threads and open zero devices.
//! Once activated:
//! - Maintains one cached `CHHapticEngine` + active `CHHapticPatternPlayer` per `GCController` so
//!   plays never stutter or stack engines.
//! - Runs a lightweight `IOHIDManager` `CFRunLoop` thread for DualSense hot-plug tracking (retrying
//!   if initial open fails).
//! - Selects a single adaptive trigger backend per DualSense (raw HID preferred over
//!   `GCDualSenseGamepad`, matching BridgeSense) so custom 10-zone/raw effects are never clobbered.

use std::{
    collections::{HashMap, HashSet},
    ffi::{CStr, c_char, c_int, c_void},
    ptr,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

use icebow_proto::{
    HapticControllerInfo, HapticPlayRequest, HapticStatus, HapticTriggerMode, HapticTriggerRequest, HapticTriggerSide,
};
use objc2::{
    msg_send,
    rc::{Allocated, Retained, autoreleasepool},
    runtime::{AnyClass, AnyObject, Bool, Sel},
};

use crate::{
    HapticEventSpec,
    dualsense::{
        DUALSENSE_PRODUCT_IDS, DrivingTriggerProfile, OUTPUT_REPORT_ID_BLUETOOTH, OUTPUT_REPORT_ID_USB,
        OutputReportSpec, SONY_VENDOR_ID, build_output_report, encode_trigger_request, trigger_off_bytes,
    },
    resolve_controller_family, resolve_haptic_events, resolve_rumble_timeline,
};

const RTLD_LAZY: c_int = 1;
const K_IORETURN_SUCCESS: i32 = 0;
const K_IOHID_REPORT_TYPE_OUTPUT: u32 = 1;
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT32_TYPE: isize = 3;

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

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
    fn IOHIDManagerUnscheduleFromRunLoop(manager: *mut c_void, run_loop: *mut c_void, mode: *const c_void);
    fn IOHIDManagerOpen(manager: *mut c_void, options: u32) -> i32;
    fn IOHIDManagerCopyDevices(manager: *mut c_void) -> *const c_void;
    fn IOHIDDeviceGetProperty(device: *mut c_void, key: *const c_void) -> *const c_void;
    fn IOHIDDeviceSetReport(
        device: *mut c_void,
        report_type: u32,
        report_id: isize,
        report: *const u8,
        report_length: isize,
    ) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: *const c_void;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFRunLoopGetCurrent() -> *mut c_void;
    fn CFRunLoopRun();
    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> *const c_void;
    fn CFNumberCreate(allocator: *const c_void, the_type: isize, value_ptr: *const c_void) -> *const c_void;
    fn CFNumberGetValue(number: *const c_void, the_type: isize, value_ptr: *mut c_void) -> bool;
    fn CFStringCreateWithCString(alloc: *const c_void, c_str: *const c_char, encoding: u32) -> *const c_void;
    fn CFStringGetCString(the_string: *const c_void, buf: *mut c_char, buf_size: isize, encoding: u32) -> bool;
    fn CFSetGetCount(the_set: *const c_void) -> isize;
    fn CFSetGetValues(the_set: *const c_void, values: *mut *const c_void);
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFRetain(cf: *const c_void) -> *const c_void;
    fn CFRelease(cf: *const c_void);
}

struct Frameworks {
    gc: *mut c_void,
    ch: *mut c_void,
}

unsafe impl Send for Frameworks {}
unsafe impl Sync for Frameworks {}

fn frameworks() -> &'static Frameworks {
    static FW: OnceLock<Frameworks> = OnceLock::new();
    FW.get_or_init(|| unsafe {
        let gc = dlopen(c"/System/Library/Frameworks/GameController.framework/GameController".as_ptr(), RTLD_LAZY);
        let ch = dlopen(c"/System/Library/Frameworks/CoreHaptics.framework/CoreHaptics".as_ptr(), RTLD_LAZY);
        if !gc.is_null() {
            autoreleasepool(|_| {
                if let Some(cls) = AnyClass::get(c"GCController") {
                    let sel = Sel::register(c"setShouldMonitorBackgroundEvents:");
                    let responds: Bool = msg_send![cls, respondsToSelector: sel];
                    if responds.as_bool() {
                        let _: () = msg_send![cls, setShouldMonitorBackgroundEvents: Bool::YES];
                    }
                }
            });
        }
        Frameworks { gc, ch }
    })
}

/// Retained `IOHIDDeviceRef` tracked by the live `IOHIDManager` hot-plug run loop.
struct HidDualSense {
    device: *mut c_void,
    is_bluetooth: bool,
    name: String,
}

unsafe impl Send for HidDualSense {}

impl Drop for HidDualSense {
    fn drop(&mut self) {
        if !self.device.is_null() {
            unsafe { CFRelease(self.device) };
        }
    }
}

struct HidRegistry {
    running: AtomicBool,
    start_lock: Mutex<()>,
    devices: Mutex<Vec<HidDualSense>>,
    sequence: AtomicU8,
}

impl HidRegistry {
    fn new() -> Self {
        Self {
            running: AtomicBool::new(false),
            start_lock: Mutex::new(()),
            devices: Mutex::new(Vec::new()),
            sequence: AtomicU8::new(0),
        }
    }

    /// Lazily starts the DualSense `IOHIDManager` run-loop thread on first use, retrying cleanly
    /// if a previous open attempt failed.
    fn ensure_started(&'static self) -> bool {
        if self.running.load(Ordering::Acquire) {
            return true;
        }
        let _guard = self.start_lock.lock().unwrap_or_else(|p| p.into_inner());
        if self.running.load(Ordering::Acquire) {
            return true;
        }
        let (tx, rx) = mpsc::sync_channel::<bool>(1);
        let spawned = std::thread::Builder::new().name("icebow-dualsense-hid".into()).spawn(move || {
            self.run_hid_loop(tx);
        });
        if spawned.is_err() {
            return false;
        }
        rx.recv_timeout(Duration::from_millis(500)).unwrap_or(false)
    }

    fn run_hid_loop(&'static self, ready: mpsc::SyncSender<bool>) {
        unsafe {
            let manager = IOHIDManagerCreate(ptr::null(), 0);
            if manager.is_null() {
                let _ = ready.send(false);
                return;
            }
            let key = CFStringCreateWithCString(ptr::null(), c"VendorID".as_ptr(), K_CF_STRING_ENCODING_UTF8);
            let vendor: i32 = i32::from(SONY_VENDOR_ID);
            let val = CFNumberCreate(ptr::null(), K_CF_NUMBER_SINT32_TYPE, (&vendor as *const i32).cast());
            if !key.is_null() && !val.is_null() {
                let keys = [key];
                let vals = [val];
                let dict = CFDictionaryCreate(
                    ptr::null(),
                    keys.as_ptr(),
                    vals.as_ptr(),
                    1,
                    &kCFTypeDictionaryKeyCallBacks as *const c_void,
                    &kCFTypeDictionaryValueCallBacks as *const c_void,
                );
                if !dict.is_null() {
                    IOHIDManagerSetDeviceMatching(manager, dict);
                    CFRelease(dict);
                }
            }
            if !key.is_null() {
                CFRelease(key);
            }
            if !val.is_null() {
                CFRelease(val);
            }

            let ctx = (self as *const Self).cast_mut().cast::<c_void>();
            IOHIDManagerRegisterDeviceMatchingCallback(manager, hid_device_matched_cb, ctx);
            IOHIDManagerRegisterDeviceRemovalCallback(manager, hid_device_removed_cb, ctx);
            let rl = CFRunLoopGetCurrent();
            IOHIDManagerScheduleWithRunLoop(manager, rl, kCFRunLoopDefaultMode);

            let rc = IOHIDManagerOpen(manager, 0);
            if rc != K_IORETURN_SUCCESS {
                IOHIDManagerUnscheduleFromRunLoop(manager, rl, kCFRunLoopDefaultMode);
                CFRelease(manager);
                let _ = ready.send(false);
                return;
            }

            // Seed any DualSense controllers already attached before signaling readiness.
            let set = IOHIDManagerCopyDevices(manager);
            if !set.is_null() {
                let count = CFSetGetCount(set);
                if count > 0 {
                    let mut raw = vec![ptr::null::<c_void>(); count as usize];
                    CFSetGetValues(set, raw.as_mut_ptr());
                    for dev in raw {
                        self.register_device(dev as *mut c_void);
                    }
                }
                CFRelease(set);
            }

            self.running.store(true, Ordering::Release);
            let _ = ready.send(true);
            CFRunLoopRun();

            self.running.store(false, Ordering::Release);
            if let Ok(mut list) = self.devices.lock() {
                list.clear();
            }
            IOHIDManagerUnscheduleFromRunLoop(manager, rl, kCFRunLoopDefaultMode);
            CFRelease(manager);
        }
    }

    unsafe fn register_device(&self, dev: *mut c_void) {
        if dev.is_null() {
            return;
        }
        let pid = unsafe { hid_prop_i32(dev, c"ProductID") };
        let name = unsafe { hid_prop_string(dev, c"Product") }.unwrap_or_else(|| "DualSense".to_owned());
        let is_ds = pid.is_some_and(|p| DUALSENSE_PRODUCT_IDS.contains(&(p as u16)))
            || name.to_ascii_lowercase().contains("dualsense");
        if !is_ds {
            return;
        }
        let transport = unsafe { hid_prop_string(dev, c"Transport") }.unwrap_or_default();
        let is_bluetooth = transport.to_ascii_lowercase().contains("bluetooth");
        if let Ok(mut list) = self.devices.lock()
            && !list.iter().any(|existing| existing.device == dev)
        {
            unsafe { CFRetain(dev) };
            list.push(HidDualSense { device: dev, is_bluetooth, name });
        }
    }

    fn remove_device(&self, dev: *mut c_void) {
        if let Ok(mut list) = self.devices.lock() {
            list.retain(|existing| existing.device != dev);
        }
    }

    fn has_devices(&'static self) -> bool {
        if !self.ensure_started() {
            return false;
        }
        self.devices.lock().is_ok_and(|list| !list.is_empty())
    }

    fn device_names(&'static self) -> Vec<String> {
        if !self.ensure_started() {
            return Vec::new();
        }
        let Ok(list) = self.devices.lock() else { return Vec::new() };
        let mut names = Vec::new();
        for d in list.iter() {
            if !names.contains(&d.name) {
                names.push(d.name.clone());
            }
        }
        names
    }

    fn send_output(&'static self, spec: OutputReportSpec) -> bool {
        if !self.ensure_started() {
            return false;
        }
        // Snapshot retained device handles under the mutex and release the lock before calling
        // blocking `IOHIDDeviceSetReport` so hot-unplug callbacks never block or UAF.
        let targets: Vec<(*mut c_void, bool)> = {
            let Ok(list) = self.devices.lock() else { return false };
            if list.is_empty() {
                return false;
            }
            list.iter()
                .map(|d| {
                    unsafe { CFRetain(d.device) };
                    (d.device, d.is_bluetooth)
                })
                .collect()
        };
        let mut any = false;
        for (device, is_bluetooth) in targets {
            let seq = self.sequence.fetch_add(1, Ordering::Relaxed) & 0x0f;
            let report = build_output_report(spec, is_bluetooth, seq);
            let report_id =
                if is_bluetooth { isize::from(OUTPUT_REPORT_ID_BLUETOOTH) } else { isize::from(OUTPUT_REPORT_ID_USB) };
            let rc = unsafe {
                IOHIDDeviceSetReport(
                    device,
                    K_IOHID_REPORT_TYPE_OUTPUT,
                    report_id,
                    report.as_ptr(),
                    report.len() as isize,
                )
            };
            unsafe { CFRelease(device) };
            if rc == K_IORETURN_SUCCESS {
                any = true;
            }
        }
        any
    }
}

unsafe extern "C" fn hid_device_matched_cb(ctx: *mut c_void, _result: i32, _sender: *mut c_void, device: *mut c_void) {
    if !ctx.is_null() {
        let reg = unsafe { &*(ctx as *const HidRegistry) };
        unsafe { reg.register_device(device) };
    }
}

unsafe extern "C" fn hid_device_removed_cb(ctx: *mut c_void, _result: i32, _sender: *mut c_void, device: *mut c_void) {
    if !ctx.is_null() {
        let reg = unsafe { &*(ctx as *const HidRegistry) };
        reg.remove_device(device);
    }
}

fn hid_registry() -> &'static HidRegistry {
    static REG: OnceLock<HidRegistry> = OnceLock::new();
    REG.get_or_init(HidRegistry::new)
}

static RUMBLE_GENERATION: AtomicU64 = AtomicU64::new(0);

/// One cached `CHHapticEngine` and its currently playing `CHHapticPatternPlayer` for a
/// `GCController` instance, retaining the controller so its address key cannot be recycled while
/// cached.
struct CachedEngine {
    _controller: Retained<AnyObject>,
    engine: Retained<AnyObject>,
    active_player: Option<Retained<AnyObject>>,
}

struct EngineCache(HashMap<usize, CachedEngine>);
unsafe impl Send for EngineCache {}

fn engine_cache() -> &'static Mutex<EngineCache> {
    static CACHE: OnceLock<Mutex<EngineCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(EngineCache(HashMap::new())))
}

pub(crate) fn controller_status() -> HapticStatus {
    let fw = frameworks();
    let mut controllers: Vec<HapticControllerInfo> = Vec::new();
    let raw_dualsense_names = hid_registry().device_names();
    let has_raw_dualsense = !raw_dualsense_names.is_empty();

    if !fw.gc.is_null() {
        autoreleasepool(|_| {
            let Some(cls) = AnyClass::get(c"GCController") else { return };
            let ds_cls = AnyClass::get(c"GCDualSenseGamepad");
            unsafe {
                let list: Option<Retained<AnyObject>> = msg_send![cls, controllers];
                let Some(list) = list else { return };
                let count: usize = msg_send![&*list, count];
                for idx in 0..count {
                    let pad: Option<Retained<AnyObject>> = msg_send![&*list, objectAtIndex: idx];
                    let Some(pad) = pad else { continue };
                    let ext: Option<Retained<AnyObject>> = msg_send![&*pad, extendedGamepad];
                    let Some(ext) = ext else { continue };
                    let vendor = ns_string(msg_send![&*pad, vendorName]);
                    let category = ns_string(msg_send![&*pad, productCategory]);
                    let is_ds = ds_cls.is_some_and(|dc| {
                        let ok: Bool = msg_send![&*ext, isKindOfClass: dc];
                        ok.as_bool()
                    });
                    let family = resolve_controller_family(vendor.as_deref(), category.as_deref(), is_ds);
                    let haptics_obj: *mut AnyObject = msg_send![&*pad, haptics];
                    let haptics_available = !haptics_obj.is_null() || (family == "dualsense" && has_raw_dualsense);
                    let adaptive_triggers_available = is_ds || (family == "dualsense" && has_raw_dualsense);
                    let name = vendor.or(category).unwrap_or_else(|| "Controller".to_owned());
                    controllers.push(HapticControllerInfo {
                        name,
                        family: family.to_owned(),
                        haptics_available,
                        adaptive_triggers_available,
                    });
                }
            }
        });
    }

    if !controllers.iter().any(|c| c.family == "dualsense") && has_raw_dualsense {
        for name in raw_dualsense_names {
            controllers.push(HapticControllerInfo {
                name,
                family: "dualsense".to_owned(),
                haptics_available: true,
                adaptive_triggers_available: true,
            });
        }
    }

    HapticStatus {
        device_haptics_available: false,
        controller_haptics_available: controllers.iter().any(|c| c.haptics_available),
        adaptive_triggers_available: controllers.iter().any(|c| c.adaptive_triggers_available),
        controllers,
    }
}

pub(crate) fn play_controller(req: &HapticPlayRequest) -> bool {
    let events = resolve_haptic_events(req);
    let mut handled = play_via_core_haptics(&events);

    // If CoreHaptics couldn't drive a controller (e.g., headless daemon), fall back to DualSense
    // raw HID rumble timeline playback with generation-guarded cancellation.
    if !handled {
        let frames = resolve_rumble_timeline(req);
        if frames.is_empty() {
            return false;
        }
        let first = frames[0];
        let to_u8 = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
        let has_device = if first.at_ms == 0 {
            hid_registry().send_output(OutputReportSpec {
                rumble: Some((to_u8(first.left), to_u8(first.right))),
                left_trigger: None,
                right_trigger: None,
            })
        } else {
            hid_registry().has_devices()
        };
        if has_device {
            handled = true;
            let generation = RUMBLE_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
            let start_idx = usize::from(first.at_ms == 0);
            if start_idx < frames.len() {
                let _ = std::thread::Builder::new().name("icebow-haptics-timeline".into()).spawn(move || {
                    let mut elapsed_ms = if start_idx > 0 { first.at_ms } else { 0 };
                    for frame in frames.into_iter().skip(start_idx) {
                        let wait_ms = frame.at_ms.saturating_sub(elapsed_ms);
                        if wait_ms > 0 {
                            std::thread::sleep(Duration::from_millis(u64::from(wait_ms)));
                        }
                        if RUMBLE_GENERATION.load(Ordering::SeqCst) != generation {
                            return;
                        }
                        elapsed_ms = frame.at_ms;
                        let _ = hid_registry().send_output(OutputReportSpec {
                            rumble: Some((to_u8(frame.left), to_u8(frame.right))),
                            left_trigger: None,
                            right_trigger: None,
                        });
                    }
                });
            }
        }
    }
    handled
}

/// Applies adaptive trigger effects using a single backend (matching BridgeSense):
/// prefers raw DualSense `IOKit.hid` whenever a DualSense HID device is present so custom
/// 10-zone/raw effects and background updates are never overwritten by `GameController.framework`.
/// Falls back to `GCDualSenseGamepad` only when raw HID is unavailable.
pub(crate) fn set_trigger(req: &HapticTriggerRequest) -> bool {
    let (left, right) = encode_trigger_request(req);
    if hid_registry().has_devices() {
        return hid_registry().send_output(OutputReportSpec { rumble: None, left_trigger: left, right_trigger: right });
    }
    set_trigger_via_game_controller(req)
}

/// Stops in-flight CoreHaptics players and raw DualSense rumble motors without altering triggers.
pub(crate) fn stop_rumble() -> bool {
    RUMBLE_GENERATION.fetch_add(1, Ordering::SeqCst);
    let mut handled = false;

    if let Ok(mut cache) = engine_cache().lock() {
        autoreleasepool(|_| {
            for entry in cache.0.values_mut() {
                if let Some(player) = entry.active_player.take() {
                    unsafe {
                        let mut err: *mut AnyObject = ptr::null_mut();
                        let _: Bool = msg_send![&*player, stopAtTime: 0.0_f64, error: &mut err];
                    }
                    handled = true;
                }
            }
        });
    }

    if hid_registry().has_devices()
        && hid_registry().send_output(OutputReportSpec {
            rumble: Some((0, 0)),
            left_trigger: None,
            right_trigger: None,
        })
    {
        handled = true;
    }

    handled
}

pub(crate) fn stop_controller() -> bool {
    RUMBLE_GENERATION.fetch_add(1, Ordering::SeqCst);
    let mut handled = false;

    if let Ok(mut cache) = engine_cache().lock() {
        autoreleasepool(|_| {
            for (_, entry) in cache.0.drain() {
                unsafe {
                    if let Some(player) = entry.active_player {
                        let mut err: *mut AnyObject = ptr::null_mut();
                        let _: Bool = msg_send![&*player, stopAtTime: 0.0_f64, error: &mut err];
                    }
                    let _: () = msg_send![&*entry.engine, stopWithCompletionHandler: ptr::null::<c_void>()];
                }
                handled = true;
            }
        });
    }

    if hid_registry().has_devices() {
        if hid_registry().send_output(OutputReportSpec {
            rumble: Some((0, 0)),
            left_trigger: Some(trigger_off_bytes()),
            right_trigger: Some(trigger_off_bytes()),
        }) {
            handled = true;
        }
    } else {
        let off_req = HapticTriggerRequest {
            side: HapticTriggerSide::Both,
            mode: HapticTriggerMode::Off,
            ..HapticTriggerRequest::default()
        };
        if set_trigger_via_game_controller(&off_req) {
            handled = true;
        }
    }

    handled
}

fn play_via_core_haptics(events: &[HapticEventSpec]) -> bool {
    let fw = frameworks();
    if fw.gc.is_null() || fw.ch.is_null() || events.is_empty() {
        return false;
    }
    autoreleasepool(|_| unsafe {
        let Some(gc_cls) = AnyClass::get(c"GCController") else { return false };
        let Some(param_cls) = AnyClass::get(c"CHHapticEventParameter") else { return false };
        let Some(event_cls) = AnyClass::get(c"CHHapticEvent") else { return false };
        let Some(pattern_cls) = AnyClass::get(c"CHHapticPattern") else { return false };
        let Some(array_cls) = AnyClass::get(c"NSMutableArray") else { return false };

        let locality = load_nsstring_global(fw.gc, c"GCHapticsLocalityDefault");
        let type_transient = load_nsstring_global(fw.ch, c"CHHapticEventTypeHapticTransient");
        let type_continuous = load_nsstring_global(fw.ch, c"CHHapticEventTypeHapticContinuous");
        let param_intensity = load_nsstring_global(fw.ch, c"CHHapticEventParameterIDHapticIntensity");
        let param_sharpness = load_nsstring_global(fw.ch, c"CHHapticEventParameterIDHapticSharpness");
        if locality.is_null()
            || type_transient.is_null()
            || type_continuous.is_null()
            || param_intensity.is_null()
            || param_sharpness.is_null()
        {
            return false;
        }

        let controllers: Option<Retained<AnyObject>> = msg_send![gc_cls, controllers];
        let Some(controllers) = controllers else { return false };
        let count: usize = msg_send![&*controllers, count];
        if count == 0 {
            if let Ok(mut cache) = engine_cache().lock() {
                for (_, entry) in cache.0.drain() {
                    let _: () = msg_send![&*entry.engine, stopWithCompletionHandler: ptr::null::<c_void>()];
                }
            }
            return false;
        }

        // Build NSArray<CHHapticEvent *> once for all connected controllers.
        let ns_events: Option<Retained<AnyObject>> = msg_send![array_cls, arrayWithCapacity: events.len()];
        let Some(ns_events) = ns_events else { return false };
        for ev in events {
            let p_int_alloc: Allocated<AnyObject> = msg_send![param_cls, alloc];
            let p_int: Option<Retained<AnyObject>> =
                msg_send![p_int_alloc, initWithParameterID: param_intensity, value: ev.intensity];
            let p_sharp_alloc: Allocated<AnyObject> = msg_send![param_cls, alloc];
            let p_sharp: Option<Retained<AnyObject>> =
                msg_send![p_sharp_alloc, initWithParameterID: param_sharpness, value: ev.sharpness];
            let (Some(p_int), Some(p_sharp)) = (p_int, p_sharp) else { continue };
            let params: Option<Retained<AnyObject>> = msg_send![array_cls, arrayWithCapacity: 2_usize];
            let Some(params) = params else { continue };
            let _: () = msg_send![&*params, addObject: &*p_int];
            let _: () = msg_send![&*params, addObject: &*p_sharp];

            let ev_alloc: Allocated<AnyObject> = msg_send![event_cls, alloc];
            let ns_ev: Option<Retained<AnyObject>> = if ev.continuous {
                msg_send![
                    ev_alloc,
                    initWithEventType: type_continuous,
                    parameters: &*params,
                    relativeTime: ev.time_secs,
                    duration: ev.duration_secs
                ]
            } else {
                msg_send![
                    ev_alloc,
                    initWithEventType: type_transient,
                    parameters: &*params,
                    relativeTime: ev.time_secs
                ]
            };
            if let Some(ns_ev) = ns_ev {
                let _: () = msg_send![&*ns_events, addObject: &*ns_ev];
            }
        }

        let empty_params: Option<Retained<AnyObject>> = msg_send![array_cls, array];
        let Some(empty_params) = empty_params else { return false };
        let pat_alloc: Allocated<AnyObject> = msg_send![pattern_cls, alloc];
        let mut pat_err: *mut AnyObject = ptr::null_mut();
        let pattern: Option<Retained<AnyObject>> =
            msg_send![pat_alloc, initWithEvents: &*ns_events, parameters: &*empty_params, error: &mut pat_err];
        let Some(pattern) = pattern else { return false };

        let Ok(mut cache) = engine_cache().lock() else { return false };
        let mut live_ids = HashSet::with_capacity(count);
        let mut any = false;

        for idx in 0..count {
            let pad: Option<Retained<AnyObject>> = msg_send![&*controllers, objectAtIndex: idx];
            let Some(pad) = pad else { continue };
            let pad_key = (&*pad as *const AnyObject) as usize;
            live_ids.insert(pad_key);

            let haptics: Option<Retained<AnyObject>> = msg_send![&*pad, haptics];
            let Some(haptics) = haptics else { continue };

            // Reuse existing engine when present; stop previous player so overlapping plays replace.
            let played_on_cached = if let Some(entry) = cache.0.get_mut(&pad_key) {
                if let Some(prev) = entry.active_player.take() {
                    let mut stop_err: *mut AnyObject = ptr::null_mut();
                    let _: Bool = msg_send![&*prev, stopAtTime: 0.0_f64, error: &mut stop_err];
                }
                start_pattern_on_engine(&entry.engine, &pattern).map(|player| {
                    entry.active_player = Some(player);
                })
            } else {
                None
            };

            if played_on_cached.is_some() {
                any = true;
                continue;
            }

            // Engine missing or stopped by OS: stop stale entry (if any) and create a fresh one.
            if let Some(stale) = cache.0.remove(&pad_key) {
                let _: () = msg_send![&*stale.engine, stopWithCompletionHandler: ptr::null::<c_void>()];
            }
            let engine: Option<Retained<AnyObject>> = msg_send![&*haptics, createEngineWithLocality: locality];
            let Some(engine) = engine else { continue };
            // Allow CoreHaptics to power down the engine automatically after idle periods instead
            // of holding the haptic audio/BLE channel active indefinitely.
            let _: () = msg_send![&*engine, setAutoShutdownEnabled: Bool::YES];
            let mut err: *mut AnyObject = ptr::null_mut();
            let started: Bool = msg_send![&*engine, startAndReturnError: &mut err];
            if !started.as_bool() {
                continue;
            }
            if let Some(player) = start_pattern_on_engine(&engine, &pattern) {
                cache.0.insert(pad_key, CachedEngine { _controller: pad, engine, active_player: Some(player) });
                any = true;
            }
        }

        // Prune engines belonging to disconnected controllers.
        let stale_keys: Vec<usize> = cache.0.keys().copied().filter(|k| !live_ids.contains(k)).collect();
        for key in stale_keys {
            if let Some(stale) = cache.0.remove(&key) {
                let _: () = msg_send![&*stale.engine, stopWithCompletionHandler: ptr::null::<c_void>()];
            }
        }

        any
    })
}

unsafe fn start_pattern_on_engine(engine: &AnyObject, pattern: &AnyObject) -> Option<Retained<AnyObject>> {
    unsafe {
        let mut err: *mut AnyObject = ptr::null_mut();
        let player: Option<Retained<AnyObject>> = msg_send![engine, createPlayerWithPattern: pattern, error: &mut err];
        let player = player?;
        let ok: Bool = msg_send![&*player, startAtTime: 0.0_f64, error: &mut err];
        if ok.as_bool() {
            return Some(player);
        }
        // Engine may have gone idle; try restarting once before recreating.
        let restarted: Bool = msg_send![engine, startAndReturnError: &mut err];
        if !restarted.as_bool() {
            return None;
        }
        let ok2: Bool = msg_send![&*player, startAtTime: 0.0_f64, error: &mut err];
        ok2.as_bool().then_some(player)
    }
}

fn set_trigger_via_game_controller(req: &HapticTriggerRequest) -> bool {
    // GameController.framework does not expose custom 10-zone arrays or raw trigger opcodes.
    if matches!(req.mode, HapticTriggerMode::Zones | HapticTriggerMode::Raw) {
        return false;
    }
    let fw = frameworks();
    if fw.gc.is_null() {
        return false;
    }
    let req = req.clone().sanitized();
    autoreleasepool(|_| unsafe {
        let Some(gc_cls) = AnyClass::get(c"GCController") else { return false };
        let Some(ds_cls) = AnyClass::get(c"GCDualSenseGamepad") else { return false };
        let controllers: Option<Retained<AnyObject>> = msg_send![gc_cls, controllers];
        let Some(controllers) = controllers else { return false };
        let count: usize = msg_send![&*controllers, count];
        let mut any = false;
        for idx in 0..count {
            let pad: Option<Retained<AnyObject>> = msg_send![&*controllers, objectAtIndex: idx];
            let Some(pad) = pad else { continue };
            let ext: Option<Retained<AnyObject>> = msg_send![&*pad, extendedGamepad];
            let Some(ext) = ext else { continue };
            let is_ds: Bool = msg_send![&*ext, isKindOfClass: ds_cls];
            if !is_ds.as_bool() {
                continue;
            }
            if matches!(req.side, HapticTriggerSide::Left | HapticTriggerSide::Both) {
                let trig: *mut AnyObject = msg_send![&*ext, leftTrigger];
                if !trig.is_null() {
                    apply_gc_trigger(trig, &req, true);
                    any = true;
                }
            }
            if matches!(req.side, HapticTriggerSide::Right | HapticTriggerSide::Both) {
                let trig: *mut AnyObject = msg_send![&*ext, rightTrigger];
                if !trig.is_null() {
                    apply_gc_trigger(trig, &req, false);
                    any = true;
                }
            }
        }
        any
    })
}

unsafe fn apply_gc_trigger(trigger: *mut AnyObject, req: &HapticTriggerRequest, is_left: bool) {
    unsafe {
        match req.mode {
            HapticTriggerMode::Off | HapticTriggerMode::Unknown => {
                let _: () = msg_send![trigger, setModeOff];
            }
            HapticTriggerMode::Feedback => {
                let start = req.start_position.unwrap_or(0.12);
                let strength = req.strength.unwrap_or(0.35);
                let _: () = msg_send![trigger, setModeFeedbackWithStartPosition: start, resistiveStrength: strength];
            }
            HapticTriggerMode::Slope => {
                let def = if is_left { DrivingTriggerProfile::BRAKE } else { DrivingTriggerProfile::THROTTLE };
                let start_pos = req.start_position.unwrap_or(def.start_position);
                let end_pos = req.end_position.unwrap_or(def.end_position).max(start_pos);
                let start_str = req.start_strength.unwrap_or(def.start_strength);
                let end_str = req.end_strength.or(req.strength).unwrap_or(def.end_strength);
                let slope_sel =
                    Sel::register(c"setModeSlopeFeedbackWithStartPosition:endPosition:startStrength:endStrength:");
                let responds: Bool = msg_send![trigger, respondsToSelector: slope_sel];
                if responds.as_bool() {
                    let _: () = msg_send![
                        trigger,
                        setModeSlopeFeedbackWithStartPosition: start_pos,
                        endPosition: end_pos,
                        startStrength: start_str,
                        endStrength: end_str
                    ];
                } else {
                    let avg = (start_str + end_str) * 0.5;
                    let _: () = msg_send![trigger, setModeFeedbackWithStartPosition: start_pos, resistiveStrength: avg];
                }
            }
            HapticTriggerMode::Weapon => {
                let start = req.start_position.unwrap_or(0.18);
                let end = req.end_position.unwrap_or(0.78).max(start);
                let strength = req.strength.unwrap_or(0.95);
                let _: () = msg_send![
                    trigger,
                    setModeWeaponWithStartPosition: start,
                    endPosition: end,
                    resistiveStrength: strength
                ];
            }
            HapticTriggerMode::Vibration => {
                let start = req.start_position.unwrap_or(0.12);
                let amp = req.strength.unwrap_or(0.45);
                let freq = req.frequency.unwrap_or(0.5);
                let _: () = msg_send![
                    trigger,
                    setModeVibrationWithStartPosition: start,
                    amplitude: amp,
                    frequency: freq
                ];
            }
            HapticTriggerMode::Zones | HapticTriggerMode::Raw => {}
        }
    }
}

unsafe fn load_nsstring_global(handle: *mut c_void, sym: &CStr) -> *mut AnyObject {
    let ptr = unsafe { dlsym(handle, sym.as_ptr()) };
    if ptr.is_null() {
        return ptr::null_mut();
    }
    unsafe { *(ptr as *const *mut AnyObject) }
}

unsafe fn ns_string(obj: *mut AnyObject) -> Option<String> {
    if obj.is_null() {
        return None;
    }
    let ptr: *const c_char = unsafe { msg_send![obj, UTF8String] };
    if ptr.is_null() {
        return None;
    }
    let text = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().trim().to_owned();
    (!text.is_empty()).then_some(text)
}

unsafe fn hid_prop_string(device: *mut c_void, key: &CStr) -> Option<String> {
    unsafe {
        let cf_key = CFStringCreateWithCString(ptr::null(), key.as_ptr(), K_CF_STRING_ENCODING_UTF8);
        if cf_key.is_null() {
            return None;
        }
        let val = IOHIDDeviceGetProperty(device, cf_key);
        CFRelease(cf_key);
        if val.is_null() || CFGetTypeID(val) != CFStringGetTypeID() {
            return None;
        }
        let mut buf = [0_i8; 256];
        if !CFStringGetCString(val, buf.as_mut_ptr(), buf.len() as isize, K_CF_STRING_ENCODING_UTF8) {
            return None;
        }
        let text = CStr::from_ptr(buf.as_ptr()).to_string_lossy().trim().to_owned();
        (!text.is_empty()).then_some(text)
    }
}

unsafe fn hid_prop_i32(device: *mut c_void, key: &CStr) -> Option<i32> {
    unsafe {
        let cf_key = CFStringCreateWithCString(ptr::null(), key.as_ptr(), K_CF_STRING_ENCODING_UTF8);
        if cf_key.is_null() {
            return None;
        }
        let val = IOHIDDeviceGetProperty(device, cf_key);
        CFRelease(cf_key);
        if val.is_null() || CFGetTypeID(val) != CFNumberGetTypeID() {
            return None;
        }
        let mut out: i32 = 0;
        if CFNumberGetValue(val, K_CF_NUMBER_SINT32_TYPE, (&mut out as *mut i32).cast()) { Some(out) } else { None }
    }
}
