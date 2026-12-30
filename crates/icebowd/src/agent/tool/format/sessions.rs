//! The sessions of a computer as rows: what runs there, and what was done last.

use icebow_proto::{
    Ci, CiState, GitHubKind, GitHubLink, JobSummary, SessionSidecar, SessionState, SessionSummary,
    notice::has_background_jobs,
};

use super::{SEPARATORS, format_elapsed, one_line};

pub(super) fn is_active(session: &SessionSummary) -> bool {
    matches!(session.state, SessionState::Running | SessionState::Waiting)
}

fn pulls(links: &[GitHubLink]) -> impl Iterator<Item = &GitHubLink> {
    links.iter().filter(|link| link.kind == GitHubKind::PullRequest)
}

fn is_merged(link: &GitHubLink) -> bool {
    link.state.trim().eq_ignore_ascii_case("merged")
}

/// The checks of a session's push, once they are followed rather than offered.
fn followed(session: &SessionSummary) -> Option<&Ci> {
    let followed = [CiState::Running, CiState::Passed, CiState::Failed, CiState::Merged];
    session.ci.as_ref().filter(|ci| followed.contains(&ci.state))
}

/// The pull request a session's row names, by its number and address.
fn told_pull(session: &SessionSummary) -> Option<(u64, &str)> {
    match followed(session) {
        Some(ci) => ci.pr.as_ref().map(|pr| (pr.number, pr.url.as_str())),
        None => pulls(&session.links).next().map(|link| (link.number, link.url.as_str())),
    }
}

/// How a session's pull request stands, or its push when it has none.
fn pr_ci(session: &SessionSummary) -> Option<String> {
    let pull = told_pull(session).map(|(number, _)| format!("PR #{number}"));
    let stands = match followed(session) {
        Some(ci) => match ci.state {
            CiState::Failed => match one_line(&ci.failed.join(", ")) {
                failed if failed.is_empty() => "CI failed".to_owned(),
                failed => format!("CI failed: {failed}"),
            },
            CiState::Passed => "CI passed".to_owned(),
            CiState::Merged => "merged".to_owned(),
            _ => "CI running".to_owned(),
        },
        None => one_line(&pulls(&session.links).next()?.state),
    };
    let told: Vec<String> = pull.into_iter().chain((!stands.is_empty()).then_some(stands)).collect();
    (!told.is_empty()).then(|| told.join(" "))
}

/// Whether a session's last turn ended well, with nothing left to run, retry, wait for or answer.
fn at_rest(session: &SessionSummary) -> bool {
    let offers = |ci: &Ci| matches!(ci.state, CiState::Offered | CiState::PrOffered | CiState::PrOpening);
    session.state == SessionState::Done
        && session.paused.is_none()
        && session.recovery.is_none()
        && session.held.is_empty()
        && !has_background_jobs(session)
        && !session.ci.as_ref().is_some_and(offers)
}

/// Whether a session is over: at rest, with every pull request of its own merged and no work since
/// that is not shipped. What it said last is then mostly out of date, as in "The pull request is
/// open".
fn landed(session: &SessionSummary) -> bool {
    let merged = match followed(session) {
        Some(ci) if ci.state != CiState::Merged => return false,
        Some(ci) => Some(ci.pr.as_ref().map(|pr| pr.number)),
        None => None,
    };
    let any = merged.is_some() || pulls(&session.links).next().is_some();
    let all = pulls(&session.links).all(|link| is_merged(link) || merged == Some(Some(link.number)));
    any && all && at_rest(session) && !session.git_work.is_some_and(|work| work.has_unshipped())
}

/// What a session says, with a link to the pull request its row names down to the link's words. Other
/// links keep their address, which nothing else in the row tells.
fn said(session: &SessionSummary) -> String {
    let says = one_line(&session.says);
    let pull = told_pull(session).map(|(_, url)| url).filter(|url| !url.is_empty());
    let leads_to_it = |address: &str| {
        pull.and_then(|url| address.strip_prefix(url))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '#', '?']))
    };
    let (mut told, mut rest) = (String::new(), says.as_str());
    while let Some((before, after)) = rest.split_once("](") {
        let link = after.split_once(')').filter(|(address, _)| leads_to_it(address));
        match (opening_bracket(before), link) {
            (Some(open), Some((_, beyond))) => {
                told.push_str(&before[..open]);
                told.push_str(&before[open + 1..]);
                rest = beyond;
            }
            _ => {
                told.push_str(before);
                told.push_str("](");
                rest = after;
            }
        }
    }
    told.push_str(rest);
    told
}

/// Where the link whose words end `before` opens, past any brackets inside those words.
fn opening_bracket(before: &str) -> Option<usize> {
    let mut inside = 0_usize;
    for (at, c) in before.char_indices().rev() {
        match c {
            ']' => inside += 1,
            '[' if inside == 0 => return Some(at),
            '[' => inside -= 1,
            _ => {}
        }
    }
    None
}

/// How the rows tell a session's projects.
#[derive(Clone, Copy)]
enum ProjectDisplay<'a> {
    Show,
    /// The heading names these, so a row tells only what differs.
    Except(&'a [String]),
    Filter(&'a str),
}

fn matches_project(name: &str, path: Option<&str>, needle: &str) -> bool {
    name.eq_ignore_ascii_case(needle)
        || path.is_some_and(|p| p.trim_end_matches(SEPARATORS).eq_ignore_ascii_case(needle))
}

/// A session's projects by name, each with whether it is the one asked for by name or path.
fn matched_projects<'a>(session: &'a SessionSummary, needle: &str) -> impl Iterator<Item = (&'a str, bool)> {
    session.projects.iter().enumerate().map(move |(i, name)| {
        (name.as_str(), matches_project(name, session.project_paths.get(i).map(String::as_str), needle))
    })
}

pub(super) fn is_of_project(session: &SessionSummary, needle: &str) -> bool {
    matched_projects(session, needle).any(|(_, matches)| matches)
        || session
            .project_paths
            .iter()
            .skip(session.projects.len())
            .any(|path| path.trim_end_matches(SEPARATORS).eq_ignore_ascii_case(needle))
}

/// The projects that more than half of the rows, and at least two, have.
fn common_projects<'a>(rows: &[Row<'a>]) -> Option<&'a [String]> {
    rows.iter().map(|row| row.session.projects.as_slice()).filter(|projects| !projects.is_empty()).find(|projects| {
        let alike = rows.iter().filter(|row| row.session.projects == *projects).count();
        alike > 1 && alike * 2 > rows.len()
    })
}

fn told_projects(session: &SessionSummary, display: ProjectDisplay<'_>) -> Option<String> {
    match display {
        ProjectDisplay::Except(heading) if session.projects == heading => None,
        ProjectDisplay::Except(_) if session.projects.is_empty() => Some("no project".to_owned()),
        ProjectDisplay::Show | ProjectDisplay::Except(_) => {
            (!session.projects.is_empty()).then(|| session.projects.join(" + "))
        }
        ProjectDisplay::Filter(needle) => {
            let extra: Vec<&str> =
                matched_projects(session, needle).filter(|(_, matches)| !matches).map(|(name, _)| name).collect();
            (!extra.is_empty()).then(|| format!("+{}", extra.join(" + ")))
        }
    }
}

/// The agent a sidecar runs, or its handle when that is not known.
fn sidecar_agent<'a>(session: &'a SessionSummary, handle: &'a str) -> &'a str {
    if session.agent.is_empty() { handle } else { &session.agent }
}

/// Who a session's agent is, and for a sidecar the session it helps, which its title does not tell.
fn who(session: &SessionSummary) -> String {
    match &session.role {
        Some(role) => {
            let place = if role.parent_host.is_some() { " on another computer" } else { "" };
            format!("{} for {}{place}", sidecar_agent(session, &role.handle), role.parent.0)
        }
        None => session.agent.clone(),
    }
}

/// A session's title, unless it is a sidecar still titled after its agent.
fn own_title(session: &SessionSummary) -> Option<String> {
    let title = one_line(&session.title);
    let after_agent = |role: &SessionSidecar| title.is_empty() || title.ends_with(&format!("(@{})", role.handle));
    (!session.role.as_ref().is_some_and(after_agent)).then_some(title)
}

/// One session, with the sidecars that are told in its row rather than in one of their own.
struct Row<'a> {
    session: &'a SessionSummary,
    beside: Vec<&'a SessionSummary>,
    /// How long it has run, for one that still does.
    lasted: Option<String>,
}

impl Row<'_> {
    fn line(&self, projects: ProjectDisplay<'_>) -> String {
        let session = self.session;
        let mut meta = Vec::new();
        if session.retrying() {
            meta.push("retrying".to_owned());
        } else if session.state == SessionState::Waiting {
            meta.push("needs person".to_owned());
        } else if session.state == SessionState::Stopped {
            meta.push("stopped".to_owned());
        }
        if let Some(paused) = &session.paused {
            let why = one_line(&paused.why);
            meta.push(if why.is_empty() { "paused".to_owned() } else { format!("paused: {why}") });
        }
        let name = match own_title(session) {
            Some(title) => {
                meta.extend(Some(who(session)).filter(|who| !who.is_empty()));
                format!("\u{201c}{title}\u{201d}")
            }
            None => who(session),
        };
        meta.extend(told_projects(session, projects));
        if let Some(branch) = session.worktree_branch.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
            meta.push(if branch == session.id.0 { "worktree".to_owned() } else { format!("branch {branch}") });
        }
        if let Some(changes) = session.changes.as_ref().filter(|changes| changes.files > 0) {
            meta.push(format!("{} file{}", changes.files, if changes.files == 1 { "" } else { "s" }));
        }
        meta.extend(pr_ci(session));
        meta.extend(self.lasted.clone());
        let mut details = meta.join(", ");
        for sidecar in &self.beside {
            let handle = sidecar.role.as_ref().map_or("sidecar", |role| role.handle.as_str());
            details.push_str(&format!("; {}: {}", sidecar_agent(sidecar, handle), sidecar.id.0));
        }
        let mut line = format!("  - {} {name}", session.id.0);
        if !details.is_empty() {
            line.push_str(&format!(" ({details})"));
        }
        let says = if landed(session) { String::new() } else { said(session) };
        if !says.is_empty() {
            line.push_str(&format!(": {says}"));
        }
        line
    }
}

fn job_line(job: &JobSummary, now_ms: u64) -> String {
    let mut meta = Vec::new();
    if let Some(folder) = job.folder.as_deref().map(str::trim).filter(|f| !f.is_empty()) {
        meta.push(folder.to_owned());
    }
    if let Some(elapsed) = format_elapsed(now_ms, job.started_ms) {
        meta.push(elapsed);
    }
    let details = if meta.is_empty() { String::new() } else { format!(" ({})", meta.join(", ")) };
    let cmd = one_line(&job.command);
    if cmd.is_empty() {
        format!("  - job {}{details}", job.id.0)
    } else {
        format!("  - job {}{details}: {cmd}", job.id.0)
    }
}

/// Sessions under a heading, which names the projects they have in `common`.
fn under_heading(
    heading: &str,
    rows: &[Row<'_>],
    common: Option<&[String]>,
    project_filter: Option<&str>,
) -> Vec<String> {
    let (heading, display) = match (project_filter, common) {
        (Some(needle), _) => (format!("  {heading}:"), ProjectDisplay::Filter(needle)),
        (None, Some(common)) => (format!("  {heading} ({}):", common.join(" + ")), ProjectDisplay::Except(common)),
        (None, None) => (format!("  {heading}:"), ProjectDisplay::Show),
    };
    std::iter::once(heading).chain(rows.iter().map(|row| row.line(display))).collect()
}

/// What runs now: sessions, then jobs.
pub(super) fn running(
    sessions: &[&SessionSummary],
    jobs: &[JobSummary],
    now_ms: u64,
    project_filter: Option<&str>,
) -> Vec<String> {
    if sessions.is_empty() && jobs.is_empty() {
        return Vec::new();
    }
    let rows: Vec<Row<'_>> = sessions
        .iter()
        .map(|session| Row { session, beside: Vec::new(), lasted: format_elapsed(now_ms, session.since_ms) })
        .collect();
    // A job tells its folder, not its project, so a heading that names one would seem to cover it.
    let common = if jobs.is_empty() { common_projects(&rows) } else { None };
    let mut told = under_heading("Running", &rows, common, project_filter);
    told.extend(jobs.iter().map(|job| job_line(job, now_ms)));
    told
}

/// What was done last. The sidecars of a session that is over go into its row, as what they said was
/// about work that is merged by now.
pub(super) fn recent(sessions: &[&SessionSummary], project_filter: Option<&str>) -> Vec<String> {
    if sessions.is_empty() {
        return Vec::new();
    }
    let helped = |session: &SessionSummary| {
        let role = session.role.as_ref().filter(|role| role.parent_host.is_none() && at_rest(session))?;
        let main = sessions.iter().find(|other| other.id == role.parent && other.role.is_none())?;
        landed(main).then_some(&main.id)
    };
    let rows: Vec<Row<'_>> = sessions
        .iter()
        .filter(|session| helped(session).is_none())
        .map(|session| Row {
            session,
            beside: sessions.iter().filter(|other| helped(other) == Some(&session.id)).copied().collect(),
            lasted: None,
        })
        .collect();
    under_heading("Recent", &rows, common_projects(&rows), project_filter)
}
