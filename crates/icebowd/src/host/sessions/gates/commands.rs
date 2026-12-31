//! Commands Icebow runs itself for a session's agent, as a background watch or a dev server. Each
//! starts at once when the agent could run it unasked in a shell of its own, else once the person
//! allows it on a card, which outlasts the call that asked.

use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use icebow_proto::{Choice, ChoiceKind, Request, Saying, SessionId};
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc::UnboundedSender, oneshot},
    time::Instant,
};

use super::super::Sessions;
use crate::agent::{Ask, Grant, HostCommand, ReviewTo, Reviewed};

static CARDS: AtomicU64 = AtomicU64::new(1);
/// How long the call that asked waits, once the person has to be asked. Some agents give up on a call
/// after a minute, and hear nothing it says from then on.
const CALL_WAITS: Duration = Duration::from_secs(50);
/// How long the card stays, for a person who is away.
const CARD_STAYS: Duration = Duration::from_secs(600);
const ALLOW: &str = "allow";
/// How long an agent's runner has to say what holds for a command: longer than a reviewer may take.
const REVIEW: Duration = Duration::from_secs(20);

/// A command to run for an agent, and how the person is asked about it.
pub(in crate::host::sessions) struct ToRun {
    pub command: HostCommand,
    pub title: String,
    /// The card's yes, as "Start watch".
    pub yes: &'static str,
}

/// What came of starting a command.
pub(in crate::host::sessions) struct Started {
    /// What the call that asked hears.
    pub answer: Value,
    /// What the agent is told instead when that call was already over; None when it hears of the
    /// command some other way.
    pub news: Option<String>,
}

impl Sessions {
    /// Runs a command for the agent of `session` with `start`, once it may.
    pub(in crate::host::sessions) async fn run_command<F, Starting>(
        self: &Arc<Self>,
        session: &SessionId,
        to_run: ToRun,
        start: F,
    ) -> Result<Value>
    where
        F: FnOnce(Arc<Self>) -> Starting + Send + 'static,
        Starting: Future<Output = Result<Started>> + Send + 'static,
    {
        let deadline = Instant::now() + CALL_WAITS;
        let grant = match self.review(session, &to_run.command).await {
            Reviewed::Runs => return Ok(start(Arc::clone(self)).await?.answer),
            Reviewed::Refused(reason) => bail!("Guardian blocked `{}`: {reason}", to_run.command.line),
            Reviewed::Asks(grant) => grant,
        };
        let (card, request) = Card::new(to_run, grant);
        let answered = self.raise(session, request)?;
        let (call, heard) = oneshot::channel();
        let (host, session) = (Arc::clone(self), session.clone());
        tokio::spawn(async move {
            let came = host.start_once_allowed(&session, &card, answered, start);
            host.tell_what_came(&session, &card, came, call, deadline).await;
        });
        heard.await.context("The session was stopped before the person answered.")?
    }

    /// What the runner of the agent of `session` says holds for `command`. The person is asked when it
    /// says nothing, as when it has stopped.
    async fn review(&self, session: &SessionId, command: &HostCommand) -> Reviewed {
        let (to, mut said) = ReviewTo::new();
        if !self.runner_of(session).is_some_and(|asks| asks.send(Ask::Review(command.clone(), to)).is_ok()) {
            return Reviewed::Asks(None);
        }
        tokio::time::timeout(REVIEW, said.recv()).await.ok().flatten().unwrap_or(Reviewed::Asks(None))
    }

    /// Starts the command once the person allows it on its card. The error says why it did not start;
    /// None when the session was stopped first.
    async fn start_once_allowed<F, Starting>(
        self: &Arc<Self>,
        session: &SessionId,
        card: &Card,
        mut answered: oneshot::Receiver<String>,
        start: F,
    ) -> Option<Result<Started>>
    where
        F: FnOnce(Arc<Self>) -> Starting,
        Starting: Future<Output = Result<Started>>,
    {
        let line = &card.line;
        let choice = match tokio::time::timeout(CARD_STAYS, &mut answered).await {
            Ok(choice) => choice,
            Err(_) if self.withdraw_card(session, card) => {
                return Some(Err(anyhow!(
                    "The person did not answer, so `{line}` was not started. Go on without it, or say what waits for \
                     them; do not ask again until they are back."
                )));
            }
            // They answered just then.
            Err(_) => answered.await,
        };
        if !self.is_allowed_by(session, card, &choice.ok()?) {
            return Some(Err(anyhow!("The person declined to start `{line}`. Do not ask for it again.")));
        }
        let started = start(Arc::clone(self)).await;
        Some(started.map_err(|why| anyhow!("The person allowed `{line}`, but it could not start: {why:#}")))
    }

    /// Tells the `call` that asked what `came` of its command. When that takes past `deadline`, the call
    /// hears so, and the agent is told the rest itself. A call given up while the person has still to
    /// answer takes its card with it.
    async fn tell_what_came(
        self: &Arc<Self>,
        session: &SessionId,
        card: &Card,
        came: impl Future<Output = Option<Result<Started>>>,
        mut call: oneshot::Sender<Result<Value>>,
        deadline: Instant,
    ) {
        tokio::pin!(came);
        tokio::select! {
            came = &mut came => {
                // When the session was stopped, the call hears that as it is dropped.
                if let Some(came) = came {
                    let _ = call.send(came.map(|started| started.answer));
                }
                return;
            }
            () = call.closed() => {
                if self.withdraw_card(session, card) {
                    return;
                }
            }
            () = tokio::time::sleep_until(deadline) => {
                let told = format!(
                    "`{}` has not started yet: the person may still have to allow it. Icebow starts it if they do, and \
                     tells you what comes of it. Go on with other work or end your turn; do not ask again.",
                    card.line
                );
                let _ = call.send(Ok(json!({ "status": "waiting", "told": told })));
            }
        }
        let news = match came.await {
            Some(Ok(started)) => started.news,
            Some(Err(why)) => Some(why.to_string()),
            None => None,
        };
        if let Some(news) = news {
            let text = format!("(Icebow Approval)\n{news}");
            let _ = self.send_automated(&Saying { text, session: Some(session.clone()), ..Saying::default() });
        }
    }

    /// Takes `card` back from the person, unless they have just answered it: whether it did.
    fn withdraw_card(self: &Arc<Self>, session: &SessionId, card: &Card) -> bool {
        self.expire_approval(session, &card.id).unwrap_or(true)
    }

    /// Whether `choice` allows what `card` asks about, once what it allows from then on is kept.
    fn is_allowed_by(&self, session: &SessionId, card: &Card, choice: &str) -> bool {
        if let Some(grant) = card.always(choice)
            && let Err(why) = self.allow(session, grant.clone())
        {
            crate::host_log!("what {} may run from now on was not kept: {why:#}", session.0);
        }
        card.allows(choice)
    }

    /// Where the runner of the agent of `session` hears, when there is an agent.
    fn runner_of(&self, session: &SessionId) -> Option<UnboundedSender<Ask>> {
        self.live().get(session).filter(|live| !live.name.is_empty()).map(|live| live.asks.clone())
    }

    /// Lets the agent of `session` run what `grant` names without asking, for the rest of the session.
    fn allow(&self, session: &SessionId, grant: Grant) -> Result<()> {
        // An agent that is there keeps what it is allowed itself.
        if self.runner_of(session).is_some_and(|asks| asks.send(Ask::Allow(grant.clone())).is_ok()) {
            return Ok(());
        }
        let mut store = self.store();
        let allowed = grant.added_to(store.allowed(session)?);
        store.keep_allowed(session, &allowed)
    }
}

/// The question whether a command may run, and what the person's choice on it means.
struct Card {
    id: String,
    line: String,
    /// What its "always" allows, by that choice's id.
    always: Option<(String, Grant)>,
}

impl Card {
    /// The card, and the request that puts it to the person.
    fn new(ToRun { command, title, yes }: ToRun, grant: Option<Grant>) -> (Self, Request) {
        let id = format!("run-{}", CARDS.fetch_add(1, Ordering::Relaxed));
        let mut choices = vec![
            Choice { id: ALLOW.into(), name: yes.into(), kind: ChoiceKind::AllowOnce },
            Choice { id: "reject".into(), name: "Decline".into(), kind: ChoiceKind::RejectOnce },
        ];
        let always = grant.map(|grant| {
            let choice = grant.choice(yes);
            choices.insert(1, choice.clone());
            (choice.id, grant)
        });
        let request = Request {
            id: id.clone(),
            title,
            what: Some(format!("{}\n\nFolder: {}", command.line, command.folder.display())),
            choices,
            plan: None,
            questions: Vec::new(),
            details: Vec::new(),
            errand: None,
            url: None,
        };
        (Self { id, line: command.line, always }, request)
    }

    fn allows(&self, choice: &str) -> bool {
        choice == ALLOW || self.always(choice).is_some()
    }

    /// What `choice` allows from then on.
    fn always(&self, choice: &str) -> Option<&Grant> {
        self.always.as_ref().filter(|(id, _)| id == choice).map(|(_, grant)| grant)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::{collections::HashMap, path::PathBuf, sync::Mutex};

    use icebow_proto::{AGENT_AUTO, SessionState};
    use tokio::sync::mpsc;

    use super::*;
    use crate::{
        agent,
        host::{
            Host,
            sessions::{Busy, Live, compact, recover},
        },
        machine::terminals::Terminals,
    };

    /// A session in a turn whose agent's runner says `reviewed` of each command, and keeps all else it
    /// hears, as what it is told while it works.
    pub(in super::super) struct Scene {
        home: PathBuf,
        pub host: Arc<Host>,
        pub session: SessionId,
        heard: Arc<Mutex<Vec<Ask>>>,
        starts: Arc<AtomicU64>,
        /// How long the runner takes to say so, and the command to start.
        slow: (Duration, Duration),
    }

    impl Scene {
        pub fn new(name: &str, reviewed: Reviewed) -> Self {
            Self::slow(name, reviewed, (Duration::ZERO, Duration::ZERO))
        }

        fn slow(name: &str, reviewed: Reviewed, slow: (Duration, Duration)) -> Self {
            let home = std::env::temp_dir().join(format!("icebow-run-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(&home).unwrap();
            let terminals = Arc::new(Terminals::default());
            let host = Host::open(&home, Duration::ZERO, None, vec![], vec![], None, terminals).unwrap();
            let session = host.sessions.begin("Build", "", &[], AGENT_AUTO, 0, &Saying::default()).unwrap();
            let (asks, mut asked) = mpsc::unbounded_channel();
            host.sessions.live().insert(
                session.clone(),
                Live {
                    id: 7,
                    name: "Claude Code".into(),
                    asks,
                    turn: 1,
                    steers: true,
                    outputs: HashMap::new(),
                    agent_tasks: Vec::new(),
                    user_stops: Default::default(),
                    busy: Busy::default(),
                    words: agent::Words::default(),
                    compaction: None,
                    compaction_guard: compact::CompactionGuard::default(),
                    last_progress: std::time::Instant::now(),
                    quiet: recover::QuietControl::default(),
                },
            );
            let heard = Arc::new(Mutex::new(Vec::new()));
            let kept = heard.clone();
            tokio::spawn(async move {
                while let Some(ask) = asked.recv().await {
                    match ask {
                        Ask::Review(_, to) => {
                            tokio::time::sleep(slow.0).await;
                            to.say(reviewed.clone());
                        }
                        other => kept.lock().unwrap().push(other),
                    }
                }
            });
            Self { home, host, session, heard, starts: Arc::default(), slow }
        }

        async fn run(&self) -> Result<Value> {
            let command = HostCommand { line: "docker build .".into(), folder: self.home.clone(), serves: false };
            let to_run = ToRun { command, title: "Watch the build in the background?".into(), yes: "Start watch" };
            let (starts, takes) = (self.starts.clone(), self.slow.1);
            let start = move |_| async move {
                tokio::time::sleep(takes).await;
                starts.fetch_add(1, Ordering::Relaxed);
                Ok(Started { answer: json!({ "status": "running" }), news: Some("It runs.".into()) })
            };
            self.host.sessions.run_command(&self.session, to_run, start).await
        }

        /// Gives the card's choice that is named so, once it is shown.
        async fn choose(&self, named: &str) {
            let card = eventually(|| self.host.sessions.asking.shown(&self.session)).await;
            let choice = card.choices.iter().find(|choice| choice.name.starts_with(named)).expect("the card offers it");
            self.host.sessions.choose(&self.session, &card.id, &choice.id, None, &[]).unwrap();
        }

        fn starts(&self) -> u64 {
            self.starts.load(Ordering::Relaxed)
        }

        fn waits(&self) -> bool {
            self.host.sessions.summary(&self.session).unwrap().unwrap().state == SessionState::Waiting
        }

        /// What the agent is told by Icebow itself, in its turn or as a new one.
        pub async fn news(&self) -> String {
            eventually(|| {
                self.heard.lock().unwrap().iter().find_map(|ask| match ask {
                    Ask::Steer { text, .. } | Ask::Turn { text, .. } => Some(text.clone()),
                    _ => None,
                })
            })
            .await
        }
    }

    /// What `there` gives once it gives something, which it must within twice the time a card stays.
    async fn eventually<T>(there: impl Fn() -> Option<T>) -> T {
        for _ in 0..CARD_STAYS.as_secs() * 2 {
            if let Some(found) = there() {
                return found;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        panic!("it never came")
    }

    impl Drop for Scene {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.home);
        }
    }

    fn docker_build() -> Grant {
        Grant::of_command(&["docker", "build"])
    }

    #[tokio::test(start_paused = true)]
    async fn a_command_the_agent_could_run_unasked_starts_without_a_card() {
        let scene = Scene::new("unasked", Reviewed::Runs);
        assert_eq!(scene.run().await.unwrap()["status"], "running");
        assert_eq!((scene.starts(), scene.waits()), (1, false));
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_command_never_starts_and_says_why() {
        let scene = Scene::new("refused", Reviewed::Refused("no images here".into()));
        let why = scene.run().await.unwrap_err().to_string();
        assert!(why.contains("docker build .") && why.contains("no images here"), "{why}");
        assert_eq!((scene.starts(), scene.waits()), (0, false));
    }

    #[tokio::test(start_paused = true)]
    async fn an_always_starts_it_and_reaches_the_agents_runner() {
        let scene = Scene::new("always", Reviewed::Asks(Some(docker_build())));
        let (ran, ()) = tokio::join!(scene.run(), scene.choose("Start watch, and let it run"));
        assert_eq!(ran.unwrap()["status"], "running");
        assert_eq!(scene.starts(), 1);
        tokio::task::yield_now().await;
        assert_eq!(scene.heard.lock().unwrap()[..], [Ask::Allow(docker_build())]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_always_is_kept_for_an_agent_that_has_since_stopped() {
        let scene = Scene::new("always-gone", Reviewed::Asks(Some(docker_build())));
        let gone_then_chosen = async {
            eventually(|| scene.waits().then_some(())).await;
            scene.host.sessions.live().remove(&scene.session);
            scene.choose("Start watch, and let it run").await;
        };
        let (ran, ()) = tokio::join!(scene.run(), gone_then_chosen);
        ran.unwrap();
        assert_eq!(scene.host.sessions.store().allowed(&scene.session).unwrap(), [["docker", "build"]]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_yes_after_the_call_is_over_still_starts_it() {
        let scene = Scene::new("late-yes", Reviewed::Asks(None));
        let answer = scene.run().await.unwrap();
        assert_eq!((answer["status"].as_str(), scene.starts(), scene.waits()), (Some("waiting"), 0, true));
        scene.choose("Start watch").await;
        assert_eq!(scene.news().await, "(Icebow Approval)\nIt runs.");
        assert_eq!(scene.starts(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn the_agent_hears_of_a_late_no_and_of_no_answer_at_all() {
        let scene = Scene::new("late-no", Reviewed::Asks(None));
        assert_eq!(scene.run().await.unwrap()["status"], "waiting");
        scene.choose("Decline").await;
        assert!(scene.news().await.contains("The person declined to start `docker build .`"));

        let scene = Scene::new("no-answer", Reviewed::Asks(None));
        assert_eq!(scene.run().await.unwrap()["status"], "waiting");
        assert!(scene.news().await.contains("The person did not answer"));
        assert_eq!((scene.starts(), scene.host.sessions.asking.shown(&scene.session).is_none()), (0, true));
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_review_or_start_never_holds_the_call_past_its_time() {
        let scene = Scene::slow("slow-review", Reviewed::Asks(None), (Duration::from_secs(19), Duration::ZERO));
        let began = Instant::now();
        assert_eq!(scene.run().await.unwrap()["status"], "waiting");
        assert!(began.elapsed() < CALL_WAITS + Duration::from_secs(1), "{:?}", began.elapsed());

        let scene = Scene::slow("slow-start", Reviewed::Asks(None), (Duration::ZERO, Duration::from_secs(60)));
        let began = Instant::now();
        let (ran, ()) = tokio::join!(scene.run(), scene.choose("Start watch"));
        assert_eq!((ran.unwrap()["status"].as_str(), scene.starts()), (Some("waiting"), 0));
        assert!(began.elapsed() < CALL_WAITS + Duration::from_secs(1), "{:?}", began.elapsed());
        assert_eq!(scene.news().await, "(Icebow Approval)\nIt runs.");
        assert_eq!(scene.starts(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_card_goes_with_the_call_that_asked() {
        let scene = Scene::new("call-dropped", Reviewed::Asks(None));
        assert!(tokio::time::timeout(Duration::from_secs(5), scene.run()).await.is_err());
        eventually(|| (!scene.waits()).then_some(())).await;
        assert_eq!(scene.starts(), 0);
    }
}
