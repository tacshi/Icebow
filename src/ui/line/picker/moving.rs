//! The panel that moves an open session to another computer (`MovePicker`): over the message box on
//! a desktop, a sheet on phones and tablets.

use crate::i18n::{Tr, tr};
use crate::ui::room;
use std::rc::Rc;

use nsh_base::{ButtonElement, PopoverEvent, dialog, popover};
use nsh_core::{ModalPresentation, SheetDetent, prelude::*};

use crate::{
    keybindings::{NavZone, focus_scope},
    ui::{
        button::{NavFocusable, Size, Variant, button, picked_tile_row},
        icons::{Icon, icon},
        layout::{BarButton, PageBar, stack, stacked},
        motion,
        settings::{
            choices::{Pick, PickStyle, SegmentedStyle, pick, segmented},
            rows::toggle,
        },
        status::{Reach, computer_glyph, muted_ring},
        text::{STRONG, Type, label},
        tokens::TILE,
    },
};

/// How tall the computers grow before they scroll.
const COMPUTERS: f32 = 264.0;
const WIDE: f32 = 344.0;

/// A computer the session could move to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveComputer {
    pub key: SharedString,
    pub name: SharedString,
    pub online: bool,
    /// What it has of what the session needs, or why it cannot take it.
    pub says: SharedString,
    pub can: bool,
    pub chosen: bool,
}

/// The agent that goes on with the session, of those the chosen computer has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveAgent {
    pub key: SharedString,
    pub all: Vec<(SharedString, SharedString)>,
    /// What it knows of the session as it goes on.
    pub says: SharedString,
}

/// Something the person can have or not: what it is, and what that means.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MoveSwitch {
    pub name: SharedString,
    pub says: SharedString,
    pub on: bool,
}

/// Whether a turn is stopped to move `now`, rather than waited for, and what that means.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MoveTiming {
    pub now: bool,
    pub says: SharedString,
}

/// A move as it is being chosen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MoveShown {
    pub computers: Vec<MoveComputer>,
    /// What comes along: none while its computer still looks.
    pub comes: Option<SharedString>,
    pub agent: Option<MoveAgent>,
    /// Whether the files git leaves out come too.
    pub left_out: Option<MoveSwitch>,
    /// What stops as it leaves.
    pub stops: Option<SharedString>,
    /// When it goes: none when it is in no turn.
    pub now: Option<MoveTiming>,
    /// Why it cannot move, or did not begin to.
    pub trouble: Option<SharedString>,
    /// What the button does.
    pub go: SharedString,
    pub can_go: bool,
}

/// What the person changes of a move, or that it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveChoice {
    Computer(SharedString),
    Agent(SharedString),
    LeftOut(bool),
    Now(bool),
    Go,
}

pub struct MovePicker<Open, Shown, Choose, Listed> {
    pub open: Open,
    pub shown: Shown,
    pub on_choose: Choose,
    /// The panel opens, or closes, by the person's hand.
    pub on_open: Listed,
}

fn muted(says: impl IntoReactive<SharedString>, size: Type) -> Text {
    label(says, size).text_color(crate::ui::paint::MUTED_FG)
}

fn computer_row(computer: ReadSignal<MoveComputer>, on_choose: impl Fn(MoveChoice) + Copy + 'static) -> ButtonElement {
    let key = computer.with_untracked(|computer| computer.key.clone());
    let chosen = move || computer.with(|computer| computer.chosen);
    let can = move || computer.with(|computer| computer.can);
    let name = move || computer.with(|computer| computer.name.clone());
    let says = move || computer.with(|computer| computer.says.clone());
    let reach = move || if computer.with(|computer| computer.online) { Reach::Here } else { Reach::Away };
    let glyph =
        view().size(px(TILE)).flex_shrink_0().items_center().justify_center().child(computer_glyph(reach, 18.0));
    let press = Rc::new(move || on_choose(MoveChoice::Computer(key.clone())));
    let by_key = Rc::clone(&press);
    picked_tile_row(glyph, name, muted(says, Type::Meta).number_of_lines(1), view(), chosen)
        .test_id("move-to-computer")
        .accessibility_label(move || Some(format!("{}, {}", name(), says()).into()))
        .disabled(move || !can())
        .disabled_style(|s| s.opacity(0.5))
        .on_press(move || press())
        .nav_focus_in_trap_when(200, 10, computer.with_untracked(|computer| computer.chosen), can, move || {
            by_key();
            true
        })
}

/// A line of the panel: what it is about, and what it says.
fn note(lead: impl IntoElement, says: impl IntoReactive<SharedString>) -> View {
    let lead = view().h(px(18.0)).flex_shrink_0().justify_center().child(lead);
    view()
        .flex_row()
        .items_start()
        .gap_2()
        .child(lead)
        .child(label(says, Type::Meta).flex_1().min_w(px(0.0)).text_pretty())
}

/// A choice of the panel: its name over what it means, and what changes it at the end.
fn choice(name: impl IntoReactive<SharedString>, says: impl IntoReactive<SharedString>, end: impl IntoElement) -> View {
    let named = view()
        .flex_1()
        .min_w(px(0.0))
        .child(label(name, Type::Step).number_of_lines(1))
        .child(muted(says, Type::Meta).number_of_lines(1));
    view().flex_row().items_center().gap_3().child(named).child(view().flex_shrink_0().child(end))
}

const ONCE_IT_ENDS: &str = "once-it-ends";
const NOW: &str = "now";

/// What can be chosen of a move. The computers scroll by themselves unless all of it does, `in_a_sheet`.
fn panel(
    shown: impl Fn() -> MoveShown + Copy + 'static,
    on_choose: impl Fn(MoveChoice) + Copy + 'static,
    in_a_sheet: bool,
) -> impl IntoElement {
    let computers = view().gap_0p5().child(each(
        move || shown().computers,
        |computer: &MoveComputer| computer.key.clone(),
        move |computer: ReadSignal<MoveComputer>, _| computer_row(computer, on_choose),
    ));
    let computers = if in_a_sheet {
        computers.into_element()
    } else {
        scroll().max_h(px(COMPUTERS)).label(Tr("app.moving.move_to")).child(computers).into_element()
    };

    let looked = computed(move || shown().comes.is_some());
    let comes = note(
        dynamic(move || {
            if looked.get() {
                view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Check, 14.0)).into_element()
            } else {
                muted_ring(13.0).into_element()
            }
        }),
        move || shown().comes.unwrap_or_else(|| tr("app.moving.looking_at_what_comes_along")),
    );
    let stops = when(
        move || shown().stops.is_some(),
        move || {
            let lead = view().text_color(crate::ui::paint::ATTENTION).child(icon(Icon::Conflict, 14.0));
            note(lead, move || shown().stops.unwrap_or_default()).test_id("move-stops")
        },
    );

    let agent = when(
        move || shown().agent.is_some(),
        move || {
            let known = move || shown().agent;
            let all = move || {
                let of = |(key, name): (SharedString, SharedString)| Pick { key, name, about: SharedString::default() };
                known().map(|agent| agent.all.into_iter().map(of).collect()).unwrap_or_default()
            };
            let picks = pick(
                PickStyle::Compact,
                || tr("app.moving.go_on_with"),
                all,
                move || known().map(|agent| agent.key).unwrap_or_default(),
                || false,
                move |key: &SharedString| on_choose(MoveChoice::Agent(key.clone())),
            );
            choice(Tr("app.moving.go_on_with"), move || known().map(|agent| agent.says).unwrap_or_default(), picks)
        },
    );
    let left_out = when(
        move || shown().left_out.is_some(),
        move || {
            let known = move || shown().left_out.unwrap_or_default();
            let brings =
                toggle(move || known().name, move || known().on, move |bring| on_choose(MoveChoice::LeftOut(bring)));
            choice(move || known().name, move || known().says, brings)
        },
    );
    let timing = when(
        move || shown().now.is_some(),
        move || {
            let known = move || shown().now.unwrap_or_default();
            let ways =
                vec![(ONCE_IT_ENDS, None, Tr("app.moving.when_this_turn_ends")), (NOW, None, Tr("app.moving.now"))];
            let chosen = move || if known().now { NOW } else { ONCE_IT_ENDS };
            let choose = move |way| on_choose(MoveChoice::Now(way == NOW));
            view()
                .gap_1p5()
                .child(segmented("app.moving.when_to_move", SegmentedStyle::Fill, ways, chosen, choose))
                .child(muted(move || known().says, Type::Meta).text_pretty())
        },
    );

    let trouble = when(
        move || shown().trouble.is_some(),
        move || {
            label(move || shown().trouble.unwrap_or_default(), Type::Meta)
                .test_id("move-trouble")
                .text_pretty()
                .text_color(crate::ui::paint::DESTRUCTIVE)
        },
    );
    let can_go = move || shown().can_go;
    let go = button(Variant::Primary, Size::Md, move || shown().go)
        .test_id("move-go")
        .w_full()
        .disabled(move || !can_go())
        .on_press(move || on_choose(MoveChoice::Go))
        .nav_focus_ring_in_trap_when(200, 90, false, can_go, move || {
            on_choose(MoveChoice::Go);
            true
        });

    let about = view().px_1p5().gap_2().child(comes).child(stops);
    let choices = view().px_1p5().gap_2p5().child(agent).child(left_out).child(timing);
    view()
        .gap_3()
        .child(computers)
        .child(about)
        .child(choices)
        .child(view().px_1p5().pb_1p5().gap_2().child(trouble).child(go))
}

impl<Open, Shown, Choose, Listed> MovePicker<Open, Shown, Choose, Listed>
where
    Open: Fn() -> bool + Copy + 'static,
    Shown: Fn() -> MoveShown + Copy + 'static,
    Choose: Fn(MoveChoice) + Copy + 'static,
    Listed: Fn(bool) + Copy + 'static,
{
    /// The panel at the chip that opens it.
    pub fn build(self, chip: ButtonElement) -> AnyElement {
        if !is_desktop() {
            let on_open = self.on_open;
            return view()
                .flex_row()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .items_center()
                .child(chip.on_press(move || on_open(true)))
                .child(self.build_sheet())
                .into_element();
        }
        let Self { open, shown, on_choose, on_open } = self;
        let list = move || {
            focus_scope(
                NavZone::Session,
                open,
                true,
                Some(Rc::new(move || {
                    on_open(false);
                    true
                })),
                move || {
                    view()
                        .test_id("move-panel")
                        .w(px(room::floating(WIDE)))
                        .p_1p5()
                        .gap_0p5()
                        .rounded(crate::ui::paint::CORNER_LG)
                        .border_1()
                        .border_color(crate::ui::paint::BORDER)
                        .bg(crate::ui::paint::CARD)
                        .shadow_lg()
                        .child(muted(Tr("app.moving.move_to"), Type::Meta).font_weight(STRONG).px_1p5().py_1())
                        .child(panel(shown, on_choose, false))
                },
            )
        };
        motion::animate_popover(
            popover()
                .open(move || Some(open()))
                .close_on_escape(true)
                .on_open_change(move |event: &PopoverEvent| {
                    if let PopoverEvent::OpenChange(is_open, _) = event {
                        on_open(*is_open);
                    }
                })
                .placement(Placement::Top)
                .align(Align::Start)
                .offset(px(8.0))
                .margin(px(room::MARGIN))
                .trigger(chip.nav_focus_scoped(NavZone::Session, 2, 15, false, move || {
                    on_open(!untracked(open));
                    true
                }))
                .child(dynamic(list)),
            Placement::Top,
            Align::Start,
        )
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .into_element()
    }

    /// The panel as a sheet, for what opens it from a menu.
    pub fn build_sheet(self) -> impl IntoElement {
        let Self { open, shown, on_choose, on_open } = self;
        when(open, move || {
            let done =
                BarButton::new("close-move", Icon::Close, "xmark", || tr("common.cancel"), move || on_open(false));
            let body = view()
                .flex_1()
                .min_h(px(0.0))
                .px_safe_area()
                .pb_safe_area()
                .child(scroll().child(view().p_4().child(panel(shown, on_choose, true))));
            let page = stacked("move", Some(PageBar::new(|| tr("app.moving.move_to")).trail([done])), || {}, body);
            dialog()
                .presentation(ModalPresentation::FormSheet)
                .detents(vec![SheetDetent::Medium, SheetDetent::Large])
                .grabber(true)
                .on_cancel(move || on_open(false))
                .child(stack(page, None::<View>))
        })
    }
}
