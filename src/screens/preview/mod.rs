//! Live loopback dev preview & agent DOM inspection surface hosted in the Right Stage.
//!
//! Renders `http://localhost:<port>` dev servers inside `nsh`'s native OS `WebView` (`WKWebView`,
//! `WebView2`, `WebKitGTK`, Android `WebView`) with zero bundled Chromium. Supports transparent
//! `icebow-link` tunneling for paired remote hosts, interactive "Pick Element → Chat" quoting,
//! console/network error capture, and host-initiated agent DOM inspection/actions.

use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use std::{cell::RefCell, collections::HashMap, path::PathBuf, time::Duration};

use icebow_proto::{PreviewActKind, PreviewCommand, PreviewFocus, Quote, parse_loopback_http_url};
use nsh_base::{input, theme};
use nsh_core::{element::EvaluateOptions, prelude::*};
use serde_json::{Value, json};

use crate::{
    desk::Desk,
    host::Host,
    keybindings::NavZone,
    stage::{Presentation, Surface, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    ui::{INSTANT, Icon, NavFocusable, Size, Type, Variant, button, icon_of, label, small_icon_button, touch_target},
};

mod localhost;
mod scroll;

pub(in crate::screens) use localhost::{handle_localhost_link, open_host_localhost_url};
pub(in crate::screens) use scroll::WEBVIEW_SCROLL_HELPER_JS;
#[cfg(test)]
pub(in crate::screens) use scroll::scroll_webview_js;

const EVAL_TIMEOUT: Duration = Duration::from_secs(6);

/// Pre-content inspector shim injected into loopback dev preview documents.
///
/// Captures console/runtime/network errors in a bounded ring buffer, provides compact semantic DOM
/// snapshots (`@e1`, `@e2`, …) and targeted element inspection (with computed styles and best-effort
/// React/Vue component names), runs React/Vue-compatible DOM actions, and powers the interactive
/// element picker overlay.
pub(crate) const INSPECTOR_SHIM: &str = r#"(function() {
  if (window.__icebowPreview) return;

  const MAX_LOGS = 100;
  const MAX_SNAPSHOT_CHARS = 48000;
  const logs = [];
  let logSeq = 0;
  let errorCount = 0;
  let lastPostedErrors = -1;
  let lastPicked = null;
  let refMap = new Map();
  let picking = false;
  let overlay = null;
  let overlayLabel = null;

  function post(obj) {
    try {
      if (window.nsh && typeof window.nsh.postMessage === 'function') {
        window.nsh.postMessage(JSON.stringify(obj));
      }
    } catch (_) {}
  }

  function notifyErrors() {
    if (errorCount !== lastPostedErrors) {
      lastPostedErrors = errorCount;
      post({ type: 'errors', count: errorCount });
    }
  }

  function safeStr(val, maxLen) {
    maxLen = maxLen || 600;
    let out = '';
    if (typeof val === 'string') {
      out = val;
    } else if (val instanceof Error) {
      out = val.stack || (val.name + ': ' + val.message);
    } else {
      try {
        out = JSON.stringify(val);
      } catch (_) {
        out = String(val);
      }
    }
    if (typeof out !== 'string') out = String(out);
    return out.length > maxLen ? out.slice(0, maxLen) + '…' : out;
  }

  function pushLog(level, text, extra) {
    const entry = Object.assign({ seq: ++logSeq, level, text: safeStr(text, 800), at: Date.now() }, extra || {});
    logs.push(entry);
    if (logs.length > MAX_LOGS) logs.shift();
    if (level === 'error' || level === 'network') {
      errorCount += 1;
      notifyErrors();
    }
  }

  ['log', 'info', 'warn', 'error'].forEach((level) => {
    const orig = console[level];
    if (typeof orig !== 'function') return;
    console[level] = function() {
      try {
        const msg = Array.from(arguments).map((a) => safeStr(a, 300)).join(' ');
        pushLog(level === 'info' ? 'log' : level, msg);
      } catch (_) {}
      return orig.apply(this, arguments);
    };
  });

  window.addEventListener('error', (ev) => {
    const loc = ev.filename ? (' (' + ev.filename + ':' + ev.lineno + ':' + ev.colno + ')') : '';
    pushLog('error', (ev.message || 'Uncaught error') + loc, ev.error && ev.error.stack ? { stack: safeStr(ev.error.stack, 600) } : null);
  });

  window.addEventListener('unhandledrejection', (ev) => {
    pushLog('error', 'Unhandled rejection: ' + safeStr(ev.reason, 600));
  });

  if (typeof window.fetch === 'function') {
    const origFetch = window.fetch.bind(window);
    window.fetch = function(input, init) {
      const url = typeof input === 'string' ? input : (input && input.url) || String(input);
      const method = (init && init.method) || (input && input.method) || 'GET';
      return origFetch(input, init).then(
        (res) => {
          if (!res.ok) {
            pushLog('network', method.toUpperCase() + ' ' + url + ' -> ' + res.status + ' ' + (res.statusText || ''), { url, status: res.status, method: method.toUpperCase() });
          }
          return res;
        },
        (err) => {
          pushLog('network', method.toUpperCase() + ' ' + url + ' failed: ' + safeStr(err, 300), { url, method: method.toUpperCase() });
          throw err;
        }
      );
    };
  }

  if (typeof XMLHttpRequest !== 'undefined' && XMLHttpRequest.prototype) {
    const origOpen = XMLHttpRequest.prototype.open;
    const origSend = XMLHttpRequest.prototype.send;
    XMLHttpRequest.prototype.open = function(method, url) {
      this.__icebowReq = { method: String(method || 'GET').toUpperCase(), url: String(url || '') };
      return origOpen.apply(this, arguments);
    };
    XMLHttpRequest.prototype.send = function() {
      const meta = this.__icebowReq;
      if (meta) {
        this.addEventListener('loadend', () => {
          if (this.status === 0 || this.status >= 400) {
            pushLog('network', meta.method + ' ' + meta.url + ' -> ' + this.status, { url: meta.url, status: this.status, method: meta.method });
          }
        });
      }
      return origSend.apply(this, arguments);
    };
  }

  function isIgnored(el) {
    if (!el || el.nodeType !== 1) return true;
    if (el.hasAttribute && el.hasAttribute('data-icebow-picker')) return true;
    const tag = el.tagName ? el.tagName.toLowerCase() : '';
    return tag === 'script' || tag === 'style' || tag === 'noscript' || tag === 'template' || tag === 'meta' || tag === 'link';
  }

  function isVisible(el) {
    try {
      const cs = window.getComputedStyle(el);
      if (!cs || cs.display === 'none' || cs.visibility === 'hidden' || cs.opacity === '0') return false;
      const r = el.getBoundingClientRect();
      return r.width > 0 || r.height > 0;
    } catch (_) {
      return true;
    }
  }

  function roundRect(el) {
    const r = el.getBoundingClientRect();
    return {
      x: Math.round(r.left),
      y: Math.round(r.top),
      w: Math.round(r.width),
      h: Math.round(r.height),
    };
  }

  function cssEscapeIdent(str) {
    if (window.CSS && typeof window.CSS.escape === 'function') return window.CSS.escape(str);
    return String(str).replace(/([^\w-])/g, '\\$1');
  }

  function buildSelector(el) {
    if (!el || el.nodeType !== 1) return '';
    if (el.id) return '#' + cssEscapeIdent(el.id);
    const testId = el.getAttribute && el.getAttribute('data-testid');
    if (testId) return '[data-testid="' + testId.replace(/"/g, '\\"') + '"]';
    const parts = [];
    let cur = el;
    let depth = 0;
    while (cur && cur.nodeType === 1 && cur !== document.body && depth < 5) {
      let part = cur.tagName.toLowerCase();
      if (cur.id) {
        parts.unshift('#' + cssEscapeIdent(cur.id));
        break;
      }
      const cls = typeof cur.className === 'string'
        ? cur.className.trim().split(/\s+/).filter((c) => c && c.length < 36 && !c.includes(':')).slice(0, 2)
        : [];
      if (cls.length) part += '.' + cls.map(cssEscapeIdent).join('.');
      const parent = cur.parentElement;
      if (parent) {
        const same = Array.from(parent.children).filter((c) => c.tagName === cur.tagName);
        if (same.length > 1) {
          part += ':nth-of-type(' + (same.indexOf(cur) + 1) + ')';
        }
      }
      parts.unshift(part);
      cur = parent;
      depth += 1;
    }
    return parts.join(' > ');
  }

  function detectComponent(el) {
    try {
      const keys = Object.keys(el);
      for (const k of keys) {
        if (k.startsWith('__reactFiber$') || k.startsWith('__reactInternalInstance$')) {
          let fiber = el[k];
          let hops = 0;
          while (fiber && hops < 12) {
            const t = fiber.type;
            if (typeof t === 'function' || (t && typeof t === 'object')) {
              const name = t.displayName || t.name || (t.render && (t.render.displayName || t.render.name));
              if (name && !/^[a-z]/.test(name)) return name;
            }
            fiber = fiber.return;
            hops += 1;
          }
        }
        if (k === '__vueParentComponent' && el[k] && el[k].type) {
          const name = el[k].type.name || el[k].type.__name;
          if (name) return name;
        }
      }
    } catch (_) {}
    return null;
  }

  function directText(el) {
    let out = '';
    for (const node of el.childNodes) {
      if (node.nodeType === 3) {
        const t = node.nodeValue ? node.nodeValue.trim() : '';
        if (t) out += (out ? ' ' : '') + t;
      }
    }
    return out.length > 140 ? out.slice(0, 140) + '…' : out;
  }

  function isInteractive(el) {
    const tag = el.tagName.toLowerCase();
    if (['a', 'button', 'input', 'textarea', 'select', 'summary', 'details'].includes(tag)) return true;
    const role = (el.getAttribute('role') || '').toLowerCase();
    if (['button', 'link', 'tab', 'menuitem', 'checkbox', 'radio', 'switch', 'textbox', 'combobox', 'option'].includes(role)) return true;
    if (el.isContentEditable || el.hasAttribute('onclick')) return true;
    const ti = el.getAttribute('tabindex');
    return ti !== null && ti !== '-1';
  }

  function isSemantic(el) {
    const tag = el.tagName.toLowerCase();
    if (['h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'nav', 'main', 'header', 'footer', 'aside', 'form', 'dialog', 'table', 'img', 'label'].includes(tag)) return true;
    return !!(el.id || el.getAttribute('data-testid') || el.getAttribute('aria-label') || el.getAttribute('role'));
  }

  function collectAttrs(el) {
    const keep = ['id', 'role', 'type', 'name', 'href', 'placeholder', 'aria-label', 'aria-expanded', 'aria-selected', 'aria-checked', 'data-testid', 'disabled'];
    const out = {};
    for (const k of keep) {
      if (el.hasAttribute(k)) {
        const v = el.getAttribute(k);
        out[k] = v && v.length > 120 ? v.slice(0, 120) + '…' : (v || '');
      }
    }
    const tag = el.tagName.toLowerCase();
    if ((tag === 'input' || tag === 'textarea' || tag === 'select') && el.type !== 'password') {
      if (el.type === 'checkbox' || el.type === 'radio') out.checked = !!el.checked;
      else if (el.value !== undefined && el.value !== '') out.value = safeStr(el.value, 120);
    }
    return out;
  }

  function resolveTarget(target) {
    if (!target || typeof target !== 'string') return null;
    const trimmed = target.trim();
    if (trimmed.startsWith('@e')) {
      const el = refMap.get(trimmed);
      if (el && document.contains(el)) return el;
      return null;
    }
    try {
      return document.querySelector(trimmed);
    } catch (_) {
      return null;
    }
  }

  function describeElement(el, includeStyles) {
    const tag = el.tagName.toLowerCase();
    const attrs = {};
    for (const attr of Array.from(el.attributes || [])) {
      if (attr.name === 'style' && attr.value.length > 300) attrs[attr.name] = attr.value.slice(0, 300) + '…';
      else attrs[attr.name] = attr.value.length > 200 ? attr.value.slice(0, 200) + '…' : attr.value;
    }
    const ancestors = [];
    let p = el.parentElement;
    let hops = 0;
    while (p && p !== document.documentElement && hops < 6) {
      let label = p.tagName.toLowerCase();
      if (p.id) label += '#' + p.id;
      else if (p.getAttribute('data-testid')) label += '[data-testid="' + p.getAttribute('data-testid') + '"]';
      ancestors.push(label);
      p = p.parentElement;
      hops += 1;
    }
    let outer = el.outerHTML || '';
    if (outer.length > 4000) outer = outer.slice(0, 4000) + '…';
    const info = {
      tag,
      selector: buildSelector(el),
      role: el.getAttribute('role') || null,
      text: safeStr((el.innerText || el.textContent || '').trim(), 400),
      attrs,
      rect: roundRect(el),
      component: detectComponent(el),
      ancestors,
      outerHTML: outer,
    };
    if (includeStyles) {
      try {
        const cs = window.getComputedStyle(el);
        const props = ['display', 'position', 'flexDirection', 'justifyContent', 'alignItems', 'gap', 'width', 'height', 'padding', 'margin', 'color', 'backgroundColor', 'fontFamily', 'fontSize', 'fontWeight', 'borderRadius', 'border', 'overflow', 'zIndex', 'opacity'];
        const styles = {};
        for (const prop of props) {
          const val = cs[prop];
          if (val && val !== 'none' && val !== 'normal' && val !== 'auto' && val !== '0px') {
            styles[prop] = val;
          }
        }
        info.styles = styles;
      } catch (_) {}
    }
    return info;
  }

  function snapshot(maxDepth) {
    refMap = new Map();
    let nextRef = 0;
    let budget = MAX_SNAPSHOT_CHARS;
    let truncated = false;

    function walk(el, depth) {
      if (truncated || isIgnored(el) || !isVisible(el)) return null;
      const interactive = isInteractive(el);
      const semantic = isSemantic(el);
      const text = directText(el);
      const children = [];
      if (depth < maxDepth && el.tagName.toLowerCase() !== 'svg') {
        for (const child of Array.from(el.children || [])) {
          const walked = walk(child, depth + 1);
          if (walked) {
            if (Array.isArray(walked)) children.push(...walked);
            else children.push(walked);
          }
          if (truncated) break;
        }
      }
      if (!interactive && !semantic && !text) {
        if (children.length === 0) return null;
        if (children.length === 1) return children[0];
        return children;
      }
      const node = { tag: el.tagName.toLowerCase() };
      if (interactive || semantic) {
        const ref = '@e' + (++nextRef);
        refMap.set(ref, el);
        node.ref = ref;
      }
      if (text) node.text = text;
      else if (interactive) {
        const inner = safeStr((el.innerText || '').trim(), 120);
        if (inner) node.text = inner;
      }
      const attrs = collectAttrs(el);
      if (Object.keys(attrs).length) node.attrs = attrs;
      if (interactive) node.rect = roundRect(el);
      if (children.length) node.children = children;
      budget -= JSON.stringify(node).length;
      if (budget <= 0) truncated = true;
      return node;
    }

    const root = document.body ? walk(document.body, 0) : null;
    return {
      url: location.href,
      title: document.title || '',
      viewport: {
        width: window.innerWidth,
        height: window.innerHeight,
        scrollX: Math.round(window.scrollX),
        scrollY: Math.round(window.scrollY),
      },
      errorCount,
      lastPicked,
      truncated,
      tree: root,
    };
  }

  function ensureOverlay() {
    if (overlay && document.documentElement.contains(overlay)) return;
    overlay = document.createElement('div');
    overlay.setAttribute('data-icebow-picker', '1');
    Object.assign(overlay.style, {
      position: 'fixed',
      pointerEvents: 'none',
      zIndex: '2147483647',
      border: '2px solid #2563eb',
      background: 'rgba(37, 99, 235, 0.12)',
      borderRadius: '3px',
      display: 'none',
      boxSizing: 'border-box',
    });
    overlayLabel = document.createElement('div');
    overlayLabel.setAttribute('data-icebow-picker', '1');
    Object.assign(overlayLabel.style, {
      position: 'fixed',
      pointerEvents: 'none',
      zIndex: '2147483647',
      background: '#111827',
      color: '#f9fafb',
      font: '11px/1.3 -apple-system, BlinkMacSystemFont, monospace',
      padding: '2px 6px',
      borderRadius: '4px',
      display: 'none',
      whiteSpace: 'nowrap',
      maxWidth: '320px',
      overflow: 'hidden',
      textOverflow: 'ellipsis',
    });
    document.documentElement.appendChild(overlay);
    document.documentElement.appendChild(overlayLabel);
  }

  function hideOverlay() {
    if (overlay) overlay.style.display = 'none';
    if (overlayLabel) overlayLabel.style.display = 'none';
  }

  function onPickMove(ev) {
    if (!picking) return;
    const el = document.elementFromPoint(ev.clientX, ev.clientY);
    if (!el || isIgnored(el)) {
      hideOverlay();
      return;
    }
    ensureOverlay();
    const r = el.getBoundingClientRect();
    overlay.style.display = 'block';
    overlay.style.left = r.left + 'px';
    overlay.style.top = r.top + 'px';
    overlay.style.width = r.width + 'px';
    overlay.style.height = r.height + 'px';
    const comp = detectComponent(el);
    const label = (comp ? comp + ' · ' : '') + buildSelector(el) + ' (' + Math.round(r.width) + '×' + Math.round(r.height) + ')';
    overlayLabel.textContent = label;
    overlayLabel.style.display = 'block';
    overlayLabel.style.left = Math.max(4, Math.min(window.innerWidth - 260, r.left)) + 'px';
    overlayLabel.style.top = (r.top > 26 ? r.top - 24 : Math.min(window.innerHeight - 24, r.bottom + 4)) + 'px';
  }

  function onPickClick(ev) {
    if (!picking) return;
    ev.preventDefault();
    ev.stopPropagation();
    const el = document.elementFromPoint(ev.clientX, ev.clientY);
    if (el && !isIgnored(el)) {
      const info = describeElement(el, true);
      lastPicked = info;
      post({ type: 'picked', element: info });
    }
    setPicking(false);
  }

  function onPickKey(ev) {
    if (!picking) return;
    if (ev.key === 'Escape') {
      ev.preventDefault();
      ev.stopPropagation();
      setPicking(false);
    }
  }

  function setPicking(next) {
    const active = !!next;
    if (picking === active) return;
    picking = active;
    if (active) {
      document.addEventListener('mousemove', onPickMove, true);
      document.addEventListener('click', onPickClick, true);
      document.addEventListener('keydown', onPickKey, true);
      document.documentElement.style.cursor = 'crosshair';
    } else {
      document.removeEventListener('mousemove', onPickMove, true);
      document.removeEventListener('click', onPickClick, true);
      document.removeEventListener('keydown', onPickKey, true);
      document.documentElement.style.cursor = '';
      hideOverlay();
    }
    post({ type: 'picking', active });
  }

  function setNativeValue(el, value) {
    const proto = el.tagName === 'TEXTAREA'
      ? window.HTMLTextAreaElement && window.HTMLTextAreaElement.prototype
      : el.tagName === 'SELECT'
        ? window.HTMLSelectElement && window.HTMLSelectElement.prototype
        : window.HTMLInputElement && window.HTMLInputElement.prototype;
    const desc = proto && Object.getOwnPropertyDescriptor(proto, 'value');
    if (desc && typeof desc.set === 'function') desc.set.call(el, value);
    else el.value = value;
  }

  window.__icebowPreview = {
    summary() {
      return {
        url: location.href,
        title: document.title || '',
        viewport: { width: window.innerWidth, height: window.innerHeight },
        errorCount,
        lastPicked,
      };
    },
    inspect(opts) {
      opts = opts || {};
      if (opts.selector) {
        const el = resolveTarget(opts.selector);
        if (!el) return { error: 'Element not found: ' + opts.selector };
        return {
          url: location.href,
          title: document.title || '',
          viewport: { width: window.innerWidth, height: window.innerHeight },
          errorCount,
          lastPicked,
          element: describeElement(el, opts.includeStyles !== false),
        };
      }
      return snapshot(Math.min(12, Math.max(1, Number(opts.maxDepth) || 6)));
    },
    console(opts) {
      opts = opts || {};
      const level = opts.level || 'all';
      const filtered = level === 'all' ? logs.slice() : logs.filter((e) => e.level === level);
      const out = { url: location.href, total: filtered.length, errorCount, entries: filtered };
      if (opts.clear) {
        logs.length = 0;
        errorCount = 0;
        notifyErrors();
      }
      return out;
    },
    async act(opts) {
      opts = opts || {};
      const beforeSeq = logSeq;
      const kind = opts.kind;
      let result = null;
      if (kind === 'eval') {
        const src = String(opts.script || '');
        let val;
        try {
          const fn = new Function('return (async () => (' + src + '))()');
          val = await fn();
        } catch (_) {
          const fn = new Function('return (async () => {\n' + src + '\n})()');
          val = await fn();
        }
        try {
          result = val === undefined ? null : JSON.parse(JSON.stringify(val));
        } catch (_) {
          result = safeStr(val, 2000);
        }
      } else if (kind === 'scroll') {
        const el = opts.target ? resolveTarget(opts.target) : null;
        if (opts.target && !el) return { error: 'Element not found: ' + opts.target };
        const dir = String(opts.value || 'down').toLowerCase();
        const scroller = el || window;
        const delta = dir === 'up' ? -400 : dir === 'down' ? 400 : Number(dir);
        if (dir === 'top') {
          if (el) el.scrollTop = 0;
          else window.scrollTo(0, 0);
        } else if (dir === 'bottom') {
          if (el) el.scrollTop = el.scrollHeight;
          else window.scrollTo(0, document.documentElement.scrollHeight);
        } else if (!Number.isNaN(delta)) {
          if (el) el.scrollBy(0, delta);
          else window.scrollBy(0, delta);
        } else if (el) {
          el.scrollIntoView({ block: 'center' });
        }
        result = { scrollX: Math.round(window.scrollX), scrollY: Math.round(window.scrollY) };
      } else if (kind === 'press') {
        const el = opts.target ? resolveTarget(opts.target) : (document.activeElement || document.body);
        if (opts.target && !el) return { error: 'Element not found: ' + opts.target };
        const key = String(opts.value || 'Enter');
        if (el && el.focus) el.focus();
        el.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
        el.dispatchEvent(new KeyboardEvent('keyup', { key, bubbles: true, cancelable: true }));
        if (key === 'Enter' && el && el.form) {
          if (typeof el.form.requestSubmit === 'function') el.form.requestSubmit();
          else el.form.submit();
        }
        result = { pressed: key };
      } else {
        const el = resolveTarget(opts.target);
        if (!el) return { error: 'Element not found: ' + String(opts.target || '') };
        el.scrollIntoView({ block: 'center', inline: 'nearest' });
        if (kind === 'click') {
          if (el.focus) el.focus();
          ['pointerdown', 'mousedown', 'pointerup', 'mouseup'].forEach((t) =>
            el.dispatchEvent(new MouseEvent(t, { bubbles: true, cancelable: true, view: window }))
          );
          el.click();
          result = { clicked: buildSelector(el) };
        } else if (kind === 'fill') {
          if (el.focus) el.focus();
          const val = String(opts.value || '');
          if (el.isContentEditable) {
            el.textContent = val;
          } else {
            setNativeValue(el, val);
          }
          el.dispatchEvent(new Event('input', { bubbles: true }));
          el.dispatchEvent(new Event('change', { bubbles: true }));
          result = { filled: buildSelector(el) };
        } else if (kind === 'select') {
          if (el.focus) el.focus();
          setNativeValue(el, String(opts.value || ''));
          el.dispatchEvent(new Event('input', { bubbles: true }));
          el.dispatchEvent(new Event('change', { bubbles: true }));
          result = { selected: buildSelector(el), value: el.value };
        } else {
          return { error: 'Unsupported preview action: ' + String(kind) };
        }
      }
      const newErrors = logs.filter((e) => e.seq > beforeSeq && (e.level === 'error' || e.level === 'network'));
      return {
        ok: true,
        action: kind,
        url: location.href,
        title: document.title || '',
        result,
        newErrors,
      };
    },
    setPicking,
  };
})();"#;

fn js_json(value: &Value) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "{}".to_owned())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn is_loopback_preview_url(url: &str) -> bool {
    parse_loopback_http_url(url).is_some()
}

fn is_viewing_session(desk: Desk, host: Host, session: &icebow_proto::SessionId) -> bool {
    (desk.current() == host && host.open_session().is_some_and(|s| s.id == *session))
        || desk.stage().is_beside(&host, session)
}

fn can_handle_preview_command(desk: Desk, host: Host, session: &icebow_proto::SessionId) -> bool {
    is_viewing_session(desk, host, session)
        || (desk.current() == host && !host.elsewhere() && host.open_session().is_none())
}

/// Formats a loopback URL concisely for the Stage address bar (`localhost:5173/dashboard`).
pub(crate) fn display_url_for_bar(logical_url: &str) -> String {
    logical_url
        .strip_prefix("http://")
        .or_else(|| logical_url.strip_prefix("HTTP://"))
        .unwrap_or(logical_url)
        .to_owned()
}

/// Parses user input in the Preview address bar into a canonical `http://localhost:<port><path>`.
///
/// Accepts:
/// - Full loopback URL (`http://localhost:5173/app`, `http://127.0.0.1:3000`)
/// - Scheme-less loopback (`localhost:5173/app`, `127.0.0.1:3000`)
/// - Port-only (`:5173`, `5173`)
/// - Relative path (`/settings?tab=2`, `?q=1`, `#top`), resolved against `current_logical_url`
pub(crate) fn resolve_bar_input(raw: &str, current_logical_url: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((port, rest)) = parse_loopback_http_url(trimmed) {
        return Some(format!("http://localhost:{port}{rest}"));
    }
    if let Some((port, rest)) = parse_loopback_http_url(&format!("http://{trimmed}")) {
        return Some(format!("http://localhost:{port}{rest}"));
    }
    let port_candidate = trimmed.strip_prefix(':').unwrap_or(trimmed);
    if let Ok(port) = port_candidate.parse::<u16>()
        && port >= 1024
    {
        return Some(format!("http://localhost:{port}"));
    }
    if trimmed.starts_with(['/', '?', '#'])
        && let Some((cur_port, _)) = parse_loopback_http_url(current_logical_url)
    {
        return Some(format!("http://localhost:{cur_port}{trimmed}"));
    }
    None
}

/// Maps a WebView navigation URL back to its logical `http://localhost:<remote_port><rest>` URL
/// when viewing a tunneled remote dev server.
pub(crate) fn logical_from_nav(nav_url: &str, remote_port: Option<u16>, local_port: Option<u16>) -> Option<String> {
    let (port, rest) = parse_loopback_http_url(nav_url)?;
    match (remote_port, local_port) {
        (Some(remote), Some(local)) => (port == local).then(|| format!("http://localhost:{remote}{rest}")),
        (None, None) => Some(format!("http://localhost:{port}{rest}")),
        _ => None,
    }
}

/// Rewrites `value["url"]` in an inspector JSON payload back to the logical dev server URL when
/// the preview is tunneled.
fn rewrite_reply_url(mut value: Value, remote_port: Option<u16>, local_port: Option<u16>) -> Value {
    if let Some(url) = value.get("url").and_then(Value::as_str)
        && let Some(logical) = logical_from_nav(url, remote_port, local_port)
    {
        value["url"] = Value::String(logical);
    }
    value
}

/// Formats a user-picked DOM element into a concise, high-signal [`Quote`] for the session composer.
pub(crate) fn format_picked_quote(element: &Value, logical_url: &str) -> Quote {
    let selector = element["selector"].as_str().unwrap_or("element");
    let component = element["component"].as_str();
    let text = element["text"].as_str().unwrap_or("").trim();
    let w = element["rect"]["w"].as_i64().unwrap_or(0);
    let h = element["rect"]["h"].as_i64().unwrap_or(0);

    let mut header = format!("Preview element `{selector}` on `{logical_url}`");
    if let Some(comp) = component {
        header.push_str(&format!(" ({comp})"));
    }
    if w > 0 || h > 0 {
        header.push_str(&format!(" [{w}\u{d7}{h}]"));
    }
    if !text.is_empty() {
        let short: String = text.chars().take(100).collect();
        header.push_str(&format!(" \u{2014} \u{201c}{short}\u{201d}"));
    }
    Quote { words: header, reply: String::new() }
}

/// Formats captured console/network errors into a concise [`Quote`] for the session composer.
pub(crate) fn format_errors_quote(entries: &[Value], logical_url: &str) -> Quote {
    let mut lines = vec![format!("Preview errors on `{logical_url}` ({}):", entries.len())];
    for entry in entries.iter().rev().take(6).rev() {
        let lvl = entry["level"].as_str().unwrap_or("error");
        let text = entry["text"].as_str().unwrap_or("").trim();
        if !text.is_empty() {
            let short: String = text.chars().take(180).collect();
            lines.push(format!("- [{lvl}] {short}"));
        }
    }
    Quote { words: lines.join("\n"), reply: String::new() }
}

fn after_quote(ctx: SurfaceContext) {
    match ctx.presentation.get_untracked() {
        Presentation::Sheet => ctx.stage.close_surface(&SurfaceId::preview()),
        Presentation::Full => {
            ctx.stage.exit_full();
            if is_desktop() {
                ctx.field.focus();
            }
        }
        Presentation::Docked | Presentation::SplitTop | Presentation::SplitBottom => {
            if is_desktop() {
                ctx.field.focus();
            }
        }
    }
}

fn eval_options() -> EvaluateOptions {
    let mut opts = EvaluateOptions::default();
    opts.timeout = EVAL_TIMEOUT;
    opts
}

fn wrap_with_origin_guard(inner_expr: &str, pinned_local_port: Option<u16>) -> String {
    let port_check = match pinned_local_port {
        Some(lp) => format!("p === {lp}"),
        None => "p >= 1024".to_owned(),
    };
    format!(
        "(() => {{ \
           const h = String(location.hostname || '').toLowerCase(); \
           const p = Number(location.port || 0); \
           const loop = h === 'localhost' || h === '127.0.0.1' || h === '[::1]' || h === '::1'; \
           if (location.protocol !== 'http:' || !loop || !({port_check})) {{ \
             return {{ error: 'Refused: preview navigated away from allowed loopback origin.' }}; \
           }} \
           return {inner_expr}; \
         }})()"
    )
}

fn build_eval_script(command: &PreviewCommand, pinned_local_port: Option<u16>) -> Option<String> {
    let inner = match command {
        PreviewCommand::Open { .. } => return None,
        PreviewCommand::Inspect { selector, max_depth, include_styles } => {
            let opts = json!({
                "selector": selector,
                "maxDepth": max_depth,
                "includeStyles": include_styles,
            });
            format!(
                "(window.__icebowPreview ? window.__icebowPreview.inspect({}) : {{ error: 'Inspector shim not initialized yet; reload the preview.' }})",
                js_json(&opts)
            )
        }
        PreviewCommand::Console { level, clear } => {
            let opts = json!({ "level": level, "clear": clear });
            format!(
                "(window.__icebowPreview ? window.__icebowPreview.console({}) : {{ error: 'Inspector shim not initialized yet; reload the preview.' }})",
                js_json(&opts)
            )
        }
        PreviewCommand::Act { kind, target, value, script } => {
            let kind_str = match kind {
                PreviewActKind::Click => "click",
                PreviewActKind::Fill => "fill",
                PreviewActKind::Select => "select",
                PreviewActKind::Scroll => "scroll",
                PreviewActKind::Press => "press",
                PreviewActKind::Reload => return None,
                PreviewActKind::Eval => "eval",
            };
            let opts = json!({
                "kind": kind_str,
                "target": target,
                "value": value,
                "script": script,
            });
            format!(
                "(window.__icebowPreview ? window.__icebowPreview.act({}) : Promise.resolve({{ error: 'Inspector shim not initialized yet; reload the preview.' }}))",
                js_json(&opts)
            )
        }
    };
    Some(wrap_with_origin_guard(&inner, pinned_local_port))
}

/// Live loopback dev preview surface hosted in the Right Stage.
pub(crate) struct PreviewSurface {
    desk: Desk,
    web_ref: ElementRef,
    target_url: Signal<String>,
    bar_text: Signal<String>,
    bar_focused: Signal<bool>,
    page_title: Signal<String>,
    can_go_back: Signal<bool>,
    can_go_forward: Signal<bool>,
    loading: Signal<bool>,
    picking: Signal<bool>,
    error_count: Signal<u32>,
    error_msg: Signal<Option<String>>,
    pending_reload_reply: Stored<RefCell<Option<(Host, String)>>>,
}

impl PreviewSurface {
    pub(crate) fn new(desk: Desk) -> Self {
        Self {
            desk,
            web_ref: element_ref(),
            target_url: signal(String::new()),
            bar_text: signal(String::new()),
            bar_focused: signal(false),
            page_title: signal(String::new()),
            can_go_back: signal(false),
            can_go_forward: signal(false),
            loading: signal(false),
            picking: signal(false),
            error_count: signal(0),
            error_msg: signal(None),
            pending_reload_reply: stored(RefCell::new(None)),
        }
    }
}

impl Surface for PreviewSurface {
    fn spec(&self) -> SurfaceSpec {
        let desk = self.desk;
        let stage = desk.stage();
        let page_title = self.page_title;
        let title = computed(move || {
            let t = page_title.get();
            if !t.trim().is_empty() {
                return SharedString::from(t);
            }
            stage
                .opened_preview()
                .map(|p| SharedString::from(display_url_for_bar(&p.logical_url)))
                .unwrap_or_else(|| tr("common.preview"))
        });

        SurfaceSpec {
            id: SurfaceId::preview(),
            scope: SurfaceScope::Host,
            title,
            close_label: computed(|| tr("app.screens_preview.close_preview")),
            icon: Icon::Globe,
            symbol: "globe",
            min_width: 360.0,
            can_split_bottom: false,
            keep_alive: true,
            available: computed(move || stage.opened_preview().is_some()),
            badge: computed(|| None),
        }
    }

    fn needs_sub_header(&self, _ctx: SurfaceContext) -> bool {
        true
    }

    fn header_leading(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let desk = self.desk;
        let stage = desk.stage();
        let web_ref = self.web_ref;
        let can_go_back = self.can_go_back;
        let can_go_forward = self.can_go_forward;
        let loading = self.loading;
        let bar_text = self.bar_text;
        let bar_focused = self.bar_focused;
        let error_msg = self.error_msg;

        let submit_bar = move || {
            let Some(open) = stage.opened_preview() else { return };
            let typed = bar_text.get_untracked();
            match resolve_bar_input(&typed, &open.logical_url) {
                Some(next_url) => {
                    error_msg.set(None);
                    if let Err(why) = stage.open_preview_in_stage(open.host, open.session, &next_url, true, None) {
                        error_msg.set(Some(why));
                    }
                }
                None => {
                    error_msg.set(Some(tr_string("app.screens_preview.enter_a_loopback_url_e_g_localhost_5173")));
                }
            }
        };

        let compact_nav = |btn: nsh_base::ButtonElement| {
            if is_desktop() {
                btn
            } else {
                let slop = ((touch_target() - 32.0) / 2.0).max(0.0);
                btn.size(px(32.0)).hit_slop(EdgeInsets::all(px(slop)))
            }
        };
        let back_btn = compact_nav(
            small_icon_button(Icon::ArrowLeft, || tr("app.screens_preview.back"))
                .disabled(move || !can_go_back.get())
                .on_press(move || web_ref.go_back())
                .nav_focus_scoped_when(
                    NavZone::Stage,
                    0,
                    10,
                    false,
                    move || can_go_back.get(),
                    move || {
                        web_ref.go_back();
                        true
                    },
                ),
        );

        let fwd_btn = compact_nav(
            small_icon_button(Icon::ArrowRight, || tr("app.screens_preview.forward"))
                .disabled(move || !can_go_forward.get())
                .on_press(move || web_ref.go_forward())
                .nav_focus_scoped_when(
                    NavZone::Stage,
                    0,
                    20,
                    false,
                    move || can_go_forward.get(),
                    move || {
                        web_ref.go_forward();
                        true
                    },
                ),
        );

        let do_reload = move || {
            if loading.get_untracked() {
                web_ref.stop_loading();
            } else {
                error_msg.set(None);
                if let Some(open) = stage.opened_preview()
                    && open.host.elsewhere()
                    && let Some(remote_port) = open.remote_port
                    && !open.host.has_tunnel_to(remote_port)
                {
                    if let Err(why) =
                        stage.open_preview_in_stage(open.host, open.session, &open.logical_url, false, None)
                    {
                        error_msg.set(Some(why));
                    }
                } else {
                    web_ref.reload();
                }
            }
        };
        let reload_btn = compact_nav(
            small_icon_button(Icon::Refresh, move || {
                if loading.get() {
                    tr("app.screens_preview.stop_loading")
                } else {
                    tr("app.screens_preview.reload_preview")
                }
            })
            .on_press(do_reload)
            .nav_focus_scoped(NavZone::Stage, 0, 30, true, move || {
                do_reload();
                true
            }),
        );

        let bar_ref = element_ref();
        let desktop = is_desktop();
        let url_h = if desktop { 24.0 } else { 36.0 };
        let url_slop = if desktop { 0.0 } else { ((crate::ui::touch_target() - url_h) * 0.5).max(0.0) };
        let url_field = input()
            .element_ref(&bar_ref)
            .flex_1()
            .min_w(px(0.0))
            .h(px(url_h))
            .hit_slop(EdgeInsets { top: px(url_slop), right: px(0.0), bottom: px(url_slop), left: px(0.0) })
            .px_2()
            .rounded(crate::ui::paint::CORNER_SM)
            .bg(|| theme().muted.opacity(0.55))
            .text_size(px(if desktop { 12.0 } else { 16.0 }))
            .text_color(crate::ui::paint::FOREGROUND)
            .placeholder("localhost:5173")
            .placeholder_color(|| color(theme().muted_foreground))
            .caret_color(|| color(theme().ring))
            .label(Tr("app.screens_preview.preview_address"))
            .auto_correct(false)
            .test_id("preview-url-bar")
            .value(move || bar_text.get())
            .on_change(move |text: &str| bar_text.set(text.to_owned()))
            .on_key_press(move |key: &str| {
                if key == "Escape" {
                    if let Some(open) = stage.opened_preview() {
                        bar_text.set(display_url_for_bar(&open.logical_url));
                    }
                    bar_ref.blur();
                }
            })
            .on_focus(move || bar_focused.set(true))
            .on_blur(move || {
                bar_focused.set(false);
                if let Some(open) = stage.opened_preview() {
                    bar_text.set(display_url_for_bar(&open.logical_url));
                }
            })
            .on_submit(move |_: &str| submit_bar());

        Some(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .items_center()
                .gap_1()
                .child(back_btn)
                .child(fwd_btn)
                .child(reload_btn)
                .child(url_field)
                .into_element(),
        )
    }

    fn header_tools(&self, ctx: SurfaceContext) -> Option<AnyElement> {
        let desk = self.desk;
        let stage = desk.stage();
        let web_ref = self.web_ref;
        let picking = self.picking;
        let error_count = self.error_count;

        let toggle_pick = move || {
            let next = !picking.get_untracked();
            picking.set(next);
            web_ref.inject_java_script(format!(
                "window.__icebowPreview && window.__icebowPreview.setPicking({});",
                if next { "true" } else { "false" }
            ));
        };
        let pick_btn = crate::ui::pressable()
            .flex_row()
            .items_center()
            .justify_center()
            .size(px(24.0))
            .rounded(crate::ui::paint::CORNER_SM)
            .transition_colors()
            .duration(INSTANT)
            .text_color(move || if picking.get() { theme().primary_foreground } else { theme().muted_foreground })
            .style_when(move || picking.get(), |s| s.bg(crate::ui::paint::PRIMARY))
            .hover(move |s| {
                if picking.get_untracked() {
                    s
                } else {
                    s.text_color(crate::ui::paint::FOREGROUND).bg(crate::ui::paint::MUTED)
                }
            })
            .hit_slop(EdgeInsets::all(px(if is_desktop() { 3.0 } else { 10.0 })))
            .accessibility_label(move || {
                Some(if picking.get() {
                    tr("app.screens_preview.cancel_element_picker")
                } else {
                    tr("app.screens_preview.pick_an_element_to_quote_in_chat")
                })
            })
            .test_id("preview-pick-element")
            .on_press(toggle_pick)
            .nav_focus_scoped(NavZone::Stage, 0, 520, false, move || {
                toggle_pick();
                true
            })
            .child(icon_of(|| Icon::Crosshair, 13.0));

        let errors_btn = when(
            move || error_count.get() > 0,
            move || {
                let quote_errors = move || {
                    let Some(open) = stage.opened_preview() else { return };
                    let Some(session) = open.session.clone().or_else(|| open.host.open_session().map(|s| s.id)) else {
                        return;
                    };
                    let logical_url = open.logical_url.clone();
                    let host = open.host;
                    drop(spawn(async move {
                        let script = "window.__icebowPreview ? window.__icebowPreview.console({ level: 'all', clear: false }) : { entries: [] }";
                        if let Ok(eval) = web_ref.evaluate(script, eval_options()).await {
                            let errors: Vec<Value> = eval
                                .value
                                .get("entries")
                                .and_then(Value::as_array)
                                .map(|arr| {
                                    arr.iter()
                                        .filter(|e| matches!(e["level"].as_str(), Some("error" | "network")))
                                        .cloned()
                                        .collect()
                                })
                                .unwrap_or_default();
                            if !errors.is_empty() {
                                let quote = format_errors_quote(&errors, &logical_url);
                                let (target_host, target_session) =
                                    match untracked(|| host.session(&session).and_then(|s| s.role)) {
                                        Some(role) => {
                                            let Some(ph) = untracked(|| desk.resolve_sidecar_parent_host(host, &role))
                                            else {
                                                host.say(tr(
                                                    "app.sessions_beside.main_runs_on_another_computer_this_devic",
                                                ));
                                                return;
                                            };
                                            (ph, role.parent)
                                        }
                                        None => (host, session),
                                    };
                                desk.ask_about(&target_host, &target_session, quote);
                                after_quote(ctx);
                            }
                        }
                    }));
                };
                let v_slop = if is_desktop() { 0.0 } else { 11.0 };
                let h_slop = if is_desktop() { 0.0 } else { 6.0 };
                crate::ui::pressable()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .h(px(22.0))
                    .px_1p5()
                    .hit_slop(EdgeInsets { top: px(v_slop), right: px(h_slop), bottom: px(v_slop), left: px(h_slop) })
                    .rounded(crate::ui::paint::CORNER_SM)
                    .bg(|| theme().destructive.opacity(0.14))
                    .text_color(crate::ui::paint::DESTRUCTIVE)
                    .transition_colors()
                    .duration(INSTANT)
                    .hover(|s| s.bg(|| theme().destructive.opacity(0.24)))
                    .accessibility_label(move || {
                        Some(tr_args(
                            "app.screens_preview.quote_n_preview_console_errors_into_chat",
                            &[("n", &error_count.get())],
                        ))
                    })
                    .test_id("preview-errors-badge")
                    .on_press(quote_errors)
                    .nav_focus_scoped(NavZone::Stage, 0, 500, false, move || {
                        quote_errors();
                        true
                    })
                    .child(
                        label(move || SharedString::from(format!("{} err", error_count.get())), Type::Micro)
                            .tabular_nums()
                            .font_weight(FontWeight::MEDIUM),
                    )
            },
        );

        let open_external = move || {
            if let Some(open) = stage.opened_preview()
                && logical_from_nav(&open.load_url, open.remote_port, open.local_port).is_some()
            {
                if open.host.elsewhere()
                    && let Some(remote_port) = open.remote_port
                    && !open.host.has_tunnel_to(remote_port)
                {
                    if let Ok(reopened) =
                        stage.open_preview_in_stage(open.host, open.session, &open.logical_url, false, None)
                    {
                        drop(open_url(reopened.load_url));
                    }
                } else {
                    drop(open_url(open.load_url));
                }
            }
        };
        let external_btn = small_icon_button(Icon::External, || tr("app.screens_preview.open_in_system_browser"))
            .test_id("preview-open-external")
            .on_press(open_external)
            .nav_focus_scoped(NavZone::Stage, 0, 540, false, move || {
                open_external();
                true
            });

        Some(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(errors_btn)
                .child(pick_btn)
                .child(external_btn)
                .into_element(),
        )
    }

    fn body(&self, ctx: SurfaceContext) -> AnyElement {
        let desk = self.desk;
        let stage = desk.stage();
        let web_ref = self.web_ref;
        let target_url = self.target_url;
        let bar_text = self.bar_text;
        let bar_focused = self.bar_focused;
        let page_title = self.page_title;
        let can_go_back = self.can_go_back;
        let can_go_forward = self.can_go_forward;
        let loading = self.loading;
        let picking = self.picking;
        let error_count = self.error_count;
        let error_msg = self.error_msg;
        let pending_reload_reply = self.pending_reload_reply;

        // Track nonce changes from Stage so opening a new URL updates `target_url` (or reloads
        // when the exact same URL is requested again) without fighting in-page navigation.
        let last_nonce = stored(RefCell::new(0u64));
        effect(move || {
            let Some(open) = stage.opened_preview() else {
                last_nonce.with(|n| *n.borrow_mut() = 0);
                picking.set(false);
                error_count.set(0);
                error_msg.set(None);
                page_title.set(String::new());
                bar_text.set(String::new());
                return;
            };
            let changed = last_nonce.with(|n| {
                let mut prev = n.borrow_mut();
                if *prev == open.nonce {
                    false
                } else {
                    *prev = open.nonce;
                    true
                }
            });
            if changed {
                error_msg.set(None);
                picking.set(false);
                error_count.set(0);
                if !bar_focused.get_untracked() {
                    bar_text.set(display_url_for_bar(&open.logical_url));
                }
                let prev_target = target_url.get_untracked();
                if prev_target == open.load_url && !prev_target.is_empty() {
                    web_ref.reload();
                } else {
                    target_url.set(open.load_url);
                }
            }
        });

        // Keep the host daemon informed whether this client currently has an active Preview open,
        // including after reconnects.
        let reported = stored(RefCell::new(Option::<(Host, String)>::None));
        effect(move || {
            let open = stage.opened_preview();
            let connected = open.as_ref().is_some_and(|o| o.host.connected());
            untracked(|| {
                let next = open.filter(|_| connected).map(|o| (o.host, o.logical_url));
                let prev = reported.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    if *guard == next { None } else { Some(std::mem::replace(&mut *guard, next.clone())) }
                });
                if let Some(old) = prev {
                    if let Some((old_host, _)) = old
                        && next.as_ref().is_none_or(|(h, _)| *h != old_host)
                    {
                        old_host.report_preview_status(false, None);
                    }
                    if let Some((host, url)) = next {
                        host.report_preview_status(true, Some(url));
                    }
                }
            });
        });

        // Handle host-initiated DOM inspection, console read, and action commands on the mounted WebView.
        let seen_seq = stored(RefCell::new(HashMap::<PathBuf, u64>::new()));
        effect(move || {
            let Some(open) = stage.opened_preview() else {
                return;
            };
            let host = open.host;
            let host_home = host.place().home().clone();
            let commands = host.preview_commands();
            let last_seen = seen_seq.with(|cell| {
                let mut map = cell.borrow_mut();
                *map.entry(host_home.clone()).or_insert(0)
            });
            let mut newest = last_seen;
            for entry in commands.into_iter().filter(|c| c.seq > last_seen) {
                newest = newest.max(entry.seq);
                if matches!(entry.command, PreviewCommand::Open { .. }) {
                    // Handled by `sync_preview` + `on_load`.
                    continue;
                }
                let req_id = entry.request_id.clone();
                let entry_session = entry.session.clone();
                let cmd = entry.command.clone();
                let current_open = open.clone();
                untracked(|| {
                    if current_open.session.as_ref() != Some(&entry_session) {
                        host.reply_preview(
                            req_id,
                            false,
                            json!("Refused: live preview belongs to a different session."),
                        );
                        return;
                    }
                    if !can_handle_preview_command(desk, host, &entry_session) {
                        host.reply_preview(
                            req_id,
                            false,
                            json!("Refused: live preview session is not currently in view."),
                        );
                        return;
                    }
                    if !is_loopback_preview_url(&current_open.load_url)
                        || logical_from_nav(&current_open.load_url, current_open.remote_port, current_open.local_port)
                            .is_none()
                    {
                        host.reply_preview(req_id, false, json!("Refused: live preview is not on a loopback origin."));
                        return;
                    }
                    if matches!(cmd, PreviewCommand::Act { kind: PreviewActKind::Reload, .. }) {
                        if current_open.host.elsewhere()
                            && let Some(remote_port) = current_open.remote_port
                            && !current_open.host.has_tunnel_to(remote_port)
                        {
                            match stage.open_preview_in_stage(
                                current_open.host,
                                current_open.session.clone(),
                                &current_open.logical_url,
                                false,
                                None,
                            ) {
                                Ok(_) => {
                                    pending_reload_reply.with(|cell| *cell.borrow_mut() = Some((host, req_id)));
                                }
                                Err(why) => {
                                    host.reply_preview(req_id, false, json!(why));
                                }
                            }
                            return;
                        }
                        pending_reload_reply.with(|cell| *cell.borrow_mut() = Some((host, req_id)));
                        web_ref.reload();
                        return;
                    }
                    let Some(script) = build_eval_script(&cmd, current_open.local_port) else {
                        host.reply_preview(req_id, false, json!("Unsupported preview command."));
                        return;
                    };
                    let remote_port = current_open.remote_port;
                    let local_port = current_open.local_port;
                    drop(spawn(async move {
                        match web_ref.evaluate(script, eval_options()).await {
                            Ok(eval) => {
                                let val = rewrite_reply_url(eval.value, remote_port, local_port);
                                if let Some(err) = val.get("error").and_then(Value::as_str) {
                                    host.reply_preview(req_id, false, json!(err));
                                } else {
                                    host.reply_preview(req_id, true, val);
                                }
                            }
                            Err(err) => {
                                host.reply_preview(req_id, false, json!(format!("WebView evaluation failed: {err:?}")));
                            }
                        }
                    }));
                });
            }
            if newest > last_seen {
                seen_seq.with(|cell| {
                    cell.borrow_mut().insert(host_home, newest);
                });
            }
        });

        let has_preview = computed(move || stage.opened_preview().is_some());
        if let Some(kb) = crate::keybindings::current_keybindings() {
            let preview_scroll_active = computed(move || ctx.active.get() && has_preview.get());
            kb.set_stage_scroll_when(Some(preview_scroll_active), move |delta: f32| {
                if let Some(js) = scroll::scroll_webview_js(delta) {
                    web_ref.inject_java_script(js);
                }
            });
        }

        view()
            .flex_1()
            .w_full()
            .h_full()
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
                                .text_color(crate::ui::paint::MUTED_FG)
                                .flex_1(),
                        )
                        .child(
                            button(Variant::Default, Size::Sm, Tr("app.screens_preview.reload"))
                                .on_press(move || {
                                    error_msg.set(None);
                                    web_ref.reload();
                                })
                                .nav_focus_scoped(NavZone::Stage, 1, 10, false, move || {
                                    error_msg.set(None);
                                    web_ref.reload();
                                    true
                                }),
                        )
                },
            ))
            .child(when(
                move || has_preview.get(),
                move || {
                    web_view(move || target_url.get())
                        .element_ref(&web_ref)
                        .flex_1()
                        .w_full()
                        .h_full()
                        .incognito(true)
                        .allow_navigation(["localhost", "127.0.0.1", "::1"])
                        .injected_java_script_before_content(INSPECTOR_SHIM)
                        .on_load_start(move |nav: &WebNavigation| {
                            loading.set(true);
                            error_msg.set(None);
                            picking.set(false);
                            error_count.set(0);
                            if !nav.url.is_empty()
                                && nav.url != "about:blank"
                                && let Some(open) = stage.opened_preview()
                                && logical_from_nav(&nav.url, open.remote_port, open.local_port).is_none()
                            {
                                web_ref.stop_loading();
                                loading.set(false);
                                error_msg.set(Some(tr_string("app.screens_preview.blocked_navigation_outside_the_allowed_p")));
                                stage.update_preview_navigation(open.logical_url, "about:blank".to_owned());
                                target_url.set("about:blank".to_owned());
                            }
                        })
                        .on_navigation_state_change(move |nav: &WebNavigation| {
                            loading.set(nav.loading);
                            can_go_back.set(nav.can_go_back);
                            can_go_forward.set(nav.can_go_forward);
                            if !nav.title.is_empty() {
                                page_title.set(nav.title.clone());
                            }
                            if !nav.url.is_empty()
                                && nav.url != "about:blank"
                                && let Some(open) = stage.opened_preview()
                            {
                                if let Some(logical) = logical_from_nav(&nav.url, open.remote_port, open.local_port) {
                                    if !bar_focused.get_untracked() {
                                        bar_text.set(display_url_for_bar(&logical));
                                    }
                                    if logical != open.logical_url || nav.url != open.load_url {
                                        stage.update_preview_navigation(logical, nav.url.clone());
                                    }
                                } else {
                                    web_ref.stop_loading();
                                    loading.set(false);
                                    error_msg
                                        .set(Some(tr_string("app.screens_preview.blocked_navigation_outside_the_allowed_p")));
                                    stage.update_preview_navigation(open.logical_url, "about:blank".to_owned());
                                    target_url.set("about:blank".to_owned());
                                }
                            }
                        })
                        .on_load(move |nav: &WebNavigation| {
                            loading.set(false);
                            error_msg.set(None);
                            can_go_back.set(nav.can_go_back);
                            can_go_forward.set(nav.can_go_forward);
                            if !nav.title.is_empty() {
                                page_title.set(nav.title.clone());
                            }
                            untracked(|| {
                                let open_req = stage.take_pending_preview_open_request();
                                let reload_req = pending_reload_reply.with(|cell| cell.borrow_mut().take());
                                if open_req.is_none() && reload_req.is_none() {
                                    return;
                                }
                                let Some(open) = stage.opened_preview() else { return };
                                let host = open.host;
                                let remote_port = open.remote_port;
                                let local_port = open.local_port;
                                let fallback_url = open.logical_url.clone();
                                let fallback_title = nav.title.clone();
                                drop(spawn(async move {
                                    let summary = match web_ref
                                        .evaluate(
                                            "window.__icebowPreview ? window.__icebowPreview.summary() : { url: location.href, title: document.title || '', errorCount: 0 }",
                                            eval_options(),
                                        )
                                        .await
                                    {
                                        Ok(eval) => rewrite_reply_url(eval.value, remote_port, local_port),
                                        Err(_) => json!({
                                            "url": fallback_url,
                                            "title": fallback_title,
                                            "errorCount": 0,
                                        }),
                                    };
                                    if let Some(req_id) = open_req {
                                        host.reply_preview(req_id, true, summary.clone());
                                    }
                                    if let Some((reload_host, req_id)) = reload_req {
                                        reload_host.reply_preview(
                                            req_id,
                                            true,
                                            json!({ "ok": true, "action": "reload", "summary": summary }),
                                        );
                                    }
                                }));
                            });
                        })
                        .on_error(move |msg: &str| {
                            loading.set(false);
                            let text = msg.to_owned();
                            error_msg.set(Some(text.clone()));
                            untracked(|| {
                                if let Some(req_id) = stage.take_pending_preview_open_request()
                                    && let Some(open) = stage.opened_preview()
                                {
                                    open.host.reply_preview(req_id, false, json!(text.clone()));
                                }
                                if let Some((reload_host, req_id)) =
                                    pending_reload_reply.with(|cell| cell.borrow_mut().take())
                                {
                                    reload_host.reply_preview(req_id, false, json!(text));
                                }
                            });
                        })
                        .on_unavailable(move |msg: &str| {
                            loading.set(false);
                            let text = tr_args_string("app.screens_preview.webview_unavailable_msg", &[("msg", &msg)]);
                            error_msg.set(Some(text.clone()));
                            untracked(|| {
                                if let Some(req_id) = stage.take_pending_preview_open_request()
                                    && let Some(open) = stage.opened_preview()
                                {
                                    open.host.reply_preview(req_id, false, json!(text));
                                }
                            });
                        })
                        .on_process_terminated(move |msg: &str| {
                            loading.set(false);
                            error_msg.set(Some(tr_args_string("app.screens_preview.preview_process_ended_msg", &[("msg", &msg)])));
                        })
                        .on_message(move |raw: &str| {
                            let Ok(parsed) = serde_json::from_str::<Value>(raw) else { return };
                            match parsed["type"].as_str() {
                                Some("errors") => {
                                    let count = parsed["count"].as_u64().unwrap_or(0).min(999) as u32;
                                    error_count.set(count);
                                }
                                Some("picking") => {
                                    if !parsed["active"].as_bool().unwrap_or(false) {
                                        picking.set(false);
                                    }
                                }
                                Some("picked") => {
                                    if !picking.get_untracked() {
                                        return;
                                    }
                                    picking.set(false);
                                    if let Some(open) = stage.opened_preview()
                                        && let Some(session) =
                                            open.session.clone().or_else(|| open.host.open_session().map(|s| s.id))
                                    {
                                        let quote = format_picked_quote(&parsed["element"], &open.logical_url);
                                        let (target_host, target_session) =
                                            match untracked(|| open.host.session(&session).and_then(|s| s.role)) {
                                                Some(role) => {
                                                    let Some(ph) = untracked(|| {
                                                        desk.resolve_sidecar_parent_host(open.host, &role)
                                                    }) else {
                                                        open.host.say(
                                                            tr("app.sessions_beside.main_runs_on_another_computer_this_devic"),
                                                        );
                                                        return;
                                                    };
                                                    (ph, role.parent)
                                                }
                                                None => (open.host, session),
                                            };
                                        desk.ask_about(&target_host, &target_session, quote);
                                        after_quote(ctx);
                                    }
                                }
                                _ => {}
                            }
                        })
                },
            ))
            .into_element()
    }
}

/// Watches host-initiated `PreviewCommand::Open` requests across connected hosts and opens them in
/// Right Stage Preview even before `PreviewSurface` has mounted a WebView.
pub(crate) fn sync_preview(desk: Desk) {
    let seen = stored(RefCell::new(HashMap::<PathBuf, u64>::new()));

    effect(move || {
        let hosts = desk.hosts();
        for host in hosts {
            let host_home = host.place().home().clone();
            let commands = host.preview_commands();
            let last_seen = seen.with(|cell| {
                let mut map = cell.borrow_mut();
                *map.entry(host_home.clone()).or_insert(0)
            });
            let mut newest = last_seen;
            for entry in commands.into_iter().filter(|c| c.seq > last_seen) {
                newest = newest.max(entry.seq);
                if let PreviewCommand::Open { url, focus } = entry.command {
                    let should_handle = untracked(|| can_handle_preview_command(desk, host, &entry.session));
                    if should_handle {
                        untracked(|| {
                            let open_stage = focus == PreviewFocus::Auto;
                            if let Err(why) = desk.stage().open_preview_in_stage(
                                host,
                                Some(entry.session),
                                &url,
                                open_stage,
                                Some(entry.request_id.clone()),
                            ) {
                                host.reply_preview(entry.request_id, false, json!(why));
                            }
                        });
                    }
                }
            }
            if newest > last_seen {
                seen.with(|cell| {
                    cell.borrow_mut().insert(host_home, newest);
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn resolves_address_bar_inputs_to_loopback_urls() {
        assert_eq!(
            resolve_bar_input("localhost:5173/app?a=1", "http://localhost:3000"),
            Some("http://localhost:5173/app?a=1".into())
        );
        assert_eq!(
            resolve_bar_input("http://127.0.0.1:8080/test", "http://localhost:3000"),
            Some("http://localhost:8080/test".into())
        );
        assert_eq!(resolve_bar_input(":4321", "http://localhost:3000"), Some("http://localhost:4321".into()));
        assert_eq!(resolve_bar_input("4321", "http://localhost:3000"), Some("http://localhost:4321".into()));
        assert_eq!(
            resolve_bar_input("/settings?tab=2", "http://localhost:5173/home"),
            Some("http://localhost:5173/settings?tab=2".into())
        );
        assert_eq!(resolve_bar_input("https://example.com", "http://localhost:3000"), None);
        assert_eq!(resolve_bar_input(":80", "http://localhost:3000"), None);
    }

    #[test]
    fn maps_tunneled_navigation_back_to_logical_url_and_blocks_cross_port_escapes() {
        assert_eq!(
            logical_from_nav("http://127.0.0.1:54321/dashboard?x=1", Some(5173), Some(54321)),
            Some("http://localhost:5173/dashboard?x=1".into())
        );
        // Tunneled remote preview MUST reject any navigation to another local port on the viewer!
        assert_eq!(logical_from_nav("http://127.0.0.1:8080/admin", Some(5173), Some(54321)), None);
        assert_eq!(logical_from_nav("http://localhost:5173/dashboard", Some(5173), Some(54321)), None);
        assert_eq!(
            logical_from_nav("http://localhost:3000/home", None, None),
            Some("http://localhost:3000/home".into())
        );
        assert_eq!(logical_from_nav("https://evil.example/", Some(5173), Some(54321)), None);

        let tunneled_eval =
            build_eval_script(&PreviewCommand::Console { level: None, clear: false }, Some(54321)).expect("script");
        assert!(tunneled_eval.contains("location.protocol !== 'http:'"));
        assert!(tunneled_eval.contains("p === 54321"));
    }

    #[test]
    fn formats_picked_element_and_errors_quotes_cleanly() {
        let el = json!({
            "selector": "button#save.primary",
            "component": "SettingsForm",
            "text": "Save changes",
            "rect": { "w": 112, "h": 36 }
        });
        let q = format_picked_quote(&el, "http://localhost:5173/settings");
        assert!(q.words.contains("button#save.primary"));
        assert!(q.words.contains("SettingsForm"));
        assert!(q.words.contains("112\u{d7}36"));
        assert!(q.words.contains("Save changes"));

        let errs = vec![
            json!({ "level": "error", "text": "TypeError: cannot read x" }),
            json!({ "level": "network", "text": "GET /api/me -> 500 Internal Server Error" }),
        ];
        let eq = format_errors_quote(&errs, "http://localhost:5173/settings");
        assert!(eq.words.contains("[error] TypeError"));
        assert!(eq.words.contains("[network] GET /api/me -> 500"));
    }
}
