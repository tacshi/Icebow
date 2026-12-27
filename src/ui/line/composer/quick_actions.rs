//! Quiet, contextual quick-action pills floated directly above the Line when a resting session has
//! unshipped git work or pinned `/spells`.

use nsh_base::theme;
use nsh_core::prelude::*;

use super::super::afloat;
use crate::{
    keybindings::NavZone,
    ui::{
        button::{NavFocusable, focus_ring, frosted_interactive, hint_on},
        icons::{Icon, icon},
        motion, room,
        text::{Type, label},
    },
};

/// What pressing a quick-action pill does: immediately sends `prompt` or inserts it into the Line
/// for the person to complete arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickActionKind {
    Send,
    Fill,
}

/// One contextual quick action pill offered above the Line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickAction {
    pub id: SharedString,
    pub glyph: Icon,
    pub label: SharedString,
    pub spoken: SharedString,
    pub prompt: SharedString,
    pub tip: SharedString,
    pub kind: QuickActionKind,
}

/// Quiet single-row strip of contextual quick-action pills positioned above the Line.
/// Renders nothing when `actions` is empty.
pub struct QuickActionsBar<Actions, Run> {
    pub actions: Actions,
    pub on_run: Run,
}

impl<Actions, Run> QuickActionsBar<Actions, Run>
where
    Actions: Fn() -> Vec<QuickAction> + Copy + 'static,
    Run: Fn(&QuickAction) + Copy + 'static,
{
    pub fn build(self) -> impl IntoElement {
        let Self { actions, on_run } = self;
        let gathered = computed(actions);
        let pill = move |item: ReadSignal<QuickAction>, idx: ReadSignal<usize>| {
            let initial = item.get_untracked();
            let id = initial.id.clone();
            let glyph = initial.glyph;
            let text_label = move || item.with(|a| a.label.clone());
            let spoken = move || item.with(|a| a.spoken.clone());
            let tip = move || item.with(|a| a.tip.clone());
            let press = move || on_run(&item.get_untracked());
            let nav_order = 900_u16.saturating_add((idx.get_untracked().min(16) as u16) * 5);
            let desktop = is_desktop();
            let floating = afloat();
            let height = if desktop { 26.0 } else { 30.0 };
            let v_slop = if desktop { 0.0 } else { ((room::touch_target() - height) * 0.5).max(0.0) };
            let scale = motion::press_scale(false);

            let mut btn = nsh_base::button()
                .test_id(&format!("quick-action-{id}"))
                .h(px(height))
                .when(v_slop > 0.0, |b| {
                    b.hit_slop(EdgeInsets { top: px(v_slop), right: px(0.0), bottom: px(v_slop), left: px(0.0) })
                })
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_1p5()
                .when(desktop, |b| b.px_2p5())
                .when(!desktop, |b| b.px_3())
                .rounded_full()
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .focus_visible(focus_ring)
                .accessibility_label(move || Some(spoken()))
                .on_press(press)
                .nav_focus_scoped(NavZone::Session, 0, nav_order, false, move || {
                    press();
                    true
                })
                .child(view().flex_shrink_0().child(icon(glyph, 12.0)))
                .child(label(text_label, Type::Meta).font_weight(FontWeight::MEDIUM).number_of_lines(1));

            if floating {
                btn = btn.text_color(crate::ui::paint::FOREGROUND).active(move |s| s.opacity(0.75).scale(scale));
                frosted_interactive(view().rounded_full().child(btn)).into_element()
            } else {
                btn = btn
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::CARD)
                    .text_color(crate::ui::paint::MUTED_FG)
                    .hover(|s| {
                        s.border_color(crate::ui::paint::MUTED_FG)
                            .bg(crate::ui::paint::MUTED)
                            .text_color(crate::ui::paint::FOREGROUND)
                    })
                    .active(move |s| {
                        s.bg(|| theme().border.opacity(0.65)).text_color(crate::ui::paint::FOREGROUND).scale(scale)
                    });
                if desktop {
                    btn = btn.child(hint_on(tip, Placement::Top));
                }
                btn.into_element()
            }
        };

        when(
            move || gathered.with(|items| !items.is_empty()),
            move || {
                let arrives = motion().entering(motion::words_rise());
                view()
                    .test_id("quick-actions-bar")
                    .bind_motion(&arrives)
                    .flex_row()
                    .flex_wrap()
                    .justify_end()
                    .items_center()
                    .gap_1p5()
                    .pointer_events(PointerEvents::BoxNone)
                    .child(each(move || gathered.get(), |a: &QuickAction| a.id.clone(), pill))
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn QuickActionsBench() -> impl IntoElement {
        let items = signal(vec![
            QuickAction {
                id: "commit-pr".into(),
                glyph: Icon::PullRequest,
                label: "Commit & open PR".into(),
                spoken: "Commit the changes and open a pull request".into(),
                prompt: "Commit the changes and open a pull request.".into(),
                tip: "Commit the changes and open a pull request.".into(),
                kind: QuickActionKind::Send,
            },
            QuickAction {
                id: "commit".into(),
                glyph: Icon::Check,
                label: "Commit".into(),
                spoken: "Commit the changes".into(),
                prompt: "Commit the changes.".into(),
                tip: "Commit the changes.".into(),
                kind: QuickActionKind::Send,
            },
        ]);
        let sent = signal(SharedString::default());
        let content = move || {
            let bar = QuickActionsBar {
                actions: move || items.get(),
                on_run: move |action: &QuickAction| {
                    sent.set(action.prompt.clone());
                    items.set(Vec::new());
                },
            }
            .build();
            view()
                .size_full()
                .p_4()
                .justify_end()
                .gap_2()
                .child(label(move || sent.get(), Type::Micro).test_id("sent-prompt"))
                .child(bar)
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn quick_actions_bar_renders_pills_sends_prompt_on_press_and_hides_when_empty() {
        let mut config = EngineConfig::new(Root::of::<QuickActionsBench>());
        config.environment.os = Os::MacOs;
        config.viewport = nsh_core::Size { width: px(640.0), height: px(240.0) };
        let mut app = Headless::start(config).unwrap();

        app.wait_for("id:quick-actions-bar").unwrap();
        app.wait_for("id:quick-action-commit-pr").unwrap();
        app.wait_for("id:quick-action-commit").unwrap();

        app.press("id:quick-action-commit-pr").unwrap();
        app.wait_for("text:Commit the changes and open a pull request.").unwrap();
        app.wait_for_gone("id:quick-actions-bar", std::time::Duration::from_secs(2)).unwrap();
    }
}
