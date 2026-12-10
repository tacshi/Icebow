//! Right Stage panel state on Desk: companion sessions, opened files, live dev previews,
//! GitHub items, plans, changes, and handed files.

use alton_proto::{ProjectId, SessionId};
use nsh_core::prelude::*;

use super::Desk;
use crate::{host::Host, stage::Stage};

#[derive(Clone, PartialEq)]
pub(crate) struct OpenedGitHubItem {
    pub host: Host,
    pub project: ProjectId,
    pub kind: alton_proto::GitHubKind,
    pub number: u64,
}

#[derive(Clone, PartialEq)]
pub(crate) struct OpenedPreview {
    pub host: Host,
    pub session: Option<SessionId>,
    /// Logical dev URL shown in the address bar (e.g. `http://localhost:5173/dashboard`).
    pub logical_url: String,
    /// Actual loopback URL loaded in the WebView (equals `logical_url` on local host,
    /// or `http://127.0.0.1:<local_port><rest>` when tunneled from a remote host).
    pub load_url: String,
    /// Remote loopback port on `host` (when tunneled).
    pub remote_port: Option<u16>,
    /// Local forwarded loopback port on this client (when tunneled).
    pub local_port: Option<u16>,
    /// Optional request id from an agent `preview_open` call waiting for initial load.
    pub pending_open_request: Option<String>,
    /// Monotonic counter so opening the same URL again triggers a clean load/reload.
    pub nonce: u64,
}


impl Desk {
    pub(crate) fn stage(&self) -> Stage {
        self.stage
    }

    /// The companion session currently shown in the Right Stage, if any.
    pub(crate) fn beside(&self) -> Option<(Host, SessionId)> {
        self.beside.get()
    }

    /// Whether `(host, session)` is currently visible as the companion session in the Right Stage.
    pub(crate) fn is_beside(&self, host: &Host, session: &SessionId) -> bool {
        self.stage.is_surface_open(&crate::stage::SurfaceId::session())
            && self.beside.with(|b| b.as_ref().is_some_and(|(h, id)| h == host && id == session))
    }

    /// Opens `session` on `host` beside the main conversation in the Right Stage.
    pub(crate) fn open_beside(&self, host: &Host, session: &SessionId) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            if untracked(|| self.current() == *host && host.is_open(session)) {
                return;
            }
            host.follow(session);
            self.beside.set(Some((*host, session.clone())));
            self.stage.open(crate::stage::SurfaceId::session());
        });
    }

    /// Clears the companion session target without touching Stage (called when Stage closes the
    /// Session surface on its own).
    pub(crate) fn clear_beside(&self) {
        if self.beside.with_untracked(Option::is_some) {
            self.beside.set(None);
        }
    }

    /// Closes the companion session in the Right Stage.
    pub(crate) fn close_beside(&self) {
        batch(|| {
            self.beside.set(None);
            self.stage.close_surface(&crate::stage::SurfaceId::session());
        });
    }

    /// Swaps the main open session and the Right Stage companion session. If no main session is
    /// open, promotes the companion session to main and closes the Session surface.
    pub(crate) fn swap_beside(&self) {
        let Some((right_host, right_id)) = self.beside.get_untracked() else {
            return;
        };
        let left = untracked(|| {
            let current = self.current();
            current.open_session().map(|s| (current, s.id))
        });
        batch(|| {
            self.open_on(&right_host, &right_id);
            if let Some((left_host, left_id)) = left
                && (left_host != right_host || left_id != right_id)
            {
                left_host.follow(&left_id);
                self.beside.set(Some((left_host, left_id)));
                self.stage.open(crate::stage::SurfaceId::session());
            }
        });
    }

    /// The linked file currently displayed in the Right Stage, along with the host that serves it.
    pub(crate) fn opened_file(&self) -> Option<(Host, crate::host::OpenedFile)> {
        let host = self.file_host.get()?;
        host.opened_file().map(|file| (host, file))
    }

    /// Reads `path` (a linked file of `session` on `host`) and opens it in the Right Stage.
    pub(crate) fn open_file_in_stage(&self, host: Host, session: &SessionId, path: &str) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            if let Some(prev) = self.file_host.get_untracked()
                && prev != host
            {
                prev.close_file();
            }
            host.read_file(session, path);
            if untracked(|| host.opened_file().is_some()) {
                self.file_host.set(Some(host));
                self.stage.open(crate::stage::SurfaceId::file());
            } else {
                self.file_host.set(None);
                self.stage.close_surface(&crate::stage::SurfaceId::file());
            }
        });
    }

    /// Clears the opened file without touching Stage (called when Stage closes the File surface on
    /// its own).
    pub(crate) fn clear_opened_file(&self) {
        if let Some(host) = self.file_host.get_untracked() {
            host.close_file();
            self.file_host.set(None);
        }
    }

    /// Closes the opened file and its Right Stage surface.
    #[allow(dead_code)]
    pub(crate) fn close_opened_file(&self) {
        batch(|| {
            self.clear_opened_file();
            self.stage.close_surface(&crate::stage::SurfaceId::file());
        });
    }

    /// The live loopback dev preview currently open in Right Stage, if any.
    pub(crate) fn opened_preview(&self) -> Option<OpenedPreview> {
        self.opened_preview.get()
    }

    /// Opens a loopback dev server URL (`http://localhost:<port>...`) owned by `host` in Right
    /// Stage Preview, tunneling automatically over `alton-link` when `host` is a paired remote
    /// computer.
    pub(crate) fn open_preview_in_stage(
        &self,
        host: Host,
        session: Option<SessionId>,
        raw_url: &str,
        open_stage: bool,
        pending_open_request: Option<String>,
    ) -> Result<OpenedPreview, String> {
        let Some((remote_port, rest)) = alton_proto::parse_loopback_http_url(raw_url) else {
            return Err(format!("Live dev preview only accepts loopback HTTP URLs on port 1024+ (got `{raw_url}`)."));
        };
        let logical_url = format!("http://localhost:{remote_port}{rest}");
        let (load_url, tunneled_remote, tunneled_local) = if host.elsewhere() {
            if !self.prefs.preview_tunnels() {
                return Err("Turn on \u{201c}Tunnel localhost previews\u{201d} in Settings \u{2192} General to \
                     preview remote servers here."
                    .to_owned());
            }
            if !host.settings().is_some_and(|settings| settings.allow_tunnels) {
                let name = host.computer_name();
                return Err(format!(
                    "Turn on \u{201c}Allow localhost previews\u{201d} in {name}\u{2019}s Settings \u{2192} General to \
                     preview its local servers here."
                ));
            }
            let local_port = host
                .forward_port(remote_port)
                .ok_or_else(|| format!("Could not tunnel port {remote_port} from {}.", host.computer_name()))?;
            (format!("http://127.0.0.1:{local_port}{rest}"), Some(remote_port), Some(local_port))
        } else {
            (logical_url.clone(), None, None)
        };
        let nonce = self.preview_nonce.with(|n| *n + 1);
        self.preview_nonce.replace(nonce);
        let opened = OpenedPreview {
            host,
            session: session.or_else(|| host.open_session().map(|s| s.id)),
            logical_url,
            load_url,
            remote_port: tunneled_remote,
            local_port: tunneled_local,
            pending_open_request,
            nonce,
        };
        batch(|| {
            if open_stage && self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            self.opened_preview.set(Some(opened.clone()));
            if open_stage {
                self.stage.open(crate::stage::SurfaceId::preview());
            }
        });
        Ok(opened)
    }

    /// Updates the current preview's logical/load URL after in-page navigation without triggering
    /// a reload loop.
    pub(crate) fn update_preview_navigation(&self, logical_url: String, load_url: String) {
        self.opened_preview.update(|slot| {
            if let Some(open) = slot {
                open.logical_url = logical_url;
                open.load_url = load_url;
            }
        });
    }

    /// Clears any pending agent `preview_open` request id once answered.
    pub(crate) fn take_pending_preview_open_request(&self) -> Option<String> {
        let mut taken = None;
        self.opened_preview.update(|slot| {
            if let Some(open) = slot {
                taken = open.pending_open_request.take();
            }
        });
        taken
    }

    /// Clears the opened preview without touching Stage (called when Stage closes Preview).
    pub(crate) fn clear_opened_preview(&self) {
        if let Some(prev) = self.opened_preview.get_untracked() {
            prev.host.report_preview_status(false, None);
            self.opened_preview.set(None);
        }
    }

    /// The GitHub pull request or issue currently displayed in the Right Stage, if any.
    pub(crate) fn opened_github_item(&self) -> Option<OpenedGitHubItem> {
        self.github_item.get()
    }

    /// Opens a GitHub pull request or issue in the Right Stage.
    pub(crate) fn open_github_item_in_stage(
        &self,
        host: Host,
        project: ProjectId,
        kind: alton_proto::GitHubKind,
        number: u64,
    ) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            self.github_item.set(Some(OpenedGitHubItem { host, project, kind, number }));
            self.stage.open(crate::stage::SurfaceId::github());
        });
    }

    /// Clears the opened GitHub item without touching Stage (called when Stage closes the GitHub
    /// surface on its own).
    pub(crate) fn clear_opened_github_item(&self) {
        if let Some(item) = self.github_item.get_untracked() {
            item.host.github().update(|g| {
                g.detail_loading = false;
                g.detail_request = None;
                g.detail_interrupted = false;
                g.detail_error = None;
                g.asked = None;
            });
            self.github_item.set(None);
        }
    }

    /// Closes the opened GitHub item and its Right Stage surface.
    pub(crate) fn close_opened_github_item(&self) {
        batch(|| {
            self.clear_opened_github_item();
            self.stage.close_surface(&crate::stage::SurfaceId::github());
        });
    }

    /// The plan currently displayed in the Right Stage, along with the host that serves it.
    pub(crate) fn opened_plan(&self) -> Option<(Host, crate::host::Reviewed)> {
        let host = self.plan_host.get()?;
        host.reviewed().map(|plan| (host, plan))
    }

    /// Opens the plan `session`'s agent asks to carry out in the Right Stage.
    pub(crate) fn open_plan_in_stage(&self, host: Host, session: &SessionId) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            if let Some(prev) = self.plan_host.get_untracked()
                && prev != host
            {
                prev.close_plan();
            }
            host.open_plan(session);
            self.plan_host.set(Some(host));
            self.stage.open(crate::stage::SurfaceId::plan());
        });
    }

    /// Opens a kept historical plan of `session` in the Right Stage for reading.
    pub(crate) fn read_plan_in_stage(&self, host: Host, session: &SessionId, plan: SharedString) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            if let Some(prev) = self.plan_host.get_untracked()
                && prev != host
            {
                prev.close_plan();
            }
            host.read_plan(session, plan);
            self.plan_host.set(Some(host));
            self.stage.open(crate::stage::SurfaceId::plan());
        });
    }

    /// Clears the opened plan without touching Stage (called when Stage closes the Plan surface on
    /// its own).
    pub(crate) fn clear_opened_plan(&self) {
        if let Some(host) = self.plan_host.get_untracked() {
            host.close_plan();
            self.plan_host.set(None);
        }
    }

    /// Closes the opened plan and its Right Stage surface.
    pub(crate) fn close_opened_plan(&self) {
        batch(|| {
            self.clear_opened_plan();
            self.stage.close_surface(&crate::stage::SurfaceId::plan());
        });
    }

    /// The host whose session Changes diff is currently displayed in the Right Stage, if any.
    pub(crate) fn opened_changes(&self) -> Option<(Host, crate::host::Shown)> {
        let host = self.changes_host.get()?;
        host.shown().map(|shown| (host, shown))
    }

    /// Syncs an active `host.shown()` Changes view into the Right Stage.
    pub(crate) fn sync_changes_in_stage(&self, host: Host) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            if let Some(prev) = self.changes_host.get_untracked()
                && prev != host
            {
                prev.close_result();
            }
            self.changes_host.set(Some(host));
            self.stage.open(crate::stage::SurfaceId::changes());
        });
    }

    /// Clears the opened Changes view without touching Stage (called when Stage closes the Changes
    /// surface on its own).
    pub(crate) fn clear_opened_changes(&self) {
        if let Some(host) = self.changes_host.get_untracked() {
            host.close_result();
            self.changes_host.set(None);
        }
    }

    /// The host whose handed or attached files list is currently displayed in the Right Stage.
    pub(crate) fn opened_handed_files(&self) -> Option<(Host, crate::host::Files)> {
        let host = self.handed_host.get()?;
        host.files().map(|files| (host, files))
    }

    /// Syncs an active `host.files()` handed/attached list into the Right Stage.
    pub(crate) fn sync_handed_files_in_stage(&self, host: Host) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            if let Some(prev) = self.handed_host.get_untracked()
                && prev != host
            {
                prev.close_files();
            }
            self.handed_host.set(Some(host));
            self.stage.open(crate::stage::SurfaceId::files());
        });
    }

    /// Clears the opened handed/attached files list without touching Stage (called when Stage
    /// closes the Files surface on its own).
    pub(crate) fn clear_opened_handed_files(&self) {
        if let Some(host) = self.handed_host.get_untracked() {
            host.close_files();
            self.handed_host.set(None);
        }
    }

}
