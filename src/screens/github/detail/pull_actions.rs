//! What a pull request offers to do: sessions to start on it, reviewing it with a chosen model,
//! merging it, and, once merged, deleting its branch or reverting it.

use super::super::{
    markdown::{pr_carry_on_prompt, pr_conflict_prompt, pr_review_prompt},
    state::DetailMode,
};
use super::{
    act, asked,
    auto_merge::{agreed_status, auto_merging, awaits_checks, cancel_button, method_into, stopped_status},
    carry_on::CarryOn,
    pr_link, send_session,
};
use crate::i18n::{Tr, tr, tr_args_string};
use crate::{
    host::{GitHubAct, Host},
    keybindings::{ActionId, CardHandlers, CardPriority, current_keybindings},
    ui::{
        GitHubTone, Icon, NavFocusable, Pick, PickStyle, Size, Variant, action_button, button, gh_merge_summary,
        gh_status, pick, words_rise,
    },
};
use icebow_proto::{
    BranchLeft, Branching, Call, Chosen, ForgeCapabilities, MergeMethod, Mergeability, OptionKind, ProjectId,
    PullDetail, Saying,
};
use nsh_core::{keymap::When, prelude::*};
use std::{rc::Rc, time::Duration};

/// How long a merge cannot be confirmed for once the buttons moved under the pointer.
const BUTTONS_SETTLE: Duration = Duration::from_millis(800);

pub(super) fn review_picker(
    host: Host,
    reviewing: Signal<bool>,
    start: impl Fn(String, Vec<Chosen>) + Copy + 'static,
) -> View {
    let provider = signal(String::new());
    let model = signal(String::new());
    let agents = computed(move || host.agents());
    let active = computed(move || {
        let id = provider.get();
        agents.with(|all| match all.as_slice() {
            [only] => Some(only.id.clone()),
            _ => all.iter().find(|a| a.id == id).map(|a| a.id.clone()),
        })
    });
    let option = computed(move || {
        let id = active.get()?;
        agents.with(|all| {
            let agent = all.iter().find(|a| a.id == id)?;
            agent.options.iter().find(|o| o.kind() == Some(OptionKind::Model) && !o.choices.is_empty()).cloned()
        })
    });
    let no_models = move || option.with(Option::is_none);
    let providers = pick(
        PickStyle::Compact,
        || tr("sessions.asks.errand.provider"),
        move || {
            agents
                .get()
                .into_iter()
                .map(|a| Pick { key: a.id.into(), name: a.name.into(), about: SharedString::default() })
                .collect()
        },
        move || active.get().map_or_else(|| tr("sessions.asks.errand.provider"), SharedString::from),
        move || agents.with(|all| all.len() < 2),
        move |key| {
            model.set(String::new());
            provider.set(key.to_string());
        },
    );
    let choices = pick(
        PickStyle::Compact,
        || tr("sessions.asks.errand.model"),
        move || {
            option
                .get()
                .into_iter()
                .flat_map(|o| o.choices)
                .map(|c| Pick { key: c.value.into(), name: c.name.into(), about: c.about.into() })
                .collect()
        },
        move || {
            if active.get().is_some() && no_models() {
                tr("common.default")
            } else if model.get().is_empty() {
                tr("sessions.asks.errand.model")
            } else {
                model.get().into()
            }
        },
        no_models,
        move |key| model.set(key.to_string()),
    );
    let selection = move || {
        let id = active.get()?;
        let chosen = option.with(|opt| {
            let Some(opt) = opt else { return Some(Vec::new()) };
            let value = model.get();
            (!value.is_empty() && opt.choices.iter().any(|c| c.value == value))
                .then(|| vec![Chosen { id: opt.id.clone(), value }])
        })?;
        Some((id, chosen))
    };
    let confirm = move || {
        let Some((id, chosen)) = untracked(selection) else { return false };
        reviewing.set(false);
        start(id, chosen);
        true
    };
    let cancel = move || {
        reviewing.set(false);
        true
    };
    on_key_with("escape", KeyOptions { when: When::NotEditing, ..KeyOptions::default() }, move |_| {
        cancel();
    });
    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(providers)
        .child(choices)
        .child(
            button(Variant::Primary, Size::Sm, Tr("app.github_detail.review_pr"))
                .disabled(move || selection().is_none())
                .on_press(move || {
                    confirm();
                })
                .nav_focus_ring_in_scope_when(3, 30, false, move || selection().is_some(), confirm),
        )
        .child(
            button(Variant::Default, Size::Sm, Tr("common.cancel"))
                .on_press(move || {
                    cancel();
                })
                .nav_focus_in_scope(3, 40, false, cancel),
        )
}

/// What the foot of a pull request not merged offers: whether it merges without conflicts while
/// it is open, the sessions to start on it, and merging it in place without shifting the footer's
/// height or nesting another card. While checks run, it can be left to merge once they pass.
pub(super) fn pull_offers(
    host: Host,
    mode: DetailMode,
    project: ProjectId,
    detail: &PullDetail,
    pull: Memo<Option<PullDetail>>,
) -> View {
    let s = &detail.summary;
    let is_draft = s.draft;
    let merging = signal(false);
    let toggled = signal(false);
    let asked = asked(host);
    let default_method = detail.allowed_merge_methods.first().copied().unwrap_or(MergeMethod::Squash);
    let chosen_method = signal(default_method);

    let allowed_methods = stored(detail.allowed_merge_methods.clone());
    let merge_proj = stored(project.clone());
    let merge_sha = stored(s.head_sha.clone());
    let merge_num = s.number;
    let merge_base = stored(s.base_branch.clone());

    // As it is now: sessions are linked to it, and its conflicts found out, while this is shown.
    let summary = computed(move || pull.with(|p| p.as_ref().map(|d| d.summary.clone()).unwrap_or_default()));
    let auto = computed(move || summary.with(|pr| host.with_sessions(|all| auto_merging(all, pr))));
    let agreed = computed(move || auto.with(|auto| auto.agreed.clone().zip(auto.session.clone())));
    // The host answers in how the session's watch stands.
    effect(move || {
        let waits = auto.with(|auto| auto.agreed.is_some());
        untracked(|| {
            if waits {
                merging.set(false);
            }
            if asked() == Some(GitHubAct::AutoMerge) {
                host.github().update(|g| g.asked = None);
            }
        });
    });

    let merge_confirm = when(
        move || merging.get(),
        move || {
            on_key_with("escape", KeyOptions { when: When::NotEditing, ..KeyOptions::default() }, move |_| {
                if asked().is_none() {
                    merging.set(false);
                }
            });
            let short = SharedString::from(merge_sha.with(|sha| sha.get(..7).unwrap_or(sha).to_owned()));
            let summary_says =
                move || SharedString::from(format!("{} {}", method_into(chosen_method.get()), merge_base.get()));
            // Checks that show up only now are still offered to be waited for. Once offered, waiting stays so.
            let could_wait = move || {
                let can = host.supports_auto_merge() && pull.with(|p| p.as_ref().is_some_and(awaits_checks));
                auto.with(|auto| auto.session.clone()).filter(|_| can)
            };
            let waits_with = signal(untracked(could_wait));
            let can_wait = computed(move || waits_with.with(Option::is_some));
            // Offering it moves the buttons: a press meant for the one that was there must not merge.
            let moved = signal(false);
            effect(move || {
                let Some(session) = could_wait() else { return };
                if untracked(|| can_wait.get()) {
                    return;
                }
                moved.set(true);
                waits_with.set(Some(session));
            });
            effect(move || {
                if moved.get() {
                    set_timeout(BUTTONS_SETTLE, move || moved.set(false));
                }
            });
            let can_confirm = move || !is_draft && asked().is_none() && !moved.get();
            let method_picks = move || {
                allowed_methods
                    .get()
                    .into_iter()
                    .map(|m| match m {
                        MergeMethod::Squash => Pick {
                            key: "squash".into(),
                            name: tr("app.github_detail.squash"),
                            about: tr("app.github_detail.combine_commits_into_one"),
                        },
                        MergeMethod::Merge => Pick {
                            key: "merge".into(),
                            name: tr("app.github_detail.merge"),
                            about: tr("app.github_detail.create_a_merge_commit"),
                        },
                        MergeMethod::Rebase => Pick {
                            key: "rebase".into(),
                            name: tr("app.github_detail.rebase"),
                            about: tr("app.github_detail.replay_commits_onto_base"),
                        },
                    })
                    .collect::<Vec<_>>()
            };
            let chosen_key = move || -> SharedString {
                match chosen_method.get() {
                    MergeMethod::Squash => "squash".into(),
                    MergeMethod::Merge => "merge".into(),
                    MergeMethod::Rebase => "rebase".into(),
                }
            };
            let pick_method = move |picked: &SharedString| {
                chosen_method.set(match picked.as_str() {
                    "merge" => MergeMethod::Merge,
                    "rebase" => MergeMethod::Rebase,
                    _ => MergeMethod::Squash,
                });
            };
            let method_control = allowed_methods.with(|m| m.len() > 1).then(|| {
                pick(
                    PickStyle::Compact,
                    || tr("app.github_detail.merge_method"),
                    method_picks,
                    chosen_key,
                    move || asked().is_some(),
                    pick_method,
                )
            });
            let do_confirm = move || {
                if !untracked(can_confirm) {
                    return false;
                }
                let call = Call::GitHubMerge {
                    project: merge_proj.get(),
                    number: merge_num,
                    expected_head_sha: merge_sha.get(),
                    method: chosen_method.get_untracked(),
                    session: summary.with_untracked(|pr| pr.linked_sessions.first().cloned()),
                };
                act(host, GitHubAct::Merge, call);
                true
            };
            let do_wait = move || {
                let Some(session) = waits_with.get_untracked().filter(|_| !is_draft && untracked(asked).is_none())
                else {
                    return false;
                };
                let call = Call::GitHubAutoMerge {
                    project: merge_proj.get(),
                    session,
                    number: merge_num,
                    expected_head_sha: merge_sha.get(),
                    method: chosen_method.get_untracked(),
                };
                act(host, GitHubAct::AutoMerge, call);
                true
            };
            let do_primary = move || if can_wait.get_untracked() { do_wait() } else { do_confirm() };
            let do_cancel = move || {
                if untracked(asked).is_some() {
                    return false;
                }
                merging.set(false);
                true
            };
            let step_method = move |dir: isize| {
                if untracked(asked).is_some() {
                    return false;
                }
                let methods = allowed_methods.get();
                if methods.len() < 2 {
                    return false;
                }
                let cur = chosen_method.get_untracked();
                let pos = methods.iter().position(|m| *m == cur).unwrap_or(0);
                let next = (pos as isize + dir).rem_euclid(methods.len() as isize) as usize;
                chosen_method.set(methods[next]);
                true
            };
            let card_id = current_keybindings().map(|kb| {
                kb.register_card(
                    CardPriority::PlanSurface,
                    CardHandlers {
                        primary: Some(Rc::new(do_primary)),
                        reject: Some(Rc::new(do_cancel)),
                        prev_page: Some(Rc::new(move || step_method(-1))),
                        next_page: Some(Rc::new(move || step_method(1))),
                        ..CardHandlers::default()
                    },
                )
            });
            let active =
                move || card_id.is_some_and(|id| current_keybindings().is_some_and(|kb| kb.is_active_card(id)));
            let says = move || {
                if asked() == Some(GitHubAct::Merge) {
                    tr("app.github_detail.merging")
                } else if can_wait.get() {
                    tr("app.github_detail.merge_now")
                } else {
                    tr("app.github_detail.confirm_merge")
                }
            };
            let wait = when(
                move || can_wait.get(),
                move || {
                    let says = Tr("app.github_detail.merge_when_checks_pass");
                    action_button(Variant::Primary, Size::Sm, says, ActionId::CardPrimary, active)
                        .disabled(move || is_draft || asked().is_some())
                        .on_press(move || {
                            let _ = do_wait();
                        })
                        .nav_focus_ring_in_scope_when(3, 5, true, move || !is_draft && asked().is_none(), do_wait)
                },
            );
            let confirm = dynamic(move || {
                let confirm = if can_wait.get() {
                    button(Variant::Default, Size::Sm, says)
                } else {
                    action_button(Variant::Primary, Size::Sm, says, ActionId::CardPrimary, active)
                };
                let confirm = confirm.disabled(move || !can_confirm()).on_press(move || {
                    let _ = do_confirm();
                });
                if can_wait.get() {
                    confirm.nav_focus_in_scope_when(3, 10, false, can_confirm, do_confirm).into_element()
                } else {
                    confirm.nav_focus_ring_in_scope_when(3, 10, true, can_confirm, do_confirm).into_element()
                }
            });
            let cancel = action_button(Variant::Default, Size::Sm, tr("common.cancel"), ActionId::CardReject, active)
                .disabled(move || asked().is_some())
                .on_press(move || {
                    let _ = do_cancel();
                })
                .nav_focus_in_scope_when(3, 30, false, move || asked().is_none(), do_cancel);
            let block = view().gap_2p5().child(gh_merge_summary(summary_says, short)).child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(wait)
                    .child(confirm)
                    .child(method_control)
                    .child(cancel),
            );
            if reduce_motion() {
                block
            } else {
                let enters = motion().entering(words_rise());
                block.bind_motion(&enters)
            }
        },
    );

    let is_open = s.state.eq_ignore_ascii_case("open");
    let link = stored(pr_link(s));
    let branching_pr = Branching::PullRequest { number: s.number, branch: s.head_branch.clone(), fork: s.fork };
    let review_prompt = stored(pr_review_prompt(detail));
    let carry_prompt = stored(pr_carry_on_prompt(detail));
    let conflict_prompt = stored(pr_conflict_prompt(detail));

    let pr_project = stored(project);
    let branching = stored(branching_pr);
    let carry_on = move |prompt: String| {
        let (pr, project) = (summary.get_untracked(), pr_project.get());
        CarryOn { pr, project, link: link.get(), branching: branching.get(), prompt }.go(host, mode);
        true
    };

    let show_merge = is_open && s.mergeable != Mergeability::Conflicting && !s.head_sha.is_empty();
    let can_merge = show_merge && !is_draft;
    let has_conflicts = is_open && s.mergeable == Mergeability::Conflicting;
    let review_variant = if show_merge || has_conflicts { Variant::Default } else { Variant::Primary };

    let reviewing = signal(false);
    let review_confirm = when(
        move || reviewing.get(),
        move || {
            review_picker(host, reviewing, move |agent, chosen| {
                send_session(
                    host,
                    mode,
                    Saying {
                        text: review_prompt.get(),
                        projects: vec![pr_project.get()],
                        chosen,
                        agent: Some(agent),
                        branching: Some(branching.get()),
                        links: vec![link.get()],
                        ..Saying::default()
                    },
                );
            })
        },
    );
    let do_review = move || {
        host.look_settings();
        toggled.set(true);
        reviewing.set(true);
        true
    };
    let do_carry = move || carry_on(carry_prompt.get());
    let review_btn = move || {
        let btn = button(review_variant, Size::Sm, Tr("app.github_detail.review_pr")).on_press(move || {
            let _ = do_review();
        });
        if review_variant == Variant::Primary {
            btn.nav_focus_ring_in_scope(3, 30, false, do_review)
        } else {
            btn.nav_focus_in_scope(3, 30, false, do_review)
        }
    };
    let carry_btn = move || {
        button(Variant::Default, Size::Sm, Tr("app.github_detail.carry_on_fix"))
            .on_press(move || {
                let _ = do_carry();
            })
            .nav_focus_in_scope(3, 20, !can_merge && !has_conflicts, do_carry)
    };
    let resting = when(
        move || !merging.get() && !reviewing.get() && agreed.with(Option::is_none),
        move || {
            let open_merge = move || {
                if !can_merge {
                    return false;
                }
                toggled.set(true);
                merging.set(true);
                true
            };
            let resolve_conflicts = move || carry_on(conflict_prompt.get());
            let card_id = (can_merge || has_conflicts)
                .then(|| {
                    current_keybindings().map(|kb| {
                        let primary: Rc<dyn Fn() -> bool> =
                            if can_merge { Rc::new(open_merge) } else { Rc::new(resolve_conflicts) };
                        kb.register_card(
                            CardPriority::PlanSurface,
                            CardHandlers { primary: Some(primary), ..CardHandlers::default() },
                        )
                    })
                })
                .flatten();
            let active =
                move || card_id.is_some_and(|id| current_keybindings().is_some_and(|kb| kb.is_active_card(id)));
            let conflict_btn = has_conflicts.then(|| {
                action_button(
                    Variant::Primary,
                    Size::Sm,
                    tr("app.github_detail.resolve_conflicts"),
                    ActionId::CardPrimary,
                    active,
                )
                .on_press(move || {
                    let _ = resolve_conflicts();
                })
                .nav_focus_ring_in_scope(3, 15, true, resolve_conflicts)
            });
            let merge_btn = show_merge.then(|| {
                action_button(
                    Variant::Primary,
                    Size::Sm,
                    tr("app.github_detail.merge_pr"),
                    ActionId::CardPrimary,
                    active,
                )
                .disabled(!can_merge)
                .on_press(move || {
                    let _ = open_merge();
                })
                .nav_focus_ring_in_scope_when(3, 10, can_merge, move || can_merge, open_merge)
            });
            let mergeable = computed(move || summary.with(|pr| pr.mergeable));
            let status = is_open.then(|| {
                dynamic(move || match auto.with(|auto| auto.stopped.clone()) {
                    Some(stop) => stopped_status(&stop).into_element(),
                    None => merge_base.with(|base| conflicts(mergeable.get(), base, is_draft)).into_element(),
                })
            });
            let actions = view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(merge_btn)
                .child(conflict_btn)
                .child(carry_btn())
                .child(review_btn());
            let block = view().gap_2p5().child(status).child(actions);
            if toggled.get_untracked() && !reduce_motion() {
                let enters = motion().entering(words_rise());
                block.bind_motion(&enters)
            } else {
                block
            }
        },
    );

    let waiting = when(
        move || agreed.with(Option::is_some) && !reviewing.get(),
        move || {
            dynamic(move || {
                let Some((agreed, session)) = agreed.get() else { return view().into_element() };
                let actions = view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(cancel_button(host, session, merge_num))
                    .child(carry_btn())
                    .child(review_btn());
                let status = merge_base.with(|base| agreed_status(host, &agreed, base));
                view().gap_2p5().child(status).child(actions).into_element()
            })
        },
    );

    view().child(resting).child(waiting).child(merge_confirm).child(review_confirm)
}

/// Whether an open pull request merges into its base without conflicts, as GitHub's merge box
/// says it.
fn conflicts(mergeable: Mergeability, base: &str, draft: bool) -> View {
    match mergeable {
        Mergeability::Mergeable => gh_status(
            Icon::Check,
            GitHubTone::Success,
            tr_args_string("app.github_detail.no_conflicts_with_base", &[("base", &base)]),
            draft.then(|| tr("app.github_detail.draft_pr_cannot_be_merged")),
        ),
        Mergeability::Conflicting => gh_status(
            Icon::Conflict,
            GitHubTone::Danger,
            tr_args_string("app.github_detail.conflicts_with_base", &[("base", &base)]),
            Some(tr("app.github_detail.they_must_be_resolved_before_it_can_be_m")),
        ),
        Mergeability::Unknown => gh_status(
            Icon::Arc,
            GitHubTone::Warning,
            tr_args_string("app.github_detail.conflicts_with_base_not_known_yet", &[("base", &base)]),
            Some(tr("app.github_detail.github_is_still_checking_open_it_again_i")),
        ),
    }
}

/// Whether the forge of `detail` does what `can` names. A host too old to tell only has GitHub's, which
/// does it all; once `capabilities.declared` is set (as for current adapters and plugin forges),
/// false flags are honored even when every optional capability is off.
pub(super) fn forge_can(detail: &PullDetail, can: fn(&ForgeCapabilities) -> bool) -> bool {
    (!detail.capabilities.declared && detail.capabilities.is_empty()) || can(&detail.capabilities)
}

/// What the foot of a merged pull request says and offers, as GitHub's does: where it merged and
/// what is left of its branch, deleting that branch while some is left, and reverting it.
pub(super) fn merged_offers(host: Host, project: ProjectId, detail: &PullDetail) -> View {
    let s = &detail.summary;
    let (number, branch) = (s.number, &s.head_branch);
    let then = match detail.branch {
        BranchLeft::Deletable => {
            Some(tr_args_string("app.github_detail.its_branch_branch_can_be_deleted", &[("branch", &branch)]))
        }
        BranchLeft::Deleted => {
            Some(tr_args_string("app.github_detail.its_branch_branch_is_deleted", &[("branch", &branch)]))
        }
        BranchLeft::Kept => None,
    };
    let merged = gh_status(
        Icon::Merged,
        GitHubTone::Done,
        tr_args_string("app.github_detail.merged_into_base", &[("base", &s.base_branch)]),
        then.map(SharedString::from),
    );
    let asked = asked(host);
    let deleting = project.clone();
    let delete = (detail.branch == BranchLeft::Deletable).then(|| {
        let do_delete = {
            let deleting = deleting.clone();
            move || {
                act(host, GitHubAct::DeleteBranch, Call::GitHubDeleteBranch { project: deleting.clone(), number });
            }
        };
        let do_delete_nav = do_delete.clone();
        let says = move || {
            if asked() == Some(GitHubAct::DeleteBranch) {
                tr("app.github_detail.deleting_branch")
            } else {
                tr("app.github_detail.delete_branch")
            }
        };
        button(Variant::Danger, Size::Sm, says)
            .disabled(move || asked().is_some())
            .on_press(do_delete)
            .nav_focus_in_scope_when(
                3,
                10,
                false,
                move || asked().is_none(),
                move || {
                    do_delete_nav();
                    true
                },
            )
    });
    let revert = forge_can(detail, |can| can.revert_pr).then(|| {
        let do_revert = {
            let revert_proj = project.clone();
            move || {
                act(host, GitHubAct::Revert, Call::GitHubRevert { project: revert_proj.clone(), number });
            }
        };
        let do_revert_nav = do_revert.clone();
        let says = move || {
            if asked() == Some(GitHubAct::Revert) {
                tr("app.github_detail.reverting")
            } else {
                tr("app.github_detail.revert")
            }
        };
        button(Variant::Default, Size::Sm, says)
            .disabled(move || asked().is_some())
            .on_press(do_revert)
            .nav_focus_in_scope_when(
                3,
                20,
                false,
                move || asked().is_none(),
                move || {
                    do_revert_nav();
                    true
                },
            )
    });
    view().gap_2p5().child(merged).child(view().flex_row().flex_wrap().gap_2().child(delete).child(revert))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Type, label};

    #[test]
    fn review_picker_requires_a_matching_model_and_only_starts_on_confirmation() {
        use icebow_client::Update;
        use icebow_proto::{AgentOffer, AgentOption, HostSettings, OptionChoice};
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
        use nsh_testing::Headless;

        #[component]
        fn ReviewHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-review-picker-{}", std::process::id()));
            let desk = crate::desk::Desk::test_with_homes(&[home]);
            let host = desk.hosts()[0];
            let agent = |name: &str| AgentOffer {
                id: name.to_lowercase(),
                name: name.into(),
                found: true,
                options: vec![AgentOption {
                    id: format!("{name}-model"),
                    category: "model".into(),
                    choices: vec![OptionChoice {
                        value: "shared".into(),
                        name: "Shared model".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            };
            host.hear_for_test(Update::Settings(Box::new(HostSettings {
                agents: vec![agent("First"), agent("Second")],
                ..Default::default()
            })));
            let reviewing = signal(false);
            let result = signal(SharedString::default());
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .flex_1()
                    .justify_end()
                    .child(label(move || result.get(), Type::Body))
                    .child(button(Variant::Default, Size::Sm, "Open").on_press(move || reviewing.set(true)))
                    .child(when(
                        move || reviewing.get(),
                        move || {
                            review_picker(host, reviewing, move |id, chosen| {
                                result.set(format!("{} {} {}", id, chosen[0].id, chosen[0].value).into());
                            })
                        },
                    ))
            })
        }
        let mut config = EngineConfig::new(Root::of::<ReviewHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(720.0), Points(640.0));
        let mut app = Headless::start(config).unwrap();
        let press = |app: &mut Headless, selector: &str| {
            app.wait_for(selector).unwrap();
            app.press(selector).unwrap();
        };
        for cancel in [true, false] {
            press(&mut app, "text:Open");
            press(&mut app, "text:Provider");
            press(&mut app, "label:Provider: First");
            press(&mut app, "text:Model");
            press(&mut app, "label:Model: Shared model");
            if cancel {
                press(&mut app, "text:Cancel");
                app.wait_for_gone("text:Cancel", Duration::from_secs(2)).unwrap();
                assert_eq!(app.screen().count("text:first First-model shared").unwrap(), 0);
            }
        }
        app.wait_for_gone("label:Provider: Second", Duration::from_secs(2)).unwrap();
        press(&mut app, "label:Provider: First");
        press(&mut app, "label:Provider: Second");
        app.wait_for("text:Model").unwrap();
        assert!(app.press("text:Review PR").is_err());
        press(&mut app, "text:Model");
        press(&mut app, "label:Model: Shared model");
        press(&mut app, "text:Review PR");
        app.wait_for("text:second Second-model shared").unwrap();
    }

    #[test]
    fn forge_can_distinguishes_old_host_defaults_from_declared_empty_plugin_capabilities() {
        let old_host = PullDetail::default();
        assert!(forge_can(&old_host, |c| c.revert_pr));
        assert!(forge_can(&old_host, |c| c.check_logs));

        let bare_plugin = PullDetail {
            capabilities: ForgeCapabilities { declared: true, ..ForgeCapabilities::default() },
            ..PullDetail::default()
        };
        assert!(!forge_can(&bare_plugin, |c| c.revert_pr));
        assert!(!forge_can(&bare_plugin, |c| c.check_logs));
        assert!(!forge_can(&bare_plugin, |c| c.delete_remote_branch));

        let capable_plugin = PullDetail {
            capabilities: ForgeCapabilities { declared: true, check_logs: true, ..ForgeCapabilities::default() },
            ..PullDetail::default()
        };
        assert!(forge_can(&capable_plugin, |c| c.check_logs));
        assert!(!forge_can(&capable_plugin, |c| c.revert_pr));
    }
}
