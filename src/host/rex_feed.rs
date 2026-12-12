//! Streams live `rex.data.terminal.v1` bytes (initial `GHOSTSNP` binary snapshot followed by raw
//! PTY output with inline `ESC _ rex1;<nonce>;<json> ESC \` APC control sequences) into a mounted
//! `nsh_base::Terminal` component.

use nsh_base::{Terminal, TerminalApi};
use nsh_core::prelude::*;

const MAX_BUFFERED_BYTES: usize = 4 * 1024 * 1024;
const MAX_APC_BYTES: usize = 16 * 1024;
const SNAPSHOT_MAGIC: &[u8; 8] = b"GHOSTSNP";

/// Streaming filter that strips Rex's inline APC control messages
/// (`ESC _ rex1;<nonce>;<json> ESC \`) from a live `rex.data.terminal.v1` byte stream while
/// passing all other VT/ANSI/OSC/Kitty-graphics sequences through untouched.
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

    pub(crate) fn push(&mut self, input: &[u8]) -> Vec<u8> {
        let Some(ref prefix) = self.prefix else {
            return input.to_vec();
        };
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
                        // Complete APC sequence. Drop only when it carries the exact Rex nonce prefix.
                        if !self.buf.starts_with(prefix) {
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
        out
    }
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
    last_size: Option<(u16, u16)>,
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
            last_size: None,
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
        self.last_size = None;
        true
    }

    pub(crate) fn mount(&mut self, key: (String, String, String), view: ComponentRef<Terminal>) {
        let switched = self.target.as_ref() != Some(&key);
        if switched {
            self.target = Some(key);
            self.waiting.clear();
            self.waiting_bytes = 0;
            self.phase = StreamPhase::Idle;
        }
        self.view = Some(view);
        self.sized = false;
        self.last_size = None;
    }

    pub(crate) fn unmount(&mut self, key: &(String, String, String)) {
        if self.target.as_ref() == Some(key) {
            self.view = None;
            self.sized = false;
            self.last_size = None;
        }
    }

    /// Marks the mounted terminal as laid out at `(cols, rows)`, flushes any queued stream chunks,
    /// and returns `true` when the size changed so the caller can notify Rex via `Call::RexResize`.
    pub(crate) fn sized(
        &mut self,
        key: &(String, String, String),
        cols: u16,
        rows: u16,
        has_output: Signal<bool>,
        unsupported: Signal<bool>,
    ) -> bool {
        if self.target.as_ref() != Some(key) {
            return false;
        }
        self.sized = true;
        self.flush(has_output, unsupported);
        let next = (cols, rows);
        if self.last_size == Some(next) {
            return false;
        }
        self.last_size = Some(next);
        true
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

    pub(crate) fn take(
        &mut self,
        host_id: &str,
        session_id: &str,
        block_id: &str,
        data: Vec<u8>,
        fresh: bool,
        nonce: Option<u64>,
        has_output: Signal<bool>,
        unsupported: Signal<bool>,
    ) {
        if !self.matches_target(host_id, session_id, block_id) {
            return;
        }
        if let Some(api) = self.api() {
            self.apply(&api, &data, fresh, nonce, has_output, unsupported);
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

    fn flush(&mut self, has_output: Signal<bool>, unsupported: Signal<bool>) {
        let Some(api) = self.api() else { return };
        let queued = std::mem::take(&mut self.waiting);
        self.waiting_bytes = 0;
        for chunk in queued {
            self.apply(&api, &chunk.data, chunk.fresh, chunk.nonce, has_output, unsupported);
        }
    }

    fn apply(
        &mut self,
        api: &TerminalApi,
        data: &[u8],
        fresh: bool,
        nonce: Option<u64>,
        has_output: Signal<bool>,
        unsupported: Signal<bool>,
    ) {
        if fresh {
            if unsupported.get_untracked() {
                unsupported.set(false);
            }
            self.phase = if nonce.is_some() {
                StreamPhase::AwaitingSnapshot { buf: Vec::new(), nonce }
            } else {
                api.reset();
                StreamPhase::Streaming { apc: RexApcFilter::new(None) }
            };
        }

        match &mut self.phase {
            StreamPhase::Idle => {
                // Chunk arrived without an explicit fresh marker; treat as raw VT output.
                let mut apc = RexApcFilter::new(nonce);
                let clean = apc.push(data);
                if !clean.is_empty() {
                    api.write_bytes(&clean);
                    if !has_output.get_untracked() {
                        has_output.set(true);
                    }
                }
                self.phase = StreamPhase::Streaming { apc };
            }
            StreamPhase::AwaitingSnapshot { buf, nonce } => {
                buf.extend_from_slice(data);
                let nonce = *nonce;
                match api.restore_snapshot(buf) {
                    Ok(Some(consumed)) => {
                        let trailing = buf[consumed..].to_vec();
                        let mut apc = RexApcFilter::new(nonce);
                        let clean = apc.push(&trailing);
                        if !clean.is_empty() {
                            api.write_bytes(&clean);
                        }
                        if !has_output.get_untracked() {
                            has_output.set(true);
                        }
                        self.phase = StreamPhase::Streaming { apc };
                    }
                    Ok(None) => {
                        // Still waiting for remaining bytes of the GHOSTSNP snapshot.
                    }
                    Err(()) => {
                        if !buf.starts_with(SNAPSHOT_MAGIC) {
                            // Not a Ghostty snapshot (e.g. raw VT bytes); render directly.
                            let raw = std::mem::take(buf);
                            api.reset();
                            let mut apc = RexApcFilter::new(nonce);
                            let clean = apc.push(&raw);
                            if !clean.is_empty() {
                                api.write_bytes(&clean);
                            }
                            if !has_output.get_untracked() {
                                has_output.set(true);
                            }
                            self.phase = StreamPhase::Streaming { apc };
                        } else {
                            // Client emulator does not support GHOSTSNP (e.g. Linux VtEmulator).
                            buf.clear();
                            if !unsupported.get_untracked() {
                                unsupported.set(true);
                            }
                            self.phase = StreamPhase::Unsupported;
                        }
                    }
                }
            }
            StreamPhase::Streaming { apc } => {
                let clean = apc.push(data);
                if !clean.is_empty() {
                    api.write_bytes(&clean);
                    if !has_output.get_untracked() {
                        has_output.set(true);
                    }
                }
            }
            StreamPhase::Unsupported => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apc_filter_strips_matching_rex_messages_even_across_chunks() {
        let mut filter = RexApcFilter::new(Some(987654));
        let mut out = Vec::new();
        out.extend(filter.push(b"hello "));
        out.extend(filter.push(b"\x1b_rex1;987654;{\"type\":\"resize\","));
        out.extend(filter.push(b"\"cols\":100,\"rows\":30}\x1b\\world"));
        assert_eq!(out, b"hello world");
    }

    #[test]
    fn apc_filter_preserves_ansi_kitty_and_spoofed_nonce_sequences() {
        let mut filter = RexApcFilter::new(Some(42));
        let input = b"\x1b[32mgreen\x1b[0m\x1b_Ga=T,f=100;AAAA\x1b\\\x1b_rex1;99;{\"type\":\"resize\"}\x1b\\ok";
        assert_eq!(filter.push(input), input);
    }

    #[test]
    fn apc_filter_passes_everything_through_when_nonce_is_none() {
        let mut filter = RexApcFilter::new(None);
        let input = b"\x1b_rex1;42;{}\x1b\\plain";
        assert_eq!(filter.push(input), input);
    }
}
