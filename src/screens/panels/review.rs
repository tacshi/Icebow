//! A plan an agent asks, or asked, to carry out, hosted as a Right Stage [`Surface`]. While it
//! asks, the person reads it beside the conversation, quotes what they would change, and approves
//! it or sends it back with revisions; one the session keeps from before opens read-only.

use std::{rc::Rc, time::Duration};

use alton_proto::{Request, SessionId};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use super::requests;
use crate::{
    desk::Desk,
    host::{Host, Reviewed},
    keybindings::{ActionId, CardPriority, NavZone, current_keybindings},
    stage::{Presentation, Surface, SurfaceBadge, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    ui::{
        Corner, Icon, Ink, NavFocusable, STRONG, Size, Type, Variant, action_button, bindable, compact, corner,
        icon_of, ink, label, plan_name, quotes_going, reading, small_icon_button_of,
    },
};

const READING: f32 = 720.0;
const COPIED: Duration = Duration::from_millis(1500);

/// Plan review registered as a built-in [`Surface`] inside the Right Stage.
pub(in crate::screens) struct PlanSurface {
    desk: Desk,
}

impl PlanSurface {
    pub(in crate::screens) fn new(desk: Desk) -> Self {
        Self { desk }
    }
}

fn header_subtitle(plan_title: &str, session_title: &str, awaiting: bool) -> SharedString {
    let session = session_title.trim();
    let same = session.is_empty() || session == plan_title.trim();
    match (awaiting, same) {
        (true, true) => SharedString::from("Awaiting approval"),
        (true, false) => SharedString::from(format!("Awaiting approval \u{b7} {session}")),
        (false, true) => SharedString::default(),
        (false, false) => SharedString::from(session.to_owned()),
    }
}

/// Adaptive feedback footer for a plan awaiting approval:
/// - In `Full` or `Sheet` (where the Line is covered), shows quoted snippets + the multiline
///   revision box + action buttons.
/// - In `Docked` / `SplitTop` (where the Line is right beside the plan and shares the same draft),
///   shows only the action buttons (plus a quiet hint until something is typed/quoted) so two
///   synchronized text inputs never appear side-by-side.
fn feedback(desk: Desk, host: Host, ctx: SurfaceContext, session: &SessionId, request: &Request) -> View {
    let (draft, quotes) = host.feedback();
    let saying = move || {
        draft.with(|draft| !draft.trim().is_empty())
            || quotes.with(|quotes| quotes.iter().any(|quote| !quote.reply.trim().is_empty()))
    };
    let is_full = move || ctx.presentation.get() == Presentation::Full;
    let line_hidden = move || matches!(ctx.presentation.get(), Presentation::Full | Presentation::Sheet);
    let inline_composer = when(line_hidden, move || {
        let field = input()
            .multiline(true)
            .value(move || draft.get())
            .on_change(move |text: &str| draft.set(text.to_owned()))
            .placeholder("Say what to change in the plan")
            .placeholder_color(|| color(theme().muted_foreground))
            .caret_color(|| color(theme().ring))
            .label("What to change in the plan")
            .max_h(px(160.0))
            .px_3()
            .py_2()
            .rounded(|| corner(Corner::Medium))
            .border_1()
            .border_color(|| theme().border.opacity(0.0))
            .bg(|| theme().muted.opacity(0.55))
            .focus(|s| s.bg(|| theme().card).border_color(|| theme().ring))
            .style_with(|s| s.text_size(px(if compact() { 16.0 } else { 14.0 })));
        view().gap_2p5().child(quotes_going(quotes)).child(field)
    });
    let docked_hint = when(
        move || !line_hidden() && !saying(),
        || {
            label("Type changes in the Line, or select text above to quote.", Type::Micro)
                .text_pretty()
                .text_color(|| theme().muted_foreground)
        },
    );
    let active_sig = signal(false);
    let active = move || active_sig.get();
    let do_revise: Rc<dyn Fn()> = Rc::new(move || {
        host.revise();
        desk.stage().close_opened_plan();
    });
    let revise_click = do_revise.clone();
    let revise = when(saying, move || {
        let revise_click = revise_click.clone();
        let revise_remote = revise_click.clone();
        bindable(
            ActionId::CardPrimary,
            action_button(Variant::Primary, Size::Sm, "Revise the plan", ActionId::CardPrimary, active)
                .on_press(move || revise_click())
                .nav_focus_ring_scoped_when(
                    NavZone::Stage,
                    3,
                    10,
                    true,
                    || true,
                    move || {
                        revise_remote();
                        true
                    },
                ),
        )
    });
    let (choices, handlers) = requests::plan_buttons_bound(
        host,
        session,
        request,
        saying,
        Some(do_revise),
        move || desk.stage().close_opened_plan(),
        active,
    );
    if let Some(kb) = current_keybindings() {
        let id = kb.register_card(CardPriority::PlanSurface, handlers);
        effect(move || active_sig.set(kb.is_active_card(id)));
    }
    let row = view().flex_row().flex_wrap().gap_2().child(revise).children(choices);
    let foot = view()
        .w_full()
        .style_when(is_full, |s| s.max_w(px(READING)).self_center().px_6().pt_3().pb_4().gap_2p5())
        .style_when(move || !is_full(), |s| s.px_4().py_3().gap_2())
        .child(inline_composer)
        .child(docked_hint)
        .child(row);
    view()
        .flex_shrink_0()
        .border_t_1()
        .border_color(|| theme().border.opacity(0.6))
        .bg(|| theme().background)
        .child(foot)
}

impl Surface for PlanSurface {
    fn spec(&self) -> SurfaceSpec {
        let stage = self.desk.stage();
        SurfaceSpec {
            id: SurfaceId::plan(),
            scope: SurfaceScope::Host,
            title: computed(move || {
                stage
                    .opened_plan()
                    .map(|(_, reviewed)| SharedString::from(plan_name(&reviewed.plan)))
                    .unwrap_or_else(|| SharedString::from("Plan"))
            }),
            close_label: computed(|| SharedString::from("Close plan")),
            icon: Icon::Plan,
            symbol: "list.bullet.clipboard",
            min_width: 380.0,
            can_split_bottom: false,
            keep_alive: false,
            available: computed(move || stage.opened_plan().is_some()),
            badge: computed(move || {
                stage
                    .opened_plan()
                    .is_some_and(|(_, reviewed)| reviewed.asks.is_some())
                    .then_some(SurfaceBadge::Attention)
            }),
        }
    }

    fn header_leading(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let stage = self.desk.stage();
        let open = move || stage.opened_plan();
        let awaiting = move || open().is_some_and(|(_, reviewed)| reviewed.asks.is_some());
        let name = move || -> SharedString {
            open()
                .map(|(_, reviewed)| SharedString::from(plan_name(&reviewed.plan)))
                .unwrap_or_else(|| SharedString::from("Plan"))
        };
        let subtitle = move || -> SharedString {
            let Some((host, reviewed)) = open() else { return SharedString::default() };
            let title = plan_name(&reviewed.plan);
            let session_title = host.session(&reviewed.session).map(|known| known.title).unwrap_or_default();
            header_subtitle(&title, &session_title, reviewed.asks.is_some())
        };
        let icon_color = move || if awaiting() { ink(Ink::Attention) } else { theme().muted_foreground };
        Some(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_1p5()
                .pl_1p5()
                .child(view().flex_shrink_0().text_color(icon_color).child(icon_of(|| Icon::Plan, 13.0)))
                .child(
                    label(name, Type::Meta).font_weight(STRONG).number_of_lines(1_u32).flex_shrink(1.0).min_w(px(56.0)),
                )
                .child(when(
                    move || !subtitle().is_empty(),
                    move || {
                        label(subtitle, Type::Micro)
                            .number_of_lines(1_u32)
                            .flex_shrink(2.0)
                            .min_w(px(0.0))
                            .text_color(|| theme().muted_foreground)
                    },
                ))
                .into_element(),
        )
    }

    fn header_tools(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let stage = self.desk.stage();
        let open = move || stage.opened_plan();
        let copied = signal(false);
        let last_plan = stored(SharedString::default());
        effect(move || {
            let now = open().map(|(_, reviewed)| reviewed.plan).unwrap_or_default();
            if last_plan.replace(now.clone()) != now {
                copied.set(false);
            }
        });
        let copy_btn = when(
            move || open().is_some(),
            move || {
                let do_copy = move || {
                    let Some((_, reviewed)) = untracked(open) else { return };
                    drop(set_clipboard_text(reviewed.plan.to_string()));
                    copied.set(true);
                    spawn(async move {
                        timer(COPIED).await;
                        let _ = copied.try_set(false);
                    });
                };
                small_icon_button_of(
                    move || if copied.get() { Icon::Check } else { Icon::Copy },
                    move || if copied.get() { "Copied".into() } else { "Copy".into() },
                )
                .on_press(do_copy)
                .nav_focus_scoped(NavZone::Stage, 0, 500, false, move || {
                    do_copy();
                    true
                })
            },
        );
        Some(view().flex_row().items_center().gap_1().child(copy_btn).into_element())
    }

    fn body(&self, ctx: SurfaceContext) -> AnyElement {
        let desk = self.desk;
        let stage = desk.stage();
        let is_full = move || ctx.presentation.get() == Presentation::Full;
        let current = computed(move || {
            let (host, reviewed) = stage.opened_plan()?;
            let key = (
                host.place().home().clone(),
                reviewed.session.clone(),
                reviewed.plan.clone(),
                reviewed.asks.as_ref().map(|r| r.id.clone()),
            );
            Some((key, host, reviewed))
        });
        let identity = computed(move || current.get().map(|(key, ..)| key));
        dynamic(move || {
            let _ = identity.get();
            let Some((_, host, Reviewed { session, plan, asks })) = current.get_untracked() else {
                return view().into_element();
            };
            untracked(|| {
                let (at, words) = (stored(session.clone()), stored(plan));
                let prose = reading(
                    move || words.get(),
                    move |quote| {
                        desk.ask_about(&host, &at.get(), quote);
                        if is_desktop()
                            && matches!(
                                ctx.presentation.get_untracked(),
                                Presentation::Docked | Presentation::SplitTop | Presentation::SplitBottom
                            )
                        {
                            ctx.field.focus();
                        }
                    },
                    move |command| host.run(&at.get(), command),
                );
                let hint = asks.is_some().then(|| {
                    label(
                        || {
                            SharedString::from(if compact() {
                                "Select words to quote them and say what to change."
                            } else {
                                "Select any words of the plan to quote them and say what to change: its agent plans \
                                 again with what you say."
                            })
                        },
                        Type::Meta,
                    )
                    .text_pretty()
                    .text_color(|| theme().muted_foreground)
                });
                let page_ref = element_ref();
                let seen_y = std::rc::Rc::new(std::cell::Cell::new(0.0_f32));
                let max_y = std::rc::Rc::new(std::cell::Cell::new(0.0_f32));
                if let Some(kb) = crate::keybindings::current_keybindings() {
                    let seen_scroll = std::rc::Rc::clone(&seen_y);
                    let max_scroll = std::rc::Rc::clone(&max_y);
                    kb.set_stage_scroll(move |delta: f32| {
                        let next = (seen_scroll.get() + delta).clamp(0.0, max_scroll.get());
                        seen_scroll.set(next);
                        page_ref.scroll_to(Point::new(px(0.0), px(next)), false);
                    });
                }
                let page = scroll()
                    .flex_1()
                    .min_h(px(0.0))
                    .element_ref(&page_ref)
                    .on_scroll(move |moved: &ScrollEvent| {
                        max_y.set((moved.content_size.height.0 - moved.size.height.0).max(0.0));
                        seen_y.set(moved.offset.y.0);
                    })
                    .child(
                        view()
                            .w_full()
                            .style_when(is_full, |s| s.max_w(px(READING)).self_center().px_6().py_5().gap_4())
                            .style_when(move || !is_full(), |s| s.px_4().py_4().gap_3())
                            .test_id("plan-review")
                            .child(hint)
                            .child(prose),
                    );
                let foot = asks.map(|request| feedback(desk, host, ctx, &session, &request));
                view().flex_1().min_h(px(0.0)).child(page).child(foot).into_element()
            })
        })
        .into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_subtitle_formats_awaiting_and_deduplicates_session_title() {
        assert_eq!(
            header_subtitle("Fix Tuesday", "Tide parser", true).as_ref(),
            "Awaiting approval \u{b7} Tide parser"
        );
        assert_eq!(header_subtitle("Fix Tuesday", "Fix Tuesday", true).as_ref(), "Awaiting approval");
        assert_eq!(header_subtitle("Fix Tuesday", "", true).as_ref(), "Awaiting approval");
        assert_eq!(header_subtitle("Fix Tuesday", "Tide parser", false).as_ref(), "Tide parser");
        assert_eq!(header_subtitle("Fix Tuesday", "Fix Tuesday", false).as_ref(), "");
        assert_eq!(header_subtitle("Fix Tuesday", "", false).as_ref(), "");
    }
}
