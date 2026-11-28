//! Who is paired with whom (DESIGN.md, "The `ui` layer"). A host's devices: on the host's own
//! screen, the devices it trusts and a way to add one. A device's hosts: the computers it
//! sees, on the Line ([`computer_chip`]). And between the two, where a pairing code goes.

mod finder;
mod hosts;
mod qr;

pub use hosts::{Computer, computer_chip, computer_mark};

use nsh_base::{ButtonElement, input, popover, theme};
use nsh_core::prelude::*;

use finder::viewfinder;
use qr::qr_code;

use super::{
    button::{Size, Variant, button, focus_ring, icon_text_button, small_icon_button},
    icons::{Icon, icon},
    motion,
    text::{Type, label},
    tokens::{self, Corner, Ink},
};
use crate::scanner::{Seen, scanner};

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
    /// A pairing code that was made and is still to be given, if one was.
    pub code: Code,
    /// The person asked for a pairing code.
    pub on_invite: Invite,
    /// The person asked for a device to be removed.
    pub on_remove: Remove,
    /// The person gave a device a name: a device says only what it can of itself, and a phone
    /// can say no more than what kind of phone it is.
    pub on_name: Name,
    /// The person asked for the code to be copied.
    pub on_copy: Copy,
}

/// How wide a pairing code is drawn: as wide as the list lets it be, so that each square is
/// three or four points, which a camera reads from a screen at arm's length.
const CODE_ACROSS: f32 = 256.0;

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
    Code: Fn() -> Option<SharedString> + std::marker::Copy + 'static,
    Invite: Fn() + std::marker::Copy + 'static,
    Remove: Fn(&SharedString) + std::marker::Copy + 'static,
    Name: Fn(&SharedString, String) + std::marker::Copy + 'static,
    Copy: Fn(SharedString) + std::marker::Copy + 'static,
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
                label("No other devices yet. A phone you add sees your Works and can answer them.", Type::Step)
                    .px_1p5()
                    .pb_1p5()
                    .text_pretty()
                    .text_color(|| theme().muted_foreground)
            },
        );
        // Until a code is asked for, the way to ask. Then the code, to be given once.
        let adding = dynamic(move || match code() {
            None => action(Icon::Plus, "Add a device\u{2026}").on_press(on_invite).into_element(),
            Some(code) => {
                let copied = code.clone();
                // The code is a link: a phone's camera that reads it opens Mayfly there.
                // Its text is long and not for reading, so it is only copied.
                let picture = qr_code(&code, CODE_ACROSS, "Pairing code, to scan")
                    .map(|picture| view().items_center().child(picture.test_id("pairing-code")));
                view()
                    .gap_2p5()
                    .p_1p5()
                    .child(
                        label(
                            "Point the other device\u{2019}s camera at this, or copy the code and paste it into \
                             Mayfly there. It works once, for five minutes.",
                            Type::Step,
                        )
                        .text_pretty()
                        .text_color(|| theme().muted_foreground),
                    )
                    .child(picture)
                    .child(
                        button(Variant::Default, Size::Sm, "Copy the code")
                            .self_center()
                            .on_press(move || on_copy(copied.clone())),
                    )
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

    /// The list, opening from a button for a screen's bar.
    pub fn build(self) -> impl IntoElement {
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
        };
        popover()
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
        Seen::Refused => Some("Mayfly may not use the camera. Allow it in Settings, or paste the code."),
        Seen::NoCamera => Some("This device has no camera to scan with. Paste the code instead."),
        Seen::Code(_) => None,
    }
}

/// Where a pairing code goes, on a device that has no host yet: a field for the code a host's
/// own screen showed, and a button that uses it, as wide as the notice they stand in. While a code is being `tried`, typed here or
/// read by the device's camera, the button says so and waits.
///
/// Given `on_scan`, a Scan button stands beside the field. It puts a viewfinder in the field's
/// place, which looks until it reads a pairing code or the person gives up: `on_scan` hears
/// each text the camera reads, and answers whether it was a pairing code, which is then being
/// tried.
pub fn pairing(
    code: Signal<String>,
    tried: impl Fn() -> bool + std::marker::Copy + 'static,
    on_pair: impl Fn() + std::marker::Copy + 'static,
    on_scan: Option<impl Fn(&str) -> bool + std::marker::Copy + 'static>,
) -> View {
    let field = input()
        .value(move || code.get())
        .on_change(move |text: &str| code.set(text.to_owned()))
        .on_submit(move |_: &str| on_pair())
        // A code is not prose: a keyboard must leave it as it is typed.
        .auto_capitalize(AutoCapitalize::None)
        .auto_correct(false)
        .placeholder("Pairing code")
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label("Pairing code")
        .flex_1()
        .min_w(px(0.0))
        .h(px(tokens::control()))
        .px_3()
        // 16pt on a phone, so the system does not zoom the field.
        .text_size(px(if tokens::compact() { 16.0 } else { 14.0 }))
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card);
    let ready = move || !tried() && !code.with(|code| code.trim().is_empty());
    let says = move || SharedString::from(if tried() { "Pairing\u{2026}" } else { "Pair" });
    let pair = button(Variant::Primary, Size::Md, says).disabled(move || !ready()).on_press(on_pair);
    let Some(on_scan) = on_scan else {
        return view().w_full().gap_2().child(field).child(pair);
    };
    // Looking through the camera, whether it has read a pairing code, and why it cannot look.
    let (looking, read, trouble) = (signal(false), signal(false), signal(None::<&'static str>));
    // A code that was read and came to nothing: back to the field, where the reason shows.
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
        .child(view().flex_row().items_center().gap_2().child(field).child(scan))
        .child(pair)
        .child(when(
            move || trouble.get().is_some(),
            move || {
                label(move || SharedString::from(trouble.get().unwrap_or_default()), Type::Step)
                    .text_center()
                    .text_pretty()
                    .text_color(|| theme().muted_foreground)
            },
        ));
    let finder = when(
        move || looking.get(),
        move || {
            let picture = scanner(move |seen| match seen {
                // One code is read many times a second, and other codes are not for Mayfly.
                Seen::Code(text) if !read.get_untracked() => read.set(on_scan(&text)),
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
