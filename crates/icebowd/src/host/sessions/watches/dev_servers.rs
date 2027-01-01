//! The commands a session has run in the background: what the person types for it, and dev servers.

use std::{path::PathBuf, sync::Arc};

use anyhow::{Result, bail};
use icebow_proto::{Cells, Ran, Saying, SessionId, Shell};
use serde_json::{Value, json};

use crate::{
    agent::{self, HostCommand},
    host::{
        sessions::{
            Sessions,
            gates::{Started, ToRun},
        },
        shared::Screen,
    },
    machine::terminals::run,
};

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
        let line = command.trim().to_owned();
        if line.is_empty() {
            bail!("Dev server command cannot be empty.");
        }
        if let Some(low) = port.filter(|&port| port < 1024) {
            bail!("Dev server port must be 1024 or higher (got {low}).");
        }
        let label = name.as_deref().map(str::trim).filter(|name| !name.is_empty()).unwrap_or("dev server");
        let to_run = ToRun {
            title: format!("Start {label}?"),
            yes: "Start server",
            command: HostCommand { line: line.clone(), folder: dir.clone(), serves: true },
        };
        let sid = session.clone();
        self.run_command(session, to_run, move |host| async move {
            let answer = host.launch_dev_server(&sid, dir, line, name, port, ready_pattern, wait).await?;
            let news = Some(agent::told_dev_server_started(&answer));
            Ok(Started { answer, news })
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn launch_dev_server(
        &self,
        session: &SessionId,
        dir: PathBuf,
        command: String,
        name: Option<String>,
        port: Option<u16>,
        ready_pattern: Option<String>,
        wait: u64,
    ) -> Result<Value> {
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
