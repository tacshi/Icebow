//! What a step looked at: its thumbnail on the row, and the card a resting pointer shows above it.

use std::time::Duration;

use nsh_base::{ButtonElement, HoverCardEvent, hover_card, theme};
use nsh_core::{ResizeMode, element::ImageSrc, prelude::*};

use crate::{
    i18n::{tr, tr_args},
    timeline::Viewed,
    ui::{
        button::{NavFocusable, focus_ring},
        text::{STRONG, Type, label, mono},
        tokens::{self, Corner},
    },
};

const THUMB: (f32, f32) = (28.0, 18.0);
const CARD_WIDE: f32 = 320.0;
/// Fixed, so that the card is placed once and its picture arriving moves nothing.
const CARD_HIGH: f32 = 200.0;
const RESTS_MS: f64 = 300.0;
const LEAVES_MS: f64 = 150.0;
/// How long after a card closed the next one still opens at once.
const WARM: Duration = Duration::from_millis(400);

/// What a step's row has to show of a picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Sight {
    Nothing,
    /// The first it looked at, and how many more.
    Seen(Viewed, usize),
    /// It looked at a picture no copy was kept of.
    Missing,
}

impl Sight {
    pub(super) fn picture(self) -> Option<Viewed> {
        match self {
            Sight::Seen(picture, _) => Some(picture),
            Sight::Nothing | Sight::Missing => None,
        }
    }
}

pub(super) fn thumbnail(address: impl Fn() -> SharedString + Copy + 'static) -> impl IntoElement {
    view()
        .w(px(THUMB.0))
        .h(px(THUMB.1))
        .flex_shrink_0()
        .rounded(|| tokens::corner(Corner::Small))
        .overflow_hidden()
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().muted)
        .child(image(move || ImageSrc::from(address())).size_full().object_fit(ResizeMode::Cover))
}

/// The thumbnail of a row that names no file, such as a tool's screenshot.
pub(super) fn thumbnail_button(
    sight: impl Fn() -> Sight + Copy + 'static,
    on_look: impl Fn(SharedString) + Copy + 'static,
) -> ButtonElement {
    let address = move || sight().picture().map(|picture| picture.address).unwrap_or_default();
    let name = move || sight().picture().map(|picture| picture.name).unwrap_or_default();
    let look = move || {
        if let Some(picture) = untracked(sight).picture() {
            on_look(picture.address);
        }
    };
    nsh_base::button()
        .flex_shrink_0()
        .p_0p5()
        .rounded(|| tokens::corner(Corner::Small))
        .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(tr_args("sessions.turn.look_at", &[("name", &name())])))
        .on_press(look)
        .nav_focus_in_scope(10, 23, false, move || {
            look();
            true
        })
        .child(thumbnail(address))
}

/// `trigger` with a card above it, showing what its step saw, while a pointer rests on it; the
/// card flips below and stays inside the window where there is no room. `warm` counts the cards
/// just open, so that moving along the rows shows the next one at once. Phones and tablets have no
/// card: pressing the trigger opens the picture itself.
pub(super) fn previewed(
    trigger: ButtonElement,
    sight: impl Fn() -> Sight + Copy + 'static,
    path: impl Fn() -> SharedString + Copy + 'static,
    on_look: impl Fn(SharedString) + Copy + 'static,
    warm: Signal<u32>,
) -> AnyElement {
    if !is_desktop() {
        return trigger.into_element();
    }
    view()
        .min_w(px(0.0))
        .flex_shrink(1.0)
        .child(
            hover_card()
                .placement(Placement::Top)
                .offset(px(6.0))
                .margin(px(8.0))
                .open_delay(move || if warm.get() > 0 { 0.0 } else { RESTS_MS })
                .close_delay(LEAVES_MS)
                .on_open_change(move |event: &HoverCardEvent| {
                    if let HoverCardEvent::OpenChange(opens, _) = event {
                        if *opens {
                            warm.update(|open| *open += 1);
                        } else {
                            spawn(async move {
                                timer(WARM).await;
                                warm.update(|open| *open = open.saturating_sub(1));
                            });
                        }
                    }
                })
                .trigger(trigger)
                .child(dynamic(move || card(sight, path, on_look))),
        )
        .into_element()
}

fn card(
    sight: impl Fn() -> Sight + Copy + 'static,
    path: impl Fn() -> SharedString + Copy + 'static,
    on_look: impl Fn(SharedString) + Copy + 'static,
) -> impl IntoElement {
    let name = move || sight().picture().map(|picture| picture.name).unwrap_or_default();
    let seen = move || matches!(sight(), Sight::Seen(..));
    let address = move || sight().picture().map(|picture| picture.address).unwrap_or_default();
    let title = move || -> SharedString {
        match sight() {
            Sight::Seen(picture, 0) => picture.name,
            Sight::Seen(picture, more) => format!("{} and {more} more", picture.name).into(),
            Sight::Nothing | Sight::Missing => tr("app.step_seen.no_copy_was_kept_for_this_step"),
        }
    };
    let note = move || -> SharedString {
        if seen() {
            tr("app.step_seen.as_seen_at_this_step")
        } else {
            tr("app.step_seen.press_to_open_the_file_as_it_is_now")
        }
    };
    view()
        .w(px(crate::ui::floating(CARD_WIDE)))
        .p_1p5()
        .gap_1p5()
        .rounded(|| tokens::corner(Corner::Large))
        .bg(|| theme().popover)
        .border_1()
        .border_color(|| theme().border)
        .shadow_lg()
        .test_id("step-preview")
        .child(when(seen, move || {
            nsh_base::button()
                .w_full()
                .rounded(|| tokens::corner(Corner::Medium))
                .overflow_hidden()
                .bg(|| theme().muted)
                .accessibility_label(move || Some(tr_args("sessions.turn.look_at", &[("name", &name())])))
                .on_press(move || on_look(untracked(address)))
                .child(
                    image(move || ImageSrc::from(address())).w_full().h(px(CARD_HIGH)).object_fit(ResizeMode::Contain),
                )
        }))
        .child(
            view()
                .px_1()
                .gap_0p5()
                .child(label(title, Type::Meta).font_weight(STRONG).text_color(|| theme().popover_foreground))
                .child(label(note, Type::Micro).text_color(|| theme().muted_foreground))
                .child(when(
                    move || !path().is_empty(),
                    move || mono(path, Type::Micro).text_color(|| theme().muted_foreground),
                )),
        )
}
