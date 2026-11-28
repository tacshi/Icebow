//! Runs Mayfly directly on this machine's desktop backend (`cargo run`).

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
use nsh_platform_linux as platform;
#[cfg(target_os = "macos")]
use nsh_platform_macos as platform;
#[cfg(target_os = "windows")]
use nsh_platform_windows as platform;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn main() -> impl std::process::Termination {
    env_logger::init();
    platform::set_ui_sets(vec![nsh_base::registry(), nsh_app_mayfly::registry()]);
    // `nsh run` reads the theme from nsh.json; a plain `cargo run` has to hand it over itself.
    let theme = nsh_base::Theme::from_json(include_str!("../theme.json")).expect("theme.json is a valid theme");
    let app_id = "app.capyvibe.mayfly";
    platform::run_app(
        platform::AppSource::Rust(
            platform::Root::of::<nsh_app_mayfly::App>().tokens(theme.into_tokens()).app_id(app_id),
        ),
        platform::AppOptions {
            title: "Mayfly".to_owned(),
            app_id: app_id.to_owned(),
            size: (960, 760),
            ..Default::default()
        },
    )
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
compile_error!("Run this binary on macOS, Windows or Linux; use nsh run for other targets.");
