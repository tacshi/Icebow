use std::time::Duration;

use nsh_base::{dialog, theme};
use nsh_core::{ModalPresentation, prelude::*};
use tern_proto::{
    AGENT_AUTO, AGENT_CUSTOM, AgentOffer, AgentOption, Device, DeviceId, HostId, HostSettings, Permissions, Project,
    ProjectId, THIS_COMPUTER,
};

use crate::{
    app_icon::{self, AppIcon},
    desk::Desk,
    host::Host,
    scanner::scans,
    ui::{
        Allowance, BarButton, Brand, Devices, FolderBrowser, Icon, Kept, Listing, PageBar, Paired, Part, Pick,
        Projects, Way, allowances, compact, glyph_tile, group_of, grouped_here, grouped_page, kept_field, listed, note,
        pairing, panes, part_head, pick, row_button, segmented, setting, settings_frame, settings_list, stack, stacked,
        swatches, tile_row, ways,
    },
};

pub(crate) type Open = Signal<Option<&'static str>>;

const GENERAL: &str = "general";
const APPEARANCE: &str = "appearance";
const AGENT: &str = "agent";
const PERMISSIONS: &str = "permissions";
const PROJECTS: &str = "projects";
pub(crate) const PAIRED: &str = "paired";
const ABOUT: &str = "about";

/// The sheet's first page, the parts of Settings listed.
const LIST: &str = "list";

/// Settings is the system's sheet on a phone or a tablet, and Tern's own
/// page over the screen on a computer.
fn on_sheet() -> bool {
    !is_desktop()
}

pub(crate) fn first(desk: Desk) -> &'static str {
    if on_sheet() { LIST } else { opening(desk) }
}

/// The part Settings shows first where there is room for one beside the list.
fn opening(desk: Desk) -> &'static str {
    if desk.own().is_some() { GENERAL } else { APPEARANCE }
}

/// How wide the list of parts is beside the part shown (a wide tablet).
const SIDE: f32 = 300.0;

fn parts(desk: Desk) -> Vec<Part> {
    let own = desk.own().is_some();
    let part = |key, name, glyph| Part { key, name, glyph };
    let mut parts = Vec::new();
    if own {
        parts.push(part(GENERAL, "General", Icon::Sliders));
    }
    parts.push(part(APPEARANCE, "Appearance", Icon::Contrast));
    parts.push(part(AGENT, "Agent", Icon::Agent));
    parts.push(part(PERMISSIONS, "Permissions", Icon::Shield));
    parts.push(part(PROJECTS, "Projects", Icon::Folder));
    parts.push(part(PAIRED, if own { "Devices" } else { "Computers" }, if own { Icon::Phone } else { Icon::Computer }));
    parts.push(part(ABOUT, "About", Icon::About));
    parts
}

fn called(host: Host) -> SharedString {
    if host.elsewhere() { host.host_name().unwrap_or_else(|| "your host".into()) } else { "this computer".into() }
}

fn general(own: Host) -> impl IntoElement {
    let name = move || own.settings().map(|settings| SharedString::from(settings.name)).unwrap_or_default();
    let named =
        kept_field("Computer name", name, "This computer\u{2019}s name", false, move |name| own.set("name", &name));
    let downloads = row_button("Show the folder").on_press(|| drop(open_path(crate::host::downloads())));
    view()
        .child(part_head("General", "This computer, as your other devices know it."))
        .child(group_of(
            "Name",
            view()
                .gap_2()
                .child(note(
                    "What this computer is called on your phone and on your other computers. Leave it empty to use \
                     the name your system gives it.",
                ))
                .child(named),
        ))
        .child(group_of(
            "Files",
            setting(
                "Saved to Downloads",
                "A file a session hands over is saved to this computer\u{2019}s Downloads folder when you press Save.",
                downloads,
            ),
        ))
}

fn appearance(desk: Desk) -> impl IntoElement {
    let prefs = desk.prefs();
    let chosen = move || match prefs.look() {
        Appearance::System => "system",
        Appearance::Light => "light",
        Appearance::Dark => "dark",
    };
    let choose = move |look: &'static str| {
        prefs.set_look(match look {
            "light" => Appearance::Light,
            "dark" => Appearance::Dark,
            _ => Appearance::System,
        });
    };
    let looks = vec![("system", Icon::Contrast, "System"), ("light", Icon::Sun, "Light"), ("dark", Icon::Moon, "Dark")];
    view()
        .child(part_head("Appearance", "How Tern looks on this device."))
        .child(group_of(
            "Theme",
            setting(
                "Light or dark",
                "System follows this device: light by day and dark by night, if that is how it is set.",
                segmented("Theme", looks, chosen, choose),
            ),
        ))
        .child(app_icon::shown_on().map(|shown| app_icons(desk, shown)))
}

fn colours(icon: AppIcon) -> (Brand, Brand, Brand) {
    match icon {
        AppIcon::Ink => (Brand::Ink, Brand::Paper, Brand::Live),
        AppIcon::Sea => (Brand::Sea, Brand::Paper, Brand::Sun),
        AppIcon::Sun => (Brand::Sun, Brand::Ink, Brand::Sea),
        AppIcon::Night => (Brand::Ink, Brand::Paper, Brand::Sun),
    }
}

fn app_icons(desk: Desk, shown: &'static str) -> impl IntoElement {
    let prefs = desk.prefs();
    let icons = AppIcon::ALL.map(|icon| (icon.key(), icon.name(), colours(icon))).to_vec();
    let choose = move |key: &str| prefs.set_icon(AppIcon::from_key(key).unwrap_or_default());
    group_of(
        "Icon",
        view().gap_3().child(note(shown)).child(swatches("App icon", icons, move || prefs.icon().key(), choose)),
    )
}

fn agent_ways(settings: &HostSettings, changes: bool) -> Vec<Way> {
    let found = settings.agents.iter().find(|agent| agent.found).map(|agent| agent.name.clone());
    let auto = Way {
        key: AGENT_AUTO.into(),
        glyph: None,
        name: "Choose for me".into(),
        about: "The first agent found on the computer.".into(),
        act: SharedString::default(),
        says: match (settings.agent == AGENT_AUTO, &settings.taking, found) {
            (true, Some(taking), _) => taking.clone().into(),
            (false, _, Some(found)) => found.into(),
            _ => "None found".into(),
        },
        open: changes,
    };
    let known = settings.agents.iter().map(|agent| Way {
        key: agent.id.clone().into(),
        glyph: Some(Icon::of_agent(&agent.name)),
        name: agent.name.clone().into(),
        about: agent_about(agent).into(),
        says: match (agent.installing, agent.version.is_empty(), agent.found) {
            (true, false, _) => "Updating\u{2026}".into(),
            (true, true, _) => "Installing\u{2026}".into(),
            (false, _, true) => "Installed".into(),
            (false, _, false) => "Not installed".into(),
        },
        open: changes && agent.found,
        act: match () {
            _ if !changes || agent.installing || !agent.installable => SharedString::default(),
            _ if agent.version.is_empty() => "Install".into(),
            _ if !agent.latest.is_empty() => "Update".into(),
            _ => SharedString::default(),
        },
    });
    let custom = Way {
        key: AGENT_CUSTOM.into(),
        glyph: None,
        name: "Another agent".into(),
        about: "Any agent that speaks the Agent Client Protocol, started by a command you give.".into(),
        says: SharedString::default(),
        open: changes,
        act: SharedString::default(),
    };
    std::iter::once(auto).chain(known).chain(std::iter::once(custom)).collect()
}

fn agent_about(agent: &AgentOffer) -> String {
    match (agent.trouble.is_empty(), agent.version.is_empty(), agent.latest.is_empty()) {
        (false, ..) => agent.trouble.clone(),
        (true, false, false) => format!("Tern\u{2019}s own copy, {}. {} is out.", agent.version, agent.latest),
        (true, false, true) => format!("Tern\u{2019}s own copy, {}.", agent.version),
        (true, true, _) if agent.found => "Your own install.".to_owned(),
        (true, true, _) => String::new(),
    }
}

fn agent(desk: Desk) -> impl IntoElement {
    let shown = signal(untracked(|| desk.current()));
    let computers = move || {
        let at = shown.get();
        desk.hosts().into_iter().filter(|host| host.has_host() || *host == at).collect::<Vec<_>>()
    };
    let all = move || {
        let computer =
            |host: Host| Pick { key: host.key(), name: host.computer_name(), about: SharedString::default() };
        computers().into_iter().map(computer).collect()
    };
    let choose = move |key: &SharedString| {
        if let Some(host) = computers().into_iter().find(|host| host.key() == *key) {
            shown.set(host);
        }
    };
    let which = when(
        move || computers().len() > 1,
        move || {
            group_of(
                "Computer",
                setting(
                    "Computer",
                    "Each computer has its own agent, and its own choices for it.",
                    pick(|| "Computer".into(), all, move || shown.get().key(), choose),
                ),
            )
        },
    );
    view()
        .child(part_head(
            "Agent",
            "Tern does not do the work itself. It hands what you say to an agent installed on the computer, and \
             shows you what the agent did.",
        ))
        .child(which)
        .child(dynamic(move || {
            let host = shown.get();
            untracked(|| agent_on(host).into_element())
        }))
}

fn agent_on(host: Host) -> impl IntoElement {
    let changes = !host.elsewhere();
    let settings = move || host.settings().unwrap_or_default();
    let stands = move || {
        SharedString::from(match settings().taking {
            Some(taking) => format!("On {} now: {taking}.", called(host)),
            None => format!(
                "No agent would start on {} now. Until one is installed, Tern only says back what it heard.",
                called(host)
            ),
        })
    };
    let all = move || agent_ways(&settings(), changes);
    let chosen = move || SharedString::from(settings().agent);
    let own_command = when(
        move || changes && settings().agent == AGENT_CUSTOM,
        move || {
            let command = move || SharedString::from(settings().command);
            view().pt_2().gap_2().child(note("The command that starts it, as you would type it in a terminal.")).child(
                kept_field("Agent command", command, "node /path/to/agent.js", true, move |command| {
                    host.set("command", &command);
                }),
            )
        },
    );
    let whose = if changes {
        "It is used from the next session you start. A session that is open keeps the agent it began with for a while."
            .to_owned()
    } else {
        format!("This is chosen on the screen of {}.", called(host))
    };
    view()
        .child(group_of(
            "Which agent",
            view()
                .gap_2()
                .child(note(stands))
                .child(ways(
                    "Agent",
                    all,
                    chosen,
                    move |key: &SharedString| host.set("agent", key),
                    move |key: &SharedString| host.install(key),
                ))
                .child(own_command)
                .child(note(whose)),
        ))
        .child(group_of("The agent\u{2019}s own settings", agent_options(host)))
}

fn unheard(agent: &str, asking: bool, why: &str) -> String {
    if asking {
        return format!("Asking {agent} what it lets you choose\u{2026}");
    }
    if !why.is_empty() {
        let why = why.trim_end_matches('.');
        return format!("{agent} did not say what it lets you choose: {why}. Tern asks again when this page opens.");
    }
    format!(
        "What {agent} lets you choose, such as its model and how much it asks before it acts, shows here once Tern \
         has heard from it. Tern asks it when this page opens."
    )
}

fn agent_options(host: Host) -> impl IntoElement {
    host.look_settings();
    let options = move || host.settings().map(|settings| settings.options).unwrap_or_default();
    let agent = move || host.settings().and_then(|settings| settings.taking).unwrap_or_else(|| "the agent".into());
    let row = move |option: ReadSignal<AgentOption>, _| {
        let id = stored(option.with_untracked(|option| option.id.clone()));
        let name = move || SharedString::from(option.with(|option| option.name.clone()));
        let about = move || SharedString::from(option.with(|option| option.about.clone()));
        let all = move || {
            let offered = option.with(|option| option.choices.clone()).into_iter();
            offered
                .map(|choice| Pick { key: choice.value.into(), name: choice.name.into(), about: choice.about.into() })
                .collect()
        };
        let chosen = move || {
            let at = option
                .with(|option| if option.chosen.is_empty() { option.current.clone() } else { option.chosen.clone() });
            SharedString::from(at)
        };
        let choose = move |value: &SharedString| host.set(&format!("option:{}", id.get()), value);
        setting(name, about, pick(name, all, chosen, choose))
    };
    let none = when(
        move || options().is_empty(),
        move || {
            note(move || {
                let settings = host.settings().unwrap_or_default();
                SharedString::from(unheard(&agent(), settings.asking, &settings.unheard))
            })
        },
    );
    let says = when(
        move || !options().is_empty(),
        move || {
            note(move || {
                SharedString::from(format!(
                    "These are the agent\u{2019}s own, in its own words. What you choose is set before each turn, in \
                     every session on {}.",
                    called(host)
                ))
            })
        },
    );
    view()
        .gap_1()
        .child(none)
        .child(view().child(each(options, |option: &AgentOption| option.id.clone(), row)))
        .child(says)
}

const LOOK_AGAIN: Duration = Duration::from_secs(2);

fn allowances_of(stand: &Permissions, changes: bool) -> Vec<Allowance> {
    let row = |permission: &tern_proto::Permission| Allowance {
        key: permission.id.clone().into(),
        name: permission.name.clone().into(),
        about: permission.about.clone().into(),
        allowed: permission.allowed,
        how: permission.how.clone().into(),
        act: if changes && permission.askable && permission.allowed != Some(true) {
            "Allow\u{2026}".into()
        } else {
            SharedString::default()
        },
    };
    stand.needed.iter().map(row).collect()
}

fn standing(stand: Option<&Permissions>, called: &str) -> String {
    match stand {
        None => format!("Asking {called} what its system allows\u{2026}"),
        Some(stand) if stand.needed.is_empty() => format!("Tern knows of nothing {called} has to allow first."),
        Some(stand) if stand.program.is_empty() => format!("Every agent Tern starts on {called} can do these."),
        Some(Permissions { program, .. }) => format!(
            "The system asks about every agent Tern starts on {called} as Tern\u{2019}s host, \u{201c}{program}\u{201d}: \
             what it allows {program}, they all have, in every session. Nobody needs to be at the computer to say yes \
             while one works."
        ),
    }
}

fn permissions(host: Host) -> impl IntoElement {
    let changes = !host.elsewhere();
    host.look_permissions();
    set_interval(LOOK_AGAIN, move || host.look_permissions());
    let says = move || SharedString::from(standing(host.permissions().as_ref(), &called(host)));
    let all = move || host.permissions().map(|stand| allowances_of(&stand, changes)).unwrap_or_default();
    let asks = move || host.permissions().is_some_and(|stand| stand.needed.iter().any(|one| one.askable));
    let whose = SharedString::from(if changes {
        "What you change in the system\u{2019}s settings shows here as you change it.".to_owned()
    } else {
        format!("These are allowed on the screen of {}.", called(host))
    });
    let about = format!(
        "What {}\u{2019}s system has to allow before an agent can use it as you do: see the screen, use the mouse \
         and keyboard, open every folder.",
        called(host)
    );
    view().child(part_head("Permissions", SharedString::from(about))).child(group_of(
        "What agents may do",
        view()
            .gap_2()
            .child(note(says))
            .child(allowances("Permissions", all, move |key: &SharedString| host.allow(key)))
            .child(when(asks, move || note(whose.clone()))),
    ))
}

fn projects(desk: Desk) -> impl IntoElement {
    let computers = move || desk.hosts().into_iter().filter(Host::has_host).collect::<Vec<_>>();
    let computer = move |host: ReadSignal<Host>, _| {
        let host = host.get_untracked();
        let kept = move |(project, _): (Project, bool)| Kept {
            key: project.id.0.into(),
            name: project.name.into(),
            path: host.written(&project.path),
        };
        let listed = Projects {
            projects: move || host.projects().into_iter().map(kept).collect(),
            here: move || host.connected(),
            browsed: desk.own() != Some(host),
            on_remove: move |project: &SharedString| host.remove_project(&ProjectId(project.to_string())),
            on_add: move || host.add_project(),
            browser: FolderBrowser {
                listing: move || host.listing().map(Listing::from),
                on_open: move |path: Option<SharedString>| host.browse(path.map(|path| path.to_string())),
                on_take: move |path: SharedString| host.add_folder(path.to_string()),
            },
        };
        group_of(move || host.computer_name(), listed.rows())
    };
    view()
        .child(part_head(
            "Projects",
            "The folders Tern works in, on each computer. Removing a project only takes it off Tern\u{2019}s list: \
             the folder, and the sessions that worked in it, stay as they are.",
        ))
        .child(each(computers, |host: &Host| host.place().home().clone(), computer))
}

fn reach_ways(owning: bool, tailnet: bool) -> Vec<Way> {
    let way = |key: &str, name: &str, about: &str| Way {
        key: key.to_owned().into(),
        glyph: None,
        name: name.to_owned().into(),
        about: about.to_owned().into(),
        says: SharedString::default(),
        open: true,
        act: SharedString::default(),
    };
    let own =
        if owning { "Its address, as tern-relay prints it:" } else { "A relay you run yourself, with tern-relay." };
    let only_here = if tailnet {
        "Nothing leaves your network or your tailnet. Your phone sees this computer at home, and through Tailscale \
         from anywhere else."
    } else {
        "Nothing leaves your network. Your phone sees this computer at home, and not from anywhere else."
    };
    vec![
        way(
            "public",
            "Through public relays",
            "Your phone finds this computer from any network. The relays are run by the makers of iroh, and carry \
             only traffic they cannot read.",
        ),
        way("off", "Only on the same network", only_here),
        way("own", "Through a relay of your own", own),
    ]
}

fn tailnet_says(tailnet: &[String]) -> Option<String> {
    let at = tailnet.first()?;
    Some(format!(
        "This computer is on a tailnet, at {at}. Tern gives that address to each phone and computer it is paired \
         with, so one on the same tailnet reaches it from any network, with no relay."
    ))
}

fn computers(desk: Desk, open: Open) -> impl IntoElement {
    if let Some(host) = desk.own() {
        host.look_computers();
    }
    let seen = move || desk.hosts();
    let row = move |host: ReadSignal<Host>, _| {
        let host = host.get_untracked();
        let name = move || {
            if host.elsewhere() {
                host.host_name().unwrap_or_else(|| "A computer".into())
            } else {
                crate::host::this_computer().into()
            }
        };
        let both = host.screen().is_some();
        let state = move || {
            SharedString::from(match (host.connected(), host.elsewhere()) {
                (true, true) if both => "Here now \u{00b7} sees this computer too",
                (true, true) => "Here now",
                (true, false) => "Tern\u{2019}s host is running",
                (false, true) if !host.has_host() => "Not paired",
                (false, _) => "Away",
            })
        };
        let end = host.elsewhere().then(|| {
            row_button("Remove")
                .accessibility_label(move || Some(SharedString::from(format!("Remove {}", name()))))
                .on_press(move || desk.forget(&host))
        });
        let own = desk.own().is_some_and(|own| own == host);
        let id = stored(if own { Some(HostId(THIS_COMPUTER.to_owned())) } else { host.host_id() });
        let unasked = move || match own {
            true => host.settings().is_some_and(|settings| settings.unasked),
            false => desk.own().zip(id.get()).is_some_and(|(host, id)| host.unasked(&id)),
        };
        let asks = when(unasked, move || {
            let first = row_button("Ask me first")
                .accessibility_label(move || Some(SharedString::from(format!("Ask me first before asking {}", name()))))
                .on_press(move || {
                    if let Some((host, id)) = desk.own().zip(id.get()) {
                        host.ask_first(&id);
                        host.look_settings();
                    }
                });
            let says = note(if own {
                "Agents on this computer start and message sessions here without asking you first."
            } else {
                "Agents on this computer ask it to do work without asking you first."
            });
            view()
                .flex_row()
                .items_center()
                .gap_3()
                .pl(px(40.0))
                .pb_1p5()
                .child(says.flex_1().min_w(px(0.0)))
                .child(first)
        });
        view().child(listed(Icon::Computer, name, state, move || host.connected(), end)).child(asks)
    };
    let add = add_computer(desk, move || open.set(None));
    view().gap_2().child(view().child(each(seen, |host: &Host| host.place().home().clone(), row))).child(add)
}

fn add_computer(desk: Desk, then: impl Fn() + Copy + 'static) -> impl IntoElement {
    let own = desk.own().is_some();
    let adding = signal(false);
    let code = signal(String::new());
    dynamic(move || {
        if !adding.get() {
            let add = tile_row(glyph_tile(Icon::Plus), "Add a computer\u{2026}", None::<View>, view());
            let start = move || {
                tern_link::ask_leave_to_look();
                adding.set(true);
            };
            return view().mx(px(-6.0)).child(add.on_press(start)).into_element();
        }
        let add = move |given: &str| {
            desk.add(given, move || {
                code.try_set(String::new());
                adding.try_set(false);
                then();
            });
        };
        let pair = move || {
            let typed = code.get_untracked();
            if !typed.trim().is_empty() && !desk.pairing() {
                add(&typed);
            }
        };
        let given = move |text: &str| {
            let pairs = tern_link::Given::parse(text).is_ok();
            if pairs {
                add(text);
            }
            pairs
        };
        let says = SharedString::from(if own {
            "On the other computer, open Tern\u{2019}s Settings, then Devices, and choose Add a device. Type the \
             code it shows here, or paste its long code if it is on another network. Each computer then sees the \
             other\u{2019}s sessions."
                .to_owned()
        } else if scans() {
            format!(
                "On the computer, open Tern\u{2019}s Settings, then Devices, and choose Add a device. Type the code \
                 it shows, or scan it. This {} needs to be on the same Wi\u{2011}Fi.",
                crate::host::this_device()
            )
        } else {
            "On the computer, open Tern\u{2019}s Settings, then Devices, and choose Add a device. Type the code it \
             shows, or paste its long code if it is on another network."
                .to_owned()
        });
        view()
            .gap_2()
            .max_w(px(360.0))
            .child(note(says))
            .child(pairing(code, move || desk.pairing(), pair, given))
            .into_element()
    })
}

fn paired_here(desk: Desk, own: Host, open: Open) -> impl IntoElement {
    let devices = Devices {
        devices: move || {
            let paired =
                |device: Device| Paired { key: device.id.0.into(), name: device.name.into(), here: device.here };
            desk.devices().into_iter().map(paired).collect::<Vec<_>>()
        },
        code: move || own.invited(),
        on_invite: move || own.invite(),
        on_remove: move |device: &SharedString| own.remove_device(&DeviceId(device.to_string())),
        on_name: move |device: &SharedString, name: String| own.name_device(&DeviceId(device.to_string()), name),
        on_copy: move |long: &tern_link::Ticket| own.copy_long(long),
    };
    let relays = move || own.settings().map(|settings| settings.relays).unwrap_or_default();
    let tailnet = move || own.settings().map(|settings| settings.tailnet).unwrap_or_default();
    let owning = signal(false);
    let chosen = move || {
        SharedString::from(match relays().as_str() {
            _ if owning.get() => "own",
            "public" | "" => "public",
            "off" => "off",
            _ => "own",
        })
    };
    let choose = move |key: &SharedString| {
        owning.set(key == "own");
        if key != "own" {
            own.set("relays", key);
        }
    };
    let address = when(
        move || chosen() == "own",
        move || {
            let kept = move || {
                SharedString::from(Some(relays()).filter(|relays| relays.starts_with("http")).unwrap_or_default())
            };
            kept_field("Relay address", kept, "https://relay.example.com", true, move |address| {
                owning.set(false);
                own.set("relays", &address);
            })
        },
    );
    view()
        .child(part_head(
            "Devices",
            "The phones that see this computer\u{2019}s sessions, and the other computers it is paired with.",
        ))
        .child(group_of("Phones and other devices", view().mx(px(-6.0)).child(devices.rows())))
        .child(group_of("Computers", computers(desk, open)))
        .child(group_of(
            "Away from home",
            view()
                .gap_2()
                .child(ways(
                    "How this computer is reached",
                    move || reach_ways(owning.get(), !tailnet().is_empty()),
                    chosen,
                    choose,
                    |_| {},
                ))
                .child(address)
                .child(when(
                    move || !tailnet().is_empty(),
                    move || note(move || SharedString::from(tailnet_says(&tailnet()).unwrap_or_default())),
                ))
                .child(note("A change here is used the next time Tern\u{2019}s host starts on this computer.")),
        ))
}

fn paired_elsewhere(desk: Desk, open: Open) -> impl IntoElement {
    view()
        .child(part_head(
            "Computers",
            "The computers whose sessions you see from this device. The work is done there, and goes on while this is \
             in your pocket.",
        ))
        .child(group_of("Paired with this device", computers(desk, open)))
}

fn about(desk: Desk) -> impl IntoElement {
    let host = desk.own().unwrap_or_else(|| desk.current());
    let app = app_info().and_then(|info| info.version).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
    let host_says = move || {
        SharedString::from(match host.settings() {
            Some(settings) => {
                format!("{}: Tern\u{2019}s host {} on {}.", settings.name, settings.build, settings.system)
            }
            None if host.has_host() => "Not heard from just now.".to_owned(),
            None => "This device has no host yet.".to_owned(),
        })
    };
    let folder = move || host.settings().map(|settings| settings.home).unwrap_or_default();
    let kept = when(
        move || !host.elsewhere() && !folder().is_empty(),
        move || {
            setting(
                "Where the host keeps its files",
                move || SharedString::from(folder()),
                row_button("Show the folder").on_press(move || drop(open_path(folder()))),
            )
        },
    );
    view()
        .child(part_head(
            "About",
            "Tern keeps your work on your own computers. It has no account, and sends nothing anywhere else.",
        ))
        .child(group_of("This device", setting("Tern", SharedString::from(format!("Version {app}.")), None::<View>)))
        .child(group_of("The host", view().child(setting("Host", host_says, None::<View>)).child(kept)))
}

fn body(desk: Desk, open: Open, part: &'static str) -> AnyElement {
    match (part, desk.own()) {
        (GENERAL, Some(own)) => general(own).into_element(),
        (AGENT, _) => agent(desk).into_element(),
        (PERMISSIONS, own) => permissions(own.unwrap_or_else(|| desk.current())).into_element(),
        (PROJECTS, _) => projects(desk).into_element(),
        (PAIRED, Some(own)) => paired_here(desk, own, open).into_element(),
        (PAIRED, None) => paired_elsewhere(desk, open).into_element(),
        (ABOUT, _) => about(desk).into_element(),
        _ => appearance(desk).into_element(),
    }
}

pub(crate) fn settings(desk: Desk, open: Open) -> AnyElement {
    if on_sheet() {
        return sheet(desk, open).into_element();
    }
    when(
        move || open.with(Option::is_some),
        move || {
            let shown = move || open.get().filter(|part| *part != LIST).unwrap_or_else(|| first(desk));
            let body = dynamic(move || {
                let part = shown();
                untracked(|| body(desk, open, part))
            });
            settings_frame(parts(desk), shown, move |part| open.set(Some(part)), move || open.set(None), body)
        },
    )
    .into_element()
}

/// The system's sheet, its parts listed on a first page and each pushed
/// over it as a page of its own.
fn sheet(desk: Desk, open: Open) -> impl IntoElement {
    let close = move || open.set(None);
    let done = move || BarButton::new("close-settings", Icon::Check, "checkmark", || "Done".into(), close);
    let named = move |part: &'static str| {
        parts(desk).into_iter().find(|one| one.key == part).map_or("Settings", |one| one.name)
    };
    let beside = move || {
        grouped_here();
        let shown = move || open.get().filter(|part| *part != LIST).unwrap_or_else(|| opening(desk));
        let show = move |part| open.set(Some(part));
        let listed = grouped_page(settings_list(parts(desk), true, move || Some(shown()), show));
        let list = stack(stacked(LIST, Some(PageBar::new(|| "Settings".into())), || {}, listed), None::<View>);
        let part = dynamic(move || {
            let part = shown();
            untracked(|| {
                let bar = PageBar::new(move || named(part).into()).trail([done()]);
                stack(stacked(part, Some(bar), || {}, grouped_page(body(desk, open, part))), None::<View>)
            })
        });
        let side = view().w(px(SIDE)).flex_shrink_0().border_r(px(0.5)).border_color(|| theme().border).child(list);
        let columns = view().flex_1().flex_row().child(side).child(view().flex_1().min_w(px(0.0)).child(part));
        dialog().presentation(ModalPresentation::PageSheet).on_cancel(close).child(columns)
    };
    let pages = move || {
        if panes() {
            return beside().into_element();
        }
        grouped_here();
        let done = done();
        let listed = grouped_page(settings_list(parts(desk), false, || None, move |part| open.set(Some(part))));
        let first = stacked(LIST, Some(PageBar::new(|| "Settings".into()).trail([done])), || {}, listed);
        let part = dynamic(move || {
            let shown = open.get().filter(|part| *part != LIST);
            untracked(|| {
                shown.map(|part| {
                    let back = move || open.set(Some(LIST));
                    let bar = PageBar::new(move || named(part).into());
                    stacked(part, Some(bar), back, grouped_page(body(desk, open, part)))
                })
            })
        });
        // A phone's sheet is the whole screen's; a narrow window's on a tablet stands in its middle.
        let presentation = if compact() { ModalPresentation::PageSheet } else { ModalPresentation::FormSheet };
        dialog().presentation(presentation).on_cancel(close).child(stack(first, part)).into_element()
    };
    when(move || open.with(Option::is_some), pages)
}

/// Back from Settings: on the sheet, from a part to the list of them, and
/// from the list, or from Tern's own page, out of Settings.
pub(crate) fn back(open: Open) {
    let part = open.get_untracked().filter(|part| on_sheet() && !panes() && *part != LIST);
    open.set(part.map(|_| LIST));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered(name: &str, found: bool) -> AgentOffer {
        AgentOffer { id: format!("{}-acp", name.to_lowercase()), name: name.to_owned(), found, ..AgentOffer::default() }
    }

    fn says(ways: &[Way]) -> Vec<(String, String, bool)> {
        ways.iter().map(|way| (way.name.to_string(), way.says.to_string(), way.open)).collect()
    }

    #[test]
    fn the_ways_to_choose_an_agent_say_what_is_installed_and_what_would_be_used() {
        let settings = HostSettings {
            agents: vec![offered("Claude", false), offered("Codex", true)],
            agent: AGENT_AUTO.to_owned(),
            taking: Some("Codex".to_owned()),
            ..HostSettings::default()
        };
        assert_eq!(
            says(&agent_ways(&settings, true)),
            [
                ("Choose for me".to_owned(), "Codex".to_owned(), true),
                ("Claude".to_owned(), "Not installed".to_owned(), false),
                ("Codex".to_owned(), "Installed".to_owned(), true),
                ("Another agent".to_owned(), String::new(), true),
            ]
        );
        assert!(agent_ways(&settings, false).iter().all(|way| !way.open));
        let none = HostSettings {
            agents: vec![offered("Claude", false)],
            agent: AGENT_AUTO.to_owned(),
            ..HostSettings::default()
        };
        assert_eq!(agent_ways(&none, true)[0].says, "None found");
    }

    #[test]
    fn a_computer_on_a_tailnet_says_it_is_reached_there_whichever_way_is_chosen() {
        let only_here = |tailnet: bool| reach_ways(false, tailnet)[1].about.to_string();
        assert!(only_here(false).ends_with("and not from anywhere else."));
        assert!(only_here(true).contains("through Tailscale from anywhere else"));
        assert_eq!(tailnet_says(&[]), None);
        let says = tailnet_says(&["100.77.132.90".to_owned(), "fd7a:115c:a1e0::1".to_owned()]).unwrap();
        assert!(says.starts_with("This computer is on a tailnet, at 100.77.132.90."), "{says}");
    }

    #[test]
    fn what_is_not_allowed_is_asked_for_only_from_the_hosts_own_screen() {
        let permission = |id: &str, allowed: Option<bool>, askable: bool| tern_proto::Permission {
            id: id.to_owned(),
            name: id.to_owned(),
            allowed,
            askable,
            ..tern_proto::Permission::default()
        };
        let stand = Permissions {
            program: "ternd".to_owned(),
            needed: vec![
                permission("accessibility", Some(true), true),
                permission("screen", Some(false), true),
                permission("files", None, true),
                permission("input", Some(false), false),
            ],
        };
        let acts = |changes: bool| -> Vec<String> {
            allowances_of(&stand, changes).into_iter().map(|row| row.act.to_string()).collect()
        };
        assert_eq!(acts(true), ["", "Allow\u{2026}", "Allow\u{2026}", ""]);
        assert!(acts(false).iter().all(String::is_empty));
    }

    #[test]
    fn the_permissions_page_says_whom_the_system_asks_about() {
        assert_eq!(standing(None, "this computer"), "Asking this computer what its system allows\u{2026}");
        let none = Permissions::default();
        assert_eq!(standing(Some(&none), "Studio"), "Tern knows of nothing Studio has to allow first.");
        let windows = Permissions { needed: vec![tern_proto::Permission::default()], ..Permissions::default() };
        assert_eq!(standing(Some(&windows), "this computer"), "Every agent Tern starts on this computer can do these.");
        let mac = Permissions { program: "ternd".to_owned(), ..windows };
        assert!(standing(Some(&mac), "this computer").contains("as Tern\u{2019}s host, \u{201c}ternd\u{201d}"));
    }

    #[test]
    fn with_none_of_an_agents_settings_yet_the_page_says_it_is_asking_or_why_it_did_not_hear() {
        assert_eq!(unheard("Codex", true, ""), "Asking Codex what it lets you choose\u{2026}");
        assert_eq!(
            unheard("Codex", false, "The agent could not open its own session: not signed in."),
            "Codex did not say what it lets you choose: The agent could not open its own session: not signed in. \
             Tern asks again when this page opens."
        );
        assert!(unheard("Codex", false, "").starts_with("What Codex lets you choose"));
    }

    #[test]
    fn an_agent_the_host_installs_has_a_button_to_install_it_and_then_to_update_it() {
        let ways = |agent: AgentOffer, changes: bool| {
            let settings =
                HostSettings { agents: vec![agent], agent: AGENT_AUTO.to_owned(), ..HostSettings::default() };
            let way = agent_ways(&settings, changes).remove(1);
            (way.says.to_string(), way.act.to_string(), way.about.to_string())
        };
        let claude = AgentOffer { installable: true, latest: "0.113.0".into(), ..offered("Claude", false) };
        assert_eq!(ways(claude.clone(), true), ("Not installed".into(), "Install".into(), String::new()));
        assert_eq!(ways(claude.clone(), false).1, "");
        let installing = AgentOffer { installing: true, ..claude.clone() };
        assert_eq!(ways(installing, true), ("Installing\u{2026}".into(), String::new(), String::new()));
        let installed = AgentOffer { found: true, version: "0.113.0".into(), latest: String::new(), ..claude.clone() };
        assert_eq!(
            ways(installed.clone(), true),
            ("Installed".into(), String::new(), "Tern\u{2019}s own copy, 0.113.0.".into())
        );
        let behind = AgentOffer { latest: "0.114.0".into(), ..installed.clone() };
        assert_eq!(
            ways(behind, true),
            ("Installed".into(), "Update".into(), "Tern\u{2019}s own copy, 0.113.0. 0.114.0 is out.".into())
        );
        let failed = AgentOffer { trouble: "npm could not install Claude: offline.".into(), ..claude };
        assert_eq!(
            ways(failed, true),
            ("Not installed".into(), "Install".into(), "npm could not install Claude: offline.".into())
        );
        let own = AgentOffer { installable: true, latest: "2.12.1".into(), ..offered("Codex", true) };
        assert_eq!(ways(own.clone(), true), ("Installed".into(), "Install".into(), "Your own install.".into()));
        let copying = AgentOffer { installing: true, ..own };
        assert_eq!(ways(copying, true).0, "Installing\u{2026}");
        let theirs = AgentOffer { installable: false, ..offered("Quill", true) };
        assert_eq!(ways(theirs, true), ("Installed".into(), String::new(), "Your own install.".into()));
    }
}
