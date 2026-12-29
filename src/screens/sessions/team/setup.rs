//! Empty mid-session Team setup panel shown when promoting a solo session into a team.

use std::rc::Rc;

use icebow_proto::{SessionId, TeamStartMember, TeamTaskEdit};
use nsh_core::prelude::*;

use super::{BOARD_COLUMN, tasks};
use crate::{
    desk::{Desk, TeamDraftMember},
    host::Host,
    i18n::{Tr, tr},
    keybindings::NavZone,
    screens::sessions::composer::team::team_provider_choices,
    ui::{
        Icon, STRONG, TeamMemberPick, TeamProviderChoice, TeamRow, Type, icon, label, promote_team_button,
        stage_scroll, team_member_rows, team_pick_chip, teammate_picker_button,
    },
};

/// Empty Team setup panel shown when the user opens Team on an active solo session before any
/// teammates or board tasks exist. Lets them either pick teammates (with model, effort, computer,
/// worktree, and optional focus — or Auto) and start the team, or add a first task directly onto
/// the board.
pub(super) fn render_team_setup(
    desk: Desk,
    host: Host,
    session_id: SessionId,
    task_draft: Signal<String>,
    members: Signal<Vec<TeamDraftMember>>,
) -> AnyElement {
    let providers_fn: Stored<Rc<dyn Fn() -> Vec<TeamProviderChoice>>> =
        stored(Rc::new(move || team_provider_choices(desk)));
    let providers_memo = computed(move || providers_fn.get()());
    let has_tasks = move || host.supports_team_tasks();
    let can_branch = move || host.open_session_can_branch();
    let rows_memo = computed(move || {
        members.with(|list| {
            list.iter()
                .map(|m| TeamRow {
                    uid: m.uid,
                    pick: TeamMemberPick {
                        agent_id: SharedString::from(m.spec.agent.clone()),
                        agent_name: SharedString::from(m.spec.agent_name.clone()),
                        model: m.spec.model.clone().map(SharedString::from),
                        model_name: m.model_name.clone().map(SharedString::from),
                        effort: m.spec.effort.clone().map(SharedString::from),
                        effort_name: m.effort_name.clone().map(SharedString::from),
                        computer: m.spec.computer.clone().map(SharedString::from),
                    },
                    worktree: m.spec.worktree,
                    focus: SharedString::from(m.spec.focus.clone()),
                })
                .collect::<Vec<_>>()
        })
    });
    let add_pick = move |pick: TeamMemberPick| {
        let uid = desk.next_team_member_uid();
        let worktree = untracked(can_branch);
        members.update(|list| {
            list.push(TeamDraftMember {
                uid,
                spec: TeamStartMember {
                    agent: pick.agent_id.to_string(),
                    agent_name: pick.agent_name.to_string(),
                    model: pick.model.map(|s| s.to_string()),
                    effort: pick.effort.map(|s| s.to_string()),
                    computer: pick.computer.map(|s| s.to_string()),
                    worktree,
                    focus: String::new(),
                },
                model_name: pick.model_name.map(|s| s.to_string()),
                effort_name: pick.effort_name.map(|s| s.to_string()),
            });
        });
    };
    let change_pick = move |uid: u64, pick: TeamMemberPick| {
        members.update(|list| {
            if let Some(m) = list.iter_mut().find(|m| m.uid == uid) {
                m.spec.agent = pick.agent_id.to_string();
                m.spec.agent_name = pick.agent_name.to_string();
                m.spec.model = pick.model.map(|s| s.to_string());
                m.model_name = pick.model_name.map(|s| s.to_string());
                m.spec.effort = pick.effort.map(|s| s.to_string());
                m.effort_name = pick.effort_name.map(|s| s.to_string());
                m.spec.computer = pick.computer.map(|s| s.to_string());
            }
        });
    };
    let toggle_worktree = move |uid: u64| {
        members.update(|list| {
            if let Some(m) = list.iter_mut().find(|m| m.uid == uid) {
                m.spec.worktree = !m.spec.worktree;
            }
        });
    };
    let set_focus = move |uid: u64, focus: String| {
        let bounded: String = focus.chars().take(icebow_proto::MAX_TASK_TITLE_CHARS).collect();
        members.update(|list| {
            if let Some(m) = list.iter_mut().find(|m| m.uid == uid) {
                m.spec.focus = bounded;
            }
        });
    };
    let remove_member = move |uid: u64| {
        members.update(|list| list.retain(|m| m.uid != uid));
    };

    let pick_chips = move || {
        each(
            move || providers_memo.get(),
            |p: &TeamProviderChoice| p.agent_id.clone(),
            move |p, idx| {
                let (agent_id, name, about) =
                    p.with_untracked(|p| (p.agent_id.clone(), p.agent_name.clone(), p.about()));
                let id_check = stored(agent_id.clone());
                let id_toggle = stored(agent_id.clone());
                let order = 10 + idx.get_untracked().min(50) as u16;
                let test_id = format!("team-promote-pick-{}", agent_id.as_str());
                team_pick_chip(
                    name,
                    about,
                    move || members.with(|list| id_check.with(|id| list.iter().any(|m| m.spec.agent == id.as_str()))),
                    move || {
                        let already = members.with_untracked(|list| {
                            id_toggle.with(|id| list.iter().any(|m| m.spec.agent == id.as_str()))
                        });
                        if already {
                            members.update(|list| {
                                id_toggle.with(|id| list.retain(|m| m.spec.agent != id.as_str()));
                            });
                        } else if let Some(prov) = providers_memo.with_untracked(|list| {
                            id_toggle.with(|id| list.iter().find(|p| p.agent_id == *id).cloned())
                        }) {
                            add_pick(prov.default_pick(None));
                        }
                    },
                    order,
                    &test_id,
                )
            },
        )
    };

    let start_team = move || {
        let specs: Vec<TeamStartMember> = members.with_untracked(|list| {
            list.iter()
                .map(|m| {
                    let mut spec = m.spec.clone();
                    spec.focus = spec.focus.trim().to_owned();
                    spec
                })
                .collect()
        });
        if desk.promote_open_session_to_team(specs) {
            members.set(Vec::new());
        }
    };
    let sid = stored(session_id);
    let add_first_task = move || {
        let title = task_draft.get_untracked().trim().to_owned();
        if title.is_empty() {
            return;
        }
        let edit = TeamTaskEdit { title: Some(title), ..TeamTaskEdit::default() };
        if sid.with(|sid| host.change_task(sid, edit)) {
            task_draft.set(String::new());
        }
    };

    let configured_rows = when(
        move || members.with(|list| !list.is_empty()),
        move || {
            view()
                .gap_1p5()
                .child(team_member_rows(
                    NavZone::Stage,
                    can_branch,
                    rows_memo,
                    providers_fn,
                    change_pick,
                    toggle_worktree,
                    set_focus,
                    remove_member,
                ))
                .child(when(
                    move || providers_memo.with(|p| !p.is_empty()),
                    move || {
                        view().flex_row().child(teammate_picker_button(
                            NavZone::Stage,
                            2,
                            900,
                            providers_fn,
                            || None,
                            || tr("app.line_team.add_teammate"),
                            || Icon::Plus,
                            || tr("app.line_team.add_teammate"),
                            "team-setup-add-member",
                            add_pick,
                        ))
                    },
                ))
        },
    );

    let card = view()
        .p_4()
        .gap_3()
        .rounded(crate::ui::paint::CORNER_MD)
        .bg(crate::ui::paint::CARD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(view().text_color(crate::ui::paint::LIVE).child(icon(Icon::People, 16.0)))
                .child(label(Tr("app.sessions_team.make_this_session_a_team"), Type::Step).font_weight(STRONG)),
        )
        .child(
            label(Tr("app.sessions_team.make_this_session_a_team_about"), Type::Meta)
                .text_pretty()
                .text_color(crate::ui::paint::MUTED_FG),
        )
        .child(when(
            move || providers_memo.with(|p| !p.is_empty()),
            move || view().flex_row().flex_wrap().gap_1p5().child(pick_chips()),
        ))
        .child(configured_rows)
        .child(view().flex_row().pt_1().child(promote_team_button(move || members.with(Vec::len), start_team)));

    let task_entry = when(has_tasks, move || {
        view()
            .border_t(px(0.5))
            .border_color(crate::ui::paint::BORDER)
            .bg(crate::ui::paint::BACKGROUND)
            .items_center()
            .child(
                view()
                    .w_full()
                    .max_w(px(BOARD_COLUMN))
                    .p_2p5()
                    .child(tasks::TASK_ENTRY.field(task_draft, add_first_task)),
            )
    });

    view()
        .flex_1()
        .min_h(px(0.0))
        .test_id("team-setup-panel")
        .child(
            stage_scroll()
                .child(view().p_3().items_center().child(view().w_full().max_w(px(BOARD_COLUMN)).child(card))),
        )
        .child(task_entry)
        .into_element()
}
