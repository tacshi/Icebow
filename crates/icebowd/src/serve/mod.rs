//! The conversation with one who connects: an app on this computer or a device, an agent's or a
//! program's own call, each by frames.

use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use icebow_link::{Hears, LocalDoor, Says};
use icebow_proto::{Answer, Call, DeviceId, Feature, Frame, Hello, Reader, SessionId, Shell, TerminalId, agree};
use serde_json::{Value, json};
use tokio::{io::AsyncReadExt, sync::broadcast::error::RecvError};

use crate::{
    errand::{self, Asked, AskedJob, Errands},
    host::{Host, Screen, SpeechAsk, SpeechGiven},
    machine::terminals::Terminals,
    machine::{
        permissions,
        screen::{self, Act, Input as ScreenInput, LookOutcome},
    },
    projects,
};

mod delivery;
mod link;
mod permit;
mod policy;
mod rex_watch;
mod terminals;
mod web;
mod wire;

pub(crate) use link::listen;
pub(crate) use web::keep_open;

use self::{
    delivery::Delivery,
    policy::{is_slow, screen_input},
    rex_watch::RexWatches,
    terminals::Following,
};

/// How much is read at once of what a client sends.
const READ_AT_ONCE: usize = 64 * 1024;

pub(crate) async fn accept(door: LocalDoor, host: Arc<Host>, terminals: Arc<Terminals>) -> Result<()> {
    let errands = Arc::new(Errands::default());
    {
        let host_for_rex = host.clone();
        let errands_for_rex = errands.clone();
        host.attach_rex_job_runner(Arc::new(move |req: crate::host::RexJobRequest| {
            let host = host_for_rex.clone();
            let errands = errands_for_rex.clone();
            Box::pin(async move {
                match req {
                    crate::host::RexJobRequest::Run {
                        computer,
                        command,
                        summary,
                        folder,
                        shell,
                        session,
                        timeout_secs,
                        wait_secs,
                    } => {
                        let asked = AskedJob {
                            computer,
                            command,
                            summary,
                            folder,
                            shell,
                            sync: false,
                            artifacts: Vec::new(),
                            timeout_secs,
                        };
                        let job_id = errands.ask_job_from_rex(&host, session.as_ref(), asked)?;
                        let (job, _) = errands.job_standing(&job_id, wait_secs, None, None).await?;
                        Ok(json!({ "remote_job": job }))
                    }
                    crate::host::RexJobRequest::Wait { job, wait_secs } => {
                        let (standing, _) = errands.job_standing(&job, wait_secs, None, None).await?;
                        Ok(json!({ "remote_job": standing }))
                    }
                    crate::host::RexJobRequest::Stop { job } => {
                        let standing = errands.stop_job(&job, None).await?;
                        Ok(json!({ "remote_job": standing }))
                    }
                }
            })
        }));
    }
    door.answer(move |read, write, peer_pid| {
        if peer_pid.is_some_and(|pid| host.is_plugin_peer_pid(pid)) {
            return;
        }
        let own = Connection::here(host.clone(), terminals.clone(), read, write, peer_pid, errands.clone());
        tokio::spawn(async move { drop(own.run().await) });
    })
    .await
}

pub(crate) async fn serve(
    host: Arc<Host>,
    terminals: Arc<Terminals>,
    read: Hears,
    write: Says,
    device: DeviceId,
) -> Result<()> {
    Connection::new(host, terminals, read, write, Some(device)).run().await
}

struct Present<'a>(&'a Host, &'a DeviceId);

impl Drop for Present<'_> {
    fn drop(&mut self) {
        self.0.present(self.1, false);
    }
}

enum Incoming {
    Hello(Hello),
    Asked {
        id: u64,
        call: Box<Call>,
    },
    Other,
    /// A request that this host does not know.
    Unknown {
        id: u64,
    },
    Closed,
}

impl Incoming {
    fn of(frame: &[u8]) -> Result<Self> {
        Ok(match serde_json::from_slice(frame) {
            Ok(Frame::Hello(hello)) => Self::Hello(hello),
            Ok(Frame::Req { id, call }) => Self::Asked { id, call: Box::new(call) },
            Ok(_) => Self::Other,
            Err(_) => {
                let frame: Value = serde_json::from_slice(frame)?;
                match (frame["frame"].as_str(), frame["id"].as_u64()) {
                    (Some("req"), Some(id)) => Self::Unknown { id },
                    _ => Self::Other,
                }
            }
        })
    }
}

struct Connection {
    host: Arc<Host>,
    terminals: Arc<Terminals>,
    read: Hears,
    chunk: Box<[u8]>,
    reader: Reader,
    device: Option<DeviceId>,
    peer_pid: Option<u32>,
    agent_peer: bool,
    agent_session: Option<SessionId>,
    errands: Option<Arc<Errands>>,
    ui_registered: bool,
    preview_open: bool,
    pointer_held: bool,
    client: Delivery,
    following: Following,
    rex: RexWatches,
}

impl Drop for Connection {
    fn drop(&mut self) {
        if self.pointer_held {
            drop(screen::enqueue_input(ScreenInput::ReleasePointers));
        }
        if self.ui_registered {
            self.host.preview_ui_disconnected();
        }
        if let Some(app) = self.client.app() {
            self.host.app_closed(app);
        }
        self.host.set_preview_open(&mut self.preview_open, false);
    }
}

impl Connection {
    fn new(host: Arc<Host>, terminals: Arc<Terminals>, read: Hears, write: Says, device: Option<DeviceId>) -> Self {
        let following = Following::default();
        Self {
            client: Delivery::new(host.clone(), write, device.is_some()),
            rex: RexWatches::new(following.output()),
            following,
            host,
            terminals,
            read,
            chunk: vec![0; READ_AT_ONCE].into(),
            reader: Reader::default(),
            device,
            peer_pid: None,
            agent_peer: false,
            agent_session: None,
            errands: None,
            ui_registered: false,
            preview_open: false,
            pointer_held: false,
        }
    }

    /// One from this computer: the program `peer_pid`, which may ask `errands` of others.
    fn here(
        host: Arc<Host>,
        terminals: Arc<Terminals>,
        read: Hears,
        write: Says,
        peer_pid: Option<u32>,
        errands: Arc<Errands>,
    ) -> Self {
        let mut own = Self::new(host, terminals, read, write, None);
        own.agent_peer = peer_pid.is_some_and(|pid| own.host.is_agent_peer_pid(pid));
        own.agent_session = peer_pid.and_then(|pid| own.host.agent_peer_session(pid));
        own.peer_pid = peer_pid;
        own.errands = Some(errands);
        own
    }

    async fn answered(&mut self, id: u64, answer: Result<Value>) -> Result<()> {
        let answer = answer.map_or_else(|why| Answer::Error(why.to_string()), Answer::Ok);
        self.client.send(&Frame::Res { id, answer }).await
    }

    async fn next(read: &mut Hears, chunk: &mut [u8], reader: &mut Reader) -> Result<Incoming> {
        loop {
            if let Some(frame) = reader.next_raw_frame()? {
                return Incoming::of(&frame);
            }
            let n = read.read(chunk).await?;
            if n == 0 {
                return Ok(Incoming::Closed);
            }
            reader.feed(&chunk[..n]);
        }
    }

    async fn run(mut self) -> Result<()> {
        let home = projects::canonical_home().map(|home| home.to_string_lossy().into_owned());
        let ours = Hello { name: self.host.name(), home, ..Hello::ours(env!("CARGO_PKG_VERSION")) }
            .with(Feature::Screen, screen::shown())
            .with(Feature::ScreenControl, screen::shown())
            .with(Feature::Jobs, true)
            .with(Feature::LightErrand, true)
            .with(Feature::SaidOnce, true)
            .with(Feature::Board, true)
            .with(Feature::AutoMerge, true)
            .with(Feature::RewindFiles, true)
            .with(Feature::SearchSessions, true)
            .with(Feature::GitActs, true)
            .with(Feature::TeamTasks, true)
            .with(Feature::TeamStart, true)
            .with(Feature::SwitchMidTurn, true)
            .with(Feature::AppSettings, true)
            .with(Feature::SimulatorTools, true)
            .with(Feature::MoveSessions, true)
            .with(Feature::DetachedStart, true);
        let hello_wait = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            Self::next(&mut self.read, &mut self.chunk, &mut self.reader),
        )
        .await
        .map_err(|_| anyhow::anyhow!("timed out waiting for client hello"))??;
        let Incoming::Hello(theirs) = hello_wait else {
            return self.client.send(&Frame::Bye { reason: "This host expected a hello first.".into() }).await;
        };
        let now_ms = Some(crate::machine::time::now_ms());
        self.client.send(&Frame::Hello(Hello { now_ms, ..ours.clone() })).await?;
        if agree(&ours, &theirs).is_none() {
            let reason = "This app and this host speak different versions of Icebow. Update the older one.";
            return self.client.send(&Frame::Bye { reason: reason.into() }).await;
        }
        self.client.takes(&theirs);
        let mut changes = self.host.told();
        let mut listing = self.terminals.listen();
        let (host, device) = (self.host.clone(), self.device.clone());
        let _present = device.as_ref().map(|device| {
            host.present(device, true);
            Present(&host, device)
        });
        self.client.greet().await?;
        let (tell, mut told) = tokio::sync::oneshot::channel();
        let mut telling = false;
        let mut reach_watch = if device.is_some() { host.watch_reach() } else { None };
        let mut last_sent_reach: Option<Vec<String>> = None;
        if device.is_some()
            && let Some(whereabouts) = host.whereabouts()
        {
            telling = true;
            tokio::spawn(async move {
                if let Some(reach) = whereabouts.await {
                    let _ = tell.send(reach);
                }
            });
        }
        type AsyncAnswer = (Value, Option<TerminalId>);
        let mut in_flight: tokio::task::JoinSet<(u64, Result<AsyncAnswer>)> = tokio::task::JoinSet::new();
        let mut in_flight_ids: std::collections::HashMap<tokio::task::Id, u64> = std::collections::HashMap::new();
        const MAX_IN_FLIGHT: usize = 64;
        let mut listing_open = true;
        loop {
            tokio::select! {
                reach = &mut told, if telling => {
                    telling = false;
                    if let Ok(reach) = reach {
                        let reach = match &device {
                            Some(dev) => icebow_link::device_reach(&reach, dev),
                            None => reach,
                        };
                        if !reach.is_empty() && last_sent_reach.as_ref() != Some(&reach) {
                            last_sent_reach = Some(reach.clone());
                            self.client.send(&Frame::Reach { reach }).await?;
                        }
                    }
                }
                changed = async {
                    match reach_watch.as_mut() {
                        Some(rx) => rx.changed().await,
                        None => std::future::pending().await,
                    }
                }, if reach_watch.is_some() => {
                    match changed {
                        Ok(()) => {
                            let reach = reach_watch.as_ref().map(|rx| rx.borrow().clone()).unwrap_or_default();
                            let reach = match &device {
                                Some(dev) => icebow_link::device_reach(&reach, dev),
                                None => reach,
                            };
                            if !reach.is_empty() && last_sent_reach.as_ref() != Some(&reach) {
                                last_sent_reach = Some(reach.clone());
                                self.client.send(&Frame::Reach { reach }).await?;
                            }
                        }
                        Err(_) => {
                            reach_watch = None;
                        }
                    }
                }
                answered = in_flight.join_next(), if !in_flight.is_empty() => {
                    match answered {
                        Some(Ok((id, answered))) => {
                            in_flight_ids.retain(|_, req_id| *req_id != id);
                            let answer = answered.map(|(value, follow)| {
                                if let Some(terminal) = follow {
                                    let _ = self.follow(terminal);
                                }
                                value
                            });
                            self.answered(id, answer).await?;
                        }
                        Some(Err(err)) => {
                            if let Some(id) = in_flight_ids.remove(&err.id()) {
                                let stopped = anyhow!("The host stopped while handling that request.");
                                self.answered(id, Err(stopped)).await?;
                            }
                        }
                        None => {}
                    }
                }
                incoming = Self::next(&mut self.read, &mut self.chunk, &mut self.reader) => match incoming? {
                    Incoming::Closed => return Ok(()),
                    Incoming::Asked { id, call } => {
                        self.check_access()?;
                        if self.is_agent_peer()
                            && let Some(why) =
                                permit::check_agent_peer(&self.host, self.agent_session.as_ref(), self.peer_pid, &call)
                        {
                            self.answered(id, Err(anyhow!(why))).await?;
                            continue;
                        }
                        if is_slow(&call) {
                            if in_flight.len() >= MAX_IN_FLIGHT {
                                let refused = anyhow!("Too many requests in flight; try again shortly.");
                                self.answered(id, Err(refused)).await?;
                            } else if let Some(input) = screen_input(&call) {
                                // Enqueue screen input synchronously before reading the next frame
                                // so back-to-back calls (e.g. Type then Press(Return)) never race.
                                let screen = self.screen();
                                if screen == Screen::Own {
                                    let refused = anyhow!(
                                        "A computer\u{2019}s screen is shown to a device elsewhere, not to the computer itself."
                                    );
                                    self.answered(id, Err(refused)).await?;
                                } else {
                                    match &input {
                                        ScreenInput::Pointer { phase: icebow_proto::PointerPhase::Down, .. } => {
                                            self.pointer_held = true;
                                        }
                                        ScreenInput::Pointer { phase: icebow_proto::PointerPhase::Up, .. }
                                        | ScreenInput::ReleasePointers => {
                                            self.pointer_held = false;
                                        }
                                        _ => {}
                                    }
                                    self.host.note_screen(self.device.as_ref());
                                    let answers = matches!(
                                        input,
                                        ScreenInput::GivePassword { .. } | ScreenInput::CancelPrompt { .. }
                                    );
                                    let host = self.host.clone();
                                    let done = screen::enqueue_input(input);
                                    let handle = in_flight.spawn(async move {
                                        let outcome = match done.await {
                                            Ok(Ok(())) => {
                                                if answers {
                                                    host.note_prompt_answered();
                                                }
                                                Ok((Value::Null, None))
                                            }
                                            Ok(Err(why)) => Err(why),
                                            Err(_) => Err(anyhow::anyhow!("Screen input worker stopped.")),
                                        };
                                        (id, outcome)
                                    });
                                    in_flight_ids.insert(handle.id(), id);
                                }
                            } else {
                                let (host, terminals, device, errands, screen) = (
                                    self.host.clone(),
                                    self.terminals.clone(),
                                    self.device.clone(),
                                    self.errands.clone(),
                                    self.screen(),
                                );
                                let (agent_peer, ui_client) = (self.is_agent_peer(), self.client.follows_sessions());
                                let handle = in_flight.spawn(async move {
                                    (id, Self::answer_async(host, terminals, device, errands, screen, agent_peer, ui_client, *call).await)
                                });
                                in_flight_ids.insert(handle.id(), id);
                            }
                        } else {
                            let answer = self.answer(*call).await;
                            self.answered(id, answer).await?;
                        }
                    }
                    Incoming::Unknown { id } => {
                        let unknown = anyhow!("This host does not know that request. It may need updating.");
                        self.answered(id, Err(unknown)).await?;
                    }
                    Incoming::Hello(_) | Incoming::Other => {}
                },
                output = self.following.next() => {
                    if let Some(output) = output {
                        self.client.send(&output).await?;
                    }
                }
                listed = listing.recv(), if listing_open => match listed {
                    Ok(terminals) => self.listed(terminals).await?,
                    Err(RecvError::Lagged(_)) => self.listed(self.terminals.list()).await?,
                    Err(RecvError::Closed) => listing_open = false,
                },
                change = changes.recv() => match change {
                    Ok(change) => self.client.pass_on(&change, self.screen()).await?,
                    Err(RecvError::Lagged(_)) => {
                        self.check_access()?;
                        self.client.catch_up(self.screen()).await?;
                    }
                    Err(RecvError::Closed) => return Ok(()),
                },
            }
        }
    }

    fn is_plugin_peer(&self) -> bool {
        self.peer_pid.is_some_and(|pid| self.host.is_plugin_peer_pid(pid))
    }

    fn is_agent_peer(&self) -> bool {
        self.agent_peer || self.peer_pid.is_some_and(|pid| self.host.is_agent_peer_pid(pid))
    }

    /// The number of the app that this connection is, which neither an agent nor a plugin can be.
    fn dictating_app(&self) -> Result<u64> {
        self.client.app().context("Only an Icebow app can dictate.")
    }

    fn check_access(&self) -> Result<()> {
        if self.is_plugin_peer() {
            bail!("Plugin subprocesses cannot access the host control socket.")
        }
        if self.device.as_ref().is_some_and(|device| !self.host.trusts(device)) {
            bail!("This device was removed from the host.")
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn answer_async(
        host: Arc<Host>,
        terminals: Arc<Terminals>,
        device: Option<DeviceId>,
        errands: Option<Arc<Errands>>,
        screen: Screen,
        agent_peer: bool,
        ui_client: bool,
        call: Call,
    ) -> Result<(Value, Option<TerminalId>)> {
        let errands_only = || match &errands {
            Some(errands) => Ok(errands.clone()),
            None => bail!("An agent passes work to another session from the machine its host is on."),
        };
        let on_screen = |act: Act| async move {
            if screen == Screen::Own {
                bail!("A computer\u{2019}s screen is shown to a device elsewhere, not to the computer itself.")
            }
            match screen::act(act).await? {
                LookOutcome::Picture(picture) => Ok(json!({ "picture": picture })),
                LookOutcome::Unchanged { clipboard_seq } => {
                    Ok(json!({ "unchanged": true, "clipboard_seq": clipboard_seq }))
                }
            }
        };
        let value = match call {
            Call::OpenTerminal { session, projects, size, tag } => {
                let folder = host.shell_folder(session.as_ref(), &projects)?;
                let opened = tokio::task::spawn_blocking({
                    let terminals = terminals.clone();
                    move || terminals.open(&folder, session, size)
                })
                .await??;
                terminals.opened_from(&opened.id, device.as_ref())?;
                let id = opened.id.clone();
                return Ok((json!({ "terminal": opened, "tag": tag }), Some(id)));
            }
            Call::Run { session, command, size, tag } => {
                let opened = host.run(&session, &command, size, screen).await?;
                terminals.opened_from(&opened.id, device.as_ref())?;
                let id = opened.id.clone();
                return Ok((json!({ "terminal": opened, "tag": tag }), Some(id)));
            }
            Call::SignIn { agent, way, size, tag } => {
                let opened = host.sign_in(&agent, &way, size).await?;
                terminals.opened_from(&opened.id, device.as_ref())?;
                let id = opened.id.clone();
                return Ok((json!({ "terminal": opened, "tag": tag }), Some(id)));
            }
            Call::Need { session, permission, why, wait } => {
                errands_only()?;
                Ok(json!({ "told": permit::need(&host, &session, &permission, &why, wait).await? }))
            }
            Call::NeedUnlocked { session, why, wait } => {
                errands_only()?;
                Ok(json!({ "told": host.need_unlocked(&session, &why, wait).await? }))
            }
            Call::Permissions {} => Ok(json!({ "permissions": permissions::stand(host.program()).await })),
            Call::Allow { permission } => {
                if screen == Screen::Elsewhere {
                    bail!("What the system allows is asked for on the host's own screen.")
                }
                permissions::ask(permission).await?;
                Ok(json!({ "permissions": permissions::stand(host.program()).await }))
            }
            Call::Errand {
                session,
                computer,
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
            } => {
                let errands = errands_only()?;
                host.reject_if_read_only_role(&session, "start_session")?;
                let asked = Asked {
                    computer,
                    capability,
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
                    text,
                };
                let changes = host.listen();
                let errand = errands.ask(&host, &session, asked)?;
                let (standing, interrupted) =
                    errands.standing(&errand, wait, Some(changes), |sid| host.has_pending_user_steer(sid)).await?;
                let mut answer = json!({ "errand": standing });
                if interrupted {
                    answer["interrupted_by_user"] = json!(true);
                }
                Ok(answer)
            }
            Call::Survey { computer } => {
                errands_only()?;
                Ok(json!({ "computers": errand::survey(&host, computer.as_deref()).await? }))
            }
            Call::ListAgents { computer, agent, refresh } => {
                errands_only()?;
                Ok(errand::list_agents(&host, &computer, agent.as_deref(), refresh).await?)
            }
            Call::ListSchedules { computer, id } => {
                errands_only()?;
                Ok(json!({ "told": errand::schedules::list(&host, &computer, id.as_deref()).await? }))
            }
            Call::PastSessions { session, look } => {
                if errands.is_none() {
                    bail!("Only an agent on this computer looks back at its sessions.")
                }
                host.past(session, look).await
            }
            Call::ActOnSchedule { session, computer, act, wait } => {
                errands_only()?;
                host.reject_if_read_only_role(&session, "manage_schedule")?;
                Ok(json!({ "told": errand::schedules::act(&host, &session, &computer, act, wait).await? }))
            }
            Call::MoveMember { session, member, computer, agent, now, left_out, wait } => {
                errands_only()?;
                host.reject_if_read_only_role(&session, "move_session")?;
                let asked = errand::moving::Asked { computer, agent, now, left_out };
                Ok(json!({ "told": errand::moving::move_member(&host, &session, &member, asked, wait).await? }))
            }
            Call::ReadSettings { session, computer, device, about } => {
                errands_only()?;
                let told = errand::settings::read(&host, &session, &computer, &device, &about).await?;
                Ok(json!({ "told": told }))
            }
            Call::ChangeSettings { session, computer, device, changes, why, wait } => {
                errands_only()?;
                host.reject_if_read_only_role(&session, "settings")?;
                let asked = errand::settings::Asked { computer, device, changes, why };
                Ok(json!({ "told": errand::settings::change(&host, &session, asked, wait).await? }))
            }
            Call::PluginCardAction { session, plugin, card_id, action_id, .. } if plugin == icebow_proto::ICEBOW => {
                errand::settings::press(&host, &session, &card_id, &action_id).await?;
                Ok(Value::Null)
            }
            Call::AwaitErrand { errand, wait } => {
                let changes = host.listen();
                let (standing, interrupted) = errands_only()?
                    .standing(&errand, wait, Some(changes), |sid| host.has_pending_user_steer(sid))
                    .await?;
                let mut answer = json!({ "errand": standing });
                if interrupted {
                    answer["interrupted_by_user"] = json!(true);
                }
                Ok(answer)
            }
            Call::RunOnComputer {
                session,
                computer,
                command,
                summary,
                folder,
                shell,
                sync,
                artifacts,
                timeout_secs,
                wait,
            } => {
                let errands = errands_only()?;
                host.reject_if_read_only_role(&session, "run_on_computer")?;
                let asked = AskedJob { computer, command, summary, folder, shell, sync, artifacts, timeout_secs };
                let job = errands.ask_job(&host, &session, asked)?;
                let (standing, interrupted) = errands.job_standing(&job, wait, Some(&session), Some(&host)).await?;
                let mut answer = json!({ "remote_job": standing });
                if interrupted {
                    answer["interrupted_by_user"] = json!(true);
                }
                Ok(answer)
            }
            Call::AwaitRemoteJob { job, wait, session } => {
                let (standing, interrupted) =
                    errands_only()?.job_standing(&job, wait, session.as_ref(), Some(&host)).await?;
                let mut answer = json!({ "remote_job": standing });
                if interrupted {
                    answer["interrupted_by_user"] = json!(true);
                }
                Ok(answer)
            }
            Call::StopRemoteJob { job, session } => {
                if let Some(ref s) = session {
                    host.reject_if_read_only_role(s, "remote_job")?;
                }
                Ok(json!({ "remote_job": errands_only()?.stop_job(&job, session.as_ref()).await? }))
            }
            Call::Claim { session, what, why, wait } => {
                let asking = errands_only()?.asking(&session);
                Ok(json!({ "told": host.claim(&session, &what, &why, wait, &asking).await? }))
            }
            Call::Look { display, view, width, since, quality } => {
                if screen != Screen::Own {
                    host.note_screen(device.as_ref());
                }
                on_screen(Act::Look { display, view, width, since, quality }).await
            }
            Call::ClipboardGet {} => {
                if screen == Screen::Own {
                    bail!(
                        "A computer\u{2019}s clipboard is shared with a device elsewhere, not with the computer itself."
                    )
                }
                host.note_screen(device.as_ref());
                let clipboard = screen::clipboard_get().await?;
                Ok(json!({ "clipboard": clipboard }))
            }
            call @ Call::PreviewCommand { .. } => {
                errands_only()?;
                host.answer_on(call, device.as_ref(), screen).await
            }
            Call::Consult(req) => host.consult_on(req, device.as_ref(), screen, agent_peer).await,
            call @ (Call::TeamRead { .. }
            | Call::BoardPost { .. }
            | Call::BoardTask { .. }
            | Call::TeamDeliverRemote { .. }
            | Call::TeamRemoteSync { .. }
            | Call::TeamRegisterRemote { .. }) => {
                host.answer_team_on(call, device.as_ref(), agent_peer, ui_client).await
            }
            call => host.answer_on_with_origin(call, device.as_ref(), screen, agent_peer).await,
        }?;
        Ok((value, None))
    }

    async fn answer(&mut self, call: Call) -> Result<Value> {
        match call {
            Call::Subscribe { cursor } => {
                self.shows_previews();
                let seq = self.client.follow_sessions(cursor).await?;
                self.host.in_front();
                Ok(json!({ "seq": seq }))
            }
            Call::SubscribeLight { session } => {
                self.shows_previews();
                Ok(json!({ "seq": self.client.follow_few_sessions(session).await? }))
            }
            Call::AppOpened {} => {
                if !self.is_agent_peer() && !self.is_plugin_peer() {
                    self.client.is_app(|plays| self.host.app_opened(self.device.clone(), plays));
                }
                Ok(Value::Null)
            }
            Call::AppAnswer { request, settings, error } => {
                let answered =
                    self.client.app().is_some_and(|app| self.host.app_answered(app, &request, settings, error));
                Ok(json!({ "accepted": answered }))
            }
            Call::AudioHeard { play, state, error } => {
                let heard = self.client.app().is_some_and(|app| self.host.app_played(app, &play, state, &error));
                Ok(json!({ "accepted": heard }))
            }
            Call::StartSpeech { dictation, plugin, recognizer, language } => {
                self.host.app_dictates(self.dictating_app()?, SpeechAsk { dictation, plugin, recognizer, language });
                Ok(Value::Null)
            }
            Call::SpeechSound { dictation, data } => {
                let goes_on = self.host.app_said(self.dictating_app()?, &dictation, SpeechGiven::Sound(data));
                Ok(json!({ "accepted": goes_on }))
            }
            Call::FinishSpeech { dictation } => {
                let goes_on = self.host.app_said(self.dictating_app()?, &dictation, SpeechGiven::Finish);
                Ok(json!({ "accepted": goes_on }))
            }
            Call::CancelSpeech { dictation } => {
                self.host.app_unsaid(self.dictating_app()?, &dictation);
                Ok(Value::Null)
            }
            Call::PreviewStatus { open, .. } => {
                self.host.set_preview_open(&mut self.preview_open, open);
                Ok(Value::Null)
            }
            Call::Watch { session, cursor } => {
                self.host.look_handed(&session);
                Ok(json!({ "seq": self.client.watch(session, cursor).await? }))
            }
            Call::Unwatch { session } => {
                self.client.unwatch(&session);
                Ok(Value::Null)
            }
            call @ (Call::Draw { .. }
            | Call::Busy { .. }
            | Call::CanvasOpen { .. }
            | Call::CanvasUpdate { .. }
            | Call::CanvasRead { .. }) => {
                self.errands()?;
                self.host.answer_on(call, self.device.as_ref(), self.screen()).await
            }
            Call::ReleaseClaim { session, what } => {
                self.errands()?;
                Ok(json!({ "told": self.host.release_claim(&session, what.as_deref())? }))
            }
            Call::PeerOverview {} => {
                self.host.look_for_agents();
                Ok(json!({ "described": errand::here_described(&self.host) }))
            }
            Call::Terminals {} => Ok(json!({ "terminals": self.terminals.list() })),
            Call::ReadTerminal { session, terminal, tail_lines } => {
                if let Some(ref s) = session {
                    self.host.reject_if_read_only_role(s, "read_terminal")?;
                }
                let told = self.terminals.read(session.as_ref(), terminal.as_ref(), tail_lines)?;
                Ok(json!({ "told": told }))
            }
            Call::AttachTerminal { terminal } => {
                self.follow(terminal)?;
                Ok(Value::Null)
            }
            Call::DetachTerminal { terminal } => {
                self.following.stop(&terminal);
                Ok(Value::Null)
            }
            Call::Input { terminal, data } => {
                self.terminals.input(&terminal, &data.0, self.device.as_ref()).map(|()| Value::Null)
            }
            Call::Resize { terminal, size } => self.terminals.resize(&terminal, size).map(|()| Value::Null),
            Call::CloseTerminal { terminal } => {
                self.following.stop(&terminal);
                self.terminals.close(&terminal).map(|()| Value::Null)
            }
            Call::RexWatch {
                host,
                session,
                block,
                blocks,
                lines,
                vt_only,
                cols,
                rows,
                update_viewport,
                force_refresh,
            } => {
                let viewport = cols.zip(rows).filter(|&(c, r)| c > 0 && r > 0);
                match (host, session) {
                    (Some(rex_host), Some(session)) if !session.trim().is_empty() => {
                        if update_viewport {
                            let key = self.host.rex_watch_key(&rex_host, &session, block.as_deref());
                            self.rex.update_viewport(&key, viewport);
                        } else {
                            self.rex.watch(
                                self.host.clone(),
                                rex_host,
                                session,
                                block,
                                blocks,
                                lines,
                                vt_only,
                                viewport,
                                force_refresh,
                            );
                        }
                    }
                    _ => {
                        if !update_viewport {
                            self.rex.stop();
                        }
                    }
                }
                Ok(Value::Null)
            }
            Call::RexWrite { host, session, block, data } => {
                self.host.rex_write_raw(&host, &session, &block, &data.0).map(|()| Value::Null)
            }
            Call::RexResize { host, session, block, cols, rows } => {
                let key = self.host.rex_watch_key(&host, &session, Some(&block));
                let watcher_id = self.rex.watcher_id_for(&key);
                self.host.rex_resize(&host, &session, &block, cols, rows, watcher_id).map(|()| Value::Null)
            }
            call => self.host.answer_on(call, self.device.as_ref(), self.screen()).await,
        }
    }

    /// Notes that what the client shows can have a preview in it.
    fn shows_previews(&mut self) {
        if !self.ui_registered {
            self.ui_registered = true;
            self.host.preview_ui_connected();
        }
    }

    /// Follows terminal `id`: its output, and what its programs copy for this connection's device.
    fn follow(&mut self, id: TerminalId) -> Result<()> {
        self.following.follow(self.terminals.clone(), id, self.device.clone())
    }

    async fn listed(&mut self, terminals: Vec<Shell>) -> Result<()> {
        self.following.forget_closed(&terminals);
        self.client.send(&Frame::Terminals { terminals }).await
    }

    fn screen(&self) -> Screen {
        if self.device.is_some() || self.is_plugin_peer() || self.is_agent_peer() {
            Screen::Elsewhere
        } else {
            Screen::Own
        }
    }

    fn errands(&self) -> Result<Arc<Errands>> {
        match &self.errands {
            Some(errands) => Ok(errands.clone()),
            None => bail!("An agent passes work to another session from the machine its host is on."),
        }
    }
}

#[cfg(test)]
mod tests;
