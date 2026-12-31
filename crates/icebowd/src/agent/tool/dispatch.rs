//! Translating incoming MCP `tools/call` payloads into Icebow host calls and formatting replies.

use std::{path::Path, time::Duration};

use icebow_proto::{
    Base, Branching, CANVAS_PRODUCER_AGENT, Call, CanvasDisplay, CanvasFocus, CanvasPatch, Chosen, ConsultSidecar,
    Described, Errand, GitHubApproval, GitHubKind, GitHubLink, JobShell, MergeMethod, PreviewActKind, PreviewCommand,
    PreviewFocus, RemoteJob, ReviewVerdict, SessionId, Shell, SidecarAccess, SidecarContextMode, StartMode,
    TeamTaskEdit, TeamTaskStatus, TerminalId, clamp_canvas_height, normalize_loopback_url,
};
use serde_json::{Value, json};

use super::{
    ALLOW, BOARD, BROWSE_MAIN_FILES, CANVAS_OPEN, CANVAS_READ, CANVAS_UPDATE, CI_LOGS, CLAIM, CONSULT, DRAW, FORGE,
    GH_APPROVAL, LINK_GITHUB, LIST, LIST_AGENTS, LIST_REX, LIST_SCHEDULES, LIST_SIDECARS, LIST_TERMINALS,
    MANAGE_SCHEDULE, MESSAGE, MESSAGE_REX, PAST_SESSIONS, PREVIEW_ACT, PREVIEW_CONSOLE, PREVIEW_INSPECT, PREVIEW_OPEN,
    PROPOSE_PLUGIN, READ_MAIN, READ_MAIN_DIFF, READ_MAIN_FILE, READ_PLUGIN_SKILL, READ_REX, READ_SIDECAR,
    READ_TERMINAL, RELEASE, REMOTE_JOB, RUN_ON_COMPUTER, SCHEDULE_STATUS, SETTINGS, START, START_DEV_SERVER, START_REX,
    STOP_DEV_SERVER, Telling, UNLOCK, WAIT, WATCH_BACKGROUND, WATCH_PR, call_id, forge,
    format::{
        listed_terminals, listed_with_options, now_ms, told_dev_server_started, told_dev_server_stopped,
        told_job_with_steer, told_with_steer, words,
    },
    past, plugin_mcp, schedules, settings,
};
use crate::store::posts_at_once;

fn client_timeout_for_wait(wait_secs: u64) -> Duration {
    Duration::from_secs(wait_secs.saturating_add(30).max(120))
}

/// Leaves as many posts in `answer`, a board that was read, as an agent may be told of at once: the
/// first ones after `since_post`, else the newest.
pub(super) fn leave_posts_at_once(answer: &mut Value, since_post: Option<u64>) {
    let Some(posts) = answer.pointer_mut("/team/posts").and_then(Value::as_array_mut) else { return };
    match since_post {
        Some(_) => posts.truncate(posts_at_once(posts.iter())),
        None => drop(posts.drain(..posts.len() - posts_at_once(posts.iter().rev()))),
    }
}

pub(super) fn call(home: &Path, session: &SessionId, params: &Value) -> Result<(String, Option<Errand>), String> {
    let (name, given) = (params["name"].as_str().unwrap_or_default(), &params["arguments"]);
    let maybe = |key: &str| given[key].as_str().map(str::to_owned).filter(|value| !value.trim().is_empty());
    let initial_busy = (name == RUN_ON_COMPUTER)
        .then(|| maybe("computer"))
        .flatten()
        .map(|computer| format!("Connecting to {computer}\u{2026}"));
    let _telling = match initial_busy.as_deref() {
        Some(text) => Telling::busy_text(home, session, text, call_id(&params["_meta"])),
        None => Telling::busy(home, session, name, call_id(&params["_meta"])),
    };
    let text =
        |key: &str| given[key].as_str().map(str::to_owned).ok_or_else(|| format!("{name} needs `{key}`, as text."));
    let number = |key: &str| match &given[key] {
        Value::Null => Ok(None),
        value => match value.as_u64().and_then(|number| u32::try_from(number).ok()) {
            Some(number) => Ok(Some(number)),
            None => Err(format!("{name}: `{key}` must be a number.")),
        },
    };
    let wait = given["seconds"].as_u64().unwrap_or(0);
    let errand = |answer: Value| {
        let interrupted = answer["interrupted_by_user"].as_bool() == Some(true);
        let errand: Errand = serde_json::from_value(answer["errand"].clone()).map_err(|why| why.to_string())?;
        Ok((told_with_steer(&errand, interrupted), Some(errand)))
    };
    let asked = |text: String,
                 capability: Option<String>,
                 to: Option<SessionId>,
                 folders: Vec<String>,
                 no_folders: bool,
                 agent: Option<String>,
                 model: Option<String>,
                 effort: Option<String>,
                 chosen: Vec<Chosen>,
                 branching: Option<Branching>,
                 report: bool,
                 task: Option<u32>,
                 mode: StartMode| Call::Errand {
        session: session.clone(),
        computer: maybe("computer").unwrap_or_default(),
        capability,
        text,
        to,
        folders,
        agent,
        model,
        effort,
        chosen,
        branching,
        report,
        task,
        mode,
        no_folders,
        wait,
    };
    match name {
        LIST => {
            let computer = maybe("computer");
            let capability = maybe("capability");
            let project = maybe("project");
            let filtered_single = computer.is_some();
            let running_only = given["running_only"].as_bool().unwrap_or(false);
            let answer = icebow_client::ask_once(home, Call::Survey { computer })?;
            let mut computers: Vec<Described> = serde_json::from_value(answer["computers"].clone()).unwrap_or_default();
            if let Some(cap) = capability.as_deref() {
                computers.retain(|c| crate::agent::routing::computer_matches_capability(c, cap));
                if computers.is_empty() {
                    return Ok((
                        format!(
                            "No paired computer advertises capability `{cap}`. Call {LIST} without `capability` to \
                             inspect all computers."
                        ),
                        None,
                    ));
                }
            }
            Ok((listed_with_options(&computers, now_ms(), filtered_single, running_only, project.as_deref()), None))
        }
        LIST_AGENTS => {
            let call = Call::ListAgents {
                computer: maybe("computer").unwrap_or_default(),
                agent: maybe("agent"),
                refresh: given["refresh"].as_bool().unwrap_or(false),
            };
            let answer = icebow_client::ask_once(home, call)?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        START => {
            let mode = match maybe("mode").as_deref().map(str::trim) {
                None | Some("teammate") => StartMode::Teammate,
                Some("standalone") => StartMode::Standalone,
                Some("new_team") => StartMode::NewTeam,
                Some(other) => {
                    return Err(format!(
                        "{name}: unknown mode `{other}` (use \"teammate\", \"standalone\", or \"new_team\")."
                    ));
                }
            };
            let (folders, no_folders) = match given.get("folders") {
                Some(Value::Array(all)) => {
                    let paths: Vec<String> = all.iter().filter_map(Value::as_str).map(str::to_owned).collect();
                    let explicit_empty = paths.is_empty();
                    (paths, explicit_empty)
                }
                Some(Value::String(one)) => (vec![one.clone()], false),
                _ => (Vec::new(), false),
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
            let branching = match maybe("worktree").as_deref().map(str::trim) {
                None => None,
                Some("share") if mode.is_detached() => Some(Branching::Here),
                Some("share") => None,
                Some("new") => Some(Branching::New { from: Base::Current }),
                Some("trunk") => Some(Branching::New { from: Base::Trunk }),
                Some(other) => {
                    return Err(format!("{name}: unknown worktree `{other}` (use \"share\", \"new\", or \"trunk\")."));
                }
            };
            if no_folders && matches!(branching, Some(Branching::New { .. })) {
                let kind = maybe("worktree").unwrap_or_default();
                return Err(format!(
                    "{name}: worktree \"{kind}\" requires a git repository folder and cannot be combined with `folders: []`."
                ));
            }
            let task = number("task")?;
            if mode.is_detached() && task.is_some() {
                return Err(format!("{name}: `task` belongs to this team and cannot be handed to a separate session."));
            }
            let report = if mode.is_detached() { false } else { given["report"].as_bool().unwrap_or(true) };
            errand(icebow_client::ask_once_with_timeout(
                home,
                asked(
                    text("request")?,
                    maybe("capability"),
                    None,
                    folders,
                    no_folders,
                    maybe("agent"),
                    maybe("model"),
                    maybe("effort"),
                    chosen,
                    branching,
                    report,
                    task,
                    mode,
                ),
                client_timeout_for_wait(wait),
            )?)
        }
        MESSAGE => {
            let to = SessionId(text("session")?.trim().to_owned());
            let target_here = maybe("computer").is_none_or(|c| c.eq_ignore_ascii_case("here"));
            if target_here && to == *session {
                return Err("message_session cannot target its own session; reply directly instead.".to_owned());
            }
            errand(icebow_client::ask_once_with_timeout(
                home,
                asked(
                    text("message")?,
                    None,
                    Some(to),
                    Vec::new(),
                    false,
                    None,
                    None,
                    None,
                    Vec::new(),
                    None,
                    true,
                    None,
                    StartMode::Teammate,
                ),
                client_timeout_for_wait(wait),
            )?)
        }
        WAIT => errand(icebow_client::ask_once_with_timeout(
            home,
            Call::AwaitErrand { errand: text("errand")?, wait },
            client_timeout_for_wait(wait),
        )?),
        CLAIM => {
            let claim = Call::Claim {
                session: session.clone(),
                what: text("what")?,
                why: maybe("why").unwrap_or_default(),
                wait,
            };
            Ok((words(icebow_client::ask_once_with_timeout(home, claim, client_timeout_for_wait(wait))?), None))
        }
        RELEASE => {
            let release = Call::ReleaseClaim { session: session.clone(), what: maybe("what") };
            Ok((words(icebow_client::ask_once(home, release)?), None))
        }
        ALLOW => {
            let need = Call::Need {
                session: session.clone(),
                permission: text("permission")?,
                why: maybe("why").unwrap_or_default(),
                wait,
            };
            Ok((words(icebow_client::ask_once_with_timeout(home, need, client_timeout_for_wait(wait))?), None))
        }
        UNLOCK => {
            let need = Call::NeedUnlocked { session: session.clone(), why: text("why")?, wait };
            Ok((words(icebow_client::ask_once_with_timeout(home, need, client_timeout_for_wait(wait))?), None))
        }
        DRAW => {
            let draw = Call::Draw { session: session.clone(), title: text("title")?, svg: text("svg")? };
            Ok((words(icebow_client::ask_once(home, draw)?), None))
        }
        CANVAS_OPEN => {
            let display = match maybe("display").as_deref() {
                Some("stage") => CanvasDisplay::Stage,
                Some("inline") | None => CanvasDisplay::Inline,
                Some(other) => return Err(format!("{name}: unknown display `{other}` (use inline or stage).")),
            };
            let focus = match maybe("focus").as_deref() {
                Some("passive") => CanvasFocus::Passive,
                Some("auto") => CanvasFocus::Auto,
                None => match display {
                    CanvasDisplay::Inline => CanvasFocus::Passive,
                    CanvasDisplay::Stage => CanvasFocus::Auto,
                },
                Some(other) => return Err(format!("{name}: unknown focus `{other}` (use auto or passive).")),
            };
            let height = match given.get("height") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let raw = v.as_u64().ok_or_else(|| format!("{name}: `height` must be a positive integer."))?;
                    Some(clamp_canvas_height(raw.min(u32::MAX as u64) as u32))
                }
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
                display,
                height,
            };
            Ok((words(icebow_client::ask_once(home, open)?), None))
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
            Ok((words(icebow_client::ask_once(home, update)?), None))
        }
        CANVAS_READ => {
            let include_html = given["include_html"].as_bool().unwrap_or(false);
            let read = Call::CanvasRead {
                session: session.clone(),
                producer: CANVAS_PRODUCER_AGENT.to_owned(),
                id: text("id")?,
                include_html,
            };
            let answer = icebow_client::ask_once(home, read)?;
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
            let answer = icebow_client::ask_once(
                home,
                Call::PreviewCommand { session: session.clone(), command: PreviewCommand::Open { url, focus } },
            )?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        PREVIEW_INSPECT => {
            let selector = maybe("selector");
            let max_depth = given["max_depth"].as_u64().and_then(|n| u8::try_from(n).ok()).map(|n| n.clamp(1, 12));
            let include_styles = given["include_styles"].as_bool().unwrap_or(selector.is_some());
            let answer = icebow_client::ask_once(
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
            let answer = icebow_client::ask_once(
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
            let answer = icebow_client::ask_once(
                home,
                Call::PreviewCommand {
                    session: session.clone(),
                    command: PreviewCommand::Act { kind, target, value, script },
                },
            )?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        CONSULT => {
            let agent = text("agent")?.trim().trim_start_matches('@').to_owned();
            let request = text("request")?;
            let model = maybe("model");
            let effort = maybe("effort");
            let access = match maybe("access") {
                None => SidecarAccess::ReadOnly,
                Some(raw) => SidecarAccess::parse(&raw)
                    .ok_or_else(|| format!("{name}: unknown access `{raw}` (use read_only or workspace)."))?,
            };
            let context_mode = match maybe("context_mode") {
                None => SidecarContextMode::Auto,
                Some(raw) => SidecarContextMode::parse(&raw).ok_or_else(|| {
                    format!(
                        "{name}: unknown context_mode `{raw}` (use auto, diff_and_goal, repo_only, or recent_summary)."
                    )
                })?,
            };
            let reset = given["reset"].as_bool().unwrap_or(false);
            let report = given["report"].as_bool().unwrap_or(true);
            let wait_secs = given["seconds"].as_u64().unwrap_or(50).clamp(0, 600);
            let wait_seconds = Some(wait_secs);
            let target_host = maybe("computer").map(icebow_proto::HostId);
            let answer = icebow_client::ask_once_with_timeout(
                home,
                Call::Consult(ConsultSidecar {
                    session: Some(session.clone()),
                    agent,
                    model,
                    effort,
                    access,
                    context_mode,
                    text: request,
                    reset,
                    wait_seconds,
                    target_host,
                    from_agent: true,
                    report,
                    ..ConsultSidecar::default()
                }),
                client_timeout_for_wait(wait_secs),
            )?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        LIST_SIDECARS => {
            let answer = icebow_client::ask_once(home, Call::ListSidecars { session: session.clone() })?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        READ_SIDECAR => {
            let agent = text("agent")?.trim().trim_start_matches('@').to_owned();
            let include_history = given["include_history"].as_bool().unwrap_or(false);
            let answer = icebow_client::ask_once(
                home,
                Call::ReadSidecar { session: session.clone(), agent, include_history, child: None },
            )?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        READ_MAIN => {
            let include_history = given["include_history"].as_bool().unwrap_or(false);
            let answer = icebow_client::ask_once(
                home,
                Call::ReadMain {
                    session: session.clone(),
                    include_history,
                    direct: false,
                    from_child: None,
                    from_handle: None,
                },
            )?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        READ_MAIN_DIFF => {
            let file = maybe("file");
            let project = given["project"].as_u64().and_then(|n| u32::try_from(n).ok());
            let turn = given["turn"].as_u64();
            let answer = icebow_client::ask_once(
                home,
                Call::ReadMainDiff { session: session.clone(), file, project, turn, direct: false },
            )?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        READ_MAIN_FILE => {
            let path = text("path")?;
            let start_line = given["start_line"].as_u64().and_then(|n| u32::try_from(n).ok());
            let end_line = given["end_line"].as_u64().and_then(|n| u32::try_from(n).ok());
            let answer = icebow_client::ask_once(
                home,
                Call::ReadMainFile { session: session.clone(), path, start_line, end_line, direct: false },
            )?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        BROWSE_MAIN_FILES => {
            let path = maybe("path");
            let query = maybe("query");
            let answer = icebow_client::ask_once(
                home,
                Call::BrowseMainFiles { session: session.clone(), path, query, direct: false },
            )?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        PROPOSE_PLUGIN => plugin_mcp::invoke_propose_plugin(home, session, given),
        READ_PLUGIN_SKILL => plugin_mcp::invoke_read_plugin_skill(home, given),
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
                repo: maybe("repo").unwrap_or_default(),
                head_sha: None,
                draft: false,
                ..GitHubLink::default()
            };
            let answer = icebow_client::ask_once(home, Call::GitHubLink { session: session.clone(), link })?;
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
                icebow_client::ask_once(home, call)?;
                Ok(("Stopped watching pull request; it stays linked.".to_owned(), None))
            } else {
                let number = given["number"].as_u64();
                let auto_wake = given["auto_wake"].as_bool();
                let call = Call::GitHubWatchPr { session: session.clone(), number, auto_wake, watch: true };
                icebow_client::ask_once(home, call)?;
                let mode = if auto_wake == Some(true) { " (auto-wake on)" } else { "" };
                Ok((format!("Watching pull request{mode}."), None))
            }
        }
        WATCH_BACKGROUND => {
            let call = Call::WatchBackground {
                session: session.clone(),
                name: maybe("name").unwrap_or_default(),
                kind: maybe("kind").unwrap_or_default(),
                run_id: given["run_id"].as_u64(),
                pid: given["pid"].as_u64(),
                workflow: maybe("workflow"),
                branch: maybe("branch"),
                repo: maybe("repo"),
                command: maybe("command"),
                cwd: maybe("cwd"),
                on_done: maybe("on_done"),
                wake_on_done: given["wake_on_done"].as_bool().unwrap_or(true),
                timeout_seconds: given["timeout_seconds"].as_u64(),
                stop: given["stop"].as_bool().unwrap_or(false),
                task: maybe("task"),
            };
            Ok((words(icebow_client::ask_once(home, call)?), None))
        }
        CI_LOGS => {
            let call = Call::GitHubCiLogs {
                session: session.clone(),
                check: maybe("check"),
                tail_lines: given["tail_lines"].as_u64().map(|n| n as u32),
            };
            Ok((words(icebow_client::ask_once(home, call)?), None))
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
            let effective_wait = if wait == 0 { 50 } else { wait.min(600) };
            Ok((
                words(icebow_client::ask_once_with_timeout(home, call, client_timeout_for_wait(effective_wait))?),
                None,
            ))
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
            let summary = maybe("summary").or_else(|| maybe("toolSummary")).or_else(|| maybe("description"));
            let call = Call::RunOnComputer {
                session: session.clone(),
                computer: text("computer")?,
                command: text("command")?,
                summary,
                folder: maybe("folder"),
                shell,
                sync,
                artifacts,
                timeout_secs,
                wait,
            };
            let answer = icebow_client::ask_once_with_timeout(home, call, client_timeout_for_wait(wait))?;
            let interrupted = answer["interrupted_by_user"].as_bool() == Some(true);
            let job: RemoteJob = serde_json::from_value(answer["remote_job"].clone()).map_err(|e| e.to_string())?;
            Ok((told_job_with_steer(&job, interrupted), None))
        }
        REMOTE_JOB => {
            let job_id = text("job")?;
            let call = match maybe("action").as_deref() {
                None | Some("wait") => Call::AwaitRemoteJob { job: job_id, wait, session: Some(session.clone()) },
                Some("stop") => Call::StopRemoteJob { job: job_id, session: Some(session.clone()) },
                Some(other) => return Err(format!("{name}: unknown action `{other}`.")),
            };
            let answer = icebow_client::ask_once_with_timeout(home, call, client_timeout_for_wait(wait))?;
            let interrupted = answer["interrupted_by_user"].as_bool() == Some(true);
            let job: RemoteJob = serde_json::from_value(answer["remote_job"].clone()).map_err(|e| e.to_string())?;
            Ok((told_job_with_steer(&job, interrupted), None))
        }
        LIST_TERMINALS => {
            let answer = icebow_client::ask_once(home, Call::Terminals {})?;
            let mut shells: Vec<Shell> = serde_json::from_value(answer["terminals"].clone()).unwrap_or_default();
            shells.retain(|shell| crate::machine::terminals::visible_to_session(shell, session));
            Ok((listed_terminals(&shells), None))
        }
        READ_TERMINAL => {
            let call = Call::ReadTerminal {
                session: Some(session.clone()),
                terminal: maybe("terminal").map(TerminalId),
                tail_lines: given["tail_lines"].as_u64().map(|n| n as u32),
            };
            Ok((words(icebow_client::ask_once(home, call)?), None))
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
            // The person may have to allow it first.
            let within = client_timeout_for_wait(wait_secs + 90);
            Ok((told_dev_server_started(&icebow_client::ask_once_with_timeout(home, call, within)?), None))
        }
        STOP_DEV_SERVER => {
            let call = Call::StopDevServer { session: session.clone(), target: maybe("target") };
            let answer = icebow_client::ask_once(home, call)?;
            Ok((told_dev_server_stopped(&answer), None))
        }
        LIST_REX => {
            let call = Call::RexList { host: maybe("host") };
            let answer = icebow_client::ask_once(home, call)?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        MESSAGE_REX => {
            let wait_seconds = wait.min(90);
            let call = Call::RexSend {
                host: maybe("host").unwrap_or_default(),
                session: text("session")?,
                block: maybe("block"),
                message: text("message")?,
                submit: given["submit"].as_bool().unwrap_or(true),
                notify_on_done: given["notify_on_done"].as_bool().unwrap_or(true),
                include_reply_hint: given["include_reply_hint"].as_bool().unwrap_or(false),
                from_session: Some(session.clone()),
                wait_seconds,
            };
            let answer = icebow_client::ask_once_with_timeout(home, call, client_timeout_for_wait(wait_seconds))?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        READ_REX => {
            let call = Call::RexRead {
                host: maybe("host").unwrap_or_default(),
                session: text("session")?,
                block: maybe("block"),
                lines: given["lines"].as_u64().map(|n| n as usize),
            };
            let answer = icebow_client::ask_once(home, call)?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        START_REX => {
            let wait_seconds = wait.min(90);
            let call = Call::RexStart {
                host: maybe("host").unwrap_or_default(),
                label: maybe("label"),
                cwd: maybe("cwd"),
                command: maybe("command"),
                notify_on_done: given["notify_on_done"].as_bool().unwrap_or(true),
                include_reply_hint: given["include_reply_hint"].as_bool().unwrap_or(true),
                from_session: Some(session.clone()),
                wait_seconds,
            };
            let answer = icebow_client::ask_once_with_timeout(home, call, client_timeout_for_wait(wait_seconds))?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        BOARD => {
            let action = maybe("action").unwrap_or_else(|| "read".to_owned()).to_ascii_lowercase();
            match action.as_str() {
                "read" => {
                    let since_post = given["since"].as_u64();
                    let mut answer =
                        icebow_client::ask_once(home, Call::TeamRead { session: session.clone(), since_post })?;
                    leave_posts_at_once(&mut answer, since_post);
                    Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
                }
                "post" => {
                    let body = text("message")?;
                    let call =
                        Call::BoardPost { session: session.clone(), body, from_user: false, author_session: None };
                    let answer = icebow_client::ask_once(home, call)?;
                    Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
                }
                "task" => {
                    let status = match maybe("status") {
                        Some(word) => match TeamTaskStatus::named(&word.trim().to_ascii_lowercase()) {
                            TeamTaskStatus::Unknown => return Err(format!("{name}: unknown status `{word}`.")),
                            status => Some(status),
                        },
                        None => None,
                    };
                    let after = match &given["after"] {
                        Value::Null => None,
                        ids => Some(
                            serde_json::from_value(ids.clone())
                                .map_err(|_| format!("{name}: `after` must be a list of task numbers."))?,
                        ),
                    };
                    // An empty one says something here: no details, or nobody to do it.
                    let worded = |key: &str| given[key].as_str().map(|value| value.trim().to_owned());
                    let owner = worded("owner").map(|id| SessionId(id.trim_start_matches('@').to_owned()));
                    let edit = TeamTaskEdit {
                        task: number("task")?,
                        title: maybe("title"),
                        details: worded("details"),
                        status,
                        owner,
                        after,
                        seen_ms: None,
                    };
                    let call =
                        Call::BoardTask { session: session.clone(), edit, from_user: false, author_session: None };
                    Ok((icebow_client::ask_once(home, call)?.to_string(), None))
                }
                other => Err(format!("{name}: unknown action `{other}` (use \"read\", \"post\" or \"task\").")),
            }
        }
        FORGE => Ok((forge::invoke(home, session, given)?, None)),
        LIST_SCHEDULES => Ok((schedules::list(home, given)?, None)),
        MANAGE_SCHEDULE => Ok((schedules::manage(home, session, given)?, None)),
        SCHEDULE_STATUS => Ok((schedules::status(home, session, given)?, None)),
        PAST_SESSIONS => Ok((past::look(home, session, given)?, None)),
        SETTINGS => Ok((settings::act(home, session, given)?, None)),
        other => plugin_mcp::invoke(home, session, other, given),
    }
}
