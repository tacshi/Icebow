//! Styled NSH `ui` primitives for GitHub pull requests, issues, checks, review threads, and search.

use crate::i18n::{Tr, tr, tr_args, tr_string};
use std::rc::Rc;

use nsh_base::{ButtonElement, DiffDecoration, DiffLayout, DiffViewEvent, diff_view, input, tab, tabs, theme};
use nsh_core::{color::rgb, element::IntoChild, geometry::Axis, prelude::*};

use super::{
    button::{NavFocusable, Size, Variant, button, focus_ring, small_icon_button, small_icon_button_sized},
    icons::{Icon, icon},
    motion, status,
    text::{STRONG, Type, label, mono, printout},
    tokens::{self, Ink},
};

/// Maximum reading column width for GitHub detail header, body, and footer.
pub const GH_READING: f32 = 720.0;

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

    /// Its wash, behind words in its colour.
    pub(super) fn bg(self) -> AdaptiveColor {
        match self {
            GitHubTone::Neutral => theme().muted,
            tone => tone.fg().opacity(0.14),
        }
    }

    /// Its colour under white words, as GitHub's state labels have it.
    fn solid(self) -> AdaptiveColor {
        match self {
            GitHubTone::Neutral => github(0x59636E, 0x656C76),
            GitHubTone::Success => github(0x1F883D, 0x238636),
            GitHubTone::Danger => github(0xCF222E, 0xDA3633),
            GitHubTone::Warning => github(0x9A6700, 0x9E6A03),
            GitHubTone::Accent => github(0x0969DA, 0x1F6FEB),
            GitHubTone::Done => github(0x8250DF, 0x8957E5),
        }
    }
}

fn white() -> AdaptiveColor {
    github(0xFFFFFF, 0xFFFFFF)
}

/// What a pull request or an issue is, as GitHub labels it at its top: its glyph and state in
/// white on the state's colour.
pub fn gh_state(glyph: Icon, text: impl Into<SharedString>, tone: GitHubTone) -> View {
    let text: SharedString = text.into();
    let spoken = text.clone();
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .px_2p5()
        .py_1()
        .rounded_full()
        .bg(move || tone.solid())
        .text_color(white)
        .accessible(true)
        .label(move || spoken.clone())
        .child(icon(glyph, 14.0))
        .child(label(move || text.clone(), Type::Step).font_weight(STRONG))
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

/// Single-line merge confirmation summary sharing the exact leading spine and height of a
/// single-line [`gh_status`]: merge glyph, dynamic action + target branch, and the pinned head
/// commit SHA in monospace.
pub fn gh_merge_summary(says: impl Fn() -> SharedString + Copy + 'static, short_sha: SharedString) -> View {
    let spoken = {
        let sha = short_sha.clone();
        move || tr_args("app.ui_github.what_at_commit_sha_refuses_if_a_newer_co", &[("what", &says()), ("sha", &sha)])
    };
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .min_h(px(20.0))
        .accessible(true)
        .label(spoken)
        .child(view().flex_shrink_0().text_color(|| GitHubTone::Success.fg()).child(icon(Icon::Merged, 16.0)))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_row()
                .items_baseline()
                .gap_1p5()
                .child(label(says, Type::Step).font_weight(STRONG).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
                .child(label("\u{b7}", Type::Meta).flex_shrink_0().text_color(crate::ui::paint::MUTED_FG))
                .child(
                    mono(move || short_sha.clone(), Type::Meta)
                        .tabular_nums()
                        .number_of_lines(1)
                        .flex_shrink_0()
                        .text_color(crate::ui::paint::MUTED_FG),
                ),
        )
}

/// Bottom action footer shared by pull request and issue detail views: one full-width hairline
/// over the reading column so states swap in place without shifting height or nesting cards.
pub fn gh_detail_foot<M>(content: impl IntoChild<M>) -> View {
    view()
        .flex_shrink_0()
        .border_t_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::BACKGROUND)
        .test_id("gh-detail-foot")
        .child(view().w_full().max_w(px(GH_READING)).self_center().px_5().py_3().child(content))
}

/// Compact badge pairing a glyph and readable label (never color-only).
pub fn gh_badge(glyph: Icon, text: impl Into<SharedString>, tone: GitHubTone) -> View {
    let text: SharedString = text.into();
    let spoken = text.clone();
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .px_2()
        .py_0p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(move || tone.bg())
        .text_color(move || tone.fg())
        .accessible(true)
        .label(move || spoken.clone())
        .child(gh_glyph(glyph, tone, 12.0))
        .child(label(move || text.clone(), Type::Meta).font_weight(STRONG))
}

/// Subtle metadata pill (linked session id, Fork, Draft, label).
pub fn gh_meta_pill(text: impl Into<SharedString>) -> View {
    let text: SharedString = text.into();
    view()
        .flex_shrink_0()
        .px_1p5()
        .py_0p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::MUTED)
        .text_color(crate::ui::paint::MUTED_FG)
        .child(label(move || text.clone(), Type::Meta))
}

/// Inline button text for opening a session linked to a pull request or issue.
pub fn gh_session_link(id: impl Into<SharedString>) -> ButtonElement {
    let id: SharedString = id.into();
    let spoken = tr_args("app.ui_github.open_session_id", &[("id", &id)]);
    let reach = if is_desktop() { 0.0 } else { 12.0 };
    nsh_base::button()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .px_0p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .hit_slop(EdgeInsets::all(px(reach)))
        .text_color(|| tokens::ink(Ink::Link))
        .underline()
        .text_decoration_color(|| tokens::ink(Ink::Link).opacity(0.45))
        .text_decoration_thickness(px(1.0))
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.text_decoration_color(|| tokens::ink(Ink::Link)))
        .active(|s| s.opacity(0.7).text_decoration_color(|| tokens::ink(Ink::Link)))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken.clone()))
        .child(label(move || id.clone(), Type::Meta).font_weight(STRONG).number_of_lines(1))
}

/// One pressable PR or Issue row in the project GitHub browser, washed while `selected` (shown
/// beside the list); a `chevron` says it opens a page of its own (no room beside the list).
#[allow(clippy::too_many_arguments)]
pub fn gh_item_row(
    glyph: Icon,
    tone: GitHubTone,
    number: u64,
    title: SharedString,
    age: SharedString,
    meta: SharedString,
    pills: Vec<View>,
    spoken: SharedString,
    selected: impl Fn() -> bool + Copy + 'static,
    chevron: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let num = SharedString::from(format!("#{number}"));
    let min_h = if tokens::fingers() { tokens::touch_target() } else { 40.0 };
    let when_label = (!age.is_empty()).then(|| {
        label(move || age.clone(), Type::Micro).tabular_nums().text_color(crate::ui::paint::MUTED_FG).flex_shrink_0()
    });
    let top = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .min_w(px(0.0))
        .child(
            label(move || num.clone(), Type::Step)
                .tabular_nums()
                .text_color(crate::ui::paint::MUTED_FG)
                .flex_shrink_0(),
        )
        .child(label(move || title.clone(), Type::Step).font_weight(STRONG).number_of_lines(1).flex_1().min_w(px(0.0)))
        .child(when_label);
    let meta_line = (!meta.is_empty()).then(|| {
        label(move || meta.clone(), Type::Meta)
            .text_color(crate::ui::paint::MUTED_FG)
            .number_of_lines(1)
            .w_full()
            .min_w(px(0.0))
    });
    let pills_row = (!pills.is_empty())
        .then(|| view().flex_row().flex_wrap().items_center().gap_1().pt_0p5().min_w(px(0.0)).children(pills));
    let chevron = chevron.then(|| {
        view()
            .flex_shrink_0()
            .self_center()
            .text_color(crate::ui::paint::MUTED_FG)
            .child(icon(Icon::ChevronRight, 14.0))
    });
    let on_press = Rc::new(on_press);
    let on_press_remote = Rc::clone(&on_press);
    let initial_selected = untracked(selected);
    nsh_base::button()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(min_h))
        .overflow_hidden()
        .flex_row()
        .items_start()
        .gap_2p5()
        .px_2p5()
        .py_2()
        .rounded(crate::ui::paint::CORNER_MD)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .selected(selected)
        .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
        .style_when(selected, |s| s.bg(crate::ui::paint::SELECTION))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken.clone()))
        .on_press(move || on_press())
        .nav_focus_in_trap(1, 0, initial_selected, move || {
            on_press_remote();
            true
        })
        .child(view().flex_shrink_0().pt_0p5().text_color(move || tone.fg()).child(icon(glyph, 16.0)))
        .child(view().flex_1().min_w(px(0.0)).gap_0p5().child(top).child(meta_line).child(pills_row))
        .child(chevron)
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

/// The head of a pull request or an issue shown beside the list: its glyph, number and title,
/// what it is of, and where it is on GitHub.
pub fn gh_detail_head(glyph: Icon, tone: GitHubTone, title: SharedString, of: SharedString, url: String) -> View {
    let shows = is_safe_http_url(&url).then(|| {
        let url_nav = url.clone();
        small_icon_button(Icon::External, || tr("app.ui_github.open_on_github"))
            .on_press(move || {
                if is_safe_http_url(&url) {
                    drop(open_url(url.clone()));
                }
            })
            .nav_focus_in_scope(0, 90, false, move || {
                if is_safe_http_url(&url_nav) {
                    drop(open_url(url_nav.clone()));
                }
                true
            })
    });
    let row = view()
        .w_full()
        .max_w(px(GH_READING))
        .self_center()
        .flex_row()
        .items_center()
        .gap_2p5()
        .px_5()
        .pt_3()
        .pb_2()
        .child(view().flex_shrink_0().text_color(move || tone.fg()).child(icon(glyph, 16.0)))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap_0p5()
                .child(label(move || title.clone(), Type::Step).font_weight(STRONG).number_of_lines(2).text_pretty())
                .child((!of.is_empty()).then(|| {
                    label(move || of.clone(), Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG)
                })),
        )
        .child(shows);
    view().flex_shrink_0().child(row)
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

/// One tab in the pull request detail tab strip.
pub struct GhDetailTab {
    pub key: &'static str,
    pub glyph: Icon,
    pub label: SharedString,
    pub badge: Option<(SharedString, GitHubTone)>,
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
    let min_h = if tokens::fingers() { tokens::touch_target() } else { 36.0 };
    let make = move |(idx, item): (usize, GhDetailTab)| {
        let key = item.key;
        let on = move || chosen() == key;
        let spoken = match &item.badge {
            Some((b, _)) if !b.is_empty() => SharedString::from(format!("{}, {b}", item.label)),
            _ => item.label.clone(),
        };
        let badge = item.badge.map(|(text, tone)| {
            view()
                .flex_shrink_0()
                .px_1p5()
                .py_0p5()
                .rounded_full()
                .bg(move || tone.bg())
                .text_color(move || tone.fg())
                .child(label(move || text.clone(), Type::Micro).tabular_nums().font_weight(STRONG))
        });
        let indicator =
            view().h(px(2.0)).w_full().rounded_full().style_when(on, |s| s.bg(crate::ui::paint::FOREGROUND));
        let tab_btn = tab()
            .flex_shrink_0()
            .selected(on)
            .on_press(move || on_choose(key))
            .min_h(px(min_h))
            .px_2p5()
            .justify_between()
            .text_color(crate::ui::paint::MUTED_FG)
            .transition_colors()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.text_color(crate::ui::paint::FOREGROUND))
            .active(|s| s.bg(|| theme().muted.opacity(0.6)))
            .focus_visible(focus_ring)
            .style_when(on, |s| s.text_color(crate::ui::paint::FOREGROUND))
            .accessibility_label(move || Some(spoken.clone()))
            .child(view().h(px(2.0)))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .child(icon(item.glyph, 14.0))
                    .child(
                        label(item.label.clone(), Type::Step)
                            .number_of_lines(1)
                            .style_when(on, |s| s.font_weight(STRONG)),
                    )
                    .child(badge),
            )
            .child(indicator);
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
        .max_w(px(GH_READING))
        .self_center()
        .flex_row()
        .items_center()
        .gap_1()
        .px_5()
        .child(items.into_iter().enumerate().map(make).collect::<Vec<_>>());
    view()
        .flex_shrink_0()
        .border_b_1()
        .border_color(|| theme().border.opacity(0.6))
        .child(scroll().horizontal().child(strip))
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
    let min_h = if tokens::fingers() { tokens::touch_target() } else { 32.0 };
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
        let copied = signal(false);
        let body = dynamic(move || match log_state() {
            GhCheckLogState::Idle | GhCheckLogState::Loading => view()
                .px_3()
                .py_3()
                .child(
                    label(Tr("app.ui_github.loading_failure_logs"), Type::Meta).text_color(crate::ui::paint::MUTED_FG),
                )
                .into_element(),
            GhCheckLogState::Loaded(text) => {
                let copy_text = text.clone();
                let copy_text_nav = text.clone();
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
                        button(Variant::Default, Size::Sm, copy_label)
                            .on_press(move || {
                                drop(set_clipboard_text(copy_text.to_string()));
                                copied.set(true);
                            })
                            .nav_focus_in_scope(2, 25, false, move || {
                                drop(set_clipboard_text(copy_text_nav.to_string()));
                                copied.set(true);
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
    let min_h = if tokens::fingers() { tokens::touch_target() } else { 36.0 };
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
        .text_size(|| px(if tokens::fingers() { 16.0 } else { 14.0 }));
    let bar = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py_2()
        .border_t_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(|| theme().muted.opacity(0.25))
        .child(label(Tr("app.ui_github.markdown_supported"), Type::Micro).text_color(crate::ui::paint::MUTED_FG))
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
    let min_h = if tokens::fingers() { tokens::touch_target() } else { 32.0 };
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

/// Styled search input for the GitHub browser.
pub fn gh_search_input(
    value: impl Fn() -> String + Copy + 'static,
    placeholder: String,
    on_change: impl Fn(String) + 'static,
    on_submit: impl Fn() + 'static,
    on_clear: impl Fn() + Copy + 'static,
) -> View {
    let clear = when(
        move || !value().is_empty(),
        move || {
            small_icon_button_sized(Icon::Close, tokens::control() - 6.0, || tr("app.ui_github.clear_filter"))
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
        .h(px(tokens::control()))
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
                .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 })),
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
    fn SessionLinksBench() -> impl IntoElement {
        let opened = signal(SharedString::default());
        let content = move || {
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(label("Session:", Type::Meta).text_color(crate::ui::paint::MUTED_FG))
                .child(gh_session_link("w39").on_press(move || opened.set("opened:w39".into())))
                .child(label(move || opened.get(), Type::Meta).test_id("opened"))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn session_link_announces_open_action_and_invokes_handler() {
        let mut config = EngineConfig::new(Root::of::<SessionLinksBench>());
        config.environment.os = Os::MacOs;
        let mut app = Headless::start(config).unwrap();
        app.wait_for("label:Open session w39").unwrap();
        app.press("label:Open session w39").unwrap();
        app.wait_for("text:/^opened:w39$/").unwrap();
    }

    #[component]
    fn DetailTabsBench() -> impl IntoElement {
        let tab = signal("conversation");
        let resolved_open = signal(false);
        let content = move || {
            view()
                .child(gh_detail_tabs(
                    vec![
                        GhDetailTab {
                            key: "conversation",
                            glyph: Icon::Comment,
                            label: "Conversation".into(),
                            badge: Some(("3".into(), GitHubTone::Neutral)),
                        },
                        GhDetailTab {
                            key: "checks",
                            glyph: Icon::Check,
                            label: "Checks".into(),
                            badge: Some(("1 failed".into(), GitHubTone::Danger)),
                        },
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
        app.press("label:Checks, 1 failed").unwrap();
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
