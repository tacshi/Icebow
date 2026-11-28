//! Spike S1: a device's view of the link. One screen: the host's terminal (NSH's `Terminal`),
//! a page served on the host and reached through the tunnel (a web view on this device's
//! loopback), and a surface whose package arrived over the link (the S0 slot).

use std::sync::Mutex;

use link::{Link, Ticket};
use nsh_base::{Terminal, TerminalApi, TerminalEvent, terminal, theme};
use nsh_core::JsonValue;
use nsh_core::element::desktop::window as app_window;
use nsh_core::prelude::*;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// On a real phone this is what scanning the host's QR code gives. The spike reads the file
/// the host wrote, which a Mac app and the simulator can both see.
const TICKET: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ticket.txt");
/// The port on the host's loopback that the page is served on.
const PAGE_PORT: u16 = 4173;

/// The surface package and the host's signing root, as they came over the link.
static SURFACE: Mutex<Option<(Vec<u8>, String)>> = Mutex::new(None);

enum FromLink {
    Status(String),
    Output(Vec<u8>),
    Page(String),
    Surface,
}

enum ToLink {
    Typed(Vec<u8>),
    Size(u16, u16),
}

/// The link runs on a runtime of its own and keeps trying: a device that slept or lost its
/// network comes back by dialing again, and the host replays the terminal.
fn start_link(ui: UnboundedSender<FromLink>, mut from_ui: UnboundedReceiver<ToLink>) {
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        runtime.block_on(async move {
            let mut size = (80, 24);
            loop {
                let _ = ui.send(FromLink::Status("Looking for the host…".into()));
                if let Err(why) = session(&ui, &mut from_ui, &mut size).await {
                    log::warn!("spike: link lost: {why:#}");
                    let _ = ui.send(FromLink::Status(format!(
                        "Link lost ({why}). Dialing again…"
                    )));
                }
                tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            }
        });
    });
}

async fn session(
    ui: &UnboundedSender<FromLink>,
    from_ui: &mut UnboundedReceiver<ToLink>,
    size: &mut (u16, u16),
) -> anyhow::Result<()> {
    let ticket = Ticket::decode(&std::fs::read_to_string(TICKET)?)?;
    let name = if cfg!(target_os = "ios") {
        "iPhone"
    } else {
        "Mac app"
    };
    let link = Link::connect(&ticket, name).await?;
    log::info!("spike: paired with {}", link.host_name);
    let _ = ui.send(FromLink::Status(format!(
        "Paired with {} over the link.",
        link.host_name
    )));

    let local = link.serve_tunnel(PAGE_PORT).await?;
    log::info!("spike: the host's port {PAGE_PORT} is at {local} on this device");
    let _ = ui.send(FromLink::Page(format!("http://{local}/index.html")));

    let package = link.fetch_package("pulls-2.nshpkg").await?;
    log::info!(
        "spike: a package of {} bytes arrived over the link",
        package.len()
    );
    *SURFACE.lock().unwrap() = Some((package, ticket.surface_root.clone()));
    let _ = ui.send(FromLink::Surface);

    // Use the size the terminal view reported, if it has by now.
    while let Ok(message) = from_ui.try_recv() {
        if let ToLink::Size(cols, rows) = message {
            *size = (cols, rows);
        }
    }
    let (mut send, mut recv) = link.open_term(size.0, size.1).await?;
    // The host replays what was on the terminal: start from a clean screen.
    let _ = ui.send(FromLink::Output(b"\x1bc".to_vec()));
    log::info!("spike: terminal attached at {}x{}", size.0, size.1);
    // Without a pointer to drive the window: type one command, as the view's `on_data` would.
    if let Ok(line) = std::env::var("SPIKE_TYPE") {
        send.write_all(format!("{line}\n").as_bytes()).await?;
    }
    if let Ok(seconds) = std::env::var("SPIKE_EXIT_AFTER") {
        let seconds: u64 = seconds.parse().unwrap_or(8);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
            std::process::exit(0);
        });
    }
    let mut seen = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        tokio::select! {
            read = recv.read(&mut chunk) => match read? {
                Some(n) => {
                    seen.extend_from_slice(&chunk[..n]);
                    if seen.windows(9).any(|w| w == b"typed-42!") {
                        log::info!("spike: the terminal showed the answer to what was typed");
                        seen.clear();
                    }
                    let _ = ui.send(FromLink::Output(chunk[..n].to_vec()));
                }
                None => anyhow::bail!("the host closed the terminal"),
            },
            message = from_ui.recv() => match message {
                Some(ToLink::Typed(bytes)) => send.write_all(&bytes).await?,
                Some(ToLink::Size(cols, rows)) => *size = (cols, rows),
                None => return Ok(()),
            },
        }
    }
}

/// Verifies the package that came over the link against the root that came with the pairing.
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn verify() -> Result<nsh_engine::LoadedPackage, String> {
    use nsh_engine::package::{PublicKey, TrustStore};
    let (bytes, root) = SURFACE
        .lock()
        .unwrap()
        .clone()
        .ok_or("no package has arrived")?;
    let mut trust = TrustStore::new();
    trust.add_root(PublicKey::from_base64(root.trim()).map_err(|e| e.to_string())?);
    nsh_engine::verify_package(
        &trust,
        &bytes,
        &std::env::temp_dir().join("mayfly-spike-s1"),
    )
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn limits() -> nsh_engine::Limits {
    nsh_engine::Limits {
        memory_bytes: 32 * 1024 * 1024,
        call_budget: std::time::Duration::from_millis(500),
        max_nodes: 2_000,
        ..nsh_engine::Limits::default()
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn answer(host: &nsh_engine::HostChannel) {
    host.handle("mayfly.pullRequests", |call| {
        log::info!("spike: the surface called mayfly.pullRequests (granted)");
        call.resolve(serde_json::json!([
            { "project": "storefront", "title": "Cache tax rates for five minutes", "status": "Checks pass" },
            { "project": "pricing-rules", "title": "Run on Node 24", "status": "Checks running" }
        ]));
    });
    host.handle("mayfly.spikeReport", |call| {
        log::info!("spike: the surface reports {}", call.data());
        call.resolve(JsonValue::Null);
    });
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn run_in(load: impl FnOnce(nsh_engine::Bundle)) {
    match verify() {
        Ok(package) => {
            log::info!(
                "spike: the package from the link verified; running {} build {}",
                package.app.id,
                package.app.build
            );
            load(package.bundle);
        }
        Err(why) => log::warn!("spike: the package from the link was refused: {why}"),
    }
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

    pub struct SurfaceSlot {
        app: Rc<AppView>,
    }

    impl SurfaceSlot {
        pub fn new(_context: ComponentContext) -> Self {
            let app = AppView::new(
                MainThreadMarker::new().expect("the main thread"),
                AppOptions::default(),
            );
            app.set_limits(super::limits());
            super::answer(&app.host());
            Self { app }
        }
    }

    impl NativeComponent for SurfaceSlot {
        fn view(&self) -> Retained<NSView> {
            self.app.view()
        }

        fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
            if name == "package" && value.is_some() {
                super::run_in(|bundle| self.app.load(bundle.into()));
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

    pub struct SurfaceSlot {
        app: AppView,
    }

    impl SurfaceSlot {
        pub fn new(_context: ComponentContext) -> Self {
            let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(320.0, 160.0));
            let app = AppView::new(
                MainThreadMarker::new().expect("the main thread"),
                frame,
                SurfaceOptions::default(),
            );
            app.set_limits(super::limits());
            super::answer(&app.host());
            Self { app }
        }
    }

    impl NativeComponent for SurfaceSlot {
        fn view(&self) -> &UIView {
            self.app.view()
        }

        fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
            if name == "package" && value.is_some() {
                super::run_in(|bundle| self.app.load(bundle));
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

#[native_module("app/native")]
fn ui_set(registry: &mut Registry) {
    registry.register::<App>();
}

fn label(what: &'static str) -> impl IntoElement {
    text(what)
        .text_size(px(12.0))
        .text_color(move || theme().muted_foreground)
}

/// The application's root component.
#[component]
pub fn App() -> impl IntoElement {
    let status = signal(String::from("Starting…"));
    let page = signal(None::<String>);
    let surface = signal(false);
    let term = component_ref::<Terminal>();

    let (ui, mut from_link) = unbounded_channel();
    let (to_link, from_ui) = unbounded_channel();
    start_link(ui, from_ui);
    // The engine thread owns the signals and the terminal: link messages are applied here.
    spawn(async move {
        while let Some(message) = from_link.recv().await {
            match message {
                FromLink::Status(text) => status.set(text),
                FromLink::Output(bytes) => {
                    if let Some(api) = term.api::<TerminalApi>() {
                        api.write_bytes(&bytes);
                    }
                }
                FromLink::Page(url) => page.set(Some(url)),
                FromLink::Surface => surface.set(true),
            }
        }
    });

    let typed = to_link.clone();
    let sized = to_link;
    let content = move || {
        let typed = typed.clone();
        let sized = sized.clone();
        view()
            .flex_1()
            .p_safe_area()
            .bg(move || theme().background)
            .text_color(move || theme().foreground)
            .child(
                view()
                    .flex_1()
                    .p_3()
                    .gap_2()
                    .child(text(move || status.get()).text_size(px(13.0)))
                    .child(label("The host's terminal, over the link"))
                    .child(
                        view()
                            .h(px(200.0))
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(move || theme().border)
                            .overflow_hidden()
                            .p_2()
                            .child(
                                terminal()
                                    .component_ref(&term)
                                    .flex_1()
                                    .on_data(move |data: &SharedString| {
                                        let _ = typed.send(ToLink::Typed(data.as_bytes().to_vec()));
                                    })
                                    .on_resize(move |event: &TerminalEvent| {
                                        if let TerminalEvent::Resize(cols, rows) = event {
                                            let _ = sized
                                                .send(ToLink::Size(*cols as u16, *rows as u16));
                                        }
                                    }),
                            ),
                    )
                    .child(label("A page served on the host, through the tunnel"))
                    .child(
                        view()
                            .flex_1()
                            .min_h(px(160.0))
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(move || theme().border)
                            .overflow_hidden()
                            .child(when(
                                move || page.get().is_some(),
                                move || web_view(move || page.get().unwrap_or_default()).flex_1(),
                            )),
                    )
                    .child(label("A surface whose package came over the link"))
                    .child(
                        view()
                            .h(px(120.0))
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(move || theme().border)
                            .overflow_hidden()
                            .child(when(
                                move || surface.get(),
                                || {
                                    native("mayfly.surface")
                                        .flex_1()
                                        .prop("package", JsonValue::String("from the link".into()))
                                },
                            )),
                    ),
            )
    };
    app_window().id("main").content(content)
}
