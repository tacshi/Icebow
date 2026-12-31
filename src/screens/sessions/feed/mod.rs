//! Open session conversation feed: timeline rendering, `@mention` resolution, inline CI/PR/failover
//! offers, sidecar card callbacks, queued messages, and session link routing.

mod find;

use crate::i18n::said;
use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use std::rc::Rc;

use icebow_proto::{Call, CiState, SessionId, SessionState, SessionSummary, SidecarAccess, StallWarning};
use nsh_core::{keymap::Modifiers, prelude::*};

use super::super::{
    github,
    panels::{file, requests},
    preview,
};
use super::{
    inbox::{gone, shown_state},
    moving,
};
use crate::{
    desk::Desk,
    host::{Host, ShownPage},
    keybindings::{ActionId, CardHandlers, CardPriority, NavZone, current_keybindings},
    stage::SurfaceId,
    timeline::{self, Block, Going, SpawnedCard},
    ui::{
        BOARD_BUILTIN_HANDLES, Emblem, Finding, HandBack, Icon, KeptInputs, LineField, Marks, Mentions, Named,
        NavFocusable, OpenLink, PluginEmblems, QuotaTone, Quoting, Reading, RoleCardStatus, RoleCards,
        ScheduledTurnContext, ScheduledTurnInfo, Size, StartedCards, TeamBoardCards, Unfolded, Variant, Waiting,
        action_button, bindable, button, following, following_in_stage, history, icon_action_button,
        known_board_handles, note, offer_card, panes, row, said_by_person, stall_warning_strip, stopped_strip,
        unfolded, waiting, waiting_list,
    },
};

pub(super) fn projects_line(projects: &[String]) -> SharedString {
    if projects.is_empty() { tr("app.sessions_feed.no_folder") } else { projects.join(" · ").into() }
}

fn request_place(desk: Desk, host: Host, projects: &[String]) -> SharedString {
    let folders = projects_line(projects).to_lowercase();
    if !desk.several() {
        return tr_args("app.sessions_feed.in_folders", &[("folders", &folders)]);
    }
    let computer =
        if host.elsewhere() { host.computer_name().to_string() } else { tr_string("app.sessions_feed.this_computer") };
    tr_args("app.sessions_feed.on_computer_in_folders", &[("computer", &computer), ("folders", &folders)])
}

fn pushed_line(ci: &icebow_proto::Ci) -> SharedString {
    let short: String = ci.commit.chars().take(7).collect();
    if ci.branch.is_empty() {
        tr_args("app.sessions_feed.pushed_short", &[("short", &short)])
    } else {
        tr_args("app.sessions_feed.pushed_short_to_branch", &[("short", &short), ("branch", &ci.branch)])
    }
}

/// Healthy installed agents that can take over a paused session, ranked best-first:
/// configured `failover_order` first (when set), then healthy/unlimited quota over low quota,
/// confirmed signed-in over unknown, higher remaining % first, preserving the host's order on ties.
pub(super) fn fallback_agents(
    agents: &[icebow_proto::AgentOffer],
    current_name: &str,
    paused_agent: &str,
    failover_order: &[String],
) -> Vec<icebow_proto::AgentOffer> {
    let mut ranked: Vec<(usize, icebow_proto::AgentOffer)> = agents
        .iter()
        .enumerate()
        .filter(|(_, agent)| {
            agent.found
                && !agent.disabled
                && agent.name != current_name
                && agent.id != paused_agent
                && agent.signed_in != Some(false)
                && agent.quota.as_ref().is_none_or(|quota| !quota.is_spent())
        })
        .map(|(index, agent)| (index, agent.clone()))
        .collect();
    ranked.sort_by_key(|(index, agent)| {
        let order_rank = failover_order.iter().position(|id| id == &agent.id).unwrap_or(usize::MAX);
        let low = agent.quota.as_ref().is_some_and(|quota| QuotaTone::of_quota(quota) == QuotaTone::Low);
        let signed_in_rank = if agent.signed_in == Some(true) { 0u8 } else { 1u8 };
        let remaining_desc = agent
            .quota
            .as_ref()
            .and_then(|quota| quota.binding_window())
            .map(|window| u8::MAX.saturating_sub(window.remaining_pct))
            .unwrap_or(0);
        (order_rank, low, signed_in_rank, remaining_desc, *index)
    });
    ranked.into_iter().map(|(_, agent)| agent).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StoppedResumeKind {
    /// Unexpected interruption or failure — prominent primary Resume action.
    Primary,
    /// Deliberately stopped by the user (`"Stopped by you."`) — quieter default Resume action.
    Quiet,
    /// Stopped by itself, and Icebow retries it shortly: retry now, or call the retry off.
    Retrying,
    /// Initial managed-repository fetch or worktree preparation failed or was interrupted.
    PrepareFailure,
}

pub(super) fn stopped_resume_kind(session: &SessionSummary) -> Option<StoppedResumeKind> {
    if session.state == SessionState::Stopped
        && !session.settled
        && !session.archived
        && session.prepare_failure.is_some()
    {
        return Some(StoppedResumeKind::PrepareFailure);
    }
    if session.retrying() && !session.settled && !session.archived {
        return Some(StoppedResumeKind::Retrying);
    }
    if session.state != SessionState::Stopped
        || session.paused.is_some()
        || session.settled
        || session.archived
        || !session.held.is_empty()
    {
        return None;
    }
    if session.says == "Stopped by you." { Some(StoppedResumeKind::Quiet) } else { Some(StoppedResumeKind::Primary) }
}

fn sentence(words: &str) -> String {
    let words = words.trim();
    if words.is_empty() || words.ends_with(['.', '!', '?', '\u{2026}', '\u{3002}', '\u{ff01}', '\u{ff1f}']) {
        words.to_owned()
    } else {
        format!("{words}.")
    }
}

/// What a stopped session's strip says: why it stopped and, for a turn that stopped by itself,
/// when Icebow retries it or that its retries did not help.
pub(super) fn stopped_line(session: &SessionSummary, now_ms: f64) -> String {
    if session.state == SessionState::Stopped
        && let Some(failure) = session.prepare_failure.as_ref()
        && !failure.message.trim().is_empty()
    {
        return said(failure.message.trim()).to_string();
    }
    let Some(recovery) = session.recovery.as_ref().filter(|_| session.state == SessionState::Stopped) else {
        return said(session.says.trim()).to_string();
    };
    let why = sentence(&said(&recovery.why));
    if recovery.waits() {
        let left_ms = recovery.retry_ms as f64 - now_ms;
        let when = if left_ms <= 60_000.0 {
            tr_string("app.sessions_feed.in_a_moment")
        } else {
            tr_args_string("app.sessions_feed.in_time", &[("time", &timeline::resets_in(now_ms, recovery.retry_ms))])
        };
        return tr_args_string(
            "app.sessions_feed.why_icebow_retries_when_n_of_limit",
            &[("why", &why), ("when", &when), ("n", &(recovery.attempts + 1)), ("limit", &recovery.limit)],
        );
    }
    if !recovery.given_up {
        return said(session.says.trim()).to_string();
    }
    match recovery.attempts {
        0 => why,
        1 => tr_args_string("app.sessions_feed.why_it_stopped_again_after_a_retry", &[("why", &why)]),
        n => tr_args_string("app.sessions_feed.why_it_stopped_again_after_n_retries", &[("why", &why), ("n", &n)]),
    }
}

/// Title, badge, and guidance line for an active quiet-turn confirmation banner.
pub(super) fn stall_warning_copy(warn: &StallWarning, now_ms: f64) -> (String, String, String) {
    let title = if warn.steered {
        tr_string("app.sessions_feed.no_response_to_your_message")
    } else {
        tr_string("app.sessions_feed.turn_has_gone_quiet")
    };
    let quiet_for = timeline::brief(now_ms, warn.since_ms);
    let badge = if quiet_for.is_empty() || quiet_for == tr_string("app.time.now") {
        tr_string("app.sessions_feed.quiet")
    } else {
        tr_args_string("app.sessions_feed.quiet_quiet_for", &[("quiet_for", &quiet_for)])
    };
    let body = match (warn.steered, warn.checked_in, warn.step.trim()) {
        (true, _, step) if !step.is_empty() => {
            tr_args_string("app.sessions_feed.still_on_step_keep_waiting_or_restart_th", &[("step", &step)])
        }
        (true, _, _) => tr_string("app.sessions_feed.the_agent_has_not_responded_yet_keep_wai"),
        (false, true, step) if !step.is_empty() => {
            tr_args_string("app.sessions_feed.you_asked_the_agent_still_no_reply_while", &[("step", &step)])
        }
        (false, false, step) if !step.is_empty() => {
            tr_args_string("app.sessions_feed.no_progress_on_step_yet_keep_waiting_or", &[("step", &step)])
        }
        (false, true, _) => tr_string("app.sessions_feed.you_asked_the_agent_but_it_hasnt_replied"),
        (false, false, _) => tr_string("app.sessions_feed.no_progress_from_the_agent_yet_keep_wait"),
    };
    (title, badge, body)
}

pub(super) fn gave_up_failover_note(agent: &str, primary_name: &str, count: usize) -> String {
    let head = if agent.is_empty() {
        tr_string("app.sessions_feed.retrying_did_not_help")
    } else {
        tr_args_string("app.sessions_feed.retrying_agent_did_not_help", &[("agent", &agent)])
    };
    let tail = if count == 1 {
        tr_args_string("app.sessions_feed.primary_name_picks_up_from_what_came_bef", &[("primary_name", &primary_name)])
    } else {
        tr_string("app.sessions_feed.the_next_agent_picks_up_from_what_came_b")
    };
    format!("{head} {tail}")
}

pub(super) fn paused_failover_note(
    paused: &icebow_proto::Paused,
    now_ms: f64,
    primary_name: &str,
    count: usize,
) -> String {
    let reset =
        (paused.until_ms > 0).then(|| timeline::resets_in(now_ms, paused.until_ms)).filter(|left| !left.is_empty());
    let head = match reset {
        Some(left) => {
            tr_args_string("app.sessions_feed.name_resets_in_left", &[("name", &paused.name), ("left", &left)])
        }
        None => tr_args_string("app.sessions_feed.name_cannot_work_right_now", &[("name", &paused.name)]),
    };
    let tail = if count == 1 {
        tr_args_string("app.sessions_feed.primary_name_picks_up_from_what_came_bef", &[("primary_name", &primary_name)])
    } else {
        tr_string("app.sessions_feed.the_next_agent_picks_up_from_what_came_b")
    };
    format!("{head} {tail}")
}

/// What words name, as the desk knows it: the sessions on their own computer by their id, those on
/// another by their id and that computer's name, and the files of the session they are said in.
pub(super) struct Known {
    desk: Desk,
    /// The computer and the session the words are said in; `None` for the Line's, written on the
    /// computer it speaks to.
    said_in: Option<(Host, Rc<dyn Fn() -> SessionId>)>,
}

impl Known {
    pub(super) fn for_composer(desk: Desk) -> Self {
        Self { desk, said_in: None }
    }

    fn in_session(desk: Desk, host: Host, id: impl Fn() -> SessionId + 'static) -> Self {
        Self { desk, said_in: Some((host, Rc::new(id))) }
    }

    /// Resolves `id` (with optional explicit computer `on`) in this view's host context, returning
    /// the matched host, its session summary, and whether that host differs from the words' own.
    fn resolve(&self, id: &str, on: Option<&str>) -> Option<(Host, icebow_proto::SessionSummary, bool)> {
        let own = match &self.said_in {
            Some((host, _)) => *host,
            None => self.desk.current(),
        };
        let self_session = match &self.said_in {
            Some((_, current)) => Some(current()),
            None => own.open_session().map(|session| session.id),
        };
        let (host, session) = self.desk.resolve_session(&SessionId(id.to_owned()), on, own, self_session.as_ref())?;
        let elsewhere = host.place().home() != own.place().home();
        Some((host, session, elsewhere))
    }
}

impl Mentions for Known {
    fn computers(&self) -> Vec<SharedString> {
        self.desk.hosts().iter().flat_map(|host| [host.computer_name(), host.called()]).collect()
    }

    fn named(&self, id: &str, on: Option<&str>) -> Option<Named> {
        let (host, session, elsewhere) = self.resolve(id, on)?;
        let resolved_on = (on.is_none()
            && elsewhere
            && icebow_proto::is_legacy_session_id(id)
            && (!host.elsewhere() || host.host_name().is_some()))
        .then(|| host.called());
        Some(Named {
            title: session.clean_title().to_owned().into(),
            folders: session.projects.iter().cloned().map(SharedString::from).collect(),
            state: shown_state(&session),
            on: resolved_on,
        })
    }

    fn exists(&self, id: &str, on: Option<&str>) -> bool {
        let sid = SessionId(id.to_owned());
        if let Some(on) = on {
            return self.desk.has_session_on(on, &sid);
        }
        self.desk.hosts().into_iter().any(|host| host.has_session_id(&sid))
    }

    fn open(&self, id: &str, on: Option<&str>) {
        if let Some((host, ..)) = untracked(|| self.resolve(id, on)) {
            let target = SessionId(id.to_owned());
            let is_sidecar = untracked(|| host.session(&target).is_some_and(|s| s.role.is_some()));
            if is_sidecar || (panes() && untracked(|| self.desk.current().open_session().is_some())) {
                self.desk.open_sidecar(&host, &target);
            } else {
                self.desk.open(host.place().home(), &target);
            }
        }
    }

    fn opens_files(&self) -> bool {
        self.said_in.is_some()
    }

    fn open_file(&self, path: &str) {
        if let Some((host, session)) = &self.said_in {
            let session = untracked(|| session());
            self.desk.stage().open_file_in_stage(*host, &session, path);
        }
    }
}

pub(super) fn page_session_id(host: Host, page: ShownPage) -> Memo<SessionId> {
    let initial = untracked(|| host.page_session_id(&page).unwrap_or_else(|| SessionId(String::new())));
    let last = stored(initial);
    computed(move || match host.page_session_id(&page) {
        Some(current) => {
            last.replace(current.clone());
            current
        }
        None => last.get(),
    })
}

pub(super) fn opened(
    desk: Desk,
    host: Host,
    id: Memo<SessionId>,
    field: LineField,
    gh: github::Open,
) -> impl IntoElement {
    view().flex_1().min_h(px(0.0)).child(opened_feed_live(desk, host, move || id.get(), field, gh, false))
}

pub(super) fn opened_feed(
    desk: Desk,
    host: Host,
    id: SessionId,
    field: LineField,
    gh: github::Open,
    in_stage: bool,
) -> AnyElement {
    let id = stored(id);
    opened_feed_live(desk, host, move || id.get(), field, gh, in_stage)
}

#[derive(Clone)]
struct SharedBlocks(Rc<Vec<Block>>);

impl PartialEq for SharedBlocks {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0) || *self.0 == *other.0
    }
}

fn opened_feed_live(
    desk: Desk,
    host: Host,
    id: impl Fn() -> SessionId + Copy + 'static,
    field: LineField,
    gh: github::Open,
    in_stage: bool,
) -> AnyElement {
    provide_context(OpenLink(Rc::new(move |url, message, modifiers| {
        open_session_link(desk, host, Some(id()), url, message, modifiers)
    })));
    let pane_active = crate::keybindings::PaneActive::current();
    let is_active = move || pane_active.is_none_or(|gate| gate.get());
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    let state = move || of().state;
    let live = move || matches!(state(), SessionState::Running | SessionState::Waiting);
    let syncing = computed(move || host.is_syncing_steps(&of()));
    effect(move || {
        if is_active() && syncing.get() && host.connected() {
            let sid = id();
            if !sid.0.is_empty() {
                untracked(|| host.follow(&sid));
            }
        }
    });
    let cached_blocks: Stored<Option<(SessionId, u64, bool, SharedBlocks)>> = stored(None);
    let blocks = computed(move || {
        if !is_active() {
            return cached_blocks
                .with(|slot| slot.as_ref().map(|(_, _, _, kept)| kept.clone()))
                .unwrap_or_else(|| SharedBlocks(Rc::new(Vec::new())));
        }
        let sid = id();
        let rev = host.session_timeline_rev(&sid);
        let is_syncing = syncing.get();
        if let Some(rev) = rev
            && let Some(hit) = cached_blocks.with(|slot| {
                slot.as_ref()
                    .filter(|(prev_id, prev_rev, prev_sync, _)| {
                        *prev_id == sid && *prev_rev == rev && *prev_sync == is_syncing
                    })
                    .map(|(_, _, _, kept)| kept.clone())
            })
        {
            return hit;
        }
        let built = if is_syncing {
            Vec::new()
        } else if rev.is_some() {
            untracked(|| host.timeline(&of()))
        } else {
            host.timeline(&of())
        };
        let next = SharedBlocks(Rc::new(built));
        if let Some(rev) = rev {
            cached_blocks.replace(Some((sid, rev, is_syncing, next.clone())));
        } else {
            cached_blocks.replace(None);
        }
        next
    });
    let sent_along = computed(move || of().attached.map_or(0, |attached| attached.files));
    let pictured = computed(move || host.shows_pictures(&id()));
    effect(move || {
        let sid = id();
        let needs_attached = sent_along.get() > 0 || pictured.get();
        if is_active() && host.connected() && needs_attached && !sid.0.is_empty() {
            untracked(|| {
                host.ask(Call::Attached { session: sid });
            });
        }
    });
    let sent = move || {
        let own = |block: &&Block| matches!(block, Block::Said(said) if said_by_person(said));
        (!syncing.get()).then(|| blocks.with(|blocks| blocks.0.iter().filter(own).count()))
    };
    let request = move || {
        let asked = computed(move || of().request.into_iter().collect::<Vec<_>>());
        each(
            move || asked.get(),
            |request| request.id.clone(),
            move |request, _| {
                dynamic(move || {
                    let request = request.get();
                    untracked(|| {
                        let session = of();
                        let place = request_place(desk, host, &session.projects);
                        requests::asks(desk, host, session.id, request, place).into_element()
                    })
                })
            },
        )
    };
    let offered = move |state: CiState| computed(move || of().ci.filter(|ci| ci.state == state));
    let (watch_offered, pr_offered) = (offered(CiState::Offered), offered(CiState::PrOffered));
    let ci_offer = when(
        move || watch_offered.with(Option::is_some),
        move || {
            let pushed = move || watch_offered.get().map(|ci| pushed_line(&ci)).unwrap_or_default();
            let active_sig = signal(false);
            let active = move || active_sig.get();
            let do_watch = Rc::new(move || {
                host.command(Call::WatchCi { session: id(), watch: true });
                true
            });
            let do_ignore = Rc::new(move || {
                host.command(Call::WatchCi { session: id(), watch: false });
                true
            });
            if let Some(kb) = current_keybindings() {
                let card_id = kb.register_card(
                    CardPriority::Offer,
                    CardHandlers {
                        primary: Some(do_watch.clone()),
                        reject: Some(do_ignore.clone()),
                        choices: vec![do_watch.clone()],
                        ..CardHandlers::default()
                    },
                );
                effect(move || active_sig.set(kb.is_active_card(card_id)));
            }
            let do_watch_nav = do_watch.clone();
            let watch = bindable(
                ActionId::CardPrimary,
                action_button(
                    Variant::Primary,
                    Size::Sm,
                    tr("app.sessions_feed.watch_ci"),
                    ActionId::CardPrimary,
                    active,
                )
                .on_press(move || {
                    let _ = do_watch();
                })
                .nav_focus_ring_scoped_when(
                    NavZone::Session,
                    10,
                    20,
                    false,
                    || true,
                    move || do_watch_nav(),
                ),
            );
            let what = tr("app.sessions_feed.icebow_asks_github_how_its_checks_went_s");
            offer_card(tr("app.sessions_feed.watch_the_ci_of_this_push"), pushed, what, watch, move || {
                let _ = do_ignore();
            })
        },
    );
    let pr_offer = when(
        move || pr_offered.with(Option::is_some),
        move || {
            let pushed = move || pr_offered.get().map(|ci| pushed_line(&ci)).unwrap_or_default();
            let active_sig = signal(false);
            let active = move || active_sig.get();
            let do_open = Rc::new(move || {
                host.command(Call::OpenPr { session: id(), open: true });
                true
            });
            let do_ignore = Rc::new(move || {
                host.command(Call::OpenPr { session: id(), open: false });
                true
            });
            if let Some(kb) = current_keybindings() {
                let card_id = kb.register_card(
                    CardPriority::Offer,
                    CardHandlers {
                        primary: Some(do_open.clone()),
                        reject: Some(do_ignore.clone()),
                        choices: vec![do_open.clone()],
                        ..CardHandlers::default()
                    },
                );
                effect(move || active_sig.set(kb.is_active_card(card_id)));
            }
            let do_open_nav = do_open.clone();
            let open = bindable(
                ActionId::CardPrimary,
                action_button(
                    Variant::Primary,
                    Size::Sm,
                    tr("app.sessions_feed.open_pr"),
                    ActionId::CardPrimary,
                    active,
                )
                .on_press(move || {
                    let _ = do_open();
                })
                .nav_focus_ring_scoped_when(
                    NavZone::Session,
                    10,
                    20,
                    false,
                    || true,
                    move || do_open_nav(),
                ),
            );
            let what = tr("app.sessions_feed.the_agent_writes_it_icebow_follows_its_c_2");
            offer_card(tr("app.sessions_feed.open_a_pull_request_for_this_branch"), pushed, what, open, move || {
                let _ = do_ignore();
            })
        },
    );
    let pr_watch_offer = github::offer_banner(host, gh, of);
    let stall_warning = computed(move || of().active_stall_warning().cloned());
    let quiet_banner = when(
        move || stall_warning.with(Option::is_some),
        move || {
            let busy_action = signal(false);
            let restarting = signal(false);
            let asking_agent = signal(false);
            let active_sig = signal(false);
            let active = move || active_sig.get();
            let warning_key = computed(move || {
                let s = of();
                (s.id, s.turns, s.stall_warning.as_ref().map(|w| (w.since_ms, w.checked_in, w.steered)))
            });
            effect(move || {
                let _ = warning_key.get();
                busy_action.set(false);
                restarting.set(false);
                asking_agent.set(false);
            });
            let do_keep_waiting = Rc::new(move || {
                if busy_action.get_untracked() {
                    return false;
                }
                if !host.ask(Call::KeepWaiting { session: id() }) {
                    host.say(tr("common.host_did_not_hear"));
                    return false;
                }
                busy_action.set(true);
                spawn(async move {
                    timer(std::time::Duration::from_secs(4)).await;
                    let _ = busy_action.try_set(false);
                });
                true
            });
            let do_ask_agent = Rc::new(move || {
                if busy_action.get_untracked() {
                    return false;
                }
                if !host.ask(Call::NudgeQuiet { session: id() }) {
                    host.say(tr("common.host_did_not_hear"));
                    return false;
                }
                busy_action.set(true);
                asking_agent.set(true);
                spawn(async move {
                    timer(std::time::Duration::from_secs(4)).await;
                    let _ = busy_action.try_set(false);
                    let _ = asking_agent.try_set(false);
                });
                true
            });
            let do_restart = Rc::new(move || {
                if busy_action.get_untracked() {
                    return false;
                }
                if !host.ask(Call::RecoverNow { session: id() }) {
                    host.say(tr("common.host_did_not_hear"));
                    return false;
                }
                busy_action.set(true);
                restarting.set(true);
                spawn(async move {
                    timer(std::time::Duration::from_secs(4)).await;
                    let _ = busy_action.try_set(false);
                    let _ = restarting.try_set(false);
                });
                true
            });
            let do_stop = Rc::new(move || {
                if !host.ask(Call::Stop { session: id() }) {
                    host.say(tr("common.host_did_not_hear"));
                    return false;
                }
                true
            });
            let show_ask_agent =
                move || stall_warning.with(|w| w.as_ref().is_some_and(|w| w.can_nudge && !w.checked_in && !w.steered));
            if let Some(kb) = current_keybindings() {
                let secondary_handler: Rc<dyn Fn() -> bool> = {
                    let ask = do_ask_agent.clone();
                    let restart = do_restart.clone();
                    Rc::new(move || if untracked(show_ask_agent) { ask() } else { restart() })
                };
                let choice_2 = secondary_handler.clone();
                let choice_3: Rc<dyn Fn() -> bool> = {
                    let restart = do_restart.clone();
                    let stop = do_stop.clone();
                    Rc::new(move || if untracked(show_ask_agent) { restart() } else { stop() })
                };
                let choice_4: Rc<dyn Fn() -> bool> = {
                    let stop = do_stop.clone();
                    Rc::new(move || if untracked(show_ask_agent) { stop() } else { false })
                };
                let card_id = kb.register_card(
                    CardPriority::Offer,
                    CardHandlers {
                        primary: Some(do_keep_waiting.clone()),
                        secondary: Some(secondary_handler),
                        reject: Some(do_keep_waiting.clone()),
                        choices: vec![do_keep_waiting.clone(), choice_2, choice_3, choice_4],
                        ..CardHandlers::default()
                    },
                );
                effect(move || active_sig.set(kb.is_active_card(card_id)));
            }
            let do_keep_waiting_nav = do_keep_waiting.clone();
            let do_ask_agent_nav = do_ask_agent.clone();
            let do_restart_nav = do_restart.clone();
            let do_stop_nav = do_stop.clone();

            let keep_waiting_btn = bindable(
                ActionId::CardPrimary,
                action_button(
                    Variant::Primary,
                    Size::Sm,
                    || tr("app.sessions_feed.keep_waiting"),
                    ActionId::CardPrimary,
                    active,
                )
                .test_id("stall-keep-waiting")
                .accessibility_label(|| Some(tr("app.sessions_feed.keep_waiting_on_this_turn")))
                .disabled(move || busy_action.get())
                .on_press(move || {
                    let _ = do_keep_waiting();
                })
                .nav_focus_ring_scoped_when(
                    NavZone::Session,
                    10,
                    10,
                    false,
                    move || !busy_action.get(),
                    move || do_keep_waiting_nav(),
                ),
            );
            let ask_agent_btn = when(show_ask_agent, move || {
                let do_ask_agent = do_ask_agent.clone();
                let do_ask_agent_nav = do_ask_agent_nav.clone();
                bindable(
                    ActionId::CardSecondary,
                    action_button(
                        Variant::Default,
                        Size::Sm,
                        move || {
                            if asking_agent.get() { tr("app.status.asking") } else { tr("app.sessions_feed.ask_agent") }
                        },
                        ActionId::CardSecondary,
                        active,
                    )
                    .test_id("stall-ask-agent")
                    .accessibility_label(move || {
                        Some(if asking_agent.get() {
                            tr("app.sessions_feed.asking_agent_for_status")
                        } else {
                            tr("app.sessions_feed.ask_agent_for_a_status_update")
                        })
                    })
                    .disabled(move || busy_action.get())
                    .on_press(move || {
                        let _ = do_ask_agent();
                    })
                    .nav_focus_scoped_when(
                        NavZone::Session,
                        10,
                        15,
                        false,
                        move || !busy_action.get(),
                        move || do_ask_agent_nav(),
                    ),
                )
            });
            let restart_btn = button(Variant::Default, Size::Sm, move || {
                if restarting.get() { tr("app.status.restarting") } else { tr("app.sessions_feed.restart") }
            })
            .test_id("stall-restart")
            .accessibility_label(move || {
                Some(if restarting.get() {
                    tr("app.sessions_feed.restarting_quiet_turn")
                } else {
                    tr("app.sessions_feed.restart_quiet_turn")
                })
            })
            .disabled(move || busy_action.get())
            .on_press(move || {
                let _ = do_restart();
            })
            .nav_focus_scoped_when(
                NavZone::Session,
                10,
                20,
                false,
                move || !busy_action.get(),
                move || do_restart_nav(),
            );
            let stop_btn = button(Variant::Ghost, Size::Sm, Tr("app.sessions_feed.stop"))
                .test_id("stall-stop")
                .disabled(move || busy_action.get())
                .on_press(move || {
                    let _ = do_stop();
                })
                .nav_focus_scoped_when(
                    NavZone::Session,
                    10,
                    30,
                    false,
                    move || !busy_action.get(),
                    move || do_stop_nav(),
                );
            let copy =
                move || stall_warning.get().map(|warn| stall_warning_copy(&warn, host.now_ms())).unwrap_or_default();
            let actions = view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(keep_waiting_btn)
                .child(ask_agent_btn)
                .child(restart_btn)
                .child(stop_btn);
            stall_warning_strip(
                move || SharedString::from(copy().0),
                move || SharedString::from(copy().1),
                move || SharedString::from(copy().2),
                actions,
            )
        },
    );
    let why = move || {
        // One stopped to move goes on where it is going.
        let stopped =
            |session: &SessionSummary| session.state == SessionState::Stopped && !timeline::on_its_way(session);
        Some(of()).filter(stopped).map(|session| {
            let now = host.now_ms();
            stopped_line(&session, now)
        })
    };
    let resume_kind = computed(move || stopped_resume_kind(&of()));
    let stopped = when(
        move || why().is_some_and(|why| !why.is_empty()),
        move || {
            let resume_action = when(
                move || resume_kind.with(Option::is_some),
                move || {
                    dynamic(move || {
                        let Some(kind) = resume_kind.get() else {
                            return view().into_element();
                        };
                        if kind == StoppedResumeKind::PrepareFailure {
                            let failure = untracked(|| of().prepare_failure).unwrap_or_default();
                            let retrying_prep = signal(false);
                            let active_sig = signal(false);
                            let active = move || active_sig.get();
                            let session_key = computed(move || {
                                let session = of();
                                (session.id, session.updated_ms)
                            });
                            effect(move || {
                                let _ = session_key.get();
                                retrying_prep.set(false);
                            });
                            let do_retry = Rc::new(move || {
                                if retrying_prep.get_untracked() {
                                    return false;
                                }
                                if !host.retry_prepare(&id()) {
                                    host.say(tr("common.host_did_not_hear"));
                                    return false;
                                }
                                retrying_prep.set(true);
                                spawn(async move {
                                    timer(std::time::Duration::from_secs(4)).await;
                                    let _ = retrying_prep.try_set(false);
                                });
                                true
                            });
                            if failure.retryable
                                && let Some(kb) = current_keybindings()
                            {
                                let card_id = kb.register_card(
                                    CardPriority::Offer,
                                    CardHandlers {
                                        primary: Some(do_retry.clone()),
                                        choices: vec![do_retry.clone()],
                                        ..CardHandlers::default()
                                    },
                                );
                                effect(move || active_sig.set(kb.is_active_card(card_id)));
                            }
                            let mut row = view().flex_row().flex_wrap().items_center().gap_2();
                            if failure.kind == icebow_proto::PrepareFailureKind::Auth {
                                let forge_host = failure.forge_host.as_deref().unwrap_or_default();
                                let forge_name = failure
                                    .forge
                                    .map(|forge| SharedString::from(host.forge_display_name(forge, forge_host)))
                                    .unwrap_or_else(|| tr("app.sessions_feed.code_host"));
                                let target_id: String = match failure.forge {
                                    Some(icebow_proto::ForgeKind::GitHub) => "github".to_owned(),
                                    Some(icebow_proto::ForgeKind::GitLab) => "gitlab".to_owned(),
                                    Some(icebow_proto::ForgeKind::Codeberg) => "codeberg".to_owned(),
                                    Some(icebow_proto::ForgeKind::Bitbucket) => "bitbucket".to_owned(),
                                    Some(icebow_proto::ForgeKind::Plugin) => {
                                        host.plugin_forge(forge_host).map(|f| f.auth_provider).unwrap_or_default()
                                    }
                                    _ => String::new(),
                                };
                                let label_text = tr_args_string(
                                    "app.sessions_feed.reconnect_forge_name",
                                    &[("forge_name", &forge_name)],
                                );
                                let open_connectors = move || {
                                    if target_id.is_empty() {
                                        gh.settings().open_connectors();
                                    } else {
                                        gh.settings().connect(&target_id);
                                    }
                                };
                                let open_connectors_nav = open_connectors.clone();
                                let reconnect_btn = button(Variant::Default, Size::Sm, label_text.clone())
                                    .test_id("prepare-reconnect")
                                    .accessibility_label(label_text)
                                    .on_press(open_connectors)
                                    .nav_focus_scoped(NavZone::Session, 10, 10, false, move || {
                                        open_connectors_nav();
                                        true
                                    });
                                row = row.child(reconnect_btn);
                            }
                            if failure.retryable {
                                let do_retry_nav = do_retry.clone();
                                let retry_text = move || {
                                    if retrying_prep.get() { tr("app.status.retrying") } else { tr("common.retry") }
                                };
                                let retry_btn = icon_action_button(
                                    Variant::Primary,
                                    Size::Sm,
                                    Icon::Refresh,
                                    retry_text,
                                    ActionId::CardPrimary,
                                    active,
                                )
                                .test_id("prepare-retry")
                                .accessibility_label(move || {
                                    Some(if retrying_prep.get() {
                                        tr("app.sessions_feed.retrying_repository_fetch")
                                    } else {
                                        tr("app.sessions_feed.retry_repository_fetch")
                                    })
                                })
                                .disabled(move || retrying_prep.get())
                                .on_press(move || {
                                    let _ = do_retry();
                                })
                                .nav_focus_ring_scoped_when(
                                    NavZone::Session,
                                    10,
                                    20,
                                    false,
                                    move || !retrying_prep.get(),
                                    move || do_retry_nav(),
                                );
                                row = row.child(bindable(ActionId::CardPrimary, retry_btn));
                            }
                            return row.into_element();
                        }
                        let variant = match kind {
                            StoppedResumeKind::Primary | StoppedResumeKind::Retrying => Variant::Primary,
                            StoppedResumeKind::Quiet | StoppedResumeKind::PrepareFailure => Variant::Default,
                        };
                        let retrying = kind == StoppedResumeKind::Retrying;
                        let resuming = signal(false);
                        let active_sig = signal(false);
                        let active = move || active_sig.get();
                        let session_key = computed(move || {
                            let session = of();
                            (session.id, session.updated_ms)
                        });
                        effect(move || {
                            let _ = session_key.get();
                            resuming.set(false);
                        });
                        let do_resume = Rc::new(move || {
                            if resuming.get_untracked() {
                                return false;
                            }
                            if !host.ask(Call::Resume { session: id() }) {
                                host.say(tr("common.host_did_not_hear"));
                                return false;
                            }
                            resuming.set(true);
                            spawn(async move {
                                timer(std::time::Duration::from_secs(4)).await;
                                let _ = resuming.try_set(false);
                            });
                            true
                        });
                        let do_call_off = Rc::new(move || {
                            if !host.ask(Call::Stop { session: id() }) {
                                host.say(tr("common.host_did_not_hear"));
                                return false;
                            }
                            true
                        });
                        if let Some(kb) = current_keybindings() {
                            let card_id = kb.register_card(
                                CardPriority::Offer,
                                CardHandlers {
                                    primary: Some(do_resume.clone()),
                                    reject: retrying.then(|| do_call_off.clone() as Rc<dyn Fn() -> bool>),
                                    choices: vec![do_resume.clone()],
                                    ..CardHandlers::default()
                                },
                            );
                            effect(move || active_sig.set(kb.is_active_card(card_id)));
                        }
                        let (idle_text, busy_text, idle_name, busy_name) = if retrying {
                            (
                                tr("app.sessions_feed.retry_now"),
                                tr("app.status.retrying"),
                                tr("app.sessions_feed.retry_now"),
                                tr("app.sessions_feed.retrying"),
                            )
                        } else {
                            (
                                tr("common.resume"),
                                tr("app.status.resuming"),
                                tr("app.sessions_feed.resume_session"),
                                tr("app.sessions_feed.resuming_session"),
                            )
                        };
                        let button_text = move || if resuming.get() { busy_text.clone() } else { idle_text.clone() };
                        let do_resume_nav = do_resume.clone();
                        let resume_btn = icon_action_button(
                            variant,
                            Size::Sm,
                            Icon::Run,
                            button_text,
                            ActionId::CardPrimary,
                            active,
                        )
                        .test_id(if retrying { "retry-now" } else { "resume-session" })
                        .accessibility_label(move || {
                            Some(if resuming.get() { busy_name.clone() } else { idle_name.clone() })
                        })
                        .disabled(move || resuming.get())
                        .on_press(move || {
                            let _ = do_resume();
                        });
                        let resume_btn = if variant == Variant::Primary {
                            resume_btn.nav_focus_ring_scoped_when(
                                NavZone::Session,
                                10,
                                20,
                                false,
                                move || !resuming.get(),
                                move || do_resume_nav(),
                            )
                        } else {
                            resume_btn.nav_focus_scoped_when(
                                NavZone::Session,
                                10,
                                20,
                                false,
                                move || !resuming.get(),
                                move || do_resume_nav(),
                            )
                        };
                        let resume = bindable(ActionId::CardPrimary, resume_btn);
                        if !retrying {
                            return resume.into_element();
                        }
                        let do_call_off_nav = do_call_off.clone();
                        let call_off = button(Variant::Default, Size::Sm, Tr("app.sessions_feed.dont_retry"))
                            .test_id("call-off-retry")
                            .disabled(move || resuming.get())
                            .on_press(move || {
                                let _ = do_call_off();
                            })
                            .nav_focus_scoped_when(
                                NavZone::Session,
                                10,
                                10,
                                false,
                                move || !resuming.get(),
                                move || do_call_off_nav(),
                            );
                        view().flex_row().items_center().gap_2().child(call_off).child(resume).into_element()
                    })
                },
            );
            stopped_strip(
                move || SharedString::from(why().unwrap_or_default()),
                move || resume_kind.get() == Some(StoppedResumeKind::Retrying),
                resume_action,
            )
        },
    );
    let dismissed_pause: Signal<Option<(SessionId, u64)>> = signal(None);
    // A session waits for its agent (paused), or retrying its agent did not help (gave up): either
    // way, another agent can go on with it.
    let paused_failover = computed(move || {
        let session = of();
        if session.state != SessionState::Stopped {
            return None;
        }
        let (since, from) = match (&session.paused, &session.recovery) {
            (Some(paused), _) => (paused.since_ms, paused.agent.clone()),
            (None, Some(recovery)) if session.gave_up() => (recovery.turn, String::new()),
            _ => return None,
        };
        if dismissed_pause.get().is_some_and(|(sid, dismissed)| sid == session.id && dismissed == since) {
            return None;
        }
        let order = host.settings().map(|s| s.failover_order).unwrap_or_default();
        let candidates = fallback_agents(&host.agents(), &session.agent, &from, &order);
        if candidates.is_empty() {
            return None;
        }
        Some((session.id, session.paused, session.agent, since, candidates))
    });
    let failover_shape = computed(move || {
        let (sid, _, _, since, candidates) = paused_failover.get()?;
        let list: Vec<(String, String)> = candidates.into_iter().map(|a| (a.id, a.name)).collect();
        Some((sid, since, list))
    });
    let failover_offer = when(
        move || failover_shape.with(Option::is_some),
        move || {
            dynamic(move || {
                let Some((sid, dismiss_since, candidates)) = failover_shape.get() else {
                    return view().into_element();
                };
                let primary_name = candidates[0].1.clone();
                let title = if candidates.len() == 1 {
                    tr_args_string("app.sessions_feed.continue_with_primary_name", &[("primary_name", &primary_name)])
                } else {
                    tr_string("app.sessions_feed.continue_with_another_agent")
                };
                let what = move || {
                    paused_failover
                        .get()
                        .map(|(_, paused, agent, _, list)| {
                            SharedString::from(match paused {
                                Some(paused) => paused_failover_note(&paused, host.now_ms(), &list[0].name, list.len()),
                                None => gave_up_failover_note(&agent, &list[0].name, list.len()),
                            })
                        })
                        .unwrap_or_default()
                };
                let active_sig = signal(false);
                let active = move || active_sig.get();
                let mut handlers = CardHandlers::default();
                let buttons: Vec<AnyElement> = candidates
                    .into_iter()
                    .enumerate()
                    .map(|(index, (agent_id, agent_name))| {
                        let variant = if index == 0 { Variant::Primary } else { Variant::Default };
                        let slot = match index {
                            0 => ActionId::CardPrimary,
                            1 => ActionId::CardSecondary,
                            n => ActionId::card_choice(n).unwrap_or(ActionId::CardSecondary),
                        };
                        let sid = sid.clone();
                        let invoke = Rc::new(move || {
                            host.command(Call::SwitchAgent {
                                session: sid.clone(),
                                agent: agent_id.clone(),
                                resume: true,
                                interrupt: false,
                                chosen: Vec::new(),
                            });
                            true
                        });
                        handlers.choices.push(invoke.clone());
                        if index == 0 {
                            handlers.primary = Some(invoke.clone());
                        } else if index == 1 {
                            handlers.secondary = Some(invoke.clone());
                        }
                        let invoke_nav = invoke.clone();
                        let btn = action_button(
                            variant,
                            Size::Sm,
                            tr_args_string(
                                "app.sessions_feed.continue_with_agent_name",
                                &[("agent_name", &agent_name)],
                            ),
                            slot,
                            active,
                        )
                        .on_press(move || {
                            let _ = invoke();
                        });
                        let order = (20 + index * 10).min(u16::MAX as usize) as u16;
                        let btn = if variant == Variant::Primary {
                            btn.nav_focus_ring_scoped_when(
                                NavZone::Session,
                                10,
                                order,
                                false,
                                || true,
                                move || invoke_nav(),
                            )
                        } else {
                            btn.nav_focus_scoped(NavZone::Session, 10, order, false, move || invoke_nav())
                        };
                        bindable(slot, btn)
                    })
                    .collect();
                let dismiss_sid = sid.clone();
                let do_dismiss = Rc::new(move || {
                    dismissed_pause.set(Some((dismiss_sid.clone(), dismiss_since)));
                    true
                });
                handlers.reject = Some(do_dismiss.clone());
                if let Some(kb) = current_keybindings() {
                    let card_id = kb.register_card(CardPriority::Offer, handlers);
                    effect(move || active_sig.set(kb.is_active_card(card_id)));
                }
                offer_card(title, "", what, buttons, move || {
                    let _ = do_dismiss();
                })
                .test_id("failover-offer")
                .into_element()
            })
        },
    );
    let sought = move || desk.finding(&host, &id());
    let finding = Finding::provide(sought);
    let reading = Reading::new();
    // A sidecar beside the conversation is short, and has the pane's divider where its lines would be.
    let marks = (!in_stage).then(|| Marks::provide(reading, move || blocks.with(|blocks| Rc::clone(&blocks.0))));
    let quoting = Quoting::new();
    provide_context(quoting);
    provide_context(Unfolded::dynamic(move || host.unfolded(&id())));
    provide_context(KeptInputs::new(move || host.card_inputs(&id()), move || host.keep_card_inputs()));
    provide_context(PluginEmblems::new(move |plugin| {
        host.with_plugin(plugin, |p| (Emblem::of_plugin(p), Emblem::plugin_display_name(p)))
    }));
    let reply_actions =
        computed(move || crate::desk::plugins::actions::choices_for(host, icebow_proto::PluginActionTarget::Reply));
    provide_context(crate::ui::ReplyPluginActions {
        items: Rc::new(move || reply_actions.get()),
        run: Rc::new(move |key, turn, on_done| {
            crate::desk::plugins::actions::run_by_key(
                desk,
                host,
                icebow_proto::PluginActionTarget::Reply,
                key,
                icebow_proto::PluginActionItem::Reply { session: untracked(id), turn },
                Some(on_done),
            );
        }),
    });
    let selection_actions =
        computed(move || crate::desk::plugins::actions::choices_for(host, icebow_proto::PluginActionTarget::Selection));
    provide_context(crate::ui::SelectionPluginActions {
        items: Rc::new(move || selection_actions.get()),
        run: Rc::new(move |key, text, on_done| {
            crate::desk::plugins::actions::run_by_key(
                desk,
                host,
                icebow_proto::PluginActionTarget::Selection,
                key,
                icebow_proto::PluginActionItem::Selection {
                    session: untracked(id),
                    text: text.to_string(),
                    path: None,
                },
                on_done,
            );
        }),
    });
    provide_context(ScheduledTurnContext {
        info: Rc::new(move || {
            let session = of();
            let origin = crate::screens::schedule_origin(host, &session)?;
            Some(ScheduledTurnInfo { cadence: origin.cadence, plugin: origin.plugin })
        }),
        open_settings: Some(Rc::new(move || {
            gh.settings().open_schedules();
        })),
    });
    provide_context(crate::ui::InlineCanvasRenderer {
        render: Rc::new(move |shown, fallback| {
            crate::screens::canvas::render_timeline_canvas_card(desk, host, id, field, shown, fallback)
        }),
    });
    // Quotes in the message box of the main chat, this one or the one whose side chat this is, with
    // nothing over it: opening that chat can bring its side chat back up.
    let quote_in_main = move |quote: icebow_proto::Quote| {
        let (target_host, target) = match untracked(of).role {
            Some(role) => {
                let Some(parent_host) = untracked(|| desk.resolve_sidecar_parent_host(host, &role)) else {
                    host.say(tr("app.sessions_beside.main_runs_on_another_computer_this_devic"));
                    return;
                };
                (parent_host, role.parent)
            }
            None => (host, id()),
        };
        desk.ask_about(&target_host, &target, quote);
        desk.stage().reveal_main_composer();
        field.focus();
    };
    let card_status = move |on: Host, child: &SessionId| {
        let summary = on.session(child)?;
        Some(RoleCardStatus {
            state: shown_state(&summary),
            says: SharedString::from(summary.says),
            viewing: desk.stage().is_beside(&on, child),
            read_only: summary.role.as_ref().is_some_and(|role| role.access == SidecarAccess::ReadOnly),
            blocked: on.read_only_blocks(child).is_some(),
        })
    };
    let started_on = move |card: &SpawnedCard| match card.here {
        true => Some(host),
        false => desk.hosts().into_iter().find(|on| on.connected() && on.answers_to(&card.computer)),
    };
    provide_context(StartedCards {
        status: Rc::new(move |card: &SpawnedCard| card_status(started_on(card)?, &card.child)),
        open: Rc::new(move |card: &SpawnedCard| {
            let Some(on) = untracked(|| started_on(card)) else { return };
            // In this order, as opening it can bring its side chat back up over it.
            desk.open_on(&on, &card.child);
            desk.stage().reveal_main_composer();
        }),
    });
    let team_root_host = move || {
        let meta = of().team?;
        let root_host = meta.root_host.as_ref().and_then(|id| desk.host_by_id(id)).unwrap_or(host);
        Some((root_host, meta.root))
    };
    provide_context(TeamBoardCards {
        // The panel shows the team of the session in Main, which this one may not be.
        has_board: Rc::new(move || team_root_host().is_some_and(|team| desk.open_session_team_root() == Some(team))),
        board_beside: Rc::new(move |seq| {
            if in_stage {
                return false;
            }
            // A post the Board does not show, as one it filters out or that aged past its 100-post
            // window, falls back to a full standalone card.
            let Some((_, root)) = team_root_host() else { return false };
            seq.is_some_and(|seq| desk.stage().is_team_post_beside(&root, seq))
        }),
        open_post: Rc::new(move |seq| {
            if let Some((_, root)) = untracked(team_root_host) {
                desk.stage().open_team_board_post(root, seq);
            }
        }),
        hovered_post: Rc::new(move || {
            let (_, root) = team_root_host()?;
            desk.stage().hovered_team_post(&root)
        }),
        set_hovered_post: Rc::new(move |seq| {
            let target = seq.and_then(|seq| untracked(team_root_host).map(|(_, root)| (root, seq)));
            desk.stage().set_hovered_team_post(target);
        }),
        flashed_post: Rc::new(move || {
            let (_, root) = team_root_host()?;
            desk.stage().flashed_team_post(&root)
        }),
        self_handles: Rc::new(move || {
            let session = of();
            let mut handles = vec![session.id.0];
            if session.team.as_ref().is_some_and(|team| team.is_root) {
                handles.push("root".to_owned());
            }
            handles
        }),
        known_handles: Rc::new(move || match team_root_host() {
            Some((root_host, root)) => match root_host.team_for(&root) {
                Some(snap) => known_board_handles(&snap),
                None => BOARD_BUILTIN_HANDLES
                    .iter()
                    .map(|s| (*s).to_owned())
                    .chain(std::iter::once(root.0.to_ascii_lowercase()))
                    .collect(),
            },
            None => BOARD_BUILTIN_HANDLES.iter().map(|s| (*s).to_owned()).collect(),
        }),
    });
    provide_context(RoleCards {
        status: Rc::new(move |child: &SessionId, remote_host: Option<&icebow_proto::HostId>| {
            let on = match remote_host {
                Some(id) => desk.host_by_id(id).filter(|h| h.connected())?,
                None => host,
            };
            card_status(on, child)
        }),
        open: Rc::new(move |child: &SessionId, remote_host: Option<&icebow_proto::HostId>| {
            let target_host = match remote_host {
                Some(id) => {
                    let Some(target) = untracked(|| desk.host_by_id(id).filter(|h| h.connected())) else {
                        return;
                    };
                    target
                }
                None => host,
            };
            desk.open_sidecar(&target_host, child);
        }),
        set_access: Rc::new(
            move |child: &SessionId, remote_host: Option<&icebow_proto::HostId>, access: SidecarAccess, retry: bool| {
                let target_host = match remote_host {
                    Some(id) => {
                        let Some(target) = untracked(|| desk.host_by_id(id).filter(|h| h.connected())) else {
                            host.say(tr("app.sessions_feed.that_computer_is_offline_right_now"));
                            return;
                        };
                        target
                    }
                    None => host,
                };
                if !target_host.ask(Call::SetSidecarAccess { session: child.clone(), access, retry }) {
                    target_host.say(tr("common.host_did_not_hear"));
                    return;
                }
                if retry {
                    desk.open_sidecar(&target_host, child);
                }
            },
        ),
        reachable: Rc::new(move |id: &icebow_proto::HostId| desk.host_by_id(id).is_some_and(|h| h.connected())),
        has_main: Rc::new(move || of().role.is_some()),
        send_to_main: Rc::new(move |words: &str| {
            let trimmed = words.trim();
            if trimmed.is_empty() {
                return;
            }
            let Some(role) = untracked(of).role else {
                return;
            };
            quote_in_main(icebow_proto::Quote::sidecar(&role.handle, trimmed));
        }),
    });
    let page = element_ref();
    let hand_back = if in_stage { HandBack::provide(page) } else { None };
    let draft_hint = when(
        move || {
            let s = of();
            s.turns == 0 && s.role.is_none()
        },
        move || {
            note(move || {
                SharedString::from(
                    "Working in the right pane \u{2014} reply there, or quote a reply in Main when \
                     you\u{2019}re ready to start.",
                )
            })
            .test_id("draft-role-hint")
        },
    );
    provide_context(host.clock());
    let detail = view()
        .gap_4()
        .style_when(move || syncing.get(), |s| s.hidden())
        .child(draft_hint)
        .child(history(
            move || blocks.with(|blocks| Rc::clone(&blocks.0)),
            Some(Rc::new(Known::in_session(desk, host, id))),
            quote_in_main,
            move |all, first| host.show_pictures(all, first, Some(id())),
            move |going: Going| {
                if let Going::File(path) = going {
                    desk.stage().open_file_in_stage(host, &id(), path.as_ref());
                    return;
                }
                if let Going::Picture { all, at } = going {
                    let pictures = all.into_iter().map(|picture| (picture.name, picture.address)).collect();
                    host.show_pictures(pictures, at, Some(id()));
                    return;
                }
                if let Going::Canvas { producer, id: canvas_id } = going {
                    let scope = icebow_proto::CanvasScope::Session { session: id() };
                    desk.stage().open(SurfaceId::canvas_scoped(&scope, producer.as_ref(), canvas_id.as_ref()));
                    return;
                }
                if let Going::PluginCardAction { ref plugin, ref open_canvas, .. } = going
                    && !open_canvas.is_empty()
                {
                    desk.stage().open(SurfaceId::canvas_scoped(
                        &icebow_proto::CanvasScope::Host,
                        plugin.as_ref(),
                        open_canvas.as_ref(),
                    ));
                }
                if let Going::Rewind { to, .. } = going
                    && host.rewinds_files()
                    && untracked(of).changes.is_some()
                {
                    ask_how_far_back(move |files| host.go_back(Going::Rewind { to, files }));
                    return;
                }
                let edits = matches!(going, Going::Edit(..));
                host.go_back(going);
                if edits {
                    field.focus();
                }
            },
            move |command| host.run(&id(), command),
            move |plan| desk.stage().read_plan_in_stage(host, &id(), plan),
        ))
        .child(quiet_banner)
        .child(stopped)
        .child(failover_offer)
        .child(request())
        .child(ci_offer)
        .child(pr_offer)
        .child(pr_watch_offer)
        .child(moving::under(desk, host, of))
        .child(queued(host, id, move || live() || of().retrying(), move || moving::on_its_way_to(desk, &of())));
    let hide_latest = move || {
        quoting.active()
            || sought().is_some()
            || (!in_stage && desk.drafts().quotes().with(|quotes| !quotes.is_empty()))
    };
    let feed = if in_stage {
        let looked = move || {
            if let Some(hand_back) = hand_back {
                hand_back.look();
            }
        };
        following_in_stage(unfolded(detail), sent, live, hide_latest, looked).into_element()
    } else {
        following(reading, unfolded(detail), sent, live, hide_latest).into_element()
    };
    view()
        .element_ref(&page)
        .flex_1()
        .min_h(px(0.0))
        .relative()
        .child(feed)
        .child(marks.map(|marks| marks.rail(move || is_active() && state() == SessionState::Running)))
        .child(when(
            move || sought().is_some(),
            move || {
                find::bar(
                    finding,
                    move || sought().unwrap_or_default(),
                    move |typed| desk.find(&host, &id(), Some(typed)),
                    move || desk.find(&host, &id(), None),
                    move || desk.find_asked(),
                )
            },
        ))
        .child(when(
            move || syncing.get(),
            move || {
                waiting(move || {
                    if !host.connected() && host.offline_settled() {
                        tr("app.sessions_feed.available_when_online")
                    } else {
                        tr("app.sessions_feed.opening")
                    }
                })
            },
        ))
        .into_element()
}

fn queued(
    host: Host,
    id: impl Fn() -> SessionId + Copy + 'static,
    live: impl Fn() -> bool + Copy + 'static,
    moves_to: impl Fn() -> Option<SharedString> + Copy + 'static,
) -> impl IntoElement {
    let held = move || {
        let session = host.session(&id()).map(|session| session.held).unwrap_or_default();
        session
            .into_iter()
            .map(|held| Waiting { key: held.id.into(), text: said(icebow_proto::clean_message_text(&held.text)) })
            .collect::<Vec<_>>()
    };
    when(
        move || !held().is_empty(),
        move || {
            let heading = move || {
                if let Some(name) = moves_to() {
                    return tr_args("app.moving.goes_out_once_on_name", &[("name", &name)]);
                }
                if live() {
                    return tr("app.sessions_feed.next_once_this_turn_ends");
                }
                host.session(&id())
                    .and_then(|s| s.held.into_iter().next()?.error)
                    .map(SharedString::from)
                    .unwrap_or_else(|| tr("app.sessions_feed.waiting_to_be_sent"))
            };
            let send = when(
                move || !live() && moves_to().is_none(),
                move || {
                    row(button(Variant::Default, Size::Sm, Tr("app.sessions_feed.send_now"))
                        .on_press(move || host.command(Call::Release { session: id() }))
                        .nav_focus_scoped(NavZone::Session, 10, 20, false, move || {
                            host.command(Call::Release { session: id() });
                            true
                        }))
                },
            );
            waiting_list(
                heading,
                held,
                move |key: &SharedString| host.command(Call::Withdraw { session: id(), held: key.to_string() }),
                send,
            )
        },
    )
}

pub(super) fn open_session_link(
    desk: Desk,
    host: Host,
    session: Option<SessionId>,
    url: &str,
    message: Option<&str>,
    modifiers: Modifiers,
) -> bool {
    let browser = if matches!(os(), nsh_core::platform::Os::Ios | nsh_core::platform::Os::MacOs) {
        modifiers.cmd
    } else {
        modifiers.ctrl || modifiers.cmd
    };
    if file::is_file_link(url) {
        if let Some(session) = session {
            if browser && !host.elsewhere() {
                host.open_file(&session, url);
            } else if browser && host.elsewhere() && is_desktop() {
                desk.open_remote_path(host, &session, url, None, None);
            } else {
                desk.stage().open_file_in_stage(host, &session, url);
            }
            return true;
        }
        return false;
    }
    preview::handle_localhost_link(desk, host, session, url, message)
}

/// Asks whether going back to a message takes back only the conversation, or the files with it.
fn ask_how_far_back(go: impl FnOnce(bool) + 'static) {
    spawn(async move {
        let answer = nsh_base::alert_dialog()
            .title(tr("sessions.rewind.title"))
            .description(tr("sessions.rewind.about"))
            .cancel("cancel", tr("common.cancel"))
            .action("conversation", tr("sessions.rewind.conversation"))
            .destructive("files", tr("sessions.rewind.files"))
            .show()
            .await;
        match answer.ok().and_then(|answer| answer.action).as_deref() {
            Some("conversation") => go(false),
            Some("files") => go(true),
            _ => {}
        }
    });
}
