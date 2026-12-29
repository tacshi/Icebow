use crate::i18n::{l, tr};
use crate::ui::room;
use std::rc::Rc;

use nsh_base::{MenuButtonItem, PopoverEvent, popover};
use nsh_core::prelude::*;

use super::menu::{card, heading, row, tick, words};
use crate::{
    keybindings::{NavZone, focus_scope},
    ui::{
        button::NavFocusable,
        chip::{BRANCH_CHIP_LEAST, branch_chip},
        icons::{Icon, icon},
        layout::system_menu,
        motion,
        text::{STRONG, Type, label},
    },
};

const HEADING: &str = "app.line_branch.where_the_work_goes";
const CARRY_ON: &str = "app.line_branch.carry_on_a_branch";
const CARRIED_MOST: f32 = 320.0;

/// One place the next session's work can go: here, on a new branch, or on a branch there already,
/// each but the first in a folder of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchChoice {
    pub key: SharedString,
    pub title: SharedString,
    pub about: SharedString,
    pub chosen: bool,
    /// Whether it can be chosen: a branch checked out in another folder cannot be, git says.
    pub enabled: bool,
}

/// The branch chip beside the folder chip, and the menu it opens: on a computer an anchored
/// menu over the Line with full keyboard and remote-navigation trap support; on a phone the
/// system's menu, with secondary branches in a submenu.
pub struct BranchMenu<Ways, Others, Take, Open> {
    pub ways: Ways,
    pub others: Others,
    pub on_take: Take,
    pub on_open: Open,
}

impl<Ways, Others, Take, Open> BranchMenu<Ways, Others, Take, Open>
where
    Ways: Fn() -> Vec<BranchChoice> + Copy + 'static,
    Others: Fn() -> Vec<BranchChoice> + Copy + 'static,
    Take: Fn(&SharedString) + Copy + 'static,
    Open: Fn() + Copy + 'static,
{
    pub fn build(
        self,
        says: impl Fn() -> SharedString + Copy + 'static,
        spoken: impl Fn() -> SharedString + Copy + 'static,
    ) -> AnyElement {
        let Self { ways, others, on_take, on_open } = self;
        let chip = branch_chip(says, spoken);
        if !is_desktop() {
            let items = move || way_items(&ways(), &others());
            let take = move |id: &str| on_take(&SharedString::from(id.to_owned()));
            return system_menu(spoken, items, take, chip)
                .flex_shrink(room::GIVES_WAY)
                .min_w(px(BRANCH_CHIP_LEAST))
                .into_element();
        }
        let listed = signal(false);
        let carrying = signal(false);
        let choice_row = move |entry: ReadSignal<(usize, BranchChoice)>, _| {
            let (idx, key, initial_chosen) = entry.with_untracked(|(idx, c)| (*idx, c.key.clone(), c.chosen));
            let chosen = move || entry.with(|(_, c)| c.chosen);
            let enabled = move || entry.with(|(_, c)| c.enabled);
            let title = move || entry.with(|(_, c)| c.title.clone());
            let key_nav = key.clone();
            row()
                .role(AccessibilityRole::Menuitem)
                .selected(chosen)
                .disabled(move || !enabled())
                .disabled_style(|s| s.opacity(0.5))
                .accessibility_label(move || {
                    Some(SharedString::from(if chosen() {
                        format!("{}, chosen", title())
                    } else {
                        title().to_string()
                    }))
                })
                .on_press(move || {
                    if enabled() {
                        on_take(&key);
                        carrying.set(false);
                        listed.set(false);
                    }
                })
                .nav_focus_in_trap_when(
                    (idx.min(240) as u8).saturating_add(1),
                    10,
                    initial_chosen,
                    enabled,
                    move || {
                        on_take(&key_nav);
                        carrying.set(false);
                        listed.set(false);
                        true
                    },
                )
                .child(words(title, move || entry.with(|(_, c)| c.about.clone())))
                .child(tick(16.0, chosen))
        };
        let keyed_ways = move || ways().into_iter().enumerate().collect::<Vec<_>>();
        let keyed_others = move || others().into_iter().enumerate().collect::<Vec<_>>();
        let key = |(_, choice): &(usize, BranchChoice)| choice.key.clone();
        let carry_entry = move || {
            when(
                move || !others().is_empty(),
                move || {
                    row()
                        .role(AccessibilityRole::Menuitem)
                        .accessibility_label(l(CARRY_ON))
                        .on_press(move || carrying.set(true))
                        .nav_focus_in_trap(250, 10, false, move || {
                            carrying.set(true);
                            true
                        })
                        .child(words(
                            || SharedString::from(format!("{}\u{2026}", tr(CARRY_ON))),
                            || tr("app.line_branch.in_a_folder_of_its_own"),
                        ))
                        .child(
                            view()
                                .flex_shrink_0()
                                .text_color(crate::ui::paint::MUTED_FG)
                                .child(icon(Icon::ChevronRight, 14.0)),
                        )
                },
            )
        };
        let top_level = move || {
            view()
                .role(AccessibilityRole::Menu)
                .gap_0p5()
                .child(heading(l(HEADING)))
                .child(each(keyed_ways, key, choice_row))
                .child(carry_entry())
        };
        let sub_level = move || {
            let back_btn = row()
                .role(AccessibilityRole::Menuitem)
                .accessibility_label(tr("app.line_branch.back_to_where_the_work_goes"))
                .on_press(move || carrying.set(false))
                .nav_focus_in_trap(0, 10, false, move || {
                    carrying.set(false);
                    true
                })
                .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Back, 14.0)))
                .child(label(l(CARRY_ON), Type::Meta).font_weight(STRONG).text_color(crate::ui::paint::MUTED_FG));
            view().role(AccessibilityRole::Menu).gap_0p5().child(back_btn).child(
                scroll().max_h(px(CARRIED_MOST)).label(tr(CARRY_ON)).child(view().gap_0p5().child(each(
                    keyed_others,
                    key,
                    choice_row,
                ))),
            )
        };
        let popup_body = move || {
            focus_scope(
                NavZone::Session,
                move || listed.get(),
                true,
                Some(Rc::new(move || {
                    if carrying.get_untracked() {
                        carrying.set(false);
                    } else {
                        listed.set(false);
                    }
                    true
                })),
                move || {
                    card(300.0)
                        .gap_0p5()
                        .child(when(move || !carrying.get(), top_level))
                        .child(when(move || carrying.get(), sub_level))
                },
            )
        };
        let trigger = chip.nav_focus_scoped(NavZone::Session, 2, 30, false, move || {
            let next = !listed.get_untracked();
            if next {
                carrying.set(false);
                on_open();
            }
            listed.set(next);
            true
        });
        let pop = popover()
            .open(move || Some(listed.get()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    if *open {
                        carrying.set(false);
                        on_open();
                    } else {
                        carrying.set(false);
                    }
                    listed.set(*open);
                }
            })
            .placement(Placement::Top)
            .align(Align::Start)
            .offset(px(8.0))
            .margin(px(room::MARGIN))
            .trigger(trigger)
            .child(popup_body());
        motion::animate_popover(pop, Placement::Top, Align::Start)
            .flex_row()
            .flex_shrink(room::GIVES_WAY)
            .min_w(px(BRANCH_CHIP_LEAST))
            .into_element()
    }
}

/// The ways as the system's menu shows them: one section, one of them ticked, the branches to
/// carry on in a submenu at its end.
fn way_items(ways: &[BranchChoice], others: &[BranchChoice]) -> Vec<MenuButtonItem> {
    let item = |way: &BranchChoice| {
        MenuButtonItem::new(way.key.clone(), way.title.clone())
            .subtitle(way.about.clone())
            .checked(way.chosen)
            .disabled(!way.enabled)
    };
    let mut items: Vec<MenuButtonItem> = ways.iter().map(item).collect();
    if !others.is_empty() {
        items.push(MenuButtonItem::submenu(tr(CARRY_ON), others.iter().map(item)).single_selection(true));
    }
    vec![MenuButtonItem::section(tr(HEADING), items).single_selection(true)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn way(key: &str, title: &str, chosen: bool) -> BranchChoice {
        BranchChoice {
            key: key.to_owned().into(),
            title: title.to_owned().into(),
            about: "In a folder of its own".into(),
            chosen,
            enabled: true,
        }
    }

    #[test]
    fn the_system_menu_offers_each_way_in_one_section_and_ticks_the_one_chosen() {
        let ways = [way("here", "Here, on main", false), way("trunk", "A new branch from main", true)];
        let [section] = way_items(&ways, &[]).try_into().expect("one section");
        assert_eq!(section.label, tr(HEADING));
        assert!(section.inline && section.single_selection);
        assert_eq!(section.items.iter().map(|item| item.checked).collect::<Vec<_>>(), [Some(false), Some(true)]);
        assert_eq!(section.items[1].id, "trunk");
    }

    #[test]
    fn the_branches_to_carry_on_are_a_submenu_where_one_checked_out_elsewhere_cannot_be_chosen() {
        let ways = [way("here", "Here, on main", true)];
        let others = [
            way("branch:tide-fix", "tide-fix", false),
            BranchChoice { enabled: false, ..way("branch:w4", "icebow/w4", false) },
        ];
        let [section] = way_items(&ways, &others).try_into().expect("one section");
        let [_, carried] = section.items.as_slice() else { panic!("the ways, then the branches: {:?}", section.items) };
        assert_eq!(carried.label, tr(CARRY_ON));
        assert_eq!(carried.items.iter().map(|item| item.disabled).collect::<Vec<_>>(), [false, true]);
    }
}
