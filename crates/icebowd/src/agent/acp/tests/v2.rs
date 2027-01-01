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
        step_times: Arc::default(),
        command: Vec::new(),
        start: Start {
            session: None,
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
            projects: Default::default(),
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
        subagents: Subagents::default(),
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
            plugin_always: None,
            allows: None,
            is_plan: false,
            is_preview_eval: false,
        }],
        asked_for: 1,
        allowed: Allowed::new(Vec::new()),
        stopping: None,
        allowed_while_planning: false,
        read_only_denied: None,
        acts_unasked: None,
        read_only_continuations: 0,
        plan_answered: false,
        confirm_model: false,
        last_chosen: Vec::new(),
        desired_model: None,
        active_said: None,
        retried_model_turn: None,
        last_model_error: None,
        needs_folder_reconnect: false,
        untold: Untold::default(),
        sleep_guard: SleepGuard::default(),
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
        step_times: Arc::default(),
        command: Vec::new(),
        start: Start {
            session: None,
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
            projects: Default::default(),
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
        subagents: Subagents::default(),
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
        read_only_denied: None,
        acts_unasked: None,
        read_only_continuations: 0,
        plan_answered: false,
        confirm_model: false,
        last_chosen: Vec::new(),
        desired_model: None,
        active_said: None,
        retried_model_turn: None,
        last_model_error: None,
        needs_folder_reconnect: false,
        untold: Untold::default(),
        sleep_guard: SleepGuard::default(),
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
        step_times: Arc::default(),
        command: Vec::new(),
        start: Start {
            session: None,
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
            projects: Default::default(),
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
        subagents: Subagents::default(),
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
        read_only_denied: None,
        acts_unasked: None,
        read_only_continuations: 0,
        plan_answered: false,
        confirm_model: false,
        last_chosen: Vec::new(),
        desired_model: None,
        active_said: None,
        retried_model_turn: None,
        last_model_error: None,
        needs_folder_reconnect: false,
        untold: Untold::default(),
        sleep_guard: SleepGuard::default(),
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

#[tokio::test]
async fn main_thread_long_foreground_sleep_is_interrupted_and_continues_with_user_steer() {
    let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
    let record = {
        let emitted = emitted.clone();
        move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
    };
    let words = crate::agent::Words::default();
    let mut runner = Runner {
        step_times: Arc::default(),
        command: Vec::new(),
        start: Start {
            session: None,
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
            projects: Default::default(),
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
        subagents: Subagents::default(),
        agy_transcript: None,
        subagent_poll_at: None,
        ran: Ran::default(),
        tool_calls: ToolCalls::default(),
        waiting: VecDeque::new(),
        pending_compact: None,
        steering: HashMap::new(),
        follow: VecDeque::new(),
        doing: Doing::Prompted {
            turn: 4,
            wait: PromptWait::State { ack: None, saw_active: true, steered: false },
            speaking: Speaking::new(words.clone(), None),
        },
        last: 4,
        answering: None,
        open: true,
        pending: Vec::new(),
        asked_for: 0,
        allowed: Allowed::new(Vec::new()),
        stopping: None,
        allowed_while_planning: false,
        read_only_denied: None,
        acts_unasked: None,
        read_only_continuations: 0,
        plan_answered: false,
        confirm_model: false,
        last_chosen: Vec::new(),
        desired_model: None,
        active_said: None,
        retried_model_turn: None,
        last_model_error: None,
        needs_folder_reconnect: false,
        untold: Untold::default(),
        sleep_guard: SleepGuard::default(),
    };

    // Subagent long sleep must NOT interrupt the main thread.
    runner
        .updated(
            Some("sub-1"),
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "sub-call-1",
                "kind": "execute",
                "status": "in_progress",
                "rawInput": { "command": "sleep 420" }
            }),
        )
        .await
        .unwrap();
    assert!(!runner.is_stopping(), "subagent sleep must not cancel main turn");

    // Main-thread `sleep 420; gh pr checks 849` (split across tool_call + tool_call_update) interrupts immediately.
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call-sleep-1",
                "kind": "execute",
                "status": "pending",
                "rawInput": {}
            }),
        )
        .await
        .unwrap();
    assert!(!runner.is_stopping());
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call-sleep-1",
                "status": "in_progress",
                "rawInput": { "command": "cd /tmp/repo; sleep 420; gh pr checks 849 2>&1 | head -30" }
            }),
        )
        .await
        .unwrap();
    assert!(runner.is_stopping(), "main-thread sleep 420 must trigger cancel");
    assert!(
        emitted
            .lock()
            .unwrap()
            .iter()
            .any(|d| matches!(d, Did::Moment(text) if text == "Interrupted foreground sleep (7m)")),
        "{:?}",
        emitted.lock().unwrap()
    );

    // A user steer arriving while the cancel unwinds is absorbed into the continuation prompt.
    runner.asked(Ask::Steer { turn: 4, text: "why do you sleep so long?".into(), files: Vec::new() }).await.unwrap();

    // Once the agent settles to idle after cancel, the continuation queues cleanly without Did::Stopped.
    runner
        .updated(None, &json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "cancelled" }))
        .await
        .unwrap();
    assert!(matches!(runner.doing, Doing::Idle));
    assert!(
        !emitted.lock().unwrap().iter().any(|d| matches!(d, Did::Stopped)),
        "internal sleep interrupt must not emit Did::Stopped: {:?}",
        emitted.lock().unwrap()
    );
    let next = runner.waiting.pop_front().expect("continuation prompt queued");
    assert_eq!(next.turn, 4);
    assert!(next.text.contains("watch_background"), "{}", next.text);
    assert!(next.text.contains("why do you sleep so long?"), "{}", next.text);

    // Explicit user Stop cancels any pending sleep-interrupt continuation.
    runner.doing = Doing::Prompted {
        turn: 4,
        wait: PromptWait::State { ack: None, saw_active: true, steered: false },
        speaking: Speaking::new(words, None),
    };
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call-sleep-2",
                "kind": "execute",
                "status": "in_progress",
                "rawInput": { "command": "sleep 120" }
            }),
        )
        .await
        .unwrap();
    assert!(runner.is_stopping());
    runner.stop().await.unwrap();
    runner
        .updated(None, &json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "cancelled" }))
        .await
        .unwrap();
    assert!(runner.waiting.is_empty(), "explicit user Stop must cancel auto-continuation");
    assert!(emitted.lock().unwrap().iter().any(|d| matches!(d, Did::Stopped)));
}

#[tokio::test]
async fn pre_sleep_accepted_steers_and_background_subagents_survive_sleep_interrupt() {
    use std::sync::{Arc, Mutex};

    use crate::agent::dialect::Dialect;

    let make_runner = |dialect: Dialect, turn: u64| {
        let words = crate::agent::Words::default();
        let emitted: Arc<Mutex<Vec<Did>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&emitted);
        let record = move |_turn: u64, did: Did| sink.lock().unwrap().push(did);
        let start = Start {
            session: None,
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
            projects: Default::default(),
            instructions: Default::default(),
            before: None,
            guardian: false,
            read_only: false,
            env: std::collections::BTreeMap::new(),
            disabled_tools: Vec::new(),
            classifier: None,
            workspace_conflict: None,
            words: words.clone(),
        };
        let retelling = Retelling::new(dialect, &start, "sess-sleep-steer", std::path::Path::new("/tmp"));
        let runner = Runner {
            step_times: Arc::default(),
            command: Vec::new(),
            start,
            did: record,
            session: Some(Session {
                wire: Wire::test_sink(dialect),
                id: "sess-sleep-steer".into(),
                cwd: std::path::PathBuf::from("/tmp"),
                can_resume: true,
                can_reconnect_for_folders: false,
                retelling,
                tokens: CallTokens::default(),
            }),
            options: Vec::new(),
            commands: Vec::new(),
            legacy_modes: false,
            legacy_models: false,
            chosen: VecDeque::new(),
            deferred_chosen: Vec::new(),
            choosing: None,
            tasks: Tasks::default(),
            running_subagents: shape::RunningSubagents::default(),
            subagents: Subagents::default(),
            agy_transcript: None,
            subagent_poll_at: None,
            ran: Ran::default(),
            tool_calls: ToolCalls::default(),
            waiting: VecDeque::new(),
            pending_compact: None,
            steering: HashMap::new(),
            follow: VecDeque::new(),
            doing: Doing::Prompted {
                turn,
                wait: PromptWait::State { ack: None, saw_active: true, steered: false },
                speaking: Speaking::new(words, None),
            },
            last: turn,
            answering: None,
            open: true,
            pending: Vec::new(),
            asked_for: 0,
            allowed: Allowed::new(Vec::new()),
            stopping: None,
            allowed_while_planning: false,
            read_only_denied: None,
            acts_unasked: None,
            read_only_continuations: 0,
            plan_answered: false,
            confirm_model: false,
            last_chosen: Vec::new(),
            desired_model: None,
            active_said: None,
            retried_model_turn: None,
            last_model_error: None,
            needs_folder_reconnect: false,
            untold: Untold::default(),
            sleep_guard: SleepGuard::default(),
        };
        (runner, emitted)
    };

    // 1. Steering::Request (e.g. Claude Code 0.120.1):
    //    - Steer #1 ("also fix the typo") is answered after a completed step -> must NOT be re-sent.
    //    - Steer #2 ("why do you sleep so long?") is acked as "injected" BEFORE `sleep 420` starts ->
    //      `runner.steering` drops its copy, yet the sleep-interrupt continuation MUST keep it.
    //    - A running background subagent MUST stay running across the sleep-interrupt cancel.
    let req_dialect = Dialect::from_initialize(&json!({
        "protocolVersion": 2,
        "_meta": { "steering": { "supported": true } }
    }));
    let (mut runner, emitted) = make_runner(req_dialect, 1);

    runner.asked(Ask::Steer { turn: 1, text: "also fix the typo".into(), files: Vec::new() }).await.unwrap();
    let steer1_id = *runner.steering.keys().next().expect("steer 1 sent via _session/steering");
    runner.answered(steer1_id, Ok(json!({ "outcome": "injected" }))).await.unwrap();
    assert!(runner.steering.is_empty(), "adapter acked steer 1 as injected");

    // Step finishes, then agent replies in prose and starts another step -> steer #1 is answered.
    runner
        .updated(
            None,
            &json!({ "sessionUpdate": "tool_call", "toolCallId": "edit-1", "kind": "edit", "status": "in_progress" }),
        )
        .await
        .unwrap();
    runner
        .updated(None, &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "edit-1", "status": "completed" }))
        .await
        .unwrap();
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Fixed the typo, now checking CI." }
            }),
        )
        .await
        .unwrap();
    // Launching a background subagent flushes the prose ("Fixed the typo...") and starts a running subagent card.
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "sub-bg-1",
                "name": "invoke_subagent",
                "title": "Code Reviewer",
                "status": "in_progress",
                "rawInput": { "Role": "Code Reviewer", "Prompt": "Review diff" }
            }),
        )
        .await
        .unwrap();

    // Now the person sends Steer #2 while the agent is preparing `sleep 420`.
    runner.asked(Ask::Steer { turn: 1, text: "why do you sleep so long?".into(), files: Vec::new() }).await.unwrap();
    let steer2_id = *runner.steering.keys().next().expect("steer 2 sent via _session/steering");
    runner.answered(steer2_id, Ok(json!({ "outcome": "injected" }))).await.unwrap();
    assert!(runner.steering.is_empty(), "adapter acked steer 2 as injected");

    // Pre-steer prose flushes right as `sleep 420` starts — must NOT clear steer #2.
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Waiting for CI checks..." }
            }),
        )
        .await
        .unwrap();
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "sleep-1",
                "kind": "execute",
                "status": "in_progress",
                "rawInput": { "command": "sleep 420; gh pr checks 849" }
            }),
        )
        .await
        .unwrap();
    assert!(runner.is_stopping(), "sleep 420 must trigger cancel");
    emitted.lock().unwrap().clear();

    runner
        .updated(None, &json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "cancelled" }))
        .await
        .unwrap();
    let next = runner.waiting.pop_front().expect("continuation queued");
    assert!(
        next.text.contains("why do you sleep so long?"),
        "pre-sleep injected steer must survive sleep interrupt: {}",
        next.text
    );
    assert!(!next.text.contains("also fix the typo"), "already-answered steer must not be re-injected: {}", next.text);
    assert!(
        !runner.running_subagents.is_empty(),
        "background subagent must stay carried across sleep-interrupt continuation"
    );
    assert!(
        !emitted.lock().unwrap().iter().any(|d| matches!(
            d,
            Did::Step { detail: Some(detail), .. }
                if detail.id == "sub-bg-1" && detail.status != icebow_proto::StepStatus::Running
        )),
        "sleep interrupt must not mark running background subagent as finished: {:?}",
        emitted.lock().unwrap()
    );

    // 2. Steering::Prompt (ACP v2): steer sent via `session/prompt` BEFORE `sleep 420` starts
    //    must also survive the sleep-interrupt cancel.
    let prompt_dialect = Dialect::from_initialize(&json!({ "protocolVersion": 2 }));
    let (mut v2_runner, _v2_emitted) = make_runner(prompt_dialect, 2);
    v2_runner
        .asked(Ask::Steer { turn: 2, text: "stop sleeping and answer me".into(), files: Vec::new() })
        .await
        .unwrap();
    v2_runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "sleep-v2",
                "kind": "execute",
                "status": "in_progress",
                "rawInput": { "command": "sleep 300" }
            }),
        )
        .await
        .unwrap();
    assert!(v2_runner.is_stopping());
    v2_runner
        .updated(None, &json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "cancelled" }))
        .await
        .unwrap();
    let v2_next = v2_runner.waiting.pop_front().expect("v2 continuation queued");
    assert!(
        v2_next.text.contains("stop sleeping and answer me"),
        "Steering::Prompt steer accepted before sleep must survive interrupt: {}",
        v2_next.text
    );
}
