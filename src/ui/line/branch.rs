use nsh_base::{MenuButtonItem, PopoverEvent, popover};
use nsh_core::prelude::*;

use super::menu::{card, heading, row, tick, words};
use crate::ui::{button::system_menu, chip::branch_chip, tokens};

const HEADING: &str = "Where the work goes";

/// One place the next session's work can go: here, or on a new branch in a folder of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchChoice {
    pub key: SharedString,
    pub title: SharedString,
    pub about: SharedString,
    pub chosen: bool,
}

/// The branch chip beside the folder chip, and the menu it opens: on a computer a card over the
/// Line, on a phone the system's menu.
pub struct BranchMenu<Ways, Take, Open> {
    pub ways: Ways,
    pub on_take: Take,
    pub on_open: Open,
}

impl<Ways, Take, Open> BranchMenu<Ways, Take, Open>
where
    Ways: Fn() -> Vec<BranchChoice> + Copy + 'static,
    Take: Fn(&SharedString) + Copy + 'static,
    Open: Fn() + Copy + 'static,
{
    pub fn build(
        self,
        says: impl Fn() -> SharedString + Copy + 'static,
        spoken: impl Fn() -> SharedString + Copy + 'static,
    ) -> AnyElement {
        let Self { ways, on_take, on_open } = self;
        let chip = branch_chip(says, spoken);
        if !is_desktop() {
            let items = move || way_items(&ways());
            let take = move |id: &str| on_take(&SharedString::from(id.to_owned()));
            return system_menu(spoken, items, take, chip).into_element();
        }
        let listed = signal(false);
        let way = move |way: ReadSignal<BranchChoice>, _| {
            let key = way.with_untracked(|way| way.key.clone());
            let chosen = move || way.with(|way| way.chosen);
            let title = move || way.with(|way| way.title.clone());
            row()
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
                .child(words(title, move || way.with(|way| way.about.clone())))
                .child(tick(16.0, chosen))
        };
        let list = move || {
            card(300.0).child(view().gap_0p5().child(heading(HEADING)).child(each(
                ways,
                |way: &BranchChoice| way.key.clone(),
                way,
            )))
        };
        popover()
            .open(move || Some(listed.get()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    if *open {
                        on_open();
                    }
                    listed.set(*open);
                }
            })
            .placement(Placement::Top)
            .align(Align::Start)
            .offset(px(8.0))
            .margin(px(tokens::MARGIN))
            .trigger(chip)
            .child(dynamic(list))
            .into_element()
    }
}

/// The ways as the system's menu shows them: one section, one of them ticked.
fn way_items(ways: &[BranchChoice]) -> Vec<MenuButtonItem> {
    let item = |way: &BranchChoice| {
        MenuButtonItem::new(way.key.clone(), way.title.clone()).subtitle(way.about.clone()).checked(way.chosen)
    };
    vec![MenuButtonItem::section(HEADING, ways.iter().map(item)).single_selection(true)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_menu_offers_each_way_in_one_section_and_ticks_the_one_chosen() {
        let way = |key: &str, title: &str, chosen: bool| BranchChoice {
            key: key.to_owned().into(),
            title: title.to_owned().into(),
            about: "In a folder of its own".into(),
            chosen,
        };
        let ways = [way("here", "Here, on main", false), way("trunk", "A new branch from main", true)];
        let [section] = way_items(&ways).try_into().expect("one section");
        assert_eq!(section.label, HEADING);
        assert!(section.inline && section.single_selection);
        assert_eq!(section.items.iter().map(|item| item.checked).collect::<Vec<_>>(), [Some(false), Some(true)]);
        assert_eq!(section.items[1].id, "trunk");
    }
}
