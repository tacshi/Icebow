//! Colorful vector file-type icons mapped from filenames and extensions.
//!
//! Every icon uses a `24x24` coordinate grid with pure SVG paths and shapes (no `<mask>`,
//! `<filter>`, or `<text>`) so NSH's vector renderer draws them crisply at 12–16pt across
//! macOS, Windows, Linux, iOS, and Android in both light and dark themes.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileIcon {
    Rust,
    TypeScript,
    JavaScript,
    ReactTs,
    ReactJs,
    Python,
    Go,
    Swift,
    Kotlin,
    Java,
    C,
    Cpp,
    CSharp,
    Dart,
    Ruby,
    Php,
    Zig,
    Lua,
    Elixir,
    Vue,
    Svelte,
    Astro,
    Html,
    Css,
    Sass,
    Markdown,
    Json,
    Yaml,
    Toml,
    Xml,
    Sql,
    GraphQl,
    Csv,
    Env,
    Lock,
    Pdf,
    Text,
    Shell,
    Docker,
    Git,
    Make,
    Node,
    Diff,
    Nix,
    Terraform,
    Image,
    Svg,
    Video,
    Audio,
    Archive,
    Wasm,
    Font,
    Certificate,
}

impl FileIcon {
    #[cfg(test)]
    pub const ALL: &'static [FileIcon] = &[
        FileIcon::Rust,
        FileIcon::TypeScript,
        FileIcon::JavaScript,
        FileIcon::ReactTs,
        FileIcon::ReactJs,
        FileIcon::Python,
        FileIcon::Go,
        FileIcon::Swift,
        FileIcon::Kotlin,
        FileIcon::Java,
        FileIcon::C,
        FileIcon::Cpp,
        FileIcon::CSharp,
        FileIcon::Dart,
        FileIcon::Ruby,
        FileIcon::Php,
        FileIcon::Zig,
        FileIcon::Lua,
        FileIcon::Elixir,
        FileIcon::Vue,
        FileIcon::Svelte,
        FileIcon::Astro,
        FileIcon::Html,
        FileIcon::Css,
        FileIcon::Sass,
        FileIcon::Markdown,
        FileIcon::Json,
        FileIcon::Yaml,
        FileIcon::Toml,
        FileIcon::Xml,
        FileIcon::Sql,
        FileIcon::GraphQl,
        FileIcon::Csv,
        FileIcon::Env,
        FileIcon::Lock,
        FileIcon::Pdf,
        FileIcon::Text,
        FileIcon::Shell,
        FileIcon::Docker,
        FileIcon::Git,
        FileIcon::Make,
        FileIcon::Node,
        FileIcon::Diff,
        FileIcon::Nix,
        FileIcon::Terraform,
        FileIcon::Image,
        FileIcon::Svg,
        FileIcon::Video,
        FileIcon::Audio,
        FileIcon::Archive,
        FileIcon::Wasm,
        FileIcon::Font,
        FileIcon::Certificate,
    ];

    /// Resolves a file path or filename (optionally carrying a `#L1-20` or `:42` suffix) to a
    /// colorful [`FileIcon`], returning `None` for unrecognized/generic files.
    pub fn from_path(raw: &str) -> Option<FileIcon> {
        let cleaned = strip_path_suffix(raw.trim());
        let name = cleaned.rsplit(['/', '\\']).next().unwrap_or(cleaned).trim();
        if name.is_empty() || name == "." || name == ".." {
            return None;
        }
        let lower: std::borrow::Cow<'_, str> = if name.bytes().any(|b| b.is_ascii_uppercase()) {
            std::borrow::Cow::Owned(name.to_ascii_lowercase())
        } else {
            std::borrow::Cow::Borrowed(name)
        };

        // Exact special filenames and prefixes first.
        match lower.as_ref() {
            "cargo.toml" => return Some(FileIcon::Rust),
            "cargo.lock" | "package-lock.json" | "pnpm-lock.yaml" | "yarn.lock" | "bun.lock" | "bun.lockb"
            | "poetry.lock" | "uv.lock" | "gemfile.lock" | "podfile.lock" | "composer.lock" | "flake.lock"
            | "mix.lock" | "pubspec.lock" | "pipfile.lock" | "packages.lock.json" => return Some(FileIcon::Lock),
            "package.json" | ".nvmrc" | ".node-version" | ".npmrc" | ".yarnrc" | ".yarnrc.yml" => {
                return Some(FileIcon::Node);
            }
            "tsconfig.json" | "jsconfig.json" => return Some(FileIcon::TypeScript),
            "go.mod" | "go.sum" | "go.work" => return Some(FileIcon::Go),
            "dockerfile"
            | "containerfile"
            | ".dockerignore"
            | "docker-compose.yml"
            | "docker-compose.yaml"
            | "compose.yml"
            | "compose.yaml" => return Some(FileIcon::Docker),
            ".gitignore" | ".gitattributes" | ".gitmodules" | ".gitkeep" | ".gitconfig" | ".mailmap" => {
                return Some(FileIcon::Git);
            }
            "makefile" | "gnumakefile" | "justfile" | "cmakelists.txt" | "taskfile.yml" | "taskfile.yaml" | "build"
            | "build.bazel" | "workspace" | "workspace.bazel" => return Some(FileIcon::Make),
            "gemfile" | "rakefile" | "podfile" | "vagrantfile" | "brewfile" | "fastfile" | "appfile" => {
                return Some(FileIcon::Ruby);
            }
            "procfile" | ".bashrc" | ".zshrc" | ".zprofile" | ".bash_profile" | ".profile" => {
                return Some(FileIcon::Shell);
            }
            ".env" | ".editorconfig" | ".envrc" => return Some(FileIcon::Env),
            "license" | "copying" | "authors" | "contributors" | "notice" | "readme" | "changelog" => {
                return Some(FileIcon::Text);
            }
            _ => {}
        }

        if lower.starts_with("dockerfile.") || lower.starts_with("containerfile.") {
            return Some(FileIcon::Docker);
        }
        if lower.starts_with(".env.") || lower.ends_with(".env") {
            return Some(FileIcon::Env);
        }
        if lower.starts_with("tsconfig.") && lower.ends_with(".json") {
            return Some(FileIcon::TypeScript);
        }
        if lower.starts_with("license.") || lower.starts_with("readme.") {
            if lower.ends_with(".md") || lower.ends_with(".markdown") || lower.ends_with(".mdx") {
                return Some(FileIcon::Markdown);
            }
            return Some(FileIcon::Text);
        }
        if lower.ends_with(".d.ts") || lower.ends_with(".d.mts") || lower.ends_with(".d.cts") {
            return Some(FileIcon::TypeScript);
        }
        if lower.ends_with(".tar.gz")
            || lower.ends_with(".tar.bz2")
            || lower.ends_with(".tar.xz")
            || lower.ends_with(".tar.zst")
        {
            return Some(FileIcon::Archive);
        }

        let (_, ext) = lower.rsplit_once('.')?;
        if ext.is_empty() {
            return None;
        }
        match ext {
            "rs" => Some(FileIcon::Rust),
            "ts" | "mts" | "cts" => Some(FileIcon::TypeScript),
            "js" | "mjs" | "cjs" => Some(FileIcon::JavaScript),
            "tsx" => Some(FileIcon::ReactTs),
            "jsx" => Some(FileIcon::ReactJs),
            "py" | "pyi" | "pyw" | "ipynb" => Some(FileIcon::Python),
            "go" => Some(FileIcon::Go),
            "swift" => Some(FileIcon::Swift),
            "kt" | "kts" => Some(FileIcon::Kotlin),
            "java" | "jar" | "class" | "gradle" => Some(FileIcon::Java),
            "c" | "h" => Some(FileIcon::C),
            "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "inl" | "mm" | "m" => Some(FileIcon::Cpp),
            "cs" | "csx" => Some(FileIcon::CSharp),
            "dart" => Some(FileIcon::Dart),
            "rb" | "erb" | "gemspec" | "rake" => Some(FileIcon::Ruby),
            "php" | "phtml" => Some(FileIcon::Php),
            "zig" | "zon" => Some(FileIcon::Zig),
            "lua" | "luau" => Some(FileIcon::Lua),
            "ex" | "exs" | "heex" | "eex" => Some(FileIcon::Elixir),
            "vue" => Some(FileIcon::Vue),
            "svelte" => Some(FileIcon::Svelte),
            "astro" => Some(FileIcon::Astro),
            "html" | "htm" | "xhtml" => Some(FileIcon::Html),
            "css" | "pcss" | "postcss" => Some(FileIcon::Css),
            "scss" | "sass" | "less" | "styl" => Some(FileIcon::Sass),
            "md" | "mdx" | "markdown" | "rst" | "adoc" => Some(FileIcon::Markdown),
            "json" | "jsonc" | "json5" | "jsonl" | "ndjson" | "webmanifest" | "arb" => Some(FileIcon::Json),
            "yml" | "yaml" => Some(FileIcon::Yaml),
            "toml" => Some(FileIcon::Toml),
            "xml" | "plist" | "xaml" | "xsl" | "xsd" | "csproj" | "xcscheme" | "entitlements" => Some(FileIcon::Xml),
            "sql" | "sqlite" | "sqlite3" | "db" | "prisma" => Some(FileIcon::Sql),
            "graphql" | "gql" => Some(FileIcon::GraphQl),
            "csv" | "tsv" | "xls" | "xlsx" | "ods" => Some(FileIcon::Csv),
            "ini" | "cfg" | "conf" | "config" | "properties" | "env" => Some(FileIcon::Env),
            "lock" => Some(FileIcon::Lock),
            "pdf" => Some(FileIcon::Pdf),
            "txt" | "log" | "rtf" => Some(FileIcon::Text),
            "sh" | "bash" | "zsh" | "fish" | "ksh" | "ps1" | "psm1" | "bat" | "cmd" | "nu" => Some(FileIcon::Shell),
            "mk" | "cmake" | "bzl" | "bazel" | "ninja" => Some(FileIcon::Make),
            "diff" | "patch" => Some(FileIcon::Diff),
            "nix" => Some(FileIcon::Nix),
            "tf" | "tfvars" | "hcl" => Some(FileIcon::Terraform),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "icns" | "heic" | "heif" | "avif" | "tiff"
            | "tif" | "psd" => Some(FileIcon::Image),
            "svg" => Some(FileIcon::Svg),
            "mp4" | "mov" | "webm" | "mkv" | "avi" | "m4v" | "gifv" => Some(FileIcon::Video),
            "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "opus" => Some(FileIcon::Audio),
            "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" | "zst" | "dmg" | "pkg" | "deb" | "rpm"
            | "apk" | "ipa" => Some(FileIcon::Archive),
            "wasm" | "wat" => Some(FileIcon::Wasm),
            "ttf" | "otf" | "woff" | "woff2" => Some(FileIcon::Font),
            "pem" | "crt" | "cer" | "key" | "pub" | "p12" => Some(FileIcon::Certificate),
            _ => None,
        }
    }

    /// SVG markup body placed inside the `24x24` `<svg>` wrapper in [`super::Icon`].
    ///
    /// Every shape overrides `stroke` (via `<g stroke="none">` or explicit colored `stroke="..."`)
    /// so colorful icons never inherit the surrounding monochrome `currentColor` stroke.
    pub(super) fn body(self) -> &'static str {
        match self {
            // Rust: iconic 8-tooth warm rust-orange gear with inner ring.
            FileIcon::Rust => {
                r##"<g stroke="none" fill="#DE542C"><path fill-rule="evenodd" d="M12 4.6a7.4 7.4 0 1 0 0 14.8 7.4 7.4 0 0 0 0-14.8Zm0 4a3.4 3.4 0 1 1 0 6.8 3.4 3.4 0 0 1 0-6.8Z"/><rect x="10.4" y="1.5" width="3.2" height="3.8" rx="1"/><rect x="10.4" y="18.7" width="3.2" height="3.8" rx="1"/><rect x="1.5" y="10.4" width="3.8" height="3.2" rx="1"/><rect x="18.7" y="10.4" width="3.8" height="3.2" rx="1"/><rect x="10.4" y="1.5" width="3.2" height="3.8" rx="1" transform="rotate(45 12 12)"/><rect x="10.4" y="18.7" width="3.2" height="3.8" rx="1" transform="rotate(45 12 12)"/><rect x="1.5" y="10.4" width="3.8" height="3.2" rx="1" transform="rotate(45 12 12)"/><rect x="18.7" y="10.4" width="3.8" height="3.2" rx="1" transform="rotate(45 12 12)"/></g>"##
            }
            // TypeScript: blue badge with crisp white TS vector letters.
            FileIcon::TypeScript => {
                r##"<rect stroke="none" fill="#3178C6" x="2" y="2" width="20" height="20" rx="3.5"/><path fill="none" stroke="#FFFFFF" stroke-width="2.15" d="M5.4 9H11.4M8.4 9V16.8M18.3 10.6C18.2 9.4 17.2 8.9 15.8 8.9C14.4 8.9 13.6 9.6 13.6 10.7C13.6 11.7 14.4 12.2 15.9 12.6C17.4 13 18.4 13.5 18.4 14.8C18.4 16 17.3 16.8 15.8 16.8C14.3 16.8 13.4 16.1 13.3 15"/>"##
            }
            // JavaScript: warm gold badge with dark JS vector letters for high contrast in light & dark modes.
            FileIcon::JavaScript => {
                r##"<rect stroke="none" fill="#EAB308" x="2" y="2" width="20" height="20" rx="3.5"/><path fill="none" stroke="#1F2328" stroke-width="2.15" d="M10.1 9V14.4C10.1 15.9 9.2 16.8 7.8 16.8C6.7 16.8 6 16.2 5.7 15.3M18.3 10.6C18.2 9.4 17.2 8.9 15.8 8.9C14.4 8.9 13.6 9.6 13.6 10.7C13.6 11.7 14.4 12.2 15.9 12.6C17.4 13 18.4 13.5 18.4 14.8C18.4 16 17.3 16.8 15.8 16.8C14.3 16.8 13.4 16.1 13.3 15"/>"##
            }
            // React TypeScript (.tsx): vivid sky-blue 3-orbit atom.
            FileIcon::ReactTs => {
                r##"<g fill="none" stroke="#0EA5E9" stroke-width="1.65"><ellipse cx="12" cy="12" rx="9.5" ry="3.8"/><ellipse cx="12" cy="12" rx="9.5" ry="3.8" transform="rotate(60 12 12)"/><ellipse cx="12" cy="12" rx="9.5" ry="3.8" transform="rotate(120 12 12)"/></g><circle stroke="none" fill="#0EA5E9" cx="12" cy="12" r="2.2"/>"##
            }
            // React JavaScript (.jsx): warm amber-gold 3-orbit atom.
            FileIcon::ReactJs => {
                r##"<g fill="none" stroke="#E5A50A" stroke-width="1.65"><ellipse cx="12" cy="12" rx="9.5" ry="3.8"/><ellipse cx="12" cy="12" rx="9.5" ry="3.8" transform="rotate(60 12 12)"/><ellipse cx="12" cy="12" rx="9.5" ry="3.8" transform="rotate(120 12 12)"/></g><circle stroke="none" fill="#E5A50A" cx="12" cy="12" r="2.2"/>"##
            }
            // Python: iconic interlocking blue and gold serpents.
            FileIcon::Python => {
                r##"<g stroke="none" transform="translate(-1.8 -1.8) scale(1.15)"><path fill="#3776AB" d="M11.9 2.5C8.5 2.5 8.7 4 8.7 4v1.9h3.4v.7H6.8S4 6.3 4 9.9c0 3.6 2.4 3.5 2.4 3.5h1.5v-1.8s-.1-2.4 2.4-2.4h3.5s2.2 0 2.2-2.2V4.7s.3-2.2-4.1-2.2Zm-1.8 1.3a.85.85 0 1 1 0 1.7.85.85 0 0 1 0-1.7Z"/><path fill="#EAB308" d="M12.1 21.5c3.4 0 3.2-1.5 3.2-1.5v-1.9h-3.4v-.7h5.3S20 17.7 20 14.1c0-3.6-2.4-3.5-2.4-3.5h-1.5v1.8s.1 2.4-2.4 2.4h-3.5s-2.2 0-2.2 2.2v2.3s-.3 2.2 4.1 2.2Zm1.8-1.3a.85.85 0 1 1 0-1.7.85.85 0 0 1 0 1.7Z"/></g>"##
            }
            // Go: cyan badge with bold white GO letters.
            FileIcon::Go => {
                r##"<rect stroke="none" fill="#00ADD8" x="1.5" y="4.5" width="21" height="15" rx="4"/><path fill="none" stroke="#FFFFFF" stroke-width="2.1" d="M10.8 9.8C10.3 9 9.4 8.6 8.3 8.6C6.4 8.6 5.2 10 5.2 12C5.2 14 6.4 15.4 8.4 15.4C10 15.4 11 14.3 11 12.6H8.6"/><ellipse fill="none" stroke="#FFFFFF" stroke-width="2.1" cx="16.4" cy="12" rx="2.7" ry="3.4"/>"##
            }
            // Swift: vivid orange-red Swift bird mark.
            FileIcon::Swift => {
                r##"<path stroke="none" fill="#F05138" d="M19.8 16.7c1.6-3.2.8-7.4-2.1-10.3-1.4-1.4-3.1-2.4-4.9-2.9 2.2 2.1 3.3 4.8 2.9 7.4-2.4-1.8-5.4-4.3-8.1-7.1 1.6 2.8 4 5.7 6.5 7.9-2.8-1.1-5.8-2.9-8.5-5.3 1.7 3 4.5 6 7.8 7.8-2.9.8-6.4.4-9.5-1.5 2.4 3.5 6.4 5.5 10.6 5.3 2.2-.1 4.1-.8 5.6-1.9.8.6 1.5 1.3 2.2 2.2.2-1.7-.6-3.2-2.6-4.1l.1-.5Z"/>"##
            }
            // Kotlin: iconic 3-plane gradient-like faceted ribbon.
            FileIcon::Kotlin => {
                r##"<g stroke="none"><polygon fill="#7F52FF" points="3,3 21,3 12,12 3,21"/><polygon fill="#E44857" points="3,3 12.2,3 3,12.2"/><polygon fill="#C711E1" points="12,12 21,21 3,21"/></g>"##
            }
            // Java: blue coffee cup with warm orange steam wisps.
            FileIcon::Java => {
                r##"<path fill="none" stroke="#E76F00" stroke-width="2" d="M9.5 8.5c0-1.5 1.6-2 1.6-3.5S9.7 3 9.7 3M13.5 8.5c0-1.5 1.6-2 1.6-3.5S13.7 3 13.7 3"/><path stroke="none" fill="#5382A1" d="M5 11.2h10.5v4.3a4.5 4.5 0 0 1-4.5 4.5H9.5A4.5 4.5 0 0 1 5 15.5v-4.3Z"/><path fill="none" stroke="#5382A1" stroke-width="2" d="M15.5 12.2h1.8a2 2 0 0 1 0 4h-1.8M5 21.2h12"/>"##
            }
            // C: steel-blue hexagon with crisp white C.
            FileIcon::C => {
                r##"<polygon stroke="none" fill="#5C8DBC" points="12,2 20.6,7 20.6,17 12,22 3.4,17 3.4,7"/><path fill="none" stroke="#FFFFFF" stroke-width="2.4" d="M15.4 9.4A4.4 4.4 0 1 0 15.4 14.6"/>"##
            }
            // C++: deep blue hexagon with crisp white C+.
            FileIcon::Cpp => {
                r##"<polygon stroke="none" fill="#00599C" points="12,2 20.6,7 20.6,17 12,22 3.4,17 3.4,7"/><path fill="none" stroke="#FFFFFF" stroke-width="2.2" d="M12.2 9.4A3.8 3.8 0 1 0 12.2 14.6M16.2 9.8V14.2M14 12H18.4"/>"##
            }
            // C#: violet hexagon with crisp white C and # strokes.
            FileIcon::CSharp => {
                r##"<polygon stroke="none" fill="#7C3AED" points="12,2 20.6,7 20.6,17 12,22 3.4,17 3.4,7"/><path fill="none" stroke="#FFFFFF" stroke-width="2" d="M11.6 9.5A3.6 3.6 0 1 0 11.6 14.5M14.8 9.6L14.2 14.4M17.3 9.6L16.7 14.4M13.4 11H18.2M13 13H17.8"/>"##
            }
            // Dart: multi-facet cyan/blue folded kite.
            FileIcon::Dart => {
                r##"<g stroke="none"><polygon fill="#00B4AB" points="6.5,6.5 16.5,6.5 21,11 21,17.5 17.5,21 11,21 6.5,16.5"/><polygon fill="#027DFD" points="6.5,6.5 16.5,6.5 12,2 4.5,9.5"/><polygon fill="#01579B" points="6.5,6.5 6.5,16.5 3,13 3,9.5"/><polygon fill="#29B6F6" points="6.5,6.5 16.5,16.5 16.5,6.5"/></g>"##
            }
            // Ruby: faceted crimson gem.
            FileIcon::Ruby => {
                r##"<g stroke="none"><polygon fill="#DC2626" points="6.5,4 17.5,4 21.5,9.5 12,21 2.5,9.5"/><polygon fill="#EF4444" points="6.5,4 17.5,4 15.2,9.5 8.8,9.5"/><polygon fill="#B91C1C" points="15.2,9.5 21.5,9.5 12,21"/><polygon fill="#F87171" points="2.5,9.5 8.8,9.5 6.5,4"/></g>"##
            }
            // PHP: indigo pill with crisp white P-H-P bar mark.
            FileIcon::Php => {
                r##"<ellipse stroke="none" fill="#777BB4" cx="12" cy="12" rx="10.5" ry="6.8"/><path fill="none" stroke="#FFFFFF" stroke-width="1.9" d="M5.6 14.8V9.2H7.4A1.5 1.5 0 0 1 7.4 12.2H5.6M10.8 9.2V14.8M13.6 9.2V14.8M10.8 12H13.6M16.5 14.8V9.2H18.3A1.5 1.5 0 0 1 18.3 12.2H16.5"/>"##
            }
            // Zig: bold amber lightning-Z emblem.
            FileIcon::Zig => {
                r##"<g stroke="none" fill="#F59E0B"><polygon points="3.5,5.5 20.5,5.5 18.2,8.8 3.5,8.8"/><polygon points="5.8,15.2 20.5,15.2 20.5,18.5 3.5,18.5"/><polygon points="15.4,5.5 20.5,5.5 8.6,18.5 3.5,18.5"/></g>"##
            }
            // Lua: royal-blue moon with white crater and orbiting satellite.
            FileIcon::Lua => {
                r##"<circle stroke="none" fill="#2563EB" cx="10.8" cy="13.2" r="7.4"/><circle stroke="none" fill="#FFFFFF" cx="13.4" cy="10.6" r="2.2"/><circle stroke="none" fill="#2563EB" cx="18.6" cy="5.4" r="2.2"/>"##
            }
            // Elixir: faceted purple droplet.
            FileIcon::Elixir => {
                r##"<g stroke="none"><path fill="#7C3AED" d="M12.2 2.2C9.5 6.4 5.5 10.5 5.5 15a6.5 6.5 0 0 0 13 0c0-3.6-2.5-7.4-6.3-12.8Z"/><path fill="#A78BFA" d="M12.2 2.2c-1.8 4-3.7 7.6-3.7 11.4 0 2.5 1.5 4.4 3.5 4.9-2.2-2.6-1.9-7.1.2-16.3Z"/></g>"##
            }
            // Vue: iconic green outer V + slate-navy inner V.
            FileIcon::Vue => {
                r##"<g stroke="none"><polygon fill="#41B883" points="2,4.5 6.2,4.5 12,14.5 17.8,4.5 22,4.5 12,21"/><polygon fill="#35495E" points="6.2,4.5 9.8,4.5 12,8.4 14.2,4.5 17.8,4.5 12,14.5"/></g>"##
            }
            // Svelte: flame-orange rounded S-ribbon.
            FileIcon::Svelte => {
                r##"<path fill="none" stroke="#FF3E00" stroke-width="3.2" d="M16.5 6.2C14.8 4.4 11.5 4.3 9.2 6C7 7.6 6.8 10.3 8.8 11.5L15.2 12.8C17.2 14 17 16.7 14.8 18.2C12.5 19.8 9.2 19.6 7.5 17.8"/>"##
            }
            // Astro: violet A-arch with vivid orange thruster flame.
            FileIcon::Astro => {
                r##"<g stroke="none"><path fill="#7C3AED" d="M12 2.2 5 16.8h3.7l1.2-2.8h4.2l1.2 2.8H19L12 2.2Zm-1.1 8.8L12 8.2l1.1 2.8h-2.2Z"/><path fill="#FF5D01" d="M8.8 16.5c.6 2.5 1.8 4.4 3.2 5 1.4-.6 2.6-2.5 3.2-5-1.1 1-2.1 1.4-3.2 1.4s-2.1-.4-3.2-1.4Z"/></g>"##
            }
            // HTML: vivid orange angle brackets.
            FileIcon::Html => {
                r##"<path fill="none" stroke="#E34F26" stroke-width="2.5" d="M8.5 7 3.2 12l5.3 5M15.5 7l5.3 5-5.3 5M13.6 5.8l-3.2 12.4"/>"##
            }
            // CSS: crisp blue hash mark.
            FileIcon::Css => {
                r##"<path fill="none" stroke="#2563EB" stroke-width="2.5" d="M5 9h14M4 15h14M10 4 8 20M16 4l-2 16"/>"##
            }
            // Sass/SCSS: rose-pink hash mark.
            FileIcon::Sass => {
                r##"<path fill="none" stroke="#CF649A" stroke-width="2.5" d="M5 9h14M4 15h14M10 4 8 20M16 4l-2 16"/>"##
            }
            // Markdown: blue outline frame with bold M and down-arrow.
            FileIcon::Markdown => {
                r##"<rect fill="none" stroke="#0EA5E9" stroke-width="2" x="2.2" y="4.5" width="19.6" height="15" rx="2.5"/><path fill="none" stroke="#0EA5E9" stroke-width="2.1" d="M5.8 15.2V8.8l2.7 3.4 2.7-3.4v6.4M16.8 8.8v6M14.5 12.6l2.3 2.5 2.3-2.5"/>"##
            }
            // JSON: warm amber curly braces.
            FileIcon::Json => {
                r##"<path fill="none" stroke="#E5A50A" stroke-width="2.3" d="M8.8 4.2C7 4.2 6.4 5.2 6.4 6.8v2.6c0 1.4-.7 2.2-2.2 2.6 1.5.4 2.2 1.2 2.2 2.6v2.6c0 1.6.6 2.6 2.4 2.6M15.2 4.2c1.8 0 2.4 1 2.4 2.6v2.6c0 1.4.7 2.2 2.2 2.6-1.5.4-2.2 1.2-2.2 2.6v2.6c0 1.6-.6 2.6-2.4 2.6"/>"##
            }
            // YAML: rose-red structured key/value hierarchy bars.
            FileIcon::Yaml => {
                r##"<g stroke="none"><rect fill="#E11D48" x="3.5" y="5" width="6.5" height="3" rx="1.2"/><rect fill="#FB7185" x="12" y="5" width="8.5" height="3" rx="1.2"/><rect fill="#E11D48" x="7" y="10.5" width="5.5" height="3" rx="1.2"/><rect fill="#FB7185" x="14.5" y="10.5" width="6" height="3" rx="1.2"/><rect fill="#E11D48" x="7" y="16" width="8" height="3" rx="1.2"/><circle fill="#E11D48" cx="4.5" cy="12" r="1.4"/><circle fill="#E11D48" cx="4.5" cy="17.5" r="1.4"/></g>"##
            }
            // TOML: iconic [T] slate brackets + vivid orange T.
            FileIcon::Toml => {
                r##"<path fill="none" stroke="#64748B" stroke-width="2.3" d="M6.8 4.5H3.8v15h3M17.2 4.5h3v15h-3"/><path fill="none" stroke="#F97316" stroke-width="2.5" d="M8.2 8.2h7.6M12 8.2v8.8"/>"##
            }
            // XML/Plist: orange angled code tags.
            FileIcon::Xml => {
                r##"<path fill="none" stroke="#F97316" stroke-width="2.3" d="M8.5 7.2 3.5 12l5 4.8M15.5 7.2l5 4.8-5 4.8"/><circle stroke="none" fill="#F97316" cx="12" cy="12" r="1.6"/>"##
            }
            // SQL/Database: teal 3-tier database cylinder.
            FileIcon::Sql => {
                r##"<g fill="none" stroke="#14B8A6" stroke-width="2"><ellipse cx="12" cy="6" rx="7.5" ry="2.8" fill="#14B8A6" fill-opacity="0.24"/><path d="M4.5 6v12c0 1.55 3.36 2.8 7.5 2.8s7.5-1.25 7.5-2.8V6"/><path d="M4.5 12c0 1.55 3.36 2.8 7.5 2.8s7.5-1.25 7.5-2.8"/></g>"##
            }
            // GraphQL: magenta hexagon + inscribed triangle + 6 node dots.
            FileIcon::GraphQl => {
                r##"<g fill="none" stroke="#E535AB" stroke-width="1.6"><polygon points="12,3.2 19.6,7.6 19.6,16.4 12,20.8 4.4,16.4 4.4,7.6"/><polygon points="12,3.2 19.6,16.4 4.4,16.4"/></g><g stroke="none" fill="#E535AB"><circle cx="12" cy="3.2" r="1.8"/><circle cx="19.6" cy="7.6" r="1.8"/><circle cx="19.6" cy="16.4" r="1.8"/><circle cx="12" cy="20.8" r="1.8"/><circle cx="4.4" cy="16.4" r="1.8"/><circle cx="4.4" cy="7.6" r="1.8"/></g>"##
            }
            // CSV/Spreadsheet: emerald green data table.
            FileIcon::Csv => {
                r##"<rect stroke="none" fill="#16A34A" x="3" y="4" width="18" height="4.8" rx="1.5"/><rect fill="none" stroke="#16A34A" stroke-width="1.9" x="3.2" y="4.2" width="17.6" height="15.6" rx="2"/><path fill="none" stroke="#16A34A" stroke-width="1.7" d="M3.2 14h17.6M9.5 8.8v11M15 8.8v11"/>"##
            }
            // Env/Config: golden horizontal sliders.
            FileIcon::Env => {
                r##"<g fill="none" stroke="#D97706" stroke-width="2"><line x1="3.5" y1="7" x2="20.5" y2="7"/><line x1="3.5" y1="12" x2="20.5" y2="12"/><line x1="3.5" y1="17" x2="20.5" y2="17"/></g><g stroke="none" fill="#F59E0B"><circle cx="8.5" cy="7" r="2.4"/><circle cx="15.5" cy="12" r="2.4"/><circle cx="10.5" cy="17" r="2.4"/></g>"##
            }
            // Lockfile: amber padlock.
            FileIcon::Lock => {
                r##"<path fill="none" stroke="#D97706" stroke-width="2.2" d="M8 10.5V7.5a4 4 0 0 1 8 0v3"/><rect stroke="none" fill="#F59E0B" x="5" y="10.5" width="14" height="10.5" rx="2.5"/><circle stroke="none" fill="#FFFFFF" cx="12" cy="15.2" r="1.5"/><rect stroke="none" fill="#FFFFFF" x="11.2" y="15.5" width="1.6" height="2.8" rx="0.6"/>"##
            }
            // PDF: crimson folded document with crisp white ribbon bar.
            FileIcon::Pdf => {
                r##"<path stroke="none" fill="#DC2626" d="M6 2.5h8.2L19.5 7.8V19.5a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2v-15a2 2 0 0 1 2-2Z"/><path stroke="none" fill="#FCA5A5" d="M14.2 2.5v5.3h5.3Z"/><rect stroke="none" fill="#FFFFFF" x="6.5" y="12.2" width="10.5" height="2.4" rx="1"/><rect stroke="none" fill="#FFFFFF" x="6.5" y="16.2" width="6.5" height="2.2" rx="1"/>"##
            }
            // Plain text / README / LICENSE: slate-blue lined document.
            FileIcon::Text => {
                r##"<path fill="none" stroke="#64748B" stroke-width="1.9" d="M14.5 2.5H6.5a2 2 0 0 0-2 2v15a2 2 0 0 0 2 2h11a2 2 0 0 0 2-2V7.5Z"/><path fill="none" stroke="#64748B" stroke-width="1.9" d="M14.5 2.5v5h5M8 12h8M8 15.8h5.5"/>"##
            }
            // Shell script: emerald terminal frame with >_ prompt.
            FileIcon::Shell => {
                r##"<rect stroke="none" fill="#10B981" x="2.2" y="3.8" width="19.6" height="16.4" rx="3"/><path fill="none" stroke="#FFFFFF" stroke-width="2.2" d="M6.4 9.2 10 12.2 6.4 15.2M12.2 15.2h5.4"/>"##
            }
            // Docker: iconic blue stacked containers & hull.
            FileIcon::Docker => {
                r##"<g stroke="none" fill="#2496ED"><rect x="6" y="7" width="3" height="2.6" rx="0.5"/><rect x="10" y="7" width="3" height="2.6" rx="0.5"/><rect x="10" y="3.6" width="3" height="2.6" rx="0.5"/><rect x="6" y="10.4" width="3" height="2.6" rx="0.5"/><rect x="10" y="10.4" width="3" height="2.6" rx="0.5"/><rect x="14" y="10.4" width="3" height="2.6" rx="0.5"/><path d="M2.5 14h16.2c.8-1.4 2.2-1.7 3.1-1.3-.3 1.4-1.1 2.3-2.1 2.8-.9 3.1-4.1 5-8.4 5-5.3 0-8.8-2.6-8.8-6.5Z"/></g>"##
            }
            // Git: vermilion rotated diamond with white branch fork.
            FileIcon::Git => {
                r##"<rect stroke="none" fill="#F05032" x="4.6" y="4.6" width="14.8" height="14.8" rx="2.5" transform="rotate(45 12 12)"/><path fill="none" stroke="#FFFFFF" stroke-width="1.8" d="M9.4 6.6 14.8 12M12 9.2V16"/><g stroke="none" fill="#FFFFFF"><circle cx="12" cy="9.2" r="1.5"/><circle cx="12" cy="16" r="1.5"/><circle cx="15" cy="12.2" r="1.5"/></g>"##
            }
            // Make/Build: burnt-orange build wrench/gear badge.
            FileIcon::Make => {
                r##"<path stroke="none" fill="#EA580C" d="M20.4 6.6a5.4 5.4 0 0 1-7.2 7.2l-6.4 6.4a2.2 2.2 0 1 1-3.1-3.1l6.4-6.4a5.4 5.4 0 0 1 7.2-7.2l-2.9 2.9 1.6 1.6 1.6 1.6 2.8-3Z"/>"##
            }
            // Node.js / package.json: emerald green hexagon with white inner cube mark.
            FileIcon::Node => {
                r##"<polygon stroke="none" fill="#339933" points="12,2 20.6,7 20.6,17 12,22 3.4,17 3.4,7"/><path fill="none" stroke="#FFFFFF" stroke-width="2" d="M8.8 15.2V8.8l6.4 6.4V8.8"/>"##
            }
            // Diff / Patch: green plus + red minus.
            FileIcon::Diff => {
                r##"<path fill="none" stroke="#16A34A" stroke-width="2.5" d="M8.5 5v7M5 8.5h7"/><path fill="none" stroke="#DC2626" stroke-width="2.5" d="M12 16.5h7"/>"##
            }
            // Nix: 6-arm blue snowflake.
            FileIcon::Nix => {
                r##"<g fill="none" stroke="#5277C3" stroke-width="2"><line x1="12" y1="3" x2="12" y2="21"/><line x1="4.2" y1="7.5" x2="19.8" y2="16.5"/><line x1="19.8" y1="7.5" x2="4.2" y2="16.5"/></g><circle stroke="none" fill="#7EBAE4" cx="12" cy="12" r="2.6"/>"##
            }
            // Terraform / HCL: iconic violet isometric blocks.
            FileIcon::Terraform => {
                r##"<g stroke="none"><polygon fill="#7B42BC" points="3.5,4 9.5,7.4 9.5,14.2 3.5,10.8"/><polygon fill="#7B42BC" points="10.5,8 16.5,11.4 16.5,18.2 10.5,14.8"/><polygon fill="#5C3299" points="17.5,11.4 21,9.4 21,16.2 17.5,18.2"/><polygon fill="#7B42BC" points="10.5,15.6 16.5,19 16.5,22 10.5,18.6"/></g>"##
            }
            // Image: violet frame with mountain peaks and golden sun.
            FileIcon::Image => {
                r##"<rect fill="#8B5CF6" fill-opacity="0.16" stroke="#8B5CF6" stroke-width="2" x="3" y="3.5" width="18" height="17" rx="2.5"/><circle stroke="none" fill="#F59E0B" cx="8.6" cy="8.8" r="2"/><path stroke="none" fill="#8B5CF6" d="M4.5 18.8 10 12.6l3.2 3.4 2.5-2.6 3.8 5.4Z"/>"##
            }
            // SVG: amber vector bezier curve with anchor nodes.
            FileIcon::Svg => {
                r##"<path fill="none" stroke="#F59E0B" stroke-width="2" d="M5 17.5C5 10.5 19 13.5 19 6.5"/><line fill="none" stroke="#F59E0B" stroke-width="1.6" x1="5" y1="6.5" x2="19" y2="6.5"/><g stroke="none" fill="#D97706"><rect x="3" y="15.5" width="4" height="4" rx="0.8"/><rect x="17" y="4.5" width="4" height="4" rx="0.8"/><circle cx="5" cy="6.5" r="2"/></g>"##
            }
            // Video: rose-pink rounded frame with solid play triangle.
            FileIcon::Video => {
                r##"<rect fill="#EC4899" fill-opacity="0.16" stroke="#EC4899" stroke-width="2" x="2.5" y="4.5" width="19" height="15" rx="3"/><polygon stroke="none" fill="#EC4899" points="10,8.5 16.5,12 10,15.5"/>"##
            }
            // Audio: coral beamed eighth note.
            FileIcon::Audio => {
                r##"<path fill="none" stroke="#F43F5E" stroke-width="2.1" d="M9.5 17.5V6.5l9-2V15.5"/><g stroke="none" fill="#F43F5E"><circle cx="7.2" cy="17.5" r="2.6"/><circle cx="16.2" cy="15.5" r="2.6"/></g>"##
            }
            // Archive: amber package box with lid and zipper bar.
            FileIcon::Archive => {
                r##"<rect stroke="none" fill="#D97706" x="2.5" y="3.5" width="19" height="5" rx="1.4"/><path stroke="none" fill="#F59E0B" d="M4.2 9.5h15.6v9.2a2 2 0 0 1-2 2H6.2a2 2 0 0 1-2-2V9.5Z"/><rect stroke="none" fill="#FFFFFF" x="9.5" y="12.5" width="5" height="2.4" rx="1"/>"##
            }
            // WebAssembly: indigo notched square with crisp white W.
            FileIcon::Wasm => {
                r##"<path stroke="none" fill="#654FF0" d="M3 3h6.2a2.8 2.8 0 0 0 5.6 0H21v18H3V3Z"/><path fill="none" stroke="#FFFFFF" stroke-width="2.1" d="M6.8 11.2 8.6 17.4 12 12.6 15.4 17.4 17.2 11.2"/>"##
            }
            // Font: indigo letter A emblem.
            FileIcon::Font => {
                r##"<path fill="none" stroke="#6366F1" stroke-width="2.4" d="M5.5 19.5 12 4.5l6.5 15M8 14.5h8"/>"##
            }
            // Certificate / Key: emerald key mark.
            FileIcon::Certificate => {
                r##"<circle fill="none" stroke="#10B981" stroke-width="2.2" cx="8.2" cy="12" r="4.2"/><path fill="none" stroke="#10B981" stroke-width="2.2" d="M12.4 12H21M17.5 12v3M20.5 12v2.4"/>"##
            }
        }
    }
}

/// Strips trailing `#L1-20` / `#anchor`, `?query`, or `:42` / `:10-20` line suffixes from a path.
fn strip_path_suffix(raw: &str) -> &str {
    let without_hash = raw.split('#').next().unwrap_or(raw);
    let without_query = without_hash.split('?').next().unwrap_or(without_hash);
    if let Some((head, tail)) = without_query.rsplit_once(':')
        && !head.is_empty()
        && !(head.len() == 1 && head.as_bytes()[0].is_ascii_alphabetic())
        && tail.bytes().all(|b| b.is_ascii_digit() || b == b'-')
        && tail.bytes().any(|b| b.is_ascii_digit())
    {
        return head.trim_end_matches(['/', '\\']);
    }
    without_query.trim_end_matches(['/', '\\'])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::icons::Icon;

    #[test]
    fn maps_languages_special_filenames_compound_extensions_and_line_suffixes() {
        let cases = [
            ("src/screens/activity.rs", Some(FileIcon::Rust)),
            ("crates/icebowd/src/store/tests.rs#L560-L630", Some(FileIcon::Rust)),
            ("Cargo.toml", Some(FileIcon::Rust)),
            ("Cargo.lock", Some(FileIcon::Lock)),
            ("package.json", Some(FileIcon::Node)),
            ("package-lock.json", Some(FileIcon::Lock)),
            ("pnpm-lock.yaml", Some(FileIcon::Lock)),
            ("src/app.tsx", Some(FileIcon::ReactTs)),
            ("src/widget.jsx", Some(FileIcon::ReactJs)),
            ("src/types.d.ts", Some(FileIcon::TypeScript)),
            ("tsconfig.base.json", Some(FileIcon::TypeScript)),
            ("scripts/build.mjs:42", Some(FileIcon::JavaScript)),
            ("train.py", Some(FileIcon::Python)),
            ("cmd/server/main.go", Some(FileIcon::Go)),
            ("go.mod", Some(FileIcon::Go)),
            ("AppDelegate.swift", Some(FileIcon::Swift)),
            ("MainActivity.kt", Some(FileIcon::Kotlin)),
            ("README.md", Some(FileIcon::Markdown)),
            ("README", Some(FileIcon::Text)),
            ("LICENSE", Some(FileIcon::Text)),
            ("theme.json", Some(FileIcon::Json)),
            ("rustfmt.toml", Some(FileIcon::Toml)),
            (".github/workflows/ci.yml", Some(FileIcon::Yaml)),
            ("Dockerfile.prod", Some(FileIcon::Docker)),
            ("docker-compose.yml", Some(FileIcon::Docker)),
            (".gitignore", Some(FileIcon::Git)),
            ("Makefile", Some(FileIcon::Make)),
            ("Justfile", Some(FileIcon::Make)),
            (".env.local", Some(FileIcon::Env)),
            ("schema.sql", Some(FileIcon::Sql)),
            ("state.sqlite", Some(FileIcon::Sql)),
            ("scripts/publish.sh", Some(FileIcon::Shell)),
            ("styles/app.scss", Some(FileIcon::Sass)),
            ("styles/app.css", Some(FileIcon::Css)),
            ("index.html", Some(FileIcon::Html)),
            ("assets/logo.svg", Some(FileIcon::Svg)),
            ("screenshots/home.png", Some(FileIcon::Image)),
            ("demo/clip.mp4", Some(FileIcon::Video)),
            ("sound/chime.wav", Some(FileIcon::Audio)),
            ("dist/bundle.tar.gz", Some(FileIcon::Archive)),
            ("report.pdf", Some(FileIcon::Pdf)),
            ("changes.patch", Some(FileIcon::Diff)),
            ("module.wasm", Some(FileIcon::Wasm)),
            ("flake.nix", Some(FileIcon::Nix)),
            ("infra/main.tf", Some(FileIcon::Terraform)),
            ("certs/server.pem", Some(FileIcon::Certificate)),
            ("unknown.xyz", None),
            ("no_extension", None),
            ("", None),
        ];
        for (path, expected) in cases {
            assert_eq!(FileIcon::from_path(path), expected, "unexpected FileIcon for {path:?}");
        }
        assert_eq!(Icon::of_file("activity.rs"), Icon::FileKind(FileIcon::Rust));
        assert_eq!(Icon::of_file("unknown.xyz"), Icon::File);
    }

    #[test]
    fn every_file_icon_parses_rasterizes_and_never_leaks_current_color() {
        for &kind in FileIcon::ALL {
            let body = kind.body();
            assert!(
                !body.contains("<mask") && !body.contains("<filter") && !body.contains("<text"),
                "{kind:?} must avoid unsupported SVG mask/filter/text elements"
            );
            assert!(
                !body.contains("currentColor") && !body.contains("currentcolor"),
                "{kind:?} should use explicit colors, not currentColor"
            );

            let wrap = |outer_stroke: &str| {
                format!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="{outer_stroke}" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">{body}</svg>"#
                )
            };
            let dark_outer = wrap("#000000");
            let light_outer = wrap("#FFFFFF");

            let drawing =
                nsh_core::svg::drawing(&dark_outer).unwrap_or_else(|err| panic!("{kind:?} failed SVG parse: {err}"));
            assert!(!drawing.ops.is_empty(), "{kind:?} produced empty drawing ops");

            let r_dark = nsh_core::svg::rasterize_scaled(dark_outer.as_bytes(), 1.0)
                .unwrap_or_else(|err| panic!("{kind:?} failed rasterization: {err}"));
            let r_light = nsh_core::svg::rasterize_scaled(light_outer.as_bytes(), 1.0)
                .unwrap_or_else(|err| panic!("{kind:?} failed rasterization: {err}"));

            assert_eq!((r_dark.width, r_dark.height), (24, 24), "{kind:?} must rasterize to 24x24");
            assert_eq!(
                r_dark.pixels, r_light.pixels,
                "{kind:?} leaked outer stroke color — every shape must set stroke explicitly"
            );
            let opaque_pixels = r_dark.pixels.as_chunks::<4>().0.iter().filter(|px| px[3] > 32).count();
            assert!(opaque_pixels >= 20, "{kind:?} drew too few visible pixels ({opaque_pixels})");
        }
    }
}
