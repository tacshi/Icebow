//! Pull request and issue detail views: the head, what is said, the checks, the changed files, and
//! what can be done next.

mod auto_merge;
mod conversation;
mod facts;
mod foot;
mod head;
mod merge;
mod panel;
mod review;
mod shown;
mod steps;

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashSet},
    time::Duration,
};

use icebow_client::ForgeItem;
use icebow_proto::{
    Call, CheckItem, ForgeCapabilities, GitHubDetail, GitHubKind, IssueDetail, ProjectId, PullDetail, ReviewThread,
};
use nsh_base::{DiffDecoration, DiffSide, EditorPosition, EditorRange};
use nsh_core::{
    element::{Style, StyleRefinement},
    prelude::*,
};

use self::{
    conversation::{
        Threads, branch_line, comment_box, comments_section, description, review_thread_card, session_rows,
        sessions_over_foot,
    },
    facts::Checks,
    foot::{issue_foot, pull_foot},
    head::Headed,
    shown::Shown,
};
use super::{
    empty::quiet,
    markdown::Pictures,
    state::{
        DetailMode, PrLiveSignal, check_sort_rank, pr_live_signal, project_repo_slug, pull_needs_auto_poll,
        refresh_detail_quietly,
    },
};
use crate::{
    host::Host,
    i18n::{Tr, tr, tr_string},
    keybindings::{NavZone, focus_scope},
    stage::Presentation,
    ui::{
        GH_READING, GhCheckLogState, GhDetailTab, GitHubTone, Icon, Ink, NavFocusable, STRONG, Size, SwipeRule, Type,
        Variant, button, gh_check_log_row, gh_check_row, gh_detail_tabs, gh_detail_tabs_in_stage, gh_file_diff_card,
        gh_status_when, ink, label, stage_scroll_when, swipe_committed,
    },
};

const READING: f32 = GH_READING;
const PR_DETAIL_POLL_INTERVAL: Duration = Duration::from_secs(15);
/// How often a pull request is looked at while its first check is about to show up.
const CHECKS_TO_COME_POLL_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq)]
enum DetailKind {
    None,
    Pull,
    Issue,
}

pub(in crate::screens) fn detail_column(mode: DetailMode, inner: View) -> View {
    match mode {
        DetailMode::Browser(_) => inner.w_full().max_w(px(READING)).self_center().px_5().py_5(),
        DetailMode::Stage(_, ctx) => {
            let full = move || ctx.presentation.get() == Presentation::Full;
            inner
                .w_full()
                .style_when(full, |s| s.max_w(px(READING)).self_center().px_5().py_5())
                .style_when(move || !full(), |s| s.px_4().py_3())
        }
    }
}

/// Renders a pull request detail, an issue detail, or the loading/retry view while waiting on GitHub.
pub(super) fn item_detail_view(
    host: Host,
    mode: DetailMode,
    project: ProjectId,
    kind: GitHubKind,
    number: u64,
    detail: Memo<Option<GitHubDetail>>,
    loading: Memo<bool>,
) -> AnyElement {
    let shown = Shown::new(host, mode, ForgeItem { project, kind, number });
    let detail_kind = computed(move || {
        detail.with(|d| match d {
            Some(GitHubDetail::Pull(_)) => DetailKind::Pull,
            Some(GitHubDetail::Issue(_)) => DetailKind::Issue,
            None => DetailKind::None,
        })
    });
    dynamic(move || match detail_kind.get() {
        DetailKind::Pull => {
            let pull = computed(move || match detail.get() {
                Some(GitHubDetail::Pull(p)) => Some(*p),
                _ => None,
            });
            untracked(|| pull_detail_view(host, mode, shown, pull)).into_element()
        }
        DetailKind::Issue => {
            let issue = computed(move || match detail.get() {
                Some(GitHubDetail::Issue(i)) => Some(*i),
                _ => None,
            });
            untracked(|| issue_detail_view(host, mode, shown, issue)).into_element()
        }
        DetailKind::None => untracked(|| awaited_item(host, shown, loading)).into_element(),
    })
    .into_element()
}

/// Whether the forge of `detail` does what `can` names. A host too old to tell only has GitHub's, which
/// does it all; once `capabilities.declared` is set (as for current adapters and plugin forges),
/// false flags are honored even when every optional capability is off.
fn forge_can(detail: &PullDetail, can: fn(&ForgeCapabilities) -> bool) -> bool {
    (!detail.capabilities.declared && detail.capabilities.is_empty()) || can(&detail.capabilities)
}

fn request_check_log(host: Host, project: ProjectId, commit: String, check: String, url: String) {
    let key = (commit.clone(), check.clone(), url.clone());
    host.github().update(|g| {
        g.check_log_errors.remove(&key);
        g.check_log_loading = Some(key.clone());
    });
    if !host.ask(Call::GitHubCheckLog { project, commit, check, url, tail_lines: None }) {
        host.github().update(|g| {
            if g.check_log_loading.as_ref() == Some(&key) {
                g.check_log_loading = None;
            }
            g.check_log_errors.insert(key, tr_string("app.github_detail.could_not_reach_the_host_to_load_failure"));
        });
    }
}

fn request_pull_files(host: Host, project: ProjectId, repo: String, number: u64, head: String) {
    let key = (repo, number, head.clone());
    host.github().update(|g| {
        g.pull_files_errors.remove(&key);
        g.pull_files_loading = Some(key.clone());
    });
    if !host.ask(Call::GitHubPullFiles { project, number, head }) {
        host.github().update(|g| {
            if g.pull_files_loading.as_ref() == Some(&key) {
                g.pull_files_loading = None;
            }
            g.pull_files_errors.insert(key, tr_string("app.github_detail.could_not_reach_the_host_to_load_changed"));
        });
    }
}

/// Builds native [`DiffDecoration`] line highlights for GitHub review threads anchored to lines in
/// a changed file. Multiple threads on the same line collapse to a single decoration, preferring
/// `unresolved_bg` if any thread on that line is unresolved.
fn review_thread_decorations(
    file_path: &str,
    file_status: &str,
    threads: &[ReviewThread],
    unresolved_bg: AdaptiveColor,
    resolved_bg: AdaptiveColor,
) -> Vec<DiffDecoration> {
    let side = if file_status == "removed" { DiffSide::Old } else { DiffSide::New };
    let mut by_line: BTreeMap<u32, bool> = BTreeMap::new();
    for thread in threads {
        let Some(line) = thread.line.filter(|&l| l > 0) else {
            continue;
        };
        let has_unresolved = by_line.entry(line).or_insert(false);
        if !thread.resolved {
            *has_unresolved = true;
        }
    }
    by_line
        .into_iter()
        .map(|(line, has_unresolved)| {
            let zero = line - 1;
            let range = EditorRange::new(EditorPosition::new(zero, 0), EditorPosition::new(zero, u32::MAX));
            let bg = if has_unresolved { unresolved_bg } else { resolved_bg };
            let mut dec = DiffDecoration::new(side, range).line_style(Style::from(StyleRefinement::default().bg(bg)));
            if !file_path.is_empty() {
                dec = dec.path(file_path.to_owned());
            }
            dec
        })
        .collect()
}

pub(super) fn check_presentation(item: &CheckItem) -> (Icon, GitHubTone, String) {
    if item.awaiting_approval {
        return (Icon::Eye, GitHubTone::Warning, tr_string("app.github_detail.awaiting_approval"));
    }
    match item.conclusion.as_str() {
        "failure" | "timed_out" | "startup_failure" | "error" => {
            (Icon::Conflict, GitHubTone::Danger, tr_string("app.sessions_team.failed"))
        }
        "success" => (Icon::Check, GitHubTone::Success, tr_string("app.github_detail.passed")),
        "skipped" | "neutral" | "cancelled" => (Icon::Minus, GitHubTone::Neutral, item.conclusion.clone()),
        _ if item.status == "expected" => (Icon::Arc, GitHubTone::Warning, tr_string("app.sessions_team.waiting")),
        _ if item.status != "completed" && !item.status.is_empty() => {
            (Icon::Arc, GitHubTone::Warning, tr_string("common.running"))
        }
        _ => (Icon::Minus, GitHubTone::Neutral, item.status.clone()),
    }
}

fn issue_detail_view(host: Host, mode: DetailMode, shown: Shown, issue: Memo<Option<IssueDetail>>) -> View {
    let count = computed(move || issue.with(|issue| issue.as_ref().map_or(0, |issue| issue.comments.len())));
    let composer = comment_box(shown, count);
    let headed = computed(move || issue.with(|issue| issue.as_ref().map(|issue| Headed::issue(&issue.summary))));
    let head = (!mode.is_stage()).then(|| dynamic(move || headed.get().map(|headed| headed.head(host, shown, |_| {}))));
    let unfolded = signal(false);
    let linked = computed(move || {
        issue.with(|issue| issue.as_ref().map(|issue| issue.summary.linked_sessions.clone()).unwrap_or_default())
    });
    let content = dynamic(move || {
        let Some(detail) = issue.get() else {
            return view().into_element();
        };
        let pictures = Pictures::new(detail.pictures);
        view()
            .gap_4()
            .child(mode.is_stage().then(|| headed.get().map(|headed| headed.in_stage(shown, |_| {}))).flatten())
            .child(description(host, &detail.body, &pictures, unfolded))
            .child(session_rows(host, shown, linked))
            .child(comments_section(host, &detail.comments, &pictures))
            .into_element()
    });
    let body = detail_column(mode, view().gap_4().child(content).child(composer));
    let page = stage_scroll_when(Some(computed(move || mode.is_stage())))
        .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
        .child(body);
    view().flex_1().min_h(px(0.0)).child(head).child(page).child(issue_foot(host, shown, issue))
}

/// A pull request or an issue on its way, or that could not be loaded. When the list already
/// carries a summary for it, shows its header right away above the loading line.
fn awaited_item(host: Host, shown: Shown, loading: Memo<bool>) -> View {
    let head = shown.list().and_then(|_| Headed::listed(shown));
    let head = head.map(|headed| headed.head(host, shown, |_| {}));
    view().flex_1().min_h(px(0.0)).child(head).child(awaited(shown, loading))
}

/// A pull request or an issue on its way, or that could not be loaded.
fn awaited(shown: Shown, loading: Memo<bool>) -> View {
    let trouble = computed(move || shown.trouble());
    let says = move || -> SharedString {
        if loading.get() {
            tr("app.github_detail.loading_details")
        } else if let Some(why) = trouble.get() {
            why.into()
        } else {
            tr("app.github_detail.could_not_load_details")
        }
    };
    let retry = when(
        move || !loading.get(),
        move || {
            let again = move || shown.load_again();
            button(Variant::Default, Size::Sm, Tr("common.try_again")).on_press(again).nav_focus_in_scope(
                2,
                10,
                true,
                move || {
                    again();
                    true
                },
            )
        },
    );
    view()
        .flex_1()
        .gap_3()
        .px_6()
        .items_center()
        .justify_center()
        .child(label(says, Type::Meta).text_center().text_pretty().text_color(crate::ui::paint::MUTED_FG))
        .child(retry)
}

fn pull_detail_view(host: Host, mode: DetailMode, shown: Shown, pull: Memo<Option<PullDetail>>) -> View {
    let number = shown.number();
    shown.follow_revert();
    let active_tab = signal("conversation");
    let tab_shown = move |tab: &'static str| Some(computed(move || mode.is_stage() && active_tab.get() == tab));
    let show_resolved = signal(false);
    let unfolded = signal(false);
    let expanded_checks: Signal<HashSet<(String, String)>> = signal(HashSet::new());

    // Auto-refresh open PRs when a linked session's CI / PR Watch state changes, and poll
    // periodically while checks or mergeability are still in flight.
    let repo_slug = computed(move || {
        let from_proj = project_repo_slug(host, &shown.project());
        if !from_proj.is_empty() {
            return from_proj;
        }
        pull.with(|p| p.as_ref().map(|d| d.summary.repo.to_lowercase()).unwrap_or_default())
    });
    let live = computed(move || {
        let repo = repo_slug.get();
        host.with_sessions(|all| pr_live_signal(all, &repo, number))
    });
    let prev_live = stored(RefCell::new(None::<PrLiveSignal>));
    effect(move || {
        let current = live.get();
        let changed = prev_live.with(|slot| {
            let mut prev = slot.borrow_mut();
            let changed = prev.as_ref().is_some_and(|p| *p != current);
            *prev = Some(current);
            changed
        });
        if changed {
            refresh_detail_quietly(host, shown.project(), GitHubKind::PullRequest, number);
        }
    });
    let poll = move || {
        if untracked(lifecycle) == nsh_core::platform::Lifecycle::Background {
            return;
        }
        let needs = pull.with_untracked(|p| {
            p.as_ref().is_some_and(|d| {
                let live_now = live.get_untracked();
                pull_needs_auto_poll(d, &live_now, host.clock().now_ms() as u64)
            })
        });
        if needs {
            refresh_detail_quietly(host, shown.project(), GitHubKind::PullRequest, number);
        }
    };
    let checks_to_come = computed(move || pull.with(|p| p.as_ref().is_some_and(|d| d.checks_to_come)));
    effect(move || {
        let every = if checks_to_come.get() { CHECKS_TO_COME_POLL_INTERVAL } else { PR_DETAIL_POLL_INTERVAL };
        set_interval(every, poll);
    });

    let files_key = computed(move || {
        pull.with(|p| p.as_ref().map(|d| (d.summary.repo.clone(), d.summary.number, d.summary.head_sha.clone())))
    });
    let fetch_files = move || {
        if let Some((repo, num, head)) = files_key.get_untracked() {
            request_pull_files(host, shown.project(), repo, num, head);
        }
    };
    let ensure_files = move || {
        let Some(key) = files_key.get_untracked() else { return };
        let needs = host
            .github()
            .with_untracked(|g| !g.pull_files.contains_key(&key) && g.pull_files_loading.as_ref() != Some(&key));
        if needs {
            fetch_files();
        }
    };
    effect(move || {
        if active_tab.get() == "files" && files_key.get().is_some() {
            ensure_files();
        }
    });

    let tabs = computed(move || {
        pull.with(|pull| {
            let count = |of: fn(&PullDetail) -> usize| pull.as_ref().map_or(0, of);
            let tab = |key, label, count| GhDetailTab { key, label: tr(label), count };
            vec![
                tab("conversation", "app.github_detail.conversation", count(|p| p.comments.len() + p.threads.len())),
                tab("checks", "app.github_detail.checks", count(|p| p.checks.len())),
                tab("files", "app.github_detail.files", count(|p| p.changed_files as usize)),
            ]
        })
    });
    let on_choose_tab = move |key| {
        active_tab.set(key);
        if key == "files" {
            ensure_files();
        }
    };
    let tab_bar = dynamic(move || {
        let tab_items = tabs.get();
        if mode.is_stage() {
            gh_detail_tabs_in_stage(tab_items, move || active_tab.get(), on_choose_tab).into_element()
        } else {
            gh_detail_tabs(tab_items, move || active_tab.get(), on_choose_tab).into_element()
        }
    });

    let headed =
        computed(move || pull.with(|pull| pull.as_ref().map(|pull| Headed::pull(&pull.summary, facts::of_pull(pull)))));
    let head =
        (!mode.is_stage()).then(|| dynamic(move || headed.get().map(|headed| headed.head(host, shown, on_choose_tab))));
    let linked = computed(move || {
        pull.with(|pull| pull.as_ref().map(|pull| pull.summary.linked_sessions.clone()).unwrap_or_default())
    });
    let sessions = sessions_over_foot(host, shown, linked);
    let foot = pull_foot(host, shown, pull);

    let zone = if mode.is_stage() { NavZone::Stage } else { NavZone::Session };
    // Only what is said, so that a check that passes does not lay the conversation out again.
    let said = computed(move || {
        pull.with(|pull| {
            let pull = pull.as_ref()?;
            Some(PullDetail {
                checks: Vec::new(),
                checks_to_come: false,
                allowed_merge_methods: Vec::new(),
                ..pull.clone()
            })
        })
    });
    let conversation_body = focus_scope(
        zone,
        move || active_tab.get() == "conversation",
        false,
        None,
        move || {
            let content = dynamic(move || {
                let Some(pull) = said.get() else {
                    return view().into_element();
                };
                let pictures = Pictures::new(pull.pictures.clone());
                let threads = Threads::new(host, &pull.threads, &pictures, show_resolved);
                let stage_head = mode
                    .is_stage()
                    .then(|| dynamic(move || headed.get().map(|headed| headed.in_stage(shown, on_choose_tab))));
                view()
                    .gap_4()
                    .child(stage_head)
                    .child(branch_line(&pull))
                    .child(description(host, &pull.body, &pictures, unfolded))
                    .child(threads.unresolved)
                    .child(comments_section(host, &pull.comments, &pictures))
                    .child(threads.resolved)
                    .into_element()
            });
            let pr_comment_count = computed(move || pull.with(|p| p.as_ref().map_or(0, |d| d.comments.len())));
            let comment_composer = comment_box(shown, pr_comment_count);
            detail_column(mode, view().gap_4().child(content).child(comment_composer))
        },
    );

    let checks_active = move || active_tab.get() == "checks";
    let checks_state = computed(move || {
        pull.with(|p| {
            let d = p.as_ref()?;
            let mut sorted = d.checks.clone();
            sorted.sort_by_key(check_sort_rank);
            Some((d.summary.head_sha.clone(), sorted, d.checks_to_come, forge_can(d, |can| can.check_logs)))
        })
    });
    let checks_body = focus_scope(zone, checks_active, false, None, move || {
        dynamic(move || {
            let Some((head_sha, sorted_checks, to_come, has_logs)) = checks_state.get() else {
                return view().into_element();
            };
            if sorted_checks.is_empty() {
                let says = if to_come {
                    tr("app.github_detail.waiting_for_checks_to_start")
                } else {
                    tr("app.github_detail.no_checks_reported_for_this_pull_request")
                };
                detail_column(mode, view().child(quiet(says))).into_element()
            } else {
                let summary =
                    mode.is_stage().then(|| Checks::of(&sorted_checks)).flatten().map(|checks| {
                        gh_status_when(checks.glyph, checks.tone, checks.says, checks.then, checks_active)
                    });
                let rows: Vec<AnyElement> = sorted_checks
                    .iter()
                    .map(|c| {
                        let (glyph, tone, state) = check_presentation(c);
                        if has_logs && tone == GitHubTone::Danger {
                            let expand_key = stored((head_sha.clone(), c.name.clone()));
                            let key = stored((head_sha.clone(), c.name.clone(), c.url.clone()));
                            let is_expanded =
                                move || expand_key.with(|ek| expanded_checks.with(|set| set.contains(ek)));
                            let log_state = move || {
                                key.with(|k| {
                                    host.github().with(|g| {
                                        if let Some(text) = g.check_logs.get(k) {
                                            GhCheckLogState::Loaded(SharedString::from(text.clone()))
                                        } else if g.check_log_loading.as_ref() == Some(k) {
                                            GhCheckLogState::Loading
                                        } else if let Some(err) = g.check_log_errors.get(k) {
                                            GhCheckLogState::Error(SharedString::from(err.clone()))
                                        } else {
                                            GhCheckLogState::Idle
                                        }
                                    })
                                })
                            };
                            let fetch = move || {
                                let (commit, check, url) = key.get();
                                request_check_log(host, shown.project(), commit, check, url);
                            };
                            let on_toggle = move || {
                                let ek = expand_key.get();
                                let mut opening = false;
                                expanded_checks.update(|set| {
                                    if !set.remove(&ek) {
                                        set.insert(ek);
                                        opening = true;
                                    }
                                });
                                if opening && matches!(untracked(log_state), GhCheckLogState::Idle) {
                                    fetch();
                                }
                            };
                            gh_check_log_row(
                                c.name.clone(),
                                state,
                                c.url.clone(),
                                is_expanded,
                                log_state,
                                on_toggle,
                                fetch,
                            )
                            .into_element()
                        } else {
                            gh_check_row(glyph, c.name.clone(), state, tone, c.url.clone(), checks_active)
                                .into_element()
                        }
                    })
                    .collect();
                detail_column(mode, view().gap_3().child(summary).child(view().gap_1().children(rows))).into_element()
            }
        })
    });

    let files_meta = computed(move || {
        pull.with(|p| {
            p.as_ref().map(|d| (d.additions, d.deletions, d.threads.clone(), Pictures::new(d.pictures.clone())))
        })
    });
    let pull_files_state = computed(move || {
        let key = files_key.get()?;
        let state = host.github().with(|g| {
            if let Some(files) = g.pull_files.get(&key) {
                Ok(Some(files.clone()))
            } else if g.pull_files_loading.as_ref() == Some(&key) {
                Ok(None)
            } else if let Some(err) = g.pull_files_errors.get(&key) {
                Err(err.clone())
            } else {
                Ok(None)
            }
        });
        Some((key, state))
    });
    let expanded_map: Signal<HashSet<String>> = signal(HashSet::new());
    let seeded_files_key: Stored<Option<(String, u64, String)>> = stored(None);
    let files_body = focus_scope(
        zone,
        move || active_tab.get() == "files",
        false,
        None,
        move || {
            dynamic(move || {
                let Some((key, state)) = pull_files_state.get() else {
                    return view().into_element();
                };
                let (total_add, total_del, threads_snapshot, pictures) = files_meta.get().unwrap_or_default();
                let all_threads = stored(threads_snapshot);
                let pictures = stored(pictures);
                match state {
                    Ok(None) => detail_column(mode, view().child(quiet(tr("app.github_detail.loading_changed_files"))))
                        .into_element(),
                    Err(why) => detail_column(
                        mode,
                        view()
                            .gap_3()
                            .child(
                                label(move || SharedString::from(why.clone()), Type::Meta)
                                    .text_pretty()
                                    .text_color(crate::ui::paint::MUTED_FG),
                            )
                            .child(
                                button(Variant::Default, Size::Sm, Tr("common.retry"))
                                    .self_start()
                                    .on_press(fetch_files)
                                    .nav_focus_in_scope(2, 10, false, move || {
                                        fetch_files();
                                        true
                                    }),
                            ),
                    )
                    .into_element(),
                    Ok(Some(files)) if files.is_empty() => {
                        detail_column(mode, view().child(quiet(tr("app.github_detail.no_changed_files"))))
                            .into_element()
                    }
                    Ok(Some(files)) => {
                        let count = files.len();
                        let auto_expand_all = count <= 5;
                        if seeded_files_key.with(|prev| prev.as_ref() != Some(&key)) {
                            let initial: HashSet<String> = files
                                .iter()
                                .filter(|f| {
                                    auto_expand_all
                                        || all_threads.with(|ts| ts.iter().any(|t| !t.resolved && t.path == f.path))
                                })
                                .map(|f| f.path.clone())
                                .collect();
                            seeded_files_key.replace(Some(key));
                            untracked(|| expanded_map.set(initial));
                        }
                        let all_paths = stored(files.iter().map(|f| f.path.clone()).collect::<Vec<_>>());
                        let all_open = move || expanded_map.with(|set| set.len() == count);
                        let toggle_all = (count > 1).then(|| {
                            let says = move || {
                                if all_open() {
                                    tr("app.github_detail.collapse_all")
                                } else {
                                    tr("app.github_detail.expand_all")
                                }
                            };
                            let flip_all = move || {
                                if all_open() {
                                    expanded_map.set(HashSet::new());
                                } else {
                                    expanded_map.set(all_paths.get().into_iter().collect());
                                }
                            };
                            button(Variant::Default, Size::Sm, says).on_press(flip_all).nav_focus_in_scope(
                                2,
                                10,
                                false,
                                move || {
                                    flip_all();
                                    true
                                },
                            )
                        });
                        let noun = if count == 1 { "file" } else { "files" };
                        let summary_text =
                            SharedString::from(format!("{count} {noun} changed \u{b7} +{total_add} -{total_del}"));
                        let summary_bar = view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                label(move || summary_text.clone(), Type::Meta)
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .tabular_nums()
                                    .font_weight(STRONG)
                                    .text_color(crate::ui::paint::MUTED_FG),
                            )
                            .child(toggle_all);
                        let cards: Vec<View> = files
                            .into_iter()
                            .map(|f| {
                                let path_key = stored(f.path.clone());
                                let file_threads: Vec<ReviewThread> =
                                    all_threads.with(|ts| ts.iter().filter(|t| t.path == f.path).cloned().collect());
                                let thread_count = file_threads.len();
                                let decorations = review_thread_decorations(
                                    &f.path,
                                    &f.status,
                                    &file_threads,
                                    ink(Ink::AttentionWash),
                                    ink(Ink::LiveWash),
                                );
                                let threads_stored = stored(file_threads);
                                let is_open = move || path_key.with(|p| expanded_map.with(|set| set.contains(p)));
                                let on_toggle = move || {
                                    let p = path_key.get();
                                    expanded_map.update(|set| {
                                        if !set.remove(&p) {
                                            set.insert(p);
                                        }
                                    });
                                };
                                let build_threads = move || {
                                    let pictures = pictures.get();
                                    threads_stored
                                        .with(|ts| ts.iter().map(|t| review_thread_card(host, t, &pictures)).collect())
                                };
                                gh_file_diff_card(
                                    f.path,
                                    f.status,
                                    f.additions,
                                    f.deletions,
                                    f.patch,
                                    thread_count,
                                    decorations,
                                    is_open,
                                    on_toggle,
                                    build_threads,
                                )
                            })
                            .collect();
                        detail_column(mode, view().gap_3().child(summary_bar).children(cards)).into_element()
                    }
                }
            })
        },
    );

    let page_width = signal(360.0_f32);
    let page = view()
        .flex_1()
        .min_h(px(0.0))
        .test_id("gh-pr-tabs-body")
        .on_layout(move |bounds: &Bounds<Points>| {
            if bounds.size.width.0 > 0.0 && (page_width.get_untracked() - bounds.size.width.0).abs() > 0.5 {
                page_width.set(bounds.size.width.0);
            }
        })
        .pan_activation(PanActivation::default().active_offset_x(px(18.0)).fail_offset_y(px(10.0)))
        .pan_scroll_handoff(|| !is_desktop())
        .pan_enabled(move || !is_desktop() && active_tab.get() != "files")
        .on_pan_end(move |event: &PanEvent| {
            // Leave the leading edge to native back-swipe or iPad list-reveal.
            if event.origin.x.0 <= 24.0 {
                return;
            }
            let width = page_width.get_untracked().max(240.0);
            let dx = event.translation.x.0;
            let step = if dx < 0.0
                && swipe_committed(event.cancelled, -dx, -event.velocity_x, width, SwipeRule::HORIZONTAL_TAB)
            {
                Some(1_isize)
            } else if dx > 0.0
                && swipe_committed(event.cancelled, dx, event.velocity_x, width, SwipeRule::HORIZONTAL_TAB)
            {
                Some(-1_isize)
            } else {
                None
            };
            if let Some(dir) = step
                && let Some(next) = next_pr_tab(active_tab.get_untracked(), dir)
            {
                active_tab.set(next);
                if next == "files" {
                    ensure_files();
                }
            }
        })
        .child(
            stage_scroll_when(tab_shown("conversation"))
                .fading_edge_length(|| nsh_core::FadingEdge { start: px(0.0), end: px(16.0) })
                .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
                .style_when(move || active_tab.get() != "conversation", |s| s.hidden())
                .child(conversation_body),
        )
        .child(
            stage_scroll_when(tab_shown("checks"))
                .fading_edge_length(|| nsh_core::FadingEdge { start: px(0.0), end: px(16.0) })
                .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
                .style_when(move || active_tab.get() != "checks", |s| s.hidden())
                .child(checks_body),
        )
        .child(
            stage_scroll_when(tab_shown("files"))
                .fading_edge_length(|| nsh_core::FadingEdge { start: px(0.0), end: px(16.0) })
                .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
                .style_when(move || active_tab.get() != "files", |s| s.hidden())
                .child(files_body),
        );
    view().flex_1().min_h(px(0.0)).child(head).child(tab_bar).child(page).child(sessions).child(foot)
}

/// Steps from `current` PR detail tab by `dir` (`+1` forward on swipe left, `-1` backward on swipe right).
fn next_pr_tab(current: &'static str, dir: isize) -> Option<&'static str> {
    const TABS: [&str; 3] = ["conversation", "checks", "files"];
    let at = TABS.iter().position(|&t| t == current)? as isize;
    let next = at + dir;
    (0..TABS.len() as isize).contains(&next).then(|| TABS[next as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(path: &str, line: Option<u32>, resolved: bool) -> ReviewThread {
        ReviewThread {
            id: String::new(),
            path: path.to_owned(),
            line,
            author: String::new(),
            body: String::new(),
            resolved,
            updated_ms: 0,
            comments: Vec::new(),
        }
    }

    #[test]
    fn review_thread_decorations_maps_dedupes_and_handles_removed_files() {
        let unresolved_bg = AdaptiveColor::new(rgb(0xFFF3E0), rgb(0x3A2A12));
        let resolved_bg = AdaptiveColor::new(rgb(0xEEEEF0), rgb(0x2C2C2E));
        let unresolved_style = Style::from(StyleRefinement::default().bg(unresolved_bg));
        let resolved_style = Style::from(StyleRefinement::default().bg(resolved_bg));

        let threads = vec![
            thread("src/lib.rs", None, false),
            thread("src/lib.rs", Some(0), false),
            thread("src/lib.rs", Some(25), true),
            thread("src/lib.rs", Some(10), true),
            thread("src/lib.rs", Some(10), false),
        ];
        let decs = review_thread_decorations("src/lib.rs", "modified", &threads, unresolved_bg, resolved_bg);
        assert_eq!(decs.len(), 2);

        // Line 10 has both a resolved and unresolved thread -> collapsed, unresolved wins.
        assert_eq!(decs[0].side, DiffSide::New);
        assert_eq!(decs[0].path, Some(SharedString::from("src/lib.rs")));
        assert_eq!(decs[0].range, EditorRange::new(EditorPosition::new(9, 0), EditorPosition::new(9, u32::MAX)));
        assert_eq!(decs[0].line_style.as_ref(), Some(&unresolved_style));

        // Line 25 has only a resolved thread -> resolved highlight.
        assert_eq!(decs[1].side, DiffSide::New);
        assert_eq!(decs[1].path, Some(SharedString::from("src/lib.rs")));
        assert_eq!(decs[1].range, EditorRange::new(EditorPosition::new(24, 0), EditorPosition::new(24, u32::MAX)));
        assert_eq!(decs[1].line_style.as_ref(), Some(&resolved_style));

        // Removed files anchor decorations to DiffSide::Old.
        let removed = review_thread_decorations(
            "src/old.rs",
            "removed",
            &[thread("src/old.rs", Some(3), false)],
            unresolved_bg,
            resolved_bg,
        );
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].side, DiffSide::Old);
        assert_eq!(removed[0].path, Some(SharedString::from("src/old.rs")));
        assert_eq!(removed[0].range, EditorRange::new(EditorPosition::new(2, 0), EditorPosition::new(2, u32::MAX)));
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
