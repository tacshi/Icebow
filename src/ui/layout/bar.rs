use crate::ui::room;
use std::rc::Rc;

use nsh_base::{ButtonElement, MenuButtonItem, PopoverEvent, popover};
use nsh_core::{
    element::{desktop::MenuItem, header::HeaderItem},
    prelude::*,
};

use crate::ui::button::{
    focus_ring, foot_dock_button, frosted_interactive, hint_on, small_icon_button, tool_button, waiting_icon_button,
};
use crate::ui::layout::system_menu;
use crate::ui::{
    icons::{Emblem, Icon, ProviderLogo, icon},
    motion,
    text::{STRONG, Type, label},
};

/// One action inside a [`BarButton`]'s menu.
#[derive(Clone)]
pub struct BarAction {
    pub key: SharedString,
    pub icon: Icon,
    pub symbol: &'static str,
    /// Shown in place of `icon` and `symbol`: on its tile in the menu Icebow draws, and as its mark
    /// alone in the systems' own.
    pub logo: Option<ProviderLogo>,
    pub name: SharedString,
    pub checked: bool,
    pub press: Rc<dyn Fn()>,
}

impl BarAction {
    /// What iOS shows: an SF Symbol's name, or a logo's mark as SVG.
    fn system_symbol(&self) -> SharedString {
        self.logo.map_or_else(|| self.symbol.into(), |logo| logo.menu_symbol().into())
    }

    /// What Android shows, as SVG.
    fn system_svg(&self) -> String {
        self.logo.map_or_else(|| self.icon.bar_symbol(), ProviderLogo::menu_symbol)
    }
}

type BarMenu = Rc<dyn Fn() -> Vec<BarAction>>;

type BarBadge = Rc<dyn Fn() -> Option<SharedString>>;

/// A button of the bar the system draws over a page on a phone. iOS draws
/// it as its own, with an SF Symbol; where it does not (Android, headless
/// runs), it is Icebow's, pressing the same.
#[derive(Clone)]
pub struct BarButton {
    key: &'static str,
    icon: Icon,
    symbol: &'static str,
    name: Rc<dyn Fn() -> SharedString>,
    press: Rc<dyn Fn()>,
    menu: Option<BarMenu>,
    press_single: bool,
    shown: Option<Holds>,
    waits: Option<(Holds, &'static str)>,
    open: Option<(Holds, &'static str)>,
    badge: Option<BarBadge>,
}

type Holds = Rc<dyn Fn() -> bool>;

impl BarButton {
    pub fn new(
        key: &'static str,
        icon: Icon,
        symbol: &'static str,
        name: impl Fn() -> SharedString + 'static,
        press: impl Fn() + 'static,
    ) -> Self {
        Self {
            key,
            icon,
            symbol,
            name: Rc::new(name),
            press: Rc::new(press),
            menu: None,
            press_single: false,
            shown: None,
            waits: None,
            open: None,
            badge: None,
        }
    }

    /// A bar button that opens a menu of actions instead of pressing directly.
    pub fn menu(
        key: &'static str,
        icon: Icon,
        symbol: &'static str,
        name: impl Fn() -> SharedString + 'static,
        actions: impl Fn() -> Vec<BarAction> + 'static,
    ) -> Self {
        Self {
            key,
            icon,
            symbol,
            name: Rc::new(name),
            press: Rc::new(|| {}),
            menu: Some(Rc::new(actions)),
            press_single: false,
            shown: None,
            waits: None,
            open: None,
            badge: None,
        }
    }

    /// Formats a numeric badge count (`None` when zero, `"1"`..`"99"`, or `"99+"`).
    #[cfg(test)]
    pub fn count_badge(count: usize) -> Option<SharedString> {
        match count {
            0 => None,
            1..=99 => Some(SharedString::from(count.to_string())),
            _ => Some(SharedString::from("99+")),
        }
    }

    /// When a menu currently has only one action, pressing the button runs it directly instead of
    /// opening a 1-item menu.
    pub fn press_single(self) -> Self {
        Self { press_single: true, ..self }
    }

    pub fn shown_when(self, shown: impl Fn() -> bool + 'static) -> Self {
        Self { shown: Some(Rc::new(shown)), ..self }
    }

    /// Narrows visibility with an additional condition without replacing any existing [`shown_when`]
    /// predicate on this button.
    pub fn and_shown_when(self, extra: impl Fn() -> bool + 'static) -> Self {
        let shown: Holds = match self.shown {
            Some(prev) => Rc::new(move || prev() && extra()),
            None => Rc::new(extra),
        };
        Self { shown: Some(shown), ..self }
    }

    /// While `waits`, Icebow's button wears a dot and iOS's shows `symbol`.
    pub fn waiting(self, waits: impl Fn() -> bool + 'static, symbol: &'static str) -> Self {
        Self { waits: Some((Rc::new(waits), symbol)), ..self }
    }

    /// A tool's button: while `open`, the panel it opens is, Icebow's button is filled as
    /// [`tool_button`]'s, and iOS's shows `symbol`.
    pub fn open_while(self, open: impl Fn() -> bool + 'static, symbol: &'static str) -> Self {
        Self { open: Some((Rc::new(open), symbol)), ..self }
    }

    /// Optional badge on iOS header bar buttons (`""` for a dot badge, or short text like `"3"`
    /// or `"99+"`; `None` hides the badge).
    pub fn badge(self, badge: impl Fn() -> Option<SharedString> + 'static) -> Self {
        Self { badge: Some(Rc::new(badge)), ..self }
    }

    /// The SF Symbol it shows now.
    pub(super) fn symbol(&self) -> &'static str {
        match (&self.waits, &self.open) {
            (Some((waits, symbol)), _) if waits() => symbol,
            (_, Some((open, symbol))) if open() => symbol,
            _ => self.symbol,
        }
    }

    /// The badge text shown on iOS header items (`Some("")` for a dot, `Some("3")` for text,
    /// `None` for no badge). Avoids double-badging when `waits` already swaps to a badge symbol.
    fn badge_text(&self) -> Option<SharedString> {
        if let Some(badge) = &self.badge {
            return badge();
        }
        if let Some((waits, symbol)) = &self.waits
            && waits()
            && !symbol.contains("badge")
        {
            return Some(SharedString::default());
        }
        None
    }

    /// Whether this button currently occupies a slot in the navigation bar.
    pub(super) fn visible(&self) -> bool {
        if !self.shown.as_ref().is_none_or(|shown| shown()) {
            return false;
        }
        self.menu.as_ref().is_none_or(|menu| !menu().is_empty())
    }

    /// The system's button, while it is shown.
    pub(super) fn item(&self) -> Option<HeaderItem> {
        if !self.shown.as_ref().is_none_or(|shown| shown()) {
            return None;
        }
        let mut item = HeaderItem::symbol(self.symbol()).key(self.key).label((self.name)().as_str());
        if let Some(text) = self.badge_text() {
            item = item.badge(text.as_str());
        }
        if let Some(menu) = &self.menu {
            let actions = menu();
            if actions.is_empty() {
                return None;
            }
            if self.press_single && actions.len() == 1 {
                let press = actions[0].press.clone();
                return Some(item.on_press(move || press()));
            }
            let entries = actions.into_iter().map(|action| {
                let entry = MenuItem::new(action.name.as_str()).symbol(action.system_symbol().as_str());
                let press = action.press;
                let entry = entry.on_select(move || press());
                if action.checked { entry.checked(true) } else { entry }
            });
            return Some(item.menu(entries));
        }
        let press = self.press.clone();
        Some(item.on_press(move || press()))
    }

    fn is_shown_fn(&self) -> impl Fn() -> bool + Copy + 'static {
        let shown = self.shown.clone();
        let menu = self.menu.clone();
        copied(Rc::new(move || {
            shown.as_ref().is_none_or(|shown| shown()) && menu.as_ref().is_none_or(|menu| !menu().is_empty())
        }))
    }

    /// Icebow's, while it is shown.
    pub(super) fn drawn(self) -> impl IntoElement {
        let shown = self.is_shown_fn();
        when(shown, move || {
            let (name, press) = (copied(self.name.clone()), self.press.clone());
            let mut button = match (&self.waits, &self.open) {
                (Some((waits, _)), _) => waiting_icon_button(self.icon, name, copied(waits.clone())),
                (None, Some((open, _))) => tool_button(self.icon, name, copied(open.clone())),
                (None, None) => small_icon_button(self.icon, name),
            };
            if let Some(badge) = self.badge.clone() {
                let suppressed = self.waits.as_ref().map(|(waits, _)| waits.clone());
                button = button.child(bar_badge_overlay(badge, suppressed, false));
            }
            match self.menu.clone() {
                Some(menu) if self.press_single => {
                    let key = self.key;
                    let icon = self.icon;
                    let waits = self.waits.clone();
                    let open = self.open.clone();
                    let badge = self.badge.clone();
                    let count_menu = menu.clone();
                    let many = computed(move || count_menu().len() > 1);
                    dynamic(move || {
                        let mut button = match (&waits, &open) {
                            (Some((waits, _)), _) => waiting_icon_button(icon, name, copied(waits.clone())),
                            (None, Some((open, _))) => tool_button(icon, name, copied(open.clone())),
                            (None, None) => small_icon_button(icon, name),
                        };
                        if let Some(badge) = badge.clone() {
                            let suppressed = waits.as_ref().map(|(waits, _)| waits.clone());
                            button = button.child(bar_badge_overlay(badge, suppressed, false));
                        }
                        if many.get() {
                            bar_menu_trigger(key, name, menu.clone(), button, Placement::Bottom, Align::End)
                        } else {
                            let menu = menu.clone();
                            button
                                .test_id(key)
                                .on_press(move || {
                                    if let Some(action) = untracked(|| menu()).into_iter().next() {
                                        (action.press)();
                                    }
                                })
                                .into_element()
                        }
                    })
                    .into_element()
                }
                Some(menu) => bar_menu_trigger(self.key, name, menu, button, Placement::Bottom, Align::End),
                None => button.test_id(self.key).on_press(move || press()).into_element(),
            }
        })
    }

    /// Drawn as a round touch target inside a floating bottom [`capsule`].
    fn in_capsule(self) -> impl IntoElement {
        let shown = self.is_shown_fn();
        when(shown, move || {
            let scale = motion::press_scale(true);
            let (name, press) = (copied(self.name.clone()), self.press.clone());
            let waits = self.waits.as_ref().map(|(waits, _)| copied(waits.clone()));
            let open = self.open.as_ref().map(|(open, _)| copied(open.clone()));
            let mut button = nsh_base::button()
                .size(px(room::control()))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded_full()
                .text_color(crate::ui::paint::FOREGROUND)
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(crate::ui::paint::MUTED))
                .active(move |s| s.bg(crate::ui::paint::BORDER).scale(scale))
                .focus_visible(focus_ring)
                .accessibility_label(move || Some(name()))
                .child(hint_on(name, Placement::Top))
                .child(icon(self.icon, 18.0));
            if let Some(open) = open {
                button = button.style_when(open, |s| s.bg(crate::ui::paint::MUTED)).selected(open);
            }
            if let Some(waits) = waits {
                button = button.child(when(waits, || {
                    view()
                        .absolute()
                        .top(px(6.0))
                        .right(px(8.0))
                        .size(px(8.0))
                        .rounded_full()
                        .border_2()
                        .border_color(crate::ui::paint::BACKGROUND)
                        .bg(crate::ui::paint::ATTENTION)
                }));
            }
            if let Some(badge) = self.badge.clone() {
                let suppressed = self.waits.as_ref().map(|(waits, _)| waits.clone());
                button = button.child(bar_badge_overlay(badge, suppressed, true));
            }
            match self.menu.clone() {
                Some(menu) => bar_menu_trigger(self.key, name, menu, button, Placement::Top, Align::Start),
                None => button.test_id(self.key).on_press(move || press()).into_element(),
            }
        })
    }
}

fn bar_badge_overlay(badge: BarBadge, suppressed: Option<Holds>, in_capsule: bool) -> impl IntoElement {
    let badge = copied(badge);
    let suppressed = suppressed.map(copied);
    let value = move || {
        if suppressed.is_some_and(|s| s()) {
            return None;
        }
        badge()
    };
    when(
        move || value().is_some(),
        move || {
            let text = move || value().unwrap_or_default();
            let is_dot = move || text().is_empty();
            let (dot_top, dot_right, pill_top, pill_right) =
                if in_capsule { (6.0, 8.0, 3.0, 4.0) } else { (4.0, 4.0, 1.0, 1.0) };
            dynamic(move || {
                if is_dot() {
                    view()
                        .absolute()
                        .top(px(dot_top))
                        .right(px(dot_right))
                        .size(px(8.0))
                        .rounded_full()
                        .border_2()
                        .border_color(crate::ui::paint::BACKGROUND)
                        .bg(crate::ui::paint::ATTENTION)
                        .pointer_events(PointerEvents::None)
                        .accessibility_elements_hidden(true)
                        .into_element()
                } else {
                    view()
                        .absolute()
                        .top(px(pill_top))
                        .right(px(pill_right))
                        .min_w(px(14.0))
                        .h(px(14.0))
                        .px_1()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(crate::ui::paint::PRIMARY)
                        .pointer_events(PointerEvents::None)
                        .accessibility_elements_hidden(true)
                        .child(
                            label(text, Type::Micro)
                                .tabular_nums()
                                .font_weight(STRONG)
                                .text_color(crate::ui::paint::PRIMARY_FG),
                        )
                        .into_element()
                }
            })
        },
    )
}

fn bar_menu_items(actions: &[BarAction]) -> Vec<MenuButtonItem> {
    actions
        .iter()
        .map(|action| {
            let item = MenuButtonItem::new(action.key.clone(), action.name.clone())
                .icon(action.system_symbol())
                .svg(action.system_svg());
            if action.checked { item.checked(true) } else { item }
        })
        .collect()
}

fn bar_menu_trigger(
    key: &'static str,
    name: impl Fn() -> SharedString + Copy + 'static,
    menu: BarMenu,
    trigger: ButtonElement,
    placement: Placement,
    align: Align,
) -> AnyElement {
    if cfg!(any(target_os = "ios", target_os = "android")) {
        let items = {
            let menu = menu.clone();
            move || bar_menu_items(&menu())
        };
        let select = move |id: &str| {
            if let Some(action) = menu().into_iter().find(|action| action.key.as_ref() == id) {
                (action.press)();
            }
        };
        return system_menu(name, items, select, trigger).test_id(key).into_element();
    }
    let listed = signal(false);
    let list = move || {
        let rows = menu().into_iter().map(|action| {
            let press = action.press;
            let emblem = action.logo.map_or(Emblem::Glyph(action.icon), Emblem::Logo);
            let row = nsh_base::button()
                .flex_row()
                .items_center()
                .gap_2p5()
                .px_2()
                .h(px(room::control()))
                .rounded(crate::ui::paint::CORNER_SM)
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(crate::ui::paint::MUTED))
                .focus_visible(focus_ring)
                .test_id(action.key.as_ref())
                .accessibility_label(action.name.clone())
                .on_press(move || {
                    listed.set(false);
                    press();
                })
                .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(emblem.drawn(16.0)))
                .child(label(action.name, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1));
            if action.checked {
                row.child(view().flex_shrink_0().text_color(crate::ui::paint::LIVE).child(icon(Icon::Check, 14.0)))
            } else {
                row
            }
        });
        view()
            .w(px(room::floating(228.0)))
            .p_1p5()
            .gap_0p5()
            .rounded(crate::ui::paint::CORNER_LG)
            .border_1()
            .border_color(crate::ui::paint::BORDER)
            .bg(crate::ui::paint::CARD)
            .shadow_lg()
            .children(rows)
    };
    motion::animate_popover(
        popover()
            .open(move || Some(listed.get()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    listed.set(*open);
                }
            })
            .placement(placement)
            .align(align)
            .offset(px(6.0))
            .margin(px(room::MARGIN))
            .trigger(trigger.test_id(key).selected(move || listed.get()))
            .child(dynamic(list)),
        placement,
        align,
    )
    .into_element()
}

/// Bar buttons Icebow draws, gathered in one floating capsule at the bottom of the list: of glass
/// on iOS and Android 13+, of the card surface frosted elsewhere.
pub fn capsule(buttons: impl IntoIterator<Item = BarButton>) -> View {
    let gathered = view().flex_row().items_center().gap_0p5().p_1().flex_shrink_0().rounded_full();
    frosted_interactive(buttons.into_iter().fold(gathered, |row, button| row.child(button.in_capsule())))
}

/// A standalone round action beside a bottom [`capsule`] (e.g. New session in a sidebar), of the
/// same glass or frosted surface.
pub fn capsule_button(button: BarButton) -> impl IntoElement {
    let shown = copied(button.shown.clone().unwrap_or_else(|| Rc::new(|| true)));
    when(shown, move || {
        let scale = motion::press_scale(true);
        let (name, press) = (copied(button.name.clone()), button.press.clone());
        let side = room::control() + 8.0;
        let trigger = nsh_base::button()
            .size(px(side))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded_full()
            .text_color(crate::ui::paint::FOREGROUND)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .active(move |s| s.bg(crate::ui::paint::BORDER).scale(scale))
            .focus_visible(focus_ring)
            .accessibility_label(move || Some(name()))
            .test_id(button.key)
            .on_press(move || press())
            .child(hint_on(name, Placement::Top))
            .child(icon(button.icon, 18.0));
        frosted_interactive(view().flex_shrink_0().rounded_full().child(trigger))
    })
}

fn copied<R: 'static>(f: Rc<dyn Fn() -> R>) -> impl Fn() -> R + Copy + 'static {
    let kept = stored(f);
    move || {
        let f = kept.with(|f| f.clone());
        f()
    }
}

/// Sidebar/corner-footer menu button for plugin `dock` overflow or collapsed mode: opens an
/// upward anchored popover menu (or native sheet on mobile), or runs directly when `press_single`
/// is true and only one app is listed.
pub fn foot_menu_button(
    key: &'static str,
    glyph: Icon,
    name: impl Fn() -> SharedString + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
    badge: impl Fn() -> Option<icebow_proto::PluginDockBadge> + Copy + 'static,
    actions: impl Fn() -> Vec<BarAction> + 'static,
    press_single: bool,
) -> AnyElement {
    let menu: BarMenu = Rc::new(actions);
    if press_single {
        let count_menu = menu.clone();
        let many = computed(move || count_menu().len() > 1);
        return dynamic(move || {
            let trigger = foot_dock_button(move || glyph.into(), name, open, badge);
            if many.get() {
                bar_menu_trigger(key, name, menu.clone(), trigger, Placement::Top, Align::Start)
            } else {
                let menu = menu.clone();
                trigger
                    .test_id(key)
                    .on_press(move || {
                        if let Some(action) = untracked(|| menu()).into_iter().next() {
                            (action.press)();
                        }
                    })
                    .into_element()
            }
        })
        .into_element();
    }
    let trigger = foot_dock_button(move || glyph.into(), name, open, badge);
    bar_menu_trigger(key, name, menu, trigger, Placement::Top, Align::Start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_menu_items_carry_symbols_and_only_tick_open_tools() {
        let actions = vec![
            BarAction {
                key: "look-at-screen".into(),
                icon: Icon::Screen,
                symbol: "display",
                logo: None,
                name: "Screen".into(),
                checked: false,
                press: Rc::new(|| {}),
            },
            BarAction {
                key: "terminal-button".into(),
                icon: Icon::Terminal,
                symbol: "terminal",
                logo: None,
                name: "Terminal".into(),
                checked: true,
                press: Rc::new(|| {}),
            },
        ];
        let items = bar_menu_items(&actions);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id.as_ref(), "look-at-screen");
        assert_eq!(items[0].icon.as_deref(), Some("display"));
        assert!(
            items[0].svg.as_deref().is_some_and(|s| s.starts_with("<svg ") && !s.contains("currentColor")),
            "Android system menus require inline SVG icons without currentColor"
        );
        assert_eq!(items[0].checked, None);
        assert_eq!(items[1].id.as_ref(), "terminal-button");
        assert_eq!(items[1].icon.as_deref(), Some("terminal"));
        assert!(items[1].svg.as_deref().is_some_and(|s| s.starts_with("<svg ")));
        assert_eq!(items[1].checked, Some(true));

        let linear = BarAction { logo: Some(ProviderLogo::Linear), ..actions[0].clone() };
        let mark = ProviderLogo::Linear.menu_symbol();
        let item = &bar_menu_items(&[linear])[0];
        assert_eq!(item.icon.as_deref(), Some(mark.as_str()), "iOS draws a logo's mark, not the symbol");
        assert_eq!(item.svg.as_deref(), Some(mark.as_str()), "and so does Android");

        let empty = BarButton::menu("computer-tools", Icon::Computer, "display", || "Computer tools".into(), Vec::new);
        assert!(empty.item().is_none(), "an empty bar menu produces no header item");
        let full = BarButton::menu(
            "computer-tools",
            Icon::Computer,
            "display",
            || "Computer tools".into(),
            move || actions.clone(),
        );
        assert!(full.item().is_some(), "a non-empty bar menu produces a native header item");

        let single = BarButton::menu(
            "look-at-screen",
            Icon::Screen,
            "display",
            || "Screen".into(),
            || {
                vec![BarAction {
                    key: "look-at-screen:one".into(),
                    icon: Icon::Screen,
                    symbol: "display",
                    logo: None,
                    name: "Mac Studio".into(),
                    checked: false,
                    press: Rc::new(|| {}),
                }]
            },
        )
        .press_single();
        assert!(single.item().is_some(), "a single-action press_single bar button produces a direct header item");
    }

    #[test]
    fn a_menu_icebow_draws_shows_a_plugins_logo_beside_the_others_glyphs() {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn Apps() -> impl IntoElement {
            let app = |key: &'static str, icon, logo| BarAction {
                key: key.into(),
                icon,
                symbol: "app",
                logo,
                name: key.into(),
                checked: false,
                press: Rc::new(|| {}),
            };
            let apps =
                move || vec![app("Linear", Icon::Board, Some(ProviderLogo::Linear)), app("OTA", Icon::Bolt, None)];
            view().size_full().justify_end().child(foot_menu_button(
                "apps",
                Icon::Plugin,
                || "Apps".into(),
                || false,
                || None,
                apps,
                true,
            ))
        }

        let mut app = Headless::start(EngineConfig::new(Root::of::<Apps>())).unwrap();
        app.wait_for("id:apps").unwrap();
        app.press("id:apps").unwrap();
        app.wait_for("text:Linear").unwrap();
        app.wait_for("text:OTA").unwrap();
        app.settle();

        // Only a logo's tile is 16 square and clips, as it rounds its corners.
        let nodes = app.screen().layout_nodes();
        let logos: Vec<_> =
            nodes.iter().filter(|n| n.clips && n.bounds.size == Size::new(Points(16.0), Points(16.0))).collect();
        assert_eq!(logos.len(), 1, "the plugin with a logo wears it, and the other its glyph");
        let row = app.screen().layout("id:Linear").unwrap().expect("Linear is laid out").bounds;
        let logo = logos[0].bounds;
        assert!(logo.origin.y >= row.origin.y && logo.origin.y.0 < row.origin.y.0 + row.size.height.0);
    }

    #[test]
    fn bar_button_badges_format_counts_and_avoid_double_badging() {
        assert_eq!(BarButton::count_badge(0), None);
        assert_eq!(BarButton::count_badge(1), Some(SharedString::from("1")));
        assert_eq!(BarButton::count_badge(99), Some(SharedString::from("99")));
        assert_eq!(BarButton::count_badge(100), Some(SharedString::from("99+")));

        let counted = BarButton::new("open-results", Icon::Tray, "tray.full", || "Results".into(), || {})
            .badge(|| BarButton::count_badge(4));
        assert_eq!(counted.badge_text(), Some(SharedString::from("4")));
        assert!(counted.item().is_some());

        let waiting_plain = BarButton::new("screen", Icon::Screen, "monochrome:display", || "Screen".into(), || {})
            .waiting(|| true, "display");
        assert_eq!(waiting_plain.badge_text(), Some(SharedString::default()));

        let waiting_badged_symbol =
            BarButton::new("screen", Icon::Screen, "monochrome:display", || "Screen".into(), || {})
                .waiting(|| true, "display.trianglebadge.exclamationmark");
        assert_eq!(waiting_badged_symbol.badge_text(), None);
    }

    #[test]
    fn android_capsule_buttons_meet_48dp_target_and_hide_empty_menus() -> Result<(), String> {
        use nsh_core::platform::{Idiom, Os};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn CapsuleBench() -> impl IntoElement {
            let settings = BarButton::new("open-settings", Icon::Settings, "gearshape", || "Settings".into(), || {});
            let empty_menu = BarButton::menu("empty-menu", Icon::Computer, "display", || "Empty".into(), Vec::new);
            let drawn_empty = BarButton::menu("drawn-empty", Icon::More, "ellipsis", || "Empty".into(), Vec::new);
            view().flex_row().child(capsule([settings, empty_menu])).child(drawn_empty.drawn())
        }

        for (os, expected) in [(Os::Ios, 44.0_f32), (Os::Android, 48.0_f32)] {
            let mut cfg = EngineConfig::new(Root::of::<CapsuleBench>());
            cfg.environment.os = os;
            cfg.environment.idiom = Idiom::Phone;
            cfg.viewport = Size::new(Points(360.0), Points(800.0));
            let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
            app.wait_for("id:open-settings")?;
            let size = app.screen().layout("id:open-settings")?.ok_or("missing open-settings")?.bounds.size;
            assert!(
                (size.width.0 - expected).abs() <= 0.5 && (size.height.0 - expected).abs() <= 0.5,
                "{os:?}: capsule button must be square {expected}x{expected}, got {size:?}"
            );
            assert!(
                app.screen().layout("id:empty-menu")?.is_none(),
                "{os:?}: empty menu button must stay hidden in capsule"
            );
            assert!(
                app.screen().layout("id:drawn-empty")?.is_none(),
                "{os:?}: empty menu button must stay hidden when drawn"
            );
        }
        Ok(())
    }
}
