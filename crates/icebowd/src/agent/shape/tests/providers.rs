use super::*;

#[test]
fn tool_calls_classify_into_semantic_step_kinds() {
    let mut turn = Turn::default();
    let kind_of = |turn: &mut Turn, update: &Value| {
        turn.shown(update).into_iter().find_map(|item| match item {
            Shown::Step { detail, .. } => detail.and_then(|d| d.kind),
            _ => None,
        })
    };

    assert_eq!(
        kind_of(
            &mut turn,
            &json!({ "sessionUpdate": "tool_call", "toolCallId": "k1", "name": "run_command", "kind": "execute", "status": "in_progress", "title": "cargo test", "rawInput": { "CommandLine": "cargo test" } })
        ),
        Some(StepKind::Command)
    );
    assert_eq!(
        kind_of(
            &mut turn,
            &json!({ "sessionUpdate": "tool_call", "toolCallId": "k2", "name": "read_file", "kind": "read", "status": "completed", "title": "Read main.rs", "rawInput": { "Path": "src/main.rs" } })
        ),
        Some(StepKind::Read)
    );
    assert_eq!(
        kind_of(
            &mut turn,
            &json!({ "sessionUpdate": "tool_call", "toolCallId": "k3", "name": "edit_file", "kind": "edit", "status": "completed", "title": "Edit main.rs", "rawInput": { "Path": "src/main.rs", "Target": "a", "Replacement": "b" } })
        ),
        Some(StepKind::Edit)
    );
    assert_eq!(
        kind_of(
            &mut turn,
            &json!({ "sessionUpdate": "tool_call", "toolCallId": "k4", "name": "grep_search", "kind": "search", "status": "completed", "title": "Search theme", "rawInput": { "Query": "theme" } })
        ),
        Some(StepKind::Search)
    );
    assert_eq!(
        kind_of(
            &mut turn,
            &json!({ "sessionUpdate": "tool_call", "toolCallId": "k5", "name": "search_web", "kind": "fetch", "status": "completed", "title": "Search NSH docs", "rawInput": { "query": "nsh" } })
        ),
        Some(StepKind::Web)
    );
    assert_eq!(
        kind_of(
            &mut turn,
            &json!({ "sessionUpdate": "tool_call", "toolCallId": "k6", "name": "call_mcp_tool", "kind": "other", "status": "completed", "title": "Used Docs from NSH", "_meta": { "is_mcp_tool_call": true }, "rawInput": { "ServerName": "nsh", "ToolName": "docs" } })
        ),
        Some(StepKind::Tool)
    );
    assert_eq!(
        kind_of(
            &mut turn,
            &json!({ "sessionUpdate": "tool_call", "toolCallId": "k7", "name": "invoke_subagent", "kind": "other", "status": "in_progress", "title": "invoke_subagent", "rawInput": { "Role": "Auditor" } })
        ),
        Some(StepKind::Subagent)
    );
    assert_eq!(
        kind_of(
            &mut turn,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "guardian_assessment:7f93",
                "kind": "think",
                "status": "in_progress",
                "title": "Guardian Review",
                "rawInput": { "action": { "type": "mcpToolCall", "server": "icebow", "toolName": "draw" } }
            })
        ),
        Some(StepKind::Guardian)
    );
    assert_eq!(
        kind_of(
            &mut turn,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "k8",
                "kind": "think",
                "status": "completed",
                "title": "Guardian Review"
            })
        ),
        Some(StepKind::Guardian)
    );
    assert_eq!(
        kind_of(
            &mut turn,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "k9",
                "kind": "think",
                "status": "completed",
                "title": "Checking required guidance"
            })
        ),
        Some(StepKind::Think)
    );
}

#[test]
fn browser_complete_directive_becomes_a_web_step_without_eating_surrounding_text() {
    let chunk =
        |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });

    // Exact reproduction of the Codex output: directive glued directly onto the following prose.
    let full = "::browser-complete{title=\"Checked available workspace access\"}The workspace connection keeps timing out before commands start. I haven\u{2019}t been able to inspect the source yet.";
    let mut one_shot = Turn::default();
    let shown = one_shot.shown(&chunk(full));
    assert_eq!(
        shown,
        vec![kind_step("Checked available workspace access", StepKind::Web), Shown::Busy(Some(WRITING.to_owned())),]
    );
    assert_eq!(
        one_shot.take_message(),
        "The workspace connection keeps timing out before commands start. I haven\u{2019}t been able to inspect the source yet."
    );

    // Feeding the exact same payload 1 char at a time produces the identical step and text,
    // without flashing any partial `::browser-complete{...` in `saying()`.
    let mut streamed = Turn::default();
    let mut streamed_steps = Vec::new();
    for ch in full.chars() {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        for item in streamed.shown(&chunk(s)) {
            if matches!(item, Shown::Step { .. } | Shown::Said(_)) {
                streamed_steps.push(item);
            }
        }
        if let Some(live) = streamed.saying() {
            assert!(!live.contains("::browser-complete"), "partial directive must never leak into live saying: {live}");
        }
    }
    assert_eq!(streamed_steps, vec![kind_step("Checked available workspace access", StepKind::Web)]);
    assert_eq!(
        streamed.take_message(),
        "The workspace connection keeps timing out before commands start. I haven\u{2019}t been able to inspect the source yet."
    );
}

#[test]
fn browser_complete_preserves_already_output_text_before_between_and_after_directives() {
    let chunk =
        |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });
    let mut turn = Turn::default();

    // Text already streamed before the directive arrives in a later chunk.
    let first = turn.shown(&chunk("I checked the recording."));
    assert_eq!(first, vec![Shown::Busy(Some(WRITING.to_owned()))]);
    assert_eq!(turn.saying().as_deref(), Some("I checked the recording."));

    // Directive arrives mid-stream, followed by prose containing braces `{ ... }`, then a second directive.
    let second = turn.shown(&chunk(
        "::browser-complete{title=\"Checked {foo} \\\"Icebow\\\" route\"}Look at `fn main() { ok }` ::browser-complete{id=\"2\" title='Retried workspace'}Still retrying.",
    ));
    assert_eq!(
        second,
        vec![
            Shown::Said("I checked the recording.".to_owned()),
            kind_step("Checked {foo} \"Icebow\" route", StepKind::Web),
            Shown::Said("Look at `fn main() { ok }`".to_owned()),
            kind_step("Retried workspace", StepKind::Web),
        ]
    );
    assert_eq!(turn.take_message(), "Still retrying.");
}

#[test]
fn browser_complete_empty_title_strips_cleanly_and_incomplete_or_code_directives_never_lose_text() {
    let chunk =
        |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });

    // Empty/missing title strips without emitting a blank step or splitting surrounding prose.
    let mut stripped = Turn::default();
    assert_eq!(stripped.shown(&chunk("Before::browser-complete{}After")), vec![Shown::Busy(Some(WRITING.to_owned()))]);
    assert_eq!(stripped.take_message(), "Before After");

    // Inline code and fenced code blocks preserve the literal directive verbatim.
    let mut code = Turn::default();
    let code_msg = "Explain `::browser-complete{title=\"In inline code\"}` and:\n```markdown\n::browser-complete{title=\"In fence\"}\n```\nDone.";
    let shown = code.shown(&chunk(code_msg));
    assert!(!shown.iter().any(|item| matches!(item, Shown::Step { .. })), "{shown:?}");
    assert_eq!(code.take_message(), code_msg);

    // Unclosed directive followed by newline, end-of-turn, tool_call, or external steer is never eaten.
    let mut unclosed_nl = Turn::default();
    let nl_msg = "Prefix ::browser-complete{title=\"Unclosed\nNext line with std::io::Read";
    let shown = unclosed_nl.shown(&chunk(nl_msg));
    assert!(!shown.iter().any(|item| matches!(item, Shown::Step { .. })), "{shown:?}");
    assert_eq!(unclosed_nl.take_message(), nl_msg);

    let mut unclosed_end = Turn::default();
    unclosed_end.shown(&chunk("Tail ::browser-complete{title=\"Cut off"));
    assert_eq!(unclosed_end.message(), "Tail ::browser-complete{title=\"Cut off");
    assert_eq!(unclosed_end.take_message(), "Tail ::browser-complete{title=\"Cut off");

    // Overlapping colons `:::browser-complete{...}` keep the extra `:` as prose before the step.
    let mut triple = Turn::default();
    let shown = triple.shown(&chunk(":::browser-complete{title=\"Checked\"}After"));
    assert_eq!(
        shown,
        vec![Shown::Said(":".to_owned()), kind_step("Checked", StepKind::Web), Shown::Busy(Some(WRITING.to_owned())),]
    );
    assert_eq!(triple.take_message(), "After");

    // External mid-turn steer (`words.take()`) flushes any pending prefix and never duplicates it later.
    let words = super::super::super::Words::default();
    let mut steered = Turn::with_words(words.clone());
    steered.shown(&chunk("Working on std::"));
    assert_eq!(words.take().as_deref(), Some("Working on std::"));
    steered.shown(&chunk("io::Read"));
    assert_eq!(steered.take_message(), "io::Read");
}

#[test]
fn codex_file_citation_code_comment_automation_update_and_proposed_plan_directives() {
    let chunk =
        |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });

    // Inline `:codex-file-citation` rewrites to Icebow clickable file chips without splitting prose.
    let mut cite = Turn::default();
    let shown = cite.shown(&chunk(
        "See :codex-file-citation{path=\"src/auth.rs\" line=\"42\"} and ::codex-file-citation{path=\"C:\\\\repo\\\\my file.rs\" start=\"10\" end=\"20\"} for details.",
    ));
    assert!(!shown.iter().any(|item| matches!(item, Shown::Step { .. })), "{shown:?}");
    assert_eq!(
        cite.take_message(),
        "See [@auth.rs:42](src/auth.rs#L42) and [@my file.rs:10-20](<C:/repo/my file.rs#L10-L20>) for details."
    );

    // `::code-comment` emits a Comment step with clickable StepFile and expandable body while preserving prior text.
    let mut comment = Turn::default();
    comment.shown(&chunk("Found one issue."));
    let shown = comment.shown(&chunk(
        "::code-comment{title=\"Null check missing\" priority=\"1\" path=\"src/auth.rs\" start=\"42\" end=\"48\" body=\"Guard against None before unwrapping.\"}Next check.",
    ));
    assert_eq!(
        shown,
        vec![
            Shown::Said("Found one issue.".to_owned()),
            Shown::Step {
                text: "[P1] Null check missing".to_owned(),
                detail: Some(StepDetail {
                    kind: Some(StepKind::Comment),
                    file: Some(StepFile { path: "src/auth.rs".to_owned(), lines: Some((42, 48)) }),
                    output: Some("Guard against None before unwrapping.".to_owned()),
                    ..StepDetail::default()
                }),
                update: false,
            },
        ]
    );
    assert_eq!(comment.take_message(), "Next check.");

    // `::automation-update` emits an Automation step (and single-colon works too).
    let mut auto = Turn::default();
    let shown = auto.shown(&chunk(":automation-update{title=\"Synced nightly triage\"}All set."));
    assert_eq!(
        shown,
        vec![kind_step("Synced nightly triage", StepKind::Automation), Shown::Busy(Some(WRITING.to_owned()))]
    );
    assert_eq!(auto.take_message(), "All set.");

    // `<proposed_plan>...</proposed_plan>` streamed 1 char at a time preserves pre/post text,
    // expands inline file citations inside the plan, and emits `Shown::Proposal`.
    let plan_input = "Ready to go.\n<proposed_plan>\n# Plan\n1. Update :codex-file-citation{path=\"src/main.rs\" line=\"9\"}\n</proposed_plan>\nLet me know.";
    let mut plan_turn = Turn::default();
    let mut plan_events = Vec::new();
    for ch in plan_input.chars() {
        let mut buf = [0u8; 4];
        for item in plan_turn.shown(&chunk(ch.encode_utf8(&mut buf))) {
            if matches!(item, Shown::Said(_) | Shown::Proposal(_) | Shown::Step { .. }) {
                plan_events.push(item);
            }
        }
    }
    assert_eq!(
        plan_events,
        vec![
            Shown::Said("Ready to go.".to_owned()),
            Shown::Proposal("# Plan\n1. Update [@main.rs:9](src/main.rs#L9)".to_owned()),
        ]
    );
    assert_eq!(plan_turn.take_message(), "Let me know.");

    // Unclosed `<proposed_plan>` is never eaten when the turn ends.
    let mut unclosed_plan = Turn::default();
    unclosed_plan.shown(&chunk("<proposed_plan>\n1. Partial"));
    assert_eq!(unclosed_plan.take_message(), "<proposed_plan>\n1. Partial");

    // `tool_call_update` that materializes a brand-new step commits prior streamed prose first.
    let mut pending_call = Turn::default();
    pending_call.shown(&json!({ "sessionUpdate": "tool_call", "toolCallId": "p1", "title": "Terminal", "kind": "execute", "rawInput": {}, "status": "pending" }));
    pending_call.shown(&chunk("About to run tests."));
    let shown = pending_call.shown(&json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "p1", "status": "in_progress",
        "title": "cargo test", "rawInput": { "command": "cargo test" }
    }));
    assert_eq!(shown.first(), Some(&Shown::Said("About to run tests.".to_owned())), "{shown:?}");
}

#[test]
fn acp_v2_plan_updates_messages_tool_calls_and_permissions_shape_cleanly() {
    let mut turn = Turn::default();

    // `plan_update` (items) populates to-dos, maps `cancelled` to Skipped, and emits a Plan step.
    let items = json!({
        "sessionUpdate": "plan_update",
        "plan": {
            "type": "items",
            "planId": "codex-structured-plan",
            "entries": [
                { "content": "Inspect dialect", "status": "completed", "priority": "medium" },
                { "content": "Wire ACP v2", "status": "in_progress", "priority": "high" },
                { "content": "Dropped step", "status": "cancelled", "priority": "low" }
            ]
        }
    });
    let shown = turn.shown(&items);
    assert_eq!(
        shown,
        vec![
            Shown::Todos(vec![
                Todo { text: "Inspect dialect".into(), state: TodoState::Done },
                Todo { text: "Wire ACP v2".into(), state: TodoState::Going },
                Todo { text: "Dropped step".into(), state: TodoState::Skipped },
            ]),
            kind_step("Wire ACP v2", StepKind::Plan),
        ]
    );

    // `plan_update` (markdown) emits Proposal once per distinct snapshot.
    let md1 = json!({
        "sessionUpdate": "plan_update",
        "plan": { "type": "markdown", "planId": "md-1", "content": "# Plan\n1. Step A" }
    });
    assert_eq!(turn.shown(&md1), vec![Shown::Proposal("# Plan\n1. Step A".into())]);
    assert!(turn.shown(&md1).is_empty(), "identical markdown snapshot does not re-emit");
    let md2 = json!({
        "sessionUpdate": "plan_update",
        "plan": { "type": "markdown", "planId": "md-1", "content": "# Plan\n1. Step A\n2. Step B" }
    });
    assert_eq!(turn.shown(&md2), vec![Shown::Proposal("# Plan\n1. Step A\n2. Step B".into())]);

    // `plan_removed` clears matching active items plan and ignores unrelated IDs.
    assert!(turn.shown(&json!({ "sessionUpdate": "plan_removed", "planId": "md-1" })).is_empty());
    assert_eq!(
        turn.shown(&json!({ "sessionUpdate": "plan_removed", "planId": "codex-structured-plan" })),
        vec![Shown::Todos(Vec::new())]
    );

    // Legacy `plan` also maps `cancelled` to Skipped.
    let legacy = turn.shown(&json!({
        "sessionUpdate": "plan",
        "entries": [{ "content": "Old step", "status": "cancelled" }]
    }));
    assert_eq!(legacy, vec![Shown::Todos(vec![Todo { text: "Old step".into(), state: TodoState::Skipped }])]);

    // ACP v2 `agent_message_chunk` followed by `agent_message` upsert with same `messageId` never duplicates text.
    let mut msg_turn = Turn::default();
    msg_turn.shown(&json!({
        "sessionUpdate": "agent_message_chunk",
        "messageId": "m1",
        "content": { "type": "text", "text": "Hello " }
    }));
    msg_turn.shown(&json!({
        "sessionUpdate": "agent_message",
        "messageId": "m1",
        "content": [{ "type": "text", "text": "Hello world." }]
    }));
    assert_eq!(msg_turn.message(), "Hello world.");

    // First-seen `tool_call_update` (ACP v2) commits prior prose and maps `update_plan` to StepKind::Plan.
    let shown = msg_turn.shown(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "u1",
        "name": "update_plan",
        "title": "Update plan",
        "status": "in_progress"
    }));
    assert_eq!(
        shown,
        vec![
            Shown::Said("Hello world.".into()),
            Shown::Step {
                text: "Update plan".into(),
                detail: Some(StepDetail {
                    id: "u1".into(),
                    status: StepStatus::Running,
                    kind: Some(StepKind::Plan),
                    ..StepDetail::default()
                }),
                update: false,
            },
            Shown::Busy(None),
        ]
    );

    // ACP v2 permission request with `subject: { type: "tool_call", toolCall: ... }` and top-level title/description.
    let perm = request(
        &json!({
            "sessionId": "s1",
            "title": "Run cargo test",
            "description": "Verify unit tests",
            "subject": {
                "type": "tool_call",
                "toolCall": { "toolCallId": "tc-v2", "kind": "execute", "rawInput": { "command": "cargo test" } }
            },
            "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }]
        }),
        1,
    );
    assert_eq!(perm.id, "tc-v2");
    assert_eq!(perm.title, "Verify unit tests");
    assert_eq!(perm.what.as_deref(), Some("Run cargo test"));
    assert_eq!(perm.choices.len(), 1);
}

#[test]
fn opencode_skill_read_edit_write_patch_search_and_web_steps_parse_cleanly() {
    let mut turn = Turn::default();

    // OpenCode v2 `skill`: pending -> in_progress (id) -> completed (<skill_content> stripped).
    assert_eq!(
        turn.shown(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "oc_skill_1",
            "name": "skill",
            "title": "skill",
            "kind": "other",
            "status": "pending",
            "rawInput": {}
        })),
        [Shown::Busy(Some("Loading skill\u{2026}".into()))]
    );
    let skill_running = turn.shown(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "oc_skill_1",
        "status": "in_progress",
        "kind": "other",
        "title": "skill",
        "rawInput": { "id": "android-reverse-engineering" }
    }));
    let Shown::Step { text, detail: Some(detail), update } = &skill_running[0] else {
        panic!("expected skill step: {skill_running:?}");
    };
    assert_eq!(text, "Load skill android-reverse-engineering");
    assert!(!update);
    assert_eq!(detail.kind, Some(StepKind::Read));
    assert_eq!(detail.status, StepStatus::Running);

    let skill_done = turn.shown(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "oc_skill_1",
        "status": "completed",
        "content": [{
            "type": "content",
            "content": {
                "type": "text",
                "text": "<skill_content name=\"android-reverse-engineering\">\n# Skill: android-reverse-engineering\n\nDecompile APKs.\n</skill_content>"
            }
        }],
        "rawOutput": { "metadata": { "name": "android-reverse-engineering", "directory": "/skills/android-reverse-engineering" } }
    }));
    let Shown::Step { text, detail: Some(detail), update } = &skill_done[0] else {
        panic!("expected completed skill step: {skill_done:?}");
    };
    assert_eq!(text, "Load skill android-reverse-engineering");
    assert!(update);
    assert_eq!(detail.status, StepStatus::Done);
    assert_eq!(detail.kind, Some(StepKind::Read));
    assert_eq!(detail.output.as_deref(), Some("# Skill: android-reverse-engineering\n\nDecompile APKs."));

    // OpenCode v1 `skill` without `name` field, carrying skill name in `rawInput.name` or `<skill_content>`.
    let v1_skill = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "oc_skill_v1",
        "title": "skill",
        "kind": "other",
        "status": "completed",
        "rawInput": { "name": "tdd" },
        "content": [{ "type": "content", "content": { "type": "text", "text": "<skill_content name=\"tdd\">\n# TDD\n</skill_content>" } }]
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &v1_skill[0] else { panic!("v1 skill step") };
    assert_eq!(text, "Load skill tdd");
    assert_eq!(detail.kind, Some(StepKind::Read));
    assert_eq!(detail.output.as_deref(), Some("# TDD"));

    // OpenCode v2 `read` with bare title `"read"` and v1 `read` with bare relative title `"API.md"`.
    let v2_read = turn.shown(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "oc_read_v2",
        "name": "read",
        "kind": "read",
        "status": "in_progress",
        "title": "read",
        "locations": [{ "path": "/repo/API.md" }],
        "rawInput": { "path": "API.md", "offset": 1, "limit": 50 }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &v2_read[0] else { panic!("v2 read step") };
    assert_eq!(text, "Read API.md");
    assert_eq!(detail.kind, Some(StepKind::Read));
    assert_eq!(detail.file, Some(StepFile { path: "API.md".into(), lines: Some((1, 50)) }));
    assert_eq!(detail.output, None);

    let v1_read = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "oc_read_v1",
        "kind": "read",
        "status": "completed",
        "title": "API.md",
        "rawInput": { "filePath": "/repo/API.md" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &v1_read[0] else { panic!("v1 read step") };
    assert_eq!(text, "Read API.md");
    assert_eq!(detail.kind, Some(StepKind::Read));
    assert_eq!(detail.file, Some(StepFile { path: "/repo/API.md".into(), lines: None }));

    // OpenCode `edit` uses camelCase `oldString`/`newString` and bare title `"edit"`.
    let edit = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "oc_edit",
        "name": "edit",
        "kind": "edit",
        "status": "in_progress",
        "title": "edit",
        "rawInput": { "path": "src/main.rs", "oldString": "let a = 1;\n", "newString": "let a = 2;\nlet b = 3;\n" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &edit[0] else { panic!("edit step") };
    assert_eq!(text, "Edit src/main.rs +2 -1");
    assert_eq!(detail.kind, Some(StepKind::Edit));
    assert!(detail.output.as_deref().unwrap_or_default().contains("- let a = 1;"));
    assert!(detail.output.as_deref().unwrap_or_default().contains("+ let b = 3;"));

    // OpenCode `write` with bare title `"write"`.
    let write = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "oc_write",
        "name": "write",
        "kind": "edit",
        "status": "completed",
        "title": "write",
        "rawInput": { "path": "src/new.rs", "content": "pub fn hi() {}\n" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &write[0] else { panic!("write step") };
    assert_eq!(text, "Write src/new.rs +1");
    assert_eq!(detail.kind, Some(StepKind::Edit));
    assert_eq!(detail.file, Some(StepFile { path: "src/new.rs".into(), lines: None }));

    // OpenCode multi-file `patch` / `apply_patch`.
    let patch = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "oc_patch",
        "name": "patch",
        "kind": "edit",
        "status": "completed",
        "title": "patch",
        "locations": [{ "path": "/repo/a.rs" }, { "path": "/repo/b.rs" }],
        "rawInput": {
            "patchText": "*** Begin Patch\n*** Update File: /repo/a.rs\n@@\n-old\n+new\n*** Add File: /repo/b.rs\n+added\n*** End Patch"
        }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &patch[0] else { panic!("patch step") };
    assert_eq!(text, "Edit 2 files +2 -1");
    assert_eq!(detail.kind, Some(StepKind::Edit));
    assert_eq!(detail.file, None, "multi-file patch does not pick a single file chip");

    // OpenCode `grep` and `glob` with bare tool names.
    let grep = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "oc_grep",
        "name": "grep",
        "kind": "search",
        "status": "completed",
        "title": "grep",
        "rawInput": { "pattern": "StepKind", "path": "src" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &grep[0] else { panic!("grep step") };
    assert_eq!(text, "Search StepKind in src");
    assert_eq!(detail.kind, Some(StepKind::Search));

    let glob = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "oc_glob",
        "name": "glob",
        "kind": "search",
        "status": "completed",
        "title": "glob",
        "rawInput": { "pattern": "**/*.rs", "path": "crates" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &glob[0] else { panic!("glob step") };
    assert_eq!(text, "Find **/*.rs in crates");
    assert_eq!(detail.kind, Some(StepKind::Search));

    // OpenCode `webfetch` and `websearch` (note: OpenCode sends `kind: "other"` for `websearch`).
    let fetch = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "oc_fetch",
        "name": "webfetch",
        "kind": "fetch",
        "status": "completed",
        "title": "webfetch",
        "rawInput": { "url": "https://example.com/docs" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &fetch[0] else { panic!("webfetch step") };
    assert_eq!(text, "Fetch https://example.com/docs");
    assert_eq!(detail.kind, Some(StepKind::Web));
    assert_eq!(detail.command.as_deref(), Some("https://example.com/docs"));

    let search = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "oc_websearch",
        "name": "websearch",
        "kind": "other",
        "status": "completed",
        "title": "websearch",
        "rawInput": { "query": "acp tool_call_update" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &search[0] else { panic!("websearch step") };
    assert_eq!(text, "Web search acp tool_call_update");
    assert_eq!(detail.kind, Some(StepKind::Web));
    assert_eq!(detail.command.as_deref(), Some("acp tool_call_update"));
}

#[test]
fn opencode_shell_subagent_todowrite_question_and_child_session_steps_parse_cleanly() {
    let mut turn = Turn::default();

    // OpenCode v2 `shell` pending call injects `{ "cwd": "/workspace" }` in `rawInput` before command arrives.
    assert_eq!(
        turn.shown(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "oc_sh_1",
            "name": "shell",
            "title": "shell",
            "kind": "execute",
            "status": "pending",
            "rawInput": { "cwd": "/workspace" }
        })),
        [Shown::Busy(Some("Running a command\u{2026}".into()))],
        "pending shell call with only cwd must not flash 'Run shell'"
    );
    let sh_running = turn.shown(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "oc_sh_1",
        "status": "in_progress",
        "kind": "execute",
        "title": "cargo test",
        "rawInput": { "command": "cargo test", "cwd": "/workspace" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &sh_running[0] else { panic!("shell running") };
    assert_eq!(text, "Run cargo test");
    assert_eq!(detail.status, StepStatus::Running);
    assert_eq!(detail.command.as_deref(), Some("cargo test"));
    assert_eq!(detail.cwd.as_deref(), Some("/workspace"));

    // Non-zero exit code in `rawOutput.metadata.exit` marks the shell step Failed.
    let sh_done = turn.shown(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "oc_sh_1",
        "status": "completed",
        "content": [{ "type": "content", "content": { "type": "text", "text": "test failed" } }],
        "rawOutput": { "metadata": { "exit": 1 } }
    }));
    let Shown::Step { detail: Some(detail), update, .. } = &sh_done[0] else { panic!("shell done") };
    assert!(update);
    assert_eq!(detail.exit_code, Some(1));
    assert_eq!(detail.status, StepStatus::Failed);

    // OpenCode v2 `subagent` and v1 `task` map to StepKind::Subagent with structured metadata.
    let sub = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "oc_sub_1",
        "name": "subagent",
        "title": "subagent",
        "kind": "think",
        "status": "completed",
        "rawInput": { "agent": "explore", "description": "Inspect ACP adapter", "prompt": "Check tool mapping" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &sub[0] else { panic!("opencode subagent") };
    assert_eq!(text, "Subagent \u{00b7} Inspect ACP adapter");
    assert_eq!(detail.kind, Some(StepKind::Subagent));
    assert_eq!(detail.status, StepStatus::Done);
    let meta = detail.subagent.as_ref().expect("subagent metadata");
    assert_eq!(meta.role, "Inspect ACP adapter");
    assert_eq!(meta.kind.as_deref(), Some("explore"));
    assert_eq!(meta.brief.as_deref(), Some("Check tool mapping"));

    let v1_task = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "oc_task_1",
        "title": "task",
        "kind": "think",
        "status": "completed",
        "rawInput": { "subagent_type": "general", "description": "Audit tests", "prompt": "Review tests" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &v1_task[0] else { panic!("opencode v1 task") };
    assert_eq!(text, "Subagent \u{00b7} Audit tests");
    assert_eq!(detail.kind, Some(StepKind::Subagent));

    // OpenCode `todowrite` populates `Shown::Todos` across pending -> in_progress -> completed without junk steps.
    assert_eq!(
        turn.shown(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "oc_todo_1",
            "name": "todowrite",
            "title": "todowrite",
            "kind": "other",
            "status": "pending",
            "rawInput": {}
        })),
        []
    );
    let todos_shown = turn.shown(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "oc_todo_1",
        "status": "in_progress",
        "title": "todowrite",
        "rawInput": {
            "todos": [
                { "content": "Inspect OpenCode ACP", "status": "completed" },
                { "content": "Update step parser", "status": "in_progress" },
                { "content": "Run cargo test", "status": "pending" }
            ]
        }
    }));
    assert_eq!(
        todos_shown,
        vec![
            Shown::Todos(vec![
                Todo { text: "Inspect OpenCode ACP".into(), state: TodoState::Done },
                Todo { text: "Update step parser".into(), state: TodoState::Going },
                Todo { text: "Run cargo test".into(), state: TodoState::Waiting },
            ]),
            kind_step("Update step parser", StepKind::Plan),
        ]
    );
    // Completed update omits `name`/`title`/`rawInput` in v2 and must not emit a stray step.
    assert_eq!(
        turn.shown(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "oc_todo_1",
            "status": "completed",
            "rawOutput": {
                "metadata": {
                    "todos": [
                        { "content": "Inspect OpenCode ACP", "status": "completed" },
                        { "content": "Update step parser", "status": "in_progress" },
                        { "content": "Run cargo test", "status": "pending" }
                    ]
                }
            }
        })),
        []
    );

    // OpenCode `question` tool is answered via elicitation and emits no step or raw "question" busy label.
    let q_shown = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "oc_q_1",
        "name": "question",
        "title": "question",
        "kind": "other",
        "status": "in_progress",
        "rawInput": { "questions": [{ "question": "Proceed?" }] }
    }));
    assert!(!q_shown.iter().any(|item| matches!(item, Shown::Step { .. })), "{q_shown:?}");
    assert!(!q_shown.contains(&Shown::Busy(Some("question".into()))), "{q_shown:?}");

    // Projected child-session tool calls preserve the child prefix cleanly.
    let child_read = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "ses_child:c1",
        "name": "read",
        "kind": "read",
        "status": "completed",
        "title": "Explore: read",
        "rawInput": { "path": "src/lib.rs" },
        "_meta": { "opencode/child-session": { "id": "ses_child", "parentID": "ses_root", "depth": 1, "title": "Explore" } }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &child_read[0] else { panic!("child read") };
    assert_eq!(text, "Explore: Read src/lib.rs");
    assert_eq!(detail.kind, Some(StepKind::Read));

    let child_shell = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "ses_child:c2",
        "name": "shell",
        "kind": "execute",
        "status": "completed",
        "title": "Explore: ls -la",
        "rawInput": { "command": "ls -la" },
        "_meta": { "opencode/child-session": { "id": "ses_child", "parentID": "ses_root", "depth": 1, "title": "Explore" } }
    }));
    let Shown::Step { text, .. } = &child_shell[0] else { panic!("child shell") };
    assert_eq!(text, "Explore: Run ls -la");
}

#[test]
fn other_acp_providers_pi_amp_omp_gemini_and_copilot_shape_cleanly() {
    let mut turn = Turn::default();

    // Pi (`pi-acp`): incremental chunks via `_meta.terminal_output.data`, and `oldText`/`newText` edits.
    turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "pi_sh",
        "title": "cargo check",
        "kind": "execute",
        "status": "in_progress",
        "rawInput": { "command": "cargo check" },
        "_meta": { "terminal_info": { "terminal_id": "pi_sh", "cwd": "/repo" } }
    }));
    turn.shown(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "pi_sh",
        "status": "in_progress",
        "_meta": { "terminal_output": { "terminal_id": "pi_sh", "data": "Compiling a\n" } }
    }));
    let pi_done = turn.shown(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "pi_sh",
        "status": "completed",
        "_meta": {
            "terminal_output": { "terminal_id": "pi_sh", "data": "Finished\n" },
            "terminal_exit": { "terminal_id": "pi_sh", "exit_code": 0 }
        }
    }));
    let Shown::Step { detail: Some(detail), .. } = &pi_done[0] else { panic!("pi bash") };
    assert_eq!(detail.output.as_deref(), Some("Compiling a\nFinished"));
    assert_eq!(detail.exit_code, Some(0));

    let pi_edit = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "pi_edit",
        "title": "edit",
        "kind": "edit",
        "status": "completed",
        "rawInput": { "path": "src/lib.rs", "oldText": "a\n", "newText": "a\nb\n" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &pi_edit[0] else { panic!("pi edit") };
    assert_eq!(text, "Edit src/lib.rs +1");
    assert_eq!(detail.kind, Some(StepKind::Edit));

    // Amp (`amp-acp`): colon-prefixed titles (`Bash: ...`, `read_file: ...`, `create_file: ...`, `WebFetch: ...`),
    // `old_str`/`new_str`, and `mcp__*` sent with `kind: "fetch"` must still classify as StepKind::Tool.
    let amp_bash = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "amp_1",
        "name": "Bash",
        "title": "Bash: git status",
        "kind": "execute",
        "status": "completed",
        "rawInput": { "cmd": "git status" }
    }));
    assert_eq!(new_step_texts(&amp_bash), ["Run git status"]);

    let amp_read = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "amp_2",
        "name": "read_file",
        "title": "read_file: src/main.rs",
        "kind": "read",
        "status": "completed",
        "rawInput": { "path": "src/main.rs" }
    }));
    assert_eq!(new_step_texts(&amp_read), ["Read src/main.rs"]);

    let amp_edit = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "amp_3",
        "name": "edit_file",
        "title": "edit_file: src/main.rs",
        "kind": "edit",
        "status": "completed",
        "rawInput": { "path": "src/main.rs", "old_str": "old\n", "new_str": "new1\nnew2\n" }
    }));
    assert_eq!(new_step_texts(&amp_edit), ["Edit src/main.rs +2 -1"]);

    let amp_fetch = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "amp_4",
        "name": "WebFetch",
        "title": "WebFetch: https://example.com",
        "kind": "fetch",
        "status": "completed",
        "rawInput": { "url": "https://example.com" }
    }));
    assert_eq!(new_step_texts(&amp_fetch), ["Fetch https://example.com"]);

    let amp_mcp = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "amp_5",
        "name": "mcp__linear__list_issues",
        "title": "mcp__linear__list_issues",
        "kind": "fetch",
        "status": "completed"
    }));
    let Shown::Step { detail: Some(detail), .. } = &amp_mcp[0] else { panic!("amp mcp") };
    assert_eq!(detail.kind, Some(StepKind::Tool));

    // OMP (`omp acp`): `"$ "` execute prefix, `_meta.intent`, `skill://` internal URLs (no broken file chip), `todo`.
    let omp_bash = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "omp_1",
        "name": "bash",
        "title": "$ ls -la",
        "kind": "execute",
        "status": "completed",
        "rawInput": { "command": "ls -la" }
    }));
    assert_eq!(new_step_texts(&omp_bash), ["Run ls -la"]);

    let omp_intent = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "omp_2",
        "name": "bash",
        "title": "$ cargo test --workspace",
        "kind": "execute",
        "status": "completed",
        "rawInput": { "command": "cargo test --workspace" },
        "_meta": { "intent": "Run workspace tests" }
    }));
    assert_eq!(new_step_texts(&omp_intent), ["Run workspace tests"]);

    let omp_skill = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "omp_3",
        "name": "read",
        "title": "skill://react",
        "kind": "read",
        "status": "completed",
        "rawInput": { "path": "skill://react" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &omp_skill[0] else { panic!("omp skill") };
    assert_eq!(text, "Load skill react");
    assert_eq!(detail.kind, Some(StepKind::Read));
    assert_eq!(detail.file, None, "skill:// URI must not create a broken file chip");

    let omp_todo = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "omp_4",
        "name": "todo",
        "title": "todo",
        "kind": "think",
        "status": "completed"
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &omp_todo[0] else { panic!("omp todo") };
    assert_eq!(text, "Update todos");
    assert_eq!(detail.kind, Some(StepKind::Plan));

    // Gemini CLI (`gemini --acp`): `_meta["gemini-cli"]["mcp"]` classifies as StepKind::Tool.
    let gemini_mcp = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "gem_1",
        "title": "Search issues",
        "kind": "other",
        "status": "completed",
        "_meta": { "gemini-cli": { "mcp": { "server_name": "linear", "tool_name": "search" } } }
    }));
    let Shown::Step { detail: Some(detail), .. } = &gemini_mcp[0] else { panic!("gemini mcp") };
    assert_eq!(detail.kind, Some(StepKind::Tool));
}

#[test]
fn latest_codex_claude_and_antigravity_tool_shapes_parse_cleanly() {
    let mut turn = Turn::default();

    // Codex `CollabAgentReporter` camelCase tools (`spawnAgent`, `sendInput`, `wait`, `closeAgent`, `resumeAgent`).
    let spawn = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "cx_spawn",
        "title": "spawnAgent",
        "kind": "other",
        "status": "in_progress",
        "rawInput": {
            "prompt": "Audit auth routes\nCheck token refresh.",
            "senderThreadId": "t_root",
            "receiverThreadIds": ["t_sub_1"]
        }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &spawn[0] else { panic!("codex spawnAgent") };
    assert_eq!(text, "Subagent \u{00b7} Audit auth routes");
    assert_eq!(detail.kind, Some(StepKind::Subagent));

    let msg = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "cx_msg",
        "title": "sendInput",
        "kind": "other",
        "status": "completed",
        "rawInput": { "prompt": "Also check OAuth", "receiverThreadIds": ["t_sub_1"] }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &msg[0] else { panic!("codex sendInput") };
    assert_eq!(text, "Message subagent");
    assert_eq!(detail.kind, Some(StepKind::Subagent));

    let wait = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "cx_wait",
        "title": "wait",
        "kind": "other",
        "status": "completed",
        "rawInput": { "receiverThreadIds": ["t_sub_1"] }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &wait[0] else { panic!("codex wait") };
    assert_eq!(text, "Wait for subagents");
    assert_eq!(detail.kind, Some(StepKind::Subagent));

    // Codex `SubagentActivityReporter` classifies as StepKind::Subagent instead of generic Other.
    let act = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "cx_act",
        "title": "Start subagent auditor",
        "kind": "other",
        "status": "in_progress",
        "rawInput": { "agentThreadId": "t_sub_2", "agentPath": "/root/auditor", "activityKind": "started" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &act[0] else { panic!("codex subagent activity") };
    assert_eq!(text, "Start subagent auditor");
    assert_eq!(detail.kind, Some(StepKind::Subagent));

    // Codex `WebSearchReporter` uses `kind: "search"` and should classify as StepKind::Web.
    let web = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "cx_web",
        "title": "Web search: rust acp",
        "kind": "search",
        "status": "completed",
        "rawInput": { "type": "webSearch", "query": "rust acp" }
    }));
    let Shown::Step { detail: Some(detail), .. } = &web[0] else { panic!("codex web search") };
    assert_eq!(detail.kind, Some(StepKind::Web));

    // Claude Code `Skill`, `AskUserQuestion`, `SendMessage`, `TaskList`, `TaskStop`, `Monitor`, `PowerShell`.
    let claude_skill = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "cl_skill",
        "name": "Skill",
        "title": "Load skill: commit",
        "kind": "other",
        "status": "completed",
        "rawInput": { "skill": "commit" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &claude_skill[0] else { panic!("claude skill") };
    assert_eq!(text, "Load skill commit");
    assert_eq!(detail.kind, Some(StepKind::Read));

    let claude_ask = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "cl_ask",
        "name": "AskUserQuestion",
        "title": "Asking for your input",
        "kind": "other",
        "status": "in_progress"
    }));
    assert!(!claude_ask.iter().any(|item| matches!(item, Shown::Step { .. })), "{claude_ask:?}");

    let claude_msg = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "cl_msg",
        "name": "SendMessage",
        "title": "SendMessage",
        "kind": "other",
        "status": "completed",
        "rawInput": { "to": "researcher", "message": "Check tests" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &claude_msg[0] else { panic!("claude SendMessage") };
    assert_eq!(text, "Message subagent \u{00b7} researcher");
    assert_eq!(detail.kind, Some(StepKind::Subagent));

    let claude_tasks = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "cl_tasks",
        "name": "TaskList",
        "title": "List tasks",
        "kind": "think",
        "status": "completed"
    }));
    let Shown::Step { detail: Some(detail), .. } = &claude_tasks[0] else { panic!("claude TaskList") };
    assert_eq!(detail.kind, Some(StepKind::Plan));

    // Antigravity `schedule` maps to StepKind::Automation with a clean label.
    let agy_timer = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "ag_sched",
        "name": "schedule",
        "title": "Run schedule",
        "kind": "other",
        "status": "completed",
        "rawInput": { "DurationSeconds": 60, "Prompt": "Check build" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &agy_timer[0] else { panic!("agy schedule") };
    assert_eq!(text, "Set a timer");
    assert_eq!(detail.kind, Some(StepKind::Automation));
}

#[test]
fn running_async_subagents_carry_across_turns_update_while_idle_and_settle_on_stop() {
    let mut turn1 = Turn::default();
    for (call_id, role, conv_id) in
        [("sub_1", "Icebowd Deadlock Auditor", "conv-1"), ("sub_2", "Startup Recovery Auditor", "conv-2")]
    {
        turn1.shown(&json!({
            "sessionUpdate": "tool_call", "toolCallId": call_id, "name": "invoke_subagent",
            "kind": "other", "status": "in_progress", "title": "invoke_subagent",
            "rawInput": { "TypeName": "research", "Role": role, "Prompt": "Audit icebowd." }
        }));
        turn1.shown(&json!({
            "sessionUpdate": "tool_call_update", "toolCallId": call_id, "status": "completed",
            "rawOutput": { "conversationId": conv_id }
        }));
    }

    // Turn 1 ends while both subagents are still running.
    let mut carried = turn1.take_running_subagents();
    assert!(!carried.is_empty());

    // While idle between turns, async_task_progress updates live activity and
    // async_task_state_update finishes sub_1 in place while leaving sub_2 running.
    let progress = carried.update(&json!({
        "sessionUpdate": "async_task_progress",
        "asyncTaskId": "conv-1",
        "name": "Icebowd Deadlock Auditor",
        "summary": "Inspecting lock ordering"
    }));
    assert!(progress.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), update: true, .. }
            if d.id == "sub_1"
                && d.status == StepStatus::Running
                && d.subagent.as_ref().and_then(|sub| sub.activity.as_deref()) == Some("Inspecting lock ordering")
    )));
    let done_one = carried.update(&json!({
        "sessionUpdate": "async_task_state_update",
        "asyncTaskId": "conv-1",
        "name": "Icebowd Deadlock Auditor",
        "state": "completed"
    }));
    assert!(done_one.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), update: true, .. } if d.id == "sub_1" && d.status == StepStatus::Done
    )));
    assert!(!carried.is_empty(), "sub_2 is still running");

    // Turn 2 inherits sub_2 so manage_subagents(list) or stop settles sub_2 using its original id.
    let mut turn2 = Turn::with_words_and_subagents(crate::agent::Words::default(), carried);
    let stopped = turn2.finish_running_subagents();
    assert!(stopped.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), update: true, .. } if d.id == "sub_2" && d.status == StepStatus::Done
    )));
    assert!(turn2.take_running_subagents().is_empty());
}

#[test]
fn async_task_spawned_binds_background_subagent_id_for_nameless_updates_and_results() {
    let mut turn = Turn::default();

    turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "cc_bg_1",
        "name": "Agent",
        "kind": "other",
        "status": "in_progress",
        "title": "Agent",
        "rawInput": {
            "description": "Background audit",
            "prompt": "Audit crate boundaries.",
            "run_in_background": true
        }
    }));
    turn.shown(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "cc_bg_1",
        "status": "completed"
    }));

    // Claude Code emits async_task_spawned with the task id and name, then subsequent
    // progress/state updates only carry asyncTaskId without repeating name.
    let bound = turn.shown(&json!({
        "sessionUpdate": "async_task_spawned",
        "asyncTaskId": "task-bg-9",
        "name": "Background audit",
        "taskType": "subagent"
    }));
    assert!(bound.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), update: true, .. }
            if d.id == "cc_bg_1"
                && d.status == StepStatus::Running
                && d.subagent.as_ref().and_then(|sub| sub.agent_id.as_deref()) == Some("task-bg-9")
    )));

    let progress = turn.shown(&json!({
        "sessionUpdate": "async_task_progress",
        "asyncTaskId": "task-bg-9",
        "description": "Inspecting icebow-proto"
    }));
    assert!(progress.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), update: true, .. }
            if d.id == "cc_bg_1"
                && d.status == StepStatus::Running
                && d.subagent.as_ref().and_then(|sub| sub.activity.as_deref()) == Some("Inspecting icebow-proto")
    )));

    let done = turn.shown(&json!({
        "sessionUpdate": "async_task_state_update",
        "asyncTaskId": "task-bg-9",
        "state": "completed",
        "summary": "All crate boundaries clean."
    }));
    assert!(done.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), update: true, .. }
            if d.id == "cc_bg_1"
                && d.status == StepStatus::Done
                && d.output.as_deref() == Some("All crate boundaries clean.")
                && d.subagent.as_ref().and_then(|sub| sub.activity.as_deref()).is_none()
    )));
}

#[test]
fn duplicate_role_subagents_with_distinct_ids_do_not_cross_complete() {
    let mut turn = Turn::default();
    for (call_id, conv_id) in [("dup_1", "conv-dup-1"), ("dup_2", "conv-dup-2")] {
        turn.shown(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": call_id,
            "name": "invoke_subagent",
            "kind": "other",
            "status": "in_progress",
            "title": "invoke_subagent",
            "rawInput": { "Role": "Test Pruner", "Prompt": format!("Prune {call_id}") }
        }));
        turn.shown(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": call_id,
            "status": "completed",
            "rawOutput": { "conversationId": conv_id }
        }));
    }

    let finished =
        turn.complete_subagent("conv-dup-1", Some("Test Pruner"), StepStatus::Done, Some("Pruned bucket 1.".into()));
    assert!(finished.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), update: true, .. }
            if d.id == "dup_1"
                && d.status == StepStatus::Done
                && d.output.as_deref() == Some("Pruned bucket 1.")
    )));
    assert!(
        !finished.iter().any(|s| matches!(s, Shown::Step { detail: Some(d), .. } if d.id == "dup_2")),
        "completing conv-dup-1 must not mark sibling conv-dup-2 with the same role as Done"
    );
    assert!(turn.has_running_non_swarm_subagent());
}

#[test]
fn backgrounded_command_step_settles_on_async_task_completion_and_across_turn_boundaries() {
    let mut turn = Turn::default();
    let started = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "cmd_clippy",
        "name": "run_command",
        "kind": "execute",
        "status": "in_progress",
        "title": "Run clippy on icebow-proto and icebow",
        "rawInput": {
            "CommandLine": "cargo clippy --no-deps -p icebow-proto -p icebow --lib --tests -- -D warnings",
            "toolSummary": "Run clippy on icebow-proto and icebow"
        }
    }));
    assert!(started.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), update: false, .. }
            if d.id == "cmd_clippy" && d.status == StepStatus::Running
    )));

    // Background task spawns for the running command, and prompt turn finishes while it runs.
    turn.shown(&json!({
        "sessionUpdate": "async_task_spawned",
        "asyncTaskId": "conv-1/task-253",
        "taskType": "command",
        "name": "Run clippy on icebow-proto and icebow"
    }));
    let mut carried = turn.take_running_subagents();
    assert!(!carried.is_empty(), "backgrounded command must carry across turn end");

    // When the background command completes while idle, the original step updates in place to Done.
    let done = carried.update(&json!({
        "sessionUpdate": "async_task_state_update",
        "asyncTaskId": "task-253",
        "state": "completed",
        "summary": "Finished dev profile in 33.85s"
    }));
    assert!(done.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), update: true, .. }
            if d.id == "cmd_clippy"
                && d.status == StepStatus::Done
                && d.output.as_deref() == Some("Finished dev profile in 33.85s")
    )));
    assert!(carried.is_empty());
}

#[test]
fn orphaned_running_command_step_settles_when_turn_ends_without_live_background_tasks() {
    let mut turn = Turn::default();
    turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "cmd_orphan",
        "name": "run_command",
        "kind": "execute",
        "status": "in_progress",
        "title": "Run clippy on icebow-proto and icebow",
        "rawInput": {
            "CommandLine": "cargo clippy",
            "toolSummary": "Run clippy on icebow-proto and icebow"
        }
    }));
    let settled = turn.finish_non_subagent_steps();
    assert!(settled.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), update: true, .. }
            if d.id == "cmd_orphan" && d.status == StepStatus::Done
    )));
}

#[test]
fn task_stop_formats_receipt_and_classifies_bash_vs_subagent() {
    let mut turn = Turn::default();
    let cmd = "git grep -n \"foo\"\nfind \"$HOME/.icebow\" -maxdepth 2";
    let receipt = json!({
        "message": format!("Successfully stopped task: bz26t37xq ({cmd})"),
        "task_id": "bz26t37xq",
        "task_type": "local_bash",
        "command": cmd,
    })
    .to_string();

    let started = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "ts_bash",
        "name": "TaskStop",
        "title": "TaskStop",
        "kind": "other",
        "status": "in_progress",
        "rawInput": { "task_id": "bz26t37xq" }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &started[0] else {
        panic!("expected start step, got {started:?}")
    };
    assert_eq!(text, "Stop task");
    assert_eq!(detail.kind, None);

    let done = turn.shown(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "ts_bash",
        "status": "completed",
        "content": [{ "type": "content", "content": { "type": "text", "text": receipt } }]
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &done[0] else { panic!("expected done step, got {done:?}") };
    assert_eq!(text, "Stop background command");
    assert_eq!(detail.kind, Some(StepKind::Command));
    assert_eq!(detail.command.as_deref(), Some(cmd));
    assert_eq!(detail.output.as_deref(), Some("Successfully stopped task: bz26t37xq"));

    // Structured `rawOutput` object without serialized `content` produces the same layout.
    let raw_obj = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "ts_bash_obj",
        "name": "TaskStop",
        "title": "TaskStop",
        "kind": "other",
        "status": "completed",
        "rawInput": { "task_id": "abc123" },
        "rawOutput": {
            "message": "Successfully stopped task: abc123 (sleep 60)",
            "task_id": "abc123",
            "task_type": "local_bash",
            "command": "sleep 60"
        }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &raw_obj[0] else {
        panic!("expected obj step, got {raw_obj:?}")
    };
    assert_eq!(text, "Stop background command");
    assert_eq!(detail.kind, Some(StepKind::Command));
    assert_eq!(detail.command.as_deref(), Some("sleep 60"));
    assert_eq!(detail.output.as_deref(), Some("Successfully stopped task: abc123"));

    // A subagent task_type keeps the subagent label and kind.
    let agent = turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "ts_agent",
        "name": "TaskStop",
        "title": "TaskStop",
        "kind": "other",
        "status": "completed",
        "rawInput": { "task_id": "ag_1" },
        "rawOutput": {
            "message": "Successfully stopped task: ag_1",
            "task_id": "ag_1",
            "task_type": "local_agent"
        }
    }));
    let Shown::Step { text, detail: Some(detail), .. } = &agent[0] else {
        panic!("expected agent step, got {agent:?}")
    };
    assert_eq!(text, "Stop subagent");
    assert_eq!(detail.kind, Some(StepKind::Subagent));
    assert_eq!(detail.command, None);
    assert_eq!(detail.output.as_deref(), Some("Successfully stopped task: ag_1"));

    // A duplicate trailing update does not revert the resolved label or kind.
    let trailing = turn.shown(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "ts_bash",
        "status": "completed"
    }));
    assert!(trailing.is_empty(), "expected no-op trailing update, got {trailing:?}");
}

#[test]
fn grok_builds_subagents_are_running_cards_until_they_end_and_waiting_for_them_is_no_step() {
    let mut turn = Turn::default();
    let spawn = |id: &str, name: &str, background: bool| {
        json!({
            "sessionUpdate": "tool_call", "toolCallId": id, "title": "spawn_subagent",
            "rawInput": { "description": name, "prompt": "Count its lines.", "background": background },
            "_meta": { "x.ai/tool": { "name": "spawn_subagent", "kind": "task" } }
        })
    };
    let card = |shown: Vec<Shown>| {
        let step = shown.into_iter().find_map(|one| match one {
            Shown::Step { text, detail: Some(detail), .. } => Some((text, detail.status, detail.output)),
            _ => None,
        });
        step.expect("a step")
    };

    let (text, status, _) = card(turn.shown(&spawn("left", "Count a.txt", true)));
    assert_eq!((text.as_str(), status), ("Subagent \u{b7} Count a.txt", StepStatus::Running));
    let receipt = "Subagent started in background.\nsubagent_id: child-a\ndescription: Count a.txt";
    turn.shown(&json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "left", "status": "completed",
        "content": [{ "type": "content", "content": { "type": "text", "text": receipt } }]
    }));
    assert!(turn.has_running_non_swarm_subagent(), "that it started is not that it ended");

    let waits = |ids: &[&str]| {
        json!({
            "sessionUpdate": "tool_call", "toolCallId": format!("wait-{}", ids.join("-")),
            "title": "get_command_or_subagent_output", "rawInput": { "task_ids": ids },
            "_meta": { "x.ai/tool": { "name": "get_command_or_subagent_output", "kind": "background_task_action" } }
        })
    };
    let steps = |shown: Vec<Shown>| shown.iter().filter(|one| matches!(one, Shown::Step { .. })).count();
    assert_eq!(steps(turn.shown(&waits(&["child-a"]))), 0);
    assert_eq!(steps(turn.shown(&waits(&["child-a", "command-1"]))), 1, "a command it waits for shows nowhere else");
    let notes =
        "\n\n<subagent_meta>id=child-a</subagent_meta>\n\n<subagent_result>\nsubagent_id: child-a\n</subagent_result>";
    let (_, _, output) = card(turn.shown(&json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "wait-child-a-command-1", "status": "completed",
        "title": "multi-wait (wait_all)",
        "rawOutput": { "type": "TaskOutput", "MultiResult": { "mode": "wait_all", "results": [
            { "task_id": "child-a", "output": format!("2 lines{notes}") },
            { "task_id": "command-1", "output": "Built." }
        ] } }
    })));
    assert_eq!(output.as_deref(), Some("2 lines\n\nBuilt."));

    let (_, status, output) = card(turn.shown(&json!({
        "sessionUpdate": "async_task_state_update", "asyncTaskId": "child-a", "taskType": "subagent",
        "state": "completed", "summary": "2 lines"
    })));
    assert_eq!((status, output.as_deref()), (StepStatus::Done, Some("2 lines")));

    let (_, status, _) = card(turn.shown(&spawn("waited", "Count b.txt", false)));
    assert_eq!(status, StepStatus::Running);
    let (_, status, output) = card(turn.shown(&json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "waited", "status": "completed",
        "content": [{ "type": "content", "content": { "type": "text",
            "text": "3 lines\n\n<subagent_meta>id=child-b</subagent_meta>" } }],
        "rawOutput": { "type": "SubagentCompleted", "output": "3 lines", "subagent_id": "child-b" }
    })));
    assert_eq!((status, output.as_deref()), (StepStatus::Done, Some("3 lines")));

    let asks = json!({
        "toolCallId": "waited", "title": "Count b.txt", "rawInput": { "description": "Count b.txt" },
        "_meta": { "x.ai/tool": { "name": "spawn_subagent", "kind": "task" } }
    });
    assert_eq!(call_title(&asks, None).as_deref(), Some("Subagent \u{b7} Count b.txt"));
}
