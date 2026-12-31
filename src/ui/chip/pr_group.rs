use std::rc::Rc;

use nsh_base::{ButtonElement, PopoverEvent, dialog, popover, theme};
use nsh_core::{ModalPresentation, SheetDetent, prelude::*};

use super::{PullRequestChipStatus, scope_one_line, tray_chip_height, tray_chip_hit_slop};
use crate::{
    i18n::{tr, tr_args},
    keybindings::{NavZone, current_keybindings, focus_scope},
    ui::{
        button::{NavFocusable, focus_ring, hint_with_detail},
        icons::{Icon, icon, icon_of},
        layout::{BarButton, PageBar, stack, stacked},
        motion, room,
        status::crisp_ring,
        text::{STRONG, Type, label, mono},
        tokens::{self, Ink},
        widgets::github::GitHubTone,
    },
};

const POPOVER_W: f32 = 320.0;
const LIST_MAX_H: f32 = 300.0;

/// Rolled-up presentation state for a folded [`PullRequestGroupChip`] trigger and picker header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestGroupSummary {
    pub status: PullRequestChipStatus,
    pub running: bool,
    pub says: SharedString,
    pub heading: SharedString,
    pub tip_detail: SharedString,
    pub viewing: bool,
}

/// One pull request listed inside a folded [`PullRequestGroupChip`] popover or sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestPickItem {
    pub key: SharedString,
    pub prefix: SharedString,
    pub title: SharedString,
    pub detail: SharedString,
    pub status: PullRequestChipStatus,
    pub running: bool,
    pub viewing: bool,
}

/// Folded pull-request group chip under the Line (`3 open PRs`, `4 merged`, etc.): shows rolled-up
/// status, a disclosure chevron, a desktop hover tooltip, and opens an anchored popover (desktop)
/// or native sheet (mobile) listing each PR newest-first.
pub struct PullRequestGroupChip<Summary, Items, NavEnabled, Pick> {
    pub test_id: &'static str,
    pub summary: Summary,
    pub items: Items,
    pub nav_order: u16,
    pub nav_enabled: NavEnabled,
    pub on_pick: Pick,
}

impl<Summary, Items, NavEnabled, Pick> PullRequestGroupChip<Summary, Items, NavEnabled, Pick>
where
    Summary: Fn() -> PullRequestGroupSummary + Copy + 'static,
    Items: Fn() -> Vec<PullRequestPickItem> + Copy + 'static,
    NavEnabled: Fn() -> bool + Copy + 'static,
    Pick: Fn(&SharedString) + Copy + 'static,
{
    pub fn build(self) -> AnyElement {
        let Self { test_id, summary, items, nav_order, nav_enabled, on_pick } = self;
        let open = signal(false);
        let summary_memo = computed(summary);
        let heading = move || summary_memo.with(|s| s.heading.clone());
        let trigger = group_trigger(test_id, summary_memo, move || open.get());

        if !is_desktop() {
            let mobile_trigger = trigger.on_press(move || open.set(true)).nav_focus_scoped_when(
                NavZone::Session,
                2,
                nav_order,
                true,
                nav_enabled,
                move || {
                    open.set(true);
                    true
                },
            );
            return view().child(mobile_trigger).child(group_sheet(heading, items, open, on_pick)).into_element();
        }

        let desktop_trigger =
            trigger.nav_focus_scoped_when(NavZone::Session, 2, nav_order, true, nav_enabled, move || {
                open.update(|now| *now = !*now);
                true
            });

        let pop = popover()
            .open(move || Some(open.get()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(now, _) = event {
                    open.set(*now);
                }
            })
            .placement(Placement::Top)
            .align(Align::End)
            .offset(px(8.0))
            .margin(px(room::MARGIN))
            .trigger(desktop_trigger)
            .child(dynamic(move || {
                focus_scope(
                    NavZone::Session,
                    move || open.get(),
                    true,
                    Some(Rc::new(move || {
                        open.set(false);
                        true
                    })),
                    move || group_popover(heading, items, move || open.set(false), on_pick),
                )
            }));
        motion::animate_popover(pop, Placement::Top, Align::End).into_element()
    }
}

fn group_trigger(
    test_id: &'static str,
    summary: Memo<PullRequestGroupSummary>,
    open: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    let status = move || summary.with(|s| s.status);
    let running = move || summary.with(|s| s.running);
    let says = move || summary.with(|s| s.says.clone());
    let heading = move || summary.with(|s| s.heading.clone());
    let tip_detail = move || summary.with(|s| s.tip_detail.clone());
    let viewing = move || summary.with(|s| s.viewing);
    let spoken = move || tr_args("app.ui_chip.pull_request_state", &[("state", &says())]);
    let height = tray_chip_height();
    // Preserve urgent alert washes while viewing, matching `single_pr_chip`, but highlight running
    // and quiet chips with `MUTED` while viewed or while their picker is open.
    let urgent_wash = move || {
        !running()
            && matches!(
                status(),
                PullRequestChipStatus::Failed
                    | PullRequestChipStatus::Conflicts
                    | PullRequestChipStatus::AwaitingApproval
            )
    };
    let is_running = computed(running);
    let lead = dynamic(move || {
        if is_running.get() {
            untracked(|| {
                view().size(px(13.0)).flex_shrink_0().items_center().justify_center().child(crisp_ring(Ink::Live, 13.0))
            })
        } else {
            untracked(|| {
                view()
                    .flex_shrink_0()
                    .text_color(move || status().glyph_fg())
                    .child(icon_of(move || status().glyph(), 13.0))
            })
        }
    });
    let mut chip = nsh_base::button()
        .test_id(test_id)
        .h(px(height))
        .hit_slop(tray_chip_hit_slop(height))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .max_w(px(if is_desktop() { 236.0 } else { 180.0 }))
        .items_center()
        .gap_1p5()
        .px_2()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(move || if running() { tokens::ink(Ink::LiveWash) } else { status().chip_bg() })
        .text_color(move || if running() { theme().foreground } else { status().chip_fg() })
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .active(|s| s.bg(|| theme().border.opacity(0.65)).text_color(crate::ui::paint::FOREGROUND))
        .selected(move || open() || viewing())
        .style_when(
            move || open() || (viewing() && !urgent_wash()),
            |s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND),
        )
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .child(lead)
        .child(scope_one_line(says).tabular_nums().style_when(running, |s| s.font_weight(STRONG)))
        .child(view().flex_shrink_0().opacity(0.75).child(icon(Icon::ChevronDown, 11.0)));
    if is_desktop() {
        chip = chip.child(
            hint_with_detail(heading, tip_detail, Placement::Top, None)
                .disabled(move || open() || heading().is_empty()),
        );
    }
    chip
}

fn group_popover(
    heading: impl Fn() -> SharedString + Copy + 'static,
    items: impl Fn() -> Vec<PullRequestPickItem> + Copy + 'static,
    close: impl Fn() + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> View {
    let count_text = move || SharedString::from(items().len().to_string());
    let header = view()
        .flex_row()
        .items_center()
        .justify_between()
        .px_3p5()
        .py_2p5()
        .border_b(px(1.0))
        .border_color(crate::ui::paint::BORDER)
        .child(label(heading, Type::Step).font_weight(STRONG))
        .child(label(count_text, Type::Micro).tabular_nums().text_color(crate::ui::paint::MUTED_FG));
    view()
        .test_id("pull-requests-picker")
        .w(px(room::floating(POPOVER_W)))
        .overflow_hidden()
        .rounded(crate::ui::paint::CORNER_LG)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::POPOVER)
        .text_color(crate::ui::paint::POPOVER_FG)
        .shadow_lg()
        .child(header)
        .child(scroll().max_h(px(LIST_MAX_H)).child(view().p_1p5().child(pr_rows(items, close, on_pick, false))))
}

fn group_sheet(
    heading: impl Fn() -> SharedString + Copy + 'static,
    items: impl Fn() -> Vec<PullRequestPickItem> + Copy + 'static,
    open: Signal<bool>,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> impl IntoElement {
    let close = move || open.set(false);
    when(
        move || open.get(),
        move || {
            let done = BarButton::new("done-pr-picker", Icon::Check, "checkmark", || tr("common.done"), close);
            let body = view().flex_1().min_h(px(0.0)).child(scroll().flex_1().min_h(px(0.0)).child(
                view().px_safe_area().pb_safe_area().child(view().p_3().child(pr_rows(items, close, on_pick, true))),
            ));
            let page = stacked("pr-picker", Some(PageBar::new(heading).trail([done])), || {}, body);
            dialog()
                .test_id("pull-requests-picker")
                .presentation(ModalPresentation::FormSheet)
                .detents(vec![SheetDetent::Medium, SheetDetent::Large])
                .grabber(true)
                .on_cancel(close)
                .child(stack(page, None::<View>))
        },
    )
}

fn pr_rows(
    items: impl Fn() -> Vec<PullRequestPickItem> + Copy + 'static,
    close: impl Fn() + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
    touch: bool,
) -> View {
    let render_row = move |entry: ReadSignal<PullRequestPickItem>, idx: ReadSignal<usize>| {
        let key = entry.with_untracked(|item| item.key.clone());
        let key_nav = key.clone();
        let row_num = idx.get_untracked().saturating_add(1).min(u8::MAX as usize) as u8;
        let prefix = move || entry.with(|item| item.prefix.clone());
        let title = move || entry.with(|item| item.title.clone());
        let status = move || entry.with(|item| item.status);
        let running = move || entry.with(|item| item.running);
        let viewing = move || entry.with(|item| item.viewing);
        let subtitle = move || {
            entry.with(|item| match (item.detail.is_empty(), item.viewing) {
                (false, true) => {
                    SharedString::from(format!("{} \u{00b7} {}", item.detail, tr("app.screens_tray.viewing")))
                }
                (false, false) => item.detail.clone(),
                (true, true) => tr("app.screens_tray.viewing"),
                (true, false) => SharedString::default(),
            })
        };
        let spoken = move || {
            let mut parts = vec![prefix().to_string()];
            let t = title();
            if !t.is_empty() {
                parts.push(t.to_string());
            }
            let sub = subtitle();
            if !sub.is_empty() {
                parts.push(sub.to_string());
            }
            tr_args("app.ui_chip.pull_request_state", &[("state", &parts.join(" \u{00b7} "))])
        };
        let is_running = computed(running);
        let lead = dynamic(move || {
            if is_running.get() {
                untracked(|| crisp_ring(Ink::Live, 13.0))
            } else {
                untracked(|| {
                    view().text_color(move || status().glyph_fg()).child(icon_of(move || status().glyph(), 13.5))
                })
            }
        });
        nsh_base::button()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2p5()
            .when(touch, |b| b.min_h(px(room::touch_target())).py_2())
            .when(!touch, |b| b.py_1p5())
            .rounded(crate::ui::paint::CORNER_SM)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .active(|s| s.bg(crate::ui::paint::BORDER))
            .selected(viewing)
            .style_when(viewing, |s| s.bg(crate::ui::paint::SELECTION))
            .focus_visible(focus_ring)
            .accessibility_label(move || Some(spoken()))
            .on_press(move || {
                close();
                on_pick(&key);
            })
            .nav_focus_in_trap(row_num, 10, row_num == 1, move || {
                close();
                on_pick(&key_nav);
                if let Some(kb) = current_keybindings() {
                    kb.nav().focus_zone(NavZone::Stage);
                }
                true
            })
            .child(view().w(px(16.0)).flex_shrink_0().items_center().justify_center().child(lead))
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap_0p5()
                    .child(
                        view()
                            .flex_row()
                            .items_baseline()
                            .gap_1p5()
                            .min_w(px(0.0))
                            .child(
                                mono(prefix, Type::Meta)
                                    .font_weight(STRONG)
                                    .tabular_nums()
                                    .flex_shrink_0()
                                    .text_color(crate::ui::paint::FOREGROUND),
                            )
                            .child(when(
                                move || !title().is_empty(),
                                move || {
                                    label(title, Type::Step)
                                        .number_of_lines(1)
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_color(crate::ui::paint::FOREGROUND)
                                },
                            )),
                    )
                    .child(when(
                        move || !subtitle().is_empty(),
                        move || {
                            label(subtitle, Type::Micro).number_of_lines(1).style_with(move |s| {
                                if running() {
                                    s.text_color(crate::ui::paint::LIVE)
                                } else {
                                    match status() {
                                        PullRequestChipStatus::Failed | PullRequestChipStatus::Closed => {
                                            s.text_color(|| GitHubTone::Danger.fg())
                                        }
                                        PullRequestChipStatus::Conflicts | PullRequestChipStatus::AwaitingApproval => {
                                            s.text_color(crate::ui::paint::ATTENTION_TEXT)
                                        }
                                        _ => s.text_color(crate::ui::paint::MUTED_FG),
                                    }
                                }
                            })
                        },
                    )),
            )
            .child(
                view()
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
                    .opacity(0.7)
                    .child(icon(Icon::ChevronRight, 13.0)),
            )
    };
    view().gap_0p5().child(each(items, |item: &PullRequestPickItem| item.key.clone(), render_row))
}
