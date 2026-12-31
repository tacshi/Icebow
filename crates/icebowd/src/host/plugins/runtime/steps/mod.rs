//! Live turn steps for a plugin subprocess (`sessions.follow`, `sessions.unfollow`, `plugin.steps`).
//!
//! Nothing is persisted: following lives only as long as the plugin's process and stops immediately
//! when the plugin is disabled, reloaded, or exits. Each followed session is pushed at most once a
//! second with its latest `sessions.steps` answer (skipping intermediate changes), while a turn's
//! end is always delivered once with its final state — even if the next turn has already begun or a
//! transient read failed. Writing waits on the child's stdin pipe so a plugin that stops reading
//! cannot grow host memory.

#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use icebow_proto::{Event, SessionId, SessionState};
use serde_json::{Value, json};
use tokio::{
    sync::{Notify, broadcast, oneshot, watch},
    time::Instant,
};

use crate::host::shared::{Change, Shared};

/// The most sessions one plugin process may follow at once.
const MOST_FOLLOWED: usize = 32;
/// How often a single session may notify the plugin while a turn is under way.
const PACE: Duration = Duration::from_secs(1);
/// Capacity of the internal change-nudge channel (e.g. turn-origin updates).
const NUDGE_CAPACITY: usize = 256;

/// Reads the `sessions.steps` payload for `turn`, or the latest turn when `None`.
pub(super) type StepReader = Arc<dyn Fn(&SessionId, Option<u64>) -> Result<Option<Value>> + Send + Sync>;
/// Pushes one `plugin.steps` notification onto the plugin's stdin and signals once the pipe accepts it.
pub(super) type StepNotifier = Arc<dyn Fn(&SessionId, &Option<Value>) -> Option<oneshot::Receiver<()>> + Send + Sync>;

fn held<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

fn is_ended(turn: &Option<Value>) -> bool {
    !matches!(turn.as_ref().and_then(|t| t["state"].as_str()), Some("running" | "waiting"))
}

fn active_turn_number(turn: &Option<Value>) -> Option<u64> {
    (!is_ended(turn)).then(|| turn.as_ref().and_then(|t| t["number"].as_u64())).flatten()
}

/// Host-wide coordinator for live-step followers across all plugins.
pub(in crate::host::plugins) struct Steps {
    shared: Arc<Shared>,
    nudges: broadcast::Sender<SessionId>,
    pace: Duration,
}

impl Steps {
    pub(in crate::host::plugins) fn new(shared: Arc<Shared>) -> Self {
        Self::with_pace(shared, PACE)
    }

    fn with_pace(shared: Arc<Shared>, pace: Duration) -> Self {
        let (nudges, _) = broadcast::channel(NUDGE_CAPACITY);
        Self { shared, nudges, pace }
    }

    /// Tells followers that `session`'s `sessions.steps` answer may have changed outside `Shared`
    /// (for example when `turn_origin` is attached as a turn begins).
    pub(in crate::host::plugins) fn changed(&self, session: &SessionId) {
        let _ = self.nudges.send(session.clone());
    }

    fn subscribe(&self) -> (broadcast::Receiver<Change>, broadcast::Receiver<SessionId>) {
        (self.shared.listen(), self.nudges.subscribe())
    }
}

struct Followed {
    last_sent: Option<Value>,
    last_sent_at: Option<Instant>,
    retry_at: Option<Instant>,
    dirty_rev: u64,
    pending: bool,
    urgent: bool,
    armed: bool,
}

impl Followed {
    fn new() -> Self {
        Self {
            last_sent: None,
            last_sent_at: None,
            retry_at: None,
            dirty_rev: 0,
            pending: false,
            urgent: false,
            armed: false,
        }
    }
}

enum Ready {
    Now(SessionId, u64, Option<u64>),
    Wait(Option<Instant>),
}

enum SendOutcome {
    Skip,
    Queued(oneshot::Receiver<()>),
    Closed,
}

struct FollowState {
    plugin: String,
    all: Arc<Steps>,
    read: StepReader,
    notify: StepNotifier,
    stopped: watch::Receiver<bool>,
    closed: watch::Receiver<bool>,
    wake: Notify,
    entries: Mutex<HashMap<SessionId, Followed>>,
    started: AtomicBool,
}

impl FollowState {
    fn is_ended(&self) -> bool {
        *self.stopped.borrow() || *self.closed.borrow()
    }

    fn mark_session(&self, session: &SessionId, urgent: bool, observed_turn: Option<u64>) {
        let mut entries = held(&self.entries);
        if let Some(entry) = entries.get_mut(session) {
            let turn_advanced = matches!(
                (active_turn_number(&entry.last_sent), observed_turn),
                (Some(prev), Some(now)) if now != prev
            );
            entry.dirty_rev = entry.dirty_rev.wrapping_add(1);
            entry.pending = true;
            entry.urgent |= urgent || turn_advanced;
        }
    }

    fn mark_all(&self) {
        let mut entries = held(&self.entries);
        for entry in entries.values_mut() {
            entry.dirty_rev = entry.dirty_rev.wrapping_add(1);
            entry.pending = true;
            entry.urgent = true;
        }
    }

    fn apply_change(&self, change: Change) {
        match change {
            Change::Shell(Event::Session { session, .. }) => {
                let urgent = !matches!(session.state, SessionState::Running | SessionState::Waiting);
                self.mark_session(&session.id, urgent, Some(session.turns));
            }
            Change::Shell(Event::Gone { id, .. }) => self.mark_session(&id, true, None),
            Change::Item { session, .. } | Change::Busy { session, .. } => self.mark_session(&session, false, None),
            _ => {}
        }
    }

    fn apply_change_recv(&self, res: Result<Change, broadcast::error::RecvError>) -> bool {
        match res {
            Ok(change) => {
                self.apply_change(change);
                true
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {
                self.mark_all();
                true
            }
            Err(broadcast::error::RecvError::Closed) => false,
        }
    }

    fn apply_nudge_recv(&self, res: Result<SessionId, broadcast::error::RecvError>) -> bool {
        match res {
            Ok(session) => {
                self.mark_session(&session, true, None);
                true
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {
                self.mark_all();
                true
            }
            Err(broadcast::error::RecvError::Closed) => false,
        }
    }

    fn drain_events(
        &self,
        changes: &mut broadcast::Receiver<Change>,
        nudges: &mut broadcast::Receiver<SessionId>,
    ) -> bool {
        loop {
            match changes.try_recv() {
                Ok(change) => self.apply_change(change),
                Err(broadcast::error::TryRecvError::Lagged(_)) => self.mark_all(),
                Err(broadcast::error::TryRecvError::Empty) => break,
                Err(broadcast::error::TryRecvError::Closed) => return false,
            }
        }
        loop {
            match nudges.try_recv() {
                Ok(session) => self.mark_session(&session, true, None),
                Err(broadcast::error::TryRecvError::Lagged(_)) => self.mark_all(),
                Err(broadcast::error::TryRecvError::Empty) => break,
                Err(broadcast::error::TryRecvError::Closed) => return false,
            }
        }
        true
    }

    fn next_ready(&self) -> Ready {
        let now = Instant::now();
        let pace = self.all.pace;
        let mut entries = held(&self.entries);
        let mut best: Option<(Option<Instant>, SessionId, u64, Option<u64>)> = None;
        let mut wait_until: Option<Instant> = None;

        for (session, entry) in entries.iter() {
            if !entry.armed || !entry.pending {
                continue;
            }
            if let Some(retry_at) = entry.retry_at
                && now < retry_at
            {
                wait_until = Some(wait_until.map_or(retry_at, |cur| cur.min(retry_at)));
                continue;
            }
            let ready_at = entry.last_sent_at.map(|at| at + pace);
            let by_pace = ready_at.is_none_or(|at| now >= at);
            let by_end = entry.urgent && !is_ended(&entry.last_sent);
            if by_pace || by_end {
                if !best.as_ref().is_some_and(|(at, _, _, _)| *at <= entry.last_sent_at) {
                    best = Some((
                        entry.last_sent_at,
                        session.clone(),
                        entry.dirty_rev,
                        active_turn_number(&entry.last_sent),
                    ));
                }
            } else if let Some(at) = ready_at {
                wait_until = Some(wait_until.map_or(at, |cur| cur.min(at)));
            }
        }

        if let Some((_, session, rev, prev_turn)) = best {
            if let Some(entry) = entries.get_mut(&session) {
                entry.urgent = false;
                entry.retry_at = None;
            }
            Ready::Now(session, rev, prev_turn)
        } else {
            Ready::Wait(wait_until)
        }
    }

    async fn check_and_send(&self, session: SessionId, rev: u64, prev_turn: Option<u64>) -> SendOutcome {
        let read = self.read.clone();
        let sid = session.clone();
        let fetched = tokio::task::spawn_blocking(move || {
            let current = read(&sid, None)?;
            let cur_turn = current.as_ref().and_then(|t| t["number"].as_u64());
            let prev_end = match (prev_turn, cur_turn) {
                (Some(prev), Some(cur)) if cur != prev => {
                    read(&sid, Some(prev))?.filter(|turn| is_ended(&Some(turn.clone())))
                }
                _ => None,
            };
            Ok::<_, anyhow::Error>((current, prev_end))
        })
        .await;
        let Ok(Ok((current, prev_end))) = fetched else {
            // Keep pending and retry after `pace` so transient read errors never drop an end.
            let mut entries = held(&self.entries);
            if let Some(entry) = entries.get_mut(&session) {
                entry.pending = true;
                entry.retry_at = Some(Instant::now() + self.all.pace);
            }
            return SendOutcome::Skip;
        };

        let mut entries = held(&self.entries);
        if self.is_ended() {
            return SendOutcome::Closed;
        }
        let Some(entry) = entries.get_mut(&session) else {
            return SendOutcome::Skip;
        };
        if !entry.armed {
            return SendOutcome::Skip;
        }

        let now = Instant::now();
        // If a newer turn began before the previous active turn's end was sent, tell that turn's
        // final state first and leave the new turn pending for the next pace interval.
        if let Some(ended_prev) = prev_end
            && prev_turn.is_some()
            && active_turn_number(&entry.last_sent) == prev_turn
        {
            let payload = Some(ended_prev);
            let Some(done) = (self.notify)(&session, &payload) else {
                return SendOutcome::Closed;
            };
            entry.last_sent = payload;
            entry.last_sent_at = Some(now);
            entry.retry_at = None;
            entry.pending = true;
            return SendOutcome::Queued(done);
        }

        let changed_during_read = entry.dirty_rev != rev;
        if current == entry.last_sent {
            entry.pending = changed_during_read;
            return SendOutcome::Skip;
        }

        let ready_by_pace = entry.last_sent_at.is_none_or(|at| now.saturating_duration_since(at) >= self.all.pace);
        let ending_now = is_ended(&current) && !is_ended(&entry.last_sent);
        if !ready_by_pace && !ending_now {
            entry.pending = true;
            return SendOutcome::Skip;
        }

        let Some(done) = (self.notify)(&session, &current) else {
            return SendOutcome::Closed;
        };
        entry.last_sent = current;
        entry.last_sent_at = Some(now);
        entry.retry_at = None;
        entry.pending = changed_during_read;
        SendOutcome::Queued(done)
    }

    async fn run(
        self: Arc<Self>,
        mut changes: broadcast::Receiver<Change>,
        mut nudges: broadcast::Receiver<SessionId>,
    ) {
        let mut stopped = self.stopped.clone();
        let mut closed = self.closed.clone();
        loop {
            if self.is_ended() || !self.drain_events(&mut changes, &mut nudges) || self.is_ended() {
                break;
            }
            match self.next_ready() {
                Ready::Now(session, rev, prev_turn) => match self.check_and_send(session, rev, prev_turn).await {
                    SendOutcome::Skip => {}
                    SendOutcome::Closed => break,
                    SendOutcome::Queued(done) => {
                        let ok = tokio::select! {
                            res = done => res.is_ok(),
                            _ = stopped.wait_for(|gone| *gone) => false,
                            _ = closed.wait_for(|off| *off) => false,
                        };
                        if !ok {
                            break;
                        }
                    }
                },
                Ready::Wait(deadline) => {
                    let sleep = async {
                        match deadline {
                            Some(at) => tokio::time::sleep_until(at).await,
                            None => std::future::pending().await,
                        }
                    };
                    tokio::select! {
                        () = sleep => {}
                        () = self.wake.notified() => {}
                        res = changes.recv() => {
                            if !self.apply_change_recv(res) {
                                break;
                            }
                        }
                        res = nudges.recv() => {
                            if !self.apply_nudge_recv(res) {
                                break;
                            }
                        }
                        _ = stopped.wait_for(|gone| *gone) => break,
                        _ = closed.wait_for(|off| *off) => break,
                    }
                }
            }
        }
        held(&self.entries).clear();
    }
}

/// Live-step subscriptions bound to a single running `PluginProcess`.
pub(super) struct ProcessFollows {
    inner: Arc<FollowState>,
}

impl ProcessFollows {
    /// Handles `sessions.follow` or `sessions.unfollow`, invoking `reply` while holding the
    /// subscription lock so the JSON-RPC response is strictly ordered with `plugin.steps`.
    pub(super) async fn answer(&self, method: &str, params: &Value, reply: impl FnOnce(Result<Value>)) {
        let Some(raw) = params["session"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            reply(Err(anyhow!("`{method}` requires `session`")));
            return;
        };
        let session = SessionId(raw.to_owned());
        match method {
            "sessions.follow" => self.follow(session, reply).await,
            "sessions.unfollow" => self.unfollow(&session, reply),
            _ => reply(Err(anyhow!("Unknown Icebow host method `{method}`."))),
        }
    }

    fn unfollow(&self, session: &SessionId, reply: impl FnOnce(Result<Value>)) {
        let mut entries = held(&self.inner.entries);
        entries.remove(session);
        reply(Ok(json!({})));
    }

    async fn follow(&self, session: SessionId, reply: impl FnOnce(Result<Value>)) {
        if self.inner.is_ended() {
            reply(Err(anyhow!("Plugin `{}` is being stopped.", self.inner.plugin)));
            return;
        }
        self.ensure_task();

        let reserved = self.reserve_follow(&session);
        let (was_present, rev) = match reserved {
            Ok(pair) => pair,
            Err(why) => {
                reply(Err(why));
                return;
            }
        };

        let read = self.inner.read.clone();
        let sid = session.clone();
        let fetched = tokio::task::spawn_blocking(move || read(&sid, None))
            .await
            .context("failed reading session steps")
            .and_then(|res| res);
        let snapshot = match fetched {
            Ok(turn) => turn,
            Err(why) => {
                self.rollback_follow(&session, was_present);
                reply(Err(why));
                return;
            }
        };

        let need_wake = {
            let mut entries = held(&self.inner.entries);
            if self.inner.is_ended() {
                if !was_present {
                    entries.remove(&session);
                }
                reply(Err(anyhow!("Plugin `{}` is being stopped.", self.inner.plugin)));
                return;
            }
            reply(Ok(json!({ "turn": snapshot })));
            if let Some(entry) = entries.get_mut(&session) {
                entry.last_sent = snapshot;
                entry.retry_at = None;
                entry.armed = true;
                entry.pending = entry.dirty_rev != rev;
                if !entry.pending {
                    entry.urgent = false;
                }
                entry.pending
            } else {
                false
            }
        };
        if need_wake {
            self.inner.wake.notify_one();
        }
    }

    fn reserve_follow(&self, session: &SessionId) -> Result<(bool, u64)> {
        let mut entries = held(&self.inner.entries);
        if self.inner.is_ended() {
            bail!("Plugin `{}` is being stopped.", self.inner.plugin);
        }
        if let Some(entry) = entries.get_mut(session) {
            // `armed = false` holds sending during the read without clearing `pending` / `urgent`,
            // so a failed re-follow resumes cleanly on rollback.
            entry.armed = false;
            return Ok((true, entry.dirty_rev));
        }
        if entries.len() >= MOST_FOLLOWED {
            bail!("Plugin `{}` is already following {MOST_FOLLOWED} sessions. Unfollow one first.", self.inner.plugin);
        }
        entries.insert(session.clone(), Followed::new());
        Ok((false, 0))
    }

    fn rollback_follow(&self, session: &SessionId, was_present: bool) {
        let need_wake = {
            let mut entries = held(&self.inner.entries);
            if was_present {
                entries.get_mut(session).is_some_and(|entry| {
                    entry.armed = true;
                    entry.pending
                })
            } else {
                entries.remove(session);
                false
            }
        };
        if need_wake {
            self.inner.wake.notify_one();
        }
    }

    /// Subscribes synchronously before returning so no change during the initial snapshot is lost.
    fn ensure_task(&self) {
        if self.inner.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let (changes, nudges) = self.inner.all.subscribe();
        tokio::spawn(self.inner.clone().run(changes, nudges));
    }
}

/// Per-slot handle that ends live-step delivery when the plugin is disabled, reloaded, or removed.
pub(in crate::host::plugins) struct PluginSteps {
    plugin: String,
    all: Arc<Steps>,
    close_tx: watch::Sender<bool>,
    closed: watch::Receiver<bool>,
}

impl PluginSteps {
    pub(in crate::host::plugins) fn new(plugin: &str, all: Arc<Steps>) -> Self {
        let (close_tx, closed) = watch::channel(false);
        Self { plugin: plugin.to_owned(), all, close_tx, closed }
    }

    pub(in crate::host::plugins) fn close(&self) {
        let _ = self.close_tx.send(true);
    }

    pub(super) fn attach(
        &self,
        read: StepReader,
        notify: StepNotifier,
        stopped: watch::Receiver<bool>,
    ) -> ProcessFollows {
        ProcessFollows {
            inner: Arc::new(FollowState {
                plugin: self.plugin.clone(),
                all: self.all.clone(),
                read,
                notify,
                stopped,
                closed: self.closed.clone(),
                wake: Notify::new(),
                entries: Mutex::default(),
                started: AtomicBool::new(false),
            }),
        }
    }
}
