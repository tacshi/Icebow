//! MCP JSON schema declarations and environment-based filtering for Icebow's built-in tools.

use serde_json::{Value, json};

use super::{
    ALLOW, BOARD, BROWSE_MAIN_FILES, CANVAS_OPEN, CANVAS_READ, CANVAS_UPDATE, CI_LOGS, CLAIM, CONSULT,
    DISABLED_TOOLS_ENV, DRAW, GH_APPROVAL, LINK_GITHUB, LIST, LIST_AGENTS, LIST_REX, LIST_SIDECARS, LIST_TERMINALS,
    MESSAGE, MESSAGE_REX, PREVIEW_ACT, PREVIEW_CONSOLE, PREVIEW_INSPECT, PREVIEW_OPEN, READ_MAIN, READ_MAIN_DIFF,
    READ_MAIN_FILE, READ_REX, READ_SIDECAR, READ_TERMINAL, RELEASE, REMOTE_JOB, RUN_ON_COMPUTER, START,
    START_DEV_SERVER, START_REX, STOP_DEV_SERVER, UNLOCK, WAIT, WATCH_BACKGROUND, WATCH_PR, forge, past, plugin_mcp,
    schedules, settings,
};

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn tools() -> Value {
    let seconds = json!({
        "type": "integer",
        "description": "Max wait (default 50, max 600); keep under your tool timeout."
    });
    let computer = json!({
        "type": "string",
        "description": "Computer name from list_computers; omit for this computer."
    });
    let mut list = match json!([
        {
            "name": LIST,
            "description": "Lists this computer and those paired with it: status, specs, capabilities, free RAM and \
                            load, limits, enabled agents with quota, running work, projects and recent sessions. \
                            Config names limits; no Config line means none. Merged work has no summary (see past_sessions). \
                            For models and options call list_agents.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "computer": { "type": "string", "description": "Computer name, or \"here\"; omit for all." },
                    "capability": {
                        "type": "string",
                        "description": "Only computers with it, e.g. \"cuda\", \"ios-sim\", \"docker\", \"macos\"."
                    },
                    "running_only": {
                        "type": "boolean",
                        "description": "Only live load, running work and claims."
                    },
                    "project": { "type": "string", "description": "Only sessions of this project (name or path)." }
                }
            }
        },
        {
            "name": LIST_AGENTS,
            "description": "Lists enabled agents with their models, effort and other options, sign-in state and \
                            quota. Call before choosing a model or effort for start_session or consult.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "computer": computer,
                    "agent": { "type": "string", "description": "Provider name or ID; omit for all." },
                    "refresh": {
                        "type": "boolean",
                        "description": "Ask the providers again instead of using the cached lists (default false)."
                    }
                }
            }
        },
        start_session_schema(&seconds),
        {
            "name": MESSAGE,
            "description": "Sends a message to another session: steers it if running, else starts its next turn. May \
                            ask the person. Returns the reply, or an errand id for wait_for_session after `seconds`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session": { "type": "string", "description": "Session id, e.g. \"w-4k9m2x\"; found on any paired computer if `computer` is omitted." },
                    "message": { "type": "string" },
                    "computer": { "type": "string", "description": "Computer name, if several have that id." },
                    "seconds": seconds
                },
                "required": ["session", "message"]
            }
        },
        {
            "name": CLAIM,
            "description": "Claims something only one session can use at a time (the screen, one specific simulator, \
                            a branch push) right before you use it, never while building or preparing. Waits if held, \
                            or names the holder after `seconds`. Ends with your turn; call release_claim as soon as \
                            you are done. Also tells this computer's free RAM and CPU load.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "what": {
                        "type": "string",
                        "description": "Plain name, e.g. \"simulator <UDID>\", \"the screen\", \"pushing main in Icebow\"."
                    },
                    "why": {
                        "type": "string",
                        "description": "Short reason, shown to waiting sessions and the person."
                    },
                    "seconds": seconds
                },
                "required": ["what", "why"]
            }
        },
        {
            "name": RELEASE,
            "description": "Releases what you claimed so waiting sessions go on; call it right after use.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "what": { "type": "string", "description": "Omit to release all." }
                }
            }
        },
        {
            "name": ALLOW,
            "description": "Asks the person to allow agents here the screen, accessibility or protected files, when \
                            the OS denied it.",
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
            "name": UNLOCK,
            "description": "Asks the person to unlock this computer, when it is locked and your work needs its \
                            screen: notifies their phone, where they can unlock it, and waits.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "why": { "type": "string", "description": "One-sentence reason." },
                    "seconds": seconds
                },
                "required": ["why"]
            }
        },
        {
            "name": DRAW,
            "description": "Shows an SVG diagram in the reply; prefer it to Mermaid beyond simple flowcharts, and \
                            say the gist in prose too. One self-contained <svg> with viewBox and no width/height \
                            (~640px column), currentColor for strokes and text, soft fills, and no scripts, links or \
                            external images.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Short caption." },
                    "svg": { "type": "string" }
                },
                "required": ["title", "svg"]
            }
        },
        {
            "name": CANVAS_OPEN,
            "description": "Shows an interactive HTML page you write, in the chat or in the side panel; the same \
                            `id` replaces it. For a static picture use draw. It runs offline: inline all CSS and JS. \
                            Style with `--icebow-bg`, `--icebow-fg`, `--icebow-card`, `--icebow-muted`, \
                            `--icebow-muted-fg`, `--icebow-accent`, `--icebow-accent-fg` and `--icebow-border`, and \
                            fit narrow phones. `window.icebow` has `state`, `onState(fn)`, `setState(patch)` (saved \
                            silently) and `emit(\"send\", msg)` (replies in chat).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Lowercase slug, e.g. \"pricing-calc\"." },
                    "title": { "type": "string" },
                    "html": { "type": "string", "description": "Complete HTML document." },
                    "state": { "description": "Initial `window.icebow.state`." },
                    "display": {
                        "type": "string",
                        "enum": ["inline", "stage"],
                        "description": "In the chat (default), or docked in the side panel."
                    },
                    "height": {
                        "type": "integer",
                        "description": "First height in the chat, in px (160-720); it then fits its content."
                    },
                    "focus": {
                        "type": "string",
                        "enum": ["auto", "passive"],
                        "description": "\"auto\" opens the side panel (default for stage); \"passive\" does not."
                    }
                },
                "required": ["id", "title", "html"]
            }
        },
        {
            "name": CANVAS_UPDATE,
            "description": "Updates an open canvas: its `state` without a reload, or its markup with `patches` or \
                            `html`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Canvas slug." },
                    "title": { "type": "string" },
                    "html": { "type": "string", "description": "Replaces the whole document." },
                    "patches": {
                        "type": "array",
                        "description": "Edits made in order.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "find": { "type": "string" },
                                "replace": { "type": "string" }
                            },
                            "required": ["find", "replace"]
                        }
                    },
                    "state": { "description": "Merge-patch for `window.icebow.state`." }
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
                    "include_html": { "type": "boolean", "description": "Include its HTML (default false)." }
                },
                "required": ["id"]
            }
        },
        {
            "name": PREVIEW_OPEN,
            "description": "Opens a running dev server in Icebow's side panel, for the person to see and for \
                            preview_inspect, preview_console and preview_act to work on.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "`http://localhost:<port>`, port 1024 or above." },
                    "focus": {
                        "type": "string",
                        "enum": ["auto", "passive"],
                        "description": "\"auto\" (default) opens the side panel; \"passive\" does not."
                    }
                },
                "required": ["url"]
            }
        },
        {
            "name": PREVIEW_INSPECT,
            "description": "Reads the page open in the preview: URL, title, viewport, the element the person picked, \
                            and a compact DOM tree with `@e1` refs, or with `selector` one element in full (HTML, \
                            styles, component).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "selector": { "type": "string", "description": "CSS selector or `@eN` ref." },
                    "max_depth": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 12,
                        "description": "Tree depth (default 6)."
                    },
                    "include_styles": {
                        "type": "boolean",
                        "description": "Include computed styles (default true with `selector`)."
                    }
                }
            }
        },
        {
            "name": PREVIEW_CONSOLE,
            "description": "Reads the preview's console logs, uncaught exceptions and failed requests.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "level": {
                        "type": "string",
                        "enum": ["all", "error", "warn", "log", "network"],
                        "description": "Default \"all\"."
                    },
                    "clear": { "type": "boolean", "description": "Empty the log after reading (default false)." }
                }
            }
        },
        {
            "name": PREVIEW_ACT,
            "description": "Clicks, types, scrolls or reloads in the page open in the preview, or runs a script \
                            there (`eval`, which asks the person).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["click", "fill", "select", "scroll", "press", "reload", "eval"]
                    },
                    "target": {
                        "type": "string",
                        "description": "`@eN` ref from preview_inspect, or CSS selector; needed for click, fill and select."
                    },
                    "value": {
                        "type": "string",
                        "description": "Text to fill, option to select, key to press, or direction or pixels to scroll."
                    },
                    "script": { "type": "string", "description": "JavaScript for `eval`." }
                },
                "required": ["action"]
            }
        },
        {
            "name": WAIT,
            "description": "Waits for a start_session or message_session errand that is not over yet.",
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
            "description": "Links a GitHub issue or PR to this session, and watches a PR. Call as soon as you work on \
                            one. Only a PR whose URL your own `gh pr create` printed is linked by itself.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["pull_request", "issue"] },
                    "number": { "type": "integer" },
                    "repo": { "type": "string", "description": "owner/repo, if this session has several repositories." },
                    "title": { "type": "string", "description": "Looked up if omitted." },
                    "url": { "type": "string", "description": "Looked up if omitted." }
                },
                "required": ["kind", "number"]
            }
        },
        {
            "name": WATCH_PR,
            "description": "Starts or stops watching a PR for CI failures, conflicts, review comments and \
                            merge-readiness. On your own PRs, conflicts and CI failures wake you (3 tries at most); \
                            the rest is offered to the person.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "number": { "type": "integer", "description": "Omit for the linked PR." },
                    "auto_wake": { "type": "boolean", "description": "Also wake on trusted review comments, and try CI fixes more times." },
                    "stop": { "type": "boolean", "description": "Stop watching; the PR stays linked." }
                }
            }
        },
        {
            "name": CI_LOGS,
            "description": "Reads the tail of failing GitHub Actions logs for this session's PR or pushed commit.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "check": { "type": "string", "description": "Part of the workflow or check's name." },
                    "tail_lines": { "type": "integer", "description": "Default 200, max 2000." }
                }
            }
        },
        {
            "name": GH_APPROVAL,
            "description": "Asks the person to approve merging a PR or submitting a review; use it instead of `gh pr \
                            merge` and `gh pr review --approve`. Refused if the head is no longer \
                            `expected_head_sha`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["merge", "approve", "request_changes", "comment"] },
                    "number": { "type": "integer", "description": "PR number." },
                    "expected_head_sha": { "type": "string", "description": "Head commit you checked." },
                    "method": { "type": "string", "enum": ["squash", "merge", "rebase"], "description": "Default squash." },
                    "summary": { "type": "string", "description": "Short, shown to the person." },
                    "body": { "type": "string", "description": "Review comment." },
                    "seconds": seconds
                },
                "required": ["action", "number", "expected_head_sha"]
            }
        },
        {
            "name": RUN_ON_COMPUTER,
            "description": "Runs a shell command on a paired computer, with no agent there. May ask the person. \
                            Returns exit code, output and files, or a job id for remote_job after `seconds`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "computer": computer,
                    "command": { "type": "string" },
                    "summary": {
                        "type": "string",
                        "description": "2-6 words for the timeline, e.g. \"Run Windows tests\"."
                    },
                    "folder": {
                        "type": "string",
                        "description": "Path there; for a git repository, `sync` reuses a warm worktree of it."
                    },
                    "shell": {
                        "type": "string",
                        "enum": ["default", "powershell", "cmd", "sh"],
                        "description": "Default is sh on Unix, PowerShell on Windows."
                    },
                    "sync": {
                        "type": "boolean",
                        "description": "Bring this session's repository there first, uncommitted edits too (default true)."
                    },
                    "artifacts": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Globs of files to bring back, e.g. [\"build/*.dmg\"]."
                    },
                    "timeout_seconds": {
                        "type": "integer",
                        "description": "Stop the command after this long (default 1800, max 14400)."
                    },
                    "seconds": seconds
                },
                "required": ["computer", "command"]
            }
        },
        {
            "name": REMOTE_JOB,
            "description": "Waits for, or stops, a command started with run_on_computer.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "job": { "type": "string", "description": "Job id." },
                    "action": { "type": "string", "enum": ["wait", "stop"], "description": "Default \"wait\"." },
                    "seconds": seconds
                },
                "required": ["job"]
            }
        },
        {
            "name": LIST_TERMINALS,
            "description": "Lists the terminals open in Icebow on this computer.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": READ_TERMINAL,
            "description": "Reads recent output of a terminal open in Icebow.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "terminal": { "type": "string", "description": "Id from list_terminals; omit for the latest." },
                    "tail_lines": { "type": "integer", "description": "Default 200, max 2000." }
                }
            }
        },
        {
            "name": START_DEV_SERVER,
            "description": "Starts a dev server in a terminal Icebow manages and waits until it is ready. Returns \
                            its URL, output and `terminal_id` for read_terminal. The same `name` replaces the server \
                            before.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "E.g. \"npm run dev\"." },
                    "name": { "type": "string", "description": "Short label, e.g. \"web\"." },
                    "cwd": { "type": "string", "description": "Folder inside the workspace." },
                    "port": {
                        "type": "integer",
                        "minimum": 1024,
                        "maximum": 65535,
                        "description": "Expected port; found if omitted."
                    },
                    "ready_pattern": {
                        "type": "string",
                        "description": "Text in its output that means it is ready."
                    },
                    "wait_seconds": { "type": "integer", "minimum": 0, "maximum": 60, "description": "Default 15." }
                },
                "required": ["command"]
            }
        },
        {
            "name": STOP_DEV_SERVER,
            "description": "Stops a dev server of this session, or all of them.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Its name or terminal id; omit for all." }
                }
            }
        },
        {
            "name": CONSULT,
            "description": "Asks another provider or model in a sidecar (one thread until `reset`). Waits up to \
                            `seconds` (0 = background); if still running, brings the reply back automatically unless \
                            `report` is false.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": { "type": "string", "description": "Provider handle, ID, or name (list_agents)." },
                    "computer": { "type": "string", "description": "Paired computer (read-only); omit for here." },
                    "request": { "type": "string", "description": "Full question or task." },
                    "model": { "type": "string", "description": "From list_agents." },
                    "effort": { "type": "string", "description": "From list_agents." },
                    "access": {
                        "type": "string",
                        "enum": ["read_only", "workspace"],
                        "description": "Default \"read_only\"."
                    },
                    "context_mode": {
                        "type": "string",
                        "enum": ["auto", "diff_and_goal", "repo_only", "recent_summary"],
                        "description": "Session context (default \"auto\")."
                    },
                    "reset": { "type": "boolean", "description": "Start a new thread (default false)." },
                    "report": { "type": "boolean", "description": "Auto-return late replies (default true)." },
                    "seconds": seconds
                },
                "required": ["agent", "request"]
            }
        },
        {
            "name": LIST_SIDECARS,
            "description": "Lists this session's sidecars: provider, model, access, status and latest words.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": READ_SIDECAR,
            "description": "Reads the latest output of a sidecar.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": { "type": "string", "description": "Provider handle, ID or name." },
                    "include_history": { "type": "boolean", "description": "Its whole thread (default false)." }
                },
                "required": ["agent"]
            }
        },
        {
            "name": READ_MAIN,
            "description": "Reads the latest reply of the main session this sidecar sits beside.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_history": { "type": "boolean", "description": "Its conversation too (default false)." }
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
    list.push(past::schema());
    list.push(settings::schema());
    list.push(plugin_mcp::propose_plugin_schema());
    Value::Array(list)
}

fn sidecar_workspace_tools() -> Vec<Value> {
    vec![
        json!({
            "name": READ_MAIN_DIFF,
            "description": "Reads the main session's git diff: its commits, uncommitted edits and untracked files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file": { "type": "string", "description": "Only this file, in full." },
                    "project": {
                        "type": "integer",
                        "description": "Which repository, from 0 (default), if it has several."
                    },
                    "turn": { "type": "integer", "description": "Only this turn's changes; omit for all." }
                }
            }
        }),
        json!({
            "name": READ_MAIN_FILE,
            "description": "Reads a file of the main session's workspace, or one it handed over.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative path; may end in `#L10-L80`." },
                    "start_line": { "type": "integer", "description": "First line, from 1." },
                    "end_line": { "type": "integer", "description": "Last line, included." }
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": BROWSE_MAIN_FILES,
            "description": "Lists a folder of the main session's workspace, or finds files in it by name.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative folder; omit for the root." },
                    "query": { "type": "string", "description": "Part of a file's path." }
                }
            }
        }),
    ]
}

fn start_session_schema(seconds: &Value) -> Value {
    json!({
        "name": START,
        "description": "Starts another session: a teammate in this team, or a separate session or new team. Sees none \
                        of this chat; give full context and file paths. May ask the person. Teammates return their \
                        reply (or errand id); standalone/new_team return once started.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "request": { "type": "string", "description": "Full task instructions." },
                "mode": {
                    "type": "string",
                    "enum": ["teammate", "standalone", "new_team"],
                    "description": "\"teammate\" (default) joins this team; \"standalone\" is a separate session; \"new_team\" leads a new team."
                },
                "computer": {
                    "type": "string",
                    "description": "list_computers name or \"auto\"; omit for here."
                },
                "capability": {
                    "type": "string",
                    "description": "Required capability, e.g. \"cuda\", \"ios-sim\", \"docker\"."
                },
                "folders": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Absolute paths there. Omit for this session's projects (standalone/new_team or worktree \"new\"/\"trunk\" here), else none; [] forces none."
                },
                "worktree": {
                    "type": "string",
                    "enum": ["share", "new", "trunk"],
                    "description": "\"share\" uses `folders` directly (teammate default); \"new\" from current branch; \"trunk\" from trunk (detached default)."
                },
                "report": {
                    "type": "boolean",
                    "description": "Log and wake on turn end (default true; teammate only)."
                },
                "task": {
                    "type": "integer",
                    "description": "Team board task id (teammate only)."
                },
                "agent": {
                    "type": "string",
                    "description": "Provider name/ID or \"auto\"; omit for default."
                },
                "model": {
                    "type": "string",
                    "description": "Model from list_agents; omit for default."
                },
                "effort": { "type": "string", "description": "Effort from list_agents." },
                "options": {
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "description": "Other list_agents option IDs/values."
                },
                "seconds": seconds
            },
            "required": ["request"]
        }
    })
}

fn board_schema() -> Value {
    json!({
        "name": BOARD,
        "description": "The team board of this session's team (for a new team on separate work, use start_session \
                        with mode \"new_team\"). \"read\" gives tasks, posts and member states; \"post\" shares \
                        decisions, findings or blockers; \"task\" adds or updates a task. Ended turns log themselves.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["read", "post", "task"] },
                "message": {
                    "type": "string",
                    "description": "What to post. `@<session_id>`, `@parent`, `@root` or `@all` wakes them; without one it wakes nobody."
                },
                "since": { "type": "integer", "description": "Read the posts after this number, as many as fit. Without it, the newest." },
                "task": { "type": "integer", "description": "Number of the one to change." },
                "title": { "type": "string" },
                "details": { "type": "string" },
                "status": { "type": "string", "enum": ["todo", "doing", "review", "done", "removed"] },
                "owner": { "type": "string", "description": "Session ID, or \"\" for nobody." },
                "after": {
                    "type": "array",
                    "items": { "type": "integer" },
                    "description": "Tasks to do first."
                }
            },
            "required": ["action"]
        }
    })
}

fn watch_background_schema() -> Value {
    json!({
        "name": WATCH_BACKGROUND,
        "description": "Wakes this session when something long ends, instead of polling or ending your turn with a \
                        promise. Watching what already runs never asks the person; a `command` is started for you, \
                        which may ask them.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "kind": {
                    "type": "string",
                    "enum": ["workflow", "process", "command"],
                    "description": "A GitHub Actions run, a process already running, or a shell command to start."
                },
                "pid": {
                    "type": "integer",
                    "description": "Process to watch, as one you started. Have it write output and exit code to a file."
                },
                "name": { "type": "string", "description": "Short label, e.g. \"Release v2026.12.1\"." },
                "run_id": {
                    "type": "integer",
                    "description": "Workflow run; omit for the latest that fits `workflow` and `branch`."
                },
                "workflow": { "type": "string", "description": "Its name or file, e.g. \"release.yml\"." },
                "branch": { "type": "string", "description": "Branch or tag." },
                "repo": { "type": "string", "description": "owner/repo; omit for this session's." },
                "command": { "type": "string" },
                "cwd": { "type": "string", "description": "Folder inside the workspace, for `command`." },
                "on_done": { "type": "string", "description": "What to do next; told to you when it ends." },
                "wake_on_done": { "type": "boolean", "description": "Default true." },
                "timeout_seconds": {
                    "type": "integer",
                    "minimum": 30,
                    "maximum": 14400,
                    "description": "Default 7200."
                },
                "stop": { "type": "boolean", "description": "Stop `task`, or all watches." },
                "task": { "type": "string", "description": "Watch id to stop." }
            }
        }
    })
}

fn rex_tools() -> [Value; 4] {
    [
        json!({
            "name": LIST_REX,
            "description": "Lists the connected Rex servers with their sessions, terminal blocks, folders and agent \
                            status.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "host": { "type": "string", "description": "Only this server (label, id or hostname)." }
                }
            }
        }),
        json!({
            "name": MESSAGE_REX,
            "description": "Sends text to a terminal on a Rex server and presses Enter; wakes you when the pane \
                            finishes, blocks or exits.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "host": {
                        "type": "string",
                        "description": "Rex server from list_rex; omit if only one is connected."
                    },
                    "session": { "type": "string", "description": "Session label or id from list_rex." },
                    "block": {
                        "type": "string",
                        "description": "Terminal block label or id; omit for the focused one."
                    },
                    "message": { "type": "string" },
                    "submit": { "type": "boolean", "description": "Press Enter after it (default true)." },
                    "notify_on_done": {
                        "type": "boolean",
                        "description": "Wake you when it finishes, blocks or exits (default true)."
                    },
                    "include_reply_hint": {
                        "type": "boolean",
                        "description": "Tell a coding agent there how to answer this session (default false)."
                    },
                    "seconds": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 90,
                        "description": "Also wait here for it to finish (default 0)."
                    }
                },
                "required": ["session", "message"]
            }
        }),
        json!({
            "name": READ_REX,
            "description": "Reads recent text and the status of a terminal on a Rex server.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "host": {
                        "type": "string",
                        "description": "Rex server from list_rex; omit if only one is connected."
                    },
                    "session": { "type": "string", "description": "Session label or id from list_rex." },
                    "block": {
                        "type": "string",
                        "description": "Terminal block label or id; omit for the focused one."
                    },
                    "lines": { "type": "integer", "description": "Default 120, max 1000." }
                },
                "required": ["session"]
            }
        }),
        json!({
            "name": START_REX,
            "description": "Starts a Rex session with a terminal on a Rex server; wakes you when it finishes, blocks \
                            or exits.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "host": {
                        "type": "string",
                        "description": "Rex server from list_rex; omit if only one is connected."
                    },
                    "label": { "type": "string", "description": "Name for the session." },
                    "cwd": { "type": "string", "description": "Folder there." },
                    "command": { "type": "string", "description": "Command to run first." },
                    "notify_on_done": {
                        "type": "boolean",
                        "description": "Wake you when it finishes, blocks or exits (default true)."
                    },
                    "include_reply_hint": {
                        "type": "boolean",
                        "description": "Tell what runs there how to answer this session (default true)."
                    },
                    "seconds": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 90,
                        "description": "Also wait here for it to finish (default 0)."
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
