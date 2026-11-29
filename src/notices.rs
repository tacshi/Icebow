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

fn asking_named(home: &std::path::Path) -> String {
    format!("screen:{}", home.display())
}

fn asking_naming(id: &str) -> Option<PathBuf> {
    id.strip_prefix("screen:").map(PathBuf::from)
}

fn asking_notice(name: &str, home: &std::path::Path) -> Notification {
    let says = "Its system asks to allow something. Open Tern to see its screen and answer from here.";
    Notification::new(asking_named(home), format!("{name} is asking"), says)
}

fn show(notice: Notification) {
    spawn(async move {
        if notification_permission().await == NotificationPermission::Default {
            request_notification_permission().await;
        }
        show_notification(notice).await;
    });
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
            show(notice(news, &listed.session, named(listed)));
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
                show(asking_notice(&name, &home));
            }
        }
    });
    spawn(async move {
        loop {
            let pressed = next_notification_press().await;
            if let Some((home, session)) = naming(&pressed) {
                desk.open(&home, &session);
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
    fn a_computer_asking_is_named_by_its_hosts_folder_and_not_taken_for_a_session() {
        let home = PathBuf::from("/Users/ada/.tern/hosts/the studio: Mac");
        let id = asking_named(&home);
        assert_eq!(asking_naming(&id), Some(home));
        assert_eq!(naming(&id), None);
        assert_eq!(asking_naming("session:w12:/Users/ada/.tern"), None);
    }

    #[test]
    fn a_notification_names_its_session_and_its_hosts_folder() {
        let home = "/Users/ada/.tern/hosts/the studio: PC";
        assert_eq!(naming(&format!("session:w12:{home}")), Some((PathBuf::from(home), SessionId("w12".into()))));
        assert_eq!(naming("something else"), None);
    }
}
