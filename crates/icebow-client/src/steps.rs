use crate::link::{By, Step};

pub(super) fn apply_step(
    steps: &mut Vec<Step>,
    text: String,
    moment: bool,
    detail: Option<icebow_proto::StepDetail>,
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
    });
}
