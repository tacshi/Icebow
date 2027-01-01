//! Headless UI tests for plugin webhooks in Settings → Plugins at desktop and phone widths.

use icebow_client::{Link, Update};
use icebow_proto::{
    HostSettings, PluginSecretStatus, PluginSummary, PluginWebhookState, PluginWebhookStatus, PluginWebhookSummary,
    PluginWebhookVerifyKind,
};
use nsh_core::{
    geometry::Points,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

use super::super::{PLUGINS, body, workspace::Aim};
use crate::{
    desk::Desk,
    i18n::{tr_args_string, tr_string},
};

const URL_LINEAR: &str = "https://hooks.icebow.dev/6gHrBRupAPjyBUgpn_jSckUKi_6YLbXZ/AbCdEfGhIjKlMnOpQrStUvWxYz012345";
const URL_STRIPE: &str = "https://hooks.icebow.dev/6gHrBRupAPjyBUgpn_jSckUKi_6YLbXZ/ZyXwVuTsRqPoNmLkJiHgFeDcBa987654";

fn webhook_settings() -> Update {
    let mut plugin: PluginSummary = serde_json::from_value(serde_json::json!({
        "id": "linear-hooks",
        "name": "Linear Hooks",
        "version": "1.0.0",
        "tier": "subprocess",
        "enabled": true,
        "source": { "kind": "local_dir" },
    }))
    .expect("sample webhook plugin");
    plugin.secrets = vec![PluginSecretStatus {
        key: "WEBHOOK_SECRET".into(),
        label: "Webhook secret".into(),
        description: String::new(),
        configured: false,
        secret_version: 0,
    }];
    plugin.webhooks = vec![
        PluginWebhookSummary {
            id: "issues".into(),
            label: "Linear issues".into(),
            url: URL_LINEAR.into(),
            verify: PluginWebhookVerifyKind::HmacSha256,
            secret_key: "WEBHOOK_SECRET".into(),
            secret_missing: true,
        },
        PluginWebhookSummary {
            id: "billing".into(),
            label: "Stripe events".into(),
            url: URL_STRIPE.into(),
            verify: PluginWebhookVerifyKind::Plugin,
            secret_key: String::new(),
            secret_missing: false,
        },
    ];
    plugin.webhook_status =
        Some(PluginWebhookStatus { state: PluginWebhookState::Disconnected, reason: "Relay timed out".into() });
    Update::Settings(Box::new(HostSettings {
        name: "TestMac".into(),
        supports_plugins: true,
        plugins: vec![plugin],
        ..HostSettings::default()
    }))
}

fn render_webhooks_page(width: f32) -> impl IntoElement {
    nsh_core::element::desktop::window().id("main").open(true).content(move || {
        let root = std::env::temp_dir().join(format!(
            "icebow-settings-webhooks-{}-{:?}-{}",
            std::process::id(),
            std::thread::current().id(),
            width as u32,
        ));
        let home = root.join("host");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(&[home]);
        let own = desk.current();
        own.hear_for_test(Update::Link(Link::Connected));
        own.hear_for_test(webhook_settings());
        cleanup(move || {
            own.end();
            let _ = std::fs::remove_dir_all(&root);
        });
        let open = signal(Some(PLUGINS));
        let aim = signal(Some(Aim::Plugin("linear-hooks".to_owned())));
        let part = dynamic(move || {
            let part = open.get().unwrap_or(PLUGINS);
            untracked(|| body(desk, open, part, aim))
        });
        view().w(px(width)).p_3().child(part)
    })
}

fn verify_webhooks_ui(mut app: Headless, max_x: f32) -> Result<(), String> {
    app.wait_for("id:settings-plugin-webhooks-linear-hooks")?;
    app.wait_for("text:Connection down: Relay timed out")?;
    app.wait_for("text:Linear issues")?;
    app.wait_for("text:Stripe events")?;
    app.wait_for("text:Checked by plugin")?;
    app.wait_for("text:Nothing is delivered until WEBHOOK_SECRET is set below.")?;
    app.wait_for("id:settings-plugin-webhook-copy-linear-hooks-issues")?;
    app.wait_for("id:settings-plugin-webhook-replace-linear-hooks")?;

    let copy_bounds =
        app.screen().layout("id:settings-plugin-webhook-copy-linear-hooks-issues")?.ok_or("missing Copy")?.bounds;
    let replace_bounds =
        app.screen().layout("id:settings-plugin-webhook-replace-linear-hooks")?.ok_or("missing Replace")?.bounds;
    assert!(
        copy_bounds.origin.x.0 + copy_bounds.size.width.0 <= max_x + 1.0,
        "Copy button overflows width {max_x}: {copy_bounds:?}"
    );
    assert!(
        replace_bounds.origin.x.0 + replace_bounds.size.width.0 <= max_x + 1.0,
        "Replace button overflows width {max_x}: {replace_bounds:?}"
    );
    assert!(
        copy_bounds.origin.x.0 + copy_bounds.size.width.0 <= replace_bounds.origin.x.0 + 0.5
            || copy_bounds.origin.y.0 + copy_bounds.size.height.0 <= replace_bounds.origin.y.0 + 0.5,
        "Copy and Replace buttons must not overlap: copy={copy_bounds:?}, replace={replace_bounds:?}"
    );

    // Copy flips label to "Copied".
    app.press("id:settings-plugin-webhook-copy-linear-hooks-issues")?;
    app.wait_for("text:Copied")?;

    // Replace asks for destructive confirmation before acting.
    let saw_dialog = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let saw_clone = saw_dialog.clone();
    app.on_dialog(move |req| {
        if req.title == Some(tr_args_string("settings.plugins.webhooks.replace_all_title", &[("count", &2)])) {
            saw_clone.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        nsh_testing::DialogAnswer::Press(tr_string("settings.plugins.webhooks.replace"))
    });
    app.press("id:settings-plugin-webhook-replace-linear-hooks")?;
    assert!(
        saw_dialog.load(std::sync::atomic::Ordering::SeqCst),
        "Replace must confirm with the user before making new keys"
    );
    Ok(())
}

#[test]
fn settings_webhooks_page_renders_and_confirms_replace_at_desktop_width() -> Result<(), String> {
    #[component]
    fn DesktopWebhooksBench() -> impl IntoElement {
        render_webhooks_page(720.0)
    }

    let mut cfg = EngineConfig::new(Root::of::<DesktopWebhooksBench>());
    cfg.environment.os = Os::MacOs;
    cfg.environment.idiom = Idiom::Desktop;
    cfg.viewport = nsh_core::Size::new(Points(760.0), Points(1600.0));
    let app = Headless::start(cfg).map_err(|e| e.to_string())?;
    verify_webhooks_ui(app, 760.0)
}

#[test]
fn settings_webhooks_page_fits_and_confirms_replace_at_phone_width() -> Result<(), String> {
    #[component]
    fn PhoneWebhooksBench() -> impl IntoElement {
        render_webhooks_page(375.0)
    }

    let mut cfg = EngineConfig::new(Root::of::<PhoneWebhooksBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.viewport = nsh_core::Size::new(Points(375.0), Points(1200.0));
    let app = Headless::start(cfg).map_err(|e| e.to_string())?;
    verify_webhooks_ui(app, 375.0)
}

fn render_webhooks_state_page(state: PluginWebhookState) -> impl IntoElement {
    nsh_core::element::desktop::window().id("main").open(true).content(move || {
        let root = std::env::temp_dir().join(format!(
            "icebow-settings-webhooks-state-{}-{:?}-{state:?}",
            std::process::id(),
            std::thread::current().id(),
        ));
        let home = root.join("host");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(&[home]);
        let own = desk.current();
        own.hear_for_test(Update::Link(Link::Connected));
        let mut plugin: PluginSummary = serde_json::from_value(serde_json::json!({
            "id": "linear-hooks",
            "name": "Linear Hooks",
            "version": "1.0.0",
            "tier": "subprocess",
            "enabled": true,
            "source": { "kind": "local_dir" },
        }))
        .expect("sample plugin");
        plugin.webhooks = vec![PluginWebhookSummary {
            id: "issues".into(),
            label: "Linear issues".into(),
            url: String::new(),
            verify: PluginWebhookVerifyKind::Plugin,
            secret_key: String::new(),
            secret_missing: false,
        }];
        plugin.webhook_status = Some(PluginWebhookStatus { state, reason: String::new() });
        own.hear_for_test(Update::Settings(Box::new(HostSettings {
            name: "TestMac".into(),
            supports_plugins: true,
            plugins: vec![plugin],
            ..HostSettings::default()
        })));
        cleanup(move || {
            own.end();
            let _ = std::fs::remove_dir_all(&root);
        });
        let open = signal(Some(PLUGINS));
        let aim = signal(Some(Aim::Plugin("linear-hooks".to_owned())));
        let part = dynamic(move || {
            let part = open.get().unwrap_or(PLUGINS);
            untracked(|| body(desk, open, part, aim))
        });
        view().w(px(720.0)).p_3().child(part)
    })
}

#[test]
fn settings_webhooks_shows_localized_waiting_and_unreadable_key_states() -> Result<(), String> {
    #[component]
    fn WaitingWebhooksBench() -> impl IntoElement {
        render_webhooks_state_page(PluginWebhookState::WaitingForKeys)
    }

    #[component]
    fn LockedWebhooksBench() -> impl IntoElement {
        render_webhooks_state_page(PluginWebhookState::KeysUnreadable)
    }

    let start_desktop = |root: Root| -> Result<Headless, String> {
        let mut cfg = EngineConfig::new(root);
        cfg.environment.os = Os::MacOs;
        cfg.environment.idiom = Idiom::Desktop;
        cfg.viewport = nsh_core::Size::new(Points(760.0), Points(1600.0));
        Headless::start(cfg).map_err(|e| e.to_string())
    };

    let mut waiting = start_desktop(Root::of::<WaitingWebhooksBench>())?;
    waiting.wait_for("text:Waiting for keys")?;
    waiting.wait_for("text:Waiting for webhook keys from a paired computer.")?;

    let mut locked = start_desktop(Root::of::<LockedWebhooksBench>())?;
    locked.wait_for("text:Keys locked")?;
    locked.wait_for("text:Could not read webhook keys from the system keychain. Unlock it or reload this plugin; existing addresses are kept.")?;
    Ok(())
}
