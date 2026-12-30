//! Sandboxed offline HTML Canvas surface hosted in the Right Stage.
//!
//! Renders host-owned canvases produced by agents (`canvas:agent:<id>`) and future daemon plugins
//! (`canvas:<plugin>:<id>`) inside an incognito, offline-CSP `WebView` with a bi-directional
//! `window.icebow` bridge and live Icebow theme CSS variables.

use crate::i18n::{Tr, plugin_canvas_title, tr, tr_args, tr_args_string};
use icebow_ground::{
    IN_BROWSER,
    files::{self, Lasts},
    off_thread,
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

#[cfg(test)]
use icebow_proto::prepare_canvas_html;
use icebow_proto::{
    CANVAS_INLINE_DEFAULT_HEIGHT, CANVAS_INLINE_MIN_HEIGHT, CANVAS_PRODUCER_AGENT, Call, Canvas, CanvasCsp,
    CanvasDisplay, CanvasMcpApp, CanvasScope, CanvasShareResult, CloudflareAccount, SessionId,
    build_standalone_canvas_html, canvas_mobile_fit_script, clamp_canvas_height, parse_loopback_http_url,
    prepare_canvas_html_with_csp,
};
use nsh_base::theme;
use nsh_core::{
    color::Rgba,
    element::{Owner, create_root},
    prelude::*,
    webview::{DownloadDestination, WebDownload, WebDownloadPending, WebDownloadState},
};
use serde_json::{Value, json};

mod bridge;
use bridge::bridge_script_full;
#[cfg(test)]
use bridge::{bridge_script, bridge_script_with_options, bridge_script_with_print};
mod framed;
mod print;
mod send_feedback;
mod share;

use crate::{
    desk::Desk,
    host::{Host, downloads},
    keybindings::{NavZone, focus_scope},
    stage::{Surface, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    timeline::CanvasCard,
    ui::{
        Icon, Ink, LineField, NavFocusable, STRONG, Size, Type, Variant, button, icon, icon_text_button, ink, label,
        mono, on_a_computer, small_icon_button, small_icon_button_of, tool_button,
    },
};

/// Strict offline CSP: blocks external network requests, CDNs, frames, and plugins.
#[cfg(test)]
pub(crate) const OFFLINE_CSP: &str = icebow_proto::CANVAS_OFFLINE_CSP;

use send_feedback::*;
use share::*;

fn hex_of(value: impl Into<Rgba>) -> String {
    let rgba: Rgba = value.into();
    let byte = |part: f32| (part.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(rgba.r), byte(rgba.g), byte(rgba.b))
}

fn current_theme_json() -> Value {
    let tokens = theme();
    let bg = Rgba::from(color(tokens.background));
    let dark = (0.2126 * bg.r + 0.7152 * bg.g + 0.0722 * bg.b) < 0.5;
    json!({
        "dark": dark,
        "bg": hex_of(bg),
        "fg": hex_of(color(tokens.foreground)),
        "card": hex_of(color(tokens.card)),
        "muted": hex_of(color(tokens.muted)),
        "mutedFg": hex_of(color(tokens.muted_foreground)),
        "accent": hex_of(color(tokens.primary)),
        "accentFg": hex_of(color(tokens.primary_foreground)),
        "border": hex_of(color(tokens.border)),
        "success": hex_of(color(ink(Ink::Success))),
        "danger": hex_of(color(tokens.destructive)),
    })
}

/// Escapes a JSON value for safe embedding inside a `<script>` or JS evaluation call.
fn js_json(value: &Value) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "{}".to_owned())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Strips any author-supplied `<meta http-equiv>` tags and places Icebow's strict offline CSP,
/// viewport, and base reset styles at byte 0 inside `<head>` so neither HTML comments nor
/// pre-`<head>` elements can precede or neutralize the CSP.
#[cfg(test)]
pub(crate) fn prepare_html(raw_html: &str) -> String {
    prepare_canvas_html(raw_html, "")
}

/// Prepares HTML like [`prepare_html`] and injects a `<head>` bootstrap call that seeds
/// `window.icebow.state` and `window.icebow.theme` with the latest values before any author
/// scripts run, so HTML patches and manual reloads never revert to mount-time values.
#[cfg(test)]
pub(crate) fn prepare_html_with_context(raw_html: &str, state: &Value, theme: &Value) -> String {
    prepare_html_with_context_and_csp(raw_html, "", state, theme, None)
}

/// Like [`prepare_html_with_context`], applying validated MCP App CSP domain allowlists when
/// present (or Icebow's strict offline CSP when `csp` is `None`). `first` goes into the `<head>` ahead
/// of the bootstrap call: the scripts a browser has no web view to run before the page.
pub(crate) fn prepare_html_with_context_and_csp(
    raw_html: &str,
    first: &str,
    state: &Value,
    theme: &Value,
    csp: Option<&CanvasCsp>,
) -> String {
    let bootstrap = format!(
        "{first}<script>window.__icebowInit&&window.__icebowInit({},{});</script>",
        js_json(state),
        js_json(theme)
    );
    prepare_canvas_html_with_csp(raw_html, &bootstrap, csp)
}

/// Formats an MCP App `"ui/message"` payload into an attributed composer [`icebow_proto::Quote`]
/// so the person reviews and submits it rather than letting third-party HTML silently run turns.
fn format_mcp_app_message_quote(app_name: &str, text: &str) -> Option<icebow_proto::Quote> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let label = app_name.trim();
    if label.is_empty() {
        Some(icebow_proto::Quote::from(trimmed))
    } else {
        Some(icebow_proto::Quote::from(format!("[App `{label}`]: {trimmed}").as_str()))
    }
}

/// Opens a validated external or loopback URL requested by an MCP App (`ui/open-link` or header
/// "Open in browser" action). Loopback URLs on paired remote hosts tunnel through Preview so they
/// still work from phones and remote computers.
fn open_canvas_external_link(desk: Desk, host: Host, session: Option<SessionId>, url: &str) {
    let trimmed = url.trim();
    if !crate::ui::is_safe_http_url(trimmed) {
        return;
    }
    if parse_loopback_http_url(trimmed).is_some() && host.elsewhere() {
        crate::screens::preview::open_host_localhost_url(Some(desk), host, session, trimmed);
    } else {
        drop(open_url(trimmed.to_owned()));
    }
}

fn clamp_inline_card_height(height: u32) -> u32 {
    let cap = if is_desktop() { 560 } else { 440 };
    clamp_canvas_height(height).clamp(CANVAS_INLINE_MIN_HEIGHT, cap)
}

/// Formats a host-scoped Canvas `"send"` event payload into an attributed composer [`icebow_proto::Quote`]
/// so the user explicitly reviews and approves sending it rather than silently dispatching `Call::Send`.
fn format_canvas_send_quote(canvas_id: &str, payload: &Value) -> Option<icebow_proto::Quote> {
    let body = match payload {
        Value::Null => return None,
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed.to_owned()
        }
        other => other.to_string(),
    };
    Some(icebow_proto::Quote::from(format!("[Canvas `{canvas_id}`]: {body}").as_str()))
}

struct CanvasWebViewOpts {
    desk: Desk,
    host: Host,
    scope: CanvasScope,
    producer: String,
    id: String,
    reload_nonce: Signal<u64>,
    error_msg: Signal<Option<String>>,
    field: LineField,
    inline_height: Option<Signal<u32>>,
    stage_active: Option<Memo<bool>>,
    sends: CanvasSends,
}

/// Mounts the sandboxed Canvas / MCP App OS `WebView` with unified `window.icebow` and
/// `io.modelcontextprotocol/ui` JSON-RPC bridging, live state/theme push, print interception,
/// and download validation. Shared between Right Stage [`CanvasSurface`] and inline timeline cards.
fn mount_canvas_webview(opts: CanvasWebViewOpts) -> impl IntoElement {
    let CanvasWebViewOpts {
        desk,
        host,
        scope,
        producer,
        id,
        reload_nonce,
        error_msg,
        field,
        inline_height,
        stage_active,
        sends,
    } = opts;
    let web_ref = element_ref();
    let is_inline = inline_height.is_some();
    let display_mode = if is_inline { "inline" } else { "fullscreen" };

    let initial_canvas = host.canvas(&scope, &producer, &id);
    let title = initial_canvas
        .as_ref()
        .map_or_else(|| SharedString::from(id.clone()), |canvas| plugin_canvas_title(&producer, &id, &canvas.title));
    let initial_state = initial_canvas.as_ref().map(|c| c.state.clone()).unwrap_or_else(|| json!({}));
    let initial_mcp = initial_canvas.as_ref().and_then(|c| c.mcp_app.clone());
    let initial_theme = current_theme_json();
    let initial_shim = bridge_script_full(
        &initial_state,
        &initial_theme,
        print::INTERCEPT_WINDOW_PRINT,
        !is_desktop(),
        initial_mcp.as_ref(),
        display_mode,
        is_inline,
    );
    let bootstrapped = stored(RefCell::new((initial_state.clone(), initial_theme.clone())));

    // Memoize prepared HTML so state-only and theme-only updates do NOT reload the WebView.
    // When HTML does change (patch/replace/reload), read the latest state, theme, and CSP untracked
    // so the reloaded document initializes with current values rather than mount-time ones.
    let html_scope = scope.clone();
    let html_producer = producer.clone();
    let html_id = id.clone();
    let raw_html = computed(move || {
        let nonce = reload_nonce.try_get().unwrap_or(0);
        let mut html = host.canvas(&html_scope, &html_producer, &html_id).map(|c| c.html).unwrap_or_default();
        if nonce > 0 {
            html.push_str(&format!("\n<!-- reload:{nonce} -->"));
        }
        html
    });
    let prep_scope = scope.clone();
    let prep_producer = producer.clone();
    let prep_id = id.clone();
    let carried = if IN_BROWSER { framed::carried(&initial_shim) } else { String::new() };
    let prepared_html = computed(move || {
        let html = raw_html.get();
        untracked(|| {
            let canvas = host.canvas(&prep_scope, &prep_producer, &prep_id);
            let state = canvas.as_ref().map(|c| c.state.clone()).unwrap_or_else(|| json!({}));
            let csp = canvas.as_ref().and_then(|c| c.mcp_app.as_ref()).and_then(|m| m.csp.clone());
            let theme = current_theme_json();
            bootstrapped.with(|cell| {
                *cell.borrow_mut() = (state.clone(), theme.clone());
            });
            prepare_html_with_context_and_csp(&html, &carried, &state, &theme, csp.as_ref())
        })
    });

    // Push live state updates into the running WebView without reloading it.
    let state_scope = scope.clone();
    let state_producer = producer.clone();
    let state_id = id.clone();
    let last_state = stored(RefCell::new(initial_state));
    effect(move || {
        let Some(canvas) = host.canvas(&state_scope, &state_producer, &state_id) else {
            return;
        };
        let changed = last_state.with(|cell| {
            let mut prev = cell.borrow_mut();
            if *prev == canvas.state {
                false
            } else {
                *prev = canvas.state.clone();
                true
            }
        });
        if changed {
            let js = format!("window.__icebowApplyState && window.__icebowApplyState({});", js_json(&canvas.state));
            web_ref.inject_java_script(js);
        }
    });

    // Push live theme updates on light/dark switch without reloading the WebView.
    let last_theme = stored(RefCell::new(initial_theme));
    effect(move || {
        let next = current_theme_json();
        let changed = last_theme.with(|cell| {
            let mut prev = cell.borrow_mut();
            if *prev == next {
                false
            } else {
                *prev = next.clone();
                true
            }
        });
        if changed {
            let js = format!("window.__icebowApplyTheme && window.__icebowApplyTheme({});", js_json(&next));
            web_ref.inject_java_script(js);
        }
    });

    // Allow TV remote / Stage mode scrolling of the active Right Stage Canvas WebView (never
    // inline timeline cards, and gated on `stage_active` so keep-alive tabs never collide).
    if let Some(active_sig) = stage_active
        && let Some(kb) = crate::keybindings::current_keybindings()
    {
        kb.set_stage_scroll_when(Some(active_sig), move |delta: f32| {
            if delta.is_finite() && delta != 0.0 {
                web_ref.inject_java_script(format!("window.__icebowScrollBy && window.__icebowScrollBy({delta});"));
            }
        });
    }

    // Re-fit responsive mobile scaling whenever a keep-alive Stage Canvas becomes active again.
    if !is_desktop()
        && let Some(active_sig) = stage_active
    {
        let was_active = stored(RefCell::new(untracked(|| active_sig.get())));
        effect(move || {
            let active = active_sig.get();
            let prev = was_active.with(|cell| {
                let mut slot = cell.borrow_mut();
                let prev = *slot;
                *slot = active;
                prev
            });
            if active && !prev {
                web_ref.inject_java_script("window.__icebowRefit && window.__icebowRefit();".to_owned());
            }
        });
    }

    // Route host plugin RPC responses back to pending `window.icebow.call(...)` and MCP App RPC promises.
    let reply_scope = scope.clone();
    let reply_producer = producer.clone();
    let reply_id = id.clone();
    let last_answer_seq = stored(RefCell::new(untracked(|| host.plugin_answers().last().map_or(0, |item| item.seq))));
    effect(move || {
        let answers = host.plugin_answers();
        let seen = last_answer_seq.with(|cell| *cell.borrow());
        let mut newest = seen;
        for entry in answers.iter().filter(|e| e.seq > seen) {
            newest = newest.max(entry.seq);
            if entry.scope == reply_scope && entry.plugin == reply_producer && entry.canvas == reply_id {
                let call_id_js = js_json(&Value::String(entry.call_id.clone()));
                let js = match &entry.result {
                    Ok(val) => format!(
                        "window.__icebowResolveCall && window.__icebowResolveCall({call_id_js}, true, {});",
                        js_json(val)
                    ),
                    Err(why) => format!(
                        "window.__icebowResolveCall && window.__icebowResolveCall({call_id_js}, false, {});",
                        js_json(&Value::String(why.clone()))
                    ),
                };
                web_ref.inject_java_script(js);
            }
        }
        if newest > seen {
            last_answer_seq.with(|cell| *cell.borrow_mut() = newest);
        }
    });

    let load_scope = scope.clone();
    let load_producer = producer.clone();
    let load_id = id.clone();
    let msg_scope = scope.clone();
    let msg_producer = producer.clone();
    let msg_id = id.clone();

    let web = web_view("");
    let web = if IN_BROWSER { web } else { web.injected_java_script_before_content(initial_shim.clone()) };
    web.element_ref(&web_ref)
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .w_full()
        .incognito(true)
        .zoomable(!is_desktop() && !is_inline)
        .allow_navigation::<&str>([])
        .html(
            move || {
                let html = prepared_html.get();
                if IN_BROWSER { framed::framed(&title, &html) } else { html }
            },
            None,
        )
        .on_load(move |_: &WebNavigation| {
            error_msg.set(None);
            untracked(|| {
                let (boot_state, boot_theme) = bootstrapped.with(|cell| cell.borrow().clone());
                if let Some(canvas) = host.canvas(&load_scope, &load_producer, &load_id)
                    && canvas.state != boot_state
                {
                    last_state.with(|cell| *cell.borrow_mut() = canvas.state.clone());
                    let js =
                        format!("window.__icebowApplyState && window.__icebowApplyState({});", js_json(&canvas.state));
                    web_ref.inject_java_script(js);
                }
                let cur_theme = current_theme_json();
                if cur_theme != boot_theme {
                    last_theme.with(|cell| *cell.borrow_mut() = cur_theme.clone());
                    let js =
                        format!("window.__icebowApplyTheme && window.__icebowApplyTheme({});", js_json(&cur_theme));
                    web_ref.inject_java_script(js);
                }
                if !is_desktop() {
                    web_ref.inject_java_script("window.__icebowRefit && window.__icebowRefit();".to_owned());
                }
            });
        })
        .on_unavailable(move |msg: &str| {
            error_msg.set(Some(tr_args_string("app.screens_preview.webview_unavailable_msg", &[("msg", &msg)])));
        })
        .on_process_terminated(move |msg: &str| {
            error_msg.set(Some(tr_args_string("app.screens_canvas.canvas_process_ended_msg", &[("msg", &msg)])));
        })
        .on_message(move |raw: &str| {
            let Ok(parsed) = serde_json::from_str::<Value>(raw) else { return };
            let session = msg_scope.session_id().cloned();
            match parsed["type"].as_str() {
                Some("resize") => {
                    if let Some(height_sig) = inline_height
                        && let Some(raw_h) = parsed["height"].as_u64()
                    {
                        let clamped = clamp_inline_card_height(raw_h.min(u32::MAX as u64) as u32);
                        if height_sig.get_untracked() != clamped {
                            height_sig.set(clamped);
                        }
                    }
                }
                Some("open_link") => {
                    if let Some(url) = parsed["url"].as_str() {
                        open_canvas_external_link(desk, host, session, url);
                    }
                }
                Some("mcp_message") => {
                    let text = parsed["text"].as_str().unwrap_or_default();
                    let app_name = untracked(|| {
                        host.canvas(&msg_scope, &msg_producer, &msg_id)
                            .and_then(|c| c.mcp_app)
                            .map(|m| m.app_name)
                            .unwrap_or_else(|| msg_producer.clone())
                    });
                    if let Some(quote) = format_mcp_app_message_quote(&app_name, text) {
                        let target = session.or_else(|| untracked(|| host.open_session().map(|s| s.id)));
                        if let Some(target) = target {
                            let (target_host, target_session) = match untracked(|| {
                                host.session(&target).and_then(|s| s.role)
                            }) {
                                Some(role) => {
                                    let Some(ph) = untracked(|| desk.resolve_sidecar_parent_host(host, &role)) else {
                                        host.say(tr("app.sessions_beside.main_runs_on_another_computer_this_devic"));
                                        return;
                                    };
                                    (ph, role.parent)
                                }
                                None => (host, target),
                            };
                            desk.ask_about(&target_host, &target_session, quote);
                            desk.stage().reveal_main_composer();
                            if is_desktop() {
                                field.focus();
                            }
                        }
                    }
                }
                Some("display_mode") => {
                    let surface_id = SurfaceId::canvas_scoped(&msg_scope, &msg_producer, &msg_id);
                    match parsed["mode"].as_str() {
                        Some("inline") => desk.stage().close_surface(&surface_id),
                        Some("fullscreen" | "pip") => desk.stage().open(surface_id),
                        _ => {}
                    }
                }
                Some("event") => {
                    let action = parsed["action"].as_str().unwrap_or_default().to_owned();
                    if !action.is_empty() {
                        let payload = parsed.get("payload").cloned().unwrap_or(Value::Null);
                        if action == "send" {
                            let pulse = move |sent: bool| {
                                web_ref.inject_java_script(format!(
                                    "window.__icebowNotifySent && window.__icebowNotifySent({sent});"
                                ));
                            };
                            sends.send(payload, pulse);
                        } else {
                            host.ask(Call::CanvasEvent {
                                session,
                                producer: msg_producer.clone(),
                                id: msg_id.clone(),
                                action,
                                payload,
                            });
                        }
                    }
                }
                Some("state") => {
                    let patch = parsed.get("patch").cloned().unwrap_or(Value::Null);
                    host.ask(Call::CanvasSetState {
                        session,
                        producer: msg_producer.clone(),
                        id: msg_id.clone(),
                        patch,
                    });
                }
                Some("call") => {
                    let call_id = parsed["callId"].as_str().unwrap_or_default().to_owned();
                    let method = parsed["method"].as_str().unwrap_or_default().to_owned();
                    if !call_id.is_empty() && !method.is_empty() {
                        let params = parsed.get("params").cloned().unwrap_or(Value::Null);
                        let sent = host.ask(Call::PluginCall {
                            plugin: msg_producer.clone(),
                            session,
                            canvas: Some(msg_id.clone()),
                            call_id: call_id.clone(),
                            method,
                            params,
                        });
                        if !sent {
                            let js = format!(
                                "window.__icebowResolveCall && window.__icebowResolveCall({}, false, {});",
                                js_json(&Value::String(call_id)),
                                js_json(&Value::String("Not connected to the Icebow host.".to_owned())),
                            );
                            web_ref.inject_java_script(js);
                        }
                    }
                }
                Some("set_project_config") => {
                    let call_id = parsed["callId"].as_str().unwrap_or_default().to_owned();
                    let project = parsed["project"].as_str().unwrap_or_default().trim().to_owned();
                    if !call_id.is_empty() {
                        let disallowed_third_party = untracked(|| {
                            host.settings()
                                .is_some_and(|s| !s.plugins.iter().any(|p| p.id == msg_producer && p.is_built_in()))
                        });
                        if disallowed_third_party {
                            let js = format!(
                                "window.__icebowResolveCall && window.__icebowResolveCall({}, false, {});",
                                js_json(&Value::String(call_id)),
                                js_json(&Value::String(
                                    "Project config updates from Canvas are only allowed for built-in plugins."
                                        .to_owned(),
                                )),
                            );
                            web_ref.inject_java_script(js);
                        } else if project.is_empty() {
                            let js = format!(
                                "window.__icebowResolveCall && window.__icebowResolveCall({}, false, {});",
                                js_json(&Value::String(call_id)),
                                js_json(&Value::String("Project path is required.".to_owned())),
                            );
                            web_ref.inject_java_script(js);
                        } else {
                            let values: std::collections::BTreeMap<String, Value> = parsed
                                .get("values")
                                .and_then(Value::as_object)
                                .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                                .unwrap_or_default();
                            let sent = host.ask(Call::SetPluginProjectConfig {
                                plugin: msg_producer.clone(),
                                project,
                                values,
                                session,
                                canvas: Some(msg_id.clone()),
                                call_id: call_id.clone(),
                            });
                            if !sent {
                                let js = format!(
                                    "window.__icebowResolveCall && window.__icebowResolveCall({}, false, {});",
                                    js_json(&Value::String(call_id)),
                                    js_json(&Value::String("Not connected to the Icebow host.".to_owned())),
                                );
                                web_ref.inject_java_script(js);
                            }
                        }
                    }
                }
                Some("clipboard_write") => {
                    let call_id = parsed["callId"].as_str().unwrap_or_default().to_owned();
                    let text = parsed["text"].as_str().unwrap_or_default().to_owned();
                    if !call_id.is_empty() {
                        const MAX_CLIPBOARD_BYTES: usize = 1_048_576;
                        if text.len() > MAX_CLIPBOARD_BYTES {
                            let js = format!(
                                "window.__icebowResolveClipboard && window.__icebowResolveClipboard({}, false, {});",
                                js_json(&Value::String(call_id)),
                                js_json(&Value::String("Clipboard text exceeds 1 MB limit.".to_owned())),
                            );
                            web_ref.inject_java_script(js);
                        } else {
                            let answer = set_clipboard_text(text);
                            spawn(async move {
                                let (ok, err) = match answer.await {
                                    ClipboardWrite::Failed => (false, "System clipboard write failed."),
                                    ClipboardWrite::Written | ClipboardWrite::Requested => (true, ""),
                                };
                                let js = format!(
                                    "window.__icebowResolveClipboard && window.__icebowResolveClipboard({}, {}, {});",
                                    js_json(&Value::String(call_id)),
                                    if ok { "true" } else { "false" },
                                    js_json(&Value::String(err.to_owned())),
                                );
                                web_ref.inject_java_script(js);
                            });
                        }
                    }
                }
                Some("print") => {
                    let token = parsed["token"].as_str().unwrap_or_default();
                    if !print::is_valid_print_token(token) {
                        return;
                    }
                    let page_title = parsed["title"].as_str().unwrap_or_default();
                    let canvas = untracked(|| host.canvas(&msg_scope, &msg_producer, &msg_id));
                    let canvas_title = canvas.as_ref().map(|c| c.title.as_str()).unwrap_or_default();
                    let job_title = print::sanitize_print_job_title(page_title, canvas_title, &msg_id);
                    let token = token.to_owned();
                    #[cfg(target_os = "android")]
                    let on_unsupported = {
                        let fallback_title = job_title.clone();
                        let fallback_id = msg_id.clone();
                        let fallback_standalone = canvas.map(|c| {
                            let theme_json = untracked(current_theme_json);
                            build_standalone_canvas_html(&c.html, &c.title, &c.state, Some(&theme_json))
                        });
                        move || {
                            if let Some(standalone) = fallback_standalone {
                                export_canvas_html(host, fallback_title, fallback_id, standalone, false, |_| {});
                            }
                        }
                    };
                    #[cfg(not(target_os = "android"))]
                    let on_unsupported = || {};
                    print::print_canvas_webview(token, job_title, on_unsupported);
                }
                _ => {}
            }
        })
        .on_download_pending(move |pending: &WebDownloadPending| {
            let pending = pending.clone();
            if !is_offline_download_url(&pending.url) {
                spawn(async move {
                    let _ = pending.cancel().await;
                });
                return;
            }
            let folder = downloads();
            let file_name = sanitize_download_file_name(&pending.filename, pending.mime_type.as_deref());
            spawn(async move {
                let prepared = off_thread(move || {
                    std::fs::create_dir_all(&folder).map_err(|why| {
                        tr_args_string("app.screens_canvas.could_not_prepare_downloads_folder_why", &[("why", &why)])
                    })?;
                    let unique = unique_file_name(&folder, &file_name);
                    Ok::<PathBuf, String>(folder.join(unique))
                })
                .await;
                match prepared {
                    Some(Ok(place)) => {
                        if let Err(why) = pending.accept(DownloadDestination::new(place)).await {
                            host.say(tr_args_string("app.screens_canvas.could_not_save_file_why", &[("why", &why)]));
                        }
                    }
                    Some(Err(why)) => {
                        let _ = pending.cancel().await;
                        host.say(why);
                    }
                    None => {
                        let _ = pending.cancel().await;
                        host.say(tr("app.screens_canvas.could_not_prepare_downloads_folder"));
                    }
                }
            });
        })
        .on_download(move |download: &WebDownload| match download.state {
            WebDownloadState::Finished => {
                let place = download.path.clone();
                let name = place
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| download.filename.clone());
                if cfg!(any(target_os = "ios", target_os = "android")) {
                    spawn(async move {
                        let _ = nsh_extra::share::show(nsh_extra::share::ShareRequest::new().file(&place)).await;
                    });
                } else {
                    host.say(tr_args_string(
                        "app.screens_canvas.saved_name_to_folder",
                        &[("name", &name), ("folder", &folder_name(&place))],
                    ));
                }
            }
            WebDownloadState::Failed => {
                let why = download
                    .message
                    .as_deref()
                    .map_or_else(|| tr("app.screens_canvas.download_failed"), |why| SharedString::from(why.to_owned()));
                host.say(tr_args_string("app.screens_canvas.could_not_save_file_why", &[("why", &why)]));
            }
            WebDownloadState::Started | WebDownloadState::Cancelled | _ => {}
        })
}

/// Live `Surface` implementation for a single host-owned HTML Canvas.
pub(crate) struct CanvasSurface {
    owner: Owner,
    desk: Desk,
    host: Host,
    scope: CanvasScope,
    producer: String,
    id: String,
    reload_nonce: Signal<u64>,
    share_open: Signal<bool>,
    share_state: Signal<ShareState>,
    exported: Signal<Option<ExportedSnapshot>>,
    sent_notice: Signal<Option<SentNotice>>,
}

impl CanvasSurface {
    pub(crate) fn new(desk: Desk, host: Host, scope: CanvasScope, producer: String, id: String) -> Self {
        Self {
            owner: Owner::current(),
            desk,
            host,
            scope,
            producer,
            id,
            reload_nonce: signal(0u64),
            share_open: signal(false),
            share_state: signal(ShareState::Idle),
            exported: signal(None),
            sent_notice: signal(None),
        }
    }

    fn surface_id(&self) -> SurfaceId {
        SurfaceId::canvas_scoped(&self.scope, &self.producer, &self.id)
    }
}

impl Surface for CanvasSurface {
    fn spec(&self) -> SurfaceSpec {
        let host = self.host;
        let scope = self.scope.clone();
        let producer = self.producer.clone();
        let id = self.id.clone();

        let title_scope = scope.clone();
        let title_producer = producer.clone();
        let title_id = id.clone();
        let title = computed(move || {
            host.canvas(&title_scope, &title_producer, &title_id)
                .map(|c| plugin_canvas_title(&title_producer, &title_id, &c.title))
                .unwrap_or_else(|| SharedString::from(title_id.clone()))
        });

        let close_label = computed(move || tr_args("app.screens_canvas.hide_name", &[("name", &title.get())]));

        let avail_scope = scope.clone();
        let avail_producer = producer.clone();
        let avail_id = id.clone();
        let available = computed(move || host.canvas(&avail_scope, &avail_producer, &avail_id).is_some());

        let surface_scope = match &scope {
            CanvasScope::Host => SurfaceScope::Host,
            CanvasScope::Session { session } => SurfaceScope::Session(session.clone()),
        };

        SurfaceSpec {
            id: self.surface_id(),
            scope: surface_scope,
            title,
            close_label,
            icon: Icon::Canvas,
            symbol: "macwindow",
            min_width: 360.0,
            can_split_bottom: false,
            keep_alive: true,
            available,
            badge: computed(|| None),
        }
    }

    fn body(&self, ctx: SurfaceContext) -> AnyElement {
        let desk = self.desk;
        let host = self.host;
        let scope = self.scope.clone();
        let producer = self.producer.clone();
        let id = self.id.clone();

        let error_msg = signal(Option::<String>::None);
        let reload_nonce = self.reload_nonce;

        // Defer creating and loading the OS WebView until this Canvas is opened for the first time,
        // then keep it mounted (`keep_alive`) so switching tabs or closing Stage preserves JS state.
        // Avoiding hidden `0x0` WebView loads prevents iOS WKWebView from initializing viewport layout
        // before the Stage sheet has real dimensions and saves memory for unopened canvases.
        let ever_active = signal(untracked(|| ctx.active.get()));
        effect(move || {
            if ctx.active.get() && !ever_active.get_untracked() {
                ever_active.set(true);
            }
        });

        let web_scope = scope.clone();
        let web_producer = producer.clone();
        let web_id = id.clone();
        let surface_owner = self.owner;
        let sent_notice = self.sent_notice;
        let sends = CanvasSends {
            desk,
            host,
            session: scope.session_id().cloned(),
            producer: producer.clone(),
            id: id.clone(),
            field: ctx.field,
            notice: Some((surface_owner, sent_notice)),
        };
        let web_sends = sends.clone();
        let mounted_web = when(
            move || ever_active.get(),
            move || {
                mount_canvas_webview(CanvasWebViewOpts {
                    desk,
                    host,
                    scope: web_scope.clone(),
                    producer: web_producer.clone(),
                    id: web_id.clone(),
                    reload_nonce,
                    error_msg,
                    field: ctx.field,
                    inline_height: None,
                    stage_active: Some(ctx.active),
                    sends: web_sends.clone(),
                })
            },
        );

        let share_open = self.share_open;
        let share_state = self.share_state;
        let exported = self.exported;
        let copied_url = signal(false);
        let cf_accounts = signal(AccountsState::Idle);
        let selected_cf_account: Signal<Option<String>> = signal(None);
        let is_plugin_canvas = producer != CANVAS_PRODUCER_AGENT;

        let cloudflare_connected: Rc<dyn Fn() -> bool> = Rc::new(move || {
            host.settings().is_some_and(|settings| {
                settings.connectors.iter().any(|acc| {
                    acc.provider.eq_ignore_ascii_case("cloudflare")
                        && acc.secret_version > 0
                        && matches!(
                            acc.status,
                            icebow_proto::ConnectorStatus::Connected | icebow_proto::ConnectorStatus::Expiring
                        )
                })
            })
        });

        let load_accounts: Rc<dyn Fn()> = Rc::new(move || {
            if matches!(untracked(|| cf_accounts.try_get()), None | Some(AccountsState::Loading)) {
                return;
            }
            if !cf_accounts.try_set(AccountsState::Loading) {
                return;
            }
            surface_owner.run(move || {
                fetch_cloudflare_accounts(host, move |outcome| match outcome {
                    Ok(list) => {
                        let next_sel = match list.as_slice() {
                            [only] => Some(only.id.clone()),
                            many => untracked(|| selected_cf_account.try_get())
                                .flatten()
                                .filter(|id| many.iter().any(|acc| acc.id == *id)),
                        };
                        let _ = selected_cf_account.try_set(next_sel);
                        let _ = cf_accounts.try_set(AccountsState::Loaded(list));
                    }
                    Err(why) => {
                        let _ = cf_accounts.try_set(AccountsState::Failed(why));
                    }
                });
            });
        });

        let cf_connected_for_effect = Rc::clone(&cloudflare_connected);
        let load_accounts_for_effect = Rc::clone(&load_accounts);
        effect(move || {
            if share_open.get() {
                host.look_settings();
                if cf_connected_for_effect() {
                    if matches!(untracked(|| cf_accounts.try_get()), Some(AccountsState::Idle)) {
                        load_accounts_for_effect();
                    }
                } else {
                    let _ = cf_accounts.try_set(AccountsState::Idle);
                    let _ = selected_cf_account.try_set(None);
                }
            }
        });

        let settings_opener = use_context::<crate::screens::settings::Opener>();
        let connect_cloudflare: Option<Rc<dyn Fn()>> = settings_opener.map(|opener| {
            Rc::new(move || {
                opener.connect("cloudflare");
            }) as Rc<dyn Fn()>
        });

        let publish_scope = scope.clone();
        let publish_producer = producer.clone();
        let publish_id = id.clone();
        let publish_work: PublishRunner = Rc::new(move |account_id, on_done| {
            let theme_json = untracked(current_theme_json);
            share_canvas(
                host,
                publish_scope.clone(),
                publish_producer.clone(),
                publish_id.clone(),
                theme_json,
                account_id,
                on_done,
            );
        });
        let on_published: Rc<dyn Fn(&CanvasShareResult)> = Rc::new(move |shared| {
            drop(set_clipboard_text(shared.url.clone()));
            host.say(tr("i18n_fixes.published_snapshot_copied"));
        });

        let export_scope = scope.clone();
        let export_producer = producer.clone();
        let export_id = id.clone();
        let export_work: Rc<dyn Fn(bool)> = Rc::new(move |open_drop: bool| {
            let Some(canvas) = untracked(|| host.canvas(&export_scope, &export_producer, &export_id)) else {
                return;
            };
            let theme_json = untracked(current_theme_json);
            let standalone =
                build_standalone_canvas_html(&canvas.html, &canvas.title, &canvas.state, Some(&theme_json));
            export_canvas_html(host, canvas.title, canvas.id, standalone, open_drop, move |outcome| {
                if let Ok((path, file_name)) = outcome {
                    let _ = exported.try_set(Some(ExportedSnapshot { path, file_name }));
                }
            });
        });

        let share_drawer = build_share_drawer(ShareDrawerProps {
            owner: surface_owner,
            open: share_open,
            state: share_state,
            exported,
            copied_url,
            copied_flash: COPIED_FLASH,
            is_plugin_canvas,
            cloudflare_connected,
            accounts: cf_accounts,
            selected_account: selected_cf_account,
            reload_accounts: load_accounts,
            connect_cloudflare,
            publish: publish_work,
            on_published,
            export: export_work,
        });

        let sent_strip = build_sent_strip(SentStripProps {
            notice: sent_notice,
            presentation: ctx.presentation,
            on_retry: Rc::new(move |payload| sends.send(payload, |_| {})),
            on_back_to_chat: Rc::new(move || desk.stage().reveal_main_composer()),
        });

        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .w_full()
            .overflow_hidden()
            .bg(crate::ui::paint::BACKGROUND)
            .child(share_drawer)
            .child(when(
                move || error_msg.get().is_some(),
                move || {
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .bg(crate::ui::paint::CARD)
                        .border_b_1()
                        .border_color(crate::ui::paint::BORDER)
                        .child(
                            label(move || SharedString::from(error_msg.get().unwrap_or_default()), Type::Meta)
                                .flex_1()
                                .min_w(px(0.0))
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .child(
                            button(Variant::Default, Size::Sm, Tr("app.screens_preview.reload"))
                                .on_press(move || {
                                    error_msg.set(None);
                                    if let Some(n) = untracked(|| reload_nonce.try_get()) {
                                        let _ = reload_nonce.try_set(n.wrapping_add(1));
                                    }
                                })
                                .nav_focus_scoped(NavZone::Stage, 1, 10, false, move || {
                                    error_msg.set(None);
                                    if let Some(n) = untracked(|| reload_nonce.try_get()) {
                                        let _ = reload_nonce.try_set(n.wrapping_add(1));
                                    }
                                    true
                                }),
                        )
                },
            ))
            .child(mounted_web)
            .child(sent_strip)
            .into_element()
    }

    fn header_tools(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let desk = self.desk;
        let host = self.host;
        let scope = self.scope.clone();
        let producer = self.producer.clone();
        let id = self.id.clone();
        let reload_nonce = self.reload_nonce;
        let share_open = self.share_open;

        let copied_html = signal(false);

        let url_scope = scope.clone();
        let url_producer = producer.clone();
        let url_id = id.clone();
        let view_url = computed(move || {
            host.canvas(&url_scope, &url_producer, &url_id)
                .and_then(|c| c.mcp_app)
                .and_then(|m| m.view_url)
                .filter(|u| crate::ui::is_safe_http_url(u))
        });
        let open_browser_scope = scope.clone();

        let copy_html = std::rc::Rc::new(move || {
            if let Some(canvas) = host.canvas(&scope, &producer, &id) {
                let theme_json = untracked(current_theme_json);
                let standalone =
                    build_standalone_canvas_html(&canvas.html, &canvas.title, &canvas.state, Some(&theme_json));
                drop(set_clipboard_text(standalone));
                copied_html.set(true);
                spawn(async move {
                    timer(COPIED_FLASH).await;
                    let _ = copied_html.try_set(false);
                });
            }
        });
        let copy_html_remote = copy_html.clone();

        Some(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(when(
                    move || view_url.get().is_some(),
                    move || {
                        let open_scope = open_browser_scope.clone();
                        let open_scope_nav = open_scope.clone();
                        small_icon_button(Icon::External, || tr("app.screens_canvas.open_in_browser"))
                            .on_press(move || {
                                if let Some(url) = view_url.get_untracked() {
                                    open_canvas_external_link(desk, host, open_scope.session_id().cloned(), &url);
                                }
                            })
                            .nav_focus_scoped(NavZone::Stage, 0, 490, false, move || {
                                if let Some(url) = view_url.get_untracked() {
                                    open_canvas_external_link(desk, host, open_scope_nav.session_id().cloned(), &url);
                                }
                                true
                            })
                    },
                ))
                .child(
                    small_icon_button(Icon::Refresh, || tr("app.screens_canvas.reload_canvas"))
                        .on_press(move || {
                            if let Some(n) = untracked(|| reload_nonce.try_get()) {
                                let _ = reload_nonce.try_set(n.wrapping_add(1));
                            }
                        })
                        .nav_focus_scoped(NavZone::Stage, 0, 500, false, move || {
                            if let Some(n) = untracked(|| reload_nonce.try_get()) {
                                let _ = reload_nonce.try_set(n.wrapping_add(1));
                            }
                            true
                        }),
                )
                .child(
                    small_icon_button_of(
                        move || if copied_html.get() { Icon::Check } else { Icon::Copy },
                        move || {
                            if copied_html.get() {
                                tr("app.screens_canvas.copied_html")
                            } else {
                                tr("app.screens_canvas.copy_standalone_html")
                            }
                        },
                    )
                    .on_press(move || copy_html())
                    .nav_focus_scoped(NavZone::Stage, 0, 520, false, move || {
                        copy_html_remote();
                        true
                    }),
                )
                .child(
                    tool_button(
                        Icon::Share,
                        || tr("app.screens_canvas.share_canvas"),
                        move || share_open.try_get().unwrap_or(false),
                    )
                    .on_press(move || {
                        if let Some(open) = untracked(|| share_open.try_get()) {
                            let _ = share_open.try_set(!open);
                        }
                    })
                    .nav_focus_scoped(NavZone::Stage, 0, 540, false, move || {
                        if let Some(open) = untracked(|| share_open.try_get()) {
                            let _ = share_open.try_set(!open);
                        }
                        true
                    }),
                )
                .into_element(),
        )
    }
}

/// Renders a session timeline `Block::Canvas` either as an interactive inline Canvas / MCP App
/// card (when the live canvas is present on `host` with `CanvasDisplay::Inline`) or falls back
/// to the compact Stage launcher card (`fallback`).
pub(crate) fn render_timeline_canvas_card(
    desk: Desk,
    host: Host,
    session: impl Fn() -> SessionId + Copy + 'static,
    field: LineField,
    shown: Rc<dyn Fn() -> CanvasCard>,
    fallback: Rc<dyn Fn() -> AnyElement>,
) -> AnyElement {
    let shown_inline = Rc::clone(&shown);
    let is_inline = computed(move || {
        let card = shown_inline();
        let scope = CanvasScope::session(session());
        host.canvas(&scope, card.producer.as_ref(), card.id.as_ref())
            .is_some_and(|c| c.display == CanvasDisplay::Inline)
    });
    let card_key = computed(move || {
        let card = shown();
        (session(), card.producer, card.id)
    });
    dynamic(move || {
        if !is_inline.get() {
            return fallback();
        }
        let (sid, producer, id) = card_key.get();
        inline_canvas_card(desk, host, sid, producer.to_string(), id.to_string(), field).into_element()
    })
    .into_element()
}

/// Interactive inline Canvas / MCP App card embedded directly in the session timeline, with
/// reload, optional "Open in browser", collapse/expand, and single-WebView "Open in side panel"
/// handoff into Right Stage.
fn inline_canvas_card(
    desk: Desk,
    host: Host,
    session: SessionId,
    producer: String,
    id: String,
    field: LineField,
) -> View {
    let scope = CanvasScope::session(session.clone());
    let surface_id = SurfaceId::canvas_scoped(&scope, &producer, &id);
    let initial_height = untracked(|| {
        host.canvas(&scope, &producer, &id)
            .and_then(|c| c.height)
            .map(clamp_inline_card_height)
            .unwrap_or_else(|| clamp_inline_card_height(if is_desktop() { CANVAS_INLINE_DEFAULT_HEIGHT } else { 320 }))
    });
    let card_height = signal(initial_height);
    let collapsed = signal(false);
    let reload_nonce = signal(0u64);
    let error_msg = signal(Option::<String>::None);

    let meta_scope = scope.clone();
    let meta_producer = producer.clone();
    let meta_id = id.clone();
    let canvas_meta = computed(move || {
        host.canvas(&meta_scope, &meta_producer, &meta_id).map(|c| {
            let app_name = c.mcp_app.as_ref().map(|m| m.app_name.clone()).unwrap_or_default();
            let is_mcp_app = c.mcp_app.is_some();
            let view_url =
                c.mcp_app.as_ref().and_then(|m| m.view_url.clone()).filter(|u| crate::ui::is_safe_http_url(u));
            (c.title, c.rev, is_mcp_app, app_name, view_url)
        })
    });

    let id_for_title = id.clone();
    let producer_for_title = producer.clone();
    let header_title = move || {
        let Some((title, _rev, is_mcp_app, app_name, _view_url)) = canvas_meta.get() else {
            return SharedString::from(id_for_title.clone());
        };
        let localized = plugin_canvas_title(&producer_for_title, &id_for_title, &title);
        let clean_title = if localized.trim().is_empty() { id_for_title.as_str() } else { localized.trim() };
        if is_mcp_app && !app_name.trim().is_empty() && !app_name.trim().eq_ignore_ascii_case(clean_title) {
            SharedString::from(format!("{} \u{00b7} {clean_title}", app_name.trim()))
        } else {
            SharedString::from(clean_title.to_owned())
        }
    };
    let is_mcp_app = move || canvas_meta.get().is_some_and(|(_, _, is_app, _, _)| is_app);
    let rev_label = move || {
        canvas_meta
            .get()
            .filter(|(_, rev, is_app, _, _)| !is_app && *rev > 1)
            .map(|(_, rev, _, _, _)| SharedString::from(format!("rev {rev}")))
            .unwrap_or_default()
    };
    let has_rev = move || !rev_label().is_empty();
    let view_url = move || canvas_meta.get().and_then(|(_, _, _, _, url)| url);

    let stage_sid = surface_id.clone();
    // Under Glance too: the canvas stays alive on the Stage, and must not load again here.
    let in_stage = computed(move || desk.stage().is_surface_in_front(&stage_sid));

    let open_stage_id = surface_id.clone();
    let open_stage = Rc::new(move || {
        desk.stage().open(open_stage_id.clone());
    });
    let close_stage_id = surface_id.clone();
    let close_stage = Rc::new(move || {
        desk.stage().close_surface(&close_stage_id);
    });

    let open_stage_btn = Rc::clone(&open_stage);
    let open_stage_nav = Rc::clone(&open_stage);
    let browser_session = session.clone();
    let browser_session_nav = session.clone();
    let header = view()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py_2()
        .style_when(move || !collapsed.get(), |s| s.border_b_1().border_color(crate::ui::paint::BORDER))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .min_w(px(0.0))
                .flex_1()
                .child(
                    view()
                        .flex_shrink_0()
                        .text_color(crate::ui::paint::MUTED_FG)
                        .child(dynamic(move || icon(if is_mcp_app() { Icon::Plugin } else { Icon::Canvas }, 15.0))),
                )
                .child(
                    label(header_title, Type::Step)
                        .font_weight(STRONG)
                        .number_of_lines(1)
                        .flex_shrink(1.0)
                        .min_w(px(0.0)),
                )
                .child(when(is_mcp_app, || {
                    view()
                        .flex_shrink_0()
                        .px_1p5()
                        .py_0p5()
                        .rounded(crate::ui::paint::CORNER_SM)
                        .bg(crate::ui::paint::MUTED)
                        .child(label(Tr("app.screens_canvas.app"), Type::Micro).text_color(crate::ui::paint::MUTED_FG))
                }))
                .child(when(has_rev, move || {
                    label(rev_label, Type::Micro).flex_shrink_0().text_color(crate::ui::paint::MUTED_FG)
                })),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .flex_shrink_0()
                .child(when(
                    move || !collapsed.get() && !in_stage.get(),
                    move || {
                        small_icon_button(Icon::Refresh, || tr("app.screens_canvas.reload_card"))
                            .on_press(move || {
                                error_msg.set(None);
                                reload_nonce.update(|n| *n += 1);
                            })
                            .nav_focus_in_scope(10, 21, false, move || {
                                error_msg.set(None);
                                reload_nonce.update(|n| *n += 1);
                                true
                            })
                    },
                ))
                .child(when(
                    move || view_url().is_some(),
                    move || {
                        let s1 = browser_session.clone();
                        let s2 = browser_session_nav.clone();
                        small_icon_button(Icon::External, || tr("app.screens_canvas.open_in_browser"))
                            .on_press(move || {
                                if let Some(url) = untracked(view_url) {
                                    open_canvas_external_link(desk, host, Some(s1.clone()), &url);
                                }
                            })
                            .nav_focus_in_scope(10, 22, false, move || {
                                if let Some(url) = untracked(view_url) {
                                    open_canvas_external_link(desk, host, Some(s2.clone()), &url);
                                }
                                true
                            })
                    },
                ))
                .child(
                    small_icon_button_of(
                        move || if collapsed.get() { Icon::ChevronRight } else { Icon::ChevronDown },
                        move || {
                            if collapsed.get() {
                                tr("app.screens_canvas.expand_inline_card")
                            } else {
                                tr("app.screens_canvas.collapse_inline_card")
                            }
                        },
                    )
                    .on_press(move || collapsed.update(|v| *v = !*v))
                    .nav_focus_in_scope(10, 23, false, move || {
                        collapsed.update(|v| *v = !*v);
                        true
                    }),
                )
                .child(when(
                    move || !in_stage.get(),
                    move || {
                        let open_btn = Rc::clone(&open_stage_btn);
                        let open_nav = Rc::clone(&open_stage_nav);
                        let text = if is_desktop() {
                            tr("app.screens_canvas.open_in_side_panel")
                        } else {
                            tr("app.screens_canvas.expand")
                        };
                        icon_text_button(Variant::Ghost, Size::Xs, Icon::StageDock, text)
                            .accessibility_label(|| Some(tr("app.screens_canvas.open_in_side_panel")))
                            .on_press(move || open_btn())
                            .nav_focus_in_scope(10, 24, false, move || {
                                open_nav();
                                true
                            })
                    },
                )),
        );

    let body_scope = scope.clone();
    let body_producer = producer.clone();
    let body_id = id.clone();
    let close_for_bar = Rc::clone(&close_stage);
    let close_for_bar_nav = Rc::clone(&close_stage);
    let body = when(
        move || !collapsed.get(),
        move || {
            let web_scope = body_scope.clone();
            let web_producer = body_producer.clone();
            let web_id = body_id.clone();
            let close_bar = Rc::clone(&close_for_bar);
            let close_bar_nav = Rc::clone(&close_for_bar_nav);
            dynamic(move || {
                if in_stage.get() {
                    let close_press = Rc::clone(&close_bar);
                    let close_nav = Rc::clone(&close_bar_nav);
                    return view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_3p5()
                        .py_3()
                        .bg(|| theme().muted.opacity(0.35))
                        .child(
                            label(Tr("app.screens_canvas.viewing_in_side_panel"), Type::Meta)
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .child(
                            button(Variant::Default, Size::Xs, Tr("app.screens_canvas.return_inline"))
                                .on_press(move || close_press())
                                .nav_focus_in_scope(10, 25, false, move || {
                                    close_nav();
                                    true
                                }),
                        )
                        .into_element();
                }
                let web = mount_canvas_webview(CanvasWebViewOpts {
                    desk,
                    host,
                    scope: web_scope.clone(),
                    producer: web_producer.clone(),
                    id: web_id.clone(),
                    reload_nonce,
                    error_msg,
                    field,
                    inline_height: Some(card_height),
                    stage_active: None,
                    sends: CanvasSends {
                        desk,
                        host,
                        session: web_scope.session_id().cloned(),
                        producer: web_producer.clone(),
                        id: web_id.clone(),
                        field,
                        notice: None,
                    },
                });
                view()
                    .w_full()
                    .bg(crate::ui::paint::BACKGROUND)
                    .child(when(
                        move || error_msg.get().is_some(),
                        move || {
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .px_3()
                                .py_2()
                                .bg(crate::ui::paint::CARD)
                                .border_b_1()
                                .border_color(crate::ui::paint::BORDER)
                                .child(
                                    label(move || SharedString::from(error_msg.get().unwrap_or_default()), Type::Meta)
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_color(crate::ui::paint::MUTED_FG),
                                )
                                .child(
                                    button(Variant::Default, Size::Xs, Tr("app.screens_preview.reload"))
                                        .on_press(move || {
                                            error_msg.set(None);
                                            reload_nonce.update(|n| *n += 1);
                                        })
                                        .nav_focus_in_scope(10, 26, false, move || {
                                            error_msg.set(None);
                                            reload_nonce.update(|n| *n += 1);
                                            true
                                        }),
                                )
                        },
                    ))
                    .child(view().w_full().h(move || px(card_height.get() as f32)).overflow_hidden().child(web))
                    .into_element()
            })
        },
    );

    view()
        .w_full()
        .rounded(crate::ui::paint::CORNER_LG)
        .bg(crate::ui::paint::CARD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .overflow_hidden()
        .test_id("inline-canvas-card")
        .child(header)
        .child(body)
}

/// Synchronizes host-owned Canvases into the Right Stage, registering/unregistering `CanvasSurface`
/// instances and auto-opening newly created `CanvasFocus::Auto` canvases for the active session.
/// None opens by itself while a quote waits in the message box for words, as after
/// `Quote in main chat` opened that chat: the person opens it from the conversation.
pub(crate) fn sync_canvases(desk: Desk) {
    let stage = desk.stage();
    let registered = stored(RefCell::new((Option::<PathBuf>::None, HashMap::<SurfaceId, Owner>::new())));

    cleanup(move || {
        let mut stale = Vec::new();
        let _ = registered.try_with(|cell| {
            stale.extend(cell.borrow_mut().1.drain().map(|(_, owner)| owner));
        });
        for owner in stale {
            stage.defer_dispose(owner);
        }
    });

    let sync_registered = move |host: Host, canvases: Vec<Canvas>| {
        let host_home = host.place().home().clone();
        let wanted: HashSet<SurfaceId> =
            canvases.iter().map(|c| SurfaceId::canvas_scoped(&c.scope, &c.producer, &c.id)).collect();
        let mut stale: Vec<(SurfaceId, Owner)> = Vec::new();
        registered.with(|cell| {
            let (prev_home, map) = &mut *cell.borrow_mut();
            if prev_home.as_ref() != Some(&host_home) {
                stale.extend(map.drain());
                *prev_home = Some(host_home);
            } else {
                let remove_ids: Vec<SurfaceId> = map.keys().filter(|id| !wanted.contains(*id)).cloned().collect();
                for id in remove_ids {
                    if let Some(owner) = map.remove(&id) {
                        stale.push((id, owner));
                    }
                }
            }
        });
        for (id, owner) in stale {
            stage.unregister(&id);
            stage.defer_dispose(owner);
        }
        for canvas in canvases {
            let surface_id = SurfaceId::canvas_scoped(&canvas.scope, &canvas.producer, &canvas.id);
            let already = registered.with(|cell| cell.borrow().1.contains_key(&surface_id));
            if !already {
                let (owner, surface) =
                    create_root(move || CanvasSurface::new(desk, host, canvas.scope, canvas.producer, canvas.id));
                registered.with(|cell| {
                    cell.borrow_mut().1.insert(surface_id, owner);
                });
                stage.register(surface);
            }
        }
    };

    effect(move || {
        let host = desk.current();
        let canvases = host.all_canvases();
        untracked(|| sync_registered(host, canvases));
    });

    effect(move || {
        let host = desk.current();
        if !host.has_pending_canvases() {
            return;
        }
        let open_session = host.open_session().map(|s| s.id);
        let canvases = host.all_canvases();
        untracked(|| {
            let quoting = desk.drafts().quotes().with(|quotes| !quotes.is_empty());
            let ready = host.take_ready_canvas_opens(open_session.as_ref(), quoting);
            if ready.is_empty() {
                return;
            }
            sync_registered(host, canvases);
            for key in ready {
                stage.open(SurfaceId::canvas_scoped(&key.scope, &key.producer, &key.id));
            }
        });
    });
}

#[cfg(test)]
mod tests;
