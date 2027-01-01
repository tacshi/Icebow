//! Streams live `rex.data.terminal.v1` bytes (initial `GHOSTSNP` binary snapshot followed by raw
//! PTY output with inline `ESC _ rex1;<nonce>;<json> ESC \` APC control sequences) into a mounted
//! `nsh_base::Terminal` component.
//!
//! To prevent cursor/wrap corruption when multiple Rex clients share one pane at different sizes,
//! the local Ghostty grid always follows the Rex server's authoritative `(cols, rows)` from the
//! initial `GHOSTSNP` snapshot and in-band `rex1` resize frames. Icebow only requests a server PTY
//! resize when the user explicitly fits or interacts with the pane (or resizes an already-claimed
//! viewport).

use std::collections::{HashMap, HashSet};

use nsh_core::prelude::*;
use serde_json::Value;

use crate::terminal::emulator::{RemoteScreen, RemoteTerminal};

const MAX_BUFFERED_BYTES: usize = 4 * 1024 * 1024;
const MAX_APC_BYTES: usize = 16 * 1024;
const SNAPSHOT_MAGIC: &[u8; 8] = b"GHOSTSNP";

/// Reactive signals owned by [`crate::host::Host`] describing the live Rex terminal stream.
#[derive(Clone, Copy)]
pub(crate) struct RexFeedSignals {
    pub ready: Signal<bool>,
    pub unsupported: Signal<bool>,
    pub stream_state_rev: Signal<u64>,
    pub text_rev: Signal<u64>,
}

/// Signal mutations accumulated while holding a mutable borrow on [`RexTerminalFeed`], applied
/// only after the borrow is released so subscribers reading `rex_feed` can never re-enter it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RexFeedSignalDelta {
    pub ready: Option<bool>,
    pub unsupported: Option<bool>,
    pub bump_stream_state_rev: bool,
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
        if self.bump_stream_state_rev {
            signals.stream_state_rev.update(|n| *n = n.wrapping_add(1));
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

/// Active server-vs-viewport grid mismatch for an unclaimed live Rex pane, surfaced by the UI
/// as a compact 1-tap Fit chip so users can see why a pane is wider/narrower and reclaim it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RexSizeMismatch {
    pub server: (u16, u16),
    pub viewport: (u16, u16),
}

/// Outcome of explicitly claiming PTY sizing for a watched Rex pane.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ClaimOutcome {
    /// Non-`None` when the host should emit `Call::RexResize(cols, rows)`.
    pub resize: Option<(u16, u16)>,
    /// True when the pane's observable mismatch state changed (requiring `stream_state_rev` bump).
    pub state_changed: bool,
}

/// Outcome of claiming any newly-watched panes whose initial layout arrived before `set_targets`.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct BatchClaimOutcome {
    pub resizes: Vec<(RexKey, (u16, u16))>,
    pub state_changed: bool,
}

struct MountedTerminal {
    id: u64,
    terminal: RemoteTerminal,
    sized: bool,
    /// True once this mounted widget has received the pane's current snapshot/replay (or mounted
    /// before any stream bytes arrived). Reset to `false` on every new mount so remounting a
    /// watched `Terminal` re-hydrates its Ghostty grid and screen contents instead of staying
    /// blank at default `80x24`.
    hydrated: bool,
    viewport_size: Option<(u16, u16)>,
    /// True once this mount has attempted its initial active-client PTY claim while watched and
    /// visible. Stays `false` when layout ran before `set_targets` or while unfocused/hidden so a
    /// subsequent active watch or foreground transition claims cleanly.
    initial_claim_attempted: bool,
}

/// Outcome of reporting a mounted terminal's measured viewport dimensions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SizedOutcome {
    /// True when this client owns PTY sizing and should emit `Call::RexResize`.
    pub resized: bool,
    /// True when the measured viewport dimensions changed since the previous layout pass.
    pub viewport_changed: bool,
    /// True when a remounted terminal could not be hydrated from the local replay buffer
    /// (for example after the replay cap overflowed) and needs a fresh snapshot from the host.
    pub needs_refresh: bool,
    /// Pending signal updates from flushing buffered chunks on first layout.
    pub signals: RexFeedSignalDelta,
}

struct PaneFeed {
    watched: bool,
    mounted: Option<MountedTerminal>,
    server_size: Option<(u16, u16)>,
    /// Last confirmed server grid size preserved across unwatched tab switches so switching back
    /// to a tab whose dimensions did not change skips emitting a redundant `Call::RexResize`.
    last_known_server_size: Option<(u16, u16)>,
    /// True when we skipped emitting `RexResize` on re-watch because `last_known_server_size`
    /// already matched the viewport; if the incoming snapshot then reports a different server size,
    /// we yield `claimed` so the Fit chip surfaces.
    deferred_resize_skipped: bool,
    /// True once the user has explicitly claimed sizing (by typing, quick-replying, or resizing),
    /// or while the server already matches our viewport size. Reset to `false` whenever another
    /// Rex client resizes the pane to a different size.
    claimed: bool,
    ready: bool,
    unsupported: bool,
    waiting: Vec<PendingChunk>,
    waiting_bytes: usize,
    /// Local replay of the current stream (`fresh` `GHOSTSNP` snapshot + subsequent raw PTY/APC
    /// bytes, capped at `max_replay_bytes`) so remounting a watched `Terminal` (unzoom,
    /// float/unfloat, minimize/restore, layout breakpoint change) restores the screen and server
    /// grid size immediately without dropping the initial prompt or falling back to `80x24`.
    replay: Vec<u8>,
    replay_nonce: Option<u64>,
    replay_has_fresh: bool,
    replay_overflowed: bool,
    max_replay_bytes: usize,
    phase: StreamPhase,
}

impl Default for PaneFeed {
    fn default() -> Self {
        Self {
            watched: false,
            mounted: None,
            server_size: None,
            last_known_server_size: None,
            deferred_resize_skipped: false,
            claimed: false,
            ready: false,
            unsupported: false,
            waiting: Vec::new(),
            waiting_bytes: 0,
            replay: Vec::new(),
            replay_nonce: None,
            replay_has_fresh: false,
            replay_overflowed: false,
            max_replay_bytes: MAX_BUFFERED_BYTES,
            phase: StreamPhase::Idle,
        }
    }
}

impl PaneFeed {
    fn new_watched(seed_size: Option<(u16, u16)>) -> Self {
        Self { watched: true, last_known_server_size: seed_size, ..Default::default() }
    }

    fn known_server_size(&self) -> Option<(u16, u16)> {
        self.server_size.or(self.last_known_server_size)
    }

    fn seed_known_server_size(&mut self, size: Option<(u16, u16)>) {
        if self.last_known_server_size.is_none() {
            self.last_known_server_size = size;
        }
    }

    fn is_watched(&self) -> bool {
        self.watched
    }

    fn is_retained(&self) -> bool {
        self.watched || self.mounted.is_some()
    }

    fn set_watched(&mut self, want: bool, force_reset: bool) -> bool {
        if want {
            if !self.watched || force_reset {
                self.watched = true;
                self.reset_stream();
                return true;
            }
        } else if self.watched {
            self.watched = false;
            self.reset_stream();
            return true;
        }
        false
    }

    fn mark_watched(&mut self) {
        self.watched = true;
    }

    fn mount(&mut self, id: u64, terminal: RemoteTerminal) {
        self.mounted = Some(MountedTerminal {
            id,
            terminal,
            sized: false,
            hydrated: false,
            viewport_size: None,
            initial_claim_attempted: false,
        });
        self.claimed = false;
    }

    fn has_mount(&self, mount_id: u64) -> bool {
        self.mounted.as_ref().is_some_and(|m| m.id == mount_id)
    }

    fn unmount(&mut self, mount_id: u64) -> bool {
        if self.has_mount(mount_id) {
            self.mounted = None;
            self.claimed = false;
            true
        } else {
            false
        }
    }

    fn mounted_screen(&self) -> Option<RemoteScreen> {
        self.mounted.as_ref()?.terminal.screen()
    }

    fn sized(&mut self, next: (u16, u16), can_claim: bool, is_active: bool) -> SizedOutcome {
        let prev_mismatch = self.size_mismatch();
        let prev_viewport = self.mounted.as_ref().and_then(|m| m.viewport_size);
        let is_first_claim = self.mounted.as_ref().is_some_and(|m| !m.initial_claim_attempted);
        if let Some(mounted) = self.mounted.as_mut() {
            mounted.sized = true;
            mounted.viewport_size = Some(next);
        }
        if !self.watched {
            return SizedOutcome::default();
        }
        let (mut signals, needs_refresh) = self.flush(is_active);
        let viewport_changed = prev_viewport != Some(next);

        if can_claim && let Some(mounted) = self.mounted.as_mut() {
            mounted.initial_claim_attempted = true;
        }
        if !viewport_changed && !(can_claim && is_first_claim) {
            if self.size_mismatch() != prev_mismatch {
                signals.bump_stream_state_rev = true;
            }
            return SizedOutcome { resized: false, viewport_changed: false, needs_refresh, signals };
        }
        // Fit on first active layout. Offscreen pager neighbors and unfocused mounts stay passive
        // until shown/active; after another client resizes, wait for active intent (focus/tap,
        // foreground resume, input, or Fit chip) to reclaim sizing. Skip redundant resize when we
        // already know the server grid matches this viewport from before an unwatched tab switch.
        let previously_in_sync = prev_viewport.is_some() && self.server_size == prev_viewport;
        let known_size = self.server_size.or(self.last_known_server_size);
        let resized = can_claim && (is_first_claim || self.claimed || previously_in_sync) && known_size != Some(next);
        if resized {
            self.claimed = true;
            self.deferred_resize_skipped = false;
        } else if can_claim && known_size == Some(next) {
            self.claimed = true;
            if self.server_size.is_none() {
                self.deferred_resize_skipped = true;
            }
        }
        if self.size_mismatch() != prev_mismatch {
            signals.bump_stream_state_rev = true;
        }
        SizedOutcome { resized, viewport_changed, needs_refresh, signals }
    }

    fn claim_unattempted(&mut self) -> ClaimOutcome {
        if !self.watched {
            return ClaimOutcome::default();
        }
        let Some(viewport) = self.mounted.as_ref().filter(|m| !m.initial_claim_attempted).and_then(|m| m.viewport_size)
        else {
            return ClaimOutcome::default();
        };
        let prev_mismatch = self.size_mismatch();
        if let Some(mounted) = self.mounted.as_mut() {
            mounted.initial_claim_attempted = true;
        }
        self.claimed = true;
        let known_size = self.server_size.or(self.last_known_server_size);
        let resize = if known_size != Some(viewport) {
            self.deferred_resize_skipped = false;
            if matches!(self.phase, StreamPhase::Unsupported) {
                self.server_size = Some(viewport);
                self.last_known_server_size = Some(viewport);
            }
            Some(viewport)
        } else {
            if self.server_size.is_none() {
                self.deferred_resize_skipped = true;
            }
            None
        };
        let state_changed = self.size_mismatch() != prev_mismatch;
        ClaimOutcome { resize, state_changed }
    }

    fn claim_size(&mut self) -> ClaimOutcome {
        if !self.watched {
            return ClaimOutcome::default();
        }
        let prev_mismatch = self.size_mismatch();
        self.claimed = true;
        self.deferred_resize_skipped = false;
        if let Some(mounted) = self.mounted.as_mut() {
            mounted.initial_claim_attempted = true;
        }
        let resize = self.viewport_size().and_then(|viewport| {
            if self.server_size != Some(viewport) {
                if matches!(self.phase, StreamPhase::Unsupported) {
                    self.server_size = Some(viewport);
                }
                Some(viewport)
            } else {
                None
            }
        });
        let state_changed = self.size_mismatch() != prev_mismatch;
        ClaimOutcome { resize, state_changed }
    }

    fn take(&mut self, data: Vec<u8>, fresh: bool, nonce: Option<u64>, is_active: bool) -> RexFeedSignalDelta {
        if let Some(screen) = self.screen() {
            let mut delta = RexFeedSignalDelta::default();
            self.apply(&screen, &data, fresh, nonce, is_active, &mut delta, true);
            delta
        } else {
            if fresh {
                self.waiting.clear();
                self.waiting_bytes = 0;
            }
            self.waiting_bytes = self.waiting_bytes.saturating_add(data.len());
            self.waiting.push(PendingChunk { data, fresh, nonce });
            while self.waiting_bytes > MAX_BUFFERED_BYTES && self.waiting.len() > 1 {
                let dropped = self.waiting.remove(0);
                self.waiting_bytes = self.waiting_bytes.saturating_sub(dropped.data.len());
                self.replay.clear();
                self.replay_overflowed = true;
            }
            RexFeedSignalDelta::default()
        }
    }

    fn reset_stream(&mut self) {
        self.waiting.clear();
        self.waiting_bytes = 0;
        self.replay.clear();
        self.replay_nonce = None;
        self.replay_has_fresh = false;
        self.replay_overflowed = false;
        if let Some(mounted) = self.mounted.as_mut() {
            mounted.hydrated = false;
            mounted.initial_claim_attempted = false;
        }
        self.phase = StreamPhase::Idle;
        if let Some(sz) = self.server_size {
            self.last_known_server_size = Some(sz);
        }
        self.server_size = None;
        self.deferred_resize_skipped = false;
        self.claimed = false;
        self.ready = false;
        self.unsupported = false;
    }

    fn record_replay_chunk(&mut self, data: &[u8], fresh: bool, nonce: Option<u64>) {
        if fresh {
            self.replay.clear();
            self.replay_nonce = nonce;
            self.replay_has_fresh = true;
            self.replay_overflowed = false;
        }
        if !self.replay_has_fresh || self.replay_overflowed {
            return;
        }
        if self.replay.len().saturating_add(data.len()) <= self.max_replay_bytes {
            self.replay.extend_from_slice(data);
        } else {
            self.replay.clear();
            self.replay_overflowed = true;
        }
    }

    fn viewport_size(&self) -> Option<(u16, u16)> {
        self.mounted.as_ref().and_then(|m| m.viewport_size)
    }

    fn screen(&self) -> Option<RemoteScreen> {
        if !self.watched {
            return None;
        }
        let mounted = self.mounted.as_ref()?;
        if !mounted.sized {
            return None;
        }
        mounted.terminal.screen()
    }

    fn size_mismatch(&self) -> Option<RexSizeMismatch> {
        if !self.watched || !self.ready || self.claimed {
            return None;
        }
        let server = self.server_size?;
        let viewport = self.viewport_size()?;
        (server != viewport).then_some(RexSizeMismatch { server, viewport })
    }

    fn record_server_size(&mut self, size: (u16, u16), from_inband_resize: bool) {
        let changed = self.server_size != Some(size);
        let skipped = std::mem::take(&mut self.deferred_resize_skipped);
        self.server_size = Some(size);
        self.last_known_server_size = Some(size);
        if self.viewport_size() == Some(size) {
            self.claimed = true;
        } else if (from_inband_resize && changed) || skipped {
            // Another attached Rex client resized the pane (either live in-band or while we were
            // unwatched and skipped sending a resize); follow them passively instead of fighting.
            self.claimed = false;
        }
    }

    fn apply_pieces(
        &mut self,
        screen: &RemoteScreen,
        pieces: Vec<RexStreamPiece>,
        is_active: bool,
        delta: &mut RexFeedSignalDelta,
    ) {
        let mut wrote_bytes = false;
        for piece in pieces {
            match piece {
                RexStreamPiece::Bytes(bytes) => {
                    if !bytes.is_empty() {
                        screen.write(&bytes);
                        wrote_bytes = true;
                        if !self.ready {
                            self.ready = true;
                            delta.bump_stream_state_rev = true;
                            if is_active {
                                delta.ready = Some(true);
                            }
                        }
                    }
                }
                RexStreamPiece::Resize { cols, rows } => {
                    screen.set_grid(cols, rows);
                    self.record_server_size((cols, rows), true);
                }
            }
        }
        if wrote_bytes {
            delta.bump_text_rev = true;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply(
        &mut self,
        screen: &RemoteScreen,
        data: &[u8],
        fresh: bool,
        nonce: Option<u64>,
        is_active: bool,
        delta: &mut RexFeedSignalDelta,
        record_replay: bool,
    ) {
        let prev_mismatch = self.size_mismatch();
        if record_replay {
            self.record_replay_chunk(data, fresh, nonce);
        }
        if let Some(mounted) = self.mounted.as_mut() {
            mounted.hydrated = true;
        }
        if fresh {
            if self.unsupported {
                self.unsupported = false;
                delta.bump_stream_state_rev = true;
                if is_active {
                    delta.unsupported = Some(false);
                }
            }
            self.phase = if nonce.is_some() {
                StreamPhase::AwaitingSnapshot { buf: Vec::new(), nonce }
            } else {
                if let Some((cols, rows)) = self.viewport_size() {
                    screen.set_grid(cols, rows);
                    self.record_server_size((cols, rows), false);
                }
                screen.reset();
                // `format: "vt"` fallback snapshots dump styled text without cursor positioning or
                // DECTCEM visibility state, so keep the hardware cursor hidden unless the payload
                // explicitly enables it.
                screen.write(b"\x1b[?25l");
                if data.is_empty() {
                    if !self.ready {
                        self.ready = true;
                        delta.bump_stream_state_rev = true;
                    }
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
                self.apply_pieces(screen, pieces, is_active, delta);
            }
            StreamPhase::AwaitingSnapshot { buf, nonce } => {
                buf.extend_from_slice(data);
                let nonce = *nonce;
                if buf.len() > MAX_BUFFERED_BYTES {
                    buf.clear();
                    if !self.unsupported {
                        self.unsupported = true;
                        delta.bump_stream_state_rev = true;
                    }
                    if is_active {
                        delta.unsupported = Some(true);
                    }
                    delta.bump_text_rev = true;
                    self.phase = StreamPhase::Unsupported;
                } else {
                    match screen.restore(buf) {
                        Ok(Some(consumed)) => {
                            let snap_size = screen.grid();
                            let trailing = buf[consumed..].to_vec();
                            let mut apc = RexApcFilter::new(nonce);
                            let pieces = apc.push_pieces(&trailing);
                            self.phase = StreamPhase::Streaming { apc };
                            self.record_server_size(snap_size, false);
                            if !self.ready {
                                self.ready = true;
                                delta.bump_stream_state_rev = true;
                            }
                            if is_active {
                                delta.ready = Some(true);
                            }
                            delta.bump_text_rev = true;
                            self.apply_pieces(screen, pieces, is_active, delta);
                        }
                        Ok(None) => {}
                        Err(()) => {
                            if !buf.starts_with(SNAPSHOT_MAGIC) {
                                let raw = std::mem::take(buf);
                                if let Some((cols, rows)) = self.viewport_size() {
                                    screen.set_grid(cols, rows);
                                    self.record_server_size((cols, rows), false);
                                }
                                screen.reset();
                                let mut apc = RexApcFilter::new(nonce);
                                let pieces = apc.push_pieces(&raw);
                                self.phase = StreamPhase::Streaming { apc };
                                self.apply_pieces(screen, pieces, is_active, delta);
                            } else {
                                buf.clear();
                                if !self.unsupported {
                                    self.unsupported = true;
                                    delta.bump_stream_state_rev = true;
                                }
                                if is_active {
                                    delta.unsupported = Some(true);
                                }
                                delta.bump_text_rev = true;
                                self.phase = StreamPhase::Unsupported;
                            }
                        }
                    }
                }
            }
            StreamPhase::Streaming { apc } => {
                let pieces = apc.push_pieces(data);
                self.apply_pieces(screen, pieces, is_active, delta);
            }
            StreamPhase::Unsupported => {}
        }
        if self.size_mismatch() != prev_mismatch {
            delta.bump_stream_state_rev = true;
        }
    }

    fn flush(&mut self, is_active: bool) -> (RexFeedSignalDelta, bool) {
        let Some(screen) = self.screen() else { return (RexFeedSignalDelta::default(), false) };
        let queued = std::mem::take(&mut self.waiting);
        self.waiting_bytes = 0;
        let needs_hydrate = self.mounted.as_ref().is_some_and(|m| !m.hydrated);
        let queued_starts_fresh = queued.first().is_some_and(|c| c.fresh);
        let mut delta = RexFeedSignalDelta::default();
        let mut needs_refresh = false;
        if needs_hydrate {
            if let Some(mounted) = self.mounted.as_mut() {
                mounted.hydrated = true;
            }
            if !queued_starts_fresh {
                if self.replay_has_fresh && !self.replay_overflowed {
                    let replay = self.replay.clone();
                    let nonce = self.replay_nonce;
                    self.apply(&screen, &replay, true, nonce, is_active, &mut delta, false);
                } else {
                    if let Some((cols, rows)) = self.server_size {
                        screen.set_grid(cols, rows);
                    }
                    if self.replay_overflowed || self.ready {
                        needs_refresh = true;
                    }
                }
            }
        }
        for chunk in queued {
            self.apply(&screen, &chunk.data, chunk.fresh, chunk.nonce, is_active, &mut delta, true);
        }
        (delta, needs_refresh)
    }
}

const MAX_KNOWN_SERVER_SIZES: usize = 256;

/// Bridges incoming `Update::RexOutput` chunks into all currently mounted Rex terminal widgets
/// (supporting both single-pane and multi-pane split layouts simultaneously).
#[derive(Default)]
pub(crate) struct RexTerminalFeed {
    active_target: Option<RexKey>,
    panes: HashMap<RexKey, PaneFeed>,
    /// Remembers the last confirmed server grid size across lazy unmount + unwatch cycles (when a
    /// tab's `PaneFeed` is pruned on tab switch) so switching back at the same viewport dimensions
    /// still skips emitting a redundant `Call::RexResize`.
    last_known_server_sizes: HashMap<RexKey, (u16, u16)>,
    next_mount_id: u64,
}

fn canonical_rex_key(key: &RexKey) -> RexKey {
    (key.0.to_ascii_lowercase(), key.1.clone(), key.2.clone())
}

fn keys_match(a: &RexKey, host_id: &str, session_id: &str, block_id: &str) -> bool {
    (a.0 == host_id || a.0.eq_ignore_ascii_case(host_id)) && a.1 == session_id && a.2 == block_id
}

impl RexTerminalFeed {
    fn remember_server_size(&mut self, key: &RexKey, size: Option<(u16, u16)>) {
        let Some(size) = size else {
            return;
        };
        let norm = canonical_rex_key(key);
        if self.last_known_server_sizes.len() >= MAX_KNOWN_SERVER_SIZES
            && !self.last_known_server_sizes.contains_key(&norm)
            && let Some(evict) = self.last_known_server_sizes.keys().next().cloned()
        {
            self.last_known_server_sizes.remove(&evict);
        }
        self.last_known_server_sizes.insert(norm, size);
    }

    pub(crate) fn set_targets(&mut self, active: Option<RexKey>, watched: &[RexKey], force_reset: bool) -> bool {
        let active = active.as_ref().map(canonical_rex_key);
        let watched_norm: Vec<RexKey> = watched.iter().map(canonical_rex_key).collect();
        let wanted_set: HashSet<&RexKey> = watched_norm.iter().collect();
        let mut changed = self.active_target != active;
        self.active_target = active;

        let mut remembered = Vec::new();
        for (key, pane) in &mut self.panes {
            let norm = canonical_rex_key(key);
            if pane.set_watched(wanted_set.contains(&norm), force_reset) {
                changed = true;
            }
            if let Some(sz) = pane.known_server_size() {
                remembered.push((norm, sz));
            }
        }
        for (norm, sz) in remembered {
            self.remember_server_size(&norm, Some(sz));
        }
        for key in &watched_norm {
            if !self.panes.keys().any(|existing| keys_match(existing, &key.0, &key.1, &key.2)) {
                let pane = PaneFeed::new_watched(self.last_known_server_sizes.get(key).copied());
                self.panes.insert(key.clone(), pane);
                changed = true;
            }
        }
        // Prune panes that are neither watched nor mounted.
        self.panes.retain(|_, pane| pane.is_retained());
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
        self.pane_for(key).map_or((false, false), |p| (p.ready, p.unsupported))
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

    pub(crate) fn size_mismatch_for(&self, key: &RexKey) -> Option<RexSizeMismatch> {
        self.pane_for(key).and_then(PaneFeed::size_mismatch)
    }

    /// Returns the measured viewport size of `key` if mounted and watched.
    pub(crate) fn viewport_size_for(&self, key: &RexKey) -> Option<(u16, u16)> {
        self.pane_for(key).filter(|p| p.is_watched()).and_then(PaneFeed::viewport_size)
    }

    /// Writes `bytes` straight into the mounted terminal of `key` (test fixtures).
    #[cfg(test)]
    pub(crate) fn test_write(&self, key: &RexKey, bytes: &[u8]) -> bool {
        let Some(screen) = self.pane_for(key).and_then(PaneFeed::mounted_screen) else {
            return false;
        };
        screen.write(bytes);
        true
    }

    /// Returns the measured viewport size of the active focused pane.
    #[cfg(test)]
    pub(crate) fn viewport_size_for_target(&self) -> Option<(u16, u16)> {
        let target = self.active_target.as_ref()?;
        self.viewport_size_for(target)
    }

    pub(crate) fn mount(&mut self, key: RexKey, terminal: RemoteTerminal) -> u64 {
        let key = canonical_rex_key(&key);
        self.next_mount_id = self.next_mount_id.wrapping_add(1).max(1);
        let id = self.next_mount_id;
        let is_new_active = self.active_target.is_none();
        let existing_key =
            self.panes.keys().find(|k| keys_match(k, &key.0, &key.1, &key.2)).cloned().unwrap_or_else(|| key.clone());
        let remembered = self.last_known_server_sizes.get(&key).copied();
        let entry = self.panes.entry(existing_key).or_default();
        entry.seed_known_server_size(remembered);
        if is_new_active {
            self.active_target = Some(key);
            entry.mark_watched();
        }
        entry.mount(id, terminal);
        id
    }

    pub(crate) fn unmount(&mut self, mount_id: u64) -> bool {
        let mut found_key = None;
        for (key, pane) in &mut self.panes {
            if pane.unmount(mount_id) {
                found_key = Some(key.clone());
                break;
            }
        }
        if let Some(key) = found_key {
            let remembered = self.panes.get(&key).and_then(PaneFeed::known_server_size);
            self.remember_server_size(&key, remembered);
            if self.panes.get(&key).is_some_and(|pane| !pane.is_watched()) {
                self.panes.remove(&key);
            }
            true
        } else {
            false
        }
    }

    /// Records a mounted terminal's viewport cell capacity `(cols, rows)`, flushes any queued
    /// stream chunks, and returns whether the viewport changed and whether this Icebow view
    /// currently owns sizing so the server PTY should resize to match the new viewport.
    #[cfg(test)]
    pub(crate) fn sized(&mut self, mount_id: u64, cols: u16, rows: u16, can_claim: bool) -> SizedOutcome {
        self.sized_with_claim(mount_id, cols, rows, can_claim)
    }

    /// Like [`Self::sized`], allowing unfocused app launches/restarts or offscreen pager neighbors
    /// (`can_claim = false`) to flush and render their live snapshot and sync their viewport to
    /// `RexStreamHub` without stealing PTY sizing from another active client.
    pub(crate) fn sized_with_claim(&mut self, mount_id: u64, cols: u16, rows: u16, can_claim: bool) -> SizedOutcome {
        let Some((key, is_active)) = self
            .panes
            .iter()
            .find_map(|(k, p)| p.has_mount(mount_id).then(|| (k.clone(), self.active_target.as_ref() == Some(k))))
        else {
            return SizedOutcome::default();
        };
        let Some(pane) = self.panes.get_mut(&key) else {
            return SizedOutcome::default();
        };
        pane.sized((cols, rows), can_claim, is_active)
    }

    /// Claims PTY sizing for any watched panes in `keys` that already measured their viewport
    /// before `set_targets` marked them watched (or after returning from background), so the
    /// initial layout race never leaves a newly-opened foreground pane stuck at the old grid size.
    pub(crate) fn claim_unattempted_for(&mut self, keys: &[RexKey]) -> BatchClaimOutcome {
        let mut resizes = Vec::new();
        let mut state_changed = false;
        for key in keys {
            let Some(matched) = self
                .panes
                .contains_key(key)
                .then(|| key.clone())
                .or_else(|| self.panes.keys().find(|k| keys_match(k, &key.0, &key.1, &key.2)).cloned())
            else {
                continue;
            };
            let Some(pane) = self.panes.get_mut(&matched) else {
                continue;
            };
            let outcome = pane.claim_unattempted();
            if let Some(viewport) = outcome.resize {
                resizes.push((matched, viewport));
            }
            if outcome.state_changed {
                state_changed = true;
            }
        }
        BatchClaimOutcome { resizes, state_changed }
    }

    /// Marks this Icebow view as the active interacting client for `key` and returns the viewport
    /// size to send when the server grid differs.
    pub(crate) fn claim_size(&mut self, key: &RexKey) -> ClaimOutcome {
        let Some(matched) = self
            .panes
            .contains_key(key)
            .then(|| key.clone())
            .or_else(|| self.panes.keys().find(|k| keys_match(k, &key.0, &key.1, &key.2)).cloned())
        else {
            return ClaimOutcome::default();
        };
        let Some(pane) = self.panes.get_mut(&matched) else {
            return ClaimOutcome::default();
        };
        pane.claim_size()
    }

    pub(crate) fn terminal_text_for(&self, key: &RexKey) -> Option<String> {
        let text = self.pane_for(key)?.mounted_screen()?.text();
        let trimmed = text.trim_end_matches('\n').to_owned();
        (!trimmed.is_empty()).then_some(trimmed)
    }

    pub(crate) fn terminal_tail_text_for(&self, key: &RexKey, max_lines: usize) -> Option<String> {
        let text = self.pane_for(key)?.mounted_screen()?.tail_text(max_lines);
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
            .find(|(k, p)| p.is_watched() && keys_match(k, host_id, session_id, block_id))
            .map(|(k, _)| k.clone());
        let Some(key) = matched_key else {
            return RexFeedSignalDelta::default();
        };
        let is_active = self.active_target.as_ref() == Some(&key);
        let Some(pane) = self.panes.get_mut(&key) else {
            return RexFeedSignalDelta::default();
        };
        let delta = pane.take(data, fresh, nonce, is_active);
        let remembered = pane.known_server_size();
        self.remember_server_size(&key, remembered);
        delta
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use nsh_base::Terminal;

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
            let mount_id = feed.mount(key.clone(), RemoteTerminal::new(component_ref::<Terminal>()));
            assert_eq!(
                feed.sized(mount_id, 46, 22, true),
                SizedOutcome {
                    resized: true,
                    viewport_changed: true,
                    needs_refresh: false,
                    signals: RexFeedSignalDelta::default(),
                }
            );
            assert_eq!(feed.sized(mount_id, 46, 22, true), SizedOutcome::default());
            feed.panes.get_mut(&key).unwrap().record_server_size((120, 42), true);
            assert!(!feed.sized(mount_id, 48, 22, true).resized);
            assert_eq!(feed.claim_size(&key).resize, Some((48, 22)));
            assert!(feed.sized(mount_id, 46, 22, true).resized);
            assert_eq!(feed.viewport_size_for_target(), Some((46, 22)));

            // Disconnect clears stream target but keeps the mounted view's measured viewport.
            assert!(feed.set_target(None));
            assert_eq!(feed.viewport_size_for_target(), None);

            // Reconnect restores the measured viewport without waiting for a new layout event.
            assert!(feed.set_target(Some(key.clone())));
            assert_eq!(feed.viewport_size_for_target(), Some((46, 22)));
            assert_eq!(feed.claim_size(&key).resize, Some((46, 22)));
        });
    }

    #[test]
    fn unmount_uses_mount_id_so_departing_view_cleans_up_without_clobbering_replacement() {
        run_in_engine(|| {
            let key_a = ("rex".to_owned(), "session:1".to_owned(), "block:a".to_owned());
            let key_b = ("rex".to_owned(), "session:1".to_owned(), "block:b".to_owned());
            let mut feed = RexTerminalFeed::default();

            let id_a = feed.mount(key_a.clone(), RemoteTerminal::new(component_ref::<Terminal>()));
            // Closing sets target to None before the view's cleanup runs; unmount must still clear it.
            assert!(feed.set_target(None));
            assert!(feed.unmount(id_a));
            assert!(!feed.panes.contains_key(&key_a));

            // Re-mounting the same pane before the old view's cleanup runs must not let old unmount new.
            let id_a2 = feed.mount(key_a.clone(), RemoteTerminal::new(component_ref::<Terminal>()));
            let id_a3 = feed.mount(key_a.clone(), RemoteTerminal::new(component_ref::<Terminal>()));
            assert!(!feed.unmount(id_a2));
            assert_eq!(feed.panes.get(&key_a).and_then(|p| p.mounted.as_ref()).map(|m| m.id), Some(id_a3));
            // Two sibling split panes stay mounted concurrently without clobbering each other.
            let id_b = feed.mount(key_b.clone(), RemoteTerminal::new(component_ref::<Terminal>()));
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
            let mount_id = feed.mount(key.clone(), RemoteTerminal::new(component_ref::<Terminal>()));
            feed.sized(mount_id, 50, 20, true);
            feed.panes.get_mut(&key).unwrap().phase = StreamPhase::Unsupported;

            assert_eq!(feed.claim_size(&key).resize, Some((50, 20)));
            assert_eq!(feed.claim_size(&key).resize, None);
        });
    }

    #[test]
    fn multi_pane_targets_track_independent_viewports_and_preserve_existing_streams_on_focus_change() {
        run_in_engine(|| {
            let key_a = ("rex".to_owned(), "session:1".to_owned(), "block:a".to_owned());
            let key_b = ("rex".to_owned(), "session:1".to_owned(), "block:b".to_owned());
            let mut feed = RexTerminalFeed::default();

            assert!(feed.set_targets(Some(key_a.clone()), &[key_a.clone(), key_b.clone()], false));
            let id_a = feed.mount(key_a.clone(), RemoteTerminal::new(component_ref::<Terminal>()));
            let id_b = feed.mount(key_b.clone(), RemoteTerminal::new(component_ref::<Terminal>()));
            assert!(feed.sized(id_a, 80, 30, true).resized);
            assert!(feed.sized(id_b, 60, 30, true).resized);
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

    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows"))]
    #[test]
    fn remounting_watched_terminal_restores_initial_prompt_and_server_grid_without_prompt_sp_wrap() {
        use ghostty_vt::terminal::{Options, Terminal as GhosttyTerm};

        let _guard = ENGINE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let outcome: FeedOutcome = Arc::new(Mutex::new(Err("test did not execute".to_owned())));
        let outcome_cb = outcome.clone();

        static RESULT_SLOT: Mutex<Option<FeedOutcome>> = Mutex::new(None);
        *RESULT_SLOT.lock().unwrap() = Some(outcome_cb);

        #[component]
        fn RemountBench() -> impl IntoElement {
            let term1 = component_ref::<Terminal>();
            let remote1 = RemoteTerminal::new(term1);
            let term2 = component_ref::<Terminal>();
            let remote2 = RemoteTerminal::new(term2);
            let show_second = signal(false);
            let done = signal(false);
            let feed = stored(RexTerminalFeed::default());
            let key = ("rex".to_owned(), "session:1".to_owned(), "block:1".to_owned());
            let mount1 = stored(0u64);
            let mount2 = stored(0u64);

            feed.with(|f| {
                f.set_target(Some(key.clone()));
                let id = f.mount(key.clone(), remote1.clone());
                mount1.replace(id);
            });

            let key_r1 = key.clone();
            let key_r2 = key.clone();
            let shown2 = remote2.clone();
            view()
                .w(px(960.0))
                .h(px(600.0))
                .child(when(
                    move || !show_second.get(),
                    move || {
                        let (key_r1, remote1, remote2) = (key_r1.clone(), remote1.clone(), remote2.clone());
                        remote1.provide();
                        nsh_base::terminal()
                            .component_ref(&term1)
                            .scrollback(1000)
                            .test_id("remount-term-1")
                            .flex_1()
                            .on_resize(move |ev: &nsh_base::TerminalEvent| {
                                if !matches!(ev, nsh_base::TerminalEvent::Resize(c, r) if *c > 0 && *r > 0) {
                                    return;
                                }
                                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    let mut server =
                                        GhosttyTerm::new(Options { cols: 80, rows: 24, max_scrollback: 1000 * 256 })
                                            .unwrap();
                                    server.vt_write(b"Icebow on main\r\n> ");
                                    let mut chunk = ghostty_vt::snapshot::encode(&server).unwrap().as_ref().to_vec();
                                    // Rex sends an initial resize matching the snapshot, then the resized PTY size.
                                    chunk.extend_from_slice(
                                        b"\x1b_rex1;77;{\"type\":\"resize\",\"cols\":80,\"rows\":24}\x1b\\",
                                    );
                                    chunk.extend_from_slice(
                                        b"\x1b_rex1;77;{\"type\":\"resize\",\"cols\":120,\"rows\":35}\x1b\\",
                                    );

                                    let id1 = mount1.get();
                                    feed.with(|f| {
                                        let sized = f.sized(id1, 120, 35, true);
                                        assert!(sized.resized);
                                        f.take(&key_r1.0, &key_r1.1, &key_r1.2, chunk, true, Some(77));
                                        assert!(f.is_ready(&key_r1));
                                    });
                                    let screen1 = remote1.screen().unwrap();
                                    assert_eq!(screen1.grid(), (120, 35));
                                    assert!(screen1.text().contains("Icebow on main"));

                                    // Unmount Terminal #1 while the pane stays watched, then mount Terminal #2.
                                    feed.with(|f| {
                                        assert!(f.unmount(id1));
                                        let id2 = f.mount(key_r1.clone(), remote2.clone());
                                        mount2.replace(id2);
                                    });
                                    show_second.set(true);
                                }));
                                if let Err(payload) = res {
                                    let msg = payload
                                        .downcast_ref::<&str>()
                                        .map(|s| (*s).to_owned())
                                        .or_else(|| payload.downcast_ref::<String>().cloned())
                                        .unwrap_or_else(|| "remount phase 1 panicked".to_owned());
                                    if let Some(slot) = RESULT_SLOT.lock().unwrap().take() {
                                        *slot.lock().unwrap() = Err(msg);
                                    }
                                    done.set(true);
                                }
                            })
                    },
                ))
                .child(when(
                    move || show_second.get(),
                    move || {
                        let (key_r2, remote2) = (key_r2.clone(), shown2.clone());
                        remote2.provide();
                        nsh_base::terminal()
                            .component_ref(&term2)
                            .scrollback(1000)
                            .test_id("remount-term-2")
                            .flex_1()
                            .on_resize(move |ev: &nsh_base::TerminalEvent| {
                                if !matches!(ev, nsh_base::TerminalEvent::Resize(c, r) if *c > 0 && *r > 0) {
                                    return;
                                }
                                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    let id2 = mount2.get();
                                    feed.with(|f| {
                                        let sized = f.sized(id2, 120, 35, true);
                                        assert_eq!(
                                            sized,
                                            SizedOutcome {
                                                resized: false,
                                                viewport_changed: true,
                                                needs_refresh: false,
                                                signals: RexFeedSignalDelta {
                                                    ready: Some(true),
                                                    unsupported: None,
                                                    bump_stream_state_rev: false,
                                                    bump_text_rev: true,
                                                },
                                            }
                                        );
                                    });
                                    let screen2 = remote2.screen().unwrap();
                                    assert_eq!(
                                        screen2.grid(),
                                        (120, 35),
                                        "remounted terminal must inherit server grid instead of staying at 80x24"
                                    );
                                    let before_pwd = screen2.text();
                                    assert!(
                                        before_pwd.contains("Icebow on main") && before_pwd.contains(">"),
                                        "remounted terminal must retain initial prompt, got: {before_pwd:?}"
                                    );

                                    // Now run `pwd` followed by zsh PROMPT_SP (`%` + 119 spaces + `\r\x1b[K`)
                                    // at 120 columns: `%` must be erased cleanly rather than wrapping at col 80.
                                    let mut after_pwd =
                                        b"\x1b[32mpwd\x1b[39m\r\n/Users/shibang/Code/personal/rust/Icebow\r\n".to_vec();
                                    after_pwd.extend_from_slice(b"\x1b[1m\x1b[7m%\x1b[27m\x1b[0m");
                                    after_pwd.extend(std::iter::repeat_n(b' ', 119));
                                    after_pwd.extend_from_slice(b"\r\x1b[KIcebow on main\r\n> ");
                                    feed.with(|f| {
                                        f.take(&key_r2.0, &key_r2.1, &key_r2.2, after_pwd, false, Some(77));
                                    });

                                    let rendered = screen2.text();
                                    let lines: Vec<&str> = rendered.lines().collect();
                                    assert_eq!(
                                        lines.first().copied(),
                                        Some("Icebow on main"),
                                        "first line must still show the initial prompt, got: {lines:?}"
                                    );
                                    assert_eq!(
                                        lines.get(1).copied(),
                                        Some("> pwd"),
                                        "pwd must sit on the initial prompt line, got: {lines:?}"
                                    );
                                    assert_eq!(
                                        lines.get(2).copied(),
                                        Some("/Users/shibang/Code/personal/rust/Icebow"),
                                        "pwd output line mismatch: {lines:?}"
                                    );
                                    assert!(
                                        !lines.iter().any(|l| l.trim() == "%"),
                                        "PROMPT_SP `%` must not wrap/strand when grid matches server width: {lines:?}"
                                    );
                                }))
                                .map_err(|payload| {
                                    payload
                                        .downcast_ref::<&str>()
                                        .map(|s| (*s).to_owned())
                                        .or_else(|| payload.downcast_ref::<String>().cloned())
                                        .unwrap_or_else(|| "remount phase 2 panicked".to_owned())
                                });
                                if let Some(slot) = RESULT_SLOT.lock().unwrap().take() {
                                    *slot.lock().unwrap() = res;
                                }
                                done.set(true);
                            })
                    },
                ))
                .child(when(move || done.get(), || text("remount-done").test_id("remount-test-done")))
        }

        let mut app = Headless::start(EngineConfig::new(Root::of::<RemountBench>())).unwrap();
        app.wait_for("id:remount-test-done").unwrap();
        let result = outcome.lock().unwrap().clone();
        if let Err(msg) = result {
            panic!("{msg}");
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows"))]
    #[test]
    fn remounting_after_replay_overflow_syncs_grid_size_and_requests_refresh() {
        use ghostty_vt::terminal::{Options, Terminal as GhosttyTerm};

        let _guard = ENGINE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let outcome: FeedOutcome = Arc::new(Mutex::new(Err("test did not execute".to_owned())));
        let outcome_cb = outcome.clone();

        static OVERFLOW_SLOT: Mutex<Option<FeedOutcome>> = Mutex::new(None);
        *OVERFLOW_SLOT.lock().unwrap() = Some(outcome_cb);

        #[component]
        fn OverflowBench() -> impl IntoElement {
            let term1 = component_ref::<Terminal>();
            let remote1 = RemoteTerminal::new(term1);
            let term2 = component_ref::<Terminal>();
            let remote2 = RemoteTerminal::new(term2);
            let show_second = signal(false);
            let done = signal(false);
            let feed = stored(RexTerminalFeed::default());
            let key = ("rex".to_owned(), "session:1".to_owned(), "block:overflow".to_owned());
            let mount1 = stored(0u64);
            let mount2 = stored(0u64);

            feed.with(|f| {
                f.set_target(Some(key.clone()));
                let id = f.mount(key.clone(), remote1.clone());
                mount1.replace(id);
            });

            let key_r1 = key.clone();
            let key_r2 = key.clone();
            let shown2 = remote2.clone();
            view()
                .w(px(960.0))
                .h(px(600.0))
                .child(when(
                    move || !show_second.get(),
                    move || {
                        let (key_r1, remote1, remote2) = (key_r1.clone(), remote1.clone(), remote2.clone());
                        remote1.provide();
                        nsh_base::terminal().component_ref(&term1).test_id("overflow-term-1").flex_1().on_resize(
                            move |ev: &nsh_base::TerminalEvent| {
                                if !matches!(ev, nsh_base::TerminalEvent::Resize(c, r) if *c > 0 && *r > 0) {
                                    return;
                                }
                                let mut server =
                                    GhosttyTerm::new(Options { cols: 110, rows: 30, max_scrollback: 100 * 256 })
                                        .unwrap();
                                server.vt_write(b"prompt> ");
                                let snap = ghostty_vt::snapshot::encode(&server).unwrap().as_ref().to_vec();
                                let id1 = mount1.get();
                                feed.with(|f| {
                                    f.panes.get_mut(&key_r1).unwrap().max_replay_bytes = snap.len() + 8;
                                    f.sized(id1, 110, 30, true);
                                    f.take(&key_r1.0, &key_r1.1, &key_r1.2, snap, true, Some(55));
                                    // Overflow the local replay cap.
                                    f.take(
                                        &key_r1.0,
                                        &key_r1.1,
                                        &key_r1.2,
                                        b"0123456789abcdef".to_vec(),
                                        false,
                                        Some(55),
                                    );
                                    assert!(f.panes.get(&key_r1).unwrap().replay_overflowed);
                                    assert!(f.unmount(id1));
                                    let id2 = f.mount(key_r1.clone(), remote2.clone());
                                    mount2.replace(id2);
                                });
                                show_second.set(true);
                            },
                        )
                    },
                ))
                .child(when(
                    move || show_second.get(),
                    move || {
                        let _ = &key_r2;
                        let remote2 = shown2.clone();
                        remote2.provide();
                        nsh_base::terminal().component_ref(&term2).test_id("overflow-term-2").flex_1().on_resize(
                            move |ev: &nsh_base::TerminalEvent| {
                                if !matches!(ev, nsh_base::TerminalEvent::Resize(c, r) if *c > 0 && *r > 0) {
                                    return;
                                }
                                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    let id2 = mount2.get();
                                    let sized = feed.with(|f| f.sized(id2, 110, 30, true));
                                    assert_eq!(
                                        sized,
                                        SizedOutcome {
                                            resized: false,
                                            viewport_changed: true,
                                            needs_refresh: true,
                                            signals: RexFeedSignalDelta::default(),
                                        }
                                    );
                                    let screen2 = remote2.screen().unwrap();
                                    assert_eq!(screen2.grid(), (110, 30));
                                }))
                                .map_err(|payload| {
                                    payload
                                        .downcast_ref::<&str>()
                                        .map(|s| (*s).to_owned())
                                        .or_else(|| payload.downcast_ref::<String>().cloned())
                                        .unwrap_or_else(|| "overflow remount panicked".to_owned())
                                });
                                if let Some(slot) = OVERFLOW_SLOT.lock().unwrap().take() {
                                    *slot.lock().unwrap() = res;
                                }
                                done.set(true);
                            },
                        )
                    },
                ))
                .child(when(move || done.get(), || text("overflow-done").test_id("overflow-test-done")))
        }

        let mut app = Headless::start(EngineConfig::new(Root::of::<OverflowBench>())).unwrap();
        app.wait_for("id:overflow-test-done").unwrap();
        let result = outcome.lock().unwrap().clone();
        if let Err(msg) = result {
            panic!("{msg}");
        }
    }

    #[test]
    fn initial_post_snapshot_resize_apc_matching_snapshot_size_preserves_claim() {
        run_in_engine(|| {
            let key = ("rex".to_owned(), "session:1".to_owned(), "block:1".to_owned());
            let mut feed = RexTerminalFeed::default();
            let mount_id = feed.mount(key.clone(), RemoteTerminal::new(component_ref::<Terminal>()));
            assert!(feed.sized(mount_id, 120, 35, true).resized);

            let pane = feed.panes.get_mut(&key).unwrap();
            // Snapshot restored at 80x24, immediately followed by Rex's mandatory initial resize APC
            // for the same 80x24 size: this must not falsely yield sizing ownership.
            pane.record_server_size((80, 24), false);
            assert!(pane.claimed);
            pane.record_server_size((80, 24), true);
            assert!(pane.claimed, "duplicate post-snapshot resize APC must keep claim");

            // A subsequent resize APC to a different size from another client yields ownership.
            pane.record_server_size((100, 30), true);
            assert!(!pane.claimed, "foreign resize to a different size must yield claim");
        });
    }

    #[test]
    fn passive_neighbor_layout_records_viewport_without_claiming_server_pty() {
        run_in_engine(|| {
            let active = ("rex".to_owned(), "session:1".to_owned(), "block:active".to_owned());
            let neighbor = ("rex".to_owned(), "session:1".to_owned(), "block:next".to_owned());
            let mut feed = RexTerminalFeed::default();
            feed.set_targets(Some(active.clone()), &[active, neighbor.clone()], false);
            let mount_id = feed.mount(neighbor.clone(), RemoteTerminal::new(component_ref::<Terminal>()));

            let sized = feed.sized_with_claim(mount_id, 90, 30, false);
            assert!(!sized.resized, "offscreen neighbor layout must stay passive and not send RexResize");
            assert!(sized.viewport_changed);
            assert_eq!(feed.viewport_size_for(&neighbor), Some((90, 30)));

            // Once the user navigates to the neighbor, claiming size fits it to the recorded viewport.
            assert_eq!(feed.claim_size(&neighbor).resize, Some((90, 30)));
        });
    }

    #[test]
    fn delta_apply_separates_stream_state_rev_from_text_rev() {
        run_in_engine(|| {
            let signals = RexFeedSignals {
                ready: signal(false),
                unsupported: signal(false),
                stream_state_rev: signal(0),
                text_rev: signal(0),
            };
            // First chunk makes stream ready -> bumps both stream_state_rev and text_rev.
            RexFeedSignalDelta {
                ready: Some(true),
                unsupported: None,
                bump_stream_state_rev: true,
                bump_text_rev: true,
            }
            .apply(signals);
            assert!(signals.ready.get_untracked());
            assert_eq!(signals.stream_state_rev.get_untracked(), 1);
            assert_eq!(signals.text_rev.get_untracked(), 1);

            // Subsequent PTY output chunks only bump text_rev, leaving stream_state_rev untouched.
            RexFeedSignalDelta { ready: None, unsupported: None, bump_stream_state_rev: false, bump_text_rev: true }
                .apply(signals);
            assert_eq!(signals.stream_state_rev.get_untracked(), 1);
            assert_eq!(signals.text_rev.get_untracked(), 2);
        });
    }

    #[test]
    fn passive_mount_does_not_steal_pty_size_and_reports_mismatch_until_claimed() {
        run_in_engine(|| {
            let key = ("rex".to_owned(), "session:1".to_owned(), "block:passive".to_owned());
            let mut feed = RexTerminalFeed::default();
            let mount_id = feed.mount(key.clone(), RemoteTerminal::new(component_ref::<Terminal>()));

            // Unfocused desktop launch or hidden sibling tab lays out passively: must not steal PTY.
            let passive = feed.sized(mount_id, 120, 40, false);
            assert!(!passive.resized, "passive mount must not emit RexResize");
            assert!(passive.viewport_changed);
            assert_eq!(feed.size_mismatch_for(&key), None, "no mismatch before stream is ready");

            // Server snapshot arrives at iPhone size 48x38 -> mismatch surfaces.
            let pane = feed.panes.get_mut(&key).unwrap();
            pane.ready = true;
            pane.record_server_size((48, 38), false);
            assert_eq!(feed.size_mismatch_for(&key), Some(RexSizeMismatch { server: (48, 38), viewport: (120, 40) }));

            // Further passive layout updates keep following passively without stealing, and bump
            // stream_state_rev because the mismatch viewport changed from 120x40 to 118x40.
            let passive_update = feed.sized(mount_id, 118, 40, false);
            assert!(!passive_update.resized);
            assert!(passive_update.signals.bump_stream_state_rev);

            // Explicit claim (focus, foreground resume, input, or Fit chip) clears mismatch immediately
            // and requests server resize to our viewport.
            let claim = feed.claim_size(&key);
            assert_eq!(claim, ClaimOutcome { resize: Some((118, 40)), state_changed: true });
            assert_eq!(feed.size_mismatch_for(&key), None, "claimed pane must clear Fit chip immediately");

            // Once claimed, active local resizes continue owning PTY sizing.
            assert!(feed.sized(mount_id, 116, 40, true).resized);
        });
    }

    #[test]
    fn early_layout_before_watch_and_background_resume_reclaim_on_active_watch() {
        run_in_engine(|| {
            let key_a = ("rex".to_owned(), "session:1".to_owned(), "block:a".to_owned());
            let key_b = ("rex".to_owned(), "session:1".to_owned(), "block:b".to_owned());
            let mut feed = RexTerminalFeed::default();
            feed.set_target(Some(key_a));

            // Pane B mounts and measures before `set_targets` watches it.
            let id_b = feed.mount(key_b.clone(), RemoteTerminal::new(component_ref::<Terminal>()));
            assert!(!feed.sized(id_b, 48, 38, true).resized);

            // Now `set_targets` activates pane B; `claim_unattempted_for` must emit its initial resize.
            feed.set_targets(Some(key_b.clone()), std::slice::from_ref(&key_b), false);
            let batch = feed.claim_unattempted_for(std::slice::from_ref(&key_b));
            assert_eq!(batch.resizes, vec![(key_b.clone(), (48, 38))]);
            // A second call must be a no-op once attempted.
            assert!(feed.claim_unattempted_for(std::slice::from_ref(&key_b)).resizes.is_empty());

            // Simulate mobile entering Lifecycle::Background (unwatch) then returning to foreground.
            feed.set_targets(None, &[], false);
            feed.set_targets(Some(key_b.clone()), std::slice::from_ref(&key_b), false);
            let after_bg = feed.claim_unattempted_for(std::slice::from_ref(&key_b));
            assert_eq!(after_bg.resizes, vec![(key_b, (48, 38))]);
        });
    }

    #[test]
    fn foreign_resize_surfaces_mismatch_and_bumps_stream_state_rev() {
        run_in_engine(|| {
            let key = ("rex".to_owned(), "session:1".to_owned(), "block:foreign".to_owned());
            let mut feed = RexTerminalFeed::default();
            let mount_id = feed.mount(key.clone(), RemoteTerminal::new(component_ref::<Terminal>()));
            assert!(feed.sized(mount_id, 48, 38, true).resized);

            let pane = feed.panes.get_mut(&key).unwrap();
            pane.ready = true;
            pane.record_server_size((48, 38), false);
            assert_eq!(feed.size_mismatch_for(&key), None);

            // Another client widens the PTY to 120x40 -> claim drops and mismatch appears.
            feed.panes.get_mut(&key).unwrap().record_server_size((120, 40), true);
            assert_eq!(feed.size_mismatch_for(&key), Some(RexSizeMismatch { server: (120, 40), viewport: (48, 38) }));

            let claim = feed.claim_size(&key);
            assert_eq!(claim, ClaimOutcome { resize: Some((48, 38)), state_changed: true });
            assert_eq!(feed.size_mismatch_for(&key), None);
        });
    }

    #[test]
    fn switching_back_to_tab_with_unchanged_size_skips_redundant_resize() {
        run_in_engine(|| {
            let key_a = ("rex".to_owned(), "session:1".to_owned(), "block:a".to_owned());
            let key_b = ("rex".to_owned(), "session:1".to_owned(), "block:b".to_owned());
            let mut feed = RexTerminalFeed::default();
            let id_a = feed.mount(key_a.clone(), RemoteTerminal::new(component_ref::<Terminal>()));
            feed.set_targets(Some(key_a.clone()), std::slice::from_ref(&key_a), false);
            assert!(feed.sized(id_a, 120, 40, true).resized);
            feed.panes.get_mut(&key_a).unwrap().record_server_size((120, 40), false);

            // Switch away to tab B (unwatching tab A), then switch back to tab A at the same size.
            feed.set_targets(Some(key_b.clone()), std::slice::from_ref(&key_b), false);
            feed.set_targets(Some(key_a.clone()), std::slice::from_ref(&key_a), false);
            let batch = feed.claim_unattempted_for(std::slice::from_ref(&key_a));
            assert!(
                batch.resizes.is_empty(),
                "switching back to a tab with unchanged size must skip redundant RexResize: {batch:?}"
            );

            // If another client resized the pane while we were unwatched, the snapshot mismatch
            // yields `claimed` so the Fit chip surfaces.
            let pane = feed.panes.get_mut(&key_a).unwrap();
            pane.ready = true;
            pane.record_server_size((90, 30), false);
            assert_eq!(feed.size_mismatch_for(&key_a), Some(RexSizeMismatch { server: (90, 30), viewport: (120, 40) }));
        });
    }

    #[test]
    fn switching_back_after_lazy_unmount_and_unwatch_skips_redundant_resize() {
        run_in_engine(|| {
            let key_a = ("rex".to_owned(), "session:1".to_owned(), "block:a".to_owned());
            let key_b = ("rex".to_owned(), "session:1".to_owned(), "block:b".to_owned());
            let mut feed = RexTerminalFeed::default();
            let id_a = feed.mount(key_a.clone(), RemoteTerminal::new(component_ref::<Terminal>()));
            feed.set_targets(Some(key_a.clone()), std::slice::from_ref(&key_a), false);
            assert!(feed.sized(id_a, 120, 40, true).resized);
            feed.panes.get_mut(&key_a).unwrap().record_server_size((120, 40), false);

            // Switch to tab B AND unmount tab A (matching desktop lazy mounting), deleting `PaneFeed`.
            feed.set_targets(Some(key_b.clone()), std::slice::from_ref(&key_b), false);
            assert!(feed.unmount(id_a));
            assert!(!feed.panes.contains_key(&key_a), "unwatched + unmounted pane must be pruned");

            // Switch back to tab A and mount a fresh Terminal at the same 120x40 viewport:
            // neither `sized` nor `claim_unattempted_for` may emit a redundant `Call::RexResize`.
            feed.set_targets(Some(key_a.clone()), std::slice::from_ref(&key_a), false);
            let id_a2 = feed.mount(key_a.clone(), RemoteTerminal::new(component_ref::<Terminal>()));
            assert!(
                !feed.sized(id_a2, 120, 40, true).resized,
                "remounting tab A at unchanged 120x40 must skip redundant RexResize"
            );
            let batch = feed.claim_unattempted_for(std::slice::from_ref(&key_a));
            assert!(batch.resizes.is_empty(), "claim_unattempted_for must stay empty: {batch:?}");

            // If another client resized tab A while unmounted, incoming snapshot surfaces mismatch.
            let pane = feed.panes.get_mut(&key_a).unwrap();
            pane.ready = true;
            pane.record_server_size((90, 30), false);
            assert_eq!(feed.size_mismatch_for(&key_a), Some(RexSizeMismatch { server: (90, 30), viewport: (120, 40) }));
        });
    }
}
