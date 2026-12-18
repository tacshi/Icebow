//! Adding a plugin: building one with an agent, or adding an MCP server, folder, or URL.

use std::collections::BTreeMap;

use icebow_proto::{Call, ConnectorStatus};
use nsh_base::{input, theme};
use nsh_core::{file_dialog::OpenDialog, prelude::*};

use crate::screens::settings::{
    connectors::{MergedAccount, merged_accounts, provider_display_name},
    sync::primary_connected_host,
    workspace::Open,
};
use crate::{
    desk::Desk,
    ui::{
        Corner, NavFocusable, Pick, PickStyle, STRONG, SegmentedStyle, Size, Type, Variant, button, corner, fingers,
        label, note, pick, plugin_install_bar, plugin_source_card, segmented,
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
    `@prefix:` context chips, Right Stage Canvas, MCP bridge, or background schedule I want, scaffold and test it, \
    and install it via `propose_plugin`.";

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
            (1, "Syncing from another computer".to_owned())
        } else if matches!(acc.status, ConnectorStatus::NeedsReauth | ConnectorStatus::Error) {
            (2, "Needs you to reconnect".to_owned())
        } else if acc.label.trim().is_empty() {
            (0, "Connected".to_owned())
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
        name: SharedString::new_static("No connector"),
        about: SharedString::new_static("Public server or no auth"),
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

/// Splits a command line string into argv tokens, honoring single and double quotes.
pub(super) fn split_command_line(raw: &str) -> Vec<String> {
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

pub(super) fn mcp_text_field(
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

/// Starts a chat in which an agent builds a new plugin with the user.
pub(super) fn creator_card(desk: Desk, open: Open) -> View {
    let start_creator_chat = move |prompt: &'static str| {
        let Some(host) = untracked(|| primary_connected_host(desk)) else { return };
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
                            "Say what you want. The agent builds it, tests it, and asks you before installing.",
                        )),
                )
                .child(
                    button(Variant::Primary, Size::Sm, "New plugin chat")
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
        .child(view().flex_row().flex_wrap().gap_1p5().children(starter_chips));

    creator_card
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
                .child(label("Add an existing plugin", Type::Step).font_weight(STRONG))
                .child(note(
                    "Add MCP servers, folders, and secrets from a paired computer \u{2014} they sync to your other \
                     computers automatically.",
                ))
                .into_element();
        };

        let submit_source = move || {
            let raw = install_path.get_untracked().trim().to_owned();
            if raw.is_empty() {
                return;
            }
            install_path.set(String::new());
            own_host.command(Call::AddPlugin { path: raw });
        };

        let submit_mcp = move || {
            let raw_name = mcp_name.get_untracked().trim().to_owned();
            let name = (!raw_name.is_empty()).then_some(raw_name.clone());
            if mcp_transport.get_untracked() == MCP_HTTP {
                let raw_url = mcp_url.get_untracked().trim().to_owned();
                if raw_url.is_empty() {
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
            let command = split_command_line(&mcp_command.get_untracked());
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
            "Add plugin source",
            SegmentedStyle::Standard,
            vec![(ADD_MCP, None, "MCP server"), (ADD_FOLDER, None, "Folder or URL")],
            move || add_mode.get(),
            move |next| add_mode.set(next),
        );

        let mcp_box = when(
            move || add_mode.get() == ADD_MCP,
            move || {
                let transport_switcher = segmented(
                    "MCP transport",
                    SegmentedStyle::Compact,
                    vec![(MCP_STDIO, None, "Command"), (MCP_HTTP, None, "Remote URL")],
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
                                "Name (e.g. Linear)",
                                "MCP plugin name",
                                false,
                            )))
                            .child(view().min_w(px(210.0)).flex_grow(2.0).child(mcp_text_field(
                                mcp_url,
                                "https://mcp.example.com/mcp",
                                "Remote MCP server URL",
                                true,
                            )))
                            .child(pick(
                                PickStyle::Standard,
                                || SharedString::new_static("Connector"),
                                choices,
                                move || mcp_auth.get(),
                                no_connectors,
                                move |chosen: &SharedString| mcp_auth.set(chosen.clone()),
                            ))
                            .child(
                                button(Variant::Soft, Size::Md, "Add")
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
                            SharedString::new_static(
                                "Connects over Streamable HTTP and syncs to your other computers. Add accounts in \
                                 Settings \u{2192} Connectors to authenticate private servers.",
                            )
                        } else {
                            SharedString::new_static(
                                "Connects over Streamable HTTP and syncs to your other computers. Attached connector \
                                 credentials stay in each computer's Keychain.",
                            )
                        }
                    } else {
                        SharedString::new_static(
                            "Runs sandboxed and syncs to your other computers. Secrets stay in each computer's \
                             Keychain.",
                        )
                    }
                };
                view()
                    .gap_2()
                    .p_3()
                    .rounded(|| corner(Corner::Medium))
                    .border_1()
                    .border_color(|| theme().border.opacity(0.6))
                    .bg(|| theme().card)
                    .test_id("plugins-mcp-form")
                    .child(view().flex_row().items_center().child(transport_switcher))
                    .child(stdio_row)
                    .child(http_row)
                    .child(note(mcp_note))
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
                    .child(note("Local folders stay on this computer. GitHub and URL plugins sync across computers."))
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
                    .child(label("Add an existing plugin", Type::Step).font_weight(STRONG))
                    .child(switcher),
            )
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
        assert_eq!(
            split_command_line(r#"npx -y @modelcontextprotocol/server-filesystem "/Users/ada/My Docs""#),
            vec!["npx", "-y", "@modelcontextprotocol/server-filesystem", "/Users/ada/My Docs"]
        );
        assert_eq!(split_command_line("   "), Vec::<String>::new());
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
