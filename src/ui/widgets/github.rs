//! Styled NSH `ui` primitives for GitHub pull requests, issues, checks, review threads, and search.

use crate::i18n::{Tr, tr, tr_args, tr_string};
use crate::ui::room;
use std::{cell::Cell, rc::Rc, time::Duration};

use nsh_base::{DiffDecoration, DiffLayout, DiffViewEvent, MenuButtonItem, diff_view, input, tab, tabs, theme};
use nsh_core::{FadingEdge, color::rgb, element::IntoChild, geometry::Axis, prelude::*};

use crate::ui::{
    button::{
        NavFocusable, Size, Variant, button, focus_ring, small_icon_button, small_icon_button_of,
        small_icon_button_sized,
    },
    icons::{Icon, icon},
    layout::{anchored_menu, system_menu},
    motion, status,
    text::{STRONG, Type, label, mono, printout},
    tokens::{self, Ink},
};

/// Maximum reading column width for GitHub detail header, body, and footer.
pub const GH_READING: f32 = 720.0;

/// How long a copied failure log shows its check.
const COPIED_FOR: Duration = Duration::from_secs(2);

/// What a pull request, an issue or a check is, in GitHub's own colours on every device, so a
/// state reads as it does on GitHub: open and passing green, merged purple, closed and failing
/// red, waiting amber, news blue, the rest grey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitHubTone {
    Neutral,
    Success,
    Danger,
    Warning,
    Accent,
    Done,
}

/// One of GitHub's colours, light then dark.
fn github(light: u32, dark: u32) -> AdaptiveColor {
    AdaptiveColor::new(rgb(light), rgb(dark))
}

impl GitHubTone {
    /// Its colour for glyphs and words.
    pub fn fg(self) -> AdaptiveColor {
        match self {
            GitHubTone::Neutral => theme().muted_foreground,
            GitHubTone::Success => github(0x1A7F37, 0x3FB950),
            GitHubTone::Danger => github(0xD1242F, 0xF85149),
            GitHubTone::Warning => github(0x9A6700, 0xD29922),
            GitHubTone::Accent => github(0x0969DA, 0x4493F8),
            GitHubTone::Done => github(0x8250DF, 0xAB7DF8),
        }
    }
}

fn gh_glyph(glyph: Icon, tone: GitHubTone, size: f32) -> View {
    if glyph == Icon::Arc {
        status::ring_with(move || tone.fg(), size)
    } else {
        view().flex_shrink_0().text_color(move || tone.fg()).child(icon(glyph, size))
    }
}

fn gh_glyph_when(glyph: Icon, tone: GitHubTone, size: f32, active: impl Fn() -> bool + Copy + 'static) -> View {
    if glyph == Icon::Arc {
        status::ring_when(move || tone.fg(), size, active)
    } else {
        view().flex_shrink_0().text_color(move || tone.fg()).child(icon(glyph, size))
    }
}

/// One line of what stands between a pull request and its merge, as GitHub's merge box says it:
/// a glyph in its tone, what is so, and what follows from it.
pub fn gh_status(glyph: Icon, tone: GitHubTone, says: impl Into<SharedString>, then: Option<SharedString>) -> View {
    gh_status_with(gh_glyph(glyph, tone, 16.0), says, then)
}

/// Like [`gh_status`], gating any animated glyph (such as [`Icon::Arc`]) on `active` so offscreen
/// tabs do not tick while hidden.
pub fn gh_status_when(
    glyph: Icon,
    tone: GitHubTone,
    says: impl Into<SharedString>,
    then: Option<SharedString>,
    active: impl Fn() -> bool + Copy + 'static,
) -> View {
    gh_status_with(gh_glyph_when(glyph, tone, 16.0, active), says, then)
}

fn gh_status_with(glyph: View, says: impl Into<SharedString>, then: Option<SharedString>) -> View {
    let says: SharedString = says.into();
    let single = then.is_none();
    let then =
        then.map(|then| label(move || then.clone(), Type::Meta).text_pretty().text_color(crate::ui::paint::MUTED_FG));
    let mark = if single { glyph } else { view().flex_shrink_0().pt_0p5().child(glyph) };
    let row = view().flex_row().gap_2().min_h(px(20.0));
    let row = if single { row.items_center() } else { row.items_start() };
    row.child(mark).child(
        view()
            .flex_1()
            .min_w(px(0.0))
            .gap_0p5()
            .child(label(move || says.clone(), Type::Step).font_weight(STRONG).text_pretty())
            .child(then),
    )
}

/// Bottom action footer shared by pull request and issue detail views: one full-width hairline
/// over the reading column so states swap in place without nesting cards. Each time what `follows`
/// reads changes, the foot glides to the height of the `content` that comes of it, which is there
/// from the first frame and shows as far as the foot has opened.
pub fn gh_detail_foot<M>(follows: impl Fn() + 'static, content: impl IntoChild<M>) -> View {
    let foot = element_ref();
    let shown = Cell::new(false);
    effect(move || {
        follows();
        if shown.replace(true) {
            untracked(|| motion::foot_moves(foot));
        }
    });
    view()
        .element_ref(&foot)
        .flex_shrink_0()
        .overflow_hidden()
        .border_t_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::BACKGROUND)
        .test_id("gh-detail-foot")
        .child(view().w_full().max_w(px(GH_READING)).self_center().px_5().py_3().child(content))
}

/// Subtle metadata pill (Fork, Resolved, label).
pub fn gh_meta_pill(text: impl Into<SharedString>) -> View {
    let text: SharedString = text.into();
    view()
        .flex_shrink_0()
        .max_w(relative(1.0))
        .px_1p5()
        .py_0p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::MUTED)
        .text_color(crate::ui::paint::MUTED_FG)
        .child(label(move || text.clone(), Type::Meta))
}

/// The least height of a [`gh_session_row`].
fn session_row_height() -> f32 {
    if room::fingers() { room::touch_target() } else { 34.0 }
}

/// What parts one [`gh_session_row`] from the next.
pub const GH_SESSION_GAP: f32 = 6.0;
/// What parts the rows of [`gh_sessions_tray`] from its edges.
const SESSIONS_TRAY_PAD: f32 = 8.0;

/// How tall [`gh_sessions_tray`] may be: it ends in the middle of a row, which tells there are more.
fn sessions_tray_most() -> f32 {
    let whole = if room::fingers() { 1.0 } else { 2.0 };
    SESSIONS_TRAY_PAD + whole * (session_row_height() + GH_SESSION_GAP) + 0.5 * session_row_height()
}

/// The `rows` of [`gh_session_row`] that stay in sight over [`gh_detail_foot`], in line with what it
/// holds. Those there is no room for are scrolled to.
pub fn gh_sessions_tray<M>(rows: impl IntoChild<M>) -> View {
    // The room around the rows scrolls with them, so that it cuts no focus ring.
    let content = view().w_full().max_w(px(GH_READING)).self_center().px_5().py(px(SESSIONS_TRAY_PAD)).child(rows);
    view()
        .flex_shrink_0()
        .border_t_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::BACKGROUND)
        .test_id("gh-sessions-tray")
        .child(
            scroll()
                .max_h(move || px(sessions_tray_most()))
                .fading_edge_length(|| FadingEdge::both(px(12.0)))
                .child(content),
        )
}

/// A session at work on a pull request or an issue: what it is called and how it stands, opened when
/// pressed.
pub fn gh_session_row(
    title: SharedString,
    stands: Option<(SharedString, AdaptiveColor)>,
    works: bool,
    order: u16,
    on_open: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let spoken = {
        let opens = tr_args("app.ui_github.open_session_id", &[("id", &title)]);
        match &stands {
            Some((says, _)) => SharedString::from(format!("{opens}, {says}")),
            None => opens,
        }
    };
    let mark = if works {
        status::ring_with(|| tokens::ink(Ink::Live), 14.0)
    } else {
        view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Chat, 14.0))
    };
    let stands = stands.map(|(says, paint)| {
        label(move || says.clone(), Type::Meta).flex_shrink_0().number_of_lines(1).text_color(move || paint)
    });
    nsh_base::button()
        .w_full()
        .min_h(|| px(session_row_height()))
        .flex_row()
        .items_center()
        .gap_2()
        .px_2p5()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
        .active(|s| s.bg(crate::ui::paint::MUTED))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken.clone()))
        .on_press(on_open)
        .nav_focus_in_scope(2, order, false, move || {
            on_open();
            true
        })
        .child(mark)
        .child(label(move || title.clone(), Type::Step).number_of_lines(1).flex_1().min_w(px(0.0)))
        .child(stands)
        .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronRight, 13.0)))
}

/// One thing that is so of a pull request or an issue, in a few words, and the tab that tells more.
#[derive(Debug, Clone, PartialEq)]
pub struct GhFact {
    pub glyph: Icon,
    pub tone: GitHubTone,
    pub says: SharedString,
    pub tab: Option<&'static str>,
}

impl GhFact {
    pub fn new(glyph: Icon, tone: GitHubTone, says: SharedString) -> Self {
        Self { glyph, tone, says, tab: None }
    }

    pub fn leads_to(self, tab: &'static str) -> Self {
        Self { tab: Some(tab), ..self }
    }
}

/// How tall a fact is at least.
const FACT: f32 = 16.0;

/// How a pull request or an issue stands, on one line where it fits, then its `labels`. A fact that
/// leads to a tab goes there when pressed.
pub fn gh_facts(facts: Vec<GhFact>, labels: Vec<String>, on_tab: impl Fn(&'static str) + Copy + 'static) -> View {
    let row = |GhFact { glyph, tone, says, tab }: GhFact| {
        let quiet = tone == GitHubTone::Neutral;
        let spoken = says.clone();
        let line = view()
            .flex_row()
            .items_center()
            .gap_1()
            .child(gh_glyph(glyph, tone, 13.0))
            .child(label(move || says.clone(), Type::Meta).number_of_lines(1).tabular_nums())
            .text_color(if quiet { crate::ui::paint::MUTED_FG } else { crate::ui::paint::FOREGROUND });
        let Some(tab) = tab else { return line.into_element() };
        // The facts of a line are close to one another, so a finger's room is mostly above and below.
        let slop = if room::fingers() {
            let above = px((room::touch_target() - FACT) / 2.0);
            EdgeInsets { top: above, bottom: above, left: px(6.0), right: px(6.0) }
        } else {
            EdgeInsets::all(px(3.0))
        };
        nsh_base::button()
            .min_h(px(FACT))
            .justify_center()
            .rounded(crate::ui::paint::CORNER_SM)
            .hit_slop(slop)
            .focus_visible(focus_ring)
            .hover(|s| s.opacity(0.7))
            .active(|s| s.opacity(0.5))
            .accessibility_label(move || Some(spoken.clone()))
            .on_press(move || on_tab(tab))
            .child(line)
            .into_element()
    };
    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_x_3()
        .gap_y_1()
        .children(facts.into_iter().map(row).collect::<Vec<_>>())
        .children(labels.into_iter().map(gh_meta_pill).collect::<Vec<_>>())
}

/// What is not so sure about what is asked, on a wash above it.
pub fn gh_warning(says: SharedString) -> View {
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .px_2p5()
        .py_2()
        .rounded(crate::ui::paint::CORNER_MD)
        .bg(|| tokens::ink(Ink::AttentionWash))
        .text_color(|| tokens::ink(Ink::AttentionText))
        .child(view().flex_shrink_0().child(icon(Icon::Conflict, 14.0)))
        .child(label(move || says.clone(), Type::Meta).text_pretty().flex_1().min_w(px(0.0)))
}

/// What is being done, in place of the buttons that ask for it and as tall as they are.
pub fn gh_under_way(says: SharedString) -> View {
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .min_h(px(Size::Sm.height()))
        .accessible(true)
        .child(status::ring_with(|| tokens::ink(Ink::Live), 16.0))
        .child(
            label(move || says.clone(), Type::Step)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_color(crate::ui::paint::MUTED_FG),
        )
}

/// A field for a few lines of words. Escape in it is `on_escape`.
pub fn gh_words_field(
    name: fn() -> SharedString,
    value: impl Fn() -> String + Copy + 'static,
    on_change: impl Fn(String) + Copy + 'static,
    on_escape: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    gh_field(value, on_change, on_escape)
        .multiline(true)
        .auto_focus(is_desktop())
        .min_h(px(72.0))
        .max_h(px(180.0))
        .py_2p5()
        .placeholder(move || name().to_string())
        .label(name)
}

/// A field for one line under its `name`, which shows `unless` while nothing is typed. When
/// `disabled` holds, the field stays in place at the same height so toggling it never shifts the
/// surrounding footer.
pub fn gh_line_field(
    name: fn() -> SharedString,
    unless: impl Fn() -> SharedString + Copy + 'static,
    value: impl Fn() -> String + Copy + 'static,
    disabled: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(String) + Copy + 'static,
    on_escape: impl Fn() + Copy + 'static,
) -> View {
    let field = gh_field(value, on_change, on_escape)
        .h(px(room::control()))
        .placeholder(move || unless().to_string())
        .disabled(disabled)
        .disabled_style(|s| s.opacity(0.5))
        .label(name);
    view()
        .gap_1()
        .child(label(name, Type::Meta).text_color(crate::ui::paint::MUTED_FG).style_when(disabled, |s| s.opacity(0.5)))
        .child(field)
}

fn gh_field(
    value: impl Fn() -> String + Copy + 'static,
    on_change: impl Fn(String) + Copy + 'static,
    on_escape: impl Fn() + Copy + 'static,
) -> nsh_core::prelude::Input {
    input()
        .w_full()
        .px_3()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .focus(|s| s.border_color(crate::ui::paint::RING))
        .value(value)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .on_change(move |text: &str| on_change(text.to_owned()))
        .on_key_press(move |key: &str| {
            if key == "Escape" {
                on_escape();
            }
        })
        .text_size(|| px(if room::fingers() { 16.0 } else { 14.0 }))
}

/// One thing to do in a [`gh_more_menu`].
pub struct MoreItem {
    pub key: &'static str,
    pub says: SharedString,
    pub glyph: Icon,
}

/// The menu of what is less likely to be done, beside the [`Size::Sm`] buttons for what is likelier.
/// It takes no more height than they do, so a row with it is as tall as one without.
pub fn gh_more_menu(items: Vec<MoreItem>, on_pick: impl Fn(&str) + 'static) -> AnyElement {
    let name = || tr("app.github_detail.more");
    let listed: Vec<_> =
        items.into_iter().map(|item| MenuButtonItem::new(item.key, item.says).svg(item.glyph.bar_symbol())).collect();
    let row = Size::Sm.height();
    if !is_desktop() {
        // A finger's room reaches above and below the row without making it taller, as the `hit_slop` of
        // the buttons beside it does: what clips the row leaves at least that much around it.
        let side = room::touch_target();
        let trigger = view()
            .size(px(side))
            .items_center()
            .justify_center()
            .text_color(crate::ui::paint::MUTED_FG)
            .child(icon(Icon::More, 16.0));
        return system_menu(name, move || listed.clone(), on_pick, trigger)
            .my(px((row - side) / 2.0))
            .test_id("gh-more")
            .into_element();
    }
    let open = signal(false);
    let trigger = nsh_base::button()
        .size(px(row))
        .items_center()
        .justify_center()
        .rounded(crate::ui::paint::CORNER_MD)
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .style_when(move || open.get(), |s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .active(|s| s.bg(|| theme().muted.opacity(0.6)))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(name()))
        .test_id("gh-more")
        .child(icon(Icon::More, 16.0));
    anchored_menu(move || listed.clone(), open, on_pick, trigger).into_element()
}

const FOLDED: f32 = 160.0;
/// What more than that is worth folding away.
const FOLD_SPARES: f32 = 64.0;

/// `prose`, folded to its first lines while it is long, until `open`. `looks_long` is whether it
/// seems to be before it is laid out.
pub fn gh_folding(prose: View, looks_long: bool, open: Signal<bool>) -> View {
    let long = signal(looks_long);
    let folded = move || long.get() && !open.get();
    let fade = when(folded, || {
        view()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(px(48.0))
            .pointer_events(PointerEvents::None)
            .bg_linear_to_b()
            .gradient_from(|| tokens::ground().opacity(0.0))
            .gradient_to(tokens::ground)
    });
    let measured = view().flex_shrink_0().child(prose).on_layout(move |bounds: &Bounds<Points>| {
        let is_long = bounds.size.height.0 > FOLDED + FOLD_SPARES;
        if bounds.size.height.0 > 0.0 && long.get_untracked() != is_long {
            long.set(is_long);
        }
    });
    let body =
        view().relative().overflow_hidden().style_when(folded, |s| s.max_h(px(FOLDED))).child(measured).child(fade);
    let toggle = when(
        move || long.get(),
        move || {
            gh_section_toggle(
                move || open.get(),
                tr("app.github_detail.show_less"),
                tr("app.github_detail.show_more"),
                move || open.update(|open| *open = !*open),
            )
        },
    );
    view().gap_1().child(body).child(toggle)
}

/// What one row of the GitHub list says.
#[derive(Debug, Clone, PartialEq)]
pub struct GhRow {
    pub look: (Icon, GitHubTone),
    pub title: SharedString,
    /// Where it is and whose, under its title.
    pub of: SharedString,
    pub age: SharedString,
    /// The one thing said of it beside that, and in which colour.
    pub flag: Option<(SharedString, AdaptiveColor)>,
    /// Something is being done to it: a ring turns in place of its glyph.
    pub doing: bool,
    pub spoken: SharedString,
}

/// One pressable pull request or issue of the GitHub list, washed while `selected` (shown beside the
/// list) and then scrolled into sight; a `chevron` says it opens a page of its own (no room beside).
pub fn gh_item_row(
    row: Memo<GhRow>,
    selected: impl Fn() -> bool + Copy + 'static,
    chevron: bool,
    on_press: impl Fn() + Copy + 'static,
) -> View {
    let (min_h, pad) = if room::fingers() { (room::touch_target(), 11.0) } else { (40.0, 8.0) };
    let doing = computed(move || row.with(|row| row.doing));
    let look = computed(move || row.with(|row| row.look));
    let glyph = dynamic(move || {
        if doing.get() {
            return status::ring_with(|| tokens::ink(Ink::Live), 16.0).into_element();
        }
        let (glyph, tone) = look.get();
        gh_glyph(glyph, tone, 16.0).into_element()
    });
    let flag = move || row.with(|row| row.flag.clone());
    let flag = when(
        move || row.with(|row| row.flag.is_some()),
        move || {
            label(move || flag().map(|(says, _)| says).unwrap_or_default(), Type::Meta)
                .font_weight(STRONG)
                .number_of_lines(1)
                .flex_shrink_0()
                .text_color(move || flag().map_or_else(|| theme().muted_foreground, |(_, paint)| paint))
        },
    );
    let under = view()
        .flex_row()
        .items_center()
        .gap_2()
        .min_w(px(0.0))
        .text_color(crate::ui::paint::MUTED_FG)
        .child(
            label(move || row.with(|row| row.of.clone()), Type::Meta)
                .tabular_nums()
                .number_of_lines(1)
                .flex_1()
                .min_w(px(0.0)),
        )
        .child(flag)
        .child(
            label(move || row.with(|row| row.age.clone()), Type::Meta)
                .tabular_nums()
                .number_of_lines(1)
                .flex_shrink_0(),
        );
    let title = label(move || row.with(|row| row.title.clone()), Type::Step)
        .font_weight(STRONG)
        .number_of_lines(2)
        .text_pretty()
        .min_w(px(0.0));
    let chevron = chevron.then(|| {
        view()
            .flex_shrink_0()
            .self_center()
            .text_color(crate::ui::paint::MUTED_FG)
            .child(icon(Icon::ChevronRight, 14.0))
    });
    let at = element_ref();
    effect(move || {
        if selected() {
            at.reveal(RevealOptions::default().vertical(ScrollAlignment::Nearest).animated(false));
        }
    });
    let button = nsh_base::button()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(min_h))
        .overflow_hidden()
        .flex_row()
        .items_start()
        .gap_2p5()
        .px_2p5()
        .py(px(pad))
        .rounded(crate::ui::paint::CORNER_MD)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .selected(selected)
        // Under the pointer, the row picked still looks picked.
        .hover(move |s| {
            s.bg(move || if selected() { crate::ui::paint::SELECTION() } else { theme().muted.opacity(0.6) })
        })
        .style_when(selected, |s| s.bg(crate::ui::paint::SELECTION))
        .style_when(move || doing.get(), |s| s.opacity(0.72))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(row.with(|row| row.spoken.clone())))
        .on_press(on_press)
        .nav_focus_in_trap(1, 0, untracked(selected), move || {
            on_press();
            true
        })
        .child(view().flex_shrink_0().pt_0p5().child(glyph))
        .child(view().flex_1().min_w(px(0.0)).gap_0p5().child(title).child(under))
        .child(chevron);
    view().w_full().min_w(px(0.0)).element_ref(&at).child(button)
}

/// The heading of a group of the GitHub list, in the group's colour, and how many are in it.
pub fn gh_group_head(name: SharedString, paint: AdaptiveColor, count: impl Fn() -> usize + Copy + 'static) -> View {
    let spoken = name.clone();
    view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .pt_3()
        .pb_1()
        .accessible(true)
        .role(AccessibilityRole::Header)
        .label(move || SharedString::from(format!("{spoken}, {}", count())))
        .child(label(move || name.clone(), Type::Meta).font_weight(STRONG).text_color(move || paint))
        .child(
            label(move || SharedString::from(count().to_string()), Type::Meta)
                .tabular_nums()
                .text_color(crate::ui::paint::MUTED_FG),
        )
}

/// The heading of the group at the foot of the GitHub list that stays folded until it is asked for.
/// A ring turns beside it while what is in it comes.
pub fn gh_group_toggle(
    name: impl Fn() -> SharedString + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
    comes: impl Fn() -> bool + Copy + 'static,
    on_toggle: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let min_h = if room::fingers() { room::touch_target() } else { 32.0 };
    nsh_base::button()
        .w_full()
        .min_h(px(min_h))
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.text_color(crate::ui::paint::FOREGROUND))
        .active(|s| s.bg(|| theme().muted.opacity(0.6)))
        .focus_visible(focus_ring)
        .expanded(move || Some(open()))
        .accessibility_label(move || Some(name()))
        .on_press(on_toggle)
        .nav_focus_in_trap(1, 1, false, move || {
            on_toggle();
            true
        })
        .child(dynamic(move || icon(if open() { Icon::ChevronDown } else { Icon::ChevronRight }, 13.0).into_element()))
        .child(label(name, Type::Meta).font_weight(STRONG))
        .child(when(comes, || status::ring_with(|| theme().muted_foreground, 12.0)))
}

/// Returns `true` when `url` is a well-formed `https://` or `http://` external web URL safe to
/// hand to the OS URL opener (`open_url`). Rejects `file://`, `javascript:`, custom app schemes,
/// and control characters.
pub fn is_safe_http_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return false;
    }
    let rest = if trimmed.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://")) {
        &trimmed[8..]
    } else if trimmed.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://")) {
        &trimmed[7..]
    } else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty() && !host.chars().any(char::is_whitespace)
}

/// The head of a pull request or an issue shown beside the list: where it is and whose, what goes to
/// its neighbours there and to its page, its title, and how it stands.
pub fn gh_detail_head(of: SharedString, age: Option<LiveText>, title: SharedString, tools: View, facts: View) -> View {
    let age = age.map(|age| {
        label(move || SharedString::from(format!("\u{b7} {}", age())), Type::Meta)
            .tabular_nums()
            .flex_shrink_0()
            .number_of_lines(1)
    });
    let line = view()
        .flex_row()
        .items_center()
        .gap_1()
        .min_h(px(room::control()))
        .text_color(crate::ui::paint::MUTED_FG)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_row()
                .items_center()
                .gap_1()
                .child(label(move || of.clone(), Type::Meta).tabular_nums().number_of_lines(1).flex_shrink(1.0))
                .child(age),
        )
        .child(tools);
    let title = label(move || title.clone(), Type::Head)
        .font_weight(STRONG)
        .number_of_lines(3)
        .text_pretty()
        .role(AccessibilityRole::Header);
    let title = if room::fingers() { title.text_size(px(18.0)) } else { title };
    view().flex_shrink_0().child(
        view()
            .w_full()
            .max_w(px(GH_READING))
            .self_center()
            .gap_1p5()
            .px_5()
            .pt_2()
            .pb_2p5()
            .child(line)
            .child(title)
            .child(facts),
    )
}

/// One CI check row inside the PR detail view.
pub fn gh_check_row(
    glyph: Icon,
    name: String,
    state: String,
    tone: GitHubTone,
    url: String,
    active: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let has_url = is_safe_http_url(&url);
    let name_s = SharedString::from(name.clone());
    let state_s = SharedString::from(state.clone());
    let spoken = SharedString::from(format!("{name}: {state}"));
    let end = has_url
        .then(|| view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::External, 13.0)));
    nsh_base::button()
        .w_full()
        .disabled(move || !has_url)
        .flex_row()
        .items_center()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken.clone()))
        .on_press({
            let url = url.clone();
            move || {
                if is_safe_http_url(&url) {
                    drop(open_url(url.clone()));
                }
            }
        })
        .nav_focus_in_scope_when(
            2,
            20,
            false,
            move || has_url,
            move || {
                if is_safe_http_url(&url) {
                    drop(open_url(url.clone()));
                }
                true
            },
        )
        .child(gh_glyph_when(glyph, tone, 14.0, active))
        .child(label(move || name_s.clone(), Type::Step).number_of_lines(1).flex_1().min_w(px(0.0)))
        .child(label(move || state_s.clone(), Type::Meta).text_color(move || tone.fg()).flex_shrink_0())
        .child(end)
}

/// One tab in the pull request detail tab strip, and how many things are in it.
#[derive(Debug, Clone, PartialEq)]
pub struct GhDetailTab {
    pub key: &'static str,
    pub label: SharedString,
    pub count: usize,
}

/// Horizontal tab bar sitting directly below [`gh_detail_head`] for switching between pull request
/// sections (e.g. Conversation and Checks) without leaving the detail view.
pub fn gh_detail_tabs(
    items: Vec<GhDetailTab>,
    chosen: impl Fn() -> &'static str + Copy + 'static,
    on_choose: impl Fn(&'static str) + Copy + 'static,
) -> View {
    gh_detail_tabs_with_remote(items, chosen, on_choose, None)
}

pub fn gh_detail_tabs_in_stage(
    items: Vec<GhDetailTab>,
    chosen: impl Fn() -> &'static str + Copy + 'static,
    on_choose: impl Fn(&'static str) + Copy + 'static,
) -> View {
    gh_detail_tabs_with_remote(items, chosen, on_choose, Some((crate::keybindings::NavZone::Stage, 1)))
}

fn gh_detail_tabs_with_remote(
    items: Vec<GhDetailTab>,
    chosen: impl Fn() -> &'static str + Copy + 'static,
    on_choose: impl Fn(&'static str) + Copy + 'static,
    remote_row: Option<(crate::keybindings::NavZone, u8)>,
) -> View {
    let min_h = if room::fingers() { 36.0 } else { 28.0 };
    let reach = if room::fingers() { ((room::touch_target() - min_h) / 2.0).max(0.0) } else { 0.0 };
    let make = move |(idx, item): (usize, GhDetailTab)| {
        let GhDetailTab { key, label: name, count } = item;
        let on = move || chosen() == key;
        let spoken = if count > 0 { SharedString::from(format!("{name}, {count}")) } else { name.clone() };
        let count = (count > 0).then(|| {
            label(SharedString::from(count.to_string()), Type::Meta)
                .tabular_nums()
                .text_color(crate::ui::paint::MUTED_FG)
        });
        let tab_btn = tab()
            .flex_shrink_0()
            .selected(on)
            .on_press(move || on_choose(key))
            .min_h(px(min_h))
            .hit_slop(EdgeInsets { top: px(reach), right: px(0.0), bottom: px(reach), left: px(0.0) })
            .px_2p5()
            .flex_row()
            .items_center()
            .gap_1p5()
            .rounded(crate::ui::paint::CORNER_MD)
            .text_color(crate::ui::paint::MUTED_FG)
            .transition_colors()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.text_color(crate::ui::paint::FOREGROUND))
            .active(|s| s.bg(|| theme().muted.opacity(0.6)))
            .focus_visible(focus_ring)
            .style_when(on, |s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
            .accessibility_label(move || Some(spoken.clone()))
            .child(label(name, Type::Step).number_of_lines(1).style_when(on, |s| s.font_weight(STRONG)))
            .child(count);
        match remote_row {
            Some((zone, row)) => tab_btn.nav_focus_scoped(zone, row, idx as u16, false, move || {
                on_choose(key);
                true
            }),
            None => tab_btn.nav_focus_in_scope(1, idx as u16, false, move || {
                on_choose(key);
                true
            }),
        }
    };
    let strip = tabs()
        .orientation(Some(Axis::Horizontal))
        .accessibility_label(tr("app.ui_github.pull_request_sections"))
        .min_w(relative(1.0))
        .flex_row()
        .items_center()
        .gap_1()
        .px(px(10.0))
        .pb_2()
        .child(items.into_iter().enumerate().map(make).collect::<Vec<_>>());
    view()
        .flex_shrink_0()
        .border_b_1()
        .border_color(|| theme().border.opacity(0.6))
        .child(view().w_full().max_w(px(GH_READING)).self_center().child(scroll().horizontal().child(strip)))
}

/// Reactive text closure used to update relative timestamps without rebuilding surrounding cards.
pub type LiveText = Box<dyn Fn() -> SharedString>;

/// One comment entry inside a [`gh_review_thread_card`]: `(author, optional live age, rendered body)`.
pub type ReviewThreadEntry = (String, Option<LiveText>, View);

/// One conversation comment card inside a pull request or issue detail view, holding a rendered
/// Markdown body.
pub fn gh_comment_card(author: String, age: Option<LiveText>, body: View) -> View {
    let who =
        SharedString::from(if author.is_empty() { tr_string("app.ui_github.comment") } else { format!("@{author}") });
    let when_label =
        age.map(|age| label(age, Type::Micro).tabular_nums().text_color(crate::ui::paint::MUTED_FG).flex_shrink_0());
    view()
        .w_full()
        .overflow_hidden()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(|| theme().muted.opacity(0.35))
                .text_color(crate::ui::paint::MUTED_FG)
                .child(icon(Icon::Comment, 13.0))
                .child(
                    label(move || who.clone(), Type::Meta)
                        .font_weight(STRONG)
                        .text_color(crate::ui::paint::FOREGROUND)
                        .number_of_lines(1)
                        .flex_1()
                        .min_w(px(0.0)),
                )
                .child(when_label),
        )
        .child(view().px_3().py_2p5().child(body))
}

/// One inline review thread card inside a pull request detail view, showing its file location,
/// optional resolved pill, and every comment in the thread rendered as Markdown.
pub fn gh_review_thread_card(path: String, line: Option<u32>, resolved: bool, entries: Vec<ReviewThreadEntry>) -> View {
    let where_text = match line {
        Some(l) if !path.is_empty() => format!("{path}:{l}"),
        _ if !path.is_empty() => path,
        _ => tr_string("app.ui_github.review_thread"),
    };
    let file_icon = Icon::of_file(&where_text);
    let where_s = SharedString::from(where_text);
    let resolved_pill = resolved.then(|| gh_meta_pill(tr("app.ui_github.resolved")));
    let body_rows: Vec<View> = entries
        .into_iter()
        .enumerate()
        .map(|(idx, (author, age, body))| {
            let who = SharedString::from(if author.is_empty() {
                tr_string("app.ui_github.reviewer")
            } else {
                format!("@{author}")
            });
            let when_label = age.map(|age| {
                label(age, Type::Micro).tabular_nums().text_color(crate::ui::paint::MUTED_FG).flex_shrink_0()
            });
            let row = view()
                .px_3()
                .py_2p5()
                .gap_1p5()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .child(
                            label(move || who.clone(), Type::Meta)
                                .font_weight(STRONG)
                                .number_of_lines(1)
                                .flex_1()
                                .min_w(px(0.0)),
                        )
                        .child(when_label),
                )
                .child(body);
            if idx > 0 { row.border_t_1().border_color(crate::ui::paint::BORDER) } else { row }
        })
        .collect();
    view()
        .w_full()
        .overflow_hidden()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(|| theme().muted.opacity(0.35))
                .text_color(crate::ui::paint::MUTED_FG)
                .child(icon(file_icon, 13.0))
                .child(mono(move || where_s.clone(), Type::Meta).number_of_lines(1).flex_1().min_w(px(0.0)))
                .child(resolved_pill),
        )
        .children(body_rows)
}

/// Inline state for a failing check's expandable failure log drawer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GhCheckLogState {
    Idle,
    Loading,
    Loaded(SharedString),
    Error(SharedString),
}

/// Expandable failing CI check row inside the PR Checks tab: clicking the row toggles the inline
/// failure log drawer, while a separate external-link button opens the run on GitHub.
pub fn gh_check_log_row(
    name: String,
    state: String,
    url: String,
    expanded: impl Fn() -> bool + Copy + 'static,
    log_state: impl Fn() -> GhCheckLogState + Copy + 'static,
    on_toggle: impl Fn() + Copy + 'static,
    on_retry: impl Fn() + Copy + 'static,
) -> View {
    let name_s = SharedString::from(name.clone());
    let state_s = SharedString::from(state.clone());
    let spoken = {
        let name = name.clone();
        let state = state.clone();
        move || {
            let verb =
                if expanded() { tr("app.ui_github.hide_failure_logs") } else { tr("app.ui_github.view_failure_logs") };
            SharedString::from(format!("{name}: {state}. {verb}"))
        }
    };
    let external = is_safe_http_url(&url).then(|| {
        let url_nav = url.clone();
        small_icon_button(Icon::External, || tr("app.ui_github.open_check_on_github"))
            .on_press(move || {
                if is_safe_http_url(&url) {
                    drop(open_url(url.clone()));
                }
            })
            .nav_focus_in_scope(2, 21, false, move || {
                if is_safe_http_url(&url_nav) {
                    drop(open_url(url_nav.clone()));
                }
                true
            })
    });
    let min_h = if room::fingers() { room::touch_target() } else { 32.0 };
    let trigger = nsh_base::button()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(min_h))
        .flex_row()
        .items_center()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .on_press(on_toggle)
        .nav_focus_in_scope(2, 20, false, move || {
            on_toggle();
            true
        })
        .child(view().flex_shrink_0().text_color(|| GitHubTone::Danger.fg()).child(icon(Icon::Conflict, 14.0)))
        .child(label(move || name_s.clone(), Type::Step).number_of_lines(1).flex_1().min_w(px(0.0)))
        .child(label(move || state_s.clone(), Type::Meta).text_color(|| GitHubTone::Danger.fg()).flex_shrink_0())
        .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(dynamic(move || {
            icon(if expanded() { Icon::ChevronDown } else { Icon::ChevronRight }, 14.0).into_element()
        })));
    let head = view().flex_row().items_center().gap_1().child(trigger).child(external);
    let drawer = when(expanded, move || {
        let body = dynamic(move || match log_state() {
            GhCheckLogState::Idle | GhCheckLogState::Loading => view()
                .px_3()
                .py_3()
                .child(
                    label(Tr("app.ui_github.loading_failure_logs"), Type::Meta).text_color(crate::ui::paint::MUTED_FG),
                )
                .into_element(),
            GhCheckLogState::Loaded(text) => {
                let copied = signal(false);
                let log = stored(text.clone());
                let copy = move || {
                    drop(set_clipboard_text(log.get().to_string()));
                    copied.set(true);
                    set_timeout(COPIED_FOR, move || copied.set(false));
                };
                let copy_label = move || if copied.get() { tr("common.copied") } else { tr("app.ui_github.copy_log") };
                let bar = view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        label(Tr("app.ui_github.failure_log"), Type::Micro)
                            .font_weight(STRONG)
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
                    .child(
                        small_icon_button_of(move || if copied.get() { Icon::Check } else { Icon::Copy }, copy_label)
                            .on_press(copy)
                            .nav_focus_in_scope(2, 25, false, move || {
                                copy();
                                true
                            }),
                    );
                view().p_2p5().gap_1p5().child(bar).child(printout(move || text.clone())).into_element()
            }
            GhCheckLogState::Error(why) => view()
                .p_3()
                .gap_2()
                .child(label(move || why.clone(), Type::Meta).text_pretty().text_color(crate::ui::paint::MUTED_FG))
                .child(
                    button(Variant::Default, Size::Sm, Tr("common.retry"))
                        .self_start()
                        .on_press(on_retry)
                        .nav_focus_in_scope(2, 25, false, move || {
                            on_retry();
                            true
                        }),
                )
                .into_element(),
        });
        view()
            .mt_1()
            .overflow_hidden()
            .rounded(crate::ui::paint::CORNER_MD)
            .border_1()
            .border_color(crate::ui::paint::BORDER)
            .bg(crate::ui::paint::CARD)
            .child(body)
    });
    view().w_full().child(head).child(drawer)
}

const GH_DIFF_LINE_HEIGHT: f32 = 20.0;
const GH_DIFF_MAX_HEIGHT: f32 = 520.0;

fn normalize_file_patch(path: &str, patch: String) -> String {
    if !patch.is_empty() && !patch.starts_with("diff --git ") && patch.starts_with("--- ") {
        format!("diff --git a/{path} b/{path}\n{patch}")
    } else {
        patch
    }
}

fn estimate_diff_height(patch: &str) -> f32 {
    let rows = patch
        .lines()
        .filter(|line| !line.starts_with("diff --git ") && !line.starts_with("--- ") && !line.starts_with("+++ "))
        .count()
        .max(1);
    (rows as f32 * GH_DIFF_LINE_HEIGHT).clamp(GH_DIFF_LINE_HEIGHT, GH_DIFF_MAX_HEIGHT)
}

/// Expandable changed-file card inside the PR Files tab: shows file status, path, diff stats,
/// inline diff via `diff_view`, and any review threads anchored to that file.
#[allow(clippy::too_many_arguments)]
pub fn gh_file_diff_card(
    path: String,
    status: String,
    additions: u32,
    deletions: u32,
    patch: String,
    thread_count: usize,
    decorations: Vec<DiffDecoration>,
    expanded: impl Fn() -> bool + Copy + 'static,
    on_toggle: impl Fn() + Copy + 'static,
    threads: impl Fn() -> Vec<View> + Copy + 'static,
) -> View {
    let (letter, tone) = match status.as_str() {
        "added" => ("A", GitHubTone::Success),
        "removed" => ("D", GitHubTone::Danger),
        "renamed" => ("R", GitHubTone::Accent),
        _ => ("M", GitHubTone::Warning),
    };
    let path_s = SharedString::from(path.clone());
    let spoken = {
        let path = path.clone();
        move || {
            let verb = if expanded() { tr("app.ui_github.collapse_diff") } else { tr("app.ui_github.expand_diff") };
            SharedString::from(format!("{path}, +{additions} -{deletions}. {verb}"))
        }
    };
    let add_label = (additions > 0).then(|| {
        let s = SharedString::from(format!("+{additions}"));
        label(move || s.clone(), Type::Micro)
            .tabular_nums()
            .font_weight(STRONG)
            .text_color(|| GitHubTone::Success.fg())
            .flex_shrink_0()
    });
    let del_label = (deletions > 0).then(|| {
        let s = SharedString::from(format!("-{deletions}"));
        label(move || s.clone(), Type::Micro)
            .tabular_nums()
            .font_weight(STRONG)
            .text_color(|| GitHubTone::Danger.fg())
            .flex_shrink_0()
    });
    let comment_pill = (thread_count > 0).then(|| {
        let noun = if thread_count == 1 { "comment" } else { "comments" };
        gh_meta_pill(format!("{thread_count} {noun}"))
    });
    let min_h = if room::fingers() { room::touch_target() } else { 36.0 };
    let head = nsh_base::button()
        .w_full()
        .min_h(px(min_h))
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .bg(|| theme().muted.opacity(0.35))
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted.opacity(0.65)))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .on_press(on_toggle)
        .nav_focus_in_scope(2, 30, false, move || {
            on_toggle();
            true
        })
        .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(dynamic(move || {
            icon(if expanded() { Icon::ChevronDown } else { Icon::ChevronRight }, 14.0).into_element()
        })))
        .child(mono(letter, Type::Meta).font_weight(STRONG).text_color(move || tone.fg()).flex_shrink_0())
        .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::of_file(&path), 14.0)))
        .child(mono(move || path_s.clone(), Type::Meta).number_of_lines(1).flex_1().min_w(px(0.0)))
        .child(comment_pill)
        .child(add_label)
        .child(del_label);

    let patch_stored = stored(SharedString::from(normalize_file_patch(&path, patch)));
    let decorations_stored = stored(decorations);
    let body = when(expanded, move || {
        let diff_part: AnyElement = if patch_stored.with(|p| p.is_empty()) {
            view()
                .px_3()
                .py_3()
                .child(
                    label(Tr("app.ui_github.diff_not_available_binary_or_large_file"), Type::Meta)
                        .text_color(crate::ui::paint::MUTED_FG),
                )
                .into_element()
        } else {
            let initial = patch_stored.with(|p| estimate_diff_height(p));
            let height = signal(initial);
            diff_view()
                .w_full()
                .h(move || px(height.get()))
                .test_id("gh-file-diff")
                .patch(move || Some(patch_stored.get()))
                .decorations(move || decorations_stored.get())
                .layout(DiffLayout::Unified)
                .soft_wrap(true)
                .on_scroll(move |event: &DiffViewEvent| {
                    if let DiffViewEvent::Scroll(_, content, _) = event
                        && content.height.0 > 0.0
                    {
                        let target = content.height.0.clamp(GH_DIFF_LINE_HEIGHT, GH_DIFF_MAX_HEIGHT);
                        if (height.get_untracked() - target).abs() > 0.5 {
                            height.set(target);
                        }
                    }
                })
                .into_element()
        };
        let thread_views = threads();
        let threads_part = (!thread_views.is_empty())
            .then(|| view().border_t_1().border_color(crate::ui::paint::BORDER).p_3().gap_2().children(thread_views));
        view().border_t_1().border_color(crate::ui::paint::BORDER).child(diff_part).child(threads_part)
    });

    view()
        .w_full()
        .overflow_hidden()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .child(head)
        .child(body)
}

/// Quick comment composer for posting a Markdown comment on a pull request or issue.
pub fn gh_comment_composer(
    value: impl Fn() -> String + Copy + 'static,
    posting: impl Fn() -> bool + Copy + 'static,
    disabled: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(String) + Copy + 'static,
    on_submit: impl Fn() + Copy + 'static,
) -> View {
    let can_send = move || !disabled() && !posting() && !value().trim().is_empty();
    let says = move || tr(if posting() { "app.github_view.posting" } else { "app.ui_github.comment" });
    let field = input()
        .multiline(true)
        .w_full()
        .min_h(px(72.0))
        .max_h(px(180.0))
        .px_3()
        .py_2p5()
        .value(value)
        .readonly(posting)
        .placeholder(tr_string("app.ui_github.leave_a_comment"))
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(Tr("app.ui_github.leave_a_comment_2"))
        .on_change(move |text: &str| on_change(text.to_owned()))
        .text_size(|| px(if room::fingers() { 16.0 } else { 14.0 }));
    let bar = view()
        .flex_row()
        .items_center()
        .justify_end()
        .gap_2()
        .px_3()
        .py_2()
        .border_t_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(|| theme().muted.opacity(0.25))
        .child(
            button(Variant::Primary, Size::Sm, says)
                .disabled(move || !can_send())
                .on_press(move || {
                    if can_send() {
                        on_submit();
                    }
                })
                .nav_focus_in_scope_when(2, 40, false, can_send, move || {
                    if can_send() {
                        on_submit();
                        true
                    } else {
                        false
                    }
                }),
        );
    view()
        .w_full()
        .overflow_hidden()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_within(|s| s.border_color(crate::ui::paint::RING))
        .child(field)
        .child(bar)
}

/// Subtle disclosure toggle button for collapsing secondary sections (e.g. resolved review threads).
pub fn gh_section_toggle(
    open: impl Fn() -> bool + Copy + 'static,
    label_open: SharedString,
    label_closed: SharedString,
    on_toggle: impl Fn() + 'static,
) -> impl IntoElement {
    let min_h = if room::fingers() { room::touch_target() } else { 32.0 };
    let text = {
        let label_open = label_open.clone();
        let label_closed = label_closed.clone();
        move || if open() { label_open.clone() } else { label_closed.clone() }
    };
    let spoken = text.clone();
    let on_toggle = Rc::new(on_toggle);
    let on_toggle_nav = Rc::clone(&on_toggle);
    nsh_base::button()
        .self_start()
        .min_h(px(min_h))
        .flex_row()
        .items_center()
        .gap_1p5()
        // Its words line up with those above and below it, not with its edge.
        .ml(px(-8.0))
        .px_2()
        .rounded(crate::ui::paint::CORNER_SM)
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .on_press(move || on_toggle())
        .nav_focus_in_scope(2, 35, false, move || {
            on_toggle_nav();
            true
        })
        .child(dynamic(move || icon(if open() { Icon::ChevronDown } else { Icon::ChevronRight }, 14.0).into_element()))
        .child(label(text, Type::Meta).font_weight(STRONG))
}

/// Styled search input for the GitHub browser. Escape clears it, then leaves it.
pub fn gh_search_input(
    at: ElementRef,
    value: impl Fn() -> String + Copy + 'static,
    placeholder: String,
    on_change: impl Fn(String) + 'static,
    on_submit: impl Fn() + 'static,
    on_clear: impl Fn() + Copy + 'static,
) -> View {
    let clear = when(
        move || !value().is_empty(),
        move || {
            small_icon_button_sized(Icon::Close, room::control() - 6.0, || tr("app.ui_github.clear_filter"))
                .on_press(on_clear)
                .nav_focus_in_scope(0, 50, false, move || {
                    on_clear();
                    true
                })
        },
    );
    view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap_1p5()
        .h(px(room::control()))
        .pl_2p5()
        .pr_0p5()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_within(|s| s.border_color(crate::ui::paint::RING))
        .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Search, 14.0)))
        .child(
            input()
                .element_ref(&at)
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .value(value)
                .placeholder(placeholder.clone())
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .label(placeholder.clone())
                .return_key_type(ReturnKeyType::Search)
                .auto_correct(false)
                .on_change(move |text: &str| on_change(text.to_owned()))
                .on_submit(move |_: &str| on_submit())
                .on_key_press(move |key: &str| {
                    if key == "Escape" {
                        if untracked(value).is_empty() {
                            at.blur();
                        } else {
                            on_clear();
                        }
                    }
                })
                .text_size(px(if room::fingers() { 16.0 } else { 14.0 })),
        )
        .child(clear)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn FootRowsBench() -> impl IntoElement {
        let step = || button(Variant::Default, Size::Sm, "Work on PR");
        let more = || {
            let item = MoreItem { key: "merge", says: "Merge now".into(), glyph: Icon::Merged };
            gh_more_menu(vec![item], |_| {})
        };
        let row = || view().flex_row().flex_wrap().items_center().gap_2();
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .child(row().test_id("steps").child(step()))
                .child(row().test_id("steps-and-more").child(step()).child(more()))
                .child(gh_under_way("Saving".into()).test_id("under-way"))
        })
    }

    #[test]
    fn what_a_foot_shows_in_place_of_its_steps_is_as_tall_as_they_are() {
        for os in [Os::Ios, Os::Android, Os::MacOs] {
            let mut config = EngineConfig::new(Root::of::<FootRowsBench>());
            config.environment.os = os;
            let mut app = Headless::start(config).unwrap();
            app.wait_for("text:Saving").unwrap();
            let height = |id: &str| app.screen().layout(id).unwrap().expect(id).bounds.size.height.0;
            let steps = height("id:steps");
            assert_eq!(height("id:steps-and-more"), steps, "{os:?}: the menu of the rest makes the row taller");
            assert_eq!(height("id:under-way"), steps, "{os:?}: what is under way is not as tall as the steps");
            if os != Os::MacOs {
                let finger = if os == Os::Android { 48.0 } else { 44.0 };
                assert_eq!(height("id:gh-more"), finger, "{os:?}: the menu of the rest is too small for a finger");
            }
        }
    }

    const STEPS: f32 = 32.0;
    const ASKS: f32 = 140.0;
    /// The hairline over a foot, and the room above and below what it shows.
    const AROUND: f32 = 1.0 + 24.0;

    #[component]
    fn FootBench() -> impl IntoElement {
        let asks = signal(false);
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let content = dynamic(move || view().h(px(if asks.get() { ASKS } else { STEPS })));
            let foot = gh_detail_foot(move || asks.with(|_| ()), content);
            view()
                .w(px(390.0))
                .h(px(600.0))
                .child(button(Variant::Default, Size::Sm, "Ask").on_press(move || asks.set(true)))
                .child(view().flex_1().min_h(px(0.0)))
                .child(foot)
        })
    }

    /// Whether the foot glides to the height of what it asks.
    fn foot_glides(reduce_motion: bool) -> bool {
        use nsh_core::MountItem;

        let mut config = EngineConfig::new(Root::of::<FootBench>());
        config.environment.os = Os::Ios;
        config.environment.reduce_motion = reduce_motion;
        let mut app = Headless::start(config).unwrap();
        app.wait_for("text:Ask").unwrap();
        let (sent, frames) = std::sync::mpsc::channel();
        app.observe(move |_, batch| {
            let mut glides = false;
            for item in &batch.items {
                match item {
                    MountItem::LayoutAnimation(animation) => glides = animation.update.is_some(),
                    MountItem::Frame { frame, .. } if frame.size.height.0 == ASKS + AROUND => {
                        let _ = sent.send(glides);
                    }
                    _ => {}
                }
            }
        });
        app.press("text:Ask").unwrap();
        app.settle();
        frames.try_recv().expect("the foot came to the height of what it asks")
    }

    #[test]
    fn a_foot_glides_to_the_height_of_what_it_shows_next_unless_motion_is_reduced() {
        assert!(foot_glides(false), "it jumps to the height of what it asks");
        assert!(!foot_glides(true), "it moves though motion is reduced");
    }

    #[component]
    fn SessionRowBench() -> impl IntoElement {
        let opened = signal(SharedString::default());
        let content = move || {
            view()
                .child(gh_session_row(
                    "Fix the tide".into(),
                    Some(("Working".into(), tokens::ink(Ink::Live))),
                    true,
                    0,
                    move || {
                        opened.set("opened".into());
                    },
                ))
                .child(label(move || opened.get(), Type::Meta).test_id("opened"))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn session_row_announces_what_it_opens_and_how_it_stands() {
        let mut config = EngineConfig::new(Root::of::<SessionRowBench>());
        config.environment.os = Os::MacOs;
        let mut app = Headless::start(config).unwrap();
        app.wait_for("label:Open session Fix the tide, Working").unwrap();
        app.press("label:Open session Fix the tide, Working").unwrap();
        app.wait_for("text:/^opened$/").unwrap();
    }

    #[component]
    fn DetailTabsBench() -> impl IntoElement {
        let tab = signal("conversation");
        let resolved_open = signal(false);
        let content = move || {
            view()
                .child(gh_detail_tabs(
                    vec![
                        GhDetailTab { key: "conversation", label: "Conversation".into(), count: 0 },
                        GhDetailTab { key: "checks", label: "Checks".into(), count: 3 },
                    ],
                    move || tab.get(),
                    move |k| tab.set(k),
                ))
                .child(label(move || SharedString::from(format!("tab:{}", tab.get())), Type::Meta))
                .child(gh_section_toggle(
                    move || resolved_open.get(),
                    "Hide 2 resolved threads".into(),
                    "Show 2 resolved threads".into(),
                    move || resolved_open.update(|o| *o = !*o),
                ))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn detail_tabs_and_section_toggle_announce_and_switch() {
        let mut config = EngineConfig::new(Root::of::<DetailTabsBench>());
        config.environment.os = Os::MacOs;
        let mut app = Headless::start(config).unwrap();
        app.wait_for("text:/^tab:conversation$/").unwrap();
        app.press("label:Checks, 3").unwrap();
        app.wait_for("text:/^tab:checks$/").unwrap();
        app.press("label:Show 2 resolved threads").unwrap();
        app.wait_for("label:Hide 2 resolved threads").unwrap();
    }

    #[component]
    fn CheckLogAndCommentBench() -> impl IntoElement {
        let expanded = signal(false);
        let state = signal(GhCheckLogState::Idle);
        let draft = signal("LGTM!".to_owned());
        let posted = signal(SharedString::default());
        let content = move || {
            view()
                .child(gh_check_log_row(
                    "cargo test".into(),
                    "Failed".into(),
                    "https://github.com/ada/icebow/actions/runs/42/job/1".into(),
                    move || expanded.get(),
                    move || state.get(),
                    move || {
                        expanded.update(|o| *o = !*o);
                        if expanded.get_untracked() {
                            state.set(GhCheckLogState::Loaded("assertion failed at line 10".into()));
                        }
                    },
                    || {},
                ))
                .child(gh_comment_composer(
                    move || draft.get(),
                    || false,
                    || false,
                    move |t| draft.set(t),
                    move || posted.set(SharedString::from(format!("posted:{}", draft.get_untracked()))),
                ))
                .child(label(move || posted.get(), Type::Meta))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn failing_check_expands_inline_log_and_comment_composer_submits() {
        let mut config = EngineConfig::new(Root::of::<CheckLogAndCommentBench>());
        config.environment.os = Os::MacOs;
        let mut app = Headless::start(config).unwrap();
        app.wait_for("label:cargo test: Failed. View failure logs").unwrap();
        app.press("label:cargo test: Failed. View failure logs").unwrap();
        app.wait_for("text:/assertion failed at line 10/").unwrap();
        app.press("text:/^Comment$/").unwrap();
        app.wait_for("text:/^posted:LGTM!$/").unwrap();
    }

    #[component]
    fn FileDiffCardBench() -> impl IntoElement {
        let expanded = signal(false);
        let content = move || {
            gh_file_diff_card(
                "src/lib.rs".into(),
                "modified".into(),
                3,
                1,
                String::new(),
                1,
                Vec::new(),
                move || expanded.get(),
                move || expanded.update(|o| *o = !*o),
                || vec![view().child(label("inline thread note", Type::Meta))],
            )
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn file_diff_card_toggles_open_and_reveals_body() {
        let mut config = EngineConfig::new(Root::of::<FileDiffCardBench>());
        config.environment.os = Os::MacOs;
        let mut app = Headless::start(config).unwrap();
        app.wait_for("label:src/lib.rs, +3 -1. Expand diff").unwrap();
        app.press("label:src/lib.rs, +3 -1. Expand diff").unwrap();
        app.wait_for("label:src/lib.rs, +3 -1. Collapse diff").unwrap();
        app.wait_for("text:/Diff not available/").unwrap();
    }

    #[component]
    fn FileDiffPatchBench() -> impl IntoElement {
        let expanded = signal(false);
        let patch = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,3 +1,4 @@\n fn a() {}\n-let old = 1;\n+let new = 2;\n+let extra = 3;\n fn b() {}".to_owned();
        let content = move || {
            view().w_full().child(gh_file_diff_card(
                "src/lib.rs".into(),
                "modified".into(),
                2,
                1,
                patch.clone(),
                0,
                Vec::new(),
                move || expanded.get(),
                move || expanded.update(|o| *o = !*o),
                Vec::new,
            ))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn file_diff_card_expands_non_empty_patch_with_visible_height() {
        let mut config = EngineConfig::new(Root::of::<FileDiffPatchBench>());
        config.environment.os = Os::MacOs;
        let mut app = Headless::start(config).unwrap();
        app.wait_for("label:src/lib.rs, +2 -1. Expand diff").unwrap();
        app.press("label:src/lib.rs, +2 -1. Expand diff").unwrap();
        app.wait_for("id:gh-file-diff").unwrap();
        let bounds = app.screen().layout("id:gh-file-diff").unwrap().expect("diff_view laid out").bounds;
        assert!(bounds.size.height.0 >= 40.0, "expanded diff_view should have non-zero height: {:?}", bounds);
    }

    #[test]
    fn gh_search_input_clear_button_stays_concentrically_inside_border_on_mobile() {
        #[component]
        fn MobileSearchBench() -> impl IntoElement {
            let query = signal("pr".to_owned());
            view().w_full().p_4().child(
                gh_search_input(
                    element_ref(),
                    move || query.get(),
                    "Filter pull requests".into(),
                    move |next| query.set(next),
                    || {},
                    move || query.set(String::new()),
                )
                .test_id("gh-search-box"),
            )
        }

        for (os, width) in [(Os::Ios, 390.0_f32), (Os::Android, 360.0_f32)] {
            let mut config = EngineConfig::new(Root::of::<MobileSearchBench>());
            config.environment.os = os;
            config.viewport = nsh_core::Size::new(Points(width), Points(800.0));
            let mut app = Headless::start(config).unwrap();
            app.wait_for("id:gh-search-box").unwrap();
            app.wait_for("label:Clear filter").unwrap();

            let frame = app.screen().layout("id:gh-search-box").unwrap().unwrap().bounds;
            let clear = app.screen().layout("label:Clear filter").unwrap().unwrap().bounds;
            let top_inset = clear.origin.y.0 - frame.origin.y.0;
            let bottom_inset = (frame.origin.y.0 + frame.size.height.0) - (clear.origin.y.0 + clear.size.height.0);
            let right_inset = (frame.origin.x.0 + frame.size.width.0) - (clear.origin.x.0 + clear.size.width.0);
            assert!(
                (top_inset - 3.0).abs() < 0.5 && (bottom_inset - 3.0).abs() < 0.5 && (right_inset - 3.0).abs() < 0.5,
                "os={os:?}: clear ({clear:?}) must sit 3pt inside outer border (1pt border + 2pt pad) of frame ({frame:?}); got T={top_inset}, B={bottom_inset}, R={right_inset}"
            );
        }
    }
}
