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

/// A structured interaction emitted from a canvas via `window.gannet.emit(action, payload)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasEvent {
    pub seq: u64,
    pub action: String,
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub at: u64,
}

/// Validates a canvas `id` or `producer` slug (ASCII lowercase letters, digits, `-`, `_`).
pub fn valid_canvas_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 64
        && slug.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_')
}

/// Applies JSON merge-patch semantics (RFC 7396) to merge `patch` into `target`.
pub fn merge_json_state(target: &mut Value, patch: Value) {
    match (target, patch) {
        (Value::Object(base), Value::Object(updates)) => {
            for (key, value) in updates {
                if value.is_null() {
                    base.remove(&key);
                } else {
                    merge_json_state(base.entry(key).or_insert(Value::Null), value);
                }
            }
        }
        (slot, replacement) => *slot = replacement,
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
    fn json_state_merge_patch_updates_and_removes_keys() {
        let mut state = json!({ "a": 1, "b": { "x": 10, "y": 20 }, "c": "keep" });
        merge_json_state(&mut state, json!({ "b": { "y": null, "z": 30 }, "d": true }));
        assert_eq!(state, json!({ "a": 1, "b": { "x": 10, "z": 30 }, "c": "keep", "d": true }));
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
}
