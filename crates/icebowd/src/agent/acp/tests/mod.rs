mod hosted;
mod refused;
mod v2;

use super::{
    options::{describe_executor_model_error, wanted},
    speaking::{HEARTBEAT, SAYING, is_substantive_progress},
    *,
};
use crate::agent::Projects;

#[test]
fn empty_prompt_end_recovers_from_read_only_denials_and_surfaces_cancellations() {
    let cancelled = json!({ "stopReason": "cancelled" });
    let ended = json!({ "stopReason": "end_turn" });

    assert_eq!(
        decide_empty_prompt_end(&cancelled, true, Some("blocked".into()), 0),
        EmptyPromptEnd::ContinueReadOnly("blocked".into())
    );
    assert_eq!(
        decide_empty_prompt_end(&ended, true, Some("blocked".into()), 1),
        EmptyPromptEnd::ContinueReadOnly("blocked".into())
    );
    assert!(matches!(
        decide_empty_prompt_end(&cancelled, true, Some("blocked".into()), MAX_READ_ONLY_CONTINUATIONS),
        EmptyPromptEnd::Failed(msg) if msg.contains("read-only command was blocked")
    ));
    assert!(matches!(
        decide_empty_prompt_end(&cancelled, false, None, 0),
        EmptyPromptEnd::Failed(msg) if msg.contains("turn was cancelled")
    ));
    assert_eq!(decide_empty_prompt_end(&ended, false, None, 0), EmptyPromptEnd::Finish);
}

#[test]
fn wanted_sends_missing_model_and_honors_force_without_sending_unknown_choices() {
    let opt = |id: &str, cat: &str, current: &str, values: &[&str]| AgentOption {
        id: id.into(),
        name: id.into(),
        about: String::new(),
        category: cat.into(),
        choices: values
            .iter()
            .map(|v| icebow_proto::OptionChoice { value: (*v).into(), name: (*v).into(), about: String::new() })
            .collect(),
        current: current.into(),
        chosen: String::new(),
    };
    let partial_without_model = vec![opt("mode", "mode", "default", &["default", "auto"])];
    assert!(wanted(&[], "model", "gemini-4-neon", false));
    assert!(
        wanted(&partial_without_model, "model", "gemini-4-neon", false),
        "configured model is still sent when cold-start options omit model"
    );
    assert!(
        !wanted(&partial_without_model, "thought_level", "high", false),
        "unknown non-model option stays skipped when omitted"
    );

    let full = vec![
        opt("model", "model", "gemini-4-neon", &["gemini-4-neon", "gemini-4-carbon"]),
        opt("mode", "mode", "default", &["default", "auto"]),
    ];
    assert!(!wanted(&full, "model", "gemini-4-neon", false));
    assert!(wanted(&full, "model", "gemini-4-neon", true));
    assert!(!wanted(&full, "model", "not-a-model", true));
}

#[test]
fn executor_model_error_detector_matches_plan_model_and_unknown_model_key_and_ignores_prose() {
    assert_eq!(
        detect_executor_model_error(
            "\u{26a0} failed to construct executor: plan model not specified; you must specify a valid model"
        ),
        Some(ExecutorModelError::MissingPlanModel)
    );
    assert_eq!(
        detect_executor_model_error("failed to construct executor: plan model not specified"),
        Some(ExecutorModelError::MissingPlanModel)
    );
    assert_eq!(
        detect_executor_model_error("plan model not specified; you must specify a valid model"),
        Some(ExecutorModelError::MissingPlanModel)
    );
    assert_eq!(
        detect_executor_model_error(
            "\u{26a0} agent executor error: generating and executing: unknown model key MODEL_PLACEHOLDER_M427: model not found"
        ),
        Some(ExecutorModelError::UnknownModelKey)
    );
    assert_eq!(
        detect_executor_model_error(
            "\u{26a0} failed to construct executor: unknown model key MODEL_PLACEHOLDER_M427: model not found"
        ),
        Some(ExecutorModelError::UnknownModelKey)
    );
    assert_eq!(
        detect_executor_model_error("unknown model key MODEL_PLACEHOLDER_M532: model not found."),
        Some(ExecutorModelError::UnknownModelKey)
    );
    assert_eq!(
        detect_executor_model_error(
            "The error `failed to construct executor: plan model not specified` is not caused by role hooks."
        ),
        None
    );
    assert_eq!(
        detect_executor_model_error(
            "The error `unknown model key MODEL_PLACEHOLDER_M427: model not found` happens after a stale cache refresh."
        ),
        None
    );
    assert_eq!(
        detect_executor_model_error(
            "unknown model key MODEL_PLACEHOLDER_M427: model not found is explained by a poisoned catalog."
        ),
        None
    );
}

#[test]
fn describe_executor_model_error_surfaces_region_network_empty_catalog_refusal_and_unknown_key_causes() {
    let raw = "failed to construct executor: plan model not specified; you must specify a valid model";

    let region = describe_executor_model_error(
        ExecutorModelError::MissingPlanModel,
        raw,
        true,
        false,
        Some("PERMISSION_DENIED (code 403): User location is not supported for the API use."),
        Some("Unknown model ID: gemini-4-neon"),
    );
    assert!(region.contains("network region"), "{region}");
    assert!(region.contains("User location is not supported"), "{region}");
    assert!(region.contains("plan model not specified"), "{region}");

    let network = describe_executor_model_error(
        ExecutorModelError::MissingPlanModel,
        raw,
        true,
        false,
        Some("Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:loadCodeAssist\": dial tcp: i/o timeout"),
        None,
    );
    assert!(network.contains("could not reach its backend"), "{network}");
    assert!(network.contains("i/o timeout"), "{network}");

    let auth = describe_executor_model_error(
        ExecutorModelError::MissingPlanModel,
        raw,
        true,
        false,
        Some("You are not logged into Antigravity."),
        None,
    );
    assert!(auth.contains("could not authenticate"), "{auth}");
    assert!(auth.contains("Settings"), "{auth}");

    let empty_catalog = describe_executor_model_error(
        ExecutorModelError::MissingPlanModel,
        raw,
        true,
        false,
        None,
        Some("Unknown model ID: gemini-4-neon"),
    );
    assert!(empty_catalog.contains("loaded no available models"), "{empty_catalog}");
    assert!(empty_catalog.contains("proxy/VPN region"), "{empty_catalog}");
    assert!(empty_catalog.contains("plan model not specified"), "{empty_catalog}");

    let rejected = describe_executor_model_error(
        ExecutorModelError::MissingPlanModel,
        raw,
        true,
        true,
        None,
        Some("Unknown model ID: bad-model"),
    );
    assert!(rejected.contains("rejected the selected model"), "{rejected}");
    assert!(rejected.contains("Unknown model ID: bad-model"), "{rejected}");

    let fallback = describe_executor_model_error(ExecutorModelError::MissingPlanModel, raw, true, true, None, None);
    assert!(fallback.contains("could not start with the selected model"), "{fallback}");
    assert!(fallback.contains("plan model not specified"), "{fallback}");

    let unknown_key = describe_executor_model_error(
        ExecutorModelError::UnknownModelKey,
        "failed to construct executor: unknown model key MODEL_PLACEHOLDER_M427: model not found",
        true,
        true,
        None,
        None,
    );
    assert!(unknown_key.contains("no longer recognizes the selected model"), "{unknown_key}");
    assert!(unknown_key.contains("MODEL_PLACEHOLDER_M427"), "{unknown_key}");
}

#[tokio::test(start_paused = true)]
async fn throttled_saying_chunks_flush_trailing_tail_and_clear_on_tool_call() {
    let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
    let record = {
        let emitted = emitted.clone();
        move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
    };
    let chunk = |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "text": text } });
    let sayings = || -> Vec<String> {
        emitted
            .lock()
            .unwrap()
            .iter()
            .filter_map(|did| match did {
                Did::Saying(text) => Some(text.clone()),
                _ => None,
            })
            .collect()
    };

    let mut speaking = Speaking::default();
    speaking.heard(1, &chunk("Fixed import in [`feed.rs`](file:///C:/Users/Rocky/.icebow/"), &record);
    assert_eq!(sayings(), ["Fixed import in [`feed.rs`](file:///C:/Users/Rocky/.icebow/"]);
    assert!(speaking.saying_at().is_none(), "leading chunk emits immediately without scheduling a flush");

    tokio::time::advance(Duration::from_millis(30)).await;
    speaking.heard(1, &chunk("worktrees/w195/"), &record);
    let deadline = speaking.saying_at().expect("throttled chunk schedules a trailing flush");
    assert_eq!(sayings().len(), 1, "still within SAYING throttle window");

    tokio::time::advance(Duration::from_millis(20)).await;
    speaking.heard(1, &chunk("feed.rs)."), &record);
    assert_eq!(speaking.saying_at(), Some(deadline), "subsequent chunks reuse the pending flush deadline");

    tokio::time::advance(SAYING).await;
    speaking.flush_saying(1, &record);
    assert!(speaking.saying_at().is_none());
    assert_eq!(
        sayings().last().map(String::as_str),
        Some("Fixed import in [`feed.rs`](file:///C:/Users/Rocky/.icebow/worktrees/w195/feed.rs).")
    );

    // If a tool call commits the words before a pending flush fires, the flush is cancelled.
    tokio::time::advance(Duration::from_millis(20)).await;
    speaking.heard(1, &chunk(" Running tests."), &record);
    assert!(speaking.saying_at().is_some());
    speaking.heard(1, &json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "cargo test" }), &record);
    assert!(speaking.saying_at().is_none(), "committing words via tool_call cancels pending saying flush");

    // If quieted fires while a trailing flush is still pending, it flushes the tail too.
    speaking.heard(1, &chunk("Still waiting"), &record);
    tokio::time::advance(Duration::from_millis(20)).await;
    speaking.heard(1, &chunk(" on tests."), &record);
    assert!(speaking.saying_at().is_some());
    speaking.quieted(1, &record);
    assert!(speaking.saying_at().is_none());
    assert_eq!(sayings().last().map(String::as_str), Some("Still waiting on tests."));
}

#[tokio::test(start_paused = true)]
async fn browser_complete_mid_stream_commits_prior_text_emits_web_step_and_streams_following_text() {
    let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
    let record = {
        let emitted = emitted.clone();
        move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
    };
    let chunk =
        |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });

    let mut speaking = Speaking::default();
    speaking.heard(1, &chunk("Already output text."), &record);
    tokio::time::advance(Duration::from_millis(10)).await;
    speaking.heard(
        1,
        &chunk("::browser-complete{title=\"Checked available workspace access\"}The workspace connection keeps timing out."),
        &record,
    );
    let (final_message, _) = speaking.end();
    assert_eq!(final_message, "The workspace connection keeps timing out.");

    let events = emitted.lock().unwrap();
    let summary: Vec<String> = events
        .iter()
        .filter_map(|did| match did {
            Did::Saying(text) => Some(format!("saying:{text}")),
            Did::Said(text) => Some(format!("said:{text}")),
            Did::Step { text, detail, .. } => {
                let kind = detail.as_ref().and_then(|d| d.kind);
                Some(format!("step:{kind:?}:{text}"))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        summary,
        [
            "saying:Already output text.",
            "said:Already output text.",
            "step:Some(Web):Checked available workspace access",
            "saying:The workspace connection keeps timing out.",
        ]
    );
}

#[test]
fn finish_stop_commits_uncommitted_streamed_words_before_stopping() {
    use std::{collections::BTreeMap, path::PathBuf};

    let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
    let record = {
        let emitted = emitted.clone();
        move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
    };
    let words = crate::agent::Words::default();
    let mut speaking = Speaking::new(words.clone(), None);
    let chunk = json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Already streamed answer." } });
    speaking.heard(1, &chunk, &record);

    let mut runner = Runner {
        step_times: Arc::default(),
        command: Vec::new(),
        start: Start {
            session: None,
            folders: Vec::new(),
            agent_session: None,
            outbox: PathBuf::new(),
            inbox: PathBuf::new(),
            attached: PathBuf::new(),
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
            env: BTreeMap::new(),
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
        doing: Doing::Prompted { turn: 1, wait: PromptWait::Response(1), speaking },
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
    runner.finish_stop(false);

    let events = emitted.lock().unwrap();
    let said_idx = events.iter().position(|d| matches!(d, Did::Said(t) if t == "Already streamed answer."));
    let stopped_idx = events.iter().position(|d| matches!(d, Did::Stopped));
    assert!(
        matches!((said_idx, stopped_idx), (Some(a), Some(b)) if a < b),
        "expected Did::Said before Did::Stopped, got {events:?}"
    );
}

#[tokio::test]
async fn antigravity_transcript_completes_subagents_mid_turn_and_turn_end_settles_remaining() {
    use std::{
        io::Write,
        sync::atomic::{AtomicU64, Ordering},
    };

    static SEQ: AtomicU64 = AtomicU64::new(1);
    let dir = std::env::temp_dir().join(format!(
        "icebow-acp-subagent-test-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("transcript.jsonl");

    let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
    let record = {
        let emitted = emitted.clone();
        move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
    };
    let words = crate::agent::Words::default();
    let speaking = Speaking::new(words.clone(), None);
    let mut runner = Runner {
        step_times: Arc::default(),
        command: vec!["agy".into(), "acp".into()],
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
        agy_transcript: Some(transcript::AgyTranscript::at_path(path.clone(), false)),
        subagent_poll_at: None,
        ran: Ran::default(),
        tool_calls: ToolCalls::default(),
        waiting: VecDeque::new(),
        pending_compact: None,
        steering: HashMap::new(),
        follow: VecDeque::new(),
        doing: Doing::Prompted { turn: 1, wait: PromptWait::Response(1), speaking },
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

    // Launch two Antigravity subagents whose ACP completion omits rawOutput (no conversationId).
    for (id, role) in [("sub_1", "Integration Test Pruner"), ("sub_2", "Protocol & Relay Test Pruner")] {
        runner
            .updated(
                None,
                &json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": id,
                    "name": "invoke_subagent",
                    "kind": "other",
                    "status": "in_progress",
                    "title": "invoke_subagent",
                    "rawInput": { "Role": role, "Prompt": format!("Prune for {role}") }
                }),
            )
            .await
            .unwrap();
        runner
            .updated(None, &json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed" }))
            .await
            .unwrap();
    }
    // Also launch a swarm worker that should survive across turns until explicitly killed.
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "sw_1",
                "name": "swarm",
                "kind": "other",
                "status": "in_progress",
                "title": "swarm",
                "rawInput": { "action": "add", "name": "worker-1", "brief": "Help." }
            }),
        )
        .await
        .unwrap();
    runner
        .updated(None, &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "sw_1", "status": "completed" }))
        .await
        .unwrap();

    assert!(runner.has_running_non_swarm_subagent());

    // Antigravity writes spawn receipts + completion of sub_1 to transcript.jsonl mid-turn.
    let mut file = std::fs::File::create(&path).unwrap();
    writeln!(
        file,
        r#"{{"step_index":20,"type":"PLANNER_RESPONSE","tool_calls":[{{"name":"invoke_subagent","args":{{"Role":"\"Integration Test Pruner\""}}}},{{"name":"invoke_subagent","args":{{"Role":"\"Protocol & Relay Test Pruner\""}}}}]}}"#
    )
    .unwrap();
    writeln!(
        file,
        r#"{{"step_index":21,"type":"GENERIC","content":"Created the following subagent:\n{{\"conversationId\":\"11111111-1111-1111-1111-111111111111\"}}"}}"#
    )
    .unwrap();
    writeln!(
        file,
        r#"{{"step_index":22,"type":"GENERIC","content":"Created the following subagent:\n{{\"conversationId\":\"22222222-2222-2222-2222-222222222222\"}}"}}"#
    )
    .unwrap();
    writeln!(
        file,
        r#"{{"step_index":23,"type":"SYSTEM_MESSAGE","content":"<SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-16T05:06:21Z sender=system priority=MESSAGE_PRIORITY_HIGH content=Subagent 11111111-1111-1111-1111-111111111111 has gone idle. This was the subagent's most recent response: Removed 9 low-value tests.\n</SYSTEM_MESSAGE>"}}"#
    )
    .unwrap();
    file.flush().unwrap();

    runner.poll_agy_transcript();
    {
        let events = emitted.lock().unwrap();
        assert!(
            events.iter().any(|d| matches!(
                d,
                Did::Step { detail: Some(detail), update: true, .. }
                    if detail.id == "sub_1"
                        && detail.status == icebow_proto::StepStatus::Done
                        && detail.output.as_deref() == Some("Removed 9 low-value tests.")
            )),
            "sub_1 should complete mid-turn with its result: {events:?}"
        );
        assert!(
            !events.iter().any(|d| matches!(
                d,
                Did::Step { detail: Some(detail), .. }
                    if detail.id == "sub_2" && detail.status == icebow_proto::StepStatus::Done
            )),
            "sub_2 must stay Running until it completes: {events:?}"
        );
    }

    // Finishing the turn settles sub_2 (no live subagent tasks) while carrying swarm worker sw_1.
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "All done." }
            }),
        )
        .await
        .unwrap();
    runner.answered(1, Ok(json!({ "stopReason": "end_turn" }))).await.unwrap();

    let events = emitted.lock().unwrap();
    let sub2_done_idx = events.iter().position(|d| {
        matches!(
            d,
            Did::Step { detail: Some(detail), update: true, .. }
                if detail.id == "sub_2" && detail.status == icebow_proto::StepStatus::Done
        )
    });
    let finished_idx = events.iter().position(|d| matches!(d, Did::Finished(t) if t == "All done."));
    assert!(
        matches!((sub2_done_idx, finished_idx), (Some(a), Some(b)) if a < b),
        "remaining non-swarm subagent must settle before Did::Finished: {events:?}"
    );
    assert!(!runner.running_subagents.is_empty(), "swarm worker sw_1 should remain carried across turns");
    assert!(
        !runner.running_subagents.has_running_non_swarm(),
        "no non-swarm subagents should leak into carried running_subagents"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// The folders of the projects named.
fn projects(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(|name| PathBuf::from(format!("/code/{name}"))).collect()
}

/// What `untold` puts ahead of the next words, and what is kept of that.
fn told_next(untold: &mut Untold) -> (String, Vec<Did>) {
    let mut said = Said { turn: 2, of: None, text: String::new(), files: Vec::new(), wakes: false };
    let kept = std::cell::RefCell::new(Vec::new());
    untold.go_before(&mut said, &|_, did| kept.borrow_mut().push(did));
    (said.text, kept.into_inner())
}

#[test]
fn projects_added_and_removed_are_told_net_and_once() {
    let first = projects(&["old"]);
    let mut untold = Untold::new(Projects { now: first.clone(), told: first, without: "Answer first.".into() });
    assert_eq!(told_next(&mut untold), Default::default());

    untold.projects_now(projects(&["old", "blutter"]));
    let (text, kept) = told_next(&mut untold);
    assert_eq!(text, "[Session context updated \u{2014} added repository: blutter (/code/blutter).]");
    assert_eq!(kept, [Did::ToldProjects { folders: projects(&["old", "blutter"]), afresh: false }]);
    assert_eq!(told_next(&mut untold), Default::default());

    // Adding then immediately removing the same repo before a turn cancels out.
    untold.projects_now(projects(&["old", "blutter", "api"]));
    untold.projects_now(projects(&["old", "blutter"]));
    assert_eq!(told_next(&mut untold), Default::default());

    // Multiple additions and a removal format cleanly.
    untold.projects_now(projects(&["blutter", "api", "web"]));
    assert_eq!(
        told_next(&mut untold).0,
        "[Session context updated \u{2014} added repositories: api (/code/api), web (/code/web); removed repository: old (/code/old).]"
    );

    // Back where it knew of fewer, it is told of the rest again.
    untold.knows(projects(&["blutter"]));
    assert_eq!(
        told_next(&mut untold).0,
        "[Session context updated \u{2014} added repositories: api (/code/api), web (/code/web).]"
    );
}

#[test]
fn what_goes_for_having_no_project_is_told_with_the_last_removed_and_taken_back_with_the_first_added() {
    const ADDED: &str = "[Session context updated \u{2014} added repository: api (/code/api).";
    const REMOVED: &str = "[Session context updated \u{2014} removed repository: api (/code/api).]";
    let (none, one) = (Vec::new, || projects(&["api"]));
    let first = |now, told, without: &str| told_next(&mut Untold::new(Projects { now, told, without: without.into() }));

    // As a session taken up again hears of what changed while no agent ran.
    assert_eq!(
        first(one(), none(), "Answer first.").0,
        format!("{ADDED} Guidance for having no project no longer applies.]")
    );
    assert_eq!(first(none(), one(), "Answer first.").0, format!("{REMOVED}\n\n[Icebow] Answer first."));
    assert_eq!(first(none(), none(), "Answer first."), Default::default());

    // With the words turned off, only the change itself is told.
    assert_eq!(first(one(), none(), "").0, format!("{ADDED}]"));
    assert_eq!(first(none(), one(), "").0, REMOVED);
}

#[tokio::test]
async fn ask_folders_updates_start_folders_immediately_and_queues_delta_mid_turn() {
    let words = super::super::Words::default();
    let speaking = Speaking::new(words.clone(), None);
    let mut runner = Runner {
        step_times: Arc::default(),
        command: Vec::new(),
        start: Start {
            session: None,
            folders: vec![PathBuf::from("/code/primary")],
            agent_session: Some("sess-1".into()),
            outbox: PathBuf::new(),
            inbox: PathBuf::new(),
            attached: PathBuf::new(),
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
        did: |_, _| {},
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
        doing: Doing::Prompted { turn: 1, wait: PromptWait::Response(1), speaking },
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
        untold: Untold::new(Projects {
            now: projects(&["primary"]),
            told: projects(&["primary"]),
            without: String::new(),
        }),
        sleep_guard: SleepGuard::default(),
    };

    runner
        .asked(Ask::Folders {
            folders: vec![PathBuf::from("/code/primary"), PathBuf::from("/code/blutter")],
            projects: projects(&["primary", "blutter"]),
        })
        .await
        .unwrap();

    assert_eq!(
        runner.start.folders,
        vec![PathBuf::from("/code/primary"), PathBuf::from("/code/blutter")],
        "start.folders must update immediately mid-turn so permission/Guardian roots include the added repo"
    );
    assert!(!runner.can_reconnect_for_folders_now(), "cannot reconnect while a turn is actively running");

    let mut next = Said { turn: 2, of: None, text: "Check blutter.py".into(), files: Vec::new(), wakes: false };
    let mut command = Said { text: "/review".into(), ..next.clone() };
    runner.untold.go_before(&mut command, &runner.did);
    assert_eq!(command.text, "/review", "nothing goes before a command, so the notice waits");
    runner.untold.go_before(&mut next, &runner.did);
    assert!(next.text.starts_with("[Session context updated \u{2014} added repository: blutter (/code/blutter).]"));
    assert!(next.text.ends_with("Check blutter.py"));
}

#[test]
fn substantive_progress_distinguishes_streaming_tool_output_from_empty_pings() {
    assert!(is_substantive_progress(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "c1",
        "status": "in_progress",
        "content": [{"type": "content", "content": {"type": "text", "text": "running 12/40 tests"}}]
    })));
    assert!(is_substantive_progress(&json!({
        "sessionUpdate": "agent_thought_chunk",
        "content": {"type": "text", "text": "Analyzing stack trace"}
    })));
    assert!(!is_substantive_progress(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "c1",
        "status": "in_progress"
    })));
    assert!(!is_substantive_progress(&json!({
        "sessionUpdate": "state_update",
        "state": "running"
    })));

    let mut speaking = Speaking::default();
    let emitted = std::cell::RefCell::new(Vec::new());
    let record = |_turn: u64, did: Did| emitted.borrow_mut().push(did);
    // First tool_call emits Did::Step (which updates last_heartbeat).
    speaking.heard(
        1,
        &json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "c1",
            "title": "Run tests",
            "kind": "execute",
            "status": "in_progress"
        }),
        &record,
    );
    assert!(emitted.borrow().iter().any(|d| matches!(d, Did::Step { .. })));
    emitted.borrow_mut().clear();

    // Force heartbeat window elapsed so streaming tool_call_update (suppressed by calls.rs)
    // emits Did::Heartbeat instead of looking silent.
    speaking.set_last_heartbeat(tokio::time::Instant::now() - HEARTBEAT - Duration::from_secs(1));
    speaking.heard(
        1,
        &json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "c1",
            "status": "in_progress",
            "rawOutput": "test ok\n"
        }),
        &record,
    );
    assert_eq!(emitted.borrow().as_slice(), &[Did::Heartbeat]);
}

#[tokio::test]
async fn deferred_mode_promotes_when_tier_loads_and_lost_restores_last_chosen() {
    let emitted = std::cell::RefCell::new(Vec::new());
    let record = |_turn: u64, did: Did| emitted.borrow_mut().push(did);
    let opt = |id: &str, cat: &str, values: &[&str], current: &str| AgentOption {
        id: id.into(),
        name: id.into(),
        about: String::new(),
        category: cat.into(),
        choices: values
            .iter()
            .map(|v| icebow_proto::OptionChoice { value: (*v).into(), name: (*v).into(), about: String::new() })
            .collect(),
        current: current.into(),
        chosen: String::new(),
    };
    let mut runner = Runner {
        step_times: Arc::default(),
        command: vec!["agy".into(), "acp".into()],
        start: Start {
            session: None,
            folders: Vec::new(),
            agent_session: None,
            outbox: PathBuf::new(),
            inbox: PathBuf::new(),
            attached: PathBuf::new(),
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
            words: super::super::Words::default(),
        },
        did: &record,
        session: None,
        options: vec![opt("mode", "mode", &["default", "accept-edits", "plan"], "default")],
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
        doing: Doing::Idle,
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
        last_chosen: vec![("mode".into(), "auto".into())],
        desired_model: None,
        active_said: None,
        retried_model_turn: None,
        last_model_error: None,
        needs_folder_reconnect: false,
        untold: Untold::default(),
        sleep_guard: SleepGuard::default(),
    };

    // Cold-start omitted tier-gated `auto`: defer it rather than dropping it.
    assert!(!wanted(&runner.options, "mode", "auto", false));
    runner.defer_unoffered("mode".into(), "auto".into());
    assert_eq!(runner.deferred_chosen, vec![("mode".into(), "auto".into())]);

    // An intermediate `current_mode_update` reporting `default` while `auto` is deferred must
    // not emit `Did::Switched` and overwrite the session's `auto` preference.
    runner.options[0].current = "plan".into();
    runner.updated(None, &json!({ "sessionUpdate": "current_mode_update", "currentModeId": "default" })).await.unwrap();
    assert!(
        !emitted.borrow().iter().any(|d| matches!(d, Did::Switched { .. })),
        "deferred mode must suppress spurious Did::Switched: {:?}",
        emitted.borrow()
    );

    // Once tier loads and `config_option_update` includes `auto`, `promote_deferred` re-queues
    // `("mode", "auto")` into `runner.chosen`.
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "config_option_update",
                "configOptions": [{
                    "id": "mode", "name": "Mode", "category": "mode", "type": "select",
                    "currentValue": "default",
                    "options": [
                        { "value": "default", "name": "Default" },
                        { "value": "accept-edits", "name": "Accept edits" },
                        { "value": "auto", "name": "Auto" },
                        { "value": "plan", "name": "Plan" }
                    ]
                }]
            }),
        )
        .await
        .unwrap();
    assert!(runner.deferred_chosen.is_empty());
    assert_eq!(runner.chosen, VecDeque::from(vec![("mode".into(), "auto".into())]));

    // After `lost()`, `runner.chosen` is restored from `runner.last_chosen` so a subsequent
    // `session/load` (which resets Antigravity's mode to `default`) re-applies `auto`.
    runner.chosen.clear();
    runner.lost();
    assert_eq!(runner.chosen, VecDeque::from(vec![("mode".into(), "auto".into())]));
}

#[tokio::test]
async fn config_updates_while_stopping_do_not_clobber_choices_and_empty_model_reply_requeues_effort() {
    let emitted = std::cell::RefCell::new(Vec::new());
    let record = |_turn: u64, did: Did| emitted.borrow_mut().push(did);
    let opt = |id: &str, cat: &str, values: &[&str], current: &str| AgentOption {
        id: id.into(),
        name: id.into(),
        about: String::new(),
        category: cat.into(),
        choices: values
            .iter()
            .map(|v| icebow_proto::OptionChoice { value: (*v).into(), name: (*v).into(), about: String::new() })
            .collect(),
        current: current.into(),
        chosen: String::new(),
    };
    let mut runner = Runner {
        step_times: Arc::default(),
        command: vec!["claude-agent-acp".into()],
        start: Start {
            session: None,
            folders: Vec::new(),
            agent_session: None,
            outbox: PathBuf::new(),
            inbox: PathBuf::new(),
            attached: PathBuf::new(),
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
            words: super::super::Words::default(),
        },
        did: &record,
        session: None,
        options: vec![
            opt("model", "model", &["default", "large"], "large"),
            opt("effort", "thought_level", &["low", "high"], "low"),
        ],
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
        doing: Doing::Idle,
        last: 1,
        answering: None,
        open: true,
        pending: Vec::new(),
        asked_for: 0,
        allowed: Allowed::new(Vec::new()),
        stopping: Some(tokio::time::Instant::now() + CANCEL_GRACE),
        allowed_while_planning: false,
        read_only_denied: None,
        acts_unasked: None,
        read_only_continuations: 0,
        plan_answered: false,
        confirm_model: false,
        last_chosen: vec![("model".into(), "large".into()), ("effort".into(), "low".into())],
        desired_model: Some(("model".into(), "large".into())),
        active_said: None,
        retried_model_turn: None,
        last_model_error: None,
        needs_folder_reconnect: false,
        untold: Untold::default(),
        sleep_guard: SleepGuard::default(),
    };

    // While `session/cancel` is unwinding, a stale `config_option_update` updates `options`
    // (so the next turn knows the agent's real state) without emitting `Did::Switched`.
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "config_option_update",
                "configOptions": [
                    {
                        "id": "model", "name": "Model", "category": "model", "type": "select",
                        "currentValue": "default",
                        "options": [{ "value": "default", "name": "Default" }, { "value": "large", "name": "Large" }]
                    },
                    {
                        "id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
                        "currentValue": "high",
                        "options": [{ "value": "low", "name": "Low" }, { "value": "high", "name": "High" }]
                    }
                ]
            }),
        )
        .await
        .unwrap();
    assert!(
        !emitted.borrow().iter().any(|d| matches!(d, Did::Switched { .. })),
        "stale update while stopping must not emit Did::Switched: {:?}",
        emitted.borrow()
    );
    assert_eq!(runner.last_chosen, vec![("model".into(), "large".into()), ("effort".into(), "low".into())]);
    assert_eq!(runner.options[0].current, "default");
    assert_eq!(runner.options[1].current, "high");

    // When a model switch returns an empty payload, any queued effort option has its `current`
    // cleared so `choose()` re-applies it rather than assuming the agent preserved it.
    runner.stopping = None;
    runner.options[1].current = "low".into();
    runner.chosen = VecDeque::from(vec![("effort".into(), "low".into())]);
    runner
        .chose(
            Choosing {
                asked: 1,
                option: "model".into(),
                value: "large".into(),
                deadline: tokio::time::Instant::now() + CONFIG_TIMEOUT,
            },
            Ok(json!({})),
        )
        .await;
    assert_eq!(runner.options[0].current, "large");
    assert!(wanted(&runner.options, "effort", "low", false));
}

#[tokio::test]
async fn set_read_only_false_restores_workspace_mode_from_last_chosen_or_codex_readonly() {
    let opt = |id: &str, category: &str, values: &[&str], current: &str| icebow_proto::AgentOption {
        id: id.into(),
        name: id.into(),
        category: category.into(),
        current: current.into(),
        choices: values
            .iter()
            .map(|v| icebow_proto::OptionChoice { value: (*v).into(), name: (*v).into(), about: String::new() })
            .collect(),
        ..icebow_proto::AgentOption::default()
    };
    let record = |_turn: u64, _did: Did| {};
    let mut runner = Runner {
        step_times: Arc::default(),
        command: Vec::new(),
        start: Start {
            session: None,
            folders: Vec::new(),
            agent_session: None,
            outbox: PathBuf::new(),
            inbox: PathBuf::new(),
            attached: PathBuf::new(),
            tool: None,
            allowed: Vec::new(),
            browser: None,
            desktop: None,
            told: String::new(),
            projects: Default::default(),
            instructions: Default::default(),
            before: None,
            guardian: false,
            read_only: true,
            env: std::collections::BTreeMap::new(),
            disabled_tools: Vec::new(),
            classifier: None,
            workspace_conflict: None,
            words: super::super::Words::default(),
        },
        did: &record,
        session: None,
        options: vec![opt("mode", "mode", &["default", "acceptEdits", "plan"], "default")],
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
        doing: Doing::Idle,
        last: 1,
        answering: None,
        open: true,
        pending: Vec::new(),
        asked_for: 0,
        allowed: Allowed::new(Vec::new()),
        stopping: None,
        allowed_while_planning: false,
        read_only_denied: Some("blocked".into()),
        acts_unasked: None,
        read_only_continuations: 2,
        plan_answered: false,
        confirm_model: false,
        last_chosen: vec![("mode".into(), "acceptEdits".into())],
        desired_model: None,
        active_said: None,
        retried_model_turn: None,
        last_model_error: None,
        needs_folder_reconnect: false,
        untold: Untold::default(),
        sleep_guard: SleepGuard::default(),
    };

    // Case 1: Claude-style options with preferred mode in `last_chosen`.
    runner.asked(Ask::SetReadOnly(false)).await.unwrap();
    assert!(!runner.start.read_only);
    assert!(runner.read_only_denied.is_none());
    assert_eq!(runner.read_only_continuations, 0);
    assert!(told_next(&mut runner.untold).0.contains("permissions changed to Workspace"));
    assert_eq!(runner.chosen.front(), Some(&("mode".into(), "acceptEdits".into())));

    // Case 2: Codex-style options stuck in `read-only` with no `last_chosen` mode.
    runner.start.read_only = true;
    runner.options = vec![opt("mode", "mode", &["read-only", "auto", "full-access"], "read-only")];
    runner.last_chosen.clear();
    runner.chosen.clear();
    runner.asked(Ask::SetReadOnly(false)).await.unwrap();
    assert_eq!(runner.chosen.front(), Some(&("mode".into(), "auto".into())));
}

#[tokio::test]
async fn trailing_executor_error_preserves_prose_and_fails_cleanly() {
    let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
    let record = {
        let emitted = emitted.clone();
        move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
    };
    let words = crate::agent::Words::default();
    let speaking = Speaking::new(words.clone(), None);
    let mut runner = Runner {
        step_times: Arc::default(),
        command: vec!["agy".into(), "acp".into()],
        start: Start {
            session: None,
            folders: Vec::new(),
            agent_session: None,
            outbox: PathBuf::new(),
            inbox: PathBuf::new(),
            attached: PathBuf::new(),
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
        doing: Doing::Prompted { turn: 1, wait: PromptWait::Response(1), speaking },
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

    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Restarted the test run. Waiting for completion. " }
            }),
        )
        .await
        .unwrap();
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {
                    "type": "text",
                    "text": "\u{26a0} agent executor error: generating and executing: request failed: Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse\": Service Unavailable"
                }
            }),
        )
        .await
        .unwrap();

    runner.answered(1, Ok(json!({ "stopReason": "end_turn" }))).await.unwrap();
    assert!(matches!(runner.doing, Doing::Idle));

    let events = emitted.lock().unwrap();
    assert!(
        events
            .iter()
            .any(|d| matches!(d, Did::Said(text) if text == "Restarted the test run. Waiting for completion.")),
        "leading prose before executor error must be preserved: {events:?}"
    );
    assert!(
        events.iter().any(|d| matches!(d, Did::Failed { why, retryable: true } if why.contains("Service Unavailable"))),
        "trailing executor error must surface as retryable Did::Failed: {events:?}"
    );
    assert!(
        !events.iter().any(|d| matches!(d, Did::Finished(_))),
        "trailing executor error must not finish cleanly as prose: {events:?}"
    );
}

#[tokio::test]
async fn idle_runner_auto_wakes_on_unsolicited_autonomous_updates_and_settles_cleanly() {
    let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
    let record = {
        let emitted = emitted.clone();
        move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
    };
    let words = crate::agent::Words::default();
    let mut runner = Runner {
        step_times: Arc::default(),
        command: vec!["agy".into(), "acp".into()],
        start: Start {
            session: None,
            folders: Vec::new(),
            agent_session: None,
            outbox: PathBuf::new(),
            inbox: PathBuf::new(),
            attached: PathBuf::new(),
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
        doing: Doing::Idle,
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

    // Stale completed tool_call_update or empty chunk must not falsely wake an idle session.
    runner
        .updated(None, &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "old-1", "status": "completed" }))
        .await
        .unwrap();
    runner
        .updated(None, &json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "" } }))
        .await
        .unwrap();
    assert!(matches!(runner.doing, Doing::Idle));
    assert!(emitted.lock().unwrap().is_empty());

    // Unsolicited tool_call while idle wakes into an implicit OnItsOwn turn with no premature
    // settle deadline while the tool call is still in flight.
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "auto-1",
                "title": "Run tests",
                "kind": "execute",
                "status": "in_progress"
            }),
        )
        .await
        .unwrap();
    assert!(matches!(runner.doing, Doing::OnItsOwn { implicit: true, implicit_settle_at: None, .. }));

    // Completing the tool call arms the quiet-settle timer.
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "auto-1",
                "status": "completed"
            }),
        )
        .await
        .unwrap();
    assert!(matches!(runner.doing, Doing::OnItsOwn { implicit: true, implicit_settle_at: Some(_), .. }));

    // Unsolicited prose streams immediately from the very first token and settles cleanly.
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Addressed `@codex`'s review " }
            }),
        )
        .await
        .unwrap();
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "and verified all tests pass." }
            }),
        )
        .await
        .unwrap();

    runner.finish_on_its_own();
    assert!(matches!(runner.doing, Doing::Idle));
    {
        let mut events = emitted.lock().unwrap();
        assert!(events.iter().any(|d| matches!(d, Did::Woke(_))), "expected Did::Woke: {events:?}");
        assert!(
            events.iter().any(|d| matches!(
                d,
                Did::Finished(text) if text == "Addressed `@codex`'s review and verified all tests pass."
            )),
            "expected complete autonomous reply without dropped opening chunks: {events:?}"
        );
        events.clear();
    }

    // If an explicit Ask::Turn races ahead while an implicit OnItsOwn is active, it immediately
    // yields back to Idle so the queued prompt can begin without waiting for quiet settle.
    runner
        .updated(
            None,
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Late autonomous chunk" }
            }),
        )
        .await
        .unwrap();
    assert!(matches!(runner.doing, Doing::OnItsOwn { implicit: true, .. }));
    runner
        .asked(Ask::Turn {
            turn: 2,
            of: None,
            text: "commit and pr".into(),
            files: Vec::new(),
            chosen: Vec::new(),
            origin_plugin: None,
            origin_meta: None,
        })
        .await
        .unwrap();
    assert!(matches!(runner.doing, Doing::Idle));
    assert_eq!(runner.waiting.len(), 1);
    assert_eq!(runner.waiting[0].text, "commit and pr");
}

#[tokio::test]
async fn shared_workspace_conflict_escalates_mutations_to_ask_while_allowing_reads() {
    let conflict = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
    let record = {
        let emitted = emitted.clone();
        move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
    };
    let root = std::path::PathBuf::from("/tmp/shared-repo");
    let mut runner = Runner {
        step_times: Arc::default(),
        command: Vec::new(),
        start: Start {
            session: None,
            folders: vec![root.clone()],
            agent_session: None,
            outbox: std::path::PathBuf::from("/tmp/outbox"),
            inbox: std::path::PathBuf::from("/tmp/inbox"),
            attached: std::path::PathBuf::from("/tmp/attached"),
            tool: None,
            allowed: Vec::new(),
            browser: None,
            desktop: None,
            told: String::new(),
            projects: Default::default(),
            instructions: Default::default(),
            before: None,
            guardian: true,
            read_only: false,
            env: std::collections::BTreeMap::new(),
            disabled_tools: Vec::new(),
            classifier: None,
            workspace_conflict: Some(crate::agent::WorkspaceConflictCheck(std::sync::Arc::new({
                let conflict = conflict.clone();
                move |_| conflict.load(std::sync::atomic::Ordering::Relaxed)
            }))),
            words: super::super::Words::default(),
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
        doing: Doing::Idle,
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

    let edit_req = json!({
        "toolCall": {
            "toolCallId": "edit-1",
            "kind": "edit",
            "title": "Edit src/lib.rs",
            "rawInput": { "path": "/tmp/shared-repo/src/lib.rs" }
        },
        "options": [
            { "optionId": "allow", "name": "Allow once", "kind": "allow_once" },
            { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
        ]
    });
    // While parent is running in the shared folder, file edit must escalate to Did::Asked
    // instead of being auto-approved by Guardian.
    runner.permission(json!(1), &edit_req).await.unwrap();
    {
        let mut events = emitted.lock().unwrap();
        let asked = events.iter().find_map(|d| match d {
            Did::Asked(req) => Some(req),
            _ => None,
        });
        let req = asked.expect("expected edit to escalate to Did::Asked during shared-workspace conflict");
        assert!(
            req.details.iter().any(|d| d.label == "Shared workspace"),
            "expected Shared workspace detail, got {:?}",
            req.details
        );
        events.clear();
    }

    // Read-only file inspection still goes through Guardian auto-allow even while parent is running.
    let read_req = json!({
        "toolCall": {
            "toolCallId": "read-1",
            "kind": "read",
            "title": "Read src/lib.rs",
            "rawInput": { "path": "/tmp/shared-repo/src/lib.rs" }
        },
        "options": [
            { "optionId": "allow", "name": "Allow once", "kind": "allow_once" },
            { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
        ]
    });
    let _ = runner.permission(json!(2), &read_req).await;
    {
        let mut events = emitted.lock().unwrap();
        assert!(
            events.iter().any(|d| matches!(d, Did::Step { text, .. } if text.starts_with("Guardian allowed:"))),
            "expected read to be Guardian-allowed while parent is running: {events:?}"
        );
        assert!(
            !events.iter().any(|d| matches!(d, Did::Asked(_))),
            "read must not prompt during shared-workspace conflict: {events:?}"
        );
        events.clear();
    }

    // Once parent is no longer running, edits auto-approve via Guardian again.
    conflict.store(false, std::sync::atomic::Ordering::Relaxed);
    let _ = runner.permission(json!(3), &edit_req).await;
    {
        let events = emitted.lock().unwrap();
        assert!(
            events.iter().any(|d| matches!(d, Did::Step { text, .. } if text.starts_with("Guardian allowed:"))),
            "expected edit to be Guardian-allowed once parent finishes: {events:?}"
        );
        assert!(
            !events.iter().any(|d| matches!(d, Did::Asked(_))),
            "edit must not prompt once parent finishes: {events:?}"
        );
    }
}

#[test]
fn what_came_before_goes_once_ahead_of_the_first_words_that_are_not_a_command() {
    let said = |text: &str, files: &[&str]| Said {
        turn: 2,
        of: None,
        text: text.into(),
        files: files.iter().map(PathBuf::from).collect(),
        wakes: false,
    };
    let before = |text: &str, files: &[&str]| crate::agent::Before {
        text: text.into(),
        files: files.iter().map(PathBuf::from).collect(),
        waits: false,
    };
    let told = std::cell::RefCell::new(Vec::new());
    let did = |turn, did| told.borrow_mut().push((turn, did));
    let mut untold = Untold::default();
    untold.owe(before("The person said: chart the tides", &["/a.csv", "/b.csv"]));
    untold.owe(before("The person said: /review", &["/b.csv"]));
    untold.access_changed(false);

    let mut command = said("/review", &["/c.csv"]);
    untold.go_before(&mut command, &did);
    assert_eq!((command.text.as_str(), command.files.len()), ("/review", 1));
    assert!(untold.owes_before() && told.borrow().is_empty(), "it is still to be told");

    let mut words = said("Go on", &["/a.csv", "/c.csv"]);
    untold.go_before(&mut words, &did);
    assert_eq!(
        words.text,
        "The person said: chart the tides\n\nThe person said: /review\n\n[Icebow] Sidecar permissions changed to \
         Workspace: you may now edit files and run commands.\n\nGo on"
    );
    assert_eq!(words.files, ["/a.csv", "/b.csv", "/c.csv"].map(PathBuf::from));
    assert_eq!(*told.borrow(), [(2, Did::BeforeWaits(false))]);

    let mut more = said("And on", &[]);
    untold.go_before(&mut more, &did);
    assert_eq!((more.text.as_str(), told.borrow().len()), ("And on", 1), "it is told once");
}

#[test]
fn a_command_is_told_from_a_path_and_from_words_about_one() {
    for command in ["/review", " /review the diff", "/code-review:run\nplease", "/mcp__github__triage 4"] {
        assert!(crate::agent::is_command(command), "{command}");
    }
    for words in ["", "/", "/ review", "/usr/bin is gone", "/2nd try", "see /review", "review"] {
        assert!(!crate::agent::is_command(words), "{words}");
    }
}

#[test]
fn scoped_words_follow_the_active_model_without_altering_the_request() {
    let source = crate::agent::InstructionSource(std::sync::Arc::new(|| {
        let mut scope = icebow_proto::ProviderInstructions::default();
        scope.for_model_mut("small").text = "Use rg".into();
        scope
    }));
    let mut option = AgentOption { id: "model".into(), current: "small".into(), ..Default::default() };
    let said = Said { turn: 1, of: None, text: "Find a file".into(), files: vec![], wakes: true };
    let first = said.prompt(false, std::slice::from_ref(&option), &source);
    let request = first[0]["text"].as_str().unwrap();
    assert!(request.contains("Use rg") && request.ends_with("Find a file"));
    assert_eq!(said.prompt(false, std::slice::from_ref(&option), &source), first);
    let command = Said { text: "/review the diff".into(), ..said.clone() };
    assert_eq!(command.prompt(false, std::slice::from_ref(&option), &source)[0]["text"], "/review the diff");
    option.current = "large".into();
    assert_eq!(said.prompt(false, &[option], &source)[0]["text"], "Find a file");
}
