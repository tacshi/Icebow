//! The `move_session` tool: a team's lead has a teammate go on at another computer.

use icebow_proto::{Call, SessionId};
use serde_json::{Value, json};

use super::{calls::ToolCall, format::words};

pub(super) const MOVE_SESSION: &str = "move_session";

/// How long the agent waits for it, unless told otherwise and at most, in seconds.
const USUAL_WAIT: u64 = 50;
const LONGEST_WAIT: u64 = 120;
/// What the host has of that at most is this much less, for its answer to be here in time.
const ANSWERS: u64 = 5;

pub(super) fn schema() -> Value {
    json!({
        "name": MOVE_SESSION,
        "description": "Moves a teammate of the team you lead to another paired computer, with its work and its id. \
                        May ask the person.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "session": { "type": "string" },
                "computer": { "type": "string", "description": "From list_computers, or \"here\"." },
                "agent": { "type": "string", "description": "Another agent to go on with." },
                "now": { "type": "boolean", "description": "Stops its turn instead of waiting for its end." },
                "left_out": { "type": "boolean", "description": "Brings git-ignored files as .env.local too." },
                "seconds": { "type": "integer", "description": "Max wait (default 50, max 120)." }
            },
            "required": ["session", "computer"]
        }
    })
}

fn asked(session: &SessionId, given: &Value) -> Result<(Call, u64), String> {
    let text = |key: &str| given[key].as_str().map(str::trim).filter(|value| !value.is_empty());
    let needs = |key: &str| text(key).ok_or_else(|| format!("{MOVE_SESSION} needs `{key}`."));
    let wait = given["seconds"].as_u64().filter(|wait| *wait > 0).unwrap_or(USUAL_WAIT).min(LONGEST_WAIT - ANSWERS);
    let call = Call::MoveMember {
        session: session.clone(),
        member: SessionId(needs("session")?.trim_start_matches('@').to_owned()),
        computer: needs("computer")?.to_owned(),
        agent: text("agent").map(str::to_owned),
        now: given["now"].as_bool().unwrap_or_default(),
        left_out: given["left_out"].as_bool().unwrap_or_default(),
        wait,
    };
    Ok((call, wait))
}

pub(super) fn act(host: &ToolCall, session: &SessionId, given: &Value) -> Result<String, String> {
    let (call, wait) = asked(session, given)?;
    host.ask_waiting(call, wait).map(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_move_needs_a_teammate_and_a_computer_and_waits_within_bounds() {
        let lead = SessionId("w-lead".into());
        let given = json!({ "session": "@w-mate", "computer": " ROCKYPC ", "now": true, "seconds": 900 });
        let (call, wait) = asked(&lead, &given).unwrap();
        let Call::MoveMember { session, member, computer, agent, now, left_out, wait: told } = call else {
            panic!("it moves a teammate")
        };
        assert_eq!((session, member), (lead.clone(), SessionId("w-mate".into())));
        assert_eq!((computer.as_str(), agent, now, left_out), ("ROCKYPC", None, true, false));
        assert_eq!((wait, told), (115, 115), "the answer is there within the 120 seconds it says");
        let (_, wait) = asked(&lead, &json!({ "session": "w-mate", "computer": "here" })).unwrap();
        assert_eq!(wait, USUAL_WAIT);
        assert!(asked(&lead, &json!({ "computer": "ROCKYPC" })).unwrap_err().contains("`session`"));
        assert!(asked(&lead, &json!({ "session": "w-mate", "computer": " " })).unwrap_err().contains("`computer`"));
    }
}
