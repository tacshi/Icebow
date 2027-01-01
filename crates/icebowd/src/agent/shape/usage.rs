//! What an agent reports of a session's use: what its context window holds, what it has cost, and
//! the tokens the agent and its subagents went through.

use icebow_proto::ContextUsage;
use serde_json::Value;

/// One report of an agent. What it leaves out stays as it was.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct UsageReport {
    /// The tokens its context window holds now.
    pub(crate) used: Option<u64>,
    /// `0` once it is not known any more, as in [`ContextUsage`].
    size: Option<u64>,
    cost: Option<Cost>,
    tokens: Option<Tokens>,
    at_ms: u64,
}

/// The cost of the whole session: empty once the agent takes back what it said.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Cost {
    micro: Option<u64>,
    currency: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tokens {
    /// All of the session: nothing once the agent takes back what it said.
    Total(Option<u64>),
    /// Those since the last report.
    More(u64),
}

impl UsageReport {
    /// What an ACP `usage_update` reports.
    pub(in crate::agent) fn updated(update: &Value, at_ms: u64) -> Option<Self> {
        (update["sessionUpdate"] == "usage_update").then(|| Self::read(update, at_ms))?
    }

    /// What the answer to a `session/prompt` or `session/compact` reports, when it says what the
    /// context window holds: most of them only count the tokens of that turn.
    pub(in crate::agent) fn answered(ended: &Value, at_ms: u64) -> Option<Self> {
        Self::read(&ended["usage"], at_ms).filter(|report| report.used.is_some())
    }

    /// The agent began a session anew, which has cost nothing yet.
    pub(in crate::agent) fn anew() -> Self {
        Self { cost: Some(Cost::default()), tokens: Some(Tokens::Total(None)), ..Self::default() }
    }

    fn read(said: &Value, at_ms: u64) -> Option<Self> {
        let count = |key: &str, or: &str| said[key].as_u64().or_else(|| said[or].as_u64());
        let taken_back = |key: &str| said.get(key).is_some_and(Value::is_null);
        let report = Self {
            used: count("used", "usedTokens"),
            size: count("size", "contextWindow").or_else(|| taken_back("size").then_some(0)),
            cost: if taken_back("cost") { Some(Cost::default()) } else { Cost::read(&said["cost"]) },
            tokens: total_of(said)
                .map(Some)
                .or_else(|| taken_back("cumulativeUsage").then_some(None))
                .map(Tokens::Total),
            at_ms,
        };
        (report != Self { at_ms, ..Self::default() }).then_some(report)
    }

    /// What is known of the session after this report, `kept` being what was before it: nothing
    /// until the agent says what its context window holds. Agents say it with every step, so a report
    /// of the same is no news.
    pub(crate) fn over(&self, kept: Option<ContextUsage>) -> Option<ContextUsage> {
        let mut now = kept.or_else(|| self.used.map(|_| ContextUsage::default()))?;
        if let Some(used) = self.used.filter(|used| *used != now.used || now.updated_ms == 0) {
            now.used = used;
            now.updated_ms = self.at_ms;
        }
        if let Some(size) = self.size {
            now.size = size;
        }
        if let Some(Cost { micro, currency }) = self.cost.clone() {
            now.cost_micro = micro;
            now.currency = currency;
        }
        match self.tokens {
            Some(Tokens::Total(total)) => now.tokens = total,
            Some(Tokens::More(more)) => now.tokens = Some(now.tokens.unwrap_or(0).saturating_add(more)),
            None => {}
        }
        Some(now)
    }
}

impl Cost {
    fn read(said: &Value) -> Option<Self> {
        let said = said.as_object()?;
        let micro = said
            .get("amount")
            .and_then(Value::as_f64)
            .filter(|amount| amount.is_finite() && *amount >= 0.0)
            .map(|amount| (amount * 1_000_000.0).round() as u64);
        let currency = said.get("currency").and_then(Value::as_str).map(str::trim).filter(|it| !it.is_empty());
        Some(Self { micro, currency: currency.map(str::to_owned) })
    }
}

fn total_of(said: &Value) -> Option<u64> {
    said["cumulativeUsage"]["totalTokens"].as_u64()
}

/// The tokens of the model calls an agent tells of one by one, its subagents' among them, for an
/// agent that never says how many the session took in all: one that does counts them itself.
#[derive(Debug, Default)]
pub(in crate::agent) struct CallTokens {
    says_total: bool,
    untold: u64,
}

impl CallTokens {
    /// For a session whose agent told `reports` as it was opened.
    pub(in crate::agent) fn after(reports: &[UsageReport]) -> Self {
        let says_total = reports.iter().any(|report| matches!(report.tokens, Some(Tokens::Total(Some(_)))));
        Self { says_total, untold: 0 }
    }

    /// Hears `update` in the session of a subagent, or in the agent's own.
    pub(in crate::agent) fn hear(&mut self, subagents: bool, update: &Value) {
        match update["sessionUpdate"].as_str() {
            Some("token_usage") if !self.says_total => {
                self.untold = self.untold.saturating_add(update["usage"]["totalTokens"].as_u64().unwrap_or(0));
            }
            // A subagent's total is of itself alone, and the agent's has it already.
            Some("usage_update") if !subagents && total_of(update).is_some() => {
                *self = Self { says_total: true, untold: 0 };
            }
            _ => {}
        }
    }

    /// The tokens heard of since this was last asked.
    pub(in crate::agent) fn report(&mut self) -> Option<UsageReport> {
        let more = std::mem::take(&mut self.untold);
        (more > 0).then(|| UsageReport { tokens: Some(Tokens::More(more)), ..UsageReport::default() })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn told(update: &Value, at_ms: u64) -> UsageReport {
        UsageReport::updated(update, at_ms).unwrap()
    }

    #[test]
    fn a_usage_update_says_what_the_context_holds_and_the_cost() {
        let update = json!({
            "sessionUpdate": "usage_update",
            "used": 142_500,
            "size": 200_000,
            "cost": { "amount": 0.0425, "currency": "USD" }
        });
        let kept = ContextUsage {
            used: 142_500,
            size: 200_000,
            cost_micro: Some(42_500),
            currency: Some("USD".into()),
            tokens: None,
            updated_ms: 999,
        };
        assert_eq!(told(&update, 999).over(None), Some(kept));
        assert_eq!(UsageReport::updated(&json!({ "sessionUpdate": "plan", "entries": [] }), 999), None);
        assert_eq!(UsageReport::updated(&json!({ "sessionUpdate": "usage_update", "_meta": {} }), 999), None);
    }

    #[test]
    fn an_answer_that_only_counts_its_turns_tokens_says_nothing_of_the_context() {
        let ended = json!({ "stopReason": "end_turn", "usage": { "used": 31_000, "size": 200_000 } });
        let kept = UsageReport::answered(&ended, 1000).unwrap().over(None).unwrap();
        assert_eq!((kept.used, kept.size, kept.updated_ms), (31_000, 200_000, 1000));
        let turn_only = json!({ "stopReason": "end_turn", "usage": { "inputTokens": 500, "outputTokens": 120 } });
        assert_eq!(UsageReport::answered(&turn_only, 1000), None);
    }

    #[test]
    fn what_a_report_leaves_out_stays_and_what_it_takes_back_goes() {
        let full = json!({
            "sessionUpdate": "usage_update", "used": 24_000, "size": 200_000,
            "cost": { "amount": 0.5, "currency": "EUR" }, "cumulativeUsage": { "totalTokens": 90_000 }
        });
        let kept = told(&full, 1).over(None).unwrap();
        assert_eq!(kept.tokens, Some(90_000));

        let used = told(&json!({ "sessionUpdate": "usage_update", "used": 30_000 }), 2).over(Some(kept.clone()));
        assert_eq!(used, Some(ContextUsage { used: 30_000, updated_ms: 2, ..kept.clone() }));
        assert_eq!(told(&full, 3).over(Some(kept.clone())), Some(kept.clone()), "said again, it is no news");

        let null = json!({ "sessionUpdate": "usage_update", "size": null, "cost": null, "cumulativeUsage": null });
        let bare = ContextUsage { used: 24_000, updated_ms: 1, ..ContextUsage::default() };
        assert_eq!(told(&null, 3).over(Some(kept.clone())), Some(bare));

        let anew = UsageReport::anew().over(Some(kept.clone())).unwrap();
        assert_eq!((anew.used, anew.cost_micro, anew.tokens), (24_000, None, None));
        assert_eq!(UsageReport::anew().over(None), None);
    }

    #[test]
    fn calls_add_up_with_the_subagents_until_the_agent_says_a_total_itself() {
        let call = |tokens: u64| json!({ "sessionUpdate": "token_usage", "usage": { "totalTokens": tokens } });
        let total =
            |tokens: u64| json!({ "sessionUpdate": "usage_update", "cumulativeUsage": { "totalTokens": tokens } });
        let kept = |tokens| Some(ContextUsage { used: 10, tokens, ..ContextUsage::default() });

        let mut calls = CallTokens::default();
        assert_eq!(calls.report(), None);
        calls.hear(false, &call(1_000));
        calls.hear(true, &call(200));
        // The total of a subagent is no total of the session.
        calls.hear(true, &total(200));
        let first = calls.report().unwrap().over(kept(None));
        assert_eq!(first, kept(Some(1_200)));
        assert_eq!(calls.report(), None);
        calls.hear(false, &call(300));
        assert_eq!(calls.report().unwrap().over(first), kept(Some(1_500)));

        calls.hear(false, &call(50));
        calls.hear(false, &total(1_550));
        calls.hear(true, &call(70));
        assert_eq!(calls.report(), None);
        assert_eq!(told(&total(1_550), 5).over(kept(Some(1_500))), kept(Some(1_550)));
    }
}
