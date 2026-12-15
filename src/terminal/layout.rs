use std::collections::HashMap;

use alton_proto::{SessionId, Shell, TerminalId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct PaneId(pub u64);

impl PaneId {
    pub(crate) fn tag(self) -> String {
        format!("pane-{}", self.0)
    }

    pub(crate) fn of_tag(tag: &str) -> Option<PaneId> {
        tag.strip_prefix("pane-")?.parse().ok().map(PaneId)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Across {
    Right,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub(crate) const WHOLE: Rect = Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 };

    fn split(self, across: Across, at: f32) -> (Rect, Rect) {
        match across {
            Across::Right => {
                let first = self.w * at;
                (Rect { w: first, ..self }, Rect { x: self.x + first, w: self.w - first, ..self })
            }
            Across::Down => {
                let first = self.h * at;
                (Rect { h: first, ..self }, Rect { y: self.y + first, h: self.h - first, ..self })
            }
        }
    }

    fn middle(self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Pane { id: PaneId, shell: Option<TerminalId> },
    Split { across: Across, at: f32, first: Box<Node>, second: Box<Node> },
}

impl Node {
    fn panes(&self, rect: Rect, into: &mut Vec<(PaneId, Option<TerminalId>, Rect)>) {
        match self {
            Node::Pane { id, shell } => into.push((*id, shell.clone(), rect)),
            Node::Split { across, at, first, second } => {
                let (one, two) = rect.split(*across, *at);
                first.panes(one, into);
                second.panes(two, into);
            }
        }
    }

    fn dividers(&self, rect: Rect, path: &mut Vec<bool>, into: &mut Vec<Divider>) {
        if let Node::Split { across, at, first, second } = self {
            let (one, two) = rect.split(*across, *at);
            into.push(Divider { path: path.clone(), across: *across, within: rect, at: *at });
            path.push(false);
            first.dividers(one, path, into);
            path.pop();
            path.push(true);
            second.dividers(two, path, into);
            path.pop();
        }
    }

    fn contains(&self, pane: PaneId) -> bool {
        match self {
            Node::Pane { id, .. } => *id == pane,
            Node::Split { first, second, .. } => first.contains(pane) || second.contains(pane),
        }
    }

    fn find(&mut self, pane: PaneId) -> Option<&mut Node> {
        match self {
            Node::Pane { id, .. } if *id == pane => Some(self),
            Node::Pane { .. } => None,
            Node::Split { first, second, .. } => first.find(pane).or_else(|| second.find(pane)),
        }
    }

    fn without(self, pane: PaneId) -> Option<Node> {
        match self {
            Node::Pane { id, .. } if id == pane => None,
            Node::Pane { .. } => Some(self),
            Node::Split { across, at, first, second } => match (first.without(pane), second.without(pane)) {
                (Some(first), Some(second)) => {
                    Some(Node::Split { across, at, first: Box::new(first), second: Box::new(second) })
                }
                (one, two) => one.or(two),
            },
        }
    }

    fn at_path(&mut self, path: &[bool]) -> Option<&mut Node> {
        match (path.split_first(), self) {
            (None, node) => Some(node),
            (Some((second, rest)), Node::Split { first, second: other, .. }) => {
                if *second {
                    other.at_path(rest)
                } else {
                    first.at_path(rest)
                }
            }
            (Some(_), Node::Pane { .. }) => None,
        }
    }

    fn first_pane(&self) -> PaneId {
        match self {
            Node::Pane { id, .. } => *id,
            Node::Split { first, .. } => first.first_pane(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Divider {
    pub path: Vec<bool>,
    pub across: Across,
    pub within: Rect,
    pub at: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DraftGeometry {
    pub rects: HashMap<PaneId, Rect>,
    pub dividers: HashMap<Vec<bool>, Divider>,
}

pub(crate) fn clamp_split_share(at: f32) -> f32 {
    at.clamp(LEAST_SHARE, 1.0 - LEAST_SHARE)
}

#[derive(Debug, Clone, PartialEq)]
struct Tab {
    root: Node,
    focus: PaneId,
    pinned: bool,
    zoomed: Option<PaneId>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Slot {
    pub tab: usize,
    pub pane: PaneId,
    pub shell: Option<TerminalId>,
    pub rect: Rect,
    pub shown: bool,
    pub visible_in_tab: bool,
    pub focused: bool,
    pub split: bool,
    pub zoomed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TabHead {
    pub at: usize,
    pub pinned: bool,
    pub first: PaneId,
    pub panes: usize,
    pub shell: Option<TerminalId>,
    pub split_rects: Vec<(Rect, bool)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    Left,
    Right,
    Up,
    Down,
}

const LEAST_SHARE: f32 = 0.15;

/// Whether a shell has a tab while this session is in view: the person's own always, an agent's
/// only in its own session.
pub(crate) fn in_scope(shell: &Shell, scope: Option<&SessionId>) -> bool {
    !shell.agent || shell.session.as_ref().is_some_and(|session| Some(session) == scope)
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Tabs {
    tabs: Vec<Tab>,
    shown: usize,
    next: u64,
}

impl Tabs {
    fn fresh(&mut self) -> PaneId {
        self.next += 1;
        PaneId(self.next)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub(crate) fn shown(&self) -> usize {
        self.shown
    }

    pub(crate) fn focused(&self) -> Option<PaneId> {
        self.tabs.get(self.shown).map(|tab| tab.focus)
    }

    pub(crate) fn focused_shell(&self) -> Option<TerminalId> {
        let tab = self.tabs.get(self.shown)?;
        let mut all = Vec::new();
        tab.root.panes(Rect::WHOLE, &mut all);
        all.into_iter().find(|(id, ..)| *id == tab.focus).and_then(|(_, shell, _)| shell)
    }

    pub(crate) fn new_tab(&mut self) -> PaneId {
        let id = self.fresh();
        self.tabs.push(Tab { root: Node::Pane { id, shell: None }, focus: id, pinned: false, zoomed: None });
        self.shown = self.tabs.len() - 1;
        id
    }

    pub(crate) fn split(&mut self, across: Across) -> Option<PaneId> {
        let id = self.fresh();
        let tab = self.tabs.get_mut(self.shown)?;
        let node = tab.root.find(tab.focus)?;
        let before = std::mem::replace(node, Node::Pane { id, shell: None });
        *node =
            Node::Split { across, at: 0.5, first: Box::new(before), second: Box::new(Node::Pane { id, shell: None }) };
        tab.focus = id;
        tab.zoomed = None;
        Some(id)
    }

    pub(crate) fn toggle_zoom(&mut self, pane: PaneId) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.root.contains(pane)) else { return };
        if !matches!(tab.root, Node::Split { .. }) {
            tab.zoomed = None;
            return;
        }
        if tab.zoomed == Some(pane) {
            tab.zoomed = None;
        } else {
            tab.focus = pane;
            tab.zoomed = Some(pane);
        }
    }

    pub(crate) fn opened(&mut self, pane: PaneId, shell: TerminalId) -> bool {
        if self.holds(&shell) {
            return false;
        }
        for tab in &mut self.tabs {
            if let Some(Node::Pane { shell: kept, .. }) = tab.root.find(pane) {
                *kept = Some(shell);
                return true;
            }
        }
        false
    }

    fn holds(&self, shell: &TerminalId) -> bool {
        self.slots().iter().any(|slot| slot.shell.as_ref() == Some(shell))
    }

    fn waiting(&self) -> bool {
        self.slots().iter().any(|slot| slot.shell.is_none())
    }

    /// Takes in the shells the host lists, and the agent's of the session in view only: an agent
    /// shown in its tab is followed there by the next session's.
    pub(crate) fn known(&mut self, shells: &[Shell], scope: Option<&SessionId>) -> bool {
        let before = self.clone();
        let on_agent = self.tabs.get(self.shown).is_some_and(|tab| tab.pinned);
        let here: Vec<&Shell> = shells.iter().filter(|shell| in_scope(shell, scope)).collect();
        let gone: Vec<PaneId> = self
            .slots()
            .into_iter()
            .filter(|slot| slot.shell.as_ref().is_some_and(|held| here.iter().all(|shell| &shell.id != held)))
            .map(|slot| slot.pane)
            .collect();
        for pane in gone {
            self.close(pane);
        }
        let waiting = self.waiting();
        let new: Vec<&Shell> =
            here.into_iter().filter(|shell| !self.holds(&shell.id) && (shell.agent || !waiting)).collect();
        for shell in new {
            let id = self.fresh();
            let root = Node::Pane { id, shell: Some(shell.id.clone()) };
            if shell.agent {
                let at = self.tabs.iter().take_while(|tab| tab.pinned).count();
                self.tabs.insert(at, Tab { root, focus: id, pinned: true, zoomed: None });
                if self.tabs.len() > 1 && self.shown >= at {
                    self.shown += 1;
                }
            } else {
                self.tabs.push(Tab { root, focus: id, pinned: false, zoomed: None });
            }
        }
        if on_agent {
            self.show_agent();
        }
        self.shown = self.shown.min(self.tabs.len().saturating_sub(1));
        *self != before
    }

    pub(crate) fn show_agent(&mut self) {
        if self.tabs.first().is_some_and(|tab| tab.pinned) {
            self.shown = 0;
        }
    }

    pub(crate) fn close(&mut self, pane: PaneId) -> Option<TerminalId> {
        let at = self.tabs.iter().position(|tab| {
            let mut all = Vec::new();
            tab.root.panes(Rect::WHOLE, &mut all);
            all.iter().any(|(id, ..)| *id == pane)
        })?;
        let mut all = Vec::new();
        self.tabs[at].root.panes(Rect::WHOLE, &mut all);
        let shell = all.into_iter().find(|(id, ..)| *id == pane).and_then(|(_, shell, _)| shell);
        let tab = self.tabs.remove(at);
        let (focus, pinned, zoomed) = (tab.focus, tab.pinned, tab.zoomed);
        match tab.root.without(pane) {
            Some(root) => {
                let focus = if focus == pane { root.first_pane() } else { focus };
                let zoomed = zoomed.filter(|&z| z != pane && matches!(root, Node::Split { .. }));
                self.tabs.insert(at, Tab { root, focus, pinned, zoomed });
            }
            None if self.shown > at || self.shown >= self.tabs.len() => {
                self.shown = self.shown.saturating_sub(1);
            }
            None => {}
        }
        shell
    }

    pub(crate) fn has_pane(&self, pane: PaneId) -> bool {
        self.tabs.iter().any(|tab| {
            let mut all = Vec::new();
            tab.root.panes(Rect::WHOLE, &mut all);
            all.iter().any(|(id, ..)| *id == pane)
        })
    }

    pub(crate) fn close_tab(&mut self, at: usize) -> Vec<TerminalId> {
        let Some(tab) = self.tabs.get(at).filter(|tab| !tab.pinned) else { return Vec::new() };
        let mut all = Vec::new();
        tab.root.panes(Rect::WHOLE, &mut all);
        all.into_iter().filter_map(|(pane, ..)| self.close(pane)).collect()
    }

    pub(crate) fn show(&mut self, at: usize) {
        if at < self.tabs.len() {
            self.shown = at;
        }
    }

    pub(crate) fn focus(&mut self, pane: PaneId) {
        for (at, tab) in self.tabs.iter_mut().enumerate() {
            if tab.root.find(pane).is_some() {
                tab.focus = pane;
                self.shown = at;
            }
        }
    }

    pub(crate) fn focus_terminal(&mut self, terminal: &TerminalId) -> bool {
        for (at, tab) in self.tabs.iter_mut().enumerate() {
            let mut all = Vec::new();
            tab.root.panes(Rect::WHOLE, &mut all);
            if let Some((pane, ..)) = all.into_iter().find(|(_, shell, _)| shell.as_ref() == Some(terminal)) {
                tab.focus = pane;
                self.shown = at;
                return true;
            }
        }
        false
    }

    pub(crate) fn step_tab(&mut self, by: isize) {
        if !self.tabs.is_empty() {
            let count = self.tabs.len() as isize;
            self.shown = (self.shown as isize + by).rem_euclid(count) as usize;
        }
    }

    pub(crate) fn go(&mut self, way: Way) {
        let slots: Vec<Slot> = self.slots().into_iter().filter(|slot| slot.shown).collect();
        let Some(from) = slots.iter().find(|slot| slot.focused) else { return };
        let (x, y) = from.rect.middle();
        let ahead = |slot: &&Slot| {
            let (sx, sy) = slot.rect.middle();
            match way {
                Way::Left => slot.rect.x + slot.rect.w <= from.rect.x + 1e-4 && (sy - y).abs() < from.rect.h,
                Way::Right => slot.rect.x >= from.rect.x + from.rect.w - 1e-4 && (sy - y).abs() < from.rect.h,
                Way::Up => slot.rect.y + slot.rect.h <= from.rect.y + 1e-4 && (sx - x).abs() < from.rect.w,
                Way::Down => slot.rect.y >= from.rect.y + from.rect.h - 1e-4 && (sx - x).abs() < from.rect.w,
            }
        };
        let distance = |slot: &&Slot| {
            let (sx, sy) = slot.rect.middle();
            (sx - x).powi(2) + (sy - y).powi(2)
        };
        if let Some(next) = slots.iter().filter(ahead).min_by(|a, b| distance(a).total_cmp(&distance(b))) {
            self.focus(next.pane);
        }
    }

    pub(crate) fn resize(&mut self, path: &[bool], at: f32) {
        let Some(tab) = self.tabs.get_mut(self.shown) else { return };
        if let Some(Node::Split { at: kept, .. }) = tab.root.at_path(path) {
            *kept = clamp_split_share(at);
        }
    }

    /// Computes live pane and divider geometry for the active tab with a provisional split ratio
    /// applied to `path`, without mutating `Tabs` or touching sibling tabs.
    pub(crate) fn preview_geometry(&self, path: &[bool], at: f32) -> DraftGeometry {
        let Some(tab) = self.tabs.get(self.shown) else {
            return DraftGeometry { rects: HashMap::new(), dividers: HashMap::new() };
        };
        let mut root = tab.root.clone();
        if let Some(Node::Split { at: kept, .. }) = root.at_path(path) {
            *kept = clamp_split_share(at);
        }
        let mut panes = Vec::new();
        root.panes(Rect::WHOLE, &mut panes);
        let rects = panes
            .into_iter()
            .map(|(pane, _, rect)| (pane, if tab.zoomed == Some(pane) { Rect::WHOLE } else { rect }))
            .collect();
        let mut raw_dividers = Vec::new();
        if tab.zoomed.is_none() {
            root.dividers(Rect::WHOLE, &mut Vec::new(), &mut raw_dividers);
        }
        let dividers = raw_dividers.into_iter().map(|d| (d.path.clone(), d)).collect();
        DraftGeometry { rects, dividers }
    }

    pub(crate) fn slots(&self) -> Vec<Slot> {
        let mut slots = Vec::new();
        for (at, tab) in self.tabs.iter().enumerate() {
            let mut all = Vec::new();
            tab.root.panes(Rect::WHOLE, &mut all);
            let split = matches!(tab.root, Node::Split { .. });
            slots.extend(all.into_iter().map(|(pane, shell, rect)| {
                let is_zoomed = tab.zoomed == Some(pane);
                let rect = if is_zoomed { Rect::WHOLE } else { rect };
                let visible_in_tab = tab.zoomed.is_none_or(|z| z == pane);
                let shown = at == self.shown && visible_in_tab;
                Slot {
                    tab: at,
                    pane,
                    shell,
                    rect,
                    shown,
                    visible_in_tab,
                    focused: shown && pane == tab.focus,
                    split,
                    zoomed: is_zoomed,
                }
            }));
        }
        slots.sort_by_key(|slot| slot.pane);
        slots
    }

    pub(crate) fn dividers(&self) -> Vec<Divider> {
        let mut all = Vec::new();
        if let Some(tab) = self.tabs.get(self.shown)
            && tab.zoomed.is_none()
        {
            tab.root.dividers(Rect::WHOLE, &mut Vec::new(), &mut all);
        }
        all
    }

    pub(crate) fn heads(&self) -> Vec<TabHead> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(at, tab)| {
                let mut all = Vec::new();
                tab.root.panes(Rect::WHOLE, &mut all);
                let shell = all.iter().find(|(id, ..)| *id == tab.focus).and_then(|(_, shell, _)| shell.clone());
                let split_rects = if let Some(zoomed) = tab.zoomed {
                    vec![(Rect::WHOLE, zoomed == tab.focus)]
                } else {
                    all.iter().map(|(id, _, rect)| (*rect, *id == tab.focus)).collect()
                };
                TabHead { at, pinned: tab.pinned, first: tab.root.first_pane(), panes: all.len(), shell, split_rects }
            })
            .collect()
    }

    pub(crate) fn active_split_state(&self) -> (bool, bool) {
        let Some(tab) = self.tabs.get(self.shown) else { return (false, false) };
        (matches!(tab.root, Node::Split { .. }), tab.zoomed.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(id: &str) -> Shell {
        Shell {
            id: TerminalId(id.into()),
            title: "zsh".into(),
            folder: "/tmp".into(),
            session: None,
            ended: None,
            cols: 80,
            rows: 24,
            agent: false,
            command: None,
            dev_server: None,
            program_status: None,
        }
    }

    fn agent_of(session: &str) -> Shell {
        Shell { agent: true, session: Some(SessionId(session.into())), ..shell(&format!("agent-{session}")) }
    }

    fn rects(tabs: &Tabs) -> Vec<(u64, Rect)> {
        tabs.slots().into_iter().filter(|slot| slot.shown).map(|slot| (slot.pane.0, slot.rect)).collect()
    }

    #[test]
    fn splitting_halves_the_focused_pane_and_focuses_the_new_half() {
        let mut tabs = Tabs::default();
        let first = tabs.new_tab();
        let right = tabs.split(Across::Right).unwrap();
        assert_eq!(tabs.focused(), Some(right));
        let below = tabs.split(Across::Down).unwrap();
        assert_eq!(
            rects(&tabs),
            [
                (first.0, Rect { x: 0.0, y: 0.0, w: 0.5, h: 1.0 }),
                (right.0, Rect { x: 0.5, y: 0.0, w: 0.5, h: 0.5 }),
                (below.0, Rect { x: 0.5, y: 0.5, w: 0.5, h: 0.5 }),
            ]
        );
        assert_eq!(tabs.dividers().len(), 2);
    }

    #[test]
    fn closing_a_pane_gives_its_room_to_its_neighbour_and_the_last_closes_the_tab() {
        let mut tabs = Tabs::default();
        let first = tabs.new_tab();
        assert!(tabs.opened(first, TerminalId("t1".into())));
        let second = tabs.split(Across::Right).unwrap();
        tabs.opened(second, TerminalId("t2".into()));
        assert_eq!(tabs.close(second), Some(TerminalId("t2".into())));
        assert_eq!(rects(&tabs), [(first.0, Rect::WHOLE)]);
        assert_eq!(tabs.focused(), Some(first));
        assert_eq!(tabs.close(first), Some(TerminalId("t1".into())));
        assert!(tabs.is_empty());
    }

    #[test]
    fn closing_a_tab_closes_every_shell_in_it_and_shows_its_neighbour() {
        let mut tabs = Tabs::default();
        let one = tabs.new_tab();
        tabs.opened(one, TerminalId("t1".into()));
        let two = tabs.new_tab();
        tabs.opened(two, TerminalId("t2".into()));
        let three = tabs.split(Across::Down).unwrap();
        tabs.opened(three, TerminalId("t3".into()));
        assert_eq!(tabs.shown(), 1);
        assert_eq!(tabs.close_tab(1), [TerminalId("t2".into()), TerminalId("t3".into())]);
        assert_eq!(tabs.shown(), 0);
        assert_eq!(tabs.heads()[0].shell, Some(TerminalId("t1".into())));
    }

    #[test]
    fn a_shell_opened_elsewhere_becomes_a_tab_and_one_closed_elsewhere_leaves() {
        let mut tabs = Tabs::default();
        let mine = tabs.new_tab();
        assert!(!tabs.known(&[shell("t9")], None), "a shell is not adopted while a pane waits for its own");
        tabs.opened(mine, TerminalId("t1".into()));
        assert!(tabs.known(&[shell("t1"), shell("t9")], None));
        assert_eq!(tabs.heads().len(), 2);
        assert_eq!(tabs.shown(), 0);
        assert!(!tabs.opened(PaneId(99), TerminalId("t9".into())));
        assert!(tabs.known(&[shell("t9")], None));
        assert_eq!(tabs.heads().len(), 1);
        assert_eq!(tabs.heads()[0].shell, Some(TerminalId("t9".into())));
    }

    #[test]
    fn what_the_agent_ran_is_a_pinned_tab_before_the_shells_that_cannot_be_closed_as_a_tab() {
        let mut tabs = Tabs::default();
        let mine = tabs.new_tab();
        let w1 = SessionId("w1".into());
        let agent = agent_of("w1");
        assert!(tabs.known(&[agent], Some(&w1)), "an agent's terminal comes in even while a shell is starting");
        assert_eq!(tabs.shown(), 1, "the tab shown stays shown");
        tabs.opened(mine, TerminalId("t1".into()));
        let heads = tabs.heads();
        assert_eq!(heads.iter().map(|head| head.pinned).collect::<Vec<_>>(), [true, false]);
        assert!(tabs.close_tab(0).is_empty());
        assert_eq!(tabs.heads().len(), 2);
        assert!(tabs.known(&[shell("t1")], Some(&w1)), "it goes when the host lets it go");
        assert_eq!(tabs.heads().len(), 1);
    }

    #[test]
    fn only_the_agent_of_the_session_in_view_has_a_tab_and_the_next_one_takes_its_place() {
        let mut tabs = Tabs::default();
        let mine = tabs.new_tab();
        tabs.opened(mine, TerminalId("t1".into()));
        let all = [shell("t1"), agent_of("w1"), agent_of("w2")];
        let (w1, w2, w3) = (SessionId("w1".into()), SessionId("w2".into()), SessionId("w3".into()));
        let shells = |tabs: &Tabs| tabs.heads().into_iter().map(|head| head.shell.unwrap().0).collect::<Vec<_>>();
        tabs.known(&all, None);
        assert_eq!(shells(&tabs), ["t1"], "away from any session, only the person's own shells");
        tabs.known(&all, Some(&w1));
        assert_eq!(shells(&tabs), ["agent-w1", "t1"]);
        assert_eq!(tabs.shown(), 1, "the person's shell stays shown");
        tabs.show(0);
        tabs.known(&all, Some(&w2));
        assert_eq!(shells(&tabs), ["agent-w2", "t1"]);
        assert_eq!(tabs.shown(), 0, "the agent shown is followed by the next session's");
        tabs.known(&all, Some(&w3));
        assert_eq!((shells(&tabs), tabs.shown()), (vec!["t1".to_owned()], 0));
        tabs.known(&all, Some(&w1));
        tabs.show(1);
        tabs.show_agent();
        assert_eq!(tabs.shown(), 0);
    }

    #[test]
    fn the_arrows_move_the_focus_to_the_pane_that_way() {
        let mut tabs = Tabs::default();
        let left = tabs.new_tab();
        let right = tabs.split(Across::Right).unwrap();
        let below = tabs.split(Across::Down).unwrap();
        tabs.go(Way::Up);
        assert_eq!(tabs.focused(), Some(right));
        tabs.go(Way::Left);
        assert_eq!(tabs.focused(), Some(left));
        tabs.go(Way::Left);
        assert_eq!(tabs.focused(), Some(left));
        tabs.go(Way::Right);
        assert!(tabs.focused() == Some(right) || tabs.focused() == Some(below));
    }

    #[test]
    fn a_divider_moves_but_never_squeezes_a_pane_away() {
        let mut tabs = Tabs::default();
        tabs.new_tab();
        tabs.split(Across::Right);
        let path = tabs.dividers()[0].path.clone();
        tabs.resize(&path, 0.7);
        assert_eq!(tabs.dividers()[0].at, 0.7);
        tabs.resize(&path, 0.99);
        assert_eq!(tabs.dividers()[0].at, 1.0 - LEAST_SHARE);
    }

    #[test]
    fn a_pane_is_told_apart_by_its_tag() {
        assert_eq!(PaneId::of_tag(&PaneId(7).tag()), Some(PaneId(7)));
        assert_eq!(PaneId::of_tag("t7"), None);
    }

    #[test]
    fn zooming_a_split_pane_fills_the_tab_and_restores_the_split() {
        let mut tabs = Tabs::default();
        let left = tabs.new_tab();
        let right = tabs.split(Across::Right).unwrap();
        assert_eq!(tabs.dividers().len(), 1);
        tabs.toggle_zoom(left);
        assert_eq!(tabs.dividers().len(), 0);
        let slots = tabs.slots();
        let shown: Vec<&Slot> = slots.iter().filter(|slot| slot.shown).collect();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].pane, left);
        assert_eq!(shown[0].rect, Rect::WHOLE);
        assert!(shown[0].zoomed);
        assert!(shown[0].split);
        tabs.toggle_zoom(left);
        assert_eq!(tabs.dividers().len(), 1);
        assert_eq!(rects(&tabs).len(), 2);
        tabs.toggle_zoom(right);
        tabs.close(right);
        assert_eq!(rects(&tabs), vec![(left.0, Rect::WHOLE)]);
        assert!(!tabs.slots()[0].zoomed);
    }

    #[test]
    fn preview_geometry_applies_provisional_ratio_without_mutating_tabs() {
        let mut tabs = Tabs::default();
        let left = tabs.new_tab();
        let right = tabs.split(Across::Right).unwrap();
        let path = tabs.dividers()[0].path.clone();
        let before = tabs.clone();

        let draft = tabs.preview_geometry(&path, 0.72);
        assert_eq!(tabs, before, "preview_geometry must not mutate Tabs");
        assert!((draft.rects[&left].w - 0.72).abs() < 1e-4);
        assert!((draft.rects[&right].w - 0.28).abs() < 1e-4);
        assert!((draft.dividers[&path].at - 0.72).abs() < 1e-4);

        let clamped = tabs.preview_geometry(&path, 0.99);
        assert_eq!(clamped.dividers[&path].at, 1.0 - LEAST_SHARE);
    }
}
