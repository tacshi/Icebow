//! A session as a tile of Glance: its row's top line and its title, then what it is doing or
//! asks, what its agent said last, how far through its to-dos it is, and where it runs. The agents
//! beside it that work, need the person or replied have boxes of their own on it, and whoever is
//! at work has the room.

use crate::i18n::{tr_args_string, tr_string};
use std::rc::Rc;

use icebow_proto::SessionState;
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{
    Spot,
    doing::{DOING_LINE, Doing, lines_under_doing, now, said, todo_bar, todos_counted},
    glanced_tall, pressed_by,
    sidecar::{Drawn, GlancedSidecar, sidecar_box},
};
use crate::ui::session::row::{
    Face, TopLineExtras, custom_worktree_branch, lead_line, place, shows_schedule_meta, top_line,
};
use crate::{
    timeline::Glimpse,
    ui::{
        button::focus_ring,
        icons::{Icon, icon_of},
        motion,
        text::{STRONG, Type, label},
        tokens::{self, Ink},
    },
};

/// The most boxes of agents beside a session that its tile has room for.
const BOXES: usize = 2;

/// A session as Glance shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Glanced {
    pub face: Face,
    /// How the session itself stands, where its face also counts the agents beside it.
    pub own: SessionState,
    pub glimpse: Glimpse,
    /// What it asks the person, while it needs them.
    pub asks: Option<SharedString>,
    /// The pull request it follows, as `PR #31`.
    pub pull: Option<SharedString>,
    /// The agents beside it with something to say, the most pressing first.
    pub sidecars: Vec<GlancedSidecar>,
}

impl Glanced {
    /// A tile of what has no agents beside it.
    pub fn alone(face: Face, glimpse: Glimpse, asks: Option<SharedString>, pull: Option<SharedString>) -> Self {
        Self { own: face.state, face, glimpse, asks, pull, sidecars: Vec::new() }
    }

    fn doing(&self) -> Doing {
        Doing::of(self.own, &self.glimpse, self.asks.as_ref())
    }
}

/// How many lines of their latest words a tile has room for: its session's agent's, and those of
/// the first agent beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Share {
    own: u32,
    beside: u32,
}

impl Share {
    fn of(own: SessionState, sidecars: &[GlancedSidecar]) -> Self {
        let busy = matches!(own, SessionState::Running | SessionState::Waiting);
        let (own, beside) = match sidecars {
            [] => (5, 0),
            [only] if only.replied() => (3, 1),
            [first, ..] if first.replied() => (1, 1),
            [_] if busy => (2, 2),
            [_] => (0, 3),
            [_, _, ..] => (0, 1),
        };
        Self { own, beside }
    }
}

/// The tile of a session at its `spot` in Glance, which opens the session when pressed, or has
/// `on_sidecar` open the agent beside it whose box was. The tile of the session the pane showed,
/// which went into it as Glance opened, is marked.
pub fn glanced(
    of: impl Fn() -> Glanced + 'static,
    spot: Spot,
    on_press: impl Fn() + 'static,
    on_sidecar: impl Fn(&SharedString) + 'static,
) -> View {
    let seen = computed(of);
    let face = computed(move || seen.with(|seen| seen.face.clone()));
    let asking = move || seen.with(|seen| seen.own) == SessionState::Waiting;
    // A box pointed at or pressed is not the tile.
    let on_box = signal(false);
    let ground = move || if asking() { tokens::ink(Ink::AttentionWash) } else { theme().card };
    let accompanied = computed(move || seen.with(|seen| !seen.sidecars.is_empty()));
    let title = label(move || face.with(|face| face.title.clone()), Type::Title)
        .font_weight(STRONG)
        .line_height(px(21.0))
        .flex_shrink_0()
        .number_of_lines(2_u32);
    let on_press: Rc<dyn Fn()> = Rc::new(on_press);
    let on_key = Rc::clone(&on_press);
    spot.register_activate(Rc::clone(&on_press));
    let tile = view()
        .w_full()
        .items_stretch()
        .h(move || px(glanced_tall()))
        .p_4()
        .gap_2p5()
        .style_when(move || accompanied.get(), |s| s.gap_2())
        .overflow_hidden()
        .rounded(crate::ui::paint::CORNER_LG)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .text_color(crate::ui::paint::FOREGROUND)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .when(is_desktop(), |v| {
            v.style_when(move || !asking() && !on_box.get(), |s| s.group_hover(|s| s.bg(crate::ui::paint::MUTED)))
        })
        .style_when(asking, |s| s.bg(crate::ui::paint::ATTENTION_WASH))
        .style_when(move || spot.came_from(), |s| s.border_color(crate::ui::paint::RING))
        .style_when(move || spot.is_focused(), focus_ring)
        .active(|s| {
            s.bg(move || if on_box.get() { ground() } else { theme().muted })
                .scale(move || if on_box.get() { 1.0 } else { motion::press_scale(false) })
        })
        .focusable(true)
        .focus_visible(|s| focus_ring(s).opacity(1.0))
        .role(AccessibilityRole::Button)
        .label(move || spoken(&seen.get()))
        .element_ref(&spot.reach())
        .on_focus(move || spot.took_focus())
        .on_blur(move || spot.lost_focus())
        .on_press(move || on_press())
        .on_key_down(move |event: &KeyEvent| {
            // A key pressed on a box of the tile's comes up through it, and is the box's.
            if untracked(|| spot.is_focused()) && pressed_by(event) {
                on_key();
            }
        })
        .child(top_line(face, Type::Meta, 20.0, ground, TopLineExtras::default()))
        .child(title)
        .child(own_work(seen, accompanied))
        .child(when(move || !accompanied.get(), move || along(seen)))
        .child(when(move || accompanied.get(), {
            let on_sidecar: Rc<dyn Fn(&SharedString)> = Rc::new(on_sidecar);
            move || boxes(seen, spot, on_box, Rc::clone(&on_sidecar))
        }))
        .child(foot(seen, face, accompanied));
    view().group().child(tile)
}

/// What the session's own agent is doing and said last. With others beside it, its line wears its
/// logo and counts its to-dos, as theirs do.
fn own_work(seen: Memo<Glanced>, accompanied: Memo<bool>) -> View {
    let share = computed(move || seen.with(|seen| Share::of(seen.own, &seen.sidecars)));
    let todos = move || seen.with(|seen| seen.glimpse.todos.filter(|_| seen.own == SessionState::Running));
    let agent = move || seen.with(|seen| seen.face.agents.last().cloned().unwrap_or_default());
    let logo = when(
        move || accompanied.get(),
        move || view().flex_shrink_0().child(icon_of(move || Icon::of_agent(&agent()), 14.0)),
    );
    let counted = when(move || accompanied.get() && todos().is_some(), move || todos_counted(todos));
    let line = view()
        .flex_row()
        .min_h(px(DOING_LINE))
        .flex_shrink_0()
        .items_center()
        .gap_1p5()
        .child(logo)
        .child(now(computed(move || seen.with(Glanced::doing))))
        .child(counted);
    // A title of two lines leaves room for fewer words under it; the to-do count already sits on
    // `line` when accompanied, so keep the vertical room for the session's own message instead of
    // repeating a progress bar here.
    let tall = signal(f32::INFINITY);
    let fits = computed(move || lines_under_doing(tall.get(), if accompanied.get() { 6.0 } else { 8.0 }));
    let words = said(
        move || seen.with(|seen| seen.glimpse.said.clone().unwrap_or_default()),
        move || share.with(|share| share.own).min(fits.get()),
    );
    view()
        .flex_1()
        .min_h(px(0.0))
        .overflow_hidden()
        .gap_2()
        .style_when(move || accompanied.get(), |s| s.gap_1p5())
        .on_layout(move |laid: &Bounds<Points>| tall.set(laid.size.height.0))
        .child(line)
        .child(words)
}

/// The boxes of the agents beside the session: the first open while it works, asks or replied, the
/// next one folded to its line, which counts those there is no room for.
fn boxes(seen: Memo<Glanced>, spot: Spot, on_box: Signal<bool>, on_sidecar: Rc<dyn Fn(&SharedString)>) -> View {
    let shown = move || seen.with(|seen| seen.sidecars.iter().take(BOXES).cloned().collect::<Vec<_>>());
    let row = move |sidecar: ReadSignal<GlancedSidecar>, at: ReadSignal<usize>| {
        let drawn = computed(move || {
            let (first, last) = (at.get() == 0, at.get() + 1 == BOXES);
            seen.with(|seen| Drawn {
                said: if first { Share::of(seen.own, &seen.sidecars).beside } else { 0 },
                first,
                more: if last { seen.sidecars.len().saturating_sub(BOXES) } else { 0 },
            })
        });
        let on_sidecar = Rc::clone(&on_sidecar);
        let key = sidecar.with_untracked(|sidecar| sidecar.key.clone());
        sidecar_box(sidecar, drawn, spot, on_box, move || on_sidecar(&key))
    };
    let box_gap = if crate::ui::room::fingers() { 8.0 } else { 6.0 };
    view().flex_shrink_0().gap(px(box_gap)).child(each(shown, |sidecar: &GlancedSidecar| sidecar.key.clone(), row))
}

/// Where the session runs, and its agents. With others beside it, the logos are on their lines,
/// and the pull request it follows takes that place.
fn foot(seen: Memo<Glanced>, face: Memo<Face>, accompanied: Memo<bool>) -> View {
    let agents = move || if accompanied.get() { Vec::new() } else { face.with(|face| face.agents.clone()) };
    let on = place(
        move || face.with(|face| face.computer.clone()),
        move || face.with(|face| (!face.folders.is_empty()).then(|| face.plugin.clone()).flatten()),
        move || face.with(shows_schedule_meta),
        move || face.with(custom_worktree_branch),
        move || face.with(|face| face.holds.clone()),
        agents,
        Type::Meta,
    );
    let chip = when(move || accompanied.get(), move || pull_chip(seen));
    view().flex_row().flex_shrink_0().items_center().gap_2().child(on.flex_1().min_w(px(0.0))).child(chip)
}

/// How far along it is: its to-dos done of all, else the steps of its turn; and the pull request
/// it follows.
fn along(seen: Memo<Glanced>) -> View {
    let todos = move || seen.with(|seen| seen.glimpse.todos);
    let steps = move || seen.with(|seen| seen.glimpse.steps);
    let bar = when(
        move || todos().is_some(),
        move || {
            view()
                .flex_row()
                .flex_1()
                .items_center()
                .gap_2()
                .child(todo_bar(todos).flex_1())
                .child(todos_counted(todos))
        },
    );
    let counted = when(
        move || todos().is_none() && steps() > 0,
        move || {
            let words = move || {
                let steps = steps();
                SharedString::from(if steps == 1 { "1 step".to_owned() } else { format!("{steps} steps") })
            };
            label(words, Type::Micro).flex_1().text_color(crate::ui::paint::MUTED_FG)
        },
    );
    let how_far = view().flex_row().flex_1().min_w(px(0.0)).items_center().child(bar).child(counted);
    view().flex_row().items_center().gap_2().min_h(px(16.0)).child(how_far).child(pull_chip(seen))
}

/// The pull request the session follows.
fn pull_chip(seen: Memo<Glanced>) -> impl IntoElement {
    let pull = move || seen.with(|seen| seen.pull.clone());
    when(
        move || pull().is_some(),
        move || {
            view().flex_shrink_0().px_1p5().py_0p5().rounded_full().bg(crate::ui::paint::MUTED).child(
                label(move || pull().unwrap_or_default(), Type::Micro)
                    .font_weight(STRONG)
                    .text_color(crate::ui::paint::MUTED_FG),
            )
        },
    )
}

/// What a screen reader says of a tile.
fn spoken(seen: &Glanced) -> SharedString {
    let Glanced { face, own, glimpse, asks, pull, sidecars } = seen;
    let mut said = vec![format!("{} {}", lead_line(face), face.id)];
    if !face.folders.is_empty()
        && let Some(plugin) = &face.plugin
        && !plugin.name.is_empty()
    {
        said.push(tr_args_string("sessions.turn.said.via_plugin", &[("plugin", &plugin.name)]));
    }
    if shows_schedule_meta(face) {
        said.push(tr_string("app.session_row.scheduled"));
    }
    if let Some(branch) = &face.worktree_branch {
        said.push(format!("branch {branch}"));
    }
    if let Some(from) = &face.from {
        said.push(from.spoken.to_string());
    }
    said.push(face.title.to_string());
    let stands = match own {
        SessionState::Running => glimpse.doing.as_ref().map_or(tr_string("app.glance_tile.working"), |doing| {
            tr_args_string("app.glance_tile.working_doing", &[("doing", &doing)])
        }),
        SessionState::Waiting => asks.as_ref().map_or(tr_string("app.glance_tile.needs_you"), |asks| {
            tr_args_string("app.glance_tile.needs_you_asks", &[("asks", &asks)])
        }),
        SessionState::Done => tr_string("common.done"),
        SessionState::Stopped => tr_string("common.stopped"),
    };
    said.push(stands);
    if let Some((done, all)) = glimpse.todos {
        said.push(tr_args_string("app.glance_tile.done_of_all_to_dos_done", &[("done", &done), ("all", &all)]));
    }
    if let Some(pull) = pull {
        said.push(pull.to_string());
    }
    said.push(format!("on {}", face.computer));
    said.extend(sidecars.iter().map(|sidecar| sidecar.spoken().to_string()));
    SharedString::from(said.join(", "))
}

#[cfg(test)]
mod tests {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    use super::*;
    use crate::ui::session::glance::glance;

    const LONG: &str = "The pairing sheet now keeps its place when the network drops, and says which of the two \
        computers it waits for. Next is the timer, which still starts over each time the relay answers.";

    fn glimpse() -> Glimpse {
        Glimpse {
            doing: Some("Run cargo test --package icebow-link --test pairing_over_a_poor_network".into()),
            said: Some(LONG.into()),
            todos: Some((2, 4)),
            steps: 12,
            ..Glimpse::default()
        }
    }

    fn sidecar(handle: &'static str, state: SessionState) -> GlancedSidecar {
        GlancedSidecar {
            key: handle.into(),
            handle: handle.into(),
            agent: "Codex".into(),
            state,
            glimpse: glimpse(),
            asks: (state == SessionState::Waiting).then(|| LONG.into()),
        }
    }

    fn tile(own: SessionState, beside: &[SessionState]) -> Glanced {
        let face = Face {
            state: own,
            folders: vec!["Icebow".into(), "Leaflet".into()],
            id: "w-7n9pkj".into(),
            worktree_branch: Some("pairing-over-a-poor-network".into()),
            from: None,
            title: LONG.into(),
            computer: "RockyMac".into(),
            moves_to: None,
            remote: true,
            agents: vec!["Claude Code".into(), "Codex".into()],
            when: "16m".into(),
            settles: false,
            recedes: false,
            holds: "the screen".into(),
            muted: true,
            pinned: true,
            beside: false,
            quiet: false,
            sidecar: None,
            plugin: None,
            scheduled: false,
        };
        let asks = (own == SessionState::Waiting).then(|| LONG.into());
        let handles = ["codex", "claude", "grok", "qwen"];
        let sidecars = handles.into_iter().zip(beside).map(|(handle, state)| sidecar(handle, *state)).collect();
        Glanced { sidecars, ..Glanced::alone(face, glimpse(), asks, Some("PR #774".into())) }
    }

    /// Every way a session and the agents beside it can stand, by the room they share.
    fn cases() -> Vec<Glanced> {
        use SessionState::{Done, Running, Stopped, Waiting};
        let beside: [&[SessionState]; 9] = [
            &[],
            &[Running],
            &[Waiting],
            &[Done],
            &[Running, Running],
            &[Waiting, Running],
            &[Waiting, Done],
            &[Done, Done],
            &[Waiting, Running, Running, Done],
        ];
        let owns = [Running, Waiting, Done, Stopped];
        owns.into_iter().flat_map(|own| beside.map(|beside| tile(own, beside))).collect()
    }

    #[component]
    fn Tiles() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let shown = |at: usize, spot: Spot| glanced(move || cases()[at].clone(), spot, || {}, |_| {});
            let none = (SharedString::default(), SharedString::default());
            let tiles = glance(|| true, view(), || (0..cases().len()).collect(), || None, shown, none);
            view().w(px(360.0)).h(px(16000.0)).child(tiles)
        })
    }

    /// What the bottom of a tile, or of a part of one, cuts off with text so many times its size:
    /// the tile's place, by how much, and its words if it has any.
    fn cut_off(os: Os, idiom: nsh_core::platform::Idiom, text_size: f32) -> Vec<(usize, f32, String)> {
        let mut config = EngineConfig::new(Root::of::<Tiles>());
        config.environment.os = os;
        config.environment.idiom = idiom;
        config.environment.font_scale = text_size;
        config.viewport = Size::new(Points(360.0), Points(16000.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:glance").unwrap();
        app.settle();
        let uncounted = app.screen().texts().iter().filter(|text| **text == "+2").count();
        assert_eq!(uncounted, 4, "each tile with four agents counts the two it has no room for");
        if os == Os::Ios && idiom == nsh_core::platform::Idiom::Pad {
            let nodes = app.screen().layout_nodes();
            let sidecars: Vec<_> = nodes
                .iter()
                .filter(|node| node.test_id.as_deref().is_some_and(|id| id.starts_with("glance-sidecar-")))
                .collect();
            assert!(!sidecars.is_empty(), "sidecar boxes are laid out on iPad");
            for sc in sidecars {
                assert!(
                    sc.bounds.size.height.0 >= 44.0 - 0.5,
                    "iPad sidecar box {:?} must meet 44pt touch target, got {}",
                    sc.test_id,
                    sc.bounds.size.height.0
                );
            }
        }
        let base_h = if os == Os::MacOs { 272.0 } else { 288.0 };
        let nodes = app.screen().layout_nodes();
        let node = |id| nodes.iter().find(|node| node.id == id);
        let bottom = |node: &nsh_testing::LayoutNode| node.bounds.origin.y.0 + node.bounds.size.height.0;
        assert!(nodes.iter().filter(|node| node.text.is_some()).count() > cases().len() * 4, "the tiles are there");
        let mut cut = Vec::new();
        for shown in &nodes {
            let mut around = node(shown.parent);
            while let Some(over) = around {
                if over.clips && bottom(shown) > bottom(over) + 0.5 {
                    let words = shown.text.as_ref().map(|text| text.text.text.to_string()).unwrap_or_default();
                    let at = (shown.bounds.origin.y.0 / (base_h * text_size.max(1.0) + 16.0)) as usize;
                    cut.push((at, bottom(shown) - bottom(over), words.chars().take(24).collect()));
                }
                around = node(over.parent).filter(|next| next.id != over.id);
            }
        }
        cut
    }

    #[test]
    fn all_a_tile_says_is_in_sight_however_many_agents_share_it() {
        use nsh_core::platform::Idiom;
        for (os, idiom) in [(Os::MacOs, Idiom::Desktop), (Os::Ios, Idiom::Pad)] {
            for text_size in [0.9, 1.0, 1.12, 1.25, 1.5] {
                let cut = cut_off(os, idiom, text_size);
                assert!(cut.is_empty(), "on {os:?}/{idiom:?} with text {text_size}x: {cut:?}");
            }
        }
    }

    #[test]
    fn running_session_beside_working_sidecar_keeps_own_message_in_sight() {
        use nsh_core::platform::Idiom;

        const OWN_SAID: &str = "Parent session summary that must remain visible beside the sidecar.";
        const SIDE_SAID: &str = "Sidecar summary inside its own inset box.";

        #[component]
        fn AccompaniedTile() -> impl IntoElement {
            nsh_core::element::desktop::window().id("main").open(true).content(|| {
                let shown = |_: usize, spot: Spot| {
                    let mut item = tile(SessionState::Running, &[SessionState::Running]);
                    item.glimpse.said = Some(OWN_SAID.into());
                    item.sidecars[0].glimpse.said = Some(SIDE_SAID.into());
                    glanced(move || item.clone(), spot, || {}, |_| {})
                };
                let none = (SharedString::default(), SharedString::default());
                let tiles = glance(|| true, view(), || vec![0_usize], || None, shown, none);
                view().w(px(360.0)).h(px(600.0)).child(tiles)
            })
        }

        for (os, idiom) in [(Os::MacOs, Idiom::Desktop), (Os::Ios, Idiom::Pad)] {
            let mut config = EngineConfig::new(Root::of::<AccompaniedTile>());
            config.environment.os = os;
            config.environment.idiom = idiom;
            config.viewport = Size::new(Points(360.0), Points(600.0));
            let mut app = Headless::start(config).unwrap();
            app.wait_for("id:glance").unwrap();
            app.settle();
            let texts = app.screen().texts();
            assert!(
                texts.contains(&OWN_SAID),
                "{os:?}/{idiom:?}: parent session's own message disappeared beside a working sidecar; texts={texts:?}"
            );
            assert!(texts.contains(&SIDE_SAID), "{os:?}/{idiom:?}: sidecar message missing; texts={texts:?}");
        }
    }
}
