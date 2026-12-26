use crate::i18n::l;
use crate::i18n::{tr, tr_args, tr_args_string, tr_string};
use crate::ui::room;
use std::rc::Rc;

use nsh_base::{ButtonElement, MenuButtonItem, PopoverEvent, popover, theme};
use nsh_core::{LayoutAnimation, LayoutCurve, LayoutTransition, keymap::When, platform::Os, prelude::*};

use super::LineField;
use crate::{
    keybindings::{NavZone, focus_scope},
    ui::{
        button::{LINE_BUTTON, NavFocusable, corner_icon_button, focus_ring, icon_button, system_menu},
        icons::{Icon, icon},
        motion,
        status::muted_ring,
        text::{STRONG, Type, label},
    },
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shown {
    File,
    Video,
    Folder,
    Session,
    Picture(SharedString),
    Uploading,
    Pending,
}

impl Shown {
    fn glyph(&self, name: &str) -> Icon {
        match self {
            Shown::Picture(_) | Shown::File | Shown::Uploading | Shown::Pending => Icon::of_file(name),
            Shown::Video => match Icon::of_file(name) {
                Icon::File => Icon::Video,
                glyph => glyph,
            },
            Shown::Folder => Icon::Folder,
            Shown::Session => Icon::At,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Along {
    pub key: SharedString,
    pub name: SharedString,
    pub under: SharedString,
    pub shown: Shown,
}

impl Along {
    /// A file going along with what is said, or sent with it: under its name, its kind, as its
    /// ending names it, and its size, when known.
    pub fn file(key: SharedString, name: SharedString, bytes: Option<u64>, shown: Shown) -> Along {
        let ending = std::path::Path::new(name.as_str()).extension();
        let kind =
            ending.map_or_else(|| tr_string("app.line_along.file"), |ending| ending.to_string_lossy().to_uppercase());
        let under = match bytes {
            Some(bytes) => format!("{kind} \u{00b7} {}", file_size(bytes)),
            None => kind,
        };
        Along { key, name, under: under.into(), shown }
    }

    /// A folder going along with what is said, or sent with it.
    pub fn folder(key: SharedString, name: SharedString) -> Along {
        Along { key, name, under: tr("app.line_along.folder"), shown: Shown::Folder }
    }

    /// A file picked directly on a remote host computer (staged without upload).
    pub fn remote_file(key: SharedString, name: SharedString, bytes: Option<u64>, host: &str, shown: Shown) -> Along {
        let mut card = Self::file(key, name, bytes, shown);
        if !host.is_empty() {
            card.under = format!("{} \u{00b7} {host}", card.under).into();
        }
        card
    }

    /// A folder picked directly on a remote host computer.
    pub fn remote_folder(key: SharedString, name: SharedString, host: &str) -> Along {
        let under = if host.is_empty() {
            tr_string("app.line_along.folder")
        } else {
            tr_args_string("app.line_along.folder_host", &[("host", &host)])
        };
        Along { key, name, under: under.into(), shown: Shown::Folder }
    }

    /// A file or folder currently uploading to a remote host.
    pub fn uploading(key: SharedString, name: SharedString) -> Along {
        Along { key, name, under: tr("app.line_along.uploading"), shown: Shown::Uploading }
    }

    /// A pending attachment placeholder awaiting metadata from the host.
    pub fn pending(key: SharedString, name: Option<SharedString>) -> Along {
        Along { key, name: name.unwrap_or_default(), under: tr("app.line_along.loading"), shown: Shown::Pending }
    }

    /// What a screen reader says of it: going along with what is said, or `sent` with it.
    fn says(&self, sent: bool) -> SharedString {
        match (&self.shown, sent) {
            (Shown::Uploading, _) => tr_args("app.line_along.uploading_name", &[("name", &self.name)]),
            (Shown::Pending, _) if self.name.is_empty() => tr("app.line_along.loading_attachment"),
            (Shown::Pending, _) => tr_args("app.line_along.loading_name", &[("name", &self.name)]),
            (Shown::Session, _) => tr_args("app.line_along.pointed_at_name", &[("name", &self.name)]),
            (_, false) => tr_args("app.line_along.attached_name", &[("name", &self.name)]),
            (_, true) => tr_args("app.line_along.sent_name", &[("name", &self.name)]),
        }
    }
}

/// How much `bytes` hold, as a file's size is said: `12.3 MB`.
pub fn file_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return if bytes == 1 { "1 byte".to_owned() } else { format!("{bytes} bytes") };
    }
    let (mut amount, mut unit) = (bytes as f64 / 1000.0, 0);
    while amount >= 1000.0 && unit + 1 < UNITS.len() {
        amount /= 1000.0;
        unit += 1;
    }
    if amount >= 100.0 { format!("{amount:.0} {}", UNITS[unit]) } else { format!("{amount:.1} {}", UNITS[unit]) }
}

fn side() -> f32 {
    if room::fingers() { 64.0 } else { 56.0 }
}

fn card(thing: ReadSignal<Along>) -> View {
    let name = move || thing.with(|thing| thing.name.clone());
    let under = move || thing.with(|thing| thing.under.clone());
    let well_state =
        computed(move || thing.with(|thing| (matches!(thing.shown, Shown::Uploading), thing.shown.glyph(&thing.name))));
    let is_skeleton =
        computed(move || thing.with(|thing| matches!(thing.shown, Shown::Pending) && thing.name.is_empty()));
    let well = view()
        .size(px(32.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::CARD)
        .text_color(crate::ui::paint::MUTED_FG)
        .child(dynamic(move || {
            let (uploading, glyph) = well_state.get();
            if uploading {
                untracked(|| muted_ring(15.0).into_element())
            } else {
                untracked(|| icon(glyph, 16.0).into_element())
            }
        }));
    let meta = dynamic(move || {
        if is_skeleton.get() {
            untracked(|| {
                let top = view().w(px(108.0)).h(px(10.0)).rounded_full().bg(|| theme().muted_foreground.opacity(0.22));
                let bottom = view().w(px(64.0)).h(px(8.0)).rounded_full().bg(|| theme().muted_foreground.opacity(0.16));
                let bars = view().flex_shrink(1.0).min_w(px(0.0)).gap_1p5().child(top).child(bottom);
                if motion::is_reduced() {
                    bars.into_element()
                } else {
                    let pulse = motion();
                    let _ = pulse.play(motion::glows());
                    bars.bind_motion(&pulse).into_element()
                }
            })
        } else {
            untracked(|| {
                view()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1))
                    .child(label(under, Type::Meta).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG))
                    .into_element()
            })
        }
    });
    view()
        .h(px(side()))
        .max_w(px(240.0))
        .flex_row()
        .items_center()
        .gap_2p5()
        .pl_3()
        .rounded(crate::ui::paint::CORNER_MD)
        .bg(crate::ui::paint::MUTED)
        .child(well)
        .child(meta)
}

fn thumbnail(src: SharedString, failed: Signal<bool>) -> View {
    view()
        .size(px(side()))
        .rounded(crate::ui::paint::CORNER_MD)
        .overflow_hidden()
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::MUTED)
        .child(
            image(src)
                .size_full()
                .object_fit(nsh_core::ResizeMode::Cover)
                .fade_duration(motion::INSTANT)
                .on_error(move |_: &str| failed.set(true)),
        )
}

/// How far beyond itself the button that takes something off is pressed on a touch screen: outwards
/// from its corner, as the middle of the picture under it opens that picture.
fn take_off_reach() -> EdgeInsets {
    let (out, inward) = if is_desktop() { (0.0, 0.0) } else { (10.0, 2.0) };
    EdgeInsets { top: px(out), right: px(out), bottom: px(inward), left: px(inward) }
}

pub fn along_row(
    all: impl Fn() -> Vec<Along> + Copy + 'static,
    on_remove: impl Fn(&SharedString) + Copy + 'static,
    on_look: impl Fn(&SharedString) + Copy + 'static,
) -> impl IntoElement {
    let take_off = move |key: &SharedString| {
        if !motion::is_reduced() {
            let glides = LayoutTransition::new(LayoutCurve::EaseInEaseOut, motion::BASE);
            animate_layout(LayoutAnimation { create: None, update: Some(glides), delete: None });
        }
        on_remove(key);
    };
    let tile = move |thing: ReadSignal<Along>, _| {
        let key = thing.with_untracked(|thing| thing.key.clone());
        let name = move || thing.with(|thing| thing.name.clone());
        let failed = signal(false);
        let looked = key.clone();
        let face = dynamic(move || match thing.with(|thing| thing.shown.clone()) {
            Shown::Picture(src) if !failed.get() => {
                let looked = looked.clone();
                let looked_nav = looked.clone();
                nsh_base::button()
                    .rounded(crate::ui::paint::CORNER_MD)
                    .focus_visible(focus_ring)
                    .accessibility_label(move || Some(tr_args("app.line_along.look_at_name", &[("name", &name())])))
                    .on_press(move || on_look(&looked))
                    .nav_focus_scoped(NavZone::Session, 1, 55, false, move || {
                        on_look(&looked_nav);
                        true
                    })
                    .child(thumbnail(src, failed))
                    .into_element()
            }
            _ => card(thing).pr_7().into_element(),
        });
        let key_nav = key.clone();
        let off =
            corner_icon_button(Icon::Close, move || tr_args("app.line_along.take_off_name", &[("name", &name())]))
                .absolute()
                .top_1()
                .right_1()
                .hit_slop(take_off_reach())
                .on_press(move || take_off(&key))
                .nav_focus_scoped(NavZone::Session, 1, 56, false, move || {
                    take_off(&key_nav);
                    true
                });
        let arrives = motion().entering(motion::along_arrives());
        view()
            .relative()
            .bind_motion(&arrives)
            .accessible(true)
            .label(move || thing.with(|thing| thing.says(false)))
            .child(face)
            .child(off)
    };
    when(
        move || !all().is_empty(),
        move || view().flex_row().flex_wrap().gap_2().child(each(all, |thing: &Along| thing.key.clone(), tile)),
    )
}

pub fn went_along(all: impl Fn() -> Vec<Along> + Copy + 'static) -> impl IntoElement {
    let tile = |thing: ReadSignal<Along>, _| {
        card(thing).pr_3().accessible(true).label(move || thing.with(|thing| thing.says(true)))
    };
    when(
        move || !all().is_empty(),
        move || {
            view().flex_row().flex_wrap().justify_end().gap_2().child(each(
                all,
                |thing: &Along| thing.key.clone(),
                tile,
            ))
        },
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Adding {
    Photos,
    /// Files or folders picked directly on the target remote computer (`name`).
    Computer(SharedString),
    /// Local files on this device, explicitly labeled (e.g. `"On this iPhone"`) alongside `Computer`.
    DeviceFiles(SharedString),
    Files,
    Folder,
}

/// Label for picking local files on this device when shown beside a remote host's file picker.
pub fn this_device_label() -> SharedString {
    match (os(), idiom()) {
        (Os::Ios, nsh_core::platform::Idiom::Phone) => tr("app.line_along.on_this_iphone"),
        (Os::Ios, nsh_core::platform::Idiom::Pad) => tr("app.line_along.on_this_ipad"),
        (Os::Android, _) => tr("app.line_along.on_this_device"),
        (Os::MacOs, _) => tr("app.line_along.on_this_mac"),
        _ => tr("app.line_along.on_this_computer"),
    }
}

impl Adding {
    fn id(&self) -> &'static str {
        match self {
            Adding::Photos => "attach:photos",
            Adding::Computer(_) => "attach:computer",
            Adding::DeviceFiles(_) | Adding::Files => "attach:files",
            Adding::Folder => "attach:folder",
        }
    }

    fn glyph(&self) -> Icon {
        match self {
            Adding::Photos => Icon::Photo,
            Adding::Computer(_) => Icon::Computer,
            Adding::DeviceFiles(_) | Adding::Files => Icon::File,
            Adding::Folder => Icon::Folder,
        }
    }

    fn name(&self) -> SharedString {
        match self {
            Adding::Photos => tr("app.line_along.photos_and_videos"),
            Adding::Computer(host) if !host.is_empty() => tr_args("app.line_along.from_host", &[("host", &host)]),
            Adding::Computer(_) => tr("app.line_along.from_computer"),
            Adding::DeviceFiles(label) => label.clone(),
            Adding::Files => tr("app.line_along.files"),
            Adding::Folder => tr("app.line_along.folder"),
        }
    }

    fn says(&self) -> SharedString {
        match self {
            Adding::Photos => tr("app.line_along.attach_photos_and_videos"),
            Adding::Computer(host) if !host.is_empty() => {
                tr_args("app.line_along.attach_files_from_host", &[("host", &host)])
            }
            Adding::Computer(_) => tr("app.line_along.attach_files_from_computer"),
            Adding::DeviceFiles(_) | Adding::Files => tr("app.line_along.attach_files"),
            Adding::Folder => tr("app.line_along.attach_a_folder"),
        }
    }

    fn keys(&self) -> Option<String> {
        (matches!(self, Adding::Files | Adding::DeviceFiles(_)) && is_desktop()).then(|| key_label("mod+u"))
    }

    fn symbol(&self) -> &'static str {
        match self {
            Adding::Photos => "photo.on.rectangle",
            Adding::Computer(_) => "desktopcomputer",
            Adding::DeviceFiles(_) | Adding::Files => "doc",
            Adding::Folder => "folder",
        }
    }
}

/// The ways to add as the system's menu shows them, each named by its stable id.
pub(super) fn add_items(ways: &[Adding]) -> Vec<MenuButtonItem> {
    ways.iter()
        .map(|way| {
            MenuButtonItem::new(way.id(), way.name().to_string()).icon(way.symbol()).svg(way.glyph().bar_symbol())
        })
        .collect()
}

pub(super) fn added(ways: &[Adding], id: &str) -> Option<Adding> {
    ways.iter().find(|way| way.id() == id).cloned()
}

fn plus(name: SharedString) -> ButtonElement {
    let plus = icon_button(Icon::Plus, l("app.line_along.attach")).accessibility_label(name);
    if room::fingers() { plus } else { plus.size(px(LINE_BUTTON)) }
}

pub fn add_menu(
    ways: impl Fn() -> Vec<Adding> + 'static,
    on_add: impl Fn(Adding) + Copy + 'static,
) -> impl IntoElement {
    let ways = computed(ways);
    let listed = signal(false);
    let way = move |way: ReadSignal<Adding>, idx: ReadSignal<usize>| {
        let way = way.get_untracked();
        let row_num = idx.get_untracked().min(u8::MAX as usize) as u8;
        let way_press = way.clone();
        let pick = move || {
            listed.set(false);
            on_add(way_press.clone());
        };
        let pick_nav = pick.clone();
        nsh_base::button()
            .flex_row()
            .items_center()
            .gap_2p5()
            .px_2()
            .h(px(room::control()))
            .rounded(crate::ui::paint::CORNER_SM)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .focus_visible(focus_ring)
            .accessibility_label(way.says())
            .on_press(pick)
            .nav_focus_scoped(NavZone::Session, row_num, 0, row_num == 0, move || {
                pick_nav();
                true
            })
            .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(way.glyph(), 16.0)))
            .child(label(way.name(), Type::Step).flex_1().number_of_lines(1))
            .child(way.keys().map(|keys| label(keys, Type::Micro).text_color(crate::ui::paint::MUTED_FG)))
    };
    let list = move || {
        focus_scope(
            NavZone::Session,
            move || listed.get(),
            true,
            Some(Rc::new(move || {
                listed.set(false);
                true
            })),
            move || {
                view()
                    .w(px(room::floating(232.0)))
                    .p_1p5()
                    .gap_0p5()
                    .rounded(crate::ui::paint::CORNER_LG)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::CARD)
                    .shadow_lg()
                    .child(each(move || ways.get(), |way: &Adding| way.id(), way))
            },
        )
    };
    dynamic(move || match ways.get().as_slice() {
        [only] => {
            let only = only.clone();
            let only_nav = only.clone();
            untracked(|| {
                plus(only.says())
                    .on_press(move || on_add(only.clone()))
                    .nav_focus_scoped(crate::keybindings::NavZone::Session, 1, 100, false, move || {
                        on_add(only_nav.clone());
                        true
                    })
                    .into_element()
            })
        }
        _ if matches!(os(), Os::Ios | Os::Android) => untracked(|| {
            let items = move || ways.with(|ways| add_items(ways));
            let add = move |id: &str| ways.with_untracked(|ways| added(ways, id)).into_iter().for_each(on_add);
            system_menu(|| tr("app.line_along.attach"), items, add, plus(tr("app.line_along.attach"))).into_element()
        }),
        _ => untracked(|| {
            motion::animate_popover(
                popover()
                    .open(move || Some(listed.get()))
                    .on_open_change(move |event: &PopoverEvent| {
                        if let PopoverEvent::OpenChange(open, _) = event {
                            listed.set(*open);
                        }
                    })
                    .placement(Placement::Top)
                    .align(Align::Start)
                    .offset(px(8.0))
                    .margin(px(room::MARGIN))
                    .trigger(plus(tr("app.line_along.attach")).selected(move || listed.get()).nav_focus_scoped(
                        crate::keybindings::NavZone::Session,
                        1,
                        100,
                        false,
                        move || {
                            listed.update(|now| *now = !*now);
                            true
                        },
                    ))
                    .child(dynamic(list)),
                Placement::Top,
                Align::Start,
            )
            .into_element()
        }),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub key: SharedString,
    pub glyph: Icon,
    pub title: SharedString,
    pub under: SharedString,
}

const NAMED: f32 = 220.0;
const OFFER_LIST_MAX_H: f32 = 240.0;

/// Which offer of a list the keys choose: the one `at`, `by` stepping it, while `field` has the
/// keyboard.
pub struct Choosing<At, By> {
    pub at: At,
    pub by: By,
    pub field: LineField,
}

pub fn offer_list<At, By>(
    does: impl Fn() -> SharedString + Copy + 'static,
    offers: impl Fn() -> Vec<Offer> + Copy + 'static,
    choosing: Choosing<At, By>,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> impl IntoElement
where
    At: Fn() -> usize + Copy + 'static,
    By: Fn(isize) + Copy + 'static,
{
    let Choosing { at: chosen, by, field } = choosing;
    // Gathered once per change of what they follow (the `@` asked, the sessions), however many
    // places below read them: gathering ranks every session of every computer.
    let gathered = computed(offers);
    let offers = move || gathered.get();
    let row = move |offer: ReadSignal<Offer>, at: ReadSignal<usize>| {
        let key = offer.with_untracked(|offer| offer.key.clone());
        let key_nav = key.clone();
        nsh_base::button()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .py_1p5()
            .rounded(crate::ui::paint::CORNER_SM)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .style_when(move || at.get() == chosen(), |s| s.bg(crate::ui::paint::SELECTION))
            .focus_visible(focus_ring)
            .accessibility_label(move || {
                Some(SharedString::from(format!("{} {}", does(), offer.with(|offer| offer.title.clone()))))
            })
            .on_press(move || on_pick(&key))
            .nav_focus_scoped(NavZone::Session, 1, 75, false, move || {
                on_pick(&key_nav);
                true
            })
            .child(
                view()
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
                    .child(icon(offer.with_untracked(|offer| offer.glyph), 14.0)),
            )
            .child(
                label(move || offer.with(|offer| offer.title.clone()), Type::Step)
                    .font_weight(STRONG)
                    .number_of_lines(1)
                    .flex_shrink_0()
                    .max_w(px(NAMED)),
            )
            .child(when(
                move || offer.with(|offer| !offer.under.is_empty()),
                move || {
                    label(move || offer.with(|offer| offer.under.clone()), Type::Micro)
                        .number_of_lines(1)
                        .flex_1()
                        .min_w(px(0.0))
                        .text_color(crate::ui::paint::MUTED_FG)
                },
            ))
    };
    when(
        move || gathered.with(|offers| !offers.is_empty()),
        move || {
            field.offers_shown();
            let takes = KeyOptions { when: When::Always, over_focused: true.into(), ..KeyOptions::default() };
            let steps = KeyOptions { repeat: true, ..takes };
            field.bind_while_focused(move || {
                on_key_with("up", steps, move |_| by(-1));
                on_key_with("down", steps, move |_| by(1));
                let accept = move || {
                    if let Some(offer) = offers().get(chosen()).or(offers().first()) {
                        on_pick(&offer.key);
                    }
                };
                on_key_with("tab", takes, move |_| accept());
                if os() == Os::Ios {
                    on_key_with("enter", takes, move |_| accept());
                }
            });
            // A tap on an offer picks it with the keyboard up: by default a tap in a scroll view
            // only puts the keyboard away, and the row under it never hears it.
            let list = scroll()
                .max_h(px(OFFER_LIST_MAX_H))
                .keyboard_taps(KeyboardTaps::Always)
                .label(does)
                .child(view().gap_0p5().child(each(offers, |offer: &Offer| offer.key.clone(), row)));
            if super::afloat() {
                super::afloat_surface(view().p_1().rounded(crate::ui::paint::CORNER_LG).child(list))
            } else {
                view().pb_1p5().border_b_1().border_color(crate::ui::paint::BORDER).child(list)
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_video_card_shows_its_video_glyph_kind_and_size() {
        let clip = Along::file("file 1".into(), "IMG_0349.MOV".into(), Some(18_400_000), Shown::Video);
        assert_eq!(clip.under, "MOV \u{00b7} 18.4 MB");
        assert_eq!(clip.shown.glyph(&clip.name), Icon::of_file("IMG_0349.MOV"));
        assert_eq!(Shown::Video.glyph("untitled"), Icon::Video);
        assert_eq!(clip.says(false), "Attached: IMG_0349.MOV");
        assert_eq!(clip.says(true), "Sent: IMG_0349.MOV");
    }
}
