//! What the person answers to the sessions that ask them something: the answers they are still
//! writing, and those on their way to the host.

use std::collections::{HashMap, HashSet};

use icebow_proto::{Call, Chosen, Question, QuestionAnswer, Request, SessionId, SessionSummary};
use nsh_core::prelude::*;

use super::Host;
use crate::i18n::tr;

#[derive(Clone, Copy)]
pub(super) struct Answering {
    /// The requests whose answer is with the host, until they are gone from their sessions.
    sent: Signal<HashSet<(SessionId, String)>>,
    written: Stored<HashMap<SessionId, Written>>,
}

/// What is picked and written for the questions a session asks.
struct Written {
    /// The request that asks them.
    request: String,
    answers: Signal<Vec<QuestionAnswer>>,
}

impl Answering {
    pub(super) fn new() -> Self {
        Self { sent: signal(HashSet::new()), written: stored(HashMap::new()) }
    }

    /// Nothing sent before the host went away will be answered. What is written waits for it.
    pub(super) fn let_go(&self) {
        if self.sent.with_untracked(|sent| !sent.is_empty()) {
            self.sent.set(HashSet::new());
        }
    }

    /// Drops both in-flight answers and unwritten question drafts (e.g. when unpairing from a host).
    pub(super) fn forget(&self) {
        self.let_go();
        self.written.with(HashMap::clear);
    }

    /// Keeps only what answers a request one of `sessions` still asks.
    pub(super) fn keep_asked(&self, sessions: &[SessionSummary]) {
        let asks = |session: &SessionId, request: &str| {
            sessions.iter().any(|s| s.id == *session && s.request.as_ref().is_some_and(|r| r.id == request))
        };
        self.written.with(|written| written.retain(|session, kept| asks(session, &kept.request)));
        if self.sent.with_untracked(|sent| sent.iter().any(|(session, request)| !asks(session, request))) {
            self.sent.update(|sent| sent.retain(|(session, request)| asks(session, request)));
        }
    }
}

impl Host {
    /// What the person has picked and written so far for the questions of `request`, the same for
    /// every card that shows them.
    pub(crate) fn written_for(&self, session: &SessionId, request: &Request) -> Signal<Vec<QuestionAnswer>> {
        let kept = self
            .answering
            .written
            .with(|written| written.get(session).filter(|kept| kept.request == request.id).map(|kept| kept.answers));
        kept.unwrap_or_else(|| {
            let blank = request.questions.iter().map(Question::unanswered).collect();
            let answers = self.owner.run(|| signal(blank));
            let made = Written { request: request.id.clone(), answers };
            self.answering.written.with(|written| written.insert(session.clone(), made));
            answers
        })
    }

    /// Whether an answer to `request` is on its way, so that no second one is given.
    pub(crate) fn is_answering_request(&self, session: &SessionId, request: &str) -> bool {
        self.answering.sent.with(|sent| sent.iter().any(|(of, asked)| of == session && asked == request))
    }

    pub(crate) fn choose(&self, session: &SessionId, request: &str, choice: &str) -> bool {
        self.choose_with_override(session, request, choice, None, Vec::new())
    }

    pub(crate) fn choose_with_override(
        &self,
        session: &SessionId,
        request: &str,
        choice: &str,
        override_agent: Option<String>,
        override_chosen: Vec<Chosen>,
    ) -> bool {
        let call = Call::Choose {
            session: session.clone(),
            request: request.to_owned(),
            choice: choice.to_owned(),
            override_agent,
            override_chosen,
        };
        self.answer(session, request, call)
    }

    pub(crate) fn reply(&self, session: &SessionId, request: &str, answers: Vec<QuestionAnswer>) -> bool {
        let call = Call::Reply { session: session.clone(), request: request.to_owned(), answers };
        self.answer(session, request, call)
    }

    /// Gives the host `call`, the answer to `request`, unless one is on its way already. Says whether
    /// it was given.
    fn answer(&self, session: &SessionId, request: &str, call: Call) -> bool {
        if untracked(|| self.is_answering_request(session, request)) {
            return false;
        }
        if !self.ask(call) {
            self.say(tr("common.host_did_not_hear"));
            return false;
        }
        self.mark_answering(session, request);
        true
    }

    /// The host did not take the answer to `request`: another came first, it is asked no more, or the
    /// answer does not fit it.
    pub(super) fn hear_answer_refused(&self, session: SessionId, request: String, why: String) {
        self.answering.sent.update(|sent| {
            sent.remove(&(session, request));
        });
        self.say(why);
    }

    /// Holds back any other answer to `request` until the host has settled the one given.
    pub(crate) fn mark_answering(&self, session: &SessionId, request: &str) {
        self.answering.sent.update(|sent| {
            sent.insert((session.clone(), request.to_owned()));
        });
    }
}

#[cfg(test)]
mod tests {
    use icebow_client::{Link, Update};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;
    use serde_json::json;

    use super::*;
    use crate::host::{Place, Shared};

    fn asks(request: Option<&Request>) -> Update {
        let session = json!({ "id": "w1", "title": "", "state": "running", "says": "", "request": request });
        Update::Sessions(vec![serde_json::from_value(session).unwrap()])
    }

    #[test]
    fn a_request_takes_one_answer_at_a_time_and_keeps_what_is_written_for_it() {
        #[component]
        fn AnsweringHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-answering-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            let shared = Shared::new(signal(home.clone()));
            let host = Host::start_test(Place::Here(home), shared);
            host.hear_for_test(Update::Link(Link::Connected));
            let session = SessionId("w1".into());
            let request = |id: &str| -> Request {
                let questions = json!([{ "id": "db", "text": "Which database?", "own": true }]);
                serde_json::from_value(
                    json!({ "id": id, "title": "Which database?", "choices": [], "questions": questions }),
                )
                .unwrap()
            };
            let (first, second) = (request("ask-1"), request("ask-2"));
            let refused = |request: &Request, why: &str| {
                let (session, request) = (session.clone(), request.id.clone());
                host.hear_for_test(Update::AnswerRefused { session, request, why: why.into() });
            };

            // A second answer to it, from any card or shortcut, is neither given nor told of.
            host.hear_for_test(asks(Some(&first)));
            host.mark_answering(&session, "ask-1");
            assert!(!host.choose(&session, "ask-1", "allow"));
            assert!(!host.reply(&session, "ask-1", Vec::new()));
            assert_eq!(shared.trouble(), None);

            // What else is refused meanwhile says nothing of the answer.
            host.hear_for_test(Update::Refused("No such simulator.".into()));
            assert!(host.is_answering_request(&session, "ask-1"));

            // Another request's refusal leaves this one's answer on its way, and its own lets it go.
            refused(&second, "That has already been answered.");
            assert!(host.is_answering_request(&session, "ask-1"));
            refused(&first, "That is not one of the choices.");
            assert!(!host.is_answering_request(&session, "ask-1"));
            assert_eq!(shared.trouble().as_deref(), Some("That is not one of the choices."));

            // Every card of a request shares what is written, through a refusal and a lost link.
            let written = host.written_for(&session, &first);
            written.update(|answers| answers[0].written = "Postgres".into());
            host.mark_answering(&session, "ask-1");
            host.hear_for_test(Update::Link(Link::Unreachable));
            assert!(!host.is_answering_request(&session, "ask-1"));
            host.hear_for_test(asks(Some(&first)));
            assert_eq!(host.written_for(&session, &first).get_untracked()[0].written, "Postgres");

            // Both go with the request.
            host.mark_answering(&session, "ask-1");
            host.hear_for_test(asks(Some(&second)));
            assert!(!host.is_answering_request(&session, "ask-1"));
            assert_eq!(host.written_for(&session, &second).get_untracked(), [second.questions[0].unanswered()]);
            host.hear_for_test(asks(None));
            assert_eq!(host.written_for(&session, &first).get_untracked()[0].written, "");

            host.end();
            view().child(text("answered"))
        }

        let mut app = Headless::start(EngineConfig::new(Root::of::<AnsweringHarness>())).unwrap();
        app.wait_for("text:answered").unwrap();
    }
}
