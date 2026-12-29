//! Unified phone composer `+` menu: combines Attachments (`Photos`, `Files`), Agent & Model
//! options, and Context window compaction into one native platform menu so the phone composer
//! stays a single capsule row matching the bottom tools dock height.

use std::rc::Rc;

use crate::i18n::{tr, tr_args};
use icebow_proto::CompactMode;
use nsh_base::MenuButtonItem;
use nsh_core::prelude::*;

use super::{
    agent::{Choosable, Picked, Taker, agent_items, picked},
    along::{Adding, add_items, added},
    composer::{TeamMemberPick, TeamProviderChoice, decode_teammate_add, teammate_add_menu_items},
    context::{
        CONTEXT_MENU_ID, ContextSnapshot, context_alert_color, context_is_high, context_menu_item, context_sheet,
    },
};
use crate::ui::{
    button::capsule_plus_button,
    icons::Icon,
    layout::system_menu,
    tokens::{Ink, ink},
};

const FOLDERS_MENU_ID: &str = "icebow:session_folders";
const TEAM_TOGGLE_MENU_ID: &str = "icebow:team_toggle";
const TEAM_ADD_PREFIX: &str = "icebow:team_add:";

/// Optional New Session team state surfaced inside [`PhoneComposerMenu`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneTeamState {
    pub enabled: bool,
    pub member_count: usize,
    pub providers: Vec<TeamProviderChoice>,
}

/// Builds the combined native platform menu items for the phone capsule `+` button:
/// Attachments, Team (when composing a new session), Agent & Model options, and (when available)
/// Session folders and Context window sheet triggers.
pub(super) fn phone_menu_items(
    ways: &[Adding],
    takers: &[Taker],
    title: &str,
    options: &[Choosable],
    folders: Option<&str>,
    context: Option<&ContextSnapshot>,
    team: Option<&PhoneTeamState>,
) -> Vec<MenuButtonItem> {
    let mut items = Vec::new();
    if !ways.is_empty() {
        items.push(MenuButtonItem::section(crate::i18n::tr("composer.attach"), add_items(ways)));
    }
    if let Some(team) = team {
        let subtitle = if !team.enabled {
            tr("app.line_team.coordinate_multiple_agents")
        } else if team.member_count == 0 {
            tr("common.auto")
        } else if team.member_count == 1 {
            tr("app.line_team.one_teammate")
        } else {
            tr_args("app.line_team.n_teammates", &[("n", &team.member_count)])
        };
        let mut team_items = vec![
            MenuButtonItem::new(TEAM_TOGGLE_MENU_ID, tr("app.line_team.start_as_a_team"))
                .icon("person.2")
                .svg(Icon::People.bar_symbol())
                .subtitle(subtitle)
                .checked(team.enabled),
        ];
        if team.enabled && !team.providers.is_empty() {
            let add_rows = teammate_add_menu_items(&team.providers, TEAM_ADD_PREFIX);
            team_items.push(
                MenuButtonItem::submenu(tr("app.line_team.add_teammate"), add_rows)
                    .icon("plus")
                    .svg(Icon::Plus.bar_symbol()),
            );
        }
        items.push(MenuButtonItem::section(tr("app.sessions_team.team"), team_items));
    }
    items.extend(agent_items(takers, title, options));
    let mut session_actions = Vec::new();
    if let Some(subtitle) = folders {
        let mut item = MenuButtonItem::new(FOLDERS_MENU_ID, crate::i18n::tr("composer.session_folders"))
            .icon("folder")
            .svg(Icon::Folder.bar_symbol());
        if !subtitle.is_empty() {
            item = item.subtitle(subtitle.to_owned());
        }
        session_actions.push(item);
    }
    if let Some(snap) = context {
        session_actions.push(context_menu_item(snap));
    }
    if !session_actions.is_empty() {
        items.push(MenuButtonItem::section("", session_actions));
    }
    items
}

pub(super) fn phone_menu_spoken(context: Option<&ContextSnapshot>) -> SharedString {
    if let Some(snap) = context
        && let Some(pct) = snap.percent()
        && context_is_high(Some(pct))
    {
        return tr_args("app.line_phone_menu.more_actions_context_pct", &[("pct", &pct)]);
    }
    tr("app.line_phone_menu.more_actions")
}

/// Unified `+` button beside the phone capsule composer. Opens one native platform menu for
/// attachments, agent/model options, and the context compaction sheet, with a quiet status dot
/// when context usage reaches the warning threshold.
pub struct PhoneComposerMenu<
    Ways,
    Add,
    Takers,
    Take,
    PickModel,
    Title,
    All,
    Open,
    Choose,
    Folders,
    OpenFolders,
    Context,
    Compact,
    Team,
    ToggleTeam,
    AddTeamMember,
> {
    pub ways: Ways,
    pub on_add: Add,
    pub takers: Takers,
    pub on_take: Take,
    pub on_pick_model: PickModel,
    pub title: Title,
    pub options: All,
    pub on_open: Open,
    pub on_choose: Choose,
    pub folders: Folders,
    pub on_open_folders: OpenFolders,
    pub context: Context,
    pub on_compact: Compact,
    pub team: Team,
    pub on_toggle_team: ToggleTeam,
    pub on_add_team_member: AddTeamMember,
}

type TakeAgentFn = Stored<Rc<dyn Fn(&SharedString)>>;
type AddTeamMemberFn = Stored<Rc<dyn Fn(TeamMemberPick)>>;
type PickModelFn = Stored<Rc<dyn Fn(&SharedString, &SharedString, &SharedString)>>;
type ChooseOptionFn = Stored<Rc<dyn Fn(&SharedString, &SharedString)>>;
type CompactFn = Stored<Rc<dyn Fn(Option<String>, CompactMode)>>;

struct PhoneComposerMenuInner {
    ways: Memo<Vec<Adding>>,
    on_add: Stored<Rc<dyn Fn(Adding)>>,
    takers: Stored<Rc<dyn Fn() -> Vec<Taker>>>,
    on_take: TakeAgentFn,
    on_pick_model: PickModelFn,
    title: Stored<Rc<dyn Fn() -> SharedString>>,
    options: Stored<Rc<dyn Fn() -> Vec<Choosable>>>,
    on_open: Stored<Rc<dyn Fn()>>,
    on_choose: ChooseOptionFn,
    folders: Stored<Rc<dyn Fn() -> Option<SharedString>>>,
    on_open_folders: Stored<Rc<dyn Fn()>>,
    context: Stored<Rc<dyn Fn() -> Option<ContextSnapshot>>>,
    on_compact: CompactFn,
    team: Stored<Rc<dyn Fn() -> Option<PhoneTeamState>>>,
    on_toggle_team: Stored<Rc<dyn Fn()>>,
    on_add_team_member: AddTeamMemberFn,
}

impl<
    Ways,
    Add,
    Takers,
    Take,
    PickModel,
    Title,
    All,
    Open,
    Choose,
    Folders,
    OpenFolders,
    Context,
    Compact,
    Team,
    ToggleTeam,
    AddTeamMember,
>
    PhoneComposerMenu<
        Ways,
        Add,
        Takers,
        Take,
        PickModel,
        Title,
        All,
        Open,
        Choose,
        Folders,
        OpenFolders,
        Context,
        Compact,
        Team,
        ToggleTeam,
        AddTeamMember,
    >
where
    Ways: Fn() -> Vec<Adding> + 'static,
    Add: Fn(Adding) + Copy + 'static,
    Takers: Fn() -> Vec<Taker> + 'static,
    Take: Fn(&SharedString) + Copy + 'static,
    PickModel: Fn(&SharedString, &SharedString, &SharedString) + Copy + 'static,
    Title: Fn() -> SharedString + 'static,
    All: Fn() -> Vec<Choosable> + 'static,
    Open: Fn() + Copy + 'static,
    Choose: Fn(&SharedString, &SharedString) + Copy + 'static,
    Folders: Fn() -> Option<SharedString> + Copy + 'static,
    OpenFolders: Fn() + Copy + 'static,
    Context: Fn() -> Option<ContextSnapshot> + Copy + 'static,
    Compact: Fn(Option<String>, CompactMode) + Copy + 'static,
    Team: Fn() -> Option<PhoneTeamState> + Copy + 'static,
    ToggleTeam: Fn() + Copy + 'static,
    AddTeamMember: Fn(TeamMemberPick) + Copy + 'static,
{
    pub fn build(self) -> AnyElement {
        let Self {
            ways,
            on_add,
            takers,
            on_take,
            on_pick_model,
            title,
            options,
            on_open,
            on_choose,
            folders,
            on_open_folders,
            context,
            on_compact,
            team,
            on_toggle_team,
            on_add_team_member,
        } = self;
        build_phone_composer_menu(PhoneComposerMenuInner {
            ways: computed(ways),
            on_add: stored(Rc::new(on_add)),
            takers: stored(Rc::new(takers)),
            on_take: stored(Rc::new(on_take)),
            on_pick_model: stored(Rc::new(on_pick_model)),
            title: stored(Rc::new(title)),
            options: stored(Rc::new(options)),
            on_open: stored(Rc::new(on_open)),
            on_choose: stored(Rc::new(on_choose)),
            folders: stored(Rc::new(folders)),
            on_open_folders: stored(Rc::new(on_open_folders)),
            context: stored(Rc::new(context)),
            on_compact: stored(Rc::new(on_compact)),
            team: stored(Rc::new(team)),
            on_toggle_team: stored(Rc::new(on_toggle_team)),
            on_add_team_member: stored(Rc::new(on_add_team_member)),
        })
    }
}

fn build_phone_composer_menu(menu: PhoneComposerMenuInner) -> AnyElement {
    let PhoneComposerMenuInner {
        ways,
        on_add,
        takers,
        on_take,
        on_pick_model,
        title,
        options,
        on_open,
        on_choose,
        folders,
        on_open_folders,
        context,
        on_compact,
        team,
        on_toggle_team,
        on_add_team_member,
    } = menu;
    let on_add = move |way| on_add.get()(way);
    let takers = move || takers.get()();
    let on_take = move |key: &SharedString| on_take.get()(key);
    let title = move || title.get()();
    let options = move || options.get()();
    let on_open = move || on_open.get()();
    let on_choose = move |option: &SharedString, value: &SharedString| on_choose.get()(option, value);
    let folders = move || folders.get()();
    let on_open_folders = move || on_open_folders.get()();
    let context = move || context.get()();
    let on_compact = move |focus, mode| on_compact.get()(focus, mode);
    let team = move || team.get()();
    let on_toggle_team = move || on_toggle_team.get()();
    let on_add_team_member = move |pick: TeamMemberPick| on_add_team_member.get()(pick);
    let sheet_open = signal(false);

    let items = move || {
        untracked(on_open);
        let ways = ways.get();
        let takers = takers();
        let title = title();
        let options = options();
        let folders = folders();
        let snap = context();
        let team_state = team();
        phone_menu_items(&ways, &takers, &title, &options, folders.as_deref(), snap.as_ref(), team_state.as_ref())
    };

    let on_select = move |id: &str| {
        if id == FOLDERS_MENU_ID {
            on_open_folders();
            return;
        }
        if id == CONTEXT_MENU_ID {
            sheet_open.set(true);
            return;
        }
        if id == TEAM_TOGGLE_MENU_ID {
            on_toggle_team();
            return;
        }
        if let Some(encoded) = id.strip_prefix(TEAM_ADD_PREFIX) {
            if let Some(state) = untracked(team)
                && let Some(pick) = decode_teammate_add(&state.providers, encoded)
            {
                on_add_team_member(pick);
            }
            return;
        }
        if let Some(way) = ways.with_untracked(|ways| added(ways, id)) {
            on_add(way);
            return;
        }
        match picked(id) {
            Some(Picked::Agent(key)) => on_take(&key),
            Some(Picked::Model { agent, option, model }) => on_pick_model.get()(&agent, &option, &model),
            Some(Picked::Choice(option, value)) => on_choose(&option, &value),
            None => {}
        }
    };

    let spoken = move || phone_menu_spoken(context().as_ref());
    let alert_dot = move || {
        context_alert_color(context().and_then(|snap| snap.percent()))
            .or_else(|| team().is_some_and(|t| t.enabled).then(|| ink(Ink::Live)))
    };
    let trigger = capsule_plus_button(spoken, alert_dot);
    let menu = system_menu(spoken, items, on_select, trigger);

    let snapshot_for_sheet = move || {
        context().unwrap_or(ContextSnapshot {
            used: 0,
            size: 0,
            cost_micro: None,
            currency: None,
            tokens: None,
            compactions: 0,
            working: false,
        })
    };

    view().flex_shrink_0().child(menu).child(context_sheet(snapshot_for_sheet, sheet_open, on_compact)).into_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Pick;

    fn pick(key: &str, name: &str) -> Pick {
        Pick { key: key.to_owned().into(), name: name.to_owned().into(), about: SharedString::default() }
    }

    #[test]
    fn phone_menu_combines_attachments_agent_options_and_context_in_order() {
        let ways = vec![Adding::Photos, Adding::Files];
        let takers = vec![
            Taker {
                key: "agy".into(),
                name: "Antigravity".into(),
                chosen: true,
                interrupts: false,
                host: None,
                quota: None,
                quota_note: SharedString::default(),
                model_option: "model".into(),
                models: Vec::new(),
            },
            Taker {
                key: "claude".into(),
                name: "Claude Code".into(),
                chosen: false,
                interrupts: false,
                host: None,
                quota: None,
                quota_note: SharedString::default(),
                model_option: "model".into(),
                models: Vec::new(),
            },
        ];
        let options = vec![
            Choosable {
                key: "model".into(),
                name: "Model".into(),
                category: "model".into(),
                says: "Gemini 4 Neon".into(),
                own: false,
                default_value: "neon".into(),
                choices: vec![pick("neon", "Gemini 4 Neon")],
                chosen: "neon".into(),
            },
            Choosable {
                key: "mode".into(),
                name: "Mode".into(),
                category: "mode".into(),
                says: "Auto".into(),
                own: false,
                default_value: "auto".into(),
                choices: vec![pick("auto", "Auto"), pick("plan", "Plan")],
                chosen: "auto".into(),
            },
        ];
        let snap = ContextSnapshot {
            used: 48_000,
            size: 200_000,
            cost_micro: None,
            currency: None,
            tokens: None,
            compactions: 0,
            working: false,
        };

        let items = phone_menu_items(&ways, &takers, "For this session", &options, Some("115"), Some(&snap), None);
        assert_eq!(items.len(), 4, "expected Attach, Which agent, For this session, and Session actions sections");
        assert_eq!(items[0].label, "Attach");
        assert_eq!(items[1].label, "Which agent");
        assert_eq!(items[1].items[0].subtitle.as_deref(), Some("Gemini 4 Neon"));
        assert_eq!(items[1].items[0].icon.as_deref(), Some("checkmark"));
        assert_eq!(items[1].items[0].items.len(), 1);
        assert_eq!(items[2].label, "For this session");
        assert_eq!(items[2].items.len(), 1, "Model folds into Antigravity so only non-model settings remain");
        assert_eq!(items[2].items[0].label, "Mode");
        assert_eq!(items[3].items.len(), 2);
        assert_eq!(items[3].items[0].id, FOLDERS_MENU_ID);
        assert_eq!(items[3].items[0].subtitle.as_deref(), Some("115"));
        assert!(items[3].items[0].svg.as_deref().is_some_and(|s| s.starts_with("<svg ")));
        assert_eq!(items[3].items[1].id, CONTEXT_MENU_ID);
        assert!(items[3].items[1].subtitle.as_deref().is_some_and(|s| s.starts_with("24%")));
        assert!(items[3].items[1].svg.as_deref().is_some_and(|s| s.starts_with("<svg ")));
    }

    #[test]
    fn phone_menu_attach_includes_remote_computer_row_with_style_a_labels() {
        let ways =
            vec![Adding::Photos, Adding::DeviceFiles("On this iPhone".into()), Adding::Computer("RockyMac".into())];
        let items = phone_menu_items(&ways, &[], "For this session", &[], None, None, None);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "Attach");
        let attach = &items[0].items;
        assert_eq!(attach.len(), 3);
        assert_eq!(attach[0].label, "Photos and videos");
        assert_eq!(attach[1].label, "On this iPhone");
        assert_eq!(attach[2].label, "From RockyMac\u{2026}");
        assert_eq!(attach[2].icon.as_deref(), Some("desktopcomputer"));
        assert!(
            attach.iter().all(|item| item.svg.as_deref().is_some_and(|s| s.starts_with("<svg "))),
            "every attach menu item should carry an inline SVG icon for Android"
        );
        assert_eq!(added(&ways, &attach[1].id), Some(Adding::DeviceFiles("On this iPhone".into())));
        assert_eq!(added(&ways, &attach[2].id), Some(Adding::Computer("RockyMac".into())));
    }

    #[test]
    fn phone_menu_includes_team_toggle_and_add_teammate_submenu_when_enabled() {
        use super::super::composer::TeamProviderHost;
        let providers = vec![TeamProviderChoice {
            agent_id: "claude-agent-acp".into(),
            agent_name: "Claude Code".into(),
            hosts: vec![
                TeamProviderHost {
                    computer: None,
                    computer_label: "RockyMac".into(),
                    models: vec![pick("sonnet", "Sonnet"), pick("opus", "Opus")],
                    default_model: "sonnet".into(),
                    default_model_name: "Sonnet".into(),
                    efforts: vec![pick("medium", "Medium"), pick("high", "High")],
                    default_effort: "high".into(),
                    default_effort_name: "High".into(),
                    quota_note: SharedString::default(),
                },
                TeamProviderHost {
                    computer: Some("ROCKYPC".into()),
                    computer_label: "ROCKYPC".into(),
                    models: vec![pick("sonnet", "Sonnet")],
                    default_model: "sonnet".into(),
                    default_model_name: "Sonnet".into(),
                    efforts: Vec::new(),
                    default_effort: SharedString::default(),
                    default_effort_name: SharedString::default(),
                    quota_note: SharedString::default(),
                },
            ],
        }];
        let one = PhoneTeamState { enabled: true, member_count: 1, providers: providers.clone() };
        let items = phone_menu_items(&[Adding::Files], &[], "For this session", &[], None, None, Some(&one));
        let team_sec = items.iter().find(|s| s.label == "Team").expect("Team section");
        assert_eq!(team_sec.items.len(), 2);
        assert_eq!(team_sec.items[0].id, TEAM_TOGGLE_MENU_ID);
        assert_eq!(team_sec.items[0].checked, Some(true));
        assert_eq!(team_sec.items[0].subtitle.as_deref(), Some("1 teammate"));
        // Multi-computer provider exposes per-computer sections with models inside.
        let claude_sub = &team_sec.items[1].items[0];
        assert_eq!(claude_sub.items.len(), 2);
        assert_eq!(claude_sub.items[0].label, "RockyMac");
        assert_eq!(claude_sub.items[1].label, "ROCKYPC");
        let opus_id = claude_sub.items[0].items[1].id.strip_prefix(TEAM_ADD_PREFIX).unwrap();
        let decoded = decode_teammate_add(&providers, opus_id).expect("decoded pick");
        assert_eq!(decoded.agent_id, "claude-agent-acp");
        assert_eq!(decoded.model.as_deref(), Some("opus"));
        assert_eq!(decoded.effort.as_deref(), Some("high"));
        assert_eq!(decoded.computer, None);

        let two = PhoneTeamState { enabled: true, member_count: 2, providers };
        let items_two = phone_menu_items(&[Adding::Files], &[], "For this session", &[], None, None, Some(&two));
        let team_sec_two = items_two.iter().find(|s| s.label == "Team").expect("Team section");
        assert_eq!(team_sec_two.items[0].subtitle.as_deref(), Some("2 teammates"));
    }
}
