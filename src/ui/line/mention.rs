//! The chips the sessions and files that words name show as (see [`crate::timeline::naming`]): in
//! the Line while they are written, and in the conversation after. A session's has its project's
//! mark, its state and its id, and its title where asked; a file's has its glyph and its name.

use crate::i18n::tr_args;
use std::rc::Rc;

use icebow_proto::SessionState;
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::ui::{
    icons::{Icon, icon},
    status::session_mark,
    text::{STRONG, Type, label},
};

const CHIP: f32 = 20.0;
const MARK: f32 = 14.0;
const GLYPH: f32 = 13.0;
const TITLE: f32 = 220.0;

/// A session as a chip shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Named {
    pub title: SharedString,
    pub folders: Vec<SharedString>,
    pub state: SessionState,
    /// The computer this session lives on when an unqualified mention (`w191`) resolved to a
    /// different computer than the words' own host.
    pub on: Option<SharedString>,
}

/// What the words of one session, or of the Line, can name, as the app knows it.
pub trait Mentions {
    /// The names of the computers sessions run on.
    fn computers(&self) -> Vec<SharedString>;
    /// Session `id` on computer `on`, or on the words' own computer when `None`, as it is now.
    fn named(&self, id: &str, on: Option<&str>) -> Option<Named>;
    /// Whether session `id` exists on computer `on` (or any paired computer when `None`).
    /// Used when deciding whether to chip a mention in parsed Markdown without subscribing to
    /// frequently-changing session summary fields like `says` or `updated_ms`.
    fn exists(&self, id: &str, on: Option<&str>) -> bool {
        self.named(id, on).is_some()
    }
    /// Opens session `id` on computer `on`.
    fn open(&self, id: &str, on: Option<&str>);
    /// Whether the files the words name open from here: whenever the words belong to a session.
    fn opens_files(&self) -> bool;
    /// Opens file `path` of the words' session in the Right Stage.
    fn open_file(&self, path: &str);
}

/// What the views below are given to find what their words name.
pub type Naming = Rc<dyn Mentions>;

/// What a chip stands on: the page or the Line, or the muted bubble of what the person said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fill {
    Page,
    Bubble,
}

impl Fill {
    fn color(self) -> AdaptiveColor {
        match self {
            Fill::Page => theme().muted,
            Fill::Bubble => theme().card,
        }
    }
}

/// Tracks `display: none` (`0×0`) -> visible layout transitions of a surface holding inline chips
/// (conversation history, composer). `nsh-core` 0.9 lays out inline attachments as their own roots
/// but checks ancestor `display: none` when emitting their children's frames, zeroing child frames
/// if an attachment updates or mounts while hidden; `place_attachments` later restores only the
/// chip's own frame. Bumping this counter nudges each chip's layout dirty once visible again so
/// `update_attachments` re-emits its children's frames and text layouts.
#[derive(Clone, Copy)]
pub(crate) struct ChipSurface(ReadSignal<u32>);

impl ChipSurface {
    pub(crate) fn provide() -> impl Fn(&Bounds<Points>) + 'static {
        let rev = signal(0_u32);
        provide_context(Self(rev.read_only()));
        let was_hidden = std::cell::Cell::new(false);
        move |bounds: &Bounds<Points>| {
            let empty = bounds.size.width.0 <= 0.0 && bounds.size.height.0 <= 0.0;
            if empty {
                was_hidden.set(true);
            } else if was_hidden.replace(false)
                && let Some(n) = untracked(|| rev.try_get())
            {
                let _ = rev.try_set(n.wrapping_add(1));
            }
        }
    }
}

/// A chip's box: one line high, it stands on the line's baseline by its first words, as the words
/// around it do. Pressed, `open` opens what it names; `None` leaves it still, part of the words.
/// It is never wider than its line: laid out as its own root, a flex row would otherwise keep its
/// content's full width in a narrow bubble and run out of it, where it should cut its title short.
fn chip(fill: Fill, spoken: impl Fn() -> SharedString + 'static, open: Option<Rc<dyn Fn()>>) -> View {
    let surface = use_context::<ChipSurface>();
    let shaped = view()
        .flex_row()
        .items_center()
        .gap_1()
        .max_w(relative(1.0))
        .h(px(CHIP))
        .px_1p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(move || fill.color())
        .label(spoken);
    let shaped = match surface {
        Some(surface) => shaped.style_when(move || surface.0.get() & 1 == 1, |s| s.min_w(px(0.01))),
        None => shaped,
    };
    match open {
        Some(open) => {
            let open_key = open.clone();
            let v_slop = if is_desktop() { 0.0 } else { ((crate::ui::room::touch_target() - CHIP) * 0.5).max(0.0) };
            shaped
                .hit_slop(EdgeInsets { top: px(v_slop), right: px(0.0), bottom: px(v_slop), left: px(0.0) })
                .focusable(true)
                .focus_visible(|s| s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(2.0)))
                .hover(|s| s.bg(crate::ui::paint::BORDER))
                .active(|s| s.bg(crate::ui::paint::BORDER))
                .role(AccessibilityRole::Button)
                .on_press(move || open())
                .on_key_down(move |event: &KeyEvent| {
                    if !event.repeat
                        && !event.is_composing
                        && !event.modifiers.ctrl
                        && !event.modifiers.alt
                        && !event.modifiers.cmd
                        && matches!(event.key.as_str(), "Enter" | " " | "Space")
                    {
                        open_key();
                    }
                })
        }
        None => shaped,
    }
}

/// Session `id` on computer `on` as a chip: its project's mark, its id, and its title where it is
/// `titled`; with `pressed`, pressing it opens the session.
pub fn session_chip(id: &str, on: Option<&str>, titled: bool, fill: Fill, naming: &Naming, pressed: bool) -> View {
    let written = SharedString::from(id.to_owned());
    let on_trimmed = on.map(str::trim).filter(|host| !host.is_empty()).map(|host| SharedString::from(host.to_owned()));
    let (id, on) = (SharedString::from(id.to_owned()), on.map(str::to_owned));
    let pane_active = crate::keybindings::PaneActive::current();
    let last_named: Stored<Option<Named>> = stored(untracked(|| naming.named(&id, on.as_deref())));
    let named = {
        let (naming, id, on) = (naming.clone(), id.clone(), on.clone());
        computed(move || {
            if pane_active.is_some_and(|gate| !gate.get()) {
                return last_named.get();
            }
            let current = naming.named(&id, on.as_deref());
            last_named.replace(current.clone());
            current
        })
    };
    let copy = match (&on_trimmed, pressed) {
        (Some(host), false) => SharedString::from(format!("{written} on {host}")),
        (None, _) => match untracked(|| named.with(|named| named.as_ref().and_then(|named| named.on.clone()))) {
            Some(host) => SharedString::from(format!("{written} on {host}")),
            None => written.clone(),
        },
        _ => written.clone(),
    };
    let title = move || named.with(|named| named.as_ref().map(|named| named.title.clone()).unwrap_or_default());
    let folders = move || named.with(|named| named.as_ref().map(|named| named.folders.clone()).unwrap_or_default());
    let state = move || named.with(|named| named.as_ref().map_or(SessionState::Done, |named| named.state));
    let resolved_on = move || named.with(|named| named.as_ref().and_then(|named| named.on.clone()));
    let spoken = {
        let (id, explicit) = (id.clone(), on_trimmed.clone());
        move || match explicit.clone().or_else(resolved_on) {
            Some(host) => tr_args(
                "app.line_mention.session_id_on_host_title",
                &[("id", &id), ("host", &host), ("title", &title())],
            ),
            None => tr_args("app.line_mention.session_id_title", &[("id", &id), ("title", &title())]),
        }
    };
    let chip_on = {
        let explicit = on_trimmed.clone();
        computed(move || match &explicit {
            Some(host) => (!pressed).then(|| tr_args("i18n_fixes.on_host", &[("host", host)])),
            None => resolved_on().map(|host| tr_args("i18n_fixes.on_host", &[("host", &host)])),
        })
    };
    let on_label = when(
        move || chip_on.with(Option::is_some),
        move || {
            label(move || chip_on.get().unwrap_or_default(), Type::Step)
                .flex_shrink_0()
                .text_color(crate::ui::paint::MUTED_FG)
        },
    );
    let titled = titled.then(|| {
        when(
            move || !title().is_empty(),
            move || {
                label(title, Type::Step)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .max_w(px(TITLE))
                    .number_of_lines(1_u32)
                    .text_color(crate::ui::paint::MUTED_FG)
            },
        )
    });
    let open = pressed.then(|| {
        let naming = naming.clone();
        Rc::new(move || naming.open(&id, on.as_deref())) as Rc<dyn Fn()>
    });
    chip(fill, spoken, open)
        .copy_text(copy)
        .child(session_mark(folders, state, MARK))
        .child(label(written, Type::Step).font_weight(STRONG).text_color(crate::ui::paint::FOREGROUND))
        .child(on_label)
        .child(titled)
}

/// File `path`, called `name`, as a chip: its glyph and its name; pressing it opens the file, where
/// `open` is given.
pub fn file_chip(name: &str, path: &str, fill: Fill, open: Option<Rc<dyn Fn()>>) -> View {
    let spoken = tr_args("app.line_mention.file_path", &[("path", &path)]);
    chip(fill, move || spoken.clone(), open)
        .copy_text(SharedString::from(format!("@{path}")))
        .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::of_file(path), GLYPH)))
        .child(
            label(SharedString::from(name.to_owned()), Type::Step)
                .font_weight(STRONG)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .max_w(px(TITLE))
                .number_of_lines(1_u32)
                .text_color(crate::ui::paint::FOREGROUND),
        )
}

/// Provider `@handle` as an inline chip inside the Line or conversation.
pub fn role_chip(handle: &str, fill: Fill) -> View {
    let written = SharedString::from(format!("@{handle}"));
    let spoken = tr_args("app.line_mention.provider_handle", &[("handle", &handle)]);
    let glyph = match Icon::of_agent(handle) {
        Icon::Agent => Icon::At,
        brand => brand,
    };
    chip(fill, move || spoken.clone(), None)
        .copy_text(written.clone())
        .child(view().text_color(crate::ui::paint::PRIMARY).child(icon(glyph, GLYPH)))
        .child(
            label(SharedString::from(handle.to_owned()), Type::Step)
                .font_weight(STRONG)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .max_w(px(TITLE))
                .number_of_lines(1_u32)
                .text_color(crate::ui::paint::FOREGROUND),
        )
}

/// Team Board `@handle` (`@all`, `@root`, `@parent`, or a team member session id) as an inline
/// chip inside board posts and standalone board update cards, sharing [`chip`]'s baseline and
/// hidden-surface recovery behavior.
pub fn board_mention_chip(handle: &str) -> View {
    let written = SharedString::from(format!("@{handle}"));
    let spoken = written.clone();
    chip(Fill::Page, move || spoken.clone(), None)
        .bg(|| crate::ui::tokens::ink(crate::ui::tokens::Ink::LiveWash))
        .copy_text(written.clone())
        .child(label(written, Type::Meta).font_weight(STRONG).text_color(crate::ui::paint::LIVE))
}

/// Plugin context item `@<prefix>:<id>` as an inline chip inside the Line or conversation.
pub fn source_chip(prefix: &str, id: &str, fill: Fill) -> View {
    let display = format!("{prefix}:{id}");
    let written = SharedString::from(format!("@{display}"));
    let spoken = tr_args("app.line_mention.context_prefix_id", &[("prefix", &prefix), ("id", &id)]);
    chip(fill, move || spoken.clone(), None)
        .copy_text(written)
        .child(view().text_color(crate::ui::paint::PRIMARY).child(icon(Icon::Plugin, GLYPH)))
        .child(
            label(SharedString::from(display), Type::Step)
                .font_weight(STRONG)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .max_w(px(TITLE))
                .number_of_lines(1_u32)
                .text_color(crate::ui::paint::FOREGROUND),
        )
}

#[cfg(test)]
mod tests {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    use super::*;

    struct StubMentions;

    impl Mentions for StubMentions {
        fn computers(&self) -> Vec<SharedString> {
            vec!["ROCKYPC".into()]
        }

        fn named(&self, id: &str, on: Option<&str>) -> Option<Named> {
            match id {
                "w173" => Some(Named {
                    title: "Debug Screen Recording Issue".into(),
                    folders: vec!["Icebow".into()],
                    state: SessionState::Running,
                    on: None,
                }),
                "w191" if on.is_none() => Some(Named {
                    title: "Debating Subagent Roles and Models".into(),
                    folders: vec!["Icebow".into()],
                    state: SessionState::Running,
                    on: Some("ROCKYPC".into()),
                }),
                _ => None,
            }
        }

        fn open(&self, _: &str, _: Option<&str>) {}
        fn opens_files(&self) -> bool {
            false
        }
        fn open_file(&self, _: &str) {}
    }

    #[test]
    fn composer_session_chip_shows_remote_computer_without_duplicating_in_conversation() {
        #[component]
        fn ChipHarness() -> impl IntoElement {
            let naming: Naming = Rc::new(StubMentions);
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .p_2()
                    .gap_2()
                    .child(session_chip("w173", Some("ROCKYPC"), true, Fill::Page, &naming, false).test_id("composer"))
                    .child(session_chip("w173", Some("ROCKYPC"), true, Fill::Page, &naming, true).test_id("feed"))
            })
        }

        let mut config = EngineConfig::new(Root::of::<ChipHarness>());
        config.environment.os = Os::Windows;
        config.viewport = Size::new(Points(480.0), Points(200.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:composer").unwrap();
        app.wait_for("id:feed").unwrap();
        app.wait_for("text:/^on ROCKYPC$/").unwrap();
        assert_eq!(
            app.screen().count("text:/^on ROCKYPC$/").unwrap(),
            1,
            "only the composer chip renders `on ROCKYPC`; conversation prose keeps it outside the chip"
        );
    }

    #[test]
    fn bare_cross_machine_feed_chip_shows_resolved_computer() {
        #[component]
        fn BareRemoteHarness() -> impl IntoElement {
            let naming: Naming = Rc::new(StubMentions);
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().p_2().child(session_chip("w191", None, true, Fill::Bubble, &naming, true).test_id("feed"))
            })
        }

        let mut config = EngineConfig::new(Root::of::<BareRemoteHarness>());
        config.environment.os = Os::Windows;
        config.viewport = Size::new(Points(480.0), Points(200.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:feed").unwrap();
        app.wait_for("text:/^on ROCKYPC$/").unwrap();
    }

    #[test]
    fn inline_session_chip_keeps_children_visible_after_hidden_update_round_trip() {
        struct LiveMentions {
            state: Signal<SessionState>,
            title: Signal<SharedString>,
        }

        impl Mentions for LiveMentions {
            fn computers(&self) -> Vec<SharedString> {
                Vec::new()
            }

            fn named(&self, id: &str, _: Option<&str>) -> Option<Named> {
                (id == "w1413").then(|| Named {
                    title: self.title.get(),
                    folders: vec!["Icebow".into()],
                    state: self.state.get(),
                    on: None,
                })
            }

            fn open(&self, _: &str, _: Option<&str>) {}
            fn opens_files(&self) -> bool {
                false
            }
            fn open_file(&self, _: &str) {}
        }

        #[component]
        fn HiddenRoundTripHarness() -> impl IntoElement {
            let hidden = signal(false);
            let state = signal(SessionState::Running);
            let title = signal(SharedString::from("Fix Icebowd Deadlock"));
            let naming: Naming = Rc::new(LiveMentions { state, title });
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let chip_layout = ChipSurface::provide();
                view()
                    .p_2()
                    .gap_2()
                    .child(
                        view()
                            .flex_row()
                            .gap_2()
                            .child(
                                nsh_base::button()
                                    .test_id("toggle-hidden")
                                    .on_press(move || hidden.update(|h| *h = !*h))
                                    .child(text("toggle")),
                            )
                            .child(
                                nsh_base::button()
                                    .test_id("settle-session")
                                    .on_press(move || state.set(SessionState::Done))
                                    .child(text("settle")),
                            )
                            .child(
                                nsh_base::button()
                                    .test_id("rename-session")
                                    .on_press(move || title.set("Settled Deadlock Fix".into()))
                                    .child(text("rename")),
                            ),
                    )
                    .child(
                        view().style_when(move || hidden.get(), |s| s.hidden()).child(
                            view().on_layout(chip_layout).child(
                                text("")
                                    .child(
                                        session_chip("w1413", None, true, Fill::Bubble, &naming, true).test_id("chip"),
                                    )
                                    .child(text(" found a deadlock, that maybe helpful")),
                            ),
                        ),
                    )
            })
        }

        let mut config = EngineConfig::new(Root::of::<HiddenRoundTripHarness>());
        config.environment.os = Os::Windows;
        config.viewport = Size::new(Points(480.0), Points(240.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:chip").unwrap();
        let initial_id = app.screen().layout("text:/^w1413$/").unwrap().unwrap().bounds.size;
        let initial_title = app.screen().layout("text:/^Fix Icebowd Deadlock$/").unwrap().unwrap().bounds.size;
        assert!(initial_id.width.0 > 0.0 && initial_id.height.0 > 0.0, "initial id visible: {initial_id:?}");
        assert!(
            initial_title.width.0 > 0.0 && initial_title.height.0 > 0.0,
            "initial title visible: {initial_title:?}"
        );

        // First hide/show round-trip with a session state change while hidden.
        app.press("id:toggle-hidden").unwrap();
        app.press("id:settle-session").unwrap();
        app.press("id:toggle-hidden").unwrap();
        app.wait_for("text:/^w1413$/").unwrap();

        let chip_size = app.screen().layout("id:chip").unwrap().unwrap().bounds.size;
        let id_size = app.screen().layout("text:/^w1413$/").unwrap().unwrap().bounds.size;
        let title_size = app.screen().layout("text:/^Fix Icebowd Deadlock$/").unwrap().unwrap().bounds.size;
        assert!(chip_size.width.0 > 60.0 && chip_size.height.0 >= 18.0, "chip bounds: {chip_size:?}");
        assert!(id_size.width.0 > 0.0 && id_size.height.0 > 0.0, "id bounds after 1st round-trip: {id_size:?}");
        assert!(title_size.width.0 > 0.0 && title_size.height.0 > 0.0, "title bounds after 1st: {title_size:?}");

        // Second hide/show round-trip with a title change while hidden (verifies parity flip).
        app.press("id:toggle-hidden").unwrap();
        app.press("id:rename-session").unwrap();
        app.press("id:toggle-hidden").unwrap();
        app.wait_for("text:/^Settled Deadlock Fix$/").unwrap();

        let id_size2 = app.screen().layout("text:/^w1413$/").unwrap().unwrap().bounds.size;
        let title_size2 = app.screen().layout("text:/^Settled Deadlock Fix$/").unwrap().unwrap().bounds.size;
        assert!(id_size2.width.0 > 0.0 && id_size2.height.0 > 0.0, "id bounds after 2nd round-trip: {id_size2:?}");
        assert!(title_size2.width.0 > 0.0 && title_size2.height.0 > 0.0, "title bounds after 2nd: {title_size2:?}");
    }

    #[test]
    fn inline_session_chip_mounted_while_hidden_recovers_when_shown() {
        #[component]
        fn InitiallyHiddenHarness() -> impl IntoElement {
            let hidden = signal(true);
            let naming: Naming = Rc::new(StubMentions);
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let chip_layout = ChipSurface::provide();
                view()
                    .p_2()
                    .gap_2()
                    .child(
                        nsh_base::button().test_id("show-pane").on_press(move || hidden.set(false)).child(text("show")),
                    )
                    .child(
                        view().style_when(move || hidden.get(), |s| s.hidden()).child(
                            view().on_layout(chip_layout).child(
                                text("")
                                    .child(
                                        session_chip("w173", None, true, Fill::Bubble, &naming, true).test_id("chip"),
                                    )
                                    .child(text(" found a deadlock")),
                            ),
                        ),
                    )
            })
        }

        let mut config = EngineConfig::new(Root::of::<InitiallyHiddenHarness>());
        config.environment.os = Os::Windows;
        config.viewport = Size::new(Points(480.0), Points(240.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:show-pane").unwrap();

        app.press("id:show-pane").unwrap();
        app.wait_for("text:/^w173$/").unwrap();

        let id_size = app.screen().layout("text:/^w173$/").unwrap().unwrap().bounds.size;
        let title_size = app.screen().layout("text:/^Debug Screen Recording Issue$/").unwrap().unwrap().bounds.size;
        assert!(id_size.width.0 > 0.0 && id_size.height.0 > 0.0, "id bounds: {id_size:?}");
        assert!(title_size.width.0 > 0.0 && title_size.height.0 > 0.0, "title bounds: {title_size:?}");
    }

    #[test]
    fn inline_session_chip_in_warm_pane_updates_when_pane_becomes_active() {
        struct WarmMentions {
            state: Signal<SessionState>,
            title: Signal<SharedString>,
        }

        impl Mentions for WarmMentions {
            fn computers(&self) -> Vec<SharedString> {
                Vec::new()
            }

            fn named(&self, id: &str, _: Option<&str>) -> Option<Named> {
                (id == "w1413").then(|| Named {
                    title: self.title.get(),
                    folders: vec!["Icebow".into()],
                    state: self.state.get(),
                    on: None,
                })
            }

            fn open(&self, _: &str, _: Option<&str>) {}
            fn opens_files(&self) -> bool {
                false
            }
            fn open_file(&self, _: &str) {}
        }

        #[component]
        fn WarmPaneHarness() -> impl IntoElement {
            let active = signal(true);
            let state = signal(SessionState::Running);
            let title = signal(SharedString::from("Fix Icebowd Deadlock"));
            let naming: Naming = Rc::new(WarmMentions { state, title });
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let active_memo = computed(move || active.get());
                let controls = view()
                    .flex_row()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .test_id("toggle-active")
                            .on_press(move || active.update(|a| *a = !*a))
                            .child(text("toggle")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("settle-and-rename")
                            .on_press(move || {
                                batch(|| {
                                    state.set(SessionState::Done);
                                    title.set("Deadlock Settled".into());
                                });
                            })
                            .child(text("settle")),
                    );
                let pane = {
                    crate::keybindings::PaneActive::provide(active_memo);
                    let chip_layout = ChipSurface::provide();
                    view().style_when(move || !active_memo.get(), |s| s.hidden()).child(
                        view().on_layout(chip_layout).child(
                            text("")
                                .child(session_chip("w1413", None, true, Fill::Bubble, &naming, true).test_id("chip"))
                                .child(text(" found a deadlock")),
                        ),
                    )
                };
                view().p_2().gap_2().child(controls).child(pane)
            })
        }

        let mut config = EngineConfig::new(Root::of::<WarmPaneHarness>());
        config.environment.os = Os::Windows;
        config.viewport = Size::new(Points(480.0), Points(240.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("text:/^Fix Icebowd Deadlock$/").unwrap();

        // Switch away, settle & rename the mentioned session, then switch back.
        app.press("id:toggle-active").unwrap();
        app.press("id:settle-and-rename").unwrap();
        app.press("id:toggle-active").unwrap();
        app.wait_for("text:/^Deadlock Settled$/").unwrap();

        let id_size = app.screen().layout("text:/^w1413$/").unwrap().unwrap().bounds.size;
        let title_size = app.screen().layout("text:/^Deadlock Settled$/").unwrap().unwrap().bounds.size;
        assert!(id_size.width.0 > 0.0 && id_size.height.0 > 0.0, "id bounds: {id_size:?}");
        assert!(title_size.width.0 > 0.0 && title_size.height.0 > 0.0, "title bounds: {title_size:?}");
    }

    #[test]
    fn inline_session_chip_fits_inside_a_narrow_content_sized_bubble() {
        #[component]
        fn NarrowBubbleHarness() -> impl IntoElement {
            let naming: Naming = Rc::new(StubMentions);
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let chip_layout = ChipSurface::provide();
                view().p_2().items_end().child(
                    view().test_id("bubble").max_w(relative(0.8)).px_4().py_3().on_layout(chip_layout).child(
                        text("")
                            .child(session_chip("w173", None, true, Fill::Bubble, &naming, true).test_id("chip"))
                            .child(text(" review")),
                    ),
                )
            })
        }

        let mut config = EngineConfig::new(Root::of::<NarrowBubbleHarness>());
        config.environment.os = Os::Windows;
        config.viewport = Size::new(Points(240.0), Points(240.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:chip").unwrap();
        let bubble = app.screen().layout("id:bubble").unwrap().unwrap().bounds;
        let chip = app.screen().layout("id:chip").unwrap().unwrap().bounds;
        let title = app.screen().layout("text:/^Debug Screen Recording Issue$/").unwrap().unwrap().bounds;
        let right = |b: &nsh_engine::Bounds<Points>| b.origin.x.0 + b.size.width.0;
        assert!(right(&chip) <= right(&bubble) - 16.0 + 0.5, "chip {chip:?} overflows bubble {bubble:?}");
        assert!(right(&title) <= right(&chip) + 0.5, "title {title:?} overflows chip {chip:?}");
    }
}
