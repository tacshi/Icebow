mod pr_group;
pub use pr_group::{PullRequestGroupChip, PullRequestGroupSummary, PullRequestPickItem};

use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use crate::ui::room;
use std::rc::Rc;

use nsh_base::{ButtonElement, theme};
use nsh_core::{element::IntoChild, prelude::*};

use super::{
    button::{NavFocusable, Size, focus_ring, hint_on, hint_with_detail},
    icons::{Icon, character, icon, icon_of},
    motion,
    status::{blinking_terminal, crisp_ring, radar_beacon},
    text::{STRONG, Type, label, mono},
    tokens::{self, Ink},
    widgets::{effort::effort_bars, github::GitHubTone},
};
use crate::keybindings::NavZone;

fn chosen(names: &[SharedString]) -> SharedString {
    match names {
        [] => tr("app.line_picker.no_project"),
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

pub(super) fn scope_one_line(says: impl Fn() -> SharedString + Copy + 'static) -> Text {
    label(says, Type::Meta).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0))
}

fn scope_mono_line(says: impl Fn() -> SharedString + Copy + 'static) -> Text {
    mono(says, Type::Meta).number_of_lines(1).tabular_nums().flex_shrink(1.0).min_w(px(0.0))
}

/// Quiet vertical hairline separating groups in the bottom composer context strip.
pub fn scope_divider() -> View {
    view()
        .w(px(1.0))
        .h(px(11.0))
        .mx(px(2.0))
        .flex_shrink_0()
        .bg(|| theme().border.opacity(0.85))
        .accessibility_elements_hidden(true)
}

const BRANCH_MOST: f32 = 168.0;
/// The least a branch gives way to: its glyph and the first letters of its name, never the glyph
/// alone.
const BRANCH_LEAST: f32 = 40.0;
/// [`BRANCH_LEAST`] within a chip, with its padding and chevron.
pub(in crate::ui) const BRANCH_CHIP_LEAST: f32 = 76.0;

fn place_named(
    computer: impl Fn() -> Option<SharedString> + Copy + 'static,
    names: impl Fn() -> Vec<SharedString> + Copy + 'static,
    branch: impl Fn() -> Option<SharedString> + Copy + 'static,
) -> View {
    // Short of room, the branch gives way before the folders: their names say where it works.
    view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .child(
            scope_one_line(move || on(computer(), chosen(&names())))
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .max_w(px(BRANCH_MOST)),
        )
        .child(branch_inline(branch))
}

fn branch_inline(branch: impl Fn() -> Option<SharedString> + Copy + 'static) -> impl IntoElement {
    when(
        move || branch().is_some(),
        move || {
            view()
                .flex_row()
                .flex_shrink(room::GIVES_WAY)
                .min_w(px(BRANCH_LEAST))
                .items_center()
                .gap_1()
                .child(icon(Icon::Branch, 12.0).flex_shrink_0())
                .child(scope_mono_line(move || branch().unwrap_or_default()).max_w(px(BRANCH_MOST)))
        },
    )
}

/// Which computer a new session runs on, shown beside `where_chip` when multiple paired computers
/// exist so switching machines is always one click away.
pub fn machine_chip(
    name: impl Fn() -> SharedString + Copy + 'static,
    here: impl Fn() -> bool + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    let spoken = move || tr_args("app.ui_chip.machine_name", &[("name", &name())]);
    let dot = view()
        .size(px(6.5))
        .flex_shrink_0()
        .rounded_full()
        .bg(move || if here() { tokens::ink(Ink::Live) } else { theme().muted_foreground.opacity(0.45) });
    let body = view().flex_row().flex_shrink(1.0).min_w(px(0.0)).items_center().gap_1p5().child(dot).child(
        label(name, Type::Meta)
            .font_weight(STRONG)
            .number_of_lines(1)
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .max_w(px(176.0))
            .text_color(move || if here() { theme().foreground } else { theme().muted_foreground }),
    );
    scope_menu_chip(None, body, spoken)
        .test_id("machine-chip")
        .active(|s| s.bg(|| theme().border.opacity(0.65)))
        .selected(open)
        .style_when(open, |s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
}

/// The computer an open session is on, which opens the panel that moves it.
pub fn computer_chip(
    name: impl Fn() -> SharedString + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    let spoken = move || tr_args("app.moving.on_name_move_it", &[("name", &name())]);
    scope_menu_chip(
        Some(icon(Icon::Computer, 13.0).into_element()),
        scope_one_line(name).max_w(px(BRANCH_MOST)),
        spoken,
    )
    .test_id("computer-chip")
    .active(|s| s.bg(|| theme().border.opacity(0.65)))
    .selected(open)
    .style_when(open, |s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
}

/// [`computer_chip`] for a session that cannot move, or is `moving`: what it says opens nothing.
pub fn computer_mark(says: impl Fn() -> SharedString + Copy + 'static, moving: bool) -> View {
    let lead = match moving {
        true => crisp_ring(Ink::Live, 13.0).into_element(),
        false => icon(Icon::Computer, 13.0).into_element(),
    };
    view()
        .test_id("computer-mark")
        .h(px(tray_chip_height()))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .px_1p5()
        .text_color(crate::ui::paint::MUTED_FG)
        .accessible(true)
        .label(says)
        .child(view().flex_shrink_0().child(lead))
        .child(scope_one_line(says).max_w(px(WHERE_MOST)))
}

pub fn where_chip(
    computer: impl Fn() -> Option<SharedString> + Copy + 'static,
    names: impl Fn() -> Vec<SharedString> + Copy + 'static,
    branch: impl Fn() -> Option<SharedString> + Copy + 'static,
) -> ButtonElement {
    let spoken = move || {
        let (folders, branch, on) = (chosen(&names()), spoken_branch(branch()), spoken_on(computer()));
        tr_args("app.ui_chip.where_foldersbranchon", &[("folders", &folders), ("branch", &branch), ("on", &on)])
    };
    let none = computed(move || names().is_empty());
    // The character's hands and bench leave it a margin that a glyph does not have.
    let lead = dynamic(move || if none.get() { character(16.0) } else { icon(Icon::Folder, 13.0) }.into_element());
    scope_menu_chip(Some(lead.into_element()), place_named(computer, names, branch), spoken).max_w(px(WHERE_MOST))
}

/// Clears the chosen folders inside `where_chip_group` in one tap so the next session runs without a project.
fn clear_where_chip() -> ButtonElement {
    let touch = !is_desktop();
    let height = tray_chip_height();
    let width = if touch { height } else { height - 2.0 };
    let v_slop = if touch { ((room::touch_target() - height) / 2.0).max(0.0) } else { 0.0 };
    let h_slop = if touch { ((room::touch_target() - width) / 2.0).max(0.0) } else { 0.0 };
    nsh_base::button()
        .h(px(height))
        .w(px(width))
        .when(touch, |b| {
            b.hit_slop(EdgeInsets { top: px(v_slop), right: px(h_slop), bottom: px(v_slop), left: px(h_slop) })
        })
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(crate::ui::paint::CORNER_SM)
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .active(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .focus_visible(focus_ring)
        .accessibility_label(tr("app.ui_chip.switch_to_no_project"))
        .child(hint_on(tr("app.ui_chip.switch_to_no_project"), Placement::Top))
        .child(icon(Icon::Close, 11.5))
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
            .child(view().w(px(1.0)).h(px(11.0)).flex_shrink_0().bg(|| theme().border.opacity(0.75)))
            .child(clear_where_chip().on_press(on_clear).nav_focus_scoped(NavZone::Session, 2, 25, false, move || {
                on_clear();
                true
            }))
    });
    view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .rounded(crate::ui::paint::CORNER_SM)
        .child(trigger)
        .child(clear)
}

/// Where the next session's work goes, beside the folders it goes in: a branch, and whether it is
/// the folder's own or a new one in a folder of its own.
pub fn branch_chip(
    says: impl Fn() -> SharedString + Copy + 'static,
    spoken: impl Fn() -> SharedString + 'static,
) -> ButtonElement {
    scope_menu_chip(Some(icon(Icon::Branch, 12.0).into_element()), scope_one_line(says).max_w(px(BRANCH_MOST)), spoken)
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
    pub(super) fn glyph(self) -> Icon {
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

    pub(super) fn chip_bg(self) -> AdaptiveColor {
        match self {
            Self::Conflicts | Self::AwaitingApproval => tokens::ink(Ink::AttentionWash),
            Self::Failed => tokens::ink(Ink::DangerWash),
            _ => theme().background.opacity(0.0),
        }
    }

    pub(super) fn chip_fg(self) -> AdaptiveColor {
        match self {
            Self::Conflicts | Self::AwaitingApproval => tokens::ink(Ink::AttentionText),
            Self::Failed => GitHubTone::Danger.fg(),
            _ => theme().muted_foreground,
        }
    }

    pub(super) fn glyph_fg(self) -> AdaptiveColor {
        match self {
            Self::Conflicts | Self::AwaitingApproval => tokens::ink(Ink::AttentionText),
            _ => self.tone().fg(),
        }
    }
}

/// Compact visual height for tinted chips under the Line (`pull_request_chip`, `running_chip`),
/// using [`Size::Xs`] so filled chips stay sleek on iPad, iPhone, Android, and desktop while
/// [`tray_chip_hit_slop`] preserves full platform touch targets.
pub(super) fn tray_chip_height() -> f32 {
    Size::Xs.height()
}

pub(super) fn tray_chip_hit_slop(height: f32) -> EdgeInsets {
    if is_desktop() {
        return EdgeInsets::all(px(0.0));
    }
    let reach = ((room::touch_target() - height) / 2.0).max(0.0);
    EdgeInsets { top: px(reach), bottom: px(reach), ..Default::default() }
}

/// The session's pull request, under the Line opposite where it runs: what it says, its GitHub
/// status glyph and tone, and pressed, the pull request in Icebow's own GitHub view.
pub fn pull_request_chip(
    status: impl Fn() -> PullRequestChipStatus + Copy + 'static,
    says: impl Fn() -> SharedString + Copy + 'static,
) -> ButtonElement {
    let spoken = move || tr_args("app.ui_chip.pull_request_state", &[("state", &says())]);
    let height = tray_chip_height();
    nsh_base::button()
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
        .bg(move || status().chip_bg())
        .text_color(move || status().chip_fg())
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .active(|s| s.bg(|| theme().border.opacity(0.65)).text_color(crate::ui::paint::FOREGROUND))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .child(
            view()
                .flex_shrink_0()
                .text_color(move || status().glyph_fg())
                .child(icon_of(move || status().glyph(), 13.0)),
        )
        .child(scope_one_line(says).tabular_nums())
}

/// Visual tone for the compact sidecar shortcut chip under the Line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidecarChipTone {
    /// Sidecars exist and are idle/done.
    Quiet,
    /// At least one bound sidecar finished a reply while collapsed or while viewing another session.
    Unread,
    /// At least one bound sidecar is actively working.
    Live,
    /// At least one bound sidecar needs attention or approval.
    Attention,
    /// Bound sidecars live on an offline paired computer.
    Offline,
}

impl SidecarChipTone {
    fn chip_bg(self, viewing: bool) -> AdaptiveColor {
        match self {
            Self::Attention => tokens::ink(Ink::AttentionWash),
            Self::Live | Self::Unread => tokens::ink(Ink::LiveWash),
            Self::Quiet | Self::Offline if viewing => theme().muted,
            Self::Quiet | Self::Offline => theme().background.opacity(0.0),
        }
    }

    fn chip_fg(self, viewing: bool) -> AdaptiveColor {
        match self {
            Self::Attention => tokens::ink(Ink::AttentionText),
            Self::Live | Self::Unread => theme().foreground,
            Self::Quiet if viewing => theme().foreground,
            Self::Quiet => theme().muted_foreground,
            Self::Offline => theme().muted_foreground.opacity(0.75),
        }
    }

    fn dot_color(self) -> Option<AdaptiveColor> {
        match self {
            Self::Attention => Some(tokens::ink(Ink::Attention)),
            Self::Live | Self::Unread => Some(tokens::ink(Ink::Live)),
            Self::Quiet | Self::Offline => None,
        }
    }
}

/// Compact 1-tap sidecar chip under the Line (matching `pull_request_chip` and `running_chip`):
/// shows the provider glyph, optional live/unread/attention indicator, and `@handle` (or `@handle +N`).
pub fn sidecar_chip(
    agent: impl Fn() -> SharedString + Copy + 'static,
    says: impl Fn() -> SharedString + Copy + 'static,
    detail: impl Fn() -> SharedString + Copy + 'static,
    tone: impl Fn() -> SidecarChipTone + Copy + 'static,
    viewing: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    let spoken = move || {
        let what = says();
        let extra = detail();
        if extra.is_empty() {
            tr_args("app.ui_chip.sidecar_what", &[("what", &what)])
        } else {
            tr_args("app.ui_chip.sidecar_what_extra", &[("what", &what), ("extra", &extra)])
        }
    };
    let height = tray_chip_height();
    let indicator = dynamic(move || match tone() {
        SidecarChipTone::Live => view()
            .size(px(11.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .child(crisp_ring(Ink::Live, 11.0))
            .into_element(),
        SidecarChipTone::Attention | SidecarChipTone::Unread => view()
            .size(px(6.0))
            .rounded_full()
            .flex_shrink_0()
            .bg(move || tone().dot_color().unwrap_or_else(|| theme().muted_foreground))
            .into_element(),
        SidecarChipTone::Quiet | SidecarChipTone::Offline => view().hidden().into_element(),
    });
    let glyph = view().flex_shrink_0().child(icon_of(
        move || {
            let name = agent();
            if name.is_empty() { Icon::At } else { Icon::of_agent(&name) }
        },
        13.0,
    ));
    let mut chip = nsh_base::button()
        .h(px(height))
        .hit_slop(tray_chip_hit_slop(height))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .max_w(px(if is_desktop() { 200.0 } else { 160.0 }))
        .items_center()
        .gap_1p5()
        .px_2()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(move || tone().chip_bg(viewing()))
        .text_color(move || tone().chip_fg(viewing()))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .active(|s| s.bg(|| theme().border.opacity(0.65)).text_color(crate::ui::paint::FOREGROUND))
        .focus_visible(focus_ring)
        .selected(viewing)
        .accessibility_label(move || Some(spoken()))
        .child(indicator)
        .child(glyph)
        .child(scope_mono_line(says));
    if is_desktop() {
        chip = chip.child(
            hint_with_detail(says, detail, Placement::Top, Some("sidecar-chip-tooltip"))
                .disabled(move || says().is_empty()),
        );
    }
    chip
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

fn agent_chip_tip(agent: &str, model: &str, effort: &str) -> (SharedString, SharedString) {
    if model.is_empty() {
        return (SharedString::from(agent.to_owned()), SharedString::default());
    }
    let title = SharedString::from(unpraised(model).to_owned());
    let detail = match (!agent.is_empty(), !effort.is_empty()) {
        (true, true) => SharedString::from(format!("{agent} \u{00b7} {effort}")),
        (true, false) => SharedString::from(agent.to_owned()),
        (false, true) => SharedString::from(effort.to_owned()),
        (false, false) => SharedString::default(),
    };
    (title, detail)
}

/// The agent, its model, and its reasoning/effort level (when offered), flat in the Line beside
/// its `+`, staying visibly active while its picker is open.
pub fn agent_chip(
    agent: impl Fn() -> SharedString + Copy + 'static,
    model: impl Fn() -> SharedString + Copy + 'static,
    effort: impl Fn() -> SharedString + Copy + 'static,
    rank: impl Fn() -> Option<(usize, usize)> + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    let spoken = agent_spoken(agent, model, effort);
    let mut chip = menu_chip(
        Some(icon_of(move || Icon::of_agent(&agent()), 14.0).into_element()),
        model_and_effort(agent, model, effort, rank),
        spoken,
    )
    .min_w(px(LEAST_AGENT))
    .max_w(px(AGENT_MOST))
    .selected(open)
    .style_when(open, |s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND));
    if is_desktop() {
        chip = chip.child(agent_tip(agent, model, effort).disabled(open));
    }
    chip
}

/// The agent, its model and its effort as [`agent_chip`] shows them, only to be read: for a session
/// whose settings are not changed here.
pub fn agent_mark(
    agent: impl Fn() -> SharedString + Copy + 'static,
    model: impl Fn() -> SharedString + Copy + 'static,
    effort: impl Fn() -> SharedString + Copy + 'static,
    rank: impl Fn() -> Option<(usize, usize)> + Copy + 'static,
) -> View {
    view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .px_2()
        .accessible(true)
        .label(agent_spoken(agent, model, effort))
        .text_color(crate::ui::paint::MUTED_FG)
        .child(view().flex_shrink_0().child(icon_of(move || Icon::of_agent(&agent()), 14.0)))
        .child(model_and_effort(agent, model, effort, rank))
        .when(is_desktop(), |v| v.child(agent_tip(agent, model, effort)))
}

fn agent_tip(
    agent: impl Fn() -> SharedString + Copy + 'static,
    model: impl Fn() -> SharedString + Copy + 'static,
    effort: impl Fn() -> SharedString + Copy + 'static,
) -> nsh_base::TooltipElement {
    let tip = move || agent_chip_tip(&agent(), &model(), &effort());
    hint_with_detail(move || tip().0, move || tip().1, Placement::Top, Some("agent-chip-tooltip"))
}

/// The model, or the agent until its model is known, and its effort. Where there is little room
/// the model's name gives way.
fn model_and_effort(
    agent: impl Fn() -> SharedString + Copy + 'static,
    model: impl Fn() -> SharedString + Copy + 'static,
    effort: impl Fn() -> SharedString + Copy + 'static,
    rank: impl Fn() -> Option<(usize, usize)> + Copy + 'static,
) -> View {
    let says = move || match model() {
        model if model.is_empty() => agent(),
        model => SharedString::from(unpraised(&model).to_owned()),
    };
    let has_effort = move || !model().is_empty() && !effort().is_empty();
    let detail = when(has_effort, move || {
        view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .child(label("\u{00b7}", Type::Meta).text_color(|| theme().muted_foreground.opacity(0.65)))
            .child(effort_bars(rank))
            .child(label(effort, Type::Meta).number_of_lines(1).max_w(px(96.0)).text_color(crate::ui::paint::MUTED_FG))
    });
    view().flex_row().flex_shrink(1.0).min_w(px(0.0)).items_center().gap_1().child(one_line(says)).child(detail)
}

pub fn agent_spoken(
    agent: impl Fn() -> SharedString + Copy + 'static,
    model: impl Fn() -> SharedString + Copy + 'static,
    effort: impl Fn() -> SharedString + Copy + 'static,
) -> impl Fn() -> SharedString + Copy + 'static {
    move || match (agent(), model(), effort()) {
        (agent, model, _) if model.is_empty() => tr_args("app.ui_chip.agent_agent", &[("agent", &agent)]),
        (agent, model, effort) if effort.is_empty() => {
            tr_args("app.ui_chip.agent_agent_model", &[("agent", &agent), ("model", &model)])
        }
        (agent, model, effort) => tr_args(
            "app.ui_chip.agent_agent_model_effort",
            &[("agent", &agent), ("model", &model), ("effort", &effort)],
        ),
    }
}

/// Quiet borderless inline option chip used in the `@provider` sidecar route bar (Model / Access).
pub fn sidecar_option_chip(
    text: impl Fn() -> SharedString + Copy + 'static,
    spoken: impl Fn() -> SharedString + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    let scale = motion::press_scale(false);
    let body = label(text, Type::Meta)
        .font_weight(FontWeight::MEDIUM)
        .number_of_lines(1)
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .text_color(crate::ui::paint::FOREGROUND);
    menu_chip(None, body, spoken)
        .pl_1p5()
        .pr_1p5()
        .max_w(px(ROLE_AGENT_MOST))
        .active(move |s| s.bg(|| theme().border.opacity(0.45)).text_color(crate::ui::paint::FOREGROUND).scale(scale))
        .selected(open)
        .style_when(open, |s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
}

const LEAST_AGENT: f32 = 92.0;
const AGENT_MOST: f32 = 340.0;
const ROLE_AGENT_MOST: f32 = 260.0;
const WHERE_MOST: f32 = 360.0;

/// Compact menu chip sized for the bottom composer context strip (`24px` desktop, `28px` mobile
/// with full platform touch targets via `hit_slop`).
fn scope_menu_chip<D>(
    lead: Option<AnyElement>,
    body: impl IntoChild<D>,
    spoken: impl Fn() -> SharedString + 'static,
) -> ButtonElement {
    let height = tray_chip_height();
    nsh_base::button()
        .h(px(height))
        .hit_slop(tray_chip_hit_slop(height))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1()
        .pl_1p5()
        .pr_1p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .child(lead.map(|lead| view().flex_shrink_0().child(lead)))
        .child(body)
        .child(view().flex_shrink_0().opacity(0.75).child(icon(Icon::ChevronDown, 11.0)))
}

/// A chip that opens a menu: its glyph, what it says, and a chevron.
fn menu_chip<D>(
    lead: Option<AnyElement>,
    body: impl IntoChild<D>,
    spoken: impl Fn() -> SharedString + 'static,
) -> ButtonElement {
    let phone = !is_desktop() && !room::panes();
    let height = if phone { tray_chip_height() } else { room::small() };
    nsh_base::button()
        .h(px(height))
        .when(phone, |b| b.hit_slop(tray_chip_hit_slop(height)))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .pl_2()
        .pr_1p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .child(lead.map(|lead| view().flex_shrink_0().child(lead)))
        .child(body)
        .child(view().flex_shrink_0().child(icon(Icon::ChevronDown, 12.0)))
}

pub fn worktree_check(
    checked: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(bool) + 'static,
) -> impl IntoElement {
    let height = tray_chip_height();
    let on_change = Rc::new(on_change);
    let on_nav = Rc::clone(&on_change);
    nsh_base::checkbox()
        .checked(checked)
        .on_change(move |apart: &bool| on_change(*apart))
        .nav_focus_scoped(NavZone::Session, 2, 30, false, move || {
            on_nav(!untracked(checked));
            true
        })
        .h(px(height))
        .hit_slop(tray_chip_hit_slop(height))
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1p5()
        .px_1p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .focus_visible(focus_ring)
        .accessibility_hint(|| Some(tr("app.ui_chip.works_on_a_branch_in_a_folder_of_its_own")))
        .indicator_style(|s| {
            s.size(px(13.0))
                .items_center()
                .justify_center()
                .rounded(px(3.0))
                .border_1()
                .border_color(crate::ui::paint::MUTED_FG)
                .checked(|s| s.bg(crate::ui::paint::PRIMARY).border_color(crate::ui::paint::PRIMARY))
        })
        .indicator(when(checked, || view().text_color(crate::ui::paint::PRIMARY_FG).child(icon(Icon::Check, 9.5))))
        .child(label(Tr("app.ui_chip.worktree"), Type::Meta).number_of_lines(1))
}

/// A labelled checkbox with a comfortable touch target, matching Icebow's subtle option controls.
pub fn check_option(
    title: impl Into<SharedString>,
    checked: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(bool) + 'static,
) -> impl IntoElement {
    let title = title.into();
    let on_change = Rc::new(on_change);
    let on_nav = Rc::clone(&on_change);
    nsh_base::checkbox()
        .checked(checked)
        .on_change(move |value: &bool| on_change(*value))
        .nav_focus_in_scope(2, 100, false, move || {
            on_nav(!untracked(checked));
            true
        })
        .h(px(room::small()))
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .px_2()
        .rounded(crate::ui::paint::CORNER_SM)
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.text_color(crate::ui::paint::FOREGROUND))
        .focus_visible(focus_ring)
        .indicator_style(|s| {
            s.size(px(16.0))
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .border_1()
                .border_color(crate::ui::paint::MUTED_FG)
                .checked(|s| s.bg(crate::ui::paint::PRIMARY).border_color(crate::ui::paint::PRIMARY))
        })
        .indicator(when(checked, || view().text_color(crate::ui::paint::PRIMARY_FG).child(icon(Icon::Check, 11.0))))
        .child(label(title, Type::Step).number_of_lines(1))
}

/// Quiet single-line subtitle for the phone session navigation bar showing where the session
/// runs (project and branch, with the branch yielding first when space is tight).
#[cfg(test)]
pub fn place_subtitle(
    names: impl Fn() -> Vec<SharedString> + Copy + 'static,
    branch: impl Fn() -> Option<SharedString> + Copy + 'static,
) -> View {
    place_subtitle_with_schedule(names, || false, branch)
}

/// Like [`place_subtitle`], with an optional quiet `· [CalendarClock] Scheduled` indicator when
/// the session is a project-scoped or plugin-owned scheduled run.
pub fn place_subtitle_with_schedule(
    names: impl Fn() -> Vec<SharedString> + Copy + 'static,
    scheduled: impl Fn() -> bool + Copy + 'static,
    branch: impl Fn() -> Option<SharedString> + Copy + 'static,
) -> View {
    let says = move || {
        let base = place_mark_spoken(None, &names(), branch());
        if scheduled() {
            format!("{base}, {}", crate::i18n::tr_string("app.session_row.scheduled")).into()
        } else {
            base
        }
    };
    let sched_mark = when(scheduled, move || {
        view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap_0p5()
            .child(label("\u{00b7}", Type::Micro).flex_shrink_0())
            .child(icon(Icon::CalendarClock, 10.5).flex_shrink_0())
            .child(label(|| crate::i18n::tr("app.session_row.scheduled"), Type::Micro).number_of_lines(1))
    });
    let checked_out = when(
        move || branch().is_some(),
        move || {
            view()
                .flex_row()
                .flex_shrink(room::GIVES_WAY)
                .min_w(px(BRANCH_LEAST))
                .items_center()
                .gap_0p5()
                .child(icon(Icon::Branch, 10.0).flex_shrink_0())
                .child(
                    label(move || branch().unwrap_or_default(), Type::Micro)
                        .number_of_lines(1)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .max_w(px(110.0)),
                )
        },
    );
    view()
        .test_id("session-bar-subtitle")
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1()
        .text_color(crate::ui::paint::MUTED_FG)
        .accessible(true)
        .label(says)
        .child(
            label(move || chosen(&names()), Type::Micro)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .max_w(px(150.0)),
        )
        .child(sched_mark)
        .child(checked_out)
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
        .h(px(tray_chip_height()))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .px_1p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .text_color(crate::ui::paint::MUTED_FG)
        .accessible(true)
        .label(says)
        .child(place_named(computer, names, branch))
}

/// Interactive open-session place chip: looks as quiet as `place_mark` at rest while inviting a
/// click or tap to add or remove extra context folders on the active session. The git branch is
/// rendered outside this button via [`branch_mark`] so clicking the folder picker never includes
/// the branch.
pub fn session_place_chip(
    computer: impl Fn() -> Option<SharedString> + Copy + 'static,
    names: impl Fn() -> Vec<SharedString> + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    let height = tray_chip_height();
    let scale = motion::press_scale(false);
    let says = move || {
        tr_args("app.ui_chip.name_add_or_remove_folders", &[("name", &place_mark_spoken(computer(), &names(), None))])
    };
    nsh_base::button()
        .test_id("session-place-chip")
        .h(px(height))
        .hit_slop(tray_chip_hit_slop(height))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1()
        .px_1p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .active(move |s| s.bg(|| theme().border.opacity(0.45)).text_color(crate::ui::paint::FOREGROUND).scale(scale))
        .selected(open)
        .style_when(open, |s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(says()))
        .child(
            scope_one_line(move || on(computer(), chosen(&names())))
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .max_w(px(BRANCH_MOST)),
        )
        .child(view().flex_shrink_0().opacity(0.75).child(icon(Icon::ChevronDown, 11.0)))
}

/// Quiet, non-interactive git branch label placed beside [`session_place_chip`] so the branch stays
/// visible without extending the folder picker's clickable target.
pub fn branch_mark(branch: impl Fn() -> Option<SharedString> + Copy + 'static) -> impl IntoElement {
    let height = tray_chip_height();
    when(
        move || branch().is_some(),
        move || {
            view()
                .test_id("session-branch-mark")
                .h(px(height))
                .flex_row()
                .flex_shrink(room::GIVES_WAY)
                .min_w(px(BRANCH_LEAST))
                .items_center()
                .gap_1()
                .px_1p5()
                .text_color(|| theme().muted_foreground.opacity(0.84))
                .accessible(true)
                .label(move || tr_args("app.ui_chip.branch_name", &[("name", &branch().unwrap_or_default())]))
                .child(icon(Icon::Branch, 12.0).flex_shrink_0())
                .child(scope_mono_line(move || branch().unwrap_or_default()).max_w(px(BRANCH_MOST)))
        },
    )
}

fn place_mark_spoken(
    computer: Option<SharedString>,
    names: &[SharedString],
    branch: Option<SharedString>,
) -> SharedString {
    let folders = match names {
        [] => tr_string("app.ui_chip.runs_in_no_folder"),
        several => tr_args_string("app.ui_chip.runs_in_folder", &[("folder", &chosen(several))]),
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
        Running::Task => blinking_terminal(Ink::Live, 13.0),
        Running::Server => radar_beacon(Ink::Success, 13.0),
        Running::Checks => crisp_ring(Ink::Live, 13.0),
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
        SharedString::from(format!("{}, {}{lasted}", crate::i18n::tr_or_literal(name), says()))
    };
    let how_long = move || SharedString::from(format!("\u{b7} {}", lasted().unwrap_or_default()));
    let words = view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .gap(px(SPACE))
        .child(strong(says).flex_shrink(1.0).min_w(px(0.0)))
        .child(when(move || lasted().is_some(), move || strong(how_long).flex_shrink_0()));
    let height = tray_chip_height();
    nsh_base::button()
        .bind_motion(&arrives)
        .h(px(height))
        .hit_slop(tray_chip_hit_slop(height))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .pl_2()
        .pr_2()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(|| tokens::ink(Ink::LiveWash))
        .text_color(crate::ui::paint::FOREGROUND)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::BORDER))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .child(view().size(px(13.0)).flex_shrink_0().items_center().justify_center().child(running_mark(running)))
        .child(words)
}

/// Compact background-task chip under the Line: blinking terminal glyph, short `"Background"`
/// (or `"Background (N)"`) label, and elapsed duration, with the full task name(s) in a desktop
/// hover tooltip and screen-reader label (`spoken_tasks` names every running task).
pub fn background_chip(
    says: impl Fn() -> SharedString + Copy + 'static,
    lasted: impl Fn() -> Option<SharedString> + Copy + 'static,
    tip_title: impl Fn() -> SharedString + Copy + 'static,
    tip_detail: impl Fn() -> SharedString + Copy + 'static,
    spoken_tasks: impl Fn() -> SharedString + Copy + 'static,
) -> ButtonElement {
    let spoken = move || {
        let lasted = lasted().map(|lasted| format!(" \u{b7} {lasted}")).unwrap_or_default();
        let names = spoken_tasks();
        if names.is_empty() {
            SharedString::from(format!("{}{lasted}", says()))
        } else {
            SharedString::from(format!("{}{lasted}, {names}", says()))
        }
    };
    let mut chip = running_chip(Running::Task, "app.screens_tray.in_the_background", says, lasted)
        .accessibility_label(move || Some(spoken()));
    if is_desktop() {
        chip = chip.child(
            hint_with_detail(tip_title, tip_detail, Placement::Top, Some("background-chip-tooltip"))
                .disabled(move || tip_title().is_empty()),
        );
    }
    chip
}

fn strong(says: impl Fn() -> SharedString + 'static) -> Text {
    label(says, Type::Meta).font_weight(STRONG).number_of_lines(1).tabular_nums()
}

pub fn suggestion(content: impl IntoReactive<SharedString>) -> ButtonElement {
    nsh_base::button()
        .self_start()
        .px_3()
        .py_1p5()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .text_color(crate::ui::paint::FOREGROUND)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.border_color(crate::ui::paint::MUTED_FG))
        .active(|s| s.bg(crate::ui::paint::MUTED))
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
    fn agent_chip_tooltip_formats_full_model_with_agent_and_effort_details() {
        assert_eq!(
            agent_chip_tip("OpenCode", "OpenCode Go / DeepSeek V4.1 Flash 1214", "High"),
            (
                SharedString::from("OpenCode Go / DeepSeek V4.1 Flash 1214"),
                SharedString::from("OpenCode \u{00b7} High"),
            )
        );
        assert_eq!(
            agent_chip_tip("Claude Code", "Claude Opus 4.6 (recommended)", ""),
            (SharedString::from("Claude Opus 4.6"), SharedString::from("Claude Code"))
        );
        assert_eq!(agent_chip_tip("OpenCode", "", "High"), (SharedString::from("OpenCode"), SharedString::default()));
    }

    #[component]
    fn TrayChipHarness() -> impl IntoElement {
        let body = move || {
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    pull_request_chip(|| PullRequestChipStatus::Conflicts, || "PR #401 \u{b7} Conflicts".into())
                        .test_id("pr-chip"),
                )
                .child(
                    running_chip(Running::Checks, "Checks", || "PR #401 \u{b7} Running".into(), || None)
                        .test_id("run-chip"),
                )
                .child(
                    sidecar_chip(
                        || "Claude Code".into(),
                        || "@claude".into(),
                        || "Working \u{b7} Claude Code \u{b7} Read-only".into(),
                        || SidecarChipTone::Live,
                        || false,
                    )
                    .test_id("sidecar-chip"),
                )
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
        } else {
            body().into_element()
        }
    }

    #[test]
    fn tray_chips_stay_compact_with_full_mobile_touch_targets() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        for (os, width, expected_h, min_hit) in [
            (Os::MacOs, 900.0, 24.0, 24.0),
            (Os::MacOs, 420.0, 28.0, 28.0),
            (Os::Ios, 1024.0, 28.0, 44.0),
            (Os::Ios, 390.0, 28.0, 44.0),
            (Os::Android, 400.0, 28.0, 48.0),
        ] {
            let mut config = EngineConfig::new(Root::of::<TrayChipHarness>());
            config.environment.os = os;
            config.viewport = nsh_core::Size::new(Points(width), Points(600.0));
            let mut app = Headless::start(config).unwrap();
            app.wait_for("id:pr-chip").unwrap();
            for id in ["id:pr-chip", "id:run-chip", "id:sidecar-chip"] {
                let size = app.screen().layout(id).unwrap().unwrap().bounds.size;
                assert!(
                    (size.height.0 - expected_h).abs() < 0.5,
                    "{os:?}@{width} {id} visual height should be {expected_h}, got {}",
                    size.height.0
                );
                if os != Os::MacOs {
                    let reach = ((min_hit - size.height.0) / 2.0).max(0.0);
                    let hit_h = size.height.0 + 2.0 * reach;
                    assert!(
                        size.width.0 >= min_hit && hit_h >= min_hit,
                        "{os:?}@{width} {id} hit target should be >= {min_hit}, got {}x{hit_h}",
                        size.width.0
                    );
                }
            }
        }
    }

    #[test]
    fn scope_chips_share_compact_height_across_desktop_and_mobile() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn ScopeStripHarness() -> impl IntoElement {
            let body = move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap_0p5()
                    .child(computer_mark(|| "This Mac".into(), false))
                    .child(scope_divider())
                    .child(session_place_chip(|| None, || vec!["Icebow".into()], || false))
                    .child(scope_divider())
                    .child(branch_mark(|| Some("w-txhw8x".into())))
                    .child(scope_divider())
                    .child(
                        sidecar_chip(
                            || "Antigravity".into(),
                            || "@agy".into(),
                            || "Ready".into(),
                            || SidecarChipTone::Quiet,
                            || false,
                        )
                        .test_id("scope-sidecar"),
                    )
            };
            if is_desktop() {
                nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
            } else {
                body().into_element()
            }
        }

        for (os, width, expected_h) in [(Os::MacOs, 900.0, 24.0), (Os::Ios, 390.0, 28.0)] {
            let mut config = EngineConfig::new(Root::of::<ScopeStripHarness>());
            config.environment.os = os;
            config.viewport = nsh_core::Size::new(Points(width), Points(600.0));
            let mut app = Headless::start(config).unwrap();
            app.wait_for("id:computer-mark").unwrap();
            for id in ["id:computer-mark", "id:session-place-chip", "id:session-branch-mark", "id:scope-sidecar"] {
                let bounds = app.screen().layout(id).unwrap().unwrap().bounds;
                assert!(
                    (bounds.size.height.0 - expected_h).abs() < 0.5,
                    "{os:?}@{width} {id} height should be {expected_h}, got {}",
                    bounds.size.height.0
                );
            }
        }
    }

    #[test]
    fn a_long_branch_gives_way_to_the_projects_name_and_never_to_its_glyph_alone() -> Result<(), String> {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn Subtitle() -> impl IntoElement {
            view().w(px(84.0)).flex_row().child(place_subtitle(
                || vec!["tide-tables".into()],
                || Some("feature/every-harbour-on-the-coast".into()),
            ))
        }

        let mut config = EngineConfig::new(Root::of::<Subtitle>());
        config.environment.os = Os::Ios;
        config.viewport = nsh_core::Size::new(Points(390.0), Points(200.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:session-bar-subtitle")?;
        let of = |app: &Headless, what: &str| {
            let laid = app.screen().layout(what)?.ok_or_else(|| format!("{what} is not laid out"))?;
            Ok::<_, String>(laid.bounds)
        };
        let all = of(&app, "id:session-bar-subtitle")?;
        let branch = of(&app, "text:/^feature/")?;
        assert!(all.size.width.0 <= 84.0, "it fits its room: {all:?}");
        assert!(branch.size.width.0 >= 20.0, "some of the branch's name shows: {branch:?}");
        assert!(branch.origin.x.0 + branch.size.width.0 <= all.origin.x.0 + all.size.width.0 + 0.5, "{branch:?}");
        Ok(())
    }
}
