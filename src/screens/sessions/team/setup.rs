//! Empty mid-session Team setup panel shown when promoting a solo session into a team.

use std::rc::Rc;

use icebow_proto::{SessionId, TeamTaskEdit};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{BOARD_COLUMN, PillTone, pill_chip, tasks};
use crate::{
    desk::{Desk, TeamDraft},
    host::Host,
    i18n::{Tr, tr, tr_args},
    keybindings::NavZone,
    screens::sessions::composer::team::{add_team_model, change_team_model, team_provider_choices, team_rows},
    ui::{
        Icon, STRONG, TeamMemberPick, TeamProviderChoice, Type, add_team_model_row, icon, label, promote_team_button,
        stage_scroll, team_member_rows, team_pick_chip,
    },
};

/// Empty Team setup panel shown when the user opens Team on an active solo session before any
/// teammates or board tasks exist. Lets them either pick the models its lead may use (with effort,
/// computer and what each is for, or none for Auto) and start the team, or add a first task directly
/// onto the board.
pub(super) fn render_team_setup(
    desk: Desk,
    host: Host,
    session_id: SessionId,
    task_draft: Signal<String>,
    draft: Signal<TeamDraft>,
) -> AnyElement {
    let providers_fn: Stored<Rc<dyn Fn() -> Vec<TeamProviderChoice>>> =
        stored(Rc::new(move || team_provider_choices(desk)));
    let providers_memo = computed(move || providers_fn.get()());
    let has_tasks = move || host.supports_team_tasks();
    let rows_memo = computed(move || team_rows(draft));
    let add_pick = move |pick: TeamMemberPick| add_team_model(desk, draft, pick);

    let pick_chips = move || {
        each(
            move || providers_memo.get(),
            |p: &TeamProviderChoice| p.agent_id.clone(),
            move |p, idx| {
                let (agent_id, name, about) =
                    p.with_untracked(|p| (p.agent_id.clone(), p.agent_name.clone(), p.about()));
                // The chip stands for the provider's default model alone, so that it never takes other
                // models of that provider away.
                let row_of = move |pick: &TeamMemberPick| {
                    rows_memo.with(|rows| rows.iter().find(|r| r.pick.same_model(pick)).map(|r| r.uid))
                };
                let order = 10 + idx.get_untracked().min(50) as u16;
                let test_id = format!("team-promote-pick-{}", agent_id.as_str());
                team_pick_chip(
                    name,
                    about,
                    move || row_of(&p.with(|p| p.default_pick(None))).is_some(),
                    move || {
                        let pick = p.with_untracked(|p| p.default_pick(None));
                        match untracked(|| row_of(&pick)) {
                            Some(uid) => draft.update(|d| d.remove(uid)),
                            None => add_pick(pick),
                        }
                    },
                    order,
                    &test_id,
                )
            },
        )
    };

    let start_team = move || {
        if desk.promote_open_session_to_team(&draft.get_untracked()) {
            draft.set(TeamDraft::default());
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
        move || draft.with(|d| !d.members.is_empty()),
        move || {
            view()
                .p_2()
                .gap_1p5()
                .rounded(crate::ui::paint::CORNER_SM)
                .bg(|| theme().muted.opacity(0.42))
                .border_1()
                .border_color(|| theme().border.opacity(0.8))
                .child(team_member_rows(
                    NavZone::Stage,
                    rows_memo,
                    providers_fn,
                    move |uid, pick| change_team_model(desk, draft, uid, pick),
                    move |uid, focus: String| draft.update(|d| d.set_focus(uid, &focus)),
                    move |uid| draft.update(|d| d.remove(uid)),
                ))
                .child(add_team_model_row(NavZone::Stage, providers_fn, "team-setup-add-member", add_pick))
        },
    );

    let header = view()
        .flex_row()
        .items_start()
        .gap_3()
        .child(
            view()
                .size(px(34.0))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(px(9.5))
                .bg(crate::ui::paint::LIVE_WASH)
                .text_color(crate::ui::paint::LIVE)
                .accessibility_elements_hidden(true)
                .child(icon(Icon::People, 18.0)),
        )
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap_1()
                .child(label(Tr("app.sessions_team.make_this_session_a_team"), Type::Title).font_weight(STRONG))
                .child(
                    label(Tr("app.sessions_team.make_this_session_a_team_about"), Type::Meta)
                        .text_pretty()
                        .text_color(crate::ui::paint::MUTED_FG),
                ),
        );

    let picked_summary = dynamic(move || {
        let count = draft.with(|d| d.members.len());
        if count == 0 {
            return untracked(|| {
                label(Tr("app.line_team.auto_lead_plans_and_picks"), Type::Micro)
                    .flex_1()
                    .min_w(px(0.0))
                    .number_of_lines(1)
                    .text_color(crate::ui::paint::MUTED_FG)
                    .into_element()
            });
        }
        let count_text = if count == 1 {
            tr("app.line_team.one_model")
        } else {
            tr_args("app.line_team.n_models", &[("n", &count)])
        };
        untracked(move || {
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_2()
                .child(pill_chip(count_text, PillTone::Live))
                .child(
                    label(Tr("app.line_team.lead_can_start_several_of_each"), Type::Micro)
                        .flex_1()
                        .min_w(px(0.0))
                        .number_of_lines(1)
                        .text_color(crate::ui::paint::MUTED_FG),
                )
                .into_element()
        })
    });

    let footer = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_4()
        .py_2p5()
        .border_t(px(0.5))
        .border_color(|| theme().border.opacity(0.8))
        .bg(|| theme().muted.opacity(0.28))
        .child(picked_summary)
        .child(promote_team_button(move || draft.with(|d| d.members.len()), start_team));

    let card = view()
        .rounded(crate::ui::paint::CORNER_LG)
        .bg(crate::ui::paint::CARD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .shadow_sm()
        .overflow_hidden()
        .child(
            view()
                .p_4()
                .gap_3p5()
                .child(header)
                .child(when(
                    move || providers_memo.with(|p| !p.is_empty()),
                    move || view().flex_row().flex_wrap().gap_1p5().child(pick_chips()),
                ))
                .child(configured_rows),
        )
        .child(footer);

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
                    .px_3p5()
                    .py_2p5()
                    .child(tasks::TASK_ENTRY.field(task_draft, add_first_task)),
            )
    });

    view()
        .flex_1()
        .min_h(px(0.0))
        .test_id("team-setup-panel")
        .child(
            stage_scroll().child(
                view().px_3p5().py_3().items_center().child(view().w_full().max_w(px(BOARD_COLUMN)).child(card)),
            ),
        )
        .child(task_entry)
        .into_element()
}
