//! Centered **New Rex pane** creation form for starting a fresh Rex terminal session.

use std::rc::Rc;

use icebow_proto::RexHostState;
use nsh_base::{input, theme};
use nsh_core::{file_dialog::OpenDialog, prelude::*};

use super::{Open, helpers::empty_state_with_action, host_icon};
use crate::{
    desk::Desk,
    host::Host,
    screens::settings,
    ui::{
        Corner, FolderBrowser, Icon, Ink, Listing, NavFocusable, STRONG, Size, Type, Variant, button, corner,
        gh_meta_pill, hint_on, icon, ink, label, note, pressable,
    },
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FolderChoice {
    pub name: String,
    pub path: String,
    pub display: String,
}

pub(super) fn new_pane_view(desk: Desk, host: Host, open: Open, initial_rex_host: Option<String>) -> View {
    let state = computed(move || {
        let folders: Vec<FolderChoice> = host
            .projects_by_recent()
            .into_iter()
            .map(|(p, _)| {
                let display = host.written(&p.path).to_string();
                FolderChoice { name: p.name, path: p.path, display }
            })
            .collect();
        let hosts: Vec<(String, String, Option<String>)> = host.rex_list().with(|list| {
            list.as_ref()
                .map(|l| {
                    l.hosts
                        .iter()
                        .filter(|h| h.state == RexHostState::Connected)
                        .map(|h| {
                            let (display_label, effective_icon, _) = super::rex_host_presentation(
                                host,
                                &h.host,
                                &h.label,
                                h.icon.as_deref(),
                                h.discovered_from.as_deref(),
                                h.is_local,
                            );
                            (h.id.clone(), display_label, effective_icon)
                        })
                        .collect()
                })
                .unwrap_or_default()
        });
        host.rex_cache().with(|r| (hosts, folders, r.starting, r.start_error.clone()))
    });

    let use_remote_browser = !is_desktop() || host.elsewhere();

    view().flex_1().min_w(px(0.0)).min_h(px(0.0)).bg(|| theme().background).child(dynamic(move || {
        let (hosts, folders, starting, start_error) = state.get();
        if hosts.is_empty() {
            return empty_state_with_action(
                "Connect a Rex server first before starting a new pane.",
                "Open Network settings",
                move || {
                    open.close();
                    desk.request_settings(Some(settings::NETWORK));
                },
            );
        }
        let remote_browser = use_remote_browser.then_some(FolderBrowser {
            listing: move || host.listing().map(Listing::from),
            on_open: move |path: Option<SharedString>| host.browse(path.map(|p| p.to_string())),
            on_take: move |_: SharedString| {},
        });
        let pick_local: Option<Rc<dyn Fn(Signal<String>)>> = (!use_remote_browser).then(|| {
            Rc::new(move |cwd_draft: Signal<String>| {
                let dialog = OpenDialog::folders().title("Choose working folder").button_label("Choose");
                drop(spawn(async move {
                    if let Ok(Some(paths)) = pick_paths(dialog).await
                        && let Some(path) = paths.into_iter().next()
                    {
                        cwd_draft.try_set(path.to_string_lossy().into_owned());
                    }
                }));
            }) as Rc<dyn Fn(Signal<String>)>
        });
        new_pane_form(
            hosts,
            initial_rex_host.clone(),
            folders,
            starting,
            start_error,
            pick_local,
            remote_browser.map(|b| (b.listing, b.on_open)),
            move || open.close(),
            move |rex_host, label, cwd, command| {
                host.rex_start_pane(rex_host, label, cwd, command);
            },
        )
        .into_element()
    }))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn new_pane_form<Said, BrowseOpen>(
    hosts: Vec<(String, String, Option<String>)>,
    initial_rex_host: Option<String>,
    folders: Vec<FolderChoice>,
    starting: bool,
    start_error: Option<String>,
    pick_local_folder: Option<Rc<dyn Fn(Signal<String>)>>,
    remote_browser: Option<(Said, BrowseOpen)>,
    on_cancel: impl Fn() + Clone + 'static,
    on_submit: impl Fn(String, Option<String>, Option<String>, Option<String>) + Clone + 'static,
) -> impl IntoElement
where
    Said: Fn() -> Option<Listing> + Copy + 'static,
    BrowseOpen: Fn(Option<SharedString>) + Copy + 'static,
{
    let default_host = initial_rex_host
        .filter(|want| hosts.iter().any(|(id, _, _)| id == want))
        .or_else(|| hosts.first().map(|(id, _, _)| id.clone()))
        .unwrap_or_default();
    let chosen_host = signal(default_host);
    let label_draft = signal(String::new());
    let cwd_draft = signal(String::new());
    let cmd_draft = signal(String::new());
    let browsing_folders = signal(false);

    let btn_size = if is_desktop() { Size::Sm } else { Size::Md };
    let input_height = if is_desktop() { 36.0 } else { 44.0 };

    let submit_action = move || {
        let rex_host = chosen_host.get_untracked();
        if rex_host.is_empty() {
            return;
        }
        let clean = |s: String| {
            let t = s.trim();
            if t.is_empty() { None } else { Some(t.to_owned()) }
        };
        on_submit(
            rex_host,
            clean(label_draft.get_untracked()),
            clean(cwd_draft.get_untracked()),
            clean(cmd_draft.get_untracked()),
        );
    };
    let submit_from_cmd = submit_action.clone();

    let field_box = move |caption: &'static str,
                          test_id_str: &'static str,
                          placeholder: &'static str,
                          value: Signal<String>,
                          on_enter: Option<Box<dyn Fn()>>| {
        let on_enter = on_enter.map(Rc::new);
        let inp = input()
            .w_full()
            .test_id(test_id_str)
            .value(move || value.get())
            .placeholder(placeholder)
            .on_change(move |text: &str| value.set(text.to_owned()))
            .text_size(px(14.0))
            .text_color(|| theme().foreground);
        let inp = if let Some(cb) = on_enter { inp.on_submit(move |_: &str| cb()) } else { inp };
        view().gap_1().child(label(caption, Type::Meta).font_weight(STRONG).text_color(|| theme().foreground)).child(
            view()
                .w_full()
                .min_h(px(input_height))
                .justify_center()
                .px_3()
                .rounded(|| corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .child(inp),
        )
    };

    let host_picker = if hosts.len() > 1 {
        let pills = hosts.into_iter().map(move |(id, host_label, host_icon_name)| {
            let id_cmp = id.clone();
            let id_set = id.clone();
            let id_nav = id;
            let text = SharedString::from(host_label);
            let glyph = host_icon(host_icon_name.as_deref());
            let active = computed(move || chosen_host.with(|cur| cur == &id_cmp));
            pressable()
                .flex_row()
                .items_center()
                .gap_1p5()
                .px_3()
                .py_1p5()
                .rounded(|| corner(Corner::Medium))
                .border_1()
                .border_color(move || if active.get() { theme().ring } else { theme().border })
                .bg(move || if active.get() { theme().muted } else { theme().card })
                .hover(|s| s.bg(|| theme().muted.opacity(0.7)))
                .on_press(move || chosen_host.set(id_set.clone()))
                .nav_focus_in_scope(1, 10, false, move || {
                    chosen_host.set(id_nav.clone());
                    true
                })
                .child(view().text_color(|| theme().muted_foreground).child(icon(glyph, 13.0)))
                .child(label(move || text.clone(), Type::Meta).font_weight(STRONG).text_color(|| theme().foreground))
                .child(view().size(px(6.0)).rounded_full().bg(|| ink(Ink::Live)))
        });
        view()
            .gap_1p5()
            .child(label("Server", Type::Meta).font_weight(STRONG).text_color(|| theme().foreground))
            .child(view().flex_row().flex_wrap().gap_2().children(pills))
    } else {
        let host_name = SharedString::from(hosts.first().map(|(_, l, _)| l.clone()).unwrap_or_default());
        view()
            .flex_row()
            .items_center()
            .gap_2()
            .child(label("Server:", Type::Meta).text_color(|| theme().muted_foreground))
            .child(gh_meta_pill(host_name.to_string()))
    };

    let error_banner = start_error.filter(|e| !e.trim().is_empty()).map(|err| {
        let msg = SharedString::from(err);
        note(move || msg.clone())
    });

    let has_browse = pick_local_folder.is_some() || remote_browser.is_some();
    let cwd_input_row = {
        let browse_btn = has_browse.then(|| {
            let pick_local = pick_local_folder.clone();
            let remote_open = remote_browser.map(|(_, open_fn)| open_fn);
            let do_browse = Rc::new(move || {
                if let Some(ref pick) = pick_local {
                    pick(cwd_draft);
                } else if let Some(open_fn) = remote_open {
                    let opening = !browsing_folders.get_untracked();
                    browsing_folders.set(opening);
                    if opening {
                        let current = cwd_draft.get_untracked();
                        let trimmed = current.trim();
                        open_fn((!trimmed.is_empty()).then(|| SharedString::from(trimmed.to_owned())));
                    }
                }
            });
            let do_browse_nav = Rc::clone(&do_browse);
            button(Variant::Default, btn_size, "Browse\u{2026}")
                .test_id("rex-new-cwd-browse")
                .accessibility_label("Choose working folder")
                .on_press(move || do_browse())
                .nav_focus_in_scope(2, 10, false, move || {
                    do_browse_nav();
                    true
                })
        });
        view()
            .flex_row()
            .items_center()
            .gap_2()
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(input_height))
                    .justify_center()
                    .px_3()
                    .rounded(|| corner(Corner::Medium))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
                    .child(
                        input()
                            .w_full()
                            .test_id("rex-new-cwd")
                            .value(move || cwd_draft.get())
                            .placeholder("Optional (e.g. ~/code/app)")
                            .on_change(move |text: &str| cwd_draft.set(text.to_owned()))
                            .text_size(px(14.0))
                            .text_color(|| theme().foreground),
                    ),
            )
            .child(browse_btn)
    };

    let folder_chips = (!folders.is_empty()).then(|| {
        let pills = folders.into_iter().enumerate().map(move |(idx, folder)| {
            let path_cmp = folder.path.clone();
            let path_set = folder.path.clone();
            let path_nav = folder.path;
            let chip_name = SharedString::from(folder.name);
            let tip_path = SharedString::from(folder.display);
            let active = computed(move || cwd_draft.with(|cur| cur.trim() == path_cmp));
            pressable()
                .test_id(&format!("rex-new-cwd-choice-{idx}"))
                .flex_row()
                .items_center()
                .gap_1p5()
                .px_2p5()
                .py_1()
                .rounded(|| corner(Corner::Medium))
                .border_1()
                .border_color(move || if active.get() { theme().ring } else { theme().border })
                .bg(move || if active.get() { theme().muted } else { theme().card })
                .hover(|s| s.bg(|| theme().muted.opacity(0.7)))
                .on_press(move || {
                    let already = cwd_draft.with_untracked(|cur| cur.trim() == path_set);
                    cwd_draft.set(if already { String::new() } else { path_set.clone() });
                    browsing_folders.set(false);
                })
                .nav_focus_in_scope(3, 10 + (idx.min(99) as u16), false, move || {
                    let already = cwd_draft.with_untracked(|cur| cur.trim() == path_nav);
                    cwd_draft.set(if already { String::new() } else { path_nav.clone() });
                    browsing_folders.set(false);
                    true
                })
                .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::Folder, 13.0)))
                .child(
                    label(move || chip_name.clone(), Type::Meta).font_weight(STRONG).text_color(|| theme().foreground),
                )
                .child(hint_on(move || tip_path.clone(), Placement::Bottom))
        });
        view().flex_row().flex_wrap().gap_1p5().pt_1().children(pills)
    });

    let folder_browser_panel = remote_browser.map(|(listing, on_open)| {
        when(
            move || browsing_folders.get(),
            move || {
                let browser = FolderBrowser {
                    listing,
                    on_open,
                    on_take: move |chosen: SharedString| {
                        cwd_draft.set(chosen.to_string());
                        browsing_folders.set(false);
                    },
                };
                view()
                    .mt_1p5()
                    .p_1p5()
                    .rounded(|| corner(Corner::Large))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
                    .child(browser.build_any(move || browsing_folders.set(false)))
            },
        )
    });

    let cwd_field = view()
        .gap_1()
        .child(label("Working folder", Type::Meta).font_weight(STRONG).text_color(|| theme().foreground))
        .child(cwd_input_row)
        .child(folder_chips)
        .child(folder_browser_panel);

    scroll().flex_1().min_h(px(0.0)).keyboard_dismiss_mode(KeyboardDismissMode::Interactive).child(
        view().w_full().items_center().px_6().py_8().child(
            view()
                .w_full()
                .max_w(px(520.0))
                .gap_4()
                .child(
                    view()
                        .gap_1()
                        .child(label("New Rex pane", Type::Title).font_weight(STRONG).text_color(|| theme().foreground))
                        .child(
                            label(
                                "Starts a fresh Rex terminal session over built-in Tailscale and opens it right here.",
                                Type::Step,
                            )
                            .text_pretty()
                            .text_color(|| theme().muted_foreground),
                        ),
                )
                .child(host_picker)
                .child(field_box(
                    "Session label",
                    "rex-new-label",
                    "Optional (e.g. build, claude, review)",
                    label_draft,
                    None,
                ))
                .child(cwd_field)
                .child(field_box(
                    "Initial command",
                    "rex-new-command",
                    "Optional (e.g. claude, cargo test)",
                    cmd_draft,
                    Some(Box::new(submit_from_cmd)),
                ))
                .child(error_banner)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .pt_2()
                        .child({
                            let on_cancel_nav = on_cancel.clone();
                            button(Variant::Default, btn_size, "Cancel")
                                .test_id("rex-new-cancel")
                                .disabled(move || starting)
                                .on_press(on_cancel)
                                .nav_focus_in_scope_when(
                                    5,
                                    10,
                                    false,
                                    move || !starting,
                                    move || {
                                        on_cancel_nav();
                                        true
                                    },
                                )
                        })
                        .child({
                            let submit_nav = submit_action.clone();
                            button(Variant::Primary, btn_size, if starting { "Starting\u{2026}" } else { "Start pane" })
                                .test_id("rex-new-submit")
                                .disabled(move || starting || chosen_host.with(|h| h.is_empty()))
                                .on_press(submit_action)
                                .nav_focus_in_scope_when(
                                    5,
                                    20,
                                    true,
                                    move || !starting && !chosen_host.with(|h| h.is_empty()),
                                    move || {
                                        submit_nav();
                                        true
                                    },
                                )
                        }),
                ),
        ),
    )
}
