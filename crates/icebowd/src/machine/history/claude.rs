//! Claude Code's sessions: one JSON-lines file each, in a folder of `~/.claude/projects` named
//! after where it worked, the file named by the session's id.

use std::path::Path;

use anyhow::Result;
use serde_json::Value;

use super::{App, GLANCE, Past, SEARCH, Said, files_since, lines, person, reply, stamp, titled};

/// Where a session was started from, when it is the person's own: Claude Code in a terminal, its
/// desktop app or an editor's extension. Programs built on Claude's SDK (Icebow among them) say
/// `sdk-…`.
fn own(entrypoint: &str) -> bool {
    !entrypoint.is_empty() && !entrypoint.starts_with("sdk")
}

pub(super) fn found(home: &Path, since_ms: u64) -> Vec<Past> {
    let Ok(projects) = std::fs::read_dir(home.join(".claude/projects")) else { return Vec::new() };
    projects
        .flatten()
        .flat_map(|project| files_since(&project.path(), "jsonl", since_ms))
        .filter_map(|(file, touched_ms)| glance(&file, touched_ms))
        .collect()
}

/// What a session's file says of it near its start: where it worked, who started it, the
/// person's first words and the title Claude gave it.
fn glance(file: &Path, touched_ms: u64) -> Option<Past> {
    let id = file.file_stem()?.to_str()?.to_owned();
    let (mut title, mut first, mut folder, mut entrypoint, mut begun_ms) = (None, None, None, None, 0);
    lines(file, SEARCH, |line, read| {
        match line["type"].as_str() {
            Some("ai-title") => title = line["aiTitle"].as_str().map(str::to_owned),
            Some("summary") if title.is_none() => title = line["summary"].as_str().map(str::to_owned),
            Some("user") if first.is_none() && !aside(line) => {
                if let Some(words) = words(&line["message"]["content"]) {
                    first = Some(words);
                    folder = line["cwd"].as_str().map(str::to_owned);
                    entrypoint = line["entrypoint"].as_str().map(str::to_owned);
                    begun_ms = stamp(line);
                }
            }
            _ => {}
        }
        first.is_some() && (title.is_some() || read > GLANCE)
    });
    let first = first?;
    if !own(entrypoint.as_deref().unwrap_or_default()) {
        return None;
    }
    let title = title.filter(|title| !title.trim().is_empty()).unwrap_or_else(|| titled(&first));
    Some(Past {
        app: App::Claude,
        id,
        folder: folder?.into(),
        title,
        begun_ms: if begun_ms == 0 { touched_ms } else { begun_ms },
        touched_ms,
        file: file.to_owned(),
    })
}

pub(super) fn read(file: &Path) -> Result<Vec<Said>> {
    let lines = super::every(file, &["\"type\":\"user\"", "\"type\":\"assistant\""])?;
    Ok(lines.iter().filter_map(said).collect())
}

/// What a line says, when it is the person's words or the agent's.
pub(super) fn said(line: &Value) -> Option<Said> {
    if aside(line) {
        return None;
    }
    match line["type"].as_str()? {
        "user" => words(&line["message"]["content"]).map(|text| person(stamp(line), text)),
        "assistant" => replied(&line["message"]["content"]).map(|text| reply(stamp(line), text)),
        _ => None,
    }
}

/// Whether a line is outside the conversation: a subagent's, one Claude Code adds itself, or the
/// summary that carries a long session on.
fn aside(line: &Value) -> bool {
    [&line["isSidechain"], &line["isMeta"], &line["isCompactSummary"]].iter().any(|flag| flag.as_bool() == Some(true))
}

/// The person's own words in a message, if it holds any: not the result of a tool, nor a command
/// or notice Claude Code put there.
fn words(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            if blocks.iter().any(|block| block["type"] == "tool_result") {
                return None;
            }
            let texts: Vec<&str> =
                blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect();
            texts.join("\n\n")
        }
        _ => return None,
    };
    let text = text.trim();
    let added = [
        "<command-",
        "<local-command",
        "<system-reminder>",
        "<bash-",
        "<task-notification>",
        "Caveat:",
        "[Request interrupted",
    ];
    (!text.is_empty() && !added.iter().any(|mark| text.starts_with(mark))).then(|| text.to_owned())
}

/// The agent's words in a reply, without its thinking or the tools it called.
fn replied(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            let texts: Vec<&str> =
                blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect();
            texts.join("\n\n")
        }
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use icebow_proto::Item;
    use serde_json::json;

    use super::*;

    fn write(home: &Path, slug: &str, id: &str, lines: &[Value]) -> std::path::PathBuf {
        let folder = home.join(".claude/projects").join(slug);
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join(format!("{id}.jsonl"));
        let text: Vec<String> = lines.iter().map(Value::to_string).collect();
        fs::write(&file, text.join("\n") + "\n").unwrap();
        file
    }

    fn user(text: Value, entrypoint: &str) -> Value {
        json!({ "type": "user", "message": { "role": "user", "content": text }, "cwd": "/code/api",
                "entrypoint": entrypoint, "timestamp": "2026-12-01T10:00:00.000Z" })
    }

    fn assistant(blocks: Value) -> Value {
        json!({ "type": "assistant", "message": { "role": "assistant", "content": blocks },
                "timestamp": "2026-12-01T10:00:05.000Z" })
    }

    fn home() -> std::path::PathBuf {
        let home = std::env::temp_dir().join(format!("icebow-claude-history-{}", getrandom::u64().unwrap()));
        fs::create_dir_all(&home).unwrap();
        home
    }

    #[test]
    fn a_terminal_session_is_found_with_its_title_folder_and_id() {
        let home = home();
        write(
            &home,
            "-code-api",
            "abc",
            &[
                json!({ "type": "ai-title", "aiTitle": "Fix the flaky test" }),
                user(json!("<command-name>/model</command-name>"), "cli"),
                user(json!("Why does the auth test flake?"), "cli"),
            ],
        );
        let found = found(&home, 0);
        assert_eq!(found.len(), 1);
        let past = &found[0];
        assert_eq!((past.id.as_str(), past.title.as_str()), ("abc", "Fix the flaky test"));
        assert_eq!(past.folder, Path::new("/code/api"));
        assert_eq!(past.begun_ms, crate::time::parse_rfc3339_ms("2026-12-01T10:00:00.000Z").unwrap());
        assert_eq!(past.app.agent(), "claude-agent-acp");
    }

    #[test]
    fn sessions_programs_started_through_the_sdk_are_passed_over_and_a_title_comes_from_first_words() {
        let home = home();
        write(&home, "-code-api", "sdk", &[user(json!("Greet the user"), "sdk-ts")]);
        write(
            &home,
            "-code-api",
            "desk",
            &[user(json!([{ "type": "text", "text": "Add dark mode\nplease" }]), "claude-desktop")],
        );
        let found = found(&home, 0);
        assert_eq!(
            found.iter().map(|p| (p.id.as_str(), p.title.as_str())).collect::<Vec<_>>(),
            [("desk", "Add dark mode")]
        );
    }

    #[test]
    fn reading_keeps_the_persons_words_and_the_agents_replies_only() {
        let home = home();
        let file = write(
            &home,
            "-code-api",
            "abc",
            &[
                user(json!("Why does it flake?"), "cli"),
                assistant(json!([{ "type": "thinking", "thinking": "hm" }, { "type": "text", "text": "Let me look." },
                             { "type": "tool_use", "name": "Bash", "input": {} }])),
                user(json!([{ "type": "tool_result", "content": "ok" }]), "cli"),
                json!({ "type": "user", "isMeta": true, "message": { "content": "added" } }),
                json!({ "type": "assistant", "isSidechain": true, "message": { "content": [{ "type": "text", "text": "sub" }] } }),
                assistant(json!([{ "type": "text", "text": "A race in setup." }])),
            ],
        );
        let said: Vec<Item> = read(&file).unwrap().into_iter().map(|said| said.item).collect();
        let texts: Vec<String> = said
            .iter()
            .map(|item| match item {
                Item::Said { text, .. } => format!("person: {text}"),
                Item::Message { text, .. } => format!("agent: {text}"),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(texts, ["person: Why does it flake?", "agent: Let me look.", "agent: A race in setup."]);
    }
}
