//! Streams live `rex.data.terminal.v1` bytes (initial `GHOSTSNP` binary snapshot followed by raw
//! PTY output with inline `ESC _ rex1;<nonce>;<json> ESC \` APC control sequences) into a mounted
//! `nsh_base::Terminal` component.
//!
//! To prevent cursor/wrap corruption when multiple Rex clients share one pane at different sizes,
//! the local Ghostty grid always follows the Rex server's authoritative `(cols, rows)` from the
//! initial `GHOSTSNP` snapshot and in-band `rex1` resize frames. Alton only requests a server PTY
//! resize when the user explicitly fits or interacts with the pane (or resizes an already-claimed
//! viewport).

use std::collections::{HashMap, HashSet};

use nsh_base::{Terminal, TerminalApi};
use nsh_core::prelude::*;
use serde_json::Value;

const MAX_BUFFERED_BYTES: usize = 4 * 1024 * 1024;
const MAX_APC_BYTES: usize = 16 * 1024;
const SNAPSHOT_MAGIC: &[u8; 8] = b"GHOSTSNP";

/// Reactive signals owned by [`crate::host::Host`] describing the live Rex terminal stream.
#[derive(Clone, Copy)]
pub(crate) struct RexFeedSignals {
    pub ready: Signal<bool>,
    pub unsupported: Signal<bool>,
    pub text_rev: Signal<u64>,
}

/// Signal mutations accumulated while holding a mutable borrow on [`RexTerminalFeed`], applied
/// only after the borrow is released so subscribers reading `rex_feed` can never re-enter it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RexFeedSignalDelta {
    pub ready: Option<bool>,
    pub unsupported: Option<bool>,
    pub bump_text_rev: bool,
}

impl RexFeedSignalDelta {
    pub(crate) fn apply(self, signals: RexFeedSignals) {
        if let Some(ready) = self.ready
            && signals.ready.get_untracked() != ready
        {
            signals.ready.set(ready);
        }
        if let Some(unsupported) = self.unsupported
            && signals.unsupported.get_untracked() != unsupported
        {
            signals.unsupported.set(unsupported);
        }
        if self.bump_text_rev {
            signals.text_rev.update(|n| *n = n.wrapping_add(1));
        }
    }
}

/// Ordered pieces extracted from a `rex.data.terminal.v1` byte stream so in-band server resize
/// markers apply at the exact byte offset where the server PTY changed size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RexStreamPiece {
    Bytes(Vec<u8>),
    Resize { cols: u16, rows: u16 },
}

/// Streaming parser that splits Rex's inline APC control messages
/// (`ESC _ rex1;<nonce>;<json> ESC \`) out of a live `rex.data.terminal.v1` byte stream while
/// turning `resize` APCs into ordered [`RexStreamPiece::Resize`] events and passing all other
/// VT/ANSI/OSC/Kitty-graphics sequences through untouched.
#[derive(Debug, Clone)]
pub(crate) struct RexApcFilter {
    prefix: Option<Vec<u8>>,
    state: ApcState,
    buf: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApcState {
    Ground,
    SawEsc,
    InApc,
    InApcEsc,
}

impl RexApcFilter {
    pub(crate) fn new(nonce: Option<u64>) -> Self {
        let prefix = nonce.map(|n| format!("rex1;{n};").into_bytes());
        Self { prefix, state: ApcState::Ground, buf: Vec::new() }
    }

    pub(crate) fn push_pieces(&mut self, input: &[u8]) -> Vec<RexStreamPiece> {
        let Some(ref prefix) = self.prefix else {
            return if input.is_empty() { Vec::new() } else { vec![RexStreamPiece::Bytes(input.to_vec())] };
        };
        let mut pieces = Vec::new();
        let mut out = Vec::with_capacity(input.len());
        for &b in input {
            match self.state {
                ApcState::Ground => {
                    if b == 0x1b {
                        self.state = ApcState::SawEsc;
                    } else {
                        out.push(b);
                    }
                }
                ApcState::SawEsc => {
                    if b == b'_' {
                        self.buf.clear();
                        self.state = ApcState::InApc;
                    } else if b == 0x1b {
                        out.push(0x1b);
                    } else {
                        out.push(0x1b);
                        out.push(b);
                        self.state = ApcState::Ground;
                    }
                }
                ApcState::InApc => {
                    if b == 0x1b {
                        self.state = ApcState::InApcEsc;
                    } else if self.buf.len() < MAX_APC_BYTES {
                        self.buf.push(b);
                        // As soon as the prefix clearly doesn't match `rex1;<nonce>;`, flush it
                        // immediately so non-Rex APC payloads (e.g. Kitty graphics) stream
                        // without waiting for ST.
                        let check_len = self.buf.len().min(prefix.len());
                        if self.buf[..check_len] != prefix[..check_len] {
                            out.extend_from_slice(b"\x1b_");
                            out.extend_from_slice(&self.buf);
                            self.buf.clear();
                            self.state = ApcState::Ground;
                        }
                    } else {
                        // Oversized APC; pass through as-is.
                        out.extend_from_slice(b"\x1b_");
                        out.extend_from_slice(&self.buf);
                        out.push(b);
                        self.buf.clear();
                        self.state = ApcState::Ground;
                    }
                }
                ApcState::InApcEsc => {
                    if b == b'\\' {
                        // Complete APC sequence. Handle Rex messages with the exact nonce prefix;
                        // pass everything else through verbatim.
                        if let Some(json_bytes) = self.buf.strip_prefix(prefix.as_slice()) {
                            if let Some((cols, rows)) = parse_rex_resize_apc(json_bytes) {
                                if !out.is_empty() {
                                    pieces.push(RexStreamPiece::Bytes(std::mem::take(&mut out)));
                                }
                                pieces.push(RexStreamPiece::Resize { cols, rows });
                            }
                        } else {
                            out.extend_from_slice(b"\x1b_");
                            out.extend_from_slice(&self.buf);
                            out.extend_from_slice(b"\x1b\\");
                        }
                        self.buf.clear();
                        self.state = ApcState::Ground;
                    } else {
                        // Not ST; keep scanning if still a potential Rex APC, else flush.
                        self.buf.push(0x1b);
                        self.buf.push(b);
                        let check_len = self.buf.len().min(prefix.len());
                        if self.buf[..check_len] != prefix[..check_len] || self.buf.len() >= MAX_APC_BYTES {
                            out.extend_from_slice(b"\x1b_");
                            out.extend_from_slice(&self.buf);
                            self.buf.clear();
                            self.state = ApcState::Ground;
                        } else {
                            self.state = ApcState::InApc;
                        }
                    }
                }
            }
        }
        if !out.is_empty() {
            pieces.push(RexStreamPiece::Bytes(out));
        }
        pieces
    }
}

fn parse_rex_resize_apc(json_bytes: &[u8]) -> Option<(u16, u16)> {
    let val: Value = serde_json::from_slice(json_bytes).ok()?;
    if val["type"].as_str() != Some("resize") {
        return None;
    }
    let scope = val.get("payload").filter(|v| v.is_object()).unwrap_or(&val);
    let cols = scope["cols"]
        .as_u64()
        .or_else(|| scope["columns"].as_u64())
        .and_then(|n| u16::try_from(n).ok())
        .filter(|&n| n > 0)?;
    let rows = scope["rows"].as_u64().and_then(|n| u16::try_from(n).ok()).filter(|&n| n > 0)?;
    Some((cols, rows))
}

struct PendingChunk {
    data: Vec<u8>,
    fresh: bool,
    nonce: Option<u64>,
}

enum StreamPhase {
    Idle,
    AwaitingSnapshot { buf: Vec<u8>, nonce: Option<u64> },
    Streaming { apc: RexApcFilter },
    Unsupported,
}

pub(crate) type RexKey = (String, String, String);

struct MountedTerminal {
    id: u64,
    view: ComponentRef<Terminal>,
    sized: bool,
    viewport_size: Option<(u16, u16)>,
}

/// Outcome of reporting a mounted terminal's measured viewport dimensions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SizedOutcome {
    /// True when this client owns PTY sizing and should emit `Call::RexResize`.
    pub resized: bool,
    /// True when the measured viewport dimensions changed since the previous layout pass.
    pub viewport_changed: bool,
    /// Pending signal updates from flushing buffered chunks on first layout.
    pub signals: RexFeedSignalDelta,
}

struct PaneFeed {
    watched: bool,
    mounted: Option<MountedTerminal>,
    server_size: Option<(u16, u16)>,
    /// True once the user has explicitly claimed sizing (by typing, quick-replying, or resizing),
    /// or while the server already matches our viewport size. Reset to `false` whenever another
    /// Rex client resizes the pane to a different size.
    claimed: bool,
    ready: bool,
    unsupported: bool,
    waiting: Vec<PendingChunk>,
    waiting_bytes: usize,
    phase: StreamPhase,
}

impl Default for PaneFeed {
    fn default() -> Self {
        Self {
            watched: false,
            mounted: None,
            server_size: None,
            claimed: false,
            ready: false,
            unsupported: false,
            waiting: Vec::new(),
            waiting_bytes: 0,
            phase: StreamPhase::Idle,
        }
    }
}

impl PaneFeed {
    fn reset_stream(&mut self) {
        self.waiting.clear();
        self.waiting_bytes = 0;
        self.phase = StreamPhase::Idle;
        self.server_size = None;
        self.claimed = false;
        self.ready = false;
        self.unsupported = false;
    }

    fn viewport_size(&self) -> Option<(u16, u16)> {
        self.mounted.as_ref().and_then(|m| m.viewport_size)
    }

    fn api(&self) -> Option<std::rc::Rc<TerminalApi>> {
        if !self.watched {
            return None;
        }
        let mounted = self.mounted.as_ref()?;
        if !mounted.sized {
            return None;
        }
        mounted.view.api::<TerminalApi>()
    }

    fn record_server_size(&mut self, size: (u16, u16), from_inband_resize: bool) {
        self.server_size = Some(size);
        if self.viewport_size() == Some(size) {
            self.claimed = true;
        } else if from_inband_resize {
            // Another attached Rex client resized the pane; follow them passively instead of
            // fighting over the PTY size.
            self.claimed = false;
        }
    }

    fn apply_pieces(
        &mut self,
        api: &TerminalApi,
        pieces: Vec<RexStreamPiece>,
        is_active: bool,
        delta: &mut RexFeedSignalDelta,
    ) {
        let mut wrote_bytes = false;
        for piece in pieces {
            match piece {
                RexStreamPiece::Bytes(bytes) => {
                    if !bytes.is_empty() {
                        api.write_bytes(&bytes);
                        wrote_bytes = true;
                        if !self.ready {
                            self.ready = true;
                            if is_active {
                                delta.ready = Some(true);
                            }
                        }
                    }
                }
                RexStreamPiece::Resize { cols, rows } => {
                    api.set_grid_size(cols, rows);
                    self.record_server_size((cols, rows), true);
                }
            }
        }
        if wrote_bytes {
            delta.bump_text_rev = true;
        }
    }

    fn apply(
        &mut self,
        api: &TerminalApi,
        data: &[u8],
        fresh: bool,
        nonce: Option<u64>,
        is_active: bool,
        delta: &mut RexFeedSignalDelta,
    ) {
        if fresh {
            if self.unsupported {
                self.unsupported = false;
                if is_active {
                    delta.unsupported = Some(false);
                }
            }
            self.phase = if nonce.is_some() {
                StreamPhase::AwaitingSnapshot { buf: Vec::new(), nonce }
            } else {
                if let Some((cols, rows)) = self.viewport_size() {
                    api.set_grid_size(cols, rows);
                    self.record_server_size((cols, rows), false);
                }
                api.reset();
                // `format: "vt"` fallback snapshots dump styled text without cursor positioning or
                // DECTCEM visibility state, so keep the hardware cursor hidden unless the payload
                // explicitly enables it.
                api.write_bytes(b"\x1b[?25l");
                if data.is_empty() {
                    self.ready = true;
                    if is_active {
                        delta.ready = Some(true);
                    }
                    delta.bump_text_rev = true;
                }
                StreamPhase::Streaming { apc: RexApcFilter::new(None) }
            };
        }

        match &mut self.phase {
            StreamPhase::Idle => {
                let mut apc = RexApcFilter::new(nonce);
                let pieces = apc.push_pieces(data);
                self.phase = StreamPhase::Streaming { apc };
                self.apply_pieces(api, pieces, is_active, delta);
            }
            StreamPhase::AwaitingSnapshot { buf, nonce } => {
                buf.extend_from_slice(data);
                let nonce = *nonce;
                match api.restore_snapshot(buf) {
                    Ok(Some(consumed)) => {
                        let snap_size = api.grid_size();
                        let trailing = buf[consumed..].to_vec();
                        let mut apc = RexApcFilter::new(nonce);
                        let pieces = apc.push_pieces(&trailing);
                        self.phase = StreamPhase::Streaming { apc };
                        self.record_server_size(snap_size, false);
                        self.ready = true;
                        if is_active {
                            delta.ready = Some(true);
                        }
                        delta.bump_text_rev = true;
                        self.apply_pieces(api, pieces, is_active, delta);
                    }
                    Ok(None) => {}
                    Err(()) => {
                        if !buf.starts_with(SNAPSHOT_MAGIC) {
                            let raw = std::mem::take(buf);
                            if let Some((cols, rows)) = self.viewport_size() {
                                api.set_grid_size(cols, rows);
                                self.record_server_size((cols, rows), false);
                            }
                            api.reset();
                            let mut apc = RexApcFilter::new(nonce);
                            let pieces = apc.push_pieces(&raw);
                            self.phase = StreamPhase::Streaming { apc };
                            self.apply_pieces(api, pieces, is_active, delta);
                        } else {
                            buf.clear();
                            self.unsupported = true;
                            if is_active {
                                delta.unsupported = Some(true);
                            }
                            delta.bump_text_rev = true;
                            self.phase = StreamPhase::Unsupported;
                        }
                    }
                }
            }
            StreamPhase::Streaming { apc } => {
                let pieces = apc.push_pieces(data);
                self.apply_pieces(api, pieces, is_active, delta);
            }
            StreamPhase::Unsupported => {}
        }
    }

    fn flush(&mut self, is_active: bool) -> RexFeedSignalDelta {
        let Some(api) = self.api() else { return RexFeedSignalDelta::default() };
        let queued = std::mem::take(&mut self.waiting);
        self.waiting_bytes = 0;
        let mut delta = RexFeedSignalDelta::default();
        for chunk in queued {
            self.apply(&api, &chunk.data, chunk.fresh, chunk.nonce, is_active, &mut delta);
        }
        delta
    }
}

/// Bridges incoming `Update::RexOutput` chunks into all currently mounted Rex terminal widgets
/// (supporting both single-pane and multi-pane split layouts simultaneously).
#[derive(Default)]
pub(crate) struct RexTerminalFeed {
    active_target: Option<RexKey>,
    panes: HashMap<RexKey, PaneFeed>,
    next_mount_id: u64,
}

fn keys_match(a: &RexKey, host_id: &str, session_id: &str, block_id: &str) -> bool {
    (a.0 == host_id || a.0.eq_ignore_ascii_case(host_id)) && a.1 == session_id && a.2 == block_id
}

impl RexTerminalFeed {
    pub(crate) fn set_targets(&mut self, active: Option<RexKey>, watched: &[RexKey], force_reset: bool) -> bool {
        let wanted_set: HashSet<&RexKey> = watched.iter().collect();
        let mut changed = self.active_target != active;
        self.active_target = active;

        for (key, pane) in &mut self.panes {
            let want = wanted_set.contains(key);
            if want {
                if !pane.watched || force_reset {
                    pane.watched = true;
                    pane.reset_stream();
                    changed = true;
                }
            } else if pane.watched {
                pane.watched = false;
                pane.reset_stream();
                changed = true;
            }
        }
        for key in watched {
            if !self.panes.contains_key(key) {
                self.panes.insert(key.clone(), PaneFeed { watched: true, ..Default::default() });
                changed = true;
            }
        }
        // Prune panes that are neither watched nor mounted.
        self.panes.retain(|_, pane| pane.watched || pane.mounted.is_some());
        changed
    }

    #[cfg(test)]
    pub(crate) fn set_target(&mut self, target: Option<RexKey>) -> bool {
        match target {
            Some(key) => {
                let watched = [key.clone()];
                self.set_targets(Some(key), &watched, false)
            }
            None => self.set_targets(None, &[], false),
        }
    }

    pub(crate) fn active_stream_flags(&self) -> (bool, bool) {
        let Some(key) = self.active_target.as_ref() else {
            return (false, false);
        };
        self.panes.get(key).map_or((false, false), |p| (p.ready, p.unsupported))
    }

    fn pane_for(&self, key: &RexKey) -> Option<&PaneFeed> {
        self.panes
            .get(key)
            .or_else(|| self.panes.iter().find(|(k, _)| keys_match(k, &key.0, &key.1, &key.2)).map(|(_, p)| p))
    }

    pub(crate) fn is_ready(&self, key: &RexKey) -> bool {
        self.pane_for(key).is_some_and(|p| p.ready)
    }

    pub(crate) fn is_unsupported(&self, key: &RexKey) -> bool {
        self.pane_for(key).is_some_and(|p| p.unsupported)
    }

    /// Returns the measured viewport size of `key` if mounted and watched.
    pub(crate) fn viewport_size_for(&self, key: &RexKey) -> Option<(u16, u16)> {
        self.pane_for(key).filter(|p| p.watched).and_then(PaneFeed::viewport_size)
    }

    /// Returns the measured viewport size of the active focused pane.
    #[cfg(test)]
    pub(crate) fn viewport_size_for_target(&self) -> Option<(u16, u16)> {
        let target = self.active_target.as_ref()?;
        self.viewport_size_for(target)
    }

    pub(crate) fn mount(&mut self, key: RexKey, view: ComponentRef<Terminal>) -> u64 {
        self.next_mount_id = self.next_mount_id.wrapping_add(1).max(1);
        let id = self.next_mount_id;
        let is_new_active = self.active_target.is_none();
        let entry = self.panes.entry(key.clone()).or_default();
        if is_new_active {
            self.active_target = Some(key);
            entry.watched = true;
        }
        entry.mounted = Some(MountedTerminal { id, view, sized: false, viewport_size: None });
        entry.claimed = false;
        id
    }

    pub(crate) fn unmount(&mut self, mount_id: u64) -> bool {
        let mut found_key = None;
        for (key, pane) in &mut self.panes {
            if pane.mounted.as_ref().is_some_and(|m| m.id == mount_id) {
                pane.mounted = None;
                pane.claimed = false;
                found_key = Some(key.clone());
                break;
            }
        }
        if let Some(key) = found_key {
            if let Some(pane) = self.panes.get(&key)
                && !pane.watched
            {
                self.panes.remove(&key);
            }
            true
        } else {
            false
        }
    }

    /// Records a mounted terminal's viewport cell capacity `(cols, rows)`, flushes any queued
    /// stream chunks, and returns whether the viewport changed and whether this Alton view
    /// currently owns sizing so the server PTY should resize to match the new viewport.
    pub(crate) fn sized(&mut self, mount_id: u64, cols: u16, rows: u16) -> SizedOutcome {
        let Some((key, is_active)) = self.panes.iter().find_map(|(k, p)| {
            p.mounted.as_ref().filter(|m| m.id == mount_id).map(|_| (k.clone(), self.active_target.as_ref() == Some(k)))
        }) else {
            return SizedOutcome::default();
        };
        let Some(pane) = self.panes.get_mut(&key) else {
            return SizedOutcome::default();
        };
        let next = (cols, rows);
        let prev_viewport = pane.mounted.as_ref().and_then(|m| m.viewport_size);
        if let Some(mounted) = pane.mounted.as_mut() {
            mounted.sized = true;
            mounted.viewport_size = Some(next);
        }
        if !pane.watched {
            return SizedOutcome::default();
        }
        let signals = pane.flush(is_active);

        if prev_viewport == Some(next) {
            return SizedOutcome { resized: false, viewport_changed: false, signals };
        }
        // Fit on first layout. After another client resizes, wait for local input to reclaim sizing.
        let previously_in_sync = prev_viewport.is_some() && pane.server_size == prev_viewport;
        if (prev_viewport.is_none() || pane.claimed || previously_in_sync) && pane.server_size != Some(next) {
            pane.claimed = true;
            return SizedOutcome { resized: true, viewport_changed: true, signals };
        }
        SizedOutcome { resized: false, viewport_changed: true, signals }
    }

    /// Marks this Alton view as the active interacting client for `key` and returns the viewport
    /// size to send when the server grid differs.
    pub(crate) fn claim_size(&mut self, key: &RexKey) -> Option<(u16, u16)> {
        let matched = self
            .panes
            .contains_key(key)
            .then(|| key.clone())
            .or_else(|| self.panes.keys().find(|k| keys_match(k, &key.0, &key.1, &key.2)).cloned())?;
        let pane = self.panes.get_mut(&matched)?;
        if !pane.watched {
            return None;
        }
        pane.claimed = true;
        let viewport = pane.viewport_size()?;
        if pane.server_size != Some(viewport) {
            if matches!(pane.phase, StreamPhase::Unsupported) {
                pane.server_size = Some(viewport);
            }
            Some(viewport)
        } else {
            None
        }
    }

    pub(crate) fn terminal_text_for(&self, key: &RexKey) -> Option<String> {
        let text = self.pane_for(key)?.mounted.as_ref()?.view.api::<TerminalApi>()?.text();
        let trimmed = text.trim_end_matches('\n').to_owned();
        (!trimmed.is_empty()).then_some(trimmed)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn take(
        &mut self,
        host_id: &str,
        session_id: &str,
        block_id: &str,
        data: Vec<u8>,
        fresh: bool,
        nonce: Option<u64>,
    ) -> RexFeedSignalDelta {
        let matched_key = self
            .panes
            .iter()
            .find(|(k, p)| p.watched && keys_match(k, host_id, session_id, block_id))
            .map(|(k, _)| k.clone());
        let Some(key) = matched_key else {
            return RexFeedSignalDelta::default();
        };
        let is_active = self.active_target.as_ref() == Some(&key);
        let Some(pane) = self.panes.get_mut(&key) else {
            return RexFeedSignalDelta::default();
        };
        if let Some(api) = pane.api() {
            let mut delta = RexFeedSignalDelta::default();
            pane.apply(&api, &data, fresh, nonce, is_active, &mut delta);
            delta
        } else {
            if fresh {
                pane.waiting.clear();
                pane.waiting_bytes = 0;
            }
            pane.waiting_bytes = pane.waiting_bytes.saturating_add(data.len());
            pane.waiting.push(PendingChunk { data, fresh, nonce });
            while pane.waiting_bytes > MAX_BUFFERED_BYTES && pane.waiting.len() > 1 {
                let dropped = pane.waiting.remove(0);
                pane.waiting_bytes = pane.waiting_bytes.saturating_sub(dropped.data.len());
            }
            RexFeedSignalDelta::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;

    type FeedTask = Box<dyn FnOnce() + Send>;
    type FeedOutcome = Arc<Mutex<Result<(), String>>>;

    static NEXT_TASK: Mutex<Option<(FeedTask, FeedOutcome)>> = Mutex::new(None);
    static ENGINE_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[component]
    fn FeedTestRoot() -> impl IntoElement {
        if let Some((work, outcome)) = NEXT_TASK.lock().unwrap().take() {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).map_err(|payload| {
                payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_owned())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "test panicked".to_owned())
            });
            *outcome.lock().unwrap() = res;
        }
        text("done").test_id("feed-test-done")
    }

    fn run_in_engine(f: impl FnOnce() + Send + 'static) {
        let _guard = ENGINE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let outcome = Arc::new(Mutex::new(Err("test did not execute".to_owned())));
        *NEXT_TASK.lock().unwrap() = Some((Box::new(f), outcome.clone()));
        let mut app = Headless::start(EngineConfig::new(Root::of::<FeedTestRoot>())).unwrap();
        app.wait_for("id:feed-test-done").unwrap();
        let result = outcome.lock().unwrap().clone();
        if let Err(msg) = result {
            panic!("{msg}");
        }
    }

    #[test]
    fn apc_parser_emits_ordered_resize_events_across_chunks() {
        let mut filter = RexApcFilter::new(Some(987654));
        let mut pieces = Vec::new();
        pieces.extend(filter.push_pieces(b"hello "));
        pieces.extend(filter.push_pieces(b"\x1b_rex1;987654;{\"type\":\"resize\","));
        pieces.extend(filter.push_pieces(b"\"cols\":100,\"rows\":30}\x1b\\world"));
        assert_eq!(
            pieces,
            vec![
                RexStreamPiece::Bytes(b"hello ".to_vec()),
                RexStreamPiece::Resize { cols: 100, rows: 30 },
                RexStreamPiece::Bytes(b"world".to_vec()),
            ]
        );
    }

    #[test]
    fn apc_parser_accepts_columns_field_and_drops_non_resize_rex_messages() {
        let mut filter = RexApcFilter::new(Some(77));
        let input = concat!(
            "before",
            "\x1b_rex1;77;{\"type\":\"resize\",\"columns\":46,\"rows\":18}\x1b\\",
            "\x1b_rex1;77;{\"type\":\"heartbeat\"}\x1b\\",
            "after"
        )
        .as_bytes();
        assert_eq!(
            filter.push_pieces(input),
            vec![
                RexStreamPiece::Bytes(b"before".to_vec()),
                RexStreamPiece::Resize { cols: 46, rows: 18 },
                RexStreamPiece::Bytes(b"after".to_vec()),
            ]
        );
    }

    #[test]
    fn apc_parser_preserves_ansi_kitty_and_spoofed_nonce_sequences() {
        let mut filter = RexApcFilter::new(Some(42));
        let input = b"\x1b[32mgreen\x1b[0m\x1b_Ga=T,f=100;AAAA\x1b\\\x1b_rex1;99;{\"type\":\"resize\",\"cols\":50,\"rows\":20}\x1b\\ok";
        assert_eq!(filter.push_pieces(input), vec![RexStreamPiece::Bytes(input.to_vec())]);
    }

    #[test]
    fn apc_parser_passes_everything_through_when_nonce_is_none() {
        let mut filter = RexApcFilter::new(None);
        let input = b"\x1b_rex1;42;{}\x1b\\plain";
        assert_eq!(filter.push_pieces(input), vec![RexStreamPiece::Bytes(input.to_vec())]);
    }

    #[test]
    fn reconnect_preserves_mounted_viewport_size_and_claim_size() {
        run_in_engine(|| {
            let key = ("rex".to_owned(), "session:1".to_owned(), "block:1".to_owned());
            let mut feed = RexTerminalFeed::default();
            let mount_id = feed.mount(key.clone(), component_ref::<Terminal>());
            assert_eq!(
                feed.sized(mount_id, 46, 22),
                SizedOutcome { resized: true, viewport_changed: true, signals: RexFeedSignalDelta::default() }
            );
            assert_eq!(feed.sized(mount_id, 46, 22), SizedOutcome::default());
            feed.panes.get_mut(&key).unwrap().record_server_size((120, 42), true);
            assert!(!feed.sized(mount_id, 48, 22).resized);
            assert_eq!(feed.claim_size(&key), Some((48, 22)));
            assert!(feed.sized(mount_id, 46, 22).resized);
            assert_eq!(feed.viewport_size_for_target(), Some((46, 22)));

            // Disconnect clears stream target but keeps the mounted view's measured viewport.
            assert!(feed.set_target(None));
            assert_eq!(feed.viewport_size_for_target(), None);

            // Reconnect restores the measured viewport without waiting for a new layout event.
            assert!(feed.set_target(Some(key.clone())));
            assert_eq!(feed.viewport_size_for_target(), Some((46, 22)));
            assert_eq!(feed.claim_size(&key), Some((46, 22)));
        });
    }

    #[test]
    fn unmount_uses_mount_id_so_departing_view_cleans_up_without_clobbering_replacement() {
        run_in_engine(|| {
            let key_a = ("rex".to_owned(), "session:1".to_owned(), "block:a".to_owned());
            let key_b = ("rex".to_owned(), "session:1".to_owned(), "block:b".to_owned());
            let mut feed = RexTerminalFeed::default();

            let id_a = feed.mount(key_a.clone(), component_ref::<Terminal>());
            // Closing sets target to None before the view's cleanup runs; unmount must still clear it.
            assert!(feed.set_target(None));
            assert!(feed.unmount(id_a));
            assert!(!feed.panes.contains_key(&key_a));

            // Re-mounting the same pane before the old view's cleanup runs must not let old unmount new.
            let id_a2 = feed.mount(key_a.clone(), component_ref::<Terminal>());
            let id_a3 = feed.mount(key_a.clone(), component_ref::<Terminal>());
            assert!(!feed.unmount(id_a2));
            assert_eq!(feed.panes.get(&key_a).and_then(|p| p.mounted.as_ref()).map(|m| m.id), Some(id_a3));
            // Two sibling split panes stay mounted concurrently without clobbering each other.
            let id_b = feed.mount(key_b.clone(), component_ref::<Terminal>());
            assert_eq!(feed.panes.get(&key_a).and_then(|p| p.mounted.as_ref()).map(|m| m.id), Some(id_a3));
            assert_eq!(feed.panes.get(&key_b).and_then(|p| p.mounted.as_ref()).map(|m| m.id), Some(id_b));
            assert!(feed.unmount(id_a3));
            assert!(feed.unmount(id_b));
            assert!(feed.panes.values().all(|p| p.mounted.is_none()));
        });
    }

    #[test]
    fn unsupported_snapshot_mode_claims_size_once_instead_of_every_keystroke() {
        run_in_engine(|| {
            let key = ("rex".to_owned(), "session:1".to_owned(), "block:1".to_owned());
            let mut feed = RexTerminalFeed::default();
            let mount_id = feed.mount(key.clone(), component_ref::<Terminal>());
            feed.sized(mount_id, 50, 20);
            feed.panes.get_mut(&key).unwrap().phase = StreamPhase::Unsupported;

            assert_eq!(feed.claim_size(&key), Some((50, 20)));
            assert_eq!(feed.claim_size(&key), None);
        });
    }

    #[test]
    fn multi_pane_targets_track_independent_viewports_and_preserve_existing_streams_on_focus_change() {
        run_in_engine(|| {
            let key_a = ("rex".to_owned(), "session:1".to_owned(), "block:a".to_owned());
            let key_b = ("rex".to_owned(), "session:1".to_owned(), "block:b".to_owned());
            let mut feed = RexTerminalFeed::default();

            assert!(feed.set_targets(Some(key_a.clone()), &[key_a.clone(), key_b.clone()], false));
            let id_a = feed.mount(key_a.clone(), component_ref::<Terminal>());
            let id_b = feed.mount(key_b.clone(), component_ref::<Terminal>());
            assert!(feed.sized(id_a, 80, 30).resized);
            assert!(feed.sized(id_b, 60, 30).resized);
            assert_eq!(feed.viewport_size_for(&key_a), Some((80, 30)));
            assert_eq!(feed.viewport_size_for(&key_b), Some((60, 30)));

            // Switching focus from A to B keeps both panes watched and preserves their viewports.
            feed.set_targets(Some(key_b.clone()), &[key_a.clone(), key_b.clone()], false);
            assert_eq!(feed.viewport_size_for_target(), Some((60, 30)));
            assert_eq!(feed.viewport_size_for(&key_a), Some((80, 30)));
            // Case-insensitive host_id lookup works consistently across feed queries.
            let upper_a = ("REX".to_owned(), "session:1".to_owned(), "block:a".to_owned());
            assert_eq!(feed.viewport_size_for(&upper_a), Some((80, 30)));
        });
    }
}
