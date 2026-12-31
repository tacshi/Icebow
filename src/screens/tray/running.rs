//! Active chips shown under the Line beside where the session runs: sidecars, dev servers,
//! background tasks (as a fixed compact chip), branch checks, and session pull requests folded
//! into at most two chips (Open and Merged/Closed) once a group holds two or more PRs.

use std::cell::Cell;

use icebow_proto::{Ci, CiState, GitHubKind, GitHubLink, SessionId, Shell, Task};
use nsh_core::prelude::*;

use super::{
    SidecarChipSummary, SidecarEntry, TICKS, dev_server_chip_says, open_checks, open_dev_server, open_sidecar,
    sidecar_chip_summary, sidecar_entry_from_bound,
};
use crate::{
    desk::Desk,
    host::Host,
    i18n::{tr, tr_args_string, tr_string},
    keybindings::{ActionId, NavMode, NavZone},
    screens::{
        github::{
            self, PrStanding, PrState, cached_pr_ci_state, finished_prs_group_summary, link_repo_slug,
            open_prs_group_summary, pr_can_show_running_checks, pr_dedup_key, pr_group_tooltip_detail, pr_item_key,
            pr_label_prefix, pr_matches_link, pr_row_prefix, pr_standing_with_ci, primary_pull_request,
            pull_request_chip_state, pull_request_chip_state_with_ci, pull_requests, running_checks,
            split_under_line_prs,
        },
        panels::background,
    },
    stage::{Stage, SurfaceId},
    timeline,
    ui::{
        NavFocusable, PullRequestChipStatus, PullRequestGroupChip, PullRequestGroupSummary, PullRequestPickItem,
        Running, SidecarChipTone, action_badge, background_chip, bindable, fingers, pull_request_chip, running_chip,
        sidecar_chip,
    },
};

/// What the chip under the Line says while tasks run: a short fixed label (`Background` or
/// `Background (N)`) so long command titles never bloat the bottom strip.
pub(super) fn running_says(tasks: &[Task]) -> Option<String> {
    let live = tasks.iter().filter(|task| timeline::live(task)).count();
    match live {
        0 => None,
        1 => Some(tr_string("results.background")),
        n => Some(tr_args_string("app.screens_tray.background_count", &[("count", &n)])),
    }
}

/// How long the chip under the Line says they have run: since the first of them began.
pub(super) fn running_for(tasks: &[Task], now_ms: u64) -> Option<String> {
    let live = tasks.iter().filter(|task| timeline::live(task));
    let since = live.map(|task| task.since_ms).filter(|since| *since > 0).min()?;
    Some(timeline::lasted(now_ms.saturating_sub(since)))
}

/// Hover tooltip title, hover tooltip detail, and screen-reader task summary for the compact
/// background-task chip: reveals every live task's name without spending width in the strip.
pub(super) fn running_tooltip(tasks: &[Task], now_ms: u64) -> (String, String) {
    let live: Vec<&Task> = tasks.iter().filter(|task| timeline::live(task)).collect();
    let task_elapsed = |task: &Task| -> Option<String> {
        (task.since_ms > 0).then(|| timeline::lasted(now_ms.saturating_sub(task.since_ms)))
    };
    match live.as_slice() {
        [] => (String::new(), String::new()),
        [one] => {
            let title = if one.name.is_empty() { tr_string("common.running") } else { one.name.clone() };
            let how = background::how(one);
            let detail = match task_elapsed(one) {
                Some(lasted) => format!("{how} \u{b7} {lasted}"),
                None => how.to_string(),
            };
            (title, detail)
        }
        many => {
            let title = tr_args_string("app.screens_tray.n_running", &[("count", &many.len())]);
            let detail = many
                .iter()
                .map(|task| {
                    let name = if task.name.is_empty() { tr_string("common.running") } else { task.name.clone() };
                    match task_elapsed(task) {
                        Some(lasted) => format!("{name} ({lasted})"),
                        None => name,
                    }
                })
                .collect::<Vec<_>>()
                .join(" \u{b7} ");
            (title, detail)
        }
    }
}

/// Spoken list of live background task names for assistive technology (always names every live
/// task, even when two or more run together).
pub(super) fn running_spoken_tasks(tasks: &[Task], now_ms: u64) -> String {
    let live = tasks.iter().filter(|task| timeline::live(task)).count();
    let (title, detail) = running_tooltip(tasks, now_ms);
    if live > 1 { detail } else { title }
}

pub(super) fn checks_running(ci: &Ci) -> String {
    match &ci.pr {
        Some(pr) => format!("PR #{} \u{b7} Running", pr.number),
        None => tr_string("app.screens_tray.checks_running"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrBucketMode {
    None,
    Single,
    Folded,
}

impl PrBucketMode {
    fn of(len: usize) -> Self {
        match len {
            0 => Self::None,
            1 => Self::Single,
            _ => Self::Folded,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrGroupKind {
    Open,
    Finished,
}

/// Presence and chip counts across every source rendered by [`running`]. Exhaustive
/// destructuring keeps phone under-Line visibility and glide triggers in lockstep with what
/// [`running`] renders.
#[derive(Clone, Copy, PartialEq, Eq)]
struct RunningShape {
    sidecar: bool,
    servers: usize,
    background: bool,
    branch_ci: bool,
    open_prs: usize,
    finished_prs: usize,
    team_prs: usize,
}

impl RunningShape {
    fn any(self) -> bool {
        let Self { sidecar, servers, background, branch_ci, open_prs, finished_prs, team_prs } = self;
        sidecar || servers > 0 || background || branch_ci || open_prs > 0 || finished_prs > 0 || team_prs > 0
    }
}

/// Every reactive chip source rendered by [`running`] and [`running_under_line`], derived once so
/// a new chip kind cannot be added to one without updating the other.
#[derive(Clone, Copy)]
struct RunningParts {
    sidecar: Memo<Option<SidecarChipSummary>>,
    servers: Memo<Vec<Shell>>,
    tasks: Memo<Vec<Task>>,
    ci: Memo<Option<Ci>>,
    branch_ci: Memo<Option<Ci>>,
    prs: Memo<Vec<GitHubLink>>,
    open_prs: Memo<Vec<GitHubLink>>,
    finished_prs: Memo<Vec<GitHubLink>>,
    team_prs: Option<Memo<Vec<github::TeamPull>>>,
}

impl RunningParts {
    fn new(desk: Option<Desk>, host: Host, stage: Option<Stage>, id: Stored<SessionId>) -> Self {
        let of = move || host.session(&id.get());
        let sidecar = computed(move || {
            let desk = desk?;
            let sid = id.get();
            let entries: Vec<SidecarEntry> = desk
                .sidecars_for(host, &sid)
                .into_iter()
                .map(|bound| sidecar_entry_from_bound(desk, host, &sid, stage, bound))
                .collect();
            sidecar_chip_summary(&entries)
        });
        let servers = computed(move || {
            host.shells()
                .dev_servers_for(&id.get())
                .into_iter()
                .filter(|shell| shell.ended.is_none())
                .collect::<Vec<_>>()
        });
        let tasks = computed(move || of().map(|session| session.tasks).unwrap_or_default());
        let ci = computed(move || host.github_enabled().then(|| of().as_ref().and_then(running_checks)).flatten());
        let branch_ci = computed(move || ci.get().filter(|ci| ci.pr.is_none()));
        let prs = computed(move || {
            if host.github_enabled() { of().as_ref().map(pull_requests).unwrap_or_default() } else { Vec::new() }
        });
        let split_prs = computed(move || {
            let all = prs.get();
            of().map(|session| split_under_line_prs(&session, &all)).unwrap_or_else(|| (all, Vec::new()))
        });
        let open_prs = computed(move || split_prs.with(|(open, _)| open.clone()));
        let finished_prs = computed(move || split_prs.with(|(_, finished)| finished.clone()));
        let team_prs = desk.map(|desk| computed(move || github::team_pulls_led_by(desk, host, &id.get())));
        Self { sidecar, servers, tasks, ci, branch_ci, prs, open_prs, finished_prs, team_prs }
    }

    fn shape(self) -> RunningShape {
        let Self { sidecar, servers, tasks, ci: _, branch_ci, prs: _, open_prs, finished_prs, team_prs } = self;
        RunningShape {
            sidecar: sidecar.with(Option::is_some),
            servers: servers.with(Vec::len),
            background: tasks.with(|tasks| tasks.iter().any(timeline::live)),
            branch_ci: branch_ci.with(Option::is_some),
            open_prs: open_prs.with(Vec::len),
            finished_prs: finished_prs.with(Vec::len),
            team_prs: team_prs.map_or(0, |pulls| pulls.with(Vec::len)),
        }
    }

    fn render(
        self,
        desk: Option<Desk>,
        host: Host,
        stage: Option<Stage>,
        gh: github::Open,
        id: Stored<SessionId>,
    ) -> View {
        let Self { sidecar: sidecar_chip_state, servers, tasks, ci, branch_ci, prs, open_prs, finished_prs, team_prs } =
            self;
        let foot_aside = crate::ui::foot_aside_signal();
        let pane_focusable =
            move || desk.is_none_or(|d| !d.glancing() && !d.stage().is_full()) && foot_aside.is_none_or(|s| !s.get());
        let of = move || host.session(&id.get());

        let sidecar_shortcut = when(
            move || sidecar_chip_state.with(Option::is_some),
            move || {
                let agent = move || {
                    SharedString::from(
                        sidecar_chip_state.with(|s| s.as_ref().map(|c| c.agent.clone()).unwrap_or_default()),
                    )
                };
                let says = move || {
                    SharedString::from(
                        sidecar_chip_state.with(|s| s.as_ref().map(|c| c.says.clone()).unwrap_or_default()),
                    )
                };
                let detail = move || {
                    SharedString::from(
                        sidecar_chip_state.with(|s| s.as_ref().map(|c| c.detail.clone()).unwrap_or_default()),
                    )
                };
                let tone = move || sidecar_chip_state.with(|s| s.as_ref().map_or(SidecarChipTone::Quiet, |c| c.tone));
                let viewing = move || sidecar_chip_state.with(|s| s.as_ref().is_some_and(|c| c.viewing));
                let toggle_sidecar = move || {
                    let Some(summary) = sidecar_chip_state.get_untracked() else { return };
                    if summary.viewing {
                        if let Some(desk) = desk {
                            desk.close_active_sidecar();
                        } else if let Some(stage) = stage {
                            stage.close_beside();
                        }
                        return;
                    }
                    open_sidecar(desk, host, &summary.host_key, &summary.session);
                };
                sidecar_chip(agent, says, detail, tone, viewing)
                    .test_id("sidecar-shortcut-chip")
                    .on_press(toggle_sidecar)
                    .nav_focus_scoped_when(NavZone::Session, 2, 90, false, pane_focusable, move || {
                        let was_viewing = sidecar_chip_state.with_untracked(|s| s.as_ref().is_some_and(|c| c.viewing));
                        toggle_sidecar();
                        if !was_viewing && let Some(kb) = crate::keybindings::current_keybindings() {
                            kb.nav().focus_zone(NavZone::Stage);
                        }
                        true
                    })
            },
        );

        let dev_servers = each(
            move || servers.get(),
            |shell: &Shell| shell.id.clone(),
            move |entry, idx| {
                let says = move || SharedString::from(entry.with(dev_server_chip_says));
                let open_server = move || {
                    entry.with_untracked(|shell| {
                        let url = shell.dev_server.as_ref().and_then(|s| s.preview_url());
                        open_dev_server(desk, host, Some(id.get()), &shell.id, url.as_deref(), shell.ended.is_none());
                    });
                };
                let order = 100_u16.saturating_add(idx.get_untracked().min(99) as u16);
                running_chip(Running::Server, "app.screens_tray.dev_server", says, || None)
                    .test_id("dev-server-chip")
                    .on_press(open_server)
                    .nav_focus_scoped_when(NavZone::Session, 2, order, false, pane_focusable, move || {
                        open_server();
                        if let Some(kb) = crate::keybindings::current_keybindings() {
                            kb.nav().focus_zone(NavZone::Stage);
                        }
                        true
                    })
            },
        );

        let background = when(
            move || tasks.with(|tasks| tasks.iter().any(timeline::live)),
            move || {
                let pane_active = crate::keybindings::PaneActive::current();
                let now = host.clock().every(TICKS, move || pane_active.is_none_or(|gate| gate.get()));
                let says = move || SharedString::from(tasks.with(|tasks| running_says(tasks)).unwrap_or_default());
                let lasted = move || tasks.with(|tasks| running_for(tasks, now.get() as u64)).map(SharedString::from);
                let tip = move || tasks.with(|tasks| running_tooltip(tasks, now.get() as u64));
                let spoken_tasks =
                    move || SharedString::from(tasks.with(|t| running_spoken_tasks(t, now.get() as u64)));
                background_chip(
                    says,
                    lasted,
                    move || SharedString::from(tip().0),
                    move || SharedString::from(tip().1),
                    spoken_tasks,
                )
                .test_id("in-background")
                .on_press(move || host.open_background(&id.get()))
                .nav_focus_scoped_when(NavZone::Session, 2, 200, false, pane_focusable, move || {
                    host.open_background(&id.get());
                    if let Some(kb) = crate::keybindings::current_keybindings() {
                        kb.nav().set_mode(NavMode::Session);
                    }
                    true
                })
            },
        );

        let primary_pr = computed(move || {
            if host.github_enabled() {
                of().as_ref().and_then(primary_pull_request).map(|pr| pr_dedup_key(&pr))
            } else {
                None
            }
        });

        let checks = when(
            move || branch_ci.with(Option::is_some),
            move || {
                let says = move || {
                    SharedString::from(branch_ci.with(|ci| ci.as_ref().map(checks_running)).unwrap_or_default())
                };
                let open_this = move || {
                    branch_ci.with_untracked(|ci| open_checks(ci.as_ref()));
                };
                running_chip(Running::Checks, "app.screens_tray.checks", says, || None)
                    .on_press(open_this)
                    .nav_focus_scoped_when(NavZone::Session, 2, 300, false, pane_focusable, move || {
                        open_this();
                        if let Some(kb) = crate::keybindings::current_keybindings() {
                            kb.nav().set_mode(NavMode::Session);
                        }
                        true
                    })
            },
        );

        let pr_ctx = PrStripCtx { host, stage, gh, id, ci, all_prs: prs, primary_pr, pane_focusable };
        let open_mode = computed(move || PrBucketMode::of(open_prs.with(Vec::len)));
        let finished_mode = computed(move || PrBucketMode::of(finished_prs.with(Vec::len)));

        let open_pr_slot = dynamic(move || match open_mode.get() {
            PrBucketMode::None => view().hidden().into_element(),
            PrBucketMode::Single => untracked(|| pr_ctx.single_chip(open_prs, 400)),
            PrBucketMode::Folded => untracked(|| pr_ctx.group_chip(open_prs, PrGroupKind::Open, 400)),
        });

        let finished_pr_slot = dynamic(move || match finished_mode.get() {
            PrBucketMode::None => view().hidden().into_element(),
            PrBucketMode::Single => untracked(|| pr_ctx.single_chip(finished_prs, 450)),
            PrBucketMode::Folded => untracked(|| pr_ctx.group_chip(finished_prs, PrGroupKind::Finished, 450)),
        });

        let team_prs = desk.zip(team_prs).map(|(desk, pulls)| {
            github::team_pulls_under_line_chips(desk, host, gh, move || id.get(), pulls, pane_focusable)
        });

        view()
            .flex_row()
            .flex_wrap()
            .gap_y_1()
            .style_when(|| !fingers(), |row| row.justify_end())
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .items_center()
            .gap_x_1p5()
            .child(sidecar_shortcut)
            .child(dev_servers)
            .child(background)
            .child(checks)
            .child(open_pr_slot)
            .child(finished_pr_slot)
            .children(team_prs.into_iter().flatten())
    }
}

#[derive(Clone, Copy)]
struct PrStripCtx<F> {
    host: Host,
    stage: Option<Stage>,
    gh: github::Open,
    id: Stored<SessionId>,
    ci: Memo<Option<Ci>>,
    all_prs: Memo<Vec<GitHubLink>>,
    primary_pr: Memo<Option<(String, u64)>>,
    pane_focusable: F,
}

impl<F: Fn() -> bool + Copy + 'static> PrStripCtx<F> {
    fn session(self) -> Option<icebow_proto::SessionSummary> {
        self.host.session(&self.id.get())
    }

    fn is_viewing(self, link: &GitHubLink) -> bool {
        is_viewing_pr(self.host, self.stage, link)
    }

    fn pick_by_key(self, key: &SharedString) {
        let Some(session) = untracked(|| self.session()) else { return };
        if let Some(link) = self.all_prs.get_untracked().into_iter().find(|pr| pr_item_key(pr) == *key) {
            github::open_link(self.host, self.gh, &link, &session);
        }
    }

    fn single_chip(self, bucket: Memo<Vec<GitHubLink>>, order: u16) -> AnyElement {
        let entry = computed(move || bucket.with(|list| list.first().cloned()));
        let is_primary = move || {
            is_desktop()
                && (self.pane_focusable)()
                && entry.with(|e| {
                    e.as_ref().is_some_and(|pr| self.primary_pr.with(|p| p.as_ref() == Some(&pr_dedup_key(pr))))
                })
        };
        let detail_ci = computed(move || entry.get().and_then(|link| cached_pr_ci_state(self.host, &link)));
        let is_running = computed(move || {
            let Some(link) = entry.get() else { return false };
            let session = self.session();
            self.ci.with(|ci| is_pr_running(session.as_ref(), ci.as_ref(), &link, detail_ci.get()))
        });
        let is_viewing = move || entry.with(|e| e.as_ref().is_some_and(|link| self.is_viewing(link)));
        let open_this = move || {
            if let (Some(session), Some(link)) = (untracked(|| self.session()), entry.get_untracked()) {
                github::open_link(self.host, self.gh, &link, &session);
            }
        };
        dynamic(move || {
            let on_activate = move || {
                open_this();
                if let Some(kb) = crate::keybindings::current_keybindings() {
                    kb.nav().focus_zone(NavZone::Stage);
                }
                true
            };
            if is_running.get() {
                let says = move || {
                    let Some(link) = entry.get() else { return SharedString::default() };
                    if let Some(session) = self.session().filter(|session| github::waits_to_merge(session, &link)) {
                        return pull_request_chip_state(&session, &link).1.into();
                    }
                    let prefix = self.all_prs.with(|all| pr_label_prefix(all, &link));
                    SharedString::from(format!("{prefix} \u{b7} Running"))
                };
                bindable(
                    ActionId::SessionPr,
                    running_chip(Running::Checks, "app.screens_tray.checks", says, || None)
                        .selected(is_viewing)
                        .style_when(is_viewing, |s| {
                            s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND)
                        })
                        .test_id("open-pull-request")
                        .on_press(open_this)
                        .child(action_badge(ActionId::SessionPr, false, is_primary))
                        .nav_focus_scoped_when(NavZone::Session, 2, order, true, self.pane_focusable, on_activate),
                )
                .into_element()
            } else {
                let chip = computed(move || {
                    let Some(link) = entry.get() else {
                        return (PullRequestChipStatus::Open, String::new());
                    };
                    let live_ci = detail_ci.get();
                    self.session()
                        .map(|session| pull_request_chip_state_with_ci(&session, &link, live_ci))
                        .unwrap_or_else(|| (PullRequestChipStatus::Open, format!("PR #{}", link.number)))
                });
                let status = move || chip.with(|(status, _)| *status);
                let says = move || SharedString::from(chip.with(|(_, says)| says.clone()));
                let quiet_viewing = move || {
                    is_viewing()
                        && !matches!(
                            status(),
                            PullRequestChipStatus::Failed
                                | PullRequestChipStatus::Conflicts
                                | PullRequestChipStatus::AwaitingApproval
                        )
                };
                bindable(
                    ActionId::SessionPr,
                    pull_request_chip(status, says)
                        .selected(is_viewing)
                        .style_when(quiet_viewing, |s| {
                            s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND)
                        })
                        .test_id("open-pull-request")
                        .on_press(open_this)
                        .child(action_badge(ActionId::SessionPr, false, is_primary))
                        .nav_focus_scoped_when(NavZone::Session, 2, order, true, self.pane_focusable, on_activate),
                )
                .into_element()
            }
        })
        .into_element()
    }

    fn group_chip(self, bucket: Memo<Vec<GitHubLink>>, kind: PrGroupKind, order: u16) -> AnyElement {
        let test_id = match kind {
            PrGroupKind::Open => "open-pull-requests",
            PrGroupKind::Finished => "merged-pull-requests",
        };
        let summary = move || {
            let session = self.session();
            let all = self.all_prs.get();
            let group = bucket.get();
            let viewing = group.iter().any(|link| self.is_viewing(link));
            let tip_detail = pr_group_tooltip_detail(&all, &group);
            let (status, running, says, heading) = match kind {
                PrGroupKind::Open => {
                    let standings: Vec<PrStanding> = group
                        .iter()
                        .map(|link| {
                            let detail_ci = cached_pr_ci_state(self.host, link);
                            let running =
                                self.ci.with(|c| is_pr_running(session.as_ref(), c.as_ref(), link, detail_ci));
                            session
                                .as_ref()
                                .map(|s| pr_standing_with_ci(s, link, detail_ci, running))
                                .unwrap_or(PrStanding { state: PrState::Open, running })
                        })
                        .collect();
                    let (status, running, says) = open_prs_group_summary(&standings);
                    (status, running, says, tr("app.github_pulls.open_pull_requests"))
                }
                PrGroupKind::Finished => {
                    let (status, says, heading) =
                        session.as_ref().map(|s| finished_prs_group_summary(s, &group)).unwrap_or_else(|| {
                            (
                                PullRequestChipStatus::Merged,
                                tr_args_string("app.github_pulls.count_merged", &[("count", &group.len())]),
                                tr("app.github_pulls.merged_pull_requests"),
                            )
                        });
                    (status, false, says, heading)
                }
            };
            PullRequestGroupSummary { status, running, says: says.into(), heading, tip_detail, viewing }
        };
        let items = move || {
            let session = self.session();
            let all = self.all_prs.get();
            let group = bucket.get();
            self.ci.with(|c| build_pick_items(self.host, self.stage, session.as_ref(), c.as_ref(), &all, &group))
        };
        PullRequestGroupChip {
            test_id,
            summary,
            items,
            nav_order: order,
            nav_enabled: self.pane_focusable,
            on_pick: move |key: &SharedString| self.pick_by_key(key),
        }
        .build()
    }
}

pub(super) fn is_viewing_pr(host: Host, stage: Option<Stage>, link: &GitHubLink) -> bool {
    stage.is_some_and(|st| {
        st.is_surface_visible(&SurfaceId::github())
            && st.opened_github_item().is_some_and(|item| {
                if item.host != host || item.kind != GitHubKind::PullRequest || item.number != link.number {
                    return false;
                }
                let link_slug = link_repo_slug(link);
                let item_slug = item
                    .host
                    .projects()
                    .into_iter()
                    .find(|(p, _)| p.id == item.project)
                    .and_then(|(p, _)| p.github_repo.or(p.forge_repo));
                match (link_slug.as_deref(), item_slug.as_deref()) {
                    (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                    _ => true,
                }
            })
    })
}

fn is_pr_running(
    session: Option<&icebow_proto::SessionSummary>,
    ci: Option<&Ci>,
    link: &GitHubLink,
    detail_ci: Option<CiState>,
) -> bool {
    let from_session_ci = ci.and_then(|c| c.pr.as_ref()).is_some_and(|p| pr_matches_link(link, p.number, &p.url));
    if from_session_ci {
        return true;
    }
    detail_ci == Some(CiState::Running) && session.is_some_and(|s| pr_can_show_running_checks(s, link))
}

fn build_pick_items(
    host: Host,
    stage: Option<Stage>,
    session: Option<&icebow_proto::SessionSummary>,
    ci: Option<&Ci>,
    all_prs: &[GitHubLink],
    group: &[GitHubLink],
) -> Vec<PullRequestPickItem> {
    group
        .iter()
        .rev()
        .map(|link| {
            let detail_ci = cached_pr_ci_state(host, link);
            let running = is_pr_running(session, ci, link, detail_ci);
            let standing = session
                .map(|s| pr_standing_with_ci(s, link, detail_ci, running))
                .unwrap_or(PrStanding { state: PrState::Open, running });
            PullRequestPickItem {
                key: pr_item_key(link),
                prefix: pr_row_prefix(all_prs, link).into(),
                title: link.title.clone().into(),
                detail: standing.detail().into(),
                status: standing.status(),
                running: standing.running,
                viewing: is_viewing_pr(host, stage, link),
            }
        })
        .collect()
}

/// What runs now, beside where the session runs: the tasks its agent left running in the
/// background, which open in Background Tasks, the checks of a push, and the session's pull
/// requests (folded per status group once a group reaches two or more).
pub(in crate::screens) fn running(host: Host, gh: github::Open, id: SessionId) -> impl IntoElement {
    let desk = use_context::<Desk>();
    let stage = use_context::<Stage>();
    let id = stored(id);
    RunningParts::new(desk, host, stage, id).render(desk, host, stage, gh, id)
}

/// Phone under-Line strip backed by the same [`RunningParts`] as [`running`]: mounts only when at
/// least one chip is active (leaving zero gap when empty) and invokes `on_change` whenever the
/// active chip shape changes after initial mount so the caller can glide the Line.
pub(in crate::screens) fn running_under_line(
    desk: Desk,
    host: Host,
    gh: github::Open,
    id: SessionId,
    on_change: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let stage = use_context::<Stage>();
    let id = stored(id);
    let parts = RunningParts::new(Some(desk), host, stage, id);
    let shape = computed(move || parts.shape());
    let last = Cell::new(untracked(|| shape.get()));
    effect(move || {
        let now = shape.get();
        if last.replace(now) != now {
            on_change();
        }
    });
    when(
        move || shape.with(|s| s.any()),
        move || parts.render(Some(desk), host, stage, gh, id).test_id("phone-running").px_1().flex_shrink_0(),
    )
}
