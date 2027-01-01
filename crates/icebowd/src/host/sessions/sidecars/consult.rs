//! Asking a sidecar on this computer, begun for it or asked again, and waiting for its reply.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    AGENT_AUTO, Branching, ConsultSidecar, Event, HandedFile, Item, OptionKind, Project, ProjectId, Saying, SessionId,
    SessionSidecar, SessionState, SidecarAccess, match_option_choice,
};
use serde_json::{Value, json};

use super::{super::Sessions, MAX_SIDECAR_INJECT_CHARS, bindings::Awaited, truncate_chars};
use crate::{
    agent::{self, LONGEST_WAIT},
    attached, files,
    host::shared::{Change, Screen},
    store::{Kept, Taken},
};

type ConsultWaitSlot = Arc<std::sync::Mutex<Option<std::result::Result<(SessionId, u64), ()>>>>;

impl Sessions {
    pub(super) fn begin_draft_parent(
        &self,
        title: &str,
        projects: &[ProjectId],
        choice: &str,
        branching: Option<Branching>,
    ) -> Result<SessionId> {
        let agent = self.setup.taking_by(choice).map(|(name, _)| name).unwrap_or_default();
        let mut store = self.store();
        let known = store.projects()?;
        let chosen: Vec<Project> = projects
            .iter()
            .map(|id| {
                known
                    .iter()
                    .find(|project| project.id == *id)
                    .cloned()
                    .context("That project is no longer on this host.")
            })
            .collect::<Result<_>>()?;
        let titled = attached::titled(title);
        let started = store.begin_draft(
            &titled,
            "Ready \u{2014} working in the right pane",
            &chosen,
            Taken { agent: &agent, choice, hops: 0 },
        )?;
        let Event::Session { session, .. } = &started else { bail!("a new draft session is a session") };
        let id = session.id.clone();
        drop(store);
        self.tell(Change::Shell(started));
        if let Some(branching) = branching
            && !matches!(branching, Branching::Here)
        {
            let has_repo = self.store().places(&id)?.into_iter().any(|place| files::is_repository(&place.path));
            if has_repo {
                self.work_apart(&id, &branching)?;
            }
        }
        Ok(id)
    }

    fn update_sidecar_options(&self, child: &SessionId, model: Option<String>, effort: Option<String>) {
        let Ok(Some(mut summary)) = self.store().summary(child) else { return };
        let Some(ref mut meta) = summary.role else { return };
        let mut changed = false;
        if let Some(model) = model
            && meta.model.as_deref() != Some(model.as_str())
        {
            meta.model = Some(model);
            changed = true;
        }
        if let Some(effort) = effort
            && meta.effort.as_deref() != Some(effort.as_str())
        {
            meta.effort = Some(effort);
            changed = true;
        }
        if !changed {
            return;
        }
        if let Ok(event) = self.store().set_sidecar_meta(child, meta) {
            self.tell(Change::Shell(event));
        }
    }

    fn apply_sidecar_options(
        &self,
        child: &SessionId,
        agent_name: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<()> {
        let options = self.setup.options_of(agent_name);
        if options.is_empty() {
            return Ok(());
        }
        let current_prefs = self.store().preferred(child)?;
        for (option, wanted) in [
            (options.iter().find(|o| o.kind() == Some(OptionKind::Model)), model),
            (options.iter().find(|o| o.kind() == Some(OptionKind::Effort)), effort),
        ] {
            let Some(opt) = option else { continue };
            let Some(raw) = wanted.map(str::trim).filter(|w| !w.is_empty()) else { continue };
            let prev = current_prefs.iter().find(|c| c.id == opt.id).map(|c| c.value.as_str());
            if let Some(choice) = match_option_choice(opt, raw)
                && prev != Some(choice.value.as_str())
            {
                self.setup.offered(agent_name, &opt.id, &choice.value)?;
                if let Some(event) = self.store().prefer(child, &opt.id, Some(&choice.value))? {
                    self.tell(Change::Shell(event));
                }
            }
        }
        Ok(())
    }

    fn matching_local_projects_for_repos(&self, remote_repos: &[String]) -> Vec<Kept> {
        if remote_repos.is_empty() {
            return Vec::new();
        }
        let Ok(projects) = self.store().projects() else { return Vec::new() };
        let mut matched: Vec<Kept> = Vec::new();
        for want in remote_repos {
            if let Some(project) = projects
                .iter()
                .find(|p| p.canonical_repo_key().as_deref().is_some_and(|k| k.eq_ignore_ascii_case(want)))
                && !matched.iter().any(|existing| existing.path == Path::new(&project.path))
            {
                matched.push(Kept {
                    position: matched.len() as u32,
                    name: project.name.clone(),
                    path: PathBuf::from(&project.path),
                    before: String::new(),
                    after: None,
                    shown: None,
                    files: 0,
                });
            }
        }
        matched
    }

    /// The session `req` asks beside, and its sidecar when that is still at an earlier question: what
    /// is asked then is said to it as to any session at work, which hears it in its turn or once the
    /// turn ends. Whoever waits for the reply is not given one, as it would hear the earlier answer.
    fn answering_sidecar(
        self: &Arc<Self>,
        req: &ConsultSidecar,
        agent_id: &str,
        agent_name: &str,
    ) -> Result<Option<(SessionId, SessionId)>> {
        let Some(parent) = req.session.as_ref().filter(|_| !req.reset && req.wait_seconds.is_none()) else {
            return Ok(None);
        };
        let Some((child, _)) = self.bound_sidecar(parent, agent_id, agent_name)? else { return Ok(None) };
        let state = self.store().summary(&child)?.map(|summary| summary.state);
        let answering = matches!(state, Some(SessionState::Running | SessionState::Waiting));
        Ok(answering.then(|| (parent.clone(), child)))
    }

    /// Invokes a `@provider` sidecar bound to `(parent, agent_id)`, creating a draft parent when
    /// invoked from a blank New Session composer.
    pub(in crate::host) fn consult_sidecar(self: &Arc<Self>, req: &ConsultSidecar, screen: Screen) -> Result<Value> {
        self.consult_sidecar_inner(req, screen, None)
    }

    fn consult_sidecar_inner(
        self: &Arc<Self>,
        req: &ConsultSidecar,
        screen: Screen,
        wait_slot: Option<&ConsultWaitSlot>,
    ) -> Result<Value> {
        let (offer, handle) = self.resolve_enabled_provider(&req.agent)?;
        if req.from_agent
            && !self.check_consult_access(&offer.id, &offer.name, offer.team_access, req.approved_by_person)?
        {
            bail!("{} asks for your approval in Teams and cannot be consulted unattended.", offer.name);
        }
        let choice = self.setup.pin(Some(&offer.id))?;
        let Some((agent_name, _)) = self.setup.taking_by(&choice) else {
            bail!("Provider `{}` is not available on this computer.", offer.name);
        };

        let resolve_option_name = |kind: OptionKind, wanted: Option<&str>| {
            wanted.map(str::trim).filter(|v| !v.is_empty()).map(|wanted| {
                offer
                    .options
                    .iter()
                    .find(|o| o.kind() == Some(kind))
                    .and_then(|opt| match_option_choice(opt, wanted))
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| wanted.to_owned())
            })
        };
        let resolved_model_name = resolve_option_name(OptionKind::Model, req.model.as_deref());
        let resolved_effort_name = resolve_option_name(OptionKind::Effort, req.effort.as_deref());
        let invoked = |parent: &SessionId, child: &SessionId, access: SidecarAccess, turn: Option<u64>| {
            let mut body = json!({
                "parent": parent.0,
                "child": child.0,
                "agent": offer.id,
                "handle": handle.handle,
                "name": agent_name,
                "model": resolved_model_name,
                "effort": resolved_effort_name,
                "access": access.as_str(),
            });
            if let Some(turn) = turn {
                body["turn"] = json!(turn);
            }
            json!({ "sidecar_invoked": body })
        };
        if let Some((parent, child)) = self.answering_sidecar(req, &offer.id, &agent_name)? {
            self.apply_sidecar_access_in_place(&child, req.access)?;
            self.apply_sidecar_options(&child, &agent_name, req.model.as_deref(), req.effort.as_deref())?;
            let said = Saying {
                text: req.text.clone(),
                session: Some(child.clone()),
                files: req.files.clone(),
                host_files: req.host_files.clone(),
                ..Saying::default()
            };
            self.send(&said, screen)?;
            if resolved_model_name.is_some() || resolved_effort_name.is_some() {
                self.update_sidecar_options(&child, resolved_model_name.clone(), resolved_effort_name.clone());
            }
            return Ok(invoked(&parent, &child, req.access, None));
        }

        let mut files = attached::taken(self.shared.home(), &req.files, screen == Screen::Own)?;
        if !req.host_files.is_empty() {
            files.extend(attached::taken_host(self.shared.home(), &req.host_files)?);
        }
        let user_text = req.text.trim();
        if user_text.is_empty() && files.is_empty() {
            bail!("Say what you want to ask @{}.", handle.handle);
        }
        let prompt = if !user_text.is_empty() {
            user_text.to_owned()
        } else {
            format!("Inspect the attached files for @{}.", handle.handle)
        };

        let kept: Vec<HandedFile> =
            files.iter().filter_map(|file| attached::listed_file(self.shared.home(), file)).collect();
        let names: Vec<String> =
            files.iter().filter_map(|file| Some(file.file_name()?.to_string_lossy().into_owned())).collect();

        let mut missed = req.remote_missed.clone();
        let (parent, effective_access, child, of, telling) = if let Some(remote_parent) = req.remote_parent.clone() {
            let existing = req.remote_child.as_ref().and_then(|id| {
                let summary = self.store().summary(id).ok().flatten()?;
                (!summary.archived && !summary.settled && summary.agent == agent_name).then(|| {
                    let current_access = summary.role.as_ref().map_or(req.access, |r| r.access);
                    (id.clone(), current_access)
                })
            });
            if req.remote_child.is_some() && existing.is_none() {
                return Ok(json!({ "stale_remote_child": true }));
            }
            let remote_ctx = req.remote_context.as_deref().map(str::trim).filter(|s| !s.is_empty());
            if let Some((child_id, existing_access)) = existing {
                let said = Item::Said {
                    delivery: None,
                    text: prompt.clone(),
                    about: Vec::new(),
                    from: None,
                    files: kept.clone(),
                };
                // Begun first: one that is still going takes no turn, and keeps its access and files.
                let of = self.again(&child_id, said, 0, None, false)?;
                let mut ready = || {
                    if existing_access != req.access {
                        self.apply_sidecar_access_in_place(&child_id, req.access)?;
                    }
                    let (places, mirror_notes, unpacked) =
                        self.apply_remote_mirrors(&remote_parent, Some(&child_id), &req.remote_mirrors);
                    missed.extend(unpacked);
                    if let Some(event) = self.store().add_session_places(&child_id, &places)? {
                        self.tell(Change::Shell(event));
                    }
                    let notes = (!mirror_notes.is_empty()).then(|| mirror_notes.join("\n"));
                    let context: Vec<String> = notes.into_iter().chain(remote_ctx.map(str::to_owned)).collect();
                    self.telling(&child_id, &context.join("\n\n"), &prompt)
                };
                let telling = ready().map_err(|why| self.not_asked(&child_id, why))?;
                (remote_parent, req.access, child_id, Some(of), telling)
            } else {
                let access = req.access;
                let (mut places, mirror_notes, unpacked) =
                    self.apply_remote_mirrors(&remote_parent, None, &req.remote_mirrors);
                missed.extend(unpacked);
                if places.is_empty() {
                    places = self.matching_local_projects_for_repos(&req.remote_repos);
                }
                let sidecar_meta = SessionSidecar {
                    agent_id: offer.id.clone(),
                    handle: handle.handle.clone(),
                    label: offer.name.clone(),
                    parent: remote_parent.clone(),
                    parent_host: req.remote_parent_host.clone(),
                    access,
                    model: resolved_model_name.clone(),
                    effort: resolved_effort_name.clone(),
                };
                let started = self.store().begin_role(
                    &prompt,
                    "Starting",
                    &places,
                    Taken { agent: &agent_name, choice: &choice, hops: 0 },
                    &sidecar_meta,
                )?;
                let Event::Session { session: child_summary, .. } = &started else {
                    bail!("a new sidecar is a session")
                };
                let child_id = child_summary.id.clone();
                let title = format!("{} (@{})", offer.name, handle.handle);
                let named = self.store().name(&child_id, &title)?;
                self.tell(Change::Shell(named.unwrap_or(started)));
                let mut prefix = String::new();
                if let Some(computer) = req.remote_parent_computer.as_deref().filter(|c| !c.is_empty()) {
                    prefix.push_str(&format!("Parent session {} on {computer}.", remote_parent.0));
                }
                if !mirror_notes.is_empty() {
                    if !prefix.is_empty() {
                        prefix.push_str("\n\n");
                    }
                    prefix.push_str(&mirror_notes.join("\n"));
                }
                if let Some(ctx) = remote_ctx {
                    if !prefix.is_empty() {
                        prefix.push_str("\n\n");
                    }
                    prefix.push_str(ctx);
                }
                let telling = self.telling(&child_id, &prefix, &prompt)?;
                (remote_parent, access, child_id, None, telling)
            }
        } else {
            let parent = match &req.session {
                Some(parent) => {
                    let Some(summary) = self.store().summary(parent)? else {
                        bail!("That session is no longer on this host.");
                    };
                    if summary.role.is_some() {
                        bail!("Sidecar sessions cannot consult another sidecar.");
                    }
                    parent.clone()
                }
                None => {
                    let mut projects = req.projects.clone();
                    for folder in &req.folders {
                        projects.push(self.project_at(folder)?);
                    }
                    let (main_choice, _) = self.setup.route_session(req.main_agent.as_deref())?;
                    let main_choice = if main_choice.is_empty() { AGENT_AUTO.to_owned() } else { main_choice };
                    self.begin_draft_parent(&prompt, &projects, &main_choice, req.branching.clone())?
                }
            };

            if req.reset {
                self.reset_sidecar_by_key(&parent, &offer.id)?;
            }

            let folders = self.folders(&parent)?;
            let existing = self.bound_sidecar(&parent, &offer.id, &agent_name)?;
            let (child, of, telling) = if let Some((child_id, existing_access)) = existing {
                let said = Item::Said {
                    delivery: None,
                    text: prompt.clone(),
                    about: Vec::new(),
                    from: None,
                    files: kept.clone(),
                };
                let of = self.again(&child_id, said, 0, None, false)?;
                let ready = || {
                    if existing_access != req.access {
                        self.apply_sidecar_access_in_place(&child_id, req.access)?;
                    }
                    self.tell_followup(&child_id, Some(req.context_mode), &prompt)
                };
                let telling = ready().map_err(|why| self.not_asked(&child_id, why))?;
                (child_id, Some(of), telling)
            } else {
                let places = self.store().places(&parent)?;
                let (context, initial_seen_seq, initial_diff_hash) =
                    self.build_sidecar_context_pack(&parent, req.context_mode, &folders, false);
                let sidecar_meta = SessionSidecar {
                    agent_id: offer.id.clone(),
                    handle: handle.handle.clone(),
                    label: offer.name.clone(),
                    parent: parent.clone(),
                    parent_host: None,
                    access: req.access,
                    model: resolved_model_name.clone(),
                    effort: resolved_effort_name.clone(),
                };
                let started = self.store().begin_role(
                    &prompt,
                    "Starting",
                    &places,
                    Taken { agent: &agent_name, choice: &choice, hops: 0 },
                    &sidecar_meta,
                )?;
                let Event::Session { session: child_summary, .. } = &started else {
                    bail!("a new sidecar is a session")
                };
                let child_id = child_summary.id.clone();
                self.retire_replaced_binding(&parent, &offer.id, Some(&child_id), None);
                Self::bind_sidecar_child(
                    &self.shared,
                    &parent,
                    &offer.id,
                    &child_id,
                    req.context_mode,
                    initial_seen_seq,
                    &initial_diff_hash,
                )?;
                let title = format!("{} (@{})", offer.name, handle.handle);
                let named = self.store().name(&child_id, &title)?;
                self.tell(Change::Shell(named.unwrap_or(started)));

                let card = Item::Role {
                    handle: handle.handle.clone(),
                    label: offer.name.clone(),
                    agent: agent_name.clone(),
                    child: child_id.clone(),
                    asked: prompt.clone(),
                    host: None,
                    computer: None,
                };
                if let Some((timed, event)) = self.store().append_any(&parent, &card)? {
                    self.tell(Change::Item { session: parent.clone(), timed });
                    self.tell(Change::Shell(event));
                }

                let telling = self.telling(&child_id, &context, &prompt)?;
                (child_id, None, telling)
            };
            (parent, req.access, child, of, telling)
        };

        let fail_back = |why: anyhow::Error| self.not_asked(&child, why);
        self.apply_sidecar_options(&child, &agent_name, req.model.as_deref(), req.effort.as_deref())
            .map_err(fail_back)?;
        if resolved_model_name.is_some() || resolved_effort_name.is_some() {
            self.update_sidecar_options(&child, resolved_model_name.clone(), resolved_effort_name.clone());
        }
        let attached = self.store().attach(&child, &kept);
        if let Some(event) = attached.map_err(fail_back)? {
            self.tell(Change::Shell(event));
        }
        if !names.is_empty() {
            self.moment(&child, &format!("Attached {}", attached::listed(&names)));
        }
        if agent::is_command(&prompt) {
            for one in &missed {
                self.moment(&child, &files::bundle::shown_missed(one));
            }
        }
        let (turn_of, ask) = self.turn_of_our_own(&child, &telling.asked, files, of).map_err(fail_back)?;
        let reports = req.report && req.remote_parent.is_none();
        let mut caller_cancelled = false;
        if reports {
            let wait_in_flight = match wait_slot {
                Some(slot) => {
                    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                    if matches!(*guard, Some(Err(()))) {
                        caller_cancelled = true;
                        false
                    } else {
                        let _ = self.arm_local_sidecar_return(&parent, &offer.id, &child, turn_of, true);
                        *guard = Some(Ok((child.clone(), turn_of)));
                        true
                    }
                }
                None => req.wait_seconds.is_some(),
            };
            if wait_slot.is_none() || caller_cancelled {
                let _ = self.arm_local_sidecar_return(&parent, &offer.id, &child, turn_of, wait_in_flight);
            }
        } else if req.remote_parent.is_none() {
            self.keep_turn_private(&parent, &offer.id, &child, turn_of);
        }
        if let Err(why) = self.hand(&child, turn_of, ask, None) {
            if reports {
                if let Some(slot) = wait_slot {
                    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Err(()));
                }
                self.disarm_local_sidecar_return(&parent, &offer.id, &child, turn_of);
            }
            return Err(fail_back(why));
        }
        self.commit_telling(&telling);
        if caller_cancelled {
            self.finish_consult_wait(&child, turn_of, false);
        }

        Ok(invoked(&parent, &child, effective_access, Some(turn_of)))
    }

    /// Ends the turn that `child` began and was not asked, for `why`.
    fn not_asked(&self, child: &SessionId, why: anyhow::Error) -> anyhow::Error {
        let _ = self.asking.end(child, SessionState::Stopped, &why.to_string());
        why
    }

    /// Invokes a provider sidecar and awaits its turn completion up to `wait_secs` (backing MCP
    /// `consult`), while streaming live updates into Right Stage.
    pub(super) async fn consult_sidecar_wait(
        self: &Arc<Self>,
        req: &ConsultSidecar,
        screen: Screen,
        wait_secs: u64,
    ) -> Result<Value> {
        struct WaitDrop<F: FnOnce()>(Option<F>);
        impl<F: FnOnce()> Drop for WaitDrop<F> {
            fn drop(&mut self) {
                if let Some(f) = self.0.take() {
                    f();
                }
            }
        }
        let waiting_local = req.report && req.remote_parent.is_none();
        let wait_slot: Option<ConsultWaitSlot> = waiting_local.then(|| Arc::new(std::sync::Mutex::new(None)));
        let mut wait_drop = wait_slot.as_ref().map(|slot| {
            let slot_drop = Arc::clone(slot);
            let sessions_drop = Arc::clone(self);
            WaitDrop(Some(move || {
                let prev = slot_drop.lock().unwrap_or_else(|e| e.into_inner()).replace(Err(()));
                if let Some(Ok((child, turn))) = prev {
                    sessions_drop.finish_consult_wait(&child, turn, false);
                }
            }))
        });

        let mut heard = self.shared.listen();
        let sessions_bg = Arc::clone(self);
        let req_owned = req.clone();
        let slot_bg = wait_slot.clone();
        let mut invoked = tokio::task::spawn_blocking(move || {
            sessions_bg.consult_sidecar_inner(&req_owned, screen, slot_bg.as_ref())
        })
        .await??;
        // A forwarded follow-up whose `remote_child` is gone started no thread: hand the signal
        // back so the parent host retries with a full context pack.
        if invoked["stale_remote_child"].as_bool() == Some(true) {
            return Ok(invoked);
        }
        let child_id = invoked["sidecar_invoked"]["child"]
            .as_str()
            .map(|s| SessionId(s.to_owned()))
            .context("consult_sidecar did not return child session id")?;
        let parent_id = invoked["sidecar_invoked"]["parent"].as_str().map(|s| SessionId(s.to_owned()));
        let agent_id = invoked["sidecar_invoked"]["agent"].as_str().unwrap_or(&req.agent).to_owned();
        let handle = invoked["sidecar_invoked"]["handle"]
            .as_str()
            .unwrap_or_else(|| req.agent.trim().trim_start_matches('@'))
            .to_owned();
        let target_turn = invoked["sidecar_invoked"]["turn"]
            .as_u64()
            .unwrap_or_else(|| self.store().summary(&child_id).ok().flatten().map_or(1, |s| s.turns));

        let wait = wait_secs.clamp(0, LONGEST_WAIT);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(wait);
        let mut interrupted_by_user = false;
        let mut final_summary = self.store().summary(&child_id)?;
        loop {
            if let Some(ref summary) = final_summary {
                let done_or_waiting = match summary.state {
                    SessionState::Done => summary.turns >= target_turn,
                    SessionState::Stopped => !summary.recovering(),
                    SessionState::Waiting => true,
                    SessionState::Running => false,
                };
                if done_or_waiting {
                    break;
                }
            }
            if wait == 0 {
                break;
            }
            if parent_id.as_ref().is_some_and(|p| self.store().has_pending_user_steer(p).unwrap_or(false)) {
                interrupted_by_user = true;
                break;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            let fallback = (now + Duration::from_secs(2)).min(deadline);
            tokio::select! {
                () = tokio::time::sleep_until(fallback) => {}
                res = heard.recv() => {
                    match res {
                        Ok(Change::UserSteered { session: of }) if parent_id.as_ref() == Some(&of) => {
                            interrupted_by_user = true;
                            final_summary = self.store().summary(&child_id)?;
                            break;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        _ => {}
                    }
                }
            }
            final_summary = self.store().summary(&child_id)?;
        }

        let summary = final_summary.context("Sidecar session disappeared while consulting.")?;
        let still_pending = Self::sidecar_turn_still_pending(&summary, target_turn);
        let reply = if summary.state == SessionState::Done && summary.turns >= target_turn {
            self.sidecar_turn_reply(&child_id, target_turn, summary.turns)?
                .map(|text| truncate_chars(&text, MAX_SIDECAR_INJECT_CHARS))
                .unwrap_or_default()
        } else {
            String::new()
        };

        if !still_pending {
            if let Some(ref mut guard) = wait_drop {
                if let Some(ref slot) = wait_slot {
                    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Err(()));
                }
                if let Some(ref parent) = parent_id {
                    let awaited = Awaited {
                        parent: parent.clone(),
                        role: agent_id.clone(),
                        child: child_id.clone(),
                        report_turn: target_turn,
                    };
                    let _ = Self::claim_report(&self.shared, &awaited);
                }
                self.forget_pending_sidecar(&child_id);
                guard.0.take();
                self.finish_consult_wait(&child_id, target_turn, true);
            }
        } else if waiting_local {
            invoked["auto_return"] = json!(true);
            if interrupted_by_user {
                invoked["interrupted_by_user"] = json!(true);
                invoked["note"] = json!(format!(
                    "Paused waiting because the person sent a new message; respond to them first. \
                     @{handle} is still running and will bring its reply back automatically."
                ));
            } else {
                invoked["note"] = json!(Self::auto_return_note(&handle, summary.state));
            }
        } else if interrupted_by_user {
            invoked["interrupted_by_user"] = json!(true);
            invoked["note"] = json!(format!(
                "Paused waiting because the person sent a new message; respond to them first. \
                 @{handle} is still running (call read_sidecar to check it later)."
            ));
        }
        drop(wait_drop);

        invoked["child"] = json!(child_id.0);
        invoked["agent"] = invoked["sidecar_invoked"]["agent"].clone();
        invoked["handle"] = invoked["sidecar_invoked"]["handle"].clone();
        invoked["name"] = invoked["sidecar_invoked"]["name"].clone();
        invoked["model"] = invoked["sidecar_invoked"]["model"].clone();
        invoked["effort"] = invoked["sidecar_invoked"]["effort"].clone();
        invoked["access"] = invoked["sidecar_invoked"]["access"].clone();
        invoked["state"] = json!(format!("{:?}", summary.state).to_lowercase());
        invoked["turns"] = json!(summary.turns);
        invoked["recovering"] = json!(summary.recovering());
        invoked["says"] = json!(summary.says);
        invoked["reply"] = json!(reply);
        Ok(invoked)
    }

    /// Returns an existing reusable sidecar for `(parent, agent_id)` along with its current access
    /// boundary, resetting it only if its stored session is missing, archived/settled, or uses
    /// another agent. Access changes are applied in place without discarding conversation history.
    fn bound_sidecar(
        self: &Arc<Self>,
        parent: &SessionId,
        agent_id: &str,
        agent_name: &str,
    ) -> Result<Option<(SessionId, SidecarAccess)>> {
        let Some(child) = Self::sidecar_child(&self.shared, parent, agent_id)? else { return Ok(None) };
        let existing = self.store().summary(&child)?.and_then(|summary| {
            (!summary.archived && !summary.settled && summary.agent == agent_name)
                .then(|| summary.role.as_ref().map_or(SidecarAccess::ReadOnly, |meta| meta.access))
        });
        if let Some(current_access) = existing {
            return Ok(Some((child, current_access)));
        }
        self.reset_local_sidecar(parent, agent_id)?;
        Ok(None)
    }

    fn reset_local_sidecar(self: &Arc<Self>, parent: &SessionId, agent_id: &str) -> Result<()> {
        if let Some(child) = Self::unbind_local_sidecar_child(&self.shared, parent, agent_id)? {
            self.forget_pending_sidecar(&child);
            let _ = self.stop(&child);
            let _ = self.archive_with(&child, true, || self.settle_sidecar_children(&child));
        }
        Ok(())
    }
}
