//! What the person is told while Tern is not in front, as T3 Code tells it: a notification
//! when a Work comes to need them or is done, and on the app's icon how many Works want them.
//! Pressing a notification opens its Work.

use std::{collections::HashMap, path::PathBuf};

use nsh_core::{
    notifications::{Notification, NotificationPermission},
    platform::Lifecycle,
    prelude::*,
};
use tern_proto::{WorkId, WorkState, WorkSummary};

use crate::desk::{Desk, Listed};

/// What changed in a Work that is worth a notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum News {
    /// It came to wait for the person.
    NeedsYou,
    /// A turn of it ended well.
    Done,
}

/// What a Work that was `before` and is `now` gives the person to hear of, if anything.
fn news(before: WorkState, now: WorkState) -> Option<News> {
    match (before, now) {
        (WorkState::Running, WorkState::Waiting) => Some(News::NeedsYou),
        (WorkState::Running | WorkState::Waiting, WorkState::Done) => Some(News::Done),
        _ => None,
    }
}

/// The notification for `news` of `work`: its title says what happened, and its body the
/// Work's request and its one sentence.
fn notice(news: News, work: &WorkSummary, id: String) -> Notification {
    let title = match news {
        News::NeedsYou => "Needs you",
        News::Done => "Done",
    };
    Notification::new(id, title, format!("{}\n{}", work.title, work.says))
}

/// What a notification is known by: the Work's id and its host's folder, to open it by.
fn named(listed: &Listed) -> String {
    let (home, work) = listed.key();
    format!("work:{}:{}", work.0, home.display())
}

/// The Work a notification names: its host's folder and its id.
fn naming(id: &str) -> Option<(PathBuf, WorkId)> {
    let (work, home) = id.strip_prefix("work:")?.split_once(':')?;
    Some((PathBuf::from(home), WorkId(work.to_owned())))
}

/// Tells the person, for as long as the app runs, what the Works on `desk` want of them while
/// it is not in front, and opens the Work of a notification they press.
pub(crate) fn watch(desk: Desk) {
    // Each Work as it was last seen: a Work seen for the first time is no news.
    let seen = stored(HashMap::<(PathBuf, WorkId), WorkState>::new());
    // Works that ended while the app was not in front: on its icon until it is.
    let missed = stored(0_u32);
    effect(move || {
        let works = desk.works();
        let away = lifecycle() != Lifecycle::Active;
        let heard: Vec<(News, &Listed)> = seen.with(|seen| {
            works
                .iter()
                .filter_map(|listed| {
                    let before = seen.insert(listed.key(), listed.work.state)?;
                    Some((news(before, listed.work.state)?, listed))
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
            let notice = notice(news, &listed.work, named(listed));
            spawn(async move {
                if notification_permission().await == NotificationPermission::Default {
                    request_notification_permission().await;
                }
                show_notification(notice).await;
            });
        }
        let needing = works.iter().filter(|listed| listed.work.state == WorkState::Waiting).count() as u32;
        set_badge(needing + missed.get());
    });
    spawn(async move {
        loop {
            let pressed = next_notification_press().await;
            if let Some((home, work)) = naming(&pressed) {
                desk.open(&home, &work);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_work_is_news_when_it_comes_to_need_the_person_or_a_turn_ends_well() {
        assert_eq!(news(WorkState::Running, WorkState::Waiting), Some(News::NeedsYou));
        assert_eq!(news(WorkState::Running, WorkState::Done), Some(News::Done));
        assert_eq!(news(WorkState::Waiting, WorkState::Done), Some(News::Done));
        // Stopped by a person, answered, or started again: they know.
        assert_eq!(news(WorkState::Running, WorkState::Stopped), None);
        assert_eq!(news(WorkState::Waiting, WorkState::Running), None);
        assert_eq!(news(WorkState::Done, WorkState::Running), None);
        assert_eq!(news(WorkState::Done, WorkState::Done), None);
    }

    #[test]
    fn a_notification_names_its_work_and_its_hosts_folder() {
        let home = "/Users/ada/.tern/hosts/the studio: PC";
        assert_eq!(naming(&format!("work:w12:{home}")), Some((PathBuf::from(home), WorkId("w12".into()))));
        assert_eq!(naming("something else"), None);
    }
}
