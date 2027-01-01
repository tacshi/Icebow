//! Keyed list item model and row/shortcut rendering for the Command Palette.

use super::*;

#[derive(Clone, PartialEq, Eq)]
pub(super) enum PaletteListItem {
    Header {
        key: String,
        section: Section,
        first: bool,
        total_sessions: usize,
        total_repos: usize,
        mode: Mode,
        query_empty: bool,
    },
    Divider(String),
    Row {
        index: usize,
        entry: Box<Entry>,
        shortcut: SharedString,
        reserve_repo_shortcut: bool,
        narrow: bool,
    },
}

impl PaletteListItem {
    pub(super) fn each_key(&self) -> String {
        match self {
            Self::Header { key, .. } | Self::Divider(key) => key.clone(),
            Self::Row { entry, shortcut, reserve_repo_shortcut, narrow, .. } => {
                format!("row:{}:{}:{}:{}", entry.key, shortcut, *reserve_repo_shortcut as u8, *narrow as u8)
            }
        }
    }

    pub(super) fn row_index(&self) -> usize {
        match self {
            Self::Row { index, .. } => *index,
            _ => usize::MAX,
        }
    }
}

fn shortcut_cap(shortcut: SharedString) -> View {
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .min_w(px(26.0))
        .h(px(22.0))
        .px_1p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::BACKGROUND)
        .child(mono(shortcut, Type::Micro).text_color(crate::ui::paint::MUTED_FG))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_row(
    index: usize,
    entry: Entry,
    shortcut: SharedString,
    row_ref: &ElementRef,
    active: impl Fn() -> bool + Copy + 'static,
    reserve_repo_shortcut: bool,
    mobile: bool,
    narrow: bool,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let base = crate::ui::pressable()
        .element_ref(row_ref)
        .test_id(&format!("palette-row-{index}"))
        .flex_row()
        .items_center()
        .gap_2p5()
        .when(mobile, |v| v.px_3().py_2().min_h(px(crate::ui::touch_target())))
        .when(!mobile, |v| v.px_2p5().py_1p5())
        .rounded(crate::ui::paint::CORNER_MD)
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .style_when(active, |s| s.bg(crate::ui::paint::SELECTION))
        .selected(active)
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .on_press(on_press);

    if let EntryKind::CloudRepo { remote, .. } = entry.kind {
        let shortcut_view = if !shortcut.is_empty() {
            shortcut_cap(shortcut)
        } else if reserve_repo_shortcut {
            view().flex_shrink_0().w(px(26.0))
        } else {
            view()
        };
        return base
            .child(forge_tile(remote.kind))
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap_0p5()
                    .child(label(entry.title, Type::Step).number_of_lines(1).text_color(crate::ui::paint::FOREGROUND))
                    .child(
                        label(entry.subtitle, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG),
                    ),
            )
            .child(shortcut_view)
            .into_element();
    }

    if let EntryKind::Project { name, path, computer, other_computers, .. } = entry.kind {
        let mark = project_mark(&SharedString::from(name.clone()), if mobile { 22.0 } else { 20.0 });
        let spoken = if other_computers > 0 {
            tr_args(
                "app.screens_palette.new_session_in_name_computer",
                &[("name", &name), ("computer", &crate::desk::merged_subtitle(&computer, other_computers))],
            )
        } else {
            tr_args("app.screens_palette.new_session_in_name_computer", &[("name", &name), ("computer", &computer)])
        };
        let trailing = if !shortcut.is_empty() && !mobile {
            Some(shortcut_cap(shortcut))
        } else if reserve_repo_shortcut {
            Some(view().flex_shrink_0().min_w(px(26.0)))
        } else {
            None
        };
        if narrow {
            return base
                .accessibility_label(spoken)
                .child(mark)
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap_0p5()
                        .child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1))
                        .child(
                            label(entry.subtitle, Type::Meta).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG),
                        ),
                )
                .child(trailing)
                .into_element();
        }
        let repo_name = label(name, Type::Step)
            .font_weight(STRONG)
            .number_of_lines(1)
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .max_w(px(164.0));
        let middle = if other_computers > 0 {
            label(crate::desk::other_computers_label(other_computers), Type::Meta)
                .number_of_lines(1)
                .text_color(crate::ui::paint::MUTED_FG)
                .flex_1()
                .min_w(px(0.0))
                .into_element()
        } else if path.is_empty() {
            view().flex_1().into_element()
        } else {
            path_line(path).flex_1().min_w(px(0.0)).into_element()
        };
        let host_label = label(computer, Type::Meta)
            .number_of_lines(1)
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .max_w(px(120.0))
            .text_color(crate::ui::paint::MUTED_FG);
        return base
            .accessibility_label(spoken)
            .child(mark)
            .child(repo_name)
            .child(middle)
            .child(host_label)
            .child(trailing)
            .into_element();
    }

    let dot = match entry.kind {
        EntryKind::Session { state: SessionState::Waiting, .. }
        | EntryKind::Sidecar { state: SessionState::Waiting, connected: true, .. }
        | EntryKind::RexPane { blocked: true, .. }
        | EntryKind::Screen { asking: true, .. } => Some(ink(Ink::Attention)),
        EntryKind::Session { state: SessionState::Running, .. }
        | EntryKind::Sidecar { state: SessionState::Running, connected: true, .. }
        | EntryKind::RexPane { working: true, .. } => Some(ink(Ink::Live)),
        _ => None,
    };
    let leading = match dot {
        Some(color) => view()
            .w(px(20.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .child(view().size(px(7.0)).rounded_full().bg(color))
            .into_element(),
        None => view()
            .w(px(20.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .text_color(crate::ui::paint::MUTED_FG)
            .child(entry.emblem.drawn(if mobile { 15.0 } else { 14.0 }))
            .into_element(),
    };
    let pinned_flag = matches!(entry.kind, EntryKind::Session { pinned: true, .. });
    let muted_flag = matches!(entry.kind, EntryKind::Session { muted: true, .. });
    base.child(leading)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap_0p5()
                .child(label(entry.title, Type::Step).font_weight(STRONG).number_of_lines(1))
                .child(label(entry.subtitle, Type::Meta).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG)),
        )
        .child(pinned_flag.then(|| view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Pin, 12.0))))
        .child(muted_flag.then(|| view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::BellOff, 12.0))))
        .child((!mobile && !shortcut.is_empty()).then(|| shortcut_cap(shortcut)))
        .into_element()
}
