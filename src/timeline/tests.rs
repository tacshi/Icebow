use icebow_proto::TodoState;

use super::*;

fn step(by: By, text: &str, at: u64) -> Step {
    Step {
        text: text.into(),
        by,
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
        at,
        seq: 0,
        point: None,
        turn: None,
    }
}

#[test]
fn a_time_reads_as_how_long_ago() {
    let now = 1_000_000_000.0;
    let before = |minutes: f64| (now - minutes * 60_000.0) as u64;
    assert_eq!(ago(now, before(0.5)), "Just now");
    assert_eq!(ago(now, before(1.0)), "1 min ago");
    assert_eq!(ago(now, before(59.9)), "59 min ago");
    assert_eq!(ago(now, before(60.0)), "1 h ago");
    assert_eq!(ago(now, before(23.0 * 60.0 + 59.0)), "23 h ago");
    assert_eq!(ago(now, before(24.0 * 60.0)), "1 d ago");
    assert_eq!(ago(now, before(9.0 * 24.0 * 60.0)), "9 d ago");
}

#[test]
fn a_glimpse_says_the_step_a_turn_is_on_what_was_said_last_and_how_far_its_to_dos_are() {
    let todo = |text: &str, state| Todo { text: text.into(), state };
    let listed = Step {
        todos: vec![todo("Read", TodoState::Done), todo("Fix", TodoState::Done), todo("Test", TodoState::Going)],
        ..step(By::Todos, "", 0)
    };
    let steps = [
        step(By::Person, "Fix the tides", 0),
        step(By::Agent, "Read tides.csv", 0),
        step(By::Answer, "The **Tuesday** times were off.", 0),
        step(By::Person, "Now test it", 0),
        listed,
        step(By::Agent, "Edit tides.csv", 0),
        step(By::AgentSaid, "Fixed `tue`; running\n\n- the tests", 0),
        step(By::Moment, "Compacted", 0),
        step(By::Agent, "cargo test", 0),
    ];
    let live = glimpse(&steps, true, None);
    assert_eq!(live.doing.as_deref(), Some("cargo test"));
    assert_eq!(live.said.as_deref(), Some("Fixed tue; running the tests"));
    assert_eq!(live.todos, Some((2, 3)));
    assert_eq!(live.steps, 3, "the steps of the last turn only");
    let busy = glimpse(&steps, true, Some("Drawing\u{2026}"));
    assert_eq!(busy.doing.as_deref(), Some("Drawing\u{2026}"), "what the agent says it is busy with comes first");
    assert_eq!(glimpse(&steps, false, Some("Drawing")).doing, None, "an ended turn is on no step");
    let talking = glimpse(&steps[..7], true, None);
    assert_eq!(talking.doing, None, "a turn whose agent spoke after its last step is on none");
    let asked = [&steps[..], &[step(By::Role, "", 0)]].concat();
    assert_eq!(glimpse(&asked, true, None).doing.as_deref(), Some("cargo test"), "an agent asked beside it is no step");
    let first = glimpse(&steps[..3], false, None);
    assert_eq!(first.said.as_deref(), Some("The Tuesday times were off."));
    assert_eq!(first.todos, None, "a turn with no list has no to-dos");
    assert_eq!(glimpse(&[], true, None), Glimpse::default());

    let tool_step = Step {
        detail: Some(StepDetail { kind: Some(StepKind::Tool), ..StepDetail::default() }),
        ..step(By::Agent, "Read Docs from NSH", 0)
    };
    let with_kind = glimpse(&[tool_step], true, None);
    assert_eq!(with_kind.doing.as_deref(), Some("Read Docs from NSH"));
    assert_eq!(with_kind.doing_kind, Some(StepKind::Tool));
    let busy_override = glimpse(
        &[Step {
            detail: Some(StepDetail { kind: Some(StepKind::Tool), ..StepDetail::default() }),
            ..step(By::Agent, "Read Docs", 0)
        }],
        true,
        Some("Thinking\u{2026}"),
    );
    assert_eq!(busy_override.doing_kind, None, "busy override clears previous step's structured kind");
    let legacy_guardian = glimpse(
        &[Step {
            detail: Some(StepDetail {
                id: "guardian_assessment:7f93".into(),
                kind: Some(StepKind::Think),
                ..StepDetail::default()
            }),
            ..step(By::Agent, "Guardian Review", 0)
        }],
        true,
        None,
    );
    assert_eq!(legacy_guardian.doing_kind, Some(StepKind::Guardian));
}

#[test]
fn a_compacted_step_builds_a_dedicated_compaction_divider_block() {
    let info = icebow_client::CompactionRef {
        id: "c-1".into(),
        status: CompactionStatus::Completed,
        trigger: CompactionTrigger::Manual,
        before_tokens: Some(168_000),
        after_tokens: Some(31_000),
        summary: "Kept auth diff.".into(),
        error: None,
    };
    let steps = [
        step(By::Person, "First ask", 1_000),
        step(By::Answer, "First answer.", 2_000),
        Step { compacted: Some(info), ..step(By::Compacted, "Compacted \u{00b7} 168k \u{2192} 31k", 3_000) },
    ];
    let blocks = build(&steps, Now::default(), None);
    assert!(matches!(
        blocks.last(),
        Some(Block::Compacted(card))
            if card.label == "Compacted \u{00b7} 168k \u{2192} 31k"
                && card.summary == "Kept auth diff."
                && card.before_tokens == Some(168_000)
                && card.after_tokens == Some(31_000)
    ));
}

#[test]
fn coming_from_another_computer_is_a_divider_and_no_work() {
    let steps = [
        step(By::Answer, "First answer.", 2_000),
        step(By::Moment, "Moved here from RockyMac", 900_000),
        step(By::Agent, "Read tides.csv", 901_000),
        step(By::Moment, "Moved here from ROCKYPC", 990_000),
    ];
    let now = |computer: &str| Now { computer: computer.to_owned().into(), ..Now::default() };
    let came = build(&steps[..2], now("ROCKYPC"), None);
    assert!(matches!(&came[..], [Block::Answer(_), Block::Moved(to)] if to == "ROCKYPC"));
    let back = build(&steps, now("This Mac"), None);
    let [_, Block::Moved(there), Block::Work(_), Block::Moved(back)] = &back[..] else { panic!("{back:?}") };
    assert_eq!((there.as_ref(), back.as_ref()), ("ROCKYPC", "This Mac"), "each says where it went");
    let went_on = build(&steps[..3], now("ROCKYPC"), None);
    let Some(Block::Work(work)) = went_on.last() else { panic!("the work after it") };
    assert_eq!((work.steps(), work.from_ms), (1, 900_000), "the way here is no part of the work after it");
    assert_eq!(glimpse(&steps, false, None).steps, 1);
}

#[test]
fn a_compaction_under_way_is_said_once_by_its_divider() {
    const COMPACTING: &str = "Compacting context\u{2026}";
    let compaction = |status, label: &str| Step {
        compacted: Some(icebow_client::CompactionRef {
            id: "c-1".into(),
            status,
            trigger: CompactionTrigger::Auto,
            before_tokens: Some(168_000),
            after_tokens: None,
            summary: String::new(),
            error: None,
        }),
        ..step(By::Compacted, label, 3_000)
    };
    let going = compaction(CompactionStatus::InProgress, COMPACTING);
    let compacting = || Now { live: true, since_ms: 1_000, busy: Some(COMPACTING.into()), ..Now::default() };
    let timed = |block: &Block| match block {
        Block::Compacted(card) => card.going_since_ms,
        other => panic!("not a compaction: {other:?}"),
    };

    let before = [step(By::Person, "Fix the tides", 1_000), step(By::Agent, "Read tides.csv", 2_000)];
    let steps = |after: &[Step]| [before.as_slice(), after].concat();

    let blocks = build(&steps(std::slice::from_ref(&going)), compacting(), None);
    assert_eq!(timed(blocks.last().unwrap()), Some(3_000), "the divider is last, and times it");

    let blocks = build(&steps(&[going.clone(), step(By::Agent, "Run tests", 4_000)]), compacting(), None);
    let [.., divider, Block::Work(work)] = blocks.as_slice() else { panic!("work after the divider: {blocks:?}") };
    assert_eq!(timed(divider), Some(3_000));
    assert_eq!(work.doing().as_deref(), Some("Run tests"), "other work shows, without the compaction again");

    let blocks = build(&steps(&[going]), Now { stopped: true, ..Now::default() }, None);
    assert_eq!(timed(blocks.last().unwrap()), None, "one cut short with its turn is not timed on");

    let done = compaction(CompactionStatus::Completed, "Compacted");
    let blocks = build(&steps(&[done]), Now { live: true, since_ms: 1_000, ..Now::default() }, None);
    let [.., divider, Block::Work(work)] = blocks.as_slice() else { panic!("work goes on: {blocks:?}") };
    assert_eq!((timed(divider), work.stands), (None, Stands::Live));
}

#[test]
fn a_turn_said_to_go_on_after_one_stopped_short_pins_the_list_it_left_until_it_writes_its_own() {
    let todo = |text: &str, state| Todo { text: text.into(), state };
    let list = |states: [TodoState; 2]| Step {
        todos: vec![todo("Find the cause", states[0]), todo("Fix it", states[1])],
        ..step(By::Todos, "", 0)
    };
    let stopped = [
        step(By::Person, "Fix the tides", 0),
        list([TodoState::Done, TodoState::Going]),
        step(By::Answer, "Quota reached.", 0),
        step(By::Person, "continue", 0),
    ];
    assert_eq!(pinned_todos(&stopped, true), list([TodoState::Done, TodoState::Going]).todos);
    let mut rewritten = stopped.to_vec();
    rewritten.push(list([TodoState::Done, TodoState::Done]));
    assert_eq!(pinned_todos(&rewritten, true), list([TodoState::Done, TodoState::Done]).todos);
    let mut finished = stopped.to_vec();
    finished[1] = list([TodoState::Done, TodoState::Done]);
    assert!(pinned_todos(&finished, true).is_empty(), "a list all done is not carried on");
    let mut older = stopped.to_vec();
    older.extend([step(By::Answer, "Done.", 0), step(By::Person, "Now docs", 0)]);
    assert!(pinned_todos(&older, true).is_empty(), "only the turn just before is carried on");
    assert_eq!(pinned_todos(&stopped[..3], false), list([TodoState::Done, TodoState::Going]).todos);
    assert!(pinned_todos(&finished[..3], false).is_empty());

    // A checklist with only Done + Skipped (cancelled) items unpins once the turn finishes.
    let mut with_skipped = stopped.to_vec();
    with_skipped[1] = list([TodoState::Done, TodoState::Skipped]);
    assert!(pinned_todos(&with_skipped[..3], false).is_empty());
    assert!(pinned_todos(&with_skipped, true).is_empty());

    // An explicit `plan_removed` (empty `By::Todos`) during a live turn clears the dock
    // instead of resurrecting the previous turn's unfinished to-dos.
    let mut cleared = stopped.to_vec();
    cleared.push(Step { todos: Vec::new(), ..step(By::Todos, "", 0) });
    assert!(pinned_todos(&cleared, true).is_empty());

    // An explicit `plan_removed` also drops the inline `Entry::Todos` card from the timeline.
    let blocks = build(
        &[
            step(By::Person, "Plan and clear", 1_000),
            list([TodoState::Done, TodoState::Going]),
            Step { todos: Vec::new(), ..step(By::Todos, "", 2_000) },
            step(By::Answer, "All set.", 3_000),
        ],
        Now::default(),
        None,
    );
    let has_todos_card = blocks.iter().any(
        |block| matches!(block, Block::Work(work) if work.entries.iter().any(|entry| matches!(entry, Entry::Todos(_)))),
    );
    assert!(!has_todos_card, "plan_removed must not leave an empty 0-of-0 to-dos card: {blocks:?}");
}

#[test]
fn an_agents_words_read_as_one_plain_line() {
    assert_eq!(
        plain("## Done\n\nRan `cargo test`:\n\n```\nok\n```\n* all **green**"),
        "Done Ran cargo test: ok all green"
    );
    assert_eq!(plain("  \n "), "");
}

#[test]
fn a_reply_forks_from_before_the_next_message_or_from_the_end_and_a_message_goes_back_only_once_still() {
    let point = Some(icebow_proto::Point { cursor: "before:1".into(), fork: true, rewind: true });
    let second = Step { seq: 4, point, ..step(By::Person, "Second", 20) };
    let steps = [step(By::Answer, "One", 10), second, step(By::Answer, "Two", 30)];
    let looks = |now: Now| {
        let blocks = build(&steps, now, first());
        let forks: Vec<Option<Fork>> = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Answer(Answer { reply: Some(reply), .. }) => Some(reply.fork),
                _ => None,
            })
            .collect();
        let backs: Vec<Option<Back>> = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Said(said) => Some(said.back),
                _ => None,
            })
            .collect();
        (forks, backs)
    };
    let (forks, backs) = looks(Now { idle: true, forks: true, ..Now::default() });
    assert_eq!(forks, [Some(Fork::Before(4)), Some(Fork::Latest)]);
    assert_eq!(backs, [None, Some(Back { said: 4, fork: true, rewind: true })]);
    let (forks, backs) = looks(Now { live: true, forks: true, ..Now::default() });
    assert_eq!(forks, [Some(Fork::Before(4)), None], "not from the end while it works");
    assert_eq!(backs[1], Some(Back { said: 4, fork: true, rewind: false }), "nor back while it works");
    let (forks, _) = looks(Now { idle: true, ..Now::default() });
    assert_eq!(forks[1], None, "an agent that cannot fork offers no fork from the end");
}

#[test]
fn a_visual_keeps_the_proportion_its_view_box_gives() {
    let drawn = |svg: &str| Visual { title: "Flow".into(), svg: svg.to_owned().into() };
    assert_eq!(drawn(r#"<svg viewBox="0 0 640 320"></svg>"#).proportion(), Some(2.0));
    assert_eq!(drawn("<svg viewBox='0,0,300,300'></svg>").proportion(), Some(1.0));
    assert_eq!(drawn(r#"<svg width="10"></svg>"#).proportion(), None);
}

#[test]
fn a_visual_drawn_in_a_turn_sits_between_the_work_before_and_after_it() {
    let visual = Step { drawn: Some("<svg></svg>".into()), ..step(By::Visual, "How it flows", 20) };
    let steps = [step(By::Agent, "Read main.rs", 10), visual, step(By::Agent, "Run tests", 30)];
    let blocks = build(&steps, Now::default(), first());
    let shapes: Vec<&str> = blocks
        .iter()
        .map(|block| match block {
            Block::Said(_) => "said",
            Block::Work(_) => "work",
            Block::Answer(_) => "answer",
            Block::Visual(_) => "visual",
            Block::Canvas(_) => "canvas",
            Block::PluginCard(_) => "plugin card",
            Block::Role(_) => "role",
            Block::Spawned(_) => "spawned",
            Block::Compacted(_) => "compacted",
            Block::Moved(_) => "moved",
        })
        .collect();
    assert_eq!(shapes, ["said", "work", "visual", "work"]);
}

#[test]
fn an_svg_an_answer_writes_out_shows_as_a_picture_between_its_words() {
    let svg = "<svg viewBox=\"0 0 20 10\"><rect width=\"20\" height=\"10\"/></svg>";
    let text = format!("Here is the flow:\n\n```svg\n{svg}\n```\n\nIt starts on the phone.");
    let blocks = answered(&text);
    assert_eq!(
        blocks,
        [
            Block::Answer("Here is the flow:".into()),
            Block::Visual(Visual { title: SharedString::default(), svg: svg.into() }),
            Block::Answer("It starts on the phone.".into()),
        ]
    );
}

#[test]
fn what_is_not_a_whole_safe_svg_stays_as_written() {
    let code = "```rust\nfn main() {}\n```";
    assert_eq!(answered(code), [Block::Answer(code.into())]);
    let scripted = "```svg\n<svg><script>alert(1)</script></svg>\n```";
    assert_eq!(answered(scripted), [Block::Answer(scripted.into())]);
    let unfinished = "```svg\n<svg viewBox=\"0 0 1 1\">\n```";
    assert_eq!(answered(unfinished), [Block::Answer(unfinished.into())]);
    let inline = "Use ```svg``` fences.";
    assert_eq!(answered(inline), [Block::Answer(inline.into())]);
}

fn first() -> Option<Said> {
    Some(Said { text: "Fix the tides".into(), ..Said::default() })
}

#[test]
fn each_turn_is_what_was_said_its_work_folded_and_its_answer() {
    let steps = [
        step(By::Agent, "Read tides.csv", 2_000),
        step(By::AgentSaid, "The Tuesday time is wrong.", 3_000),
        step(By::Agent, "Edit tides.csv", 4_000),
        step(By::Answer, "Fixed Tuesday.", 65_000),
        step(By::Person, "Now Wednesday", 70_000),
        step(By::Agent, "Edit tides.csv", 71_000),
        step(By::Answer, "Added Wednesday.", 80_000),
    ];
    let blocks = build(&steps, Now { begun_ms: 1_000, ..Now::default() }, first());
    let kinds: Vec<&str> = blocks
        .iter()
        .map(|block| match block {
            Block::Said(_) => "said",
            Block::Work(_) => "work",
            Block::Answer(_) => "answer",
            Block::Visual(_) => "visual",
            Block::Canvas(_) => "canvas",
            Block::PluginCard(_) => "plugin card",
            Block::Role(_) => "role",
            Block::Spawned(_) => "spawned",
            Block::Compacted(_) => "compacted",
            Block::Moved(_) => "moved",
        })
        .collect();
    assert_eq!(kinds, ["said", "work", "answer", "said", "work", "answer"]);
    let Block::Work(work) = &blocks[1] else { panic!("work") };
    assert_eq!((work.steps(), work.stands, work.to_ms - work.from_ms), (2, Stands::Done, 64_000));
    assert_eq!(work.shown(false), [(1, Entry::Note("The Tuesday time is wrong.".into()))]);
    let Block::Work(second) = &blocks[4] else { panic!("work") };
    assert_eq!(second.to_ms - second.from_ms, 10_000);
}

#[test]
fn a_step_done_again_and_again_is_one_line_that_counts() {
    let read = |at| step(By::Agent, "Read design-guides.md", at);
    let steps = [read(1), read(2), read(3), step(By::Agent, "Edit along.rs", 4), read(5)];
    let blocks = build(&steps, Now::default(), None);
    let Block::Work(work) = &blocks[0] else { panic!("work") };
    assert_eq!(work.entries.len(), 3);
    assert_eq!(work.entries[0], Entry::Step { text: "Read design-guides.md".into(), times: 3, detail: None });
    assert_eq!(work.steps(), 5);
}

#[test]
fn repeated_own_tool_reads_fold_while_failed_own_calls_stay_separate() {
    let board_tool = |action: &str| {
        Some(Box::new(icebow_proto::StepTool {
            server: Some("icebow".into()),
            name: "board".into(),
            input: Some(format!("{{\n  \"action\": \"{action}\"\n}}")),
        }))
    };
    let board_read = |id: &str, out: &str, at: u64| Step {
        detail: Some(StepDetail {
            id: id.into(),
            kind: Some(StepKind::Comment),
            tool: board_tool("read"),
            output: Some(out.into()),
            ..StepDetail::default()
        }),
        ..step(By::Agent, "Read the team board", at)
    };
    let computers = |id: &str, out: &str, at: u64| Step {
        detail: Some(StepDetail {
            id: id.into(),
            tool: Some(Box::new(icebow_proto::StepTool {
                server: Some("icebow".into()),
                name: "list_computers".into(),
                input: None,
            })),
            output: Some(out.into()),
            ..StepDetail::default()
        }),
        ..step(By::Agent, "Checked your computers", at)
    };
    // Distinct arguments for the same label stay separate so each pull request can be inspected.
    let forge_pr = |id: &str, number: u32, at: u64| Step {
        detail: Some(StepDetail {
            id: id.into(),
            tool: Some(Box::new(icebow_proto::StepTool {
                server: Some("icebow".into()),
                name: "forge".into(),
                input: Some(format!("{{\n  \"action\": \"pull\",\n  \"number\": {number}\n}}")),
            })),
            output: Some(format!("PR #{number}")),
            ..StepDetail::default()
        }),
        ..step(By::Agent, "Read pull request", at)
    };
    let failed_detail = StepDetail {
        id: "ci1".into(),
        status: icebow_proto::StepStatus::Failed,
        kind: Some(StepKind::Read),
        tool: Some(Box::new(icebow_proto::StepTool {
            server: Some("icebow".into()),
            name: "read_ci_logs".into(),
            input: None,
        })),
        output: Some("No linked pull request.".into()),
        ..StepDetail::default()
    };
    let failed = |at| Step {
        detail: Some(failed_detail.clone()),
        ..step(By::Agent, "Could not read CI logs: No linked pull request.", at)
    };
    let steps = [
        board_read("b1", "v1", 1),
        board_read("b2", "v2", 2),
        board_read("b3", "v3", 3),
        computers("c1", "RAM 4 GB", 4),
        computers("c2", "RAM 6 GB", 5),
        forge_pr("f1", 763, 6),
        forge_pr("f2", 764, 7),
        failed(8),
        failed(9),
    ];
    let blocks = build(&steps, Now::default(), None);
    let Block::Work(work) = &blocks[0] else { panic!("work") };
    assert_eq!(work.entries.len(), 6);
    // Repeated identical tool calls fold with ×N, keeping the first id (stable drawer key) and latest output.
    assert_eq!(
        work.entries[0],
        Entry::Step {
            text: "Read the team board".into(),
            times: 3,
            detail: Some(std::sync::Arc::new(StepDetail {
                id: "b1".into(),
                kind: Some(StepKind::Comment),
                tool: board_tool("read"),
                output: Some("v3".into()),
                ..StepDetail::default()
            })),
        }
    );
    assert_eq!(
        work.entries[1],
        Entry::Step {
            text: "Checked your computers".into(),
            times: 2,
            detail: Some(std::sync::Arc::new(StepDetail {
                id: "c1".into(),
                tool: Some(Box::new(icebow_proto::StepTool {
                    server: Some("icebow".into()),
                    name: "list_computers".into(),
                    input: None,
                })),
                output: Some("RAM 6 GB".into()),
                ..StepDetail::default()
            })),
        }
    );
    assert_eq!(
        work.entries[2],
        Entry::Step {
            text: "Read pull request".into(),
            times: 1,
            detail: steps[5].detail.clone().map(std::sync::Arc::new)
        }
    );
    assert_eq!(
        work.entries[3],
        Entry::Step {
            text: "Read pull request".into(),
            times: 1,
            detail: steps[6].detail.clone().map(std::sync::Arc::new)
        }
    );
    assert_eq!(
        work.entries[4],
        Entry::Step {
            text: "Could not read CI logs: No linked pull request.".into(),
            times: 1,
            detail: Some(std::sync::Arc::new(failed_detail.clone())),
        }
    );
    assert_eq!(
        work.entries[5],
        Entry::Step {
            text: "Could not read CI logs: No linked pull request.".into(),
            times: 1,
            detail: Some(std::sync::Arc::new(failed_detail)),
        }
    );
    assert_eq!(work.steps(), 9);
}

#[test]
fn a_running_turn_ends_in_live_work_that_thinks_until_it_does_something() {
    let now = |since_ms| Now { live: true, since_ms, begun_ms: 1_000, ..Now::default() };
    let blocks = build(&[], now(1_000), first());
    let Block::Work(thinking) = &blocks[1] else { panic!("live work") };
    assert_eq!((thinking.stands, thinking.doing(), thinking.from_ms), (Stands::Live, None, 1_000));
    let steps = [step(By::Agent, "Read tides.csv", 2_000), step(By::Agent, "Read tides.csv", 3_000)];
    let saying = Now { saying: Some("Looking at Tuesday".into()), ..now(1_000) };
    let blocks = build(&steps, saying, first());
    let Block::Work(live) = &blocks[1] else { panic!("live work") };
    assert_eq!(live.doing(), None, "the agent is writing");
    assert_eq!(live.shown(false), [(1, Entry::Note("Looking at Tuesday".into()))]);
    let blocks = build(&steps, now(1_000), first());
    let Block::Work(live) = &blocks[1] else { panic!("live work") };
    assert_eq!(live.doing().as_deref(), Some("Read tides.csv \u{00d7}2"));
    let drawing = Now { busy: Some("Drawing\u{2026}".into()), ..now(1_000) };
    let blocks = build(&steps, drawing, first());
    let Block::Work(live) = &blocks[1] else { panic!("live work") };
    assert_eq!(live.doing().as_deref(), Some("Drawing\u{2026}"));
    assert_eq!(live.shown(true), [(0, Entry::Step { text: "Read tides.csv".into(), times: 2, detail: None })]);
}

#[test]
fn work_after_a_message_mid_turn_is_timed_from_that_message_and_work_cut_short_is_stopped() {
    let mut heads_up = step(By::Person, "Heads-up from w3", 30_000);
    heads_up.from = Some("\u{201c}Paste files\u{201d} on The Mac".into());
    let steps = [step(By::Agent, "Build", 5_000), heads_up, step(By::Agent, "Read message", 31_000)];
    let live = build(&steps, Now { live: true, since_ms: 1_000, begun_ms: 1_000, ..Now::default() }, None);
    let Block::Said(said) = &live[1] else { panic!("said") };
    assert!(said.from.is_some());
    let Block::Work(after) = &live[2] else { panic!("work") };
    assert_eq!(after.from_ms, 30_000);
    let stopped = build(&steps, Now { stopped: true, begun_ms: 1_000, ..Now::default() }, None);
    let Block::Work(cut) = &stopped[2] else { panic!("work") };
    assert_eq!((cut.stands, cut.to_ms - cut.from_ms), (Stands::Stopped, 1_000));
}

#[test]
fn live_work_from_ms_never_exceeds_running_step_started_ms() {
    let mut long_wait = step(By::Agent, "Waiting for background build", 1_000);
    long_wait.detail = Some(StepDetail {
        id: "wait-1".into(),
        kind: Some(StepKind::Tool),
        status: icebow_proto::StepStatus::Running,
        started_ms: Some(1_000),
        ..StepDetail::default()
    });
    // Mid-turn steer/board wake advances `now.since_ms` past an already-running step's `started_ms`.
    let blocks = build(
        &[long_wait],
        Now { live: true, begun_ms: 1_000, since_ms: 361_000, busy_since_ms: Some(361_000), ..Now::default() },
        Some(Said { text: "Ship release".into(), at: 1_000, ..Said::default() }),
    );
    let Some(Block::Work(live)) = blocks.last() else { panic!("expected live work block") };
    let now_ms = 545_000_u64; // 9m 4s after 1_000, only 3m 4s after 361_000
    assert_eq!(live.from_ms, 1_000, "Work.from_ms must not jump past an earlier running step's started_ms");
    let step_ms = live.doing_took_ms(now_ms).expect("live running step has elapsed duration");
    assert!(
        now_ms.saturating_sub(live.from_ms) >= step_ms,
        "turn elapsed ({}) must be >= live step elapsed ({step_ms})",
        now_ms.saturating_sub(live.from_ms)
    );
}

fn entry(text: &str) -> Entry {
    Entry::Step { text: text.to_owned().into(), times: 1, detail: None }
}

fn note(text: &str) -> Entry {
    Entry::Note(text.to_owned().into())
}

#[test]
fn work_left_alone_shows_its_steps_while_it_goes_on_and_folds_once_over_but_a_choice_stays() {
    let mut folds = Folds::default();
    assert!(folds.open(1, true), "working, its steps show");
    assert!(!folds.open(1, false), "once over, it folds");
    folds.turn(1, true);
    assert!(!folds.open(1, true) && !folds.open(1, false), "folded while it worked, it stays folded");
    folds.turn(3, false);
    assert!(folds.open(3, false), "opened once over, it stays open");
    folds.turn(3, false);
    assert!(!folds.open(3, false) && folds.open(5, true));
}

#[test]
fn the_step_under_way_is_not_also_in_the_open_list() {
    let work = |entries: Vec<Entry>| Work {
        entries,
        from_ms: 0,
        to_ms: 0,
        stands: Stands::Live,
        busy: None,
        busy_since_ms: None,
        keep_open: true,
        subagents_live: true,
    };
    let running = work(vec![entry("Read"), note("Now the tests."), entry("Run the tests")]);
    assert_eq!(running.shown(true), [(0, entry("Read")), (1, note("Now the tests."))]);
    let thinking = work(vec![entry("Read"), note("Now the tests.")]);
    assert_eq!(thinking.shown(true), [(0, entry("Read")), (1, note("Now the tests."))]);
    let done = Work { stands: Stands::Done, ..running };
    assert_eq!(done.doing(), None);
    assert_eq!(done.shown(true).len(), 3, "a finished turn opens on every step it took");
}

#[test]
fn the_step_under_way_tells_its_own_time_not_the_turns() {
    let command = Entry::Step {
        text: "Check speech on Windows".into(),
        times: 1,
        detail: Some(std::sync::Arc::new(StepDetail {
            kind: Some(icebow_proto::StepKind::Command),
            status: icebow_proto::StepStatus::Running,
            started_ms: Some(200_000),
            ..StepDetail::default()
        })),
    };
    let work = |busy: Option<&str>, busy_since_ms| Work {
        entries: vec![command.clone(), note("Now the Mac.")],
        from_ms: 1_000,
        to_ms: 0,
        stands: Stands::Live,
        busy: busy.map(|busy| busy.to_owned().into()),
        busy_since_ms,
        keep_open: true,
        subagents_live: true,
    };
    let waiting = work(Some("Check speech on Windows"), Some(500_000));
    assert_eq!(waiting.doing_took_ms(620_000), Some(420_000), "the command's own time, not the wait's");
    let told = work(Some("Compacting"), Some(500_000));
    assert_eq!(told.doing_took_ms(620_000), Some(120_000));
    let older_host = work(Some("Compacting"), None);
    assert_eq!(older_host.doing_took_ms(620_000), None, "the turn's time would pass for the step's");
    assert_eq!(Work { stands: Stands::Done, ..waiting }.doing_took_ms(620_000), None);
}

#[test]
fn steps_folded_into_one_add_up_their_times() {
    let look = |at: u64, took: u64| {
        let mut item = step(By::Agent, "Search the docs", at);
        item.detail = Some(StepDetail {
            tool: Some(Box::new(icebow_proto::StepTool { name: "search".into(), ..icebow_proto::StepTool::default() })),
            started_ms: Some(at),
            finished_ms: Some(at + took),
            ..StepDetail::default()
        });
        item
    };
    let blocks = build(&[look(1_000, 2_000), look(60_000, 3_000), look(90_000, 500)], live(), first());
    let Some(Block::Work(work)) = blocks.iter().find(|block| matches!(block, Block::Work(_))) else {
        panic!("live work")
    };
    let [Entry::Step { times: 3, detail: Some(detail), .. }] = work.entries.as_slice() else {
        panic!("one line for the three: {:?}", work.entries)
    };
    assert_eq!(detail.took_ms(0), Some(5_500));
}

#[test]
fn what_the_agent_said_stays_in_sight_where_it_was_said_and_only_steps_fold() {
    let entries = vec![note("Resolved."), entry("Read"), note("Passes."), entry("Run")];
    for stands in [Stands::Live, Stands::Done, Stands::Stopped] {
        let work = Work {
            entries: entries.clone(),
            from_ms: 0,
            to_ms: 0,
            stands,
            busy: None,
            busy_since_ms: None,
            keep_open: stands == Stands::Live,
            subagents_live: stands == Stands::Live,
        };
        assert_eq!(work.shown(false), [(0, note("Resolved.")), (2, note("Passes."))], "{stands:?}");
    }
}

#[test]
fn a_moment_like_an_attachment_is_a_step_taken_not_one_under_way() {
    let attached = step(By::Moment, "Attached tide.png", 2_000);
    let blocks = build(&[step(By::Agent, "Read tides.csv", 1_000), attached], live(), first());
    let Block::Work(work) = &blocks[1] else { panic!("live work") };
    assert_eq!(work.doing(), None, "the agent is thinking");
    assert_eq!(work.steps(), 2);
    assert_eq!(work.shown(true).last(), Some(&(1, Entry::Moment { text: "Attached tide.png".into(), detail: None })));
}

#[test]
fn live_work_falls_back_to_in_progress_todos_when_busy_and_last_step_are_absent() {
    let item = |text: &str, state| icebow_proto::Todo { text: text.to_owned(), state };
    let many = vec![
        item("Split src/desk/mod.rs", TodoState::Going),
        item("Split src/screens/github/mod.rs", TodoState::Going),
        item("Split src/screens/settings/mod.rs", TodoState::Waiting),
    ];
    let work = Work {
        entries: vec![Entry::Todos(many), note("Working in parallel.")],
        from_ms: 1_000,
        to_ms: 0,
        stands: Stands::Live,
        busy: None,
        busy_since_ms: None,
        keep_open: true,
        subagents_live: true,
    };
    assert_eq!(work.doing().as_deref(), Some("2 in progress \u{00b7} Split src/desk/mod.rs"));
    assert_eq!(work.shown(true).len(), 1, "active todos fallback does not hide the trailing note");
    let one =
        Work { entries: vec![Entry::Todos(vec![item("Split src/desk/mod.rs", TodoState::Going)])], ..work.clone() };
    assert_eq!(one.doing().as_deref(), Some("Split src/desk/mod.rs"));
    let done = Work { stands: Stands::Done, ..work };
    assert_eq!(done.doing(), None);
}

#[test]
fn a_picture_belongs_to_the_step_it_names() {
    let looked = |id: &str, path: &str| {
        let file = icebow_proto::StepFile { path: path.into(), lines: None };
        let detail = StepDetail { id: id.into(), file: Some(file), ..StepDetail::default() };
        Step { detail: Some(detail), ..step(By::Agent, "View a picture", 1_000) }
    };
    let kept = |name: &str, at: &str, of: Option<&str>| {
        let file = HandedFile { name: name.into(), bytes: 1, at: at.into(), place: String::new() };
        let detail = of.map(|id| StepDetail { id: id.into(), ..StepDetail::default() });
        Step { files: vec![file], detail, ..step(By::Picture, name, 2_000) }
    };
    let steps = [
        looked("a", "/tmp/gptview.png"),
        kept("gptview.png", "shown", Some("a")),
        looked("b", "/tmp/chart.png"),
        kept("chart.png", "shown", None),
        kept("Pasted image.png", "0123456789abcdef", Some("b")),
    ];
    let attached = Attached { from: "http://h/".into(), files: Vec::new() };
    let blocks = build(&steps, Now { attached: Some(attached), ..Now::default() }, first());
    let Block::Work(work) = &blocks[1] else { panic!("work") };
    let paired: Vec<(Option<&str>, bool)> = work
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Picture(picture) => Some((picture.of.as_deref(), picture.own)),
            _ => None,
        })
        .collect();
    assert_eq!(paired, [(Some("a"), false), (None, false), (Some("b"), true)]);
}

#[test]
fn a_picture_the_agent_looked_at_stays_in_sight_once_its_address_is_known() {
    let shot = HandedFile { name: "gallery.png".into(), bytes: 1, at: "shown".into(), place: String::new() };
    let looked = Step { files: vec![shot], ..step(By::Picture, "gallery.png", 2_000) };
    let steps = [step(By::Agent, "Read gallery.png", 1_000), looked];
    let unknown = build(&steps, Now::default(), first());
    let Block::Work(work) = &unknown[1] else { panic!("work") };
    assert_eq!(work.entries.len(), 1, "no address yet, so nothing to show");
    let attached = Attached { from: "http://h/".into(), files: Vec::new() };
    let known = build(&steps, Now { attached: Some(attached), ..Now::default() }, first());
    let Block::Work(work) = &known[1] else { panic!("work") };
    let picture =
        Picture { name: "gallery.png".into(), address: "http://h/shown%2Fgallery.png".into(), of: None, own: false };
    assert_eq!(work.shown(false), [(1, Entry::Picture(picture))]);
    assert_eq!(work.steps(), 1);
}

#[test]
fn a_quoted_picture_is_loaded_from_where_the_host_keeps_it() {
    let from = "http://h/";
    let address = "http://h/shown%2Fthe%20chip.png";
    assert_eq!(kept_at(from, address).as_deref(), Some("icebow:shown/the%20chip.png"));
    assert_eq!(kept_at(from, "https://example.com/chip.png"), None);
    let quote = Quote { reply: "Why red?".into(), ..Quote::picture("The chip", "icebow:shown/the%20chip.png") };
    let said = Step { about: vec![quote, Quote::from("at 02:14")], ..step(By::Person, "", 1_000) };
    let attached = Attached { from: from.into(), files: Vec::new() };
    let blocks = build(&[said], Now { attached: Some(attached), ..Now::default() }, None);
    let Block::Said(said) = &blocks[0] else { panic!("said") };
    assert_eq!(said.about[0].quoted_picture(), Some(("The chip", address)));
    assert_eq!(said.about[0].reply, "Why red?");
    assert_eq!(said.about[1], Quote::from("at 02:14"));
}

#[test]
fn a_picture_the_agents_words_show_is_loaded_from_the_session_wherever_it_is_read() {
    let words = "Here it is:\n\n![The chip](icebow:shown/the%20chip.png)";
    let steps = [step(By::AgentSaid, words, 1_000), step(By::Answer, words, 2_000)];
    assert!(shows_pictures(&steps), "the session opens where its pictures are kept");
    assert!(!shows_pictures(&[step(By::Answer, "![a file](/Users/ada/chip.png)", 1_000)]));
    let attached = Attached { from: "http://h/".into(), files: Vec::new() };
    let blocks = build(&steps, Now { attached: Some(attached), ..Now::default() }, first());
    let shown = "Here it is:\n\n![The chip](http://h/shown%2Fthe%20chip.png)";
    let Block::Work(work) = &blocks[1] else { panic!("work") };
    assert_eq!(work.shown(false), [(0, Entry::Note(shown.into()))]);
    let Block::Answer(answer) = &blocks[2] else { panic!("answer") };
    assert_eq!(answer.text, shown);
    assert_eq!(answer.reply.as_ref().map(|reply| reply.whole.as_str()), Some(words), "copied as written");
}

#[test]
fn the_to_dos_are_one_card_in_their_turn_that_changes_in_place_and_waits_for_the_turn_to_end() {
    let item = |text: &str, state| Todo { text: text.into(), state };
    let listed = |states: [TodoState; 2]| Step {
        todos: vec![item("Rename the field", states[0]), item("Run the tests", states[1])],
        ..step(By::Todos, "", 1_000)
    };
    let steps = [
        listed([TodoState::Going, TodoState::Waiting]),
        step(By::Agent, "Rename the field", 2_000),
        listed([TodoState::Done, TodoState::Going]),
        step(By::Agent, "Run the tests", 3_000),
    ];
    let blocks = build(&steps, live(), first());
    let Block::Work(going) = &blocks[1] else { panic!("live work") };
    assert_eq!(going.shown(true).iter().filter(|(_, entry)| matches!(entry, Entry::Todos(_))).count(), 0);
    let blocks = build(&steps, Now::default(), first());
    let Block::Work(done) = &blocks[1] else { panic!("work") };
    let todos = vec![item("Rename the field", TodoState::Done), item("Run the tests", TodoState::Going)];
    assert_eq!(done.shown(false), [(0, Entry::Todos(todos))]);
    assert_eq!(done.steps(), 2);
}

#[test]
fn a_plan_answered_stays_in_sight_in_its_turn_and_is_no_step() {
    let plan = "# Fix the Tuesday times\n\n1. Read the tables";
    let steps = [
        step(By::Agent, "Read tides.csv", 1_000),
        step(By::Proposal, plan, 2_000),
        step(By::Moment, "You chose \u{201c}Yes, and use auto mode\u{201d}", 2_000),
    ];
    let blocks = build(&steps, Now::default(), first());
    let Block::Work(work) = &blocks[1] else { panic!("work") };
    assert_eq!(work.steps(), 2);
    assert_eq!(work.shown(false), [(1, Entry::Proposal(plan.into()))]);
}

fn live() -> Now {
    Now { live: true, since_ms: 1_000, begun_ms: 1_000, ..Now::default() }
}

#[test]
fn each_message_shows_what_was_sent_with_it_and_the_first_the_rest() {
    let file = |name: &str, at: &str| HandedFile { name: name.into(), bytes: 1, at: at.into(), place: String::new() };
    let folder = HandedFile { name: "tides".into(), bytes: 0, at: String::new(), place: "/code/tides".into() };
    let (tide, notes, moon) = (file("tide.png", "a1"), file("notes.txt", "a1"), file("moon.jpg", "b2"));
    let flash = file("flash.mov", "b2");
    let later = Step { files: vec![moon.clone(), flash.clone()], ..step(By::Person, "And this", 20) };
    let files = vec![tide, notes.clone(), folder.clone(), moon, flash.clone()];
    let attached = Attached { from: "http://h/".into(), files };
    let blocks = build(std::slice::from_ref(&later), Now { attached: Some(attached), ..Now::default() }, first());
    let said: Vec<&Said> = blocks
        .iter()
        .filter_map(|block| match block {
            Block::Said(said) => Some(said),
            _ => None,
        })
        .collect();
    let shown = |said: &Said| {
        said.pictures.iter().filter_map(|picture| picture.ready_address().map(ToString::to_string)).collect::<Vec<_>>()
    };
    assert_eq!(shown(said[0]), ["http://h/a1%2Ftide.png"]);
    assert_eq!(
        said[0].files,
        [SentFile::Ready(notes), SentFile::Ready(folder)],
        "a file and a folder go with the first message"
    );
    assert_eq!(shown(said[1]), ["http://h/b2%2Fmoon.jpg"]);
    assert_eq!(said[1].files, [SentFile::Ready(flash.clone())], "a video goes with its own message, by name");
    let unknown = build(&[later], Now::default(), first());
    let Block::Said(said) = &unknown[1] else { panic!("what was said") };
    assert_eq!(
        said.pictures,
        [SentPicture { name: "moon.jpg".into(), load: PictureLoad::Pending }],
        "follow-up pictures reserve a pending placeholder before Update::Attached resolves their URL"
    );
    assert_eq!(said.files, [SentFile::Ready(flash)]);
}

#[test]
fn pending_first_attachments_reserve_local_previews_and_uploading_files_before_host_attached() {
    let pending = PendingFirstAttachments {
        uploading: true,
        items: vec![
            LocalAttachment {
                name: "Pasted image.png".into(),
                local_path: "/tmp/pasted.png".into(),
                bytes: Some(42_000),
                is_dir: false,
                is_picture: true,
            },
            LocalAttachment {
                name: "spec.pdf".into(),
                local_path: "/tmp/spec.pdf".into(),
                bytes: Some(128_000),
                is_dir: false,
                is_picture: false,
            },
            LocalAttachment {
                name: "assets".into(),
                local_path: "/tmp/assets".into(),
                bytes: None,
                is_dir: true,
                is_picture: false,
            },
        ],
    };
    let blocks = build(&[], Now { pending_first: Some(pending.clone()), ..Now::default() }, first());
    let Block::Said(said) = &blocks[0] else { panic!("first said") };
    assert_eq!(
        said.pictures,
        [SentPicture {
            name: "Pasted image.png".into(),
            load: PictureLoad::Uploading { local: "/tmp/pasted.png".into(), uploading: true },
        }]
    );
    assert_eq!(
        said.files,
        [
            SentFile::Uploading { name: "spec.pdf".into(), bytes: Some(128_000), is_dir: false, uploading: true },
            SentFile::Uploading { name: "assets".into(), bytes: None, is_dir: true, uploading: true },
        ]
    );

    // Once Update::Attached arrives, confirmed host attachments supersede pending_first.
    let confirmed = Attached {
        from: "http://h/".into(),
        files: vec![HandedFile {
            name: "Pasted image.png".into(),
            bytes: 42_000,
            at: "a1".into(),
            place: String::new(),
        }],
    };
    let resolved =
        build(&[], Now { attached: Some(confirmed), pending_first: Some(pending), ..Now::default() }, first());
    let Block::Said(said) = &resolved[0] else { panic!("first said") };
    assert_eq!(
        said.pictures,
        [SentPicture {
            name: "Pasted image.png".into(),
            load: PictureLoad::Ready("http://h/a1%2FPasted%20image.png".into())
        }]
    );
    assert!(said.files.is_empty());
}

#[test]
fn cold_open_infers_turn_one_placeholders_from_attached_count_and_moment_without_shifting() {
    // Turn 1 with mixed attachments named in By::Moment before Update::Attached arrives.
    let steps = [step(By::Moment, "Attached Pasted image.png, notes.pdf and hero.webp", 1_000)];
    let blocks = build(&steps, Now { attached_count: 3, ..Now::default() }, first());
    let Block::Said(said) = &blocks[0] else { panic!("first said") };
    assert_eq!(
        said.pictures,
        [
            SentPicture { name: "Pasted image.png".into(), load: PictureLoad::Pending },
            SentPicture { name: "hero.webp".into(), load: PictureLoad::Pending },
        ]
    );
    assert_eq!(said.files, [SentFile::Pending { name: Some("notes.pdf".into()) }]);

    // Single attachment whose filename contains commas and "and" stays intact.
    let tricky = [step(By::Moment, "Attached draft, v1 and final.png", 1_000)];
    let blocks = build(&tricky, Now { attached_count: 1, ..Now::default() }, first());
    let Block::Said(said) = &blocks[0] else { panic!("first said") };
    assert_eq!(said.pictures, [SentPicture { name: "draft, v1 and final.png".into(), load: PictureLoad::Pending }]);

    // When all session attachments belong to a later By::Person turn, Turn 1 gets no placeholder.
    let later = Step {
        files: vec![HandedFile { name: "later.png".into(), bytes: 1, at: "b2".into(), place: String::new() }],
        ..step(By::Person, "Follow-up", 2_000)
    };
    let blocks = build(&[later], Now { attached_count: 1, ..Now::default() }, first());
    let Block::Said(turn1) = &blocks[0] else { panic!("turn 1") };
    let Block::Said(turn2) = &blocks[1] else { panic!("turn 2") };
    assert!(turn1.pictures.is_empty() && turn1.files.is_empty());
    assert_eq!(turn2.pictures, [SentPicture { name: "later.png".into(), load: PictureLoad::Pending }]);

    // Before steps arrive, fallback reserves up to 4 generic pending slots.
    let blocks = build(&[], Now { attached_count: 6, ..Now::default() }, first());
    let Block::Said(said) = &blocks[0] else { panic!("first said") };
    assert_eq!(said.pictures.len(), 4);
    assert!(said.pictures.iter().all(|p| p.load == PictureLoad::Pending));
}

#[test]
fn the_sessions_a_message_points_at_go_with_it_the_first_message_too_and_not_into_the_work() {
    let mention = |title: &str, on: Option<&str>| Mention { title: title.into(), on: on.map(Into::into) };
    let (whitby, windows) = (mention("Chart Whitby", None), mention("Build for Windows", Some("The studio PC")));
    let mentions = |sessions: Vec<Mention>| Step { mentions: sessions, ..step(By::Mentions, "", 0) };
    let steps = [
        step(By::Moment, "Attached tide.png", 1_000),
        mentions(vec![whitby.clone()]),
        step(By::Answer, "Charted", 2_000),
        step(By::Person, "And the build", 3_000),
        mentions(vec![windows.clone()]),
        step(By::Agent, "Read notes.md", 4_000),
    ];
    let blocks = build(&steps, Now::default(), first());
    let pointed: Vec<Vec<Mention>> = blocks
        .iter()
        .filter_map(|block| match block {
            Block::Said(said) => Some(said.mentions.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(pointed, [vec![whitby], vec![windows]]);
    let worked: u32 = blocks
        .iter()
        .filter_map(|block| match block {
            Block::Work(work) => Some(work.steps()),
            _ => None,
        })
        .sum();
    assert_eq!(worked, 2, "the attachment and the read, not the pointing");
}

#[test]
fn a_time_lasted_reads_in_seconds_then_minutes_then_hours() {
    assert_eq!(lasted(12_400), "12s");
    assert_eq!(lasted(192_000), "3m 12s");
    assert_eq!(lasted(3_900_000), "1h 5m");
}

#[test]
fn detailed_steps_do_not_coalesce_and_track_expanded_state_by_key() {
    let make = |id: &str, range: (u32, u32)| Step {
        detail: Some(StepDetail {
            id: id.into(),
            file: Some(icebow_proto::StepFile { path: "tests.rs".into(), lines: Some(range) }),
            ..StepDetail::default()
        }),
        ..step(By::Agent, "Read tests.rs", 1_000)
    };
    let steps = [make("c1", (1, 50)), make("c2", (560, 630))];
    let blocks = build(&steps, Now { live: true, since_ms: 1_000, begun_ms: 1_000, ..Now::default() }, None);
    let Block::Work(work) = &blocks[0] else { panic!("work") };
    assert_eq!(work.entries.len(), 2, "steps with distinct details stay separate");
    let (idx, detail) = work.doing_detail().unwrap();
    assert_eq!(idx, 1);
    assert_eq!(detail.id, "c2");

    let mut folds = Folds::default();
    let key = StepKey::Id("c1".into());
    assert!(!folds.step_open(&key));
    folds.turn_step(key.clone());
    assert!(folds.step_open(&key));
    folds.turn_step(key.clone());
    assert!(!folds.step_open(&key));
}

#[test]
fn mid_turn_message_keeps_previous_steps_open_and_subagents_live_until_turn_answers() {
    let subagent = |id: &str, role: &str, status: icebow_proto::StepStatus| Step {
        detail: Some(StepDetail {
            id: id.into(),
            status,
            subagent: Some(Box::new(icebow_proto::StepSubagent {
                role: role.into(),
                kind: Some("research".into()),
                ..icebow_proto::StepSubagent::default()
            })),
            ..StepDetail::default()
        }),
        ..step(By::Agent, &format!("Subagent \u{00b7} {role}"), 1_500)
    };
    let steps = [
        subagent("sub_1", "Icebowd Deadlock Auditor", icebow_proto::StepStatus::Running),
        subagent("sub_2", "Startup Recovery Auditor", icebow_proto::StepStatus::Running),
        step(By::Agent, "Read store/mod.rs", 2_000),
        step(By::AgentSaid, "I'll report the root cause once the audit completes.", 2_500),
        step(By::Person, "w1413 found a deadlock, that maybe helpful", 3_000),
    ];

    // While the steered turn is still running, the earlier Work block stays open and its
    // subagents stay live rather than collapsing or flipping to Done.
    let blocks = build(&steps, Now { live: true, since_ms: 1_000, begun_ms: 1_000, ..Now::default() }, first());
    let Block::Work(before_steer) = &blocks[1] else { panic!("work before steer") };
    assert_eq!(before_steer.stands, Stands::Done);
    assert!(before_steer.default_open(), "previous steps must not collapse on mid-turn message");
    assert!(before_steer.subagents_live, "subagents must stay live across mid-turn message");
    assert!(Folds::default().open(1, before_steer.default_open()));

    // Waiting on a permission/question card also keeps active-turn steps open and subagents live.
    let waiting = build(&steps, Now { waiting: true, begun_ms: 1_000, ..Now::default() }, first());
    let Block::Work(before_waiting) = &waiting[1] else { panic!("work while waiting") };
    assert!(before_waiting.default_open());
    assert!(before_waiting.subagents_live);

    // Once the turn finishes with an Answer and no live background tasks, earlier subagents
    // settle and do not resurrect when an unrelated later turn starts.
    let mut finished = steps.to_vec();
    finished.push(step(By::Answer, "Root cause fixed.", 4_000));
    finished.push(step(By::Person, "Now check another thing", 5_000));
    let later_turn = build(&finished, Now { live: true, since_ms: 5_000, begun_ms: 1_000, ..Now::default() }, first());
    let Block::Work(old_work) = &later_turn[1] else { panic!("old work") };
    assert!(!old_work.default_open(), "completed turn folds after its answer");
    assert!(!old_work.subagents_live, "completed turn subagents do not resurrect on later turns");

    // If background tasks are still running after a foreground Answer, running subagents stay
    // live and their Work stretch stays open until they finish.
    let bg_running =
        build(&finished[..6], Now { idle: true, has_live_tasks: true, begun_ms: 1_000, ..Now::default() }, first());
    let Block::Work(bg_work) = &bg_running[1] else { panic!("background work") };
    assert!(bg_work.subagents_live);
    assert!(bg_work.default_open());

    // Stopping the session settles running subagents and folds the stretch.
    let stopped = build(&steps, Now { stopped: true, begun_ms: 1_000, ..Now::default() }, first());
    let Block::Work(cut_work) = &stopped[1] else { panic!("stopped work") };
    assert!(!cut_work.subagents_live);
    assert!(!cut_work.default_open());
}

#[test]
fn busy_matching_running_step_says_waiting_on_and_exposes_detail() {
    let running_cmd = Step {
        detail: Some(StepDetail {
            id: "call_339".into(),
            kind: Some(StepKind::Command),
            status: icebow_proto::StepStatus::Running,
            command: Some("cargo test --lib ui::settings::tests".into()),
            ..StepDetail::default()
        }),
        ..step(By::Agent, "Run settings UI headless tests", 2_000)
    };
    let done_cmd = Step {
        detail: Some(StepDetail {
            id: "call_338".into(),
            kind: Some(StepKind::Command),
            status: icebow_proto::StepStatus::Done,
            command: Some("cargo check --target aarch64-apple-ios --lib".into()),
            ..StepDetail::default()
        }),
        ..step(By::Agent, "Check iOS library build", 1_500)
    };
    let steps = [
        done_cmd,
        running_cmd,
        step(By::AgentSaid, "Thanks for the heads-up, waiting for the targeted test run now.", 2_500),
    ];

    // Exact match on a running step shown above mid-turn prose: prefix "Waiting on" and expose detail.
    let waiting = build(
        &steps,
        Now {
            live: true,
            since_ms: 1_000,
            begun_ms: 1_000,
            busy: Some("Run settings UI headless tests".into()),
            ..Now::default()
        },
        first(),
    );
    let Block::Work(work) = &waiting[1] else { panic!("live work") };
    assert_eq!(work.doing().as_deref(), Some("Waiting on Run settings UI headless tests"));
    let (idx, detail) = work.doing_detail().expect("running step detail attached to waiting row");
    assert_eq!(idx, 1);
    assert_eq!(detail.id, "call_339");
    assert_eq!(work.shown(true).len(), 3, "already-shown step and mid-turn note remain in shown()");

    // "Waiting for <cmd> to finish" and truncated forms match without double-prefixing.
    let waiting_for = build(
        &steps,
        Now {
            live: true,
            since_ms: 1_000,
            begun_ms: 1_000,
            busy: Some("Waiting for cargo test --lib ui::settings::tests to finish".into()),
            ..Now::default()
        },
        first(),
    );
    let Block::Work(work) = &waiting_for[1] else { panic!("live work") };
    assert_eq!(work.doing().as_deref(), Some("Waiting for cargo test --lib ui::settings::tests to finish"));
    assert_eq!(work.doing_detail().map(|(_, d)| d.id.clone()), Some("call_339".into()));

    let truncated = build(
        &steps,
        Now {
            live: true,
            since_ms: 1_000,
            begun_ms: 1_000,
            busy: Some("Waiting for cargo test --lib ui::set\u{2026}".into()),
            ..Now::default()
        },
        first(),
    );
    let Block::Work(work) = &truncated[1] else { panic!("live work") };
    assert_eq!(work.doing().as_deref(), Some("Waiting for cargo test --lib ui::set\u{2026}"));
    assert_eq!(work.doing_detail().map(|(_, d)| d.id.clone()), Some("call_339".into()));

    // Completed steps, generic busy labels, parallel summaries, and resource locks do not match.
    for non_matching in [
        "Check iOS library build",
        "Writing\u{2026}",
        "Working\u{2026}",
        "Thinking\u{2026}",
        "2 running \u{00b7} Run settings UI headless tests",
        "Waiting for the screen, held by \u{201c}Build\u{201d}",
    ] {
        let blocks = build(
            &steps,
            Now { live: true, since_ms: 1_000, begun_ms: 1_000, busy: Some(non_matching.into()), ..Now::default() },
            first(),
        );
        let Block::Work(work) = &blocks[1] else { panic!("live work") };
        assert_eq!(work.doing().as_deref(), Some(non_matching), "must not prefix {non_matching:?}");
        assert_eq!(work.doing_detail(), None, "must not attach detail for {non_matching:?}");
    }
}

#[test]
fn duplicate_attachment_across_first_and_second_turn_keeps_one_copy_on_first_turn() {
    let dup = HandedFile { name: "screen.png".into(), bytes: 512, at: "att".into(), place: String::new() };
    let extra = HandedFile { name: "notes.txt".into(), bytes: 64, at: "att".into(), place: String::new() };
    let attached =
        Attached { from: "http://127.0.0.1:9999/".into(), files: vec![dup.clone(), extra.clone(), dup.clone()] };
    let mut turn2 = step(By::Person, "Same screenshot again", 2_000);
    turn2.files = vec![dup.clone()];
    let steps = [step(By::Answer, "Checked.", 1_000), turn2];

    let first_files: Vec<HandedFile> = attached.first(&steps).cloned().collect();
    assert_eq!(first_files, vec![extra, dup]);
}

#[test]
fn updated_plugin_card_with_same_plugin_and_card_id_updates_in_place() {
    let first_card = Step {
        plugin_card: Some(icebow_client::PluginCardRef {
            plugin: "linear".into(),
            card_id: "linear-ICE-2".into(),
            subtitle: "Todo · High".into(),
            body: "Original body".into(),
            blocks: Vec::new(),
            tone: icebow_proto::PluginCardTone::Warning,
            actions: vec![icebow_proto::PluginCardAction {
                id: "state:In Progress".into(),
                label: "Start work".into(),
                primary: true,
                open_canvas: String::new(),
            }],
        }),
        ..step(By::PluginCard, "ICE-2 · Deduplicate reconnect events", 1_000)
    };
    let updated_card = Step {
        plugin_card: Some(icebow_client::PluginCardRef {
            plugin: "linear".into(),
            card_id: "linear-ICE-2".into(),
            subtitle: "Done · High".into(),
            body: "Original body".into(),
            blocks: Vec::new(),
            tone: icebow_proto::PluginCardTone::Success,
            actions: vec![icebow_proto::PluginCardAction {
                id: "open_board".into(),
                label: "Open Board".into(),
                primary: false,
                open_canvas: "board".into(),
            }],
        }),
        ..step(By::PluginCard, "ICE-2 · Deduplicate reconnect events", 2_000)
    };
    let blocks = build(&[first_card.clone(), updated_card.clone()], Now::default(), None);
    let cards: Vec<&PluginCardData> = blocks
        .iter()
        .filter_map(|b| match b {
            Block::PluginCard(c) => Some(c),
            _ => None,
        })
        .collect();
    assert_eq!(cards.len(), 1, "re-posted card with same (plugin, card_id) in same turn should update in place");
    assert_eq!(cards[0].subtitle.as_ref(), "Done · High");
    assert_eq!(cards[0].tone, icebow_proto::PluginCardTone::Success);
    assert_eq!(cards[0].actions.len(), 1);
    assert_eq!(cards[0].actions[0].id, "open_board");

    // Re-posting the same card in a later turn must append a new card in that turn rather than
    // silently mutating the card from an earlier turn.
    let later_turn = [first_card, step(By::Person, "/linear-triage ICE-2", 2_000), updated_card];
    let later_blocks = build(&later_turn, Now::default(), None);
    let later_cards: Vec<&PluginCardData> = later_blocks
        .iter()
        .filter_map(|b| match b {
            Block::PluginCard(c) => Some(c),
            _ => None,
        })
        .collect();
    assert_eq!(later_cards.len(), 2, "later turn should keep its own fresh card");
    assert_eq!(later_cards[0].subtitle.as_ref(), "Todo · High");
    assert_eq!(later_cards[1].subtitle.as_ref(), "Done · High");
}

#[test]
#[ignore]
fn bench_timeline_build_streaming_turn() {
    let big_output = "output line: compiling module with diagnostics and trace\n".repeat(80);
    let make_tool_step = |seq: u64, at: u64| Step {
        seq,
        detail: Some(StepDetail {
            id: format!("call-{seq}"),
            kind: Some(StepKind::Command),
            status: icebow_proto::StepStatus::Done,
            output: Some(big_output.clone()),
            ..StepDetail::default()
        }),
        ..step(By::Agent, &format!("cargo check #{seq}"), at)
    };

    // Case A: Multi-turn session (10 completed turns + active streaming turn)
    let mut multi: Vec<Step> = Vec::new();
    let mut seq = 1_u64;
    for turn in 0..10_u64 {
        multi.push(Step { seq, ..step(By::Person, &format!("Turn {turn} prompt"), 1_000 + turn * 10_000) });
        seq += 1;
        for j in 0..8_u64 {
            multi.push(make_tool_step(seq, 1_100 + turn * 10_000 + j * 100));
            seq += 1;
        }
        multi
            .push(Step { seq, ..step(By::Answer, &format!("Turn {turn} answer with `code`."), 9_000 + turn * 10_000) });
        seq += 1;
    }
    multi.push(Step { seq, ..step(By::Person, "Active streaming turn", 200_000) });
    seq += 1;
    for j in 0..60_u64 {
        multi.push(make_tool_step(seq, 200_100 + j * 100));
        seq += 1;
    }

    let start_multi = std::time::Instant::now();
    let mut multi_blocks = 0_usize;
    let mut live_steps = multi.clone();
    live_steps.push(make_tool_step(seq, 210_000));
    for tick in 0..200_u64 {
        if let Some(last) = live_steps.last_mut()
            && let Some(d) = last.detail.as_mut()
        {
            last.at = 210_000 + tick;
            d.status = icebow_proto::StepStatus::Running;
            d.output = Some(format!("{big_output}\ntick {tick}"));
        }
        let blocks = build(
            &live_steps,
            Now { live: true, since_ms: 200_000, saying: Some(format!("Streaming reply {tick}")), ..Now::default() },
            None,
        );
        multi_blocks += blocks.len();
    }
    let elapsed_multi = start_multi.elapsed();

    // Case B: Turn 1 streaming (0 prior By::Person, 80 steps)
    let mut turn1: Vec<Step> = (1..=80_u64).map(|i| make_tool_step(i, 1_000 + i * 100)).collect();
    let start_turn1 = std::time::Instant::now();
    let mut turn1_blocks = 0_usize;
    for tick in 0..200_u64 {
        turn1.push(make_tool_step(81 + tick, 20_000 + tick));
        let blocks = build(
            &turn1,
            Now { live: true, begun_ms: 1_000, since_ms: 1_000, ..Now::default() },
            Some(Said { text: "First turn".into(), at: 1_000, ..Said::default() }),
        );
        turn1_blocks += blocks.len();
        turn1.pop();
    }
    let elapsed_turn1 = start_turn1.elapsed();
    eprintln!(
        "BENCH timeline_build_streaming_turn: multi_turn(200 ticks)={:?} (blocks={multi_blocks}), turn1(200 ticks)={:?} (blocks={turn1_blocks})",
        elapsed_multi, elapsed_turn1
    );
}

#[test]
fn prefix_cache_detects_equal_length_output_mutation() {
    let long_a = format!("{}AAAA{}", "x".repeat(400), "y".repeat(400));
    let long_b = format!("{}BBBB{}", "x".repeat(400), "y".repeat(400));
    assert_eq!(long_a.len(), long_b.len());

    let make_steps = |out: &str| {
        vec![
            Step { seq: 1, ..step(By::Person, "Turn 1", 1_000) },
            Step {
                seq: 2,
                detail: Some(StepDetail {
                    id: "cmd-1".into(),
                    kind: Some(StepKind::Command),
                    status: icebow_proto::StepStatus::Done,
                    command: Some("cargo test".into()),
                    output: Some(out.to_owned()),
                    ..StepDetail::default()
                }),
                ..step(By::Agent, "Run tests", 1_500)
            },
            Step { seq: 3, ..step(By::Answer, "Turn 1 done", 2_000) },
            Step { seq: 4, ..step(By::Person, "Turn 2", 3_000) },
            Step { seq: 5, ..step(By::Agent, "Working", 3_500) },
        ]
    };

    let first_build = build(&make_steps(&long_a), Now { live: true, since_ms: 3_000, ..Now::default() }, None);
    let second_build = build(&make_steps(&long_b), Now { live: true, since_ms: 3_000, ..Now::default() }, None);

    let extract_output = |blocks: &[Block]| -> String {
        let Block::Work(work) = &blocks[1] else { panic!("expected Turn 1 Work block") };
        let Entry::Step { detail, .. } = &work.entries[0] else { panic!("expected command step") };
        detail.as_ref().and_then(|d| d.output.as_deref()).unwrap_or("").to_owned()
    };
    assert_eq!(extract_output(&first_build), long_a);
    assert_eq!(
        extract_output(&second_build),
        long_b,
        "prefix cache must not serve stale output when an equal-length middle region mutates"
    );
}

#[test]
fn prefix_cache_detects_plugin_card_action_payload_mutation() {
    let make_steps = |action_id: &str, action_label: &str| {
        vec![
            Step { seq: 1, ..step(By::Person, "Turn 1", 1_000) },
            Step {
                seq: 2,
                plugin_card: Some(icebow_client::PluginCardRef {
                    plugin: "linear".into(),
                    card_id: "card-1".into(),
                    subtitle: "ENG-42".into(),
                    body: "Issue details".into(),
                    blocks: Vec::new(),
                    tone: icebow_proto::PluginCardTone::Neutral,
                    actions: vec![icebow_proto::PluginCardAction {
                        id: action_id.into(),
                        label: action_label.into(),
                        primary: true,
                        open_canvas: String::new(),
                    }],
                }),
                ..step(By::PluginCard, "Linear Issue", 1_500)
            },
            Step { seq: 3, ..step(By::Answer, "Shown", 2_000) },
            Step { seq: 4, ..step(By::Person, "Turn 2", 3_000) },
            Step { seq: 5, ..step(By::Agent, "Next", 3_500) },
        ]
    };

    let first_build =
        build(&make_steps("approve", "Approve"), Now { live: true, since_ms: 3_000, ..Now::default() }, None);
    let second_build =
        build(&make_steps("dismiss", "Dismiss"), Now { live: true, since_ms: 3_000, ..Now::default() }, None);

    let extract_action = |blocks: &[Block]| -> (String, String) {
        let card = blocks
            .iter()
            .find_map(|b| match b {
                Block::PluginCard(c) => Some(c),
                _ => None,
            })
            .expect("plugin card block");
        let act = &card.actions[0];
        (act.id.clone(), act.label.clone())
    };
    assert_eq!(extract_action(&first_build), ("approve".into(), "Approve".into()));
    assert_eq!(
        extract_action(&second_build),
        ("dismiss".into(), "Dismiss".into()),
        "prefix cache must detect replaced plugin card actions of equal count and length"
    );
}

#[test]
fn live_work_from_ms_ignores_old_completed_steps_when_running_step_is_newer() {
    let old_done = Step {
        seq: 1,
        detail: Some(StepDetail {
            id: "done-old".into(),
            kind: Some(StepKind::Command),
            status: icebow_proto::StepStatus::Done,
            started_ms: Some(1_000),
            ..StepDetail::default()
        }),
        ..step(By::Agent, "Old completed step", 2_000)
    };
    let newer_running = Step {
        seq: 2,
        detail: Some(StepDetail {
            id: "run-new".into(),
            kind: Some(StepKind::Command),
            status: icebow_proto::StepStatus::Running,
            started_ms: Some(100_000),
            ..StepDetail::default()
        }),
        ..step(By::Agent, "Fresh running step", 100_000)
    };

    let blocks = build(
        &[old_done, newer_running],
        Now { live: true, since_ms: 100_000, begun_ms: 100_000, busy: Some("Running".into()), ..Now::default() },
        None,
    );
    let Block::Work(work) = &blocks[0] else { panic!("expected live Work block") };
    assert_eq!(
        work.from_ms, 100_000,
        "live Work.from_ms must not backdate to an old completed step's started_ms (got {})",
        work.from_ms
    );
}

#[test]
fn prefix_cache_retains_single_entry_per_session_across_appends_and_caps_sessions() {
    clear_turn_prefix_cache();
    let mut steps: Vec<Step> =
        (1..=10_u64).map(|i| Step { seq: i, ..step(By::Agent, &format!("s{i}"), i * 100) }).collect();
    let first_a = Some(Said { text: "Session A".into(), at: 10, ..Said::default() });

    // Growing one session across 20 appends must extend its single cache slot in place rather than
    // retaining 20 deep copies of prior prefix steps.
    for next_seq in 11..=30_u64 {
        steps.push(Step { seq: next_seq, ..step(By::Agent, &format!("s{next_seq}"), next_seq * 100) });
        let blocks = build(&steps, Now { live: true, begun_ms: 10, since_ms: 10, ..Now::default() }, first_a.clone());
        assert!(!blocks.is_empty());
        assert_eq!(
            turn_prefix_cache_len(),
            1,
            "growing session must occupy exactly 1 cache slot after append seq={next_seq}"
        );
    }

    // Mutating an earlier prefix step in the same session replaces that same single slot in place.
    steps[2].text = "mutated step 3".into();
    let _ = build(&steps, Now { live: true, begun_ms: 10, since_ms: 10, ..Now::default() }, first_a);
    assert_eq!(turn_prefix_cache_len(), 1, "prefix mutation on same session must replace slot in place");

    // Switching across 6 distinct sessions caps the cache at MAX_PREFIX_CACHE_ENTRIES (4).
    for session_idx in 0..6_u64 {
        let distinct_steps: Vec<Step> = (1..=12_u64)
            .map(|i| Step {
                seq: i,
                ..step(By::Agent, &format!("sess-{session_idx}-step-{i}"), 1_000 * (session_idx + 1) + i)
            })
            .collect();
        let _ = build(
            &distinct_steps,
            Now {
                live: true,
                begun_ms: 1_000 * (session_idx + 1),
                since_ms: 1_000 * (session_idx + 1),
                ..Now::default()
            },
            Some(Said {
                text: format!("Session {session_idx}").into(),
                at: 1_000 * (session_idx + 1),
                ..Said::default()
            }),
        );
    }
    assert_eq!(turn_prefix_cache_len(), 4, "prefix cache must cap distinct sessions at 4");
}
