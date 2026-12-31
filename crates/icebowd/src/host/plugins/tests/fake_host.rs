//! The host as plugins are tested with: it keeps what they ask of it, and answers as told to.

use std::collections::HashMap;

use icebow_proto::{Canvas, PluginLink};

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RecordedCreateOptions {
    pub(super) agent: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) strict_model: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RecordedSendOptions {
    pub(super) session: SessionId,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) strict_model: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RecordedModelSwitch {
    pub(super) session: SessionId,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) reset: bool,
}

#[derive(Default)]
pub(in crate::host::plugins) struct FakeBridge {
    pub(super) canvases: Mutex<HashMap<(CanvasScope, String, String), Canvas>>,
    pub(super) session_origins: Mutex<HashMap<SessionId, (String, Option<Value>)>>,
    pub(super) session_last_replies: Mutex<HashMap<SessionId, Value>>,
    /// What `sessions.steps` tells of each session's turns, the latest last, and how often it was asked.
    pub(in crate::host::plugins) session_turns: Mutex<HashMap<SessionId, Vec<Value>>>,
    pub(in crate::host::plugins) steps_asked: std::sync::atomic::AtomicUsize,
    pub(super) question_replies: Mutex<Vec<(String, String, String)>>,
    pub(super) answer_questions: Mutex<bool>,
    pub(super) created_folders: Mutex<HashMap<SessionId, Vec<String>>>,
    pub(super) created_options: Mutex<HashMap<SessionId, RecordedCreateOptions>>,
    pub(super) sent_options: Mutex<Vec<RecordedSendOptions>>,
    pub(super) model_switches: Mutex<Vec<RecordedModelSwitch>>,
    pub(super) create_delay_ms: Mutex<u64>,
    pub(super) session_projects: Mutex<HashMap<SessionId, Vec<Value>>>,
    pub(super) host_projects: Mutex<Vec<Value>>,
    pub(super) host_agents: Mutex<Option<Value>>,
    pub(super) cards: Mutex<Vec<(SessionId, icebow_proto::Item)>>,
    pub(super) links: Mutex<Vec<(SessionId, PluginLink)>>,
    pub(super) wakes: Mutex<Vec<(String, String, String)>>,
    pub(super) wake_metas: Mutex<Vec<(String, String, Option<Value>)>>,
    pub(super) quotas: Mutex<HashMap<String, icebow_proto::AgentQuota>>,
    pub(super) approval_answer: Mutex<bool>,
    pub(super) approval_prompts: Mutex<Vec<PluginApprovalPrompt>>,
    pub(super) haptic_plays: Mutex<Vec<(String, icebow_proto::HapticPlayRequest)>>,
    pub(super) haptic_triggers: Mutex<Vec<(String, icebow_proto::HapticTriggerRequest)>>,
    pub(super) haptic_stops: Mutex<Vec<(String, icebow_proto::HapticTarget)>>,
    pub(super) haptic_status: Mutex<icebow_proto::HapticStatus>,
    /// The session and the device that a speaker was last looked for by.
    pub(super) speaker_for: Mutex<(Option<SessionId>, String)>,
}

impl HostBridge for FakeBridge {
    fn canvas_open(&self, req: CanvasUpsert<'_>) -> Result<Canvas> {
        let mut map = self.canvases.lock().unwrap();
        let key = (req.scope.clone(), req.producer.to_owned(), req.id.to_owned());
        let rev = map.get(&key).map_or(1, |c| c.rev + 1);
        let canvas = Canvas {
            id: req.id.to_owned(),
            producer: req.producer.to_owned(),
            scope: req.scope.clone(),
            title: req.title.to_owned(),
            rev,
            html: req.html.to_owned(),
            state: req.state.clone(),
            updated_at: 1,
            focus: req.focus,
            display: req.display,
            height: req.height,
            mcp_app: req.mcp_app.cloned(),
        };
        map.insert(key, canvas.clone());
        Ok(canvas)
    }

    fn canvas_update(&self, req: CanvasMutation<'_>) -> Result<Canvas> {
        let mut map = self.canvases.lock().unwrap();
        let key = (req.scope.clone(), req.producer.to_owned(), req.id.to_owned());
        let cur = map.get_mut(&key).ok_or_else(|| anyhow!("missing canvas"))?;
        if let Some(t) = req.title {
            cur.title = t.to_owned();
        }
        if let Some(h) = req.html {
            cur.html = h.to_owned();
        }
        if let Some(patch) = req.state {
            icebow_proto::merge_json_state(&mut cur.state, patch);
        }
        cur.rev += 1;
        Ok(cur.clone())
    }

    fn canvas_read(&self, scope: &CanvasScope, producer: &str, id: &str, include_html: bool) -> Result<Value> {
        let map = self.canvases.lock().unwrap();
        let cur =
            map.get(&(scope.clone(), producer.to_owned(), id.to_owned())).ok_or_else(|| anyhow!("missing canvas"))?;
        let mut out = json!({
            "id": cur.id,
            "producer": cur.producer,
            "title": cur.title,
            "rev": cur.rev,
            "state": cur.state,
        });
        if include_html {
            out["html"] = Value::String(cur.html.clone());
        }
        Ok(out)
    }

    fn canvas_close(&self, scope: &CanvasScope, producer: &str, id: &str) -> Result<bool> {
        let mut map = self.canvases.lock().unwrap();
        Ok(map.remove(&(scope.clone(), producer.to_owned(), id.to_owned())).is_some())
    }

    fn sessions_list(&self) -> Result<Vec<icebow_proto::SessionSummary>> {
        Ok(Vec::new())
    }

    fn session_get(&self, session: &SessionId) -> Result<Option<icebow_proto::SessionSummary>> {
        let Some(folders) = self.created_folders.lock().unwrap().get(session).cloned() else {
            return Ok(None);
        };
        let host_projects = self.host_projects.lock().unwrap().clone();
        let project_names: Vec<String> = folders
            .iter()
            .filter_map(|path| {
                host_projects
                    .iter()
                    .find(|p| p["path"].as_str() == Some(path.as_str()))
                    .and_then(|p| p["name"].as_str())
                    .map(str::to_owned)
            })
            .collect();
        let agent = self
            .created_options
            .lock()
            .unwrap()
            .get(session)
            .and_then(|o| o.agent.clone())
            .or_else(|| {
                self.host_agents.lock().unwrap().as_ref().and_then(|v| v["default_agent"].as_str()).map(str::to_owned)
            })
            .unwrap_or_default();
        let summary: icebow_proto::SessionSummary = serde_json::from_value(json!({
            "id": session.0,
            "title": "",
            "projects": project_names,
            "project_paths": folders,
            "state": icebow_proto::SessionState::Done,
            "says": "",
            "agent": agent,
        }))?;
        Ok(Some(summary))
    }

    fn session_last_reply(&self, session: &SessionId, want_turn: Option<u64>) -> Result<Option<Value>> {
        let map = self.session_last_replies.lock().unwrap();
        let Some(entry) = map.get(session) else { return Ok(None) };
        if let Some(want) = want_turn
            && entry["turn"].as_u64() != Some(want)
        {
            return Ok(None);
        }
        Ok(Some(entry.clone()))
    }

    fn session_steps(&self, session: &SessionId, turn: Option<u64>) -> Result<Option<Value>> {
        let turns = self.session_turns.lock().unwrap();
        let is_it = |told: &&Value| turn.is_none_or(|turn| told["number"] == turn);
        let told = turns.get(session).and_then(|turns| turns.iter().rev().find(is_it)).cloned();
        self.steps_asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(told)
    }

    fn session_projects(&self, session: &SessionId) -> Vec<Value> {
        self.session_projects.lock().unwrap().get(session).cloned().unwrap_or_default()
    }

    fn all_projects(&self) -> Vec<Value> {
        self.host_projects.lock().unwrap().clone()
    }

    fn all_agents(&self) -> Value {
        self.host_agents.lock().unwrap().clone().unwrap_or_else(|| json!({ "default_agent": "", "agents": [] }))
    }

    fn set_session_origin(&self, session: &SessionId, plugin: Option<&str>, meta: Option<&Value>) -> Result<()> {
        let mut map = self.session_origins.lock().unwrap();
        match plugin {
            Some(p) => {
                map.insert(session.clone(), (p.to_owned(), meta.cloned()));
            }
            None => {
                map.remove(session);
            }
        }
        Ok(())
    }

    fn session_origin(&self, session: &SessionId) -> Result<Option<(String, Option<Value>)>> {
        Ok(self.session_origins.lock().unwrap().get(session).cloned())
    }

    fn session_post_card(&self, session: &SessionId, card: &icebow_proto::Item) -> Result<()> {
        self.cards.lock().unwrap().push((session.clone(), card.clone()));
        Ok(())
    }

    fn session_link_item(&self, session: &SessionId, link: &PluginLink) -> Result<()> {
        let mut links = self.links.lock().unwrap();
        links.retain(|(s, l)| !(s == session && l.plugin == link.plugin && l.id == link.id));
        links.push((session.clone(), link.clone()));
        Ok(())
    }

    fn remove_plugin_links(&self, plugin: &str) -> Result<()> {
        self.links.lock().unwrap().retain(|(_, l)| l.plugin != plugin);
        Ok(())
    }

    fn session_create(&self, plugin: &str, req: &PluginSessionCreate<'_>) -> Result<SessionId> {
        let delay = *self.create_delay_ms.lock().unwrap();
        if delay > 0 {
            std::thread::sleep(Duration::from_millis(delay));
        }
        let mut wakes = self.wakes.lock().unwrap();
        let id = format!("w{}", wakes.len() + 100);
        wakes.push((plugin.to_owned(), id.clone(), req.prompt.to_owned()));
        self.wake_metas.lock().unwrap().push((plugin.to_owned(), id.clone(), req.origin_meta.cloned()));
        let sid = SessionId(id);
        self.created_folders.lock().unwrap().insert(sid.clone(), req.folders.to_vec());
        self.created_options.lock().unwrap().insert(
            sid.clone(),
            RecordedCreateOptions {
                agent: req.agent.map(str::to_owned),
                model: req.model.map(str::to_owned),
                effort: req.effort.map(str::to_owned),
                strict_model: req.strict_model,
            },
        );
        Ok(sid)
    }

    fn session_send(&self, plugin: &str, session: &SessionId, req: &PluginSessionSend<'_>) -> Result<SessionId> {
        self.wakes.lock().unwrap().push((plugin.to_owned(), session.0.clone(), req.prompt.to_owned()));
        self.wake_metas.lock().unwrap().push((plugin.to_owned(), session.0.clone(), req.origin_meta.cloned()));
        self.sent_options.lock().unwrap().push(RecordedSendOptions {
            session: session.clone(),
            model: req.model.map(str::to_owned),
            effort: req.effort.map(str::to_owned),
            strict_model: req.strict_model,
        });
        Ok(session.clone())
    }

    fn session_set_model(&self, _plugin: &str, session: &SessionId, req: &PluginSessionSetModel<'_>) -> Result<Value> {
        self.model_switches.lock().unwrap().push(RecordedModelSwitch {
            session: session.clone(),
            model: req.model.map(str::to_owned),
            effort: req.effort.map(str::to_owned),
            reset: req.reset,
        });
        let agent_id =
            self.created_options.lock().unwrap().get(session).and_then(|o| o.agent.clone()).unwrap_or_default();
        let catalog = self.all_agents();
        let agent_obj = catalog["agents"]
            .as_array()
            .and_then(|arr| arr.iter().find(|a| a["id"].as_str() == Some(agent_id.as_str())));
        let agent_name = agent_obj.and_then(|a| a["name"].as_str()).unwrap_or(&agent_id).to_owned();
        let find_name = |key: &str, wanted: Option<&str>| -> String {
            let Some(w) = wanted else { return String::new() };
            agent_obj
                .and_then(|a| a[key].as_array())
                .and_then(|arr| {
                    arr.iter()
                        .find(|c| {
                            c["value"].as_str() == Some(w)
                                || c["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(w))
                        })
                        .and_then(|c| c["name"].as_str())
                })
                .unwrap_or(w)
                .to_owned()
        };
        Ok(json!({
            "session": session.0,
            "agent": agent_name,
            "reset": req.reset,
            "model": find_name("models", req.model),
            "effort": find_name("efforts", req.effort),
        }))
    }

    fn session_reply_question(&self, plugin: &str, session: &SessionId, text: &str) -> Result<bool> {
        if !*self.answer_questions.lock().unwrap() {
            return Ok(false);
        }
        self.question_replies.lock().unwrap().push((plugin.to_owned(), session.0.clone(), text.to_owned()));
        Ok(true)
    }

    fn report_quota(&self, _plugin: &str, agent_id: &str, quota: icebow_proto::AgentQuota) -> Result<()> {
        self.quotas.lock().unwrap().insert(agent_id.to_owned(), quota);
        Ok(())
    }

    fn haptics_play(&self, plugin: &str, req: icebow_proto::HapticPlayRequest) -> Result<bool> {
        self.haptic_plays.lock().unwrap().push((plugin.to_owned(), req));
        Ok(true)
    }

    fn haptics_set_trigger(&self, plugin: &str, req: icebow_proto::HapticTriggerRequest) -> Result<bool> {
        self.haptic_triggers.lock().unwrap().push((plugin.to_owned(), req));
        Ok(true)
    }

    fn haptics_stop(&self, plugin: &str, target: icebow_proto::HapticTarget) -> Result<bool> {
        self.haptic_stops.lock().unwrap().push((plugin.to_owned(), target));
        Ok(true)
    }

    fn haptics_status(&self) -> icebow_proto::HapticStatus {
        self.haptic_status.lock().unwrap().clone()
    }

    fn speaker(&self, session: Option<&SessionId>, device: &str) -> Result<(u64, String)> {
        *self.speaker_for.lock().unwrap() = (session.cloned(), device.to_owned());
        Ok((7, "Phone".into()))
    }

    fn request_approval<'a>(&'a self, prompt: PluginApprovalPrompt) -> BridgeFuture<'a, Result<bool>> {
        self.approval_prompts.lock().unwrap().push(prompt);
        let ans = *self.approval_answer.lock().unwrap();
        Box::pin(async move { Ok(ans) })
    }
}
