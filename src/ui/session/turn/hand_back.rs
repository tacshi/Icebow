//! Which of a sidecar's replies a remote's OK quotes in Main: the one being read in the Stage.

use std::rc::Rc;

use nsh_core::prelude::*;

use crate::keybindings::{CardHandlers, CardPriority, Keybindings, NavMode, current_keybindings};

/// Where a reply's `Quote in main chat` is, at the end of its words, down the window.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Spot {
    id: u64,
    top: f32,
    bottom: f32,
}

/// The reply being read in a page from `top` to `bottom`: the last whose button shows, or else the
/// one whose words fill the page, its button further down, or else the last of all.
fn being_read(spots: &[Spot], top: f32, bottom: f32) -> Option<u64> {
    let last = |spots: &mut dyn Iterator<Item = &Spot>| spots.max_by(|a, b| a.top.total_cmp(&b.top)).map(|s| s.id);
    last(&mut spots.iter().filter(|spot| spot.bottom > top && spot.top < bottom))
        .or_else(|| {
            spots.iter().filter(|spot| spot.top >= bottom).min_by(|a, b| a.top.total_cmp(&b.top)).map(|spot| spot.id)
        })
        .or_else(|| last(&mut spots.iter()))
}

/// The replies of a sidecar's conversation in the Stage that can be quoted in Main.
#[derive(Clone, Copy)]
pub struct HandBack {
    kb: Keybindings,
    page: ElementRef,
    replies: Stored<Vec<(u64, ElementRef)>>,
    changed: Signal<u64>,
    read: Signal<Option<u64>>,
    looks: Stored<u64>,
}

impl HandBack {
    /// Has the replies shown in `page` found by [`Self::current`].
    pub fn provide(page: ElementRef) -> Option<Self> {
        let kb = current_keybindings()?;
        let all =
            Self { kb, page, replies: stored(Vec::new()), changed: signal(0), read: signal(None), looks: stored(0) };
        effect(move || {
            let _ = (kb.nav().mode(), all.changed.get());
            untracked(|| all.look());
        });
        provide_context(all);
        Some(all)
    }

    pub(super) fn current() -> Option<Self> {
        use_context::<Self>()
    }

    /// Finds the reply being read again, as after the page scrolled.
    pub fn look(self) {
        if self.kb.nav().mode_untracked() != NavMode::Stage {
            return;
        }
        let look = self.looks.with(|looks| {
            *looks += 1;
            *looks
        });
        let replies = self.replies.with(|replies| replies.clone());
        drop(spawn(async move {
            let Some(page) = self.page.measure().await else { return };
            let mut spots = Vec::with_capacity(replies.len());
            for (id, at) in replies {
                if let Some(place) = at.measure().await {
                    let top = place.page.y.0;
                    spots.push(Spot { id, top, bottom: top + place.frame.size.height.0 });
                }
            }
            if self.looks.try_with(|looks| *looks != look).unwrap_or(true) {
                return;
            }
            let read = being_read(&spots, page.page.y.0, page.page.y.0 + page.frame.size.height.0);
            if untracked(|| self.read.try_get()).is_some_and(|was| was != read) {
                let _ = self.read.try_set(read);
            }
        }));
    }

    /// Has OK `quote` the reply whose button is `at` while it is the one being read, and the remote
    /// go on in Main, where the quote waits for words or another OK. Says whether OK does so now.
    pub(super) fn offer(self, at: ElementRef, quote: Rc<dyn Fn()>) -> impl Fn() -> bool + Copy + 'static {
        let nav = self.kb.nav();
        let id = self.changed.get_untracked() + 1;
        self.replies.with(|replies| replies.push((id, at)));
        self.changed.set(id);
        cleanup(move || {
            let _ = self.replies.try_with(|replies| replies.retain(|(one, _)| *one != id));
            if let Some(changed) = untracked(|| self.changed.try_get()) {
                let _ = self.changed.try_set(changed + 1);
            }
        });
        let read = computed(move || nav.mode() == NavMode::Stage && self.read.get() == Some(id));
        let primary = Rc::new(move || {
            quote();
            nav.set_mode(NavMode::Session);
            true
        });
        let card = self.kb.register_card_when(
            Some(read),
            CardPriority::Reply,
            CardHandlers {
                primary: Some(primary),
                primary_says: Some("sessions.turn.act.quote_in_main"),
                ..CardHandlers::default()
            },
        );
        move || self.kb.is_active_card(card)
    }
}

#[cfg(test)]
mod tests {
    use super::{Spot, being_read};

    fn spot(id: u64, top: f32) -> Spot {
        Spot { id, top, bottom: top + 20.0 }
    }

    #[test]
    fn the_reply_being_read_is_the_last_with_its_button_in_view_or_the_one_filling_the_page() {
        let read = |spots: &[Spot]| being_read(spots, 100.0, 600.0);
        assert_eq!(read(&[]), None);
        assert_eq!(read(&[spot(1, 150.0), spot(2, 500.0), spot(3, 900.0)]), Some(2), "the last in view");
        assert_eq!(read(&[spot(1, 20.0), spot(3, 1400.0), spot(2, 900.0)]), Some(2), "in the midst of a long one");
        assert_eq!(read(&[spot(1, -300.0), spot(2, 40.0)]), Some(2), "below them all, as while it works on");
    }

    #[test]
    fn ok_in_stage_mode_quotes_the_reply_in_view_and_leaves_cards_in_main_alone() -> Result<(), String> {
        use std::{rc::Rc, time::Duration};

        use nsh_core::{platform::Os, prelude::*};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use super::HandBack;
        use crate::{
            keybindings::{
                ActionId, CardHandlers, CardPriority, Keybindings, KeybindingsConfig, NavMode, NavZone, focus_scope,
            },
            ui::{Size as ButtonSize, Type, Variant, button, following_in_stage, label},
        };

        #[component]
        fn StageRepliesBench() -> impl IntoElement {
            let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
            provide_context(kb);
            let did = signal(String::from("nothing"));
            kb.register_card(
                CardPriority::Request,
                CardHandlers {
                    primary: Some(Rc::new(move || {
                        did.set("allowed in main".into());
                        true
                    })),
                    ..CardHandlers::default()
                },
            );
            let press = |name: &'static str, act: Rc<dyn Fn()>| {
                button(Variant::Ghost, ButtonSize::Sm, name).test_id(name).on_press(move || act())
            };
            let ok = move || {
                let _ = kb.dispatch_action(ActionId::CardPrimary);
            };
            let content = move || {
                let says = move || {
                    let says = kb.active_card_says().unwrap_or_else(|| "Act".into());
                    SharedString::from(format!("{} / {says} / {:?}", did.get(), kb.nav().mode()))
                };
                let bar = view()
                    .flex_row()
                    .child(press("stage", Rc::new(move || kb.nav().set_mode(NavMode::Stage))))
                    .child(press(
                        "up",
                        Rc::new(move || {
                            let _ = kb.scroll_stage(-900.0);
                        }),
                    ))
                    .child(press("ok", Rc::new(ok)));
                let feed = focus_scope(
                    NavZone::Stage,
                    || true,
                    false,
                    None,
                    move || {
                        let page = element_ref();
                        let all = HandBack::provide(page).expect("the bench provides keybindings");
                        let reply = |name: &'static str| {
                            let at = element_ref();
                            let _ = all.offer(at, Rc::new(move || did.set(format!("quoted {name}"))));
                            view().child(view().h(px(900.0))).child(view().element_ref(&at).h(px(24.0)).test_id(name))
                        };
                        let replies = view().child(reply("first")).child(reply("second"));
                        let feed = following_in_stage(replies, || Some(1), || false, || false, move || all.look());
                        view().element_ref(&page).flex_1().min_h(px(0.0)).child(feed)
                    },
                );
                view().size_full().child(bar).child(label(says, Type::Meta).test_id("says")).child(feed)
            };
            nsh_core::element::desktop::window().id("main").open(true).content(content)
        }

        let mut config = EngineConfig::new(Root::of::<StageRepliesBench>());
        config.environment.os = Os::MacOs;
        config.environment.reduce_motion = true;
        config.viewport = Size::new(Points(500.0), Points(500.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:second")?;

        app.press("id:ok")?;
        app.wait_for("text:allowed in main / Act / Session")?;

        app.press("id:stage")?;
        app.wait_for("text:allowed in main / Quote in main chat / Stage")?;
        app.press("id:ok")?;
        app.wait_for("text:quoted second / Act / Session")?;

        app.press("id:stage")?;
        app.wait_for("text:quoted second / Quote in main chat / Stage")?;
        app.press("id:up")?;
        app.wait(Duration::from_millis(200))?;
        app.press("id:ok")?;
        app.wait_for("text:quoted first / Act / Session")?;
        Ok(())
    }
}
