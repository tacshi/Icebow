//! Android `libnsh.so` entrypoint for fast Cargo debug APK builds.
//!
//! Builds directly on the workspace's `dev` profile without running
//! `nsh package`'s host `describe` binary or fat-LTO `runner` profile.

#[cfg(target_os = "android")]
nsh::ui_sets!(vec![nsh_base::registry(), icebow::registry(), nsh_extra::registry(), nsh_system_controls::registry(),]);

#[cfg(target_os = "android")]
nsh::components!(app_components);

#[cfg(target_os = "android")]
nsh::main!(app_root());

#[cfg(target_os = "android")]
fn app_components(components: &nsh::Components) {
    icebow::__nsh_native_components_android(components);
    nsh_system_controls::__nsh_native_components_android(components);
}

#[cfg(target_os = "android")]
fn app_root() -> nsh_core::element::Root {
    let theme = nsh_base::Theme::from_json(include_str!("../../../theme.json")).expect("theme.json is a valid theme");
    nsh_core::element::Root::of::<icebow::App>()
        .tokens(theme.into_tokens())
        .translations(icebow::translations())
        .app_id("dev.icebow.app")
        .app_info_json(concat!(
            "{\"id\":\"dev.icebow.app\",\"name\":\"Icebow\",\"version\":\"",
            env!("CARGO_PKG_VERSION"),
            "\",\"build\":1,\"development\":true}"
        ))
        .url_schemes(["icebow1", "rex"])
}
