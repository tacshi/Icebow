//! The `settings` tool: what agents read and change of Icebow's settings.

use std::{path::Path, time::Duration};

use icebow_proto::{Call, SessionId, SettingChange};
use serde_json::{Value, json};

use super::format::words;

pub(super) const SETTINGS: &str = "settings";
pub(super) const SETTINGS_BUSY: &str = "Looking at your settings\u{2026}";

/// How long the person is asked, unless told otherwise, in seconds.
const USUAL_WAIT: u64 = 50;
const LONGEST_WAIT: u64 = 600;
/// How long reaching what has the settings and changing them may take besides, in seconds.
const REACHING: u64 = 120;

pub(super) fn schema() -> Value {
    json!({
        "name": SETTINGS,
        "description": "Reads and changes all of Icebow's settings: a computer's, and those of the app the person uses \
                        (theme, language, shortcuts). Read first for keys and values. Harmless changes apply at once; \
                        the person approves the rest.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["read", "change"] },
                "about": { "type": "string", "description": "read: only what has to do with it, in full." },
                "changes": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "key": { "type": "string" },
                            "value": { "type": "string", "description": "Omit for the default." }
                        },
                        "required": ["key"]
                    }
                },
                "why": { "type": "string", "description": "One sentence the person reads." },
                "computer": { "type": "string", "description": "Omit for here." },
                "device": { "type": "string", "description": "Whose app; omit for the person's." },
                "seconds": { "type": "integer", "description": "Wait for the person; default 50." }
            },
            "required": ["action"]
        }
    })
}

/// `given` as settings take values, whichever way an agent wrote it.
fn value(given: &Value) -> Option<String> {
    match given {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        Value::Array(all) => Some(all.iter().filter_map(value).collect::<Vec<_>>().join(",")),
        other => Some(other.to_string()),
    }
}

fn changes(given: &Value) -> Result<Vec<SettingChange>, String> {
    let all = given["changes"].as_array().ok_or("change needs `changes`: [{\"key\", \"value\"}].")?;
    let change = |one: &Value| {
        let key = one["key"].as_str().map(str::trim).filter(|key| !key.is_empty());
        let key = key.ok_or("Each of `changes` needs a `key`, as read tells it.")?;
        Ok(SettingChange { key: key.to_owned(), value: value(&one["value"]) })
    };
    all.iter().map(change).collect()
}

pub(super) fn act(home: &Path, session: &SessionId, given: &Value) -> Result<String, String> {
    let said = |key: &str| given[key].as_str().unwrap_or_default().trim().to_owned();
    let (session, computer, device) = (session.clone(), said("computer"), said("device"));
    match given["action"].as_str() {
        Some("read") => {
            let call = Call::ReadSettings { session, computer, device, about: said("about") };
            icebow_client::ask_once(home, call).map(words)
        }
        Some("change") => {
            let wait = given["seconds"].as_u64().filter(|wait| *wait > 0).unwrap_or(USUAL_WAIT).min(LONGEST_WAIT);
            let changes = changes(given)?;
            let call = Call::ChangeSettings { session, computer, device, changes, why: said("why"), wait };
            icebow_client::ask_once_with_timeout(home, call, Duration::from_secs(wait + REACHING)).map(words)
        }
        _ => Err(format!("{SETTINGS} needs `action`: \"read\" or \"change\".")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_taken_however_they_are_written() {
        let given = json!({ "changes": [
            { "key": "keep_awake", "value": "always" },
            { "key": " guardian ", "value": true },
            { "key": "compact_at", "value": 200000 },
            { "key": "failover_order", "value": ["a", "b"] },
            { "key": "language" },
        ] });
        let change =
            |key: &str, value: Option<&str>| SettingChange { key: key.into(), value: value.map(str::to_owned) };
        let wanted = vec![
            change("keep_awake", Some("always")),
            change("guardian", Some("true")),
            change("compact_at", Some("200000")),
            change("failover_order", Some("a,b")),
            change("language", None),
        ];
        assert_eq!(changes(&given), Ok(wanted));
        assert!(changes(&json!({})).unwrap_err().contains("`changes`"));
        assert!(changes(&json!({ "changes": [{ "value": "x" }] })).unwrap_err().contains("`key`"));
    }
}
