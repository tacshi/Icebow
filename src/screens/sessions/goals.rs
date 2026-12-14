use crate::{
    desk::Desk,
    host::Host,
    ui::{
        GoalCiTone, GoalLeadState, GoalSessionItem, GoalSessionTone, GoalTone, Size, Type, Variant, button, goal_card,
        goal_completed_action, goal_composer_draft_pill, goal_composer_linked_pill, goal_detail_header, goal_divider,
        goal_identity, goal_lead_action, goal_link_picker_row, goal_link_picker_tray, goal_linked_session_row,
        goal_list_row, goal_project_option_row, goal_project_search, goal_sessions_header, goals_fold_header, label,
        quiet_kept_field,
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

#[derive(Clone, PartialEq)]
struct ProjectChoice {
    key: String,
    host: Host,
    id: alton_proto::ProjectId,
    name: String,
    display_name: SharedString,
}

fn matches_project_query(name: &str, path: &str, computer: &str, multi_host: bool, query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let name_lower = name.to_lowercase();
    let path_lower = path.to_lowercase();
    let computer_lower = if multi_host { computer.to_lowercase() } else { String::new() };
    trimmed.split_whitespace().all(|term| {
        let term = term.to_lowercase();
        name_lower.contains(&term) || path_lower.contains(&term) || (multi_host && computer_lower.contains(&term))
    })
}

fn recent_matching_projects(desk: Desk, query: &str) -> Vec<ProjectChoice> {
    let multi_host = desk.hosts().len() > 1;
    desk.recent_projects()
        .into_iter()
        .filter(|(host, p, _)| matches_project_query(&p.name, &p.path, &host.computer_name(), multi_host, query))
        .map(|(host, p, _)| {
            let display_name = project_display_name(desk, host, &p);
            ProjectChoice { key: format!("{}:{}", host.key(), p.id.0), host, id: p.id, name: p.name, display_name }
        })
        .collect()
}

#[derive(Clone, PartialEq)]
struct PendingCreatedGoal {
    host_key: SharedString,
    project_id: alton_proto::ProjectId,
    title: String,
    existing_ids: Vec<i64>,
}

#[derive(Clone, PartialEq)]
struct SelectedGoal {
    host: Host,
    project_id: alton_proto::ProjectId,
    project_name: String,
    project_path: String,
    project_label: SharedString,
    goal: Goal,
}

#[derive(Clone, PartialEq, Eq)]
struct LinkPickerRow {
    id: alton_proto::SessionId,
    title: String,
    linked: bool,
}

pub(super) fn panel(desk: Desk) -> impl IntoElement {
    let expanded = signal(false);
    let chosen = signal(None::<(SharedString, i64)>);
    let creating = signal(false);
    let target = signal(None::<(SharedString, alton_proto::ProjectId)>);
    let pending_created = signal(None::<PendingCreatedGoal>);
    let picking = signal(false);
    let editing = signal(false);
    effect(move || {
        let Some(pending) = pending_created.get() else {
            return;
        };
        let found = desk.projects().into_iter().find_map(|(host, p)| {
            if host.key() != pending.host_key || p.id != pending.project_id {
                return None;
            }
            p.goals
                .iter()
                .find(|g| !pending.existing_ids.contains(&g.id) && g.title == pending.title)
                .or_else(|| p.goals.iter().find(|g| !pending.existing_ids.contains(&g.id)))
                .map(|g| g.id)
        });
        if let Some(id) = found {
            batch(|| {
                pending_created.set(None);
                creating.set(false);
                target.set(None);
                picking.set(false);
                editing.set(false);
                chosen.set(Some((pending.host_key, id)));
            });
        }
    });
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
                        pending_created.set(None);
                        creating.set(false);
                        target.set(None);
                    }
                },
                move || {
                    pending_created.set(None);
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

            let selected = computed(move || {
                let (key, id) = chosen.get()?;
                for (host, p) in desk.projects() {
                    if host.key() == key
                        && let Some(goal) = p.goals.iter().find(|g| g.id == id).cloned()
                    {
                        let project_label = project_display_name(desk, host, &p);
                        return Some(SelectedGoal {
                            host,
                            project_id: p.id,
                            project_name: p.name,
                            project_path: p.path,
                            project_label,
                            goal,
                        });
                    }
                }
                None
            });
            let showing_detail = computed(move || !creating.get() && selected.with(Option::is_some));

            view().gap_1().child(header).child(when(
                move || expanded.get(),
                move || {
                    view()
                        .child(when(
                            move || showing_detail.get(),
                            move || detail(desk, selected, chosen, picking, editing),
                        ))
                        .child(when(
                            move || !showing_detail.get(),
                            move || {
                                view()
                                    .gap_1p5()
                                    .child(when(
                                        move || creating.get(),
                                        move || create_card(desk, creating, target, pending_created),
                                    ))
                                    .child(dynamic(move || {
                                        let projects = desk.projects();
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
                                                rows = rows.child(goal_row(
                                                    host,
                                                    project_label.clone(),
                                                    hue_key.clone(),
                                                    g,
                                                    move |id| {
                                                        pending_created.set(None);
                                                        creating.set(false);
                                                        target.set(None);
                                                        picking.set(false);
                                                        editing.set(false);
                                                        chosen.set(Some((host.key(), id)));
                                                    },
                                                ));
                                            }
                                        }
                                        if any_goal {
                                            rows.into_element()
                                        } else if !creating.get() {
                                            label("No goals yet", Type::Meta)
                                                .px_3()
                                                .py_1()
                                                .text_color(|| theme().muted_foreground)
                                                .into_element()
                                        } else {
                                            view().into_element()
                                        }
                                    }))
                            },
                        ))
                },
            ))
        },
    )
}

fn create_card(
    desk: Desk,
    creating: Signal<bool>,
    target: Signal<Option<(SharedString, alton_proto::ProjectId)>>,
    pending_created: Signal<Option<PendingCreatedGoal>>,
) -> View {
    let query = signal(String::new());
    let multiple = computed(move || desk.projects().len() > 1);
    let picking_project = move || multiple.get() && target.get().is_none();

    let body = view()
        .p_2p5()
        .gap_2()
        .child(when(picking_project, move || project_picker(desk, query, creating, target)))
        .child(when(
            move || !picking_project(),
            move || create_goal_form(desk, multiple, creating, target, pending_created),
        ));
    goal_card(body)
}

fn project_picker(
    desk: Desk,
    query: Signal<String>,
    creating: Signal<bool>,
    target: Signal<Option<(SharedString, alton_proto::ProjectId)>>,
) -> View {
    let highlighted = signal(0_usize);
    let navigated = signal(false);
    let ranked = computed(move || {
        let q = query.get();
        recent_matching_projects(desk, &q)
    });
    let show_highlight = move || !query.with(String::is_empty) || navigated.get();
    let clear_search = move || {
        query.set(String::new());
        highlighted.set(0);
        navigated.set(false);
    };
    let pick = move |host: Host, id: alton_proto::ProjectId| {
        clear_search();
        target.set(Some((host.key(), id)));
    };
    let on_type = move |text: String| {
        query.set(text);
        highlighted.set(0);
    };
    let on_key = move |key: &str| match key {
        "ArrowDown" | "ArrowUp" => {
            let len = ranked.with_untracked(Vec::len);
            if len == 0 {
                return;
            }
            let at = highlighted.get_untracked().min(len - 1);
            let to = match (show_highlight(), key) {
                (false, _) => 0,
                (true, "ArrowDown") => (at + 1).min(len - 1),
                (true, _) => at.saturating_sub(1),
            };
            highlighted.set(to);
            navigated.set(true);
        }
        "Enter" => {
            let at = if show_highlight() { highlighted.get_untracked() } else { 0 };
            let chosen = ranked.with_untracked(|list| list.get(at).or_else(|| list.first()).cloned());
            if let Some(choice) = chosen {
                pick(choice.host, choice.id);
            }
        }
        "Escape" => {
            if !query.with_untracked(String::is_empty) {
                clear_search();
            } else {
                creating.set(false);
            }
        }
        _ => {}
    };

    let search = goal_project_search(move || query.get(), on_type, clear_search, on_key);
    let list = view()
        .gap_0p5()
        .child(each(
            move || ranked.get(),
            |choice: &ProjectChoice| choice.key.clone(),
            move |choice: ReadSignal<ProjectChoice>, at: ReadSignal<usize>| {
                let hue_key = choice.with_untracked(|c| c.name.clone());
                goal_project_option_row(
                    move || choice.with(|c| c.display_name.clone()),
                    &hue_key,
                    move || show_highlight() && highlighted.get() == at.get(),
                    move || {
                        let (host, id) = choice.with_untracked(|c| (c.host, c.id.clone()));
                        pick(host, id);
                    },
                )
            },
        ))
        .child(when(
            move || ranked.with(Vec::is_empty),
            move || label("No matching projects", Type::Meta).px_2().py_1p5().text_color(|| theme().muted_foreground),
        ));

    view().gap_2().test_id("goal-project-picker").child(search).child(list)
}

fn create_goal_form(
    desk: Desk,
    multiple: Memo<bool>,
    creating: Signal<bool>,
    target: Signal<Option<(SharedString, alton_proto::ProjectId)>>,
    pending_created: Signal<Option<PendingCreatedGoal>>,
) -> impl IntoElement {
    let picked = computed(move || {
        let projects = desk.projects();
        let entry = if multiple.get() {
            let wanted = target.get();
            projects.into_iter().find(|(host, p)| wanted.as_ref() == Some(&(host.key(), p.id.clone())))
        } else {
            projects.into_iter().next()
        };
        entry.map(|(host, p)| (host, p.id.clone(), project_display_name(desk, host, &p)))
    });

    dynamic(move || {
        let Some((host, project_id, project_label)) = picked.get() else {
            return view().into_element();
        };
        let project_id = stored(project_id);
        let head = view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .child(label(project_label, Type::Meta).text_color(|| theme().muted_foreground))
            .child(when(
                move || multiple.get(),
                move || button(Variant::Ghost, Size::Xs, "Change").on_press(move || target.set(None)),
            ));
        view()
            .gap_2()
            .child(head)
            .child(quiet_kept_field(
                "New goal",
                SharedString::default,
                "What do you want to achieve?",
                false,
                move |title| {
                    let pid = project_id.get();
                    let existing_ids = untracked(|| {
                        host.projects_added()
                            .into_iter()
                            .find(|p| p.id == pid)
                            .map(|p| p.goals.iter().map(|g| g.id).collect())
                            .unwrap_or_default()
                    });
                    if host.ask(Call::EditGoal { project: pid.clone(), id: 0, edit: GoalEdit::Create(title.clone()) }) {
                        pending_created.set(Some(PendingCreatedGoal {
                            host_key: host.key(),
                            project_id: pid,
                            title,
                            existing_ids,
                        }));
                    } else {
                        host.say("The host did not hear that.");
                    }
                    target.set(None);
                    creating.set(false);
                },
            ))
            .into_element()
    })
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
    let summary = computed(move || goal_summary(host, &goal.get()));
    dynamic(move || {
        let goal = goal.get();
        let (status, tone) = summary.get();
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
    selected: Memo<Option<SelectedGoal>>,
    chosen: Signal<Option<(SharedString, i64)>>,
    picking: Signal<bool>,
    editing: Signal<bool>,
) -> View {
    use GoalEdit::*;
    let edit = move |edit| {
        if let Some(sel) = selected.get_untracked() {
            sel.host.command(Call::EditGoal { project: sel.project_id, id: sel.goal.id, edit });
        }
    };
    let open = move || selected.with(|sel| sel.as_ref().is_some_and(|s| !s.goal.completed));
    let summary = computed(move || {
        selected.with(|sel| match sel {
            Some(sel) => goal_summary(sel.host, &sel.goal),
            None => (SharedString::default(), GoalTone::Neutral),
        })
    });

    let header = goal_detail_header(
        open,
        move || editing.get(),
        move || {
            picking.set(false);
            editing.set(false);
            chosen.set(None);
        },
        move || {
            let Some(sel) = selected.get_untracked() else {
                return;
            };
            let is_open = !sel.goal.completed;
            if is_open && sel.host.selected_goal().is_some_and(|(gid, _)| gid == sel.goal.id) {
                sel.host.select_goal(None);
            }
            sel.host.command(Call::EditGoal { project: sel.project_id, id: sel.goal.id, edit: Completed(is_open) });
        },
        move || editing.set(!editing.get()),
    );

    let identity = goal_identity(
        move || selected.with(|sel| sel.as_ref().map(|s| s.project_label.clone()).unwrap_or_default()),
        move || {
            selected.with(|sel| sel.as_ref().map(|s| SharedString::from(s.project_name.clone())).unwrap_or_default())
        },
        move || selected.with(|sel| sel.as_ref().map(|s| SharedString::from(s.goal.title.clone())).unwrap_or_default()),
        move || {
            selected.with(|sel| sel.as_ref().map(|s| SharedString::from(s.goal.objective.clone())).unwrap_or_default())
        },
        move || summary.with(|(status, _)| status.clone()),
        move || summary.with(|(_, tone)| *tone),
    );

    let composer = use_context::<Composer>().expect("session composer");
    let rex = composer.rex;
    let prepare = move |coordinate| {
        let Some(sel) = selected.get_untracked() else {
            return;
        };
        batch(|| {
            desk.show(&sel.host);
            super::new_session(desk, composer.field, composer.composing, composer.rex);
            desk.start_in(&sel.host, &sel.project_id);
            sel.host.select_goal(Some((sel.goal.id, coordinate)));
        })
    };

    let lead_state = computed(move || {
        let Some((host, coordinator)) = selected.with(|sel| sel.as_ref().map(|s| (s.host, s.goal.coordinator.clone())))
        else {
            return GoalLeadState::Idle;
        };
        let Some(s) = coordinator.and_then(|sid| host.session(&sid)) else {
            return GoalLeadState::Idle;
        };
        match crate::timeline::shown_state(&s) {
            SessionState::Waiting => GoalLeadState::Waiting,
            SessionState::Running => GoalLeadState::Working,
            _ if s.retrying() => GoalLeadState::Working,
            _ => GoalLeadState::Idle,
        }
    });

    let primary_action = view()
        .child(when(open, move || {
            goal_lead_action(
                move || lead_state.get(),
                move || selected.with(|sel| sel.as_ref().is_some_and(|s| s.host.connected())),
                move || {
                    if lead_state.get_untracked() != GoalLeadState::Idle
                        && let Some((host, Some(session))) =
                            selected.with_untracked(|sel| sel.as_ref().map(|s| (s.host, s.goal.coordinator.clone())))
                    {
                        rex.close();
                        desk.open_on(&host, &session);
                        return;
                    }
                    prepare(true);
                },
            )
        }))
        .child(when(move || !open(), move || goal_completed_action(move || edit(Completed(false)))));

    // Sessions sub-section (hidden when a completed goal has no linked sessions)
    let linked_sessions = computed(move || {
        selected.with(|sel| {
            sel.as_ref()
                .map(|s| {
                    s.goal
                        .sessions
                        .iter()
                        .map(|sid| (s.host, sid.clone(), s.goal.coordinator.as_ref() == Some(sid)))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    });
    let show_sessions = move || open() || !linked_sessions.with(Vec::is_empty);

    let sessions_section = when(show_sessions, move || {
        let list = when(
            move || !linked_sessions.with(Vec::is_empty),
            move || {
                view().gap_0p5().child(each(
                    move || linked_sessions.get(),
                    |(host, sid, _)| format!("{}:{}", host.key(), sid.0),
                    move |entry: ReadSignal<(Host, alton_proto::SessionId, bool)>, _| {
                        let row_item = computed(move || {
                            let (host, sid, coordinator) = entry.get();
                            let s = host.session(&sid)?;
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
                            Some(GoalSessionItem {
                                title: SharedString::from(s.title),
                                coordinator,
                                state,
                                state_tone,
                                ci,
                                files,
                            })
                        });
                        dynamic(move || {
                            let Some(item) = row_item.get() else {
                                return label(
                                    SharedString::from(entry.with_untracked(|(_, sid, _)| sid.0.clone())),
                                    Type::Meta,
                                )
                                .text_color(|| theme().muted_foreground)
                                .into_element();
                            };
                            goal_linked_session_row(item, move || {
                                let (host, sid) = entry.with_untracked(|(host, sid, _)| (*host, sid.clone()));
                                rex.close();
                                desk.open_on(&host, &sid);
                            })
                            .into_element()
                        })
                    },
                ))
            },
        );

        let picker_rows = computed(move || {
            let Some((host, name, path, linked)) = selected.with(|sel| {
                sel.as_ref().map(|s| (s.host, s.project_name.clone(), s.project_path.clone(), s.goal.sessions.clone()))
            }) else {
                return Vec::new();
            };
            host.sessions()
                .into_iter()
                .filter(|s| {
                    !s.archived
                        && s.role.is_none()
                        && (linked.contains(&s.id)
                            || if s.project_paths.is_empty() {
                                s.projects.contains(&name)
                            } else {
                                s.project_paths.contains(&path)
                            })
                })
                .map(|s| {
                    let is_linked = linked.contains(&s.id);
                    LinkPickerRow { id: s.id, title: s.title, linked: is_linked }
                })
                .collect::<Vec<_>>()
        });

        let picker = when(
            move || open() && picking.get(),
            move || {
                dynamic(move || {
                    let rows = picker_rows.get();
                    let mut choices = view().gap_0p5();
                    if rows.is_empty() {
                        choices = choices.child(
                            label("No sessions in this project", Type::Meta)
                                .px_1p5()
                                .py_1()
                                .text_color(|| theme().muted_foreground),
                        );
                    } else {
                        for row in rows {
                            let add = !row.linked;
                            let sid = row.id.clone();
                            choices = choices.child(goal_link_picker_row(
                                SharedString::from(row.title),
                                SharedString::from(row.id.0),
                                row.linked,
                                move || edit(Session(sid.clone(), add)),
                            ));
                        }
                    }
                    goal_link_picker_tray(choices)
                })
            },
        );

        let sessions_col = view()
            .gap_1()
            .child(goal_sessions_header(
                move || linked_sessions.with(Vec::len),
                open,
                move || picking.get(),
                move || prepare(false),
                move || picking.set(!picking.get()),
            ))
            .child(list)
            .child(picker);

        view().gap_2p5().child(goal_divider()).child(sessions_col)
    });

    // Inline Edit section (toggled via header Edit icon)
    let edit_section = when(
        move || editing.get(),
        move || {
            let confirm = signal(false);
            view()
                .gap_2()
                .child(goal_divider())
                .child(view().gap_1().child(label("Title", Type::Micro).text_color(|| theme().muted_foreground)).child(
                    quiet_kept_field(
                        "Rename goal",
                        move || {
                            selected
                                .with(|sel| sel.as_ref().map(|s| SharedString::from(s.goal.title.clone())))
                                .unwrap_or_default()
                        },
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
                            move || {
                                selected
                                    .with(|sel| sel.as_ref().map(|s| SharedString::from(s.goal.objective.clone())))
                                    .unwrap_or_default()
                            },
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
                            if let Some(sel) = selected.get_untracked()
                                && sel.host.selected_goal().is_some_and(|(gid, _)| gid == sel.goal.id)
                            {
                                sel.host.select_goal(None);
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
    );

    let body = view()
        .px_2p5()
        .pb_2p5()
        .gap_2p5()
        .child(identity)
        .child(primary_action)
        .child(sessions_section)
        .child(edit_section);

    goal_card(view().child(header).child(body)).test_id("goal-detail-card")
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

#[cfg(test)]
mod tests {
    use super::matches_project_query;

    #[test]
    fn matches_project_query_filters_by_name_path_and_multi_host_computer() {
        assert!(matches_project_query("Alton", "/Users/me/code/Alton", "This Mac", false, ""));
        assert!(matches_project_query("Alton", "/Users/me/code/Alton", "This Mac", false, "   "));
        assert!(matches_project_query("reactive-resume", "/work/reactive-resume", "This Mac", false, "res react"));
        assert!(matches_project_query("Alton", "/Users/me/clients/Alton", "This Mac", false, "clients alt"));
        assert!(!matches_project_query("Alton", "/Users/me/code/Alton", "This Mac", false, "this mac"));
        assert!(matches_project_query("Alton", "/Users/me/code/Alton", "This Mac", true, "alton mac"));
        assert!(!matches_project_query("Alton", "/Users/me/code/Alton", "This Mac", true, "studio"));
    }
}
