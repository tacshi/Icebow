//! The foot of the pull request or issue shown: what can be done with it next, each with a number
//! key, or what is asked before that is done.

use std::rc::Rc;

use icebow_proto::{
    Base, BranchLeft, Branching, Call, IssueDetail, PullDetail, ReviewDecision, ReviewVerdict, SessionId,
};
use nsh_core::prelude::*;

use super::{
    super::{
        markdown::{
            issue_brainstorm_prompt, issue_work_prompt, pr_carry_on_prompt, pr_conflict_prompt, pr_review_prompt,
        },
        sessions::{AutoMerging, at_it, auto_merging},
    },
    auto_merge::{agreed_status, stopped_status},
    merge::{Waiting, merge_panel},
    review::{answer, changes_panel, review_picker},
    shown::{Shown, Work},
    steps::{Around, Doubt, Step, Steps},
};
use crate::{
    host::{ForgeAct, Host},
    i18n::{tr, tr_args},
    keybindings::{ActionId, CardHandlers, CardPriority, current_keybindings},
    ui::{
        GitHubTone, Icon, MoreItem, NavFocusable, Size, Variant, action_button, gh_detail_foot, gh_more_menu,
        gh_status, gh_under_way,
    },
};

/// What the foot asks before it does something.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Panel {
    Merge { waits: bool },
    Changes,
    Review,
}

/// What the foot shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Showing {
    Steps,
    Asks(Panel),
    UnderWay(ForgeAct),
}

impl Panel {
    /// Whether what it asks about can still be done.
    fn holds(self, steps: &Steps) -> bool {
        match self {
            Self::Merge { .. } => steps.any(Step::merges),
            Self::Changes => steps.any(|step| step == Step::RequestChanges),
            Self::Review => steps.any(|step| step == Step::Review),
        }
    }
}

pub(super) fn issue_foot(host: Host, shown: Shown, issue: Memo<Option<IssueDetail>>) -> AnyElement {
    let worker = computed(move || {
        let linked = issue.with(|issue| issue.as_ref().map(|i| i.summary.linked_sessions.clone())).unwrap_or_default();
        at_it_now(host, &linked)
    });
    let steps = computed(move || {
        issue.with(|issue| {
            let at_it = worker.with(Option::is_some);
            issue.as_ref().map(|issue| Steps::of_issue(&issue.summary, at_it)).unwrap_or_default()
        })
    });
    let go = move |step: Step| {
        let Some(issue) = issue.get_untracked() else { return false };
        let of = &issue.summary;
        match step {
            Step::OpenSession => return open_worker(shown, worker),
            Step::Brainstorm => {
                Work::on_issue(of, Branching::Here, issue_brainstorm_prompt(&issue)).start(shown);
            }
            _ => {
                let from = Branching::New { from: Base::Trunk };
                Work::on_issue(of, from, issue_work_prompt(&issue)).start(shown);
            }
        }
        true
    };
    framed(shown, steps, || (), || None, move |_| step_row(steps, go))
}

pub(super) fn pull_foot(host: Host, shown: Shown, pull: Memo<Option<PullDetail>>) -> AnyElement {
    let summary = computed(move || pull.with(|pull| pull.as_ref().map(|pull| pull.summary.clone())));
    let auto = computed(move || {
        summary.with(|of| of.as_ref().map(|of| host.with_sessions(|all| auto_merging(all, of)))).unwrap_or_default()
    });
    let at_it = computed(move || {
        summary.with(|of| of.as_ref().is_some_and(|of| at_it_now(host, &of.linked_sessions).is_some()))
    });
    let steps = computed(move || {
        let around = auto.with(|auto| Around {
            at_it: at_it.get(),
            waits: auto.agreed.is_some(),
            can_wait: auto.session.is_some() && host.supports_auto_merge(),
        });
        pull.with(|pull| pull.as_ref().map(|pull| Steps::of_pull(pull, around))).unwrap_or_default()
    });
    // The session that could merge it once its checks pass.
    let waiter = computed(move || {
        let offered = steps.with(|steps| steps.any(|step| step == Step::MergeWhenPassed));
        auto.with(|auto| auto.session.clone()).filter(|_| offered)
    });

    let panel = signal(None::<Panel>);
    let close = move || panel.set(None);
    effect(move || {
        if panel.get().is_some_and(|panel| steps.with(|steps| !panel.holds(steps))) {
            close();
        }
    });
    if let Some(open) = shown.list() {
        effect(move || open.set_deciding(panel.get().is_some()));
        cleanup(move || open.set_deciding(false));
    }

    // What is typed is kept until the code host has it, as it may refuse.
    let words = signal(String::new());
    let requesting = stored(false);
    effect(move || {
        let now = shown.doing() == Some(ForgeAct::RequestChanges);
        let took =
            summary.with(|of| of.as_ref().is_some_and(|of| of.review_decision == ReviewDecision::ChangesRequested));
        if requesting.replace(now) && !now && took {
            words.set(String::new());
        }
    });

    let go = move |step: Step| {
        let Some(pull) = pull.get_untracked() else { return false };
        let carry_on = |prompt: String| Work::on_pull(&pull, prompt).carry_on(shown, &pull.summary);
        let (project, number) = (shown.project(), shown.number());
        match step {
            Step::OpenSession => return false,
            Step::ResolveConflicts => carry_on(pr_conflict_prompt(&pull)),
            Step::FixChecks | Step::CarryOn | Step::Work | Step::Brainstorm => carry_on(pr_carry_on_prompt(&pull)),
            Step::Approve => return answer(shown, &pull, ReviewVerdict::Approve, String::new(), None),
            Step::RequestChanges => panel.set(Some(Panel::Changes)),
            Step::Merge(_) => panel.set(Some(Panel::Merge { waits: false })),
            Step::MergeWhenPassed => panel.set(Some(Panel::Merge { waits: true })),
            Step::Review => {
                host.look_settings();
                panel.set(Some(Panel::Review));
            }
            Step::StopWaiting => {
                let Some(session) = auto.with_untracked(|auto| auto.session.clone()) else { return false };
                return shown.act(ForgeAct::AutoMerge, Call::GitHubCancelAutoMerge { session, number });
            }
            Step::DeleteBranch => {
                return shown.act(ForgeAct::DeleteBranch, Call::GitHubDeleteBranch { project, number });
            }
            Step::Revert => return shown.act(ForgeAct::Revert, Call::GitHubRevert { project, number }),
        }
        true
    };
    // What is said over the steps comes and goes without them, as when what stopped is put away.
    let told = computed(move || auto.with(|auto| (auto.agreed.is_some(), auto.stopped.clone())));
    framed(
        shown,
        steps,
        move || told.with(|_| ()),
        move || panel.get(),
        move |panel| {
            let Some(pull) = pull.get_untracked() else { return view() };
            match panel {
                None => resting(host, &pull, auto, step_row(steps, go)),
                Some(Panel::Merge { waits }) => {
                    let linked = move || {
                        summary.with_untracked(|of| of.as_ref().and_then(|of| of.linked_sessions.first().cloned()))
                    };
                    merge_panel(shown, pull, Waiting { asked: waits, by: waiter }, linked, close)
                }
                Some(Panel::Changes) => changes_panel(shown, pull, words, close),
                Some(Panel::Review) => {
                    let title = tr_args("app.github_detail.review_number_with", &[("number", &shown.number())]);
                    let pull = stored(pull);
                    let start = move |agent, chosen| {
                        pull.with(|pull| Work::on_pull(pull, pr_review_prompt(pull))).start_with(shown, agent, chosen);
                    };
                    review_picker(host, title, start, close)
                }
            }
        },
    )
}

/// The session at it now.
fn at_it_now(host: Host, linked: &[SessionId]) -> Option<SessionId> {
    host.with_sessions(|all| at_it(all, linked).map(|(session, _)| session.id.clone()))
}

fn open_worker(shown: Shown, worker: Memo<Option<SessionId>>) -> bool {
    let Some(session) = worker.get_untracked() else { return false };
    shown.open(&session);
    true
}

/// The foot, once there is something to do: what `asks` makes of the open `panel` or of none, or what
/// is under way meanwhile. It glides to its new height as one takes the place of the other, and as the
/// steps or what `told` reads change.
fn framed(
    shown: Shown,
    steps: Memo<Steps>,
    told: impl Fn() + Copy + 'static,
    panel: impl Fn() -> Option<Panel> + Copy + 'static,
    asks: impl Fn(Option<Panel>) -> View + Copy + 'static,
) -> AnyElement {
    let shows = computed(move || steps.with(|steps| !steps.row.is_empty()) || shown.doing().is_some());
    let showing = computed(move || match shown.doing() {
        Some(act) => Showing::UnderWay(act),
        None => panel().map_or(Showing::Steps, Showing::Asks),
    });
    when(
        move || shows.get(),
        move || {
            let follows = move || {
                showing.with(|_| ());
                steps.with(|_| ());
                told();
            };
            let asked = computed(move || match showing.get() {
                Showing::Asks(panel) => Some(panel),
                _ => None,
            });
            // Keyed, so that nothing takes over a view of what was there before and glides from its place.
            let question = each(
                move || Vec::from_iter(asked.get()),
                |panel| *panel,
                move |panel, _| untracked(|| asks(Some(panel.get()))),
            );
            let rest = each(
                move || Vec::from_iter(asked.get().is_none().then(|| showing.get())),
                |showing| *showing,
                move |showing, _| {
                    untracked(|| match showing.get() {
                        Showing::UnderWay(act) => gh_under_way(act.under_way()),
                        _ => asks(None),
                    })
                },
            );
            // While something is asked, the place of the steps waits empty over its last row, taking no
            // room: as the foot closes, the place glides along with it and what comes there stays put.
            let row = move || if asked.with(Option::is_some) { Size::Sm.height() } else { 0.0 };
            let place = view().mt(move || px(-row())).mb(move || px(row())).child(rest);
            let content = view().child(question).child(place);
            gh_detail_foot(follows, content)
        },
    )
    .into_element()
}

/// The steps of a pull request, under what is agreed or left of it.
fn resting(host: Host, pull: &PullDetail, auto: Memo<AutoMerging>, row: View) -> View {
    let base = stored(pull.summary.base_branch.clone());
    let told = dynamic(move || {
        let AutoMerging { agreed, stopped, .. } = auto.get();
        match (agreed, stopped) {
            (Some(agreed), _) => Some(base.with(|base| agreed_status(host, &agreed, base))),
            (None, Some(stop)) => Some(stopped_status(&stop)),
            (None, None) => None,
        }
        .map(|status| view().pb_2p5().child(status))
    });
    let left = (pull.branch == BranchLeft::Deleted).then(|| {
        let says = tr_args("app.github_detail.its_branch_branch_is_deleted", &[("branch", &pull.summary.head_branch)]);
        view().pb_2p5().child(gh_status(Icon::Branch, GitHubTone::Neutral, says, None))
    });
    view().child(told).child(left).child(row)
}

fn step_row(steps: Memo<Steps>, go: impl Fn(Step) -> bool + Copy + 'static) -> View {
    view().child(dynamic(move || {
        let Steps { row, more } = steps.get();
        untracked(|| steps_view(row, more, go))
    }))
}

fn steps_view(row: Vec<Step>, more: Vec<Step>, go: impl Fn(Step) -> bool + Copy + 'static) -> View {
    let step_key = |step: &Step| -> Rc<dyn Fn() -> bool> {
        let step = *step;
        Rc::new(move || go(step))
    };
    let card = current_keybindings().map(|kb| {
        let handlers = CardHandlers {
            primary: row.first().filter(|step| step.merges() || **step == Step::ResolveConflicts).map(step_key),
            choices: row.iter().map(step_key).collect(),
            ..CardHandlers::default()
        };
        kb.register_card(CardPriority::Steps, handlers)
    });
    let answers = move || card.is_some_and(|id| current_keybindings().is_some_and(|kb| kb.is_active_card(id)));
    let buttons: Vec<_> = row
        .iter()
        .enumerate()
        .filter_map(|(at, step)| Some((at, ActionId::card_choice(at)?, *step)))
        .map(|(at, key, step)| {
            let leads = at == 0 && !step.is_aside();
            let variant = if leads { Variant::Primary } else { Variant::Default };
            let button = action_button(variant, Size::Sm, step.says(), key, answers).on_press(move || {
                let _ = go(step);
            });
            let order = 10 * (at as u16 + 1);
            if leads {
                button.nav_focus_ring_in_scope(3, order, true, move || go(step))
            } else {
                button.nav_focus_in_scope(3, order, at == 0, move || go(step))
            }
        })
        .collect();
    let more = (!more.is_empty()).then(|| {
        let items = more.iter().map(|step| MoreItem { key: step.key(), says: step.says(), glyph: step.glyph() });
        let picked = {
            let more = more.clone();
            move |key: &str| {
                if let Some(step) = more.iter().find(|step| step.key() == key) {
                    let _ = go(*step);
                }
            }
        };
        gh_more_menu(items.collect(), picked)
    });
    view().flex_row().flex_wrap().items_center().gap_2().children(buttons).child(more)
}

impl Step {
    /// Whether nothing waits for it, so that it does not stand out even where it comes first.
    fn is_aside(self) -> bool {
        matches!(self, Self::DeleteBranch | Self::Revert | Self::RequestChanges | Self::Review)
    }

    /// What it is called.
    fn says(self) -> SharedString {
        tr(match self {
            Self::OpenSession => "app.github_detail.open_session",
            Self::Work => "app.github_detail.work_on_issue",
            Self::Brainstorm => "app.github_detail.brainstorm_plan",
            Self::ResolveConflicts => "app.github_detail.resolve_conflicts",
            Self::FixChecks => "app.github_detail.fix_checks",
            Self::CarryOn => "app.github_detail.carry_on",
            Self::Approve => "app.github_detail.approve",
            Self::RequestChanges => "app.github_detail.request_changes",
            Self::Merge(None) => "app.github_detail.merge_pr",
            Self::Merge(Some(Doubt::Unapproved | Doubt::ChecksFailed)) => "app.github_detail.merge_anyway",
            Self::Merge(Some(Doubt::ChecksRunning | Doubt::ChecksToCome)) => "app.github_detail.merge_now",
            Self::MergeWhenPassed => "app.github_detail.auto_merge",
            Self::StopWaiting => "app.github_detail.cancel_auto_merge",
            Self::Review => "app.github_detail.review_with_agent",
            Self::DeleteBranch => "app.github_detail.delete_branch",
            Self::Revert => "app.github_detail.revert",
        })
    }

    /// What it is known by in the menu of those less likely.
    fn key(self) -> &'static str {
        match self {
            Self::OpenSession => "open-session",
            Self::Work => "work",
            Self::Brainstorm => "brainstorm",
            Self::ResolveConflicts => "resolve-conflicts",
            Self::FixChecks => "fix-checks",
            Self::CarryOn => "carry-on",
            Self::Approve => "approve",
            Self::RequestChanges => "request-changes",
            Self::Merge(_) => "merge",
            Self::MergeWhenPassed => "merge-when-passed",
            Self::StopWaiting => "stop-waiting",
            Self::Review => "review",
            Self::DeleteBranch => "delete-branch",
            Self::Revert => "revert",
        }
    }

    fn glyph(self) -> Icon {
        match self {
            Self::OpenSession | Self::CarryOn | Self::Work => Icon::Onward,
            Self::Brainstorm => Icon::Lightbulb,
            Self::ResolveConflicts | Self::FixChecks => Icon::Conflict,
            Self::Approve => Icon::Check,
            Self::RequestChanges => Icon::Comment,
            Self::Merge(_) | Self::MergeWhenPassed => Icon::Merged,
            Self::StopWaiting => Icon::Close,
            Self::Review => Icon::Eye,
            Self::DeleteBranch => Icon::Trash,
            Self::Revert => Icon::Rewind,
        }
    }
}
