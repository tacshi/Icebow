use icebow_proto::{StepDetail, StepStatus};

use super::{steps::apply_step, *};
use crate::link::By;

#[test]
fn step_updates_with_matching_id_fold_in_place_within_the_same_turn() {
    let mut steps = Vec::new();
    apply_step(
        &mut steps,
        "Find state.sqlite path usage".into(),
        false,
        Some(StepDetail {
            id: "call_1".into(),
            status: StepStatus::Running,
            command: Some("rg state.sqlite".into()),
            ..StepDetail::default()
        }),
        1_000,
        1,
    );
    apply_step(&mut steps, "Read tests.rs".into(), false, None, 1_100, 2);
    apply_step(
        &mut steps,
        "Find state.sqlite path usage".into(),
        false,
        Some(StepDetail {
            id: "call_1".into(),
            status: StepStatus::Done,
            command: Some("rg state.sqlite".into()),
            output: Some("store/mod.rs:1".into()),
            exit_code: Some(0),
            ..StepDetail::default()
        }),
        1_200,
        3,
    );
    assert_eq!(steps.len(), 2, "completion folds onto the original step");
    let first = steps[0].detail.as_ref().unwrap();
    assert_eq!(first.status, StepStatus::Done);
    assert_eq!(first.output.as_deref(), Some("store/mod.rs:1"));
    assert_eq!(first.exit_code, Some(0));
    assert_eq!(steps[1].text, "Read tests.rs");
}

#[test]
fn subagent_updates_fold_in_place_across_steers_and_answers() {
    let mut steps = Vec::new();
    let sub_meta = |activity: Option<&str>| {
        Some(Box::new(icebow_proto::StepSubagent {
            role: "Icebowd Deadlock Auditor".into(),
            kind: Some("research".into()),
            agent_id: Some("conv-1".into()),
            activity: activity.map(str::to_owned),
            ..icebow_proto::StepSubagent::default()
        }))
    };
    apply_step(
        &mut steps,
        "Subagent \u{00b7} Icebowd Deadlock Auditor".into(),
        false,
        Some(StepDetail {
            id: "sub_1".into(),
            status: StepStatus::Running,
            subagent: sub_meta(None),
            ..StepDetail::default()
        }),
        1_000,
        1,
    );
    // Mid-turn steer lands after the subagent launch.
    steps.push(Step {
        text: "w1413 found a deadlock".into(),
        by: By::Person,
        about: Vec::new(),
        from: None,
        drawn: None,
        canvas: None,
        plugin_card: None,
        role: None,
        spawned: None,
        compacted: None,
        detail: None,
        files: Vec::new(),
        mentions: Vec::new(),
        todos: Vec::new(),
        at: 1_500,
        seq: 2,
        point: None,
        turn: None,
    });
    // Live activity update folds onto the original subagent step instead of duplicating.
    apply_step(
        &mut steps,
        "Subagent \u{00b7} Icebowd Deadlock Auditor".into(),
        false,
        Some(StepDetail {
            id: "sub_1".into(),
            status: StepStatus::Running,
            subagent: sub_meta(Some("Checking store/mod.rs")),
            ..StepDetail::default()
        }),
        1_600,
        3,
    );
    assert_eq!(steps.len(), 2, "live activity update must fold onto original step across steer");
    assert_eq!(
        steps[0].detail.as_ref().and_then(|d| d.subagent.as_ref()).and_then(|s| s.activity.as_deref()),
        Some("Checking store/mod.rs")
    );

    // Even after a foreground answer, completion still folds onto the original subagent step.
    steps.push(Step { text: "Interim update.".into(), by: By::Answer, ..steps[1].clone() });
    apply_step(
        &mut steps,
        "Subagent \u{00b7} Icebowd Deadlock Auditor".into(),
        false,
        Some(StepDetail {
            id: "sub_1".into(),
            status: StepStatus::Done,
            subagent: sub_meta(None),
            ..StepDetail::default()
        }),
        2_000,
        5,
    );
    assert_eq!(steps.len(), 3, "completion must fold onto original subagent step across answer");
    assert_eq!(steps[0].detail.as_ref().map(|d| d.status), Some(StepStatus::Done));
    let sub = steps[0].detail.as_ref().and_then(|d| d.subagent.as_ref()).expect("subagent metadata preserved");
    assert_eq!(sub.started_ms, Some(1_000));
    assert_eq!(sub.finished_ms, Some(2_000));
    assert_eq!(sub.steps.len(), 1);
    assert_eq!(sub.steps[0].text, "Checking store/mod.rs");
    assert_eq!(sub.steps[0].status, StepStatus::Done);
}
