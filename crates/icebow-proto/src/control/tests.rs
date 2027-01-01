use serde_json::json;

use super::*;
use crate::{Base, Event, Hello, HostSettings, PasswordAsk, RexPaneSnapshot};

fn wire(frame: &Frame) -> Value {
    serde_json::to_value(frame).unwrap()
}

#[test]
fn a_request_reads_as_the_protocol_document_shows_it() {
    let call =
        Call::Send(Saying { text: "Fix the test".into(), projects: vec![ProjectId("p2".into())], ..Saying::default() });
    let frame = Frame::Req { id: 7, call };
    let params = json!({ "text": "Fix the test", "projects": ["p2"], "session": null, "about": null });
    let json = json!({ "frame": "req", "id": 7, "method": "sessions.send", "params": params });
    assert_eq!(wire(&frame), json);
    assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
}

#[test]
fn switching_the_agent_stops_a_turn_only_when_it_says_so() {
    let session = SessionId("w1".into());
    let rests = Call::SwitchAgent {
        session: session.clone(),
        agent: "codex-acp".into(),
        resume: false,
        interrupt: false,
        chosen: Vec::new(),
    };
    let json = json!({ "method": "sessions.agent", "params": { "session": "w1", "agent": "codex-acp" } });
    assert_eq!(serde_json::to_value(&rests).unwrap(), json, "as hosts that know no interrupting read it");
    assert_eq!(serde_json::from_value::<Call>(json).unwrap(), rests);

    let chosen = vec![Chosen { id: "model".into(), value: "o3".into() }];
    let stops = Call::SwitchAgent { session, agent: "codex-acp".into(), resume: false, interrupt: true, chosen };
    let params = json!({
        "session": "w1", "agent": "codex-acp", "interrupt": true, "chosen": [{ "id": "model", "value": "o3" }]
    });
    assert_eq!(serde_json::to_value(&stops).unwrap(), json!({ "method": "sessions.agent", "params": params }));
}

#[test]
fn where_a_new_sessions_work_goes_is_carried_in_branching() {
    let from_main = Saying {
        text: "Fix the test".into(),
        branching: Some(Branching::New { from: Base::Trunk }),
        ..Saying::default()
    };
    let params = serde_json::to_value(&from_main).unwrap();
    assert_eq!(params["branching"], json!({ "kind": "new", "from": "trunk" }));
    assert_eq!(serde_json::from_value::<Saying>(params).unwrap(), from_main);
}

#[test]
fn an_answer_is_ok_or_an_error() {
    let ok = Frame::Res { id: 7, answer: Answer::Ok(json!({ "session": "w1" })) };
    assert_eq!(wire(&ok), json!({ "frame": "res", "id": 7, "ok": { "session": "w1" } }));
    let error: Frame = serde_json::from_value(json!({ "frame": "res", "id": 8, "error": "no such session" })).unwrap();
    assert_eq!(error, Frame::Res { id: 8, answer: Answer::Error("no such session".into()) });
}

#[test]
fn events_and_items_carry_their_place() {
    let gone = Frame::Event(Event::Gone { seq: Seq(4), id: SessionId("w1".into()) });
    assert_eq!(wire(&gone), json!({ "frame": "event", "kind": "gone", "seq": 4, "id": "w1" }));
    let step = Frame::Item {
        session: SessionId("w1".into()),
        seq: Seq(2),
        at: 0,
        item: Item::Step { text: "Reading".into(), moment: false, detail: None },
    };
    let json = json!({ "frame": "item", "session": "w1", "seq": 2, "item": "step", "text": "Reading" });
    assert_eq!(wire(&step), json);
    assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), step);
    let attached = Item::Step { text: "Attached notes.txt".into(), moment: true, detail: None };
    let json = json!({ "item": "step", "text": "Attached notes.txt", "moment": true });
    assert_eq!(serde_json::to_value(&attached).unwrap(), json);
    assert_eq!(serde_json::from_value::<Item>(json).unwrap(), attached);
    let detailed = Item::Step {
        text: "Find state.sqlite path usage".into(),
        moment: false,
        detail: Some(StepDetail {
            id: "call_1".into(),
            status: StepStatus::Done,
            kind: Some(StepKind::Search),
            computer: Some("ROCKYPC".into()),
            command: Some("rg -n state.sqlite src".into()),
            cwd: Some("~/Icebow".into()),
            output: Some("src/main.rs:1:state.sqlite".into()),
            cut: false,
            exit_code: Some(0),
            file: Some(StepFile { path: "src/main.rs".into(), lines: Some((10, 20)) }),
            subagent: None,
            prompt: None,
            tool: None,
            started_ms: Some(1_000),
            finished_ms: Some(4_000),
        }),
    };
    let detailed_json = serde_json::to_value(&detailed).unwrap();
    assert_eq!(serde_json::from_value::<Item>(detailed_json).unwrap(), detailed);
    let tool_step = Item::Step {
        text: "Checked your computers".into(),
        moment: false,
        detail: Some(StepDetail {
            id: "ag1".into(),
            tool: Some(Box::new(StepTool {
                server: Some("icebow".into()),
                name: "list_computers".into(),
                input: Some("{\n  \"project\": \"Icebow\"\n}".into()),
            })),
            output: Some("RockyMac: 16 GB RAM".into()),
            ..StepDetail::default()
        }),
    };
    let tool_json = serde_json::to_value(&tool_step).unwrap();
    assert_eq!(serde_json::from_value::<Item>(tool_json).unwrap(), tool_step);
    let Item::Step { detail: Some(tool_detail), .. } = &tool_step else { unreachable!() };
    assert!(tool_detail.is_expandable());
    assert_eq!(tool_detail.tool.as_deref().unwrap().display_name(), "icebow \u{00b7} list_computers");
    let unknown_kind = json!({
        "item": "step",
        "text": "Future step",
        "detail": { "kind": "future_kind" }
    });
    let Item::Step { detail: Some(parsed), .. } = serde_json::from_value::<Item>(unknown_kind).unwrap() else {
        panic!("step with detail")
    };
    assert_eq!(parsed.kind, Some(StepKind::Other));
    let sub_step = Item::Step {
        text: "Subagent \u{00b7} Settings Auditor".into(),
        moment: false,
        detail: Some(StepDetail {
            id: "sub_1".into(),
            status: StepStatus::Running,
            subagent: Some(Box::new(StepSubagent {
                role: "Settings Auditor".into(),
                kind: Some("research".into()),
                brief: Some("Audit settings.".into()),
                activity: Some("Reading plugins.rs".into()),
                agent_id: Some("conv-1".into()),
                ..StepSubagent::default()
            })),
            ..StepDetail::default()
        }),
    };
    let sub_json = serde_json::to_value(&sub_step).unwrap();
    assert_eq!(serde_json::from_value::<Item>(sub_json).unwrap(), sub_step);
    let prompt_step = Item::Step {
        text: "You chose \u{201c}Allow\u{201d} \u{2014} Run JavaScript in live preview?".into(),
        moment: true,
        detail: Some(StepDetail {
            id: "prompt:pv1".into(),
            prompt: Some(Box::new(StepPrompt {
                title: "Run JavaScript in live preview?".into(),
                what: Some("document.title".into()),
                choice: Some("Allow".into()),
                answers: Vec::new(),
                expired: false,
            })),
            ..StepDetail::default()
        }),
    };
    let prompt_json = serde_json::to_value(&prompt_step).unwrap();
    assert_eq!(serde_json::from_value::<Item>(prompt_json).unwrap(), prompt_step);
    let timed = json!({ "frame": "item", "session": "w1", "seq": 3, "at": 1700, "item": "step", "text": "Run" });
    let Frame::Item { at, .. } = serde_json::from_value::<Frame>(timed).unwrap() else { panic!("an item") };
    assert_eq!(at, 1700);
}

#[test]
fn the_sessions_a_message_points_at_name_the_computer_only_of_those_elsewhere() {
    let here = Mention { title: "Chart the tides".into(), on: None };
    let there = Mention { title: "Build for Windows".into(), on: Some("The studio PC".into()) };
    let mentions = Item::Mentions { sessions: vec![here, there] };
    let json = json!({ "item": "mentions", "sessions": [
        { "title": "Chart the tides" },
        { "title": "Build for Windows", "on": "The studio PC" },
    ] });
    assert_eq!(serde_json::to_value(&mentions).unwrap(), json);
    assert_eq!(serde_json::from_value::<Item>(json).unwrap(), mentions);
}

#[test]
fn subagent_record_activity_only_flags_actual_errors_as_failed() {
    let mut sub = StepSubagent::default();
    sub.record_activity("Fix failed login test");
    assert_eq!(sub.steps.last().unwrap().status, StepStatus::Running);
    sub.record_activity("Read failed_steps.rs");
    assert_eq!(sub.steps.last().unwrap().status, StepStatus::Running);
    sub.record_activity("Search for timed out sockets");
    assert_eq!(sub.steps.last().unwrap().status, StepStatus::Running);

    sub.record_activity("Request failed.");
    assert_eq!(sub.steps.last().unwrap().status, StepStatus::Failed);
    sub.record_activity("Failed to connect to host");
    assert_eq!(sub.steps.last().unwrap().status, StepStatus::Failed);
    sub.record_activity("Command failed: exit 1");
    assert_eq!(sub.steps.last().unwrap().status, StepStatus::Failed);
    sub.record_activity("Request timed out");
    assert_eq!(sub.steps.last().unwrap().status, StepStatus::Failed);
    sub.record_activity("Rate limit hit");
    assert_eq!(sub.steps.last().unwrap().status, StepStatus::Failed);
    sub.record_activity("Rate limit retried");
    assert_eq!(sub.steps.last().unwrap().status, StepStatus::Running);
}

#[test]
fn to_dos_go_and_are_kept_as_the_plan_they_were_called_before() {
    let todos = Item::Todos { items: vec![Todo { text: "Run the tests".into(), state: TodoState::Going }] };
    let json = json!({ "item": "plan", "items": [{ "text": "Run the tests", "state": "going" }] });
    assert_eq!(serde_json::to_value(&todos).unwrap(), json);
    assert_eq!(serde_json::from_value::<Item>(json).unwrap(), todos);
}

#[test]
fn a_to_do_skipped_or_failed_goes_as_done_with_how_it_ended_for_apps_that_know_only_done() {
    let todo = |state| Todo { text: "Run the tests".into(), state };
    for (state, ended) in [(TodoState::Skipped, "skipped"), (TodoState::Failed, "failed")] {
        let json = json!({ "text": "Run the tests", "state": "done", "ended": ended });
        assert_eq!(serde_json::to_value(todo(state)).unwrap(), json);
        assert_eq!(serde_json::from_value::<Todo>(json).unwrap(), todo(state));
    }
    let done = json!({ "text": "Run the tests", "state": "done" });
    assert_eq!(serde_json::to_value(todo(TodoState::Done)).unwrap(), done, "a step done carries nothing more");
    let later = json!({ "text": "Run the tests", "state": "done", "ended": "handed_over" });
    assert_eq!(serde_json::from_value::<Todo>(later).unwrap(), todo(TodoState::Done), "an ending added later");
    let unheard = json!({ "text": "Run the tests", "state": "paused" });
    assert_eq!(serde_json::from_value::<Todo>(unheard).unwrap(), todo(TodoState::Waiting), "a state added later");
    let bare = json!({ "text": "Run the tests" });
    assert_eq!(serde_json::from_value::<Todo>(bare).unwrap(), todo(TodoState::Waiting));
}

#[test]
fn an_item_of_a_kind_added_later_is_skipped_not_refused() {
    let later = json!({ "frame": "item", "session": "w1", "seq": 3, "item": "terminal_mark", "at": 12 });
    let Frame::Item { item, .. } = serde_json::from_value::<Frame>(later).unwrap() else { panic!("an item") };
    assert_eq!(item, Item::Unknown);
}

#[test]
fn a_point_names_the_message_it_goes_back_before_and_a_rewind_the_message_it_took_out() {
    let point = Item::Point { of: 4, point: Point { cursor: "before:a1".into(), fork: true, rewind: false } };
    let json = json!({ "item": "point", "of": 4, "cursor": "before:a1", "fork": true });
    assert_eq!(serde_json::to_value(&point).unwrap(), json);
    assert_eq!(serde_json::from_value::<Item>(json).unwrap(), point);
    let rewound = Item::Rewound { to: 4 };
    assert_eq!(serde_json::to_value(&rewound).unwrap(), json!({ "item": "rewound", "to": 4 }));
    let instead = Saying { text: "Use rust".into(), session: Some(SessionId("w1".into())), ..Saying::default() };
    let edit = Frame::Req {
        id: 3,
        call: Call::Rewind { session: SessionId("w1".into()), to: 4, then: Some(instead), files: false },
    };
    let json = wire(&edit);
    assert_eq!((&json["method"], &json["params"]["to"]), (&json!("sessions.rewind"), &json!(4)));
    assert_eq!(json["params"]["then"]["text"], "Use rust");
    assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), edit);
    let fork = json!({ "frame": "req", "id": 4, "method": "sessions.fork", "params": { "session": "w1" } });
    let Frame::Req { call, .. } = serde_json::from_value::<Frame>(fork).unwrap() else { panic!("a request") };
    assert_eq!(call, Call::Fork { session: SessionId("w1".into()), before: None });
}

#[test]
fn compact_call_and_compacted_item_round_trip() {
    let call = Frame::Req {
        id: 9,
        call: Call::Compact {
            session: SessionId("w1".into()),
            instructions: Some("keep auth diff".into()),
            mode: crate::CompactMode::FreshHandoff,
        },
    };
    let encoded = wire(&call);
    assert_eq!(encoded["method"], "sessions.compact");
    assert_eq!(encoded["params"]["mode"], "fresh_handoff");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), call);

    let minimal = json!({ "frame": "req", "id": 10, "method": "sessions.compact", "params": { "session": "w1" } });
    let Frame::Req { call: parsed, .. } = serde_json::from_value::<Frame>(minimal).unwrap() else {
        panic!("a request");
    };
    assert_eq!(
        parsed,
        Call::Compact { session: SessionId("w1".into()), instructions: None, mode: crate::CompactMode::Auto }
    );

    let compacted = Item::Compacted {
        id: "c1".into(),
        status: crate::CompactionStatus::Completed,
        trigger: crate::CompactionTrigger::Manual,
        before_tokens: Some(168_000),
        after_tokens: Some(31_000),
        summary: "Kept auth state.".into(),
        error: None,
    };
    let encoded_item = serde_json::to_value(&compacted).unwrap();
    assert_eq!(encoded_item["item"], "compacted");
    assert_eq!(encoded_item["status"], "completed");
    assert_eq!(encoded_item["trigger"], "manual");
    assert_eq!(serde_json::from_value::<Item>(encoded_item).unwrap(), compacted);
}

#[test]
fn one_quote_goes_as_words_as_it_always_did_and_several_as_a_list() {
    let quoted = |about: &[&str]| {
        let said = Saying {
            text: "Why?".into(),
            about: about.iter().map(|&words| words.into()).collect(),
            ..Saying::default()
        };
        serde_json::to_value(&said).unwrap()["about"].clone()
    };
    assert_eq!(quoted(&[]), Value::Null);
    assert_eq!(quoted(&["at 02:14"]), json!("at 02:14"));
    assert_eq!(quoted(&["at 02:14", "1.9 s"]), json!(["at 02:14", "1.9 s"]));
    let read =
        |about: Value| serde_json::from_value::<Saying>(json!({ "text": "Why?", "about": about })).unwrap().about;
    assert_eq!(read(json!("at 02:14")), [Quote::from("at 02:14")]);
    assert_eq!(read(json!(["at 02:14", "1.9 s"])), [Quote::from("at 02:14"), Quote::from("1.9 s")]);
    assert!(read(Value::Null).is_empty());
    let older = serde_json::from_value::<Item>(json!({ "item": "said", "text": "Why?" })).unwrap();
    assert_eq!(
        older,
        Item::Said { delivery: None, text: "Why?".into(), about: Vec::new(), from: None, files: Vec::new() }
    );
}

#[test]
fn a_quoted_picture_is_words_that_show_it() {
    let quote = Quote::picture("tide [1].png", "icebow:shown/tide%20(1).png");
    assert_eq!(quote.words, "![tide 1.png](<icebow:shown/tide%20(1).png>)");
    assert_eq!(quote.quoted_picture(), Some(("tide 1.png", "icebow:shown/tide%20(1).png")));
    assert_eq!(Quote::from("![x](http://h/x.png)").quoted_picture(), Some(("x", "http://h/x.png")));
    assert_eq!(Quote::from("see ![x](x.png)").quoted_picture(), None);
    assert_eq!(Quote::from("at 02:14").quoted_picture(), None);
    let replied = Quote { reply: "Why red?".into(), ..quote.clone() };
    let moved = replied.picture_at(|_| Some("/tmp/tide.png".into()));
    assert_eq!(moved.quoted_picture(), Some(("tide 1.png", "/tmp/tide.png")));
    assert_eq!(moved.reply, "Why red?");
    assert_eq!(Quote::from("at 02:14").picture_at(|_| Some("/x".into())), Quote::from("at 02:14"));
}

#[test]
fn a_quoted_sidecar_reply_round_trips_as_plain_quote_words() {
    let quote = Quote::sidecar("@codex", "  1. Race in hook\n2. Missing check  ");
    assert_eq!(quote.words, "From @codex:\n1. Race in hook\n2. Missing check");
    assert_eq!(quote.quoted_sidecar(), Some(("codex", "1. Race in hook\n2. Missing check")));
    let wire = serde_json::to_value(&quote).unwrap();
    assert_eq!(wire, json!("From @codex:\n1. Race in hook\n2. Missing check"));
    assert_eq!(serde_json::from_value::<Quote>(wire).unwrap(), quote);
    assert_eq!(Quote::from("at 02:14").quoted_sidecar(), None);
    assert_eq!(Quote::from("From @bad handle:\nhi").quoted_sidecar(), None);
    assert_eq!(Quote::from("From @codex:\n   ").quoted_sidecar(), None);
}

#[test]
fn a_quote_with_a_reply_goes_with_its_reply_beside_plain_words() {
    let replied = Quote { words: "at 02:14".into(), reply: "Why so late?".into() };
    let about = vec![replied.clone(), Quote::from("1.9 s")];
    let said = Saying { text: String::new(), about: about.clone(), ..Saying::default() };
    let json = serde_json::to_value(&said).unwrap();
    assert_eq!(json["about"], json!([{ "words": "at 02:14", "reply": "Why so late?" }, "1.9 s"]));
    assert_eq!(serde_json::from_value::<Saying>(json).unwrap().about, about);
    let one = Saying { about: vec![replied.clone()], ..said };
    let json = serde_json::to_value(&one).unwrap();
    assert_eq!(json["about"], json!({ "words": "at 02:14", "reply": "Why so late?" }));
    assert_eq!(serde_json::from_value::<Saying>(json).unwrap().about, [replied]);
}

#[test]
fn asking_for_a_permission_names_it() {
    let frame = Frame::Req { id: 9, call: Call::Allow { permission: "screen".into() } };
    let json = json!({ "frame": "req", "id": 9, "method": "permissions.ask", "params": { "permission": "screen" } });
    assert_eq!(wire(&frame), json);
    assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
}

#[test]
fn a_hello_is_a_frame_like_any_other() {
    let hello = Frame::Hello(Hello::ours("0.1.0"));
    assert_eq!(wire(&hello)["frame"], "hello");
    assert_eq!(serde_json::from_value::<Frame>(wire(&hello)).unwrap(), hello);
}

#[test]
fn settings_the_host_sends_unasked_are_the_settings_beside_the_frame() {
    let settings = HostSettings { name: "The studio Mac".into(), agent: "auto".into(), ..HostSettings::default() };
    let frame = Frame::Settings(Box::new(settings));
    let json = wire(&frame);
    assert_eq!(
        (&json["frame"], &json["name"], &json["agent"]),
        (&json!("settings"), &json!("The studio Mac"), &json!("auto"))
    );
    assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
}

#[test]
fn what_a_session_is_busy_with_is_a_frame_and_none_leaves_the_words_out() {
    let session = SessionId("w1".into());
    let drawing = Frame::Busy { session: session.clone(), text: Some("Drawing\u{2026}".into()), since_ms: Some(1_000) };
    let json = json!({ "frame": "busy", "session": "w1", "text": "Drawing\u{2026}", "since_ms": 1_000 });
    assert_eq!(wire(&drawing), json);
    assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), drawing);
    let older_host = json!({ "frame": "busy", "session": "w1", "text": "Drawing\u{2026}" });
    let untimed = Frame::Busy { session: session.clone(), text: Some("Drawing\u{2026}".into()), since_ms: None };
    assert_eq!(serde_json::from_value::<Frame>(older_host).unwrap(), untimed);
    let done = Frame::Busy { session, text: None, since_ms: None };
    let json = json!({ "frame": "busy", "session": "w1" });
    assert_eq!(wire(&done), json);
    assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), done);
}

#[test]
fn remote_job_calls_round_trip_with_git_bundle_and_shell_selection() {
    let start = Frame::Req {
        id: 42,
        call: Call::StartJob {
            command: "scripts/build-macos.sh release".into(),
            folder: Some("/Users/me/Code/Icebow".into()),
            shell: JobShell::Sh,
            sync: JobSync::GitBundle {
                bundle_id: "0123456789abcdef".into(),
                bundle_name: "repo.bundle".into(),
                patch_id: None,
                patch_name: None,
                head: "deadbeef".into(),
            },
            env: BTreeMap::from([("CI".into(), "1".into())]),
            artifacts: vec!["build/*.dmg".into()],
            timeout_secs: 1800,
        },
    };
    let encoded = wire(&start);
    assert_eq!(encoded["method"], "jobs.start");
    assert_eq!(encoded["params"]["shell"], "sh");
    assert_eq!(encoded["params"]["sync"]["kind"], "git_bundle");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), start);

    let run = Frame::Req {
        id: 43,
        call: Call::RunOnComputer {
            session: SessionId("w1".into()),
            computer: "MacBook Pro".into(),
            command: "scripts/build-macos.sh release".into(),
            summary: Some("Build macOS release".into()),
            folder: None,
            shell: JobShell::Default,
            sync: true,
            artifacts: vec!["build/*.dmg".into()],
            timeout_secs: 1800,
            wait: 50,
        },
    };
    let encoded = wire(&run);
    assert_eq!(encoded["method"], "errands.run");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), run);

    let files = Frame::Req { id: 44, call: Call::JobFiles { job: JobId("j1".into()) } };
    let encoded = wire(&files);
    assert_eq!(encoded["method"], "jobs.files");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), files);

    let list_jobs = Frame::Req { id: 45, call: Call::ListJobs {} };
    let encoded = wire(&list_jobs);
    assert_eq!(encoded["method"], "jobs.list");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), list_jobs);

    let legacy_survey = json!({ "frame": "req", "id": 46, "method": "errands.computers", "params": {} });
    assert_eq!(
        serde_json::from_value::<Frame>(legacy_survey).unwrap(),
        Frame::Req { id: 46, call: Call::Survey { computer: None } }
    );
    let targeted_survey = Frame::Req { id: 47, call: Call::Survey { computer: Some("Studio PC".into()) } };
    let encoded = wire(&targeted_survey);
    assert_eq!(encoded["method"], "errands.computers");
    assert_eq!(encoded["params"]["computer"], "Studio PC");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), targeted_survey);
}

#[test]
fn asking_frame_defaults_at_computer_and_omits_when_false() {
    let legacy = json!({ "frame": "asking", "asking": true });
    assert_eq!(
        serde_json::from_value::<Frame>(legacy.clone()).unwrap(),
        Frame::Asking { asking: true, at_computer: false, password: None }
    );
    assert_eq!(wire(&Frame::Asking { asking: true, at_computer: false, password: None }), legacy);
    let at_computer = Frame::Asking { asking: true, at_computer: true, password: None };
    let encoded = wire(&at_computer);
    assert_eq!(encoded, json!({ "frame": "asking", "asking": true, "at_computer": true }));
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), at_computer);
}

#[test]
fn a_dialog_that_wants_the_password_is_told_of_and_answered_by_its_window() {
    let told = Frame::Asking {
        asking: false,
        at_computer: false,
        password: Some(PasswordAsk { window: 4715, says: "sudo is trying to execute a command.".into() }),
    };
    let encoded = wire(&told);
    assert_eq!(encoded["password"], json!({ "window": 4715, "says": "sudo is trying to execute a command." }));
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), told);

    for (call, method) in [
        (Call::GivePassword { window: 4715, password: "s3cret".into() }, "screen.give_password"),
        (Call::CancelPrompt { window: 4715 }, "screen.cancel_prompt"),
    ] {
        let asked = Frame::Req { id: 9, call };
        let encoded = wire(&asked);
        assert_eq!(encoded["method"], method);
        assert_eq!(encoded["params"]["window"], 4715);
        assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), asked);
    }
}

#[test]
fn rex_start_watch_and_live_pane_frames_round_trip() {
    let start = Frame::Req {
        id: 50,
        call: Call::RexStart {
            host: "studio".into(),
            label: Some("tests".into()),
            cwd: Some("/tmp/repo".into()),
            command: Some("cargo test".into()),
            notify_on_done: true,
            include_reply_hint: true,
            from_session: Some(SessionId("w9".into())),
            wait_seconds: 30,
        },
    };
    let encoded = wire(&start);
    assert_eq!(encoded["method"], "rex.start");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), start);

    let watch = Frame::Req {
        id: 51,
        call: Call::RexWatch {
            host: Some("studio".into()),
            session: Some("session:1".into()),
            block: Some("block:1".into()),
            blocks: Vec::new(),
            lines: Some(120),
            vt_only: false,
            cols: None,
            rows: None,
            update_viewport: false,
            force_refresh: false,
        },
    };
    let encoded = wire(&watch);
    assert_eq!(encoded["method"], "rex.watch");
    assert!(encoded["params"].get("blocks").is_none());
    assert!(encoded["params"].get("vt_only").is_none());
    assert!(encoded["params"].get("cols").is_none());
    assert!(encoded["params"].get("rows").is_none());
    assert!(encoded["params"].get("update_viewport").is_none());
    assert!(encoded["params"].get("force_refresh").is_none());
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), watch);

    let watch_vt = Frame::Req {
        id: 510,
        call: Call::RexWatch {
            host: Some("studio".into()),
            session: Some("session:1".into()),
            block: Some("block:1".into()),
            blocks: vec!["block:1".into(), "block:2".into()],
            lines: Some(120),
            vt_only: true,
            cols: Some(132),
            rows: Some(44),
            update_viewport: true,
            force_refresh: true,
        },
    };
    let encoded = wire(&watch_vt);
    assert_eq!(encoded["params"]["blocks"], serde_json::json!(["block:1", "block:2"]));
    assert_eq!(encoded["params"]["vt_only"], true);
    assert_eq!(encoded["params"]["cols"], 132);
    assert_eq!(encoded["params"]["rows"], 44);
    assert_eq!(encoded["params"]["update_viewport"], true);
    assert_eq!(encoded["params"]["force_refresh"], true);
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), watch_vt);

    let pane = Frame::RexPane(Box::new(RexPaneSnapshot {
        host_id: "studio".into(),
        host: "Studio".into(),
        session_id: "session:1".into(),
        session_label: "tests".into(),
        block_id: "block:1".into(),
        block_label: "tests".into(),
        title: Some("cargo".into()),
        pwd: Some("/tmp/repo".into()),
        program_state: Some("working".into()),
        program_kind: None,
        program_detail: None,
        process: Some("cargo".into()),
        process_ancestors: vec!["zsh".into()],
        output: "running 4 tests\n".into(),
    }));
    let encoded = wire(&pane);
    assert_eq!(encoded["frame"], "rex_pane");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), pane);

    let out = Frame::RexOutput {
        host_id: "studio".into(),
        session_id: "session:1".into(),
        block_id: "block:1".into(),
        data: Bytes(b"GHOSTSNP\x00\x01".to_vec()),
        fresh: true,
        nonce: Some(42),
    };
    let encoded = wire(&out);
    assert_eq!(encoded["frame"], "rex_output");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), out);

    let rex_err = Frame::RexError {
        host_id: "studio".into(),
        session_id: "session:1".into(),
        block_id: "block:1".into(),
        error: "Rex host is not connected".into(),
    };
    let encoded = wire(&rex_err);
    assert_eq!(encoded["frame"], "rex_error");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), rex_err);

    let write = Frame::Req {
        id: 52,
        call: Call::RexWrite {
            host: "studio".into(),
            session: "session:1".into(),
            block: "block:1".into(),
            data: Bytes(b"ls\r".to_vec()),
        },
    };
    let encoded = wire(&write);
    assert_eq!(encoded["method"], "rex.write");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), write);

    let resize = Frame::Req {
        id: 53,
        call: Call::RexResize {
            host: "studio".into(),
            session: "session:1".into(),
            block: "block:1".into(),
            cols: 120,
            rows: 36,
        },
    };
    let encoded = wire(&resize);
    assert_eq!(encoded["method"], "rex.resize");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), resize);

    let add_pane = Frame::Req {
        id: 54,
        call: Call::RexAddPane {
            host: "studio".into(),
            session: "session:1".into(),
            anchor_block: Some("block:1".into()),
            cwd: Some("/Users/dev".into()),
            mode: crate::RexAddMode::SplitRight,
        },
    };
    let encoded = wire(&add_pane);
    assert_eq!(encoded["method"], "rex.add_pane");
    assert_eq!(encoded["params"]["mode"], "split_right");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), add_pane);

    let resize_split = Frame::Req {
        id: 541,
        call: Call::RexResizeSplit {
            host: "studio".into(),
            session: "session:1".into(),
            before_block: "block:1".into(),
            after_block: "block:2".into(),
            direction: crate::RexSplitDirection::Horizontal,
            ratio: 0.625,
        },
    };
    let encoded = wire(&resize_split);
    assert_eq!(encoded["method"], "rex.resize_split");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), resize_split);

    let move_pane = Frame::Req {
        id: 542,
        call: Call::RexMovePane {
            host: "studio".into(),
            session: "session:1".into(),
            block: "block:2".into(),
            anchor_block: "block:1".into(),
            direction: crate::RexSplitDirection::Vertical,
            side: crate::RexSplitSide::Before,
        },
    };
    let encoded = wire(&move_pane);
    assert_eq!(encoded["method"], "rex.move_pane");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), move_pane);

    let merge_window = Frame::Req {
        id: 543,
        call: Call::RexMergeWindow {
            host: "studio".into(),
            session: "session:1".into(),
            block: "block:2".into(),
            anchor_block: "block:1".into(),
            direction: crate::RexSplitDirection::Horizontal,
            side: crate::RexSplitSide::After,
        },
    };
    let encoded = wire(&merge_window);
    assert_eq!(encoded["method"], "rex.merge_window");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), merge_window);

    let break_pane = Frame::Req {
        id: 544,
        call: Call::RexBreakPane { host: "studio".into(), session: "session:1".into(), block: "block:2".into() },
    };
    let encoded = wire(&break_pane);
    assert_eq!(encoded["method"], "rex.break_pane");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), break_pane);

    let swap_panes = Frame::Req {
        id: 543,
        call: Call::RexSwapPanes {
            host: "studio".into(),
            session: "session:1".into(),
            block: "block:1".into(),
            other_block: "block:2".into(),
        },
    };
    let encoded = wire(&swap_panes);
    assert_eq!(encoded["method"], "rex.swap_panes");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), swap_panes);

    let zoom_pane = Frame::Req {
        id: 544,
        call: Call::RexZoomPane {
            host: "studio".into(),
            session: "session:1".into(),
            block: "block:1".into(),
            zoom: Some(true),
        },
    };
    let encoded = wire(&zoom_pane);
    assert_eq!(encoded["method"], "rex.zoom_pane");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), zoom_pane);

    let float_pane = Frame::Req {
        id: 547,
        call: Call::RexFloatPane {
            host: "studio".into(),
            session: "session:1".into(),
            block: "block:2".into(),
            bounds: [0.15, 0.12, 0.7, 0.72],
        },
    };
    let encoded = wire(&float_pane);
    assert_eq!(encoded["method"], "rex.float_pane");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), float_pane);

    let resize_layer = Frame::Req {
        id: 548,
        call: Call::RexResizeLayer {
            host: "studio".into(),
            session: "session:1".into(),
            layer_id: "layer:2".into(),
            bounds: [0.1, 0.1, 0.6, 0.6],
        },
    };
    let encoded = wire(&resize_layer);
    assert_eq!(encoded["method"], "rex.resize_layer");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), resize_layer);

    let raise_layer = Frame::Req {
        id: 549,
        call: Call::RexRaiseLayer { host: "studio".into(), session: "session:1".into(), layer_id: "layer:2".into() },
    };
    let encoded = wire(&raise_layer);
    assert_eq!(encoded["method"], "rex.raise_layer");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), raise_layer);

    let set_layer_state = Frame::Req {
        id: 550,
        call: Call::RexSetLayerState {
            host: "studio".into(),
            session: "session:1".into(),
            layer_id: "layer:2".into(),
            minimized: true,
            focus: false,
        },
    };
    let encoded = wire(&set_layer_state);
    assert_eq!(encoded["method"], "rex.set_layer_state");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), set_layer_state);

    let focus_pane = Frame::Req {
        id: 545,
        call: Call::RexFocusPane { host: "studio".into(), session: "session:1".into(), block: "block:2".into() },
    };
    let encoded = wire(&focus_pane);
    assert_eq!(encoded["method"], "rex.focus_pane");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), focus_pane);

    let close_window = Frame::Req {
        id: 546,
        call: Call::RexCloseWindow { host: "studio".into(), session: "session:1".into(), window: "window:1".into() },
    };
    let encoded = wire(&close_window);
    assert_eq!(encoded["method"], "rex.close_window");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), close_window);

    let close_pane = Frame::Req {
        id: 55,
        call: Call::RexClosePane { host: "studio".into(), session: "session:1".into(), block: "block:1".into() },
    };
    let encoded = wire(&close_pane);
    assert_eq!(encoded["method"], "rex.close_pane");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), close_pane);

    let rename_session = Frame::Req {
        id: 56,
        call: Call::RexRenameSession { host: "studio".into(), session: "session:1".into(), label: "backend".into() },
    };
    let encoded = wire(&rename_session);
    assert_eq!(encoded["method"], "rex.rename_session");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), rename_session);

    let delete_session =
        Frame::Req { id: 57, call: Call::RexDeleteSession { host: "studio".into(), session: "session:1".into() } };
    let encoded = wire(&delete_session);
    assert_eq!(encoded["method"], "rex.delete_session");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), delete_session);

    let list_frame = Frame::RexList(Box::new(crate::RexListSnapshot {
        hosts: vec![crate::RexHostDetail {
            id: "studio".into(),
            label: "Studio".into(),
            host: "studio.ts.net".into(),
            endpoints: vec!["ssh://studio-fallback".into()],
            port: 443,
            enabled: true,
            notify_blocked: true,
            state: crate::RexHostState::Connected,
            client_label: Some("icebow".into()),
            error: None,
            sessions: Vec::new(),
            icon: Some("cloud".into()),
            discovered_from: Some("rockymac-rex".into()),
            server_host_id: Some("host-studio".into()),
            is_local: false,
        }],
        rex_reply_hint: String::new(),
    }));
    let encoded = wire(&list_frame);
    assert_eq!(encoded["frame"], "rex_list");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), list_frame);
}

#[test]
fn screen_control_calls_stay_backward_compatible_and_round_trip() {
    // Plain left single-click omits button/clicks so older hosts still parse it unchanged.
    let plain_click = Frame::Req {
        id: 1,
        call: Call::Click { display: 0, x: 100.0, y: 200.0, button: MouseButton::Left, clicks: 1 },
    };
    let encoded = wire(&plain_click);
    assert_eq!(encoded["params"], json!({ "display": 0, "x": 100.0, "y": 200.0 }));
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), plain_click);

    // Double right-click carries button and click count.
    let right_dbl =
        Frame::Req { id: 2, call: Call::Click { display: 1, x: 50.0, y: 75.0, button: MouseButton::Right, clicks: 2 } };
    let encoded = wire(&right_dbl);
    assert_eq!(encoded["params"]["button"], "right");
    assert_eq!(encoded["params"]["clicks"], 2);
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), right_dbl);

    // Drag pointer, scroll, hotkey, and clipboard round-trip cleanly.
    let drag = Frame::Req {
        id: 3,
        call: Call::Pointer { display: 0, x: 300.0, y: 400.0, phase: PointerPhase::Drag, button: MouseButton::Left },
    };
    assert_eq!(serde_json::from_value::<Frame>(wire(&drag)).unwrap(), drag);

    let scroll = Frame::Req { id: 4, call: Call::Scroll { display: 0, x: 100.0, y: 200.0, dx: 0.0, dy: -120.0 } };
    assert_eq!(serde_json::from_value::<Frame>(wire(&scroll)).unwrap(), scroll);

    let hotkey = Frame::Req {
        id: 5,
        call: Call::Hotkey { key: "v".into(), modifiers: KeyModifiers { primary: true, ..Default::default() } },
    };
    assert_eq!(serde_json::from_value::<Frame>(wire(&hotkey)).unwrap(), hotkey);

    let clip_get = Frame::Req { id: 6, call: Call::ClipboardGet {} };
    assert_eq!(serde_json::from_value::<Frame>(wire(&clip_get)).unwrap(), clip_get);

    let clip_set = Frame::Req { id: 7, call: Call::ClipboardSet { text: "hello".into(), paste: true } };
    assert_eq!(serde_json::from_value::<Frame>(wire(&clip_set)).unwrap(), clip_set);

    // Legacy screen.look without `since` or `quality` still deserializes cleanly.
    let legacy_look = json!({
        "frame": "req",
        "id": 8,
        "method": "screen.look",
        "params": { "display": 0, "width": 1600 }
    });
    assert_eq!(
        serde_json::from_value::<Frame>(legacy_look).unwrap(),
        Frame::Req { id: 8, call: Call::Look { display: 0, view: None, width: 1600, since: None, quality: None } }
    );
}

#[test]
fn session_project_call_round_trips() {
    let add = Frame::Req {
        id: 1,
        call: Call::SessionProject { session: SessionId("w12".into()), project: ProjectId("p4".into()), include: true },
    };
    let encoded = wire(&add);
    assert_eq!(encoded["method"], "sessions.project");
    assert_eq!(encoded["params"]["include"], true);
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), add);

    let remove = Frame::Req {
        id: 2,
        call: Call::SessionProject {
            session: SessionId("w12".into()),
            project: ProjectId("p4".into()),
            include: false,
        },
    };
    let encoded = wire(&remove);
    assert_eq!(encoded["params"]["include"], false);
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), remove);
}

#[test]
fn managed_repo_calls_and_types_round_trip() {
    use crate::{
        ForgeKind, ForgeRemote, ForgeRepo, ForgeRepos, ForgeReposResponse, ManagedProjectStatus, PrepareFailure,
        PrepareFailureKind, Project,
    };

    let list = Frame::Req {
        id: 10,
        call: Call::ForgeRepos {
            host: "github.com".into(),
            query: "icebow".into(),
            refresh: true,
            search_remote: true,
            limit: Some(50),
        },
    };
    let encoded = wire(&list);
    assert_eq!(encoded["method"], "forge.repos");
    assert_eq!(encoded["params"]["search_remote"], true);
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), list);

    let legacy_list = json!({ "frame": "req", "id": 11, "method": "forge.repos", "params": {} });
    assert_eq!(
        serde_json::from_value::<Frame>(legacy_list).unwrap(),
        Frame::Req {
            id: 11,
            call: Call::ForgeRepos {
                host: String::new(),
                query: String::new(),
                refresh: false,
                search_remote: false,
                limit: None,
            },
        }
    );

    let retry = Frame::Req { id: 12, call: Call::RetryPrepare { session: SessionId("w9".into()) } };
    let encoded = wire(&retry);
    assert_eq!(encoded["method"], "sessions.retryPrepare");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), retry);

    let status = Frame::Req { id: 13, call: Call::ManagedProjectStatus { project: ProjectId("p7".into()) } };
    let encoded = wire(&status);
    assert_eq!(encoded["method"], "projects.managedStatus");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), status);

    let remove =
        Frame::Req { id: 14, call: Call::RemoveManagedProject { project: ProjectId("p7".into()), force: true } };
    let encoded = wire(&remove);
    assert_eq!(encoded["method"], "projects.removeManaged");
    assert_eq!(encoded["params"]["force"], true);
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), remove);

    let mut saying = Saying { text: "Check CI".into(), ..Saying::default() };
    saying.repos.push(ForgeRemote { kind: ForgeKind::GitHub, host: "github.com".into(), repo: "tacshi/Icebow".into() });
    let send = Frame::Req { id: 15, call: Call::Send(saying.clone()) };
    let encoded = wire(&send);
    assert_eq!(encoded["params"]["repos"][0]["repo"], "tacshi/Icebow");
    assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), send);

    let failure = PrepareFailure {
        message: "Authentication failed".into(),
        kind: PrepareFailureKind::Auth,
        forge: Some(ForgeKind::GitHub),
        forge_host: Some("github.com".into()),
        retryable: true,
    };
    let failure_wire = serde_json::to_value(&failure).unwrap();
    assert_eq!(serde_json::from_value::<PrepareFailure>(failure_wire).unwrap(), failure);
    let unknown_kind: PrepareFailure =
        serde_json::from_value(json!({ "message": "oops", "kind": "future_kind" })).unwrap();
    assert_eq!(unknown_kind.kind, PrepareFailureKind::Other);

    let resp = ForgeReposResponse {
        hosts: vec![ForgeRepos {
            host: "github.com".into(),
            repos: vec![ForgeRepo {
                kind: ForgeKind::GitHub,
                host: "github.com".into(),
                full_name: "tacshi/Icebow".into(),
                ..ForgeRepo::default()
            }],
        }],
        failed: Vec::new(),
        stale: true,
        updated_ms: 12345,
    };
    assert_eq!(serde_json::from_value::<ForgeReposResponse>(serde_json::to_value(&resp).unwrap()).unwrap(), resp);

    let managed_status = ManagedProjectStatus {
        bytes: 4096,
        active_sessions: 0,
        archived_sessions: 1,
        worktrees: 1,
        dirty_worktrees: 1,
        unpushed_commits: 2,
        stashes: 1,
        unpushed_branches: vec!["w1".into()],
    };
    assert!(managed_status.has_unsaved_work());
    assert_eq!(
        serde_json::from_value::<ManagedProjectStatus>(serde_json::to_value(&managed_status).unwrap()).unwrap(),
        managed_status
    );

    let legacy_project: Project = serde_json::from_value(json!({
        "id": "p1",
        "name": "Icebow",
        "path": "/tmp/Icebow"
    }))
    .unwrap();
    assert!(!legacy_project.managed);
}

#[test]
fn what_a_person_does_themselves_goes_as_the_protocol_document_shows_it() {
    let session = || SessionId("w1".into());
    let schedule = crate::Schedule {
        id: "a1".into(),
        title: "Morning check".into(),
        text: "Look for new failures".into(),
        when: crate::When::Clock { hour: Some(9), minute: 30, days: vec![0, 4], every_hours: None, between: None },
        policy: crate::SchedulePolicy {
            on_ac_power: true,
            on_miss: crate::OnMiss::SkipIfLate { mins: 30 },
            on_overlap: crate::OnOverlap::CancelPrevious,
            max_mins: Some(45),
            quiet_when_clear: true,
            memory: crate::Memory::LastSummary,
        },
        ..Default::default()
    };
    let calls = [
        (Call::GitStatus { session: session() }, "git.status", json!({ "session": "w1" })),
        (
            Call::GitAct {
                session: session(),
                at: 1,
                act: GitAct::Commit { message: "Set the tides".into(), push: true },
            },
            "git.act",
            json!({ "session": "w1", "at": 1, "act": "commit", "message": "Set the tides", "push": true }),
        ),
        (
            Call::GitAct { session: session(), at: 0, act: GitAct::Discard { paths: vec!["a.txt".into()] } },
            "git.act",
            json!({ "session": "w1", "at": 0, "act": "discard", "paths": ["a.txt"] }),
        ),
        (
            Call::GitAct { session: session(), at: 0, act: GitAct::Stash },
            "git.act",
            json!({ "session": "w1", "at": 0, "act": "stash" }),
        ),
        (
            Call::Move { session: session(), act: crate::MoveAct::Look },
            "sessions.move",
            json!({ "session": "w1", "act": "look" }),
        ),
        (
            Call::Move {
                session: session(),
                act: crate::MoveAct::Begin {
                    to: crate::HostId("h2".into()),
                    agent: Some("codex-acp".into()),
                    now: true,
                    left_out: false,
                },
            },
            "sessions.move",
            json!({ "session": "w1", "act": "begin", "to": "h2", "agent": "codex-acp", "now": true }),
        ),
        (
            Call::MoveIn { session: session(), act: crate::MoveInAct::GoOn { parcel: "0123456789abcdef".into() } },
            "sessions.moveIn",
            json!({ "session": "w1", "act": "go_on", "parcel": "0123456789abcdef" }),
        ),
        (
            Call::MoveMember {
                session: session(),
                member: crate::SessionId("w2".into()),
                computer: "ROCKYPC".into(),
                agent: Some("codex-acp".into()),
                now: true,
                left_out: false,
                wait: 50,
            },
            "team.move_member",
            json!({
                "session": "w1", "member": "w2", "computer": "ROCKYPC", "agent": "codex-acp", "now": true, "wait": 50
            }),
        ),
        (
            Call::MoveIn {
                session: session(),
                act: crate::MoveInAct::TeamFollows {
                    root: crate::SessionId("w2".into()),
                    to: crate::HostId("h2".into()),
                    computer: "ROCKYPC".into(),
                    agent_id: "codex-acp".into(),
                    agent_name: "Codex".into(),
                    gone: true,
                },
            },
            "sessions.moveIn",
            json!({
                "session": "w1", "act": "team_follows", "root": "w2", "to": "h2", "computer": "ROCKYPC",
                "agent_id": "codex-acp", "agent_name": "Codex", "gone": true
            }),
        ),
        (
            Call::EditFile { session: session(), path: "a.txt".into() },
            "results.editFile",
            json!({ "session": "w1", "path": "a.txt" }),
        ),
        (
            Call::WriteFile { session: session(), path: "a.txt".into(), text: "b".into(), version: "v".into() },
            "results.writeFile",
            json!({ "session": "w1", "path": "a.txt", "text": "b", "version": "v" }),
        ),
        (Call::SetWeb { web: None }, "web.set", json!({ "web": null })),
        (Call::OpenWeb {}, "web.open", json!({})),
        (Call::ClearArchived { sessions: Vec::new() }, "sessions.clearArchived", json!({})),
        (Call::ClearArchived { sessions: vec![session()] }, "sessions.clearArchived", json!({ "sessions": ["w1"] })),
        (Call::BeginSchedule { id: "a1".into() }, "schedules.begin", json!({ "id": "a1" })),
        (
            Call::TestScheduleGate {
                id: Some("a1".into()),
                projects: Vec::new(),
                branching: None,
                gate: crate::Gate::Command { run: "true".into() },
            },
            "schedules.testGate",
            json!({ "id": "a1", "gate": { "kind": "command", "run": "true" } }),
        ),
        (Call::ScheduleRuns { id: "a1".into(), limit: Some(20) }, "schedules.runs", json!({ "id": "a1", "limit": 20 })),
        (
            Call::ReportScheduleOutcome { session: session(), quiet: true, summary: "All checks green.".into() },
            "schedules.reportOutcome",
            json!({ "session": "w1", "quiet": true, "summary": "All checks green." }),
        ),
        (
            Call::PastSessions {
                session: session(),
                look: crate::PastLook::Find {
                    seek: crate::PastSeek::Changed("src/tide.rs".into()),
                    project: None,
                    since: Some("2026-12-01".into()),
                },
            },
            "sessions.past",
            json!({
                "session": "w1",
                "look": { "look": "find", "seek": { "changed": "src/tide.rs" }, "since": "2026-12-01" }
            }),
        ),
        (Call::RemoveSchedule { id: "a1".into() }, "schedules.remove", json!({ "id": "a1" })),
        (
            Call::SaveSchedule { schedule: schedule.clone() },
            "schedules.save",
            json!({ "schedule": serde_json::to_value(&schedule).unwrap() }),
        ),
        (
            Call::ActOnSchedule {
                session: session(),
                computer: "Studio".into(),
                act: crate::ScheduleAct::Update {
                    id: "a1".into(),
                    words: crate::ScheduleWords { time: Some(":15".into()), ..Default::default() },
                },
                wait: 5,
            },
            "schedules.act",
            json!({
                "session": "w1", "computer": "Studio", "wait": 5,
                "act": { "action": "update", "id": "a1", "time": ":15" }
            }),
        ),
    ];
    for (call, method, params) in calls {
        let frame = Frame::Req { id: 7, call };
        let json = json!({ "frame": "req", "id": 7, "method": method, "params": params });
        assert_eq!(wire(&frame), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
    }
}

#[test]
fn a_reason_added_later_does_not_hide_the_schedule_it_is_about() {
    let missed = |json: Value| serde_json::from_value::<crate::Missed>(json).unwrap();
    assert_eq!(missed(json!({ "kind": "still_going" })), crate::Missed::StillGoing);
    assert_eq!(missed(json!({ "kind": "late" })), crate::Missed::Late);
    assert_eq!(missed(json!({ "kind": "skipped_gate" })), crate::Missed::SkippedGate);
    assert_eq!(missed(json!({ "kind": "on_battery" })), crate::Missed::OnBattery);
    assert_eq!(missed(json!({ "kind": "paused_after_failures" })), crate::Missed::PausedAfterFailures);
    assert_eq!(missed(json!({ "kind": "failed", "why": "offline" })), crate::Missed::Failed { why: "offline".into() });
    assert_eq!(missed(json!({ "kind": "too_warm", "by": 4 })), crate::Missed::Unknown);
    assert_eq!(
        serde_json::from_value::<crate::OnOverlap>(json!({ "kind": "queue" })).unwrap(),
        crate::OnOverlap::Unknown
    );
    assert_eq!(
        serde_json::from_value::<crate::Memory>(json!({ "kind": "last_summary" })).unwrap(),
        crate::Memory::LastSummary
    );
    assert_eq!(
        serde_json::from_value::<crate::Memory>(json!({ "kind": "full_thread" })).unwrap(),
        crate::Memory::Unknown
    );

    assert_eq!(
        serde_json::from_value::<crate::When>(json!({
            "kind": "once", "year": 2026, "month": 12, "day": 30, "hour": 2, "minute": 15
        }))
        .unwrap(),
        crate::When::Once { year: 2026, month: 12, day: 30, hour: 2, minute: 15 }
    );
    assert_eq!(serde_json::from_value::<crate::When>(json!({ "kind": "lunar" })).unwrap(), crate::When::Unknown);
    assert_eq!(
        serde_json::from_value::<crate::Gate>(json!({ "kind": "new_commits" })).unwrap(),
        crate::Gate::NewCommits
    );
    assert_eq!(
        serde_json::from_value::<crate::Gate>(json!({ "kind": "command", "run": "true" })).unwrap(),
        crate::Gate::Command { run: "true".into() }
    );
    assert_eq!(serde_json::from_value::<crate::Gate>(json!({ "kind": "weather" })).unwrap(), crate::Gate::Unknown);
    assert_eq!(serde_json::from_value::<crate::OnMiss>(json!({ "kind": "retry" })).unwrap(), crate::OnMiss::Unknown);

    let work = crate::HourRange { start: 9, end: 18 };
    assert!(work.is_valid() && !work.is_all_day());
    assert!(!work.contains(8) && work.contains(9) && work.contains(17) && !work.contains(18));
    let night = crate::HourRange { start: 22, end: 6 };
    assert!(
        night.is_valid()
            && !night.contains(21)
            && night.contains(22)
            && night.contains(0)
            && night.contains(5)
            && !night.contains(6)
    );
    assert!(crate::HourRange { start: 0, end: 24 }.is_all_day());
    assert!(!crate::HourRange { start: 9, end: 9 }.is_valid());
    assert!(!crate::HourRange { start: 24, end: 1 }.is_valid());
    assert!(!crate::HourRange { start: 9, end: 0 }.is_valid());
}
