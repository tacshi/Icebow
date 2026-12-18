use icebow_proto::{
    AgentOption, ChoiceKind, CompactionStatus, CompactionTrigger, ContextUsage, OptionChoice, Request, StepFile,
    StepStatus, Todo, TodoState,
};
use serde_json::json;

use super::{
    calls::homely,
    requests::{ASKS, PLANNED},
    session::LONGEST_NAME,
    *,
};

#[test]
fn a_replay_gives_each_message_it_can_go_back_before_with_its_words_and_skips_icebow_s_own_questions() {
    let said = |id: &str, text: &str| json!({ "sessionUpdate": "user_message_chunk", "messageId": id, "content": { "type": "text", "text": text } });
    let point = |id: &str| {
        json!({ "sessionUpdate": "cursor_update", "cursorId": format!("before:{id}"),
            "capabilities": { "fork": {}, "rewind": {} },
            "anchor": { "type": "user_message", "messageId": id, "position": "before" } })
    };
    let mut replay = super::Replay::default();
    for update in [
        said("a", "Fix the tides"),
        said("b", "Guess what they say next"),
        point("b"),
        said("c", "Now the "),
        said("c", "moon"),
        point("c"),
    ] {
        replay.hear(&update);
    }
    let points = replay.points("Guess what they say next");
    assert_eq!(points.len(), 1);
    assert_eq!((points[0].0.as_str(), points[0].1.cursor.as_str()), ("Now the moon", "before:c"));
    assert!(points[0].1.fork && points[0].1.rewind);
}

fn plain_step(text: &str) -> Shown {
    Shown::Step { text: text.to_owned(), detail: None, update: false }
}

fn kind_step(text: &str, kind: StepKind) -> Shown {
    Shown::Step {
        text: text.to_owned(),
        detail: Some(StepDetail { kind: Some(kind), ..StepDetail::default() }),
        update: false,
    }
}

fn new_step_texts(shown: &[Shown]) -> Vec<String> {
    shown
        .iter()
        .filter_map(|item| match item {
            Shown::Step { text, update: false, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn the_names_codex_gives_its_thoughts_are_steps_and_a_thought_with_none_is_not() {
    let mut turn = Turn::default();
    let thought =
        |text: &str| json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": text } });
    let mut shown = Vec::new();
    for text in [
        "**Checking requ",
        "ired guidance**\n\nI need to look at the **AGENTS.md** first.",
        "\n\n**Reading the docs**\n\nThen",
    ] {
        shown.extend(turn.shown(&thought(text)));
    }
    assert_eq!(
        shown,
        vec![
            Shown::Busy(Some(THINKING.to_owned())),
            kind_step("Checking required guidance", StepKind::Think),
            Shown::Busy(None),
            kind_step("Reading the docs", StepKind::Think)
        ]
    );
    assert!(turn.shown(&thought("I should read the file before I change it.")).is_empty());
    assert_eq!(turn.message(), "");
}

#[test]
fn inline_bold_in_streamed_reasoning_does_not_become_think_steps() {
    let mut turn = Turn::default();
    let thought =
        |text: &str| json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": text } });
    // Token-by-token chain of thought (e.g. DeepSeek via OpenCode) with inline bold spans,
    // split `**` markers, bold-led prose lines, and multiple bold spans on one line.
    let chunks = [
        "We should check the ",
        "**",
        "offset",
        "**",
        " here.\n",
        "It does ",
        "**not**",
        " shift the ",
        "**start ",
        "column**",
        ".\n",
        "This might *",
        "*change",
        "**, but line wrapping for full content could shift cursor row? Row positions of earlier content do not depend on later content except ",
        "**later**",
        " rows.\n",
        "**offset** is calculated from the start column.\n",
        "**foo** and **bar**\n",
        "***\n",
        "****\n",
        "***bold italic***\n",
    ];
    let mut shown = Vec::new();
    for chunk in chunks {
        shown.extend(turn.shown(&thought(chunk)));
    }
    assert_eq!(shown, vec![Shown::Busy(Some(THINKING.to_owned()))]);

    // A genuine standalone bold heading (even split across `*` and `\r\n`) still becomes a Think step.
    let mut heading_shown = Vec::new();
    for chunk in ["  *", "*Inspecting ", "reflow**\r", "\n", "Body text."] {
        heading_shown.extend(turn.shown(&thought(chunk)));
    }
    assert_eq!(heading_shown, vec![kind_step("Inspecting reflow", StepKind::Think), Shown::Busy(None)]);

    // A tool call resets any unclosed thought line so later thoughts cannot stitch onto it.
    turn.shown(&thought("\n**unfinished"));
    turn.shown(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "t1",
        "name": "read",
        "kind": "read",
        "title": "Read Screen.zig",
        "status": "in_progress",
        "rawInput": { "path": "Screen.zig" }
    }));
    assert!(new_step_texts(&turn.shown(&thought(" bold**\n"))).is_empty());

    // A very long line without newlines stays skipped rather than resetting to line-start.
    let long = format!("{} **not a heading**\n", "a".repeat(600));
    assert!(new_step_texts(&turn.shown(&thought(&long))).is_empty());
}

#[test]
fn the_name_an_agent_gives_its_session_is_one_plain_line() {
    let info = |title: Value| json!({ "sessionUpdate": "session_info_update", "title": title });
    assert_eq!(session_name(&info(json!("Fix the tax totals"))).as_deref(), Some("Fix the tax totals"));
    assert_eq!(
        session_name(&info(json!("  \u{201c}Fix the\n tax totals.\u{201d} "))).as_deref(),
        Some("Fix the tax totals")
    );
    assert_eq!(session_name(&info(json!("   "))), None);
    assert_eq!(session_name(&info(Value::Null)), None);
    assert_eq!(session_name(&json!({ "sessionUpdate": "session_info_update", "_meta": {} })), None);
    assert_eq!(session_name(&json!({ "sessionUpdate": "plan", "title": "Fix the tax totals" })), None);
    let long = session_name(&info(json!("word ".repeat(40)))).unwrap();
    assert!(long.ends_with('\u{2026}') && long.chars().count() <= LONGEST_NAME + 1, "{long}");
}

#[test]
fn a_call_named_in_an_update_becomes_one_step() {
    let mut turn = Turn::default();
    let open = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Edit", "kind": "edit", "rawInput": {}, "status": "pending" });
    assert_eq!(turn.step(&open), None);
    let named = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "title": "Edit calc.py", "rawInput": { "file_path": "/repo/calc.py" } });
    let emitted = turn.step(&named).unwrap();
    assert_eq!(emitted.text, "Edit calc.py");
    assert!(!emitted.update);
    let more = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "title": "Edit calc.py", "status": "completed" });
    let completed = turn.step(&more).unwrap();
    assert!(completed.update);
    assert_eq!(completed.detail.as_ref().map(|d| d.status), Some(StepStatus::Done));
}

#[test]
fn a_command_reads_as_what_it_is_for() {
    let mut turn = Turn::default();
    let recorded = [
        json!({ "toolCallId": "toolu_01Vnn", "sessionUpdate": "tool_call", "name": "Bash", "rawInput": {}, "status": "pending", "title": "Terminal", "kind": "execute" }),
        json!({ "toolCallId": "toolu_01Vnn", "sessionUpdate": "tool_call_update", "rawInput": { "command": "cd /code/tide-tables && ls -la && cat README* && echo ---- && cat tides.csv" }, "title": "cd /code/tide-tables && ls -la && cat README* && echo ---- && cat tides.csv" }),
        json!({ "toolCallId": "toolu_01Vnn", "sessionUpdate": "tool_call_update", "rawInput": { "command": "ls -la && cat README* && echo ---- && cat tides.csv", "description": "List files and show README and tides.csv" }, "title": "ls -la && cat README* && echo ---- && cat tides.csv" }),
        json!({ "toolCallId": "toolu_01Vnn", "sessionUpdate": "tool_call_update" }),
        json!({ "toolCallId": "toolu_01Vnn", "sessionUpdate": "tool_call_update", "status": "completed" }),
    ];
    let steps: Vec<String> = recorded
        .iter()
        .filter_map(|update| turn.step(update))
        .filter(|emitted| !emitted.update)
        .map(|emitted| emitted.text)
        .collect();
    assert_eq!(steps, ["List files and show README and tides.csv"]);
}

#[test]
fn a_command_with_no_purpose_is_said_to_be_run_and_a_long_one_is_cut() {
    let mut turn = Turn::default();
    let open = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Terminal", "kind": "execute", "rawInput": {} });
    assert_eq!(turn.step(&open), None);
    let named = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "title": "python3 -m unittest", "rawInput": { "command": "python3 -m unittest" } });
    assert_eq!(turn.step(&named), None);
    let going = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "in_progress" });
    assert_eq!(turn.step(&going).map(|s| s.text).as_deref(), Some("Run python3 -m unittest"));
    let long = format!("cargo test {}", "--package one ".repeat(20));
    let at_once = json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": long, "kind": "execute", "rawInput": { "command": long } });
    let shown = turn.step(&at_once).unwrap().text;
    assert!(
        shown.starts_with("Run cargo test --package one") && shown.ends_with('…') && shown.chars().count() <= STEP + 1,
        "{shown}"
    );
}

#[test]
fn a_picture_a_tool_gives_back_is_shown_once_with_the_file_it_was_read_from() {
    let mut turn = Turn::default();
    let read = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read shot.png", "kind": "read", "rawInput": { "file_path": "/code/out/shot.png" } });
    assert_eq!(new_step_texts(&turn.shown(&read)), ["Read shot.png"]);
    let image =
        json!({ "type": "content", "content": { "type": "image", "mimeType": "image/png", "data": "iVBORw==" } });
    let done =
        json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed", "content": [image] });
    let picture = super::super::Picture {
        kind: "image/png".to_owned(),
        bytes: vec![0x89, b'P', b'N', b'G'],
        read: Some("/code/out/shot.png".to_owned()),
    };
    assert_eq!(turn.shown(&done), [Shown::Picture(picture)]);
    assert_eq!(turn.shown(&done), [], "a picture is not shown again");
}

#[test]
fn a_picture_codex_views_by_its_path_is_taken_from_the_file_at_once_and_a_link_to_other_files_is_not() {
    let folder = std::env::temp_dir().join(format!("icebow-viewed-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let shot = folder.join("screen shot.png");
    std::fs::write(&shot, [0x89, b'P', b'N', b'G']).unwrap();
    let notes = folder.join("notes.txt");
    std::fs::write(&notes, "tides").unwrap();
    let path = shot.to_string_lossy().into_owned();
    let viewed = |id: &str, uri: &str| {
        let link = json!({ "type": "content", "content": { "type": "resource_link", "name": uri, "uri": uri } });
        json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": format!("View Image {uri}"), "kind": "read",
            "status": "completed", "rawInput": { "path": uri }, "content": [link] })
    };
    let picture = super::super::Picture {
        kind: "image/png".to_owned(),
        bytes: vec![0x89, b'P', b'N', b'G'],
        read: Some(path.clone()),
    };
    let mut turn = Turn::default();
    let shown = turn.shown(&viewed("v1", &path));
    assert_eq!(shown.last(), Some(&Shown::Picture(picture.clone())), "{shown:?}");
    let address = crate::attached::address(&shot);
    assert!(turn.shown(&viewed("v2", &address)).contains(&Shown::Picture(picture)));
    let other = turn.shown(&viewed("v3", &notes.to_string_lossy()));
    assert!(!other.iter().any(|shown| matches!(shown, Shown::Picture(_))), "{other:?}");
    let gone = turn.shown(&viewed("v4", &folder.join("gone.png").to_string_lossy()));
    assert!(!gone.iter().any(|shown| matches!(shown, Shown::Picture(_))), "{gone:?}");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_picture_given_whole_is_not_shown_again_from_the_file_it_names() {
    let mut turn = Turn::default();
    let image =
        json!({ "type": "content", "content": { "type": "image", "mimeType": "image/png", "data": "iVBORw==" } });
    let link =
        json!({ "type": "content", "content": { "type": "resource_link", "name": "/tmp/x.png", "uri": "/tmp/x.png" } });
    let (uri, path) = if cfg!(windows) {
        ("file:///C:/code/out/plot.png", r"C:\code\out\plot.png")
    } else {
        ("file:///code/out/plot.png", "/code/out/plot.png")
    };
    let embedded = json!({ "type": "content", "content": { "type": "resource",
        "resource": { "uri": uri, "mimeType": "image/png", "blob": "iVBORw==" } } });
    let done = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Plot", "kind": "other",
        "status": "completed", "content": [image, link, embedded] });
    let pictures: Vec<Option<String>> = turn
        .shown(&done)
        .into_iter()
        .filter_map(|shown| match shown {
            Shown::Picture(picture) => Some(picture.read),
            _ => None,
        })
        .collect();
    assert_eq!(pictures, [None, Some(path.to_owned())]);
}

#[test]
fn a_call_never_named_shows_as_it_was_opened_and_a_tool_search_never_shows() {
    let mut turn = Turn::default();
    let open =
        json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Fetch", "kind": "fetch", "rawInput": {} });
    assert_eq!(turn.step(&open), None);
    let done = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" });
    assert_eq!(turn.step(&done).map(|s| s.text).as_deref(), Some("Fetch"));
    let search = json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "ToolSearch", "kind": "other", "rawInput": {} });
    assert_eq!(turn.step(&search), None);
    let found = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t2", "status": "completed" });
    assert_eq!(turn.step(&found), None);
}

#[test]
fn a_to_do_list_is_shown_whole_each_time_it_changes() {
    let mut turn = Turn::default();
    let list = |second: &str| {
        json!({ "sessionUpdate": "plan", "entries": [
            { "content": "Find every use of postcode", "status": "completed" },
            { "content": "Rename the field", "status": second },
            { "content": "Run the tests", "status": "pending" } ] })
    };
    let item = |text: &str, state| Todo { text: text.to_owned(), state };
    let shown = turn.shown(&list("in_progress"));
    assert_eq!(
        shown[0],
        Shown::Todos(vec![
            item("Find every use of postcode", TodoState::Done),
            item("Rename the field", TodoState::Going),
            item("Run the tests", TodoState::Waiting),
        ])
    );
    assert_eq!(shown[1], kind_step("Rename the field", StepKind::Plan));
    assert_eq!(turn.shown(&list("in_progress")), [], "the same list again shows nothing");
    let done = turn.shown(&list("completed"));
    assert!(matches!(&done[..], [Shown::Todos(items)] if items[1].state == TodoState::Done));
}

#[test]
fn the_steps_antigravity_keeps_with_its_own_tool_are_its_to_dos_and_the_call_no_step() {
    let mut turn = Turn::default();
    let steps = |second: &str| {
        json!({ "steps": [
            { "status": "done", "title": "Create a.txt" },
            { "status": second, "title": "Create b.txt" },
            { "status": "pending", "title": "List the folder" } ] })
    };
    let call = |kind: &str, status: &str, second: &str| {
        json!({ "sessionUpdate": kind, "toolCallId": "call_11128023967374919546", "name": "update_steps",
            "args": steps(second), "status": status, "kind": "other", "title": "Run update_steps",
            "rawInput": steps(second) })
    };
    let item = |text: &str, state| Todo { text: text.to_owned(), state };
    assert_eq!(
        turn.shown(&call("tool_call", "in_progress", "in_progress")),
        [
            Shown::Todos(vec![
                item("Create a.txt", TodoState::Done),
                item("Create b.txt", TodoState::Going),
                item("List the folder", TodoState::Waiting),
            ]),
            kind_step("Create b.txt", StepKind::Plan),
        ]
    );
    assert_eq!(turn.shown(&call("tool_call_update", "completed", "in_progress")), []);
    let bare = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "call_11128023967374919546",
        "name": "update_steps", "status": "completed", "kind": "other", "title": "Run update_steps" });
    assert_eq!(turn.shown(&bare), []);
    let done = turn.shown(&call("tool_call", "in_progress", "done"));
    assert!(matches!(&done[..], [Shown::Todos(items)] if items[1].state == TodoState::Done), "{done:?}");
    for (status, state) in [("skipped", TodoState::Skipped), ("failed", TodoState::Failed)] {
        let over = turn.shown(&call("tool_call", "in_progress", status));
        assert!(matches!(&over[..], [Shown::Todos(items)] if items[1].state == state), "{status}: {over:?}");
    }
}

#[test]
fn the_last_message_is_what_was_said_after_the_last_tool() {
    let mut turn = Turn::default();
    let says =
        |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });
    assert_eq!(turn.shown(&says("I'll look at the tests first.")), [Shown::Busy(Some(WRITING.into()))]);
    let read = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read cart.spec.ts", "kind": "read", "rawInput": { "path": "cart.spec.ts" } });
    let after_read = turn.shown(&read);
    assert_eq!(after_read[0], Shown::Said("I'll look at the tests first.".into()));
    assert_eq!(new_step_texts(&after_read), ["Read cart.spec.ts"]);
    assert_eq!(after_read[2], Shown::Busy(None));
    let run = json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "Run it", "kind": "other", "rawInput": { "n": 50 } });
    assert_eq!(turn.shown(&run), [plain_step("Run it")]);
    turn.shown(&says("The timer was the cause. "));
    turn.shown(&says("It is fixed."));
    assert_eq!(turn.message(), "The timer was the cause. It is fixed.");
}

#[test]
fn a_call_of_icebows_own_tool_is_no_step_by_its_title_or_by_its_name() {
    let mut turn = Turn::default();
    let by_title = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "mcp__icebow__start_session", "kind": "other", "rawInput": { "computer": "The studio PC" } });
    assert_eq!(turn.shown(&by_title), [Shown::Busy(Some("Working in another session\u{2026}".into()))]);
    let named = json!({ "claudeCode": { "toolName": "mcp__icebow__list_computers" } });
    let by_name = json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "List computers", "kind": "other", "rawInput": { "all": true }, "_meta": named });
    assert_eq!(turn.shown(&by_name), [Shown::Busy(Some("Looking at your computers\u{2026}".into()))]);
    let lazy_claim = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "t3",
        "name": "call_mcp_tool",
        "title": "MCP Tool claim",
        "kind": "other",
        "rawInput": { "ServerName": "icebow", "ToolName": "claim", "Arguments": { "what": "the screen", "why": "check UI" } }
    });
    assert_eq!(turn.shown(&lazy_claim), [Shown::Busy(Some("Claiming it\u{2026}".into()))]);
}

#[test]
fn what_the_agent_is_busy_with_between_steps_is_told_once_as_it_changes() {
    let mut turn = Turn::default();
    let says =
        json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Here's the sketch:" } });
    assert_eq!(turn.shown(&says), [Shown::Busy(Some("Writing\u{2026}".into()))]);
    assert_eq!(turn.shown(&says), []);
    let named = json!({ "claudeCode": { "toolName": "mcp__icebow__draw" } });
    let draw = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "mcp__icebow__draw", "kind": "other", "rawInput": {}, "status": "pending", "_meta": named });
    let drawing = Shown::Busy(Some("Drawing\u{2026}".into()));
    assert_eq!(turn.shown(&draw), [Shown::Said("Here's the sketch:Here's the sketch:".into()), drawing]);
    let titled = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "title": "mcp__icebow__draw", "rawInput": { "title": "The dialog" } });
    assert_eq!(turn.shown(&titled), []);
    let drawn = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" });
    assert_eq!(turn.shown(&drawn), [Shown::Busy(Some(WORKING.into()))]);
    let thinks = json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Now the" } });
    assert_eq!(turn.shown(&thinks), [Shown::Busy(Some(THINKING.into()))]);
    turn.shown(&says);
    let read =
        json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "Read", "kind": "read", "rawInput": {} });
    assert_eq!(turn.shown(&read)[1..], [Shown::Busy(Some("Reading\u{2026}".into()))]);
}

#[test]
fn a_call_of_icebows_own_tool_as_codex_tells_it_is_no_step_and_is_what_the_agent_is_busy_with_until_it_ends() {
    let mut turn = Turn::default();
    let input = json!({ "server": "icebow", "tool": "start_session", "arguments": { "request": "Build it" } });
    let begun = json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "mcp.icebow.start_session", "kind": "execute", "status": "in_progress", "rawInput": input });
    assert_eq!(turn.shown(&begun), [Shown::Busy(Some("Working in another session\u{2026}".into()))]);
    let done =
        json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed", "rawInput": input });
    assert_eq!(turn.shown(&done), [Shown::Busy(Some(WORKING.into()))]);
}

#[test]
fn a_call_of_icebows_own_tool_ended_while_a_command_runs_leaves_that_command_as_what_goes_on() {
    let mut turn = Turn::default();
    let input = |command: &str, description: &str| json!({ "command": command, "description": description });
    let run = |id: &str, input: Value| json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": input["command"], "kind": "execute", "status": "in_progress", "rawInput": input });
    let build = "Build the merged app and run its unit tests";
    assert_eq!(new_step_texts(&turn.shown(&run("t1", input("cargo test -p icebow", build)))), [build]);
    let named = json!({ "claudeCode": { "toolName": "mcp__icebow__claim" } });
    let claim = |id: &str| json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": "mcp__icebow__claim", "kind": "other", "rawInput": { "what": "Icebow's target folder" }, "_meta": named });
    turn.shown(&claim("t2"));
    let ended = |id: &str| json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed" });
    assert_eq!(turn.shown(&ended("t2")), [Shown::Busy(Some(build.into()))], "the build still runs");
    let check = json!({ "sessionUpdate": "tool_call", "toolCallId": "t3", "title": "cargo clippy", "kind": "execute", "status": "in_progress", "rawInput": { "command": "cargo clippy" } });
    turn.shown(&check);
    turn.shown(&claim("t4"));
    turn.shown(&ended("t4"));
    assert!(turn.shown(&ended("t1")).contains(&Shown::Busy(Some("Waiting for cargo clippy to finish".into()))));
    assert!(turn.shown(&ended("t3")).contains(&Shown::Busy(Some(WORKING.into()))), "nothing runs any more");
}

#[test]
fn writing_and_thinking_are_over_once_the_words_stop_but_a_tool_goes_on() {
    let mut turn = Turn::default();
    assert_eq!(turn.quiet(), None);
    turn.shown(&json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Here:" } }));
    assert_eq!(turn.quiet(), Some(Shown::Busy(Some(WORKING.into()))));
    assert_eq!(turn.quiet(), None);
    let named = json!({ "claudeCode": { "toolName": "mcp__icebow__draw" } });
    turn.shown(
        &json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Draw", "rawInput": {}, "_meta": named }),
    );
    assert_eq!(turn.quiet(), None);
    let thinks = json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Hmm" } });
    assert_eq!(turn.shown(&thinks), [Shown::Busy(Some(THINKING.into()))]);
    assert_eq!(turn.quiet(), Some(Shown::Busy(Some(WORKING.into()))));
}

#[test]
fn an_agent_gone_quiet_while_a_command_of_its_turn_runs_is_waiting_for_that_command() {
    let mut turn = Turn::default();
    let run = |id: &str, command: &str| json!({ "sessionUpdate": "tool_call", "toolCallId": id, "name": "run_command", "title": command, "kind": "execute", "status": "in_progress", "rawInput": { "CommandLine": command } });
    let says = json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Waiting on the build." } });
    turn.shown(&run("t1", "bash tests/shots.sh github"));
    turn.shown(&run("t2", "cargo test -p icebowd"));
    turn.shown(&says);
    let waiting = |command: &str| Some(Shown::Busy(Some(format!("Waiting for {command} to finish"))));
    assert_eq!(
        turn.quiet(),
        Some(Shown::Busy(Some("2 running \u{00b7} bash tests/shots.sh github".into()))),
        "several commands running name how many and the first"
    );
    turn.shown(&json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" }));
    turn.shown(&says);
    assert_eq!(turn.quiet(), waiting("cargo test -p icebowd"));
    turn.shown(&json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t2", "status": "failed" }));
    turn.shown(&says);
    assert_eq!(turn.quiet(), Some(Shown::Busy(Some(WORKING.into()))));
}

#[test]
fn parallel_in_flight_non_execute_calls_and_subagents_show_what_is_running() {
    let mut turn = Turn::default();
    let agent_call = |id: &str, desc: &str| {
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": id,
            "name": "Agent",
            "title": "Agent",
            "kind": "other",
            "status": "in_progress",
            "rawInput": { "description": desc }
        })
    };
    let ended = |id: &str| json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed" });
    turn.shown(&agent_call("a1", "Split src/desk/mod.rs"));
    turn.shown(&agent_call("a2", "Split src/screens/github/mod.rs"));
    turn.shown(&agent_call("a3", "Split src/screens/settings/mod.rs"));
    // When one finishes while others are still in flight (even without going quiet first), busy
    // immediately switches to what is still running.
    assert!(
        turn.shown(&ended("a3"))
            .contains(&Shown::Busy(Some("2 running \u{00b7} Subagent \u{00b7} Split src/desk/mod.rs".into())))
    );
    assert!(
        turn.shown(&ended("a1"))
            .contains(&Shown::Busy(Some("Subagent \u{00b7} Split src/screens/github/mod.rs".into())))
    );
    assert!(turn.shown(&ended("a2")).contains(&Shown::Busy(Some(WORKING.into()))));
}

#[test]
fn active_todos_are_shown_while_quiet_and_update_as_items_finish() {
    let mut turn = Turn::default();
    let steps = |items: &[(&str, &str)]| {
        let list: Vec<Value> =
            items.iter().map(|(title, status)| json!({ "title": title, "status": status })).collect();
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "u1",
            "name": "update_steps",
            "kind": "other",
            "status": "in_progress",
            "title": "Run update_steps",
            "rawInput": { "steps": list }
        })
    };
    turn.shown(&steps(&[
        ("Split src/desk/mod.rs", "in_progress"),
        ("Split src/screens/github/mod.rs", "in_progress"),
        ("Split src/screens/settings/mod.rs", "in_progress"),
    ]));
    turn.shown(&json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Splitting in parallel." } }));
    assert_eq!(turn.quiet(), Some(Shown::Busy(Some("3 in progress \u{00b7} Split src/desk/mod.rs".into()))));
    // Marking the second item done keeps the first item unchanged, yet refreshes the count.
    let updated = turn.shown(&steps(&[
        ("Split src/desk/mod.rs", "in_progress"),
        ("Split src/screens/github/mod.rs", "done"),
        ("Split src/screens/settings/mod.rs", "in_progress"),
    ]));
    assert!(updated.contains(&Shown::Busy(Some("2 in progress \u{00b7} Split src/desk/mod.rs".into()))));
    let one_left = turn.shown(&steps(&[
        ("Split src/desk/mod.rs", "in_progress"),
        ("Split src/screens/github/mod.rs", "done"),
        ("Split src/screens/settings/mod.rs", "done"),
    ]));
    assert!(one_left.contains(&Shown::Busy(Some("Split src/desk/mod.rs".into()))));
    let all_done = turn.shown(&steps(&[
        ("Split src/desk/mod.rs", "done"),
        ("Split src/screens/github/mod.rs", "done"),
        ("Split src/screens/settings/mod.rs", "done"),
    ]));
    assert!(all_done.contains(&Shown::Busy(Some(WORKING.into()))));
}

#[test]
fn live_background_tasks_take_precedence_over_active_todos_when_waiting() {
    let mut turn = Turn::default();
    turn.shown(&json!({
        "sessionUpdate": "plan",
        "entries": [{ "content": "Split src/desk/mod.rs", "status": "in_progress" }]
    }));
    turn.shown(&json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Running." } }));
    assert_eq!(turn.set_tasks_waiting(Some("2 running \u{00b7} Build app".into())), None);
    assert_eq!(turn.quiet(), Some(Shown::Busy(Some("2 running \u{00b7} Build app".into()))));
    assert_eq!(turn.set_tasks_waiting(None), Some(Shown::Busy(Some("Split src/desk/mod.rs".into()))));
}

#[test]
fn pending_tool_calls_and_antigravity_subagent_purposes_are_specific() {
    let mut turn = Turn::default();
    let search = json!({ "sessionUpdate": "tool_call", "toolCallId": "s1", "title": "ToolSearch", "kind": "other", "rawInput": {} });
    assert_eq!(turn.shown(&search), [Shown::Busy(Some("Searching tools\u{2026}".into()))]);
    let search_done = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "s1", "status": "completed" });
    assert_eq!(turn.shown(&search_done), [Shown::Busy(Some(WORKING.into()))]);

    let subagent = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "sub1",
        "name": "invoke_subagent",
        "title": "invoke_subagent",
        "kind": "other",
        "status": "in_progress",
        "rawInput": { "Role": "Desk Splitter", "TypeName": "self", "Prompt": "Split it" }
    });
    assert_eq!(new_step_texts(&turn.shown(&subagent)), ["Subagent \u{00b7} Desk Splitter"]);

    let workflow = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "wf1",
        "name": "run_workflow",
        "title": "run_workflow",
        "kind": "other",
        "status": "in_progress",
        "rawInput": { "Description": "Refactor 5 modules" }
    });
    assert_eq!(new_step_texts(&turn.shown(&workflow)), ["Workflow \u{00b7} Refactor 5 modules"]);
}

#[test]
fn antigravitys_tools_for_its_own_work_read_as_what_they_do_and_its_questions_are_no_step() {
    let mut turn = Turn::default();
    let call = |id: &str, name: &str, input: Value| json!({ "sessionUpdate": "tool_call", "toolCallId": id, "name": name, "title": name, "kind": "execute", "status": "in_progress", "rawInput": input });
    let checked = call("t1", "manage_task", json!({ "Action": "status", "TaskId": "c/task-642" }));
    let checking = "Checked on a command it runs in the background";
    assert_eq!(new_step_texts(&turn.shown(&checked)), [checking]);
    let stopped = call("t2", "manage_task", json!({ "Action": "kill", "TaskId": "c/task-642" }));
    assert_eq!(new_step_texts(&turn.shown(&stopped)), ["Stopped a command it ran in the background"]);
    let asked = call("t3", "ask_question", json!({ "questions": "[]" }));
    assert!(!turn.shown(&asked).iter().any(|shown| matches!(shown, Shown::Step { .. })));
    let summed = call("t4", "run_command", json!({ "CommandLine": "ls -la", "toolSummary": "List the files" }));
    assert_eq!(new_step_texts(&turn.shown(&summed)), ["List the files"]);
}

#[test]
fn while_it_plans_an_agent_with_no_always_of_its_own_is_given_icebows_after_its_allow() {
    let asked = |options: Value| {
        let call = json!({ "toolCallId": "t1", "title": "ls -la", "kind": "execute" });
        request(&json!({ "toolCall": call, "options": options }), 1)
    };
    let names = |request: Request| request.choices.into_iter().map(|choice| choice.name).collect::<Vec<_>>();
    let antigravity = json!([
        { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
        { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
    ]);
    assert_eq!(names(while_planning(asked(antigravity))), ["Allow", "Allow all while it plans", "Deny"]);
    let claude = json!([
        { "optionId": "allow", "name": "Yes", "kind": "allow_once" },
        { "optionId": "always", "name": "Yes, and don't ask again for ls", "kind": "allow_always" },
        { "optionId": "reject", "name": "No", "kind": "reject_once" }
    ]);
    assert_eq!(names(while_planning(asked(claude))), ["Yes", "Yes, and don't ask again for ls", "No"]);
    assert_eq!(allow_once(&json!({ "options": [{ "optionId": "go", "kind": "allow_once" }] })), Some(&json!("go")));
}

#[test]
fn a_call_icebows_tool_owns_by_its_id_is_its_own_from_then_on_and_one_its_name_hid_is_told() {
    let mut turn = Turn::default();
    let drawing = "Drawing\u{2026}";
    assert_eq!(turn.ours("early", drawing), None);
    let call = |id: &str, title: &str| json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": title, "kind": "other", "rawInput": { "title": "A circle" } });
    assert_eq!(turn.shown(&call("early", "Draw a picture")), [Shown::Busy(Some(drawing.into()))]);
    assert_eq!(turn.shown(&call("late", "Draw a picture")), [plain_step("Draw a picture"), Shown::Busy(None)]);
    assert_eq!(turn.ours("late", drawing).as_deref(), Some("Draw a picture"));
    turn.shown(&call("named", "mcp__icebow__draw"));
    assert_eq!(turn.ours("named", drawing), None);
}

#[test]
fn a_sessions_sentence_is_the_opening_of_the_message() {
    assert_eq!(
        opening("**Fixed.** The timer in `cart.spec.ts` was the cause. I ran it 50 times.\n\n- one\n- two"),
        "Fixed. The timer in cart.spec.ts was the cause."
    );
    assert_eq!(
        opening("## Summary\n\nIt uses v2.1 of the API. No changes were needed. More."),
        "It uses v2.1 of the API. No changes were needed."
    );
    assert_eq!(opening("# Only a heading"), "Only a heading");
    assert_eq!(opening("One line with no full stop"), "One line with no full stop");
    assert_eq!(opening(""), "");
    assert!(opening(&"word ".repeat(100)).chars().count() <= SENTENCE + 1);
}

#[test]
fn a_prediction_is_the_first_suggestion_and_an_empty_list_withdraws_it() {
    let says = json!({ "sessionUpdate": "prompt_suggestions_update", "suggestions": [{ "prompt": [{ "type": "text", "text": " Add Thursday's times " }] }] });
    assert_eq!(predicted(&says), Some(Some("Add Thursday's times".into())));
    let withdraws = json!({ "sessionUpdate": "prompt_suggestions_update", "suggestions": [] });
    assert_eq!(predicted(&withdraws), Some(None));
    assert_eq!(predicted(&json!({ "sessionUpdate": "plan", "entries": [] })), None);
}

#[test]
fn summing_up_a_long_agent_session_emits_structured_compaction_updates() {
    let mut turn = Turn::default();
    turn.shown(&json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Before." } }));
    let begun = json!({ "sessionUpdate": "compaction_update", "compactionId": "c1", "status": "in_progress" });
    assert_eq!(
        turn.shown(&begun),
        [
            Shown::Said("Before.".into()),
            Shown::Compaction(super::super::CompactionEvent {
                id: "c1".into(),
                status: CompactionStatus::InProgress,
                trigger: CompactionTrigger::Auto,
                summary: String::new(),
                error: None,
            }),
            Shown::Busy(Some(COMPACTING.into())),
        ]
    );
    let chunk_a = json!({ "sessionUpdate": "compaction_summary_chunk", "compactionId": "c1", "content": { "type": "text", "text": "The person " } });
    let chunk_b = json!({ "sessionUpdate": "compaction_summary_chunk", "compactionId": "c1", "content": { "type": "text", "text": "asked for tides." } });
    assert_eq!(turn.shown(&chunk_a), []);
    assert_eq!(turn.shown(&chunk_b), []);
    let done = json!({ "sessionUpdate": "compaction_update", "compactionId": "c1", "status": "completed" });
    assert_eq!(
        turn.shown(&done),
        [
            Shown::Compaction(super::super::CompactionEvent {
                id: "c1".into(),
                status: CompactionStatus::Completed,
                trigger: CompactionTrigger::Auto,
                summary: "The person asked for tides.".into(),
                error: None,
            }),
            Shown::Busy(None),
        ]
    );
    assert_eq!(turn.message(), "");
    let explicit = json!({
        "sessionUpdate": "compaction_update",
        "compactionId": "c2",
        "status": "completed",
        "summary": [{ "type": "text", "text": "Explicit summary." }]
    });
    assert_eq!(
        turn.shown(&explicit),
        [Shown::Compaction(super::super::CompactionEvent {
            id: "c2".into(),
            status: CompactionStatus::Completed,
            trigger: CompactionTrigger::Auto,
            summary: "Explicit summary.".into(),
            error: None,
        })]
    );
    let failed = json!({ "sessionUpdate": "compaction_update", "compactionId": "c3", "status": "failed", "error": "Not enough messages to compact." });
    assert_eq!(
        turn.shown(&failed),
        [Shown::Compaction(super::super::CompactionEvent {
            id: "c3".into(),
            status: CompactionStatus::Failed,
            trigger: CompactionTrigger::Auto,
            summary: String::new(),
            error: Some("Not enough messages to compact.".into()),
        })]
    );
    let called_off = json!({ "sessionUpdate": "compaction_update", "compactionId": "c4", "status": "cancelled" });
    assert_eq!(
        turn.shown(&called_off),
        [Shown::Compaction(super::super::CompactionEvent {
            id: "c4".into(),
            status: CompactionStatus::Cancelled,
            trigger: CompactionTrigger::Auto,
            summary: String::new(),
            error: None,
        })]
    );
}

#[test]
fn context_usage_parses_acp_usage_update_and_cost() {
    let update = json!({
        "sessionUpdate": "usage_update",
        "used": 142_500,
        "size": 200_000,
        "cost": { "amount": 0.0425, "currency": "USD" }
    });
    assert_eq!(
        context_usage(&update, 999),
        Some(ContextUsage {
            used: 142_500,
            size: 200_000,
            cost_micro: Some(42_500),
            currency: Some("USD".into()),
            updated_ms: 999,
        })
    );
    assert_eq!(context_usage(&json!({ "sessionUpdate": "plan", "entries": [] }), 999), None);
    let ended = json!({ "stopReason": "end_turn", "usage": { "used": 31_000, "size": 200_000 } });
    assert_eq!(
        prompt_usage(&ended, 1000),
        Some(ContextUsage { used: 31_000, size: 200_000, cost_micro: None, currency: None, updated_ms: 1000 })
    );
    // Per-turn token counters without context window size/used are ignored so we don't confuse
    // cumulative turn tokens with active context occupancy.
    let turn_only = json!({ "stopReason": "end_turn", "usage": { "inputTokens": 500, "outputTokens": 120 } });
    assert_eq!(prompt_usage(&turn_only, 1000), None);
}

#[test]
fn a_notice_is_a_moment_of_the_work_and_never_part_of_the_agents_words() {
    let mut turn = Turn::default();
    let says =
        |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });
    turn.shown(&says("I found two places "));
    let warned = json!({ "sessionUpdate": "notice", "severity": "warning", "title": "Codex could not update marketplace `brooks-lint-marketplace`: git clone timed out after 30s" });
    let moment = "Codex could not update marketplace brooks-lint-marketplace: git clone timed out after 30s";
    assert_eq!(turn.shown(&warned), [Shown::Moment(moment.into())]);
    turn.shown(&says("where the code breaks a promise."));
    assert_eq!(turn.message(), "I found two places where the code breaks a promise.");
    let told = json!({ "sessionUpdate": "notice", "severity": "info", "title": "Model rerouted:", "description": "Switched to gpt-5.5-mini." });
    assert_eq!(turn.shown(&told), [Shown::Moment("Model rerouted: Switched to gpt-5.5-mini.".into())]);
    assert_eq!(turn.shown(&json!({ "sessionUpdate": "notice", "severity": "info", "title": " " })), []);
}

#[test]
fn a_request_keeps_the_agents_own_choices() {
    let asked = json!({
        "toolCall": { "toolCallId": "toolu_01Fji", "rawInput": { "command": "echo y > asked.txt", "description": "Create asked.txt containing y" }, "title": "echo y > asked.txt", "kind": "execute" },
        "options": [
            { "optionId": "allow-once", "name": "Yes", "kind": "allow_once" },
            { "optionId": "allow-with-updates", "name": "Yes, and allow access to repo-a/ and echo y * commands", "kind": "allow_always" },
            { "optionId": "reject", "name": "No", "kind": "reject_once" },
            { "optionId": "later", "name": "Ask me later", "kind": "a_kind_added_since" }
        ]
    });
    let request = request(&asked, 1);
    assert_eq!((request.id.as_str(), request.title.as_str()), ("toolu_01Fji", "Create asked.txt containing y"));
    assert_eq!(request.what.as_deref(), Some("echo y > asked.txt"));
    let kinds: Vec<_> = request.choices.iter().map(|choice| choice.kind).collect();
    assert_eq!(kinds, [ChoiceKind::AllowOnce, ChoiceKind::AllowAlways, ChoiceKind::RejectOnce, ChoiceKind::Other]);
    assert_eq!(request.choices[1].name, "Yes, and allow access to repo-a/ and echo y * commands");
    let antigravity = json!({
        "toolCall": { "sessionUpdate": "tool_call", "toolCallId": "call_9233697534692621528", "name": "run_command",
            "status": "pending", "kind": "execute", "title": "ls -la",
            "rawInput": { "CommandLine": "ls -la", "WaitMsBeforeAsync": 5000, "toolSummary": "List workspace directory contents" } },
        "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }, { "optionId": "deny", "name": "Deny", "kind": "reject_once" }]
    });
    let agy = super::request(&antigravity, 2);
    assert_eq!((agy.title.as_str(), agy.what.as_deref()), ("List workspace directory contents", Some("ls -la")));
    let edit = json!({
        "toolCall": { "toolCallId": "call_7", "name": "edit_file", "kind": "edit",
            "title": "File ../../../../.icebow/worktrees/w98/Icebow/src/screens/tray.rs",
            "rawInput": { "Path": "/srv/.icebow/worktrees/w98/Icebow/src/screens/tray.rs" } },
        "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }]
    });
    let edits = super::request(&edit, 3);
    assert_eq!(edits.what.as_deref(), Some("Edit /srv/.icebow/worktrees/w98/Icebow/src/screens/tray.rs"));
    let read = json!({ "toolCall": { "name": "view_file", "kind": "read", "title": "File src/main.rs" } });
    assert_eq!(super::request(&read, 5).what.as_deref(), Some("Read src/main.rs"));
    let home = std::path::Path::new("/srv");
    assert_eq!(homely("/srv/.icebow/w98/a.rs", Some(home)), "~/.icebow/w98/a.rs");
    assert_eq!(homely("/elsewhere/a.rs", Some(home)), "/elsewhere/a.rs");
    let bare = super::request(&json!({ "options": [] }), 4);
    assert_eq!((bare.id.as_str(), bare.title.as_str(), bare.what), ("r4", "It asks to be allowed this.", None));
}

#[test]
fn a_read_only_role_takes_the_mode_in_which_the_agent_asks() {
    let mode = |value: &str| OptionChoice { value: value.into(), name: value.into(), about: String::new() };
    let offered = |choices: &[&str], current: &str| AgentOption {
        id: "mode".into(),
        name: "Mode".into(),
        choices: choices.iter().map(|value| mode(value)).collect(),
        current: current.into(),
        ..AgentOption::default()
    };
    let claude = offered(&["default", "acceptEdits", "plan", "bypassPermissions"], "bypassPermissions");
    assert_eq!(asking_mode(&[claude]), Some(("mode".into(), "default".into())));
    let codex = offered(&["read-only", "auto", "full-access"], "full-access");
    assert_eq!(asking_mode(&[codex]), Some(("mode".into(), "read-only".into())));
    assert_eq!(asking_mode(&[offered(&["auto", "plan"], "auto")]), None);
}

#[test]
fn antigravitys_modes_answer_the_plan_it_asks_about_in_words_auto_mode_first() {
    let mode = |value: &str, name: &str| OptionChoice { value: value.into(), name: name.into(), about: String::new() };
    let modes = AgentOption {
        id: "mode".into(),
        name: "Mode".into(),
        choices: vec![
            mode("default", "Default"),
            mode("accept-edits", "Accept Edits"),
            mode("auto", "Auto"),
            mode("plan", "Plan"),
        ],
        current: "plan".into(),
        ..AgentOption::default()
    };
    assert_eq!(planning(std::slice::from_ref(&modes)).map(|option| option.id.as_str()), Some("mode"));
    let asked = approval("# Plan: Add notes.md\n\nOne line.", &modes, 3);
    let offered: Vec<(&str, &str, ChoiceKind)> =
        asked.choices.iter().map(|choice| (choice.id.as_str(), choice.name.as_str(), choice.kind)).collect();
    assert_eq!(
        offered,
        [
            ("auto", "Yes, and use auto mode", ChoiceKind::AllowAlways),
            ("accept-edits", "Yes, and auto-accept edits", ChoiceKind::AllowAlways),
            ("default", "Yes, manually approve edits", ChoiceKind::AllowOnce),
            (KEEP_PLANNING, "No, keep planning", ChoiceKind::RejectOnce)
        ]
    );
    assert_eq!(
        (asked.id.as_str(), asked.title.as_str(), asked.what.as_deref()),
        ("plan-3", PLANNED, Some("Add notes.md"))
    );
    let working = AgentOption { current: "default".into(), ..modes };
    assert!(planning(&[working]).is_none(), "out of plan mode, a plan written is only kept");
}

#[test]
fn the_plan_antigravity_writes_for_review_is_kept_once_written_and_is_no_step() {
    // As agy 1.5.20 writes its plan in plan mode, then asks for approval in words.
    let plan = "# Add `notes.md` to Workspace\n\n## Goal Description\nCreate a new file named `notes.md`.\n";
    let input = json!({ "ArtifactMetadata": { "RequestFeedback": true, "Summary": "Implementation plan to create notes.md", "UserFacing": true },
        "Content": plan, "Overwrite": true, "Path": "/Users/ada/.gemini/antigravity-cli/brain/03ca/implementation_plan.md" });
    let write = |status: &str| {
        json!({ "sessionUpdate": if status == "in_progress" { "tool_call" } else { "tool_call_update" },
            "toolCallId": "call_2544", "name": "write_file", "status": status, "kind": "edit",
            "title": "File ../../../Users/ada/.gemini/antigravity-cli/brain/03ca/implementation_plan.md", "rawInput": input })
    };
    let mut turn = Turn::default();
    let shown: Vec<Shown> = [write("in_progress"), write("completed"), write("completed")]
        .iter()
        .flat_map(|update| turn.shown(update))
        .filter(|shown| !matches!(shown, Shown::Busy(_)))
        .collect();
    assert_eq!(shown, [Shown::Proposal(plan.trim().to_owned())]);
    let walkthrough = json!({ "sessionUpdate": "tool_call", "toolCallId": "call_9", "name": "write_file", "status": "completed",
        "kind": "edit", "title": "File walkthrough.md",
        "rawInput": { "ArtifactMetadata": { "RequestFeedback": false, "UserFacing": true }, "Content": "Done." } });
    assert_eq!(new_step_texts(&Turn::default().shown(&walkthrough)), ["Write walkthrough.md +1"]);
}

#[test]
fn antigravity_file_operations_show_their_verb_and_line_changes() {
    let mut turn = Turn::default();
    let read = json!({
        "sessionUpdate": "tool_call", "toolCallId": "c1", "name": "read_file",
        "status": "in_progress", "kind": "read", "title": "File scripts/publish.sh",
        "rawInput": { "Path": "/repo/scripts/publish.sh", "StartLine": 10, "EndLine": 45 }
    });
    let read_shown = turn.shown(&read);
    assert_eq!(new_step_texts(&read_shown), ["Read scripts/publish.sh"]);
    let Shown::Step { detail: Some(read_detail), .. } = &read_shown[0] else { panic!("step detail") };
    assert_eq!(read_detail.file, Some(StepFile { path: "/repo/scripts/publish.sh".into(), lines: Some((10, 45)) }));
    assert_eq!(read_detail.output, None);

    let edit = json!({
        "sessionUpdate": "tool_call", "toolCallId": "c2", "name": "edit_file",
        "status": "in_progress", "kind": "edit", "title": "File src/main.rs",
        "rawInput": {
            "Path": "/repo/src/main.rs",
            "Target": "fn main() {\n    old_line();\n}\n",
            "Replacement": "fn main() {\n    new_one();\n    new_two();\n}\n"
        }
    });
    let edit_shown = turn.shown(&edit);
    assert_eq!(new_step_texts(&edit_shown), ["Edit src/main.rs +2 -1"]);
    let Shown::Step { detail: Some(edit_detail), .. } = &edit_shown[0] else { panic!("step detail") };
    assert_eq!(edit_detail.file, Some(StepFile { path: "/repo/src/main.rs".into(), lines: None }));
    assert!(edit_detail.output.as_deref().unwrap_or_default().contains("-     old_line();"));
    assert!(edit_detail.output.as_deref().unwrap_or_default().contains("+     new_one();"));

    let multi = json!({
        "sessionUpdate": "tool_call", "toolCallId": "c3", "name": "edit_file",
        "status": "in_progress", "kind": "edit", "title": "File src/lib.rs",
        "rawInput": {
            "Path": "/repo/src/lib.rs",
            "Edits": [
                { "Target": "a\nb\n", "Replacement": "a\nb\nc\n" },
                { "Target": "x\ny\n", "Replacement": "x\n" }
            ]
        }
    });
    assert_eq!(new_step_texts(&turn.shown(&multi)), ["Edit src/lib.rs +1 -1"]);

    let append = json!({
        "sessionUpdate": "tool_call", "toolCallId": "c4", "name": "write_file",
        "status": "in_progress", "kind": "edit", "title": "File notes.md",
        "rawInput": { "Path": "/repo/notes.md", "Append": true, "Content": "line 1\nline 2\n" }
    });
    assert_eq!(new_step_texts(&turn.shown(&append)), ["Append notes.md +2"]);

    let delete = json!({
        "sessionUpdate": "tool_call", "toolCallId": "c5", "name": "delete_file",
        "status": "in_progress", "kind": "delete", "title": "File old.rs",
        "rawInput": { "Path": "/repo/old.rs" }
    });
    let delete_shown = turn.shown(&delete);
    assert_eq!(new_step_texts(&delete_shown), ["Delete old.rs"]);
    let Shown::Step { detail: Some(delete_detail), .. } = &delete_shown[0] else { panic!("step detail") };
    assert_eq!(delete_detail.file, None, "deleted files are not clickable");

    let diff_content = json!({
        "sessionUpdate": "tool_call", "toolCallId": "c6", "name": "write_file",
        "status": "completed", "kind": "edit", "title": "File Cargo.toml",
        "rawInput": { "Path": "/repo/Cargo.toml", "Overwrite": true, "Content": "a\nb\nc\n" },
        "content": [{ "type": "diff", "path": "Cargo.toml", "oldText": "a\nold\nc\n", "newText": "a\nb\nc\n" }]
    });
    assert_eq!(new_step_texts(&turn.shown(&diff_content)), ["Write Cargo.toml +1 -1"]);

    let bare_file = json!({
        "sessionUpdate": "tool_call", "toolCallId": "c7", "name": "edit_file",
        "status": "in_progress", "kind": "edit", "title": "File",
        "rawInput": { "Path": "/repo/src/a.rs" }
    });
    assert_eq!(new_step_texts(&turn.shown(&bare_file)), ["Edit /repo/src/a.rs"]);

    let unnamed_write = json!({
        "sessionUpdate": "tool_call", "toolCallId": "c8",
        "status": "in_progress", "kind": "edit", "title": "File out.txt",
        "rawInput": { "path": "/repo/out.txt", "content": "one\ntwo\n" }
    });
    assert_eq!(new_step_texts(&turn.shown(&unnamed_write)), ["Write out.txt +2"]);

    let inferred_patch = json!({
        "sessionUpdate": "tool_call", "toolCallId": "c9",
        "status": "in_progress", "kind": "other", "title": "File src/x.rs",
        "rawInput": { "file_path": "/repo/src/x.rs", "old_string": "a\n", "new_string": "b\n" }
    });
    assert_eq!(new_step_texts(&turn.shown(&inferred_patch)), ["Edit src/x.rs +1 -1"]);
}

#[test]
fn command_steps_capture_command_cwd_ansi_stripped_output_and_exit_code_on_completion() {
    let mut turn = Turn::default();
    let start = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "cmd_1",
        "name": "run_command",
        "kind": "execute",
        "status": "in_progress",
        "title": "rg -n state.sqlite crates/icebowd/src",
        "rawInput": {
            "CommandLine": "rg -n state.sqlite crates/icebowd/src",
            "Cwd": "/repo/Icebow",
            "toolSummary": "Find state.sqlite path usage"
        }
    });
    let first = turn.shown(&start);
    let Shown::Step { text, detail: Some(detail), update } = &first[0] else { panic!("initial step") };
    assert_eq!(text, "Find state.sqlite path usage");
    assert!(!update);
    assert_eq!(detail.id, "cmd_1");
    assert_eq!(detail.status, StepStatus::Running);
    assert_eq!(detail.command.as_deref(), Some("rg -n state.sqlite crates/icebowd/src"));
    assert_eq!(detail.cwd.as_deref(), Some("/repo/Icebow"));
    assert_eq!(detail.output, None);

    let delta = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "cmd_1",
        "_meta": {
            "terminal_output_delta": { "terminal_id": "cmd_1", "data": "\x1b[32mcrates/icebowd/src/store/mod.rs\x1b[0m:6:state.sqlite\r\n" }
        }
    });
    assert!(turn.shown(&delta).is_empty(), "streaming deltas accumulate without spamming timeline items");

    let done = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "cmd_1",
        "status": "completed",
        "_meta": { "terminal_exit": { "terminal_id": "cmd_1", "exit_code": 0 } }
    });
    let finished = turn.shown(&done);
    let Shown::Step { text, detail: Some(detail), update } = &finished[0] else { panic!("updated step") };
    assert_eq!(text, "Find state.sqlite path usage");
    assert!(update);
    assert_eq!(detail.id, "cmd_1");
    assert_eq!(detail.status, StepStatus::Done);
    assert_eq!(detail.exit_code, Some(0));
    assert_eq!(detail.output.as_deref(), Some("crates/icebowd/src/store/mod.rs:6:state.sqlite"));

    // Non-zero exit code parsed from rawOutput preamble marks the step Failed.
    let agy_fail = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "cmd_2",
        "name": "run_command",
        "kind": "execute",
        "status": "completed",
        "title": "cargo test",
        "rawInput": { "CommandLine": "cargo test", "toolSummary": "Run tests" },
        "rawOutput": "Command exited with code 101.\n\nCommand output:\nerror[E0425]: cannot find value"
    });
    let failed = turn.shown(&agy_fail);
    let Shown::Step { detail: Some(detail), .. } = &failed[0] else { panic!("failed step") };
    assert_eq!(detail.status, StepStatus::Failed);
    assert_eq!(detail.exit_code, Some(101));
    assert_eq!(detail.output.as_deref(), Some("error[E0425]: cannot find value"));
}

#[test]
fn claude_read_offset_and_limit_produce_file_line_range_without_storing_file_body() {
    let mut turn = Turn::default();
    let read = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "r1",
        "name": "Read",
        "kind": "read",
        "status": "completed",
        "title": "Read crates/icebowd/src/store/tests.rs",
        "rawInput": { "file_path": "/repo/crates/icebowd/src/store/tests.rs", "offset": 560, "limit": 71 },
        "content": [{ "type": "content", "content": { "type": "text", "text": "huge file contents..." } }]
    });
    let shown = turn.shown(&read);
    let Shown::Step { detail: Some(detail), .. } = &shown[0] else { panic!("read step") };
    assert_eq!(
        detail.file,
        Some(StepFile { path: "/repo/crates/icebowd/src/store/tests.rs".into(), lines: Some((560, 630)) })
    );
    assert_eq!(detail.output, None);
}

#[test]
fn a_plan_to_approve_comes_whole_named_by_its_first_line_with_auto_mode_first() {
    let plan = "# Plan: Fix the **Tuesday** times\n\n1. Read the tide tables\n2. Fix Tuesday\n";
    let claude = json!({
        "toolCall": { "toolCallId": "toolu_01Plan", "title": "Approve Plan", "rawInput": { "plan": plan } },
        "options": [
            { "optionId": "exit-plan-default", "name": "Yes, manually approve edits", "kind": "allow_once" },
            { "optionId": "exit-plan-clear-auto", "name": "Yes, clear context and use auto mode", "kind": "allow_always" },
            { "optionId": "exit-plan-auto", "name": "Yes, and use auto mode", "kind": "allow_always" },
            { "optionId": "exit-plan-bypass", "name": "Yes, and bypass permissions", "kind": "allow_always" },
            { "optionId": "reject", "name": "No, keep planning", "kind": "reject_once" }
        ]
    });
    let asked = request(&claude, 1);
    assert_eq!(asked.plan.as_deref(), Some(plan.trim()));
    assert_eq!((asked.title.as_str(), asked.what.as_deref()), (PLANNED, Some("Fix the Tuesday times")));
    let ids: Vec<&str> = asked.choices.iter().map(|choice| choice.id.as_str()).collect();
    assert_eq!(ids, ["exit-plan-auto", "exit-plan-default", "exit-plan-clear-auto", "exit-plan-bypass", "reject"]);
    let codex = json!({
        "toolCall": { "toolCallId": "plan-review:i1", "title": "Implement this plan?", "kind": "switch_mode",
            "rawInput": { "plan": "Rename the field, then run the tests." } },
        "options": [
            { "optionId": "implement_plan", "name": "Yes, implement this plan", "kind": "allow_once" },
            { "optionId": "revise_plan", "name": "No, and tell Codex what to do differently", "kind": "reject_once" }
        ]
    });
    let asked = request(&codex, 2);
    assert_eq!(asked.what.as_deref(), Some("Rename the field, then run the tests."));
    assert_eq!(asked.choices[0].id, "implement_plan");
    let empty = json!({ "toolCall": { "title": "Approve Plan", "rawInput": { "plan": "  " } }, "options": [] });
    let asked = request(&empty, 3);
    assert_eq!((asked.plan, asked.title.as_str(), asked.what.as_deref()), (None, ASKS, Some("Approve Plan")));
}

#[test]
fn legacy_modes_models_and_current_mode_update_parse_cleanly() {
    let legacy = json!({
        "modes": {
            "currentModeId": "plan",
            "availableModes": [
                { "id": "ask", "name": "Ask", "description": "Ask before acting" },
                { "id": "plan", "name": "Plan" }
            ]
        },
        "models": {
            "currentModelId": "gpt-5",
            "availableModels": [
                { "modelId": "gpt-5", "name": "GPT-5" },
                { "modelId": "sonnet", "name": "Sonnet" }
            ]
        }
    });
    let parsed = options(&legacy);
    assert_eq!(parsed.len(), 2);
    assert_eq!((parsed[0].id.as_str(), parsed[0].current.as_str()), ("model", "gpt-5"));
    assert_eq!((parsed[1].id.as_str(), parsed[1].current.as_str()), ("mode", "plan"));
    assert_eq!(legacy_option_kinds(&legacy), (true, true));

    // configOptions take precedence over legacy modes/models when both exist.
    let both = json!({
        "configOptions": [{
            "id": "mode", "name": "Mode", "category": "mode", "type": "select",
            "currentValue": "auto",
            "options": [{ "value": "auto", "name": "Auto" }]
        }],
        "modes": {
            "currentModeId": "plan",
            "availableModes": [{ "id": "plan", "name": "Plan" }]
        },
        "models": {
            "currentModelId": "sonnet",
            "availableModels": [{ "modelId": "sonnet", "name": "Sonnet" }]
        }
    });
    let parsed_both = options(&both);
    assert_eq!(parsed_both.len(), 2);
    assert_eq!(parsed_both[0].current, "auto");
    assert_eq!(parsed_both[1].id, "model");
    assert_eq!(legacy_option_kinds(&both), (false, true));

    assert_eq!(
        current_mode_update(&json!({ "sessionUpdate": "current_mode_update", "currentModeId": "code" })),
        Some("code".to_owned())
    );
    assert_eq!(
        current_mode_update(&json!({ "sessionUpdate": "current_mode_update", "modeId": "ask" })),
        Some("ask".to_owned())
    );
    assert_eq!(current_mode_update(&json!({ "sessionUpdate": "config_option_update" })), None);

    // ACP v2 `configOptions` use `configId` instead of `id` and may include boolean toggles.
    let v2 = json!({
        "configOptions": [
            {
                "configId": "model", "name": "Model", "category": "model", "type": "select",
                "currentValue": "gpt-6.3-astra",
                "options": [{ "value": "gpt-6.3-astra", "name": "6.3 Astra" }]
            },
            {
                "configId": "fast-mode", "name": "Fast mode", "category": "speed", "type": "boolean",
                "currentValue": false
            },
            {
                "configId": "mode", "name": "Mode", "category": "mode", "type": "select",
                "currentValue": "agent",
                "options": [{ "value": "agent", "name": "Agent" }]
            }
        ]
    });
    let parsed_v2 = options(&v2);
    assert_eq!(parsed_v2.len(), 2);
    assert_eq!((parsed_v2[0].id.as_str(), parsed_v2[0].current.as_str()), ("model", "gpt-6.3-astra"));
    assert_eq!((parsed_v2[1].id.as_str(), parsed_v2[1].current.as_str()), ("mode", "agent"));
    assert_eq!(legacy_option_kinds(&v2), (false, false));
}

#[test]
fn subagent_tool_calls_show_distinct_roles_and_briefs_across_providers() {
    let mut turn = Turn::default();

    // Antigravity invoke_subagent with Role, Model, Workspace, and Prompt.
    let agy_start = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "sub_1",
        "name": "invoke_subagent",
        "kind": "execute",
        "status": "in_progress",
        "title": "Run invoke_subagent",
        "rawInput": {
            "TypeName": "self",
            "Role": "Split src/desk/mod.rs",
            "Model": "flash",
            "Workspace": "branch",
            "Prompt": "Split src/desk/mod.rs into focused submodules."
        }
    });
    let shown = turn.shown(&agy_start);
    let Shown::Step { text, detail: Some(detail), update } = &shown[0] else { panic!("subagent step") };
    assert_eq!(text, "Subagent \u{00b7} Split src/desk/mod.rs");
    assert!(!update);
    assert_eq!(detail.command, None, "subagents should not render with a shell $ prefix");
    assert_eq!(detail.status, StepStatus::Running);
    assert_eq!(
        detail.output.as_deref(),
        Some("Model: flash \u{00b7} Workspace: branch\n\nSplit src/desk/mod.rs into focused submodules.")
    );

    // Antigravity invoke_subagent is asynchronous: completion of the spawn RPC keeps the subagent
    // Running, extracts its conversationId, and does not overwrite the brief with the raw receipt.
    let agy_done = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "sub_1",
        "status": "completed",
        "rawOutput": "Launched subagent conversationId=abc"
    });
    let finished = turn.shown(&agy_done);
    let Shown::Step { text, detail: Some(detail), update } = &finished[0] else { panic!("updated subagent") };
    assert_eq!(text, "Subagent \u{00b7} Split src/desk/mod.rs");
    assert!(update);
    assert_eq!(detail.status, StepStatus::Running);
    assert_eq!(detail.subagent.as_ref().and_then(|s| s.agent_id.as_deref()), Some("abc"));
    assert_eq!(
        detail.output.as_deref(),
        Some("Model: flash \u{00b7} Workspace: branch\n\nSplit src/desk/mod.rs into focused submodules.")
    );

    // Deferred rawInput updates an in-progress fallback label immediately.
    let deferred_open = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "sub_2",
        "name": "invoke_subagent",
        "kind": "other",
        "status": "in_progress",
        "title": "Run invoke_subagent",
        "rawInput": {}
    });
    assert_eq!(new_step_texts(&turn.shown(&deferred_open)), ["Start subagent"]);
    let deferred_named = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "sub_2",
        "status": "in_progress",
        "rawInput": { "Role": "Split src/ui/settings/mod.rs", "TypeName": "self", "Prompt": "Split it." }
    });
    let updated = turn.shown(&deferred_named);
    assert!(
        matches!(&updated[0], Shown::Step { text, update: true, .. } if text == "Subagent \u{00b7} Split src/ui/settings/mod.rs")
    );

    // Claude Code Agent tool via _meta.claudeCode.toolName.
    let claude_agent = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "sub_3",
        "kind": "other",
        "status": "in_progress",
        "title": "Agent",
        "_meta": { "claudeCode": { "toolName": "Agent" } },
        "rawInput": {
            "description": "Explore auth middleware",
            "subagent_type": "Explore",
            "model": "haiku",
            "prompt": "Find every auth middleware entrypoint."
        }
    });
    let claude_shown = turn.shown(&claude_agent);
    let Shown::Step { text, detail: Some(detail), .. } = &claude_shown[0] else { panic!("claude agent step") };
    assert_eq!(text, "Subagent \u{00b7} Explore auth middleware");
    assert_eq!(
        detail.output.as_deref(),
        Some("Model: haiku \u{00b7} Type: Explore\n\nFind every auth middleware entrypoint.")
    );
    let claude_done = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "sub_3",
        "status": "completed",
        "rawOutput": "Found 3 auth middleware entrypoints."
    });
    let claude_finished = turn.shown(&claude_done);
    let Shown::Step { detail: Some(done_detail), update: true, .. } = &claude_finished[0] else {
        panic!("synchronous claude agent completion")
    };
    assert_eq!(done_detail.status, StepStatus::Done);
    assert_eq!(done_detail.output.as_deref(), Some("Found 3 auth middleware entrypoints."));

    // Subagent management, messaging, workflow, swarm, and Codex tools.
    let msg_uuid = json!({
        "sessionUpdate": "tool_call", "toolCallId": "sub_4", "name": "send_message",
        "kind": "other", "status": "completed", "title": "Run send_message",
        "rawInput": { "Recipient": "eca7c39c-947b-4caf-b0b3-484e5a617619", "Message": "Also run clippy." }
    });
    assert_eq!(new_step_texts(&turn.shown(&msg_uuid)), ["Message subagent"]);

    let kill_subs = json!({
        "sessionUpdate": "tool_call", "toolCallId": "sub_5", "name": "manage_subagents",
        "kind": "other", "status": "completed", "title": "Run manage_subagents",
        "rawInput": { "Action": "kill_all" }
    });
    assert_eq!(new_step_texts(&turn.shown(&kill_subs)), ["Stop subagents"]);

    let codex_spawn = json!({
        "sessionUpdate": "tool_call", "toolCallId": "sub_6", "name": "spawn_agent",
        "kind": "other", "status": "in_progress", "title": "spawn_agent",
        "rawInput": { "agent_type": "explorer", "message": "Map the workspace crates\nInclude tests." }
    });
    assert_eq!(new_step_texts(&turn.shown(&codex_spawn)), ["Subagent \u{00b7} explorer"]);

    let swarm_add = json!({
        "sessionUpdate": "tool_call", "toolCallId": "sub_7", "name": "swarm",
        "kind": "other", "status": "in_progress", "title": "Run swarm",
        "rawInput": { "action": "add", "name": "splitter", "n": 3, "brief": "Split modules" }
    });
    assert_eq!(new_step_texts(&turn.shown(&swarm_add)), ["Swarm \u{00b7} Start splitter \u{00d7}3"]);

    // Permission approval title also uses the shaped subagent label.
    assert_eq!(call_title(&agy_start, None).as_deref(), Some("Subagent \u{00b7} Split src/desk/mod.rs"));
}

#[test]
fn async_subagents_stay_running_on_receipt_and_fold_manage_subagents_polls_in_place() {
    let mut turn = Turn::default();

    let spawn = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "sub_async_1",
        "name": "invoke_subagent",
        "kind": "other",
        "status": "in_progress",
        "title": "invoke_subagent",
        "rawInput": {
            "TypeName": "research",
            "Role": "Settings Overflow Auditor",
            "Prompt": "Audit Settings for mobile overflow."
        }
    });
    let started = turn.shown(&spawn);
    let Shown::Step { detail: Some(detail), .. } = &started[0] else { panic!("expected subagent step") };
    assert_eq!(detail.status, StepStatus::Running);
    let sub = detail.subagent.as_ref().expect("structured StepSubagent");
    assert_eq!(sub.role, "Settings Overflow Auditor");
    assert_eq!(sub.kind.as_deref(), Some("research"));
    assert_eq!(sub.brief.as_deref(), Some("Audit Settings for mobile overflow."));

    // Antigravity async spawn receipt must keep the subagent Running and capture its conversationId.
    let receipt = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "sub_async_1",
        "status": "completed",
        "rawOutput": "Created the following subagent:\n{\n  \"conversationId\": \"conv-auditor-1\"\n}\nThe subagent will send you a message when done."
    });
    let after_receipt = turn.shown(&receipt);
    let Shown::Step { detail: Some(detail), update: true, .. } = &after_receipt[0] else {
        panic!("expected in-place receipt update")
    };
    assert_eq!(detail.status, StepStatus::Running, "async spawn receipt should keep subagent running");
    assert_eq!(detail.subagent.as_ref().and_then(|s| s.agent_id.as_deref()), Some("conv-auditor-1"));

    // Routine manage_subagents(list) poll suppresses "Check on subagents" and updates live activity.
    let poll_start = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "poll_1",
        "name": "manage_subagents",
        "kind": "other",
        "status": "in_progress",
        "title": "manage_subagents",
        "rawInput": { "Action": "list" }
    });
    assert!(new_step_texts(&turn.shown(&poll_start)).is_empty(), "poll should not spam timeline");

    let poll_done = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "poll_1",
        "status": "completed",
        "rawOutput": "You have 1 active subagent(s):\n[{\"role\":\"Settings Overflow Auditor\",\"conversationId\":\"conv-auditor-1\",\"state\":\"running\",\"stateDetail\":\"read_file: Analyzed plugins.rs\"}]"
    });
    let polled = turn.shown(&poll_done);
    let Shown::Step { detail: Some(live_detail), update: true, .. } = &polled[0] else {
        panic!("expected live activity update on tracked subagent: {polled:?}")
    };
    assert_eq!(live_detail.id, "sub_async_1");
    assert_eq!(live_detail.status, StepStatus::Running);
    assert_eq!(live_detail.subagent.as_ref().and_then(|s| s.activity.as_deref()), Some("Analyzed plugins.rs"));

    // Subsequent poll showing idle completes the tracked subagent in place.
    let poll_idle = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "poll_2",
        "name": "manage_subagents",
        "kind": "other",
        "status": "completed",
        "title": "manage_subagents",
        "rawInput": { "Action": "list" },
        "rawOutput": "You have 1 active subagent(s):\n[{\"role\":\"Settings Overflow Auditor\",\"conversationId\":\"conv-auditor-1\",\"state\":\"idle\"}]"
    });
    let completed = turn.shown(&poll_idle);
    let Shown::Step { detail: Some(done_detail), update: true, .. } = &completed[0] else {
        panic!("expected completion update on tracked subagent: {completed:?}")
    };
    assert_eq!(done_detail.id, "sub_async_1");
    assert_eq!(done_detail.status, StepStatus::Done);
    assert_eq!(done_detail.subagent.as_ref().and_then(|s| s.activity.as_deref()), None);
}

#[test]
fn antigravity_invoke_subagent_stays_running_without_receipt_and_parses_timestamped_receipts() {
    let mut turn = Turn::default();

    // Production Antigravity ACP often omits rawOutput/content on invoke_subagent completion.
    let spawn_no_output = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "sub_empty_1",
        "name": "invoke_subagent",
        "kind": "other",
        "status": "in_progress",
        "title": "invoke_subagent",
        "rawInput": {
            "TypeName": "research",
            "Role": "Go Bridge Reviewer",
            "Prompt": "Review Go bridge."
        }
    });
    let started = turn.shown(&spawn_no_output);
    let Shown::Step { detail: Some(detail), .. } = &started[0] else { panic!("expected subagent step") };
    assert_eq!(detail.status, StepStatus::Running);

    let completed_empty = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "sub_empty_1",
        "status": "completed"
    });
    let after_empty = turn.shown(&completed_empty);
    assert!(
        !after_empty.iter().any(|s| matches!(
            s,
            Shown::Step { detail: Some(d), .. } if d.id == "sub_empty_1" && d.status != StepStatus::Running
        )),
        "invoke_subagent completion with empty rawOutput must NOT mark subagent Done: {after_empty:?}"
    );

    // Timestamp-prefixed Antigravity spawn receipt must still parse conversationId and stay Running.
    let spawn_ts = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "sub_ts_1",
        "name": "invoke_subagent",
        "kind": "other",
        "status": "in_progress",
        "title": "invoke_subagent",
        "rawInput": {
            "TypeName": "research",
            "Role": "Rust Link Reviewer",
            "Prompt": "Review icebow-link."
        }
    });
    turn.shown(&spawn_ts);
    let receipt_ts = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "sub_ts_1",
        "status": "completed",
        "rawOutput": "Created At: 2026-12-11T21:41:52+08:00\nCompleted At: 2026-12-11T21:42:10+08:00\nCreated the following subagent:\n{\n  \"conversationId\": \"280b5892-93bc-4d99-8b74-71b293696f4c\"\n}\nThe subagent will send you a message when it has completed its task."
    });
    let after_ts = turn.shown(&receipt_ts);
    let Shown::Step { detail: Some(ts_detail), update: true, .. } = &after_ts[0] else {
        panic!("expected in-place agent_id update: {after_ts:?}")
    };
    assert_eq!(ts_detail.status, StepStatus::Running);
    assert_eq!(
        ts_detail.subagent.as_ref().and_then(|s| s.agent_id.as_deref()),
        Some("280b5892-93bc-4d99-8b74-71b293696f4c")
    );

    // A failed invoke_subagent launch must still mark the step Failed and preserve the error text.
    let spawn_fail = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "sub_fail_1",
        "name": "invoke_subagent",
        "kind": "other",
        "status": "in_progress",
        "title": "invoke_subagent",
        "rawInput": { "Role": "Broken Reviewer", "Prompt": "Test." }
    });
    turn.shown(&spawn_fail);
    let failed = turn.shown(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "sub_fail_1",
        "status": "failed",
        "rawOutput": "Subagent launch quota exceeded"
    }));
    let Shown::Step { detail: Some(fail_detail), update: true, .. } = &failed[0] else {
        panic!("expected failed update: {failed:?}")
    };
    assert_eq!(fail_detail.status, StepStatus::Failed);
    assert_eq!(fail_detail.output.as_deref(), Some("Subagent launch quota exceeded"));
}

#[test]
fn targeted_kill_wait_empty_poll_and_background_agents_update_status_accurately() {
    let mut turn = Turn::default();

    // Two Antigravity subagents + one swarm worker + one Codex spawn_agent + one Claude background Agent.
    for (call_id, role, conv_id) in [("ag_1", "Reviewer A", "conv-a"), ("ag_2", "Reviewer B", "conv-b")] {
        turn.shown(&json!({
            "sessionUpdate": "tool_call", "toolCallId": call_id, "name": "invoke_subagent",
            "kind": "other", "status": "in_progress", "title": "invoke_subagent",
            "rawInput": { "Role": role, "Prompt": "Review." }
        }));
        turn.shown(&json!({
            "sessionUpdate": "tool_call_update", "toolCallId": call_id, "status": "completed",
            "rawOutput": { "conversationId": conv_id }
        }));
    }
    turn.shown(&json!({
        "sessionUpdate": "tool_call", "toolCallId": "sw_1", "name": "swarm",
        "kind": "other", "status": "in_progress", "title": "swarm",
        "rawInput": { "action": "add", "name": "worker-1", "brief": "Implement fix." }
    }));
    turn.shown(&json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "sw_1", "status": "completed"
    }));
    turn.shown(&json!({
        "sessionUpdate": "tool_call", "toolCallId": "cx_1", "name": "spawn_agent",
        "kind": "other", "status": "in_progress", "title": "spawn_agent",
        "rawInput": { "agent_type": "explorer", "message": "Inspect crates." }
    }));
    let cx_receipt = turn.shown(&json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "cx_1", "status": "completed",
        "rawOutput": "{\"agent_id\": \"codex-1\"}"
    }));
    assert!(cx_receipt.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), update: true, .. }
            if d.id == "cx_1"
                && d.status == StepStatus::Running
                && d.subagent.as_ref().and_then(|sub| sub.agent_id.as_deref()) == Some("codex-1")
    )));
    turn.shown(&json!({
        "sessionUpdate": "tool_call", "toolCallId": "cc_bg", "name": "Agent",
        "kind": "other", "status": "in_progress", "title": "Agent",
        "rawInput": { "description": "Background audit", "prompt": "Audit.", "run_in_background": true }
    }));
    let cc_bg_spawn = turn.shown(&json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "cc_bg", "status": "completed"
    }));
    assert!(!cc_bg_spawn.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), .. } if d.id == "cc_bg" && d.status != StepStatus::Running
    )));

    // Targeted manage_subagents(kill) only finishes conv-a, leaving conv-b running.
    let kill_a = turn.shown(&json!({
        "sessionUpdate": "tool_call", "toolCallId": "kill_1", "name": "manage_subagents",
        "kind": "other", "status": "completed", "title": "manage_subagents",
        "rawInput": { "Action": "kill", "ConversationIds": ["conv-a"] }
    }));
    assert!(kill_a.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), update: true, .. } if d.id == "ag_1" && d.status == StepStatus::Done
    )));
    assert!(!kill_a.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), .. } if d.id == "ag_2"
    )));

    // Codex wait(ids: ["codex-1"]) completes cx_1 when wait finishes.
    turn.shown(&json!({
        "sessionUpdate": "tool_call", "toolCallId": "wait_1", "name": "wait",
        "kind": "other", "status": "in_progress", "title": "wait",
        "rawInput": { "ids": ["codex-1"] }
    }));
    let waited = turn.shown(&json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "wait_1", "status": "completed"
    }));
    assert!(waited.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), update: true, .. } if d.id == "cx_1" && d.status == StepStatus::Done
    )));

    // Claude background Agent finishes on async_task_state_update.
    let bg_done = turn.shown(&json!({
        "sessionUpdate": "async_task_state_update",
        "asyncTaskId": "task-bg-1",
        "name": "Background audit",
        "state": "completed"
    }));
    assert!(bg_done.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), update: true, .. } if d.id == "cc_bg" && d.status == StepStatus::Done
    )));

    // Empty manage_subagents(list) settles remaining direct subagents (ag_2) without touching swarm worker sw_1.
    let empty_poll = turn.shown(&json!({
        "sessionUpdate": "tool_call", "toolCallId": "poll_empty", "name": "manage_subagents",
        "kind": "other", "status": "completed", "title": "manage_subagents",
        "rawInput": { "Action": "list" },
        "rawOutput": "You have 0 active subagent(s): []"
    }));
    assert!(empty_poll.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), update: true, .. } if d.id == "ag_2" && d.status == StepStatus::Done
    )));
    assert!(!empty_poll.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), .. } if d.id == "sw_1"
    )));

    // swarm(action: "kill", name: "worker-1") completes the swarm worker.
    let kill_swarm = turn.shown(&json!({
        "sessionUpdate": "tool_call", "toolCallId": "sw_kill", "name": "swarm",
        "kind": "other", "status": "completed", "title": "swarm",
        "rawInput": { "action": "kill", "name": "worker-1" }
    }));
    assert!(kill_swarm.iter().any(|s| matches!(
        s,
        Shown::Step { detail: Some(d), update: true, .. } if d.id == "sw_1" && d.status == StepStatus::Done
    )));
}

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
    let words = super::super::Words::default();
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
