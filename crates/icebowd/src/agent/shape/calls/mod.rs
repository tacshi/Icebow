//! Shaping ACP tool calls into concise human-readable steps and expandable step details: file
//! verbs, line-change counts, diff previews, ANSI-stripped capped output, and exit codes.

mod format;
mod timing;

use icebow_proto::{StepDetail, StepFile, StepKind, StepStatus, StepSubagent, StepTool};
use serde_json::Value;

pub(crate) use self::format::cap_step_output;
pub(super) use self::format::homely;
use self::format::{
    MAX_STEP_OUTPUT, OutputChunk, antigravity_purpose, call_command, call_cwd, call_file, call_file_count, call_path,
    cap_output, changes_suffix, clean_execute_title, diff_changes, effective_tool_name, extract_output,
    extract_skill_name, file_verb, format_codex_app_title, format_file_title, is_codex_subagent_activity,
    is_codex_web_search, is_generic_shell_title, is_question_tool_call, is_web_tool, looks_like_skill_output,
    parse_background_task_id, patches_file, skill_uri_name, strip_child_prefix, strip_skill_content_tags,
    with_child_prefix, writes_whole_file,
};
pub(in crate::agent) use self::format::{call_paths, call_title, is_mcp_call, mcp_tool_identity};
#[cfg(test)]
use self::format::{format_diff_preview, line_changes, strip_ansi};
pub(in crate::agent) use self::timing::StepTimes;
use super::{
    STEP, line,
    subagent::{SubagentClose, TaskStopKind},
};
use crate::agent::tool;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EmittedStep {
    pub(super) text: String,
    pub(super) detail: Option<StepDetail>,
    pub(super) update: bool,
}

#[derive(Default)]
pub(super) struct Call {
    id: String,
    name: String,
    title: String,
    child_prefix: Option<String>,
    own: Option<String>,
    own_tool: Option<String>,
    own_args: tool::own::OwnArgs,
    kind: String,
    purpose: Option<String>,
    changes: Option<(usize, usize)>,
    append: bool,
    writes: bool,
    patches: bool,
    shown: bool,
    read: Option<String>,
    file: Option<StepFile>,
    file_count: usize,
    command: Option<String>,
    cwd: Option<String>,
    brief: Option<String>,
    is_skill: bool,
    skill: Option<String>,
    is_web_search: bool,
    suppressed: bool,
    subagent: bool,
    subagent_meta: Option<StepSubagent>,
    subagent_poll: bool,
    subagent_close: Option<SubagentClose>,
    task_stop_kind: Option<TaskStopKind>,
    async_spawned: bool,
    /// Async background task id (e.g. a backgrounded `run_command`) linked to this non-subagent step.
    async_task_id: Option<String>,
    output: String,
    output_cut: bool,
    exit_code: Option<i32>,
    status: StepStatus,
    last_emitted: Option<(String, Option<StepDetail>)>,
    pictured: usize,
    is_mcp: bool,
    mcp_server: Option<String>,
    mcp_tool: Option<String>,
    mcp_input: Option<Value>,
    is_proposal: bool,
    proposed: bool,
    /// Its place among the turn's calls, first 0.
    order: usize,
    ended: bool,
}

impl Call {
    pub(super) fn new(id: String, order: usize) -> Self {
        Self { id, order, ..Self::default() }
    }

    pub(super) fn own_busy(&self) -> Option<&str> {
        self.own.as_deref()
    }

    /// Marks this call as Icebow's own tool if not yet claimed, returning its earlier title when
    /// it had already been announced under an unrecognized name.
    pub(super) fn claim_own(&mut self, busy: &str, announced: bool) -> Option<String> {
        if self.own.is_some() {
            return None;
        }
        self.own = Some(busy.to_owned());
        if self.own_tool.is_none() {
            self.own_tool = tool::own::name_from_busy(busy).map(str::to_owned);
        }
        announced.then(|| self.title.clone())
    }

    pub(super) fn order(&self) -> usize {
        self.order
    }

    pub(super) fn is_subagent_spawn(&self) -> bool {
        self.subagent_meta.is_some()
    }

    /// Whether this is a subagent at work, which the agent may be waiting for or not.
    pub(super) fn is_running_subagent(&self) -> bool {
        self.is_subagent_spawn() && self.status == StepStatus::Running
    }

    /// Leaves this call out of the timeline, for what it does shows elsewhere.
    pub(super) fn fold(&mut self) {
        self.suppressed = true;
        self.shown = true;
    }

    pub(super) fn is_running_async_subagent(&self) -> bool {
        self.async_spawned && self.status == StepStatus::Running
    }

    pub(super) fn is_running_non_subagent(&self) -> bool {
        !self.subagent
            && self.subagent_meta.is_none()
            && self.status == StepStatus::Running
            && self.shown
            && !self.suppressed
    }

    pub(super) fn is_running_async_command(&self) -> bool {
        self.is_running_non_subagent() && self.async_task_id.is_some()
    }

    pub(super) fn is_running_carried(&self) -> bool {
        self.is_running_async_subagent() || self.is_running_async_command()
    }

    pub(super) fn is_unbound_running_command(&self) -> bool {
        self.is_running_non_subagent()
            && self.async_task_id.is_none()
            && (self.kind == "execute" || self.command.is_some())
    }

    pub(super) fn bind_async_task_id(&mut self, task_id: &str) {
        let task_id = task_id.trim();
        if !task_id.is_empty() && self.async_task_id.is_none() {
            self.async_task_id = Some(task_id.to_owned());
        }
    }

    pub(super) fn matches_async_command_task(&self, task_id: Option<&str>, name: Option<&str>) -> bool {
        if !self.is_running_non_subagent() {
            return false;
        }
        let incoming_id = task_id.map(str::trim).filter(|id| !id.is_empty());
        if let Some(known) = self.async_task_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
            return incoming_id.is_some_and(|inc| {
                known == inc || known.rsplit('/').next() == Some(inc) || inc.rsplit('/').next() == Some(known)
            });
        }
        if !self.is_unbound_running_command() {
            return false;
        }
        let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) else {
            return false;
        };
        let eq =
            |cand: Option<&str>| cand.map(str::trim).is_some_and(|c| !c.is_empty() && c.eq_ignore_ascii_case(name));
        eq(self.purpose.as_deref())
            || eq(Some(self.bare_title()))
            || eq(self.command.as_deref())
            || self.command.as_deref().is_some_and(|cmd| cmd.contains(name) || name.contains(cmd))
    }

    pub(super) fn update_command_from_async_task(
        &mut self,
        task_id: Option<&str>,
        name: Option<&str>,
        status: StepStatus,
        summary: Option<String>,
    ) -> Option<EmittedStep> {
        if !self.matches_async_command_task(task_id, name) {
            return None;
        }
        if let Some(id) = task_id {
            self.bind_async_task_id(id);
        }
        if status == StepStatus::Running {
            return None;
        }
        self.finish_command_with(status, summary)
    }

    pub(super) fn finish_command_with(&mut self, status: StepStatus, summary: Option<String>) -> Option<EmittedStep> {
        if !self.is_running_non_subagent() {
            return None;
        }
        self.status = status;
        self.ended = true;
        if self.output.trim().is_empty()
            && let Some(text) = summary.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            let (capped, cut) = cap_output(text);
            self.output = capped;
            self.output_cut = cut;
        }
        let text = step(self)?;
        let detail = call_detail(self);
        let next = (text.clone(), detail.clone());
        if self.last_emitted.as_ref() == Some(&next) {
            return None;
        }
        self.last_emitted = Some(next);
        Some(EmittedStep { text, detail, update: true })
    }

    pub(super) fn finish_running_step(&mut self) -> Option<EmittedStep> {
        if self.is_running_async_subagent() {
            self.finish_async_subagent()
        } else {
            self.finish_command_with(StepStatus::Done, None)
        }
    }

    pub(super) fn is_running_non_swarm_subagent(&self) -> bool {
        self.is_running_async_subagent() && !self.is_swarm_worker()
    }

    pub(super) fn subagent_agent_id(&self) -> Option<&str> {
        self.subagent_meta.as_ref().and_then(|meta| meta.agent_id.as_deref()).filter(|id| !id.is_empty())
    }

    pub(super) fn subagent_role(&self) -> Option<&str> {
        self.subagent_meta.as_ref().map(|meta| meta.role.as_str()).filter(|r| !r.is_empty())
    }

    pub(super) fn bind_subagent_id(&mut self, agent_id: &str) -> Option<EmittedStep> {
        let agent_id = agent_id.trim();
        if agent_id.is_empty() {
            return None;
        }
        let meta = self.subagent_meta.as_mut()?;
        if meta.agent_id.as_deref() == Some(agent_id) {
            return None;
        }
        meta.agent_id = Some(agent_id.to_owned());
        if !self.shown {
            return None;
        }
        let text = step(self)?;
        let detail = call_detail(self);
        let next = (text.clone(), detail.clone());
        if self.last_emitted.as_ref() == Some(&next) {
            return None;
        }
        self.last_emitted = Some(next);
        Some(EmittedStep { text, detail, update: true })
    }

    pub(super) fn is_swarm_worker(&self) -> bool {
        self.subagent_meta.as_ref().is_some_and(|meta| meta.kind.as_deref() == Some("swarm"))
    }

    pub(super) fn is_subagent_poll(&self) -> bool {
        self.subagent_poll
    }

    pub(super) fn take_subagent_close(&mut self) -> Option<SubagentClose> {
        (self.ended && self.status != StepStatus::Failed).then(|| self.subagent_close.take()).flatten()
    }

    pub(super) fn raw_output(&self) -> &str {
        &self.output
    }

    pub(super) fn matches_subagent(&self, agent_id: Option<&str>, role: Option<&str>) -> bool {
        let Some(meta) = self.subagent_meta.as_ref() else {
            return false;
        };
        let incoming_id = agent_id.map(str::trim).filter(|id| !id.is_empty());
        let known_id = meta.agent_id.as_deref().map(str::trim).filter(|id| !id.is_empty());
        if let (Some(known), Some(incoming)) = (known_id, incoming_id) {
            return known == incoming;
        }
        let id_matches = incoming_id.is_some() && known_id == incoming_id;
        let role_matches = role.is_some_and(|r| !r.is_empty() && meta.role.eq_ignore_ascii_case(r));
        id_matches || role_matches
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
    }

    pub(super) fn update_subagent_live(
        &mut self,
        agent_id: Option<&str>,
        role: Option<&str>,
        status: StepStatus,
        activity: Option<String>,
        result: Option<String>,
    ) -> Option<EmittedStep> {
        if !self.matches_subagent(agent_id, role) {
            return None;
        }
        let meta = self.subagent_meta.as_mut()?;
        if meta.started_ms.is_none() {
            meta.started_ms = Some(Self::now_ms());
        }
        if meta.agent_id.is_none()
            && let Some(id) = agent_id.map(str::trim).filter(|id| !id.is_empty())
        {
            meta.agent_id = Some(id.to_owned());
        }
        self.status = status;
        if status == StepStatus::Running {
            if let Some(act) = activity.as_deref() {
                meta.record_activity(act);
            }
            meta.activity = activity;
        } else {
            meta.activity = None;
            meta.settle_steps(status);
            meta.finished_ms.get_or_insert_with(Self::now_ms);
        }
        if status != StepStatus::Running
            && let Some(result) = result.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            let (capped, cut) = cap_output(result);
            self.output = capped;
            self.output_cut = cut;
        }
        if !self.shown {
            return None;
        }
        let text = step(self)?;
        let detail = call_detail(self);
        let next = (text.clone(), detail.clone());
        if self.last_emitted.as_ref() == Some(&next) {
            return None;
        }
        self.last_emitted = Some(next);
        Some(EmittedStep { text, detail, update: true })
    }

    pub(super) fn finish_async_subagent(&mut self) -> Option<EmittedStep> {
        if !self.async_spawned || self.status != StepStatus::Running {
            return None;
        }
        self.status = StepStatus::Done;
        if let Some(meta) = self.subagent_meta.as_mut() {
            meta.activity = None;
            meta.settle_steps(StepStatus::Done);
            meta.finished_ms.get_or_insert_with(Self::now_ms);
        }
        if !self.shown {
            return None;
        }
        let text = step(self)?;
        let detail = call_detail(self);
        let next = (text.clone(), detail.clone());
        if self.last_emitted.as_ref() == Some(&next) {
            return None;
        }
        self.last_emitted = Some(next);
        Some(EmittedStep { text, detail, update: true })
    }

    pub(super) fn finish_async_subagent_matching(&mut self, close: &SubagentClose) -> Option<EmittedStep> {
        if !self.async_spawned || self.status != StepStatus::Running {
            return None;
        }
        let matches = match close {
            SubagentClose::AllSubagents => !self.is_swarm_worker(),
            SubagentClose::Ids(ids) => self
                .subagent_meta
                .as_ref()
                .is_some_and(|meta| meta.agent_id.as_deref().is_some_and(|aid| ids.iter().any(|id| id == aid))),
            SubagentClose::SwarmWorker(name) => {
                self.is_swarm_worker()
                    && self.subagent_meta.as_ref().is_some_and(|meta| meta.role.eq_ignore_ascii_case(name))
            }
            SubagentClose::AllSwarm => self.is_swarm_worker(),
        };
        if !matches {
            return None;
        }
        self.finish_async_subagent()
    }

    pub(super) fn is_in_flight(&self) -> bool {
        !self.ended && !self.async_spawned
    }

    pub(super) fn running_async_subagent_label(&self) -> Option<(usize, String)> {
        if !self.async_spawned || self.status != StepStatus::Running || !self.shown {
            return None;
        }
        Some((self.order, step(self)?))
    }

    /// Marks the plan written by this call as emitted, returning true only the first time.
    pub(super) fn mark_proposed(&mut self) -> bool {
        !std::mem::replace(&mut self.proposed, true)
    }

    fn bare_title(&self) -> &str {
        strip_child_prefix(self.title.trim(), self.child_prefix.as_deref()).trim()
    }

    fn effective_tool(&self) -> &str {
        effective_tool_name(&self.name, &self.title, self.child_prefix.as_deref())
    }

    /// If this call is an in-flight call not owned by Icebow, returns `(order, solo_label, short_label)`.
    /// `solo_label` is shown when this is the only running call; `short_label` is used when several
    /// calls run in parallel (e.g. `2 running · cargo test`).
    pub(super) fn waiting_label(&self) -> Option<(usize, String, String)> {
        if self.ended || self.own.is_some() || self.suppressed {
            return None;
        }
        if self.kind == "execute" {
            let bare = self.bare_title();
            let (solo, short) = match (&self.purpose, bare) {
                (Some(purpose), _) => {
                    let text = line(&with_child_prefix(purpose, self.child_prefix.as_deref()), STEP);
                    (text.clone(), text)
                }
                (None, "") => return Some((self.order, String::new(), String::new())),
                (None, command) if is_generic_shell_title(command) && self.command.is_none() => {
                    return Some((self.order, String::new(), String::new()));
                }
                (None, command) => (
                    line(&format!("Waiting for {command} to finish"), STEP),
                    line(&with_child_prefix(command, self.child_prefix.as_deref()), STEP),
                ),
            };
            return Some((self.order, solo, short));
        }
        if !self.shown || self.is_proposal {
            return None;
        }
        let label = step(self)?;
        Some((self.order, label.clone(), label))
    }

    /// Concise ongoing label for a tool call that has been announced before its arguments arrive,
    /// or that does not emit a step of its own (such as writing a plan or searching tools).
    pub(super) fn pending_busy(&self) -> Option<&'static str> {
        if self.is_proposal {
            return Some("Writing a plan\u{2026}");
        }
        let tool = self.effective_tool();
        if matches!(tool, "ask_question" | "AskUserQuestion" | "question") {
            return None;
        }
        if is_guardian_call(self) {
            return Some("Guardian reviewing\u{2026}");
        }
        if self.title.trim() == "ToolSearch" || self.name == "ToolSearch" {
            return Some("Searching tools\u{2026}");
        }
        if self.is_skill || tool.eq_ignore_ascii_case("skill") {
            return Some("Loading skill\u{2026}");
        }
        match tool {
            "invoke_subagent" | "Agent" | "Task" | "task" | "subagent" | "spawn_agent" | "spawnAgent"
            | "spawn_subagent" => {
                return Some("Starting a subagent\u{2026}");
            }
            "run_workflow" => return Some("Starting a workflow\u{2026}"),
            "manage_subagents" | "ListAgents" => return Some("Checking on subagents\u{2026}"),
            "webfetch" | "web_fetch" | "WebFetch" | "fetch_url" | "read_url_content" => {
                return Some("Fetching\u{2026}");
            }
            "websearch" | "web_search" | "WebSearch" | "search_web" | "codesearch" => {
                return Some("Searching web\u{2026}");
            }
            _ => {}
        }
        match file_verb(tool, &self.kind, self.append, self.writes, self.patches) {
            Some("Read") => Some("Reading\u{2026}"),
            Some("Edit") => Some("Editing\u{2026}"),
            Some("Write" | "Append") => Some("Writing a file\u{2026}"),
            Some("Delete") => Some("Deleting a file\u{2026}"),
            Some("Move") => Some("Moving a file\u{2026}"),
            Some("Search") => Some("Searching\u{2026}"),
            _ => match self.kind.as_str() {
                "execute" => Some("Running a command\u{2026}"),
                "fetch" => Some("Fetching\u{2026}"),
                "think" => Some("Thinking\u{2026}"),
                _ => None,
            },
        }
    }

    fn opens_file(&self) -> bool {
        self.kind == "read"
            || file_verb(self.effective_tool(), &self.kind, self.append, self.writes, self.patches) == Some("Read")
    }

    /// Yields pictures newly returned by this call, passing the file path it read from if known,
    /// the call's id, and whether it is a call that reads.
    pub(super) fn fresh_pictures<T>(
        &mut self,
        pictures: &[&Value],
        mut make: impl FnMut(&Value, Option<&String>, &str, bool) -> Option<T>,
    ) -> Vec<T> {
        let opens = self.opens_file();
        let (read, id) = (self.read.as_ref(), self.id.as_str());
        let fresh = pictures.iter().skip(self.pictured).filter_map(|block| make(block, read, id, opens)).collect();
        self.pictured = self.pictured.max(pictures.len());
        fresh
    }

    /// When a file-reading call finishes without returning any image content block (e.g. a
    /// provider that omits image bytes from ACP `tool_call_update.content`), returns
    /// `(id, path, cwd)` once so the host can keep a copy of the image the agent just viewed.
    pub(super) fn take_completed_read_path(&mut self) -> Option<(&str, &str, Option<&str>)> {
        if self.pictured > 0 || !self.ended || self.status != StepStatus::Done || !self.opens_file() {
            return None;
        }
        let path = self.read.as_deref().or_else(|| self.file.as_ref().map(|file| file.path.as_str()))?;
        self.pictured = 1;
        Some((self.id.as_str(), path, self.cwd.as_deref()))
    }

    pub(super) fn hear(&mut self, kind: &str, update: &Value, is_proposed: bool) -> Option<EmittedStep> {
        let status_str = update["status"].as_str();
        let terminal_exited = update["_meta"]["terminal_exit"].is_object();
        let ended_now = matches!(status_str, Some("completed" | "failed")) || terminal_exited;
        self.ended |= ended_now;
        if self.own.is_none()
            && let Some(found) = tool::identify_own(update)
        {
            self.own = Some(found.busy.to_owned());
            self.own_tool = Some(found.tool);
        }
        if self.own.is_some() {
            tool::own::extract_args(update, &mut self.own_args);
        }
        if let Some(name) = super::subagent::tool_name(update) {
            name.clone_into(&mut self.name);
        }
        if let Some(of) = update["kind"].as_str() {
            of.clone_into(&mut self.kind);
        }
        if let Some(title) = update["title"].as_str() {
            title.clone_into(&mut self.title);
        }
        if let Some(child_title) =
            update["_meta"]["opencode/child-session"]["title"].as_str().map(str::trim).filter(|t| !t.is_empty())
        {
            self.child_prefix = Some(child_title.to_owned());
        }
        if is_mcp_call(update, &self.name, &self.title) {
            self.is_mcp = true;
        }
        if self.own.is_some() || self.is_mcp {
            if let Some(args) = tool::payload::extract_mcp_arguments(update) {
                self.mcp_input = Some(args);
            }
            if self.own.is_none()
                && (self.mcp_server.is_none() || self.mcp_tool.is_none())
                && let Some((server, tool_name, _)) = mcp_tool_identity(update)
            {
                self.mcp_server = Some(server);
                self.mcp_tool = Some(tool_name);
            }
        }
        if update["rawInput"]["Append"] == true || update["rawInput"]["append"] == true {
            self.append = true;
        }
        if patches_file(update) {
            self.patches = true;
        }
        if writes_whole_file(update) {
            self.writes = true;
        }
        let tool_name = self.effective_tool().to_owned();
        if let Some(changes) = diff_changes(update, &tool_name, &self.kind) {
            self.changes = Some(changes);
        }
        let described = ["description", "Description", "toolSummary"]
            .into_iter()
            .find_map(|key| update["rawInput"][key].as_str())
            .or_else(|| update["_meta"]["intent"].as_str());
        if let Some(purpose) = described.filter(|said| !said.trim().is_empty()) {
            self.purpose = Some(purpose.to_owned());
        }
        match antigravity_purpose(update) {
            Some(Some(purpose)) => self.purpose = Some(purpose),
            Some(None) => {
                self.suppressed = true;
                self.shown = true;
            }
            None => {}
        }
        if is_question_tool_call(update, &tool_name, &self.kind) {
            self.suppressed = true;
            self.shown = true;
        }
        if is_codex_web_search(update, self.bare_title()) {
            self.is_web_search = true;
        }
        if is_codex_subagent_activity(update) {
            self.subagent = true;
        }
        let is_task_stop = tool_name == "TaskStop";
        if let Some(sub) = super::subagent::describe(update, &self.name, self.bare_title()) {
            if !is_task_stop {
                self.subagent = true;
            }
            self.subagent_poll = sub.is_poll;
            self.async_spawned |= sub.async_launch;
            if let Some(close) = sub.close
                && (!is_task_stop || self.task_stop_kind != Some(TaskStopKind::Command))
            {
                self.subagent_close = Some(close);
            }
            if !is_task_stop || self.task_stop_kind.is_none() {
                if let Some(label) = sub.label {
                    self.purpose = Some(label);
                } else if self.purpose.is_none() {
                    self.purpose = Some(sub.fallback.to_owned());
                }
            }
            if let Some(brief) = sub.brief {
                self.brief = Some(brief);
            }
            if let Some(mut incoming) = sub.detail {
                match &mut self.subagent_meta {
                    Some(existing) => {
                        if !incoming.role.is_empty() {
                            existing.role = incoming.role;
                        }
                        if incoming.kind.is_some() {
                            existing.kind = incoming.kind;
                        }
                        if incoming.model.is_some() {
                            existing.model = incoming.model;
                        }
                        if incoming.workspace.is_some() {
                            existing.workspace = incoming.workspace;
                        }
                        if incoming.brief.is_some() {
                            existing.brief = incoming.brief;
                        }
                        if incoming.count.is_some() {
                            existing.count = incoming.count;
                        }
                        if existing.started_ms.is_none() {
                            existing.started_ms = incoming.started_ms.or_else(|| Some(Self::now_ms()));
                        }
                    }
                    None => {
                        incoming.started_ms.get_or_insert_with(Self::now_ms);
                        self.subagent_meta = Some(incoming);
                    }
                }
            }
        }
        if let Some(read) = call_path(update) {
            self.read = Some(read);
        }
        let paths_count = call_file_count(update);
        if paths_count > self.file_count {
            self.file_count = paths_count;
        }
        let verb = file_verb(&tool_name, &self.kind, self.append, self.writes, self.patches);
        if let Some(cmd) = call_command(update, &tool_name, verb, &self.kind) {
            self.command = Some(cmd);
        }
        if let Some(cwd) = call_cwd(update) {
            self.cwd = Some(cwd);
        }
        if self.file_count > 1 {
            self.file = None;
        } else if let Some(file) = call_file(update, &tool_name, &self.kind, self.append, self.writes, self.patches) {
            match &mut self.file {
                Some(existing) => {
                    existing.path = file.path;
                    if file.lines.is_some() {
                        existing.lines = file.lines;
                    }
                }
                None => self.file = Some(file),
            }
        }
        let is_read = verb == Some("Read") && self.own.is_none();
        let (chunk, code) = extract_output(update, is_read);
        if let Some(code) = code {
            self.exit_code = Some(code);
        }
        let chunk_is_skill = match &chunk {
            Some(OutputChunk::Append(text) | OutputChunk::Replace(text) | OutputChunk::TerminalOutput(text)) => {
                looks_like_skill_output(text)
            }
            None => false,
        };
        let uri_skill = self.read.as_deref().and_then(skill_uri_name).or_else(|| skill_uri_name(self.bare_title()));
        if tool_name.eq_ignore_ascii_case("skill")
            || uri_skill.is_some()
            || chunk_is_skill
            || looks_like_skill_output(&self.output)
        {
            self.is_skill = true;
        }
        if self.is_skill {
            let sample = match &chunk {
                Some(OutputChunk::Append(text) | OutputChunk::Replace(text) | OutputChunk::TerminalOutput(text)) => {
                    text.as_str()
                }
                None => self.output.as_str(),
            };
            if let Some(skill) =
                uri_skill.or_else(|| extract_skill_name(update, &self.title, self.child_prefix.as_deref(), sample))
            {
                self.skill = Some(skill);
            }
        }
        match chunk {
            Some(OutputChunk::Append(delta)) => {
                self.output.push_str(&delta);
                if self.is_skill && looks_like_skill_output(&self.output) {
                    self.output = strip_skill_content_tags(&self.output);
                }
                if self.output.len() > MAX_STEP_OUTPUT * 2 {
                    let source = if self.own.is_some() || self.is_mcp {
                        tool::payload::sanitize_mcp_output_text(&self.output).unwrap_or_default()
                    } else {
                        std::mem::take(&mut self.output)
                    };
                    let (capped, _) = cap_output(&source);
                    self.output = capped;
                    self.output_cut = true;
                }
            }
            Some(OutputChunk::TerminalOutput(chunk_text)) => {
                if !self.output.is_empty() && chunk_text.starts_with(&self.output) {
                    self.output = chunk_text;
                } else {
                    self.output.push_str(&chunk_text);
                }
                if self.output.len() > MAX_STEP_OUTPUT * 2 {
                    let source = if self.own.is_some() || self.is_mcp {
                        tool::payload::sanitize_mcp_output_text(&self.output).unwrap_or_default()
                    } else {
                        std::mem::take(&mut self.output)
                    };
                    let (capped, _) = cap_output(&source);
                    self.output = capped;
                    self.output_cut = true;
                }
            }
            Some(OutputChunk::Replace(full)) => {
                let cleaned = if self.is_skill && looks_like_skill_output(&full) {
                    strip_skill_content_tags(&full)
                } else if self.own.is_some() || self.is_mcp {
                    tool::payload::sanitize_mcp_output_text(&full).unwrap_or_default()
                } else {
                    full
                };
                let (capped, cut) = cap_output(&cleaned);
                self.output = capped;
                self.output_cut = cut;
            }
            None => {}
        }
        if self.subagent_meta.is_some()
            && let Some(agent_id) = super::subagent::parse_spawn_receipt_from(update, &self.output)
        {
            self.async_spawned = true;
            if let Some(meta) = self.subagent_meta.as_mut() {
                meta.agent_id = Some(agent_id);
            }
            self.output.clear();
            self.output_cut = false;
        } else if self.subagent_meta.is_none()
            && self.async_task_id.is_none()
            && let Some(task_id) = parse_background_task_id(&self.output)
        {
            self.async_task_id = Some(task_id);
        }
        if let Some(answer) = super::subagent::answer(update) {
            (self.output, self.output_cut) = cap_output(&answer);
        }
        if is_task_stop
            && self.task_stop_kind.is_none()
            && let Some(receipt) = super::subagent::parse_task_stop_receipt(update, &self.output)
        {
            self.task_stop_kind = Some(receipt.kind);
            self.subagent = receipt.kind == TaskStopKind::Subagent;
            self.purpose = Some(receipt.label.to_owned());
            if receipt.kind == TaskStopKind::Command {
                self.subagent_close = None;
                if let Some(cmd) = receipt.command {
                    self.command = Some(cmd);
                }
            }
            let (capped, cut) = cap_output(&receipt.output);
            self.output = capped;
            self.output_cut = cut;
        }
        let mcp_error = (self.own.is_some() || self.is_mcp) && mcp_output_is_error(update);
        match status_str {
            Some("in_progress" | "pending") => self.status = StepStatus::Running,
            // Grok Build announces a call without its status, which is then pending.
            None if kind == "tool_call" && self.subagent_meta.is_some() => self.status = StepStatus::Running,
            Some("failed") => self.status = StepStatus::Failed,
            Some("completed") => {
                if self.async_spawned && self.exit_code.is_none_or(|c| c == 0) {
                    self.status = StepStatus::Running;
                    self.output.clear();
                    self.output_cut = false;
                } else {
                    self.status = if self.exit_code.is_some_and(|c| c != 0) || mcp_error {
                        StepStatus::Failed
                    } else {
                        StepStatus::Done
                    };
                }
            }
            _ if terminal_exited => {
                if self.async_spawned && self.exit_code.is_none_or(|c| c == 0) {
                    self.status = StepStatus::Running;
                    self.output.clear();
                    self.output_cut = false;
                } else {
                    self.status = if self.exit_code.is_some_and(|c| c != 0) || mcp_error {
                        StepStatus::Failed
                    } else {
                        StepStatus::Done
                    };
                }
            }
            _ => {}
        }
        if matches!(self.status, StepStatus::Done | StepStatus::Failed)
            && let Some(meta) = self.subagent_meta.as_mut()
        {
            meta.settle_steps(self.status);
            meta.finished_ms.get_or_insert_with(Self::now_ms);
        }
        if self.own.is_some() {
            if !self.ended || self.shown {
                return None;
            }
            self.shown = true;
            let tool = self.own_tool.as_deref()?;
            let failed = self.status == StepStatus::Failed;
            let ctx = tool::own::OwnStepContext {
                id: &self.id,
                tool,
                args: &self.own_args,
                raw_input: self.mcp_input.as_ref(),
                failed,
                raw_output: &self.output,
                output_cut: self.output_cut,
                child_prefix: self.child_prefix.as_deref(),
            };
            let (text, detail) = tool::own::format_own_step(&ctx, STEP, cap_output)?;
            return Some(EmittedStep { text, detail, update: false });
        }

        let pending_shell_placeholder = status_str == Some("pending")
            && self.kind == "execute"
            && self.command.is_none()
            && self.purpose.is_none()
            && is_generic_shell_title(self.bare_title());
        let named = !pending_shell_placeholder
            && update["title"].is_string()
            && (kind == "tool_call_update" || update["rawInput"].as_object().is_some_and(|input| !input.is_empty()));
        let waits = kind == "tool_call_update" && self.kind == "execute" && self.purpose.is_none();
        let going = matches!(status_str, Some("in_progress" | "completed" | "failed"));
        // A plan written for the person to review shows as itself, not as the file written.
        self.is_proposal |= is_proposed;
        self.shown |= is_proposed;
        if self.shown {
            let text = step(self)?;
            let label_changed = self.last_emitted.as_ref().is_some_and(|(prev, _)| prev != &text);
            if (!ended_now && !label_changed) || self.last_emitted.is_none() {
                return None;
            }
            let detail = call_detail(self);
            let next = (text.clone(), detail.clone());
            if self.last_emitted.as_ref() == Some(&next) {
                return None;
            }
            self.last_emitted = Some(next);
            return Some(EmittedStep { text, detail, update: true });
        }
        if !(going || named && !waits) {
            return None;
        }
        self.shown = true;
        let text = step(self)?;
        let detail = call_detail(self);
        self.last_emitted = Some((text.clone(), detail.clone()));
        Some(EmittedStep { text, detail, update: false })
    }
}

fn mcp_output_is_error(update: &Value) -> bool {
    let raw = &update["rawOutput"];
    raw["isError"] == true
        || raw["is_error"] == true
        || raw["Ok"]["isError"] == true
        || raw["Ok"]["is_error"] == true
        || raw["Err"].is_object()
        || raw["Err"].is_string()
        || update["error"].is_string()
        || update["error"].is_object()
}

fn call_step_tool(call: &Call) -> Option<Box<StepTool>> {
    if !call.is_mcp {
        return None;
    }
    let name = call
        .mcp_tool
        .clone()
        .or_else(|| {
            let eff = call.effective_tool();
            (!eff.is_empty() && eff != "call_mcp_tool").then(|| eff.to_owned())
        })
        .unwrap_or_else(|| call.bare_title().to_owned());
    let input = call.mcp_input.as_ref().and_then(|args| tool::payload::sanitize_mcp_input(Some(&name), args));
    let step_tool = StepTool { server: call.mcp_server.clone(), name, input };
    (!step_tool.is_empty()).then(|| Box::new(step_tool))
}

fn call_detail(call: &Call) -> Option<StepDetail> {
    let step_tool = call_step_tool(call);
    let command = if call.subagent || call.is_mcp {
        None
    } else {
        call.command.clone().or_else(|| {
            if call.kind != "execute" {
                return None;
            }
            let title = clean_execute_title(call.bare_title(), &call.name);
            (!is_generic_shell_title(title)).then(|| title.to_owned())
        })
    };
    let (output, cut) = if call.output.trim().is_empty() {
        match call.brief.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
            Some(brief) => {
                let (capped, was_cut) = cap_output(brief);
                (Some(capped), was_cut)
            }
            None => (None, false),
        }
    } else if call.is_mcp {
        match tool::payload::sanitize_mcp_output_text(&call.output) {
            Some(cleaned) => {
                let (capped, was_cut) = cap_output(&cleaned);
                ((!capped.trim().is_empty()).then_some(capped), call.output_cut || was_cut)
            }
            None => (None, false),
        }
    } else {
        let (capped, was_cut) = cap_output(&call.output);
        (Some(capped), call.output_cut || was_cut)
    };
    let subagent = call.subagent_meta.as_ref().map(|meta| {
        let mut cloned = meta.clone();
        if let Some(brief) = cloned.brief.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
            let (capped, _) = cap_output(brief);
            cloned.brief = Some(capped);
        }
        Box::new(cloned)
    });
    let detail = StepDetail {
        id: call.id.clone(),
        status: call.status,
        kind: call_kind(call),
        computer: None,
        command,
        cwd: call.cwd.clone(),
        output,
        cut,
        exit_code: call.exit_code,
        file: call.file.clone(),
        subagent,
        prompt: None,
        tool: step_tool,
        started_ms: None,
        finished_ms: None,
    };
    let had_detail = call.last_emitted.as_ref().is_some_and(|(_, prev)| prev.is_some());
    if !had_detail
        && !detail.is_expandable()
        && detail.kind.is_none()
        && detail.file.is_none()
        && detail.subagent.is_none()
        && detail.status == StepStatus::Done
    {
        return None;
    }
    Some(detail)
}

fn is_guardian_review_title(title: &str) -> bool {
    let trimmed = title.trim();
    trimmed.eq_ignore_ascii_case("Guardian Review")
        || trimmed
            .strip_prefix("Guardian Review")
            .or_else(|| trimmed.strip_prefix("Guardian review"))
            .is_some_and(|rest| rest.starts_with(':') || rest.starts_with(' ') || rest.starts_with('\u{2026}'))
}

fn is_guardian_call(call: &Call) -> bool {
    call.id.starts_with("guardian_assessment")
        || (matches!(call.kind.as_str(), "" | "think" | "other") && is_guardian_review_title(&call.title))
}

fn call_kind(call: &Call) -> Option<StepKind> {
    if is_guardian_call(call) {
        return Some(StepKind::Guardian);
    }
    if call.subagent || call.subagent_meta.is_some() {
        return Some(StepKind::Subagent);
    }
    if call.task_stop_kind == Some(TaskStopKind::Command) {
        return Some(StepKind::Command);
    }
    let tool = call.effective_tool();
    if call.is_skill || tool.eq_ignore_ascii_case("skill") {
        return Some(StepKind::Read);
    }
    if call.is_mcp {
        return Some(StepKind::Tool);
    }
    if call.kind == "fetch" || call.is_web_search || is_web_tool(tool) {
        return Some(StepKind::Web);
    }
    if let Some(verb) = file_verb(tool, &call.kind, call.append, call.writes, call.patches) {
        return Some(match verb {
            "Search" => StepKind::Search,
            "Read" => StepKind::Read,
            _ => StepKind::Edit,
        });
    }
    match tool {
        "run_command" | "run_shell_command" | "Bash" | "bash" | "shell" | "shell_command" | "code_exec" | "exec"
        | "eval" | "powershell" | "PowerShell" | "terminal" | "execute_command" | "command_status"
        | "send_command_input" | "manage_task" | "Monitor" | "cd" => return Some(StepKind::Command),
        "ToolSearch" => return Some(StepKind::Search),
        "write_plan" | "update_plan" | "update_steps" | "TodoWrite" | "todowrite" | "todo_write" | "update_todo"
        | "todo" | "todoread" | "TaskCreate" | "TaskUpdate" | "TaskList" | "TaskGet" | "ExitPlanMode"
        | "EnterPlanMode" => {
            return Some(StepKind::Plan);
        }
        "schedule" => return Some(StepKind::Automation),
        _ => {}
    }
    match call.kind.as_str() {
        "execute" => return Some(StepKind::Command),
        "think" => return Some(StepKind::Think),
        _ => {}
    }
    if call.command.is_some() {
        return Some(StepKind::Command);
    }
    None
}

fn format_provider_tool_title(call: &Call, bare_title: &str) -> Option<String> {
    let tool = call.effective_tool();
    if call.is_skill || tool.eq_ignore_ascii_case("skill") {
        return Some(match call.skill.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(name) => format!("Load skill {name}"),
            None => "Load skill".to_owned(),
        });
    }
    if let Some((prefix, rest)) = bare_title.split_once(": ")
        && is_web_tool(prefix.trim())
        && !rest.trim().is_empty()
    {
        let rest = rest.trim();
        return Some(match prefix.trim().to_ascii_lowercase().as_str() {
            "webfetch" | "web_fetch" | "fetch_url" | "read_url_content" => format!("Fetch {rest}"),
            _ => format!("Web search {rest}"),
        });
    }
    let bare_is_tool = bare_title.is_empty() || bare_title.eq_ignore_ascii_case(tool);
    if !bare_is_tool {
        return None;
    }
    match tool.to_ascii_lowercase().as_str() {
        "webfetch" | "web_fetch" | "fetch_url" | "read_url_content" => Some(match call.command.as_deref() {
            Some(url) => format!("Fetch {url}"),
            None => "Fetch".to_owned(),
        }),
        "websearch" | "web_search" | "search_web" | "codesearch" => Some(match call.command.as_deref() {
            Some(query) => format!("Web search {query}"),
            None => "Web search".to_owned(),
        }),
        "cd" => Some(match call.read.as_deref() {
            Some(path) => format!("cd {}", homely(path, crate::projects::home_dir().as_deref())),
            None => "cd".to_owned(),
        }),
        "todo" => Some("Update todos".to_owned()),
        "todoread" => Some("Read todos".to_owned()),
        "wait" => Some("Wait for background work".to_owned()),
        "cancel" => Some("Cancel background work".to_owned()),
        _ => None,
    }
}

fn step(call: &Call) -> Option<String> {
    let raw_title = call.title.trim();
    if raw_title.is_empty() || raw_title == "ToolSearch" || call.own.is_some() || call.suppressed {
        return None;
    }
    let title = call.bare_title();
    if title.is_empty() || title == "ToolSearch" {
        return None;
    }
    let words = match (&call.purpose, call.kind.as_str()) {
        (Some(purpose), _) => purpose.clone(),
        (None, _) if call.is_mcp => {
            format_codex_app_title(&call.name, title, &Value::Null).unwrap_or_else(|| title.to_owned())
        }
        (None, "execute") => format!("Run {}", clean_execute_title(title, &call.name)),
        (None, _) => format_provider_tool_title(call, title)
            .or_else(|| {
                format_file_title(
                    Some(title),
                    &call.name,
                    &call.kind,
                    call.append,
                    call.writes,
                    call.patches,
                    call.read.as_deref(),
                    call.command.as_deref(),
                    call.file_count,
                )
            })
            .unwrap_or_else(|| title.to_owned()),
    };
    let words = with_child_prefix(&words, call.child_prefix.as_deref());
    let suffix = changes_suffix(call.changes);
    if suffix.is_empty() || words.ends_with(&suffix) {
        Some(line(&words, STEP))
    } else {
        let head = line(&words, STEP.saturating_sub(suffix.len() + 1));
        Some(format!("{head} {suffix}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_output_preserves_head_and_tail_when_over_budget() {
        let big = format!("HEAD_MARKER\n{}\nTAIL_MARKER", "x".repeat(MAX_STEP_OUTPUT + 2048));
        let (capped, cut) = cap_output(&big);
        assert!(cut);
        assert!(capped.starts_with("HEAD_MARKER"));
        assert!(capped.ends_with("TAIL_MARKER"));
        assert!(capped.contains("output truncated"));
    }

    #[test]
    fn non_expandable_running_call_keeps_detail_id_on_completion() {
        let mut call = Call::new("sub_check_1".into(), 0);
        let start = serde_json::json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "sub_check_1",
            "name": "manage_subagents",
            "kind": "other",
            "status": "in_progress",
            "title": "manage_subagents",
            "rawInput": { "Action": "list" }
        });
        let first = call.hear("tool_call", &start, false).expect("in-progress call emits step");
        assert!(!first.update);
        let first_detail = first.detail.expect("in-progress call carries Running detail");
        assert_eq!(first_detail.id, "sub_check_1");
        assert_eq!(first_detail.status, StepStatus::Running);

        let end = serde_json::json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "sub_check_1",
            "status": "completed"
        });
        let finished = call.hear("tool_call_update", &end, false).expect("completion updates existing step");
        assert!(finished.update);
        let done_detail = finished.detail.expect("completion must keep StepDetail id so client folds in place");
        assert_eq!(done_detail.id, "sub_check_1");
        assert_eq!(done_detail.status, StepStatus::Done);
    }

    #[test]
    fn strip_ansi_handles_escape_before_multibyte_utf8_without_panicking() {
        assert_eq!(strip_ansi("before\x1b—after\x1b中end"), "beforeafterend");
    }

    #[test]
    fn line_changes_and_preview_handle_distant_hunks_in_large_files() {
        let old_lines: Vec<String> = (1..=2000).map(|n| format!("line {n}")).collect();
        let mut new_lines = old_lines.clone();
        new_lines[19] = "line 20 edited".into();
        new_lines.insert(20, "line 20 extra".into());
        // Index shifted by +1 after the insertion above: original line 1800 is now at index 1800.
        new_lines[1800] = "line 1800 edited".into();

        let old = old_lines.join("\n");
        let new = new_lines.join("\n");

        assert_eq!(line_changes(&old, &new), (3, 2));

        let preview = format_diff_preview(&old, &new);
        assert_eq!(
            preview,
            [
                "  line 18",
                "  line 19",
                "- line 20",
                "+ line 20 edited",
                "+ line 20 extra",
                "  line 21",
                "  line 22",
                "\u{22ef}",
                "  line 1798",
                "  line 1799",
                "- line 1800",
                "+ line 1800 edited",
                "  line 1801",
                "  line 1802",
            ]
            .join("\n")
        );

        let mut call = Call::new("big_edit".into(), 0);
        let update = serde_json::json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "big_edit",
            "name": "edit_file",
            "kind": "edit",
            "status": "completed",
            "title": "Edit src/screens/panels/rex/split/mod.rs",
            "content": [{ "type": "diff", "path": "src/screens/panels/rex/split/mod.rs", "oldText": old, "newText": new }]
        });
        let emitted = call.hear("tool_call_update", &update, false).expect("completed edit emits step");
        assert_eq!(emitted.text, "Edit src/screens/panels/rex/split/mod.rs +3 -2");
        let detail = emitted.detail.expect("edit carries detail");
        assert!(!detail.cut);
        assert_eq!(detail.output.as_deref(), Some(preview.as_str()));
    }

    #[test]
    fn format_diff_preview_merges_adjacent_hunks_and_handles_edge_cases() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let new = "a\nB\nc\nd\ne\nF\ng\nh\n";
        assert_eq!(line_changes(old, new), (2, 2));
        assert_eq!(format_diff_preview(old, new), "  a\n- b\n+ B\n  c\n  d\n  e\n- f\n+ F\n  g\n  h");

        assert_eq!(line_changes(old, old), (0, 0));
        assert_eq!(format_diff_preview(old, old), "");

        assert_eq!(line_changes("", "x\ny\n"), (2, 0));
        assert_eq!(format_diff_preview("", "x\ny\n"), "+ x\n+ y");

        assert_eq!(line_changes("x\ny\n", ""), (0, 2));
        assert_eq!(format_diff_preview("x\ny\n", ""), "- x\n- y");

        assert_eq!(line_changes("a\nb", "a\nb\nc"), (1, 0));
        assert_eq!(format_diff_preview("a\nb", "a\nb\nc"), "  a\n  b\n+ c");
    }

    #[test]
    fn codex_apps_calls_format_cleanly_without_shell_prompt_and_extract_mcp_errors() {
        let mut call = Call::new("call_gh_pr".into(), 0);
        let start = serde_json::json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_gh_pr",
            "kind": "execute",
            "status": "in_progress",
            "title": "codex_apps: github.create_pull_request",
            "rawInput": { "owner": "tacshi", "repo": "Leaflet", "title": "Fix PR" }
        });
        let started = call.hear("tool_call", &start, false).expect("codex_apps emits step");
        assert_eq!(started.text, "GitHub \u{00b7} Create pull request");
        let start_detail = started.detail.expect("step carries detail");
        assert_eq!(start_detail.kind, Some(StepKind::Tool));
        assert_eq!(start_detail.command, None, "MCP/Codex App calls must not render a fake `$` shell prompt");
        let start_tool = start_detail.tool.as_deref().expect("MCP/Codex App step carries StepTool");
        assert_eq!(start_tool.display_name(), "codex_apps \u{00b7} github.create_pull_request");
        assert!(start_tool.input.as_deref().is_some_and(|i| i.contains("\"repo\": \"Leaflet\"")));

        let failed = serde_json::json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_gh_pr",
            "status": "failed",
            "rawOutput": { "Err": { "message": "GitHub connector requires re-authentication" } }
        });
        let ended = call.hear("tool_call_update", &failed, false).expect("failure updates step");
        let end_detail = ended.detail.expect("failure carries output detail");
        assert_eq!(end_detail.status, StepStatus::Failed);
        assert_eq!(end_detail.command, None);
        assert_eq!(
            end_detail.tool.as_deref().map(StepTool::display_name).as_deref(),
            Some("codex_apps \u{00b7} github.create_pull_request")
        );
        assert_eq!(end_detail.output.as_deref(), Some("GitHub connector requires re-authentication"));

        // Standard MCP CallToolResult content array inside rawOutput is extracted too.
        let mut mcp_ok = Call::new("call_slack".into(), 1);
        let done = serde_json::json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_slack",
            "kind": "other",
            "status": "completed",
            "title": "codex_apps: slack.list_channels",
            "rawOutput": { "Ok": { "content": [{ "type": "text", "text": "#general\n#releases" }] } }
        });
        let emitted = mcp_ok.hear("tool_call_update", &done, false).expect("completed MCP step");
        assert_eq!(emitted.text, "Slack \u{00b7} List channels");
        let slack_detail = emitted.detail.unwrap();
        assert_eq!(
            slack_detail.tool.as_deref().map(StepTool::display_name).as_deref(),
            Some("codex_apps \u{00b7} slack.list_channels")
        );
        assert_eq!(slack_detail.output.as_deref(), Some("#general\n#releases"));
    }
}
