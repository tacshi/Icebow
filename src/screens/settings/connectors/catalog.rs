//! What Icebow knows about each service it can connect to: code hosts, apps, the permissions
//! they offer, their logos and consoles, and how to read a pasted sign-in callback.

use icebow_proto::ForgeKind;
use nsh_core::prelude::*;

use crate::{
    i18n::{tr_args_string, tr_or_literal, tr_string},
    ui::{Icon, ProviderLogo, glyph_tile, provider_tile},
};

/// Where users paste the callback address when they register their own sign-in app.
/// Icebow binds an ephemeral port on `127.0.0.1` and accepts only `/oauth/callback`.
pub(super) const LOCAL_CALLBACK: &str = "http://127.0.0.1/oauth/callback";
pub(super) const GITHUB_CLI_URL: &str = "https://cli.github.com";

#[derive(Debug, Clone, Copy)]
pub(super) struct CodeService {
    pub(super) kind: ForgeKind,
    /// Picker row test-id slug (`connectors-connect-{slug}`); distinct per row even when two
    /// rows share a [`ForgeKind`] (self-hosted GitLab, Gitea, and Forgejo).
    pub(super) slug: &'static str,
    pub(super) name: &'static str,
    pub(super) subtitle: &'static str,
    pub(super) logo: ProviderLogo,
    pub(super) self_hosted: bool,
}

pub(super) const CODE_SERVICES: &[CodeService] = &[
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
        subtitle: "Connects with its address and a key",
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
pub(super) struct AppService {
    pub(super) id: &'static str,
    pub(super) name: &'static str,
    pub(super) subtitle: &'static str,
    pub(super) logo: ProviderLogo,
    /// Developer page where someone registers a sign-in app when Icebow has none built in.
    pub(super) console: &'static str,
    /// Page where someone creates a personal API key, for services Icebow supports without OAuth.
    pub(super) api_key_url: Option<&'static str>,
    /// Whether Icebow can use browser OAuth for this service (Discord only supports Bot tokens for
    /// reading and posting channel messages).
    pub(super) supports_oauth: bool,
    /// Whether Icebow or a bundled plugin in `plugins/` uses this connector today.
    pub(super) has_plugin: bool,
}

pub(super) const APP_SERVICES: &[AppService] = &[
    AppService {
        id: "google",
        name: "Google",
        subtitle: "Calendar and Gmail",
        logo: ProviderLogo::Google,
        console: "https://console.cloud.google.com/apis/credentials",
        api_key_url: None,
        supports_oauth: true,
        has_plugin: false,
    },
    AppService {
        id: "microsoft",
        name: "Microsoft",
        subtitle: "Outlook mail and calendar",
        logo: ProviderLogo::Microsoft,
        console: "https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade",
        api_key_url: None,
        supports_oauth: true,
        has_plugin: false,
    },
    AppService {
        id: "linear",
        name: "Linear",
        subtitle: "Issues, cycles, and projects",
        logo: ProviderLogo::Linear,
        console: "https://linear.app/settings/api/applications/new",
        api_key_url: Some("https://linear.app/settings/account/security"),
        supports_oauth: true,
        has_plugin: true,
    },
    AppService {
        id: "slack",
        name: "Slack",
        subtitle: "Channels and messages",
        logo: ProviderLogo::Slack,
        console: "https://api.slack.com/apps",
        api_key_url: Some("https://api.slack.com/apps"),
        supports_oauth: true,
        has_plugin: true,
    },
    AppService {
        id: "notion",
        name: "Notion",
        subtitle: "Pages and databases",
        logo: ProviderLogo::Notion,
        console: "https://app.notion.com/developers/connections",
        api_key_url: Some("https://app.notion.com/developers/connections"),
        supports_oauth: true,
        has_plugin: true,
    },
    AppService {
        id: "atlassian",
        name: "Atlassian",
        subtitle: "Jira and Confluence",
        logo: ProviderLogo::Atlassian,
        console: "https://developer.atlassian.com/console/myapps/",
        api_key_url: Some("https://id.atlassian.com/manage-profile/security/api-tokens"),
        supports_oauth: true,
        has_plugin: true,
    },
    AppService {
        id: "figma",
        name: "Figma",
        subtitle: "Designs and comments",
        logo: ProviderLogo::Figma,
        console: "https://www.figma.com/developers/apps",
        api_key_url: Some("https://www.figma.com/settings"),
        supports_oauth: true,
        has_plugin: true,
    },
    AppService {
        id: "discord",
        name: "Discord",
        subtitle: "Servers and channels",
        logo: ProviderLogo::Discord,
        console: "https://discord.com/developers/applications",
        api_key_url: Some("https://discord.com/developers/applications"),
        supports_oauth: false,
        has_plugin: true,
    },
    AppService {
        id: "cloudflare",
        name: "Cloudflare",
        subtitle: "Workers and shared canvases",
        logo: ProviderLogo::Cloudflare,
        console: "https://dash.cloudflare.com/",
        api_key_url: Some("https://dash.cloudflare.com/profile/api-tokens"),
        supports_oauth: true,
        has_plugin: true,
    },
];

/// Public code hosts that can sign in through the browser once Icebow has a sign-in app for them.
pub(super) fn forge_oauth(kind: ForgeKind) -> Option<(&'static str, &'static [&'static str])> {
    match kind {
        ForgeKind::GitLab => Some(("gitlab", &["api"])),
        ForgeKind::Bitbucket => Some(("bitbucket", &["pullrequest:write", "issue"])),
        ForgeKind::Codeberg => Some(("codeberg", &["write:repository", "write:issue", "read:user"])),
        ForgeKind::GitHub | ForgeKind::Gitea | ForgeKind::Plugin | ForgeKind::Unknown => None,
    }
}

/// The code host an OAuth account belongs to, so it is shown as that host rather than as an app.
pub(super) fn forge_for_provider(provider: &str) -> Option<ForgeKind> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "gitlab" => Some(ForgeKind::GitLab),
        "bitbucket" => Some(ForgeKind::Bitbucket),
        "codeberg" => Some(ForgeKind::Codeberg),
        _ => None,
    }
}

pub(super) fn console_url(provider: &str) -> Option<&'static str> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "gitlab" => Some("https://gitlab.com/-/user_settings/applications"),
        "bitbucket" => Some("https://bitbucket.org/account/settings/"),
        "codeberg" => Some("https://codeberg.org/user/settings/applications"),
        other => app_service(other).map(|s| s.console),
    }
}

pub(super) fn api_key_url(provider: &str) -> Option<&'static str> {
    app_service(provider.trim()).and_then(|s| s.api_key_url)
}

pub(super) fn oauth_supported(provider: &str) -> bool {
    app_service(provider.trim()).is_none_or(|s| s.supports_oauth)
}

pub(super) fn code_service_name(svc: &CodeService) -> String {
    if svc.slug == "gitlab-server" {
        tr_string("settings.connectors.service.gitlab_server")
    } else {
        svc.name.to_owned()
    }
}

pub(super) fn code_service_subtitle(svc: &CodeService) -> String {
    match svc.slug {
        "github" => tr_string("settings.connectors.service.github_sub"),
        "gitlab" => tr_string("settings.connectors.service.gitlab_sub"),
        "codeberg" => tr_string("settings.connectors.service.codeberg_sub"),
        "bitbucket" => tr_string("settings.connectors.service.bitbucket_sub"),
        "gitlab-server" => tr_string("settings.connectors.service.gitlab_server_sub"),
        "gitea-server" | "forgejo-server" => tr_string("settings.connectors.service.own_git_sub"),
        _ => svc.subtitle.to_owned(),
    }
}

pub(super) fn app_service_subtitle(svc: &AppService) -> String {
    match svc.id {
        "google" => tr_string("settings.connectors.service.google_sub"),
        "microsoft" => tr_string("settings.connectors.service.microsoft_sub"),
        "linear" => tr_string("settings.connectors.service.linear_sub"),
        "slack" => tr_string("settings.connectors.service.slack_sub"),
        "notion" => tr_string("settings.connectors.service.notion_sub"),
        "atlassian" => tr_string("settings.connectors.service.atlassian_sub"),
        "figma" => tr_string("settings.connectors.service.figma_sub"),
        "discord" => tr_string("settings.connectors.service.discord_sub"),
        "cloudflare" => tr_string("settings.connectors.service.cloudflare_sub"),
        _ => svc.subtitle.to_owned(),
    }
}

pub(super) fn api_key_label(provider: &str) -> String {
    match provider.trim().to_ascii_lowercase().as_str() {
        "discord" => tr_string("settings.connectors.key_label.discord"),
        "slack" => tr_string("settings.connectors.key_label.slack"),
        "notion" => tr_string("settings.connectors.key_label.notion"),
        "cloudflare" => tr_string("settings.connectors.key_label.cloudflare"),
        _ => tr_string("settings.connectors.key_label.default"),
    }
}

pub(super) fn api_key_placeholder(provider: &str) -> String {
    match provider.trim().to_ascii_lowercase().as_str() {
        "discord" => tr_string("settings.connectors.key_placeholder.discord"),
        "slack" => "xoxb-\u{2026} or xoxp-\u{2026}".to_owned(),
        "atlassian" => "your-email:api-token".to_owned(),
        "notion" => "ntn_\u{2026} or secret_\u{2026}".to_owned(),
        "cloudflare" => tr_string("settings.connectors.key_placeholder.cloudflare"),
        _ => tr_string("settings.connectors.key_placeholder.default"),
    }
}

pub(super) fn api_key_hint(provider: &str) -> Option<String> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "linear" => Some(tr_string("settings.connectors.key_hint.linear")),
        "notion" => Some(tr_string("settings.connectors.key_hint.notion")),
        "figma" => Some(tr_string("settings.connectors.key_hint.figma")),
        "slack" => Some(tr_string("settings.connectors.key_hint.slack")),
        "atlassian" => Some(tr_string("settings.connectors.key_hint.atlassian")),
        "discord" => Some(tr_string("settings.connectors.key_hint.discord")),
        "azure-devops" => Some(tr_string("settings.connectors.key_hint.azure_devops")),
        "cloudflare" => Some(tr_string("settings.connectors.key_hint.cloudflare")),
        _ => None,
    }
}

pub(super) fn forge_key_hint(kind: ForgeKind, name: &str) -> String {
    match kind {
        ForgeKind::GitLab => tr_string("settings.connectors.forge_hint.gitlab"),
        ForgeKind::Codeberg | ForgeKind::Gitea => tr_string("settings.connectors.forge_hint.gitea"),
        ForgeKind::Bitbucket => tr_string("settings.connectors.forge_hint.bitbucket"),
        _ => tr_args_string("settings.connectors.forge_hint.default", &[("name", &name)]),
    }
}

pub(super) fn forge_key_placeholder(kind: ForgeKind) -> String {
    if kind == ForgeKind::Bitbucket {
        "your-email:api-token".to_owned()
    } else {
        tr_string("settings.connectors.key_placeholder.access_token")
    }
}

/// Case-insensitive picker filter over a service's name and subtitle.
pub(super) fn matches_query(query: &str, name: &str, subtitle: &str) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty() || name.to_lowercase().contains(&q) || subtitle.to_lowercase().contains(&q)
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PermissionOption {
    pub(super) scope: &'static str,
    pub(super) label: &'static str,
    pub(super) short: &'static str,
    pub(super) default_on: bool,
}

pub(super) const GOOGLE_PERMISSIONS: &[PermissionOption] = &[
    PermissionOption {
        scope: "https://www.googleapis.com/auth/calendar.readonly",
        label: "settings.connectors.perm.view_calendars",
        short: "settings.connectors.perm.short.calendar",
        default_on: true,
    },
    PermissionOption {
        scope: "https://www.googleapis.com/auth/calendar.events",
        label: "settings.connectors.perm.edit_calendars",
        short: "settings.connectors.perm.short.edit_calendar",
        default_on: false,
    },
    PermissionOption {
        scope: "https://www.googleapis.com/auth/gmail.readonly",
        label: "settings.connectors.perm.read_email",
        short: "settings.connectors.perm.short.email",
        default_on: false,
    },
    PermissionOption {
        scope: "https://www.googleapis.com/auth/gmail.compose",
        label: "settings.connectors.perm.draft_send_email",
        short: "settings.connectors.perm.short.send_email",
        default_on: false,
    },
];

pub(super) const MICROSOFT_PERMISSIONS: &[PermissionOption] = &[
    PermissionOption {
        scope: "Calendars.Read",
        label: "settings.connectors.perm.view_calendars",
        short: "settings.connectors.perm.short.calendar",
        default_on: true,
    },
    PermissionOption {
        scope: "Calendars.ReadWrite",
        label: "settings.connectors.perm.edit_calendars",
        short: "settings.connectors.perm.short.edit_calendar",
        default_on: false,
    },
    PermissionOption {
        scope: "Mail.Read",
        label: "settings.connectors.perm.read_email",
        short: "settings.connectors.perm.short.email",
        default_on: false,
    },
    PermissionOption {
        scope: "Mail.Send",
        label: "settings.connectors.perm.send_email",
        short: "settings.connectors.perm.short.send_email",
        default_on: false,
    },
];

pub(super) const LINEAR_PERMISSIONS: &[PermissionOption] = &[
    PermissionOption {
        scope: "read",
        label: "settings.connectors.perm.linear_read",
        short: "settings.connectors.perm.short.read",
        default_on: true,
    },
    PermissionOption {
        scope: "write",
        label: "settings.connectors.perm.linear_write",
        short: "settings.connectors.perm.short.write",
        default_on: false,
    },
];

pub(super) const SLACK_PERMISSIONS: &[PermissionOption] = &[
    PermissionOption {
        scope: "channels:read",
        label: "settings.connectors.perm.slack_channels",
        short: "settings.connectors.perm.short.channels",
        default_on: true,
    },
    PermissionOption {
        scope: "channels:history",
        label: "settings.connectors.perm.slack_history",
        short: "settings.connectors.perm.short.read_messages",
        default_on: true,
    },
    PermissionOption {
        scope: "groups:read",
        label: "settings.connectors.perm.slack_private",
        short: "settings.connectors.perm.short.private_channels",
        default_on: false,
    },
    PermissionOption {
        scope: "groups:history",
        label: "settings.connectors.perm.slack_private_history",
        short: "settings.connectors.perm.short.read_private_channels",
        default_on: false,
    },
    PermissionOption {
        scope: "search:read",
        label: "settings.connectors.perm.slack_search",
        short: "settings.connectors.perm.short.search",
        default_on: false,
    },
    PermissionOption {
        scope: "chat:write",
        label: "settings.connectors.perm.slack_write",
        short: "settings.connectors.perm.short.send_messages",
        default_on: false,
    },
];

pub(super) const ATLASSIAN_PERMISSIONS: &[PermissionOption] = &[
    PermissionOption {
        scope: "read:jira-work",
        label: "settings.connectors.perm.jira_read",
        short: "settings.connectors.perm.short.jira",
        default_on: true,
    },
    PermissionOption {
        scope: "write:jira-work",
        label: "settings.connectors.perm.jira_write",
        short: "settings.connectors.perm.short.edit_jira",
        default_on: false,
    },
    PermissionOption {
        scope: "search:confluence",
        label: "settings.connectors.perm.confluence_search",
        short: "settings.connectors.perm.short.confluence",
        default_on: false,
    },
];

/// `folders:read` is only for a private Figma app, such as a person's own.
pub(super) const FIGMA_PERMISSIONS: &[PermissionOption] = &[
    PermissionOption {
        scope: "file_content:read",
        label: "settings.connectors.perm.figma_files",
        short: "settings.connectors.perm.short.files",
        default_on: true,
    },
    PermissionOption {
        scope: "file_comments:read",
        label: "settings.connectors.perm.figma_comments",
        short: "settings.connectors.perm.short.comments",
        default_on: true,
    },
    PermissionOption {
        scope: "file_comments:write",
        label: "settings.connectors.perm.figma_comment_write",
        short: "settings.connectors.perm.short.post_comments",
        default_on: false,
    },
    PermissionOption {
        scope: "folders:read",
        label: "settings.connectors.perm.figma_folders",
        short: "settings.connectors.perm.short.folders",
        default_on: false,
    },
];

pub(super) const CLOUDFLARE_PERMISSIONS: &[PermissionOption] = &[
    PermissionOption {
        scope: "account.read",
        label: "settings.connectors.perm.cloudflare_accounts",
        short: "settings.connectors.perm.short.accounts",
        default_on: true,
    },
    PermissionOption {
        scope: "workers-scripts.write",
        label: "settings.connectors.perm.cloudflare_workers",
        short: "settings.connectors.perm.short.workers",
        default_on: true,
    },
];

pub(super) fn permissions_for_provider(provider: &str) -> &'static [PermissionOption] {
    match provider.trim().to_ascii_lowercase().as_str() {
        "google" => GOOGLE_PERMISSIONS,
        "microsoft" => MICROSOFT_PERMISSIONS,
        "linear" => LINEAR_PERMISSIONS,
        "slack" => SLACK_PERMISSIONS,
        "atlassian" => ATLASSIAN_PERMISSIONS,
        "figma" => FIGMA_PERMISSIONS,
        "cloudflare" => CLOUDFLARE_PERMISSIONS,
        _ => &[],
    }
}

pub(super) fn default_scopes_for_provider(provider: &str) -> Vec<String> {
    permissions_for_provider(provider).iter().filter(|p| p.default_on).map(|p| p.scope.to_owned()).collect()
}

pub(super) fn app_service(provider: &str) -> Option<&'static AppService> {
    APP_SERVICES.iter().find(|s| s.id.eq_ignore_ascii_case(provider))
}

pub(in crate::screens::settings) fn provider_display_name(provider: &str) -> String {
    if let Some(svc) = app_service(provider) {
        return svc.name.to_owned();
    }
    if let Some(kind) = forge_for_provider(provider) {
        return forge_label(kind);
    }
    let trimmed = provider.trim();
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => tr_string("settings.connectors.service_default"),
    }
}

pub(super) fn provider_logo(provider: &str) -> Option<ProviderLogo> {
    if let Some(kind) = forge_for_provider(provider) {
        return forge_logo(kind);
    }
    app_service(provider).map(|s| s.logo)
}

pub(super) fn logo_tile(logo: Option<ProviderLogo>, fallback: Icon) -> View {
    logo.map_or_else(|| glyph_tile(fallback), provider_tile)
}

pub(super) fn default_host_for_forge(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => "github.com",
        ForgeKind::GitLab => "gitlab.com",
        ForgeKind::Codeberg => "codeberg.org",
        ForgeKind::Bitbucket => "bitbucket.org",
        ForgeKind::Gitea | ForgeKind::Plugin | ForgeKind::Unknown => "",
    }
}

pub(super) fn forge_label(kind: ForgeKind) -> String {
    match kind {
        ForgeKind::GitHub => "GitHub".to_owned(),
        ForgeKind::GitLab => "GitLab".to_owned(),
        ForgeKind::Codeberg => "Codeberg".to_owned(),
        ForgeKind::Gitea => tr_string("settings.connectors.forge.gitea_or_forgejo"),
        ForgeKind::Bitbucket => "Bitbucket".to_owned(),
        ForgeKind::Plugin | ForgeKind::Unknown => tr_string("settings.connectors.forge.code_host"),
    }
}

pub(super) fn forge_logo(kind: ForgeKind) -> Option<ProviderLogo> {
    match kind {
        ForgeKind::GitHub => Some(ProviderLogo::GitHub),
        ForgeKind::GitLab => Some(ProviderLogo::GitLab),
        ForgeKind::Bitbucket => Some(ProviderLogo::Bitbucket),
        ForgeKind::Codeberg => Some(ProviderLogo::Codeberg),
        // `ForgeKind::Gitea` covers both Gitea and Forgejo servers, so a connected row
        // cannot honestly wear either provider's logo; it falls back to a generic glyph.
        ForgeKind::Gitea | ForgeKind::Plugin | ForgeKind::Unknown => None,
    }
}

/// Guided browser URL where the user can approve a sign-in key with sensible defaults pre-filled.
pub(super) fn forge_approval_url(kind: ForgeKind, raw_host: &str) -> Option<String> {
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
        ForgeKind::Bitbucket => Some("https://id.atlassian.com/manage-profile/security/api-tokens".to_owned()),
        ForgeKind::GitHub | ForgeKind::Plugin | ForgeKind::Unknown => None,
    }
}

/// What an account may do, in plain words; empty when it is only a sign-in.
pub(super) fn plain_scope_summary(provider: &str, scopes: &[String]) -> String {
    let known = permissions_for_provider(provider);
    let mut names: Vec<String> = Vec::new();
    for scope in scopes {
        if let Some(opt) = known.iter().find(|p| p.scope.eq_ignore_ascii_case(scope.trim())) {
            let text = tr_or_literal(opt.short).to_string();
            if !names.contains(&text) {
                names.push(text);
            }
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
        0 => String::new(),
        1 => tr_string("settings.connectors.perm.count_one"),
        n => tr_args_string("settings.connectors.perm.count_many", &[("count", &n)]),
    }
}

/// Parses either a full callback URL (`icebow1://oauth/callback?code=...&state=...`) or a raw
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

pub(super) fn percent_decode(raw: &str) -> String {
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
            parse_oauth_callback_input("icebow1://oauth/callback?state=st_42&code=4%2F0AQlEd8"),
            Some(("4/0AQlEd8".into(), Some("st_42".into())))
        );
        assert_eq!(
            parse_oauth_callback_input("http://127.0.0.1:51234/oauth/callback?code=xyz&state=s1#frag"),
            Some(("xyz".into(), Some("s1".into())))
        );
        assert_eq!(parse_oauth_callback_input("icebow1://oauth/callback?error=access_denied"), None);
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
        assert_eq!(plain_scope_summary("notion", &[]), "");
    }

    #[test]
    fn default_scopes_start_with_read_only_presets() {
        assert_eq!(default_scopes_for_provider("google"), vec!["https://www.googleapis.com/auth/calendar.readonly"]);
        assert_eq!(default_scopes_for_provider("linear"), vec!["read"]);
        assert_eq!(default_scopes_for_provider("figma"), vec!["file_content:read", "file_comments:read"]);
        assert!(default_scopes_for_provider("notion").is_empty());
    }

    /// A plugin is refused a permission that signing in never offered.
    #[test]
    fn sign_in_offers_every_permission_a_bundled_plugin_asks_for() {
        let plugins = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins");
        let mut checked = 0;
        for entry in std::fs::read_dir(plugins).unwrap().flatten() {
            let Ok(raw) = std::fs::read_to_string(entry.path().join("icebow-plugin.json")) else { continue };
            let manifest: serde_json::Value = serde_json::from_str(&raw).unwrap();
            for auth in manifest["auth"].as_array().into_iter().flatten() {
                let provider = auth["provider"].as_str().unwrap();
                let offered = permissions_for_provider(provider);
                for scope in auth["scopes"].as_array().into_iter().flatten().filter_map(|s| s.as_str()) {
                    assert!(offered.iter().any(|p| p.scope == scope), "{provider} sign-in does not offer `{scope}`");
                    checked += 1;
                }
            }
        }
        assert!(checked > 0, "no bundled plugin names a permission");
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
        assert!(api_key_url("linear").is_some_and(|u| u.starts_with("https://")));
        assert!(api_key_url("notion").is_some_and(|u| u.starts_with("https://")));
        assert!(api_key_url("figma").is_some_and(|u| u.starts_with("https://")));
        assert!(api_key_url("slack").is_some_and(|u| u.starts_with("https://")));
        assert!(api_key_url("atlassian").is_some_and(|u| u.starts_with("https://")));
        assert!(api_key_url("discord").is_some_and(|u| u.starts_with("https://")));
        assert!(api_key_url("cloudflare").is_some_and(|u| u.starts_with("https://")));
        assert!(api_key_hint("slack").is_some_and(|h| h.contains("groups:history")));
        assert!(api_key_hint("atlassian").is_some_and(|h| h.contains("email:token")));
        assert!(api_key_hint("discord").is_some_and(|h| h.contains("Message Content Intent")));
        assert!(api_key_hint("cloudflare").is_some());
        assert!(api_key_hint("linear").is_some());
        assert!(api_key_hint("notion").is_some());
        assert!(api_key_hint("figma").is_some_and(|h| h.contains("current_user:read") && h.contains("folders:read")));
        assert!(api_key_hint("azure-devops").is_some_and(|h| h.contains("Code (Read & write)")));
        assert!(!oauth_supported("discord"));
        assert!(oauth_supported("google"));
        assert!(oauth_supported("cloudflare"));
        assert_eq!(default_scopes_for_provider("cloudflare"), vec!["account.read", "workers-scripts.write"]);
        assert!(api_key_url("linear").is_some_and(|u| u.ends_with("/settings/account/security")));
        assert!(forge_approval_url(ForgeKind::Bitbucket, "").is_some_and(|u| u.contains("id.atlassian.com")));
        assert_eq!(LOCAL_CALLBACK, "http://127.0.0.1/oauth/callback");
        assert!(api_key_url("google").is_none());
        assert!(app_service("google").is_some_and(|s| !s.subtitle.contains("files") && !s.has_plugin));
    }
}
