//! A small window that stays beside System Settings while something is allowed there: what to
//! click, in order, until the system says it is allowed.

use icebow_proto::{Call, Permission, PermissionStep};
use nsh_base::theme;
use nsh_core::{
    desktop::{WindowKind, WindowPosition},
    element::desktop::{displays, window},
    geometry::{Point, Points, Size as Area},
    prelude::*,
};

use crate::{
    host::Host,
    i18n::{Tr, said, tr_args},
    ui::{Icon, Size, Type, Variant, button, icon, label, note, pressable},
};

const WIDE: f32 = 320.0;
const TALL: f32 = 560.0;
const MARGIN: f32 = 16.0;

/// What is being allowed, and the step the person says they are on.
#[derive(Clone, Copy)]
pub(super) struct Guiding {
    permission: Signal<Option<SharedString>>,
    at: Signal<usize>,
}

impl Guiding {
    pub(super) fn new() -> Self {
        Self { permission: signal(None), at: signal(0) }
    }

    /// Opens the system's settings at `permission`, with the guide beside them.
    pub(super) fn start(self, host: Host, permission: &str) {
        self.at.set(0);
        self.permission.set(Some(permission.to_owned().into()));
        host.command(Call::Allow { permission: permission.to_owned() });
    }
}

/// The guide's window, open while there are steps to show.
pub(super) fn guide(host: Host, guiding: Guiding) -> impl IntoElement {
    let shown = computed(move || {
        let id = guiding.permission.get()?;
        host.permissions()?.needed.into_iter().find(|one| *one.id == *id && !one.steps.is_empty())
    });
    let beside = displays().into_iter().find(|display| display.primary).map(|display| {
        let area = display.visible_bounds;
        let left = area.origin.x.0 + area.size.width.0 - WIDE - MARGIN;
        WindowPosition::At(Point::new(Points(left), Points(area.origin.y.0 + MARGIN)))
    });
    let guide = window()
        .id("permission-guide")
        .kind(WindowKind::Panel)
        .title("Icebow".to_owned())
        .default_size(Area::new(Points(WIDE), Points(TALL)))
        .open(move || shown.get().is_some())
        .on_open_change(move |change| {
            if !change.open {
                guiding.permission.set(None);
            }
        })
        .content(move || {
            dynamic(move || {
                let one = shown.get();
                untracked(|| one.map(|one| page(host, guiding, one)))
            })
        });
    match beside {
        Some(beside) => guide.default_position(beside),
        None => guide,
    }
}

fn page(host: Host, guiding: Guiding, one: Permission) -> impl IntoElement {
    let done = one.allowed == Some(true);
    let name = one.name;
    let head = view()
        .gap_0p5()
        .child(label(said(&one.title), Type::Title))
        .child(muted(move || tr_args("settings.guide.privacy_path", &[("name", &name)])));
    let steps = one
        .steps
        .into_iter()
        .enumerate()
        .map(|(number, step)| row(guiding.at, number, step, done).into_element())
        .collect::<Vec<_>>();
    let warning = (!done).then(|| {
        view().border_l(px(3.0)).border_color(crate::ui::paint::ATTENTION).pl_2p5().child(note(said(&one.warning)))
    });
    let body = view().gap_3().p_3().child(head).child(view().gap_1().children(steps)).child(warning);
    let foot = view().flex_shrink_0().p_3().border_t(px(1.0)).border_color(crate::ui::paint::BORDER).child(if done {
        after(host, guiding, one.id).into_element()
    } else {
        waiting(host, one.id).into_element()
    });
    view()
        .flex_1()
        .min_h(px(0.0))
        .bg(crate::ui::paint::BACKGROUND)
        .child(scroll().flex_1().min_h(px(0.0)).child(body))
        .child(foot)
}

fn row(at: Signal<usize>, number: usize, step: PermissionStep, done: bool) -> impl IntoElement {
    let here = move || !done && at.get() == number;
    let passed = move || done || at.get() > number;
    let mark = view()
        .flex_shrink_0()
        .w(px(22.0))
        .h(px(22.0))
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(move || if here() { theme().primary } else { theme().muted })
        .child(dynamic(move || {
            if passed() {
                return icon(Icon::Check, 12.0).text_color(crate::ui::paint::LIVE).into_element();
            }
            untracked(|| {
                label((number + 1).to_string(), Type::Meta)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || if here() { theme().primary_foreground } else { theme().foreground })
                    .into_element()
            })
        }));
    let tip = (!step.tip.is_empty())
        .then(|| marked(&said(&step.tip), Type::Meta).text_color(crate::ui::paint::MUTED_FG).into_element());
    let words = view().flex_1().min_w(px(0.0)).gap_0p5().child(marked(&said(&step.says), Type::Step)).child(tip);
    pressable()
        .flex_row()
        .items_start()
        .gap_2p5()
        .p_2()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(move || if here() { theme().primary.opacity(0.12) } else { theme().background })
        .on_press(move || at.set(number))
        .child(mark)
        .child(words)
}

/// `words` with the names the screen shows, which stand between `**`, in bold.
fn marked(words: &str, step: Type) -> Text {
    words.split("**").enumerate().fold(label("", step), |all, (at, part)| {
        let part = text(part.to_owned());
        all.child(if at % 2 == 1 { part.font_weight(FontWeight::SEMIBOLD) } else { part })
    })
}

fn muted(words: impl IntoReactive<SharedString>) -> Text {
    label(words, Type::Meta).text_color(crate::ui::paint::MUTED_FG)
}

fn waiting(host: Host, permission: String) -> impl IntoElement {
    view().gap_2().child(muted(Tr("settings.guide.waiting"))).child(
        button(Variant::Default, Size::Sm, Tr("settings.guide.open_again")).on_press(move || {
            host.command(Call::Allow { permission: permission.clone() });
        }),
    )
}

/// What follows once `permission` is allowed: the next one that is not, or the end.
fn after(host: Host, guiding: Guiding, permission: String) -> impl IntoElement {
    let next = host.permissions().and_then(|stand| {
        stand
            .needed
            .into_iter()
            .find(|one| one.id != permission && one.askable && one.allowed != Some(true) && !one.steps.is_empty())
    });
    let go = match next {
        Some(next) => {
            let next_title = next.title;
            button(Variant::Primary, Size::Sm, move || tr_args("settings.guide.next", &[("title", &next_title)]))
                .on_press(move || guiding.start(host, &next.id))
        }
        None => button(Variant::Primary, Size::Sm, Tr("common.done")).on_press(move || guiding.permission.set(None)),
    };
    let set = view()
        .flex_row()
        .items_center()
        .gap_1()
        .text_color(crate::ui::paint::LIVE)
        .child(icon(Icon::Check, 14.0))
        .child(label(Tr("settings.guide.all_set"), Type::Step).font_weight(FontWeight::MEDIUM));
    view().flex_row().flex_wrap().items_center().justify_between().gap_2().child(set).child(go)
}
