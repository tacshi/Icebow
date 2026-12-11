use std::{collections::HashMap, sync::OnceLock};

use alton_proto::SessionState;
use nsh_base::theme;
use nsh_core::{prelude::*, shader::Shader};

use super::{
    icons::{Icon, icon, svg_layer},
    motion,
    text::{Type, label},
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
}

const TIDE_SLOT: f32 = 14.0;

const TIDAL_DROP_WGSL: &str = r#"
struct Uniforms {
    color: vec4f,
};

fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = max(k - abs(a - b), 0.0) / k;
    return min(a, b) - h * h * k * 0.25;
}

fn shade(uv: vec2f) -> vec4f {
    let p = uv * 2.0 - vec2f(1.0, 1.0);
    let tau = 6.2831853;
    let phase = fract(nsh.time / 2.4);

    let wave = 0.5 * (1.0 - cos(tau * phase));
    let reach = wave * sqrt(sqrt(max(wave, 0.0)));
    let theta = -2.1 + tau * phase;
    let dir = vec2f(cos(theta), sin(theta));

    let s = 0.5 * (1.0 + cos(tau * (phase - 0.96)));
    let settle = s * s * s;

    let c1 = -0.15 * reach * dir;
    let c2 =  0.50 * reach * dir;
    let r1 = 0.43 - 0.05 * reach + 0.03 * settle;
    let r2 = 0.18 + 0.10 * reach;

    let d1 = length(p - c1) - r1;
    let d2 = length(p - c2) - r2;
    let d = smin(d1, d2, 0.26);

    let px_size = max(min(nsh.size.x, nsh.size.y) * nsh.scale, 1.0);
    let aa = 1.2 / px_size;

    let drop_alpha = smoothstep(aa, -aa, d);
    let halo_pad = 0.10 + 0.36 * settle;
    let halo_alpha = smoothstep(aa * 1.5, -aa * 1.5, d - halo_pad) * (0.08 + 0.16 * settle);

    let alpha = drop_alpha + halo_alpha * (1.0 - drop_alpha);
    return vec4f(uniforms.color.rgb, uniforms.color.a * alpha);
}
"#;

fn tidal_shader() -> Option<Shader> {
    static SHADER: OnceLock<Option<Shader>> = OnceLock::new();
    SHADER.get_or_init(|| Shader::compile(TIDAL_DROP_WGSL).ok()).clone()
}

/// Alton's ongoing indicator ("Tidal Drop"): a GPU metaball water droplet whose companion bud
/// stretches a smooth liquid neck, glides around its edge, and coalesces in a calm 2.4s rhythm,
/// resting as a still droplet with a soft halo under reduced motion.
pub fn tidal_drop(ink: Ink) -> View {
    view().size(px(TIDE_SLOT)).flex_shrink_0().child(dynamic(move || {
        let halo_box = view().absolute().size(px(motion::TIDE_HALO_SIZE)).rounded_full().bg(move || tokens::ink(ink));
        let core_box = view().absolute().size(px(motion::TIDE_CORE_SIZE)).rounded_full().bg(move || tokens::ink(ink));
        if reduce_motion() {
            return view()
                .relative()
                .size(px(TIDE_SLOT))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .child(halo_box.opacity(0.20))
                .child(core_box)
                .into_element();
        }

        if shaders_available()
            && let Some(program) = tidal_shader()
        {
            return view()
                .size(px(TIDE_SLOT))
                .flex_shrink_0()
                .child(
                    shader()
                        .size(px(TIDE_SLOT))
                        .source(program)
                        .uniform("color", move || color(tokens::ink(ink)))
                        .accessibility_elements_hidden(true),
                )
                .into_element();
        }

        let halo = motion();
        let core = motion();
        let neck = motion();
        let satellite = motion();
        let _ = halo.play(motion::tide_halo());
        let _ = core.play(motion::tide_core());
        let _ = neck.play(motion::tide_neck());
        let _ = satellite.play(motion::tide_satellite());

        view()
            .relative()
            .size(px(TIDE_SLOT))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .child(halo_box.bind_motion(&halo))
            .child(
                view()
                    .absolute()
                    .size(px(motion::TIDE_NECK_SIZE))
                    .rounded_full()
                    .bg(move || tokens::ink(ink))
                    .bind_motion(&neck),
            )
            .child(core_box.bind_motion(&core))
            .child(
                view()
                    .absolute()
                    .size(px(motion::TIDE_SATELLITE_SIZE))
                    .rounded_full()
                    .bg(move || tokens::ink(ink))
                    .bind_motion(&satellite),
            )
            .into_element()
    }))
}

pub fn breathing_dot(ink: Ink) -> View {
    tidal_drop(ink)
}

const CRISP_RING_TRACK_SVG: &str = r#"<circle cx="12" cy="12" r="9"/>"#;

/// Crisp `1.75px`-stroke rotating ring indicator (faint track + spinning `Icon::Arc`), used for
/// active todo rows and live subagent rows so they match the timeline's geometric stroke icons.
/// Settles to a static arc in `ink` under reduced motion.
pub fn crisp_ring(ink: Ink, size: f32) -> View {
    let slot = view().relative().size(px(size)).flex_shrink_0().items_center().justify_center();
    let track = view()
        .absolute()
        .inset_0()
        .items_center()
        .justify_center()
        .text_color(move || tokens::ink(ink).opacity(0.22))
        .child(svg_layer(CRISP_RING_TRACK_SVG, size));
    if reduce_motion() {
        return slot
            .child(track)
            .child(view().size(px(size)).text_color(move || tokens::ink(ink)).child(icon(Icon::Arc, size)));
    }
    let spin = motion();
    let _ = spin.play(MotionPreset::Spin);
    slot.child(track).child(
        view().bind_motion(&spin).size(px(size)).text_color(move || tokens::ink(ink)).child(icon(Icon::Arc, size)),
    )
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
        .child(view().flex_shrink_0().child(computer_glyph(|| Reach::Away, 16.0)))
        .child(
            label(says, Type::Step)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_color(|| theme().muted_foreground),
        )
}

/// A session's state in words, as its badge says it.
pub(super) fn spoken(state: SessionState) -> &'static str {
    match state {
        SessionState::Running => "Running",
        SessionState::Waiting => "Waiting for you",
        SessionState::Done => "Done",
        SessionState::Stopped => "Stopped",
    }
}

const HUES: [u16; 9] = [4, 24, 42, 145, 172, 205, 235, 275, 325];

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

/// The hue a project's name gives it, whatever the case of its letters: its place in `HUES`.
fn own_hue(name: &str) -> usize {
    let hash = name
        .to_lowercase()
        .bytes()
        .fold(0x811c_9dc5_u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193));
    hash as usize % HUES.len()
}

/// How far apart two of `HUES` are round the colour wheel, in degrees.
fn apart(one: usize, other: usize) -> u16 {
    let gap = HUES[one].abs_diff(HUES[other]);
    gap.min(360 - gap)
}

/// The hue each project of `names` wears, by its name in lower case. Each wears its own, unless a
/// name before it in the alphabet has the same hue: then it wears the hue left that stands furthest
/// from all those worn, or its own once none is left. Nothing but the names decides it, so every
/// device that knows the same projects shows them in the same colours.
fn worn(names: &[String]) -> HashMap<String, usize> {
    let mut names: Vec<String> = names.iter().map(|name| name.to_lowercase()).collect();
    names.sort();
    names.dedup();
    let mut worn = HashMap::new();
    let mut taken = [false; HUES.len()];
    let mut moved = Vec::new();
    for name in names {
        let own = own_hue(&name);
        if taken[own] {
            moved.push(name);
        } else {
            taken[own] = true;
            worn.insert(name, own);
        }
    }
    for name in moved {
        let nearest = |hue: usize| (0..HUES.len()).filter(|&other| taken[other]).map(|other| apart(hue, other)).min();
        let furthest = (0..HUES.len()).filter(|&hue| !taken[hue]).max_by_key(|&hue| nearest(hue));
        let hue = furthest.unwrap_or_else(|| own_hue(&name));
        taken[hue] = true;
        worn.insert(name, hue);
    }
    worn
}

/// The hues the person's projects wear, told apart.
#[derive(Clone, Copy)]
struct Worn(Memo<HashMap<String, usize>>);

/// Tells apart the projects `names` lists in the marks made from now on: no two of them wear the
/// same hue while there are hues enough. A mark of a project not listed wears its own.
pub fn tell_projects_apart(names: impl Fn() -> Vec<String> + 'static) {
    provide_context(Worn(computed(move || worn(&names()))));
}

fn hue_degrees(told: Option<Worn>, name: &str) -> f32 {
    let lower = name.to_lowercase();
    let hue =
        told.and_then(|Worn(worn)| worn.with(|worn| worn.get(&lower).copied())).unwrap_or_else(|| own_hue(&lower));
    f32::from(HUES[hue]) / 360.0
}

fn project_ink_at(degrees: f32) -> AdaptiveColor {
    AdaptiveColor { light: hsla(degrees, 0.62, 0.36, 1.0), dark: hsla(degrees, 0.7, 0.74, 1.0) }
}

/// Looks up the letter colour a project wears in this scope, following changes to the projects told
/// apart.
pub(super) fn project_ink() -> impl Fn(&str) -> AdaptiveColor + Copy {
    let told = use_context::<Worn>();
    move |name: &str| project_ink_at(hue_degrees(told, name))
}

/// A project's colours, its letters' and its tile's, in the hue it wears.
fn tint(name: &str) -> (impl Fn() -> AdaptiveColor + Copy + use<>, impl Fn() -> AdaptiveColor + Copy + use<>) {
    let name = name.to_lowercase();
    let told = use_context::<Worn>();
    let degrees = computed(move || hue_degrees(told, &name));
    let ink = move || project_ink_at(degrees.get());
    let wash = move || {
        let degrees = degrees.get();
        AdaptiveColor { light: hsla(degrees, 0.75, 0.55, 0.16), dark: hsla(degrees, 0.65, 0.6, 0.22) }
    };
    (ink, wash)
}

/// A project's tile: a picture of its initials, painted over it rather than set in its flow, so that
/// a tile in a line of words (a session's chip) leaves the line's baseline to the words.
fn tile(name: Option<&SharedString>, side: f32) -> View {
    let tile = view().size(px(side)).flex_shrink_0().items_center().justify_center().rounded(px(side * 0.3));
    match name {
        Some(name) => {
            let (ink, wash) = tint(name);
            tile.bg(wash).child(
                label(initials(name), Type::Micro)
                    .absolute()
                    .inset_0()
                    .text_center()
                    .text_size(px(side * 0.5))
                    .line_height(px(side))
                    .font_weight(FontWeight::BOLD)
                    .text_color(ink),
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
                .child(view().absolute().top_0().right_0().size(px(BADGE - 3.0)).rounded(px(5.0)).bg(behind))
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
    fn tidal_drop_shader_compiles_and_is_animated() {
        let compiled = Shader::compile(TIDAL_DROP_WGSL).expect("tidal drop WGSL must validate");
        assert!(compiled.animated(), "tidal drop shader reads nsh.time");
    }

    #[test]
    fn a_project_is_marked_by_two_letters_of_its_name() {
        assert_eq!(initials("Alton"), "Al");
        assert_eq!(initials("storefront-web"), "SW");
        assert_eq!(initials("tide tables"), "TT");
        assert_eq!(initials("x"), "X");
        assert_eq!(initials("--"), "?");
    }

    fn names(all: &[&str]) -> Vec<String> {
        all.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_project_keeps_its_color_however_its_name_is_written() {
        assert_eq!(own_hue("Alton"), own_hue("alton"));
        let worn = worn(&names(&["Alton", "alton", "ALTON"]));
        assert_eq!(worn.len(), 1);
        assert_eq!(worn["alton"], own_hue("Alton"));
    }

    #[test]
    fn two_projects_whose_names_give_the_same_hue_wear_different_ones() {
        assert_eq!(own_hue("Alton"), own_hue("Leaflet"));
        let worn = worn(&names(&["Leaflet", "Alton"]));
        assert_eq!(worn["alton"], own_hue("Alton"), "the first in the alphabet keeps its own");
        assert_ne!(worn["leaflet"], worn["alton"]);
    }

    #[test]
    fn a_project_moved_off_its_hue_takes_the_one_furthest_from_those_worn() {
        let worn = worn(&names(&["Alton", "Leaflet", "MyGo"]));
        let (alton, mygo) = (worn["alton"], worn["mygo"]);
        assert_eq!(mygo, own_hue("MyGo"));
        let nearest = |hue: usize| apart(hue, alton).min(apart(hue, mygo));
        let furthest = (0..HUES.len()).filter(|&hue| hue != alton && hue != mygo).map(nearest).max();
        assert_eq!(Some(nearest(worn["leaflet"])), furthest);
    }

    #[test]
    fn as_many_projects_as_there_are_hues_all_wear_different_ones() {
        let all: Vec<String> = (0..HUES.len()).map(|n| format!("project {n}")).collect();
        let mut hues: Vec<usize> = worn(&all).into_values().collect();
        hues.sort_unstable();
        hues.dedup();
        assert_eq!(hues.len(), HUES.len());
    }

    #[test]
    fn with_more_projects_than_hues_every_hue_is_worn_and_each_project_wears_one() {
        let all: Vec<String> = (0..=HUES.len()).map(|n| format!("project {n}")).collect();
        let worn = worn(&all);
        assert_eq!(worn.len(), all.len());
        let mut hues: Vec<usize> = worn.values().copied().collect();
        hues.sort_unstable();
        hues.dedup();
        assert_eq!(hues.len(), HUES.len());
    }
}
