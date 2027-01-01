//! Recognized Rex running-tool & coding-agent icons (both monochrome header glyphs and colorful
//! rounded-square app badges for Rex's stacked sidebar icon deck).
//!
//! Every icon uses a `24x24` coordinate grid with pure SVG paths/shapes/gradients (no `<mask>`,
//! `<filter>`, or `<text>`) so NSH's vector renderer draws them crisply at 12–32pt across
//! macOS, Windows, Linux, iOS, and Android in light and dark themes.

use std::sync::OnceLock;

use super::data_url;

/// Width over height of [`terminal_badge_source`]'s tile.
pub(super) const TERMINAL_BADGE_ASPECT: f32 = 19.0 / 15.0;

/// The tile Rex's own app leads a plain shell's tab with, as an SVG `data:` URL: a green `>_` on a
/// dark, glossy screen wider than it is tall, in a thin dark outline. Its colors are its own, the
/// same in every theme.
pub(super) fn terminal_badge_source() -> String {
    static CACHED: OnceLock<String> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            data_url(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-0.5 -0.5 19 15" preserveAspectRatio="none"><defs><linearGradient id="bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#3E4044"/><stop offset="0.25" stop-color="#3B3D41"/><stop offset="0.45" stop-color="#2F3236"/><stop offset="0.6" stop-color="#2C2E32"/><stop offset="1" stop-color="#2A2C30"/></linearGradient><radialGradient id="glow" gradientUnits="userSpaceOnUse" cx="9" cy="0" r="8.5"><stop offset="0" stop-color="#FFFFFF" stop-opacity="0.18"/><stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/></radialGradient><linearGradient id="shine" gradientUnits="userSpaceOnUse" x1="1.5" y1="0" x2="16.5" y2="0"><stop offset="0" stop-color="#FFFFFF" stop-opacity="0"/><stop offset="0.5" stop-color="#FFFFFF" stop-opacity="0.28"/><stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/></linearGradient></defs><rect x="-0.5" y="-0.5" width="19" height="15" rx="4.5" fill="#000000" fill-opacity="0.24"/><rect width="18" height="14" rx="4" fill="url(#bg)"/><rect width="18" height="14" rx="4" fill="url(#glow)"/><rect x="1.5" y="0.75" width="15" height="0.75" fill="url(#shine)"/><rect x="0.25" y="0.25" width="17.5" height="13.5" rx="3.75" fill="none" stroke="#000000" stroke-opacity="0.18" stroke-width="0.5"/><path d="M5.46 3.94 8.46 6.84 5.46 9.75M8.75 9.94h4" fill="none" stroke="#83F18C" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
            )
        })
        .clone()
}

/// Recognized program, package manager, runtime, or coding agent running inside a Rex terminal pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolIcon {
    // Coding agents
    Claude,
    Codex,
    Antigravity,
    OpenCode,
    Gemini,
    Grok,
    Copilot,
    Pi,
    FactoryDroid,
    Amp,
    Trae,
    Omp,
    Kiro,
    Qwen,
    Kimi,
    Cline,
    Auggie,
    KiloCode,
    Junie,
    MistralVibe,
    Devin,
    // Developer CLI tools & runtimes
    Homebrew,
    Cargo,
    Git,
    GitHub,
    Docker,
    Kubernetes,
    Node,
    Bun,
    Deno,
    Python,
    Go,
    Ruby,
    Swift,
    Neovim,
    Ssh,
    Database,
    Nix,
    Terraform,
    Make,
    Monitor,
}

impl ToolIcon {
    #[cfg(test)]
    pub const ALL: &'static [ToolIcon] = &[
        ToolIcon::Claude,
        ToolIcon::Codex,
        ToolIcon::Antigravity,
        ToolIcon::OpenCode,
        ToolIcon::Gemini,
        ToolIcon::Grok,
        ToolIcon::Copilot,
        ToolIcon::Pi,
        ToolIcon::FactoryDroid,
        ToolIcon::Amp,
        ToolIcon::Trae,
        ToolIcon::Omp,
        ToolIcon::Kiro,
        ToolIcon::Qwen,
        ToolIcon::Kimi,
        ToolIcon::Cline,
        ToolIcon::Auggie,
        ToolIcon::KiloCode,
        ToolIcon::Junie,
        ToolIcon::MistralVibe,
        ToolIcon::Devin,
        ToolIcon::Homebrew,
        ToolIcon::Cargo,
        ToolIcon::Git,
        ToolIcon::GitHub,
        ToolIcon::Docker,
        ToolIcon::Kubernetes,
        ToolIcon::Node,
        ToolIcon::Bun,
        ToolIcon::Deno,
        ToolIcon::Python,
        ToolIcon::Go,
        ToolIcon::Ruby,
        ToolIcon::Swift,
        ToolIcon::Neovim,
        ToolIcon::Ssh,
        ToolIcon::Database,
        ToolIcon::Nix,
        ToolIcon::Terraform,
        ToolIcon::Make,
        ToolIcon::Monitor,
    ];

    /// Clean human-friendly label displayed when a pane's OSC title is generic (`user@host:path`) or empty.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::Antigravity => "agy",
            Self::OpenCode => "OpenCode",
            Self::Gemini => "Gemini",
            Self::Grok => "Grok",
            Self::Copilot => "Copilot",
            Self::Pi => "Pi",
            Self::FactoryDroid => "Droid",
            Self::Amp => "Amp",
            Self::Trae => "Trae",
            Self::Omp => "OMP",
            Self::Kiro => "Kiro",
            Self::Qwen => "Qwen Code",
            Self::Kimi => "Kimi Code",
            Self::Cline => "Cline",
            Self::Auggie => "Auggie",
            Self::KiloCode => "Kilo Code",
            Self::Junie => "Junie",
            Self::MistralVibe => "Mistral Vibe",
            Self::Devin => "Devin",
            Self::Homebrew => "Homebrew",
            Self::Cargo => "Cargo",
            Self::Git => "Git",
            Self::GitHub => "GitHub",
            Self::Docker => "Docker",
            Self::Kubernetes => "Kubernetes",
            Self::Node => "Node.js",
            Self::Bun => "Bun",
            Self::Deno => "Deno",
            Self::Python => "Python",
            Self::Go => "Go",
            Self::Ruby => "Ruby",
            Self::Swift => "Swift",
            Self::Neovim => "Neovim",
            Self::Ssh => "SSH",
            Self::Database => "Database",
            Self::Nix => "Nix",
            Self::Terraform => "Terraform",
            Self::Make => "Build",
            Self::Monitor => "Monitor",
        }
    }

    #[cfg(test)]
    pub const fn is_agent(self) -> bool {
        matches!(
            self,
            Self::Claude
                | Self::Codex
                | Self::Antigravity
                | Self::OpenCode
                | Self::Gemini
                | Self::Grok
                | Self::Copilot
                | Self::Pi
                | Self::FactoryDroid
                | Self::Amp
                | Self::Trae
                | Self::Omp
                | Self::Kiro
                | Self::Qwen
                | Self::Kimi
                | Self::Cline
                | Self::Auggie
                | Self::KiloCode
                | Self::Junie
                | Self::MistralVibe
                | Self::Devin
        )
    }

    /// Recognizes a coding agent from a display name, binary name, or OSC 7501 `program_kind`.
    pub(super) fn from_agent_name(called: &str) -> Option<Self> {
        let called = called.to_lowercase();
        let has_word = |needle: &str| called.split(|letter: char| !letter.is_alphanumeric()).any(|word| word == needle);
        if called.contains("claude") {
            Some(Self::Claude)
        } else if called.contains("codex") {
            Some(Self::Codex)
        } else if called.contains("antigravity") || has_word("agy") {
            Some(Self::Antigravity)
        } else if called.contains("opencode") {
            Some(Self::OpenCode)
        } else if called.contains("gemini") {
            Some(Self::Gemini)
        } else if called.contains("grok") {
            Some(Self::Grok)
        } else if called.contains("copilot") {
            Some(Self::Copilot)
        } else if called.contains("oh-my-pi") || called.contains("oh my pi") || has_word("omp") {
            Some(Self::Omp)
        } else if has_word("pi") {
            Some(Self::Pi)
        } else if called.contains("droid") {
            Some(Self::FactoryDroid)
        } else if has_word("amp") {
            Some(Self::Amp)
        } else if called.contains("trae") {
            Some(Self::Trae)
        } else if has_word("kiro") {
            Some(Self::Kiro)
        } else if called.contains("qwen") {
            Some(Self::Qwen)
        } else if has_word("kimi") {
            Some(Self::Kimi)
        } else if has_word("cline") {
            Some(Self::Cline)
        } else if called.contains("auggie") {
            Some(Self::Auggie)
        } else if has_word("kilo") || called.contains("kilocode") {
            Some(Self::KiloCode)
        } else if has_word("junie") {
            Some(Self::Junie)
        } else if called.contains("mistral") || called.contains("vibe-acp") {
            Some(Self::MistralVibe)
        } else if has_word("devin") {
            Some(Self::Devin)
        } else {
            None
        }
    }

    /// Detects the active tool for a Rex pane using its live foreground process, ancestor chain,
    /// OSC 7501 `program_kind`, terminal title, and block label.
    ///
    /// Specific tools and wrappers (e.g. `brew` / `brew.rb` or `claude`) take precedence over
    /// generic interpreters/helpers (e.g. `ruby`, `curl`, `node`, `python3`) across both the
    /// foreground process and its ancestors, while paths inside OSC titles (like `~/Code/rust/...`)
    /// are stripped so directory names never cause false tool matches.
    pub fn detect(
        process: Option<&str>,
        ancestors: &[String],
        program_kind: Option<&str>,
        title: Option<&str>,
        block_label: Option<&str>,
    ) -> Option<Self> {
        // Pass 1: high-specificity tools & coding agents across foreground process + ancestors.
        for tok in process.into_iter().chain(ancestors.iter().map(String::as_str)) {
            if let Some(tool) = Self::from_command_specific(tok) {
                return Some(tool);
            }
        }

        // Pass 2: generic runtimes / interpreters in foreground process, then ancestors.
        for tok in process.into_iter().chain(ancestors.iter().map(String::as_str)) {
            if let Some(tool) = Self::from_command_runtime(tok) {
                return Some(tool);
            }
        }

        // Pass 3: when foreground is explicitly a known interactive shell (e.g. `zsh`, `bash`,
        // `fish`), only honor explicit agent hints from `program_kind` / `title` / `block_label`
        // (for OSC 7501 agents or renamed blocks), never misclassifying an idle shell.
        let is_explicit_shell = process.is_some_and(is_shell_command);

        if let Some(kind) = program_kind.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(agent) = Self::from_agent_name(kind) {
                return Some(agent);
            }
            if !is_explicit_shell && let Some(tool) = Self::from_command_any(kind) {
                return Some(tool);
            }
        }

        for candidate in [title, block_label].into_iter().flatten() {
            let trimmed = candidate.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("shell") {
                continue;
            }
            if looks_like_shell_prompt_title(trimmed) {
                continue;
            }
            if let Some(agent) = Self::from_agent_name(trimmed) {
                return Some(agent);
            }
            if !is_explicit_shell
                && let Some(lead) = leading_command_token(trimmed)
                && let Some(tool) = Self::from_command_any(lead)
            {
                return Some(tool);
            }
        }

        None
    }

    fn from_command_any(raw: &str) -> Option<Self> {
        Self::from_command_specific(raw).or_else(|| Self::from_command_runtime(raw))
    }

    /// High-specificity tools and agents matched before generic runtimes like `ruby`/`node`/`python`.
    fn from_command_specific(raw: &str) -> Option<Self> {
        let norm = normalize_command_token(raw)?;
        match norm.as_str() {
            "brew" | "brew.rb" | "homebrew" => Some(Self::Homebrew),
            "claude" | "claude-code" | "claude-agent-acp" => Some(Self::Claude),
            "codex" | "codex-acp" => Some(Self::Codex),
            "antigravity" | "agy" | "agy_acp_server.par" => Some(Self::Antigravity),
            "opencode" => Some(Self::OpenCode),
            "gemini" => Some(Self::Gemini),
            "grok" => Some(Self::Grok),
            "copilot" | "gh-copilot" => Some(Self::Copilot),
            "omp" | "oh-my-pi" => Some(Self::Omp),
            "pi" | "pi-acp" => Some(Self::Pi),
            "droid" => Some(Self::FactoryDroid),
            "amp" | "amp-acp" => Some(Self::Amp),
            "trae" | "traecli" => Some(Self::Trae),
            "kiro" | "kiro-cli" => Some(Self::Kiro),
            "qwen" | "qwen-code" => Some(Self::Qwen),
            "kimi" | "kimi-code" => Some(Self::Kimi),
            "cline" => Some(Self::Cline),
            "auggie" => Some(Self::Auggie),
            "kilo" | "kilocode" => Some(Self::KiloCode),
            "junie" => Some(Self::Junie),
            "vibe-acp" | "mistral-vibe" => Some(Self::MistralVibe),
            "devin" => Some(Self::Devin),
            "cargo" | "rustc" | "rustup" | "cargo-nextest" | "cargo-clippy" | "rust-analyzer" => Some(Self::Cargo),
            "docker" | "docker-compose" | "podman" | "orb" | "orbctl" | "colima" | "buildx" | "lazydocker" => {
                Some(Self::Docker)
            }
            "kubectl" | "k9s" | "helm" | "kubectx" | "kubens" | "stern" | "minikube" | "kind" => Some(Self::Kubernetes),
            "gh" => Some(Self::GitHub),
            "lazygit" | "tig" | "gitui" => Some(Self::Git),
            "npm" | "npx" | "pnpm" | "pnpx" | "yarn" | "vite" | "next" | "tsc" | "tsx" | "vitest" | "eslint"
            | "esbuild" | "wrangler" | "turbo" => Some(Self::Node),
            "bun" | "bunx" => Some(Self::Bun),
            "deno" => Some(Self::Deno),
            "uv" | "uvx" | "pip" | "pip3" | "pipx" | "pytest" | "poetry" | "ruff" | "mypy" | "ipython" | "uvicorn"
            | "gunicorn" | "flask" | "django-admin" => Some(Self::Python),
            "bundle" | "bundler" | "rails" | "rake" | "irb" | "rspec" | "rubocop" => Some(Self::Ruby),
            "xcodebuild" | "xcrun" | "simctl" | "swiftc" | "swift-package" => Some(Self::Swift),
            "nvim" | "vim" | "vi" | "hx" | "helix" | "nano" | "emacs" | "micro" | "kak" => Some(Self::Neovim),
            "ssh" | "mosh" | "mosh-client" | "sftp" | "scp" => Some(Self::Ssh),
            "psql" | "pgcli" | "mysql" | "mycli" | "mariadb" | "sqlite3" | "redis-cli" | "mongosh" | "duckdb"
            | "clickhouse-client" => Some(Self::Database),
            "nix" | "nix-shell" | "nix-build" | "nix-env" | "nixos-rebuild" | "direnv" => Some(Self::Nix),
            "terraform" | "tofu" | "terragrunt" => Some(Self::Terraform),
            "make" | "gmake" | "cmake" | "just" | "bazel" | "ninja" | "gradle" | "gradlew" | "mvn" | "mvnw" => {
                Some(Self::Make)
            }
            "htop" | "btop" | "top" | "glances" | "btm" | "bottom" | "procs" => Some(Self::Monitor),
            _ => None,
        }
    }

    /// Generic runtimes / interpreters matched only when no higher-specificity wrapper or tool matched.
    fn from_command_runtime(raw: &str) -> Option<Self> {
        let norm = normalize_command_token(raw)?;
        if norm.starts_with("python3.") || norm == "python" || norm == "python3" {
            return Some(Self::Python);
        }
        if norm.starts_with("ruby3.") || norm == "ruby" {
            return Some(Self::Ruby);
        }
        match norm.as_str() {
            "node" | "nodejs" => Some(Self::Node),
            "go" | "gofmt" | "golangci-lint" | "dlv" => Some(Self::Go),
            "swift" => Some(Self::Swift),
            "git" => Some(Self::Git),
            _ => None,
        }
    }

    /// Tool-specific monochrome `currentColor` SVG body (`24x24` viewBox) for split pane headers
    /// and top-bar tabs. Returns `None` for variants that reuse an existing [`super::Icon`] glyph.
    pub(super) fn custom_header_body(self) -> Option<&'static str> {
        let body = match self {
            // Crisp beer mug with foamy head (matches Rex's Homebrew header icon)
            Self::Homebrew => {
                r#"<path d="M5 10h11v8.5a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V10Z"/><path d="M16 11.5h2.2a2.3 2.3 0 0 1 0 4.6H16"/><path d="M5.2 10a2.6 2.6 0 0 1 .4-4.8 3 3 0 0 1 5.4-1.2 2.8 2.8 0 0 1 4.6 1.5 2.4 2.4 0 0 1 .4 4.5"/><path d="M8.5 13v4.5"/><path d="M12.5 13v4.5"/>"#
            }
            Self::Cargo => {
                r#"<path d="M12 2.5 20.5 7.2v9.6L12 21.5 3.5 16.8V7.2Z"/><path d="M12 12 20.5 7.2"/><path d="M12 12v9.5"/><path d="M12 12 3.5 7.2"/>"#
            }
            Self::Docker => {
                r#"<rect x="4" y="9" width="3.5" height="3" rx="0.5"/><rect x="8.5" y="9" width="3.5" height="3" rx="0.5"/><rect x="13" y="9" width="3.5" height="3" rx="0.5"/><rect x="8.5" y="5" width="3.5" height="3" rx="0.5"/><path d="M2.5 13.5h15.5c1.5 0 2.8-.7 3.5-2-.4 3.5-3 7.5-9.5 7.5-5.8 0-9.2-2.6-9.5-5.5Z"/>"#
            }
            Self::Kubernetes => {
                r#"<polygon points="12 2.5 20 7.2 20 16.8 12 21.5 4 16.8 4 7.2"/><circle cx="12" cy="12" r="2.8"/><path d="M12 5.5v3.7"/><path d="M17.5 15.2 14.4 13.4"/><path d="M6.5 15.2 9.6 13.4"/>"#
            }
            Self::Node => r#"<polygon points="12 2.5 20 7 20 17 12 21.5 4 17 4 7"/><path d="M9.5 15.5V8.5l5 7V8.5"/>"#,
            Self::Bun => {
                r#"<path d="M3.5 14c0-4.6 3.8-8.5 8.5-8.5s8.5 3.9 8.5 8.5c0 3.2-3.4 5.5-8.5 5.5S3.5 17.2 3.5 14Z"/><circle cx="9.2" cy="13.2" r="1" fill="currentColor" stroke="none"/><circle cx="14.8" cy="13.2" r="1" fill="currentColor" stroke="none"/><path d="M10.5 15.8c.8.7 2.2.7 3 0"/>"#
            }
            Self::Deno => {
                r#"<circle cx="12" cy="12" r="9"/><path d="M8.5 18.5c0-3.2 1.6-6 4.8-6 1.5 0 2.7.5 3.4 1.2"/><circle cx="13.2" cy="9.5" r="1" fill="currentColor" stroke="none"/>"#
            }
            Self::Python => {
                r#"<path d="M12 3c-3.2 0-3 1.4-3 1.4V7h3.2v1H7.5S4 7.6 4 11.5s2.5 3.8 2.5 3.8H8v-2c0-1.6 1.4-2.8 3-2.8h3c1.2 0 2-1 2-2V5.5S16.3 3 12 3Z"/><path d="M12 21c3.2 0 3-1.4 3-1.4V17h-3.2v-1h4.7s3.5.4 3.5-3.5-2.5-3.8-2.5-3.8H16v2c0 1.6-1.4 2.8-3 2.8h-3c-1.2 0-2 1-2 2v3S7.7 21 12 21Z"/>"#
            }
            Self::Go => {
                r#"<path d="M2.5 10.5h4"/><path d="M3.5 13.5h3"/><path d="M10.5 12a3.5 3.5 0 1 0 3.5-3.5H11v3h3.2"/><circle cx="18.2" cy="12" r="3.3"/>"#
            }
            Self::Ruby => {
                r#"<polygon points="6.5 4.5 17.5 4.5 21 9.5 12 20 3 9.5"/><path d="M3 9.5h18"/><path d="M12 20 8.5 9.5 12 4.5 15.5 9.5Z"/>"#
            }
            Self::Swift => {
                r#"<path d="M4 16.5c4.5 3.5 11.5 3 15.5-1.5-2.2-1.8-4.5-4.5-6-8.5 1.8 2.4 3.8 4 5.5 4.5-1.5-4.2-4.8-7.5-9-8.5 2.5 3.2 3.8 6.2 4 8.5-3-1.2-6-3.2-8.5-6 1.2 3.2 3.4 6.2 6.5 8.5-2.8.8-5.5.4-8-1Z"/>"#
            }
            Self::Neovim => r#"<path d="M5.5 19.5v-15l13 15v-15"/>"#,
            Self::Ssh => {
                r#"<rect x="3" y="4" width="18" height="12" rx="2"/><path d="m7 9 2.5 2-2.5 2"/><path d="M12 13h4"/><path d="M8 20h8"/><path d="M12 16v4"/>"#
            }
            Self::Database => {
                r#"<ellipse cx="12" cy="5.5" rx="7.5" ry="2.5"/><path d="M4.5 5.5v13c0 1.4 3.4 2.5 7.5 2.5s7.5-1.1 7.5-2.5v-13"/><path d="M4.5 12c0 1.4 3.4 2.5 7.5 2.5s7.5-1.1 7.5-2.5"/>"#
            }
            Self::Nix => {
                r#"<path d="M12 3v18"/><path d="m4.2 7.5 15.6 9"/><path d="m19.8 7.5-15.6 9"/><circle cx="12" cy="12" r="2.5"/>"#
            }
            Self::Terraform => {
                r#"<polygon points="3.5 4 9.5 7.5 9.5 14 3.5 10.5"/><polygon points="10.5 7.5 16.5 11 16.5 17.5 10.5 14"/><polygon points="10.5 15 16.5 18.5 16.5 21.5 10.5 18"/><polygon points="17.5 7.5 21 5.5 21 12 17.5 14"/>"#
            }
            Self::Make => {
                r#"<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.1-3.1a5.5 5.5 0 0 1-7.4 7.4l-6.6 6.6a2.1 2.1 0 0 1-3-3l6.6-6.6a5.5 5.5 0 0 1 7.4-7.4Z"/>"#
            }
            Self::Claude
            | Self::Codex
            | Self::Antigravity
            | Self::OpenCode
            | Self::Gemini
            | Self::Grok
            | Self::Copilot
            | Self::Pi
            | Self::FactoryDroid
            | Self::Amp
            | Self::Trae
            | Self::Omp
            | Self::Kiro
            | Self::Qwen
            | Self::Kimi
            | Self::Cline
            | Self::Auggie
            | Self::KiloCode
            | Self::Junie
            | Self::MistralVibe
            | Self::Devin
            | Self::Git
            | Self::GitHub
            | Self::Monitor => return None,
        };
        Some(body)
    }

    /// Full-bleed `24x24` app-badge tile SVG `data:` URL for Rex's sidebar stacked icon deck.
    pub fn badge_source(self) -> String {
        static CACHE: [OnceLock<String>; 41] = [const { OnceLock::new() }; 41];
        CACHE[self as usize]
            .get_or_init(|| {
                let (top, bottom, glyph) = self.badge_parts();
                let markup = format!(
                    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><defs><linearGradient id="bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="{top}"/><stop offset="1" stop-color="{bottom}"/></linearGradient></defs><rect width="24" height="24" fill="url(#bg)"/>{glyph}</svg>"##
                );
                data_url(&markup)
            })
            .clone()
    }

    fn badge_parts(self) -> (&'static str, &'static str, &'static str) {
        match self {
            // Warm amber Homebrew tile with crisp white foamy beer mug (matches Rex official client)
            Self::Homebrew => (
                "#FBB02D",
                "#E08400",
                r##"<g fill="none" stroke="#FFFFFF" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><path fill="#FFFFFF" stroke="none" d="M6.4 10.6h9.6v7.1a1.7 1.7 0 0 1-1.7 1.7H8.1a1.7 1.7 0 0 1-1.7-1.7v-7.1Z"/><path d="M16 12h1.8a1.85 1.85 0 0 1 0 3.7H16"/><path fill="#FFFFFF" stroke="none" d="M6.2 10.6a2.1 2.1 0 0 1 .4-4.1 2.5 2.5 0 0 1 4.6-1.2 2.4 2.4 0 0 1 4.1 1.2 2.0 2.0 0 0 1 .7 4.1H6.2Z"/><line x1="9.4" y1="12.7" x2="9.4" y2="17" stroke="#E08400" stroke-width="1.4"/><line x1="12.9" y1="12.7" x2="12.9" y2="17" stroke="#E08400" stroke-width="1.4"/></g>"##,
            ),
            Self::Claude => (
                "#DF8162",
                "#C96442",
                r##"<g transform="translate(3.6 3.6) scale(0.7)"><path stroke="none" fill="#FFFFFF" d="m4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z"/></g>"##,
            ),
            Self::Codex => (
                "#26272B",
                "#141518",
                r##"<g transform="translate(3.8 3.8) scale(0.68)"><path stroke="none" fill="#FFFFFF" fill-rule="evenodd" d="M9.205 8.658v-2.26c0-.19.072-.333.238-.428l4.543-2.616c.619-.357 1.356-.523 2.117-.523 2.854 0 4.662 2.212 4.662 4.566 0 .167 0 .357-.024.547l-4.71-2.759a.797.797 0 00-.856 0l-5.97 3.473zm10.609 8.8V12.06c0-.333-.143-.57-.429-.737l-5.97-3.473 1.95-1.118a.433.433 0 01.476 0l4.543 2.617c1.309.76 2.189 2.378 2.189 3.948 0 1.808-1.07 3.473-2.76 4.163zM7.802 12.703l-1.95-1.142c-.167-.095-.239-.238-.239-.428V5.899c0-2.545 1.95-4.472 4.591-4.472 1 0 1.927.333 2.712.928L8.23 5.067c-.285.166-.428.404-.428.737v6.898zM12 15.128l-2.795-1.57v-3.33L12 8.658l2.795 1.57v3.33L12 15.128zm1.796 7.23c-1 0-1.927-.332-2.712-.927l4.686-2.712c.285-.166.428-.404.428-.737v-6.898l1.974 1.142c.167.095.238.238.238.428v5.233c0 2.545-1.974 4.472-4.614 4.472zm-5.637-5.303l-4.544-2.617c-1.308-.761-2.188-2.378-2.188-3.948A4.482 4.482 0 014.21 6.327v5.423c0 .333.143.571.428.738l5.947 3.449-1.95 1.118a.432.432 0 01-.476 0zm-.262 3.9c-2.688 0-4.662-2.021-4.662-4.519 0-.19.024-.38.047-.57l4.686 2.71c.286.167.571.167.856 0l5.97-3.448v2.26c0 .19-.07.333-.237.428l-4.543 2.616c-.619.357-1.356.523-2.117.523zm5.899 2.83a5.947 5.947 0 005.827-4.756C22.287 18.339 24 15.84 24 13.296c0-1.665-.713-3.282-1.998-4.448.119-.5.19-.999.19-1.498 0-3.401-2.759-5.947-5.946-5.947-.642 0-1.26.095-1.88.31A5.962 5.962 0 0010.205 0a5.947 5.947 0 00-5.827 4.757C1.713 5.447 0 7.945 0 10.49c0 1.666.713 3.283 1.998 4.448-.119.5-.19 1-.19 1.499 0 3.401 2.759 5.946 5.946 5.946.642 0 1.26-.095 1.88-.309a5.96 5.96 0 004.162 1.713z"/></g>"##,
            ),
            Self::Antigravity => (
                "#F7F9FC",
                "#E6ECF5",
                r##"<g transform="translate(3.8 3.8) scale(0.68)"><defs><radialGradient id="ag-g" gradientUnits="userSpaceOnUse" cx="3.5" cy="9.5" r="11.5"><stop offset="0" stop-color="#00B95C"/><stop offset="0.55" stop-color="#00B95C" stop-opacity="0.85"/><stop offset="1" stop-color="#00B95C" stop-opacity="0"/></radialGradient><radialGradient id="ag-r" gradientUnits="userSpaceOnUse" cx="20.5" cy="6.5" r="11"><stop offset="0" stop-color="#FC413D"/><stop offset="0.55" stop-color="#FC413D" stop-opacity="0.88"/><stop offset="1" stop-color="#FC413D" stop-opacity="0"/></radialGradient><radialGradient id="ag-y" gradientUnits="userSpaceOnUse" cx="11.2" cy="1.2" r="8.5"><stop offset="0" stop-color="#FFE432"/><stop offset="0.45" stop-color="#FBBC04" stop-opacity="0.92"/><stop offset="1" stop-color="#FBBC04" stop-opacity="0"/></radialGradient></defs><path stroke="none" fill="#3186FF" d="M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z"/><path stroke="none" fill="url(#ag-g)" d="M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z"/><path stroke="none" fill="url(#ag-r)" d="M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z"/><path stroke="none" fill="url(#ag-y)" d="M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z"/></g>"##,
            ),
            Self::OpenCode => (
                "#242B35",
                "#151920",
                r##"<g transform="translate(3.8 3.8) scale(0.68)"><path stroke="none" fill="#FFFFFF" fill-opacity="0.45" d="M8 12h8v6H8z"/><path stroke="none" fill="#FFFFFF" fill-rule="evenodd" d="M4 2h16v20H4zM8 6v12h8V6z"/></g>"##,
            ),
            Self::Gemini => (
                "#2563EB",
                "#1D4ED8",
                r##"<g transform="translate(3.8 3.8) scale(0.68)"><path stroke="none" fill="#FFFFFF" d="M11.04 19.32Q12 21.51 12 24q0-2.49.93-4.68.96-2.19 2.58-3.81t3.81-2.55Q21.51 12 24 12q-2.49 0-4.68-.93a12.3 12.3 0 0 1-3.81-2.58 12.3 12.3 0 0 1-2.58-3.81Q12 2.49 12 0q0 2.49-.96 4.68-.93 2.19-2.55 3.81a12.3 12.3 0 0 1-3.81 2.58Q2.49 12 0 12q2.49 0 4.68.96 2.19.93 3.81 2.55t2.55 3.81"/></g>"##,
            ),
            Self::Grok => (
                "#1B1B1D",
                "#0A0A0B",
                r##"<g transform="translate(4.4 4.4) scale(0.95)"><path stroke="none" fill="#FFFFFF" d="M.58392448 14.9254204 .8326 14.66295C2.004465 13.42985 3.1678 12.2082 2.45814 10.48105 1.50813 8.1701 2.061355 5.4619 3.820575 3.70057 5.6495 1.8709 8.3431 1.40957 10.59295 2.336505 11.0907 2.52161 11.5245 2.785025 11.86295 3.02993L9.98425 3.89849C8.235 3.163775 6.23115 3.66355 5.0081 4.88809 3.354105 6.5426 3.019895 9.4117 4.95835 11.2656L-.335 15.99995C-.066496 15.62975 .2538896 15.275934 .58392448 14.9254204ZM14.0391 2.288155 16.33165 0 16.20795.172288C14.4658 2.574355 13.6153 3.749045 14.29795 6.6879 14.76445 8.68415 14.261 10.90255 12.63545 12.53005 10.5861 14.58325 7.3066 15.0403 4.6059 13.19215L6.48885 12.3193C8.2125 12.99705 10.0983 12.69945 11.4536 11.34255 12.80895 9.9856 13.1133 8.00925 12.4321 6.3647 12.30265 6.05285 11.9144 5.97455 11.64275 6.1753L6.102 10.27035Z"/></g>"##,
            ),
            Self::Copilot => (
                "#2A313C",
                "#181D24",
                r##"<g transform="translate(3.8 3.8) scale(0.68)"><path stroke="none" fill="#FFFFFF" d="M23.922 16.997C23.061 18.492 18.063 22.02 12 22.02 5.937 22.02.939 18.492.078 16.997A.641.641 0 0 1 0 16.741v-2.869a.883.883 0 0 1 .053-.22c.372-.935 1.347-2.292 2.605-2.656.167-.429.414-1.055.644-1.517a10.098 10.098 0 0 1-.052-1.086c0-1.331.282-2.499 1.132-3.368.397-.406.89-.717 1.474-.952C7.255 2.937 9.248 1.98 11.978 1.98c2.731 0 4.767.957 6.166 2.093.584.235 1.077.546 1.474.952.85.869 1.132 2.037 1.132 3.368 0 .368-.014.733-.052 1.086.23.462.477 1.088.644 1.517 1.258.364 2.233 1.721 2.605 2.656a.841.841 0 0 1 .053.22v2.869a.641.641 0 0 1-.078.256Zm-11.75-5.992h-.344a4.359 4.359 0 0 1-.355.508c-.77.947-1.918 1.492-3.508 1.492-1.725 0-2.989-.359-3.782-1.259a2.137 2.137 0 0 1-.085-.104L4 11.746v6.585c1.435.779 4.514 2.179 8 2.179 3.486 0 6.565-1.4 8-2.179v-6.585l-.098-.104s-.033.045-.085.104c-.793.9-2.057 1.259-3.782 1.259-1.59 0-2.738-.545-3.508-1.492a4.359 4.359 0 0 1-.355-.508Zm2.328 3.25c.549 0 1 .451 1 1v2c0 .549-.451 1-1 1-.549 0-1-.451-1-1v-2c0-.549.451-1 1-1Zm-5 0c.549 0 1 .451 1 1v2c0 .549-.451 1-1 1-.549 0-1-.451-1-1v-2c0-.549.451-1 1-1Z"/></g>"##,
            ),
            Self::Pi => (
                "#6D28D9",
                "#4C1D95",
                r##"<g fill="none" stroke="#FFFFFF" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 8h13"/><path d="M9.5 8v9.5"/><path d="M14.5 8v7a2.5 2.5 0 0 0 2.5 2.5"/></g>"##,
            ),
            Self::FactoryDroid => (
                "#262626",
                "#121212",
                r##"<g transform="translate(4.5 4.5) scale(0.625)"><circle cx="12" cy="12" r="9" fill="none" stroke="#FFFFFF" stroke-width="2.2"/><circle cx="12" cy="12" r="3" fill="#FFFFFF"/></g>"##,
            ),
            Self::Amp => (
                "#292524",
                "#1C1917",
                r##"<g transform="translate(4.2 4.2) scale(0.56)"><path stroke="none" fill="#FB923C" d="M13.9197 13.61L17.3816 26.566L14.242 27.4049L11.2645 16.2643L0.119926 13.2906L0.957817 10.15L13.9197 13.61Z"/><path stroke="none" fill="#FFFFFF" d="M13.7391 16.0892L4.88169 24.9056L2.58872 22.6019L11.4461 13.7865L13.7391 16.0892Z"/><path stroke="none" fill="#FB923C" d="M18.9386 8.58315L22.4005 21.5392L19.2609 22.3781L16.2833 11.2374L5.13879 8.26381L5.97668 5.12318L18.9386 8.58315Z"/><path stroke="none" fill="#FFFFFF" d="M23.9803 3.55632L27.4422 16.5124L24.3025 17.3512L21.325 6.21062L10.1805 3.23698L11.0183 0.0963593L23.9803 3.55632Z"/></g>"##,
            ),
            Self::Trae => (
                "#102820",
                "#091913",
                r##"<g transform="translate(4.2 4.2) scale(0.65)"><path stroke="none" fill="#32F08C" d="M24 20.541H3.428v-3.426H0V3.4h24V20.54zM3.428 17.115h17.144V6.827H3.428v10.288zm8.573-5.196l-2.425 2.424-2.424-2.424 2.424-2.424 2.425 2.424zm6.857-.001l-2.424 2.423-2.425-2.423 2.425-2.425 2.424 2.425z"/></g>"##,
            ),
            Self::Omp => (
                "#231B32",
                "#140F1F",
                r##"<defs><linearGradient id="omp-b" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#f84fcc"/><stop offset=".5" stop-color="#9362f4"/><stop offset="1" stop-color="#00dbe4"/></linearGradient></defs><g transform="translate(3.5 2.8) scale(0.32)"><path stroke="none" fill="url(#omp-b)" d="M10 14h45v9h-9v33h-9V23h-9v22h-9V23h-9z"/></g>"##,
            ),
            Self::Kiro => (
                "#9B5CFF",
                "#7928CA",
                r##"<g transform="translate(1.6 1.6) scale(0.65)"><path stroke="none" fill="#FFFFFF" fill-rule="evenodd" d="M17.383 5.422a7.556 7.556 0 0 1 6.008 3.805c.148.257.406.796.52 1.085.394 1 .632 2.157.769 3.75.035.38.05 1.965.023 2.407-.125 2.168-.625 4.183-1.515 6.078a9.77 9.77 0 0 1-.801 1.437c-.93 1.305-2.320 2.332-3.480 2.570-.895.184-1.602-.1-2.048-.827a3.420 3.420 0 0 1-.25-.528c-.035-.097-.062-.129-.086-.09-.003.008-.09.075-.191.153-.95.722-2.02 1.175-3.059 1.293-.273.03-.859.023-1.085-.016-.715-.121-1.286-.441-1.649-.93a2.563 2.563 0 0 1-.328-.632c-.117-.36-.156-.813-.117-1.227.054-.55.226-1.184.484-1.766a.48.48 0 0 0 .043-.117 2.11 2.11 0 0 0-.137.055c-.363.16-.898.305-1.308.351-.844.098-1.426-.14-1.715-.699-.106-.203-.149-.39-.16-.676-.008-.261.008-.43.066-.656.059-.23.121-.367.403-.89.382-.72.492-.946.636-1.348.328-.899.48-1.723.688-3.754.148-1.469.254-2.14.433-2.766.028-.09.078-.277.114-.414.796-3.074 3.113-5.183 6.148-5.601.129-.016.309-.04.399-.047.238-.016.96-.02 1.195 0ZM16.754 11.336a.815.815 0 0 0-.375.219c-.176.18-.293.441-.356.804-.039.235-.058.602-.039.868.028.406.082.64.204.894.128.262.304.426.546.496.106.031.383.031.5 0 .422-.113.703-.531.801-1.191a4.822 4.822 0 0 0-.012-.95c-.062-.378-.183-.675-.359-.863a.808.808 0 0 0-.648-.293.804.804 0 0 0-.262.016ZM20.375 11.328a1.01 1.01 0 0 0-.363.188c-.164.144-.293.402-.364.718-.05.23-.07.426-.07.743 0 .32.02.511.07.742.11.496.352.808.688.898.121.031.379.031.5 0 .402-.105.68-.5.781-1.11.035-.198.047-.648.024-.87-.063-.63-.293-1.059-.649-1.23a1.513 1.513 0 0 0-.219-.079 1.362 1.362 0 0 0-.398 0Z"/></g>"##,
            ),
            Self::Qwen => (
                "#6E68F5",
                "#4F46E5",
                r##"<g transform="translate(4.1 4.2) scale(0.112)"><path stroke="none" fill="#FFFFFF" d="m140.93 85-16.35-28.33-1.93-3.34 8.66-15a3.323 3.323 0 0 0 0-3.34l-9.62-16.67c-.3-.51-.72-.93-1.22-1.22s-1.07-.45-1.67-.45H82.23l-8.66-15a3.33 3.33 0 0 0-2.89-1.67H51.43c-.59 0-1.17.16-1.66.45-.5.29-.92.71-1.22 1.22L32.19 29.98l-1.92 3.33H12.96c-.59 0-1.17.16-1.66.45-.5.29-.93.71-1.22 1.22L.45 51.66a3.323 3.323 0 0 0 0 3.34l18.28 31.67-8.66 15a3.32 3.32 0 0 0 0 3.34l9.62 16.67c.3.51.72.93 1.22 1.22s1.07.45 1.67.45h36.56l8.66 15a3.35 3.35 0 0 0 2.89 1.67h19.25a3.34 3.34 0 0 0 2.89-1.67l18.28-31.67h17.32c.6 0 1.17-.16 1.67-.45s.92-.71 1.22-1.22l9.62-16.67a3.323 3.323 0 0 0 0-3.34ZM51.44 3.33 61.07 20l-9.63 16.66h76.98l-9.62 16.66H45.67l-11.54-20zM57.21 120H22.58l9.63-16.67h19.25l-38.5-66.67h19.25l9.62 16.67L68.78 100l-11.55 20Zm61.59-33.34-9.62-16.67-38.49 66.67-9.63-16.67 9.63-16.66 26.94-46.67h23.1l17.32 30z"/></g>"##,
            ),
            Self::Kimi => (
                "#1F2329",
                "#0D1014",
                r##"<g transform="translate(4.2 4.2) scale(0.65)"><path stroke="none" fill="#FFFFFF" d="M19.514 7.342C19.711 7.862 19.814 8.413 19.816 8.969C19.816 12.494 15.998 14.697 12.946 12.934C11.529 12.116 10.657 10.605 10.657 8.969C10.657 5.646 14.085 3.431 17.115 4.793C15.26 3.373 12.99 2.607 10.655 2.612C4.772 2.614 0.005 7.381 0 13.265C0.002 19.148 4.772 23.918 10.655 23.92C16.538 23.916 21.306 19.147 21.31 13.265C21.312 11.155 20.687 9.095 19.514 7.342ZM14.841 4.666C14.841 8.191 18.657 10.395 21.709 8.632C23.127 7.814 24 6.302 24 4.666C24 1.14 20.184-1.061 17.13 0.699C15.714 1.519 14.841 3.03 14.841 4.666"/></g>"##,
            ),
            Self::Cline => (
                "#272B33",
                "#14171D",
                r##"<g transform="translate(4.8 4.4) scale(0.158)"><path stroke="none" fill="#FFFFFF" d="M65.45 16.3c10.89 0 19.71 8.86 19.71 19.8v6.6l5.74 11.46a4.48 4.48 0 0 1-.01 3.6L85.16 69.1v6.6c0 10.94-8.83 19.8-19.71 19.8H26.02c-10.89 0-19.71-8.86-19.71-19.8v-6.6L.45 57.8a4.48 4.48 0 0 1-.01-3.67L6.31 42.7v-6.6c0-10.94 8.83-19.8 19.71-19.8h39.43zm-2.52 5.7H29.19c-9.32 0-16.87 7.56-16.87 16.88v5.62l-4.88 9.46a4.48 4.48 0 0 0 .01 3.68l4.87 9.36v5.62c0 9.32 7.55 16.88 16.87 16.88h33.74c9.32 0 16.87-7.55 16.87-16.88V67l4.77-9.39a4.48 4.48 0 0 0 0-3.61L79.8 44.5v-5.62C79.8 29.56 72.25 22 62.93 22z"/><circle stroke="none" fill="#FFFFFF" cx="45.73" cy="11" r="11"/><rect stroke="none" fill="#FFFFFF" x="27" y="40.5" width="13" height="30" rx="6.5"/><rect stroke="none" fill="#FFFFFF" x="51" y="40.5" width="13" height="30" rx="6.5"/></g>"##,
            ),
            Self::Auggie => (
                "#242938",
                "#12151F",
                r##"<g transform="translate(3.8 3.8) scale(1.025)"><path stroke="none" fill="#FFFFFF" d="M9.972 13.193h2.577q.187 0 .277-.09t.091-.294V10.47q0-.324.133-.59.135-.27.36-.424a1 1 0 0 1 .099-.06 1 1 0 0 1-.1-.058 1.1 1.1 0 0 1-.359-.424 1.3 1.3 0 0 1-.133-.59v-2.33q0-.202-.091-.293t-.277-.089H9.972a.38.38 0 0 1-.294-.124.4.4 0 0 1-.108-.281q.002-.176.131-.293a.46.46 0 0 1 .313-.111h2.775c.36 0 .642.097.836.288q.293.29.294.832V8.24q0 .39.152.562.148.168.555.178a.4.4 0 0 1 .27.128.41.41 0 0 1 .104.287.44.44 0 0 1-.1.282.34.34 0 0 1-.277.132c-.266.006-.452.066-.55.177q-.151.174-.152.573v2.318c0 .235-.043.44-.128.607a.85.85 0 0 1-.389.387 1.3 1.3 0 0 1-.534.124V14h-2.854a.45.45 0 0 1-.315-.118.38.38 0 0 1-.129-.286q0-.164.109-.282a.38.38 0 0 1 .293-.123zM1.103 9.108a.4.4 0 0 1 .276-.128q.4-.008.55-.177.15-.173.151-.562V5.923q.002-.543.294-.832c.195-.191.477-.288.836-.288h2.775q.188 0 .313.111a.37.37 0 0 1 .131.293.4.4 0 0 1-.108.281.38.38 0 0 1-.293.123H3.45q-.186 0-.277.09t-.092.292v2.33c0 .213-.044.413-.133.59a1.1 1.1 0 0 1-.359.424 1 1 0 0 1-.1.059 1 1 0 0 1 .1.059q.225.156.359.423t.133.59v2.34q0 .203.092.293.088.09.277.089h2.577a.38.38 0 0 1 .294.123q.108.12.108.281a.38.38 0 0 1-.13.286.45.45 0 0 1-.314.118l-2.775-.003a1.4 1.4 0 0 1-.613-.126.87.87 0 0 1-.388-.387 1.34 1.34 0 0 1-.129-.608v-2.318q0-.4-.151-.572-.151-.168-.55-.177a.35.35 0 0 1-.278-.132.42.42 0 0 1-.102-.28q0-.173.103-.287"/><path stroke="none" fill="#FFFFFF" d="M5.437 10.36a.986.986 0 0 1-.994-.975c0-.538.446-.976.994-.976s.994.438.994.976a.986.986 0 0 1-.994.976M10.562 8.41c.548 0 .994.437.994.975a.986.986 0 0 1-.994.976.986.986 0 0 1-.994-.976c0-.538.446-.976.994-.976M8.74 2c.37 0 .446.15.446.275v.034q0 .034-.009.201-.01.162-.017.549-.018.378-.044 1.06c0 .106-.065.233-.375.233-.311 0-.376-.126-.376-.23l-.07-1.835v-.003c0-.13.078-.284.446-.284M7.256 2c.369 0 .446.15.446.275v.034q0 .034-.01.201-.007.162-.017.549-.017.378-.043 1.06c0 .106-.065.233-.376.233-.31 0-.375-.126-.375-.23l-.07-1.835v-.003C6.81 2.154 6.887 2 7.256 2"/></g>"##,
            ),
            Self::KiloCode => (
                "#1E1E1A",
                "#10100E",
                r##"<g transform="translate(4.4 4.4) scale(0.38)"><path stroke="none" fill="#F8F675" d="M27.9998324,34.6666921h6.6666279v5.3333023h-8.3809037l-3.6190266-3.6190266v-8.3809037h5.3333023v6.6666279ZM39.9997627,26.2857884l-3.6190266-3.6190266h-8.3809037v5.3333023h6.6666279v6.6666279h5.3333023v-8.3809037ZM17.3332326,22.6667578h-5.3333023v5.3333023h5.3333023v-5.3333023ZM0,36.3809638l3.6190266,3.6190266h13.714206v-5.3333023H5.3333023v-11.9999302H0v13.714206ZM33.9600959,11.9999247V3.619021L30.3410693-.0000056h-7.6745392v5.3333023h5.9602634v6.6666279h-5.9602634v5.3333023h17.3332326v-5.3333023h-6.0396668ZM5.3333023,0H0v17.3332326h5.3333023v-5.9999651h6.6666279v5.9999651h5.3333023v-5.9999651l-5.3333023-5.3333023h-6.6666279V0ZM17.3332326,0h-5.3333023v5.9999651h5.3333023V0Z"/></g>"##,
            ),
            Self::Junie => (
                "#2FE87E",
                "#12B86A",
                r##"<g transform="translate(1.4 1.4) scale(0.53)"><path stroke="none" fill="#FFFFFF" d="M25 15H35V16.75C35 29 30.5001 35 16.5001 35H15V25H16.5001C22.6251 25 25 22.875 25 16.75V15Z"/><rect stroke="none" fill="#FFFFFF" x="5" y="15" width="10" height="10"/><rect stroke="none" fill="#FFFFFF" x="15" y="5" width="10" height="10"/></g>"##,
            ),
            Self::MistralVibe => (
                "#24211E",
                "#12100E",
                r##"<g transform="translate(3 3.1) scale(0.64)"><path stroke="none" fill="#FFD800" d="M8.8147 5.35803H5.35791V8.46914H8.8147V5.35803ZM22.6419 5.35803H19.1851V8.46914H22.6419V5.35803Z"/><path stroke="none" fill="#FFAF00" d="M12.2715 8.81482H5.35791V11.9259H12.2715V8.81482ZM22.6421 8.81482H15.7285V11.9259H22.6421V8.81482Z"/><path stroke="none" fill="#FF8205" d="M22.6419 12.2716H5.35791V15.3827H22.6419V12.2716Z"/><path stroke="none" fill="#FA500F" d="M8.8147 15.7284H5.35791V18.8395H8.8147V15.7284ZM15.7283 15.7284H12.2715V18.8395H15.7283V15.7284ZM22.6419 15.7284H19.1851V18.8395H22.6419V15.7284Z"/><path stroke="none" fill="#E10500" d="M12.2718 19.1852H1.90137V22.2963H12.2718V19.1852ZM26.0989 19.1852H15.7285V22.2963H26.0989V19.1852Z"/></g>"##,
            ),
            Self::Devin => (
                "#132D2E",
                "#0A1B1C",
                r##"<g transform="translate(5 4) scale(0.0533)"><path stroke="none" fill="#2EE6B8" d="M1.84577e-10 100.797V38.6224C1.88813e-05 35.8899 1.45777 33.365 3.82414 31.9988L57.6539 0.920185C60.0203 -0.446051 62.9358 -0.446051 65.3022 0.920185L119.132 31.9988C121.498 33.3651 122.956 35.8899 122.956 38.6224V70.375C123.192 80.9262 128.769 91.103 138.577 96.7655C148.384 102.428 159.986 102.169 169.242 97.0979L196.74 81.2217C199.107 79.8554 202.022 79.8554 204.388 81.2217L258.218 112.3C260.585 113.667 262.042 116.191 262.042 118.924V181.081C262.042 183.814 260.585 186.339 258.218 187.705L204.388 218.783C202.022 220.15 199.107 220.15 196.74 218.783L169.464 203.036C160.173 197.847 148.465 197.536 138.579 203.244C128.772 208.906 123.195 219.083 122.959 229.634V261.378C122.959 264.111 121.501 266.635 119.135 268.002L65.3048 299.08C62.9384 300.447 60.0229 300.447 57.6566 299.08L3.82673 268.002C1.46036 266.635 0.00260562 264.111 0.00260562 261.378V199.221C0.0026245 196.488 1.46038 193.963 3.82675 192.597L57.6565 161.519C60.0229 160.152 62.9384 160.152 65.3048 161.519L92.8656 177.431C102.11 182.467 113.679 182.711 123.463 177.062C133.349 171.355 138.934 161.06 139.086 150.419C138.85 139.868 133.274 128.601 123.466 122.938C113.658 117.276 102.056 117.534 92.8007 122.606L65.1758 138.645C62.7991 140.025 59.8649 140.024 57.4894 138.642L3.80216 107.407C1.44816 106.038 -1.88809e-05 103.52 1.84577e-10 100.797Z"/></g>"##,
            ),
            Self::Cargo => (
                "#DD5933",
                "#B83B1A",
                r##"<g fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4.8 18.5 8.4v7.2L12 19.2 5.5 15.6V8.4Z"/><path d="M12 12 18.5 8.4"/><path d="M12 12v7.2"/><path d="M12 12 5.5 8.4"/></g>"##,
            ),
            Self::Git => (
                "#F35D3C",
                "#D63B1D",
                r##"<g fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="8" y1="5.5" x2="8" y2="15"/><circle cx="16.5" cy="7.5" r="2.2"/><circle cx="8" cy="17.2" r="2.2"/><path d="M16.5 9.8a6.8 6.8 0 0 1-6.5 6.8"/></g>"##,
            ),
            Self::GitHub => (
                "#2B3137",
                "#161B22",
                r##"<g fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="16.5" cy="16.5" r="2.2"/><circle cx="7.5" cy="7.5" r="2.2"/><path d="M12.5 7.5h2a2 2 0 0 1 2 2v4.8"/><line x1="7.5" y1="9.8" x2="7.5" y2="18.5"/></g>"##,
            ),
            Self::Docker => (
                "#2DA8F3",
                "#1A7FD0",
                r##"<g fill="#FFFFFF" stroke="none"><rect x="6" y="9.2" width="2.7" height="2.3" rx="0.4"/><rect x="9.4" y="9.2" width="2.7" height="2.3" rx="0.4"/><rect x="12.8" y="9.2" width="2.7" height="2.3" rx="0.4"/><rect x="9.4" y="6.2" width="2.7" height="2.3" rx="0.4"/><path d="M4.2 12.6h13.2c1.2 0 2.2-.5 2.7-1.5-.3 2.9-2.5 6.3-7.8 6.3-4.8 0-7.7-2.1-8.1-4.8Z"/></g>"##,
            ),
            Self::Kubernetes => (
                "#3B7CF7",
                "#2459C9",
                r##"<g fill="none" stroke="#FFFFFF" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 4.5 18.5 8.2 18.5 15.8 12 19.5 5.5 15.8 5.5 8.2"/><circle cx="12" cy="12" r="2.2"/><line x1="12" y1="6.8" x2="12" y2="9.8"/><line x1="16.4" y1="14.5" x2="13.9" y2="13.1"/><line x1="7.6" y1="14.5" x2="10.1" y2="13.1"/></g>"##,
            ),
            Self::Node => (
                "#4DA549",
                "#317A2F",
                r##"<g fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 4.5 18.5 8.2 18.5 15.8 12 19.5 5.5 15.8 5.5 8.2"/><path d="M9.8 14.8V9.2l4.4 5.6V9.2"/></g>"##,
            ),
            Self::Bun => (
                "#332A24",
                "#1C1714",
                r##"<g stroke="none"><path fill="#FBF0DF" d="M4.8 13.6c0-3.8 3.2-6.8 7.2-6.8s7.2 3 7.2 6.8c0 2.6-2.9 4.5-7.2 4.5s-7.2-1.9-7.2-4.5Z"/><circle cx="9.6" cy="13" r="1.05" fill="#1C1714"/><circle cx="14.4" cy="13" r="1.05" fill="#1C1714"/><path fill="none" stroke="#D97757" stroke-width="1.3" stroke-linecap="round" d="M10.7 15.2c.7.6 1.9.6 2.6 0"/></g>"##,
            ),
            Self::Deno => (
                "#242428",
                "#111114",
                r##"<g fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round"><circle cx="12" cy="12" r="7.2"/><path d="M9 17.5c0-2.6 1.4-4.8 4-4.8 1.2 0 2.2.4 2.8 1"/><circle cx="13" cy="10" r="1" fill="#FFFFFF" stroke="none"/></g>"##,
            ),
            Self::Python => (
                "#3C82B9",
                "#295F8B",
                r##"<g stroke="none"><path fill="#FFFFFF" d="M11.9 5c-2.6 0-2.5 1.1-2.5 1.1v2.1h2.7v.7H8.2S5.4 8.6 5.4 11.7s2 3.1 2 3.1h1.2v-1.6c0-1.3 1.1-2.3 2.4-2.3h2.4c1 0 1.6-.8 1.6-1.6V7S15.3 5 11.9 5Zm-1 1.4a.75.75 0 1 1 0 1.5.75.75 0 0 1 0-1.5Z"/><path fill="#FFD43B" d="M12.1 19c2.6 0 2.5-1.1 2.5-1.1v-2.1h-2.7v-.7h3.9s2.8.3 2.8-2.8-2-3.1-2-3.1h-1.2v1.6c0 1.3-1.1 2.3-2.4 2.3h-2.4c-1 0-1.6.8-1.6 1.6V17S8.7 19 12.1 19Zm1-1.4a.75.75 0 1 1 0-1.5.75.75 0 0 1 0 1.5Z"/></g>"##,
            ),
            Self::Go => (
                "#00B9E8",
                "#008CB3",
                r##"<g fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="4.2" y1="10.5" x2="6.8" y2="10.5"/><line x1="5" y1="13.5" x2="7.2" y2="13.5"/><path d="M12.8 12.2h-2.2m2.2 0a2.8 2.8 0 1 1-.6-1.8"/><circle cx="17.2" cy="12" r="2.6"/></g>"##,
            ),
            Self::Ruby => (
                "#DF3D34",
                "#B22019",
                r##"<g fill="none" stroke="#FFFFFF" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><polygon points="7.5 6 16.5 6 19.5 10 12 18.5 4.5 10"/><line x1="4.5" y1="10" x2="19.5" y2="10"/><path d="M12 18.5 9.2 10 12 6 14.8 10Z"/></g>"##,
            ),
            Self::Swift => (
                "#F8653E",
                "#DC3820",
                r##"<path fill="#FFFFFF" stroke="none" d="M5.4 15.8c3.8 3 9.7 2.5 13-1.3-1.9-1.5-3.8-3.8-5.1-7.2 1.5 2 3.2 3.4 4.7 3.8-1.3-3.5-4.1-6.3-7.6-7.1 2.1 2.7 3.2 5.2 3.4 7.1-2.5-1-5.1-2.7-7.2-5 1 2.7 2.9 5.2 5.5 7.2-2.4.7-4.6.3-6.7-.9Z"/>"##,
            ),
            Self::Neovim => (
                "#5DB542",
                "#3B822A",
                r##"<path fill="none" stroke="#FFFFFF" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" d="M7 18V6l10 12V6"/>"##,
            ),
            Self::Ssh => (
                "#14A393",
                "#0B776B",
                r##"<g fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><rect x="4.5" y="5.5" width="15" height="10" rx="2"/><path d="m8 9.2 2 1.8-2 1.8"/><line x1="12" y1="12.8" x2="15.5" y2="12.8"/><line x1="9" y1="18.5" x2="15" y2="18.5"/></g>"##,
            ),
            Self::Database => (
                "#5B52EE",
                "#4338CA",
                r##"<g fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><ellipse cx="12" cy="7" rx="6" ry="2.2"/><path d="M6 7v10c0 1.2 2.7 2.2 6 2.2s6-1 6-2.2V7"/><path d="M6 12c0 1.2 2.7 2.2 6 2.2s6-1 6-2.2"/></g>"##,
            ),
            Self::Nix => (
                "#6A91DE",
                "#496EB8",
                r##"<g fill="none" stroke="#FFFFFF" stroke-width="1.9" stroke-linecap="round"><line x1="12" y1="5" x2="12" y2="19"/><line x1="5.8" y1="8.5" x2="18.2" y2="15.5"/><line x1="18.2" y1="8.5" x2="5.8" y2="15.5"/><circle cx="12" cy="12" r="2.2" fill="#5A80CB"/></g>"##,
            ),
            Self::Terraform => (
                "#7E47C2",
                "#5B2E94",
                r##"<g fill="#FFFFFF" stroke="none"><polygon points="4.8 5.2 9.6 8 9.6 13.4 4.8 10.6"/><polygon points="10.4 8 15.2 10.8 15.2 16.2 10.4 13.4"/><polygon points="10.4 14.3 15.2 17.1 15.2 19.8 10.4 17"/><polygon points="16 8 19.2 6.2 19.2 11.6 16 13.4"/></g>"##,
            ),
            Self::Make => (
                "#64748B",
                "#475569",
                r##"<path fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" d="M14.2 7.2a1 1 0 0 0 0 1.4l1.2 1.2a1 1 0 0 0 1.4 0l2.2-2.2a4.5 4.5 0 0 1-6 6l-5.4 5.4a1.8 1.8 0 0 1-2.6-2.6L10.4 11a4.5 4.5 0 0 1 6-6Z"/>"##,
            ),
            Self::Monitor => (
                "#0EA5E9",
                "#0284C7",
                r##"<g fill="none" stroke="#FFFFFF" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 16.8a7.8 7.8 0 1 1 13 0"/><path d="m12 13.5 3.4-3.4"/></g>"##,
            ),
        }
    }
}

/// True when a process name is a standard interactive shell (which renders with the classic `>_` tile).
pub fn is_shell_command(raw: &str) -> bool {
    let Some(norm) = normalize_command_token(raw) else {
        return false;
    };
    matches!(
        norm.as_str(),
        "zsh"
            | "bash"
            | "sh"
            | "fish"
            | "nu"
            | "nushell"
            | "dash"
            | "tcsh"
            | "csh"
            | "ksh"
            | "ash"
            | "pwsh"
            | "powershell"
            | "cmd"
    )
}

/// True when an OSC terminal title looks like a default shell prompt (`user@host:~/dir` or a raw path)
/// rather than a purposeful program title.
pub fn looks_like_shell_prompt_title(title: &str) -> bool {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.starts_with('/') || trimmed.starts_with("~/") || trimmed == "~" {
        return true;
    }
    // Common `user@host:path` prompt title (e.g. `shibang@RockyMac:~/Code/personal/rust/Icebow`).
    if let Some((left, right)) = trimmed.split_once(':')
        && left.contains('@')
        && !left.contains(' ')
        && (right.starts_with('/') || right.starts_with('~') || right.is_empty())
    {
        return true;
    }
    false
}

fn normalize_command_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(|c| c == '"' || c == '\'');
    if trimmed.is_empty() {
        return None;
    }
    let unprefixed = trimmed.strip_prefix('-').unwrap_or(trimmed).trim();
    let base = unprefixed.rsplit(['/', '\\']).next().unwrap_or(unprefixed).trim();
    let base = base.strip_prefix('-').unwrap_or(base).trim();
    let lower = base.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    (!stem.is_empty()).then(|| stem.to_owned())
}

fn leading_command_token(title: &str) -> Option<&str> {
    let first = title.split_whitespace().next()?.trim();
    if first.is_empty() || first.contains('/') || first.contains('\\') || first.contains('@') || first.contains(':') {
        return None;
    }
    Some(first)
}
