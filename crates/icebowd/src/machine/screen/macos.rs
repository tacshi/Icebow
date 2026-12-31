use std::{
    ffi::{CStr, c_char, c_void},
    io::Write,
    process::{Command, Stdio},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU8, Ordering},
    },
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use icebow_proto::{
    Area, Bytes, ClipboardContent, Display, Edge, Key, KeyModifiers, MouseButton, Picture, PointerPhase, Prompt,
};

use super::{Asking, LookOutcome, MAX_CLIPBOARD_BYTES, PROMPT_CACHE_TTL, hash_frame, holds, inside};

pub(super) mod password;

const NOT_SEEN: &str = "Icebow\u{2019}s host on that computer may not see its screen yet. Allow that in \
    Icebow\u{2019}s Settings, under Permissions, at the computer.";
const NOT_MOVED: &str = "Icebow\u{2019}s host on that computer may not use its mouse and keyboard yet. Allow that \
    in Icebow\u{2019}s Settings, under Permissions, at the computer.";

/// Asks whether a downloaded program may open. It also shows how far macOS is in checking a program
/// that is new here, one just built among them, which asks nothing and closes by itself.
const PROGRAM_CHECKER: &str = "CoreServicesUIAgent";
/// Asks for Touch ID or a password, as `sudo` does.
const PASSWORD_ASKER: &str = "SecurityAgent";
const ASKERS: [&str; 4] = ["UserNotificationCenter", "universalAccessAuthWarn", PASSWORD_ASKER, PROGRAM_CHECKER];

const DOCK_CACHE_TTL: Duration = Duration::from_secs(5);
/// What Accessibility calls a progress bar: one that tells how far along it is, and one that only
/// tells that work goes on, as the program checker's does at first.
const PROGRESS_BARS: [&str; 2] = ["AXProgressIndicator", "AXBusyIndicator"];
/// How many seconds a program has to tell what is in its windows.
const TELLS_WITHIN: f32 = 0.25;
const REST: Duration = Duration::from_millis(15);
const HOLD: Duration = Duration::from_millis(12);
const CLICK_GAP: Duration = Duration::from_millis(25);
const PASTE_SETTLE: Duration = Duration::from_millis(15);
const QUALITY: f64 = 0.7;
const NARROWEST: u32 = 64;
const WIDEST: u32 = 4096;

static HELD_BUTTONS: AtomicU8 = AtomicU8::new(0);
static LAST_POINTER: Mutex<(f64, f64)> = Mutex::new((0.0, 0.0));
static PROMPT_CACHE: Mutex<Option<(Instant, Option<Prompt>)>> = Mutex::new(None);

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGRect {
    origin: CGPoint,
    size: CGPoint,
}

type Ref = *const c_void;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGGetActiveDisplayList(most: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGPreflightScreenCaptureAccess() -> u8;
    fn CGImageGetWidth(image: Ref) -> usize;
    fn CGImageGetHeight(image: Ref) -> usize;
    fn CGColorSpaceCreateDeviceRGB() -> Ref;
    fn CGColorSpaceRelease(space: Ref);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits: usize,
        row: usize,
        space: Ref,
        info: u32,
    ) -> Ref;
    fn CGBitmapContextCreateImage(context: Ref) -> Ref;
    fn CGBitmapContextGetData(context: Ref) -> *const u8;
    fn CGBitmapContextGetBytesPerRow(context: Ref) -> usize;
    fn CGContextSetInterpolationQuality(context: Ref, quality: i32);
    fn CGContextDrawImage(context: Ref, rect: CGRect, image: Ref);
    fn CGContextRelease(context: Ref);
    fn CGEventCreateMouseEvent(source: Ref, kind: u32, at: CGPoint, button: u32) -> Ref;
    fn CGEventSetIntegerValueField(event: Ref, field: u32, value: i64);
    fn CGEventCreateScrollWheelEvent2(
        source: Ref,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> Ref;
    fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
    fn CGEventSetFlags(event: Ref, flags: u64);
    fn CGEventKeyboardSetUnicodeString(event: Ref, length: usize, text: *const u16);
    fn CGEventPost(tap: u32, event: Ref);
    fn CGSessionCopyCurrentDictionary() -> Ref;
    fn CGWindowListCopyWindowInfo(options: u32, relative_to: u32) -> Ref;
    fn CGRectMakeWithDictionaryRepresentation(dictionary: Ref, rect: *mut CGRect) -> bool;
    static kCGWindowOwnerName: Ref;
    static kCGWindowBounds: Ref;
    static kCGWindowNumber: Ref;
    static kCGWindowOwnerPID: Ref;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateApplication(process: i32) -> Ref;
    fn AXUIElementSetMessagingTimeout(element: Ref, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(element: Ref, attribute: Ref, value: *mut Ref) -> i32;
    fn AXValueGetValue(value: Ref, kind: u32, into: *mut c_void) -> u8;
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageDestinationCreateWithData(data: Ref, kind: Ref, count: usize, options: Ref) -> Ref;
    fn CGImageDestinationAddImage(destination: Ref, image: Ref, properties: Ref);
    fn CGImageDestinationFinalize(destination: Ref) -> bool;
    static kCGImageDestinationLossyCompressionQuality: Ref;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionDeclareUserActivity(name: Ref, kind: u32, assertion: *mut u32) -> i32;
}

#[repr(C)]
struct Opaque {
    _private: [u8; 0],
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: Opaque;
    static kCFTypeDictionaryValueCallBacks: Opaque;
    fn CFRelease(object: Ref);
    fn CFGetTypeID(object: Ref) -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(boolean: Ref) -> u8;
    fn CFStringGetTypeID() -> usize;
    fn CFStringCreateWithCString(allocator: Ref, text: *const c_char, encoding: u32) -> Ref;
    fn CFStringGetCString(string: Ref, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFStringGetLength(string: Ref) -> isize;
    fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(number: Ref, kind: isize, value: *mut c_void) -> u8;
    fn CFPreferencesAppSynchronize(app: Ref) -> u8;
    fn CFPreferencesCopyAppValue(key: Ref, app: Ref) -> Ref;
    fn CFNumberCreate(allocator: Ref, kind: isize, value: *const c_void) -> Ref;
    fn CFDictionaryCreate(
        allocator: Ref,
        keys: *const Ref,
        values: *const Ref,
        count: isize,
        key_callbacks: *const Opaque,
        value_callbacks: *const Opaque,
    ) -> Ref;
    fn CFDictionaryGetValue(dictionary: Ref, key: Ref) -> Ref;
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(array: Ref) -> isize;
    fn CFArrayGetValueAtIndex(array: Ref, at: isize) -> Ref;
    fn CFDataCreateMutable(allocator: Ref, capacity: isize) -> Ref;
    fn CFDataGetLength(data: Ref) -> isize;
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

const UTF8: u32 = 0x0800_0100;
const DOUBLE: isize = 13;
const SIGNED_64: isize = 4;
const AX_POINT: u32 = 1;
const AX_SIZE: u32 = 2;
const ON_SCREEN_ONLY: u32 = 1 << 0;
const NOT_THE_DESKTOP: u32 = 1 << 4;
const MOUSE_MOVED: u32 = 5;
const LEFT_DOWN: u32 = 1;
const LEFT_UP: u32 = 2;
const RIGHT_DOWN: u32 = 3;
const RIGHT_UP: u32 = 4;
const LEFT_DRAGGED: u32 = 6;
const RIGHT_DRAGGED: u32 = 7;
const OTHER_DOWN: u32 = 25;
const OTHER_UP: u32 = 26;
const OTHER_DRAGGED: u32 = 27;
const LEFT: u32 = 0;
const RIGHT: u32 = 1;
const CENTER: u32 = 2;
const CLICK_STATE_FIELD: u32 = 1;
const SCROLL_UNIT_PIXEL: u32 = 0;
const HARDWARE: u32 = 0;
const SESSION_TAP: u32 = 1;
const SHIFT: u64 = 0x0002_0000;
const CONTROL: u64 = 0x0004_0000;
const ALTERNATE: u64 = 0x0008_0000;
const COMMAND: u64 = 0x0010_0000;
const SHIFT_KEY: u16 = 56;
const CONTROL_KEY: u16 = 59;
const OPTION_KEY: u16 = 58;
const COMMAND_KEY: u16 = 55;
const PIXELS: u32 = 6 | (2 << 12);
const HIGH_QUALITY: i32 = 3;
const LOW_QUALITY: i32 = 1;
const EVERY_IMAGE: *mut c_void = std::ptr::without_provenance_mut(usize::MAX - 1);

struct Owned(Ref);

impl Owned {
    fn new(object: Ref) -> Option<Owned> {
        (!object.is_null()).then(|| Owned(object))
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

fn text(of: &CStr) -> Option<Owned> {
    Owned::new(unsafe { CFStringCreateWithCString(std::ptr::null(), of.as_ptr(), UTF8) })
}

/// The words of `of`, however long, when it is words at all: programs tell Accessibility what they
/// like, and reading anything else as words would end the host.
fn string(of: Ref) -> Option<String> {
    if of.is_null() || unsafe { CFGetTypeID(of) != CFStringGetTypeID() } {
        return None;
    }
    let room = unsafe { CFStringGetMaximumSizeForEncoding(CFStringGetLength(of), UTF8) } + 1;
    let mut buffer = vec![0 as c_char; usize::try_from(room).ok()?];
    let read = unsafe { CFStringGetCString(of, buffer.as_mut_ptr(), buffer.len() as isize, UTF8) };
    (read != 0).then(|| unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_string_lossy().into_owned())
}

fn whole_number(of: Ref) -> Option<u64> {
    if of.is_null() || unsafe { CFGetTypeID(of) != CFNumberGetTypeID() } {
        return None;
    }
    let mut value = 0_i64;
    let read = unsafe { CFNumberGetValue(of, SIGNED_64, (&raw mut value).cast()) };
    (read != 0).then(|| u64::try_from(value).ok()).flatten()
}

fn displays() -> Vec<(u32, CGRect)> {
    let mut ids = [0u32; 16];
    let mut count = 0;
    if unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) } != 0 {
        return Vec::new();
    }
    ids[..count as usize].iter().map(|&id| (id, unsafe { CGDisplayBounds(id) })).collect()
}

fn described(displays: &[(u32, CGRect)]) -> Vec<Display> {
    let main = unsafe { CGMainDisplayID() };
    let display =
        |&(id, bounds): &(u32, CGRect)| Display { width: bounds.size.x, height: bounds.size.y, main: id == main };
    displays.iter().map(display).collect()
}

pub(super) fn shown() -> bool {
    true
}

fn wake() {
    static ASSERTION: Mutex<u32> = Mutex::new(0);
    let Some(name) = text(c"A person is looking at this screen through Icebow") else { return };
    let mut assertion = ASSERTION.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    unsafe { IOPMAssertionDeclareUserActivity(name.0, 0, &mut *assertion) };
}

fn clipboard_seq() -> Option<u64> {
    unsafe {
        let get_class = dlsym(EVERY_IMAGE, c"objc_getClass".as_ptr());
        let reg_sel = dlsym(EVERY_IMAGE, c"sel_registerName".as_ptr());
        let msg_send = dlsym(EVERY_IMAGE, c"objc_msgSend".as_ptr());
        if get_class.is_null() || reg_sel.is_null() || msg_send.is_null() {
            return None;
        }
        let get_class: unsafe extern "C" fn(*const c_char) -> Ref = std::mem::transmute(get_class);
        let reg_sel: unsafe extern "C" fn(*const c_char) -> Ref = std::mem::transmute(reg_sel);
        let send_ref: unsafe extern "C" fn(Ref, Ref) -> Ref = std::mem::transmute(msg_send);
        let send_isize: unsafe extern "C" fn(Ref, Ref) -> isize = std::mem::transmute(msg_send);
        let cls = get_class(c"NSPasteboard".as_ptr());
        if cls.is_null() {
            return None;
        }
        let general = send_ref(cls, reg_sel(c"generalPasteboard".as_ptr()));
        if general.is_null() {
            return None;
        }
        let count = send_isize(general, reg_sel(c"changeCount".as_ptr()));
        Some(count.max(0) as u64)
    }
}

fn cached_prompt() -> Option<Prompt> {
    let now = Instant::now();
    if let Ok(guard) = PROMPT_CACHE.lock()
        && let Some((at, prompt)) = *guard
        && now.saturating_duration_since(at) < PROMPT_CACHE_TTL
    {
        return prompt;
    }
    let found = prompt();
    if let Ok(mut guard) = PROMPT_CACHE.lock() {
        *guard = Some((now, found));
    }
    found
}

pub(super) fn look(
    display: usize,
    view: Option<Area>,
    width: u32,
    since: Option<u64>,
    quality: Option<u8>,
) -> Result<LookOutcome> {
    if unsafe { CGPreflightScreenCaptureAccess() } == 0 {
        bail!(NOT_SEEN)
    }
    let found = unsafe { dlsym(EVERY_IMAGE, c"CGDisplayCreateImageForRect".as_ptr()) };
    if found.is_null() {
        bail!("This version of macOS no longer lets Icebow\u{2019}s host take a picture of its screen this way.")
    }
    let take: unsafe extern "C" fn(u32, CGRect) -> Ref = unsafe { std::mem::transmute(found) };
    wake();
    let all = displays();
    let Some(&(id, bounds)) = all.get(display).or(all.first()) else { bail!("This computer shows no display.") };
    let display = if display < all.len() { display } else { 0 };
    let whole = Area { x: 0.0, y: 0.0, width: bounds.size.x, height: bounds.size.y };
    let view = view.and_then(|view| inside(view, whole.width, whole.height)).unwrap_or(whole);
    let rect = CGRect { origin: CGPoint { x: view.x, y: view.y }, size: CGPoint { x: view.width, y: view.height } };
    let Some(image) = Owned::new(unsafe { take(id, rect) }) else { bail!(NOT_SEEN) };
    let quality_f64 = quality.map_or(QUALITY, |q| f64::from(q.clamp(40, 90)) / 100.0);
    let clip_seq = clipboard_seq();
    let Some((jpeg_bytes, out_w, out_h, hash)) = jpeg(&image, display, view, width, since, quality_f64)? else {
        return Ok(LookOutcome::Unchanged { clipboard_seq: clip_seq });
    };
    Ok(LookOutcome::Picture(Picture {
        displays: described(&all),
        display,
        view,
        jpeg: Bytes(jpeg_bytes),
        width: out_w,
        height: out_h,
        locked: locked(),
        prompt: cached_prompt(),
        hash: Some(hash),
        clipboard_seq: clip_seq,
        os: Some("macos".into()),
        bar: Some(dock_edge()),
    }))
}

type EncodedFrame = (Vec<u8>, u32, u32, u64);

fn jpeg(
    image: &Owned,
    display: usize,
    view: Area,
    width: u32,
    since: Option<u64>,
    quality_val: f64,
) -> Result<Option<EncodedFrame>> {
    let (taken_width, taken_height) = unsafe { (CGImageGetWidth(image.0), CGImageGetHeight(image.0)) };
    if taken_width == 0 || taken_height == 0 {
        bail!(NOT_SEEN)
    }
    let width = (width.clamp(NARROWEST, WIDEST) as usize).min(taken_width);
    let height = (taken_height * width / taken_width).max(1);
    unsafe {
        let space = CGColorSpaceCreateDeviceRGB();
        if space.is_null() {
            bail!("The picture could not be made smaller.")
        }
        let context = CGBitmapContextCreate(std::ptr::null_mut(), width, height, 8, 0, space, PIXELS);
        CGColorSpaceRelease(space);
        if context.is_null() {
            bail!("The picture could not be made smaller.")
        }
        CGContextSetInterpolationQuality(context, if quality_val < 0.6 { LOW_QUALITY } else { HIGH_QUALITY });
        let all = CGRect { origin: CGPoint::default(), size: CGPoint { x: width as f64, y: height as f64 } };
        CGContextDrawImage(context, all, image.0);
        let data_ptr = CGBitmapContextGetData(context);
        let row_bytes = CGBitmapContextGetBytesPerRow(context);
        let hash = if !data_ptr.is_null() && row_bytes > 0 {
            let pixels = std::slice::from_raw_parts(data_ptr, row_bytes * height);
            hash_frame(pixels, display, view, width as u32, height as u32)
        } else {
            0
        };
        if hash != 0 && since == Some(hash) {
            CGContextRelease(context);
            return Ok(None);
        }
        let smaller = CGBitmapContextCreateImage(context);
        CGContextRelease(context);
        let Some(smaller) = Owned::new(smaller) else { bail!("The picture could not be made smaller.") };
        let (Some(data), Some(kind)) = (Owned::new(CFDataCreateMutable(std::ptr::null(), 0)), text(c"public.jpeg"))
        else {
            bail!("The picture could not be made a JPEG.")
        };
        let Some(destination) = Owned::new(CGImageDestinationCreateWithData(data.0, kind.0, 1, std::ptr::null()))
        else {
            bail!("The picture could not be made a JPEG.")
        };
        let quality = Owned::new(CFNumberCreate(std::ptr::null(), DOUBLE, (&quality_val as *const f64).cast()));
        let properties = quality.as_ref().and_then(|quality| {
            let keys = [kCGImageDestinationLossyCompressionQuality];
            let values = [quality.0];
            Owned::new(CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            ))
        });
        CGImageDestinationAddImage(destination.0, smaller.0, properties.as_ref().map_or(std::ptr::null(), |p| p.0));
        if !CGImageDestinationFinalize(destination.0) {
            bail!("The picture could not be made a JPEG.")
        }
        let len = CFDataGetLength(data.0);
        let ptr = CFDataGetBytePtr(data.0);
        if len <= 0 || ptr.is_null() {
            bail!("The picture could not be made a JPEG.")
        }
        let bytes = std::slice::from_raw_parts(ptr, len as usize).to_vec();
        Ok(Some((bytes, width as u32, height as u32, hash)))
    }
}

pub(super) fn locked() -> bool {
    let Some(session) = Owned::new(unsafe { CGSessionCopyCurrentDictionary() }) else { return false };
    let Some(key) = text(c"CGSSessionScreenIsLocked") else { return false };
    unsafe {
        let value = CFDictionaryGetValue(session.0, key.0);
        !value.is_null() && CFGetTypeID(value) == CFBooleanGetTypeID() && CFBooleanGetValue(value) != 0
    }
}

/// The edge a Dock's `orientation` setting stands for. One never moved has none.
fn edge_named(orientation: Option<&str>) -> Edge {
    match orientation {
        Some("left") => Edge::Left,
        Some("right") => Edge::Right,
        _ => Edge::Bottom,
    }
}

fn dock_edge() -> Edge {
    static KNOWN: Mutex<Option<(Instant, Edge)>> = Mutex::new(None);
    let now = Instant::now();
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((at, edge)) = *known
        && now.saturating_duration_since(at) < DOCK_CACHE_TTL
    {
        return edge;
    }
    let orientation = text(c"com.apple.dock").zip(text(c"orientation")).and_then(|(app, key)| unsafe {
        CFPreferencesAppSynchronize(app.0);
        let value = Owned::new(CFPreferencesCopyAppValue(key.0, app.0))?;
        string(value.0)
    });
    let edge = edge_named(orientation.as_deref());
    *known = Some((now, edge));
    edge
}

/// What Accessibility tells of `element` under the name `attribute`.
fn told(element: Ref, attribute: &CStr) -> Option<Owned> {
    let attribute = text(attribute)?;
    let mut value = std::ptr::null();
    let refused = unsafe {
        AXUIElementSetMessagingTimeout(element, TELLS_WITHIN);
        AXUIElementCopyAttributeValue(element, attribute.0, &mut value)
    };
    let value = Owned::new(value)?;
    (refused == 0).then_some(value)
}

/// Whether any of the elements `element` lists under the name `attribute` is as `wanted`.
fn any_told(element: Ref, attribute: &CStr, wanted: impl Fn(Ref) -> bool) -> bool {
    let Some(listed) = told(element, attribute) else { return false };
    unsafe {
        CFGetTypeID(listed.0) == CFArrayGetTypeID()
            && (0..CFArrayGetCount(listed.0)).any(|at| wanted(CFArrayGetValueAtIndex(listed.0, at)))
    }
}

fn told_point(element: Ref, attribute: &CStr, kind: u32) -> Option<CGPoint> {
    let value = told(element, attribute)?;
    let mut point = CGPoint::default();
    (unsafe { AXValueGetValue(value.0, kind, (&raw mut point).cast()) } != 0).then_some(point)
}

/// Whether `window`, as Accessibility knows it, is the one at `bounds`.
fn stands_at(window: Ref, bounds: &CGRect) -> bool {
    let near = |a: CGPoint, b: CGPoint| (a.x - b.x).abs() < 1.0 && (a.y - b.y).abs() < 1.0;
    told_point(window, c"AXPosition", AX_POINT).is_some_and(|at| near(at, bounds.origin))
        && told_point(window, c"AXSize", AX_SIZE).is_some_and(|size| near(size, bounds.size))
}

/// Whether the window `process` has at `bounds` holds a progress bar. One that cannot be read, as
/// while the host may not use Accessibility, is taken to hold none: a notice too many is better than
/// a prompt nobody hears of.
fn shows_progress(process: i32, bounds: &CGRect) -> bool {
    let Some(program) = Owned::new(unsafe { AXUIElementCreateApplication(process) }) else { return false };
    any_told(program.0, c"AXWindows", |window| {
        stands_at(window, bounds)
            && any_told(window, c"AXChildren", |child| {
                told(child, c"AXRole")
                    .and_then(|role| string(role.0))
                    .is_some_and(|role| PROGRESS_BARS.contains(&role.as_str()))
            })
    })
}

pub(super) fn asking() -> Asking {
    if prompt().is_some() { Asking::Remote } else { Asking::No }
}

/// A window on the screen of one of the `ASKERS`.
struct Asker {
    owner: String,
    process: Option<i32>,
    window: Option<u64>,
    bounds: CGRect,
}

/// The windows of the `ASKERS` big enough to be a dialog, the frontmost first.
fn askers() -> Vec<Asker> {
    let listed = Owned::new(unsafe { CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | NOT_THE_DESKTOP, 0) });
    let Some(windows) = listed else { return Vec::new() };
    let asker = |at| unsafe {
        let window = CFArrayGetValueAtIndex(windows.0, at);
        let owner = CFDictionaryGetValue(window, kCGWindowOwnerName);
        let owner = string(owner)?;
        if !ASKERS.contains(&owner.as_str()) {
            return None;
        }
        let mut bounds = CGRect::default();
        let bounds_of = CFDictionaryGetValue(window, kCGWindowBounds);
        if bounds_of.is_null() || !CGRectMakeWithDictionaryRepresentation(bounds_of, &mut bounds) {
            return None;
        }
        let process = whole_number(CFDictionaryGetValue(window, kCGWindowOwnerPID));
        (bounds.size.x >= 120.0 && bounds.size.y >= 60.0).then(|| Asker {
            owner,
            process: process.and_then(|process| i32::try_from(process).ok()),
            window: whole_number(CFDictionaryGetValue(window, kCGWindowNumber)),
            bounds,
        })
    };
    (0..unsafe { CFArrayGetCount(windows.0) }).filter_map(asker).collect()
}

pub(super) fn prompt() -> Option<Prompt> {
    let all = displays();
    askers().into_iter().find_map(|Asker { owner, process, window, bounds }| {
        if owner == PROGRAM_CHECKER && process.is_some_and(|process| shows_progress(process, &bounds)) {
            return None;
        }
        let middle = (bounds.origin.x + bounds.size.x / 2.0, bounds.origin.y + bounds.size.y / 2.0);
        let on = all.iter().position(|(_, display)| {
            let display =
                Area { x: display.origin.x, y: display.origin.y, width: display.size.x, height: display.size.y };
            holds(&display, middle.0, middle.1)
        })?;
        let display = all[on].1;
        let area = Area {
            x: bounds.origin.x - display.origin.x,
            y: bounds.origin.y - display.origin.y,
            width: bounds.size.x,
            height: bounds.size.y,
        };
        Some(Prompt { display: on, area, window })
    })
}

fn may_move() -> Result<()> {
    if unsafe { AXIsProcessTrusted() } == 0 {
        bail!(NOT_MOVED)
    }
    Ok(())
}

fn post(event: Ref) {
    post_at(HARDWARE, event);
}

fn post_at(tap: u32, event: Ref) {
    let Some(event) = Owned::new(event) else { return };
    unsafe { CGEventPost(tap, event.0) };
}

fn button_bit(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 1 << 0,
        MouseButton::Right => 1 << 1,
        MouseButton::Middle => 1 << 2,
    }
}

fn button_spec(button: MouseButton) -> (u32, u32, u32, u32) {
    match button {
        MouseButton::Left => (LEFT, LEFT_DOWN, LEFT_DRAGGED, LEFT_UP),
        MouseButton::Right => (RIGHT, RIGHT_DOWN, RIGHT_DRAGGED, RIGHT_UP),
        MouseButton::Middle => (CENTER, OTHER_DOWN, OTHER_DRAGGED, OTHER_UP),
    }
}

fn mouse_event(kind: u32, at: CGPoint, button: u32, click_state: Option<i64>) {
    unsafe {
        let event = CGEventCreateMouseEvent(std::ptr::null(), kind, at, button);
        if !event.is_null()
            && let Some(state) = click_state
        {
            CGEventSetIntegerValueField(event, CLICK_STATE_FIELD, state);
        }
        post(event);
    }
}

fn screen_point(display: usize, x: f64, y: f64) -> Result<CGPoint> {
    let Some(&(_, bounds)) = displays().get(display) else { bail!("That computer has no such display.") };
    let on = Area { x: 0.0, y: 0.0, width: bounds.size.x, height: bounds.size.y };
    if !holds(&on, x, y) {
        bail!("That is not on the computer\u{2019}s screen.")
    }
    let at = CGPoint { x: bounds.origin.x + x, y: bounds.origin.y + y };
    if let Ok(mut last) = LAST_POINTER.lock() {
        *last = (at.x, at.y);
    }
    Ok(at)
}

pub(super) fn click(display: usize, x: f64, y: f64, button: MouseButton, clicks: u8) -> Result<()> {
    may_move()?;
    let at = screen_point(display, x, y)?;
    let (cg_btn, down, _, up) = button_spec(button);
    wake();
    mouse_event(MOUSE_MOVED, at, LEFT, None);
    sleep(REST);
    let count = clicks.clamp(1, 3);
    for idx in 1..=count {
        if idx > 1 {
            sleep(CLICK_GAP);
        }
        mouse_event(down, at, cg_btn, Some(i64::from(idx)));
        sleep(HOLD);
        mouse_event(up, at, cg_btn, Some(i64::from(idx)));
    }
    Ok(())
}

pub(super) fn pointer(display: usize, x: f64, y: f64, phase: PointerPhase, button: MouseButton) -> Result<()> {
    may_move()?;
    let at = screen_point(display, x, y)?;
    let (cg_btn, down, dragged, up) = button_spec(button);
    let bit = button_bit(button);
    wake();
    match phase {
        PointerPhase::Move => mouse_event(MOUSE_MOVED, at, LEFT, None),
        PointerPhase::Down => {
            mouse_event(MOUSE_MOVED, at, LEFT, None);
            sleep(Duration::from_millis(5));
            mouse_event(down, at, cg_btn, Some(1));
            HELD_BUTTONS.fetch_or(bit, Ordering::SeqCst);
        }
        PointerPhase::Drag => mouse_event(dragged, at, cg_btn, None),
        PointerPhase::Up => {
            HELD_BUTTONS.fetch_and(!bit, Ordering::SeqCst);
            mouse_event(up, at, cg_btn, Some(1));
        }
    }
    Ok(())
}

pub(super) fn release_pointers() -> Result<()> {
    let held = HELD_BUTTONS.swap(0, Ordering::SeqCst);
    if held == 0 {
        return Ok(());
    }
    let (x, y) = LAST_POINTER.lock().map(|p| *p).unwrap_or((0.0, 0.0));
    let at = CGPoint { x, y };
    for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
        if held & button_bit(button) != 0 {
            let (cg_btn, _, _, up) = button_spec(button);
            mouse_event(up, at, cg_btn, Some(1));
        }
    }
    Ok(())
}

pub(super) fn scroll(display: usize, x: f64, y: f64, dx: f64, dy: f64) -> Result<()> {
    may_move()?;
    let at = screen_point(display, x, y)?;
    wake();
    mouse_event(MOUSE_MOVED, at, LEFT, None);
    // Post synthetic pixel scroll at `kCGSessionEventTap` (`SESSION_TAP`) so macOS does not apply
    // the host trackpad's `com.apple.swipescrolldirection` (Natural Scrolling) a second time:
    // positive `dy` always scrolls down (`wheel1 < 0`) and positive `dx` scrolls right (`wheel2 < 0`).
    let wheel1 = (-dy).round().clamp(-2000.0, 2000.0) as i32;
    let wheel2 = (-dx).round().clamp(-2000.0, 2000.0) as i32;
    if wheel1 != 0 || wheel2 != 0 {
        post_at(SESSION_TAP, unsafe {
            CGEventCreateScrollWheelEvent2(std::ptr::null(), SCROLL_UNIT_PIXEL, 2, wheel1, wheel2, 0)
        });
    }
    Ok(())
}

fn modifier_flags(modifiers: KeyModifiers) -> u64 {
    let mut flags = 0u64;
    if modifiers.shift {
        flags |= SHIFT;
    }
    if modifiers.ctrl {
        flags |= CONTROL;
    }
    if modifiers.alt {
        flags |= ALTERNATE;
    }
    if modifiers.meta || modifiers.primary {
        flags |= COMMAND;
    }
    flags
}

fn modifier_codes(modifiers: KeyModifiers) -> Vec<(u16, u64)> {
    let mut mods = Vec::with_capacity(4);
    if modifiers.meta || modifiers.primary {
        mods.push((COMMAND_KEY, COMMAND));
    }
    if modifiers.ctrl {
        mods.push((CONTROL_KEY, CONTROL));
    }
    if modifiers.alt {
        mods.push((OPTION_KEY, ALTERNATE));
    }
    if modifiers.shift {
        mods.push((SHIFT_KEY, SHIFT));
    }
    mods
}

fn key_with_flags(code: u16, down: bool, flags: u64) {
    unsafe {
        let event = CGEventCreateKeyboardEvent(std::ptr::null(), code, down);
        if !event.is_null() {
            CGEventSetFlags(event, flags);
        }
        post(event);
    }
    sleep(Duration::from_millis(4));
}

fn tap_with_modifiers(code: u16, modifiers: KeyModifiers) {
    let mods = modifier_codes(modifiers);
    let mut active = 0u64;
    for &(mod_code, flag) in &mods {
        active |= flag;
        key_with_flags(mod_code, true, active);
    }
    let flags = modifier_flags(modifiers);
    key_with_flags(code, true, flags);
    key_with_flags(code, false, flags);
    for &(mod_code, flag) in mods.iter().rev() {
        active &= !flag;
        key_with_flags(mod_code, false, active);
    }
}

fn keycode(character: char) -> Option<(u16, bool)> {
    const PLAIN: &str = "asdfhgzxcv\0bqweryt123465=97-80]ou[ip\0lj'k;\\,/nm.\0 `";
    const SHIFTED: &str = "ASDFHGZXCV\0BQWERYT!@#$^%+(&_*)}OU{IP\0LJ\"K:|<?NM>\0 ~";
    if character == '\0' || !character.is_ascii() {
        return None;
    }
    let find = |keys: &str| keys.bytes().position(|key| key == character as u8);
    find(PLAIN).map(|at| (at as u16, false)).or_else(|| find(SHIFTED).map(|at| (at as u16, true)))
}

pub(super) fn type_text(text: &str) -> Result<()> {
    may_move()?;
    wake();
    let utf16: Vec<u16> = text.encode_utf16().collect();
    // Batch up to 16 UTF-16 units per CGEvent so typing whole phrases is dramatically faster.
    let mut offset = 0;
    while offset < utf16.len() {
        let mut end = (offset + 16).min(utf16.len());
        // Never split a UTF-16 surrogate pair across two events.
        if end < utf16.len() && (0xD800..=0xDBFF).contains(&utf16[end - 1]) {
            end = (end + 1).min(utf16.len());
        }
        let chunk = &utf16[offset..end];
        for down in [true, false] {
            unsafe {
                let event = CGEventCreateKeyboardEvent(std::ptr::null(), 0, down);
                if !event.is_null() {
                    CGEventKeyboardSetUnicodeString(event, chunk.len(), chunk.as_ptr());
                }
                post(event);
            }
            sleep(Duration::from_millis(2));
        }
        offset = end;
    }
    Ok(())
}

pub(super) fn press(key: Key, modifiers: KeyModifiers) -> Result<()> {
    may_move()?;
    wake();
    let code = match key {
        Key::Return => 36,
        Key::Tab => 48,
        Key::Space => 49,
        Key::Delete => 51,
        Key::Escape => 53,
        Key::Home => 115,
        Key::PageUp => 116,
        Key::ForwardDelete => 117,
        Key::End => 119,
        Key::PageDown => 121,
        Key::Left => 123,
        Key::Right => 124,
        Key::Down => 125,
        Key::Up => 126,
        Key::Meta => COMMAND_KEY,
        Key::F1 => 122,
        Key::F2 => 120,
        Key::F3 => 99,
        Key::F4 => 118,
        Key::F5 => 96,
        Key::F6 => 97,
        Key::F7 => 98,
        Key::F8 => 100,
        Key::F9 => 101,
        Key::F10 => 109,
        Key::F11 => 103,
        Key::F12 => 111,
    };
    tap_with_modifiers(code, modifiers);
    Ok(())
}

pub(super) fn hotkey(key: &str, mut modifiers: KeyModifiers) -> Result<()> {
    may_move()?;
    wake();
    let mut chars = key.chars();
    let Some(ch) = chars.next() else { bail!("That key shortcut is not supported.") };
    if chars.next().is_some() {
        bail!("That key shortcut is not supported.")
    }
    let Some((code, shifted)) = keycode(ch.to_ascii_lowercase()).or_else(|| keycode(ch)) else {
        bail!("That key shortcut is not supported.")
    };
    if shifted {
        modifiers.shift = true;
    }
    tap_with_modifiers(code, modifiers);
    Ok(())
}

pub(super) fn clipboard_get() -> Result<ClipboardContent> {
    let seq = clipboard_seq();
    let output = Command::new("/usr/bin/pbpaste")
        .env("LC_CTYPE", "UTF-8")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Ok(ClipboardContent { text: None, seq });
    }
    let bytes = if output.stdout.len() > MAX_CLIPBOARD_BYTES {
        &output.stdout[..MAX_CLIPBOARD_BYTES]
    } else {
        &output.stdout[..]
    };
    let text = String::from_utf8_lossy(bytes).into_owned();
    let text = (!text.is_empty()).then_some(text);
    Ok(ClipboardContent { text, seq: clipboard_seq().or(seq) })
}

pub(super) fn clipboard_set(text: &str, paste: bool) -> Result<()> {
    if text.len() > MAX_CLIPBOARD_BYTES {
        bail!("Clipboard text is too large to share.")
    }
    let mut child = Command::new("/usr/bin/pbcopy")
        .env("LC_CTYPE", "UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }
    let status = child.wait()?;
    if !status.success() {
        bail!("Could not write macOS clipboard.")
    }
    if paste {
        sleep(PASTE_SETTLE);
        hotkey("v", KeyModifiers { primary: true, ..Default::default() })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dock_is_at_the_bottom_unless_moved_to_a_side() {
        assert_eq!(edge_named(None), Edge::Bottom);
        assert_eq!(edge_named(Some("bottom")), Edge::Bottom);
        assert_eq!(edge_named(Some("left")), Edge::Left);
        assert_eq!(edge_named(Some("right")), Edge::Right);
    }

    #[test]
    fn a_password_is_typed_on_the_keys_it_is_written_with() {
        assert_eq!(keycode('a'), Some((0, false)));
        assert_eq!(keycode('A'), Some((0, true)));
        assert_eq!(keycode('1'), Some((18, false)));
        assert_eq!(keycode('!'), Some((18, true)));
        assert_eq!(keycode(' '), Some((49, false)));
        assert_eq!(keycode('\\'), Some((42, false)));
        assert_eq!(keycode('|'), Some((42, true)));
        assert_eq!(keycode('~'), Some((50, true)));
        assert_eq!(keycode('\u{e9}'), None);
        assert_eq!(keycode('\0'), None);
    }

    #[test]
    fn nothing_is_not_owned() {
        assert!(Owned::new(std::ptr::null()).is_none());
    }

    #[test]
    fn words_are_read_whole_and_nothing_else_is_read_as_words() {
        let long = "密".repeat(400);
        let kept = text(&std::ffi::CString::new(long.as_str()).unwrap()).unwrap();
        assert_eq!(string(kept.0), Some(long));
        assert_eq!(string(text(c"").unwrap().0).as_deref(), Some(""));
        assert_eq!(string(std::ptr::null()), None);
        let not_words = Owned::new(unsafe { CGWindowListCopyWindowInfo(ON_SCREEN_ONLY, 0) }).unwrap();
        assert_eq!(string(not_words.0), None, "a list is not words");
    }
}
