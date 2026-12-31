//! Windows system tray icon (`Shell_NotifyIconW`) with the Icebow mark drawn for each tone and a Win32 popup menu.

use std::{
    cell::RefCell,
    sync::{Mutex, OnceLock},
    thread,
};

use icebow_proto::KeepAwake;
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Shell::{
                NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
                DestroyMenu, DispatchMessageW, GetCursorPos, GetMessageW, HICON, HMENU, ICONINFO, MENU_ITEM_FLAGS,
                MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, PostMessageW,
                RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
                TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP, WM_LBUTTONUP, WM_RBUTTONUP,
                WNDCLASSW,
            },
        },
    },
    core::{PCWSTR, w},
};

use super::{TrayAction, TrayState, TrayTone, emit};

const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
const WM_TRAY_UPDATE: u32 = WM_APP + 2;
const ICON_ID: u32 = 1;

fn taskbar_created_msg() -> u32 {
    static MSG_ID: OnceLock<u32> = OnceLock::new();
    *MSG_ID.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) })
}

struct SharedState {
    latest: Mutex<Option<TrayState>>,
    hwnd: Mutex<Option<isize>>,
}

fn shared() -> &'static SharedState {
    static SHARED: OnceLock<SharedState> = OnceLock::new();
    SHARED.get_or_init(|| {
        let state = SharedState { latest: Mutex::new(None), hwnd: Mutex::new(None) };
        let _ = thread::Builder::new().name("icebow-tray".to_owned()).spawn(run_loop);
        state
    })
}

thread_local! {
    static LOCAL: RefCell<LocalTray> = const { RefCell::new(LocalTray::new()) };
}

struct LocalTray {
    added: bool,
    icon: Option<HICON>,
    last_tone: Option<TrayTone>,
    state: Option<TrayState>,
}

impl LocalTray {
    const fn new() -> Self {
        Self { added: false, icon: None, last_tone: None, state: None }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn escape_mnemonic(text: &str) -> String {
    text.replace('&', "&&")
}

fn copy_tip(dest: &mut [u16; 128], text: &str) {
    dest.fill(0);
    for (slot, unit) in dest.iter_mut().take(127).zip(text.encode_utf16()) {
        *slot = unit;
    }
    if (0xD800..=0xDBFF).contains(&dest[126]) {
        dest[126] = 0;
    }
}

fn create_mark_icon(tone: TrayTone) -> Option<HICON> {
    const SIDE: i32 = 32;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIDE,
            biHeight: -SIDE, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let color_bmp = unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()? };
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(color_bmp.into());
        }
        return None;
    }
    let pixels = unsafe { std::slice::from_raw_parts_mut(bits as *mut u32, (SIDE * SIDE) as usize) };
    pixels.fill(0);

    let (agent_fill, bow_fill, opacity) = match tone {
        TrayTone::Idle => ("#FFFFFF", "#FFFFFF", 1.0),
        TrayTone::Offline => ("#AAAAAA", "#AAAAAA", 0.6),
        TrayTone::Running => ("#FFFFFF", "#36B8EB", 1.0),
        TrayTone::Attention => ("#FFFFFF", "#EFC52E", 1.0),
    };
    let svg = crate::presence::app_icon::tray_glyph_svg(bow_fill, agent_fill, opacity);
    if let Ok(raster) = nsh_core::svg::rasterize_scaled(svg.as_bytes(), 1.0)
        && raster.width == SIDE as u32
        && raster.height == SIDE as u32
    {
        for (dst, &[r, g, b, a]) in pixels.iter_mut().zip(raster.pixels.as_chunks::<4>().0.iter()) {
            *dst = (u32::from(a) << 24) | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
        }
    }

    let mask_bits = [0u8; ((SIDE * SIDE) / 8) as usize];
    let mask_bmp = unsafe { CreateBitmap(SIDE, SIDE, 1, 1, Some(mask_bits.as_ptr().cast())) };
    let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask_bmp, hbmColor: color_bmp };
    let hicon = unsafe { CreateIconIndirect(&info).ok() };
    unsafe {
        let _ = DeleteObject(color_bmp.into());
        let _ = DeleteObject(mask_bmp.into());
    }
    hicon
}

fn apply_state(hwnd: HWND, state: TrayState) {
    LOCAL.with(|local| {
        let mut local = local.borrow_mut();
        if !state.visible {
            if local.added {
                let nid = NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: hwnd,
                    uID: ICON_ID,
                    ..Default::default()
                };
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                }
                local.added = false;
            }
            if let Some(old) = local.icon.take() {
                unsafe {
                    let _ = DestroyIcon(old);
                }
            }
            local.last_tone = None;
            local.state = None;
            return;
        }

        if super::should_skip_tray_update(local.added, local.state.as_ref(), &state) {
            return;
        }
        if local.last_tone != Some(state.tone) {
            if let Some(old) = local.icon.take() {
                unsafe {
                    let _ = DestroyIcon(old);
                }
            }
            local.icon = create_mark_icon(state.tone);
            local.last_tone = Some(state.tone);
        }

        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: ICON_ID,
            uFlags: NIF_MESSAGE | NIF_TIP | if local.icon.is_some() { NIF_ICON } else { Default::default() },
            uCallbackMessage: WM_TRAY_CALLBACK,
            hIcon: local.icon.unwrap_or_default(),
            ..Default::default()
        };
        copy_tip(&mut nid.szTip, &state.header);
        let ok = unsafe { Shell_NotifyIconW(if local.added { NIM_MODIFY } else { NIM_ADD }, &nid).as_bool() };
        if ok {
            local.added = true;
        }
        local.state = Some(state);
    });
}

fn show_menu(hwnd: HWND) {
    let state = LOCAL.with(|local| local.borrow().state.clone());
    let Some(state) = state else { return };
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let mut actions: Vec<TrayAction> = Vec::new();
        let add_info = |label: &str| {
            let text = wide(label);
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(text.as_ptr()));
        };
        let mut add_item = |target: HMENU, flags: MENU_ITEM_FLAGS, label: &str, action: TrayAction| {
            actions.push(action);
            let id = actions.len();
            let text = wide(label);
            let _ = AppendMenuW(target, MF_STRING | flags, id, PCWSTR(text.as_ptr()));
        };

        add_info(&escape_mnemonic(&state.header));

        if !state.sessions.is_empty() {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            for session in state.sessions.iter().take(super::MAX_MENU_SESSIONS) {
                let prefix = if session.attention { "\u{25cf} " } else { "\u{25cb} " };
                let label = escape_mnemonic(&format!("{prefix}{} \u{00b7} {}", session.title, session.detail));
                add_item(
                    menu,
                    MENU_ITEM_FLAGS(0),
                    &label,
                    TrayAction::OpenSession { host_home: session.host_home.clone(), id: session.id.clone() },
                );
            }
        }

        if !state.quotas.is_empty() {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            add_info(&state.labels.quota);
            for quota in &state.quotas {
                let label = escape_mnemonic(&format!("{} \u{00b7} {}", quota.name, quota.summary));
                add_item(menu, MENU_ITEM_FLAGS(0), &label, TrayAction::OpenSettings { section: Some("agent") });
            }
        }

        if state.has_own_host {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            if let Ok(sub) = CreatePopupMenu() {
                for mode in [KeepAwake::Off, KeepAwake::WhileBusy, KeepAwake::Always] {
                    let check = if state.keep_awake == mode { MF_CHECKED } else { MF_UNCHECKED };
                    add_item(sub, check, state.labels.keep_awake_mode(mode), TrayAction::SetKeepAwake(mode));
                }
                let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
                let display_check = if state.keep_display_awake { MF_CHECKED } else { MF_UNCHECKED };
                let display_label = escape_mnemonic(&state.labels.keep_display_awake);
                if state.keep_awake == KeepAwake::Off {
                    let label = wide(&display_label);
                    let _ = AppendMenuW(sub, MF_STRING | MF_GRAYED | display_check, 0, PCWSTR(label.as_ptr()));
                } else {
                    add_item(
                        sub,
                        display_check,
                        &display_label,
                        TrayAction::SetKeepDisplayAwake(!state.keep_display_awake),
                    );
                }
                let parent = wide(&escape_mnemonic(&state.labels.keep_awake_title));
                if AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(parent.as_ptr())).is_err() {
                    let _ = DestroyMenu(sub);
                }
            }
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        add_item(menu, MENU_ITEM_FLAGS(0), &state.labels.open_icebow, TrayAction::OpenApp);
        add_item(menu, MENU_ITEM_FLAGS(0), &state.labels.new_session, TrayAction::NewSession);
        add_item(menu, MENU_ITEM_FLAGS(0), &state.labels.settings, TrayAction::OpenSettings { section: None });
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        add_item(menu, MENU_ITEM_FLAGS(0), &state.labels.quit_icebow, TrayAction::Quit);

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let picked = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        let idx = picked.0 as usize;
        if idx > 0
            && let Some(action) = actions.get(idx - 1).cloned()
        {
            emit(action);
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match msg {
        WM_TRAY_UPDATE => {
            if let Some(state) = shared().latest.lock().ok().and_then(|mut s| s.take()) {
                apply_state(hwnd, state);
            }
            LRESULT(0)
        }
        WM_TRAY_CALLBACK => {
            let event = (lparam.0 & 0xFFFF) as u32;
            if event == WM_LBUTTONUP {
                emit(TrayAction::OpenApp);
            } else if event == WM_RBUTTONUP {
                show_menu(hwnd);
            }
            LRESULT(0)
        }
        other if other != 0 && other == taskbar_created_msg() => {
            let existing = LOCAL.with(|local| {
                let mut local = local.borrow_mut();
                local.added = false;
                local.state.clone()
            });
            if let Some(state) = existing
                && state.visible
            {
                apply_state(hwnd, state);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }))
    .unwrap_or(LRESULT(0))
}

fn run_loop() {
    unsafe {
        let Ok(instance) = GetModuleHandleW(None) else { return };
        let class_name = wide("IcebowTrayWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let _ = taskbar_created_msg();
        let Ok(hwnd) = CreateWindowExW(
            Default::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(class_name.as_ptr()),
            Default::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        ) else {
            return;
        };
        if let Ok(mut slot) = shared().hwnd.lock() {
            *slot = Some(hwnd.0 as isize);
        }
        let _ = PostMessageW(Some(hwnd), WM_TRAY_UPDATE, WPARAM(0), LPARAM(0));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

pub(super) fn update(state: TrayState) {
    let shared = shared();
    if let Ok(mut latest) = shared.latest.lock() {
        *latest = Some(state);
    }
    if let Ok(hwnd) = shared.hwnd.lock()
        && let Some(raw) = *hwnd
    {
        unsafe {
            let _ = PostMessageW(Some(HWND(raw as *mut _)), WM_TRAY_UPDATE, WPARAM(0), LPARAM(0));
        }
    }
}
