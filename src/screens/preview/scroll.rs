//! Shared WebView vertical scrolling helper for Right Stage WebView surfaces (Canvas and Preview).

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
