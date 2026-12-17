//! Settings → Connections: unified, synced account catalog across all paired computers.
//!
//! Non-secret connection metadata and deletion tombstones sync via `SharedConfig` LWW rules.
//! Sign-in keys and OAuth tokens stay strictly inside each host's OS Keychain (`SecretVault`) and
//! relay in memory over encrypted `icebow/2` when paired hosts are online together.

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    time::Duration,
};

use icebow_proto::{
    Call, ConnectionAccountSummary, ConnectionStatus, ForgeCliStatus, ForgeKind, OAuthAppSummary, StartedConnectionAuth,
};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{
    sync,
    workspace::{Open, offline_sync_note},
};
use crate::{
    desk::Desk,
    host::{Host, off_thread},
    ui::{
        Corner, Icon, Ink, NavFocusable, ProviderLogo, Size, Type, Variant, button, check_option, corner, dialog_frame,
        glyph_tile, group_of, icon, icon_text_button, ink, label, mono, note, provider_tile, row_button, rule,
        rule_inset, setting, settings_input, spaced, tile_row, toggle,
    },
};

/// Where users paste the callback address when they register their own sign-in app.
const LOCAL_CALLBACK: &str = "http://127.0.0.1";
const GITHUB_CLI_URL: &str = "https://cli.github.com";

#[derive(Debug, Clone, Copy)]
struct CodeService {
    kind: ForgeKind,
    /// Picker row test-id slug (`connections-connect-{slug}`); distinct per row even when two
    /// rows share a [`ForgeKind`] (self-hosted GitLab, Gitea, and Forgejo).
    slug: &'static str,
    name: &'static str,
    subtitle: &'static str,
    logo: ProviderLogo,
    self_hosted: bool,
}

const CODE_SERVICES: &[CodeService] = &[
    CodeService {
        kind: ForgeKind::GitHub,
        slug: "github",
        name: "GitHub",
        subtitle: "Pull requests, issues, and checks",
        logo: ProviderLogo::GitHub,
        self_hosted: false,
    },
    CodeService {
        kind: ForgeKind::GitLab,
        slug: "gitlab",
        name: "GitLab",
        subtitle: "Merge requests, issues, and pipelines",
        logo: ProviderLogo::GitLab,
        self_hosted: false,
    },
    CodeService {
        kind: ForgeKind::Codeberg,
        slug: "codeberg",
        name: "Codeberg",
        subtitle: "Pull requests and issues",
        logo: ProviderLogo::Codeberg,
        self_hosted: false,
    },
    CodeService {
        kind: ForgeKind::Bitbucket,
        slug: "bitbucket",
        name: "Bitbucket",
        subtitle: "Pull requests and repositories",
        logo: ProviderLogo::Bitbucket,
        self_hosted: false,
    },
    CodeService {
        kind: ForgeKind::GitLab,
        slug: "gitlab-server",
        name: "GitLab on your own server",
        subtitle: "Self-managed GitLab",
        logo: ProviderLogo::GitLab,
        self_hosted: true,
    },
    CodeService {
        kind: ForgeKind::Gitea,
        slug: "gitea-server",
        name: "Gitea",
        subtitle: "Your own Git server",
        logo: ProviderLogo::Gitea,
        self_hosted: true,
    },
    CodeService {
        kind: ForgeKind::Gitea,
        slug: "forgejo-server",
        name: "Forgejo",
        subtitle: "Your own Git server",
        logo: ProviderLogo::Forgejo,
        self_hosted: true,
    },
];

#[derive(Debug, Clone, Copy)]
struct AppService {
    id: &'static str,
    name: &'static str,
    subtitle: &'static str,
    logo: ProviderLogo,
    /// Developer page where someone registers a sign-in app when Icebow has none built in.
    console: &'static str,
}

const APP_SERVICES: &[AppService] = &[
    AppService {
        id: "google",
        name: "Google",
        subtitle: "Calendar and Gmail",
        logo: ProviderLogo::Google,
        console: "https://console.cloud.google.com/apis/credentials",
    },
    AppService {
        id: "microsoft",
        name: "Microsoft",
        subtitle: "Outlook mail and calendar",
        logo: ProviderLogo::Microsoft,
        console: "https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade",
    },
    AppService {
        id: "linear",
        name: "Linear",
        subtitle: "Issues, cycles, and projects",
        logo: ProviderLogo::Linear,
        console: "https://linear.app/settings/api/applications/new",
    },
    AppService {
        id: "slack",
        name: "Slack",
        subtitle: "Channels and messages",
        logo: ProviderLogo::Slack,
        console: "https://api.slack.com/apps",
    },
    AppService {
        id: "notion",
        name: "Notion",
        subtitle: "Pages and databases",
        logo: ProviderLogo::Notion,
        console: "https://www.notion.so/profile/integrations",
    },
    AppService {
        id: "atlassian",
        name: "Atlassian",
        subtitle: "Jira and Confluence",
        logo: ProviderLogo::Atlassian,
        console: "https://developer.atlassian.com/console/myapps/",
    },
    AppService {
        id: "figma",
        name: "Figma",
        subtitle: "Designs and comments",
        logo: ProviderLogo::Figma,
        console: "https://www.figma.com/developers/apps",
    },
    AppService {
        id: "discord",
        name: "Discord",
        subtitle: "Servers and channels",
        logo: ProviderLogo::Discord,
        console: "https://discord.com/developers/applications",
    },
];

/// Public code hosts that can sign in through the browser once Icebow has a sign-in app for them.
fn forge_oauth(kind: ForgeKind) -> Option<(&'static str, &'static [&'static str])> {
    match kind {
        ForgeKind::GitLab => Some(("gitlab", &["api"])),
        ForgeKind::Bitbucket => Some(("bitbucket", &["pullrequest:write", "issue"])),
        ForgeKind::Codeberg => Some(("codeberg", &["write:repository", "write:issue", "read:user"])),
        ForgeKind::GitHub | ForgeKind::Gitea | ForgeKind::Unknown => None,
    }
}

/// The code host an OAuth account belongs to, so it is shown as that host rather than as an app.
fn forge_for_provider(provider: &str) -> Option<ForgeKind> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "gitlab" => Some(ForgeKind::GitLab),
        "bitbucket" => Some(ForgeKind::Bitbucket),
        "codeberg" => Some(ForgeKind::Codeberg),
        _ => None,
    }
}

fn console_url(provider: &str) -> Option<&'static str> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "gitlab" => Some("https://gitlab.com/-/user_settings/applications"),
        "bitbucket" => Some("https://bitbucket.org/account/settings/"),
        "codeberg" => Some("https://codeberg.org/user/settings/applications"),
        other => app_service(other).map(|s| s.console),
    }
}

/// Case-insensitive picker filter over a service's name and subtitle.
fn matches_query(query: &str, name: &str, subtitle: &str) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty() || name.to_lowercase().contains(&q) || subtitle.to_lowercase().contains(&q)
}

#[derive(Debug, Clone, Copy)]
struct PermissionOption {
    scope: &'static str,
    label: &'static str,
    short: &'static str,
    default_on: bool,
    warning: Option<&'static str>,
}

const GOOGLE_PERMISSIONS: &[PermissionOption] = &[
    PermissionOption {
        scope: "https://www.googleapis.com/auth/calendar.readonly",
        label: "View your calendars",
        short: "Calendar",
        default_on: true,
        warning: None,
    },
    PermissionOption {
        scope: "https://www.googleapis.com/auth/calendar.events",
        label: "Create and edit calendar events",
        short: "Edit calendar",
        default_on: false,
        warning: Some("Can create, modify, and delete events on your calendar."),
    },
    PermissionOption {
        scope: "https://www.googleapis.com/auth/gmail.readonly",
        label: "Read your email",
        short: "Email",
        default_on: false,
        warning: None,
    },
    PermissionOption {
        scope: "https://www.googleapis.com/auth/gmail.compose",
        label: "Draft and send email",
        short: "Send email",
        default_on: false,
        warning: Some("Can create drafts and send email as you."),
    },
];

const MICROSOFT_PERMISSIONS: &[PermissionOption] = &[
    PermissionOption {
        scope: "Calendars.Read",
        label: "View your calendars",
        short: "Calendar",
        default_on: true,
        warning: None,
    },
    PermissionOption {
        scope: "Calendars.ReadWrite",
        label: "Create and edit calendar events",
        short: "Edit calendar",
        default_on: false,
        warning: Some("Can create, edit, and delete calendar events."),
    },
    PermissionOption { scope: "Mail.Read", label: "Read your email", short: "Email", default_on: false, warning: None },
    PermissionOption {
        scope: "Mail.Send",
        label: "Send email",
        short: "Send email",
        default_on: false,
        warning: Some("Can send email as you."),
    },
];

const LINEAR_PERMISSIONS: &[PermissionOption] = &[
    PermissionOption {
        scope: "read",
        label: "View issues and projects",
        short: "Read",
        default_on: true,
        warning: None,
    },
    PermissionOption {
        scope: "write",
        label: "Create and update issues",
        short: "Write",
        default_on: false,
        warning: Some("Can create and update issues in Linear."),
    },
];

const SLACK_PERMISSIONS: &[PermissionOption] = &[
    PermissionOption {
        scope: "channels:read",
        label: "View public channels",
        short: "Channels",
        default_on: true,
        warning: None,
    },
    PermissionOption {
        scope: "chat:write",
        label: "Send messages",
        short: "Send messages",
        default_on: false,
        warning: Some("Can send messages in Slack as you."),
    },
];

const ATLASSIAN_PERMISSIONS: &[PermissionOption] = &[
    PermissionOption {
        scope: "read:jira-work",
        label: "View Jira issues",
        short: "Jira",
        default_on: true,
        warning: None,
    },
    PermissionOption {
        scope: "write:jira-work",
        label: "Create and edit Jira issues",
        short: "Edit Jira",
        default_on: false,
        warning: Some("Can create and edit Jira issues."),
    },
    PermissionOption {
        scope: "read:confluence-content.summary",
        label: "Read Confluence pages",
        short: "Confluence",
        default_on: false,
        warning: None,
    },
];

fn permissions_for_provider(provider: &str) -> &'static [PermissionOption] {
    match provider.trim().to_ascii_lowercase().as_str() {
        "google" => GOOGLE_PERMISSIONS,
        "microsoft" => MICROSOFT_PERMISSIONS,
        "linear" => LINEAR_PERMISSIONS,
        "slack" => SLACK_PERMISSIONS,
        "atlassian" => ATLASSIAN_PERMISSIONS,
        _ => &[],
    }
}

fn default_scopes_for_provider(provider: &str) -> Vec<String> {
    permissions_for_provider(provider).iter().filter(|p| p.default_on).map(|p| p.scope.to_owned()).collect()
}

fn app_service(provider: &str) -> Option<&'static AppService> {
    APP_SERVICES.iter().find(|s| s.id.eq_ignore_ascii_case(provider))
}

fn provider_display_name(provider: &str) -> String {
    if let Some(svc) = app_service(provider) {
        return svc.name.to_owned();
    }
    if let Some(kind) = forge_for_provider(provider) {
        return forge_label(kind).to_owned();
    }
    let trimmed = provider.trim();
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "Service".to_owned(),
    }
}

fn provider_logo(provider: &str) -> Option<ProviderLogo> {
    if let Some(kind) = forge_for_provider(provider) {
        return forge_logo(kind);
    }
    app_service(provider).map(|s| s.logo)
}

fn logo_tile(logo: Option<ProviderLogo>, fallback: Icon) -> View {
    logo.map_or_else(|| glyph_tile(fallback), provider_tile)
}

pub(super) fn default_host_for_forge(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => "github.com",
        ForgeKind::GitLab => "gitlab.com",
        ForgeKind::Codeberg => "codeberg.org",
        ForgeKind::Bitbucket => "bitbucket.org",
        ForgeKind::Gitea | ForgeKind::Unknown => "",
    }
}

pub(super) fn forge_label(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => "GitHub",
        ForgeKind::GitLab => "GitLab",
        ForgeKind::Codeberg => "Codeberg",
        ForgeKind::Gitea => "Gitea or Forgejo",
        ForgeKind::Bitbucket => "Bitbucket",
        ForgeKind::Unknown => "Code host",
    }
}

fn forge_logo(kind: ForgeKind) -> Option<ProviderLogo> {
    match kind {
        ForgeKind::GitHub => Some(ProviderLogo::GitHub),
        ForgeKind::GitLab => Some(ProviderLogo::GitLab),
        ForgeKind::Bitbucket => Some(ProviderLogo::Bitbucket),
        ForgeKind::Codeberg => Some(ProviderLogo::Codeberg),
        // `ForgeKind::Gitea` covers both Gitea and Forgejo servers, so a connected row
        // cannot honestly wear either provider's logo; it falls back to a generic glyph.
        ForgeKind::Gitea | ForgeKind::Unknown => None,
    }
}

/// Guided browser URL where the user can approve a sign-in key with sensible defaults pre-filled.
fn forge_approval_url(kind: ForgeKind, raw_host: &str) -> Option<String> {
    let host = raw_host
        .trim()
        .strip_prefix("https://")
        .or_else(|| raw_host.trim().strip_prefix("http://"))
        .unwrap_or(raw_host.trim())
        .trim_end_matches('/');
    let host = if host.is_empty() { default_host_for_forge(kind) } else { host };
    if host.is_empty() {
        return None;
    }
    match kind {
        ForgeKind::GitLab => {
            Some(format!("https://{host}/-/user_settings/personal_access_tokens?name=Icebow&scopes=api,read_user"))
        }
        ForgeKind::Codeberg | ForgeKind::Gitea => Some(format!("https://{host}/user/settings/applications")),
        ForgeKind::Bitbucket => Some("https://bitbucket.org/account/settings/app-passwords/new".to_owned()),
        ForgeKind::GitHub | ForgeKind::Unknown => None,
    }
}

fn plain_scope_summary(provider: &str, scopes: &[String]) -> String {
    let known = permissions_for_provider(provider);
    let mut names: Vec<&str> = Vec::new();
    for scope in scopes {
        if let Some(opt) = known.iter().find(|p| p.scope.eq_ignore_ascii_case(scope.trim()))
            && !names.contains(&opt.short)
        {
            names.push(opt.short);
        }
    }
    if !names.is_empty() {
        return names.join(", ");
    }
    let meaningful = scopes
        .iter()
        .filter(|s| {
            !matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "" | "openid"
                    | "email"
                    | "profile"
                    | "offline_access"
                    | "user.read"
                    | "read:user"
                    | "read_user"
                    | "read:me"
                    | "identify"
                    | "current_user:read"
                    | "account"
                    | "https://www.googleapis.com/auth/userinfo.email"
                    | "https://www.googleapis.com/auth/userinfo.profile"
            )
        })
        .count();
    match meaningful {
        0 => "Signed in".to_owned(),
        1 => "1 permission".to_owned(),
        n => format!("{n} permissions"),
    }
}

/// Parses either a full callback URL (`icebow://oauth/callback?code=...&state=...`) or a raw
/// authorization code pasted by the user into `(code, optional_state)`.
pub(super) fn parse_oauth_callback_input(raw: &str) -> Option<(String, Option<String>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((_, query)) = trimmed.split_once('?') {
        let query = query.split('#').next().unwrap_or(query);
        let mut code = None;
        let mut state = None;
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            if let Some((k, v)) = pair.split_once('=') {
                let decoded = percent_decode(v);
                match k {
                    "code" if !decoded.is_empty() => code = Some(decoded),
                    "state" if !decoded.is_empty() => state = Some(decoded),
                    _ => {}
                }
            }
        }
        return code.map(|c| (c, state));
    }
    Some((trimmed.to_owned(), None))
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                && let Ok(val) = u8::from_str_radix(hex, 16)
            {
                out.push(val);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MergedForge {
    kind: ForgeKind,
    host: String,
    account: String,
    configured_on_primary: bool,
    syncing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MergedAccount {
    id: String,
    provider: String,
    label: String,
    scopes: Vec<String>,
    scope_warnings: Vec<String>,
    status: ConnectionStatus,
    syncing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Modal {
    Add,
    GitHub,
    ConnectForge { kind: ForgeKind, self_hosted: bool },
    ConnectOAuth { provider: String },
    Custom,
    ManageForge { kind: ForgeKind, host: String },
    ManageOAuth { id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BadgeTone {
    Live,
    Attention,
    Muted,
}

fn primary_host(desk: Desk) -> Option<Host> {
    desk.own()
        .filter(|h| h.connected())
        .or_else(|| desk.hosts().into_iter().find(|h| h.has_host() && h.connected()))
        .or_else(|| desk.own().filter(|h| h.has_host()))
        .or_else(|| desk.hosts().into_iter().find(|h| h.has_host()))
}

fn merged_forges(desk: Desk) -> Vec<MergedForge> {
    let cfg = desk.shared_config();
    let primary_home = primary_host(desk).filter(|h| h.connected()).map(|h| h.place().home().clone());
    let mut map: BTreeMap<String, (ForgeKind, String, u64)> = BTreeMap::new();
    for (host, entry) in &cfg.forges {
        if !entry.deleted {
            map.insert(
                host.clone(),
                (entry.kind, entry.account.clone(), if entry.has_secret { entry.secret_version } else { 0 }),
            );
        }
    }
    let hosts = desk.hosts();
    for h in &hosts {
        if !h.connected() {
            continue;
        }
        let Some(settings) = h.settings() else { continue };
        for f in settings.forge_connections {
            if cfg.forges.get(&f.host).is_some_and(|m| m.deleted) {
                continue;
            }
            let entry = map.entry(f.host).or_insert((f.kind, String::new(), 0));
            if entry.1.is_empty() && !f.account.is_empty() {
                entry.1 = f.account;
            }
            entry.2 = entry.2.max(f.secret_version);
        }
    }
    let mut out = Vec::with_capacity(map.len());
    for (host, (kind, account, target_v)) in map {
        let primary_ready = primary_home.as_ref().is_none_or(|ph| {
            hosts.iter().find(|h| h.place().home() == ph).and_then(|h| h.settings()).is_some_and(|s| {
                s.forge_connections.iter().any(|f| f.host == host && f.configured && f.secret_version >= target_v)
            })
        });
        let syncing = target_v > 0 && !primary_ready;
        out.push(MergedForge { kind, host, account, configured_on_primary: primary_ready, syncing });
    }
    out
}

fn merged_accounts(desk: Desk) -> Vec<MergedAccount> {
    let cfg = desk.shared_config();
    let primary_home = primary_host(desk).filter(|h| h.connected()).map(|h| h.place().home().clone());
    let mut map: BTreeMap<String, (MergedAccount, u64)> = BTreeMap::new();
    for (id, entry) in &cfg.connections {
        if !entry.deleted {
            map.insert(
                id.clone(),
                (
                    MergedAccount {
                        id: id.clone(),
                        provider: entry.provider.clone(),
                        label: entry.label.clone(),
                        scopes: entry.scopes.clone(),
                        scope_warnings: Vec::new(),
                        status: entry.status,
                        syncing: false,
                    },
                    entry.secret_version,
                ),
            );
        }
    }
    let hosts = desk.hosts();
    for h in &hosts {
        if !h.connected() {
            continue;
        }
        let Some(settings) = h.settings() else { continue };
        for acc in settings.connections {
            if cfg.connections.get(&acc.id).is_some_and(|m| m.deleted) {
                continue;
            }
            let entry = map.entry(acc.id.clone()).or_insert_with(|| {
                (
                    MergedAccount {
                        id: acc.id.clone(),
                        provider: acc.provider.clone(),
                        label: acc.label.clone(),
                        scopes: acc.scopes.clone(),
                        scope_warnings: acc.scope_warnings.clone(),
                        status: acc.status,
                        syncing: false,
                    },
                    acc.secret_version,
                )
            });
            if entry.0.scope_warnings.is_empty() && !acc.scope_warnings.is_empty() {
                entry.0.scope_warnings = acc.scope_warnings;
            }
            entry.1 = entry.1.max(acc.secret_version);
        }
    }
    let mut out = Vec::with_capacity(map.len());
    for (id, (mut acc, target_v)) in map {
        let primary_ready = primary_home.as_ref().is_none_or(|ph| {
            hosts
                .iter()
                .find(|h| h.place().home() == ph)
                .and_then(|h| h.settings())
                .is_some_and(|s| s.connections.iter().any(|c| c.id == id && c.secret_version >= target_v))
        });
        acc.syncing = target_v > 0 && !primary_ready;
        out.push(acc);
    }
    out
}

fn merged_apps(desk: Desk) -> BTreeMap<String, OAuthAppSummary> {
    let cfg = desk.shared_config();
    let mut map: BTreeMap<String, OAuthAppSummary> = BTreeMap::new();
    for (prov, entry) in &cfg.oauth_apps {
        if !entry.deleted {
            map.insert(
                prov.clone(),
                OAuthAppSummary {
                    provider: prov.clone(),
                    client_id: entry.client_id.clone(),
                    has_client_secret: entry.has_secret,
                    authorize_url: entry.authorize_url.clone(),
                    token_url: entry.token_url.clone(),
                    secret_version: entry.secret_version,
                },
            );
        }
    }
    for h in desk.hosts() {
        if !h.connected() {
            continue;
        }
        let Some(settings) = h.settings() else { continue };
        for app in settings.oauth_apps {
            if !cfg.oauth_apps.get(&app.provider).is_some_and(|m| m.deleted) {
                map.entry(app.provider.clone()).or_insert(app);
            }
        }
    }
    map
}

fn builtin_ready_providers(desk: Desk) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for h in desk.hosts() {
        if !h.connected() {
            continue;
        }
        if let Some(settings) = h.settings() {
            for p in settings.builtin_oauth_providers {
                out.insert(p);
            }
        }
    }
    out
}

/// Whether Icebow can open a browser sign-in for `provider` right now: either a sign-in app ships
/// with Icebow, or someone already registered one and it synced here.
fn provider_ready(desk: Desk, provider: &str) -> bool {
    builtin_ready_providers(desk).contains(provider) || merged_apps(desk).contains_key(provider)
}

/// Plain "waiting for …" text naming the offline computers that still need the latest sign-in.
fn waiting_text(desk: Desk) -> String {
    let names = sync::offline_computers(desk);
    match names.as_slice() {
        [] => "Waiting for another computer to come online".to_owned(),
        [one] => format!("Waiting for {one} to come online"),
        many => {
            let list = many.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
            format!("Waiting for {list} to come online")
        }
    }
}

fn github_enabled(desk: Desk) -> bool {
    primary_host(desk)
        .map(|h| h.github_enabled())
        .unwrap_or_else(|| desk.hosts().iter().any(|h| h.connected() && h.github_enabled()))
}

fn set_github_enabled_all(desk: Desk, on: bool) {
    let val = if on { "true" } else { "false" };
    for h in untracked(|| desk.hosts()) {
        if h.connected() {
            h.set("github", val);
        }
    }
}

fn status_badge(tone: BadgeTone, text: &'static str) -> View {
    let (bg, fg): (fn() -> AdaptiveColor, fn() -> AdaptiveColor) = match tone {
        BadgeTone::Live => (|| ink(Ink::LiveWash), || ink(Ink::Live)),
        BadgeTone::Attention => (|| ink(Ink::AttentionWash), || ink(Ink::AttentionText)),
        BadgeTone::Muted => (|| theme().muted, || theme().muted_foreground),
    };
    view()
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .gap_1()
        .px_2()
        .py(px(2.0))
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .child(when(move || tone == BadgeTone::Live, move || icon(Icon::Check, 12.0)))
        .child(label(text, Type::Micro).font_weight(FontWeight::MEDIUM).number_of_lines(1))
}

/// A whole-row button: tile, name, one line of detail, an optional exception badge, and a chevron.
/// `in_dialog` puts it in the dialog's focus trap; otherwise it joins the page's focus scope.
fn nav_row(
    lead: View,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    badge: Option<(BadgeTone, &'static str)>,
    spoken: String,
    test_id: String,
    focus: u16,
    in_dialog: bool,
    on_press: impl Fn() + 'static,
) -> View {
    let spoken = SharedString::from(spoken);
    let on_press = Rc::new(on_press);
    let on_nav = Rc::clone(&on_press);
    let mut end = view().flex_shrink_0().flex_row().items_center().gap_2();
    if let Some((tone, text)) = badge {
        end = end.child(status_badge(tone, text));
    }
    end = end.child(view().text_color(|| theme().muted_foreground).child(icon(Icon::ChevronRight, 14.0)));
    let subtitle: SharedString = subtitle.into();
    let row = tile_row(lead, title.into(), note(subtitle).number_of_lines(1), end)
        .accessibility_label(move || Some(spoken.clone()))
        .test_id(&test_id)
        .on_press(move || on_press());
    let row = if in_dialog {
        row.nav_focus_in_trap(0, focus, false, move || {
            on_nav();
            true
        })
    } else {
        row.nav_focus_in_scope(2, focus, false, move || {
            on_nav();
            true
        })
    };
    view().mx(px(-6.0)).child(row)
}

fn warning_strip(text: String) -> View {
    view()
        .flex_row()
        .items_start()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(|| corner(Corner::Medium))
        .bg(|| ink(Ink::AttentionWash))
        .text_color(|| ink(Ink::AttentionText))
        .child(view().pt(px(1.0)).flex_shrink_0().child(icon(Icon::ShieldBlocked, 14.0)))
        .child(label(text, Type::Micro).flex_1().min_w(px(0.0)).text_pretty())
}

fn error_line(err: Signal<Option<String>>) -> impl IntoElement {
    when(
        move || err.with(|e| e.is_some()),
        move || {
            label(move || SharedString::from(err.get().unwrap_or_default()), Type::Micro)
                .text_pretty()
                .text_color(|| theme().destructive)
                .test_id("connections-error")
        },
    )
}

#[derive(Clone, Copy)]
struct ConnectionsState {
    desk: Desk,
    /// The page's owner. Work that must outlive the view that started it (the GitHub sign-in
    /// watch, whose button is replaced by the code view) runs under this instead.
    owner: Owner,
    modal: Signal<Option<Modal>>,
    cli_statuses: Signal<Vec<ForgeCliStatus>>,
    probe_nonce: Signal<u64>,
    busy: Signal<bool>,
    discover_busy: Signal<bool>,
    error: Signal<Option<String>>,
    key_draft: Signal<String>,
    host_draft: Signal<String>,
    app_id_draft: Signal<String>,
    app_secret_draft: Signal<String>,
    auth_url_draft: Signal<String>,
    token_url_draft: Signal<String>,
    query: Signal<String>,
    custom_name_draft: Signal<String>,
    issuer_draft: Signal<String>,
    show_custom_app_fields: Signal<bool>,
    show_advanced_urls: Signal<bool>,
    show_update_key: Signal<bool>,
    confirming_disconnect: Signal<bool>,
    copied_cmd: Signal<bool>,
    /// GitHub device sign-in in progress: (one-time code, approval page).
    gh_code: Signal<Option<(String, String)>>,
    gh_busy: Signal<bool>,
    selected_scopes: Signal<BTreeSet<String>>,
    pending_auth: Signal<Option<StartedConnectionAuth>>,
    accounts_before: Signal<BTreeSet<String>>,
    callback_draft: Signal<String>,
    callback_busy: Signal<bool>,
    callback_error: Signal<Option<String>>,
}

impl ConnectionsState {
    fn new(desk: Desk) -> Self {
        Self {
            desk,
            owner: Owner::current(),
            modal: signal(None),
            cli_statuses: signal(Vec::new()),
            probe_nonce: signal(0),
            busy: signal(false),
            discover_busy: signal(false),
            error: signal(None),
            key_draft: signal(String::new()),
            host_draft: signal(String::new()),
            app_id_draft: signal(String::new()),
            app_secret_draft: signal(String::new()),
            auth_url_draft: signal(String::new()),
            token_url_draft: signal(String::new()),
            query: signal(String::new()),
            custom_name_draft: signal(String::new()),
            issuer_draft: signal(String::new()),
            show_custom_app_fields: signal(false),
            show_advanced_urls: signal(false),
            show_update_key: signal(false),
            confirming_disconnect: signal(false),
            copied_cmd: signal(false),
            gh_code: signal(None),
            gh_busy: signal(false),
            selected_scopes: signal(BTreeSet::new()),
            pending_auth: signal(None),
            accounts_before: signal(BTreeSet::new()),
            callback_draft: signal(String::new()),
            callback_busy: signal(false),
            callback_error: signal(None),
        }
    }

    fn clear_form(self) {
        self.busy.set(false);
        self.discover_busy.set(false);
        self.error.set(None);
        self.key_draft.set(String::new());
        self.host_draft.set(String::new());
        self.app_id_draft.set(String::new());
        self.app_secret_draft.set(String::new());
        self.auth_url_draft.set(String::new());
        self.token_url_draft.set(String::new());
        self.custom_name_draft.set(String::new());
        self.issuer_draft.set(String::new());
        self.show_custom_app_fields.set(false);
        self.show_advanced_urls.set(false);
        self.show_update_key.set(false);
        self.confirming_disconnect.set(false);
        self.copied_cmd.set(false);
        self.gh_code.set(None);
        self.gh_busy.set(false);
    }

    fn open_modal(self, next: Modal) {
        self.clear_form();
        match &next {
            Modal::ConnectForge { kind, self_hosted } => {
                if !self_hosted {
                    self.host_draft.set(default_host_for_forge(*kind).to_owned());
                }
            }
            Modal::ConnectOAuth { provider } => {
                let defaults: BTreeSet<String> = default_scopes_for_provider(provider).into_iter().collect();
                self.selected_scopes.set(defaults);
                if let Some(app) = untracked(|| merged_apps(self.desk)).get(provider) {
                    self.app_id_draft.set(app.client_id.clone());
                    self.auth_url_draft.set(app.authorize_url.clone());
                    self.token_url_draft.set(app.token_url.clone());
                }
            }
            Modal::Add => self.query.set(String::new()),
            Modal::GitHub | Modal::Custom | Modal::ManageForge { .. } | Modal::ManageOAuth { .. } => {}
        }
        self.modal.set(Some(next));
    }

    fn close_modal(self) {
        self.modal.set(None);
        self.clear_form();
    }

    fn cli_for(self, kind: ForgeKind, host: &str) -> Option<ForgeCliStatus> {
        self.cli_statuses
            .with(|list| list.iter().find(|c| c.kind == kind && c.host.eq_ignore_ascii_case(host)).cloned())
    }

    fn probe_clis_now(self) {
        self.probe_nonce.set(self.probe_nonce.get_untracked().wrapping_add(1));
    }

    fn save_forge(self, kind: ForgeKind, raw_host: String, raw_key: String, close_on_success: bool) {
        let host_text = raw_host.trim().to_owned();
        let key_text = raw_key.trim().to_owned();
        if host_text.is_empty() {
            self.error.set(Some("Enter the server address first.".to_owned()));
            return;
        }
        if key_text.is_empty() {
            self.error.set(Some("Paste your sign-in key to continue.".to_owned()));
            return;
        }
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some("No paired computer is currently online.".to_owned()));
            return;
        };
        let asker = host.asker();
        self.busy.set(true);
        self.error.set(None);
        spawn(async move {
            let outcome = off_thread(move || {
                let verified = asker.ask(
                    Call::VerifyForgeConnection { kind, host: host_text.clone(), token: Some(key_text.clone()) },
                    Duration::from_secs(15),
                )?;
                let account = verified
                    .get("account")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                asker.ask(
                    Call::SetForgeConnection { kind, host: host_text, token: Some(key_text), account },
                    Duration::from_secs(15),
                )?;
                Ok::<(), String>(())
            })
            .await;
            self.busy.set(false);
            match outcome {
                Some(Ok(())) => {
                    host.look_settings();
                    if close_on_success {
                        self.close_modal();
                    } else {
                        self.key_draft.set(String::new());
                        self.show_update_key.set(false);
                    }
                }
                Some(Err(why)) => self.error.set(Some(why)),
                None => self.error.set(Some("Could not save that connection. Try again.".to_owned())),
            }
        });
    }

    fn import_cli(self, kind: ForgeKind, raw_host: String) {
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some("No paired computer is currently online.".to_owned()));
            return;
        };
        let asker = host.asker();
        self.busy.set(true);
        self.error.set(None);
        spawn(async move {
            let outcome = off_thread(move || {
                asker.ask(Call::ImportForgeCli { kind, host: raw_host }, Duration::from_secs(15))?;
                Ok::<(), String>(())
            })
            .await;
            self.busy.set(false);
            match outcome {
                Some(Ok(())) => {
                    host.look_settings();
                    self.close_modal();
                }
                Some(Err(why)) => self.error.set(Some(why)),
                None => self.error.set(Some("Could not import the CLI sign-in. Try again.".to_owned())),
            }
        });
    }

    fn remove_forge(self, kind: ForgeKind, raw_host: String) {
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some("No paired computer is currently online.".to_owned()));
            return;
        };
        let asker = host.asker();
        self.busy.set(true);
        self.error.set(None);
        spawn(async move {
            let outcome = off_thread(move || {
                asker.ask(Call::RemoveForgeConnection { kind, host: raw_host }, Duration::from_secs(15))?;
                Ok::<(), String>(())
            })
            .await;
            self.busy.set(false);
            match outcome {
                Some(Ok(())) => {
                    host.look_settings();
                    self.close_modal();
                }
                Some(Err(why)) => self.error.set(Some(why)),
                None => self.error.set(Some("Could not disconnect that service. Try again.".to_owned())),
            }
        });
    }

    fn start_oauth(self, provider: String, scopes: Vec<String>, configure_app: bool) {
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some("No paired computer is currently online.".to_owned()));
            return;
        };
        let client_id = self.app_id_draft.get_untracked().trim().to_owned();
        let client_secret = {
            let s = self.app_secret_draft.get_untracked().trim().to_owned();
            (!s.is_empty()).then_some(s)
        };
        let authorize_url = {
            let s = self.auth_url_draft.get_untracked().trim().to_owned();
            (!s.is_empty()).then_some(s)
        };
        let token_url = {
            let s = self.token_url_draft.get_untracked().trim().to_owned();
            (!s.is_empty()).then_some(s)
        };
        if configure_app && client_id.is_empty() {
            self.error.set(Some("Enter the client ID to continue.".to_owned()));
            return;
        }
        let mobile_callback = !is_desktop() || host.elsewhere();
        let asker = host.asker();
        let before: BTreeSet<String> = untracked(|| merged_accounts(self.desk))
            .into_iter()
            .filter(|a| a.provider == provider)
            .map(|a| a.id)
            .collect();
        self.accounts_before.set(before);
        self.busy.set(true);
        self.error.set(None);
        self.callback_draft.set(String::new());
        self.callback_error.set(None);
        let prov_clone = provider.clone();
        spawn(async move {
            let outcome = off_thread(move || {
                if configure_app {
                    asker.ask(
                        Call::ConfigureOAuthApp {
                            provider: prov_clone.clone(),
                            client_id,
                            client_secret,
                            authorize_url,
                            token_url,
                        },
                        Duration::from_secs(15),
                    )?;
                }
                let raw = asker.ask(
                    Call::StartConnectionAuth { provider: prov_clone, scopes, mobile_callback },
                    Duration::from_secs(20),
                )?;
                let auth_val = raw.get("auth").cloned().unwrap_or(raw);
                serde_json::from_value::<StartedConnectionAuth>(auth_val)
                    .map_err(|why| format!("Unexpected sign-in response: {why}"))
            })
            .await;
            self.busy.set(false);
            match outcome {
                Some(Ok(started)) => {
                    let url = started.authorize_url.clone();
                    self.pending_auth.set(Some(started));
                    self.close_modal();
                    host.look_settings();
                    let _ = open_url(url);
                }
                Some(Err(why)) => self.error.set(Some(why)),
                None => self.error.set(Some("Could not start sign-in. Try again.".to_owned())),
            }
        });
    }

    fn finish_pending_auth(self) {
        let Some(started) = self.pending_auth.get_untracked() else { return };
        let Some((code, pasted_state)) = parse_oauth_callback_input(&self.callback_draft.get_untracked()) else {
            self.callback_error.set(Some("Paste the confirmation link or code from your browser.".to_owned()));
            return;
        };
        let state_val = pasted_state.unwrap_or_else(|| started.state.clone());
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.callback_error.set(Some("No paired computer is currently online.".to_owned()));
            return;
        };
        let asker = host.asker();
        self.callback_busy.set(true);
        self.callback_error.set(None);
        spawn(async move {
            let outcome = off_thread(move || {
                asker
                    .ask(Call::FinishConnectionAuth { state: state_val, code, label: None }, Duration::from_secs(20))?;
                Ok::<(), String>(())
            })
            .await;
            self.callback_busy.set(false);
            match outcome {
                Some(Ok(())) => {
                    self.pending_auth.set(None);
                    self.callback_draft.set(String::new());
                    host.look_settings();
                }
                Some(Err(why)) => self.callback_error.set(Some(why)),
                None => self.callback_error.set(Some("Could not finish sign-in. Try again.".to_owned())),
            }
        });
    }

    fn remove_account(self, id: String) {
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some("No paired computer is currently online.".to_owned()));
            return;
        };
        let asker = host.asker();
        self.busy.set(true);
        self.error.set(None);
        spawn(async move {
            let outcome = off_thread(move || {
                let raw = asker.ask(Call::RemoveConnection { id }, Duration::from_secs(15))?;
                let _ = raw
                    .get("connections")
                    .and_then(|v| serde_json::from_value::<Vec<ConnectionAccountSummary>>(v.clone()).ok());
                Ok::<(), String>(())
            })
            .await;
            self.busy.set(false);
            match outcome {
                Some(Ok(())) => {
                    host.look_settings();
                    self.close_modal();
                }
                Some(Err(why)) => self.error.set(Some(why)),
                None => self.error.set(Some("Could not disconnect that account. Try again.".to_owned())),
            }
        });
    }

    fn discover_custom_oauth(self) {
        let issuer = self.issuer_draft.get_untracked().trim().to_owned();
        if issuer.is_empty() {
            self.error.set(Some("Enter the service domain first.".to_owned()));
            return;
        }
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some("No paired computer is currently online.".to_owned()));
            return;
        };
        let asker = host.asker();
        self.discover_busy.set(true);
        self.error.set(None);
        spawn(async move {
            let outcome = off_thread(move || {
                let raw = asker.ask(Call::DiscoverOAuth { issuer }, Duration::from_secs(15))?;
                let auth = raw.get("authorize_url").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
                let token = raw.get("token_url").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
                if auth.is_empty() || token.is_empty() {
                    return Err(
                        "Could not find sign-in details automatically. Enter them under More options.".to_owned()
                    );
                }
                Ok::<(String, String), String>((auth, token))
            })
            .await;
            self.discover_busy.set(false);
            match outcome {
                Some(Ok((auth, token))) => {
                    self.auth_url_draft.set(auth);
                    self.token_url_draft.set(token);
                    self.show_advanced_urls.set(true);
                }
                Some(Err(why)) => {
                    self.show_advanced_urls.set(true);
                    self.error.set(Some(why));
                }
                None => self.error.set(Some("Could not find sign-in details automatically.".to_owned())),
            }
        });
    }

    /// Signs GitHub CLI out on the online computer and refreshes what it reports.
    fn sign_out_github(self) {
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some("No paired computer is currently online.".to_owned()));
            return;
        };
        let asker = host.asker();
        self.busy.set(true);
        self.error.set(None);
        self.gh_code.set(None);
        // Under the page's owner: the confirmation view goes away as soon as the status changes.
        self.owner.run(|| {
            spawn(async move {
                let outcome = off_thread(move || {
                    let raw = asker.ask(Call::ForgeCliLogout { kind: ForgeKind::GitHub }, Duration::from_secs(20))?;
                    let val = raw.get("clis").cloned().unwrap_or(raw);
                    serde_json::from_value::<Vec<ForgeCliStatus>>(val).map_err(|e| e.to_string())
                })
                .await;
                let _ = self.busy.try_set(false);
                match outcome {
                    Some(Ok(list)) => {
                        let _ = self.confirming_disconnect.try_set(false);
                        let _ = self.cli_statuses.try_set(list);
                    }
                    Some(Err(why)) => {
                        let _ = self.error.try_set(Some(why));
                    }
                    None => {
                        let _ = self.error.try_set(Some("Could not sign out of GitHub. Try again.".to_owned()));
                    }
                }
            })
        });
    }

    /// Starts GitHub CLI's browser sign-in on the online computer, shows its one-time code, and
    /// watches until GitHub CLI reports signed in (or the dialog closes, or 15 minutes pass).
    fn start_github_login(self) {
        let Some(host) = untracked(|| primary_host(self.desk)).filter(|h| h.connected()) else {
            self.error.set(Some("No paired computer is currently online.".to_owned()));
            return;
        };
        let asker = host.asker();
        self.gh_busy.set(true);
        self.error.set(None);
        // Under the page's owner: the button's view is disposed once the code view replaces it,
        // and a task owned by it would be cancelled before it ever saw the sign-in finish.
        self.owner.run(|| {
            spawn(async move {
                let outcome = off_thread(move || {
                    let raw =
                        asker.ask(Call::StartForgeCliLogin { kind: ForgeKind::GitHub }, Duration::from_secs(25))?;
                    let code = raw.get("code").and_then(|v| v.as_str()).unwrap_or_default().trim().to_owned();
                    let url = raw
                        .get("url")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("https://github.com/login/device")
                        .to_owned();
                    if code.is_empty() {
                        return Err("GitHub did not send a sign-in code. Try again.".to_owned());
                    }
                    Ok::<(String, String), String>((code, url))
                })
                .await;
                let _ = self.gh_busy.try_set(false);
                match outcome {
                    Some(Ok((code, url))) => {
                        drop(set_clipboard_text(code.clone()));
                        let _ = open_url(url.clone());
                        if !self.gh_code.try_set(Some((code, url))) {
                            return;
                        }
                        for _ in 0..360 {
                            let _ = off_thread(|| std::thread::sleep(Duration::from_millis(2500))).await;
                            if self.gh_code.try_get().flatten().is_none() {
                                return;
                            }
                            let signed_in = self.cli_statuses.try_get().is_some_and(|list| {
                                list.iter().any(|c| c.kind == ForgeKind::GitHub && c.authenticated)
                            });
                            if signed_in {
                                let _ = self.gh_code.try_set(None);
                                set_github_enabled_all(self.desk, true);
                                return;
                            }
                            if let Some(n) = self.probe_nonce.try_get() {
                                let _ = self.probe_nonce.try_set(n.wrapping_add(1));
                            }
                        }
                        let _ = self.gh_code.try_set(None);
                    }
                    Some(Err(why)) => {
                        let _ = self.error.try_set(Some(why));
                    }
                    None => {
                        let _ = self.error.try_set(Some("Could not start GitHub sign-in. Try again.".to_owned()));
                    }
                }
            })
        });
    }
}

pub(super) fn page(desk: Desk, _open: Open) -> impl IntoElement {
    sync::look_all_settings(desk);
    let st = ConnectionsState::new(desk);

    // Probe locally installed `gh` / `glab` CLIs whenever the primary connected host or nonce changes.
    effect(move || {
        let _ = st.probe_nonce.get();
        let connected_hosts: Vec<Host> = desk.hosts().into_iter().filter(|h| h.has_host() && h.connected()).collect();
        untracked(|| {
            let Some(host) = primary_host(desk).filter(|h| h.connected()).or_else(|| connected_hosts.first().copied())
            else {
                st.cli_statuses.set(Vec::new());
                return;
            };
            let asker = host.asker();
            spawn(async move {
                let outcome = off_thread(move || {
                    let raw = asker.ask(Call::ProbeForgeCli {}, Duration::from_secs(6))?;
                    let val = raw.get("clis").cloned().unwrap_or(raw);
                    serde_json::from_value::<Vec<ForgeCliStatus>>(val).map_err(|e| e.to_string())
                })
                .await;
                if let Some(Ok(list)) = outcome {
                    let _ = st.cli_statuses.try_set(list);
                }
            });
        });
    });

    // Clear loopback pending banner as soon as the newly connected account arrives.
    effect(move || {
        let Some(pending) = st.pending_auth.get() else { return };
        let accounts = merged_accounts(desk);
        untracked(|| {
            let before = st.accounts_before.get_untracked();
            if accounts.iter().any(|a| a.provider == pending.provider && !before.contains(&a.id)) {
                st.pending_auth.set(None);
                st.callback_draft.set(String::new());
                st.callback_error.set(None);
            }
        });
    });

    let has_host = move || desk.hosts().iter().any(|h| h.has_host());

    let main_content = move || {
        let intro = view()
            .mb_4()
            .gap_1()
            .px_1()
            .child(note("Connect your accounts once. They stay in sync on all your paired computers."))
            .child(offline_sync_note(desk));

        view()
            .child(intro)
            .child(pending_banner(st))
            .child(dynamic(move || connected_group(st)))
            .child(dynamic(move || suggested_group(st)))
    };

    let overlay = when(
        move || st.modal.with(|m| m.is_some()),
        move || {
            dynamic(move || match st.modal.get() {
                None => view().into_element(),
                Some(Modal::Add) => add_modal(st),
                Some(Modal::GitHub) => github_modal(st),
                Some(Modal::ConnectForge { kind, self_hosted }) => connect_forge_modal(st, kind, self_hosted),
                Some(Modal::ConnectOAuth { provider }) => connect_oauth_modal(st, provider),
                Some(Modal::Custom) => custom_modal(st),
                Some(Modal::ManageForge { kind, host }) => manage_forge_modal(st, kind, host),
                Some(Modal::ManageOAuth { id }) => manage_oauth_modal(st, id),
            })
        },
    );

    view()
        .test_id("connections-page")
        .child(when(move || !has_host(), || note("Pair a computer first to connect and sync your accounts.")))
        .child(when(has_host, main_content))
        .child(overlay)
}

fn pending_banner(st: ConnectionsState) -> impl IntoElement {
    when(
        move || st.pending_auth.with(|p| p.is_some()),
        move || {
            dynamic(move || {
                let Some(started) = st.pending_auth.get() else {
                    return view().into_element();
                };
                let name = provider_display_name(&started.provider);
                let url_again = started.authorize_url.clone();
                let url_nav = url_again.clone();
                let loopback = started.loopback;
                let mut body = view()
                    .gap_2p5()
                    .test_id("connections-pending-auth")
                    .child(label(format!("Finish signing in to {name}"), Type::Body).font_weight(FontWeight::MEDIUM))
                    .child(note(if loopback {
                        format!("Finish in your browser. This page updates by itself when {name} is connected.")
                    } else {
                        format!("After approving {name} in your browser, paste the confirmation link or code below.")
                    }));
                if !loopback {
                    body = body
                        .child(
                            settings_input("Paste confirmation link or code", "Confirmation link", false)
                                .test_id("connections-callback-input")
                                .value(move || st.callback_draft.get())
                                .on_change(move |v: &str| st.callback_draft.set(v.to_owned()))
                                .on_submit(move |_: &str| st.finish_pending_auth()),
                        )
                        .child(error_line(st.callback_error));
                }
                let mut actions = view().flex_row().flex_wrap().items_center().gap_2();
                if !loopback {
                    actions = actions.child(
                        button(Variant::Primary, Size::Sm, move || {
                            if st.callback_busy.get() { "Finishing\u{2026}" } else { "Finish" }
                        })
                        .disabled(move || st.callback_busy.get())
                        .on_press(move || st.finish_pending_auth())
                        .nav_focus_in_scope(2, 60, false, move || {
                            st.finish_pending_auth();
                            true
                        }),
                    );
                }
                let cancel = move || {
                    st.pending_auth.set(None);
                    st.callback_error.set(None);
                };
                actions = actions
                    .child(
                        icon_text_button(Variant::Default, Size::Sm, Icon::External, "Open browser again")
                            .on_press(move || {
                                let _ = open_url(url_again.clone());
                            })
                            .nav_focus_in_scope(2, 61, false, move || {
                                let _ = open_url(url_nav.clone());
                                true
                            }),
                    )
                    .child(button(Variant::Ghost, Size::Sm, "Cancel").on_press(cancel).nav_focus_in_scope(
                        2,
                        62,
                        false,
                        move || {
                            cancel();
                            true
                        },
                    ));
                group_of("Signing in", spaced(body.child(actions))).into_element()
            })
        },
    )
}

/// Public code hosts already connected (through a key, a browser sign-in, or GitHub CLI), so the
/// picker does not offer them twice.
fn connected_public_forges(st: ConnectionsState) -> Vec<ForgeKind> {
    let mut out = Vec::new();
    let mut add = |kind: ForgeKind| {
        if !out.contains(&kind) {
            out.push(kind);
        }
    };
    for f in merged_forges(st.desk) {
        if f.host == default_host_for_forge(f.kind) {
            add(f.kind);
        }
    }
    for acc in merged_accounts(st.desk) {
        if let Some(kind) = forge_for_provider(&acc.provider) {
            add(kind);
        }
    }
    if st.cli_for(ForgeKind::GitHub, "github.com").is_some_and(|c| c.authenticated) {
        add(ForgeKind::GitHub);
    }
    out
}

fn add_row(st: ConnectionsState, focus: u16) -> View {
    let row = tile_row(glyph_tile(Icon::Plus), "Add connection\u{2026}", None::<View>, view())
        .test_id("connections-add")
        .on_press(move || st.open_modal(Modal::Add))
        .nav_focus_in_scope(2, focus, false, move || {
            st.open_modal(Modal::Add);
            true
        });
    view().mx(px(-6.0)).child(row)
}

fn push_row(rows: View, count: &mut u16, row: View) -> View {
    let rows = if *count > 0 { rows.child(rule_inset()) } else { rows };
    *count += 1;
    rows.child(row)
}

fn connected_group(st: ConnectionsState) -> AnyElement {
    let desk = st.desk;
    let forges = merged_forges(desk);
    let accounts = merged_accounts(desk);
    let gh_cli = st.cli_for(ForgeKind::GitHub, "github.com").filter(|c| c.authenticated);
    let mut rows = view().test_id("connections-connected-list");
    let mut count = 0u16;

    if let Some(cli) = gh_cli {
        let paused = !github_enabled(desk);
        let who = if cli.account.is_empty() { "Signed in".to_owned() } else { format!("@{}", cli.account) };
        let sub = if paused { format!("{who} \u{00b7} Turned off") } else { who };
        let row = nav_row(
            provider_tile(ProviderLogo::GitHub),
            "GitHub",
            sub,
            paused.then_some((BadgeTone::Muted, "Paused")),
            "Manage GitHub".to_owned(),
            "connections-manage-github".to_owned(),
            100,
            false,
            move || st.open_modal(Modal::GitHub),
        );
        rows = push_row(rows, &mut count, row);
    }
    for f in forges {
        let title = if default_host_for_forge(f.kind) == f.host {
            forge_label(f.kind).to_owned()
        } else {
            format!("{} \u{00b7} {}", forge_label(f.kind), f.host)
        };
        let sub = match (f.syncing, f.account.is_empty()) {
            (true, _) => waiting_text(desk),
            (false, false) => format!("@{}", f.account),
            (false, true) => f.host.clone(),
        };
        let badge = if f.syncing {
            Some((BadgeTone::Muted, "Syncing"))
        } else if !f.configured_on_primary {
            Some((BadgeTone::Attention, "Needs key"))
        } else {
            None
        };
        let kind = f.kind;
        let host = f.host.clone();
        let row = nav_row(
            logo_tile(forge_logo(kind), Icon::Code),
            title.clone(),
            sub,
            badge,
            format!("Manage {title}"),
            format!("connections-manage-forge-{}", f.host),
            100 + count,
            false,
            move || st.open_modal(Modal::ManageForge { kind, host: host.clone() }),
        );
        rows = push_row(rows, &mut count, row);
    }
    for acc in accounts {
        let title = provider_display_name(&acc.provider);
        let sub = if acc.syncing {
            format!("{} \u{00b7} {}", acc.label, waiting_text(desk))
        } else {
            format!("{} \u{00b7} {}", acc.label, plain_scope_summary(&acc.provider, &acc.scopes))
        };
        let badge = if acc.syncing {
            Some((BadgeTone::Muted, "Syncing"))
        } else {
            match acc.status {
                ConnectionStatus::NeedsReauth | ConnectionStatus::Error => Some((BadgeTone::Attention, "Reconnect")),
                ConnectionStatus::Connected | ConnectionStatus::Expiring | ConnectionStatus::Unknown => None,
            }
        };
        let id = acc.id.clone();
        let row = nav_row(
            logo_tile(provider_logo(&acc.provider), Icon::Globe),
            title.clone(),
            sub,
            badge,
            format!("Manage {title} {}", acc.label),
            format!("connections-manage-account-{}", acc.id),
            100 + count,
            false,
            move || st.open_modal(Modal::ManageOAuth { id: id.clone() }),
        );
        rows = push_row(rows, &mut count, row);
    }

    let empty = count == 0;
    if empty {
        rows = rows
            .child(view().py_2().child(note("Nothing connected yet. Add GitHub, GitLab, Google, Slack, and more.")));
    }
    rows = rows.child(rule_inset()).child(add_row(st, 300));
    group_of(if empty { "Connections" } else { "Connected" }, rows).into_element()
}

/// Shortcuts for sign-ins Icebow already found on this computer.
fn suggested_group(st: ConnectionsState) -> AnyElement {
    let taken = connected_public_forges(st);
    let Some(cli) = st.cli_for(ForgeKind::GitLab, "gitlab.com").filter(|c| c.authenticated) else {
        return view().into_element();
    };
    if taken.contains(&ForgeKind::GitLab) {
        return view().into_element();
    }
    let sub = if cli.account.is_empty() {
        "GitLab CLI is signed in on this computer".to_owned()
    } else {
        format!("GitLab CLI is signed in as @{}", cli.account)
    };
    let row = nav_row(
        provider_tile(ProviderLogo::GitLab),
        "GitLab",
        sub,
        None,
        "Connect GitLab using GitLab CLI".to_owned(),
        "connections-suggest-gitlab".to_owned(),
        320,
        false,
        move || st.open_modal(Modal::ConnectForge { kind: ForgeKind::GitLab, self_hosted: false }),
    );
    group_of("Suggested", row).into_element()
}

fn picker_section(title: &'static str, rows: View) -> View {
    view().gap_1().child(label(title, Type::Meta).px_1().text_color(|| theme().muted_foreground)).child(rows)
}

fn add_modal(st: ConnectionsState) -> AnyElement {
    let search = settings_input("Search services", "Search services", false)
        .test_id("connections-search")
        .auto_capitalize(AutoCapitalize::None)
        .auto_correct(false)
        .value(move || st.query.get())
        .on_change(move |v: &str| st.query.set(v.to_owned()));
    let body = view().p_4().gap_4().child(search).child(dynamic(move || picker_list(st)));
    dialog_frame("Add connection", "Add connection", move || st.close_modal(), body)
}

fn picker_list(st: ConnectionsState) -> AnyElement {
    let desk = st.desk;
    let q = st.query.get();
    let taken = connected_public_forges(st);
    let accounts = merged_accounts(desk);
    let gitlab_cli = st.cli_for(ForgeKind::GitLab, "gitlab.com").is_some_and(|c| c.authenticated);
    let mut col = view().gap_4().test_id("connections-picker");
    let mut focus = 100u16;

    let mut code = view();
    let mut any_code = false;
    for svc in CODE_SERVICES {
        if (!svc.self_hosted && taken.contains(&svc.kind)) || !matches_query(&q, svc.name, svc.subtitle) {
            continue;
        }
        let sub = if svc.kind == ForgeKind::GitLab && !svc.self_hosted && gitlab_cli {
            "GitLab CLI is signed in \u{00b7} One click"
        } else {
            svc.subtitle
        };
        let kind = svc.kind;
        let self_hosted = svc.self_hosted;
        let tid = format!("connections-connect-{}", svc.slug);
        code = code.child(nav_row(
            provider_tile(svc.logo),
            svc.name,
            sub,
            None,
            format!("Connect {}", svc.name),
            tid,
            focus,
            true,
            move || {
                if kind == ForgeKind::GitHub {
                    st.open_modal(Modal::GitHub);
                } else {
                    st.open_modal(Modal::ConnectForge { kind, self_hosted });
                }
            },
        ));
        focus += 1;
        any_code = true;
    }
    if any_code {
        col = col.child(picker_section("Code hosts", code));
    }

    let mut ready_rows = view();
    let mut setup_rows = view();
    let (mut any_ready, mut any_setup) = (false, false);
    for svc in APP_SERVICES {
        if !matches_query(&q, svc.name, svc.subtitle) {
            continue;
        }
        let ready = provider_ready(desk, svc.id);
        let has_account = accounts.iter().any(|a| a.provider == svc.id);
        let sub = if has_account {
            format!("{} \u{00b7} Add another account", svc.subtitle)
        } else {
            svc.subtitle.to_owned()
        };
        let id = svc.id;
        let row = nav_row(
            provider_tile(svc.logo),
            svc.name,
            sub,
            None,
            format!("Connect {}", svc.name),
            format!("connections-connect-{id}"),
            focus,
            true,
            move || st.open_modal(Modal::ConnectOAuth { provider: id.to_owned() }),
        );
        focus += 1;
        if ready {
            ready_rows = ready_rows.child(row);
            any_ready = true;
        } else {
            setup_rows = setup_rows.child(row);
            any_setup = true;
        }
    }
    if any_ready {
        col = col.child(picker_section("Apps", ready_rows));
    }
    if any_setup {
        col = col.child(picker_section(
            "Apps that need a one-time setup",
            view()
                .gap_1()
                .child(
                    note("Register a sign-in app once on the service's developer site. After that, connecting takes one click on all your computers.")
                        .px_1()
                        .pb_1(),
                )
                .child(setup_rows),
        ));
    }

    if !any_code && !any_ready && !any_setup {
        col = col.child(note("No matching services. You can still connect it below.").px_1());
    }
    let other = nav_row(
        glyph_tile(Icon::Globe),
        "Another service",
        "Anything with browser sign-in, like your company login",
        None,
        "Connect another service".to_owned(),
        "connections-add-custom".to_owned(),
        focus,
        true,
        move || st.open_modal(Modal::Custom),
    );
    col.child(picker_section("Something else", other)).into_element()
}

fn github_modal(st: ConnectionsState) -> AnyElement {
    let body = dynamic(move || {
        let cli = st.cli_for(ForgeKind::GitHub, "github.com");
        let installed = cli.as_ref().is_some_and(|c| c.installed);
        let col = view().p_4().gap_4();

        if let Some(c) = cli.as_ref().filter(|c| c.authenticated) {
            let who = if c.account.is_empty() {
                "Signed in to GitHub.".to_owned()
            } else {
                format!("Signed in to GitHub as @{}.", c.account)
            };
            let integration_row = setting(
                "Show GitHub in Icebow",
                "Pull requests, issues, and checks for your GitHub repositories.",
                toggle(
                    "Show GitHub in Icebow",
                    move || github_enabled(st.desk),
                    move |on| set_github_enabled_all(st.desk, on),
                ),
                false,
            );
            return col
                .child(note(who))
                .child(rule())
                .child(integration_row)
                .child(rule())
                .child(github_sign_out(st))
                .into_element();
        }

        if let Some((code, url)) = st.gh_code.get() {
            let url_nav = url.clone();
            let cancel = move || st.gh_code.set(None);
            return col
                .child(note("Enter this code on the GitHub page that just opened. It is already copied."))
                .child(copy_box(st, code, Type::Head, 140))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .text_color(|| theme().muted_foreground)
                        .child(icon(Icon::Refresh, 12.0))
                        .child(label("Waiting for GitHub\u{2026}", Type::Micro)),
                )
                .child(error_line(st.error))
                .child(
                    view()
                        .flex_row()
                        .justify_end()
                        .items_center()
                        .gap_2()
                        .child(button(Variant::Default, Size::Md, "Cancel").on_press(cancel).nav_focus_in_trap(
                            0,
                            200,
                            false,
                            move || {
                                cancel();
                                true
                            },
                        ))
                        .child(
                            icon_text_button(Variant::Primary, Size::Md, Icon::External, "Open GitHub again")
                                .on_press(move || {
                                    let _ = open_url(url.clone());
                                })
                                .nav_focus_in_trap(0, 210, false, move || {
                                    let _ = open_url(url_nav.clone());
                                    true
                                }),
                        ),
                )
                .into_element();
        }

        if installed {
            let start = move || st.start_github_login();
            return col
                .child(note(
                    "Sign in with your GitHub account in the browser. You will get a short code to confirm it is you.",
                ))
                .child(error_line(st.error))
                .child(
                    view().flex_row().justify_end().child(
                        button(Variant::Primary, Size::Md, move || {
                            if st.gh_busy.get() { "Starting\u{2026}" } else { "Sign in with GitHub" }
                        })
                        .test_id("connections-github-sign-in")
                        .disabled(move || st.gh_busy.get())
                        .on_press(start)
                        .nav_focus_in_trap(0, 210, false, move || {
                            start();
                            true
                        }),
                    ),
                )
                .into_element();
        }

        let get_cli = || {
            let _ = open_url(GITHUB_CLI_URL.to_owned());
        };
        col.child(note(
            "Icebow talks to GitHub through GitHub CLI, a free tool from GitHub. Install it on this computer, then check again.",
        ))
        .child(
            view()
                .flex_row()
                .justify_end()
                .items_center()
                .gap_2()
                .child(
                    icon_text_button(Variant::Default, Size::Md, Icon::External, "Get GitHub CLI")
                        .on_press(get_cli)
                        .nav_focus_in_trap(0, 200, false, move || {
                            get_cli();
                            true
                        }),
                )
                .child(
                    icon_text_button(Variant::Primary, Size::Md, Icon::Refresh, "Check again")
                        .on_press(move || st.probe_clis_now())
                        .nav_focus_in_trap(0, 210, false, move || {
                            st.probe_clis_now();
                            true
                        }),
                ),
        )
        .into_element()
    });
    dialog_frame("GitHub", "GitHub", move || st.close_modal(), body)
}

/// Selectable text with a Copy button: a one-time code or an address to paste elsewhere.
fn copy_box(st: ConnectionsState, text: String, size: Type, focus: u16) -> View {
    let text_nav = text.clone();
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(|| corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().muted)
        .child(mono(text.clone(), size).flex_1().min_w(px(0.0)))
        .child(
            icon_text_button(Variant::Default, Size::Xs, Icon::Copy, move || {
                if st.copied_cmd.get() { "Copied" } else { "Copy" }
            })
            .on_press(move || {
                drop(set_clipboard_text(text.clone()));
                st.copied_cmd.set(true);
            })
            .nav_focus_in_trap(0, focus, false, move || {
                drop(set_clipboard_text(text_nav.clone()));
                st.copied_cmd.set(true);
                true
            }),
        )
}

fn connect_forge_modal(st: ConnectionsState, kind: ForgeKind, self_hosted: bool) -> AnyElement {
    let name = forge_label(kind);
    let title = if self_hosted { format!("Connect {name} on your server") } else { format!("Connect {name}") };
    let browser = if self_hosted {
        None
    } else {
        forge_oauth(kind).filter(|(provider, _)| untracked(|| provider_ready(st.desk, provider)))
    };
    let body = view().p_4().gap_4();
    let body = match browser {
        Some((provider, scopes)) => {
            let submit = move || {
                st.start_oauth(provider.to_owned(), scopes.iter().map(|s| (*s).to_owned()).collect(), false);
            };
            body.child(note(format!(
                "Sign in to {name} in your browser. The connection stays in sync on all your paired computers."
            )))
            .child(error_line(st.error))
            .child(
                view()
                    .flex_row()
                    .justify_end()
                    .items_center()
                    .gap_2()
                    .child(
                        button(Variant::Default, Size::Md, "Cancel")
                            .on_press(move || st.close_modal())
                            .nav_focus_in_trap(0, 200, false, move || {
                                st.close_modal();
                                true
                            }),
                    )
                    .child(
                        button(Variant::Primary, Size::Md, move || {
                            if st.busy.get() {
                                SharedString::from("Opening\u{2026}")
                            } else {
                                SharedString::from(format!("Continue with {name}"))
                            }
                        })
                        .test_id("connections-forge-continue")
                        .disabled(move || st.busy.get())
                        .on_press(submit)
                        .nav_focus_in_trap(0, 210, false, move || {
                            submit();
                            true
                        }),
                    ),
            )
        }
        None => body.child(forge_setup_fields(st, kind, self_hosted)),
    };
    dialog_frame("Connect code host", title, move || st.close_modal(), body)
}

/// Key-based setup for code hosts without browser sign-in (self-hosted servers, or public hosts
/// before Icebow has a sign-in app for them).
fn forge_setup_fields(st: ConnectionsState, kind: ForgeKind, self_hosted: bool) -> View {
    let name = forge_label(kind);
    let default_host = default_host_for_forge(kind);
    let cli_section = dynamic(move || {
        if kind != ForgeKind::GitLab || self_hosted {
            return view().into_element();
        }
        let Some(cli) = st.cli_for(ForgeKind::GitLab, "gitlab.com").filter(|c| c.authenticated) else {
            return view().into_element();
        };
        let label_text = if cli.account.is_empty() {
            "Use GitLab CLI sign-in".to_owned()
        } else {
            format!("Continue as @{}", cli.account)
        };
        view()
            .gap_3()
            .child(note("GitLab CLI is already signed in on this computer. Icebow can use that sign-in."))
            .child(
                view().flex_row().child(
                    button(Variant::Primary, Size::Md, label_text)
                        .disabled(move || st.busy.get())
                        .on_press(move || st.import_cli(ForgeKind::GitLab, "gitlab.com".to_owned()))
                        .nav_focus_in_trap(0, 100, false, move || {
                            st.import_cli(ForgeKind::GitLab, "gitlab.com".to_owned());
                            true
                        }),
                ),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(rule().flex_1())
                    .child(label("or paste a key", Type::Micro).text_color(|| theme().muted_foreground))
                    .child(rule().flex_1()),
            )
            .into_element()
    });

    let host_field = when(
        move || self_hosted,
        move || {
            view().gap_1().child(label("Server address", Type::Micro).font_weight(FontWeight::MEDIUM)).child(
                settings_input("git.company.com", "Server address", false)
                    .test_id("connections-forge-host")
                    .auto_capitalize(AutoCapitalize::None)
                    .auto_correct(false)
                    .value(move || st.host_draft.get())
                    .on_change(move |v: &str| st.host_draft.set(v.to_owned())),
            )
        },
    );

    let how = match kind {
        ForgeKind::Bitbucket => "Open Bitbucket and create an app password that can read and write repositories and pull requests. Paste it below as your-username:password.".to_owned(),
        _ => format!("Open {name} to create a key for Icebow (the right options are filled in where possible), then paste it below."),
    };

    let open = move || {
        let current_host = if self_hosted { st.host_draft.get_untracked() } else { default_host.to_owned() };
        if let Some(url) = forge_approval_url(kind, &current_host) {
            let _ = open_url(url);
        } else {
            st.error.set(Some("Enter the server address first so Icebow knows where to open.".to_owned()));
        }
    };
    let open_btn = icon_text_button(Variant::Default, Size::Sm, Icon::External, format!("Open {name}"))
        .on_press(open)
        .nav_focus_in_trap(0, 120, false, move || {
            open();
            true
        });

    let submit = move || {
        let target_host = if self_hosted { st.host_draft.get_untracked() } else { default_host.to_owned() };
        st.save_forge(kind, target_host, st.key_draft.get_untracked(), true);
    };
    let key_placeholder = if kind == ForgeKind::Bitbucket { "your-username:password" } else { "Paste key" };

    let actions = view()
        .flex_row()
        .justify_end()
        .items_center()
        .gap_2()
        .child(button(Variant::Default, Size::Md, "Cancel").on_press(move || st.close_modal()).nav_focus_in_trap(
            0,
            200,
            false,
            move || {
                st.close_modal();
                true
            },
        ))
        .child(
            button(Variant::Primary, Size::Md, move || if st.busy.get() { "Checking\u{2026}" } else { "Connect" })
                .test_id("connections-forge-submit")
                .disabled(move || st.busy.get())
                .on_press(submit)
                .nav_focus_in_trap(0, 210, false, move || {
                    submit();
                    true
                }),
        );

    view()
        .gap_3()
        .child(cli_section)
        .child(host_field)
        .child(note(how))
        .child(view().flex_row().child(open_btn))
        .child(
            view().gap_1().child(label(format!("Key from {name}"), Type::Micro).font_weight(FontWeight::MEDIUM)).child(
                settings_input(key_placeholder, "Key", true)
                    .test_id("connections-forge-key")
                    .value(move || st.key_draft.get())
                    .on_change(move |v: &str| st.key_draft.set(v.to_owned()))
                    .on_submit(move |_: &str| submit()),
            ),
        )
        .child(error_line(st.error))
        .child(actions)
}

fn labeled<M>(title: &'static str, field: impl nsh_core::element::IntoChild<M>) -> View {
    view().gap_1().child(label(title, Type::Micro).font_weight(FontWeight::MEDIUM)).child(field)
}

/// Client ID / secret fields plus the callback address, for registering your own sign-in app.
fn own_app_fields(st: ConnectionsState) -> View {
    view()
        .gap_3()
        .child(
            view()
                .gap_1()
                .child(
                    label("Callback address to enter on the developer site", Type::Micro)
                        .font_weight(FontWeight::MEDIUM),
                )
                .child(copy_box(st, LOCAL_CALLBACK.to_owned(), Type::Step, 160)),
        )
        .child(labeled(
            "Client ID",
            settings_input("Paste client ID", "Client ID", false)
                .test_id("connections-oauth-client-id")
                .auto_capitalize(AutoCapitalize::None)
                .auto_correct(false)
                .value(move || st.app_id_draft.get())
                .on_change(move |v: &str| st.app_id_draft.set(v.to_owned())),
        ))
        .child(labeled(
            "Client secret (if your app has one)",
            settings_input("Leave empty if there is none", "Client secret", true)
                .test_id("connections-oauth-client-secret")
                .value(move || st.app_secret_draft.get())
                .on_change(move |v: &str| st.app_secret_draft.set(v.to_owned())),
        ))
}

fn connect_oauth_modal(st: ConnectionsState, provider: String) -> AnyElement {
    let name = provider_display_name(&provider);
    let title = format!("Connect {name}");
    let ready = untracked(|| provider_ready(st.desk, &provider));
    let console = console_url(&provider);
    let prov_for_body = provider.clone();
    let body = dynamic(move || {
        let prov = prov_for_body.clone();
        let name = provider_display_name(&prov);
        let perms = permissions_for_provider(&prov);
        let show_fields = !ready || st.show_custom_app_fields.get();
        let mut col = view().p_4().gap_4();

        if !ready {
            let open = move || {
                if let Some(url) = console {
                    let _ = open_url(url.to_owned());
                }
            };
            let mut setup = view().gap_2().child(note(format!(
                "{name} needs a sign-in app registered once on its developer site, by you or your admin. It is saved for all your paired computers, so you only do this once."
            )));
            if console.is_some() {
                setup = setup.child(
                    view().flex_row().child(
                        icon_text_button(
                            Variant::Default,
                            Size::Sm,
                            Icon::External,
                            format!("Open {name} developer site"),
                        )
                        .on_press(open)
                        .nav_focus_in_trap(0, 110, false, move || {
                            open();
                            true
                        }),
                    ),
                );
            }
            col = col.child(setup);
        }

        if !perms.is_empty() {
            let mut list =
                view().gap_1p5().child(label("What Icebow can access", Type::Micro).font_weight(FontWeight::MEDIUM));
            for opt in perms {
                let scope_str = opt.scope;
                let checked = move || st.selected_scopes.with(|s| s.contains(scope_str));
                let on_change = move |on: bool| {
                    let mut next = st.selected_scopes.get_untracked();
                    if on {
                        next.insert(scope_str.to_owned());
                    } else {
                        next.remove(scope_str);
                    }
                    st.selected_scopes.set(next);
                };
                list = list.child(check_option(opt.label, checked, on_change));
            }
            col = col.child(list);
            let selected = st.selected_scopes.get();
            for opt in perms {
                if selected.contains(opt.scope)
                    && let Some(warn) = opt.warning
                {
                    col = col.child(warning_strip(warn.to_owned()));
                }
            }
        } else if ready {
            col = col.child(note(format!(
                "Sign in with {name} in your browser. The connection stays in sync on all your paired computers."
            )));
        }

        if ready {
            let toggle_text = if show_fields { "Use the built-in app" } else { "Use my own sign-in app" };
            let chevron = if show_fields { Icon::ChevronDown } else { Icon::ChevronRight };
            col = col.child(
                view().flex_row().child(
                    icon_text_button(Variant::Ghost, Size::Xs, chevron, toggle_text)
                        .on_press(move || st.show_custom_app_fields.set(!st.show_custom_app_fields.get_untracked()))
                        .nav_focus_in_trap(0, 150, false, move || {
                            st.show_custom_app_fields.set(!st.show_custom_app_fields.get_untracked());
                            true
                        }),
                ),
            );
        }
        if show_fields {
            col = col.child(own_app_fields(st));
        }
        col = col.child(error_line(st.error));

        let prov_submit = prov.clone();
        let submit = move || {
            let scopes: Vec<String> = st.selected_scopes.get_untracked().into_iter().collect();
            let save_app = !ready || st.show_custom_app_fields.get_untracked();
            st.start_oauth(prov_submit.clone(), scopes, save_app);
        };
        let submit_nav = submit.clone();
        let cta = format!("Continue with {name}");
        let actions = view()
            .flex_row()
            .justify_end()
            .items_center()
            .gap_2()
            .child(button(Variant::Default, Size::Md, "Cancel").on_press(move || st.close_modal()).nav_focus_in_trap(
                0,
                200,
                false,
                move || {
                    st.close_modal();
                    true
                },
            ))
            .child(
                button(Variant::Primary, Size::Md, move || {
                    if st.busy.get() { SharedString::from("Opening\u{2026}") } else { SharedString::from(cta.clone()) }
                })
                .test_id("connections-oauth-continue")
                .disabled(move || st.busy.get())
                .on_press(submit)
                .nav_focus_in_trap(0, 210, false, move || {
                    submit_nav();
                    true
                }),
            );
        col.child(actions).into_element()
    });
    dialog_frame("Connect service", title, move || st.close_modal(), body)
}

fn custom_modal(st: ConnectionsState) -> AnyElement {
    let body = dynamic(move || {
        let show_more = st.show_advanced_urls.get();
        let chevron = if show_more { Icon::ChevronDown } else { Icon::ChevronRight };
        let submit = move || {
            let raw_name = st.custom_name_draft.get_untracked().trim().to_ascii_lowercase();
            let id: String = raw_name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' })
                .collect::<String>()
                .trim_matches('-')
                .to_owned();
            if id.is_empty() {
                st.error.set(Some("Enter a name for this service.".to_owned()));
                return;
            }
            if st.auth_url_draft.get_untracked().trim().is_empty()
                || st.token_url_draft.get_untracked().trim().is_empty()
            {
                st.show_advanced_urls.set(true);
                st.error.set(Some("Use Find details, or fill in both addresses under More options.".to_owned()));
                return;
            }
            st.start_oauth(id, Vec::new(), true);
        };

        let mut col = view()
            .p_4()
            .gap_3()
            .child(note(
                "Connect any service that offers browser sign-in, like your company login. For a Git server, choose GitLab or Gitea from the list instead.",
            ))
            .child(labeled(
                "Name",
                settings_input("Company SSO", "Name", false)
                    .value(move || st.custom_name_draft.get())
                    .on_change(move |v: &str| st.custom_name_draft.set(v.to_owned())),
            ))
            .child(labeled(
                "Service address",
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        settings_input("sso.company.com", "Service address", false)
                            .auto_capitalize(AutoCapitalize::None)
                            .auto_correct(false)
                            .value(move || st.issuer_draft.get())
                            .on_change(move |v: &str| st.issuer_draft.set(v.to_owned())),
                    )
                    .child(
                        button(Variant::Default, Size::Md, move || {
                            if st.discover_busy.get() { "Looking\u{2026}" } else { "Find details" }
                        })
                        .disabled(move || st.discover_busy.get())
                        .on_press(move || st.discover_custom_oauth())
                        .nav_focus_in_trap(0, 130, false, move || {
                            st.discover_custom_oauth();
                            true
                        }),
                    ),
            ))
            .child(own_app_fields(st))
            .child(
                view().flex_row().child(
                    icon_text_button(Variant::Ghost, Size::Xs, chevron, "More options")
                        .on_press(move || st.show_advanced_urls.set(!st.show_advanced_urls.get_untracked()))
                        .nav_focus_in_trap(0, 170, false, move || {
                            st.show_advanced_urls.set(!st.show_advanced_urls.get_untracked());
                            true
                        }),
                ),
            );
        if show_more {
            col = col
                .child(labeled(
                    "Sign-in page address",
                    settings_input("https://\u{2026}/authorize", "Sign-in page address", false)
                        .auto_capitalize(AutoCapitalize::None)
                        .auto_correct(false)
                        .value(move || st.auth_url_draft.get())
                        .on_change(move |v: &str| st.auth_url_draft.set(v.to_owned())),
                ))
                .child(labeled(
                    "Code exchange address",
                    settings_input("https://\u{2026}/token", "Code exchange address", false)
                        .auto_capitalize(AutoCapitalize::None)
                        .auto_correct(false)
                        .value(move || st.token_url_draft.get())
                        .on_change(move |v: &str| st.token_url_draft.set(v.to_owned())),
                ));
        }
        col.child(error_line(st.error))
            .child(
                view()
                    .flex_row()
                    .justify_end()
                    .items_center()
                    .gap_2()
                    .child(
                        button(Variant::Default, Size::Md, "Cancel")
                            .on_press(move || st.close_modal())
                            .nav_focus_in_trap(0, 200, false, move || {
                                st.close_modal();
                                true
                            }),
                    )
                    .child(
                        button(Variant::Primary, Size::Md, move || {
                            if st.busy.get() { "Opening\u{2026}" } else { "Save and continue" }
                        })
                        .disabled(move || st.busy.get())
                        .on_press(submit)
                        .nav_focus_in_trap(0, 210, false, move || {
                            submit();
                            true
                        }),
                    ),
            )
            .into_element()
    });
    dialog_frame("Add another service", "Another service", move || st.close_modal(), body)
}

/// Inline confirmation step: disconnecting removes the account from every paired computer.
/// Sign out of GitHub: one quiet button, then a confirmation that says what else loses access.
fn github_sign_out(st: ConnectionsState) -> AnyElement {
    dynamic(move || {
        if !st.confirming_disconnect.get() {
            let ask = move || {
                st.error.set(None);
                st.confirming_disconnect.set(true);
            };
            return view()
                .flex_row()
                .justify_end()
                .child(
                    row_button("Sign out\u{2026}", true)
                        .test_id("connections-github-sign-out")
                        .on_press(ask)
                        .nav_focus_in_trap(0, 220, false, move || {
                            ask();
                            true
                        }),
                )
                .into_element();
        }
        let back = move || {
            st.confirming_disconnect.set(false);
            st.error.set(None);
        };
        let confirm = move || st.sign_out_github();
        view()
            .gap_3()
            .child(note(
                "This signs GitHub CLI out on this computer, so Git and other tools here that use it lose access too. You can sign in again anytime.",
            ))
            .child(error_line(st.error))
            .child(
                view()
                    .flex_row()
                    .justify_end()
                    .items_center()
                    .gap_2()
                    .child(button(Variant::Default, Size::Sm, "Cancel").on_press(back).nav_focus_in_trap(
                        0,
                        220,
                        false,
                        move || {
                            back();
                            true
                        },
                    ))
                    .child(
                        row_button(move || if st.busy.get() { "Signing out\u{2026}" } else { "Sign out of GitHub" }, true)
                            .test_id("connections-github-confirm-sign-out")
                            .disabled(move || st.busy.get())
                            .on_press(confirm)
                            .nav_focus_in_trap(0, 230, false, move || {
                                confirm();
                                true
                            }),
                    ),
            )
            .into_element()
    })
    .into_element()
}

fn disconnect_confirm(st: ConnectionsState, name: String, on_confirm: impl Fn() + Clone + 'static) -> View {
    let confirm_nav = on_confirm.clone();
    let back = move || {
        st.confirming_disconnect.set(false);
        st.error.set(None);
    };
    view()
        .gap_3()
        .child(note(format!("This removes {name} from all your paired computers. You can connect it again anytime.")))
        .child(error_line(st.error))
        .child(
            view()
                .flex_row()
                .justify_end()
                .items_center()
                .gap_2()
                .child(button(Variant::Default, Size::Sm, "Cancel").on_press(back).nav_focus_in_trap(
                    0,
                    180,
                    false,
                    move || {
                        back();
                        true
                    },
                ))
                .child(
                    row_button(
                        move || if st.busy.get() { "Disconnecting\u{2026}" } else { "Disconnect everywhere" },
                        true,
                    )
                    .test_id("connections-confirm-disconnect")
                    .disabled(move || st.busy.get())
                    .on_press(move || on_confirm())
                    .nav_focus_in_trap(0, 190, false, move || {
                        confirm_nav();
                        true
                    }),
                ),
        )
}

/// One status line for a manage dialog: an exception badge (if any) and plain detail text.
fn status_line(badge: Option<(BadgeTone, &'static str)>, detail: String) -> View {
    let mut line = view().flex_row().items_center().gap_2();
    if let Some((tone, text)) = badge {
        line = line.child(status_badge(tone, text));
    }
    line.child(note(detail).flex_1().min_w(px(0.0)))
}

fn manage_forge_modal(st: ConnectionsState, kind: ForgeKind, host: String) -> AnyElement {
    let title = forge_label(kind).to_owned();
    let title_body = title.clone();
    let host_for_body = host.clone();
    let body = dynamic(move || {
        let title = title_body.clone();
        let host = host_for_body.clone();
        let Some(entry) = merged_forges(st.desk).into_iter().find(|f| f.kind == kind && f.host == host) else {
            return view().p_4().child(note("This connection has been removed.")).into_element();
        };
        let badge = if entry.syncing {
            Some((BadgeTone::Muted, "Syncing"))
        } else if !entry.configured_on_primary {
            Some((BadgeTone::Attention, "Needs key"))
        } else {
            None
        };
        let detail =
            if entry.account.is_empty() { host.clone() } else { format!("@{} \u{00b7} {host}", entry.account) };
        let mut col = view().p_4().gap_4().child(status_line(badge, detail));
        if entry.syncing {
            col = col.child(note(format!("{}. The latest key arrives when it does.", waiting_text(st.desk))));
        }

        if st.confirming_disconnect.get() {
            let host_remove = host.clone();
            let name = if default_host_for_forge(kind) == host { title.clone() } else { format!("{title} ({host})") };
            return col
                .child(rule())
                .child(disconnect_confirm(st, name, move || st.remove_forge(kind, host_remove.clone())))
                .into_element();
        }

        if st.show_update_key.get() {
            let host_update = host.clone();
            let submit = move || st.save_forge(kind, host_update.clone(), st.key_draft.get_untracked(), false);
            let submit_nav = submit.clone();
            let submit_enter = submit.clone();
            let open_host = host.clone();
            let open = move || {
                if let Some(url) = forge_approval_url(kind, &open_host) {
                    let _ = open_url(url);
                }
            };
            let open_nav = open.clone();
            let cancel = move || {
                st.show_update_key.set(false);
                st.error.set(None);
            };
            return col
                .child(rule())
                .child(note(format!("Create a new key in {title}, then paste it here.")))
                .child(
                    view().flex_row().child(
                        icon_text_button(Variant::Default, Size::Sm, Icon::External, format!("Open {title}"))
                            .on_press(open)
                            .nav_focus_in_trap(0, 150, false, move || {
                                open_nav();
                                true
                            }),
                    ),
                )
                .child(
                    settings_input("Paste new key", "New key", true)
                        .value(move || st.key_draft.get())
                        .on_change(move |v: &str| st.key_draft.set(v.to_owned()))
                        .on_submit(move |_: &str| submit_enter()),
                )
                .child(error_line(st.error))
                .child(
                    view()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(button(Variant::Default, Size::Sm, "Cancel").on_press(cancel).nav_focus_in_trap(
                            0,
                            200,
                            false,
                            move || {
                                cancel();
                                true
                            },
                        ))
                        .child(
                            button(Variant::Primary, Size::Sm, move || {
                                if st.busy.get() { "Checking\u{2026}" } else { "Save key" }
                            })
                            .disabled(move || st.busy.get())
                            .on_press(submit)
                            .nav_focus_in_trap(0, 210, false, move || {
                                submit_nav();
                                true
                            }),
                        ),
                )
                .into_element();
        }

        let replace = move || {
            st.key_draft.set(String::new());
            st.error.set(None);
            st.show_update_key.set(true);
        };
        let ask = move || {
            st.error.set(None);
            st.confirming_disconnect.set(true);
        };
        col.child(error_line(st.error))
            .child(
                view()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(row_button("Disconnect\u{2026}", true).on_press(ask).nav_focus_in_trap(
                        0,
                        180,
                        false,
                        move || {
                            ask();
                            true
                        },
                    ))
                    .child(button(Variant::Default, Size::Sm, "Replace key").on_press(replace).nav_focus_in_trap(
                        0,
                        190,
                        false,
                        move || {
                            replace();
                            true
                        },
                    )),
            )
            .into_element()
    });
    dialog_frame("Manage connection", title, move || st.close_modal(), body)
}

fn manage_oauth_modal(st: ConnectionsState, id: String) -> AnyElement {
    let acc_now = untracked(|| merged_accounts(st.desk)).into_iter().find(|a| a.id == id);
    let title = acc_now.as_ref().map(|a| provider_display_name(&a.provider)).unwrap_or_else(|| "Account".to_owned());
    let id_for_body = id.clone();
    let body = dynamic(move || {
        let id = id_for_body.clone();
        let Some(acc) = merged_accounts(st.desk).into_iter().find(|a| a.id == id) else {
            return view().p_4().child(note("This account has been disconnected.")).into_element();
        };
        let name = provider_display_name(&acc.provider);
        let badge = if acc.syncing {
            Some((BadgeTone::Muted, "Syncing"))
        } else {
            match acc.status {
                ConnectionStatus::NeedsReauth | ConnectionStatus::Error => Some((BadgeTone::Attention, "Reconnect")),
                ConnectionStatus::Connected | ConnectionStatus::Expiring | ConnectionStatus::Unknown => None,
            }
        };
        let mut col = view().p_4().gap_4().child(status_line(badge, acc.label.clone()));
        if matches!(acc.status, ConnectionStatus::NeedsReauth | ConnectionStatus::Error) && !acc.syncing {
            col = col.child(note(format!("{name} needs you to sign in again before Icebow can use it.")));
        }
        col = col.child(labeled("Access", note(plain_scope_summary(&acc.provider, &acc.scopes))));
        if acc.syncing {
            col = col.child(note(format!("{}. The latest sign-in arrives when it does.", waiting_text(st.desk))));
        }
        for warn in acc.scope_warnings.clone() {
            col = col.child(warning_strip(warn));
        }

        if st.confirming_disconnect.get() {
            let id_remove = acc.id.clone();
            return col
                .child(rule())
                .child(disconnect_confirm(st, format!("{name} ({})", acc.label), move || {
                    st.remove_account(id_remove.clone())
                }))
                .into_element();
        }

        let reconnect_to = match forge_for_provider(&acc.provider) {
            Some(kind) => Modal::ConnectForge { kind, self_hosted: false },
            None => Modal::ConnectOAuth { provider: acc.provider.clone() },
        };
        let reconnect_nav = reconnect_to.clone();
        let needs_reauth = badge.is_some_and(|(tone, _)| tone == BadgeTone::Attention);
        let ask = move || {
            st.error.set(None);
            st.confirming_disconnect.set(true);
        };
        col.child(error_line(st.error))
            .child(
                view()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(row_button("Disconnect\u{2026}", true).on_press(ask).nav_focus_in_trap(
                        0,
                        180,
                        false,
                        move || {
                            ask();
                            true
                        },
                    ))
                    .child(
                        button(
                            if needs_reauth { Variant::Primary } else { Variant::Default },
                            Size::Sm,
                            "Reconnect\u{2026}",
                        )
                        .on_press(move || st.open_modal(reconnect_to.clone()))
                        .nav_focus_in_trap(0, 190, false, move || {
                            st.open_modal(reconnect_nav.clone());
                            true
                        }),
                    ),
            )
            .into_element()
    });
    dialog_frame("Manage account", title, move || st.close_modal(), body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forge_defaults_and_approval_urls_cover_supported_hosts() {
        assert_eq!(default_host_for_forge(ForgeKind::GitLab), "gitlab.com");
        assert_eq!(default_host_for_forge(ForgeKind::Codeberg), "codeberg.org");
        assert_eq!(default_host_for_forge(ForgeKind::Bitbucket), "bitbucket.org");
        assert_eq!(default_host_for_forge(ForgeKind::Gitea), "");
        assert_eq!(forge_label(ForgeKind::Gitea), "Gitea or Forgejo");
        assert_eq!(
            forge_approval_url(ForgeKind::GitLab, "git.corp.internal").as_deref(),
            Some("https://git.corp.internal/-/user_settings/personal_access_tokens?name=Icebow&scopes=api,read_user")
        );
        assert_eq!(forge_approval_url(ForgeKind::Gitea, ""), None);
    }

    #[test]
    fn parse_oauth_callback_input_handles_mobile_scheme_urls_and_raw_codes() {
        assert_eq!(parse_oauth_callback_input("   "), None);
        assert_eq!(parse_oauth_callback_input("abc123"), Some(("abc123".into(), None)));
        assert_eq!(
            parse_oauth_callback_input("icebow://oauth/callback?state=st_42&code=4%2F0AQlEd8"),
            Some(("4/0AQlEd8".into(), Some("st_42".into())))
        );
        assert_eq!(
            parse_oauth_callback_input("http://127.0.0.1:51234/oauth/callback?code=xyz&state=s1#frag"),
            Some(("xyz".into(), Some("s1".into())))
        );
        assert_eq!(parse_oauth_callback_input("icebow://oauth/callback?error=access_denied"), None);
    }

    #[test]
    fn plain_scope_summary_hides_raw_oauth_urls() {
        let summary = plain_scope_summary(
            "google",
            &[
                "openid".into(),
                "email".into(),
                "https://www.googleapis.com/auth/calendar.readonly".into(),
                "https://www.googleapis.com/auth/gmail.readonly".into(),
            ],
        );
        assert_eq!(summary, "Calendar, Email");
        assert!(!summary.contains("googleapis"));
        assert_eq!(plain_scope_summary("notion", &[]), "Signed in");
    }

    #[test]
    fn default_scopes_start_with_read_only_presets() {
        assert_eq!(default_scopes_for_provider("google"), vec!["https://www.googleapis.com/auth/calendar.readonly"]);
        assert_eq!(default_scopes_for_provider("linear"), vec!["read"]);
        assert!(default_scopes_for_provider("notion").is_empty());
    }

    #[test]
    fn picker_search_matches_names_and_subtitles() {
        assert!(matches_query("", "Google", "Calendar and Gmail"));
        assert!(matches_query("  gmail ", "Google", "Calendar and Gmail"));
        assert!(matches_query("GIT", "Gitea or Forgejo", "Your own Git server"));
        assert!(!matches_query("jira", "Slack", "Channels and messages"));
    }

    #[test]
    fn code_host_accounts_show_as_their_code_host() {
        assert_eq!(provider_display_name("gitlab"), "GitLab");
        assert_eq!(provider_display_name("codeberg"), "Codeberg");
        assert_eq!(provider_logo("bitbucket"), Some(ProviderLogo::Bitbucket));
        assert_eq!(forge_logo(ForgeKind::GitHub), Some(ProviderLogo::GitHub));
        assert_eq!(forge_logo(ForgeKind::Gitea), None);
        assert_eq!(forge_logo(ForgeKind::Unknown), None);
        assert_eq!(provider_logo("not-a-service"), None);
        assert_eq!(forge_oauth(ForgeKind::GitLab).map(|(p, _)| p), Some("gitlab"));
        assert!(forge_oauth(ForgeKind::Gitea).is_none());
        assert!(console_url("google").is_some_and(|u| u.starts_with("https://")));
        assert!(app_service("google").is_some_and(|s| !s.subtitle.contains("files")));
    }
}
