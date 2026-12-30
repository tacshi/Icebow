//! The `past_sessions` tool: what was said and done in earlier sessions on this computer.

use std::path::Path;

use icebow_proto::{Call, PastLook, PastSeek, SessionId};
use serde_json::{Value, json};

use super::format::words;

pub(super) const PAST_SESSIONS: &str = "past_sessions";

pub(super) fn schema() -> Value {
    json!({
        "name": PAST_SESSIONS,
        "description": "Finds what was said and done in earlier sessions here, by any agent. Use for past work, why \
                        something was done, who changed a file or whether an error came up before. Give one of \
                        `query`, `failed`, `file` or `session`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "A few words, all in one message." },
                "failed": { "type": "string", "description": "Words of a failed command or its error; \"\" for any." },
                "file": { "type": "string", "description": "Sessions that changed it." },
                "project": { "type": "string", "description": "Another project (name or path)." },
                "since": { "type": "string", "description": "YYYY-MM-DD." },
                "session": { "type": "string", "description": "Id to read." },
                "at": { "type": "integer", "description": "Place to read around; omit for its end." }
            }
        }
    })
}

fn asked(given: &Value) -> Result<PastLook, String> {
    let text = |key: &str| given[key].as_str().map(str::trim).map(str::to_owned);
    let maybe = |key: &str| text(key).filter(|text| !text.is_empty());
    let seeks = [
        maybe("query").map(PastSeek::Said),
        // Some agents fill in every argument, so that an empty one counts only by itself.
        text("failed").filter(|words| !words.is_empty() || alone(given)).map(PastSeek::Failed),
        maybe("file").map(PastSeek::Changed),
    ];
    let mut seeks = seeks.into_iter().flatten();
    match (seeks.next(), seeks.next(), maybe("session")) {
        (Some(seek), None, None) => Ok(PastLook::Find { seek, project: maybe("project"), since: maybe("since") }),
        (None, None, Some(of)) => {
            let at = match &given["at"] {
                Value::Null => None,
                at => Some(at.as_u64().ok_or_else(|| format!("{PAST_SESSIONS}: `at` must be a whole number."))?),
            };
            Ok(PastLook::Read { of: SessionId(of.trim_start_matches('@').to_owned()), at })
        }
        _ => {
            Err(format!("{PAST_SESSIONS} needs one of `query`, `failed` or `file`, to search, or `session`, to read."))
        }
    }
}

/// Whether nothing else is asked for beside `failed`.
fn alone(given: &Value) -> bool {
    ["query", "file", "session"].iter().all(|key| given[*key].as_str().is_none_or(|text| text.trim().is_empty()))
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
        let find = |seek| Ok(PastLook::Find { seek, project: Some("web".into()), since: None });
        let given = json!({ "query": " tide ", "failed": "", "file": "", "project": "web", "since": "" });
        assert_eq!(asked(&given), find(PastSeek::Said("tide".into())));
        assert_eq!(asked(&json!({ "file": "a.rs", "project": "web" })), find(PastSeek::Changed("a.rs".into())));
        for words in ["", "linker"] {
            let given = json!({ "failed": words, "project": "web" });
            assert_eq!(asked(&given), find(PastSeek::Failed(words.into())));
        }
        let read = PastLook::Read { of: SessionId("w-1".into()), at: Some(4) };
        assert_eq!(asked(&json!({ "session": "@w-1", "at": 4 })), Ok(read));
        assert!(asked(&json!({ "session": "w-1", "at": "four" })).unwrap_err().contains("`at`"));
        for wrong in [json!({}), json!({ "query": "tide", "session": "w-1" }), json!({ "query": "a", "file": "b" })] {
            assert!(asked(&wrong).unwrap_err().contains("one of"));
        }
    }
}
