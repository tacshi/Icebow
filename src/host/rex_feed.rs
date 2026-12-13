//! Streams live `rex.data.terminal.v1` bytes (initial `GHOSTSNP` binary snapshot followed by raw
//! PTY output with inline `ESC _ rex1;<nonce>;<json> ESC \` APC control sequences) into a mounted
//! `nsh_base::Terminal` component.
//!
//! To prevent cursor/wrap corruption when multiple Rex clients share one pane at different sizes,
//! the local Ghostty grid always follows the Rex server's authoritative `(cols, rows)` from the
//! initial `GHOSTSNP` snapshot and in-band `rex1` resize frames. Alton only requests a server PTY
//! resize when the user explicitly fits or interacts with the pane (or resizes an already-claimed
//! viewport).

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
    pub server_size: Signal<Option<(u16, u16)>>,
    pub viewport_size: Signal<Option<(u16, u16)>>,
    pub text_rev: Signal<u64>,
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

struct MountedTerminal {
    id: u64,
    key: (String, String, String),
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
}

/// Bridges incoming `Update::RexOutput` chunks into the currently mounted Rex terminal widget.
pub(crate) struct RexTerminalFeed {
    target: Option<(String, String, String)>,
    mounted: Option<MountedTerminal>,
    next_mount_id: u64,
    server_size: Option<(u16, u16)>,
    /// True once the user has explicitly claimed sizing (by typing, quick-replying, or clicking
    /// Fit), or while the server already matches our viewport size. Reset to `false` whenever
    /// another Rex client resizes the pane to a different size.
    claimed: bool,
    waiting: Vec<PendingChunk>,
    waiting_bytes: usize,
    phase: StreamPhase,
}

impl Default for RexTerminalFeed {
    fn default() -> Self {
        Self {
            target: None,
            mounted: None,
            next_mount_id: 0,
            server_size: None,
            claimed: false,
            waiting: Vec::new(),
            waiting_bytes: 0,
            phase: StreamPhase::Idle,
        }
    }
}

impl RexTerminalFeed {
    pub(crate) fn set_target(&mut self, target: Option<(String, String, String)>) -> bool {
        if self.target == target {
            return false;
        }
        self.target = target;
        self.waiting.clear();
        self.waiting_bytes = 0;
        self.phase = StreamPhase::Idle;
        self.server_size = None;
        self.claimed = false;
        true
    }

    /// Returns the measured viewport size of the currently mounted terminal when it matches the
    /// active stream target (preserving size across transient disconnects without remounting).
    pub(crate) fn viewport_size_for_target(&self) -> Option<(u16, u16)> {
        let target = self.target.as_ref()?;
        let mounted = self.mounted.as_ref()?;
        (mounted.key == *target).then_some(mounted.viewport_size).flatten()
    }

    pub(crate) fn mount(&mut self, key: (String, String, String), view: ComponentRef<Terminal>) -> u64 {
        let switched = self.target.as_ref() != Some(&key);
        if switched {
            self.target = Some(key.clone());
            self.waiting.clear();
            self.waiting_bytes = 0;
            self.phase = StreamPhase::Idle;
            self.server_size = None;
        }
        self.next_mount_id = self.next_mount_id.wrapping_add(1).max(1);
        let id = self.next_mount_id;
        self.mounted = Some(MountedTerminal { id, key, view, sized: false, viewport_size: None });
        self.claimed = false;
        id
    }

    pub(crate) fn unmount(&mut self, mount_id: u64) -> bool {
        if self.mounted.as_ref().is_some_and(|m| m.id == mount_id) {
            self.mounted = None;
            self.claimed = false;
            true
        } else {
            false
        }
    }

    /// Records the mounted terminal's viewport cell capacity `(cols, rows)`, flushes any queued
    /// stream chunks, and returns whether the viewport changed and whether this Alton view
    /// currently owns sizing so the server PTY should resize to match the new viewport.
    pub(crate) fn sized(&mut self, mount_id: u64, cols: u16, rows: u16, signals: RexFeedSignals) -> SizedOutcome {
        let Some(mounted) = self.mounted.as_mut().filter(|m| m.id == mount_id) else {
            return SizedOutcome::default();
        };
        let next = (cols, rows);
        let prev_viewport = mounted.viewport_size;
        mounted.sized = true;
        mounted.viewport_size = Some(next);
        if self.target.as_ref() != Some(&mounted.key) {
            return SizedOutcome::default();
        }
        if signals.viewport_size.get_untracked() != Some(next) {
            signals.viewport_size.set(Some(next));
        }
        self.flush(signals);

        if prev_viewport == Some(next) {
            return SizedOutcome::default();
        }
        // Only resize the remote PTY on window/layout changes when this client already owns the
        // pane size (either claimed by interaction/Fit, or the server was previously matched to
        // our viewport before we dragged the window).
        let previously_in_sync = prev_viewport.is_some() && self.server_size == prev_viewport;
        if (self.claimed || previously_in_sync) && self.server_size != Some(next) {
            self.claimed = true;
            return SizedOutcome { resized: true, viewport_changed: true };
        }
        SizedOutcome { resized: false, viewport_changed: true }
    }

    /// Marks this Alton view as the active interacting client for `key` and returns the viewport
    /// size to send via `Call::RexResize` if it differs from the server's current grid (or when
    /// `force` is true, e.g. pressing the explicit Fit button).
    pub(crate) fn claim_size(&mut self, key: &(String, String, String), force: bool) -> Option<(u16, u16)> {
        if self.target.as_ref() != Some(key) {
            return None;
        }
        self.claimed = true;
        let viewport = self.mounted.as_ref().filter(|m| m.key == *key)?.viewport_size?;
        if force {
            return Some(viewport);
        }
        if self.server_size != Some(viewport) {
            if matches!(self.phase, StreamPhase::Unsupported) {
                // Without GHOSTSNP / in-band resize metadata, remember the claimed size once so
                // subsequent keystrokes do not send redundant `Call::RexResize` frames.
                self.server_size = Some(viewport);
            }
            Some(viewport)
        } else {
            None
        }
    }

    pub(crate) fn terminal_text(&self) -> Option<String> {
        let text = self.mounted.as_ref()?.view.api::<TerminalApi>()?.text();
        let trimmed = text.trim_end_matches('\n').to_owned();
        (!trimmed.is_empty()).then_some(trimmed)
    }

    pub(crate) fn matches_target(&self, host_id: &str, session_id: &str, block_id: &str) -> bool {
        self.target.as_ref().is_some_and(|(h, s, b)| {
            (h == host_id || h.eq_ignore_ascii_case(host_id)) && s == session_id && b == block_id
        })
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
        signals: RexFeedSignals,
    ) {
        if !self.matches_target(host_id, session_id, block_id) {
            return;
        }
        if let Some(api) = self.api() {
            self.apply(&api, &data, fresh, nonce, signals);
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
            }
        }
    }

    fn api(&self) -> Option<std::rc::Rc<TerminalApi>> {
        let target = self.target.as_ref()?;
        let mounted = self.mounted.as_ref()?;
        if mounted.key != *target || !mounted.sized {
            return None;
        }
        mounted.view.api::<TerminalApi>()
    }

    fn flush(&mut self, signals: RexFeedSignals) {
        let Some(api) = self.api() else { return };
        let queued = std::mem::take(&mut self.waiting);
        self.waiting_bytes = 0;
        for chunk in queued {
            self.apply(&api, &chunk.data, chunk.fresh, chunk.nonce, signals);
        }
    }

    fn record_server_size(&mut self, size: (u16, u16), from_inband_resize: bool, signals: RexFeedSignals) {
        self.server_size = Some(size);
        if signals.server_size.get_untracked() != Some(size) {
            signals.server_size.set(Some(size));
        }
        if self.viewport_size_for_target() == Some(size) {
            self.claimed = true;
        } else if from_inband_resize {
            // Another attached Rex client resized the pane; follow them passively instead of
            // fighting over the PTY size.
            self.claimed = false;
        }
    }

    fn apply_pieces(&mut self, api: &TerminalApi, pieces: Vec<RexStreamPiece>, signals: RexFeedSignals) {
        let mut wrote_bytes = false;
        for piece in pieces {
            match piece {
                RexStreamPiece::Bytes(bytes) => {
                    if !bytes.is_empty() {
                        api.write_bytes(&bytes);
                        wrote_bytes = true;
                        if !signals.ready.get_untracked() {
                            signals.ready.set(true);
                        }
                    }
                }
                RexStreamPiece::Resize { cols, rows } => {
                    api.set_grid_size(cols, rows);
                    self.record_server_size((cols, rows), true, signals);
                }
            }
        }
        if wrote_bytes {
            signals.text_rev.update(|n| *n = n.wrapping_add(1));
        }
    }

    fn apply(&mut self, api: &TerminalApi, data: &[u8], fresh: bool, nonce: Option<u64>, signals: RexFeedSignals) {
        if fresh {
            if signals.unsupported.get_untracked() {
                signals.unsupported.set(false);
            }
            self.phase = if nonce.is_some() {
                StreamPhase::AwaitingSnapshot { buf: Vec::new(), nonce }
            } else {
                if let Some((cols, rows)) = self.viewport_size_for_target() {
                    api.set_grid_size(cols, rows);
                    self.record_server_size((cols, rows), false, signals);
                }
                api.reset();
                // `format: "vt"` fallback snapshots dump styled text without cursor positioning or
                // DECTCEM visibility state, so keep the hardware cursor hidden unless the payload
                // explicitly enables it.
                api.write_bytes(b"\x1b[?25l");
                if data.is_empty() {
                    if !signals.ready.get_untracked() {
                        signals.ready.set(true);
                    }
                    signals.text_rev.update(|n| *n = n.wrapping_add(1));
                }
                StreamPhase::Streaming { apc: RexApcFilter::new(None) }
            };
        }

        match &mut self.phase {
            StreamPhase::Idle => {
                // Chunk arrived without an explicit fresh marker; treat as raw VT output.
                let mut apc = RexApcFilter::new(nonce);
                let pieces = apc.push_pieces(data);
                self.phase = StreamPhase::Streaming { apc };
                self.apply_pieces(api, pieces, signals);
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
                        self.record_server_size(snap_size, false, signals);
                        if !signals.ready.get_untracked() {
                            signals.ready.set(true);
                        }
                        signals.text_rev.update(|n| *n = n.wrapping_add(1));
                        self.apply_pieces(api, pieces, signals);
                    }
                    Ok(None) => {
                        // Still waiting for remaining bytes of the GHOSTSNP snapshot.
                    }
                    Err(()) => {
                        if !buf.starts_with(SNAPSHOT_MAGIC) {
                            // Not a Ghostty snapshot (e.g. raw VT bytes); render directly.
                            let raw = std::mem::take(buf);
                            if let Some((cols, rows)) = self.viewport_size_for_target() {
                                api.set_grid_size(cols, rows);
                                self.record_server_size((cols, rows), false, signals);
                            }
                            api.reset();
                            let mut apc = RexApcFilter::new(nonce);
                            let pieces = apc.push_pieces(&raw);
                            self.phase = StreamPhase::Streaming { apc };
                            self.apply_pieces(api, pieces, signals);
                        } else {
                            // Client emulator does not support GHOSTSNP (e.g. Linux VtEmulator).
                            buf.clear();
                            if !signals.unsupported.get_untracked() {
                                signals.unsupported.set(true);
                            }
                            self.phase = StreamPhase::Unsupported;
                        }
                    }
                }
            }
            StreamPhase::Streaming { apc } => {
                let pieces = apc.push_pieces(data);
                self.apply_pieces(api, pieces, signals);
            }
            StreamPhase::Unsupported => {}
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
            let signals = RexFeedSignals {
                ready: signal(false),
                unsupported: signal(false),
                server_size: signal(None),
                viewport_size: signal(None),
                text_rev: signal(0),
            };
            let key = ("rex".to_owned(), "session:1".to_owned(), "block:1".to_owned());
            let mut feed = RexTerminalFeed::default();
            let mount_id = feed.mount(key.clone(), component_ref::<Terminal>());
            assert_eq!(feed.sized(mount_id, 46, 22, signals), SizedOutcome { resized: false, viewport_changed: true });
            assert_eq!(feed.viewport_size_for_target(), Some((46, 22)));
            assert_eq!(signals.viewport_size.get_untracked(), Some((46, 22)));

            // Disconnect clears stream target but keeps the mounted view's measured viewport.
            assert!(feed.set_target(None));
            assert_eq!(feed.viewport_size_for_target(), None);

            // Reconnect restores the measured viewport without waiting for a new layout event.
            assert!(feed.set_target(Some(key.clone())));
            assert_eq!(feed.viewport_size_for_target(), Some((46, 22)));
            assert_eq!(feed.claim_size(&key, false), Some((46, 22)));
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
            assert!(feed.mounted.is_none());

            // Switching to pane B before pane A's cleanup runs must not let A unmount B.
            let id_a2 = feed.mount(key_a, component_ref::<Terminal>());
            let id_b = feed.mount(key_b.clone(), component_ref::<Terminal>());
            assert!(!feed.unmount(id_a2));
            assert_eq!(feed.mounted.as_ref().map(|m| m.id), Some(id_b));
            assert!(feed.unmount(id_b));
            assert!(feed.mounted.is_none());
        });
    }

    #[test]
    fn unsupported_snapshot_mode_claims_size_once_instead_of_every_keystroke() {
        run_in_engine(|| {
            let signals = RexFeedSignals {
                ready: signal(false),
                unsupported: signal(false),
                server_size: signal(None),
                viewport_size: signal(None),
                text_rev: signal(0),
            };
            let key = ("rex".to_owned(), "session:1".to_owned(), "block:1".to_owned());
            let mut feed = RexTerminalFeed::default();
            let mount_id = feed.mount(key.clone(), component_ref::<Terminal>());
            feed.sized(mount_id, 50, 20, signals);
            feed.phase = StreamPhase::Unsupported;

            assert_eq!(feed.claim_size(&key, false), Some((50, 20)));
            assert_eq!(feed.claim_size(&key, false), None);
            assert_eq!(feed.claim_size(&key, true), Some((50, 20)));
        });
    }
}
