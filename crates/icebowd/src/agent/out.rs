//! When an agent cannot work on this computer at all, as against failing at the work: it asks to be
//! signed in, or its account turns the work down, its usage spent or its billing stopping it. A
//! session it stops so waits for it, and goes on once it can work again.

use serde_json::Value;

/// ACP's code for an agent that must be signed in before it does what was asked. Claude Code
/// answers with it too when the account it is signed in with no longer covers it, as once its plan
/// has ended.
const SIGNED_OUT: i64 = -32000;
/// ACP v2's code for an agent whose account quota is exhausted.
const QUOTA_EXCEEDED: i64 = -32003;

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

/// Parses a reset timestamp from either a Unix number (seconds or milliseconds) or an RFC 3339 string.
pub(super) fn reset_ms(value: &Value) -> Option<u64> {
    if let Some(at) = value.as_f64().filter(|at| at.is_finite() && *at > 0.0) {
        return Some(ms(at));
    }
    value.as_str().and_then(crate::time::parse_rfc3339_ms).filter(|at| *at > 0)
}

fn is_spent_text(said: &str) -> bool {
    SPENT.iter().any(|spent| said.starts_with(spent)) || icebow_proto::session_error::is_quota_exhausted_text(said)
}

/// What keeps the agent from working, by the error it answered with, and the words it gave.
pub(crate) fn of(error: &Value) -> (Option<Out>, String) {
    let message = error["message"].as_str().unwrap_or("it gave no reason").trim();
    let said = message.strip_prefix("Internal error: ").unwrap_or(message).trim().to_owned();
    let code = error["code"].as_i64();
    if code == Some(SIGNED_OUT) {
        return (Some(Out::Refused), said);
    }
    let data = &error["data"];
    let resets = reset_ms(&data["resetsAt"]).or_else(|| reset_ms(&data["rateLimit"]["resetsAt"]));
    if code == Some(QUOTA_EXCEEDED) {
        return (Some(resets.map_or_else(|| spent(&said), |until_ms| Out::Spent { until_ms })), said);
    }
    let out = match data["errorKind"].as_str() {
        Some("billing_error" | "account_on_hold") => Some(Out::Spent { until_ms: 0 }),
        Some("rate_limit") if resets.is_some() => Some(Out::Spent { until_ms: resets.unwrap_or_default() }),
        _ if is_spent_text(&said) => Some(resets.map_or_else(|| spent(&said), |until_ms| Out::Spent { until_ms })),
        _ => None,
    };
    (out, said)
}

/// Recognizes an ACP `notice` update that reports an exhausted account quota (for instance,
/// `claude-agent-acp` v2 reporting a synthetic `"You've hit your 5-hour limit..."` API error as
/// an error notice right before returning an idle `end_turn`).
pub(super) fn of_notice(update: &Value, rejected_reset_ms: Option<u64>) -> Option<(Out, String)> {
    if update["sessionUpdate"] != "notice" {
        return None;
    }
    let is_error = update["severity"].as_str() == Some("error");
    if !is_error && rejected_reset_ms.is_none() {
        return None;
    }
    let field = |key: &str| update[key].as_str().map(str::trim).filter(|text| !text.is_empty());
    let title = field("title");
    let description = field("description");
    let said = match (title, description) {
        (Some(t), Some(d)) if is_spent_text(d) && !is_spent_text(t) => d.to_owned(),
        (Some(t), Some(d)) if is_spent_text(t) => format!("{}: {d}", t.trim_end_matches(':')),
        (Some(t), Some(d)) => {
            let combined = format!("{}: {d}", t.trim_end_matches(':'));
            if is_spent_text(&combined) { combined } else { return None }
        }
        (Some(t), None) | (None, Some(t)) if is_spent_text(t) => t.to_owned(),
        _ => return None,
    };
    let out = match rejected_reset_ms.filter(|&at| at > 0) {
        Some(until_ms) => Out::Spent { until_ms },
        None => spent(&said),
    };
    Some((out, said))
}

/// Whether `text` could still be a streaming prefix of a synthetic Claude quota banner.
pub(super) fn may_be_synthetic_message_prefix(text: &str) -> bool {
    let trimmed = text.trim_start();
    !trimmed.is_empty()
        && !trimmed.contains('\n')
        && trimmed.len() <= 240
        && SPENT.iter().any(|prefix| prefix.starts_with(trimmed) || trimmed.starts_with(prefix))
}

/// Recognizes a standalone single-line synthetic quota banner emitted as assistant prose
/// (`"You've hit your 5-hour limit..."`) without matching normal prose that discusses limits.
pub(super) fn of_synthetic_message(text: &str, rejected_reset_ms: Option<u64>) -> Option<(Out, String)> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.len() > 240 {
        return None;
    }
    if !SPENT.iter().any(|prefix| trimmed.starts_with(prefix)) {
        return None;
    }
    if rejected_reset_ms.is_none() && !icebow_proto::session_error::is_quota_exhausted_text(trimmed) {
        return None;
    }
    let out = match rejected_reset_ms.filter(|&at| at > 0) {
        Some(until_ms) => Out::Spent { until_ms },
        None => spent(trimmed),
    };
    Some((out, trimmed.to_owned()))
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

        // ACP v2 `-32003` (Quota exceeded) carries RFC 3339 `data.resetsAt` (preferring the
        // latest exceeded meter over `data.rateLimit.resetsAt`).
        let v2_quota = json!({
            "code": -32003,
            "message": "Quota exceeded",
            "data": {
                "poolId": "plan",
                "meterId": "seven_day",
                "resetsAt": "2026-12-24T10:20:00.000Z",
                "errorKind": "rate_limit",
                "rateLimit": { "status": "rejected", "resetsAt": 1_798_100_000 }
            }
        });
        assert_eq!(
            of(&v2_quota),
            (
                Some(Out::Spent { until_ms: crate::time::parse_rfc3339_ms("2026-12-24T10:20:00.000Z").unwrap() }),
                "Quota exceeded".to_owned()
            )
        );
    }

    #[test]
    fn quota_notice_and_synthetic_message_detection_ignores_warnings_and_prose() {
        let limit_notice = json!({
            "sessionUpdate": "notice",
            "severity": "error",
            "title": "You've hit your 5-hour limit · resets 11:20pm (Pacific/Auckland)"
        });
        assert_eq!(
            of_notice(&limit_notice, Some(1_798_107_600_000)),
            Some((
                Out::Spent { until_ms: 1_798_107_600_000 },
                "You've hit your 5-hour limit · resets 11:20pm (Pacific/Auckland)".to_owned()
            ))
        );

        let wrapped_notice = json!({
            "sessionUpdate": "notice",
            "severity": "error",
            "title": "Claude reported an API error",
            "description": "You've hit your 5-hour limit · resets 11:20pm (Pacific/Auckland)"
        });
        assert_eq!(
            of_notice(&wrapped_notice, None),
            Some((
                Out::Spent { until_ms: 0 },
                "You've hit your 5-hour limit · resets 11:20pm (Pacific/Auckland)".into()
            ))
        );

        let approaching_warning = json!({
            "sessionUpdate": "notice",
            "severity": "warning",
            "title": "Approaching your 5-hour limit (85% used)"
        });
        assert_eq!(of_notice(&approaching_warning, None), None, "non-error warnings must not pause the session");

        assert_eq!(
            of_synthetic_message(
                "You've hit your 5-hour limit · resets 11:20pm (Pacific/Auckland)",
                Some(1_798_107_600_000)
            ),
            Some((
                Out::Spent { until_ms: 1_798_107_600_000 },
                "You've hit your 5-hour limit · resets 11:20pm (Pacific/Auckland)".to_owned()
            ))
        );
        assert_eq!(of_synthetic_message("You've hit your stride on this refactor!", None), None);
        assert_eq!(of_synthetic_message("You've hit your 5-hour limit.\nLet me explain what happened.", None), None);
        assert!(may_be_synthetic_message_prefix("You've hit "));
        assert!(!may_be_synthetic_message_prefix("Done via v2."));
    }
}
