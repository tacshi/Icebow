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
            CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC,
            SelectObject,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetSystemMetrics, HWND_TOPMOST, KillTimer,
            MSG, PostMessageW, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SPI_GETCLIENTAREAANIMATION, SW_HIDE,
            SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetTimer, SetWindowDisplayAffinity,
            SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow,
            WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_DISPLAYCHANGE, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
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
        let _ = thread::Builder::new().name("icebow-border".to_owned()).spawn(run_loop);
        state
    })
}

struct CachedGlow {
    width: i32,
    height: i32,
    mode: BorderMode,
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_obj: HGDIOBJ,
}

impl Drop for CachedGlow {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.mem_dc, self.old_obj);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.mem_dc);
        }
    }
}

struct LocalOverlay {
    mode: Option<BorderMode>,
    phase: f64,
    width: i32,
    height: i32,
    cached: Option<CachedGlow>,
}

thread_local! {
    static LOCAL: RefCell<LocalOverlay> = const {
        RefCell::new(LocalOverlay { mode: None, phase: 0.0, width: 0, height: 0, cached: None })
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
        let class_name = wide("IcebowBorderGlowWindow");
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
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn animations_enabled() -> bool {
    let mut enabled: i32 = 1;
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut i32).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    enabled != 0
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match msg {
        WM_BORDER_UPDATE => {
            let mode = shared().latest.lock().ok().and_then(|guard| *guard);
            apply(hwnd, mode);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            LOCAL.with(|local| {
                let mut local = local.borrow_mut();
                let w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1);
                let h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1);
                local.width = w;
                local.height = h;
                local.cached = None;
                unsafe {
                    let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, w, h, SWP_NOACTIVATE);
                }
                if let Some(mode) = local.mode {
                    paint_border(&mut local, hwnd, w, h, mode, 215);
                }
            });
            LRESULT(0)
        }
        WM_TIMER => {
            LOCAL.with(|local| {
                let mut local = local.borrow_mut();
                if let Some(mode) = local.mode {
                    local.phase = (local.phase + f64::from(TICK_MS) / 1000.0) % PERIOD_SECS;
                    let breath = 0.68 + 0.32 * (0.5 + 0.5 * (local.phase * std::f64::consts::TAU / PERIOD_SECS).sin());
                    let alpha = (breath * 255.0).round().clamp(0.0, 255.0) as u8;
                    let (w, h) = (local.width, local.height);
                    paint_border(&mut local, hwnd, w, h, mode, alpha);
                }
            });
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }))
    .unwrap_or(LRESULT(0))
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
                    local.cached = None;
                }
                Some(mode) => {
                    let w = GetSystemMetrics(SM_CXSCREEN).max(1);
                    let h = GetSystemMetrics(SM_CYSCREEN).max(1);
                    local.width = w;
                    local.height = h;
                    local.phase = 0.0;
                    paint_border(&mut local, hwnd, w, h, mode, 215);
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    if animations_enabled() {
                        let _ = SetTimer(Some(hwnd), TIMER_ID, TICK_MS, None);
                    } else {
                        let _ = KillTimer(Some(hwnd), TIMER_ID);
                    }
                }
            }
        }
    });
}

fn ensure_glow(local: &mut LocalOverlay, screen_dc: HDC, width: i32, height: i32, mode: BorderMode) -> Option<HDC> {
    if let Some(cached) = &local.cached
        && cached.width == width
        && cached.height == height
        && cached.mode == mode
    {
        return Some(cached.mem_dc);
    }
    local.cached = None;
    unsafe {
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            return None;
        }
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
            return None;
        };
        if !bits.is_null() {
            let len = (width as usize).saturating_mul(height as usize);
            let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, len);
            pixels.fill(0);
            let (r, g, b) = mode.rgb();
            let t = GLOW_THICKNESS.min(width / 2).min(height / 2);
            let mut lut = [0u32; (GLOW_THICKNESS as usize) + 1];
            for (d, slot) in lut.iter_mut().enumerate() {
                let df = d as f32;
                let rim = if df < 2.5 { 0.85 } else { 0.0 };
                let bloom = (-df * 0.22).exp() * 0.36;
                let a = ((rim + bloom).clamp(0.0, 1.0) * 255.0).round() as u32;
                let pr = (u32::from(r) * a) / 255;
                let pg = (u32::from(g) * a) / 255;
                let pb = (u32::from(b) * a) / 255;
                *slot = (a << 24) | (pr << 16) | (pg << 8) | pb;
            }
            for y in 0..t {
                let row_top = (y as usize) * (width as usize);
                let row_bot = ((height - 1 - y) as usize) * (width as usize);
                for x in 0..width {
                    let dx = x.min(width - 1 - x);
                    let d = y.min(dx) as usize;
                    let px = lut[d];
                    pixels[row_top + x as usize] = px;
                    pixels[row_bot + x as usize] = px;
                }
            }
            for y in t..(height - t) {
                let row = (y as usize) * (width as usize);
                for x in 0..t {
                    let px = lut[x as usize];
                    pixels[row + x as usize] = px;
                    pixels[row + (width - 1 - x) as usize] = px;
                }
            }
        }
        let old_obj = SelectObject(mem_dc, bitmap.into());
        local.cached = Some(CachedGlow { width, height, mode, mem_dc, bitmap, old_obj });
        Some(mem_dc)
    }
}

fn paint_border(local: &mut LocalOverlay, hwnd: HWND, width: i32, height: i32, mode: BorderMode, global_alpha: u8) {
    unsafe {
        let screen_dc = GetDC(None);
        if let Some(mem_dc) = ensure_glow(local, screen_dc, width, height, mode) {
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
        }
        let _ = ReleaseDC(None, screen_dc);
    }
}
