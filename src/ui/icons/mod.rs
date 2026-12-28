mod character;
mod files;
mod providers;
mod tools;

use nsh_core::prelude::*;

use self::files::FileIcon;
pub use self::providers::ProviderLogo;
pub use self::tools::{ToolIcon, is_shell_command, looks_like_shell_prompt_title};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Terminal,
    TerminalFailed,
    Tool(ToolIcon),
    Stop,
    Folder,
    Branch,
    File,
    FileKind(FileIcon),
    Changes,
    Check,
    Settle,
    ChevronDown,
    ChevronUp,
    ChevronHigh,
    ChevronLow,
    SideBySide,
    Stacked,
    FloatPane,
    Send,
    Talk,
    Chat,
    Arc,
    Plus,
    Compose,
    Search,
    SearchFailed,
    Close,
    ChevronRight,
    ChevronLeft,
    ArrowLeft,
    ArrowRight,
    ArrowUpDown,
    Back,
    External,
    Phone,
    Sidebar,
    BottomBar,
    Scan,
    Settings,
    Refresh,
    UpdateCheck,
    Update,
    Computer,
    Screen,
    Canvas,
    Sliders,
    Filter,
    Contrast,
    Sun,
    Moon,
    Agent,
    Claude,
    OpenAi,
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
    About,
    Shield,
    ShieldBlocked,
    Attach,
    Photo,
    Video,
    At,
    Quote,
    Expand,
    Shrink,
    StageExpand,
    StageDock,
    FitScreen,
    Fork,
    Rewind,
    Edit,
    Copy,
    Clipboard,
    ClipboardPaste,
    Download,
    Run,
    Home,
    Plan,
    Minus,
    Merged,
    Tray,
    PullRequest,
    Issue,
    Conflict,
    Comment,
    Eye,
    EyeOff,
    Glance,
    Scroll,
    Keyboard,
    Remote,
    Lock,
    Onward,
    Ticket,
    Star,
    StarFilled,
    Gauge,
    WrapText,
    Bell,
    BellOff,
    Pin,
    Command,
    KeyEscape,
    KeyTab,
    KeyControl,
    KeyOption,
    KeyShift,
    Plugin,
    Archive,
    Trash,
    Globe,
    Crosshair,
    Share,
    Lightbulb,
    Plug,
    MessageForward,
    Rex,
    RexNew,
    Cloud,
    Server,
    Laptop,
    MacMini,
    MacStudio,
    WifiOff,
    More,
    Move,
    Mail,
    Calendar,
    Inbox,
    Board,
    People,
    Bolt,
    Chart,
    Code,
    Sparkles,
}

nsh_core::static_reactive!(Icon: Icon);

impl Icon {
    /// Maps a file path or filename to a colorful file-type icon, falling back to [`Icon::File`].
    pub fn of_file(path: &str) -> Icon {
        FileIcon::from_path(path).map_or(Icon::File, Icon::FileKind)
    }

    /// Maps an input plugin's decoupled icon hint to a native Icebow vector glyph.
    pub(crate) fn of_input_plugin(kind: crate::keybindings::InputPluginIcon) -> Icon {
        match kind {
            crate::keybindings::InputPluginIcon::Remote => Icon::Remote,
        }
    }

    /// Maps a curated plugin `dock` icon name to a native Icebow vector glyph.
    pub fn of_dock(kind: icebow_proto::PluginDockIcon) -> Icon {
        use icebow_proto::PluginDockIcon as D;
        match kind {
            D::Mail => Icon::Mail,
            D::Calendar => Icon::Calendar,
            D::Inbox => Icon::Inbox,
            D::Board => Icon::Board,
            D::Chat => Icon::Chat,
            D::Globe => Icon::Globe,
            D::Doc => Icon::File,
            D::People => Icon::People,
            D::Bell => Icon::Bell,
            D::Bolt => Icon::Bolt,
            D::Chart => Icon::Chart,
            D::Code => Icon::Code,
            D::Folder => Icon::Folder,
            D::Terminal => Icon::Terminal,
            D::Sparkles => Icon::Sparkles,
            D::Plug => Icon::Plug,
        }
    }

    /// Maps a curated plugin `dock` icon name to its native iOS SF Symbol.
    pub fn dock_symbol(kind: icebow_proto::PluginDockIcon) -> &'static str {
        use icebow_proto::PluginDockIcon as D;
        match kind {
            D::Mail => "envelope",
            D::Calendar => "calendar",
            D::Inbox => "tray",
            D::Board => "rectangle.3.group",
            D::Chat => "bubble.left",
            D::Globe => "globe",
            D::Doc => "doc.text",
            D::People => "person.2",
            D::Bell => "bell",
            D::Bolt => "bolt",
            D::Chart => "chart.bar",
            D::Code => "chevron.left.forwardslash.chevron.right",
            D::Folder => "folder",
            D::Terminal => "terminal",
            D::Sparkles => "sparkles",
            D::Plug => "powerplug",
        }
    }

    pub fn of_agent(called: &str) -> Icon {
        match ToolIcon::from_agent_name(called) {
            Some(ToolIcon::Claude) => Icon::Claude,
            Some(ToolIcon::Codex) => Icon::OpenAi,
            Some(ToolIcon::Antigravity) => Icon::Antigravity,
            Some(ToolIcon::OpenCode) => Icon::OpenCode,
            Some(ToolIcon::Gemini) => Icon::Gemini,
            Some(ToolIcon::Grok) => Icon::Grok,
            Some(ToolIcon::Copilot) => Icon::Copilot,
            Some(ToolIcon::Omp) => Icon::Omp,
            Some(ToolIcon::Pi) => Icon::Pi,
            Some(ToolIcon::FactoryDroid) => Icon::FactoryDroid,
            Some(ToolIcon::Amp) => Icon::Amp,
            Some(ToolIcon::Trae) => Icon::Trae,
            _ => Icon::Agent,
        }
    }

    fn tool_header_body(tool: ToolIcon) -> &'static str {
        if let Some(body) = tool.custom_header_body() {
            return body;
        }
        match tool {
            ToolIcon::Claude => Icon::Claude.body(),
            ToolIcon::Codex => Icon::OpenAi.body(),
            ToolIcon::Antigravity => Icon::Antigravity.body(),
            ToolIcon::OpenCode => Icon::OpenCode.body(),
            ToolIcon::Gemini => Icon::Gemini.body(),
            ToolIcon::Grok => Icon::Grok.body(),
            ToolIcon::Copilot => Icon::Copilot.body(),
            ToolIcon::Pi => Icon::Pi.body(),
            ToolIcon::FactoryDroid => Icon::FactoryDroid.body(),
            ToolIcon::Amp => Icon::Amp.body(),
            ToolIcon::Trae => Icon::Trae.body(),
            ToolIcon::Omp => Icon::Omp.body(),
            ToolIcon::Git => Icon::Branch.body(),
            ToolIcon::GitHub => Icon::PullRequest.body(),
            ToolIcon::Monitor => Icon::Gauge.body(),
            _ => Icon::Terminal.body(),
        }
    }

    fn body(self) -> &'static str {
        match self {
            Icon::Terminal => r#"<polyline points="4 17 10 11 4 5"/><line x1="12" x2="20" y1="19" y2="19"/>"#,
            Icon::TerminalFailed => {
                r#"<polyline points="4 17 10 11 4 5"/><path d="m14 13 6 6"/><path d="m20 13-6 6"/>"#
            }
            Icon::Tool(tool) => Self::tool_header_body(tool),
            Icon::Stop => r#"<rect width="14" height="14" x="5" y="5" rx="2"/>"#,
            Icon::Folder => {
                r#"<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/>"#
            }
            Icon::Branch => {
                r#"<line x1="6" x2="6" y1="3" y2="15"/><circle cx="18" cy="6" r="3"/><circle cx="6" cy="18" r="3"/><path d="M18 9a9 9 0 0 1-9 9"/>"#
            }
            Icon::File => {
                r#"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/>"#
            }
            Icon::FileKind(kind) => kind.body(),
            Icon::Changes => r#"<path d="M12 3v14"/><path d="M5 10h14"/><path d="M5 21h14"/>"#,
            Icon::Check => r#"<path d="M20 6 9 17l-5-5"/>"#,
            Icon::Settle => r#"<path d="M18 6 7 17l-5-5"/><path d="m22 10-7.5 7.5L13 16"/>"#,
            Icon::ChevronDown => r#"<path d="m6 9 6 6 6-6"/>"#,
            Icon::ChevronUp => r#"<path d="m18 15-6-6-6 6"/>"#,
            Icon::ChevronHigh => r#"<path d="m7 6 5 5 5-5"/>"#,
            Icon::ChevronLow => r#"<path d="m7 13 5 5 5-5"/>"#,
            Icon::SideBySide => r#"<rect width="18" height="16" x="3" y="4" rx="2"/><path d="M12 4v16"/>"#,
            Icon::Stacked => r#"<rect width="18" height="16" x="3" y="4" rx="2"/><path d="M3 12h18"/>"#,
            Icon::FloatPane => {
                r#"<rect width="13" height="13" x="8" y="8" rx="2" ry="2"/><path d="M5 16c-1.1 0-2-.9-2-2V5c0-1.1.9-2 2-2h9c1.1 0 2 .9 2 2"/>"#
            }
            Icon::Send => r#"<path d="m5 12 7-7 7 7"/><path d="M12 19V5"/>"#,
            Icon::Talk => {
                r#"<path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" x2="12" y1="19" y2="22"/>"#
            }
            Icon::Arc => r#"<path d="M21 12a9 9 0 1 1-6.219-8.56"/>"#,
            Icon::Chat => r#"<path d="M7.9 20A9 9 0 1 0 4 16.1L2 22Z"/>"#,
            Icon::Plus => r#"<path d="M5 12h14"/><path d="M12 5v14"/>"#,
            Icon::Compose => {
                r#"<path d="M12 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7"/><path d="M18.375 2.625a1 1 0 0 1 3 3l-9.013 9.014a2 2 0 0 1-.853.505l-2.873.84a.5.5 0 0 1-.62-.62l.84-2.873a2 2 0 0 1 .506-.852z"/>"#
            }
            Icon::Search => r#"<circle cx="11" cy="11" r="7"/><path d="m21 21-4.35-4.35"/>"#,
            Icon::SearchFailed => {
                r#"<circle cx="11" cy="11" r="7"/><path d="m21 21-4.35-4.35"/><path d="m13.5 8.5-5 5"/><path d="m8.5 8.5 5 5"/>"#
            }
            Icon::Close => r#"<path d="M18 6 6 18"/><path d="m6 6 12 12"/>"#,
            Icon::ChevronRight => r#"<path d="m9 18 6-6-6-6"/>"#,
            Icon::ChevronLeft => r#"<path d="m15 18-6-6 6-6"/>"#,
            Icon::ArrowLeft => r#"<path d="m12 19-7-7 7-7"/><path d="M19 12H5"/>"#,
            Icon::ArrowRight => r#"<path d="M5 12h14"/><path d="m12 5 7 7-7 7"/>"#,
            Icon::ArrowUpDown => {
                r#"<path d="m21 16-4 4-4-4"/><path d="M17 20V4"/><path d="m3 8 4-4 4 4"/><path d="M7 4v16"/>"#
            }
            Icon::Back => r#"<path d="m12 19-7-7 7-7"/><path d="M19 12H5"/>"#,
            Icon::Home => {
                r#"<path d="M15 21v-8a1 1 0 0 0-1-1h-4a1 1 0 0 0-1 1v8"/><path d="M3 10a2 2 0 0 1 .709-1.528l7-5.999a2 2 0 0 1 2.582 0l7 5.999A2 2 0 0 1 21 10v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>"#
            }
            Icon::Phone => r#"<rect width="14" height="20" x="5" y="2" rx="2" ry="2"/><path d="M12 18h.01"/>"#,
            Icon::Scan => {
                r#"<path d="M3 7V5a2 2 0 0 1 2-2h2"/><path d="M17 3h2a2 2 0 0 1 2 2v2"/><path d="M21 17v2a2 2 0 0 1-2 2h-2"/><path d="M7 21H5a2 2 0 0 1-2-2v-2"/><path d="M7 12h10"/>"#
            }
            Icon::External => {
                r#"<path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/>"#
            }
            Icon::BottomBar => r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M3 15h18"/>"#,
            Icon::Sidebar => r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18"/>"#,
            Icon::Settings => {
                r#"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/>"#
            }
            Icon::Refresh => {
                r#"<path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16"/><path d="M8 16H3v5"/>"#
            }
            Icon::UpdateCheck => {
                r#"<path d="M12 2a10 10 0 0 1 7.38 16.75"/><path d="m16 12-4-4-4 4"/><path d="M12 16V8"/><path d="M2.5 8.875a10 10 0 0 0-.5 3"/><path d="M2.83 16a10 10 0 0 0 2.43 3.4"/><path d="M4.636 5.235a10 10 0 0 1 .891-.857"/><path d="M8.644 21.42a10 10 0 0 0 7.631-.38"/>"#
            }
            Icon::Update => r#"<circle cx="12" cy="12" r="10"/><path d="m16 12-4-4-4 4"/><path d="M12 16V8"/>"#,
            Icon::Computer => {
                r#"<rect width="20" height="14" x="2" y="3" rx="2"/><line x1="8" x2="16" y1="21" y2="21"/><line x1="12" x2="12" y1="17" y2="21"/>"#
            }
            Icon::Screen => {
                r#"<path d="M13 3H4a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-3"/><path d="M8 21h8"/><path d="M12 17v4"/><path d="m17 8 5-5"/><path d="M17 3h5v5"/>"#
            }
            Icon::Canvas => {
                r#"<rect width="20" height="16" x="2" y="4" rx="2"/><path d="M10 4v4"/><path d="M2 8h20"/><path d="M6 4v4"/>"#
            }
            Icon::Sliders => {
                r#"<line x1="21" x2="14" y1="4" y2="4"/><line x1="10" x2="3" y1="4" y2="4"/><line x1="21" x2="12" y1="12" y2="12"/><line x1="8" x2="3" y1="12" y2="12"/><line x1="21" x2="16" y1="20" y2="20"/><line x1="12" x2="3" y1="20" y2="20"/><line x1="14" x2="14" y1="2" y2="6"/><line x1="8" x2="8" y1="10" y2="14"/><line x1="16" x2="16" y1="18" y2="22"/>"#
            }
            Icon::Filter => r#"<path d="M3 6h18"/><path d="M7 12h10"/><path d="M10 18h4"/>"#,
            Icon::Contrast => r#"<circle cx="12" cy="12" r="10"/><path d="M12 18a6 6 0 0 0 0-12v12z"/>"#,
            Icon::Sun => {
                r#"<circle cx="12" cy="12" r="4"/><path d="M12 2v2"/><path d="M12 20v2"/><path d="m4.93 4.93 1.41 1.41"/><path d="m17.66 17.66 1.41 1.41"/><path d="M2 12h2"/><path d="M20 12h2"/><path d="m6.34 17.66-1.41 1.41"/><path d="m19.07 4.93-1.41 1.41"/>"#
            }
            Icon::Moon => r#"<path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"/>"#,
            Icon::Agent => {
                r#"<path d="M12 8V4H8"/><rect width="16" height="12" x="4" y="8" rx="2"/><path d="M2 14h2"/><path d="M20 14h2"/><path d="M15 13v2"/><path d="M9 13v2"/>"#
            }
            Icon::Claude => {
                r##"<path stroke="none" fill="#D97757" d="m4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z"/>"##
            }
            Icon::OpenAi => {
                r#"<path stroke="none" fill="currentColor" fill-rule="evenodd" d="M9.205 8.658v-2.26c0-.19.072-.333.238-.428l4.543-2.616c.619-.357 1.356-.523 2.117-.523 2.854 0 4.662 2.212 4.662 4.566 0 .167 0 .357-.024.547l-4.71-2.759a.797.797 0 00-.856 0l-5.97 3.473zm10.609 8.8V12.06c0-.333-.143-.57-.429-.737l-5.97-3.473 1.95-1.118a.433.433 0 01.476 0l4.543 2.617c1.309.76 2.189 2.378 2.189 3.948 0 1.808-1.07 3.473-2.76 4.163zM7.802 12.703l-1.95-1.142c-.167-.095-.239-.238-.239-.428V5.899c0-2.545 1.95-4.472 4.591-4.472 1 0 1.927.333 2.712.928L8.23 5.067c-.285.166-.428.404-.428.737v6.898zM12 15.128l-2.795-1.57v-3.33L12 8.658l2.795 1.57v3.33L12 15.128zm1.796 7.23c-1 0-1.927-.332-2.712-.927l4.686-2.712c.285-.166.428-.404.428-.737v-6.898l1.974 1.142c.167.095.238.238.238.428v5.233c0 2.545-1.974 4.472-4.614 4.472zm-5.637-5.303l-4.544-2.617c-1.308-.761-2.188-2.378-2.188-3.948A4.482 4.482 0 014.21 6.327v5.423c0 .333.143.571.428.738l5.947 3.449-1.95 1.118a.432.432 0 01-.476 0zm-.262 3.9c-2.688 0-4.662-2.021-4.662-4.519 0-.19.024-.38.047-.57l4.686 2.71c.286.167.571.167.856 0l5.97-3.448v2.26c0 .19-.07.333-.237.428l-4.543 2.616c-.619.357-1.356.523-2.117.523zm5.899 2.83a5.947 5.947 0 005.827-4.756C22.287 18.339 24 15.84 24 13.296c0-1.665-.713-3.282-1.998-4.448.119-.5.19-.999.19-1.498 0-3.401-2.759-5.947-5.946-5.947-.642 0-1.26.095-1.88.31A5.962 5.962 0 0010.205 0a5.947 5.947 0 00-5.827 4.757C1.713 5.447 0 7.945 0 10.49c0 1.666.713 3.283 1.998 4.448-.119.5-.19 1-.19 1.499 0 3.401 2.759 5.946 5.946 5.946.642 0 1.26-.095 1.88-.309a5.96 5.96 0 004.162 1.713z"/>"#
            }
            Icon::Antigravity => {
                r##"<defs><radialGradient id="ag-g" gradientUnits="userSpaceOnUse" cx="3.5" cy="9.5" r="11.5"><stop offset="0" stop-color="#00B95C"/><stop offset="0.55" stop-color="#00B95C" stop-opacity="0.85"/><stop offset="1" stop-color="#00B95C" stop-opacity="0"/></radialGradient><radialGradient id="ag-r" gradientUnits="userSpaceOnUse" cx="20.5" cy="6.5" r="11"><stop offset="0" stop-color="#FC413D"/><stop offset="0.55" stop-color="#FC413D" stop-opacity="0.88"/><stop offset="1" stop-color="#FC413D" stop-opacity="0"/></radialGradient><radialGradient id="ag-y" gradientUnits="userSpaceOnUse" cx="11.2" cy="1.2" r="8.5"><stop offset="0" stop-color="#FFE432"/><stop offset="0.45" stop-color="#FBBC04" stop-opacity="0.92"/><stop offset="1" stop-color="#FBBC04" stop-opacity="0"/></radialGradient></defs><path stroke="none" fill="#3186FF" d="M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z"/><path stroke="none" fill="url(#ag-g)" d="M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z"/><path stroke="none" fill="url(#ag-r)" d="M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z"/><path stroke="none" fill="url(#ag-y)" d="M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z"/>"##
            }
            Icon::OpenCode => {
                r#"<path stroke="none" fill="currentColor" fill-opacity="0.45" d="M8 12h8v6H8z"/><path stroke="none" fill="currentColor" fill-rule="evenodd" d="M4 2h16v20H4zM8 6v12h8V6z"/>"#
            }
            Icon::Gemini => {
                r##"<path stroke="none" fill="#4796E3" d="M11.04 19.32Q12 21.51 12 24q0-2.49.93-4.68.96-2.19 2.58-3.81t3.81-2.55Q21.51 12 24 12q-2.49 0-4.68-.93a12.3 12.3 0 0 1-3.81-2.58 12.3 12.3 0 0 1-2.58-3.81Q12 2.49 12 0q0 2.49-.96 4.68-.93 2.19-2.55 3.81a12.3 12.3 0 0 1-3.81 2.58Q2.49 12 0 12q2.49 0 4.68.96 2.19.93 3.81 2.55t2.55 3.81"/>"##
            }
            Icon::Copilot => {
                r#"<path stroke="none" fill="currentColor" d="M23.922 16.997C23.061 18.492 18.063 22.02 12 22.02 5.937 22.02.939 18.492.078 16.997A.641.641 0 0 1 0 16.741v-2.869a.883.883 0 0 1 .053-.22c.372-.935 1.347-2.292 2.605-2.656.167-.429.414-1.055.644-1.517a10.098 10.098 0 0 1-.052-1.086c0-1.331.282-2.499 1.132-3.368.397-.406.89-.717 1.474-.952C7.255 2.937 9.248 1.98 11.978 1.98c2.731 0 4.767.957 6.166 2.093.584.235 1.077.546 1.474.952.85.869 1.132 2.037 1.132 3.368 0 .368-.014.733-.052 1.086.23.462.477 1.088.644 1.517 1.258.364 2.233 1.721 2.605 2.656a.841.841 0 0 1 .053.22v2.869a.641.641 0 0 1-.078.256Zm-11.75-5.992h-.344a4.359 4.359 0 0 1-.355.508c-.77.947-1.918 1.492-3.508 1.492-1.725 0-2.989-.359-3.782-1.259a2.137 2.137 0 0 1-.085-.104L4 11.746v6.585c1.435.779 4.514 2.179 8 2.179 3.486 0 6.565-1.4 8-2.179v-6.585l-.098-.104s-.033.045-.085.104c-.793.9-2.057 1.259-3.782 1.259-1.59 0-2.738-.545-3.508-1.492a4.359 4.359 0 0 1-.355-.508Zm2.328 3.25c.549 0 1 .451 1 1v2c0 .549-.451 1-1 1-.549 0-1-.451-1-1v-2c0-.549.451-1 1-1Zm-5 0c.549 0 1 .451 1 1v2c0 .549-.451 1-1 1-.549 0-1-.451-1-1v-2c0-.549.451-1 1-1Zm3.313-6.185c.136 1.057.403 1.913.878 2.497.442.544 1.134.938 2.344.938 1.573 0 2.292-.337 2.657-.751.384-.435.558-1.15.558-2.361 0-1.14-.243-1.847-.705-2.319-.477-.488-1.319-.862-2.824-1.025-1.487-.161-2.192.138-2.533.529-.269.307-.437.808-.438 1.578v.021c0 .265.021.562.063.893Zm-1.626 0c.042-.331.063-.628.063-.894v-.02c-.001-.77-.169-1.271-.438-1.578-.341-.391-1.046-.69-2.533-.529-1.505.163-2.347.537-2.824 1.025-.462.472-.705 1.179-.705 2.319 0 1.211.175 1.926.558 2.361.365.414 1.084.751 2.657.751 1.21 0 1.902-.394 2.344-.938.475-.584.742-1.44.878-2.497Z"/>"#
            }
            Icon::Grok => {
                r#"<g transform="scale(1.5)"><path stroke="none" fill="currentColor" d="M.58392448 14.9254204 .8326 14.66295C2.004465 13.42985 3.1678 12.2082 2.45814 10.48105 1.50813 8.1701 2.061355 5.4619 3.820575 3.70057 5.6495 1.8709 8.3431 1.40957 10.59295 2.336505 11.0907 2.52161 11.5245 2.785025 11.86295 3.02993L9.98425 3.89849C8.235 3.163775 6.23115 3.66355 5.0081 4.88809 3.354105 6.5426 3.019895 9.4117 4.95835 11.2656L-.335 15.99995C-.066496 15.62975 .2538896 15.275934 .58392448 14.9254204ZM14.0391 2.288155 16.33165 0 16.20795.172288C14.4658 2.574355 13.6153 3.749045 14.29795 6.6879 14.76445 8.68415 14.261 10.90255 12.63545 12.53005 10.5861 14.58325 7.3066 15.0403 4.6059 13.19215L6.48885 12.3193C8.2125 12.99705 10.0983 12.69945 11.4536 11.34255 12.80895 9.9856 13.1133 8.00925 12.4321 6.3647 12.30265 6.05285 11.9144 5.97455 11.64275 6.1753L6.102 10.27035Z"/></g>"#
            }
            Icon::Pi => {
                r#"<path stroke-width="2.25" d="M4 7h16"/><path stroke-width="2.25" d="M9 7v11"/><path stroke-width="2.25" d="M15 7v8a3 3 0 0 0 3 3"/>"#
            }
            Icon::FactoryDroid => {
                r#"<g transform="scale(0.0266667)"><path stroke="none" fill="currentColor" d="M622.037 192.524a10.58 10.58 0 0 1-4.056-2.001 10.573 10.573 0 0 1-3.98-7.89 10.595 10.595 0 0 1 .804-4.452c20.214-49.194 29.134-88.555 14.74-105.033-38.123-43.716-191.004 43.219-239.75 72.663a10.596 10.596 0 0 1-10.841.041 10.576 10.576 0 0 1-4.396-5.07c-20.491-49.089-42.031-83.233-63.865-84.714-57.871-3.96-104.516 165.624-118.17 220.895a10.574 10.574 0 0 1-1.993 4.057 10.572 10.572 0 0 1-7.884 3.977 10.586 10.586 0 0 1-4.447-.802c-49.194-20.215-88.572-29.134-105.033-14.74-43.717 38.123 43.202 191.005 72.644 239.75a10.553 10.553 0 0 1 1.454 4.279 10.573 10.573 0 0 1-6.481 10.958c-49.072 20.491-83.216 42.031-84.715 63.864-3.944 57.871 165.624 104.516 220.913 118.171a10.566 10.566 0 0 1 5.658 3.601 10.57 10.57 0 0 1 2.355 6.281 10.58 10.58 0 0 1-.799 4.442c-20.214 49.194-29.134 88.572-14.739 105.033 38.121 43.717 191.021-43.202 239.767-72.644a10.566 10.566 0 0 1 15.238 5.027c20.489 49.072 42.013 83.216 63.862 84.715 57.871 3.944 104.516-165.624 118.153-220.913a10.603 10.603 0 0 1 9.895-8.021 10.566 10.566 0 0 1 4.449.808c49.193 20.214 88.553 29.116 105.032 14.738 43.718-38.121-43.219-191.022-72.663-239.767a10.602 10.602 0 0 1 1.326-12.655 10.604 10.604 0 0 1 3.703-2.582c49.089-20.49 83.233-42.031 84.714-63.863 3.96-57.871-165.624-104.516-220.895-118.153Zm-66.394-55.478c11.123 19.938-46.196 152.797-88.83 245.724a8.36 8.36 0 0 1-8.239 4.855 8.374 8.374 0 0 1-7.412-6.043c-17.219-60.42-36.899-131.411-57.957-191.675a10.557 10.557 0 0 1 4.924-12.759c52.586-28.721 142.568-66.86 157.514-40.102ZM303.635 153.49c21.953 6.233 75.365 140.709 110.92 236.564a8.364 8.364 0 0 1-2.394 9.249 8.364 8.364 0 0 1-9.504.978c-54.943-30.493-119.013-66.824-176.522-94.546a10.565 10.565 0 0 1-5.528-12.501c16.926-57.44 53.532-148.095 83.028-139.744ZM137.064 343.322c19.921-11.123 152.795 46.197 245.707 88.83a8.369 8.369 0 0 1-1.189 15.652c-60.401 17.219-131.411 36.899-191.675 57.957a10.552 10.552 0 0 1-12.742-4.925c-28.668-52.584-66.876-142.568-40.101-157.514Zm16.443 252.009c6.217-21.953 140.709-75.365 236.564-110.921a8.368 8.368 0 0 1 10.227 11.898c-30.511 54.945-66.842 119.014-94.563 176.507a10.548 10.548 0 0 1-5.229 5.075 10.544 10.544 0 0 1-7.271.468c-57.441-16.822-148.095-53.531-139.728-83.027ZM343.34 761.902c-11.14-19.922 46.197-152.796 88.829-245.707a8.383 8.383 0 0 1 5.713-4.66 8.38 8.38 0 0 1 7.182 1.664 8.371 8.371 0 0 1 2.758 4.184c17.217 60.403 36.898 131.412 57.957 191.675a10.558 10.558 0 0 1-4.942 12.743c-52.568 28.668-142.568 66.875-157.445 40.101h-.052Zm252.009-16.443c-21.971-6.216-75.383-140.709-110.939-236.564a8.37 8.37 0 0 1 11.916-10.228c54.926 30.494 119.014 66.842 176.506 94.563a10.538 10.538 0 0 1 5.527 12.502c-16.909 57.526-53.515 148.094-83.01 139.727Zm166.57-189.834c-19.938 11.141-152.796-46.197-245.724-88.83a8.367 8.367 0 0 1-2.993-12.892 8.378 8.378 0 0 1 4.182-2.759c60.419-17.218 131.41-36.899 191.675-57.958a10.577 10.577 0 0 1 12.758 4.943c28.652 52.568 66.86 142.569 40.102 157.496Zm-16.444-252.009c-6.232 21.971-140.709 75.383-236.562 110.94a8.371 8.371 0 0 1-10.229-11.917c30.495-54.926 66.825-119.012 94.547-176.505a10.555 10.555 0 0 1 12.5-5.528c57.441 16.909 148.096 53.516 139.744 83.01Z"/></g>"#
            }
            Icon::Amp => {
                r#"<g transform="scale(0.857143)"><path stroke="none" fill="currentColor" d="M13.9197 13.61L17.3816 26.566L14.242 27.4049L11.2645 16.2643L0.119926 13.2906L0.957817 10.15L13.9197 13.61Z"/><path stroke="none" fill="currentColor" d="M13.7391 16.0892L4.88169 24.9056L2.58872 22.6019L11.4461 13.7865L13.7391 16.0892Z"/><path stroke="none" fill="currentColor" d="M18.9386 8.58315L22.4005 21.5392L19.2609 22.3781L16.2833 11.2374L5.13879 8.26381L5.97668 5.12318L18.9386 8.58315Z"/><path stroke="none" fill="currentColor" d="M23.9803 3.55632L27.4422 16.5124L24.3025 17.3512L21.325 6.21062L10.1805 3.23698L11.0183 0.0963593L23.9803 3.55632Z"/></g>"#
            }
            Icon::Trae => {
                r##"<path stroke="none" fill="#32F08C" d="M24 20.541H3.428v-3.426H0V3.4h24V20.54zM3.428 17.115h17.144V6.827H3.428v10.288zm8.573-5.196l-2.425 2.424-2.424-2.424 2.424-2.424 2.425 2.424zm6.857-.001l-2.424 2.423-2.425-2.423 2.425-2.425 2.424 2.425z"/>"##
            }
            Icon::Omp => {
                r##"<defs><linearGradient id="omp-g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#f84fcc"/><stop offset=".5" stop-color="#9362f4"/><stop offset="1" stop-color="#00dbe4"/></linearGradient></defs><g transform="translate(-2.444 -3.556) scale(0.444444)"><path stroke="none" fill="url(#omp-g)" d="M10 14h45v9h-9v33h-9V23h-9v22h-9V23h-9z"/></g>"##
            }
            Icon::About => r#"<circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/>"#,
            Icon::Shield => {
                r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="m9 12 2 2 4-4"/>"#
            }
            Icon::ShieldBlocked => {
                r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="m14.5 9.5-5 5"/><path d="m9.5 9.5 5 5"/>"#
            }
            Icon::Attach => {
                r#"<path d="m21.44 11.05-9.19 9.19a6 6 0 0 1-8.49-8.49l8.57-8.57A4 4 0 1 1 18 8.84l-8.59 8.57a2 2 0 0 1-2.83-2.83l8.49-8.48"/>"#
            }
            Icon::Photo => {
                r#"<rect width="18" height="18" x="3" y="3" rx="2" ry="2"/><circle cx="9" cy="9" r="2"/><path d="m21 15-3.086-3.086a2 2 0 0 0-2.828 0L6 21"/>"#
            }
            Icon::Video => {
                r#"<path d="m16 13 5.223 3.482a.5.5 0 0 0 .777-.416V7.87a.5.5 0 0 0-.752-.432L16 10.5"/><rect width="14" height="12" x="2" y="6" rx="2"/>"#
            }
            Icon::Expand => r#"<path d="M15 3h6v6"/><path d="M9 21H3v-6"/><path d="m21 3-7 7"/><path d="m3 21 7-7"/>"#,
            Icon::Shrink => {
                r#"<path d="M4 14h6v6"/><path d="M20 10h-6V4"/><path d="m14 10 7-7"/><path d="m3 21 7-7"/>"#
            }
            Icon::StageExpand => {
                r#"<rect width="18" height="16" x="3" y="4" rx="2"/><path d="M9 4v16"/><path d="m16 9-3 3 3 3"/>"#
            }
            Icon::StageDock => {
                r#"<rect width="18" height="16" x="3" y="4" rx="2"/><path d="M9 4v16"/><path d="m13 9 3 3-3 3"/>"#
            }
            Icon::FitScreen => {
                r#"<path d="M8 3H5a2 2 0 0 0-2 2v3"/><path d="M21 8V5a2 2 0 0 0-2-2h-3"/><path d="M3 16v3a2 2 0 0 0 2 2h3"/><path d="M16 21h3a2 2 0 0 0 2-2v-3"/>"#
            }
            Icon::At => r#"<circle cx="12" cy="12" r="4"/><path d="M16 8v5a3 3 0 0 0 6 0v-1a10 10 0 1 0-4 8"/>"#,
            Icon::Quote => {
                r#"<path d="M16 3a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2 1 1 0 0 1 1 1v1a2 2 0 0 1-2 2 1 1 0 0 0-1 1v2a1 1 0 0 0 1 1 6 6 0 0 0 6-6V5a2 2 0 0 0-2-2z"/><path d="M5 3a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2 1 1 0 0 1 1 1v1a2 2 0 0 1-2 2 1 1 0 0 0-1 1v2a1 1 0 0 0 1 1 6 6 0 0 0 6-6V5a2 2 0 0 0-2-2z"/>"#
            }
            Icon::Fork => {
                r#"<circle cx="12" cy="18" r="3"/><circle cx="6" cy="6" r="3"/><circle cx="18" cy="6" r="3"/><path d="M18 9v2c0 .6-.4 1-1 1H7c-.6 0-1-.4-1-1V9"/><path d="M12 12v3"/>"#
            }
            Icon::Rewind => r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/>"#,
            Icon::Edit => {
                r#"<path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z"/><path d="m15 5 4 4"/>"#
            }
            Icon::Copy => {
                r#"<rect width="14" height="14" x="8" y="8" rx="2" ry="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/>"#
            }
            Icon::Download => {
                r#"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" x2="12" y1="15" y2="3"/>"#
            }
            Icon::Plan => {
                r#"<rect width="8" height="4" x="8" y="2" rx="1" ry="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/><path d="M12 11h4"/><path d="M12 16h4"/><path d="M8 11h.01"/><path d="M8 16h.01"/>"#
            }
            Icon::Clipboard => {
                r#"<rect width="8" height="4" x="8" y="2" rx="1" ry="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/>"#
            }
            Icon::ClipboardPaste => {
                r#"<path d="M15 2H9a1 1 0 0 0-1 1v2c0 .6.4 1 1 1h6c.6 0 1-.4 1-1V3c0-.6-.4-1-1-1Z"/><path d="M8 4H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2M16 4h2a2 2 0 0 1 2 2v2M11 14h10"/><path d="m17 10 4 4-4 4"/>"#
            }
            Icon::Run => {
                r#"<path d="M5 5a2 2 0 0 1 3.008-1.728l11.997 6.998a2 2 0 0 1 .003 3.458l-12 7A2 2 0 0 1 5 19z"/>"#
            }
            Icon::Minus => r#"<path d="M6 12h12"/>"#,
            Icon::Merged => {
                r#"<circle cx="18" cy="18" r="3"/><circle cx="6" cy="6" r="3"/><path d="M6 21V9a9 9 0 0 0 9 9"/>"#
            }
            Icon::Tray => {
                r#"<polyline points="22 12 16 12 14 15 10 15 8 12 2 12"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z"/>"#
            }
            Icon::PullRequest => {
                r#"<circle cx="18" cy="18" r="3"/><circle cx="6" cy="6" r="3"/><path d="M13 6h3a2 2 0 0 1 2 2v7"/><line x1="6" x2="6" y1="9" y2="21"/>"#
            }
            Icon::Issue => r#"<circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="1.5" fill="currentColor"/>"#,
            Icon::Conflict => {
                r#"<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3Z"/><path d="M12 9v4"/><path d="M12 17h.01"/>"#
            }
            Icon::Comment => r#"<path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/>"#,
            Icon::Eye => r#"<path d="M2 12s3-7 10-7 10 7 10 7-3 7-10 7-10-7-10-7Z"/><circle cx="12" cy="12" r="3"/>"#,
            Icon::EyeOff => {
                r#"<path d="M9.88 9.88a3 3 0 1 0 4.24 4.24"/><path d="M10.73 5.08A10.43 10.43 0 0 1 12 5c7 0 10 7 10 7a13.16 13.16 0 0 1-1.67 2.68"/><path d="M6.61 6.61A13.526 13.526 0 0 0 2 12s3 7 10 7a9.74 9.74 0 0 0 5.39-1.61"/><line x1="2" x2="22" y1="2" y2="22"/>"#
            }
            Icon::Glance => {
                r#"<rect width="7" height="7" x="3" y="3" rx="1"/><rect width="7" height="7" x="14" y="3" rx="1"/><rect width="7" height="7" x="14" y="14" rx="1"/><rect width="7" height="7" x="3" y="14" rx="1"/>"#
            }
            Icon::Scroll => {
                r#"<path d="M15 12h-5"/><path d="M15 8h-5"/><path d="M19 17V5a2 2 0 0 0-2-2H4"/><path d="M8 21h12a2 2 0 0 0 2-2v-1a1 1 0 0 0-1-1H11a1 1 0 0 0-1 1v1a2 2 0 1 1-4 0V5a2 2 0 1 0-4 0v2a1 1 0 0 0 1 1h3"/>"#
            }
            Icon::Keyboard => {
                r#"<rect width="20" height="16" x="2" y="4" rx="2"/><path d="M6 8h.01"/><path d="M10 8h.01"/><path d="M14 8h.01"/><path d="M18 8h.01"/><path d="M8 12h.01"/><path d="M12 12h.01"/><path d="M16 12h.01"/><path d="M7 16h10"/>"#
            }
            Icon::Remote => {
                r#"<rect width="10" height="20" x="7" y="2" rx="3"/><circle cx="12" cy="9" r="2"/><path d="M10 15h.01"/><path d="M14 15h.01"/><path d="M10 18h.01"/><path d="M14 18h.01"/>"#
            }
            Icon::Lock => {
                r#"<rect width="18" height="11" x="3" y="11" rx="2" ry="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/>"#
            }
            Icon::Onward => r#"<path d="M5 12h14"/><path d="m12 5 7 7-7 7"/>"#,
            Icon::Ticket => {
                r#"<path d="M2 9a3 3 0 0 1 0 6v2a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-2a3 3 0 0 1 0-6V7a2 2 0 0 0-2-2H4a2 2 0 0 0-2 2Z"/><path d="M13 5v2"/><path d="M13 17v2"/><path d="M13 11v2"/>"#
            }
            Icon::Star => {
                r#"<polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/>"#
            }
            Icon::StarFilled => {
                r#"<polygon fill="currentColor" points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/>"#
            }
            Icon::Gauge => r#"<path d="m12 14 4-4"/><path d="M3.34 19a10 10 0 1 1 17.32 0"/>"#,
            Icon::WrapText => {
                r#"<line x1="3" x2="21" y1="6" y2="6"/><path d="M3 12h15a3 3 0 1 1 0 6h-4"/><polyline points="16 16 14 18 16 20"/><line x1="3" x2="10" y1="18" y2="18"/>"#
            }
            Icon::Bell => {
                r#"<path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9"/><path d="M10.3 21a1.94 1.94 0 0 0 3.4 0"/>"#
            }
            Icon::BellOff => {
                r#"<path d="M8.7 3A6 6 0 0 1 18 8a21.3 21.3 0 0 0 .6 5"/><path d="M17 17H3s3-2 3-9a4.67 4.67 0 0 1 .3-1.7"/><path d="M10.3 21a1.94 1.94 0 0 0 3.4 0"/><path d="m2 2 20 20"/>"#
            }
            Icon::Pin => {
                r#"<path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"/>"#
            }
            Icon::Command => r#"<path d="M15 6v12a3 3 0 1 0 3-3H6a3 3 0 1 0 3 3V6a3 3 0 1 0-3 3h12a3 3 0 1 0-3-3"/>"#,
            Icon::KeyEscape => {
                r#"<path d="M10.5 5.27a7.5 7.5 0 1 1-5.23 5.23"/><path d="M12.5 12.5 4.5 4.5"/><path d="M4.5 9V4.5H9"/>"#
            }
            Icon::KeyTab => r#"<path d="M4 12h12"/><path d="m11 7 5 5-5 5"/><path d="M20 5v14"/>"#,
            Icon::KeyControl => r#"<path d="m6 15 6-7 6 7"/>"#,
            Icon::KeyOption => r#"<path d="M3 6h5l7 12h6"/><path d="M14 6h7"/>"#,
            Icon::KeyShift => r#"<path d="M9 19v-6H5l7-8 7 8h-4v6H9Z"/>"#,
            Icon::Plugin => {
                r#"<rect width="7" height="7" x="14" y="3" rx="1"/><path d="M10 21V8a1 1 0 0 0-1-1H4a1 1 0 0 0-1 1v12a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-5a1 1 0 0 0-1-1H3"/>"#
            }
            Icon::Archive => {
                r#"<rect width="20" height="5" x="2" y="3" rx="1"/><path d="M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8"/><path d="M10 12h4"/>"#
            }
            Icon::Trash => {
                r#"<path d="M3 6h18"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/><path d="M10 11v6"/><path d="M14 11v6"/>"#
            }
            Icon::Globe => {
                r#"<circle cx="12" cy="12" r="10"/><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20"/><path d="M2 12h20"/>"#
            }
            Icon::Crosshair => {
                r#"<circle cx="12" cy="12" r="10"/><line x1="22" x2="18" y1="12" y2="12"/><line x1="6" x2="2" y1="12" y2="12"/><line x1="12" x2="12" y1="6" y2="2"/><line x1="12" x2="12" y1="22" y2="18"/>"#
            }
            Icon::Share => {
                r#"<path d="M4 12v8a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-8"/><polyline points="16 6 12 2 8 6"/><line x1="12" x2="12" y1="2" y2="15"/>"#
            }
            Icon::Lightbulb => {
                r#"<path d="M15 14c.2-1 .7-1.7 1.5-2.5 1-.9 1.5-2.2 1.5-3.5A6 6 0 0 0 6 8c0 1 .2 2.2 1.5 3.5.7.7 1.3 1.5 1.5 2.5"/><path d="M9 18h6"/><path d="M10 22h4"/>"#
            }
            Icon::Plug => {
                r#"<path d="M12 22v-5"/><path d="M9 8V2"/><path d="M15 8V2"/><path d="M18 8v5a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V8Z"/>"#
            }
            Icon::MessageForward => {
                r#"<path d="M21 12v3a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h7"/><path d="M15 3h6v6"/><path d="m13 11 8-8"/>"#
            }
            Icon::Rex => {
                r#"<path stroke="none" fill="currentColor" fill-rule="evenodd" d="M9.38 1.5C7.96 1.73 9.06 4.06 7.41 4.13C6.64 4.16 6.16 3.43 5.44 3.55C3.36 3.91 5.92 6.17 4.22 7.07C3.44 7.49 1.58 6.92 1.82 8.38C2 9.46 3.47 9.74 3.33 11.01C3.21 12.11 1.85 11.81 1.81 12.98C1.76 14.53 4.42 14.03 3.89 15.61C3.7 16.16 3.03 16.35 2.87 16.93C2.51 18.22 4.34 18.28 4.78 19.18C5.74 21.16 7.84 22.55 10.04 22.5C12.2 22.46 14.38 20.95 15.05 18.9C13.6 18.55 12.25 18.25 11.13 17.58C13.95 17.24 16.93 16.68 19.24 14.82C20.81 13.56 22.1 11.74 22.19 9.7C22.3 7.3 20.65 5.16 18.58 4.03C16.34 2.8 13.81 2.7 11.35 2.8C10.74 2.31 10.25 1.36 9.38 1.5ZM9.13 10.59C10 10.47 10.83 11.28 10.98 12.4C11.14 13.52 10.57 14.53 9.71 14.65C8.84 14.77 8.01 13.96 7.86 12.84C7.7 11.72 8.27 10.71 9.13 10.59Z"/>"#
            }
            Icon::RexNew => {
                r#"<g transform="translate(-0.6 -0.4) scale(0.84)"><path stroke="none" fill="currentColor" fill-rule="evenodd" d="M9.38 1.5C7.96 1.73 9.06 4.06 7.41 4.13C6.64 4.16 6.16 3.43 5.44 3.55C3.36 3.91 5.92 6.17 4.22 7.07C3.44 7.49 1.58 6.92 1.82 8.38C2 9.46 3.47 9.74 3.33 11.01C3.21 12.11 1.85 11.81 1.81 12.98C1.76 14.53 4.42 14.03 3.89 15.61C3.7 16.16 3.03 16.35 2.87 16.93C2.51 18.22 4.34 18.28 4.78 19.18C5.74 21.16 7.84 22.55 10.04 22.5C12.2 22.46 14.38 20.95 15.05 18.9C13.6 18.55 12.25 18.25 11.13 17.58C13.95 17.24 16.93 16.68 19.24 14.82C20.81 13.56 22.1 11.74 22.19 9.7C22.3 7.3 20.65 5.16 18.58 4.03C16.34 2.8 13.81 2.7 11.35 2.8C10.74 2.31 10.25 1.36 9.38 1.5ZM9.13 10.59C10 10.47 10.83 11.28 10.98 12.4C11.14 13.52 10.57 14.53 9.71 14.65C8.84 14.77 8.01 13.96 7.86 12.84C7.7 11.72 8.27 10.71 9.13 10.59Z"/></g><path stroke-width="2.2" d="M18.5 15v7"/><path stroke-width="2.2" d="M15 18.5h7"/>"#
            }
            Icon::Cloud => r#"<path d="M17.5 19H9a7 7 0 1 1 6.71-9h1.79a4.5 4.5 0 1 1 0 9Z"/>"#,
            Icon::Server => {
                r#"<rect width="20" height="8" x="2" y="2" rx="2" ry="2"/><rect width="20" height="8" x="2" y="14" rx="2" ry="2"/><path d="M6 6h.01"/><path d="M6 18h.01"/>"#
            }
            Icon::Laptop => r#"<rect width="18" height="12" x="3" y="4" rx="2" ry="2"/><path d="M2 20h20"/>"#,
            Icon::MacMini => {
                r#"<rect width="20" height="7" x="2" y="8.5" rx="2"/><circle cx="6.5" cy="12" r="0.85" fill="currentColor" stroke="none"/><circle cx="10" cy="12" r="0.85" fill="currentColor" stroke="none"/><path d="M14.5 12h3"/>"#
            }
            Icon::MacStudio => {
                r#"<rect width="18" height="11" x="3" y="6.5" rx="2.5"/><path d="M7 13.5h3.5"/><circle cx="14" cy="13.5" r="0.85" fill="currentColor" stroke="none"/><circle cx="17" cy="13.5" r="0.85" fill="currentColor" stroke="none"/>"#
            }
            Icon::WifiOff => {
                r#"<path d="M12 20h.01"/><path d="M8.5 16.429a5 5 0 0 1 7 0"/><path d="M5 12.859a10 10 0 0 1 5.17-2.69"/><path d="M19 12.859a10 10 0 0 0-2.007-1.523"/><path d="M2 8.82a15 15 0 0 1 4.177-2.643"/><path d="M22 8.82a15 15 0 0 0-11.288-3.764"/><path d="m2 2 20 20"/>"#
            }
            Icon::More => {
                r#"<circle cx="12" cy="12" r="1.2" fill="currentColor"/><circle cx="19" cy="12" r="1.2" fill="currentColor"/><circle cx="5" cy="12" r="1.2" fill="currentColor"/>"#
            }
            Icon::Move => {
                r#"<path d="M12 2v20"/><path d="m15 19-3 3-3-3"/><path d="m19 9 3 3-3 3"/><path d="M2 12h20"/><path d="m5 9-3 3 3 3"/><path d="m9 5 3-3 3 3"/>"#
            }
            Icon::Mail => {
                r#"<rect width="20" height="16" x="2" y="4" rx="2"/><path d="m22 7-8.97 5.7a1.94 1.94 0 0 1-2.06 0L2 7"/>"#
            }
            Icon::Calendar => {
                r#"<path d="M8 2v4"/><path d="M16 2v4"/><rect width="18" height="18" x="3" y="4" rx="2"/><path d="M3 10h18"/>"#
            }
            Icon::Inbox => {
                r#"<polyline points="22 12 16 12 14 15 10 15 8 12 2 12"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z"/>"#
            }
            Icon::Board => {
                r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M8 7v7"/><path d="M12 7v4"/><path d="M16 7v9"/>"#
            }
            Icon::People => {
                r#"<path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M22 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/>"#
            }
            Icon::Bolt => {
                r#"<path d="M4 14a1 1 0 0 1-.78-1.63l9.9-10.2a.5.5 0 0 1 .86.46l-1.92 6.02A1 1 0 0 0 13 10h7a1 1 0 0 1 .78 1.63l-9.9 10.2a.5.5 0 0 1-.86-.46l1.92-6.02A1 1 0 0 0 11 14z"/>"#
            }
            Icon::Chart => {
                r#"<path d="M3 3v16a2 2 0 0 0 2 2h16"/><path d="M18 17V9"/><path d="M13 17V5"/><path d="M8 17v-3"/>"#
            }
            Icon::Code => r#"<polyline points="16 18 22 12 16 6"/><polyline points="8 6 2 12 8 18"/>"#,
            Icon::Sparkles => {
                r#"<path d="M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z"/><path d="M20 3v4"/><path d="M22 5h-4"/><path d="M4 17v2"/><path d="M5 18H3"/>"#
            }
        }
    }

    fn source(self) -> String {
        svg_source(self.body())
    }

    /// The glyph as an iOS bar button shows it in place of an SF Symbol, for a button SF Symbols
    /// has none for: its shape alone, as large as the bar's symbols, which the bar tints.
    pub fn bar_symbol(self) -> String {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">{}</svg>"##,
            self.body().replace("currentColor", "#000")
        )
    }
}

pub(super) fn data_url(markup: &str) -> String {
    let mut url = String::from("data:image/svg+xml,");
    for byte in markup.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => url.push(byte as char),
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

pub(crate) fn svg_source(body: &str) -> String {
    data_url(&format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">{body}</svg>"#,
    ))
}

pub fn icon(icon: Icon, size: f32) -> Svg {
    svg(icon.source()).size(px(size)).flex_shrink_0()
}

pub fn icon_of(icon: impl Fn() -> Icon + 'static, size: f32) -> Svg {
    icon_of_inner(Box::new(icon), size)
}

fn icon_of_inner(icon: Box<dyn Fn() -> Icon>, size: f32) -> Svg {
    svg(move || icon().source()).size(px(size)).flex_shrink_0()
}

/// `icon` shrunk toward its top-left with a cross at its bottom-right, its strokes kept as heavy as
/// a whole glyph's: the mark of a step that failed, which keeps the kind of step legible and does
/// not rest on color alone.
fn crossed_body(icon: Icon) -> String {
    format!(
        r#"<g transform="scale(0.72)" stroke-width="2.4">{}</g><path d="m16.5 16.5 5.5 5.5"/><path d="m22 16.5-5.5 5.5"/>"#,
        icon.body()
    )
}

pub fn crossed_icon(icon: Icon, size: f32) -> Svg {
    svg(svg_source(&crossed_body(icon))).size(px(size)).flex_shrink_0()
}

pub(crate) fn svg_layer(body: &'static str, size: f32) -> Svg {
    svg(svg_source(body)).size(px(size)).flex_shrink_0()
}

pub fn tool_badge(tool: ToolIcon, size: f32) -> Svg {
    svg(tool.badge_source()).size(px(size)).flex_shrink_0()
}

pub fn provider_badge(logo: ProviderLogo, size: f32) -> Svg {
    svg(logo.badge_source()).size(px(size)).flex_shrink_0()
}

/// Icebow's character, in its own colors.
pub fn character(size: f32) -> Svg {
    svg(character::source()).size(px(size)).flex_shrink_0()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_icebow_knows_is_its_makers_logo_by_either_name() {
        assert_eq!(Icon::of_agent("Claude Code"), Icon::Claude);
        assert_eq!(Icon::of_agent("claude-agent-acp"), Icon::Claude);
        assert_eq!(Icon::of_agent("Codex"), Icon::OpenAi);
        assert_eq!(Icon::of_agent("codex-acp"), Icon::OpenAi);
        assert_eq!(Icon::of_agent("Antigravity"), Icon::Antigravity);
        assert_eq!(Icon::of_agent("agy acp"), Icon::Antigravity);
        assert_eq!(Icon::of_agent("agy_acp_server.par"), Icon::Antigravity);
        assert_eq!(Icon::of_agent("OpenCode"), Icon::OpenCode);
        assert_eq!(Icon::of_agent("opencode acp"), Icon::OpenCode);
        assert_eq!(Icon::of_agent("Gemini CLI"), Icon::Gemini);
        assert_eq!(Icon::of_agent("GitHub Copilot"), Icon::Copilot);
        assert_eq!(Icon::of_agent("copilot --acp"), Icon::Copilot);
        assert_eq!(Icon::of_agent("Pi"), Icon::Pi);
        assert_eq!(Icon::of_agent("pi-acp"), Icon::Pi);
        assert_eq!(Icon::of_agent("Grok Build"), Icon::Grok);
        assert_eq!(Icon::of_agent("grok agent stdio"), Icon::Grok);
        assert_eq!(Icon::of_agent("Factory Droid"), Icon::FactoryDroid);
        assert_eq!(Icon::of_agent("droid exec --output-format acp-daemon"), Icon::FactoryDroid);
        assert_eq!(Icon::of_agent("Amp"), Icon::Amp);
        assert_eq!(Icon::of_agent("amp-acp"), Icon::Amp);
        assert_eq!(Icon::of_agent("Trae"), Icon::Trae);
        assert_eq!(Icon::of_agent("traecli acp serve"), Icon::Trae);
        assert_eq!(Icon::of_agent("OMP"), Icon::Omp);
        assert_eq!(Icon::of_agent("omp acp"), Icon::Omp);
        assert_eq!(Icon::of_agent("Oh My Pi"), Icon::Omp);
        assert_eq!(Icon::of_agent("/usr/bin/example-acp"), Icon::Agent);
        assert_eq!(Icon::of_agent("/usr/bin/composer-acp"), Icon::Agent);
        assert_eq!(Icon::of_agent("/usr/bin/pip-acp"), Icon::Agent);
        assert_eq!(Icon::of_agent("node /path/to/agent.js"), Icon::Agent);
        assert_eq!(Icon::of_agent("/Users/agyeman/bin/quill-acp"), Icon::Agent);
    }

    #[test]
    fn antigravity_logo_avoids_unsupported_svg_masks_and_filters_and_keeps_arch_cutouts_transparent() {
        let body = Icon::Antigravity.body();
        assert!(
            !body.contains("<mask") && !body.contains("<filter") && !body.contains("feGaussianBlur"),
            "NSH element::svg drops <mask> and <filter>, which turns unclipped blur blobs into a solid square"
        );
        let markup = Icon::Antigravity.bar_symbol();
        let drawing = nsh_core::svg::drawing(&markup).expect("valid vector drawing");
        assert!(!drawing.ops.is_empty());
        let raster = nsh_core::svg::rasterize_scaled(markup.as_bytes(), 1.0).expect("valid 24x24 raster");
        assert_eq!((raster.width, raster.height), (24, 24));
        let rgba_at = |x: u32, y: u32| -> [u8; 4] {
            let i = ((y * 24 + x) * 4) as usize;
            raster.pixels[i..i + 4].try_into().unwrap()
        };
        // Upper corners and the hollow under the arch must be transparent, while the arch apex and legs are opaque.
        assert_eq!(rgba_at(1, 1)[3], 0, "top-left outside arch must be transparent");
        assert_eq!(rgba_at(22, 1)[3], 0, "top-right outside arch must be transparent");
        assert_eq!(rgba_at(12, 22)[3], 0, "hollow under arch must be transparent");
        let crown = rgba_at(12, 3);
        let left_mid = rgba_at(6, 11);
        let right_mid = rgba_at(17, 10);
        let right_foot = rgba_at(19, 19);
        assert!(crown[3] > 200 && crown[0] > 200 && crown[1] > 160, "arch crown should be opaque yellow: {crown:?}");
        assert!(left_mid[3] > 200 && left_mid[1] > left_mid[0], "left shoulder should carry green glow: {left_mid:?}");
        assert!(
            right_mid[3] > 200 && right_mid[0] > right_mid[1],
            "right shoulder should carry red glow: {right_mid:?}"
        );
        assert!(
            right_foot[3] > 200 && right_foot[2] > right_foot[0],
            "lower foot should carry blue base: {right_foot:?}"
        );
    }

    #[test]
    fn rex_logo_is_monochrome_and_keeps_eye_and_mouth_cutouts_transparent() {
        let body = Icon::Rex.body();
        assert!(body.contains(r#"stroke="none""#), "Rex logo must suppress outer stroke");
        assert!(body.contains(r#"fill="currentColor""#), "Rex logo should inherit desaturated monochrome text color");
        let markup = Icon::Rex.bar_symbol();
        assert!(!markup.contains("currentColor"), "bar_symbol should resolve currentColor for template tinting");
        let drawing = nsh_core::svg::drawing(&markup).expect("valid Rex vector drawing");
        assert!(!drawing.ops.is_empty());
        let raster = nsh_core::svg::rasterize_scaled(markup.as_bytes(), 1.0).expect("valid 24x24 Rex raster");
        assert_eq!((raster.width, raster.height), (24, 24));
        let alpha_at = |x: u32, y: u32| -> u8 { raster.pixels[((y * 24 + x) * 4 + 3) as usize] };
        assert_eq!(alpha_at(1, 1), 0, "top-left corner outside logo must be transparent");
        assert_eq!(alpha_at(22, 22), 0, "bottom-right corner outside logo must be transparent");
        assert_eq!(alpha_at(9, 12), 0, "eye cutout must be transparent");
        assert_eq!(alpha_at(16, 18), 0, "mouth notch must be transparent");
        assert!(alpha_at(15, 10) > 200, "snout interior must be opaque");
        assert!(alpha_at(10, 20) > 200, "lower jaw interior must be opaque");
    }

    #[test]
    fn rex_new_logo_draws_dino_with_crisp_corner_plus() {
        let markup = Icon::RexNew.bar_symbol();
        assert!(!markup.contains("currentColor"), "bar_symbol should resolve currentColor for template tinting");
        let drawing = nsh_core::svg::drawing(&markup).expect("valid RexNew vector drawing");
        assert!(!drawing.ops.is_empty());
        let raster = nsh_core::svg::rasterize_scaled(markup.as_bytes(), 1.0).expect("valid 24x24 RexNew raster");
        assert_eq!((raster.width, raster.height), (24, 24));
        let alpha_at = |x: u32, y: u32| -> u8 { raster.pixels[((y * 24 + x) * 4 + 3) as usize] };
        assert!(alpha_at(12, 8) > 200, "Rex head interior must be opaque");
        assert!(alpha_at(18, 18) > 200, "corner plus center must be opaque");
        assert!(alpha_at(16, 18) > 150, "corner plus horizontal arm must be opaque");
        assert!(alpha_at(18, 16) > 150, "corner plus vertical arm must be opaque");
    }

    #[test]
    fn stage_dock_icons_parse_as_valid_vector_drawings() {
        for glyph in [Icon::StageExpand, Icon::StageDock, Icon::EyeOff, Icon::Filter] {
            let markup = glyph.bar_symbol();
            let drawing = nsh_core::svg::drawing(&markup).expect("valid Stage dock vector drawing");
            assert!(!drawing.ops.is_empty(), "{glyph:?} should draw vector ops");
        }
    }

    #[test]
    fn crossed_step_glyphs_parse_as_valid_vector_drawings() {
        for glyph in [
            Icon::Lightbulb,
            Icon::Eye,
            Icon::Edit,
            Icon::Globe,
            Icon::Plug,
            Icon::Fork,
            Icon::Plan,
            Icon::Shrink,
            Icon::Computer,
            Icon::Lock,
            Icon::PullRequest,
            Icon::Canvas,
            Icon::MessageForward,
            Icon::Comment,
            Icon::Refresh,
        ] {
            let markup = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">{}</svg>"##,
                crossed_body(glyph)
            );
            let drawing = nsh_core::svg::drawing(&markup).expect("valid crossed vector drawing");
            let plain = nsh_core::svg::drawing(&glyph.bar_symbol()).expect("valid plain vector drawing");
            assert!(drawing.ops.len() > plain.ops.len(), "{glyph:?} crossed should add the cross to the glyph");
        }
    }

    #[test]
    fn every_plugin_dock_icon_parses_as_a_valid_vector_drawing() {
        use icebow_proto::PluginDockIcon as D;
        for kind in [
            D::Mail,
            D::Calendar,
            D::Inbox,
            D::Board,
            D::Chat,
            D::Globe,
            D::Doc,
            D::People,
            D::Bell,
            D::Bolt,
            D::Chart,
            D::Code,
            D::Folder,
            D::Terminal,
            D::Sparkles,
            D::Plug,
        ] {
            let glyph = Icon::of_dock(kind);
            let markup = glyph.bar_symbol();
            let drawing = nsh_core::svg::drawing(&markup).expect("valid plugin dock vector drawing");
            assert!(!drawing.ops.is_empty(), "{kind:?} -> {glyph:?} should draw vector ops");
            assert!(!Icon::dock_symbol(kind).is_empty());
        }
    }

    #[test]
    fn all_tool_icons_parse_and_rasterize_cleanly_for_headers_and_badges() {
        for &tool in ToolIcon::ALL {
            let header = Icon::Tool(tool).bar_symbol();
            assert!(
                !header.contains("<mask") && !header.contains("<filter") && !header.contains("<text"),
                "{tool:?} header SVG must not use unsupported SVG primitives"
            );
            let drawing = nsh_core::svg::drawing(&header).unwrap_or_else(|e| panic!("{tool:?} header drawing: {e}"));
            assert!(!drawing.ops.is_empty(), "{tool:?} header drawing should have ops");
            let raster = nsh_core::svg::rasterize_scaled(header.as_bytes(), 1.0)
                .unwrap_or_else(|e| panic!("{tool:?} header raster: {e}"));
            assert_eq!((raster.width, raster.height), (24, 24));
            assert!(
                raster.pixels.as_chunks::<4>().0.iter().any(|px| px[3] > 180),
                "{tool:?} header icon should produce visible pixels"
            );

            let badge_url = tool.badge_source();
            let decoded = url_decode_svg(&badge_url);
            assert!(
                !decoded.contains("<mask") && !decoded.contains("<filter") && !decoded.contains("<text"),
                "{tool:?} badge SVG must not use unsupported SVG primitives"
            );
            let badge_drawing =
                nsh_core::svg::drawing(&decoded).unwrap_or_else(|e| panic!("{tool:?} badge drawing: {e}"));
            assert!(!badge_drawing.ops.is_empty(), "{tool:?} badge drawing should have ops");
            let badge_raster = nsh_core::svg::rasterize_scaled(decoded.as_bytes(), 1.0)
                .unwrap_or_else(|e| panic!("{tool:?} badge raster: {e}"));
            assert_eq!((badge_raster.width, badge_raster.height), (24, 24));
            let corner = &badge_raster.pixels[0..4];
            assert!(corner[3] > 240, "{tool:?} badge tile should have opaque background: {corner:?}");
        }

        // Homebrew badge specifically renders warm amber background with bright white mug interior.
        let brew_svg = url_decode_svg(&ToolIcon::Homebrew.badge_source());
        let brew_raster = nsh_core::svg::rasterize_scaled(brew_svg.as_bytes(), 1.0).expect("Homebrew raster");
        let rgba_at = |x: u32, y: u32| -> [u8; 4] {
            let i = ((y * 24 + x) * 4) as usize;
            brew_raster.pixels[i..i + 4].try_into().unwrap()
        };
        let bg = rgba_at(1, 1);
        assert!(bg[0] > 210 && bg[1] > 130 && bg[2] < 80, "Homebrew badge should have amber fill: {bg:?}");
        let mug = rgba_at(11, 14);
        assert!(mug[0] > 235 && mug[1] > 235 && mug[2] > 235, "Homebrew mug body should be crisp white: {mug:?}");
    }

    #[test]
    fn all_provider_logos_parse_and_rasterize_cleanly_as_badges() {
        for &logo in ProviderLogo::ALL {
            let badge_url = logo.badge_source();
            let decoded = url_decode_svg(&badge_url);
            assert!(
                !decoded.contains("<mask") && !decoded.contains("<filter") && !decoded.contains("<text"),
                "{logo:?} badge SVG must not use unsupported SVG primitives"
            );
            let drawing = nsh_core::svg::drawing(&decoded).unwrap_or_else(|e| panic!("{logo:?} badge drawing: {e}"));
            assert!(!drawing.ops.is_empty(), "{logo:?} badge drawing should have ops");
            let raster = nsh_core::svg::rasterize_scaled(decoded.as_bytes(), 1.0)
                .unwrap_or_else(|e| panic!("{logo:?} badge raster: {e}"));
            assert_eq!((raster.width, raster.height), (24, 24));
            // Tile-backed logos fill the whole badge; clear logos leave the corner transparent
            // so `provider_tile`'s muted surface shows through.
            let has_tile = matches!(
                logo,
                ProviderLogo::GitHub
                    | ProviderLogo::Codeberg
                    | ProviderLogo::Bitbucket
                    | ProviderLogo::Gitea
                    | ProviderLogo::Forgejo
                    | ProviderLogo::Linear
                    | ProviderLogo::Notion
                    | ProviderLogo::Figma
                    | ProviderLogo::Discord
                    | ProviderLogo::Cloudflare
            );
            let corner_alpha = raster.pixels[3];
            if has_tile {
                assert!(corner_alpha > 240, "{logo:?} badge tile should have an opaque background");
            } else {
                assert!(corner_alpha < 10, "{logo:?} badge should be transparent outside its mark");
            }
            // The mark itself must render in its brand colors: a gradient or empty tile alone
            // cannot satisfy these (white-mark logos need near-white pixels on their dark or
            // saturated tile; the rest need their signature hue).
            let has_mark_color = raster.pixels.as_chunks::<4>().0.iter().any(|px| {
                let (r, g, b) = (px[0], px[1], px[2]);
                match logo {
                    ProviderLogo::GitHub
                    | ProviderLogo::Codeberg
                    | ProviderLogo::Bitbucket
                    | ProviderLogo::Gitea
                    | ProviderLogo::Forgejo
                    | ProviderLogo::Linear
                    | ProviderLogo::Discord
                    | ProviderLogo::Cloudflare => r > 210 && g > 210 && b > 210,
                    ProviderLogo::GitLab => r > 200 && g < 185 && b < 95,
                    ProviderLogo::Google => r < 110 && g > 120 && b < 130,
                    ProviderLogo::Microsoft => r > 200 && g < 115 && b < 95,
                    ProviderLogo::Slack => r > 180 && g < 95 && b > 55 && b < 145,
                    ProviderLogo::Notion => r < 60 && g < 60 && b < 60 && px[3] > 200,
                    ProviderLogo::Atlassian => r < 115 && g > 60 && b > 175,
                    ProviderLogo::Figma => r > 200 && g > 45 && g < 145 && b < 115,
                }
            });
            assert!(has_mark_color, "{logo:?} badge should draw its mark in brand colors");
        }
    }

    fn url_decode_svg(data_url: &str) -> String {
        let raw = data_url.strip_prefix("data:image/svg+xml,").expect("svg data url").as_bytes();
        let mut out = Vec::with_capacity(raw.len());
        let mut i = 0;
        while i < raw.len() {
            if raw[i] == b'%' && i + 2 < raw.len() {
                let hex = std::str::from_utf8(&raw[i + 1..i + 3]).unwrap();
                out.push(u8::from_str_radix(hex, 16).unwrap());
                i += 3;
            } else {
                out.push(raw[i]);
                i += 1;
            }
        }
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn tool_icon_detect_prefers_specific_wrappers_over_runtimes_and_ignores_path_segments() {
        // Homebrew running curl/ruby child processes detects Homebrew, not Ruby.
        assert_eq!(
            ToolIcon::detect(
                Some("curl"),
                &["ruby".into(), "brew.rb".into(), "brew".into()],
                None,
                Some("shibang@RockyMac:~/Code/personal/rust/Icebow"),
                Some("shell"),
            ),
            Some(ToolIcon::Homebrew)
        );
        // Claude running inside Node detects Claude, not Node.
        assert_eq!(
            ToolIcon::detect(Some("node"), &["claude".into()], None, None, Some("shell")),
            Some(ToolIcon::Claude)
        );
        // Idle zsh in a `rust` folder MUST stay None (classic terminal icon), never false-matching `rust` in path.
        assert_eq!(
            ToolIcon::detect(
                Some("zsh"),
                &[],
                None,
                Some("shibang@RockyMac:~/Code/personal/rust/Icebow"),
                Some("shell"),
            ),
            None
        );
        assert_eq!(ToolIcon::detect(Some("cargo"), &[], None, None, None), Some(ToolIcon::Cargo));
        assert_eq!(ToolIcon::detect(Some("docker"), &[], None, None, None), Some(ToolIcon::Docker));
        assert_eq!(ToolIcon::detect(Some("nvim"), &[], None, None, None), Some(ToolIcon::Neovim));
        assert_eq!(ToolIcon::detect(Some("python3.12"), &[], None, None, None), Some(ToolIcon::Python));
    }
}
