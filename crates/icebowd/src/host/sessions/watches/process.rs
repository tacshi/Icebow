//! Watching a process that already runs here, as one the agent started in a shell of its own. It is
//! only looked at, so the person is not asked.

use std::time::Duration;

use anyhow::{Context, Result};
use icebow_proto::TaskState;

use super::{format_command_wakeup, under_way::Watching};
use crate::machine::processes::Running;

const POLL_INTERVAL: Duration = Duration::from_secs(1);

pub(super) struct ProcessRun {
    process: Running,
    what: String,
}

impl ProcessRun {
    pub(super) fn find(pid: u64) -> Result<Self> {
        let process = u32::try_from(pid).ok().and_then(Running::of).with_context(|| {
            format!("Process {pid} is not running on this computer. If it has ended already, look at what it left.")
        })?;
        let what = match process.program() {
            Some(program) => format!("{program} (process {pid})"),
            None => format!("process {pid}"),
        };
        Ok(Self { process, what })
    }

    /// Its program and id.
    pub(super) fn what(&self) -> String {
        self.what.clone()
    }

    /// Sees it to its end. It is left to run when it is watched no longer.
    pub(super) async fn follow(self, mut watching: Watching, name: String, timeout: Duration, on_done: Option<String>) {
        watching.show(&format!("Watching {}. What it prints is not shown here.\n", self.what));
        let ends = async {
            while !self.process.has_ended() {
                tokio::time::sleep(POLL_INTERVAL).await;
            }
        };
        let in_time = tokio::select! {
            () = watching.stopped() => return,
            ended = tokio::time::timeout(timeout, ends) => ended.is_ok(),
        };
        if in_time {
            let news = format_command_wakeup(&name, None, None, "", on_done.as_deref());
            watching.end(TaskState::Completed, "Ended".to_owned(), Some(news));
        } else {
            let secs = timeout.as_secs();
            let news = format!("Background watch timed out after {secs}s: {name}.\n\nThe process still runs.");
            watching.end(TaskState::Failed, "Timed out".to_owned(), Some(news));
        }
    }
}
