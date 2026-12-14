//! Borderless, theme-consistent Rex main view: slim context strip, live interactive Ghostty
//! terminal viewport (with mobile accessory key bar and blocked-state quick actions), and centered
//! **New Rex pane** form.

use std::{cell::Cell, rc::Rc};

use alton_proto::{RexHostState, RexPaneSnapshot, clean_rex_pwd};
use nsh_base::{MenuButtonItem, TerminalApi, TerminalEvent, input, tab as base_tab, tabs as base_tabs, theme};
use nsh_core::{file_dialog::OpenDialog, geometry::Axis, prelude::*};

use super::{
    ActiveRex, DEFAULT_READ_LINES, Open, RexPaneRow, RexRowState, RexTarget, continue_in_alton,
    disambiguate_pane_titles, host_icon,
    prompt::{
        BlockedMode, PromptAction, attention_caption, blocked_signature, classify_blocked_prompt, encode_prompt_action,
    },
    session_panes,
};
use crate::{
    desk::Desk,
    host::Host,
    screens::{settings, terminal::keys},
    ui::{
        Corner, FolderBrowser, INSTANT, Icon, Ink, Listing, MinimapPulse, STRONG, Size, SwipeRule, TerminalDockTab,
        Type, Variant, button, compact, corner, gh_meta_pill, hint_on, icon, icon_of, icon_text_button, ink, label,
        note, panes, path_line, pressable, small, small_icon_button, small_icon_button_of, swipe_committed, swipe_exit,
        swipe_spring, system_menu, terminal_minimap_hud, terminal_tab_dock, terminal_tab_switcher,
    },
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FolderChoice {
    pub name: String,
    pub path: String,
    pub display: String,
}

#[derive(Clone, PartialEq)]
enum MainViewKey {
    Pane { host: Host, host_id: String, session_id: String, block_id: String },
    Creating { host: Host, initial_rex_host: Option<String> },
    None,
}

/// Renders the active Rex pane or **New Rex pane** form inside Alton's main view.
pub(in crate::screens) fn main_view(desk: Desk, open: Open) -> impl IntoElement {
    // Key by pane identity rather than mutable display labels so renaming a session or block
    // updates headers without tearing down and blanking the live mounted terminal.
    let view_key = computed(move || match open.active() {
        Some(ActiveRex::Pane { host, target }) => MainViewKey::Pane {
            host,
            host_id: target.host_id,
            session_id: target.session_id,
            block_id: target.block_id,
        },
        Some(ActiveRex::Creating { host, initial_rex_host }) => MainViewKey::Creating { host, initial_rex_host },
        None => MainViewKey::None,
    });
    view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(dynamic(move || match view_key.get() {
        MainViewKey::Pane { .. } => untracked(|| match open.picked() {
            Some((host, target)) => detail_pane(desk, host, open, target).into_element(),
            None => view().flex_1().into_element(),
        }),
        MainViewKey::Creating { host, initial_rex_host } => {
            untracked(|| new_pane_view(desk, host, open, initial_rex_host)).into_element()
        }
        MainViewKey::None => view().flex_1().into_element(),
    }))
}

fn new_pane_view(desk: Desk, host: Host, open: Open, initial_rex_host: Option<String>) -> View {
    let state = computed(move || {
        let folders: Vec<FolderChoice> = host
            .projects_by_recent()
            .into_iter()
            .map(|(p, _)| {
                let display = host.written(&p.path).to_string();
                FolderChoice { name: p.name, path: p.path, display }
            })
            .collect();
        host.rex_cache().with(|r| {
            let hosts: Vec<(String, String, Option<String>)> = r
                .list
                .as_ref()
                .map(|l| {
                    l.hosts
                        .iter()
                        .filter(|h| h.state == RexHostState::Connected)
                        .map(|h| (h.id.clone(), h.label.clone(), h.icon.clone()))
                        .collect()
                })
                .unwrap_or_default();
            (hosts, folders, r.starting, r.start_error.clone())
        })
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
            button(Variant::Default, btn_size, "Browse\u{2026}")
                .test_id("rex-new-cwd-browse")
                .accessibility_label("Choose working folder")
                .on_press(move || {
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
                    .child(browser.build(move || browsing_folders.set(false)))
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
                        .child(
                            button(Variant::Default, btn_size, "Cancel")
                                .test_id("rex-new-cancel")
                                .disabled(move || starting)
                                .on_press(on_cancel),
                        )
                        .child(
                            button(
                                Variant::Primary,
                                btn_size,
                                if starting { "Starting\u{2026}" } else { "Start pane" },
                            )
                            .test_id("rex-new-submit")
                            .disabled(move || starting || chosen_host.with(|h| h.is_empty()))
                            .on_press(submit_action),
                        ),
                ),
        ),
    )
}

/// Binds auto-focus for a mounted Rex terminal so selecting or re-selecting a Rex session
/// focuses the terminal input sink immediately (on both desktop and iPad/iOS) without requiring
/// a click inside the terminal viewport.
pub(super) fn bind_terminal_autofocus(
    term_ref: ComponentRef<nsh_base::Terminal>,
    focus_tick: impl Fn() -> u64 + 'static,
    wants_focus: impl Fn() -> bool + Clone + 'static,
) -> impl Fn() + Copy + 'static {
    let focus_terminal = move || {
        if let Some(api) = term_ref.api::<TerminalApi>() {
            api.focus();
        }
    };
    let focus_later = {
        let wants_focus = wants_focus.clone();
        move || {
            if wants_focus() {
                focus_terminal();
            }
        }
    };
    effect(move || {
        let _ = focus_tick();
        if wants_focus() {
            untracked(focus_terminal);
            // On mount, or after a sidebar button / pane tab press, the native view or click
            // focus transition can settle after this effect; focusing again on the next tick
            // ensures the terminal's input sink becomes first responder.
            set_timeout(std::time::Duration::ZERO, focus_later.clone());
        }
    });
    focus_terminal
}

fn detail_pane(desk: Desk, host: Host, open: Open, target: RexTarget) -> impl IntoElement {
    let cache = computed(move || host.rex_cache().get());
    let copied = signal(false);
    let shared_keys = keys::TerminalKeys::current();
    let modifiers = shared_keys.map_or_else(|| signal(keys::Modifiers::default()), keys::TerminalKeys::modifiers);
    let term_ref = component_ref::<nsh_base::Terminal>();
    let target_key = target.key();

    let alive = Rc::new(Cell::new(true));
    let ended = alive.clone();
    let mount_id = host.rex_mount_terminal(target_key.clone(), term_ref);
    cleanup(move || {
        ended.set(false);
        host.rex_unmount_terminal(mount_id);
    });

    let snap_target = target.clone();
    let snapshot_memo = computed(move || {
        cache.with(|c| {
            c.pane.clone().filter(|p| {
                (p.host_id == snap_target.host_id || p.host.eq_ignore_ascii_case(&snap_target.host_label))
                    && p.session_id == snap_target.session_id
                    && p.block_id == snap_target.block_id
            })
        })
    });

    let tabs_host_id = target.host_id.clone();
    let tabs_host_label = target.host_label.clone();
    let tabs_session_id = target.session_id.clone();
    let tabs_fallback_target = target.clone();
    let session_tabs_memo = computed(move || {
        let listed = cache.with(|c| {
            c.list
                .as_ref()
                .map(|list| session_panes(list, &tabs_host_id, &tabs_host_label, &tabs_session_id))
                .unwrap_or_default()
        });
        if !listed.is_empty() {
            return listed;
        }
        let snap = snapshot_memo.get();
        vec![RexPaneRow {
            target: tabs_fallback_target.clone(),
            title: snap.as_ref().and_then(|s| s.title.clone()),
            pwd: snap.as_ref().and_then(|s| s.pwd.as_deref().map(clean_rex_pwd).filter(|p| !p.is_empty())),
            program_state: snap.as_ref().and_then(|s| s.program_state.clone()),
            program_kind: snap.as_ref().and_then(|s| s.program_kind.clone()),
            program_detail: snap.as_ref().and_then(|s| s.program_detail.clone()),
        }]
    });
    let adding_pane = computed(move || cache.with(|c| c.adding_pane));
    let add_target = target.clone();
    let do_add_pane: Rc<dyn Fn()> = Rc::new(move || {
        let cwd = snapshot_memo.with_untracked(|s| {
            s.as_ref().and_then(|snap| snap.pwd.as_deref().map(clean_rex_pwd).filter(|p| !p.is_empty()))
        });
        add_pane_for_target(host, &add_target, cwd);
    });
    let close_active_block = target.block_id.clone();
    let do_close_pane: Rc<dyn Fn(RexTarget)> = Rc::new(move |closed: RexTarget| {
        let panes = session_tabs_memo.get_untracked();
        close_pane_for_session(desk, host, open, &panes, &close_active_block, closed);
    });

    let strip_target = target.clone();
    let strip_add = do_add_pane.clone();
    let strip_close = do_close_pane.clone();
    let context_strip = dynamic(move || {
        let snapshot = snapshot_memo.get();
        let loading = cache.with(|c| c.pane_loading);
        let live = cache.with(|c| c.pane_live);
        let on_add = strip_add.clone();
        let on_close = strip_close.clone();
        untracked(|| {
            detail_context_strip(
                desk,
                host,
                open,
                strip_target.clone(),
                snapshot,
                loading,
                live,
                copied,
                adding_pane,
                session_tabs_memo,
                on_add,
                on_close,
            )
        })
    });

    let focus_key = target_key.clone();
    let wants_focus = {
        let alive = alive.clone();
        move || {
            alive.get()
                && untracked(|| {
                    !desk.glancing()
                        && !desk.stage().is_full()
                        && (crate::ui::panes() || !desk.stage().is_open())
                        && open.picked().is_some_and(|(h, t)| h == host && t.key() == focus_key)
                })
        }
    };
    let focus_terminal = bind_terminal_autofocus(term_ref, move || open.focus_tick(), wants_focus.clone());

    let write_target = target.clone();
    let write_key = target_key.clone();
    let send_bytes: Rc<dyn Fn(&str)> = Rc::new(move |bytes: &str| {
        if bytes.is_empty() {
            return;
        }
        host.rex_claim_size(&write_key);
        host.rex_write(
            write_target.host_id.clone(),
            write_target.session_id.clone(),
            write_target.block_id.clone(),
            bytes.as_bytes().to_vec(),
        );
    });

    let is_blocked = computed(move || {
        snapshot_memo.with(|s| {
            s.as_ref()
                .and_then(|snap| snap.program_state.as_deref())
                .is_some_and(|st| st.trim().eq_ignore_ascii_case("blocked"))
        })
    });
    let dismissed_sig = signal(Option::<String>::None);
    effect(move || {
        if !is_blocked.get() && dismissed_sig.with_untracked(Option::is_some) {
            dismissed_sig.set(None);
        }
    });

    let blocked_state = computed(move || {
        if !is_blocked.get() {
            return None;
        }
        let _ = host.rex_text_rev();
        snapshot_memo.with(|s| {
            let snap = s.as_ref()?;
            let kind = snap.program_kind.as_deref();
            let detail = snap.program_detail.as_deref();
            let live_text = host.rex_terminal_text();
            let screen = live_text.as_deref().or_else(|| (!snap.output.is_empty()).then_some(snap.output.as_str()));
            if alton_proto::notice::is_rex_transient_auth_progress(kind, detail, screen) {
                return None;
            }
            let mode = classify_blocked_prompt(kind, detail, screen);
            let caption = attention_caption(kind, detail, &mode);
            let sig = blocked_signature(kind, detail, screen);
            Some((sig, caption, mode))
        })
    });

    let send_reply_target = target.clone();
    let send_reply_key = target_key.clone();
    let send_reply: Rc<dyn Fn(String)> = Rc::new(move |message: String| {
        if message.trim().is_empty() {
            return;
        }
        host.rex_claim_size(&send_reply_key);
        host.rex_send(
            send_reply_target.host_id.clone(),
            send_reply_target.session_id.clone(),
            send_reply_target.block_id.clone(),
            message,
        );
    });

    let quiet_current_blocked = move || {
        if let Some((sig, _, _)) = blocked_state.get_untracked() {
            dismissed_sig.set(Some(sig));
        }
    };

    let blocked_write = send_bytes.clone();
    let blocked_reply = send_reply.clone();
    let blocked_alive = alive.clone();
    let blocked_target_key = target_key.clone();
    let attention_strip = dynamic(move || {
        let (sig, caption, mode) = blocked_state.get()?;
        if dismissed_sig.with(|d| d.as_deref() == Some(sig.as_str())) {
            return None;
        }
        let sig_raw = sig.clone();
        let sig_reply = sig.clone();
        let sig_choice = sig.clone();
        let sig_dismiss = sig;
        let write_raw = blocked_write.clone();
        let write_choice = blocked_write.clone();
        let send_text = blocked_reply.clone();
        let alive_choice = blocked_alive.clone();
        let choice_target_key = blocked_target_key.clone();
        let callbacks = AttentionCallbacks {
            on_write_raw: Rc::new(move |bytes: &str| {
                write_raw(bytes);
                dismissed_sig.set(Some(sig_raw.clone()));
                if is_desktop() {
                    focus_terminal();
                }
            }),
            on_send_reply: Rc::new(move |text: String| {
                send_text(text);
                dismissed_sig.set(Some(sig_reply.clone()));
                if is_desktop() {
                    focus_terminal();
                }
            }),
            on_select_choice: Rc::new(move |action: &PromptAction| {
                let app_cursor = term_ref.api::<TerminalApi>().is_some_and(|api| api.application_cursor());
                let steps = encode_prompt_action(action, app_cursor);
                if let Some(first) = steps.first() {
                    write_choice(first);
                }
                for (offset, step) in steps.into_iter().skip(1).enumerate() {
                    let delay_ms = ((offset + 1) as u64) * 35;
                    let write_later = write_choice.clone();
                    let alive_later = alive_choice.clone();
                    let expected_key = choice_target_key.clone();
                    set_timeout(std::time::Duration::from_millis(delay_ms), move || {
                        let still_same_pane = alive_later.get()
                            && untracked(|| {
                                is_blocked.get()
                                    && open.picked().is_some_and(|(h, t)| h == host && t.key() == expected_key)
                            });
                        if still_same_pane {
                            write_later(&step);
                        }
                    });
                }
                dismissed_sig.set(Some(sig_choice.clone()));
                if is_desktop() {
                    focus_terminal();
                }
            }),
            on_focus_terminal: Rc::new(move || {
                focus_terminal();
            }),
            on_dismiss: Rc::new(move || {
                dismissed_sig.set(Some(sig_dismiss.clone()));
            }),
        };
        Some(untracked(move || blocked_attention_banner(caption, mode, callbacks)))
    });

    // When running on a platform without Ghostty snapshot decoding (e.g. Linux VtEmulator),
    // keep the interactive terminal fed with plain snapshot text as a fallback.
    effect(move || {
        if !host.rex_stream_unsupported() {
            return;
        }
        let Some(snap) = snapshot_memo.get() else { return };
        if let Some(api) = term_ref.api::<TerminalApi>() {
            api.reset();
            let normalized = snap.output.replace('\n', "\r\n");
            api.write_bytes(normalized.as_bytes());
        }
    });

    let data_send = send_bytes.clone();
    let resize_key = target_key;
    let first_size = Cell::new(true);
    let pad_x = if is_desktop() { 14.0 } else { 8.0 };
    let pad_y = if is_desktop() { 8.0 } else { 6.0 };

    let terminal_el = nsh_base::terminal()
        .component_ref(&term_ref)
        .answers(false)
        .auto_resize(false)
        .scrollback(5000)
        .font_size(px(13.0))
        .line_height(px(17.0))
        .cursor_class("bg-foreground/60")
        .accessibility_label("Rex terminal")
        .test_id("rex-terminal")
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .px(px(pad_x))
        .py(px(pad_y))
        .on_data(move |data: &SharedString| {
            quiet_current_blocked();
            let armed = modifiers.get_untracked();
            if !armed.is_empty() {
                let encoded = keys::apply_modifiers(data, armed);
                modifiers.set(keys::Modifiers::default());
                data_send(&encoded);
                if let Some(api) = term_ref.api::<TerminalApi>() {
                    api.clear_input();
                }
            } else {
                data_send(data);
            }
        })
        .on_command_click(move |event: &TerminalEvent| {
            if let TerminalEvent::CommandClick(line, offset) = event
                && let Some(url) = terminal_url_at(line, *offset as usize)
            {
                drop(open_url(url.to_owned()));
            }
        })
        .on_resize(move |event: &TerminalEvent| {
            let TerminalEvent::Resize(cols, rows) = event else { return };
            let cols = (*cols).min(u16::MAX as u32) as u16;
            let rows = (*rows).min(u16::MAX as u32) as u16;
            if cols > 0 && rows > 0 {
                host.rex_terminal_sized(mount_id, &resize_key, cols, rows);
                if first_size.replace(false) && wants_focus() {
                    focus_terminal();
                }
            }
        });

    let retry_target = target.clone();
    let status_overlay = dynamic(move || {
        if host.rex_stream_ready() {
            return None;
        }
        let pane_error = cache.with(|c| c.pane_error.clone());
        let snapshot = snapshot_memo.get();
        if let Some(err) = pane_error.filter(|e| !e.trim().is_empty())
            && snapshot.is_none()
        {
            let retry_target = retry_target.clone();
            return Some(
                view().absolute().inset(px(0.0)).items_center().justify_center().bg(|| theme().background).child(
                    empty_state_with_action(err, "Reconnect", move || {
                        host.rex_refresh_stream(
                            retry_target.host_id.clone(),
                            retry_target.session_id.clone(),
                            retry_target.block_id.clone(),
                            Some(DEFAULT_READ_LINES),
                        );
                    }),
                ),
            );
        }
        if cache.with(|c| c.pane_loading) && snapshot.is_none() {
            return Some(
                view()
                    .absolute()
                    .inset(px(0.0))
                    .items_center()
                    .justify_center()
                    .pointer_events(PointerEvents::None)
                    .child(
                        label("Connecting to Rex terminal\u{2026}", Type::Meta).text_color(|| theme().muted_foreground),
                    ),
            );
        }
        None
    });

    let banner_retry_target = target.clone();
    let stream_error_strip = dynamic(move || {
        let err = cache.with(|c| c.pane_error.clone()).filter(|e| !e.trim().is_empty())?;
        if !host.rex_stream_ready() && snapshot_memo.with(Option::is_none) {
            // Already rendered in the centered `status_overlay`.
            return None;
        }
        let retry_target = banner_retry_target.clone();
        let pad_x = if is_desktop() { 18.0 } else { 12.0 };
        let msg = SharedString::from(err);
        Some(
            view()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px(px(pad_x))
                .py_1p5()
                .border_b_1()
                .border_color(|| theme().destructive.opacity(0.35))
                .bg(|| ink(Ink::DangerWash))
                .test_id("rex-stream-error")
                .child(
                    label(move || msg.clone(), Type::Micro)
                        .flex_1()
                        .min_w(px(0.0))
                        .number_of_lines(2_u32)
                        .text_color(|| theme().destructive),
                )
                .child(button(Variant::Default, Size::Sm, "Reconnect").test_id("rex-stream-reconnect").on_press(
                    move || {
                        host.rex_refresh_stream(
                            retry_target.host_id.clone(),
                            retry_target.session_id.clone(),
                            retry_target.block_id.clone(),
                            Some(DEFAULT_READ_LINES),
                        );
                    },
                )),
        )
    });

    let active_block_for_dock = target.block_id.clone();
    let active_index = computed(move || {
        session_tabs_memo
            .with(|panes| panes.iter().position(|p| p.target.block_id == active_block_for_dock).unwrap_or(0))
    });
    let dock_tabs = computed(move || {
        session_tabs_memo.with(|panes| {
            let titles = disambiguate_pane_titles(panes);
            panes
                .iter()
                .zip(titles)
                .map(|(pane, title)| {
                    let state = RexRowState::from_raw(pane.program_state.as_deref());
                    let status_dot = match state {
                        RexRowState::Blocked | RexRowState::Working | RexRowState::Error => Some(state.dot_color()),
                        RexRowState::Done | RexRowState::Idle => None,
                    };
                    TerminalDockTab {
                        key: SharedString::from(pane.target.block_id.clone()),
                        title: SharedString::from(format!("{title}, {}", state.label())),
                        icon: Icon::Terminal,
                        status_dot,
                        pinned: false,
                        panes: 1,
                        split_rects: Vec::new(),
                        test_id: Some(SharedString::from(format!("rex-pane-tab-{}", pane.target.block_id))),
                    }
                })
                .collect::<Vec<_>>()
        })
    });

    let minimap = MinimapPulse::new();
    let drag_x = animated_value(0.0);
    let settling = signal(false);
    let preview_index = signal(Option::<usize>::None);
    let surface_width = signal(360.0_f32);

    if !is_desktop() {
        let pulse_map = minimap;
        let prev_count = Cell::new(0_usize);
        effect(move || {
            let count = session_tabs_memo.with(Vec::len);
            let old = prev_count.replace(count);
            if count > 1 && old != count {
                pulse_map.pulse();
            }
        });
    }

    let hud_map = minimap;
    let minimap_overlay = (!is_desktop()).then(move || {
        let hud_vis = hud_map;
        terminal_minimap_hud(
            move || dock_tabs.get(),
            move || preview_index.get().unwrap_or_else(|| active_index.get()),
            move || hud_vis.is_visible(),
        )
    });

    let terminal_stage = view().flex_1().min_w(px(0.0)).min_h(px(0.0)).bind_translate_x(&drag_x).child(terminal_el);

    let surface_ref = element_ref();
    if !is_desktop()
        && let Some(hub) = shared_keys
    {
        let key_label = SharedString::from(target.bar_pane_name());
        let send = send_bytes.clone();
        hub.bind(
            surface_ref,
            keys::TerminalKeyTarget::new(
                move || key_label.clone(),
                move |bytes| send(bytes),
                move || term_ref.api::<TerminalApi>().is_some_and(|api| api.application_cursor()),
                || true,
            ),
        );
    }

    let terminal_surface = view()
        .element_ref(&surface_ref)
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .selectable(true)
        .bg(|| theme().background)
        .on_layout(move |bounds: &Bounds<Points>| {
            if bounds.size.width.0 > 0.0 && (surface_width.get_untracked() - bounds.size.width.0).abs() > 0.5 {
                surface_width.set(bounds.size.width.0);
            }
        })
        .on_mouse_up(move |_: &MouseEvent| {
            if is_desktop() {
                focus_terminal();
            }
        })
        .child(terminal_stage)
        .child(status_overlay)
        .child(minimap_overlay);

    let terminal_surface = if !is_desktop() {
        let start_map = minimap;
        let end_map = minimap;
        terminal_surface
            .test_id("rex-terminal-pager")
            .pan_values(Some(&drag_x), None)
            .pan_activation(PanActivation::default().active_offset_x(px(18.0)).fail_offset_y(px(12.0)))
            .pan_enabled(move || !settling.get() && session_tabs_memo.with(Vec::len) > 1)
            .on_pan_start(move |event: &PanEvent| {
                if event.origin.x.0 <= 24.0 || settling.get_untracked() {
                    return;
                }
                start_map.set_dragging(true);
            })
            .on_pan_end(move |event: &PanEvent| {
                if settling.get_untracked() {
                    return;
                }
                let dx = event.value_x.unwrap_or(event.translation.x.0);
                let width = surface_width.get_untracked().max(240.0);
                let panes = session_tabs_memo.get_untracked();
                let current = active_index.get_untracked();
                let target_step = if event.origin.x.0 <= 24.0 {
                    None
                } else if dx < 0.0
                    && current + 1 < panes.len()
                    && swipe_committed(event.cancelled, -dx, -event.velocity_x, width, SwipeRule::HORIZONTAL_TAB)
                {
                    Some((current + 1, -width))
                } else if dx > 0.0
                    && current > 0
                    && swipe_committed(event.cancelled, dx, event.velocity_x, width, SwipeRule::HORIZONTAL_TAB)
                {
                    Some((current - 1, width))
                } else {
                    None
                };

                if let Some((next_idx, dest_x)) = target_step
                    && let Some(next_pane) = panes.get(next_idx).cloned()
                {
                    preview_index.set(Some(next_idx));
                    if reduce_motion() || (dest_x - dx).abs() <= 1.0 {
                        drag_x.set(0.0);
                        preview_index.set(None);
                        end_map.set_dragging(false);
                        open.pick(desk, host, next_pane.target);
                    } else {
                        settling.set(true);
                        let (ms, easing) = swipe_exit(
                            dx.abs(),
                            event.velocity_x.abs(),
                            width,
                            SwipeRule::HORIZONTAL_TAB.flick_velocity,
                        );
                        let settle_map = end_map;
                        spawn(async move {
                            let _ = drag_x.timing(dest_x, ms, easing).await;
                            drag_x.set(0.0);
                            settling.set(false);
                            preview_index.set(None);
                            settle_map.set_dragging(false);
                            open.pick(desk, host, next_pane.target);
                        });
                    }
                } else if reduce_motion() || dx.abs() <= 1.0 {
                    drag_x.set(0.0);
                    preview_index.set(None);
                    end_map.set_dragging(false);
                } else {
                    settling.set(true);
                    let velocity = event.velocity_x;
                    spawn(async move {
                        let _ = drag_x.spring(0.0, swipe_spring(velocity)).await;
                        settling.set(false);
                        preview_index.set(None);
                        end_map.set_dragging(false);
                    });
                }
            })
    } else {
        terminal_surface
    };

    let mobile_dock = (!is_desktop()).then(move || {
        let peek_map = stored(minimap);
        let add_fn = stored(do_add_pane.clone());
        let on_select = move |index: usize| {
            if let Some(pane) = session_tabs_memo.with_untracked(|all| all.get(index).cloned()) {
                open.pick(desk, host, pane.target);
            }
        };
        let on_active = move |_| peek_map.with(|m| m.pulse());
        let on_add = move || add_fn.with(|f| f());
        // On multi-pane tablet layouts (`panes()`), `+` lives in the context strip header so the
        // bottom stays clean with 1 pane; show only the tab switcher pill when 2+ panes exist and
        // the software keyboard is closed. On phone, keep `+` in the bottom dock when idle and
        // hide the single-pane `+` while typing to reclaim terminal rows.
        dynamic(move || {
            let multiple = dock_tabs.with(Vec::len) > 1;
            let typing = keys::soft_keyboard_visible();
            if panes() {
                (multiple && !typing).then(|| {
                    terminal_tab_switcher(
                        move || dock_tabs.get(),
                        move || active_index.get(),
                        "Session panes",
                        on_select,
                        on_active,
                    )
                })
            } else {
                (multiple || !typing).then(|| {
                    terminal_tab_dock(
                        move || dock_tabs.get(),
                        move || active_index.get(),
                        move || adding_pane.get(),
                        "Session panes",
                        "New pane",
                        "rex-pane-add",
                        on_select,
                        on_active,
                        on_add,
                    )
                })
            }
        })
    });

    let mobile_keys = (!is_desktop() && shared_keys.is_none()).then(move || {
        let send = send_bytes.clone();
        keys::bar_for(
            move |bytes| send(bytes),
            move || term_ref.api::<TerminalApi>().is_some_and(|api| api.application_cursor()),
            modifiers,
        )
    });

    view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .bg(|| theme().background)
        .child(context_strip)
        .child(stream_error_strip)
        .child(attention_strip)
        .child(terminal_surface)
        .child(mobile_dock)
        .child(mobile_keys)
}

fn add_pane_for_target(host: Host, target: &RexTarget, cwd: Option<String>) {
    host.rex_add_pane(target.host_id.clone(), target.session_id.clone(), Some(target.block_id.clone()), cwd);
}

fn close_pane_for_session(
    desk: Desk,
    host: Host,
    open: Open,
    panes: &[RexPaneRow],
    active_block_id: &str,
    closed: RexTarget,
) {
    if closed.block_id == active_block_id {
        if let Some(next) = super::sibling_after_close(panes, &closed.block_id) {
            open.pick(desk, host, next);
        } else {
            open.close();
        }
    }
    host.rex_close_pane(closed.host_id, closed.session_id, closed.block_id);
}

/// Inline Rex pane controls mounted in Alton's desktop window bar right beside the session title:
/// collapses to a quiet `+` button when the session has a single pane, and expands into inline
/// pane tabs + `+` once 2+ panes exist.
pub(in crate::screens) fn top_bar_panes(desk: Desk, open: Open) -> impl IntoElement {
    dynamic(move || {
        if desk.glancing() {
            return None;
        }
        let (host, target) = open.picked()?;
        let panes = host.rex_cache().with(|c| {
            let listed = c
                .list
                .as_ref()
                .map(|list| session_panes(list, &target.host_id, &target.host_label, &target.session_id))
                .unwrap_or_default();
            if !listed.is_empty() {
                return listed;
            }
            let snap = c.pane.as_ref().filter(|p| {
                (p.host_id == target.host_id || p.host.eq_ignore_ascii_case(&target.host_label))
                    && p.session_id == target.session_id
                    && p.block_id == target.block_id
            });
            vec![RexPaneRow {
                target: target.clone(),
                title: snap.and_then(|s| s.title.clone()),
                pwd: snap.and_then(|s| s.pwd.as_deref().map(clean_rex_pwd).filter(|p| !p.is_empty())),
                program_state: snap.and_then(|s| s.program_state.clone()),
                program_kind: snap.and_then(|s| s.program_kind.clone()),
                program_detail: snap.and_then(|s| s.program_detail.clone()),
            }]
        });
        let active_block = target.block_id.clone();
        let add_target = target.clone();
        let panes_for_close = panes.clone();
        let close_active = active_block.clone();
        Some(untracked(move || {
            top_bar_panes_strip(
                panes,
                active_block,
                move || host.rex_cache().with(|c| c.adding_pane),
                move |picked| {
                    open.pick(desk, host, picked);
                },
                move || {
                    let cwd = host.rex_cache().with_untracked(|c| {
                        c.pane
                            .as_ref()
                            .filter(|p| {
                                (p.host_id == add_target.host_id || p.host.eq_ignore_ascii_case(&add_target.host_label))
                                    && p.session_id == add_target.session_id
                                    && p.block_id == add_target.block_id
                            })
                            .and_then(|s| s.pwd.as_deref().map(clean_rex_pwd).filter(|p| !p.is_empty()))
                    });
                    add_pane_for_target(host, &add_target, cwd);
                },
                move |closed| {
                    close_pane_for_session(desk, host, open, &panes_for_close, &close_active, closed);
                },
            )
        }))
    })
}

/// Pure desktop top-bar pane strip: a single `+` button when 1 pane exists, or a hairline divider,
/// horizontally scrollable `nsh_base::tabs()` strip, and pinned `+` button for 2+ panes.
pub(super) fn top_bar_panes_strip(
    panes: Vec<RexPaneRow>,
    active_block_id: String,
    adding: impl Fn() -> bool + Copy + 'static,
    on_select: impl Fn(RexTarget) + Clone + 'static,
    on_add: impl Fn() + 'static,
    on_close: impl Fn(RexTarget) + Clone + 'static,
) -> View {
    let add_btn = small_icon_button(Icon::Plus, || "New pane".into())
        .size(px(26.0))
        .flex_shrink_0()
        .test_id("rex-pane-add")
        .disabled(adding)
        .on_press(on_add);

    if panes.len() <= 1 {
        return view().flex_row().items_center().flex_shrink_0().window_drag(false).child(add_btn);
    }

    let titles = disambiguate_pane_titles(&panes);
    let tabs =
        panes.into_iter().zip(titles).map(move |(pane, title)| {
            let is_selected = pane.target.block_id == active_block_id;
            let state = RexRowState::from_raw(pane.program_state.as_deref());
            let title_shared = SharedString::from(title.clone());
            let spoken = SharedString::from(format!("{title}, {}", state.label()));
            let test_key = format!("rex-pane-tab-{}", pane.target.block_id);
            let close_key = format!("rex-pane-close-{}", pane.target.block_id);
            let pick_target = pane.target.clone();
            let close_target = pane.target;
            let on_select = on_select.clone();
            let on_close = on_close.clone();

            let lead = match state {
                RexRowState::Blocked | RexRowState::Working | RexRowState::Error => {
                    view().size(px(6.0)).flex_shrink_0().rounded_full().bg(move || state.dot_color()).into_element()
                }
                RexRowState::Done | RexRowState::Idle => {
                    view().flex_shrink_0().child(icon(Icon::Terminal, 12.0)).into_element()
                }
            };

            let close_btn = small_icon_button(Icon::Close, || "Close this pane".into())
                .size(px(20.0))
                .test_id(&close_key)
                .on_press(move || on_close(close_target.clone()));

            base_tab()
                .selected(is_selected)
                .flex_row()
                .items_center()
                .gap_1()
                .h(px(26.0))
                .pl_2()
                .pr_1()
                .max_w(px(176.0))
                .flex_shrink_0()
                .overflow_hidden()
                .rounded(|| corner(Corner::Small))
                .transition_colors()
                .duration(INSTANT)
                .ease_out()
                .text_color(move || if is_selected { theme().foreground } else { theme().muted_foreground })
                .hover(move |s| {
                    if is_selected { s } else { s.text_color(|| theme().foreground).bg(|| theme().muted.opacity(0.55)) }
                })
                .active(|s| s.bg(|| theme().border.opacity(0.7)))
                .focus_visible(|s| s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(1.0)))
                .test_id(&test_key)
                .accessibility_label(move || Some(spoken.clone()))
                .on_press(move || on_select(pick_target.clone()))
                .child(lead)
                .child(
                    label(move || title_shared.clone(), Type::Meta)
                        .style_when(move || is_selected, |s| s.font_weight(STRONG))
                        .number_of_lines(1_u32)
                        .flex_shrink(1.0)
                        .min_w(px(0.0)),
                )
                .child(close_btn)
        });

    let tab_list = base_tabs()
        .orientation(Some(Axis::Horizontal))
        .accessibility_label("Session panes")
        .indicator_style(|s| s.top(px(0.0)).bottom(px(0.0)).rounded(|| corner(Corner::Small)).bg(|| theme().muted))
        .flex_row()
        .items_center()
        .gap_1()
        .children(tabs);

    let sep = (!compact()).then(|| {
        view()
            .w(px(1.0))
            .h(px(16.0))
            .mx_0p5()
            .flex_shrink_0()
            .bg(|| theme().border.opacity(0.75))
            .pointer_events(PointerEvents::None)
    });

    view()
        .flex_row()
        .items_center()
        .gap_1()
        .flex_shrink(2.0)
        .min_w(px(0.0))
        .window_drag(false)
        .test_id("rex-pane-tabs")
        .child(sep)
        .child(scroll().horizontal().flex_shrink(1.0).min_w(px(0.0)).label("Session panes").child(tab_list))
        .child(add_btn)
}

/// Builds the mobile `•••` pane menu sections (session pane switcher plus pane actions, including
/// **Continue in Alton** so the handoff action stays reachable without crowding narrow phone chrome).
pub(super) fn mobile_pane_menu_items(panes: &[RexPaneRow], active_block: &str, loading: bool) -> Vec<MenuButtonItem> {
    let titles = disambiguate_pane_titles(panes);
    let mut sections = Vec::new();
    if !panes.is_empty() {
        let entries = panes.iter().zip(titles).enumerate().map(|(i, (pane, title))| {
            MenuButtonItem::new(format!("pane:{i}"), title).checked(pane.target.block_id == active_block)
        });
        sections.push(MenuButtonItem::section("Panes", entries).single_selection(true));
    }
    sections.push(MenuButtonItem::section(
        "Actions",
        vec![
            MenuButtonItem::new("act:continue", "Continue in Alton").icon("arrow.up.right.square"),
            MenuButtonItem::new("act:add", "New pane").icon("plus"),
            MenuButtonItem::new("act:reconnect", "Reconnect terminal stream").icon("arrow.clockwise").disabled(loading),
            MenuButtonItem::new("act:close", "Close this pane").icon("xmark").destructive(true),
        ],
    ));
    sections
}

#[allow(clippy::too_many_arguments)]
fn detail_context_strip(
    desk: Desk,
    host: Host,
    open: Open,
    target: RexTarget,
    snapshot: Option<RexPaneSnapshot>,
    loading: bool,
    live: bool,
    copied: Signal<bool>,
    adding_pane: Memo<bool>,
    session_tabs: Memo<Vec<RexPaneRow>>,
    on_add_pane: Rc<dyn Fn()>,
    on_close_pane: Rc<dyn Fn(RexTarget)>,
) -> View {
    let pwd_shared =
        snapshot
            .as_ref()
            .and_then(|s| {
                s.pwd.as_deref().map(clean_rex_pwd).filter(|p| !p.is_empty()).map(|p| host.written(&p)).or_else(|| {
                    s.title.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(|t| t.to_owned().into())
                })
            })
            .unwrap_or_default();

    let copy_fallback = snapshot.as_ref().map(|s| s.output.trim_end_matches('\n').to_owned()).unwrap_or_default();
    let has_fallback = !copy_fallback.is_empty();
    let has_output = move || has_fallback || host.rex_stream_ready();
    let on_copy = move || {
        let text = host.rex_terminal_text().unwrap_or_else(|| copy_fallback.clone());
        if !text.is_empty() {
            drop(set_clipboard_text(text));
            copied.set(true);
            set_timeout(std::time::Duration::from_millis(1500), move || {
                let _ = copied.try_set(false);
            });
        }
    };

    let continue_target = target.clone();
    let continue_snap = snapshot;
    let on_continue: Rc<dyn Fn()> = Rc::new(move || {
        let latest_target = untracked(|| open.picked())
            .filter(|(h, t)| *h == host && t.key() == continue_target.key())
            .map(|(_, t)| t)
            .unwrap_or_else(|| continue_target.clone());
        continue_in_alton(desk, host, open, &latest_target, continue_snap.as_ref());
    });

    let refresh_target = target.clone();
    let on_reconnect: Rc<dyn Fn()> = Rc::new(move || {
        host.rex_refresh_stream(
            refresh_target.host_id.clone(),
            refresh_target.session_id.clone(),
            refresh_target.block_id.clone(),
            Some(DEFAULT_READ_LINES),
        );
    });

    let close_target = target.clone();
    let on_close_active: Rc<dyn Fn()> = Rc::new(move || on_close_pane(close_target.clone()));
    let on_pick_pane: Rc<dyn Fn(RexTarget)> = Rc::new(move |picked| open.pick(desk, host, picked));

    context_strip_view(
        live && !loading,
        pwd_shared,
        loading,
        copied,
        move || adding_pane.get(),
        has_output,
        on_copy,
        on_continue,
        on_reconnect,
        target.block_id,
        session_tabs,
        on_pick_pane,
        on_add_pane,
        on_close_active,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn context_strip_view(
    show_live: bool,
    pwd_shared: SharedString,
    loading: bool,
    copied: Signal<bool>,
    adding_pane: impl Fn() -> bool + Copy + 'static,
    has_output: impl Fn() -> bool + Copy + 'static,
    on_copy: impl Fn() + 'static,
    on_continue: Rc<dyn Fn()>,
    on_reconnect: Rc<dyn Fn()>,
    active_block: String,
    session_tabs: Memo<Vec<RexPaneRow>>,
    on_pick_pane: Rc<dyn Fn(RexTarget)>,
    on_add_pane: Rc<dyn Fn()>,
    on_close_pane: Rc<dyn Fn()>,
) -> View {
    let live_chip = show_live.then(|| {
        view()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .child(view().size(px(6.0)).rounded_full().bg(|| ink(Ink::Live)))
            .child(label("Live", Type::Micro).text_color(|| theme().muted_foreground))
    });

    let pwd_el = (!pwd_shared.is_empty())
        .then(|| path_line(move || pwd_shared.clone()).test_id("rex-context-pwd").flex_1().min_w(px(0.0)));

    let copy_btn = small_icon_button_of(
        move || if copied.get() { Icon::Check } else { Icon::Copy },
        move || SharedString::from(if copied.get() { "Copied" } else { "Copy terminal output" }),
    )
    .style_when(move || copied.get(), |s| s.text_color(|| ink(Ink::Success)))
    .test_id("rex-copy-output")
    .disabled(move || !has_output())
    .on_press(on_copy);

    let desktop_continue = on_continue.clone();
    let continue_btn = is_desktop().then(move || {
        icon_text_button(Variant::Ghost, Size::Xs, Icon::MessageForward, "Continue")
            .accessibility_label(|| Some("Continue in Alton".into()))
            .child(hint_on("Continue in Alton", Placement::Bottom))
            .test_id("rex-continue-alton")
            .on_press(move || desktop_continue())
    });

    let desktop_reconnect = on_reconnect.clone();
    let refresh_btn = is_desktop().then(move || {
        small_icon_button(Icon::Refresh, || "Reconnect terminal stream".into())
            .test_id("rex-refresh-pane")
            .disabled(move || loading)
            .on_press(move || desktop_reconnect())
    });

    let tablet_add = on_add_pane.clone();
    let tablet_add_btn = (!is_desktop()).then(move || {
        when(panes, move || {
            let on_add = tablet_add.clone();
            small_icon_button(Icon::Plus, || "New pane".into())
                .disabled(adding_pane)
                .test_id("rex-pane-add")
                .on_press(move || on_add())
        })
    });

    let mobile_panes_menu = (!is_desktop()).then(move || {
        let trigger = view()
            .size(px(small()))
            .items_center()
            .justify_center()
            .rounded(|| corner(Corner::Small))
            .text_color(|| theme().muted_foreground)
            .child(icon_of(|| Icon::More, 16.0));
        let active_block_for_items = active_block;
        system_menu(
            || "Pane actions".into(),
            move || {
                let panes = session_tabs.get();
                mobile_pane_menu_items(&panes, &active_block_for_items, loading)
            },
            move |picked| {
                if let Some(rest) = picked.strip_prefix("pane:")
                    && let Ok(index) = rest.parse::<usize>()
                    && let Some(pane) = session_tabs.with_untracked(|all| all.get(index).cloned())
                {
                    on_pick_pane(pane.target);
                } else if picked == "act:continue" {
                    on_continue();
                } else if picked == "act:add" {
                    on_add_pane();
                } else if picked == "act:reconnect" {
                    on_reconnect();
                } else if picked == "act:close" {
                    on_close_pane();
                }
            },
            trigger,
        )
        .test_id("rex-mobile-panes-menu")
    });

    let pad_x = if is_desktop() { 18.0 } else { 12.0 };
    let strip = view()
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px(px(pad_x))
        .border_b_1()
        .border_color(|| theme().border.opacity(0.65));
    let strip = if is_desktop() { strip.py_1p5() } else { strip.py_1() };
    strip
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .child(live_chip)
                .child(pwd_el),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .flex_shrink_0()
                .gap_1()
                .child(continue_btn)
                .child(copy_btn)
                .child(refresh_btn)
                .child(tablet_add_btn)
                .child(mobile_panes_menu),
        )
}

/// Callbacks wired into [`blocked_attention_banner`] so the banner remains pure and testable.
#[derive(Clone)]
pub(super) struct AttentionCallbacks {
    pub on_write_raw: Rc<dyn Fn(&str)>,
    pub on_send_reply: Rc<dyn Fn(String)>,
    pub on_select_choice: Rc<dyn Fn(&PromptAction)>,
    pub on_focus_terminal: Rc<dyn Fn()>,
    pub on_dismiss: Rc<dyn Fn()>,
}

/// Mode-driven attention banner shown under the context strip when OSC 7501 reports `blocked`.
///
/// Never synthesizes blind `Yes` (`y\r`) / `No` (`n\r`) buttons:
/// - [`BlockedMode::Auth`] focuses the live PTY directly (keeps secrets out of plaintext inputs).
/// - [`BlockedMode::VerifiedChoices`] shows exact-key confirmation pills parsed from the active
///   bottom prompt, plus a toggle to compose a free-text reply.
/// - [`BlockedMode::OpenReply`] provides a native Reply composer (`Call::RexSend`) + `Esc` / `^C`.
pub(super) fn blocked_attention_banner(caption: String, mode: BlockedMode, callbacks: AttentionCallbacks) -> View {
    let desktop = is_desktop();
    let btn_size = if desktop { Size::Sm } else { Size::Md };
    let input_height = if desktop { 32.0 } else { 40.0 };
    let force_reply = signal(false);
    let reply_draft = signal(String::new());

    let dismiss_cb = callbacks.on_dismiss.clone();
    let header = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            label(caption, if desktop { Type::Step } else { Type::Body })
                .test_id("rex-attention-prompt")
                .font_weight(STRONG)
                .number_of_lines(if desktop { 2_u32 } else { 3 })
                .flex_1()
                .min_w(px(0.0))
                .text_color(|| ink(Ink::AttentionText)),
        )
        .child(
            small_icon_button(Icon::Close, || "Dismiss attention banner".into())
                .test_id("rex-attention-dismiss")
                .on_press(move || dismiss_cb()),
        );

    let mode_for_body = mode;
    let body = dynamic(move || {
        let show_composer = match &mode_for_body {
            BlockedMode::Auth => false,
            BlockedMode::OpenReply => true,
            BlockedMode::VerifiedChoices { .. } => force_reply.get(),
        };

        if matches!(mode_for_body, BlockedMode::Auth) {
            let focus_cb = callbacks.on_focus_terminal.clone();
            let cancel_cb = callbacks.on_write_raw.clone();
            return view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    button(Variant::Primary, btn_size, "Type in terminal")
                        .test_id("rex-auth-focus")
                        .on_press(move || focus_cb()),
                )
                .child(
                    button(Variant::Danger, btn_size, "Cancel (^C)")
                        .test_id("rex-quick-ctrl-c")
                        .accessibility_label(|| Some("Cancel with Control C".into()))
                        .on_press(move || cancel_cb("\u{0003}")),
                );
        }

        if let BlockedMode::VerifiedChoices { ref options } = mode_for_body
            && !show_composer
        {
            let mut row = view().flex_row().flex_wrap().items_center().gap_2();
            for (idx, opt) in options.iter().enumerate() {
                let select_cb = callbacks.on_select_choice.clone();
                let action = opt.action.clone();
                let title = if opt.label.starts_with("Send ") {
                    opt.label.clone()
                } else {
                    format!("{} \u{00b7} {}", opt.key_label, opt.label)
                };
                let spoken = SharedString::from(opt.spoken.clone());
                let variant = if opt.is_primary { Variant::Primary } else { Variant::Default };
                row = row.child(
                    button(variant, btn_size, title)
                        .test_id(&format!("rex-choice-{idx}"))
                        .accessibility_label(move || Some(spoken.clone()))
                        .on_press(move || select_cb(&action)),
                );
            }
            let esc_cb = callbacks.on_write_raw.clone();
            let ctrl_c_cb = callbacks.on_write_raw.clone();
            return row
                .child(
                    button(Variant::Ghost, btn_size, "Reply\u{2026}")
                        .test_id("rex-reply-toggle")
                        .on_press(move || force_reply.set(true)),
                )
                .child(
                    button(Variant::Ghost, btn_size, "Esc")
                        .test_id("rex-quick-esc")
                        .accessibility_label(|| Some("Send Escape".into()))
                        .on_press(move || esc_cb("\x1b")),
                )
                .child(
                    button(Variant::Danger, btn_size, "Ctrl+C")
                        .test_id("rex-quick-ctrl-c")
                        .accessibility_label(|| Some("Send Control C".into()))
                        .on_press(move || ctrl_c_cb("\u{0003}")),
                );
        }

        let send_submit = callbacks.on_send_reply.clone();
        let submit_reply = Rc::new(move || {
            let text = reply_draft.get_untracked();
            if text.trim().is_empty() {
                return;
            }
            reply_draft.set(String::new());
            send_submit(text);
        });
        let submit_enter = submit_reply.clone();
        let submit_btn = submit_reply;

        let composer = view()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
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
                            .test_id("rex-reply-input")
                            .value(move || reply_draft.get())
                            .placeholder("Reply to pane\u{2026}")
                            .on_change(move |text: &str| reply_draft.set(text.to_owned()))
                            .on_submit(move |_: &str| submit_enter())
                            .text_size(px(14.0))
                            .text_color(|| theme().foreground),
                    ),
            )
            .child(
                button(Variant::Primary, btn_size, "Send")
                    .test_id("rex-reply-send")
                    .disabled(move || reply_draft.with(|s| s.trim().is_empty()))
                    .on_press(move || submit_btn()),
            );

        let back_to_choices = matches!(mode_for_body, BlockedMode::VerifiedChoices { .. }).then(|| {
            button(Variant::Ghost, Size::Xs, "Choices")
                .test_id("rex-choices-toggle")
                .on_press(move || force_reply.set(false))
        });
        let esc_cb = callbacks.on_write_raw.clone();
        let ctrl_c_cb = callbacks.on_write_raw.clone();
        let keys_row = view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .child(back_to_choices)
            .child(
                button(Variant::Ghost, Size::Xs, "Esc")
                    .test_id("rex-quick-esc")
                    .accessibility_label(|| Some("Send Escape".into()))
                    .on_press(move || esc_cb("\x1b")),
            )
            .child(
                button(Variant::Danger, Size::Xs, "Ctrl+C")
                    .test_id("rex-quick-ctrl-c")
                    .accessibility_label(|| Some("Send Control C".into()))
                    .on_press(move || ctrl_c_cb("\u{0003}")),
            );

        view().gap_2().w_full().child(composer).child(keys_row)
    });

    view()
        .flex_shrink_0()
        .py_2()
        .px(px(if desktop { 18.0 } else { 12.0 }))
        .gap_2()
        .border_b_1()
        .border_color(|| ink(Ink::Attention).opacity(0.35))
        .bg(|| ink(Ink::AttentionWash))
        .test_id("rex-attention-banner")
        .child(header)
        .child(body)
}

fn empty_state_with_action(
    says: impl Into<SharedString>,
    action_title: &'static str,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let says: SharedString = says.into();
    view()
        .flex_1()
        .py_8()
        .px_6()
        .gap_3()
        .items_center()
        .justify_center()
        .child(
            label(move || says.clone(), Type::Meta).text_center().text_pretty().text_color(|| theme().muted_foreground),
        )
        .child(button(Variant::Default, Size::Sm, action_title).on_press(on_press))
        .into_element()
}

pub(super) fn terminal_url_at(line: &str, offset: usize) -> Option<&str> {
    let start = line.to_ascii_lowercase().rmatch_indices("http").find_map(|(i, _)| {
        if i > offset {
            return None;
        }
        crate::ui::is_safe_http_url(line[i..].split_whitespace().next()?).then_some(i)
    })?;
    let mut url =
        line[start..].split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`')).next()?;
    loop {
        url = url.trim_end_matches(['.', ',', ';', ':', '!', '?']);
        let close = url.chars().next_back()?;
        let open = match close {
            ')' => '(',
            ']' => '[',
            '}' => '{',
            _ => break,
        };
        if url.matches(open).count() >= url.matches(close).count() {
            break;
        }
        url = &url[..url.len() - 1];
    }
    (offset < start + url.len() && crate::ui::is_safe_http_url(url)).then_some(url)
}
