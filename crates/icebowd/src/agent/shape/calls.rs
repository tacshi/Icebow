//! Shaping ACP tool calls into concise human-readable steps and expandable step details: file
//! verbs, line-change counts, diff previews, ANSI-stripped capped output, and exit codes.

use std::ops::Range;

use icebow_proto::{StepDetail, StepFile, StepKind, StepStatus, StepSubagent};
use imara_diff::{Algorithm, Diff, InternedInput};
use serde_json::Value;

use super::{
    STEP, line,
    subagent::{SubagentClose, TaskStopKind},
};
use crate::agent::tool;

const MAX_STEP_OUTPUT: usize = 16 * 1024;
const STEP_OUTPUT_HEAD: usize = 8 * 1024;
const STEP_OUTPUT_TAIL: usize = 7 * 1024;
const DIFF_CONTEXT: usize = 2;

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
        announced.then(|| self.title.clone())
    }

    pub(super) fn order(&self) -> usize {
        self.order
    }

    pub(super) fn is_subagent_spawn(&self) -> bool {
        self.subagent_meta.is_some()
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
        if meta.agent_id.is_none()
            && let Some(id) = agent_id.map(str::trim).filter(|id| !id.is_empty())
        {
            meta.agent_id = Some(id.to_owned());
        }
        self.status = status;
        meta.activity = if status == StepStatus::Running { activity } else { None };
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
            "invoke_subagent" | "Agent" | "Task" | "task" | "subagent" | "spawn_agent" | "spawnAgent" => {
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

    /// Yields pictures newly returned by this call, passing the file path it read from if known.
    pub(super) fn fresh_pictures<T>(
        &mut self,
        pictures: &[&Value],
        mut make: impl FnMut(&Value, Option<&String>) -> Option<T>,
    ) -> Vec<T> {
        let fresh = pictures.iter().skip(self.pictured).filter_map(|block| make(block, self.read.as_ref())).collect();
        self.pictured = self.pictured.max(pictures.len());
        fresh
    }

    pub(super) fn hear(&mut self, kind: &str, update: &Value, is_proposed: bool) -> Option<EmittedStep> {
        let status_str = update["status"].as_str();
        let terminal_exited = update["_meta"]["terminal_exit"].is_object();
        let ended_now = matches!(status_str, Some("completed" | "failed")) || terminal_exited;
        self.ended |= ended_now;
        if self.own.is_none() {
            self.own = tool::own(update).map(str::to_owned);
        }
        if let Some(name) = update["name"].as_str().or_else(|| update["_meta"]["claudeCode"]["toolName"].as_str()) {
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
            if let Some(incoming) = sub.detail {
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
                    }
                    None => self.subagent_meta = Some(incoming),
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
        let is_read = verb == Some("Read");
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
                    let (capped, _) = cap_output(&self.output);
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
                    let (capped, _) = cap_output(&self.output);
                    self.output = capped;
                    self.output_cut = true;
                }
            }
            Some(OutputChunk::Replace(full)) => {
                let cleaned = if self.is_skill && looks_like_skill_output(&full) {
                    strip_skill_content_tags(&full)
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
        match status_str {
            Some("in_progress" | "pending") => self.status = StepStatus::Running,
            Some("failed") => self.status = StepStatus::Failed,
            Some("completed") => {
                if self.async_spawned && self.exit_code.is_none_or(|c| c == 0) {
                    self.status = StepStatus::Running;
                    self.output.clear();
                    self.output_cut = false;
                } else {
                    self.status =
                        if self.exit_code.is_some_and(|c| c != 0) { StepStatus::Failed } else { StepStatus::Done };
                }
            }
            _ if terminal_exited => {
                if self.async_spawned && self.exit_code.is_none_or(|c| c == 0) {
                    self.status = StepStatus::Running;
                    self.output.clear();
                    self.output_cut = false;
                } else {
                    self.status =
                        if self.exit_code.is_some_and(|c| c != 0) { StepStatus::Failed } else { StepStatus::Done };
                }
            }
            _ => {}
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

/// Extracts a background task id from an agent receipt such as
/// `"Tool is running as a background task with task id: <id>"`.
fn parse_background_task_id(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let needle = "background task with task id:";
    let pos = lower.find(needle)?;
    let rest = &text[pos + needle.len()..];
    let token = rest.split_whitespace().next()?.trim_matches(|c: char| matches!(c, '.' | ',' | ';' | '"' | '\'' | '`'));
    (!token.is_empty()).then(|| token.to_owned())
}

/// What Antigravity's tools for its own work come to as steps: background task checks, subagent
/// delegation, swarm coordination, and its questions (which are no step, since the person answers).
fn antigravity_purpose(update: &Value) -> Option<Option<String>> {
    match update["name"].as_str()? {
        "manage_task" => Some(Some(
            match update["rawInput"]["Action"].as_str() {
                Some("kill") => "Stopped a command it ran in the background",
                _ => "Checked on a command it runs in the background",
            }
            .to_owned(),
        )),
        "invoke_subagent" => {
            let role = update["rawInput"]["Role"].as_str().map(str::trim).filter(|role| !role.is_empty())?;
            Some(Some(format!("Subagent: {role}")))
        }
        "manage_subagents" => Some(Some(
            match update["rawInput"]["Action"].as_str() {
                Some("kill" | "kill_all") => "Stopped subagents",
                _ => "Checked on subagents",
            }
            .to_owned(),
        )),
        "swarm" => match update["rawInput"]["action"].as_str()? {
            "add" => {
                let name = update["rawInput"]["name"].as_str().map(str::trim).filter(|name| !name.is_empty())?;
                let count = update["rawInput"]["tasks"]
                    .as_array()
                    .map(Vec::len)
                    .or_else(|| update["rawInput"]["n"].as_u64().map(|n| n as usize))
                    .unwrap_or(1);
                Some(Some(if count > 1 {
                    format!("Start {count} {name} workers")
                } else {
                    format!("Start worker {name}")
                }))
            }
            "status" => Some(Some("Checked on the swarm".to_owned())),
            "kill" => {
                let name = update["rawInput"]["name"].as_str().map(str::trim).filter(|name| !name.is_empty())?;
                Some(Some(format!("Stopped worker {name}")))
            }
            _ => None,
        },
        "schedule" => {
            let label = if update["rawInput"]["CronExpression"].as_str().is_some_and(|s| !s.trim().is_empty()) {
                "Set a recurring schedule"
            } else {
                "Set a timer"
            };
            Some(Some(label.to_owned()))
        }
        "ask_question" => Some(None),
        _ => None,
    }
}

/// Strips OpenCode's projected child-session prefix (`"<child>: "`) when present.
fn strip_child_prefix<'a>(title: &'a str, prefix: Option<&str>) -> &'a str {
    prefix
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .and_then(|p| title.strip_prefix(p)?.strip_prefix(": "))
        .unwrap_or(title)
}

fn with_child_prefix(text: &str, prefix: Option<&str>) -> String {
    match prefix.map(str::trim).filter(|p| !p.is_empty()) {
        Some(prefix) if !text.starts_with(&format!("{prefix}: ")) => format!("{prefix}: {text}"),
        _ => text.to_owned(),
    }
}

fn effective_tool_name<'a>(name: &'a str, title: &'a str, child_prefix: Option<&str>) -> &'a str {
    let trimmed = name.trim();
    if !trimmed.is_empty() {
        return trimmed;
    }
    strip_child_prefix(title.trim(), child_prefix).trim()
}

fn is_generic_shell_title(title: &str) -> bool {
    let title = title.trim();
    title.is_empty()
        || title.eq_ignore_ascii_case("terminal")
        || title.eq_ignore_ascii_case("bash")
        || title.eq_ignore_ascii_case("shell")
        || title.eq_ignore_ascii_case("exec")
        || title.eq_ignore_ascii_case("eval")
        || title.eq_ignore_ascii_case("powershell")
        || title.eq_ignore_ascii_case("shell_command")
        || title.eq_ignore_ascii_case("code_exec")
        || title.eq_ignore_ascii_case("run_command")
        || title.eq_ignore_ascii_case("run_shell_command")
        || title.eq_ignore_ascii_case("manage_task")
}

/// Strips redundant shell prefixes from execute titles (`"$ ls -la"` from OMP, `"Bash: ls -la"` /
/// `"shell_command: ls -la"` from Amp).
fn clean_execute_title<'a>(title: &'a str, name: &str) -> &'a str {
    let trimmed = title.trim();
    if let Some(rest) = trimmed.strip_prefix("$ ").map(str::trim).filter(|s| !s.is_empty()) {
        return rest;
    }
    if let Some((prefix, rest)) = trimmed.split_once(": ")
        && (is_generic_shell_title(prefix) || (!name.is_empty() && prefix.trim().eq_ignore_ascii_case(name.trim())))
        && !rest.trim().is_empty()
    {
        return rest.trim();
    }
    trimmed
}

/// Whether `path` uses a non-file URI scheme (such as OMP's `skill://`, `help://`, `proc://`, or
/// `https://`), which is not a local filesystem path.
fn has_non_file_uri_scheme(path: &str) -> bool {
    let Some((scheme, _)) = path.trim().split_once("://") else {
        return false;
    };
    !scheme.is_empty()
        && !scheme.eq_ignore_ascii_case("file")
        && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn skill_uri_name(raw: &str) -> Option<String> {
    let rest = raw.trim().strip_prefix("skill://")?.trim().trim_matches('/');
    (!rest.is_empty()).then(|| rest.to_owned())
}

fn is_question_tool_call(update: &Value, tool_name: &str, kind: &str) -> bool {
    if tool_name == "AskUserQuestion" {
        return true;
    }
    if !tool_name.eq_ignore_ascii_case("question") {
        return false;
    }
    if update["rawInput"]["questions"].is_array() || update["args"]["questions"].is_array() {
        return true;
    }
    matches!(kind, "" | "other") && update["rawInput"].as_object().is_none_or(serde_json::Map::is_empty)
}

fn is_codex_web_search(update: &Value, bare_title: &str) -> bool {
    update["rawInput"]["type"] == "webSearch"
        || bare_title.starts_with("Web search:")
        || bare_title == "Web search"
        || bare_title.starts_with("Open page:")
        || bare_title.starts_with("Find in page")
}

fn is_codex_subagent_activity(update: &Value) -> bool {
    update["rawInput"]["agentThreadId"].is_string() && update["rawInput"]["activityKind"].is_string()
}

fn looks_like_skill_output(text: &str) -> bool {
    text.trim_start().starts_with("<skill_content")
}

fn parse_skill_content_name(text: &str) -> Option<String> {
    let trimmed = text.trim_start();
    let rest = trimmed.strip_prefix("<skill_content")?;
    let end = rest.find('>')?;
    let header = &rest[..end];
    let after_name = header.split_once("name=")?.1.trim_start();
    let (quote, after_quote) = if let Some(rest) = after_name.strip_prefix('"') {
        ('"', rest)
    } else {
        ('\'', after_name.strip_prefix('\'')?)
    };
    let value = after_quote.split_once(quote)?.0.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn strip_skill_content_tags(text: &str) -> String {
    let mut body = text.trim();
    if let Some(rest) = body.strip_prefix("<skill_content")
        && let Some(close) = rest.find('>')
    {
        body = rest[close + 1..].trim_start_matches(['\r', '\n']);
    }
    if let Some(before) = body.strip_suffix("</skill_content>") {
        body = before.trim_end_matches(['\r', '\n']);
    }
    body.trim().to_owned()
}

fn extract_skill_name(update: &Value, title: &str, child_prefix: Option<&str>, output: &str) -> Option<String> {
    if let Some(name) = input_str(update, &["id", "name", "skill"]) {
        return Some(name.to_owned());
    }
    if let Some(name) = update["rawOutput"]["metadata"]["name"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(name.to_owned());
    }
    let bare = strip_child_prefix(title.trim(), child_prefix).trim();
    if let Some(rest) = bare
        .strip_prefix("Loaded skill:")
        .or_else(|| bare.strip_prefix("Load skill:"))
        .or_else(|| bare.strip_prefix("Load skill "))
        .or_else(|| bare.strip_prefix("loaded skill:"))
    {
        let clean = rest.trim();
        if !clean.is_empty() {
            return Some(clean.to_owned());
        }
    }
    parse_skill_content_name(output)
}

fn patch_text_files(patch: &str) -> Vec<String> {
    let mut files = Vec::new();
    for line in patch.lines() {
        let trimmed = line.trim();
        let path = trimmed
            .strip_prefix("*** Update File:")
            .or_else(|| trimmed.strip_prefix("*** Add File:"))
            .or_else(|| trimmed.strip_prefix("*** Delete File:"))
            .or_else(|| trimmed.strip_prefix("*** Move to:"))
            .map(str::trim)
            .filter(|p| !p.is_empty());
        if let Some(path) = path
            && !files.iter().any(|existing| existing == path)
        {
            files.push(path.to_owned());
        }
    }
    files
}

fn patch_text_changes(patch: &str) -> Option<(usize, usize)> {
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut in_file = false;
    for line in patch.lines() {
        if line.starts_with("*** Update File:")
            || line.starts_with("*** Add File:")
            || line.starts_with("*** Delete File:")
        {
            in_file = true;
            continue;
        }
        if line.starts_with("*** ") || line.starts_with("@@") {
            continue;
        }
        if !in_file {
            continue;
        }
        if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    (added > 0 || removed > 0).then_some((added, removed))
}

fn is_bare_file_tool_title(title: &str, name: &str) -> bool {
    let lower = title.trim().to_ascii_lowercase();
    if lower == "file" || (!name.is_empty() && title.trim().eq_ignore_ascii_case(name.trim())) {
        return true;
    }
    matches!(
        lower.as_str(),
        "read"
            | "read_file"
            | "read_many_files"
            | "view"
            | "view_file"
            | "edit"
            | "edit_file"
            | "multiedit"
            | "multi_edit"
            | "str_replace"
            | "str_replace_editor"
            | "str_replace_based_edit_tool"
            | "write"
            | "write_file"
            | "write_to_file"
            | "create"
            | "create_file"
            | "append_file"
            | "patch"
            | "apply_patch"
            | "delete"
            | "delete_file"
            | "remove_file"
            | "move"
            | "move_file"
            | "rename_file"
            | "grep"
            | "ast_grep"
            | "glob"
            | "search"
            | "find"
            | "list"
            | "ls"
            | "list_dir"
            | "list_directory"
            | "search_file_content"
            | "grep_search"
            | "find_by_name"
            | "find_files"
            | "context"
    )
}

fn has_leading_file_verb(title: &str) -> bool {
    let Some((first, rest)) = title.trim().split_once(' ') else {
        return false;
    };
    !rest.trim().is_empty()
        && matches!(
            first,
            "Read"
                | "View"
                | "Viewed"
                | "Analyze"
                | "Analyzed"
                | "Edit"
                | "Edited"
                | "Write"
                | "Wrote"
                | "Append"
                | "Create"
                | "Created"
                | "Update"
                | "Updated"
                | "Delete"
                | "Deleted"
                | "Move"
                | "Moved"
                | "Patch"
                | "File"
                | "Search"
                | "Find"
                | "Grep"
                | "Glob"
                | "List"
        )
}

fn path_matches_bare_title(path: &str, title: &str) -> bool {
    let norm_path = path.trim().replace('\\', "/");
    let norm_title = title.trim().replace('\\', "/");
    let norm_title = norm_title.strip_prefix("./").unwrap_or(&norm_title);
    if norm_title.is_empty() || norm_title.chars().any(char::is_whitespace) {
        return false;
    }
    norm_path == norm_title || norm_path.ends_with(&format!("/{norm_title}"))
}

fn search_verb(tool_name: &str) -> &'static str {
    match tool_name.to_ascii_lowercase().as_str() {
        "glob" | "find" | "find_by_name" | "find_files" => "Find",
        "list" | "ls" | "list_dir" | "list_directory" => "List",
        _ => "Search",
    }
}

fn is_web_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "search_web"
            | "web_search"
            | "WebSearch"
            | "websearch"
            | "codesearch"
            | "web_fetch"
            | "WebFetch"
            | "webfetch"
            | "read_url_content"
            | "fetch_url"
            | "open_browser_url"
            | "browser_subagent"
    )
}

/// The verb for a file operation whose ACP title says only `File …` or a bare tool name.
fn file_verb(name: &str, kind: &str, append: bool, writes: bool, patches: bool) -> Option<&'static str> {
    match name {
        "read_file" | "read_many_files" | "view" | "view_file" | "view_file_outline" | "view_code_item" | "read"
        | "Read" => Some("Read"),
        "edit_file"
        | "replace_file_content"
        | "multi_replace_file_content"
        | "multi_edit"
        | "multiedit"
        | "str_replace"
        | "str_replace_editor"
        | "str_replace_based_edit_tool"
        | "apply_patch"
        | "replace"
        | "patch"
        | "edit"
        | "Edit"
        | "MultiEdit"
        | "NotebookEdit" => Some("Edit"),
        "append_file" => Some("Append"),
        "write_file" | "write_to_file" | "create_file" | "create" | "write" | "Write" => {
            Some(if append { "Append" } else { "Write" })
        }
        "delete_file" | "remove_file" | "delete" => Some("Delete"),
        "move_file" | "rename_file" | "move" => Some("Move"),
        "list_dir"
        | "list_directory"
        | "list"
        | "ls"
        | "find_by_name"
        | "find_files"
        | "grep_search"
        | "grep_files"
        | "search_file_content"
        | "glob"
        | "search"
        | "find"
        | "grep"
        | "ast_grep"
        | "Glob"
        | "Grep"
        | "LS"
        | "context"
        | "context7_resolve_library_id"
        | "context7_get_library_docs" => Some("Search"),
        _ => match kind {
            "read" => Some("Read"),
            "edit" if append => Some("Append"),
            "edit" if writes && !patches => Some("Write"),
            "edit" => Some("Edit"),
            "write" => Some(if append { "Append" } else { "Write" }),
            "delete" => Some("Delete"),
            "move" => Some("Move"),
            "search" => Some("Search"),
            _ if append => Some("Append"),
            _ if patches => Some("Edit"),
            _ if writes => Some("Write"),
            _ => None,
        },
    }
}

/// First file or directory path carried by a tool call's `rawInput`, `locations`, or `patchText`.
fn call_path(call: &Value) -> Option<String> {
    const KEYS: &[&str] = &[
        "file_path",
        "Path",
        "path",
        "filePath",
        "filepath",
        "TargetFile",
        "AbsolutePath",
        "DirectoryPath",
        "SearchPath",
    ];
    if let Some(path) =
        KEYS.iter().find_map(|key| call["rawInput"][key].as_str().map(str::trim).filter(|path| !path.is_empty()))
    {
        return Some(path.to_owned());
    }
    if let Some(path) = call["locations"].as_array().and_then(|locs| {
        locs.iter().find_map(|loc| loc["path"].as_str().map(str::trim).filter(|path| !path.is_empty()))
    }) {
        return Some(path.to_owned());
    }
    if let Some(patch) = call["rawInput"]["patchText"].as_str() {
        return patch_text_files(patch).into_iter().next();
    }
    None
}

fn call_file_count(call: &Value) -> usize {
    if let Some(locs) = call["locations"].as_array() {
        let mut unique = Vec::new();
        for loc in locs {
            if let Some(path) = loc["path"].as_str().map(str::trim).filter(|p| !p.is_empty())
                && !unique.contains(&path)
            {
                unique.push(path);
            }
        }
        if !unique.is_empty() {
            return unique.len();
        }
    }
    if let Some(patch) = call["rawInput"]["patchText"].as_str() {
        return patch_text_files(patch).len();
    }
    if let Some(files) = call["rawOutput"]["metadata"]["files"].as_array() {
        return files.len();
    }
    0
}

/// Whether `call`'s `rawInput` carries diff/patch targets (`Target`, `Edits`, `old_string`,
/// `oldString`, `old_str`, `oldText`, `edits`, or `patchText`).
fn patches_file(call: &Value) -> bool {
    let input = &call["rawInput"];
    ["Target", "Edits", "old_string", "oldString", "old_str", "oldText", "edits", "patchText"]
        .iter()
        .any(|k| !input[k].is_null())
}

/// Whether `call`'s `rawInput` carries whole-file content without diff targets.
fn writes_whole_file(call: &Value) -> bool {
    let input = &call["rawInput"];
    let has_content = input["Content"].is_string() || input["content"].is_string() || input["text"].is_string();
    has_content && !patches_file(call)
}

/// Formats a tool call title, replacing generic `File …`, bare tool names (`read`, `edit`,
/// `write`, `patch`, `grep`, `glob`, …), or bare relative paths with a specific verb (`Read`,
/// `Edit`, `Write`, `Append`, `Delete`, `Move`, `Search`, `Find`, `List`) and resolving climbing
/// `../` paths against `path`, home as `~`.
#[allow(clippy::too_many_arguments)]
fn format_file_title(
    raw_title: Option<&str>,
    name: &str,
    kind: &str,
    append: bool,
    writes: bool,
    patches: bool,
    path: Option<&str>,
    query: Option<&str>,
    file_count: usize,
) -> Option<String> {
    let title = raw_title.map(str::trim).filter(|t| !t.is_empty());
    let tool = effective_tool_name(name, title.unwrap_or_default(), None);
    let verb = file_verb(tool, kind, append, writes, patches);
    match title {
        Some(title) if verb.is_none() || !is_bare_file_tool_title(title, name) => {
            if let Some(named) = title.strip_prefix("File ").map(str::trim).filter(|rest| !rest.is_empty()) {
                let verb = verb.unwrap_or("File");
                let climbs = named.starts_with("../") || named.starts_with("..\\");
                let file = match path.filter(|_| climbs) {
                    Some(path) => homely(path, crate::projects::home_dir().as_deref()),
                    None => named.to_owned(),
                };
                return Some(format!("{verb} {file}"));
            }
            // Colon-prefixed tool titles from Amp (`read_file: src/main.rs`) and OMP (`edit: src/main.rs`).
            if let Some(verb) = verb
                && let Some((prefix, rest)) = title.split_once(": ")
                && is_bare_file_tool_title(prefix, name)
                && !rest.trim().is_empty()
            {
                let rest = rest.trim();
                if verb == "Search" {
                    let label = search_verb(if !name.is_empty() { name } else { prefix });
                    return Some(match query.map(str::trim).filter(|q| !q.is_empty()) {
                        Some(q) => format!("{label} {q}"),
                        None => format!("{label} {rest}"),
                    });
                }
                let climbs = rest.starts_with("../") || rest.starts_with("..\\");
                let file = match path.filter(|_| climbs) {
                    Some(path) => homely(path, crate::projects::home_dir().as_deref()),
                    None => rest.to_owned(),
                };
                return Some(format!("{verb} {file}"));
            }
            if let Some(verb) = verb
                && verb != "Search"
                && !has_leading_file_verb(title)
                && path.is_some_and(|p| path_matches_bare_title(p, title))
            {
                return Some(format!("{verb} {title}"));
            }
            Some(title.to_owned())
        }
        _ => {
            let verb = verb?;
            if verb == "Search" {
                let label = search_verb(tool);
                return Some(match query.map(str::trim).filter(|q| !q.is_empty()) {
                    Some(q) => format!("{label} {q}"),
                    None => match path {
                        Some(path) => format!("{label} {}", homely(path, crate::projects::home_dir().as_deref())),
                        None => label.to_owned(),
                    },
                });
            }
            if file_count > 1 {
                return Some(format!("{verb} {file_count} files"));
            }
            Some(match path {
                Some(path) => format!("{verb} {}", homely(path, crate::projects::home_dir().as_deref())),
                None => verb.to_owned(),
            })
        }
    }
}

/// Human-readable title for a tool call, turning generic `File …` or bare tool-name titles into a
/// specific verb (`Read`, `Edit`, `Write`, `Append`, `Delete`, `Move`, `Search`, …) and replacing
/// climbing `../` paths with the call's path (or `fallback_path`), home as `~`.
pub(in crate::agent) fn call_title(call: &Value, fallback_path: Option<&str>) -> Option<String> {
    if let Some(sub) = super::subagent::title(call) {
        return Some(sub);
    }
    let child_prefix =
        call["_meta"]["opencode/child-session"]["title"].as_str().map(str::trim).filter(|t| !t.is_empty());
    let name = call["name"].as_str().unwrap_or_default();
    let kind = call["kind"].as_str().unwrap_or_default();
    let raw_title = call["title"].as_str().map(|t| strip_child_prefix(t.trim(), child_prefix));
    let tool = effective_tool_name(name, raw_title.unwrap_or_default(), None);
    if tool.eq_ignore_ascii_case("skill") {
        let label = match extract_skill_name(call, call["title"].as_str().unwrap_or_default(), child_prefix, "") {
            Some(skill) => format!("Load skill {skill}"),
            None => "Load skill".to_owned(),
        };
        return Some(with_child_prefix(&label, child_prefix));
    }
    let append = call["rawInput"]["Append"] == true || call["rawInput"]["append"] == true;
    let writes = writes_whole_file(call);
    let patches = patches_file(call);
    let direct = call_path(call);
    let path = direct
        .as_deref()
        .filter(|p| !p.starts_with("../") && !p.starts_with("..\\"))
        .or(fallback_path)
        .or(direct.as_deref());
    let verb = file_verb(tool, kind, append, writes, patches);
    let query = call_command(call, tool, verb, kind);
    let file_count = call_file_count(call);
    let formatted = format_codex_app_title(name, raw_title.unwrap_or_default(), call).or_else(|| {
        format_file_title(raw_title, name, kind, append, writes, patches, path, query.as_deref(), file_count)
    })?;
    Some(with_child_prefix(&formatted, child_prefix))
}

/// `path`, with the home folder it is in as `~`.
#[cfg_attr(test, allow(dead_code))]
pub(super) fn homely(path: &str, home: Option<&std::path::Path>) -> String {
    let clean = path.strip_prefix(r"\\?\").unwrap_or(path);
    let inside = home.and_then(|home| std::path::Path::new(clean).strip_prefix(home).ok());
    match inside {
        Some(rest) if !rest.as_os_str().is_empty() => format!("~/{}", rest.to_string_lossy().replace('\\', "/")),
        _ => clean.to_owned(),
    }
}

fn lines_of(text: &str) -> Vec<&str> {
    if text.is_empty() { Vec::new() } else { text.lines().collect() }
}

/// Computes changed `(old_range, new_range)` line hunks between `old` and `new` via histogram
/// diff after stripping identical prefix and suffix lines.
fn diff_hunks(old: &[&str], new: &[&str]) -> Vec<(Range<usize>, Range<usize>)> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let old_mid = &old[prefix..];
    let new_mid = &new[prefix..];
    let suffix = old_mid.iter().rev().zip(new_mid.iter().rev()).take_while(|(a, b)| a == b).count();
    let old_end = old.len() - suffix;
    let new_end = new.len() - suffix;
    if prefix == old_end && prefix == new_end {
        return Vec::new();
    }
    if prefix == old_end || prefix == new_end {
        return vec![(prefix..old_end, prefix..new_end)];
    }
    let old_slice = &old[prefix..old_end];
    let new_slice = &new[prefix..new_end];
    let mut input = InternedInput::default();
    input.reserve(
        u32::try_from(old_slice.len()).unwrap_or(u32::MAX),
        u32::try_from(new_slice.len()).unwrap_or(u32::MAX),
    );
    input.update_before(old_slice.iter().copied());
    input.update_after(new_slice.iter().copied());
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);
    diff.hunks()
        .map(|hunk| {
            let before = (prefix + hunk.before.start as usize)..(prefix + hunk.before.end as usize);
            let after = (prefix + hunk.after.start as usize)..(prefix + hunk.after.end as usize);
            (before, after)
        })
        .collect()
}

/// Counts `(added, removed)` lines between `old` and `new` via histogram line diff.
fn line_changes(old: &str, new: &str) -> (usize, usize) {
    if old == new {
        return (0, 0);
    }
    let old_lines = lines_of(old);
    let new_lines = lines_of(new);
    let mut added = 0;
    let mut removed = 0;
    for (before, after) in diff_hunks(&old_lines, &new_lines) {
        removed += before.len();
        added += after.len();
    }
    (added, removed)
}

/// `(added, removed)` line counts carried by a file-editing tool call, from ACP `diff` content
/// blocks or from the tool's `rawInput` (`Target`/`Replacement`, `Edits`, `old_string`/`new_string`,
/// or whole-file `Content`).
fn diff_changes(update: &Value, name: &str, kind: &str) -> Option<(usize, usize)> {
    if let Some(parts) = update["content"].as_array() {
        let (mut added, mut removed, mut found) = (0, 0, false);
        for part in parts {
            if part["type"] == "diff"
                && let Some(new) = part["newText"].as_str()
            {
                let old = part["oldText"].as_str().unwrap_or("");
                let (a, r) = line_changes(old, new);
                added += a;
                removed += r;
                found = true;
            }
        }
        if found {
            return Some((added, removed));
        }
    }
    let input = &update["rawInput"];
    for (list, old_key, new_key) in [
        ("Edits", "Target", "Replacement"),
        ("edits", "old_string", "new_string"),
        ("edits", "oldString", "newString"),
        ("edits", "old_str", "new_str"),
        ("edits", "oldText", "newText"),
    ] {
        if let Some(edits) = input[list].as_array().filter(|edits| !edits.is_empty()) {
            let (mut added, mut removed, mut any) = (0, 0, false);
            for edit in edits {
                if let (Some(old), Some(new)) = (edit[old_key].as_str(), edit[new_key].as_str()) {
                    let (a, r) = line_changes(old, new);
                    added += a;
                    removed += r;
                    any = true;
                }
            }
            if any {
                return Some((added, removed));
            }
        }
    }
    for (old_key, new_key) in [
        ("Target", "Replacement"),
        ("old_string", "new_string"),
        ("oldString", "newString"),
        ("old_str", "new_str"),
        ("oldText", "newText"),
    ] {
        if let (Some(old), Some(new)) = (input[old_key].as_str(), input[new_key].as_str()) {
            return Some(line_changes(old, new));
        }
    }
    if let Some(files) = update["rawOutput"]["metadata"]["files"].as_array().filter(|f| !f.is_empty()) {
        let mut added = 0usize;
        let mut removed = 0usize;
        let mut any = false;
        for file in files {
            if let Some(a) = file["additions"].as_u64() {
                added += usize::try_from(a).unwrap_or(0);
                any = true;
            }
            if let Some(r) = file["deletions"].as_u64() {
                removed += usize::try_from(r).unwrap_or(0);
                any = true;
            }
        }
        if any && (added > 0 || removed > 0) {
            return Some((added, removed));
        }
    }
    if let Some(patch) = input["patchText"].as_str()
        && let Some(counts) = patch_text_changes(patch)
    {
        return Some(counts);
    }
    let writes =
        matches!(name, "write_file" | "write_to_file" | "create_file" | "create" | "write" | "Write") || kind == "edit";
    if writes
        && let Some(content) =
            input["Content"].as_str().or_else(|| input["content"].as_str()).or_else(|| input["text"].as_str())
    {
        return Some((lines_of(content).len(), 0));
    }
    None
}

fn changes_suffix(changes: Option<(usize, usize)>) -> String {
    match changes {
        Some((added, removed)) if added > 0 && removed > 0 => format!("+{added} -{removed}"),
        Some((added, 0)) if added > 0 => format!("+{added}"),
        Some((0, removed)) if removed > 0 => format!("-{removed}"),
        _ => String::new(),
    }
}

fn strip_ansi(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            i += 1;
            if i >= bytes.len() {
                break;
            }
            match bytes[i] {
                b'[' => {
                    i += 1;
                    while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                }
                b']' => {
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                _ => i += raw[i..].chars().next().map_or(1, char::len_utf8),
            }
            continue;
        }
        let ch = raw[i..].chars().next().unwrap_or('\0');
        cleaned.push(ch);
        i += ch.len_utf8();
    }
    let normalized = cleaned.replace("\r\n", "\n");
    let mut out = String::with_capacity(normalized.len());
    for (idx, part) in normalized.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let trimmed = part.trim_end_matches('\r');
        let visible = trimmed.rsplit('\r').next().unwrap_or(trimmed);
        out.push_str(visible);
    }
    out
}

pub(crate) fn cap_step_output(raw: &str) -> (String, bool) {
    cap_output(&strip_ansi(raw))
}

fn cap_output(text: &str) -> (String, bool) {
    let trimmed = text.trim_end_matches(['\n', '\r', ' ', '\t']);
    if trimmed.len() <= MAX_STEP_OUTPUT {
        return (trimmed.to_owned(), false);
    }
    let mut head_end = trimmed.floor_char_boundary(STEP_OUTPUT_HEAD.min(trimmed.len()));
    if let Some(nl) = trimmed[..head_end].rfind('\n')
        && head_end - nl <= 512
    {
        head_end = nl;
    }
    let tail_min = trimmed.len().saturating_sub(STEP_OUTPUT_TAIL);
    let mut tail_start = trimmed.ceil_char_boundary(tail_min);
    if let Some(nl) = trimmed[tail_start..].find('\n')
        && nl <= 512
    {
        tail_start += nl + 1;
    }
    if tail_start <= head_end {
        return (trimmed[..trimmed.floor_char_boundary(MAX_STEP_OUTPUT)].to_owned(), true);
    }
    let joined =
        format!("{}\n\n\u{2026} (output truncated) \u{2026}\n\n{}", &trimmed[..head_end], &trimmed[tail_start..]);
    (joined, true)
}

fn input_str<'a>(update: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for container in [&update["rawInput"], &update["args"]] {
        for key in keys {
            if let Some(value) = container[key].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                return Some(value);
            }
        }
    }
    None
}

fn input_u32(update: &Value, keys: &[&str]) -> Option<u32> {
    for container in [&update["rawInput"], &update["args"]] {
        for key in keys {
            if let Some(value) = container[key].as_u64().and_then(|v| u32::try_from(v).ok()).filter(|&v| v > 0) {
                return Some(value);
            }
        }
    }
    None
}

fn call_command(update: &Value, tool_name: &str, verb: Option<&str>, kind: &str) -> Option<String> {
    if let Some(cmd) = input_str(update, &["command", "CommandLine", "cmd", "shell_command", "shellCommand", "script"])
    {
        return Some(cmd.to_owned());
    }
    if verb == Some("Search") {
        let query = input_str(update, &["Query", "query", "pattern", "Pattern", "glob", "Glob", "regex"]);
        let where_in = input_str(update, &["SearchPath", "DirectoryPath", "path", "Path"]);
        return match (query, where_in) {
            (Some(q), Some(p)) => Some(format!("{q} in {}", homely(p, crate::projects::home_dir().as_deref()))),
            (Some(q), None) => Some(q.to_owned()),
            (None, Some(p)) => Some(homely(p, crate::projects::home_dir().as_deref())),
            (None, None) => None,
        };
    }
    if (kind == "fetch" || is_web_tool(tool_name))
        && let Some(url) = input_str(update, &["url", "Url", "URI", "uri", "query", "Query"])
    {
        return Some(url.to_owned());
    }
    None
}

fn call_cwd(update: &Value) -> Option<String> {
    let raw = input_str(update, &["Cwd", "cwd", "workdir", "working_directory", "workingDirectory"])
        .or_else(|| update["_meta"]["terminal_info"]["cwd"].as_str().map(str::trim).filter(|s| !s.is_empty()))?;
    Some(homely(raw, crate::projects::home_dir().as_deref()))
}

fn call_lines(update: &Value) -> Option<(u32, u32)> {
    let start = input_u32(update, &["StartLine", "start_line", "startLine"]);
    let end = input_u32(update, &["EndLine", "end_line", "endLine"]);
    if let Some(start) = start {
        let end = end.unwrap_or(start);
        return Some((start.min(end), start.max(end)));
    }
    let offset = input_u32(update, &["offset", "Offset"]);
    let limit = input_u32(update, &["limit", "Limit"]);
    match (offset, limit) {
        (Some(offset), Some(limit)) => Some((offset, offset.saturating_add(limit.saturating_sub(1)))),
        (Some(offset), None) => Some((offset, offset)),
        (None, Some(limit)) => Some((1, limit)),
        (None, None) => {
            if let Some(line) = input_u32(update, &["line", "Line"]) {
                return Some((line, line));
            }
            let loc_line = update["locations"]
                .as_array()?
                .iter()
                .find_map(|loc| loc["line"].as_u64().and_then(|v| u32::try_from(v).ok()).filter(|&v| v > 0))?;
            Some((loc_line, loc_line))
        }
    }
}

fn call_file(update: &Value, name: &str, kind: &str, append: bool, writes: bool, patches: bool) -> Option<StepFile> {
    if kind == "execute" || name.eq_ignore_ascii_case("cd") {
        return None;
    }
    let verb = file_verb(name, kind, append, writes, patches);
    if matches!(verb, Some("Delete" | "Search")) {
        return None;
    }
    let raw_path =
        input_str(update, &["file_path", "Path", "path", "filePath", "filepath", "TargetFile", "AbsolutePath"])
            .map(str::to_owned)
            .or_else(|| {
                update["content"].as_array()?.iter().find_map(|part| {
                    (part["type"] == "diff")
                        .then(|| part["path"].as_str().map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned))
                        .flatten()
                })
            })
            .or_else(|| {
                verb.is_some().then(|| {
                    update["locations"].as_array()?.iter().find_map(|loc| {
                        loc["path"].as_str().map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned)
                    })
                })?
            })
            .or_else(|| {
                let patch = update["rawInput"]["patchText"].as_str()?;
                let files = patch_text_files(patch);
                (files.len() == 1).then(|| files.into_iter().next()).flatten()
            })?;
    let clean = raw_path.strip_prefix(r"\\?\").unwrap_or(&raw_path).to_owned();
    if has_non_file_uri_scheme(&clean) {
        return None;
    }
    Some(StepFile { path: clean, lines: call_lines(update) })
}

fn format_diff_preview(old: &str, new: &str) -> String {
    if old == new {
        return String::new();
    }
    let old_lines = lines_of(old);
    let new_lines = lines_of(new);
    let hunks = diff_hunks(&old_lines, &new_lines);
    if hunks.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let mut i = 0;
    while i < hunks.len() {
        if i > 0 {
            out.push_str("\u{22ef}\n");
        }
        let mut group_end = i;
        while group_end + 1 < hunks.len()
            && hunks[group_end + 1].0.start <= hunks[group_end].0.end.saturating_add(2 * DIFF_CONTEXT)
        {
            group_end += 1;
        }
        let ctx_before = hunks[i].0.start.saturating_sub(DIFF_CONTEXT);
        for line in &old_lines[ctx_before..hunks[i].0.start] {
            out.push_str("  ");
            out.push_str(line);
            out.push('\n');
        }
        for k in i..=group_end {
            let (before, after) = &hunks[k];
            if k > i {
                for line in &old_lines[hunks[k - 1].0.end..before.start] {
                    out.push_str("  ");
                    out.push_str(line);
                    out.push('\n');
                }
            }
            for line in &old_lines[before.clone()] {
                out.push_str("- ");
                out.push_str(line);
                out.push('\n');
            }
            for line in &new_lines[after.clone()] {
                out.push_str("+ ");
                out.push_str(line);
                out.push('\n');
            }
        }
        let last_end = hunks[group_end].0.end;
        let ctx_after_end = last_end.saturating_add(DIFF_CONTEXT).min(old_lines.len());
        for line in &old_lines[last_end..ctx_after_end] {
            out.push_str("  ");
            out.push_str(line);
            out.push('\n');
        }
        i = group_end + 1;
    }
    out.trim_end_matches('\n').to_owned()
}

fn diff_preview_from_input(update: &Value) -> Option<String> {
    let input = &update["rawInput"];
    for (list, old_key, new_key) in [
        ("Edits", "Target", "Replacement"),
        ("edits", "old_string", "new_string"),
        ("edits", "oldString", "newString"),
        ("edits", "old_str", "new_str"),
        ("edits", "oldText", "newText"),
    ] {
        if let Some(edits) = input[list].as_array().filter(|edits| !edits.is_empty()) {
            let mut blocks = Vec::new();
            for edit in edits {
                if let (Some(old), Some(new)) = (edit[old_key].as_str(), edit[new_key].as_str()) {
                    let preview = format_diff_preview(old, new);
                    if !preview.is_empty() {
                        blocks.push(preview);
                    }
                }
            }
            if !blocks.is_empty() {
                return Some(blocks.join("\n\u{22ef}\n"));
            }
        }
    }
    for (old_key, new_key) in [
        ("Target", "Replacement"),
        ("old_string", "new_string"),
        ("oldString", "newString"),
        ("old_str", "new_str"),
        ("oldText", "newText"),
    ] {
        if let (Some(old), Some(new)) = (input[old_key].as_str(), input[new_key].as_str()) {
            let preview = format_diff_preview(old, new);
            if !preview.is_empty() {
                return Some(preview);
            }
        }
    }
    None
}

fn parse_exit_code_preamble(text: &str) -> (Option<i32>, &str) {
    let Some(rest) = text.strip_prefix("Command exited with code ") else {
        return (None, text);
    };
    let Some((code_str, after)) = rest.split_once('.') else {
        return (None, text);
    };
    let Ok(code) = code_str.trim().parse::<i32>() else {
        return (None, text);
    };
    let body = after.trim_start_matches(['\r', '\n']);
    let body = body.strip_prefix("Command output:").map(|b| b.trim_start_matches(['\r', '\n'])).unwrap_or(body);
    (Some(code), body)
}

enum OutputChunk {
    Append(String),
    Replace(String),
    TerminalOutput(String),
}

fn extract_output(update: &Value, is_read: bool) -> (Option<OutputChunk>, Option<i32>) {
    let meta = &update["_meta"];
    let mut exit_code = meta["terminal_exit"]["exit_code"]
        .as_i64()
        .or_else(|| update["rawOutput"]["exitCode"].as_i64())
        .or_else(|| update["rawOutput"]["exit_code"].as_i64())
        .or_else(|| update["rawOutput"]["exit"].as_i64())
        .or_else(|| update["rawOutput"]["metadata"]["exit"].as_i64())
        .or_else(|| update["rawOutput"]["metadata"]["exitCode"].as_i64())
        .or_else(|| update["rawOutput"]["metadata"]["exit_code"].as_i64())
        .and_then(|code| i32::try_from(code).ok());

    if let Some(delta) = meta["terminal_output_delta"]["data"].as_str()
        && !delta.is_empty()
    {
        return (Some(OutputChunk::Append(strip_ansi(delta))), exit_code);
    }
    if let Some(full) = meta["terminal_output"]["data"].as_str()
        && !full.is_empty()
    {
        return (Some(OutputChunk::TerminalOutput(strip_ansi(full))), exit_code);
    }
    if is_read {
        return (None, exit_code);
    }
    if let Some(parts) = update["content"].as_array() {
        let mut diffs = Vec::new();
        let mut texts = Vec::new();
        for part in parts {
            if part["type"] == "diff"
                && let Some(new) = part["newText"].as_str()
            {
                let old = part["oldText"].as_str().unwrap_or("");
                let preview = format_diff_preview(old, new);
                if !preview.is_empty() {
                    diffs.push(preview);
                }
            } else if part["type"] == "content"
                && part["content"]["type"] == "text"
                && let Some(text) = part["content"]["text"].as_str()
            {
                texts.push(text);
            } else if part["type"] == "text"
                && let Some(text) = part["text"].as_str()
            {
                texts.push(text);
            }
        }
        if !diffs.is_empty() {
            return (Some(OutputChunk::Replace(diffs.join("\n\u{22ef}\n"))), exit_code);
        }
        if !texts.is_empty() {
            let joined = texts.join("\n");
            let cleaned = strip_ansi(&joined);
            let (parsed_code, body) = parse_exit_code_preamble(&cleaned);
            if exit_code.is_none() {
                exit_code = parsed_code;
            }
            if !body.trim().is_empty() {
                return (Some(OutputChunk::Replace(body.to_owned())), exit_code);
            }
        }
    }
    let raw = &update["rawOutput"];
    if let Some(raw_str) = raw.as_str() {
        let cleaned = strip_ansi(raw_str);
        let (parsed_code, body) = parse_exit_code_preamble(&cleaned);
        if exit_code.is_none() {
            exit_code = parsed_code;
        }
        if !body.trim().is_empty() {
            return (Some(OutputChunk::Replace(body.to_owned())), exit_code);
        }
    } else if raw.is_object() {
        if let Some(extracted) = extract_mcp_or_object_output(raw, update["status"].as_str() == Some("failed")) {
            let cleaned = strip_ansi(&extracted);
            let (parsed_code, body) = parse_exit_code_preamble(&cleaned);
            if exit_code.is_none() {
                exit_code = parsed_code;
            }
            if !body.trim().is_empty() {
                return (Some(OutputChunk::Replace(body.to_owned())), exit_code);
            }
        }
    }
    if let Some(top_err) = extract_error_value(&update["error"]) {
        let cleaned = strip_ansi(&top_err);
        if !cleaned.trim().is_empty() {
            return (Some(OutputChunk::Replace(cleaned)), exit_code);
        }
    }
    if let Some(preview) = diff_preview_from_input(update) {
        return (Some(OutputChunk::Replace(preview)), exit_code);
    }
    (None, exit_code)
}

fn extract_error_value(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_owned());
    }
    if let Some(obj) = val.as_object() {
        for key in ["message", "error", "detail", "reason", "description"] {
            if let Some(s) = obj.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                return Some(s.to_owned());
            }
        }
        if !obj.is_empty()
            && let Ok(pretty) = serde_json::to_string_pretty(val)
        {
            return Some(pretty);
        }
    }
    None
}

fn extract_mcp_content_array(parts: &[Value]) -> Option<String> {
    let texts: Vec<&str> = parts
        .iter()
        .filter_map(|part| {
            if part["type"] == "text" {
                part["text"].as_str()
            } else if part["type"] == "content" && part["content"]["type"] == "text" {
                part["content"]["text"].as_str()
            } else {
                part["text"].as_str()
            }
        })
        .filter(|s| !s.trim().is_empty())
        .collect();
    (!texts.is_empty()).then(|| texts.join("\n"))
}

fn extract_mcp_or_object_output(raw: &Value, is_failed: bool) -> Option<String> {
    if let Some(output) = raw["output"].as_str().or_else(|| raw["text"].as_str())
        && !output.trim().is_empty()
    {
        return Some(output.to_owned());
    }
    let stdout = raw["stdout"].as_str().map(strip_ansi).unwrap_or_default();
    let stderr = raw["stderr"].as_str().map(strip_ansi).unwrap_or_default();
    match (!stdout.trim().is_empty(), !stderr.trim().is_empty()) {
        (true, true) => {
            let mut combined = stdout;
            if !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str(&stderr);
            return Some(combined);
        }
        (true, false) => return Some(stdout),
        (false, true) => return Some(stderr),
        (false, false) => {}
    }
    if let Some(err) = extract_error_value(&raw["Err"]).or_else(|| extract_error_value(&raw["error"])) {
        return Some(err);
    }
    if let Some(ok) = raw.get("Ok") {
        if let Some(s) = ok.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(s.to_owned());
        }
        if ok.is_object()
            && let Some(nested) = extract_mcp_or_object_output(ok, is_failed)
        {
            return Some(nested);
        }
    }
    if let Some(parts) = raw["content"].as_array()
        && let Some(joined) = extract_mcp_content_array(parts)
    {
        return Some(joined);
    }
    if let Some(msg) = raw["message"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(msg.to_owned());
    }
    for key in ["structuredContent", "structured_content"] {
        if let Some(structured) = raw.get(key)
            && !structured.is_null()
            && let Ok(pretty) = serde_json::to_string_pretty(structured)
            && !pretty.trim().is_empty()
        {
            return Some(pretty);
        }
    }
    if is_failed
        && raw.as_object().is_some_and(|map| !map.is_empty())
        && let Ok(pretty) = serde_json::to_string_pretty(raw)
    {
        return Some(pretty);
    }
    None
}

fn call_detail(call: &Call) -> Option<StepDetail> {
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

fn humanize_app_name(slug: &str) -> String {
    let trimmed = slug.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "github" => "GitHub".to_owned(),
        "gitlab" => "GitLab".to_owned(),
        "gmail" => "Gmail".to_owned(),
        "google_calendar" | "google-calendar" | "gcal" => "Google Calendar".to_owned(),
        "google_drive" | "google-drive" | "gdrive" => "Google Drive".to_owned(),
        "google_docs" | "google-docs" => "Google Docs".to_owned(),
        "slack" => "Slack".to_owned(),
        "linear" => "Linear".to_owned(),
        "notion" => "Notion".to_owned(),
        "jira" => "Jira".to_owned(),
        "figma" => "Figma".to_owned(),
        "sentry" => "Sentry".to_owned(),
        "vercel" => "Vercel".to_owned(),
        "supabase" => "Supabase".to_owned(),
        "cloudflare" => "Cloudflare".to_owned(),
        "asana" => "Asana".to_owned(),
        "trello" => "Trello".to_owned(),
        "dropbox" => "Dropbox".to_owned(),
        "hubspot" => "HubSpot".to_owned(),
        "salesforce" => "Salesforce".to_owned(),
        _ => trimmed
            .split(['_', '-'])
            .filter(|part| !part.is_empty())
            .map(|part| {
                let mut chars = part.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn humanize_action_name(action: &str) -> String {
    let words: Vec<&str> = action.trim().split(['_', '-', '.']).filter(|part| !part.is_empty()).collect();
    if words.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for (idx, word) in words.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        if idx == 0 {
            let mut chars = word.chars();
            if let Some(first) = chars.next() {
                out.push(first.to_ascii_uppercase());
                out.push_str(chars.as_str());
            }
        } else if matches!(word.to_ascii_lowercase().as_str(), "pr" | "prs" | "api" | "url" | "id" | "ci") {
            out.push_str(&word.to_ascii_uppercase());
        } else {
            out.push_str(word);
        }
    }
    out
}

fn split_codex_app_tool(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("codex_apps:")
        .or_else(|| trimmed.strip_prefix("codex_apps/"))
        .or_else(|| trimmed.strip_prefix("codex_apps."))
        .or_else(|| trimmed.strip_prefix("mcp__codex_apps__"))?
        .trim();
    if rest.is_empty() {
        return None;
    }
    if let Some((app, action)) = rest.split_once('.').or_else(|| rest.split_once('/')).or_else(|| rest.split_once(':'))
        && !app.trim().is_empty()
        && !action.trim().is_empty()
    {
        return Some((app.trim().to_owned(), action.trim().to_owned()));
    }
    if let Some((app, action)) = rest.split_once("__").or_else(|| rest.split_once('_'))
        && !app.trim().is_empty()
        && !action.trim().is_empty()
    {
        return Some((app.trim().to_owned(), action.trim().to_owned()));
    }
    Some(("Codex App".to_owned(), rest.to_owned()))
}

/// Extracts `(server, tool, human_label)` for an external MCP or Codex Apps tool call so
/// step rendering, permission cards, Guardian, and session-scoped Always-allow share one parser.
pub(in crate::agent) fn mcp_tool_identity(call: &Value) -> Option<(String, String, String)> {
    let name = call["name"].as_str().unwrap_or_default().trim();
    let title = call["title"].as_str().unwrap_or_default().trim();
    let meta = &call["_meta"];
    let server_from_meta = meta["jetbrains"]["air"]["mcp"]["server"]
        .as_str()
        .or_else(|| meta["gemini-cli"]["mcp"]["server"].as_str())
        .or_else(|| meta["mcp"]["server"].as_str())
        .or_else(|| meta["server"].as_str())
        .or_else(|| call["rawInput"]["ServerName"].as_str())
        .or_else(|| call["rawInput"]["server"].as_str());
    let tool_from_meta = meta["jetbrains"]["air"]["mcp"]["tool"]
        .as_str()
        .or_else(|| meta["gemini-cli"]["mcp"]["tool"].as_str())
        .or_else(|| meta["mcp"]["tool"].as_str())
        .or_else(|| meta["tool"].as_str())
        .or_else(|| call["rawInput"]["ToolName"].as_str())
        .or_else(|| call["rawInput"]["tool"].as_str());
    if let (Some(server), Some(tool)) = (server_from_meta, tool_from_meta)
        && !server.trim().is_empty()
        && !tool.trim().is_empty()
    {
        let label = if server.eq_ignore_ascii_case("codex_apps") {
            let prefixed = format!("codex_apps: {tool}");
            format_codex_app_title(&prefixed, &prefixed, call).unwrap_or_else(|| format!("Codex App \u{00b7} {tool}"))
        } else {
            format!("{server}: {tool}")
        };
        return Some((server.trim().to_owned(), tool.trim().to_owned(), label));
    }
    if let Some((app, action)) = split_codex_app_tool(name).or_else(|| split_codex_app_tool(title)) {
        let tool = format!("{app}.{action}");
        let label = format!("{} \u{00b7} {}", humanize_app_name(&app), humanize_action_name(&action));
        return Some(("codex_apps".to_owned(), tool, label));
    }
    for candidate in [name, title] {
        if let Some(rest) = candidate.strip_prefix("mcp__")
            && let Some((server, tool)) = rest.split_once("__")
            && !server.is_empty()
            && !tool.is_empty()
        {
            return Some((server.to_owned(), tool.to_owned(), format!("{server}: {tool}")));
        }
    }
    None
}

fn format_codex_app_title(name: &str, title: &str, update: &Value) -> Option<String> {
    if let Some((app, action)) = split_codex_app_tool(name).or_else(|| split_codex_app_tool(title)) {
        return Some(format!("{} \u{00b7} {}", humanize_app_name(&app), humanize_action_name(&action)));
    }
    let meta = &update["_meta"];
    let server = meta["jetbrains"]["air"]["mcp"]["server"]
        .as_str()
        .or_else(|| meta["mcp"]["server"].as_str())
        .or_else(|| meta["server"].as_str())?;
    if !server.eq_ignore_ascii_case("codex_apps") {
        return None;
    }
    let tool = meta["jetbrains"]["air"]["mcp"]["tool"]
        .as_str()
        .or_else(|| meta["mcp"]["tool"].as_str())
        .or_else(|| meta["tool"].as_str())
        .or_else(|| (!name.is_empty()).then_some(name))
        .or_else(|| (!title.is_empty()).then_some(title))?;
    let (app, action) = split_codex_app_tool(&format!("codex_apps: {tool}"))?;
    Some(format!("{} \u{00b7} {}", humanize_app_name(&app), humanize_action_name(&action)))
}

pub(in crate::agent) fn is_mcp_call(update: &Value, name: &str, title: &str) -> bool {
    if update["_meta"]["is_mcp_tool_call"] == true
        || update["_meta"]["jetbrains"]["air"]["mcp"].is_object()
        || update["_meta"]["gemini-cli"]["mcp"].is_object()
        || update["_meta"]["mcp"].is_object()
        || split_codex_app_tool(name).is_some()
        || split_codex_app_tool(title).is_some()
    {
        return true;
    }
    if matches!(name, "call_mcp_tool" | "read_resource" | "list_resources" | "list_mcp_resources" | "read_mcp_resource")
        || name.ends_with("_mcp_resource")
        || name.ends_with("_mcp_resources")
        || ["mcp__", "mcp.", "mcp/", "mcp_"].iter().any(|prefix| name.starts_with(prefix))
    {
        return true;
    }
    let trimmed = title.trim();
    trimmed.starts_with("MCP Tool ") || trimmed.starts_with("mcp__")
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
        assert_eq!(emitted.detail.unwrap().output.as_deref(), Some("#general\n#releases"));
    }
}
