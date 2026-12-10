use std::{
    collections::HashMap,
    ffi::c_void,
    mem::{size_of, size_of_val},
    ptr::{null, null_mut},
    thread::sleep,
    time::Duration,
};

use super::{Asking, holds, inside};
use alton_proto::{Area, Bytes, Display, Key, Picture, Prompt};
use anyhow::{Result, anyhow, bail};
use jpeg_encoder::{ColorType, Encoder};
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE, LPARAM, POINT, RECT},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
                DeleteDC, DeleteObject, EnumDisplayMonitors, GdiFlush, GetDC, GetMonitorInfoW, HALFTONE, HDC, HMONITOR,
                MONITORINFO, ReleaseDC, SRCCOPY, SelectObject, SetBrushOrgEx, SetStretchBltMode, StretchBlt,
            },
        },
        Security::{
            GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
            TokenIntegrityLevel,
        },
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
            },
            RemoteDesktop::{
                ProcessIdToSessionId, WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_PROCESS_INFOW,
                WTS_SESSIONSTATE_LOCK, WTSEnumerateProcessesW, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW,
                WTSSessionInfoEx,
            },
            StationsAndDesktops::{
                CloseDesktop, DESKTOP_READOBJECTS, GetProcessWindowStation, GetThreadDesktop,
                GetUserObjectInformationW, OpenInputDesktop, UOI_FLAGS, UOI_NAME, USEROBJECTFLAGS,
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
                KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
                MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEINPUT, MapVirtualKeyW, SendInput, VIRTUAL_KEY,
                VK_BACK, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_TAB, VK_UP,
            },
            WindowsAndMessaging::{
                EnumWindows, FindWindowExW, GetClassNameW, GetForegroundWindow, GetSystemMetrics, GetWindowRect,
                GetWindowThreadProcessId, IsIconic, IsWindowVisible, MONITORINFOF_PRIMARY, SM_SWAPBUTTON, SetCursorPos,
                WSF_VISIBLE, WindowFromPoint,
            },
        },
    },
    core::BOOL,
};

const APART: &str = "Alton\u{2019}s host on that computer runs apart from its screen, as a service does. Start \
    Alton at the computer, and its host sees the screen.";
const LOCKED: &str = "That computer is locked, and Windows lets only a person at it unlock it.";
const KEPT: &str = "Windows is asking something at that computer, on a screen it keeps for a person there: only \
    they can see it and answer.";
const ABOVE: &str = "Windows lets only a person at that computer use that window, as it does with its own \
    prompts for a password and with programs run as administrator.";
const NOT_TAKEN: &str = "Windows gave no picture of that computer\u{2019}s screen.";
const NOT_MOVED: &str = "Windows kept that from the computer\u{2019}s mouse and keyboard.";

const REST: Duration = Duration::from_millis(300);
const HOLD: Duration = Duration::from_millis(60);
const QUALITY: u8 = 70;
const NARROWEST: u32 = 64;
const WIDEST: u32 = 4096;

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

fn locked() -> bool {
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

/// Tells Windows that a person uses the computer, through Alton: its displays come on, and it does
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

pub(super) fn look(display: usize, view: Option<Area>, width: u32) -> Result<Picture> {
    let _pixels = Pixels::counted();
    reachable()?;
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
    let from = Area { x: f64::from(monitor.left) + view.x, y: f64::from(monitor.top) + view.y, ..view };
    let Some(bgra) = take(from, width, height) else { bail!(NOT_TAKEN) };
    Ok(Picture {
        displays: all.iter().map(Monitor::described).collect(),
        display,
        view,
        jpeg: Bytes(jpeg(&bgra, width, height)?),
        width,
        height,
        locked: false,
        prompt: found_prompt_on(&all).map(|found| found.prompt),
    })
}

/// The pixels of `from` on the desktop, made `width` by `height`, four bytes each (blue, green, red
/// and one unused), from the top row down.
fn take(from: Area, width: u32, height: u32) -> Option<Vec<u8>> {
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
            SetStretchBltMode(memory, HALFTONE);
            SetBrushOrgEx(memory, 0, 0, null_mut());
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

fn jpeg(bgra: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let mut jpeg = Vec::new();
    Encoder::new(&mut jpeg, QUALITY)
        .encode(bgra, u16::try_from(width)?, u16::try_from(height)?, ColorType::Bgra)
        .map_err(|why| anyhow!("The picture could not be made a JPEG: {why}"))?;
    Ok(jpeg)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FoundPrompt {
    prompt: Prompt,
    at_computer: bool,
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
    })
}

fn is_asker_window(hwnd: HWND, fallback: &mut Option<HashMap<u32, String>>) -> Option<bool> {
    if window_class(hwnd).is_some_and(|class| is_asker_class(&class)) {
        return Some(kept(hwnd));
    }
    let mut pid = 0u32;
    if unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } == 0 || pid == 0 {
        return None;
    }
    let exe = process_name(pid, fallback)?;
    if is_asker_executable(&exe) {
        return Some(kept(hwnd));
    }
    if executable_name(&exe).eq_ignore_ascii_case(APPLICATION_FRAME_HOST) {
        let child = core_window(hwnd)?;
        let mut child_pid = 0u32;
        if unsafe { GetWindowThreadProcessId(child, &mut child_pid) } == 0 || child_pid == 0 {
            return None;
        }
        let child_exe = process_name(child_pid, fallback)?;
        if is_asker_executable(&child_exe) {
            return Some(kept(hwnd) || kept(child));
        }
    }
    None
}

fn found_prompt_on(monitors: &[Monitor]) -> Option<FoundPrompt> {
    struct Search<'a> {
        monitors: &'a [Monitor],
        fallback: Option<HashMap<u32, String>>,
        found: Option<FoundPrompt>,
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
        if let Some(at_computer) = is_asker_window(hwnd, &mut search.fallback) {
            search.found = Some(FoundPrompt { prompt, at_computer });
            return 0;
        }
        1
    }
    if monitors.is_empty() {
        return None;
    }
    let mut search = Search { monitors, fallback: None, found: None };
    unsafe { EnumWindows(Some(each), (&raw mut search) as LPARAM) };
    search.found
}

/// Whether Windows is currently showing a system permission, consent, credential, or SmartScreen
/// prompt, and whether Windows keeps it for a person at the computer (Secure Desktop UAC or
/// elevated/protected prompts).
pub(super) fn asking() -> Asking {
    if !shown() || locked() {
        return Asking::No;
    }
    if !sees_ours() {
        return if process_in_own_session(UAC_CONSENT) { Asking::AtComputer } else { Asking::No };
    }
    let _pixels = Pixels::counted();
    let monitors = displays();
    match found_prompt_on(&monitors) {
        Some(found) if found.at_computer => Asking::AtComputer,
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
    let mi = MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 };
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi } }
}

fn keyboard(key: VIRTUAL_KEY, scan: u16, flags: u32) -> INPUT {
    let ki = KEYBDINPUT { wVk: key, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }
}

fn send(inputs: &[INPUT]) -> Result<()> {
    let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        bail!(NOT_MOVED)
    }
    Ok(())
}

pub(super) fn click(display: usize, x: f64, y: f64) -> Result<()> {
    let _pixels = Pixels::counted();
    reachable()?;
    let Some(monitor) = displays().get(display).copied() else { bail!("That computer has no such display.") };
    if !holds(&monitor.whole(), x, y) {
        bail!("That is not on the computer\u{2019}s screen.")
    }
    let at = POINT { x: monitor.left + x as i32, y: monitor.top + y as i32 };
    if kept(unsafe { WindowFromPoint(at) }) {
        bail!(ABOVE)
    }
    wake();
    if unsafe { SetCursorPos(at.x, at.y) } == 0 {
        bail!(NOT_MOVED)
    }
    sleep(REST);
    let (down, up) = if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 {
        (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
    } else {
        (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
    };
    send(&[mouse(down)])?;
    sleep(HOLD);
    send(&[mouse(up)])
}

/// The keys that type `text` as it is written, whatever the keyboard's layout or input method.
fn typed(text: &str) -> Vec<INPUT> {
    let key = |unit: u16, up: u32| keyboard(0, unit, KEYEVENTF_UNICODE | up);
    text.encode_utf16().flat_map(|unit| [key(unit, 0), key(unit, KEYEVENTF_KEYUP)]).collect()
}

/// Refuses keys where they would not land: in the window in front, when Windows keeps it.
fn keys_land() -> Result<()> {
    reachable()?;
    if kept(unsafe { GetForegroundWindow() }) {
        bail!(ABOVE)
    }
    Ok(())
}

pub(super) fn type_text(text: &str) -> Result<()> {
    keys_land()?;
    wake();
    send(&typed(text))
}

/// The key for `key`, and whether it is one of the extended keys, as the arrows are.
fn key_for(key: Key) -> (VIRTUAL_KEY, bool) {
    match key {
        Key::Return => (VK_RETURN, false),
        Key::Tab => (VK_TAB, false),
        Key::Delete => (VK_BACK, false),
        Key::Escape => (VK_ESCAPE, false),
        Key::Left => (VK_LEFT, true),
        Key::Right => (VK_RIGHT, true),
        Key::Down => (VK_DOWN, true),
        Key::Up => (VK_UP, true),
    }
}

pub(super) fn press(key: Key) -> Result<()> {
    keys_land()?;
    wake();
    let (key, extended) = key_for(key);
    let scan = unsafe { MapVirtualKeyW(u32::from(key), MAPVK_VK_TO_VSC) } as u16;
    let flags = if extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
    send(&[keyboard(key, scan, flags), keyboard(key, scan, flags | KEYEVENTF_KEYUP)])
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
        assert_eq!(key_for(Key::Return), (VK_RETURN, false));
        assert!([Key::Left, Key::Right, Key::Up, Key::Down].into_iter().all(|key| key_for(key).1));
    }

    #[test]
    fn the_main_display_is_listed_first() {
        let all = displays();
        assert!(all.iter().skip(1).all(|monitor| !monitor.main), "{all:?}");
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
            Some(Prompt { display: 0, area: Area { x: 1000.0, y: 400.0, width: 460.0, height: 360.0 } })
        );
        let on_left = RECT { left: -1200, top: 300, right: -700, bottom: 620 };
        assert_eq!(
            prompt_on_monitors(on_left, &monitors),
            Some(Prompt { display: 1, area: Area { x: 720.0, y: 200.0, width: 500.0, height: 320.0 } })
        );
        let tiny = RECT { left: 100, top: 100, right: 180, bottom: 140 };
        assert_eq!(prompt_on_monitors(tiny, &monitors), None);
        let offscreen = RECT { left: 5000, top: 5000, right: 5400, bottom: 5300 };
        assert_eq!(prompt_on_monitors(offscreen, &monitors), None);
    }
}
