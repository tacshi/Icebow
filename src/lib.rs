//! Tern's app: the interface on every device (`docs/architecture.md`).
//!
//! It shows what its hosts say and passes on what a person does: the host on this computer,
//! and each host elsewhere it has paired with, all reached through `tern-client`.

mod app_icon;
mod desk;
mod history;
mod host;
mod notices;
mod prefs;
mod scanner;
mod screens;
mod ui;

use nsh_core::{
    desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes},
    element::desktop::window as app_window,
    geometry::Points,
    prelude::*,
};

/// The app's UI set (`nsh.json` `"rust"`).
#[native_module("tern/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
    registry.register::<Gallery>();
    // The typefaces in assets/fonts, registered before the first frame, and their licences.
    registry.assets(assets!());
}

/// The app's own native views on iOS: the pairing code's scanner.
#[native_components(ios)]
fn components(components: &nsh_platform_ios::Components) {
    scanner::register(components);
}

/// The app's root: the first window's content on a computer, the app's screen on a phone.
#[component]
pub fn App() -> impl IntoElement {
    // `TERN_SHOW=gallery` opens the design system in place of the host's sessions (`make shots`).
    let gallery = std::env::var_os("TERN_SHOW").is_some_and(|show| show == "gallery");
    // The home screen's bar is the window's title bar: the window gives up the system's.
    let mut bar = TitleBarOptions::default();
    if !gallery {
        bar.style = TitleBarStyle::Hidden;
        bar.height = Some(Points(ui::BAR));
    }
    let mut window = WindowAttributes::default();
    window.title_bar = Some(bar);
    app_window()
        .id("main")
        .attributes(window)
        .content(move || if gallery { ui::gallery().into_element() } else { screens::sessions().into_element() })
}

/// The design system on sample data, as a root of its own: what its tests mount.
#[component]
pub fn Gallery() -> impl IntoElement {
    app_window().id("main").content(ui::gallery)
}
