//! Coordinates agent live-dev-preview commands with connected Icebow UI clients.
//!
//! The `WebView` itself lives inside the Icebow UI client (macOS/iOS `WKWebView`, Windows
//! `WebView2`, Linux `WebKitGTK`, Android `WebView`). `PreviewHub` tracks connected UI clients and
//! open previews, broadcasts `Change::PreviewCommand`, and awaits the first client reply.

use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use anyhow::{Result, bail};
use icebow_proto::{MAX_PREVIEW_RESULT, PreviewCommand, SessionId, normalize_loopback_url};
use serde_json::Value;

use super::asked::Asked;
use crate::host::shared::{Change, Shared};

const OPEN_TIMEOUT: Duration = Duration::from_secs(12);
const QUERY_TIMEOUT: Duration = Duration::from_secs(8);

pub(in crate::host) struct PreviewHub {
    ui_clients: AtomicUsize,
    preview_clients: AtomicUsize,
    asked: Asked<Result<Value, String>>,
}

impl Default for PreviewHub {
    fn default() -> Self {
        Self { ui_clients: AtomicUsize::new(0), preview_clients: AtomicUsize::new(0), asked: Asked::default() }
    }
}

impl PreviewHub {
    pub(in crate::host) fn ui_connected(&self) {
        self.ui_clients.fetch_add(1, Ordering::Relaxed);
    }

    pub(in crate::host) fn ui_disconnected(&self) {
        self.ui_clients.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| Some(n.saturating_sub(1))).ok();
    }

    pub(in crate::host) fn has_ui_clients(&self) -> bool {
        self.ui_clients.load(Ordering::Relaxed) > 0
    }

    pub(in crate::host) fn set_preview_open(&self, was_open: &mut bool, open: bool) {
        if *was_open == open {
            return;
        }
        *was_open = open;
        if open {
            self.preview_clients.fetch_add(1, Ordering::Relaxed);
        } else {
            self.preview_clients.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| Some(n.saturating_sub(1))).ok();
        }
    }

    /// Dispatches a preview command to connected Icebow UI clients and awaits the first reply.
    pub(in crate::host) async fn execute(
        &self,
        shared: &Shared,
        session: SessionId,
        mut command: PreviewCommand,
    ) -> Result<Value> {
        let timeout = match &mut command {
            PreviewCommand::Open { url, .. } => {
                let Some(clean) = normalize_loopback_url(url) else {
                    bail!(
                        "Live dev preview only accepts loopback HTTP URLs on port 1024+ \
                         (e.g. http://localhost:5173). Got: `{url}`"
                    );
                };
                *url = clean;
                if self.ui_clients.load(Ordering::Relaxed) == 0 {
                    bail!(
                        "No Icebow UI client is connected to host a live preview. \
                         Open Icebow on a device, or fall back to a headless browser for inspection."
                    );
                }
                OPEN_TIMEOUT
            }
            PreviewCommand::Inspect { .. } | PreviewCommand::Console { .. } | PreviewCommand::Act { .. } => {
                if self.ui_clients.load(Ordering::Relaxed) == 0 {
                    bail!(
                        "No Icebow UI client is connected to host a live preview. \
                         Open Icebow on a device, or fall back to a headless browser for inspection."
                    );
                }
                if self.preview_clients.load(Ordering::Relaxed) == 0 {
                    bail!(
                        "No live dev preview is open in Icebow. Call `preview_open` with a \
                         `http://localhost:<port>` URL first (or open a dev server in the side panel)."
                    );
                }
                QUERY_TIMEOUT
            }
        };

        self.dispatch(shared, session, command, timeout).await
    }

    async fn dispatch(
        &self,
        shared: &Shared,
        session: SessionId,
        command: PreviewCommand,
        timeout: Duration,
    ) -> Result<Value> {
        let tell = |request_id| shared.tell(Change::PreviewCommand { request_id, session, command });
        match self.asked.ask("pv-", timeout, tell).await {
            Some(Ok(value)) => Ok(value),
            Some(Err(why)) => bail!("{why}"),
            None => bail!(
                "No Icebow UI client replied to the preview request within {}s. \
                 Make sure the side panel Preview is open and responsive, or fall back to a headless browser.",
                timeout.as_secs()
            ),
        }
    }

    /// Resolves a pending preview request with a connected client's reply.
    ///
    /// Returns `true` if this reply resolved an active request (duplicate replies from other
    /// connected devices are ignored and return `false`).
    pub(in crate::host) fn reply(&self, request_id: &str, ok: bool, result: Value) -> bool {
        let outcome = if ok {
            let size = serde_json::to_vec(&result).map(|b| b.len()).unwrap_or(usize::MAX);
            if size > MAX_PREVIEW_RESULT {
                Err(format!("Preview reply exceeded the {} KiB limit.", MAX_PREVIEW_RESULT / 1024))
            } else {
                Ok(result)
            }
        } else {
            let msg = result
                .as_str()
                .map(str::to_owned)
                .or_else(|| result.get("error").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_else(|| "Preview command failed in client WebView.".to_owned());
            Err(msg)
        };
        self.asked.answer(request_id, outcome)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;

    use icebow_proto::PreviewFocus;
    use serde_json::json;

    use super::*;

    struct TempDir(std::path::PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn test_shared(tag: &str) -> (TempDir, std::sync::Arc<Shared>) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "icebow-preview-test-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let shared = Shared::open(&dir).unwrap();
        (TempDir(dir), shared)
    }

    #[tokio::test]
    async fn open_rejects_non_loopback_urls() {
        let (_dir, shared) = test_shared("non-loopback");
        let hub = PreviewHub::default();
        hub.ui_connected();
        let err = hub
            .execute(
                &shared,
                SessionId("w1".into()),
                PreviewCommand::Open { url: "https://example.com".into(), focus: PreviewFocus::Auto },
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("loopback"));
    }

    #[tokio::test]
    async fn inspect_fails_fast_without_open_preview() {
        let (_dir, shared) = test_shared("no-preview");
        let hub = PreviewHub::default();
        let err = hub
            .execute(
                &shared,
                SessionId("w1".into()),
                PreviewCommand::Inspect { selector: None, max_depth: None, include_styles: false },
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("No Icebow UI client"));

        hub.ui_connected();
        let err2 = hub
            .execute(
                &shared,
                SessionId("w1".into()),
                PreviewCommand::Inspect { selector: None, max_depth: None, include_styles: false },
            )
            .await
            .unwrap_err();
        assert!(err2.to_string().contains("No live dev preview is open"));
    }

    #[tokio::test]
    async fn round_trip_resolves_first_reply_and_ignores_duplicates() {
        let (_dir, shared) = test_shared("round-trip");
        let hub = std::sync::Arc::new(PreviewHub::default());
        hub.ui_connected();
        let mut open_flag = false;
        hub.set_preview_open(&mut open_flag, true);

        let mut rx = shared.listen();
        let hub_bg = hub.clone();
        let shared_bg = shared.clone();
        let task = tokio::spawn(async move {
            hub_bg
                .execute(&shared_bg, SessionId("w1".into()), PreviewCommand::Console { level: None, clear: false })
                .await
        });

        let req_id = match rx.recv().await.unwrap() {
            Change::PreviewCommand { request_id, .. } => request_id,
            other => panic!("unexpected change: {other:?}"),
        };
        assert!(hub.reply(&req_id, true, json!({ "entries": [] })));
        assert!(!hub.reply(&req_id, true, json!({ "entries": ["duplicate"] })));

        let out = task.await.unwrap().unwrap();
        assert_eq!(out, json!({ "entries": [] }));
    }
}
