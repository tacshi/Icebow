use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use nsh_core::prelude::*;

const LOOK: &str = "appearance";
const ICON: &str = "icon";
const PIN: &str = "pin";
const STAGE_WIDTH: &str = "stage_width";
const STAGE_SPLIT: &str = "stage_split";
const TRAY: &str = "tray";
const LOCAL_HOST: &str = "local_host";
const REMOTE_EDITOR: &str = "remote_editor";
const SSH_HOST: &str = "ssh_host";
const PREVIEW_TUNNELS: &str = "preview_tunnels";
const UNREAD: &str = "unread";
const MUTED: &str = "muted";
const NOTIFICATIONS: &str = "notifications";
const QUOTA_STRIP: &str = "quota_strip";
const WELCOMED: &str = "welcomed";
/// The steps of setting Gannet up that someone who used it before they came had done already:
/// all but bringing in sessions from the agents' own apps.
const WELCOMED_BEFORE: [&str; 4] = ["role", "agents", "permissions", "phone"];

/// Which local editor opens files and folders from paired remote computers on desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RemoteEditor {
    #[default]
    Cursor,
    VsCode,
    Zed,
    LocalCopy,
}

impl RemoteEditor {
    pub(crate) const ALL: [RemoteEditor; 4] =
        [RemoteEditor::Cursor, RemoteEditor::VsCode, RemoteEditor::Zed, RemoteEditor::LocalCopy];

    pub(crate) fn key(self) -> &'static str {
        match self {
            RemoteEditor::Cursor => "cursor",
            RemoteEditor::VsCode => "vscode",
            RemoteEditor::Zed => "zed",
            RemoteEditor::LocalCopy => "local_copy",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|editor| editor.key() == key)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            RemoteEditor::Cursor => "Cursor",
            RemoteEditor::VsCode => "VS Code",
            RemoteEditor::Zed => "Zed",
            RemoteEditor::LocalCopy => "Local copy",
        }
    }

    pub(crate) fn about(self) -> &'static str {
        match self {
            RemoteEditor::Cursor => "Opens remote files and folders in Cursor over SSH.",
            RemoteEditor::VsCode => "Opens remote files and folders in VS Code over SSH.",
            RemoteEditor::Zed => "Opens remote files and folders in Zed over SSH.",
            RemoteEditor::LocalCopy => "Saves a temporary copy locally and opens it in your default app.",
        }
    }

    /// Builds a remote-SSH URI for `remote_path` on `ssh_host`, with an optional 1-based line number.
    pub(crate) fn ssh_uri(self, ssh_host: &str, remote_path: &str, line: Option<u32>) -> Option<String> {
        let host = ssh_host.trim();
        let path = remote_path.trim();
        if host.is_empty() || !path.starts_with('/') {
            return None;
        }
        let encoded_path = encode_uri_path(path);
        let suffix = line.map(|l| format!(":{l}")).unwrap_or_default();
        match self {
            RemoteEditor::Cursor => {
                Some(format!("cursor://vscode-remote/ssh-remote+{}{encoded_path}{suffix}", encode_uri_host(host)))
            }
            RemoteEditor::VsCode => {
                Some(format!("vscode://vscode-remote/ssh-remote+{}{encoded_path}{suffix}", encode_uri_host(host)))
            }
            RemoteEditor::Zed => Some(format!("zed://ssh/{host}{encoded_path}{suffix}")),
            RemoteEditor::LocalCopy => None,
        }
    }
}

fn encode_uri_host(host: &str) -> String {
    let mut out = String::with_capacity(host.len());
    for byte in host.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'@' | b':') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn encode_uri_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~' | b'+') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Whether this desktop runs a local `gannetd` host or works as a client to paired computers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LocalHost {
    /// Fresh desktop install: ask whether to connect to another computer or run locally.
    Ask,
    /// Client-only mode: no local host runs.
    Off,
    /// Local host runs on this computer alongside any paired computers.
    On,
}

fn named(look: Appearance) -> &'static str {
    match look {
        Appearance::System => "system",
        Appearance::Light => "light",
        Appearance::Dark => "dark",
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Chosen {
    look: Appearance,
    icon: AppIcon,
    pinned: Vec<(String, String)>,
    stage_width: Option<f32>,
    stage_split: Option<f32>,
    tray_icon: bool,
    local_host: Option<bool>,
    remote_editor: RemoteEditor,
    ssh_hosts: HashMap<String, String>,
    preview_tunnels: bool,
    unread: Vec<String>,
    muted: Vec<String>,
    notifications: bool,
    quota_strip: bool,
    /// The steps of setting Gannet up done or passed by.
    welcomed: Vec<String>,
}

impl Default for Chosen {
    fn default() -> Self {
        Self {
            look: Appearance::default(),
            icon: AppIcon::default(),
            pinned: Vec::new(),
            stage_width: None,
            stage_split: None,
            tray_icon: true,
            local_host: None,
            remote_editor: RemoteEditor::default(),
            ssh_hosts: HashMap::new(),
            preview_tunnels: true,
            unread: Vec::new(),
            muted: Vec::new(),
            notifications: true,
            quota_strip: true,
            welcomed: Vec::new(),
        }
    }
}

impl Chosen {
    fn read(folder: &Path) -> Self {
        let file = std::fs::read_to_string(folder.join("prefs")).unwrap_or_default();
        let mut chosen = Self::default();
        let said_welcomed =
            file.lines().any(|line| line.split_once('=').is_some_and(|(key, _)| key.trim() == WELCOMED));
        if !file.trim().is_empty() && !said_welcomed {
            chosen.welcomed = WELCOMED_BEFORE.iter().map(|step| (*step).to_owned()).collect();
        }
        for (key, value) in file.lines().filter_map(|line| line.split_once('=')) {
            match (key.trim(), value.trim()) {
                (LOOK, "light") => chosen.look = Appearance::Light,
                (LOOK, "dark") => chosen.look = Appearance::Dark,
                (ICON, icon) => chosen.icon = AppIcon::from_key(icon).unwrap_or_default(),
                (PIN, pair) => {
                    if let Some((agent, model)) = pair.split_once('\t')
                        && !agent.is_empty()
                        && !model.is_empty()
                    {
                        let entry = (agent.to_owned(), model.to_owned());
                        if !chosen.pinned.contains(&entry) {
                            chosen.pinned.push(entry);
                        }
                    }
                }
                (STAGE_WIDTH, raw) => {
                    if let Ok(width) = raw.parse::<f32>()
                        && width.is_finite()
                        && (280.0..=1600.0).contains(&width)
                    {
                        chosen.stage_width = Some(width.round());
                    }
                }
                (STAGE_SPLIT, raw) => {
                    if let Ok(ratio) = raw.parse::<f32>()
                        && ratio.is_finite()
                        && (0.2..=0.8).contains(&ratio)
                    {
                        chosen.stage_split = Some((ratio * 100.0).round() / 100.0);
                    }
                }
                (TRAY, "off" | "false" | "0") => chosen.tray_icon = false,
                (TRAY, "on" | "true" | "1") => chosen.tray_icon = true,
                (LOCAL_HOST, "off" | "false" | "0") => chosen.local_host = Some(false),
                (LOCAL_HOST, "on" | "true" | "1") => chosen.local_host = Some(true),
                (REMOTE_EDITOR, editor) => chosen.remote_editor = RemoteEditor::from_key(editor).unwrap_or_default(),
                (SSH_HOST, pair) => {
                    if let Some((host_id, ssh)) = pair.split_once('\t')
                        && !host_id.trim().is_empty()
                        && !ssh.trim().is_empty()
                    {
                        chosen.ssh_hosts.insert(host_id.trim().to_owned(), ssh.trim().to_owned());
                    }
                }
                (PREVIEW_TUNNELS, "off" | "false" | "0") => chosen.preview_tunnels = false,
                (PREVIEW_TUNNELS, "on" | "true" | "1") => chosen.preview_tunnels = true,
                (NOTIFICATIONS, "off" | "false" | "0") => chosen.notifications = false,
                (NOTIFICATIONS, "on" | "true" | "1") => chosen.notifications = true,
                (QUOTA_STRIP, "off" | "false" | "0") => chosen.quota_strip = false,
                (QUOTA_STRIP, "on" | "true" | "1") => chosen.quota_strip = true,
                (WELCOMED, steps) => {
                    chosen.welcomed =
                        steps.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect();
                }
                (UNREAD, key) if !key.is_empty() && !chosen.unread.iter().any(|existing| existing == key) => {
                    chosen.unread.push(key.to_owned());
                }
                (MUTED, key) if !key.is_empty() && !chosen.muted.iter().any(|existing| existing == key) => {
                    chosen.muted.push(key.to_owned());
                }
                _ => {}
            }
        }
        chosen
    }

    fn write(&self, folder: &Path) {
        let _ = std::fs::create_dir_all(folder);
        let mut out = format!("{LOOK}={}\n{ICON}={}\n", named(self.look), self.icon.key());
        for (agent, model) in &self.pinned {
            out.push_str(&format!("{PIN}={agent}\t{model}\n"));
        }
        if let Some(width) = self.stage_width {
            out.push_str(&format!("{STAGE_WIDTH}={}\n", width.round() as u32));
        }
        if let Some(ratio) = self.stage_split {
            out.push_str(&format!("{STAGE_SPLIT}={ratio:.2}\n"));
        }
        if !self.tray_icon {
            out.push_str(&format!("{TRAY}=off\n"));
        }
        if let Some(on) = self.local_host {
            out.push_str(&format!("{LOCAL_HOST}={}\n", if on { "on" } else { "off" }));
        }
        if self.remote_editor != RemoteEditor::default() {
            out.push_str(&format!("{REMOTE_EDITOR}={}\n", self.remote_editor.key()));
        }
        let mut ssh: Vec<(&String, &String)> = self.ssh_hosts.iter().collect();
        ssh.sort_by(|a, b| a.0.cmp(b.0));
        for (host_id, target) in ssh {
            out.push_str(&format!("{SSH_HOST}={host_id}\t{target}\n"));
        }
        if !self.preview_tunnels {
            out.push_str(&format!("{PREVIEW_TUNNELS}=off\n"));
        }
        if !self.notifications {
            out.push_str(&format!("{NOTIFICATIONS}=off\n"));
        }
        if !self.quota_strip {
            out.push_str(&format!("{QUOTA_STRIP}=off\n"));
        }
        out.push_str(&format!("{WELCOMED}={}\n", self.welcomed.join(",")));
        for key in &self.unread {
            out.push_str(&format!("{UNREAD}={key}\n"));
        }
        for key in &self.muted {
            out.push_str(&format!("{MUTED}={key}\n"));
        }
        let tmp = folder.join("prefs.tmp");
        if std::fs::write(&tmp, out).is_ok() {
            let _ = std::fs::rename(&tmp, folder.join("prefs"));
        }
    }
}

/// The app icon people chose; presence shows it on the system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum AppIcon {
    #[default]
    Ink,
    Sea,
    Sun,
    Night,
}

impl AppIcon {
    pub(crate) const ALL: [AppIcon; 4] = [AppIcon::Ink, AppIcon::Sea, AppIcon::Sun, AppIcon::Night];

    pub(crate) fn key(self) -> &'static str {
        match self {
            AppIcon::Ink => "ink",
            AppIcon::Sea => "sea",
            AppIcon::Sun => "sun",
            AppIcon::Night => "night",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|icon| icon.key() == key)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            AppIcon::Ink => "Ink",
            AppIcon::Sea => "Sea",
            AppIcon::Sun => "Sun",
            AppIcon::Night => "Night",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Prefs {
    chosen: Signal<Chosen>,
    folder: Stored<PathBuf>,
}

impl Prefs {
    pub(crate) fn start(folder: PathBuf) -> Self {
        let chosen = Chosen::read(&folder);
        set_color_scheme(chosen.look);
        Self { chosen: signal(chosen), folder: stored(folder) }
    }

    pub(crate) fn look(&self) -> Appearance {
        self.chosen.with(|chosen| chosen.look)
    }

    pub(crate) fn set_look(&self, look: Appearance) {
        set_color_scheme(look);
        self.keep(|chosen| chosen.look = look);
    }

    pub(crate) fn icon(&self) -> AppIcon {
        self.chosen.with(|chosen| chosen.icon)
    }

    pub(crate) fn set_icon(&self, icon: AppIcon) {
        self.keep(|chosen| chosen.icon = icon);
    }

    pub(crate) fn pinned(&self) -> Vec<(SharedString, SharedString)> {
        self.chosen.with(|chosen| {
            chosen.pinned.iter().map(|(a, m)| (SharedString::from(a.clone()), SharedString::from(m.clone()))).collect()
        })
    }

    pub(crate) fn toggle_pin(&self, agent: &str, model: &str) {
        if agent.is_empty() || model.is_empty() {
            return;
        }
        let target = (agent.to_owned(), model.to_owned());
        self.keep(|chosen| {
            if let Some(at) = chosen.pinned.iter().position(|entry| *entry == target) {
                chosen.pinned.remove(at);
            } else {
                chosen.pinned.push(target);
            }
        });
    }

    pub(crate) fn stage_width(&self) -> Option<f32> {
        self.chosen.with(|chosen| chosen.stage_width)
    }

    pub(crate) fn set_stage_width(&self, width: Option<f32>) {
        let cleaned = width.filter(|w| w.is_finite()).map(|w| w.clamp(280.0, 1600.0).round());
        self.keep(|chosen| chosen.stage_width = cleaned);
    }

    pub(crate) fn stage_split(&self) -> Option<f32> {
        self.chosen.with(|chosen| chosen.stage_split)
    }

    pub(crate) fn set_stage_split(&self, ratio: Option<f32>) {
        let cleaned = ratio.filter(|r| r.is_finite()).map(|r| (r.clamp(0.2, 0.8) * 100.0).round() / 100.0);
        self.keep(|chosen| chosen.stage_split = cleaned);
    }

    pub(crate) fn tray_icon(&self) -> bool {
        self.chosen.with(|chosen| chosen.tray_icon)
    }

    pub(crate) fn set_tray_icon(&self, shown: bool) {
        self.keep(|chosen| chosen.tray_icon = shown);
    }

    pub(crate) fn local_host(&self) -> LocalHost {
        let explicit = self.chosen.with(|chosen| chosen.local_host);
        self.folder.with(|folder| resolve_local_host(folder, explicit))
    }

    pub(crate) fn set_local_host(&self, on: bool) {
        self.keep(|chosen| chosen.local_host = Some(on));
    }

    pub(crate) fn remote_editor(&self) -> RemoteEditor {
        self.chosen.with(|chosen| chosen.remote_editor)
    }

    pub(crate) fn set_remote_editor(&self, editor: RemoteEditor) {
        self.keep(|chosen| chosen.remote_editor = editor);
    }

    pub(crate) fn ssh_host(&self, host_id: &str) -> Option<String> {
        self.chosen.with(|chosen| chosen.ssh_hosts.get(host_id).cloned())
    }

    pub(crate) fn set_ssh_host(&self, host_id: &str, ssh: &str) {
        let host_id = host_id.trim().to_owned();
        if host_id.is_empty() {
            return;
        }
        let ssh = ssh.trim().to_owned();
        self.keep(|chosen| {
            if ssh.is_empty() {
                chosen.ssh_hosts.remove(&host_id);
            } else {
                chosen.ssh_hosts.insert(host_id, ssh);
            }
        });
    }

    pub(crate) fn preview_tunnels(&self) -> bool {
        self.chosen.with(|chosen| chosen.preview_tunnels)
    }

    pub(crate) fn set_preview_tunnels(&self, on: bool) {
        self.keep(|chosen| chosen.preview_tunnels = on);
    }

    /// Whether this device shows notifications of sessions' news (and, on a phone, is pushed them).
    pub(crate) fn notifications(&self) -> bool {
        self.chosen.with(|chosen| chosen.notifications)
    }

    pub(crate) fn set_notifications(&self, on: bool) {
        self.keep(|chosen| chosen.notifications = on);
    }

    /// Whether this step of setting Gannet up is done or was passed by.
    pub(crate) fn welcomed(&self, step: &str) -> bool {
        self.chosen.with(|chosen| chosen.welcomed.iter().any(|done| done == step))
    }

    pub(crate) fn set_welcomed(&self, step: &str, done: bool) {
        if self.welcomed(step) == done {
            return;
        }
        self.keep(|chosen| {
            chosen.welcomed.retain(|known| known != step);
            if done {
                chosen.welcomed.push(step.to_owned());
            }
        });
    }

    /// Whether the agents' quota strip shows in the sessions list: always on a phone, where it
    /// cannot be hidden.
    pub(crate) fn quota_strip(&self) -> bool {
        !quota_strip_hideable() || self.chosen.with(|chosen| chosen.quota_strip)
    }

    pub(crate) fn set_quota_strip(&self, shown: bool) {
        self.keep(|chosen| chosen.quota_strip = shown);
    }

    pub(crate) fn is_unread(&self, key: &str) -> bool {
        self.chosen.with(|chosen| chosen.unread.iter().any(|entry| entry == key))
    }

    pub(crate) fn set_unread(&self, key: &str, unread: bool) {
        if key.is_empty() {
            return;
        }
        let has = self.chosen.with_untracked(|chosen| chosen.unread.iter().any(|entry| entry == key));
        if has == unread {
            return;
        }
        let key = key.to_owned();
        self.keep(|chosen| {
            if unread {
                if !chosen.unread.iter().any(|entry| entry == &key) {
                    chosen.unread.push(key);
                }
            } else {
                chosen.unread.retain(|entry| entry != &key);
            }
        });
    }

    pub(crate) fn is_muted(&self, key: &str) -> bool {
        self.chosen.with(|chosen| chosen.muted.iter().any(|entry| entry == key))
    }

    pub(crate) fn toggle_mute(&self, key: &str) {
        if key.is_empty() {
            return;
        }
        let key = key.to_owned();
        self.keep(|chosen| {
            if let Some(at) = chosen.muted.iter().position(|entry| entry == &key) {
                chosen.muted.remove(at);
            } else {
                chosen.muted.push(key);
            }
        });
    }

    fn keep(&self, change: impl FnOnce(&mut Chosen)) {
        self.chosen.update(change);
        let chosen = self.chosen.get_untracked();
        self.folder.with(|folder| chosen.write(folder));
    }
}

/// Whether the person may hide the quota strip here: on a computer or an iPad, not a phone.
pub(crate) fn quota_strip_hideable() -> bool {
    is_desktop() || (cfg!(target_os = "ios") && idiom() == nsh_core::platform::Idiom::Pad)
}

fn resolve_local_host(folder: &Path, explicit: Option<bool>) -> LocalHost {
    if cfg!(any(target_os = "ios", target_os = "android")) || std::env::var_os("GANNET_REMOTE").is_some() {
        return LocalHost::Off;
    }
    match explicit {
        Some(true) => LocalHost::On,
        Some(false) => LocalHost::Off,
        None => infer_local_host(folder),
    }
}

fn infer_local_host(folder: &Path) -> LocalHost {
    if folder.join("host.key").is_file() {
        return LocalHost::On;
    }
    if gannet_link::paired(folder) {
        return LocalHost::Off;
    }
    if folder.join("prefs").is_file() || !gannet_link::others(folder).is_empty() {
        return LocalHost::On;
    }
    LocalHost::Ask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_device_has_every_step_of_setting_up_ahead_and_one_written_since_keeps_its_own() {
        let folder = std::env::temp_dir().join(format!("gannet-prefs-welcomed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        assert!(Chosen::read(&folder).welcomed.is_empty());
        Chosen::default().write(&folder);
        assert!(Chosen::read(&folder).welcomed.is_empty(), "none done is not done before");
    }

    #[test]
    fn each_icon_reads_back_by_its_key_and_nothing_else_is_one() {
        for icon in AppIcon::ALL {
            assert_eq!(AppIcon::from_key(icon.key()), Some(icon));
        }
        assert_eq!(AppIcon::from_key("Ink"), None);
        assert_eq!(AppIcon::from_key(""), None);
    }

    #[test]
    fn what_was_chosen_reads_back_and_anything_else_is_as_it_was() {
        let folder = std::env::temp_dir().join(format!("gannet-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(Chosen::read(&folder), Chosen::default());
        for look in [Appearance::Dark, Appearance::Light, Appearance::System] {
            for icon in AppIcon::ALL {
                let pinned = vec![("claude-agent-acp".to_owned(), "opus".to_owned())];
                let mut ssh_hosts = HashMap::new();
                ssh_hosts.insert("studio-1".to_owned(), "mac-studio".to_owned());
                let entry = Chosen {
                    look,
                    icon,
                    pinned,
                    stage_width: Some(460.0),
                    stage_split: Some(0.62),
                    tray_icon: false,
                    local_host: Some(false),
                    remote_editor: RemoteEditor::Zed,
                    ssh_hosts,
                    preview_tunnels: false,
                    unread: vec!["local\tw4".to_owned()],
                    muted: vec!["local\tw9".to_owned()],
                    notifications: false,
                    quota_strip: false,
                    welcomed: vec!["agents".to_owned()],
                };
                entry.write(&folder);
                assert_eq!(Chosen::read(&folder), entry);
            }
        }
        std::fs::write(folder.join("prefs"), "appearance=dark\n").unwrap();
        assert_eq!(
            Chosen::read(&folder),
            Chosen {
                look: Appearance::Dark,
                icon: AppIcon::Ink,
                pinned: Vec::new(),
                stage_width: None,
                stage_split: None,
                tray_icon: true,
                local_host: None,
                remote_editor: RemoteEditor::Cursor,
                ssh_hosts: HashMap::new(),
                preview_tunnels: true,
                unread: Vec::new(),
                muted: Vec::new(),
                notifications: true,
                quota_strip: true,
                // Someone who used Gannet before setting up had steps did all but the new one.
                welcomed: WELCOMED_BEFORE.iter().map(|step| (*step).to_owned()).collect(),
            }
        );
        std::fs::write(
            folder.join("prefs"),
            "appearance = sepia\nicon=tartan\nstage_width=9999\nstage_split=0.05\nlater=1\n",
        )
        .unwrap();
        let before = WELCOMED_BEFORE.iter().map(|step| (*step).to_owned()).collect();
        assert_eq!(Chosen::read(&folder), Chosen { welcomed: before, ..Chosen::default() });
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn fresh_folder_asks_while_existing_host_defaults_on() {
        let folder = std::env::temp_dir().join(format!("gannet-prefs-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(infer_local_host(&folder), LocalHost::Ask);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("host.json"), "{}").unwrap();
        assert_eq!(infer_local_host(&folder), LocalHost::Off);
        std::fs::write(folder.join("host.key"), "key").unwrap();
        assert_eq!(infer_local_host(&folder), LocalHost::On);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn remote_editor_builds_ssh_uris_for_cursor_vscode_and_zed() {
        assert_eq!(
            RemoteEditor::Cursor.ssh_uri("mac-studio", "/Users/me/app/src/lib.rs", Some(42)).as_deref(),
            Some("cursor://vscode-remote/ssh-remote+mac-studio/Users/me/app/src/lib.rs:42")
        );
        assert_eq!(
            RemoteEditor::VsCode.ssh_uri("user@studio.local", "/Users/me/my app/main.rs", None).as_deref(),
            Some("vscode://vscode-remote/ssh-remote+user@studio.local/Users/me/my%20app/main.rs")
        );
        assert_eq!(
            RemoteEditor::Zed.ssh_uri("mac-studio", "/Users/me/app", None).as_deref(),
            Some("zed://ssh/mac-studio/Users/me/app")
        );
        assert_eq!(RemoteEditor::LocalCopy.ssh_uri("mac-studio", "/Users/me/app", None), None);
        assert_eq!(RemoteEditor::Cursor.ssh_uri("", "/Users/me/app", None), None);
        assert_eq!(RemoteEditor::Cursor.ssh_uri("mac-studio", "relative/path.rs", None), None);
    }
}
