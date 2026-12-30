//! The repositories of every computer, as the GitHub view lists them: which computers are asked, and
//! what each one lists put together, a pull request or an issue listed by two of them shown once.

use std::collections::{BTreeMap, HashMap, HashSet};

use icebow_client::ForgeItem;
use icebow_proto::{ForgeAuthor, ForgeKind, GitHubKind, GitHubList, IssueSummary, ProjectId, PullSummary};
use nsh_core::prelude::*;

use crate::{
    desk::{Desk, MergedProject, needed, project_key},
    host::Host,
    i18n::tr_args_string,
};

/// A repository, and the computer that answers for it.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Source<H = Host> {
    pub(super) host: H,
    pub(super) project: ProjectId,
    /// The same for every copy of the repository, on whichever computer.
    pub(super) repo: SharedString,
}

impl<H> Source<H> {
    pub(super) fn same_repo(&self, other: &Self) -> bool {
        self.repo == other.repo
    }
}

impl Source {
    pub(super) fn of(host: Host, project: ProjectId) -> Self {
        let found = host.projects().into_iter().find(|(p, _)| p.id == project);
        let repo = found.map_or_else(
            || SharedString::from(format!("folder:{}:{}", host.key(), project.0)),
            |(p, _)| project_key(&host.key(), &p),
        );
        Self { host, project, repo }
    }

    /// What its project is called.
    pub(super) fn name(&self) -> SharedString {
        project_name(self.host, &self.project)
    }

    pub(super) fn merged(repo: &MergedProject) -> Self {
        Self { host: repo.host, project: repo.project.id.clone(), repo: project_key(&repo.host.key(), &repo.project) }
    }
}

/// `Icebow #12 · @ada`, without what is not known.
pub(super) fn which_one(project: &str, number: u64, author: &str) -> String {
    let mut says = format!("#{number}");
    if !project.is_empty() {
        says = format!("{project} {says}");
    }
    if !author.is_empty() {
        says.push_str(&format!(" \u{b7} @{author}"));
    }
    says
}

pub(super) fn project_name(host: Host, project: &ProjectId) -> SharedString {
    let found = host.projects().into_iter().find(|(p, _)| p.id == *project);
    found.map(|(p, _)| SharedString::from(p.name)).unwrap_or_default()
}

/// A pull request or an issue, and the repository it is in.
#[derive(Clone, PartialEq, Eq)]
pub(in crate::screens) struct Picked {
    pub(super) source: Source,
    pub(super) kind: GitHubKind,
    pub(super) number: u64,
}

impl Picked {
    pub(super) fn is(&self, other: &Self) -> bool {
        self.kind == other.kind && self.number == other.number && self.source.same_repo(&other.source)
    }

    pub(super) fn item(&self) -> ForgeItem {
        ForgeItem { project: self.source.project.clone(), kind: self.kind, number: self.number }
    }
}

/// A pull request or an issue listed, and its repository, which an older host does not tell.
#[derive(Clone, PartialEq)]
pub(super) struct Row<T, H = Host> {
    pub(super) source: Option<Source<H>>,
    pub(super) item: T,
    /// Sort timestamp held steady from when the list arrived (or when the item changed group).
    pub(super) order_ms: u64,
}

trait Item {
    fn project(&self) -> Option<&ProjectId>;
    fn repo(&self) -> &str;
    fn number(&self) -> u64;
    fn updated_ms(&self) -> u64;
    fn author(&self) -> &str;
    /// The code host it is on, as accounts are connected to it.
    fn code_host(&self) -> &str;
}

fn code_host(kind: ForgeKind, host: &str) -> &str {
    if kind.is_github() { "github.com" } else { host }
}

impl Item for PullSummary {
    fn project(&self) -> Option<&ProjectId> {
        self.project.as_ref()
    }
    fn repo(&self) -> &str {
        &self.repo
    }
    fn number(&self) -> u64 {
        self.number
    }
    fn updated_ms(&self) -> u64 {
        self.updated_ms
    }
    fn author(&self) -> &str {
        &self.author
    }
    fn code_host(&self) -> &str {
        code_host(self.forge, &self.forge_host)
    }
}

impl Item for IssueSummary {
    fn project(&self) -> Option<&ProjectId> {
        self.project.as_ref()
    }
    fn repo(&self) -> &str {
        &self.repo
    }
    fn number(&self) -> u64 {
        self.number
    }
    fn updated_ms(&self) -> u64 {
        self.updated_ms
    }
    fn author(&self) -> &str {
        &self.author
    }
    fn code_host(&self) -> &str {
        code_host(self.forge, &self.forge_host)
    }
}

#[derive(Clone, PartialEq)]
pub(super) enum Rows {
    Pulls(Vec<Row<PullSummary>>),
    Issues(Vec<Row<IssueSummary>>),
}

impl Rows {
    fn is_empty(&self) -> bool {
        match self {
            Self::Pulls(rows) => rows.is_empty(),
            Self::Issues(rows) => rows.is_empty(),
        }
    }
}

/// What is not listed, and why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Rest {
    /// What kept computers or repositories from being listed.
    pub(super) trouble: String,
    /// Some repository has more open ones than are listed of each.
    pub(super) more: bool,
}

/// How far the list asked for has come.
#[derive(Clone, PartialEq)]
pub(super) enum Listing {
    Loading,
    /// No computer listed anything, and why.
    Failed(String),
    Listed(Rows, Rest),
}

/// The computers in the order their copy of a repository is taken: the current one, then the other
/// connected ones, then those that are not.
fn by_preference(desk: Desk) -> Vec<Host> {
    let current = desk.current();
    let mut hosts: Vec<Host> = desk.hosts().into_iter().filter(Host::has_host).collect();
    hosts.sort_by_key(|host| (!host.connected(), *host != current));
    hosts
}

/// The computers to ask for every repository: only those with one that none before them has, as each
/// asks the forge again for all of its own.
pub(super) fn hosts_to_ask(desk: Desk) -> Vec<Host> {
    let held = by_preference(desk).into_iter().map(|host| {
        let github = host.github_available();
        let projects = host.projects().into_iter().filter(|(p, _)| p.can_browse_forge(github));
        (host, projects.map(|(p, _)| project_key(&host.key(), &p)).collect())
    });
    needed(held)
}

/// The computers whose list is shown.
fn asked(desk: Desk) -> Vec<Host> {
    let mut asked = by_preference(desk);
    asked.retain(|host| host.github().with(|g| g.list_request.is_some()));
    asked
}

/// Whether `item` of the `list` that `host` told is by the `author` wanted. The host knows who is
/// signed in to each code host and lists only theirs when asked to, unless it is too old, or has yet
/// to answer.
fn is_by(author: Option<&ForgeAuthor>, list: &GitHubList, host: Host, item: &impl Item) -> bool {
    match author {
        None => true,
        Some(_) if list.author.as_ref() == author => true,
        Some(ForgeAuthor::Me) => is_own(host, item),
        Some(ForgeAuthor::Login(login)) => item.author().eq_ignore_ascii_case(login),
    }
}

fn is_own(host: Host, item: &impl Item) -> bool {
    host.forge_account(item.code_host()).is_some_and(|me| item.author().eq_ignore_ascii_case(&me))
}

/// Whether `login` is a name to ask for: GitHub's command line calls each app that opened an issue only
/// `app/`.
fn is_named(login: &str) -> bool {
    !login.is_empty() && !login.ends_with('/')
}

/// Everyone else who opened something the computers list of `kind`, by name.
pub(super) fn others(desk: Desk, kind: GitHubKind) -> Vec<String> {
    fn add(found: &mut BTreeMap<String, String>, host: Host, items: &[impl Item]) {
        for item in items.iter().filter(|item| is_named(item.author()) && !is_own(host, *item)) {
            found.entry(item.author().to_lowercase()).or_insert_with(|| item.author().to_owned());
        }
    }
    let mut found = BTreeMap::new();
    for host in asked(desk) {
        host.github().with(|g| {
            let shown = g.list.as_ref().filter(|list| list.author != Some(ForgeAuthor::Me));
            for list in g.everyones_list().into_iter().chain(shown) {
                if kind == GitHubKind::Issue {
                    add(&mut found, host, &list.issues);
                } else {
                    add(&mut found, host, &list.pulls);
                }
            }
        });
    }
    found.into_values().collect()
}

/// What the computers asked have listed that `author` opened. `only` is the repository asked for, if
/// not all were.
pub(super) fn listing(desk: Desk, kind: GitHubKind, only: Option<&Source>, author: Option<&ForgeAuthor>) -> Listing {
    let asked = asked(desk);
    let several = asked.len() > 1;
    let mut loading = false;
    let mut pulls = Vec::new();
    let mut issues = Vec::new();
    let mut listed_any = false;
    let mut notes = Vec::new();
    let mut more = false;
    for host in asked {
        let (note, capped, coming, error, items) = host.github().with(|g| {
            // Why those of `author` did not come is told, though the list before them is still here.
            let answered = g.list.as_ref().filter(|list| g.list_error.is_none() || list.author.as_ref() == author);
            let note = answered.map(|list| list.note.clone());
            let capped = g.list.as_ref().is_some_and(|list| list.capped);
            let items = g.list.as_ref().map(|list| {
                if kind == GitHubKind::Issue {
                    (
                        Vec::new(),
                        list.issues
                            .iter()
                            .filter(|i| is_by(author, list, host, *i))
                            .map(|i| (i.clone(), g.order_ms(i.repo(), GitHubKind::Issue, i.number(), i.updated_ms())))
                            .collect(),
                    )
                } else {
                    (
                        list.pulls
                            .iter()
                            .filter(|p| is_by(author, list, host, *p))
                            .map(|p| {
                                (p.clone(), g.order_ms(p.repo(), GitHubKind::PullRequest, p.number(), p.updated_ms()))
                            })
                            .collect(),
                        Vec::new(),
                    )
                }
            });
            (note, capped, g.list_loading, g.list_error.clone(), items)
        });
        loading |= coming;
        let told = match note {
            Some(note) => note,
            None if coming => String::new(),
            None if several && !host.connected() => {
                notes.push(tr_args_string("sessions.link.peers_offline", &[("names", &host.computer_name())]));
                String::new()
            }
            None => error.unwrap_or_default(),
        };
        if !told.trim().is_empty() {
            notes.push(if several { format!("{}: {told}", host.computer_name()) } else { told });
        }
        more |= capped;
        if let Some((host_pulls, host_issues)) = items {
            listed_any = true;
            if kind == GitHubKind::Issue {
                issues.push((host, host_issues));
            } else {
                pulls.push((host, host_pulls));
            }
        }
    }
    let trouble = notes.join("\n");
    if !listed_any {
        return if loading { Listing::Loading } else { Listing::Failed(trouble) };
    }
    let rows = if kind == GitHubKind::Issue {
        Rows::Issues(gather(issues.into_iter(), only))
    } else {
        Rows::Pulls(gather(pulls.into_iter(), only))
    };
    if loading && rows.is_empty() { Listing::Loading } else { Listing::Listed(rows, Rest { trouble, more }) }
}

fn gather<T: Item>(lists: impl Iterator<Item = (Host, Vec<(T, u64)>)>, only: Option<&Source>) -> Vec<Row<T>> {
    let stamped = lists.map(|(host, items)| {
        let key = host.key();
        let repos: HashMap<ProjectId, SharedString> =
            host.projects().into_iter().map(|(p, _)| (p.id.clone(), project_key(&key, &p))).collect();
        let source_of = |item: &T| {
            let Some(project) = item.project() else { return only.cloned() };
            let repo = repos.get(project)?.clone();
            Some(Source { host, project: project.clone(), repo })
        };
        items.into_iter().map(|(item, order_ms)| Row { source: source_of(&item), item, order_ms }).collect()
    });
    newest_first(stamped.collect())
}

/// Puts `lists` together, newest first by each row's held `order_ms`, keeping the first copy of a
/// repository listed by more than one computer.
fn newest_first<T: Item, H>(lists: Vec<Vec<Row<T, H>>>) -> Vec<Row<T, H>> {
    let mut seen = HashSet::new();
    let mut all = Vec::new();
    for rows in lists {
        for row in rows {
            let unique = row.source.as_ref().is_none_or(|source| seen.insert((source.repo.clone(), row.item.number())));
            if unique {
                all.push(row);
            }
        }
    }
    fn repo_of<T, H>(row: &Row<T, H>) -> &str {
        row.source.as_ref().map_or("", |source| source.repo.as_str())
    }
    all.sort_by(|a, b| {
        b.order_ms
            .cmp(&a.order_ms)
            .then_with(|| b.item.number().cmp(&a.item.number()))
            .then_with(|| repo_of(a).cmp(repo_of(b)))
    });
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(host: &'static str, repo: &str, number: u64, updated_ms: u64) -> Row<PullSummary, &'static str> {
        Row {
            source: Some(Source { host, project: ProjectId(format!("{host}-{repo}")), repo: repo.to_owned().into() }),
            item: PullSummary { number, updated_ms, ..PullSummary::default() },
            order_ms: updated_ms,
        }
    }

    #[test]
    fn lists_are_put_together_newest_first_with_a_shared_repository_listed_once() {
        let pc = vec![row("pc", "icebow", 707, 50), row("pc", "115go", 3, 20)];
        let mac = vec![row("mac", "nsh", 9, 60), row("mac", "icebow", 707, 50), row("mac", "nsh", 3, 10)];
        let all: Vec<_> =
            newest_first(vec![pc, mac]).into_iter().map(|r| (r.source.unwrap().host, r.item.number)).collect();
        assert_eq!(all, [("mac", 9), ("pc", 707), ("pc", 3), ("mac", 3)]);
    }

    #[test]
    fn rows_without_a_repository_are_all_kept() {
        let untold = |number| Row::<_, &str> {
            source: None,
            item: PullSummary { number, ..PullSummary::default() },
            order_ms: 0,
        };
        assert_eq!(newest_first(vec![vec![untold(1)], vec![untold(1)]]).len(), 2);
    }

    #[test]
    fn newest_first_sorts_by_held_order_ms_and_breaks_ties_steadily_regardless_of_host_order() {
        // #155 changed group and got order_ms=300; #796 stayed in its group so order_ms stays 100
        // even though its displayed updated_ms bumped to 999.
        let mut stale_place = row("pc", "icebow", 796, 100);
        stale_place.item.updated_ms = 999;
        let pc = vec![row("pc", "leaflet", 156, 200), stale_place, row("pc", "leaflet", 155, 300)];
        let mac = vec![row("mac", "alpha", 10, 200), row("mac", "zeta", 10, 200)];
        let forward: Vec<_> = newest_first(vec![pc.clone(), mac.clone()])
            .into_iter()
            .map(|r| (r.source.unwrap().repo.to_string(), r.item.number))
            .collect();
        let reversed: Vec<_> = newest_first(vec![mac, pc])
            .into_iter()
            .map(|r| (r.source.unwrap().repo.to_string(), r.item.number))
            .collect();
        assert_eq!(
            forward,
            [
                ("leaflet".into(), 155),
                ("leaflet".into(), 156),
                ("alpha".into(), 10),
                ("zeta".into(), 10),
                ("icebow".into(), 796),
            ]
        );
        assert_eq!(forward, reversed);
    }
}
