//! A team's board: what is posted there, and waking members with what they have not read.
//!
//! A post stays unread until it was delivered, so one that could not be is delivered later: when
//! the member can take it, after a while, or with the next post that wakes it.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use anyhow::{Result, bail};
use icebow_proto::{BoardPost, Call, HostId, Item, SessionId, SessionState, SessionSummary, TurnReport};

use super::super::super::Sessions;
use crate::{
    host::shared::{Change, Settings},
    store::{TeamMut, TeamOp},
};

const PEER_WAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// When a wake that did not work is tried again.
pub(super) const TRIES_AGAIN: [Duration; 4] =
    [Duration::from_secs(5), Duration::from_secs(30), Duration::from_secs(120), Duration::from_secs(600)];

/// A member of the team of `root` to wake: on this computer, or on the paired one it runs on.
#[derive(Debug, Clone)]
pub(super) struct Sleeper {
    pub root: SessionId,
    pub session: SessionId,
    pub host: Option<HostId>,
}

#[derive(Default)]
pub(in crate::host::sessions) struct Wakes {
    /// Members whose last wake did not work.
    owed: Mutex<HashMap<SessionId, Owed>>,
}

struct Owed {
    sleeper: Sleeper,
    /// It is tried again after a while.
    retried: bool,
}

impl Wakes {
    fn owed(&self) -> MutexGuard<'_, HashMap<SessionId, Owed>> {
        self.owed.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// What a member that has not read `posts` is told of them, and from whom.
fn update_of(posts: &[BoardPost]) -> (String, String) {
    let mut authors: Vec<String> = Vec::new();
    let mut text = "[Team Board Update]".to_owned();
    for post in posts {
        let author = author_of(post, "You");
        if !authors.contains(&author) {
            authors.push(author);
        }
        text.push_str(&format!("\n\n#{} {}:\n{}", post.seq, author_of(post, "You (user)"), post.body.trim()));
    }
    (text, format!("Team Board ({})", authors.join(", ")))
}

fn author_of(post: &BoardPost, person: &str) -> String {
    match post.author.as_str() {
        "user" => person.to_owned(),
        "system" => "System".to_owned(),
        other => {
            let title = post.author_title.trim();
            if title.is_empty() || title == other { format!("@{other}") } else { format!("@{other} ({title})") }
        }
    }
}

impl Sessions {
    /// Posts on the board of `root`, and shows it. It wakes nobody.
    pub(super) fn post_to_board(
        &self,
        root: &SessionId,
        author: &str,
        author_title: &str,
        body: &str,
    ) -> Result<BoardPost> {
        let posted = self.store().team_mutate(TeamOp::AppendPost { root, author, author_title, body })?;
        let TeamMut::Posted(post) = posted else { bail!("unexpected board post outcome") };
        self.shared.tell(Change::BoardPost { root: root.clone(), post: post.clone() });
        Ok(post)
    }

    /// Wakes `sleepers` with what they have not read. Unless the person asked for it, waking any is
    /// one of the automatic wakes the team has until the person says something. Gives those woken,
    /// or nothing once the team had its automatic wakes.
    pub(super) async fn wake_members(
        self: &Arc<Self>,
        root: &SessionId,
        sleepers: Vec<Sleeper>,
        by_person: bool,
    ) -> Result<Option<Vec<String>>> {
        self.wake_with(root, sleepers, by_person, None).await
    }

    async fn wake_with(
        self: &Arc<Self>,
        root: &SessionId,
        sleepers: Vec<Sleeper>,
        by_person: bool,
        news: Option<(&TurnReport, &BoardPost)>,
    ) -> Result<Option<Vec<String>>> {
        let mut woken = Vec::new();
        if sleepers.is_empty() {
            return Ok(Some(woken));
        }
        // Counted first, so that wakes at the same time cannot pass the limit together.
        if !by_person && !self.count_wake(root)? {
            let mut owed = self.wakes.owed();
            for sleeper in &sleepers {
                owed.remove(&sleeper.session);
            }
            return Ok(None);
        }
        for sleeper in sleepers {
            match self.hand_unread(&sleeper, news, false).await {
                Ok(true) => woken.push(sleeper.session.0),
                Ok(false) => {}
                Err(why) => {
                    crate::host_log!("team board wake for {} failed: {why:#}", sleeper.session.0);
                    self.owe_wake(sleeper);
                }
            }
        }
        if !by_person && woken.is_empty() {
            self.store().team_mutate(TeamOp::UncountWake(root))?;
        }
        Ok(Some(woken))
    }

    /// Takes one of the automatic wakes of the team of `root`, if it has any left.
    fn count_wake(&self, root: &SessionId) -> Result<bool> {
        let max_wakes = self.setup.team_max_wakes();
        let wakes = match self.store().team_mutate(TeamOp::CountWake(root))? {
            TeamMut::Wakes(wakes) => wakes,
            _ => 0,
        };
        if wakes == max_wakes + 1 {
            let notice = format!(
                "Automatic board wakes paused after {max_wakes} wakes without your input (adjustable in Settings). \
                 Post on the board or reply to any team session to resume."
            );
            self.post_to_board(root, "system", "System", &notice)?;
        }
        Ok(wakes <= max_wakes)
    }

    fn take_unread(&self, sleeper: &Sleeper) -> Result<Vec<BoardPost>> {
        let op = TeamOp::TakeUnread { root: &sleeper.root, member_session: &sleeper.session };
        match self.store().team_mutate(op)? {
            TeamMut::Unread(posts) => Ok(posts),
            _ => Ok(Vec::new()),
        }
    }

    /// `posts` did not reach `sleeper`: they are unread again, for its next wake to bring.
    fn give_back(&self, sleeper: &Sleeper, posts: &[BoardPost]) -> Result<()> {
        let Some(first) = posts.first() else { return Ok(()) };
        let op = TeamOp::GiveBack { root: &sleeper.root, member_session: &sleeper.session, seq: first.seq };
        self.store().team_mutate(op).map(|_| ())
    }

    /// Delivers what `sleeper` has not read, and says whether that woke it. One that `knows` the news
    /// is not woken: what others wrote as well stays unread.
    async fn hand_unread(
        self: &Arc<Self>,
        sleeper: &Sleeper,
        news: Option<(&TurnReport, &BoardPost)>,
        knows: bool,
    ) -> Result<bool> {
        let _alone = self.board_deliveries.turn(&sleeper.session).await;
        let unread = self.take_unread(sleeper)?;
        let woken = if knows || unread.is_empty() { Ok(false) } else { self.hand_posts(sleeper, &unread, news).await };
        let knows_all = match woken {
            Ok(true) => true,
            // It knew the news already, and only that.
            Ok(false) => unread.iter().all(|post| news.is_some_and(|(_, logged)| post.seq == logged.seq)),
            Err(_) => false,
        };
        if knows_all {
            self.wakes.owed().remove(&sleeper.session);
        } else {
            self.give_back(sleeper, &unread)?;
        }
        woken
    }

    async fn hand_posts(
        self: &Arc<Self>,
        sleeper: &Sleeper,
        posts: &[BoardPost],
        news: Option<(&TurnReport, &BoardPost)>,
    ) -> Result<bool> {
        let (text, from) = update_of(posts);
        let Some(host) = &sleeper.host else {
            return self.deliver_team_prompt(&sleeper.session, &text, Some(from)).map(|()| true);
        };
        let home = self.shared.home().to_path_buf();
        let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
        let call = Call::TeamDeliverRemote {
            session: sleeper.session.clone(),
            prompt: text,
            from: Some(from),
            report: news.map(|(report, _)| report.clone()),
        };
        let answer = crate::vouch::ask_timeout(&home, host, own_name, call, PEER_WAKE_TIMEOUT).await?;
        Ok(answer["told"] != true)
    }

    /// Logs the turn of `report` on the board as `body`, and tells `parent` unless it has the
    /// result already: the member `told` it, or an errand it waits for does.
    pub(super) async fn post_report(
        self: &Arc<Self>,
        parent: Sleeper,
        author_title: &str,
        body: &str,
        report: TurnReport,
        told: bool,
    ) -> Result<()> {
        let root = parent.root.clone();
        let post = self.post_to_board(&root, &report.session.0, author_title, body)?;
        if told || (parent.host.is_none() && self.was_given(&parent.session, &report).await) {
            return self.hand_unread(&parent, Some((&report, &post)), true).await.map(|_| ());
        }
        self.wake_with(&root, vec![parent], false, Some((&report, &post))).await.map(|_| ())
    }

    async fn was_given(&self, session: &SessionId, report: &TurnReport) -> bool {
        let works = self.summary(session).ok().flatten().is_some_and(|known| known.state == SessionState::Running);
        self.returns.gave(session, report, works).await
    }

    /// Whether a session here can take a wake that did not work before. One the person stopped is
    /// left alone.
    fn can_wake(&self, session: &SessionId) -> bool {
        self.steering(session).is_some()
            || self.summary(session).ok().flatten().is_some_and(|known| known.state == SessionState::Done)
    }

    fn owe_wake(self: &Arc<Self>, sleeper: Sleeper) {
        {
            let mut owed = self.wakes.owed();
            let kept = owed
                .entry(sleeper.session.clone())
                .or_insert_with(|| Owed { sleeper: sleeper.clone(), retried: false });
            if std::mem::replace(&mut kept.retried, true) {
                return;
            }
        }
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            for wait in TRIES_AGAIN {
                tokio::time::sleep(wait).await;
                let Some(this) = weak.upgrade() else { return };
                if !this.wakes.owed().contains_key(&sleeper.session) {
                    return;
                }
                if sleeper.host.is_none() && !this.can_wake(&sleeper.session) {
                    continue;
                }
                this.wake_again(&sleeper).await;
            }
            let Some(this) = weak.upgrade() else { return };
            let mut owed = this.wakes.owed();
            // One here is still woken once it can take it: only that is seen, not another computer.
            if sleeper.host.is_some() {
                owed.remove(&sleeper.session);
            } else if let Some(kept) = owed.get_mut(&sleeper.session) {
                kept.retried = false;
            }
        });
    }

    async fn wake_again(self: &Arc<Self>, sleeper: &Sleeper) {
        if let Err(why) = self.wake_members(&sleeper.root, vec![sleeper.clone()], false).await {
            crate::host_log!("team board wake for {} failed again: {why:#}", sleeper.session.0);
        }
    }

    /// Delivers what a session here is owed once it can take it: it may have waited on the person.
    pub(super) fn wake_if_owed(self: &Arc<Self>, summary: &SessionSummary) {
        let owed = self.wakes.owed().get(&summary.id).map(|owed| owed.sleeper.clone());
        let Some(sleeper) = owed.filter(|sleeper| sleeper.host.is_none()) else { return };
        if !self.can_wake(&summary.id) {
            return;
        }
        let this = self.clone();
        tokio::spawn(async move { this.wake_again(&sleeper).await });
    }

    /// Wakes a session here for the computer its team's board is on, unless it was given what
    /// `report` tells: then this says false.
    pub(super) async fn wake_for_peer(
        self: &Arc<Self>,
        session: &SessionId,
        update: &str,
        from: Option<String>,
        report: Option<&TurnReport>,
    ) -> Result<bool> {
        if let Some(report) = report
            && self.was_given(session, report).await
        {
            return Ok(false);
        }
        self.deliver_team_prompt(session, update, from.or_else(|| Some("Team Board".to_owned())))?;
        Ok(true)
    }

    /// Passes `prompt` to `target`: into the turn it works on, or as a new one. An error means that
    /// it has not got it; once it is in its timeline, what goes wrong ends that turn instead.
    fn deliver_team_prompt(self: &Arc<Self>, target: &SessionId, prompt: &str, from: Option<String>) -> Result<()> {
        let said = Item::Said { delivery: None, text: prompt.to_owned(), about: Vec::new(), from, files: Vec::new() };
        if let Some(turn) = self.steering(target) {
            let steered = self.live().get(target).is_some_and(|live| {
                live.asks.send(crate::agent::Ask::Steer { turn, text: prompt.to_owned(), files: Vec::new() }).is_ok()
            });
            if steered {
                let kept = self.store().append_any(target, &said);
                match kept {
                    Ok(Some((timed, event))) => {
                        self.tell(Change::Item { session: target.clone(), timed });
                        self.tell(Change::Shell(event));
                    }
                    Ok(None) => {}
                    Err(why) => crate::host_log!("a board update to {} was not kept: {why:#}", target.0),
                }
                return Ok(());
            }
        }
        let of = self.again(target, said, 0, None, false)?;
        let handed = self
            .turn_ask(target, prompt, Vec::new(), Some(of), None, None)
            .and_then(|(turn, ask)| self.hand(target, turn, ask, None));
        if let Err(why) = handed {
            self.asking.end(target, SessionState::Stopped, &why.to_string())?;
        }
        Ok(())
    }
}
