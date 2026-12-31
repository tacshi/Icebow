//! What a session's live agent is busy with, in the words its timeline shows, and since when.

use crate::machine::time::now_ms;

#[derive(Default)]
pub(in crate::host) struct Busy {
    told: Option<String>,
    job: Option<String>,
    /// The commands on other computers that its agent waits for, as their steps call them.
    waits: Vec<String>,
    /// The Icebow tools its agent called that have not answered yet, by call.
    tools: Vec<(Option<String>, String)>,
    /// When what it shows last changed.
    since_ms: u64,
}

impl Busy {
    pub(in crate::host) fn telling(text: &str) -> Self {
        Self { told: Some(text.to_owned()), since_ms: now_ms(), ..Self::default() }
    }

    /// Makes `change`, and gives what it shows from now on if that is something else.
    pub(in crate::host) fn change(&mut self, change: impl FnOnce(&mut Self)) -> Option<Option<String>> {
        let before = self.shown();
        change(self);
        let after = self.shown();
        (after != before).then(|| {
            self.since_ms = now_ms();
            after
        })
    }

    pub(in crate::host) fn shown(&self) -> Option<String> {
        self.job
            .clone()
            .or_else(|| self.waits.last().cloned())
            .or_else(|| self.tools.last().map(|(_, t)| t.clone()))
            .or_else(|| self.told.clone())
    }

    pub(in crate::host) fn since(&self) -> Option<u64> {
        self.shown().map(|_| self.since_ms)
    }

    pub(in crate::host) fn has_tool(&self) -> bool {
        self.job.is_some() || !self.waits.is_empty() || !self.tools.is_empty()
    }

    pub(in crate::host) fn tell(&mut self, text: Option<String>) {
        self.told = text;
    }

    /// Tells `text` no longer, unless something else is told by now.
    pub(in crate::host) fn untell(&mut self, text: &str) {
        self.told.take_if(|told| told == text);
    }

    pub(in crate::host) fn set_job(&mut self, text: Option<String>) {
        if text.is_none() {
            self.told = None;
        }
        self.job = text;
    }

    pub(in crate::host) fn wait_for(&mut self, label: &str) {
        self.waits.push(label.to_owned());
    }

    pub(in crate::host) fn waited_for(&mut self, label: &str) {
        if let Some(at) = self.waits.iter().rposition(|wait| wait == label) {
            self.waits.remove(at);
        }
    }

    pub(in crate::host) fn set_tool(&mut self, text: Option<String>, call: Option<String>) {
        match text {
            Some(text) => {
                match call.as_ref().and_then(|id| self.tools.iter_mut().find(|(c, _)| c.as_ref() == Some(id))) {
                    Some((_, kept)) => *kept = text,
                    None => self.tools.push((call, text)),
                }
            }
            None => {
                let pos = match &call {
                    Some(id) => self.tools.iter().rposition(|(c, _)| c.as_ref() == Some(id)),
                    None => self.tools.iter().rposition(|(c, _)| c.is_none()).or(self.tools.len().checked_sub(1)),
                };
                if let Some(pos) = pos {
                    self.tools.remove(pos);
                }
            }
        }
    }
}
