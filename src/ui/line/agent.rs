use nsh_base::{ButtonElement, MenuButtonItem, PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use crate::ui::{
    button::{focus_ring, glyph_tile, system_menu, tile_row},
    chip::{agent_chip, agent_spoken},
    icons::{Icon, icon},
    motion,
    settings::Pick,
    text::{STRONG, Type, label},
    tokens::{self, Corner, Ink},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taker {
    pub key: SharedString,
    pub name: SharedString,
    pub chosen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choosable {
    pub key: SharedString,
    pub name: SharedString,
    pub says: SharedString,
    pub own: bool,
    pub choices: Vec<Pick>,
    pub chosen: SharedString,
}

pub struct AgentMenu<Takers, Take, Title, All, Open, Choose> {
    pub takers: Takers,
    pub on_take: Take,
    pub title: Title,
    pub options: All,
    pub on_open: Open,
    pub on_choose: Choose,
}

fn row() -> ButtonElement {
    nsh_base::button()
        .flex_row()
        .items_center()
        .gap_2()
        .px_2()
        .py_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted))
        .focus_visible(focus_ring)
}

fn heading(says: impl IntoReactive<SharedString>) -> Text {
    label(says, Type::Meta).px_2().py_1p5().font_weight(STRONG).text_color(|| theme().muted_foreground)
}

fn tick(size: f32, shown: impl Fn() -> bool + 'static) -> View {
    view()
        .size(px(size))
        .flex_shrink_0()
        .text_color(|| tokens::ink(Ink::Live))
        .style_when(move || !shown(), |s| s.opacity(0.0))
        .child(icon(Icon::Check, size))
}

impl<Takers, Take, Title, All, Open, Choose> AgentMenu<Takers, Take, Title, All, Open, Choose>
where
    Takers: Fn() -> Vec<Taker> + Copy + 'static,
    Take: Fn(&SharedString) + Copy + 'static,
    Title: Fn() -> SharedString + Copy + 'static,
    All: Fn() -> Vec<Choosable> + Copy + 'static,
    Open: Fn() + Copy + 'static,
    Choose: Fn(&SharedString, &SharedString) + Copy + 'static,
{
    pub fn build(
        self,
        agent: impl Fn() -> SharedString + Copy + 'static,
        model: impl Fn() -> SharedString + Copy + 'static,
    ) -> AnyElement {
        let Self { takers, on_take, title, options: all, on_open, on_choose } = self;
        let chip = agent_chip(agent, model);
        if !is_desktop() {
            untracked(on_open);
            let items = move || agent_items(&takers(), &title(), &all());
            let select = move |id: &str| match picked(id) {
                Some(Picked::Agent(key)) => on_take(&key),
                Some(Picked::Choice(option, value)) => on_choose(&option, &value),
                None => {}
            };
            return system_menu(agent_spoken(agent, model), items, select, chip).into_element();
        }
        let listed = signal(false);
        let within = signal(None::<SharedString>);
        let several = move || takers().len() > 1;
        let agents = move || {
            let taker = move |taker: ReadSignal<Taker>, _| {
                let key = taker.with_untracked(|taker| taker.key.clone());
                let ticked = move || taker.with(|taker| taker.chosen);
                let logo = taker.with_untracked(|taker| Icon::of_agent(&taker.name));
                tile_row(
                    glyph_tile(logo),
                    move || taker.with(|taker| taker.name.clone()),
                    None::<View>,
                    tick(18.0, ticked),
                )
                .accessibility_label(move || {
                    let name = taker.with(|taker| taker.name.clone());
                    Some(SharedString::from(if ticked() { format!("{name}, chosen") } else { name.to_string() }))
                })
                .on_press(move || on_take(&key))
            };
            view().gap_0p5().child(heading("Which agent")).child(each(takers, |taker: &Taker| taker.key.clone(), taker))
        };
        let options = move || {
            let option = move |option: ReadSignal<Choosable>, _| {
                let key = option.with_untracked(|option| option.key.clone());
                let name = move || option.with(|option| option.name.clone());
                let says = move || option.with(|option| option.says.clone());
                let own = move || option.with(|option| option.own);
                row()
                    .accessibility_label(move || Some(SharedString::from(format!("{}: {}", name(), says()))))
                    .on_press(move || within.set(Some(key.clone())))
                    .child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1).flex_shrink_0())
                    .child(view().flex_1())
                    .child(label(says, Type::Step).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)).style_with(
                        move |s| {
                            if own() {
                                s.text_color(|| theme().foreground)
                            } else {
                                s.text_color(|| theme().muted_foreground)
                            }
                        },
                    ))
                    .child(
                        view()
                            .flex_shrink_0()
                            .text_color(|| theme().muted_foreground)
                            .child(icon(Icon::ChevronRight, 14.0)),
                    )
            };
            view().gap_0p5().child(heading(title)).child(each(all, |option: &Choosable| option.key.clone(), option))
        };
        let top = move || {
            let split = move || several() && !all().is_empty();
            view()
                .gap_1()
                .child(when(several, agents))
                .child(when(split, || view().h(px(1.0)).mx_2().bg(|| theme().border)))
                .child(when(move || !all().is_empty(), options))
        };
        let choices = move |key: SharedString| {
            let of = {
                let key = key.clone();
                move || all().into_iter().find(|option| option.key == key)
            };
            let back = {
                let of = of.clone();
                row()
                    .accessibility_label("Back to the agent")
                    .on_press(move || within.set(None))
                    .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::Back, 14.0)))
                    .child(
                        label(move || of().map(|option| option.name).unwrap_or_default(), Type::Meta)
                            .font_weight(STRONG)
                            .text_color(|| theme().muted_foreground),
                    )
            };
            let all_of = {
                let of = of.clone();
                move || of().map(|option| option.choices).unwrap_or_default()
            };
            let chosen = stored(of);
            let option_key = stored(key);
            let choice = move |one: ReadSignal<Pick>, _| {
                let value = one.with_untracked(|one| one.key.clone());
                let is_chosen = {
                    let value = value.clone();
                    move || chosen.with(|of| of()).is_some_and(|option| option.chosen == value)
                };
                let words = view()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(label(move || one.with(|one| one.name.clone()), Type::Step).font_weight(FontWeight::MEDIUM))
                    .child(when(
                        move || one.with(|one| !one.about.is_empty()),
                        move || {
                            label(move || one.with(|one| one.about.clone()), Type::Micro)
                                .text_pretty()
                                .text_color(|| theme().muted_foreground)
                        },
                    ));
                row()
                    .accessibility_label(move || Some(one.with(|one| one.name.clone())))
                    .on_press(move || {
                        on_choose(&option_key.get(), &value);
                        within.set(None);
                    })
                    .child(words)
                    .child(tick(16.0, is_chosen))
            };
            view().gap_0p5().child(back).child(each(all_of, |one: &Pick| one.key.clone(), choice))
        };
        let list = move || {
            let panel = match within.get() {
                None => untracked(|| top().into_element()),
                Some(key) => untracked(|| choices(key).into_element()),
            };
            view()
                .w(px(tokens::floating(320.0)))
                .p_1p5()
                .rounded(|| tokens::corner(Corner::Large))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .shadow_lg()
                .child(panel)
        };
        popover()
            .open(move || Some(listed.get()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    if *open {
                        within.set(None);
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

const PART: char = '\u{1f}';

/// The agent's menu as the system shows it: which agent, if there are
/// several, then a submenu of each of its settings, each one choice.
fn agent_items(takers: &[Taker], title: &str, options: &[Choosable]) -> Vec<MenuButtonItem> {
    let mut items = Vec::new();
    if takers.len() > 1 {
        let agent = |taker: &Taker| {
            MenuButtonItem::new(format!("{PART}{}", taker.key), taker.name.clone()).checked(taker.chosen)
        };
        let agents = takers.iter().map(agent);
        items.push(MenuButtonItem::section("Which agent", agents).single_selection(true));
    }
    if !options.is_empty() {
        let option = |option: &Choosable| {
            let choice = |choice: &Pick| {
                let id = format!("{}{PART}{}", option.key, choice.key);
                MenuButtonItem::new(id, choice.name.clone()).checked(choice.key == option.chosen)
            };
            MenuButtonItem::submenu(option.name.clone(), option.choices.iter().map(choice))
                .subtitle(option.says.clone())
                .single_selection(true)
        };
        items.push(MenuButtonItem::section(title.to_owned(), options.iter().map(option)));
    }
    items
}

#[derive(Debug, PartialEq, Eq)]
enum Picked {
    Agent(SharedString),
    Choice(SharedString, SharedString),
}

fn picked(id: &str) -> Option<Picked> {
    match id.split_once(PART)? {
        ("", agent) => Some(Picked::Agent(agent.to_owned().into())),
        (option, value) => Some(Picked::Choice(option.to_owned().into(), value.to_owned().into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(key: &str, name: &str) -> Pick {
        Pick { key: key.to_owned().into(), name: name.to_owned().into(), about: SharedString::default() }
    }

    #[test]
    fn the_system_menu_offers_the_agents_then_each_setting_as_one_choice_and_says_which_was_picked() {
        let takers = ["Claude", "Codex"].map(|name| Taker {
            key: name.to_lowercase().into(),
            name: name.into(),
            chosen: name == "Codex",
        });
        let model = Choosable {
            key: "model".into(),
            name: "Model".into(),
            says: "Opus".into(),
            own: false,
            choices: vec![pick("opus", "Opus"), pick("sonnet", "Sonnet")],
            chosen: "opus".into(),
        };
        let items = agent_items(&takers, "For the next session", std::slice::from_ref(&model));
        let [agents, settings] = items.as_slice() else { panic!("two sections: {items:?}") };
        assert!(agents.inline && agents.single_selection);
        assert_eq!(agents.items.iter().map(|item| item.checked).collect::<Vec<_>>(), [Some(false), Some(true)]);
        assert_eq!(settings.label, "For the next session");
        let [models] = settings.items.as_slice() else { panic!("one setting") };
        assert!(!models.inline && models.single_selection);
        assert_eq!(models.items.iter().map(|item| item.checked).collect::<Vec<_>>(), [Some(true), Some(false)]);
        assert_eq!(picked(&agents.items[0].id), Some(Picked::Agent("claude".into())));
        assert_eq!(picked(&models.items[1].id), Some(Picked::Choice("model".into(), "sonnet".into())));
        assert_eq!(picked("nothing"), None);
    }

    #[test]
    fn one_agent_is_not_offered_and_an_agent_with_no_settings_offers_none() {
        let only = [Taker { key: "claude".into(), name: "Claude".into(), chosen: true }];
        assert!(agent_items(&only, "For this session", &[]).is_empty());
    }
}
