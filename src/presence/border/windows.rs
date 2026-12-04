//! Windows display-edge glow overlay: a layered, click-through, topmost, capture-excluded
//! Win32 window rendered via `UpdateLayeredWindow` on a dedicated thread.

use std::{
    cell::RefCell,
    sync::{Mutex, OnceLock},
    thread,
};

use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM},
        Graphics::Gdi::{
            AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
            CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetSystemMetrics, KillTimer, MSG,
            PostMessageW, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOWNOACTIVATE, SetTimer,
            SetWindowDisplayAffinity, ShowWindow, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow,
            WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
            WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
        },
    },
    core::PCWSTR,
};

use super::BorderMode;

const WM_BORDER_UPDATE: u32 = WM_APP + 10;
const TIMER_ID: usize = 1;
const TICK_MS: u32 = 50;
const PERIOD_SECS: f64 = 2.8;
const GLOW_THICKNESS: i32 = 16;

struct SharedState {
    latest: Mutex<Option<BorderMode>>,
    hwnd: Mutex<Option<isize>>,
}

fn shared() -> &'static SharedState {
    static SHARED: OnceLock<SharedState> = OnceLock::new();
    SHARED.get_or_init(|| {
        let state = SharedState { latest: Mutex::new(None), hwnd: Mutex::new(None) };
        let _ = thread::Builder::new().name("gannet-border".to_owned()).spawn(run_loop);
        state
    })
}

struct LocalOverlay {
    mode: Option<BorderMode>,
    phase: f64,
    width: i32,
    height: i32,
}

thread_local! {
    static LOCAL: RefCell<LocalOverlay> = const {
        RefCell::new(LocalOverlay { mode: None, phase: 0.0, width: 0, height: 0 })
    };
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(super) fn update(mode: Option<BorderMode>) {
    let state = shared();
    if let Ok(mut latest) = state.latest.lock() {
        *latest = mode;
    }
    if let Ok(hwnd) = state.hwnd.lock()
        && let Some(raw) = *hwnd
    {
        unsafe {
            let _ = PostMessageW(Some(HWND(raw as *mut _)), WM_BORDER_UPDATE, WPARAM(0), LPARAM(0));
        }
    }
}

fn run_loop() {
    unsafe {
        let Ok(hinstance) = GetModuleHandleW(PCWSTR::null()) else { return };
        let class_name = wide("GannetBorderGlowWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let width = GetSystemMetrics(SM_CXSCREEN).max(1);
        let height = GetSystemMetrics(SM_CYSCREEN).max(1);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            width,
            height,
            None,
            None,
            Some(hinstance.into()),
            None,
        ) else {
            return;
        };
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        LOCAL.with(|local| {
            let mut local = local.borrow_mut();
            local.width = width;
            local.height = height;
        });
        if let Ok(mut slot) = shared().hwnd.lock() {
            *slot = Some(hwnd.0 as isize);
        }
        let _ = PostMessageW(Some(hwnd), WM_BORDER_UPDATE, WPARAM(0), LPARAM(0));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_BORDER_UPDATE => {
            let mode = shared().latest.lock().ok().and_then(|guard| *guard);
            apply(hwnd, mode);
            LRESULT(0)
        }
        WM_TIMER => {
            LOCAL.with(|local| {
                let mut local = local.borrow_mut();
                if let Some(mode) = local.mode {
                    local.phase = (local.phase + f64::from(TICK_MS) / 1000.0) % PERIOD_SECS;
                    let breath = 0.68 + 0.32 * (0.5 + 0.5 * (local.phase * std::f64::consts::TAU / PERIOD_SECS).sin());
                    let alpha = (breath * 255.0).round().clamp(0.0, 255.0) as u8;
                    paint_border(hwnd, local.width, local.height, mode, alpha);
                }
            });
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn apply(hwnd: HWND, mode: Option<BorderMode>) {
    LOCAL.with(|local| {
        let mut local = local.borrow_mut();
        if local.mode == mode {
            return;
        }
        local.mode = mode;
        unsafe {
            match mode {
                None => {
                    let _ = KillTimer(Some(hwnd), TIMER_ID);
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                Some(mode) => {
                    local.width = GetSystemMetrics(SM_CXSCREEN).max(1);
                    local.height = GetSystemMetrics(SM_CYSCREEN).max(1);
                    local.phase = 0.0;
                    paint_border(hwnd, local.width, local.height, mode, 215);
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    let _ = SetTimer(Some(hwnd), TIMER_ID, TICK_MS, None);
                }
            }
        }
    });
}

fn paint_border(hwnd: HWND, width: i32, height: i32, mode: BorderMode, global_alpha: u8) {
    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(bitmap) = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            return;
        };
        if !bits.is_null() {
            let len = (width as usize).saturating_mul(height as usize);
            let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, len);
            pixels.fill(0);
            let (r, g, b) = mode.rgb();
            let t = GLOW_THICKNESS.min(width / 2).min(height / 2);
            let pixel_at = |d: i32| -> u32 {
                let df = d as f32;
                let rim = if df < 2.5 { 0.85 } else { 0.0 };
                let bloom = (-df * 0.22).exp() * 0.36;
                let a = ((rim + bloom).clamp(0.0, 1.0) * 255.0).round() as u32;
                let pr = (u32::from(r) * a) / 255;
                let pg = (u32::from(g) * a) / 255;
                let pb = (u32::from(b) * a) / 255;
                (a << 24) | (pr << 16) | (pg << 8) | pb
            };
            // Top and bottom bands
            for y in 0..t {
                let row_top = (y as usize) * (width as usize);
                let row_bot = ((height - 1 - y) as usize) * (width as usize);
                for x in 0..width {
                    let dx = x.min(width - 1 - x);
                    let d = y.min(dx);
                    let px = pixel_at(d);
                    pixels[row_top + x as usize] = px;
                    pixels[row_bot + x as usize] = px;
                }
            }
            // Left and right bands (middle rows)
            for y in t..(height - t) {
                let row = (y as usize) * (width as usize);
                for x in 0..t {
                    let px = pixel_at(x);
                    pixels[row + x as usize] = px;
                    pixels[row + (width - 1 - x) as usize] = px;
                }
            }
        }
        let old = SelectObject(mem_dc, bitmap.into());
        let dst = POINT { x: 0, y: 0 };
        let size = SIZE { cx: width, cy: height };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: global_alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = UpdateLayeredWindow(
            hwnd,
            Some(screen_dc),
            Some(&dst),
            Some(&size),
            Some(mem_dc),
            Some(&src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        let _ = SelectObject(mem_dc, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
    }
}
