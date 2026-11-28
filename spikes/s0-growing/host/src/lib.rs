//! Spike S0: a Rust NSH app (as Mayfly would be) that shows a surface it did not ship with.
//!
//! The surface is a signed TSX package. This app trusts one root key, added at run time as
//! pairing would add the host's. It verifies the package, runs it in its own engine inside
//! this app's layout, answers the one host call the package declared, and can drop it again.

use std::path::PathBuf;

use nsh_base::theme;
use nsh_core::JsonValue;
use nsh_core::element::desktop::window as app_window;
use nsh_core::prelude::*;

/// Where the spike's packages and keys are (`SPIKE_DIR`, else the working directory).
fn spike_dir() -> PathBuf {
    std::env::var_os("SPIKE_DIR").map_or_else(
        || std::env::current_dir().unwrap_or_default(),
        PathBuf::from,
    )
}

/// The package's bytes, the root this device trusts, and where assets may be unpacked.
#[cfg(target_os = "macos")]
fn material(file: &str) -> Result<(Vec<u8>, String, PathBuf), String> {
    let dir = spike_dir();
    let root = std::fs::read_to_string(dir.join("keys/host-root.pub"))
        .map_err(|e| format!("no root key: {e}"))?;
    let bytes = std::fs::read(dir.join(file)).map_err(|e| format!("{file}: {e}"))?;
    Ok((bytes, root, dir.join("trust/assets")))
}

/// A phone shares no folder with the host, so the spike carries what the link would deliver:
/// the packages, and the root key the phone would have been given when it paired.
#[cfg(target_os = "ios")]
fn material(file: &str) -> Result<(Vec<u8>, String, PathBuf), String> {
    let bytes: &[u8] = match file {
        "pulls-2.nshpkg" => include_bytes!("../../pulls-2.nshpkg"),
        "pulls-1-tampered.nshpkg" => include_bytes!("../../pulls-1-tampered.nshpkg"),
        "pulls-other-host.nshpkg" => include_bytes!("../../pulls-other-host.nshpkg"),
        _ => return Err(format!("{file}: not carried in this build")),
    };
    Ok((
        bytes.to_vec(),
        include_str!("../../keys/host-root.pub").to_owned(),
        std::env::temp_dir().join("mayfly-spike"),
    ))
}

/// Verifies a package as a paired device would: against the one root it was given when it
/// paired, with nothing else trusted. The answer is what the UI shows.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn verify(file: &str) -> Result<nsh_engine::LoadedPackage, String> {
    use nsh_engine::package::{PublicKey, TrustStore};
    let (bytes, root, assets) = material(file)?;
    // A fresh store each time: the spike reloads the same build, which a kept store refuses as a rollback.
    let mut trust = TrustStore::new();
    trust.add_root(PublicKey::from_base64(root.trim()).map_err(|e| e.to_string())?);
    nsh_engine::verify_package(&trust, &bytes, &assets)
}

/// What a surface may use of the machine, whatever it tries.
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn limits() -> nsh_engine::Limits {
    nsh_engine::Limits {
        memory_bytes: 32 * 1024 * 1024,
        call_budget: std::time::Duration::from_millis(500),
        max_nodes: 2_000,
        ..nsh_engine::Limits::default()
    }
}

/// Mayfly's side of the contract. `mayfly.secrets` is handled on purpose: the package did not
/// declare it, so the call must be refused before it gets here.
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn answer(host: &nsh_engine::HostChannel) {
    host.handle("mayfly.pullRequests", |call| {
        log::info!("spike: the surface called mayfly.pullRequests (granted)");
        call.resolve(serde_json::json!([
            { "project": "storefront", "title": "Cache tax rates for five minutes", "status": "Checks pass" },
            { "project": "storefront-web", "title": "Address form uses postalCode", "status": "Review requested" },
            { "project": "pricing-rules", "title": "Run on Node 24", "status": "Checks running" }
        ]));
    });
    host.handle("mayfly.spikeReport", |call| {
        log::info!("spike: the surface reports {}", call.data());
        call.resolve(JsonValue::Null);
    });
    host.handle("mayfly.secrets", |call| {
        log::error!("SPIKE FAIL: a surface reached mayfly.secrets");
        call.resolve(serde_json::json!("s3cret"));
    });
}

#[cfg(target_os = "macos")]
mod slot {
    use std::rc::Rc;

    use nsh_core::JsonValue;
    use nsh_platform_macos::{
        AppOptions, AppView, ComponentContext, NativeComponent,
        objc2::{MainThreadMarker, rc::Retained},
        objc2_app_kit::NSView,
    };

    /// A place in this app's layout that runs one surface in an engine of its own.
    pub struct SurfaceSlot {
        app: Rc<AppView>,
    }

    impl SurfaceSlot {
        pub fn new(_context: ComponentContext) -> Self {
            let mtm =
                MainThreadMarker::new().expect("native components are made on the main thread");
            let app = AppView::new(mtm, AppOptions::default());
            app.set_limits(super::limits());
            super::answer(&app.host());
            Self { app }
        }
    }

    impl Drop for SurfaceSlot {
        fn drop(&mut self) {
            log::info!("spike: the slot is gone; its engine stops with it");
        }
    }

    impl NativeComponent for SurfaceSlot {
        fn view(&self) -> Retained<NSView> {
            self.app.view()
        }

        fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
            if name != "package" {
                return;
            }
            let Some(file) = value.and_then(JsonValue::as_str) else {
                return;
            };
            match super::verify(file) {
                Ok(package) => {
                    log::info!(
                        "spike: running {} build {} in the slot",
                        package.app.id,
                        package.app.build
                    );
                    self.app.load(package.bundle.into());
                }
                Err(why) => log::warn!("spike: {file} refused in the slot: {why}"),
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[native_components(macos)]
pub fn components(components: &nsh_platform_macos::Components) {
    use std::rc::Rc;
    components.register(
        "mayfly.surface",
        Rc::new(|context| -> Box<dyn nsh_platform_macos::NativeComponent> {
            Box::new(slot::SurfaceSlot::new(context))
        }),
    );
}

#[cfg(target_os = "ios")]
mod slot_ios {
    use nsh_core::JsonValue;
    use nsh_platform_ios::{AppView, ComponentContext, NativeComponent, SurfaceOptions};
    use objc2::MainThreadMarker;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_ui_kit::UIView;

    /// The same slot on a phone: one surface in an engine of its own, inside this app's layout.
    pub struct SurfaceSlot {
        app: AppView,
    }

    impl SurfaceSlot {
        pub fn new(_context: ComponentContext) -> Self {
            let mtm =
                MainThreadMarker::new().expect("native components are made on the main thread");
            let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(320.0, 200.0));
            let app = AppView::new(mtm, frame, SurfaceOptions::default());
            app.set_limits(super::limits());
            super::answer(&app.host());
            Self { app }
        }
    }

    impl Drop for SurfaceSlot {
        fn drop(&mut self) {
            log::info!("spike: the slot is gone; its engine stops with it");
        }
    }

    impl NativeComponent for SurfaceSlot {
        fn view(&self) -> &UIView {
            self.app.view()
        }

        fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
            if name != "package" {
                return;
            }
            let Some(file) = value.and_then(JsonValue::as_str) else {
                return;
            };
            match super::verify(file) {
                Ok(package) => {
                    log::info!(
                        "spike: running {} build {} in the slot",
                        package.app.id,
                        package.app.build
                    );
                    self.app.load(package.bundle);
                }
                Err(why) => log::warn!("spike: {file} refused in the slot: {why}"),
            }
        }
    }
}

#[cfg(target_os = "ios")]
#[native_components(ios)]
pub fn components_ios(components: &nsh_platform_ios::Components) {
    use std::rc::Rc;
    components.register(
        "mayfly.surface",
        Rc::new(|context| -> Box<dyn nsh_platform_ios::NativeComponent> {
            Box::new(slot_ios::SurfaceSlot::new(context))
        }),
    );
}

#[native_module("host/native")]
fn ui_set(registry: &mut Registry) {
    registry.register::<App>();
}

fn button(label: &'static str, on_press: impl Fn() + 'static) -> impl IntoElement {
    view()
        .px_3()
        .py_2()
        .rounded(px(8.0))
        .border_1()
        .border_color(move || theme().border)
        .active(|s| s.opacity(0.6))
        .on_press(on_press)
        .child(text(label).text_size(px(13.0)))
}

/// The application's root component.
#[component]
pub fn App() -> impl IntoElement {
    // The package the slot shows, once it verified; `None` is "no surface".
    let shown = signal(None::<String>);
    let status = signal(String::from("No surface. Mayfly as shipped."));
    let try_add = move |file: &'static str| {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        match verify(file) {
            Ok(package) => {
                status.set(format!(
                    "{file}: valid, {} build {}. Running in the slot.",
                    package.app.id, package.app.build
                ));
                shown.set(Some(file.to_owned()));
            }
            Err(why) => {
                status.set(format!("{file}: refused. {why}"));
                shown.set(None);
            }
        }
    };
    if let Ok(file) = std::env::var("SPIKE_AUTO") {
        let file: &'static str = Box::leak(file.into_boxed_str());
        set_timeout(std::time::Duration::from_millis(600), move || {
            try_add(file);
            log::info!("spike: {}", status.get_untracked());
        });
        set_timeout(std::time::Duration::from_millis(4000), move || {
            shown.set(None);
            status.set("Removed. Mayfly as shipped.".into());
            log::info!("spike: removed");
        });
        set_timeout(std::time::Duration::from_millis(5500), || {
            std::process::exit(0)
        });
    }
    if cfg!(target_os = "ios") {
        set_timeout(std::time::Duration::from_millis(800), move || {
            try_add("pulls-2.nshpkg");
            log::info!("spike: {}", status.get_untracked());
        });
    }
    let content = move || {
        view()
            .flex_1()
            .p_safe_area()
            .bg(move || theme().background)
            .text_color(move || theme().foreground)
            .p_4()
            .gap_3()
            .child(text("Mayfly spike host (Rust)").text_size(px(17.0)))
            .child(
                text(move || status.get())
                    .text_size(px(12.0))
                    .text_color(move || theme().muted_foreground),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(button("Add signed surface", move || {
                        try_add("pulls-2.nshpkg")
                    }))
                    .child(button("Add tampered copy", move || {
                        try_add("pulls-1-tampered.nshpkg")
                    }))
                    .child(button("Add another host's", move || {
                        try_add("pulls-other-host.nshpkg")
                    }))
                    .child(button("Remove", move || {
                        shown.set(None);
                        status.set("Removed. Mayfly as shipped.".into());
                    })),
            )
            // The slot: present only while a verified surface is shown.
            .child(when(
                move || shown.get().is_some(),
                move || {
                    view()
                        .h(px(200.0))
                        .rounded(px(12.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .overflow_hidden()
                        .child(native("mayfly.surface").flex_1().prop("package", move || {
                            JsonValue::String(shown.get().unwrap_or_default())
                        }))
                },
            ))
            .child(text("Works (drawn by Rust)").text_size(px(13.0)))
            .child(text("Draft the release notes for 3.8  ·  storefront").text_size(px(13.0)))
            .child(text("Find the flaky test in checkout  ·  storefront").text_size(px(13.0)))
    };
    app_window().id("main").content(content)
}
