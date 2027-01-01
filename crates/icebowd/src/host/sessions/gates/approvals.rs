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

use anyhow::{Result, bail};
use icebow_proto::{ChoiceKind, Chosen, Item, QuestionAnswer, Request, Saying, SessionId, SessionState};
use tokio::sync::oneshot;

use super::super::Sessions;
use crate::{
    agent::Ask,
    host::{
        asking::{ALL_WHILE_PLANNING, Answer, Answered, CallerAnswer, CallerSink, Given, Reply},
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
            id: req_id,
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
        match self.ask_person(session, request, Duration::from_secs(60)).await? {
            Reply::Chose(choice) if choice == "allow" => Ok(()),
            Reply::Chose(_) => bail!("The person declined running JavaScript in the live preview."),
            Reply::Expired => bail!("Preview eval approval expired after 60s."),
            Reply::Ended => bail!("Preview eval approval was cancelled."),
        }
    }

    /// Asks the person on a card in `session`, for as long as `time` and as whoever asks waits for
    /// the answer: the card goes with either.
    pub(in crate::host) async fn ask_person(
        self: &Arc<Self>,
        session: &SessionId,
        request: Request,
        time: Duration,
    ) -> Result<Reply> {
        struct Leaves<F: Fn()>(F);
        impl<F: Fn()> Drop for Leaves<F> {
            fn drop(&mut self) {
                (self.0)();
            }
        }
        let card = request.id.clone();
        let _leaves = Leaves(|| drop(self.expire_approval(session, &card)));
        let mut answered = self.raise(session, request)?;
        let answer = match tokio::time::timeout(time, &mut answered).await {
            Ok(answer) => answer,
            Err(_) if self.expire_approval(session, &card)? => return Ok(Reply::Expired),
            // They answered just then, and it is on its way.
            Err(_) => answered.await,
        };
        Ok(answer.map_or(Reply::Ended, Reply::Chose))
    }

    pub(in crate::host) fn raise(&self, session: &SessionId, request: Request) -> Result<oneshot::Receiver<String>> {
        let (answer, answered) = oneshot::channel();
        let asked_snapshot = request.clone();
        if !self.asking.put(
            session,
            request,
            Answer::Caller { sink: CallerSink::Choice(answer), manages_release: false },
        )? {
            bail!("That session was stopped.")
        }
        self.plugins.emit_session_asked(session, &asked_snapshot);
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

    /// Answers a pending agent question form on `session` with plain text from a plugin (such as a
    /// Discord or Slack thread reply). Only accepts sessions waiting on a structured question form
    /// (`!request.questions.is_empty()`) whose latest turn originated from `plugin` — never
    /// permission or approval cards. Returns `Ok(true)` when answered, `Ok(false)` when no
    /// question form is pending.
    pub(in crate::host) fn plugin_reply_question(
        self: &Arc<Self>,
        plugin: &str,
        session: &SessionId,
        text: &str,
    ) -> Result<bool> {
        let Some(req) = self.asking.shown_question(session) else {
            return Ok(false);
        };
        if self.plugins.last_session_origin(session).as_deref() != Some(plugin) {
            return Ok(false);
        }
        let trimmed = text.trim();
        if trimmed.is_empty() {
            bail!("Question reply cannot be empty.");
        }
        let answers = match_plain_question_answers(&req.questions, trimmed)?;
        self.reply(session, &req.id, &answers)?;
        Ok(true)
    }

    pub(in crate::host) fn expire_approval(self: &Arc<Self>, session: &SessionId, request: &str) -> Result<bool> {
        Ok(self.taken_back(session, self.asking.expire(session, request)?))
    }

    /// Takes back a request whose matter came about by itself, which `said` tells in the session.
    /// False if it was answered already. `wakes` goes to the agent with it: into its turn if that
    /// goes on, else as a turn of its own. It is said first, while the session still waits, so that
    /// the session goes on from there and never looks done in between.
    pub(in crate::host) fn came_about(
        self: &Arc<Self>,
        session: &SessionId,
        request: &str,
        said: &str,
        wakes: Option<&Saying>,
    ) -> Result<bool> {
        if let Some(wakes) = wakes
            && let Err(why) = self.send_automated(wakes)
        {
            crate::host_log!("session {} was not woken: {why:#}", session.0);
        }
        let taken = self.taken_back(session, self.asking.came_about(session, request, said)?);
        if taken && wakes.is_some() {
            self.steer_held(session)?;
        }
        Ok(taken)
    }

    fn taken_back(self: &Arc<Self>, session: &SessionId, taken: Option<Answered>) -> bool {
        let Some(taken) = taken else { return false };
        if taken.rests {
            let _ = self.release(session);
        }
        true
    }

    fn answer(self: &Arc<Self>, session: &SessionId, request: &str, given: Given<'_>) -> Result<()> {
        let answered = self.asking.answer(session, request, given)?;
        self.hand_over(session, request, given, answered)
    }

    /// Allows what the agent asked before it heard that it may do all it asks while it plans: that
    /// was still on its way when the person chose so.
    pub(in crate::host::sessions) fn allow_asked_while_planning(self: &Arc<Self>, session: &SessionId) -> Result<()> {
        while let Some((request, answered)) = self.asking.allow_while_planning(session)? {
            self.hand_over(session, &request, ALL_WHILE_PLANNING, answered)?;
        }
        Ok(())
    }

    /// Hands what the person gave to `request` to who asked.
    fn hand_over(
        self: &Arc<Self>,
        session: &SessionId,
        request: &str,
        given: Given<'_>,
        answered: Answered,
    ) -> Result<()> {
        let (word, caller_answer) = match given {
            Given::Choice { choice, override_agent, override_chosen } => (
                choice.to_owned(),
                CallerAnswer {
                    choice: choice.to_owned(),
                    override_agent: override_agent.map(str::to_owned),
                    override_chosen: override_chosen.to_vec(),
                },
            ),
            Given::TakenBack(_) => unreachable!(),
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
                    Given::TakenBack(_) => unreachable!(),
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

fn match_option_token(q: &icebow_proto::Question, token: &str) -> Option<String> {
    let clean = token.trim();
    if clean.is_empty() {
        return None;
    }
    if let Ok(idx) = clean.parse::<usize>()
        && idx >= 1
        && idx <= q.options.len()
    {
        return Some(q.options[idx - 1].value.clone());
    }
    q.options
        .iter()
        .find(|o| o.value.eq_ignore_ascii_case(clean) || o.name.eq_ignore_ascii_case(clean))
        .map(|o| o.value.clone())
}

fn format_option_choices(q: &icebow_proto::Question) -> String {
    q.options.iter().enumerate().map(|(i, o)| format!("{}. {}", i + 1, o.name)).collect::<Vec<_>>().join(", ")
}

fn match_one_question(q: &icebow_proto::Question, raw: &str) -> Result<QuestionAnswer> {
    let text = raw.trim();
    if q.options.is_empty() {
        let ans = QuestionAnswer { question: q.id.clone(), picked: Vec::new(), written: text.to_owned() };
        if let Some(err) = q.answer_error(Some(&ans)) {
            bail!("{} {err}", q.text);
        }
        return Ok(ans);
    }
    if q.many {
        let tokens: Vec<&str> = text.split([',', ';']).map(str::trim).filter(|s| !s.is_empty()).collect();
        let matched: Vec<String> = tokens.iter().filter_map(|t| match_option_token(q, t)).collect();
        if !tokens.is_empty() && matched.len() == tokens.len() {
            let mut deduped = Vec::new();
            for val in matched {
                if !deduped.contains(&val) {
                    deduped.push(val);
                }
            }
            return Ok(QuestionAnswer { question: q.id.clone(), picked: deduped, written: String::new() });
        }
    } else if let Some(val) = match_option_token(q, text) {
        return Ok(QuestionAnswer { question: q.id.clone(), picked: vec![val], written: String::new() });
    }
    if q.own {
        let ans = QuestionAnswer { question: q.id.clone(), picked: Vec::new(), written: text.to_owned() };
        if let Some(err) = q.answer_error(Some(&ans)) {
            bail!("{} {err}", q.text);
        }
        return Ok(ans);
    }
    bail!("Please choose one of: {}", format_option_choices(q))
}

fn match_plain_question_answers(questions: &[icebow_proto::Question], text: &str) -> Result<Vec<QuestionAnswer>> {
    if questions.len() == 1 {
        return Ok(vec![match_one_question(&questions[0], text)?]);
    }
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let mut out = Vec::with_capacity(questions.len());
    for (idx, q) in questions.iter().enumerate() {
        match lines.get(idx) {
            Some(line) => out.push(match_one_question(q, line)?),
            None if !q.required => {
                out.push(QuestionAnswer { question: q.id.clone(), picked: Vec::new(), written: String::new() });
            }
            None => bail!("Please reply with one line per question ({} questions).", questions.len()),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use icebow_proto::{
        Choice, Event, OptionChoice, Question,
        notice::{News, Seen},
    };

    use super::{super::commands::tests::Scene, *};
    use crate::{
        agent::Reviewed,
        host::{asking::Ended, shared::Change},
    };

    /// Has the agent of `scene` ask for something that comes about by itself, once `before` was done,
    /// and gives what of that was news to the person.
    async fn comes_about(scene: &Scene, before: impl FnOnce()) -> Vec<News> {
        let (sessions, session) = (&scene.host.sessions, &scene.session);
        let not_now = Choice { id: "not-now".into(), name: "Not now".into(), kind: ChoiceKind::RejectOnce };
        let request = Request {
            id: "unlock-1".into(),
            title: "Unlock Studio to go on".into(),
            what: None,
            choices: vec![not_now],
            plan: None,
            questions: Vec::new(),
            details: Vec::new(),
            errand: None,
            url: None,
        };
        let _answered = sessions.raise(session, request).unwrap();
        before();
        let mut seen = Seen::default();
        seen.heard(session.clone(), &sessions.summary(session).unwrap().unwrap());
        let mut changes = scene.host.shared.listen();
        let wakes = Saying {
            text: "(Icebow Unlock)\nStudio is unlocked now.".into(),
            session: Some(session.clone()),
            ..Saying::default()
        };
        assert!(sessions.came_about(session, "unlock-1", "You unlocked Studio", Some(&wakes)).unwrap());
        assert!(scene.news().await.contains("Studio is unlocked now."));
        let mut news = Vec::new();
        while let Ok(change) = changes.try_recv() {
            if let Change::Shell(Event::Session { session, .. }) = change {
                news.extend(seen.heard(session.id.clone(), &session).map(|(news, _)| news));
            }
        }
        let now = sessions.summary(session).unwrap().unwrap();
        assert_eq!((now.state, now.request, now.held), (SessionState::Running, None, Vec::new()));
        news
    }

    fn card(id: &str) -> Request {
        let choice = |id: &str, kind| Choice { id: id.into(), name: id.into(), kind };
        Request {
            id: id.into(),
            title: "Install the plugin?".into(),
            what: None,
            choices: vec![choice("allow", ChoiceKind::AllowOnce), choice("decline", ChoiceKind::RejectOnce)],
            plan: None,
            questions: Vec::new(),
            details: Vec::new(),
            errand: None,
            url: None,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_on_its_way_as_the_time_runs_out_still_counts() {
        let scene = Scene::new("ask-last-moment", Reviewed::Runs);
        let (sessions, session) = (scene.host.sessions.clone(), scene.session.clone());
        let time = Duration::from_secs(5);
        let asked = tokio::spawn({
            let (sessions, session) = (sessions.clone(), session.clone());
            async move { sessions.ask_person(&session, card("late"), time).await }
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        let given = Given::Choice { choice: "allow", override_agent: None, override_chosen: &[] };
        let answered = sessions.asking.answer(&session, "late", given).unwrap();
        tokio::time::sleep(Duration::from_secs(9)).await;
        sessions.hand_over(&session, "late", given, answered).unwrap();
        assert_eq!(asked.await.unwrap().unwrap(), Reply::Chose("allow".into()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_card_goes_once_its_time_is_over_or_nobody_waits_for_it() {
        let scene = Scene::new("ask-expires", Reviewed::Runs);
        let (sessions, session) = (&scene.host.sessions, &scene.session);
        let shown = || sessions.summary(session).unwrap().unwrap().request;
        assert_eq!(sessions.ask_person(session, card("a"), Duration::from_secs(5)).await.unwrap(), Reply::Expired);
        assert_eq!(shown(), None);
        let gone = tokio::time::timeout(
            Duration::from_secs(1),
            sessions.ask_person(session, card("b"), Duration::from_secs(5)),
        );
        assert!(gone.await.is_err());
        assert_eq!(shown(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn what_came_about_while_the_agent_works_is_told_in_its_turn() {
        let scene = Scene::new("came-about", Reviewed::Runs);
        assert_eq!(comes_about(&scene, || {}).await, []);
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_at_rest_goes_on_with_what_came_about_and_is_not_said_to_be_done() {
        let scene = Scene::new("came-about-at-rest", Reviewed::Runs);
        let ends = || {
            let ended = scene.host.sessions.asking.end(&scene.session, SessionState::Done, "I wait for you.").unwrap();
            assert!(matches!(ended, Ended::Asks));
        };
        assert_eq!(comes_about(&scene, ends).await, []);
    }

    fn choice_question(id: &str, many: bool, own: bool, required: bool) -> Question {
        Question {
            id: id.into(),
            header: "Target".into(),
            text: "Pick an environment".into(),
            options: vec![
                OptionChoice { value: "dev".into(), name: "Development".into(), about: String::new() },
                OptionChoice { value: "staging".into(), name: "Staging".into(), about: String::new() },
                OptionChoice { value: "prod".into(), name: "Production".into(), about: String::new() },
            ],
            many,
            own,
            required,
            numeric: None,
        }
    }

    #[test]
    fn plain_question_answers_match_numbered_named_multi_and_custom_replies() {
        let q = choice_question("env", false, false, true);
        let by_num = match_plain_question_answers(std::slice::from_ref(&q), "2").unwrap();
        assert_eq!(by_num[0].picked, vec!["staging"]);

        let by_name = match_plain_question_answers(std::slice::from_ref(&q), "production").unwrap();
        assert_eq!(by_name[0].picked, vec!["prod"]);

        let bad = match_plain_question_answers(std::slice::from_ref(&q), "mars").unwrap_err().to_string();
        assert!(bad.contains("1. Development"), "{bad}");

        let multi = choice_question("envs", true, false, true);
        let picked = match_plain_question_answers(&[multi], "1, 3, 1").unwrap();
        assert_eq!(picked[0].picked, vec!["dev", "prod"]);

        let custom = choice_question("env", false, true, true);
        let free = match_plain_question_answers(&[custom], "canary-eu").unwrap();
        assert!(free[0].picked.is_empty());
        assert_eq!(free[0].written, "canary-eu");

        let q1 = choice_question("first", false, false, true);
        let q2_opt = choice_question("second", false, true, false);
        let two_partial = match_plain_question_answers(&[q1.clone(), q2_opt], "1").unwrap();
        assert_eq!(two_partial[0].picked, vec!["dev"]);
        assert!(two_partial[1].picked.is_empty());

        let q2_req = choice_question("second", false, false, true);
        assert!(match_plain_question_answers(&[q1, q2_req], "1").is_err());
    }
}
