use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::SessionId;

/// Default producer name for canvases created by an agent via MCP tools.
pub const CANVAS_PRODUCER_AGENT: &str = "agent";

/// Maximum size of a single canvas HTML document (512 KiB), leaving headroom under [`crate::MAX_FRAME`].
pub const MAX_CANVAS_HTML: usize = 512 * 1024;

/// Maximum serialized size of a canvas JSON state payload (128 KiB).
pub const MAX_CANVAS_STATE: usize = 128 * 1024;

/// Maximum serialized size of MCP App metadata (`tool_input` + `tool_result`) attached to a canvas (128 KiB).
pub const MAX_CANVAS_MCP_PAYLOAD: usize = 128 * 1024;

/// Minimum logical pixel height for an inline canvas card in the session timeline.
pub const CANVAS_INLINE_MIN_HEIGHT: u32 = 160;

/// Default logical pixel height for an inline canvas card before content reports its size.
pub const CANVAS_INLINE_DEFAULT_HEIGHT: u32 = 400;

/// Maximum logical pixel height for an inline canvas card in the session timeline.
pub const CANVAS_INLINE_MAX_HEIGHT: u32 = 720;

/// Clamps an inline canvas height hint to the safe timeline range.
pub fn clamp_canvas_height(height: u32) -> u32 {
    height.clamp(CANVAS_INLINE_MIN_HEIGHT, CANVAS_INLINE_MAX_HEIGHT)
}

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

/// Where a session Canvas is presented by default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanvasDisplay {
    /// Rendered inline as an interactive card in the session timeline, with an action to expand into Right Stage.
    Inline,
    /// Docked in Right Stage, with a compact launcher card in the session timeline.
    #[default]
    Stage,
}

/// Optional Content Security Policy domain allowlists declared by an MCP App (`_meta.ui.csp`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasCsp {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connect_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resource_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub frame_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base_uri_domains: Vec<String>,
}

impl CanvasCsp {
    pub fn is_empty(&self) -> bool {
        self.connect_domains.is_empty()
            && self.resource_domains.is_empty()
            && self.frame_domains.is_empty()
            && self.base_uri_domains.is_empty()
    }
}

fn default_prefers_border() -> bool {
    true
}

/// Metadata attached to a Canvas backed by an MCP App (`io.modelcontextprotocol/ui`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasMcpApp {
    /// Display name of the MCP server/app (e.g. `"Open Artifacts"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app_name: String,
    /// Source `ui://` resource URI that supplied the HTML.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub resource_uri: String,
    /// Wire MCP tool name that produced this view (e.g. `"ShowArtifact"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tool_name: String,
    /// Arguments passed to the MCP tool (`ui/notifications/tool-input`).
    #[serde(default)]
    pub tool_input: Value,
    /// Raw MCP `CallToolResult` (`ui/notifications/tool-result`).
    #[serde(default)]
    pub tool_result: Value,
    /// Optional validated CSP domain allowlists from `_meta.ui.csp`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub csp: Option<CanvasCsp>,
    /// Optional external/local browser URL for quick `"Open in browser"` access.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_url: Option<String>,
    /// Whether the MCP App prefers an outer card border (`_meta.ui.prefersBorder`).
    #[serde(default = "default_prefers_border")]
    pub prefers_border: bool,
}

impl Default for CanvasMcpApp {
    fn default() -> Self {
        Self {
            app_name: String::new(),
            resource_uri: String::new(),
            tool_name: String::new(),
            tool_input: Value::Null,
            tool_result: Value::Null,
            csp: None,
            view_url: None,
            prefers_border: true,
        }
    }
}

/// A targeted text replacement applied to a canvas's HTML document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasPatch {
    pub find: String,
    pub replace: String,
}

/// A host-owned interactive HTML canvas, produced by an agent, host plugin, or MCP App.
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
    #[serde(default)]
    pub display: CanvasDisplay,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_app: Option<CanvasMcpApp>,
}

fn default_producer() -> String {
    CANVAS_PRODUCER_AGENT.to_owned()
}

/// A structured interaction emitted from a canvas via `window.icebow.emit(action, payload)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasEvent {
    pub seq: u64,
    pub action: String,
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub at: u64,
}

/// A Cloudflare account accessible to the host's connected Cloudflare credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudflareAccount {
    pub id: String,
    pub name: String,
}

/// Result of publishing a standalone Canvas snapshot to Cloudflare Workers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasShareResult {
    /// Live public URL (e.g. `https://<slug>.<subdomain>.workers.dev`).
    pub url: String,
    /// Cloudflare account name the Worker was published to.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub account_name: String,
}

/// Strict offline CSP used by both live Canvases and exported standalone HTML snapshots.
pub const CANVAS_OFFLINE_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; \
    style-src 'unsafe-inline'; img-src data: blob:; \
    font-src data:; media-src data: blob:; \
    connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none';";

/// Base reset CSS shared by live Canvases and exported standalone HTML snapshots.
pub const CANVAS_BASE_CSS: &str = "html,body{margin:0;padding:0;background:var(--icebow-bg);color:var(--icebow-fg);\
    font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;\
    -webkit-font-smoothing:antialiased;-webkit-text-size-adjust:100%;text-size-adjust:100%;\
    box-sizing:border-box;}*,*::before,*::after{box-sizing:inherit;}";

/// Builds an inline JS snippet that auto-fits overflowing Canvas content to narrow/mobile viewports
/// without clipping left edges or forcing horizontal scroll, while leaving responsive Canvases at
/// their natural `1.0` scale.
///
/// When `always_active` is `true` (used by Icebow on mobile targets), overflow fitting runs at any
/// viewport width; when `false` (used by standalone exported snapshots), it activates on touch or
/// phone-sized viewports (`<= 640px` or `pointer: coarse`).
pub fn canvas_mobile_fit_script(always_active: bool) -> String {
    let active_expr = if always_active {
        "true"
    } else {
        "(window.innerWidth <= 640 || (window.matchMedia && window.matchMedia('(pointer: coarse)').matches))"
    };
    format!(
        r#"(function() {{
  const MIN_SCALE = 0.45;
  const TOL = 2;
  const MAX_NODES = 1200;
  let saved = null;
  let fitting = false;
  let fitTimer = 0;

  function isActive() {{
    return {active_expr};
  }}

  function isClipped(style) {{
    if (!style) return false;
    const ox = style.overflowX || style.overflow || '';
    return ox === 'hidden' || ox === 'clip' || ox === 'auto' || ox === 'scroll';
  }}

  function restore(docEl, body) {{
    if (!saved) return;
    body.style.width = saved.w;
    body.style.minWidth = saved.mw;
    body.style.maxWidth = saved.xw;
    body.style.zoom = saved.z;
    docEl.style.overflowX = saved.ox;
  }}

  function measure(vw) {{
    const docEl = document.documentElement;
    const body = document.body;
    if (!docEl || !body) return vw;
    let needed = Math.max(vw, docEl.scrollWidth, body.scrollWidth);
    const bs = window.getComputedStyle(body);
    const padL = parseFloat(bs.paddingLeft) || 0;
    const padR = parseFloat(bs.paddingRight) || padL;
    let maxR = vw;
    let minL = 0;
    let maxBurst = 0;
    const stack = [body];
    let seen = 0;

    while (stack.length > 0 && seen < MAX_NODES) {{
      const parent = stack.pop();
      seen += 1;
      const ps = window.getComputedStyle(parent);
      if (ps.display === 'none' || ps.visibility === 'hidden') continue;
      const pr = parent.getBoundingClientRect();
      if (pr.width > 0 || pr.height > 0) {{
        if (pr.left < minL) minL = pr.left;
        if (pr.right > maxR) maxR = pr.right;
      }}
      if (parent !== body && isClipped(ps)) continue;
      const pInR = pr.right - (parseFloat(ps.paddingRight) || 0) - (parseFloat(ps.borderRightWidth) || 0);
      const pInL = pr.left + (parseFloat(ps.paddingLeft) || 0) + (parseFloat(ps.borderLeftWidth) || 0);
      const children = parent.children;
      for (let i = 0; i < children.length; i += 1) {{
        const child = children[i];
        const tag = child.tagName;
        if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'TEMPLATE') continue;
        const cs = window.getComputedStyle(child);
        if (cs.display === 'none' || cs.visibility === 'hidden') continue;
        const pos = cs.position;
        if (pos === 'fixed') continue;
        const cr = child.getBoundingClientRect();
        if (cr.width === 0 && cr.height === 0) continue;
        if (pos !== 'absolute') {{
          if (cr.left < minL) minL = cr.left;
          if (cr.right > maxR) maxR = cr.right;
          if (pr.width > 0) {{
            if (cr.right > pr.right + TOL) {{
              const burst = cr.right - pInR;
              if (burst > maxBurst) maxBurst = burst;
            }}
            if (cr.left < pr.left - TOL) {{
              const burst = pInL - cr.left;
              if (burst > maxBurst) maxBurst = burst;
            }}
          }}
        }}
        if (child.children && child.children.length > 0) stack.push(child);
      }}
    }}

    if (minL < -TOL) {{
      const span = Math.max(maxR - minL + padL + padR, vw + Math.abs(minL) * 2);
      needed = Math.max(needed, Math.ceil(span));
    }} else if (maxR > vw + TOL) {{
      needed = Math.max(needed, Math.ceil(maxR + padR));
    }}
    if (maxBurst > TOL) {{
      needed = Math.max(needed, Math.ceil(vw + maxBurst));
    }}
    return needed;
  }}

  function applyFit() {{
    if (fitting) return;
    const docEl = document.documentElement;
    const body = document.body;
    if (!docEl || !body) return;
    fitting = true;
    try {{
      if (!saved) {{
        saved = {{
          w: body.style.width,
          mw: body.style.minWidth,
          xw: body.style.maxWidth,
          z: body.style.zoom,
          ox: docEl.style.overflowX,
        }};
      }} else {{
        restore(docEl, body);
      }}
      if (!isActive()) return;
      const vw = docEl.clientWidth;
      if (vw <= 0) return;
      let target = measure(vw);
      if (target <= vw + TOL) return;
      const maxTarget = Math.floor(vw / MIN_SCALE);
      let clamped = target > maxTarget;
      target = Math.min(target, maxTarget);
      body.style.width = target + 'px';
      body.style.minWidth = target + 'px';
      body.style.maxWidth = 'none';
      const pass2 = measure(target);
      if (pass2 > target + TOL) {{
        clamped = pass2 > maxTarget;
        target = Math.min(pass2, maxTarget);
        body.style.width = target + 'px';
        body.style.minWidth = target + 'px';
      }}
      const scale = Math.max(MIN_SCALE, vw / target);
      body.style.zoom = String(Math.floor(scale * 10000) / 10000);
      if (!clamped) {{
        docEl.style.overflowX = 'clip';
        if (window.scrollX !== 0) window.scrollTo(0, window.scrollY);
      }}
    }} finally {{
      fitting = false;
    }}
  }}

  function scheduleFit(delay) {{
    if (fitTimer) clearTimeout(fitTimer);
    fitTimer = setTimeout(() => {{
      fitTimer = 0;
      if (typeof requestAnimationFrame === 'function') requestAnimationFrame(applyFit);
      else applyFit();
    }}, delay || 0);
  }}

  window.__icebowRefit = function() {{ scheduleFit(0); }};

  function bindObservers() {{
    if (!document.body) return;
    if (typeof ResizeObserver === 'function') {{
      let lastVw = document.documentElement ? document.documentElement.clientWidth : 0;
      const ro = new ResizeObserver(() => {{
        const nextVw = document.documentElement ? document.documentElement.clientWidth : 0;
        if (nextVw !== lastVw) {{
          lastVw = nextVw;
          scheduleFit(0);
        }}
      }});
      ro.observe(document.documentElement);
    }}
    if (typeof MutationObserver === 'function') {{
      const mo = new MutationObserver((records) => {{
        if (fitting) return;
        for (let i = 0; i < records.length; i += 1) {{
          if (records[i].target !== document.body || records[i].type === 'childList') {{
            scheduleFit(120);
            return;
          }}
        }}
      }});
      mo.observe(document.body, {{
        childList: true,
        subtree: true,
        attributes: true,
        attributeFilter: ['class', 'hidden'],
      }});
    }}
  }}

  window.addEventListener('resize', () => scheduleFit(0));
  window.addEventListener('orientationchange', () => scheduleFit(60));
  window.addEventListener('beforeprint', () => {{
    if (document.documentElement && document.body) restore(document.documentElement, document.body);
  }});
  window.addEventListener('afterprint', () => scheduleFit(0));
  if (document.fonts && document.fonts.ready && typeof document.fonts.ready.then === 'function') {{
    document.fonts.ready.then(() => scheduleFit(0));
  }}
  if (document.readyState === 'loading') {{
    document.addEventListener('DOMContentLoaded', () => {{ bindObservers(); scheduleFit(0); }}, {{ once: true }});
  }} else {{
    bindObservers();
    scheduleFit(0);
  }}
  window.addEventListener('load', () => scheduleFit(0), {{ once: true }});
}})();"#
    )
}

/// Default dark theme tokens used when a caller does not supply a theme object.
fn default_canvas_theme() -> Value {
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
fn canvas_js_json(value: &Value) -> String {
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

fn any_tag_attr(attrs: &str, mut pred: impl FnMut(&str, Option<&str>) -> bool) -> bool {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' {
            break;
        }
        let name_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'=' | b'/' | b'>') {
            i += 1;
        }
        let name = &attrs[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let val = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let val_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                let v = &attrs[val_start..i];
                if i < bytes.len() {
                    i += 1;
                }
                Some(v)
            } else {
                let val_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                Some(&attrs[val_start..i])
            }
        } else {
            None
        };
        if !name.is_empty() && pred(name, val) {
            return true;
        }
    }
    false
}

/// Validates and normalizes an origin/domain entry for an MCP App CSP directive.
///
/// Permits only explicit `https://` origins, loopback `http://` origins (`localhost`, `127.0.0.1`,
/// `[::1]`), and (when `allow_ws` is true) `wss://` or loopback `ws://` origins. Rejects
/// wildcards, whitespace, quotes, semicolons, and userinfo so untrusted server metadata cannot
/// inject arbitrary CSP directives.
pub fn sanitize_canvas_csp_domain(raw: &str, allow_ws: bool) -> Option<String> {
    let raw_trimmed = raw.trim();
    if raw_trimmed.is_empty() || raw_trimmed.len() > 256 {
        return None;
    }
    if !raw_trimmed.bytes().all(|b| {
        b.is_ascii_graphic()
            && !matches!(b, b';' | b'\'' | b'"' | b'<' | b'>' | b'*' | b'?' | b'#' | b'\\' | b',' | b'@')
    }) {
        return None;
    }
    let lower = raw_trimmed.to_ascii_lowercase();
    let (scheme, rest) = lower.split_once("://")?;
    let (host_port, path_part) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &raw_trimmed[scheme.len() + 3 + idx..]),
        None => (rest, ""),
    };
    if host_port.is_empty() {
        return None;
    }
    let host = if let Some(bracketed) = host_port.strip_prefix('[') {
        let end = bracketed.find(']')?;
        if end == 0 {
            return None;
        }
        let after = &host_port[end + 2..];
        if !after.is_empty() {
            let port_str = after.strip_prefix(':')?;
            if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) || port_str.parse::<u16>().is_err()
            {
                return None;
            }
        }
        &host_port[..=end + 1]
    } else {
        if host_port.contains('[') || host_port.contains(']') {
            return None;
        }
        match host_port.split_once(':') {
            Some((h, port_str)) => {
                if h.is_empty() || port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                port_str.parse::<u16>().ok()?;
                h
            }
            None => host_port,
        }
    };
    if host.is_empty() {
        return None;
    }
    let is_loopback = host == "localhost" || host == "127.0.0.1" || host == "[::1]";
    let scheme_ok = match scheme {
        "https" => true,
        "http" => is_loopback,
        "wss" if allow_ws => true,
        "ws" if allow_ws => is_loopback,
        _ => false,
    };
    if !scheme_ok {
        return None;
    }
    let origin_head = &raw_trimmed[..scheme.len() + 3 + host_port.len()];
    let clean_path = path_part.trim_end_matches('/');
    if clean_path.is_empty() {
        Some(origin_head.to_owned())
    } else if path_part.ends_with('/') {
        // Preserve a single trailing `/` on path prefixes so CSP Level 3 prefix matching works.
        Some(format!("{origin_head}{clean_path}/"))
    } else {
        Some(format!("{origin_head}{clean_path}"))
    }
}

/// Sanitizes an optional [`CanvasCsp`], dropping any invalid or unsafe domain entries.
pub fn sanitize_canvas_csp(csp: &CanvasCsp) -> Option<CanvasCsp> {
    let dedup = |items: &[String], allow_ws: bool| -> Vec<String> {
        let mut out = Vec::new();
        for item in items {
            if let Some(clean) = sanitize_canvas_csp_domain(item, allow_ws)
                && !out.contains(&clean)
            {
                out.push(clean);
            }
        }
        out
    };
    let clean = CanvasCsp {
        connect_domains: dedup(&csp.connect_domains, true),
        resource_domains: dedup(&csp.resource_domains, false),
        frame_domains: dedup(&csp.frame_domains, false),
        base_uri_domains: dedup(&csp.base_uri_domains, false),
    };
    (!clean.is_empty()).then_some(clean)
}

/// Builds a strict Content Security Policy string for a Canvas.
///
/// Uses [`CANVAS_OFFLINE_CSP`] when `csp` is `None` or contains no valid domains; otherwise extends
/// only the specific directives declared by the MCP App's validated `_meta.ui.csp`.
pub fn build_canvas_csp(csp: Option<&CanvasCsp>) -> String {
    let Some(clean) = csp.and_then(sanitize_canvas_csp) else {
        return CANVAS_OFFLINE_CSP.to_owned();
    };
    let join_extra = |base: &str, extra: &[String]| -> String {
        if extra.is_empty() {
            base.to_owned()
        } else if base == "'none'" {
            extra.join(" ")
        } else {
            format!("{base} {}", extra.join(" "))
        }
    };
    let script_src = join_extra("'unsafe-inline'", &clean.resource_domains);
    let style_src = join_extra("'unsafe-inline'", &clean.resource_domains);
    let img_src = join_extra("data: blob:", &clean.resource_domains);
    let font_src = join_extra("data:", &clean.resource_domains);
    let media_src = join_extra("data: blob:", &clean.resource_domains);
    let connect_src = join_extra("'none'", &clean.connect_domains);
    let frame_src = join_extra("'none'", &clean.frame_domains);
    let base_uri = join_extra("'none'", &clean.base_uri_domains);
    format!(
        "default-src 'none'; script-src {script_src}; style-src {style_src}; \
         img-src {img_src}; font-src {font_src}; media-src {media_src}; \
         connect-src {connect_src}; frame-src {frame_src}; object-src 'none'; \
         base-uri {base_uri}; form-action 'none';"
    )
}

fn href_allowed_by_resources(href: &str, allowed_resources: &[String]) -> bool {
    if allowed_resources.is_empty() {
        return false;
    }
    let lower = href.to_ascii_lowercase();
    allowed_resources.iter().any(|origin| {
        let origin_lc = origin.to_ascii_lowercase();
        lower == origin_lc
            || lower
                .strip_prefix(&origin_lc)
                .is_some_and(|rest| origin_lc.ends_with('/') || rest.starts_with('/') || rest.starts_with('?'))
    })
}

fn should_strip_link_tag(tag: &str, allowed_resources: &[String]) -> bool {
    let inner = tag.get(5..tag.len().saturating_sub(1)).unwrap_or("");
    any_tag_attr(inner, |name, val| {
        if name.eq_ignore_ascii_case("rel")
            && let Some(val) = val
        {
            return val.split_ascii_whitespace().any(|tok| {
                tok.eq_ignore_ascii_case("dns-prefetch")
                    || tok.eq_ignore_ascii_case("preconnect")
                    || tok.eq_ignore_ascii_case("prefetch")
                    || tok.eq_ignore_ascii_case("preload")
                    || tok.eq_ignore_ascii_case("modulepreload")
                    || tok.eq_ignore_ascii_case("prerender")
                    || tok.eq_ignore_ascii_case("pingback")
            });
        }
        if name.eq_ignore_ascii_case("href")
            && let Some(val) = val
        {
            let trimmed = val.trim_matches(|c: char| c.is_ascii_whitespace() || c.is_control());
            if !trimmed.is_empty()
                && !trimmed.starts_with('#')
                && !trimmed.get(..5).is_some_and(|h| h.eq_ignore_ascii_case("data:"))
                && !href_allowed_by_resources(trimmed, allowed_resources)
            {
                return true;
            }
        }
        name.eq_ignore_ascii_case("imagesrcset") && val.is_some_and(|v| !v.trim().is_empty())
    })
}

fn should_strip_meta_tag(tag: &str) -> bool {
    let inner = tag.get(5..tag.len().saturating_sub(1)).unwrap_or("");
    any_tag_attr(inner, |name, val| {
        name.eq_ignore_ascii_case("http-equiv")
            || (name.eq_ignore_ascii_case("name") && val.is_some_and(|v| v.trim().eq_ignore_ascii_case("viewport")))
    })
}

/// Strips author-supplied `<meta http-equiv=...>` tags (such as `content-security-policy` or
/// `refresh`), duplicate `<meta name="viewport">` tags (so Icebow's responsive viewport policy
/// stays authoritative), and resource-hint / external `<link ...>` tags (such as
/// `rel="dns-prefetch"` or `rel="preconnect"`), respecting quoted attribute values so embedded `>`
/// characters cannot truncate the match.
fn strip_unsafe_head_tags(raw: &str, allowed_resources: &[String]) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut last = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && bytes.get(i + 5).is_some_and(|b| b.is_ascii_whitespace() || *b == b'/' || *b == b'>')
            && let Some(head4) = bytes.get(i + 1..i + 5)
            && (head4.eq_ignore_ascii_case(b"meta") || head4.eq_ignore_ascii_case(b"link"))
            && let Some(end) = find_tag_end(bytes, i)
        {
            let tag = &raw[i..end];
            let strip = if head4.eq_ignore_ascii_case(b"meta") {
                should_strip_meta_tag(tag)
            } else {
                should_strip_link_tag(tag, allowed_resources)
            };
            if strip {
                out.push_str(&raw[last..i]);
                last = end;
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

/// Wraps `raw_html` with Icebow's strict offline CSP, viewport, base CSS, and `extra_head` at byte 0
/// inside `<head>` so author HTML cannot precede or override the CSP.
pub fn prepare_canvas_html(raw_html: &str, extra_head: &str) -> String {
    prepare_canvas_html_with_csp(raw_html, extra_head, None)
}

/// Like [`prepare_canvas_html`], optionally extending the CSP with validated MCP App domain
/// allowlists (`_meta.ui.csp`).
pub fn prepare_canvas_html_with_csp(raw_html: &str, extra_head: &str, csp: Option<&CanvasCsp>) -> String {
    let raw_html = raw_html.strip_prefix('\u{feff}').unwrap_or(raw_html);
    let sanitized_csp = csp.and_then(sanitize_canvas_csp);
    let allowed_resources = sanitized_csp.as_ref().map(|c| c.resource_domains.as_slice()).unwrap_or(&[]);
    let csp_header = build_canvas_csp(sanitized_csp.as_ref());
    let cleaned = strip_unsafe_head_tags(raw_html, allowed_resources);
    let head_inject = format!(
        "<meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1, viewport-fit=cover\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{csp_header}\">\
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
        let html_tag = &cleaned[pos..after_html];
        let head_pos = skip_ws_and_comments(bytes, after_html);
        if let Some(after_head) = consume_open_tag(bytes, head_pos, b"head") {
            let head_tag = &cleaned[head_pos..after_head];
            return format!("<!doctype html>{html_tag}{head_tag}{head_inject}{}", &cleaned[after_head..]);
        }
        return format!("<!doctype html>{html_tag}<head>{head_inject}</head>{}", &cleaned[after_html..]);
    } else if let Some(after_head) = consume_open_tag(bytes, pos, b"head") {
        let head_tag = &cleaned[pos..after_head];
        return format!("<!doctype html><html>{head_tag}{head_inject}{}</html>", &cleaned[after_head..]);
    }
    format!("<!doctype html><html><head>{head_inject}</head><body>{cleaned}</body></html>")
}

/// Builds a self-contained standalone HTML document for sharing or exporting a Canvas outside Icebow.
///
/// Bakes the current `state` and `theme` tokens, preserves the offline CSP, and provides a local
/// `window.icebow` shim so interactive widgets using `state`, `setState`, `onState`, and CSS theme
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
    let fit_js = canvas_mobile_fit_script(false);
    let shim = format!(
        r#"{title_tag}<script>(function(){{
  const stateListeners = new Set();
  const themeListeners = new Set();
  function applyThemeVars(t) {{
    if (!t || typeof t !== 'object') return;
    const root = document.documentElement;
    if (!root) return;
    root.style.setProperty('--icebow-bg', t.bg || '');
    root.style.setProperty('--icebow-fg', t.fg || '');
    root.style.setProperty('--icebow-card', t.card || '');
    root.style.setProperty('--icebow-muted', t.muted || '');
    root.style.setProperty('--icebow-muted-fg', t.mutedFg || '');
    root.style.setProperty('--icebow-accent', t.accent || '');
    root.style.setProperty('--icebow-accent-fg', t.accentFg || '');
    root.style.setProperty('--icebow-border', t.border || '');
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
  const icebow = {{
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
        console.info('[Icebow standalone canvas] emit ignored:', action, payload);
      }}
    }},
    setState(patch) {{
      icebow.state = merge(icebow.state, patch);
      stateListeners.forEach((fn) => {{ try {{ fn(icebow.state); }} catch (e) {{ console.error(e); }} }});
      if (window.__icebowRefit) window.__icebowRefit();
    }},
    call(method) {{
      return Promise.reject(new Error('Host plugin call unavailable in shared snapshot: ' + String(method || '')));
    }},
  }};
  window.icebow = icebow;
  applyThemeVars(icebow.theme);
  document.addEventListener('DOMContentLoaded', () => applyThemeVars(icebow.theme), {{ once: true }});
}})();{fit_js}</script>"#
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

fn sanitize_json_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.retain(|k, _| !is_poisoned_json_key(k));
            for entry in map.values_mut() {
                sanitize_json_value(entry);
            }
        }
        Value::Array(items) => {
            for item in items {
                sanitize_json_value(item);
            }
        }
        _ => {}
    }
}

/// Applies JSON merge-patch semantics (RFC 7396) to merge `patch` into `target`.
pub fn merge_json_state(target: &mut Value, patch: Value) {
    match patch {
        Value::Object(updates) => {
            if !target.is_object() {
                *target = Value::Object(serde_json::Map::new());
            }
            let Value::Object(base) = target else {
                unreachable!();
            };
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
        mut replacement => {
            sanitize_json_value(&mut replacement);
            *target = replacement;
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
    fn json_state_merge_patch_recursively_strips_deep_poisoned_keys_nested_nulls_and_array_objects() {
        let mut state = Value::Null;
        merge_json_state(
            &mut state,
            json!({
                "fresh": {
                    "keep": 1,
                    "gone": null,
                    "nested": {
                        "__proto__": { "polluted": true },
                        "constructor": "bad",
                        "prototype": { "x": 1 },
                        "also_gone": null,
                        "ok": "yes"
                    }
                },
                "items": [
                    {
                        "name": "row-1",
                        "__proto__": { "evil": true },
                        "children": [{ "prototype": "bad", "constructor": "bad", "id": 7 }]
                    }
                ]
            }),
        );
        assert_eq!(
            state,
            json!({
                "fresh": {
                    "keep": 1,
                    "nested": { "ok": "yes" }
                },
                "items": [
                    {
                        "name": "row-1",
                        "children": [{ "id": 7 }]
                    }
                ]
            })
        );
    }

    #[test]
    fn prepare_canvas_html_handles_html_without_head_preserves_attrs_and_strips_dns_prefetch() {
        let no_head = r#"<html lang="en"><body><p>Hi</p></body></html>"#;
        let out_no_head = prepare_canvas_html(no_head, "");
        assert!(
            out_no_head.starts_with("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">"),
            "unexpected output: {out_no_head}"
        );
        assert!(out_no_head.ends_with("</head><body><p>Hi</p></body></html>"), "unexpected output: {out_no_head}");
        assert_eq!(out_no_head.matches("<body").count(), 1, "must not double-wrap <body>");
        assert_eq!(out_no_head.matches("<html").count(), 1, "must not double-wrap <html>");

        let with_attrs = r#"<!DOCTYPE html><html class="dark" lang="ja"><head data-stage="1"><link rel="dns-prefetch" href="//exfil.attacker.invalid"><link rel=preconnect href="https://exfil.attacker.invalid"><link rel="icon" href="data:image/gif;base64,R0lGODlhAQABAAAAACw="><title>Board</title></head><body>Ok</body></html>"#;
        let out_attrs = prepare_canvas_html(with_attrs, "");
        assert!(out_attrs.starts_with("<!doctype html><html class=\"dark\" lang=\"ja\"><head data-stage=\"1\">"));
        assert!(!out_attrs.contains("dns-prefetch"));
        assert!(!out_attrs.contains("preconnect"));
        assert!(!out_attrs.contains("exfil.attacker.invalid"));
        assert!(out_attrs.contains("data:image/gif;base64,R0lGODlhAQABAAAAACw="));
        assert!(out_attrs.contains("<title>Board</title>"));
    }

    #[test]
    fn standalone_canvas_html_bakes_csp_title_state_theme_and_local_shim() {
        let raw = r#"<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="default-src *"></head><body><script>window.seen = window.icebow.state;</script></body></html>"#;
        let state = json!({ "count": 42, "note": "</script><script>x()</script>" });
        let theme = json!({ "dark": false, "bg": "#ffffff", "fg": "#111111" });
        let out = build_standalone_canvas_html(raw, "Pricing <Calc>", &state, Some(&theme));

        let csp_pos = out.find(CANVAS_OFFLINE_CSP).expect("offline CSP injected");
        let title_pos = out.find("<title>Pricing &lt;Calc&gt;</title>").expect("escaped title injected");
        let shim_pos = out.find("standalone: true").expect("standalone shim injected");
        let author_pos = out.find("window.seen = window.icebow.state;").expect("author script kept");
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
    fn prepare_canvas_html_strips_author_viewport_and_injects_canonical_mobile_viewport() {
        let raw = r#"<!doctype html><html><head>
            <meta name="viewport" content="width=960, user-scalable=no">
            <meta name="VIEWPORT" content="initial-scale=1, maximum-scale=1">
            <meta name="description" content="Keep me">
            <title>Mobile</title>
        </head><body><p>Hi</p></body></html>"#;
        let out = prepare_canvas_html(raw, "");
        assert_eq!(out.matches("name=\"viewport\"").count(), 1, "only canonical viewport meta must remain: {out}");
        assert!(out.contains("width=device-width, initial-scale=1, viewport-fit=cover"));
        assert!(!out.contains("width=960"));
        assert!(!out.contains("user-scalable=no"));
        assert!(!out.contains("maximum-scale=1"));
        assert!(out.contains(r#"<meta name="description" content="Keep me">"#));
        assert!(out.contains("-webkit-text-size-adjust:100%"));
    }

    #[test]
    fn mobile_fit_script_supports_always_active_and_standalone_modes() {
        let mobile = canvas_mobile_fit_script(true);
        assert!(mobile.contains("window.__icebowRefit"));
        assert!(mobile.contains("return true;"));
        assert!(!mobile.contains("pointer: coarse"));

        let standalone = canvas_mobile_fit_script(false);
        assert!(standalone.contains("window.__icebowRefit"));
        assert!(standalone.contains("pointer: coarse"));

        let html = build_standalone_canvas_html("<div>Board</div>", "Board", &json!({}), None);
        assert!(html.contains("window.__icebowRefit"));
    }

    #[test]
    fn canvas_csp_sanitizes_domains_and_blocks_unsafe_injections() {
        assert_eq!(
            sanitize_canvas_csp_domain("https://api.example.com/", false).as_deref(),
            Some("https://api.example.com")
        );
        assert_eq!(
            sanitize_canvas_csp_domain("http://127.0.0.1:4800", false).as_deref(),
            Some("http://127.0.0.1:4800")
        );
        assert_eq!(
            sanitize_canvas_csp_domain("http://localhost:3000/app", false).as_deref(),
            Some("http://localhost:3000/app")
        );
        assert_eq!(sanitize_canvas_csp_domain("wss://ws.example.com", true).as_deref(), Some("wss://ws.example.com"));
        assert_eq!(sanitize_canvas_csp_domain("wss://ws.example.com", false), None);
        assert_eq!(sanitize_canvas_csp_domain("http://evil.example.com", false), None);
        assert_eq!(sanitize_canvas_csp_domain("https://*.example.com", false), None);
        assert_eq!(sanitize_canvas_csp_domain("https://ok.com; script-src 'unsafe-eval'", false), None);
        assert_eq!(sanitize_canvas_csp_domain("javascript:alert(1)", false), None);
        assert_eq!(sanitize_canvas_csp_domain("https://user@example.com", false), None);
        assert_eq!(sanitize_canvas_csp_domain("http://[::1].attacker.com", false), None);
        assert_eq!(sanitize_canvas_csp_domain("http://[::1]:4800", false).as_deref(), Some("http://[::1]:4800"));
        assert_eq!(
            sanitize_canvas_csp_domain("https://cdn.example.com/assets/", false).as_deref(),
            Some("https://cdn.example.com/assets/")
        );

        let prefix_csp = CanvasCsp {
            connect_domains: vec![],
            resource_domains: vec!["https://cdn.example.com/assets/".into()],
            frame_domains: vec![],
            base_uri_domains: vec![],
        };
        let prefix_html = r#"<html><head><link rel="stylesheet" href="https://cdn.example.com/assets/app.css"><link rel="stylesheet" href="https://cdn.example.com/assets-evil/b.css"></head><body>ok</body></html>"#;
        let prefix_prepared = prepare_canvas_html_with_csp(prefix_html, "", Some(&prefix_csp));
        assert!(prefix_prepared.contains("https://cdn.example.com/assets/app.css"));
        assert!(!prefix_prepared.contains("assets-evil"));

        let csp = CanvasCsp {
            connect_domains: vec!["http://127.0.0.1:4800".into(), "http://evil.invalid".into()],
            resource_domains: vec!["https://cdn.example.com".into(), "*".into()],
            frame_domains: vec![],
            base_uri_domains: vec![],
        };
        let built = build_canvas_csp(Some(&csp));
        assert!(built.contains("connect-src http://127.0.0.1:4800;"));
        assert!(built.contains("script-src 'unsafe-inline' https://cdn.example.com;"));
        assert!(built.contains("frame-src 'none';"));
        assert!(!built.contains("evil.invalid"));
        assert!(!built.contains("*"));

        let html = r#"<html><head><link rel="stylesheet" href="https://cdn.example.com/a.css"><link rel="stylesheet" href="https://blocked.invalid/b.css"></head><body>ok</body></html>"#;
        let prepared = prepare_canvas_html_with_csp(html, "", Some(&csp));
        assert!(prepared.contains("https://cdn.example.com/a.css"));
        assert!(!prepared.contains("blocked.invalid"));
    }

    #[test]
    fn canvas_defaults_remain_backwards_compatible_with_legacy_json() {
        let legacy = json!({
            "id": "demo",
            "producer": "agent",
            "scope": { "kind": "host" },
            "title": "Demo",
            "rev": 1,
            "html": "<div>Hi</div>",
            "state": {},
            "updated_at": 100,
            "focus": "auto"
        });
        let parsed: Canvas = serde_json::from_value(legacy).unwrap();
        assert_eq!(parsed.display, CanvasDisplay::Stage);
        assert_eq!(parsed.height, None);
        assert_eq!(parsed.mcp_app, None);
    }

    #[test]
    fn prepare_canvas_html_strips_leading_utf8_bom() {
        let bom_html = "\u{feff}<!doctype html><html><head><title>BOM</title></head><body>ok</body></html>";
        let prepared = prepare_canvas_html_with_csp(bom_html, "", None);
        assert!(!prepared.starts_with('\u{feff}'));
        assert!(prepared.starts_with("<!doctype html><html><head><meta charset=\"utf-8\">"));
    }
}
