//! What a connection to a host says, whichever way it came: its hello, and each frame after.

use std::{collections::HashSet, sync::atomic::Ordering};

use icebow_proto::{Call, Event, Feature, Frame, Hello, Item, PluginAudioCommand, SessionId};

use super::{
    Asking, BestEffortSend, Keeper, SubscribeMode, emit,
    steps::{StepChange, apply_step, compaction_label},
};
use crate::{
    link::{By, CanvasRef, CompactionRef, Link, PluginCardRef, RoleRef, SpawnedRef, Step, StepDelta, Update},
    sessions::Heard,
};

impl Keeper {
    /// Takes in the hello of a host whose version agrees with this one's, asked at `asked_ms` and
    /// heard at `heard_ms`.
    pub(super) fn greeted(&mut self, theirs: Hello, asked_ms: u64, heard_ms: u64) {
        self.shared.compress.store(theirs.has(Feature::Deflate), Ordering::Relaxed);
        self.shared.light_errand.store(theirs.has(Feature::LightErrand), Ordering::Relaxed);
        self.shared.team_tasks.store(theirs.has(Feature::TeamTasks), Ordering::Relaxed);
        self.shared.team_start.store(theirs.has(Feature::TeamStart), Ordering::Relaxed);
        self.shared.detached_start.store(theirs.has(Feature::DetachedStart), Ordering::Relaxed);
        self.shared.said_once.store(theirs.has(Feature::SaidOnce), Ordering::Relaxed);
        self.shared.asks_apps.store(theirs.has(Feature::AppSettings), Ordering::Relaxed);
        emit(&self.hear, Update::ShowsScreen(theirs.has(Feature::Screen)));
        emit(&self.hear, Update::ScreenControl(theirs.has(Feature::ScreenControl)));
        emit(&self.hear, Update::ChoosesBranches(theirs.has(Feature::Branches)));
        emit(&self.hear, Update::RunsJobs(theirs.has(Feature::Jobs)));
        emit(&self.hear, Update::SupportsBoard(theirs.has(Feature::Board)));
        emit(&self.hear, Update::SupportsTeamTasks(theirs.has(Feature::TeamTasks)));
        emit(&self.hear, Update::SupportsTeamStart(theirs.has(Feature::TeamStart)));
        emit(&self.hear, Update::SupportsManagedRepos(theirs.has(Feature::ManagedRepos)));
        emit(&self.hear, Update::SupportsAutoMerge(theirs.has(Feature::AutoMerge)));
        emit(&self.hear, Update::MovesSessions(theirs.has(Feature::MoveSessions)));
        emit(&self.hear, Update::RewindsFiles(theirs.has(Feature::RewindFiles)));
        emit(&self.hear, Update::SwitchesMidTurn(theirs.has(Feature::SwitchMidTurn)));
        emit(&self.hear, Update::SearchesSessions(theirs.has(Feature::SearchSessions)));
        emit(&self.hear, Update::ActsOnGit(theirs.has(Feature::GitActs)));
        emit(&self.hear, Update::HasSimulatorTools(theirs.has(Feature::SimulatorTools)));
        emit(&self.hear, Update::ClockAhead(theirs.clock_ahead_ms(asked_ms, heard_ms)));
        self.named(theirs.name);
        if let Some(home) = theirs.home {
            emit(&self.hear, Update::Home(home));
        }
    }

    /// Asks a host that said hello for all this client follows.
    pub(super) fn begin(&mut self) -> Result<(), String> {
        match &self.subscribe {
            SubscribeMode::Full => {
                if self.shared.awaited(Call::Subscribe { cursor: self.sessions.cursor() }, Asking::Subscribe).is_none()
                {
                    return Err("The connection to the host was lost.".to_owned());
                }
                self.shared.say_is_app();
                self.shared.act(Call::Devices {});
                self.shared.act(Call::Terminals {});
                let following = self.shared.following.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
                for terminal in following {
                    self.shared.act(Call::AttachTerminal { terminal });
                }
                let pushed = self.shared.pushed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
                if let Some(pushed) = pushed {
                    self.shared.act(pushed);
                }
            }
            SubscribeMode::Light { session } => {
                let subscribed = if self.shared.light_errand.load(Ordering::Relaxed) {
                    self.shared.awaited(Call::SubscribeLight { session: session.clone() }, Asking::Subscribe).is_some()
                } else {
                    self.shared.awaited(Call::Subscribe { cursor: self.sessions.cursor() }, Asking::Subscribe).is_some()
                };
                if !subscribed {
                    return Err("The connection to the host was lost.".to_owned());
                }
            }
            SubscribeMode::None => {}
        }
        let watched = self.shared.watched.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        let watched_set: HashSet<&SessionId> = watched.iter().collect();
        self.timelines.retain(|s, _| watched_set.contains(s));
        self.shared.cursors.lock().unwrap_or_else(|p| p.into_inner()).retain(|s, _| watched_set.contains(s));
        let mut unsent_watched: Vec<SessionId> = Vec::new();
        let mut queue_full = false;
        for session in watched.iter().rev() {
            if queue_full {
                unsent_watched.push(session.clone());
                continue;
            }
            let cursor = self.timelines.get(session).and_then(|timeline| timeline.cursor);
            match self
                .shared
                .awaited_best_effort(Call::Watch { session: session.clone(), cursor }, Asking::Watch(session.clone()))
            {
                BestEffortSend::Sent => {}
                BestEffortSend::Full => {
                    queue_full = true;
                    unsent_watched.push(session.clone());
                }
                BestEffortSend::Disconnected => {
                    return Err("The connection to the host was lost.".to_owned());
                }
            }
        }
        if !unsent_watched.is_empty() {
            let drop_set: HashSet<&SessionId> = unsent_watched.iter().collect();
            self.shared
                .watched
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .retain(|s| !drop_set.contains(s));
            self.timelines.retain(|s, _| !drop_set.contains(s));
            self.shared.cursors.lock().unwrap_or_else(|p| p.into_inner()).retain(|s, _| !drop_set.contains(s));
        }
        self.shared.give_said(None);
        self.emit_link(Link::Connected);
        Ok(())
    }

    /// Takes in one frame; an error ends the connection.
    pub(super) fn take(&mut self, frame: Frame) -> Result<(), String> {
        self.shared.heard.fetch_add(1, Ordering::Relaxed);
        match frame {
            Frame::Event(event) => {
                let updated_id = match &event {
                    Event::Session { session, .. } => Some(session.id.clone()),
                    _ => None,
                };
                let gone_id = match &event {
                    Event::Gone { id, .. } => Some(id.clone()),
                    _ => None,
                };
                let heard = self.sessions.hear(event);
                *self.shared.shell_cursor.lock().unwrap_or_else(|p| p.into_inner()) = self.sessions.cursor();
                match heard {
                    Heard::Sessions => {
                        let incremental = self.shared.incremental.load(Ordering::Relaxed);
                        if let Some(gone) = gone_id {
                            self.shared.watched.lock().unwrap_or_else(|p| p.into_inner()).retain(|s| *s != gone);
                            self.timelines.remove(&gone);
                            self.shared.cursors.lock().unwrap_or_else(|p| p.into_inner()).remove(&gone);
                            if incremental {
                                emit(&self.hear, Update::SessionGone(gone));
                            } else {
                                emit(&self.hear, Update::Sessions(self.sessions.list().to_vec()));
                            }
                        } else if incremental
                            && let Some(id) = updated_id
                            && let Some(summary) = self.sessions.get(&id).cloned()
                        {
                            emit(&self.hear, Update::SessionUpdated(Box::new(summary)));
                        } else {
                            emit(&self.hear, Update::Sessions(self.sessions.list().to_vec()));
                        }
                    }
                    Heard::Projects => emit(&self.hear, Update::Projects(self.sessions.projects().to_vec())),
                    Heard::Devices(devices) => emit(&self.hear, Update::Devices(devices)),
                    Heard::Everything => {
                        if let Some(synced) = &self.subscribe_synced {
                            synced.store(true, Ordering::Release);
                        }
                        self.shared.subscribe_synced.store(true, Ordering::Release);
                        self.shared.notify_watchdog();
                        if matches!(self.subscribe, SubscribeMode::Full) {
                            let known: HashSet<&SessionId> = self.sessions.list().iter().map(|s| &s.id).collect();
                            self.shared.watched.lock().unwrap_or_else(|p| p.into_inner()).retain(|s| known.contains(s));
                            self.timelines.retain(|s, _| known.contains(s));
                            self.shared
                                .cursors
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .retain(|s, _| known.contains(s));
                        }
                        emit(&self.hear, Update::Projects(self.sessions.projects().to_vec()));
                        emit(&self.hear, Update::Sessions(self.sessions.list().to_vec()));
                    }
                    Heard::Stale => {}
                    Heard::Gap => match &self.subscribe {
                        SubscribeMode::Light { session } if self.shared.light_errand.load(Ordering::Relaxed) => {
                            let _ = self
                                .shared
                                .awaited(Call::SubscribeLight { session: session.clone() }, Asking::Subscribe);
                        }
                        SubscribeMode::None => {}
                        _ => {
                            let _ = self.shared.awaited(Call::Subscribe { cursor: None }, Asking::Subscribe);
                        }
                    },
                }
            }
            Frame::ResponsePart { .. } | Frame::EventPart { .. } => {
                return Err(super::frames::UNREADABLE.into());
            }
            Frame::Replay { session, finished } => {
                if !self.shared.is_watched(&session) {
                    self.timelines.remove(&session);
                    self.shared.cursors.lock().unwrap_or_else(|p| p.into_inner()).remove(&session);
                    return Ok(());
                }
                let timeline = self.timelines.entry(session.clone()).or_default();
                timeline.replaying = !finished;
                if finished {
                    timeline.synced = true;
                    emit(&self.hear, Update::Steps { session, steps: timeline.steps.clone() });
                }
            }
            Frame::Item { session, seq, at, item } => {
                if !self.shared.is_watched(&session) {
                    self.timelines.remove(&session);
                    self.shared.cursors.lock().unwrap_or_else(|p| p.into_inner()).remove(&session);
                    return Ok(());
                }
                let timeline = self.timelines.entry(session.clone()).or_default();
                if timeline.cursor.is_none_or(|heard| seq > heard) {
                    timeline.cursor = Some(seq);
                    self.shared.cursors.lock().unwrap_or_else(|p| p.into_inner()).insert(session.clone(), seq);
                    let step = |text: String, by: By| Step {
                        text,
                        by,
                        about: Vec::new(),
                        from: None,
                        drawn: None,
                        canvas: None,
                        plugin_card: None,
                        role: None,
                        spawned: None,
                        compacted: None,
                        detail: None,
                        files: Vec::new(),
                        mentions: Vec::new(),
                        todos: Vec::new(),
                        at,
                        seq: seq.0,
                        point: None,
                        turn: None,
                    };
                    let change = match item {
                        Item::Step { text, moment, detail } => {
                            apply_step(&mut timeline.steps, text, moment, detail, at, seq.0)
                        }
                        Item::Withdrawn { held } => {
                            emit(&self.hear, Update::Delivery { session, held, turn: None });
                            return Ok(());
                        }
                        Item::Said { delivery, text, about, from, files } => {
                            if let Some(delivery) = delivery {
                                emit(
                                    &self.hear,
                                    Update::Delivery {
                                        session: session.clone(),
                                        held: delivery.held,
                                        turn: Some(delivery.turn),
                                    },
                                );
                            }
                            timeline.steps.push(Step { about, from, files, ..step(text, By::Person) });
                            StepChange::Pushed
                        }
                        Item::Mentions { sessions } => {
                            timeline.steps.push(Step { mentions: sessions, ..step(String::new(), By::Mentions) });
                            StepChange::Pushed
                        }
                        Item::Note { text } => {
                            timeline.steps.push(step(text, By::AgentSaid));
                            StepChange::Pushed
                        }
                        Item::Visual { title, svg } => {
                            timeline.steps.push(Step { drawn: Some(svg), ..step(title, By::Visual) });
                            StepChange::Pushed
                        }
                        Item::Canvas { producer, id, title, rev } => {
                            timeline.steps.push(Step {
                                canvas: Some(CanvasRef { producer, id, rev }),
                                ..step(title, By::Canvas)
                            });
                            StepChange::Pushed
                        }
                        Item::PluginCard { plugin, card_id, title, subtitle, body, blocks, tone, actions } => {
                            if let Some(idx) = timeline.steps.iter().position(|s| {
                                s.plugin_card.as_ref().is_some_and(|c| c.plugin == plugin && c.card_id == card_id)
                            }) {
                                let existing = &mut timeline.steps[idx];
                                existing.text = title;
                                existing.plugin_card =
                                    Some(PluginCardRef { plugin, card_id, subtitle, body, blocks, tone, actions });
                                StepChange::Replaced(idx)
                            } else {
                                timeline.steps.push(Step {
                                    plugin_card: Some(PluginCardRef {
                                        plugin,
                                        card_id,
                                        subtitle,
                                        body,
                                        blocks,
                                        tone,
                                        actions,
                                    }),
                                    ..step(title, By::PluginCard)
                                });
                                StepChange::Pushed
                            }
                        }
                        Item::Role { handle, label, agent, child, asked, host, computer } => {
                            timeline.steps.push(Step {
                                role: Some(RoleRef { handle, label, agent, child, host, computer }),
                                ..step(asked, By::Role)
                            });
                            StepChange::Pushed
                        }
                        Item::Spawned { child, computer, here, agent, model, effort, swapped_from, asked } => {
                            timeline.steps.push(Step {
                                spawned: Some(SpawnedRef { child, computer, here, agent, model, effort, swapped_from }),
                                ..step(asked, By::Spawned)
                            });
                            StepChange::Pushed
                        }
                        Item::Todos { items } => {
                            timeline.steps.push(Step { todos: items, ..step(String::new(), By::Todos) });
                            StepChange::Pushed
                        }
                        Item::Proposal { text } => {
                            timeline.steps.push(step(text, By::Proposal));
                            StepChange::Pushed
                        }
                        Item::Picture { file, step: of } => {
                            timeline.steps.push(Step {
                                files: vec![file.clone()],
                                detail: of.map(|id| icebow_proto::StepDetail { id, ..Default::default() }),
                                ..step(file.name, By::Picture)
                            });
                            StepChange::Pushed
                        }
                        Item::Message { text, turn } => {
                            timeline.steps.push(Step { turn: Some(turn), ..step(text.clone(), By::Answer) });
                            emit(&self.hear, Update::Message { session: session.clone(), text, turn });
                            StepChange::Pushed
                        }
                        Item::Point { of, point } => {
                            let Some(idx) =
                                timeline.steps.iter().position(|step| step.seq == of && step.by == By::Person)
                            else {
                                return Ok(());
                            };
                            timeline.steps[idx].point = Some(point);
                            StepChange::Replaced(idx)
                        }
                        Item::Rewound { to } => {
                            timeline.steps.retain(|step| step.seq < to);
                            StepChange::Rewound(to)
                        }
                        Item::Compacted { id, status, trigger, before_tokens, after_tokens, summary, error } => {
                            let label = compaction_label(status, before_tokens, after_tokens, error.as_deref());
                            let info = CompactionRef {
                                id: id.clone(),
                                status,
                                trigger,
                                before_tokens,
                                after_tokens,
                                summary,
                                error,
                            };
                            if let Some(idx) =
                                timeline.steps.iter().position(|s| s.compacted.as_ref().is_some_and(|c| c.id == id))
                            {
                                let existing = &mut timeline.steps[idx];
                                existing.text = label;
                                existing.compacted = Some(info);
                                existing.at = at;
                                StepChange::Replaced(idx)
                            } else {
                                timeline.steps.push(Step { compacted: Some(info), ..step(label, By::Compacted) });
                                StepChange::Pushed
                            }
                        }
                        Item::CompletionReview { answer, accepted } => {
                            timeline.steps.push(step(String::new(), By::CompletionReview { answer, accepted }));
                            StepChange::Pushed
                        }
                        Item::Unknown => return Ok(()),
                    };
                    if !timeline.replaying {
                        timeline.synced = true;
                        if self.shared.incremental.load(Ordering::Relaxed) {
                            let delta = match change {
                                StepChange::Pushed => {
                                    StepDelta::Push(Box::new(timeline.steps.last().expect("pushed step").clone()))
                                }
                                StepChange::Replaced(index) => {
                                    StepDelta::Replace { index, step: Box::new(timeline.steps[index].clone()) }
                                }
                                StepChange::Rewound(before_seq) => StepDelta::Rewind { before_seq },
                            };
                            emit(&self.hear, Update::StepDelta { session, delta });
                        } else {
                            emit(&self.hear, Update::Steps { session, steps: timeline.steps.clone() });
                        }
                    }
                }
            }
            Frame::Saying { session, text } => emit(&self.hear, Update::Saying { session, text }),
            Frame::Busy { session, text, since_ms } => emit(&self.hear, Update::Busy { session, text, since_ms }),
            Frame::Res { id, answer } => self.answered(id, answer),
            Frame::Settings(settings) => emit(&self.hear, Update::Settings(settings)),
            Frame::Reach { reach } => self.moved(&reach),
            Frame::Asking { asking, at_computer, password } => {
                emit(&self.hear, Update::Asking { asking, at_computer, password })
            }
            Frame::Activity(activity) => emit(&self.hear, Update::Activity(activity)),
            Frame::Output { terminal, data, fresh } => {
                emit(&self.hear, Update::Output { terminal, data: data.0, fresh })
            }
            Frame::Copied { terminal, text } => emit(&self.hear, Update::Copied { terminal, text }),
            Frame::Terminals { terminals } => emit(&self.hear, Update::Terminals(terminals)),
            Frame::Simulators { simulators } => emit(&self.hear, Update::Simulators(simulators)),
            Frame::Canvas { canvas } => emit(&self.hear, Update::Canvas(canvas)),
            Frame::CanvasRemoved { scope, producer, id } => {
                emit(&self.hear, Update::CanvasRemoved { scope, producer, id })
            }
            Frame::PreviewCommand { request_id, session, command } => {
                emit(&self.hear, Update::PreviewCommand { request_id, session, command })
            }
            Frame::App { request, act } => emit(&self.hear, Update::App { request, act }),
            Frame::RexList(list) => emit(&self.hear, Update::RexList(list)),
            Frame::RexPane(pane) => emit(&self.hear, Update::RexPane(pane)),
            Frame::RexOutput { host_id, session_id, block_id, data, fresh, nonce } => {
                emit(&self.hear, Update::RexOutput { host_id, session_id, block_id, data: data.0, fresh, nonce })
            }
            Frame::RexError { host_id, session_id, block_id, error } => {
                emit(&self.hear, Update::RexError { host_id, session_id, block_id, error })
            }
            Frame::Team(snapshot) => emit(&self.hear, Update::Team(snapshot)),
            Frame::BoardPost { root, post } => emit(&self.hear, Update::BoardPost { root, post }),
            Frame::PluginHaptic(command) => emit(&self.hear, Update::PluginHaptic(command)),
            Frame::PluginNotice(command) => emit(&self.hear, Update::PluginNotice(command)),
            Frame::PluginAudio(mut command) => {
                if let PluginAudioCommand::Play { from, .. } = &mut command {
                    *from = self.reached(from).unwrap_or_default();
                }
                emit(&self.hear, Update::PluginAudio(command))
            }
            Frame::Speech { dictation, news } => emit(&self.hear, Update::Speech { dictation, news }),
            Frame::Bye { reason } => return Err(reason),
            Frame::Hello(_) | Frame::Req { .. } => {}
        }
        Ok(())
    }
}
