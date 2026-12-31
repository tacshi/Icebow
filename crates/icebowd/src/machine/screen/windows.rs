use std::{
    collections::HashMap,
    ffi::c_void,
    mem::{size_of, size_of_val},
    ptr::{null, null_mut},
    sync::{
        Mutex,
        atomic::{AtomicU8, Ordering},
    },
    thread::sleep,
    time::{Duration, Instant},
};

use super::{
    Asking, LookOutcome, MAX_CLIPBOARD_BYTES, PROMPT_CACHE_TTL, hash_frame, holds, inside,
    windows_ipc::{HelperRequest, HelperResponse},
    windows_service,
};
use anyhow::{Result, anyhow, bail};
use icebow_proto::{
    Area, Bytes, ClipboardContent, Display, Edge, Key, KeyModifiers, MouseButton, Picture, PointerPhase, Prompt,
};
use jpeg_encoder::{ColorType, Encoder};
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, GlobalFree, HWND, INVALID_HANDLE_VALUE, LPARAM, POINT, RECT},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CAPTUREBLT, COLORONCOLOR, CreateCompatibleDC, CreateDIBSection,
                DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GdiFlush, GetDC, GetMonitorInfoW,
                HALFTONE, HDC, HMONITOR, MONITORINFO, ReleaseDC, SRCCOPY, SelectObject, SetBrushOrgEx,
                SetStretchBltMode, StretchBlt,
            },
        },
        Security::{
            GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
            TokenIntegrityLevel,
        },
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
                IsClipboardFormatAvailable, OpenClipboard, SetClipboardData,
            },
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
            },
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
            Ole::CF_UNICODETEXT,
            RemoteDesktop::{
                ProcessIdToSessionId, WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_PROCESS_INFOW,
                WTS_SESSIONSTATE_LOCK, WTSEnumerateProcessesW, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW,
                WTSSessionInfoEx,
            },
            StationsAndDesktops::{
                CloseDesktop, DESKTOP_CREATEWINDOW, DESKTOP_ENUMERATE, DESKTOP_HOOKCONTROL, DESKTOP_JOURNALPLAYBACK,
                DESKTOP_READOBJECTS, DESKTOP_SWITCHDESKTOP, DESKTOP_WRITEOBJECTS, GetProcessWindowStation,
                GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop, SetThreadDesktop, UOI_FLAGS, UOI_NAME,
                USEROBJECTFLAGS,
            },
            Threading::{
                GetCurrentProcessId, GetCurrentThreadId, OpenProcess, OpenProcessToken,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
            Input::KeyboardAndMouse::{
                INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
                KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
                MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
                MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT,
                MapVirtualKeyW, SendInput, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
                VK_HOME, VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB,
                VK_UP,
            },
            WindowsAndMessaging::{
                EnumWindows, FindWindowExW, GetClassNameW, GetForegroundWindow, GetSystemMetrics, GetWindowRect,
                GetWindowThreadProcessId, IsIconic, IsWindowVisible, MONITORINFOF_PRIMARY, SM_CXVIRTUALSCREEN,
                SM_CYVIRTUALSCREEN, SM_SWAPBUTTON, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SetCursorPos, WSF_VISIBLE,
                WindowFromPoint,
            },
        },
    },
    core::BOOL,
};

const APART: &str = "Icebow\u{2019}s host on that computer runs apart from its screen, as a service does. Start \
    Icebow at the computer, and its host sees the screen.";
const LOCKED: &str = "That computer is locked. Allow \u{201c}Admin & UAC prompts\u{201d} in Icebow\u{2019}s \
    Settings \u{2192} Permissions at that computer to see and unlock it from here.";
const KEPT: &str = "Windows is asking something on its secure desktop (UAC). Allow \u{201c}Admin & UAC \
    prompts\u{201d} in Icebow\u{2019}s Settings \u{2192} Permissions at that computer to see and answer it from here.";
const ABOVE: &str = "That window runs as administrator. Allow \u{201c}Admin & UAC prompts\u{201d} in \
    Icebow\u{2019}s Settings \u{2192} Permissions at that computer to control it from here.";
const NOT_TAKEN: &str = "Windows gave no picture of that computer\u{2019}s screen.";
const NOT_MOVED: &str = "Windows kept that from the computer\u{2019}s mouse and keyboard.";

const REST: Duration = Duration::from_millis(15);
const HOLD: Duration = Duration::from_millis(12);
const CLICK_GAP: Duration = Duration::from_millis(25);
const PASTE_SETTLE: Duration = Duration::from_millis(15);
const QUALITY: u8 = 70;
const FAST_QUALITY_CUTOFF: u8 = 60;
const NARROWEST: u32 = 64;
const WIDEST: u32 = 4096;

static HELD_BUTTONS: AtomicU8 = AtomicU8::new(0);
static HELPER_HELD_BUTTONS: AtomicU8 = AtomicU8::new(0);
static PROMPT_CACHE: Mutex<Option<(Instant, Option<Prompt>)>> = Mutex::new(None);

/// Executables that host Windows permission, consent, credential, or SmartScreen dialogs.
const ASKERS: [&str; 5] =
    ["consent.exe", "credentialuibroker.exe", "creddialoghost.exe", "smartscreen.exe", "chxsmartscreen.exe"];
/// Window classes dedicated to Windows UAC / credential / XAML consent prompts.
const ASKER_CLASSES: [&str; 1] = ["Credential Dialog Xaml Host"];
const APPLICATION_FRAME_HOST: &str = "applicationframehost.exe";
const UAC_CONSENT: &str = "consent.exe";
const MIN_PROMPT_WIDTH: i32 = 120;
const MIN_PROMPT_HEIGHT: i32 = 60;

/// A display, where it lies on the desktop that spans them all, in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Monitor {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    main: bool,
}

impl Monitor {
    fn whole(&self) -> Area {
        Area { x: 0.0, y: 0.0, width: f64::from(self.width), height: f64::from(self.height) }
    }

    fn described(&self) -> Display {
        Display { width: f64::from(self.width), height: f64::from(self.height), main: self.main }
    }
}

/// While held, this thread counts the screen in its pixels, each display at its own scale, as the
/// picture is taken and the mouse is moved in them.
struct Pixels(DPI_AWARENESS_CONTEXT);

impl Pixels {
    fn counted() -> Pixels {
        Pixels(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for Pixels {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

/// Whether this host runs where the person at the computer sees, and not apart from it, as a
/// service or a program started over SSH does.
pub(super) fn shown() -> bool {
    let mut flags = USEROBJECTFLAGS::default();
    let read = unsafe {
        GetUserObjectInformationW(
            GetProcessWindowStation(),
            UOI_FLAGS,
            (&raw mut flags).cast(),
            size_of::<USEROBJECTFLAGS>() as u32,
            null_mut(),
        )
    };
    read != 0 && flags.dwFlags & WSF_VISIBLE as u32 != 0
}

pub(super) fn locked() -> bool {
    let mut info: *mut WTSINFOEXW = null_mut();
    let mut bytes = 0;
    let read = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            (&raw mut info).cast(),
            &mut bytes,
        )
    };
    if read == 0 || info.is_null() {
        return false;
    }
    let locked = if (bytes as usize) >= size_of::<WTSINFOEXW>() {
        unsafe { (*info).Level == 1 && (*info).Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK as i32 }
    } else {
        false
    };
    unsafe { WTSFreeMemory(info.cast()) };
    locked
}

fn name(object: *mut c_void) -> Option<Vec<u16>> {
    let mut name = [0u16; 256];
    let read = unsafe {
        GetUserObjectInformationW(object, UOI_NAME, name.as_mut_ptr().cast(), size_of_val(&name) as u32, null_mut())
    };
    (read != 0).then(|| name.iter().copied().take_while(|&unit| unit != 0).collect())
}

/// Whether the person at the computer sees the desktop this host's programs are on, and not one
/// Windows keeps apart, as it does to ask to allow a change.
fn sees_ours() -> bool {
    let seen = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) };
    if seen.is_null() {
        return false;
    }
    let seen_name = name(seen);
    unsafe { CloseDesktop(seen) };
    seen_name.is_some() && seen_name == name(unsafe { GetThreadDesktop(GetCurrentThreadId()) })
}

/// Refuses what Windows keeps for a person at the computer: its lock screen, and the screen of its
/// own where it asks to allow a change.
fn reachable() -> Result<()> {
    if !shown() {
        bail!(APART)
    }
    if locked() {
        bail!(LOCKED)
    }
    if !sees_ours() {
        bail!(KEPT)
    }
    Ok(())
}

/// Tells Windows that a person uses the computer, through Icebow: its displays come on, and it does
/// not sleep or lock for want of use while they look at it.
fn wake() {
    drop(send(&[mouse(MOUSEEVENTF_MOVE)]));
}

/// The displays, the main one first.
fn displays() -> Vec<Monitor> {
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, found: LPARAM) -> BOOL {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if unsafe { GetMonitorInfoW(monitor, &mut info) } != 0 {
            let RECT { left, top, right, bottom } = info.rcMonitor;
            let main = info.dwFlags & MONITORINFOF_PRIMARY != 0;
            let found = unsafe { &mut *(found as *mut Vec<Monitor>) };
            found.push(Monitor { left, top, width: right - left, height: bottom - top, main });
        }
        1
    }
    let mut found: Vec<Monitor> = Vec::new();
    unsafe { EnumDisplayMonitors(null_mut(), null(), Some(each), (&raw mut found) as LPARAM) };
    found.sort_by_key(|monitor| !monitor.main);
    found
}

/// The view widened to whole pixels, as the screen is taken in them.
fn in_pixels(view: Area) -> Area {
    let (x, y) = (view.x.floor(), view.y.floor());
    Area { x, y, width: (view.x + view.width).ceil() - x, height: (view.y + view.height).ceil() - y }
}

fn clipboard_seq() -> Option<u64> {
    Some(u64::from(unsafe { GetClipboardSequenceNumber() }))
}

fn cached_prompt(monitors: &[Monitor]) -> Option<Prompt> {
    let now = Instant::now();
    if let Ok(guard) = PROMPT_CACHE.lock()
        && let Some((at, prompt)) = *guard
        && now.saturating_duration_since(at) < PROMPT_CACHE_TTL
    {
        return prompt;
    }
    let prompt = found_prompt_on(monitors).filter(|found| !found.fullscreen).map(|found| found.prompt);
    if let Ok(mut guard) = PROMPT_CACHE.lock() {
        *guard = Some((now, prompt));
    }
    prompt
}

/// Manages attaching the Session-N `SYSTEM` worker thread to whichever desktop (`Default` or
/// `Winlogon`) currently owns user input.
#[derive(Default)]
struct DesktopAttachment {
    owned: Option<*mut c_void>,
}

impl DesktopAttachment {
    fn open_input() -> Option<*mut c_void> {
        let access = DESKTOP_READOBJECTS
            | DESKTOP_WRITEOBJECTS
            | DESKTOP_CREATEWINDOW
            | DESKTOP_HOOKCONTROL
            | DESKTOP_JOURNALPLAYBACK
            | DESKTOP_ENUMERATE
            | DESKTOP_SWITCHDESKTOP;
        let desktop = unsafe { OpenInputDesktop(0, 0, access) };
        if !desktop.is_null() {
            return Some(desktop);
        }
        const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
        let fallback = unsafe { OpenInputDesktop(0, 0, MAXIMUM_ALLOWED) };
        (!fallback.is_null()).then_some(fallback)
    }

    fn attach_input(&mut self) -> Result<()> {
        let Some(input) = Self::open_input() else {
            bail!("OpenInputDesktop failed: {}", std::io::Error::last_os_error());
        };
        let input_name = name(input);
        let current_name = name(unsafe { GetThreadDesktop(GetCurrentThreadId()) });
        if input_name.is_some() && input_name == current_name {
            unsafe { CloseDesktop(input) };
            return Ok(());
        }
        if unsafe { SetThreadDesktop(input) } == 0 {
            let err = std::io::Error::last_os_error();
            unsafe { CloseDesktop(input) };
            bail!("SetThreadDesktop failed: {err}");
        }
        if let Some(prev) = self.owned.replace(input) {
            unsafe { CloseDesktop(prev) };
        }
        Ok(())
    }

    fn force_reattach_input(&mut self) -> Result<()> {
        let Some(input) = Self::open_input() else {
            bail!("OpenInputDesktop failed: {}", std::io::Error::last_os_error());
        };
        if unsafe { SetThreadDesktop(input) } == 0 {
            let err = std::io::Error::last_os_error();
            unsafe { CloseDesktop(input) };
            bail!("SetThreadDesktop failed: {err}");
        }
        if let Some(prev) = self.owned.replace(input) {
            unsafe { CloseDesktop(prev) };
        }
        Ok(())
    }
}

impl Drop for DesktopAttachment {
    fn drop(&mut self) {
        if let Some(desktop) = self.owned.take() {
            unsafe { CloseDesktop(desktop) };
        }
    }
}

fn forward_ok(req: &HelperRequest, fallback_err: &str) -> Result<()> {
    match windows_service::call(req) {
        Ok(HelperResponse::Ok) => Ok(()),
        Ok(HelperResponse::Error(msg)) => bail!("{msg}"),
        Ok(_) => bail!("Unexpected response from Icebow Screen Service."),
        Err(_) => bail!("{fallback_err}"),
    }
}

fn look_via_helper(
    display: usize,
    view: Option<Area>,
    width: u32,
    since: Option<u64>,
    quality: Option<u8>,
    fallback_err: &str,
) -> Result<LookOutcome> {
    let req = HelperRequest::Look { display, view, width, since, quality };
    match windows_service::call(&req) {
        Ok(HelperResponse::Picture(picture)) => Ok(LookOutcome::Picture(*picture)),
        Ok(HelperResponse::Unchanged { clipboard_seq }) => Ok(LookOutcome::Unchanged { clipboard_seq }),
        Ok(HelperResponse::Error(msg)) => bail!("{msg}"),
        Ok(_) => bail!("Unexpected response from Icebow Screen Service."),
        Err(_) => bail!("{fallback_err}"),
    }
}

fn look_here(
    display: usize,
    view: Option<Area>,
    width: u32,
    since: Option<u64>,
    quality: Option<u8>,
    is_locked: bool,
    desktop: Option<&mut DesktopAttachment>,
) -> Result<LookOutcome> {
    wake();
    let all = displays();
    let Some(&monitor) = all.get(display).or(all.first()) else { bail!("This computer shows no display.") };
    let display = if display < all.len() { display } else { 0 };
    let whole = monitor.whole();
    let view = in_pixels(view.and_then(|view| inside(view, whole.width, whole.height)).unwrap_or(whole));
    let (taken_width, taken_height) = (view.width as u32, view.height as u32);
    if taken_width == 0 || taken_height == 0 {
        bail!(NOT_TAKEN)
    }
    let width = width.clamp(NARROWEST, WIDEST).min(taken_width);
    let height = (u64::from(taken_height) * u64::from(width) / u64::from(taken_width)).max(1) as u32;
    let quality = quality.map_or(QUALITY, |q| q.clamp(40, 90));
    let fast = quality < FAST_QUALITY_CUTOFF;
    let from = Area { x: f64::from(monitor.left) + view.x, y: f64::from(monitor.top) + view.y, ..view };
    let bgra = match take(from, width, height, fast) {
        Some(bgra) => bgra,
        None => {
            if let Some(guard) = desktop
                && guard.force_reattach_input().is_ok()
                && let Some(retry) = take(from, width, height, fast)
            {
                retry
            } else {
                bail!(NOT_TAKEN)
            }
        }
    };
    let hash = hash_frame(&bgra, display, view, width, height);
    let clip_seq = if is_locked { None } else { clipboard_seq() };
    if since == Some(hash) {
        return Ok(LookOutcome::Unchanged { clipboard_seq: clip_seq });
    }
    Ok(LookOutcome::Picture(Picture {
        displays: all.iter().map(Monitor::described).collect(),
        display,
        view,
        jpeg: Bytes(jpeg(&bgra, width, height, quality)?),
        width,
        height,
        locked: is_locked,
        prompt: if is_locked { None } else { cached_prompt(&all) },
        hash: Some(hash),
        clipboard_seq: clip_seq,
        os: Some("windows".into()),
        bar: bar_edge(&all),
    }))
}

pub(super) fn look(
    display: usize,
    view: Option<Area>,
    width: u32,
    since: Option<u64>,
    quality: Option<u8>,
) -> Result<LookOutcome> {
    if !shown() {
        bail!(APART)
    }
    let is_locked = locked();
    if is_locked || !sees_ours() {
        let fallback = if is_locked { LOCKED } else { KEPT };
        return look_via_helper(display, view, width, since, quality, fallback);
    }
    let _pixels = Pixels::counted();
    look_here(display, view, width, since, quality, false, None)
}

/// The pixels of `from` on the desktop, made `width` by `height`, four bytes each (blue, green, red
/// and one unused), from the top row down.
fn take(from: Area, width: u32, height: u32, fast: bool) -> Option<Vec<u8>> {
    let header = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width as i32,
        biHeight: -(height as i32),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..Default::default()
    };
    let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
    unsafe {
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return None;
        }
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let memory = CreateCompatibleDC(screen);
        let mut taken = None;
        if !bitmap.is_null() && !bits.is_null() && !memory.is_null() {
            let before = SelectObject(memory, bitmap);
            SetStretchBltMode(memory, if fast { COLORONCOLOR } else { HALFTONE });
            if !fast {
                SetBrushOrgEx(memory, 0, 0, null_mut());
            }
            let (x, y) = (from.x as i32, from.y as i32);
            let (from_width, from_height) = (from.width as i32, from.height as i32);
            let (to_width, to_height) = (width as i32, height as i32);
            let copy = SRCCOPY | CAPTUREBLT;
            if StretchBlt(memory, 0, 0, to_width, to_height, screen, x, y, from_width, from_height, copy) != 0 {
                GdiFlush();
                if let Some(size) = (width as usize).checked_mul(height as usize).and_then(|n| n.checked_mul(4))
                    && size > 0
                {
                    taken = Some(std::slice::from_raw_parts(bits.cast::<u8>(), size).to_vec());
                }
            }
            SelectObject(memory, before);
        }
        if !memory.is_null() {
            DeleteDC(memory);
        }
        if !bitmap.is_null() {
            DeleteObject(bitmap);
        }
        ReleaseDC(null_mut(), screen);
        taken
    }
}

fn jpeg(bgra: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>> {
    let mut jpeg = Vec::new();
    Encoder::new(&mut jpeg, quality)
        .encode(bgra, u16::try_from(width)?, u16::try_from(height)?, ColorType::Bgra)
        .map_err(|why| anyhow!("The picture could not be made a JPEG: {why}"))?;
    Ok(jpeg)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct FoundPrompt {
    prompt: Prompt,
    at_computer: bool,
    /// True when the matched window covers nearly the entire display (e.g., the UAC dimmed
    /// backdrop on `Winlogon`), so we still detect a prompt without zooming awkwardly on it.
    fullscreen: bool,
    /// True when matched by an explicit consent/credential dialog window class.
    class_match: bool,
}

fn executable_name(path_or_name: &str) -> &str {
    path_or_name.rsplit(['\\', '/']).next().unwrap_or(path_or_name)
}

fn is_asker_executable(path_or_name: &str) -> bool {
    let exe = executable_name(path_or_name);
    ASKERS.iter().any(|asker| exe.eq_ignore_ascii_case(asker))
}

fn is_asker_class(class: &str) -> bool {
    ASKER_CLASSES.iter().any(|asker| class.eq_ignore_ascii_case(asker))
}

fn wide_slice_to_string(slice: &[u16]) -> String {
    let len = slice.iter().position(|&unit| unit == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..len])
}

unsafe fn wide_ptr_to_string(ptr: *const u16) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut len = 0usize;
    while len < 4096 && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    Some(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) }))
}

fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    let hr = unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&raw mut cloaked).cast(), size_of::<u32>() as u32)
    };
    hr == 0 && cloaked != 0
}

fn window_class(hwnd: HWND) -> Option<String> {
    let mut buffer = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
    (len > 0).then(|| String::from_utf16_lossy(&buffer[..len as usize]))
}

fn snapshot_processes() -> HashMap<u32, String> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
        return HashMap::new();
    }
    let mut processes = HashMap::new();
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    if unsafe { Process32FirstW(snapshot, &mut entry) } != 0 {
        loop {
            processes.insert(entry.th32ProcessID, wide_slice_to_string(&entry.szExeFile));
            if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe { CloseHandle(snapshot) };
    processes
}

fn process_name(pid: u32, fallback: &mut Option<HashMap<u32, String>>) -> Option<String> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if !process.is_null() {
        let mut buffer = [0u16; 1024];
        let mut len = buffer.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut len) };
        unsafe { CloseHandle(process) };
        if ok != 0 && len > 0 {
            return Some(String::from_utf16_lossy(&buffer[..len as usize]));
        }
    }
    fallback.get_or_insert_with(snapshot_processes).get(&pid).cloned()
}

fn core_window(frame: HWND) -> Option<HWND> {
    let class: Vec<u16> = "Windows.UI.Core.CoreWindow\0".encode_utf16().collect();
    let child = unsafe { FindWindowExW(frame, null_mut(), class.as_ptr(), null()) };
    (!child.is_null()).then_some(child)
}

/// Whether `exe_name` is currently running in this process's WTS session (used to distinguish a
/// Secure Desktop UAC prompt from a screensaver or Ctrl+Alt+Del when `!sees_ours()`).
fn process_in_own_session(exe_name: &str) -> bool {
    let mut own_session = 0u32;
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut own_session) } == 0 {
        return false;
    }
    let mut processes: *mut WTS_PROCESS_INFOW = null_mut();
    let mut count = 0u32;
    if unsafe { WTSEnumerateProcessesW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut processes, &mut count) } != 0
        && !processes.is_null()
    {
        let found = unsafe { std::slice::from_raw_parts(processes, count as usize) }.iter().any(|info| {
            info.SessionId == own_session
                && unsafe { wide_ptr_to_string(info.pProcessName) }
                    .is_some_and(|name| executable_name(&name).eq_ignore_ascii_case(exe_name))
        });
        unsafe { WTSFreeMemory(processes.cast()) };
        return found;
    }
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
        return false;
    }
    let mut found = false;
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    if unsafe { Process32FirstW(snapshot, &mut entry) } != 0 {
        loop {
            if wide_slice_to_string(&entry.szExeFile).eq_ignore_ascii_case(exe_name) {
                let mut session = 0u32;
                if unsafe { ProcessIdToSessionId(entry.th32ProcessID, &mut session) } != 0 && session == own_session {
                    found = true;
                    break;
                }
            }
            if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe { CloseHandle(snapshot) };
    found
}

fn prompt_on_monitors(rect: RECT, monitors: &[Monitor]) -> Option<Prompt> {
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width < MIN_PROMPT_WIDTH || height < MIN_PROMPT_HEIGHT {
        return None;
    }
    let middle = (f64::from(rect.left) + f64::from(width) / 2.0, f64::from(rect.top) + f64::from(height) / 2.0);
    let on = monitors.iter().position(|monitor| {
        let bounds = Area {
            x: f64::from(monitor.left),
            y: f64::from(monitor.top),
            width: f64::from(monitor.width),
            height: f64::from(monitor.height),
        };
        holds(&bounds, middle.0, middle.1)
    })?;
    let monitor = monitors[on];
    Some(Prompt {
        display: on,
        area: Area {
            x: f64::from(rect.left - monitor.left),
            y: f64::from(rect.top - monitor.top),
            width: f64::from(width),
            height: f64::from(height),
        },
        window: None,
    })
}

/// The edge of `monitor` the taskbar lies along, from where its window is, shown or hidden.
fn edge_along(bar: RECT, monitor: &Monitor) -> Edge {
    let (width, height) = (bar.right - bar.left, bar.bottom - bar.top);
    // Compared from the middles, doubled: a hidden taskbar lies mostly past its edge.
    if width >= height {
        if bar.top + bar.bottom < 2 * monitor.top + monitor.height { Edge::Top } else { Edge::Bottom }
    } else if bar.left + bar.right < 2 * monitor.left + monitor.width {
        Edge::Left
    } else {
        Edge::Right
    }
}

fn bar_edge(monitors: &[Monitor]) -> Option<Edge> {
    let class: Vec<u16> = "Shell_TrayWnd\0".encode_utf16().collect();
    let bar = unsafe { FindWindowExW(null_mut(), null_mut(), class.as_ptr(), null()) };
    let mut rect = RECT::default();
    if bar.is_null() || unsafe { GetWindowRect(bar, &mut rect) } == 0 {
        return None;
    }
    monitors.iter().find(|monitor| monitor.main).map(|monitor| edge_along(rect, monitor))
}

fn is_asker_window(hwnd: HWND, fallback: &mut Option<HashMap<u32, String>>) -> Option<(bool, bool)> {
    if window_class(hwnd).is_some_and(|class| is_asker_class(&class)) {
        return Some((kept(hwnd), true));
    }
    let mut pid = 0u32;
    if unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } == 0 || pid == 0 {
        return None;
    }
    let exe = process_name(pid, fallback)?;
    if is_asker_executable(&exe) {
        return Some((kept(hwnd), false));
    }
    if executable_name(&exe).eq_ignore_ascii_case(APPLICATION_FRAME_HOST) {
        let child = core_window(hwnd)?;
        let mut child_pid = 0u32;
        if unsafe { GetWindowThreadProcessId(child, &mut child_pid) } == 0 || child_pid == 0 {
            return None;
        }
        let child_exe = process_name(child_pid, fallback)?;
        if is_asker_executable(&child_exe) {
            return Some((kept(hwnd) || kept(child), false));
        }
    }
    None
}

fn is_nearly_fullscreen(prompt: &Prompt, monitors: &[Monitor]) -> bool {
    let Some(monitor) = monitors.get(prompt.display) else {
        return false;
    };
    let monitor_area = f64::from(monitor.width).max(1.0) * f64::from(monitor.height).max(1.0);
    let prompt_area = prompt.area.width.max(0.0) * prompt.area.height.max(0.0);
    prompt_area / monitor_area >= 0.85
}

fn pick_best_prompt(candidates: &[FoundPrompt]) -> Option<FoundPrompt> {
    candidates
        .iter()
        .copied()
        .find(|c| !c.fullscreen && c.class_match)
        .or_else(|| candidates.iter().copied().find(|c| !c.fullscreen))
        .or_else(|| candidates.first().copied())
}

fn found_prompt_on(monitors: &[Monitor]) -> Option<FoundPrompt> {
    struct Search<'a> {
        monitors: &'a [Monitor],
        fallback: Option<HashMap<u32, String>>,
        candidates: Vec<FoundPrompt>,
    }
    unsafe extern "system" fn each(hwnd: HWND, param: LPARAM) -> BOOL {
        if unsafe { IsWindowVisible(hwnd) } == 0 || unsafe { IsIconic(hwnd) } != 0 || is_cloaked(hwnd) {
            return 1;
        }
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            return 1;
        }
        let search = unsafe { &mut *(param as *mut Search<'_>) };
        let Some(prompt) = prompt_on_monitors(rect, search.monitors) else {
            return 1;
        };
        if let Some((at_computer, class_match)) = is_asker_window(hwnd, &mut search.fallback) {
            let fullscreen = is_nearly_fullscreen(&prompt, search.monitors);
            let prompt = Prompt { window: Some(hwnd as usize as u64), ..prompt };
            search.candidates.push(FoundPrompt { prompt, at_computer, fullscreen, class_match });
            if !fullscreen && class_match {
                return 0;
            }
        }
        1
    }
    if monitors.is_empty() {
        return None;
    }
    let mut search = Search { monitors, fallback: None, candidates: Vec::new() };
    unsafe { EnumWindows(Some(each), (&raw mut search) as LPARAM) };
    pick_best_prompt(&search.candidates)
}

/// Whether Windows is currently showing a system permission, consent, credential, or SmartScreen
/// prompt, and whether Windows keeps it for a person at the computer (Secure Desktop UAC or
/// elevated/protected prompts when the Icebow Screen Service is not installed).
pub(super) fn asking() -> Asking {
    if !shown() || locked() {
        return Asking::No;
    }
    if !sees_ours() {
        if !process_in_own_session(UAC_CONSENT) {
            return Asking::No;
        }
        return if windows_service::available() { Asking::Remote } else { Asking::AtComputer };
    }
    let _pixels = Pixels::counted();
    let monitors = displays();
    match found_prompt_on(&monitors) {
        Some(found) if found.at_computer => {
            if windows_service::available() {
                Asking::Remote
            } else {
                Asking::AtComputer
            }
        }
        Some(_) => Asking::Remote,
        None => Asking::No,
    }
}

/// The integrity level the process `id` runs at, if Windows tells it: the higher it is, the fewer
/// programs may act in its windows.
fn level(id: u32) -> Option<u32> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id) };
    if process.is_null() {
        return None;
    }
    let mut token = null_mut();
    let opened = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) };
    unsafe { CloseHandle(process) };
    if opened == 0 {
        return None;
    }
    let mut label = [0u64; 16];
    let size = size_of_val(&label) as u32;
    let read = unsafe { GetTokenInformation(token, TokenIntegrityLevel, label.as_mut_ptr().cast(), size, &mut 0) };
    unsafe { CloseHandle(token) };
    if read == 0 {
        return None;
    }
    unsafe {
        let sid = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        if sid.is_null() {
            return None;
        }
        let count_ptr = GetSidSubAuthorityCount(sid);
        if count_ptr.is_null() {
            return None;
        }
        let last = u32::from((*count_ptr).checked_sub(1)?);
        let auth_ptr = GetSidSubAuthority(sid, last);
        if auth_ptr.is_null() {
            return None;
        }
        Some(*auth_ptr)
    }
}

/// Whether Windows keeps `window` from the host's mouse and keyboard, dropping what they do there
/// without a word: it does for a program at a higher integrity level than the host's, such as one
/// run as administrator, or its own prompt for a password. A program whose level Windows does not
/// tell is taken to be such a program.
fn kept(window: HWND) -> bool {
    let mut id = 0;
    if window.is_null() || unsafe { GetWindowThreadProcessId(window, &mut id) } == 0 {
        return false;
    }
    match (level(id), level(unsafe { GetCurrentProcessId() })) {
        (Some(theirs), Some(ours)) => theirs > ours,
        (None, Some(_)) => true,
        (_, None) => false,
    }
}

fn mouse(flags: u32) -> INPUT {
    mouse_with_data(flags, 0)
}

fn mouse_with_data(flags: u32, data: u32) -> INPUT {
    let mi = MOUSEINPUT { dx: 0, dy: 0, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: 0 };
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi } }
}

fn keyboard(key: VIRTUAL_KEY, scan: u16, flags: u32) -> INPUT {
    let ki = KEYBDINPUT { wVk: key, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }
}

fn send(inputs: &[INPUT]) -> Result<()> {
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        bail!(NOT_MOVED)
    }
    Ok(())
}

fn button_bit(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 1 << 0,
        MouseButton::Right => 1 << 1,
        MouseButton::Middle => 1 << 2,
    }
}

fn button_flags(button: MouseButton) -> (u32, u32) {
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    match (button, swapped) {
        (MouseButton::Left, false) | (MouseButton::Right, true) => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        (MouseButton::Right, false) | (MouseButton::Left, true) => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        (MouseButton::Middle, _) => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
    }
}

fn screen_point(display: usize, x: f64, y: f64) -> Result<POINT> {
    let Some(monitor) = displays().get(display).copied() else { bail!("That computer has no such display.") };
    if !holds(&monitor.whole(), x, y) {
        bail!("That is not on the computer\u{2019}s screen.")
    }
    Ok(POINT { x: monitor.left + x as i32, y: monitor.top + y as i32 })
}

fn absolute_virtual_move(at: POINT) -> INPUT {
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
    let norm = |coord: i32, origin: i32, span: i32| -> i32 {
        if span <= 1 {
            return 0;
        }
        (((f64::from(coord - origin) + 0.5) * 65536.0) / f64::from(span)).floor().clamp(0.0, 65535.0) as i32
    };
    let mi = MOUSEINPUT {
        dx: norm(at.x, vx, vw),
        dy: norm(at.y, vy, vh),
        mouseData: 0,
        dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        time: 0,
        dwExtraInfo: 0,
    };
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi } }
}

fn move_cursor(at: POINT, elevated: bool) -> Result<()> {
    if elevated {
        // On Winlogon (Secure Desktop), `SendInput` with absolute virtual coordinates reliably
        // positions the hardware cursor even when `SetCursorPos` is ignored.
        send(&[absolute_virtual_move(at)])?;
        let _ = unsafe { SetCursorPos(at.x, at.y) };
        return Ok(());
    }
    if unsafe { SetCursorPos(at.x, at.y) } == 0 {
        bail!(NOT_MOVED)
    }
    Ok(())
}

fn click_here(display: usize, x: f64, y: f64, button: MouseButton, clicks: u8, elevated: bool) -> Result<()> {
    let at = screen_point(display, x, y)?;
    wake();
    move_cursor(at, elevated)?;
    sleep(REST);
    let (down, up) = button_flags(button);
    let count = clicks.clamp(1, 3);
    for idx in 0..count {
        if idx > 0 {
            sleep(CLICK_GAP);
        }
        send(&[mouse(down)])?;
        sleep(HOLD);
        send(&[mouse(up)])?;
    }
    Ok(())
}

pub(super) fn click(display: usize, x: f64, y: f64, button: MouseButton, clicks: u8) -> Result<()> {
    if !shown() {
        bail!(APART)
    }
    let is_locked = locked();
    if is_locked || !sees_ours() {
        let fallback = if is_locked { LOCKED } else { KEPT };
        return forward_ok(&HelperRequest::Click { display, x, y, button, clicks }, fallback);
    }
    let _pixels = Pixels::counted();
    let at = screen_point(display, x, y)?;
    if kept(unsafe { WindowFromPoint(at) }) {
        return forward_ok(&HelperRequest::Click { display, x, y, button, clicks }, ABOVE);
    }
    click_here(display, x, y, button, clicks, false)
}

fn pointer_here(
    display: usize,
    x: f64,
    y: f64,
    phase: PointerPhase,
    button: MouseButton,
    elevated: bool,
) -> Result<()> {
    let at = screen_point(display, x, y)?;
    wake();
    move_cursor(at, elevated)?;
    let (down, up) = button_flags(button);
    let bit = button_bit(button);
    match phase {
        PointerPhase::Move => Ok(()),
        PointerPhase::Down => {
            sleep(Duration::from_millis(5));
            send(&[mouse(down)])?;
            HELD_BUTTONS.fetch_or(bit, Ordering::SeqCst);
            Ok(())
        }
        PointerPhase::Drag => send(&[mouse(MOUSEEVENTF_MOVE)]),
        PointerPhase::Up => {
            HELD_BUTTONS.fetch_and(!bit, Ordering::SeqCst);
            send(&[mouse(up)])
        }
    }
}

pub(super) fn pointer(display: usize, x: f64, y: f64, phase: PointerPhase, button: MouseButton) -> Result<()> {
    if !shown() {
        bail!(APART)
    }
    let bit = button_bit(button);
    let helper_held = HELPER_HELD_BUTTONS.load(Ordering::SeqCst) & bit != 0;
    let is_locked = locked();
    if is_locked || !sees_ours() || helper_held {
        let fallback = if is_locked {
            LOCKED
        } else if helper_held {
            ABOVE
        } else {
            KEPT
        };
        let res = forward_ok(&HelperRequest::Pointer { display, x, y, phase, button }, fallback);
        if res.is_ok() {
            match phase {
                PointerPhase::Down => {
                    HELPER_HELD_BUTTONS.fetch_or(bit, Ordering::SeqCst);
                }
                PointerPhase::Up => {
                    HELPER_HELD_BUTTONS.fetch_and(!bit, Ordering::SeqCst);
                }
                PointerPhase::Move | PointerPhase::Drag => {}
            }
        }
        return res;
    }
    let _pixels = Pixels::counted();
    let at = screen_point(display, x, y)?;
    if matches!(phase, PointerPhase::Down) && kept(unsafe { WindowFromPoint(at) }) {
        let res = forward_ok(&HelperRequest::Pointer { display, x, y, phase, button }, ABOVE);
        if res.is_ok() {
            HELPER_HELD_BUTTONS.fetch_or(bit, Ordering::SeqCst);
        }
        return res;
    }
    pointer_here(display, x, y, phase, button, false)
}

fn release_pointers_here() -> Result<()> {
    let held = HELD_BUTTONS.swap(0, Ordering::SeqCst);
    if held == 0 {
        return Ok(());
    }
    for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
        if held & button_bit(button) != 0 {
            let (_, up) = button_flags(button);
            let _ = send(&[mouse(up)]);
        }
    }
    Ok(())
}

pub(super) fn release_pointers() -> Result<()> {
    let _ = release_pointers_here();
    if HELPER_HELD_BUTTONS.swap(0, Ordering::SeqCst) != 0 {
        let _ = windows_service::call(&HelperRequest::ReleasePointers);
    }
    Ok(())
}

fn wheel_delta(points: f64) -> i32 {
    // NSH reports wheel notches as 3 lines * 16pt = 48pt; 48 * 2.5 = 120 (exact Win32 WHEEL_DELTA).
    (points * 2.5).round().clamp(-3600.0, 3600.0) as i32
}

fn scroll_here(display: usize, x: f64, y: f64, dx: f64, dy: f64, elevated: bool) -> Result<()> {
    let at = screen_point(display, x, y)?;
    wake();
    move_cursor(at, elevated)?;
    let mut events = Vec::with_capacity(2);
    // Positive `dy` scrolls down in DOM/NSH coordinates, which is negative in Win32 MOUSEEVENTF_WHEEL.
    let v = wheel_delta(-dy);
    if v != 0 {
        events.push(mouse_with_data(MOUSEEVENTF_WHEEL, v as u32));
    }
    // Positive `dx` scrolls right in both DOM/NSH and Win32 MOUSEEVENTF_HWHEEL.
    let h = wheel_delta(dx);
    if h != 0 {
        events.push(mouse_with_data(MOUSEEVENTF_HWHEEL, h as u32));
    }
    send(&events)
}

pub(super) fn scroll(display: usize, x: f64, y: f64, dx: f64, dy: f64) -> Result<()> {
    if !shown() {
        bail!(APART)
    }
    let is_locked = locked();
    if is_locked || !sees_ours() {
        let fallback = if is_locked { LOCKED } else { KEPT };
        return forward_ok(&HelperRequest::Scroll { display, x, y, dx, dy }, fallback);
    }
    let _pixels = Pixels::counted();
    let at = screen_point(display, x, y)?;
    if kept(unsafe { WindowFromPoint(at) }) {
        return forward_ok(&HelperRequest::Scroll { display, x, y, dx, dy }, ABOVE);
    }
    scroll_here(display, x, y, dx, dy, false)
}

/// The keys that type `text` as it is written, whatever the keyboard's layout or input method.
fn typed(text: &str) -> Vec<INPUT> {
    let key = |unit: u16, up: u32| keyboard(0, unit, KEYEVENTF_UNICODE | up);
    text.encode_utf16().flat_map(|unit| [key(unit, 0), key(unit, KEYEVENTF_KEYUP)]).collect()
}

/// Returns `Some(fallback_error)` when keyboard input must go through the SYSTEM helper.
fn keys_need_helper() -> Result<Option<&'static str>> {
    if !shown() {
        bail!(APART)
    }
    if locked() {
        return Ok(Some(LOCKED));
    }
    if !sees_ours() {
        return Ok(Some(KEPT));
    }
    if kept(unsafe { GetForegroundWindow() }) {
        return Ok(Some(ABOVE));
    }
    Ok(None)
}

fn type_text_here(text: &str) -> Result<()> {
    wake();
    send(&typed(text))
}

pub(super) fn type_text(text: &str) -> Result<()> {
    if let Some(fallback) = keys_need_helper()? {
        return forward_ok(&HelperRequest::Type { text: text.to_owned() }, fallback);
    }
    type_text_here(text)
}

/// The key for `key`, and whether it is one of the extended keys, as the arrows are.
fn key_for(key: Key) -> (VIRTUAL_KEY, bool) {
    match key {
        Key::Return => (VK_RETURN, false),
        Key::Tab => (VK_TAB, false),
        Key::Delete => (VK_BACK, false),
        Key::ForwardDelete => (VK_DELETE, true),
        Key::Escape => (VK_ESCAPE, false),
        Key::Left => (VK_LEFT, true),
        Key::Right => (VK_RIGHT, true),
        Key::Down => (VK_DOWN, true),
        Key::Up => (VK_UP, true),
        Key::Home => (VK_HOME, true),
        Key::End => (VK_END, true),
        Key::PageUp => (VK_PRIOR, true),
        Key::PageDown => (VK_NEXT, true),
        Key::Space => (VK_SPACE, false),
        Key::Meta => (VK_LWIN, true),
        Key::F1 => (0x70, false),
        Key::F2 => (0x71, false),
        Key::F3 => (0x72, false),
        Key::F4 => (0x73, false),
        Key::F5 => (0x74, false),
        Key::F6 => (0x75, false),
        Key::F7 => (0x76, false),
        Key::F8 => (0x77, false),
        Key::F9 => (0x78, false),
        Key::F10 => (0x79, false),
        Key::F11 => (0x7A, false),
        Key::F12 => (0x7B, false),
    }
}

fn modifier_vks(modifiers: KeyModifiers) -> Vec<VIRTUAL_KEY> {
    let mut mods = Vec::with_capacity(4);
    if modifiers.ctrl || modifiers.primary {
        mods.push(VK_CONTROL);
    }
    if modifiers.shift {
        mods.push(VK_SHIFT);
    }
    if modifiers.alt {
        mods.push(VK_MENU);
    }
    if modifiers.meta {
        mods.push(VK_LWIN);
    }
    mods
}

fn vk_input(vk: VIRTUAL_KEY, extended: bool, up: bool) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC) } as u16;
    let mut flags = if extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    keyboard(vk, scan, flags)
}

fn send_vk_chord(vk: VIRTUAL_KEY, extended: bool, modifiers: KeyModifiers) -> Result<()> {
    let mods = modifier_vks(modifiers);
    let mut events = Vec::with_capacity(mods.len() * 2 + 2);
    for &m in &mods {
        events.push(vk_input(m, false, false));
    }
    events.push(vk_input(vk, extended, false));
    events.push(vk_input(vk, extended, true));
    for &m in mods.iter().rev() {
        events.push(vk_input(m, false, true));
    }
    send(&events)
}

fn press_here(key: Key, modifiers: KeyModifiers) -> Result<()> {
    wake();
    let (vk, extended) = key_for(key);
    send_vk_chord(vk, extended, modifiers)
}

pub(super) fn press(key: Key, modifiers: KeyModifiers) -> Result<()> {
    if let Some(fallback) = keys_need_helper()? {
        return forward_ok(&HelperRequest::Press { key, modifiers }, fallback);
    }
    press_here(key, modifiers)
}

fn hotkey_vk(key: &str) -> Option<(VIRTUAL_KEY, bool)> {
    let mut chars = key.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    match ch {
        'a'..='z' | 'A'..='Z' => Some((ch.to_ascii_uppercase() as VIRTUAL_KEY, false)),
        '0'..='9' => Some((ch as VIRTUAL_KEY, false)),
        ' ' => Some((VK_SPACE, false)),
        '-' => Some((0xBD, false)),
        '_' => Some((0xBD, true)),
        '=' => Some((0xBB, false)),
        '+' => Some((0xBB, true)),
        '[' => Some((0xDB, false)),
        '{' => Some((0xDB, true)),
        ']' => Some((0xDD, false)),
        '}' => Some((0xDD, true)),
        ';' => Some((0xBA, false)),
        ':' => Some((0xBA, true)),
        '\'' => Some((0xDE, false)),
        '"' => Some((0xDE, true)),
        ',' => Some((0xBC, false)),
        '<' => Some((0xBC, true)),
        '.' => Some((0xBE, false)),
        '>' => Some((0xBE, true)),
        '/' => Some((0xBF, false)),
        '?' => Some((0xBF, true)),
        '\\' => Some((0xDC, false)),
        '|' => Some((0xDC, true)),
        '`' => Some((0xC0, false)),
        '~' => Some((0xC0, true)),
        _ => None,
    }
}

fn hotkey_here(key: &str, mut modifiers: KeyModifiers) -> Result<()> {
    wake();
    let Some((vk, needs_shift)) = hotkey_vk(key) else { bail!("That key shortcut is not supported.") };
    if needs_shift {
        modifiers.shift = true;
    }
    send_vk_chord(vk, false, modifiers)
}

pub(super) fn hotkey(key: &str, modifiers: KeyModifiers) -> Result<()> {
    if let Some(fallback) = keys_need_helper()? {
        return forward_ok(&HelperRequest::Hotkey { key: key.to_owned(), modifiers }, fallback);
    }
    hotkey_here(key, modifiers)
}

/// What `icebowd screen-helper` (Session N, `SYSTEM` + `TokenUIAccess = 1`) does with each
/// request the service hands it, keeping its thread on whichever desktop (`Default` or `Winlogon`)
/// holds user input.
pub(super) fn elevated_worker() -> impl FnMut(HelperRequest) -> HelperResponse {
    let mut desktop = DesktopAttachment::default();
    move |req| execute_elevated_request(req, &mut desktop)
}

fn execute_elevated_request(req: HelperRequest, desktop: &mut DesktopAttachment) -> HelperResponse {
    if let Err(why) = desktop.attach_input() {
        return HelperResponse::Error(format!("Could not attach to active Windows desktop: {why:#}"));
    }
    match req {
        HelperRequest::Ping => HelperResponse::Ok,
        HelperRequest::Asking => {
            if locked() {
                return HelperResponse::Asking { state: Asking::No.as_u8() };
            }
            let monitors = displays();
            let state = if found_prompt_on(&monitors).is_some() || process_in_own_session(UAC_CONSENT) {
                Asking::Remote
            } else {
                Asking::No
            };
            HelperResponse::Asking { state: state.as_u8() }
        }
        HelperRequest::Look { display, view, width, since, quality } => {
            let is_locked = locked();
            match look_here(display, view, width, since, quality, is_locked, Some(desktop)) {
                Ok(LookOutcome::Picture(picture)) => HelperResponse::Picture(Box::new(picture)),
                Ok(LookOutcome::Unchanged { clipboard_seq }) => HelperResponse::Unchanged { clipboard_seq },
                Err(why) => HelperResponse::Error(format!("{why:#}")),
            }
        }
        HelperRequest::Click { display, x, y, button, clicks } => {
            match click_here(display, x, y, button, clicks, true) {
                Ok(()) => HelperResponse::Ok,
                Err(why) => HelperResponse::Error(format!("{why:#}")),
            }
        }
        HelperRequest::Pointer { display, x, y, phase, button } => {
            match pointer_here(display, x, y, phase, button, true) {
                Ok(()) => HelperResponse::Ok,
                Err(why) => HelperResponse::Error(format!("{why:#}")),
            }
        }
        HelperRequest::Scroll { display, x, y, dx, dy } => match scroll_here(display, x, y, dx, dy, true) {
            Ok(()) => HelperResponse::Ok,
            Err(why) => HelperResponse::Error(format!("{why:#}")),
        },
        HelperRequest::Type { text } => match type_text_here(&text) {
            Ok(()) => HelperResponse::Ok,
            Err(why) => HelperResponse::Error(format!("{why:#}")),
        },
        HelperRequest::Press { key, modifiers } => match press_here(key, modifiers) {
            Ok(()) => HelperResponse::Ok,
            Err(why) => HelperResponse::Error(format!("{why:#}")),
        },
        HelperRequest::Hotkey { key, modifiers } => match hotkey_here(&key, modifiers) {
            Ok(()) => HelperResponse::Ok,
            Err(why) => HelperResponse::Error(format!("{why:#}")),
        },
        HelperRequest::ReleasePointers => match release_pointers_here() {
            Ok(()) => HelperResponse::Ok,
            Err(why) => HelperResponse::Error(format!("{why:#}")),
        },
    }
}

fn open_clipboard_retry() -> Result<()> {
    for _ in 0..10 {
        if unsafe { OpenClipboard(null_mut()) } != 0 {
            return Ok(());
        }
        sleep(Duration::from_millis(5));
    }
    bail!("Windows clipboard is busy right now.")
}

fn normalize_crlf_for_windows(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_cr = false;
    for ch in text.chars() {
        if ch == '\n' && !prev_cr {
            out.push('\r');
        }
        out.push(ch);
        prev_cr = ch == '\r';
    }
    out
}

pub(super) fn clipboard_get() -> Result<ClipboardContent> {
    reachable()?;
    let seq = clipboard_seq();
    if unsafe { IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT)) } == 0 {
        return Ok(ClipboardContent { text: None, seq });
    }
    open_clipboard_retry()?;
    let result = (|| -> Result<Option<String>> {
        let handle = unsafe { GetClipboardData(u32::from(CF_UNICODETEXT)) };
        if handle.is_null() {
            return Ok(None);
        }
        let max_units = (unsafe { GlobalSize(handle) } / 2).min(MAX_CLIPBOARD_BYTES / 2);
        if max_units == 0 {
            return Ok(None);
        }
        let ptr = unsafe { GlobalLock(handle) } as *const u16;
        if ptr.is_null() {
            return Ok(None);
        }
        let units = unsafe { std::slice::from_raw_parts(ptr, max_units) };
        let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        let text = String::from_utf16_lossy(&units[..len]).replace("\r\n", "\n");
        unsafe { GlobalUnlock(handle) };
        Ok(Some(text))
    })();
    unsafe { CloseClipboard() };
    Ok(ClipboardContent { text: result?, seq: clipboard_seq().or(seq) })
}

pub(super) fn clipboard_set(text: &str, paste: bool) -> Result<()> {
    reachable()?;
    if text.len() > MAX_CLIPBOARD_BYTES {
        bail!("Clipboard text is too large to share.")
    }
    let normalized = normalize_crlf_for_windows(text);
    let mut wide: Vec<u16> = normalized.encode_utf16().collect();
    wide.push(0);
    let byte_len = wide.len() * size_of::<u16>();
    open_clipboard_retry()?;
    let write_res = (|| -> Result<()> {
        if unsafe { EmptyClipboard() } == 0 {
            bail!("Could not clear Windows clipboard.")
        }
        let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_len) };
        if hmem.is_null() {
            bail!("Could not allocate Windows clipboard memory.")
        }
        let dst = unsafe { GlobalLock(hmem) } as *mut u16;
        if dst.is_null() {
            unsafe { GlobalFree(hmem) };
            bail!("Could not lock Windows clipboard memory.")
        }
        unsafe {
            std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
            GlobalUnlock(hmem);
            if SetClipboardData(u32::from(CF_UNICODETEXT), hmem).is_null() {
                GlobalFree(hmem);
                bail!("Could not write Windows clipboard.")
            }
        }
        Ok(())
    })();
    unsafe { CloseClipboard() };
    write_res?;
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
    fn a_view_is_taken_in_the_whole_pixels_it_touches() {
        let asked = Area { x: 527.4, y: 90.6, width: 458.2, height: 406.0 };
        assert_eq!(in_pixels(asked), Area { x: 527.0, y: 90.0, width: 459.0, height: 407.0 });
        let whole = Area { x: 0.0, y: 0.0, width: 2560.0, height: 1440.0 };
        assert_eq!(in_pixels(whole), whole);
    }

    #[test]
    fn text_is_typed_as_its_characters_whatever_the_keyboard() {
        let keys = typed("a\u{e9}\u{1f600}");
        let pressed: Vec<(u16, u16, u32)> = keys
            .iter()
            .map(|input| {
                assert_eq!(input.r#type, INPUT_KEYBOARD);
                let key = unsafe { input.Anonymous.ki };
                (key.wVk, key.wScan, key.dwFlags)
            })
            .collect();
        let (down, up) = (KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
        let expected = [0x61, 0xe9, 0xd83d, 0xde00].into_iter().flat_map(|unit| [(0, unit, down), (0, unit, up)]);
        assert_eq!(pressed, expected.collect::<Vec<_>>());
    }

    #[test]
    fn delete_is_the_key_that_takes_back_a_character_and_the_arrows_are_extended() {
        assert_eq!(key_for(Key::Delete), (VK_BACK, false));
        assert_eq!(key_for(Key::ForwardDelete), (VK_DELETE, true));
        assert_eq!(key_for(Key::Return), (VK_RETURN, false));
        assert_eq!(key_for(Key::Space), (VK_SPACE, false));
        assert!(
            [Key::Left, Key::Right, Key::Up, Key::Down, Key::Home, Key::End, Key::PageUp, Key::PageDown]
                .into_iter()
                .all(|key| key_for(key).1)
        );
    }

    #[test]
    fn primary_modifier_maps_to_control_on_windows_and_hotkeys_resolve_ascii() {
        assert_eq!(modifier_vks(KeyModifiers { primary: true, ..Default::default() }), vec![VK_CONTROL]);
        assert_eq!(
            modifier_vks(KeyModifiers { primary: true, shift: true, ..Default::default() }),
            vec![VK_CONTROL, VK_SHIFT]
        );
        assert_eq!(hotkey_vk("v"), Some((b'V' as u16, false)));
        assert_eq!(hotkey_vk("C"), Some((b'C' as u16, false)));
        assert_eq!(hotkey_vk("9"), Some((b'9' as u16, false)));
        assert_eq!(hotkey_vk("+"), Some((0xBB, true)));
        assert_eq!(hotkey_vk("?"), Some((0xBF, true)));
        assert_eq!(hotkey_vk("ab"), None);
        assert_eq!(key_for(Key::F5), (0x74, false));
        assert_eq!(key_for(Key::Meta), (VK_LWIN, true));
    }

    #[test]
    fn wheel_delta_clamps_and_crlf_normalizes_without_doubling() {
        assert_eq!(wheel_delta(48.0), 120);
        assert_eq!(wheel_delta(-48.0), -120);
        assert_eq!(wheel_delta(5000.0), 3600);
        assert_eq!(normalize_crlf_for_windows("a\nb\r\nc\n"), "a\r\nb\r\nc\r\n");
    }

    #[test]
    fn windows_prompt_hosts_and_classes_are_matched_case_insensitively() {
        assert!(is_asker_executable(r"C:\Windows\System32\consent.exe"));
        assert!(is_asker_executable(r"C:\Windows\System32\CredentialUIBroker.exe"));
        assert!(is_asker_executable(
            r"C:\Windows\SystemApps\microsoft.creddialoghost_cw5n1h2txyewy\CredDialogHost.exe"
        ));
        assert!(is_asker_executable("SmartScreen.EXE"));
        assert!(is_asker_executable("CHXSmartScreen.exe"));
        assert!(!is_asker_executable(r"C:\Windows\explorer.exe"));
        assert!(!is_asker_executable(r"C:\Windows\System32\notepad.exe"));
        assert!(is_asker_class("Credential Dialog Xaml Host"));
        assert!(is_asker_class("credential dialog xaml host"));
        assert!(!is_asker_class("#32770"));
    }

    #[test]
    fn prompt_bounds_map_to_the_monitor_containing_its_center_and_ignore_tiny_windows() {
        let monitors = [
            Monitor { left: 0, top: 0, width: 2560, height: 1440, main: true },
            Monitor { left: -1920, top: 100, width: 1920, height: 1080, main: false },
        ];
        let on_main = RECT { left: 1000, top: 400, right: 1460, bottom: 760 };
        assert_eq!(
            prompt_on_monitors(on_main, &monitors),
            Some(Prompt { display: 0, area: Area { x: 1000.0, y: 400.0, width: 460.0, height: 360.0 }, window: None })
        );
        let on_left = RECT { left: -1200, top: 300, right: -700, bottom: 620 };
        assert_eq!(
            prompt_on_monitors(on_left, &monitors),
            Some(Prompt { display: 1, area: Area { x: 720.0, y: 200.0, width: 500.0, height: 320.0 }, window: None })
        );
        let tiny = RECT { left: 100, top: 100, right: 180, bottom: 140 };
        assert_eq!(prompt_on_monitors(tiny, &monitors), None);
        let offscreen = RECT { left: 5000, top: 5000, right: 5400, bottom: 5300 };
        assert_eq!(prompt_on_monitors(offscreen, &monitors), None);
    }

    #[test]
    fn the_taskbar_is_found_on_its_edge_shown_or_hidden() {
        let monitor = Monitor { left: 0, top: 0, width: 3840, height: 2160, main: true };
        let edge = |left, top, right, bottom| edge_along(RECT { left, top, right, bottom }, &monitor);
        assert_eq!(edge(0, 2064, 3840, 2160), Edge::Bottom);
        assert_eq!(edge(0, 2158, 3840, 2254), Edge::Bottom);
        assert_eq!(edge(0, -94, 3840, 2), Edge::Top);
        assert_eq!(edge(-94, 0, 2, 2160), Edge::Left);
        assert_eq!(edge(3838, 0, 3934, 2160), Edge::Right);
    }

    #[test]
    fn best_prompt_prefers_dialog_card_over_fullscreen_uac_backdrop() {
        let monitors = [Monitor { left: 0, top: 0, width: 2560, height: 1440, main: true }];
        let backdrop =
            Prompt { display: 0, area: Area { x: 0.0, y: 0.0, width: 2560.0, height: 1440.0 }, window: None };
        let dialog =
            Prompt { display: 0, area: Area { x: 1050.0, y: 520.0, width: 460.0, height: 400.0 }, window: None };
        assert!(is_nearly_fullscreen(&backdrop, &monitors));
        assert!(!is_nearly_fullscreen(&dialog, &monitors));
        let candidates = [
            FoundPrompt { prompt: backdrop, at_computer: true, fullscreen: true, class_match: false },
            FoundPrompt { prompt: dialog, at_computer: true, fullscreen: false, class_match: true },
        ];
        assert_eq!(pick_best_prompt(&candidates), Some(candidates[1]));
    }
}
