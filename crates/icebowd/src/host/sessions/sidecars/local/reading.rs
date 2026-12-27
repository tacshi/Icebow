//! What a sidecar reads of its main session: its latest reply and history, and the diff and files of
//! its live workspace.

use super::*;

/// Maximum bytes of unified `git diff` returned by `read_main_diff` before truncating.
const MAX_READ_MAIN_DIFF_BYTES: usize = 120_000;

impl Sessions {
    /// Reads the latest reply (and optional conversation history) of the parent Main session for
    /// a bound sidecar (backing MCP `read_main`).
    pub(in crate::host::sessions::sidecars) fn read_main(
        &self,
        child: &SessionId,
        include_history: bool,
    ) -> Result<Value> {
        let binding = Self::sidecar_binding_by_child(&self.shared, child)?;
        let (parent, sidecar_handle) = {
            let child_summary = self.store().summary(child)?;
            let from_meta = child_summary.and_then(|s| s.role.map(|r| (r.parent, Some(r.handle))));
            match (from_meta, &binding) {
                (Some((p, h)), _) => (p, h),
                (None, Some(b)) => (b.parent.clone(), None),
                (None, None) => {
                    return Ok(json!({
                        "found": false,
                        "message": "This session is not a sidecar bound to a main session.",
                    }));
                }
            }
        };
        self.read_main_direct(&parent, sidecar_handle.as_deref(), binding.as_ref(), include_history)
    }

    pub(in crate::host::sessions::sidecars) fn read_main_direct(
        &self,
        parent: &SessionId,
        sidecar_handle: Option<&str>,
        binding: Option<&SidecarBinding>,
        include_history: bool,
    ) -> Result<Value> {
        let (summary, opening, conversation) = {
            let store = self.store();
            let summary = store.summary(parent)?;
            let opening = if summary.is_some() { store.opening(parent).map(|(t, _)| t).ok() } else { None };
            let conversation = if summary.is_some() { store.conversation(parent)? } else { Vec::new() };
            (summary, opening, conversation)
        };
        let Some(summary) = summary else {
            return Ok(json!({
                "found": false,
                "session": parent.0,
                "message": format!("Main session {} is no longer available.", parent.0),
            }));
        };

        let latest_seq = conversation.last().map_or(0, |t| t.seq.0);
        let latest = conversation.iter().rev().find_map(|timed| match &timed.item {
            Item::Message { text, .. } if !text.trim().is_empty() => Some(text.trim().to_owned()),
            Item::Proposal { text } if !text.trim().is_empty() => Some(text.trim().to_owned()),
            _ => None,
        });

        let mut result = json!({
            "found": true,
            "session": parent.0,
            "title": summary.title,
            "agent": summary.agent,
            "state": format!("{:?}", summary.state).to_lowercase(),
            "says": summary.says,
            "turns": summary.turns,
            "latest_seq": latest_seq,
            "latest": latest.as_deref().map(|t| truncate_chars(t, MAX_SIDECAR_INJECT_CHARS)).unwrap_or_default(),
        });

        if include_history {
            result["history"] = Value::Array(build_main_history_entries(
                opening.as_deref(),
                summary.turns,
                &conversation,
                sidecar_handle,
            ));
        }

        if let Some(b) = binding
            && latest_seq > b.parent_seen_seq
        {
            let _ = Self::update_sidecar_sync(&self.shared, &b.parent, &b.role, latest_seq, None, None);
        }
        Ok(result)
    }

    /// Resolves the local parent session ID for a local sidecar `child`.
    pub(in crate::host::sessions::sidecars) fn resolve_local_sidecar_parent(
        &self,
        child: &SessionId,
    ) -> Result<Option<SessionId>> {
        if let Some(summary) = self.store().summary(child)?
            && let Some(role) = summary.role
        {
            return Ok(Some(role.parent));
        }
        Ok(Self::sidecar_binding_by_child(&self.shared, child)?.map(|b| b.parent))
    }

    /// Reads the live workspace diff (branch commits + uncommitted + untracked changes) for
    /// `parent` directly on this host (backing MCP `read_main_diff`).
    pub(in crate::host::sessions::sidecars) async fn read_main_diff_direct(
        &self,
        parent: &SessionId,
        file: Option<String>,
        project: Option<u32>,
        turn: Option<u64>,
    ) -> Result<Value> {
        if self.store().summary(parent)?.is_none() {
            return Ok(json!({
                "found": false,
                "session": parent.0,
                "message": format!("Main session {} is no longer available.", parent.0),
            }));
        }
        if let Some(turn_no) = turn {
            let mut val = self.results.patched(parent, Some(turn_no), false, project, file).await?;
            val["found"] = json!(true);
            return Ok(val);
        }
        let folders = self.folders(parent)?;
        let session_befores = self.session_earliest_befores(parent);
        let parent_id = parent.0.clone();
        tokio::task::spawn_blocking(move || -> Result<Value> {
            let mut repo_entries = Vec::new();
            for (pos, folder) in folders.iter().enumerate() {
                let pos_u32 = pos as u32;
                if let Some(want_pos) = project
                    && want_pos != pos_u32
                {
                    continue;
                }
                if !files::is_repository(folder) {
                    continue;
                }
                let name = folder
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| folder.display().to_string());
                let branch = files::git_output(folder, &["symbolic-ref", "--short", "HEAD"]);
                let head = files::git_output(folder, &["rev-parse", "HEAD"]);
                let session_before = session_befores.get(folder).map(String::as_str);
                let (diff_base, branch_base) = resolve_repo_diff_base(folder, session_before);
                let base_ref = diff_base.as_deref().unwrap_or("HEAD");
                let commits: Vec<String> = branch_base
                    .as_deref()
                    .and_then(|base| {
                        let range = format!("{base}..HEAD");
                        let max_arg = format!("-n{MAX_DIFF_LOG_COMMITS}");
                        files::git_output(folder, &["log", "--oneline", &max_arg, &range])
                    })
                    .map(|log| log.lines().map(str::to_owned).collect())
                    .unwrap_or_default();
                let status = files::git_output(folder, &["status", "--short"]).unwrap_or_default();

                // Gather changed files (tracked diffs from `base_ref` to working tree + untracked).
                let mut changed_files: Vec<Value> = Vec::new();
                if let Some(name_status) =
                    files::git_output(folder, &["diff", "--no-renames", "--name-status", base_ref])
                {
                    let mut numstats = std::collections::HashMap::<String, (Option<u32>, Option<u32>)>::new();
                    if let Some(ns) = files::git_output(folder, &["diff", "--no-renames", "--numstat", base_ref]) {
                        for line in ns.lines() {
                            let mut parts = line.splitn(3, '\t');
                            if let (Some(a), Some(r), Some(p)) = (parts.next(), parts.next(), parts.next()) {
                                numstats.insert(p.to_owned(), (a.parse().ok(), r.parse().ok()));
                            }
                        }
                    }
                    for line in name_status.lines() {
                        let mut parts = line.splitn(2, '\t');
                        let (Some(code), Some(path)) = (parts.next(), parts.next()) else { continue };
                        let kind = match code.chars().next().unwrap_or('M') {
                            'A' => "added",
                            'D' => "removed",
                            _ => "changed",
                        };
                        let (added, removed) = numstats.get(path).copied().unwrap_or((None, None));
                        changed_files.push(json!({
                            "path": path,
                            "kind": kind,
                            "added": added,
                            "removed": removed,
                        }));
                    }
                }
                if let Some(untracked) = files::git_output(folder, &["ls-files", "--others", "--exclude-standard"]) {
                    for path in untracked.lines().map(str::trim).filter(|p| !p.is_empty()) {
                        changed_files.push(json!({
                            "path": path,
                            "kind": "untracked",
                        }));
                    }
                }

                let (diff_text, truncated) = if let Some(ref only_file) = file {
                    let tracked = files::git_output(
                        folder,
                        &[
                            "diff",
                            "--no-renames",
                            "--no-color",
                            "--no-ext-diff",
                            "--no-textconv",
                            "--unified=3",
                            base_ref,
                            "--",
                            only_file.as_str(),
                        ],
                    );
                    if let Some(diff) = tracked {
                        if diff.len() > MAX_READ_MAIN_DIFF_BYTES {
                            (truncate_chars(&diff, MAX_READ_MAIN_DIFF_BYTES), true)
                        } else {
                            (diff, false)
                        }
                    } else {
                        // Fall back to reading untracked file contents safely inside `folder`.
                        let candidate = folder.join(only_file);
                        let within = folder
                            .canonicalize()
                            .ok()
                            .zip(candidate.canonicalize().ok())
                            .filter(|(root, f)| f.starts_with(root) && f.is_file());
                        match within.and_then(|(_, f)| std::fs::read(f).ok()) {
                            Some(bytes) if bytes.contains(&0) => ("[binary untracked file]".to_owned(), false),
                            Some(bytes) => {
                                let text = String::from_utf8_lossy(&bytes);
                                if text.len() > MAX_READ_MAIN_DIFF_BYTES {
                                    (
                                        format!(
                                            "New untracked file {only_file}:\n{}",
                                            truncate_chars(&text, MAX_READ_MAIN_DIFF_BYTES)
                                        ),
                                        true,
                                    )
                                } else {
                                    (format!("New untracked file {only_file}:\n{text}"), false)
                                }
                            }
                            None => (String::new(), false),
                        }
                    }
                } else {
                    let raw = files::git_output(
                        folder,
                        &[
                            "diff",
                            "--no-renames",
                            "--no-color",
                            "--no-ext-diff",
                            "--no-textconv",
                            "--unified=3",
                            base_ref,
                        ],
                    )
                    .unwrap_or_default();
                    let (mut body, cut) = if raw.len() > MAX_READ_MAIN_DIFF_BYTES {
                        (truncate_chars(&raw, MAX_READ_MAIN_DIFF_BYTES), true)
                    } else {
                        (raw, false)
                    };
                    let room = MAX_READ_MAIN_DIFF_BYTES.saturating_sub(body.len());
                    if room > 0 {
                        let extra = untracked_pack(folder, room);
                        if !extra.is_empty() {
                            if !body.is_empty() {
                                body.push('\n');
                            }
                            body.push_str(&extra);
                        }
                    }
                    (body, cut)
                };

                repo_entries.push(json!({
                    "position": pos_u32,
                    "name": name,
                    "branch": branch,
                    "head": head,
                    "base": diff_base,
                    "commits": commits,
                    "status": status,
                    "files": changed_files,
                    "file": file,
                    "diff": diff_text,
                    "truncated": truncated,
                }));
            }
            Ok(json!({
                "found": true,
                "session": parent_id,
                "folders": repo_entries,
            }))
        })
        .await?
    }

    /// Reads a file from `parent`'s live workspace or artifacts directly on this host (backing MCP
    /// `read_main_file`).
    pub(in crate::host::sessions::sidecars) fn read_main_file_direct(
        &self,
        parent: &SessionId,
        path: &str,
        start_line: Option<u32>,
        end_line: Option<u32>,
    ) -> Result<Value> {
        if self.store().summary(parent)?.is_none() {
            return Ok(json!({
                "found": false,
                "session": parent.0,
                "message": format!("Main session {} is no longer available.", parent.0),
            }));
        }
        let shown = self.results.read_file(parent, path, Screen::Elsewhere)?;
        if shown.binary {
            return Ok(json!({
                "found": true,
                "session": parent.0,
                "name": shown.name,
                "path": shown.path,
                "binary": true,
                "bytes": shown.bytes,
            }));
        }
        let all_lines: Vec<&str> = shown.text.lines().collect();
        let total_lines = all_lines.len() as u32;
        let requested_range = match (start_line, end_line, shown.lines) {
            (Some(s), Some(e), _) => Some((s.max(1), e.max(s.max(1)))),
            (Some(s), None, _) => Some((s.max(1), total_lines.max(s.max(1)))),
            (None, Some(e), _) => Some((1, e.max(1))),
            (None, None, Some((s, e))) => Some((s.max(1), e.max(s.max(1)))),
            (None, None, None) => None,
        };
        if let Some((start, end)) = requested_range {
            let start_idx = (start as usize).saturating_sub(1).min(all_lines.len());
            let end_idx = (end as usize).min(all_lines.len());
            let slice = if start_idx < end_idx {
                all_lines[start_idx..end_idx]
                    .iter()
                    .enumerate()
                    .map(|(i, line)| format!("{}: {line}", start_idx + i + 1))
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                String::new()
            };
            return Ok(json!({
                "found": true,
                "session": parent.0,
                "name": shown.name,
                "path": shown.path,
                "total_lines": total_lines,
                "start_line": start,
                "end_line": end.min(total_lines.max(start)),
                "truncated": shown.cut,
                "content": slice,
            }));
        }
        Ok(json!({
            "found": true,
            "session": parent.0,
            "name": shown.name,
            "path": shown.path,
            "total_lines": total_lines,
            "truncated": shown.cut,
            "content": shown.text,
        }))
    }

    /// Lists directory contents or searches files inside `parent`'s live workspace (backing MCP
    /// `browse_main_files`).
    pub(in crate::host::sessions::sidecars) async fn browse_main_files_direct(
        &self,
        parent: &SessionId,
        path: Option<String>,
        query: Option<String>,
    ) -> Result<Value> {
        if self.store().summary(parent)?.is_none() {
            return Ok(json!({
                "found": false,
                "session": parent.0,
                "message": format!("Main session {} is no longer available.", parent.0),
            }));
        }
        if let Some(q) = query.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
            let found = self.find(Some(parent), &[], q.to_owned()).await?;
            return Ok(json!({
                "found": true,
                "session": parent.0,
                "query": q,
                "matches": found["found"]["files"],
            }));
        }
        let folders = self.folders(parent)?;
        let Some(primary) = folders.first() else {
            return Ok(json!({
                "found": true,
                "session": parent.0,
                "entries": [],
                "message": "Main session has no workspace folders.",
            }));
        };
        let requested = path.as_deref().map(str::trim).filter(|p| !p.is_empty() && *p != ".");
        let target_dir = match requested {
            None => primary.clone(),
            Some(rel) => {
                let candidate = {
                    let p = Path::new(rel);
                    if p.is_absolute() { p.to_path_buf() } else { primary.join(p) }
                };
                let canon = candidate.canonicalize().with_context(|| format!("Folder `{rel}` was not found."))?;
                let allowed = folders
                    .iter()
                    .any(|root| root.canonicalize().ok().is_some_and(|canon_root| canon.starts_with(&canon_root)));
                if !allowed || !canon.is_dir() {
                    bail!("Folder `{rel}` is outside the main session's workspace.");
                }
                canon
            }
        };
        let listing = self
            .browse_files(Some(target_dir.to_string_lossy().into_owned()), Some(parent), false, BrowseSort::Name)
            .await?;
        let entries: Vec<Value> = listing
            .entries
            .into_iter()
            .map(|e| {
                json!({
                    "name": e.name,
                    "is_dir": e.is_dir,
                    "bytes": e.bytes,
                    "status": e.status,
                })
            })
            .collect();
        Ok(json!({
            "found": true,
            "session": parent.0,
            "path": requested.unwrap_or("."),
            "entries": entries,
            "unreadable": listing.unreadable,
        }))
    }
}
