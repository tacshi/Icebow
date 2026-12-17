//! When an agent cannot work on this computer at all, as against failing at the work: it asks to be
//! signed in, or its account turns the work down, its usage spent or its billing stopping it. A
//! session it stops so waits for it, and goes on once it can work again.

use serde_json::Value;

/// ACP's code for an agent that must be signed in before it does what was asked. Claude Code
/// answers with it too when the account it is signed in with no longer covers it, as once its plan
/// has ended.
const SIGNED_OUT: i64 = -32000;

/// How Claude Code begins what it says when the account's usage is spent.
const SPENT: [&str; 8] = [
    "You've hit your",
    "You've reached your",
    "You're out of usage credits",
    "You're out of extra usage",
    "Your org is out of usage",
    "Your seat type doesn't include",
    "Your usage allocation has been disabled",
    "Your group's usage limit is set to $0",
];

/// What keeps an agent from working.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Out {
    /// It asks to be signed in: it is signed out, or the account it is signed in with no longer
    /// covers it.
    Refused,
    /// Its account has no usage left, or its billing stops it: until `until_ms` when it said, else
    /// 0.
    Spent { until_ms: u64 },
}

/// What keeps the agent from working, by the error it answered with, and the words it gave.
pub(crate) fn of(error: &Value) -> (Option<Out>, String) {
    let message = error["message"].as_str().unwrap_or("it gave no reason").trim();
    let said = message.strip_prefix("Internal error: ").unwrap_or(message).trim().to_owned();
    if error["code"].as_i64() == Some(SIGNED_OUT) {
        return (Some(Out::Refused), said);
    }
    let data = &error["data"];
    let resets = data["rateLimit"]["resetsAt"].as_f64().filter(|at| *at > 0.0);
    let out = match data["errorKind"].as_str() {
        Some("billing_error" | "account_on_hold") => Some(Out::Spent { until_ms: 0 }),
        Some("rate_limit") if resets.is_some() => Some(Out::Spent { until_ms: ms(resets.unwrap_or_default()) }),
        _ if SPENT.iter().any(|spent| said.starts_with(spent))
            || icebow_proto::session_error::is_quota_exhausted_text(&said) =>
        {
            Some(resets.map_or_else(|| spent(&said), |at| Out::Spent { until_ms: ms(at) }))
        }
        _ => None,
    };
    (out, said)
}

/// Spent usage, until the reset the agent's words name, if any.
pub(super) fn spent(said: &str) -> Out {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |at| at.as_millis() as u64);
    let until_ms = icebow_proto::session_error::named_wait_ms(said).map_or(0, |wait| now.saturating_add(wait));
    Out::Spent { until_ms }
}

/// A time an agent gave in seconds, or already in milliseconds, in milliseconds.
fn ms(at: f64) -> u64 {
    if at < 1e11 { (at * 1000.0) as u64 } else { at as u64 }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_agent_is_out_when_it_asks_to_be_signed_in_or_its_usage_is_spent_and_not_when_the_work_fails() {
        let refused = of(&json!({ "code": -32000, "message": "Authentication required" }));
        assert_eq!(refused, (Some(Out::Refused), "Authentication required".to_owned()));
        let billing = json!({ "code": -32603, "message": "Internal error: Credit balance is too low",
            "data": { "errorKind": "billing_error" } });
        assert_eq!(of(&billing), (Some(Out::Spent { until_ms: 0 }), "Credit balance is too low".to_owned()));
        let limited = json!({ "code": -32603, "message": "Internal error: You've hit your session limit",
            "data": { "errorKind": "rate_limit", "rateLimit": { "status": "rejected", "resetsAt": 1_800_000_000 } } });
        assert_eq!(of(&limited).0, Some(Out::Spent { until_ms: 1_800_000_000_000 }));
        let spent = json!({ "code": -32603, "message": "Internal error: You're out of extra usage · resets 3pm" });
        assert_eq!(of(&spent).0, Some(Out::Spent { until_ms: 0 }));
        let busy =
            json!({ "code": -32603, "message": "Internal error: Overloaded", "data": { "errorKind": "rate_limit" } });
        assert_eq!(of(&busy).0, None, "a passing rate limit with no reset is the agent's own to retry");
        let agy_quota = json!({
            "code": -32603,
            "message": "RESOURCE_EXHAUSTED: You have exhausted your capacity on this model. Your quota will reset after 4h."
        });
        assert!(matches!(of(&agy_quota).0, Some(Out::Spent { until_ms }) if until_ms > 0), "its reset is kept");
        let passing = json!({ "code": -32603, "message": "You exceeded your current quota. Please retry in 12s." });
        assert_eq!(of(&passing).0, None, "a limit that passes in seconds is retried");
        assert_eq!(of(&json!({ "code": -32603, "message": "Boom" })), (None, "Boom".to_owned()));
    }
}
