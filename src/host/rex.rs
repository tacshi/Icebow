use alton_proto::{Bytes, Call};
use nsh_core::prelude::*;

use super::{Host, RexCache, rex_feed};

impl Host {
    pub(crate) fn rex_add_host(&self, label: Option<String>, host: String, port: Option<u16>) {
        if !self.ask(Call::RexAddHost { label, host, port }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn rex_remove_host(&self, id: &str) {
        if !self.ask(Call::RexRemoveHost { id: id.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn rex_set_enabled(&self, id: &str, enabled: bool) {
        if !self.ask(Call::RexSetEnabled { id: id.to_owned(), enabled }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn rex_set_notify_blocked(&self, id: &str, notify_blocked: bool) {
        if !self.ask(Call::RexSetNotifyBlocked { id: id.to_owned(), notify_blocked }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn rex_tailnet_peers(&self) -> Vec<alton_proto::TailscalePeer> {
        self.rex_peers.get()
    }

    pub(crate) fn rex_peers_loading(&self) -> bool {
        self.rex_peers_loading.get()
    }

    pub(crate) fn refresh_rex_tailnet_peers(&self) {
        self.rex_peers_loading.set(true);
        if !self.ask(Call::RexTailnetPeers {}) {
            self.rex_peers_loading.set(false);
        }
    }

    pub(crate) fn rex_shown(&self) -> bool {
        self.settings.with(|s| s.as_ref().is_some_and(|st| !st.rex_hosts.is_empty()))
    }

    pub(crate) fn rex_blocked_count(&self) -> usize {
        self.settings.with(|s| {
            s.as_ref().map_or(0, |st| st.rex_hosts.iter().filter(|h| h.enabled).map(|h| h.blocked_count).sum())
        })
    }

    pub(crate) fn rex_cache(&self) -> Signal<RexCache> {
        self.rex
    }

    pub(crate) fn rex_refresh_list(&self, host: Option<String>) {
        self.rex.update(|r| {
            r.list_loading = true;
            r.list_error = None;
        });
        if !self.ask(Call::RexList { host }) {
            self.rex.update(|r| {
                r.list_loading = false;
                r.list_error = Some("The host did not hear that.".to_owned());
            });
        }
    }

    pub(crate) fn rex_read_pane(&self, host: String, session: String, block: String, lines: Option<usize>) {
        let key = (host.clone(), session.clone(), block.clone());
        self.rex.update(|r| {
            if r.pane_target.as_ref() != Some(&key) {
                r.pane = None;
            }
            r.pane_target = Some(key);
            r.pane_loading = true;
            r.pane_error = None;
        });
        if !self.ask(Call::RexRead { host, session, block: Some(block), lines }) {
            self.rex.update(|r| {
                r.pane_loading = false;
                r.pane_error = Some("The host did not hear that.".to_owned());
            });
        }
    }

    pub(crate) fn rex_watch(&self, target: Option<(String, String, String, Option<usize>)>) {
        let Some((host, session, block, lines)) = target else {
            let was_live = self.rex.with_untracked(|r| r.pane_live);
            self.rex_feed.with(|feed| {
                feed.set_target(None);
            });
            self.rex_stream_ready.set(false);
            self.rex_stream_unsupported.set(false);
            self.rex_server_size.set(None);
            self.rex_viewport_size.set(None);
            if !was_live {
                return;
            }
            self.rex.update(|r| {
                r.pane_live = false;
            });
            let _ = self.ask(Call::RexWatch {
                host: None,
                session: None,
                block: None,
                lines: None,
                vt_only: false,
                cols: None,
                rows: None,
                update_viewport: false,
            });
            return;
        };
        let key = (host.clone(), session.clone(), block.clone());
        let already_live = self.rex.with_untracked(|r| r.pane_live && r.pane_target.as_ref() == Some(&key));
        if already_live {
            return;
        }
        self.start_rex_watch(host, session, block, lines);
    }

    /// Forces a fresh `rex.watch` stream + metadata read for the active Rex pane (e.g. Refresh button).
    pub(crate) fn rex_refresh_stream(&self, host: String, session: String, block: String, lines: Option<usize>) {
        self.rex_stream_ready.set(false);
        self.rex_stream_unsupported.set(false);
        self.start_rex_watch(host, session, block, lines);
    }

    fn start_rex_watch(&self, host: String, session: String, block: String, lines: Option<usize>) {
        let key = (host.clone(), session.clone(), block.clone());
        let (switched_feed, known_viewport) = self.rex_feed.with(|feed| {
            let switched = feed.set_target(Some(key.clone()));
            let viewport = feed.viewport_size_for_target();
            (switched, viewport)
        });
        if switched_feed {
            self.rex_stream_ready.set(false);
            self.rex_stream_unsupported.set(false);
            self.rex_server_size.set(None);
            self.rex_viewport_size.set(known_viewport);
        } else if self.rex_viewport_size.get_untracked() != known_viewport {
            self.rex_viewport_size.set(known_viewport);
        }
        self.rex.update(|r| {
            let switched = r.pane_target.as_ref() != Some(&key);
            if switched {
                r.pane = None;
            }
            r.pane_target = Some(key);
            r.pane_loading = switched || r.pane.is_none();
            r.pane_error = None;
            r.pane_live = true;
        });
        let vt_only = !crate::terminal::supports_snapshot();
        let (cols, rows) = known_viewport.map_or((None, None), |(c, r)| (Some(c), Some(r)));
        if !self.ask(Call::RexWatch {
            host: Some(host),
            session: Some(session),
            block: Some(block),
            lines,
            vt_only,
            cols,
            rows,
            update_viewport: false,
        }) {
            self.rex.update(|r| {
                r.pane_live = false;
                r.pane_loading = false;
                r.pane_error = Some("The host did not hear that.".to_owned());
            });
        }
    }

    pub(super) fn rex_feed_signals(&self) -> rex_feed::RexFeedSignals {
        rex_feed::RexFeedSignals {
            ready: self.rex_stream_ready,
            unsupported: self.rex_stream_unsupported,
            server_size: self.rex_server_size,
            viewport_size: self.rex_viewport_size,
            text_rev: self.rex_text_rev,
        }
    }

    pub(crate) fn rex_mount_terminal(
        &self,
        key: (String, String, String),
        view: ComponentRef<nsh_base::Terminal>,
    ) -> u64 {
        let mount_id = self.rex_feed.with(|feed| feed.mount(key, view));
        self.rex_viewport_size.set(None);
        mount_id
    }

    pub(crate) fn rex_unmount_terminal(&self, mount_id: u64) {
        if self.rex_feed.with(|feed| feed.unmount(mount_id)) {
            self.rex_viewport_size.set(None);
        }
    }

    pub(crate) fn rex_terminal_sized(&self, mount_id: u64, key: &(String, String, String), cols: u16, rows: u16) {
        let signals = self.rex_feed_signals();
        let outcome = self.rex_feed.with(|feed| feed.sized(mount_id, cols, rows, signals));
        if outcome.resized {
            self.rex_resize(key.0.clone(), key.1.clone(), key.2.clone(), cols, rows);
        } else if outcome.viewport_changed
            && cols > 0
            && rows > 0
            && self.rex.with_untracked(|r| r.pane_live && r.pane_target.as_ref() == Some(key))
        {
            let _ = self.ask(Call::RexWatch {
                host: Some(key.0.clone()),
                session: Some(key.1.clone()),
                block: Some(key.2.clone()),
                lines: None,
                vt_only: !crate::terminal::supports_snapshot(),
                cols: Some(cols),
                rows: Some(rows),
                update_viewport: true,
            });
        }
    }

    /// Claims PTY sizing for the active Rex terminal when the user types or interacts, sending
    /// `Call::RexResize` only if the viewport size differs from the server's current grid.
    pub(crate) fn rex_claim_size(&self, key: &(String, String, String)) {
        if let Some((cols, rows)) = self.rex_feed.with(|feed| feed.claim_size(key, false)) {
            self.rex_resize(key.0.clone(), key.1.clone(), key.2.clone(), cols, rows);
        }
    }

    /// Explicitly fits the remote Rex PTY to Alton's current viewport size.
    pub(crate) fn rex_fit_terminal(&self, key: &(String, String, String)) {
        if let Some((cols, rows)) = self.rex_feed.with(|feed| feed.claim_size(key, true)) {
            self.rex_resize(key.0.clone(), key.1.clone(), key.2.clone(), cols, rows);
        }
    }

    pub(crate) fn rex_server_size(&self) -> Option<(u16, u16)> {
        self.rex_server_size.get()
    }

    pub(crate) fn rex_viewport_size(&self) -> Option<(u16, u16)> {
        self.rex_viewport_size.get()
    }

    pub(crate) fn rex_stream_ready(&self) -> bool {
        self.rex_stream_ready.get()
    }

    pub(crate) fn rex_stream_unsupported(&self) -> bool {
        self.rex_stream_unsupported.get()
    }

    pub(crate) fn rex_terminal_text(&self) -> Option<String> {
        self.rex_feed.with(|feed| feed.terminal_text())
    }

    pub(crate) fn rex_text_rev(&self) -> u64 {
        self.rex_text_rev.get()
    }

    pub(crate) fn rex_write(&self, host: String, session: String, block: String, data: Vec<u8>) {
        if data.is_empty() {
            return;
        }
        let _ = self.ask(Call::RexWrite { host, session, block, data: Bytes(data) });
    }

    /// Submits a composed text reply to a Rex terminal block via `Call::RexSend` (which wraps
    /// multiline text in bracketed paste and pauses briefly before pressing Enter so TUI coding
    /// agents submit cleanly).
    pub(crate) fn rex_send(&self, host: String, session: String, block: String, message: String) {
        if message.trim().is_empty() {
            return;
        }
        if !self.ask(Call::RexSend {
            host,
            session,
            block: Some(block),
            message,
            submit: true,
            notify_on_done: false,
            include_reply_hint: false,
            from_session: None,
            wait_seconds: 0,
        }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn rex_resize(&self, host: String, session: String, block: String, cols: u16, rows: u16) {
        if cols == 0 || rows == 0 {
            return;
        }
        let _ = self.ask(Call::RexResize { host, session, block, cols, rows });
    }

    pub(crate) fn rex_add_pane(
        &self,
        host: String,
        session: String,
        anchor_block: Option<String>,
        cwd: Option<String>,
    ) {
        self.rex.update(|r| r.adding_pane = true);
        if !self.ask(Call::RexAddPane { host, session, anchor_block, cwd }) {
            self.rex.update(|r| r.adding_pane = false);
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn rex_close_pane(&self, host: String, session: String, block: String) {
        // Optimistically remove the block from cached list so the tab closes immediately.
        self.rex.update(|r| {
            if let Some(list) = r.list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
            {
                s.blocks.retain(|b| b.block_id != block);
                if s.blocks.is_empty() {
                    h.sessions.retain(|s| s.session_id != session);
                }
            }
        });
        if !self.ask(Call::RexClosePane { host, session, block }) {
            self.say("The host did not hear that.");
            self.rex_refresh_list(None);
        }
    }

    pub(crate) fn rex_rename_session(&self, host: String, session: String, label: String) {
        let trimmed = label.trim().to_owned();
        if !trimmed.is_empty() {
            self.rex.update(|r| {
                if let Some(list) = r.list.as_mut()
                    && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                    && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
                {
                    s.label = trimmed.clone();
                }
                if let Some(pane) = r.pane.as_mut()
                    && (pane.host_id == host || pane.host.eq_ignore_ascii_case(&host))
                    && pane.session_id == session
                {
                    pane.session_label = trimmed.clone();
                }
            });
        }
        if !self.ask(Call::RexRenameSession { host, session, label: trimmed }) {
            self.say("The host did not hear that.");
            self.rex_refresh_list(None);
        }
    }

    pub(crate) fn rex_start_pane(
        &self,
        host: String,
        label: Option<String>,
        cwd: Option<String>,
        command: Option<String>,
    ) {
        self.rex.update(|r| {
            r.starting = true;
            r.start_error = None;
        });
        let sent = self.ask(Call::RexStart {
            host,
            label,
            cwd,
            command,
            notify_on_done: false,
            include_reply_hint: false,
            from_session: None,
            wait_seconds: 0,
        });
        if !sent {
            self.rex.update(|r| {
                r.starting = false;
                r.start_error = Some("The host did not hear that.".to_owned());
            });
        }
    }
}
