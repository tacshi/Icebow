//! The teams an app heard of. A team comes anew whenever something about it changes, without its
//! posts: those come one by one, and the app reads the ones it lacks once it shows the team.

use std::{collections::HashMap, time::Duration};

use icebow_proto::{BoardPost, Call, MAX_BOARD_SNAPSHOT_POSTS, SessionId, TeamSnapshot};

/// How long after a read that failed the next one is, before the app gives up.
const READS_AGAIN: [Duration; 3] = [Duration::from_secs(2), Duration::from_secs(10), Duration::from_secs(30)];

/// Each team by its lead.
#[derive(Clone, Default, PartialEq)]
pub(in crate::host) struct Teams {
    kept: HashMap<SessionId, Kept>,
    /// How often the host was connected.
    connections: u64,
}

/// What the app knows of a team, and how reading it goes.
#[derive(Clone, Default, PartialEq)]
struct Kept {
    /// The team, with an unbroken run of the newest posts on its board that the app read.
    team: Option<TeamSnapshot>,
    /// The host told of it on this connection. It does not tell what changed while there was none.
    current: bool,
    /// How many reads failed since one brought something.
    failed: usize,
    /// It is not to be read for now, as that just failed.
    held: bool,
}

impl Kept {
    /// Since which post to read it, or whole, if it is to be read at all.
    fn missing(&self) -> Option<Option<u64>> {
        let Some(team) = &self.team else { return Some(None) };
        let (last, newest) = (last_post(team), team.newest_post);
        if self.current && last == newest {
            return None;
        }
        Some((last > 0 && newest - last <= MAX_BOARD_SNAPSHOT_POSTS as u64).then_some(last))
    }

    fn read_well(&mut self) {
        (self.failed, self.held) = (0, false);
    }
}

impl Teams {
    pub(in crate::host) fn get(&self, root: &SessionId) -> Option<&TeamSnapshot> {
        self.kept.get(root)?.team.as_ref()
    }

    /// The host was connected: what the app has may be old, and what failed before may work now.
    pub(in crate::host) fn connected(&mut self) {
        self.connections += 1;
        for kept in self.kept.values_mut() {
            kept.current = false;
            kept.read_well();
        }
    }

    /// Takes in a team as it is now, with those of its posts that came along.
    pub(in crate::host) fn hear(&mut self, mut team: TeamSnapshot) {
        let (come, newest) = (std::mem::take(&mut team.posts), team.newest_post);
        let brings_posts = !come.is_empty();
        let kept = self.kept.entry(team.root.clone()).or_default();
        if let Some(had) = kept.team.take() {
            (team.posts, team.newest_post) = (had.posts, had.newest_post);
        }
        grow_board(&mut team, come, newest);
        (kept.team, kept.current) = (Some(team), true);
        if brings_posts || kept.missing().is_none() {
            kept.read_well();
        }
    }

    /// Takes in a new post of a team it knows. One that comes after some it missed is read with them.
    pub(in crate::host) fn hear_post(&mut self, root: &SessionId, post: BoardPost) {
        let Some(team) = self.kept.get_mut(root).and_then(|kept| kept.team.as_mut()) else { return };
        team.updated_ms = team.updated_ms.max(post.at_ms);
        let newest = post.seq;
        let come = if newest == last_post(team) + 1 { vec![post] } else { Vec::new() };
        grow_board(team, come, newest);
    }

    /// What to ask for the team led by `root`, or for the posts that came after those the app has,
    /// and on which connection: nothing when it has them all, or after a read that failed. An answer
    /// that brings only some makes it another question, and so does another connection.
    pub(in crate::host) fn missing(&self, root: &SessionId) -> Option<(Call, u64)> {
        let since_post = match self.kept.get(root) {
            Some(kept) if kept.held => return None,
            Some(kept) => kept.missing()?,
            None => None,
        };
        Some((Call::TeamRead { session: root.clone(), since_post }, self.connections))
    }

    /// The host did not give what is missing of the team led by `root`. Says when to `retry` it,
    /// unless it failed often enough to give up.
    pub(in crate::host) fn fail(&mut self, root: &SessionId) -> Option<Duration> {
        let kept = self.kept.entry(root.clone()).or_default();
        let wait = READS_AGAIN.get(kept.failed).copied();
        (kept.failed, kept.held) = (kept.failed + 1, true);
        wait
    }

    pub(in crate::host) fn retry(&mut self, root: &SessionId) {
        if let Some(kept) = self.kept.get_mut(root) {
            kept.held = false;
        }
    }

    /// Whether the app gave up reading the team led by `root`.
    pub(in crate::host) fn gave_up(&self, root: &SessionId) -> bool {
        self.kept.get(root).is_some_and(|kept| kept.held && kept.failed > READS_AGAIN.len())
    }

    /// Reads the team led by `root` as if that had never failed.
    pub(in crate::host) fn read_anew(&mut self, root: &SessionId) {
        if let Some(kept) = self.kept.get_mut(root) {
            kept.read_well();
        }
    }
}

/// The number of the newest post the app has of `team`, which may have newer ones.
fn last_post(team: &TeamSnapshot) -> u64 {
    team.posts.last().map_or(0, |post| post.seq)
}

/// Adds those of `come` it lacks to the posts of `team`, whose newest is now `newest`. After a gap
/// only what came is kept.
fn grow_board(team: &mut TeamSnapshot, come: Vec<BoardPost>, newest: u64) {
    let had = last_post(team);
    let come: Vec<BoardPost> = come.into_iter().filter(|post| post.seq > had).collect();
    if come.first().is_some_and(|post| post.seq != had + 1) {
        team.posts.clear();
    }
    team.posts.extend(come);
    let older = team.posts.len().saturating_sub(MAX_BOARD_SNAPSHOT_POSTS);
    team.posts.drain(..older);
    team.newest_post = team.newest_post.max(newest).max(last_post(team));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(seq: u64) -> BoardPost {
        BoardPost {
            seq,
            author: "user".into(),
            author_title: String::new(),
            mentions: Vec::new(),
            body: format!("Post {seq}"),
            at_ms: seq,
        }
    }

    /// The teams an app heard of, of which there is one.
    struct Heard(Teams, SessionId);

    impl Heard {
        fn nothing() -> Self {
            Self(Teams::default(), SessionId("w-lead".into()))
        }

        /// Hears the team with the posts `from` one `to` another.
        fn team(&mut self, from: u64, to: u64, newest_post: u64) {
            self.0.hear(TeamSnapshot {
                root: self.1.clone(),
                title: "Build search".into(),
                members: Vec::new(),
                posts: (from..=to).map(post).collect(),
                newest_post,
                tasks: Vec::new(),
                wakes_paused: false,
                updated_ms: 1,
            });
        }

        /// Hears the team as it comes when a member changes.
        fn change(&mut self, newest_post: u64) {
            self.team(1, 0, newest_post);
        }

        fn post(&mut self, seq: u64) {
            self.0.hear_post(&self.1, post(seq));
        }

        /// The first and last post it has. None is missing between.
        fn has(&self) -> (u64, u64) {
            let posts = &self.0.get(&self.1).unwrap().posts;
            assert!(posts.windows(2).all(|two| two[0].seq + 1 == two[1].seq));
            (posts.first().map_or(0, |post| post.seq), last_post(self.0.get(&self.1).unwrap()))
        }

        /// Since which post it is to read the board, if it is to.
        fn missing(&self) -> Option<Option<u64>> {
            self.0.missing(&self.1).map(|(call, _)| {
                let Call::TeamRead { since_post, .. } = call else { panic!("{call:?}") };
                since_post
            })
        }
    }

    #[test]
    fn a_board_that_was_read_stays_while_its_team_changes_and_grows_by_each_post() {
        let mut heard = Heard::nothing();
        assert_eq!(heard.missing(), Some(None));
        heard.change(3);
        heard.post(4);
        assert_eq!((heard.has(), heard.missing()), ((0, 0), Some(None)));

        heard.team(1, 4, 4);
        heard.change(4);
        heard.post(5);
        heard.post(5);
        assert_eq!((heard.has(), heard.missing()), ((1, 5), None));
    }

    #[test]
    fn only_the_posts_an_app_missed_are_read_and_asked_for_again_only_after_some_came() {
        let mut heard = Heard::nothing();
        heard.team(1, 5, 5);
        heard.post(8);
        assert_eq!((heard.has(), heard.missing()), ((1, 5), Some(Some(5))));
        heard.change(9);
        assert_eq!(heard.missing(), Some(Some(5)), "the same question, which is on its way");
        heard.team(6, 8, 8);
        assert_eq!((heard.has(), heard.missing()), ((1, 8), Some(Some(8))));
        heard.team(9, 9, 9);
        assert_eq!((heard.has(), heard.missing()), ((1, 9), None));
    }

    #[test]
    fn an_app_that_missed_more_than_it_keeps_reads_the_newest() {
        let mut heard = Heard::nothing();
        heard.team(1, 9, 9);
        heard.change(500);
        assert_eq!(heard.missing(), Some(None));
        heard.team(401, 500, 500);
        assert_eq!((heard.has(), heard.missing()), ((401, 500), None));
        heard.post(501);
        assert_eq!((heard.has(), heard.missing()), ((402, 501), None));
    }

    #[test]
    fn what_came_while_there_was_no_connection_is_read_after_the_next() {
        let mut heard = Heard::nothing();
        heard.0.connected();
        let asked = heard.0.missing(&heard.1);
        heard.0.connected();
        assert!(heard.0.missing(&heard.1) != asked, "the first may have gone with its connection");

        heard.team(1, 5, 5);
        assert_eq!(heard.missing(), None);
        heard.0.connected();
        assert_eq!((heard.has(), heard.missing()), ((1, 5), Some(Some(5))), "it shows what it has until then");
        heard.post(6);
        assert_eq!(heard.missing(), Some(Some(6)), "its members may have changed too");
        heard.change(6);
        assert_eq!((heard.has(), heard.missing()), ((1, 6), None));
    }

    #[test]
    fn a_read_that_fails_is_tried_a_few_times_and_then_only_when_asked_to() {
        let mut heard = Heard::nothing();
        heard.change(5);
        let root = heard.1.clone();
        for wait in READS_AGAIN {
            assert_eq!((heard.0.fail(&root), heard.missing(), heard.0.gave_up(&root)), (Some(wait), None, false));
            heard.change(5);
            assert_eq!(heard.missing(), None, "a change of the team does not read it early");
            heard.0.retry(&root);
            assert_eq!(heard.missing(), Some(None));
        }
        assert_eq!((heard.0.fail(&root), heard.missing(), heard.0.gave_up(&root)), (None, None, true));

        heard.0.read_anew(&root);
        assert_eq!((heard.missing(), heard.0.gave_up(&root)), (Some(None), false));
        assert_eq!(heard.0.fail(&root), Some(READS_AGAIN[0]));
        heard.team(1, 5, 5);
        heard.change(7);
        assert_eq!(heard.missing(), Some(Some(5)), "one that worked starts over");
    }

    #[test]
    fn an_older_host_sends_the_whole_board_and_no_number() {
        let mut heard = Heard::nothing();
        heard.team(1, 2, 0);
        heard.post(3);
        heard.team(1, 4, 0);
        assert_eq!((heard.has(), heard.missing()), ((1, 4), None));
    }
}
