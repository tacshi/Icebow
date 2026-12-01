mod app_icon;
mod desk;
mod host;
mod looking;
mod prefs;
mod scanner;
mod screens;
mod simulator;
mod terminal;
mod timeline;
mod ui;
mod unlock;

use nsh_core::{
    desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes},
    element::desktop::window as app_window,
    geometry::Points,
    prelude::*,
};

#[native_module("gannet/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
    registry.register::<Gallery>();
    registry.assets(assets!());
}

#[native_components(ios)]
fn components(components: &nsh_platform_ios::Components) {
    scanner::register(components);
}

#[component]
pub fn App() -> impl IntoElement {
    ui::take_the_systems_colours();
    let gallery = std::env::var_os("GANNET_SHOW").is_some_and(|show| show == "gallery");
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

#[component]
pub fn Gallery() -> impl IntoElement {
    app_window().id("main").content(ui::gallery)
}
