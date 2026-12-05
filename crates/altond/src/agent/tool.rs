use std::{
    io::{BufRead, Write},
    path::Path,
};

use alton_proto::{
    CANVAS_PRODUCER_AGENT, Call, CanvasFocus, CanvasPatch, Chosen, Described, DescribedAgent, Errand, ErrandState,
    GitHubApproval, GitHubKind, GitHubLink, JobShell, MergeMethod, RemoteJob, ReviewVerdict, RoleAccess,
    RoleAgentChoice, RoleConfigAction, RoleConfigProposal, RoleContextMode, RoleHook, RoleHookEvent, RoleHookMode,
    SessionId, SessionState, Shell, TerminalId,
};
use serde_json::{Value, json};

pub(super) const SERVER: &str = "alton";
pub(super) const DISABLED_TOOLS_ENV: &str = "ALTON_DISABLED_TOOLS";

const LIST: &str = "list_computers";
const LIST_AGENTS: &str = "list_agents";
const START: &str = "start_session";
const MESSAGE: &str = "message_session";
const WAIT: &str = "wait_for_session";
const RUN_ON_COMPUTER: &str = "run_on_computer";
const WAIT_FOR_JOB: &str = "wait_for_job";
const STOP_JOB: &str = "stop_job";
const CLAIM: &str = "claim";
const RELEASE: &str = "release_claim";
const ALLOW: &str = "ask_to_allow";
const DRAW: &str = "draw";
const CANVAS_OPEN: &str = "canvas_open";
const CANVAS_UPDATE: &str = "canvas_update";
const CANVAS_READ: &str = "canvas_read";
const LINK_GITHUB: &str = "link_github_item";
const WATCH_PR: &str = "watch_pull_request";
const UNWATCH_PR: &str = "unwatch_pull_request";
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

const MCP: &str = "2025-06-18";

const BUSY: [(&str, &str); 28] = [
    (LIST, "Looking at your computers\u{2026}"),
    (LIST_AGENTS, "Checking available models\u{2026}"),
    (START, "Working in another session\u{2026}"),
    (MESSAGE, "Talking to another session\u{2026}"),
    (WAIT, "Waiting for another session\u{2026}"),
    (RUN_ON_COMPUTER, "Running a command on another computer\u{2026}"),
    (WAIT_FOR_JOB, "Waiting for remote command\u{2026}"),
    (STOP_JOB, "Stopping remote command\u{2026}"),
    (CLAIM, "Claiming it\u{2026}"),
    (RELEASE, "Letting it go\u{2026}"),
    (ALLOW, "Asking you to allow it\u{2026}"),
    (DRAW, "Drawing\u{2026}"),
    (CANVAS_OPEN, "Opening canvas\u{2026}"),
    (CANVAS_UPDATE, "Updating canvas\u{2026}"),
    (CANVAS_READ, "Reading canvas\u{2026}"),
    (LINK_GITHUB, "Linking GitHub item\u{2026}"),
    (WATCH_PR, "Watching pull request\u{2026}"),
    (UNWATCH_PR, "Stopping PR watch\u{2026}"),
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
];

fn busy(tool: &str) -> Option<&'static str> {
    BUSY.iter().find(|(name, _)| *name == tool).map(|(_, busy)| *busy)
}

fn read_only_busy(tool: &str) -> Option<&'static str> {
    matches!(
        tool,
        LIST | LIST_AGENTS | CI_LOGS | LIST_ROLES | READ_ROLE_RESULT | LIST_ROLE_CONFIGS | CANVAS_READ | DRAW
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

fn own_inner(call: &Value, strict: bool, lookup: fn(&str) -> Option<&'static str>) -> Option<&'static str> {
    let from_meta = |pair: &Value| pair["tool"].as_str().filter(|_| pair["server"] == SERVER).and_then(lookup);
    if let Some(found) = from_meta(&call["_meta"]["jetbrains"]["air"]["mcp"]) {
        return Some(found);
    }
    let is_mcp = call["_meta"]["is_mcp_tool_call"] == true;
    let explicit = [call["name"].as_str(), call["_meta"]["claudeCode"]["toolName"].as_str()];
    let has_explicit = explicit.iter().any(Option::is_some);
    if (is_mcp || (!strict && !has_explicit))
        && let Some(found) = from_meta(&call["rawInput"])
    {
        return Some(found);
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

pub(super) fn auto_allow(call: &Value) -> Option<&'static str> {
    own_inner(call, true, busy)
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
        "description": "How long to wait before returning, in seconds: 50 if left out, 600 at most. \
                        Keep it under your own time limit for one tool call."
    });
    let computer = json!({
        "type": "string",
        "description": "The computer, by its name as list_computers gives it. Leave it out for this computer."
    });
    let mut list = match json!([
        {
            "name": LIST,
            "description": "Lists the computers where work can be done in Alton: this one, and this person's \
                            other computers paired with it, whatever system each runs. For each: its operating \
                            system, the enabled agents installed on it (with their default model and quota glance), \
                            its projects (folders, with their paths there) and its latest sessions, each with its \
                            id and where it stands. Call list_agents for full model lists and effort/mode options.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": LIST_AGENTS,
            "description": "Lists enabled providers (agents) on this computer or a paired computer along with \
                            their cached models, effort/reasoning and mode options, sign-in state, and quota pools. \
                            Call this before start_session when you want to pick a specific model or effort level. \
                            If a provider's models are not yet cached, pass refresh: true to probe it first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "computer": computer,
                    "agent": {
                        "type": "string",
                        "description": "Optional provider name or ID to inspect (e.g. \"Claude Code\" or \"codex\"). Omit for all enabled providers."
                    },
                    "refresh": {
                        "type": "boolean",
                        "description": "Probe installed providers to refresh cached model/option catalogs before returning (default false)."
                    }
                }
            }
        },
        {
            "name": START,
            "description": "Starts a new session to do something, in plain words: a piece of work done by an \
                            agent of its own, with that computer's files and programs. Use it to have work done \
                            on another computer (building, running or testing something on its operating \
                            system), in other folders, or by another agent or model (Claude Code, Codex, \
                            Antigravity: any enabled there). Call list_agents first if you want to choose a \
                            specific model or effort level. That agent knows nothing of this conversation, so say \
                            everything it needs, and ask it to hand over any file you need back: such files then \
                            arrive on this computer, and the answer says where. The person may be asked to allow \
                            this first. Returns when that session's agent has finished, with what it said, or after \
                            `seconds` with where things stand and an errand id for wait_for_session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "request": { "type": "string", "description": "What to do, in full." },
                    "computer": computer,
                    "folders": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "The folders the session works in, by their whole paths on that computer: \
                                        one or several, the first its working folder. Each becomes one of its \
                                        projects if it is not yet. Leave it out to work in the one folder \
                                        that sessions with no project share."
                    },
                    "agent": {
                        "type": "string",
                        "description": "The agent/provider that does it, by its name or ID from list_computers or \
                                        list_agents (Claude Code, Codex, Antigravity). Leave it out for the one \
                                        that computer uses."
                    },
                    "model": {
                        "type": "string",
                        "description": "Optional model value or display name from list_agents for that provider \
                                        (e.g. \"claude-sonnet-4-6\" or \"Sonnet 4.6\"). Leave it out for the \
                                        provider's default model."
                    },
                    "effort": {
                        "type": "string",
                        "description": "Optional reasoning/effort choice from list_agents for that provider \
                                        (e.g. \"low\", \"medium\", \"high\"). Leave it out for its default."
                    },
                    "options": {
                        "type": "object",
                        "additionalProperties": { "type": "string" },
                        "description": "Optional map of additional provider option IDs to values from list_agents."
                    },
                    "seconds": seconds
                },
                "required": ["request"]
            }
        },
        {
            "name": MESSAGE,
            "description": "Says something to a session that is there already, on this computer or another, as \
                            the person would. If its agent is working, the message reaches it at once and it \
                            carries on with its work; otherwise it takes it as its next turn. Use it to ask another \
                            piece of work a question, tell it something it needs, or answer it. Its agent is told \
                            that the message is yours, and from which session. The person may be asked to allow \
                            this first. Returns when that turn has ended, with what its agent said, or after \
                            `seconds` with where it stands and an errand id for wait_for_session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session": { "type": "string", "description": "The session's id, as list_computers gives it." },
                    "message": { "type": "string", "description": "What to say to it, in full." },
                    "computer": computer,
                    "seconds": seconds
                },
                "required": ["session", "message"]
            }
        },
        {
            "name": CLAIM,
            "description": "Claims something only one session on this computer should use at a time, immediately \
                            before you use it: driving the simulator or the screen, a build that shares a target \
                            folder, pushing a branch. Other sessions may be working here at the same time. Keep \
                            claims at small time granularity: never claim a resource (such as \"the screen\" or \
                            \"iOS simulator\") while compiling, building, or preparing — only claim immediately \
                            before actually using the resource, and call release_claim as soon as that short step \
                            finishes. If another session holds it, this waits for it to be let go, and returns \
                            after `seconds` saying who holds it and why. Once yours, it stays yours until your \
                            turn ends or you release it with release_claim; the answer also says what other \
                            sessions hold.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "what": {
                        "type": "string",
                        "description": "The thing, in a few plain words, as another session would call it: \
                                        \"iOS simulator\", \"the screen\", \"Alton's target folder\", \
                                        \"pushing main in Alton\". Case and spacing do not count."
                    },
                    "why": {
                        "type": "string",
                        "description": "What you are doing with it, in one short sentence, for the sessions \
                                        waiting for it and the person."
                    },
                    "seconds": seconds
                },
                "required": ["what", "why"]
            }
        },
        {
            "name": RELEASE,
            "description": "Lets go of something you claimed, immediately as soon as the short step that needed \
                            it finishes, so that a session waiting for it goes on. What you hold is let go anyway \
                            when your turn ends, but never hold a claim through unrelated work, compiling, or \
                            building.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "what": {
                        "type": "string",
                        "description": "What you claimed. Leave it out to let go of everything you hold."
                    }
                }
            }
        },
        {
            "name": ALLOW,
            "description": "Asks the person to let this computer's agents do something its system asks a person \
                            about first: see the screen (\"screen\"), use the mouse and keyboard and read other \
                            apps (\"accessibility\"), or open protected folders (\"files\"). Call it as soon as \
                            the system refuses you one of those. The person is asked in Alton, on whichever device \
                            they hold; if they allow it, System Settings opens on this computer where it is turned \
                            on. Returns once it is allowed, once the person says not now, or after `seconds` while \
                            System Settings waits.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "permission": { "type": "string", "enum": ["screen", "accessibility", "files"] },
                    "why": { "type": "string", "description": "What it is needed for, in one plain sentence." },
                    "seconds": seconds
                },
                "required": ["permission"]
            }
        },
        {
            "name": DRAW,
            "description": "Shows a picture you draw, as SVG, in this session where the person reads your answer: \
                            how parts connect, a before and after, a flow, a timeline, a small chart. Use it when \
                            a picture explains better than words, in place of a Mermaid block for anything beyond a \
                            simple flowchart, and say in words what it shows too. Give one \
                            whole <svg> with a viewBox and no width or height, sized for a column about 640 wide. \
                            Draw with currentColor for lines and text, so it reads on light and dark backgrounds, \
                            and use at most a few soft colors for fills. No scripts, links or outside images.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "A few words saying what it shows." },
                    "svg": { "type": "string", "description": "The whole <svg> document." }
                },
                "required": ["title", "svg"]
            }
        },
        {
            "name": CANVAS_OPEN,
            "description": "Opens or replaces an interactive HTML canvas in Alton's Right Stage (docked beside \
                            the conversation on desktop, sheet on mobile). Use this for interactive prototypes, \
                            dashboards, calculators, rich visualizers, tables, or tools the person can manipulate; \
                            use `draw` for simple static inline SVG sketches. Canvases are strictly offline by \
                            default (CSP blocks external network requests and CDNs), so write self-contained \
                            HTML/CSS/JS. Style with Alton's injected CSS variables (`var(--alton-bg)`, \
                            `var(--alton-fg)`, `var(--alton-card)`, `var(--alton-muted)` for subtle \
                            surfaces, `var(--alton-muted-fg)` for secondary text, `var(--alton-accent)`, \
                            `var(--alton-accent-fg)` for text on accent, `var(--alton-border)`) so it \
                            adapts to light and dark mode. \
                            Use `window.alton.state`, `window.alton.onState(fn)`, `window.alton.setState(patch)` \
                            (persists state without waking you), and `window.alton.emit(action, payload)` \
                            (use action `\"send\"` with a string message to send a reply into this session).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Stable lowercase slug (a-z, 0-9, -, _), e.g. `pricing-calc`."
                    },
                    "title": { "type": "string", "description": "Short human-readable title shown in Stage." },
                    "html": { "type": "string", "description": "Self-contained HTML document (offline, no CDN links)." },
                    "state": { "description": "Optional initial JSON state exposed as `window.alton.state`." },
                    "focus": {
                        "type": "string",
                        "enum": ["auto", "passive"],
                        "description": "Whether to auto-open Stage on creation (default `auto`) or stay passive."
                    }
                },
                "required": ["id", "title", "html"]
            }
        },
        {
            "name": CANVAS_UPDATE,
            "description": "Updates an existing canvas by `id`. Pass `state` to push live JSON data via \
                            `window.alton.onState` without reloading the WebView; pass `patches` (targeted \
                            `{ find, replace }` edits) or `html` to change the markup.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "The canvas slug to update." },
                    "title": { "type": "string", "description": "Optional new title." },
                    "html": { "type": "string", "description": "Optional full replacement HTML." },
                    "patches": {
                        "type": "array",
                        "description": "Optional targeted find/replace edits applied in order to the HTML.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "find": { "type": "string" },
                                "replace": { "type": "string" }
                            },
                            "required": ["find", "replace"]
                        }
                    },
                    "state": { "description": "Optional JSON merge-patch applied to `window.alton.state`." }
                },
                "required": ["id"]
            }
        },
        {
            "name": CANVAS_READ,
            "description": "Reads the current revision, JSON state, and recent user events emitted from a canvas.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "The canvas slug to read." },
                    "include_html": {
                        "type": "boolean",
                        "description": "Include the full HTML source (default false)."
                    }
                },
                "required": ["id"]
            }
        },
        {
            "name": WAIT,
            "description": "Waits for something asked with start_session or message_session that had not \
                            finished: returns when it has, or after `seconds` with where it stands.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "errand": { "type": "string", "description": "The errand id given back." },
                    "seconds": seconds
                },
                "required": ["errand"]
            }
        },
        {
            "name": LINK_GITHUB,
            "description": "Links a GitHub pull request or issue to this session so it appears in Alton's \
                            Results tray and GitHub browser (and attaches PR Watch for pull requests). Link one as \
                            soon as you work on it, so the person can follow it in Alton.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["pull_request", "issue"] },
                    "number": { "type": "integer", "description": "The PR or issue number." },
                    "title": { "type": "string", "description": "Optional title (fetched automatically if omitted)." },
                    "url": { "type": "string", "description": "Optional web URL (fetched automatically if omitted)." }
                },
                "required": ["kind", "number"]
            }
        },
        {
            "name": WATCH_PR,
            "description": "Watches a pull request for CI failures, merge conflicts, new review comments, and \
                            ready-to-merge state: use it, with read_ci_logs, while waiting on checks. Automatically wakes this session on merge conflicts; surfaces \
                            offer cards for CI failures and review comments unless auto_wake=true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "number": { "type": "integer", "description": "PR number (defaults to this session's linked PR)." },
                    "auto_wake": { "type": "boolean", "description": "Whether to wake this session automatically." }
                }
            }
        },
        {
            "name": UNWATCH_PR,
            "description": "Stops PR Watch for this session. The PR stays linked.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": CI_LOGS,
            "description": "Reads the tail of failing GitHub Actions logs for this session's PR or pushed commit.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "check": { "type": "string", "description": "Optional workflow or check name substring." },
                    "tail_lines": { "type": "integer", "description": "Lines from the end (default 200, max 2000)." }
                }
            }
        },
        {
            "name": GH_APPROVAL,
            "description": "Asks the person in Alton (via a one-tap confirmation card) before merging a PR or \
                            submitting an approve/request-changes review: use it in place of gh pr merge or gh pr \
                            review --approve. Refuses if the PR moved from \
                            expected_head_sha.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["merge", "approve", "request_changes", "comment"] },
                    "number": { "type": "integer", "description": "Pull request number." },
                    "expected_head_sha": { "type": "string", "description": "Head commit SHA you verified." },
                    "method": { "type": "string", "enum": ["squash", "merge", "rebase"], "description": "For merge (default squash)." },
                    "summary": { "type": "string", "description": "Short plain summary shown on the person's card." },
                    "body": { "type": "string", "description": "Review comment body (for review actions)." },
                    "seconds": seconds
                },
                "required": ["action", "number", "expected_head_sha"]
            }
        },
        {
            "name": RUN_ON_COMPUTER,
            "description": "Runs a shell command directly on a paired computer (macOS, Windows, or Linux) without \
                            needing an AI agent installed there. Optionally syncs this session's git repository \
                            (HEAD + uncommitted edits) via a git bundle into a fresh clone or warm worktree on the \
                            target computer, and downloads any files matching `artifacts` globs back into this \
                            session's received folder. The person is asked to approve the command unless they \
                            pre-approved that computer. Returns exit code, output tail, and received file paths, or \
                            a job id for wait_for_job if still running after `seconds`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "computer": computer,
                    "command": { "type": "string", "description": "The shell command to run on the target computer." },
                    "folder": {
                        "type": "string",
                        "description": "Optional path on the target computer. If `sync` is true and this is an \
                                        existing git repo, Alton reuses a warm detached worktree there so build \
                                        caches stay warm; if `sync` is false, the command runs directly in this folder."
                    },
                    "shell": {
                        "type": "string",
                        "enum": ["default", "powershell", "cmd", "sh"],
                        "description": "Shell to use on the target computer (default: sh on macOS/Linux, PowerShell on Windows)."
                    },
                    "sync": {
                        "type": "boolean",
                        "description": "Whether to bundle and sync this session's git repo + uncommitted changes to the target computer first (default: true)."
                    },
                    "artifacts": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Relative glob patterns (e.g. [\"build/*.dmg\", \"build/**/*.ipa\"]) of files to bring back to this computer."
                    },
                    "timeout_seconds": {
                        "type": "integer",
                        "description": "Hard timeout for the remote command in seconds (default 1800, max 14400)."
                    },
                    "seconds": seconds
                },
                "required": ["computer", "command"]
            }
        },
        {
            "name": WAIT_FOR_JOB,
            "description": "Waits for a remote command started with run_on_computer to finish, returning its status, \
                            output tail, and any downloaded artifact paths.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "job": { "type": "string", "description": "The job id returned by run_on_computer." },
                    "seconds": seconds
                },
                "required": ["job"]
            }
        },
        {
            "name": STOP_JOB,
            "description": "Stops a running remote command started with run_on_computer and kills its process tree.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "job": { "type": "string", "description": "The job id returned by run_on_computer." }
                },
                "required": ["job"]
            }
        },
        {
            "name": LIST_TERMINALS,
            "description": "Lists open terminals in Alton on this computer (id, title, folder, command, session, \
                            and whether each is running or ended).",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": READ_TERMINAL,
            "description": "Reads recent plain-text output from an open terminal in Alton on this computer (ANSI \
                            stripped). Omit terminal to read the most recently active shell for this session or \
                            computer.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "terminal": {
                        "type": "string",
                        "description": "Optional terminal id from list_terminals. Omit for the active or most recent shell."
                    },
                    "tail_lines": {
                        "type": "integer",
                        "description": "Lines from the end (default 200, max 2000)."
                    }
                }
            }
        },
        {
            "name": START_DEV_SERVER,
            "description": "Starts a long-running dev server inside an Alton-managed terminal for this session \
                            (auto-allowed within this session's workspace folders). Waits up to `wait_seconds` \
                            (default 15, max 60) until a loopback port (1024+) starts listening, `ready_pattern` \
                            appears in output, or the process exits early. Returns `terminal_id` (use \
                            `read_terminal` for ongoing logs), detected `http://localhost:<port>` URL, status, \
                            `allow_tunnels`, and startup output. Reusing `name` in this session stops and replaces \
                            the previous server with that name. Alton shows running dev servers in the session UI, \
                            tunnels their `http://localhost:<port>` links on paired desktops when Allow localhost \
                            previews is enabled, and cleans them up when the session settles.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "Shell command to start the dev server (e.g. \"npm run dev\", \"vite --port 5173\", \"python3 -m http.server 8000\")."
                    },
                    "name": {
                        "type": "string",
                        "description": "Short display label shown in Alton's UI (e.g. \"web\", \"api\")."
                    },
                    "cwd": {
                        "type": "string",
                        "description": "Optional working directory inside this session's workspace folders (absolute or relative to the session's first folder)."
                    },
                    "port": {
                        "type": "integer",
                        "minimum": 1024,
                        "maximum": 65535,
                        "description": "Optional expected loopback port (1024+). If omitted, Alton auto-detects it from server output."
                    },
                    "ready_pattern": {
                        "type": "string",
                        "description": "Optional case-insensitive text substring in output that signals the server is ready."
                    },
                    "wait_seconds": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 60,
                        "description": "Seconds to wait for readiness before returning (default 15, max 60)."
                    }
                },
                "required": ["command"]
            }
        },
        {
            "name": STOP_DEV_SERVER,
            "description": "Stops one dev server (by `target` terminal_id or name) or all dev servers belonging to \
                            this session, killing their process trees.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "description": "Optional terminal id (e.g. \"t4\") or dev server name (e.g. \"web\") to stop. Omit to stop all dev servers in this session."
                    }
                }
            }
        },
        {
            "name": LIST_ROLES,
            "description": "Lists the @role sidecar sessions (such as @reviewer or @brainstormer) currently bound \
                            to this session in Alton's Right Stage, with their provider, status, and output preview.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": READ_ROLE_RESULT,
            "description": "Reads the latest result (and optional conversation history) from a right-side @role \
                            sidecar bound to this session (e.g. 'reviewer' or 'brainstormer'). Use this when the \
                            person refers to feedback, a review, or brainstorm results on the right side.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "role": {
                        "type": "string",
                        "description": "The @role handle without '@' (e.g. 'reviewer', 'brainstormer')."
                    },
                    "include_history": {
                        "type": "boolean",
                        "description": "Include the full back-and-forth history of the role thread (default false)."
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

fn role_config_tools() -> [Value; 2] {
    [
        json!({
            "name": LIST_ROLE_CONFIGS,
            "description": "Lists all configured @role definitions on this computer (from roles.json) along with \
                            installed and enabled agent IDs that can be assigned to a role. Use this before calling \
                            configure_role so you know existing roles and valid agent IDs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_templates": {
                        "type": "boolean",
                        "description": "Also include uninstalled built-in/optional role templates (default false)."
                    }
                }
            }
        }),
        json!({
            "name": CONFIGURE_ROLE,
            "description": "Proposes creating, updating, or deleting a @role in Alton's roles.json via a one-tap \
                            confirmation card with an expandable prompt view. For updates, omitted fields keep their \
                            current values. Nothing is persisted unless the person approves.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["save", "delete"],
                        "description": "Whether to create/update a role ('save') or delete an existing one ('delete')."
                    },
                    "handle": {
                        "type": "string",
                        "description": "Role handle without '@' (1-32 lowercase letters, digits, '-' or '_', starting with a letter; not w12/all/main)."
                    },
                    "label": {
                        "type": "string",
                        "description": "Short display label (e.g. 'Security Auditor'). Defaults to capitalized handle on create."
                    },
                    "agent": {
                        "type": ["string", "null"],
                        "description": "Installed agent ID from list_role_configs, or null/'auto' for Auto (picks another agent)."
                    },
                    "access": {
                        "type": "string",
                        "enum": ["read_only", "workspace"],
                        "description": "Permission boundary. Defaults to 'read_only'."
                    },
                    "context_mode": {
                        "type": "string",
                        "enum": ["diff_and_goal", "repo_only", "recent_summary"],
                        "description": "What Alton packs automatically when invoking this role. Defaults to 'diff_and_goal'."
                    },
                    "system_prompt": {
                        "type": "string",
                        "description": "Instructions telling this role how to inspect and respond."
                    },
                    "default_ask": {
                        "type": "string",
                        "description": "Default prompt used when the person sends a bare @handle."
                    },
                    "hooks": {
                        "type": "array",
                        "description": "Lifecycle hook overrides; omitted events stay unchanged on update (or off on create).",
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
                        "description": "One-sentence plain summary of why this change is proposed, shown on the confirmation card."
                    },
                    "seconds": {
                        "type": "integer",
                        "description": "How long to wait for the person to respond (default 50, max 600)."
                    }
                },
                "required": ["action", "handle"]
            }
        }),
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
    let again = format!("Call {WAIT_FOR_JOB} with job \"{id}\" to keep waiting, or {STOP_JOB} to cancel it.");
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

fn listed(computers: &[Described]) -> String {
    let mut all = Vec::new();
    for computer in computers {
        let who = if computer.here { format!("{} (this computer)", computer.name) } else { computer.name.clone() };
        let Some(why) = &computer.unreached else {
            let mut told = vec![format!("{who}, {}", if computer.system.is_empty() { "?" } else { &computer.system })];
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
            if computer.projects.is_empty() {
                told.push("  Projects: none".to_owned());
            } else {
                told.push("  Projects:".to_owned());
                told.extend(computer.projects.iter().map(|project| format!("  - {}: {}", project.name, project.path)));
            }
            if !computer.sessions.is_empty() {
                told.push("  Latest sessions:".to_owned());
                told.extend(computer.sessions.iter().map(|session| {
                    let title = session.title.split_whitespace().collect::<Vec<_>>().join(" ");
                    let says = session.says.split_whitespace().collect::<Vec<_>>().join(" ");
                    let by = if session.agent.is_empty() { String::new() } else { format!(", {}", session.agent) };
                    format!("  - {} \u{201c}{title}\u{201d} ({}{by}): {says}", session.id.0, standing(session.state))
                }));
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
            all.push(told.join("\n"));
            continue;
        };
        all.push(format!("{who}: not reached. {why}"));
    }
    let more = if computers.iter().any(|computer| !computer.here) {
        String::new()
    } else {
        "\n\nNo other computer is paired with this one. The person pairs one in Alton's Settings, under Devices."
            .to_owned()
    };
    format!(
        "{}{more}\n\nInspect full model lists and options with {LIST_AGENTS}, start work with {START}, or say something to a session with {MESSAGE}.",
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
            let answer = alton_client::ask_once(home, Call::Survey {})?;
            let computers: Vec<Described> = serde_json::from_value(answer["computers"].clone()).unwrap_or_default();
            Ok((listed(&computers), None))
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
            let number = given["number"].as_u64();
            let auto_wake = given["auto_wake"].as_bool();
            let call = Call::GitHubWatchPr { session: session.clone(), number, auto_wake, watch: true };
            alton_client::ask_once(home, call)?;
            let mode = if auto_wake == Some(true) { " (auto-wake on)" } else { "" };
            Ok((format!("Watching pull request{mode}."), None))
        }
        UNWATCH_PR => {
            let call = Call::GitHubWatchPr { session: session.clone(), number: None, auto_wake: None, watch: false };
            alton_client::ask_once(home, call)?;
            Ok(("Stopped watching pull request; it stays linked.".to_owned(), None))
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
        WAIT_FOR_JOB => {
            let answer = alton_client::ask_once(home, Call::AwaitRemoteJob { job: text("job")?, wait })?;
            let job: RemoteJob = serde_json::from_value(answer["remote_job"].clone()).map_err(|e| e.to_string())?;
            Ok((told_job(&job), None))
        }
        STOP_JOB => {
            let answer = alton_client::ask_once(home, Call::StopRemoteJob { job: text("job")? })?;
            let job: RemoteJob = serde_json::from_value(answer["remote_job"].clone()).map_err(|e| e.to_string())?;
            Ok((told_job(&job), None))
        }
        LIST_TERMINALS => {
            let answer = alton_client::ask_once(home, Call::Terminals {})?;
            let shells: Vec<Shell> = serde_json::from_value(answer["terminals"].clone()).unwrap_or_default();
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
        other => Err(format!("Alton has no tool called {other}.")),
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

fn filtered_tools(disabled: &std::collections::HashSet<String>) -> Value {
    let mut list = tools();
    if !disabled.is_empty()
        && let Some(items) = list.as_array_mut()
    {
        items.retain(|item| item["name"].as_str().is_none_or(|name| !disabled.contains(name)));
    }
    list
}

#[cfg(test)]
fn answer(message: &Value, call: impl Fn(&Value) -> Result<(String, Option<Errand>), String>) -> Option<Value> {
    answer_with_disabled(message, &std::collections::HashSet::new(), call)
}

fn answer_with_disabled(
    message: &Value,
    disabled: &std::collections::HashSet<String>,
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
        "tools/list" => json!({ "tools": filtered_tools(disabled) }),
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
    let disabled = disabled_from_env();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { return };
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        if let Some(reply) = answer_with_disabled(&message, &disabled, |params| call(home, &session, params)) {
            let mut out = std::io::stdout().lock();
            if writeln!(out, "{reply}").and_then(|()| out.flush()).is_err() {
                return;
            }
        }
    }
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
                WAIT,
                LINK_GITHUB,
                WATCH_PR,
                UNWATCH_PR,
                CI_LOGS,
                GH_APPROVAL,
                RUN_ON_COMPUTER,
                WAIT_FOR_JOB,
                STOP_JOB,
                LIST_TERMINALS,
                READ_TERMINAL,
                START_DEV_SERVER,
                STOP_DEV_SERVER,
                LIST_ROLES,
                READ_ROLE_RESULT,
                LIST_ROLE_CONFIGS,
                CONFIGURE_ROLE,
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
    fn each_computer_is_told_with_its_agents_projects_and_sessions_and_one_not_reached_says_why() {
        let session = SessionSummary {
            role_hooks_muted: false,
            pinned: false,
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
            "The Mac (this computer), macOS\n  Agents: Claude Code (its usual), Codex\n  Projects:\n  - web: \
             /Users/me/web\n  Latest sessions:\n  - w2 \u{201c}Fix the tax totals\u{201d} (done, Codex): Fixed them.\n\n\
             The studio PC: not reached. It did not answer.\n\nInspect full model lists and options with list_agents, \
             start work with start_session, or say something to a session with message_session."
        );
        assert!(listed(&[mac]).contains("No other computer is paired with this one."));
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
    fn canvas_tools_are_listed_and_auto_allowed() {
        let listed = tools();
        let names: Vec<&str> = listed.as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
        assert!(names.contains(&CANVAS_OPEN));
        assert!(names.contains(&CANVAS_UPDATE));
        assert!(names.contains(&CANVAS_READ));
        assert_eq!(auto_allow(&json!({ "name": "mcp__alton__canvas_open" })), Some("Opening canvas\u{2026}"));
        assert_eq!(auto_allow(&json!({ "name": "mcp__alton__canvas_update" })), Some("Updating canvas\u{2026}"));
        assert_eq!(auto_allow(&json!({ "name": "mcp__alton__canvas_read" })), Some("Reading canvas\u{2026}"));
        assert_eq!(
            auto_allow(&json!({ "name": "mcp__alton__start_dev_server" })),
            Some("Starting dev server\u{2026}")
        );
        assert_eq!(
            auto_allow(&json!({ "name": "mcp__alton__stop_dev_server" })),
            Some("Stopping dev server\u{2026}")
        );
        assert_eq!(auto_allow_read_only(&json!({ "name": "mcp__alton__start_dev_server" })), None);
        assert_eq!(auto_allow_read_only(&json!({ "name": "mcp__alton__stop_dev_server" })), None);
    }
}
