use crate::{
    desk::Desk,
    host::Host,
    ui::{STRONG, Size, Type, Variant, button, label, quiet_kept_field},
};
use alton_proto::{Call, Goal, GoalEdit, Project, SessionState};
use nsh_core::prelude::*;

#[derive(Clone, Copy)]
pub(super) struct Composer {
    pub field: crate::ui::LineField,
    pub composing: Signal<bool>,
    pub rex: super::rex::Open,
}

fn row(title: String, action: impl Fn() + 'static) -> impl IntoElement {
    button(Variant::Ghost, Size::Md, SharedString::from(title)).w_full().justify_start().on_press(action)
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
            let toggle = button(Variant::Ghost, Size::Md, move || {
                let count = desk.projects().iter().flat_map(|(_, p)| &p.goals).filter(|g| !g.completed).count();
                match (expanded.get(), count) {
                    (true, _) => "Hide goals".into(),
                    (_, 0) => "Goals".into(),
                    (_, n) => SharedString::from(format!("Goals · {n} open")),
                }
            })
            .test_id("goals")
            .on_press(move || expanded.set(!expanded.get()));
            view().gap_1().child(toggle).child(when(
                move || expanded.get(),
                move || {
                    dynamic(move || {
                        let projects = desk.projects();
                        let mut list = view().gap_2();
                        if let Some((key, id)) = chosen.get() {
                            for (host, p) in &projects {
                                if host.key() == key
                                    && let Some(g) = p.goals.iter().find(|g| g.id == id)
                                {
                                    return list
                                        .child(
                                            button(Variant::Ghost, Size::Sm, "All goals")
                                                .on_press(move || chosen.set(None)),
                                        )
                                        .child(detail(desk, *host, p, g, picking, editing));
                                }
                            }
                        }
                        let create = creating.get();
                        list = list.child(
                            button(Variant::Default, Size::Md, if create { "Cancel" } else { "New goal" })
                                .test_id("new-goal")
                                .on_press(move || {
                                    target.set(None);
                                    creating.set(!create)
                                }),
                        );
                        let multiple = projects.len() > 1;
                        for (host, p) in projects {
                            if !create && p.goals.is_empty() {
                                continue;
                            }
                            let name = if desk.hosts().len() > 1 {
                                format!("{} · {}", p.name, host.computer_name())
                            } else {
                                p.name
                            };
                            if create && multiple {
                                let key = (host.key(), p.id.clone());
                                if target.get().is_none() {
                                    list = list.child(row(name, move || target.set(Some(key.clone()))));
                                    continue;
                                }
                                if target.get() != Some(key) {
                                    continue;
                                }
                            }
                            list = list.child(label(SharedString::from(name), Type::Meta).font_weight(STRONG));
                            if create {
                                let project = stored(p.id);
                                list = list.child(quiet_kept_field(
                                    "New goal",
                                    SharedString::default,
                                    "Goal title",
                                    false,
                                    move |title| {
                                        host.command(Call::EditGoal {
                                            project: project.get(),
                                            id: 0,
                                            edit: GoalEdit::Create(title),
                                        });
                                        creating.set(false);
                                    },
                                ));
                            } else {
                                for g in p.goals {
                                    list = list.child(goal_row(host, g, move |id| {
                                        picking.set(false);
                                        editing.set(false);
                                        chosen.set(Some((host.key(), id)));
                                    }));
                                }
                            }
                        }
                        list
                    })
                },
            ))
        },
    )
}

fn goal_row(host: Host, goal: Goal, select: impl Fn(i64) + Copy + 'static) -> impl IntoElement {
    let id = goal.id;
    let goal = stored(goal);
    dynamic(move || {
        let goal = goal.get();
        let mut waiting = 0;
        let mut working = 0;
        for session in goal.sessions.iter().filter_map(|id| host.session(id)).filter(|s| !s.archived) {
            match crate::timeline::shown_state(&session) {
                SessionState::Waiting => waiting += 1,
                SessionState::Running => working += 1,
                _ => {}
            }
        }
        let status = match (waiting, working) {
            (0, 0) => progress(&goal).to_owned(),
            (0, n) => format!("{n} working"),
            (n, 0) => format!("{n} waiting"),
            (n, m) => format!("{n} waiting · {m} working"),
        };
        row(format!("{status} · {}", goal.title), move || select(id))
    })
}

fn progress(g: &Goal) -> &'static str {
    if g.completed { "Complete" } else { "Open" }
}

fn detail(desk: Desk, host: Host, p: &Project, g: &Goal, picking: Signal<bool>, editing: Signal<bool>) -> View {
    use GoalEdit::*;
    let project = stored(p.id.clone());
    let id = g.id;
    let edit = move |edit| host.command(Call::EditGoal { project: project.get(), id, edit });
    let open = !g.completed;
    let mut body = view()
        .gap_2()
        .child(label(SharedString::from(p.name.clone()), Type::Meta))
        .child(label(SharedString::from(g.title.clone()), Type::Title));
    if !g.objective.is_empty() {
        body = body.child(label(SharedString::from(g.objective.clone()), Type::Step));
    }
    let composer = use_context::<Composer>().expect("session composer");
    let rex = composer.rex;
    if open {
        let coordinator = stored(g.coordinator.clone());
        let active = move || {
            coordinator
                .get()
                .and_then(|sid| host.session(&sid))
                .is_some_and(|s| matches!(s.state, SessionState::Running | SessionState::Waiting) || s.retrying())
        };
        let prepare = move |coordinate| {
            batch(|| {
                desk.show(&host);
                super::new_session(desk, composer.field, composer.composing, composer.rex);
                desk.start_in(&host, &project.get());
                host.select_goal(Some((id, coordinate)));
            })
        };
        body = body.child(
            button(Variant::Primary, Size::Md, move || {
                SharedString::from(if active() { "Open coordinator" } else { "Run goal" })
            })
            .test_id("run-goal")
            .disabled(move || !host.connected())
            .on_press(move || {
                if active()
                    && let Some(session) = coordinator.get()
                {
                    rex.close();
                    desk.open_on(&host, &session);
                    return;
                }
                prepare(true);
            }),
        );
        body = body.child(
            button(Variant::Default, Size::Md, "New session for goal")
                .test_id("goal-session")
                .on_press(move || prepare(false)),
        );
    }
    for session in &g.sessions {
        let sid = stored(session.clone());
        let coordinator = g.coordinator.as_ref() == Some(session);
        body = body.child(dynamic(move || {
            let Some(s) = host.session(&sid.get()) else {
                return label(SharedString::from(sid.get().0), Type::Meta).into_element();
            };
            let state = match crate::timeline::shown_state(&s) {
                SessionState::Running if s.retrying() => "Retrying",
                SessionState::Waiting => "Needs you",
                SessionState::Running => "Working",
                SessionState::Done if host.answer_accepted(&s) => "Accepted",
                SessionState::Done => "Done",
                SessionState::Stopped => "Stopped",
            };
            let files = match s.changes.map(|c| c.files) {
                Some(1) => " · 1 file".to_owned(),
                Some(n) if n > 1 => format!(" · {n} files"),
                _ => String::new(),
            };
            let ci = match s.ci.map(|ci| ci.state) {
                Some(alton_proto::CiState::Passed) => " · CI passed",
                Some(alton_proto::CiState::Failed) => " · CI failed",
                Some(alton_proto::CiState::Running) => " · CI running",
                Some(alton_proto::CiState::Merged) => " · Merged",
                _ => "",
            };
            let role = if coordinator { "Coordinator · " } else { "" };
            row(format!("{role}{state}{ci}{files} · {}", s.title), move || {
                rex.close();
                desk.open_on(&host, &sid.get());
            })
            .into_element()
        }));
    }
    if open {
        let name = stored(p.name.clone());
        let path = stored(p.path.clone());
        let linked = stored(g.sessions.clone());
        body = body
            .child(
                button(Variant::Ghost, Size::Sm, "Link or unlink sessions")
                    .on_press(move || picking.set(!picking.get())),
            )
            .child(when(
                move || picking.get(),
                move || {
                    dynamic(move || {
                        let mut choices = view();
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
                            let add = !linked.get().contains(&s.id);
                            let verb = if add { "Link" } else { "Unlink" };
                            choices = choices
                                .child(row(format!("{verb} · {}", s.title), move || edit(Session(s.id.clone(), add))));
                        }
                        if !any {
                            choices = choices.child(label("No sessions in this project", Type::Meta));
                        }
                        choices
                    })
                },
            ));
    }
    let title = stored(g.title.clone());
    let objective = stored(g.objective.clone());
    body.child(
        view()
            .flex_row()
            .gap_1()
            .child(button(Variant::Default, Size::Sm, if open { "Complete goal" } else { "Reopen goal" }).on_press(
                move || {
                    if open && host.selected_goal().is_some_and(|(gid, _)| gid == id) {
                        host.select_goal(None);
                    }
                    edit(Completed(open));
                },
            ))
            .child(button(Variant::Ghost, Size::Sm, "Edit goal").on_press(move || editing.set(!editing.get()))),
    )
    .child(when(
        move || editing.get(),
        move || {
            let confirm = signal(false);
            view()
                .gap_2()
                .child(quiet_kept_field(
                    "Rename goal",
                    move || title.get().into(),
                    "Goal title",
                    false,
                    move |v| edit(Rename(v)),
                ))
                .child(quiet_kept_field(
                    "Objective",
                    move || objective.get().into(),
                    "Optional objective",
                    false,
                    move |v| edit(Objective(v)),
                ))
                .child(
                    button(Variant::Danger, Size::Sm, move || {
                        SharedString::from(if confirm.get() { "Confirm delete goal" } else { "Delete goal" })
                    })
                    .on_press(move || {
                        if confirm.get() {
                            if host.selected_goal().is_some_and(|(gid, _)| gid == id) {
                                host.select_goal(None);
                            }
                            edit(Delete);
                        } else {
                            confirm.set(true);
                        }
                    }),
                )
        },
    ))
}

pub(super) fn composer(desk: Desk) -> impl IntoElement {
    dynamic(move || {
        let host = desk.current();
        let mut body = view();
        let draft = host.selected_goal();
        let session = host.open_session();
        for p in host.projects_added() {
            for g in p.goals {
                if let Some((id, coordinate)) = draft
                    && id == g.id
                {
                    let mode = if coordinate { "Coordinate" } else { "Goal" };
                    body = body.child(row(format!("{mode} · {} · Unlink", g.title), move || host.select_goal(None)));
                    if coordinate && !g.objective.is_empty() {
                        body = body.child(label(SharedString::from(g.objective), Type::Step));
                    }
                } else if session.as_ref().is_some_and(|s| g.sessions.contains(&s.id)) {
                    body = body
                        .child(label(SharedString::from(format!("Goal · {} · {}", g.title, progress(&g))), Type::Meta));
                }
            }
        }
        body
    })
}
