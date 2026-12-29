//! Centered **New Rex pane** creation form for starting a fresh Rex terminal session.

use crate::i18n::tr_string;
use crate::i18n::{Tr, tr};
use std::rc::Rc;

use icebow_proto::RexHostState;
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use super::{Open, helpers::empty_state_with_action, host_icon};
use crate::{
    desk::Desk,
    host::Host,
    screens::settings,
    ui::{
        FolderBrowser, Icon, Listing, NavFocusable, STRONG, Size, Type, Variant, button, gh_meta_pill, hint_on, icon,
        label, note, pressable, touch_target,
    },
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FolderChoice {
    pub name: String,
    pub path: String,
    pub display: String,
}

#[derive(Clone, Copy)]
struct NewPaneDrafts {
    chosen_host: Signal<String>,
    label_draft: Signal<String>,
    cwd_draft: Signal<String>,
    cmd_draft: Signal<String>,
    browsing_folders: Signal<bool>,
}

pub(super) fn new_pane_view(desk: Desk, host: Host, open: Open, initial_rex_host: Option<String>) -> View {
    let hosts_memo = computed(move || {
        host.rex_list().with(|list| {
            list.as_ref()
                .map(|l| {
                    l.hosts
                        .iter()
                        .filter(|h| h.state == RexHostState::Connected)
                        .map(|h| {
                            let (display_label, effective_icon, _) = super::rex_host_presentation(desk, host, h);
                            (h.id.clone(), display_label, effective_icon)
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    });
    let folders_memo = computed(move || {
        host.projects_by_recent()
            .into_iter()
            .map(|(p, _)| {
                let display = host.written(&p.path).to_string();
                FolderChoice { name: p.name, path: p.path, display }
            })
            .collect::<Vec<_>>()
    });
    let starting_memo = computed(move || host.rex_cache().with(|r| r.starting));
    let start_error_memo = computed(move || host.rex_cache().with(|r| r.start_error.clone()));

    let initial_default = untracked(|| {
        let hosts = hosts_memo.get();
        initial_rex_host
            .as_ref()
            .filter(|want| hosts.iter().any(|(id, _, _)| id == *want))
            .cloned()
            .or_else(|| hosts.first().map(|(id, _, _)| id.clone()))
            .unwrap_or_default()
    });
    let drafts = NewPaneDrafts {
        chosen_host: signal(initial_default),
        label_draft: signal(String::new()),
        cwd_draft: signal(String::new()),
        cmd_draft: signal(String::new()),
        browsing_folders: signal(false),
    };
    let initial_pref = stored(initial_rex_host);
    effect(move || {
        let hosts = hosts_memo.get();
        let cur = drafts.chosen_host.get_untracked();
        if (cur.is_empty() || !hosts.iter().any(|(id, _, _)| id == &cur))
            && let Some(next) = initial_pref
                .with(|want| want.as_ref().filter(|w| hosts.iter().any(|(id, _, _)| id == *w)).cloned())
                .or_else(|| hosts.first().map(|(id, _, _)| id.clone()))
        {
            drafts.chosen_host.set(next);
        }
    });

    let use_remote_browser = !is_desktop() || host.elsewhere();
    let has_hosts = computed(move || hosts_memo.with(|h| !h.is_empty()));

    view().flex_1().min_w(px(0.0)).min_h(px(0.0)).bg(crate::ui::paint::BACKGROUND).child(dynamic(move || {
        if !has_hosts.get() {
            return empty_state_with_action(
                tr("app.rex_create.connect_a_rex_server_first_before_starti"),
                tr("app.rex_create.open_network_settings"),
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
                let dialog = file_dialog()
                    .title(tr_string("app.rex_create.choose_working_folder"))
                    .button_label(tr_string("app.rex_create.choose"));
                drop(spawn(async move {
                    if let Ok(Some(path)) = dialog.open_folder().await {
                        cwd_draft.try_set(path.to_string_lossy().into_owned());
                    }
                }));
            }) as Rc<dyn Fn(Signal<String>)>
        });
        untracked(|| {
            new_pane_form_reactive(
                move || hosts_memo.get(),
                move || folders_memo.get(),
                move || starting_memo.get(),
                move || start_error_memo.get(),
                drafts,
                pick_local,
                remote_browser.map(|b| (b.listing, b.on_open)),
                move || open.close(),
                move |rex_host, label, cwd, command| {
                    host.rex_start_pane(rex_host, label, cwd, command);
                },
            )
            .into_element()
        })
    }))
}

#[cfg(test)]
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
    let drafts = NewPaneDrafts {
        chosen_host: signal(default_host),
        label_draft: signal(String::new()),
        cwd_draft: signal(String::new()),
        cmd_draft: signal(String::new()),
        browsing_folders: signal(false),
    };
    let hosts_stored = stored(hosts);
    let folders_stored = stored(folders);
    let err_stored = stored(start_error);
    new_pane_form_reactive(
        move || hosts_stored.get(),
        move || folders_stored.get(),
        move || starting,
        move || err_stored.get(),
        drafts,
        pick_local_folder,
        remote_browser,
        on_cancel,
        on_submit,
    )
}

#[allow(clippy::too_many_arguments)]
fn new_pane_form_reactive<HostsFn, FoldersFn, StartingFn, ErrFn, Said, BrowseOpen>(
    hosts_fn: HostsFn,
    folders_fn: FoldersFn,
    starting_fn: StartingFn,
    start_error_fn: ErrFn,
    drafts: NewPaneDrafts,
    pick_local_folder: Option<Rc<dyn Fn(Signal<String>)>>,
    remote_browser: Option<(Said, BrowseOpen)>,
    on_cancel: impl Fn() + Clone + 'static,
    on_submit: impl Fn(String, Option<String>, Option<String>, Option<String>) + Clone + 'static,
) -> impl IntoElement
where
    HostsFn: Fn() -> Vec<(String, String, Option<String>)> + Copy + 'static,
    FoldersFn: Fn() -> Vec<FolderChoice> + Copy + 'static,
    StartingFn: Fn() -> bool + Copy + 'static,
    ErrFn: Fn() -> Option<String> + Copy + 'static,
    Said: Fn() -> Option<Listing> + Copy + 'static,
    BrowseOpen: Fn(Option<SharedString>) + Copy + 'static,
{
    let NewPaneDrafts { chosen_host, label_draft, cwd_draft, cmd_draft, browsing_folders } = drafts;

    let btn_size = if is_desktop() { Size::Sm } else { Size::Md };
    let input_height = if is_desktop() { 36.0 } else { touch_target() };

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

    let field_box = move |caption: SharedString,
                          test_id_str: &'static str,
                          placeholder: SharedString,
                          value: Signal<String>,
                          on_enter: Option<Box<dyn Fn()>>| {
        let on_enter = on_enter.map(Rc::new);
        let inp = input()
            .w_full()
            .test_id(test_id_str)
            .value(move || value.get())
            .placeholder(placeholder.to_string())
            .placeholder_color(|| color(theme().muted_foreground))
            .caret_color(|| color(theme().ring))
            .label(caption.clone())
            .auto_correct(false)
            .on_change(move |text: &str| value.set(text.to_owned()))
            .text_size(px(14.0))
            .text_color(crate::ui::paint::FOREGROUND);
        let inp = if let Some(cb) = on_enter { inp.on_submit(move |_: &str| cb()) } else { inp };
        view()
            .gap_1()
            .child(label(caption, Type::Meta).font_weight(STRONG).text_color(crate::ui::paint::FOREGROUND))
            .child(
                view()
                    .w_full()
                    .min_h(px(input_height))
                    .justify_center()
                    .px_3()
                    .rounded(crate::ui::paint::CORNER_MD)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::CARD)
                    .child(inp),
            )
    };

    let host_picker = dynamic(move || {
        let hosts = hosts_fn();
        if hosts.len() > 1 {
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
                    .max_w(relative(1.0))
                    .px_3()
                    .py_1p5()
                    .rounded(crate::ui::paint::CORNER_MD)
                    .border_1()
                    .border_color(move || if active.get() { theme().ring } else { theme().border })
                    .bg(move || if active.get() { theme().muted } else { theme().card })
                    .hover(|s| s.bg(|| theme().muted.opacity(0.7)))
                    .on_press(move || chosen_host.set(id_set.clone()))
                    .nav_focus_in_scope(1, 10, false, move || {
                        chosen_host.set(id_nav.clone());
                        true
                    })
                    .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon(glyph, 13.0)))
                    .child(
                        label(move || text.clone(), Type::Meta)
                            .number_of_lines(1)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .font_weight(STRONG)
                            .text_color(crate::ui::paint::FOREGROUND),
                    )
                    .child(view().size(px(6.0)).rounded_full().bg(crate::ui::paint::LIVE))
            });
            view()
                .gap_1p5()
                .child(
                    label(Tr("app.rex_create.server"), Type::Meta)
                        .font_weight(STRONG)
                        .text_color(crate::ui::paint::FOREGROUND),
                )
                .child(view().flex_row().flex_wrap().gap_2().children(pills))
        } else {
            let host_name = SharedString::from(hosts.first().map(|(_, l, _)| l.clone()).unwrap_or_default());
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(label(Tr("app.rex_create.server_2"), Type::Meta).text_color(crate::ui::paint::MUTED_FG))
                .child(gh_meta_pill(host_name.to_string()))
        }
    });

    let error_banner = dynamic(move || {
        start_error_fn().filter(|e| !e.trim().is_empty()).map(|err| {
            let msg = SharedString::from(err);
            note(move || msg.clone())
        })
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
            button(Variant::Default, btn_size, Tr("common.browse"))
                .test_id("rex-new-cwd-browse")
                .accessibility_label(tr("app.rex_create.choose_working_folder"))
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
                    .rounded(crate::ui::paint::CORNER_MD)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::CARD)
                    .child(
                        input()
                            .w_full()
                            .test_id("rex-new-cwd")
                            .value(move || cwd_draft.get())
                            .placeholder(tr_string("app.rex_create.optional_e_g_code_app"))
                            .placeholder_color(|| color(theme().muted_foreground))
                            .caret_color(|| color(theme().ring))
                            .label(Tr("app.rex_create.working_folder"))
                            .auto_correct(false)
                            .on_change(move |text: &str| cwd_draft.set(text.to_owned()))
                            .text_size(px(14.0))
                            .text_color(crate::ui::paint::FOREGROUND),
                    ),
            )
            .child(browse_btn)
    };

    let folder_chips = dynamic(move || {
        let folders = folders_fn();
        (!folders.is_empty()).then(|| {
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
                    .max_w(relative(1.0))
                    .px_2p5()
                    .py_1()
                    .rounded(crate::ui::paint::CORNER_MD)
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
                    .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Folder, 13.0)))
                    .child(
                        label(move || chip_name.clone(), Type::Meta)
                            .number_of_lines(1)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .font_weight(STRONG)
                            .text_color(crate::ui::paint::FOREGROUND),
                    )
                    .child(hint_on(move || tip_path.clone(), Placement::Bottom))
            });
            view().flex_row().flex_wrap().gap_1p5().pt_1().children(pills)
        })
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
                    .rounded(crate::ui::paint::CORNER_LG)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::CARD)
                    .child(browser.build_any(move || browsing_folders.set(false)))
            },
        )
    });

    let cwd_field = view()
        .gap_1()
        .child(
            label(Tr("app.rex_create.working_folder"), Type::Meta)
                .font_weight(STRONG)
                .text_color(crate::ui::paint::FOREGROUND),
        )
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
                        .child(
                            label(Tr("app.rex_create.new_rex_pane"), Type::Title)
                                .font_weight(STRONG)
                                .text_color(crate::ui::paint::FOREGROUND),
                        )
                        .child(
                            label(Tr("app.rex_create.starts_a_fresh_rex_terminal_session_over"), Type::Step)
                                .text_pretty()
                                .text_color(crate::ui::paint::MUTED_FG),
                        ),
                )
                .child(host_picker)
                .child(field_box(
                    tr("app.rex_create.session_label"),
                    "rex-new-label",
                    tr("app.rex_create.optional_e_g_build_claude_review"),
                    label_draft,
                    None,
                ))
                .child(cwd_field)
                .child(field_box(
                    tr("app.rex_create.initial_command"),
                    "rex-new-command",
                    tr("app.rex_create.optional_e_g_claude_cargo_test"),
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
                            button(Variant::Default, btn_size, Tr("common.cancel"))
                                .test_id("rex-new-cancel")
                                .disabled(starting_fn)
                                .on_press(on_cancel)
                                .nav_focus_in_scope_when(
                                    5,
                                    10,
                                    false,
                                    move || !starting_fn(),
                                    move || {
                                        on_cancel_nav();
                                        true
                                    },
                                )
                        })
                        .child({
                            let submit_nav = submit_action.clone();
                            button(Variant::Primary, btn_size, move || {
                                if starting_fn() {
                                    tr("app.rex_create.starting")
                                } else {
                                    tr("app.rex_create.start_pane")
                                }
                            })
                            .test_id("rex-new-submit")
                            .disabled(move || starting_fn() || chosen_host.with(|h| h.is_empty()))
                            .on_press(submit_action)
                            .nav_focus_in_scope_when(
                                5,
                                20,
                                true,
                                move || !starting_fn() && !chosen_host.with(|h| h.is_empty()),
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
