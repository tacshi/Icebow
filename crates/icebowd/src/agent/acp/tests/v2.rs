//! Agents that speak version 2 of the protocol, whose turns end when they say they are idle.

use super::*;

#[tokio::test]
async fn acp_v2_prompt_waits_for_idle_state_update_and_handles_cancel_request() {
    let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
    let record = {
        let emitted = emitted.clone();
        move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
    };
    let words = crate::agent::Words::default();
    let speaking = Speaking::new(words.clone(), None);
    let mut runner = Runner {
        command: Vec::new(),
        start: Start {
            folders: Vec::new(),
            agent_session: None,
            outbox: std::path::PathBuf::new(),
            inbox: std::path::PathBuf::new(),
            attached: std::path::PathBuf::new(),
            tool: None,
            allowed: Vec::new(),
            browser: None,
            desktop: None,
            told: String::new(),
            instructions: Default::default(),
            before: None,
            guardian: false,
            read_only: false,
            env: std::collections::BTreeMap::new(),
            disabled_tools: Vec::new(),
            classifier: None,
            workspace_conflict: None,
            words,
        },
        did: record,
        session: None,
        options: Vec::new(),
        commands: Vec::new(),
        legacy_modes: false,
        legacy_models: false,
        chosen: VecDeque::new(),
        deferred_chosen: Vec::new(),
        choosing: None,
        tasks: Tasks::default(),
        running_subagents: shape::RunningSubagents::default(),
        agy_transcript: None,
        subagent_poll_at: None,
        ran: Ran::default(),
        tool_calls: ToolCalls::default(),
        waiting: VecDeque::new(),
        pending_compact: None,
        steering: HashMap::new(),
        follow: VecDeque::new(),
        doing: Doing::Prompted { turn: 1, wait: PromptWait::start(7, true), speaking },
        last: 1,
        answering: None,
        open: true,
        pending: vec![Pending {
            request: "tc-1".into(),
            asked: json!(99),
            form: None,
            always: None,
            allows: None,
            is_plan: false,
            is_preview_eval: false,
        }],
        asked_for: 1,
        allowed: Allowed::new(Vec::new()),
        stopping: None,
        allowed_while_planning: false,
        before: None,
        read_only_denied: None,
        read_only_continuations: 0,
        plan_answered: false,
        confirm_model: false,
        last_chosen: Vec::new(),
        desired_model: None,
        active_said: None,
        retried_model_turn: None,
        last_model_error: None,
        needs_folder_reconnect: false,
        folder_deltas: FolderDeltas::default(),
        access_notice: None,
    };

    // `$/cancel_request` prunes matching pending permission request.
    runner.heard(Heard::Told { method: "$/cancel_request".into(), params: json!({ "requestId": 99 }) }).await.unwrap();
    assert!(runner.pending.is_empty());

    // ACP v2 `session/prompt` ack returns `{ messageId }` and keeps the turn running.
    runner.answered(7, Ok(json!({ "messageId": "usr_1" }))).await.unwrap();
    assert!(matches!(runner.doing, Doing::Prompted { wait: PromptWait::State { ack: None, .. }, .. }));

    // Streaming chunks + running state keep the turn alive; idle `state_update` finishes it.
    runner.updated(None, &json!({ "sessionUpdate": "state_update", "state": "running" })).await.unwrap();
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "msg_1",
                "content": { "type": "text", "text": "Done via v2." }
            }),
        )
        .await
        .unwrap();
    assert!(matches!(runner.doing, Doing::Prompted { .. }));

    runner
        .updated(None, &json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }))
        .await
        .unwrap();
    assert!(matches!(runner.doing, Doing::Idle));
    {
        let mut events = emitted.lock().unwrap();
        assert!(events.iter().any(|d| matches!(d, Did::Finished(t) if t == "Done via v2.")), "{events:?}");
        events.clear();
    }

    // A build left running is listed while nothing else goes on, and when it ends the agent takes a
    // turn nobody asked for, which is shown like any other.
    for update in [
        json!({ "sessionUpdate": "terminal_update", "terminalId": "t1", "command": "cargo build" }),
        json!({ "sessionUpdate": "state_update", "state": "idle",
            "background": [{ "type": "terminal", "terminalId": "t1" }] }),
    ] {
        runner.updated(None, &update).await.unwrap();
    }
    assert!(matches!(runner.doing, Doing::Idle));
    assert!(runner.tasks.busy());
    for update in [
        json!({ "sessionUpdate": "state_update", "state": "idle", "background": [] }),
        json!({ "sessionUpdate": "state_update", "state": "running", "background": [] }),
        json!({ "sessionUpdate": "agent_message_chunk", "messageId": "msg_2",
            "content": { "type": "text", "text": "The build passed." } }),
    ] {
        runner.updated(None, &update).await.unwrap();
    }
    assert!(matches!(runner.doing, Doing::OnItsOwn { .. }));
    runner
        .updated(None, &json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }))
        .await
        .unwrap();
    assert!(matches!(runner.doing, Doing::Idle) && !runner.tasks.busy());
    {
        let events = emitted.lock().unwrap();
        assert!(events.iter().any(|d| matches!(d, Did::Woke(why) if why == "Finished: cargo build")), "{events:?}");
        assert!(events.iter().any(|d| matches!(d, Did::Finished(t) if t == "The build passed.")), "{events:?}");
    }

    // `state_update` with `stopReason: "error"` converts to `Refused` error cleanly.
    let err = state_update_result(&json!({
        "sessionUpdate": "state_update",
        "state": "idle",
        "stopReason": "error",
        "error": { "code": -32000, "message": "Authentication required" }
    }))
    .unwrap_err();
    assert_eq!(unable(&anyhow::Error::new(err)), Some((crate::agent::Out::Refused, "Authentication required".into())));
}

#[tokio::test]
async fn acp_v2_steered_prompt_ignores_stale_idle_before_ack_and_merges_pre_turn_steer() {
    let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
    let record = {
        let emitted = emitted.clone();
        move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
    };
    let words = crate::agent::Words::default();
    let speaking = Speaking::new(words.clone(), None);
    let mut runner = Runner {
        command: Vec::new(),
        start: Start {
            folders: Vec::new(),
            agent_session: None,
            outbox: std::path::PathBuf::new(),
            inbox: std::path::PathBuf::new(),
            attached: std::path::PathBuf::new(),
            tool: None,
            allowed: Vec::new(),
            browser: None,
            desktop: None,
            told: String::new(),
            instructions: Default::default(),
            before: None,
            guardian: false,
            read_only: false,
            env: std::collections::BTreeMap::new(),
            disabled_tools: Vec::new(),
            classifier: None,
            workspace_conflict: None,
            words,
        },
        did: record,
        session: None,
        options: Vec::new(),
        commands: Vec::new(),
        legacy_modes: false,
        legacy_models: false,
        chosen: VecDeque::new(),
        deferred_chosen: Vec::new(),
        choosing: None,
        tasks: Tasks::default(),
        running_subagents: shape::RunningSubagents::default(),
        agy_transcript: None,
        subagent_poll_at: None,
        ran: Ran::default(),
        tool_calls: ToolCalls::default(),
        waiting: VecDeque::new(),
        pending_compact: None,
        steering: HashMap::new(),
        follow: VecDeque::new(),
        doing: Doing::Prompted { turn: 1, wait: PromptWait::steer(12, true), speaking },
        last: 1,
        answering: None,
        open: true,
        pending: Vec::new(),
        asked_for: 0,
        allowed: Allowed::new(Vec::new()),
        stopping: None,
        allowed_while_planning: false,
        before: None,
        read_only_denied: None,
        read_only_continuations: 0,
        plan_answered: false,
        confirm_model: false,
        last_chosen: Vec::new(),
        desired_model: None,
        active_said: None,
        retried_model_turn: None,
        last_model_error: None,
        needs_folder_reconnect: false,
        folder_deltas: FolderDeltas::default(),
        access_notice: None,
    };

    // A stale `idle` from the preceding cycle arriving before the steered prompt's `{ messageId }`
    // ack must not finish the turn prematurely.
    runner
        .updated(None, &json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }))
        .await
        .unwrap();
    assert!(matches!(runner.doing, Doing::Prompted { wait: PromptWait::State { ack: Some(12), .. }, .. }));

    // Once the steered prompt is acknowledged, streaming + idle finishes the turn.
    runner.answered(12, Ok(json!({ "messageId": "usr_2" }))).await.unwrap();
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "agent_message",
                "messageId": "msg_2",
                "content": [{ "type": "text", "text": "Steered via v2." }]
            }),
        )
        .await
        .unwrap();
    runner
        .updated(None, &json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }))
        .await
        .unwrap();
    assert!(matches!(runner.doing, Doing::Idle));
    assert!(
        emitted.lock().unwrap().iter().any(|d| matches!(d, Did::Finished(t) if t == "Steered via v2.")),
        "{:?}",
        emitted.lock().unwrap()
    );

    // An `Ask::Steer` arriving while Turn 2 is still waiting to start (e.g. during startup
    // `confirm_model` option confirmation) merges into that pending turn rather than queueing a
    // separate follow-up turn.
    runner.waiting.push_back(Said {
        turn: 2,
        of: Some(1),
        text: "Initial ask".into(),
        files: vec![std::path::PathBuf::from("a.png")],
        wakes: false,
    });
    runner
        .asked(Ask::Steer {
            turn: 2,
            text: "Extra context".into(),
            files: vec![std::path::PathBuf::from("b.png"), std::path::PathBuf::from("a.png")],
        })
        .await
        .unwrap();
    assert_eq!(runner.waiting.len(), 1);
    let merged = runner.waiting.front().unwrap();
    assert_eq!(merged.text, "Initial ask\n\nExtra context");
    assert_eq!(merged.files, vec![std::path::PathBuf::from("a.png"), std::path::PathBuf::from("b.png")]);
}

#[tokio::test]
async fn acp_v2_quota_error_notice_before_idle_end_turn_emits_out_with_reset_time() {
    let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
    let record = {
        let emitted = emitted.clone();
        move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
    };
    let words = crate::agent::Words::default();
    let mut runner = Runner {
        command: Vec::new(),
        start: Start {
            folders: Vec::new(),
            agent_session: None,
            outbox: std::path::PathBuf::new(),
            inbox: std::path::PathBuf::new(),
            attached: std::path::PathBuf::new(),
            tool: None,
            allowed: Vec::new(),
            browser: None,
            desktop: None,
            told: String::new(),
            instructions: Default::default(),
            before: None,
            guardian: false,
            read_only: false,
            env: std::collections::BTreeMap::new(),
            disabled_tools: Vec::new(),
            classifier: None,
            workspace_conflict: None,
            words: words.clone(),
        },
        did: record,
        session: None,
        options: Vec::new(),
        commands: Vec::new(),
        legacy_modes: false,
        legacy_models: false,
        chosen: VecDeque::new(),
        deferred_chosen: Vec::new(),
        choosing: None,
        tasks: Tasks::default(),
        running_subagents: shape::RunningSubagents::default(),
        agy_transcript: None,
        subagent_poll_at: None,
        ran: Ran::default(),
        tool_calls: ToolCalls::default(),
        waiting: VecDeque::new(),
        pending_compact: None,
        steering: HashMap::new(),
        follow: VecDeque::new(),
        doing: Doing::Prompted {
            turn: 2,
            wait: PromptWait::start(11, true),
            speaking: Speaking::new(words.clone(), None),
        },
        last: 2,
        answering: None,
        open: true,
        pending: Vec::new(),
        asked_for: 0,
        allowed: Allowed::new(Vec::new()),
        stopping: None,
        allowed_while_planning: false,
        before: None,
        read_only_denied: None,
        read_only_continuations: 0,
        plan_answered: false,
        confirm_model: false,
        last_chosen: Vec::new(),
        desired_model: None,
        active_said: None,
        retried_model_turn: None,
        last_model_error: None,
        needs_folder_reconnect: false,
        folder_deltas: FolderDeltas::default(),
        access_notice: None,
    };

    // Reproduce `claude-agent-acp` v2 hitting the 5-hour limit mid-turn:
    // 1. Assistant wrote an earlier note and ran a tool call (flushing prose).
    runner.answered(11, Ok(json!({ "messageId": "usr_2" }))).await.unwrap();
    runner.updated(None, &json!({ "sessionUpdate": "state_update", "state": "running" })).await.unwrap();
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "msg_a",
                "content": { "type": "text", "text": "I'll port the search clients next." }
            }),
        )
        .await
        .unwrap();
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call_1",
                "kind": "execute",
                "title": "Run tests",
                "status": "in_progress"
            }),
        )
        .await
        .unwrap();
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call_1",
                "status": "completed"
            }),
        )
        .await
        .unwrap();
    // 2. Next API call hits the 5-hour limit: rejected rateLimit in `usage_update`, then error `notice`,
    //    followed by `state_update` `idle` with `stopReason: "end_turn"` instead of `"error"`.
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "usage_update",
                "used": 208_379,
                "size": 1_000_000,
                "_meta": {
                    "_claude/rateLimit": {
                        "status": "rejected",
                        "resetsAt": 1_798_107_600,
                        "rateLimitType": "five_hour"
                    }
                }
            }),
        )
        .await
        .unwrap();
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "notice",
                "severity": "error",
                "title": "You've hit your 5-hour limit · resets 11:20pm (Pacific/Auckland)"
            }),
        )
        .await
        .unwrap();
    runner
        .updated(None, &json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }))
        .await
        .unwrap();

    assert!(matches!(runner.doing, Doing::Idle));
    {
        let mut events = emitted.lock().unwrap();
        assert!(
            events.iter().any(|d| matches!(
                d,
                Did::Out {
                    out: crate::agent::Out::Spent { until_ms: 1_798_107_600_000 },
                    said
                } if said == "You've hit your 5-hour limit · resets 11:20pm (Pacific/Auckland)"
            )),
            "expected Did::Out::Spent with reset timestamp: {events:?}"
        );
        assert!(
            !events.iter().any(|d| matches!(d, Did::Finished(_))),
            "quota-exhausted turn must not finish normally: {events:?}"
        );
        events.clear();
    }

    // If real work continues after an error notice, the turn finishes normally instead of pausing.
    runner.doing =
        Doing::Prompted { turn: 3, wait: PromptWait::start(12, true), speaking: Speaking::new(words.clone(), None) };
    runner.last = 3;
    runner.answered(12, Ok(json!({ "messageId": "usr_3" }))).await.unwrap();
    runner.updated(None, &json!({ "sessionUpdate": "state_update", "state": "running" })).await.unwrap();
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "notice",
                "severity": "error",
                "title": "You've hit your 5-hour limit"
            }),
        )
        .await
        .unwrap();
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "msg_b",
                "content": { "type": "text", "text": "Recovered and finished." }
            }),
        )
        .await
        .unwrap();
    runner
        .updated(None, &json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }))
        .await
        .unwrap();
    {
        let mut events = emitted.lock().unwrap();
        assert!(events.iter().any(|d| matches!(d, Did::Finished(t) if t == "Recovered and finished.")), "{events:?}");
        assert!(!events.iter().any(|d| matches!(d, Did::Out { .. })), "{events:?}");
        events.clear();
    }

    // Autonomous (`OnItsOwn`) turn hitting quota notice before idle also emits `Did::Out`.
    runner.doing = Doing::OnItsOwn {
        turn: 4,
        speaking: Speaking::new(words.clone(), None),
        implicit: false,
        implicit_settle_at: None,
    };
    runner.last = 4;
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "notice",
                "severity": "error",
                "title": "You've hit your 5-hour limit · resets 11:20pm (Pacific/Auckland)"
            }),
        )
        .await
        .unwrap();
    runner.finish_on_its_own();
    {
        let mut events = emitted.lock().unwrap();
        assert!(
            events.iter().any(|d| matches!(
                d,
                Did::Out { out: crate::agent::Out::Spent { until_ms: 0 }, said }
                    if said == "You've hit your 5-hour limit · resets 11:20pm (Pacific/Auckland)"
            )),
            "expected autonomous turn to emit Did::Out: {events:?}"
        );
        assert!(!events.iter().any(|d| matches!(d, Did::Finished(_))), "{events:?}");
        events.clear();
    }

    // Synthetic quota banner streamed in chunks after a rejected rate limit keeps the reset time
    // and emits `Did::Out` instead of finishing normally.
    runner.doing = Doing::Prompted { turn: 5, wait: PromptWait::start(13, true), speaking: Speaking::new(words, None) };
    runner.last = 5;
    runner.answered(13, Ok(json!({ "messageId": "usr_5" }))).await.unwrap();
    runner.updated(None, &json!({ "sessionUpdate": "state_update", "state": "running" })).await.unwrap();
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "usage_update",
                "used": 1000,
                "size": 1_000_000,
                "_meta": { "_claude/rateLimit": { "status": "rejected", "resetsAt": 1_798_107_600 } }
            }),
        )
        .await
        .unwrap();
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "msg_c",
                "content": { "type": "text", "text": "You've hit " }
            }),
        )
        .await
        .unwrap();
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "msg_c",
                "content": { "type": "text", "text": "your 5-hour limit · resets 11:20pm (Pacific/Auckland)" }
            }),
        )
        .await
        .unwrap();
    runner
        .updated(None, &json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }))
        .await
        .unwrap();
    {
        let events = emitted.lock().unwrap();
        assert!(
            events.iter().any(|d| matches!(
                d,
                Did::Out {
                    out: crate::agent::Out::Spent { until_ms: 1_798_107_600_000 },
                    said
                } if said == "You've hit your 5-hour limit · resets 11:20pm (Pacific/Auckland)"
            )),
            "expected chunked synthetic banner to emit Did::Out with reset time: {events:?}"
        );
        assert!(!events.iter().any(|d| matches!(d, Did::Finished(_))), "{events:?}");
    }
}
