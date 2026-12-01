use std::{
    ffi::{CStr, c_char, c_void},
    sync::Mutex,
    thread::sleep,
    time::Duration,
};

use anyhow::{Result, bail};
use gannet_proto::{Area, Bytes, Display, Key, Picture, Prompt};

const NOT_SEEN: &str = "Gannet\u{2019}s host on that computer may not see its screen yet. Allow Screen Recording \
    in Gannet\u{2019}s Settings, under Permissions, at the computer.";
const NOT_MOVED: &str = "Gannet\u{2019}s host on that computer may not use its mouse and keyboard yet. Allow \
    Accessibility in Gannet\u{2019}s Settings, under Permissions, at the computer.";

const ASKERS: [&str; 4] = ["UserNotificationCenter", "universalAccessAuthWarn", "SecurityAgent", "CoreServicesUIAgent"];

const REST: Duration = Duration::from_millis(300);
const HOLD: Duration = Duration::from_millis(60);
const QUALITY: f64 = 0.7;
const NARROWEST: u32 = 64;
const WIDEST: u32 = 4096;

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
    fn CGContextSetInterpolationQuality(context: Ref, quality: i32);
    fn CGContextDrawImage(context: Ref, rect: CGRect, image: Ref);
    fn CGContextRelease(context: Ref);
    fn CGEventCreateMouseEvent(source: Ref, kind: u32, at: CGPoint, button: u32) -> Ref;
    fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
    fn CGEventSetFlags(event: Ref, flags: u64);
    fn CGEventKeyboardSetUnicodeString(event: Ref, length: usize, text: *const u16);
    fn CGEventPost(tap: u32, event: Ref);
    fn CGSessionCopyCurrentDictionary() -> Ref;
    fn CGWindowListCopyWindowInfo(options: u32, relative_to: u32) -> Ref;
    fn CGRectMakeWithDictionaryRepresentation(dictionary: Ref, rect: *mut CGRect) -> bool;
    static kCGWindowOwnerName: Ref;
    static kCGWindowBounds: Ref;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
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
    fn CFBooleanGetValue(boolean: Ref) -> bool;
    fn CFStringCreateWithCString(allocator: Ref, text: *const c_char, encoding: u32) -> Ref;
    fn CFStringGetCString(string: Ref, buffer: *mut c_char, size: isize, encoding: u32) -> bool;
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
const ON_SCREEN_ONLY: u32 = 1 << 0;
const NOT_THE_DESKTOP: u32 = 1 << 4;
const MOUSE_MOVED: u32 = 5;
const LEFT_DOWN: u32 = 1;
const LEFT_UP: u32 = 2;
const LEFT: u32 = 0;
const HARDWARE: u32 = 0;
const SHIFT: u64 = 0x0002_0000;
const SHIFT_KEY: u16 = 56;
const PIXELS: u32 = 6 | (2 << 12);
const HIGH_QUALITY: i32 = 3;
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

fn string(of: Ref) -> Option<String> {
    if of.is_null() {
        return None;
    }
    let mut buffer = [0 as c_char; 256];
    let read = unsafe { CFStringGetCString(of, buffer.as_mut_ptr(), buffer.len() as isize, UTF8) };
    read.then(|| unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_string_lossy().into_owned())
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

fn inside(view: Area, width: f64, height: f64) -> Option<Area> {
    let x = view.x.clamp(0.0, width);
    let y = view.y.clamp(0.0, height);
    let right = (view.x + view.width).clamp(0.0, width);
    let bottom = (view.y + view.height).clamp(0.0, height);
    (right - x >= 1.0 && bottom - y >= 1.0).then_some(Area { x, y, width: right - x, height: bottom - y })
}

fn wake() {
    static ASSERTION: Mutex<u32> = Mutex::new(0);
    let Some(name) = text(c"A person is looking at this screen through Gannet") else { return };
    let mut assertion = ASSERTION.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    unsafe { IOPMAssertionDeclareUserActivity(name.0, 0, &mut *assertion) };
}

pub(super) fn look(display: usize, view: Option<Area>, width: u32) -> Result<Picture> {
    if unsafe { CGPreflightScreenCaptureAccess() } == 0 {
        bail!(NOT_SEEN)
    }
    let found = unsafe { dlsym(EVERY_IMAGE, c"CGDisplayCreateImageForRect".as_ptr()) };
    if found.is_null() {
        bail!("This version of macOS no longer lets Gannet\u{2019}s host take a picture of its screen this way.")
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
    let jpeg = jpeg(&image, width)?;
    Ok(Picture {
        displays: described(&all),
        display,
        view,
        jpeg: Bytes(jpeg.0),
        width: jpeg.1,
        height: jpeg.2,
        locked: locked(),
        prompt: prompt(),
    })
}

fn jpeg(image: &Owned, width: u32) -> Result<(Vec<u8>, u32, u32)> {
    let (taken_width, taken_height) = unsafe { (CGImageGetWidth(image.0), CGImageGetHeight(image.0)) };
    if taken_width == 0 || taken_height == 0 {
        bail!(NOT_SEEN)
    }
    let width = (width.clamp(NARROWEST, WIDEST) as usize).min(taken_width);
    let height = (taken_height * width / taken_width).max(1);
    unsafe {
        let space = CGColorSpaceCreateDeviceRGB();
        let context = CGBitmapContextCreate(std::ptr::null_mut(), width, height, 8, 0, space, PIXELS);
        CGColorSpaceRelease(space);
        if context.is_null() {
            bail!("The picture could not be made smaller.")
        }
        CGContextSetInterpolationQuality(context, HIGH_QUALITY);
        let all = CGRect { origin: CGPoint::default(), size: CGPoint { x: width as f64, y: height as f64 } };
        CGContextDrawImage(context, all, image.0);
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
        let quality = Owned::new(CFNumberCreate(std::ptr::null(), DOUBLE, (&QUALITY as *const f64).cast()));
        let keys = [kCGImageDestinationLossyCompressionQuality];
        let values = [quality.as_ref().map_or(std::ptr::null(), |quality| quality.0)];
        let properties = Owned::new(CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        ));
        CGImageDestinationAddImage(destination.0, smaller.0, properties.as_ref().map_or(std::ptr::null(), |p| p.0));
        if !CGImageDestinationFinalize(destination.0) {
            bail!("The picture could not be made a JPEG.")
        }
        let bytes = std::slice::from_raw_parts(CFDataGetBytePtr(data.0), CFDataGetLength(data.0) as usize).to_vec();
        Ok((bytes, width as u32, height as u32))
    }
}

fn locked() -> bool {
    let Some(session) = Owned::new(unsafe { CGSessionCopyCurrentDictionary() }) else { return false };
    let Some(key) = text(c"CGSSessionScreenIsLocked") else { return false };
    unsafe {
        let value = CFDictionaryGetValue(session.0, key.0);
        !value.is_null() && CFGetTypeID(value) == CFBooleanGetTypeID() && CFBooleanGetValue(value)
    }
}

pub(super) fn prompt() -> Option<Prompt> {
    let all = displays();
    unsafe {
        let windows = Owned::new(CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | NOT_THE_DESKTOP, 0))?;
        for at in 0..CFArrayGetCount(windows.0) {
            let window = CFArrayGetValueAtIndex(windows.0, at);
            let owner = string(CFDictionaryGetValue(window, kCGWindowOwnerName));
            if !owner.is_some_and(|owner| ASKERS.contains(&owner.as_str())) {
                continue;
            }
            let mut bounds = CGRect::default();
            let bounds_of = CFDictionaryGetValue(window, kCGWindowBounds);
            if bounds_of.is_null() || !CGRectMakeWithDictionaryRepresentation(bounds_of, &mut bounds) {
                continue;
            }
            if bounds.size.x < 120.0 || bounds.size.y < 60.0 {
                continue;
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
            return Some(Prompt { display: on, area });
        }
    }
    None
}

fn may_move() -> Result<()> {
    if unsafe { AXIsProcessTrusted() } == 0 {
        bail!(NOT_MOVED)
    }
    Ok(())
}

fn post(event: Ref) {
    let Some(event) = Owned::new(event) else { return };
    unsafe { CGEventPost(HARDWARE, event.0) };
}

fn mouse(kind: u32, at: CGPoint) {
    post(unsafe { CGEventCreateMouseEvent(std::ptr::null(), kind, at, LEFT) });
}

fn holds(area: &Area, x: f64, y: f64) -> bool {
    (area.x..area.x + area.width).contains(&x) && (area.y..area.y + area.height).contains(&y)
}

pub(super) fn click(display: usize, x: f64, y: f64) -> Result<()> {
    may_move()?;
    let Some(&(_, bounds)) = displays().get(display) else { bail!("That computer has no such display.") };
    let on = Area { x: 0.0, y: 0.0, width: bounds.size.x, height: bounds.size.y };
    if !holds(&on, x, y) {
        bail!("That is not on the computer\u{2019}s screen.")
    }
    let at = CGPoint { x: bounds.origin.x + x, y: bounds.origin.y + y };
    wake();
    mouse(MOUSE_MOVED, at);
    sleep(REST);
    mouse(LEFT_DOWN, at);
    sleep(HOLD);
    mouse(LEFT_UP, at);
    Ok(())
}

fn key(code: u16, down: bool, shift: bool) {
    unsafe {
        let event = CGEventCreateKeyboardEvent(std::ptr::null(), code, down);
        if !event.is_null() {
            CGEventSetFlags(event, if shift { SHIFT } else { 0 });
        }
        post(event);
    }
    sleep(Duration::from_millis(12));
}

fn tap(code: u16, shift: bool) {
    if shift {
        key(SHIFT_KEY, true, true);
    }
    key(code, true, shift);
    key(code, false, shift);
    if shift {
        key(SHIFT_KEY, false, false);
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

fn type_character(character: char) {
    let mut units = [0u16; 2];
    let units = character.encode_utf16(&mut units);
    for down in [true, false] {
        unsafe {
            let event = CGEventCreateKeyboardEvent(std::ptr::null(), 0, down);
            if !event.is_null() {
                CGEventKeyboardSetUnicodeString(event, units.len(), units.as_ptr());
            }
            post(event);
        }
        sleep(Duration::from_millis(12));
    }
}

pub(super) fn type_text(text: &str) -> Result<()> {
    may_move()?;
    wake();
    for character in text.chars() {
        match keycode(character) {
            Some((code, shift)) => tap(code, shift),
            None => type_character(character),
        }
    }
    Ok(())
}

pub(super) fn press(key: Key) -> Result<()> {
    may_move()?;
    wake();
    let code = match key {
        Key::Return => 36,
        Key::Tab => 48,
        Key::Delete => 51,
        Key::Escape => 53,
        Key::Left => 123,
        Key::Right => 124,
        Key::Down => 125,
        Key::Up => 126,
    };
    tap(code, false);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_area_holds_its_top_left_and_not_its_far_edges() {
        let area = Area { x: 10.0, y: 20.0, width: 100.0, height: 50.0 };
        assert!(holds(&area, 10.0, 20.0) && holds(&area, 109.5, 69.5));
        assert!(!holds(&area, 110.0, 30.0) && !holds(&area, 50.0, 70.0) && !holds(&area, 9.0, 30.0));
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
    fn a_view_is_kept_on_its_display() {
        let asked = Area { x: -10.0, y: 900.0, width: 100.0, height: 200.0 };
        assert_eq!(inside(asked, 1512.0, 982.0), Some(Area { x: 0.0, y: 900.0, width: 90.0, height: 82.0 }));
        assert_eq!(inside(Area { x: 2000.0, y: 0.0, width: 10.0, height: 10.0 }, 1512.0, 982.0), None);
    }
}
