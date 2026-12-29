//! The `past_sessions` tool: what was said in earlier sessions on this computer.

use std::path::Path;

use icebow_proto::{Call, PastLook, SessionId};
use serde_json::{Value, json};

use super::format::words;

pub(super) const PAST_SESSIONS: &str = "past_sessions";

pub(super) fn schema() -> Value {
    json!({
        "name": PAST_SESSIONS,
        "description": "Finds and reads what was said in earlier sessions here, by the person and any agent. Use when \
                        asked about past work, or why something was done. Give `query` to search, or `session` to read.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "A few words, all in one message." },
                "project": { "type": "string", "description": "Search another project (name or path)." },
                "since": { "type": "string", "description": "Search from this day, YYYY-MM-DD." },
                "session": { "type": "string", "description": "Session id to read." },
                "at": { "type": "integer", "description": "Place to read around; omit for its end." }
            }
        }
    })
}

fn asked(given: &Value) -> Result<PastLook, String> {
    let maybe = |key: &str| given[key].as_str().map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned);
    match (maybe("query"), maybe("session")) {
        (Some(query), None) => Ok(PastLook::Find { query, project: maybe("project"), since: maybe("since") }),
        (None, Some(of)) => {
            let at = match &given["at"] {
                Value::Null => None,
                at => Some(at.as_u64().ok_or_else(|| format!("{PAST_SESSIONS}: `at` must be a whole number."))?),
            };
            Ok(PastLook::Read { of: SessionId(of.trim_start_matches('@').to_owned()), at })
        }
        _ => Err(format!("{PAST_SESSIONS} needs either `query`, to search, or `session`, to read.")),
    }
}

pub(super) fn look(home: &Path, session: &SessionId, given: &Value) -> Result<String, String> {
    let call = Call::PastSessions { session: session.clone(), look: asked(given)? };
    icebow_client::ask_once(home, call).map(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_searches_or_reads_and_says_what_is_missing() {
        let find = PastLook::Find { query: "tide".into(), project: Some("web".into()), since: None };
        assert_eq!(asked(&json!({ "query": " tide ", "project": "web", "since": "" })), Ok(find));
        let read = PastLook::Read { of: SessionId("w-1".into()), at: Some(4) };
        assert_eq!(asked(&json!({ "session": "@w-1", "at": 4 })), Ok(read));
        assert!(asked(&json!({ "session": "w-1", "at": "four" })).unwrap_err().contains("`at`"));
        for neither_or_both in [json!({}), json!({ "query": "tide", "session": "w-1" })] {
            assert!(asked(&neither_or_both).unwrap_err().contains("either"));
        }
    }
}
