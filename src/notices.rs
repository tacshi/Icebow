use std::{collections::HashMap, path::PathBuf};

use nsh_core::{
    notifications::{Notification, NotificationPermission},
    platform::Lifecycle,
    prelude::*,
};
use tern_proto::{SessionId, SessionState, SessionSummary};

use crate::desk::{Desk, Listed};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum News {
    NeedsYou,
    Done,
}

fn news(before: SessionState, now: SessionState) -> Option<News> {
    match (before, now) {
        (SessionState::Running, SessionState::Waiting) => Some(News::NeedsYou),
        (SessionState::Running | SessionState::Waiting, SessionState::Done) => Some(News::Done),
        _ => None,
    }
}

fn notice(news: News, session: &SessionSummary, id: String) -> Notification {
    let title = match news {
        News::NeedsYou => "Needs you",
        News::Done => "Done",
    };
    Notification::new(id, title, format!("{}\n{}", session.title, session.says))
}

fn named(listed: &Listed) -> String {
    let (home, session) = listed.key();
    format!("session:{}:{}", session.0, home.display())
}

fn naming(id: &str) -> Option<(PathBuf, SessionId)> {
    let (session, home) = id.strip_prefix("session:")?.split_once(':')?;
    Some((PathBuf::from(home), SessionId(session.to_owned())))
}

pub(crate) fn watch(desk: Desk) {
    let seen = stored(HashMap::<(PathBuf, SessionId), SessionState>::new());
    let missed = stored(0_u32);
    effect(move || {
        let sessions = desk.sessions();
        let away = lifecycle() != Lifecycle::Active;
        let heard: Vec<(News, &Listed)> = seen.with(|seen| {
            sessions
                .iter()
                .filter_map(|listed| {
                    let before = seen.insert(listed.key(), listed.session.state)?;
                    Some((news(before, listed.session.state)?, listed))
                })
                .collect()
        });
        if !away {
            missed.replace(0);
        }
        for (news, listed) in heard.into_iter().filter(|_| away) {
            if news == News::Done {
                missed.with(|missed| *missed += 1);
            }
            let notice = notice(news, &listed.session, named(listed));
            spawn(async move {
                if notification_permission().await == NotificationPermission::Default {
                    request_notification_permission().await;
                }
                show_notification(notice).await;
            });
        }
        let needing = sessions.iter().filter(|listed| listed.session.state == SessionState::Waiting).count() as u32;
        set_badge(needing + missed.get());
    });
    spawn(async move {
        loop {
            let pressed = next_notification_press().await;
            if let Some((home, session)) = naming(&pressed) {
                desk.open(&home, &session);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_notification_names_its_session_and_its_hosts_folder() {
        let home = "/Users/ada/.tern/hosts/the studio: PC";
        assert_eq!(naming(&format!("session:w12:{home}")), Some((PathBuf::from(home), SessionId("w12".into()))));
        assert_eq!(naming("something else"), None);
    }
}
