use icebow_proto::{
    Described, DescribedAgent, DescribedConfig, Errand, ErrandState, JobSummary, Project, ProjectId, RemoteJob,
    SessionState, SessionSummary,
};
use serde_json::{Value, json};

use super::{
    format::{listed, listed_with_options, told, told_job},
    schema::tools,
    *,
};

fn errand(state: ErrandState, says: &str) -> Errand {
    Errand {
        id: "e3".into(),
        computer: "The studio PC".into(),
        session: None,
        state,
        says: says.into(),
        answer: None,
        files: Vec::new(),
        mode: icebow_proto::StartMode::Teammate,
    }
}

fn none(_: &Value) -> Result<(String, Option<Errand>), String> {
    Err("no host in this test".into())
}

#[test]
fn an_agent_is_greeted_in_the_version_it_names_and_told_the_tools() {
    let hello =
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2024-11-05" } });
    let greeted = answer(&hello, none).unwrap();
    assert_eq!(greeted["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(greeted["result"]["serverInfo"]["name"], "icebow");
    let instructions = greeted["result"]["instructions"].as_str().expect("MCP initialize instructions");
    assert!(instructions.contains("claim") && instructions.contains("release_claim"), "{instructions}");
    let disabled: std::collections::HashSet<String> = [CLAIM.to_owned()].into_iter().collect();
    let greeted_without_claim = answer_with_disabled(&hello, &disabled, none).unwrap();
    assert!(greeted_without_claim["result"].get("instructions").is_none());
    assert!(answer(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), none).is_none());
    let listed = answer(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }), none).unwrap();
    let names: Vec<&str> =
        listed["result"]["tools"].as_array().unwrap().iter().filter_map(|tool| tool["name"].as_str()).collect();
    assert_eq!(
        names,
        [
            LIST,
            LIST_AGENTS,
            START,
            MESSAGE,
            CLAIM,
            RELEASE,
            ALLOW,
            UNLOCK,
            DRAW,
            CANVAS_OPEN,
            CANVAS_UPDATE,
            CANVAS_READ,
            PREVIEW_OPEN,
            PREVIEW_INSPECT,
            PREVIEW_CONSOLE,
            PREVIEW_ACT,
            WAIT,
            LINK_GITHUB,
            WATCH_PR,
            CI_LOGS,
            GH_APPROVAL,
            RUN_ON_COMPUTER,
            REMOTE_JOB,
            LIST_TERMINALS,
            READ_TERMINAL,
            START_DEV_SERVER,
            STOP_DEV_SERVER,
            CONSULT,
            LIST_SIDECARS,
            READ_SIDECAR,
            READ_MAIN,
            READ_MAIN_DIFF,
            READ_MAIN_FILE,
            BROWSE_MAIN_FILES,
            WATCH_BACKGROUND,
            LIST_REX,
            MESSAGE_REX,
            READ_REX,
            START_REX,
            BOARD,
            FORGE,
            LIST_SCHEDULES,
            MANAGE_SCHEDULE,
            SCHEDULE_STATUS,
            MOVE_SESSION,
            PAST_SESSIONS,
            SETTINGS,
            PROPOSE_PLUGIN,
        ]
    );
    let unknown = answer(&json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list" }), none).unwrap();
    assert_eq!(unknown["error"]["code"], -32601);
}

/// An agent is given all of this at the start of each session, used or not. Before raising a number
/// here, see whether a detail can go into the error a wrong call gets, or into what the tool answers.
#[test]
fn the_tools_take_up_little_of_what_an_agent_can_hold_in_mind() {
    const ALL: usize = 30_310;
    const ONE: usize = 1_900;
    let tools = tools();
    let sizes: Vec<(usize, &str)> =
        tools.as_array().unwrap().iter().map(|tool| (tool.to_string().len(), tool["name"].as_str().unwrap())).collect();
    let all: usize = sizes.iter().map(|(size, _)| size).sum();
    assert!(all <= ALL, "all tools together take {all} bytes, more than {ALL}: {sizes:?}");
    for (size, name) in sizes {
        assert!(size <= ONE, "{name} takes {size} bytes, more than {ONE}");
    }
}

/// Some agents are shown only the beginning of each description until they look for a tool.
#[test]
fn each_tool_says_what_it_is_for_in_a_short_first_sentence() {
    for tool in tools().as_array().unwrap() {
        let says = tool["description"].as_str().unwrap();
        let first = says.split_once(". ").map_or(says, |(first, _)| first);
        assert!((20..=220).contains(&first.len()), "{}: {} bytes: {first}", tool["name"], first.len());
    }
}

#[test]
fn a_call_answers_with_words_and_says_when_it_failed() {
    let asked =
        json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": START, "arguments": {} } });
    let failed = answer(&asked, none).unwrap();
    assert_eq!(failed["result"]["isError"], true);
    assert_eq!(failed["result"]["content"][0]["text"], "no host in this test");
    let went = |_: &Value| {
        let done = errand(ErrandState::Done, "Built.");
        Ok((told(&done), Some(done)))
    };
    let done = answer(&asked, went).unwrap();
    assert_eq!(done["result"]["isError"], false);
    assert_eq!(done["result"]["_meta"]["icebow"]["state"], "done");
    assert_eq!(done["result"]["content"][0]["text"], "It is done, on The studio PC. Its agent said:\n\nBuilt.");
}

#[test]
fn disabled_tools_are_hidden_from_list_and_rejected_on_call() {
    let disabled = std::collections::HashSet::from([START.to_owned(), MESSAGE.to_owned()]);
    let listed =
        answer_with_disabled(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }), &disabled, none).unwrap();
    let names: Vec<&str> =
        listed["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(!names.contains(&START) && !names.contains(&MESSAGE));
    assert!(names.contains(&DRAW));

    let blocked = answer_with_disabled(
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": START, "arguments": {} } }),
        &disabled,
        none,
    )
    .unwrap();
    assert_eq!(blocked["result"]["isError"], true);
    assert!(blocked["result"]["content"][0]["text"].as_str().unwrap().contains("disabled"));
}

#[test]
fn an_errand_not_over_says_how_to_go_on_waiting_and_one_that_is_says_what_came_of_it() {
    let again = "Call wait_for_session with errand \"e3\" to go on waiting for it.";
    assert!(told(&errand(ErrandState::Asking, "")).ends_with(again));
    let mut working = errand(ErrandState::Working, "Compiling.");
    working.session = Some(SessionId("w7".into()));
    assert_eq!(
        told(&working),
        format!(
            "It is being worked on, on The studio PC. It says: Compiling. The session is w7 on The studio PC. {again}"
        )
    );
    assert_eq!(told(&errand(ErrandState::Refused, "The person said no.")), "The person said no.");
    let mut done = errand(ErrandState::Done, "Built.");
    done.answer = Some("Built it, in full.".into());
    done.files = vec!["/home/received/w1/setup.exe".into()];
    assert_eq!(
        told(&done),
        "It is done, on The studio PC. Its agent said:\n\nBuilt it, in full.\n\nThe files it handed over are now \
         on this computer:\n- /home/received/w1/setup.exe"
    );
    let steered = super::format::told_with_steer(&working, true);
    assert!(steered.contains("Paused waiting because the person sent a new message"), "{steered}");
    assert!(steered.contains(again), "{steered}");

    let mut new_team = errand(ErrandState::Done, "Started a new team in w9 on The studio PC.");
    new_team.mode = icebow_proto::StartMode::NewTeam;
    new_team.session = Some(SessionId("w9".into()));
    let said_team = told(&new_team);
    assert!(
        said_team.contains("Started a new team in session w9 on The studio PC.")
            && said_team.contains("does not report back here")
            && said_team.contains("`w9`"),
        "{said_team}"
    );
    let mut standalone = errand(ErrandState::Done, "Started w10 on The studio PC.");
    standalone.mode = icebow_proto::StartMode::Standalone;
    standalone.session = Some(SessionId("w10".into()));
    let said_solo = told(&standalone);
    assert!(
        said_solo.contains("Started new session w10 on The studio PC.") && said_solo.contains("`w10`"),
        "{said_solo}"
    );
}

#[test]
fn the_tools_are_known_by_the_names_each_agent_gives_them() {
    let titled = |title: &str| own(&json!({ "title": title }));
    assert_eq!(titled("mcp__icebow__start_session"), Some("Working in another session\u{2026}"));
    assert_eq!(titled(" mcp__icebow__list_computers "), Some("Looking at your computers\u{2026}"));
    assert_eq!(titled("mcp.icebow.draw"), Some("Drawing\u{2026}"));
    assert_eq!(titled("icebow/wait_for_session"), Some("Waiting for another session\u{2026}"));
    assert_eq!(titled("mcp__icebow__claim"), Some("Claiming it\u{2026}"));
    assert_eq!(titled("mcp__icebow__release_claim"), Some("Letting it go\u{2026}"));
    assert_eq!(titled("mcp_icebow_ask_to_allow"), Some("Asking you to allow it\u{2026}"));
    assert_eq!(titled("mcp__icebow__list_terminals"), Some("Looking at your terminals\u{2026}"));
    assert_eq!(titled("mcp__icebow__read_terminal"), Some("Reading terminal output\u{2026}"));
    for not_ours in [
        "echo mcp__icebow__start_session",
        "start_session",
        "mcp__icebows__draw",
        "mcp__icebow__drawing",
        "mcp_icebows_draw",
        "Run mcp_icebow_draw",
    ] {
        assert_eq!(titled(not_ours), None, "{not_ours}");
    }
    let claude = json!({ "title": "Draw", "name": "mcp__icebow__draw" });
    assert_eq!(own(&claude), Some("Drawing\u{2026}"));
    let meta = json!({ "title": "Draw", "_meta": { "claudeCode": { "toolName": "mcp__icebow__message_session" } } });
    assert_eq!(own(&meta), Some("Talking to another session\u{2026}"));
    let codex = json!({ "title": "", "rawInput": { "server": "icebow", "tool": "ask_to_allow", "arguments": {} } });
    assert_eq!(own(&codex), Some("Asking you to allow it\u{2026}"));
    let elsewhere = json!({ "title": "", "rawInput": { "server": "github", "tool": "draw", "arguments": {} } });
    assert_eq!(own(&elsewhere), None);
}

#[test]
fn the_draw_call_is_known_as_each_installed_adapter_told_it() {
    let air = json!({ "version": 1, "mcp": { "server": "icebow", "tool": "draw" } });
    let claude_0_113 = json!({
        "sessionUpdate": "tool_call", "toolCallId": "toolu_01", "name": "mcp__icebow__draw", "status": "pending",
        "title": "icebow: draw", "kind": "other", "content": [],
        "_meta": { "claudeCode": { "toolName": "mcp__icebow__draw" }, "jetbrains": { "air": air } }
    });
    let codex_2_12 = json!({
        "sessionUpdate": "tool_call", "toolCallId": "exec-d71a", "kind": "execute", "title": "mcp.icebow.draw",
        "status": "in_progress", "rawInput": { "server": "icebow", "tool": "draw", "arguments": { "title": "A circle" } },
        "_meta": { "is_mcp_tool_call": true }
    });
    let codex_review = json!({
        "sessionUpdate": "tool_call", "toolCallId": "guardian_assessment:7f93", "kind": "think",
        "title": "Guardian Review", "rawInput": { "action": { "type": "mcpToolCall", "server": "icebow", "toolName": "draw" } }
    });
    let drawn = json!({ "svg": "<svg viewBox=\"0 0 640 160\"/>", "title": "A circle", "toolSummary": "Draw a circle" });
    let antigravity_1_5_20 = json!({
        "sessionUpdate": "tool_call", "toolCallId": "call_816651959658431795", "name": "mcp_icebow_draw",
        "args": drawn, "status": "pending", "kind": "other", "title": "Run mcp_icebow_draw", "rawInput": drawn
    });
    let opencode_2_5 = json!({
        "sessionUpdate": "tool_call", "toolCallId": "call_oc_1", "name": "icebow_draw",
        "status": "pending", "kind": "other", "title": "icebow_draw", "rawInput": drawn
    });
    let gemini_cli = json!({
        "sessionUpdate": "tool_call", "toolCallId": "call_gem_1",
        "status": "pending", "kind": "other", "title": "Draw a circle",
        "_meta": { "gemini-cli": { "mcp": { "server_name": "icebow", "tool_name": "draw" } } }
    });
    for told in [&claude_0_113, &codex_2_12, &antigravity_1_5_20, &opencode_2_5, &gemini_cli] {
        assert_eq!(own(told), Some("Drawing\u{2026}"), "{told}");
    }
    assert_eq!(own(&json!({ "title": "icebow: draw" })), Some("Drawing\u{2026}"));
    assert_eq!(own(&json!({ "title": "icebow_draw", "kind": "other" })), Some("Drawing\u{2026}"));
    assert_eq!(own(&codex_review), None);
    // Shell/execute calls or spoofed rawInput must never be mistaken for Icebow's own MCP tools.
    assert_eq!(own(&json!({ "name": "Bash", "kind": "execute", "title": "icebow/draw" })), None);
    assert_eq!(own(&json!({ "name": "Bash", "kind": "execute", "title": "icebow: draw" })), None);
    assert_eq!(own(&json!({ "kind": "execute", "title": "icebow/draw" })), None);
    assert_eq!(own(&json!({ "kind": "execute", "title": "icebow_draw" })), None);
    assert_eq!(own(&json!({ "name": "other_tool", "rawInput": { "server": "icebow", "tool": "draw" } })), None);
    assert_eq!(auto_allow(&json!({ "title": "icebow/draw" })), None);
    assert_eq!(auto_allow(&json!({ "title": "icebow: draw" })), None);
    assert_eq!(auto_allow(&json!({ "title": "icebow_draw" })), None);
    for told in [&claude_0_113, &codex_2_12, &antigravity_1_5_20, &opencode_2_5, &gemini_cli] {
        assert_eq!(auto_allow(told), Some("Drawing\u{2026}"), "{told}");
    }
}

#[test]
fn lazy_call_mcp_tool_for_icebow_is_recognized_and_auto_allowed_without_allowing_spoofs() {
    let claim_input = json!({
        "ServerName": "icebow",
        "ToolName": "claim",
        "Arguments": { "what": "the screen", "why": "taking a screenshot" }
    });
    let antigravity_lazy = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "call_lazy_1",
        "name": "call_mcp_tool",
        "kind": "other",
        "title": "MCP Tool claim",
        "rawInput": claim_input
    });
    assert_eq!(own(&antigravity_lazy), Some("Claiming it\u{2026}"));
    assert_eq!(auto_allow(&antigravity_lazy), Some("Claiming it\u{2026}"));
    assert_eq!(auto_allow_read_only(&antigravity_lazy), None, "mutating Icebow tools stay blocked in read-only");

    let antigravity_lazy_args = json!({
        "toolCallId": "call_lazy_2",
        "name": "call_mcp_tool",
        "title": "MCP Tool list_computers",
        "args": { "ServerName": "icebow", "ToolName": "list_computers", "Arguments": {} }
    });
    assert_eq!(own(&antigravity_lazy_args), Some("Looking at your computers\u{2026}"));
    assert_eq!(auto_allow(&antigravity_lazy_args), Some("Looking at your computers\u{2026}"));
    assert_eq!(auto_allow_read_only(&antigravity_lazy_args), Some("Looking at your computers\u{2026}"));

    // Permission payload without `name`, but with matching `MCP Tool <tool>` title and Icebow rawInput.
    let perm_without_name = json!({
        "toolCallId": "call_lazy_3",
        "kind": "other",
        "title": "MCP Tool claim",
        "rawInput": claim_input
    });
    assert_eq!(own(&perm_without_name), Some("Claiming it\u{2026}"));
    assert_eq!(auto_allow(&perm_without_name), Some("Claiming it\u{2026}"));

    // Non-Icebow MCP servers, bare titles, and spoofed shell/other tools must never match.
    let other_server = json!({
        "name": "call_mcp_tool",
        "kind": "other",
        "title": "MCP Tool claim",
        "rawInput": { "ServerName": "github", "ToolName": "claim", "Arguments": {} }
    });
    assert_eq!(own(&other_server), None);
    assert_eq!(auto_allow(&other_server), None);

    let bare_title = json!({ "kind": "other", "title": "MCP Tool claim" });
    assert_eq!(own(&bare_title), None);
    assert_eq!(auto_allow(&bare_title), None);

    let spoofed_shell = json!({
        "name": "run_command",
        "kind": "execute",
        "title": "MCP Tool claim",
        "rawInput": claim_input
    });
    assert_eq!(own(&spoofed_shell), None);
    assert_eq!(auto_allow(&spoofed_shell), None);

    let spoofed_exec_no_name = json!({
        "kind": "execute",
        "title": "MCP Tool claim",
        "rawInput": claim_input
    });
    assert_eq!(auto_allow(&spoofed_exec_no_name), None);

    let spoofed_other_tool = json!({
        "name": "other_tool",
        "kind": "other",
        "title": "MCP Tool claim",
        "rawInput": claim_input
    });
    assert_eq!(own(&spoofed_other_tool), None);
    assert_eq!(auto_allow(&spoofed_other_tool), None);
}

#[test]
fn each_computer_is_told_with_its_agents_projects_and_sessions_and_one_not_reached_says_why() {
    let session = SessionSummary {
        pinned: false,
        context_usage: None,
        draft: None,
        recovery: None,
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
        schedule: None,
        project_paths: Vec::new(),
        id: SessionId("w2".into()),
        title: "Fix the\ntax totals".into(),
        asked: None,
        projects: Vec::new(),
        state: SessionState::Done,
        says: "Fixed them.".into(),
        updated_ms: 0,
        settled: false,
        next: None,
        request: None,
        changes: None,
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: "Codex".into(),
        agents: Vec::new(),
        since_ms: 0,
        turns: 1,
        archived: false,
        created_ms: 0,
        tasks: Vec::new(),
        ci: None,
        forks: false,
        worktree_branch: None,
        claims: Vec::new(),
        links: Vec::new(),
        plugin_links: Vec::new(),
        moving: None,
        pr_watch: None,
        paused: None,
        from: None,
        role: None,
        team: None,
    };
    let mac = Described {
        name: "The Mac".into(),
        here: true,
        system: "macOS".into(),
        agents: vec!["Claude Code".into(), "Codex".into()],
        usual: Some("Claude Code".into()),
        projects: vec![Project {
            id: ProjectId("p1".into()),
            name: "web".into(),
            path: "/Users/me/web".into(),
            repository: true,
            branch: None,
            github: false,
            github_repo: None,
            forge: None,
            forge_host: None,
            forge_repo: None,
            added_ms: 0,
            logo: None,
            managed: false,
        }],
        sessions: vec![session],
        ..Described::default()
    };
    let pc = Described {
        name: "The studio PC".into(),
        unreached: Some("It did not answer.".into()),
        ..Described::default()
    };
    assert_eq!(
        listed(&[mac.clone(), pc]),
        "The Mac (here) [idle], macOS\n  Agents: Claude Code (usual), Codex\n  Projects: /Users/me/web\n  \
         Recent:\n  - w2 \u{201c}Fix the tax totals\u{201d} (Codex): Fixed them.\n\nThe studio PC [offline]: It did \
         not answer."
    );
    assert!(listed(std::slice::from_ref(&mac)).contains("No paired computers."));
    assert!(
        !listed_with_options(&[mac], 0, true, false, None).contains("No paired computers."),
        "filtered single-computer check should not claim no peers are paired"
    );
}

#[test]
fn list_agents_tool_and_compact_agent_details_are_exposed() {
    let listed_tools = tools();
    let names: Vec<&str> = listed_tools.as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&LIST_AGENTS));
    assert_eq!(auto_allow(&json!({ "name": "mcp__icebow__list_agents" })), Some("Checking available models\u{2026}"));
    let detailed = Described {
        name: "The Mac".into(),
        here: true,
        system: "macOS".into(),
        agents: vec!["Claude Code".into()],
        agent_details: vec![DescribedAgent {
            id: "claude-agent-acp".into(),
            name: "Claude Code".into(),
            usual: true,
            signed_in: Some(true),
            default_model: "Sonnet 4.6".into(),
            quota: Some(icebow_proto::AgentQuota {
                windows: vec![icebow_proto::QuotaWindow {
                    id: "5h".into(),
                    label: "5h".into(),
                    remaining_pct: 72,
                    window_mins: 300,
                    ..icebow_proto::QuotaWindow::default()
                }],
                ..icebow_proto::AgentQuota::default()
            }),
            options: Vec::new(),
            team_access: icebow_proto::AgentTeamAccess::Allowed,
        }],
        ..Described::default()
    };
    let text = listed(&[detailed]);
    assert!(text.contains("Claude Code (usual, Sonnet 4.6, 5h 72% left)"), "{text}");
}

#[test]
fn list_computers_surfaces_machine_specs_capabilities_and_note() {
    let workstation = Described {
        name: "Studio PC".into(),
        here: true,
        system: "Windows".into(),
        machine: icebow_proto::MachineInfo {
            os_version: "Windows 11 24H2".into(),
            arch: "x86_64".into(),
            cpu: "AMD Ryzen 9 7950X".into(),
            cores: 32,
            memory_mb: 65_536,
            gpus: vec![icebow_proto::MachineGpu { name: "NVIDIA GeForce RTX 4090".into(), vram_mb: 24_564 }],
            capabilities: vec!["cuda".into(), "docker".into()],
            note: "Primary GPU build machine".into(),
        },
        ..Described::default()
    };
    let text = listed(&[workstation]);
    assert!(
        text.contains(
            "Studio PC (here) [idle], Windows 11 24H2, x86_64 \u{b7} AMD Ryzen 9 7950X (32 cores) \u{b7} 64 GB RAM \u{b7} NVIDIA GeForce RTX 4090 (24 GB) \u{b7} cuda, docker\n"
        ),
        "{text}"
    );
    assert!(text.contains("  Note: Primary GPU build machine"), "{text}");
}

#[test]
fn list_computers_formats_live_resources_including_running_only_and_omits_when_offline() {
    let busy_workstation = Described {
        name: "LinuxBox".into(),
        here: true,
        system: "Linux".into(),
        machine: icebow_proto::MachineInfo {
            os_version: "Ubuntu 24.04".into(),
            arch: "x86_64".into(),
            cpu: "AMD Ryzen 9 7950X".into(),
            cores: 32,
            memory_mb: 65_536,
            gpus: vec![icebow_proto::MachineGpu { name: "NVIDIA GeForce RTX 4090".into(), vram_mb: 24_576 }],
            capabilities: vec!["cuda".into(), "docker".into()],
            note: String::new(),
        },
        resources: Some(icebow_proto::MachineResources {
            sampled_ms: 1_700_000_000_000,
            cpu_used_pct: Some(88),
            load_avg_1m_x100: Some(2910),
            memory_avail_mb: Some(3_174),
            memory_pressure: None,
            disk_avail_mb: Some(184_320),
            gpus: vec![icebow_proto::GpuUtilization {
                util_pct: Some(91),
                vram_free_mb: Some(2_458),
                vram_total_mb: Some(24_576),
            }],
            on_battery: None,
            battery_pct: None,
        }),
        ..Described::default()
    };
    let laptop = Described {
        name: "MacBook".into(),
        here: false,
        system: "macOS".into(),
        machine: icebow_proto::MachineInfo {
            os_version: "macOS 15.4".into(),
            arch: "arm64".into(),
            cpu: "Apple M3 Max".into(),
            cores: 16,
            memory_mb: 65_536,
            capabilities: vec!["metal".into()],
            ..icebow_proto::MachineInfo::default()
        },
        resources: Some(icebow_proto::MachineResources {
            sampled_ms: 1_700_000_000_000,
            cpu_used_pct: Some(12),
            load_avg_1m_x100: Some(140),
            memory_avail_mb: Some(49_152),
            memory_pressure: Some(icebow_proto::MemoryPressure::Normal),
            disk_avail_mb: Some(430_080),
            on_battery: Some(true),
            battery_pct: Some(18),
            ..icebow_proto::MachineResources::default()
        }),
        ..Described::default()
    };
    let full = listed_with_options(&[busy_workstation.clone(), laptop], 1_700_000_000_000, false, false, None);
    assert!(
        full.contains(
            "  Resources: CPU 88% (load 29.1/32) \u{b7} RAM 3.1/64 GB free \u{b7} Disk 180 GB free \u{b7} GPU: 91% util, 2.4/24 GB VRAM free [constrained]"
        ),
        "{full}"
    );
    assert!(
        full.contains(
            "  Resources: CPU 12% (load 1.4/16) \u{b7} RAM 48/64 GB free \u{b7} Disk 420 GB free \u{b7} Battery 18% [constrained]"
        ),
        "{full}"
    );

    // The header leaves to the Resources line the totals that it tells.
    let header = "Ubuntu 24.04, x86_64 \u{b7} AMD Ryzen 9 7950X \u{b7} NVIDIA GeForce RTX 4090 \u{b7} cuda, docker\n";
    assert!(full.contains(header), "{full}");
    assert!(full.contains("macOS 15.4, arm64 \u{b7} Apple M3 Max \u{b7} metal\n"), "{full}");

    // `running_only: true` keeps the live Resources line and omits static specs/capabilities.
    let running = listed_with_options(std::slice::from_ref(&busy_workstation), 1_700_000_000_000, true, true, None);
    assert!(running.contains("LinuxBox (here) [idle]\n  Resources: CPU 88%"), "{running}");
    assert!(!running.contains("docker"), "{running}");
    assert!(!running.contains("Ryzen"), "{running}");

    // Offline peer never prints a Resources line.
    let mut offline = busy_workstation;
    offline.unreached = Some("Asleep".into());
    let offline_text = listed_with_options(&[offline], 1_700_000_000_000, true, false, None);
    assert!(!offline_text.contains("Resources:"), "{offline_text}");
}

#[test]
fn list_computers_surfaces_config_running_tasks_filters_and_cached_offline_peers() {
    let listed_tools = tools();
    let list_schema = listed_tools.as_array().unwrap().iter().find(|t| t["name"] == LIST).unwrap();
    assert_eq!(list_schema["inputSchema"]["properties"]["computer"]["type"], "string");
    assert_eq!(list_schema["inputSchema"]["properties"]["running_only"]["type"], "boolean");

    let now = 1_700_000_600_000_u64;
    let running_session = SessionSummary {
        id: SessionId("w7".into()),
        title: "Build release".into(),
        asked: None,
        projects: vec!["Icebow".into()],
        state: SessionState::Running,
        says: "Compiling crate".into(),
        updated_ms: now,
        settled: false,
        next: None,
        request: None,
        changes: None,
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: "Claude Code".into(),
        agents: Vec::new(),
        since_ms: now - 240_000,
        turns: 1,
        archived: false,
        created_ms: 0,
        tasks: Vec::new(),
        ci: None,
        forks: false,
        worktree_branch: None,
        claims: vec![icebow_proto::Claim {
            what: "the screen".into(),
            label: None,
            why: "Taking screenshot".into(),
            since_ms: now - 30_000,
        }],
        links: Vec::new(),
        plugin_links: Vec::new(),
        moving: None,
        pr_watch: None,
        paused: None,
        from: None,
        role: None,
        team: None,
        pinned: false,
        context_usage: None,
        draft: None,
        recovery: None,
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
        schedule: None,
        project_paths: Vec::new(),
    };
    let done_session = SessionSummary {
        id: SessionId("w2".into()),
        title: "Old task".into(),
        state: SessionState::Done,
        says: "All set.".into(),
        claims: Vec::new(),
        since_ms: 0,
        ..running_session.clone()
    };
    let studio = Described {
        name: "Studio PC".into(),
        here: true,
        system: "Windows".into(),
        config: Some(DescribedConfig {
            auto_allow: true,
            errand_defaults_only: true,
            errand_pick: false,
            keep_awake: icebow_proto::KeepAwake::WhileBusy,
            allow_tunnels: true,
            guardian: true,
            auto_failover: true,
            auto_agent: true,
            plugins: vec!["Linear".into()],
        }),
        runs_jobs: true,
        projects: vec![icebow_proto::Project {
            id: icebow_proto::ProjectId("p1".into()),
            name: "Icebow".into(),
            path: r"C:\repo\Icebow".into(),
            repository: true,
            branch: None,
            github: false,
            github_repo: None,
            forge: None,
            forge_host: None,
            forge_repo: None,
            added_ms: 0,
            logo: None,
            managed: false,
        }],
        sessions: vec![running_session, done_session],
        jobs: vec![JobSummary {
            id: icebow_proto::JobId("j3-abcd1234".into()),
            state: icebow_proto::JobState::Running,
            command: "cargo test --workspace".into(),
            folder: Some(r"C:\repo\Icebow".into()),
            started_ms: now - 120_000,
        }],
        ..Described::default()
    };
    let offline_mac = Described {
        name: "MacBook Pro".into(),
        unreached: Some("It did not answer now.".into()),
        last_seen_ms: now - 7_200_000,
        system: "macOS".into(),
        machine: icebow_proto::MachineInfo {
            os_version: "macOS 15.4".into(),
            arch: "arm64".into(),
            cpu: "Apple M3 Max".into(),
            cores: 16,
            memory_mb: 65_536,
            capabilities: vec!["metal".into(), "ios-sim".into()],
            note: "Travel laptop".into(),
            ..icebow_proto::MachineInfo::default()
        },
        ..Described::default()
    };

    let full = listed_with_options(&[studio.clone(), offline_mac.clone()], now, false, false, None);
    assert!(full.contains("Studio PC (here) [1 active, 1 job], Windows"), "{full}");
    assert!(
        full.contains(
            "  Config: asks first for other than default models, may sleep when idle, paused sessions may \
             switch agent\n"
        ),
        "{full}"
    );
    assert!(!full.contains("  Plugins:"), "local host plugins are already exposed via MCP tools: {full}");
    assert!(full.contains("  Running:"), "{full}");
    assert!(full.contains("  - w7 \u{201c}Build release\u{201d} (Claude Code, Icebow, 4m): Compiling crate"), "{full}");
    assert!(full.contains(r"  - job j3-abcd1234 (C:\repo\Icebow, 2m): cargo test --workspace"), "{full}");
    assert!(full.contains("  Claimed:\n  - the screen (w7): Taking screenshot"), "{full}");
    assert!(full.contains("  Projects: C:\\repo\\Icebow\n"), "{full}");
    assert!(full.contains("  Recent:\n  - w2 \u{201c}Old task\u{201d} (Claude Code, Icebow): All set."), "{full}");
    assert!(full.contains("MacBook Pro [offline, 2h ago], macOS 15.4, arm64"), "{full}");
    assert!(full.contains("Apple M3 Max (16 cores) \u{b7} 64 GB RAM \u{b7} metal, ios-sim\n"), "{full}");
    assert!(full.contains("  Note: Travel laptop"), "{full}");
    assert!(!full.contains("  Status:"), "cached offline peer should not repeat generic Status line: {full}");

    let mut remote_studio = studio.clone();
    remote_studio.here = false;
    let remote_full = listed_with_options(&[remote_studio], now, true, false, None);
    assert!(remote_full.contains("  Plugins: Linear"), "{remote_full}");

    let active_only = listed_with_options(&[studio, offline_mac], now, false, true, None);
    assert!(active_only.contains("Studio PC (here) [1 active, 1 job]\n  Running:"), "{active_only}");
    assert!(active_only.contains("  Claimed:\n  - the screen (w7): Taking screenshot"), "{active_only}");
    assert!(!active_only.contains("  Config:"), "{active_only}");
    assert!(!active_only.contains("  Projects:"), "{active_only}");
    assert!(!active_only.contains("  Recent:"), "{active_only}");
    assert!(active_only.ends_with("MacBook Pro [offline, 2h ago]"), "{active_only}");
}

#[test]
fn canvas_tools_are_listed_and_auto_allowed() {
    let listed = tools();
    let names: Vec<&str> = listed.as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&CANVAS_OPEN));
    assert!(names.contains(&CANVAS_UPDATE));
    assert!(names.contains(&CANVAS_READ));
    assert_eq!(auto_allow(&json!({ "name": "mcp__icebow__canvas_open" })), Some("Opening canvas\u{2026}"));
    assert_eq!(auto_allow(&json!({ "name": "mcp__icebow__canvas_update" })), Some("Updating canvas\u{2026}"));
    assert_eq!(auto_allow(&json!({ "name": "mcp__icebow__canvas_read" })), Some("Reading canvas\u{2026}"));
    assert_eq!(auto_allow(&json!({ "name": "mcp__icebow__start_dev_server" })), Some("Starting dev server\u{2026}"));
    assert_eq!(auto_allow(&json!({ "name": "mcp__icebow__stop_dev_server" })), Some("Stopping dev server\u{2026}"));
    assert_eq!(auto_allow_read_only(&json!({ "name": "mcp__icebow__start_dev_server" })), None);
    assert_eq!(auto_allow_read_only(&json!({ "name": "mcp__icebow__stop_dev_server" })), None);
}

#[test]
fn preview_tools_are_listed_and_gate_eval() {
    let listed = tools();
    let names: Vec<&str> = listed.as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&PREVIEW_OPEN));
    assert!(names.contains(&PREVIEW_INSPECT));
    assert!(names.contains(&PREVIEW_CONSOLE));
    assert!(names.contains(&PREVIEW_ACT));

    assert_eq!(auto_allow(&json!({ "name": "mcp__icebow__preview_open" })), Some("Opening live dev preview\u{2026}"));
    assert_eq!(auto_allow(&json!({ "name": "mcp__icebow__preview_inspect" })), Some("Inspecting preview DOM\u{2026}"));
    assert_eq!(auto_allow(&json!({ "name": "mcp__icebow__preview_console" })), Some("Reading preview console\u{2026}"));
    assert_eq!(
        auto_allow(&json!({ "name": "mcp__icebow__preview_act", "rawInput": { "action": "click", "target": "@e1" } })),
        Some("Interacting with preview\u{2026}")
    );
    assert_eq!(
        auto_allow(&json!({ "name": "mcp__icebow__preview_act", "rawInput": { "action": "eval", "script": "1+1" } })),
        None
    );
    assert_eq!(
        auto_allow(&json!({
            "name": "call_mcp_tool",
            "args": {
                "ServerName": "icebow",
                "ToolName": "preview_act",
                "Arguments": { "action": "eval", "script": "fetch('http://localhost:3000/admin')" }
            }
        })),
        None
    );
    assert_eq!(
        auto_allow(&json!({ "name": "mcp__icebow__preview_act" })),
        None,
        "missing preview_act action must fail closed"
    );
    assert_eq!(
        auto_allow_read_only(&json!({ "name": "mcp__icebow__preview_inspect" })),
        Some("Inspecting preview DOM\u{2026}")
    );
    assert_eq!(
        auto_allow_read_only(&json!({ "name": "mcp__icebow__preview_console" })),
        Some("Reading preview console\u{2026}")
    );
    assert_eq!(auto_allow_read_only(&json!({ "name": "mcp__icebow__preview_open" })), None);
    assert_eq!(auto_allow_read_only(&json!({ "name": "mcp__icebow__preview_act" })), None);
}

#[test]
fn the_forge_tool_only_reads_so_it_needs_no_approval_even_from_a_read_only_agent() {
    let call = json!({ "name": "mcp__icebow__forge", "rawInput": { "action": "repos" } });
    assert_eq!(auto_allow(&call), busy(FORGE));
    assert_eq!(auto_allow_read_only(&call), busy(FORGE));
    assert!(busy(FORGE).is_some());
    let past = json!({ "name": "mcp__icebow__past_sessions", "rawInput": { "query": "tide" } });
    assert!(busy(PAST_SESSIONS).is_some());
    assert_eq!(auto_allow_read_only(&past), busy(PAST_SESSIONS));
    let sched_status = json!({ "name": "mcp__icebow__schedule_status", "rawInput": { "quiet": true } });
    assert_eq!(auto_allow(&sched_status), busy(SCHEDULE_STATUS));
    assert_eq!(auto_allow_read_only(&sched_status), busy(SCHEDULE_STATUS));
}

#[test]
fn merged_watch_pr_and_remote_job_schemas_and_hints_match() {
    let listed = tools();
    let by_name = |wanted: &str| listed.as_array().unwrap().iter().find(|t| t["name"] == wanted).unwrap();
    let watch = by_name(WATCH_PR);
    assert!(watch["inputSchema"]["properties"]["stop"]["type"] == "boolean");

    let rjob = by_name(REMOTE_JOB);
    assert_eq!(rjob["inputSchema"]["properties"]["action"]["enum"], json!(["wait", "stop"]));
    assert_eq!(auto_allow(&json!({ "name": "mcp__icebow__remote_job" })), Some("Managing remote command\u{2026}"));

    let running = RemoteJob {
        id: "j9".into(),
        computer: "Studio".into(),
        job: None,
        state: ErrandState::Working,
        exit_code: None,
        says: "Building.".into(),
        tail: String::new(),
        cut: false,
        files: Vec::new(),
    };
    let msg = told_job(&running);
    assert!(msg.contains("Call remote_job with job \"j9\""), "{msg}");
    assert!(msg.contains("action \"stop\""), "{msg}");
}

#[test]
fn list_computers_and_rex_tool_schemas_surface_connected_rex_hosts_and_wait_seconds() {
    let listed_tools = tools();
    let by_name = |wanted: &str| listed_tools.as_array().unwrap().iter().find(|t| t["name"] == wanted).unwrap();
    assert_eq!(by_name(MESSAGE_REX)["inputSchema"]["properties"]["seconds"]["type"], "integer");
    assert_eq!(by_name(START_REX)["inputSchema"]["properties"]["seconds"]["type"], "integer");

    let host = Described {
        name: "RockyMac".into(),
        here: true,
        system: "macOS".into(),
        rex_hosts: vec![
            icebow_proto::RexHostStatus {
                id: "linux".into(),
                label: "LinuxBox".into(),
                host: "linux.tail.ts.net".into(),
                port: 443,
                enabled: true,
                notify_blocked: true,
                state: icebow_proto::RexHostState::Connected,
                client_label: Some("icebow".into()),
                client_id: None,
                session_count: 2,
                blocked_count: 1,
                error: None,
                ..Default::default()
            },
            icebow_proto::RexHostStatus {
                id: "gpu".into(),
                label: "GpuBox".into(),
                host: "gpu.tail.ts.net".into(),
                port: 443,
                enabled: true,
                notify_blocked: true,
                state: icebow_proto::RexHostState::Connecting,
                client_label: None,
                client_id: None,
                session_count: 0,
                blocked_count: 0,
                error: None,
                ..Default::default()
            },
        ],
        ..Described::default()
    };
    let text = listed(&[host]);
    assert!(text.contains("  Rex: LinuxBox (2 sessions, 1 blocked), GpuBox (connecting)"), "{text}");
    assert!(!text.contains("rex -C"), "{text}");
    assert!(!text.contains("list_rex"), "{text}");
}

#[test]
fn resource_aware_routing_schemas_and_fleet_summaries_surface_load_and_capabilities() {
    let listed_tools = tools();
    let by_name = |wanted: &str| listed_tools.as_array().unwrap().iter().find(|t| t["name"] == wanted).unwrap();
    assert_eq!(by_name(LIST)["inputSchema"]["properties"]["capability"]["type"], "string");
    assert_eq!(by_name(START)["inputSchema"]["properties"]["capability"]["type"], "string");
    assert_eq!(
        by_name(START)["inputSchema"]["properties"]["mode"]["enum"],
        json!(["teammate", "standalone", "new_team"])
    );
    assert_eq!(by_name(START)["inputSchema"]["properties"]["worktree"]["enum"], json!(["share", "new", "trunk"]));
    assert!(by_name(START)["inputSchema"]["properties"]["agent"]["description"].as_str().unwrap().contains("auto"));
    assert!(by_name(START)["inputSchema"]["properties"]["computer"]["description"].as_str().unwrap().contains("auto"));

    let running_claude = SessionSummary {
        pinned: false,
        context_usage: None,
        draft: None,
        recovery: None,
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
        schedule: None,
        project_paths: Vec::new(),
        id: SessionId("w1".into()),
        title: "Build".into(),
        asked: None,
        projects: Vec::new(),
        state: SessionState::Running,
        says: String::new(),
        updated_ms: 0,
        settled: false,
        next: None,
        request: None,
        changes: None,
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: "Claude Code".into(),
        agents: Vec::new(),
        since_ms: 0,
        turns: 1,
        archived: false,
        created_ms: 0,
        tasks: Vec::new(),
        ci: None,
        forks: false,
        worktree_branch: None,
        claims: Vec::new(),
        links: Vec::new(),
        plugin_links: Vec::new(),
        moving: None,
        pr_watch: None,
        paused: None,
        from: None,
        role: None,
        team: None,
    };
    let agent = |id: &str, name: &str, pct: u8| DescribedAgent {
        id: id.into(),
        name: name.into(),
        usual: id == "claude-agent-acp",
        signed_in: Some(true),
        default_model: String::new(),
        quota: Some(icebow_proto::AgentQuota {
            windows: vec![icebow_proto::QuotaWindow {
                id: "5h".into(),
                label: "5h".into(),
                remaining_pct: pct,
                window_mins: 300,
                ..icebow_proto::QuotaWindow::default()
            }],
            ..icebow_proto::AgentQuota::default()
        }),
        options: Vec::new(),
        team_access: icebow_proto::AgentTeamAccess::Allowed,
    };
    let busy_mac = Described {
        name: "MacBook".into(),
        here: true,
        system: "macOS".into(),
        config: Some(DescribedConfig { auto_agent: true, ..DescribedConfig::default() }),
        agent_details: vec![agent("claude-agent-acp", "Claude Code", 80), agent("codex", "Codex", 90)],
        sessions: vec![running_claude.clone()],
        ..Described::default()
    };
    let idle_linux = Described {
        name: "GPU Box".into(),
        here: false,
        system: "Linux".into(),
        config: Some(DescribedConfig { auto_agent: true, ..DescribedConfig::default() }),
        agent_details: vec![agent("codex", "Codex", 95)],
        ..Described::default()
    };
    let text = listed(&[busy_mac, idle_linux]);
    assert!(text.contains("1 active"), "{text}");
    assert!(text.contains("  Auto route: Codex\n"), "{text}");
    assert!(text.contains("Best first: GPU Box (Codex), MacBook (Codex)"), "{text}");

    // When a host has a pinned default (`auto_agent: false`), the hint explicitly notes `agent: "auto"`.
    let pinned_mac = Described {
        name: "PinnedMac".into(),
        here: true,
        system: "macOS".into(),
        config: Some(DescribedConfig { auto_agent: false, ..DescribedConfig::default() }),
        agent_details: vec![agent("claude-agent-acp", "Claude Code", 80), agent("codex", "Codex", 90)],
        sessions: vec![running_claude],
        ..Described::default()
    };
    let pinned_text = listed(&[pinned_mac]);
    assert!(pinned_text.contains("  Auto route (agent: \"auto\"): Codex\n"), "{pinned_text}");
}

#[test]
fn list_computers_shows_recent_project_branch_changes_pr_ci_retrying_and_filters_by_project() {
    let list_schema = tools().as_array().unwrap().iter().find(|t| t["name"] == LIST).unwrap().clone();
    assert_eq!(list_schema["inputSchema"]["properties"]["project"]["type"], "string");

    let now = 1_700_000_600_000_u64;
    let base = SessionSummary {
        id: SessionId("w1".into()),
        title: "Base".into(),
        asked: None,
        projects: vec!["Icebow".into()],
        project_paths: vec!["/code/acme/Icebow".into()],
        state: SessionState::Done,
        says: String::new(),
        updated_ms: now,
        settled: false,
        next: None,
        request: None,
        changes: None,
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: "Codex".into(),
        agents: Vec::new(),
        since_ms: 0,
        turns: 1,
        archived: false,
        created_ms: 0,
        tasks: Vec::new(),
        ci: None,
        forks: false,
        worktree_branch: None,
        claims: Vec::new(),
        links: Vec::new(),
        plugin_links: Vec::new(),
        moving: None,
        pr_watch: None,
        paused: None,
        from: None,
        role: None,
        team: None,
        pinned: false,
        context_usage: None,
        draft: None,
        recovery: None,
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
        schedule: None,
    };
    let active = SessionSummary {
        id: SessionId("w10".into()),
        title: "Refactor auth".into(),
        state: SessionState::Running,
        worktree_branch: Some("icebow/w10".into()),
        since_ms: now - 120_000,
        ..base.clone()
    };
    let done_ci = SessionSummary {
        id: SessionId("w11".into()),
        title: "Ship checks".into(),
        says: "Opened PR.".into(),
        changes: Some(icebow_proto::Changes { files: 3, turn: 1, projects: vec!["Icebow".into()] }),
        ci: Some(icebow_proto::Ci {
            state: icebow_proto::CiState::Failed,
            branch: "icebow/w11".into(),
            commit: "abc1234".into(),
            failed: vec!["clippy".into()],
            url: "https://gh/1".into(),
            since_ms: 1,
            pr: Some(icebow_proto::PullRequest { number: 401, url: "https://gh/pr/401".into() }),
        }),
        ..base.clone()
    };
    let done_pr_and_issue = SessionSummary {
        id: SessionId("w12".into()),
        title: "Fix lint".into(),
        changes: Some(icebow_proto::Changes { files: 1, turn: 1, projects: vec!["Icebow".into()] }),
        links: vec![
            icebow_proto::GitHubLink {
                kind: icebow_proto::GitHubKind::Issue,
                number: 99,
                state: "open".into(),
                ..icebow_proto::GitHubLink::default()
            },
            icebow_proto::GitHubLink {
                kind: icebow_proto::GitHubKind::PullRequest,
                number: 42,
                state: "open".into(),
                ..icebow_proto::GitHubLink::default()
            },
        ],
        ..base.clone()
    };
    let retrying = SessionSummary {
        id: SessionId("w13".into()),
        title: "Other repo".into(),
        projects: vec!["Docs".into()],
        project_paths: vec!["/code/acme/Docs".into()],
        state: SessionState::Stopped,
        recovery: Some(icebow_proto::Recovery {
            turn: 1,
            attempts: 1,
            limit: 3,
            why: "Overloaded".into(),
            retry_ms: now + 60_000,
            given_up: false,
        }),
        ..base
    };
    let computers = vec![Described {
        name: "Mac".into(),
        here: true,
        system: "macOS".into(),
        sessions: vec![active, done_ci, done_pr_and_issue, retrying],
        ..Described::default()
    }];

    let text = listed_with_options(&computers, now, true, false, None);
    assert!(text.contains("- w10 \u{201c}Refactor auth\u{201d} (Codex, Icebow, branch icebow/w10, 2m)"), "{text}");
    assert!(
        text.contains(
            "  Recent (Icebow):\n  - w11 \u{201c}Ship checks\u{201d} (Codex, 3 files, PR #401 CI failed: clippy): Opened PR."
        ),
        "{text}"
    );
    assert!(text.contains("- w12 \u{201c}Fix lint\u{201d} (Codex, 1 file, PR #42 open)"), "{text}");
    assert!(text.contains("- w13 \u{201c}Other repo\u{201d} (retrying, Codex, Docs)"), "{text}");

    let filtered_text = listed_with_options(&computers, now, true, false, Some("icebow"));
    assert!(
        filtered_text.contains("- w10 \u{201c}Refactor auth\u{201d} (Codex, branch icebow/w10, 2m)"),
        "{filtered_text}"
    );
    assert!(
        filtered_text
            .contains("- w11 \u{201c}Ship checks\u{201d} (Codex, 3 files, PR #401 CI failed: clippy): Opened PR."),
        "{filtered_text}"
    );
    assert!(!filtered_text.contains("w13"), "non-matching project session must be hidden: {filtered_text}");
    assert!(!filtered_text.contains("Icebow"), "filtered project should not repeat on every session: {filtered_text}");

    // Filtering to another project hides non-matching sessions while preserving true active load.
    let by_path_text = listed_with_options(&computers, now, true, false, Some("/code/acme/docs/"));
    assert!(by_path_text.contains("Mac (here) [1 active], macOS"), "{by_path_text}");
    assert!(by_path_text.contains("- w13 \u{201c}Other repo\u{201d} (retrying, Codex)"), "{by_path_text}");
    assert!(!by_path_text.contains("w10"), "{by_path_text}");
    assert!(!by_path_text.contains("Docs"), "{by_path_text}");
}

#[test]
fn list_computers_compacts_running_only_shared_project_own_branch_and_ac_power() {
    let now = 1_700_003_600_000_u64;
    let make_running = |id: &str, title: &str, agent: &str, files: u32, mins: u64, says: &str| SessionSummary {
        id: SessionId(id.into()),
        title: title.into(),
        asked: None,
        projects: vec!["Icebow".into()],
        project_paths: vec!["/code/Icebow".into()],
        state: SessionState::Running,
        says: says.into(),
        updated_ms: now,
        settled: false,
        next: None,
        request: None,
        changes: Some(icebow_proto::Changes { files, turn: 1, projects: vec!["Icebow".into()] }),
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: agent.into(),
        agents: Vec::new(),
        since_ms: now - mins * 60_000,
        turns: 1,
        archived: false,
        created_ms: 0,
        tasks: Vec::new(),
        ci: None,
        forks: false,
        worktree_branch: Some(id.into()),
        claims: Vec::new(),
        links: Vec::new(),
        plugin_links: Vec::new(),
        moving: None,
        pr_watch: None,
        paused: None,
        from: None,
        role: None,
        team: None,
        pinned: false,
        context_usage: None,
        draft: None,
        recovery: None,
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
        schedule: None,
    };
    let mut s_waiting = make_running("w-9cznst", "Optimize CPU", "Antigravity", 32, 52, "Edit src/perf_bench.rs");
    s_waiting.state = SessionState::Waiting;
    s_waiting.worktree_branch = None;
    let mut s_multi = make_running("w-w9aza5", "TV remote UX", "Claude Code", 64, 5, "Rerun test");
    s_multi.projects = vec!["Icebow".into(), "Docs".into()];
    s_multi.project_paths = vec!["/code/Icebow".into(), "/code/Docs".into()];

    let mac = Described {
        name: "RockyMac".into(),
        here: true,
        system: "macOS".into(),
        machine: icebow_proto::MachineInfo {
            os_version: "macOS 27.3.1".into(),
            arch: "arm64".into(),
            cpu: "Apple M1 Pro".into(),
            cores: 10,
            memory_mb: 16_384,
            capabilities: vec!["android-emu".into(), "docker".into(), "ios-sim".into(), "metal".into()],
            ..icebow_proto::MachineInfo::default()
        },
        resources: Some(icebow_proto::MachineResources {
            sampled_ms: now,
            cpu_used_pct: Some(50),
            load_avg_1m_x100: Some(780),
            memory_avail_mb: Some(5_734),
            disk_avail_mb: Some(110_592),
            on_battery: Some(false),
            battery_pct: Some(80),
            ..icebow_proto::MachineResources::default()
        }),
        config: Some(DescribedConfig {
            auto_allow: true,
            keep_awake: icebow_proto::KeepAwake::Always,
            allow_tunnels: true,
            guardian: true,
            plugins: vec!["Discord Channels & Messages".into(), "Linear Issues & Triage".into()],
            ..DescribedConfig::default()
        }),
        rex_hosts: vec![icebow_proto::RexHostStatus {
            id: "rocky".into(),
            label: "rockymac-rex".into(),
            enabled: true,
            state: icebow_proto::RexHostState::Connected,
            client_label: Some("icebow".into()),
            session_count: 1,
            ..Default::default()
        }],
        projects: vec![Project {
            id: ProjectId("p1".into()),
            name: "Frontend".into(),
            path: "/code/web".into(),
            repository: true,
            branch: None,
            github: false,
            github_repo: None,
            forge: None,
            forge_host: None,
            forge_repo: None,
            added_ms: 0,
            logo: None,
            managed: false,
        }],
        sessions: vec![
            make_running("w-cz001g", "Plugin schedules", "Claude Code", 148, 25, "Read failing test"),
            s_waiting,
        ],
        ..Described::default()
    };

    let running = listed_with_options(std::slice::from_ref(&mac), now, true, true, None);
    assert_eq!(
        running,
        "RockyMac (here) [2 active]\n  Resources: CPU 50% (load 7.8/10) \u{b7} RAM 5.6/16 GB free \u{b7} Disk 108 \
         GB free\n  Running (Icebow):\n  - w-cz001g \u{201c}Plugin schedules\u{201d} (Claude Code, worktree, 148 \
         files, 25m): Read failing test\n  - w-9cznst \u{201c}Optimize CPU\u{201d} (needs person, Antigravity, 32 \
         files, 52m): Edit src/perf_bench.rs"
    );

    // Filtering by project omits the filtered project and marks additional projects with `+`.
    let mut with_multi = mac.clone();
    with_multi.sessions.push(s_multi);
    let filtered = listed_with_options(&[with_multi], now, true, true, Some("Icebow"));
    assert!(filtered.contains("  Running:\n"), "{filtered}");
    assert!(
        filtered.contains("- w-cz001g \u{201c}Plugin schedules\u{201d} (Claude Code, worktree, 148 files, 25m):"),
        "{filtered}"
    );
    assert!(
        filtered.contains("- w-w9aza5 \u{201c}TV remote UX\u{201d} (Claude Code, +Docs, worktree, 64 files, 5m):"),
        "{filtered}"
    );
    assert!(!filtered.contains("Icebow"), "{filtered}");

    // Non-matching project display name stays visible alongside its path in full mode.
    let full = listed_with_options(&[mac], now, true, false, None);
    assert!(full.contains("  Projects: Frontend: /code/web"), "{full}");
    assert!(!full.contains("Config:"), "nothing limits agents there: {full}");
    assert!(!full.contains("AC (80%)"), "{full}");
    assert!(!full.contains("Inspect full model lists"), "{full}");
}

fn session(given: Value) -> SessionSummary {
    let mut all = json!({
        "id": "w-main", "title": "Simulator viewer", "projects": ["Icebow"], "state": "done", "updated_ms": 1,
        "says": "", "settled": false, "agent": "Claude Code",
    });
    all.as_object_mut().unwrap().extend(given.as_object().unwrap().clone());
    serde_json::from_value(all).unwrap()
}

fn sidecar(id: &str, of: &str, given: Value) -> SessionSummary {
    let mut all = json!({
        "id": id, "title": "agy (@agy)", "agent": "agy", "says": "Found 7 issues.",
        "role": { "agent_id": "agy", "handle": "agy", "label": "agy", "parent": of },
    });
    all.as_object_mut().unwrap().extend(given.as_object().unwrap().clone());
    session(all)
}

fn pull(number: u64, state: &str) -> Value {
    json!({
        "kind": "pull_request", "number": number, "state": state,
        "url": format!("https://github.com/acme/icebow/pull/{number}"),
    })
}

fn rows(sessions: Vec<SessionSummary>) -> Vec<String> {
    let mac = Described { name: "Mac".into(), here: true, sessions, ..Described::default() };
    let text = listed_with_options(&[mac], 1_000, true, false, None);
    text.lines()
        .skip_while(|line| !line.starts_with("  Running") && !line.starts_with("  Recent"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn list_computers_tells_merged_work_in_one_row_with_the_sidecars_that_helped() {
    let told = rows(vec![
        session(json!({ "id": "w-1", "says": "The pull request is open.", "links": [pull(845, "merged")] })),
        sidecar("w-2", "w-1", json!({})),
        sidecar("w-3", "w-1", json!({ "title": "Claude Code (@agy)", "agent": "Claude Code" })),
        session(json!({ "id": "w-4", "title": "Rex filter", "says": "Opened it.", "links": [pull(846, "open")] })),
        sidecar("w-5", "w-4", json!({})),
    ]);
    assert_eq!(
        told,
        [
            "  Recent (Icebow):",
            "  - w-1 \u{201c}Simulator viewer\u{201d} (Claude Code, PR #845 merged; agy: w-2; Claude Code: w-3)",
            "  - w-4 \u{201c}Rex filter\u{201d} (Claude Code, PR #846 open): Opened it.",
            "  - w-5 agy for w-4: Found 7 issues.",
        ]
    );
}

#[test]
fn list_computers_keeps_what_a_merged_session_says_while_it_is_not_over() {
    let says_still = |given: Value| {
        let mut all = json!({ "id": "w-1", "says": "Look at this.", "links": [pull(845, "merged")] });
        all.as_object_mut().unwrap().extend(given.as_object().unwrap().clone());
        let told = rows(vec![session(all), sidecar("w-2", "w-1", json!({}))]);
        told.iter().any(|row| row.ends_with(": Look at this."))
            && told.iter().any(|row| row.contains("w-2 agy for w-1"))
    };
    assert!(!says_still(json!({})));
    assert!(says_still(json!({ "state": "stopped" })));
    assert!(says_still(json!({ "state": "running" })));
    assert!(says_still(json!({ "links": [pull(845, "merged"), pull(850, "open")] })));
    // Work since the merge, whether changed, pushed or still under way.
    assert!(says_still(json!({ "git_work": { "dirty": true } })));
    assert!(says_still(json!({ "git_work": { "unpushed": true } })));
    assert!(says_still(json!({ "tasks": [{ "id": "t", "name": "Build", "state": "running" }] })));
    assert!(!says_still(json!({ "tasks": [{ "id": "t", "name": "Build", "state": "completed" }] })));
    assert!(says_still(json!({ "held": [{ "id": "h", "text": "And the docs" }] })));
    let ci = |state: &str, number: u64| {
        json!({ "state": state, "branch": "b", "commit": "c", "url": "", "since_ms": 1,
                "pr": { "number": number, "url": format!("https://github.com/acme/icebow/pull/{number}") } })
    };
    assert!(says_still(json!({ "ci": ci("running", 850) })));
    assert!(says_still(json!({ "ci": ci("pr_offered", 850) })));
    // Its checks know of the merge before its link does.
    assert!(!says_still(json!({ "ci": ci("merged", 845), "links": [pull(845, "open")] })));
    assert!(!says_still(json!({ "ci": ci("merged", 845), "links": [] })));

    // A sidecar that stopped, or that runs for a session elsewhere, is not lost in another's row.
    let told = rows(vec![
        session(json!({ "id": "w-1", "links": [pull(845, "merged")] })),
        sidecar("w-2", "w-1", json!({ "state": "stopped", "says": "Out of quota." })),
        sidecar("w-3", "w-9", json!({ "title": "Second look" })),
    ]);
    assert_eq!(
        told[2..],
        [
            "  - w-2 agy for w-1 (stopped): Out of quota.",
            "  - w-3 \u{201c}Second look\u{201d} (agy for w-9): Found 7 issues."
        ]
    );
}

#[test]
fn list_computers_names_the_project_most_sessions_are_in_once() {
    let told = rows(vec![
        session(json!({ "id": "w-1" })),
        session(json!({ "id": "w-2" })),
        session(json!({ "id": "w-3" })),
        session(json!({ "id": "w-4", "projects": [] })),
        session(json!({ "id": "w-5", "projects": ["Docs"] })),
    ]);
    assert_eq!(told[0], "  Recent (Icebow):");
    assert!(told[1].ends_with("(Claude Code)"), "{told:?}");
    assert!(told[4].ends_with("(Claude Code, no project)"), "{told:?}");
    assert!(told[5].ends_with("(Claude Code, Docs)"), "{told:?}");

    let split = rows(vec![session(json!({ "id": "w-1" })), session(json!({ "id": "w-2", "projects": ["Docs"] }))]);
    assert_eq!(split[0], "  Recent:");
    assert!(split[1].ends_with("(Claude Code, Icebow)"), "{split:?}");
}

#[test]
fn list_computers_drops_the_address_only_of_the_pull_request_the_row_names() {
    let says = |says: &str| {
        let told = rows(vec![session(json!({ "says": says, "links": [pull(84, "open"), pull(90, "open")] }))]);
        told[1].split_once("PR #84 open): ").unwrap().1.to_owned()
    };
    let pulls = "https://github.com/acme/icebow/pull";
    assert_eq!(says(&format!("Open: [#84, Fix [x] rows]({pulls}/84). Done.")), "Open: #84, Fix [x] rows. Done.");
    assert_eq!(says(&format!("See [its files]({pulls}/84/files).")), "See its files.");
    for kept in [
        format!("Follows [#845]({pulls}/845)."),
        format!("Then [a second one]({pulls}/90)."),
        "The [suite](https://github.com/acme/icebow/actions/runs/5) runs.".to_owned(),
        format!("Cut short: [#84]({pulls}/8\u{2026}"),
    ] {
        assert_eq!(says(&kept), kept);
    }
}

#[test]
fn list_computers_puts_the_agents_only_the_person_can_start_on_their_own_line() {
    let agent = |name: &str, team_access| DescribedAgent {
        id: name.to_lowercase(),
        name: name.into(),
        team_access,
        ..serde_json::from_value(json!({ "id": "", "name": "" })).unwrap()
    };
    let (allowed, ask, manual) = (
        icebow_proto::AgentTeamAccess::Allowed,
        icebow_proto::AgentTeamAccess::Ask,
        icebow_proto::AgentTeamAccess::ManualOnly,
    );
    let mac = Described {
        name: "Mac".into(),
        here: true,
        agent_details: vec![agent("Codex", manual), agent("Claude", allowed), agent("agy", ask), agent("Grok", manual)],
        ..Described::default()
    };
    let text = listed(&[mac]);
    assert!(text.contains("  Agents: Claude, agy (asks first)\n  Manual only: Codex, Grok"), "{text}");
}

#[test]
fn load_now_warns_when_this_computer_is_short_of_ram() {
    let machine = icebow_proto::MachineInfo { cores: 20, memory_mb: 16_384, ..Default::default() };
    let tight =
        icebow_proto::MachineResources { cpu_used_pct: Some(40), memory_avail_mb: Some(1_536), ..Default::default() };
    let told = super::format::load_now(&machine, Some(&tight)).unwrap();
    assert!(told.starts_with("This computer now: CPU 40%"), "{told}");
    assert!(told.contains("short of resources (low RAM (1.5 GB free)): hold off on heavy builds"), "{told}");

    let roomy = icebow_proto::MachineResources { memory_avail_mb: Some(12_288), ..Default::default() };
    let told = super::format::load_now(&machine, Some(&roomy)).unwrap();
    assert!(!told.contains("short of resources"), "{told}");
    assert_eq!(super::format::load_now(&machine, None), None);
}

#[test]
fn consult_schema_advertises_auto_return_report_option_and_wire_default() {
    let consult_schema = tools().as_array().unwrap().iter().find(|t| t["name"] == CONSULT).unwrap().clone();
    assert_eq!(consult_schema["inputSchema"]["properties"]["report"]["type"], "boolean");
    assert!(consult_schema["description"].as_str().unwrap_or_default().contains("automatically"), "{consult_schema}");

    let default_req = icebow_proto::ConsultSidecar::default();
    assert!(!default_req.report);
    let default_wire = serde_json::to_value(&default_req).unwrap();
    assert!(default_wire.get("report").is_none(), "false default should stay omitted on wire: {default_wire}");

    let agent_req = icebow_proto::ConsultSidecar { report: true, ..icebow_proto::ConsultSidecar::default() };
    let agent_wire = serde_json::to_value(&agent_req).unwrap();
    assert_eq!(agent_wire["report"], true);
    let decoded: icebow_proto::ConsultSidecar = serde_json::from_value(agent_wire).unwrap();
    assert!(decoded.report);
}

#[test]
fn an_agent_that_reads_a_long_board_is_given_the_posts_that_fit_each_whole() {
    let body = "a\n".repeat(8 * 1024);
    let read = |count: u64, since_post| {
        let posts: Vec<Value> = (1..=count).map(|seq| json!({ "seq": seq, "body": body })).collect();
        let mut answer = json!({ "team": { "posts": posts, "newest_post": count }, "live_count": 1 });
        dispatch::leave_posts_at_once(&mut answer, since_post);
        let left = answer["team"]["posts"].as_array().unwrap();
        assert!(left.iter().all(|post| post["body"] == body));
        (left.first().unwrap()["seq"].as_u64().unwrap(), left.last().unwrap()["seq"].as_u64().unwrap())
    };
    assert_eq!(read(3, None), (1, 3));
    assert_eq!(read(20, None), (16, 20));
    assert_eq!(read(20, Some(0)), (1, 5));
}
