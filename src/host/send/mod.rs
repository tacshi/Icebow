use super::files::tree::{Browse, Browser};
use super::pending::{record_pending_send, rollback_pending_send};
use super::*;
use crate::i18n::{plugin_command_description, plugin_name, tr, tr_args_string, tr_string};
use crate::timeline::HostClock;

/// Whether the session is in a turn, also one that waits on the person's answer.
fn works(session: &SessionSummary) -> bool {
    matches!(session.state, SessionState::Running | SessionState::Waiting)
}

/// Orders `projects` by when each was last used: the latest `updated_ms` across `sessions` working
/// in that project, falling back to `project.added_ms` so a newly added folder counts as just used.
/// Ties preserve their incoming order.
pub(super) fn sort_projects_by_recent<T>(
    projects: impl IntoIterator<Item = (Project, T)>,
    sessions: &[SessionSummary],
) -> Vec<(Project, T, u64)> {
    let mut latest: HashMap<&str, u64> = HashMap::new();
    for session in sessions {
        for name in &session.projects {
            latest
                .entry(name.as_str())
                .and_modify(|at| *at = (*at).max(session.updated_ms))
                .or_insert(session.updated_ms);
        }
    }
    let mut ranked: Vec<(Project, T, u64)> = projects
        .into_iter()
        .map(|(project, extra)| {
            let used = latest.get(project.name.as_str()).copied().unwrap_or(0).max(project.added_ms);
            (project, extra, used)
        })
        .collect();
    ranked.sort_by_key(|(_, _, used)| std::cmp::Reverse(*used));
    ranked
}

impl Host {
    pub(crate) fn reconnect(&self) {
        if !self.ended.get_untracked() {
            if let Some(open) = self.open.get_untracked() {
                self.follow(&open);
            }
            self.client.with(|client| client.awake());
            self.rex_resync_watch();
        }
    }

    pub(crate) fn open_changes(&self, session: &SessionId) {
        self.shown.set(Some(Shown { session: session.clone(), loaded: false, openers: Vec::new(), opener: None }));
        self.patched.set(None);
        let asked =
            self.ask(Call::Patch { session: session.clone(), turn: None, all_turns: false, project: None, file: None });
        if !asked || !self.ask(Call::Open { session: session.clone() }) {
            self.shown.set(None);
            self.say(tr("common.host_did_not_hear"));
        }
    }

    pub(crate) fn patched(&self) -> Option<Patched> {
        let shown = self.shown.get()?;
        self.patched.get().filter(|patched| patched.session == shown.session)
    }

    pub(crate) fn show_patch(&self, turn: Option<u64>, all_turns: bool, project: Option<u32>, file: Option<String>) {
        let Some(shown) = self.shown.get_untracked() else { return };
        if !self.ask(Call::Patch { session: shown.session, turn, all_turns, project, file }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    pub(crate) fn diff_prefs(&self) -> (Signal<Option<bool>>, Signal<Option<bool>>) {
        (self.side_by_side, self.wrap_lines)
    }

    pub(crate) fn shown(&self) -> Option<Shown> {
        self.shown.get()
    }

    pub(crate) fn open_in(&self, opener: &str) {
        let Some(shown) = self.shown.get_untracked() else { return };
        self.shown.update(|shown| {
            if let Some(shown) = shown {
                shown.opener = Some(opener.to_owned());
            }
        });
        if !self.ask(Call::OpenIn { session: shown.session, opener: opener.to_owned() }) {
            self.say(tr("common.host_did_not_hear"));
            return;
        }
        self.surface_plugin_opener_canvas(opener);
    }

    fn surface_plugin_opener_canvas(&self, opener_raw: &str) {
        let Some(rest) = opener_raw.strip_prefix("plugin:") else { return };
        let Some((plugin_id, opener_id)) = rest.split_once(':') else { return };
        let canvas_slug = self.settings.with_untracked(|s| {
            s.as_ref()?
                .plugins
                .iter()
                .find(|p| p.enabled && p.id == plugin_id)?
                .openers
                .iter()
                .find(|o| o.id == opener_id && !o.canvas.is_empty())
                .map(|o| o.canvas.clone())
        });
        if let Some(slug) = canvas_slug {
            self.queue_canvas_open(CanvasKey::new(icebow_proto::CanvasScope::Host, plugin_id.to_owned(), slug), true);
        }
    }

    pub(crate) fn pushes(&self) -> bool {
        self.pushes.get()
    }

    pub(crate) fn host_name(&self) -> Option<SharedString> {
        self.host_name.get().filter(|_| self.has_host())
    }

    pub(crate) fn computer_name(&self) -> SharedString {
        if self.elsewhere {
            self.host_name().unwrap_or_else(|| tr("settings.workspace.your_host"))
        } else {
            this_computer()
        }
    }

    /// What words call this computer: its name in Settings (else the device's) when it is this one,
    /// the name it gave when it was paired when it is another.
    pub(crate) fn called(&self) -> SharedString {
        let own = || self.settings().map(|settings| settings.name).filter(|name| !name.is_empty());
        match self.elsewhere {
            true => self.host_name().unwrap_or_else(|| tr("app.host_send.another_computer")),
            false => own().unwrap_or_else(device_name).into(),
        }
    }

    /// Whether words that name computer `name` name this one, by either of its names.
    pub(crate) fn answers_to(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        [self.computer_name(), self.called()].iter().any(|own| own.to_lowercase() == name)
    }

    pub(crate) fn key(&self) -> SharedString {
        SharedString::from(self.place().home().to_string_lossy().into_owned())
    }

    pub(crate) fn devices(&self) -> Vec<Device> {
        self.devices.get()
    }

    pub(crate) fn host_id(&self) -> Option<HostId> {
        icebow_link::host_of(self.place().home())
    }

    /// Cryptographic [`HostId`] for both local (`Here`) and paired remote (`Elsewhere`) hosts.
    pub(crate) fn stable_host_id(&self) -> Option<HostId> {
        if self.elsewhere {
            icebow_link::host_of(self.place().home())
        } else {
            if let Some(id) = self.own_host_id.with(|cached| cached.clone()) {
                return Some(id);
            }
            let id = icebow_link::own_host(self.place().home())?;
            self.own_host_id.replace(Some(id.clone()));
            Some(id)
        }
    }

    pub(crate) fn computers(&self) -> Vec<Computer> {
        self.computers.get()
    }

    pub(super) fn offered(&self, offered: Invitation) {
        self.invited.set(Some(offered.clone()));
        let invited = self.invited;
        self.task(async move {
            timer(OFFER_LASTS).await;
            if invited.get_untracked().as_ref() == Some(&offered) {
                let _ = invited.try_set(None);
            }
        });
    }

    pub(crate) fn invited(&self) -> Option<Invitation> {
        self.invited.get()
    }

    pub(crate) fn pairing(&self) -> Signal<String> {
        self.pairing
    }

    pub(crate) fn pair(&self) {
        let code = self.pairing.get_untracked();
        if code.trim().is_empty() || self.trying.get_untracked() {
            return;
        }
        self.try_code(&code);
        self.pairing.set(String::new());
    }

    pub(crate) fn given(&self, text: &str) -> bool {
        let pairs = Given::parse(text).is_ok();
        if pairs {
            self.try_code(text);
        }
        pairs
    }

    pub(crate) fn paired(&self) -> Option<bool> {
        match self.link.get_untracked() {
            Link::Connected => Some(true),
            Link::Unpaired if !self.trying.get_untracked() => Some(false),
            _ => None,
        }
    }

    pub(crate) fn host_name_kept(&self) -> Option<SharedString> {
        self.host_name.get_untracked()
    }

    pub(crate) fn pairing_now(&self) -> bool {
        self.trying.get()
    }

    pub(crate) fn try_code(&self, code: &str) {
        self.client.with(|client| client.pair(code));
        self.trying.set(true);
    }

    pub(crate) fn close_result(&self) {
        self.shown.set(None);
    }

    /// Opens, on a page of its own, the plan that `session`'s agent asks to carry out.
    pub(crate) fn open_plan(&self, session: &SessionId) {
        self.follow(session);
        self.reviewing.set(Some(Reviewing { session: session.clone(), kept: None }));
    }

    /// Opens, on a page of its own, a plan `session`'s agent asked to carry out, as the session keeps it.
    pub(crate) fn read_plan(&self, session: &SessionId, plan: SharedString) {
        self.reviewing.set(Some(Reviewing { session: session.clone(), kept: Some(plan) }));
    }

    fn active_plan_request(&self, session: &SessionId) -> Option<(SharedString, Request)> {
        let request = self.session(session)?.request.filter(|request| request.plan.is_some())?;
        let plan = SharedString::from(request.plan.clone().unwrap_or_default());
        Some((plan, request))
    }

    /// The plan that is open: one the session keeps, or the one its agent asks to carry out, with
    /// the request that asks it, while it asks.
    pub(crate) fn reviewed(&self) -> Option<Reviewed> {
        let Reviewing { session, kept } = self.reviewing.get()?;
        if let Some(plan) = kept {
            return Some(Reviewed { session, plan, asks: None });
        }
        let (plan, request) = self.active_plan_request(&session)?;
        Some(Reviewed { session, plan, asks: Some(request) })
    }

    pub(crate) fn close_plan(&self) {
        self.reviewing.set(None);
    }

    /// What is said about the open session's plan and not sent yet: the words written, and the
    /// parts of the plan quoted with what was said of each.
    pub(crate) fn feedback(&self) -> (Signal<String>, Signal<Vec<Quote>>) {
        (self.drafts.draft(), self.drafts.quotes())
    }

    /// Closes the open plan and sends `text`, what was said about it, with the sessions `pointed`
    /// at in it.
    pub(crate) fn revise(&self, text: String, pointed: Vec<Pointed>) {
        self.reviewing.set(None);
        self.send(text, pointed, Vec::new());
    }

    pub(crate) fn look_at_screen(&self) {
        self.looking.set(Some(Looking::default()));
        self.clipboard_sync.status.set(None);
        self.look();
    }

    pub(crate) fn stop_looking(&self) {
        self.looking.set(None);
        self.clipboard_sync.status.set(None);
    }

    pub(crate) fn looking(&self) -> Option<Looking> {
        self.looking.get()
    }

    pub(crate) fn asking(&self) -> bool {
        self.asking.get()
    }

    pub(crate) fn asking_at_computer(&self) -> bool {
        self.asking_at_computer.get()
    }

    /// The dialog of the computer's system that waits for its password, answered from here with
    /// `Call::GivePassword` or `Call::CancelPrompt`.
    pub(crate) fn password_ask(&self) -> Option<PasswordAsk> {
        self.password_ask.get()
    }

    pub(crate) fn activity(&self) -> HostActivity {
        self.activity.get()
    }

    pub(crate) fn shows_screen(&self) -> bool {
        self.shows_screen.get()
    }

    pub(crate) fn screen_control(&self) -> bool {
        self.screen_control.get()
    }

    pub(crate) fn screen_clipboard_sync(&self) -> bool {
        self.clipboard_sync.enabled.get()
    }

    pub(crate) fn set_screen_clipboard_sync(&self, enabled: bool) {
        self.clipboard_sync.enabled.set(enabled);
        let msg = if enabled { tr("app.host_send.clipboard_sync_on") } else { tr("app.host_send.clipboard_sync_off") };
        self.flash_clipboard_status(msg);
    }

    pub(crate) fn screen_clipboard_status(&self) -> Option<SharedString> {
        self.clipboard_sync.status.get()
    }

    pub(super) fn flash_clipboard_status(&self, words: impl Into<SharedString>) {
        let words = words.into();
        let seq = self.clipboard_sync.status_seq.with(|n| {
            *n = n.wrapping_add(1);
            *n
        });
        self.clipboard_sync.status.set(Some(words));
        let host = *self;
        self.task(async move {
            timer(CLIPBOARD_STATUS_SHOWS).await;
            if host.clipboard_sync.status_seq.try_with(|n| *n == seq) == Some(true) {
                let _ = host.clipboard_sync.status.try_set(None);
            }
        });
    }

    pub(crate) fn sharpen_screen(&self, width: u32) {
        if self.looking.with_untracked(|looking| looking.as_ref().is_some_and(|l| l.would_sharpen(width))) {
            self.looking.update(|looking| {
                if let Some(looking) = looking.as_mut() {
                    looking.sharpen(width);
                }
            });
        }
    }

    pub(crate) fn set_screen_zoom(&self, zoom: crate::looking::ZoomView) {
        let now = unix_ms();
        let mut changed = false;
        let waiting = self.looking.with_untracked(|looking| looking.as_ref().is_some_and(Looking::waiting));
        self.looking.update(|looking| {
            if let Some(looking) = looking.as_mut() {
                changed = looking.set_zoom(zoom, now);
            }
        });
        if changed && !waiting {
            self.look_in(LOOK_AFTER);
        }
    }

    pub(crate) fn set_screen_dragging(&self, dragging: bool) {
        let now = unix_ms();
        let waiting = self.looking.with_untracked(|looking| looking.as_ref().is_some_and(Looking::waiting));
        self.looking.update(|looking| looking.iter_mut().for_each(|looking| looking.set_dragging(dragging, now)));
        if !waiting {
            self.look_in(LOOK_AFTER);
        }
    }

    pub(crate) fn see_whole_screen(&self, whole: bool) {
        self.looking.update(|looking| looking.iter_mut().for_each(|looking| looking.choose_whole(whole)));
        self.look_in(LOOK_AFTER);
    }

    pub(crate) fn send_screen_input(&self, calls: impl IntoIterator<Item = Call>) {
        let now = unix_ms();
        let mut sent = false;
        for call in calls {
            if self.ask(call) {
                sent = true;
            }
        }
        if sent {
            let waiting = self.looking.with_untracked(|looking| looking.as_ref().is_some_and(Looking::waiting));
            self.looking.update(|looking| looking.iter_mut().for_each(|looking| looking.mark_active(now)));
            if !waiting {
                self.look_in(LOOK_AFTER);
            }
        }
    }

    pub(crate) fn pull_remote_clipboard(&self, notify: bool) {
        if !self.screen_control.get_untracked() {
            if notify {
                self.flash_clipboard_status(tr("app.host_send.update_host_for_clipboard_sync"));
            }
            return;
        }
        if notify {
            self.clipboard_sync.pending_notify.replace(true);
        }
        self.ask(Call::ClipboardGet {});
    }

    pub(crate) fn push_remote_clipboard(&self, text: String, paste: bool) {
        if !self.screen_control.get_untracked() {
            if paste {
                self.send_screen_input([Call::Type { text }]);
                self.flash_clipboard_status(tr("app.host_send.typed_clipboard"));
            } else {
                self.flash_clipboard_status(tr("app.host_send.update_host_for_clipboard_sync"));
            }
            return;
        }
        self.clipboard_sync.last_pushed.replace(Some(text.clone()));
        self.send_screen_input([Call::ClipboardSet { text, paste }]);
        self.flash_clipboard_status(if paste {
            tr("app.host_send.pasted_clipboard")
        } else {
            tr("app.host_send.sent_to_clipboard")
        });
    }

    pub(crate) fn paste_local_clipboard_to_screen(&self, paste: bool) {
        let host = *self;
        self.task(async move {
            let text = clipboard_text().await;
            if text.is_empty() {
                host.flash_clipboard_status(tr("app.host_send.clipboard_is_empty"));
                return;
            }
            host.push_remote_clipboard(text, paste);
        });
    }

    pub(crate) fn copy_from_screen_to_local(&self, cut: bool) {
        if !self.screen_control.get_untracked() {
            self.flash_clipboard_status(tr("app.host_send.update_host_for_clipboard_sync"));
            return;
        }
        let key = if cut { "x" } else { "c" };
        self.send_screen_input([Call::Hotkey {
            key: key.to_owned(),
            modifiers: icebow_proto::KeyModifiers { primary: true, ..Default::default() },
        }]);
        let host = *self;
        self.task(async move {
            timer(Duration::from_millis(80)).await;
            if host.looking.try_get().flatten().is_some() {
                host.pull_remote_clipboard(true);
            }
        });
    }

    pub(super) fn look(&self) {
        if untracked(lifecycle) == Lifecycle::Background {
            return;
        }
        let supports_control = self.screen_control.get_untracked();
        let next = self.looking.with_untracked(|looking| {
            looking
                .as_ref()
                .filter(|looking| !looking.waiting() && looking.refused().is_none())
                .map(|looking| looking.next_for(supports_control))
        });
        if let Some(next) = next
            && self.ask(next)
        {
            self.looking.update(|looking| looking.iter_mut().for_each(Looking::asking));
        }
    }

    pub(super) fn look_in(&self, wait: Duration) {
        let host = *self;
        self.task(async move {
            timer(wait).await;
            host.look();
        });
    }

    pub(crate) fn projects(&self) -> Vec<(Project, bool)> {
        let chosen = self.chosen.get();
        self.projects.with(|all| all.iter().map(|project| (project.clone(), chosen.contains(&project.id))).collect())
    }

    /// Its projects, the one worked in last first, with whether each is chosen and when it was
    /// last used.
    pub(crate) fn recent_projects(&self) -> Vec<(Project, bool, u64)> {
        let chosen = self.chosen.get();
        self.projects.with(|projects| {
            self.sessions.with(|sessions| {
                sort_projects_by_recent(
                    projects.iter().map(|project| (project.clone(), chosen.contains(&project.id))),
                    sessions,
                )
            })
        })
    }

    /// Its projects, the one worked in last first, with when each was last used.
    pub(crate) fn projects_by_recent(&self) -> Vec<(Project, u64)> {
        self.projects.with(|projects| {
            self.sessions.with(|sessions| {
                sort_projects_by_recent(projects.iter().cloned().map(|project| (project, ())), sessions)
                    .into_iter()
                    .map(|(project, (), used)| (project, used))
                    .collect()
            })
        })
    }

    /// Whether where the next session's work goes is to be chosen: one is to start, in a repository.
    pub(crate) fn can_branch(&self) -> bool {
        self.open.get().is_none() && !self.chosen_repositories().is_empty()
    }

    /// Whether `session` runs in a git repository so teammates can isolate edits in new worktrees.
    pub(crate) fn session_can_branch(&self, session: &SessionSummary) -> bool {
        if session.worktree_branch.as_deref().is_some_and(|b| !b.trim().is_empty()) {
            return true;
        }
        let ids = self.session_project_ids(session);
        if ids.is_empty() {
            return false;
        }
        self.projects.with(|all| all.iter().any(|p| p.repository && ids.contains(&p.id)))
    }

    /// Whether the currently open session runs in a git repository.
    pub(crate) fn open_session_can_branch(&self) -> bool {
        self.open_session().is_some_and(|session| self.session_can_branch(&session))
    }

    /// Whether this host takes a chosen branch, or only the tick of a worktree, as older ones do.
    pub(crate) fn chooses_branches(&self) -> bool {
        self.chooses_branches.get()
    }

    /// Where the next session's work goes: as explicitly chosen, or on a new branch from the latest
    /// trunk so users never have to manage branches or land on a dirty checkout.
    pub(crate) fn branching(&self) -> Branching {
        self.branching.get().unwrap_or(Branching::New { from: Base::Trunk })
    }

    pub(crate) fn choose_branching(&self, branching: Branching) {
        self.branching.set(Some(branching));
    }

    /// The explicit branch choice kept on this host (`None` means the default: new from trunk).
    pub(crate) fn explicit_branching(&self) -> Option<Branching> {
        self.branching.get_untracked()
    }

    pub(crate) fn set_explicit_branching(&self, branching: Option<Branching>) {
        if self.branching.get_untracked() != branching {
            self.branching.set(branching);
        }
    }

    /// Keeps only repo-agnostic branch choices (`Here`, `New { from: Trunk }`) when switching to
    /// a different repository, dropping choices tied to a specific branch/PR of the previous repo.
    pub(crate) fn portable_branching(branching: Option<Branching>) -> Option<Branching> {
        match branching {
            Some(Branching::Here) => Some(Branching::Here),
            Some(Branching::New { from: Base::Trunk }) => Some(Branching::New { from: Base::Trunk }),
            _ => None,
        }
    }

    pub(super) fn first_repository_id_untracked(&self) -> Option<ProjectId> {
        let chosen = self.chosen.get_untracked();
        self.projects.with_untracked(|all| {
            chosen
                .iter()
                .find_map(|id| all.iter().find(|project| project.id == *id && project.repository))
                .map(|project| project.id.clone())
        })
    }

    pub(super) fn drop_repo_specific_branching_if_repo_changed(&self, prev_repo: Option<ProjectId>) {
        if prev_repo != self.first_repository_id_untracked() {
            let next = Self::portable_branching(self.branching.get_untracked());
            self.set_explicit_branching(next);
        }
    }

    /// Whether a branch there already can be carried on: it goes in the one repository chosen.
    pub(crate) fn can_carry_on(&self) -> bool {
        self.chosen_repositories().len() == 1
    }

    /// What the first repository chosen says of its branches, once it has said it.
    pub(crate) fn branches(&self) -> Option<Branches> {
        let (first, _) = self.first_repository()?;
        self.branches.with(|branches| branches.clone().filter(|branches| branches.project == first))
    }

    /// The first repository chosen, with the branch it has checked out.
    fn first_repository(&self) -> Option<(ProjectId, Option<String>)> {
        let chosen = self.chosen.get();
        self.projects.with(|all| {
            let repository = |id: &ProjectId| all.iter().find(|project| project.id == *id && project.repository);
            chosen.iter().find_map(repository).map(|project| (project.id.clone(), project.branch.clone()))
        })
    }

    /// Asks the first repository chosen about its branches again, as when its menu opens: work
    /// committed since may have given its branch work of its own.
    pub(crate) fn look_branches(&self) {
        if let Some((project, _)) = untracked(|| self.branches_asked()) {
            self.ask(Call::Branches { project });
        }
    }

    /// Asks the first repository chosen about its branches whenever another is chosen or it
    /// switches, so the next session's default knows whether its branch has work of its own.
    /// Repo-specific branch choices are cleared synchronously when the chosen repo changes rather
    /// than here, so background branch refreshes and cross-host switches never clobber a choice.
    pub(super) fn ask_branches_when_chosen(self) {
        let host = self;
        let asked = computed(move || host.branches_asked());
        effect(move || {
            if let Some((project, _)) = asked.get()
                && !host.ended.get_untracked()
            {
                untracked(|| host.ask(Call::Branches { project }));
            }
        });
    }

    fn branches_asked(&self) -> Option<(ProjectId, Option<String>)> {
        self.chooses_branches.get().then(|| self.first_repository()).flatten()
    }

    fn chosen_repositories(&self) -> Vec<String> {
        let chosen = self.chosen.get();
        self.projects.with(|all| {
            let repository = |project: &&Project| project.repository && chosen.contains(&project.id);
            all.iter().filter(repository).map(|project| project.name.clone()).collect()
        })
    }

    pub(crate) fn chosen_names(&self) -> Vec<SharedString> {
        if let Some(cloud) = self.chosen_cloud_repo.get() {
            return vec![remote_short_name(&cloud.repo).into()];
        }
        let chosen = self.chosen.get();
        self.projects.with(|all| {
            let name = |id: &ProjectId| {
                all.iter().find(|project| project.id == *id).map(|project| project.name.clone().into())
            };
            chosen.iter().filter_map(name).collect()
        })
    }

    pub(crate) fn chosen_projects(&self) -> Vec<Project> {
        let chosen = self.chosen.get();
        self.projects
            .with(|all| chosen.iter().filter_map(|id| all.iter().find(|project| project.id == *id).cloned()).collect())
    }

    fn project_branch_by_name(&self, name: &str) -> Option<String> {
        self.projects.with(|all| all.iter().find(|project| project.name == name)?.branch.clone())
    }

    /// The branch checked out in the first folder chosen, the one an agent starts in.
    pub(crate) fn chosen_branch(&self) -> Option<SharedString> {
        let chosen = self.chosen.get();
        self.projects.with(|all| {
            let first = chosen.iter().find_map(|id| all.iter().find(|project| project.id == *id))?;
            first.branch.clone().map(Into::into)
        })
    }

    /// The branch the open session works on in its first folder: its worktree's when it works
    /// apart, or else whatever that folder has checked out now.
    pub(crate) fn open_branch(&self) -> Option<SharedString> {
        let session = self.open_session()?;
        self.branch_of(&session)
    }

    pub(crate) fn session_branch(&self, id: &SessionId) -> Option<SharedString> {
        let session = self.session(id)?;
        self.branch_of(&session)
    }

    fn branch_of(&self, session: &SessionSummary) -> Option<SharedString> {
        let branch = session.worktree_branch.clone().or_else(|| self.project_branch_by_name(session.projects.first()?));
        branch.map(Into::into)
    }

    /// Its projects, in the order it added them.
    pub(crate) fn projects_added(&self) -> Vec<Project> {
        self.projects.get()
    }

    pub(crate) fn written(&self, path: &str) -> SharedString {
        self.home.with(|home| home.as_deref().map_or_else(|| path.to_owned(), |home| from_home(path, home))).into()
    }

    pub(crate) fn work_in(&self, project: &ProjectId) {
        self.work_in_projects(vec![project.clone()]);
    }

    pub(crate) fn work_in_projects(&self, projects: Vec<ProjectId>) {
        batch(|| {
            let prev_repo = self.first_repository_id_untracked();
            let empty = projects.is_empty();
            self.chosen_cloud_repo.set(None);
            self.chosen.set(projects);
            if !empty {
                self.chose_none_explicit.set(false);
            }
            self.drop_repo_specific_branching_if_repo_changed(prev_repo);
        });
    }

    pub(crate) fn chosen_ids(&self) -> Vec<ProjectId> {
        self.chosen.get()
    }

    /// Whether the next session's work goes in `project`, among those chosen.
    pub(crate) fn works_in(&self, project: &ProjectId) -> bool {
        self.chosen.with(|chosen| chosen.contains(project))
    }

    /// Whether no folder or cloud repository is chosen for the next session's work.
    pub(crate) fn chose_none(&self) -> bool {
        self.chosen.with(Vec::is_empty) && self.chosen_cloud_repo.with(Option::is_none)
    }

    /// Whether the person explicitly selected `No project` on this host.
    pub(crate) fn chose_none_explicit(&self) -> bool {
        self.chose_none_explicit.get()
    }

    pub(crate) fn work_in_no_folder(&self) {
        batch(|| {
            let prev_repo = self.first_repository_id_untracked();
            self.chosen.set(Vec::new());
            self.chosen_cloud_repo.set(None);
            self.chose_none_explicit.set(true);
            self.drop_repo_specific_branching_if_repo_changed(prev_repo);
        });
    }

    /// Resolves `session`'s project(s) against this host's known projects.
    pub(crate) fn session_project_ids(&self, session: &SessionSummary) -> Vec<ProjectId> {
        let projects = self.projects.get_untracked();
        if !session.project_paths.is_empty() {
            let mut ids = Vec::new();
            for raw in &session.project_paths {
                let norm = raw.trim_end_matches(['/', '\\']);
                if let Some(proj) = projects.iter().find(|p| p.path.trim_end_matches(['/', '\\']) == norm)
                    && !ids.contains(&proj.id)
                {
                    ids.push(proj.id.clone());
                }
            }
            if !ids.is_empty() {
                return ids;
            }
        }
        let mut ids = Vec::new();
        for name in &session.projects {
            if let Some(proj) = projects.iter().find(|p| &p.name == name)
                && !ids.contains(&proj.id)
            {
                ids.push(proj.id.clone());
            }
        }
        ids
    }

    pub(crate) fn toggle_project(&self, project: &ProjectId) {
        batch(|| {
            let prev_repo = self.first_repository_id_untracked();
            let mut became_empty = false;
            self.chosen_cloud_repo.set(None);
            self.chosen.update(|chosen| {
                match chosen.iter().position(|id| id == project) {
                    Some(at) => drop(chosen.remove(at)),
                    None => chosen.push(project.clone()),
                }
                became_empty = chosen.is_empty();
            });
            self.chose_none_explicit.set(became_empty);
            self.drop_repo_specific_branching_if_repo_changed(prev_repo);
        });
    }

    /// Adds or removes an extra in-place context repository on an open session.
    pub(crate) fn set_session_project(&self, session: &SessionId, project: &ProjectId, include: bool) {
        self.command(Call::SessionProject { session: session.clone(), project: project.clone(), include });
    }

    async fn pick_and_add_folders(self, intent: AddProjectIntent) {
        let dialog =
            file_dialog().title(tr_string("app.host_send.add_folder_title")).button_label(tr_string("common.add"));
        match dialog.open_folder().await {
            Ok(Some(folder)) => self.add_folder_with_intent(folder.to_string_lossy().into_owned(), intent),
            Ok(None) => {}
            Err(why) => {
                self.say(tr_args_string("app.host_send.the_folder_picker_could_not_open_why", &[("why", &why)]))
            }
        }
    }

    pub(crate) fn add_project(&self) {
        self.task((*self).pick_and_add_folders(AddProjectIntent::SelectOnly));
    }

    pub(crate) fn add_project_without_selecting(&self) {
        self.task((*self).pick_and_add_folders(AddProjectIntent::RegisterOnly));
    }

    pub(crate) fn find(&self, query: &str) {
        let (session, projects) = match self.open_session() {
            Some(open) => (Some(open.id), Vec::new()),
            None => (None, self.chosen.get_untracked()),
        };
        if session.is_some() || !projects.is_empty() {
            self.found_query.replace(Some(query.to_owned()));
            self.ask(Call::Find { session, projects, query: query.to_owned() });
        }
    }

    pub(crate) fn found(&self, query: &str) -> Vec<FoundFile> {
        self.found
            .with(|found| found.as_ref().filter(|found| found.query == query).map(|found| found.files.clone()))
            .unwrap_or_default()
    }

    pub(crate) fn listing(&self) -> Option<FolderListing> {
        self.listing.get()
    }

    pub(crate) fn browse(&self, path: Option<String>) {
        self.listing.set(None);
        if !self.ask(Call::Folders { path }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    pub(crate) fn file_listing(&self) -> Option<FileListing> {
        self.file_listing.get()
    }

    pub(crate) fn browse_files(&self, path: Option<String>, show_hidden: bool, sort: BrowseSort) {
        self.file_listing.set(None);
        // The open session rides along at any depth, not only at the quick places, so the host
        // can serve pictured entries' previews from that session's door.
        let session = self.open.get_untracked();
        let asked = Browse { by: Browser::Picker, at: path.clone(), session: session.clone() };
        if self.ask(Call::BrowseFiles { path, session, show_hidden, sort }) {
            self.browse_queue.with(|q| q.push_back(asked));
        } else {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    /// Asks which folders the agents' own apps kept sessions in since `since_ms`.
    pub(crate) fn look_kept(&self, since_ms: u64) {
        self.kept.set(None);
        if !self.ask(Call::Kept { since_ms }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    pub(crate) fn kept(&self) -> Option<Vec<KeptFolder>> {
        self.kept.get()
    }

    pub(crate) fn add_folder(&self, path: String) {
        self.add_folder_with_intent(path, AddProjectIntent::SelectOnly);
    }

    pub(crate) fn add_folder_without_selecting(&self, path: String) {
        self.add_folder_with_intent(path, AddProjectIntent::RegisterOnly);
    }

    fn add_folder_with_intent(&self, path: String, intent: AddProjectIntent) {
        self.adding.set(Some(intent));
        self.command(Call::AddProject { path });
    }

    pub(crate) fn is_open(&self, session: &SessionId) -> bool {
        self.open.with(|open| open.as_ref() == Some(session))
    }

    pub(crate) fn session(&self, session: &SessionId) -> Option<SessionSummary> {
        if let Some(known) = self.session_signal(session).get() {
            return Some(known);
        }
        self.starting.with(|starting| starting.as_ref().filter(|p| p.summary.id == *session).map(|p| p.summary.clone()))
    }

    pub(super) fn leave(&self) {
        self.hide_start();
        if self.open.get_untracked().is_some() {
            self.open_as(None);
        }
    }

    pub(crate) fn flush_draft_for(&self, session: &SessionId) {
        let Some((text, origin)) = self.drafts.take_pending_push(self.place().home(), session) else {
            return;
        };
        if self.ask(Call::Draft { session: session.clone(), text: text.clone(), origin }) {
            self.drafts.mark_pushed(self.place().home(), session, &text);
        }
    }

    pub(crate) fn flush_dirty_drafts(&self) {
        for session in self.drafts.dirty_sessions_for(self.place().home()) {
            self.flush_draft_for(&session);
        }
    }

    pub(super) fn open_as(&self, to: Option<SessionId>) {
        if let Some((_, prev)) = self.drafts.follow(self.place().home(), to.clone()) {
            self.flush_draft_for(&prev);
        }
        self.shells.scope(to.clone());
        if self.tray.with_untracked(Option::is_some) {
            self.tray.set(None);
        }
        if self.started_view.with_untracked(|view| view.as_ref().is_some_and(|(id, _)| to.as_ref() != Some(id))) {
            self.started_view.set(None);
        }
        self.open.set(to.clone());
        if let Some(session) = to {
            self.load_artifacts(&session);
        }
    }

    pub(crate) fn line_of(&self) -> LineOf {
        (self.place().home().clone(), self.open.get())
    }

    pub(crate) fn open(&self, session: &SessionId) {
        if self.open.with_untracked(|open| open.as_ref() == Some(session)) {
            return;
        }
        self.hide_start();
        self.follow(session);
        self.open_as(Some(session.clone()));
    }

    pub(crate) fn is_sending_to(&self, session: &SessionId) -> bool {
        self.pending_sends.with(|all| all.contains_key(session))
            || self.pending_follow_up_messages.with(|all| all.contains_key(session))
    }

    pub(crate) fn prediction(&self) -> Option<SharedString> {
        if self.drafts.quotes().with(|quotes| !quotes.is_empty()) {
            return None;
        }
        let open = self.open_session()?;
        if self.is_sending_to(&open.id) {
            return None;
        }
        prediction_for(&open)
    }

    pub(crate) fn go_back(&self, going: Going) {
        let Some(session) = self.open.get_untracked() else { return };
        let asked = match going {
            Going::Fork { before, words } => {
                self.drafts.hold_for_fork(words.map(|words| words.to_string()));
                self.say(tr("app.host_send.forking"));
                Call::Fork { session, before }
            }
            Going::Rewind { to, files } => Call::Rewind { session, to, then: None, files },
            Going::Edit(to, words) => return self.drafts.edit(to, &words),
            Going::Canvas { .. } | Going::File(_) | Going::Picture { .. } => return,
            Going::PluginCardAction { plugin, card_id, action_id, payload, .. } => Call::PluginCardAction {
                session,
                plugin: plugin.to_string(),
                card_id: card_id.to_string(),
                action_id: action_id.to_string(),
                payload,
            },
            Going::Compact { instructions, mode } => {
                Call::Compact { session, instructions: instructions.map(|s| s.to_string()), mode }
            }
        };
        if !self.ask(asked) {
            self.drafts.hold_for_fork(None);
            self.say(tr("common.host_did_not_hear"));
        }
    }

    fn starting_title(taken: &Unsent) -> String {
        let trimmed = taken.draft.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
        taken.attached.iter().map(|file| file.name().to_string()).collect::<Vec<_>>().join(", ")
    }

    fn worktree_branch_of(branching: &Option<Branching>) -> Option<String> {
        match branching {
            Some(Branching::Existing { branch } | Branching::PullRequest { branch, .. }) => Some(branch.clone()),
            _ => None,
        }
    }

    fn optimistic_summary(
        title: String,
        chosen_names: Vec<SharedString>,
        agent: String,
        worktree_branch: Option<String>,
        now: u64,
    ) -> SessionSummary {
        SessionSummary {
            pinned: false,
            context_usage: None,
            draft: None,
            recovery: None,
            stall_warning: None,
            prepare_failure: None,
            git_work: None,
            project_paths: Vec::new(),
            id: SessionId(STARTING_ID.to_owned()),
            title: title.clone(),
            asked: Some(title),
            projects: chosen_names.into_iter().map(|name| name.to_string()).collect(),
            state: SessionState::Running,
            says: "Starting".to_owned(),
            updated_ms: now,
            settled: false,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: agent.clone(),
            agents: if agent.is_empty() { Vec::new() } else { vec![agent] },
            since_ms: now,
            turns: 1,
            archived: false,
            created_ms: now,
            tasks: Vec::new(),
            ci: None,
            forks: false,
            worktree_branch,
            claims: Vec::new(),
            links: Vec::new(),
            plugin_links: Vec::new(),
            pr_watch: None,
            paused: None,
            from: None,
            role: None,
            team: None,
        }
    }

    pub(super) fn local_attachments(files: &[crate::drafts::DraftAttachment]) -> Vec<timeline::LocalAttachment> {
        files
            .iter()
            .map(|item| match item {
                crate::drafts::DraftAttachment::Local(path) => {
                    let name = item.name();
                    let about = device_files::about(path);
                    let is_dir = about.as_ref().is_some_and(|about| about.folder);
                    let bytes = about.as_ref().filter(|about| !about.folder).map(|about| about.bytes);
                    let is_picture = !is_dir && timeline::is_picture(&name);
                    timeline::LocalAttachment {
                        name,
                        local_path: about.map(|about| about.shown).unwrap_or_default().into(),
                        bytes,
                        is_dir,
                        is_picture,
                    }
                }
                crate::drafts::DraftAttachment::Remote(remote) => {
                    let is_picture = !remote.is_dir && timeline::is_picture(&remote.name);
                    timeline::LocalAttachment {
                        name: remote.name.clone(),
                        local_path: SharedString::default(),
                        bytes: remote.bytes,
                        is_dir: remote.is_dir,
                        is_picture,
                    }
                }
            })
            .collect()
    }

    /// Shows `session` as working on what was just said to it, before the host says so. False when
    /// it works already.
    fn expect_follow_up(&self, session: &SessionId) -> bool {
        let known = self.sessions.with_untracked(|sessions| sessions.iter().find(|s| s.id == *session).cloned());
        let Some(summary) = known.filter(|s| !works(s)) else {
            return false;
        };
        let mut expected = false;
        self.pending_sends.update(|pending| expected = record_pending_send(pending, &summary));
        expected
    }

    fn take_outgoing_send(
        &self,
        text: String,
        open: Option<&SessionId>,
        chosen_names: Vec<SharedString>,
        branching: &Option<Branching>,
    ) -> (Unsent, bool, Option<u64>) {
        batch(|| {
            let taken = self.drafts.take(text);
            self.branching.set(None);
            let mut optimistic_follow_up = false;
            let mut pending_follow_up_message = None;
            if let Some(session_id) = open {
                optimistic_follow_up = self.expect_follow_up(session_id);
                let has_local =
                    taken.attached.iter().any(|item| matches!(item, crate::drafts::DraftAttachment::Local(_)));
                pending_follow_up_message =
                    self.add_pending_follow_up_message(session_id, &taken, self.elsewhere && has_local);
            } else {
                let title = Self::starting_title(&taken);
                if !title.is_empty() {
                    let seq = self.start_seq.with(|seq| {
                        *seq += 1;
                        *seq
                    });
                    let summary = Self::optimistic_summary(
                        title,
                        chosen_names,
                        self.agent.get_untracked().unwrap_or_default(),
                        Self::worktree_branch_of(branching),
                        self.clock().now_ms() as u64,
                    );
                    let starting_id = SessionId(STARTING_ID.to_owned());
                    let has_local =
                        taken.attached.iter().any(|item| matches!(item, crate::drafts::DraftAttachment::Local(_)));
                    let items = Self::local_attachments(&taken.attached);
                    self.pending_first_attachments.update(|pending| {
                        if items.is_empty() {
                            pending.remove(&starting_id);
                        } else {
                            pending.insert(
                                starting_id,
                                timeline::PendingFirstAttachments { items, uploading: self.elsewhere && has_local },
                            );
                        }
                    });
                    self.started_view.set(None);
                    self.starting.set(Some(PendingStart { seq, session: None, summary, shown: true }));
                }
            }
            (taken, optimistic_follow_up, pending_follow_up_message)
        })
    }

    fn partition_pointed(
        pointed: Vec<Pointed>,
        home: &std::path::Path,
    ) -> (Vec<SessionId>, Vec<(icebow_client::Host, SessionId, String)>) {
        let (here, there): (Vec<Pointed>, Vec<Pointed>) = pointed.into_iter().partition(|at| at.home == home);
        let mentions = here.into_iter().map(|at| at.session).collect();
        let remote = there.into_iter().map(|at| (at.host, at.session, at.on.to_string())).collect();
        (mentions, remote)
    }

    /// What the host is told of `files`, handed over to it where it `crosses` to another computer, and
    /// of the sessions `there`, on others.
    async fn fetch_remote_send_inputs(
        self,
        crosses: bool,
        files: Vec<PathBuf>,
        there: Vec<(icebow_client::Host, SessionId, String)>,
    ) -> Result<(Vec<String>, Vec<Brought>), String> {
        let files = if crosses { self.hand_over(files).await? } else { where_they_are(&files) };
        let told = move |(other, session, on): (icebow_client::Host, SessionId, String)| {
            let (title, text) = icebow_client::describe(&other, &session)?;
            Ok(Brought { title, on, text })
        };
        let brought = off_thread(move || there.into_iter().map(told).collect::<Result<Vec<_>, String>>()).await;
        Ok((files, brought.unwrap_or_else(|| Err(tr_string("app.host.that_could_not_be_sent")))?))
    }

    /// Sends `text` with what goes along with it in the Line, which is left empty, and what the
    /// sessions it names (`pointed`) are about. If the host does not take it, it all goes back in
    /// the Line it was said in.
    pub(crate) fn send(&self, text: String, pointed: Vec<Pointed>, providers: Vec<String>) {
        self.send_with_team(text, pointed, providers);
    }

    /// Sends `text`, consuming any active inline New Session [`TeamDraft`] from shared state so
    /// failed sends restore it atomically alongside the message draft. Against hosts without
    /// `Feature::TeamStart`, appends concise team-lead instructions to `text`.
    pub(crate) fn send_with_team(&self, text: String, pointed: Vec<Pointed>, providers: Vec<String>) {
        let (open, home) = (self.open.get_untracked(), self.place().home().clone());
        let starts = open.is_none();
        if starts && untracked(|| self.start_unanswered()) {
            self.say(tr("app.host_send.a_session_is_still_starting_send_this_on"));
            return;
        }
        let chosen_names = if starts { untracked(|| self.chosen_names()) } else { Vec::new() };
        let branching = untracked(|| self.can_branch().then(|| self.branching()));
        let chose = self.branching.get_untracked();
        let team_draft = if starts && self.supports_board.get_untracked() {
            let current = self.team_draft.get_untracked();
            if current.enabled {
                self.team_draft.set(TeamDraft::default());
                Some(current)
            } else {
                None
            }
        } else {
            None
        };
        let (taken, optimistic_follow_up, pending_follow_up_message) =
            self.take_outgoing_send(text, open.as_ref(), chosen_names, &branching);
        let outgoing = Outgoing {
            line: (home.clone(), open.clone()),
            reply: None,
            said: taken.clone(),
            branching: chose,
            team: team_draft.clone(),
            optimistic_follow_up,
            pending_follow_up_message,
            pending_role: None,
            pending_sidecar_message: None,
        };
        let Unsent { draft: mut text, quotes: about, editing, attached, preferred } = taken;
        let (local_files, host_files) = match files_for(&home, attached) {
            Ok(files) => files,
            Err(from) => return self.put_back(outgoing, self.files_elsewhere(&from)),
        };
        let projects = if starts { self.chosen.get_untracked() } else { Vec::new() };
        let repos = if starts && self.supports_managed_repos.get_untracked() {
            self.chosen_cloud_repo.get_untracked().into_iter().collect()
        } else {
            Vec::new()
        };
        let preferred = if starts {
            self.settings.with_untracked(|settings| match settings.as_ref() {
                Some(settings) => {
                    let options = self.new_session_options_of(settings);
                    filter_valid_preferred(preferred, &options)
                }
                None => preferred,
            })
        } else {
            Vec::new()
        };
        let agent = if starts { self.agent.get_untracked() } else { None };
        let team = team_draft.as_ref().map(TeamDraft::to_team_start);
        let wire_team = if starts {
            match team {
                Some(t) if self.supports_team_start.get_untracked() => Some(t),
                Some(t) => {
                    let note = fallback_team_prompt(&t, false);
                    if text.trim().is_empty() {
                        text = note;
                    } else {
                        text = format!("{}\n\n{note}", text.trim_end());
                    }
                    None
                }
                None => None,
            }
        } else {
            None
        };
        let (mentions, there) = Self::partition_pointed(pointed, &home);
        let said = move |files: Vec<String>, brought: Vec<Brought>| {
            let saying = Saying {
                text,
                projects,
                repos,
                session: open.clone(),
                about,
                files,
                host_files,
                mentions,
                providers,
                brought,
                chosen: preferred,
                agent,
                branching,
                team: wire_team,
                ..Saying::default()
            };
            match (editing, open) {
                (Some(to), Some(session)) => Call::Rewind { session, to, then: Some(saying), files: false },
                _ => Call::Send(saying),
            }
        };
        let crosses = self.elsewhere && !local_files.is_empty();
        if !crosses && there.is_empty() {
            return self.give(said(where_they_are(&local_files), Vec::new()), outgoing);
        }
        let sending = self.begin_sending();
        if crosses {
            self.say_sending(local_files.len());
        }
        let host = *self;
        self.task(async move {
            let fetched = host.fetch_remote_send_inputs(crosses, local_files, there).await;
            drop(sending);
            match fetched {
                Ok((files, brought)) => {
                    if starts {
                        let starting_id = SessionId(STARTING_ID.to_owned());
                        if host
                            .pending_first_attachments
                            .with_untracked(|all| all.get(&starting_id).is_some_and(|p| p.uploading))
                        {
                            host.pending_first_attachments.update(|all| {
                                if let Some(entry) = all.get_mut(&starting_id) {
                                    entry.uploading = false;
                                }
                            });
                        }
                    } else if let (Some(session_id), Some(seq)) = (&outgoing.line.1, outgoing.pending_follow_up_message)
                    {
                        host.finish_pending_follow_up_upload(session_id, seq);
                    }
                    host.give(said(files, brought), outgoing);
                }
                Err(why) => host.put_back(outgoing, why),
            }
        });
    }

    /// Promotes an existing solo session into a team lead using its current conversation context.
    /// Against hosts supporting `Feature::TeamStart`, uses `Call::StartTeam` so pending approvals
    /// are never dismissed and the team board opens immediately.
    pub(crate) fn promote_to_team(&self, session: &SessionId, team: icebow_proto::TeamStart) -> bool {
        if !untracked(|| self.connected()) {
            self.say(tr("common.host_did_not_hear"));
            return false;
        }
        let state = untracked(|| self.session(session).map(|s| s.state));
        let call = if self.supports_team_start.get_untracked() {
            Call::StartTeam { session: session.clone(), team }
        } else {
            Call::Send(Saying {
                session: Some(session.clone()),
                text: fallback_team_prompt(&team, true),
                ..Saying::default()
            })
        };
        let asked = self.ask(call);
        if !asked {
            self.say(tr("common.host_did_not_hear"));
        } else if state == Some(SessionState::Waiting) {
            self.say(tr("app.sessions_team.team_ready_waiting_for_approval"));
        }
        asked
    }

    fn files_elsewhere(&self, from: &SharedString) -> String {
        tr_args_string(
            "app.host_send.remove_files_from_from_before_sending_to",
            &[("from", from), ("to", &self.computer_name())],
        )
    }

    fn say_sending(&self, files: usize) {
        self.say(if files == 1 { tr("app.host_send.sending_the_file") } else { tr("app.host_send.sending_the_files") });
    }

    /// Sends `text`, written in the Stage as `reply`, to `session` with what goes along with it,
    /// without opening it or touching the Line. What the host does not take goes back in `reply`.
    pub(crate) fn send_reply(&self, session: &SessionId, text: String, reply: Reply) {
        let home = self.place().home().clone();
        let (said, optimistic_follow_up, pending_follow_up_message) = batch(|| {
            let taken = reply.take(text);
            let optimistic = self.expect_follow_up(session);
            let has_local = taken.attached.iter().any(|item| matches!(item, crate::drafts::DraftAttachment::Local(_)));
            let pending_msg = self.add_pending_follow_up_message(session, &taken, self.elsewhere && has_local);
            (taken, optimistic, pending_msg)
        });
        let Unsent { draft: text, attached, .. } = said.clone();
        let outgoing = Outgoing {
            line: (home.clone(), Some(session.clone())),
            reply: Some(reply),
            said,
            branching: None,
            team: None,
            optimistic_follow_up,
            pending_follow_up_message,
            pending_role: None,
            pending_sidecar_message: None,
        };
        let (local_files, host_files) = match files_for(&home, attached) {
            Ok(files) => files,
            Err(from) => return self.put_back(outgoing, self.files_elsewhere(&from)),
        };
        if self.elsewhere && !local_files.is_empty() {
            self.say_sending(local_files.len());
        }
        let session = Some(session.clone());
        self.give_with_files(local_files, outgoing, move |files| {
            Call::Send(Saying { text, session, files, host_files, ..Saying::default() })
        });
    }

    /// Gives the host `call`, which carries what was said, kept until the host takes it.
    pub(super) fn give(&self, call: Call, outgoing: Outgoing) {
        let mut unqueued = Some(outgoing);
        let sent = self.client.with(|client| {
            client.say_with(call, |said| {
                if let Some(item) = unqueued.take() {
                    self.outgoing.with(|all| drop(all.insert(said, item)));
                }
            })
        });
        if sent.is_none()
            && let Some(item) = unqueued
        {
            self.put_back(item, tr("common.host_did_not_hear"));
        }
    }

    fn put_back_note(&self, session: Option<&SessionId>, shown: bool) -> String {
        match session {
            _ if shown => tr_string("app.host_send.what_you_said_is_back_in_the_line"),
            Some(session) => match untracked(|| self.session(session)) {
                Some(known) => {
                    tr_args_string("app.host_send.what_you_said_to_title_is_back_in_its_li", &[("title", &known.title)])
                }
                None => tr_string("app.host_send.what_you_said_to_that_session_is_back_in"),
            },
            None => tr_string("app.host_send.what_you_said_for_a_new_session_is_back"),
        }
    }

    /// Puts what was said and not sent back in the Line it was said in, with where its new session
    /// was to work, and says why and where it is.
    pub(super) fn put_back(&self, outgoing: Outgoing, why: impl Into<SharedString>) {
        let Outgoing {
            line,
            reply,
            said,
            branching,
            team,
            optimistic_follow_up,
            pending_follow_up_message,
            pending_role,
            pending_sidecar_message,
        } = outgoing;
        let shown = batch(|| {
            if let Some((sidecar_host, sidecar_id, seq)) = pending_sidecar_message {
                sidecar_host.remove_pending_sidecar_message(&sidecar_id, seq);
            }
            if let Some(session) = &line.1 {
                if optimistic_follow_up {
                    self.pending_sends.update(|pending| rollback_pending_send(pending, session));
                }
                if let Some(seq) = pending_follow_up_message {
                    self.remove_pending_follow_up_message(session, seq);
                }
                if let Some(seq) = pending_role {
                    self.remove_pending_role(session, seq);
                }
            } else {
                self.starting.set(None);
                let starting_id = SessionId(STARTING_ID.to_owned());
                if self.pending_first_attachments.with_untracked(|all| all.contains_key(&starting_id)) {
                    self.pending_first_attachments.update(|all| drop(all.remove(&starting_id)));
                }
                if self.branching.get_untracked().is_none() {
                    self.branching.set(branching);
                }
                if let Some(team) = team
                    && !self.team_draft.with_untracked(|d| d.enabled)
                {
                    self.team_draft.set(team);
                }
            }
            match reply {
                Some(reply) => {
                    reply.put_back(said);
                    false
                }
                None => self.drafts.put_back(&line, said),
            }
        });
        let where_it_is = self.put_back_note(line.1.as_ref(), shown);
        self.say(format!("{} {where_it_is}", why.into()));
    }

    pub(crate) fn agents(&self) -> Vec<AgentOffer> {
        let all = self.settings().map(|settings| settings.agents).unwrap_or_default();
        all.into_iter().filter(|agent| agent.found && !agent.disabled).collect()
    }

    pub(crate) fn next_agent(&self) -> Option<String> {
        self.agent.get()
    }

    pub(crate) fn choose_agent(&self, agent: Option<String>) {
        if self.agent.get_untracked() != agent {
            self.drafts.clear_preferred_for(self.place().home());
            self.agent.set(agent);
        }
    }

    /// Active new-session provider id on this host (explicit choice, else host default `taking`),
    /// untracked.
    pub(crate) fn effective_new_session_agent_id(&self) -> Option<String> {
        let agents = untracked(|| self.agents());
        if let Some(chosen) = self.agent.get_untracked()
            && agents.iter().any(|a| a.id == chosen)
        {
            return Some(chosen);
        }
        let usual = self.settings.with_untracked(|s| s.as_ref().and_then(|st| st.taking.clone()))?;
        agents.into_iter().find(|a| a.name == usual).map(|a| a.id)
    }

    /// Effective `(option_id, value)` pairs for this host's active new-session provider (combining
    /// draft overrides with persisted defaults), untracked.
    pub(crate) fn effective_new_session_options(&self) -> Vec<Chosen> {
        let preferred = self.drafts.preferred_for(self.place().home());
        let options = self
            .settings
            .with_untracked(|settings| settings.as_ref().map(|s| self.new_session_options_of(s)).unwrap_or_default());
        if options.is_empty() {
            return preferred;
        }
        options
            .iter()
            .filter_map(|opt| {
                let valid =
                    |val: &String| opt.choices.is_empty() || opt.choices.iter().any(|choice| choice.value == *val);
                let own = preferred.iter().find(|c| c.id == opt.id).map(|c| c.value.clone()).filter(valid);
                let usual = Some(opt.chosen.clone()).filter(|v| !v.is_empty()).filter(valid);
                let effective = own.or(usual).unwrap_or_else(|| opt.current.clone());
                (!effective.is_empty()).then(|| Chosen { id: opt.id.clone(), value: effective })
            })
            .collect()
    }

    /// Carries `agent_id` and compatible `carried_options` onto this host as draft overrides
    /// without mutating this host's persisted settings. No-op when `agent_id` is not enabled here.
    pub(crate) fn apply_carried_agent(&self, agent_id: &str, carried_options: &[Chosen]) {
        let agents = untracked(|| self.agents());
        if !agents.iter().any(|a| a.id == agent_id) {
            return;
        }
        let usual = self.settings.with_untracked(|s| s.as_ref().and_then(|st| st.taking.clone()));
        let usual_id = agents.into_iter().find(|a| Some(&a.name) == usual.as_ref()).map(|a| a.id);
        let next_agent = Some(agent_id.to_owned()).filter(|id| Some(id) != usual_id.as_ref());
        self.choose_agent(next_agent);
        let home = self.place().home().clone();
        self.drafts.clear_preferred_for(&home);
        let options = self
            .settings
            .with_untracked(|settings| settings.as_ref().map(|s| self.new_session_options_of(s)).unwrap_or_default());
        for carried in carried_options {
            let Some(opt) = options.iter().find(|o| o.id == carried.id) else {
                if options.is_empty() {
                    self.drafts.prefer_for(&home, &carried.id, &carried.value);
                }
                continue;
            };
            let valid = opt.choices.is_empty() || opt.choices.iter().any(|c| c.value == carried.value);
            if !valid {
                continue;
            }
            let target_default = if !opt.chosen.is_empty() { &opt.chosen } else { &opt.current };
            if carried.value != *target_default {
                self.drafts.prefer_for(&home, &carried.id, &carried.value);
            }
        }
    }

    /// Goes on with the agent `id` in the open session, which is told what came before, set to
    /// `model` when one was picked with it. A turn the session is in stops for it to go on with.
    pub(crate) fn switch_agent(&self, id: &str, model: Option<Chosen>) {
        let Some(session) = self.open.get_untracked() else { return };
        let open = untracked(|| self.open_session());
        let agents = untracked(|| self.agents());
        let has_it =
            open.as_ref().is_some_and(|open| agents.iter().any(|agent| agent.id == id && agent.name == open.agent));
        if !has_it {
            let interrupt = open.is_some_and(|open| works(&open));
            // The new agent begins at once, so its model goes with the switch, not after it.
            let chosen = model.iter().filter(|_| interrupt).cloned().collect();
            self.command(Call::SwitchAgent { session, agent: id.to_owned(), resume: false, interrupt, chosen });
            if interrupt {
                return;
            }
        }
        if let Some(model) = model {
            self.prefer(&model.id, &model.value);
        }
    }

    /// Whether the open session can go on with another agent now. An older host switches it only
    /// between turns.
    pub(crate) fn can_switch_agent(&self) -> bool {
        self.switches_mid_turn.get() || !self.open_session().is_some_and(|open| works(&open))
    }

    /// Whether taking another agent now would stop a turn of the open session for it to go on with. A
    /// plan that waits for the person's word is kept for them to answer to the new agent instead.
    pub(crate) fn switching_interrupts(&self) -> bool {
        let plan_waits = |open: &SessionSummary| open.request.as_ref().is_some_and(|asked| asked.plan.is_some());
        self.open_session().is_some_and(|open| works(&open) && !plan_waits(&open))
    }

    pub(super) fn new_session_options_of(&self, settings: &HostSettings) -> Vec<AgentOption> {
        options_for_agent(settings, None, self.agent.get_untracked().as_deref())
    }

    pub(super) fn draft_option_for_setting_key<'a>(&self, key: &'a str) -> Option<&'a str> {
        let rest = key.strip_prefix("option:")?;
        let selected_agent = self.agent.get_untracked();
        if let Some((agent_id, option_id)) = rest.split_once(':') {
            if selected_agent.as_deref() == Some(agent_id) {
                return Some(option_id);
            }
            if selected_agent.is_none() {
                let matches_usual = self.settings.with_untracked(|settings| {
                    let Some(settings) = settings.as_ref() else { return false };
                    settings
                        .agents
                        .iter()
                        .any(|agent| agent.id == agent_id && Some(&agent.name) == settings.taking.as_ref())
                });
                if matches_usual {
                    return Some(option_id);
                }
            }
            None
        } else if selected_agent.is_none() {
            Some(rest)
        } else {
            None
        }
    }

    pub(crate) fn agent_options(&self) -> Vec<AgentOption> {
        let Some(settings) = self.settings() else { return Vec::new() };
        let open = self.open_session();
        let chosen = if open.is_none() { self.agent.get() } else { None };
        options_for_agent(&settings, open.as_ref().map(|session| session.agent.as_str()), chosen.as_deref())
    }

    /// What the agent working on `session` offers to choose, such as its model.
    pub(crate) fn options_of(&self, session: &SessionSummary) -> Vec<AgentOption> {
        self.settings().map(|all| options_for_agent(&all, Some(&session.agent), None)).unwrap_or_default()
    }

    pub(crate) fn agent_commands(&self) -> Vec<AgentCommand> {
        let mut base = self
            .settings()
            .map(|settings| {
                let open = self.open_session();
                let chosen = if open.is_none() { self.agent.get() } else { None };
                commands_for_agent(&settings, open.as_ref().map(|session| session.agent.as_str()), chosen.as_deref())
            })
            .unwrap_or_default();
        for plugin in self.enabled_plugins() {
            let pname = plugin_name(&plugin.id, &plugin.name);
            for cmd in plugin.commands {
                if !base.iter().any(|existing| existing.name.eq_ignore_ascii_case(&cmd.name)) {
                    let desc = plugin_command_description(&plugin.id, &cmd.name, &cmd.description);
                    let about = if desc.is_empty() { format!("[{pname}]") } else { format!("{desc} \u{00b7} {pname}") };
                    base.push(AgentCommand { name: cmd.name, about, hint: cmd.hint });
                }
            }
        }
        base
    }

    pub(crate) fn preferred(&self) -> Vec<Chosen> {
        match self.open_session() {
            Some(open) => open.chosen,
            None => self.drafts.preferred(),
        }
    }

    pub(crate) fn prefer(&self, option: &str, value: &str) {
        if let Some(session) = self.open.get_untracked() {
            let asks = Call::Prefer { session, option: option.to_owned(), value: value.to_owned() };
            if !self.ask(asks) {
                self.say(tr("common.host_did_not_hear"));
            }
            return;
        }
        let (allowed, should_persist) = self.settings.with_untracked(|settings| {
            let Some(settings) = settings.as_ref() else { return (true, false) };
            let options = self.new_session_options_of(settings);
            if options.is_empty() {
                return (true, false);
            }
            let Some(offered) = options.iter().find(|o| o.id == option) else { return (false, false) };
            let valid =
                value.is_empty() || offered.choices.is_empty() || offered.choices.iter().any(|c| c.value == value);
            let persist = (value.is_empty() || offered.choices.iter().any(|c| c.value == value))
                && !is_plan_mode_choice(offered, value);
            (valid, valid && persist)
        });
        if !allowed {
            return;
        }
        self.drafts.prefer_for(self.place().home(), option, value);
        if should_persist {
            let key = match self.agent.get_untracked() {
                Some(agent) => format!("option:{agent}:{option}"),
                None => format!("option:{option}"),
            };
            let _ = self.ask(Call::Set { key, value: value.to_owned() });
        }
    }

    pub(crate) fn choose(&self, session: &SessionId, request: &str, choice: &str) {
        self.command(Call::Choose {
            session: session.clone(),
            request: request.to_owned(),
            choice: choice.to_owned(),
            override_agent: None,
            override_chosen: Vec::new(),
        });
    }

    pub(crate) fn stop(&self, session: &SessionId) {
        self.command(Call::Stop { session: session.clone() });
    }

    fn remove_last_quiet_send(&self, session: &SessionId) {
        self.quiet_sends.with(|all| {
            if let Some(at) = all.iter().rposition(|id| id == session) {
                all.remove(at);
            }
        });
    }

    /// Sends a plain follow-up message directly to `session` without disturbing the main open
    /// session or its Line draft.
    pub(crate) fn send_to(&self, session: &SessionId, text: String) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        let saying = Saying { text: trimmed.to_owned(), session: Some(session.clone()), ..Saying::default() };
        self.quiet_sends.with(|all| all.push(session.clone()));
        if !self.ask(Call::Send(saying)) {
            self.remove_last_quiet_send(session);
            self.say(tr("common.host_did_not_hear"));
            return false;
        }
        true
    }

    /// Dismisses the pending PR Watch offer on `session`, clearing it optimistically in the local
    /// session summary so the offer card disappears immediately without waiting on round-trips.
    pub(crate) fn dismiss_pr_offer(&self, session: &SessionId) -> bool {
        if !self.ask(Call::GitHubDismissOffer { session: session.clone() }) {
            self.say(tr("common.host_did_not_hear"));
            return false;
        }
        if self.sessions.with_untracked(|all| {
            all.iter().any(|s| s.id == *session && s.pr_watch.as_ref().is_some_and(|w| w.pending_offer.is_some()))
        }) {
            batch(|| {
                self.sessions.update(|all| {
                    if let Some(summary) = all.iter_mut().find(|s| s.id == *session)
                        && let Some(watch) = summary.pr_watch.as_mut()
                    {
                        watch.pending_offer = None;
                    }
                });
                let updated = self.sessions.with_untracked(|all| all.iter().find(|s| s.id == *session).cloned());
                if let Some(sig) = self.session_by_id.with(|all| all.get(session).copied()) {
                    sig.set(updated);
                }
                self.bump_timeline_rev(session);
            });
        }
        true
    }

    pub(crate) fn github(&self) -> Signal<GitHubCache> {
        self.github
    }

    /// The time on this host's own clock, told anew every half a minute or so.
    pub(crate) fn now_ms(&self) -> f64 {
        self.now_ms.get()
    }

    pub(crate) fn tz_offset_mins(&self) -> i16 {
        self.settings.with(|s| s.as_ref().map_or(0, |st| st.tz_offset_mins))
    }

    /// The clock the times this host tells are of.
    pub(crate) fn clock(&self) -> HostClock {
        HostClock::new(self.clock_ahead_ms)
    }

    fn enabled_plugins(&self) -> Vec<PluginSummary> {
        self.settings.with(|s| {
            s.as_ref().map(|st| st.plugins.iter().filter(|p| p.enabled).cloned().collect()).unwrap_or_default()
        })
    }

    /// Reads plugin `id` as this host tells of it.
    pub(crate) fn with_plugin<T>(&self, id: &str, read: impl FnOnce(&PluginSummary) -> T) -> Option<T> {
        self.settings.with(|s| s.as_ref()?.plugins.iter().find(|p| p.id == id).map(read))
    }

    /// Finds an enabled plugin's forge declaration matching `host`.
    pub(crate) fn plugin_forge(&self, host: &str) -> Option<icebow_proto::PluginForgeSummary> {
        let target = host.trim();
        if target.is_empty() {
            return None;
        }
        self.enabled_plugins().into_iter().flat_map(|p| p.forges).find(|f| f.host.eq_ignore_ascii_case(target))
    }

    /// Human-readable forge name for `(kind, host)`, resolving plugin-provided code hosts from
    /// enabled `PluginSummary.forges`.
    pub(crate) fn forge_display_name(&self, kind: icebow_proto::ForgeKind, host: &str) -> String {
        if kind == icebow_proto::ForgeKind::Plugin {
            if let Some(found) = self.plugin_forge(host)
                && !found.name.trim().is_empty()
            {
                return found.name;
            }
            if !host.trim().is_empty() {
                return host.trim().to_owned();
            }
        }
        kind.display_name().to_owned()
    }

    /// Pull/merge request abbreviation (`PR`, `MR`, or a plugin's custom term) for `(kind, host)`.
    #[allow(dead_code)]
    pub(crate) fn forge_pr_term(&self, kind: icebow_proto::ForgeKind, host: &str) -> String {
        if kind == icebow_proto::ForgeKind::Plugin
            && let Some(found) = self.plugin_forge(host)
            && !found.pr_term.trim().is_empty()
        {
            return found.pr_term;
        }
        kind.pr_term().to_owned()
    }

    fn has_plugin_source(&self, prefix_lc: &str) -> bool {
        self.enabled_plugins().iter().any(|p| p.sources.iter().any(|s| s.prefix == prefix_lc))
    }

    fn normalize_source_query(prefix: &str, query: &str) -> (String, String) {
        (prefix.trim().to_ascii_lowercase(), query.to_owned())
    }

    fn dispatch_source_query(self, prefix_lc: String, query: String, seq: u64) {
        if self.ended.get_untracked() || self.source_query_seq.get_untracked() != seq {
            return;
        }
        let session = self.open.get_untracked();
        let _ = self.ask(Call::QueryPluginSource { prefix: prefix_lc, query, session });
    }

    /// Schedules a debounced `Call::QueryPluginSource` for `@<prefix>:<query>`.
    pub(crate) fn query_plugin_source(&self, prefix: &str, query: &str) {
        let (prefix_lc, query_clean) = Self::normalize_source_query(prefix, query);
        if !self.has_plugin_source(&prefix_lc) {
            return;
        }
        let seq = self.source_query_seq.get_untracked().wrapping_add(1);
        self.source_query_seq.set(seq);
        let host = *self;
        self.owner.run(|| {
            drop(spawn(async move {
                timer(LOOK_AFTER).await;
                host.dispatch_source_query(prefix_lc, query_clean, seq);
            }));
        });
    }

    /// Reads autocomplete items strictly matching `(prefix, query)` for an enabled plugin source.
    /// Returns `None` when `prefix` does not belong to any enabled plugin source.
    pub(crate) fn read_plugin_source(&self, prefix: &str, query: &str) -> Option<Vec<PluginSourceItem>> {
        let (prefix_lc, query_clean) = Self::normalize_source_query(prefix, query);
        if !self.has_plugin_source(&prefix_lc) {
            return None;
        }
        let items = self
            .source_items
            .get()
            .filter(|(ans_prefix, ans_query, _)| ans_prefix == &prefix_lc && ans_query == &query_clean)
            .map(|(_, _, list)| list)
            .unwrap_or_default();
        Some(items)
    }

    pub(crate) fn plugin_update_preview(&self) -> Option<icebow_proto::PluginUpdatePreview> {
        self.plugin_update_preview.get()
    }

    pub(crate) fn clear_plugin_update_preview(&self) {
        self.plugin_update_preview.set(None);
    }

    pub(crate) fn preview_commands(&self) -> Vec<IncomingPreviewCommand> {
        self.preview_commands.get()
    }

    pub(crate) fn reply_preview(&self, request_id: String, ok: bool, result: serde_json::Value) {
        let _ = self.ask(Call::PreviewReply { request_id, ok, result });
    }

    pub(crate) fn report_preview_status(&self, open: bool, url: Option<String>) {
        let _ = self.ask(Call::PreviewStatus { open, url });
    }
}

fn prediction_for(open: &SessionSummary) -> Option<SharedString> {
    if open.pr_watch.as_ref().and_then(|watch| watch.pending_offer.as_ref()).is_some_and(|offer| {
        !matches!(offer, icebow_proto::PrOffer::ResolveConflicts { .. } | icebow_proto::PrOffer::Unknown)
    }) {
        return None;
    }
    (open.state == SessionState::Done).then(|| open.next.clone()).flatten().map(Into::into)
}

/// Whether picking `value` for `option` selects a one-off planning mode (such as `plan`) that
/// should apply only to the session being composed instead of becoming the host's default for all
/// future new sessions.
fn is_plan_mode_choice(option: &AgentOption, value: &str) -> bool {
    let cat = option.category.to_ascii_lowercase();
    let id = option.id.to_ascii_lowercase();
    let name = option.name.to_ascii_lowercase();
    let is_mode = cat == "mode"
        || id == "mode"
        || id.contains("permission")
        || id.contains("approval")
        || name == "mode"
        || name.contains("permission")
        || name.contains("approval");
    is_mode && value.to_ascii_lowercase().contains("plan")
}

/// Resolves the options belonging to the open session's agent (or the selected/default new-session
/// agent), never falling back to a different provider's `settings.options`.
pub(super) fn options_for_agent(
    settings: &HostSettings,
    open_agent: Option<&str>,
    chosen_agent: Option<&str>,
) -> Vec<AgentOption> {
    if let Some(open_name) = open_agent {
        if settings.taking.as_deref() == Some(open_name) {
            return settings.options.clone();
        }
        return settings
            .agents
            .iter()
            .find(|agent| agent.name == open_name)
            .map(|agent| agent.options.clone())
            .unwrap_or_default();
    }
    if let Some(chosen) = chosen_agent
        && let Some(agent) = settings.agents.iter().find(|agent| agent.id == chosen && agent.found && !agent.disabled)
    {
        return if settings.taking.as_deref() == Some(agent.name.as_str()) {
            settings.options.clone()
        } else {
            agent.options.clone()
        };
    }
    settings.options.clone()
}

fn commands_for_agent(
    settings: &HostSettings,
    open_agent: Option<&str>,
    chosen_agent: Option<&str>,
) -> Vec<AgentCommand> {
    if let Some(open_name) = open_agent {
        if settings.taking.as_deref() == Some(open_name) {
            return settings.commands.clone();
        }
        return settings
            .agents
            .iter()
            .find(|agent| agent.name == open_name)
            .map(|agent| agent.commands.clone())
            .unwrap_or_default();
    }
    if let Some(chosen) = chosen_agent
        && let Some(agent) = settings.agents.iter().find(|agent| agent.id == chosen && agent.found && !agent.disabled)
    {
        return if settings.taking.as_deref() == Some(agent.name.as_str()) {
            settings.commands.clone()
        } else {
            agent.commands.clone()
        };
    }
    settings.commands.clone()
}

pub(super) fn filter_valid_preferred(preferred: Vec<Chosen>, options: &[AgentOption]) -> Vec<Chosen> {
    if options.is_empty() {
        return preferred;
    }
    preferred
        .into_iter()
        .filter(|chosen| {
            options.iter().any(|opt| {
                opt.id == chosen.id
                    && (opt.choices.is_empty() || opt.choices.iter().any(|choice| choice.value == chosen.value))
            })
        })
        .collect()
}

/// Compact fallback instructions used when talking to an older host that supports `board` but does
/// not yet advertise `Feature::TeamStart`.
fn fallback_team_prompt(team: &icebow_proto::TeamStart, promoting: bool) -> String {
    let lead = if promoting {
        "Continue from this session as a team lead using the team board (`board`) and `start_session`."
    } else {
        "Work as a team lead using the team board (`board`) and `start_session`."
    };
    if team.members.is_empty() {
        return format!("{lead} Plan tasks on the board and spin up teammates as needed.");
    }
    let parts: Vec<String> = team
        .members
        .iter()
        .map(|m| {
            let who = if !m.agent_name.trim().is_empty() { m.agent_name.trim() } else { m.agent.trim() };
            let mut desc = who.to_owned();
            if let Some(model) = m.model.as_deref().filter(|s| !s.trim().is_empty()) {
                desc.push_str(&format!(" ({model})"));
            }
            if let Some(effort) = m.effort.as_deref().filter(|s| !s.trim().is_empty()) {
                desc.push_str(&format!(" [{effort}]"));
            }
            if let Some(comp) = m.computer.as_deref().filter(|s| !s.trim().is_empty()) {
                desc.push_str(&format!(" on {comp}"));
            }
            if m.worktree {
                desc.push_str(" [new worktree]");
            }
            if !m.focus.trim().is_empty() {
                desc.push_str(&format!(": {}", m.focus.trim()));
            }
            desc
        })
        .collect();
    format!("{lead} Coordinate these teammates: {}.", parts.join("; "))
}

#[cfg(test)]
mod tests;
