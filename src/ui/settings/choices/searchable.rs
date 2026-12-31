//! Searchable single-choice picker for Settings rows with many options (such as installed fonts):
//! virtualized rows, case-insensitive search, per-option typeface preview, popover on desktop, and
//! a form sheet on phones and tablets.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
};

use nsh_base::{ButtonElement, PopoverEvent, dialog, input, popover, theme};
use nsh_core::{ModalPresentation, SheetDetent, keymap::When, prelude::*};

use super::{PICK_LIST, PickStyle, pick_trigger, touch_hit_slop};
use crate::{
    i18n::tr,
    keybindings::{NavZone, current_focus_scope, focus_scope},
    ui::{
        button::{NavFocusable, focus_ring, small_icon_button_sized},
        icons::{Icon, icon},
        layout::{BarButton, PageBar, stack, stacked},
        motion, room,
        settings::rows::rule,
        text::{Type, label},
        tokens::grouped,
    },
};

/// One choice in [`searchable_pick`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPick {
    key: SharedString,
    name: SharedString,
    search: SharedString,
    font_family: Option<SharedString>,
}

impl SearchPick {
    pub fn new(key: impl Into<SharedString>, name: impl Into<SharedString>) -> Self {
        Self { key: key.into(), name: name.into(), search: SharedString::default(), font_family: None }
    }

    /// Additional text matched by search besides [`Self::new`]'s display name.
    pub fn search(mut self, search: impl Into<SharedString>) -> Self {
        self.search = search.into();
        self
    }

    /// CSS `font-family` prefix used to draw this option's name in its own typeface, falling back
    /// to the app's UI font for characters it lacks.
    pub fn font_family(mut self, font_family: impl Into<SharedString>) -> Self {
        self.font_family = Some(font_family.into());
        self
    }
}

type TextFn = Stored<Rc<dyn Fn() -> SharedString>>;
type BoolFn = Stored<Rc<dyn Fn() -> bool>>;
type AllFn = Stored<Rc<dyn Fn() -> Vec<SearchPick>>>;
type OnPickFn = Stored<Rc<dyn Fn(&SharedString)>>;

struct SearchPickInput {
    name: TextFn,
    search_placeholder: TextFn,
    empty_label: TextFn,
    all: AllFn,
    chosen: TextFn,
    chosen_label: TextFn,
    disabled: BoolFn,
    on_pick: OnPickFn,
}

#[allow(clippy::too_many_arguments)]
pub fn searchable_pick(
    name: impl Fn() -> SharedString + Copy + 'static,
    search_placeholder: impl Fn() -> SharedString + Copy + 'static,
    empty_label: impl Fn() -> SharedString + Copy + 'static,
    all: impl Fn() -> Vec<SearchPick> + Copy + 'static,
    chosen: impl Fn() -> SharedString + Copy + 'static,
    chosen_label: impl Fn() -> SharedString + Copy + 'static,
    disabled: impl Fn() -> bool + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> AnyElement {
    searchable_pick_inner(SearchPickInput {
        name: stored(Rc::new(name)),
        search_placeholder: stored(Rc::new(search_placeholder)),
        empty_label: stored(Rc::new(empty_label)),
        all: stored(Rc::new(all)),
        chosen: stored(Rc::new(chosen)),
        chosen_label: stored(Rc::new(chosen_label)),
        disabled: stored(Rc::new(disabled)),
        on_pick: stored(Rc::new(on_pick)),
    })
}

fn matches_query(item: &SearchPick, query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let name = item.name.to_lowercase();
    let search = item.search.to_lowercase();
    trimmed.split_whitespace().all(|term| {
        let term = term.to_lowercase();
        name.contains(&term) || (!search.is_empty() && search.contains(&term))
    })
}

fn hash_key(key: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    hasher.finish()
}

fn row_font_family(font_family: Option<&str>) -> SharedString {
    let base = theme().font_sans.clone().unwrap_or_else(|| SharedString::from("system-ui, sans-serif"));
    match font_family {
        Some(family) if !family.is_empty() => SharedString::from(format!("{family}, {base}")),
        _ => base,
    }
}

fn grouped_trigger(
    says: impl Fn() -> SharedString + Copy + 'static,
    spoken: impl Fn() -> SharedString + Copy + 'static,
    listed: Signal<bool>,
    disabled: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    nsh_base::button()
        .flex_row()
        .items_center()
        .justify_end()
        .gap_1()
        .min_h(px(32.0))
        .min_w(px(room::touch_target()))
        .max_w(px(190.0))
        .hit_slop(touch_hit_slop(32.0))
        .rounded(crate::ui::paint::CORNER_SM)
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_all()
        .duration(motion::duration_ms(motion::INSTANT))
        .ease_out()
        .active(|s| s.opacity(0.65))
        .focus_visible(focus_ring)
        .disabled(disabled)
        .disabled_style(|s| s.opacity(0.5))
        .selected(move || listed.get())
        .style_when(move || listed.get(), |s| s.text_color(crate::ui::paint::FOREGROUND))
        .accessibility_label(move || Some(spoken()))
        .child(
            label(says, Type::Body)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_color(crate::ui::paint::MUTED_FG)
                .style_when(move || listed.get(), |s| s.text_color(crate::ui::paint::FOREGROUND)),
        )
        .child(view().flex_shrink_0().child(icon(Icon::ChevronDown, 14.0)))
}

fn searchable_pick_inner(input_cfg: SearchPickInput) -> AnyElement {
    let SearchPickInput { name, search_placeholder, empty_label, all, chosen, chosen_label, disabled, on_pick } =
        input_cfg;
    let name = move || name.get()();
    let search_placeholder = move || search_placeholder.get()();
    let empty_label = move || empty_label.get()();
    let all = move || all.get()();
    let chosen = move || chosen.get()();
    let says = move || chosen_label.get()();
    let disabled = move || disabled.get()();
    let on_pick = move |key: &SharedString| on_pick.get()(key);
    let spoken = move || SharedString::from(format!("{}: {}", name(), says()));
    let listed = signal(false);
    let query = signal(String::new());
    let escaped = signal(false);

    let trigger = if grouped() {
        grouped_trigger(says, spoken, listed, disabled)
    } else {
        pick_trigger(PickStyle::Standard, says, spoken, listed, disabled)
    };

    if !is_desktop() {
        return searchable_sheet(
            trigger,
            listed,
            query,
            name,
            search_placeholder,
            empty_label,
            all,
            chosen,
            disabled,
            on_pick,
        );
    }

    searchable_popover(
        trigger,
        listed,
        query,
        escaped,
        name,
        search_placeholder,
        empty_label,
        all,
        chosen,
        disabled,
        on_pick,
    )
}

#[allow(clippy::too_many_arguments)]
fn picker_panel(
    in_sheet: bool,
    listed: Signal<bool>,
    query: Signal<String>,
    escaped: Signal<bool>,
    name: impl Fn() -> SharedString + Copy + 'static,
    search_placeholder: impl Fn() -> SharedString + Copy + 'static,
    empty_label: impl Fn() -> SharedString + Copy + 'static,
    all: impl Fn() -> Vec<SearchPick> + Copy + 'static,
    chosen: impl Fn() -> SharedString + Copy + 'static,
    disabled: impl Fn() -> bool + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> View {
    let highlighted = signal(None::<usize>);
    let composing = signal(false);
    let list_ref = element_ref();
    let scroll_ref = element_ref();
    let search_ref = element_ref();
    let visible = stored(None::<(usize, usize)>);
    let pending_reveal = stored(None::<(usize, Percentage)>);
    let scrolled = stored(false);
    let list_height = stored(0.0_f32);

    let all_items = computed(all);
    let filtered = computed(move || {
        let q = query.get();
        all_items.with(|items| items.iter().filter(|item| matches_query(item, &q)).cloned().collect::<Vec<_>>())
    });

    let reveal = move |row: usize, align: Percentage| {
        let len = filtered.with_untracked(Vec::len);
        if len == 0 || row >= len {
            return;
        }
        match visible.get() {
            Some((first, last)) => {
                if !(first..=last).contains(&row) {
                    list_ref.scroll_to_index(row as u32, align, px(0.0), false);
                }
                if row == 0 {
                    scroll_ref.scroll_to_offset(px(0.0), false);
                } else if row + 1 == len {
                    scroll_ref.scroll_to_end(false);
                }
            }
            None => {
                pending_reveal.replace(Some((row, align)));
            }
        }
    };

    let sync_to_chosen = move || {
        let len = filtered.with_untracked(Vec::len);
        let current = chosen();
        let idx = filtered.with_untracked(|items| items.iter().position(|one| one.key == current));
        scrolled.replace(false);
        highlighted.set(idx.or_else(|| (len > 0).then_some(0)));
        reveal(idx.unwrap_or(0), Percentage(if idx.is_some() { 0.5 } else { 0.0 }));
    };

    // A sheet is laid out at its full height before it settles at half of it, and a keyboard makes it
    // shorter: what was in the middle of the list is kept there, until the person scrolls.
    let keep_in_view = move |bounds: &Bounds<Points>| {
        let height = bounds.size.height.0;
        if list_height.replace(height) != height
            && !scrolled.get()
            && let Some(row) = highlighted.get_untracked()
            && row < filtered.with_untracked(Vec::len)
        {
            list_ref.scroll_to_index(row as u32, Percentage(0.5), px(0.0), false);
        }
    };

    let was_open = stored(false);
    effect(move || {
        let now = listed.get();
        if !was_open.replace(now) && now {
            untracked(|| {
                visible.replace(None);
                query.set(String::new());
                sync_to_chosen();
            });
        }
    });

    effect(move || {
        let len = filtered.with(Vec::len);
        untracked(|| {
            if len == 0 {
                highlighted.set(None);
            } else if highlighted.get_untracked().is_none_or(|idx| idx >= len) {
                let current = chosen();
                let idx = filtered.with_untracked(|items| items.iter().position(|one| one.key == current)).unwrap_or(0);
                highlighted.set(Some(idx));
            }
        });
    });

    let clear_search = move || {
        query.set(String::new());
        sync_to_chosen();
    };
    let mark_escaped = move || {
        escaped.set(true);
        set_timeout(std::time::Duration::from_millis(0), move || {
            let _ = escaped.try_set(false);
        });
    };

    let choose_at = move |index: usize| {
        if disabled() || !listed.get_untracked() {
            return;
        }
        let picked = filtered.with_untracked(|items| items.get(index).map(|one| one.key.clone()));
        if let Some(key) = picked {
            on_pick(&key);
            listed.set(false);
        }
    };

    let choose_highlighted = move || {
        if let Some(idx) = highlighted.get_untracked() {
            choose_at(idx);
        }
    };

    effect(move || {
        if !listed.get() {
            return;
        }
        untracked(|| {
            let nav = KeyOptions { when: When::Always, over_focused: true.into(), ..KeyOptions::default() };
            let steps = KeyOptions { repeat: true, ..nav };
            on_key_with("down", steps, move |_| {
                if composing.get_untracked() {
                    return;
                }
                let len = filtered.with_untracked(Vec::len);
                if len == 0 {
                    return;
                }
                let next = highlighted.get_untracked().map_or(0, |at| (at + 1) % len);
                highlighted.set(Some(next));
                reveal(next, Percentage(if next == 0 { 0.0 } else { 1.0 }));
            });
            on_key_with("up", steps, move |_| {
                if composing.get_untracked() {
                    return;
                }
                let len = filtered.with_untracked(Vec::len);
                if len == 0 {
                    return;
                }
                let next = highlighted.get_untracked().map_or(len - 1, |at| at.checked_sub(1).unwrap_or(len - 1));
                highlighted.set(Some(next));
                reveal(next, Percentage(if next + 1 == len { 1.0 } else { 0.0 }));
            });
            on_key_with("enter", nav, move |_| {
                if !composing.get_untracked() && listed.get_untracked() {
                    choose_highlighted();
                }
            });
            on_key_with("escape", nav, move |_| {
                if composing.get_untracked() || !listed.get_untracked() {
                    return;
                }
                if !query.with_untracked(String::is_empty) {
                    clear_search();
                } else {
                    listed.set(false);
                }
            });
        });
    });

    let search_text_size = if room::fingers() { Type::Title.size() } else { Type::Body.size() };
    let search_field = input()
        .element_ref(&search_ref)
        .value(move || query.get())
        .on_composition_change(move |comp: &Composition| composing.set(comp.composing))
        .on_change(move |text: &str| {
            query.set(text.to_owned());
            if text.trim().is_empty() {
                sync_to_chosen();
            } else {
                let len = filtered.with_untracked(Vec::len);
                highlighted.set((len > 0).then_some(0));
                reveal(0, Percentage(0.0));
            }
        })
        .on_submit(move |_: &str| {
            if !composing.get_untracked() {
                choose_highlighted();
            }
        })
        .on_key_press(move |key: &str| {
            if composing.get_untracked() || !listed.get_untracked() {
                return;
            }
            if key == "Escape" {
                if !query.with_untracked(String::is_empty) {
                    clear_search();
                    mark_escaped();
                } else {
                    listed.set(false);
                }
            }
        })
        .placeholder(move || search_placeholder().to_string())
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(search_placeholder)
        .return_key_type(ReturnKeyType::Search)
        .submit_behavior(SubmitBehavior::Submit)
        .auto_correct(false)
        .auto_focus(!in_sheet)
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .text_size(px(search_text_size));

    let clear_btn = when(
        move || !query.with(String::is_empty),
        move || {
            small_icon_button_sized(Icon::Close, room::control() - 6.0, || tr("app.layout_lists.stop_searching"))
                .on_press(clear_search)
                .nav_focus_in_trap(0, 20, false, move || {
                    clear_search();
                    true
                })
        },
    );

    let search_bar = view()
        .h(px(room::control()))
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .gap_1p5()
        .pl_2p5()
        .pr_0p5()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(move || theme().border.opacity(if in_sheet { 1.0 } else { 0.0 }))
        .when(in_sheet, |s| s.bg(crate::ui::paint::CARD))
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .focus_within(|s| s.bg(crate::ui::paint::CARD).border_color(crate::ui::paint::RING))
        .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Search, 15.0)))
        .child(search_field)
        .child(clear_btn);

    let row_step = if in_sheet { Type::Body } else { Type::Step };
    let est_row = if in_sheet { room::touch_target() } else { 32.0 };
    let rows = list(
        move || filtered.with(Vec::len),
        move |at| {
            let item = computed(move || filtered.with(|items| items.get(at.index()).cloned()));
            let item_name = move || item.with(|one| one.as_ref().map(|o| o.name.clone()).unwrap_or_default());
            let item_font =
                move || item.with(|one| row_font_family(one.as_ref().and_then(|o| o.font_family.as_deref())));
            let is_chosen = computed(move || item.with(|one| one.as_ref().is_some_and(|o| o.key == chosen())));
            let is_lit = computed(move || highlighted.get() == Some(at.index()));
            let spoken_item = move || SharedString::from(format!("{}: {}", name(), item_name()));
            let select_it = move || choose_at(at.index());
            let order = (at.index().min(240) as u8).saturating_add(1);
            nsh_base::button()
                .role(AccessibilityRole::Option)
                .selected(move || is_chosen.get())
                .accessibility_label(move || Some(spoken_item()))
                .on_press(select_it)
                .nav_focus_in_trap(order, 10, is_chosen.get_untracked(), move || {
                    select_it();
                    true
                })
                .w_full()
                .when(in_sheet, |b| b.min_h(px(room::touch_target())))
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .py_1p5()
                .rounded(crate::ui::paint::CORNER_SM)
                .transition_all()
                .duration(motion::duration_ms(motion::INSTANT))
                .ease_out()
                .hover(|s| s.bg(crate::ui::paint::MUTED))
                .active(|s| s.bg(crate::ui::paint::BORDER))
                .focus_visible(focus_ring)
                .style_when(move || is_chosen.get() && !is_lit.get(), |s| s.bg(|| theme().accent.opacity(0.6)))
                .style_when(move || is_lit.get(), |s| s.bg(crate::ui::paint::SELECTION))
                .child(
                    label(item_name, row_step)
                        .font_family(item_font)
                        .font_weight(FontWeight::MEDIUM)
                        .number_of_lines(1)
                        .flex_1()
                        .min_w(px(0.0)),
                )
                .child(
                    view()
                        .size(px(16.0))
                        .flex_shrink_0()
                        .text_color(crate::ui::paint::LIVE)
                        .style_when(move || !is_chosen.get(), |s| s.opacity(0.0))
                        .child(icon(Icon::Check, 16.0)),
                )
        },
    )
    .keys(move || filtered.with(|items| items.iter().map(|i| hash_key(&i.key)).collect::<Vec<u64>>()))
    .estimated_item_size(px(est_row))
    .row_gap(px(2.0))
    .viewport(ListViewport::Parent)
    .viewability(Viewability { item_visible_threshold: Some(Percentage(0.995)), ..Viewability::default() })
    .on_viewable_items_change(move |v: &ViewableItems| {
        visible.replace(v.viewable);
        if let Some((first, last)) = v.viewable
            && let Some((row, align)) = pending_reveal.replace(None)
        {
            let len = filtered.with_untracked(Vec::len);
            if row < len && !(first..=last).contains(&row) {
                list_ref.scroll_to_index(row as u32, align, px(0.0), false);
            }
        }
    })
    .element_ref(&list_ref);

    let is_empty = computed(move || filtered.with(Vec::is_empty));
    let empty_note = when(
        move || is_empty.get(),
        move || {
            view()
                .px_2p5()
                .py_3()
                .child(label(empty_label, Type::Step).text_pretty().text_color(crate::ui::paint::MUTED_FG))
        },
    );

    let scroller = scroll()
        .role(AccessibilityRole::Listbox)
        .label(name)
        .keyboard_taps(KeyboardTaps::Handled)
        .when(in_sheet, |s| {
            s.flex_1()
                .min_h(px(0.0))
                .keyboard_dismiss_mode(KeyboardDismissMode::OnDrag)
                .on_layout(keep_in_view)
                .on_scroll_drag_start(move |_: &Point<Points>| {
                    scrolled.replace(true);
                })
        })
        .when(!in_sheet, |s| s.max_h(px(PICK_LIST - 56.0)))
        .style_when(move || is_empty.get(), |s| s.hidden())
        .element_ref(&scroll_ref)
        .child(rows);

    view()
        .when(in_sheet, |v| v.flex_1().min_h(px(0.0)).gap_2())
        .when(!in_sheet, |v| v.gap_1())
        .child(search_bar)
        .child((!in_sheet).then(rule))
        .child(empty_note)
        .child(scroller)
}

#[allow(clippy::too_many_arguments)]
fn searchable_popover(
    trigger: ButtonElement,
    listed: Signal<bool>,
    query: Signal<String>,
    escaped: Signal<bool>,
    name: impl Fn() -> SharedString + Copy + 'static,
    search_placeholder: impl Fn() -> SharedString + Copy + 'static,
    empty_label: impl Fn() -> SharedString + Copy + 'static,
    all: impl Fn() -> Vec<SearchPick> + Copy + 'static,
    chosen: impl Fn() -> SharedString + Copy + 'static,
    disabled: impl Fn() -> bool + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> AnyElement {
    let trigger_w = signal(0.0_f32);
    let zone = current_focus_scope().map_or(NavZone::Session, |scope| scope.zone);
    let trigger = trigger
        .on_layout(move |bounds: &Bounds<Points>| {
            let w = bounds.size.width.0;
            if (trigger_w.get_untracked() - w).abs() > 0.5 {
                trigger_w.set(w);
            }
        })
        .nav_focus_in_scope_when(
            2,
            100,
            false,
            move || !disabled(),
            move || {
                listed.update(|now| *now = !*now && !disabled());
                true
            },
        );
    let panel = move || {
        focus_scope(
            zone,
            move || listed.get(),
            true,
            Some(Rc::new(move || {
                if !query.with_untracked(String::is_empty) {
                    query.set(String::new());
                } else {
                    listed.set(false);
                }
                true
            })),
            move || {
                view()
                    .style_with(move |s| s.w(px(room::floating(280.0).max(trigger_w.get()))))
                    .max_h(px(PICK_LIST))
                    .p_1p5()
                    .rounded(crate::ui::paint::CORNER_LG)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::POPOVER)
                    .text_color(crate::ui::paint::POPOVER_FG)
                    .shadow_lg()
                    .child(picker_panel(
                        false,
                        listed,
                        query,
                        escaped,
                        name,
                        search_placeholder,
                        empty_label,
                        all,
                        chosen,
                        disabled,
                        on_pick,
                    ))
            },
        )
    };
    let pop = popover()
        .open(move || Some(listed.get()))
        .close_on_escape(move || query.with(String::is_empty) && !escaped.get())
        .on_open_change(move |event: &PopoverEvent| {
            if let PopoverEvent::OpenChange(open, _) = event {
                listed.set(*open && !disabled());
            }
        })
        .on_cancel(move || {
            if escaped.get_untracked() {
                escaped.set(false);
            } else if !query.with_untracked(String::is_empty) {
                query.set(String::new());
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(px(6.0))
        .margin(px(room::MARGIN))
        .trigger(trigger)
        .child(dynamic(panel));
    motion::animate_popover(pop, Placement::Bottom, Align::End).into_element()
}

#[allow(clippy::too_many_arguments)]
fn searchable_sheet(
    trigger: ButtonElement,
    listed: Signal<bool>,
    query: Signal<String>,
    name: impl Fn() -> SharedString + Copy + 'static,
    search_placeholder: impl Fn() -> SharedString + Copy + 'static,
    empty_label: impl Fn() -> SharedString + Copy + 'static,
    all: impl Fn() -> Vec<SearchPick> + Copy + 'static,
    chosen: impl Fn() -> SharedString + Copy + 'static,
    disabled: impl Fn() -> bool + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> AnyElement {
    let close = move || {
        listed.set(false);
        query.set(String::new());
    };
    let sheet_view = move || {
        let done = BarButton::new("done-choosing", Icon::Check, "checkmark", || tr("common.done"), close);
        let keyboard = || keyboard_height().0 > 0.0;
        let inner = picker_panel(
            true,
            listed,
            query,
            signal(false),
            name,
            search_placeholder,
            empty_label,
            all,
            chosen,
            disabled,
            on_pick,
        );
        let body = view().flex_1().min_h(px(0.0)).pb_keyboard().child(
            view()
                .flex_1()
                .min_h(px(0.0))
                .px_safe_area()
                .pb_safe_area()
                .style_when(keyboard, |s| s.pb(px(0.0)))
                .child(view().flex_1().min_h(px(0.0)).p_4().child(inner)),
        );
        let page = stacked("searchable-pick", Some(PageBar::new(name).trail([done])), || {}, body);
        dialog()
            .presentation(ModalPresentation::FormSheet)
            .detents(vec![SheetDetent::Medium, SheetDetent::Large])
            .grabber(true)
            .on_cancel(close)
            .child(stack(page, None::<View>))
    };
    view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .child(trigger.on_press(move || {
            if !disabled() {
                listed.set(true);
            }
        }))
        .child(when(move || listed.get(), sheet_view))
        .into_element()
}
