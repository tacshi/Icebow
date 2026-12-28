//! The `list_schedules` and `manage_schedule` tools: work a computer begins by itself at set times.

use std::{path::Path, time::Duration};

use icebow_proto::{Call, ScheduleAct, SessionId};
use serde_json::{Value, json};

use super::format::words;

pub(super) const LIST_SCHEDULES: &str = "list_schedules";
pub(super) const MANAGE_SCHEDULE: &str = "manage_schedule";

/// How long the person is asked, unless told otherwise, in seconds.
const USUAL_WAIT: u64 = 50;
const LONGEST_WAIT: u64 = 600;
/// How long reaching another computer and changing it may take besides, in seconds.
const REACHING: u64 = 120;

pub(super) fn schemas() -> [Value; 2] {
    let computer = json!({
        "type": "string",
        "description": "Computer name from list_computers; omit for this computer."
    });
    let list = json!({
        "name": LIST_SCHEDULES,
        "description": "Lists the schedules of a computer (Settings \u{2192} Schedules): work Icebow begins there by \
                        itself, each time in a new session. Says when each runs next and how it went last. Pass \
                        `id` to read the whole request of one.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "computer": computer,
                "id": { "type": "string", "description": "Schedule id; omit for all." }
            }
        }
    });
    let manage = json!({
        "name": MANAGE_SCHEDULE,
        "description": "Creates, updates (or pauses), removes, or starts now a schedule that begins a new session at \
                        set times. Use only when the person wants recurring work; they are asked to allow each \
                        change. For a one-time wait use watch_background instead.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["create", "update", "remove", "start"],
                    "description": "\"create\" needs `request` and `time`; the others need `id`. \"update\" changes only what you pass; \"start\" begins its session now, besides its times."
                },
                "id": { "type": "string", "description": "Schedule id from list_schedules." },
                "computer": computer,
                "request": {
                    "type": "string",
                    "description": "Full task instructions for each session; it sees none of this chat."
                },
                "time": {
                    "type": "string",
                    "description": "\"HH:MM\" (24-hour) for once a day, or \":MM\" for every hour at that minute, by that computer's clock."
                },
                "days": {
                    "type": "array",
                    "items": { "type": "string", "enum": ["mon", "tue", "wed", "thu", "fri", "sat", "sun"] },
                    "description": "Days it runs on; omit when creating, or pass [], for every day."
                },
                "project": {
                    "type": "string",
                    "description": "Name or path of a project on that computer (see list_computers) to work in; omit when creating, or pass \"\", for none."
                },
                "worktree": {
                    "type": "string",
                    "enum": ["share", "new"],
                    "description": "\"share\" (default) works directly in the project; \"new\" gives each session an isolated git worktree and branch from the trunk."
                },
                "agent": {
                    "type": "string",
                    "description": "Provider name/ID from list_agents; omit when creating, or pass \"\", for that computer's default."
                },
                "paused": { "type": "boolean", "description": "true keeps it without running it; false resumes it." },
                "seconds": {
                    "type": "integer",
                    "description": "How long to wait for the person's answer (default 50, max 600); keep under your tool timeout."
                }
            },
            "required": ["action"]
        }
    });
    [list, manage]
}

fn computer(given: &Value) -> String {
    given["computer"].as_str().unwrap_or_default().trim().to_owned()
}

pub(super) fn list(home: &Path, given: &Value) -> Result<String, String> {
    let id = given["id"].as_str().map(str::trim).filter(|id| !id.is_empty()).map(str::to_owned);
    icebow_client::ask_once(home, Call::ListSchedules { computer: computer(given), id }).map(words)
}

fn asked(given: &Value) -> Result<ScheduleAct, String> {
    serde_json::from_value(given.clone()).map_err(|why| format!("{MANAGE_SCHEDULE}: {why}."))
}

pub(super) fn manage(home: &Path, session: &SessionId, given: &Value) -> Result<String, String> {
    let act = asked(given)?;
    let wait = given["seconds"].as_u64().filter(|wait| *wait > 0).unwrap_or(USUAL_WAIT).min(LONGEST_WAIT);
    let call = Call::ActOnSchedule { session: session.clone(), computer: computer(given), act, wait };
    icebow_client::ask_once_with_timeout(home, call, Duration::from_secs(wait + REACHING)).map(words)
}

#[cfg(test)]
mod tests {
    use icebow_proto::ScheduleWords;

    use super::*;

    #[test]
    fn arguments_become_one_act_and_say_what_is_missing() {
        let given =
            json!({ "action": "create", "computer": "Studio", "request": "Look", "time": "09:30", "seconds": 5 });
        let words =
            ScheduleWords { request: Some("Look".into()), time: Some("09:30".into()), ..ScheduleWords::default() };
        assert_eq!(asked(&given), Ok(ScheduleAct::Create(words)));
        let pause = json!({ "action": "update", "id": "a1", "paused": true, "agent": null });
        let words = ScheduleWords { paused: Some(true), ..ScheduleWords::default() };
        assert_eq!(asked(&pause), Ok(ScheduleAct::Update { id: "a1".into(), words }));
        assert_eq!(asked(&json!({ "action": "start", "id": "a1" })), Ok(ScheduleAct::Start { id: "a1".into() }));
        assert!(asked(&json!({ "action": "remove" })).unwrap_err().contains("`id`"));
        assert!(asked(&json!({ "action": "stop", "id": "a1" })).unwrap_err().contains("`stop`"));
        assert!(asked(&json!({})).unwrap_err().contains("`action`"));
    }
}
