mod plugin_mcp;

use std::{
    io::{BufRead, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use alton_proto::{
    CANVAS_PRODUCER_AGENT, Call, CanvasFocus, CanvasPatch, Chosen, Described, DescribedAgent, DescribedConfig, Errand,
    ErrandState, GitHubApproval, GitHubKind, GitHubLink, JobShell, JobSummary, MergeMethod, PreviewActKind,
    PreviewCommand, PreviewFocus, RemoteJob, ReviewVerdict, RoleAccess, RoleAgentChoice, RoleConfigAction,
    RoleConfigProposal, RoleContextMode, RoleHook, RoleHookEvent, RoleHookMode, RoleOptionChoice, SessionId,
    SessionState, SessionSummary, Shell, TerminalId, normalize_loopback_url,
};
use serde_json::{Value, json};

pub(crate) use plugin_mcp::sync_plugin_tool_policies;

pub(super) const SERVER: &str = "alton";
pub(super) const DISABLED_TOOLS_ENV: &str = "ALTON_DISABLED_TOOLS";

const LIST: &str = "list_computers";
const LIST_AGENTS: &str = "list_agents";
const START: &str = "start_session";
const MESSAGE: &str = "message_session";
const WAIT: &str = "wait_for_session";
const RUN_ON_COMPUTER: &str = "run_on_computer";
const REMOTE_JOB: &str = "remote_job";
const CLAIM: &str = "claim";
const RELEASE: &str = "release_claim";
const ALLOW: &str = "ask_to_allow";
const DRAW: &str = "draw";
const CANVAS_OPEN: &str = "canvas_open";
const CANVAS_UPDATE: &str = "canvas_update";
const CANVAS_READ: &str = "canvas_read";
const PREVIEW_OPEN: &str = "preview_open";
const PREVIEW_INSPECT: &str = "preview_inspect";
const PREVIEW_CONSOLE: &str = "preview_console";
const PREVIEW_ACT: &str = "preview_act";
const LINK_GITHUB: &str = "link_github_item";
const WATCH_PR: &str = "watch_pull_request";
const CI_LOGS: &str = "read_ci_logs";
const GH_APPROVAL: &str = "request_github_approval";
const LIST_TERMINALS: &str = "list_terminals";
const READ_TERMINAL: &str = "read_terminal";
const START_DEV_SERVER: &str = "start_dev_server";
const STOP_DEV_SERVER: &str = "stop_dev_server";
const LIST_ROLES: &str = "list_roles";
const READ_ROLE_RESULT: &str = "read_role_result";
const LIST_ROLE_CONFIGS: &str = "list_role_configs";
const CONFIGURE_ROLE: &str = "configure_role";
const PROPOSE_PLUGIN: &str = plugin_mcp::PROPOSE_PLUGIN;

pub(crate) const GITHUB_TOOLS: &[&str] = &[LINK_GITHUB, WATCH_PR, CI_LOGS, GH_APPROVAL];
pub(crate) const REMOTE_JOB_TOOLS: &[&str] = &[RUN_ON_COMPUTER, REMOTE_JOB];

const MCP: &str = "2025-06-18";

const BUSY: [(&str, &str); 31] = [
    (LIST, "Looking at your computers\u{2026}"),
    (LIST_AGENTS, "Checking available models\u{2026}"),
    (START, "Working in another session\u{2026}"),
    (MESSAGE, "Talking to another session\u{2026}"),
    (WAIT, "Waiting for another session\u{2026}"),
    (RUN_ON_COMPUTER, "Running a command on another computer\u{2026}"),
    (REMOTE_JOB, "Managing remote command\u{2026}"),
    (CLAIM, "Claiming it\u{2026}"),
    (RELEASE, "Letting it go\u{2026}"),
    (ALLOW, "Asking you to allow it\u{2026}"),
    (DRAW, "Drawing\u{2026}"),
    (CANVAS_OPEN, "Opening canvas\u{2026}"),
    (CANVAS_UPDATE, "Updating canvas\u{2026}"),
    (CANVAS_READ, "Reading canvas\u{2026}"),
    (PREVIEW_OPEN, "Opening live dev preview\u{2026}"),
    (PREVIEW_INSPECT, "Inspecting preview DOM\u{2026}"),
    (PREVIEW_CONSOLE, "Reading preview console\u{2026}"),
    (PREVIEW_ACT, "Interacting with preview\u{2026}"),
    (LINK_GITHUB, "Linking GitHub item\u{2026}"),
    (WATCH_PR, "Updating PR watch\u{2026}"),
    (CI_LOGS, "Reading CI logs\u{2026}"),
    (GH_APPROVAL, "Asking for GitHub approval\u{2026}"),
    (LIST_TERMINALS, "Looking at your terminals\u{2026}"),
    (READ_TERMINAL, "Reading terminal output\u{2026}"),
    (START_DEV_SERVER, "Starting dev server\u{2026}"),
    (STOP_DEV_SERVER, "Stopping dev server\u{2026}"),
    (LIST_ROLES, "Checking right-side roles\u{2026}"),
    (READ_ROLE_RESULT, "Reading role result\u{2026}"),
    (LIST_ROLE_CONFIGS, "Reading role configurations\u{2026}"),
    (CONFIGURE_ROLE, "Asking to configure a role\u{2026}"),
    (PROPOSE_PLUGIN, plugin_mcp::PROPOSE_PLUGIN_BUSY),
];

fn busy(tool: &str) -> Option<&'static str> {
    plugin_mcp::busy_for(tool).or_else(|| BUSY.iter().find(|(name, _)| *name == tool).map(|(_, busy)| *busy))
}

fn auto_allow_lookup(tool: &str) -> Option<&'static str> {
    plugin_mcp::auto_allow_for(tool).or_else(|| BUSY.iter().find(|(name, _)| *name == tool).map(|(_, busy)| *busy))
}

fn read_only_busy(tool: &str) -> Option<&'static str> {
    if let Some(found) = plugin_mcp::read_only_for(tool) {
        return Some(found);
    }
    matches!(
        tool,
        LIST | LIST_AGENTS
            | CI_LOGS
            | LIST_ROLES
            | READ_ROLE_RESULT
            | LIST_ROLE_CONFIGS
            | CANVAS_READ
            | PREVIEW_INSPECT
            | PREVIEW_CONSOLE
            | DRAW
    )
    .then(|| busy(tool))
    .flatten()
}

fn named_with(name: &str, require_mcp: bool, lookup: fn(&str) -> Option<&'static str>) -> Option<&'static str> {
    let name = name.trim();
    let mcp = ["mcp__", "mcp.", "mcp/", "mcp_"].into_iter().find_map(|prefix| name.strip_prefix(prefix));
    let (served, has_mcp) = match mcp {
        Some(served) => (served, true),
        None if require_mcp => return None,
        None => (name, false),
    };
    let rest = served.strip_prefix(SERVER)?;
    let gaps: &[&str] = if has_mcp { &["__", ".", "/", ": ", "_"] } else { &["__", ".", "/", ": "] };
    lookup(gaps.iter().find_map(|gap| rest.strip_prefix(gap))?)
}

fn mcp_pair(pair: &Value) -> Option<(&str, &str)> {
    let server =
        ["server", "ServerName", "serverName", "server_name"].into_iter().find_map(|key| pair[key].as_str())?;
    let tool = ["tool", "ToolName", "toolName", "tool_name"].into_iter().find_map(|key| pair[key].as_str())?;
    Some((server, tool))
}

fn from_mcp_pair(pair: &Value, lookup: fn(&str) -> Option<&'static str>) -> Option<&'static str> {
    let (server, tool) = mcp_pair(pair)?;
    (server == SERVER).then(|| lookup(tool)).flatten()
}

fn mcp_tool_title_matches(title: Option<&str>, tool: &str) -> bool {
    title.and_then(|title| title.trim().strip_prefix("MCP Tool ")).map(str::trim) == Some(tool)
}

fn own_inner(call: &Value, strict: bool, lookup: fn(&str) -> Option<&'static str>) -> Option<&'static str> {
    if let Some(found) = from_mcp_pair(&call["_meta"]["jetbrains"]["air"]["mcp"], lookup) {
        return Some(found);
    }
    let is_mcp = call["_meta"]["is_mcp_tool_call"] == true;
    let explicit = [call["name"].as_str(), call["_meta"]["claudeCode"]["toolName"].as_str()];
    let has_explicit = explicit.iter().any(Option::is_some);
    let from_input = || from_mcp_pair(&call["rawInput"], lookup).or_else(|| from_mcp_pair(&call["args"], lookup));
    if explicit.into_iter().flatten().any(|name| name == "call_mcp_tool") {
        return from_input();
    }
    if (is_mcp || (!strict && !has_explicit))
        && let Some(found) = from_input()
    {
        return Some(found);
    }
    if !has_explicit
        && call["kind"].as_str() != Some("execute")
        && let Some((server, tool)) = mcp_pair(&call["rawInput"]).or_else(|| mcp_pair(&call["args"]))
        && server == SERVER
        && mcp_tool_title_matches(call["title"].as_str(), tool)
    {
        return lookup(tool);
    }
    if has_explicit {
        return explicit.into_iter().flatten().find_map(|name| named_with(name, false, lookup));
    }
    let require_mcp = strict || (call["kind"].as_str() == Some("execute") && !is_mcp);
    call["title"].as_str().and_then(|title| named_with(title, require_mcp, lookup))
}

pub(super) fn own(call: &Value) -> Option<&'static str> {
    own_inner(call, false, busy)
}

fn collect_tool_input_objects<'a>(call: &'a Value, parsed_strings: &'a mut Vec<Value>) -> Vec<&'a Value> {
    let top = [&call["rawInput"], &call["args"], &call["arguments"], &call["input"]];
    for candidate in top {
        if let Some(s) = candidate.as_str()
            && let Ok(val) = serde_json::from_str::<Value>(s)
        {
            parsed_strings.push(val);
        }
        for key in ["arguments", "Arguments"] {
            if let Some(s) = candidate[key].as_str()
                && let Ok(val) = serde_json::from_str::<Value>(s)
            {
                parsed_strings.push(val);
            }
        }
    }
    let mut out = Vec::new();
    for candidate in [
        &call["rawInput"],
        &call["rawInput"]["arguments"],
        &call["rawInput"]["Arguments"],
        &call["args"],
        &call["args"]["arguments"],
        &call["args"]["Arguments"],
        &call["arguments"],
        &call["arguments"]["arguments"],
        &call["arguments"]["Arguments"],
        &call["input"],
        &call["input"]["arguments"],
        &call["input"]["Arguments"],
    ] {
        if candidate.is_object() {
            out.push(candidate);
        }
    }
    for val in parsed_strings.iter() {
        if val.is_object() {
            out.push(val);
        }
        for key in ["arguments", "Arguments"] {
            if val[key].is_object() {
                out.push(&val[key]);
            }
        }
    }
    out
}

fn is_preview_eval_call(call: &Value) -> bool {
    let mut parsed = Vec::new();
    let checks = collect_tool_input_objects(call, &mut parsed);
    checks.into_iter().any(|input| {
        input["action"].as_str().is_some_and(|a| a.eq_ignore_ascii_case("eval"))
            || input["script"].as_str().is_some_and(|s| !s.trim().is_empty())
    })
}

fn is_safe_preview_act_call(call: &Value) -> bool {
    if is_preview_eval_call(call) {
        return false;
    }
    let mut parsed = Vec::new();
    let checks = collect_tool_input_objects(call, &mut parsed);
    checks.into_iter().any(|input| {
        input["action"].as_str().is_some_and(|a| {
            matches!(a.to_ascii_lowercase().as_str(), "click" | "fill" | "select" | "scroll" | "press" | "reload")
        })
    })
}

/// True when `call` targets Alton's `preview_act` MCP tool and is either `eval` or lacks a
/// verified safe non-`eval` action (so it must be hard-gated and never auto-approved).
pub(super) fn is_gated_preview_act_call(call: &Value) -> bool {
    own_inner(call, false, busy) == busy(PREVIEW_ACT) && !is_safe_preview_act_call(call)
}

pub(super) fn auto_allow(call: &Value) -> Option<&'static str> {
    let found = own_inner(call, true, auto_allow_lookup)?;
    if found == busy(PREVIEW_ACT).unwrap_or_default() && !is_safe_preview_act_call(call) {
        return None;
    }
    Some(found)
}

pub(super) fn auto_allow_read_only(call: &Value) -> Option<&'static str> {
    own_inner(call, true, read_only_busy)
}

const CALL_IDS: [&str; 1] = ["claudecode/toolUseId"];

fn call_id(meta: &Value) -> Option<String> {
    CALL_IDS.iter().find_map(|key| meta[*key].as_str()).map(str::to_owned)
}

struct Telling<'a> {
    home: &'a Path,
    session: &'a SessionId,
    call: Option<String>,
}

impl<'a> Telling<'a> {
    fn busy(home: &'a Path, session: &'a SessionId, tool: &str, call: Option<String>) -> Option<Self> {
        let telling = Self { home, session, call };
        telling.tell(Some(busy(tool)?));
        Some(telling)
    }

    fn tell(&self, text: Option<&str>) {
        let call = Call::Busy { session: self.session.clone(), text: text.map(str::to_owned), call: self.call.clone() };
        drop(alton_client::ask_once(self.home, call));
    }
}

impl Drop for Telling<'_> {
    fn drop(&mut self) {
        self.tell(None);
    }
}

fn tools() -> Value {
    let seconds = json!({
        "type": "integer",
        "description": "Max wait in seconds (default 50, max 600); keep under your tool timeout."
    });
    let computer = json!({
        "type": "string",
        "description": "Computer name from list_computers; omit for this computer."
    });
    let mut list = match json!([
        {
            "name": LIST,
            "description": "Lists this computer and paired computers: status/load, OS/arch/hardware specs, capabilities, \
                            notes, operational config (auto-allow, keep-awake, tunnels, roles, plugins), enabled agents \
                            (default model, quota), running tasks (active sessions, remote jobs, claims), projects, and \
                            recent sessions. Pass `computer` for a fast single-computer check or `running_only: true` \
                            to inspect active work only. Call list_agents for full models/options.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "computer": {
                        "type": "string",
                        "description": "Computer name (or \"here\") to inspect just one computer; omit for all."
                    },
                    "running_only": {
                        "type": "boolean",
                        "description": "Return only status/config, running sessions, active remote jobs, and claims (omits projects and finished sessions)."
                    }
                }
            }
        },
        {
            "name": LIST_AGENTS,
            "description": "Lists enabled agents with cached models, effort/mode options, sign-in state, and quota \
                            pools. Call before start_session to pick a specific model or effort.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "computer": computer,
                    "agent": {
                        "type": "string",
                        "description": "Provider name or ID (e.g. \"Claude Code\", \"codex\"); omit for all."
                    },
                    "refresh": {
                        "type": "boolean",
                        "description": "Probe providers to refresh cached catalogs (default false)."
                    }
                }
            }
        },
        {
            "name": START,
            "description": "Starts a new session with its own agent (on another computer, in other folders, or with \
                            another agent/model). Include full context—the new agent sees none of this chat—and ask \
                            it to hand over any needed files. May prompt the person. Returns the reply, or an errand \
                            id for wait_for_session after `seconds`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "request": { "type": "string", "description": "Full task instructions." },
                    "computer": computer,
                    "folders": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Absolute paths on that computer (first is working dir); omit for the shared no-project folder."
                    },
                    "agent": {
                        "type": "string",
                        "description": "Provider name/ID from list_agents; omit for default."
                    },
                    "model": {
                        "type": "string",
                        "description": "Model ID/name from list_agents (e.g. \"claude-sonnet-4-6\"); omit for default."
                    },
                    "effort": {
                        "type": "string",
                        "description": "Reasoning/effort level from list_agents (e.g. \"low\", \"medium\", \"high\")."
                    },
                    "options": {
                        "type": "object",
                        "additionalProperties": { "type": "string" },
                        "description": "Extra provider option ID->value map from list_agents."
                    },
                    "seconds": seconds
                },
                "required": ["request"]
            }
        },
        {
            "name": MESSAGE,
            "description": "Sends a message to an existing session (steers immediately if running, else starts its \
                            next turn). May prompt the person. Returns the reply, or an errand id for \
                            wait_for_session after `seconds`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session": { "type": "string", "description": "Session id from list_computers." },
                    "message": { "type": "string", "description": "Message text." },
                    "computer": computer,
                    "seconds": seconds
                },
                "required": ["session", "message"]
            }
        },
        {
            "name": CLAIM,
            "description": "Claims an exclusive local resource (screen, simulator, shared build folder, branch push) \
                            right before use. Waits if held, or returns holder after `seconds`. Auto-releases on turn \
                            end; call release_claim immediately after short steps (never hold screen/simulator claims \
                            while building or preparing).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "what": {
                        "type": "string",
                        "description": "Plain resource name (case/spacing ignored), e.g. \"iOS simulator\", \"the screen\", \"pushing main in Alton\"."
                    },
                    "why": {
                        "type": "string",
                        "description": "Short reason shown to waiting sessions and the person."
                    },
                    "seconds": seconds
                },
                "required": ["what", "why"]
            }
        },
        {
            "name": RELEASE,
            "description": "Releases a claimed resource immediately after use so waiting sessions proceed.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "what": {
                        "type": "string",
                        "description": "Claimed resource; omit to release all."
                    }
                }
            }
        },
        {
            "name": ALLOW,
            "description": "Prompts the person in Alton (opening System Settings if approved) when the OS denies \
                            screen, accessibility, or protected-file access.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "permission": { "type": "string", "enum": ["screen", "accessibility", "files"] },
                    "why": { "type": "string", "description": "One-sentence reason." },
                    "seconds": seconds
                },
                "required": ["permission"]
            }
        },
        {
            "name": DRAW,
            "description": "Renders an inline SVG diagram in the reply (prefer over Mermaid beyond simple \
                            flowcharts; also summarize in prose). Supply one self-contained <svg> with viewBox (no \
                            width/height, ~640px column), currentColor for strokes/text (light+dark safe), soft \
                            fills, and no scripts, links, or external images.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Short caption." },
                    "svg": { "type": "string", "description": "Complete <svg> document." }
                },
                "required": ["title", "svg"]
            }
        },
        {
            "name": CANVAS_OPEN,
            "description": "Opens or replaces an offline interactive HTML canvas in Right Stage (use `draw` for \
                            static SVG). CSP blocks external requests/CDNs—inline all HTML/CSS/JS. Style with Alton \
                            CSS vars (`--alton-bg`, `--alton-fg`, `--alton-card`, `--alton-muted`, `--alton-muted-fg`, \
                            `--alton-accent`, `--alton-accent-fg`, `--alton-border`). Bridge: `window.alton.state`, \
                            `onState(fn)`, `setState(patch)` (persists silently), `emit(\"send\", msg)` (replies in chat).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Lowercase slug (a-z, 0-9, -, _), e.g. `pricing-calc`."
                    },
                    "title": { "type": "string", "description": "Title shown in Stage." },
                    "html": { "type": "string", "description": "Self-contained offline HTML document." },
                    "state": { "description": "Initial JSON for `window.alton.state`." },
                    "focus": {
                        "type": "string",
                        "enum": ["auto", "passive"],
                        "description": "Auto-open Stage (`auto`, default) or stay `passive`."
                    }
                },
                "required": ["id", "title", "html"]
            }
        },
        {
            "name": CANVAS_UPDATE,
            "description": "Updates an existing canvas: `state` pushes JSON via `window.alton.onState` without \
                            reload; `patches` or `html` updates markup.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Canvas slug." },
                    "title": { "type": "string", "description": "New title." },
                    "html": { "type": "string", "description": "Full replacement HTML." },
                    "patches": {
                        "type": "array",
                        "description": "Ordered `{ find, replace }` HTML edits.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "find": { "type": "string" },
                                "replace": { "type": "string" }
                            },
                            "required": ["find", "replace"]
                        }
                    },
                    "state": { "description": "JSON merge-patch for `window.alton.state`." }
                },
                "required": ["id"]
            }
        },
        {
            "name": CANVAS_READ,
            "description": "Reads a canvas's revision, JSON state, and recent user events.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Canvas slug." },
                    "include_html": {
                        "type": "boolean",
                        "description": "Include full HTML (default false)."
                    }
                },
                "required": ["id"]
            }
        },
        {
            "name": PREVIEW_OPEN,
            "description": "Opens a live loopback dev server URL (`http://localhost:<port>...`, port 1024+) \
                            in Alton's Right Stage Preview WebView and waits for initial load. Use for \
                            visual dev previews and interactive DOM inspection alongside the user.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "Loopback HTTP URL on port 1024+, e.g. `http://localhost:5173`."
                    },
                    "focus": {
                        "type": "string",
                        "enum": ["auto", "passive"],
                        "description": "Auto-open Right Stage (`auto`, default) or stay `passive`."
                    }
                },
                "required": ["url"]
            }
        },
        {
            "name": PREVIEW_INSPECT,
            "description": "Inspects the live Right Stage dev preview DOM: returns URL, title, viewport, \
                            any user-picked element, and either a compact interactive DOM tree with `@e1` refs \
                            or deep details (outerHTML, computed styles, framework component) for a single \
                            `selector` / `@eN` ref.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "selector": {
                        "type": "string",
                        "description": "Optional CSS selector or `@eN` ref from a prior snapshot to inspect in detail."
                    },
                    "max_depth": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 12,
                        "description": "Maximum tree depth for DOM snapshots (default 6)."
                    },
                    "include_styles": {
                        "type": "boolean",
                        "description": "Include computed layout/typography/color styles for a targeted selector (default true when selector is set)."
                    }
                }
            }
        },
        {
            "name": PREVIEW_CONSOLE,
            "description": "Reads buffered console logs, uncaught runtime exceptions, and failed `fetch`/`XHR` \
                            requests from the live Right Stage dev preview.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "level": {
                        "type": "string",
                        "enum": ["all", "error", "warn", "log", "network"],
                        "description": "Optional filter (default `all`)."
                    },
                    "clear": {
                        "type": "boolean",
                        "description": "Clear the ring buffer after reading (default false)."
                    }
                }
            }
        },
        {
            "name": PREVIEW_ACT,
            "description": "Interacts with the live Right Stage loopback dev preview: `click`, `fill`, `select`, \
                            `scroll`, `press`, `reload`, or targeted `eval` (loopback-only; requires approval). \
                            Targets accept `@eN` refs from `preview_inspect` or CSS selectors.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["click", "fill", "select", "scroll", "press", "reload", "eval"]
                    },
                    "target": {
                        "type": "string",
                        "description": "`@eN` ref or CSS selector (required for click/fill/select; optional for scroll/press)."
                    },
                    "value": {
                        "type": "string",
                        "description": "Text for `fill`, option value for `select`, key name for `press`, or direction/pixels for `scroll`."
                    },
                    "script": {
                        "type": "string",
                        "description": "JavaScript expression/body to evaluate when `action` is `eval`."
                    }
                },
                "required": ["action"]
            }
        },
        {
            "name": WAIT,
            "description": "Waits for an unfinished start_session or message_session errand.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "errand": { "type": "string", "description": "Errand id." },
                    "seconds": seconds
                },
                "required": ["errand"]
            }
        },
        {
            "name": LINK_GITHUB,
            "description": "Links a GitHub PR or issue to this session (shows in Results tray and attaches PR Watch \
                            for PRs). Call as soon as you work on one.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["pull_request", "issue"] },
                    "number": { "type": "integer", "description": "PR or issue number." },
                    "title": { "type": "string", "description": "Title (auto-fetched if omitted)." },
                    "url": { "type": "string", "description": "Web URL (auto-fetched if omitted)." }
                },
                "required": ["kind", "number"]
            }
        },
        {
            "name": WATCH_PR,
            "description": "Starts or stops PR Watch for CI failures, conflicts, review comments, and \
                            merge-readiness. Auto-wakes on merge conflicts; surfaces offer cards for CI/comments \
                            unless `auto_wake: true`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "number": { "type": "integer", "description": "PR number (defaults to linked PR)." },
                    "auto_wake": { "type": "boolean", "description": "Wake session automatically on CI failures and comments." },
                    "stop": { "type": "boolean", "description": "Set true to stop watching (PR stays linked)." }
                }
            }
        },
        {
            "name": CI_LOGS,
            "description": "Reads the tail of failing GitHub Actions logs for this session's PR or pushed commit.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "check": { "type": "string", "description": "Workflow/check name substring." },
                    "tail_lines": { "type": "integer", "description": "Tail line count (default 200, max 2000)." }
                }
            }
        },
        {
            "name": GH_APPROVAL,
            "description": "Requests one-tap user approval in Alton to merge a PR or submit a review (use instead of \
                            `gh pr merge` / `gh pr review --approve`). Refuses if head moved from `expected_head_sha`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["merge", "approve", "request_changes", "comment"] },
                    "number": { "type": "integer", "description": "PR number." },
                    "expected_head_sha": { "type": "string", "description": "Verified head commit SHA." },
                    "method": { "type": "string", "enum": ["squash", "merge", "rebase"], "description": "Merge method (default squash)." },
                    "summary": { "type": "string", "description": "Short summary shown on the approval card." },
                    "body": { "type": "string", "description": "Review comment body." },
                    "seconds": seconds
                },
                "required": ["action", "number", "expected_head_sha"]
            }
        },
        {
            "name": RUN_ON_COMPUTER,
            "description": "Runs a shell command on a paired computer (no agent needed there). Optionally syncs this \
                            repo (HEAD + edits) via git bundle and downloads `artifacts` globs to the received \
                            folder. May prompt unless pre-approved. Returns exit code/output/files, or a job id for \
                            `remote_job` after `seconds`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "computer": computer,
                    "command": { "type": "string", "description": "Shell command to run." },
                    "folder": {
                        "type": "string",
                        "description": "Remote path (with `sync: true`, reuses a warm worktree if it's a git repo)."
                    },
                    "shell": {
                        "type": "string",
                        "enum": ["default", "powershell", "cmd", "sh"],
                        "description": "Remote shell (default: sh on Unix, PowerShell on Windows)."
                    },
                    "sync": {
                        "type": "boolean",
                        "description": "Sync local git repo + edits first (default true)."
                    },
                    "artifacts": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Relative globs to download back (e.g. [\"build/*.dmg\"])."
                    },
                    "timeout_seconds": {
                        "type": "integer",
                        "description": "Hard timeout in seconds (default 1800, max 14400)."
                    },
                    "seconds": seconds
                },
                "required": ["computer", "command"]
            }
        },
        {
            "name": REMOTE_JOB,
            "description": "Waits for or stops a remote command started with `run_on_computer`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "job": { "type": "string", "description": "Job id from `run_on_computer`." },
                    "action": {
                        "type": "string",
                        "enum": ["wait", "stop"],
                        "description": "'wait' (default) waits up to `seconds` for status/output/files; 'stop' kills its process tree."
                    },
                    "seconds": seconds
                },
                "required": ["job"]
            }
        },
        {
            "name": LIST_TERMINALS,
            "description": "Lists open Alton terminals on this computer (id, title, folder, command, session, running/ended).",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": READ_TERMINAL,
            "description": "Reads recent plain-text output (ANSI stripped) from an open Alton terminal.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "terminal": {
                        "type": "string",
                        "description": "Terminal id from `list_terminals`; omit for active/most recent."
                    },
                    "tail_lines": {
                        "type": "integer",
                        "description": "Tail line count (default 200, max 2000)."
                    }
                }
            }
        },
        {
            "name": START_DEV_SERVER,
            "description": "Starts a dev server in a managed Alton terminal (auto-allowed in workspace). Waits for a \
                            loopback port (1024+), `ready_pattern`, or early exit; returns `terminal_id` (use \
                            `read_terminal` for logs), `http://localhost:<port>`, status, `allow_tunnels`, and \
                            output. Reusing `name` replaces the prior server.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "Server command (e.g. \"npm run dev\", \"vite --port 5173\")."
                    },
                    "name": {
                        "type": "string",
                        "description": "Short UI label (e.g. \"web\", \"api\")."
                    },
                    "cwd": {
                        "type": "string",
                        "description": "Working directory inside workspace folders."
                    },
                    "port": {
                        "type": "integer",
                        "minimum": 1024,
                        "maximum": 65535,
                        "description": "Expected loopback port (1024+); auto-detected if omitted."
                    },
                    "ready_pattern": {
                        "type": "string",
                        "description": "Case-insensitive substring signaling readiness."
                    },
                    "wait_seconds": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 60,
                        "description": "Readiness wait in seconds (default 15, max 60)."
                    }
                },
                "required": ["command"]
            }
        },
        {
            "name": STOP_DEV_SERVER,
            "description": "Stops one dev server (by terminal id or name) or all dev servers in this session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "description": "Terminal id (e.g. \"t4\") or server name; omit to stop all."
                    }
                }
            }
        },
        {
            "name": LIST_ROLES,
            "description": "Lists `@role` sidecars bound to this session in Right Stage (provider, status, preview).",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": READ_ROLE_RESULT,
            "description": "Reads the latest output (and optional history) from a right-side `@role` sidecar (e.g. \
                            `reviewer`, `brainstormer`).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "role": {
                        "type": "string",
                        "description": "Role handle without `@`."
                    },
                    "include_history": {
                        "type": "boolean",
                        "description": "Include full thread history (default false)."
                    }
                },
                "required": ["role"]
            }
        }
    ]) {
        Value::Array(items) => items,
        _ => Vec::new(),
    };
    list.extend(role_config_tools());
    Value::Array(list)
}

fn role_config_tools() -> [Value; 3] {
    [
        json!({
            "name": LIST_ROLE_CONFIGS,
            "description": "Lists configured `@role` definitions (roles.json) and enabled agent IDs. Call before `configure_role`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_templates": {
                        "type": "boolean",
                        "description": "Include uninstalled built-in/optional templates (default false)."
                    }
                }
            }
        }),
        json!({
            "name": CONFIGURE_ROLE,
            "description": "Proposes saving or deleting a `@role` in roles.json via a one-tap approval card (omitted \
                            fields stay unchanged on update).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["save", "delete"],
                        "description": "'save' (create/update) or 'delete'."
                    },
                    "handle": {
                        "type": "string",
                        "description": "Role handle without '@' (1-32 chars: a-z, 0-9, -, _; starts with letter; not w12/all/main)."
                    },
                    "label": {
                        "type": "string",
                        "description": "Display label (defaults to capitalized handle on create)."
                    },
                    "agent": {
                        "type": ["string", "null"],
                        "description": "Agent ID from `list_role_configs`, or null/'auto' to pick another agent."
                    },
                    "model": {
                        "type": ["string", "null"],
                        "description": "Optional model value or name for the pinned agent, or null/'default' to follow the provider default."
                    },
                    "effort": {
                        "type": ["string", "null"],
                        "description": "Optional reasoning/effort level for the pinned agent, or null/'default' to follow the provider default."
                    },
                    "access": {
                        "type": "string",
                        "enum": ["read_only", "workspace"],
                        "description": "Permission boundary (default 'read_only')."
                    },
                    "context_mode": {
                        "type": "string",
                        "enum": ["diff_and_goal", "repo_only", "recent_summary"],
                        "description": "Context packed on invoke (default 'diff_and_goal')."
                    },
                    "system_prompt": {
                        "type": "string",
                        "description": "Role instructions."
                    },
                    "default_ask": {
                        "type": "string",
                        "description": "Prompt used on bare `@handle`."
                    },
                    "hooks": {
                        "type": "array",
                        "description": "Lifecycle hook overrides (omitted events stay unchanged, or off on create).",
                        "items": {
                            "type": "object",
                            "properties": {
                                "event": {
                                    "type": "string",
                                    "enum": ["after_turn_with_changes", "on_plan_proposal", "on_ci_fail"]
                                },
                                "mode": {
                                    "type": "string",
                                    "enum": ["off", "offer", "auto"]
                                },
                                "min_changed_lines": {
                                    "type": "integer",
                                    "minimum": 0
                                }
                            },
                            "required": ["event", "mode"]
                        }
                    },
                    "summary": {
                        "type": "string",
                        "description": "One-sentence summary shown on the approval card."
                    },
                    "seconds": {
                        "type": "integer",
                        "description": "Max wait in seconds (default 50, max 600)."
                    }
                },
                "required": ["action", "handle"]
            }
        }),
        plugin_mcp::propose_plugin_schema(),
    ]
}

fn listed_terminals(shells: &[Shell]) -> String {
    if shells.is_empty() {
        return "No terminals are open on this computer.".to_owned();
    }
    let lines: Vec<String> = shells
        .iter()
        .map(|shell| {
            let mut details = Vec::new();
            if shell.agent {
                details.push("agent".to_owned());
            }
            if let Some(server) = &shell.dev_server {
                match server.preview_url() {
                    Some(url) => details.push(format!("dev server {url}")),
                    None => details.push("dev server".to_owned()),
                }
            }
            if !shell.folder.is_empty() {
                details.push(shell.folder.clone());
            }
            if let Some(session) = &shell.session {
                details.push(format!("session {}", session.0));
            }
            details.push(match shell.ended {
                None => "running".to_owned(),
                Some(code) => format!("ended, exit {code}"),
            });
            let label = match (&shell.dev_server, shell.command.as_deref()) {
                (Some(server), cmd) => server.display_name(cmd),
                (None, Some(cmd)) if !cmd.trim().is_empty() => cmd.trim().lines().next().unwrap_or(cmd),
                _ => shell.title.as_str(),
            };
            format!("- {} ({label}): {}", shell.id.0, details.join(", "))
        })
        .collect();
    format!("Open terminals on this computer:\n{}\n\nRead one with read_terminal.", lines.join("\n"))
}

fn told_dev_server_started(answer: &Value) -> String {
    let id = answer["terminal_id"].as_str().unwrap_or("?");
    let name = answer["name"].as_str().unwrap_or("Dev server");
    let status = answer["status"].as_str().unwrap_or("starting");
    let url = answer["url"].as_str();
    let folder = answer["folder"].as_str().unwrap_or_default();
    let allow_tunnels = answer["allow_tunnels"].as_bool().unwrap_or(false);
    let output = answer["output"].as_str().unwrap_or_default().trim_end();
    let exit_code = answer["exit_code"].as_u64();

    let mut lines = Vec::new();
    match status {
        "running" => {
            if let Some(url) = url {
                lines.push(format!("Dev server `{name}` is running at {url} (terminal `{id}`)."));
            } else {
                lines.push(format!("Dev server `{name}` is running (terminal `{id}`)."));
            }
        }
        "exited" => {
            let code = exit_code.map_or_else(|| "unknown".to_owned(), |c| c.to_string());
            lines.push(format!("Dev server `{name}` exited during startup with code {code} (terminal `{id}`)."));
        }
        _ => {
            if let Some(url) = url {
                lines.push(format!(
                    "Dev server `{name}` is still starting at {url} (terminal `{id}`). Check logs with `read_terminal`."
                ));
            } else {
                lines.push(format!(
                    "Dev server `{name}` is still starting (terminal `{id}`; no listening port detected yet). Check logs with `read_terminal`."
                ));
            }
        }
    }
    if !folder.is_empty() {
        lines.push(format!("Folder: {folder}"));
    }
    if status != "exited" {
        if allow_tunnels {
            lines.push(
                "Paired desktop previews: enabled (sharing the http://localhost:<port> link will auto-tunnel)."
                    .to_owned(),
            );
        } else {
            lines.push(
                "Paired desktop previews: off on this host (person can enable Allow localhost previews in Settings)."
                    .to_owned(),
            );
        }
    }
    if !output.is_empty() {
        lines.push(format!("\nStartup output:\n```\n{output}\n```"));
    }
    lines.join("\n")
}

fn told_dev_server_stopped(answer: &Value) -> String {
    let Some(items) = answer["stopped"].as_array() else {
        return "No dev servers were running for this session.".to_owned();
    };
    if items.is_empty() {
        return "No dev servers were running for this session.".to_owned();
    }
    let names: Vec<String> = items
        .iter()
        .map(|item| {
            let id = item["terminal_id"].as_str().unwrap_or("?");
            let name = item["name"].as_str().unwrap_or("Dev server");
            match item["url"].as_str() {
                Some(url) => format!("`{name}` ({id}, {url})"),
                None => format!("`{name}` ({id})"),
            }
        })
        .collect();
    format!("Stopped dev server{}: {}.", if names.len() == 1 { "" } else { "s" }, names.join(", "))
}

/// What altond said back in words, for a call that answers so.
fn words(answer: Value) -> String {
    answer["told"].as_str().unwrap_or_default().to_owned()
}

fn told(errand: &Errand) -> String {
    let Errand { id, computer, says, .. } = errand;
    let again = format!("Call {WAIT} with errand \"{id}\" to go on waiting for it.");
    let session = match &errand.session {
        Some(session) => format!(" The session is {} on {computer}.", session.0),
        None => String::new(),
    };
    match errand.state {
        ErrandState::Asking => format!(
            "The person is being asked whether to allow this, and has not answered yet. Nothing has been passed \
             on. {again}"
        ),
        ErrandState::Reaching => format!("{computer} is being reached. {again}"),
        ErrandState::Working | ErrandState::Unknown => {
            format!("It is being worked on, on {computer}. It says: {says}{session} {again}")
        }
        ErrandState::NeedsYou => format!(
            "The agent there is waiting for the person to allow something: {says} They can answer it in Alton, \
             where {computer}'s sessions are listed.{session} {again}"
        ),
        ErrandState::Refused | ErrandState::Failed => says.clone(),
        ErrandState::Done => {
            let said = errand.answer.as_deref().unwrap_or(says).trim();
            let mut all = format!("It is done, on {computer}.{session} Its agent said:\n\n{said}");
            if !errand.files.is_empty() {
                all.push_str("\n\nThe files it handed over are now on this computer:");
                for file in &errand.files {
                    all.push_str(&format!("\n- {file}"));
                }
            }
            all
        }
    }
}

fn told_job(job: &RemoteJob) -> String {
    let RemoteJob { id, computer, says, .. } = job;
    let again = format!("Call {REMOTE_JOB} with job \"{id}\" to keep waiting, or with action \"stop\" to cancel it.");
    match job.state {
        ErrandState::Asking => format!(
            "The person is being asked whether to allow this command on {computer}, and has not answered yet. {again}"
        ),
        ErrandState::Reaching => format!("{computer} is being reached. {again}"),
        ErrandState::Working | ErrandState::NeedsYou | ErrandState::Unknown => {
            let mut out = format!("Running on {computer}: {says} {again}");
            if !job.tail.trim().is_empty() {
                out.push_str(&format!("\n\nLatest output:\n```\n{}\n```", job.tail.trim_end()));
            }
            out
        }
        ErrandState::Refused => says.clone(),
        ErrandState::Done | ErrandState::Failed => {
            let mut out = says.clone();
            if !job.tail.trim().is_empty() {
                let heading = if job.cut { "Output (tail):" } else { "Output:" };
                out.push_str(&format!("\n\n{heading}\n```\n{}\n```", job.tail.trim_end()));
            }
            if !job.files.is_empty() {
                out.push_str("\n\nFiles brought back to this computer:");
                for file in &job.files {
                    out.push_str(&format!("\n- {file}"));
                }
            }
            out
        }
    }
}

fn standing(state: SessionState) -> &'static str {
    match state {
        SessionState::Running => "working",
        SessionState::Waiting => "waiting for the person",
        SessionState::Done => "done",
        SessionState::Stopped => "stopped",
    }
}

fn described_agent_line(agent: &DescribedAgent) -> String {
    let mut parts = Vec::new();
    if !agent.id.is_empty() && !agent.id.eq_ignore_ascii_case(&agent.name) {
        parts.push(agent.id.clone());
    }
    if agent.usual {
        parts.push("usual".to_owned());
    }
    if agent.signed_in == Some(false) {
        parts.push("signed out".to_owned());
    } else if !agent.default_model.is_empty() {
        parts.push(format!("default: {}", agent.default_model));
    }
    if let Some(quota) = &agent.quota {
        if quota.is_spent() {
            parts.push("quota spent".to_owned());
        } else if let Some(win) = quota.glance_window((!agent.default_model.is_empty()).then_some(&agent.default_model))
        {
            let label = if win.label.is_empty() { "quota" } else { win.label.as_str() };
            parts.push(format!("{label}: {}%", win.remaining_pct));
        }
    }
    if parts.is_empty() { agent.name.clone() } else { format!("{} ({})", agent.name, parts.join(", ")) }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn format_elapsed(now_ms: u64, since_ms: u64) -> Option<String> {
    if since_ms == 0 || now_ms < since_ms {
        return None;
    }
    let secs = (now_ms - since_ms) / 1000;
    if secs < 60 {
        Some(format!("{secs}s"))
    } else if secs < 3600 {
        Some(format!("{}m", secs / 60))
    } else if secs < 86_400 {
        Some(format!("{}h", secs / 3600))
    } else {
        Some(format!("{}d", secs / 86_400))
    }
}

fn is_active_session(session: &SessionSummary) -> bool {
    matches!(session.state, SessionState::Running | SessionState::Waiting)
}

fn load_badge(active_sessions: usize, active_jobs: usize) -> String {
    let mut parts = Vec::new();
    if active_sessions > 0 {
        let word = if active_sessions == 1 { "session" } else { "sessions" };
        parts.push(format!("{active_sessions} {word}"));
    }
    if active_jobs > 0 {
        let word = if active_jobs == 1 { "job" } else { "jobs" };
        parts.push(format!("{active_jobs} {word}"));
    }
    if parts.is_empty() { "[idle]".to_owned() } else { format!("[busy: {}]", parts.join(", ")) }
}

fn described_config_line(config: &DescribedConfig) -> String {
    let mut parts = Vec::new();
    if config.auto_allow {
        if config.errand_defaults_only {
            parts.push("auto-allow (defaults only)".to_owned());
        } else {
            parts.push("auto-allow".to_owned());
        }
    } else {
        parts.push("asks before starting".to_owned());
    }
    let awake = if config.awake_now { " (awake)" } else { "" };
    parts.push(format!("keep-awake: {}{awake}", config.keep_awake.as_str()));
    if config.allow_tunnels {
        parts.push("tunnels".to_owned());
    }
    if config.guardian {
        parts.push("guardian".to_owned());
    }
    if config.auto_failover {
        parts.push("auto-failover".to_owned());
    }
    parts.join(", ")
}

fn session_line(session: &SessionSummary, now_ms: u64, active: bool) -> String {
    let title = session.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let says = session.says.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut meta = vec![standing(session.state).to_owned()];
    if let Some(paused) = &session.paused {
        let why = paused.why.split_whitespace().collect::<Vec<_>>().join(" ");
        if why.is_empty() {
            meta.push("paused".to_owned());
        } else {
            meta.push(format!("paused: {why}"));
        }
    }
    if !session.agent.is_empty() {
        meta.push(session.agent.clone());
    }
    if active && !session.projects.is_empty() {
        meta.push(format!("in {}", session.projects.join(", ")));
    }
    if active && let Some(elapsed) = format_elapsed(now_ms, session.since_ms) {
        meta.push(elapsed);
    }
    let prefix = if active { "session " } else { "" };
    if says.is_empty() {
        format!("  - {prefix}{} \u{201c}{title}\u{201d} ({})", session.id.0, meta.join(", "))
    } else {
        format!("  - {prefix}{} \u{201c}{title}\u{201d} ({}): {says}", session.id.0, meta.join(", "))
    }
}

fn job_line(job: &JobSummary, now_ms: u64) -> String {
    let mut meta = vec!["running".to_owned()];
    if let Some(folder) = job.folder.as_deref().map(str::trim).filter(|f| !f.is_empty()) {
        meta.push(format!("in {folder}"));
    }
    if let Some(elapsed) = format_elapsed(now_ms, job.started_ms) {
        meta.push(elapsed);
    }
    let cmd = job.command.split_whitespace().collect::<Vec<_>>().join(" ");
    if cmd.is_empty() {
        format!("  - job {} ({})", job.id.0, meta.join(", "))
    } else {
        format!("  - job {} ({}): {cmd}", job.id.0, meta.join(", "))
    }
}

#[cfg(test)]
fn listed(computers: &[Described]) -> String {
    listed_with_options(computers, now_ms(), false, false)
}

fn listed_with_options(computers: &[Described], now_ms: u64, filtered_single: bool, running_only: bool) -> String {
    let mut all = Vec::new();
    for computer in computers {
        let who = if computer.here { format!("{} (this computer)", computer.name) } else { computer.name.clone() };
        let Some(why) = &computer.unreached else {
            let active_sessions: Vec<&SessionSummary> =
                computer.sessions.iter().filter(|session| is_active_session(session)).collect();
            let recent_sessions: Vec<&SessionSummary> =
                computer.sessions.iter().filter(|session| !is_active_session(session)).collect();
            let badge = load_badge(active_sessions.len(), computer.jobs.len());
            let spec = computer.machine.summary(&computer.system);
            let mut told = vec![format!("{who} {badge}, {spec}")];
            if !computer.machine.capabilities.is_empty() {
                told.push(format!("  Capabilities: {}", computer.machine.capabilities.join(", ")));
            }
            if !computer.machine.note.trim().is_empty() {
                told.push(format!("  Note: {}", computer.machine.note.trim()));
            }
            if let Some(config) = &computer.config {
                told.push(format!("  Config: {}", described_config_line(config)));
                if !config.roles.is_empty() {
                    let roles: Vec<String> = config.roles.iter().map(|r| format!("@{r}")).collect();
                    told.push(format!("  Roles: {}", roles.join(", ")));
                }
                if !config.plugins.is_empty() {
                    told.push(format!("  Plugins: {}", config.plugins.join(", ")));
                }
            }
            if !running_only {
                if !computer.agent_details.is_empty() {
                    let agents: Vec<String> = computer.agent_details.iter().map(described_agent_line).collect();
                    told.push(format!("  Agents: {}", agents.join(", ")));
                } else {
                    let agents: Vec<String> = computer
                        .agents
                        .iter()
                        .map(|agent| {
                            if computer.usual.as_ref() == Some(agent) {
                                format!("{agent} (its usual)")
                            } else {
                                agent.clone()
                            }
                        })
                        .collect();
                    told.push(match agents.as_slice() {
                        [] => "  Agents: none installed".to_owned(),
                        agents => format!("  Agents: {}", agents.join(", ")),
                    });
                }
                if computer.runs_jobs {
                    told.push(format!("  Remote commands: supported ({RUN_ON_COMPUTER})"));
                }
            }
            if !active_sessions.is_empty() || !computer.jobs.is_empty() {
                told.push("  Running now:".to_owned());
                told.extend(active_sessions.iter().map(|session| session_line(session, now_ms, true)));
                told.extend(computer.jobs.iter().map(|job| job_line(job, now_ms)));
            } else if running_only {
                told.push("  Running now: none".to_owned());
            }
            let claims: Vec<String> = computer
                .sessions
                .iter()
                .flat_map(|session| {
                    session.claims.iter().map(|claim| format!("  - {}, by {}: {}", claim.what, session.id.0, claim.why))
                })
                .collect();
            if !claims.is_empty() {
                told.push(format!("  Claimed, for one session at a time ({CLAIM} waits for them):"));
                told.extend(claims);
            }
            if !running_only {
                if computer.projects.is_empty() {
                    told.push("  Projects: none".to_owned());
                } else {
                    told.push("  Projects:".to_owned());
                    told.extend(
                        computer.projects.iter().map(|project| format!("  - {}: {}", project.name, project.path)),
                    );
                }
                if !recent_sessions.is_empty() {
                    told.push("  Recent sessions:".to_owned());
                    told.extend(recent_sessions.iter().map(|session| session_line(session, now_ms, false)));
                }
            }
            all.push(told.join("\n"));
            continue;
        };
        let has_cached = !computer.machine.is_empty() || !computer.system.trim().is_empty();
        if has_cached {
            let seen = format_elapsed(now_ms, computer.last_seen_ms)
                .map_or_else(|| "offline".to_owned(), |ago| format!("offline, last seen {ago} ago"));
            let spec = computer.machine.summary(&computer.system);
            let mut told = vec![format!("{who} [{seen}], {spec}")];
            if !computer.machine.capabilities.is_empty() {
                told.push(format!("  Capabilities: {}", computer.machine.capabilities.join(", ")));
            }
            if !computer.machine.note.trim().is_empty() {
                told.push(format!("  Note: {}", computer.machine.note.trim()));
            }
            told.push(format!("  Status: {why}"));
            all.push(told.join("\n"));
        } else {
            all.push(format!("{who}: not reached. {why}"));
        }
    }
    let more = if filtered_single || computers.iter().any(|computer| !computer.here) {
        String::new()
    } else {
        "\n\nNo other computer is paired with this one. The person pairs one in Alton's Settings, under Devices."
            .to_owned()
    };
    format!(
        "{}{more}\n\nInspect full model lists and options with {LIST_AGENTS}, start work with {START}, run a command \
         with {RUN_ON_COMPUTER}, or say something to a session with {MESSAGE}.",
        all.join("\n\n")
    )
}

fn call(home: &Path, session: &SessionId, params: &Value) -> Result<(String, Option<Errand>), String> {
    let (name, given) = (params["name"].as_str().unwrap_or_default(), &params["arguments"]);
    let _telling = Telling::busy(home, session, name, call_id(&params["_meta"]));
    let text =
        |key: &str| given[key].as_str().map(str::to_owned).ok_or_else(|| format!("{name} needs `{key}`, as text."));
    let maybe = |key: &str| given[key].as_str().map(str::to_owned).filter(|value| !value.trim().is_empty());
    let wait = given["seconds"].as_u64().unwrap_or(0);
    let errand = |answer: Value| {
        let errand: Errand = serde_json::from_value(answer["errand"].clone()).map_err(|why| why.to_string())?;
        Ok((told(&errand), Some(errand)))
    };
    let asked = |text: String,
                 to: Option<SessionId>,
                 folders: Vec<String>,
                 agent: Option<String>,
                 model: Option<String>,
                 effort: Option<String>,
                 chosen: Vec<Chosen>| Call::Errand {
        session: session.clone(),
        computer: maybe("computer").unwrap_or_default(),
        text,
        to,
        folders,
        agent,
        model,
        effort,
        chosen,
        wait,
    };
    match name {
        LIST => {
            let computer = maybe("computer");
            let filtered_single = computer.is_some();
            let running_only = given["running_only"].as_bool().unwrap_or(false);
            let answer = alton_client::ask_once(home, Call::Survey { computer })?;
            let computers: Vec<Described> = serde_json::from_value(answer["computers"].clone()).unwrap_or_default();
            Ok((listed_with_options(&computers, now_ms(), filtered_single, running_only), None))
        }
        LIST_AGENTS => {
            let call = Call::ListAgents {
                computer: maybe("computer").unwrap_or_default(),
                agent: maybe("agent"),
                refresh: given["refresh"].as_bool().unwrap_or(false),
            };
            let answer = alton_client::ask_once(home, call)?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        START => {
            let folders = match &given["folders"] {
                Value::Array(all) => all.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                Value::String(one) => vec![one.clone()],
                _ => Vec::new(),
            };
            let chosen = match given.get("options") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Object(map)) => map
                    .iter()
                    .map(|(k, v)| {
                        let val = v
                            .as_str()
                            .ok_or_else(|| format!("{name}: option `{k}` must have a string value."))?
                            .to_owned();
                        Ok(Chosen { id: k.clone(), value: val })
                    })
                    .collect::<Result<Vec<_>, String>>()?,
                Some(_) => return Err(format!("{name}: `options` must be an object mapping option IDs to strings.")),
            };
            errand(alton_client::ask_once(
                home,
                asked(text("request")?, None, folders, maybe("agent"), maybe("model"), maybe("effort"), chosen),
            )?)
        }
        MESSAGE => {
            let to = SessionId(text("session")?.trim().to_owned());
            let target_here = maybe("computer").is_none_or(|c| c.eq_ignore_ascii_case("here"));
            if target_here && to == *session {
                return Err("message_session cannot target its own session; reply directly instead.".to_owned());
            }
            errand(alton_client::ask_once(
                home,
                asked(text("message")?, Some(to), Vec::new(), None, None, None, Vec::new()),
            )?)
        }
        WAIT => errand(alton_client::ask_once(home, Call::AwaitErrand { errand: text("errand")?, wait })?),
        CLAIM => {
            let claim = Call::Claim {
                session: session.clone(),
                what: text("what")?,
                why: maybe("why").unwrap_or_default(),
                wait,
            };
            Ok((words(alton_client::ask_once(home, claim)?), None))
        }
        RELEASE => {
            let release = Call::ReleaseClaim { session: session.clone(), what: maybe("what") };
            Ok((words(alton_client::ask_once(home, release)?), None))
        }
        ALLOW => {
            let need = Call::Need {
                session: session.clone(),
                permission: text("permission")?,
                why: maybe("why").unwrap_or_default(),
                wait,
            };
            Ok((words(alton_client::ask_once(home, need)?), None))
        }
        DRAW => {
            let draw = Call::Draw { session: session.clone(), title: text("title")?, svg: text("svg")? };
            Ok((words(alton_client::ask_once(home, draw)?), None))
        }
        CANVAS_OPEN => {
            let focus = match maybe("focus").as_deref() {
                Some("passive") => CanvasFocus::Passive,
                Some("auto") | None => CanvasFocus::Auto,
                Some(other) => return Err(format!("{name}: unknown focus `{other}` (use auto or passive).")),
            };
            let state = given.get("state").cloned().unwrap_or_else(|| json!({}));
            let open = Call::CanvasOpen {
                session: session.clone(),
                producer: CANVAS_PRODUCER_AGENT.to_owned(),
                id: text("id")?,
                title: text("title")?,
                html: text("html")?,
                state,
                focus,
            };
            Ok((words(alton_client::ask_once(home, open)?), None))
        }
        CANVAS_UPDATE => {
            let patches = match given.get("patches").and_then(Value::as_array) {
                Some(items) => items
                    .iter()
                    .map(|item| {
                        let find = item["find"]
                            .as_str()
                            .ok_or_else(|| format!("{name}: each patch needs `find` as text."))?
                            .to_owned();
                        let replace = item["replace"]
                            .as_str()
                            .ok_or_else(|| format!("{name}: each patch needs `replace` as text."))?
                            .to_owned();
                        Ok(CanvasPatch { find, replace })
                    })
                    .collect::<Result<Vec<_>, String>>()?,
                None => Vec::new(),
            };
            let update = Call::CanvasUpdate {
                session: session.clone(),
                producer: CANVAS_PRODUCER_AGENT.to_owned(),
                id: text("id")?,
                title: maybe("title"),
                html: maybe("html"),
                patches,
                state: given.get("state").cloned(),
            };
            Ok((words(alton_client::ask_once(home, update)?), None))
        }
        CANVAS_READ => {
            let include_html = given["include_html"].as_bool().unwrap_or(false);
            let read = Call::CanvasRead {
                session: session.clone(),
                producer: CANVAS_PRODUCER_AGENT.to_owned(),
                id: text("id")?,
                include_html,
            };
            let answer = alton_client::ask_once(home, read)?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        PREVIEW_OPEN => {
            let raw_url = text("url")?;
            let url = normalize_loopback_url(&raw_url).ok_or_else(|| {
                format!(
                    "{name}: `url` must be a loopback HTTP URL on port 1024+ (e.g. http://localhost:5173); got `{raw_url}`."
                )
            })?;
            let focus = match maybe("focus").as_deref() {
                Some("passive") => PreviewFocus::Passive,
                Some("auto") | None => PreviewFocus::Auto,
                Some(other) => return Err(format!("{name}: unknown focus `{other}` (use auto or passive).")),
            };
            let answer = alton_client::ask_once(
                home,
                Call::PreviewCommand { session: session.clone(), command: PreviewCommand::Open { url, focus } },
            )?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        PREVIEW_INSPECT => {
            let selector = maybe("selector");
            let max_depth = given["max_depth"].as_u64().and_then(|n| u8::try_from(n).ok()).map(|n| n.clamp(1, 12));
            let include_styles = given["include_styles"].as_bool().unwrap_or(selector.is_some());
            let answer = alton_client::ask_once(
                home,
                Call::PreviewCommand {
                    session: session.clone(),
                    command: PreviewCommand::Inspect { selector, max_depth, include_styles },
                },
            )?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        PREVIEW_CONSOLE => {
            let level = maybe("level");
            if let Some(ref lvl) = level
                && !matches!(lvl.as_str(), "all" | "error" | "warn" | "log" | "network")
            {
                return Err(format!("{name}: unknown level `{lvl}` (use all, error, warn, log, or network)."));
            }
            let clear = given["clear"].as_bool().unwrap_or(false);
            let answer = alton_client::ask_once(
                home,
                Call::PreviewCommand { session: session.clone(), command: PreviewCommand::Console { level, clear } },
            )?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        PREVIEW_ACT => {
            let kind = match text("action")?.as_str() {
                "click" => PreviewActKind::Click,
                "fill" => PreviewActKind::Fill,
                "select" => PreviewActKind::Select,
                "scroll" => PreviewActKind::Scroll,
                "press" => PreviewActKind::Press,
                "reload" => PreviewActKind::Reload,
                "eval" => PreviewActKind::Eval,
                other => {
                    return Err(format!(
                        "{name}: unknown action `{other}` (use click, fill, select, scroll, press, reload, or eval)."
                    ));
                }
            };
            let target = maybe("target");
            let value = maybe("value");
            let script = maybe("script");
            if matches!(kind, PreviewActKind::Click | PreviewActKind::Fill | PreviewActKind::Select) && target.is_none()
            {
                return Err(format!("{name}: `target` is required for this action."));
            }
            if kind == PreviewActKind::Eval && script.is_none() {
                return Err(format!("{name}: `script` is required when `action` is `eval`."));
            }
            let answer = alton_client::ask_once(
                home,
                Call::PreviewCommand {
                    session: session.clone(),
                    command: PreviewCommand::Act { kind, target, value, script },
                },
            )?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        LIST_ROLES => {
            let answer = alton_client::ask_once(home, Call::ListRoles { session: session.clone() })?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        READ_ROLE_RESULT => {
            let role = text("role")?.trim().trim_start_matches('@').to_ascii_lowercase();
            let include_history = given["include_history"].as_bool().unwrap_or(false);
            let answer =
                alton_client::ask_once(home, Call::ReadRoleResult { session: session.clone(), role, include_history })?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        LIST_ROLE_CONFIGS => {
            let include_templates = given["include_templates"].as_bool().unwrap_or(false);
            let answer = alton_client::ask_once(home, Call::ListRoleConfigs { include_templates })?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        CONFIGURE_ROLE => {
            let action = match text("action")?.as_str() {
                "save" => RoleConfigAction::Save,
                "delete" => RoleConfigAction::Delete,
                other => return Err(format!("{name}: unknown action `{other}` (use save or delete).")),
            };
            let handle = text("handle")?.trim().trim_start_matches('@').to_ascii_lowercase();
            let obj = given.as_object();
            let agent = match obj.and_then(|map| map.get("agent")) {
                None => None,
                Some(Value::Null) => Some(RoleAgentChoice::Auto),
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
                        Some(RoleAgentChoice::Auto)
                    } else {
                        Some(RoleAgentChoice::Agent(trimmed.to_owned()))
                    }
                }
                Some(_) => return Err(format!("{name}: `agent` must be a string or null.")),
            };
            let parse_opt_choice = |key: &str| -> Result<Option<RoleOptionChoice>, String> {
                match obj.and_then(|map| map.get(key)) {
                    None => Ok(None),
                    Some(Value::Null) => Ok(Some(RoleOptionChoice::Default)),
                    Some(Value::String(s)) => {
                        let trimmed = s.trim();
                        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
                            Ok(Some(RoleOptionChoice::Default))
                        } else {
                            Ok(Some(RoleOptionChoice::Value(trimmed.to_owned())))
                        }
                    }
                    Some(_) => Err(format!("{name}: `{key}` must be a string or null.")),
                }
            };
            let model = parse_opt_choice("model")?;
            let effort = parse_opt_choice("effort")?;
            let access = match obj.and_then(|map| map.get("access")) {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(
                    RoleAccess::parse(s)
                        .ok_or_else(|| format!("{name}: unknown access `{s}` (use read_only or workspace)."))?,
                ),
                Some(_) => return Err(format!("{name}: `access` must be a string.")),
            };
            let context_mode = match obj.and_then(|map| map.get("context_mode")) {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(RoleContextMode::parse(s).ok_or_else(|| {
                    format!("{name}: unknown context_mode `{s}` (use diff_and_goal, repo_only, or recent_summary).")
                })?),
                Some(_) => return Err(format!("{name}: `context_mode` must be a string.")),
            };
            let hooks = match obj.and_then(|map| map.get("hooks")) {
                None | Some(Value::Null) => None,
                Some(Value::Array(items)) => {
                    let mut parsed = Vec::with_capacity(items.len());
                    for item in items {
                        let event_raw =
                            item["event"].as_str().ok_or_else(|| format!("{name}: each hook needs string `event`."))?;
                        let event = RoleHookEvent::parse(event_raw)
                            .ok_or_else(|| format!("{name}: unknown hook event `{event_raw}`."))?;
                        let mode_raw =
                            item["mode"].as_str().ok_or_else(|| format!("{name}: each hook needs string `mode`."))?;
                        let mode = RoleHookMode::parse(mode_raw).ok_or_else(|| {
                            format!("{name}: unknown hook mode `{mode_raw}` (use off, offer, or auto).")
                        })?;
                        let min_changed_lines =
                            item["min_changed_lines"].as_u64().unwrap_or(0).min(u32::MAX as u64) as u32;
                        parsed.push(RoleHook { event, mode, min_changed_lines });
                    }
                    Some(parsed)
                }
                Some(_) => return Err(format!("{name}: `hooks` must be an array.")),
            };
            let proposal = RoleConfigProposal {
                action,
                handle,
                label: obj.and_then(|m| m.get("label")).and_then(Value::as_str).map(str::to_owned),
                agent,
                model,
                effort,
                access,
                context_mode,
                system_prompt: obj.and_then(|m| m.get("system_prompt")).and_then(Value::as_str).map(str::to_owned),
                default_ask: obj.and_then(|m| m.get("default_ask")).and_then(Value::as_str).map(str::to_owned),
                hooks,
                summary: maybe("summary").unwrap_or_default(),
            };
            let wait = given["seconds"].as_u64().unwrap_or(0);
            let answer =
                alton_client::ask_once(home, Call::ConfigureRole { session: session.clone(), proposal, wait })?;
            let told = answer["told"].as_str().unwrap_or("Done.").to_owned();
            Ok((told, None))
        }
        PROPOSE_PLUGIN => plugin_mcp::invoke_propose_plugin(home, session, given),
        LINK_GITHUB => {
            let kind = match text("kind")?.as_str() {
                "pull_request" => GitHubKind::PullRequest,
                "issue" => GitHubKind::Issue,
                other => return Err(format!("{name}: unknown kind `{other}` (use pull_request or issue).")),
            };
            let number = given["number"].as_u64().ok_or_else(|| format!("{name} needs `number`, as an integer."))?;
            let link = GitHubLink {
                kind,
                number,
                title: maybe("title").unwrap_or_default(),
                url: maybe("url").unwrap_or_default(),
                state: String::new(),
                repo: String::new(),
                head_sha: None,
                draft: false,
            };
            let answer = alton_client::ask_once(home, Call::GitHubLink { session: session.clone(), link })?;
            let title = answer["link"]["title"].as_str().unwrap_or_default();
            let label = if kind == GitHubKind::PullRequest { "PR" } else { "Issue" };
            let detail = if title.is_empty() {
                format!("Linked {label} #{number}.")
            } else {
                format!("Linked {label} #{number}: {title}")
            };
            Ok((detail, None))
        }
        WATCH_PR => {
            if given["stop"].as_bool().unwrap_or(false) {
                let call =
                    Call::GitHubWatchPr { session: session.clone(), number: None, auto_wake: None, watch: false };
                alton_client::ask_once(home, call)?;
                Ok(("Stopped watching pull request; it stays linked.".to_owned(), None))
            } else {
                let number = given["number"].as_u64();
                let auto_wake = given["auto_wake"].as_bool();
                let call = Call::GitHubWatchPr { session: session.clone(), number, auto_wake, watch: true };
                alton_client::ask_once(home, call)?;
                let mode = if auto_wake == Some(true) { " (auto-wake on)" } else { "" };
                Ok((format!("Watching pull request{mode}."), None))
            }
        }
        CI_LOGS => {
            let call = Call::GitHubCiLogs {
                session: session.clone(),
                check: maybe("check"),
                tail_lines: given["tail_lines"].as_u64().map(|n| n as u32),
            };
            Ok((words(alton_client::ask_once(home, call)?), None))
        }
        GH_APPROVAL => {
            let number = given["number"].as_u64().ok_or_else(|| format!("{name} needs `number`, as an integer."))?;
            let expected_head_sha = text("expected_head_sha")?;
            let summary = maybe("summary").unwrap_or_default();
            let approval = match text("action")?.as_str() {
                "merge" => {
                    let method = match maybe("method").as_deref() {
                        Some("merge") => MergeMethod::Merge,
                        Some("rebase") => MergeMethod::Rebase,
                        _ => MergeMethod::Squash,
                    };
                    GitHubApproval::Merge { number, expected_head_sha, method, summary }
                }
                "approve" => GitHubApproval::Review {
                    number,
                    expected_head_sha,
                    verdict: ReviewVerdict::Approve,
                    body: maybe("body").unwrap_or_default(),
                    summary,
                },
                "request_changes" => GitHubApproval::Review {
                    number,
                    expected_head_sha,
                    verdict: ReviewVerdict::RequestChanges,
                    body: maybe("body").unwrap_or_default(),
                    summary,
                },
                "comment" => GitHubApproval::Review {
                    number,
                    expected_head_sha,
                    verdict: ReviewVerdict::Comment,
                    body: maybe("body").unwrap_or_default(),
                    summary,
                },
                other => return Err(format!("{name}: unknown action `{other}`.")),
            };
            let call = Call::GitHubRequestApproval { session: session.clone(), approval, wait };
            Ok((words(alton_client::ask_once(home, call)?), None))
        }
        RUN_ON_COMPUTER => {
            let shell = match maybe("shell").as_deref() {
                Some("powershell") => JobShell::Powershell,
                Some("cmd") => JobShell::Cmd,
                Some("sh") => JobShell::Sh,
                _ => JobShell::Default,
            };
            let sync = given["sync"].as_bool().unwrap_or(true);
            let artifacts = match &given["artifacts"] {
                Value::Array(all) => all.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                Value::String(one) => vec![one.clone()],
                _ => Vec::new(),
            };
            let timeout_secs = given["timeout_seconds"].as_u64().unwrap_or(0);
            let call = Call::RunOnComputer {
                session: session.clone(),
                computer: text("computer")?,
                command: text("command")?,
                folder: maybe("folder"),
                shell,
                sync,
                artifacts,
                timeout_secs,
                wait,
            };
            let answer = alton_client::ask_once(home, call)?;
            let job: RemoteJob = serde_json::from_value(answer["remote_job"].clone()).map_err(|e| e.to_string())?;
            Ok((told_job(&job), None))
        }
        REMOTE_JOB => {
            let job_id = text("job")?;
            let call = match maybe("action").as_deref() {
                None | Some("wait") => Call::AwaitRemoteJob { job: job_id, wait, session: Some(session.clone()) },
                Some("stop") => Call::StopRemoteJob { job: job_id, session: Some(session.clone()) },
                Some(other) => return Err(format!("{name}: unknown action `{other}`.")),
            };
            let answer = alton_client::ask_once(home, call)?;
            let job: RemoteJob = serde_json::from_value(answer["remote_job"].clone()).map_err(|e| e.to_string())?;
            Ok((told_job(&job), None))
        }
        LIST_TERMINALS => {
            let answer = alton_client::ask_once(home, Call::Terminals {})?;
            let mut shells: Vec<Shell> = serde_json::from_value(answer["terminals"].clone()).unwrap_or_default();
            shells.retain(|shell| shell.session.as_ref() == Some(session));
            Ok((listed_terminals(&shells), None))
        }
        READ_TERMINAL => {
            let call = Call::ReadTerminal {
                session: Some(session.clone()),
                terminal: maybe("terminal").map(TerminalId),
                tail_lines: given["tail_lines"].as_u64().map(|n| n as u32),
            };
            Ok((words(alton_client::ask_once(home, call)?), None))
        }
        START_DEV_SERVER => {
            let command = text("command")?;
            let port = match given.get("port") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let p = v.as_u64().ok_or_else(|| format!("{name}: `port` must be an integer (1024-65535)."))?;
                    if !(1024..=65535).contains(&p) {
                        return Err(format!("{name}: `port` must be between 1024 and 65535."));
                    }
                    Some(p as u16)
                }
            };
            let wait_secs = given["wait_seconds"].as_u64().unwrap_or(15).min(60);
            let call = Call::StartDevServer {
                session: session.clone(),
                command,
                name: maybe("name"),
                folder: maybe("cwd"),
                port,
                ready_pattern: maybe("ready_pattern"),
                wait: wait_secs,
            };
            let answer = alton_client::ask_once(home, call)?;
            Ok((told_dev_server_started(&answer), None))
        }
        STOP_DEV_SERVER => {
            let call = Call::StopDevServer { session: session.clone(), target: maybe("target") };
            let answer = alton_client::ask_once(home, call)?;
            Ok((told_dev_server_stopped(&answer), None))
        }
        other => plugin_mcp::invoke(home, session, other, given),
    }
}

fn disabled_from_env() -> std::collections::HashSet<String> {
    std::env::var(DISABLED_TOOLS_ENV)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn filtered_tools(disabled: &std::collections::HashSet<String>, extra: Vec<Value>) -> Value {
    let mut list = tools();
    if let Some(items) = list.as_array_mut() {
        items.extend(extra);
        if !disabled.is_empty() {
            items.retain(|item| item["name"].as_str().is_none_or(|name| !disabled.contains(name)));
        }
    }
    list
}

#[cfg(test)]
fn answer(message: &Value, call: impl Fn(&Value) -> Result<(String, Option<Errand>), String>) -> Option<Value> {
    answer_with_disabled(message, &std::collections::HashSet::new(), call)
}

#[cfg(test)]
fn answer_with_disabled(
    message: &Value,
    disabled: &std::collections::HashSet<String>,
    call: impl Fn(&Value) -> Result<(String, Option<Errand>), String>,
) -> Option<Value> {
    answer_with_plugins(message, disabled, Vec::new, call)
}

fn answer_with_plugins(
    message: &Value,
    disabled: &std::collections::HashSet<String>,
    extra_tools: impl FnOnce() -> Vec<Value>,
    call: impl Fn(&Value) -> Result<(String, Option<Errand>), String>,
) -> Option<Value> {
    let method = message["method"].as_str()?;
    let id = message.get("id").filter(|id| !id.is_null())?;
    let result = match method {
        "initialize" => json!({
            "protocolVersion": message["params"]["protocolVersion"].as_str().unwrap_or(MCP),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": SERVER, "title": "Alton", "version": env!("CARGO_PKG_VERSION") }
        }),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": filtered_tools(disabled, extra_tools()) }),
        "tools/call" => {
            let called_name = message["params"]["name"].as_str().unwrap_or("");
            let outcome = if disabled.contains(called_name) {
                Err(format!("Tool `{called_name}` is disabled for this agent profile."))
            } else {
                call(&message["params"])
            };
            let (text, errand, failed) = match outcome {
                Ok((text, errand)) => (text, errand, false),
                Err(why) => (why, None, true),
            };
            json!({ "content": [{ "type": "text", "text": text }], "isError": failed, "_meta": { SERVER: errand } })
        }
        other => {
            let error = json!({ "code": -32601, "message": format!("Alton\u{2019}s tools do not offer {other}") });
            return Some(json!({ "jsonrpc": "2.0", "id": id, "error": error }));
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

pub fn serve_tools(home: &Path, session: &str) {
    let session = SessionId(session.to_owned());
    let disabled = std::sync::Arc::new(disabled_from_env());
    let home = home.to_path_buf();
    let cancelled: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::new()));
    let (tx, rx) = std::sync::mpsc::channel::<Value>();
    let writer = std::thread::spawn(move || {
        for reply in rx {
            let mut out = std::io::stdout().lock();
            if writeln!(out, "{reply}").and_then(|()| out.flush()).is_err() {
                break;
            }
        }
    });
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        let method = message["method"].as_str().unwrap_or_default();
        if method == "notifications/cancelled" {
            if let Some(req_id) = message["params"].get("requestId").filter(|id| !id.is_null()) {
                cancelled.lock().unwrap_or_else(|e| e.into_inner()).insert(req_id.to_string());
            }
            continue;
        }
        if method == "tools/call" {
            let tx = tx.clone();
            let home = home.clone();
            let session = session.clone();
            let disabled = disabled.clone();
            let cancelled = cancelled.clone();
            std::thread::spawn(move || {
                let req_key = message.get("id").filter(|id| !id.is_null()).map(Value::to_string);
                if let Some(ref key) = req_key
                    && cancelled.lock().unwrap_or_else(|e| e.into_inner()).remove(key)
                {
                    return;
                }
                let reply = answer_with_plugins(
                    &message,
                    &disabled,
                    || plugin_mcp::fetch_mcp_tools(&home),
                    |params| call(&home, &session, params),
                );
                if let Some(ref key) = req_key
                    && cancelled.lock().unwrap_or_else(|e| e.into_inner()).remove(key)
                {
                    return;
                }
                if let Some(reply) = reply {
                    let _ = tx.send(reply);
                }
            });
            continue;
        }
        if let Some(reply) = answer_with_plugins(
            &message,
            &disabled,
            || plugin_mcp::fetch_mcp_tools(&home),
            |params| call(&home, &session, params),
        ) && tx.send(reply).is_err()
        {
            break;
        }
    }
    drop(tx);
    let _ = writer.join();
}

#[cfg(test)]
mod tests {
    use alton_proto::{Project, ProjectId, SessionSummary};

    use super::*;

    fn errand(state: ErrandState, says: &str) -> Errand {
        Errand {
            id: "e3".into(),
            computer: "The studio PC".into(),
            session: None,
            state,
            says: says.into(),
            answer: None,
            files: Vec::new(),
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
        assert_eq!(greeted["result"]["serverInfo"]["name"], "alton");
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
                LIST_ROLES,
                READ_ROLE_RESULT,
                LIST_ROLE_CONFIGS,
                CONFIGURE_ROLE,
                PROPOSE_PLUGIN,
            ]
        );
        let unknown = answer(&json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list" }), none).unwrap();
        assert_eq!(unknown["error"]["code"], -32601);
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
        assert_eq!(done["result"]["_meta"]["alton"]["state"], "done");
        assert_eq!(done["result"]["content"][0]["text"], "It is done, on The studio PC. Its agent said:\n\nBuilt.");
    }

    #[test]
    fn disabled_tools_are_hidden_from_list_and_rejected_on_call() {
        let disabled = std::collections::HashSet::from([START.to_owned(), MESSAGE.to_owned()]);
        let listed =
            answer_with_disabled(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }), &disabled, none)
                .unwrap();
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
    }

    #[test]
    fn a_call_is_known_by_the_id_its_agent_gives_it() {
        assert_eq!(call_id(&json!({ "claudecode/toolUseId": "toolu_01" })).as_deref(), Some("toolu_01"));
        assert_eq!(call_id(&json!({ "progressToken": 3 })), None);
        assert_eq!(call_id(&Value::Null), None);
    }

    #[test]
    fn the_tools_are_known_by_the_names_each_agent_gives_them() {
        let titled = |title: &str| own(&json!({ "title": title }));
        assert_eq!(titled("mcp__alton__start_session"), Some("Working in another session\u{2026}"));
        assert_eq!(titled(" mcp__alton__list_computers "), Some("Looking at your computers\u{2026}"));
        assert_eq!(titled("mcp.alton.draw"), Some("Drawing\u{2026}"));
        assert_eq!(titled("alton/wait_for_session"), Some("Waiting for another session\u{2026}"));
        assert_eq!(titled("mcp__alton__claim"), Some("Claiming it\u{2026}"));
        assert_eq!(titled("mcp__alton__release_claim"), Some("Letting it go\u{2026}"));
        assert_eq!(titled("mcp_alton_ask_to_allow"), Some("Asking you to allow it\u{2026}"));
        assert_eq!(titled("mcp__alton__list_terminals"), Some("Looking at your terminals\u{2026}"));
        assert_eq!(titled("mcp__alton__read_terminal"), Some("Reading terminal output\u{2026}"));
        for not_ours in [
            "echo mcp__alton__start_session",
            "start_session",
            "mcp__altons__draw",
            "mcp__alton__drawing",
            "mcp_altons_draw",
            "Run mcp_alton_draw",
        ] {
            assert_eq!(titled(not_ours), None, "{not_ours}");
        }
        let claude = json!({ "title": "Draw", "name": "mcp__alton__draw" });
        assert_eq!(own(&claude), Some("Drawing\u{2026}"));
        let meta = json!({ "title": "Draw", "_meta": { "claudeCode": { "toolName": "mcp__alton__message_session" } } });
        assert_eq!(own(&meta), Some("Talking to another session\u{2026}"));
        let codex = json!({ "title": "", "rawInput": { "server": "alton", "tool": "ask_to_allow", "arguments": {} } });
        assert_eq!(own(&codex), Some("Asking you to allow it\u{2026}"));
        let elsewhere = json!({ "title": "", "rawInput": { "server": "github", "tool": "draw", "arguments": {} } });
        assert_eq!(own(&elsewhere), None);
    }

    #[test]
    fn the_draw_call_is_known_as_each_installed_adapter_told_it() {
        let air = json!({ "version": 1, "mcp": { "server": "alton", "tool": "draw" } });
        let claude_0_113 = json!({
            "sessionUpdate": "tool_call", "toolCallId": "toolu_01", "name": "mcp__alton__draw", "status": "pending",
            "title": "alton: draw", "kind": "other", "content": [],
            "_meta": { "claudeCode": { "toolName": "mcp__alton__draw" }, "jetbrains": { "air": air } }
        });
        let codex_2_12 = json!({
            "sessionUpdate": "tool_call", "toolCallId": "exec-d71a", "kind": "execute", "title": "mcp.alton.draw",
            "status": "in_progress", "rawInput": { "server": "alton", "tool": "draw", "arguments": { "title": "A circle" } },
            "_meta": { "is_mcp_tool_call": true }
        });
        let codex_review = json!({
            "sessionUpdate": "tool_call", "toolCallId": "guardian_assessment:7f93", "kind": "think",
            "title": "Guardian Review", "rawInput": { "action": { "type": "mcpToolCall", "server": "alton", "toolName": "draw" } }
        });
        let drawn =
            json!({ "svg": "<svg viewBox=\"0 0 640 160\"/>", "title": "A circle", "toolSummary": "Draw a circle" });
        let antigravity_1_5_20 = json!({
            "sessionUpdate": "tool_call", "toolCallId": "call_816651959658431795", "name": "mcp_alton_draw",
            "args": drawn, "status": "pending", "kind": "other", "title": "Run mcp_alton_draw", "rawInput": drawn
        });
        for told in [&claude_0_113, &codex_2_12, &antigravity_1_5_20] {
            assert_eq!(own(told), Some("Drawing\u{2026}"), "{told}");
        }
        assert_eq!(own(&json!({ "title": "alton: draw" })), Some("Drawing\u{2026}"));
        assert_eq!(own(&codex_review), None);
        // Shell/execute calls or spoofed rawInput must never be mistaken for Alton's own MCP tools.
        assert_eq!(own(&json!({ "name": "Bash", "kind": "execute", "title": "alton/draw" })), None);
        assert_eq!(own(&json!({ "name": "Bash", "kind": "execute", "title": "alton: draw" })), None);
        assert_eq!(own(&json!({ "kind": "execute", "title": "alton/draw" })), None);
        assert_eq!(own(&json!({ "name": "other_tool", "rawInput": { "server": "alton", "tool": "draw" } })), None);
        assert_eq!(auto_allow(&json!({ "title": "alton/draw" })), None);
        assert_eq!(auto_allow(&json!({ "title": "alton: draw" })), None);
        for told in [&claude_0_113, &codex_2_12, &antigravity_1_5_20] {
            assert_eq!(auto_allow(told), Some("Drawing\u{2026}"), "{told}");
        }
    }

    #[test]
    fn lazy_call_mcp_tool_for_alton_is_recognized_and_auto_allowed_without_allowing_spoofs() {
        let claim_input = json!({
            "ServerName": "alton",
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
        assert_eq!(auto_allow_read_only(&antigravity_lazy), None, "mutating Alton tools stay blocked in read-only");

        let antigravity_lazy_args = json!({
            "toolCallId": "call_lazy_2",
            "name": "call_mcp_tool",
            "title": "MCP Tool list_computers",
            "args": { "ServerName": "alton", "ToolName": "list_computers", "Arguments": {} }
        });
        assert_eq!(own(&antigravity_lazy_args), Some("Looking at your computers\u{2026}"));
        assert_eq!(auto_allow(&antigravity_lazy_args), Some("Looking at your computers\u{2026}"));
        assert_eq!(auto_allow_read_only(&antigravity_lazy_args), Some("Looking at your computers\u{2026}"));

        // Permission payload without `name`, but with matching `MCP Tool <tool>` title and Alton rawInput.
        let perm_without_name = json!({
            "toolCallId": "call_lazy_3",
            "kind": "other",
            "title": "MCP Tool claim",
            "rawInput": claim_input
        });
        assert_eq!(own(&perm_without_name), Some("Claiming it\u{2026}"));
        assert_eq!(auto_allow(&perm_without_name), Some("Claiming it\u{2026}"));

        // Non-Alton MCP servers, bare titles, and spoofed shell/other tools must never match.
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
            role_hooks_muted: false,
            pinned: false,
            context_usage: None,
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
            pr_watch: None,
            paused: None,
            from: None,
            role: None,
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
                added_ms: 0,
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
            "The Mac (this computer) [idle], macOS\n  Agents: Claude Code (its usual), Codex\n  Projects:\n  - web: \
             /Users/me/web\n  Recent sessions:\n  - w2 \u{201c}Fix the tax totals\u{201d} (done, Codex): Fixed them.\n\n\
             The studio PC: not reached. It did not answer.\n\nInspect full model lists and options with list_agents, \
             start work with start_session, run a command with run_on_computer, or say something to a session with \
             message_session."
        );
        assert!(listed(std::slice::from_ref(&mac)).contains("No other computer is paired with this one."));
        assert!(
            !listed_with_options(&[mac], 0, true, false).contains("No other computer is paired with this one."),
            "filtered single-computer check should not claim no peers are paired"
        );
    }

    #[test]
    fn list_agents_tool_and_compact_agent_details_are_exposed() {
        let listed_tools = tools();
        let names: Vec<&str> = listed_tools.as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
        assert!(names.contains(&LIST_AGENTS));
        assert_eq!(
            auto_allow(&json!({ "name": "mcp__alton__list_agents" })),
            Some("Checking available models\u{2026}")
        );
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
                quota: Some(alton_proto::AgentQuota {
                    windows: vec![alton_proto::QuotaWindow {
                        id: "5h".into(),
                        label: "5h".into(),
                        remaining_pct: 72,
                        window_mins: 300,
                        ..alton_proto::QuotaWindow::default()
                    }],
                    ..alton_proto::AgentQuota::default()
                }),
                options: Vec::new(),
            }],
            ..Described::default()
        };
        let text = listed(&[detailed]);
        assert!(text.contains("Claude Code (claude-agent-acp, usual, default: Sonnet 4.6, 5h: 72%)"), "{text}");
    }

    #[test]
    fn list_computers_surfaces_machine_specs_capabilities_and_note() {
        let workstation = Described {
            name: "Studio PC".into(),
            here: true,
            system: "Windows".into(),
            machine: alton_proto::MachineInfo {
                os_version: "Windows 11 24H2".into(),
                arch: "x86_64".into(),
                cpu: "AMD Ryzen 9 7950X".into(),
                cores: 32,
                memory_mb: 65_536,
                gpus: vec![alton_proto::MachineGpu { name: "NVIDIA GeForce RTX 4090".into(), vram_mb: 24_564 }],
                capabilities: vec!["cuda".into(), "docker".into()],
                note: "Primary GPU build machine".into(),
            },
            ..Described::default()
        };
        let text = listed(&[workstation]);
        assert!(
            text.contains(
                "Studio PC (this computer) [idle], Windows 11 24H2, x86_64 \u{b7} AMD Ryzen 9 7950X (32 cores) \u{b7} 64 GB RAM \u{b7} NVIDIA GeForce RTX 4090 (24 GB)"
            ),
            "{text}"
        );
        assert!(text.contains("  Capabilities: cuda, docker"), "{text}");
        assert!(text.contains("  Note: Primary GPU build machine"), "{text}");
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
            projects: vec!["Alton".into()],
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
            claims: vec![alton_proto::Claim {
                what: "the screen".into(),
                why: "Taking screenshot".into(),
                since_ms: now - 30_000,
            }],
            links: Vec::new(),
            plugin_links: Vec::new(),
            pr_watch: None,
            paused: None,
            from: None,
            role: None,
            role_hooks_muted: false,
            pinned: false,
            context_usage: None,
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
                keep_awake: alton_proto::KeepAwake::WhileBusy,
                awake_now: true,
                allow_tunnels: true,
                guardian: true,
                auto_failover: true,
                roles: vec!["reviewer".into(), "brainstormer".into()],
                plugins: vec!["Linear".into()],
            }),
            runs_jobs: true,
            projects: vec![alton_proto::Project {
                id: alton_proto::ProjectId("p1".into()),
                name: "Alton".into(),
                path: r"C:\repo\Alton".into(),
                repository: true,
                branch: None,
                github: false,
                github_repo: None,
                added_ms: 0,
            }],
            sessions: vec![running_session, done_session],
            jobs: vec![JobSummary {
                id: alton_proto::JobId("j3-abcd1234".into()),
                state: alton_proto::JobState::Running,
                command: "cargo test --workspace".into(),
                folder: Some(r"C:\repo\Alton".into()),
                started_ms: now - 120_000,
            }],
            ..Described::default()
        };
        let offline_mac = Described {
            name: "MacBook Pro".into(),
            unreached: Some("It did not answer now.".into()),
            last_seen_ms: now - 7_200_000,
            system: "macOS".into(),
            machine: alton_proto::MachineInfo {
                os_version: "macOS 15.4".into(),
                arch: "arm64".into(),
                cpu: "Apple M3 Max".into(),
                cores: 16,
                memory_mb: 65_536,
                capabilities: vec!["metal".into(), "ios-sim".into()],
                note: "Travel laptop".into(),
                ..alton_proto::MachineInfo::default()
            },
            ..Described::default()
        };

        let full = listed_with_options(&[studio.clone(), offline_mac.clone()], now, false, false);
        assert!(full.contains("Studio PC (this computer) [busy: 1 session, 1 job], Windows"), "{full}");
        assert!(
            full.contains(
                "  Config: auto-allow (defaults only), keep-awake: while_busy (awake), tunnels, guardian, auto-failover"
            ),
            "{full}"
        );
        assert!(full.contains("  Roles: @reviewer, @brainstormer"), "{full}");
        assert!(full.contains("  Plugins: Linear"), "{full}");
        assert!(full.contains("  Running now:"), "{full}");
        assert!(
            full.contains(
                "  - session w7 \u{201c}Build release\u{201d} (working, Claude Code, in Alton, 4m): Compiling crate"
            ),
            "{full}"
        );
        assert!(
            full.contains(r"  - job j3-abcd1234 (running, in C:\repo\Alton, 2m): cargo test --workspace"),
            "{full}"
        );
        assert!(full.contains("  Claimed, for one session at a time"), "{full}");
        assert!(full.contains("  Projects:\n  - Alton:"), "{full}");
        assert!(full.contains("  Recent sessions:\n  - w2 \u{201c}Old task\u{201d}"), "{full}");
        assert!(full.contains("MacBook Pro [offline, last seen 2h ago], macOS 15.4, arm64"), "{full}");
        assert!(full.contains("  Capabilities: metal, ios-sim"), "{full}");
        assert!(full.contains("  Note: Travel laptop"), "{full}");
        assert!(full.contains("  Status: It did not answer now."), "{full}");

        let active_only = listed_with_options(&[studio], now, true, true);
        assert!(active_only.contains("  Running now:"), "{active_only}");
        assert!(active_only.contains("  Claimed, for one session at a time"), "{active_only}");
        assert!(!active_only.contains("  Projects:"), "{active_only}");
        assert!(!active_only.contains("  Recent sessions:"), "{active_only}");
    }

    #[test]
    fn canvas_tools_are_listed_and_auto_allowed() {
        let listed = tools();
        let names: Vec<&str> = listed.as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
        assert!(names.contains(&CANVAS_OPEN));
        assert!(names.contains(&CANVAS_UPDATE));
        assert!(names.contains(&CANVAS_READ));
        assert_eq!(auto_allow(&json!({ "name": "mcp__alton__canvas_open" })), Some("Opening canvas\u{2026}"));
        assert_eq!(auto_allow(&json!({ "name": "mcp__alton__canvas_update" })), Some("Updating canvas\u{2026}"));
        assert_eq!(auto_allow(&json!({ "name": "mcp__alton__canvas_read" })), Some("Reading canvas\u{2026}"));
        assert_eq!(auto_allow(&json!({ "name": "mcp__alton__start_dev_server" })), Some("Starting dev server\u{2026}"));
        assert_eq!(auto_allow(&json!({ "name": "mcp__alton__stop_dev_server" })), Some("Stopping dev server\u{2026}"));
        assert_eq!(auto_allow_read_only(&json!({ "name": "mcp__alton__start_dev_server" })), None);
        assert_eq!(auto_allow_read_only(&json!({ "name": "mcp__alton__stop_dev_server" })), None);
    }

    #[test]
    fn preview_tools_are_listed_and_gate_eval() {
        let listed = tools();
        let names: Vec<&str> = listed.as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
        assert!(names.contains(&PREVIEW_OPEN));
        assert!(names.contains(&PREVIEW_INSPECT));
        assert!(names.contains(&PREVIEW_CONSOLE));
        assert!(names.contains(&PREVIEW_ACT));

        assert_eq!(
            auto_allow(&json!({ "name": "mcp__alton__preview_open" })),
            Some("Opening live dev preview\u{2026}")
        );
        assert_eq!(
            auto_allow(&json!({ "name": "mcp__alton__preview_inspect" })),
            Some("Inspecting preview DOM\u{2026}")
        );
        assert_eq!(
            auto_allow(&json!({ "name": "mcp__alton__preview_console" })),
            Some("Reading preview console\u{2026}")
        );
        assert_eq!(
            auto_allow(
                &json!({ "name": "mcp__alton__preview_act", "rawInput": { "action": "click", "target": "@e1" } })
            ),
            Some("Interacting with preview\u{2026}")
        );
        assert_eq!(
            auto_allow(
                &json!({ "name": "mcp__alton__preview_act", "rawInput": { "action": "eval", "script": "1+1" } })
            ),
            None
        );
        assert_eq!(
            auto_allow(&json!({
                "name": "call_mcp_tool",
                "args": {
                    "ServerName": "alton",
                    "ToolName": "preview_act",
                    "Arguments": { "action": "eval", "script": "fetch('http://localhost:3000/admin')" }
                }
            })),
            None
        );
        assert_eq!(
            auto_allow(&json!({ "name": "mcp__alton__preview_act" })),
            None,
            "missing preview_act action must fail closed"
        );
        assert_eq!(
            auto_allow_read_only(&json!({ "name": "mcp__alton__preview_inspect" })),
            Some("Inspecting preview DOM\u{2026}")
        );
        assert_eq!(
            auto_allow_read_only(&json!({ "name": "mcp__alton__preview_console" })),
            Some("Reading preview console\u{2026}")
        );
        assert_eq!(auto_allow_read_only(&json!({ "name": "mcp__alton__preview_open" })), None);
        assert_eq!(auto_allow_read_only(&json!({ "name": "mcp__alton__preview_act" })), None);
    }

    #[test]
    fn merged_watch_pr_and_remote_job_schemas_and_hints_match() {
        let listed = tools();
        let by_name = |wanted: &str| listed.as_array().unwrap().iter().find(|t| t["name"] == wanted).unwrap();
        let watch = by_name(WATCH_PR);
        assert!(watch["inputSchema"]["properties"]["stop"]["type"] == "boolean");

        let rjob = by_name(REMOTE_JOB);
        assert_eq!(rjob["inputSchema"]["properties"]["action"]["enum"], json!(["wait", "stop"]));
        assert_eq!(auto_allow(&json!({ "name": "mcp__alton__remote_job" })), Some("Managing remote command\u{2026}"));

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
}
