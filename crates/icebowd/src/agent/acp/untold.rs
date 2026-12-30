//! What an agent is still to be told: what came before in the session, and which projects and access
//! it has now. It goes ahead of the next words, whichever way they are sent, and waits past a
//! command, which an agent runs only when nothing comes before it.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
};

use super::Said;
use crate::agent::{Before, Did, Projects, is_command};

const MAX_SLEEP_INTERRUPTS_PER_TURN: u8 = 2;

struct TrackedSteer {
    text: String,
    files: Vec<PathBuf>,
    saw_step_done: bool,
}

/// Per-runner state tracking automatic foreground-sleep interruptions for the active turn.
#[derive(Default)]
pub(super) struct SleepGuard {
    turn: u64,
    interrupts: u8,
    interrupted_calls: HashSet<String>,
    resume_after_stop: Option<Said>,
    /// Mid-turn steers received during `turn` that have not yet received a post-step reply,
    /// kept across `"injected"` `_session/steering` acks and `Steering::Prompt` sends so a
    /// sleep-interrupt `session/cancel` never drops a user question the adapter had queued.
    turn_steers: Vec<TrackedSteer>,
}

impl SleepGuard {
    /// Resets per-turn counters and tracked steers when a distinct turn begins; preserves them
    /// across internal sleep-interrupt continuations of the same turn.
    pub(super) fn on_turn(&mut self, turn: u64) {
        if self.turn != turn {
            self.turn = turn;
            self.interrupts = 0;
            self.interrupted_calls.clear();
            self.turn_steers.clear();
        }
    }

    pub(super) fn can_interrupt(&self, tool_call_id: &str) -> bool {
        self.interrupts < MAX_SLEEP_INTERRUPTS_PER_TURN && !self.interrupted_calls.contains(tool_call_id)
    }

    pub(super) fn has_pending_followup(&self) -> bool {
        self.resume_after_stop.is_some()
    }

    /// Records a mid-turn steer accepted for `turn` before it is handed to the adapter.
    pub(super) fn note_steer(&mut self, turn: u64, text: &str, files: &[PathBuf]) {
        self.on_turn(turn);
        let trimmed = text.trim();
        if trimmed.is_empty() && files.is_empty() {
            return;
        }
        self.turn_steers.push(TrackedSteer { text: trimmed.to_owned(), files: files.to_vec(), saw_step_done: false });
    }

    /// Updates tracked steers as the agent finishes main-thread steps and emits post-step replies.
    pub(super) fn observe_turn_progress(&mut self, step_completed: bool, replied: bool) {
        if replied {
            self.turn_steers.retain(|steer| !steer.saw_step_done);
        }
        if step_completed {
            for steer in &mut self.turn_steers {
                steer.saw_step_done = true;
            }
        }
    }

    pub(super) fn record_interrupt(&mut self, turn: u64, tool_call_id: String, followup: Said) {
        self.on_turn(turn);
        self.interrupts += 1;
        self.interrupted_calls.insert(tool_call_id);
        self.resume_after_stop = Some(followup);
    }

    /// Completes a `finish_stop` pass: if a sleep-interrupt continuation is queued, builds it
    /// with any unanswered mid-turn steers (including ones already acked as `"injected"` or sent
    /// via `session/prompt`), pushes it onto `waiting`, and returns `true` so `Did::Stopped` is
    /// suppressed.
    pub(super) fn queue_followup_on_stop(
        &mut self,
        steering: &mut HashMap<u64, Said>,
        follow: &mut VecDeque<Said>,
        waiting: &mut VecDeque<Said>,
    ) -> bool {
        let Some(mut next) = self.resume_after_stop.take() else {
            return false;
        };
        steering.clear();
        follow.clear();
        append_tracked_steers(&mut next, &self.turn_steers);
        for steer in &mut self.turn_steers {
            steer.saw_step_done = true;
        }
        waiting.push_front(next);
        true
    }

    pub(super) fn cancel_followup(&mut self) {
        self.resume_after_stop = None;
    }

    /// Records a user steer arriving while a sleep-interrupt `session/cancel` is unwinding so
    /// the pending continuation includes it immediately once cancel finishes.
    pub(super) fn absorb_steer(&mut self, turn: u64, text: &str, files: &[PathBuf]) -> bool {
        if !self.resume_after_stop.as_ref().is_some_and(|f| f.turn == turn) {
            return false;
        }
        self.note_steer(turn, text, files);
        true
    }
}

fn append_tracked_steers(followup: &mut Said, steers: &[TrackedSteer]) {
    let mut entries = Vec::new();
    for steer in steers {
        if !steer.text.is_empty() {
            entries.push(steer.text.as_str());
        } else if !steer.files.is_empty() {
            entries.push("The person attached file(s).");
        }
        for file in &steer.files {
            if !followup.files.contains(file) {
                followup.files.push(file.clone());
            }
        }
    }
    if !entries.is_empty() {
        followup.text.push_str(
            "\n\nWhile this turn was running, the person also sent the following message(s) that \
             may not have reached you before the interrupt (oldest first):\n\n",
        );
        followup.text.push_str(&entries.join("\n\n---\n\n"));
        followup.text.push_str("\n\nAddress their message(s) directly first if you have not already.");
    }
}

#[derive(Default)]
pub(super) struct Untold {
    before: Option<Before>,
    projects: Projects,
    access: Option<&'static str>,
}

impl Untold {
    pub(super) fn new(projects: Projects) -> Self {
        Self { projects, ..Self::default() }
    }

    pub(super) fn projects_now(&mut self, now: Vec<PathBuf>) {
        self.projects.now = now;
    }

    /// The agent knows of the projects `told`, as it opened its session afresh or went back in it.
    pub(super) fn knows(&mut self, told: Vec<PathBuf>) {
        self.projects.told = told;
    }

    /// Leaves the agent to be told what came `before`, after any it already is to be told.
    pub(super) fn owe(&mut self, before: Before) {
        match &mut self.before {
            Some(owed) => {
                owed.text = format!("{}\n\n{}", owed.text, before.text);
                add_files(&mut owed.files, before.files);
            }
            None => self.before = Some(before),
        }
    }

    pub(super) fn owes_before(&self) -> bool {
        self.before.is_some()
    }

    pub(super) fn access_changed(&mut self, read_only: bool) {
        self.access = Some(if read_only {
            "[Icebow] Sidecar permissions changed to Read-only: inspect files and diffs only; do not edit files or run mutating commands."
        } else {
            "[Icebow] Sidecar permissions changed to Workspace: you may now edit files and run commands."
        });
    }

    /// Puts all of it ahead of `said`, unless that is a command.
    pub(super) fn go_before(&mut self, said: &mut Said, did: &impl Fn(u64, Did)) {
        if is_command(&said.text) {
            return;
        }
        let mut told = Vec::new();
        if let Some(before) = self.before.take() {
            did(said.turn, Did::BeforeWaits(false));
            told.push(before.text);
            let files = std::mem::replace(&mut said.files, before.files);
            add_files(&mut said.files, files);
        }
        if let Some(notice) = self.projects.take_notice() {
            did(said.turn, Did::ToldProjects { folders: self.projects.told.clone(), afresh: false });
            told.push(notice);
        }
        told.extend(self.access.take().map(str::to_owned));
        if told.is_empty() {
            return;
        }
        if !said.text.is_empty() {
            told.push(std::mem::take(&mut said.text));
        }
        said.text = told.join("\n\n");
    }
}

impl Projects {
    /// What the agent is to hear when the projects are not those it was last told of.
    fn take_notice(&mut self) -> Option<String> {
        let changes = [("added", missing(&self.now, &self.told)), ("removed", missing(&self.told, &self.now))];
        let changes: Vec<String> = changes
            .into_iter()
            .filter(|(_, folders)| !folders.is_empty())
            .map(|(change, folders)| {
                let what = if folders.len() == 1 { "repository" } else { "repositories" };
                format!("{change} {what}: {}", folders.join(", "))
            })
            .collect();
        if changes.is_empty() {
            return None;
        }
        let had_none = self.told.is_empty();
        self.told.clone_from(&self.now);
        let changes = changes.join("; ");
        let (more, after) = match self.without.as_str() {
            "" => ("", String::new()),
            _ if had_none => (" Guidance for having no project no longer applies.", String::new()),
            without if self.now.is_empty() => ("", format!("\n\n[Icebow] {without}")),
            _ => ("", String::new()),
        };
        Some(format!("[Session context updated \u{2014} {changes}.{more}]{after}"))
    }
}

/// Each of `folders` that is not in `others`, with its name first.
fn missing(folders: &[PathBuf], others: &[PathBuf]) -> Vec<String> {
    let named = |folder: &Path| {
        let name = folder.file_name().unwrap_or(folder.as_os_str());
        format!("{} ({})", name.display(), folder.display())
    };
    folders.iter().filter(|folder| !others.contains(folder)).map(|folder| named(folder)).collect()
}

fn add_files(files: &mut Vec<PathBuf>, more: Vec<PathBuf>) {
    for file in more {
        if !files.contains(&file) {
            files.push(file);
        }
    }
}
