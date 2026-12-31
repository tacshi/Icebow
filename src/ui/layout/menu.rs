//! A menu on the content that opens it: the system's own where the system has one, and the app's
//! drawing of the same items in a browser, which has none.

use std::rc::Rc;

use nsh_base::{MenuButtonItem, MenuEvent, MenuPresentation, SubmenuElement};
use nsh_core::{element::IntoChild, platform::Os, prelude::*};

use crate::ui::{
    button::focus_ring,
    icons::{Icon, data_url, icon},
    room,
    text::{STRONG, Type, label},
    tokens::{self, Ink},
};

/// `content` opens the system's own menu of `items` when pressed (phones
/// and tablets); the chosen item's id goes to `on_select`. What opens it
/// covers the content and is what screen readers find, as `name`.
pub fn system_menu<M>(
    name: impl Fn() -> SharedString + 'static,
    items: impl Fn() -> Vec<MenuButtonItem> + 'static,
    on_select: impl Fn(&str) + 'static,
    content: impl IntoChild<M>,
) -> ContentMenuElement {
    content_menu()
        .items(items)
        .name(name)
        .on_select(move |id: &SharedString| on_select(id))
        .child(view().min_w(px(0.0)).flex_shrink(1.0).accessibility_elements_hidden(true).child(content))
}

#[derive(Clone, PartialEq, Props)]
pub struct ContentMenuProps {
    #[prop(default)]
    items: Prop<Vec<MenuButtonItem>>,
    #[prop(default)]
    name: Prop<SharedString>,
    #[prop(default)]
    disabled: Prop<bool>,
    children: Prop<Children>,
}

#[derive(Clone, PartialEq, Event)]
pub enum ContentMenuEvent {
    /// The id of the item chosen. The menu has closed.
    #[args(id)]
    Select(SharedString),
    /// A menu the app draws opened, or is gone. The system's own does not say, and leaves the
    /// keyboard and its focus as they are.
    #[args(open)]
    Shown(bool),
}

#[component]
pub fn ContentMenu(props: ContentMenuProps, cx: Scope<ContentMenuEvent>) -> impl IntoElement {
    let ContentMenuProps { items, name, disabled, children } = props;
    let choose = move |id: &SharedString| cx.emit(ContentMenuEvent::Select(id.clone()));
    let shown = move |on: bool| cx.emit(ContentMenuEvent::Shown(on));
    if os() != Os::Web {
        return nsh_base::menu_button()
            .items(items)
            .accessibility_label(move || Some(name.get()))
            .disabled(disabled)
            .on_select(choose)
            .child(children)
            .into_element();
    }
    view()
        .disabled(disabled)
        .child(children)
        .child(view().absolute().inset_0().child(drawn(items, name, disabled, choose, shown)))
        .into_element()
}

/// The menu a browser shows: a sheet on a phone, a popup where there is room for one.
fn drawn(
    items: Prop<Vec<MenuButtonItem>>,
    name: Prop<SharedString>,
    disabled: Prop<bool>,
    choose: impl Fn(&SharedString) + Copy + 'static,
    shown: impl Fn(bool) + Copy + 'static,
) -> impl IntoElement {
    // Kept up to date while closed, as the system's is: what an app loads for its menu is there by
    // the time it opens. One that is open keeps the items it opened with.
    let latest = signal(Vec::new());
    effect(move || latest.set(items.get()));
    let sheet = || !is_desktop() && room::compact();
    let cover = nsh_base::button()
        .size_full()
        .rounded(crate::ui::paint::CORNER_SM)
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(name.get()))
        .disabled(move || disabled.get() || latest.with(Vec::is_empty));
    of_the_app(sheet)
        .size_full()
        .on_open_change(move |event: &MenuEvent| {
            if matches!(event, MenuEvent::OpenChange(true, _)) {
                shown(true);
            }
        })
        .on_close(move || shown(false))
        .trigger(cover)
        .child(dynamic(move || latest.with_untracked(|items| level(items, false, choose))))
}

/// On a computer, a menu of `items` that hangs from `trigger`, where the system's would open at the
/// pointer. It is there while `open` is on.
pub fn anchored_menu(
    items: impl Fn() -> Vec<MenuButtonItem> + 'static,
    open: Signal<bool>,
    on_select: impl Fn(&str) + 'static,
    trigger: nsh_base::ButtonElement,
) -> nsh_base::MenuElement {
    anchored_menu_placed(items, open, || Placement::Bottom, Align::End, on_select, trigger)
}

/// Like [`anchored_menu`], placing the popup on the side returned by `placement` with `align`
/// (e.g. `Placement::Top` above a selection or bottom bar so the popup does not cover the text).
pub fn anchored_menu_placed(
    items: impl Fn() -> Vec<MenuButtonItem> + 'static,
    open: Signal<bool>,
    placement: impl Fn() -> Placement + 'static,
    align: Align,
    on_select: impl Fn(&str) + 'static,
    trigger: nsh_base::ButtonElement,
) -> nsh_base::MenuElement {
    let on_select = stored(Rc::new(on_select));
    let choose = move |id: &SharedString| {
        // What it does may take this menu away.
        let on_select = on_select.get();
        on_select(id);
    };
    of_the_app(|| false)
        .open(move || Some(open.get()))
        .placement(placement)
        .on_open_change(move |event: &MenuEvent| {
            if let MenuEvent::OpenChange(on, _) = event {
                open.set(*on);
            }
        })
        .align(align)
        .trigger(trigger)
        .child(dynamic(move || level(&items(), false, choose)))
}

/// A menu as the app draws it, without what opens it and its items.
fn of_the_app(sheet: impl Fn() -> bool + Copy + 'static) -> nsh_base::MenuElement {
    nsh_base::menu()
        .presentation(move || if sheet() { MenuPresentation::Sheet } else { MenuPresentation::Popover })
        .offset(px(6.0))
        .margin(px(room::MARGIN))
        .popup_style(move |s| {
            let s = s.p_1().border_1().border_color(crate::ui::paint::BORDER).bg(crate::ui::paint::CARD).shadow_lg();
            if sheet() {
                s.rounded_t(px(16.0)).pb(px(8.0))
            } else {
                s.min_w(px(200.0)).max_w(px(320.0)).rounded(crate::ui::paint::CORNER_MD)
            }
        })
        .backdrop_style(|s| s.bg(|| tokens::ink(Ink::Scrim).opacity(0.3)))
}

/// One level of the menu: its items in order, each section titled and set apart by a line.
fn level(
    items: &[MenuButtonItem],
    one_choice: bool,
    choose: impl Fn(&SharedString) + Copy + 'static,
) -> Vec<AnyElement> {
    let mut rows: Vec<AnyElement> = Vec::new();
    let mut after_section = false;
    for item in items {
        let section = item.inline && !item.items.is_empty();
        if (section || after_section) && !rows.is_empty() {
            rows.push(nsh_base::menu_separator().h(px(1.0)).mx_2().my_1().bg(crate::ui::paint::BORDER).into_element());
        }
        after_section = section;
        if section {
            if !item.label.is_empty() {
                rows.push(title(item.label.clone()));
            }
            rows.extend(level(&item.items, item.single_selection, choose));
        } else if item.items.is_empty() {
            rows.push(action(item, one_choice, choose).into_element());
        } else {
            rows.push(submenu(item, choose).into_element());
        }
    }
    rows
}

/// A section's title. An item that cannot be chosen, so it goes with its level's when a submenu
/// takes their place.
fn title(says: SharedString) -> AnyElement {
    nsh_base::menu_item()
        .disabled(true)
        .role(AccessibilityRole::Header)
        .px_3()
        .pt_1p5()
        .pb_1()
        .child(label(says, Type::Meta).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG))
        .into_element()
}

fn action(
    item: &MenuButtonItem,
    one_choice: bool,
    choose: impl Fn(&SharedString) + Copy + 'static,
) -> nsh_base::MenuItemElement {
    let id = item.id.clone();
    let row = row_of(item).on_select(move || choose(&id));
    let Some(on) = item.checked else { return row };
    let role = if one_choice { AccessibilityRole::MenuItemRadio } else { AccessibilityRole::MenuItemCheckbox };
    row.checked(on)
        .role(role)
        .child(view().size(px(16.0)).flex_shrink_0().when(on, |v| v.child(icon(Icon::Check, 16.0))))
}

fn submenu_checked_label(item: &MenuButtonItem) -> SharedString {
    let selected = crate::i18n::tr("app.widgets_agents.selected");
    match item.subtitle.as_deref().filter(|s| !s.is_empty()) {
        Some(subtitle) => SharedString::from(format!("{}, {subtitle}, {selected}", item.label)),
        None => SharedString::from(format!("{}, {selected}", item.label)),
    }
}

fn submenu(item: &MenuButtonItem, choose: impl Fn(&SharedString) + Copy + 'static) -> SubmenuElement {
    let (items, one_choice) = (item.items.clone(), item.single_selection);
    let onward = view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronRight, 14.0));
    let back = pressed(nsh_base::button())
        .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronLeft, 16.0)))
        .child(label(item.label.clone(), Type::Body).font_weight(STRONG).number_of_lines(1).flex_1().min_w(px(0.0)));
    let trigger = row_of(item)
        .when_some(item.checked, |row, on| {
            let row = row.checked(on);
            if on { row.accessibility_label(submenu_checked_label(item)) } else { row }
        })
        .child(onward);
    nsh_base::submenu()
        .disabled(item.disabled)
        .offset(px(4.0))
        .trigger(trigger)
        .back(back)
        .child(dynamic(move || level(&items, one_choice, choose)))
}

/// What every row of a menu shows: its icon, its name and the line under it.
fn row_of(item: &MenuButtonItem) -> nsh_base::MenuItemElement {
    let says = view()
        .flex_1()
        .min_w(px(0.0))
        .child(label(item.label.clone(), if is_desktop() { Type::Step } else { Type::Body }).number_of_lines(1))
        .when_some(item.subtitle.clone(), |v, subtitle| {
            v.child(label(subtitle, Type::Meta).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG))
        });
    pressed(nsh_base::menu_item())
        .disabled(item.disabled)
        .destructive(item.destructive)
        .when(item.destructive, |row| row.text_color(crate::ui::paint::DESTRUCTIVE))
        .disabled_style(|s| s.opacity(0.5))
        .when_some(item.svg.clone(), |row, glyph| {
            row.child(svg(data_url(&glyph.replace("#000", "currentColor"))).size(px(16.0)).flex_shrink_0())
        })
        .child(says)
}

/// The room and the feel of a row a finger or a pointer presses.
fn pressed<E: Styled + ComponentBuilder>(row: E) -> E {
    let tall = if is_desktop() { 30.0 } else { room::touch_target() };
    row.flex_row()
        .items_center()
        .gap_2p5()
        .min_h(px(tall))
        .px_3()
        .py_1()
        .rounded(crate::ui::paint::CORNER_SM)
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .focus(|s| s.bg(crate::ui::paint::MUTED))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use nsh_core::platform::Idiom;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;

    #[component]
    fn Offered() -> impl IntoElement {
        let chosen = signal(SharedString::from("none"));
        let items = || {
            let models = [
                MenuButtonItem::new("model:small", "Small").checked(true),
                MenuButtonItem::new("model:large", "Large"),
            ];
            vec![
                MenuButtonItem::section("Attach", [MenuButtonItem::new("files", "Files").svg(Icon::File.bar_symbol())]),
                MenuButtonItem::section(
                    "Settings",
                    [MenuButtonItem::submenu("Model", models).subtitle("Small").single_selection(true)],
                ),
            ]
        };
        let choose = move |id: &str| chosen.set(id.to_owned().into());
        let face = || view().size(px(48.0));
        view()
            .items_start()
            .child(system_menu(|| "More".into(), items, choose, face()).test_id("more"))
            .child(system_menu(|| "Off".into(), items, choose, face()).disabled(true).test_id("off"))
            .child(system_menu(|| "Empty".into(), Vec::new, choose, face()).test_id("empty"))
            .child(label(move || format!("chose {}", chosen.get()), Type::Step))
    }

    fn started(os: Os, idiom: Idiom) -> Headless {
        let mut config = EngineConfig::new(Root::of::<Offered>());
        config.environment.os = os;
        config.environment.idiom = idiom;
        config.viewport = nsh_core::Size::new(px(390.0), px(844.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:more").unwrap();
        app
    }

    #[test]
    fn a_browser_draws_the_menu_no_system_draws_for_it() {
        for idiom in [Idiom::Phone, Idiom::Desktop] {
            let mut app = started(Os::Web, idiom);
            let placed = |of: &str| app.screen().layout(of).unwrap().unwrap().bounds;
            assert_eq!(placed("label:More"), placed("id:more"), "what opens it covers the content");
            app.press("label:More").unwrap();
            app.wait_for("Attach").unwrap();
            app.press("text:Model").unwrap();
            app.wait_for("Large").unwrap();
            app.press("Large").unwrap();
            app.wait_for("chose model:large").unwrap();
            app.wait_for_gone("Large", Duration::from_secs(5)).unwrap();
            app.press("label:More").unwrap();
            app.wait_for("Files").unwrap();
            app.press("Files").unwrap();
            app.wait_for("chose files").unwrap();
        }
    }

    #[test]
    fn a_menu_that_is_off_or_has_nothing_to_offer_stays_shut() {
        for id in ["label:Off", "label:Empty"] {
            let mut app = started(Os::Web, Idiom::Phone);
            let _ = app.press(id);
            assert!(!app.shows("Attach"), "{id}");
            app.press("label:More").unwrap();
            app.wait_for("Attach").unwrap();
        }
    }

    #[test]
    fn a_checked_submenu_reports_its_checked_state_in_a_browser() {
        #[component]
        fn CheckedSubmenu() -> impl IntoElement {
            let items = || {
                let models = [MenuButtonItem::new("m1", "Model 1").checked(true)];
                vec![MenuButtonItem::section(
                    "Which agent",
                    [
                        MenuButtonItem::submenu("Antigravity", models.clone())
                            .subtitle("Model 1")
                            .checked(true)
                            .svg(Icon::Check.bar_symbol()),
                        MenuButtonItem::submenu("Codex", models),
                    ],
                )]
            };
            view().items_start().child(system_menu(|| "More".into(), items, |_| {}, view().size(px(48.0))))
        }

        for idiom in [Idiom::Phone, Idiom::Desktop] {
            let mut config = EngineConfig::new(Root::of::<CheckedSubmenu>());
            config.environment.os = Os::Web;
            config.environment.idiom = idiom;
            config.viewport = nsh_core::Size::new(px(390.0), px(844.0));
            let mut app = Headless::start(config).unwrap();
            app.wait_for("label:More").unwrap();
            app.press("label:More").unwrap();
            app.wait_for("Antigravity").unwrap();
            let active = format!("label:Antigravity, Model 1, {}", crate::i18n::tr("app.widgets_agents.selected"));
            app.wait_for(&active).unwrap();
            if idiom == Idiom::Phone {
                let state = app.screen().accessibility_state(&active).unwrap();
                assert_eq!(state.checked, Some(nsh_core::Checked::True), "{idiom:?}: {state:?}");
            }
            assert_eq!(app.screen().count("label:/^Codex.*Selected/").unwrap(), 0);
            app.press(&active).unwrap();
            app.wait_for("Model 1").unwrap();
        }
    }

    #[test]
    fn a_phones_app_still_leaves_the_menu_to_the_system() {
        for os in [Os::Ios, Os::Android] {
            let mut app = started(os, Idiom::Phone);
            let _ = app.press("label:More");
            assert!(!app.shows("Attach"), "{os:?} draws none of its own");
        }
    }
}
