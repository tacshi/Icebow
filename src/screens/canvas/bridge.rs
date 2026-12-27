use super::*;

/// Shared WebView vertical scroll helper installed as `window.__icebowScrollBy(delta)`.
///
/// Scrolls `window` when the document itself overflows vertically; otherwise picks the largest
/// visible `overflow-y: auto|scroll|overlay` container (preferring one that can still move in the
/// requested direction) so full-viewport app-shell canvases and previews scroll intuitively.
/// Uses smooth scrolling for single taps and instant steps for rapid D-pad hold repeats or
/// reduced-motion environments.
pub(crate) const WEBVIEW_SCROLL_HELPER_JS: &str = r#"
  let lastRemoteScrollAt = 0;
  function canScrollY(el, delta) {
    if (!el) return false;
    return delta > 0
      ? (el.scrollTop + el.clientHeight) < (el.scrollHeight - 1)
      : el.scrollTop > 1;
  }
  function pickScrollContainer(delta) {
    const doc = document.scrollingElement || document.documentElement || document.body;
    if (doc && (doc.scrollHeight - doc.clientHeight) > 4) {
      return window;
    }
    const vw = window.innerWidth || (document.documentElement ? document.documentElement.clientWidth : 0);
    const vh = window.innerHeight || (document.documentElement ? document.documentElement.clientHeight : 0);
    let bestMovable = null;
    let bestMovableArea = 0;
    let bestAny = null;
    let bestAnyArea = 0;
    const all = document.body ? document.body.querySelectorAll('*') : [];
    for (let i = 0; i < all.length; i += 1) {
      const el = all[i];
      if (el.clientHeight < 40 || el.clientWidth < 40) continue;
      if ((el.scrollHeight - el.clientHeight) <= 4) continue;
      const cs = window.getComputedStyle(el);
      if (cs.display === 'none' || cs.visibility === 'hidden') continue;
      const oy = cs.overflowY;
      if (oy !== 'auto' && oy !== 'scroll' && oy !== 'overlay') continue;
      const r = el.getBoundingClientRect();
      const visW = Math.max(0, Math.min(r.right, vw) - Math.max(r.left, 0));
      const visH = Math.max(0, Math.min(r.bottom, vh) - Math.max(r.top, 0));
      const area = visW * visH;
      if (area <= 0) continue;
      if (area > bestAnyArea) {
        bestAnyArea = area;
        bestAny = el;
      }
      if (canScrollY(el, delta) && area > bestMovableArea) {
        bestMovableArea = area;
        bestMovable = el;
      }
    }
    return bestMovable || bestAny || window;
  }
  window.__icebowScrollBy = function(delta) {
    if (typeof delta !== 'number' || !Number.isFinite(delta) || delta === 0) return false;
    const now = Date.now();
    const rapid = (now - lastRemoteScrollAt) < 200;
    lastRemoteScrollAt = now;
    const reduced = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
    const behavior = (rapid || reduced) ? 'auto' : 'smooth';
    const target = pickScrollContainer(delta);
    try {
      if (target === window) {
        window.scrollBy({ top: delta, left: 0, behavior });
      } else if (typeof target.scrollBy === 'function') {
        target.scrollBy({ top: delta, left: 0, behavior });
      } else {
        target.scrollTop += delta;
      }
      return true;
    } catch (_) {
      try {
        if (target === window) window.scrollBy(0, delta);
        else target.scrollTop += delta;
        return true;
      } catch (__) {
        return false;
      }
    }
  };"#;

/// Builds a self-contained JS snippet that scrolls a WebView vertically by `delta` CSS pixels,
/// lazily installing `window.__icebowScrollBy` on pages that do not run the Canvas bridge shim.
pub(crate) fn scroll_webview_js(delta: f32) -> Option<String> {
    if !delta.is_finite() || delta == 0.0 {
        return None;
    }
    Some(format!(
        "(function(){{if(typeof window.__icebowScrollBy!=='function'){{{WEBVIEW_SCROLL_HELPER_JS}}}window.__icebowScrollBy({delta});}})();"
    ))
}

/// Builds the pre-content JS shim exposing `window.icebow` and applying Icebow's theme tokens.
#[cfg(test)]
pub(crate) fn bridge_script(initial_state: &Value, initial_theme: &Value) -> String {
    bridge_script_with_options(
        initial_state,
        initial_theme,
        print::INTERCEPT_WINDOW_PRINT,
        cfg!(any(target_os = "ios", target_os = "android")),
    )
}

#[cfg(test)]
pub(crate) fn bridge_script_with_print(initial_state: &Value, initial_theme: &Value, intercept_print: bool) -> String {
    bridge_script_with_options(initial_state, initial_theme, intercept_print, false)
}

#[cfg(test)]
pub(crate) fn bridge_script_with_options(
    initial_state: &Value,
    initial_theme: &Value,
    intercept_print: bool,
    mobile_fit: bool,
) -> String {
    bridge_script_full(initial_state, initial_theme, intercept_print, mobile_fit, None, "fullscreen", false)
}

pub(crate) fn bridge_script_full(
    initial_state: &Value,
    initial_theme: &Value,
    intercept_print: bool,
    mobile_fit: bool,
    mcp_app: Option<&CanvasMcpApp>,
    display_mode: &str,
    report_height: bool,
) -> String {
    let state_js = js_json(initial_state);
    let theme_js = js_json(initial_theme);
    let fit_js = if mobile_fit { canvas_mobile_fit_script(true) } else { String::new() };
    let desktop = !mobile_fit;
    let platform_str = if desktop { "desktop" } else { "mobile" };
    let host_version = env!("CARGO_PKG_VERSION");
    let resize_js = if report_height {
        r#"
  let lastReportedHeight = 0;
  let explicitHeightActive = false;
  let resizeRaf = 0;
  function reportInlineHeight(h, explicit) {
    if (!post || !Number.isFinite(h) || h <= 0) return;
    if (explicit) explicitHeightActive = true;
    const rounded = Math.ceil(h);
    if (Math.abs(rounded - lastReportedHeight) < 4) return;
    lastReportedHeight = rounded;
    post(JSON.stringify({ type: 'resize', height: rounded }));
  }
  function measureNaturalHeight() {
    const body = document.body;
    if (!body) return 0;
    const bs = window.getComputedStyle(body);
    const padBottom = parseFloat(bs.paddingBottom) || 0;
    let maxBottom = 0;
    const children = body.children;
    for (let i = 0; i < children.length; i += 1) {
      const el = children[i];
      const tag = el.tagName;
      if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'TEMPLATE') continue;
      const cs = window.getComputedStyle(el);
      if (cs.display === 'none' || cs.visibility === 'hidden' || cs.position === 'fixed') continue;
      const r = el.getBoundingClientRect();
      if (r.height > 0 && r.bottom > maxBottom) maxBottom = r.bottom;
    }
    const fromChildren = maxBottom > 0 ? Math.ceil(maxBottom + padBottom) : 0;
    const scrollH = Math.ceil(body.scrollHeight || 0);
    const vwH = window.innerHeight || 0;
    if (scrollH > vwH + 2) return scrollH;
    return fromChildren > 0 ? fromChildren : scrollH;
  }
  function scheduleHeightProbe() {
    if (explicitHeightActive || resizeRaf) return;
    const run = () => {
      resizeRaf = 0;
      if (explicitHeightActive) return;
      const h = measureNaturalHeight();
      if (h > 0) reportInlineHeight(h, false);
    };
    resizeRaf = (typeof requestAnimationFrame === 'function') ? requestAnimationFrame(run) : setTimeout(run, 32);
  }
  function bindHeightObservers() {
    if (!document.body) return;
    if (typeof ResizeObserver === 'function') {
      const ro = new ResizeObserver(() => scheduleHeightProbe());
      ro.observe(document.body);
    }
    if (typeof MutationObserver === 'function') {
      const mo = new MutationObserver(() => scheduleHeightProbe());
      mo.observe(document.body, { childList: true, subtree: true, attributes: true });
    }
    scheduleHeightProbe();
  }
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', bindHeightObservers, { once: true });
  } else {
    bindHeightObservers();
  }
  window.addEventListener('load', () => setTimeout(scheduleHeightProbe, 50), { once: true });"#
    } else {
        "  function reportInlineHeight() {}"
    };
    let mcp_js = if let Some(app) = mcp_app {
        let meta = json!({
            "appName": app.app_name,
            "toolName": app.tool_name,
            "toolInput": app.tool_input,
            "toolResult": app.tool_result,
            "displayMode": display_mode,
            "platform": platform_str,
            "hostVersion": host_version,
            "maxHeight": if desktop { 560 } else { 440 },
        });
        let meta_js = js_json(&meta);
        format!(
            r#"
  const mcpMeta = {meta_js};
  let mcpInitialized = false;
  let mcpDelivered = false;
  let mcpCurrentMode = mcpMeta.displayMode || 'inline';
  function mcpThemeVars(t) {{
    if (!t || typeof t !== 'object') return {{}};
    return {{
      '--color-background-primary': t.bg || '',
      '--color-background-secondary': t.card || '',
      '--color-background-tertiary': t.muted || '',
      '--color-text-primary': t.fg || '',
      '--color-text-secondary': t.mutedFg || '',
      '--color-border-primary': t.border || '',
      '--color-accent-primary': t.accent || '',
      '--icebow-bg': t.bg || '',
      '--icebow-fg': t.fg || '',
      '--icebow-card': t.card || '',
      '--icebow-muted': t.muted || '',
      '--icebow-muted-fg': t.mutedFg || '',
      '--icebow-accent': t.accent || '',
      '--icebow-accent-fg': t.accentFg || '',
      '--icebow-border': t.border || '',
    }};
  }}
  function buildMcpHostContext() {{
    const t = icebow.theme || {{}};
    const ctx = {{
      theme: t.dark ? 'dark' : 'light',
      displayMode: mcpCurrentMode,
      availableDisplayModes: ['inline', 'fullscreen'],
      platform: mcpMeta.platform || 'desktop',
      styles: {{ variables: mcpThemeVars(t) }},
    }};
    if (mcpCurrentMode === 'inline' && mcpMeta.maxHeight) {{
      ctx.containerDimensions = {{ maxHeight: mcpMeta.maxHeight }};
    }}
    return ctx;
  }}
  function sendToMcpGuest(msg) {{
    try {{
      window.dispatchEvent(new MessageEvent('message', {{
        data: msg,
        origin: window.location.origin || 'null',
        source: window,
      }}));
    }} catch (e) {{
      console.error('[Icebow MCP App] message dispatch failed:', e);
    }}
  }}
  function extractContentText(content) {{
    if (typeof content === 'string') return content;
    if (Array.isArray(content)) {{
      return content
        .map((c) => (c && typeof c === 'object' && typeof c.text === 'string' ? c.text : ''))
        .filter(Boolean)
        .join('\n');
    }}
    if (content && typeof content === 'object' && typeof content.text === 'string') return content.text;
    return '';
  }}
  function notifyMcpHostContext() {{
    if (!mcpInitialized) return;
    sendToMcpGuest({{
      jsonrpc: '2.0',
      method: 'ui/notifications/host-context-changed',
      params: buildMcpHostContext(),
    }});
  }}
  function handleMcpGuestMessage(msg) {{
    const method = msg.method;
    const id = msg.id;
    const params = msg.params && typeof msg.params === 'object' ? msg.params : {{}};
    const replyOk = (result) => {{
      if (id !== undefined && id !== null) {{
        setTimeout(() => sendToMcpGuest({{ jsonrpc: '2.0', id, result }}), 0);
      }}
    }};
    const replyErr = (code, message) => {{
      if (id !== undefined && id !== null) {{
        setTimeout(() => sendToMcpGuest({{ jsonrpc: '2.0', id, error: {{ code, message: String(message || 'Error') }} }}), 0);
      }}
    }};
    if (method === 'ui/initialize') {{
      replyOk({{
        protocolVersion: '2026-01-26',
        hostInfo: {{ name: 'Icebow', version: mcpMeta.hostVersion || '0.1.0' }},
        hostCapabilities: {{
          openLinks: {{}},
          serverTools: {{}},
          serverResources: {{}},
          message: {{ text: {{}} }},
          updateModelContext: {{ text: {{}} }},
          logging: {{}},
        }},
        hostContext: buildMcpHostContext(),
      }});
      return;
    }}
    if (method === 'ui/notifications/initialized') {{
      mcpInitialized = true;
      if (!mcpDelivered) {{
        mcpDelivered = true;
        setTimeout(() => {{
          sendToMcpGuest({{
            jsonrpc: '2.0',
            method: 'ui/notifications/tool-input',
            params: {{ arguments: (mcpMeta.toolInput && typeof mcpMeta.toolInput === 'object') ? mcpMeta.toolInput : {{}} }},
          }});
          if (mcpMeta.toolResult !== undefined && mcpMeta.toolResult !== null) {{
            sendToMcpGuest({{
              jsonrpc: '2.0',
              method: 'ui/notifications/tool-result',
              params: mcpMeta.toolResult,
            }});
          }}
        }}, 0);
      }}
      return;
    }}
    if (method === 'ui/notifications/size-changed') {{
      const h = Number(params.height);
      if (Number.isFinite(h) && h > 0) reportInlineHeight(h, true);
      return;
    }}
    if (method === 'ui/open-link') {{
      const url = typeof params.url === 'string' ? params.url.trim() : '';
      if (!/^https?:\/\//i.test(url)) {{
        replyErr(-32602, 'Invalid link URL');
        return;
      }}
      if (post) post(JSON.stringify({{ type: 'open_link', url }}));
      replyOk({{}});
      return;
    }}
    if (method === 'ui/message') {{
      const text = extractContentText(params.content);
      if (post && text.trim()) {{
        post(JSON.stringify({{ type: 'mcp_message', role: params.role || 'user', text }}));
      }}
      replyOk({{}});
      return;
    }}
    if (method === 'ui/update-model-context') {{
      const text = extractContentText(params.content);
      if (post) {{
        post(JSON.stringify({{ type: 'event', action: 'mcp_context', payload: {{ text, structuredContent: params.structuredContent || null }} }}));
      }}
      replyOk({{}});
      return;
    }}
    if (method === 'ui/request-display-mode') {{
      const requested = typeof params.mode === 'string' ? params.mode : 'inline';
      const next = requested === 'inline' ? 'inline' : 'fullscreen';
      mcpCurrentMode = next;
      if (post) post(JSON.stringify({{ type: 'display_mode', mode: next }}));
      replyOk({{ mode: next }});
      notifyMcpHostContext();
      return;
    }}
    if (method === 'tools/call' || method === 'resources/read') {{
      icebow.call(method, params)
        .then((res) => replyOk(res))
        .catch((err) => replyErr(-32000, err && err.message ? err.message : String(err)));
      return;
    }}
    if (method === 'ping') {{
      replyOk({{}});
      return;
    }}
    if (method === 'notifications/message') {{
      return;
    }}
    if (id !== undefined && id !== null) {{
      replyErr(-32601, 'Method not supported: ' + String(method || ''));
    }}
  }}
  const origPostMessage = typeof window.postMessage === 'function' ? window.postMessage.bind(window) : null;
  try {{
    window.postMessage = function(msg, targetOrigin, transfer) {{
      if (msg && typeof msg === 'object' && msg.jsonrpc === '2.0' && typeof msg.method === 'string') {{
        handleMcpGuestMessage(msg);
        return;
      }}
      if (origPostMessage) {{
        return transfer !== undefined ? origPostMessage(msg, targetOrigin, transfer) : origPostMessage(msg, targetOrigin);
      }}
    }};
  }} catch (_) {{}}"#
        )
    } else {
        "  function notifyMcpHostContext() {}".to_owned()
    };
    let scroll_js = WEBVIEW_SCROLL_HELPER_JS;
    let print_js = if intercept_print {
        r#"
  let nextPrintId = 0;
  const printTokens = new Set();
  window.__icebowTakePrintToken = function(expected) {
    if (typeof expected === 'string' && printTokens.delete(expected)) {
      return 'match';
    }
    return '';
  };
  window.print = function() {
    try { window.dispatchEvent(new Event('beforeprint')); } catch (_) {}
    if (!post) return;
    const token = 'p' + (++nextPrintId) + '_' + Math.random().toString(36).slice(2, 12);
    if (printTokens.size >= 8) {
      const oldest = printTokens.values().next().value;
      if (oldest !== undefined) printTokens.delete(oldest);
    }
    printTokens.add(token);
    post(JSON.stringify({
      type: 'print',
      token,
      title: (document && typeof document.title === 'string') ? document.title : '',
    }));
  };"#
    } else {
        ""
    };
    format!(
        r#"(function() {{
  const post = window.nsh && typeof window.nsh.postMessage === 'function'
    ? window.nsh.postMessage.bind(window.nsh)
    : null;
  try {{
    Object.defineProperty(window, 'nsh', {{ value: undefined, configurable: false, writable: false }});
  }} catch (_) {{
    try {{ delete window.nsh; window.nsh = undefined; }} catch (_) {{}}
  }}
  for (const rtc of ['RTCPeerConnection', 'webkitRTCPeerConnection', 'mozRTCPeerConnection']) {{
    try {{
      Object.defineProperty(window, rtc, {{ value: undefined, configurable: false, writable: false }});
    }} catch (_) {{
      try {{ window[rtc] = undefined; }} catch (_) {{}}
    }}
  }}
  (function blockRuntimePrefetchLinks() {{
    const blockedRel = /\b(dns-prefetch|preconnect|prefetch|preload|modulepreload|prerender|pingback)\b/i;
    function isBlockedLink(node) {{
      if (!node || node.nodeType !== 1 || String(node.tagName || '').toUpperCase() !== 'LINK') return false;
      const rel = typeof node.getAttribute === 'function' ? (node.getAttribute('rel') || '') : '';
      return blockedRel.test(rel);
    }}
    function scrubTree(node) {{
      if (!node || node.nodeType !== 1) return;
      if (isBlockedLink(node)) {{
        try {{ node.removeAttribute('href'); node.removeAttribute('rel'); }} catch (_) {{}}
        return;
      }}
      if (typeof node.querySelectorAll === 'function') {{
        const links = node.querySelectorAll('link');
        for (let i = 0; i < links.length; i += 1) {{
          if (isBlockedLink(links[i])) {{
            try {{ links[i].removeAttribute('href'); links[i].removeAttribute('rel'); links[i].remove(); }} catch (_) {{}}
          }}
        }}
      }}
    }}
    try {{
      const origSetAttr = Element.prototype.setAttribute;
      Element.prototype.setAttribute = function(name, value) {{
        if (String(this.tagName || '').toUpperCase() === 'LINK') {{
          const key = String(name || '').toLowerCase();
          if (key === 'rel' && blockedRel.test(String(value || ''))) return;
          if ((key === 'href' || key === 'imagesrcset') && isBlockedLink(this)) return;
        }}
        return origSetAttr.call(this, name, value);
      }};
    }} catch (_) {{}}
    try {{
      const linkProto = typeof HTMLLinkElement !== 'undefined' ? HTMLLinkElement.prototype : null;
      if (linkProto) {{
        const relDesc = Object.getOwnPropertyDescriptor(linkProto, 'rel');
        if (relDesc && relDesc.configurable && typeof relDesc.set === 'function') {{
          Object.defineProperty(linkProto, 'rel', {{
            configurable: false,
            enumerable: true,
            get() {{ return relDesc.get ? relDesc.get.call(this) : ''; }},
            set(v) {{
              if (blockedRel.test(String(v || ''))) return;
              relDesc.set.call(this, v);
            }},
          }});
        }}
      }}
    }} catch (_) {{}}
    for (const fnName of ['appendChild', 'insertBefore', 'replaceChild']) {{
      try {{
        const orig = Node.prototype[fnName];
        if (typeof orig === 'function') {{
          Node.prototype[fnName] = function(child) {{
            if (isBlockedLink(child)) return child;
            scrubTree(child);
            return orig.apply(this, arguments);
          }};
        }}
      }} catch (_) {{}}
    }}
  }})();
  const stateListeners = new Set();
  const themeListeners = new Set();
  let nextCallId = 0;
  const pendingCalls = new Map();
  let nextClipboardId = 0;
  const pendingClipboard = new Map();
  const MAX_CLIPBOARD_CHARS = 1048576;
  function writeClipboardText(text) {{
    return new Promise((resolve, reject) => {{
      if (!post) {{
        reject(new Error('Clipboard unavailable'));
        return;
      }}
      const str = text === undefined || text === null ? '' : String(text);
      if (str.length > MAX_CLIPBOARD_CHARS) {{
        reject(new Error('Clipboard text exceeds 1 MB limit'));
        return;
      }}
      const callId = 'cb' + (++nextClipboardId);
      const timer = setTimeout(() => {{
        if (pendingClipboard.delete(callId)) {{
          reject(new Error('Clipboard write timed out'));
        }}
      }}, 5000);
      pendingClipboard.set(callId, {{ resolve, reject, timer }});
      post(JSON.stringify({{ type: 'clipboard_write', callId, text: str }}));
    }});
  }}
  window.__icebowResolveClipboard = function(callId, ok, errMsg) {{
    const entry = pendingClipboard.get(callId);
    if (!entry) return;
    pendingClipboard.delete(callId);
    clearTimeout(entry.timer);
    if (ok) entry.resolve();
    else entry.reject(new Error(typeof errMsg === 'string' && errMsg ? errMsg : 'Clipboard write failed'));
  }};
  (function installClipboardBridge() {{
    if (typeof navigator === 'undefined') return;
    const orig = navigator.clipboard || null;
    const bridged = {{
      writeText(text) {{
        return writeClipboardText(text);
      }},
    }};
    if (orig) {{
      for (const fnName of ['read', 'readText', 'write']) {{
        if (typeof orig[fnName] === 'function') {{
          bridged[fnName] = orig[fnName].bind(orig);
        }}
      }}
    }}
    try {{
      Object.defineProperty(navigator, 'clipboard', {{
        value: bridged,
        configurable: true,
        enumerable: true,
      }});
    }} catch (_) {{
      try {{
        if (navigator.clipboard) navigator.clipboard.writeText = writeClipboardText;
      }} catch (_) {{}}
    }}
    if (navigator.permissions && typeof navigator.permissions.query === 'function') {{
      const origQuery = navigator.permissions.query.bind(navigator.permissions);
      try {{
        navigator.permissions.query = function(desc) {{
          if (desc && desc.name === 'clipboard-write') {{
            return Promise.resolve({{ state: 'granted', onchange: null }});
          }}
          return origQuery(desc);
        }};
      }} catch (_) {{}}
    }}
  }})();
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
    root.style.setProperty('--icebow-success', t.success || '');
    root.style.setProperty('--icebow-danger', t.danger || '');
    root.style.setProperty('--color-background-primary', t.bg || '');
    root.style.setProperty('--color-background-secondary', t.card || '');
    root.style.setProperty('--color-background-tertiary', t.muted || '');
    root.style.setProperty('--color-text-primary', t.fg || '');
    root.style.setProperty('--color-text-secondary', t.mutedFg || '');
    root.style.setProperty('--color-border-primary', t.border || '');
    root.style.setProperty('--color-accent-primary', t.accent || '');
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
      if (post) {{
        post(JSON.stringify({{ type: 'event', action: String(action || ''), payload: payload === undefined ? null : payload }}));
      }}
    }},
    setState(patch) {{
      icebow.state = merge(icebow.state, patch);
      if (post) {{
        post(JSON.stringify({{ type: 'state', patch: patch === undefined ? null : patch }}));
      }}
    }},
    call(method, params) {{
      return new Promise((resolve, reject) => {{
        if (!post) {{
          reject(new Error('Icebow bridge is unavailable'));
          return;
        }}
        const callId = 'c' + (++nextCallId);
        const timer = setTimeout(() => {{
          if (pendingCalls.delete(callId)) {{
            reject(new Error('Plugin call timed out: ' + String(method || '')));
          }}
        }}, 30000);
        pendingCalls.set(callId, {{ resolve, reject, timer }});
        post(JSON.stringify({{
          type: 'call',
          callId,
          method: String(method || ''),
          params: params === undefined ? null : params,
        }}));
      }});
    }},
    copyText(text) {{
      return writeClipboardText(text);
    }},
    openLink(url) {{
      const trimmed = typeof url === 'string' ? url.trim() : '';
      if (!/^https?:\/\//i.test(trimmed)) return false;
      if (post) {{
        post(JSON.stringify({{ type: 'open_link', url: trimmed }}));
        return true;
      }}
      return false;
    }},
    setProjectConfig(project, values) {{
      return new Promise((resolve, reject) => {{
        if (!post) {{
          reject(new Error('Icebow bridge is unavailable'));
          return;
        }}
        const callId = 'c' + (++nextCallId);
        const timer = setTimeout(() => {{
          if (pendingCalls.delete(callId)) {{
            reject(new Error('Project config update timed out'));
          }}
        }}, 15000);
        pendingCalls.set(callId, {{ resolve, reject, timer }});
        post(JSON.stringify({{
          type: 'set_project_config',
          callId,
          project: String(project || ''),
          values: values && typeof values === 'object' && !Array.isArray(values) ? values : {{}},
        }}));
      }});
    }},
  }};
  window.icebow = icebow;
  window.__icebowResolveCall = function(callId, ok, payload) {{
    const entry = pendingCalls.get(callId);
    if (!entry) return;
    pendingCalls.delete(callId);
    clearTimeout(entry.timer);
    if (ok) entry.resolve(payload);
    else entry.reject(new Error(typeof payload === 'string' ? payload : JSON.stringify(payload)));
  }};
  window.__icebowInit = function(nextState, nextTheme) {{
    if (nextState !== undefined) icebow.state = nextState;
    if (nextTheme && typeof nextTheme === 'object') {{
      icebow.theme = nextTheme;
      applyThemeVars(nextTheme);
    }}
  }};
  window.__icebowApplyState = function(next) {{
    icebow.state = next;
    stateListeners.forEach((fn) => {{ try {{ fn(next); }} catch (e) {{ console.error(e); }} }});
    if (window.__icebowRefit) window.__icebowRefit();
  }};
  window.__icebowApplyTheme = function(next) {{
    icebow.theme = next;
    applyThemeVars(next);
    themeListeners.forEach((fn) => {{ try {{ fn(next); }} catch (e) {{ console.error(e); }} }});
    notifyMcpHostContext();
    if (window.__icebowRefit) window.__icebowRefit();
  }};
  let lastTriggerEl = null;
  let lastTriggerAt = 0;
  let activeSentEl = null;
  let activeSentTimer = 0;
  const TRIGGER_SELECTOR = 'button, [role="button"], a, input[type="button"], input[type="submit"], [onclick], [data-action]';
  function captureTrigger(ev) {{
    const raw = ev && ev.target;
    if (!raw || typeof raw.closest !== 'function') return;
    const hit = raw.closest(TRIGGER_SELECTOR) || (raw.nodeType === 1 ? raw : null);
    if (!hit || hit === document.body || hit === document.documentElement) return;
    lastTriggerEl = hit;
    lastTriggerAt = Date.now();
  }}
  document.addEventListener('pointerdown', captureTrigger, true);
  document.addEventListener('click', captureTrigger, true);
  document.addEventListener('keydown', (ev) => {{
    if (ev && (ev.key === 'Enter' || ev.key === ' ')) captureTrigger(ev);
  }}, true);
  function ensureSendFeedbackStyle() {{
    if (!document.head || document.getElementById('__icebow-send-feedback-style')) return;
    const style = document.createElement('style');
    style.id = '__icebow-send-feedback-style';
    style.textContent = `
      @keyframes __icebowSendPulseOk {{
        0% {{ transform: scale(0.97); box-shadow: 0 0 0 0 var(--icebow-success, var(--icebow-accent)); }}
        35% {{ transform: scale(1); box-shadow: 0 0 0 3px var(--icebow-success, var(--icebow-accent)); }}
        100% {{ transform: scale(1); box-shadow: 0 0 0 0 transparent; }}
      }}
      @keyframes __icebowSendPulseErr {{
        0% {{ transform: scale(0.97); box-shadow: 0 0 0 0 var(--icebow-danger, #b4281e); }}
        35% {{ transform: scale(1); box-shadow: 0 0 0 3px var(--icebow-danger, #b4281e); }}
        100% {{ transform: scale(1); box-shadow: 0 0 0 0 transparent; }}
      }}
      [data-icebow-sent="ok"] {{
        outline: 2px solid var(--icebow-success, var(--icebow-accent)) !important;
        outline-offset: 2px !important;
        animation: __icebowSendPulseOk 520ms cubic-bezier(0.2, 0.8, 0.2, 1);
      }}
      [data-icebow-sent="err"] {{
        outline: 2px solid var(--icebow-danger, #b4281e) !important;
        outline-offset: 2px !important;
        animation: __icebowSendPulseErr 520ms cubic-bezier(0.2, 0.8, 0.2, 1);
      }}
      @media (prefers-reduced-motion: reduce) {{
        [data-icebow-sent="ok"], [data-icebow-sent="err"] {{ animation: none !important; }}
      }}
    `;
    document.head.appendChild(style);
  }}
  window.__icebowNotifySent = function(ok) {{
    if (!document.body) return;
    ensureSendFeedbackStyle();
    const freshEl = lastTriggerEl && lastTriggerEl.isConnected && (Date.now() - lastTriggerAt) < 1500
      ? lastTriggerEl
      : null;
    if (activeSentEl && activeSentEl !== freshEl) {{
      activeSentEl.removeAttribute('data-icebow-sent');
    }}
    if (activeSentTimer) {{
      clearTimeout(activeSentTimer);
      activeSentTimer = 0;
    }}
    if (freshEl) {{
      freshEl.removeAttribute('data-icebow-sent');
      void freshEl.offsetWidth;
      freshEl.setAttribute('data-icebow-sent', ok ? 'ok' : 'err');
      activeSentEl = freshEl;
      activeSentTimer = setTimeout(() => {{
        if (activeSentEl) {{
          activeSentEl.removeAttribute('data-icebow-sent');
          activeSentEl = null;
        }}
        activeSentTimer = 0;
      }}, 1400);
    }}
  }};{scroll_js}{print_js}{resize_js}{mcp_js}
  applyThemeVars(icebow.theme);
  document.addEventListener('DOMContentLoaded', () => applyThemeVars(icebow.theme), {{ once: true }});
}})();{fit_js}"#
    )
}
