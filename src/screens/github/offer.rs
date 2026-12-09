use alton_proto::{InvokeRole, RoleHookEvent, RoleHookMode, RoleOffer};

use super::*;

pub(super) fn issue_detail_view(host: Host, mode: DetailMode, project: ProjectId, detail: IssueDetail) -> View {
    let s = detail.summary.clone();
    let mut badges = vec![gh_state(Icon::Issue, format_state(&s.state, false), issue_tone(&s.state))];
    badges.extend(s.labels.iter().cloned().map(gh_meta_pill));

    let linked_bar = linked_sessions_bar(host, mode, &s.linked_sessions);

    let now_ms = host.now_ms();
    let prose = gh_markdown(host, display_body(&detail.body));

    let comments_section = (!detail.comments.is_empty()).then(|| {
        let heading = SharedString::from(format!("Comments ({})", detail.comments.len()));
        let rows: Vec<View> = detail
            .comments
            .iter()
            .map(|c| {
                let age = if c.updated_ms > 0 { timeline::brief(now_ms, c.updated_ms) } else { String::new() };
                gh_comment_card(c.author.clone(), age, gh_markdown(host, c.body.trim().to_owned()))
            })
            .collect();
        view()
            .gap_2()
            .child(
                label(move || heading.clone(), Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground),
            )
            .children(rows)
    });

    let comment_composer = comment_box(host, project.clone(), GitHubKind::Issue, s.number);

    let link_work = issue_link(&s);
    let link_plan = issue_link(&s);
    let work_prompt = issue_work_prompt(&detail);
    let plan_prompt = issue_brainstorm_prompt(&detail);
    let proj_work = project.clone();
    let project_of = project.clone();
    let proj_plan = project;

    let work_btn = button(Variant::Primary, Size::Sm, "Work on issue").on_press(move || {
        start_session(
            host,
            mode,
            proj_work.clone(),
            link_work.clone(),
            Branching::New { from: Base::Trunk },
            work_prompt.clone(),
        );
    });
    let plan_btn = button(Variant::Default, Size::Sm, "Brainstorm / Plan").on_press(move || {
        start_session(host, mode, proj_plan.clone(), link_plan.clone(), Branching::Here, plan_prompt.clone());
    });

    let foot = gh_detail_foot(view().flex_row().flex_wrap().items_center().gap_2().child(work_btn).child(plan_btn));

    let title: SharedString = format!("#{} {}", s.number, s.title).into();
    let of = item_of(host, &project_of, &s.author);
    let head = (!mode.is_stage())
        .then(|| gh_detail_head(Icon::Issue, issue_tone(&s.state), title.clone(), of.clone(), s.url.clone()));
    let stage_title = mode.is_stage().then(|| stage_detail_title(title, of));
    let body = detail_column(
        mode,
        view()
            .gap_4()
            .child(stage_title)
            .child(view().flex_row().flex_wrap().gap_1p5().children(badges))
            .child(linked_bar)
            .child(prose)
            .child(comments_section)
            .child(comment_composer),
    );
    let page = scroll().flex_1().min_h(px(0.0)).keyboard_dismiss_mode(KeyboardDismissMode::Interactive).child(body);
    view().flex_1().min_h(px(0.0)).child(head).child(page).child(foot)
}

pub(super) fn offered_ci_roles(session: &SessionSummary, roles: &[RoleOffer]) -> Vec<RoleOffer> {
    if session.role.is_some() || session.role_hooks_muted {
        return Vec::new();
    }
    roles
        .iter()
        .filter(|role| {
            role.hooks.iter().any(|hook| hook.event == RoleHookEvent::OnCiFail && hook.mode == RoleHookMode::Offer)
        })
        .cloned()
        .collect()
}

pub(super) fn ci_role_button_label(handle: &str) -> String {
    if handle == "debugger" { "Diagnose with @debugger".to_owned() } else { format!("Run @{handle}") }
}

pub(super) fn ci_role_prompt(role: &RoleOffer, pr_num: u64, failed: &[String], url: &str) -> String {
    let asked = role.default_ask.trim();
    let asked = if asked.is_empty() { "Diagnose the failing CI check and identify the root cause." } else { asked };
    let mut out = format!("{asked}\n\nPR #{pr_num}");
    if !url.is_empty() {
        out.push_str(&format!(" ({url})"));
    }
    if !failed.is_empty() {
        out.push_str(&format!("\nFailed checks: {}", failed.join(", ")));
    }
    out.push_str("\nUse `read_ci_logs` to inspect the failing check logs.");
    out
}

pub(in crate::screens) fn offer_banner(
    host: Host,
    gh: Open,
    of: impl Fn() -> SessionSummary + Copy + 'static,
) -> impl IntoElement {
    let watch_offer = computed(move || {
        let session = of();
        let watch = session.pr_watch.as_ref()?;
        let offer = watch.pending_offer.clone().filter(|offer| !matches!(offer, PrOffer::ResolveConflicts { .. }))?;
        let roles =
            if matches!(offer, PrOffer::FixCi { .. }) { offered_ci_roles(&session, &host.roles()) } else { Vec::new() };
        Some((watch.number, offer, roles))
    });
    when(
        move || watch_offer.with(Option::is_some),
        move || {
            dynamic(move || {
                let Some((pr_num, offer, ci_roles)) = watch_offer.get() else { return view().into_element() };
                let (title, detail, what, primary_label) = match &offer {
                    PrOffer::FixCi { failed, .. } => (
                        format!("CI failed on PR #{pr_num}"),
                        if failed.is_empty() { "Checks failed".to_owned() } else { failed.join(", ") },
                        if ci_roles.is_empty() {
                            "Ask the agent to inspect the failing logs, fix the issue, and push.".to_owned()
                        } else {
                            "Ask the agent to fix and push, or run a sidecar diagnosis first.".to_owned()
                        },
                        "Fix CI",
                    ),
                    PrOffer::AddressComments { count, preview } => (
                        if *count == 1 {
                            format!("New review comment on PR #{pr_num}")
                        } else {
                            format!("{count} new review comments on PR #{pr_num}")
                        },
                        if preview.is_empty() { format!("PR #{pr_num}") } else { preview.clone() },
                        "Ask the agent to review and address the new feedback.".to_owned(),
                        "Address comments",
                    ),
                    PrOffer::ChecksAwaitingApproval { checks, .. } => (
                        format!("Checks on PR #{pr_num} await approval"),
                        if checks.is_empty() { "GitHub Actions".to_owned() } else { checks.join(", ") },
                        "A maintainer needs to approve workflow runs on GitHub.".to_owned(),
                        "Open on GitHub",
                    ),
                    PrOffer::ReadyToMerge { pr, head_sha } => (
                        format!("PR #{pr} is ready to merge"),
                        format!("Approved \u{b7} checks passed \u{b7} {}", head_sha.get(..7).unwrap_or(head_sha)),
                        "Review and confirm merge with head-commit safety check.".to_owned(),
                        "Review & Merge",
                    ),
                    PrOffer::ResolveConflicts { .. } | PrOffer::Unknown => return view().into_element(),
                };
                let act_offer = offer.clone();
                let mut buttons: Vec<AnyElement> = vec![
                    button(Variant::Primary, Size::Sm, primary_label)
                        .on_press(move || {
                            let session = untracked(of);
                            act_on_offer(host, gh, &session, &act_offer);
                        })
                        .into_element(),
                ];
                if let PrOffer::FixCi { failed, url } = &offer {
                    for role in ci_roles {
                        let label = ci_role_button_label(&role.handle);
                        let test_id = format!("pr-watch-offer-role-{}", role.handle);
                        let handle = role.handle.clone();
                        let prompt = ci_role_prompt(&role, pr_num, failed, url);
                        buttons.push(
                            button(Variant::Default, Size::Sm, label)
                                .test_id(&test_id)
                                .on_press(move || {
                                    let session = untracked(of);
                                    host.command(Call::InvokeRole(InvokeRole {
                                        session: Some(session.id),
                                        role: handle.clone(),
                                        text: prompt.clone(),
                                        ..InvokeRole::default()
                                    }));
                                })
                                .into_element(),
                        );
                    }
                }
                offer_card(title, detail, what, buttons, move || {
                    let session = untracked(of);
                    dismiss_offer(host, &session.id);
                })
                .test_id("pr-watch-offer")
                .into_element()
            })
        },
    )
}

pub(super) fn no_repositories() -> View {
    view().flex_1().items_center().justify_center().px_6().child(
        label(
            "No GitHub repositories in this host\u{2019}s projects yet. Add a folder with a GitHub remote in Settings.",
            Type::Meta,
        )
        .text_pretty()
        .text_color(|| theme().muted_foreground),
    )
}

/// A pull request or an issue on its way, or that could not be loaded. When the list already
/// carries a summary for it, shows its header right away above the loading line.
pub(super) fn awaited_item(
    host: Host,
    project: &ProjectId,
    kind: GitHubKind,
    number: u64,
    loading: Memo<bool>,
    show_head: bool,
) -> View {
    let head = show_head
        .then(|| {
            host.github().with_untracked(|g| {
                let list = g.list.as_ref()?;
                match kind {
                    GitHubKind::Issue => {
                        let s = list
                            .issues
                            .iter()
                            .find(|i| i.number == number && i.project.as_ref().is_none_or(|p| p == project))?;
                        let title = format!("#{} {}", s.number, s.title).into();
                        Some(gh_detail_head(
                            Icon::Issue,
                            issue_tone(&s.state),
                            title,
                            item_of(host, project, &s.author),
                            s.url.clone(),
                        ))
                    }
                    _ => {
                        let s = list
                            .pulls
                            .iter()
                            .find(|p| p.number == number && p.project.as_ref().is_none_or(|id| id == project))?;
                        let (glyph, tone) = pr_glyph_tone(&s.state, s.draft);
                        let title = format!("#{} {}", s.number, s.title).into();
                        Some(gh_detail_head(glyph, tone, title, item_of(host, project, &s.author), s.url.clone()))
                    }
                }
            })
        })
        .flatten();
    let proj = project.clone();
    match head {
        Some(head) => view().flex_1().min_h(px(0.0)).child(head).child(awaited(host, proj, kind, number, loading)),
        None => awaited(host, proj, kind, number, loading),
    }
}

/// A pull request or an issue on its way, or that could not be loaded.
fn awaited(host: Host, project: ProjectId, kind: GitHubKind, number: u64, loading: Memo<bool>) -> View {
    let error = computed(move || host.github().with(|g| g.detail_error.clone()));
    let says = move || -> SharedString {
        if loading.get() {
            "Loading details\u{2026}".into()
        } else if let Some(why) = error.get().filter(|w| !w.trim().is_empty()) {
            why.into()
        } else {
            "Could not load details.".into()
        }
    };
    let retry = when(
        move || !loading.get(),
        move || {
            let proj = project.clone();
            button(Variant::Default, Size::Sm, "Try again")
                .on_press(move || fetch_detail(host, proj.clone(), kind, number))
        },
    );
    view()
        .flex_1()
        .gap_3()
        .px_6()
        .items_center()
        .justify_center()
        .child(label(says, Type::Meta).text_center().text_pretty().text_color(|| theme().muted_foreground))
        .child(retry)
}
