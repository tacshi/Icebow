use std::rc::Rc;

use nsh_base::{MenuButtonItem, PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use super::menu::{card, heading, row, tick, words};
use crate::{
    keybindings::{RemoteNavZone, remote_focus_scope},
    ui::{
        button::{RemoteFocusable, system_menu},
        chip::branch_chip,
        icons::{Icon, icon},
        text::{STRONG, Type, label},
        tokens,
    },
};

const HEADING: &str = "Where the work goes";
const CARRY_ON: &str = "Carry on a branch";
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

/// The branch chip beside the folder chip, and the menu it opens: on a computer a card over the
/// Line, the branches and pull requests to carry on on a card of their own; on a phone the system's
/// menu, those in a submenu.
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
            return system_menu(spoken, items, take, chip).flex_shrink(1.0).min_w(px(0.0)).into_element();
        }
        let listed = signal(false);
        let within = signal(false);
        let choice = move |choice: ReadSignal<BranchChoice>, idx: ReadSignal<usize>| {
            let key = choice.with_untracked(|choice| choice.key.clone());
            let key_remote = key.clone();
            let chosen = move || choice.with(|choice| choice.chosen);
            let enabled = move || choice.with(|choice| choice.enabled);
            let title = move || choice.with(|choice| choice.title.clone());
            let row_num = idx.get_untracked().saturating_add(1).min(u8::MAX as usize) as u8;
            row()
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
                    on_take(&key);
                    listed.set(false);
                })
                .remote_focus_scoped_when(
                    RemoteNavZone::Session,
                    row_num,
                    0,
                    choice.with_untracked(|c| c.chosen) || row_num == 1,
                    enabled,
                    move || {
                        on_take(&key_remote);
                        listed.set(false);
                        true
                    },
                )
                .child(words(title, move || choice.with(|choice| choice.about.clone())))
                .child(tick(16.0, chosen))
        };
        let key = |choice: &BranchChoice| choice.key.clone();
        let top = move || {
            let carry = move || {
                row()
                    .accessibility_label(CARRY_ON)
                    .on_press(move || within.set(true))
                    .remote_focus_scoped(RemoteNavZone::Session, 250, 0, false, move || {
                        within.set(true);
                        true
                    })
                    .child(words(
                        || SharedString::from(format!("{CARRY_ON}\u{2026}")),
                        || SharedString::from("In a folder of its own"),
                    ))
                    .child(
                        view()
                            .flex_shrink_0()
                            .text_color(|| theme().muted_foreground)
                            .child(icon(Icon::ChevronRight, 14.0)),
                    )
            };
            view()
                .gap_0p5()
                .child(heading(HEADING))
                .child(each(ways, key, choice))
                .child(when(move || !others().is_empty(), carry))
        };
        let carried = move || {
            let back = row()
                .accessibility_label("Back to where the work goes")
                .on_press(move || within.set(false))
                .remote_focus_scoped(RemoteNavZone::Session, 0, 0, false, move || {
                    within.set(false);
                    true
                })
                .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::Back, 14.0)))
                .child(label(CARRY_ON, Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground));
            let all = scroll()
                .max_h(px(CARRIED_MOST))
                .label(CARRY_ON)
                .child(view().gap_0p5().child(each(others, key, choice)));
            view().gap_0p5().child(back).child(all)
        };
        let list = move || {
            remote_focus_scope(
                RemoteNavZone::Session,
                move || listed.get(),
                true,
                Some(Rc::new(move || {
                    if within.get_untracked() {
                        within.set(false);
                    } else {
                        listed.set(false);
                    }
                    true
                })),
                move || {
                    let panel = dynamic(move || {
                        if within.get() {
                            untracked(|| carried().into_element())
                        } else {
                            untracked(|| top().into_element())
                        }
                    });
                    card(300.0).child(panel)
                },
            )
        };
        super::motion::animate_popover(
            popover()
                .open(move || Some(listed.get()))
                .on_open_change(move |event: &PopoverEvent| {
                    if let PopoverEvent::OpenChange(open, _) = event {
                        if *open {
                            within.set(false);
                            on_open();
                        }
                        listed.set(*open);
                    }
                })
                .placement(Placement::Top)
                .align(Align::Start)
                .offset(px(8.0))
                .margin(px(tokens::MARGIN))
                .trigger(chip.remote_focus_scoped(
                    crate::keybindings::RemoteNavZone::Session,
                    2,
                    30,
                    false,
                    move || {
                        let next = !listed.get_untracked();
                        if next {
                            within.set(false);
                            on_open();
                        }
                        listed.set(next);
                        true
                    },
                ))
                .child(dynamic(list)),
            Placement::Top,
            Align::Start,
        )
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
        items.push(MenuButtonItem::submenu(CARRY_ON, others.iter().map(item)).single_selection(true));
    }
    vec![MenuButtonItem::section(HEADING, items).single_selection(true)]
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
        assert_eq!(section.label, HEADING);
        assert!(section.inline && section.single_selection);
        assert_eq!(section.items.iter().map(|item| item.checked).collect::<Vec<_>>(), [Some(false), Some(true)]);
        assert_eq!(section.items[1].id, "trunk");
    }

    #[test]
    fn the_branches_to_carry_on_are_a_submenu_where_one_checked_out_elsewhere_cannot_be_chosen() {
        let ways = [way("here", "Here, on main", true)];
        let others = [
            way("branch:tide-fix", "tide-fix", false),
            BranchChoice { enabled: false, ..way("branch:w4", "alton/w4", false) },
        ];
        let [section] = way_items(&ways, &others).try_into().expect("one section");
        let [_, carried] = section.items.as_slice() else { panic!("the ways, then the branches: {:?}", section.items) };
        assert_eq!(carried.label, CARRY_ON);
        assert_eq!(carried.items.iter().map(|item| item.disabled).collect::<Vec<_>>(), [false, true]);
    }
}
