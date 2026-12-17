use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{Cells, Choice, ChoiceKind, Ran, Request, Saying, SessionId, Shell};
use serde_json::{Value, json};

use super::{Sessions, first_repository};
use crate::{host::shared::Screen, machine::terminals::run};

static DEV_SERVER_APPROVALS: AtomicU64 = AtomicU64::new(1);
const DEV_SERVER_APPROVAL_WAIT: u64 = 60;

impl Sessions {
    pub(in crate::host) async fn run(
        self: &Arc<Self>,
        session: &SessionId,
        command: &str,
        size: Cells,
        screen: Screen,
    ) -> Result<Shell> {
        let command = command.trim().to_owned();
        if command.is_empty() {
            bail!("There was nothing to run.")
        }
        let folder = self.shell_folder(Some(session), &[])?;
        let (terminals, of) = (self.terminals.clone(), session.clone());
        let (shell, ran) =
            tokio::task::spawn_blocking(move || terminals.run(&folder, Some(of), size, &command)).await??;
        let (host, session) = (Arc::downgrade(self), session.clone());
        tokio::spawn(async move {
            let Ok(ran) = ran.await else { return };
            let Some(host) = host.upgrade() else { return };
            if let Err(why) = host.tell_ran(&session, ran, screen) {
                crate::host_log!("the agent of {} was not told what was run: {why:#}", session.0);
            }
        });
        Ok(shell)
    }

    fn tell_ran(self: &Arc<Self>, session: &SessionId, ran: Ran, screen: Screen) -> Result<()> {
        let said =
            Saying { text: run::said(&ran), session: Some(session.clone()), ran: Some(ran), ..Saying::default() };
        self.send(&said, screen).map(drop)
    }

    /// Resolves and validates a dev server working directory inside `session`'s workspace folders.
    pub(in crate::host) fn dev_server_folder(&self, session: &SessionId, requested: Option<&str>) -> Result<PathBuf> {
        let roots = self.folders(session)?;
        let base = first_repository(roots.clone(), |folder| folder.join(".git").exists());
        let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(base);
        };
        let path = Path::new(raw);
        let candidate = if path.is_absolute() { path.to_path_buf() } else { base.join(path) };
        let canonical = std::fs::canonicalize(&candidate)
            .with_context(|| format!("Dev server folder does not exist: {}", candidate.display()))?;
        if !canonical.is_dir() {
            bail!("Dev server folder is not a directory: {}", canonical.display());
        }
        let allowed =
            roots.iter().filter_map(|root| std::fs::canonicalize(root).ok()).any(|root| canonical.starts_with(&root));
        if !allowed {
            bail!("Dev server folder must stay inside this session's workspace folders.");
        }
        Ok(canonical)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::host) async fn start_dev_server(
        self: &Arc<Self>,
        session: &SessionId,
        command: String,
        name: Option<String>,
        folder: Option<String>,
        port: Option<u16>,
        ready_pattern: Option<String>,
        wait: u64,
    ) -> Result<Value> {
        let dir = self.dev_server_folder(session, folder.as_deref())?;
        let roots = self.folders(session)?;
        let planning = self.is_session_planning(session);
        let safe_under_guardian =
            !planning && self.setup.guardian() && crate::agent::is_safe_dev_server_command(&command, &roots);
        if !safe_under_guardian {
            let req_id = format!("dev-{}", DEV_SERVER_APPROVALS.fetch_add(1, Ordering::Relaxed));
            let label = name.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or("dev server");
            let request = Request {
                id: req_id.clone(),
                title: format!("Start {label}?"),
                what: Some(format!("{}\n\nFolder: {}", command.trim(), dir.display())),
                choices: vec![
                    Choice { id: "allow".into(), name: "Start server".into(), kind: ChoiceKind::AllowOnce },
                    Choice { id: "reject".into(), name: "Decline".into(), kind: ChoiceKind::RejectOnce },
                ],
                plan: None,
                questions: Vec::new(),
                details: Vec::new(),
                errand: None,
                url: None,
            };
            struct OnDrop<F: FnOnce()>(Option<F>);
            impl<F: FnOnce()> Drop for OnDrop<F> {
                fn drop(&mut self) {
                    if let Some(f) = self.0.take() {
                        f();
                    }
                }
            }
            let expire_id = req_id.clone();
            let pending = OnDrop(Some(|| {
                let _ = self.expire_approval(session, &expire_id);
            }));
            let mut answered = self.raise(session, request)?;
            let choice = match tokio::time::timeout(Duration::from_secs(DEV_SERVER_APPROVAL_WAIT), &mut answered).await
            {
                Ok(Ok(choice)) => choice,
                Ok(Err(_)) => bail!("Dev server approval was cancelled."),
                Err(_) => {
                    if self.expire_approval(session, &req_id)? {
                        bail!("Dev server approval expired after {DEV_SERVER_APPROVAL_WAIT}s.");
                    }
                    answered.await.context("Dev server approval was cancelled.")?
                }
            };
            drop(pending);
            if choice != "allow" {
                bail!("The person declined starting `{}`.", command.trim());
            }
        }
        let started =
            self.terminals.start_dev_server(session.clone(), dir, command, name, port, ready_pattern, wait).await?;
        let status = if started.shell.ended.is_some() {
            "exited"
        } else if started.ready {
            "running"
        } else {
            "starting"
        };
        let server = started.shell.dev_server.as_ref();
        let display_name = server
            .map(|s| s.display_name(started.shell.command.as_deref()).to_owned())
            .unwrap_or_else(|| started.shell.title.clone());
        let detected_port = server.and_then(|s| s.port);
        let url = server.and_then(|s| s.preview_url());
        self.plugin_dev_server_started(session, &started.shell, &display_name, detected_port, url.as_deref(), status);
        Ok(json!({
            "terminal_id": started.shell.id.0,
            "name": display_name,
            "folder": started.shell.folder,
            "command": started.shell.command,
            "port": detected_port,
            "url": url,
            "status": status,
            "exit_code": started.shell.ended,
            "allow_tunnels": self.setup.allow_tunnels(),
            "output": started.output,
            "output_cut": started.output_cut,
        }))
    }

    pub(in crate::host) fn stop_dev_server(&self, session: &SessionId, target: Option<&str>) -> Result<Value> {
        let stopped = self.terminals.stop_dev_servers(session, target)?;
        let items: Vec<Value> = stopped
            .into_iter()
            .map(|shell| {
                let server = shell.dev_server.as_ref();
                json!({
                    "terminal_id": shell.id.0,
                    "name": server.map(|s| s.display_name(shell.command.as_deref())).unwrap_or(&shell.title),
                    "port": server.and_then(|s| s.port),
                    "url": server.and_then(|s| s.preview_url()),
                })
            })
            .collect();
        self.plugin_dev_server_stopped(session, &items);
        Ok(json!({ "stopped": items }))
    }
}
