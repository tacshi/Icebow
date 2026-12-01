use std::{collections::HashMap, path::PathBuf};

use gannet_proto::{ChoiceKind, CiState, SessionId, SessionState, SessionSummary};
use nsh_core::{
    notifications::{Notification, NotificationPermission},
    platform::Lifecycle,
    prelude::*,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::desk::{Desk, Listed};

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple;
#[cfg(target_os = "windows")]
mod toast;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Answers {
    home: PathBuf,
    session: SessionId,
    request: String,
    allow: String,
    deny: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Heard {
    Open { home: PathBuf, session: SessionId },
    Choose { home: PathBuf, session: SessionId, request: String, choice: String },
}

const ALLOW: &str = "Allow once";
const DENY: &str = "Deny";
const BETWEEN: char = '\u{1f}';

impl Answers {
    #[cfg(any(target_os = "macos", target_os = "ios", test))]
    fn chosen(&self, choice: &str) -> Heard {
        let (home, session, request) = (self.home.clone(), self.session.clone(), self.request.clone());
        Heard::Choose { home, session, request, choice: choice.to_owned() }
    }

    #[cfg(any(target_os = "windows", test))]
    fn named(&self, choice: &str) -> String {
        let home = self.home.to_string_lossy();
        ["answer", choice, &self.request, &self.session.0, &home].join(&BETWEEN.to_string())
    }
}

fn answer_naming(id: &str) -> Option<Heard> {
    let mut parts = id.split(BETWEEN);
    if parts.next()? != "answer" {
        return None;
    }
    let (choice, request, session, home) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let session = SessionId(session.to_owned());
    Some(Heard::Choose { home: PathBuf::from(home), session, request: request.to_owned(), choice: choice.to_owned() })
}

fn ask(notice: &Notification, answers: &Answers) -> bool {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    return apple::ask(notice, answers);
    #[cfg(target_os = "windows")]
    return toast::ask(notice, answers);
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "windows")))]
    {
        let _ = (notice, answers);
        false
    }
}

fn listen(heard: UnboundedSender<Heard>) {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    apple::listen(heard);
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    drop(heard);
}

fn answers(listed: &Listed) -> Option<Answers> {
    let request = listed.session.request.as_ref()?;
    let choice =
        |kind: ChoiceKind| request.choices.iter().find(|choice| choice.kind == kind).map(|choice| choice.id.clone());
    let (home, session) = listed.key();
    Some(Answers {
        home,
        session,
        request: request.id.clone(),
        allow: super::requests::lead(request)?.id.clone(),
        deny: choice(ChoiceKind::RejectOnce)?,
    })
}

fn act(desk: Desk, heard: Heard) {
    match heard {
        Heard::Open { home, session } => desk.open(&home, &session),
        Heard::Choose { home, session, request, choice } => {
            if let Some(host) = desk.hosts().into_iter().find(|host| *host.place().home() == home) {
                host.choose(&session, &request, &choice);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum News {
    NeedsYou,
    Done,
    CiFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stands {
    state: SessionState,
    ci_failed: bool,
    pr_offer: bool,
}

impl Stands {
    fn of(session: &SessionSummary) -> Self {
        let ci_failed = session.ci.as_ref().is_some_and(|ci| ci.state == CiState::Failed);
        let pr_offer = session.pr_watch.as_ref().is_some_and(|w| w.pending_offer.is_some());
        Stands { state: session.state, ci_failed, pr_offer }
    }
}

fn heard(before: Stands, now: Stands) -> Option<News> {
    news(before.state, now.state)
        .or((!before.ci_failed && now.ci_failed).then_some(News::CiFailed))
        .or((!before.pr_offer && now.pr_offer).then_some(News::CiFailed))
}

fn news(before: SessionState, now: SessionState) -> Option<News> {
    match (before, now) {
        (SessionState::Running, SessionState::Waiting) => Some(News::NeedsYou),
        (SessionState::Running | SessionState::Waiting, SessionState::Done) => Some(News::Done),
        _ => None,
    }
}

const GLANCE: usize = 80;
const ASKS: &str = "Waiting for you.";

fn glance(said: &str) -> String {
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    if said.chars().count() <= GLANCE {
        return said;
    }
    let cut: String = said.chars().take(GLANCE).collect();
    let pause = [", ", "; ", ": ", " \u{2014} ", " ("].iter().filter_map(|pause| cut.rfind(pause)).max();
    let kept = match pause.filter(|at| *at >= GLANCE / 2) {
        Some(at) => &cut[..at],
        None => cut.rsplit_once(' ').map_or(cut.as_str(), |(kept, _)| kept),
    };
    format!("{}\u{2026}", kept.trim_end_matches([',', ';', ':', '.', ' ']))
}

fn notice(news: News, session: &SessionSummary, id: String) -> Notification {
    let state = match news {
        News::NeedsYou => "Needs you",
        News::Done => "Done",
        News::CiFailed => "CI failed",
    };
    let why = match (news, &session.ci, &session.request) {
        (News::CiFailed, Some(ci), _) if !ci.failed.is_empty() => ci.failed.join(", "),
        (News::CiFailed, Some(ci), _) => format!("On {}", ci.branch),
        (News::NeedsYou, _, Some(request)) => request.title.clone(),
        _ => session.says.trim_start_matches(ASKS).trim().to_owned(),
    };
    let body = match glance(&why) {
        why if why.is_empty() => state.to_owned(),
        why => format!("{state} \u{00b7} {why}"),
    };
    Notification::new(id, glance(&session.title), body)
}

fn named(listed: &Listed) -> String {
    let (home, session) = listed.key();
    format!("session:{}:{}", session.0, home.display())
}

fn naming(id: &str) -> Option<(PathBuf, SessionId)> {
    let (session, home) = id.strip_prefix("session:")?.split_once(':')?;
    Some((PathBuf::from(home), SessionId(session.to_owned())))
}

fn asking_named(home: &std::path::Path) -> String {
    format!("screen:{}", home.display())
}

fn asking_naming(id: &str) -> Option<PathBuf> {
    id.strip_prefix("screen:").map(PathBuf::from)
}

fn asking_notice(name: &str, home: &std::path::Path) -> Notification {
    let says = "Its system asks to allow something. Open Gannet to see its screen and answer from here.";
    Notification::new(asking_named(home), format!("{name} is asking"), says)
}

fn show(notice: Notification, answers: Option<Answers>) {
    spawn(async move {
        if notification_permission().await == NotificationPermission::Default {
            request_notification_permission().await;
        }
        if answers.is_some_and(|answers| ask(&notice, &answers)) {
            return;
        }
        show_notification(notice).await;
    });
}

pub(crate) fn watch(desk: Desk) {
    let seen = stored(HashMap::<(PathBuf, SessionId), Stands>::new());
    let missed = stored(0_u32);
    effect(move || {
        let sessions = desk.sessions();
        let away = lifecycle() != Lifecycle::Active;
        let heard: Vec<(News, &Listed)> = seen.with(|seen| {
            sessions
                .iter()
                .filter_map(|listed| {
                    let now = Stands::of(&listed.session);
                    let before = seen.insert(listed.key(), now)?;
                    Some((heard(before, now)?, listed))
                })
                .collect()
        });
        if !away {
            missed.replace(0);
        }
        for (news, listed) in heard.into_iter().filter(|_| away) {
            if matches!(news, News::Done | News::CiFailed) {
                missed.with(|missed| *missed += 1);
            }
            let answers = (news == News::NeedsYou).then(|| answers(listed)).flatten();
            show(notice(news, &listed.session, named(listed)), answers);
        }
        let needing = sessions.iter().filter(|listed| listed.session.state == SessionState::Waiting).count() as u32;
        set_badge(needing + missed.get());
    });
    let asked = stored(HashMap::<PathBuf, bool>::new());
    effect(move || {
        let away = lifecycle() != Lifecycle::Active;
        for host in desk.hosts().into_iter().filter(|host| host.elsewhere()) {
            let (home, asking) = (host.place().home().clone(), host.asking());
            let before = asked.with(|asked| asked.insert(home.clone(), asking)).unwrap_or(false);
            if asking && !before && away {
                let name = untracked(|| host.host_name()).unwrap_or_else(|| "A computer".into());
                show(asking_notice(&name, &home), None);
            }
        }
    });
    let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
    listen(tell.clone());
    spawn(async move {
        while let Some(heard) = heard.recv().await {
            act(desk, heard);
        }
    });
    spawn(async move {
        loop {
            let pressed = next_notification_press().await;
            if let Some(heard) = answer_naming(&pressed) {
                drop(tell.send(heard));
            } else if let Some((home, session)) = naming(&pressed) {
                drop(tell.send(Heard::Open { home, session }));
            } else if let Some(home) = asking_naming(&pressed)
                && let Some(host) = desk.hosts().into_iter().find(|host| *host.place().home() == home)
            {
                desk.show(&host);
                host.look_at_screen();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_from_a_notification_names_the_choice_the_request_the_session_and_its_host() {
        let answers = Answers {
            home: PathBuf::from("/Users/ada/.gannet/hosts/the studio: PC"),
            session: SessionId("w12".into()),
            request: "r1".into(),
            allow: "allow_once".into(),
            deny: "reject".into(),
        };
        assert_eq!(answer_naming(&answers.named(&answers.allow)), Some(answers.chosen("allow_once")));
        assert_eq!(answer_naming(&answers.named(&answers.deny)), Some(answers.chosen("reject")));
        assert_eq!(answer_naming("session:w12:/Users/ada/.gannet"), None);
    }

    #[test]
    fn a_session_is_news_when_it_comes_to_need_the_person_or_a_turn_ends_well() {
        assert_eq!(news(SessionState::Running, SessionState::Waiting), Some(News::NeedsYou));
        assert_eq!(news(SessionState::Running, SessionState::Done), Some(News::Done));
        assert_eq!(news(SessionState::Waiting, SessionState::Done), Some(News::Done));
        assert_eq!(news(SessionState::Running, SessionState::Stopped), None);
        assert_eq!(news(SessionState::Waiting, SessionState::Running), None);
        assert_eq!(news(SessionState::Done, SessionState::Running), None);
        assert_eq!(news(SessionState::Done, SessionState::Done), None);
    }

    #[test]
    fn a_session_is_news_again_when_the_ci_of_what_it_pushed_fails() {
        let stands = |state: SessionState, ci_failed: bool| Stands { state, ci_failed, pr_offer: false };
        let done = stands(SessionState::Done, false);
        assert_eq!(heard(done, stands(SessionState::Done, true)), Some(News::CiFailed));
        assert_eq!(heard(stands(SessionState::Done, true), stands(SessionState::Done, true)), None);
        assert_eq!(heard(stands(SessionState::Running, false), stands(SessionState::Done, true)), Some(News::Done));
        assert_eq!(heard(done, done), None);
    }

    #[test]
    fn a_notice_is_headed_by_its_session_and_says_in_one_short_line_how_it_stands() {
        let said = "Everything you asked for this session is built and tested, except Codex screenshots, \
            which still don't show (details below). Nothing is committed.";
        assert_eq!(glance(said), "Everything you asked for this session is built and tested\u{2026}");
        assert_eq!(glance("Fixed the   flaky test."), "Fixed the flaky test.");
        let unbroken = "word ".repeat(30);
        assert!(glance(&unbroken).chars().count() <= GLANCE + 1);
        let session = SessionSummary {
            id: SessionId("w1".into()),
            title: "Logo roundness and hover buttons".into(),
            asked: None,
            projects: Vec::new(),
            state: SessionState::Done,
            says: said.into(),
            updated_ms: 0,
            settled: false,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: String::new(),
            since_ms: 0,
            turns: 1,
            archived: false,
            created_ms: 0,
            tasks: Vec::new(),
            ci: None,
            forks: false,
            worktree_branch: None,
            claims: Vec::new(),
            links: Vec::new(),
            pr_watch: None,
        };
        let done = notice(News::Done, &session, "w1".into());
        assert_eq!(done.title, "Logo roundness and hover buttons");
        assert_eq!(done.body, "Done \u{00b7} Everything you asked for this session is built and tested\u{2026}");
        let waiting = SessionSummary { says: "Waiting for you. It wants to install a package.".into(), ..session };
        assert_eq!(
            notice(News::NeedsYou, &waiting, "w1".into()).body,
            "Needs you \u{00b7} It wants to install a package."
        );
    }

    #[test]
    fn a_computer_asking_is_named_by_its_hosts_folder_and_not_taken_for_a_session() {
        let home = PathBuf::from("/Users/ada/.gannet/hosts/the studio: Mac");
        let id = asking_named(&home);
        assert_eq!(asking_naming(&id), Some(home));
        assert_eq!(naming(&id), None);
        assert_eq!(asking_naming("session:w12:/Users/ada/.gannet"), None);
    }

    #[test]
    fn a_notification_names_its_session_and_its_hosts_folder() {
        let home = "/Users/ada/.gannet/hosts/the studio: PC";
        assert_eq!(naming(&format!("session:w12:{home}")), Some((PathBuf::from(home), SessionId("w12".into()))));
        assert_eq!(naming("something else"), None);
    }
}
