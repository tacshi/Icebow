//! macOS Dock icon menu built from Icebow's live session and host state.

use std::path::PathBuf;

use icebow_proto::{KeepAwake, SessionId};
use nsh_core::element::desktop::MenuItem;

use super::tray::{TraySession, TrayState};

pub(super) const MAX_DOCK_SESSIONS: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DockSnapshot {
    pub(super) sessions: Vec<TraySession>,
    pub(super) keep_awake: KeepAwake,
    pub(super) keep_display_awake: bool,
    pub(super) has_own_host: bool,
}

impl DockSnapshot {
    pub(super) fn from_tray(state: &TrayState) -> Self {
        Self {
            sessions: state.sessions.iter().take(MAX_DOCK_SESSIONS).cloned().collect(),
            keep_awake: state.keep_awake,
            keep_display_awake: state.keep_display_awake,
            has_own_host: state.has_own_host,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DockAction {
    OpenSession { host_home: PathBuf, id: SessionId },
    NewSession,
    SetKeepAwake(KeepAwake),
    SetKeepDisplayAwake(bool),
    OpenSettings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DockEntry {
    Action { label: String, checked: Option<bool>, disabled: bool, action: DockAction },
    Separator,
    Submenu { label: String, items: Vec<DockEntry> },
}

fn keep_awake_label(mode: KeepAwake) -> String {
    match mode {
        KeepAwake::Off => crate::i18n::tr_string("settings.general.keep_awake.off"),
        KeepAwake::WhileBusy => crate::i18n::tr_string("settings.general.keep_awake.while_busy"),
        KeepAwake::Always => crate::i18n::tr_string("settings.general.keep_awake.always"),
    }
}

pub(super) fn menu_entries(state: &DockSnapshot) -> Vec<DockEntry> {
    let mut entries = Vec::new();

    for session in state.sessions.iter().take(MAX_DOCK_SESSIONS) {
        entries.push(DockEntry::Action {
            label: format!("{} \u{00b7} {}", session.title, session.detail),
            checked: None,
            disabled: false,
            action: DockAction::OpenSession { host_home: session.host_home.clone(), id: session.id.clone() },
        });
    }

    if !state.sessions.is_empty() {
        entries.push(DockEntry::Separator);
    }

    entries.push(DockEntry::Action {
        label: crate::i18n::tr_string("dock.new_session"),
        checked: None,
        disabled: false,
        action: DockAction::NewSession,
    });

    if state.has_own_host {
        let mut keep_awake_items: Vec<DockEntry> = [KeepAwake::Off, KeepAwake::WhileBusy, KeepAwake::Always]
            .into_iter()
            .map(|mode| DockEntry::Action {
                label: keep_awake_label(mode),
                checked: Some(state.keep_awake == mode),
                disabled: false,
                action: DockAction::SetKeepAwake(mode),
            })
            .collect();
        keep_awake_items.push(DockEntry::Separator);
        keep_awake_items.push(DockEntry::Action {
            label: crate::i18n::tr_string("settings.general.keep_display_awake.title"),
            checked: Some(state.keep_display_awake),
            disabled: state.keep_awake == KeepAwake::Off,
            action: DockAction::SetKeepDisplayAwake(!state.keep_display_awake),
        });
        entries.push(DockEntry::Submenu { label: crate::i18n::tr_string("dock.keep_awake"), items: keep_awake_items });
    }

    entries.push(DockEntry::Action {
        label: crate::i18n::tr_string("tray.settings"),
        checked: None,
        disabled: false,
        action: DockAction::OpenSettings,
    });

    entries
}

fn into_menu_items(entries: Vec<DockEntry>, dispatch: impl Fn(DockAction) + Copy + 'static) -> Vec<MenuItem> {
    entries
        .into_iter()
        .map(|entry| match entry {
            DockEntry::Separator => MenuItem::separator(),
            DockEntry::Action { label, checked, disabled, action } => {
                let mut item = MenuItem::new(label).on_select(move || dispatch(action.clone()));
                if let Some(checked) = checked {
                    item = item.checked(checked);
                }
                if disabled {
                    item = item.disabled(true);
                }
                item
            }
            DockEntry::Submenu { label, items } => MenuItem::submenu(label, into_menu_items(items, dispatch)),
        })
        .collect()
}

pub(super) fn build_menu(state: &DockSnapshot, dispatch: impl Fn(DockAction) + Copy + 'static) -> Vec<MenuItem> {
    into_menu_items(menu_entries(state), dispatch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presence::tray::TrayTone;

    fn sample_session(id: &str, title: &str, detail: &str, attention: bool) -> TraySession {
        TraySession {
            host_home: PathBuf::from("/tmp/host"),
            id: SessionId(id.into()),
            title: title.into(),
            detail: detail.into(),
            attention,
        }
    }

    fn sample_tray_state(
        sessions: Vec<TraySession>,
        keep_awake: KeepAwake,
        keep_display_awake: bool,
        has_own_host: bool,
    ) -> TrayState {
        TrayState {
            visible: false,
            tone: TrayTone::Idle,
            header: "Studio Mac \u{00b7} Ready".into(),
            sessions,
            quotas: Vec::new(),
            keep_awake,
            keep_display_awake,
            has_own_host,
            locale: "en".into(),
            labels: crate::presence::tray::TrayLabels::current(keep_awake, keep_display_awake),
        }
    }

    #[test]
    fn dock_menu_includes_sessions_separator_keep_awake_and_core_actions() {
        let state = sample_tray_state(
            vec![
                sample_session("w1", "Fix auth", "Needs approval", true),
                sample_session("w2", "Build app", "Running", false),
            ],
            KeepAwake::WhileBusy,
            true,
            true,
        );
        let snapshot = DockSnapshot::from_tray(&state);
        let entries = menu_entries(&snapshot);

        assert_eq!(entries.len(), 6);
        assert_eq!(
            entries[0],
            DockEntry::Action {
                label: "Fix auth \u{00b7} Needs approval".into(),
                checked: None,
                disabled: false,
                action: DockAction::OpenSession { host_home: PathBuf::from("/tmp/host"), id: SessionId("w1".into()) },
            }
        );
        assert_eq!(
            entries[1],
            DockEntry::Action {
                label: "Build app \u{00b7} Running".into(),
                checked: None,
                disabled: false,
                action: DockAction::OpenSession { host_home: PathBuf::from("/tmp/host"), id: SessionId("w2".into()) },
            }
        );
        assert_eq!(entries[2], DockEntry::Separator);
        assert_eq!(
            entries[3],
            DockEntry::Action {
                label: "New Session".into(),
                checked: None,
                disabled: false,
                action: DockAction::NewSession,
            }
        );
        assert_eq!(
            entries[4],
            DockEntry::Submenu {
                label: "Keep Awake".into(),
                items: vec![
                    DockEntry::Action {
                        label: "Off".into(),
                        checked: Some(false),
                        disabled: false,
                        action: DockAction::SetKeepAwake(KeepAwake::Off),
                    },
                    DockEntry::Action {
                        label: "While busy".into(),
                        checked: Some(true),
                        disabled: false,
                        action: DockAction::SetKeepAwake(KeepAwake::WhileBusy),
                    },
                    DockEntry::Action {
                        label: "Always".into(),
                        checked: Some(false),
                        disabled: false,
                        action: DockAction::SetKeepAwake(KeepAwake::Always),
                    },
                    DockEntry::Separator,
                    DockEntry::Action {
                        label: "Keep display awake".into(),
                        checked: Some(true),
                        disabled: false,
                        action: DockAction::SetKeepDisplayAwake(false),
                    },
                ],
            }
        );
        assert_eq!(
            entries[5],
            DockEntry::Action {
                label: "Settings\u{2026}".into(),
                checked: None,
                disabled: false,
                action: DockAction::OpenSettings,
            }
        );

        let items = build_menu(&snapshot, |_| {});
        assert_eq!(items.len(), 6);
        let rendered = format!("{items:?}");
        assert!(rendered.contains("Fix auth \u{00b7} Needs approval"));
        assert!(rendered.contains("Separator"));
        assert!(rendered.contains("New Session"));
        assert!(rendered.contains("Keep Awake"));
        assert!(rendered.contains("Keep display awake"));
        assert!(rendered.contains("Settings\u{2026}"));
    }

    #[test]
    fn dock_menu_disables_keep_display_awake_when_keep_awake_is_off() {
        let off = DockSnapshot::from_tray(&sample_tray_state(Vec::new(), KeepAwake::Off, true, true));
        let entries = menu_entries(&off);
        let DockEntry::Submenu { items, .. } = &entries[1] else {
            panic!("expected Keep Awake submenu");
        };
        assert_eq!(
            items.last(),
            Some(&DockEntry::Action {
                label: "Keep display awake".into(),
                checked: Some(true),
                disabled: true,
                action: DockAction::SetKeepDisplayAwake(false),
            })
        );
    }

    #[test]
    fn dock_menu_caps_sessions_and_omits_separator_and_keep_awake_when_absent() {
        let many: Vec<TraySession> =
            (0..8).map(|i| sample_session(&format!("w{i}"), &format!("Task {i}"), "Running", false)).collect();
        let capped = DockSnapshot::from_tray(&sample_tray_state(many, KeepAwake::Off, false, true));
        assert_eq!(capped.sessions.len(), MAX_DOCK_SESSIONS);
        let entries = menu_entries(&capped);
        assert_eq!(entries.len(), MAX_DOCK_SESSIONS + 4);
        assert_eq!(entries[MAX_DOCK_SESSIONS], DockEntry::Separator);

        let empty = DockSnapshot::from_tray(&sample_tray_state(Vec::new(), KeepAwake::Off, false, false));
        let entries = menu_entries(&empty);
        assert_eq!(
            entries,
            vec![
                DockEntry::Action {
                    label: "New Session".into(),
                    checked: None,
                    disabled: false,
                    action: DockAction::NewSession,
                },
                DockEntry::Action {
                    label: "Settings\u{2026}".into(),
                    checked: None,
                    disabled: false,
                    action: DockAction::OpenSettings,
                },
            ]
        );
    }
}
