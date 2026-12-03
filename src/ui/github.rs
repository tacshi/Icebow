//! Styled NSH `ui` primitives for GitHub pull requests, issues, checks, review threads, and search.

use nsh_base::{LinkElement, input, theme};
use nsh_core::{color::rgb, element::IntoChild, prelude::*};

use super::{
    button::{focus_ring, small_icon_button},
    icons::{Icon, icon},
    motion,
    text::{STRONG, Type, label, mono},
    tokens::{self, Corner, Ink, corner},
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
    fn fg(self) -> AdaptiveColor {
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
    fn bg(self) -> AdaptiveColor {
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

/// One line of what stands between a pull request and its merge, as GitHub's merge box says it:
/// a glyph in its tone, what is so, and what follows from it.
pub fn gh_status(glyph: Icon, tone: GitHubTone, says: impl Into<SharedString>, then: Option<SharedString>) -> View {
    let says: SharedString = says.into();
    let single = then.is_none();
    let then =
        then.map(|then| label(move || then.clone(), Type::Meta).text_pretty().text_color(|| theme().muted_foreground));
    let mark = view().flex_shrink_0().text_color(move || tone.fg()).child(icon(glyph, 16.0));
    let mark = if single { mark } else { mark.pt_0p5() };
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
        move || SharedString::from(format!("{} at commit {sha}. Refuses if a newer commit lands first.", says()))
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
                .child(label("\u{b7}", Type::Meta).flex_shrink_0().text_color(|| theme().muted_foreground))
                .child(
                    mono(move || short_sha.clone(), Type::Meta)
                        .tabular_nums()
                        .number_of_lines(1)
                        .flex_shrink_0()
                        .text_color(|| theme().muted_foreground),
                ),
        )
}

/// Bottom action footer shared by pull request and issue detail views: one full-width hairline
/// over the reading column so states swap in place without shifting height or nesting cards.
pub fn gh_detail_foot<M>(content: impl IntoChild<M>) -> View {
    view()
        .flex_shrink_0()
        .border_t_1()
        .border_color(|| theme().border)
        .bg(|| theme().background)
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
        .rounded(|| corner(Corner::Small))
        .bg(move || tone.bg())
        .text_color(move || tone.fg())
        .accessible(true)
        .label(move || spoken.clone())
        .child(icon(glyph, 12.0))
        .child(label(move || text.clone(), Type::Meta).font_weight(STRONG))
}

/// Subtle metadata pill (linked session id, Fork, Draft, label).
pub fn gh_meta_pill(text: impl Into<SharedString>) -> View {
    let text: SharedString = text.into();
    view()
        .flex_shrink_0()
        .px_1p5()
        .py_0p5()
        .rounded(|| corner(Corner::Small))
        .bg(|| theme().muted)
        .text_color(|| theme().muted_foreground)
        .child(label(move || text.clone(), Type::Meta))
}

/// Inline link text for opening a session linked to a pull request or issue.
pub fn gh_session_link(id: impl Into<SharedString>) -> LinkElement {
    let id: SharedString = id.into();
    let spoken = SharedString::from(format!("Open session {id}"));
    let reach = if is_desktop() { 0.0 } else { 12.0 };
    nsh_base::link()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .px_0p5()
        .rounded(|| corner(Corner::Small))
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
    let min_h = if tokens::fingers() { 44.0 } else { 40.0 };
    let when_label = (!age.is_empty()).then(|| {
        label(move || age.clone(), Type::Micro).tabular_nums().text_color(|| theme().muted_foreground).flex_shrink_0()
    });
    let top = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .min_w(px(0.0))
        .child(
            label(move || num.clone(), Type::Step)
                .tabular_nums()
                .text_color(|| theme().muted_foreground)
                .flex_shrink_0(),
        )
        .child(label(move || title.clone(), Type::Step).font_weight(STRONG).number_of_lines(1).flex_1().min_w(px(0.0)))
        .child(when_label);
    let meta_line = (!meta.is_empty()).then(|| {
        label(move || meta.clone(), Type::Meta)
            .text_color(|| theme().muted_foreground)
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
            .text_color(|| theme().muted_foreground)
            .child(icon(Icon::ChevronRight, 14.0))
    });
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
        .rounded(|| corner(Corner::Medium))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .selected(selected)
        .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
        .style_when(selected, |s| s.bg(|| theme().muted))
        .active(|s| s.bg(|| theme().border))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken.clone()))
        .on_press(on_press)
        .child(view().flex_shrink_0().pt_0p5().text_color(move || tone.fg()).child(icon(glyph, 16.0)))
        .child(view().flex_1().min_w(px(0.0)).gap_0p5().child(top).child(meta_line).child(pills_row))
        .child(chevron)
}

/// The head of a pull request or an issue shown beside the list: its glyph, number and title,
/// what it is of, and where it is on GitHub.
pub fn gh_detail_head(glyph: Icon, tone: GitHubTone, title: SharedString, of: SharedString, url: String) -> View {
    let shows = (!url.is_empty()).then(|| {
        small_icon_button(Icon::External, || "Open on GitHub".into()).on_press(move || drop(open_url(url.clone())))
    });
    let row = view()
        .w_full()
        .max_w(px(GH_READING))
        .self_center()
        .flex_row()
        .items_center()
        .gap_2p5()
        .px_5()
        .py_3()
        .child(view().flex_shrink_0().text_color(move || tone.fg()).child(icon(glyph, 16.0)))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap_0p5()
                .child(label(move || title.clone(), Type::Step).font_weight(STRONG).number_of_lines(2).text_pretty())
                .child(
                    label(move || of.clone(), Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground),
                ),
        )
        .child(shows);
    view().flex_shrink_0().border_b_1().border_color(|| theme().border).child(row)
}

/// One CI check row inside the PR detail view.
pub fn gh_check_row(name: String, state: String, tone: GitHubTone, url: String) -> impl IntoElement {
    let has_url = !url.is_empty();
    let name_s = SharedString::from(name.clone());
    let state_s = SharedString::from(state.clone());
    let spoken = SharedString::from(format!("{name}: {state}"));
    let glyph = match tone {
        GitHubTone::Danger => Icon::Conflict,
        GitHubTone::Success => Icon::Check,
        _ => Icon::Arc,
    };
    let end = has_url
        .then(|| view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::External, 13.0)));
    nsh_base::button()
        .w_full()
        .disabled(move || !has_url)
        .flex_row()
        .items_center()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .rounded(|| corner(Corner::Small))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted))
        .active(|s| s.bg(|| theme().border))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken.clone()))
        .on_press(move || {
            if !url.is_empty() {
                drop(open_url(url.clone()));
            }
        })
        .child(view().flex_shrink_0().text_color(move || tone.fg()).child(icon(glyph, 14.0)))
        .child(label(move || name_s.clone(), Type::Step).number_of_lines(1).flex_1().min_w(px(0.0)))
        .child(label(move || state_s.clone(), Type::Meta).text_color(move || tone.fg()).flex_shrink_0())
        .child(end)
}

/// One unresolved inline review thread card inside the PR detail view.
pub fn gh_thread_row(path: String, line: Option<u32>, author: String, body: String) -> View {
    let where_text = match line {
        Some(l) if !path.is_empty() => format!("{path}:{l}"),
        _ => path,
    };
    let head = if where_text.is_empty() {
        format!("@{author}")
    } else if author.is_empty() {
        where_text
    } else {
        format!("{where_text} \u{b7} @{author}")
    };
    let head = SharedString::from(head);
    let snippet: SharedString =
        body.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(240).collect::<String>().into();
    view()
        .w_full()
        .px_3()
        .py_2()
        .gap_1()
        .rounded(|| corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .min_w(px(0.0))
                .text_color(|| theme().muted_foreground)
                .child(icon(Icon::Comment, 13.0))
                .child(
                    label(move || head.clone(), Type::Meta)
                        .font_weight(STRONG)
                        .number_of_lines(1)
                        .flex_1()
                        .min_w(px(0.0)),
                ),
        )
        .child(label(move || snippet.clone(), Type::Step).text_pretty())
}

/// Styled search input for the GitHub browser.
pub fn gh_search_input(
    value: impl Fn() -> String + Copy + 'static,
    placeholder: &'static str,
    on_change: impl Fn(String) + 'static,
    on_submit: impl Fn() + 'static,
    on_clear: impl Fn() + Copy + 'static,
) -> View {
    let clear = when(
        move || !value().is_empty(),
        move || small_icon_button(Icon::Close, || "Clear filter".into()).on_press(on_clear),
    );
    view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap_1p5()
        .h(px(tokens::control()))
        .pl_2p5()
        .pr_1()
        .rounded(|| corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_within(|s| s.border_color(|| theme().ring))
        .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::Search, 14.0)))
        .child(
            input()
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .value(value)
                .placeholder(placeholder)
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .label(placeholder)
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
                .child(label("Session:", Type::Meta).text_color(|| theme().muted_foreground))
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
}
