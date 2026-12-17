//! Next-prompt predictions after a turn finishes, either in-session or on a side session
//! (`Guessing::Aside`) so real work cancels or drops any in-flight guess cleanly.

use std::time::Duration;

use icebow_proto::AgentOption;
use serde_json::{Value, json};

use super::{
    CANCEL_GRACE, Doing, Runner, detect_executor_model_error,
    wire::{Refused, trim_tail},
};
use crate::agent::{Did, dialect::Guessing, shape};

const OWN: Duration = Duration::from_secs(2);
/// The most context a session may hold for a prediction to be asked in it: each one reads it all.
const MOST_CONTEXT: u64 = 100_000;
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
    /// Waiting for `session/set_config_option` / `session/set_model` on the side session before asking.
    Configuring { asked: u64, guess_id: String },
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

fn asks_for_predictions_from(guessing: Guessing, env_value: Option<&str>, context_used: u64) -> bool {
    let normalized = env_value.map(|say| say.trim().to_ascii_lowercase());
    match guessing {
        Guessing::Off => false,
        // Aside predictions spawn an extra agent session with full system prompt + tool schemas
        // and burn real quota after every turn, so keep them opt-in via ICEBOW_PREDICT=on.
        Guessing::Aside => matches!(normalized.as_deref(), Some("on" | "1" | "true")),
        Guessing::InSession => match normalized.as_deref() {
            Some("on" | "1" | "true") => true,
            Some("off" | "0" | "false") => false,
            _ => context_used <= MOST_CONTEXT,
        },
    }
}

/// Splits `text` into lowercase ASCII alphanumeric tokens so `"mini"` matches `"gpt-5-mini"`
/// without false-matching inside `"gemini-3-pro"`.
fn has_token(text: &str, token: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric()).any(|part| part.eq_ignore_ascii_case(token))
}

/// Picks the lightest/cheapest offered model choice for synthetic aside predictions when the agent
/// exposes a model selector with flash/lite/mini/haiku-class choices.
fn cheapest_model_option(options: &[AgentOption]) -> Option<(String, String)> {
    let opt = options.iter().find(|option| shape::is_model_option(options, &option.id))?;
    let matches_any = |choice: &icebow_proto::OptionChoice, tokens: &[&str]| {
        tokens.iter().any(|tok| has_token(&choice.value, tok) || has_token(&choice.name, tok))
    };
    // Tier 1: flash + lite (e.g. gemini-2.5-flash-lite / Gemini 2.5 Flash Lite)
    if let Some(choice) = opt.choices.iter().find(|c| matches_any(c, &["flash"]) && matches_any(c, &["lite"])) {
        return Some((opt.id.clone(), choice.value.clone()));
    }
    // Tier 2..4: flash/haiku/mini/nano, then lite/small/fast, then spark/instant.
    const TIERS: [&[&str]; 3] =
        [&["flash", "haiku", "mini", "nano"], &["lite", "small", "fast"], &["spark", "instant"]];
    for tokens in TIERS {
        if let Some(choice) = opt.choices.iter().find(|c| matches_any(c, tokens)) {
            return Some((opt.id.clone(), choice.value.clone()));
        }
    }
    None
}

impl<F: Fn(u64, Did)> Runner<F> {
    pub(super) fn aside(&self) -> bool {
        self.session.as_ref().is_some_and(|session| session.wire.dialect.guessing == Guessing::Aside)
    }

    fn asks_for_predictions(&self, guessing: Guessing) -> bool {
        if self.start.skip_predictions {
            return false;
        }
        if let Some(value) = self.start.env.get("ICEBOW_PREDICT") {
            return asks_for_predictions_from(guessing, Some(value.as_str()), self.context_used);
        }
        asks_for_predictions_from(guessing, std::env::var("ICEBOW_PREDICT").ok().as_deref(), self.context_used)
    }

    pub(super) fn after(&self, turn: u64, waiting_on_plan: bool) -> Doing {
        if !self.waiting.is_empty() || !self.pending.is_empty() || waiting_on_plan || self.needs_folder_reconnect {
            return Doing::Idle;
        }
        let guessing = self.session.as_ref().map_or(Guessing::Off, |session| session.wire.dialect.guessing);
        if !self.asks_for_predictions(guessing) {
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
            Doing::Guessing { state: Guess::Configuring { .. }, .. } => {
                if let Some(session) = self.session.as_mut() {
                    session.guesser = None;
                }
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
                    && let Some(guesser) = session.guesser.take()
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
        if let Some((option, value)) = cheapest_model_option(&self.options)
            && let Some(session) = self.session.as_mut()
        {
            let asked = if self.legacy_models {
                session.wire.set_legacy_model(&guess_id, &value).await
            } else {
                session.wire.set_option(&guess_id, &option, &value).await
            };
            if let Ok(asked) = asked {
                if let Doing::Guessing { state, .. } = &mut self.doing {
                    *state = Guess::Configuring { asked, guess_id };
                    return;
                }
            }
        }
        self.ask_aside(guess_id).await;
    }

    pub(super) fn finish_guess_asked(&mut self, turn: u64, seen: &shape::Turn, result: Result<Value, Refused>) {
        let aside = self.aside();
        self.stopping = None;
        // Never reuse the aside session across turns: each aside prompt already carries the latest
        // exchange, so reusing it would accumulate O(N^2) prompt history across a long conversation.
        if aside && let Some(session) = self.session.as_mut() {
            session.guesser = None;
        }
        let Ok(ended) = result else {
            self.doing = Doing::Idle;
            return;
        };
        let message = seen.message();
        let is_error = detect_executor_model_error(&message).is_some()
            || icebow_proto::session_error::parse_executor_error(&message).is_some();
        let guess = message.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
        let guess = guess.trim_matches(['"', '\'', '`', '*', '\u{201c}', '\u{201d}']).trim();
        let usable =
            !is_error && ended["stopReason"] != "cancelled" && !guess.is_empty() && guess.chars().count() <= GUESS;
        if usable {
            (self.did)(turn, Did::Next(Some(guess.to_owned())));
        }
        self.doing = Doing::Idle;
    }

    pub(super) async fn ask_aside(&mut self, guess_id: String) {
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
        let Some(guessing) = self.session.as_ref().map(|session| session.wire.dialect.guessing) else {
            self.doing = Doing::Idle;
            return;
        };
        if !self.asks_for_predictions(guessing) {
            self.doing = Doing::Idle;
            return;
        }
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
    use icebow_proto::OptionChoice;

    use super::*;

    fn model_option(choices: &[(&str, &str)], current: &str) -> AgentOption {
        AgentOption {
            id: "model".into(),
            name: "Model".into(),
            about: String::new(),
            category: "model".into(),
            choices: choices
                .iter()
                .map(|(value, name)| OptionChoice {
                    value: (*value).into(),
                    name: (*name).into(),
                    about: String::new(),
                })
                .collect(),
            current: current.into(),
            chosen: String::new(),
        }
    }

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

    #[test]
    fn aside_predictions_default_off_and_require_explicit_opt_in() {
        assert!(!asks_for_predictions_from(Guessing::Aside, None, 0));
        assert!(!asks_for_predictions_from(Guessing::Aside, Some(""), 0));
        assert!(!asks_for_predictions_from(Guessing::Aside, Some("off"), 0));
        assert!(asks_for_predictions_from(Guessing::Aside, Some("on"), 0));
        assert!(asks_for_predictions_from(Guessing::Aside, Some("TRUE"), 0));
        assert!(asks_for_predictions_from(Guessing::Aside, Some("1"), 0));

        assert!(asks_for_predictions_from(Guessing::InSession, None, 0));
        assert!(!asks_for_predictions_from(Guessing::InSession, Some("off"), 0));
        assert!(!asks_for_predictions_from(Guessing::InSession, Some("false"), 0));
        assert!(!asks_for_predictions_from(Guessing::Off, Some("on"), 0));

        let long = MOST_CONTEXT + 1;
        assert!(asks_for_predictions_from(Guessing::InSession, None, MOST_CONTEXT));
        assert!(!asks_for_predictions_from(Guessing::InSession, None, long), "a long session is not read again");
        assert!(asks_for_predictions_from(Guessing::InSession, Some("on"), long), "unless asked for");
    }

    #[test]
    fn cheapest_model_option_prefers_flash_lite_then_flash_over_frontier_models() {
        let agy_options = vec![model_option(
            &[
                ("claude-opus-4-6", "Claude Opus 4.6"),
                ("gemini-3-pro", "Gemini 3 Pro"),
                ("gemini-3-flash", "Gemini 3 Flash"),
                ("gemini-2.5-flash-lite", "Gemini 2.5 Flash Lite"),
            ],
            "claude-opus-4-6",
        )];
        assert_eq!(cheapest_model_option(&agy_options), Some(("model".into(), "gemini-2.5-flash-lite".into())));

        let flash_only = vec![model_option(
            &[("gemini-3-pro", "Gemini 3 Pro"), ("gemini-3-flash", "Gemini 3 Flash")],
            "gemini-3-pro",
        )];
        assert_eq!(cheapest_model_option(&flash_only), Some(("model".into(), "gemini-3-flash".into())));

        let no_light_tier = vec![model_option(&[("default", "Default"), ("large", "Large")], "default")];
        assert_eq!(cheapest_model_option(&no_light_tier), None);
    }
}
