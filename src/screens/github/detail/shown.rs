//! The pull request or issue a detail view shows: what is asked of its code host, and the sessions
//! that work on it.

use icebow_client::ForgeItem;
use icebow_proto::{
    Branching, Call, GitHubKind, GitHubLink, IssueSummary, ProjectId, PullDetail, PullSummary, Saying, SessionId,
};
use nsh_core::prelude::*;

use super::super::{
    repos::project_name,
    sessions::session_on,
    state::{DetailMode, Open, fetch_detail},
};
use crate::host::{AfterAct, ForgeAct, Host};

#[derive(Clone, Copy)]
pub(super) struct Shown {
    host: Host,
    mode: DetailMode,
    item: Stored<ForgeItem>,
}

impl Shown {
    pub(super) fn new(host: Host, mode: DetailMode, item: ForgeItem) -> Self {
        Self { host, mode, item: stored(item) }
    }

    pub(super) fn project(self) -> ProjectId {
        self.item.with(|item| item.project.clone())
    }

    pub(super) fn kind(self) -> GitHubKind {
        self.item.with(|item| item.kind)
    }

    pub(super) fn number(self) -> u64 {
        self.item.with(|item| item.number)
    }

    pub(super) fn desk(self) -> crate::desk::Desk {
        self.mode.desk()
    }

    /// Reveals the session composer when a pull-request plugin action produced a draft while in
    /// the full-screen PR browser.
    pub(super) fn after_draft(self) {
        self.mode.after_session_open();
    }

    /// The name of the project it is in.
    pub(super) fn project_name(self) -> SharedString {
        project_name(self.host, &self.project())
    }

    /// What its host's list says of it, read as a pull request or as an issue.
    pub(super) fn listed<R>(
        self,
        pull: impl FnOnce(&PullSummary) -> R,
        issue: impl FnOnce(&IssueSummary) -> R,
    ) -> Option<R> {
        let ForgeItem { project, kind, number } = self.item.get();
        let here = |at: u64, of: &Option<ProjectId>| at == number && of.as_ref().is_none_or(|of| *of == project);
        self.host.github().with(|g| {
            let list = g.list.as_ref()?;
            match kind {
                GitHubKind::Issue => list.issues.iter().find(|i| here(i.number, &i.project)).map(issue),
                _ => list.pulls.iter().find(|p| here(p.number, &p.project)).map(pull),
            }
        })
    }

    /// Why it could not be loaded, when that was told.
    pub(super) fn trouble(self) -> Option<String> {
        self.host.github().with(|g| g.detail_error.clone()).filter(|why| !why.trim().is_empty())
    }

    pub(super) fn load_again(self) {
        fetch_detail(self.host, self.project(), self.kind(), self.number());
    }

    /// The list it was picked from, unless it is shown on its own in the Stage.
    pub(super) fn list(self) -> Option<Open> {
        match self.mode {
            DetailMode::Browser(open) => Some(open),
            DetailMode::Stage(..) => None,
        }
    }

    /// What is under way on it, if anything.
    pub(super) fn doing(self) -> Option<ForgeAct> {
        self.host.forge_act(&self.item.get())
    }

    /// Asks the code host to do `act` through `call`, one thing at a time.
    pub(super) fn act(self, act: ForgeAct, call: Call) -> bool {
        self.act_then(act, call, None)
    }

    /// Like [`Self::act`], and `after` once it is done.
    pub(super) fn act_then(self, act: ForgeAct, call: Call, after: Option<AfterAct>) -> bool {
        untracked(|| self.doing()).is_none() && self.host.act_on_forge(self.item.get(), act, call, after)
    }

    /// Goes on to the pull request that reverts this one, once it is opened.
    pub(super) fn follow_revert(self) {
        effect(move || {
            if let Some(number) = self.host.take_reverting(&self.item.get()) {
                untracked(|| self.mode.go_to(self.host, self.project(), number));
            }
        });
    }

    /// Opens a session of its host.
    pub(super) fn open(self, session: &SessionId) {
        self.open_on(self.host, session);
    }

    fn open_on(self, at: Host, session: &SessionId) {
        self.mode.after_session_open();
        self.mode.desk().open_on(&at, session);
    }

    /// Starts a session with `saying` and shows it.
    fn send(self, saying: Saying) {
        // What a person prefers is told by what is open before this is left.
        let starts = self.starting(saying);
        self.mode.after_session_open();
        self.mode.desk().show(&self.host);
        let _ = self.host.ask(starts);
    }

    /// By the agent the person starts others with, unless `saying` names one.
    fn starting(self, mut saying: Saying) -> Call {
        if saying.agent.is_none() {
            (saying.agent, saying.chosen) = untracked(|| (self.host.next_agent(), self.host.preferred()));
        }
        Call::Send(saying)
    }

    /// The session the pull request was opened from, which may be on another computer than the one that
    /// shows it, or else the one here that works on it.
    fn carrier(self, pull: &PullSummary) -> Option<(Host, SessionId)> {
        let opened_from = match self.mode {
            DetailMode::Browser(_) => None,
            DetailMode::Stage(desk, _) => desk.stage().opened_github_item().and_then(|item| item.session),
        };
        opened_from
            .filter(|(at, id)| at.with_sessions(|all| all.iter().any(|s| s.id == *id && !s.archived)))
            .or_else(|| self.host.with_sessions(|all| session_on(all, pull)).map(|id| (self.host, id)))
    }
}

/// Work for a session: what it is about, on which branch, and what is asked.
pub(super) struct Work {
    link: GitHubLink,
    branching: Branching,
    prompt: String,
}

impl Work {
    pub(super) fn on_pull(pull: &PullDetail, prompt: String) -> Self {
        let of = &pull.summary;
        let branching = Branching::PullRequest { number: of.number, branch: of.head_branch.clone(), fork: of.fork };
        Self { link: pull_link(of), branching, prompt }
    }

    pub(super) fn on_issue(issue: &IssueSummary, branching: Branching, prompt: String) -> Self {
        Self { link: issue_link(issue), branching, prompt }
    }

    /// What a new session is started with.
    fn saying(self, shown: Shown) -> Saying {
        Saying {
            text: self.prompt,
            projects: vec![shown.project()],
            branching: Some(self.branching),
            links: vec![self.link],
            ..Saying::default()
        }
    }

    /// Starts a session on it and shows that.
    pub(super) fn start(self, shown: Shown) {
        shown.send(self.saying(shown));
    }

    /// Starts a session on it with the agent and model chosen, and shows that.
    pub(super) fn start_with(self, shown: Shown, agent: String, chosen: Vec<icebow_proto::Chosen>) {
        shown.send(Saying { agent: Some(agent), chosen, ..self.saying(shown) });
    }

    /// Asks the session already on `pull`, and shows it, or starts one if there is none.
    pub(super) fn carry_on(self, shown: Shown, pull: &PullSummary) {
        let Some((at, session)) = untracked(|| shown.carrier(pull)) else { return self.start(shown) };
        if at.send_to(&session, self.prompt) {
            shown.open_on(at, &session);
        }
    }

    /// What asks the session already on `pull`, or starts one, wherever the person is by then.
    pub(super) fn handing_over(self, shown: Shown, pull: &PullSummary) -> AfterAct {
        if let Some((at, session)) = untracked(|| shown.carrier(pull)) {
            return Box::new(move || {
                let _ = at.send_to(&session, self.prompt);
            });
        }
        let (host, starts) = (shown.host, shown.starting(self.saying(shown)));
        Box::new(move || {
            let _ = host.ask(starts);
        })
    }
}

fn pull_link(summary: &PullSummary) -> GitHubLink {
    GitHubLink {
        forge: summary.forge,
        forge_host: summary.forge_host.clone(),
        kind: GitHubKind::PullRequest,
        number: summary.number,
        title: summary.title.clone(),
        url: summary.url.clone(),
        state: summary.state.clone(),
        repo: summary.repo.clone(),
        head_sha: (!summary.head_sha.is_empty()).then(|| summary.head_sha.clone()),
        draft: summary.draft,
    }
}

fn issue_link(summary: &IssueSummary) -> GitHubLink {
    GitHubLink {
        forge: summary.forge,
        forge_host: summary.forge_host.clone(),
        kind: GitHubKind::Issue,
        number: summary.number,
        title: summary.title.clone(),
        url: summary.url.clone(),
        state: summary.state.clone(),
        repo: summary.repo.clone(),
        head_sha: None,
        draft: false,
    }
}
