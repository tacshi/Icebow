//! Next-prompt predictions after a turn finishes, either in-session or on a side session
//! (`Guessing::Aside`) so real work cancels or drops any in-flight guess cleanly.

use std::time::Duration;

use serde_json::{Value, json};

use super::{
    CANCEL_GRACE, Doing, Runner,
    wire::{Refused, trim_tail},
};
use crate::agent::{Did, dialect::Guessing, shape};

const OWN: Duration = Duration::from_secs(2);
const OWN_ASIDE: Duration = Duration::from_millis(200);
const GUESS: usize = 160;
const ASIDE_SAID: usize = 800;
const ASIDE_REPLIED: usize = 2000;

pub(super) const PREDICT: &str = "This question is from Icebow, not from the person. In one line of at most twelve words, \
write the request this person is most likely to send you next, in their own words, as they would type it. Write \
only that line. Use no tools.";

pub(super) enum Guess {
    /// Waiting briefly before asking, in case the agent sends its own suggestion.
    Waiting(tokio::time::Instant),
    /// Waiting for `session/new` to open the side session (`Guessing::Aside`).
    Opening(u64),
    /// Waiting for the prediction `session/prompt` response (v1) or acceptance ack (v2).
    Asked(u64),
    /// ACP v2: `session/prompt` was accepted and we wait for an idle `state_update`.
    WaitingIdle,
}

fn trim_head(text: &str, max_chars: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('\u{2026}');
    out
}

fn aside_prompt(said: &str, replied: &str) -> String {
    let asked = trim_head(said, ASIDE_SAID);
    let answered = trim_tail(replied, ASIDE_REPLIED);
    format!(
        "This question is from Icebow, not from the person. Based on the latest exchange below, \
         in one line of at most twelve words, write the request this person is most likely to send you next, \
         in their own words, as they would type it. Write only that line. Use no tools.\n\n\
         Person:\n{asked}\n\n\
         Agent:\n{answered}"
    )
}

fn asks_for_predictions() -> bool {
    std::env::var("ICEBOW_PREDICT").map_or(true, |say| say != "off")
}

impl<F: Fn(u64, Did)> Runner<F> {
    pub(super) fn aside(&self) -> bool {
        self.session.as_ref().is_some_and(|session| session.wire.dialect.guessing == Guessing::Aside)
    }

    pub(super) fn after(&self, turn: u64, waiting_on_plan: bool) -> Doing {
        if !self.waiting.is_empty() || !self.pending.is_empty() || waiting_on_plan || self.needs_folder_reconnect {
            return Doing::Idle;
        }
        let guessing = self.session.as_ref().map_or(Guessing::Off, |session| session.wire.dialect.guessing);
        if guessing == Guessing::Off {
            return Doing::Idle;
        }
        let aside = guessing == Guessing::Aside;
        if aside && self.last_replied.trim().is_empty() {
            return Doing::Idle;
        }
        let wait = if aside { OWN_ASIDE } else { OWN };
        Doing::Guessing {
            turn,
            state: Guess::Waiting(tokio::time::Instant::now() + wait),
            seen: shape::Turn::default(),
        }
    }

    /// Cancels or drops any in-flight guess so real work can proceed immediately when possible.
    pub(super) async fn abandon_guess(&mut self) {
        let aside = self.aside();
        match &self.doing {
            Doing::Guessing { state: Guess::Waiting(_), .. } => {
                self.doing = Doing::Idle;
            }
            Doing::Guessing { state: Guess::Opening(id), .. } => {
                self.opening_guesser = Some(*id);
                self.doing = Doing::Idle;
            }
            Doing::Guessing { state: Guess::Asked(id), .. } if aside => {
                self.cancelling_guesser = Some(*id);
                self.doing = Doing::Idle;
                if let Some(session) = self.session.as_mut()
                    && let Some(guesser) = session.guesser.as_deref()
                {
                    let _ = session.wire.notify("session/cancel", json!({ "sessionId": guesser })).await;
                }
            }
            Doing::Guessing { state: Guess::WaitingIdle, .. } if aside => {
                self.doing = Doing::Idle;
                if let Some(session) = self.session.as_mut()
                    && let Some(guesser) = session.guesser.as_deref()
                {
                    let _ = session.wire.notify("session/cancel", json!({ "sessionId": guesser })).await;
                }
            }
            Doing::Guessing { state: Guess::Asked(_) | Guess::WaitingIdle, .. } => {
                if let Some(session) = self.session.as_mut() {
                    let _ = session.wire.notify("session/cancel", json!({ "sessionId": session.id })).await;
                }
                self.stopping = Some(tokio::time::Instant::now() + CANCEL_GRACE);
            }
            _ => {}
        }
    }

    pub(super) async fn finish_guess_opening(&mut self, result: Result<Value, Refused>) {
        let opened = result.ok().and_then(|opened| {
            let guess_id = opened["sessionId"].as_str()?;
            let session = self.session.as_mut()?;
            (guess_id != session.id).then(|| {
                session.guesser = Some(guess_id.to_owned());
                guess_id.to_owned()
            })
        });
        let Some(guess_id) = opened else {
            self.doing = Doing::Idle;
            return;
        };
        self.ask_aside(guess_id).await;
    }

    pub(super) fn finish_guess_asked(&mut self, turn: u64, seen: &shape::Turn, result: Result<Value, Refused>) {
        let aside = self.aside();
        self.stopping = None;
        let Ok(ended) = result else {
            if aside && let Some(session) = self.session.as_mut() {
                session.guesser = None;
            }
            self.doing = Doing::Idle;
            return;
        };
        let message = seen.message();
        let guess = message.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
        let guess = guess.trim_matches(['"', '\'', '`', '*', '\u{201c}', '\u{201d}']).trim();
        let usable = ended["stopReason"] != "cancelled" && !guess.is_empty() && guess.chars().count() <= GUESS;
        if usable {
            (self.did)(turn, Did::Next(Some(guess.to_owned())));
        }
        self.doing = Doing::Idle;
    }

    async fn ask_aside(&mut self, guess_id: String) {
        let Some(session) = self.session.as_mut() else {
            self.doing = Doing::Idle;
            return;
        };
        let prompt = json!({
            "sessionId": guess_id,
            "prompt": [{ "type": "text", "text": aside_prompt(&self.last_said, &self.last_replied) }]
        });
        match session.wire.request("session/prompt", prompt).await {
            Ok(id) => {
                if let Doing::Guessing { state, .. } = &mut self.doing {
                    *state = Guess::Asked(id);
                }
            }
            Err(_) => {
                session.guesser = None;
                self.doing = Doing::Idle;
            }
        }
    }

    pub(super) async fn guess(&mut self) {
        if !asks_for_predictions() {
            self.doing = Doing::Idle;
            return;
        }
        let Some(guessing) = self.session.as_ref().map(|session| session.wire.dialect.guessing) else {
            self.doing = Doing::Idle;
            return;
        };
        match guessing {
            Guessing::Off => {
                self.doing = Doing::Idle;
            }
            Guessing::InSession => {
                let Some(session) = self.session.as_mut() else {
                    self.doing = Doing::Idle;
                    return;
                };
                let prompt = json!({ "sessionId": session.id, "prompt": [{ "type": "text", "text": PREDICT }] });
                match session.wire.request("session/prompt", prompt).await {
                    Ok(id) => {
                        if let Doing::Guessing { state, .. } = &mut self.doing {
                            *state = Guess::Asked(id);
                        }
                    }
                    Err(_) => self.doing = Doing::Idle,
                }
            }
            Guessing::Aside => {
                if self.cancelling_guesser.is_some() {
                    self.doing = Doing::Idle;
                    return;
                }
                if let Some(open_id) = self.opening_guesser.take() {
                    if let Doing::Guessing { state, .. } = &mut self.doing {
                        *state = Guess::Opening(open_id);
                    }
                    return;
                }
                if let Some(guess_id) = self.session.as_ref().and_then(|session| session.guesser.clone()) {
                    self.ask_aside(guess_id).await;
                    return;
                }
                let Some(folder) = self.start.folders.first() else {
                    self.doing = Doing::Idle;
                    return;
                };
                let Some(session) = self.session.as_mut() else {
                    self.doing = Doing::Idle;
                    return;
                };
                let place = json!({ "cwd": folder, "mcpServers": [] });
                match session.wire.request("session/new", place).await {
                    Ok(id) => {
                        if let Doing::Guessing { state, .. } = &mut self.doing {
                            *state = Guess::Opening(id);
                        }
                    }
                    Err(_) => self.doing = Doing::Idle,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aside_prompt_keeps_utf8_boundaries_and_the_tail_of_long_replies() {
        assert_eq!(trim_head("  hello world  ", 5), "hello\u{2026}");
        assert_eq!(trim_head("short", 10), "short");
        assert_eq!(trim_tail("prefix middle Want me to open a PR?", 21), "\u{2026}Want me to open a PR?");
        assert_eq!(trim_tail("caf\u{00e9} \u{1f986} done", 6), "\u{2026}\u{1f986} done");
        let prompt = aside_prompt("Check cargo speed", "Verification passed. Open a PR?");
        assert!(prompt.contains("most likely to send you next"), "{prompt}");
        assert!(prompt.contains("Person:\nCheck cargo speed"), "{prompt}");
        assert!(prompt.contains("Agent:\nVerification passed. Open a PR?"), "{prompt}");
    }
}
