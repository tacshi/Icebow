use gannet_proto::SessionState;
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{
    icons::{Icon, icon},
    motion,
    text::{STRONG, Type, label},
    tokens::{self, Ink},
};

const GLYPH_SLOT: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Live,
    Attention,
}

impl Tone {
    pub(super) fn ink(self) -> AdaptiveColor {
        match self {
            Tone::Neutral => theme().muted_foreground,
            Tone::Live => tokens::ink(Ink::Live),
            Tone::Attention => tokens::ink(Ink::AttentionText),
        }
    }

    fn wash(self) -> AdaptiveColor {
        match self {
            Tone::Neutral => theme().muted,
            Tone::Live => tokens::ink(Ink::LiveWash),
            Tone::Attention => tokens::ink(Ink::AttentionWash),
        }
    }
}

pub fn breathing_dot(ink: Ink) -> View {
    let breath = motion();
    if !reduce_motion() {
        let _ = breath.play(motion::breathes());
    }
    view().size(px(7.0)).flex_shrink_0().rounded_full().bg(move || tokens::ink(ink)).bind_motion(&breath)
}

pub fn pill(content: impl IntoReactive<SharedString>, tone: Tone) -> View {
    view()
        .px_2()
        .py_0p5()
        .self_start()
        .rounded_full()
        .bg(move || tone.wash())
        .child(label(content, Type::Micro).font_weight(STRONG).number_of_lines(1).text_color(move || tone.ink()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Here,
    Away,
}

pub fn computer_glyph(reach: impl Fn() -> Reach + Copy + 'static, size: f32) -> View {
    let light = (size * 0.3).round();
    let screen = view().transition_all().duration(motion::BASE).child(icon(Icon::Computer, size)).style_with(
        move |s| match reach() {
            Reach::Here => s.text_color(|| theme().foreground),
            Reach::Away => s.text_color(|| theme().muted_foreground).opacity(0.55),
        },
    );
    let lit = view()
        .absolute()
        .left(px((size - light) / 2.0))
        .top(px(size * SCREEN_MIDDLE - light / 2.0))
        .size(px(light))
        .rounded_full()
        .bg(|| tokens::ink(Ink::Live))
        .transition_all()
        .duration(motion::BASE)
        .style_when(move || reach() == Reach::Away, |s| s.opacity(0.0));
    view().relative().child(screen).child(lit)
}

const SCREEN_MIDDLE: f32 = 10.0 / 24.0;

pub fn away_mark(says: impl Fn() -> SharedString + Copy + 'static) -> View {
    view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .px_1()
        .accessible(true)
        .label(says)
        .child(computer_glyph(|| Reach::Away, 16.0))
        .child(label(says, Type::Step).number_of_lines(1).text_color(|| theme().muted_foreground))
}

fn spoken(state: SessionState) -> &'static str {
    match state {
        SessionState::Running => "Running",
        SessionState::Waiting => "Waiting for you",
        SessionState::Done => "Done",
        SessionState::Stopped => "Stopped",
    }
}

fn shape(state: SessionState) -> AnyElement {
    match state {
        SessionState::Running => {
            let turn = motion();
            let _ = turn.play(MotionPreset::Spin);
            view()
                .bind_motion(&turn)
                .size(px(16.0))
                .text_color(|| tokens::ink(Ink::Live))
                .child(icon(Icon::Arc, 16.0))
                .into_element()
        }
        SessionState::Waiting => view()
            .size(px(20.0))
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(|| tokens::ink(Ink::AttentionWash))
            .child(view().size(px(14.0)).rounded_full().bg(|| tokens::ink(Ink::Attention)))
            .into_element(),
        SessionState::Done => {
            view().text_color(|| tokens::ink(Ink::Success)).child(icon(Icon::Check, 16.0)).into_element()
        }
        SessionState::Stopped => view().size(px(10.0)).rounded(px(2.0)).bg(|| theme().muted_foreground).into_element(),
    }
}

pub fn status_glyph(state: impl Fn() -> SessionState + Copy + 'static) -> View {
    let shown = computed(state);
    view()
        .w(px(GLYPH_SLOT))
        .h(px(24.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .label(move || spoken(state()))
        .child(dynamic(move || {
            let now = shown.get();
            untracked(|| {
                let swap = motion().entering(motion::glyph_swaps());
                view().bind_motion(&swap).items_center().justify_center().child(shape(now))
            })
        }))
}

const HUES: [f32; 9] = [4.0, 24.0, 42.0, 145.0, 172.0, 205.0, 235.0, 275.0, 325.0];

pub(crate) fn initials(name: &str) -> String {
    let words: Vec<&str> =
        name.split(|letter: char| !letter.is_alphanumeric()).filter(|word| !word.is_empty()).collect();
    let first = |word: &str| word.chars().next().map(|letter| letter.to_uppercase().collect::<String>());
    match words.as_slice() {
        [] => "?".to_owned(),
        [only] => {
            let mut letters = only.chars();
            let head = letters.next().map(|letter| letter.to_uppercase().collect::<String>()).unwrap_or_default();
            let next = letters.next().map(|letter| letter.to_lowercase().collect::<String>()).unwrap_or_default();
            head + &next
        }
        [one, two, ..] => first(one).unwrap_or_default() + &first(two).unwrap_or_default(),
    }
}

fn hue(name: &str) -> f32 {
    let hash = name
        .to_lowercase()
        .bytes()
        .fold(0x811c_9dc5_u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193));
    HUES[hash as usize % HUES.len()] / 360.0
}

/// A project's colours: its own hue, or on iOS, where colour is kept for
/// what waits for the person, the text's on grey.
fn tint(name: &str) -> (AdaptiveColor, AdaptiveColor) {
    if !tokens::tints_projects() {
        return (theme().foreground, theme().muted);
    }
    let hue = hue(name);
    let ink = AdaptiveColor { light: hsla(hue, 0.62, 0.36, 1.0), dark: hsla(hue, 0.7, 0.74, 1.0) };
    let wash = AdaptiveColor { light: hsla(hue, 0.75, 0.55, 0.16), dark: hsla(hue, 0.65, 0.6, 0.22) };
    (ink, wash)
}

/// A project's tile: a picture of its initials, painted over it rather than set in its flow, so that
/// a tile in a line of words (a session's chip) leaves the line's baseline to the words.
fn tile(name: Option<&SharedString>, side: f32) -> View {
    let tile = view().size(px(side)).flex_shrink_0().items_center().justify_center().rounded(px(side * 0.3));
    match name {
        Some(name) => {
            let (ink, wash) = tint(name);
            tile.bg(move || wash).child(
                label(initials(name), Type::Micro)
                    .absolute()
                    .inset_0()
                    .text_center()
                    .text_size(px(side * 0.5))
                    .line_height(px(side))
                    .font_weight(FontWeight::BOLD)
                    .text_color(move || ink),
            )
        }
        None => tile.bg(|| theme().muted).text_color(|| theme().muted_foreground).child(icon(Icon::Chat, side * 0.6)),
    }
}

pub fn project_mark(name: &SharedString, side: f32) -> View {
    tile(Some(name), side)
}

fn badge(folders: &[SharedString]) -> View {
    match folders {
        [first, second, ..] => {
            let (_, behind) = tint(second);
            view()
                .size(px(BADGE))
                .relative()
                .child(view().absolute().top_0().right_0().size(px(BADGE - 3.0)).rounded(px(5.0)).bg(move || behind))
                .child(
                    view()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .rounded(px(6.0))
                        .border_2()
                        .border_color(|| theme().background)
                        .child(tile(Some(first), BADGE - 5.0)),
                )
        }
        folders => tile(folders.first(), BADGE),
    }
}

/// A session's state on the corner of its mark, in a ring `ring` across.
fn corner(state: SessionState, ring: f32) -> Option<View> {
    let spin = ring * 0.75;
    let mark = match state {
        SessionState::Running => {
            let turn = motion();
            let _ = turn.play(MotionPreset::Spin);
            view().bind_motion(&turn).size(px(spin)).text_color(|| tokens::ink(Ink::Live)).child(icon(Icon::Arc, spin))
        }
        SessionState::Waiting => view().size(px(ring * 2.0 / 3.0)).rounded_full().bg(|| tokens::ink(Ink::Attention)),
        SessionState::Stopped => view().size(px(ring / 2.0)).rounded(px(ring / 8.0)).bg(|| theme().muted_foreground),
        SessionState::Done => return None,
    };
    Some(
        view()
            .absolute()
            .right(px(-ring / 4.0))
            .bottom(px(-ring / 4.0))
            .size(px(ring))
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(|| theme().background)
            .child(mark),
    )
}

/// A session's mark in a line of text: its first project's tile, `side` across, its state on the
/// corner as its row's badge has it.
pub fn session_mark(
    folders: impl Fn() -> Vec<SharedString> + Copy + 'static,
    state: impl Fn() -> SessionState + Copy + 'static,
    side: f32,
) -> View {
    let (marks, shown) = (computed(folders), computed(state));
    view().flex_shrink_0().child(dynamic(move || {
        let (all, now) = (marks.get(), shown.get());
        untracked(|| tile(all.first(), side).child(corner(now, (side * 0.65).round())))
    }))
}

const BADGE: f32 = 18.0;
const RING: f32 = 12.0;

pub fn session_badge(
    folders: impl Fn() -> Vec<SharedString> + Copy + 'static,
    state: impl Fn() -> SessionState + Copy + 'static,
) -> View {
    let (marks, shown) = (computed(folders), computed(state));
    view().w(px(GLYPH_SLOT)).flex_shrink_0().items_center().label(move || spoken(state())).child(dynamic(move || {
        let (all, now) = (marks.get(), shown.get());
        untracked(|| badge(&all).child(corner(now, RING)))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_is_marked_by_two_letters_of_its_name() {
        assert_eq!(initials("Gannet"), "Ga");
        assert_eq!(initials("storefront-web"), "SW");
        assert_eq!(initials("tide tables"), "TT");
        assert_eq!(initials("x"), "X");
        assert_eq!(initials("--"), "?");
    }

    #[test]
    fn a_project_keeps_its_color_however_its_name_is_written() {
        assert_eq!(hue("Gannet"), hue("gannet"));
        assert!(HUES.iter().any(|known| (known / 360.0 - hue("storefront")).abs() < f32::EPSILON));
    }
}
