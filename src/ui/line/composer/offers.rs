//! Offer lists (`@` mentions, `/` commands, artifacts) shown above the Line, with optional
//! trailing pin controls for `/` commands.

use std::rc::Rc;

use nsh_base::theme;
use nsh_core::{keymap::When, platform::Os, prelude::*};

use super::super::{afloat, afloat_surface};
use super::LineField;
use crate::{
    i18n::{tr, tr_args},
    keybindings::NavZone,
    ui::{
        button::{NavFocusable, focus_ring, hint_on},
        icons::{Icon, Mark, icon, mark},
        motion, room,
        text::{STRONG, Type, label},
        tokens::{self, Ink},
    },
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub key: SharedString,
    pub mark: Mark,
    pub title: SharedString,
    pub under: SharedString,
}

const NAMED: f32 = 220.0;
const OFFER_LIST_MAX_H: f32 = 240.0;

/// Which offer of a list the keys choose: the one `at`, `by` stepping it, while `field` has the
/// keyboard.
pub struct Choosing<At, By> {
    pub at: At,
    pub by: By,
    pub field: LineField,
}

/// Optional trailing pin toggle for each row of [`offer_list_pinnable`] (used by `/` commands).
pub struct OfferPin<CanPin, IsPinned, AtLimit, Toggle> {
    pub can_pin: CanPin,
    pub is_pinned: IsPinned,
    pub at_limit: AtLimit,
    pub on_toggle: Toggle,
}

type OfferPinPredicate = Rc<dyn Fn(&SharedString) -> bool>;
type OfferPinToggle = Rc<dyn Fn(&SharedString)>;

#[derive(Clone)]
struct PinHooks {
    can_pin: OfferPinPredicate,
    is_pinned: OfferPinPredicate,
    at_limit: OfferPinPredicate,
    on_toggle: OfferPinToggle,
}

pub fn offer_list<At, By>(
    does: impl Fn() -> SharedString + Copy + 'static,
    offers: impl Fn() -> Vec<Offer> + Copy + 'static,
    choosing: Choosing<At, By>,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> impl IntoElement
where
    At: Fn() -> usize + Copy + 'static,
    By: Fn(isize) + Copy + 'static,
{
    offer_list_inner(does, offers, choosing, on_pick, None, afloat)
}

/// Same as [`offer_list`], for a field in a card of its own: the offers are a part of that card,
/// on a phone too, where the Line's float above it.
pub(super) fn offer_list_in_card<At, By>(
    does: impl Fn() -> SharedString + Copy + 'static,
    offers: impl Fn() -> Vec<Offer> + Copy + 'static,
    choosing: Choosing<At, By>,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> impl IntoElement
where
    At: Fn() -> usize + Copy + 'static,
    By: Fn(isize) + Copy + 'static,
{
    offer_list_inner(does, offers, choosing, on_pick, None, || false)
}

/// Same as [`offer_list`], with an optional trailing pin toggle button on rows where `pin.can_pin`
/// returns `true`. The pin control is a sibling button next to the pick row (never nested), so
/// pinning toggles without inserting or submitting the offer.
pub fn offer_list_pinnable<At, By, CanPin, IsPinned, AtLimit, Toggle>(
    does: impl Fn() -> SharedString + Copy + 'static,
    offers: impl Fn() -> Vec<Offer> + Copy + 'static,
    choosing: Choosing<At, By>,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
    pin: OfferPin<CanPin, IsPinned, AtLimit, Toggle>,
) -> impl IntoElement
where
    At: Fn() -> usize + Copy + 'static,
    By: Fn(isize) + Copy + 'static,
    CanPin: Fn(&SharedString) -> bool + 'static,
    IsPinned: Fn(&SharedString) -> bool + 'static,
    AtLimit: Fn(&SharedString) -> bool + 'static,
    Toggle: Fn(&SharedString) + 'static,
{
    let hooks = PinHooks {
        can_pin: Rc::new(pin.can_pin),
        is_pinned: Rc::new(pin.is_pinned),
        at_limit: Rc::new(pin.at_limit),
        on_toggle: Rc::new(pin.on_toggle),
    };
    offer_list_inner(does, offers, choosing, on_pick, Some(hooks), afloat)
}

fn offer_list_inner<At, By>(
    does: impl Fn() -> SharedString + Copy + 'static,
    offers: impl Fn() -> Vec<Offer> + Copy + 'static,
    choosing: Choosing<At, By>,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
    pin: Option<PinHooks>,
    floats: fn() -> bool,
) -> impl IntoElement
where
    At: Fn() -> usize + Copy + 'static,
    By: Fn(isize) + Copy + 'static,
{
    let Choosing { at: chosen, by, field } = choosing;
    // Gathered once per change of what they follow (the `@` asked, the sessions), however many
    // places below read them: gathering ranks every session of every computer.
    let gathered = computed(offers);
    let offers = move || gathered.get();
    let pin = stored(pin);
    let row = move |offer: ReadSignal<Offer>, at: ReadSignal<usize>| {
        let key = offer.with_untracked(|offer| offer.key.clone());
        let key_nav = key.clone();
        let main_btn = nsh_base::button()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .py_1p5()
            .rounded(crate::ui::paint::CORNER_SM)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .focus_visible(focus_ring)
            .accessibility_label(move || {
                Some(SharedString::from(format!("{} {}", does(), offer.with(|offer| offer.title.clone()))))
            })
            .on_press({
                let key = key.clone();
                move || on_pick(&key)
            })
            .nav_focus_scoped(NavZone::Session, 1, 75, false, move || {
                on_pick(&key_nav);
                true
            })
            .child(
                view()
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
                    .child(mark(offer.with_untracked(|offer| offer.mark), 14.0)),
            )
            .child(
                label(move || offer.with(|offer| offer.title.clone()), Type::Step)
                    .font_weight(STRONG)
                    .number_of_lines(1)
                    .flex_shrink_0()
                    .max_w(px(NAMED)),
            )
            .child(when(
                move || offer.with(|offer| !offer.under.is_empty()),
                move || {
                    label(move || offer.with(|offer| offer.under.clone()), Type::Micro)
                        .number_of_lines(1)
                        .flex_1()
                        .min_w(px(0.0))
                        .text_color(crate::ui::paint::MUTED_FG)
                },
            ));

        let Some(hooks) = pin.with(|pin| pin.as_ref().filter(|hooks| (hooks.can_pin)(&key)).cloned()) else {
            return main_btn
                .style_when(move || at.get() == chosen(), |s| s.bg(crate::ui::paint::SELECTION))
                .into_element();
        };

        let key_pinned = key.clone();
        let key_limit = key.clone();
        let key_press = key.clone();
        let key_pin_nav = key.clone();
        let is_pinned = {
            let check = Rc::clone(&hooks.is_pinned);
            move || check(&key_pinned)
        };
        let is_pinned_a = is_pinned.clone();
        let is_pinned_b = is_pinned.clone();
        let is_pinned_c = is_pinned.clone();
        let is_pinned_d = is_pinned.clone();
        let at_limit = {
            let check = Rc::clone(&hooks.at_limit);
            move || check(&key_limit)
        };
        let at_limit_a = at_limit.clone();
        let at_limit_b = at_limit.clone();
        let at_limit_c = at_limit.clone();
        let on_toggle_a = Rc::clone(&hooks.on_toggle);
        let on_toggle_b = Rc::clone(&hooks.on_toggle);
        let desktop = is_desktop();
        let btn_side = if desktop { 24.0 } else { 28.0 };
        let reach = if desktop { 0.0 } else { ((room::touch_target() - btn_side) * 0.5).max(0.0) };
        let scale = motion::press_scale(true);
        let spoken = move || {
            let title = offer.with(|offer| offer.title.clone());
            if is_pinned_a() {
                tr_args("app.line_along.unpin_title", &[("title", &title)])
            } else if at_limit_a() {
                tr("app.line_along.pin_limit_reached")
            } else {
                tr_args("app.line_along.pin_title", &[("title", &title)])
            }
        };
        let tip = spoken.clone();
        let mut pin_btn = nsh_base::button()
            .test_id(&format!("offer-pin-{key}"))
            .size(px(btn_side))
            .when(reach > 0.0, |b| {
                b.hit_slop(EdgeInsets { top: px(reach), right: px(reach), bottom: px(reach), left: px(reach) })
            })
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(crate::ui::paint::CORNER_SM)
            .selected(is_pinned_b)
            .disabled(at_limit_b)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .style_when(is_pinned_c, |s| s.bg(|| tokens::ink(Ink::LiveWash)).text_color(crate::ui::paint::LIVE))
            .style_when(move || !is_pinned_d(), |s| s.text_color(|| theme().muted_foreground.opacity(0.65)))
            .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
            .active(move |s| s.bg(|| theme().border.opacity(0.65)).scale(scale))
            .disabled_style(|s| s.opacity(0.35))
            .focus_visible(focus_ring)
            .accessibility_label(move || Some(spoken()))
            .on_press(move || on_toggle_a(&key_press))
            .nav_focus_scoped_when(
                NavZone::Session,
                1,
                76,
                false,
                move || !at_limit_c(),
                move || {
                    on_toggle_b(&key_pin_nav);
                    true
                },
            )
            .child(icon(Icon::Pin, 12.0));
        if desktop {
            pin_btn = pin_btn.child(hint_on(tip, Placement::Top));
        }

        view()
            .flex_row()
            .items_center()
            .gap_1()
            .pr_1()
            .rounded(crate::ui::paint::CORNER_SM)
            .style_when(move || at.get() == chosen(), |s| s.bg(crate::ui::paint::SELECTION))
            .child(main_btn.flex_1().min_w(px(0.0)))
            .child(pin_btn)
            .into_element()
    };
    when(
        move || gathered.with(|offers| !offers.is_empty()),
        move || {
            field.takes_soft_return();
            let takes = KeyOptions { when: When::Always, over_focused: true.into(), ..KeyOptions::default() };
            let steps = KeyOptions { repeat: true, ..takes };
            field.bind_while_focused(move || {
                on_key_with("up", steps, move |_| by(-1));
                on_key_with("down", steps, move |_| by(1));
                let accept = move || {
                    if let Some(offer) = offers().get(chosen()).or(offers().first()) {
                        on_pick(&offer.key);
                    }
                };
                on_key_with("tab", takes, move |_| accept());
                if os() == Os::Ios {
                    on_key_with("enter", takes, move |_| accept());
                }
            });
            // A tap on an offer picks it with the keyboard up: by default a tap in a scroll view
            // only puts the keyboard away, and the row under it never hears it.
            let list = scroll()
                .max_h(px(OFFER_LIST_MAX_H))
                .keyboard_taps(KeyboardTaps::Always)
                .label(does)
                .child(view().gap_0p5().child(each(offers, |offer: &Offer| offer.key.clone(), row)));
            if floats() {
                afloat_surface(view().p_1().rounded(crate::ui::paint::CORNER_LG).child(list))
            } else {
                view().pb_1p5().border_b_1().border_color(crate::ui::paint::BORDER).child(list)
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[component]
    fn PinnableOfferBench() -> impl IntoElement {
        let pinned = signal(Vec::<String>::new());
        let picked = signal(SharedString::default());
        let field = LineField::default();
        let content = move || {
            let list = offer_list_pinnable(
                || SharedString::from("Use"),
                || {
                    vec![
                        Offer {
                            key: "review".into(),
                            mark: Icon::Terminal.into(),
                            title: "/review".into(),
                            under: "Review changes".into(),
                        },
                        Offer {
                            key: "artifact".into(),
                            mark: Icon::Terminal.into(),
                            title: "/artifact".into(),
                            under: "Open artifacts".into(),
                        },
                    ]
                },
                Choosing { at: || 0, by: |_| {}, field },
                move |key| picked.set(key.clone()),
                OfferPin {
                    can_pin: |key: &SharedString| key.as_str() != "artifact",
                    is_pinned: move |key: &SharedString| pinned.with(|list| list.iter().any(|k| k == key.as_str())),
                    at_limit: |_: &SharedString| false,
                    on_toggle: move |key: &SharedString| {
                        pinned.update(|list| {
                            if let Some(pos) = list.iter().position(|k| k == key.as_str()) {
                                list.remove(pos);
                            } else {
                                list.push(key.to_string());
                            }
                        });
                    },
                },
            );
            let pin_state = move || SharedString::from(format!("pinned:{}", pinned.get().join(",")));
            let pick_state = move || SharedString::from(format!("picked:{}", picked.get()));
            view()
                .size_full()
                .p_4()
                .gap_2()
                .child(label(pin_state, Type::Micro))
                .child(label(pick_state, Type::Micro))
                .child(list)
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn pinnable_offer_list_toggles_pin_without_picking_the_offer() {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        let mut config = EngineConfig::new(Root::of::<PinnableOfferBench>());
        config.environment.os = Os::MacOs;
        config.viewport = nsh_core::Size { width: px(480.0), height: px(320.0) };
        let mut app = Headless::start(config).unwrap();

        app.wait_for("id:offer-pin-review").unwrap();
        assert_eq!(app.screen().count("id:offer-pin-artifact").unwrap(), 0, "artifact must not show a pin button");

        app.press("id:offer-pin-review").unwrap();
        app.wait_for("text:pinned:review").unwrap();
        app.wait_for("text:picked:").unwrap();

        app.press("id:offer-pin-review").unwrap();
        app.wait_for("text:pinned:").unwrap();
        app.wait_for("text:picked:").unwrap();
    }
}
