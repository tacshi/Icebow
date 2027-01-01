#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
// Debug/test binaries on macOS and iOS with `panic = "unwind"` exceed ld-prime's 16 MB compact unwind `__eh_frame` cap.
#![cfg_attr(all(any(target_os = "macos", target_os = "ios"), debug_assertions), allow(linker_messages))]

#[cfg(target_os = "ios")]
use nsh_platform_ios as platform;
#[cfg(target_os = "linux")]
use nsh_platform_linux as platform;
#[cfg(target_os = "macos")]
use nsh_platform_macos as platform;
#[cfg(target_os = "windows")]
use nsh_platform_windows as platform;

#[cfg(target_os = "ios")]
fn main() -> ! {
    let mut log_options = nsh_platform_apple::unified_log::Options::default();
    log_options.development = cfg!(debug_assertions);
    nsh_platform_apple::unified_log::install(log_options);
    icebow::enable_hardware_input();
    platform::set_ui_sets(vec![
        nsh_base::registry(),
        nsh_extra::registry(),
        nsh_system_controls::registry(),
        icebow::registry(),
    ]);
    platform::set_components(icebow::__nsh_native_components_ios);
    let theme = nsh_base::Theme::from_json(include_str!("../theme.json")).expect("theme.json is a valid theme");
    let app_id = "dev.icebow.app";
    let asset_base = std::env::current_exe()
        .ok()
        .and_then(|exe| {
            let exe = exe.canonicalize().unwrap_or(exe);
            exe.parent().map(|dir| dir.join("nsh/assets"))
        })
        .filter(|dir| dir.is_dir())
        .map(platform::AssetBase::Directory);
    let options = platform::AppOptions { asset_base, ..Default::default() };
    platform::run_app(
        platform::AppSource::Rust(
            platform::Root::of::<icebow::App>()
                .tokens(theme.into_tokens())
                .translations(icebow::startup_translations())
                .app_id(app_id),
        ),
        options,
    )
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn main() -> impl std::process::Termination {
    let app_id = "dev.icebow.app";
    icebow::install_desktop_logging(app_id);
    icebow::enable_fatal_engine_unwind_guard();
    icebow::enable_hardware_input();
    platform::set_ui_sets(vec![
        nsh_base::registry(),
        nsh_extra::registry(),
        nsh_system_controls::registry(),
        icebow::registry(),
    ]);
    let theme = nsh_base::Theme::from_json(include_str!("../theme.json")).expect("theme.json is a valid theme");
    let nsh_dir = std::env::current_exe().ok().and_then(|exe| {
        let exe = exe.canonicalize().unwrap_or(exe);
        #[cfg(target_os = "macos")]
        if let Some(dir) = exe
            .parent()
            .and_then(|dir| dir.parent())
            .map(|contents| contents.join("Resources/nsh"))
            .filter(|dir| dir.is_dir())
        {
            return Some(dir);
        }
        exe.parent().map(|dir| dir.join("nsh"))
    });
    let asset_base =
        nsh_dir.as_ref().map(|dir| dir.join("assets")).filter(|dir| dir.is_dir()).map(platform::AssetBase::Directory);
    let options = platform::AppOptions {
        title: "Icebow".to_owned(),
        app_id: app_id.to_owned(),
        size: (1200, 800),
        asset_base,
        limits: platform::Limits::standalone(),
        login_item: true,
        #[cfg(target_os = "windows")]
        icon: nsh_dir.as_ref().map(|dir| dir.join("icon.ico")).filter(|file| file.is_file()),
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        schemes: vec!["icebow1".to_owned(), "rex".to_owned()],
        ..Default::default()
    };
    platform::run_app(
        platform::AppSource::Rust(
            platform::Root::of::<icebow::App>()
                .tokens(theme.into_tokens())
                .translations(icebow::startup_translations())
                .app_id(app_id),
        ),
        options,
    )
}

#[cfg(not(any(target_os = "ios", target_os = "linux", target_os = "macos", target_os = "windows")))]
compile_error!("Run this binary on macOS, iOS, Windows or Linux; use nsh run for other targets.");
