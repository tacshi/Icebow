//! What sessions ask the person: their agents' questions, and those Alton asks for its own tools.
//! A session shows them one at a time, in the order asked, and waits while it asks, whether or not
//! a turn is running: a question stays until the person answers it or the session is stopped. A
//! session whose turn has ended rests once it is answered, saying again what it said then.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
};

use alton_proto::{Choice, ChoiceKind, Chosen, QuestionAnswer, Request, SessionId, SessionState};
use anyhow::{Context, Result, bail};
use tokio::sync::oneshot;

use super::shared::{Change, Shared};
use crate::store::Then;

/// What the person chose for a caller-raised request, plus any inline agent/option overrides.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct CallerAnswer {
    pub choice: String,
    pub override_agent: Option<String>,
    pub override_chosen: Vec<Chosen>,
}

/// Where a caller-raised request receives its answer.
pub(super) enum CallerSink {
    Choice(oneshot::Sender<String>),
    WithOverrides(oneshot::Sender<CallerAnswer>),
}

impl CallerSink {
    pub(super) fn send(self, answer: CallerAnswer) {
        match self {
            Self::Choice(tx) => drop(tx.send(answer.choice)),
            Self::WithOverrides(tx) => drop(tx.send(answer)),
        }
    }
}

/// Who hears the person's answer to a question.
pub(super) enum Answer {
    /// The agent asked: its answer goes back to it.
    Agent,
    /// Alton asked, for one of its own tools: the call that asked hears the answer.
    /// `manages_release` is true only when the caller itself sends a follow-up turn or releases
    /// queued messages (e.g. post-turn plan approval cards).
    Caller { sink: CallerSink, manages_release: bool },
}

/// What the person answers with: one of the choices, or their answers to the questions.
#[derive(Clone, Copy)]
pub(super) enum Given<'a> {
    Expired,
    Choice { choice: &'a str, override_agent: Option<&'a str>, override_chosen: &'a [Chosen] },
    Answers(&'a [QuestionAnswer]),
}

/// How the person's answers to `questions` read as a step of the session: each in quotes, what they
/// picked as the options are named, then what they wrote.
fn answered(questions: &[alton_proto::Question], answers: &[QuestionAnswer]) -> String {
    let said: Vec<String> = questions
        .iter()
        .filter_map(|question| {
            let answer = answers.iter().find(|answer| answer.question == question.id)?;
            let named = |picked: &String| {
                let option = question.options.iter().find(|option| option.value == *picked);
                option.map_or_else(|| picked.clone(), |option| option.name.clone())
            };
            let mut parts: Vec<String> = answer.picked.iter().map(named).collect();
            parts.extend(Some(answer.written.trim().to_owned()).filter(|written| !written.is_empty()));
            (!parts.is_empty()).then(|| format!("\u{201c}{}\u{201d}", parts.join(", ")))
        })
        .collect();
    match said.as_slice() {
        [] => "You answered nothing".to_owned(),
        [one] => format!("You answered {one}"),
        [before @ .., last] => format!("You answered {} and {last}", before.join(", ")),
    }
}

/// The person's answer, and who is to hear it.
pub(super) struct Answered {
    pub to: Answer,
    /// Questions Alton asked that the same "always" answers too.
    pub also: Vec<CallerSink>,
    /// The agent's questions, by their ids, that the same "always" answers too.
    pub asked_too: Vec<String>,
    /// The session rests again, so what was said to it meanwhile can be sent.
    pub rests: bool,
}

/// How ending a session's turn went.
pub(super) enum Ended {
    /// It rests, or was stopped, now.
    Now,
    /// It still asks, so it waits on, and rests once the person has answered.
    Asks,
    /// It had ended already.
    Before,
}

struct Question {
    request: Request,
    answer: Answer,
}

/// What a session does once the person has answered all it asks.
enum After {
    /// Its turn goes on.
    GoesOn,
    /// It rests, saying these words.
    Rests(String),
}

struct Asked {
    questions: VecDeque<Question>,
    after: After,
}

fn waiting_on(request: &Request) -> String {
    format!("Waiting for you. {}", request.title)
}

/// Whether the person's "always" answers those behind it too: one to a question Alton asked for
/// its own tools, or its own "allow all while it plans" to the agent.
fn answers_more(answer: &Answer, always: &Choice) -> bool {
    always.kind == ChoiceKind::AllowAlways
        && (matches!(answer, Answer::Caller { .. }) || always.id == crate::agent::ALLOW_WHILE_PLANNING)
}

/// Whether a question behind the one answered offers the very "always" the person chose for it.
fn offers(question: &Question, always: &Choice) -> bool {
    answers_more(&question.answer, always)
        && question.request.choices.iter().any(|offered| {
            offered.kind == ChoiceKind::AllowAlways && offered.id == always.id && offered.name == always.name
        })
}

pub(super) struct Asking {
    shared: Arc<Shared>,
    asked: Mutex<HashMap<SessionId, Asked>>,
}

impl Asking {
    pub(super) fn new(shared: Arc<Shared>) -> Self {
        Self { shared, asked: Mutex::new(HashMap::new()) }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<SessionId, Asked>> {
        self.asked.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Puts a question to the person, after any the session still asks. A session whose turn has
    /// ended waits for it too. False if the session was stopped.
    pub(super) fn put(&self, session: &SessionId, request: Request, answer: Answer) -> Result<bool> {
        let mut asked = self.lock();
        if let Some(asking) = asked.get_mut(session) {
            if asking.questions.iter().any(|q| q.request.id == request.id) {
                bail!("Duplicate approval request id `{}`.", request.id);
            }
            asking.questions.push_back(Question { request, answer });
            return Ok(true);
        }
        let Some((event, said)) = self.shared.store().ask(session, &request, &waiting_on(&request))? else {
            return Ok(false);
        };
        let after = said.map_or(After::GoesOn, After::Rests);
        asked.insert(session.clone(), Asked { questions: VecDeque::from([Question { request, answer }]), after });
        drop(asked);
        self.shared.tell(Change::Shell(event));
        Ok(true)
    }

    /// Takes the person's answer to what the session shows, and shows what it asks next. An
    /// "always" to a question Alton asked answers those behind it that offer the same "always".
    pub(super) fn answer(&self, session: &SessionId, request: &str, given: Given<'_>) -> Result<Answered> {
        self.finish(session, request, given)?.context("That has already been answered.")
    }

    pub(super) fn expire(&self, session: &SessionId, request: &str) -> Result<Option<Answered>> {
        self.finish(session, request, Given::Expired)
    }

    fn finish(&self, session: &SessionId, request: &str, given: Given<'_>) -> Result<Option<Answered>> {
        let mut asked = self.lock();
        if matches!(given, Given::Expired)
            && let Some(asking) = asked.get_mut(session)
            && let Some(at) = asking.questions.iter().position(|q| q.request.id == request)
            && at > 0
        {
            let removed = asking.questions.remove(at).unwrap();
            return Ok(Some(Answered { to: removed.answer, also: vec![], asked_too: vec![], rests: false }));
        }
        let asking = asked
            .get_mut(session)
            .filter(|asking| asking.questions.front().is_some_and(|shown| shown.request.id == request));
        let Some(asking) = asking else { return Ok(None) };
        let shown = &asking.questions[0];
        let (said, chosen) = match given {
            Given::Expired => ("Approval expired".to_owned(), None),
            Given::Choice { choice, .. } => {
                let chosen = shown.request.choices.iter().find(|offered| offered.id == choice).cloned();
                let chosen = chosen.context("That is not one of the choices.")?;
                (format!("You chose \u{201c}{}\u{201d}", chosen.name), Some(chosen))
            }
            Given::Answers(_) if shown.request.questions.is_empty() => bail!("That asks for a choice, not answers."),
            Given::Answers(answers) => {
                for question in &shown.request.questions {
                    if let Some(error) = question.answer_error(answers.iter().find(|a| a.question == question.id)) {
                        bail!("{} {error}", question.text);
                    }
                }
                (answered(&shown.request.questions, answers), None)
            }
        };
        let always = chosen.as_ref().filter(|chosen| answers_more(&shown.answer, chosen));
        let answered_too = |question: &Question| always.is_some_and(|always| offers(question, always));
        let next = asking.questions.iter().skip(1).find(|question| !answered_too(question));
        let next = next.map(|next| (&next.request, waiting_on(&next.request)));
        let then = match (&next, &asking.after) {
            (Some((next, says)), _) => Then::Asks(next, says),
            (None, After::GoesOn) => Then::GoesOn,
            (None, After::Rests(said)) => Then::Rests(said),
        };
        let Some((kept, event)) = self.shared.store().answer(session, request, &said, then)? else {
            bail!("That has already been answered.")
        };
        let mut questions = std::mem::take(&mut asking.questions).into_iter();
        let to = questions.next().map_or(Answer::Agent, |shown| shown.answer);
        let (mut also, mut asked_too) = (Vec::new(), Vec::new());
        for question in questions {
            let too = answered_too(&question);
            match (too, question.answer) {
                (true, Answer::Caller { sink, .. }) => also.push(sink),
                (true, Answer::Agent) => asked_too.push(question.request.id),
                (_, answer) => asking.questions.push_back(Question { request: question.request, answer }),
            }
        }
        let done = asking.questions.is_empty();
        let rests = done && matches!(asking.after, After::Rests(_));
        if done {
            asked.remove(session);
        }
        drop(asked);
        for timed in kept {
            self.shared.tell(Change::Item { session: session.clone(), timed });
        }
        self.shared.tell(Change::Shell(event));
        Ok(Some(Answered { to, also, asked_too, rests }))
    }

    /// Ends a session's turn, as `state` says. A session that is stopped no longer asks anything;
    /// one that is done while it still asks waits on, to rest once answered, saying `says`.
    pub(super) fn end(&self, session: &SessionId, state: SessionState, says: &str) -> Result<Ended> {
        let mut asked = self.lock();
        if state == SessionState::Done
            && let Some(asking) = asked.get_mut(session)
        {
            asking.after = After::Rests(says.to_owned());
            let (_, event) = self.shared.store().release(session, None)?;
            drop(asked);
            if let Some(event) = event {
                self.shared.tell(Change::Shell(event));
            }
            return Ok(Ended::Asks);
        }
        asked.remove(session);
        let ended = self.shared.store().settle(session, state, says)?;
        drop(asked);
        let Some(event) = ended else { return Ok(Ended::Before) };
        self.shared.tell(Change::Shell(event));
        Ok(Ended::Now)
    }

    /// Stops the session's turn that stopped by itself, saying `says`, with Alton's recovery of it
    /// kept as it stops.
    pub(super) fn end_by_itself(
        &self,
        session: &SessionId,
        says: &str,
        recovery: Option<&alton_proto::Recovery>,
    ) -> Result<Ended> {
        let mut asked = self.lock();
        asked.remove(session);
        let ended = self.shared.store().stop_by_itself(session, says, recovery)?;
        drop(asked);
        let Some(event) = ended else { return Ok(Ended::Before) };
        self.shared.tell(Change::Shell(event));
        Ok(Ended::Now)
    }

    /// The agent works on its own again, saying `says`; a session that asks shows that until it is
    /// answered, and then goes on.
    pub(super) fn woke(&self, session: &SessionId, says: &str) -> Result<()> {
        let mut asked = self.lock();
        if let Some(asking) = asked.get_mut(session) {
            asking.after = After::GoesOn;
            return Ok(());
        }
        let woke = self.shared.store().woke(session, says)?;
        drop(asked);
        if let Some(event) = woke {
            self.shared.tell(Change::Shell(event));
        }
        Ok(())
    }

    /// What the session asks now, when the person can dismiss it by saying something else instead:
    /// its request's id, and the choice that declines, skips, or sends the agent back to planning.
    pub(super) fn dismiss_shown(&self, session: &SessionId) -> Option<(String, String)> {
        let asked = self.lock();
        let request = &asked.get(session)?.questions.front()?.request;
        let back = request.choices.iter().find(|offered| offered.kind == ChoiceKind::RejectOnce)?;
        Some((request.id.clone(), back.id.clone()))
    }
}
