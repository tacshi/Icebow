//! What Grok Build tells of its subagents beside ACP, said as the `async_task_*` updates other
//! agents tell of theirs with. A subagent's id is also the id of the session it works in.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::told::Told;

/// How Grok Build tells of a session what ACP has no words for.
const NOTIFIES: &str = "_x.ai/session_notification";

pub(super) struct Subagents {
    /// Where the session works, which paths are told from.
    folder: PathBuf,
}

impl Subagents {
    pub(super) fn new(folder: &Path) -> Self {
        Self { folder: folder.to_owned() }
    }

    /// What there is to hear in place of `update`, told in the session of the subagent `of`: no more than
    /// its progress, since Grok Build says itself when one starts and ends.
    pub(super) fn hear(&self, of: &str, update: &Value) -> Option<Vec<Told>> {
        let progress = subagent_progress(of, update, &self.folder);
        Some(progress.map(|progress| Told::new(None, progress)).into_iter().collect())
    }

    /// What there is to hear when `method` tells `params` in the agent's own session.
    pub(super) fn beside(&self, method: &str, params: &Value) -> Vec<Told> {
        let told = subagent_update(&params["update"]).filter(|_| method == NOTIFIES);
        told.map(|update| Told::new(None, update)).into_iter().collect()
    }
}

/// What `update`, a notification of the session that started a subagent, says of that subagent.
fn subagent_update(update: &Value) -> Option<Value> {
    let id = update["subagent_id"].as_str()?;
    match update["sessionUpdate"].as_str()? {
        "subagent_spawned" => Some(json!({
            "sessionUpdate": "async_task_spawned",
            "asyncTaskId": id,
            "taskType": "subagent",
            "name": update["description"],
        })),
        "subagent_finished" => {
            let state = match update["status"].as_str() {
                Some("failed") => "failed",
                Some("cancelled") => "stopped",
                _ => "completed",
            };
            Some(json!({
                "sessionUpdate": "async_task_state_update",
                "asyncTaskId": id,
                "taskType": "subagent",
                "state": state,
                "summary": update["output"],
            }))
        }
        _ => None,
    }
}

/// What the subagent working in the session `id` does now, as `update` of that session tells it,
/// with paths as they are from `folder`.
fn subagent_progress(id: &str, update: &Value, folder: &Path) -> Option<Value> {
    let title = update["title"].as_str().map(str::trim).filter(|title| !title.is_empty())?;
    // A call is announced by its tool's name, and titled once Grok Build has read its input.
    if !update["toolCallId"].is_string() || update["_meta"]["x.ai/tool"]["name"] == title {
        return None;
    }
    let folder = format!("{}{}", folder.display(), std::path::MAIN_SEPARATOR);
    let doing = title.replace('`', "").replace(&folder, "");
    Some(json!({ "sessionUpdate": "async_task_progress", "asyncTaskId": id, "description": doing }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn how_a_subagent_ended_is_kept_and_what_else_is_told_of_it_is_nothing_new() {
        let ended = |status: &str| {
            let update = json!({ "sessionUpdate": "subagent_finished", "subagent_id": "a", "status": status });
            subagent_update(&update).unwrap()["state"].clone()
        };
        assert_eq!([ended("completed"), ended("failed"), ended("cancelled")], ["completed", "failed", "stopped"]);
        assert_eq!(subagent_update(&json!({ "sessionUpdate": "subagent_progress", "subagent_id": "a" })), None);
        assert_eq!(subagent_update(&json!({ "sessionUpdate": "turn_completed" })), None);
    }

    #[test]
    fn a_subagents_progress_is_its_calls_by_their_titles() {
        let folder = Path::new("work").join("tides");
        let call = |title: &str| {
            let tool = json!({ "x.ai/tool": { "name": "read_file" } });
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c", "title": title, "_meta": tool })
        };
        let doing =
            |update: &Value| subagent_progress("a", update, &folder).map(|progress| progress["description"].clone());
        let path = folder.join("moon.rs");
        assert_eq!(doing(&call(&format!("Read `{}`", path.display()))), Some(json!("Read moon.rs")));
        assert_eq!(doing(&call("read_file")), None);
        assert_eq!(doing(&json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c" })), None);
        assert_eq!(doing(&json!({ "sessionUpdate": "agent_message_chunk", "content": {} })), None);
    }
}
