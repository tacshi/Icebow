// Debug/test binaries on macOS with `panic = "unwind"` exceed ld-prime's 16 MB compact unwind `__eh_frame` cap.
#![cfg_attr(all(test, target_os = "macos", debug_assertions), allow(linker_messages))]

mod audio;
mod desk;
mod host;
mod prefs;

pub(crate) use audio::{sound, voice};
pub(crate) use desk::plugins;
pub use prefs::i18n::{startup_translations, translations};
pub(crate) use prefs::{i18n, keybindings};
mod presence;
mod program;
mod remote;
mod scanner;
mod screens;
mod stage;
mod terminal;
mod timeline;
mod ui;

#[cfg(test)]
pub(crate) use program::test_support;
pub(crate) use program::updates;
pub(crate) use remote::{looking, simulator, unlock};
pub(crate) use timeline::drafts;

pub use program::diagnostics::enable_fatal_engine_unwind_guard;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use program::diagnostics::install_desktop_logging;

/// Enables physical desktop HID TV remote and AppKit beep-suppression hooks for the real desktop
/// application (skipped during headless test runs so attached hardware cannot interfere with
/// simulated screens).
pub fn enable_hardware_input() {
    keybindings::enable_hardware_input();
}

/// What `src/main.rs` does before the app runs, for a packaged app: `nsh package` runs the app by a
/// program of its own, which has only this library.
#[cfg(all(not(debug_assertions), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn prepare_packaged_app() {
    program::diagnostics::keep_backtraces();
    enable_fatal_engine_unwind_guard();
    enable_hardware_input();
}

use nsh_core::{
    desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes, WindowPlacement},
    element::desktop::{WindowRef, current_window, on_reopen, window as app_window},
    geometry::Points,
    prelude::*,
};

#[native_module("icebow/native")]
fn native(registry: &mut Registry) {
    #[cfg(windows)]
    desk::start_host_at_sign_in();
    #[cfg(all(not(debug_assertions), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    prepare_packaged_app();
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

/// How Icebow resolves its local `icebowd` host program on startup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LocalDaemon {
    /// Discover `icebowd` normally (`ICEBOW_DAEMON`, app bundle, `PATH`, or development target).
    #[default]
    Discover,
    /// Do not auto-start or stop a local `icebowd` program.
    Disabled,
    /// Run this explicit `icebowd` executable or wrapper script.
    Program(std::path::PathBuf),
}

/// Optional startup overrides for [`app_root`], used by headless integration tests to run isolated
/// app instances in parallel without mutating process-wide environment variables or statics.
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartOptions {
    /// Overrides the local data folder (`~/.icebow` / `ICEBOW_HOME`).
    pub home: Option<std::path::PathBuf>,
    /// Controls local `icebowd` binary discovery and auto-start lifecycle commands.
    pub daemon: LocalDaemon,
    /// Overrides the local downloads folder where handed and linked files are saved.
    pub downloads: Option<std::path::PathBuf>,
}

impl StartOptions {
    /// Creates default startup options with no overrides.
    pub fn new() -> Self {
        Self::default()
    }

    /// Overrides the local data folder (`~/.icebow`).
    pub fn with_home(mut self, home: impl Into<std::path::PathBuf>) -> Self {
        self.home = Some(home.into());
        self
    }

    /// Overrides how the local `icebowd` daemon program is resolved.
    pub fn with_daemon(mut self, daemon: LocalDaemon) -> Self {
        self.daemon = daemon;
        self
    }

    /// Overrides where downloaded files are saved on this device.
    pub fn with_downloads(mut self, downloads: impl Into<std::path::PathBuf>) -> Self {
        self.downloads = Some(downloads.into());
        self
    }
}

#[derive(Clone, PartialEq, Props)]
struct AppWithProps {
    #[prop(default)]
    home: Prop<Option<String>>,
    #[prop(default)]
    daemon_enabled: Prop<bool>,
    #[prop(default)]
    daemon_program: Prop<Option<String>>,
    #[prop(default)]
    downloads: Prop<Option<String>>,
}

#[component]
pub fn App() -> impl IntoElement {
    app_body(StartOptions::default())
}

#[component]
fn AppWith(props: AppWithProps) -> impl IntoElement {
    let home = props.home.get_untracked().map(std::path::PathBuf::from);
    let daemon = if !props.daemon_enabled.get_untracked() {
        LocalDaemon::Disabled
    } else if let Some(program) = props.daemon_program.get_untracked() {
        LocalDaemon::Program(std::path::PathBuf::from(program))
    } else {
        LocalDaemon::Discover
    };
    let downloads = props.downloads.get_untracked().map(std::path::PathBuf::from);
    app_body(StartOptions { home, daemon, downloads })
}

/// Builds a [`nsh_core::element::Root`] running Icebow with explicit startup overrides.
pub fn app_root(options: StartOptions) -> nsh_core::element::Root {
    let home = options.home.map(|p| p.to_string_lossy().into_owned());
    let (daemon_enabled, daemon_program) = match options.daemon {
        LocalDaemon::Discover => (true, None),
        LocalDaemon::Disabled => (false, None),
        LocalDaemon::Program(path) => (true, Some(path.to_string_lossy().into_owned())),
    };
    let downloads = options.downloads.map(|p| p.to_string_lossy().into_owned());
    nsh_core::element::Root::new::<AppWith>(move || AppWithProps {
        home: Prop::new(home.clone()),
        daemon_enabled: Prop::new(daemon_enabled),
        daemon_program: Prop::new(daemon_program.clone()),
        downloads: Prop::new(downloads.clone()),
    })
}

fn app_body(options: StartOptions) -> impl IntoElement {
    let _engine_guard = stored(program::diagnostics::EngineUnwindGuard::desktop());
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
    let desk = screens::start_with(show, options);
    desk.keybindings().set_wake_app_handler(show);
    on_reopen(show);
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    bar.height = Some(Points(ui::BAR));
    let mut window = WindowAttributes::default();
    window.title_bar = Some(bar);
    window.min_size = Some(Some(size(px(380.0), px(500.0))));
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
