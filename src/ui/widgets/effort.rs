//! How hard a model thinks: a slider over the levels its agent offers, least first.

use nsh_base::{SliderValue, theme};
use nsh_core::prelude::*;

use crate::{
    i18n::{Tr, tr, tr_args},
    keybindings::NavZone,
    ui::{
        button::{NavFocusable, focus_ring, hint_on, hint_with_detail},
        icons::{Icon, icon},
        motion,
        settings::choices::Pick,
        text::{STRONG, Type, label},
    },
};

const THUMB: f32 = 18.0;
const RAIL_H: f32 = 6.0;
const TRACK_H: f32 = 26.0;
const DOT: f32 = 4.0;
const SLIM_THUMB: f32 = 16.0;
const SLIM_RAIL_H: f32 = 5.0;
const SLIM_TRACK_H: f32 = 24.0;
const SLIM_READOUT_MIN_W: f32 = 92.0;

/// The levels an agent offers for a model, the one chosen, and the one it starts at.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Effort {
    pub levels: Vec<Pick>,
    pub chosen: SharedString,
    pub default: SharedString,
}

/// A "Default" among the levels is no step along the track: it leaves the choice to the agent.
fn leaves_it_to_the_agent(key: &str) -> bool {
    key.is_empty() || key == "default"
}

impl Effort {
    fn steps(&self) -> Vec<Pick> {
        self.levels.iter().filter(|level| !leaves_it_to_the_agent(&level.key)).cloned().collect()
    }

    fn level(&self, key: &str) -> Option<&Pick> {
        self.levels.iter().find(|level| level.key.as_str() == key)
    }

    /// The step the thumb stands on, and of how many. Left to the agent, the one it starts at.
    pub fn rank(&self) -> Option<(usize, usize)> {
        let steps = self.steps();
        let at = |key: &str| steps.iter().position(|step| step.key.as_str() == key);
        let standing = if leaves_it_to_the_agent(&self.chosen) { &self.default } else { &self.chosen };
        at(standing).map(|index| (index, steps.len()))
    }

    /// What is chosen, in words: `High`, or `Default · High` where the agent's own is known.
    fn says(&self) -> SharedString {
        let Some(chosen) = self.level(&self.chosen) else { return SharedString::default() };
        match self.level(&self.default) {
            Some(default) if leaves_it_to_the_agent(&self.chosen) && default.key != chosen.key => {
                format!("{} \u{00b7} {}", chosen.name, default.name).into()
            }
            _ => chosen.name.clone(),
        }
    }

    /// The resolved step name shown beside a slim slider (`High` even when left to the agent's default).
    fn current_name(&self) -> SharedString {
        let standing = if leaves_it_to_the_agent(&self.chosen) { &self.default } else { &self.chosen };
        self.level(standing).or_else(|| self.level(&self.chosen)).map(|level| level.name.clone()).unwrap_or_default()
    }

    fn about(&self) -> SharedString {
        let standing = if leaves_it_to_the_agent(&self.chosen) { &self.default } else { &self.chosen };
        self.level(standing).map(|level| level.about.clone()).unwrap_or_default()
    }

    /// What "Use default" would choose, when that would change anything.
    fn reset(&self) -> Option<SharedString> {
        let own = self.levels.iter().find(|level| leaves_it_to_the_agent(&level.key));
        let to = own.or_else(|| self.level(&self.default))?;
        (to.key != self.chosen).then(|| to.key.clone())
    }
}

/// Small rising bars saying how high `rank` stands, for where the slider itself is closed away.
pub fn effort_bars(rank: impl Fn() -> Option<(usize, usize)> + Copy + 'static) -> impl IntoElement {
    dynamic(move || {
        let Some((at, of)) = rank().filter(|(_, of)| *of > 1) else { return view().into_element() };
        let bars = (0..of).map(move |index| {
            let height = 4.0 + 7.0 * index as f32 / (of - 1) as f32;
            view().w(px(2.5)).h(px(height)).rounded(px(1.0)).bg(move || {
                if index <= at { theme().foreground.opacity(0.75) } else { theme().muted_foreground.opacity(0.3) }
            })
        });
        view().flex_row().flex_shrink_0().items_end().gap(px(1.5)).h(px(11.0)).children(bars).into_element()
    })
}

/// The setting's name and value, its slider with a name under each step, and what the level does.
/// `of` names the model it is for, where that is not plain from what is around.
pub fn effort_control(
    title: impl Fn() -> SharedString + Copy + 'static,
    of: impl Fn() -> SharedString + Copy + 'static,
    effort: impl Fn() -> Effort + Copy + 'static,
    on_choose: impl Fn(&SharedString) + Copy + 'static,
    column: u8,
) -> View {
    // Where a drag stands before it is let go: only then is a level asked for.
    let dragged = signal(None::<usize>);
    let shown = computed(move || {
        let mut now = effort();
        if let Some(step) = dragged.get().and_then(|at| now.steps().get(at).cloned()) {
            now.chosen = step.key;
        }
        now
    });
    let steps = computed(move || effort().steps());
    let explains = computed(move || effort().levels.iter().any(|level| !level.about.is_empty()));

    let reset = when(
        move || effort().reset().is_some(),
        move || {
            let press = move || {
                if let Some(key) = untracked(|| effort().reset()) {
                    on_choose(&key);
                }
            };
            nsh_base::button()
                .flex_shrink_0()
                .px_1p5()
                .rounded(crate::ui::paint::CORNER_SM)
                .hover(|s| s.bg(crate::ui::paint::MUTED))
                .focus_visible(focus_ring)
                .accessibility_label(move || Some(tr("app.line_agent.use_default")))
                .on_press(press)
                .nav_focus_scoped(NavZone::Session, column, 90, false, move || {
                    press();
                    true
                })
                .child(label(Tr("app.line_agent.use_default"), Type::Micro).text_color(crate::ui::paint::MUTED_FG))
        },
    );

    let header = view()
        .flex_row()
        .items_center()
        .gap_2()
        .h(px(20.0))
        .child(
            label(title, Type::Meta)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_color(crate::ui::paint::MUTED_FG),
        )
        .child(label(move || shown.with(Effort::says), Type::Step).font_weight(STRONG).number_of_lines(1))
        .child(view().flex_1())
        .child(when(
            move || !of().is_empty(),
            move || {
                view()
                    .flex_row()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .test_id("reasoning-model-label")
                    .child(
                        label(of, Type::Micro)
                            .number_of_lines(1)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
                    .child(hint_with_detail(of, SharedString::default, Placement::Top, Some("reasoning-model-tooltip")))
            },
        ))
        .child(reset);

    let track = dynamic(move || {
        let steps = steps.get();
        untracked(move || steps_track(steps, shown, dragged, title, on_choose, column).into_element())
    });

    let about = when(
        move || explains.get(),
        move || {
            view().h(px(16.0)).child(
                label(move || shown.with(Effort::about), Type::Micro)
                    .number_of_lines(1)
                    .text_color(crate::ui::paint::MUTED_FG),
            )
        },
    );

    view().gap_0p5().child(header).child(track).child(about)
}

/// Compact single-row effort slider: label on the left, discrete slider in the middle, and the
/// current value (+ Default badge or reset button) right-aligned in a fixed-width readout lane.
pub fn effort_slider_row(
    title: impl Fn() -> SharedString + Copy + 'static,
    effort: impl Fn() -> Effort + Copy + 'static,
    on_choose: impl Fn(&SharedString) + Copy + 'static,
    column: u8,
) -> View {
    let dragged = signal(None::<usize>);
    let shown = computed(move || {
        let mut now = effort();
        if let Some(step) = dragged.get().and_then(|at| now.steps().get(at).cloned()) {
            now.chosen = step.key;
        }
        now
    });
    let steps = computed(move || effort().steps());

    let track = dynamic(move || {
        let steps = steps.get();
        untracked(move || slim_track(steps, shown, dragged, title, on_choose).into_element())
    });

    let default_badge = when(
        move || shown.with(|now| now.reset().is_none() && now.rank().is_some()),
        || {
            view()
                .flex_shrink_0()
                .h(px(16.0))
                .px_1p5()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .bg(crate::ui::paint::MUTED)
                .child(
                    label(Tr("common.default"), Type::Micro).text_size(px(10.0)).text_color(crate::ui::paint::MUTED_FG),
                )
        },
    );

    let reset_btn = when(
        move || shown.with(|now| now.reset().is_some()),
        move || {
            let scale = motion::press_scale(true);
            let press = move || {
                if let Some(key) = untracked(|| effort().reset()) {
                    on_choose(&key);
                }
            };
            nsh_base::button()
                .size(px(20.0))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(crate::ui::paint::CORNER_SM)
                .text_color(crate::ui::paint::MUTED_FG)
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
                .active(move |s| s.scale(scale))
                .focus_visible(focus_ring)
                .accessibility_label(move || Some(tr("app.line_agent.use_default")))
                .child(hint_on(|| tr("app.line_agent.use_default"), Placement::Top))
                .on_press(press)
                .nav_focus_scoped(NavZone::Session, column, 90, false, move || {
                    press();
                    true
                })
                .child(icon(Icon::Refresh, 12.0))
        },
    );

    let readout = view()
        .flex_shrink_0()
        .min_w(px(SLIM_READOUT_MIN_W))
        .flex_row()
        .items_center()
        .justify_end()
        .gap_1p5()
        .test_id("effort-readout")
        .child(
            label(move || shown.with(Effort::current_name), Type::Meta)
                .font_weight(STRONG)
                .number_of_lines(1)
                .text_color(crate::ui::paint::FOREGROUND),
        )
        .child(default_badge)
        .child(reset_btn);

    view()
        .flex_row()
        .items_center()
        .gap_3()
        .child(
            label(title, Type::Meta)
                .font_weight(FontWeight::MEDIUM)
                .number_of_lines(1)
                .flex_shrink_0()
                .text_color(crate::ui::paint::MUTED_FG),
        )
        .child(view().flex_1().min_w(px(0.0)).child(track))
        .child(readout)
}

fn slim_track(
    steps: Vec<Pick>,
    shown: Memo<Effort>,
    dragged: Signal<Option<usize>>,
    title: impl Fn() -> SharedString + Copy + 'static,
    on_choose: impl Fn(&SharedString) + Copy + 'static,
) -> View {
    let count = steps.len();
    if count <= 1 {
        return view();
    }
    let last = (count - 1) as f32;
    let keys = stored(steps.iter().map(|step| step.key.clone()).collect::<Vec<_>>());
    let at = move || shown.with(Effort::rank).map(|(index, _)| index);
    let index_of = move |value: &SliderValue| (value.end().round() as usize).min(count.saturating_sub(1));

    let dots = (0..count).map(move |index| {
        view()
            .absolute()
            .top(px((SLIM_TRACK_H - DOT) / 2.0))
            .left(relative(index as f32 / last))
            .ml(px(-DOT / 2.0))
            .size(px(DOT))
            .rounded_full()
            .pointer_events(PointerEvents::None)
            .bg(move || match at() {
                Some(here) if index == here => theme().primary.opacity(0.0),
                Some(here) if index < here => theme().primary_foreground.opacity(0.7),
                _ => theme().muted_foreground.opacity(0.7),
            })
    });

    let default_mark = dynamic(move || {
        let now = shown.get();
        let default = keys.with(|keys| keys.iter().position(|key| *key == now.default));
        let Some(default) = default.filter(|index| Some(*index) != now.rank().map(|(at, _)| at)) else {
            return view().into_element();
        };
        view()
            .absolute()
            .bottom(px(0.0))
            .left(relative(default as f32 / last))
            .ml(px(-5.0))
            .w(px(10.0))
            .h(px(2.0))
            .rounded_full()
            .pointer_events(PointerEvents::None)
            .bg(|| theme().muted_foreground.opacity(0.8))
            .into_element()
    });

    let slider = nsh_base::slider()
        .value(move || Some(SliderValue::Single(at().unwrap_or(0) as f64)))
        .max(last as f64)
        .step(1.0)
        .accessibility_label(move || Some(tr_args_title(title(), shown.with(Effort::says))))
        .on_change(move |value: &SliderValue| dragged.set(Some(index_of(value))))
        .on_change_end(move |value: &SliderValue| {
            let picked = keys.with(|keys| keys.get(index_of(value)).cloned());
            dragged.set(None);
            if let Some(key) = picked {
                on_choose(&key);
            }
        })
        .track_style(|s| s.h(px(SLIM_TRACK_H)).justify_center())
        .indicator_style(|s| s.h(px(SLIM_RAIL_H)).w_full().rounded_full().bg(crate::ui::paint::BORDER))
        .range_style(|s| s.rounded_full().bg(crate::ui::paint::PRIMARY))
        .thumb_style(move |s| {
            let s = s
                .size(px(SLIM_THUMB))
                .rounded_full()
                .bg(crate::ui::paint::CARD)
                .border_2()
                .border_color(crate::ui::paint::PRIMARY)
                .shadow_xs();
            if at().is_none() { s.opacity(0.0) } else { s }
        });

    view().relative().w_full().child(slider).children(dots).child(default_mark)
}

fn steps_track(
    steps: Vec<Pick>,
    shown: Memo<Effort>,
    dragged: Signal<Option<usize>>,
    title: impl Fn() -> SharedString + Copy + 'static,
    on_choose: impl Fn(&SharedString) + Copy + 'static,
    column: u8,
) -> View {
    let count = steps.len();
    let last = count.saturating_sub(1).max(1) as f32;
    let keys = stored(steps.iter().map(|step| step.key.clone()).collect::<Vec<_>>());
    let at = move || shown.with(Effort::rank).map(|(index, _)| index);
    let index_of = move |value: &SliderValue| (value.end().round() as usize).min(count.saturating_sub(1));

    let slider = (count > 1).then(|| {
        // Each step stands over the middle of its own name below, so the track is one name short
        // of the full width.
        let dots = (0..count).map(move |index| {
            view()
                .absolute()
                .top(px((TRACK_H - DOT) / 2.0))
                .left(relative(index as f32 / last))
                .ml(px(-DOT / 2.0))
                .size(px(DOT))
                .rounded_full()
                .pointer_events(PointerEvents::None)
                .bg(move || match at() {
                    Some(here) if index == here => theme().primary.opacity(0.0),
                    Some(here) if index < here => theme().primary_foreground.opacity(0.7),
                    _ => theme().muted_foreground.opacity(0.7),
                })
        });
        // Where the agent starts, marked once the thumb has left it.
        let default_mark = dynamic(move || {
            let now = shown.get();
            let default = keys.with(|keys| keys.iter().position(|key| *key == now.default));
            let Some(default) = default.filter(|index| Some(*index) != now.rank().map(|(at, _)| at)) else {
                return view().into_element();
            };
            view()
                .absolute()
                .bottom(px(1.0))
                .left(relative(default as f32 / last))
                .ml(px(-5.0))
                .w(px(10.0))
                .h(px(2.0))
                .rounded_full()
                .bg(|| theme().muted_foreground.opacity(0.8))
                .into_element()
        });
        let slider = nsh_base::slider()
            .value(move || Some(SliderValue::Single(at().unwrap_or(0) as f64)))
            .max(last as f64)
            .step(1.0)
            .accessibility_label(move || Some(tr_args_title(title(), shown.with(Effort::says))))
            .on_change(move |value: &SliderValue| dragged.set(Some(index_of(value))))
            .on_change_end(move |value: &SliderValue| {
                let picked = keys.with(|keys| keys.get(index_of(value)).cloned());
                dragged.set(None);
                if let Some(key) = picked {
                    on_choose(&key);
                }
            })
            .track_style(|s| s.h(px(TRACK_H)).justify_center())
            .indicator_style(|s| s.h(px(RAIL_H)).w_full().rounded_full().bg(crate::ui::paint::BORDER))
            .range_style(|s| s.rounded_full().bg(crate::ui::paint::PRIMARY))
            .thumb_style(move |s| {
                let s = s
                    .size(px(THUMB))
                    .rounded_full()
                    .bg(crate::ui::paint::CARD)
                    .border_2()
                    .border_color(crate::ui::paint::PRIMARY)
                    .shadow_xs();
                if at().is_none() { s.opacity(0.0) } else { s }
            });
        view()
            .items_center()
            .child(view().relative().w(relative(last / count as f32)).child(slider).children(dots).child(default_mark))
    });

    let names = steps.into_iter().enumerate().map(move |(index, step)| {
        let key = stored(step.key.clone());
        let name = step.name.clone();
        let chosen = move || shown.with(|now| now.chosen == key.get());
        let spoken = {
            let name = name.clone();
            move || Some(if chosen() { SharedString::from(format!("{name}, chosen")) } else { name.clone() })
        };
        let press = move || on_choose(&key.get());
        nsh_base::button()
            .flex_1()
            .min_w(px(0.0))
            .h(px(20.0))
            .flex_row()
            .items_center()
            .justify_center()
            .rounded(crate::ui::paint::CORNER_SM)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .focus_visible(focus_ring)
            .selected(chosen)
            .accessibility_label(spoken)
            .on_press(press)
            .nav_focus_scoped(NavZone::Session, column, index as u16, false, move || {
                press();
                true
            })
            .child(label(name, Type::Micro).number_of_lines(1).style_with(move |s| {
                if chosen() {
                    s.font_weight(STRONG).text_color(crate::ui::paint::FOREGROUND)
                } else {
                    s.font_weight(FontWeight::NORMAL).text_color(crate::ui::paint::MUTED_FG)
                }
            }))
    });

    view().child(slider).child(view().flex_row().children(names))
}

fn tr_args_title(title: SharedString, says: SharedString) -> SharedString {
    tr_args("app.line_agent.setting_value", &[("setting", &title), ("value", &says)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(key: &str, name: &str) -> Pick {
        Pick { key: key.to_owned().into(), name: name.to_owned().into(), about: SharedString::default() }
    }

    fn effort(chosen: &str, default: &str) -> Effort {
        Effort {
            levels: vec![level("", "Default"), level("low", "Low"), level("high", "High")],
            chosen: chosen.to_owned().into(),
            default: default.to_owned().into(),
        }
    }

    #[test]
    fn default_is_no_step_and_stands_where_the_agent_starts() {
        let left = effort("", "high");
        assert_eq!(left.rank(), Some((1, 2)));
        assert_eq!(left.says(), "Default \u{00b7} High");
        assert_eq!(left.reset(), None);

        let asked = effort("low", "high");
        assert_eq!(asked.rank(), Some((0, 2)));
        assert_eq!(asked.says(), "Low");
        assert_eq!(asked.reset(), Some(SharedString::default()), "goes back to leaving it to the agent");
    }

    #[test]
    fn a_drag_asks_once_when_let_go_and_each_step_stands_over_its_name() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::{Headless, TouchAction, TouchPointer};

        #[component]
        fn SliderBench() -> impl IntoElement {
            let chosen = signal(SharedString::from("low"));
            let asked = signal(0_u32);
            let levels =
                || vec![level("low", "Low"), level("medium", "Medium"), level("high", "High"), level("max", "Max")];
            let content = move || {
                let control = effort_control(
                    || "Effort".into(),
                    SharedString::default,
                    move || Effort { levels: levels(), chosen: chosen.get(), default: "medium".into() },
                    move |key: &SharedString| {
                        asked.update(|n| *n += 1);
                        chosen.set(key.clone());
                    },
                    0,
                );
                view()
                    .w(px(400.0))
                    .child(control)
                    .child(label(move || SharedString::from(format!("asked {}", asked.get())), Type::Micro))
            };
            nsh_core::element::desktop::window().id("main").open(true).content(content)
        }

        let mut config = EngineConfig::new(Root::of::<SliderBench>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(400.0), Points(200.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("label:Effort: Low").unwrap();

        let x = |app: &Headless, selector: &str| {
            let bounds = app.screen().layout(selector).unwrap().unwrap().bounds;
            bounds.origin.x.0 + bounds.size.width.0 / 2.0
        };
        let thumb = x(&app, "label:Effort: Low");
        let name = x(&app, "label:Low, chosen");
        assert!((thumb - name).abs() <= THUMB / 2.0 + 1.0, "thumb at {thumb}, its name at {name}");

        let grip = TouchAction::Down { target: "label:Effort: Low".into(), position: None };
        let across = TouchAction::Move { position: Point::new(Points(600.0), Points(9.0)) };
        app.touch(&[TouchPointer::new(1, vec![grip, across])]).unwrap();
        app.wait_for("label:Effort: Max").unwrap();
        app.wait_for("text:asked 0").unwrap();
        app.touch(&[TouchPointer::new(1, vec![TouchAction::Up])]).unwrap();
        app.wait_for("label:Max, chosen").unwrap();
        app.wait_for("text:asked 1").unwrap();
    }

    #[test]
    fn nothing_chosen_and_nothing_known_stands_nowhere() {
        assert_eq!(effort("", "").rank(), None);
        assert_eq!(effort("", "").says(), "Default");
    }

    #[test]
    fn slim_effort_row_drags_live_commits_on_release_and_resets_to_default() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::{Headless, TouchAction, TouchPointer};

        #[component]
        fn SlimSliderBench() -> impl IntoElement {
            let chosen = signal(SharedString::from("low"));
            let asked = signal(0_u32);
            let levels =
                || vec![level("low", "Low"), level("medium", "Medium"), level("high", "High"), level("max", "Max")];
            let content = move || {
                let row = effort_slider_row(
                    || "Effort".into(),
                    move || Effort { levels: levels(), chosen: chosen.get(), default: "medium".into() },
                    move |key: &SharedString| {
                        asked.update(|n| *n += 1);
                        chosen.set(key.clone());
                    },
                    0,
                );
                view()
                    .w(px(420.0))
                    .p_3()
                    .child(row)
                    .child(label(move || SharedString::from(format!("asked {}", asked.get())), Type::Micro))
            };
            nsh_core::element::desktop::window().id("main").open(true).content(content)
        }

        let mut config = EngineConfig::new(Root::of::<SlimSliderBench>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(440.0), Points(120.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("label:Effort: Low").unwrap();
        app.wait_for("id:effort-readout >> text:/^Low$/").unwrap();

        let grip = TouchAction::Down { target: "label:Effort: Low".into(), position: None };
        let across = TouchAction::Move { position: Point::new(Points(600.0), Points(20.0)) };
        app.touch(&[TouchPointer::new(1, vec![grip, across])]).unwrap();
        app.wait_for("id:effort-readout >> text:/^Max$/").unwrap();
        app.wait_for("text:asked 0").unwrap();
        app.touch(&[TouchPointer::new(1, vec![TouchAction::Up])]).unwrap();
        app.wait_for("text:asked 1").unwrap();

        app.press("label:Use default").unwrap();
        app.wait_for("id:effort-readout >> text:/^Medium$/").unwrap();
        app.wait_for("id:effort-readout >> text:/^Default$/").unwrap();
    }
}
