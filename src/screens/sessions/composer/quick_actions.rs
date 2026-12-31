//! Contextual git shipping quick actions and user-pinned `/spells` shown above the Line when a
//! resting session has unshipped git work or pinned slash commands.

use icebow_proto::{
    AgentCommand, CiState, GitWork, PrOffer, SessionState, SessionSummary, SidecarAccess, valid_pinned_spell,
};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    i18n::{tr, tr_args},
    screens::github,
    timeline::on_its_way,
    ui::{Icon, LineField, QuickAction, QuickActionKind, QuickActionsBar},
};

/// Maximum number of quick-action pills shown above the Line at once (git actions + pinned spells).
pub(super) const MAX_QUICK_ACTIONS: usize = 3;

fn send_action(id: &str, glyph: Icon, label: SharedString, spoken: SharedString, prompt: &str) -> QuickAction {
    QuickAction {
        id: id.to_owned().into(),
        glyph,
        label,
        spoken,
        prompt: prompt.to_owned().into(),
        tip: prompt.to_owned().into(),
        kind: QuickActionKind::Send,
    }
}

fn commit_and_open_pr() -> QuickAction {
    send_action(
        "commit-open-pr",
        Icon::PullRequest,
        tr("app.sessions_composer.quick_commit_and_open_pr"),
        tr("app.sessions_composer.quick_commit_and_open_pr_spoken"),
        "Commit the changes and open a pull request.",
    )
}

fn commit_and_push() -> QuickAction {
    send_action(
        "commit-push",
        Icon::Branch,
        tr("app.sessions_composer.quick_commit_and_push"),
        tr("app.sessions_composer.quick_commit_and_push_spoken"),
        "Commit the changes and push.",
    )
}

fn push_and_open_pr() -> QuickAction {
    send_action(
        "push-open-pr",
        Icon::PullRequest,
        tr("app.sessions_composer.quick_push_and_open_pr"),
        tr("app.sessions_composer.quick_push_and_open_pr_spoken"),
        "Push this branch and open a pull request.",
    )
}

fn push_only() -> QuickAction {
    send_action(
        "push",
        Icon::Branch,
        tr("app.sessions_composer.quick_push"),
        tr("app.sessions_composer.quick_push_spoken"),
        "Push this branch.",
    )
}

fn commit_only() -> QuickAction {
    send_action(
        "commit",
        Icon::Check,
        tr("app.sessions_composer.quick_commit"),
        tr("app.sessions_composer.quick_commit_spoken"),
        "Commit the changes.",
    )
}

fn branch_and_pr(dirty: bool) -> QuickAction {
    let prompt = if dirty {
        "Create a new branch for these changes, commit, push, and open a pull request."
    } else {
        "Move these commits onto a new branch, push, and open a pull request."
    };
    send_action(
        "branch-pr",
        Icon::PullRequest,
        tr("app.sessions_composer.quick_branch_and_pr"),
        tr("app.sessions_composer.quick_branch_and_pr_spoken"),
        prompt,
    )
}

fn spell_action(command: &AgentCommand) -> QuickAction {
    let needs_args = !command.hint.trim().is_empty();
    let label = SharedString::from(format!("/{}", command.name));
    let (spoken, prompt, kind) = if needs_args {
        (
            tr_args("app.sessions_composer.quick_insert_spell_spoken", &[("name", &command.name)]),
            SharedString::from(format!("/{} ", command.name)),
            QuickActionKind::Fill,
        )
    } else {
        (
            tr_args("app.sessions_composer.quick_run_spell_spoken", &[("name", &command.name)]),
            SharedString::from(format!("/{}", command.name)),
            QuickActionKind::Send,
        )
    };
    let about = command.about.trim();
    let hint = command.hint.trim();
    let tip = match (about.is_empty(), hint.is_empty()) {
        (true, true) => spoken.clone(),
        (true, false) => SharedString::from(format!("/{} {hint}", command.name)),
        (false, true) => SharedString::from(about.to_owned()),
        (false, false) => SharedString::from(format!("{about} \u{00b7} /{} {hint}", command.name)),
    };
    QuickAction {
        id: SharedString::from(format!("spell-{}", command.name)),
        glyph: Icon::Terminal,
        label,
        spoken,
        prompt,
        tip,
        kind,
    }
}

fn git_actions_for_work(work: GitWork, has_open_pr: bool) -> Vec<QuickAction> {
    if !work.has_unshipped() {
        return Vec::new();
    }
    match (work.dirty, work.unpushed, work.on_trunk, work.has_remote, work.has_forge, has_open_pr) {
        // Feature / worktree branch with uncommitted edits.
        (true, _, false, true, true, false) => vec![commit_and_open_pr(), commit_only()],
        (true, _, false, true, _, _) => vec![commit_and_push(), commit_only()],
        (true, _, false, false, _, _) => vec![commit_only()],
        // Feature / worktree branch with clean tree and unpushed commits.
        (false, true, false, true, true, false) => vec![push_and_open_pr(), push_only()],
        (false, true, false, true, _, _) => vec![push_only()],
        // Default branch (main / master / trunk) with uncommitted edits.
        (true, _, true, true, true, _) => vec![commit_only(), branch_and_pr(true)],
        (true, _, true, true, false, _) => vec![commit_only(), commit_and_push()],
        (true, _, true, false, _, _) => vec![commit_only()],
        // Default branch with clean tree and unpushed commits.
        (false, true, true, true, true, _) => vec![push_only(), branch_and_pr(false)],
        (false, true, true, true, false, _) => vec![push_only()],
        _ => Vec::new(),
    }
}

/// Derives the combined quick-action pills for a resting session: state-aware git shipping actions
/// first (when writable and unshipped work exists), followed by available pinned `/spells` up to
/// [`MAX_QUICK_ACTIONS`].
pub(super) fn session_quick_actions(
    session: &SessionSummary,
    has_open_pr: bool,
    pinned_spells: &[String],
    available_commands: &[AgentCommand],
) -> Vec<QuickAction> {
    if session.state != SessionState::Done || session.settled || session.archived {
        return Vec::new();
    }
    if session.request.is_some() || session.paused.is_some() || session.prepare_failure.is_some() {
        return Vec::new();
    }
    if session
        .ci
        .as_ref()
        .is_some_and(|ci| matches!(ci.state, CiState::Offered | CiState::PrOffered | CiState::PrOpening))
    {
        return Vec::new();
    }
    if session
        .pr_watch
        .as_ref()
        .and_then(|watch| watch.pending_offer.as_ref())
        .is_some_and(|offer| !matches!(offer, PrOffer::ResolveConflicts { .. } | PrOffer::Unknown))
    {
        return Vec::new();
    }

    let read_only = session.role.as_ref().is_some_and(|role| role.access == SidecarAccess::ReadOnly);
    let mut actions = if !read_only && let Some(work) = session.git_work {
        git_actions_for_work(work, has_open_pr)
    } else {
        Vec::new()
    };

    for pinned in pinned_spells {
        if actions.len() >= MAX_QUICK_ACTIONS {
            break;
        }
        let clean = pinned.trim().strip_prefix('/').unwrap_or(pinned.trim());
        if !valid_pinned_spell(clean) {
            continue;
        }
        if let Some(cmd) = available_commands.iter().find(|cmd| cmd.name.eq_ignore_ascii_case(clean)) {
            let item = spell_action(cmd);
            if !actions.iter().any(|existing| existing.id == item.id) {
                actions.push(item);
            }
        }
    }

    actions.truncate(MAX_QUICK_ACTIONS);
    actions
}

/// Quiet contextual quick-action pills mounted above the Line for the open session.
pub(super) fn bar(
    desk: Desk,
    field: LineField,
    phone: bool,
    nudge_visible: impl Fn() -> bool + Copy + 'static,
    voice_active: impl Fn() -> bool + Copy + 'static,
    on_send: impl Fn(String) + Copy + 'static,
) -> impl IntoElement {
    let actions = move || {
        let host = desk.current();
        let Some(session) = host.open_session() else {
            return Vec::new();
        };
        if !host.can_send() || host.is_sending_to(&session.id) || on_its_way(&session) {
            return Vec::new();
        }
        if nudge_visible() || voice_active() {
            return Vec::new();
        }
        if phone && keyboard_height().0 > 0.0 {
            return Vec::new();
        }
        let drafts = desk.drafts();
        if !drafts.draft().with(|text| text.trim().is_empty())
            || drafts.has_attached()
            || drafts.quotes().with(|quotes| !quotes.is_empty())
            || drafts.editing().with(Option::is_some)
            || drafts.waiting().with(Option::is_some)
            || drafts.offered().with(Option::is_some)
        {
            return Vec::new();
        }
        let has_open_pr = github::has_open_pull_request(&session);
        let pinned = desk.pinned_spells();
        let commands = if pinned.is_empty() { Vec::new() } else { desk.usable_commands() };
        session_quick_actions(&session, has_open_pr, &pinned, &commands)
    };
    QuickActionsBar {
        actions,
        on_run: move |action: &QuickAction| match action.kind {
            QuickActionKind::Send => on_send(action.prompt.to_string()),
            QuickActionKind::Fill => {
                desk.drafts().draft().set(action.prompt.to_string());
                desk.reset_offered();
                field.focus();
            }
        },
    }
    .build()
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Ci, PrWatchState, SessionId, SessionSidecar};

    use super::*;
    use crate::screens::sessions::inbox::gone;

    fn resting_with(work: Option<GitWork>) -> SessionSummary {
        SessionSummary {
            state: SessionState::Done,
            settled: false,
            git_work: work,
            ..gone(&SessionId("w-qa0001".into()))
        }
    }

    fn cmd(name: &str, about: &str, hint: &str) -> AgentCommand {
        AgentCommand { name: name.into(), about: about.into(), hint: hint.into() }
    }

    fn ids(actions: Vec<QuickAction>) -> Vec<String> {
        actions.into_iter().map(|a| a.id.to_string()).collect()
    }

    #[test]
    fn dirty_feature_branch_offers_commit_and_open_pr_or_commit_and_push_when_pr_open() {
        let work = GitWork { dirty: true, unpushed: false, on_trunk: false, has_remote: true, has_forge: true };
        let session = resting_with(Some(work));
        assert_eq!(ids(session_quick_actions(&session, false, &[], &[])), vec!["commit-open-pr", "commit"]);
        assert_eq!(ids(session_quick_actions(&session, true, &[], &[])), vec!["commit-push", "commit"]);
    }

    #[test]
    fn clean_unpushed_feature_branch_offers_push_and_open_pr_or_push_when_pr_open() {
        let work = GitWork { dirty: false, unpushed: true, on_trunk: false, has_remote: true, has_forge: true };
        let session = resting_with(Some(work));
        assert_eq!(ids(session_quick_actions(&session, false, &[], &[])), vec!["push-open-pr", "push"]);
        assert_eq!(ids(session_quick_actions(&session, true, &[], &[])), vec!["push"]);
    }

    #[test]
    fn default_branch_offers_safe_local_or_branch_pr_actions() {
        let dirty_trunk = GitWork { dirty: true, unpushed: false, on_trunk: true, has_remote: true, has_forge: true };
        assert_eq!(
            ids(session_quick_actions(&resting_with(Some(dirty_trunk)), false, &[], &[])),
            vec!["commit", "branch-pr"]
        );

        let unpushed_trunk =
            GitWork { dirty: false, unpushed: true, on_trunk: true, has_remote: true, has_forge: true };
        assert_eq!(
            ids(session_quick_actions(&resting_with(Some(unpushed_trunk)), false, &[], &[])),
            vec!["push", "branch-pr"]
        );

        let local_only = GitWork { dirty: true, unpushed: false, on_trunk: true, has_remote: false, has_forge: false };
        assert_eq!(ids(session_quick_actions(&resting_with(Some(local_only)), false, &[], &[])), vec!["commit"]);
    }

    #[test]
    fn non_forge_remote_offers_push_without_pr() {
        let dirty = GitWork { dirty: true, unpushed: false, on_trunk: false, has_remote: true, has_forge: false };
        assert_eq!(
            ids(session_quick_actions(&resting_with(Some(dirty)), false, &[], &[])),
            vec!["commit-push", "commit"]
        );

        let unpushed = GitWork { dirty: false, unpushed: true, on_trunk: false, has_remote: true, has_forge: false };
        assert_eq!(ids(session_quick_actions(&resting_with(Some(unpushed)), false, &[], &[])), vec!["push"]);
    }

    #[test]
    fn pinned_spells_fill_remaining_slots_respect_availability_and_choose_send_vs_fill() {
        let available = vec![
            cmd("review", "Review changes", ""),
            cmd("linear-triage", "Triage an issue", "[issue-id]"),
            cmd("test", "Run test suite", ""),
        ];
        let pinned = vec!["review".into(), "linear-triage".into(), "missing".into(), "test".into()];

        // Clean repo: pinned available spells appear up to MAX_QUICK_ACTIONS (3).
        let clean_actions = session_quick_actions(&resting_with(None), false, &pinned, &available);
        assert_eq!(ids(clean_actions.clone()), vec!["spell-review", "spell-linear-triage", "spell-test"]);
        assert_eq!(clean_actions[0].kind, QuickActionKind::Send);
        assert_eq!(clean_actions[0].prompt, "/review");
        assert_eq!(clean_actions[1].kind, QuickActionKind::Fill);
        assert_eq!(clean_actions[1].prompt, "/linear-triage ");

        // Dirty feature branch takes 2 slots, leaving 1 slot for the first pinned spell.
        let dirty = GitWork { dirty: true, unpushed: false, on_trunk: false, has_remote: true, has_forge: true };
        let mixed = session_quick_actions(&resting_with(Some(dirty)), false, &pinned, &available);
        assert_eq!(ids(mixed), vec!["commit-open-pr", "commit", "spell-review"]);
    }

    #[test]
    fn hides_when_working_settled_archived_read_only_or_offer_banner_is_shown() {
        let work = GitWork { dirty: true, unpushed: false, on_trunk: false, has_remote: true, has_forge: true };
        let base = resting_with(Some(work));
        let available = vec![cmd("review", "Review changes", "")];
        let pinned = vec!["review".into()];

        assert!(
            session_quick_actions(
                &SessionSummary { state: SessionState::Running, ..base.clone() },
                false,
                &pinned,
                &available
            )
            .is_empty()
        );
        assert!(
            session_quick_actions(
                &SessionSummary { state: SessionState::Stopped, ..base.clone() },
                false,
                &pinned,
                &available
            )
            .is_empty()
        );
        assert!(
            session_quick_actions(&SessionSummary { settled: true, ..base.clone() }, false, &pinned, &available)
                .is_empty()
        );
        assert!(
            session_quick_actions(&SessionSummary { archived: true, ..base.clone() }, false, &pinned, &available)
                .is_empty()
        );
        assert!(session_quick_actions(&resting_with(None), false, &[], &available).is_empty());

        // Read-only sidecar omits git shipping actions while still permitting pinned read-only spells.
        let ro_session = SessionSummary {
            role: Some(SessionSidecar {
                agent_id: "claude-agent-acp".into(),
                handle: "claude".into(),
                label: "Claude".into(),
                parent: SessionId("w-parent".into()),
                parent_host: None,
                access: SidecarAccess::ReadOnly,
                model: None,
                effort: None,
            }),
            ..base.clone()
        };
        assert!(session_quick_actions(&ro_session, false, &[], &[]).is_empty());
        assert_eq!(ids(session_quick_actions(&ro_session, false, &pinned, &available)), vec!["spell-review"]);

        assert!(
            session_quick_actions(
                &SessionSummary {
                    ci: Some(Ci {
                        state: CiState::PrOffered,
                        branch: "w-qa0001".into(),
                        commit: "abc1234".into(),
                        failed: Vec::new(),
                        url: String::new(),
                        since_ms: 0,
                        pr: None,
                    }),
                    ..base.clone()
                },
                false,
                &pinned,
                &available,
            )
            .is_empty()
        );
        assert!(
            session_quick_actions(
                &SessionSummary {
                    pr_watch: Some(PrWatchState {
                        pending_offer: Some(PrOffer::FixCi { failed: vec!["ci".into()], url: String::new() }),
                        ..PrWatchState::default()
                    }),
                    ..base
                },
                false,
                &pinned,
                &available,
            )
            .is_empty()
        );
    }
}
