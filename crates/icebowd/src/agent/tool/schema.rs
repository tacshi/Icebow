//! MCP JSON schema declarations and environment-based filtering for Icebow's built-in tools.

use serde_json::{Value, json};

use super::{
    ALLOW, BOARD, BROWSE_MAIN_FILES, CANVAS_OPEN, CANVAS_READ, CANVAS_UPDATE, CI_LOGS, CLAIM, CONSULT,
    DISABLED_TOOLS_ENV, DRAW, GH_APPROVAL, LINK_GITHUB, LIST, LIST_AGENTS, LIST_REX, LIST_SIDECARS, LIST_TERMINALS,
    MESSAGE, MESSAGE_REX, PREVIEW_ACT, PREVIEW_CONSOLE, PREVIEW_INSPECT, PREVIEW_OPEN, READ_MAIN, READ_MAIN_DIFF,
    READ_MAIN_FILE, READ_REX, READ_SIDECAR, READ_TERMINAL, RELEASE, REMOTE_JOB, RUN_ON_COMPUTER, START,
    START_DEV_SERVER, START_REX, STOP_DEV_SERVER, WAIT, WATCH_BACKGROUND, WATCH_PR, forge, plugin_mcp, schedules,
};

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn tools() -> Value {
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
                            live resources (CPU/load, free RAM, free disk, CUDA GPU util/VRAM, battery), notes, \
                            operational config (auto-allow, keep-awake, tunnels, roles, plugins), enabled agents \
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
                    "capability": {
                        "type": "string",
                        "description": "Optional capability/platform filter (e.g. \"cuda\", \"ios-sim\", \"docker\", \"metal\", \"macos\", \"linux\")."
                    },
                    "running_only": {
                        "type": "boolean",
                        "description": "Return only status/config, running sessions, active remote jobs, and claims (omits projects and finished sessions)."
                    },
                    "project": {
                        "type": "string",
                        "description": "Optional project name or canonical path filter for returned sessions."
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
            "description": "Starts a new independent session with its own agent (for parallel PR tracks, working on \
                            another computer, in other folders, or with another agent/model). Include full context—the \
                            new agent sees none of this chat—and ask it to hand over any needed files. Supports \
                            isolated git worktrees via worktree: \"new\" and resource-aware routing via agent: \"auto\" \
                            and computer: \"auto\" (with optional `capability`). May prompt the person. Returns the \
                            reply, or an errand id for wait_for_session after `seconds`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "request": { "type": "string", "description": "Full task instructions." },
                    "computer": {
                        "type": "string",
                        "description": "Computer name from list_computers, \"auto\" to pick the best online computer by capability/resources/load/quota, or omit for this computer."
                    },
                    "capability": {
                        "type": "string",
                        "description": "Required computer capability/platform (e.g. \"cuda\", \"ios-sim\", \"docker\", \"metal\"). Combine with computer: \"auto\" to route across paired computers, or omit computer to require it on this computer."
                    },
                    "folders": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Absolute paths on that computer (first is working dir); omit for the shared no-project folder (or this session's project repositories when worktree is \"new\" on this computer)."
                    },
                    "worktree": {
                        "type": "string",
                        "enum": ["share", "new"],
                        "description": "\"share\" (default) works directly in `folders`; \"new\" creates a fresh isolated git worktree and branch from the current branch."
                    },
                    "report": {
                        "type": "boolean",
                        "description": "When true (default), Icebow logs how each of its turns ended on the team board, and wakes you with it unless you already have the result (from waiting for it, or from a message it sent you)."
                    },
                    "agent": {
                        "type": "string",
                        "description": "Provider name/ID from list_agents, \"auto\" to pick the healthiest/least-loaded provider with headroom, or omit for default."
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
                    "session": { "type": "string", "description": "Session id from list_computers (e.g. \"w-4k9m2x\"). Omit `computer` to auto-route unique session ids across paired computers." },
                    "message": { "type": "string", "description": "Message text." },
                    "computer": computer,
                    "seconds": seconds
                },
                "required": ["session", "message"]
            }
        },
        {
            "name": CLAIM,
            "description": "Claims an exclusive local resource (screen, simulator, branch push) right before use. \
                            Waits if held, or returns holder after `seconds`. Auto-releases on turn end; call \
                            release_claim immediately after short steps (never hold screen/simulator claims while \
                            building or preparing). Replies with this computer's live load (free RAM, CPU).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "what": {
                        "type": "string",
                        "description": "Plain resource name (case/spacing ignored), e.g. \"iOS simulator\", \"the screen\", \"pushing main in Icebow\"."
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
            "description": "Prompts the person in Icebow (opening System Settings if approved) when the OS denies \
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
            "description": "Opens or replaces an offline interactive HTML canvas—rendered inline as an interactive \
                            card in the chat timeline by default (with an 'Open in side panel' action), or docked in \
                            the side panel when `display` is `stage` (use `draw` for static SVG). CSP blocks external \
                            requests/CDNs—inline all HTML/CSS/JS. Style with Icebow CSS vars (`--icebow-bg`, \
                            `--icebow-fg`, `--icebow-card`, `--icebow-muted`, `--icebow-muted-fg`, `--icebow-accent`, \
                            `--icebow-accent-fg`, `--icebow-border`) and keep layouts responsive for both inline cards \
                            and narrow mobile screens (avoid fixed-width overflow). Bridge: `window.icebow.state`, \
                            `onState(fn)`, `setState(patch)` (persists silently), `emit(\"send\", msg)` (replies in chat).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Lowercase slug (a-z, 0-9, -, _), e.g. `pricing-calc`."
                    },
                    "title": { "type": "string", "description": "Title shown in the inline card header and Stage." },
                    "html": { "type": "string", "description": "Self-contained offline HTML document." },
                    "state": { "description": "Initial JSON for `window.icebow.state`." },
                    "display": {
                        "type": "string",
                        "enum": ["inline", "stage"],
                        "description": "Show inline in the conversation (`inline`, default) or docked in the side panel (`stage`)."
                    },
                    "height": {
                        "type": "integer",
                        "description": "Optional initial inline card height in px (160..=720); inline cards also auto-fit content."
                    },
                    "focus": {
                        "type": "string",
                        "enum": ["auto", "passive"],
                        "description": "Whether to auto-open the side panel (`auto`, default for `stage`) or stay `passive` (default for `inline`)."
                    }
                },
                "required": ["id", "title", "html"]
            }
        },
        {
            "name": CANVAS_UPDATE,
            "description": "Updates an existing canvas: `state` pushes JSON via `window.icebow.onState` without \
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
                    "state": { "description": "JSON merge-patch for `window.icebow.state`." }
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
                            in Icebow's side panel Preview WebView and waits for initial load. Use for \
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
                        "description": "Auto-open the side panel (`auto`, default) or stay `passive`."
                    }
                },
                "required": ["url"]
            }
        },
        {
            "name": PREVIEW_INSPECT,
            "description": "Inspects the live side panel dev preview DOM: returns URL, title, viewport, \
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
                            requests from the live side panel dev preview.",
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
            "description": "Interacts with the live side panel loopback dev preview: `click`, `fill`, `select`, \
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
                    "repo": { "type": "string", "description": "GitHub repository slug (owner/repo) when the session spans multiple repositories." },
                    "title": { "type": "string", "description": "Title (auto-fetched if omitted)." },
                    "url": { "type": "string", "description": "Web URL (auto-fetched if omitted)." }
                },
                "required": ["kind", "number"]
            }
        },
        {
            "name": WATCH_PR,
            "description": "Starts or stops PR Watch for CI failures, conflicts, review comments, and \
                            merge-readiness. On your PRs, auto-wakes on merge conflicts and CI failures \
                            (up to 3 attempts before surfacing a Fix CI offer card); surfaces offer cards \
                            for others' PRs and review comments unless `auto_wake: true`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "number": { "type": "integer", "description": "PR number (defaults to linked PR)." },
                    "auto_wake": { "type": "boolean", "description": "Wake session automatically on trusted review comments and extend CI-fix auto-wake retries." },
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
            "description": "Requests one-tap user approval in Icebow to merge a PR or submit a review (use instead of \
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
                    "summary": {
                        "type": "string",
                        "description": "Short 2-6 word label shown in the activity timeline (e.g. \"Inspect host logs\", \"Run Windows tests\")."
                    },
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
            "description": "Lists open Icebow terminals on this computer (id, title, folder, command, session, running/ended).",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": READ_TERMINAL,
            "description": "Reads recent plain-text output (ANSI stripped) from an open Icebow terminal.",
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
            "description": "Starts a dev server in a managed Icebow terminal (auto-allowed in workspace). Waits for a \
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
            "name": CONSULT,
            "description": "Consults a provider/model (same or different provider) in a fresh side panel sidecar bound \
                            to this session (read-only by default, reusing one persistent thread per provider until \
                            `reset: true`). Useful both for cross-provider second opinions and for fresh-context or \
                            different-model checks when only one provider is installed. Call `list_agents` first for \
                            available providers, models, and effort levels.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": {
                        "type": "string",
                        "description": "Provider handle, ID, or name from `list_agents` (e.g. \"codex\", \"claude\", \"codex-acp\")."
                    },
                    "computer": {
                        "type": "string",
                        "description": "Optional paired computer name or host ID when the provider lives on another computer (always read-only). Omit for this computer."
                    },
                    "request": {
                        "type": "string",
                        "description": "Full question or task for the sidecar."
                    },
                    "model": {
                        "type": "string",
                        "description": "Optional model ID or display name from `list_agents`; omit for provider default."
                    },
                    "effort": {
                        "type": "string",
                        "description": "Optional reasoning/effort level from `list_agents`; omit for default."
                    },
                    "access": {
                        "type": "string",
                        "enum": ["read_only", "workspace"],
                        "description": "Permission boundary (default \"read_only\")."
                    },
                    "context_mode": {
                        "type": "string",
                        "enum": ["auto", "diff_and_goal", "repo_only", "recent_summary"],
                        "description": "Workspace context packed automatically (default \"auto\")."
                    },
                    "reset": {
                        "type": "boolean",
                        "description": "Start a fresh sidecar thread instead of continuing the existing one (default false)."
                    },
                    "seconds": seconds
                },
                "required": ["agent", "request"]
            }
        },
        {
            "name": LIST_SIDECARS,
            "description": "Lists `@provider` sidecars bound to this session in the side panel (provider, model, access, status, preview).",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": READ_SIDECAR,
            "description": "Reads the latest output (and optional history) from a side panel provider sidecar (e.g. `codex`, `claude`).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": {
                        "type": "string",
                        "description": "Provider handle, ID, or name without `@`."
                    },
                    "include_history": {
                        "type": "boolean",
                        "description": "Include full thread history (default false)."
                    }
                },
                "required": ["agent"]
            }
        },
        {
            "name": READ_MAIN,
            "description": "Reads the latest reply (and optional conversation history) from the parent Main session that this sidecar sits beside.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_history": {
                        "type": "boolean",
                        "description": "Include parent session conversation history (default false)."
                    }
                }
            }
        }
    ]) {
        Value::Array(items) => items,
        _ => Vec::new(),
    };
    list.extend(sidecar_workspace_tools());
    list.push(watch_background_schema());
    list.extend(rex_tools());
    list.push(board_schema());
    list.push(forge::schema());
    list.extend(schedules::schemas());
    list.push(plugin_mcp::propose_plugin_schema());
    Value::Array(list)
}

fn sidecar_workspace_tools() -> Vec<Value> {
    vec![
        json!({
            "name": READ_MAIN_DIFF,
            "description": "Reads the live git diff (branch commits, uncommitted edits, and untracked files) from the parent Main session's workspace, even when the parent session is running on another paired computer. Pass `file` to fetch the full diff for one changed file.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file": {
                        "type": "string",
                        "description": "Optional relative file path inside the parent workspace to return the full diff (or full contents if untracked) for that one file."
                    },
                    "project": {
                        "type": "integer",
                        "description": "Optional 0-based repository index for multi-repo sessions (default 0)."
                    },
                    "turn": {
                        "type": "integer",
                        "description": "Optional specific turn number from the parent session; omit for cumulative live session changes."
                    }
                }
            }
        }),
        json!({
            "name": READ_MAIN_FILE,
            "description": "Reads a file from the parent Main session's live workspace or artifacts (works across paired computers). Supports optional 1-based line slicing via `start_line`/`end_line` or `#L10-L80` in `path`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Relative path inside the parent workspace (e.g. \"crates/icebowd/src/host/mod.rs\") or an artifact path."
                    },
                    "start_line": {
                        "type": "integer",
                        "description": "Optional 1-based first line to include."
                    },
                    "end_line": {
                        "type": "integer",
                        "description": "Optional 1-based last line to include (inclusive)."
                    }
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": BROWSE_MAIN_FILES,
            "description": "Lists files in a directory or searches file paths inside the parent Main session's live workspace (works across paired computers).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Optional relative directory path inside the parent workspace (omit for workspace root)."
                    },
                    "query": {
                        "type": "string",
                        "description": "Optional filename/path substring to search across the parent workspace."
                    }
                }
            }
        }),
    ]
}

fn board_schema() -> Value {
    json!({
        "name": BOARD,
        "description": "Shared team board for this session and any sessions started from it across computers. \
                        Use `action: \"read\"` to inspect board posts plus the full team roster (provider, model, \
                        computer, branch, status, and tasks of each member). Use `action: \"post\"` to share \
                        what teammates need, as a decision, a finding, or a blocker; `@<session_id>`, `@parent`, \
                        `@root`, or `@all` wakes mentioned team members across computers, and a post without one \
                        wakes nobody. Icebow logs how each member's turn ended by itself.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["read", "post"],
                    "description": "\"read\" returns the team roster and board posts; \"post\" appends a message and wakes `@mentioned` members."
                },
                "message": {
                    "type": "string",
                    "description": "Message text to post (required when action is \"post\"). Use `@<session_id>`, `@parent`, `@root`, or `@all` to wake teammates."
                },
                "since": {
                    "type": "integer",
                    "description": "Optional post sequence number for incremental reads (`action: \"read\"`)."
                }
            },
            "required": ["action"]
        }
    })
}

fn watch_background_schema() -> Value {
    json!({
        "name": WATCH_BACKGROUND,
        "description": "Watches a long-running GitHub Actions workflow/release build (`kind: \"workflow\"`) or \
                        workspace command (`kind: \"command\"`) in the background, surfaces live status and logs in \
                        Icebow's Background Tasks UI (keeping this session visibly Working), and automatically \
                        wakes this session when it finishes. Use this instead of ending a turn promising to \
                        continue later.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "kind": {
                    "type": "string",
                    "enum": ["workflow", "command"],
                    "description": "\"workflow\" watches a GitHub Actions run via `gh`; \"command\" runs a workspace shell command in the background."
                },
                "name": {
                    "type": "string",
                    "description": "Short label shown in Background Tasks (e.g. \"Release v2026.12.1\")."
                },
                "run_id": {
                    "type": "integer",
                    "description": "GitHub Actions workflow run id (for `kind: \"workflow\"`); omit to pick the active/latest run matching `workflow`/`branch`."
                },
                "workflow": {
                    "type": "string",
                    "description": "Optional workflow name or filename filter (e.g. \"release.yml\")."
                },
                "branch": {
                    "type": "string",
                    "description": "Optional branch or tag filter for `kind: \"workflow\"`."
                },
                "repo": {
                    "type": "string",
                    "description": "Optional GitHub repo slug (`owner/repo`); defaults to this session's repo."
                },
                "command": {
                    "type": "string",
                    "description": "Shell command to run in the background (for `kind: \"command\"`)."
                },
                "cwd": {
                    "type": "string",
                    "description": "Working directory inside workspace folders (for `kind: \"command\"`)."
                },
                "on_done": {
                    "type": "string",
                    "description": "Short reminder of what to do next when Icebow wakes this session after completion."
                },
                "wake_on_done": {
                    "type": "boolean",
                    "description": "Automatically wake this session when the watch finishes (default true)."
                },
                "timeout_seconds": {
                    "type": "integer",
                    "minimum": 30,
                    "maximum": 14400,
                    "description": "Max watch duration in seconds (default 7200, max 14400)."
                },
                "stop": {
                    "type": "boolean",
                    "description": "Set true to stop an active background watch (`task` id, or all watches if omitted)."
                },
                "task": {
                    "type": "string",
                    "description": "Watch task id to stop when `stop: true`."
                }
            }
        }
    })
}

fn rex_tools() -> [Value; 4] {
    [
        json!({
            "name": LIST_REX,
            "description": "Lists configured Rex servers connected over built-in Tailscale, along with their live \
                            sessions, terminal blocks, working directories, titles, and OSC 7501 agent statuses \
                            (idle, working, blocked, done, error). Rex panes can reply back to Icebow using \
                            `rex -C icebow do icebow.message_session`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "host": {
                        "type": "string",
                        "description": "Optional Rex host label, id, or Tailscale hostname to filter by; omit for all."
                    }
                }
            }
        }),
        json!({
            "name": MESSAGE_REX,
            "description": "Sends a message or prompt to a terminal block on a connected Rex server over built-in \
                            Tailscale. Multiline prompts are wrapped in bracketed paste so TUI coding agents do not \
                            submit early. By default submits with Enter (`submit: true`) and watches OSC 7501 status \
                            (`notify_on_done: true`) to wake this session automatically when the Rex pane finishes \
                            or blocks. Pass `seconds` (1..=90) to wait inline for completion and output. Set \
                            `include_reply_hint: true` when messaging a coding agent in Rex so it knows how to call \
                            back into this Icebow session directly.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "host": {
                        "type": "string",
                        "description": "Rex host label, id, or Tailscale hostname from list_rex (optional if only one Rex server is connected)."
                    },
                    "session": {
                        "type": "string",
                        "description": "Rex session label or session_id from list_rex."
                    },
                    "block": {
                        "type": "string",
                        "description": "Optional Rex block label or block_id; omit to target the active window's focused terminal."
                    },
                    "message": {
                        "type": "string",
                        "description": "Text or prompt to send to the Rex terminal."
                    },
                    "submit": {
                        "type": "boolean",
                        "description": "Press Enter after sending `message` (default true)."
                    },
                    "notify_on_done": {
                        "type": "boolean",
                        "description": "Automatically wake this Icebow session with the Rex pane's output when it reports OSC 7501 done/blocked/error or exits (default true)."
                    },
                    "include_reply_hint": {
                        "type": "boolean",
                        "description": "Append a one-line `rex -C <label> do icebow.message_session ...` hint for AI coding agents running inside Rex (default false)."
                    },
                    "seconds": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 90,
                        "description": "Optional seconds to wait inline for OSC 7501 completion or process exit (0..=90, default 0 returns immediately)."
                    }
                },
                "required": ["session", "message"]
            }
        }),
        json!({
            "name": READ_REX,
            "description": "Reads recent screen/scrollback text plus live status (title, pwd, OSC 7501 program_state) \
                            from a terminal block on a connected Rex server.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "host": {
                        "type": "string",
                        "description": "Rex host label, id, or Tailscale hostname from list_rex (optional if only one Rex server is connected)."
                    },
                    "session": {
                        "type": "string",
                        "description": "Rex session label or session_id from list_rex."
                    },
                    "block": {
                        "type": "string",
                        "description": "Optional Rex block label or block_id; omit to read the focused terminal."
                    },
                    "lines": {
                        "type": "integer",
                        "description": "Maximum trailing lines to return (default 120, max 1000)."
                    }
                },
                "required": ["session"]
            }
        }),
        json!({
            "name": START_REX,
            "description": "Starts a new Rex session with a terminal pane on a connected Rex server over built-in \
                            Tailscale. Optionally sets a session label, working directory, and initial command, \
                            exposes `ICEBOW_SESSION`, `ICEBOW_REX_CLIENT`, and `ICEBOW_REPLY_HINT` in the pane's \
                            environment, and watches OSC 7501 status (`notify_on_done: true`) to wake this session \
                            when the Rex pane finishes, blocks, or exits. Pass `seconds` (1..=90) to wait inline.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "host": {
                        "type": "string",
                        "description": "Rex host label, id, or Tailscale hostname from list_rex (optional if only one Rex server is connected)."
                    },
                    "label": {
                        "type": "string",
                        "description": "Optional label for the new Rex session (up to 128 characters)."
                    },
                    "cwd": {
                        "type": "string",
                        "description": "Optional starting working directory on the Rex host."
                    },
                    "command": {
                        "type": "string",
                        "description": "Optional initial command to run in the new Rex terminal."
                    },
                    "notify_on_done": {
                        "type": "boolean",
                        "description": "Automatically wake this Icebow session with the Rex pane's output when it reports OSC 7501 done/blocked/error or exits (default true)."
                    },
                    "include_reply_hint": {
                        "type": "boolean",
                        "description": "Expose ICEBOW_REPLY_HINT in the new Rex terminal's environment and return the `rex -C <label> do icebow.message_session ...` hint (default true)."
                    },
                    "seconds": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 90,
                        "description": "Optional seconds to wait inline for OSC 7501 completion or process exit (0..=90, default 0 returns immediately)."
                    }
                }
            }
        }),
    ]
}

pub(super) fn disabled_from_env() -> std::collections::HashSet<String> {
    std::env::var(DISABLED_TOOLS_ENV)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(super) fn filtered_tools(disabled: &std::collections::HashSet<String>, extra: Vec<Value>) -> Value {
    let mut list = tools();
    if let Some(items) = list.as_array_mut() {
        items.extend(extra);
        if !disabled.is_empty() {
            items.retain(|item| item["name"].as_str().is_none_or(|name| !disabled.contains(name)));
        }
    }
    list
}
