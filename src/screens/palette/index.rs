//! Pre-lowercased, pre-sorted palette search index rebuilt only when hosts, sessions, or projects
//! change rather than on every keystroke.

use super::*;

fn copy_match_tier_lower(q: &str, tokens: &[&str], name: &str, computer: &str, path: &str) -> Option<u8> {
    if tokens.is_empty() {
        return Some(0);
    }
    if tokens.iter().all(|t| name.contains(t) || computer.contains(t)) {
        let hits_name = tokens.iter().any(|t| name.contains(t));
        if hits_name && (name == q || tokens.iter().any(|t| name.starts_with(t))) {
            return Some(0);
        }
        if hits_name {
            return Some(1);
        }
        return Some(2);
    }
    if tokens.iter().all(|t| name.contains(t) || computer.contains(t) || path.contains(t)) {
        return Some(3);
    }
    None
}

#[derive(PartialEq)]
struct IndexedProject {
    entry: ProjectEntry,
    name_lc: String,
    computer_lc: String,
    path_lc: String,
    alternates_lc: Vec<(String, String, String)>,
}

impl IndexedProject {
    fn new(entry: ProjectEntry) -> Self {
        let name_lc = entry.name.to_lowercase();
        let computer_lc = entry.computer.to_lowercase();
        let path_lc = entry.path.to_lowercase();
        let alternates_lc = entry
            .alternates
            .iter()
            .map(|a| (a.name.to_lowercase(), a.computer.to_lowercase(), a.path.to_lowercase()))
            .collect();
        Self { entry, name_lc, computer_lc, path_lc, alternates_lc }
    }

    fn match_query<'a>(&'a self, q: &str, tokens: &[&str]) -> Option<(u8, MatchedProject<'a>)> {
        if tokens.is_empty() {
            return Some((
                0,
                MatchedProject {
                    host_idx: self.entry.host_idx,
                    id: &self.entry.id,
                    name: &self.entry.name,
                    path: &self.entry.path,
                    computer: &self.entry.computer,
                    other_computers: self.entry.alternates.len(),
                },
            ));
        }
        let primary_tier = copy_match_tier_lower(q, tokens, &self.name_lc, &self.computer_lc, &self.path_lc);
        let best_alt = self
            .entry
            .alternates
            .iter()
            .zip(self.alternates_lc.iter())
            .filter_map(|(alt, (n, c, p))| copy_match_tier_lower(q, tokens, n, c, p).map(|tier| (tier, alt)))
            .min_by_key(|(tier, _)| *tier);
        match (primary_tier, best_alt) {
            (Some(p_tier), Some((a_tier, alt))) if a_tier < p_tier => Some((
                a_tier,
                MatchedProject {
                    host_idx: alt.host_idx,
                    id: &alt.id,
                    name: &alt.name,
                    path: &alt.path,
                    computer: &alt.computer,
                    other_computers: 0,
                },
            )),
            (Some(p_tier), _) => Some((
                p_tier,
                MatchedProject {
                    host_idx: self.entry.host_idx,
                    id: &self.entry.id,
                    name: &self.entry.name,
                    path: &self.entry.path,
                    computer: &self.entry.computer,
                    other_computers: self.entry.alternates.len(),
                },
            )),
            (None, Some((a_tier, alt))) => Some((
                a_tier,
                MatchedProject {
                    host_idx: alt.host_idx,
                    id: &alt.id,
                    name: &alt.name,
                    path: &alt.path,
                    computer: &alt.computer,
                    other_computers: 0,
                },
            )),
            (None, None) => None,
        }
    }
}

#[derive(PartialEq)]
struct IndexedSession {
    row: SessionRow,
    /// Single pre-lowercased haystack joining all searchable fields separated by `\0`.
    search_blob: String,
}

impl IndexedSession {
    fn new(row: SessionRow, sched_label_lc: &str, chat_label_lc: &str) -> Self {
        let mut blob = String::with_capacity(row.title.len() + row.id.0.len() + row.computer.len() + 32);
        blob.push_str(&row.title.to_lowercase());
        blob.push('\0');
        blob.push_str(&row.id.0.to_lowercase());
        blob.push('\0');
        if let Some(folder) = row.folder.as_deref() {
            blob.push_str(&folder.to_lowercase());
        } else if let Some(plugin) = row.plugin.as_ref() {
            blob.push_str(&plugin.name.to_lowercase());
        } else if row.scheduled {
            blob.push_str(sched_label_lc);
        } else {
            blob.push_str(chat_label_lc);
        }
        blob.push('\0');
        blob.push_str(&row.computer.to_lowercase());
        if let Some(plugin) = row.plugin.as_ref() {
            blob.push('\0');
            blob.push_str(&plugin.id.to_lowercase());
            blob.push('\0');
            blob.push_str(&plugin.name.to_lowercase());
        }
        if row.scheduled {
            blob.push_str("\0scheduled schedule\0");
            blob.push_str(sched_label_lc);
        }
        if !row.schedule_title.is_empty() {
            blob.push('\0');
            blob.push_str(&row.schedule_title.to_lowercase());
        }
        Self { row, search_blob: blob }
    }
}

/// Pre-lowercased, pre-sorted palette search index rebuilt only when hosts/sessions/projects
/// change, avoiding O(N) session cloning and ~9,000 `.to_lowercase()` allocations per keystroke.
#[derive(PartialEq)]
pub(super) struct PaletteIndex {
    projects: Vec<IndexedProject>,
    cloud_repos: Vec<CloudRepoPaletteRow>,
    sessions: Vec<IndexedSession>,
    rex_panes: Vec<RexPaletteRow>,
    dock_items: Vec<DockPaletteRow>,
    screens: Vec<ScreenPaletteRow>,
    open_results: SessionResults,
    pub(super) hosts: Vec<Host>,
}

impl PaletteIndex {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build(
        projects: Vec<ProjectEntry>,
        cloud_repos: Vec<CloudRepoPaletteRow>,
        mut sessions: Vec<SessionRow>,
        rex_panes: Vec<RexPaletteRow>,
        dock_items: Vec<DockPaletteRow>,
        screens: Vec<ScreenPaletteRow>,
        open_results: SessionResults,
        hosts: Vec<Host>,
    ) -> Self {
        sessions
            .sort_by_key(|row| (session_rank(row.state, row.archived, row.pinned), std::cmp::Reverse(row.updated_ms)));
        let sched_lc = tr_string("app.session_row.scheduled").to_lowercase();
        let chat_lc = tr_string("app.session_row.chat").to_lowercase();
        let indexed_sessions = sessions.into_iter().map(|row| IndexedSession::new(row, &sched_lc, &chat_lc)).collect();
        let indexed_projects = projects.into_iter().map(IndexedProject::new).collect();
        Self {
            projects: indexed_projects,
            cloud_repos,
            sessions: indexed_sessions,
            rex_panes,
            dock_items,
            screens,
            open_results,
            hosts,
        }
    }

    pub(super) fn search(&self, mode: Mode, query: &str, cloud_first: bool) -> PaletteView {
        let trimmed = query.trim();
        let q_lower = trimmed.to_lowercase();
        let tokens: Vec<&str> = q_lower.split_whitespace().collect();

        let mut matched_repos: Vec<(u8, MatchedProject<'_>)> =
            self.projects.iter().filter_map(|p| p.match_query(&q_lower, &tokens)).collect();
        if !tokens.is_empty() {
            matched_repos.sort_by_key(|(tier, _)| *tier);
        }

        if mode == Mode::Repos {
            let local_entries: Vec<Entry> = matched_repos.iter().map(|(_, p)| project_entry(p)).collect();
            let cloud_entries: Vec<Entry> =
                self.cloud_repos.iter().filter(|row| cloud_repo_matches(trimmed, row)).map(cloud_repo_entry).collect();
            let mut entries = Vec::with_capacity(local_entries.len() + cloud_entries.len());
            if cloud_first {
                entries.extend(cloud_entries);
                entries.extend(local_entries);
            } else {
                entries.extend(local_entries);
                entries.extend(cloud_entries);
            }
            if trimmed.is_empty() {
                for (pos, entry) in entries.iter_mut().take(QUICK_KEYS).enumerate() {
                    entry.shortcut = quick_shortcut(pos);
                }
            }
            return PaletteView {
                entries,
                total_sessions: 0,
                total_repos: self.projects.len() + self.cloud_repos.len(),
            };
        }

        let total_sessions = self.sessions.len();
        let total_repos = self.projects.len();
        let session_cap = if trimmed.is_empty() { EMPTY_SESSIONS_CAP } else { SEARCH_SESSIONS_CAP };
        let repo_cap = if trimmed.is_empty() { EMPTY_REPOS_CAP } else { SEARCH_REPOS_CAP };
        let repo_name_matched = !trimmed.is_empty() && matched_repos.iter().any(|(tier, _)| *tier <= 1);

        let mut session_entries: Vec<Entry> = self
            .sessions
            .iter()
            .filter(|item| tokens.is_empty() || tokens.iter().all(|t| item.search_blob.contains(t)))
            .take(session_cap)
            .map(|item| session_entry(&item.row))
            .collect();
        let mut repos: Vec<Entry> = matched_repos.iter().take(repo_cap).map(|(_, p)| project_entry(p)).collect();
        let mut cloud_entries: Vec<Entry> = if trimmed.is_empty() {
            Vec::new()
        } else {
            self.cloud_repos
                .iter()
                .filter(|row| cloud_repo_matches(trimmed, row))
                .take(SEARCH_REPOS_CAP)
                .map(cloud_repo_entry)
                .collect()
        };
        let mut rex_entries: Vec<Entry> = if trimmed.is_empty() {
            self.rex_panes.iter().filter(|item| item.row.needs_attention()).take(EMPTY_REX_CAP).map(rex_entry).collect()
        } else {
            self.rex_panes
                .iter()
                .filter(|item| rex_matches_query(trimmed, item))
                .take(SEARCH_REX_CAP)
                .map(rex_entry)
                .collect()
        };

        let rex_prioritized = if trimmed.is_empty() {
            !rex_entries.is_empty()
        } else {
            tokens.contains(&"rex")
                || rex_entries.iter().any(|e| matches!(e.kind, EntryKind::RexPane { blocked: true, .. }))
        };

        let mut entries =
            Vec::with_capacity(rex_entries.len() + session_entries.len() + repos.len() + cloud_entries.len() + 1);
        if repo_name_matched {
            entries.append(&mut repos);
            entries.append(&mut cloud_entries);
            if rex_prioritized {
                entries.append(&mut rex_entries);
                entries.append(&mut session_entries);
            } else {
                entries.append(&mut session_entries);
                entries.append(&mut rex_entries);
            }
        } else if rex_prioritized {
            entries.append(&mut rex_entries);
            entries.append(&mut session_entries);
            entries.append(&mut repos);
            entries.append(&mut cloud_entries);
        } else {
            entries.append(&mut session_entries);
            entries.append(&mut repos);
            entries.append(&mut cloud_entries);
            entries.append(&mut rex_entries);
        }

        if trimmed.is_empty() {
            for (pos, entry) in entries.iter_mut().take(QUICK_KEYS).enumerate() {
                entry.shortcut = quick_shortcut(pos);
            }
        } else {
            let matching_sidecars: Vec<Entry> = self
                .open_results
                .sidecars
                .iter()
                .filter(|item| sidecar_matches_query(trimmed, item))
                .map(sidecar_entry)
                .collect();
            entries.extend(matching_sidecars);
            entries.extend(matching_screens(trimmed, &self.screens));
            entries.extend(matching_dock(trimmed, &self.dock_items));
            entries.push(Entry {
                key: format!("create:{trimmed}"),
                title: tr_args_string("app.screens_palette.start_session_trimmed", &[("trimmed", &trimmed)]),
                subtitle: tr_string("app.screens_palette.send_to_the_line_on_the_current_computer"),
                shortcut: "\u{21a9}",
                emblem: Icon::Compose.into(),
                kind: EntryKind::CreateSession(trimmed.to_owned()),
            });
        }

        PaletteView { entries, total_sessions, total_repos }
    }
}
