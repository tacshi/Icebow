//! Empty mid-session Team setup panel shown when promoting a solo session into a team.

use std::rc::Rc;

use icebow_proto::{SessionId, TeamTaskEdit};
use nsh_core::prelude::*;

use super::{BOARD_COLUMN, tasks};
use crate::{
    desk::{Desk, TeamDraft},
    host::Host,
    i18n::Tr,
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
                .gap_1p5()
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
        .child(
            view().flex_row().pt_1().child(promote_team_button(move || draft.with(|d| d.members.len()), start_team)),
        );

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
