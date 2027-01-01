//! Every setting of Icebow, once: what it is called, the values it takes, where it is kept and how
//! much say the person has when an agent changes it. Hosts check what they are told to set against
//! it, and the `settings` tool tells agents of it.

use serde::{Deserialize, Serialize};

use crate::{
    MAX_INSTRUCTION_CHARS, MAX_TEMPLATE_CHARS,
    settings::{
        AgentModelChoice, AgentSource, AgentTeamAccess, KeepAwake, MAX_TEAM_MAX_LIVE, MAX_TEAM_MAX_WAKES,
        MIN_TEAM_MAX_LIVE, MIN_TEAM_MAX_WAKES, ProxyMode,
    },
};

/// Who the card of a change of settings is from, which no plugin can be called.
pub const ICEBOW: &str = "icebow";
/// What the id of a request to change settings starts with.
pub const SETTINGS_REQUEST: &str = "settings-";

/// What keeps a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingPlace {
    /// Each computer, for the work it does.
    Computer,
    /// Each app, for the device it is on.
    Device,
}

/// What an agent needs to change a setting, from the least to the most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SettingGuard {
    /// Nothing: it is changed at once, and the person may undo it.
    Free,
    /// The person's yes.
    Ask,
    /// The person's yes, told that it changes what agents may do or are told.
    Guardrail,
    /// The person's own hand: agents only open its page.
    Person,
}

/// The values a setting takes.
#[derive(Debug, Clone, Copy)]
pub enum SettingKind {
    Switch,
    /// One of `choices`; `read` knows them by the other words they go by.
    OneOf {
        choices: &'static [&'static str],
        read: fn(&str) -> Option<&'static str>,
    },
    /// A whole number, or 0 when that stands for `zero`.
    Whole {
        least: u64,
        most: u64,
        zero: Option<&'static str>,
    },
    /// Words on one line, `most` characters at most.
    Line {
        most: usize,
    },
    /// Words kept just as they are, `most` characters at most.
    Text {
        most: usize,
    },
    /// An address, which may have a password in it: `most` characters at most.
    Address {
        most: usize,
    },
    /// Ids, with commas between them.
    List,
    /// What Icebow's own screens send, of no use to an agent.
    Screens,
}

#[derive(Debug, Clone, Copy)]
pub struct Setting {
    /// Its key, or what comes before the id of what it is of where it ends in `:`.
    pub key: &'static str,
    pub name: &'static str,
    /// What it does, for an agent that has only its name to go by.
    pub about: &'static str,
    pub kind: SettingKind,
    /// Its value until somebody changes it, when it is the same everywhere.
    pub usual: Option<&'static str>,
    pub place: SettingPlace,
    guard: SettingGuard,
    /// Whether a computer takes it from its own screen alone.
    own_screen: bool,
    /// Whether it changes others too, so that setting it back does not undo it.
    pub for_good: bool,
    /// The page of Settings it is on.
    pub page: &'static str,
}

/// A setting as it is now, on one computer or device.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingNow {
    pub key: String,
    /// What it is of, for one of many: an agent's name, or a shortcut's.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub of: String,
    pub value: String,
    /// What it starts as there, where the catalog cannot know it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usual: Option<String>,
    /// The values it takes there, where the catalog cannot know them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
}

/// A setting and the value to give it: none for the one it starts with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingChange {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

/// What a host asks of an app connected to it, which answers with its settings after it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "do")]
pub enum AppAct {
    /// Only tell them.
    Look,
    Change {
        changes: Vec<SettingChange>,
    },
    /// Open a page of Settings, for the person to go on there.
    Open {
        page: String,
    },
}

/// The setting `key` names, with the id of what it is of, which is empty for one there is one of.
pub fn setting(key: &str) -> Option<(&'static Setting, &str)> {
    SETTINGS.iter().find_map(|one| match one.key.ends_with(':') {
        true => key.strip_prefix(one.key).map(str::trim).filter(|id| !id.is_empty()).map(|id| (one, id)),
        false => (one.key == key).then_some((one, "")),
    })
}

impl Setting {
    /// How much say the person has in the one of `id`, which is empty for one there is one of.
    pub fn guard_of(&self, id: &str) -> SettingGuard {
        if self.answers_cards(id) { SettingGuard::Guardrail } else { self.guard }
    }

    /// Whether the one of `id` is taken from the screen it is on alone, not from another computer.
    pub fn own_screen_of(&self, id: &str) -> bool {
        self.own_screen || self.answers_cards(id)
    }

    /// Whether the one of `id` is a key that answers what agents ask.
    fn answers_cards(&self, id: &str) -> bool {
        self.key == "shortcut:" && id.starts_with("card.")
    }

    /// `value` as this setting keeps it, or why it takes no such value.
    pub fn clean(&self, value: &str) -> Result<String, String> {
        let value = value.trim();
        let name = self.name;
        match self.kind {
            SettingKind::Switch => match value.to_ascii_lowercase().as_str() {
                "true" | "1" | "on" => Ok("true".to_owned()),
                "false" | "0" | "off" | "" => Ok("false".to_owned()),
                _ => Err(format!("{name} must be on or off, not {value}.")),
            },
            SettingKind::OneOf { choices, read } => {
                let known = choices.iter().find(|choice| choice.eq_ignore_ascii_case(value)).copied();
                known
                    .or_else(|| read(value))
                    .map(str::to_owned)
                    .ok_or_else(|| format!("{name} must be {}, not {value}.", either(choices)))
            }
            SettingKind::Whole { least, most, zero } => match value.parse::<u64>() {
                Ok(0) if zero.is_some() => Ok("0".to_owned()),
                Ok(whole) if (least..=most).contains(&whole) => Ok(whole.to_string()),
                Err(_) if value.is_empty() && self.usual.is_some() => Ok(self.usual.unwrap_or_default().to_owned()),
                _ => {
                    let or_zero = zero.map(|zero| format!(", or 0 {zero}")).unwrap_or_default();
                    Err(format!("{name} must be {least} to {most}{or_zero}, not {value}."))
                }
            },
            SettingKind::Line { most } => fits(name, most, value.split_whitespace().collect::<Vec<_>>().join(" ")),
            SettingKind::Text { most } | SettingKind::Address { most } => fits(name, most, value.to_owned()),
            SettingKind::List => {
                let mut ids: Vec<&str> = Vec::new();
                for id in value.split(',').map(str::trim).filter(|id| !id.is_empty()) {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                Ok(ids.join(","))
            }
            SettingKind::Screens => Ok(value.to_owned()),
        }
    }

    /// What it takes, in words.
    pub fn takes(&self) -> String {
        match self.kind {
            SettingKind::Switch => "true or false".to_owned(),
            SettingKind::OneOf { choices, .. } => either(choices),
            SettingKind::Whole { least, most, zero } => {
                format!("{least} to {most}{}", zero.map(|zero| format!(", or 0 {zero}")).unwrap_or_default())
            }
            SettingKind::Line { most } | SettingKind::Text { most } | SettingKind::Address { most } => {
                format!("text, {most} characters at most")
            }
            SettingKind::List => "ids with commas between them".to_owned(),
            SettingKind::Screens => String::new(),
        }
    }

    const fn about(mut self, about: &'static str) -> Self {
        self.about = about;
        self
    }

    const fn usual(mut self, usual: &'static str) -> Self {
        self.usual = Some(usual);
        self
    }

    const fn guard(mut self, guard: SettingGuard) -> Self {
        self.guard = guard;
        self
    }

    /// Taken from the computer's own screen alone.
    const fn at_home(mut self) -> Self {
        self.own_screen = true;
        self
    }

    const fn for_good(mut self) -> Self {
        self.for_good = true;
        self
    }
}

fn fits(name: &str, most: usize, value: String) -> Result<String, String> {
    match value.chars().count() > most {
        true => Err(format!("That is too long: {name} is {most} characters at most.")),
        false => Ok(value),
    }
}

fn either(choices: &[&str]) -> String {
    match choices {
        [] => String::new(),
        [only] => (*only).to_owned(),
        [first, second] => format!("{first} or {second}"),
        [most @ .., last] => format!("{}, or {last}", most.join(", ")),
    }
}

/// The longest command, path or address that is kept.
const LONGEST_ADDRESS: usize = 4_096;
/// The longest a plugin's own setting is set to by an agent.
const PLUGIN_WORDS: usize = 20_000;

const fn computer(page: &'static str, key: &'static str, name: &'static str, kind: SettingKind) -> Setting {
    Setting {
        key,
        name,
        about: "",
        kind,
        usual: None,
        place: SettingPlace::Computer,
        guard: SettingGuard::Ask,
        own_screen: false,
        for_good: false,
        page,
    }
}

const fn device(page: &'static str, key: &'static str, name: &'static str, kind: SettingKind) -> Setting {
    Setting { place: SettingPlace::Device, guard: SettingGuard::Free, ..computer(page, key, name, kind) }
}

const fn choice(choices: &'static [&'static str]) -> SettingKind {
    SettingKind::OneOf { choices, read: |_| None }
}

const fn line(most: usize) -> SettingKind {
    SettingKind::Line { most }
}

const fn text(most: usize) -> SettingKind {
    SettingKind::Text { most }
}

const fn address(most: usize) -> SettingKind {
    SettingKind::Address { most }
}

const SWITCH: SettingKind = SettingKind::Switch;
const LIST: SettingKind = SettingKind::List;
const SCREENS: SettingKind = SettingKind::Screens;

const KEEP_AWAKE: SettingKind = SettingKind::OneOf {
    choices: &["off", "while_busy", "always"],
    read: |value| KeepAwake::parse(value).map(KeepAwake::as_str),
};
const TEAM_ACCESS: SettingKind = SettingKind::OneOf {
    choices: &["allowed", "ask", "manual_only"],
    read: |value| AgentTeamAccess::parse(value).map(AgentTeamAccess::as_str),
};
const SOURCE: SettingKind = SettingKind::OneOf {
    choices: &["auto", "global", "managed", "custom"],
    read: |value| AgentSource::parse(value).map(AgentSource::as_str),
};
const PROXY_MODE: SettingKind = SettingKind::OneOf {
    choices: &["system", "none", "custom"],
    read: |value| ProxyMode::parse(value).map(ProxyMode::as_str),
};
const MODEL_CHOICE: SettingKind = SettingKind::OneOf {
    choices: &["false", "true", "pick"],
    read: |value| AgentModelChoice::parse(value).map(AgentModelChoice::as_str),
};
const TEAM_LIVE: SettingKind =
    SettingKind::Whole { least: MIN_TEAM_MAX_LIVE as u64, most: MAX_TEAM_MAX_LIVE as u64, zero: None };
const TEAM_WAKES: SettingKind =
    SettingKind::Whole { least: MIN_TEAM_MAX_WAKES as u64, most: MAX_TEAM_MAX_WAKES as u64, zero: None };
const COMPACT: SettingKind =
    SettingKind::Whole { least: 100_000, most: 1_000_000, zero: Some("to leave it to the agent") };

use SettingGuard::{Ask, Free, Guardrail, Person};

pub static SETTINGS: &[Setting] = &[
    // What each computer keeps.
    computer("general", "name", "Computer name", line(40)).about("Shown to paired devices and agents.").at_home(),
    computer("general", "machine_note", "Hardware & agent note", line(200))
        .about("A note on this computer that agents are told, such as what its hardware is good for.")
        .guard(Guardrail),
    computer("general", "keep_awake", "Keep awake", KEEP_AWAKE)
        .about("Whether the computer is kept from sleeping.")
        .usual("while_busy"),
    computer("general", "keep_display_awake", "Keep display awake", SWITCH)
        .about("Whether the display is also kept from sleeping whenever Keep awake is active.")
        .usual("false"),
    computer("agent", "agent", "Default agent", line(256))
        .about("The agent new sessions start with: an agent's id, or auto for the first that is ready.")
        .usual("auto")
        .at_home(),
    computer("agent", "command", "Another agent's command", text(LONGEST_ADDRESS))
        .about("The command that runs the agent called custom.")
        .guard(Guardrail)
        .at_home(),
    computer("agent", "agent-installed:", "Agent installed", SWITCH).about("Icebow's own copy of an agent.").at_home(),
    computer("agent", "agent-disabled:", "Agent turned off", SWITCH)
        .about("Whether an agent is left out of Icebow.")
        .usual("false"),
    computer("agent", "agent-source:", "Agent install source", SOURCE)
        .about("Which copy of an agent runs: yours on PATH (global), Icebow's own (managed), or the one at agent-path.")
        .usual("auto")
        .guard(Guardrail)
        .at_home(),
    computer("agent", "agent-path:", "Agent path", text(LONGEST_ADDRESS))
        .about("The program that runs an agent whose agent-source is custom.")
        .usual("")
        .guard(Guardrail)
        .at_home(),
    computer("agent", "agent-pin:", "Claude Agent SDK release", line(40))
        .about("The release Icebow's own copy of Claude Code runs: a version, latest, or empty for the one it came with.")
        .usual("")
        .at_home(),
    computer("agent", "agent-sign-in:", "Agent sign-in", SCREENS).guard(Person),
    computer("agent", "prefer_global_agents", "Prefer agents already installed", SWITCH)
        .about("Whether agents whose source is auto run from PATH before Icebow's own copy.")
        .usual("true")
        .at_home(),
    computer("agent", "option:", "Agent option", line(256))
        .about("What an agent's sessions start with, such as its model, effort or mode."),
    computer("agent", "guardian", "Guardian", SWITCH)
        .about("Whether low-risk commands and edits in the workspace go ahead without asking.")
        .usual("true")
        .guard(Guardrail)
        .at_home(),
    computer("agent", "auto_failover", "Auto failover", SWITCH)
        .about("Whether a session goes on with another agent when its own hits a limit or stops working.")
        .usual("false"),
    computer("agent", "failover_order", "Failover order", LIST)
        .about("The agents to fail over to, by id, first to last. Empty is any that is ready.")
        .usual(""),
    computer("agent", "compact_at", "Compaction", COMPACT)
        .about("How many tokens of context a session has when it is compacted.")
        .usual("0"),
    computer("teams", "auto-allow:", "Auto-allow agents' sessions", SWITCH)
        .about("Whether agents here start sessions without asking, on this computer (here) or on a paired one.")
        .usual("false")
        .guard(Guardrail)
        .at_home(),
    computer("teams", "auto-move:", "Auto-allow moving teammates", SWITCH)
        .about("Whether leads here move teammates without asking, to this computer (here) or to a paired one.")
        .usual("false")
        .guard(Guardrail)
        .at_home(),
    computer("teams", "errand-defaults-only", "Agent model guardrail", MODEL_CHOICE)
        .about("Which models agents may start sessions with unasked: any (false), the defaults (true), or none, so you pick (pick).")
        .usual("false")
        .guard(Guardrail)
        .at_home(),
    computer("teams", "team-access:", "Team access", TEAM_ACCESS)
        .about("Whether agents may start sessions with a provider.")
        .usual("allowed")
        .guard(Guardrail),
    computer("teams", "team_max_live", "Team live session limit", TEAM_LIVE)
        .about("How many sessions of a team may run at once.")
        .usual("8")
        .guard(Guardrail)
        .at_home(),
    computer("teams", "team_max_wakes", "Team automatic wake limit", TEAM_WAKES)
        .about("How many times a team's sessions wake one another before the person writes again.")
        .usual("24")
        .guard(Guardrail)
        .at_home(),
    computer("instructions", "instruction-off:", "Instruction turned off", SWITCH)
        .about("Whether agents are not told one of the pieces Icebow tells them.")
        .usual("false")
        .guard(Guardrail),
    computer("instructions", "instruction-deleted:", "Instruction removed", SWITCH)
        .about("Whether one of the pieces Icebow tells agents is off the list.")
        .usual("false")
        .guard(Guardrail),
    computer("instructions", "instruction:", "Instruction", text(MAX_TEMPLATE_CHARS))
        .about("What agents are told in place of Icebow's own words for a piece.")
        .guard(Guardrail),
    computer("instructions", "own-words", "Your own instructions", text(MAX_INSTRUCTION_CHARS))
        .about("What every agent is told after Icebow's own words.")
        .usual("")
        .guard(Guardrail),
    computer("instructions", "agent-words:", "Your instructions for one agent", text(MAX_INSTRUCTION_CHARS))
        .about("What one agent is told, by its id, or one of its models, by <agent>:<model>.")
        .usual("")
        .guard(Guardrail),
    computer("general", "pinned_spells", "Pinned quick actions", LIST)
        .about("The commands and skills pinned beside the message box, in order.")
        .usual("")
        .guard(Free),
    computer("projects", "project:", "Project", SWITCH)
        .about("Whether a folder, by its full path, is one of this computer's projects. Its files stay either way.")
        .at_home(),
    computer("connectors", "github", "GitHub integration", SWITCH)
        .about("Whether pull requests, issues and CI show in Icebow.")
        .usual("true"),
    computer("sessions", "bring_in_new", "Bringing in new sessions", SWITCH)
        .about("Whether sessions started in Claude Code's or Codex's own apps come into Icebow.")
        .usual("false")
        .at_home(),
    computer("plugins", "pinned_dock", "Pinned plugin apps", LIST)
        .about("The plugin apps in the sidebar, each as <plugin>:<app>.")
        .usual("")
        .guard(Free),
    computer("plugins", "plugin-enabled:", "Plugin on", SWITCH).about("Whether an installed plugin is on.").at_home(),
    computer("plugins", "plugin-notices:", "Plugin notices", SWITCH)
        .about("Whether a plugin may send notices to your devices and phones.")
        .usual("true"),
    computer("plugins", "plugin-config:", "Plugin setting", text(PLUGIN_WORDS))
        .about("One of a plugin's own settings, by <plugin>:<setting>.")
        .at_home(),
    computer("plugins", "plugin-schedule-host:", "Computer that runs a plugin's schedules", line(200))
        .about("One of your computers, or empty for every one that has the plugin."),
    computer("plugins", "plugin-tool-auto-allow:", "Plugin tool runs unasked", SWITCH)
        .about("Whether agents use one of a plugin's tools without asking, by <plugin>:<tool>.")
        .guard(Guardrail)
        .at_home(),
    computer("plugins", "plugin-secret:", "Plugin secret", SCREENS).guard(Person),
    computer("connectors", "connection:", "Connection", SCREENS).guard(Person),
    computer("network", "relays", "Reachability", address(LONGEST_ADDRESS))
        .about("How this computer is reached: public, tailscale, off, or the address of a relay of your own.")
        .guard(Guardrail)
        .at_home(),
    computer("network", "proxy_mode", "Proxy mode", PROXY_MODE)
        .about("How this computer reaches the internet. Set proxy_url before custom.")
        .usual("system")
        .guard(Guardrail)
        .at_home(),
    computer("network", "proxy_url", "Proxy URL", address(LONGEST_ADDRESS))
        .about("The proxy used while proxy_mode is custom.")
        .usual("")
        .guard(Guardrail)
        .at_home(),
    computer("network", "proxy_no_proxy", "Bypass proxy for", text(LONGEST_ADDRESS))
        .about("The hosts reached without the proxy, with commas between them.")
        .usual("")
        .guard(Guardrail)
        .at_home(),
    computer("network", "proxy", "Outbound proxy", SCREENS).guard(Person).at_home(),
    computer("network", "allow_tunnels", "Allow tunnels", SWITCH)
        .about("Whether paired computers may open this one's localhost ports.")
        .usual("false")
        .guard(Guardrail)
        .at_home(),
    computer("network", "tailscale_embedded", "Built-in Tailscale", SWITCH).guard(Person).at_home(),
    computer("network", "tailscale_login", "Tailscale sign-in", SCREENS).guard(Person).at_home(),
    computer("network", "tailscale_logout", "Tailscale sign-out", SCREENS).guard(Person).at_home(),
    computer("network", "rex-enabled:", "Rex server on", SWITCH).about("Whether a Rex server is connected."),
    computer("network", "rex-notify:", "Rex phone alerts", SWITCH)
        .about("Whether phones are told when something on a Rex server waits."),
    computer("paired", "pairing", "Paired devices", SCREENS).guard(Person),
    computer("permissions", "system-permissions", "System permissions", SCREENS).guard(Person),
    // What each app keeps for the device it is on.
    device("appearance", "appearance", "Light or dark", choice(&["system", "light", "dark"])).usual("system"),
    device("appearance", "palette", "Colors", line(40)).usual("icebow"),
    device("appearance", "system_accent", "Use system accent color", SWITCH)
        .about("For focus rings, highlights and links.")
        .usual("false"),
    device("appearance", "icon", "App icon", line(40)).usual("glacier"),
    device("appearance", "text_size", "Text size", choice(&["system", "compact", "default", "large", "larger"]))
        .usual("system"),
    device("appearance", "font_latin", "Latin font", line(80))
        .about("An installed font family's name for Latin letters. Empty is Icebow's own, and cjk follows the CJK font.")
        .usual(""),
    device("appearance", "font_cjk", "CJK font", line(80))
        .about("An installed font family's name for Chinese, Japanese and Korean. Empty is the system's.")
        .usual(""),
    device("appearance", "font_mono", "Code and terminal font", line(80))
        .about("An installed fixed-width font family's name for code and the terminal. Empty is Icebow's own.")
        .usual(""),
    device("appearance", "terminal_cursor_blink", "Blink terminal cursor", SWITCH).usual("true"),
    device("appearance", "terminal_cmd_key", "Command key in terminal bar", SWITCH)
        .about("Shows a \u{2318} key in the terminal bar on phones.")
        .usual("false"),
    device("appearance", "quota_strip", "Show quota strip", SWITCH)
        .about("Shows the quota agents have left under the list of sessions.")
        .usual("true"),
    device("appearance", "backdrop", "Picture behind the app", SCREENS).guard(Person),
    device("general", "language", "Language", line(40)).usual("system"),
    device("general", "spell_check", "Check spelling and grammar", SWITCH).usual("true"),
    device("general", "tray", "Show in menu bar or system tray", SWITCH)
        .about("Session status, quota and Keep awake at hand.")
        .usual("true"),
    device("general", "notifications", "Show notifications", SWITCH).usual("true").guard(Ask),
    device("general", "speech_recognizer", "Speech recognizer", line(90))
        .about("What makes out what the person dictates on this device: a plugin's recognizer, as <plugin>:<recognizer>. Empty is the device's own.")
        .usual("")
        .guard(Ask),
    device("general", "speech_computer", "Speech recognizer runs on", line(80))
        .about("The host id of the only computer whose speech_recognizer is used. Empty is any that has it, this one first.")
        .usual("")
        .guard(Ask),
    device("general", "remote_editor", "Local editor", line(40))
        .about("The editor that opens files of paired computers. Empty is the first one found. Set remote_editor_uri before custom.")
        .usual("")
        .guard(Ask),
    device("general", "remote_editor_name", "Custom editor name", line(80)).usual("").guard(Ask),
    device("general", "remote_editor_uri", "Custom editor SSH URI", text(LONGEST_ADDRESS))
        .about("What opens a file in the custom editor, with {host}, {path} and {line} in it.")
        .usual("")
        .guard(Ask),
    device("general", "local_host", "Run sessions on this computer", SCREENS).guard(Person),
    device("general", "pinned-model:", "Pinned model", SWITCH)
        .about("Whether a model is at the top of the model picker, by <agent>:<model>.")
        .usual("false"),
    device("about", "updates_auto", "Install updates automatically", SWITCH).usual("false").guard(Ask),
    device("paired", "ssh_host:", "SSH address", text(LONGEST_ADDRESS))
        .about("What your local editor calls a paired computer over SSH.")
        .usual("")
        .guard(Ask),
    device("shortcuts", "shortcut-preset", "Shortcut preset, which resets all shortcuts", line(80))
        .usual("default")
        .guard(Guardrail)
        .at_home()
        .for_good(),
    device("shortcuts", "shortcut-badges", "Card button badges", choice(&["auto", "always", "off"]))
        .about("When buttons show their shortcuts.")
        .usual("auto"),
    device("shortcuts", "couch_mode", "Couch / remote mode", SWITCH)
        .about("Whether single keys answer a card that arrives while the message box is empty.")
        .usual("false")
        .guard(Guardrail)
        .at_home(),
    device(
        "shortcuts",
        "arrival_guard_ms",
        "Arrival safety guard",
        SettingKind::Whole { least: 0, most: 2_000, zero: None },
    )
    .about("How many milliseconds a new card waits before a shortcut can answer it.")
    .usual("300")
    .guard(Guardrail)
    .at_home(),
    device("shortcuts", "shortcut:", "Shortcut", line(200))
        .about("The keys of an action, such as mod+shift+k, with spaces between them. Empty is none."),
    device("network", "preview_tunnels", "Preview remote servers locally", SWITCH)
        .about("Whether paired computers' localhost links open in this device's browser.")
        .usual("true")
        .guard(Guardrail)
        .at_home(),
    device("network", "app_proxy", "How the app reaches your computers", SCREENS).guard(Person),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_names_one_setting() {
        for (at, one) in SETTINGS.iter().enumerate() {
            for other in &SETTINGS[at + 1..] {
                assert_ne!(one.key, other.key);
                assert!(!one.key.ends_with(':') || !other.key.starts_with(one.key), "{} hides {}", one.key, other.key);
            }
        }
        let (found, id) = setting("team-access:codex-acp").unwrap();
        assert_eq!((found.key, id), ("team-access:", "codex-acp"));
        assert!(setting("team-access:").is_none());
        assert!(setting("volume").is_none());
    }

    #[test]
    fn what_a_setting_starts_as_is_a_value_it_takes() {
        for one in SETTINGS {
            assert!(!one.name.is_empty() && !one.page.is_empty());
            let Some(usual) = one.usual else { continue };
            assert_eq!(one.clean(usual).as_deref(), Ok(usual), "{}", one.key);
        }
        let usual = |key| setting(key).unwrap().0.usual.unwrap().parse::<u32>().unwrap();
        assert_eq!(usual("team_max_live"), crate::DEFAULT_TEAM_MAX_LIVE);
        assert_eq!(usual("team_max_wakes"), crate::DEFAULT_TEAM_MAX_WAKES);
    }

    #[test]
    fn values_are_kept_as_one_word_for_each() {
        let clean = |key: &str, value: &str| setting(key).unwrap().0.clean(value);
        assert_eq!(clean("auto_failover", " On "), Ok("true".to_owned()));
        assert_eq!(clean("keep_awake", "busy"), Ok("while_busy".to_owned()));
        assert_eq!(clean("keep_display_awake", "on"), Ok("true".to_owned()));
        assert_eq!(
            clean("keep_display_awake", "always"),
            Err("Keep display awake must be on or off, not always.".to_owned())
        );
        assert_eq!(clean("appearance", "DARK"), Ok("dark".to_owned()));
        assert_eq!(clean("machine_note", " two \n words "), Ok("two words".to_owned()));
        assert_eq!(clean("failover_order", "a, b,,a"), Ok("a,b".to_owned()));
        assert_eq!(clean("team_max_live", ""), Ok("8".to_owned()));
        assert_eq!(clean("auto_failover", "maybe"), Err("Auto failover must be on or off, not maybe.".to_owned()));
        assert_eq!(
            clean("compact_at", "5"),
            Err("Compaction must be 100000 to 1000000, or 0 to leave it to the agent, not 5.".to_owned())
        );
        assert!(clean("name", &"x".repeat(41)).is_err());
    }

    fn guard(key: &str) -> SettingGuard {
        let (one, id) = setting(key).unwrap();
        one.guard_of(id)
    }

    #[test]
    fn what_loosens_agents_needs_more_than_a_yes_in_passing() {
        for key in ["guardian", "auto-allow:here", "team-access:x", "command", "agent-path:x", "own-words", "proxy_url"]
        {
            assert_eq!(guard(key), Guardrail, "{key}");
        }
        for key in ["agent-sign-in:x", "plugin-secret:x", "connection:x", "pairing", "tailscale_login"] {
            assert_eq!(guard(key), Person, "{key}");
        }
    }

    #[test]
    fn what_answers_cards_is_changed_on_the_device_itself_and_never_in_passing() {
        for key in ["shortcut:card.primary", "shortcut-preset", "couch_mode", "arrival_guard_ms"] {
            let (one, id) = setting(key).unwrap();
            assert_eq!((one.guard_of(id), one.own_screen_of(id)), (Guardrail, true), "{key}");
        }
        let (one, id) = setting("shortcut:nav.settings").unwrap();
        assert_eq!((one.guard_of(id), one.own_screen_of(id)), (Free, false));
    }
}
