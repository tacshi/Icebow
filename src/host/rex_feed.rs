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

/// Bridges incoming `Update::RexOutput` chunks into the currently mounted Rex terminal widget.
pub(crate) struct RexTerminalFeed {
    target: Option<(String, String, String)>,
    view: Option<ComponentRef<Terminal>>,
    sized: bool,
    viewport_size: Option<(u16, u16)>,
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
            view: None,
            sized: false,
            viewport_size: None,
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
        self.viewport_size = None;
        self.server_size = None;
        self.claimed = false;
        true
    }

    pub(crate) fn mount(&mut self, key: (String, String, String), view: ComponentRef<Terminal>) {
        let switched = self.target.as_ref() != Some(&key);
        if switched {
            self.target = Some(key);
            self.waiting.clear();
            self.waiting_bytes = 0;
            self.phase = StreamPhase::Idle;
            self.server_size = None;
        }
        self.view = Some(view);
        self.sized = false;
        self.viewport_size = None;
        self.claimed = false;
    }

    pub(crate) fn unmount(&mut self, key: &(String, String, String)) {
        if self.target.as_ref() == Some(key) {
            self.view = None;
            self.sized = false;
            self.viewport_size = None;
            self.claimed = false;
        }
    }

    /// Records the mounted terminal's viewport cell capacity `(cols, rows)`, flushes any queued
    /// stream chunks, and returns `true` only when this Alton view currently owns sizing and the
    /// server PTY should resize to match the new viewport.
    pub(crate) fn sized(
        &mut self,
        key: &(String, String, String),
        cols: u16,
        rows: u16,
        signals: RexFeedSignals,
    ) -> bool {
        if self.target.as_ref() != Some(key) {
            return false;
        }
        let next = (cols, rows);
        let prev_viewport = self.viewport_size;
        self.sized = true;
        self.viewport_size = Some(next);
        if signals.viewport_size.get_untracked() != Some(next) {
            signals.viewport_size.set(Some(next));
        }
        self.flush(signals);

        if prev_viewport == Some(next) {
            return false;
        }
        // Only resize the remote PTY on window/layout changes when this client already owns the
        // pane size (either claimed by interaction/Fit, or the server was previously matched to
        // our viewport before we dragged the window).
        let previously_in_sync = prev_viewport.is_some() && self.server_size == prev_viewport;
        if (self.claimed || previously_in_sync) && self.server_size != Some(next) {
            self.claimed = true;
            return true;
        }
        false
    }

    /// Marks this Alton view as the active interacting client for `key` and returns the viewport
    /// size to send via `Call::RexResize` if it differs from the server's current grid (or when
    /// `force` is true, e.g. pressing the explicit Fit button).
    pub(crate) fn claim_size(&mut self, key: &(String, String, String), force: bool) -> Option<(u16, u16)> {
        if self.target.as_ref() != Some(key) {
            return None;
        }
        self.claimed = true;
        let viewport = self.viewport_size?;
        if force || self.server_size != Some(viewport) { Some(viewport) } else { None }
    }

    pub(crate) fn terminal_text(&self) -> Option<String> {
        let text = self.view?.api::<TerminalApi>()?.text();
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
        self.view.filter(|_| self.sized).and_then(|v| v.api::<TerminalApi>())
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
        if self.viewport_size == Some(size) {
            self.claimed = true;
        } else if from_inband_resize {
            // Another attached Rex client resized the pane; follow them passively instead of
            // fighting over the PTY size.
            self.claimed = false;
        }
    }

    fn apply_pieces(&mut self, api: &TerminalApi, pieces: Vec<RexStreamPiece>, signals: RexFeedSignals) {
        for piece in pieces {
            match piece {
                RexStreamPiece::Bytes(bytes) => {
                    if !bytes.is_empty() {
                        api.write_bytes(&bytes);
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
    }

    fn apply(&mut self, api: &TerminalApi, data: &[u8], fresh: bool, nonce: Option<u64>, signals: RexFeedSignals) {
        if fresh {
            if signals.unsupported.get_untracked() {
                signals.unsupported.set(false);
            }
            self.phase = if nonce.is_some() {
                StreamPhase::AwaitingSnapshot { buf: Vec::new(), nonce }
            } else {
                if let Some((cols, rows)) = self.viewport_size {
                    api.set_grid_size(cols, rows);
                    self.record_server_size((cols, rows), false, signals);
                }
                api.reset();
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
                        self.apply_pieces(api, pieces, signals);
                    }
                    Ok(None) => {
                        // Still waiting for remaining bytes of the GHOSTSNP snapshot.
                    }
                    Err(()) => {
                        if !buf.starts_with(SNAPSHOT_MAGIC) {
                            // Not a Ghostty snapshot (e.g. raw VT bytes); render directly.
                            let raw = std::mem::take(buf);
                            if let Some((cols, rows)) = self.viewport_size {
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
    use super::*;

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
}
