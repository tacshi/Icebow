use std::time::Duration;

use icebow_client::{Host, RunOptions, RunResult};
use icebow_proto::{
    Base, Branching, Call, EmbeddedTailscaleState, Hello, PROTOCOL, ProxyMode, ProxySettings, SessionId, SessionState,
    TailscaleLoginRequest, TailscaleStatus, WebDoor,
};
use icebowd::Config;

#[cfg(target_os = "macos")]
#[used]
#[unsafe(link_section = "__TEXT,__info_plist")]
static INFO: [u8; include_bytes!("../../../packaging/macos/host-Info.plist").len()] =
    *include_bytes!("../../../packaging/macos/host-Info.plist");

const USAGE: &str = "usage: icebowd [serve | start | stop | screen-service [install|uninstall|status] | ls | run | send | wait | logs | guardian <on|off> | profile <ls|set|rm> | plugin <ls|add|add-mcp|reload|enable|disable|rm> | add <folder> | invite | web [on|off] | pair <code> | name <name> | relay <public|tailscale|off|address> | tailscale [status|login|logout|on|off] | proxy [system|none|<url>] [--no-proxy <list>] | hello | --version]

  serve       run the host: answer this machine's Icebow app, and devices paired with it, until stopped
  start       keep the host running with no terminal: started now, and again at each login on a Mac,
              on Linux with systemd, or on a Windows PC with Icebow's app. What the app does when it
              finds no host
  stop        stop the host, and start it at login no more
  screen-service
              (Windows) install, uninstall, or check Icebow's SYSTEM screen service so UAC prompts,
              elevated windows, and the lock screen can be viewed and controlled remotely
  ls          list sessions on this host: [--all|-a] [--json]
  run         start a new session: [--cwd <folder>]... [--worktree] [--branch <name>] [--agent <id>] [--wait] [--timeout <secs>] [--json] <prompt>
  send        send a follow-up prompt: [--wait] [--timeout <secs>] [--json] <session> <prompt>
  wait        wait for a session's turn to finish: [--timeout <secs>] [--json] <session>
  logs        print a session's conversation log: [--json] <session>
  guardian    turn Guardian auto-review on or off for low-risk commands: <on|off>
  profile     manage Agent Profiles in profiles.json: ls [--json] | set <id> [--extends <base>] [--label <name>] [--env K=V]... [--disable-tool <name>]... [--arg <arg>]... [--notes <text>] | rm <id>
  plugin      manage host plugins: ls [--json] | add <folder> | add-mcp <id> [--name <label>] [--env K=V]... [--secret-env ENV=KEY]... -- <cmd> [args...] | reload <id> | enable <id> | disable <id> | rm <id>
  add         add a folder as a project on the host that is running. Nothing in it is touched
  invite      print a pairing code for a new device: 8 digits for one on this network, and a long
              code for a computer on another. Either works once, for five minutes
  web         open Icebow in a browser: `web on` turns that on, at port 4720 of this computer only, and
              `web` prints an address that lets one browser in, once. [--port <port>] sets another
              port, and [--address <https://name>] names a proxy of yours that passes on to it
  pair        pair the host that is running with another computer, by the code that computer's
              `invite` or its Settings shows, its digits or its long code: each then sees the
              other's sessions
  name        give the host that is running the name its devices know it by. An empty name gives
              its machine's own back
  relay       choose how devices on other networks reach this host: iroh's public relays (the
              default), Tailscale (`tailscale`), a relay of your own by its address as icebow-relay
              prints it, or same network only (`off`)
  tailscale   manage built-in Tailscale without the Tailscale app: status | login [--auth-key <key>]
              [--control-url <url>] [--hostname <name>] | logout | on | off
  proxy       show or set this host's outbound proxy: `system` (default), `none`, or a custom URL
              like `http://127.0.0.1:7890` or `socks5://127.0.0.1:1080` with optional `--no-proxy`
  hello       print the first frame this daemon sends to a device
  --version   print the daemon's version and the protocol it speaks

A host starts `icebowd tool` itself, for an agent: Icebow's tools, over MCP. It starts
`icebowd permissions` to find what the system allows a program it starts, which that prints.";

fn answer(arguments: &[String]) -> Result<String, String> {
    let version = env!("CARGO_PKG_VERSION");
    match arguments {
        [flag] if flag == "--version" || flag == "-V" => Ok(format!("icebowd {version} ({PROTOCOL})")),
        [command] if command == "permissions" => {
            Ok(serde_json::to_string(&icebowd::permissions()).expect("what is allowed is plain data"))
        }
        [command] if command == "hello" => {
            Ok(serde_json::to_string(&Hello { name: icebow_link::machine_name(), ..Hello::ours(version) })
                .expect("a hello is plain data"))
        }
        _ => Err(USAGE.to_owned()),
    }
}

fn ask(call: Call, answered: impl Fn(&icebow_client::Update) -> Option<String>) -> Result<String, String> {
    ask_with_timeout(call, std::time::Duration::from_secs(10), |u| answered(u).map(Ok))
}

fn ask_with_timeout(
    call: Call,
    timeout: std::time::Duration,
    answered: impl Fn(&icebow_client::Update) -> Option<Result<String, String>>,
) -> Result<String, String> {
    use icebow_client::{Client, Link, Update};
    let (heard, updates) = std::sync::mpsc::channel();
    let client = Client::connect(icebow_client::Host::Here(icebow_link::home()), move |update| {
        let _ = heard.send(update);
    });
    let mut asked = false;
    loop {
        match updates.recv_timeout(timeout) {
            Ok(Update::Link(Link::Connected)) => asked = client.ask(call.clone()),
            Ok(Update::Link(Link::NoHost)) => {
                return Err("No Icebow host is running here. Start one with: icebowd start".into());
            }
            Ok(Update::Link(Link::Lost(why)) | Update::Refused(why)) => return Err(why),
            Ok(update) if asked => {
                if let Some(answer) = answered(&update) {
                    return answer;
                }
            }
            Ok(_) => {}
            Err(_) => return Err("The host did not answer.".into()),
        }
    }
}

fn add(folder: &str) -> Result<String, String> {
    let folder = std::path::absolute(folder).map_err(|why| format!("{folder}: {why}"))?;
    let real = std::fs::canonicalize(&folder).unwrap_or_else(|_| folder.clone());
    let added = |path: &str| [&folder, &real].contains(&&std::path::PathBuf::from(path));
    ask(Call::AddProject { path: folder.to_string_lossy().into_owned() }, |update| match update {
        icebow_client::Update::Projects(projects) => projects
            .iter()
            .find(|project| added(&project.path))
            .map(|project| format!("Added {} ({})", project.name, project.path)),
        _ => None,
    })
}

fn relay(relays: &str) -> Result<String, String> {
    ask(Call::SetRelays { relays: relays.to_owned() }, |update| match update {
        icebow_client::Update::Relays(kept) => Some(format!("Relays: {kept}.")),
        _ => None,
    })
}

#[derive(Debug, PartialEq, Eq)]
enum TailscaleCliAction {
    Status,
    Login(TailscaleLoginRequest),
    Logout,
    Enable(bool),
}

fn parse_tailscale_args(args: &[String]) -> Result<TailscaleCliAction, String> {
    let usage = "usage: icebowd tailscale [status | login [--auth-key <key> | --auth-key-stdin] [--control-url <url>] [--hostname <name>] | logout | on | off]";
    if args.is_empty() {
        return Ok(TailscaleCliAction::Status);
    }
    match args[0].as_str() {
        "status" => {
            if args.len() > 1 {
                return Err(format!("unexpected argument `{}`\n{usage}", args[1]));
            }
            Ok(TailscaleCliAction::Status)
        }
        "on" => {
            if args.len() > 1 {
                return Err(format!("unexpected argument `{}`\n{usage}", args[1]));
            }
            Ok(TailscaleCliAction::Enable(true))
        }
        "off" => {
            if args.len() > 1 {
                return Err(format!("unexpected argument `{}`\n{usage}", args[1]));
            }
            Ok(TailscaleCliAction::Enable(false))
        }
        "logout" => {
            if args.len() > 1 {
                return Err(format!("unexpected argument `{}`\n{usage}", args[1]));
            }
            Ok(TailscaleCliAction::Logout)
        }
        "login" => {
            let mut req = TailscaleLoginRequest::default();
            let mut read_key_stdin = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--auth-key" => {
                        let Some(v) = args.get(i + 1) else {
                            return Err(format!("--auth-key needs a value\n{usage}"));
                        };
                        if v == "-" {
                            read_key_stdin = true;
                        } else {
                            req.auth_key = Some(v.clone());
                        }
                        i += 2;
                    }
                    "--auth-key-stdin" => {
                        read_key_stdin = true;
                        i += 1;
                    }
                    "--control-url" => {
                        let Some(v) = args.get(i + 1) else {
                            return Err(format!("--control-url needs a value\n{usage}"));
                        };
                        req.control_url = Some(v.clone());
                        i += 2;
                    }
                    "--hostname" => {
                        let Some(v) = args.get(i + 1) else {
                            return Err(format!("--hostname needs a value\n{usage}"));
                        };
                        req.hostname = Some(v.clone());
                        i += 2;
                    }
                    other => return Err(format!("unknown flag `{other}`\n{usage}")),
                }
            }
            if read_key_stdin {
                use std::io::Read;
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| format!("failed to read auth key from stdin: {e}"))?;
                let trimmed = buf.trim().to_owned();
                if trimmed.is_empty() {
                    return Err("auth key read from stdin was empty".to_owned());
                }
                req.auth_key = Some(trimmed);
            } else if req.auth_key.is_none()
                && let Ok(env_key) = std::env::var("TS_AUTHKEY")
                && !env_key.trim().is_empty()
            {
                req.auth_key = Some(env_key.trim().to_owned());
            }
            Ok(TailscaleCliAction::Login(req))
        }
        other => Err(format!("unknown tailscale subcommand `{other}`\n{usage}")),
    }
}

fn format_tailscale_summary(ts: &TailscaleStatus) -> String {
    let mut lines = Vec::new();
    if let Some(emb) = &ts.embedded {
        let state = match emb.state {
            EmbeddedTailscaleState::Off => "off",
            EmbeddedTailscaleState::Starting => "starting",
            EmbeddedTailscaleState::NeedsLogin => "needs login",
            EmbeddedTailscaleState::NeedsMachineAuth => "needs machine approval",
            EmbeddedTailscaleState::Running => "running",
            EmbeddedTailscaleState::Stopped => "stopped",
            EmbeddedTailscaleState::Error => "error",
        };
        let mut line = format!("Built-in Tailscale: {state}");
        if let Some(ip) = emb.ips.first() {
            line.push_str(&format!(" ({ip})"));
        }
        if let Some(dns) = &emb.dns_name {
            line.push_str(&format!(" [{dns}]"));
        }
        lines.push(line);
        if let Some(url) = &emb.auth_url {
            lines.push(format!("Sign in: {url}"));
        }
        if let Some(err) = &emb.error {
            lines.push(format!("Error: {err}"));
        }
        if !emb.available {
            lines.push("Note: icebow-tsnet helper binary is not installed in this build.".to_owned());
        }
    }
    let sys = if ts.running {
        let ip = ts.ips.first().map(|ip| format!(" ({ip})")).unwrap_or_default();
        let dns = ts.dns_name.as_deref().map(|d| format!(" [{d}]")).unwrap_or_default();
        format!("System Tailscale: running{ip}{dns}")
    } else if ts.installed {
        "System Tailscale: installed (stopped)".to_owned()
    } else {
        "System Tailscale: not installed".to_owned()
    };
    lines.push(sys);
    lines.join("\n")
}

fn tailscale_cmd(args: &[String]) -> Result<String, String> {
    let timeout = std::time::Duration::from_secs(30);
    match parse_tailscale_args(args)? {
        TailscaleCliAction::Status => ask_with_timeout(Call::Settings {}, timeout, |update| match update {
            icebow_client::Update::Settings(settings) => Some(Ok(format_tailscale_summary(&settings.tailscale))),
            _ => None,
        }),
        TailscaleCliAction::Enable(on) => ask_with_timeout(
            Call::Set { key: "tailscale_embedded".to_owned(), value: if on { "on" } else { "off" }.to_owned() },
            timeout,
            |update| match update {
                icebow_client::Update::Settings(settings) => {
                    let emb = settings.tailscale.embedded.as_ref()?;
                    if on && (!emb.available || emb.state == EmbeddedTailscaleState::Error) {
                        return Some(Err(format_tailscale_summary(&settings.tailscale)));
                    }
                    if emb.enabled == on { Some(Ok(format_tailscale_summary(&settings.tailscale))) } else { None }
                }
                _ => None,
            },
        ),
        TailscaleCliAction::Logout => ask_with_timeout(
            Call::Set { key: "tailscale_logout".to_owned(), value: String::new() },
            timeout,
            |update| match update {
                icebow_client::Update::Settings(settings) => {
                    let emb = settings.tailscale.embedded.as_ref()?;
                    if !emb.enabled
                        && matches!(emb.state, EmbeddedTailscaleState::Off | EmbeddedTailscaleState::Stopped)
                    {
                        Some(Ok(format_tailscale_summary(&settings.tailscale)))
                    } else {
                        None
                    }
                }
                _ => None,
            },
        ),
        TailscaleCliAction::Login(req) => {
            let encoded = serde_json::to_string(&req).map_err(|e| e.to_string())?;
            ask_with_timeout(Call::Set { key: "tailscale_login".to_owned(), value: encoded }, timeout, |update| {
                match update {
                    icebow_client::Update::Settings(settings) => {
                        let emb = settings.tailscale.embedded.as_ref()?;
                        match emb.state {
                            EmbeddedTailscaleState::NeedsLogin if emb.auth_url.is_some() => {
                                Some(Ok(format_tailscale_summary(&settings.tailscale)))
                            }
                            EmbeddedTailscaleState::Running | EmbeddedTailscaleState::NeedsMachineAuth => {
                                Some(Ok(format_tailscale_summary(&settings.tailscale)))
                            }
                            EmbeddedTailscaleState::Error => Some(Err(format_tailscale_summary(&settings.tailscale))),
                            _ => None,
                        }
                    }
                    _ => None,
                }
            })
        }
    }
}

enum RexCliAction {
    List { host: Option<String> },
    Start { host: String, label: Option<String>, cwd: Option<String>, command: Option<String> },
    Add { host: String, label: Option<String>, port: Option<u16> },
    Remove { id: String },
    Enable { id: String, enabled: bool },
    NotifyBlocked { id: String, notify_blocked: bool },
    Peers,
    Skill { label: String },
    Mcp { client_label: String, server: Option<String> },
    McpScript { client_label: String, server: Option<String> },
}

fn parse_rex_args(args: &[String]) -> Result<RexCliAction, String> {
    let usage = "usage: icebowd rex [list [host] | start [--host <host>] [--label <name>] [--cwd <dir>] [--command <cmd>] [-- <cmd...>] | add <host> [--label <name>] [--port <port>] | remove <id> | on <id> | off <id> | notify <id> <on|off> | peers | skill [--label <client-label>] | mcp [--client <label>] [--server <host>] | mcp-script [--client <label>] [--server <host>]]";
    if args.is_empty() {
        return Ok(RexCliAction::List { host: None });
    }
    match args[0].as_str() {
        "list" | "ls" => Ok(RexCliAction::List { host: args.get(1).cloned() }),
        "start" | "new" => {
            let mut host = String::new();
            let mut label = None;
            let mut cwd = None;
            let mut command = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--" => {
                        let rest = args[i + 1..].join(" ");
                        if !rest.trim().is_empty() {
                            command = Some(rest);
                        }
                        break;
                    }
                    "--host" => {
                        let Some(v) = args.get(i + 1) else {
                            return Err(format!("--host needs a value\n{usage}"));
                        };
                        host = v.clone();
                        i += 2;
                    }
                    "--label" => {
                        let Some(v) = args.get(i + 1) else {
                            return Err(format!("--label needs a value\n{usage}"));
                        };
                        label = Some(v.clone());
                        i += 2;
                    }
                    "--cwd" => {
                        let Some(v) = args.get(i + 1) else {
                            return Err(format!("--cwd needs a value\n{usage}"));
                        };
                        cwd = Some(v.clone());
                        i += 2;
                    }
                    "--command" | "-c" => {
                        let Some(v) = args.get(i + 1) else {
                            return Err(format!("{} needs a value\n{usage}", args[i]));
                        };
                        command = Some(v.clone());
                        i += 2;
                    }
                    other => return Err(format!("unknown argument `{other}`\n{usage}")),
                }
            }
            Ok(RexCliAction::Start { host, label, cwd, command })
        }
        "peers" => Ok(RexCliAction::Peers),
        "mcp" | "mcp-script" => {
            let is_script = args[0] == "mcp-script";
            let mut client_label = "icebow".to_owned();
            let mut server = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--client" | "--label" | "-C" => {
                        let Some(v) = args.get(i + 1) else {
                            return Err(format!("{} needs a value\n{usage}", args[i]));
                        };
                        client_label = v.clone();
                        i += 2;
                    }
                    "--server" | "-S" => {
                        let Some(v) = args.get(i + 1) else {
                            return Err(format!("{} needs a value\n{usage}", args[i]));
                        };
                        server = Some(v.clone());
                        i += 2;
                    }
                    other => return Err(format!("unknown argument `{other}`\n{usage}")),
                }
            }
            if is_script {
                Ok(RexCliAction::McpScript { client_label, server })
            } else {
                Ok(RexCliAction::Mcp { client_label, server })
            }
        }
        "skill" => {
            let mut label = "icebow".to_owned();
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--label" => {
                        let Some(v) = args.get(i + 1) else {
                            return Err(format!("--label needs a value\n{usage}"));
                        };
                        label = v.clone();
                        i += 2;
                    }
                    other => return Err(format!("unknown argument `{other}`\n{usage}")),
                }
            }
            Ok(RexCliAction::Skill { label })
        }
        "add" => {
            let Some(host) = args.get(1).cloned() else {
                return Err(format!("add needs a Rex Tailscale hostname\n{usage}"));
            };
            let mut label = None;
            let mut port = None;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--label" => {
                        let Some(v) = args.get(i + 1) else {
                            return Err(format!("--label needs a value\n{usage}"));
                        };
                        label = Some(v.clone());
                        i += 2;
                    }
                    "--port" => {
                        let Some(v) = args.get(i + 1) else {
                            return Err(format!("--port needs a value\n{usage}"));
                        };
                        port = Some(v.parse::<u16>().map_err(|_| format!("invalid port `{v}`\n{usage}"))?);
                        i += 2;
                    }
                    other => return Err(format!("unknown argument `{other}`\n{usage}")),
                }
            }
            Ok(RexCliAction::Add { host, label, port })
        }
        "remove" | "rm" => {
            let Some(id) = args.get(1).cloned() else {
                return Err(format!("remove needs a Rex host id or label\n{usage}"));
            };
            Ok(RexCliAction::Remove { id })
        }
        "on" | "off" => {
            let Some(id) = args.get(1).cloned() else {
                return Err(format!("{} needs a Rex host id or label\n{usage}", args[0]));
            };
            Ok(RexCliAction::Enable { id, enabled: args[0] == "on" })
        }
        "notify" => {
            let Some(id) = args.get(1).cloned() else {
                return Err(format!("notify needs a Rex host id and on|off\n{usage}"));
            };
            let on = match args.get(2).map(String::as_str) {
                Some("on" | "true" | "1") => true,
                Some("off" | "false" | "0") => false,
                _ => return Err(format!("notify needs on or off\n{usage}")),
            };
            Ok(RexCliAction::NotifyBlocked { id, notify_blocked: on })
        }
        other => Err(format!("unknown rex subcommand `{other}`\n{usage}")),
    }
}

fn rex_skill_markdown(client_label: &str) -> String {
    format!(
        "---\n\
name: icebow-rex\n\
description: Talk to connected Icebow computers and sessions from inside Rex using `rex -C {client_label} do icebow.*`.\n\
---\n\n\
# Talking to Icebow from Rex\n\n\
Icebow connects to this Rex server as client `{client_label}` over built-in Tailscale. Any shell or coding agent inside Rex can discover and invoke Icebow's actions without installing Tailscale on this host:\n\n\
```sh\n\
# Discover available Icebow actions and their schemas\n\
rex -C {client_label} actions\n\n\
# List Icebow sessions and registered projects\n\
rex -C {client_label} do icebow.list_sessions --json\n\n\
# Send a message to an Icebow session and auto-deliver the reply back to this Rex pane\n\
rex -C {client_label} do icebow.message_session session=<id> message=\"...\" reply_back=true --json\n\n\
# Or wait inline up to 25s (pass --timeout 30s when waiting > 10s)\n\
rex --timeout 30s -C {client_label} do icebow.message_session session=<id> message=\"...\" wait_seconds=20 --json\n\n\
# Start a new Icebow session in a registered project (supports wait_seconds and reply_back)\n\
rex -C {client_label} do icebow.start_session prompt=\"...\" folder=\"<project>\" reply_back=true --json\n\n\
# Wait for a running Icebow session to finish (or arm reply_back)\n\
rex --timeout 30s -C {client_label} do icebow.wait_session session=<id> wait_seconds=20 --json\n\n\
# Read the latest state and reply of an Icebow session\n\
rex -C {client_label} do icebow.read_session session=<id> --json\n\n\
# List Icebow computers & enabled AI providers (for consult / run_on_computer)\n\
rex -C {client_label} do icebow.list_computers --json\n\n\
# Consult another AI provider on Icebow (e.g. codex, claude, agy) with auto-reply\n\
rex -C {client_label} do icebow.consult agent=codex request=\"Review this diff\" reply_back=true --json\n\n\
# Send a sealed push notification to your phone via Icebow\n\
rex -C {client_label} do icebow.notify title=\"Training finished\" body=\"Loss 0.042\" --json\n\n\
# Hand a report or screenshot into an Icebow session for desktop/phone viewing\n\
rex -C {client_label} do icebow.hand_file session=<id> filename=report.md content=\"# Done\" --json\n\n\
# Run a shell command on a paired Icebow computer (e.g. Mac/Windows)\n\
rex -C {client_label} do icebow.run_on_computer computer=here command=\"uname -a\" --json\n\
```\n\n\
## Native MCP Server For Coding Agents Inside Rex\n\n\
Expose all `icebow.*` actions as native MCP tools (no shell escaping, automatic timeouts):\n\n\
- If `icebowd` is installed on the Rex host: run `icebowd rex mcp --client {client_label}` as a stdio MCP server.\n\
- On headless Linux Rex hosts without `icebowd`: export a zero-dependency Python 3 bridge with `icebowd rex mcp-script --client {client_label} > icebow-rex-mcp.py && chmod +x icebow-rex-mcp.py`.\n"
    )
}

fn rex_cmd(args: &[String]) -> Result<String, String> {
    let call = match parse_rex_args(args)? {
        RexCliAction::Skill { label } => return Ok(rex_skill_markdown(&label)),
        RexCliAction::Mcp { client_label, server } => {
            icebowd::rex_mcp::serve_rex_mcp(icebowd::rex_mcp::RexMcpConfig { client_label, server, rex_bin: None });
            return Ok(String::new());
        }
        RexCliAction::McpScript { client_label, server } => {
            return Ok(icebowd::rex_mcp::portable_python_script(&client_label, server.as_deref()));
        }
        RexCliAction::List { host } => Call::RexList { host },
        RexCliAction::Start { host, label, cwd, command } => Call::RexStart {
            host,
            label,
            cwd,
            command,
            notify_on_done: false,
            include_reply_hint: false,
            from_session: None,
            wait_seconds: 0,
        },
        RexCliAction::Add { host, label, port } => {
            Call::RexAddHost { label, host, port, endpoints: Vec::new(), icon: None }
        }
        RexCliAction::Remove { id } => Call::RexRemoveHost { id },
        RexCliAction::Enable { id, enabled } => Call::RexSetEnabled { id, enabled },
        RexCliAction::NotifyBlocked { id, notify_blocked } => Call::RexSetNotifyBlocked { id, notify_blocked },
        RexCliAction::Peers => Call::RexTailnetPeers {},
    };
    let answer = icebow_client::ask_once(&icebow_link::home(), call)?;
    Ok(serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()))
}

enum ProxyCliAction {
    Show,
    Update { mode: Option<ProxyMode>, url: Option<String>, no_proxy: Option<String> },
}

fn parse_proxy_args(args: &[String]) -> Result<ProxyCliAction, String> {
    let usage = "usage: icebowd proxy [system | none | <url>] [--no-proxy <list>]";
    if args.is_empty() {
        return Ok(ProxyCliAction::Show);
    }
    let mut mode = None;
    let mut url = None;
    let mut no_proxy = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--no-proxy" => {
                let raw = args.get(i + 1).ok_or_else(|| format!("missing value after --no-proxy\n{usage}"))?;
                no_proxy = Some(raw.clone());
                i += 2;
            }
            flag if flag.starts_with('-') => {
                return Err(format!("unknown proxy flag `{flag}`\n{usage}"));
            }
            pos => {
                if mode.is_some() || url.is_some() {
                    return Err(format!("unexpected argument `{pos}`\n{usage}"));
                }
                if let Some(parsed_mode) = ProxyMode::parse(pos) {
                    if parsed_mode == ProxyMode::Custom {
                        return Err(format!(
                            "pass a proxy URL (e.g. http://127.0.0.1:7890) instead of `custom`\n{usage}"
                        ));
                    }
                    mode = Some(parsed_mode);
                } else {
                    let valid = ProxySettings::validate_url(pos)?;
                    mode = Some(ProxyMode::Custom);
                    url = Some(valid);
                }
                i += 1;
            }
        }
    }
    Ok(ProxyCliAction::Update { mode, url, no_proxy })
}

fn format_proxy_summary(proxy: &ProxySettings) -> String {
    match proxy.mode {
        ProxyMode::System => "Proxy: system.".to_owned(),
        ProxyMode::None => "Proxy: none (direct).".to_owned(),
        ProxyMode::Custom => {
            let redacted = ProxySettings::redact_url(&proxy.url);
            if proxy.no_proxy.is_empty() {
                format!("Proxy: {redacted}.")
            } else {
                format!("Proxy: {redacted} (bypass: {}).", proxy.no_proxy)
            }
        }
    }
}

fn proxy_cmd(args: &[String]) -> Result<String, String> {
    match parse_proxy_args(args)? {
        ProxyCliAction::Show => ask(Call::Settings {}, |update| match update {
            icebow_client::Update::Settings(settings) => Some(format_proxy_summary(&settings.proxy)),
            _ => None,
        }),
        ProxyCliAction::Update { mode, url, no_proxy } => {
            let mut next = if url.is_some() && no_proxy.is_some() {
                ProxySettings {
                    mode: mode.unwrap_or(ProxyMode::Custom),
                    url: url.unwrap_or_default(),
                    no_proxy: no_proxy.unwrap_or_default(),
                }
            } else {
                let current_json = ask(Call::Settings {}, |update| match update {
                    icebow_client::Update::Settings(settings) => serde_json::to_string(&settings.proxy).ok(),
                    _ => None,
                })?;
                let mut current: ProxySettings = serde_json::from_str(&current_json)
                    .map_err(|err| format!("Could not read proxy settings: {err}"))?;
                if let Some(m) = mode {
                    current.mode = m;
                }
                if let Some(u) = url {
                    current.url = u;
                }
                if let Some(np) = no_proxy {
                    current.no_proxy = np;
                }
                current
            };
            next = next.normalized()?;
            let encoded = serde_json::to_string(&next).map_err(|err| err.to_string())?;
            ask(Call::Set { key: "proxy".to_owned(), value: encoded }, |update| match update {
                icebow_client::Update::Settings(settings) => Some(format_proxy_summary(&settings.proxy)),
                _ => None,
            })
        }
    }
}

fn name(name: &str) -> Result<String, String> {
    ask(Call::Set { key: "name".to_owned(), value: name.to_owned() }, |update| match update {
        icebow_client::Update::Settings(settings) => Some(format!("This host is called {}.", settings.name)),
        _ => None,
    })
}

fn pair(code: &str) -> Result<String, String> {
    let name = icebow_link::machine_name().unwrap_or_else(|| "Another computer".to_owned());
    let joined = icebow_client::join(&icebow_link::home(), code, &name, true)?;
    let other = joined.name.unwrap_or_else(|| "The other computer".to_owned());
    Ok(format!("{other} and this computer now see each other's sessions."))
}

/// Opens Icebow in browsers, closes it there, or gives an address that lets one in.
fn web(args: &[String]) -> Result<String, String> {
    const HOW: &str = "usage: icebowd web [on [--port <port>] [--address <https://name>] | off]";
    let set = |web: Option<WebDoor>| {
        let web = web.map(icebowd::door_at).transpose().map_err(|why| format!("{why:#}"))?;
        ask(Call::SetWeb { web: web.clone() }, |update| match update {
            // Those from before it was changed may come first.
            icebow_client::Update::Settings(settings) if settings.web == web => Some(match &settings.web {
                Some(door) if door.address.is_empty() => {
                    format!("Icebow opens in browsers on this computer, at port {}.", door.port)
                }
                Some(door) => {
                    format!("Icebow opens in browsers at port {}, for your proxy at {}.", door.port, door.address)
                }
                None => "Icebow does not open in browsers here.".to_owned(),
            }),
            _ => None,
        })
    };
    let address = || {
        ask(Call::OpenWeb {}, |update| match update {
            icebow_client::Update::WebAddress(address) => Some(format!(
                "Open this address in the browser you want to use. It works once, for five minutes:\n\n{address}"
            )),
            _ => None,
        })
    };
    let [first, rest @ ..] = args else {
        return address().map_err(|why| format!("{why}\nTo open it: icebowd web on"));
    };
    match (first.as_str(), rest) {
        ("off", []) => set(None),
        ("on", options) => {
            let mut door = WebDoor::default();
            for option in options.chunks(2) {
                match option {
                    [name, port] if name == "--port" => {
                        door.port = port.parse().map_err(|_| format!("not a port: {port}\n{HOW}"))?;
                    }
                    [name, address] if name == "--address" => door.address.clone_from(address),
                    _ => return Err(HOW.into()),
                }
            }
            Ok(format!("{}\n{}", set(Some(door))?, address()?))
        }
        _ => Err(HOW.into()),
    }
}

fn invite() -> Result<String, String> {
    ask(Call::Invite {}, |update| match update {
        icebow_client::Update::Invited(offered) => Some(format!(
            "{}\n\nOn another network, use this long code instead:\n{}",
            offered.code,
            offered.long.to_text()
        )),
        _ => None,
    })
}

fn state_label(state: SessionState) -> &'static str {
    match state {
        SessionState::Running => "running",
        SessionState::Waiting => "waiting",
        SessionState::Done => "done",
        SessionState::Stopped => "stopped",
    }
}

fn parse_timeout(value: &str) -> Result<Duration, String> {
    let secs: u64 = value.parse().map_err(|_| format!("invalid --timeout seconds: {value}"))?;
    Ok(Duration::from_secs(secs))
}

fn parse_ls(args: &[String]) -> Result<(bool, bool), String> {
    let (mut all, mut json) = (false, false);
    for arg in args {
        match arg.as_str() {
            "--all" | "-a" => all = true,
            "--json" => json = true,
            other => return Err(format!("unknown ls flag: {other}\nusage: icebowd ls [--all|-a] [--json]")),
        }
    }
    Ok((all, json))
}

fn parse_run(args: &[String]) -> Result<(RunOptions, bool), String> {
    let mut opts = RunOptions::default();
    let mut json = false;
    let mut worktree = false;
    let mut branch: Option<String> = None;
    let mut prompt_parts = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--cwd" | "-C" => {
                let folder = args.get(i + 1).ok_or("missing path after --cwd")?;
                let abs = std::path::absolute(folder).map_err(|why| format!("{folder}: {why}"))?;
                opts.folders.push(abs.to_string_lossy().into_owned());
                i += 2;
            }
            "--agent" => {
                opts.agent = Some(args.get(i + 1).ok_or("missing agent id after --agent")?.clone());
                i += 2;
            }
            "--model" => {
                opts.model = Some(args.get(i + 1).ok_or("missing model after --model")?.clone());
                i += 2;
            }
            "--effort" => {
                opts.effort = Some(args.get(i + 1).ok_or("missing effort after --effort")?.clone());
                i += 2;
            }
            "--option" => {
                let raw = args.get(i + 1).ok_or("missing key=value after --option")?;
                let (id, value) = raw.split_once('=').ok_or("--option takes <id>=<value>")?;
                opts.chosen.push(icebow_proto::Chosen { id: id.trim().to_owned(), value: value.trim().to_owned() });
                i += 2;
            }
            "--worktree" | "-w" => {
                worktree = true;
                i += 1;
            }
            "--branch" | "-b" => {
                branch = Some(args.get(i + 1).ok_or("missing branch name after --branch")?.clone());
                i += 2;
            }
            "--wait" => {
                opts.wait = true;
                i += 1;
            }
            "--timeout" => {
                let raw = args.get(i + 1).ok_or("missing seconds after --timeout")?;
                opts.timeout = Some(parse_timeout(raw)?);
                i += 2;
            }
            "--json" => {
                json = true;
                i += 1;
            }
            "--" => {
                prompt_parts.extend(args[i + 1..].iter().cloned());
                break;
            }
            flag if flag.starts_with('-') && prompt_parts.is_empty() => {
                return Err(format!(
                    "unknown run flag: {flag}\nusage: icebowd run [--cwd <folder>]... [--worktree] [--branch <name>] [--agent <id>] [--model <id>] [--effort <val>] [--option <id=val>]... [--wait] [--timeout <secs>] [--json] <prompt>"
                ));
            }
            part => {
                prompt_parts.push(part.to_owned());
                i += 1;
            }
        }
    }
    opts.prompt = prompt_parts.join(" ");
    if opts.prompt.trim().is_empty() {
        return Err("usage: icebowd run [--cwd <folder>]... [--worktree] [--branch <name>] [--agent <id>] [--model <id>] [--effort <val>] [--option <id=val>]... [--wait] [--timeout <secs>] [--json] <prompt>".into());
    }
    opts.branching = match (branch, worktree) {
        (Some(name), _) => Some(Branching::Existing { branch: name }),
        (None, true) => Some(Branching::New { from: Base::Current }),
        (None, false) => None,
    };
    Ok((opts, json))
}

fn parse_send(args: &[String]) -> Result<(SessionId, String, bool, Option<Duration>, bool), String> {
    let (mut wait, mut timeout, mut json) = (false, None, false);
    let mut positional = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--wait" if positional.is_empty() => {
                wait = true;
                i += 1;
            }
            "--timeout" if positional.is_empty() => {
                let raw = args.get(i + 1).ok_or("missing seconds after --timeout")?;
                timeout = Some(parse_timeout(raw)?);
                i += 2;
            }
            "--json" if positional.is_empty() => {
                json = true;
                i += 1;
            }
            "--" => {
                positional.extend(args[i + 1..].iter().cloned());
                break;
            }
            flag if flag.starts_with('-') && positional.is_empty() => {
                return Err(format!(
                    "unknown send flag: {flag}\nusage: icebowd send [--wait] [--timeout <secs>] [--json] <session> <prompt>"
                ));
            }
            part => {
                positional.push(part.to_owned());
                i += 1;
            }
        }
    }
    if positional.len() < 2 {
        return Err("usage: icebowd send [--wait] [--timeout <secs>] [--json] <session> <prompt>".into());
    }
    let session = SessionId(positional.remove(0));
    let prompt = positional.join(" ");
    Ok((session, prompt, wait, timeout, json))
}

fn parse_wait(args: &[String]) -> Result<(SessionId, Option<Duration>, bool), String> {
    let (mut timeout, mut json) = (None, false);
    let mut session: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--timeout" => {
                let raw = args.get(i + 1).ok_or("missing seconds after --timeout")?;
                timeout = Some(parse_timeout(raw)?);
                i += 2;
            }
            "--json" => {
                json = true;
                i += 1;
            }
            flag if flag.starts_with('-') => {
                return Err(format!(
                    "unknown wait flag: {flag}\nusage: icebowd wait [--timeout <secs>] [--json] <session>"
                ));
            }
            id if session.is_none() => {
                session = Some(id.to_owned());
                i += 1;
            }
            other => return Err(format!("unexpected argument: {other}")),
        }
    }
    let session = session.ok_or("usage: icebowd wait [--timeout <secs>] [--json] <session>")?;
    Ok((SessionId(session), timeout, json))
}

fn parse_logs(args: &[String]) -> Result<(SessionId, bool), String> {
    let mut json = false;
    let mut session: Option<String> = None;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                return Err(format!("unknown logs flag: {flag}\nusage: icebowd logs [--json] <session>"));
            }
            id if session.is_none() => session = Some(id.to_owned()),
            other => return Err(format!("unexpected argument: {other}")),
        }
    }
    let session = session.ok_or("usage: icebowd logs [--json] <session>")?;
    Ok((SessionId(session), json))
}

fn format_run_result(result: &RunResult, json: bool) -> Result<String, String> {
    if json {
        return serde_json::to_string_pretty(result).map_err(|why| why.to_string());
    }
    match &result.reply {
        Some(reply) if !reply.trim().is_empty() => {
            Ok(format!("{} [{}]\n\n{}", result.session.0, state_label(result.state), reply))
        }
        _ => Ok(format!("{} [{}]", result.session.0, state_label(result.state))),
    }
}

fn agents_cmd(args: &[String]) -> Result<String, String> {
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            other => return Err(format!("unknown agents flag: {other}\nusage: icebowd agents [--json]")),
        }
    }
    let host = Host::Here(icebow_link::home());
    let settings = icebow_client::host_settings(&host)?;
    let enabled: Vec<_> = settings.agents.iter().filter(|a| a.found && !a.disabled).collect();
    if json {
        return serde_json::to_string_pretty(&enabled).map_err(|why| why.to_string());
    }
    if enabled.is_empty() {
        return Ok("No enabled agents.".to_owned());
    }
    let mut out = Vec::new();
    for agent in enabled {
        let usual = settings.taking.as_deref().is_some_and(|t| t == agent.name || t == agent.id);
        let tag = if usual { " [default]" } else { "" };
        out.push(format!("{} ({}){tag}", agent.name, agent.id));
        if let Some(model_opt) = agent.options.iter().find(|o| o.kind() == Some(icebow_proto::OptionKind::Model)) {
            let default_val = if !model_opt.chosen.is_empty() { &model_opt.chosen } else { &model_opt.current };
            for c in &model_opt.choices {
                let mark = if c.value == *default_val { "*" } else { " " };
                out.push(format!("  {mark} {} ({})", c.name, c.value));
            }
        } else {
            out.push("  (models not cached yet)".to_owned());
        }
    }
    Ok(out.join("\n"))
}

fn ls_cmd(args: &[String]) -> Result<String, String> {
    let (all, json) = parse_ls(args)?;
    let host = Host::Here(icebow_link::home());
    let sessions = icebow_client::list_sessions(&host, all)?;
    if json {
        return serde_json::to_string_pretty(&sessions).map_err(|why| why.to_string());
    }
    if sessions.is_empty() {
        return Ok("No sessions.".to_owned());
    }
    let lines: Vec<String> = sessions
        .into_iter()
        .map(|session| {
            let projects = if session.projects.is_empty() { "-".to_owned() } else { session.projects.join(",") };
            let branch = session.worktree_branch.as_deref().map(|b| format!(" ({b})")).unwrap_or_default();
            format!("{:<6} {:<10} {}{}  {}", session.id.0, state_label(session.state), projects, branch, session.title)
        })
        .collect();
    Ok(lines.join("\n"))
}

fn run_cmd(args: &[String]) -> Result<String, String> {
    let (opts, json) = parse_run(args)?;
    let host = Host::Here(icebow_link::home());
    let result = icebow_client::start_session(&host, opts)?;
    format_run_result(&result, json)
}

fn send_cmd(args: &[String]) -> Result<String, String> {
    let (session, prompt, wait, timeout, json) = parse_send(args)?;
    let host = Host::Here(icebow_link::home());
    let result = icebow_client::send_to_session(&host, &session, &prompt, wait, timeout)?;
    format_run_result(&result, json)
}

fn wait_cmd(args: &[String]) -> Result<String, String> {
    let (session, timeout, json) = parse_wait(args)?;
    let host = Host::Here(icebow_link::home());
    let result = icebow_client::wait_for_session(&host, &session, timeout)?;
    format_run_result(&result, json)
}

fn logs_cmd(args: &[String]) -> Result<String, String> {
    let (session, json) = parse_logs(args)?;
    let host = Host::Here(icebow_link::home());
    let entries = icebow_client::session_logs(&host, &session)?;
    if json {
        return serde_json::to_string_pretty(&entries).map_err(|why| why.to_string());
    }
    if entries.is_empty() {
        return Ok("No entries.".to_owned());
    }
    let lines: Vec<String> = entries.into_iter().map(|entry| format!("[{}] {}", entry.role, entry.text)).collect();
    Ok(lines.join("\n"))
}

fn guardian_cmd(value: &str) -> Result<String, String> {
    let normalized = match value {
        "on" | "true" | "1" => "true",
        "off" | "false" | "0" => "false",
        other => return Err(format!("usage: icebowd guardian <on|off> (got {other})")),
    };
    ask(Call::Set { key: "guardian".to_owned(), value: normalized.to_owned() }, |update| match update {
        icebow_client::Update::Settings(settings) => Some(if settings.guardian {
            "Guardian auto-review is on for new sessions.".to_owned()
        } else {
            "Guardian auto-review is off.".to_owned()
        }),
        _ => None,
    })
}

fn parse_profile_set(args: &[String]) -> Result<(String, icebowd::profiles::AgentProfile), String> {
    let Some(id) = args.first() else {
        return Err("usage: icebowd profile set <id> [--extends <base>] [--label <name>] [--env K=V]... [--disable-tool <name>]... [--arg <arg>]... [--notes <text>]".into());
    };
    if !icebowd::profiles::valid_id(id) {
        return Err(format!("invalid profile id `{id}` (use 1-48 ASCII letters, digits, '-', '_', '.')"));
    }
    let mut profile = icebowd::profiles::AgentProfile::default();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--extends" => {
                profile.extends = Some(args.get(i + 1).ok_or("missing agent id after --extends")?.clone());
                i += 2;
            }
            "--label" => {
                profile.label = Some(args.get(i + 1).ok_or("missing label after --label")?.clone());
                i += 2;
            }
            "--notes" => {
                profile.notes = Some(args.get(i + 1).ok_or("missing text after --notes")?.clone());
                i += 2;
            }
            "--arg" => {
                profile.args.push(args.get(i + 1).ok_or("missing argument after --arg")?.clone());
                i += 2;
            }
            "--disable-tool" => {
                profile.disabled_tools.push(args.get(i + 1).ok_or("missing tool name after --disable-tool")?.clone());
                i += 2;
            }
            "--env" => {
                let raw = args.get(i + 1).ok_or("missing KEY=VALUE after --env")?;
                let (k, v) =
                    raw.split_once('=').ok_or_else(|| format!("expected KEY=VALUE after --env, got `{raw}`"))?;
                profile.env.insert(k.to_owned(), Some(v.to_owned()));
                i += 2;
            }
            "--unset-env" => {
                let key = args.get(i + 1).ok_or("missing key after --unset-env")?;
                profile.env.insert(key.clone(), None);
                i += 2;
            }
            "--command" => {
                let cmd = args.get(i + 1).ok_or("missing command after --command")?;
                profile.command = cmd.split_whitespace().map(str::to_owned).collect();
                i += 2;
            }
            other => return Err(format!("unknown profile set flag: {other}")),
        }
    }
    if profile.extends.is_none() && profile.command.is_empty() {
        return Err("profile set requires --extends <base> or --command <cmd>".into());
    }
    Ok((id.clone(), profile))
}

fn profile_cmd(args: &[String]) -> Result<String, String> {
    let home = icebow_link::home();
    match args {
        [sub] | [sub, _] if sub == "ls" => {
            let json = args.get(1).is_some_and(|f| f == "--json");
            if args.len() == 2 && !json {
                return Err("usage: icebowd profile ls [--json]".into());
            }
            let file = icebowd::profiles::load(&home).map_err(|e| format!("{e:#}"))?;
            if json {
                return serde_json::to_string_pretty(&file.profiles).map_err(|e| e.to_string());
            }
            if file.profiles.is_empty() {
                return Ok(format!("No profiles in {}.", icebowd::profiles::path(&home).display()));
            }
            let lines: Vec<String> = file
                .profiles
                .iter()
                .map(|(id, p)| {
                    let label = p.label.as_deref().unwrap_or(id);
                    let base = p.extends.as_deref().unwrap_or("custom");
                    format!("{id:<20} {label:<24} extends={base}")
                })
                .collect();
            Ok(lines.join("\n"))
        }
        [sub, rest @ ..] if sub == "set" => {
            let (id, profile) = parse_profile_set(rest)?;
            let mut file = icebowd::profiles::load(&home).map_err(|e| format!("{e:#}"))?;
            file.profiles.insert(id.clone(), profile);
            icebowd::profiles::save(&home, &file).map_err(|e| format!("{e:#}"))?;
            let _ = icebow_client::ask_once(&home, Call::ProbeAgents {});
            Ok(format!("Saved profile `{id}` in {}.", icebowd::profiles::path(&home).display()))
        }
        [sub, id] if sub == "rm" => {
            let mut file = icebowd::profiles::load(&home).map_err(|e| format!("{e:#}"))?;
            if file.profiles.remove(id).is_none() {
                return Err(format!("No profile called `{id}`."));
            }
            icebowd::profiles::save(&home, &file).map_err(|e| format!("{e:#}"))?;
            let _ = icebow_client::ask_once(&home, Call::ProbeAgents {});
            Ok(format!("Removed profile `{id}`."))
        }
        _ => Err("usage: icebowd profile <ls [--json] | set <id> ... | rm <id>>".into()),
    }
}

fn plugin_cmd(args: &[String]) -> Result<String, String> {
    let home = icebow_link::home();
    match args {
        [] => plugin_cmd(&["ls".to_owned()]),
        [sub, rest @ ..] if sub == "ls" || sub == "list" => {
            let json_out = match rest {
                [] => false,
                [flag] if flag == "--json" => true,
                _ => return Err("usage: icebowd plugin ls [--json]".into()),
            };
            let ans = icebow_client::ask_once(&home, Call::ListPlugins {})?;
            if json_out {
                return serde_json::to_string_pretty(&ans["plugins"]).map_err(|e| e.to_string());
            }
            let list: Vec<icebow_proto::PluginSummary> =
                serde_json::from_value(ans["plugins"].clone()).unwrap_or_default();
            if list.is_empty() {
                return Ok("No plugins installed.".into());
            }
            Ok(list
                .iter()
                .map(|p| {
                    let state = if !p.enabled {
                        "disabled"
                    } else if p.running {
                        "running"
                    } else {
                        "enabled"
                    };
                    format!(
                        "{:<22} v{:<8} {:<10} tools={} canvases={}",
                        p.id,
                        p.version,
                        state,
                        p.tools.len(),
                        p.canvases.len()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        [sub, rest @ ..] if sub == "builtins" => {
            let json_out = match rest {
                [] => false,
                [flag] if flag == "--json" => true,
                _ => return Err("usage: icebowd plugin builtins [--json]".into()),
            };
            let ans = icebow_client::ask_once(&home, Call::ListPlugins {})?;
            if json_out {
                return serde_json::to_string_pretty(&ans["built_in_plugins"]).map_err(|e| e.to_string());
            }
            let list: Vec<icebow_proto::BuiltInPlugin> =
                serde_json::from_value(ans["built_in_plugins"].clone()).unwrap_or_default();
            if list.is_empty() {
                return Ok("No built-in plugins available.".into());
            }
            Ok(list
                .iter()
                .map(|p| format!("{:<22} v{:<8} {}", p.id, p.version, p.name))
                .collect::<Vec<_>>()
                .join("\n"))
        }
        [sub, id] if sub == "add-builtin" => {
            let ans = icebow_client::ask_once(&home, Call::InstallBuiltInPlugin { plugin: id.clone() })?;
            let p: icebow_proto::PluginSummary =
                serde_json::from_value(ans["plugin"].clone()).map_err(|e| e.to_string())?;
            Ok(format!("Installed built-in plugin `{}` ({}) v{}.", p.id, p.name, p.version))
        }
        [sub, target] if sub == "add" => {
            let trimmed = target.trim();
            let spec = if trimmed.starts_with("github:")
                || trimmed.starts_with("https://")
                || trimmed.starts_with("http://")
            {
                trimmed.to_owned()
            } else {
                std::path::absolute(trimmed)
                    .map_err(|e| format!("{trimmed}: {e}"))?
                    .to_string_lossy()
                    .into_owned()
            };
            let ans = icebow_client::ask_once(&home, Call::AddPlugin { path: spec })?;
            let p: icebow_proto::PluginSummary =
                serde_json::from_value(ans["plugin"].clone()).map_err(|e| e.to_string())?;
            Ok(format!("Installed plugin `{}` ({}) v{}.{}", p.id, p.name, p.version, unasked_warnings(&p)))
        }
        [sub, rest @ ..] if sub == "check-updates" => {
            let mut json_out = false;
            let mut target_plugin: Option<String> = None;
            for arg in rest {
                if arg == "--json" {
                    json_out = true;
                } else if target_plugin.is_none() && !arg.starts_with('-') {
                    target_plugin = Some(arg.clone());
                } else {
                    return Err("usage: icebowd plugin check-updates [<id>] [--json]".into());
                }
            }
            let ans = icebow_client::ask_once(&home, Call::CheckPluginUpdates { plugin: target_plugin })?;
            if json_out {
                return serde_json::to_string_pretty(&ans["plugins"]).map_err(|e| e.to_string());
            }
            let list: Vec<icebow_proto::PluginSummary> =
                serde_json::from_value(ans["plugins"].clone()).unwrap_or_default();
            let updates: Vec<String> = list
                .iter()
                .filter_map(|p| {
                    let u = p.update.as_ref()?;
                    let kind = if u.modified_locally {
                        format!("modified locally -> bundled v{}", u.available_version)
                    } else {
                        format!("v{} -> v{}", p.version, u.available_version)
                    };
                    Some(format!("{:<22} {}", p.id, kind))
                })
                .collect();
            if updates.is_empty() {
                Ok("All plugins are up to date.".into())
            } else {
                Ok(updates.join("\n"))
            }
        }
        [sub, rest @ ..] if sub == "update" => {
            let mut yes = false;
            let mut target_id: Option<String> = None;
            for arg in rest {
                if arg == "--yes" || arg == "-y" {
                    yes = true;
                } else if target_id.is_none() && !arg.starts_with('-') {
                    target_id = Some(arg.clone());
                } else {
                    return Err("usage: icebowd plugin update <id> [--yes]".into());
                }
            }
            let Some(id) = target_id else {
                return Err("usage: icebowd plugin update <id> [--yes]".into());
            };
            let prev_ans = icebow_client::ask_once(&home, Call::PreviewPluginUpdate { plugin: id.clone() })?;
            let preview: icebow_proto::PluginUpdatePreview =
                serde_json::from_value(prev_ans["preview"].clone()).map_err(|e| e.to_string())?;
            if !preview.warnings.is_empty() && !yes {
                let mut msg = vec![format!(
                    "Update `{}` ({}) v{} -> v{} has permission notices:",
                    preview.plugin, preview.name, preview.current_version, preview.next_version
                )];
                for w in &preview.warnings {
                    msg.push(format!("  - {w}"));
                }
                msg.push(format!("Re-run `icebowd plugin update {id} --yes` to apply."));
                return Err(msg.join("\n"));
            }
            let ans = icebow_client::ask_once(
                &home,
                Call::ApplyPluginUpdate { plugin: id.clone(), expected_hash: preview.staged_hash },
            )?;
            let p: icebow_proto::PluginSummary =
                serde_json::from_value(ans["plugin"].clone()).map_err(|e| e.to_string())?;
            Ok(format!("Updated plugin `{}` ({}) v{} -> v{}.", p.id, p.name, preview.current_version, p.version))
        }
        [sub, rest @ ..] if sub == "add-mcp" => {
            let parsed = parse_add_mcp(rest)?;
            let ans = icebow_client::ask_once(
                &home,
                Call::AddMcpPlugin {
                    id: parsed.id,
                    name: parsed.name,
                    command: parsed.command,
                    env: parsed.env,
                    secret_env: parsed.secret_env,
                    url: None,
                    auth_provider: None,
                },
            )?;
            let p: icebow_proto::PluginSummary =
                serde_json::from_value(ans["plugin"].clone()).map_err(|e| e.to_string())?;
            let warning = unasked_warnings(&p);
            Ok(format!("Mounted MCP server `{}` ({}) with {} tool(s).{warning}", p.id, p.name, p.tools.len()))
        }
        [sub, id] if sub == "reload" => {
            let ans = icebow_client::ask_once(&home, Call::ReloadPlugin { plugin: id.clone() })?;
            let p: icebow_proto::PluginSummary =
                serde_json::from_value(ans["plugin"].clone()).map_err(|e| e.to_string())?;
            Ok(format!("Reloaded plugin `{}` (v{}).", p.id, p.version))
        }
        [sub, id] if sub == "enable" || sub == "disable" => {
            let enabled = sub == "enable";
            let ans = icebow_client::ask_once(
                &home,
                Call::SetPluginEnabled { plugin: id.clone(), enabled, local_only: false },
            )?;
            let p: icebow_proto::PluginSummary =
                serde_json::from_value(ans["plugin"].clone()).map_err(|e| e.to_string())?;
            Ok(format!("Plugin `{}` is now {}.", p.id, if p.enabled { "enabled" } else { "disabled" }))
        }
        [sub, id] if sub == "rm" || sub == "remove" => {
            let ans = icebow_client::ask_once(&home, Call::RemovePlugin { plugin: id.clone() })?;
            if ans["removed"].as_bool() == Some(true) {
                Ok(format!("Removed plugin `{id}`."))
            } else {
                Err(format!("No plugin called `{id}` is installed."))
            }
        }
        _ => Err(
            "usage: icebowd plugin <ls [--json] | builtins [--json] | add-builtin <id> | add <folder|github:owner/repo[:subdir]|https://.../release.json> | add-mcp <id> [--name <label>] [--env K=V]... [--secret-env ENV=SECRET]... -- <cmd...> | check-updates [<id>] [--json] | update <id> [--yes] | reload <id> | enable <id> | disable <id> | rm <id>>"
                .into(),
        ),
    }
}

/// What to print after adding `plugin`: a line for each thing Windows cannot keep from it.
fn unasked_warnings(plugin: &icebow_proto::PluginSummary) -> String {
    let mut warnings = String::new();
    if plugin.reads_user_files {
        warnings += "\nWarning: Windows cannot limit this plugin's program. It can read any file you can, not only your projects.";
    }
    if plugin.records {
        warnings += "\nWarning: Windows cannot keep this plugin's program from the microphone. It can record with it.";
    }
    warnings
}

struct ParsedAddMcp {
    id: String,
    name: Option<String>,
    env: std::collections::BTreeMap<String, String>,
    secret_env: std::collections::BTreeMap<String, String>,
    command: Vec<String>,
}

fn parse_add_mcp(args: &[String]) -> Result<ParsedAddMcp, String> {
    let usage =
        "usage: icebowd plugin add-mcp <id> [--name <label>] [--env K=V]... [--secret-env ENV=SECRET]... -- <cmd...>";
    let Some(id) = args.first().filter(|s| !s.starts_with('-')).cloned() else {
        return Err(usage.into());
    };
    let mut name = None;
    let mut env = std::collections::BTreeMap::new();
    let mut secret_env = std::collections::BTreeMap::new();
    let mut command = Vec::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--name" => {
                name = Some(args.get(i + 1).ok_or("missing label after --name")?.clone());
                i += 2;
            }
            "--env" => {
                let raw = args.get(i + 1).ok_or("missing K=V after --env")?;
                let (k, v) = raw.split_once('=').ok_or("--env expects KEY=VALUE")?;
                env.insert(k.trim().to_owned(), v.to_owned());
                i += 2;
            }
            "--secret-env" => {
                let raw = args.get(i + 1).ok_or("missing ENV=SECRET after --secret-env")?;
                let (k, v) = raw.split_once('=').ok_or("--secret-env expects ENV_VAR=SECRET_KEY")?;
                secret_env.insert(k.trim().to_owned(), v.trim().to_owned());
                i += 2;
            }
            "--" => {
                command.extend(args[i + 1..].iter().cloned());
                break;
            }
            other if !other.starts_with('-') => {
                command.extend(args[i..].iter().cloned());
                break;
            }
            flag => return Err(format!("unknown add-mcp flag `{flag}`\n{usage}")),
        }
    }
    if command.is_empty() {
        return Err(usage.into());
    }
    Ok(ParsedAddMcp { id, name, env, secret_env, command })
}

fn parse_screen_service_install(args: &[String]) -> Result<(Option<std::path::PathBuf>, Option<String>), String> {
    let usage = "usage: icebowd screen-service install [--host-exe <path>] [--user-sid <sid>]";
    let mut host_exe = None;
    let mut user_sid = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--host-exe" => {
                let Some(val) = args.get(i + 1) else {
                    return Err(format!("missing path after --host-exe\n{usage}"));
                };
                host_exe = Some(std::path::PathBuf::from(val));
                i += 2;
            }
            "--user-sid" => {
                let Some(val) = args.get(i + 1) else {
                    return Err(format!("missing SID after --user-sid\n{usage}"));
                };
                user_sid = Some(val.clone());
                i += 2;
            }
            other => return Err(format!("unknown flag `{other}`\n{usage}")),
        }
    }
    Ok((host_exe, user_sid))
}

fn screen_service_cmd(args: &[String]) -> Result<String, String> {
    match args {
        [sub, rest @ ..] if sub == "install" => {
            let (host_exe, user_sid) = parse_screen_service_install(rest)?;
            icebowd::screen_service_install(host_exe.as_deref(), user_sid.as_deref()).map_err(|why| format!("{why:#}"))
        }
        [sub] if sub == "uninstall" => icebowd::screen_service_uninstall().map_err(|why| format!("{why:#}")),
        [sub] if sub == "status" => Ok(icebowd::screen_service_status()),
        _ => Err("usage: icebowd screen-service [install | uninstall | status]".to_owned()),
    }
}

fn main() -> std::process::ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(unix)]
    if let [command, sock, sep, program, rest @ ..] = arguments.as_slice()
        && command == "plugin-proxy-forward"
        && sep == "--"
    {
        return icebowd::run_plugin_proxy_forward(std::path::Path::new(sock), program, rest);
    }
    icebowd::keep_own_bundle();
    if arguments == ["screen-service"] {
        return match icebowd::run_screen_service() {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(why) => {
                eprintln!("icebowd: {why:#}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    if let [command, pipe] = arguments.as_slice()
        && command == "screen-helper"
    {
        return match icebowd::run_screen_helper(pipe) {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(why) => {
                eprintln!("icebowd: {why:#}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    if let [command, rest @ ..] = arguments.as_slice()
        && command == "screen-service"
    {
        return match screen_service_cmd(rest) {
            Ok(text) => {
                if !text.is_empty() {
                    println!("{text}");
                }
                std::process::ExitCode::SUCCESS
            }
            Err(why) => {
                eprintln!("icebowd: {why}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
    runtime.block_on(async_main(arguments))
}

async fn async_main(arguments: Vec<String>) -> std::process::ExitCode {
    if let [command, home, folder, session, id] = arguments.as_slice()
        && (command.as_str(), home.as_str(), session.as_str()) == ("tool", "--home", "--session")
    {
        icebowd::serve_tools(std::path::Path::new(folder), id);
        return std::process::ExitCode::SUCCESS;
    }
    if let [command, home, folder, op] = arguments.as_slice()
        && (command.as_str(), home.as_str()) == ("git-credential", "--home")
    {
        return match icebowd::run_git_credential(std::path::Path::new(folder), op).await {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(why) => {
                eprintln!("icebowd git-credential: {why:#}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    let told = match arguments.as_slice() {
        [command, rest @ ..] if command == "agents" => Some(agents_cmd(rest)),
        [command, rest @ ..] if command == "ls" => Some(ls_cmd(rest)),
        [command, rest @ ..] if command == "run" => Some(run_cmd(rest)),
        [command, rest @ ..] if command == "send" => Some(send_cmd(rest)),
        [command, rest @ ..] if command == "wait" => Some(wait_cmd(rest)),
        [command, rest @ ..] if command == "logs" => Some(logs_cmd(rest)),
        [command, state] if command == "guardian" => Some(guardian_cmd(state)),
        [command, rest @ ..] if command == "profile" => Some(profile_cmd(rest)),
        [command, rest @ ..] if command == "plugin" => {
            let owned = rest.to_vec();
            Some(tokio::task::spawn_blocking(move || plugin_cmd(&owned)).await.unwrap_or_else(|e| Err(e.to_string())))
        }
        [command, folder] if command == "add" => Some(add(folder)),
        [command, relays] if command == "relay" => Some(relay(relays)),
        [command, rest @ ..] if command == "tailscale" => Some(tailscale_cmd(rest)),
        [command, rest @ ..] if command == "rex" => Some(rex_cmd(rest)),
        [command, rest @ ..] if command == "proxy" => Some(proxy_cmd(rest)),
        [command, code @ ..] if command == "pair" && !code.is_empty() => {
            let code = code.join(" ");
            Some(tokio::task::spawn_blocking(move || pair(&code)).await.unwrap_or_else(|why| Err(why.to_string())))
        }
        [command, called] if command == "name" => Some(name(called)),
        [command] if command == "invite" => Some(invite()),
        [command, rest @ ..] if command == "web" => Some(web(rest)),
        [command] if command == "start" => Some(icebowd::keep_running().map_err(|why| format!("{why:#}"))),
        [command] if command == "stop" => Some(icebowd::stop_running().map_err(|why| format!("{why:#}"))),
        _ => None,
    };
    if let Some(told) = told {
        return match told {
            Ok(text) => {
                if !text.is_empty() {
                    println!("{text}");
                }
                std::process::ExitCode::SUCCESS
            }
            Err(why) => {
                eprintln!("icebowd: {why}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    if arguments == ["serve"] {
        let config = Config::of_this_user();
        icebowd::host_log!("serving from {}", config.home.display());
        return match icebowd::serve(config).await {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(why) => {
                icebowd::host_log!("{why:#}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    match answer(&arguments) {
        Ok(text) => {
            println!("{text}");
            std::process::ExitCode::SUCCESS
        }
        Err(text) => {
            eprintln!("{text}");
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_cli_parsers_handle_flags_and_positionals() {
        let s = |items: &[&str]| items.iter().map(|i| (*i).to_owned()).collect::<Vec<_>>();
        assert_eq!(parse_ls(&s(&["-a", "--json"])).unwrap(), (true, true));
        assert!(parse_ls(&s(&["--bogus"])).is_err());

        let (opts, json) = parse_run(&s(&[
            "--worktree",
            "--agent",
            "codex",
            "--model",
            "gpt-5.4",
            "--effort",
            "high",
            "--option",
            "mode=auto",
            "--wait",
            "--timeout",
            "30",
            "--json",
            "fix",
            "bug",
        ]))
        .unwrap();
        assert_eq!(opts.prompt, "fix bug");
        assert_eq!(opts.agent.as_deref(), Some("codex"));
        assert_eq!(opts.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(opts.effort.as_deref(), Some("high"));
        assert_eq!(opts.chosen, vec![icebow_proto::Chosen { id: "mode".into(), value: "auto".into() }]);
        assert_eq!(opts.branching, Some(Branching::New { from: Base::Current }));
        assert!(opts.wait && json && opts.timeout == Some(Duration::from_secs(30)));

        let (session, prompt, wait, timeout, json) =
            parse_send(&s(&["--wait", "--timeout", "15", "--json", "w7", "please", "retry"])).unwrap();
        assert_eq!(
            (session, prompt, wait, timeout, json),
            (SessionId("w7".into()), "please retry".into(), true, Some(Duration::from_secs(15)), true)
        );

        assert_eq!(
            parse_wait(&s(&["--timeout", "60", "w7"])).unwrap(),
            (SessionId("w7".into()), Some(Duration::from_secs(60)), false)
        );
        assert_eq!(parse_logs(&s(&["--json", "w7"])).unwrap(), (SessionId("w7".into()), true));

        let (id, prof) = parse_profile_set(&s(&[
            "codex-worker",
            "--extends",
            "codex-acp",
            "--label",
            "Codex Worker",
            "--env",
            "OPENAI_BASE_URL=https://proxy.local",
            "--disable-tool",
            "start_session",
        ]))
        .unwrap();
        assert_eq!(id, "codex-worker");
        assert_eq!(prof.extends.as_deref(), Some("codex-acp"));
        assert_eq!(prof.label.as_deref(), Some("Codex Worker"));
        assert_eq!(prof.env.get("OPENAI_BASE_URL"), Some(&Some("https://proxy.local".into())));
        assert_eq!(prof.disabled_tools, vec!["start_session"]);

        assert!(matches!(parse_proxy_args(&s(&[])).unwrap(), ProxyCliAction::Show));
        assert!(matches!(
            parse_proxy_args(&s(&["none"])).unwrap(),
            ProxyCliAction::Update { mode: Some(ProxyMode::None), url: None, no_proxy: None }
        ));
        assert!(matches!(
            parse_proxy_args(&s(&["system"])).unwrap(),
            ProxyCliAction::Update { mode: Some(ProxyMode::System), url: None, no_proxy: None }
        ));
        match parse_proxy_args(&s(&["127.0.0.1:7890", "--no-proxy", "localhost,.local"])).unwrap() {
            ProxyCliAction::Update { mode, url, no_proxy } => {
                assert_eq!(mode, Some(ProxyMode::Custom));
                assert_eq!(url.as_deref(), Some("http://127.0.0.1:7890"));
                assert_eq!(no_proxy.as_deref(), Some("localhost,.local"));
            }
            ProxyCliAction::Show => panic!("expected update"),
        }
        assert!(parse_proxy_args(&s(&["ftp://bad:21"])).is_err());
        assert!(parse_proxy_args(&s(&["--bogus"])).is_err());

        assert_eq!(parse_tailscale_args(&s(&[])).unwrap(), TailscaleCliAction::Status);
        assert_eq!(parse_tailscale_args(&s(&["status"])).unwrap(), TailscaleCliAction::Status);
        assert_eq!(parse_tailscale_args(&s(&["on"])).unwrap(), TailscaleCliAction::Enable(true));
        assert_eq!(parse_tailscale_args(&s(&["off"])).unwrap(), TailscaleCliAction::Enable(false));
        assert_eq!(parse_tailscale_args(&s(&["logout"])).unwrap(), TailscaleCliAction::Logout);
        assert_eq!(
            parse_tailscale_args(&s(&[
                "login",
                "--auth-key",
                "tskey-auth-123",
                "--control-url",
                "https://headscale.example.com",
                "--hostname",
                "icebow-box"
            ]))
            .unwrap(),
            TailscaleCliAction::Login(TailscaleLoginRequest {
                auth_key: Some("tskey-auth-123".into()),
                control_url: Some("https://headscale.example.com".into()),
                hostname: Some("icebow-box".into()),
            })
        );
        assert!(parse_tailscale_args(&s(&["login", "--bogus"])).is_err());

        match parse_rex_args(&s(&[
            "start",
            "--host",
            "studio",
            "--label",
            "build",
            "--cwd",
            "/tmp/app",
            "--command",
            "cargo test",
        ]))
        .unwrap()
        {
            RexCliAction::Start { host, label, cwd, command } => {
                assert_eq!(host, "studio");
                assert_eq!(label.as_deref(), Some("build"));
                assert_eq!(cwd.as_deref(), Some("/tmp/app"));
                assert_eq!(command.as_deref(), Some("cargo test"));
            }
            _ => panic!("expected RexCliAction::Start"),
        }
        match parse_rex_args(&s(&["start", "--label", "agent", "--", "claude", "--help"])).unwrap() {
            RexCliAction::Start { host, label, cwd, command } => {
                assert!(host.is_empty());
                assert_eq!(label.as_deref(), Some("agent"));
                assert_eq!(cwd, None);
                assert_eq!(command.as_deref(), Some("claude --help"));
            }
            _ => panic!("expected RexCliAction::Start"),
        }
        assert!(parse_rex_args(&s(&["start", "--bogus"])).is_err());

        assert_eq!(parse_screen_service_install(&s(&[])).unwrap(), (None, None));
        assert_eq!(
            parse_screen_service_install(&s(&[
                "--host-exe",
                r"C:\Program Files\Icebow\icebowd.exe",
                "--user-sid",
                "S-1-5-21-1-2-3-1001"
            ]))
            .unwrap(),
            (
                Some(std::path::PathBuf::from(r"C:\Program Files\Icebow\icebowd.exe")),
                Some("S-1-5-21-1-2-3-1001".into())
            )
        );
        assert!(parse_screen_service_install(&s(&["--bogus"])).is_err());
    }
}
