//! Approvals, plans and questions raised on a session: putting them to the person, routing their
//! choice or reply back to the caller or live agent, declining when a session has stopped, and
//! expiring timed-out prompts.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{ChoiceKind, Chosen, Item, QuestionAnswer, Request, Saying, SessionId, SessionState};
use tokio::sync::oneshot;

use super::super::Sessions;
use crate::{
    agent::Ask,
    host::{
        asking::{Answer, CallerAnswer, CallerSink, Given},
        shared::Screen,
    },
};

/// What an agent that asks for its plan only in words is told once the person approves it.
const GO_AHEAD: &str = "Approved. Go ahead with the plan.";

impl Sessions {
    pub(in crate::host::sessions) fn decline(&self, session: &SessionId, request: &Request) {
        let no = |kind| request.choices.iter().find(|offered| offered.kind == kind);
        let Some(no) = no(ChoiceKind::RejectOnce).or_else(|| no(ChoiceKind::RejectAlways)) else { return };
        if let Some(agent) = self.live().get(session) {
            let _ = agent.asks.send(Ask::Answer { request: request.id.clone(), choice: no.id.clone() });
        }
    }

    /// Puts to the person the plan its agent asked, in words only, to have approved, once its turn
    /// has ended, as an agent that asks would put it. Their yes sets the agent's mode to the one they
    /// chose and tells it to go ahead; their no, or what they say instead, leaves it planning. A turn
    /// begun meanwhile, as one sending what they had said already, keeps the plan as written.
    pub(in crate::host::sessions) fn put_plan(
        self: &Arc<Self>,
        session: &SessionId,
        request: Request,
        option: String,
    ) -> Result<()> {
        if self.summary(session)?.is_some_and(|known| known.state != SessionState::Done) {
            let text = request.plan.unwrap_or_default();
            return self.record(session, Item::Proposal { text }, None);
        }
        let offered = request.choices.clone();
        let answered = self.raise_plan(session, request)?;
        let (host, session) = (Arc::clone(self), session.clone());
        tokio::spawn(async move {
            let Ok(chose) = answered.await else { return };
            let allows = |kind| matches!(kind, ChoiceKind::AllowOnce | ChoiceKind::AllowAlways);
            if !offered.iter().any(|offered| offered.id == chose && allows(offered.kind)) {
                let _ = host.release(&session);
                return;
            }
            let _ = host.prefer(&session, &option, &chose);
            let said = Saying { text: GO_AHEAD.to_owned(), session: Some(session.clone()), ..Saying::default() };
            let _ = host.send(&said, Screen::Own);
        });
        Ok(())
    }

    pub(in crate::host::sessions) fn is_session_planning(&self, session: &SessionId) -> bool {
        let agent = self.setup.taking_for(session).map(|(name, _)| name).unwrap_or_default();
        let Ok(chosen) = self.chosen(session, &agent) else { return false };
        chosen.iter().any(|(id, val)| id.eq_ignore_ascii_case("mode") && val.to_ascii_lowercase().contains("plan"))
    }

    pub(in crate::host) async fn ensure_preview_eval_approved(
        self: &Arc<Self>,
        session: &SessionId,
        script: &str,
    ) -> Result<()> {
        {
            let mut map = self.approved_preview_evals.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(credits) = map.get_mut(session)
                && *credits > 0
            {
                *credits -= 1;
                if *credits == 0 {
                    map.remove(session);
                }
                return Ok(());
            }
        }
        static PREVIEW_EVAL_APPROVALS: AtomicU64 = AtomicU64::new(1);
        let req_id = format!("pveval-{}", PREVIEW_EVAL_APPROVALS.fetch_add(1, Ordering::Relaxed));
        let preview: String = script.trim().chars().take(600).collect();
        let request = Request {
            id: req_id.clone(),
            title: "Run JavaScript in live preview?".into(),
            what: Some(if preview.is_empty() { "(empty script)".into() } else { preview }),
            choices: vec![
                icebow_proto::Choice { id: "allow".into(), name: "Allow".into(), kind: ChoiceKind::AllowOnce },
                icebow_proto::Choice { id: "reject".into(), name: "Decline".into(), kind: ChoiceKind::RejectOnce },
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
        let choice = match tokio::time::timeout(Duration::from_secs(60), &mut answered).await {
            Ok(Ok(choice)) => choice,
            Ok(Err(_)) => bail!("Preview eval approval was cancelled."),
            Err(_) => {
                if self.expire_approval(session, &req_id)? {
                    bail!("Preview eval approval expired after 60s.");
                }
                answered.await.context("Preview eval approval was cancelled.")?
            }
        };
        drop(pending);
        if choice != "allow" {
            bail!("The person declined running JavaScript in the live preview.");
        }
        Ok(())
    }

    pub(in crate::host) fn raise(&self, session: &SessionId, request: Request) -> Result<oneshot::Receiver<String>> {
        let (answer, answered) = oneshot::channel();
        if !self.asking.put(
            session,
            request,
            Answer::Caller { sink: CallerSink::Choice(answer), manages_release: false },
        )? {
            bail!("That session was stopped.")
        }
        Ok(answered)
    }

    fn raise_plan(&self, session: &SessionId, request: Request) -> Result<oneshot::Receiver<String>> {
        let (answer, answered) = oneshot::channel();
        if !self.asking.put(
            session,
            request,
            Answer::Caller { sink: CallerSink::Choice(answer), manages_release: true },
        )? {
            bail!("That session was stopped.")
        }
        Ok(answered)
    }

    pub(in crate::host) fn raise_with_overrides(
        &self,
        session: &SessionId,
        request: Request,
    ) -> Result<oneshot::Receiver<CallerAnswer>> {
        let (answer, answered) = oneshot::channel();
        if !self.asking.put(
            session,
            request,
            Answer::Caller { sink: CallerSink::WithOverrides(answer), manages_release: false },
        )? {
            bail!("That session was stopped.")
        }
        Ok(answered)
    }

    pub(in crate::host) fn choose(
        self: &Arc<Self>,
        session: &SessionId,
        request: &str,
        choice: &str,
        override_agent: Option<&str>,
        override_chosen: &[Chosen],
    ) -> Result<()> {
        let _ = self.store().mark_schedule_run_taken_over(session);
        self.answer(session, request, Given::Choice { choice, override_agent, override_chosen })
    }

    /// The person's answers to the questions the agent asked as `request`.
    pub(in crate::host) fn reply(
        self: &Arc<Self>,
        session: &SessionId,
        request: &str,
        answers: &[QuestionAnswer],
    ) -> Result<()> {
        let _ = self.store().mark_schedule_run_taken_over(session);
        self.answer(session, request, Given::Answers(answers))
    }

    pub(in crate::host) fn expire_approval(self: &Arc<Self>, session: &SessionId, request: &str) -> Result<bool> {
        let Some(expired) = self.asking.expire(session, request)? else { return Ok(false) };
        if expired.rests {
            let _ = self.release(session);
        }
        Ok(true)
    }

    fn answer(self: &Arc<Self>, session: &SessionId, request: &str, given: Given<'_>) -> Result<()> {
        let answered = self.asking.answer(session, request, given)?;
        let (word, caller_answer) = match given {
            Given::Choice { choice, override_agent, override_chosen } => (
                choice.to_owned(),
                CallerAnswer {
                    choice: choice.to_owned(),
                    override_agent: override_agent.map(str::to_owned),
                    override_chosen: override_chosen.to_vec(),
                },
            ),
            Given::Expired => unreachable!(),
            Given::Answers(_) => (String::new(), CallerAnswer::default()),
        };
        for caller in answered.also {
            caller.send(CallerAnswer { choice: word.clone(), override_agent: None, override_chosen: Vec::new() });
        }
        let caller_manages_release = matches!(answered.to, Answer::Caller { manages_release: true, .. });
        match answered.to {
            Answer::Caller { sink, .. } => sink.send(caller_answer),
            Answer::Agent => {
                let ask = |request: &str| match given {
                    Given::Expired => unreachable!(),
                    Given::Choice { choice, .. } => {
                        Ask::Answer { request: request.to_owned(), choice: choice.to_owned() }
                    }
                    Given::Answers(answers) => Ask::Reply { request: request.to_owned(), answers: answers.to_vec() },
                };
                let asked = self.live().get(session).map(|agent| agent.asks.clone());
                let all = std::iter::once(request).chain(answered.asked_too.iter().map(String::as_str));
                let heard = asked.is_some_and(|asks| all.map(ask).all(|ask| asks.send(ask).is_ok()));
                if !heard {
                    let gone = "The agent that asked is no longer there. Say more to go on.";
                    self.asking.end(session, SessionState::Stopped, gone)?;
                    return Ok(());
                }
            }
        }
        if answered.rests && !caller_manages_release {
            let _ = self.release(session);
        }
        Ok(())
    }
}
