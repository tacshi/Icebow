//! What a step looked at: its thumbnail on the row, and the card a resting pointer shows above it.

use std::{cell::Cell, rc::Rc, time::Duration};

use nsh_base::{ButtonElement, HoverCardEvent, hover_card, theme};
use nsh_core::{ResizeMode, element::ImageSrc, prelude::*};

use crate::{
    i18n::{tr, tr_args},
    timeline::Viewed,
    ui::{
        button::{NavFocusable, focus_ring},
        text::{STRONG, Type, label, mono},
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

pub(super) fn thumbnail(address: Memo<SharedString>) -> impl IntoElement {
    view()
        .w(px(THUMB.0))
        .h(px(THUMB.1))
        .flex_shrink_0()
        .rounded(crate::ui::paint::CORNER_SM)
        .overflow_hidden()
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::MUTED)
        .child(image(move || ImageSrc::from(address.get())).size_full().object_fit(ResizeMode::Cover))
}

/// The thumbnail of a row that names no file, such as a tool's screenshot.
pub(super) fn thumbnail_button(sight: Memo<Sight>, on_look: Stored<Rc<dyn Fn(SharedString)>>) -> ButtonElement {
    let address = computed(move || sight.get().picture().map(|picture| picture.address).unwrap_or_default());
    let name = move || sight.get().picture().map(|picture| picture.name).unwrap_or_default();
    let look = move || {
        if let Some(picture) = sight.get_untracked().picture() {
            on_look.get()(picture.address);
        }
    };
    nsh_base::button()
        .flex_shrink_0()
        .p_0p5()
        .rounded(crate::ui::paint::CORNER_SM)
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
    sight: Memo<Sight>,
    path: Option<Memo<SharedString>>,
    on_look: Stored<Rc<dyn Fn(SharedString)>>,
    warm: Signal<u32>,
) -> AnyElement {
    if !is_desktop() {
        return trigger.into_element();
    }
    let hover_owner = Owner::current();
    let row_held = Rc::new(Cell::new(0_u32));
    let row_held_cleanup = Rc::clone(&row_held);
    cleanup(move || {
        release_row_warm(warm, &row_held_cleanup);
    });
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
                        handle_hover_open_change(warm, &row_held, &hover_owner, *opens);
                    }
                })
                .trigger(trigger)
                .child(dynamic(move || card(sight, path, on_look))),
        )
        .into_element()
}

fn handle_hover_open_change(warm: Signal<u32>, row_held: &Rc<Cell<u32>>, hover_owner: &Owner, opens: bool) {
    if opens {
        if let Some(open) = untracked(|| warm.try_get()) {
            let _ = warm.try_set(open + 1);
            row_held.set(row_held.get() + 1);
        }
    } else {
        let row_held = Rc::clone(row_held);
        hover_owner.run(|| {
            drop(spawn(async move {
                timer(WARM).await;
                let held = row_held.get();
                if held > 0 {
                    row_held.set(held - 1);
                    if let Some(open) = untracked(|| warm.try_get()) {
                        let _ = warm.try_set(open.saturating_sub(1));
                    }
                }
            }));
        });
    }
}

fn release_row_warm(warm: Signal<u32>, row_held: &Cell<u32>) {
    let remaining = row_held.replace(0);
    if remaining > 0
        && let Some(open) = untracked(|| warm.try_get())
    {
        let _ = warm.try_set(open.saturating_sub(remaining));
    }
}

fn card(
    sight: Memo<Sight>,
    path: Option<Memo<SharedString>>,
    on_look: Stored<Rc<dyn Fn(SharedString)>>,
) -> impl IntoElement {
    let name = move || sight.get().picture().map(|picture| picture.name).unwrap_or_default();
    let seen = move || matches!(sight.get(), Sight::Seen(..));
    let address = move || sight.get().picture().map(|picture| picture.address).unwrap_or_default();
    let title = move || -> SharedString {
        match sight.get() {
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
    let path_text = move || path.map(|p| p.get()).unwrap_or_default();
    view()
        .w(px(crate::ui::floating(CARD_WIDE)))
        .p_1p5()
        .gap_1p5()
        .rounded(crate::ui::paint::CORNER_LG)
        .bg(crate::ui::paint::POPOVER)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .shadow_lg()
        .test_id("step-preview")
        .child(when(seen, move || {
            nsh_base::button()
                .w_full()
                .rounded(crate::ui::paint::CORNER_MD)
                .overflow_hidden()
                .bg(crate::ui::paint::MUTED)
                .accessibility_label(move || Some(tr_args("sessions.turn.look_at", &[("name", &name())])))
                .on_press(move || on_look.get()(untracked(address)))
                .child(
                    image(move || ImageSrc::from(address())).w_full().h(px(CARD_HIGH)).object_fit(ResizeMode::Contain),
                )
        }))
        .child(
            view()
                .px_1()
                .gap_0p5()
                .child(label(title, Type::Meta).font_weight(STRONG).text_color(crate::ui::paint::POPOVER_FG))
                .child(label(note, Type::Micro).text_color(crate::ui::paint::MUTED_FG))
                .child(when(
                    move || !path_text().is_empty(),
                    move || mono(path_text, Type::Micro).text_color(crate::ui::paint::MUTED_FG),
                )),
        )
}

#[cfg(test)]
mod tests {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    use super::*;

    #[test]
    fn hover_preview_unmount_during_cooldown_releases_warm_counter() {
        #[component]
        fn HoverWarmHarness() -> impl IntoElement {
            let warm = signal(0_u32);
            let mounted = signal(true);
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .child(when(
                        move || mounted.get(),
                        move || {
                            let hover_owner = Owner::current();
                            let row_held = Rc::new(Cell::new(0_u32));
                            let row_held_cleanup = Rc::clone(&row_held);
                            cleanup(move || {
                                release_row_warm(warm, &row_held_cleanup);
                            });
                            nsh_base::button()
                                .test_id("hover-row-trigger")
                                .on_press(move || {
                                    handle_hover_open_change(warm, &row_held, &hover_owner, true);
                                    handle_hover_open_change(warm, &row_held, &hover_owner, false);
                                })
                                .child(text("Row"))
                        },
                    ))
                    .child(
                        nsh_base::button()
                            .test_id("unmount-row")
                            .on_press(move || mounted.set(false))
                            .child(text("Unmount")),
                    )
                    .child(text(move || format!("warm:{}", warm.get())))
            })
        }

        let mut config = EngineConfig::new(Root::of::<HoverWarmHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(320.0), Points(200.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:hover-row-trigger").unwrap();
        app.wait_for("text:warm:0").unwrap();

        // Enter open -> close cooldown on the mounted row.
        app.press("id:hover-row-trigger").unwrap();
        app.wait_for("text:warm:1").expect("entering cooldown must keep warm at 1 while mounted");

        // Unmounting during cooldown (well before 400ms) must immediately release the row's warm
        // contribution so `warm` never leaks permanently > 0.
        let started = std::time::Instant::now();
        app.press("id:unmount-row").unwrap();
        app.wait_for("text:warm:0").expect("unmounting preview row during cooldown must release warm counter");
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "warm must drop immediately on unmount cleanup, not wait for the 400ms timer (took {:?})",
            started.elapsed()
        );

        // Waiting past the 400ms cooldown window must keep warm at 0 with no panics or underflow.
        app.wait(Duration::from_millis(480)).unwrap();
        app.wait_for("text:warm:0").unwrap();
    }
}
