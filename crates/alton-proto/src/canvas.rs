use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::SessionId;

/// Default producer name for canvases created by an agent via MCP tools.
pub const CANVAS_PRODUCER_AGENT: &str = "agent";

/// Maximum size of a single canvas HTML document (512 KiB), leaving headroom under [`crate::MAX_FRAME`].
pub const MAX_CANVAS_HTML: usize = 512 * 1024;

/// Maximum serialized size of a canvas JSON state payload (128 KiB).
pub const MAX_CANVAS_STATE: usize = 128 * 1024;

/// Which scope a canvas belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CanvasScope {
    /// Bound to a single session (agent canvases and session-scoped plugin canvases).
    Session { session: SessionId },
    /// Bound to the host computer (host-scoped plugin canvases).
    Host,
}

impl CanvasScope {
    pub fn session(session: SessionId) -> Self {
        Self::Session { session }
    }

    pub fn session_id(&self) -> Option<&SessionId> {
        match self {
            Self::Session { session } => Some(session),
            Self::Host => None,
        }
    }
}

/// How the UI should respond when a canvas is created or updated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanvasFocus {
    /// Open or focus the Stage automatically on creation unless the user explicitly dismissed it.
    #[default]
    Auto,
    /// Update silently in the background (badge/card only, do not open Stage).
    Passive,
}

/// A targeted text replacement applied to a canvas's HTML document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasPatch {
    pub find: String,
    pub replace: String,
}

/// A host-owned interactive HTML canvas, produced by an agent or a future plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Canvas {
    pub id: String,
    #[serde(default = "default_producer")]
    pub producer: String,
    pub scope: CanvasScope,
    pub title: String,
    pub rev: u64,
    pub html: String,
    #[serde(default)]
    pub state: Value,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub focus: CanvasFocus,
}

fn default_producer() -> String {
    CANVAS_PRODUCER_AGENT.to_owned()
}

/// A structured interaction emitted from a canvas via `window.alton.emit(action, payload)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasEvent {
    pub seq: u64,
    pub action: String,
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub at: u64,
}

/// Result of publishing a standalone Canvas snapshot to Cloudflare Drop / temporary Workers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasShareResult {
    /// Live public temporary URL (e.g. `https://<slug>.<account>.workers.dev`).
    pub url: String,
    /// Optional Cloudflare dashboard claim URL to keep the deployment beyond 60 minutes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_url: Option<String>,
    /// Estimated Unix timestamp (milliseconds) when the temporary deployment expires (~60 min).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    /// CLI runner used to publish (`wrangler`, `bunx`, `npx`, or `pnpm`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub runner: String,
}

/// Strict offline CSP used by both live Canvases and exported standalone HTML snapshots.
pub const CANVAS_OFFLINE_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; \
    style-src 'unsafe-inline'; img-src data: blob:; \
    font-src data:; media-src data: blob:; \
    connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none';";

/// Base reset CSS shared by live Canvases and exported standalone HTML snapshots.
pub const CANVAS_BASE_CSS: &str = "html,body{margin:0;padding:0;background:var(--alton-bg);color:var(--alton-fg);\
    font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;\
    -webkit-font-smoothing:antialiased;box-sizing:border-box;}*,*::before,*::after{box-sizing:inherit;}";

/// Default dark theme tokens used when a caller does not supply a theme object.
pub fn default_canvas_theme() -> Value {
    serde_json::json!({
        "dark": true,
        "bg": "#141413",
        "fg": "#ecebe6",
        "card": "#1c1c1a",
        "muted": "#262623",
        "mutedFg": "#a3a29a",
        "accent": "#ecebe6",
        "accentFg": "#141413",
        "border": "#2e2e2a",
    })
}

/// Escapes a JSON value for safe embedding inside an inline `<script>` tag.
pub fn canvas_js_json(value: &Value) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "{}".to_owned())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn escape_html_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Finds the closing `>` of an HTML tag starting at `bytes[start] == b'<'`, respecting quoted attrs.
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

/// Wraps `raw_html` with Alton's strict offline CSP, viewport, base CSS, and `extra_head` at byte 0
/// inside `<head>` so author HTML cannot precede or override the CSP.
pub fn prepare_canvas_html(raw_html: &str, extra_head: &str) -> String {
    let cleaned = strip_http_equiv_meta(raw_html);
    let head_inject = format!(
        "<meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{CANVAS_OFFLINE_CSP}\">\
         <style>{CANVAS_BASE_CSS}</style>{extra_head}"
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

/// Builds a self-contained standalone HTML document for sharing or exporting a Canvas outside Alton.
///
/// Bakes the current `state` and `theme` tokens, preserves the offline CSP, and provides a local
/// `window.alton` shim so interactive widgets using `state`, `setState`, `onState`, and CSS theme
/// variables continue to work in any browser without requiring `window.nsh`.
pub fn build_standalone_canvas_html(raw_html: &str, title: &str, state: &Value, theme: Option<&Value>) -> String {
    let fallback_theme = default_canvas_theme();
    let theme = theme.filter(|v| v.is_object()).unwrap_or(&fallback_theme);
    let state_js = canvas_js_json(state);
    let theme_js = canvas_js_json(theme);
    let has_title = raw_html.to_ascii_lowercase().contains("<title");
    let title_tag = if !has_title && !title.trim().is_empty() {
        format!("<title>{}</title>", escape_html_text(title.trim()))
    } else {
        String::new()
    };
    let shim = format!(
        r#"{title_tag}<script>(function(){{
  const stateListeners = new Set();
  const themeListeners = new Set();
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
      if (k === '__proto__' || k === 'constructor' || k === 'prototype') continue;
      if (patch[k] === null) delete out[k];
      else out[k] = merge(Object.prototype.hasOwnProperty.call(out, k) ? out[k] : undefined, patch[k]);
    }}
    return out;
  }}
  const alton = {{
    standalone: true,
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
      if (typeof console !== 'undefined' && console.info) {{
        console.info('[Alton standalone canvas] emit ignored:', action, payload);
      }}
    }},
    setState(patch) {{
      alton.state = merge(alton.state, patch);
      stateListeners.forEach((fn) => {{ try {{ fn(alton.state); }} catch (e) {{ console.error(e); }} }});
    }},
    call(method) {{
      return Promise.reject(new Error('Host plugin call unavailable in shared snapshot: ' + String(method || '')));
    }},
  }};
  window.alton = alton;
  applyThemeVars(alton.theme);
  document.addEventListener('DOMContentLoaded', () => applyThemeVars(alton.theme), {{ once: true }});
}})();</script>"#
    );
    prepare_canvas_html(raw_html, &shim)
}

/// Validates a canvas `id` or `producer` slug (ASCII lowercase letters, digits, `-`, `_`).
pub fn valid_canvas_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 64
        && slug.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_')
}

fn is_poisoned_json_key(key: &str) -> bool {
    matches!(key, "__proto__" | "constructor" | "prototype")
}

/// Applies JSON merge-patch semantics (RFC 7396) to merge `patch` into `target`.
pub fn merge_json_state(target: &mut Value, patch: Value) {
    match (target, patch) {
        (Value::Object(base), Value::Object(updates)) => {
            for (key, value) in updates {
                if is_poisoned_json_key(&key) {
                    continue;
                }
                if value.is_null() {
                    base.remove(&key);
                } else {
                    merge_json_state(base.entry(key).or_insert(Value::Null), value);
                }
            }
        }
        (slot, mut replacement) => {
            if let Value::Object(ref mut map) = replacement {
                map.retain(|k, _| !is_poisoned_json_key(k));
            }
            *slot = replacement;
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn canvas_slug_validation() {
        assert!(valid_canvas_slug("pricing-calc"));
        assert!(valid_canvas_slug("agent"));
        assert!(valid_canvas_slug("board_2"));
        assert!(!valid_canvas_slug(""));
        assert!(!valid_canvas_slug("Upper"));
        assert!(!valid_canvas_slug("a/b"));
        assert!(!valid_canvas_slug("a:b"));
    }

    #[test]
    fn json_state_merge_patch_updates_removes_and_filters_poisoned_keys() {
        let mut state = json!({ "a": 1, "b": { "x": 10, "y": 20 }, "c": "keep" });
        merge_json_state(
            &mut state,
            json!({
                "b": { "y": null, "z": 30, "__proto__": { "polluted": true } },
                "d": true,
                "constructor": "bad",
                "prototype": "bad"
            }),
        );
        assert_eq!(state, json!({ "a": 1, "b": { "x": 10, "z": 30 }, "c": "keep", "d": true }));
        assert!(CANVAS_OFFLINE_CSP.contains("form-action 'none';"));
    }

    #[test]
    fn canvas_round_trips_over_json() {
        let canvas = Canvas {
            id: "calc".into(),
            producer: CANVAS_PRODUCER_AGENT.into(),
            scope: CanvasScope::session(SessionId("w1".into())),
            title: "Pricing".into(),
            rev: 3,
            html: "<h1>Hi</h1>".into(),
            state: json!({ "count": 2 }),
            updated_at: 1_700_000_000_000,
            focus: CanvasFocus::Auto,
        };
        let wire = serde_json::to_value(&canvas).unwrap();
        assert_eq!(serde_json::from_value::<Canvas>(wire).unwrap(), canvas);
    }

    #[test]
    fn standalone_canvas_html_bakes_csp_title_state_theme_and_local_shim() {
        let raw = r#"<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="default-src *"></head><body><script>window.seen = window.alton.state;</script></body></html>"#;
        let state = json!({ "count": 42, "note": "</script><script>x()</script>" });
        let theme = json!({ "dark": false, "bg": "#ffffff", "fg": "#111111" });
        let out = build_standalone_canvas_html(raw, "Pricing <Calc>", &state, Some(&theme));

        let csp_pos = out.find(CANVAS_OFFLINE_CSP).expect("offline CSP injected");
        let title_pos = out.find("<title>Pricing &lt;Calc&gt;</title>").expect("escaped title injected");
        let shim_pos = out.find("standalone: true").expect("standalone shim injected");
        let author_pos = out.find("window.seen = window.alton.state;").expect("author script kept");
        assert!(csp_pos < title_pos);
        assert!(title_pos < shim_pos);
        assert!(shim_pos < author_pos);
        assert!(!out.contains("default-src *"));
        assert!(!out.contains("</script><script>x()</script>"));
        assert!(out.contains("\\u003c/script\\u003e"));
        assert!(out.contains("#ffffff"));
    }

    #[test]
    fn standalone_canvas_html_preserves_existing_title_and_wraps_fragments() {
        let with_title = "<html><head><title>Own</title></head><body>Hi</body></html>";
        let out = build_standalone_canvas_html(with_title, "Fallback", &json!({}), None);
        assert!(out.contains("<title>Own</title>"));
        assert!(!out.contains("<title>Fallback</title>"));

        let fragment = build_standalone_canvas_html("<div>Hello</div>", "Card", &json!({ "ok": true }), None);
        assert!(fragment.starts_with("<!doctype html><html><head>"));
        assert!(fragment.contains("<title>Card</title>"));
        assert!(fragment.ends_with("<body><div>Hello</div></body></html>"));
    }

    #[test]
    fn canvas_share_result_round_trips() {
        let shared = CanvasShareResult {
            url: "https://pricing-calc.demo.workers.dev".into(),
            claim_url: Some("https://dash.cloudflare.com/claim?token=abc".into()),
            expires_at: Some(1_700_003_600_000),
            runner: "npx".into(),
        };
        let wire = serde_json::to_value(&shared).unwrap();
        assert_eq!(serde_json::from_value::<CanvasShareResult>(wire).unwrap(), shared);
    }
}
