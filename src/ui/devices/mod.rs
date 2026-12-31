mod finder;
mod qr;
mod screen;
mod secrets;

use crate::ui::room;
use std::rc::Rc;

use crate::i18n::l;
use crate::i18n::{Tr, tr, tr_args};
use icebow_link::{Invitation, Ticket};
use nsh_base::{ButtonElement, OtpInputCompleteEvent, input, otp_input, theme};
use nsh_core::prelude::*;

use finder::viewfinder;
pub(crate) use qr::qr_code;
pub use screen::{
    RemoteKey, ScreenAction, ScreenInputMode, device_picture, live_text_field, screen_picture,
    screen_picture_with_scroll, secret_field, secret_field_with_focus,
};
pub(crate) use secrets::Secrets;
use secrets::shows_secret;

use super::{
    button::{NavFocusable, Size, Variant, button, focus_ring, icon_text_button, small_icon_button},
    icons::{Icon, icon},
    motion,
    text::{STRONG, Type, label},
};
use crate::scanner::{Seen, scanner, scans};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paired {
    pub key: SharedString,
    pub name: SharedString,
    pub here: bool,
}

#[derive(Clone, Copy)]
pub struct Devices<List, Code, Invite, Remove, Name, Copy> {
    pub devices: List,
    pub code: Code,
    pub on_invite: Invite,
    pub on_remove: Remove,
    pub on_name: Name,
    pub on_copy: Copy,
}

const CODE_ACROSS: f32 = 176.0;

const DIGITS: u32 = 8;

fn action(glyph: Icon, says: impl IntoReactive<SharedString>) -> ButtonElement {
    nsh_base::button()
        .flex_row()
        .items_center()
        .gap_2p5()
        .p_1p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .child(tile(glyph))
        .child(label(says, Type::Step).font_weight(STRONG))
}

fn tile(glyph: Icon) -> View {
    view()
        .size(px(30.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::MUTED)
        .text_color(crate::ui::paint::MUTED_FG)
        .child(icon(glyph, 16.0))
}

type RemoveDeviceFn = Stored<Rc<dyn Fn(&SharedString)>>;
type RenameDeviceFn = Stored<Rc<dyn Fn(&SharedString, String)>>;
type CopyTicketFn = Stored<Rc<dyn Fn(&Ticket)>>;

struct DevicesInner {
    devices: Stored<Rc<dyn Fn() -> Vec<Paired>>>,
    code: Stored<Rc<dyn Fn() -> Option<Invitation>>>,
    on_invite: Stored<Rc<dyn Fn()>>,
    on_remove: RemoveDeviceFn,
    on_name: RenameDeviceFn,
    on_copy: CopyTicketFn,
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
    pub fn rows(self) -> View {
        let Self { devices, code, on_invite, on_remove, on_name, on_copy } = self;
        build_devices_rows(DevicesInner {
            devices: stored(Rc::new(devices)),
            code: stored(Rc::new(code)),
            on_invite: stored(Rc::new(on_invite)),
            on_remove: stored(Rc::new(on_remove)),
            on_name: stored(Rc::new(on_name)),
            on_copy: stored(Rc::new(on_copy)),
        })
    }
}

fn build_devices_rows(inner: DevicesInner) -> View {
    let DevicesInner { devices, code, on_invite, on_remove, on_name, on_copy } = inner;
    let devices = move || devices.get()();
    let code = move || code.get()();
    let on_invite = move || on_invite.get()();
    let on_remove = move |key: &SharedString| on_remove.get()(key);
    let on_name = move |key: &SharedString, name| on_name.get()(key, name);
    let on_copy = move |ticket: &Ticket| on_copy.get()(ticket);
    let device = move |device: ReadSignal<Paired>, _| {
        let key = device.with_untracked(|device| device.key.clone());
        let named_key = key.clone();
        let here = move || device.with(|device| device.here);
        let state =
            label(move || if here() { tr("app.ui_devices.here_now") } else { tr("app.ui_devices.away") }, Type::Micro)
                .style_with(move |s| {
                    if here() { s.text_color(crate::ui::paint::LIVE) } else { s.text_color(crate::ui::paint::MUTED_FG) }
                });
        let typed = signal(None::<String>);
        let blur_key = named_key.clone();
        let input_ref = element_ref();
        let cancel_ref = input_ref;
        let name = input()
            .element_ref(&input_ref)
            .auto_correct(false)
            .value(move || typed.get().unwrap_or_else(|| device.with(|device| device.name.to_string())))
            .on_change(move |text: &str| typed.set(Some(text.to_owned())))
            .on_submit(move |_: &str| {
                if let Some(name) = typed.get_untracked() {
                    typed.set(None);
                    let trimmed = name.trim();
                    if !trimmed.is_empty() {
                        on_name(&named_key, trimmed.to_owned());
                    }
                }
                dismiss_keyboard();
            })
            .on_blur(move || {
                if let Some(name) = typed.get_untracked() {
                    typed.set(None);
                    let trimmed = name.trim();
                    let current = device.with_untracked(|d| d.name.to_string());
                    if !trimmed.is_empty() && trimmed != current {
                        on_name(&blur_key, trimmed.to_owned());
                    }
                }
            })
            .on_key_down(move |ev: &KeyEvent| {
                if matches!(ev.key.as_str(), "Escape" | "Esc") {
                    typed.set(None);
                    cancel_ref.blur();
                }
            })
            .label(Tr("app.ui_devices.device_name"))
            .caret_color(|| color(theme().ring))
            .h(px(if is_desktop() { 22.0 } else { room::touch_target() }))
            .mx(px(-4.0))
            .px_1()
            .text_size(px(if is_desktop() { 13.0 } else { 16.0 }))
            .font_weight(STRONG)
            .rounded(crate::ui::paint::CORNER_SM)
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .focus(|s| s.bg(crate::ui::paint::MUTED));
        let named = view().flex_1().min_w(px(0.0)).child(name).child(state);
        let key_nav = key.clone();
        let remove = small_icon_button(Icon::Close, move || {
            tr_args("app.ui_devices.remove_name", &[("name", &device.with(|device| device.name.clone()))])
        })
        .on_press(move || on_remove(&key))
        .nav_focus_in_scope(2, 15, false, move || {
            on_remove(&key_nav);
            true
        });
        view().flex_row().items_center().gap_2p5().p_1p5().child(tile(Icon::Phone)).child(named).child(remove)
    };
    let none = when(
        move || devices().is_empty(),
        || {
            label(Tr("app.ui_devices.no_other_devices_yet"), Type::Step)
                .px_1p5()
                .pb_1p5()
                .text_pretty()
                .text_color(crate::ui::paint::MUTED_FG)
        },
    );
    let adding = dynamic(move || match code() {
        None => action(Icon::Plus, Tr("app.ui_devices.add_a_device"))
            .on_press(on_invite)
            .nav_focus_in_scope(2, 20, false, move || {
                on_invite();
                true
            })
            .into_element(),
        Some(offered) => {
            shows_secret();
            let Invitation { code, long } = offered;
            let long_nav = long.clone();
            let spoken: Vec<String> = code.digits().chars().map(String::from).collect();
            let shown = label(SharedString::from(code.to_string()), Type::Head)
                .self_center()
                .text_size(px(30.0))
                .font_weight(STRONG)
                .tabular_nums()
                .selectable(true)
                .accessible(true)
                .label(tr_args("app.ui_devices.pairing_code_code", &[("code", &spoken.join(" "))]))
                .test_id("pairing-digits");
            let picture = qr_code(&code.link(), CODE_ACROSS, Tr("app.ui_devices.pairing_code_to_scan"))
                .map(|picture| view().items_center().child(picture.test_id("pairing-code")));
            let ways = view()
                .flex_row()
                .justify_center()
                .gap_2()
                .child(
                    button(Variant::Default, Size::Sm, Tr("app.ui_devices.copy_a_long_code"))
                        .on_press(move || on_copy(&long))
                        .nav_focus_in_scope(2, 21, false, move || {
                            on_copy(&long_nav);
                            true
                        }),
                )
                .child(
                    button(Variant::Default, Size::Sm, Tr("app.ui_devices.new_code"))
                        .on_press(on_invite)
                        .nav_focus_in_scope(2, 22, false, move || {
                            on_invite();
                            true
                        }),
                );
            let muted = |says: Tr| label(says, Type::Step).text_pretty().text_color(crate::ui::paint::MUTED_FG);
            view()
                .gap_2p5()
                .p_1p5()
                .child(muted(Tr("app.devices.type_this_code")))
                .child(shown)
                .child(picture)
                .child(ways)
                .child(muted(Tr("app.ui_devices.a_long_code_pairs_a_computer_on_another")).text_center())
                .into_element()
        }
    });
    view()
        .gap_0p5()
        .child(none)
        .child(each(devices, |device: &Paired| device.key.clone(), device))
        .child(view().h(px(1.0)).mx_1p5().my_1().bg(crate::ui::paint::BORDER))
        .child(adding)
}

fn no_scan(seen: &Seen) -> Option<SharedString> {
    match seen {
        Seen::Refused => Some(tr("app.ui_devices.icebow_may_not_use_the_camera_allow_it_i")),
        Seen::NoCamera => Some(tr("app.ui_devices.this_device_has_no_camera_to_scan_with_t")),
        Seen::Code(_) => None,
    }
}

pub fn pairing(
    code: Signal<String>,
    tried: impl Fn() -> bool + std::marker::Copy + 'static,
    on_pair: impl Fn() + std::marker::Copy + 'static,
    on_given: impl Fn(&str) -> bool + std::marker::Copy + 'static,
) -> View {
    // Eight boxes and their gaps (288 points) fit a phone's narrowest card, about 295 inside.
    let cell = if room::fingers() { (30.0, 44.0, 22.0) } else { (30.0, 40.0, 18.0) };
    let field = otp_input()
        .length(DIGITS)
        .groups(2u32)
        .value(move || Some(SharedString::from(code.get())))
        .on_change(move |digits: &SharedString| code.set(digits.to_string()))
        .on_complete(move |_: &OtpInputCompleteEvent| on_pair())
        .accessibility_label(l("app.devices.pairing_code"))
        .flex_row()
        .justify_center()
        .gap_3()
        .group_style(|s| s.flex_row().gap_1p5())
        .cell_style(move |s| {
            s.w(px(cell.0))
                .h(px(cell.1))
                .items_center()
                .justify_center()
                .rounded(crate::ui::paint::CORNER_MD)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(crate::ui::paint::CARD)
                .text_size(px(cell.2))
                .font_weight(STRONG)
                .tabular_nums()
        })
        .cell_class("focus:border-ring")
        .caret_style(move |s| s.w(px(1.5)).h(px(cell.2)).bg(crate::ui::paint::FOREGROUND));
    let ready = move || !tried() && code.with(|code| code.len() == DIGITS as usize);
    let says = move || tr(if tried() { "app.devices.pairing" } else { "app.ui_devices.pair" });
    let pair = button(Variant::Primary, Size::Md, says)
        .disabled(move || !ready())
        .on_press(on_pair)
        .nav_focus_in_scope_when(2, 30, false, ready, move || {
            on_pair();
            true
        });
    let trouble = signal(None::<SharedString>);
    let why = when(
        move || trouble.get().is_some(),
        move || {
            label(move || trouble.get().unwrap_or_default(), Type::Step)
                .text_center()
                .text_pretty()
                .text_color(crate::ui::paint::MUTED_FG)
        },
    );
    if !scans() {
        let do_paste = move || {
            if tried() {
                return;
            }
            trouble.set(None);
            spawn(async move {
                let pasted = clipboard_text().await;
                if !tried() && !on_given(&pasted) {
                    trouble.set(Some(tr("app.ui_devices.there_is_no_long_code_to_paste_copy_it_o")));
                }
            });
        };
        let paste = button(Variant::Default, Size::Md, Tr("app.ui_devices.paste_a_long_code"))
            .disabled(tried)
            .on_press(do_paste)
            .nav_focus_in_scope_when(
                2,
                31,
                false,
                move || !tried(),
                move || {
                    do_paste();
                    true
                },
            );
        // A long code is for a computer elsewhere, and a page works with the one it came from.
        let paste = (!icebow_ground::IN_BROWSER).then_some(paste);
        return view().w_full().gap_2().child(field).child(pair).child(paste).child(why);
    }
    let (looking, read) = (signal(false), signal(false));
    effect(move || {
        if read.get() && !tried() {
            looking.set(false);
            read.set(false);
        }
    });
    let scan = icon_text_button(Variant::Default, Size::Md, Icon::Scan, tr("app.ui_devices.scan"))
        .on_press(move || {
            dismiss_keyboard();
            trouble.set(None);
            looking.set(true);
        })
        .nav_focus_in_scope_when(
            2,
            31,
            false,
            move || !looking.get(),
            move || {
                dismiss_keyboard();
                trouble.set(None);
                looking.set(true);
                true
            },
        );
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
                Seen::Code(text) if !read.get_untracked() => read.set(on_given(&text)),
                Seen::Code(_) => {}
                kept => {
                    trouble.set(no_scan(&kept));
                    looking.set(false);
                }
            });
            let caption =
                move || tr(if read.get() { "app.devices.pairing" } else { "app.ui_devices.no_code_in_view_yet" });
            let caption = label(caption, Type::Step).style_with(move |s| {
                if read.get() { s.text_color(crate::ui::paint::LIVE) } else { s.text_color(crate::ui::paint::MUTED_FG) }
            });
            let cancel = button(Variant::Default, Size::Md, Tr("common.cancel"))
                .on_press(move || looking.set(false))
                .nav_focus_in_scope(2, 32, false, move || {
                    looking.set(false);
                    true
                });
            view()
                .items_center()
                .gap_3()
                .child(
                    viewfinder(move || read.get(), picture.flex_1())
                        .accessible(true)
                        .label(Tr("app.ui_devices.the_camera_looking_for_a_pairing_code")),
                )
                .child(caption)
                .child(cancel)
        },
    );
    view().w_full().child(entry).child(finder)
}
