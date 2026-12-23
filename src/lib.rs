// Debug/test binaries on macOS with `panic = "unwind"` exceed ld-prime's 16 MB compact unwind `__eh_frame` cap.
#![cfg_attr(all(test, target_os = "macos", debug_assertions), allow(linker_messages))]

mod desk;
mod diagnostics;
mod host;
mod prefs;

pub(crate) use desk::plugins;
pub use prefs::i18n::translations;
pub(crate) use prefs::{i18n, keybindings};
mod presence;
mod remote;
mod scanner;
mod screens;
mod stage;
mod terminal;
mod timeline;
mod ui;
mod voice;

pub(crate) use remote::{looking, simulator, unlock};
pub(crate) use timeline::drafts;

pub use diagnostics::enable_fatal_engine_unwind_guard;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use diagnostics::install_desktop_logging;

/// Enables physical desktop HID TV remote and AppKit beep-suppression hooks for the real desktop
/// application (skipped during headless test runs so attached hardware cannot interfere with
/// simulated screens).
pub fn enable_hardware_input() {
    keybindings::enable_hardware_input();
}

use nsh_core::{
    desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes, WindowPlacement},
    element::desktop::{WindowRef, current_window, on_reopen, window as app_window},
    geometry::Points,
    prelude::*,
};

#[native_module("icebow/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
    registry.assets(assets!());
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "android"))]
    screens::hear_notices();
}

#[native_components(ios)]
fn components(components: &nsh_platform_ios::Components) {
    // Register nsh-system-controls' UIKit factories (e.g. UISegmentedControl) here so both
    // `src/main.rs` debug builds and `nsh package` builds have them registered on iOS.
    nsh_system_controls::__nsh_native_components_ios(components);
    scanner::register(components);
}

#[native_components(android)]
fn android_components(components: &nsh::Components) {
    scanner::register(components);
}

#[component]
pub fn App() -> impl IntoElement {
    let _engine_guard = stored(diagnostics::EngineUnwindGuard::desktop());
    i18n::ensure_registered();
    ui::take_the_systems_colours();
    let shown = signal(true);
    let active = stored(None::<WindowRef>);
    let placed = stored(None::<WindowPlacement>);
    let opened = stored(false);
    let secrets = ui::Secrets::new();
    let show = move || {
        if !shown.get_untracked() {
            shown.set(true);
        } else {
            active.with(|win| {
                if let Some(win) = win {
                    win.focus();
                }
            });
        }
    };
    let desk = screens::start(show);
    desk.keybindings().set_wake_app_handler(show);
    on_reopen(show);
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    bar.height = Some(Points(ui::BAR));
    let mut window = WindowAttributes::default();
    window.title_bar = Some(bar);
    app_window()
        .id("main")
        .title("Icebow")
        .attributes(window)
        .attributes(move || secrets.window())
        .open(shown)
        .on_open_change(move |change| shown.set(change.open))
        .content(move || {
            provide_context(secrets);
            let win = current_window();
            active.replace(Some(win.clone()));
            cleanup(move || {
                active.replace(None);
            });
            if opened.replace(true) {
                if let Some(placement) = placed.get() {
                    win.set_placement(placement);
                }
                win.focus();
            }
            let track = win.clone();
            effect(move || {
                if let Some(state) = track.state() {
                    placed.replace(Some(state.placement));
                }
            });
            screens::sessions(desk)
        })
}

#[cfg(all(test, target_os = "ios"))]
mod ios_component_tests {
    #[test]
    fn ios_components_register_system_controls() {
        let components = nsh_platform_ios::Components::default();
        crate::__nsh_native_components_ios(&components);
        let registered = format!("{components:?}");
        assert!(
            registered.contains(nsh_system_controls::SEGMENTED_CONTROL_COMPONENT),
            "expected {} to be registered on iOS, got {registered}",
            nsh_system_controls::SEGMENTED_CONTROL_COMPONENT
        );
    }
}
