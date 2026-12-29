//! Codex's sessions: one JSON-lines file each under `~/.codex/sessions/<year>/<month>/<day>`,
//! opening with a line saying what the session is, with the names Codex gave them in
//! `~/.codex/session_index.jsonl`.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::Result;
use serde_json::Value;

use super::{App, Past, SEARCH, Said, files_since, lines, person, reply, stamp, titled};

/// Whether Codex's own app started a session (its terminal, desktop app or an editor's
/// extension), as its `originator` says, and the person did, not a subagent of it.
fn own(meta: &Value) -> bool {
    let originator = meta["originator"].as_str().unwrap_or_default().to_ascii_lowercase();
    let subagent = meta["source"].is_object() || meta["thread_source"].as_str().is_some_and(|source| source != "user");
    originator.starts_with("codex") && !subagent
}

pub(super) fn found(home: &Path, since_ms: u64) -> Vec<Past> {
    let codex = home.join(".codex");
    let named = names(&codex.join("session_index.jsonl"));
    days(&codex.join("sessions"))
        .iter()
        .flat_map(|day| files_since(day, "jsonl", since_ms))
        .filter_map(|(file, touched_ms)| glance(&file, touched_ms, &named))
        .collect()
}

/// Each day's folder of sessions, as `<year>/<month>/<day>`.
fn days(sessions: &Path) -> Vec<PathBuf> {
    let within = |folder: &Path| -> Vec<PathBuf> {
        let Ok(listing) = fs::read_dir(folder) else { return Vec::new() };
        listing.flatten().map(|entry| entry.path()).filter(|path| path.is_dir()).collect()
    };
    within(sessions).iter().flat_map(|year| within(year)).flat_map(|month| within(&month)).collect()
}

/// The name Codex gave each session, by its id.
fn names(index: &Path) -> HashMap<String, String> {
    let mut named = HashMap::new();
    lines(index, usize::MAX, |line, _| {
        if let (Some(id), Some(name)) = (line["id"].as_str(), line["thread_name"].as_str()) {
            named.insert(id.to_owned(), name.to_owned());
        }
        false
    });
    named
}

fn glance(file: &Path, touched_ms: u64, named: &HashMap<String, String>) -> Option<Past> {
    let (mut meta, mut first) = (None::<Value>, None::<String>);
    let mut passed = false;
    lines(file, SEARCH, |line, _| {
        if line["type"] == "session_meta" {
            passed = !own(&line["payload"]);
            meta = Some(line["payload"].clone());
        } else if let Some(Said { item: icebow_proto::Item::Said { text, .. }, .. }) = said(line) {
            first = Some(text);
        }
        passed || first.is_some()
    });
    let meta = meta.filter(|_| !passed)?;
    let id = meta["id"].as_str()?.to_owned();
    let title = named.get(&id).cloned().or_else(|| first.as_deref().map(titled))?;
    let begun_ms = meta["timestamp"].as_str().and_then(crate::time::parse_rfc3339_ms).unwrap_or(touched_ms);
    Some(Past {
        app: App::Codex,
        id,
        folder: meta["cwd"].as_str()?.into(),
        title,
        begun_ms,
        touched_ms,
        file: file.to_owned(),
    })
}

pub(super) fn read(file: &Path) -> Result<Vec<Said>> {
    let lines = super::every(file, &["\"UserMessage\"", "\"AgentMessage\"", "\"user_message\"", "\"agent_message\""])?;
    Ok(lines.iter().filter_map(said).collect())
}

/// What a line says, when it is the person's words or the agent's: as a finished item, or as
/// the message events older versions of Codex wrote.
pub(super) fn said(line: &Value) -> Option<Said> {
    if line["type"] != "event_msg" {
        return None;
    }
    let event = &line["payload"];
    let at = stamp(line);
    let text = |text: Option<&str>| text.map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned);
    match event["type"].as_str()? {
        "item_completed" => {
            let item = &event["item"];
            let blocks = item["content"].as_array()?;
            let joined: Vec<&str> = blocks.iter().filter_map(|block| block["text"].as_str()).collect();
            let joined = text(Some(&joined.join("\n\n")))?;
            match item["type"].as_str()? {
                "UserMessage" => Some(person(at, joined)),
                "AgentMessage" => Some(reply(at, joined)),
                _ => None,
            }
        }
        "user_message" => Some(person(at, text(event["message"].as_str())?)),
        "agent_message" => Some(reply(at, text(event["message"].as_str())?)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::Item;
    use serde_json::json;

    use super::*;

    fn home() -> PathBuf {
        let home = std::env::temp_dir().join(format!("icebow-codex-history-{}", getrandom::u64().unwrap()));
        fs::create_dir_all(home.join(".codex/sessions/2026/12/02")).unwrap();
        home
    }

    fn write(home: &Path, name: &str, lines: &[Value]) -> PathBuf {
        let file = home.join(".codex/sessions/2026/12/02").join(format!("{name}.jsonl"));
        let text: Vec<String> = lines.iter().map(Value::to_string).collect();
        fs::write(&file, text.join("\n") + "\n").unwrap();
        file
    }

    fn meta(id: &str, originator: &str, source: Value) -> Value {
        json!({ "type": "session_meta", "timestamp": "2026-12-02T09:00:00.000Z", "payload": {
            "id": id, "cwd": "/code/web", "originator": originator, "source": source,
            "timestamp": "2026-12-02T09:00:00.000Z" } })
    }

    fn item(kind: &str, text: &str) -> Value {
        json!({ "type": "event_msg", "timestamp": "2026-12-02T09:00:01.000Z", "payload": {
            "type": "item_completed", "item": { "type": kind, "content": [{ "type": "text", "text": text }] } } })
    }

    #[test]
    fn codexs_own_sessions_are_found_and_those_of_other_programs_and_subagents_are_not() {
        let home = home();
        write(&home, "tui", &[meta("t1", "codex-tui", json!("vscode")), item("UserMessage", "Fix the recipe scan")]);
        write(&home, "icebow", &[meta("g1", "icebow", json!("vscode")), item("UserMessage", "hi")]);
        write(
            &home,
            "guard",
            &[meta("s1", "Codex Desktop", json!({ "subagent": "guardian" })), item("UserMessage", "judge")],
        );
        fs::write(
            home.join(".codex/session_index.jsonl"),
            json!({ "id": "t1", "thread_name": "Recipe scan" }).to_string(),
        )
        .unwrap();
        let found = found(&home, 0);
        assert_eq!(
            found.iter().map(|p| (p.id.as_str(), p.title.as_str())).collect::<Vec<_>>(),
            [("t1", "Recipe scan")]
        );
        assert_eq!(found[0].folder, Path::new("/code/web"));
        assert_eq!(found[0].app.agent(), "codex-acp");
    }

    #[test]
    fn reading_takes_finished_messages_and_older_message_events() {
        let home = home();
        let file = write(
            &home,
            "tui",
            &[
                meta("t1", "codex_cli_rs", json!("cli")),
                item("UserMessage", "Fix it"),
                item("CommandExecution", "ls"),
                item("AgentMessage", "Fixed."),
                json!({ "type": "event_msg", "payload": { "type": "user_message", "message": "Thanks" } }),
            ],
        );
        let said: Vec<String> = read(&file)
            .unwrap()
            .into_iter()
            .map(|said| match said.item {
                Item::Said { text, .. } => format!("person: {text}"),
                Item::Message { text, .. } => format!("agent: {text}"),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(said, ["person: Fix it", "agent: Fixed.", "person: Thanks"]);
    }
}
