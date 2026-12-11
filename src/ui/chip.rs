use nsh_base::{ButtonElement, theme};
use nsh_core::{element::IntoChild, prelude::*};

use super::{
    button::{focus_ring, hint_on},
    github::GitHubTone,
    icons::{Icon, icon, icon_of},
    motion,
    status::breathing_dot,
    text::{STRONG, Type, label},
    tokens::{self, Corner, Ink},
};

fn chosen(names: &[SharedString]) -> SharedString {
    match names {
        [] => "Just chat".into(),
        [only] => only.clone(),
        [first, rest @ ..] => format!("{first} +{}", rest.len()).into(),
    }
}

fn on(computer: Option<SharedString>, folders: SharedString) -> SharedString {
    match computer {
        Some(computer) => format!("{computer} \u{00b7} {folders}").into(),
        None => folders,
    }
}

fn spoken_on(computer: Option<SharedString>) -> String {
    computer.map(|computer| format!(", on {computer}")).unwrap_or_default()
}

fn spoken_branch(branch: Option<SharedString>) -> String {
    branch.map(|branch| format!(", branch {branch}")).unwrap_or_default()
}

fn one_line(says: impl Fn() -> SharedString + Copy + 'static) -> Text {
    label(says, Type::Step).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0))
}

const BRANCH_MOST: f32 = 168.0;

fn place_named(
    computer: impl Fn() -> Option<SharedString> + Copy + 'static,
    names: impl Fn() -> Vec<SharedString> + Copy + 'static,
    branch: impl Fn() -> Option<SharedString> + Copy + 'static,
) -> View {
    let checked_out = when(
        move || branch().is_some(),
        move || {
            view()
                .flex_row()
                .flex_shrink(2.0)
                .min_w(px(0.0))
                .items_center()
                .gap_1()
                .child(icon(Icon::Branch, 12.0).flex_shrink_0())
                .child(one_line(move || branch().unwrap_or_default()).max_w(px(BRANCH_MOST)))
        },
    );
    // Short of room, the branch gives way before the folders: their names say where it works.
    view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .child(
            one_line(move || on(computer(), chosen(&names()))).flex_shrink(1.0).min_w(px(0.0)).max_w(px(BRANCH_MOST)),
        )
        .child(checked_out)
}

pub fn where_chip(
    computer: impl Fn() -> Option<SharedString> + Copy + 'static,
    names: impl Fn() -> Vec<SharedString> + Copy + 'static,
    branch: impl Fn() -> Option<SharedString> + Copy + 'static,
) -> ButtonElement {
    let spoken = move || {
        let (folders, branch, on) = (chosen(&names()), spoken_branch(branch()), spoken_on(computer()));
        format!("Where: {folders}{branch}{on}").into()
    };
    let lead = icon_of(move || if names().is_empty() { Icon::Chat } else { Icon::Folder }, 14.0);
    menu_chip(Some(lead), place_named(computer, names, branch), spoken).max_w(px(WHERE_MOST))
}

/// Clears the chosen folders inside `where_chip_group` in one tap so the next session runs as Just chat.
fn clear_where_chip() -> ButtonElement {
    nsh_base::button()
        .h(px(tokens::small()))
        .w(px(tokens::small() - 4.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| tokens::corner(Corner::Small))
        .text_color(|| theme().muted_foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .active(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .focus_visible(focus_ring)
        .accessibility_label("Switch to Just chat")
        .child(hint_on("Switch to Just chat", Placement::Top))
        .child(icon(Icon::Close, 12.0))
}

/// Pairs `where_chip`'s trigger with an inline clear button when folders are chosen, staying
/// borderless like the sibling chips under the Line while a quiet hairline pairs the clear
/// action with the folder trigger.
pub fn where_chip_group<T: IntoElement>(
    trigger: T,
    has_folders: impl Fn() -> bool + Copy + 'static,
    on_clear: impl Fn() + Copy + 'static,
) -> View {
    let clear = when(has_folders, move || {
        view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .child(view().w(px(1.0)).h(px(14.0)).flex_shrink_0().bg(|| theme().border.opacity(0.75)))
            .child(clear_where_chip().on_press(on_clear))
    });
    view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().background.opacity(BACKED))
        .backdrop_blur(px(8.0))
        .child(trigger)
        .child(clear)
}

/// Where the next session's work goes, beside the folders it goes in: a branch, and whether it is
/// the folder's own or a new one in a folder of its own.
pub fn branch_chip(
    says: impl Fn() -> SharedString + Copy + 'static,
    spoken: impl Fn() -> SharedString + 'static,
) -> ButtonElement {
    backed(menu_chip(Some(icon(Icon::Branch, 14.0)), one_line(says).max_w(px(BRANCH_MOST)), spoken))
}

/// Visual state of the pull-request chip under the Line, aligned with GitHub's icons and tones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullRequestChipStatus {
    /// Open PR with no merge conflicts (or checks passed / ready to merge).
    Clear,
    /// CI checks failed.
    Failed,
    /// PR has merge conflicts.
    Conflicts,
    /// PR checks are awaiting approval.
    AwaitingApproval,
    /// PR is merged.
    Merged,
    /// PR is closed without merging.
    Closed,
    /// Draft PR.
    Draft,
    /// Open PR whose mergeability and checks are not yet known.
    Open,
}

impl PullRequestChipStatus {
    fn glyph(self) -> Icon {
        match self {
            Self::Clear => Icon::Check,
            Self::Failed => Icon::Close,
            Self::Conflicts | Self::AwaitingApproval => Icon::Conflict,
            Self::Merged => Icon::Merged,
            Self::Closed | Self::Draft | Self::Open => Icon::PullRequest,
        }
    }

    fn tone(self) -> GitHubTone {
        match self {
            Self::Clear | Self::Open => GitHubTone::Success,
            Self::Failed | Self::Closed => GitHubTone::Danger,
            Self::Conflicts | Self::AwaitingApproval => GitHubTone::Warning,
            Self::Merged => GitHubTone::Done,
            Self::Draft => GitHubTone::Neutral,
        }
    }

    fn tinted(self) -> bool {
        matches!(self, Self::Failed | Self::Conflicts | Self::AwaitingApproval)
    }

    fn chip_bg(self) -> AdaptiveColor {
        match self {
            Self::Conflicts | Self::AwaitingApproval => tokens::ink(Ink::AttentionWash),
            Self::Failed => tokens::ink(Ink::DangerWash),
            _ => theme().background.opacity(BACKED),
        }
    }

    fn chip_fg(self) -> AdaptiveColor {
        match self {
            Self::Conflicts | Self::AwaitingApproval => tokens::ink(Ink::AttentionText),
            Self::Failed => GitHubTone::Danger.fg(),
            _ => theme().muted_foreground,
        }
    }

    fn glyph_fg(self) -> AdaptiveColor {
        match self {
            Self::Conflicts | Self::AwaitingApproval => tokens::ink(Ink::AttentionText),
            _ => self.tone().fg(),
        }
    }
}

/// The session's pull request, under the Line opposite where it runs: what it says, its GitHub
/// status glyph and tone, and pressed, the pull request in Alton's own GitHub view.
pub fn pull_request_chip(
    status: impl Fn() -> PullRequestChipStatus + Copy + 'static,
    says: impl Fn() -> SharedString + Copy + 'static,
) -> ButtonElement {
    let spoken = move || SharedString::from(format!("Pull request, {}", says()));
    nsh_base::button()
        .h(px(tokens::small()))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .max_w(px(180.0))
        .items_center()
        .gap_1p5()
        .px_2()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(move || status().chip_bg())
        .style_when(move || !status().tinted(), |s| s.backdrop_blur(px(8.0)))
        .text_color(move || status().chip_fg())
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .child(
            view()
                .flex_shrink_0()
                .text_color(move || status().glyph_fg())
                .child(icon_of(move || status().glyph(), 14.0)),
        )
        .child(one_line(says))
}

pub(crate) fn unpraised(model: &str) -> &str {
    const PRAISE: &str = "(recommended)";
    let bare = model.trim_end();
    let cut = bare.len().checked_sub(PRAISE.len()).filter(|&cut| bare.is_char_boundary(cut));
    match cut {
        Some(cut) if bare[cut..].eq_ignore_ascii_case(PRAISE) && !bare[..cut].trim().is_empty() => {
            bare[..cut].trim_end()
        }
        _ => model,
    }
}

/// The agent, its model, and its reasoning/effort level (when offered), flat in the Line beside
/// its `+`, staying visibly active while its picker is open.
pub fn agent_chip(
    agent: impl Fn() -> SharedString + Copy + 'static,
    model: impl Fn() -> SharedString + Copy + 'static,
    effort: impl Fn() -> SharedString + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    let says = move || match model() {
        model if model.is_empty() => agent(),
        model => SharedString::from(unpraised(&model).to_owned()),
    };
    let spoken = agent_spoken(agent, model, effort);
    let has_effort = move || !model().is_empty() && !effort().is_empty();
    let detail = when(has_effort, move || {
        view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .child(label("\u{00b7}", Type::Meta).text_color(|| theme().muted_foreground.opacity(0.65)))
            .child(label(effort, Type::Meta).number_of_lines(1).max_w(px(96.0)).text_color(|| theme().muted_foreground))
    });
    let body =
        view().flex_row().flex_shrink(1.0).min_w(px(0.0)).items_center().gap_1().child(one_line(says)).child(detail);
    menu_chip(Some(icon_of(move || Icon::of_agent(&agent()), 14.0)), body, spoken)
        .min_w(px(LEAST_AGENT))
        .max_w(px(AGENT_MOST))
        .selected(open)
        .style_when(open, |s| s.bg(|| theme().muted).text_color(|| theme().foreground))
}

pub fn agent_spoken(
    agent: impl Fn() -> SharedString + Copy + 'static,
    model: impl Fn() -> SharedString + Copy + 'static,
    effort: impl Fn() -> SharedString + Copy + 'static,
) -> impl Fn() -> SharedString + Copy + 'static {
    move || match (agent(), model(), effort()) {
        (agent, model, _) if model.is_empty() => format!("Agent: {agent}").into(),
        (agent, model, effort) if effort.is_empty() => format!("Agent: {agent} \u{00b7} {model}").into(),
        (agent, model, effort) => format!("Agent: {agent} \u{00b7} {model} \u{00b7} {effort}").into(),
    }
}

/// The agent powering a leading `@role` in the Line, styled as a quiet borderless inline chip
/// matching [`agent_chip`], with `· Auto` tucked inline when auto-selected.
pub fn role_agent_chip(
    handle: impl Fn() -> SharedString + Copy + 'static,
    agent: impl Fn() -> SharedString + Copy + 'static,
    is_auto: impl Fn() -> bool + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    let spoken = role_agent_spoken(handle, agent, is_auto);
    let scale = motion::press_scale(false);
    let auto_badge = when(is_auto, move || {
        view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .child(label("\u{00b7}", Type::Meta).text_color(|| theme().muted_foreground.opacity(0.65)))
            .child(label("Auto", Type::Meta).number_of_lines(1).text_color(|| theme().muted_foreground))
    });
    let body = view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1()
        .child(
            label(agent, Type::Step)
                .font_weight(FontWeight::MEDIUM)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_color(|| theme().foreground),
        )
        .child(auto_badge);
    menu_chip(Some(icon_of(move || Icon::of_agent(&agent()), 14.0)), body, spoken)
        .pl_1p5()
        .pr_1p5()
        .max_w(px(ROLE_AGENT_MOST))
        .active(move |s| s.bg(|| theme().border.opacity(0.45)).text_color(|| theme().foreground).scale(scale))
        .selected(open)
        .style_when(open, |s| s.bg(|| theme().muted).text_color(|| theme().foreground))
}

pub fn role_agent_spoken(
    handle: impl Fn() -> SharedString + Copy + 'static,
    agent: impl Fn() -> SharedString + Copy + 'static,
    is_auto: impl Fn() -> bool + Copy + 'static,
) -> impl Fn() -> SharedString + Copy + 'static {
    move || {
        let (handle, agent) = (handle(), agent());
        if is_auto() {
            format!("Agent for @{handle}: {agent} (Auto)").into()
        } else {
            format!("Agent for @{handle}: {agent}").into()
        }
    }
}

const LEAST_AGENT: f32 = 92.0;
const AGENT_MOST: f32 = 340.0;
const ROLE_AGENT_MOST: f32 = 260.0;
const WHERE_MOST: f32 = 360.0;

const BACKED: f32 = 0.88;

/// A chip under the Line, backed so the page scrolling behind it does not show through.
fn backed(chip: ButtonElement) -> ButtonElement {
    chip.bg(|| theme().background.opacity(BACKED)).backdrop_blur(px(8.0))
}

/// A chip that opens a menu: its glyph, what it says, and a chevron.
fn menu_chip<D>(
    lead: Option<Svg>,
    body: impl IntoChild<D>,
    spoken: impl Fn() -> SharedString + 'static,
) -> ButtonElement {
    nsh_base::button()
        .h(px(tokens::small()))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .pl_2()
        .pr_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .text_color(|| theme().muted_foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .child(lead)
        .child(body)
        .child(view().flex_shrink_0().child(icon(Icon::ChevronDown, 12.0)))
}

pub fn worktree_check(
    checked: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(bool) + 'static,
) -> impl IntoElement {
    nsh_base::checkbox()
        .checked(checked)
        .on_change(move |apart: &bool| on_change(*apart))
        .h(px(tokens::small()))
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1p5()
        .pl_2()
        .pr_2()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().background.opacity(BACKED))
        .backdrop_blur(px(8.0))
        .text_color(|| theme().muted_foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .focus_visible(focus_ring)
        .accessibility_hint(|| Some(SharedString::from("Works on a branch in a folder of its own")))
        .indicator_style(|s| {
            s.size(px(14.0))
                .items_center()
                .justify_center()
                .rounded(px(3.0))
                .border_1()
                .border_color(|| theme().muted_foreground)
                .checked(|s| s.bg(|| theme().primary).border_color(|| theme().primary))
        })
        .indicator(when(checked, || view().text_color(|| theme().primary_foreground).child(icon(Icon::Check, 10.0))))
        .child(label("Worktree", Type::Step).number_of_lines(1))
}

/// A labelled checkbox with a comfortable touch target, matching Alton's subtle option controls.
pub fn check_option(
    title: impl Into<SharedString>,
    checked: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(bool) + 'static,
) -> impl IntoElement {
    let title = title.into();
    nsh_base::checkbox()
        .checked(checked)
        .on_change(move |value: &bool| on_change(*value))
        .h(px(tokens::small()))
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .px_2()
        .rounded(|| tokens::corner(Corner::Small))
        .text_color(|| theme().muted_foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.text_color(|| theme().foreground))
        .focus_visible(focus_ring)
        .indicator_style(|s| {
            s.size(px(16.0))
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .border_1()
                .border_color(|| theme().muted_foreground)
                .checked(|s| s.bg(|| theme().primary).border_color(|| theme().primary))
        })
        .indicator(when(checked, || view().text_color(|| theme().primary_foreground).child(icon(Icon::Check, 11.0))))
        .child(label(title, Type::Step).number_of_lines(1))
}

/// Where the open session runs: its computer (when viewing another paired computer), its folders,
/// and its branch.
pub fn place_mark(
    computer: impl Fn() -> Option<SharedString> + Copy + 'static,
    names: impl Fn() -> Vec<SharedString> + Copy + 'static,
    branch: impl Fn() -> Option<SharedString> + Copy + 'static,
) -> View {
    let says = move || place_mark_spoken(computer(), &names(), branch());
    view()
        .h(px(tokens::small()))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .pl_2()
        .pr_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().background.opacity(BACKED))
        .backdrop_blur(px(8.0))
        .text_color(|| theme().muted_foreground)
        .accessible(true)
        .label(says)
        .child(icon_of(move || if names().is_empty() { Icon::Chat } else { Icon::Folder }, 14.0))
        .child(place_named(computer, names, branch))
}

fn place_mark_spoken(
    computer: Option<SharedString>,
    names: &[SharedString],
    branch: Option<SharedString>,
) -> SharedString {
    let folders = match names {
        [] => "Runs in no folder".to_owned(),
        several => format!("Runs in {}", chosen(several)),
    };
    SharedString::from(format!("{folders}{}{}", spoken_branch(branch), spoken_on(computer)))
}

/// What runs now beside where the session runs: a task its agent left running in the background,
/// or the checks of a push.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Running {
    Task,
    Checks,
    Server,
}

fn running_mark(running: Running) -> View {
    match running {
        Running::Task => breathing_dot(Ink::Live),
        Running::Server => breathing_dot(Ink::Success),
        Running::Checks => {
            let turn = motion();
            let _ = turn.play(MotionPreset::Spin);
            view().bind_motion(&turn).text_color(|| tokens::ink(Ink::Live)).child(icon(Icon::Arc, 13.0))
        }
    }
}

/// A space in the chip's words, at their size: what runs and how long it has run sit this far apart.
const SPACE: f32 = 3.0;

/// What runs and, when it is known, how long it has run. On a narrow screen what runs gives way,
/// ending in "…", and how long it has run stays whole: both stay inside the chip.
pub fn running_chip(
    running: Running,
    name: &'static str,
    says: impl Fn() -> SharedString + Copy + 'static,
    lasted: impl Fn() -> Option<SharedString> + Copy + 'static,
) -> ButtonElement {
    let arrives = motion().entering(motion::result_arrives());
    let spoken = move || {
        let lasted = lasted().map(|lasted| format!(" \u{b7} {lasted}")).unwrap_or_default();
        SharedString::from(format!("{name}, {}{lasted}", says()))
    };
    let how_long = move || SharedString::from(format!("\u{b7} {}", lasted().unwrap_or_default()));
    let words = view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .gap(px(SPACE))
        .child(strong(says).flex_shrink(1.0).min_w(px(0.0)))
        .child(when(move || lasted().is_some(), move || strong(how_long).flex_shrink_0()));
    nsh_base::button()
        .bind_motion(&arrives)
        .h(px(tokens::small()))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .pl_2()
        .pr_2()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| tokens::ink(Ink::LiveWash))
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().border))
        .active(|s| s.bg(|| theme().border))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .child(view().size(px(13.0)).flex_shrink_0().items_center().justify_center().child(running_mark(running)))
        .child(words)
}

fn strong(says: impl Fn() -> SharedString + 'static) -> Text {
    label(says, Type::Meta).font_weight(STRONG).number_of_lines(1).tabular_nums()
}

pub fn suggestion(content: impl IntoReactive<SharedString>) -> ButtonElement {
    nsh_base::button()
        .self_start()
        .px_3()
        .py_1p5()
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.border_color(|| theme().muted_foreground))
        .active(|s| s.bg(|| theme().muted))
        .focus_visible(focus_ring)
        .child(label(content, Type::Step))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_the_agent_recommends_is_named_on_the_chip_without_saying_so() {
        assert_eq!(unpraised("Default (recommended)"), "Default");
        assert_eq!(unpraised("Sonnet (Recommended)"), "Sonnet");
        assert_eq!(unpraised("Opus 4.5 (1M context)"), "Opus 4.5 (1M context)");
        assert_eq!(unpraised("(recommended)"), "(recommended)");
        assert_eq!(unpraised("Haiku"), "Haiku");
    }

    #[test]
    fn conflicts_and_awaiting_approval_use_warning_tone_and_tint() {
        assert_eq!(PullRequestChipStatus::Conflicts.tone(), GitHubTone::Warning);
        assert!(PullRequestChipStatus::Conflicts.tinted());
        assert_eq!(PullRequestChipStatus::AwaitingApproval.tone(), GitHubTone::Warning);
        assert!(PullRequestChipStatus::AwaitingApproval.tinted());
        assert_eq!(PullRequestChipStatus::Failed.tone(), GitHubTone::Danger);
        assert!(PullRequestChipStatus::Failed.tinted());
        assert!(!PullRequestChipStatus::Clear.tinted());
        assert!(!PullRequestChipStatus::Open.tinted());
    }

    #[test]
    fn where_chip_says_just_chat_when_empty_and_names_folders_otherwise() {
        assert_eq!(chosen(&[]), "Just chat");
        assert_eq!(chosen(&["Alton".into()]), "Alton");
        assert_eq!(chosen(&["Alton".into(), "aSnap".into()]), "Alton +1");
    }

    #[test]
    fn place_mark_names_remote_computer_when_viewing_another_host() {
        assert_eq!(on(Some("ROCKYPC".into()), chosen(&[])), "ROCKYPC \u{00b7} Just chat");
        assert_eq!(on(None, chosen(&[])), "Just chat");
        assert_eq!(place_mark_spoken(None, &[], None), "Runs in no folder");
        assert_eq!(place_mark_spoken(Some("ROCKYPC".into()), &[], None), "Runs in no folder, on ROCKYPC");
        assert_eq!(
            place_mark_spoken(Some("ROCKYPC".into()), &["Alton".into()], Some("main".into())),
            "Runs in Alton, branch main, on ROCKYPC"
        );
    }

    #[test]
    fn role_agent_spoken_names_role_agent_and_auto_state() {
        let auto = role_agent_spoken(|| "reviewer".into(), || "Claude Code".into(), || true);
        assert_eq!(auto(), "Agent for @reviewer: Claude Code (Auto)");
        let pinned = role_agent_spoken(|| "reviewer".into(), || "Codex".into(), || false);
        assert_eq!(pinned(), "Agent for @reviewer: Codex");
    }
}
