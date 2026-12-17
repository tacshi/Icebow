//! Settings → Plugins: visual plugin capability overview, one-tap agent plugin creator with starter
//! recipes, stdio MCP server quick-connect (`Call::AddMcpPlugin`), local folder installer, and
//! installed plugin management (health scorecards, Stage shortcuts, config fields, Keychain secrets).

use std::{collections::BTreeMap, rc::Rc};

use icebow_proto::{
    BuiltInPlugin, Call, CanvasScope, MAX_PINNED_DOCK_ITEMS, PluginConfigField, PluginConfigKind, PluginDockItem,
    PluginScheduleSummary, PluginSecretStatus, PluginSourceKind, PluginSummary, PluginTier,
};
use nsh_base::{input, theme};
use nsh_core::{color::rgb, file_dialog::OpenDialog, prelude::*};
use serde_json::Value;

use super::workspace::{Open, called, per_computer};
use crate::{
    desk::Desk,
    host::Host,
    stage::SurfaceId,
    ui::{
        Corner, Ink, NavFocusable, Pick, PickStyle, STRONG, SegmentedStyle, Size, Type, Variant, button, corner,
        fingers, group_of, ink, label, mono, note, pick, plugin_install_bar, plugin_scorecard_strip,
        plugin_secret_field, plugin_source_card, plugin_update_box, pressable, quiet_kept_field, row_button, rule,
        segmented, setting, spaced, toggle,
    },
};

const ADD_MCP: &str = "mcp";
const ADD_FOLDER: &str = "folder";

/// Computes the next `pinned_dock` list after toggling `key`, returning `None` when `key` is not
/// pinned and `MAX_PINNED_DOCK_ITEMS` are already pinned.
fn toggle_pin_key(current: &[String], key: &str) -> Option<Vec<String>> {
    if current.iter().any(|existing| existing == key) {
        return Some(current.iter().filter(|existing| existing.as_str() != key).cloned().collect());
    }
    if current.len() >= MAX_PINNED_DOCK_ITEMS {
        return None;
    }
    let mut next = current.to_vec();
    next.push(key.to_owned());
    Some(next)
}

const STARTERS: &[(&str, &str)] = &[
    (
        "\u{2726} @linear: issue lookup",
        "Create an Icebow plugin (`icebow-plugin.json`) that adds a `@linear:` live context source so I can reference \
         Linear issues inline, stores `LINEAR_API_KEY` in the host Keychain, tests it, and proposes it with `propose_plugin`.",
    ),
    (
        "\u{2726} Deploy Stage canvas",
        "Create an Icebow plugin (`icebow-plugin.json`) with an interactive offline Right Stage Canvas dashboard showing \
         git branch/deploy status and quick actions, tests it, and proposes it with `propose_plugin`.",
    ),
    (
        "\u{2726} Morning CI schedule",
        "Create an Icebow plugin (`icebow-plugin.json`) with a durable morning schedule that checks open PR CI health \
         and posts a summary card when checks fail, tests it, and proposes it with `propose_plugin`.",
    ),
    (
        "\u{2726} /release-notes",
        "Create a declarative Icebow plugin (`icebow-plugin.json`) that adds a `/release-notes` spell command summarizing \
         commits since the latest tag into clean user-facing notes, and proposes it with `propose_plugin`.",
    ),
];

const DEFAULT_CREATOR_PROMPT: &str = "Help me create an Icebow host plugin (`icebow-plugin.json`). Ask what `/spells`, \
    `@prefix:` context chips, Right Stage Canvas, MCP bridge, or background schedule I want, scaffold and test it, \
    and install it via `propose_plugin`.";

/// Converts a human plugin name or command into a valid `1..=40` char Icebow plugin id (`[a-z][a-z0-9_-]*`).
pub(crate) fn slugify_plugin_id(name: &str, command: &[String]) -> String {
    let seed = if !name.trim().is_empty() {
        name.trim()
    } else {
        command
            .iter()
            .rev()
            .find(|tok| !tok.starts_with('-'))
            .map_or("mcp-plugin", String::as_str)
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("mcp-plugin")
    };
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in seed.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if (ch == '-' || ch == '_' || ch == ' ' || ch == '.' || ch == '@') && !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 40 {
            break;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        return "mcp-plugin".to_owned();
    }
    if !out.as_bytes()[0].is_ascii_lowercase() {
        out = format!("p-{out}");
        out.truncate(40);
        while out.ends_with('-') {
            out.pop();
        }
    }
    out
}

/// Splits a command line string into argv tokens, honoring single and double quotes.
pub(crate) fn split_command_line(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch == '\\' => {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            }
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

fn capability_tile(tag: &'static str, tag_hex: u32, title: &'static str, detail: &'static str) -> View {
    let accent = rgb(tag_hex);
    view()
        .flex_1()
        .min_w(px(132.0))
        .p_3()
        .gap_1()
        .rounded(|| corner(Corner::Medium))
        .bg(|| theme().muted.opacity(0.5))
        .child(mono(tag, Type::Micro).font_weight(STRONG).text_color(move || accent))
        .child(label(title, Type::Step).font_weight(FontWeight::MEDIUM))
        .child(label(detail, Type::Micro).text_color(|| theme().muted_foreground))
}

fn built_in_capability_pills(p: &BuiltInPlugin) -> Vec<AnyElement> {
    let mut pills: Vec<AnyElement> = Vec::new();
    for prefix in &p.sources {
        pills.push(capability_badge(format!("@{prefix}:"), Some(0x16A34A)).into_element());
    }
    for cmd in &p.commands {
        pills.push(capability_badge(format!("/{cmd}"), Some(0x3B82F6)).into_element());
    }
    for canvas in &p.canvases {
        pills.push(capability_badge(format!("Stage: {canvas}"), Some(0xD97706)).into_element());
    }
    if !p.tools.is_empty() {
        let unit = if p.tools.len() == 1 { "tool" } else { "tools" };
        pills.push(capability_badge(format!("{} {unit}", p.tools.len()), Some(0x8B5CF6)).into_element());
    }
    if !p.skills.is_empty() {
        let unit = if p.skills.len() == 1 { "skill" } else { "skills" };
        pills.push(capability_badge(format!("{} {unit}", p.skills.len()), Some(0x0D9488)).into_element());
    }
    if !p.schedules.is_empty() {
        let unit = if p.schedules.len() == 1 { "schedule" } else { "schedules" };
        pills.push(capability_badge(format!("{} {unit}", p.schedules.len()), None).into_element());
    }
    if !p.secrets.is_empty() {
        pills.push(capability_badge("Keychain".to_owned(), None).into_element());
    }
    pills
}

fn capability_badge(text_str: String, hex: Option<u32>) -> View {
    let shared = SharedString::from(text_str);
    let base = view().px_2().py_0p5().rounded(|| corner(Corner::Small));
    match hex {
        Some(c) => base
            .bg(move || rgb(c).opacity(0.13))
            .child(label(shared, Type::Micro).font_weight(FontWeight::MEDIUM).text_color(move || rgb(c))),
        None => base
            .bg(|| theme().muted)
            .child(label(shared, Type::Micro).font_weight(FontWeight::MEDIUM).text_color(|| theme().muted_foreground)),
    }
}

fn mcp_text_field(
    value: Signal<String>,
    placeholder: &'static str,
    a11y: &'static str,
    code_font: bool,
) -> impl IntoElement {
    let size = if fingers() { 16.0 } else { 13.5 };
    input()
        .value(move || value.get())
        .on_change(move |t: &str| value.set(t.to_owned()))
        .auto_capitalize(AutoCapitalize::None)
        .auto_correct(false)
        .placeholder(placeholder)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(a11y)
        .w_full()
        .min_w_0()
        .h(px(34.0))
        .px_2p5()
        .text_size(px(size))
        .style_when(move || code_font, |s| s.font_family("ui-monospace"))
        .rounded(|| corner(Corner::Small))
        .bg(|| theme().muted.opacity(0.55))
}

pub(super) fn page(desk: Desk, open: Open) -> impl IntoElement {
    per_computer(desk, open, move |host, open| plugins_on(desk, host, open).into_element())
}

fn plugins_on(desk: Desk, host: Host, open: Open) -> impl IntoElement {
    host.look_settings();
    let where_at = called(host);
    let supported = move || host.settings().is_some_and(|s| s.supports_plugins);
    let unsupported_note = move || {
        SharedString::from(match host.settings() {
            None => format!("Asking {where_at} about its plugins\u{2026}"),
            Some(_) => format!("Icebow on {where_at} is too old for plugins. Update it there."),
        })
    };
    view()
        .child(when(move || !supported(), move || note(unsupported_note.clone())))
        .child(when(supported, move || plugins_body(desk, host, open)))
}

fn remove_plugin_button(
    plugin_id: &str,
    expanded: Signal<Option<String>>,
    on_remove: impl Fn(String) + 'static,
) -> impl IntoElement {
    let pid_remove = stored(plugin_id.to_owned());
    let on_remove = Rc::new(on_remove);
    let on_remove_nav = Rc::clone(&on_remove);
    row_button("Remove", true)
        .test_id(&format!("settings-plugin-remove-{plugin_id}"))
        .on_press(move || {
            // Read the owner-scoped `Stored` id BEFORE collapsing `expanded`, because setting
            // `expanded` to `None` immediately disposes the `when(is_open, ...)` owner that owns it.
            let plugin = pid_remove.get();
            expanded.set(None);
            on_remove(plugin);
        })
        .nav_focus_in_trap(2, 180, false, move || {
            let plugin = pid_remove.get();
            expanded.set(None);
            on_remove_nav(plugin);
            true
        })
}

fn plugins_body(desk: Desk, host: Host, open: Open) -> impl IntoElement {
    let host_label = called(host);
    let plugins = move || host.settings().map(|s| s.plugins).unwrap_or_default();
    let built_ins = move || host.settings().map(|s| s.built_in_plugins).unwrap_or_default();
    let expanded: Signal<Option<String>> = signal(None);
    let installing: Signal<Option<String>> = signal(None);
    let checking_updates = signal(false);
    let previewing_update: Signal<Option<String>> = signal(None);
    let applying_update: Signal<Option<String>> = signal(None);
    let add_mode: Signal<&'static str> = signal(ADD_MCP);
    let install_path = signal(String::new());
    let mcp_name = signal(String::new());
    let mcp_command = signal(String::new());
    let mcp_secret = signal(String::new());

    effect(move || {
        let installed = plugins();
        let failed = desk.trouble().is_some();
        if let Some(pending) = installing.get_untracked()
            && (failed || installed.iter().any(|p| p.id == pending))
        {
            installing.set(None);
        }
        if checking_updates.get_untracked() {
            checking_updates.set(false);
        }
        if let Some(pid) = applying_update.get_untracked()
            && (failed || installed.iter().find(|p| p.id == pid).is_some_and(|p| p.update.is_none()))
        {
            applying_update.set(None);
        }
    });

    effect(move || {
        let preview = host.plugin_update_preview();
        let failed = desk.trouble().is_some();
        if let Some(pid) = previewing_update.get_untracked()
            && (failed || preview.as_ref().is_some_and(|p| p.plugin == pid))
        {
            previewing_update.set(None);
        }
    });

    let start_creator_chat = move |prompt: &'static str| {
        batch(|| {
            host.close_session();
            desk.show(&host);
        });
        desk.drafts().draft().set(prompt.to_owned());
        open.set(None);
    };

    // 1. Visual capability anatomy tiles
    let runs_on_note = SharedString::from(format!("Runs once on {host_label} \u{00b7} works from desktop & phone"));
    let anatomy = view()
        .gap_2p5()
        .mb_5()
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_baseline()
                .justify_between()
                .gap_1()
                .child(label("What plugins add to Icebow", Type::Step).font_weight(STRONG))
                .child(label(runs_on_note, Type::Micro).text_color(|| theme().muted_foreground)),
        )
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(capability_tile("/spells", 0x3B82F6, "Slash commands", "Reusable prompt workflows"))
                .child(capability_tile("@prefix:", 0x16A34A, "Live context chips", "@linear:, @sentry:, docs"))
                .child(capability_tile("Stage Canvas", 0xD97706, "Interactive panels", "Dashboards & custom tools"))
                .child(capability_tile("Schedules & MCP", 0x8B5CF6, "Background & tools", "Cron checks & Keychain")),
        );

    // 2. Primary Creation Hero: Build with an Agent
    let starter_chips: Vec<AnyElement> = STARTERS
        .iter()
        .copied()
        .enumerate()
        .map(|(idx, (caption, prompt))| {
            button(Variant::Soft, Size::Xs, caption)
                .on_press(move || start_creator_chat(prompt))
                .nav_focus_in_trap(2, (70 + idx * 5) as u16, false, move || {
                    start_creator_chat(prompt);
                    true
                })
                .into_element()
        })
        .collect();

    let creator_card = view()
        .mb_6()
        .p_4()
        .gap_3()
        .rounded(|| corner(Corner::Large))
        .border_1()
        .border_color(|| theme().border.opacity(0.65))
        .bg(|| theme().muted.opacity(0.28))
        .test_id("plugins-creator-card")
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_start()
                .justify_between()
                .gap_3()
                .child(
                    view()
                        .flex_1()
                        .min_w(px(200.0))
                        .gap_1()
                        .child(label("Create a plugin with an agent", Type::Body).font_weight(STRONG))
                        .child(note(
                            "Describe what you want \u{2014} the agent scaffolds icebow-plugin.json, tests it, and shows a one-tap install card.",
                        )),
                )
                .child(
                    button(Variant::Primary, Size::Sm, "+ New plugin chat")
                        .test_id("plugins-new-chat")
                        .on_press(move || start_creator_chat(DEFAULT_CREATOR_PROMPT))
                        .nav_focus_ring_in_trap_when(2, 60, false, || true, move || {
                            start_creator_chat(DEFAULT_CREATOR_PROMPT);
                            true
                        }),
                ),
        )
        .child(
            view()
                .gap_1p5()
                .child(
                    label("STARTERS", Type::Micro)
                        .font_weight(STRONG)
                        .text_color(|| theme().muted_foreground),
                )
                .child(view().flex_row().flex_wrap().gap_1p5().children(starter_chips)),
        );

    // 3. Add an existing MCP server, local folder, or remote GitHub/HTTPS plugin
    let submit_source = move || {
        let raw = install_path.get_untracked().trim().to_owned();
        if raw.is_empty() {
            return;
        }
        install_path.set(String::new());
        host.command(Call::AddPlugin { path: raw });
    };

    let install_section = dynamic(move || {
        if host.elsewhere() {
            return view()
                .mb_6()
                .gap_2p5()
                .child(label("Install from GitHub or URL", Type::Step).font_weight(STRONG))
                .child(
                    plugin_source_card()
                        .child(plugin_install_bar(
                            install_path,
                            "github:owner/repo[:subdir] or https://.../release.json",
                            submit_source,
                            None,
                        ))
                        .child(note(
                            "Install a release package directly onto this computer from GitHub or an HTTPS release manifest.",
                        )),
                )
                .into_element();
        }

        let submit_mcp = move || {
            let command = split_command_line(&mcp_command.get_untracked());
            if command.is_empty() {
                return;
            }
            let raw_name = mcp_name.get_untracked().trim().to_owned();
            let id = slugify_plugin_id(&raw_name, &command);
            let name = (!raw_name.is_empty()).then_some(raw_name);
            let mut secret_env = BTreeMap::new();
            let raw_sec = mcp_secret.get_untracked().trim().to_owned();
            if !raw_sec.is_empty() {
                secret_env.insert(raw_sec.clone(), raw_sec.to_ascii_lowercase());
            }
            mcp_name.set(String::new());
            mcp_command.set(String::new());
            mcp_secret.set(String::new());
            host.command(Call::AddMcpPlugin { id, name, command, env: BTreeMap::new(), secret_env });
        };

        let switcher = segmented(
            "Add plugin source",
            SegmentedStyle::Standard,
            vec![(ADD_MCP, None, "Connect MCP server"), (ADD_FOLDER, None, "From folder or URL")],
            move || add_mode.get(),
            move |next| add_mode.set(next),
        );

        let mcp_box = when(
            move || add_mode.get() == ADD_MCP,
            move || {
                view()
                    .gap_2()
                    .p_3()
                    .rounded(|| corner(Corner::Medium))
                    .border_1()
                    .border_color(|| theme().border.opacity(0.6))
                    .bg(|| theme().card)
                    .test_id("plugins-mcp-form")
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(view().w(px(140.0)).flex_grow(1.0).child(mcp_text_field(
                                mcp_name,
                                "Name (e.g. Sentry)",
                                "MCP plugin name",
                                false,
                            )))
                            .child(view().min_w(px(210.0)).flex_grow(2.0).child(mcp_text_field(
                                mcp_command,
                                "npx -y @sentry/mcp-server",
                                "MCP server command",
                                true,
                            )))
                            .child(view().w(px(148.0)).flex_grow(1.0).child(mcp_text_field(
                                mcp_secret,
                                "Secret ENV key",
                                "Optional secret environment variable",
                                true,
                            )))
                            .child(
                                button(Variant::Soft, Size::Md, "Add")
                                    .test_id("plugins-add-mcp")
                                    .disabled(move || mcp_command.with(|s| s.trim().is_empty()))
                                    .on_press(submit_mcp)
                                    .nav_focus_in_trap_when(
                                        2,
                                        115,
                                        false,
                                        move || !mcp_command.with(|s| s.trim().is_empty()),
                                        move || {
                                            submit_mcp();
                                            true
                                        },
                                    ),
                            ),
                    )
                    .child(note(
                        "Wraps any stdio MCP server into a sandboxed Icebow plugin with OS Keychain secret injection.",
                    ))
            },
        );

        let folder_box = when(
            move || add_mode.get() == ADD_FOLDER,
            move || {
                let browse_clone: Option<Box<dyn Fn()>> = is_desktop().then(|| {
                    Box::new(move || {
                        spawn(async move {
                            let dialog = OpenDialog::folders().title("Select plugin folder").button_label("Select");
                            if let Ok(Some(mut folders)) = pick_paths(dialog).await
                                && let Some(chosen) = folders.pop()
                            {
                                install_path.set(chosen.to_string_lossy().into_owned());
                            }
                        });
                    }) as Box<dyn Fn()>
                });
                plugin_source_card()
                    .child(plugin_install_bar(
                        install_path,
                        "/path/to/plugin, github:owner/repo, or https://.../release.json",
                        submit_source,
                        browse_clone,
                    ))
                    .child(note(
                        "Point at a local folder containing icebow-plugin.json, a GitHub repo (github:owner/repo[:subdir]), or an HTTPS release.json.",
                    ))
            },
        );

        view()
            .mb_6()
            .gap_2p5()
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(label("Add an existing server, folder, or URL", Type::Step).font_weight(STRONG))
                    .child(switcher),
            )
            .child(mcp_box)
            .child(folder_box)
            .into_element()
    });

    // 4. Installed plugins list with capability pills and Stage quick-open
    let render_plugin = move |plugin: ReadSignal<PluginSummary>, _| {
        let id = plugin.with_untracked(|p| p.id.clone());
        let id_stored = stored(id.clone());
        let is_open = move || expanded.with(|cur| cur.as_deref() == Some(id_stored.get().as_str()));
        let toggle_open = move || {
            let pid = id_stored.get();
            expanded.update(|cur| {
                if cur.as_deref() == Some(pid.as_str()) {
                    *cur = None;
                } else {
                    *cur = Some(pid);
                }
            });
        };

        let title = move || plugin.with(|p| SharedString::from(format!("{} \u{00b7} v{}", p.name, p.version)));
        let summary = move || {
            plugin.with(|p| {
                let tier = match p.tier {
                    PluginTier::Declarative => "Declarative",
                    PluginTier::Subprocess if p.sandboxed => "Sandboxed",
                    PluginTier::Subprocess => "Subprocess",
                    PluginTier::Mcp if p.sandboxed => "MCP Bridge \u{00b7} Sandboxed",
                    PluginTier::Mcp => "MCP Bridge",
                    PluginTier::Unknown => "Plugin",
                };
                let origin = if p.built_in { "Built-in \u{00b7} " } else { "" };
                let state = if !p.enabled {
                    "Disabled"
                } else if p.scorecard.breaker_open {
                    "Circuit breaker open"
                } else if !p.trouble.is_empty() {
                    "Error"
                } else if p.scorecard.calls_ok > 0 {
                    return SharedString::from(format!("{origin}{tier} \u{00b7} {}ms", p.scorecard.p50_latency_ms));
                } else if p.running {
                    "Running"
                } else {
                    "Enabled"
                };
                SharedString::from(format!("{origin}{tier} \u{00b7} {state}"))
            })
        };

        let dot_color = move || {
            plugin.with(|p| {
                if !p.enabled {
                    theme().muted_foreground.opacity(0.45)
                } else if p.scorecard.breaker_open || !p.trouble.is_empty() {
                    theme().destructive
                } else {
                    ink(Ink::Live)
                }
            })
        };

        let badges = dynamic(move || {
            let p = plugin.get();
            let mut pills: Vec<AnyElement> = Vec::new();
            if p.enabled {
                for src in &p.sources {
                    pills.push(capability_badge(format!("@{}:", src.prefix), Some(0x16A34A)).into_element());
                }
                for cmd in &p.commands {
                    pills.push(capability_badge(format!("/{}", cmd.name), Some(0x3B82F6)).into_element());
                }
                for canvas in &p.canvases {
                    pills.push(capability_badge(format!("Stage: {canvas}"), Some(0xD97706)).into_element());
                }
                if !p.tools.is_empty() {
                    let unit = if p.tools.len() == 1 { "tool" } else { "tools" };
                    pills.push(capability_badge(format!("{} {unit}", p.tools.len()), Some(0x8B5CF6)).into_element());
                }
                if !p.skills.is_empty() {
                    let unit = if p.skills.len() == 1 { "skill" } else { "skills" };
                    pills.push(capability_badge(format!("{} {unit}", p.skills.len()), Some(0x0D9488)).into_element());
                }
                if !p.schedules.is_empty() {
                    let unit = if p.schedules.len() == 1 { "schedule" } else { "schedules" };
                    pills.push(capability_badge(format!("{} {unit}", p.schedules.len()), None).into_element());
                }
            } else if let Some(catalog_entry) = built_ins().into_iter().find(|b| b.id == p.id) {
                pills = built_in_capability_pills(&catalog_entry);
                if !p.secrets.is_empty() {
                    pills.pop();
                }
            }
            if !p.secrets.is_empty() {
                let all_set = p.secrets.iter().all(|s| s.configured);
                let text =
                    if all_set { "Keychain: set \u{2713}".to_owned() } else { "Keychain: needs secret".to_owned() };
                pills.push(capability_badge(text, None).into_element());
            }
            if let Some(upd) = &p.update {
                let text = if upd.modified_locally {
                    format!("Bundled v{} available", upd.available_version)
                } else {
                    format!("Update v{}", upd.available_version)
                };
                pills.push(capability_badge(text, None).into_element());
            }
            if pills.is_empty() {
                return view().into_element();
            }
            view().flex_row().flex_wrap().gap_1p5().pt_1().children(pills).into_element()
        });

        let row_desc = move || plugin.with(|p| SharedString::from(p.description.clone()));
        let has_row_desc = move || plugin.with(|p| !p.description.is_empty());
        let narrow = crate::ui::compact();

        let header_left = pressable()
            .flex_1()
            .min_w_0()
            .flex_row()
            .items_start()
            .gap_2()
            .py_2p5()
            .test_id(&format!("settings-plugin-{id}"))
            .on_press(toggle_open)
            .nav_focus_in_trap(2, 120, false, move || {
                toggle_open();
                true
            })
            .child(
                view()
                    .w(px(7.0))
                    .h(px(18.0))
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .child(view().size(px(7.0)).rounded_full().bg(dot_color)),
            )
            .child(
                view()
                    .flex_1()
                    .min_w_0()
                    .flex_row()
                    .flex_wrap()
                    .items_baseline()
                    .gap_1p5()
                    .child(label(title, Type::Step).font_weight(STRONG))
                    .child(label(summary, Type::Micro).text_color(|| theme().muted_foreground)),
            );

        let pid_stage = stored(id.clone());
        let make_quick_stage = move || {
            when(
                move || plugin.with(|p| p.enabled && !p.canvases.is_empty()),
                move || {
                    let p_id = pid_stage.get();
                    let p_id_nav = p_id.clone();
                    button(Variant::Soft, Size::Xs, "Open Stage")
                        .on_press(move || {
                            if let Some(slug) = plugin.with_untracked(|p| p.canvases.first().cloned()) {
                                desk.show(&host);
                                open.set(None);
                                desk.stage().open(SurfaceId::canvas_scoped(&CanvasScope::Host, &p_id, &slug));
                            }
                        })
                        .nav_focus_in_trap(2, 130, false, move || {
                            if let Some(slug) = plugin.with_untracked(|p| p.canvases.first().cloned()) {
                                desk.show(&host);
                                open.set(None);
                                desk.stage().open(SurfaceId::canvas_scoped(&CanvasScope::Host, &p_id_nav, &slug));
                            }
                            true
                        })
                },
            )
        };

        let pid_toggle = stored(id.clone());
        let enabled_switch = toggle(
            format!("Enable {id}"),
            move || plugin.with(|p| p.enabled),
            move |on| {
                host.command(Call::SetPluginEnabled { plugin: pid_toggle.get(), enabled: on });
            },
        );

        let header = view().flex_row().items_center().justify_between().gap_2p5().child(header_left).child(
            view()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .child((!narrow).then(make_quick_stage))
                .child(
                    pressable().flex_shrink_0().px_1p5().py_1().on_press(toggle_open).child(
                        label(move || if is_open() { "Hide" } else { "Details" }, Type::Meta)
                            .number_of_lines(1)
                            .text_color(|| theme().muted_foreground),
                    ),
                )
                .child(enabled_switch),
        );

        let row_body =
            view().pl(px(15.0)).pb_2p5().gap_1().child(when(has_row_desc, move || note(row_desc))).child(badges).child(
                narrow.then(move || {
                    when(
                        move || plugin.with(|p| p.enabled && !p.canvases.is_empty()),
                        move || view().pt_1().child(make_quick_stage()),
                    )
                }),
            );

        let trouble = move || plugin.with(|p| SharedString::from(p.trouble.clone()));
        let has_trouble = move || plugin.with(|p| !p.trouble.is_empty());
        let trouble_banner = when(has_trouble, move || {
            view().pb_2().pl(px(15.0)).child(label(trouble, Type::Micro).text_color(|| theme().destructive))
        });

        let secret_host_note = host_label.clone();
        let details = when(is_open, move || {
            let pid = id_stored.get();
            let secret_host_note = secret_host_note.clone();

            let scorecard = when(
                move || plugin.with(|p| p.tier != PluginTier::Declarative),
                move || {
                    plugin_scorecard_strip(
                        move || plugin.with(|p| p.enabled),
                        move || plugin.with(|p| p.running),
                        move || plugin.with(|p| p.sandboxed),
                        move || plugin.with(|p| p.scorecard.clone()),
                    )
                },
            );

            let schedules_row = {
                let schedules = move || plugin.with(|p| p.schedules.clone());
                when(
                    move || !schedules().is_empty(),
                    move || {
                        let one_sched = move |sched: ReadSignal<PluginScheduleSummary>, _| {
                            let line = move || {
                                sched.with(|s| {
                                    let status = if s.last_status.is_empty() { "scheduled" } else { &s.last_status };
                                    SharedString::from(format!(
                                        "Schedule `{}` \u{00b7} {} \u{00b7} {status}",
                                        s.id, s.cadence
                                    ))
                                })
                            };
                            label(line, Type::Micro).tabular_nums().text_color(|| theme().muted_foreground)
                        };
                        view().gap_1().child(each(schedules, |s: &PluginScheduleSummary| s.id.clone(), one_sched))
                    },
                )
            };

            let canvases_row = {
                let pid_canvas = stored(pid.clone());
                let canvases = move || plugin.with(|p| p.canvases.len() > 1);
                when(canvases, move || {
                    let list = move || plugin.with(|p| p.canvases.clone());
                    let one_canvas = move |cid: ReadSignal<String>, _| {
                        let slug = cid.get_untracked();
                        let p_id = pid_canvas.get();
                        let (slug_nav, p_id_nav) = (slug.clone(), p_id.clone());
                        let caption = format!("Open Stage: {slug}");
                        button(Variant::Soft, Size::Xs, caption)
                            .on_press(move || {
                                desk.show(&host);
                                open.set(None);
                                desk.stage().open(SurfaceId::canvas_scoped(&CanvasScope::Host, &p_id, &slug));
                            })
                            .nav_focus_in_trap(2, 140, false, move || {
                                desk.show(&host);
                                open.set(None);
                                desk.stage().open(SurfaceId::canvas_scoped(&CanvasScope::Host, &p_id_nav, &slug_nav));
                                true
                            })
                    };
                    view().flex_row().flex_wrap().items_center().gap_2().child(each(
                        list,
                        |c: &String| c.clone(),
                        one_canvas,
                    ))
                })
            };

            let dock_row = {
                let dock_items = move || plugin.with(|p| p.dock.clone());
                when(
                    move || !dock_items().is_empty(),
                    move || {
                        let one_dock = move |item: ReadSignal<PluginDockItem>, _| {
                            let dock_key = item.with_untracked(PluginDockItem::key);
                            let dock_label = item.with_untracked(|it| it.label.clone());
                            let key_a = dock_key.clone();
                            let key_b = dock_key.clone();
                            let key_c = dock_key.clone();
                            let key_d = dock_key.clone();
                            let is_pinned = move || {
                                host.settings().is_some_and(|s| s.pinned_dock.iter().any(|existing| existing == &key_a))
                            };
                            let at_limit = move || {
                                host.settings().is_some_and(|s| {
                                    s.pinned_dock.len() >= MAX_PINNED_DOCK_ITEMS
                                        && !s.pinned_dock.iter().any(|existing| existing == &key_b)
                                })
                            };
                            let toggle_pin = move |key: &str| {
                                let cur = host.settings().map(|s| s.pinned_dock).unwrap_or_default();
                                if let Some(next) = toggle_pin_key(&cur, key) {
                                    host.set("pinned_dock", &next.join(","));
                                }
                            };
                            let caption = move || {
                                if is_pinned() {
                                    SharedString::from(format!("Pinned to dock: {dock_label}"))
                                } else {
                                    SharedString::from(format!("Pin to dock: {dock_label}"))
                                }
                            };
                            button(Variant::Soft, Size::Xs, caption)
                                .disabled(at_limit)
                                .on_press(move || toggle_pin(&key_c))
                                .nav_focus_in_trap(2, 145, false, move || {
                                    toggle_pin(&key_d);
                                    true
                                })
                        };
                        view().flex_row().flex_wrap().items_center().gap_2().child(each(
                            dock_items,
                            PluginDockItem::key,
                            one_dock,
                        ))
                    },
                )
            };

            let config_fields = {
                let pid_cfg = stored(pid.clone());
                let schema = move || plugin.with(|p| p.config_schema.clone());
                when(
                    move || !schema().is_empty(),
                    move || {
                        let one_field = move |field: ReadSignal<PluginConfigField>, _| {
                            let key = field.with_untracked(|f| f.key.clone());
                            let kind = field.with_untracked(|f| f.kind);
                            let lbl_reactive = move || field.with(|f| SharedString::from(f.label.clone()));
                            let about_reactive = move || field.with(|f| SharedString::from(f.description.clone()));
                            let lbl_initial = field.with_untracked(|f| f.label.clone());
                            let p_id = stored(pid_cfg.get());
                            let key_stored = stored(key.clone());
                            let cur_val = move || {
                                let k = key_stored.get();
                                plugin.with(|p| p.config_values.get(&k).cloned().unwrap_or(Value::Null))
                            };
                            let control: AnyElement = match kind {
                                PluginConfigKind::Boolean => toggle(
                                    lbl_initial,
                                    move || cur_val().as_bool().unwrap_or(false),
                                    move |on| {
                                        host.command(Call::SetPluginConfig {
                                            plugin: p_id.get(),
                                            key: key_stored.get(),
                                            value: Value::Bool(on),
                                        });
                                    },
                                )
                                .into_element(),
                                PluginConfigKind::Select => {
                                    let choices = move || {
                                        field.with(|f| {
                                            f.options
                                                .iter()
                                                .map(|o| Pick {
                                                    key: o.value.clone().into(),
                                                    name: o.name.clone().into(),
                                                    about: o.about.clone().into(),
                                                })
                                                .collect::<Vec<_>>()
                                        })
                                    };
                                    pick(
                                        PickStyle::Standard,
                                        lbl_reactive,
                                        choices,
                                        move || SharedString::from(cur_val().as_str().unwrap_or_default().to_owned()),
                                        || false,
                                        move |chosen: &SharedString| {
                                            host.command(Call::SetPluginConfig {
                                                plugin: p_id.get(),
                                                key: key_stored.get(),
                                                value: Value::String(chosen.to_string()),
                                            });
                                        },
                                    )
                                    .into_element()
                                }
                                PluginConfigKind::String => quiet_kept_field(
                                    lbl_initial,
                                    move || SharedString::from(cur_val().as_str().unwrap_or_default().to_owned()),
                                    "",
                                    false,
                                    move |val| {
                                        host.command(Call::SetPluginConfig {
                                            plugin: p_id.get(),
                                            key: key_stored.get(),
                                            value: Value::String(val),
                                        });
                                    },
                                )
                                .into_element(),
                                PluginConfigKind::Unknown => note("Requires a newer Icebow app.").into_element(),
                            };
                            let stack_field = matches!(kind, PluginConfigKind::String);
                            setting(lbl_reactive, about_reactive, control, stack_field)
                        };
                        view().gap_2p5().child(each(schema, |f: &PluginConfigField| f.key.clone(), one_field))
                    },
                )
            };

            let secret_fields = {
                let pid_sec = stored(pid.clone());
                let secrets = move || plugin.with(|p| p.secrets.clone());
                when(
                    move || !secrets().is_empty(),
                    move || {
                        let where_at = secret_host_note.clone();
                        let one_sec = move |sec: ReadSignal<PluginSecretStatus>, _| {
                            let key = sec.with_untracked(|s| s.key.clone());
                            let lbl_reactive = move || sec.with(|s| SharedString::from(s.label.clone()));
                            let desc_reactive = move || sec.with(|s| SharedString::from(s.description.clone()));
                            let has_sec_desc = move || sec.with(|s| !s.description.is_empty());
                            let p_id = stored(pid_sec.get());
                            let key_stored = stored(key);
                            let control: AnyElement = if host.elsewhere() {
                                let host_name = where_at.clone();
                                let status = move || {
                                    if sec.with(|s| s.configured) {
                                        SharedString::from(format!(
                                            "Stored in Keychain \u{00b7} managed on {host_name}"
                                        ))
                                    } else {
                                        SharedString::from(format!("Not set \u{00b7} set on {host_name}"))
                                    }
                                };
                                label(status, Type::Micro).text_color(|| theme().muted_foreground).into_element()
                            } else {
                                plugin_secret_field(
                                    lbl_reactive,
                                    move || sec.with(|s| s.configured),
                                    move |secret_val| {
                                        host.command(Call::SetPluginSecret {
                                            plugin: p_id.get(),
                                            key: key_stored.get(),
                                            value: Some(secret_val),
                                        });
                                    },
                                    move || {
                                        host.command(Call::SetPluginSecret {
                                            plugin: p_id.get(),
                                            key: key_stored.get(),
                                            value: None,
                                        });
                                    },
                                )
                                .into_element()
                            };
                            view()
                                .gap_1()
                                .child(label(lbl_reactive, Type::Meta).font_weight(STRONG))
                                .child(when(has_sec_desc, move || note(desc_reactive)))
                                .child(control)
                        };
                        view().gap_2p5().child(each(secrets, |s: &PluginSecretStatus| s.key.clone(), one_sec))
                    },
                )
            };

            let pid_update = stored(pid.clone());
            let source_line = move || {
                plugin.with(|p| {
                    let text = match p.source.kind {
                        PluginSourceKind::BuiltIn => "Source: Built-in (auto-updates with icebowd)".to_owned(),
                        PluginSourceKind::LocalDir if !p.source.location.is_empty() => {
                            format!("Source: Local folder \u{00b7} {}", p.source.location)
                        }
                        PluginSourceKind::LocalDir => "Source: Local folder".to_owned(),
                        PluginSourceKind::GitHub if !p.source.location.is_empty() => {
                            format!("Source: GitHub \u{00b7} {}", p.source.location)
                        }
                        PluginSourceKind::GitHub => "Source: GitHub".to_owned(),
                        PluginSourceKind::RemoteUrl if !p.source.location.is_empty() => {
                            format!("Source: URL \u{00b7} {}", p.source.location)
                        }
                        PluginSourceKind::RemoteUrl => "Source: Remote URL".to_owned(),
                        PluginSourceKind::Mcp => "Source: MCP server".to_owned(),
                        PluginSourceKind::Custom | PluginSourceKind::Unknown => "Source: Custom".to_owned(),
                    };
                    SharedString::from(text)
                })
            };

            let update_panel = dynamic(move || {
                let p = plugin.get();
                let preview = host.plugin_update_preview().filter(|pr| pr.plugin == p.id);
                let Some(upd) = p.update.clone() else {
                    return view().into_element();
                };
                let pid_for_preview = pid_update.get();
                let pid_for_apply = pid_update.get();
                let is_previewing =
                    move || previewing_update.with(|cur| cur.as_deref() == Some(pid_update.get().as_str()));
                let is_applying = move || applying_update.with(|cur| cur.as_deref() == Some(pid_update.get().as_str()));

                let heading = if upd.modified_locally {
                    format!("Modified locally \u{00b7} Bundled v{} available", upd.available_version)
                } else {
                    format!("Update available \u{00b7} v{} \u{2192} v{}", p.version, upd.available_version)
                };

                let mut box_el = plugin_update_box(&format!("settings-plugin-update-{}", p.id))
                    .child(label(heading, Type::Meta).font_weight(STRONG));

                if !upd.notes.is_empty() {
                    box_el = box_el.child(note(upd.notes.clone()));
                }

                if let Some(prev) = preview {
                    let files_line = format!(
                        "Staged v{} ({} {})",
                        prev.next_version,
                        prev.files.len(),
                        if prev.files.len() == 1 { "file" } else { "files" }
                    );
                    box_el = box_el.child(label(files_line, Type::Micro).text_color(|| theme().muted_foreground));
                    if prev.warnings.is_empty() {
                        box_el = box_el.child(
                            label("No new permissions requested.", Type::Micro).text_color(|| theme().muted_foreground),
                        );
                    } else {
                        for w in prev.warnings {
                            box_el = box_el.child(
                                label(format!("Permission notice: {w}"), Type::Micro)
                                    .font_weight(STRONG)
                                    .text_color(|| theme().foreground),
                            );
                        }
                    }
                    let next_ver = prev.next_version.clone();
                    let expected_hash = prev.staged_hash.clone();
                    let apply_caption = move || {
                        if is_applying() {
                            SharedString::from("Updating")
                        } else {
                            SharedString::from(format!("Update to v{next_ver}"))
                        }
                    };
                    let pid_for_apply_nav = pid_for_apply.clone();
                    let expected_hash_nav = expected_hash.clone();
                    box_el = box_el.child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                button(Variant::Primary, Size::Xs, apply_caption)
                                    .test_id(&format!("settings-plugin-apply-update-{}", p.id))
                                    .disabled(is_applying)
                                    .on_press(move || {
                                        applying_update.set(Some(pid_for_apply.clone()));
                                        host.clear_plugin_update_preview();
                                        host.command(Call::ApplyPluginUpdate {
                                            plugin: pid_for_apply.clone(),
                                            expected_hash: expected_hash.clone(),
                                        });
                                    })
                                    .nav_focus_ring_in_trap_when(
                                        2,
                                        150,
                                        false,
                                        move || !is_applying(),
                                        move || {
                                            applying_update.set(Some(pid_for_apply_nav.clone()));
                                            host.clear_plugin_update_preview();
                                            host.command(Call::ApplyPluginUpdate {
                                                plugin: pid_for_apply_nav.clone(),
                                                expected_hash: expected_hash_nav.clone(),
                                            });
                                            true
                                        },
                                    ),
                            )
                            .child(
                                button(Variant::Default, Size::Xs, "Cancel")
                                    .on_press(move || host.clear_plugin_update_preview())
                                    .nav_focus_in_trap(2, 155, false, move || {
                                        host.clear_plugin_update_preview();
                                        true
                                    }),
                            ),
                    );
                } else if upd.can_apply {
                    let review_caption = move || {
                        if is_previewing() {
                            SharedString::from("Preparing review")
                        } else if upd.modified_locally {
                            SharedString::from("Review reset")
                        } else {
                            SharedString::from("Review update")
                        }
                    };
                    let pid_for_preview_nav = pid_for_preview.clone();
                    box_el = box_el.child(
                        view().flex_row().items_center().gap_2().child(
                            button(Variant::Primary, Size::Xs, review_caption)
                                .test_id(&format!("settings-plugin-review-update-{}", p.id))
                                .disabled(is_previewing)
                                .on_press(move || {
                                    previewing_update.set(Some(pid_for_preview.clone()));
                                    host.command(Call::PreviewPluginUpdate { plugin: pid_for_preview.clone() });
                                })
                                .nav_focus_ring_in_trap_when(
                                    2,
                                    150,
                                    false,
                                    move || !is_previewing(),
                                    move || {
                                        previewing_update.set(Some(pid_for_preview_nav.clone()));
                                        host.command(Call::PreviewPluginUpdate { plugin: pid_for_preview_nav.clone() });
                                        true
                                    },
                                ),
                        ),
                    );
                } else if !upd.url.is_empty() {
                    box_el = box_el.child(note(format!("Download manually from {}", upd.url)));
                }

                box_el.into_element()
            });

            let pid_reload = stored(pid.clone());
            let actions = view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .pt_1()
                .child(
                    row_button("Reload plugin", false)
                        .on_press(move || host.command(Call::ReloadPlugin { plugin: pid_reload.get() }))
                        .nav_focus_in_trap(2, 175, false, move || {
                            host.command(Call::ReloadPlugin { plugin: pid_reload.get() });
                            true
                        }),
                )
                .child(remove_plugin_button(&pid, expanded, move |plugin| {
                    host.command(Call::RemovePlugin { plugin });
                }));

            view()
                .gap_3()
                .pt_1()
                .pb_3()
                .pl(px(15.0))
                .child(label(source_line, Type::Micro).text_color(|| theme().muted_foreground))
                .child(update_panel)
                .child(scorecard)
                .child(schedules_row)
                .child(canvases_row)
                .child(dock_row)
                .child(config_fields)
                .child(secret_fields)
                .child(actions)
        });

        view().child(header).child(row_body).child(trouble_banner).child(details).child(rule())
    };

    // 5. Optional and removed built-in plugins available to install in one tap
    let available_built_ins = move || {
        let installed = plugins();
        built_ins().into_iter().filter(|b| !installed.iter().any(|p| p.id == b.id)).collect::<Vec<_>>()
    };

    let render_built_in = move |item: ReadSignal<BuiltInPlugin>, _| {
        let id = item.with_untracked(|p| p.id.clone());
        let id_stored = stored(id.clone());
        let title = move || item.with(|p| SharedString::from(format!("{} \u{00b7} v{}", p.name, p.version)));
        let tier_label = move || {
            item.with(|p| {
                SharedString::from(match p.tier {
                    PluginTier::Declarative => "Declarative",
                    PluginTier::Subprocess => "Subprocess",
                    PluginTier::Mcp => "MCP Bridge",
                    PluginTier::Unknown => "Plugin",
                })
            })
        };
        let desc = move || item.with(|p| SharedString::from(p.description.clone()));
        let has_desc = move || item.with(|p| !p.description.is_empty());
        let is_installing = move || installing.with(|cur| cur.as_deref() == Some(id_stored.get().as_str()));

        let badges = dynamic(move || {
            let pills = built_in_capability_pills(&item.get());
            if pills.is_empty() {
                return view().into_element();
            }
            view().flex_row().flex_wrap().gap_1p5().pt_1().children(pills).into_element()
        });

        let install_test_id = format!("settings-builtin-plugin-install-{id}");
        let caption = move || {
            if is_installing() { SharedString::from("Installing\u{2026}") } else { SharedString::from("Install") }
        };
        let do_install = move || {
            let pid = id_stored.get();
            if host.ask(Call::InstallBuiltInPlugin { plugin: pid.clone() }) {
                installing.set(Some(pid));
            } else {
                host.say("The host did not hear that.");
            }
        };
        let action = button(Variant::Soft, Size::Xs, caption)
            .test_id(&install_test_id)
            .disabled(is_installing)
            .on_press(do_install)
            .nav_focus_in_trap_when(
                2,
                190,
                false,
                move || !is_installing(),
                move || {
                    do_install();
                    true
                },
            );

        let row = view()
            .flex_row()
            .items_start()
            .justify_between()
            .gap_3()
            .py_2p5()
            .test_id(&format!("settings-builtin-plugin-{id}"))
            .child(
                view()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_baseline()
                            .gap_2()
                            .child(label(title, Type::Step).font_weight(STRONG))
                            .child(label(tier_label, Type::Micro).text_color(|| theme().muted_foreground)),
                    )
                    .child(when(has_desc, move || note(desc)))
                    .child(badges),
            )
            .child(view().flex_shrink_0().pt_0p5().child(action));

        view().child(row).child(rule())
    };

    let empty_installed = move || {
        if available_built_ins().is_empty() {
            SharedString::from("No plugins installed yet \u{2014} pick a starter above or connect an MCP server.")
        } else {
            SharedString::from(
                "No plugins installed yet \u{2014} install a built-in plugin below, pick a starter above, or connect an MCP server.",
            )
        }
    };

    let built_in_section = when(
        move || !available_built_ins().is_empty(),
        move || {
            group_of(
                "Available built-in plugins",
                spaced(view().child(each(available_built_ins, |p: &BuiltInPlugin| p.id.clone(), render_built_in))),
            )
        },
    );

    let check_updates_bar = when(
        move || !plugins().is_empty(),
        move || {
            let caption = move || {
                if checking_updates.get() {
                    SharedString::from("Checking")
                } else {
                    SharedString::from("Check for updates")
                }
            };
            let check_updates = move || {
                if host.ask(Call::CheckPluginUpdates { plugin: None }) {
                    checking_updates.set(true);
                } else {
                    host.say("The host did not hear that.");
                }
            };
            view().flex_row().items_center().justify_end().pb_2().child(
                button(Variant::Soft, Size::Xs, caption)
                    .test_id("plugins-check-updates")
                    .disabled(move || checking_updates.get())
                    .on_press(check_updates)
                    .nav_focus_in_trap_when(
                        2,
                        118,
                        false,
                        move || !checking_updates.get(),
                        move || {
                            check_updates();
                            true
                        },
                    ),
            )
        },
    );

    view()
        .child(anatomy)
        .child(creator_card)
        .child(install_section)
        .child(group_of(
            "Installed plugins",
            spaced(
                view()
                    .child(check_updates_bar)
                    .child(when(move || plugins().is_empty(), move || note(empty_installed)))
                    .child(each(plugins, |p: &PluginSummary| p.id.clone(), render_plugin)),
            ),
        ))
        .child(built_in_section)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugify_plugin_id_produces_valid_icebow_plugin_slugs() {
        let cmd = vec!["npx".to_owned(), "-y".to_owned(), "@sentry/mcp-server".to_owned()];
        assert_eq!(slugify_plugin_id("Sentry Triage", &cmd), "sentry-triage");
        assert_eq!(slugify_plugin_id("", &cmd), "mcp-server");
        assert_eq!(slugify_plugin_id("123 Tool!", &[]), "p-123-tool");
        let long = "a".repeat(60);
        assert_eq!(slugify_plugin_id(&long, &[]).len(), 40);
    }

    #[test]
    fn split_command_line_handles_quotes_and_flags() {
        assert_eq!(
            split_command_line(r#"npx -y @modelcontextprotocol/server-filesystem "/Users/ada/My Docs""#),
            vec!["npx", "-y", "@modelcontextprotocol/server-filesystem", "/Users/ada/My Docs"]
        );
        assert_eq!(split_command_line("   "), Vec::<String>::new());
    }

    #[test]
    fn remove_plugin_button_reads_id_before_collapsing_details_owner() -> Result<(), String> {
        use std::sync::{Arc, Mutex};

        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        static REMOVED: Mutex<Option<Arc<Mutex<Vec<String>>>>> = Mutex::new(None);
        let removed_log = Arc::new(Mutex::new(Vec::<String>::new()));
        *REMOVED.lock().unwrap() = Some(removed_log.clone());

        #[component]
        fn RemovePluginBench() -> impl IntoElement {
            nsh_core::element::desktop::window().id("main").open(true).content(|| {
                let expanded: Signal<Option<String>> = signal(Some("ops-pulse".to_owned()));
                let is_open = move || expanded.with(|cur| cur.as_deref() == Some("ops-pulse"));
                let log = REMOVED.lock().unwrap().clone().unwrap();
                let details = when(is_open, move || {
                    let log = log.clone();
                    remove_plugin_button("ops-pulse", expanded, move |pid| {
                        log.lock().unwrap().push(pid);
                    })
                });
                view()
                    .child(details)
                    .child(label(move || if expanded.get().is_none() { "collapsed" } else { "open" }, Type::Meta))
            })
        }

        let config = EngineConfig::new(Root::of::<RemovePluginBench>());
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:settings-plugin-remove-ops-pulse")?;
        app.press("id:settings-plugin-remove-ops-pulse")?;
        app.wait_for("text:/^collapsed$/")?;

        let calls = removed_log.lock().unwrap().clone();
        assert_eq!(calls, vec!["ops-pulse".to_owned()], "Remove must fire RemovePlugin before owner disposal");
        Ok(())
    }

    #[test]
    fn toggle_pin_key_enforces_three_item_cap_and_unpins_cleanly() {
        let empty: Vec<String> = Vec::new();
        let one = toggle_pin_key(&empty, "a:1").unwrap();
        assert_eq!(one, vec!["a:1"]);
        let two = toggle_pin_key(&one, "b:2").unwrap();
        let three = toggle_pin_key(&two, "c:3").unwrap();
        assert_eq!(three, vec!["a:1", "b:2", "c:3"]);
        assert!(toggle_pin_key(&three, "d:4").is_none(), "4th pin must be refused");
        let unpinned = toggle_pin_key(&three, "b:2").unwrap();
        assert_eq!(unpinned, vec!["a:1", "c:3"]);
    }
}
