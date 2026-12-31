pub(in crate::ui) mod badges;
pub(in crate::ui) mod choices;
pub(in crate::ui) mod fields;
pub(in crate::ui) mod instructions;
pub(crate) mod onboarding;
pub(in crate::ui) mod projects;
pub(in crate::ui) mod rows;

use crate::i18n::l;
use crate::ui::room;
use nsh_base::{tab, tabs, theme};
use nsh_core::{element::IntoChild, geometry::Axis, keymap::When, prelude::*};

use self::rows::{card, note};
use super::{
    button::{NavFocusable, focus_ring, glyph_tile, icon_button},
    icons::{Icon, icon},
    layout::{quiet_search, tab_strip},
    motion,
    text::{Type, label, mono},
    tokens::{self, Corner, Ink},
};

use crate::i18n::{Tr, tr, tr_or_literal};

/// Prompts with the platform's native destructive alert dialog before running an irreversible action.
pub fn confirm_destructive(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    confirm_label: impl Into<SharedString>,
    on_confirm: impl FnOnce() + 'static,
) {
    let title = title.into();
    let description = description.into();
    let confirm_label = confirm_label.into();
    let cancel_label = tr("common.cancel");
    spawn(async move {
        let answer = nsh_base::alert_dialog()
            .title(title)
            .description(description)
            .cancel("cancel", cancel_label)
            .destructive("confirm", confirm_label)
            .show()
            .await;
        if matches!(answer, Ok(res) if res.action.as_deref() == Some("confirm")) {
            on_confirm();
        }
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part {
    pub key: &'static str,
    pub name: &'static str,
    pub glyph: Icon,
    /// The heading it is listed under beside the part shown on a computer: none for the first.
    pub under: Option<&'static str>,
    /// What it holds, in the words the search of Settings finds it by.
    pub holds: &'static str,
}

impl Part {
    pub fn display_name(&self) -> SharedString {
        tr_or_literal(self.name)
    }

    pub fn display_under(&self) -> Option<SharedString> {
        self.under.map(tr_or_literal)
    }

    /// Whether each word typed in the search of Settings is in its name or in what it holds.
    fn found(&self, typed: &str) -> bool {
        let localized_name = self.display_name();
        let localized_under = self.display_under().unwrap_or_default();
        let words = format!("{localized_name} {localized_under} {}", self.holds).to_lowercase();
        typed.to_lowercase().split_whitespace().all(|word| words.contains(word))
    }
}

/// How wide the parts of Settings are beside the part shown, on a computer.
const PARTS: f32 = 224.0;
/// How wide what a part shows runs at most.
const MEASURE: f32 = 720.0;
/// How wide and how high Settings stands over the window on a computer, at most.
const OVER: (f32, f32) = (1040.0, 760.0);
/// How much of the window shows around Settings when there is room for its parts beside it.
const AROUND: f32 = 32.0;
/// How far what a part shows stands in from the sides of Settings over a wide window.
const SIDES: f32 = 28.0;
/// The height of the bar that names the part shown.
const HEAD: f32 = 52.0;

/// The parts of Settings on the sheet's first page, each opening its own,
/// as rows of the system's lists: a line between them from the name on.
/// `beside`, the list stands beside the part `chosen` (a wide tablet): its
/// row is marked, and none leads anywhere else.
pub fn settings_list(
    parts: impl Fn() -> Vec<Part> + Copy + 'static,
    beside: bool,
    chosen: impl Fn() -> Option<&'static str> + Copy + 'static,
    on_show: impl Fn(&'static str) + Copy + 'static,
) -> View {
    let row = move |at: usize, last: usize, part: Part| {
        let opens = (!beside).then(|| {
            view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronRight, 16.0))
        });
        let named = view()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .flex_row()
            .items_center()
            .gap_3()
            .style_when(move || at < last, |s| s.border_b(px(0.5)).border_color(crate::ui::paint::BORDER))
            .child(label(move || part.display_name(), Type::Body).flex_1().min_w(px(0.0)).number_of_lines(1))
            .child(opens);
        nsh_base::button()
            .flex_row()
            .items_center()
            .gap_3()
            .h(px(ROW))
            .mx(px(-8.0))
            .px_2()
            .rounded(crate::ui::paint::CORNER_MD)
            .focus_visible(focus_ring)
            .active(|s| s.bg(crate::ui::paint::BORDER))
            .selected(move || chosen() == Some(part.key))
            .style_when(move || chosen() == Some(part.key), |s| s.bg(crate::ui::paint::SELECTION))
            .accessibility_label(move || Some(part.display_name()))
            .on_press(move || on_show(part.key))
            .child(glyph_tile(part.glyph))
            .child(named)
    };
    card(view().child(dynamic(move || {
        let parts = parts();
        let last = parts.len().saturating_sub(1);
        untracked(|| {
            view().child(parts.into_iter().enumerate().map(|(at, part)| row(at, last, part)).collect::<Vec<_>>())
        })
    })))
}

/// A row of the system's lists.
const ROW: f32 = 52.0;

/// A page of the sheet: it scrolls, and the keyboard goes as it does.
pub fn grouped_page<M>(content: impl IntoChild<M>) -> impl IntoElement {
    let inner = view()
        .w_full()
        .min_w(px(0.0))
        .pt_2()
        .style_with(|s| {
            let edges = safe_area();
            let bottom = if keyboard_height().0 > 0.0 { 0.0 } else { edges.bottom.0 };
            s.pl(px(room::INSET + edges.left.0)).pr(px(room::INSET + edges.right.0)).pb(px(32.0 + bottom))
        })
        .child(content);
    view().flex_1().min_h(px(0.0)).pb_keyboard().child(
        scroll()
            .flex_1()
            .min_h(px(0.0))
            .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
            .keyboard_taps(KeyboardTaps::Handled)
            .test_id("settings-body")
            .child(inner),
    )
}

/// Settings on a computer: over the window, which is dimmed around it, with the parts listed
/// beside the part shown under the search that finds them, or across its top in a narrow window,
/// and the part named after Settings in its bar. A press beside it closes it, as its cross does.
/// Live host status pinned at the top of the desktop Settings sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostStatus {
    pub name: SharedString,
    pub detail: SharedString,
    pub online: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn settings_frame<B>(
    parts: impl Fn() -> Vec<Part> + Copy + 'static,
    shown: impl Fn() -> &'static str + Copy + 'static,
    on_show: impl Fn(&'static str) + Copy + 'static,
    on_close: impl Fn() + Copy + 'static,
    status: impl Fn() -> HostStatus + Copy + 'static,
    on_status: impl Fn() + Copy + 'static,
    card_motion: &Motion,
    backdrop_motion: &Motion,
    interactive: impl Fn() -> bool + Copy + 'static,
    body: impl IntoChild<B>,
) -> View {
    let wide = computed(room::panes);
    let sides = move || if wide.get() { SIDES } else { room::INSET };
    // The section shown names what scrolls, for screen readers: the button that opens Settings is
    // called that already.
    let section = move || {
        parts().iter().find(|part| part.key == shown()).map_or_else(|| tr("settings.title"), |part| part.display_name())
    };
    let crumbs = view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap_2()
        .child(label(Tr("settings.title"), Type::Body).text_color(crate::ui::paint::MUTED_FG).flex_shrink_0())
        .child(label("/", Type::Body).text_color(crate::ui::paint::MUTED_FG).flex_shrink_0())
        .child(label(section, Type::Body).flex_1().min_w(px(0.0)).font_weight(FontWeight::MEDIUM).number_of_lines(1));
    let head = view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .h(px(HEAD))
        .pl(move || px(sides()))
        .pr_2p5()
        .border_b(px(1.0))
        .border_color(crate::ui::paint::BORDER)
        .child(crumbs)
        .child(icon_button(Icon::Close, l("app.ui_settings.close_settings")).on_press(on_close).nav_focus_in_trap(
            0,
            900,
            false,
            move || {
                on_close();
                true
            },
        ));
    let held = scroll()
        .flex_1()
        .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
        .keyboard_taps(KeyboardTaps::Handled)
        .test_id("settings-body")
        .label(section)
        .child(
            view()
                .w_full()
                .min_w(px(0.0))
                .px(move || px(sides()))
                .pt_7()
                .pb_8()
                .child(view().w_full().max_w(px(MEASURE)).child(body)),
        );
    let side = when(move || wide.get(), move || beside(parts, shown, on_show, status, on_status));
    let across = when(
        move || !wide.get(),
        move || {
            dynamic(move || {
                let parts = parts();
                untracked(|| across(parts, shown, on_show))
            })
        },
    );
    let page = view().flex_1().min_w(px(0.0)).child(head).child(across).child(held);
    let card = view()
        .w_full()
        .h_full()
        .max_w(px(OVER.0))
        .max_h(px(OVER.1))
        .flex_row()
        .overflow_hidden()
        .rounded(|| tokens::corner(Corner::Largest))
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::BACKGROUND)
        .shadow_2xl()
        .bind_motion(card_motion)
        .test_id("settings")
        .child(side)
        .child(page);
    let backdrop = view()
        .absolute()
        .inset_0()
        .focusable(false)
        .bg(|| tokens::ink(Ink::Scrim).opacity(0.3))
        .bind_motion(backdrop_motion)
        .style_when(move || !interactive(), |s| s.pointer_events(PointerEvents::None))
        .test_id("settings-backdrop")
        .on_press(on_close);
    let room = view()
        .absolute()
        .inset_0()
        .items_center()
        .justify_center()
        .p(move || px(if wide.get() { AROUND } else { room::MARGIN }))
        .pointer_events(PointerEvents::BoxNone)
        .child(card);
    view()
        .absolute()
        .inset_0()
        .role(AccessibilityRole::Dialog)
        .label(l("settings.title"))
        .style_when(move || !interactive(), |s| s.pointer_events(PointerEvents::None))
        .child(backdrop)
        .child(room)
}

/// One part of Settings to show, among the others: `marked` with its glyph beside the part shown,
/// or by its name alone in the strip across the top.
fn part_tab(
    part: Part,
    marked: bool,
    shown: impl Fn() -> &'static str + Copy + 'static,
    on_show: impl Fn(&'static str) + Copy + 'static,
) -> impl IntoElement {
    let chosen = move || shown() == part.key;
    let initial_chosen = untracked(chosen);
    tab()
        .selected(chosen)
        .on_press(move || on_show(part.key))
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_2p5()
        .h(px(room::control()))
        .px(px(if marked { 10.0 } else { 12.0 }))
        .rounded(crate::ui::paint::CORNER_MD)
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .focus_visible(focus_ring)
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .style_when(chosen, |s| s.bg(crate::ui::paint::SELECTION).text_color(crate::ui::paint::FOREGROUND))
        .nav_focus_in_trap(1, 0, initial_chosen, move || {
            on_show(part.key);
            true
        })
        .child(marked.then(|| icon(part.glyph, 16.0)))
        .child(
            label(move || part.display_name(), Type::Body)
                .font_weight(FontWeight::MEDIUM)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0)),
        )
}

/// The parts of Settings beside the part shown, under their headings, and the search at their top
/// that finds them by what they hold: `/` takes the keyboard to it.
fn beside(
    parts: impl Fn() -> Vec<Part> + Copy + 'static,
    shown: impl Fn() -> &'static str + Copy + 'static,
    on_show: impl Fn(&'static str) + Copy + 'static,
    status: impl Fn() -> HostStatus + Copy + 'static,
    on_status: impl Fn() + Copy + 'static,
) -> View {
    let host_card =
        nsh_base::button()
            .flex_row()
            .items_center()
            .gap_2p5()
            .px_2p5()
            .py_2()
            .rounded(crate::ui::paint::CORNER_MD)
            .border_1()
            .border_color(|| theme().border.opacity(0.6))
            .bg(|| theme().card.opacity(0.8))
            .hover(|s| s.bg(crate::ui::paint::CARD).border_color(crate::ui::paint::BORDER))
            .focus_visible(focus_ring)
            .test_id("settings-host-status")
            .accessibility_label(move || {
                let current = status();
                Some(SharedString::from(format!("{}: {}", current.name, current.detail)))
            })
            .on_press(on_status)
            .nav_focus_in_trap(0, 0, false, move || {
                on_status();
                true
            })
            .child(
                view()
                    .size(px(28.0))
                    .flex_shrink_0()
                    .rounded(crate::ui::paint::CORNER_SM)
                    .bg(crate::ui::paint::MUTED)
                    .items_center()
                    .justify_center()
                    .relative()
                    .child(view().text_color(crate::ui::paint::FOREGROUND).child(icon(Icon::Computer, 14.0)))
                    .child(view().absolute().bottom(px(3.0)).right(px(3.0)).size(px(7.0)).rounded_full().bg(
                        move || if status().online { tokens::ink(Ink::Live) } else { tokens::ink(Ink::Attention) },
                    )),
            )
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(label(move || status().name, Type::Step).font_weight(FontWeight::MEDIUM).number_of_lines(1))
                    .child(
                        label(move || status().detail, Type::Micro)
                            .number_of_lines(1)
                            .text_color(crate::ui::paint::MUTED_FG),
                    ),
            );
    let typed = signal(String::new());
    let at = element_ref();
    on_key_with("/", KeyOptions { when: When::NotEditing, ..KeyOptions::default() }, move |_| at.focus());
    let ends = move || typed.set(String::new());
    let search =
        quiet_search(at, Tr("app.ui_settings.search_settings"), move || typed.get(), move |text| typed.set(text), ends)
            .child(when(move || typed.with(String::is_empty), || key_hint("/")));
    let listed = dynamic(move || {
        let _ = nsh_core::element::locale();
        let found: Vec<Part> = typed.with(|typed| parts().into_iter().filter(|part| part.found(typed)).collect());
        untracked(|| {
            if found.is_empty() {
                return view().px_2p5().py_2().child(note(Tr("settings.search_empty"))).into_element();
            }
            let mut rows = Vec::new();
            let mut under = None;
            for part in found {
                if part.under != under {
                    under = part.under;
                    rows.extend(under.map(|heading| part_heading(heading).into_element()));
                }
                rows.push(part_tab(part, true, shown, on_show).into_element());
            }
            tabs()
                .orientation(Some(Axis::Vertical))
                .accessibility_label(tr("app.ui_settings.sections_of_settings"))
                .gap_0p5()
                .child(rows)
                .into_element()
        })
    });
    view()
        .w(px(PARTS))
        .flex_shrink_0()
        .bg(|| theme().muted.opacity(0.45))
        .border_r(px(1.0))
        .border_color(crate::ui::paint::BORDER)
        .child(view().px_2().pt_2p5().pb_1().child(host_card))
        .child(view().px_2().pt_1().pb_1p5().child(search))
        .child(scroll().flex_1().child(view().px_2().pb_3().child(listed)))
}

fn part_heading(name: &'static str) -> Text {
    label(move || tr_or_literal(name), Type::Meta)
        .font_weight(FontWeight::MEDIUM)
        .px_2p5()
        .pt_4()
        .pb_1()
        .text_color(crate::ui::paint::MUTED_FG)
}

/// The key that does something, as the keyboard shows it.
fn key_hint(key: &'static str) -> View {
    view()
        .flex_shrink_0()
        .mr_1p5()
        .min_w(px(20.0))
        .h(px(20.0))
        .px_1()
        .items_center()
        .justify_center()
        .rounded(crate::ui::paint::CORNER_SM)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::BACKGROUND)
        .child(mono(key, Type::Micro).text_color(crate::ui::paint::MUTED_FG))
}

/// The parts of Settings across its top, in a window with no room for them beside the part shown.
fn across(
    parts: Vec<Part>,
    shown: impl Fn() -> &'static str + Copy + 'static,
    on_show: impl Fn(&'static str) + Copy + 'static,
) -> Scroll {
    let strip = tab_strip();
    let names = tabs()
        .orientation(Some(Axis::Horizontal))
        .accessibility_label(tr("app.ui_settings.sections_of_settings"))
        .flex_row()
        .gap_0p5()
        .px(px(room::INSET - 6.0))
        .py_1p5()
        .children(parts.into_iter().map(|part| {
            let key = part.key;
            strip.tab(move || shown() == key).child(part_tab(part, false, shown, on_show))
        }));
    scroll()
        .horizontal()
        .on_layout(strip.on_layout())
        .fading_edge_length(|| nsh_core::FadingEdge::both(px(16.0)))
        .flex_shrink_0()
        .border_b(px(1.0))
        .border_color(crate::ui::paint::BORDER)
        .child(names)
}

#[cfg(test)]
mod tests;
