//! Scoped open-session folder picker (`SessionContextPicker`): locks the session's primary
//! (`position = 0`) and worktree-backed folders while letting the person add or remove extra
//! in-place context repositories on the session's host at any time.

use crate::i18n::{Tr, tr, tr_args, tr_args_string};
use std::rc::Rc;

use nsh_base::{ButtonElement, PopoverEvent, dialog, popover, theme};
use nsh_core::{ModalPresentation, SheetDetent, prelude::*};

use crate::{
    keybindings::{NavZone, focus_scope},
    ui::{
        button::{NavFocusable, TILE, focus_ring, glyph_tile, hint_on, tile_row},
        icons::{Icon, icon, icon_of},
        layout::{BarButton, PageBar, keyed_search, stack, stacked},
        motion,
        settings::projects::{FolderBrowser, Listing},
        status::project_mark,
        text::{STRONG, Type, label, path_line},
        tokens::{self, Corner, Ink},
    },
};

const SECTIONS: f32 = 420.0;

/// A folder offered inside an open session's context picker: primary and worktree-backed folders
/// stay locked, while extra host folders can be added or removed in-place at any time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPlace {
    pub key: SharedString,
    pub name: SharedString,
    pub path: SharedString,
    pub chosen: bool,
    pub locked: bool,
}

/// Scoped folder picker for an open session: locks the session's primary/worktree folders and lets
/// the person add or remove extra in-place context repositories on the session's host.
pub struct SessionContextPicker<Places, Working, Browsed, Toggle, Add, Said, Open, Take> {
    pub places: Places,
    pub working: Working,
    pub browsed: Browsed,
    pub on_toggle: Toggle,
    pub on_add: Add,
    pub browser: FolderBrowser<Said, Open, Take>,
    pub listed: Signal<bool>,
}

fn matches_session_place(place: &SessionPlace, query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let name = place.name.to_lowercase();
    let path = place.path.to_lowercase();
    trimmed.split_whitespace().all(|term| {
        let term = term.to_lowercase();
        name.contains(&term) || path.contains(&term)
    })
}

fn muted(says: impl IntoReactive<SharedString>, kind: Type) -> Text {
    label(says, kind).text_color(|| theme().muted_foreground)
}

fn rule() -> View {
    view().h(px(1.0)).mx_1p5().my_1().bg(|| theme().border)
}

/// Selected folder pill inside `SessionContextPicker`: locked primary/worktree folders show a
/// lock icon without a close button, while extra context folders can be removed with one press.
fn session_selected_pill(
    item: ReadSignal<SessionPlace>,
    on_toggle: impl Fn(&SharedString, bool) + Copy + 'static,
) -> AnyElement {
    let key = item.with_untracked(|p| p.key.clone());
    let key_nav = key.clone();
    let name = move || item.with(|p| p.name.clone());
    let locked = item.with_untracked(|p| p.locked);
    let desktop = is_desktop();
    if locked {
        let spoken = move || tr_args("app.line_session_picker.name_primary_folder_locked", &[("name", &name())]);
        let mut pill = view()
            .flex_row()
            .items_center()
            .gap_1p5()
            .rounded(|| tokens::corner(Corner::Small))
            .bg(|| theme().muted)
            .text_color(|| theme().foreground)
            .accessible(true)
            .label(spoken)
            .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::Lock, 10.0)))
            .child(label(name, Type::Micro).font_weight(STRONG).number_of_lines(1).max_w(px(140.0)));
        if desktop {
            pill = pill.h(px(24.0)).px_2();
        } else {
            pill = pill.min_h(px(32.0)).px_2p5();
        }
        return pill.into_element();
    }
    let remove_label = move || tr_args("app.line_session_picker.remove_name", &[("name", &name())]);
    let scale = motion::press_scale(false);
    let mut pill = nsh_base::button()
        .flex_row()
        .items_center()
        .gap_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().border))
        .active(move |s| s.scale(scale))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(remove_label()))
        .on_press(move || on_toggle(&key, false))
        .nav_focus_in_trap(1, 5, false, move || {
            on_toggle(&key_nav, false);
            true
        })
        .child(view().size(px(6.0)).flex_shrink_0().rounded_full().bg(|| tokens::ink(Ink::Live)))
        .child(label(name, Type::Micro).font_weight(STRONG).number_of_lines(1).max_w(px(140.0)))
        .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::Close, 11.0)));
    if desktop {
        pill = pill.h(px(24.0)).pl_2().pr_1p5().child(hint_on(remove_label, Placement::Top));
    } else {
        pill = pill.min_h(px(32.0)).pl_2p5().pr_2();
    }
    pill.into_element()
}

/// A folder row inside `SessionContextPicker`: locked rows show a lock indicator and stay fixed,
/// while unlocked rows toggle in-place without closing the picker.
fn session_entry_row(
    item: ReadSignal<SessionPlace>,
    focused: impl Fn() -> bool + Copy + 'static,
    on_toggle: impl Fn(&SharedString, bool) + Copy + 'static,
) -> View {
    let (key, place_name) = item.with_untracked(|p| (p.key.clone(), p.name.clone()));
    let name = move || item.with(|p| p.name.clone());
    let ticked = move || item.with(|p| p.chosen);
    let locked = move || item.with(|p| p.locked);
    let mark = project_mark(&place_name, TILE);
    let path = path_line(move || item.with(|p| p.path.clone()));
    let reach = element_ref();
    effect(move || {
        if focused() {
            reach.reveal(RevealOptions::default().vertical(ScrollAlignment::Nearest));
        }
    });

    let toggle_key = key.clone();
    let toggle_key_remote = key.clone();
    let desktop = is_desktop();
    let glyph_size = if desktop { 15.0 } else { 18.0 };
    let spoken = move || {
        let n = name();
        Some(SharedString::from(if locked() {
            tr_args_string("app.line_session_picker.name_primary_folder_locked", &[("name", &n)])
        } else if ticked() {
            tr_args_string("app.line_session_picker.remove_n_from_session", &[("n", &n)])
        } else {
            tr_args_string("app.line_session_picker.add_n_to_session", &[("n", &n)])
        }))
    };
    let trailing = view()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(24.0))
        .text_color(move || {
            if locked() {
                theme().muted_foreground.opacity(0.75)
            } else if ticked() {
                tokens::ink(Ink::Live)
            } else {
                theme().muted_foreground.opacity(0.65)
            }
        })
        .child(icon_of(
            move || {
                if locked() {
                    Icon::Lock
                } else if ticked() {
                    Icon::Check
                } else {
                    Icon::Plus
                }
            },
            if locked() { 13.0 } else { glyph_size },
        ));
    let mut row = nsh_base::button()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap_2p5()
        .p_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .style_when(move || !focused() && ticked(), |s| s.bg(|| theme().muted.opacity(0.55)))
        .style_when(focused, |s| s.bg(|| tokens::ink(Ink::Selection)))
        .hover(move |s| s.bg(move || if locked() { theme().muted.opacity(0.55) } else { theme().muted }))
        .focus_visible(focus_ring)
        .selected(ticked)
        .disabled(locked)
        .accessibility_label(spoken)
        .on_press(move || {
            if !item.with_untracked(|p| p.locked) {
                let next = !item.with_untracked(|p| p.chosen);
                on_toggle(&toggle_key, next);
            }
        })
        .nav_focus_scoped(NavZone::Session, 2, 0, item.with_untracked(|p| p.chosen), move || {
            if item.with_untracked(|p| p.locked) {
                return false;
            }
            let next = !item.with_untracked(|p| p.chosen);
            on_toggle(&toggle_key_remote, next);
            true
        })
        .child(mark)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1))
                .child(path),
        )
        .child(trailing);
    if !desktop {
        row = row.min_h(px(tokens::touch_target()));
    } else {
        row = row.child(when(locked, move || {
            hint_on(|| tr("app.line_session_picker.primary_session_folder"), Placement::Top)
        }));
    }
    view().element_ref(&reach).flex_row().items_center().child(row)
}

impl<Places, Working, Browsed, Toggle, Add, Said, Open, Take>
    SessionContextPicker<Places, Working, Browsed, Toggle, Add, Said, Open, Take>
where
    Places: Fn() -> Vec<SessionPlace> + Copy + 'static,
    Working: Fn() -> bool + Copy + 'static,
    Browsed: Fn() -> bool + Copy + 'static,
    Toggle: Fn(&SharedString, bool) + Copy + 'static,
    Add: Fn() + Copy + 'static,
    Said: Fn() -> Option<Listing> + Copy + 'static,
    Open: Fn(Option<SharedString>) + Copy + 'static,
    Take: Fn(SharedString) + Copy + 'static,
{
    fn build_inner(self, trigger: Option<ButtonElement>) -> AnyElement {
        let Self { places, working, browsed, on_toggle, on_add, browser, listed } = self;
        let browsing = signal(false);
        let query = signal(String::new());
        let highlighted = signal(0usize);
        let navigated = signal(false);
        let escaped = signal(false);

        let chosen_places = computed(move || places().into_iter().filter(|p| p.chosen).collect::<Vec<_>>());
        let filtered = computed(move || {
            let list = places();
            query.with(|q| list.into_iter().filter(|p| matches_session_place(p, q)).collect::<Vec<_>>())
        });
        let total_len = move || filtered.with(Vec::len);
        let clear_search = move || {
            query.set(String::new());
            highlighted.set(0);
            navigated.set(false);
        };
        let reset = move || {
            browsing.set(false);
            clear_search();
        };
        let close = move || {
            listed.set(false);
            reset();
        };
        let searching = move || !query.with(String::is_empty);
        let show_highlight = move || searching() || navigated.get();
        let toggle = move |key: &SharedString, include: bool| {
            on_toggle(key, include);
            let at = filtered.with_untracked(|list| list.iter().position(|p| p.key == *key));
            if let Some(at) = at {
                highlighted.set(at);
            }
        };
        let add = move || {
            if browsed() {
                (browser.on_open)(None);
                browsing.set(true);
            } else {
                on_add();
            }
        };
        let on_key = move |key: &str| match key {
            "ArrowDown" | "ArrowUp" => {
                let len = total_len();
                if len == 0 {
                    return;
                }
                let at = highlighted.get_untracked();
                let to = match (show_highlight(), key) {
                    (false, _) => 0,
                    (true, "ArrowDown") => (at + 1).min(len - 1),
                    (true, _) => at.saturating_sub(1),
                };
                highlighted.set(to);
                navigated.set(true);
            }
            "Enter" if show_highlight() => {
                let at = highlighted.get_untracked();
                let picked = filtered.with_untracked(|list| list.get(at).cloned());
                if let Some(place) = picked
                    && !place.locked
                {
                    toggle(&place.key, !place.chosen);
                }
            }
            "Escape" if searching() => {
                clear_search();
                escaped.set(true);
            }
            _ => {}
        };

        let folders_view = move || {
            let has_any = move || !places().is_empty();
            let active_count = move || chosen_places.with(Vec::len);
            let header = is_desktop().then(move || {
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_1p5()
                    .py_1()
                    .child(muted(tr("app.line_session_picker.session_folders"), Type::Meta).font_weight(STRONG))
                    .child(when(
                        move || active_count() > 1,
                        move || muted(move || SharedString::from(format!("{} active", active_count())), Type::Micro),
                    ))
            });
            let search_bar = when(has_any, move || {
                let typed = move || query.get();
                let on_type = move |text: String| {
                    query.set(text);
                    highlighted.set(0);
                    escaped.set(false);
                };
                view().mx_1().mb_1().child(keyed_search(
                    element_ref(),
                    Tr("app.line_picker.search_folders"),
                    typed,
                    on_type,
                    clear_search,
                    on_key,
                    is_desktop(),
                ))
            });
            let show_selected_strip = move || {
                let q = query.get();
                let filtering = !q.trim().is_empty();
                chosen_places.with(|list| {
                    list.len() > 1 || (filtering && list.iter().any(|place| !matches_session_place(place, &q)))
                })
            };
            let selected_strip = when(show_selected_strip, move || {
                view()
                    .gap_1()
                    .child(
                        view()
                            .test_id("session-where-selected")
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .px_1()
                            .pt_0p5()
                            .child(each(
                                move || chosen_places.get(),
                                |place: &SessionPlace| format!("{}:{}", place.key, place.locked),
                                move |item: ReadSignal<SessionPlace>, _| session_selected_pill(item, toggle),
                            )),
                    )
                    .child(rule())
            });
            let entries = each(
                move || filtered.get(),
                |place: &SessionPlace| place.key.clone(),
                move |item: ReadSignal<SessionPlace>, at: ReadSignal<usize>| {
                    session_entry_row(item, move || show_highlight() && highlighted.get() == at.get(), toggle)
                },
            );
            let empty = when(
                move || total_len() == 0,
                move || {
                    let says = move || {
                        if searching() {
                            tr("app.line_picker.no_matching_folders")
                        } else {
                            tr("app.line_picker.no_projects_yet")
                        }
                    };
                    muted(says, Type::Step).px_1p5().py_1p5().text_pretty()
                },
            );
            let turn_note = when(working, move || {
                muted(tr("app.line_session_picker.search_and_permissions_update_now_agent"), Type::Micro)
                    .px_1p5()
                    .py_1()
                    .text_pretty()
            });
            let adding = view().child(rule()).child(
                tile_row(glyph_tile(Icon::Plus), tr("app.line_picker.add_a_folder"), view(), view())
                    .on_press(add)
                    .nav_focus_in_trap(200, 10, false, move || {
                        add();
                        true
                    }),
            );
            view()
                .gap_0p5()
                .child(header)
                .child(search_bar)
                .child(selected_strip)
                .child(
                    scroll()
                        .max_h(px(SECTIONS))
                        .label(Tr("app.line_session_picker.session_folders"))
                        .child(view().gap_0p5().child(empty).child(entries)),
                )
                .child(turn_note)
                .child(adding)
        };

        let shown = move || {
            dynamic(move || {
                if browsing.get() {
                    browser.build(move || browsing.set(false)).into_element()
                } else {
                    folders_view().into_element()
                }
            })
        };

        if !is_desktop() || trigger.is_none() {
            let title = move || {
                if browsing.get() {
                    tr("app.line_picker.add_a_folder_2")
                } else {
                    tr("app.line_session_picker.session_folders")
                }
            };
            let sheet_view = move || {
                let done =
                    BarButton::new("done-session-folders", Icon::Check, "checkmark", || tr("common.done"), close);
                let keyboard = || keyboard_height().0 > 0.0;
                let body = view().flex_1().min_h(px(0.0)).pb_keyboard().child(
                    view()
                        .flex_1()
                        .min_h(px(0.0))
                        .px_safe_area()
                        .pb_safe_area()
                        .style_when(keyboard, |s| s.pb(px(0.0)))
                        .child(view().p_4().child(shown())),
                );
                let page = stacked("session-where", Some(PageBar::new(title).trail([done])), || {}, body);
                dialog()
                    .presentation(ModalPresentation::FormSheet)
                    .detents(vec![SheetDetent::Medium, SheetDetent::Large])
                    .grabber(true)
                    .on_cancel(close)
                    .child(stack(page, None::<View>))
            };
            return view()
                .child(trigger.map(|btn| btn.on_press(move || listed.set(true))))
                .child(when(move || listed.get(), sheet_view))
                .into_element();
        }

        let button = trigger.expect("checked above");
        let list = move || {
            focus_scope(
                NavZone::Session,
                move || listed.get(),
                true,
                Some(Rc::new(move || {
                    if browsing.get_untracked() {
                        browsing.set(false);
                    } else {
                        listed.set(false);
                        reset();
                    }
                    true
                })),
                move || {
                    let shown = shown();
                    view()
                        .w(px(tokens::floating(320.0)))
                        .p_1p5()
                        .gap_0p5()
                        .rounded(|| tokens::corner(Corner::Large))
                        .border_1()
                        .border_color(|| theme().border)
                        .bg(|| theme().card)
                        .shadow_lg()
                        .child(shown)
                },
            )
        };
        super::motion::animate_popover(
            popover()
                .open(move || Some(listed.get()))
                .close_on_escape(move || !searching() && !escaped.get())
                .on_open_change(move |event: &PopoverEvent| match event {
                    PopoverEvent::OpenChange(open, _) => {
                        listed.set(*open);
                        if !*open {
                            reset();
                        }
                    }
                    PopoverEvent::Cancel => {
                        if searching() {
                            clear_search();
                        }
                        escaped.set(false);
                    }
                    _ => {}
                })
                .placement(Placement::Top)
                .align(Align::Start)
                .offset(px(8.0))
                .margin(px(tokens::MARGIN))
                .trigger(button.nav_focus_scoped(crate::keybindings::NavZone::Session, 2, 20, false, move || {
                    let next = !listed.get_untracked();
                    listed.set(next);
                    if !next {
                        reset();
                    }
                    true
                }))
                .child(dynamic(list)),
            Placement::Top,
            Align::Start,
        )
        .into_element()
    }

    pub fn build(self, button: ButtonElement) -> AnyElement {
        self.build_inner(Some(button))
    }

    pub fn build_sheet(self) -> AnyElement {
        self.build_inner(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[component]
    fn SessionContextBench() -> impl IntoElement {
        let listed = signal(false);
        let working = signal(true);
        let extra_attached = signal(false);
        let places = move || {
            vec![
                SessionPlace {
                    key: "p1".into(),
                    name: "115".into(),
                    path: "~/code/115".into(),
                    chosen: true,
                    locked: true,
                },
                SessionPlace {
                    key: "p2".into(),
                    name: "blutter".into(),
                    path: "~/code/blutter".into(),
                    chosen: extra_attached.get(),
                    locked: false,
                },
            ]
        };
        let names = move || {
            let mut out = vec![SharedString::from("115")];
            if extra_attached.get() {
                out.push("blutter".into());
            }
            out
        };
        let content = move || {
            let chip = crate::ui::chip::session_place_chip(|| None, names, move || listed.get());
            let picker = SessionContextPicker {
                places,
                working: move || working.get(),
                browsed: || false,
                on_toggle: move |key: &SharedString, include: bool| {
                    if key == "p2" {
                        extra_attached.set(include);
                    }
                },
                on_add: || {},
                browser: FolderBrowser { listing: || None, on_open: |_| {}, on_take: |_| {} },
                listed,
            }
            .build(chip);
            let branch = crate::ui::chip::branch_mark(|| Some(SharedString::from("w1447")));
            let scope = view().flex_row().items_center().gap_1().child(picker).child(branch);
            let status = text(move || if extra_attached.get() { "Attached: 115, blutter" } else { "Attached: 115" });
            view().size_full().p_6().gap_4().child(status).child(scope)
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn session_context_picker_toggles_extra_repo_locks_primary_and_shows_mid_turn_notice() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};

        let mut config = EngineConfig::new(Root::of::<SessionContextBench>());
        config.environment.os = Os::MacOs;
        config.viewport = Size { width: px(800.0), height: px(600.0) };
        let mut app = nsh_testing::Headless::start(config).unwrap();

        app.wait_for("id:session-place-chip").unwrap();
        app.wait_for("id:session-branch-mark").unwrap();
        let chip_bounds = app.screen().layout("id:session-place-chip").unwrap().unwrap().bounds;
        let branch_bounds = app.screen().layout("id:session-branch-mark").unwrap().unwrap().bounds;
        assert!(
            chip_bounds.origin.x.0 + chip_bounds.size.width.0 <= branch_bounds.origin.x.0 + 0.5,
            "folder chip (with chevron) must sit strictly before the branch mark: chip={chip_bounds:?}, branch={branch_bounds:?}"
        );
        // Pressing the separate branch label must not open the folder picker.
        let _ = app.press("id:session-branch-mark");
        assert_eq!(
            app.screen().count("label:115, primary folder, locked").unwrap(),
            0,
            "clicking the branch mark must not open the session folder picker"
        );

        app.press("id:session-place-chip").unwrap();
        app.wait_for("label:115, primary folder, locked").unwrap();
        app.wait_for("label:Add blutter to session").unwrap();
        app.wait_for("text:Search and permissions update now; agent workspace refreshes after this turn.").unwrap();

        // Adding blutter keeps the popover open and shows the selected strip.
        app.press("label:Add blutter to session").unwrap();
        app.wait_for("text:Attached: 115, blutter").unwrap();
        app.wait_for("id:session-where-selected").unwrap();
        app.wait_for("label:Remove blutter from session").unwrap();

        // Removing blutter via its row toggles it back off cleanly.
        app.press("label:Remove blutter from session").unwrap();
        app.wait_for("text:Attached: 115").unwrap();
        app.wait_for("label:Add blutter to session").unwrap();

        // Escape dismisses the popover.
        app.press_key("escape").unwrap();
        app.wait_for_gone("label:Add blutter to session", std::time::Duration::from_secs(2)).unwrap();
    }
}
