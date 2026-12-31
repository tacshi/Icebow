//! When each tool call began and ended, so that its step in the timeline can say how long it took.
//!
//! Agents do not say, so calls are timed as they are told of. Every step passes [`StepTimes::mark`]
//! on its way to the host, whichever way it came to be shown.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
};

use icebow_proto::{StepDetail, StepStatus};
use serde_json::Value;

use crate::{agent::Did, machine::time::now_ms};

#[derive(Debug, Default)]
struct Span {
    began_ms: u64,
    /// Whether the agent said that it works on it, so it is no longer written or waits to be allowed.
    under_way: bool,
    ended_ms: Option<u64>,
}

#[derive(Default)]
pub(in crate::agent) struct StepTimes(Mutex<HashMap<String, Span>>);

impl StepTimes {
    fn spans(&self) -> MutexGuard<'_, HashMap<String, Span>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(in crate::agent) fn hear(&self, update: &Value) {
        self.hear_at(update, now_ms());
    }

    fn hear_at(&self, update: &Value, now_ms: u64) {
        if !matches!(update["sessionUpdate"].as_str(), Some("tool_call" | "tool_call_update")) {
            return;
        }
        let Some(id) = update["toolCallId"].as_str().filter(|id| !id.is_empty()) else { return };
        let mut spans = self.spans();
        let span = spans.entry(id.to_owned()).or_insert_with(|| Span { began_ms: now_ms, ..Span::default() });
        match update["status"].as_str() {
            Some("in_progress") if !span.under_way => {
                span.under_way = true;
                span.began_ms = now_ms;
            }
            Some("completed" | "failed") => span.ended_ms = span.ended_ms.or(Some(now_ms)),
            _ => {}
        }
    }

    /// Marks a step with when its call began and ended, and forgets the calls of a turn that is over.
    pub(in crate::agent) fn mark(&self, did: &mut Did) {
        self.mark_at(did, now_ms());
    }

    fn mark_at(&self, did: &mut Did, now_ms: u64) {
        match did {
            Did::Step { detail: Some(detail), .. } => self.mark_step(detail, now_ms),
            Did::Finished(_) | Did::Stopped | Did::Out { .. } | Did::Failed { .. } => {
                self.spans().retain(|_, span| span.ended_ms.is_none());
            }
            _ => {}
        }
    }

    fn mark_step(&self, detail: &mut StepDetail, now_ms: u64) {
        let mut spans = self.spans();
        let Some(span) = spans.get_mut(&detail.id) else { return };
        detail.started_ms = Some(span.began_ms);
        if detail.status == StepStatus::Running {
            // A call that ends as its command goes on in the background has not ended for its step.
            span.ended_ms = None;
        } else {
            detail.finished_ms = Some(*span.ended_ms.get_or_insert(now_ms));
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn told(times: &StepTimes, status: Option<&str>, at: u64) {
        let kind = if status.is_none() { "tool_call" } else { "tool_call_update" };
        times.hear_at(&json!({ "sessionUpdate": kind, "toolCallId": "c1", "status": status }), at);
    }

    fn marked(times: &StepTimes, status: StepStatus, at: u64) -> (Option<u64>, Option<u64>) {
        let detail = StepDetail { id: "c1".into(), status, ..StepDetail::default() };
        let mut did = Did::Step { text: "Run cargo test".into(), detail: Some(detail), update: true };
        times.mark_at(&mut did, at);
        let Did::Step { detail: Some(detail), .. } = did else { panic!("a step") };
        (detail.started_ms, detail.finished_ms)
    }

    #[test]
    fn a_step_is_timed_from_when_its_call_goes_on_until_it_ends() {
        let times = StepTimes::default();
        assert_eq!(marked(&times, StepStatus::Running, 500), (None, None), "never told of");
        told(&times, None, 1_000);
        assert_eq!(marked(&times, StepStatus::Running, 1_500), (Some(1_000), None));
        told(&times, Some("in_progress"), 4_000);
        told(&times, Some("in_progress"), 5_000);
        assert_eq!(
            marked(&times, StepStatus::Running, 5_500),
            (Some(4_000), None),
            "the wait to be allowed is left out"
        );
        told(&times, Some("completed"), 9_000);
        assert_eq!(marked(&times, StepStatus::Done, 9_500), (Some(4_000), Some(9_000)));
        assert_eq!(marked(&times, StepStatus::Done, 20_000), (Some(4_000), Some(9_000)), "shown anew, it took as long");
    }

    #[test]
    fn a_command_that_goes_on_in_the_background_is_timed_until_it_is_over() {
        let times = StepTimes::default();
        told(&times, None, 1_000);
        told(&times, Some("completed"), 2_000);
        assert_eq!(marked(&times, StepStatus::Running, 2_000), (Some(1_000), None));
        times.mark_at(&mut Did::Stopped, 3_000);
        assert_eq!(marked(&times, StepStatus::Done, 60_000), (Some(1_000), Some(60_000)), "kept past its turn");
        times.mark_at(&mut Did::Stopped, 61_000);
        assert_eq!(marked(&times, StepStatus::Done, 62_000), (None, None), "forgotten once over");
    }
}
