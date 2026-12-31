mod backdrop;
mod fonts;
pub(crate) mod i18n;
pub(crate) mod keybindings;
mod palette;
mod speech;
pub(crate) use backdrop::{BACKDROP_TYPES, Backdrop, NoBackdrop, chosen_backdrop};
pub(crate) use fonts::{Fonts, LatinFont, chosen_fonts, clean_family};
pub(crate) use palette::{Palette, chosen_palette};
pub(crate) use speech::RecognizerKey;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use icebow_ground::{
    IN_BROWSER,
    files::{self, Lasts},
};
use icebow_proto::{ProxyMode, ProxySettings};
use nsh_core::prelude::*;

use self::i18n::AppLanguage;

const LOOK: &str = "appearance";
const ICON: &str = "icon";
const LANGUAGE: &str = "language";
const TEXT_SIZE: &str = "text_size";
const SYSTEM_ACCENT: &str = "system_accent";
const PALETTE: &str = "palette";
const FONT_LATIN: &str = "font_latin";
const FONT_CJK: &str = "font_cjk";
const FONT_MONO: &str = "font_mono";
const BACKDROP: &str = "backdrop";
const PIN: &str = "pin";
const STAGE_WIDTH: &str = "stage_width";
const GITHUB_REPO: &str = "github_repo";
const STAGE_SPLIT: &str = "stage_split";
const TRAY: &str = "tray";
const LOCAL_HOST: &str = "local_host";
const REMOTE_EDITOR: &str = "remote_editor";
const REMOTE_EDITOR_NAME: &str = "remote_editor_name";
const REMOTE_EDITOR_URI: &str = "remote_editor_uri";
const SPEECH_RECOGNIZER: &str = "speech_recognizer";
const SPEECH_COMPUTER: &str = "speech_computer";
const SSH_HOST: &str = "ssh_host";
const PREVIEW_TUNNELS: &str = "preview_tunnels";
const MUTED: &str = "muted";
const NOTIFICATIONS: &str = "notifications";
const QUOTA_STRIP: &str = "quota_strip";
const TERMINAL_CURSOR_BLINK: &str = "terminal_cursor_blink";
const TERMINAL_CMD_KEY: &str = "terminal_cmd_key";
const SPELL_CHECK: &str = "spell_check";
const WELCOMED: &str = "welcomed";
const PROXY_MODE: &str = "proxy_mode";
const PROXY_URL: &str = "proxy_url";
const PROXY_NO_PROXY: &str = "proxy_no_proxy";
const SIDECAR_PANE: &str = "sidecar_pane";
const UPDATES_AUTO: &str = "updates_auto";
const UPDATES_SKIPPED: &str = "updates_skipped";
const SEEN_VERSION: &str = "seen_version";
const SENT_TO: &str = "sent_to";

/// Persisted per-session Right Stage sidecar state (whether the sidecar pane is open for a
/// parent session and which bound sidecar was last focused there).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SavedSidecarPane {
    pub open: bool,
    pub focused: Option<(PathBuf, String)>,
}

/// Which local editor opens files and folders from paired remote computers on desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemoteEditor {
    GrokBuild,
    VsCode,
    VsCodeInsiders,
    Zed,
    Devin,
    Antigravity,
    Custom,
}

impl RemoteEditor {
    /// Built-in editors that can be auto-detected on this machine, in preference order.
    pub(crate) const BUILTINS: [RemoteEditor; 6] = [
        RemoteEditor::GrokBuild,
        RemoteEditor::VsCode,
        RemoteEditor::VsCodeInsiders,
        RemoteEditor::Zed,
        RemoteEditor::Devin,
        RemoteEditor::Antigravity,
    ];

    pub(crate) const ALL: [RemoteEditor; 7] = [
        RemoteEditor::GrokBuild,
        RemoteEditor::VsCode,
        RemoteEditor::VsCodeInsiders,
        RemoteEditor::Zed,
        RemoteEditor::Devin,
        RemoteEditor::Antigravity,
        RemoteEditor::Custom,
    ];

    pub(crate) fn key(self) -> &'static str {
        match self {
            RemoteEditor::GrokBuild => "cursor",
            RemoteEditor::VsCode => "vscode",
            RemoteEditor::VsCodeInsiders => "vscode-insiders",
            RemoteEditor::Zed => "zed",
            RemoteEditor::Devin => "devin",
            RemoteEditor::Antigravity => "antigravity",
            RemoteEditor::Custom => "custom",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        match key {
            "grok_build" | "grok-build" => Some(RemoteEditor::GrokBuild),
            "windsurf" => Some(RemoteEditor::Devin),
            _ => Self::ALL.into_iter().find(|editor| editor.key() == key),
        }
    }

    pub(crate) fn is_builtin(self) -> bool {
        Self::BUILTINS.contains(&self)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            RemoteEditor::GrokBuild => "Grok Build",
            RemoteEditor::VsCode => "VS Code",
            RemoteEditor::VsCodeInsiders => "VS Code Insiders",
            RemoteEditor::Zed => "Zed",
            RemoteEditor::Devin => "Devin",
            RemoteEditor::Antigravity => "Antigravity",
            RemoteEditor::Custom => "Custom editor",
        }
    }

    pub(crate) fn localized_name(self) -> SharedString {
        match self {
            RemoteEditor::Custom => crate::i18n::tr("settings.general.editor.custom"),
            _ => SharedString::from(self.name()),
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
            RemoteEditor::GrokBuild => {
                Some(format!("cursor://vscode-remote/ssh-remote+{}{encoded_path}{suffix}", encode_uri_host(host)))
            }
            RemoteEditor::VsCode => {
                Some(format!("vscode://vscode-remote/ssh-remote+{}{encoded_path}{suffix}", encode_uri_host(host)))
            }
            RemoteEditor::VsCodeInsiders => Some(format!(
                "vscode-insiders://vscode-remote/ssh-remote+{}{encoded_path}{suffix}",
                encode_uri_host(host)
            )),
            RemoteEditor::Zed => Some(format!("zed://ssh/{}{encoded_path}{suffix}", encode_uri_host(host))),
            RemoteEditor::Devin => {
                Some(format!("devin://vscode-remote/ssh-remote+{}{encoded_path}{suffix}", encode_uri_host(host)))
            }
            RemoteEditor::Antigravity => {
                Some(format!("antigravity://vscode-remote/ssh-remote+{}{encoded_path}{suffix}", encode_uri_host(host)))
            }
            RemoteEditor::Custom => None,
        }
    }
}

/// Builds a remote-SSH URI from a user-supplied URI template or bare scheme name.
///
/// Accepts either a full template containing `{host}`, `{path}`, and optional `{line}` tokens
/// (for example `vscodium://vscode-remote/ssh-remote+{host}{path}{line}` or
/// `zed://ssh/{host}{path}{line}`), or a bare scheme name like `vscodium` / `windsurf://` which
/// expands to the standard VS Code remote-SSH URI format.
pub(crate) fn custom_ssh_uri(template: &str, ssh_host: &str, remote_path: &str, line: Option<u32>) -> Option<String> {
    let raw = template.trim();
    let host = ssh_host.trim();
    let path = remote_path.trim();
    if raw.is_empty() || host.is_empty() || !path.starts_with('/') {
        return None;
    }
    let encoded_host = encode_uri_host(host);
    let encoded_path = encode_uri_path(path);
    let suffix = line.map(|l| format!(":{l}")).unwrap_or_default();
    if let Some(scheme) = bare_uri_scheme(raw) {
        return Some(format!("{scheme}://vscode-remote/ssh-remote+{encoded_host}{encoded_path}{suffix}"));
    }
    if !raw.contains("://") {
        return None;
    }
    let has_line = raw.contains("{line}");
    let mut uri = raw.replace("{host}", &encoded_host).replace("{path}", &encoded_path).replace("{line}", &suffix);
    if !has_line && !suffix.is_empty() {
        uri.push_str(&suffix);
    }
    Some(uri)
}

fn bare_uri_scheme(raw: &str) -> Option<&str> {
    let scheme = raw.strip_suffix("://").unwrap_or(raw);
    if !scheme.is_empty()
        && !scheme.contains("://")
        && scheme.bytes().next().is_some_and(|b| b.is_ascii_alphabetic())
        && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        Some(scheme)
    } else {
        None
    }
}

/// Returns the built-in editors detected on this desktop computer, cached for the session.
pub(crate) fn detected_remote_editors() -> &'static [RemoteEditor] {
    static DETECTED: OnceLock<Vec<RemoteEditor>> = OnceLock::new();
    DETECTED.get_or_init(detect_installed_editors)
}

fn detect_installed_editors() -> Vec<RemoteEditor> {
    RemoteEditor::BUILTINS.into_iter().filter(|&editor| is_editor_installed(editor)).collect()
}

fn is_editor_installed(editor: RemoteEditor) -> bool {
    #[cfg(target_os = "macos")]
    {
        let (apps, bins): (&[&str], &[&str]) = match editor {
            RemoteEditor::GrokBuild => (&["Grok Build.app", "Cursor.app"], &["grok-build", "cursor"]),
            RemoteEditor::VsCode => (&["Visual Studio Code.app"], &["code"]),
            RemoteEditor::VsCodeInsiders => (&["Visual Studio Code - Insiders.app"], &["code-insiders"]),
            RemoteEditor::Zed => (&["Zed.app", "Zed Preview.app"], &["zed"]),
            RemoteEditor::Devin => (&["Devin.app", "Devin Desktop.app", "Windsurf.app"], &["devin", "windsurf"]),
            RemoteEditor::Antigravity => (&["Antigravity.app"], &["antigravity"]),
            RemoteEditor::Custom => return false,
        };
        let home_apps = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Applications"));
        for app in apps {
            if Path::new("/Applications").join(app).exists() {
                return true;
            }
            if let Some(dir) = &home_apps
                && dir.join(app).exists()
            {
                return true;
            }
        }
        bins.iter().any(|bin| command_in_path(bin))
    }

    #[cfg(target_os = "windows")]
    {
        let (rel_exes, bins): (&[&str], &[&str]) = match editor {
            RemoteEditor::GrokBuild => {
                (&["Grok Build\\Grok Build.exe", "cursor\\Cursor.exe", "Cursor\\Cursor.exe"], &["grok-build", "cursor"])
            }
            RemoteEditor::VsCode => (&["Microsoft VS Code\\Code.exe"], &["code"]),
            RemoteEditor::VsCodeInsiders => (&["Microsoft VS Code Insiders\\Code - Insiders.exe"], &["code-insiders"]),
            RemoteEditor::Zed => (&["Zed\\Zed.exe"], &["zed"]),
            RemoteEditor::Devin => (
                &["Devin\\Devin.exe", "Devin Desktop\\Devin Desktop.exe", "Windsurf\\Windsurf.exe"],
                &["devin", "windsurf"],
            ),
            RemoteEditor::Antigravity => (&["Antigravity\\Antigravity.exe"], &["antigravity"]),
            RemoteEditor::Custom => return false,
        };
        let mut roots = Vec::new();
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(local);
            roots.push(local.join("Programs"));
            roots.push(local);
        }
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            roots.push(PathBuf::from(pf));
        }
        for root in &roots {
            for rel in rel_exes {
                if root.join(rel).exists() {
                    return true;
                }
            }
        }
        bins.iter().any(|bin| command_in_path(bin))
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let (bins, desktops): (&[&str], &[&str]) = match editor {
            RemoteEditor::GrokBuild => (&["grok-build", "cursor"], &["grok-build.desktop", "cursor.desktop"]),
            RemoteEditor::VsCode => (&["code"], &["code.desktop"]),
            RemoteEditor::VsCodeInsiders => (&["code-insiders"], &["code-insiders.desktop"]),
            RemoteEditor::Zed => (&["zed", "zeditor"], &["dev.zed.Zed.desktop", "zed.desktop"]),
            RemoteEditor::Devin => (&["devin", "windsurf"], &["devin.desktop", "windsurf.desktop"]),
            RemoteEditor::Antigravity => (&["antigravity"], &["antigravity.desktop"]),
            RemoteEditor::Custom => return false,
        };
        if bins.iter().any(|bin| command_in_path(bin)) {
            return true;
        }
        let home_apps = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/applications"));
        for desktop in desktops {
            if Path::new("/usr/share/applications").join(desktop).exists() {
                return true;
            }
            if let Some(dir) = &home_apps
                && dir.join(desktop).exists()
            {
                return true;
            }
        }
        false
    }
}

fn command_in_path(name: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    #[cfg(target_os = "windows")]
    let exts = ["", ".exe", ".cmd", ".bat"];
    #[cfg(not(target_os = "windows"))]
    let exts = [""];
    for dir in std::env::split_paths(&paths) {
        for ext in exts {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return true;
            }
        }
    }
    false
}

/// Inspects a manually picked application or executable path and returns `(display_name, ssh_uri_template)`.
pub(crate) fn inspect_editor_app(path: &Path) -> (String, String) {
    let raw_str = path.to_string_lossy();
    let leaf = raw_str.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("");
    let raw_name = Path::new(leaf)
        .file_stem()
        .or_else(|| Path::new(leaf).file_name())
        .map(|s| s.to_string_lossy().trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Custom editor".to_owned());

    // On macOS, inspect Info.plist inside `.app` bundles to find the registered URL scheme.
    if let Some(scheme) = plist_url_scheme(path) {
        return (raw_name, template_for_scheme(&scheme));
    }

    let lower = raw_name.to_lowercase();
    let scheme = if lower.contains("cursor") || lower.contains("grok build") || lower == "grok-build" {
        "cursor".to_owned()
    } else if lower.contains("insiders") {
        "vscode-insiders".to_owned()
    } else if lower.contains("visual studio code") || lower == "code" || lower == "vscode" {
        "vscode".to_owned()
    } else if lower.contains("zed") {
        "zed".to_owned()
    } else if lower.contains("windsurf") {
        "windsurf".to_owned()
    } else if lower.contains("devin") {
        "devin".to_owned()
    } else if lower.contains("antigravity") {
        "antigravity".to_owned()
    } else if lower.contains("vscodium") || lower == "codium" {
        "vscodium".to_owned()
    } else if lower.contains("trae") {
        "trae".to_owned()
    } else if lower.contains("kiro") {
        "kiro".to_owned()
    } else if lower.contains("positron") {
        "positron".to_owned()
    } else {
        let slug: String = lower.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
        if slug.is_empty() { "vscode".to_owned() } else { slug }
    };
    (raw_name, template_for_scheme(&scheme))
}

fn template_for_scheme(scheme: &str) -> String {
    if scheme.eq_ignore_ascii_case("zed") {
        "zed://ssh/{host}{path}{line}".to_owned()
    } else {
        format!("{scheme}://vscode-remote/ssh-remote+{{host}}{{path}}{{line}}")
    }
}

fn plist_url_scheme(app_path: &Path) -> Option<String> {
    let plist_path = app_path.join("Contents").join("Info.plist");
    let content = std::fs::read_to_string(plist_path).ok()?;
    extract_plist_url_scheme(&content)
}

fn extract_plist_url_scheme(plist: &str) -> Option<String> {
    let marker = "<key>CFBundleURLSchemes</key>";
    let mut rest = plist;
    while let Some(idx) = rest.find(marker) {
        let after = &rest[idx + marker.len()..];
        let arr_start = after.find("<array>")?;
        let arr = &after[arr_start + "<array>".len()..];
        let arr_end = arr.find("</array>")?;
        let mut body = &arr[..arr_end];
        while let Some(s_start) = body.find("<string>") {
            let after_s = &body[s_start + "<string>".len()..];
            let Some(s_end) = after_s.find("</string>") else {
                break;
            };
            let scheme = after_s[..s_end].trim();
            if !scheme.is_empty()
                && !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https" | "file" | "mailto")
                && bare_uri_scheme(scheme).is_some()
            {
                return Some(scheme.to_owned());
            }
            body = &after_s[s_end + "</string>".len()..];
        }
        rest = &arr[arr_end + "</array>".len()..];
    }
    None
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

/// Whether this desktop runs a local `icebowd` host or works as a client to paired computers.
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

/// In-app text scale override; `System` follows the OS text size setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum TextSize {
    #[default]
    System,
    Compact,
    Default,
    Large,
    Larger,
}

impl TextSize {
    pub(crate) const ALL: [TextSize; 5] =
        [TextSize::System, TextSize::Compact, TextSize::Default, TextSize::Large, TextSize::Larger];

    pub(crate) fn key(self) -> &'static str {
        match self {
            TextSize::System => "system",
            TextSize::Compact => "compact",
            TextSize::Default => "default",
            TextSize::Large => "large",
            TextSize::Larger => "larger",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|size| size.key() == key)
    }

    #[allow(dead_code)]
    pub(crate) fn name(self) -> &'static str {
        match self {
            TextSize::System => "Auto",
            TextSize::Compact => "Small",
            TextSize::Default => "Default",
            TextSize::Large => "Large",
            TextSize::Larger => "Larger",
        }
    }

    pub(crate) fn label_key(self) -> &'static str {
        match self {
            TextSize::System => "settings.appearance.text_size.auto",
            TextSize::Compact => "settings.appearance.text_size.small",
            TextSize::Default => "settings.appearance.text_size.default",
            TextSize::Large => "settings.appearance.text_size.large",
            TextSize::Larger => "settings.appearance.text_size.larger",
        }
    }

    pub(crate) fn scale(self) -> Option<f32> {
        match self {
            TextSize::System => None,
            TextSize::Compact => Some(0.9),
            TextSize::Default => Some(1.0),
            TextSize::Large => Some(1.12),
            TextSize::Larger => Some(1.25),
        }
    }
}

/// Reactive bridge so `ui::tokens` can follow the `system_accent` preference without coupling to `Desk`.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct SystemAccentState(bool);

pub(crate) fn system_accent_enabled() -> bool {
    try_global::<SystemAccentState>().is_some_and(|sig| sig.get().0)
}

fn publish_system_accent(on: bool) {
    if let Some(sig) = try_global::<SystemAccentState>()
        && sig.get_untracked().0 != on
    {
        sig.set(SystemAccentState(on));
    }
}

/// Reactive bridge so built-in Terminal and Rex views follow the `terminal_cursor_blink`
/// preference without threading `Desk` through every terminal helper.
#[derive(Clone, Copy, PartialEq, Eq)]
struct TerminalCursorBlinkState(bool);

impl Default for TerminalCursorBlinkState {
    fn default() -> Self {
        Self(true)
    }
}

pub(crate) fn terminal_cursor_blink() -> nsh_base::TerminalCursorBlink {
    let on = try_global::<TerminalCursorBlinkState>().is_none_or(|sig| sig.get().0);
    if on { nsh_base::TerminalCursorBlink::On } else { nsh_base::TerminalCursorBlink::Off }
}

fn publish_terminal_cursor_blink(on: bool) {
    if let Some(sig) = try_global::<TerminalCursorBlinkState>()
        && sig.get_untracked().0 != on
    {
        sig.set(TerminalCursorBlinkState(on));
    }
}

/// Reactive bridge so the mobile terminal key bar follows the optional `terminal_cmd_key`
/// preference without threading `Desk` through every terminal helper.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct TerminalCmdKeyState(bool);

pub(crate) fn terminal_cmd_key() -> bool {
    try_global::<TerminalCmdKeyState>().is_some_and(|sig| sig.get().0)
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn set_terminal_cmd_key_for_test(on: bool) {
    publish_terminal_cmd_key(on);
}

fn publish_terminal_cmd_key(on: bool) {
    if let Some(sig) = try_global::<TerminalCmdKeyState>()
        && sig.get_untracked().0 != on
    {
        sig.set(TerminalCmdKeyState(on));
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Chosen {
    look: Appearance,
    icon: AppIcon,
    language: AppLanguage,
    text_size: TextSize,
    system_accent: bool,
    palette: Palette,
    fonts: Fonts,
    backdrop: Option<Backdrop>,
    pinned: Vec<(String, String)>,
    stage_width: Option<f32>,
    /// The one repository the pull requests and issues were last listed of, else all.
    github_repo: Option<String>,
    stage_split: Option<f32>,
    tray_icon: bool,
    local_host: Option<LocalHost>,
    recognizer: Option<RecognizerKey>,
    recognizer_computer: String,
    remote_editor: Option<RemoteEditor>,
    custom_editor_name: String,
    custom_editor_uri: String,
    ssh_hosts: HashMap<String, String>,
    preview_tunnels: bool,
    muted: Vec<String>,
    notifications: bool,
    quota_strip: bool,
    terminal_cursor_blink: bool,
    terminal_cmd_key: bool,
    spell_check: bool,
    /// The steps of setting Icebow up done or passed by.
    welcomed: Vec<String>,
    proxy_mode: ProxyMode,
    proxy_url: String,
    proxy_no_proxy: String,
    sidecar_panes: HashMap<(PathBuf, String), SavedSidecarPane>,
    /// Whether Icebow's own updates are downloaded and installed without asking.
    updates_auto: bool,
    /// The version of Icebow the person chose not to be offered again.
    updates_skipped: String,
    /// The version of Icebow whose news the person has been shown.
    seen_version: String,
    /// The agents picked to send to, the last one first, each with the model it was last asked for.
    sent_to: Vec<(String, Option<String>)>,
}

impl Default for Chosen {
    fn default() -> Self {
        Self {
            look: Appearance::default(),
            icon: AppIcon::default(),
            language: AppLanguage::default(),
            text_size: TextSize::default(),
            system_accent: false,
            palette: Palette::default(),
            fonts: Fonts::default(),
            backdrop: None,
            pinned: Vec::new(),
            stage_width: None,
            github_repo: None,
            stage_split: None,
            tray_icon: true,
            local_host: None,
            recognizer: None,
            recognizer_computer: String::new(),
            remote_editor: None,
            custom_editor_name: String::new(),
            custom_editor_uri: String::new(),
            ssh_hosts: HashMap::new(),
            preview_tunnels: true,
            muted: Vec::new(),
            notifications: true,
            quota_strip: true,
            terminal_cursor_blink: true,
            terminal_cmd_key: false,
            spell_check: true,
            welcomed: Vec::new(),
            proxy_mode: ProxyMode::System,
            proxy_url: String::new(),
            proxy_no_proxy: String::new(),
            sidecar_panes: HashMap::new(),
            updates_auto: false,
            updates_skipped: String::new(),
            seen_version: String::new(),
            sent_to: Vec::new(),
        }
    }
}

impl Chosen {
    fn read(folder: &Path) -> Self {
        let file = files::read(&folder.join("prefs")).unwrap_or_default();
        let file = String::from_utf8_lossy(&file);
        let mut chosen = Self::default();
        for (key, value) in file.lines().filter_map(|line| line.split_once('=')) {
            match (key.trim(), value.trim()) {
                (LOOK, "light") => chosen.look = Appearance::Light,
                (LOOK, "dark") => chosen.look = Appearance::Dark,
                (ICON, icon) => chosen.icon = AppIcon::from_key(icon).unwrap_or_default(),
                (LANGUAGE, lang) => chosen.language = AppLanguage::from_key(lang).unwrap_or_default(),
                (TEXT_SIZE, size) => chosen.text_size = TextSize::from_key(size).unwrap_or_default(),
                (SYSTEM_ACCENT, "on" | "true" | "1") => chosen.system_accent = true,
                (SYSTEM_ACCENT, "off" | "false" | "0") => chosen.system_accent = false,
                (PALETTE, palette) => chosen.palette = Palette::from_key(palette).unwrap_or_default(),
                (FONT_LATIN, font) => chosen.fonts.latin = LatinFont::from_key(font),
                (FONT_CJK, font) => chosen.fonts.cjk = clean_family(font),
                (FONT_MONO, font) => chosen.fonts.mono = clean_family(font),
                (BACKDROP, line) => chosen.backdrop = Backdrop::read(folder, line),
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
                (GITHUB_REPO, repo) if !repo.is_empty() => chosen.github_repo = Some(repo.to_owned()),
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
                (LOCAL_HOST, "ask") => chosen.local_host = Some(LocalHost::Ask),
                (LOCAL_HOST, "off" | "false" | "0") => chosen.local_host = Some(LocalHost::Off),
                (LOCAL_HOST, "on" | "true" | "1") => chosen.local_host = Some(LocalHost::On),
                (REMOTE_EDITOR, editor) => chosen.remote_editor = RemoteEditor::from_key(editor),
                (REMOTE_EDITOR_NAME, name) => chosen.custom_editor_name = name.to_owned(),
                (REMOTE_EDITOR_URI, uri) => chosen.custom_editor_uri = uri.to_owned(),
                (SPEECH_RECOGNIZER, key) => chosen.recognizer = RecognizerKey::from_key(key),
                (SPEECH_COMPUTER, host_id) => chosen.recognizer_computer = host_id.trim().to_owned(),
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
                (TERMINAL_CURSOR_BLINK, "off" | "false" | "0") => chosen.terminal_cursor_blink = false,
                (TERMINAL_CURSOR_BLINK, "on" | "true" | "1") => chosen.terminal_cursor_blink = true,
                (TERMINAL_CMD_KEY, "off" | "false" | "0") => chosen.terminal_cmd_key = false,
                (TERMINAL_CMD_KEY, "on" | "true" | "1") => chosen.terminal_cmd_key = true,
                (SPELL_CHECK, "off" | "false" | "0") => chosen.spell_check = false,
                (SPELL_CHECK, "on" | "true" | "1") => chosen.spell_check = true,
                (WELCOMED, steps) => {
                    chosen.welcomed =
                        steps.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect();
                }
                (MUTED, key) if !key.is_empty() && !chosen.muted.iter().any(|existing| existing == key) => {
                    chosen.muted.push(key.to_owned());
                }
                (PROXY_MODE, mode) => {
                    if let Some(parsed) = ProxyMode::parse(mode) {
                        chosen.proxy_mode = parsed;
                    }
                }
                (PROXY_URL, url) => {
                    if let Ok(valid) = ProxySettings::validate_url(url) {
                        chosen.proxy_url = valid;
                    }
                }
                (PROXY_NO_PROXY, no_proxy) => {
                    chosen.proxy_no_proxy = ProxySettings::normalize_no_proxy(no_proxy);
                }
                (UPDATES_AUTO, on) => chosen.updates_auto = matches!(on, "on" | "true" | "1"),
                (UPDATES_SKIPPED, version) => chosen.updates_skipped = version.to_owned(),
                (SEEN_VERSION, version) => chosen.seen_version = version.to_owned(),
                (SENT_TO, line) => {
                    let (agent, model) = line.split_once('\t').unwrap_or((line, ""));
                    if !agent.is_empty() && !chosen.sent_to.iter().any(|(known, _)| known == agent) {
                        chosen.sent_to.push((agent.to_owned(), (!model.is_empty()).then(|| model.to_owned())));
                    }
                }
                (SIDECAR_PANE, raw) => {
                    let mut parts = raw.split('\t');
                    if let (Some(parent_home), Some(parent_id), Some(open_raw)) =
                        (parts.next(), parts.next(), parts.next())
                        && !parent_home.is_empty()
                        && !parent_id.is_empty()
                    {
                        let open = match open_raw {
                            "1" | "on" | "true" => Some(true),
                            "0" | "off" | "false" => Some(false),
                            _ => None,
                        };
                        if let Some(open) = open {
                            let focused = match (parts.next(), parts.next()) {
                                (Some(sh), Some(sid)) if !sh.is_empty() && !sid.is_empty() => {
                                    Some((PathBuf::from(sh), sid.to_owned()))
                                }
                                _ => None,
                            };
                            chosen.sidecar_panes.insert(
                                (PathBuf::from(parent_home), parent_id.to_owned()),
                                SavedSidecarPane { open, focused },
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        chosen
    }

    fn write(&self, folder: &Path) {
        fn clean_line(s: &str) -> String {
            s.chars().filter(|&c| !matches!(c, '\n' | '\r')).collect()
        }
        fn clean_cell(s: &str) -> String {
            s.chars().filter(|&c| !matches!(c, '\n' | '\r' | '\t')).collect()
        }
        let mut out = format!("{LOOK}={}\n{ICON}={}\n", named(self.look), self.icon.key());
        if self.language != AppLanguage::System {
            out.push_str(&format!("{LANGUAGE}={}\n", self.language.key()));
        }
        if self.text_size != TextSize::System {
            out.push_str(&format!("{TEXT_SIZE}={}\n", self.text_size.key()));
        }
        if self.system_accent {
            out.push_str(&format!("{SYSTEM_ACCENT}=on\n"));
        }
        if self.palette != Palette::default() {
            out.push_str(&format!("{PALETTE}={}\n", self.palette.key()));
        }
        let fonts = self.fonts.clone().cleaned();
        if fonts.latin != LatinFont::Own {
            out.push_str(&format!("{FONT_LATIN}={}\n", fonts.latin.key()));
        }
        if let Some(cjk) = &fonts.cjk {
            out.push_str(&format!("{FONT_CJK}={cjk}\n"));
        }
        if let Some(mono) = &fonts.mono {
            out.push_str(&format!("{FONT_MONO}={mono}\n"));
        }
        if let Some(line) = self.backdrop.as_ref().and_then(Backdrop::line) {
            out.push_str(&format!("{BACKDROP}={line}\n"));
        }
        for (agent, model) in &self.pinned {
            out.push_str(&format!("{PIN}={}\t{}\n", clean_cell(agent), clean_cell(model)));
        }
        if let Some(width) = self.stage_width {
            out.push_str(&format!("{STAGE_WIDTH}={}\n", width.round() as u32));
        }
        if let Some(repo) = &self.github_repo {
            out.push_str(&format!("{GITHUB_REPO}={}\n", clean_line(repo)));
        }
        if let Some(ratio) = self.stage_split {
            out.push_str(&format!("{STAGE_SPLIT}={ratio:.2}\n"));
        }
        if !self.tray_icon {
            out.push_str(&format!("{TRAY}=off\n"));
        }
        if let Some(mode) = self.local_host {
            let value = match mode {
                LocalHost::Ask => "ask",
                LocalHost::On => "on",
                LocalHost::Off => "off",
            };
            out.push_str(&format!("{LOCAL_HOST}={value}\n"));
        }
        if let Some(editor) = self.remote_editor {
            out.push_str(&format!("{REMOTE_EDITOR}={}\n", editor.key()));
        }
        if !self.custom_editor_name.trim().is_empty() {
            out.push_str(&format!("{REMOTE_EDITOR_NAME}={}\n", clean_line(self.custom_editor_name.trim())));
        }
        if !self.custom_editor_uri.trim().is_empty() {
            out.push_str(&format!("{REMOTE_EDITOR_URI}={}\n", clean_line(self.custom_editor_uri.trim())));
        }
        if let Some(recognizer) = &self.recognizer {
            out.push_str(&format!("{SPEECH_RECOGNIZER}={recognizer}\n"));
        }
        if !self.recognizer_computer.is_empty() {
            out.push_str(&format!("{SPEECH_COMPUTER}={}\n", clean_line(&self.recognizer_computer)));
        }
        let mut ssh: Vec<(&String, &String)> = self.ssh_hosts.iter().collect();
        ssh.sort_by(|a, b| a.0.cmp(b.0));
        for (host_id, target) in ssh {
            out.push_str(&format!("{SSH_HOST}={}\t{}\n", clean_cell(host_id), clean_cell(target)));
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
        if !self.terminal_cursor_blink {
            out.push_str(&format!("{TERMINAL_CURSOR_BLINK}=off\n"));
        }
        if self.terminal_cmd_key {
            out.push_str(&format!("{TERMINAL_CMD_KEY}=on\n"));
        }
        if !self.spell_check {
            out.push_str(&format!("{SPELL_CHECK}=off\n"));
        }
        let welcomed: Vec<String> =
            self.welcomed.iter().map(|s| s.chars().filter(|&c| !matches!(c, '\n' | '\r' | ',')).collect()).collect();
        out.push_str(&format!("{WELCOMED}={}\n", welcomed.join(",")));
        for key in &self.muted {
            out.push_str(&format!("{MUTED}={}\n", clean_line(key)));
        }
        if !self.proxy_mode.is_system() {
            out.push_str(&format!("{PROXY_MODE}={}\n", self.proxy_mode.as_str()));
        }
        if !self.proxy_url.trim().is_empty() {
            out.push_str(&format!("{PROXY_URL}={}\n", clean_line(self.proxy_url.trim())));
        }
        if !self.proxy_no_proxy.trim().is_empty() {
            out.push_str(&format!("{PROXY_NO_PROXY}={}\n", clean_line(self.proxy_no_proxy.trim())));
        }
        if self.updates_auto {
            out.push_str(&format!("{UPDATES_AUTO}=on\n"));
        }
        for (key, version) in [(UPDATES_SKIPPED, &self.updates_skipped), (SEEN_VERSION, &self.seen_version)] {
            if !version.trim().is_empty() {
                out.push_str(&format!("{key}={}\n", clean_line(version.trim())));
            }
        }
        for (agent, model) in &self.sent_to {
            let model = model.as_deref().map(|model| format!("\t{}", clean_cell(model))).unwrap_or_default();
            out.push_str(&format!("{SENT_TO}={}{model}\n", clean_cell(agent)));
        }
        let mut panes: Vec<(&(PathBuf, String), &SavedSidecarPane)> = self.sidecar_panes.iter().collect();
        panes.sort_by(|a, b| a.0.cmp(b.0));
        for ((parent_home, parent_id), pane) in panes {
            let parent_home = clean_cell(&parent_home.to_string_lossy());
            let parent_id = clean_cell(parent_id);
            if parent_home.is_empty() || parent_id.is_empty() {
                continue;
            }
            let open = if pane.open { "1" } else { "0" };
            if let Some((sidecar_home, sidecar_id)) = &pane.focused {
                let sidecar_home = clean_cell(&sidecar_home.to_string_lossy());
                let sidecar_id = clean_cell(sidecar_id);
                if !sidecar_home.is_empty() && !sidecar_id.is_empty() {
                    out.push_str(&format!(
                        "{SIDECAR_PANE}={parent_home}\t{parent_id}\t{open}\t{sidecar_home}\t{sidecar_id}\n"
                    ));
                    continue;
                }
            }
            out.push_str(&format!("{SIDECAR_PANE}={parent_home}\t{parent_id}\t{open}\n"));
        }
        let _ = files::keep(&folder.join("prefs"), out.as_bytes(), Lasts::ForGood);
    }

    fn proxy(&self) -> ProxySettings {
        ProxySettings { mode: self.proxy_mode, url: self.proxy_url.clone(), no_proxy: self.proxy_no_proxy.clone() }
    }
}

/// The app icon people chose; presence shows it on the system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum AppIcon {
    #[default]
    Glacier,
    Midnight,
    Frost,
    Obsidian,
}

impl AppIcon {
    pub(crate) const ALL: [AppIcon; 4] = [AppIcon::Glacier, AppIcon::Midnight, AppIcon::Frost, AppIcon::Obsidian];

    pub(crate) fn key(self) -> &'static str {
        match self {
            AppIcon::Midnight => "midnight",
            AppIcon::Frost => "frost",
            AppIcon::Glacier => "glacier",
            AppIcon::Obsidian => "obsidian",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|icon| icon.key() == key)
    }

    #[allow(dead_code)]
    pub(crate) fn name(self) -> &'static str {
        match self {
            AppIcon::Midnight => "Midnight",
            AppIcon::Frost => "Frost",
            AppIcon::Glacier => "Glacier",
            AppIcon::Obsidian => "Obsidian",
        }
    }

    pub(crate) fn label_key(self) -> &'static str {
        match self {
            AppIcon::Midnight => "settings.appearance.icon.midnight",
            AppIcon::Frost => "settings.appearance.icon.frost",
            AppIcon::Glacier => "settings.appearance.icon.glacier",
            AppIcon::Obsidian => "settings.appearance.icon.obsidian",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Prefs {
    chosen: Signal<Chosen>,
    folder: Stored<PathBuf>,
    isolated: bool,
}

impl Prefs {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn start(folder: PathBuf) -> Self {
        Self::start_with(folder, false)
    }

    pub(crate) fn start_with(folder: PathBuf, isolated: bool) -> Self {
        let mut chosen = Chosen::read(&folder);
        // Saving the seen version creates prefs, which otherwise identifies a legacy local install.
        if resolve_local_host(&folder, chosen.local_host) == LocalHost::Ask {
            chosen.local_host = Some(LocalHost::Ask);
        }
        set_color_scheme(chosen.look);
        i18n::apply_language(chosen.language, isolated);
        set_font_scale(chosen.text_size.scale());
        publish_system_accent(chosen.system_accent);
        palette::publish(chosen.palette);
        fonts::publish(chosen.fonts.clone());
        backdrop::publish(chosen.backdrop.clone());
        publish_terminal_cursor_blink(chosen.terminal_cursor_blink);
        publish_terminal_cmd_key(chosen.terminal_cmd_key);
        if !isolated {
            icebow_link::set_proxy(chosen.proxy());
        }
        Self { chosen: signal(chosen), folder: stored(folder), isolated }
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

    pub(crate) fn language(&self) -> AppLanguage {
        self.chosen.with(|chosen| chosen.language)
    }

    pub(crate) fn set_language(&self, language: AppLanguage) {
        i18n::apply_language(language, self.isolated);
        self.keep(|chosen| chosen.language = language);
    }

    pub(crate) fn text_size(&self) -> TextSize {
        self.chosen.with(|chosen| chosen.text_size)
    }

    pub(crate) fn set_text_size(&self, size: TextSize) {
        set_font_scale(size.scale());
        self.keep(|chosen| chosen.text_size = size);
    }

    pub(crate) fn system_accent(&self) -> bool {
        self.chosen.with(|chosen| chosen.system_accent)
    }

    pub(crate) fn set_system_accent(&self, on: bool) {
        publish_system_accent(on);
        self.keep(|chosen| chosen.system_accent = on);
    }

    pub(crate) fn palette(&self) -> Palette {
        self.chosen.with(|chosen| chosen.palette)
    }

    pub(crate) fn set_palette(&self, palette: Palette) {
        palette::publish(palette);
        self.keep(|chosen| chosen.palette = palette);
    }

    pub(crate) fn fonts(&self) -> Fonts {
        self.chosen.with(|chosen| chosen.fonts.clone())
    }

    pub(crate) fn set_fonts(&self, fonts: Fonts) {
        let fonts = fonts.cleaned();
        fonts::publish(fonts.clone());
        self.keep(|chosen| chosen.fonts = fonts);
    }

    pub(crate) fn backdrop(&self) -> Option<Backdrop> {
        self.chosen.with(|chosen| chosen.backdrop.clone())
    }

    /// Where a picture to have behind the app is kept, for [`Backdrop::kept`].
    pub(crate) fn backdrop_folder(&self) -> PathBuf {
        self.folder.get()
    }

    /// Puts `backdrop` behind the app, or nothing, and forgets the picture there before.
    pub(crate) fn set_backdrop(&self, backdrop: Option<Backdrop>) {
        let before = self.chosen.with_untracked(|chosen| chosen.backdrop.clone());
        backdrop::publish(backdrop.clone());
        let now = backdrop.as_ref().map(|now| now.picture.clone());
        self.keep(|chosen| chosen.backdrop = backdrop);
        if let Some(before) = before.filter(|before| Some(&before.picture) != now.as_ref()) {
            let _ = std::fs::remove_file(before.picture);
        }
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

    pub(crate) fn github_repo(&self) -> Option<String> {
        self.chosen.with(|chosen| chosen.github_repo.clone())
    }

    pub(crate) fn set_github_repo(&self, repo: Option<String>) {
        self.keep(|chosen| chosen.github_repo = repo);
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

    pub(crate) fn spell_check(&self) -> bool {
        self.chosen.with(|chosen| chosen.spell_check)
    }

    pub(crate) fn set_spell_check(&self, on: bool) {
        self.keep(|chosen| chosen.spell_check = on);
    }

    pub(crate) fn local_host(&self) -> LocalHost {
        let explicit = self.chosen.with(|chosen| chosen.local_host);
        self.folder.with(|folder| resolve_local_host(folder, explicit))
    }

    pub(crate) fn set_local_host(&self, on: bool) {
        self.keep(|chosen| chosen.local_host = Some(if on { LocalHost::On } else { LocalHost::Off }));
    }

    /// The recognizer of a plugin that makes out what is dictated here, or none for the device's own.
    pub(crate) fn recognizer(&self) -> Option<RecognizerKey> {
        self.chosen.with(|chosen| chosen.recognizer.clone())
    }

    /// Has `recognizer` make out what is dictated here, on whichever computer has it.
    pub(crate) fn set_recognizer(&self, recognizer: Option<RecognizerKey>) {
        self.keep(|chosen| {
            chosen.recognizer = recognizer;
            chosen.recognizer_computer = String::new();
        });
    }

    /// The host id of the only computer whose recognizer is used, or empty for any that has it.
    pub(crate) fn recognizer_computer(&self) -> String {
        self.chosen.with(|chosen| chosen.recognizer_computer.clone())
    }

    pub(crate) fn set_recognizer_computer(&self, host_id: &str) {
        self.keep(|chosen| chosen.recognizer_computer = host_id.trim().to_owned());
    }

    pub(crate) fn remote_editor(&self) -> Option<RemoteEditor> {
        self.chosen.with(|chosen| chosen.remote_editor.or_else(|| detected_remote_editors().first().copied()))
    }

    pub(crate) fn saved_remote_editor(&self) -> Option<RemoteEditor> {
        self.chosen.with(|chosen| chosen.remote_editor)
    }

    /// Has `editor` open what is on paired computers or, with none, the first one found.
    pub(crate) fn set_remote_editor(&self, editor: Option<RemoteEditor>) {
        self.keep(|chosen| chosen.remote_editor = editor);
    }

    pub(crate) fn custom_editor_name(&self) -> String {
        self.chosen.with(|chosen| chosen.custom_editor_name.clone())
    }

    pub(crate) fn custom_editor_uri(&self) -> String {
        self.chosen.with(|chosen| chosen.custom_editor_uri.clone())
    }

    pub(crate) fn set_custom_editor(&self, name: &str, uri: &str) {
        let name = name.trim().to_owned();
        let uri = uri.trim().to_owned();
        self.keep(|chosen| {
            chosen.custom_editor_name = name;
            chosen.custom_editor_uri = uri;
            chosen.remote_editor = Some(RemoteEditor::Custom);
        });
    }

    pub(crate) fn remote_editor_name(&self) -> String {
        match self.remote_editor() {
            Some(RemoteEditor::Custom) => {
                let custom = self.custom_editor_name();
                if !custom.trim().is_empty() {
                    return custom;
                }
                RemoteEditor::Custom.name().to_owned()
            }
            Some(editor) => editor.name().to_owned(),
            None => String::new(),
        }
    }

    pub(crate) fn remote_editor_ssh_uri(&self, ssh_host: &str, remote_path: &str, line: Option<u32>) -> Option<String> {
        match self.remote_editor()? {
            RemoteEditor::Custom => {
                let template = self.custom_editor_uri();
                custom_ssh_uri(&template, ssh_host, remote_path, line)
            }
            editor => editor.ssh_uri(ssh_host, remote_path, line),
        }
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
        !IN_BROWSER && self.chosen.with(|chosen| chosen.preview_tunnels)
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

    /// Whether Icebow's own updates are downloaded and installed without asking.
    pub(crate) fn updates_auto(&self) -> bool {
        self.chosen.with(|chosen| chosen.updates_auto)
    }

    pub(crate) fn set_updates_auto(&self, on: bool) {
        self.keep(|chosen| chosen.updates_auto = on);
    }

    /// The version of Icebow the person chose not to be offered again, or nothing.
    pub(crate) fn updates_skipped(&self) -> String {
        self.chosen.with(|chosen| chosen.updates_skipped.clone())
    }

    pub(crate) fn skip_update(&self, version: &str) {
        self.keep(|chosen| chosen.updates_skipped = version.to_owned());
    }

    /// The version of Icebow whose news the person has been shown, or nothing on a first run.
    pub(crate) fn seen_version(&self) -> String {
        self.chosen.with(|chosen| chosen.seen_version.clone())
    }

    pub(crate) fn set_seen_version(&self, version: &str) {
        self.keep(|chosen| chosen.seen_version = version.to_owned());
    }

    /// The agents picked to send to, the last one first, each with the model it was last asked for.
    pub(crate) fn sent_to(&self) -> Vec<(String, Option<String>)> {
        self.chosen.with(|chosen| chosen.sent_to.clone())
    }

    pub(crate) fn set_sent_to(&self, agent: &str, model: Option<&str>) {
        if agent.is_empty() {
            return;
        }
        let last = (agent.to_owned(), model.map(str::to_owned));
        self.keep(|chosen| {
            chosen.sent_to.retain(|(known, _)| *known != last.0);
            chosen.sent_to.insert(0, last);
        });
    }

    /// Whether this step of setting Icebow up is done or was passed by.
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

    pub(crate) fn terminal_cursor_blink(&self) -> bool {
        self.chosen.with(|chosen| chosen.terminal_cursor_blink)
    }

    pub(crate) fn set_terminal_cursor_blink(&self, on: bool) {
        publish_terminal_cursor_blink(on);
        self.keep(|chosen| chosen.terminal_cursor_blink = on);
    }

    pub(crate) fn terminal_cmd_key(&self) -> bool {
        self.chosen.with(|chosen| chosen.terminal_cmd_key)
    }

    pub(crate) fn set_terminal_cmd_key(&self, on: bool) {
        publish_terminal_cmd_key(on);
        self.keep(|chosen| chosen.terminal_cmd_key = on);
    }

    pub(crate) fn is_muted_for(&self, home: &std::path::Path, session_id: &str) -> bool {
        self.chosen.with(|chosen| {
            if chosen.muted.is_empty() {
                return false;
            }
            let home_str = home.to_string_lossy();
            chosen
                .muted
                .iter()
                .any(|entry| entry.split_once('\t').is_some_and(|(h, s)| s == session_id && h == home_str.as_ref()))
        })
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

    pub(crate) fn proxy(&self) -> ProxySettings {
        self.chosen.with(Chosen::proxy)
    }

    pub(crate) fn set_proxy(&self, settings: ProxySettings) -> bool {
        let clean = settings.normalized().unwrap_or(settings);
        let changed = self.chosen.with_untracked(|chosen| chosen.proxy() != clean);
        if changed {
            let saved = clean.clone();
            self.keep(|chosen| {
                chosen.proxy_mode = saved.mode;
                chosen.proxy_url = saved.url;
                chosen.proxy_no_proxy = saved.no_proxy;
            });
        }
        let link_changed = !self.isolated && icebow_link::set_proxy(clean);
        link_changed || changed
    }

    pub(crate) fn sidecar_panes(&self) -> HashMap<(PathBuf, String), SavedSidecarPane> {
        self.chosen.with_untracked(|chosen| chosen.sidecar_panes.clone())
    }

    pub(crate) fn set_sidecar_pane(&self, parent_home: PathBuf, parent_id: String, pane: Option<SavedSidecarPane>) {
        if parent_home.as_os_str().is_empty() || parent_id.is_empty() {
            return;
        }
        let key = (parent_home, parent_id);
        let unchanged = self.chosen.with_untracked(|chosen| chosen.sidecar_panes.get(&key) == pane.as_ref());
        if unchanged {
            return;
        }
        self.keep(|chosen| match pane {
            Some(entry) => {
                chosen.sidecar_panes.insert(key, entry);
            }
            None => {
                chosen.sidecar_panes.remove(&key);
            }
        });
    }

    pub(crate) fn prune_sidecar_panes(&self, remove: &[(PathBuf, String)]) {
        if remove.is_empty() {
            return;
        }
        let any_present =
            self.chosen.with_untracked(|chosen| remove.iter().any(|key| chosen.sidecar_panes.contains_key(key)));
        if !any_present {
            return;
        }
        self.keep(|chosen| {
            for key in remove {
                chosen.sidecar_panes.remove(key);
            }
        });
    }

    fn keep(&self, change: impl FnOnce(&mut Chosen)) {
        self.chosen.update(change);
        let chosen = self.chosen.get_untracked();
        self.folder.with(|folder| chosen.write(folder));
    }
}

/// Whether the person may hide the quota strip here: on a computer, a tablet or an unfolded iPhone
/// Duo (a phone with a tablet's room both ways), not on a phone, even on its side.
pub(crate) fn quota_strip_hideable() -> bool {
    let regular = || horizontal_size_class() == SizeClass::Regular && vertical_size_class() == SizeClass::Regular;
    is_desktop() || idiom() == nsh_core::platform::Idiom::Pad || regular()
}

fn resolve_local_host(folder: &Path, explicit: Option<LocalHost>) -> LocalHost {
    if cfg!(any(target_os = "ios", target_os = "android", target_arch = "wasm32"))
        || std::env::var_os("ICEBOW_REMOTE").is_some()
    {
        return LocalHost::Off;
    }
    explicit.unwrap_or_else(|| infer_local_host(folder))
}

fn infer_local_host(folder: &Path) -> LocalHost {
    if folder.join("host.key").is_file() {
        return LocalHost::On;
    }
    if icebow_link::paired(folder) {
        return LocalHost::Off;
    }
    if folder.join("prefs").is_file() || !icebow_link::others(folder).is_empty() {
        return LocalHost::On;
    }
    LocalHost::Ask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_palette_chosen_is_kept() {
        for palette in Palette::ALL {
            assert_eq!(Palette::from_key(palette.key()), Some(palette));
        }
        let folder = std::env::temp_dir().join(format!("mf-palette-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("prefs"), "palette=nord\n").unwrap();
        assert_eq!(Chosen::read(&folder).palette, Palette::Nord);
        std::fs::write(folder.join("prefs"), "palette=gone\n").unwrap();
        assert_eq!(Chosen::read(&folder).palette, Palette::Icebow);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn what_was_chosen_reads_back_and_anything_else_is_as_it_was() {
        let folder = std::env::temp_dir().join(format!("icebow-prefs-{}", std::process::id()));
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
                    language: AppLanguage::ZhHans,
                    text_size: TextSize::Large,
                    system_accent: true,
                    palette: Palette::default(),
                    fonts: Fonts {
                        latin: LatinFont::Family("Inter".into()),
                        cjk: Some("PingFang SC".into()),
                        mono: Some("Menlo".into()),
                    },
                    backdrop: None,
                    pinned,
                    stage_width: Some(460.0),
                    github_repo: Some("github.com/ada/icebow".into()),
                    stage_split: Some(0.62),
                    tray_icon: false,
                    local_host: Some(LocalHost::Off),
                    recognizer: RecognizerKey::from_key("ears:sharp"),
                    recognizer_computer: "studio-1".to_owned(),
                    remote_editor: Some(RemoteEditor::Zed),
                    custom_editor_name: "VSCodium".to_owned(),
                    custom_editor_uri: "vscodium://vscode-remote/ssh-remote+{host}{path}{line}".to_owned(),
                    ssh_hosts,
                    preview_tunnels: false,
                    muted: vec!["local\tw9".to_owned()],
                    notifications: false,
                    quota_strip: false,
                    terminal_cursor_blink: false,
                    terminal_cmd_key: true,
                    spell_check: false,
                    welcomed: vec!["agents".to_owned()],
                    proxy_mode: ProxyMode::Custom,
                    proxy_url: "http://127.0.0.1:7890".to_owned(),
                    proxy_no_proxy: "localhost,.local".to_owned(),
                    sidecar_panes: HashMap::from([
                        (
                            (PathBuf::from("/local"), "w-aaa111".to_owned()),
                            SavedSidecarPane {
                                open: true,
                                focused: Some((PathBuf::from("/local"), "w-side01".to_owned())),
                            },
                        ),
                        (
                            (PathBuf::from("/remote"), "w-bbb222".to_owned()),
                            SavedSidecarPane { open: false, focused: None },
                        ),
                    ]),
                    updates_auto: true,
                    updates_skipped: "0.3.0".to_owned(),
                    seen_version: "0.2.0".to_owned(),
                    sent_to: vec![("codex-acp".to_owned(), Some("gpt-5".to_owned())), ("agy".to_owned(), None)],
                };
                entry.write(&folder);
                assert_eq!(Chosen::read(&folder), entry);
            }
        }
        let remembered = [
            STAGE_WIDTH,
            GITHUB_REPO,
            STAGE_SPLIT,
            MUTED,
            WELCOMED,
            SIDECAR_PANE,
            UPDATES_SKIPPED,
            SEEN_VERSION,
            SENT_TO,
        ];
        for line in std::fs::read_to_string(folder.join("prefs")).unwrap().lines() {
            let (key, _) = line.split_once('=').unwrap();
            let known_as = match key {
                PIN => "pinned-model:x",
                SSH_HOST => "ssh_host:x",
                PROXY_MODE | PROXY_URL | PROXY_NO_PROXY => "app_proxy",
                key => key,
            };
            let known = remembered.contains(&key) || icebow_proto::setting(known_as).is_some();
            assert!(known, "{key} is a setting: add it to the catalog in icebow-proto, so that agents can change it");
        }
        std::fs::write(folder.join("prefs"), "appearance=dark\n").unwrap();
        assert_eq!(
            Chosen::read(&folder),
            Chosen {
                look: Appearance::Dark,
                icon: AppIcon::Glacier,
                language: AppLanguage::System,
                text_size: TextSize::System,
                system_accent: false,
                palette: Palette::default(),
                fonts: Fonts::default(),
                backdrop: None,
                pinned: Vec::new(),
                stage_width: None,
                github_repo: None,
                stage_split: None,
                tray_icon: true,
                local_host: None,
                recognizer: None,
                recognizer_computer: String::new(),
                remote_editor: None,
                custom_editor_name: String::new(),
                custom_editor_uri: String::new(),
                ssh_hosts: HashMap::new(),
                preview_tunnels: true,
                muted: Vec::new(),
                notifications: true,
                quota_strip: true,
                terminal_cursor_blink: true,
                terminal_cmd_key: false,
                spell_check: true,
                welcomed: Vec::new(),
                proxy_mode: ProxyMode::System,
                proxy_url: String::new(),
                proxy_no_proxy: String::new(),
                sidecar_panes: HashMap::new(),
                updates_auto: false,
                updates_skipped: String::new(),
                seen_version: String::new(),
                sent_to: Vec::new(),
            }
        );
        std::fs::write(
            folder.join("prefs"),
            "appearance = sepia\nicon=tartan\nstage_width=9999\nstage_split=0.05\nlater=1\n",
        )
        .unwrap();
        assert_eq!(Chosen::read(&folder), Chosen::default());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn fresh_folder_asks_while_existing_host_defaults_on() {
        let folder = std::env::temp_dir().join(format!("icebow-prefs-mode-{}", std::process::id()));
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
    fn remote_editor_builds_ssh_uris_for_all_builtin_editors() {
        assert_eq!(RemoteEditor::GrokBuild.name(), "Grok Build");
        assert_eq!(RemoteEditor::from_key("cursor"), Some(RemoteEditor::GrokBuild));
        assert_eq!(RemoteEditor::from_key("windsurf"), Some(RemoteEditor::Devin));

        assert_eq!(
            RemoteEditor::GrokBuild.ssh_uri("mac-studio", "/Users/me/app/src/lib.rs", Some(42)).as_deref(),
            Some("cursor://vscode-remote/ssh-remote+mac-studio/Users/me/app/src/lib.rs:42")
        );
        assert_eq!(
            RemoteEditor::VsCode.ssh_uri("user@studio.local", "/Users/me/my app/main.rs", None).as_deref(),
            Some("vscode://vscode-remote/ssh-remote+user@studio.local/Users/me/my%20app/main.rs")
        );
        assert_eq!(
            RemoteEditor::VsCodeInsiders.ssh_uri("mac-studio", "/Users/me/app", Some(7)).as_deref(),
            Some("vscode-insiders://vscode-remote/ssh-remote+mac-studio/Users/me/app:7")
        );
        assert_eq!(
            RemoteEditor::Zed.ssh_uri("mac-studio", "/Users/me/app", None).as_deref(),
            Some("zed://ssh/mac-studio/Users/me/app")
        );
        assert_eq!(
            RemoteEditor::Devin.ssh_uri("mac-studio", "/Users/me/app", Some(3)).as_deref(),
            Some("devin://vscode-remote/ssh-remote+mac-studio/Users/me/app:3")
        );
        assert_eq!(
            RemoteEditor::Antigravity.ssh_uri("mac-studio", "/Users/me/app", None).as_deref(),
            Some("antigravity://vscode-remote/ssh-remote+mac-studio/Users/me/app")
        );
        assert_eq!(RemoteEditor::from_key("local_copy"), None);
        assert_eq!(RemoteEditor::Custom.ssh_uri("mac-studio", "/Users/me/app", None), None);
        assert_eq!(RemoteEditor::GrokBuild.ssh_uri("", "/Users/me/app", None), None);
        assert_eq!(RemoteEditor::GrokBuild.ssh_uri("mac-studio", "relative/path.rs", None), None);
    }

    #[test]
    fn custom_ssh_uri_supports_templates_and_bare_schemes() {
        assert_eq!(
            custom_ssh_uri("vscodium", "mac-studio", "/Users/me/my app/lib.rs", Some(12)).as_deref(),
            Some("vscodium://vscode-remote/ssh-remote+mac-studio/Users/me/my%20app/lib.rs:12")
        );
        assert_eq!(
            custom_ssh_uri("windsurf://", "mac-studio", "/Users/me/app", None).as_deref(),
            Some("windsurf://vscode-remote/ssh-remote+mac-studio/Users/me/app")
        );
        assert_eq!(
            custom_ssh_uri("custom://ssh/{host}{path}", "mac-studio", "/repo/a.rs", Some(9)).as_deref(),
            Some("custom://ssh/mac-studio/repo/a.rs:9")
        );
        assert_eq!(
            custom_ssh_uri("custom://ssh/{host}{path}{line}", "mac-studio", "/repo/a.rs", None).as_deref(),
            Some("custom://ssh/mac-studio/repo/a.rs")
        );
        assert_eq!(custom_ssh_uri("", "mac-studio", "/repo/a.rs", None), None);
        assert_eq!(custom_ssh_uri("not a valid uri", "mac-studio", "/repo/a.rs", None), None);
    }

    #[test]
    fn inspect_editor_app_infers_name_and_scheme_from_path_or_plist() {
        assert_eq!(
            inspect_editor_app(Path::new("/Applications/VSCodium.app")),
            ("VSCodium".to_owned(), "vscodium://vscode-remote/ssh-remote+{host}{path}{line}".to_owned())
        );
        assert_eq!(
            inspect_editor_app(Path::new("C:\\Program Files\\Zed\\Zed.exe")),
            ("Zed".to_owned(), "zed://ssh/{host}{path}{line}".to_owned())
        );
        assert_eq!(
            inspect_editor_app(Path::new("/Applications/Grok Build.app")),
            ("Grok Build".to_owned(), "cursor://vscode-remote/ssh-remote+{host}{path}{line}".to_owned())
        );
        let plist = r#"
            <dict>
              <key>CFBundleURLTypes</key>
              <array>
                <dict>
                  <key>CFBundleURLSchemes</key>
                  <array>
                    <string>https</string>
                    <string>kiro</string>
                  </array>
                </dict>
              </array>
            </dict>
        "#;
        assert_eq!(extract_plist_url_scheme(plist).as_deref(), Some("kiro"));
    }

    #[test]
    fn text_size_and_system_accent_round_trip() {
        let folder = std::env::temp_dir().join(format!("icebow-prefs-text-accent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);

        assert_eq!(TextSize::System.scale(), None);
        assert_eq!(TextSize::Compact.scale(), Some(0.9));
        assert_eq!(TextSize::Default.scale(), Some(1.0));
        assert_eq!(TextSize::Large.scale(), Some(1.12));
        assert_eq!(TextSize::Larger.scale(), Some(1.25));

        for size in TextSize::ALL {
            for system_accent in [false, true] {
                let entry = Chosen { text_size: size, system_accent, ..Chosen::default() };
                entry.write(&folder);
                let loaded = Chosen::read(&folder);
                assert_eq!(loaded.text_size, size);
                assert_eq!(loaded.system_accent, system_accent);
            }
        }

        std::fs::write(folder.join("prefs"), "text_size=unknown\nsystem_accent=1\n").unwrap();
        let loaded = Chosen::read(&folder);
        assert_eq!(loaded.text_size, TextSize::System);
        assert!(loaded.system_accent);

        std::fs::write(folder.join("prefs"), "text_size=compact\nsystem_accent=off\n").unwrap();
        let loaded = Chosen::read(&folder);
        assert_eq!(loaded.text_size, TextSize::Compact);
        assert!(!loaded.system_accent);

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn language_preference_round_trips_for_all_supported_languages() {
        let folder = std::env::temp_dir().join(format!("icebow-prefs-lang-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);

        for lang in AppLanguage::ALL {
            let entry = Chosen { language: lang, ..Chosen::default() };
            entry.write(&folder);
            let loaded = Chosen::read(&folder);
            assert_eq!(loaded.language, lang);
        }

        std::fs::write(folder.join("prefs"), "language=zh-CN\n").unwrap();
        assert_eq!(Chosen::read(&folder).language, AppLanguage::ZhHans);
        std::fs::write(folder.join("prefs"), "language=zh-TW\n").unwrap();
        assert_eq!(Chosen::read(&folder).language, AppLanguage::ZhHant);
        std::fs::write(folder.join("prefs"), "language=unknown\n").unwrap();
        assert_eq!(Chosen::read(&folder).language, AppLanguage::System);

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn fonts_round_trip() {
        let folder = std::env::temp_dir().join(format!("icebow-prefs-fonts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);

        assert_eq!(LatinFont::Own.key(), "");
        assert_eq!(LatinFont::SameAsCjk.key(), "cjk");
        assert_eq!(LatinFont::Family("Inter".into()).key(), "Inter");
        assert_eq!(LatinFont::from_key(""), LatinFont::Own);
        assert_eq!(LatinFont::from_key("   \n\t "), LatinFont::Own);
        assert_eq!(LatinFont::from_key("cjk"), LatinFont::SameAsCjk);
        assert_eq!(LatinFont::from_key(" Inter "), LatinFont::Family("Inter".into()));

        // Default leaves font lines out of the file.
        Chosen::default().write(&folder);
        let raw = std::fs::read_to_string(folder.join("prefs")).unwrap();
        assert!(!raw.contains("font_latin="));
        assert!(!raw.contains("font_cjk="));
        assert!(!raw.contains("font_mono="));
        assert_eq!(Chosen::read(&folder).fonts, Fonts::default());

        for fonts in [
            Fonts { latin: LatinFont::Family("Inter".into()), cjk: None, mono: None },
            Fonts { latin: LatinFont::Own, cjk: Some("PingFang SC".into()), mono: None },
            Fonts { latin: LatinFont::Own, cjk: None, mono: Some("Fira Code".into()) },
            Fonts {
                latin: LatinFont::Family("ACME, Inc".into()),
                cjk: Some("Hiragino Sans".into()),
                mono: Some("Sarasa Mono SC".into()),
            },
            Fonts { latin: LatinFont::SameAsCjk, cjk: Some("Songti SC".into()), mono: None },
            Fonts { latin: LatinFont::SameAsCjk, cjk: None, mono: Some("Menlo".into()) },
        ] {
            let entry = Chosen { fonts: fonts.clone(), ..Chosen::default() };
            entry.write(&folder);
            assert_eq!(Chosen::read(&folder).fonts, fonts);
        }

        // Control characters and line breaks never reach the file, and empty names become default.
        let dirty = Chosen {
            fonts: Fonts {
                latin: LatinFont::Family("Inter\nfont_cjk=bad\r\x07".into()),
                cjk: Some(" \t\n ".into()),
                mono: Some("Men\x00lo\n".into()),
            },
            ..Chosen::default()
        };
        dirty.write(&folder);
        let raw = std::fs::read_to_string(folder.join("prefs")).unwrap();
        assert!(!raw.lines().any(|line| line.starts_with("font_cjk=")), "empty CJK omitted: {raw}");
        assert!(raw.lines().all(|line| !line.chars().any(char::is_control)));
        assert_eq!(
            Chosen::read(&folder).fonts,
            Fonts { latin: LatinFont::Family("Interfont_cjk=bad".into()), cjk: None, mono: Some("Menlo".into()) }
        );

        // Empty values in the file read back as the defaults.
        std::fs::write(folder.join("prefs"), "font_latin=\nfont_cjk=   \nfont_mono=\n").unwrap();
        assert_eq!(Chosen::read(&folder).fonts, Fonts::default());

        let _ = std::fs::remove_dir_all(&folder);
    }
}
