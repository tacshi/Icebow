use crate::{
    desk::Desk,
    host::Host,
    ui::{
        GoalCiTone, GoalLeadState, GoalSessionItem, GoalSessionTone, GoalTone, Size, Type, Variant, button, goal_card,
        goal_completed_action, goal_composer_draft_pill, goal_composer_linked_pill, goal_detail_header, goal_divider,
        goal_identity, goal_lead_action, goal_link_picker_row, goal_link_picker_tray, goal_linked_session_row,
        goal_list_row, goal_project_option_row, goal_sessions_header, goals_fold_header, label, quiet_kept_field,
    },
};
use alton_proto::{Call, CiState, Goal, GoalEdit, Project, SessionState};
use nsh_base::theme;
use nsh_core::prelude::*;

#[derive(Clone, Copy)]
pub(super) struct Composer {
    pub field: crate::ui::LineField,
    pub composing: Signal<bool>,
    pub rex: super::rex::Open,
}

fn goal_summary(host: Host, goal: &Goal) -> (SharedString, GoalTone) {
    if goal.completed {
        return ("Complete".into(), GoalTone::Success);
    }
    let mut waiting = 0;
    let mut working = 0;
    for session in goal.sessions.iter().filter_map(|id| host.session(id)).filter(|s| !s.archived) {
        match crate::timeline::shown_state(&session) {
            SessionState::Waiting => waiting += 1,
            SessionState::Running => working += 1,
            _ => {}
        }
    }
    match (waiting, working) {
        (0, 0) => ("Open".into(), GoalTone::Neutral),
        (0, n) => (format!("{n} working").into(), GoalTone::Live),
        (n, 0) => (format!("{n} waiting").into(), GoalTone::Attention),
        (n, m) => (format!("{n} waiting \u{00b7} {m} working").into(), GoalTone::Attention),
    }
}

fn has_active_goal(desk: Desk) -> bool {
    desk.projects().into_iter().any(|(host, p)| {
        p.goals.iter().any(|g| {
            !g.completed
                && g.sessions
                    .iter()
                    .filter_map(|id| host.session(id))
                    .filter(|s| !s.archived)
                    .any(|s| matches!(crate::timeline::shown_state(&s), SessionState::Running | SessionState::Waiting))
        })
    })
}

fn project_display_name(desk: Desk, host: Host, p: &Project) -> SharedString {
    if desk.hosts().len() > 1 {
        SharedString::from(format!("{} \u{00b7} {}", p.name, host.computer_name()))
    } else {
        SharedString::from(p.name.clone())
    }
}

pub(super) fn panel(desk: Desk) -> impl IntoElement {
    let expanded = signal(false);
    let chosen = signal(None::<(SharedString, i64)>);
    let creating = signal(false);
    let target = signal(None::<(SharedString, alton_proto::ProjectId)>);
    let picking = signal(false);
    let editing = signal(false);
    when(
        move || !desk.projects().is_empty() && desk.searching().is_none(),
        move || {
            let open_count =
                move || desk.projects().iter().flat_map(|(_, p)| &p.goals).filter(|g| !g.completed).count();
            let active = move || has_active_goal(desk);
            let header = goals_fold_header(
                open_count,
                active,
                move || expanded.get(),
                move || creating.get(),
                move || {
                    let next = !expanded.get();
                    expanded.set(next);
                    if !next {
                        creating.set(false);
                        target.set(None);
                    }
                },
                move || {
                    if !expanded.get() {
                        expanded.set(true);
                        chosen.set(None);
                        target.set(None);
                        creating.set(true);
                    } else {
                        let next = !creating.get();
                        if next {
                            chosen.set(None);
                        }
                        target.set(None);
                        creating.set(next);
                    }
                },
            );

            view().gap_1().child(header).child(when(
                move || expanded.get(),
                move || {
                    dynamic(move || {
                        let projects = desk.projects();
                        if !creating.get()
                            && let Some((key, id)) = chosen.get()
                        {
                            for (host, p) in &projects {
                                if host.key() == key
                                    && let Some(g) = p.goals.iter().find(|g| g.id == id)
                                {
                                    return detail(desk, *host, p, g, chosen, picking, editing).into_element();
                                }
                            }
                        }

                        let mut stack = view().gap_1p5();
                        if creating.get() {
                            stack = stack.child(create_card(desk, &projects, creating, target));
                        }

                        let mut rows = view().gap_0p5();
                        let mut any_goal = false;
                        for (host, p) in projects {
                            if p.goals.is_empty() {
                                continue;
                            }
                            let project_label = project_display_name(desk, host, &p);
                            let hue_key = p.name.clone();
                            for g in p.goals {
                                any_goal = true;
                                rows =
                                    rows.child(goal_row(host, project_label.clone(), hue_key.clone(), g, move |id| {
                                        creating.set(false);
                                        target.set(None);
                                        picking.set(false);
                                        editing.set(false);
                                        chosen.set(Some((host.key(), id)));
                                    }));
                            }
                        }
                        if any_goal {
                            stack = stack.child(rows);
                        } else if !creating.get() {
                            stack = stack.child(
                                label("No goals yet", Type::Meta).px_3().py_1().text_color(|| theme().muted_foreground),
                            );
                        }
                        stack.into_element()
                    })
                },
            ))
        },
    )
}

fn create_card(
    desk: Desk,
    projects: &[(Host, Project)],
    creating: Signal<bool>,
    target: Signal<Option<(SharedString, alton_proto::ProjectId)>>,
) -> View {
    let multiple = projects.len() > 1;
    let mut body = view().p_2p5().gap_2();

    if multiple && target.get().is_none() {
        body = body.child(label("Choose a project", Type::Micro).text_color(|| theme().muted_foreground));
        let mut choices = view().gap_0p5();
        for (host, p) in projects {
            let key = (host.key(), p.id.clone());
            let name = project_display_name(desk, *host, p);
            choices = choices.child(goal_project_option_row(name, &p.name, move || target.set(Some(key.clone()))));
        }
        return goal_card(body.child(choices));
    }

    let picked = if multiple {
        let wanted = target.get();
        projects.iter().find(|(host, p)| wanted.as_ref() == Some(&(host.key(), p.id.clone())))
    } else {
        projects.first()
    };

    if let Some((host, p)) = picked {
        let host = *host;
        let project_id = stored(p.id.clone());
        let project_label = project_display_name(desk, host, p);
        let head = view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .child(label(project_label, Type::Meta).text_color(|| theme().muted_foreground))
            .child(when(
                move || multiple,
                move || button(Variant::Ghost, Size::Xs, "Change").on_press(move || target.set(None)),
            ));
        body = body.child(head).child(quiet_kept_field(
            "New goal",
            SharedString::default,
            "What do you want to achieve?",
            false,
            move |title| {
                host.command(Call::EditGoal { project: project_id.get(), id: 0, edit: GoalEdit::Create(title) });
                target.set(None);
                creating.set(false);
            },
        ));
    }
    goal_card(body)
}

fn goal_row(
    host: Host,
    project: SharedString,
    project_hue_key: String,
    goal: Goal,
    select: impl Fn(i64) + Copy + 'static,
) -> impl IntoElement {
    let id = goal.id;
    let goal = stored(goal);
    dynamic(move || {
        let goal = goal.get();
        let (status, tone) = goal_summary(host, &goal);
        goal_list_row(
            project.clone(),
            &project_hue_key,
            SharedString::from(goal.title),
            status,
            tone,
            goal.sessions.len(),
            goal.completed,
            move || select(id),
        )
    })
}

fn progress(g: &Goal) -> &'static str {
    if g.completed { "Complete" } else { "Open" }
}

fn detail(
    desk: Desk,
    host: Host,
    p: &Project,
    g: &Goal,
    chosen: Signal<Option<(SharedString, i64)>>,
    picking: Signal<bool>,
    editing: Signal<bool>,
) -> View {
    use GoalEdit::*;
    let project = stored(p.id.clone());
    let id = g.id;
    let edit = move |edit| host.command(Call::EditGoal { project: project.get(), id, edit });
    let open = !g.completed;
    let (status, tone) = goal_summary(host, g);

    let header = goal_detail_header(
        open,
        move || editing.get(),
        move || {
            picking.set(false);
            editing.set(false);
            chosen.set(None);
        },
        move || {
            if open && host.selected_goal().is_some_and(|(gid, _)| gid == id) {
                host.select_goal(None);
            }
            edit(Completed(open));
        },
        move || editing.set(!editing.get()),
    );

    let mut body = view().px_2p5().pb_2p5().gap_2p5().child(goal_identity(
        project_display_name(desk, host, p),
        &p.name,
        SharedString::from(g.title.clone()),
        SharedString::from(g.objective.clone()),
        status,
        tone,
    ));

    let composer = use_context::<Composer>().expect("session composer");
    let rex = composer.rex;
    let prepare = move |coordinate| {
        batch(|| {
            desk.show(&host);
            super::new_session(desk, composer.field, composer.composing, composer.rex);
            desk.start_in(&host, &project.get());
            host.select_goal(Some((id, coordinate)));
        })
    };
    if open {
        let coordinator = stored(g.coordinator.clone());
        let lead_state = move || {
            let Some(s) = coordinator.get().and_then(|sid| host.session(&sid)) else {
                return GoalLeadState::Idle;
            };
            match crate::timeline::shown_state(&s) {
                SessionState::Waiting => GoalLeadState::Waiting,
                SessionState::Running => GoalLeadState::Working,
                _ if s.retrying() => GoalLeadState::Working,
                _ => GoalLeadState::Idle,
            }
        };
        body = body.child(goal_lead_action(
            lead_state,
            move || host.connected(),
            move || {
                if lead_state() != GoalLeadState::Idle
                    && let Some(session) = coordinator.get()
                {
                    rex.close();
                    desk.open_on(&host, &session);
                    return;
                }
                prepare(true);
            },
        ));
    } else {
        body = body.child(goal_completed_action(move || edit(Completed(false))));
    }

    // Sessions sub-section (hidden when a completed goal has no linked sessions)
    if open || !g.sessions.is_empty() {
        let mut sessions_col = view().gap_1().child(goal_sessions_header(
            g.sessions.len(),
            open,
            move || picking.get(),
            move || prepare(false),
            move || picking.set(!picking.get()),
        ));

        if !g.sessions.is_empty() {
            let mut list = view().gap_0p5();
            for session in &g.sessions {
                let sid = stored(session.clone());
                let coordinator = g.coordinator.as_ref() == Some(session);
                list = list.child(dynamic(move || {
                    let Some(s) = host.session(&sid.get()) else {
                        return label(SharedString::from(sid.get().0), Type::Meta)
                            .text_color(|| theme().muted_foreground)
                            .into_element();
                    };
                    let (state, state_tone) = match crate::timeline::shown_state(&s) {
                        SessionState::Running if s.retrying() => ("Retrying", GoalSessionTone::Attention),
                        SessionState::Waiting => ("Needs you", GoalSessionTone::Attention),
                        SessionState::Running => ("Working", GoalSessionTone::Live),
                        SessionState::Done => ("Done", GoalSessionTone::Neutral),
                        SessionState::Stopped => ("Stopped", GoalSessionTone::Neutral),
                    };
                    let ci = match s.ci.map(|ci| ci.state) {
                        Some(CiState::Passed) => Some(("CI passed", GoalCiTone::Success)),
                        Some(CiState::Failed) => Some(("CI failed", GoalCiTone::Danger)),
                        Some(CiState::Running) => Some(("CI running", GoalCiTone::Neutral)),
                        Some(CiState::Merged) => Some(("Merged", GoalCiTone::Success)),
                        _ => None,
                    };
                    let files = match s.changes.map(|c| c.files) {
                        Some(1) => Some(SharedString::from("1 file")),
                        Some(n) if n > 1 => Some(SharedString::from(format!("{n} files"))),
                        _ => None,
                    };
                    goal_linked_session_row(
                        GoalSessionItem {
                            title: SharedString::from(s.title),
                            coordinator,
                            state,
                            state_tone,
                            ci,
                            files,
                        },
                        move || {
                            rex.close();
                            desk.open_on(&host, &sid.get());
                        },
                    )
                    .into_element()
                }));
            }
            sessions_col = sessions_col.child(list);
        }

        if open {
            let name = stored(p.name.clone());
            let path = stored(p.path.clone());
            let linked = stored(g.sessions.clone());
            sessions_col = sessions_col.child(when(
                move || picking.get(),
                move || {
                    dynamic(move || {
                        let mut choices = view().gap_0p5();
                        let mut any = false;
                        for s in host.sessions().into_iter().filter(|s| {
                            !s.archived
                                && s.role.is_none()
                                && (linked.get().contains(&s.id)
                                    || if s.project_paths.is_empty() {
                                        s.projects.contains(&name.get())
                                    } else {
                                        s.project_paths.contains(&path.get())
                                    })
                        }) {
                            any = true;
                            let is_linked = linked.get().contains(&s.id);
                            let add = !is_linked;
                            let sid = s.id.clone();
                            choices = choices.child(goal_link_picker_row(
                                SharedString::from(s.title),
                                SharedString::from(s.id.0),
                                is_linked,
                                move || edit(Session(sid.clone(), add)),
                            ));
                        }
                        if !any {
                            choices = choices.child(
                                label("No sessions in this project", Type::Meta)
                                    .px_1p5()
                                    .py_1()
                                    .text_color(|| theme().muted_foreground),
                            );
                        }
                        goal_link_picker_tray(choices)
                    })
                },
            ));
        }

        body = body.child(goal_divider()).child(sessions_col);
    }

    // Inline Edit section (toggled via header Edit icon)
    let title = stored(g.title.clone());
    let objective = stored(g.objective.clone());
    body = body.child(when(
        move || editing.get(),
        move || {
            let confirm = signal(false);
            view()
                .gap_2()
                .child(goal_divider())
                .child(view().gap_1().child(label("Title", Type::Micro).text_color(|| theme().muted_foreground)).child(
                    quiet_kept_field(
                        "Rename goal",
                        move || title.get().into(),
                        "Goal title",
                        false,
                        move |v| edit(Rename(v)),
                    ),
                ))
                .child(
                    view()
                        .gap_1()
                        .child(label("Objective", Type::Micro).text_color(|| theme().muted_foreground))
                        .child(quiet_kept_field(
                            "Objective",
                            move || objective.get().into(),
                            "Optional objective",
                            false,
                            move |v| edit(Objective(v)),
                        )),
                )
                .child(
                    button(Variant::Danger, Size::Sm, move || {
                        SharedString::from(if confirm.get() { "Confirm delete goal" } else { "Delete goal" })
                    })
                    .w_full()
                    .on_press(move || {
                        if confirm.get() {
                            if host.selected_goal().is_some_and(|(gid, _)| gid == id) {
                                host.select_goal(None);
                            }
                            edit(Delete);
                            editing.set(false);
                            chosen.set(None);
                        } else {
                            confirm.set(true);
                        }
                    }),
                )
        },
    ));

    goal_card(view().child(header).child(body))
}

pub(super) fn composer(desk: Desk) -> impl IntoElement {
    dynamic(move || {
        let host = desk.current();
        let mut body = view().gap_1();
        let draft = host.selected_goal();
        let session = host.open_session();
        for p in host.projects_added() {
            for g in p.goals {
                if let Some((id, coordinate)) = draft
                    && id == g.id
                {
                    body = body.child(goal_composer_draft_pill(
                        coordinate,
                        SharedString::from(g.title),
                        SharedString::from(g.objective),
                        move || host.select_goal(None),
                    ));
                } else if session.as_ref().is_some_and(|s| g.sessions.contains(&s.id)) {
                    let state = progress(&g);
                    body = body.child(goal_composer_linked_pill(SharedString::from(g.title), state));
                }
            }
        }
        body
    })
}
