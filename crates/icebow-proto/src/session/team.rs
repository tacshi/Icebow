pub mod task;

use serde::{Deserialize, Serialize};

use crate::{
    id::{HostId, SessionId},
    session::{SessionState, Task, error::parse_stopped_error, moving::is_stopped_to_go_on},
};
use task::TeamTask;

/// Maximum UTF-8 byte length of a single board post body.
pub const MAX_BOARD_POST_BYTES: usize = 16 * 1024;
/// How many posts reading a board gives at most, and an app keeps of it.
pub const MAX_BOARD_SNAPSHOT_POSTS: usize = 100;
/// The `since_post` of a read (`Call::TeamRead`) that needs no posts.
pub const NO_POSTS: Option<u64> = Some(u64::MAX);

/// A team member's turn that ended, and whether it failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnReport {
    pub session: SessionId,
    pub turn: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
}

/// Live lifecycle state of a member session in a team.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamMemberState {
    Starting,
    Working,
    NeedsYou,
    #[default]
    Waiting,
    Stopped,
    Failed,
    #[serde(other)]
    Unknown,
}

impl TeamMemberState {
    /// `says` is the session's own word on how it stands: why it stopped, once it did.
    /// Reflects live turn state only (finite background jobs are handled in display surfaces so
    /// finished turns do not occupy the team's live-session limit or block task handoff).
    pub fn from_session(state: SessionState, settled: bool, turns: u64, says: &str) -> Self {
        match state {
            SessionState::Running => {
                if turns == 0 {
                    Self::Starting
                } else {
                    Self::Working
                }
            }
            SessionState::Waiting => Self::NeedsYou,
            SessionState::Done if settled => Self::Stopped,
            SessionState::Done => Self::Waiting,
            SessionState::Stopped if settled => Self::Stopped,
            SessionState::Stopped if is_stopped_to_go_on(says) => Self::Starting,
            SessionState::Stopped if parse_stopped_error(says).is_some() => Self::Failed,
            SessionState::Stopped => Self::Stopped,
        }
    }
}

/// One member session in a team (either local on the root host or running on a paired computer).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamMember {
    /// Session ID on `host` (or on the root host when `host` is `None`).
    pub session: SessionId,
    /// Session ID that started this member (`None` for the root session).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionId>,
    /// Current session title.
    #[serde(default)]
    pub title: String,
    /// Paired computer `HostId` hosting this member (`None` when local on the root host).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<HostId>,
    /// Display name of the computer running this member (empty when local on the root host).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub computer: String,
    /// Provider ID (e.g. `"claude-agent-acp"`, `"agy"`, `"codex"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
    /// Provider display name (e.g. `"Claude Code"`, `"agy"`, `"Codex"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_name: String,
    /// Active model display name or ID, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Active reasoning/effort level, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Git branch / worktree branch, when running in a git repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Current live execution state.
    #[serde(default)]
    pub state: TeamMemberState,
    /// Short one-line current activity (`SessionSummary.says`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub activity: String,
    /// Pending approval or question title when `state == NeedsYou`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_title: Option<String>,
    /// Live to-do / background task list reported by this member's agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<Task>,
    /// Member creation timestamp (unix ms), used to compute elapsed duration across reloads.
    #[serde(default)]
    pub created_ms: u64,
    /// Last state/activity update timestamp (unix ms).
    #[serde(default)]
    pub updated_ms: u64,
}

/// One chronological message on a team's shared board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardPost {
    pub seq: u64,
    /// `"user"`, `"system"`, or a member's `SessionId` (e.g. `"w-4k9m2x"`).
    pub author: String,
    /// Readable label for `author` (session title, `"You"`, or `"System"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author_title: String,
    /// Parsed `@mentions` (normalized lowercase: `"all"`, `"root"`, `"parent"`, or session IDs).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    pub body: String,
    pub at_ms: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// A team as it is now, and posts of its shared message board (`Frame::Team`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSnapshot {
    pub root: SessionId,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<TeamMember>,
    /// The posts that were asked for (`Call::TeamRead`). A `Frame::Team` comes without any, as they
    /// would go out again each time a member gets on, unless the app is older than
    /// [`Feature::BoardReads`](crate::Feature::BoardReads).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub posts: Vec<BoardPost>,
    /// The number of the newest post on the board, for who has not read it to see. 0 while the board
    /// is empty, and from an older Icebow.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub newest_post: u64,
    /// What the team has to do, by number.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<TeamTask>,
    /// True when automatic board wakes hit the host's configured limit and await user input.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wakes_paused: bool,
    #[serde(default)]
    pub updated_ms: u64,
}

/// One model chosen when starting or promoting a team from the composer or Team panel, which its
/// lead may start any number of teammates with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamStartMember {
    /// Provider ID or name (e.g. `"claude-agent-acp"`, `"codex"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    /// Provider display name (e.g. `"Claude Code"`, `"Codex"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_name: String,
    /// Optional model value or display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional reasoning/effort level value or display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Optional paired computer name (`None` means the lead's computer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<String>,
    /// Whether the work is in a repository. Only older hosts read it, as whether the one teammate they
    /// take this for gets a new git worktree; newer ones leave that to the lead, for each task.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub worktree: bool,
    /// What the lead is to use it for; empty leaves that to the lead.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub focus: String,
}

/// Team configuration attached to a [`crate::Saying`] when starting a new team session or
/// promoting an existing solo session into a team.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamStart {
    /// The only models the lead may start teammates with. Empty means Auto (the lead chooses).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<TeamStartMember>,
}

/// Compact team metadata embedded in `SessionSummary.team` for single-row Inbox grouping and
/// automatic Team panel detection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTeam {
    /// Root session ID of the team (equals `SessionSummary.id` when `is_root` is true).
    pub root: SessionId,
    /// Root computer's `HostId` when this member runs on a different computer than the root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_host: Option<HostId>,
    /// Root computer's display name when `root_host` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_computer: Option<String>,
    /// `true` on the root session that owns the team; `false` on child sessions started under it.
    #[serde(default)]
    pub is_root: bool,
    /// Count of active (`Starting`/`Working`) child members (populated on root).
    #[serde(default)]
    pub working: u16,
    /// Count of idle (`Waiting`) child members (populated on root).
    #[serde(default)]
    pub waiting: u16,
    /// Count of blocked (`NeedsYou`) child members (populated on root).
    #[serde(default)]
    pub needs_you: u16,
    /// Total child members in the team (populated on root).
    #[serde(default)]
    pub total_members: u16,
    /// Whether tasks are planned for the team (populated on root).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_tasks: bool,
    /// Whether this session was explicitly started or promoted as a team lead (even before its
    /// first task or child session exists).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub planned: bool,
}

impl SessionTeam {
    /// What a member of the team of `root` carries: `host` and its name are the computer that is on,
    /// for a member on another.
    pub fn member(root: SessionId, host: Option<(HostId, String)>) -> Self {
        let (root_host, root_computer) = host.unzip();
        Self {
            root,
            root_host,
            root_computer,
            is_root: false,
            working: 0,
            waiting: 0,
            needs_you: 0,
            total_members: 0,
            has_tasks: false,
            planned: false,
        }
    }
}

/// Extracts unique normalized `@mention` handles from a board message, skipping fenced code
/// blocks, inline backtick spans, and email addresses.
pub fn parse_board_mentions(body: &str) -> Vec<String> {
    let mut mentions = Vec::new();
    let mut in_fence = false;
    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let bytes = line.as_bytes();
        let mut i = 0;
        let mut in_code = false;
        while i < bytes.len() {
            if bytes[i] == b'`' {
                in_code = !in_code;
                i += 1;
                continue;
            }
            if !in_code && bytes[i] == b'@' {
                let prev_ok =
                    i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || matches!(bytes[i - 1], b'_' | b'-' | b'.'));
                if prev_ok {
                    let start = i + 1;
                    let mut end = start;
                    while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'-' | b'_'))
                    {
                        end += 1;
                    }
                    if end > start {
                        let candidate = line[start..end].to_ascii_lowercase();
                        if candidate.len() <= 32 && !mentions.contains(&candidate) {
                            mentions.push(candidate);
                        }
                        i = end;
                        continue;
                    }
                }
            }
            i += 1;
        }
    }
    mentions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_mentions_skip_code_and_emails() {
        let body = "Hey @w-4k9m2x and @ALL, check `foo @ignored` and user@example.com.\n```rust\n// @fenced\n```\nAlso @parent please review.";
        assert_eq!(parse_board_mentions(body), vec!["w-4k9m2x", "all", "parent"]);
    }

    #[test]
    fn unknown_team_member_state_deserializes_forward_compatibly() {
        let parsed: TeamMemberState = serde_json::from_str("\"hibernating\"").unwrap();
        assert_eq!(parsed, TeamMemberState::Unknown);
    }

    #[test]
    fn active_turns_stay_live_even_if_previously_settled() {
        assert_eq!(TeamMemberState::from_session(SessionState::Running, true, 2, "Running"), TeamMemberState::Working);
        assert_eq!(
            TeamMemberState::from_session(SessionState::Waiting, true, 2, "Approve?"),
            TeamMemberState::NeedsYou
        );
        assert_eq!(TeamMemberState::from_session(SessionState::Done, false, 1, "Turn ended"), TeamMemberState::Waiting);
        assert_eq!(TeamMemberState::from_session(SessionState::Done, true, 1, "Turn ended"), TeamMemberState::Stopped);
    }

    #[test]
    fn a_member_on_its_way_to_another_computer_has_not_failed() {
        let says = crate::session::moving::stopped_to_go_on("ROCKYPC");
        assert_eq!(TeamMemberState::from_session(SessionState::Stopped, false, 2, &says), TeamMemberState::Starting);
        let failed = "The agent could not go on: it ran out of memory.";
        assert_eq!(TeamMemberState::from_session(SessionState::Stopped, false, 2, failed), TeamMemberState::Failed);
    }

    #[test]
    fn team_snapshot_round_trips() {
        let snap = TeamSnapshot {
            root: SessionId("w-root".into()),
            title: "Build search index".into(),
            members: vec![TeamMember {
                session: SessionId("w-gpu1".into()),
                parent: Some(SessionId("w-root".into())),
                title: "Benchmark embeddings".into(),
                host: Some(HostId("pc-1".into())),
                computer: "ROCKYPC".into(),
                agent_id: "claude-agent-acp".into(),
                agent_name: "Claude Code".into(),
                model: Some("Sonnet".into()),
                effort: Some("High".into()),
                branch: Some("w-gpu1".into()),
                state: TeamMemberState::Working,
                activity: "Running cargo bench".into(),
                request_title: None,
                tasks: Vec::new(),
                created_ms: 10,
                updated_ms: 42,
            }],
            posts: vec![BoardPost {
                seq: 1,
                author: "w-gpu1".into(),
                author_title: "Benchmark embeddings".into(),
                mentions: vec!["w-root".into()],
                body: "@w-root throughput is 9.4 GB/s".into(),
                at_ms: 43,
            }],
            newest_post: 1,
            tasks: Vec::new(),
            wakes_paused: false,
            updated_ms: 43,
        };
        let encoded = serde_json::to_value(&snap).unwrap();
        let decoded: TeamSnapshot = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, snap);
    }

    #[test]
    fn team_start_and_planned_meta_round_trip() {
        let start = TeamStart {
            members: vec![TeamStartMember {
                agent: "claude-agent-acp".into(),
                agent_name: "Claude Code".into(),
                model: Some("sonnet".into()),
                effort: Some("high".into()),
                computer: Some("ROCKYPC".into()),
                worktree: true,
                focus: "Review sign-in diff".into(),
            }],
        };
        let encoded = serde_json::to_value(&start).unwrap();
        let decoded: TeamStart = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, start);

        // Older hosts omit `planned`, which defaults to false.
        let legacy: SessionTeam = serde_json::from_str(r#"{"root":"w-1","is_root":true,"total_members":2}"#).unwrap();
        assert!(!legacy.planned);
    }
}
