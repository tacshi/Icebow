//! What is asked of projects and the files in them: to browse, read, open and change them.

use std::ops::ControlFlow;

use anyhow::Result;
use icebow_proto::Call;
use serde_json::{Value, json};

use super::By;
use crate::host::Host;

impl Host {
    pub(super) async fn of_files(&self, call: Call, by: By<'_>) -> Result<ControlFlow<Value, Call>> {
        let By { screen, .. } = by;
        let (sessions, results) = (&self.sessions, &self.results);
        let done = |()| Value::Null;
        let answer: Result<Value> = match call {
            Call::Attach { id, name, at, data } => {
                let sessions = sessions.clone();
                tokio::task::spawn_blocking(move || sessions.attach(id.as_deref(), &name, at, &data.0)).await?
            }
            Call::TakeFile { name, bytes } => Ok(serde_json::to_value(results.take(&name, bytes)?)?),
            Call::GitStatus { session } => {
                Ok(json!({ "session": session, "checkouts": self.git.checkouts(&session).await? }))
            }
            Call::GitAct { session, at, act } => self.git_act(&session, at, act).await,
            Call::Patch { session, turn, all_turns, project, file } => {
                results.patched(&session, turn, all_turns, project, file).await
            }
            Call::AddProject { path } => sessions.add_project(&path).map(done),
            Call::Folders { path } => Ok(json!({ "listing": sessions.list_folders(path).await? })),
            Call::BrowseFiles { path, session, show_hidden, sort } => {
                Ok(json!({ "files_listing": sessions.browse_files(path, session.as_ref(), show_hidden, sort).await? }))
            }
            Call::Branches { project } => Ok(json!({ "branches": sessions.branches(&project).await? })),
            Call::RemoveProject { project } => sessions.remove_project(&project).map(done),
            Call::ManagedProjectStatus { project } => {
                Ok(json!({ "status": sessions.managed_project_status(&project).await? }))
            }
            Call::RemoveManagedProject { project, force } => {
                sessions.remove_managed_project(&project, force).await.map(done)
            }
            Call::Attached { session } => {
                let base = results.open_attached(&session)?;
                Ok(json!({ "attached": results.attached_files(&session), "from": base, "by": session }))
            }
            Call::Files { session } => {
                let base = results.open_files(&session)?;
                Ok(json!({ "handed": results.handed_files(&session), "from": base, "by": session }))
            }
            Call::Open { session } => {
                results.ensure_changes(&session)?;
                let (openers, opener) = (results.openers(screen), results.opener(screen));
                Ok(json!({ "of": session, "openers": openers, "opener": opener }))
            }
            Call::OpenIn { session, opener } => {
                let results = results.clone();
                tokio::task::spawn_blocking(move || results.open_in(&session, &opener, screen)).await??;
                Ok(Value::Null)
            }
            Call::OpenFile { session, path } => {
                let results = results.clone();
                tokio::task::spawn_blocking(move || results.open_file(&session, &path, screen)).await??;
                Ok(Value::Null)
            }
            Call::EditFile { session, path } => {
                let results = results.clone();
                let draft = tokio::task::spawn_blocking(move || results.edit_file(&session, &path)).await??;
                Ok(json!(draft))
            }
            Call::WriteFile { session, path, text, version } => {
                let results = results.clone();
                let write = move || results.write_file(&session, &path, &text, &version);
                Ok(json!(tokio::task::spawn_blocking(write).await??))
            }
            Call::ReadFile { session, path } => {
                let worker = results.clone();
                let of = session.clone();
                let file = tokio::task::spawn_blocking(move || worker.read_file(&of, &path, screen)).await??;
                let from = (!file.download.is_empty()).then(|| results.files_door(&session).ok()).flatten();
                let mut reply = json!({ "file": file, "of": session });
                if let Some(from) = from {
                    reply["from"] = json!(from);
                }
                Ok(reply)
            }
            Call::ListArtifacts { session } => {
                let worker = results.clone();
                let of = session.clone();
                let artifacts = tokio::task::spawn_blocking(move || worker.session_artifacts(&of)).await??;
                Ok(json!({ "of": session, "artifacts": artifacts }))
            }
            other => return Ok(ControlFlow::Continue(other)),
        };
        answer.map(ControlFlow::Break)
    }
}
