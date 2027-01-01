//! Adding a plugin: building one with an agent, or adding an MCP server, folder, or URL.

use std::collections::BTreeMap;

use icebow_proto::{Call, ConnectorStatus};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use crate::screens::settings::{
    connectors::{MergedAccount, merged_accounts, provider_display_name},
    workspace::Open,
};
use crate::{
    desk::Desk,
    i18n::{Tr, l, tr, tr_string},
    ui::{
        Ink, NavFocusable, Pick, PickStyle, STRONG, SegmentedStyle, Size, Type, Variant, button, fingers, ink, label,
        note, off_card, pick, plugin_install_bar, plugin_source_card, segmented,
    },
};

pub(super) const ADD_MCP: &str = "mcp";
pub(super) const ADD_FOLDER: &str = "folder";
pub(super) const MCP_STDIO: &str = "stdio";
pub(super) const MCP_HTTP: &str = "http";

pub(super) const STARTERS: &[(&str, &str)] = &[
    (
        "@linear: issue lookup",
        "Create an Icebow plugin (`icebow-plugin.json`) that adds a `@linear:` live context source so I can reference \
         Linear issues inline, uses the Linear connector via `auth` (Settings -> Connectors) instead of a plugin secret, \
         tests it, and proposes it with `propose_plugin`.",
    ),
    (
        "Deploy Stage canvas",
        "Create an Icebow plugin (`icebow-plugin.json`) with an interactive offline Right Stage Canvas dashboard showing \
         git branch/deploy status and quick actions, tests it, and proposes it with `propose_plugin`.",
    ),
    (
        "Morning CI schedule",
        "Create an Icebow plugin (`icebow-plugin.json`) with a durable morning schedule that checks open PR CI health \
         and posts a summary card when checks fail, tests it, and proposes it with `propose_plugin`.",
    ),
    (
        "/release-notes",
        "Create a declarative Icebow plugin (`icebow-plugin.json`) that adds a `/release-notes` spell command summarizing \
         commits since the latest tag into clean user-facing notes, and proposes it with `propose_plugin`.",
    ),
];

pub(super) const DEFAULT_CREATOR_PROMPT: &str = "Help me create an Icebow host plugin (`icebow-plugin.json`). Ask what `/spells`, \
    `@prefix:` context chips, Right Stage Canvas, MCP bridge, background schedule (`schedules`), or sessions that start on \
    a schedule (`scheduled_sessions`) I want, scaffold and test it, and install it via `propose_plugin`.";

/// Converts a human plugin name or command into a valid `1..=40` char Icebow plugin id (`[a-z][a-z0-9_-]*`).
pub(super) fn slugify_plugin_id(name: &str, command: &[String]) -> String {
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

/// Converts a human plugin name or remote MCP URL into a valid Icebow plugin id.
pub(super) fn slugify_mcp_url(name: &str, url: &str) -> String {
    if !name.trim().is_empty() {
        return slugify_plugin_id(name, &[]);
    }
    let trimmed = url.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .or_else(|| trimmed.strip_prefix("HTTPS://"))
        .or_else(|| trimmed.strip_prefix("HTTP://"))
        .unwrap_or(trimmed);
    let host = without_scheme.split(['/', '?', '#', ':']).next().unwrap_or("");
    if host.is_empty() { "mcp-plugin".to_owned() } else { slugify_plugin_id(host, &[]) }
}

/// Builds connector dropdown choices from synced accounts, deduplicated by provider.
pub(super) fn connector_choices(accounts: &[MergedAccount]) -> Vec<Pick> {
    let mut by_provider: BTreeMap<String, (u8, String)> = BTreeMap::new();
    for acc in accounts {
        let prov = acc.provider.trim().to_ascii_lowercase();
        if prov.is_empty() {
            continue;
        }
        let (rank, about) = if acc.syncing {
            (1, tr_string("settings.plugins.connector.syncing"))
        } else if matches!(acc.status, ConnectorStatus::NeedsReauth | ConnectorStatus::Error) {
            (2, tr_string("settings.plugins.connector.needs_reconnect"))
        } else if acc.label.trim().is_empty() {
            (0, tr_string("common.connected"))
        } else {
            (0, acc.label.trim().to_owned())
        };
        match by_provider.get(&prov) {
            Some((prev_rank, _)) if *prev_rank <= rank => {}
            _ => {
                by_provider.insert(prov, (rank, about));
            }
        }
    }
    let mut choices = Vec::with_capacity(by_provider.len() + 1);
    choices.push(Pick {
        key: SharedString::new_static(""),
        name: tr("settings.plugins.connector.none"),
        about: tr("settings.plugins.connector.none_about"),
    });
    for (prov, (_, about)) in by_provider {
        choices.push(Pick {
            name: SharedString::from(provider_display_name(&prov)),
            key: SharedString::from(prov),
            about: SharedString::from(about),
        });
    }
    choices
}

/// An MCP server's command as this computer runs it. Windows cannot limit which files `npx` reads,
/// so its host refuses it: there, a package is installed first and run by its script.
const MCP_COMMAND_EXAMPLE: &str = if cfg!(windows) {
    r"node C:\mcp\node_modules\@sentry\mcp-server\dist\index.js"
} else {
    "npx -y @sentry/mcp-server"
};

/// Whether an MCP server run by `command` could read any file of the user's on Windows, which limits
/// only Node.js. What its host refuses to start, as `npx`, is left out.
fn reads_user_files_on_windows(command: &[String]) -> bool {
    let Some(program) = command.first() else { return false };
    let name = program.rsplit(['\\', '/']).next().unwrap_or(program).to_ascii_lowercase();
    let is_batch = name.ends_with(".cmd") || name.ends_with(".bat");
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    !is_batch && !matches!(name, "" | "node" | "npx" | "npm")
}

/// Splits a command line into its words, honoring quotes, or `None` when one is left open. On
/// `windows` a backslash is part of a path, and elsewhere it escapes what follows, as in a shell.
fn split_command_line(raw: &str, windows: bool) -> Option<Vec<String>> {
    if !windows {
        return shell_words::split(raw).ok();
    }
    let mut escaped = String::with_capacity(raw.len());
    let mut quote = None;
    for ch in raw.chars() {
        match (ch, quote) {
            ('\\', Some('\'')) => {}
            ('\\', _) => escaped.push('\\'),
            ('"' | '\'', None) => quote = Some(ch),
            (_, Some(open)) if ch == open => quote = None,
            _ => {}
        }
        escaped.push(ch);
    }
    shell_words::split(&escaped).ok()
}

pub(super) fn mcp_text_field(
    value: Signal<String>,
    placeholder: impl IntoReactive<String>,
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
        .label(move || crate::i18n::tr_or_literal(a11y))
        .w_full()
        .min_w_0()
        .h(px(34.0))
        .px_2p5()
        .text_size(px(size))
        .when(code_font, |el| {
            el.font_family(|| theme().font_mono.clone().unwrap_or_else(|| SharedString::from("ui-monospace")))
        })
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(|| theme().muted.opacity(0.55))
}

const STARTER_CAPTION_KEYS: &[&str] = &[
    "settings.plugins.starter.linear",
    "settings.plugins.starter.deploy",
    "settings.plugins.starter.morning_ci",
    "settings.plugins.starter.release_notes",
];

/// Starts a chat in which an agent builds a new plugin with the user.
pub(super) fn creator_card(desk: Desk, open: Open) -> View {
    let start_creator_chat = move |prompt: &'static str| {
        let Some(host) = untracked(|| desk.primary_connected_host()) else { return };
        batch(|| {
            host.close_session();
            desk.show(&host);
        });
        desk.drafts().draft().set(prompt.to_owned());
        open.set(None);
    };

    // Build one with an agent
    let starter_chips: Vec<AnyElement> = STARTERS
        .iter()
        .copied()
        .enumerate()
        .map(|(idx, (caption, prompt))| {
            let label_key = STARTER_CAPTION_KEYS.get(idx).copied().unwrap_or(caption);
            button(Variant::Soft, Size::Xs, move || crate::i18n::tr_or_literal(label_key))
                .on_press(move || start_creator_chat(prompt))
                .nav_focus_in_trap(2, (70 + idx * 5) as u16, false, move || {
                    start_creator_chat(prompt);
                    true
                })
                .into_element()
        })
        .collect();

    view()
        .mb_6()
        .p_4()
        .gap_3()
        .rounded(crate::ui::paint::CORNER_LG)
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
                        .child(label(Tr("settings.plugins.creator.title"), Type::Body).font_weight(STRONG))
                        .child(note(Tr("settings.plugins.creator.about"))),
                )
                .child(
                    button(Variant::Primary, Size::Sm, Tr("settings.plugins.creator.new_chat"))
                        .test_id("plugins-new-chat")
                        .on_press(move || start_creator_chat(DEFAULT_CREATOR_PROMPT))
                        .nav_focus_ring_in_trap_when(
                            2,
                            60,
                            false,
                            || true,
                            move || {
                                start_creator_chat(DEFAULT_CREATOR_PROMPT);
                                true
                            },
                        ),
                ),
        )
        .child(view().flex_row().flex_wrap().gap_1p5().children(starter_chips))
}

/// Adds an existing plugin: an MCP server command, a local folder, or a GitHub or HTTPS source.
pub(super) fn install_section(desk: Desk) -> impl IntoElement {
    let add_mode: Signal<&'static str> = signal(ADD_MCP);
    let mcp_transport: Signal<&'static str> = signal(MCP_STDIO);
    let install_path = signal(String::new());
    let mcp_name = signal(String::new());
    let mcp_command = signal(String::new());
    let mcp_secret = signal(String::new());
    let mcp_url = signal(String::new());
    let mcp_auth = signal(SharedString::new_static(""));
    dynamic(move || {
        let Some(own_host) = desk.own().filter(|h| h.connected()) else {
            return view()
                .mb_6()
                .gap_2()
                .child(off_card(label(Tr("settings.plugins.add.title"), Type::Step).font_weight(STRONG)))
                .child(off_card(note(Tr("settings.plugins.add.remote_note"))))
                .into_element();
        };

        let submit_source = move || {
            let raw = install_path.get_untracked().trim().to_owned();
            if raw.is_empty() {
                return;
            }
            if !untracked(|| own_host.connected()) {
                own_host.say(tr_string("i18n_fixes.offline_keep_draft"));
                return;
            }
            install_path.set(String::new());
            own_host.command(Call::AddPlugin { path: raw });
        };

        let submit_mcp = move || {
            if !untracked(|| own_host.connected()) {
                own_host.say(tr_string("i18n_fixes.offline_keep_draft"));
                return;
            }
            let raw_name = mcp_name.get_untracked().trim().to_owned();
            let name = (!raw_name.is_empty()).then_some(raw_name.clone());
            if mcp_transport.get_untracked() == MCP_HTTP {
                let raw_url = mcp_url.get_untracked().trim().to_owned();
                if raw_url.is_empty() {
                    return;
                }
                let lower_url = raw_url.to_ascii_lowercase();
                if !(lower_url.starts_with("https://") || lower_url.starts_with("http://"))
                    || raw_url.chars().any(char::is_whitespace)
                {
                    own_host.say(tr_string("i18n_fixes.invalid_mcp_url"));
                    return;
                }
                let id = slugify_mcp_url(&raw_name, &raw_url);
                let chosen_auth = mcp_auth.get_untracked();
                let auth_provider = (!chosen_auth.trim().is_empty()).then(|| chosen_auth.trim().to_owned());
                mcp_name.set(String::new());
                mcp_url.set(String::new());
                mcp_auth.set(SharedString::new_static(""));
                own_host.command(Call::AddMcpPlugin {
                    id,
                    name,
                    command: Vec::new(),
                    env: BTreeMap::new(),
                    secret_env: BTreeMap::new(),
                    url: Some(raw_url),
                    auth_provider,
                });
                return;
            }
            let raw_cmd = mcp_command.get_untracked();
            if raw_cmd.trim().is_empty() {
                return;
            }
            let Some(command) = split_command_line(raw_cmd.trim(), cfg!(windows)) else {
                own_host.say(tr_string("i18n_fixes.invalid_mcp_command"));
                return;
            };
            if command.is_empty() {
                return;
            }
            let id = slugify_plugin_id(&raw_name, &command);
            let mut secret_env = BTreeMap::new();
            let raw_sec = mcp_secret.get_untracked().trim().to_owned();
            if !raw_sec.is_empty() {
                secret_env.insert(raw_sec.clone(), raw_sec.to_ascii_lowercase());
            }
            mcp_name.set(String::new());
            mcp_command.set(String::new());
            mcp_secret.set(String::new());
            own_host.command(Call::AddMcpPlugin {
                id,
                name,
                command,
                env: BTreeMap::new(),
                secret_env,
                url: None,
                auth_provider: None,
            });
        };

        let switcher = segmented(
            "settings.plugins.add.source_a11y",
            SegmentedStyle::Standard,
            vec![
                (ADD_MCP, None, Tr("settings.plugins.tier.mcp")),
                (ADD_FOLDER, None, Tr("settings.plugins.add.folder_or_url")),
            ],
            move || add_mode.get(),
            move |next| add_mode.set(next),
        );

        let mcp_box = when(
            move || add_mode.get() == ADD_MCP,
            move || {
                let transport_switcher = segmented(
                    "settings.plugins.add.mcp_transport_a11y",
                    SegmentedStyle::Compact,
                    vec![
                        (MCP_STDIO, None, Tr("settings.plugins.add.transport_command")),
                        (MCP_HTTP, None, Tr("settings.plugins.add.transport_url")),
                    ],
                    move || mcp_transport.get(),
                    move |next| mcp_transport.set(next),
                );
                let stdio_row = when(
                    move || mcp_transport.get() == MCP_STDIO,
                    move || {
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(view().w(px(140.0)).flex_grow(1.0).child(mcp_text_field(
                                mcp_name,
                                Tr("settings.plugins.add.name_sentry_placeholder"),
                                "settings.plugins.add.mcp_name_a11y",
                                false,
                            )))
                            .child(view().min_w(px(210.0)).flex_grow(2.0).child(mcp_text_field(
                                mcp_command,
                                MCP_COMMAND_EXAMPLE,
                                "settings.plugins.add.mcp_command_a11y",
                                true,
                            )))
                            .child(view().w(px(148.0)).flex_grow(1.0).child(mcp_text_field(
                                mcp_secret,
                                Tr("settings.plugins.add.secret_env_placeholder"),
                                "settings.plugins.add.secret_env_a11y",
                                true,
                            )))
                            .child(
                                button(Variant::Soft, Size::Md, Tr("common.add"))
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
                            )
                    },
                );
                let http_row = when(
                    move || mcp_transport.get() == MCP_HTTP,
                    move || {
                        let choices = move || connector_choices(&merged_accounts(desk));
                        let no_connectors = move || merged_accounts(desk).is_empty();
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(view().w(px(140.0)).flex_grow(1.0).child(mcp_text_field(
                                mcp_name,
                                Tr("settings.plugins.add.name_linear_placeholder"),
                                "settings.plugins.add.mcp_name_a11y",
                                false,
                            )))
                            .child(view().min_w(px(210.0)).flex_grow(2.0).child(mcp_text_field(
                                mcp_url,
                                "https://mcp.example.com/mcp",
                                "settings.plugins.add.mcp_url_a11y",
                                true,
                            )))
                            .child(pick(
                                PickStyle::Standard,
                                l("settings.plugins.add.connector_label"),
                                choices,
                                move || mcp_auth.get(),
                                no_connectors,
                                move |chosen: &SharedString| mcp_auth.set(chosen.clone()),
                            ))
                            .child(
                                button(Variant::Soft, Size::Md, Tr("common.add"))
                                    .test_id("plugins-add-mcp-http")
                                    .disabled(move || mcp_url.with(|s| s.trim().is_empty()))
                                    .on_press(submit_mcp)
                                    .nav_focus_in_trap_when(
                                        2,
                                        115,
                                        false,
                                        move || !mcp_url.with(|s| s.trim().is_empty()),
                                        move || {
                                            submit_mcp();
                                            true
                                        },
                                    ),
                            )
                    },
                );
                let mcp_note = move || {
                    if mcp_transport.get() == MCP_HTTP {
                        if merged_accounts(desk).is_empty() {
                            tr("settings.plugins.add.mcp_http_note_no_connectors")
                        } else {
                            tr("settings.plugins.add.mcp_http_note_connectors")
                        }
                    } else {
                        tr("settings.plugins.add.mcp_stdio_note")
                    }
                };
                let warns_of_reads = move || {
                    cfg!(windows)
                        && mcp_transport.get() == MCP_STDIO
                        && mcp_command
                            .with(|raw| split_command_line(raw.trim(), true))
                            .is_some_and(|command| reads_user_files_on_windows(&command))
                };
                view()
                    .gap_2()
                    .p_3()
                    .rounded(crate::ui::paint::CORNER_MD)
                    .border_1()
                    .border_color(|| theme().border.opacity(0.6))
                    .bg(crate::ui::paint::CARD)
                    .test_id("plugins-mcp-form")
                    .child(view().flex_row().items_center().child(transport_switcher))
                    .child(stdio_row)
                    .child(http_row)
                    .child(note(mcp_note))
                    .child(when(warns_of_reads, || {
                        label(Tr("settings.plugins.add.mcp_reads_files_note"), Type::Step)
                            .text_pretty()
                            .text_color(|| ink(Ink::AttentionText))
                            .test_id("plugins-mcp-reads-files")
                    }))
            },
        );

        let folder_box = when(
            move || add_mode.get() == ADD_FOLDER,
            move || {
                let browse_clone: Option<Box<dyn Fn()>> = crate::ui::on_a_computer().then(|| {
                    Box::new(move || {
                        spawn(async move {
                            let dialog = file_dialog()
                                .title(tr_string("settings.plugins.add.select_folder_title"))
                                .button_label(tr_string("common.select"));
                            if let Ok(Some(chosen)) = dialog.open_folder().await {
                                let _ = install_path.try_set(chosen.to_string_lossy().into_owned());
                            }
                        });
                    }) as Box<dyn Fn()>
                });
                plugin_source_card()
                    .child(plugin_install_bar(
                        install_path,
                        Tr("settings.plugins.add.folder_placeholder"),
                        submit_source,
                        browse_clone,
                    ))
                    .child(note(Tr("settings.plugins.add.folder_note")))
            },
        );

        view()
            .mb_6()
            .gap_2p5()
            .child(off_card(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        label(Tr("settings.plugins.add.title"), Type::Step)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .font_weight(STRONG),
                    )
                    .child(switcher),
            ))
            .child(mcp_box)
            .child(folder_box)
            .into_element()
    })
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
        let words = |raw: &str, windows: bool| split_command_line(raw, windows).unwrap();
        for windows in [false, true] {
            assert_eq!(
                words(r#"npx -y @modelcontextprotocol/server-filesystem "/Users/ada/My Docs""#, windows),
                ["npx", "-y", "@modelcontextprotocol/server-filesystem", "/Users/ada/My Docs"]
            );
            assert!(words("   ", windows).is_empty());
            assert_eq!(split_command_line(r#"node "open"#, windows), None);
        }
    }

    #[test]
    fn warns_of_programs_windows_does_not_limit() {
        let reads = |raw: &str| reads_user_files_on_windows(&split_command_line(raw, true).unwrap());
        for raw in ["uvx mcp-server-git", r"C:\Python313\python.exe server.py", r#""C:\My Tools\server.exe""#] {
            assert!(reads(raw), "{raw}");
        }
        for raw in ["", r"node C:\mcp\index.js", r#""C:\Program Files\nodejs\node.exe" a.js"#, "npx -y pkg", "tool.cmd"]
        {
            assert!(!reads(raw), "{raw}");
        }
    }

    #[test]
    fn split_command_line_keeps_the_backslashes_of_windows_paths() {
        let words = |raw: &str| split_command_line(raw, true).unwrap();
        assert_eq!(words(r"node C:\mcp\index.js"), ["node", r"C:\mcp\index.js"]);
        assert_eq!(
            words(r#""C:\Program Files\x\x.exe" --dir "C:\My Docs\""#),
            [r"C:\Program Files\x\x.exe", "--dir", r"C:\My Docs\"]
        );
        assert_eq!(words(r"node 'C:\My Docs\a.js'"), ["node", r"C:\My Docs\a.js"]);
        assert_eq!(split_command_line(r"cat My\ Docs", false).unwrap(), ["cat", "My Docs"]);
    }

    #[test]
    fn slugify_mcp_url_uses_name_or_host() {
        assert_eq!(slugify_mcp_url("Linear Remote", "https://mcp.linear.app/mcp"), "linear-remote");
        assert_eq!(slugify_mcp_url("", "https://mcp.linear.app/mcp?foo=bar"), "mcp-linear-app");
        assert_eq!(slugify_mcp_url("", "http://127.0.0.1:8080/mcp"), "p-127-0-0-1");
        assert_eq!(slugify_mcp_url("", "   "), "mcp-plugin");
    }

    #[test]
    fn connector_choices_deduplicates_providers_and_prefers_connected() {
        let accounts = vec![
            MergedAccount::stub("linear", "old@acme.com", ConnectorStatus::NeedsReauth, false),
            MergedAccount::stub("Linear", "ada@acme.com", ConnectorStatus::Connected, false),
            MergedAccount::stub("notion", "Acme", ConnectorStatus::Connected, true),
        ];
        let choices = connector_choices(&accounts);
        assert_eq!(choices.len(), 3);
        assert_eq!(choices[0].key.as_ref(), "");
        assert_eq!(choices[0].name.as_ref(), "No connector");
        assert_eq!(choices[1].key.as_ref(), "linear");
        assert_eq!(choices[1].name.as_ref(), "Linear");
        assert_eq!(choices[1].about.as_ref(), "ada@acme.com");
        assert_eq!(choices[2].key.as_ref(), "notion");
        assert_eq!(choices[2].name.as_ref(), "Notion");
        assert_eq!(choices[2].about.as_ref(), "Syncing from another computer");
    }

    #[test]
    fn linear_starter_uses_connector_auth_not_plugin_secret() {
        let (_, prompt) = STARTERS.iter().find(|(caption, _)| *caption == "@linear: issue lookup").unwrap();
        assert!(prompt.contains("auth"), "expected connector auth in prompt: {prompt}");
        assert!(prompt.contains("Connectors"), "expected Connectors reference in prompt: {prompt}");
        assert!(!prompt.contains("LINEAR_API_KEY"), "should not ask for LINEAR_API_KEY secret: {prompt}");
    }
}
