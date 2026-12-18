//! What Icebow knows about each service it can connect to: code hosts, apps, the permissions
//! they offer, their logos and consoles, and how to read a pasted sign-in callback.

use icebow_proto::ForgeKind;
use nsh_core::prelude::*;

use crate::ui::{Icon, ProviderLogo, glyph_tile, provider_tile};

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
    /// Whether a bundled plugin in `plugins/` uses this connector today.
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
        console: "https://www.notion.so/profile/integrations",
        api_key_url: Some("https://www.notion.so/profile/integrations"),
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
];

/// Public code hosts that can sign in through the browser once Icebow has a sign-in app for them.
pub(super) fn forge_oauth(kind: ForgeKind) -> Option<(&'static str, &'static [&'static str])> {
    match kind {
        ForgeKind::GitLab => Some(("gitlab", &["api"])),
        ForgeKind::Bitbucket => Some(("bitbucket", &["pullrequest:write", "issue"])),
        ForgeKind::Codeberg => Some(("codeberg", &["write:repository", "write:issue", "read:user"])),
        ForgeKind::GitHub | ForgeKind::Gitea | ForgeKind::Unknown => None,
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

pub(super) fn api_key_label(provider: &str) -> &'static str {
    match provider.trim().to_ascii_lowercase().as_str() {
        "discord" => "Bot token",
        "slack" => "OAuth token",
        "notion" => "Internal integration secret",
        _ => "Personal API key",
    }
}

pub(super) fn api_key_placeholder(provider: &str) -> &'static str {
    match provider.trim().to_ascii_lowercase().as_str() {
        "discord" => "Paste bot token",
        "slack" => "xoxb-\u{2026} or xoxp-\u{2026}",
        "atlassian" => "your-email:api-token",
        "notion" => "ntn_\u{2026} or secret_\u{2026}",
        _ => "Paste API key",
    }
}

pub(super) fn api_key_hint(provider: &str) -> Option<&'static str> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "linear" => Some(
            "Open Account \u{2192} Security & Access \u{2192} Personal API keys, create a key named Icebow, and paste it below.",
        ),
        "notion" => Some(
            "Click New integration (Internal) and copy the Internal Integration Secret. In Notion, share the pages you want with it via \u{2022}\u{2022}\u{2022} \u{2192} Connections.",
        ),
        "figma" => Some(
            "Open the Security tab, click Generate new token, enable file_content:read, file_comments:read, and file_comments:write, then paste it below.",
        ),
        "slack" => Some(
            "Create or open an app \u{2192} OAuth & Permissions. Add bot scopes channels:read, channels:history, groups:read, and chat:write (or user scope search:read for search), click Install to Workspace, paste the xoxb- or xoxp- token, and invite the bot to channels.",
        ),
        "atlassian" => Some(
            "Click Create API token and paste it as email:token (or paste a bare Data Center personal access token). Then set your Atlassian Site URL in Settings \u{2192} Plugins \u{2192} Atlassian.",
        ),
        "discord" => Some(
            "Create an app \u{2192} Bot \u{2192} Reset Token and enable Message Content Intent. Invite the bot to your server under OAuth2 \u{2192} URL Generator, then paste the bot token below.",
        ),
        _ => None,
    }
}

pub(super) fn forge_key_hint(kind: ForgeKind, name: &str) -> String {
    match kind {
        ForgeKind::GitLab => {
            "The link pre-fills Icebow with the api and read_user scopes. Click Create personal access token, then paste it below."
                .to_owned()
        }
        ForgeKind::Codeberg | ForgeKind::Gitea => {
            "Click New access token at the top right (ignore the OAuth2 application form below). Name it Icebow, enable read:user, write:repository, and write:issue, then paste the token below."
                .to_owned()
        }
        ForgeKind::Bitbucket => {
            "Click Create API token with scopes for Account (read), Repositories (read/write), and Pull requests (read/write), then paste your-email:api-token below."
                .to_owned()
        }
        _ => format!("Create a personal access token in {name}, then paste it below."),
    }
}

pub(super) fn forge_key_placeholder(kind: ForgeKind) -> &'static str {
    if kind == ForgeKind::Bitbucket { "your-email:api-token" } else { "Paste access token" }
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
        label: "View your calendars",
        short: "Calendar",
        default_on: true,
    },
    PermissionOption {
        scope: "https://www.googleapis.com/auth/calendar.events",
        label: "Create, edit, and delete calendar events",
        short: "Edit calendar",
        default_on: false,
    },
    PermissionOption {
        scope: "https://www.googleapis.com/auth/gmail.readonly",
        label: "Read your email",
        short: "Email",
        default_on: false,
    },
    PermissionOption {
        scope: "https://www.googleapis.com/auth/gmail.compose",
        label: "Draft and send email as you",
        short: "Send email",
        default_on: false,
    },
];

pub(super) const MICROSOFT_PERMISSIONS: &[PermissionOption] = &[
    PermissionOption { scope: "Calendars.Read", label: "View your calendars", short: "Calendar", default_on: true },
    PermissionOption {
        scope: "Calendars.ReadWrite",
        label: "Create, edit, and delete calendar events",
        short: "Edit calendar",
        default_on: false,
    },
    PermissionOption { scope: "Mail.Read", label: "Read your email", short: "Email", default_on: false },
    PermissionOption { scope: "Mail.Send", label: "Send email as you", short: "Send email", default_on: false },
];

pub(super) const LINEAR_PERMISSIONS: &[PermissionOption] = &[
    PermissionOption { scope: "read", label: "View issues and projects", short: "Read", default_on: true },
    PermissionOption { scope: "write", label: "Create and update issues", short: "Write", default_on: false },
];

pub(super) const SLACK_PERMISSIONS: &[PermissionOption] = &[
    PermissionOption { scope: "channels:read", label: "View public channels", short: "Channels", default_on: true },
    PermissionOption {
        scope: "channels:history",
        label: "Read messages in public channels",
        short: "Read messages",
        default_on: true,
    },
    PermissionOption {
        scope: "groups:read",
        label: "View private channels",
        short: "Private channels",
        default_on: false,
    },
    PermissionOption { scope: "search:read", label: "Search messages", short: "Search", default_on: false },
    PermissionOption { scope: "chat:write", label: "Send messages", short: "Send messages", default_on: false },
];

pub(super) const ATLASSIAN_PERMISSIONS: &[PermissionOption] = &[
    PermissionOption { scope: "read:jira-work", label: "View Jira issues", short: "Jira", default_on: true },
    PermissionOption {
        scope: "write:jira-work",
        label: "Create and edit Jira issues",
        short: "Edit Jira",
        default_on: false,
    },
    PermissionOption {
        scope: "read:confluence-content.summary",
        label: "Read Confluence pages",
        short: "Confluence",
        default_on: false,
    },
];

pub(super) fn permissions_for_provider(provider: &str) -> &'static [PermissionOption] {
    match provider.trim().to_ascii_lowercase().as_str() {
        "google" => GOOGLE_PERMISSIONS,
        "microsoft" => MICROSOFT_PERMISSIONS,
        "linear" => LINEAR_PERMISSIONS,
        "slack" => SLACK_PERMISSIONS,
        "atlassian" => ATLASSIAN_PERMISSIONS,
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
        return forge_label(kind).to_owned();
    }
    let trimmed = provider.trim();
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "Service".to_owned(),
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

pub(super) fn forge_logo(kind: ForgeKind) -> Option<ProviderLogo> {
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
        ForgeKind::GitHub | ForgeKind::Unknown => None,
    }
}

/// What an account may do, in plain words; empty when it is only a sign-in.
pub(super) fn plain_scope_summary(provider: &str, scopes: &[String]) -> String {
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
        0 => String::new(),
        1 => "1 permission".to_owned(),
        n => format!("{n} permissions"),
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
        assert!(api_key_url("linear").is_some_and(|u| u.starts_with("https://")));
        assert!(api_key_url("notion").is_some_and(|u| u.starts_with("https://")));
        assert!(api_key_url("figma").is_some_and(|u| u.starts_with("https://")));
        assert!(api_key_url("slack").is_some_and(|u| u.starts_with("https://")));
        assert!(api_key_url("atlassian").is_some_and(|u| u.starts_with("https://")));
        assert!(api_key_url("discord").is_some_and(|u| u.starts_with("https://")));
        assert!(api_key_hint("slack").is_some());
        assert!(api_key_hint("atlassian").is_some_and(|h| h.contains("email:token")));
        assert!(api_key_hint("discord").is_some_and(|h| h.contains("Message Content Intent")));
        assert!(api_key_hint("linear").is_some());
        assert!(api_key_hint("notion").is_some());
        assert!(api_key_hint("figma").is_some());
        assert!(!oauth_supported("discord"));
        assert!(oauth_supported("google"));
        assert!(api_key_url("linear").is_some_and(|u| u.ends_with("/settings/account/security")));
        assert!(forge_approval_url(ForgeKind::Bitbucket, "").is_some_and(|u| u.contains("id.atlassian.com")));
        assert_eq!(LOCAL_CALLBACK, "http://127.0.0.1/oauth/callback");
        assert!(api_key_url("google").is_none());
        assert!(app_service("google").is_some_and(|s| !s.subtitle.contains("files") && !s.has_plugin));
    }
}
