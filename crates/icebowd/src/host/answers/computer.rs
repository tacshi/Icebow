//! What is asked of this computer: its settings, agents, jobs, schedules and simulators.

use std::{ops::ControlFlow, sync::Arc};

use anyhow::{Result, bail};
use icebow_proto::Call;
use serde_json::{Value, json};

use super::{By, own_screen};
use crate::host::{Host, StartRequest, setup};

impl Host {
    pub(super) async fn of_computer(&self, call: Call, by: By<'_>) -> Result<ControlFlow<Value, Call>> {
        let By { from, screen, .. } = by;
        let (sessions, setup) = (&self.sessions, &self.setup);
        let done = |()| Value::Null;
        let answer: Result<Value> = match call {
            Call::SyncConfig { config } => {
                setup.sync_config_with_policy(&config, self.is_own_or_paired_computer(screen, from)).map(done)
            }
            Call::ProbeAgents {} => {
                self.setup.probe_agents_now(None).await;
                Ok(Value::Null)
            }
            Call::PreviewCommand { session, command } => {
                if matches!(
                    command,
                    icebow_proto::PreviewCommand::Open { .. } | icebow_proto::PreviewCommand::Act { .. }
                ) {
                    self.reject_if_read_only_role(&session, "preview")?;
                }
                if let icebow_proto::PreviewCommand::Act {
                    kind: icebow_proto::PreviewActKind::Eval, ref script, ..
                } = command
                {
                    sessions.ensure_preview_eval_approved(&session, script.as_deref().unwrap_or_default()).await?;
                }
                self.preview.execute(&self.shared, session, command).await
            }
            Call::PreviewReply { request_id, ok, result } => {
                let accepted = self.preview.reply(&request_id, ok, result);
                Ok(json!({ "accepted": accepted }))
            }
            Call::PreviewStatus { .. } => Ok(Value::Null),
            Call::InFront {} => {
                self.in_front();
                Ok(Value::Null)
            }
            Call::LookAtSimulator { simulator, width } => {
                Ok(json!({ "simulator_picture": self.simulators.look(&simulator, width).await? }))
            }
            Call::TouchSimulator { simulator, touch } => self.simulators.touch(&simulator, touch).await.map(done),
            Call::ScreenshotSimulator { simulator } => {
                Ok(json!({ "simulator_screenshot": self.simulators.screenshot(&simulator).await? }))
            }
            Call::StartJob { command, folder, shell, sync, env, artifacts, timeout_secs } => {
                if let Some(device) = from
                    && crate::vouch::computer_screened_by(self.home(), device).is_none()
                {
                    bail!("Only a paired computer or this host itself can start a background job here.");
                }
                let job = self
                    .jobs
                    .start(StartRequest { command, folder, shell, sync, env, artifacts, timeout_secs })
                    .await?;
                Ok(json!({ "job": job }))
            }
            Call::JobStatus { job, wait } => Ok(json!({ "status": self.jobs.status(&job, wait).await? })),
            Call::StopJob { job } => Ok(json!({ "status": self.jobs.stop(&job).await? })),
            Call::JobFiles { job } => {
                let (base, handed) = self.jobs.open_files(&job)?;
                Ok(json!({ "handed": handed, "from": base, "job": job }))
            }
            Call::ListJobs {} => Ok(json!({ "jobs": self.jobs.running_summaries() })),
            Call::Settings {} => {
                setup.look_for_agents();
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::BriefSettings {} => {
                setup.look_for_agents();
                Ok(json!({ "settings": self.brief_settings_for(screen) }))
            }
            Call::CheckAgents {} => {
                setup.check_agents();
                Ok(Value::Null)
            }
            Call::Set { key, value } => {
                setup.set_async(&key, &value, screen).await?;
                if key == "agent" || key == "command" {
                    setup.probe_agents();
                } else if key == "prefer_global_agents" {
                    setup.refresh_all_agents();
                } else if key.starts_with("proxy") {
                    self.plugins.on_proxy_changed();
                } else if let Some(id) = key.strip_prefix("agent-source:").or_else(|| key.strip_prefix("agent-path:")) {
                    setup.refresh_agent(id);
                } else if let Some(id) = key.strip_prefix(setup::AGENT_PIN) {
                    setup.pin_agent(id);
                }
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::InstallAgent { agent } => {
                own_screen(screen, "Agents are installed")?;
                setup.install_agent(&agent)?;
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::UninstallAgent { agent } => {
                own_screen(screen, "Agents are uninstalled")?;
                setup.uninstall_agent(&agent).await?;
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::SignOutAgent { agent } => {
                setup.sign_out_agent(&agent).await?;
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::UseResetTicket { agent, ticket_id } => {
                setup.use_reset_ticket(&agent, ticket_id.as_deref()).await?;
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::UpdateAgents {} => {
                own_screen(screen, "Agents are updated")?;
                setup.update_agents();
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::SetRelays { relays } => {
                own_screen(screen, "A host's settings are changed")?;
                setup.set_relays(&relays)?;
                Ok(json!({ "relays": relays }))
            }
            Call::SetWeb { web } => {
                own_screen(screen, "Icebow is opened in browsers")?;
                self.browsers.set_door(web)?;
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::OpenWeb {} => {
                own_screen(screen, "Browsers are let in")?;
                Ok(json!({ "web": self.browsers.invite().await? }))
            }
            Call::SaveSchedule { schedule } => {
                self.schedules.save(schedule)?;
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::RemoveSchedule { id } => {
                self.schedules.remove(&id)?;
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::BeginSchedule { id } => {
                let schedules = Arc::clone(&self.schedules);
                tokio::task::spawn_blocking(move || schedules.begin(&id)).await??;
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::TestScheduleGate { id, projects, branching, gate } => {
                let schedules = Arc::clone(&self.schedules);
                let check = tokio::task::spawn_blocking(move || {
                    schedules.test_gate(id.as_deref(), &projects, branching.as_ref(), &gate)
                })
                .await?;
                Ok(json!({ "check": check }))
            }
            Call::ScheduleRuns { id, limit } => Ok(json!({ "runs": self.schedules.runs(&id, limit)? })),
            Call::ReportScheduleOutcome { session, quiet, summary } => {
                Ok(json!({ "recorded": self.schedules.report_outcome(&session, quiet, &summary)? }))
            }
            other => return Ok(ControlFlow::Continue(other)),
        };
        answer.map(ControlFlow::Break)
    }
}
