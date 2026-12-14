//! The chips the sessions and files that words name show as (see [`crate::timeline::naming`]): in
//! the Line while they are written, and in the conversation after. A session's has its project's
//! mark, its state and its id, and its title where asked; a file's has its glyph and its name.

use std::rc::Rc;

use alton_proto::SessionState;
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::ui::{
    icons::{Icon, icon},
    status::session_mark,
    text::{STRONG, Type, label},
    tokens::{self, Corner},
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
    /// Whether the files the words name open from here: only on the computer their session runs on.
    fn opens_files(&self) -> bool;
    /// Opens file `path` of the words' session, in the editor that computer opens files in.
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

/// A chip's box: one line high, it stands on the line's baseline by its first words, as the words
/// around it do. Pressed, `open` opens what it names; `None` leaves it still, part of the words.
fn chip(fill: Fill, spoken: impl Fn() -> SharedString + 'static, open: Option<Rc<dyn Fn()>>) -> View {
    let shaped = view()
        .flex_row()
        .items_center()
        .gap_1()
        .h(px(CHIP))
        .px_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(move || fill.color())
        .label(spoken);
    match open {
        Some(open) => {
            shaped.hover(|s| s.bg(|| theme().border)).role(AccessibilityRole::Button).on_press(move || open())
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
    let named = {
        let (naming, id, on) = (naming.clone(), id.clone(), on.clone());
        computed(move || naming.named(&id, on.as_deref()))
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
            Some(host) => SharedString::from(format!("Session {id} on {host}: {}", title())),
            None => SharedString::from(format!("Session {id}: {}", title())),
        }
    };
    let chip_on = {
        let explicit = on_trimmed.clone();
        computed(move || match &explicit {
            Some(host) => (!pressed).then(|| SharedString::from(format!("on {host}"))),
            None => resolved_on().map(|host| SharedString::from(format!("on {host}"))),
        })
    };
    let on_label = when(
        move || chip_on.with(Option::is_some),
        move || {
            label(move || chip_on.get().unwrap_or_default(), Type::Step)
                .flex_shrink_0()
                .text_color(|| theme().muted_foreground)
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
                    .text_color(|| theme().muted_foreground)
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
        .child(label(written, Type::Step).font_weight(STRONG).text_color(|| theme().foreground))
        .child(on_label)
        .child(titled)
}

/// File `path`, called `name`, as a chip: its glyph and its name; pressing it opens the file, where
/// `open` is given.
pub fn file_chip(name: &str, path: &str, fill: Fill, open: Option<Rc<dyn Fn()>>) -> View {
    let spoken = SharedString::from(format!("File {path}"));
    chip(fill, move || spoken.clone(), open)
        .copy_text(SharedString::from(format!("@{path}")))
        .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::of_file(path), GLYPH)))
        .child(
            label(SharedString::from(name.to_owned()), Type::Step)
                .font_weight(STRONG)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .max_w(px(TITLE))
                .number_of_lines(1_u32)
                .text_color(|| theme().foreground),
        )
}

/// Provider `@handle` as an inline chip inside the Line or conversation.
pub fn role_chip(handle: &str, fill: Fill) -> View {
    let written = SharedString::from(format!("@{handle}"));
    let spoken = SharedString::from(format!("Provider {handle}"));
    let glyph = match Icon::of_agent(handle) {
        Icon::Agent => Icon::At,
        brand => brand,
    };
    chip(fill, move || spoken.clone(), None)
        .copy_text(written.clone())
        .child(view().text_color(|| theme().primary).child(icon(glyph, GLYPH)))
        .child(
            label(SharedString::from(handle.to_owned()), Type::Step)
                .font_weight(STRONG)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .max_w(px(TITLE))
                .number_of_lines(1_u32)
                .text_color(|| theme().foreground),
        )
}

/// Plugin context item `@<prefix>:<id>` as an inline chip inside the Line or conversation.
pub fn source_chip(prefix: &str, id: &str, fill: Fill) -> View {
    let display = format!("{prefix}:{id}");
    let written = SharedString::from(format!("@{display}"));
    let spoken = SharedString::from(format!("Context {prefix} {id}"));
    chip(fill, move || spoken.clone(), None)
        .copy_text(written)
        .child(view().text_color(|| theme().primary).child(icon(Icon::Plugin, GLYPH)))
        .child(
            label(SharedString::from(display), Type::Step)
                .font_weight(STRONG)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .max_w(px(TITLE))
                .number_of_lines(1_u32)
                .text_color(|| theme().foreground),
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
                    folders: vec!["Alton".into()],
                    state: SessionState::Running,
                    on: None,
                }),
                "w191" if on.is_none() => Some(Named {
                    title: "Debating Subagent Roles and Models".into(),
                    folders: vec!["Alton".into()],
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
}
