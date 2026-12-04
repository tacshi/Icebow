//! Sandboxed offline HTML Canvas surface hosted in the Right Stage.
//!
//! Renders host-owned canvases produced by agents (`canvas:agent:<id>`) and future daemon plugins
//! (`canvas:<plugin>:<id>`) inside an incognito, offline-CSP `WebView` with a bi-directional
//! `window.gannet` bridge and live Gannet theme CSS variables.

use std::{cell::RefCell, collections::HashSet};

use gannet_proto::{CanvasFocus, CanvasScope};
use nsh_base::theme;
use nsh_core::{color::Rgba, prelude::*};
use regex::Regex;
use serde_json::{Value, json};

use crate::{
    desk::Desk,
    host::Host,
    stage::{Surface, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    ui::{Corner, Icon, Type, corner, foot_icon_button, label},
};

/// Strict offline CSP: blocks external network requests, CDNs, frames, and plugins.
pub(crate) const OFFLINE_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; \
    style-src 'unsafe-inline'; img-src data: blob:; \
    font-src data:; media-src data: blob:; \
    connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none';";

const BASE_CSS: &str = "html,body{margin:0;padding:0;background:var(--gannet-bg);color:var(--gannet-fg);\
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

/// Strips any author-supplied CSP `<meta>` tags and injects Gannet's strict offline CSP, viewport,
/// and base reset styles into `raw_html`.
pub(crate) fn prepare_html(raw_html: &str) -> String {
    let strip_csp = Regex::new(r#"(?is)<meta\b[^>]*http-equiv\s*=\s*["']?content-security-policy["']?[^>]*>"#).ok();
    let cleaned = match strip_csp {
        Some(re) => re.replace_all(raw_html, "").into_owned(),
        None => raw_html.to_owned(),
    };
    let head_inject = format!(
        "<meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{OFFLINE_CSP}\">\
         <style>{BASE_CSS}</style>"
    );
    let head_re = Regex::new(r"(?i)<head\b[^>]*>").ok();
    if let Some(m) = head_re.as_ref().and_then(|re| re.find(&cleaned)) {
        let mut out = String::with_capacity(cleaned.len() + head_inject.len());
        out.push_str(&cleaned[..m.end()]);
        out.push_str(&head_inject);
        out.push_str(&cleaned[m.end()..]);
        return out;
    }
    let html_re = Regex::new(r"(?i)<html\b[^>]*>").ok();
    if let Some(m) = html_re.as_ref().and_then(|re| re.find(&cleaned)) {
        let mut out = String::with_capacity(cleaned.len() + head_inject.len() + 16);
        out.push_str(&cleaned[..m.end()]);
        out.push_str("<head>");
        out.push_str(&head_inject);
        out.push_str("</head>");
        out.push_str(&cleaned[m.end()..]);
        return out;
    }
    format!("<!doctype html><html><head>{head_inject}</head><body>{cleaned}</body></html>")
}

/// Builds the pre-content JS shim exposing `window.gannet` and applying Gannet's theme tokens.
pub(crate) fn bridge_script(initial_state: &Value, initial_theme: &Value) -> String {
    let state_js = js_json(initial_state);
    let theme_js = js_json(initial_theme);
    format!(
        r#"(function() {{
  const stateListeners = new Set();
  const themeListeners = new Set();
  function applyThemeVars(t) {{
    if (!t || typeof t !== 'object') return;
    const root = document.documentElement;
    if (!root) return;
    root.style.setProperty('--gannet-bg', t.bg || '');
    root.style.setProperty('--gannet-fg', t.fg || '');
    root.style.setProperty('--gannet-card', t.card || '');
    root.style.setProperty('--gannet-muted', t.muted || '');
    root.style.setProperty('--gannet-muted-fg', t.mutedFg || '');
    root.style.setProperty('--gannet-accent', t.accent || '');
    root.style.setProperty('--gannet-accent-fg', t.accentFg || '');
    root.style.setProperty('--gannet-border', t.border || '');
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
  const gannet = {{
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
      gannet.state = merge(gannet.state, patch);
      if (window.nsh && typeof window.nsh.postMessage === 'function') {{
        window.nsh.postMessage(JSON.stringify({{ type: 'state', patch: patch === undefined ? null : patch }}));
      }}
    }},
  }};
  window.gannet = gannet;
  window.__gannetApplyState = function(next) {{
    gannet.state = next;
    stateListeners.forEach((fn) => {{ try {{ fn(next); }} catch (e) {{ console.error(e); }} }});
  }};
  window.__gannetApplyTheme = function(next) {{
    gannet.theme = next;
    applyThemeVars(next);
    themeListeners.forEach((fn) => {{ try {{ fn(next); }} catch (e) {{ console.error(e); }} }});
  }};
  applyThemeVars(gannet.theme);
  document.addEventListener('DOMContentLoaded', () => applyThemeVars(gannet.theme), {{ once: true }});
}})();"#
    )
}

/// Live `Surface` implementation for a single host-owned HTML Canvas.
pub(crate) struct CanvasSurface {
    host: Host,
    scope: CanvasScope,
    producer: String,
    id: String,
    web_ref: Stored<ElementRef>,
    reload_nonce: Signal<u64>,
}

impl CanvasSurface {
    pub(crate) fn new(host: Host, scope: CanvasScope, producer: String, id: String) -> Self {
        Self { host, scope, producer, id, web_ref: stored(element_ref()), reload_nonce: signal(0u64) }
    }

    fn surface_id(&self) -> SurfaceId {
        SurfaceId::canvas(&self.producer, &self.id)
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
        let web_ref = self.web_ref.with(|r| *r);

        let error_msg = signal(Option::<String>::None);
        let reload_nonce = self.reload_nonce;

        let initial_state = host.canvas(&scope, &producer, &id).map(|c| c.state).unwrap_or_else(|| json!({}));
        let initial_shim = bridge_script(&initial_state, &current_theme_json());

        // Memoize prepared HTML so state-only updates do NOT reload the WebView.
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
        let prepared_html = computed(move || prepare_html(&raw_html.get()));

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
                let js = format!("window.__gannetApplyState && window.__gannetApplyState({});", js_json(&canvas.state));
                web_ref.inject_java_script(js);
            }
        });

        // Push live theme updates on light/dark switch without reloading the WebView.
        let last_theme = stored(RefCell::new(current_theme_json()));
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
                let js = format!("window.__gannetApplyTheme && window.__gannetApplyTheme({});", js_json(&next));
                web_ref.inject_java_script(js);
            }
        });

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
                            host.send_canvas_event(session, msg_producer.clone(), msg_id.clone(), action, payload);
                        }
                    }
                    Some("state") => {
                        let patch = parsed.get("patch").cloned().unwrap_or(Value::Null);
                        host.set_canvas_state(session, msg_producer.clone(), msg_id.clone(), patch);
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
                        .child(
                            nsh_base::button()
                                .px_2p5()
                                .py_1()
                                .rounded(|| corner(Corner::Small))
                                .bg(|| theme().muted)
                                .on_press(move || {
                                    error_msg.set(None);
                                    reload_nonce.update(|n| *n += 1);
                                })
                                .child(label(|| SharedString::from("Reload"), Type::Meta)),
                        )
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
                .child(foot_icon_button(Icon::Refresh, || SharedString::from("Reload canvas")).on_press(move || {
                    reload_nonce.update(|n| *n += 1);
                }))
                .child(foot_icon_button(Icon::Copy, || SharedString::from("Copy canvas HTML")).on_press(move || {
                    if let Some(canvas) = host.canvas(&scope, &producer, &id) {
                        drop(set_clipboard(canvas.html));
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
    let registered = stored(RefCell::new(HashSet::<SurfaceId>::new()));

    effect(move || {
        let host = desk.current();
        let canvases = host.all_canvases();
        let wanted: HashSet<SurfaceId> = canvases.iter().map(|c| SurfaceId::canvas(&c.producer, &c.id)).collect();

        untracked(|| {
            let mut stale = Vec::new();
            registered.with(|cell| {
                cell.borrow_mut().retain(|id| {
                    if wanted.contains(id) {
                        true
                    } else {
                        stale.push(id.clone());
                        false
                    }
                });
            });
            for id in stale {
                stage.unregister(&id);
            }
            for canvas in canvases {
                let surface_id = SurfaceId::canvas(&canvas.producer, &canvas.id);
                let is_new = registered.with(|cell| cell.borrow_mut().insert(surface_id));
                if is_new {
                    stage.register(CanvasSurface::new(host, canvas.scope, canvas.producer, canvas.id));
                }
            }
        });
    });

    let last_opened = stored(RefCell::new(Option::<(CanvasScope, String, String, u64)>::None));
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
        let key = (scope, producer.clone(), id.clone(), rev);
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
                stage.open(SurfaceId::canvas(&producer, &id));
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
        assert!(script.contains("window.gannet = gannet;"));
    }

    #[test]
    fn bridge_script_applies_muted_fg_and_accent_fg_vars() {
        let script = bridge_script(&json!({}), &json!({ "dark": true, "mutedFg": "#a3a29a", "accent": "#ecebe6", "accentFg": "#141413" }));
        assert!(script.contains("--gannet-muted-fg"));
        assert!(script.contains("--gannet-accent-fg"));
        assert!(script.contains("#a3a29a"));
        assert!(script.contains("#141413"));
    }
}
