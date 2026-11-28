//! Runs the Rust application directly on the machine's native backend.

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
    // `nsh run` and `nsh package` register the crate's native components themselves; a plain
    // `cargo run` has to.
    #[cfg(target_os = "macos")]
    platform::set_components(nsh_app_host::components);
    platform::run_app(
        platform::AppSource::Rust(platform::Root::of::<nsh_app_host::App>()),
        platform::AppOptions {
            title: "Mayfly spike host".to_owned(),
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            app_id: "com.example.host".to_owned(),
            size: (560, 520),
            ..Default::default()
        },
    )
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
compile_error!(
    "Run this binary on macOS, Windows or Linux; use the TSX entry with nsh run for iOS and Android."
);
