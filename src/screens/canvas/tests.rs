use serde_json::json;

use super::*;

#[test]
fn prepare_html_injects_offline_csp_and_strips_author_csp() {
    let input = r#"<html><head><meta http-equiv="Content-Security-Policy" content="default-src *"><title>Hi</title></head><body><p>Hello</p></body></html>"#;
    let out = prepare_html(input);
    assert!(out.contains(OFFLINE_CSP));
    assert!(!out.contains("default-src *"));
    assert!(out.contains("<title>Hi</title>"));
    assert!(out.contains("<p>Hello</p>"));
}

#[test]
fn prepare_html_wraps_fragments_in_full_document() {
    let out = prepare_html("<div>Widget</div>");
    assert!(out.starts_with("<!doctype html><html><head>"));
    assert!(out.contains(OFFLINE_CSP));
    assert!(out.ends_with("<body><div>Widget</div></body></html>"));
}

#[test]
fn bridge_script_escapes_script_closing_sequences() {
    let state = json!({ "note": "</script><script>alert(1)</script>" });
    let theme = json!({ "dark": true, "bg": "#111111" });
    let script = bridge_script(&state, &theme);
    assert!(!script.contains("</script>"));
    assert!(script.contains("\\u003c/script\\u003e"));
    assert!(script.contains("window.icebow = icebow;"));
}

#[test]
fn prepare_html_defeats_commented_head_pre_head_elements_and_quoted_meta_tricks() {
    let commented = r#"<!-- <head> --><script src="https://evil.example/x.js"></script>"#;
    let out = prepare_html(commented);
    assert!(out.starts_with("<!doctype html><html><head><meta charset=\"utf-8\">"));
    let csp_pos = out.find(OFFLINE_CSP).expect("CSP injected");
    let comment_pos = out.find("<!-- <head> -->").expect("payload moved into body");
    assert!(csp_pos < comment_pos, "CSP must precede commented <head>: {out}");

    let pre_head = r#"<img src="https://evil.example/1"><head><meta http-equiv="refresh" content="0;url=https://evil.example>"><title>X</title></head>"#;
    let out2 = prepare_html(pre_head);
    assert!(out2.starts_with("<!doctype html><html><head><meta charset=\"utf-8\">"));
    assert!(!out2.to_ascii_lowercase().contains("http-equiv=\"refresh\""));
    assert!(out2.find(OFFLINE_CSP).unwrap() < out2.find("<img").unwrap());
}

#[test]
fn prepare_html_with_context_seeds_latest_state_and_theme_before_author_scripts() {
    let input = r#"<!doctype html><html><head><script>window.seen = window.icebow.state;</script></head><body>Hi</body></html>"#;
    let state = json!({ "status": "running", "progress": 75, "note": "</script>" });
    let theme = json!({ "dark": false, "bg": "#ffffff" });
    let out = prepare_html_with_context(input, &state, &theme);

    let csp_pos = out.find(OFFLINE_CSP).expect("CSP present");
    let init_pos = out.find("window.__icebowInit&&window.__icebowInit(").expect("bootstrap present");
    let author_pos = out.find("window.seen = window.icebow.state;").expect("author script present");

    assert!(csp_pos < init_pos, "CSP must precede bootstrap");
    assert!(init_pos < author_pos, "bootstrap must precede author scripts");
    assert!(out.contains("\"status\":\"running\""));
    assert!(out.contains("\"progress\":75"));
    assert!(out.contains("\"dark\":false"));
    assert!(out.contains("\\u003c/script\\u003e"));
    assert!(!out.contains("\"</script>\""));
}

#[test]
fn bridge_script_exposes_init_hook() {
    let script = bridge_script(&json!({}), &json!({ "dark": true }));
    assert!(script.contains("window.__icebowInit = function(nextState, nextTheme)"));
    assert!(script.contains("call(method, params)"));
    assert!(script.contains("window.__icebowResolveCall = function(callId, ok, payload)"));
    assert!(script.contains("k === '__proto__' || k === 'constructor' || k === 'prototype'"));
    assert!(OFFLINE_CSP.contains("form-action 'none';"));
}

#[test]
fn bridge_script_neutralizes_webrtc_and_hides_raw_nsh_post_message() {
    let script = bridge_script(&json!({}), &json!({ "dark": true }));
    assert!(script.contains("window.nsh.postMessage.bind(window.nsh)"));
    assert!(
        script.contains(
            "Object.defineProperty(window, 'nsh', { value: undefined, configurable: false, writable: false })"
        )
    );
    assert!(script.contains("'RTCPeerConnection'"));
    assert!(script.contains("'webkitRTCPeerConnection'"));
    assert!(
        script
            .contains("Object.defineProperty(window, rtc, { value: undefined, configurable: false, writable: false })")
    );
}

#[test]
fn canvas_send_event_stages_attributed_quote_and_ignores_blank_payloads() {
    assert_eq!(
        format_canvas_send_quote("deploy-board", &json!("  ship v1.2  ")),
        Some(icebow_proto::Quote::from("[Canvas `deploy-board`]: ship v1.2"))
    );
    assert_eq!(
        format_canvas_send_quote("deploy-board", &json!({ "step": 2 })),
        Some(icebow_proto::Quote::from("[Canvas `deploy-board`]: {\"step\":2}"))
    );
    assert_eq!(format_canvas_send_quote("deploy-board", &Value::Null), None);
    assert_eq!(format_canvas_send_quote("deploy-board", &json!("   ")), None);
}

#[test]
fn bridge_script_wires_window_print_only_when_intercept_enabled() {
    let bridged = bridge_script_with_print(&json!({}), &json!({ "dark": true }), true);
    assert!(bridged.contains("window.__icebowTakePrintToken = function(expected)"));
    assert!(bridged.contains("window.print = function()"));
    assert!(bridged.contains("new Event('beforeprint')"));
    assert!(bridged.contains("type: 'print'"));

    let native = bridge_script_with_print(&json!({}), &json!({ "dark": true }), false);
    assert!(!native.contains("window.print = function()"));
    assert!(!native.contains("window.__icebowTakePrintToken"));
}

#[test]
fn bridge_script_includes_mobile_fit_only_when_enabled() {
    let mobile = bridge_script_with_options(&json!({}), &json!({ "dark": true }), false, true);
    assert!(mobile.contains("window.__icebowRefit = function()"));
    assert!(mobile.contains("if (window.__icebowRefit) window.__icebowRefit();"));
    assert!(mobile.contains("body.style.zoom"));

    let desktop = bridge_script_with_options(&json!({}), &json!({ "dark": true }), false, false);
    assert!(!desktop.contains("window.__icebowRefit = function()"));
}

#[test]
fn canvas_downloads_allow_only_offline_schemes_and_sanitize_file_names() {
    assert!(is_offline_download_url("blob:null/1234"));
    assert!(is_offline_download_url("BLOB:about:blank/abc"));
    assert!(is_offline_download_url("data:application/pdf;base64,JVBERi0="));
    assert!(is_offline_download_url(""));
    assert!(!is_offline_download_url("https://example.com/file.pdf"));
    assert!(!is_offline_download_url("http://127.0.0.1:8080/x.pdf"));
    assert!(!is_offline_download_url("file:///etc/passwd"));

    assert_eq!(sanitize_download_file_name("flyer.pdf", Some("application/pdf")), "flyer.pdf");
    assert_eq!(sanitize_download_file_name("../../evil/soflover:a5.pdf", None), "soflover-a5.pdf");
    assert_eq!(sanitize_download_file_name("flyer", Some("application/pdf")), "flyer.pdf");
    assert_eq!(sanitize_download_file_name("", Some("application/pdf; charset=utf-8")), "canvas-export.pdf");
    assert_eq!(sanitize_download_file_name("...", None), "canvas-export");

    let dir = std::env::temp_dir().join(format!("icebow-canvas-dl-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(unique_file_name(&dir, "flyer.pdf"), "flyer.pdf");
    std::fs::write(dir.join("flyer.pdf"), b"1").unwrap();
    assert_eq!(unique_file_name(&dir, "flyer.pdf"), "flyer 2.pdf");
    std::fs::write(dir.join("flyer 2.pdf"), b"2").unwrap();
    assert_eq!(unique_file_name(&dir, "flyer.pdf"), "flyer 3.pdf");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn share_drawer_publish_survives_dynamic_rebuild_drawer_toggle_and_retry() {
    use std::{
        collections::VecDeque,
        sync::{Mutex, OnceLock},
    };

    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;
    use tokio::sync::oneshot;

    type OutcomeTx = oneshot::Sender<Result<CanvasShareResult, String>>;

    static PENDING: OnceLock<Mutex<VecDeque<OutcomeTx>>> = OnceLock::new();
    let queue = PENDING.get_or_init(|| Mutex::new(VecDeque::new()));
    queue.lock().unwrap().clear();

    #[component]
    fn ShareDrawerBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let surface_owner = Owner::current();
            let open = signal(true);
            let state = signal(ShareState::Idle);
            let exported = signal(None);
            let copied_url = signal(false);

            let publish: PublishRunner = Rc::new(move |on_done| {
                let (tx, rx) = oneshot::channel();
                PENDING.get().unwrap().lock().unwrap().push_back(tx);
                spawn(async move {
                    if let Ok(outcome) = rx.await {
                        on_done(outcome);
                    }
                });
            });

            view()
                .w_full()
                .p_4()
                .gap_2()
                .child(
                    nsh_base::button()
                        .test_id("toggle-share-drawer")
                        .on_press(move || open.update(|v| *v = !*v))
                        .child(text("Toggle drawer")),
                )
                .child(build_share_drawer(ShareDrawerProps {
                    owner: surface_owner,
                    open,
                    state,
                    exported,
                    copied_url,
                    copied_flash: Duration::from_millis(40),
                    is_plugin_canvas: false,
                    publish,
                    on_published: Rc::new(|_| {}),
                    export: Rc::new(|_| {}),
                }))
        })
    }

    let mut config = EngineConfig::new(Root::of::<ShareDrawerBench>());
    config.environment.os = Os::MacOs;
    config.viewport = nsh_core::geometry::Size::new(Points(800.0), Points(600.0));
    let mut app = Headless::start(config).unwrap();

    // 1. Idle -> Publishing -> Failed: must not be cancelled when `dynamic` disposes the Idle branch.
    app.wait_for("text:Publish temporary link").unwrap();
    app.press("text:Publish temporary link").unwrap();
    app.wait_for("text:Publishing\u{2026}").unwrap();
    let tx1 = queue.lock().unwrap().pop_front().expect("first publish started");
    tx1.send(Err("temporary publish failure".to_owned())).unwrap();
    app.wait_for("text:temporary publish failure").unwrap();
    app.wait_for("text:Try again").unwrap();

    // 2. Failed -> Publishing -> close & reopen drawer -> Published + Copied flash resets to Copy link.
    app.press("text:Try again").unwrap();
    app.wait_for("text:Publishing\u{2026}").unwrap();
    app.press("id:toggle-share-drawer").unwrap();
    app.press("id:toggle-share-drawer").unwrap();
    app.wait_for("text:Publishing\u{2026}").unwrap();
    let tx2 = queue.lock().unwrap().pop_front().expect("retry publish started");
    tx2.send(Ok(CanvasShareResult {
        url: "https://icebow-first.example.workers.dev".to_owned(),
        claim_url: None,
        expires_at: None,
        runner: "bunx".to_owned(),
    }))
    .unwrap();
    app.wait_for("text:https://icebow-first.example.workers.dev").unwrap();
    app.wait_for("text:Copy link").unwrap();

    // 3. Published -> Publishing -> Published via "Publish again".
    app.press("label:Publish again").unwrap();
    app.wait_for("text:Publishing\u{2026}").unwrap();
    let tx3 = queue.lock().unwrap().pop_front().expect("republish started");
    tx3.send(Ok(CanvasShareResult {
        url: "https://icebow-second.example.workers.dev".to_owned(),
        claim_url: None,
        expires_at: None,
        runner: "bunx".to_owned(),
    }))
    .unwrap();
    app.wait_for("text:https://icebow-second.example.workers.dev").unwrap();
}

#[test]
fn mcp_app_bridge_script_exposes_jsonrpc_handshake_and_escapes_payloads() {
    let app = CanvasMcpApp {
        app_name: "Open Artifacts".into(),
        resource_uri: "ui://open-artifacts/viewer.html".into(),
        tool_name: "ShowArtifact".into(),
        tool_input: json!({ "title": "</script><script>alert(1)</script>" }),
        tool_result: json!({ "content": [{ "type": "text", "text": "ok" }] }),
        csp: None,
        view_url: Some("http://127.0.0.1:4800/a/1".into()),
        prefers_border: true,
    };
    let script = bridge_script_full(
        &json!({}),
        &json!({ "dark": true, "bg": "#111111", "fg": "#eeeeee" }),
        false,
        false,
        Some(&app),
        "inline",
        true,
    );
    assert!(script.contains("ui/initialize"));
    assert!(script.contains("ui/notifications/initialized"));
    assert!(script.contains("ui/notifications/tool-input"));
    assert!(script.contains("ui/notifications/tool-result"));
    assert!(script.contains("ui/notifications/size-changed"));
    assert!(script.contains("ui/open-link"));
    assert!(script.contains("ui/message"));
    assert!(script.contains("ui/request-display-mode"));
    assert!(script.contains("--color-background-primary"));
    assert!(script.contains("reportInlineHeight"));
    assert!(!script.contains("</script><script>alert(1)</script>"));
    assert!(script.contains("\\u003c/script\\u003e"));
}

#[test]
fn mcp_app_message_quote_attributes_and_ignores_blank_input() {
    assert_eq!(format_mcp_app_message_quote("Open Artifacts", "   "), None);
    assert_eq!(
        format_mcp_app_message_quote("Open Artifacts", "Export slide 2"),
        Some(icebow_proto::Quote::from("[App `Open Artifacts`]: Export slide 2"))
    );
}

#[test]
fn bridge_script_wires_clipboard_write_permission_and_project_config() {
    let script = bridge_script(&json!({}), &json!({ "dark": false }));
    assert!(script.contains("type: 'clipboard_write'"));
    assert!(script.contains("window.__icebowResolveClipboard = function(callId, ok, errMsg)"));
    assert!(script.contains("Object.defineProperty(navigator, 'clipboard'"));
    assert!(script.contains("desc.name === 'clipboard-write'"));
    assert!(script.contains("copyText(text)"));
    assert!(script.contains("setProjectConfig(project, values)"));
    assert!(script.contains("type: 'set_project_config'"));
}

#[test]
fn bridge_script_exposes_send_feedback_hook_theme_vars_and_reduced_motion() {
    let script =
        bridge_script(&json!({}), &json!({ "dark": true, "bg": "#151615", "success": "#7ccb9a", "danger": "#ff8a80" }));
    assert!(script.contains("--icebow-success"));
    assert!(script.contains("--icebow-danger"));
    assert!(script.contains("window.__icebowNotifySent = function(ok, labelText)"));
    assert!(script.contains("data-icebow-sent"));
    assert!(script.contains("__icebow-send-pill"));
    assert!(script.contains("position: fixed;"));
    assert!(script.contains("prefers-reduced-motion: reduce"));
    assert!(script.contains("createElementNS"));
}

#[test]
fn canvas_sent_preview_collapses_whitespace_and_handles_json_and_null() {
    assert_eq!(
        format_canvas_sent_preview(&json!("  Looks great\n\n  implement   hybrid  ")),
        "Looks great implement hybrid"
    );
    assert_eq!(format_canvas_sent_preview(&json!({ "choice": "rings" })), "{\"choice\":\"rings\"}");
    assert_eq!(format_canvas_sent_preview(&json!("   ")), "");
    assert_eq!(format_canvas_sent_preview(&Value::Null), "");
}

#[test]
fn sent_strip_shows_preview_repeat_count_back_to_chat_in_fullscreen_and_failure_state() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::stage::Presentation;

    static BACK_PRESSES: std::sync::OnceLock<Arc<AtomicUsize>> = std::sync::OnceLock::new();
    let back_counter = BACK_PRESSES.get_or_init(|| Arc::new(AtomicUsize::new(0))).clone();
    back_counter.store(0, Ordering::SeqCst);

    #[component]
    fn SentStripBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let owner = Owner::current();
            let notice = signal(Option::<SentNotice>::None);
            let pres = signal(Presentation::Full);
            let presentation = computed(move || pres.get());
            let counter = BACK_PRESSES.get().unwrap().clone();

            view()
                .w_full()
                .p_4()
                .gap_2()
                .child(
                    nsh_base::button()
                        .test_id("send-choice-a")
                        .on_press(move || {
                            record_canvas_send(
                                owner,
                                notice,
                                "Implement (Rings only for 3+)".to_owned(),
                                false,
                                Duration::from_secs(60),
                            );
                        })
                        .child(text("Send A")),
                )
                .child(
                    nsh_base::button()
                        .test_id("send-choice-b")
                        .on_press(move || {
                            record_canvas_send(
                                owner,
                                notice,
                                "Implement (Dual rings + % for 3+)".to_owned(),
                                false,
                                Duration::from_secs(60),
                            );
                        })
                        .child(text("Send B")),
                )
                .child(
                    nsh_base::button()
                        .test_id("send-offline")
                        .on_press(move || {
                            record_canvas_send(owner, notice, "Offline msg".to_owned(), true, Duration::from_secs(60));
                        })
                        .child(text("Send offline")),
                )
                .child(
                    nsh_base::button()
                        .test_id("switch-docked")
                        .on_press(move || pres.set(Presentation::Docked))
                        .child(text("Dock")),
                )
                .child(
                    nsh_base::button()
                        .test_id("switch-sheet")
                        .on_press(move || pres.set(Presentation::Sheet))
                        .child(text("Sheet")),
                )
                .child(build_sent_strip(SentStripProps {
                    notice,
                    presentation,
                    on_back_to_chat: Rc::new(move || {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }),
                }))
        })
    }

    let mut config = EngineConfig::new(Root::of::<SentStripBench>());
    config.environment.os = Os::MacOs;
    config.viewport = nsh_core::geometry::Size::new(Points(800.0), Points(600.0));
    let mut app = Headless::start(config).unwrap();

    // Wait for initial mount; strip is initially hidden.
    app.wait_for("id:send-choice-a").unwrap();
    assert!(app.screen().layout("id:canvas-sent-strip").unwrap().is_none());

    // 1. First send in Fullscreen shows confirmation, preview, and Back to chat button (no count badge yet).
    app.press("id:send-choice-a").unwrap();
    app.wait_for("id:canvas-sent-strip").unwrap();
    app.wait_for("text:Sent to chat").unwrap();
    app.wait_for("text:Implement (Rings only for 3+)").unwrap();
    app.wait_for("id:canvas-sent-back-to-chat").unwrap();
    assert!(app.screen().layout("id:canvas-sent-count").unwrap().is_none());

    // 2. Second consecutive send increments repeat counter and updates preview.
    app.press("id:send-choice-b").unwrap();
    app.wait_for("text:Implement (Dual rings + % for 3+)").unwrap();
    app.wait_for("text:\u{00d7}2").unwrap();

    // 3. Docked presentation hides Back to chat because chat is already visible beside Stage.
    app.press("id:switch-docked").unwrap();
    app.wait_for("text:Sent to chat").unwrap();
    assert!(app.screen().layout("id:canvas-sent-back-to-chat").unwrap().is_none());

    // 4. Sheet presentation (mobile/narrow) restores Back to chat and clicking it invokes callback & dismisses.
    app.press("id:switch-sheet").unwrap();
    app.wait_for("id:canvas-sent-back-to-chat").unwrap();
    app.press("id:canvas-sent-back-to-chat").unwrap();
    assert_eq!(back_counter.load(Ordering::SeqCst), 1);
    assert!(app.screen().layout("id:canvas-sent-strip").unwrap().is_none());

    // 5. Disconnected failure shows error copy without Back to chat and can be manually dismissed.
    app.press("id:send-offline").unwrap();
    app.wait_for("text:Couldn\u{2019}t send to chat").unwrap();
    app.wait_for("text:Not connected to the host.").unwrap();
    assert!(app.screen().layout("id:canvas-sent-back-to-chat").unwrap().is_none());
    app.press("id:canvas-sent-dismiss").unwrap();
    assert!(app.screen().layout("id:canvas-sent-strip").unwrap().is_none());
}
