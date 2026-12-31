use crate::link::{By, Step};
use icebow_proto::{CompactionStatus, ContextUsage};

pub(super) fn apply_step(
    steps: &mut Vec<Step>,
    text: String,
    moment: bool,
    mut detail: Option<icebow_proto::StepDetail>,
    at: u64,
    seq: u64,
) {
    if !moment && let Some(incoming) = detail.as_ref().filter(|d| !d.id.is_empty()) {
        let existing = if incoming.subagent.is_some() {
            steps.iter_mut().rev().find(|s| {
                s.by == By::Agent && s.detail.as_ref().is_some_and(|d| d.subagent.is_some() && d.id == incoming.id)
            })
        } else {
            let mut crossed_person = false;
            steps.iter_mut().rev().take_while(|s| s.by != By::Answer).find(|s| {
                if s.by == By::Person {
                    crossed_person = true;
                    return false;
                }
                s.by == By::Agent
                    && s.detail.as_ref().is_some_and(|d| {
                        d.id == incoming.id && (!crossed_person || d.status == icebow_proto::StepStatus::Running)
                    })
            })
        };
        if let Some(existing) = existing {
            if !text.is_empty() {
                existing.text = text;
            }
            if let (Some(prev_sub), Some(next_detail)) =
                (existing.detail.as_ref().and_then(|d| d.subagent.as_ref()), detail.as_mut())
                && let Some(next_sub) = next_detail.subagent.as_mut()
            {
                if next_sub.started_ms.is_none() {
                    next_sub.started_ms = prev_sub.started_ms.or_else(|| (existing.at > 0).then_some(existing.at));
                }
                if next_sub.steps.is_empty() {
                    next_sub.steps = prev_sub.steps.clone();
                    if next_detail.status == icebow_proto::StepStatus::Running {
                        if let Some(act) = next_sub.activity.clone() {
                            next_sub.record_activity(&act);
                        }
                    } else {
                        next_sub.settle_steps(next_detail.status);
                    }
                }
                if next_detail.status != icebow_proto::StepStatus::Running && next_sub.finished_ms.is_none() {
                    next_sub.finished_ms = prev_sub.finished_ms.or_else(|| (at > 0).then_some(at));
                }
            }
            existing.detail = detail;
            return;
        }
    }
    steps.push(Step {
        text,
        by: if moment { By::Moment } else { By::Agent },
        about: Vec::new(),
        from: None,
        drawn: None,
        canvas: None,
        plugin_card: None,
        role: None,
        spawned: None,
        compacted: None,
        detail,
        files: Vec::new(),
        mentions: Vec::new(),
        todos: Vec::new(),
        at,
        seq,
        point: None,
        turn: None,
    });
}

pub(super) fn compaction_label(
    status: CompactionStatus,
    before_tokens: Option<u64>,
    after_tokens: Option<u64>,
    error: Option<&str>,
) -> String {
    match status {
        CompactionStatus::InProgress => "Compacting context\u{2026}".to_owned(),
        CompactionStatus::Completed => match (before_tokens, after_tokens) {
            (Some(before), Some(after)) => format!(
                "Compacted \u{00b7} {} \u{2192} {}",
                ContextUsage::format_tokens(before),
                ContextUsage::format_tokens(after),
            ),
            (None, Some(after)) => format!("Compacted \u{00b7} {} tokens", ContextUsage::format_tokens(after)),
            _ => "Compacted".to_owned(),
        },
        CompactionStatus::Failed => match error.map(str::trim).filter(|e| !e.is_empty()) {
            Some(why) => format!("Compaction failed: {why}"),
            None => "Compaction failed".to_owned(),
        },
        CompactionStatus::Cancelled => "Compaction cancelled".to_owned(),
        CompactionStatus::Unknown => "Compacted".to_owned(),
    }
}
