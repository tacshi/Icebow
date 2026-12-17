//! Done sessions whose work waits to land. A session settles by itself once all it left on a
//! branch of its own is in its trunk, here or merged on GitHub. Its trunk here is looked at every
//! minute; GitHub is asked every half minute while a pull request of the work is open and new,
//! every ten minutes otherwise, and at once when a turn ends or the person comes to Icebow.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use icebow_proto::{GitHubKind, SessionId};
use tokio::{sync::Notify, time::Instant};

use crate::{
    agent,
    files::{self, Branch, BranchPr},
    forge::ForgeCtx,
    host::shared::{Change, Shared},
    store::Landing,
};

const HERE_EVERY: Duration = Duration::from_secs(60);
const GITHUB_EVERY: Duration = Duration::from_secs(10 * 60);
const OPEN_EVERY: Duration = Duration::from_secs(30);
const OPEN_FOR: Duration = Duration::from_secs(60 * 60);
const LOOKED_EVERY: Duration = Duration::from_secs(10);

/// The watch over done sessions' work, and what wakes it before its time. It tells when work
/// landed; settling the session is its host's.
pub(in crate::host) struct Landings {
    shared: Arc<Shared>,
    wake: Arc<Notify>,
    looked: AtomicBool,
}

impl Landings {
    pub(in crate::host) fn new(shared: Arc<Shared>) -> Arc<Self> {
        Arc::new(Self { shared, wake: Arc::new(Notify::new()), looked: AtomicBool::new(false) })
    }

    /// A turn ended: what it left may have landed already, merged by its agent.
    pub(in crate::host) fn turn_ended(&self) {
        self.wake.notify_one();
    }

    /// The person came to Icebow on a device, perhaps from merging on GitHub: it is asked again now.
    pub(in crate::host) fn looked_at(&self) {
        self.looked.store(true, Ordering::Release);
        self.wake.notify_one();
    }

    /// Has each done session settled, with `settle`, once its work lands, and sweeps already-settled
    /// sessions with `tidy`, for as long as the host keeps this watch.
    pub(in crate::host) fn watch(
        self: &Arc<Self>,
        settle: impl Fn(&SessionId) + Send + 'static,
        tidy: impl Fn(bool) + Send + 'static,
    ) {
        let landings: Weak<Self> = Arc::downgrade(self);
        let wake = Arc::clone(&self.wake);
        tokio::spawn(async move {
            let mut watched: HashMap<SessionId, Watched> = HashMap::new();
            let mut last_local_tidy: Option<Instant> = None;
            let mut last_github_tidy: Option<Instant> = None;
            loop {
                let (looked, settled_now, waiting, shared) = {
                    let Some(landings) = landings.upgrade() else { return };
                    let looked = landings.looked.swap(false, Ordering::AcqRel);
                    let (settled_now, waiting) = landings.waiting();
                    (looked, settled_now, waiting, landings.shared.clone())
                };
                for session in settled_now {
                    watched.remove(&session);
                    settle(&session);
                }
                watched.retain(|session, _| waiting.iter().any(|known| known.session == *session));
                let github_allowed = crate::host::setup::github_enabled(&shared);
                for item in waiting {
                    let now = Instant::now();
                    let Some(github) = watched.get(&item.session).map_or(Some(true), |known| known.due(now, looked))
                    else {
                        continue;
                    };
                    let open_pulls = if github_allowed { item.open_pulls.as_slice() } else { &[] };
                    match look(&shared, &item.left, open_pulls, &item.folders, github && github_allowed).await {
                        Looked::Landed => {
                            watched.remove(&item.session);
                            settle(&item.session);
                        }
                        Looked::Waiting { open } => {
                            watched.entry(item.session).or_insert_with(|| Watched::new(now)).looked(now, open);
                        }
                    }
                }
                let now = Instant::now();
                let github_tidy = github_allowed
                    && last_github_tidy
                        .is_none_or(|at| now >= at + GITHUB_EVERY || (looked && now >= at + LOOKED_EVERY));
                let local_tidy = github_tidy || last_local_tidy.is_none_or(|at| now >= at + HERE_EVERY);
                if local_tidy {
                    last_local_tidy = Some(now);
                    if github_tidy {
                        last_github_tidy = Some(now);
                    }
                    tidy(github_tidy);
                }
                drop(shared);
                let latest = Instant::now() + HERE_EVERY;
                let next = watched.values().map(Watched::next).min().map_or(latest, |next| next.min(latest));
                tokio::select! {
                    () = tokio::time::sleep_until(next) => {}
                    () = wake.notified() => {}
                }
            }
        });
    }

    /// The done sessions whose work has already merged via linked pull requests, and those whose
    /// branches or open pull requests still wait to land (none running in their background).
    fn waiting(&self) -> (Vec<SessionId>, Vec<PendingLanding>) {
        let candidates: Vec<(SessionId, Vec<Landing>, Vec<PathBuf>)> = {
            let store = self.shared.store();
            store
                .unsettled()
                .unwrap_or_default()
                .into_iter()
                .filter(|session| {
                    let summary = store.summary(session).ok().flatten();
                    summary.is_some_and(|known| !known.tasks.iter().any(|task| agent::live(task.state)))
                })
                .map(|session| {
                    let left = store.landings(&session).unwrap_or_default();
                    let folders = store.folders(&session).unwrap_or_default();
                    (session, left, folders)
                })
                .collect()
        };
        let mut settled_now = Vec::new();
        let mut waiting = Vec::new();
        for (session, left, folders) in candidates {
            if left.is_empty() && self.shared.store().unsettled_pull_links_merged(&session) {
                settled_now.push(session);
                continue;
            }
            let open_pulls = self.shared.store().open_pull_links(&session);
            if !left.is_empty() || !open_pulls.is_empty() {
                waiting.push(PendingLanding { session, left, open_pulls, folders });
            }
        }
        (settled_now, waiting)
    }
}

struct PendingLanding {
    session: SessionId,
    left: Vec<Landing>,
    open_pulls: Vec<(String, u64)>,
    folders: Vec<PathBuf>,
}

/// What one look found of a session's work: all of it landed, or some still waiting, with a pull
/// request of it open on GitHub or not (known only when GitHub answered).
enum Looked {
    Landed,
    Waiting { open: Option<bool> },
}

async fn look(
    shared: &Shared,
    left: &[Landing],
    open_pulls: &[(String, u64)],
    folders: &[PathBuf],
    github: bool,
) -> Looked {
    let forge = shared.forge();
    let mut just_merged: Vec<(String, u64)> = Vec::new();
    for landing in left {
        let branch = Branch { name: landing.branch.clone(), head: landing.head.clone() };
        if branch.landed_here(&landing.path).await {
            continue;
        }
        let pr = if github { forge.branch_pr(&landing.path, &landing.branch).await } else { None };
        match pr {
            Some(ref merged @ BranchPr::Merged { pr: ref merged_pr, ref head })
                if branch.merged_in(&landing.path, merged).await =>
            {
                if let Some(merged_pr) = merged_pr {
                    let repo = forge
                        .parse_item_url(&merged_pr.url)
                        .map(|(r, _, _)| r)
                        .or_else(|| forge.repo_slug(&landing.path))
                        .unwrap_or_default();
                    if !repo.is_empty() {
                        let sha = (!head.is_empty()).then_some(head.as_str());
                        let updated = shared.store().update_github_link_state(
                            &repo,
                            GitHubKind::PullRequest,
                            merged_pr.number,
                            "merged",
                            sha,
                        );
                        if let Ok((_, events)) = updated {
                            for ev in events {
                                shared.tell(Change::Shell(ev));
                            }
                        }
                        just_merged.push((repo, merged_pr.number));
                    }
                }
            }
            Some(BranchPr::Open { .. }) => return Looked::Waiting { open: Some(true) },
            Some(_) => return Looked::Waiting { open: Some(false) },
            None => return Looked::Waiting { open: None },
        }
    }
    let remaining_pulls: Vec<&(String, u64)> = open_pulls
        .iter()
        .filter(|(repo, number)| {
            !just_merged
                .iter()
                .any(|(r, n)| n == number && (r.is_empty() || repo.is_empty() || r.eq_ignore_ascii_case(repo)))
        })
        .collect();
    if left.is_empty() && remaining_pulls.is_empty() {
        return Looked::Waiting { open: None };
    }
    if !remaining_pulls.is_empty() {
        if !github {
            return Looked::Waiting { open: None };
        }
        let repos = files::repositories_in(folders);
        let projects = shared.store().projects().unwrap_or_default();
        for (repo, number) in remaining_pulls {
            let folder = repos
                .iter()
                .find(|f| {
                    repo.is_empty()
                        || forge.repo_slug(f).as_deref().is_some_and(|slug| slug.eq_ignore_ascii_case(repo))
                })
                .cloned()
                .or_else(|| {
                    (!repo.trim().is_empty()).then(|| {
                        projects
                            .iter()
                            .find(|p| {
                                p.repository
                                    && (p.github_repo.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(repo))
                                        || forge
                                            .repo_slug(std::path::Path::new(&p.path))
                                            .as_deref()
                                            .is_some_and(|s| s.eq_ignore_ascii_case(repo)))
                            })
                            .map(|p| PathBuf::from(&p.path))
                            .unwrap_or_else(|| shared.home().to_path_buf())
                    })
                });
            let Some(folder) = folder else { return Looked::Waiting { open: None } };
            let Some(meta) = forge.pull_link_meta(ForgeCtx::new(&folder, repo), *number).await else {
                return Looked::Waiting { open: None };
            };
            let target_repo = if !repo.is_empty() { repo.as_str() } else { meta.repo.as_str() };
            match meta.state.as_str() {
                "merged" => {
                    let sha = (!meta.head_sha.is_empty()).then_some(meta.head_sha.as_str());
                    let updated = shared.store().update_github_link_state(
                        target_repo,
                        GitHubKind::PullRequest,
                        *number,
                        "merged",
                        sha,
                    );
                    if let Ok((_, events)) = updated {
                        for ev in events {
                            shared.tell(Change::Shell(ev));
                        }
                    }
                }
                "closed" => {
                    let updated = shared.store().update_github_link_state(
                        target_repo,
                        GitHubKind::PullRequest,
                        *number,
                        "closed",
                        None,
                    );
                    if let Ok((_, events)) = updated {
                        for ev in events {
                            shared.tell(Change::Shell(ev));
                        }
                    }
                    if left.is_empty() {
                        return Looked::Waiting { open: Some(false) };
                    }
                }
                "open" => return Looked::Waiting { open: Some(true) },
                _ => return Looked::Waiting { open: Some(false) },
            }
        }
    }
    Looked::Landed
}

/// When a session's work was last looked for here and on GitHub, and since when GitHub has said a
/// pull request of it is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Watched {
    here: Instant,
    github: Instant,
    open_since: Option<Instant>,
}

impl Watched {
    fn new(now: Instant) -> Watched {
        Watched { here: now, github: now, open_since: None }
    }

    /// What is due at `now`: nothing, or a look here with GitHub asked too or not. The person
    /// coming to Icebow has GitHub asked unless it was moments ago.
    fn due(&self, now: Instant, looked: bool) -> Option<bool> {
        let github = now >= self.next_github() || (looked && now >= self.github + LOOKED_EVERY);
        (github || now >= self.here + HERE_EVERY).then_some(github)
    }

    fn next_github(&self) -> Instant {
        let fresh = self.open_since.is_some_and(|since| self.github < since + OPEN_FOR);
        self.github + if fresh { OPEN_EVERY } else { GITHUB_EVERY }
    }

    fn next(&self) -> Instant {
        (self.here + HERE_EVERY).min(self.next_github())
    }

    /// A look at `now`, which asked GitHub when `open` says whether a pull request is open.
    fn looked(&mut self, now: Instant, open: Option<bool>) {
        self.here = now;
        if let Some(open) = open {
            self.github = now;
            self.open_since = if open { self.open_since.or(Some(now)) } else { None };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn an_open_pull_request_is_asked_about_every_half_minute_for_an_hour_and_rarely_after() {
        let start = Instant::now();
        let mut watched = Watched::new(start);
        watched.looked(start, Some(true));
        assert_eq!(watched.due(start + 29 * SECOND, false), None);
        assert_eq!(watched.due(start + OPEN_EVERY, false), Some(true));
        let mut at = start;
        while at < start + OPEN_FOR {
            at += OPEN_EVERY;
            watched.looked(at, Some(true));
        }
        assert_eq!(watched.due(at + OPEN_EVERY, false), None, "after an hour GitHub is asked rarely");
        assert_eq!(watched.due(at + HERE_EVERY, false), Some(false), "while here is looked at each minute");
        assert_eq!(watched.due(at + GITHUB_EVERY, false), Some(true));
        watched.looked(at, Some(false));
        assert_eq!(watched.next(), at + HERE_EVERY);
        assert_eq!(watched.due(at + HERE_EVERY, false), Some(false), "with none open, GitHub waits ten minutes");
    }

    #[test]
    fn coming_to_icebow_asks_github_at_once_unless_it_was_asked_moments_ago() {
        let start = Instant::now();
        let mut watched = Watched::new(start);
        watched.looked(start, Some(false));
        assert_eq!(watched.due(start + 2 * SECOND, true), None, "asked moments ago");
        assert_eq!(watched.due(start + LOOKED_EVERY, true), Some(true));
        assert_eq!(watched.due(start + LOOKED_EVERY, false), None);
    }

    #[test]
    fn continuing_a_settled_session_stays_done_in_landings_until_new_work_lands() {
        use icebow_proto::{Event, GitHubLink, Item, SessionState};

        use crate::store::{Kept, Left, Taken};

        let home = std::env::temp_dir().join(format!("icebow-landings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = Shared::open(&home).unwrap();
        let landings = Landings::new(shared.clone());

        let taken = Taken { agent: "claude", choice: "auto", hops: 0 };
        let Event::Session { session, .. } =
            shared.store().start("Ship feature", "Starting", &[], taken, None).unwrap()
        else {
            panic!("expected session");
        };
        let id = session.id;
        let kept = Kept {
            position: 0,
            name: "web".into(),
            path: "/code/web".into(),
            before: "b".into(),
            after: None,
            files: 0,
        };
        {
            let mut store = shared.store();
            store.keep_before(&id, 1, &kept).unwrap();
            store
                .keep_after(
                    &id,
                    1,
                    0,
                    &Left { after: "a".into(), files: 2, branch: Some("w1".into()), head: Some("c1".into()) },
                )
                .unwrap();
            store
                .link_github_item(
                    &id,
                    &GitHubLink {
                        kind: GitHubKind::PullRequest,
                        repo: "ada/web".into(),
                        number: 1,
                        title: "Ship feature".into(),
                        url: "https://github.com/ada/web/pull/1".into(),
                        state: "merged".into(),
                        head_sha: Some("c1".into()),
                        draft: false,
                        ..GitHubLink::default()
                    },
                )
                .unwrap();
            store.settle(&id, SessionState::Done, "Done.").unwrap();
            store.settled(&id).unwrap();
        }

        // Continue the settled session and edit files on trunk (no branch of its own).
        {
            let mut store = shared.store();
            let said = Item::Said {
                delivery: None,
                text: "Quick follow-up".into(),
                about: Vec::new(),
                from: None,
                files: Vec::new(),
            };
            store.again(&id, said, "Starting", taken, None).unwrap();
            let turn = store.turn(&id).unwrap();
            store.keep_before(&id, turn, &kept).unwrap();
            store.keep_after(&id, turn, 0, &Left { after: "a2".into(), files: 1, branch: None, head: None }).unwrap();
            store.settle(&id, SessionState::Done, "Follow-up done.").unwrap();
        }
        let (settled_now, waiting) = landings.waiting();
        assert!(settled_now.is_empty(), "continued settled session must stay Done, not re-settle");
        assert!(waiting.is_empty(), "trunk follow-up has no new branch or PR waiting to land");

        // Linking a brand-new PR on this follow-up turn waits until that new PR merges.
        shared
            .store()
            .link_github_item(
                &id,
                &GitHubLink {
                    kind: GitHubKind::PullRequest,
                    repo: "ada/web".into(),
                    number: 2,
                    title: "Follow-up".into(),
                    url: "https://github.com/ada/web/pull/2".into(),
                    state: "open".into(),
                    head_sha: Some("c2".into()),
                    draft: false,
                    ..GitHubLink::default()
                },
            )
            .unwrap();
        let (settled_now, waiting) = landings.waiting();
        assert!(settled_now.is_empty());
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].open_pulls, vec![("ada/web".to_owned(), 2)]);

        shared.store().update_github_link_state("ada/web", GitHubKind::PullRequest, 2, "merged", Some("c2")).unwrap();
        let (settled_now, waiting) = landings.waiting();
        assert_eq!(settled_now, vec![id]);
        assert!(waiting.is_empty());

        let _ = std::fs::remove_dir_all(&home);
    }
}
