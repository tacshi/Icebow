//! The list as it is read and stepped through: what the computers listed, grouped by what each pull
//! request or issue waits for.

use icebow_proto::{GitHubKind, IssueSummary, PullSummary, SessionId};
use nsh_core::prelude::*;

use super::{
    repos::{Listing, Picked, Rest, Row, Rows, Source, listing, which_one},
    sessions::{at_it, auto_merging},
    standing::{AtIt, Flag, Group, issue_tone, pr_glyph_tone},
};
use crate::{
    desk::Desk,
    host::{ForgeAct, Host},
    ui::{GitHubTone, Icon},
};

/// One pull request or issue of the list.
#[derive(Clone, PartialEq)]
pub(super) struct Entry {
    /// Where it is, which an older host does not tell: it cannot be picked then.
    pub(super) at: Option<Picked>,
    pub(super) kind: GitHubKind,
    pub(super) number: u64,
    pub(super) title: SharedString,
    /// Its repository where several are listed, its number, and who opened it.
    pub(super) of: SharedString,
    pub(super) look: (Icon, GitHubTone),
    pub(super) updated_ms: u64,
    pub(super) group: Group,
    pub(super) flag: Option<Flag>,
}

/// Which one an entry is, however it stands.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct EntryId {
    repo: SharedString,
    kind: GitHubKind,
    number: u64,
}

impl Entry {
    pub(super) fn id(&self) -> EntryId {
        let repo = self.at.as_ref().map_or_else(|| self.of.clone(), |at| at.source.repo.clone());
        EntryId { repo, kind: self.kind, number: self.number }
    }

    pub(super) fn doing(&self) -> bool {
        matches!(self.flag, Some(Flag::Doing(_)))
    }

    fn place(&self) -> Place {
        Place { group: self.group, leaves: self.flag == Some(Flag::Doing(ForgeAct::Merge)) || self.at.is_none() }
    }
}

/// How far the list asked for has come.
#[derive(Clone, PartialEq)]
pub(super) enum Queue {
    Loading,
    /// No computer listed anything, and why.
    Failed(String),
    /// What came so far, group by group.
    Listed(Vec<Entry>, Rest),
}

impl Queue {
    /// What is listed of `kind` in the repository `only`, or in all of them, that `narrow` is found in.
    pub(super) fn of(desk: Desk, kind: GitHubKind, only: Option<&Source>, narrow: &str) -> Self {
        let (rows, rest) = match listing(desk, kind, only) {
            Listing::Loading => return Self::Loading,
            Listing::Failed(why) => return Self::Failed(why),
            Listing::Listed(rows, rest) => (rows, rest),
        };
        let several = only.is_none();
        let mut entries: Vec<Entry> = match rows {
            Rows::Pulls(rows) => {
                rows.into_iter().filter(|row| finds(narrow, row, several)).map(|row| pull(row, several)).collect()
            }
            Rows::Issues(rows) => {
                rows.into_iter().filter(|row| finds(narrow, row, several)).map(|row| issue(row, several)).collect()
            }
        };
        // Stable: each group keeps the newest first.
        entries.sort_by_key(|entry| entry.group);
        Self::Listed(entries, rest)
    }

    /// What can be seen of it, the closed ones only `with_closed`.
    pub(super) fn seen(self, with_closed: bool) -> Vec<Entry> {
        match self {
            Self::Listed(mut entries, _) => {
                entries.retain(|entry| with_closed || entry.group != Group::Closed);
                entries
            }
            Self::Loading | Self::Failed(_) => Vec::new(),
        }
    }
}

/// The words of a row a person looks for it by.
trait Worded {
    fn title(&self) -> &str;
    fn number(&self) -> u64;
    fn author(&self) -> &str;
    fn branch(&self) -> &str;
}

impl Worded for PullSummary {
    fn title(&self) -> &str {
        &self.title
    }
    fn number(&self) -> u64 {
        self.number
    }
    fn author(&self) -> &str {
        &self.author
    }
    fn branch(&self) -> &str {
        &self.head_branch
    }
}

impl Worded for IssueSummary {
    fn title(&self) -> &str {
        &self.title
    }
    fn number(&self) -> u64 {
        self.number
    }
    fn author(&self) -> &str {
        &self.author
    }
    fn branch(&self) -> &str {
        ""
    }
}

fn finds<T: Worded>(narrow: &str, row: &Row<T>, several: bool) -> bool {
    let narrow = narrow.trim().to_lowercase();
    narrow.is_empty()
        || format!("{} {} {}", row.item.title(), of(row, several), row.item.branch()).to_lowercase().contains(&narrow)
}

/// `Icebow #12 · @ada`, the repository only where `several` are listed.
fn of<T: Worded>(row: &Row<T>, several: bool) -> String {
    let source = row.source.as_ref().filter(|_| several);
    let project = source.map(|source| source.name()).unwrap_or_default();
    which_one(&project, row.item.number(), row.item.author())
}

/// What is under way on the one `at` names, which its row says before anything else.
fn doing(at: Option<&Picked>) -> Option<Flag> {
    at.and_then(|at| at.source.host.forge_act(&at.item())).map(Flag::Doing)
}

/// Whether a session linked to a listed one is at it now.
fn at_it_now(host: Option<Host>, linked: &[SessionId]) -> Option<AtIt> {
    host?.with_sessions(|all| at_it(all, linked).map(|(_, asks)| if asks { AtIt::Asks } else { AtIt::Works }))
}

fn pull(row: Row<PullSummary>, several: bool) -> Entry {
    let of = of(&row, several).into();
    let Row { source, item } = row;
    let host = source.as_ref().map(|source| source.host);
    let at = source.map(|source| Picked { source, kind: GitHubKind::PullRequest, number: item.number });
    let merges_itself = host.is_some_and(|host| host.with_sessions(|all| auto_merging(all, &item).agreed.is_some()));
    let flag = || Flag::of_pull(&item, at_it_now(host, &item.linked_sessions), merges_itself);
    Entry {
        flag: doing(at.as_ref()).or_else(flag),
        kind: GitHubKind::PullRequest,
        number: item.number,
        look: pr_glyph_tone(&item.state, item.draft),
        updated_ms: item.updated_ms,
        group: Group::of_pull(&item),
        title: item.title.into(),
        of,
        at,
    }
}

fn issue(row: Row<IssueSummary>, several: bool) -> Entry {
    let of = of(&row, several).into();
    let Row { source, item } = row;
    let host = source.as_ref().map(|source| source.host);
    let at = source.map(|source| Picked { source, kind: GitHubKind::Issue, number: item.number });
    let flag = || Flag::of_issue(&item, at_it_now(host, &item.linked_sessions));
    Entry {
        flag: doing(at.as_ref()).or_else(flag),
        kind: GitHubKind::Issue,
        number: item.number,
        look: (Icon::Issue, issue_tone(&item.state)),
        updated_ms: item.updated_ms,
        group: Group::of_issue(&item),
        title: item.title.into(),
        of,
        at,
    }
}

/// Where an entry is among those listed.
#[derive(Clone, Copy)]
struct Place {
    group: Group,
    /// It is on its way out, being merged, or cannot be picked at all.
    leaves: bool,
}

/// The one `by` steps from the one `picked`, or the first when that one is not listed.
pub(super) fn beside(entries: &[Entry], picked: Option<&Picked>, by: isize) -> Option<Picked> {
    let at = picked.and_then(|picked| position(entries, picked));
    let next = match at {
        Some(at) => at.checked_add_signed(by)?,
        None => 0,
    };
    entries.get(next)?.at.clone()
}

/// Where to go on once the one `picked` is being merged: the next of its group, so that ready ones
/// are merged one after another.
pub(super) fn after(entries: &[Entry], picked: &Picked) -> Option<Picked> {
    let places: Vec<Place> = entries.iter().map(Entry::place).collect();
    let next = next_of(&places, position(entries, picked)?)?;
    entries[next].at.clone()
}

fn position(entries: &[Entry], picked: &Picked) -> Option<usize> {
    entries.iter().position(|entry| entry.at.as_ref().is_some_and(|at| at.is(picked)))
}

fn next_of(places: &[Place], at: usize) -> Option<usize> {
    let free = |&i: &usize| i != at && !places[i].leaves && places[i].group != Group::Closed;
    let alike = |i: &usize| free(i) && places[*i].group == places[at].group;
    let below = at + 1..places.len();
    below
        .clone()
        .find(alike)
        .or_else(|| (0..at).find(alike))
        .or_else(|| below.clone().find(free))
        .or_else(|| (0..at).rev().find(free))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_merge_goes_on_to_the_next_of_its_group_then_to_the_nearest_left() {
        let is = |group| Place { group, leaves: false };
        let merging = Place { group: Group::Ready, leaves: true };
        let (ready, review, closed) = (is(Group::Ready), is(Group::Review), is(Group::Closed));

        assert_eq!(next_of(&[ready, ready, ready, review], 0), Some(1));
        assert_eq!(next_of(&[ready, ready, ready, review], 2), Some(0), "one passed over comes before other groups");
        assert_eq!(next_of(&[ready, merging, ready, review], 0), Some(2), "one being merged is on its way out");
        assert_eq!(next_of(&[merging, ready, review, closed], 1), Some(2));
        assert_eq!(next_of(&[review, merging, closed], 1), Some(0), "nothing is left to do on a closed one");
        assert_eq!(next_of(&[ready, closed], 0), None);
        assert_eq!(next_of(&[ready], 0), None);
    }
}
