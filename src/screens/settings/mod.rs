mod about;
mod agents;
mod app;
mod connectors;
mod instructions;
mod network;
mod paired;
mod permissions;
mod plugins;
mod teams;
mod welcome;
mod workspace;

use std::rc::Rc;

use icebow_proto::HostSettings;
use nsh_base::dialog;
use nsh_core::{ModalPresentation, prelude::*};

use about::about;
pub(super) use agents::arrived;
pub(super) use app::answer;
use app::{appearance, general, shortcuts};
use instructions::instructions;
use network::network;
use paired::{paired_elsewhere, paired_here};
use permissions::permissions;
pub(crate) use welcome::{role, step as welcome_step, welcome};
pub(crate) use workspace::Open;
pub(in crate::screens) use workspace::says_when as schedule_cadence;
use workspace::{Aim, archived, per_computer, projects, schedules};

use crate::{
    desk::Desk,
    i18n::{l, tr, tr_args_string, tr_string},
    keybindings::{NavZone, focus_scope},
    ui::{
        BarButton, FoldPosture, HostStatus, Icon, PageBar, Part, compact, fold_posture, grouped_here, grouped_page,
        overlay_presence, panes, result_closes, result_opens, settings_frame, settings_list, stack, stacked,
    },
};

const GENERAL: &str = "general";
const APPEARANCE: &str = "appearance";
pub(crate) const SHORTCUTS: &str = "shortcuts";
const AGENT: &str = "agent";
const TEAMS: &str = "teams";
const INSTRUCTIONS: &str = "instructions";
const PERMISSIONS: &str = "permissions";
pub(crate) const PROJECTS: &str = "projects";
const SCHEDULES: &str = "schedules";
pub(crate) const CONNECTORS: &str = "connectors";
const PLUGINS: &str = "plugins";
const SESSIONS: &str = "sessions";
pub(crate) const PAIRED: &str = "paired";
pub(crate) const NETWORK: &str = "network";
pub(crate) const ABOUT: &str = "about";

/// The sheet's first page, the parts of Settings listed.
const LIST: &str = "list";

/// Settings is the system's sheet on a phone or a tablet, and Icebow's own
/// page over the screen on a computer.
fn on_sheet() -> bool {
    !is_desktop()
}

pub(crate) fn first(desk: Desk) -> &'static str {
    if on_sheet() { LIST } else { opening(desk) }
}

/// The part Settings shows first where there is room for one beside the list.
fn opening(_desk: Desk) -> &'static str {
    GENERAL
}

/// How wide the list of parts is beside the part shown (a wide tablet).
const SIDE: f32 = 300.0;

fn parts(desk: Desk) -> Vec<Part> {
    let own = desk.own().is_some();
    let part = |key, name, glyph, under, holds| Part { key, name, glyph, under, holds };
    let mut parts = Vec::new();
    parts.push(part(
        GENERAL,
        "settings.nav.general",
        Icon::Sliders,
        None,
        "general language locale i18n english chinese japanese korean french spanish 语言 語言 言語 언어 langue idioma local host client remote mode run sessions here computer name machine hardware gpu specs note sleep keep awake display screen monitor dim blanking 屏幕 显示器 螢幕 顯示器 ディスプレイ 화면 écran pantalla power menu bar tray icon notifications alerts push spelling grammar writing local editor ssh downloads files saved folder pinned quick actions spells commands",
    ));
    parts.push(part(
        APPEARANCE,
        "settings.nav.appearance",
        Icon::Contrast,
        None,
        "appearance theme light dark system app icon look colours quota strip usage terminal cursor blink text size font fonts typeface latin cjk monospace code 字体 字體 フォント 글꼴 fuente police",
    ));
    if is_desktop() {
        parts.push(part(
            SHORTCUTS,
            "settings.nav.shortcuts",
            Icon::Keyboard,
            None,
            "shortcuts keybindings hotkeys keys buttons cards tv remote couch",
        ));
    }
    let agents = Some("settings.group.agents");
    parts.push(part(
        AGENT,
        "settings.nav.agents",
        Icon::Agent,
        agents,
        "agents model sign in account install update default command",
    ));
    parts.push(part(
        TEAMS,
        "settings.nav.teams",
        Icon::People,
        agents,
        "teams team lead delegation start_session consult providers manual only ask block exclude quota model choice live sessions auto wakes",
    ));
    parts.push(part(
        INSTRUCTIONS,
        "settings.nav.instructions",
        Icon::Scroll,
        agents,
        "instructions words told agents system prompt habits tests tidy github rex your own",
    ));
    parts.push(part(
        PERMISSIONS,
        "settings.nav.permissions",
        Icon::Shield,
        agents,
        "permissions allow screen recording accessibility full disk access mouse keyboard",
    ));
    let workspace = Some("settings.group.workspace");
    parts.push(part(
        PROJECTS,
        "settings.nav.projects",
        Icon::Folder,
        workspace,
        "projects folders add remove repositories github pull requests issues",
    ));
    parts.push(part(
        CONNECTORS,
        "settings.nav.connectors",
        Icon::Plug,
        workspace,
        "connectors accounts services sync github gitlab codeberg gitea forgejo bitbucket self-hosted google calendar gmail microsoft outlook linear slack notion atlassian jira figma discord oauth oidc sso token pat keychain",
    ));
    if desk.hosts().iter().any(|host| host.settings().is_some_and(|s| s.supports_plugins)) {
        parts.push(part(
            PLUGINS,
            "settings.nav.plugins",
            Icon::Plugin,
            workspace,
            "plugins extensions built-in builtin stage canvas spells @linear @notion @sentry keychain secrets linear notion figma slack discord atlassian jira confluence preview-tunnel mobile-ota ios-ota android-ota ipa apk ota tv-remote xiaomi remote",
        ));
    }
    parts.push(part(
        SESSIONS,
        "settings.nav.sessions",
        Icon::Archive,
        workspace,
        "sessions archived sessions restore bring back hidden put away clear delete import bring in history claude code codex earlier past apps",
    ));
    if desk.hosts().iter().any(|host| host.settings().is_some_and(|s| s.schedules.is_some())) {
        parts.push(part(
            SCHEDULES,
            "settings.nav.schedules",
            Icon::CalendarClock,
            workspace,
            "schedules scheduled schedule automation automatic recurring repeat every hour day week cron timer time later",
        ));
    }
    let system = Some("settings.group.system");
    let (paired, glyph) =
        if own { ("settings.nav.devices", Icon::Phone) } else { ("settings.nav.computers", Icon::Computer) };
    parts.push(part(
        PAIRED,
        paired,
        glyph,
        system,
        "devices computers phones pair pairing code remove face id touch id optic id unlock password ssh host",
    ));
    if network::has_any(desk) {
        parts.push(part(
            NETWORK,
            "settings.nav.network",
            Icon::Globe,
            system,
            "network reachability relay tailscale tailnet tsnet headscale built-in away localhost previews tunnels proxy http https socks socks5 bypass no proxy system custom rex terminal",
        ));
    }
    parts.push(part(
        ABOUT,
        "settings.nav.about",
        Icon::About,
        system,
        "about version host build folder diagnostics logs debug copy",
    ));
    parts
}

fn sessions_page(desk: Desk, open: Open) -> impl IntoElement {
    view()
        .child(per_computer(desk, open, |host, _| welcome::import_on(host).into_element()))
        .child(archived(desk, open))
}

fn host_sidebar_detail(
    settings: Option<&HostSettings>,
    elsewhere: bool,
    link: &icebow_client::Link,
    start_failed: bool,
) -> (bool, String) {
    if matches!(link, icebow_client::Link::Connected) {
        return match settings {
            Some(settings) => {
                (true, tr_args_string("settings.host_status.running_build", &[("build", &settings.build)]))
            }
            None => (true, tr_string("settings.host_status.running")),
        };
    }
    match (elsewhere, link) {
        (false, icebow_client::Link::NoHost) if !start_failed => (false, tr_string("settings.host_status.starting")),
        (false, icebow_client::Link::NoHost) => (false, tr_string("settings.host_status.not_running")),
        (_, icebow_client::Link::Unpaired) => (false, tr_string("settings.host_status.not_running")),
        _ => (false, tr_string("settings.host_status.reconnecting")),
    }
}

fn body(desk: Desk, open: Open, part: &'static str, aim: Signal<Option<Aim>>) -> AnyElement {
    match (part, desk.own()) {
        (GENERAL, own) => general(desk, own).into_element(),
        (SHORTCUTS, _) => shortcuts(desk).into_element(),
        (AGENT, _) => agents::agent(desk, open).into_element(),
        (TEAMS, _) => teams::teams(desk).into_element(),
        (INSTRUCTIONS, _) => instructions(desk, open).into_element(),
        (PERMISSIONS, _) => per_computer(desk, open, |host, _| permissions(host).into_element()).into_element(),
        (PROJECTS, _) => projects(desk, open).into_element(),
        (CONNECTORS, _) => connectors::page(desk, open, aim).into_element(),
        (PLUGINS, _) => plugins::page(desk, open, aim).into_element(),
        (SESSIONS, _) => sessions_page(desk, open).into_element(),
        (SCHEDULES, _) => schedules(desk, open, move |plugin| {
            aim.set(Some(Aim::Plugin(plugin.to_owned())));
            open.set(Some(PLUGINS));
        })
        .into_element(),
        (PAIRED, Some(own)) => paired_here(desk, own, open).into_element(),
        (PAIRED, None) => paired_elsewhere(desk, open).into_element(),
        (NETWORK, own) => network(desk, own, open).into_element(),
        (ABOUT, _) => about(desk).into_element(),
        _ => appearance(desk).into_element(),
    }
}

/// Opens Settings from elsewhere in the app, either on one of its parts or straight at one
/// connector's sign-in dialog on the Connectors page.
#[derive(Clone, Copy)]
pub(crate) struct Opener {
    open: Open,
    aim: Signal<Option<Aim>>,
}

impl Opener {
    pub(crate) fn new(open: Open) -> Self {
        Self { open, aim: signal(None) }
    }

    /// Opens Settings → Connectors with `provider`'s (`"github"`, `"linear"`, …) dialog up.
    pub(crate) fn connect(self, provider: &str) {
        self.aim.set(Some(Aim::Connector(provider.to_owned())));
        self.open.set(Some(CONNECTORS));
    }

    /// Opens Settings → Connectors without pre-selecting a specific provider dialog.
    pub(crate) fn open_connectors(self) {
        self.aim.set(None);
        self.open.set(Some(CONNECTORS));
    }

    /// Opens Settings → Schedules.
    pub(crate) fn open_schedules(self) {
        self.aim.set(None);
        self.open.set(Some(SCHEDULES));
    }
}

pub(crate) fn settings(desk: Desk, opener: Opener) -> AnyElement {
    let Opener { open, aim } = opener;
    // Warm forge CLI sign-in status on the closed→open transition so Connectors is already
    // populated when its tab is shown, instead of flashing the empty state behind the probe.
    // Tab switches while open don't re-warm; hear_link covers reconnects.
    let warmed = stored(false);
    effect(move || {
        if open.with(Option::is_some) {
            if !warmed.replace(true) {
                connectors::refresh_primary_forge_clis(desk);
            }
        } else {
            let _ = warmed.replace(false);
            aim.set(None);
        }
    });
    if on_sheet() {
        return sheet(desk, open, aim).into_element();
    }
    let is_open = move || open.with(Option::is_some);
    let last_part = signal(GENERAL);
    effect(move || {
        if let Some(part) = open.get().filter(|part| *part != LIST) {
            last_part.set(part);
        }
    });
    let (card_motion, backdrop_motion, on_screen) = overlay_presence(is_open, result_opens, result_closes);
    when(on_screen, move || {
        focus_scope(
            NavZone::Session,
            is_open,
            true,
            Some(Rc::new(move || {
                open.set(None);
                true
            })),
            move || {
                let shown = move || {
                    open.get()
                        .filter(|part| *part != LIST)
                        .unwrap_or_else(|| if is_open() { first(desk) } else { last_part.get() })
                };
                let body = dynamic(move || {
                    let part = shown();
                    let _own = desk.own();
                    untracked(|| body(desk, open, part, aim))
                });
                let host_status = move || {
                    let host = desk.own().unwrap_or_else(|| desk.current());
                    let settings = host.settings();
                    let (online, detail) = host_sidebar_detail(
                        settings.as_ref(),
                        host.elsewhere(),
                        &host.link(),
                        desk.start_failed().is_some(),
                    );
                    let name = match settings {
                        Some(settings) => SharedString::from(settings.name),
                        None if host.has_host() => host.computer_name(),
                        None => tr("settings.host_status.host"),
                    };
                    HostStatus { name, detail: SharedString::from(detail), online }
                };
                let listed = computed(move || parts(desk));
                settings_frame(
                    move || listed.get(),
                    shown,
                    move |part| open.set(Some(part)),
                    move || open.set(None),
                    host_status,
                    move || open.set(Some(ABOUT)),
                    &card_motion,
                    &backdrop_motion,
                    is_open,
                    body,
                )
            },
        )
    })
    .into_element()
}

/// The system's sheet, its parts listed on a first page and each pushed
/// over it as a page of its own.
fn sheet(desk: Desk, open: Open, aim: Signal<Option<Aim>>) -> impl IntoElement {
    let close = move || open.set(None);
    let all = computed(move || parts(desk));
    let done = move || BarButton::new("close-settings", Icon::Check, "checkmark", l("common.done"), close);
    let named = move |part: &'static str| -> SharedString {
        all.get().into_iter().find(|one| one.key == part).map_or_else(|| tr("settings.title"), |one| one.display_name())
    };
    let beside = move || {
        grouped_here();
        let shown = move || open.get().filter(|part| *part != LIST).unwrap_or_else(|| opening(desk));
        let show = move |part| open.set(Some(part));
        let listed = grouped_page(settings_list(move || all.get(), true, move || Some(shown()), show));
        let list = stack(stacked(LIST, Some(PageBar::new(l("settings.title"))), || {}, listed), None::<View>);
        let part = dynamic(move || {
            let part = shown();
            untracked(|| {
                let bar = PageBar::new(move || named(part)).trail([done()]);
                stack(stacked(part, Some(bar), || {}, grouped_page(body(desk, open, part, aim))), None::<View>)
            })
        });
        let columns_ref = element_ref();
        let columns_frame = signal((0.0_f32, 0.0_f32));
        nsh_core::element::watch_measure(
            move || columns_ref.node(),
            move |m: &nsh_core::Measurement, _root: nsh_core::Size<Points>| {
                let next = (m.page.x.0, m.frame.size.width.0);
                let prev = columns_frame.get_untracked();
                if (prev.0 - next.0).abs() > 0.5 || (prev.1 - next.1).abs() > 0.5 {
                    columns_frame.set(next);
                }
            },
        );
        let book_split = move || {
            let (x, w) = columns_frame.get();
            crate::ui::book_split_in(x, w, window().width.0, fold_posture())
        };
        let book_hinge = move || book_split().map_or(0.0, |(_, h)| h);
        let side_w = move || book_split().map_or(SIDE, |(left, _)| left);
        let side = view()
            .style_with(move |s| s.w(px(side_w())))
            .flex_shrink_0()
            .style_when(move || book_hinge() == 0.0, |s| s.border_r(px(0.5)).border_color(crate::ui::paint::BORDER))
            .child(list);
        let spacer = crate::ui::fold_gutter("settings-book-hinge", book_hinge);
        let columns = view()
            .element_ref(&columns_ref)
            .flex_1()
            .flex_row()
            .child(side)
            .child(spacer)
            .child(view().flex_1().min_w(px(0.0)).child(part));
        let presentation = move || {
            if matches!(fold_posture(), FoldPosture::Flat) {
                ModalPresentation::PageSheet
            } else {
                ModalPresentation::FullScreen
            }
        };
        dialog().presentation(presentation).on_cancel(close).child(columns)
    };
    let pages = move || {
        if panes() {
            return beside().into_element();
        }
        grouped_here();
        let done = done();
        let listed = grouped_page(settings_list(move || all.get(), false, || None, move |part| open.set(Some(part))));
        let first = stacked(LIST, Some(PageBar::new(l("settings.title")).trail([done])), || {}, listed);
        let part = dynamic(move || {
            let shown = open.get().filter(|part| *part != LIST);
            untracked(|| {
                shown.map(|part| {
                    let back = move || open.set(Some(LIST));
                    let bar = PageBar::new(move || named(part));
                    stacked(part, Some(bar), back, grouped_page(body(desk, open, part, aim)))
                })
            })
        });
        // A phone's sheet is the whole screen's; a narrow window's on a tablet stands in its middle,
        // unless the display is folded, where full-screen aligns cleanly with the window hinge.
        let presentation = move || {
            if !matches!(fold_posture(), FoldPosture::Flat) {
                ModalPresentation::FullScreen
            } else if compact() {
                ModalPresentation::PageSheet
            } else {
                ModalPresentation::FormSheet
            }
        };
        dialog().presentation(presentation).on_cancel(close).child(stack(first, part)).into_element()
    };
    let shape = computed(|| (panes(), compact()));
    when(
        move || open.with(Option::is_some),
        move || {
            dynamic(move || {
                let _ = shape.get();
                untracked(pages)
            })
        },
    )
}

/// Back from Settings: on the sheet, from a part to the list of them, and
/// from the list, or from Icebow's own page, out of Settings.
pub(crate) fn back(open: Open) {
    let part = open.get_untracked().filter(|part| on_sheet() && !panes() && *part != LIST);
    open.set(part.map(|_| LIST));
}

#[cfg(test)]
mod tests;
