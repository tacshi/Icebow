//! The client over a line that blocks: one thread reads it, one writes to it, and one watches for
//! a host gone quiet.

use std::{
    io::{Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    time::Duration,
};

use web_time::Instant;

use icebow_link::{DialCancel, DialError, Doors, Line};
use icebow_proto::{Call, Frame, Hello, Reader, agree, try_encode_wire};
use serde_json::Value;

use super::{
    Asking, BestEffortSend, Host, Keeper, NO_ANSWER, NOT_OPEN, Next, Out, Shared, SubscribeMode, UNANSWERED, VERSIONS,
    emit,
    frames::next,
    patience::{ANSWERS, SLEEP_JUMP_THRESHOLD, wall_now_ms},
};
use crate::{
    link::{Link, Update},
    pair,
};

/// Writes to the line by the thread that does.
pub(super) type Says = SyncSender<Vec<u8>>;

/// Where the answer to a call goes.
pub(super) type Reply = SyncSender<Result<Value, String>>;

/// Runs the client on a thread of its own.
pub(super) fn start(keeper: Keeper) {
    std::thread::spawn(move || keeper.keep());
}

/// Looks whether the host is still there, once this device is awake again.
pub(super) fn awake(shared: Arc<Shared>) {
    std::thread::spawn(move || {
        shared.doors.reopen();
        shared.look_again();
    });
}

pub(super) fn ask(shared: &Shared, call: Call, timeout: Duration) -> Result<Value, String> {
    let (reply, answer) = sync_channel(1);
    if shared.awaited(call, Asking::Reply(reply)).is_none() {
        return Err(NOT_OPEN.to_owned());
    }
    answer.recv_timeout(timeout).map_err(|_| NO_ANSWER.to_owned())?
}

pub(super) async fn answer(shared: Arc<Shared>, call: Call, timeout: Duration) -> Result<Value, String> {
    let (tell, told) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || drop(tell.send(ask(&shared, call, timeout))));
    told.await.map_err(|_| UNANSWERED.to_owned())?
}

/// Where this device reaches the result that `host` serves at `port` of its own.
pub(super) fn result_at(host: &Host, doors: &Doors, port: u16, path: &str) -> Option<String> {
    let port = match host {
        Host::Here(_) => port,
        Host::Linked { .. } => doors.to(port).ok()?,
    };
    Some(format!("http://127.0.0.1:{port}/{path}"))
}

struct TrackingRead {
    inner: Box<dyn Read + Send>,
    epoch: Instant,
    last_read_ms: Arc<AtomicU64>,
    last_read_wall_ms: Arc<AtomicU64>,
    wall_now_ms: fn() -> u64,
    read_activity: Arc<AtomicU64>,
    shared: Arc<Shared>,
}

impl Read for TrackingRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            let ms = self.epoch.elapsed().as_millis().min(u64::MAX as u128) as u64;
            self.last_read_ms.store(ms.max(1), Ordering::Release);
            self.last_read_wall_ms.store((self.wall_now_ms)(), Ordering::Release);
            self.read_activity.fetch_add(1, Ordering::Release);
            // Only wake the watchdog thread while a keepalive or `look_again` probe is actively
            // waiting for a reply; normal streaming lets the watchdog sleep to its deadline.
            if self.shared.watchdog_probing.load(Ordering::Acquire) > 0 {
                self.shared.notify_watchdog();
            }
        }
        Ok(n)
    }
}

struct SetOnDrop {
    flag: Arc<AtomicBool>,
    shared: Arc<Shared>,
}

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.flag.store(true, Ordering::Release);
        self.shared.notify_watchdog();
    }
}

struct ClearDialCancel<'a>(&'a Mutex<Option<DialCancel>>);

impl Drop for ClearDialCancel<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

struct ClearProbeGen<'a>(&'a AtomicU64, u64);

impl Drop for ClearProbeGen<'_> {
    fn drop(&mut self) {
        let _ = self.0.compare_exchange(self.1, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

struct ProbingGuard<'a>(&'a AtomicU64);

impl<'a> ProbingGuard<'a> {
    fn enter(counter: &'a AtomicU64) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(counter)
    }
}

impl Drop for ProbingGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Shared {
    fn wait_watchdog(&self, duration: Duration, mut stop: impl FnMut() -> bool) {
        if duration.is_zero() || stop() {
            return;
        }
        let guard = self.wd_lock.lock().unwrap_or_else(|p| p.into_inner());
        let seen = *guard;
        if stop() {
            return;
        }
        let _ = self.wd_cv.wait_timeout_while(guard, duration, |epoch| *epoch == seen && !stop());
    }

    pub(super) fn look_again(&self) {
        self.look_again_within(ANSWERS);
    }

    pub(super) fn look_again_within(&self, budget: Duration) {
        let (conn_gen, has_out, has_send) = {
            let out = self.out.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let conn_gen = self.conn_gen.load(Ordering::Acquire);
            match out.as_ref() {
                Some(o) => (conn_gen, true, o.send.is_some()),
                None => (conn_gen, false, false),
            }
        };
        if !has_out {
            self.wake_keeper(true);
            return;
        }
        if self.probing_gen.swap(conn_gen, Ordering::AcqRel) == conn_gen {
            return;
        }
        let _clear_probe = ClearProbeGen(&self.probing_gen, conn_gen);
        let heard = self.heard.load(Ordering::Relaxed);
        let read_activity = self.read_activity.load(Ordering::Acquire);
        let probe = if has_send { self.probe_connection(true) } else { BestEffortSend::Disconnected };
        if has_send && matches!(probe, BestEffortSend::Disconnected) {
            if self.conn_gen.load(Ordering::Acquire) == conn_gen {
                self.wake_keeper(true);
            }
            return;
        }
        let _probing = ProbingGuard::enter(&self.watchdog_probing);
        let asked = Instant::now();
        let retry_at = budget / 2;
        let mut retried = !has_send;
        loop {
            if self.conn_gen.load(Ordering::Acquire) != conn_gen {
                return;
            }
            if self.heard.load(Ordering::Relaxed) != heard
                || self.read_activity.load(Ordering::Acquire) != read_activity
            {
                return;
            }
            let elapsed = asked.elapsed();
            if elapsed >= budget {
                break;
            }
            if !retried && elapsed >= retry_at {
                retried = true;
                let _ = self.probe_connection(false);
            }
            let next_target = if !retried { retry_at } else { budget };
            let wait = next_target.saturating_sub(asked.elapsed());
            self.wait_watchdog(wait, || {
                self.conn_gen.load(Ordering::Acquire) != conn_gen
                    || self.heard.load(Ordering::Relaxed) != heard
                    || self.read_activity.load(Ordering::Acquire) != read_activity
            });
        }
        self.hang_up_gen(conn_gen, true);
    }
}

impl Keeper {
    pub(super) fn keep(mut self) {
        if let Some(name) = self.kept().and_then(|home| icebow_link::host_name(home)) {
            emit(&self.hear, Update::Host(name));
        }
        self.emit_link(Link::Connecting);
        let mut failures: u32 = 0;
        while !self.closed() {
            let heard = self.shared.heard.load(Ordering::Relaxed);
            let link = self.connection().unwrap_or_else(Link::Lost);
            let delay = match self.ended(link, heard, &mut failures) {
                Next::Closed => return,
                Next::Again => continue,
                Next::After(delay) => delay,
            };
            let guard = self.shared.wake_lock.lock().unwrap_or_else(|p| p.into_inner());
            let seen_epoch = *guard;
            let (guard, _) = self
                .shared
                .wake_cv
                .wait_timeout_while(guard, delay, |epoch| {
                    *epoch == seen_epoch && !self.closed() && !self.shared.again.load(Ordering::Relaxed)
                })
                .unwrap_or_else(|p| p.into_inner());
            if *guard != seen_epoch {
                failures = 0;
            }
        }
    }

    fn reach(&mut self) -> Result<Line, Link> {
        match self.host.clone() {
            Host::Here(home) => icebow_link::reach_locally(&home).map_err(|_| Link::NoHost),
            Host::Linked { home, name, .. } => {
                let code = self.shared.code.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
                if let Some(code) = code {
                    let paired = pair::given(&code).and_then(|given| pair::pair(&given, &name, |_| Ok(home.clone())));
                    if let Err(why) = paired {
                        emit(&self.hear, Update::Refused(why));
                    }
                }
                let now = icebow_link::host_of(&home);
                if self.dialed.is_some() && self.dialed != now {
                    self.start_over();
                }
                self.dialed = now;
                let cancel = DialCancel::new();
                {
                    let mut slot = self.shared.dial_cancel.lock().unwrap_or_else(|p| p.into_inner());
                    if self.closed() {
                        return Err(Link::Unreachable);
                    }
                    *slot = Some(cancel.clone());
                }
                let dialed = {
                    let _clear_cancel = ClearDialCancel(&self.shared.dial_cancel);
                    icebow_link::dial_until(&home, &cancel)
                };
                match dialed {
                    Ok(line) => Ok(line),
                    Err(DialError::Unpaired) => {
                        self.start_over();
                        Err(Link::Unpaired)
                    }
                    Err(DialError::Unreachable) => Err(Link::Unreachable),
                    Err(DialError::Device(why)) => Err(Link::Lost(format!("This device could not start: {why}."))),
                }
            }
        }
    }

    fn connection(&mut self) -> Result<Link, String> {
        let line = match self.reach() {
            Ok(line) => line,
            Err(link) => return Ok(link),
        };
        self.run_line(line)
    }

    pub(super) fn run_line(&mut self, line: Line) -> Result<Link, String> {
        let Line { read: raw_stream, write, hang_up, way } = line;
        let epoch = Instant::now();
        let last_read_ms = Arc::new(AtomicU64::new(0));
        let last_read_wall_ms = Arc::new(AtomicU64::new(0));
        let mut stream = TrackingRead {
            inner: raw_stream,
            epoch,
            last_read_ms: Arc::clone(&last_read_ms),
            last_read_wall_ms: Arc::clone(&last_read_wall_ms),
            wall_now_ms: self.watchdog.wall_now_ms,
            read_activity: Arc::clone(&self.shared.read_activity),
            shared: Arc::clone(&self.shared),
        };
        let hang_up: Arc<dyn Fn() + Send + Sync> = hang_up.into();
        let mut write = write;
        let (send, queued) = std::sync::mpsc::sync_channel::<Vec<u8>>(256);
        let stop = hang_up.clone();
        let conn_done = Arc::new(AtomicBool::new(false));
        let _mark_conn_done = SetOnDrop { flag: Arc::clone(&conn_done), shared: Arc::clone(&self.shared) };
        let subscribe_synced = Arc::new(AtomicBool::new(matches!(self.subscribe, SubscribeMode::None)));
        self.subscribe_synced = Some(Arc::clone(&subscribe_synced));
        self.shared.subscribe_full.store(matches!(self.subscribe, SubscribeMode::Full), Ordering::Release);
        self.shared.subscribe_synced.store(false, Ordering::Release);
        let conn_gen = {
            let mut out = self.shared.out.lock().unwrap_or_else(|p| p.into_inner());
            if self.closed() {
                hang_up();
                return Err(UNANSWERED.into());
            }
            let next_gen = self.shared.conn_gen.fetch_add(1, Ordering::AcqRel).wrapping_add(1).max(1);
            // Publish the shutdown handle before waiting for the handshake.
            *out = Some(Out { send: None, hang_up: hang_up.clone() });
            next_gen
        };
        let is_local = matches!(self.host, Host::Here(_));
        let ours = Hello::ours(env!("CARGO_PKG_VERSION"));
        let hello = serde_json::to_value(Frame::Hello(ours.clone())).map_err(|e| e.to_string())?;
        let hello_bytes = try_encode_wire(&hello, false).map_err(|e| e.to_string())?;
        let asked_ms = wall_now_ms();
        if write.write_all(&hello_bytes).is_err() {
            hang_up();
            return if is_local { Ok(Link::NoHost) } else { Err("The connection to the host was lost.".to_owned()) };
        }
        let handshake_done = Arc::new(AtomicBool::new(false));
        let subscribe_stalled = Arc::new(AtomicBool::new(false));
        {
            let shared = Arc::clone(&self.shared);
            let done = Arc::clone(&handshake_done);
            let synced = Arc::clone(&subscribe_synced);
            let stalled = Arc::clone(&subscribe_stalled);
            let finished = Arc::clone(&conn_done);
            let last_read = Arc::clone(&last_read_ms);
            let last_read_wall = Arc::clone(&last_read_wall_ms);
            let timeout_hangup = hang_up.clone();
            let cfg = self.watchdog;
            let custom_clock = !std::ptr::fn_addr_eq(cfg.wall_now_ms, wall_now_ms as fn() -> u64);
            let mut baseline_wall_ms = (cfg.wall_now_ms)();
            let mut last_tick_mono = Instant::now();
            let mut last_tick_wall_ms = baseline_wall_ms;
            std::thread::spawn(move || {
                let deadline = Instant::now() + cfg.hello_timeout;
                while !done.load(Ordering::Acquire) && !finished.load(Ordering::Acquire) {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    shared
                        .wait_watchdog(remaining, || done.load(Ordering::Acquire) || finished.load(Ordering::Acquire));
                }
                if !done.load(Ordering::Acquire) {
                    if !finished.load(Ordering::Acquire) {
                        timeout_hangup();
                    }
                    return;
                }
                let mut baseline_ms = epoch.elapsed().as_millis().min(u64::MAX as u128) as u64;
                while !finished.load(Ordering::Acquire) {
                    let now_ms = epoch.elapsed().as_millis().min(u64::MAX as u128) as u64;
                    let last_ms = last_read.load(Ordering::Acquire).max(baseline_ms);
                    let mono_idle = Duration::from_millis(now_ms.saturating_sub(last_ms));

                    // `Instant` pauses during iOS/macOS OS sleep (`CLOCK_UPTIME_RAW`), so compare
                    // both wall-clock idle and per-tick wall-vs-monotonic drift to detect sleep
                    // even if a stale buffered byte arrived on wake.
                    let now_wall_ms = (cfg.wall_now_ms)();
                    let tick_mono = last_tick_mono.elapsed();
                    let tick_wall = Duration::from_millis(now_wall_ms.saturating_sub(last_tick_wall_ms));
                    last_tick_mono = Instant::now();
                    last_tick_wall_ms = now_wall_ms;
                    let sleep_jump = tick_wall.saturating_sub(tick_mono) >= SLEEP_JUMP_THRESHOLD;

                    let last_wall = last_read_wall.load(Ordering::Acquire).max(baseline_wall_ms);
                    let wall_idle = Duration::from_millis(now_wall_ms.saturating_sub(last_wall));

                    let idle = mono_idle.max(wall_idle);

                    if !synced.load(Ordering::Acquire) {
                        if idle >= cfg.subscribe_idle_timeout {
                            stalled.store(true, Ordering::Release);
                            shared.hang_up_gen(conn_gen, true);
                            return;
                        }
                        let wait = cfg.subscribe_idle_timeout.saturating_sub(idle);
                        let wait = if custom_clock { wait.min(cfg.poll_interval) } else { wait };
                        shared
                            .wait_watchdog(wait, || finished.load(Ordering::Acquire) || synced.load(Ordering::Acquire));
                        continue;
                    }

                    let effective_keepalive = cfg.quiet(is_local, shared.background.load(Ordering::Acquire));

                    if sleep_jump || idle >= effective_keepalive {
                        let woke_from_sleep = sleep_jump
                            || (wall_idle >= effective_keepalive
                                && wall_idle.saturating_sub(mono_idle) >= SLEEP_JUMP_THRESHOLD);
                        let _probing = ProbingGuard::enter(&shared.watchdog_probing);
                        let before_activity = shared.read_activity.load(Ordering::Acquire);
                        if matches!(shared.probe_connection(woke_from_sleep), BestEffortSend::Disconnected) {
                            return;
                        }
                        let probe_started = Instant::now();
                        let probe_deadline = probe_started + cfg.keepalive_response;
                        let retry_at = cfg.keepalive_response / 2;
                        let mut retried = false;
                        let mut answered = false;
                        loop {
                            if finished.load(Ordering::Acquire) {
                                return;
                            }
                            if shared.read_activity.load(Ordering::Acquire) != before_activity {
                                answered = true;
                                break;
                            }
                            let now = Instant::now();
                            if now >= probe_deadline {
                                break;
                            }
                            if !retried && probe_started.elapsed() >= retry_at {
                                retried = true;
                                if matches!(shared.probe_connection(false), BestEffortSend::Disconnected) {
                                    return;
                                }
                            }
                            let next_at = if !retried { probe_started + retry_at } else { probe_deadline };
                            let wait = next_at.saturating_duration_since(Instant::now());
                            shared.wait_watchdog(wait, || {
                                finished.load(Ordering::Acquire)
                                    || shared.read_activity.load(Ordering::Acquire) != before_activity
                            });
                        }
                        if !answered && !finished.load(Ordering::Acquire) {
                            shared.hang_up_gen(conn_gen, true);
                            return;
                        }
                        baseline_ms = epoch.elapsed().as_millis().min(u64::MAX as u128) as u64;
                        baseline_wall_ms = (cfg.wall_now_ms)();
                        last_tick_mono = Instant::now();
                        last_tick_wall_ms = baseline_wall_ms;
                        continue;
                    }

                    let wait = effective_keepalive.saturating_sub(idle);
                    let wait = if custom_clock { wait.min(cfg.poll_interval) } else { wait };
                    shared.wait_watchdog(wait, || finished.load(Ordering::Acquire));
                }
            });
        }
        let mut reader = Reader::default();
        let hello_frame = next(&mut stream, &mut reader);
        let heard_ms = wall_now_ms();
        handshake_done.store(true, Ordering::Release);
        self.shared.notify_watchdog();
        match hello_frame {
            Ok(Frame::Hello(theirs)) if agree(&ours, &theirs).is_some() => {
                if let Some(way) = way {
                    let hear = self.hear.clone();
                    way.watch_transport(move |transport| {
                        (hear.lock().unwrap_or_else(|p| p.into_inner()))(Update::Transport(Some(transport)));
                    });
                    self.shared.doors.go(way);
                }
                self.greeted(theirs, asked_ms, heard_ms);
            }
            Ok(Frame::Bye { reason }) => {
                hang_up();
                return Err(reason);
            }
            Ok(_) => {
                hang_up();
                return Err(VERSIONS.into());
            }
            Err(why) => {
                hang_up();
                return if is_local { Ok(Link::NoHost) } else { Err(why) };
            }
        }
        std::thread::Builder::new()
            .name("icebow writer".into())
            .spawn(move || {
                for bytes in queued {
                    if write.write_all(&bytes).is_err() {
                        stop();
                        break;
                    }
                }
            })
            .map_err(|why| why.to_string())?;
        {
            let mut out = self.shared.out.lock().unwrap_or_else(|p| p.into_inner());
            let Some(out) = out.as_mut() else { return Err(UNANSWERED.into()) };
            out.send = Some(send);
        }
        self.shared.heard.fetch_add(1, Ordering::Relaxed);
        self.begin()?;
        loop {
            let frame = match next(&mut stream, &mut reader) {
                Ok(frame) => frame,
                Err(why) => {
                    if subscribe_stalled.load(Ordering::Acquire) {
                        // `Hello` already succeeded, so the host is alive; report a transient
                        // drop (`Link::Lost` + reconnect) rather than `Link::NoHost` so the app
                        // does not spawn a duplicate `icebowd start`.
                        return Err("Timed out waiting for the host's initial state.".to_owned());
                    }
                    return Err(why);
                }
            };
            self.take(frame)?;
        }
    }
}
