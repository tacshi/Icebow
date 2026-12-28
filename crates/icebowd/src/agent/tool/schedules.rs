//! The `list_schedules`, `manage_schedule`, and `schedule_status` tools: work a computer begins
//! by itself at set times.

use std::{path::Path, time::Duration};

use icebow_proto::{Call, ScheduleAct, SessionId};
use serde_json::{Value, json};

use super::format::words;

pub(super) const LIST_SCHEDULES: &str = "list_schedules";
pub(super) const MANAGE_SCHEDULE: &str = "manage_schedule";
pub(super) const SCHEDULE_STATUS: &str = "schedule_status";

/// How long the person is asked, unless told otherwise, in seconds.
const USUAL_WAIT: u64 = 50;
const LONGEST_WAIT: u64 = 600;
/// How long reaching another computer and changing it may take besides, in seconds.
const REACHING: u64 = 120;

pub(super) fn schemas() -> [Value; 3] {
    let computer = json!({
        "type": "string",
        "description": "Computer name from list_computers; omit for this computer."
    });
    let list = json!({
        "name": LIST_SCHEDULES,
        "description": "Lists a computer's schedules: sessions Icebow begins there by itself at set times, when each \
                        is next, and how it went last.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "computer": computer,
                "id": { "type": "string", "description": "Only this one, with its whole request." }
            }
        }
    });
    let manage = json!({
        "name": MANAGE_SCHEDULE,
        "description": "Creates, updates, pauses, removes or starts a schedule. The person approves each change; use \
                        watch_background for one-off waits.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["create", "update", "remove", "start"],
                    "description": "create needs request + time/once; others need id."
                },
                "id": { "type": "string" },
                "computer": { "type": "string", "description": "From list_computers; omit for here." },
                "title": { "type": "string", "description": "Short name; \"\" clears." },
                "request": { "type": "string", "description": "Full prompt; each session sees none of this chat." },
                "time": { "type": "string", "description": "\"HH:MM\" daily or \":MM\" hourly." },
                "once": { "type": "string", "description": "Local \"YYYY-MM-DD HH:MM\"." },
                "every_hours": { "type": "integer", "description": "Step 2-12; 1 resets." },
                "between": { "type": "string", "description": "\"HH:00-HH:00\"; \"\" clears." },
                "days": {
                    "type": "array",
                    "items": { "type": "string", "enum": ["mon", "tue", "wed", "thu", "fri", "sat", "sun"] }
                },
                "project": { "type": "string", "description": "Name/path; \"\" clears." },
                "worktree": { "type": "string", "enum": ["share", "new"] },
                "agent": { "type": "string", "description": "Provider; \"\" is default." },
                "model": { "type": "string" },
                "effort": { "type": "string" },
                "only_if": { "type": "string", "enum": ["always", "new_commits", "command"] },
                "gate_command": { "type": "string", "description": "Shell check: 0 run, 1 skip." },
                "on_ac_power": { "type": "boolean" },
                "skip_if_late_mins": { "type": "integer", "description": "1-1440; 0 runs." },
                "on_overlap": { "type": "string", "enum": ["skip", "cancel_previous"] },
                "max_mins": { "type": "integer", "description": "1-1440; 0 clears." },
                "quiet_when_clear": { "type": "boolean" },
                "memory": { "type": "string", "enum": ["fresh", "last_summary"] },
                "paused": { "type": "boolean" },
                "seconds": { "type": "integer" }
            },
            "required": ["action"]
        }
    });
    let status = json!({
        "name": SCHEDULE_STATUS,
        "description": "Reports whether this scheduled run needs attention. Call with quiet:true before finishing \
                        when all is clear to archive quietly.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "quiet": { "type": "boolean", "description": "true if all clear; false otherwise." },
                "summary": { "type": "string", "description": "One-sentence summary." }
            },
            "required": ["quiet"]
        }
    });
    [list, manage, status]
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

pub(super) fn status(home: &Path, session: &SessionId, given: &Value) -> Result<String, String> {
    let quiet = given["quiet"]
        .as_bool()
        .ok_or_else(|| format!("{SCHEDULE_STATUS} needs `quiet` as a boolean (true or false)."))?;
    let summary = given["summary"].as_str().unwrap_or_default().trim().to_owned();
    let call = Call::ReportScheduleOutcome { session: session.clone(), quiet, summary };
    let answer = icebow_client::ask_once(home, call)?;
    if answer["recorded"].as_bool() == Some(true) {
        if quiet {
            Ok("Recorded as all clear. When this turn finishes, Icebow will skip notifications and archive the session quietly if quiet-when-clear is enabled.".to_owned())
        } else {
            Ok("Recorded as needing attention. Icebow will notify as usual when this turn finishes.".to_owned())
        }
    } else {
        Ok("This session is not an active scheduled run; nothing was recorded.".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::ScheduleWords;

    use super::*;

    #[test]
    fn arguments_become_one_act_and_say_what_is_missing() {
        let given = json!({
            "action": "create", "computer": "Studio", "title": "Morning check",
            "request": "Look", "time": ":30", "every_hours": 3, "between": "09:00-18:00",
            "agent": "Wren", "model": "opus", "effort": "high", "skip_if_late_mins": 30,
            "quiet_when_clear": true, "memory": "last_summary", "seconds": 5
        });
        let words = ScheduleWords {
            title: Some("Morning check".into()),
            request: Some("Look".into()),
            time: Some(":30".into()),
            every_hours: Some(3),
            between: Some("09:00-18:00".into()),
            agent: Some("Wren".into()),
            model: Some("opus".into()),
            effort: Some("high".into()),
            skip_if_late_mins: Some(30),
            quiet_when_clear: Some(true),
            memory: Some("last_summary".into()),
            ..ScheduleWords::default()
        };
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
