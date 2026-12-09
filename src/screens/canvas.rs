//! Sandboxed offline HTML Canvas surface hosted in the Right Stage.
//!
//! Renders host-owned canvases produced by agents (`canvas:agent:<id>`) and future daemon plugins
//! (`canvas:<plugin>:<id>`) inside an incognito, offline-CSP `WebView` with a bi-directional
//! `window.alton` bridge and live Alton theme CSS variables.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use alton_proto::{Call, CanvasFocus, CanvasScope};
use nsh_base::theme;
use nsh_core::{
    color::Rgba,
    element::{Owner, create_root},
    prelude::*,
};
use serde_json::{Value, json};

use crate::{
    desk::Desk,
    host::Host,
    stage::{Surface, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    ui::{Icon, Size, Type, Variant, button, label, small_icon_button},
};

/// Strict offline CSP: blocks external network requests, CDNs, frames, and plugins.
pub(crate) const OFFLINE_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; \
    style-src 'unsafe-inline'; img-src data: blob:; \
    font-src data:; media-src data: blob:; \
    connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none';";

const BASE_CSS: &str = "html,body{margin:0;padding:0;background:var(--alton-bg);color:var(--alton-fg);\
    font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;\
    -webkit-font-smoothing:antialiased;box-sizing:border-box;}*,*::before,*::after{box-sizing:inherit;}";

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

/// Finds the closing `>` of an HTML tag starting at `bytes[start] == b'<'`, respecting single-
/// and double-quoted attribute values.
fn find_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i + 1),
            None => {}
        }
        i += 1;
    }
    None
}

/// Strips any author-supplied `<meta http-equiv=...>` tags (such as `content-security-policy` or
/// `refresh`), respecting quoted attribute values so embedded `>` characters cannot truncate the match.
fn strip_http_equiv_meta(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut last = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && bytes.get(i + 1..i + 5).is_some_and(|t| t.eq_ignore_ascii_case(b"meta"))
            && bytes.get(i + 5).is_some_and(|b| b.is_ascii_whitespace() || *b == b'/' || *b == b'>')
            && let Some(end) = find_tag_end(bytes, i)
        {
            let tag = &raw[i..end];
            if tag.to_ascii_lowercase().contains("http-equiv") {
                out.push_str(&raw[last..i]);
                last = end;
                i = end;
                continue;
            }
            i = end;
            continue;
        }
        i += 1;
    }
    out.push_str(&raw[last..]);
    out
}

/// Skips ASCII whitespace and complete `<!-- ... -->` comments from `pos`.
fn skip_ws_and_comments(bytes: &[u8], mut pos: usize) -> usize {
    loop {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if bytes.get(pos..pos + 4) == Some(b"<!--")
            && let Some(rel_end) = bytes[pos + 4..].windows(3).position(|w| w == b"-->")
        {
            pos += 4 + rel_end + 3;
            continue;
        }
        return pos;
    }
}

/// Matches an opening tag `<name ...>` at `bytes[pos]` (case-insensitive) and returns the index
/// immediately after its closing `>`, provided it is not self-closing (`/>`).
fn consume_open_tag(bytes: &[u8], pos: usize, name: &[u8]) -> Option<usize> {
    let n = name.len();
    if bytes.get(pos) != Some(&b'<') {
        return None;
    }
    if !bytes.get(pos + 1..pos + 1 + n).is_some_and(|t| t.eq_ignore_ascii_case(name)) {
        return None;
    }
    let next = *bytes.get(pos + 1 + n)?;
    if !(next.is_ascii_whitespace() || next == b'>') {
        return None;
    }
    let end = find_tag_end(bytes, pos)?;
    let before_gt = bytes[pos + 1 + n..end - 1].iter().rev().find(|b| !b.is_ascii_whitespace()).copied();
    if before_gt == Some(b'/') {
        return None;
    }
    Some(end)
}

fn prepare_html_inner(raw_html: &str, extra_head: &str) -> String {
    let cleaned = strip_http_equiv_meta(raw_html);
    let head_inject = format!(
        "<meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{OFFLINE_CSP}\">\
         <style>{BASE_CSS}</style>{extra_head}"
    );
    let bytes = cleaned.as_bytes();
    let mut pos = skip_ws_and_comments(bytes, 0);
    if bytes.get(pos..pos + 9).is_some_and(|t| t.eq_ignore_ascii_case(b"<!doctype"))
        && let Some(end) = find_tag_end(bytes, pos)
    {
        pos = skip_ws_and_comments(bytes, end);
    }
    if let Some(after_html) = consume_open_tag(bytes, pos, b"html") {
        pos = skip_ws_and_comments(bytes, after_html);
        if let Some(after_head) = consume_open_tag(bytes, pos, b"head") {
            return format!("<!doctype html><html><head>{head_inject}{}", &cleaned[after_head..]);
        }
    } else if let Some(after_head) = consume_open_tag(bytes, pos, b"head") {
        return format!("<!doctype html><html><head>{head_inject}{}</html>", &cleaned[after_head..]);
    }
    format!("<!doctype html><html><head>{head_inject}</head><body>{cleaned}</body></html>")
}

/// Strips any author-supplied `<meta http-equiv>` tags and places Alton's strict offline CSP,
/// viewport, and base reset styles at byte 0 inside `<head>` so neither HTML comments nor
/// pre-`<head>` elements can precede or neutralize the CSP.
#[cfg(test)]
pub(crate) fn prepare_html(raw_html: &str) -> String {
    prepare_html_inner(raw_html, "")
}

/// Prepares HTML like [`prepare_html`] and injects a `<head>` bootstrap call that seeds
/// `window.alton.state` and `window.alton.theme` with the latest values before any author
/// scripts run, so HTML patches and manual reloads never revert to mount-time values.
pub(crate) fn prepare_html_with_context(raw_html: &str, state: &Value, theme: &Value) -> String {
    let bootstrap =
        format!("<script>window.__altonInit&&window.__altonInit({},{});</script>", js_json(state), js_json(theme));
    prepare_html_inner(raw_html, &bootstrap)
}

/// Builds the pre-content JS shim exposing `window.alton` and applying Alton's theme tokens.
pub(crate) fn bridge_script(initial_state: &Value, initial_theme: &Value) -> String {
    let state_js = js_json(initial_state);
    let theme_js = js_json(initial_theme);
    format!(
        r#"(function() {{
  const stateListeners = new Set();
  const themeListeners = new Set();
  let nextCallId = 0;
  const pendingCalls = new Map();
  function applyThemeVars(t) {{
    if (!t || typeof t !== 'object') return;
    const root = document.documentElement;
    if (!root) return;
    root.style.setProperty('--alton-bg', t.bg || '');
    root.style.setProperty('--alton-fg', t.fg || '');
    root.style.setProperty('--alton-card', t.card || '');
    root.style.setProperty('--alton-muted', t.muted || '');
    root.style.setProperty('--alton-muted-fg', t.mutedFg || '');
    root.style.setProperty('--alton-accent', t.accent || '');
    root.style.setProperty('--alton-accent-fg', t.accentFg || '');
    root.style.setProperty('--alton-border', t.border || '');
    root.style.colorScheme = t.dark ? 'dark' : 'light';
  }}
  function merge(base, patch) {{
    if (!patch || typeof patch !== 'object' || Array.isArray(patch)) return patch;
    const out = (base && typeof base === 'object' && !Array.isArray(base)) ? Object.assign({{}}, base) : {{}};
    for (const k of Object.keys(patch)) {{
      if (patch[k] === null) delete out[k];
      else out[k] = merge(out[k], patch[k]);
    }}
    return out;
  }}
  const alton = {{
    state: {state_js},
    theme: {theme_js},
    onState(fn) {{
      if (typeof fn === 'function') stateListeners.add(fn);
      return () => stateListeners.delete(fn);
    }},
    onTheme(fn) {{
      if (typeof fn === 'function') themeListeners.add(fn);
      return () => themeListeners.delete(fn);
    }},
    emit(action, payload) {{
      if (window.nsh && typeof window.nsh.postMessage === 'function') {{
        window.nsh.postMessage(JSON.stringify({{ type: 'event', action: String(action || ''), payload: payload === undefined ? null : payload }}));
      }}
    }},
    setState(patch) {{
      alton.state = merge(alton.state, patch);
      if (window.nsh && typeof window.nsh.postMessage === 'function') {{
        window.nsh.postMessage(JSON.stringify({{ type: 'state', patch: patch === undefined ? null : patch }}));
      }}
    }},
    call(method, params) {{
      return new Promise((resolve, reject) => {{
        if (!window.nsh || typeof window.nsh.postMessage !== 'function') {{
          reject(new Error('Alton bridge is unavailable'));
          return;
        }}
        const callId = 'c' + (++nextCallId);
        const timer = setTimeout(() => {{
          if (pendingCalls.delete(callId)) {{
            reject(new Error('Plugin call timed out: ' + String(method || '')));
          }}
        }}, 30000);
        pendingCalls.set(callId, {{ resolve, reject, timer }});
        window.nsh.postMessage(JSON.stringify({{
          type: 'call',
          callId,
          method: String(method || ''),
          params: params === undefined ? null : params,
        }}));
      }});
    }},
  }};
  window.alton = alton;
  window.__altonResolveCall = function(callId, ok, payload) {{
    const entry = pendingCalls.get(callId);
    if (!entry) return;
    pendingCalls.delete(callId);
    clearTimeout(entry.timer);
    if (ok) entry.resolve(payload);
    else entry.reject(new Error(typeof payload === 'string' ? payload : JSON.stringify(payload)));
  }};
  window.__altonInit = function(nextState, nextTheme) {{
    if (nextState !== undefined) alton.state = nextState;
    if (nextTheme && typeof nextTheme === 'object') {{
      alton.theme = nextTheme;
      applyThemeVars(nextTheme);
    }}
  }};
  window.__altonApplyState = function(next) {{
    alton.state = next;
    stateListeners.forEach((fn) => {{ try {{ fn(next); }} catch (e) {{ console.error(e); }} }});
  }};
  window.__altonApplyTheme = function(next) {{
    alton.theme = next;
    applyThemeVars(next);
    themeListeners.forEach((fn) => {{ try {{ fn(next); }} catch (e) {{ console.error(e); }} }});
  }};
  applyThemeVars(alton.theme);
  document.addEventListener('DOMContentLoaded', () => applyThemeVars(alton.theme), {{ once: true }});
}})();"#
    )
}

/// Live `Surface` implementation for a single host-owned HTML Canvas.
pub(crate) struct CanvasSurface {
    host: Host,
    scope: CanvasScope,
    producer: String,
    id: String,
    reload_nonce: Signal<u64>,
}

impl CanvasSurface {
    pub(crate) fn new(host: Host, scope: CanvasScope, producer: String, id: String) -> Self {
        Self { host, scope, producer, id, reload_nonce: signal(0u64) }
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
                .map(|c| SharedString::from(c.title))
                .unwrap_or_else(|| SharedString::from(title_id.clone()))
        });

        let close_label = computed(move || SharedString::from(format!("Hide {}", title.get())));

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

    fn body(&self, _ctx: SurfaceContext) -> AnyElement {
        let host = self.host;
        let scope = self.scope.clone();
        let producer = self.producer.clone();
        let id = self.id.clone();
        let web_ref = element_ref();

        let error_msg = signal(Option::<String>::None);
        let reload_nonce = self.reload_nonce;

        let initial_state = host.canvas(&scope, &producer, &id).map(|c| c.state).unwrap_or_else(|| json!({}));
        let initial_theme = current_theme_json();
        let initial_shim = bridge_script(&initial_state, &initial_theme);
        let bootstrapped = stored(RefCell::new((initial_state.clone(), initial_theme.clone())));

        // Memoize prepared HTML so state-only and theme-only updates do NOT reload the WebView.
        // When HTML does change (patch/replace/reload), read the latest state & theme untracked
        // so the reloaded document initializes with current values rather than mount-time ones.
        let html_scope = scope.clone();
        let html_producer = producer.clone();
        let html_id = id.clone();
        let raw_html = computed(move || {
            let nonce = reload_nonce.get();
            let mut html = host.canvas(&html_scope, &html_producer, &html_id).map(|c| c.html).unwrap_or_default();
            if nonce > 0 {
                html.push_str(&format!("\n<!-- reload:{nonce} -->"));
            }
            html
        });
        let prep_scope = scope.clone();
        let prep_producer = producer.clone();
        let prep_id = id.clone();
        let prepared_html = computed(move || {
            let html = raw_html.get();
            untracked(|| {
                let state =
                    host.canvas(&prep_scope, &prep_producer, &prep_id).map(|c| c.state).unwrap_or_else(|| json!({}));
                let theme = current_theme_json();
                bootstrapped.with(|cell| {
                    *cell.borrow_mut() = (state.clone(), theme.clone());
                });
                prepare_html_with_context(&html, &state, &theme)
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
                let js = format!("window.__altonApplyState && window.__altonApplyState({});", js_json(&canvas.state));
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
                let js = format!("window.__altonApplyTheme && window.__altonApplyTheme({});", js_json(&next));
                web_ref.inject_java_script(js);
            }
        });

        // Route host plugin RPC responses back to pending `window.alton.call(...)` promises.
        let reply_scope = scope.clone();
        let reply_producer = producer.clone();
        let reply_id = id.clone();
        let last_answer_seq = stored(RefCell::new(host.latest_plugin_answer_seq()));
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
                            "window.__altonResolveCall && window.__altonResolveCall({call_id_js}, true, {});",
                            js_json(val)
                        ),
                        Err(why) => format!(
                            "window.__altonResolveCall && window.__altonResolveCall({call_id_js}, false, {});",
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

        // Pass `None` as `base_url` so WebKit loads inline HTML at `about:blank` (which nsh's
        // navigation policy permits) rather than an unregistered custom scheme, while
        // `allow_navigation([])` still blocks every external `http:`/`https:` navigation.
        let web = web_view("")
            .element_ref(&web_ref)
            .flex_1()
            .w_full()
            .h_full()
            .incognito(true)
            .allow_navigation::<&str>([])
            .injected_java_script_before_content(initial_shim)
            .html(move || prepared_html.get(), None)
            .on_load(move |_: &WebNavigation| {
                error_msg.set(None);
                untracked(|| {
                    let (boot_state, boot_theme) = bootstrapped.with(|cell| cell.borrow().clone());
                    if let Some(canvas) = host.canvas(&load_scope, &load_producer, &load_id)
                        && canvas.state != boot_state
                    {
                        last_state.with(|cell| *cell.borrow_mut() = canvas.state.clone());
                        let js = format!(
                            "window.__altonApplyState && window.__altonApplyState({});",
                            js_json(&canvas.state)
                        );
                        web_ref.inject_java_script(js);
                    }
                    let cur_theme = current_theme_json();
                    if cur_theme != boot_theme {
                        last_theme.with(|cell| *cell.borrow_mut() = cur_theme.clone());
                        let js =
                            format!("window.__altonApplyTheme && window.__altonApplyTheme({});", js_json(&cur_theme));
                        web_ref.inject_java_script(js);
                    }
                });
            })
            .on_unavailable(move |msg: &str| {
                error_msg.set(Some(format!("WebView unavailable: {msg}")));
            })
            .on_process_terminated(move |msg: &str| {
                error_msg.set(Some(format!("Canvas process ended: {msg}")));
            })
            .on_message(move |raw: &str| {
                let Ok(parsed) = serde_json::from_str::<Value>(raw) else { return };
                let session = msg_scope.session_id().cloned();
                match parsed["type"].as_str() {
                    Some("event") => {
                        let action = parsed["action"].as_str().unwrap_or_default().to_owned();
                        if !action.is_empty() {
                            let payload = parsed.get("payload").cloned().unwrap_or(Value::Null);
                            host.ask(Call::CanvasEvent {
                                session,
                                producer: msg_producer.clone(),
                                id: msg_id.clone(),
                                action,
                                payload,
                            });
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
                                    "window.__altonResolveCall && window.__altonResolveCall({}, false, {});",
                                    js_json(&Value::String(call_id)),
                                    js_json(&Value::String("Not connected to the Alton host.".to_owned())),
                                );
                                web_ref.inject_java_script(js);
                            }
                        }
                    }
                    _ => {}
                }
            });

        view()
            .flex_1()
            .w_full()
            .h_full()
            .bg(|| theme().background)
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
                        .bg(|| theme().card)
                        .border_b_1()
                        .border_color(|| theme().border)
                        .child(
                            label(move || SharedString::from(error_msg.get().unwrap_or_default()), Type::Meta)
                                .text_color(|| theme().muted_foreground),
                        )
                        .child(button(Variant::Default, Size::Sm, "Reload").on_press(move || {
                            error_msg.set(None);
                            reload_nonce.update(|n| *n += 1);
                        }))
                },
            ))
            .child(web)
            .into_element()
    }

    fn header_tools(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let host = self.host;
        let scope = self.scope.clone();
        let producer = self.producer.clone();
        let id = self.id.clone();
        let reload_nonce = self.reload_nonce;

        Some(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(small_icon_button(Icon::Refresh, || SharedString::from("Reload canvas")).on_press(move || {
                    reload_nonce.update(|n| *n += 1);
                }))
                .child(small_icon_button(Icon::Copy, || SharedString::from("Copy canvas HTML")).on_press(move || {
                    if let Some(canvas) = host.canvas(&scope, &producer, &id) {
                        drop(set_clipboard_text(canvas.html));
                    }
                }))
                .into_element(),
        )
    }
}

/// Synchronizes host-owned Canvases into the Right Stage, registering/unregistering `CanvasSurface`
/// instances and auto-opening newly created `CanvasFocus::Auto` canvases for the active session.
pub(crate) fn sync_canvases(desk: Desk) {
    let stage = desk.stage();
    let registered = stored(RefCell::new((Option::<PathBuf>::None, HashMap::<SurfaceId, Owner>::new())));

    effect(move || {
        let host = desk.current();
        let host_home = host.place().home().clone();
        let canvases = host.all_canvases();
        let wanted: HashSet<SurfaceId> =
            canvases.iter().map(|c| SurfaceId::canvas_scoped(&c.scope, &c.producer, &c.id)).collect();

        untracked(|| {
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
                owner.dispose();
            }
            for canvas in canvases {
                let surface_id = SurfaceId::canvas_scoped(&canvas.scope, &canvas.producer, &canvas.id);
                let already = registered.with(|cell| cell.borrow().1.contains_key(&surface_id));
                if !already {
                    let (owner, surface) =
                        create_root(move || CanvasSurface::new(host, canvas.scope, canvas.producer, canvas.id));
                    registered.with(|cell| {
                        cell.borrow_mut().1.insert(surface_id, owner);
                    });
                    stage.register(surface);
                }
            }
        });
    });

    let last_opened = stored(RefCell::new(Option::<(PathBuf, CanvasScope, String, String, u64)>::None));
    effect(move || {
        let host = desk.current();
        let Some((scope, producer, id, focus, rev)) = host.canvas_arrived() else {
            return;
        };
        if focus != CanvasFocus::Auto {
            return;
        }
        let open_session = host.open_session().map(|s| s.id);
        let in_scope = match &scope {
            CanvasScope::Host => true,
            CanvasScope::Session { session } => open_session.as_ref() == Some(session),
        };
        if !in_scope {
            return;
        }
        let key = (host.place().home().clone(), scope.clone(), producer.clone(), id.clone(), rev);
        let should_open = last_opened.with(|cell| {
            let mut prev = cell.borrow_mut();
            if prev.as_ref() == Some(&key) {
                false
            } else {
                *prev = Some(key);
                true
            }
        });
        if should_open {
            untracked(|| {
                stage.open(SurfaceId::canvas_scoped(&scope, &producer, &id));
            });
        }
    });
}

#[cfg(test)]
mod tests {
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
        assert!(script.contains("window.alton = alton;"));
    }

    #[test]
    fn bridge_script_applies_muted_fg_and_accent_fg_vars() {
        let script = bridge_script(
            &json!({}),
            &json!({ "dark": true, "mutedFg": "#a3a29a", "accent": "#ecebe6", "accentFg": "#141413" }),
        );
        assert!(script.contains("--alton-muted-fg"));
        assert!(script.contains("--alton-accent-fg"));
        assert!(script.contains("#a3a29a"));
        assert!(script.contains("#141413"));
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
        let input = r#"<!doctype html><html><head><script>window.seen = window.alton.state;</script></head><body>Hi</body></html>"#;
        let state = json!({ "status": "running", "progress": 75, "note": "</script>" });
        let theme = json!({ "dark": false, "bg": "#ffffff" });
        let out = prepare_html_with_context(input, &state, &theme);

        let csp_pos = out.find(OFFLINE_CSP).expect("CSP present");
        let init_pos = out.find("window.__altonInit&&window.__altonInit(").expect("bootstrap present");
        let author_pos = out.find("window.seen = window.alton.state;").expect("author script present");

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
        assert!(script.contains("window.__altonInit = function(nextState, nextTheme)"));
        assert!(script.contains("call(method, params)"));
        assert!(script.contains("window.__altonResolveCall = function(callId, ok, payload)"));
    }
}
