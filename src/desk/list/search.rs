//! Searching the sessions of every computer, by what they are called and by what was said in them,
//! and finding words in the conversation that is open.

use std::time::Duration;

use icebow_proto::{SessionId, SessionSummary};
use nsh_core::prelude::*;

use super::order::SessionKey;
use crate::{
    desk::{Desk, Listed},
    host::Host,
};

/// How long typing rests before the computers are asked.
const RESTS: Duration = Duration::from_millis(250);

/// What is searched for.
#[derive(Clone, Copy)]
pub(in crate::desk) struct Searching {
    /// In the list, while its field is open.
    pub(in crate::desk) listed: Signal<Option<String>>,
    /// In one conversation, while its own field is open.
    within: Signal<Option<(SessionKey, String)>>,
    /// How often its field was asked for, as it takes the keyboard each time.
    asked: Signal<u64>,
}

impl Searching {
    pub(in crate::desk) fn new() -> Self {
        Self { listed: signal(None), within: signal(None), asked: signal(0) }
    }
}

pub(in crate::desk) fn search_words(typed: &str) -> Vec<String> {
    typed.split_whitespace().map(str::to_lowercase).collect()
}

pub(in crate::desk) fn found_in(title: &str, about: &str, words: &[String]) -> Option<u8> {
    let (title, about) = (title.to_lowercase(), about.to_lowercase());
    let titled = words.iter().all(|word| title.contains(word));
    let found = titled || words.iter().all(|word| title.contains(word) || about.contains(word));
    found.then_some(if titled { 0 } else { 1 })
}

pub(in crate::desk) fn about(session: &SessionSummary) -> String {
    let plugin = icebow_proto::session_plugin_origin(session)
        .map(|id| format!("{id}\n{}", icebow_proto::plugin_short_name(id)))
        .unwrap_or_default();
    let schedule = if session.is_scheduled() {
        let title = session.schedule.as_ref().map_or("", |s| s.title.as_str());
        format!("scheduled\nschedule\n{}\n{title}", crate::i18n::tr_string("app.session_row.scheduled"))
    } else {
        String::new()
    };
    format!("{}\n{}\n{}\n{plugin}\n{schedule}", session.id.0, session.projects.join("\n"), session.says)
}

impl Desk {
    /// The sessions the search finds, those called so first and those where it was only said last;
    /// `None` while nothing is searched for.
    pub(crate) fn found(&self) -> Option<Vec<Listed>> {
        let words = self.searching.listed.with(|typed| typed.as_deref().map(search_words))?;
        if words.is_empty() {
            return None;
        }
        let rank = |listed: &Listed| {
            found_in(listed.session.clean_title(), &about(&listed.session), &words)
                .or_else(|| listed.host.said_in(&listed.session.id).is_some().then_some(2))
        };
        let mut found: Vec<(u8, Listed)> =
            self.sessions().into_iter().filter_map(|listed| Some((rank(&listed)?, listed))).collect();
        found.sort_by_key(|(rank, _)| *rank);
        Some(found.into_iter().map(|(_, listed)| listed).collect())
    }

    /// Asks every computer where what is searched for was said, once typing rests, while it is the
    /// sessions that are searched.
    pub(crate) fn ask_where_it_was_said(self, sessions: impl Fn() -> bool + 'static) {
        let latest = stored(0_u64);
        effect(move || {
            let typed = self.searching.listed.get().filter(|_| sessions());
            let query = typed.map(|typed| typed.trim().to_owned()).filter(|typed| !typed.is_empty());
            let hosts = self.hosts();
            let turn = latest.with(|latest| {
                *latest += 1;
                *latest
            });
            untracked(|| {
                let Some(query) = query else {
                    hosts.iter().for_each(Host::forget_what_was_said);
                    return;
                };
                drop(spawn(async move {
                    timer(RESTS).await;
                    if latest.try_with(|latest| *latest == turn).unwrap_or(false) {
                        hosts.iter().for_each(|host| host.ask_where_it_was_said(&query));
                    }
                }));
            });
        });
    }

    /// What is looked for in the conversation of `session`, while its field is open.
    pub(crate) fn finding(&self, host: &Host, session: &SessionId) -> Option<String> {
        self.searching.within.with(|within| {
            let ((home, id), words) = within.as_ref()?;
            (id == session && home == host.place().home()).then(|| words.clone())
        })
    }

    /// Looks for `words` in the conversation of `session`, or stops looking for `None`.
    pub(crate) fn find(&self, host: &Host, session: &SessionId, words: Option<String>) {
        let key = (host.place().home().clone(), session.clone());
        self.searching.within.set(words.map(|words| (key, words)));
    }

    /// Shows the field that finds words in the conversation of `session`, with what it had, and has
    /// it take the keyboard.
    pub(crate) fn show_find(&self, host: &Host, session: &SessionId) {
        let words = untracked(|| self.finding(host, session)).unwrap_or_default();
        self.find(host, session, Some(words));
        self.searching.asked.update(|asked| *asked += 1);
    }

    /// Follows each time that field is asked for.
    pub(crate) fn find_asked(&self) -> u64 {
        self.searching.asked.get()
    }

    /// Opens `session` from the list. One found by what was said in it opens where that was said.
    pub(crate) fn open_listed(&self, host: &Host, session: &SessionId) {
        let words = untracked(|| {
            let typed = self.searching.listed.get()?;
            host.said_in(session).map(|_| typed.trim().to_owned())
        });
        self.open_on(host, session);
        if words.is_some() {
            self.find(host, session, words);
        }
    }
}
