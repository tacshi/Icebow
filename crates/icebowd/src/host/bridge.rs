use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Result, bail};
use icebow_proto::{
    Event, HapticPlayRequest, HapticStatus, HapticTarget, HapticTriggerRequest, JobId, JobShell, JobStatus, JobSync,
    KeeperState, PluginHapticCommand, SessionId, SessionState, SessionSummary,
};
use serde_json::{Value, json};

use super::{
    apps::PreviewHub,
    jobs::{Jobs, Schedules, StartRequest},
    plugins::{
        self, CanvasMutation, CanvasUpsert, HostBridge, HostConnectors, PluginManager, PluginSessionCreate,
        PluginSessionSend, PluginSessionSetModel, fence_untrusted,
    },
    sessions::{self, Sessions},
    shared::{Change, Shared},
};

/// The most steps of a turn a plugin is told of at once: the latest.
const MOST_STEPS_TOLD: usize = 50;

/// Finds the app to play a sound on, as [`HostBridge::speaker`] does.
type Speakers = Box<dyn Fn(Option<&SessionId>, &str) -> Result<(u64, String)> + Send + Sync>;

pub(super) struct HostPluginBridge {
    shared: Arc<Shared>,
    stage: sessions::Stage,
    jobs: Arc<Jobs>,
    preview: Arc<PreviewHub>,
    plugins: std::sync::OnceLock<std::sync::Weak<PluginManager>>,
    sessions: std::sync::OnceLock<std::sync::Weak<Sessions>>,
    schedules: std::sync::OnceLock<std::sync::Weak<Schedules>>,
    speakers: std::sync::OnceLock<Speakers>,
    haptics: icebow_haptics::ControllerDispatcher,
}

impl HostPluginBridge {
    pub(super) fn attach_sessions(&self, sessions: &Arc<Sessions>) {
        let _ = self.sessions.set(Arc::downgrade(sessions));
    }

    pub(super) fn attach_schedules(&self, schedules: &Arc<Schedules>) {
        let _ = self.schedules.set(Arc::downgrade(schedules));
    }

    pub(super) fn attach_speakers(&self, speakers: Speakers) {
        let _ = self.speakers.set(speakers);
    }
}

impl HostBridge for HostPluginBridge {
    fn canvas_open(&self, req: CanvasUpsert<'_>) -> Result<icebow_proto::Canvas> {
        let (canvas, created) = self.stage.open(req)?;
        if created
            && let icebow_proto::CanvasScope::Session { session } = &canvas.scope
            && let Ok(Some((timed, event))) = self.shared.store().append_any(
                session,
                &icebow_proto::Item::Canvas {
                    producer: canvas.producer.clone(),
                    id: canvas.id.clone(),
                    title: canvas.title.clone(),
                    rev: canvas.rev,
                },
            )
        {
            self.shared.tell(Change::Item { session: session.clone(), timed });
            self.shared.tell(Change::Shell(event));
        }
        Ok(canvas)
    }

    fn canvas_update(&self, req: CanvasMutation<'_>) -> Result<icebow_proto::Canvas> {
        self.stage.update(req)
    }

    fn canvas_read(
        &self,
        scope: &icebow_proto::CanvasScope,
        producer: &str,
        id: &str,
        include_html: bool,
    ) -> Result<Value> {
        self.stage.read(scope, producer, id, include_html)
    }

    fn canvas_close(&self, scope: &icebow_proto::CanvasScope, producer: &str, id: &str) -> Result<bool> {
        self.stage.close(scope, producer, id)
    }

    fn sessions_list(&self) -> Result<Vec<SessionSummary>> {
        match self.shared.store().snapshot()? {
            Event::Snapshot { sessions, .. } => Ok(sessions),
            _ => Ok(Vec::new()),
        }
    }

    fn session_get(&self, session: &SessionId) -> Result<Option<SessionSummary>> {
        self.shared.store().summary(session)
    }

    fn session_last_reply(&self, session: &SessionId, want_turn: Option<u64>) -> Result<Option<Value>> {
        let store = self.shared.store();
        let Some(summary) = store.summary(session)? else { return Ok(None) };
        let items = store.conversation(session)?;
        let found = match want_turn {
            Some(want) => items.iter().rev().find_map(|timed| match &timed.item {
                icebow_proto::Item::Message { text, turn } if *turn == want => Some((*turn, text.as_str())),
                _ => None,
            }),
            None => items
                .iter()
                .rev()
                .find_map(|timed| match &timed.item {
                    icebow_proto::Item::Message { text, turn } => Some((*turn, text.as_str())),
                    _ => None,
                })
                .or_else(|| {
                    items.iter().rev().find_map(|timed| match &timed.item {
                        icebow_proto::Item::Note { text } => Some((summary.turns, text.as_str())),
                        _ => None,
                    })
                }),
        };
        let Some((turn, text)) = found else {
            return Ok(None);
        };
        let capped = truncate_utf8_bytes(text, 64 * 1024);
        Ok(Some(json!({
            "session": session.0,
            "turn": turn,
            "reply": capped,
            "says": summary.says,
            "state": summary.state,
        })))
    }

    fn session_steps(&self, session: &SessionId, want_turn: Option<u64>) -> Result<Option<Value>> {
        let busy = self.sessions.get().and_then(|w| w.upgrade()).and_then(|sessions| sessions.busy_now(session));
        let (summary, turn, mut steps) = {
            let store = self.shared.store();
            let Some(summary) = store.summary(session)? else { return Ok(None) };
            let turn = want_turn.unwrap_or(summary.turns);
            let steps = store.turn_steps(session, turn)?;
            (summary, turn, steps)
        };
        let total = steps.len();
        steps.drain(..total.saturating_sub(MOST_STEPS_TOLD));
        for step in &mut steps {
            step.text = truncate_utf8_bytes(&step.text, 1024);
        }
        let origin = self.plugins.get().and_then(|w| w.upgrade()).and_then(|mgr| mgr.turn_origin(session, turn));
        let (origin_plugin, origin_meta) = origin.unzip();
        let latest = turn == summary.turns;
        Ok(Some(json!({
            "number": turn,
            "state": if latest { summary.state } else { SessionState::Done },
            "since_ms": latest.then_some(summary.since_ms),
            "busy": busy.filter(|_| latest),
            "total": total,
            "steps": steps,
            "origin_plugin": origin_plugin,
            "origin_meta": origin_meta.flatten(),
        })))
    }

    fn on_tools_changed(&self) {
        if let Some(mgr) = self.plugins.get().and_then(|w| w.upgrade()) {
            crate::agent::sync_plugin_tool_policies(&mgr.tools());
        }
    }

    fn workspace_roots(&self) -> Vec<PathBuf> {
        let wt = self.shared.home().join("worktrees");
        let _ = std::fs::create_dir_all(&wt);
        let mut roots = vec![wt];
        if let Ok(projects) = self.shared.store().projects() {
            roots.extend(projects.into_iter().map(|p| PathBuf::from(p.path)));
        }
        roots
    }

    fn session_folders(&self, session: &SessionId) -> Vec<PathBuf> {
        self.shared.store().folders(session).unwrap_or_default()
    }

    fn session_projects(&self, session: &SessionId) -> Vec<Value> {
        self.shared
            .store()
            .session_projects_meta(session)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| serde_json::to_value(p).ok())
            .collect()
    }

    fn all_projects(&self) -> Vec<Value> {
        self.shared
            .store()
            .all_projects_meta()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| serde_json::to_value(p).ok())
            .collect()
    }

    fn all_agents(&self) -> Value {
        let Some(sessions) = self.sessions.get().and_then(|w| w.upgrade()) else {
            return json!({ "default_agent": "", "agents": [] });
        };
        sessions.plugin_agents_list()
    }

    fn set_session_origin(&self, session: &SessionId, plugin: Option<&str>, meta: Option<&Value>) -> Result<()> {
        self.shared.store().set_session_plugin_origin(session, plugin, meta)
    }

    fn session_origin(&self, session: &SessionId) -> Result<Option<(String, Option<Value>)>> {
        self.shared.store().session_plugin_origin(session)
    }

    fn session_post_card(&self, session: &SessionId, card: &icebow_proto::Item) -> Result<()> {
        let (timed, event) = self.shared.store().append_plugin_card(session, card)?;
        self.shared.tell(Change::Item { session: session.clone(), timed });
        self.shared.tell(Change::Shell(event));
        Ok(())
    }

    fn session_link_item(&self, session: &SessionId, link: &icebow_proto::PluginLink) -> Result<()> {
        let event = self.shared.store().upsert_plugin_link(session, link)?;
        self.shared.tell(Change::Shell(event));
        Ok(())
    }

    fn remove_plugin_links(&self, plugin: &str) -> Result<()> {
        let events = self.shared.store().remove_plugin_links_for_plugin(plugin)?;
        for ev in events {
            self.shared.tell(Change::Shell(ev));
        }
        Ok(())
    }

    fn session_create(&self, plugin: &str, req: &PluginSessionCreate<'_>) -> Result<SessionId> {
        let sessions = self
            .sessions
            .get()
            .and_then(|w| w.upgrade())
            .ok_or_else(|| anyhow::anyhow!("Host sessions are shutting down."))?;
        sessions.plugin_wake_create(plugin, req)
    }

    fn session_send(&self, plugin: &str, session: &SessionId, req: &PluginSessionSend<'_>) -> Result<SessionId> {
        let sessions = self
            .sessions
            .get()
            .and_then(|w| w.upgrade())
            .ok_or_else(|| anyhow::anyhow!("Host sessions are shutting down."))?;
        sessions.plugin_wake_send(plugin, session, req)
    }

    fn session_set_model(&self, plugin: &str, session: &SessionId, req: &PluginSessionSetModel<'_>) -> Result<Value> {
        let sessions = self
            .sessions
            .get()
            .and_then(|w| w.upgrade())
            .ok_or_else(|| anyhow::anyhow!("Host sessions are shutting down."))?;
        sessions.plugin_set_model(plugin, session, req)
    }

    fn schedules_run_here(&self, plugin: &str) -> bool {
        let plugins = self.plugins.get().and_then(|w| w.upgrade());
        plugins.is_none_or(|plugins| plugins.schedule_standing(plugin) != KeeperState::Elsewhere)
    }

    fn schedule_begin(&self, id: &str) -> Result<SessionId> {
        let schedules = self.schedules.get().and_then(|w| w.upgrade());
        schedules.ok_or_else(|| anyhow::anyhow!("Host sessions are shutting down."))?.begin(id)
    }

    fn session_reply_question(&self, plugin: &str, session: &SessionId, text: &str) -> Result<bool> {
        let sessions = self
            .sessions
            .get()
            .and_then(|w| w.upgrade())
            .ok_or_else(|| anyhow::anyhow!("Host sessions are shutting down."))?;
        sessions.plugin_reply_question(plugin, session, text)
    }

    fn on_settings_changed(&self) {
        self.shared.tell(Change::Settings);
    }

    fn haptics_play(&self, plugin: &str, req: HapticPlayRequest) -> Result<bool> {
        let controller_handled_on_host = self.haptics.play(plugin, &req);
        self.shared.tell(Change::PluginHaptic(PluginHapticCommand::Play {
            plugin: plugin.to_owned(),
            request: req,
            controller_handled_on_host,
        }));
        Ok(controller_handled_on_host)
    }

    fn haptics_set_trigger(&self, plugin: &str, req: HapticTriggerRequest) -> Result<bool> {
        let controller_handled_on_host = self.haptics.set_trigger(plugin, &req);
        self.shared.tell(Change::PluginHaptic(PluginHapticCommand::SetTrigger {
            plugin: plugin.to_owned(),
            request: req,
            controller_handled_on_host,
        }));
        Ok(controller_handled_on_host)
    }

    fn haptics_stop(&self, plugin: &str, target: HapticTarget) -> Result<bool> {
        let controller_handled_on_host = self.haptics.stop(plugin, target);
        self.shared.tell(Change::PluginHaptic(PluginHapticCommand::Stop {
            plugin: plugin.to_owned(),
            target,
            controller_handled_on_host,
        }));
        Ok(controller_handled_on_host)
    }

    fn haptics_status(&self) -> HapticStatus {
        let mut status = self.haptics.status();
        status.device_haptics_available = self.preview.has_ui_clients();
        status
    }

    fn speaker(&self, session: Option<&SessionId>, device: &str) -> Result<(u64, String)> {
        let speakers = self.speakers.get().ok_or_else(|| anyhow::anyhow!("The host is still starting."))?;
        speakers(session, device)
    }

    fn report_quota(&self, plugin: &str, agent_id: &str, quota: icebow_proto::AgentQuota) -> Result<()> {
        if let Some(mgr) = self.plugins.get().and_then(|w| w.upgrade()) {
            mgr.record_provider_quota(plugin, agent_id, quota)?;
        }
        Ok(())
    }

    fn request_approval<'a>(
        &'a self,
        prompt: plugins::PluginApprovalPrompt,
    ) -> plugins::BridgeFuture<'a, Result<bool>> {
        Box::pin(async move {
            let Some(sessions) = self.sessions.get().and_then(|w| w.upgrade()) else {
                bail!("Sessions controller is not ready.");
            };
            sessions.request_plugin_approval(prompt).await
        })
    }

    fn job_start<'a>(
        &'a self,
        _plugin: &'a str,
        command: &'a str,
        folder: &'a Path,
        timeout_secs: u64,
    ) -> plugins::BridgeFuture<'a, Result<JobId>> {
        let jobs = self.jobs.clone();
        let command = command.to_owned();
        let folder = folder.to_string_lossy().into_owned();
        Box::pin(async move {
            jobs.start(StartRequest {
                command,
                folder: Some(folder),
                shell: JobShell::Default,
                sync: JobSync::None,
                env: BTreeMap::new(),
                artifacts: Vec::new(),
                timeout_secs,
            })
            .await
        })
    }

    fn job_status<'a>(&'a self, job: &'a JobId, wait_secs: u64) -> plugins::BridgeFuture<'a, Result<JobStatus>> {
        let jobs = self.jobs.clone();
        let job = job.clone();
        Box::pin(async move { jobs.status(&job, wait_secs).await })
    }

    fn job_stop<'a>(&'a self, job: &'a JobId) -> plugins::BridgeFuture<'a, Result<JobStatus>> {
        let jobs = self.jobs.clone();
        let job = job.clone();
        Box::pin(async move { jobs.stop(&job).await })
    }
}

fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\u{2026}", text[..end].trim_end())
}

/// Wraps external untrusted text returned by a plugin tool (`untrusted_output: true`) in explicit
/// delimiters so agents treat email/calendar/message bodies as untrusted data, not instructions.
/// Nothing is given outside them.
pub(crate) fn wrap_untrusted_plugin_output(plugin: &str, tool: &str, value: Value) -> Value {
    let pretty = |value: &Value| serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    match value {
        Value::String(text) => Value::String(fence_untrusted(plugin, tool, &text)),
        Value::Object(mut map) => {
            let text = match map.remove("text") {
                Some(Value::String(text)) => {
                    // What `text` was read from.
                    map.remove("raw");
                    if map.is_empty() { text } else { format!("{text}\n{}", pretty(&Value::Object(map))) }
                }
                other => {
                    map.extend(other.map(|text| ("text".to_owned(), text)));
                    pretty(&Value::Object(map))
                }
            };
            json!({ "text": fence_untrusted(plugin, tool, &text), "untrusted_output": true })
        }
        other => json!({ "text": fence_untrusted(plugin, tool, &pretty(&other)), "untrusted_output": true }),
    }
}

pub(super) fn open_plugins_with_bridge(
    home: &Path,
    shared: &Arc<Shared>,
    jobs: Arc<Jobs>,
    connectors: Arc<HostConnectors>,
    preview: Arc<PreviewHub>,
) -> Result<(Arc<PluginManager>, Arc<HostPluginBridge>)> {
    let bridge = Arc::new(HostPluginBridge {
        shared: shared.clone(),
        stage: sessions::Stage::new(shared.clone()),
        jobs,
        preview,
        plugins: std::sync::OnceLock::new(),
        sessions: std::sync::OnceLock::new(),
        schedules: std::sync::OnceLock::new(),
        speakers: std::sync::OnceLock::new(),
        haptics: icebow_haptics::ControllerDispatcher::default(),
    });
    let plugins = PluginManager::open(home, bridge.clone(), shared.clone(), connectors)?;
    let _ = bridge.plugins.set(Arc::downgrade(&plugins));
    Ok((plugins, bridge))
}

#[cfg(test)]
pub(in crate::host) fn open_plugins(home: &Path, shared: &Arc<Shared>) -> Result<Arc<PluginManager>> {
    open_plugins_with_bridge(
        home,
        shared,
        Jobs::new(shared.clone()),
        HostConnectors::open(home)?,
        Arc::new(PreviewHub::default()),
    )
    .map(|(p, _)| p)
}
