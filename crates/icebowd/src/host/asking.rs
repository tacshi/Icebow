//! What sessions ask the person: their agents' questions, and those Icebow asks for its own tools.
//! A session shows them one at a time, in the order asked, and waits while it asks, whether or not
//! a turn is running: a question stays until the person answers it or the session is stopped. A
//! session whose turn has ended rests once it is answered, saying again what it said then.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    Choice, ChoiceKind, Chosen, QuestionAnswer, Request, STEP_PROMPT_INLINE_CHARS, SessionId, SessionState, StepDetail,
    StepPrompt, StepPromptAnswer,
};
use tokio::sync::oneshot;

use super::shared::{Change, Shared};
use crate::{agent::ALLOW_WHILE_PLANNING, store::Then};

/// What the person chose for a caller-raised request, plus any inline agent/option overrides.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct CallerAnswer {
    pub choice: String,
    pub override_agent: Option<String>,
    pub override_chosen: Vec<Chosen>,
}

/// What came of asking the person for a while.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reply {
    Chose(String),
    /// Nobody answered in that time, so the card is gone.
    Expired,
    /// The session was stopped meanwhile.
    Ended,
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
    /// Icebow asked, for one of its own tools: the call that asked hears the answer.
    /// `manages_release` is true only when the caller itself sends a follow-up turn or releases
    /// queued messages (e.g. post-turn plan approval cards).
    Caller { sink: CallerSink, manages_release: bool },
}

/// What the person answers with: one of the choices, or their answers to the questions.
#[derive(Clone, Copy)]
pub(super) enum Given<'a> {
    /// Nobody answers it any more: what it asks for came about by itself, as these words say, or else
    /// it expired.
    TakenBack(Option<&'a str>),
    Choice {
        choice: &'a str,
        override_agent: Option<&'a str>,
        override_chosen: &'a [Chosen],
    },
    Answers(&'a [QuestionAnswer]),
}

/// That the agent may do all it asks while it plans.
pub(super) const ALL_WHILE_PLANNING: Given<'static> =
    Given::Choice { choice: ALLOW_WHILE_PLANNING, override_agent: None, override_chosen: &[] };

const MAX_PROMPT_BODY_CHARS: usize = 4_096;

fn compact_line(text: &str, most: usize) -> String {
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= most {
        return one;
    }
    let cut: String = one.chars().take(most).collect();
    let kept = cut.rsplit_once(' ').map_or(cut.as_str(), |(kept, _)| kept);
    format!("{}\u{2026}", kept.trim_end_matches([',', ';', ':', '.']))
}

fn bound_body(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= MAX_PROMPT_BODY_CHARS {
        return trimmed.to_owned();
    }
    let cut: String = trimmed.chars().take(MAX_PROMPT_BODY_CHARS).collect();
    format!("{}\u{2026}", cut.trim_end())
}

fn normalized_words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn same_text(a: &str, b: &str) -> bool {
    normalized_words(a) == normalized_words(b)
}

fn repeats_choice(title: &str, choice: &str) -> bool {
    let strip = |s: &str| normalized_words(s.trim().trim_end_matches(['?', '.', '!', '\u{2026}']));
    let (t, c) = (strip(title), strip(choice));
    !t.is_empty() && t == c
}

/// Extracts the meaningful prompt title and optional extra detail body from a resolved request.
/// Plan cards return `(None, None)` because the plan tile is already placed right above the moment.
fn extract_prompt_context(request: &Request) -> (Option<String>, Option<String>) {
    if request.plan.is_some() {
        return (None, None);
    }
    let raw_title = request.title.trim();
    let raw_what = request.what.as_deref().map(str::trim).filter(|w| !w.is_empty());
    if !request.is_titled_in_general() {
        let what = raw_what.filter(|w| !same_text(w, raw_title)).map(bound_body);
        return (Some(raw_title.to_owned()), what);
    }
    if let Some(w) = raw_what {
        let first = w.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(w);
        let has_more =
            w.lines().filter(|l| !l.trim().is_empty()).count() > 1 || first.chars().count() > STEP_PROMPT_INLINE_CHARS;
        return (Some(first.to_owned()), has_more.then(|| bound_body(w)));
    }
    (None, None)
}

fn prompt_detail(request_id: &str, prompt: StepPrompt) -> StepDetail {
    StepDetail { id: format!("prompt:{request_id}"), prompt: Some(Box::new(prompt)), ..StepDetail::default() }
}

fn record_choice(request: &Request, chosen: &Choice) -> (String, Option<StepDetail>) {
    if request.plan.is_some() {
        return (format!("You chose \u{201c}{}\u{201d}", chosen.name), None);
    }
    if !request.questions.is_empty() {
        let answers: Vec<StepPromptAnswer> = request
            .questions
            .iter()
            .map(|q| StepPromptAnswer {
                header: q.header.trim().to_owned(),
                question: q.text.trim().to_owned(),
                answer: String::new(),
            })
            .collect();
        let title = match request.questions.as_slice() {
            [only] => only.text.trim().to_owned(),
            _ if !request.is_titled_in_general() => request.title.trim().to_owned(),
            _ => String::new(),
        };
        let inline_subject = if !title.is_empty() {
            compact_line(&title, STEP_PROMPT_INLINE_CHARS)
        } else {
            format!("{} questions", request.questions.len())
        };
        let said = format!("You chose \u{201c}{}\u{201d} \u{2014} {inline_subject}", chosen.name);
        let detail = prompt_detail(
            &request.id,
            StepPrompt { title, what: None, choice: Some(chosen.name.clone()), answers, expired: false },
        );
        return (said, Some(detail));
    }
    let (title, what) = extract_prompt_context(request);
    let inline_title = title
        .as_deref()
        .filter(|t| !repeats_choice(t, &chosen.name))
        .map(|t| compact_line(t, STEP_PROMPT_INLINE_CHARS))
        .filter(|t| !t.is_empty());
    let said = match inline_title {
        Some(t) => format!("You chose \u{201c}{}\u{201d} \u{2014} {t}", chosen.name),
        None => format!("You chose \u{201c}{}\u{201d}", chosen.name),
    };
    let detail = (title.is_some() || what.is_some()).then(|| {
        prompt_detail(
            &request.id,
            StepPrompt {
                title: title.unwrap_or_default(),
                what,
                choice: Some(chosen.name.clone()),
                answers: Vec::new(),
                expired: false,
            },
        )
    });
    (said, detail)
}

fn record_expired(request: &Request) -> (String, Option<StepDetail>) {
    let (title, what) = extract_prompt_context(request);
    let inline_title = title.as_deref().map(|t| compact_line(t, STEP_PROMPT_INLINE_CHARS)).filter(|t| !t.is_empty());
    let said = match inline_title {
        Some(t) => format!("Approval expired \u{2014} {t}"),
        None => "Approval expired".to_owned(),
    };
    let detail = (title.is_some() || what.is_some()).then(|| {
        prompt_detail(
            &request.id,
            StepPrompt { title: title.unwrap_or_default(), what, choice: None, answers: Vec::new(), expired: true },
        )
    });
    (said, detail)
}

/// How the person's answers to `request.questions` read as a step of the session, paired with
/// structured Q&A detail for the timeline drawer.
fn record_answers(request: &Request, answers: &[QuestionAnswer]) -> (String, Option<StepDetail>) {
    let prompt_answers: Vec<StepPromptAnswer> = request
        .questions
        .iter()
        .map(|question| {
            let answer = answers
                .iter()
                .find(|answer| answer.question == question.id)
                .map(|answer| {
                    let named = |picked: &String| {
                        let option = question.options.iter().find(|option| option.value == *picked);
                        option.map_or_else(|| picked.clone(), |option| option.name.clone())
                    };
                    let mut parts: Vec<String> = answer.picked.iter().map(named).collect();
                    parts.extend(Some(answer.written.trim().to_owned()).filter(|written| !written.is_empty()));
                    bound_body(&parts.join(", "))
                })
                .unwrap_or_default();
            StepPromptAnswer {
                header: question.header.trim().to_owned(),
                question: question.text.trim().to_owned(),
                answer,
            }
        })
        .collect();

    let said = match prompt_answers.as_slice() {
        [only] => {
            let ans_part = if only.answer.is_empty() {
                "You answered nothing".to_owned()
            } else {
                format!("You answered \u{201c}{}\u{201d}", compact_line(&only.answer, STEP_PROMPT_INLINE_CHARS))
            };
            let q_part = compact_line(&only.question, STEP_PROMPT_INLINE_CHARS);
            if q_part.is_empty() { ans_part } else { format!("{ans_part} \u{2014} {q_part}") }
        }
        many => {
            let mut any_header = false;
            let said_parts: Vec<String> = many
                .iter()
                .filter(|qa| !qa.answer.is_empty())
                .map(|qa| {
                    let short_ans = compact_line(&qa.answer, STEP_PROMPT_INLINE_CHARS);
                    if !qa.header.is_empty() {
                        any_header = true;
                        format!("{}: \u{201c}{short_ans}\u{201d}", compact_line(&qa.header, 40))
                    } else {
                        format!("\u{201c}{short_ans}\u{201d}")
                    }
                })
                .collect();
            let base = match said_parts.as_slice() {
                [] => "You answered nothing".to_owned(),
                [one] => format!("You answered {one}"),
                [before @ .., last] => format!("You answered {} and {last}", before.join(", ")),
            };
            if !any_header && !request.is_titled_in_general() {
                format!("{base} \u{2014} {}", compact_line(request.title.trim(), STEP_PROMPT_INLINE_CHARS))
            } else if said_parts.is_empty() && !many.is_empty() {
                format!("{base} \u{2014} {} questions", many.len())
            } else {
                base
            }
        }
    };

    let title = match prompt_answers.as_slice() {
        [only] => only.question.clone(),
        _ if !request.is_titled_in_general() => request.title.trim().to_owned(),
        _ => String::new(),
    };
    let detail = prompt_detail(
        &request.id,
        StepPrompt { title, what: None, choice: None, answers: prompt_answers, expired: false },
    );
    (said, Some(detail))
}

/// The person's answer, and who is to hear it.
pub(super) struct Answered {
    pub to: Answer,
    /// Questions Icebow asked that the same "always" answers too.
    pub also: Vec<CallerSink>,
    /// The agent's questions, by their ids, that the same "always" answers too.
    pub asked_too: Vec<String>,
    /// The session rests again, so what was said to it meanwhile can be sent.
    pub rests: bool,
}

/// What a session asked when it was all called off.
#[derive(Default)]
pub(super) struct CalledOff {
    /// The plans that waited for the person's word, which only their questions held.
    pub plans: Vec<String>,
    /// What the session says at rest, when its turn had ended and only the questions kept it waiting.
    pub rests: Option<String>,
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

/// Whether the person's "always" answers those behind it too: one to a question Icebow asked for
/// its own tools, or its own "allow all while it plans" to the agent.
fn answers_more(answer: &Answer, always: &Choice) -> bool {
    always.kind == ChoiceKind::AllowAlways
        && (matches!(answer, Answer::Caller { .. }) || always.id == ALLOW_WHILE_PLANNING)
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
    /// "always" to a question Icebow asked answers those behind it that offer the same "always".
    pub(super) fn answer(&self, session: &SessionId, request: &str, given: Given<'_>) -> Result<Answered> {
        self.finish(session, request, given, false)?.context("That has already been answered.")
    }

    pub(super) fn expire(&self, session: &SessionId, request: &str) -> Result<Option<Answered>> {
        self.finish(session, request, Given::TakenBack(None), true)
    }

    /// Takes back a question whose matter came about by itself, which `said` tells.
    pub(super) fn came_about(&self, session: &SessionId, request: &str, said: &str) -> Result<Option<Answered>> {
        self.finish(session, request, Given::TakenBack(Some(said)), true)
    }

    /// Answers the oldest question of the agent that offers to allow all it asks while it plans with
    /// just that, and gives its id. For when the person chose so while the question was on its way.
    pub(super) fn allow_while_planning(&self, session: &SessionId) -> Result<Option<(String, Answered)>> {
        let waits = self.lock().get(session).and_then(|asking| {
            let offers = |request: &Request| request.choices.iter().any(|offered| offered.id == ALLOW_WHILE_PLANNING);
            let waits = asking.questions.iter().find(|q| matches!(q.answer, Answer::Agent) && offers(&q.request))?;
            Some(waits.request.id.clone())
        });
        let Some(request) = waits else { return Ok(None) };
        let answered = self.finish(session, &request, ALL_WHILE_PLANNING, true)?;
        Ok(answered.map(|answered| (request, answered)))
    }

    /// Takes what is given to `request`: only to the question the session shows or, with `behind`,
    /// also to one that waits behind it, which then goes without a word.
    fn finish(&self, session: &SessionId, request: &str, given: Given<'_>, behind: bool) -> Result<Option<Answered>> {
        let mut asked = self.lock();
        if behind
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
        let (said, detail, chosen) = match given {
            Given::TakenBack(None) => {
                let (said, detail) = record_expired(&shown.request);
                (said, detail, None)
            }
            Given::TakenBack(Some(said)) => (said.to_owned(), None, None),
            Given::Choice { choice, .. } => {
                let chosen = shown.request.choices.iter().find(|offered| offered.id == choice).cloned();
                let chosen = chosen.context("That is not one of the choices.")?;
                let (said, detail) = record_choice(&shown.request, &chosen);
                (said, detail, Some(chosen))
            }
            Given::Answers(_) if shown.request.questions.is_empty() => bail!("That asks for a choice, not answers."),
            Given::Answers(answers) => {
                for question in &shown.request.questions {
                    if let Some(error) = question.answer_error(answers.iter().find(|a| a.question == question.id)) {
                        bail!("{} {error}", question.text);
                    }
                }
                let (said, detail) = record_answers(&shown.request, answers);
                (said, detail, None)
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
        let Some((kept, event)) = self.shared.store().answer(session, request, &said, detail, then)? else {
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

    /// Calls off all the session asks, for its turn to be ended next: no answer is taken any more, and
    /// who asked hears that none comes.
    pub(super) fn call_off(&self, session: &SessionId) -> CalledOff {
        let Some(asked) = self.lock().remove(session) else { return CalledOff::default() };
        let rests = match asked.after {
            After::GoesOn => None,
            After::Rests(says) => Some(says),
        };
        CalledOff { plans: asked.questions.into_iter().filter_map(|question| question.request.plan).collect(), rests }
    }

    /// Ends a session's turn, as `state` says. A session that is stopped no longer asks anything;
    /// one that is done while it still asks waits on, to rest once answered, saying `says`.
    pub(super) fn end(&self, session: &SessionId, state: SessionState, says: &str) -> Result<Ended> {
        self.end_inner(session, state, says, false)
    }

    /// Finishes `session` as `Done` and archived in one atomic event when no approval is pending,
    /// suppressing push notifications for quiet-when-clear scheduled runs.
    pub(super) fn end_quiet(&self, session: &SessionId, says: &str) -> Result<Ended> {
        self.end_inner(session, SessionState::Done, says, true)
    }

    fn end_inner(&self, session: &SessionId, state: SessionState, says: &str, archive: bool) -> Result<Ended> {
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
        let ended = if archive {
            self.shared.store().settle_archived(session, state, says)?
        } else {
            self.shared.store().settle(session, state, says)?
        };
        drop(asked);
        let Some(event) = ended else { return Ok(Ended::Before) };
        self.shared.tell(Change::Shell(event));
        Ok(Ended::Now)
    }

    /// Stops the session's turn that stopped by itself, saying `says`, with Icebow's recovery of it
    /// kept as it stops.
    pub(super) fn end_by_itself(
        &self,
        session: &SessionId,
        says: &str,
        recovery: Option<&icebow_proto::Recovery>,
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

    /// Returns the currently displayed pending request on `session` when it is a question form
    /// (never an approval or permission choice card).
    pub(super) fn shown_question(&self, session: &SessionId) -> Option<Request> {
        let asked = self.lock();
        let request = &asked.get(session)?.questions.front()?.request;
        (!request.questions.is_empty()).then(|| request.clone())
    }

    #[cfg(test)]
    pub(super) fn shown(&self, session: &SessionId) -> Option<Request> {
        Some(self.lock().get(session)?.questions.front()?.request.clone())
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

#[cfg(test)]
mod tests {
    use icebow_proto::{OptionChoice, Question as ProtoQuestion};

    use super::*;

    fn req(id: &str, title: &str, what: Option<&str>) -> Request {
        Request {
            id: id.into(),
            title: title.into(),
            what: what.map(str::to_owned),
            choices: Vec::new(),
            plan: None,
            questions: Vec::new(),
            details: Vec::new(),
            errand: None,
            url: None,
        }
    }

    fn choice(name: &str) -> Choice {
        Choice { id: "allow".into(), name: name.into(), kind: ChoiceKind::AllowOnce }
    }

    #[test]
    fn choice_promotes_what_when_title_is_generic() {
        let r = req("r1", "It asks to be allowed this.", Some("npm install lru-cache"));
        let (said, detail) = record_choice(&r, &choice("Allow"));
        assert_eq!(said, "You chose \u{201c}Allow\u{201d} \u{2014} npm install lru-cache");
        let prompt = detail.as_ref().and_then(|d| d.prompt.as_deref()).unwrap();
        assert_eq!(prompt.title, "npm install lru-cache");
        assert_eq!(prompt.what, None);
        assert!(!detail.unwrap().is_expandable());
    }

    #[test]
    fn choice_keeps_specific_title_and_distinct_what_in_drawer() {
        let r = req("pv1", "Run JavaScript in live preview?", Some("document.querySelector('h1').textContent"));
        let (said, detail) = record_choice(&r, &choice("Allow"));
        assert_eq!(said, "You chose \u{201c}Allow\u{201d} \u{2014} Run JavaScript in live preview?");
        let detail = detail.unwrap();
        assert_eq!(detail.id, "prompt:pv1");
        assert!(detail.is_expandable());
        let prompt = detail.prompt.unwrap();
        assert_eq!(prompt.title, "Run JavaScript in live preview?");
        assert_eq!(prompt.what.as_deref(), Some("document.querySelector('h1').textContent"));
        assert_eq!(prompt.choice.as_deref(), Some("Allow"));
    }

    #[test]
    fn choice_skips_repeating_title_when_choice_already_names_it() {
        let r = req("gh1", "Merge PR #42?", Some("Head commit abc1234."));
        let (said, detail) = record_choice(&r, &choice("Merge PR #42"));
        assert_eq!(said, "You chose \u{201c}Merge PR #42\u{201d}");
        assert!(detail.unwrap().is_expandable());
    }

    #[test]
    fn plan_choice_omits_redundant_prompt_because_plan_tile_sits_above() {
        let mut r = req("plan-1", "It has a plan for you to approve.", Some("Fix the tides"));
        r.plan = Some("# Fix the tides\n\n1. Check tables".into());
        let (said, detail) = record_choice(&r, &choice("Yes, and use auto mode"));
        assert_eq!(said, "You chose \u{201c}Yes, and use auto mode\u{201d}");
        assert_eq!(detail, None);
    }

    #[test]
    fn single_and_multi_question_answers_include_question_context() {
        let mut single = req("q1", "Should we run migrations now?", None);
        single.questions.push(ProtoQuestion {
            id: "q0".into(),
            text: "Should we run migrations now?".into(),
            options: vec![OptionChoice { value: "yes".into(), name: "Yes".into(), about: String::new() }],
            ..ProtoQuestion::default()
        });
        let (said, detail) = record_answers(
            &single,
            &[QuestionAnswer { question: "q0".into(), picked: vec!["yes".into()], written: String::new() }],
        );
        assert_eq!(said, "You answered \u{201c}Yes\u{201d} \u{2014} Should we run migrations now?");
        assert!(!detail.unwrap().is_expandable());

        let mut multi = req("q2", "Please answer the following questions.", None);
        multi.questions = vec![
            ProtoQuestion {
                id: "q0".into(),
                header: "Database".into(),
                text: "Which database should hold the tide tables?".into(),
                ..ProtoQuestion::default()
            },
            ProtoQuestion {
                id: "q1".into(),
                header: "Ports".into(),
                text: "Which ports should it chart?".into(),
                ..ProtoQuestion::default()
            },
        ];
        let (said, detail) = record_answers(
            &multi,
            &[
                QuestionAnswer { question: "q0".into(), picked: vec!["SQLite".into()], written: "for now".into() },
                QuestionAnswer {
                    question: "q1".into(),
                    picked: vec!["Whitby".into(), "Staithes".into()],
                    written: String::new(),
                },
            ],
        );
        assert_eq!(
            said,
            "You answered Database: \u{201c}SQLite, for now\u{201d} and Ports: \u{201c}Whitby, Staithes\u{201d}"
        );
        let detail = detail.unwrap();
        assert!(detail.is_expandable());
        assert_eq!(detail.prompt.unwrap().answers.len(), 2);
    }

    #[test]
    fn expired_request_keeps_subject_and_body() {
        let r = req("pv2", "Run JavaScript in live preview?", Some("location.href"));
        let (said, detail) = record_expired(&r);
        assert_eq!(said, "Approval expired \u{2014} Run JavaScript in live preview?");
        let detail = detail.unwrap();
        assert!(detail.is_expandable());
        assert!(detail.prompt.unwrap().expired);
    }
}
