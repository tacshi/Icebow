//! Who is paired with whom (DESIGN.md, "The `ui` layer"). A host's devices: on the host's own
//! screen, the devices it trusts and a way to add one, which shows a pairing code. A device's
//! hosts: the computers it sees, on the Line ([`computer_chip`]). And between the two, where a
//! pairing code is typed ([`pairing`]).

mod finder;
mod qr;

use nsh_base::{ButtonElement, OtpInputCompleteEvent, PopoverEvent, input, otp_input, popover, theme};
use nsh_core::prelude::*;
use tern_link::{Invitation, Ticket};

use finder::viewfinder;
use qr::qr_code;

use super::{
    button::{Size, Variant, button, focus_ring, icon_text_button, small_icon_button},
    icons::{Icon, icon},
    motion,
    text::{Type, label},
    tokens::{self, Corner, Ink},
};
use crate::scanner::{Seen, scanner, scans};

/// One device a host trusts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paired {
    /// What its owner knows it by.
    pub key: SharedString,
    pub name: SharedString,
    /// Whether it is connected now.
    pub here: bool,
}

/// What the devices list needs from its screen.
#[derive(Clone, Copy)]
pub struct Devices<List, Code, Invite, Remove, Name, Copy> {
    /// The devices the host trusts, in the order they paired.
    pub devices: List,
    /// The pairing offered and not yet used, if there is one.
    pub code: Code,
    /// The person asked for a pairing code.
    pub on_invite: Invite,
    /// The person asked for a device to be removed.
    pub on_remove: Remove,
    /// The person gave a device a name: a device says only what it can of itself, and a phone
    /// can say no more than what kind of phone it is.
    pub on_name: Name,
    /// The person asked for the long code to be copied.
    pub on_copy: Copy,
}

/// How wide the QR code is drawn. It holds only the digits, so it has few squares, each about
/// eight points: a camera reads it from across a desk.
const CODE_ACROSS: f32 = 176.0;

/// How many digits a pairing code has.
const DIGITS: u32 = 8;

/// A row to press: a glyph on a tile and a line beside it.
fn action(glyph: Icon, says: &'static str) -> ButtonElement {
    nsh_base::button()
        .flex_row()
        .items_center()
        .gap_2p5()
        .p_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted))
        .focus_visible(focus_ring)
        .child(tile(glyph))
        .child(label(says, Type::Step).font_weight(FontWeight::SEMIBOLD))
}

fn tile(glyph: Icon) -> View {
    view()
        .size(px(30.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .text_color(|| theme().muted_foreground)
        .child(icon(glyph, 16.0))
}

impl<List, Code, Invite, Remove, Name, Copy> Devices<List, Code, Invite, Remove, Name, Copy>
where
    List: Fn() -> Vec<Paired> + std::marker::Copy + 'static,
    Code: Fn() -> Option<Invitation> + std::marker::Copy + 'static,
    Invite: Fn() + std::marker::Copy + 'static,
    Remove: Fn(&SharedString) + std::marker::Copy + 'static,
    Name: Fn(&SharedString, String) + std::marker::Copy + 'static,
    Copy: Fn(&Ticket) + std::marker::Copy + 'static,
{
    /// The devices and the way to add one, as rows: what the list in the bar holds, and what
    /// Settings shows under a name of its own.
    pub fn rows(self) -> View {
        let Self { devices, code, on_invite, on_remove, on_name, on_copy } = self;
        let device = move |device: ReadSignal<Paired>, _| {
            let key = device.with_untracked(|device| device.key.clone());
            let named_key = key.clone();
            let here = move || device.with(|device| device.here);
            let state = label(move || if here() { "Here now" } else { "Away" }, Type::Micro).style_with(move |s| {
                if here() { s.text_color(|| tokens::ink(Ink::Live)) } else { s.text_color(|| theme().muted_foreground) }
            });
            // Its name is a field that looks like the name until it is pointed at or typed
            // in: the name is its owner's to give, and Return gives it.
            let typed = signal(None::<String>);
            let name = input()
                .value(move || typed.get().unwrap_or_else(|| device.with(|device| device.name.to_string())))
                .on_change(move |text: &str| typed.set(Some(text.to_owned())))
                .on_submit(move |_: &str| {
                    if let Some(name) = typed.get_untracked() {
                        typed.set(None);
                        on_name(&named_key, name);
                    }
                    dismiss_keyboard();
                })
                .label("Device name")
                .caret_color(|| color(theme().ring))
                .h(px(22.0))
                // The same place the name's letters had as a line of text.
                .mx(px(-4.0))
                .px_1()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .rounded(|| tokens::corner(Corner::Small))
                .hover(|s| s.bg(|| theme().muted))
                .focus(|s| s.bg(|| theme().muted));
            let named = view().flex_1().min_w(px(0.0)).child(name).child(state);
            let remove = small_icon_button(Icon::Close, move || {
                SharedString::from(format!("Remove {}", device.with(|device| device.name.clone())))
            })
            .on_press(move || on_remove(&key));
            view().flex_row().items_center().gap_2p5().p_1p5().child(tile(Icon::Phone)).child(named).child(remove)
        };
        let none = when(
            move || devices().is_empty(),
            || {
                label("No other devices yet. A phone you add sees your sessions and can answer them.", Type::Step)
                    .px_1p5()
                    .pb_1p5()
                    .text_pretty()
                    .text_color(|| theme().muted_foreground)
            },
        );
        // Until a code is asked for, the way to ask. Then the code, to be given once: the
        // digits to type, the same as a QR code for a camera, and the long code to copy for a
        // computer somewhere else.
        let adding = dynamic(move || match code() {
            None => action(Icon::Plus, "Add a device\u{2026}").on_press(on_invite).into_element(),
            Some(offered) => {
                let Invitation { code, long } = offered;
                // Read one digit at a time, as they are typed.
                let spoken: Vec<String> = code.digits().chars().map(String::from).collect();
                let shown = label(SharedString::from(code.to_string()), Type::Head)
                    .self_center()
                    .text_size(px(30.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .tabular_nums()
                    .selectable(true)
                    .accessible(true)
                    .label(SharedString::from(format!("Pairing code: {}", spoken.join(" "))))
                    .test_id("pairing-digits");
                let picture = qr_code(&code.link(), CODE_ACROSS, "Pairing code, to scan")
                    .map(|picture| view().items_center().child(picture.test_id("pairing-code")));
                let ways = view()
                    .flex_row()
                    .justify_center()
                    .gap_2()
                    .child(button(Variant::Default, Size::Sm, "Copy a long code").on_press(move || on_copy(&long)))
                    .child(button(Variant::Default, Size::Sm, "New code").on_press(on_invite));
                let muted =
                    |says: &'static str| label(says, Type::Step).text_pretty().text_color(|| theme().muted_foreground);
                view()
                    .gap_2p5()
                    .p_1p5()
                    .child(muted(
                        "On the other device, type this code into Tern, or scan it. It works on this network, once, \
                         for five minutes.",
                    ))
                    .child(shown)
                    .child(picture)
                    .child(ways)
                    .child(muted("A long code pairs a computer on another network.").text_center())
                    .into_element()
            }
        });
        view()
            .gap_0p5()
            .child(none)
            .child(each(devices, |device: &Paired| device.key.clone(), device))
            .child(view().h(px(1.0)).mx_1p5().my_1().bg(|| theme().border))
            .child(adding)
    }

    /// The list, opening from a button for a screen's bar, with `more` under the way to add a
    /// device: the way to add another computer, where the screen has one. `shown` is whether it
    /// is open: the button opens it, and the screen may close it, as once a computer is added.
    pub fn build(
        self,
        shown: Signal<bool>,
        more: impl Fn() -> AnyElement + std::marker::Copy + 'static,
    ) -> impl IntoElement {
        let list = move || {
            view()
                .w(px(320.0))
                .p_1p5()
                .gap_0p5()
                .rounded(|| tokens::corner(Corner::Large))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .shadow_lg()
                .child(
                    label("Devices", Type::Meta)
                        .px_1p5()
                        .py_1p5()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(|| theme().muted_foreground),
                )
                .child(self.rows())
                .child(view().h(px(1.0)).mx_1p5().my_1().bg(|| theme().border))
                .child(view().px_1p5().child(more()))
        };
        popover()
            .open(move || Some(shown.get()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    shown.set(*open);
                }
            })
            .placement(Placement::Bottom)
            .align(Align::End)
            .offset(px(8.0))
            .margin(px(8.0))
            .trigger(small_icon_button(Icon::Phone, || "Devices".into()))
            .child(dynamic(list))
    }
}

/// What the camera said that keeps it from scanning, in words for under the field.
fn no_scan(seen: &Seen) -> Option<&'static str> {
    match seen {
        Seen::Refused => Some("Tern may not use the camera. Allow it in Settings, or type the code."),
        Seen::NoCamera => Some("This device has no camera to scan with. Type the code instead."),
        Seen::Code(_) => None,
    }
}

/// Where a pairing code goes, on a device that has no host yet or is adding one: eight cells
/// for the digits a host's own screen shows, in two groups of four, which take digits only and
/// bring up a phone's number pad, and a button that uses them, as wide as the notice they
/// stand in. The last digit typed uses them too. While a code is being `tried`, the button
/// says so and waits.
///
/// Beside the cells, a second way in, which hands `on_given` whole text: answered whether it
/// was a pairing code, which is then being tried. Where the build has a scanner, Scan puts a
/// viewfinder in the cells' place, which looks until it reads a pairing code or the person
/// gives up. Elsewhere, Paste a long code reads the clipboard, for a computer on another
/// network.
pub fn pairing(
    code: Signal<String>,
    tried: impl Fn() -> bool + std::marker::Copy + 'static,
    on_pair: impl Fn() + std::marker::Copy + 'static,
    on_given: impl Fn(&str) -> bool + std::marker::Copy + 'static,
) -> View {
    let cell = if tokens::compact() { (36.0, 48.0, 22.0) } else { (30.0, 40.0, 18.0) };
    let field = otp_input()
        .length(DIGITS)
        .groups(2u32)
        .value(move || Some(SharedString::from(code.get())))
        .on_change(move |digits: &SharedString| code.set(digits.to_string()))
        .on_complete(move |_: &OtpInputCompleteEvent| on_pair())
        .accessibility_label("Pairing code")
        .flex_row()
        .justify_center()
        .gap_4()
        .group_style(|s| s.flex_row().gap_1p5())
        .cell_style(move |s| {
            s.w(px(cell.0))
                .h(px(cell.1))
                .items_center()
                .justify_center()
                .rounded(tokens::corner(Corner::Medium))
                .border_1()
                .border_color(theme().border)
                .bg(theme().card)
                .text_size(px(cell.2))
                .font_weight(FontWeight::SEMIBOLD)
                .tabular_nums()
        })
        .cell_class("focus:border-ring")
        .caret_style(|s| s.w(px(1.5)).h(px(cell.2)).bg(theme().foreground));
    let ready = move || !tried() && code.with(|code| code.len() == DIGITS as usize);
    let says = move || SharedString::from(if tried() { "Pairing\u{2026}" } else { "Pair" });
    let pair = button(Variant::Primary, Size::Md, says).disabled(move || !ready()).on_press(on_pair);
    // Why the other way in came to nothing: the camera could not look, or what was pasted was
    // no code.
    let trouble = signal(None::<&'static str>);
    let why = when(
        move || trouble.get().is_some(),
        move || {
            label(move || SharedString::from(trouble.get().unwrap_or_default()), Type::Step)
                .text_center()
                .text_pretty()
                .text_color(|| theme().muted_foreground)
        },
    );
    if !scans() {
        let paste = button(Variant::Default, Size::Md, "Paste a long code").on_press(move || {
            trouble.set(None);
            spawn(async move {
                let pasted = clipboard_string().await;
                if !on_given(&pasted) {
                    trouble.set(Some("There is no long code to paste. Copy it on the other computer first."));
                }
            });
        });
        return view().w_full().gap_2().child(field).child(pair).child(paste).child(why);
    }
    // Looking through the camera, and whether it has read a pairing code.
    let (looking, read) = (signal(false), signal(false));
    // A code that was read and came to nothing: back to the cells, where the reason shows.
    effect(move || {
        if read.get() && !tried() {
            looking.set(false);
            read.set(false);
        }
    });
    let scan = icon_text_button(Variant::Default, Size::Md, Icon::Scan, "Scan").on_press(move || {
        dismiss_keyboard();
        trouble.set(None);
        looking.set(true);
    });
    let entry = view()
        .gap_2()
        .style_when(move || looking.get(), |s| s.hidden())
        .child(field)
        .child(view().flex_row().gap_2().child(pair.flex_1()).child(scan))
        .child(why);
    let finder = when(
        move || looking.get(),
        move || {
            let picture = scanner(move |seen| match seen {
                // One code is read many times a second, and other codes are not for Tern.
                Seen::Code(text) if !read.get_untracked() => read.set(on_given(&text)),
                Seen::Code(_) => {}
                kept => {
                    trouble.set(no_scan(&kept));
                    looking.set(false);
                }
            });
            let caption =
                move || SharedString::from(if read.get() { "Pairing\u{2026}" } else { "No code in view yet" });
            let caption = label(caption, Type::Step).style_with(move |s| {
                if read.get() {
                    s.text_color(|| tokens::ink(Ink::Live))
                } else {
                    s.text_color(|| theme().muted_foreground)
                }
            });
            let cancel = button(Variant::Default, Size::Md, "Cancel").on_press(move || looking.set(false));
            view()
                .items_center()
                .gap_3()
                .child(
                    viewfinder(move || read.get(), picture.flex_1())
                        .accessible(true)
                        .label("The camera, looking for a pairing code"),
                )
                .child(caption)
                .child(cancel)
        },
    );
    view().w_full().child(entry).child(finder)
}
