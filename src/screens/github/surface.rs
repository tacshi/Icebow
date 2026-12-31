//! Pull request / issue detail view registered as a built-in [`Surface`] inside the Right Stage.

use crate::i18n::{tr, tr_args};
use icebow_proto::{GitHubDetail, GitHubKind};
use nsh_base::{MenuButtonItem, theme};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    keybindings::NavZone,
    stage::{Surface, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    ui::{
        Icon, NavFocusable, STRONG, Type, icon_of, is_safe_http_url, label, refresh_spin, sized_icon_button,
        sized_refresh_button, small, system_menu, touch_target,
    },
};

use super::{
    detail::item_detail_view,
    empty::quiet,
    repos::project_name,
    standing::{format_state, issue_tone, pr_glyph_tone},
    state::{DetailMode, Open, fetch_detail, is_on_github, project_repo_slug, refresh_detail_quietly},
};

pub(super) fn stage_surface_title_with_term(kind: GitHubKind, number: u64, pr_term: &str) -> SharedString {
    match kind {
        GitHubKind::Issue => tr_args("app.github_surface.issue_number", &[("number", &number)]),
        _ => {
            let term = if pr_term.trim().is_empty() { "PR" } else { pr_term.trim() };
            format!("{term} #{number}").into()
        }
    }
}

pub(super) fn stage_header_subtitle(project: &str, state: Option<&str>, loading: bool) -> SharedString {
    let loading_says = tr("app.github_surface.loading");
    let status = state.or(loading.then_some(loading_says.as_str()));
    match (project.is_empty(), status) {
        (true, Some(status)) => SharedString::from(status.to_owned()),
        (true, None) => SharedString::default(),
        (false, Some(status)) => format!("{project} \u{b7} {status}").into(),
        (false, None) => SharedString::from(project.to_owned()),
    }
}

/// Pull request / issue detail view registered as a built-in [`Surface`] inside the Right Stage.
pub(in crate::screens) struct GitHubSurface {
    desk: Desk,
    open: Open,
}

impl GitHubSurface {
    pub(in crate::screens) fn new(desk: Desk, open: Open) -> Self {
        Self { desk, open }
    }
}

impl Surface for GitHubSurface {
    fn spec(&self) -> SurfaceSpec {
        let stage = self.desk.stage();
        SurfaceSpec {
            id: SurfaceId::github(),
            scope: SurfaceScope::Host,
            title: computed(move || {
                stage
                    .opened_github_item()
                    .map(|item| {
                        let term = item
                            .host
                            .projects()
                            .into_iter()
                            .find(|(p, _)| p.id == item.project)
                            .and_then(|(p, _)| {
                                p.forge.map(|kind| {
                                    item.host.forge_pr_term(kind, p.forge_host.as_deref().unwrap_or_default())
                                })
                            })
                            .unwrap_or_else(|| "PR".to_owned());
                        stage_surface_title_with_term(item.kind, item.number, &term)
                    })
                    .unwrap_or_else(|| tr("app.github_surface.pull_request"))
            }),
            close_label: computed(move || {
                if stage.opened_github_item().is_some_and(|item| item.kind == GitHubKind::Issue) {
                    tr("app.github_surface.close_issue")
                } else {
                    tr("app.github_surface.close_pull_request")
                }
            }),
            icon: Icon::PullRequest,
            symbol: "arrow.triangle.pull",
            min_width: 400.0,
            can_split_bottom: false,
            keep_alive: false,
            available: computed(move || stage.opened_github_item().is_some()),
            badge: computed(|| None),
        }
    }

    fn tab_icon(&self) -> Option<std::rc::Rc<dyn Fn() -> Icon>> {
        let stage = self.desk.stage();
        Some(std::rc::Rc::new(move || {
            let Some(item) = stage.opened_github_item() else { return Icon::PullRequest };
            let repo = project_repo_slug(item.host, &item.project);
            let detail = item.host.github().with(|g| g.known(&repo, item.kind, item.number).cloned());
            match detail {
                Some(GitHubDetail::Pull(p)) => pr_glyph_tone(&p.summary.state, p.summary.draft).0,
                Some(GitHubDetail::Issue(_)) => Icon::Issue,
                None if item.kind == GitHubKind::Issue => Icon::Issue,
                None => Icon::PullRequest,
            }
        }))
    }

    fn header_leading(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let stage = self.desk.stage();
        let current = computed(move || {
            let item = stage.opened_github_item()?;
            let repo = project_repo_slug(item.host, &item.project);
            let proj = project_name(item.host, &item.project);
            let (detail, loading) =
                item.host.github().with(|g| (g.known(&repo, item.kind, item.number).cloned(), g.detail_loading));
            Some((item, proj, detail, loading))
        });
        let glyph = move || -> Icon {
            let Some((item, _, detail, _)) = current.get() else { return Icon::PullRequest };
            match detail {
                Some(GitHubDetail::Pull(p)) => pr_glyph_tone(&p.summary.state, p.summary.draft).0,
                Some(GitHubDetail::Issue(_)) => Icon::Issue,
                None if item.kind == GitHubKind::Issue => Icon::Issue,
                None => Icon::PullRequest,
            }
        };
        let icon_color = move || -> AdaptiveColor {
            let Some((_, _, detail, _)) = current.get() else { return theme().muted_foreground };
            match detail {
                Some(GitHubDetail::Pull(p)) => pr_glyph_tone(&p.summary.state, p.summary.draft).1.fg(),
                Some(GitHubDetail::Issue(i)) => issue_tone(&i.summary.state).fg(),
                None => theme().muted_foreground,
            }
        };
        let number = move || -> SharedString {
            current.get().map(|(item, ..)| format!("#{}", item.number).into()).unwrap_or_default()
        };
        let subtitle = move || -> SharedString {
            let Some((_, proj, detail, loading)) = current.get() else { return SharedString::default() };
            let state = detail.as_ref().map(|d| match d {
                GitHubDetail::Pull(p) => format_state(&p.summary.state, p.summary.draft),
                GitHubDetail::Issue(i) => format_state(&i.summary.state, false),
            });
            stage_header_subtitle(&proj, state.as_deref(), loading)
        };
        Some(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_1p5()
                .pl_1p5()
                .child(view().flex_shrink_0().text_color(icon_color).child(icon_of(glyph, 13.0)))
                .child(label(number, Type::Meta).font_weight(STRONG).tabular_nums().flex_shrink_0())
                .child(when(
                    move || !subtitle().is_empty(),
                    move || {
                        label(subtitle, Type::Micro)
                            .number_of_lines(1_u32)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .text_color(crate::ui::paint::MUTED_FG)
                    },
                ))
                .into_element(),
        )
    }

    fn header_tools(&self, ctx: SurfaceContext) -> Option<AnyElement> {
        let stage = self.desk.stage();
        let open = self.open;
        let url = computed(move || {
            let item = stage.opened_github_item()?;
            let repo = project_repo_slug(item.host, &item.project);
            if let Some(detail) = item.host.github().with(|g| g.known(&repo, item.kind, item.number).cloned()) {
                let url = match detail {
                    GitHubDetail::Pull(p) => p.summary.url,
                    GitHubDetail::Issue(i) => i.summary.url,
                };
                if !url.is_empty() {
                    return Some(url);
                }
            }
            if !repo.is_empty() && is_on_github(item.host, &item.project) {
                let seg = if item.kind == GitHubKind::Issue { "issues" } else { "pull" };
                return Some(format!("https://github.com/{repo}/{seg}/{}", item.number));
            }
            None
        });
        let loading = computed(move || {
            stage.opened_github_item().is_some_and(|item| item.host.github().with(|g| g.detail_loading))
        });
        let do_refresh = move || {
            if let Some(item) = untracked(|| stage.opened_github_item()) {
                fetch_detail(item.host, item.project, item.kind, item.number);
            }
        };
        let do_external = move || {
            if let Some(u) = url.get_untracked()
                && is_safe_http_url(&u)
            {
                drop(open_url(u));
            }
        };
        let do_browse = move || {
            if let Some(item) = untracked(|| stage.opened_github_item()) {
                stage.close_opened_github_item();
                open.open_item(item.host, item.project, item.kind, item.number);
            }
        };
        let btn_size = if is_desktop() { small() } else { 32.0 };
        let btn_icon = if is_desktop() { 16.0 } else { 18.0 };
        let btn_slop = if is_desktop() { 0.0 } else { ((touch_target() - btn_size) / 2.0).max(0.0) };
        let tool_btn =
            move |glyph: Icon, name: fn() -> SharedString| sized_icon_button(glyph, btn_icon, btn_size, btn_slop, name);
        let desk = self.desk;
        let make_pull_actions = move || {
            let pick: crate::ui::RunPluginActionFn = std::rc::Rc::new(move |key, on_done| {
                let Some(item) = untracked(|| stage.opened_github_item()) else {
                    on_done(crate::ui::PluginActionOutcome::Failed);
                    return;
                };
                if item.kind != GitHubKind::PullRequest {
                    on_done(crate::ui::PluginActionOutcome::Failed);
                    return;
                }
                crate::desk::plugins::actions::run_by_key(
                    desk,
                    item.host,
                    icebow_proto::PluginActionTarget::Pull,
                    key,
                    icebow_proto::PluginActionItem::Pull { project: item.project, number: item.number },
                    Some(on_done),
                );
            });
            crate::ui::plugin_actions_button(
                crate::ui::PluginActionsStyle::Toolbar,
                move || {
                    let Some(item) = stage.opened_github_item() else {
                        return Vec::new();
                    };
                    if item.kind != GitHubKind::PullRequest {
                        return Vec::new();
                    }
                    crate::desk::plugins::actions::choices_for(item.host, icebow_proto::PluginActionTarget::Pull)
                },
                pick,
                || Placement::Bottom,
                Align::End,
                None,
                "pull-plugin-actions",
            )
        };
        Some(
            dynamic(move || {
                // When sharing the top row with multiple Stage tabs, fold the 3 GitHub tools into
                // one compact `⋯` menu so the active tab never gets squeezed out of the switcher.
                if ctx.in_switcher.get() {
                    let trigger = view()
                        .size(px(btn_size))
                        .when(!is_desktop(), |v| v.hit_slop(EdgeInsets::all(px(btn_slop))))
                        .items_center()
                        .justify_center()
                        .rounded(crate::ui::paint::CORNER_SM)
                        .text_color(crate::ui::paint::MUTED_FG)
                        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
                        .child(icon_of(|| Icon::More, btn_icon));
                    let items = move || {
                        let mut out = vec![
                            MenuButtonItem::new("refresh", tr("app.screens_github.refresh_github"))
                                .icon("arrow.clockwise")
                                .svg(Icon::Refresh.bar_symbol()),
                        ];
                        if url.with(Option::is_some) {
                            out.push(
                                MenuButtonItem::new("external", tr("app.ui_github.open_on_github"))
                                    .icon("arrow.up.right.square")
                                    .svg(Icon::External.bar_symbol()),
                            );
                        }
                        out.push(
                            MenuButtonItem::new("browse", tr("app.github_surface.browse_all_prs_and_issues"))
                                .icon("sidebar.left")
                                .svg(Icon::Sidebar.bar_symbol()),
                        );
                        vec![MenuButtonItem::section(tr("app.sessions_bars.more"), out)]
                    };
                    let more_menu = system_menu(
                        || tr("app.sessions_bars.more"),
                        items,
                        move |picked| match picked {
                            "refresh" => do_refresh(),
                            "external" => do_external(),
                            "browse" => do_browse(),
                            _ => {}
                        },
                        trigger,
                    )
                    .test_id("gh-stage-more");
                    return view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(make_pull_actions())
                        .child(more_menu)
                        .into_element();
                }

                let spin = refresh_spin(move || loading.get());
                let trigger_refresh = move || {
                    do_refresh();
                    spin.trigger();
                };
                let refresh_btn = sized_refresh_button(
                    btn_icon,
                    btn_size,
                    btn_slop,
                    || tr("app.screens_github.refresh_github"),
                    spin,
                )
                .test_id("gh-stage-refresh")
                .on_press(trigger_refresh)
                .nav_focus_scoped(NavZone::Stage, 0, 500, false, move || {
                    trigger_refresh();
                    true
                });
                let external_btn = when(
                    move || url.with(Option::is_some),
                    move || {
                        tool_btn(Icon::External, || tr("app.ui_github.open_on_github"))
                            .on_press(do_external)
                            .nav_focus_scoped(NavZone::Stage, 0, 520, false, move || {
                                do_external();
                                true
                            })
                    },
                );
                let browse_btn = tool_btn(Icon::Sidebar, || tr("app.github_surface.browse_all_prs_and_issues"))
                    .on_press(do_browse)
                    .nav_focus_scoped(NavZone::Stage, 0, 540, false, move || {
                        do_browse();
                        true
                    });
                view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(make_pull_actions())
                    .child(refresh_btn)
                    .child(external_btn)
                    .child(browse_btn)
                    .into_element()
            })
            .into_element(),
        )
    }

    fn body(&self, ctx: SurfaceContext) -> AnyElement {
        let stage = self.desk.stage();
        let item = computed(move || stage.opened_github_item());
        let detail = computed(move || {
            let item = item.get()?;
            let repo = project_repo_slug(item.host, &item.project);
            item.host.github().with(|g| g.known(&repo, item.kind, item.number).cloned())
        });
        let loading = computed(move || item.get().is_some_and(|item| item.host.github().with(|g| g.detail_loading)));
        let mode = DetailMode::Stage(self.desk, ctx);
        // When the surface re-mounts after being hidden (e.g. switching back from another Stage
        // tab), quietly freshen the cached PR/issue from GitHub if no load is already in flight.
        if let Some(current) = untracked(|| stage.opened_github_item()) {
            refresh_detail_quietly(current.host, current.project, current.kind, current.number);
        }
        let content = dynamic(move || {
            let Some(item) = item.get() else { return quiet("") };
            item_detail_view(item.host, mode, item.project, item.kind, item.number, detail, loading)
        });
        view().flex_1().min_h(px(0.0)).test_id("gh-detail").child(content).into_element()
    }
}
