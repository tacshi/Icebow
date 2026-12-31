//! What Icebow tells each agent it starts, after the agent's own system prompt: piece by piece,
//! some only to the sessions they concern. Most pieces say what is there, not how to work, and
//! the person may turn any of them off or put their own words in its place; only those that say
//! how Icebow itself works stay as they are. The person's own words, and their AGENTS.md in
//! Icebow's home, come after all of them.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use anyhow::{Result, bail};
use icebow_proto::{Instruction, MAX_INSTRUCTION_CHARS as OWN_WORDS, MAX_TEMPLATE_CHARS as PIECE_WORDS};
use serde::{Deserialize, Serialize};

/// The sessions a piece is told to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Goes {
    Every,
    /// Those that have Icebow's own tools.
    Tools,
    /// Those working in a git repository.
    Git,
    /// Those with no project folder of their own.
    NoProject,
}

/// A dynamic suffix appended after a piece's words (session folder or host summary).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tail {
    Handed,
    Received,
    Machine,
    Providers,
    Rex,
    Forges,
}

/// What there is on this computer, in a line each; an empty one leaves its piece out.
#[derive(Debug, Default)]
pub(super) struct Here {
    pub machine: String,
    pub providers: String,
    pub rex: String,
    pub forges: String,
}

impl Tail {
    /// What to say after a piece's words, with the session's folders `handed` and `received`.
    fn said(self, here: &Here, handed: &Path, received: &Path) -> Option<String> {
        let line = match self {
            Tail::Handed => return Some(handed.display().to_string()),
            Tail::Received => return Some(received.display().to_string()),
            Tail::Machine => &here.machine,
            Tail::Providers => &here.providers,
            Tail::Rex => &here.rex,
            Tail::Forges => &here.forges,
        };
        let line = line.trim();
        (!line.is_empty()).then(|| line.to_owned())
    }
}

struct Piece {
    id: &'static str,
    name: &'static str,
    words: &'static str,
    goes: Goes,
    then: Option<Tail>,
    /// The person may turn it off or put their own words in its place.
    changeable: bool,
}

/// A piece that says how Icebow works: told as it is.
const fn working(id: &'static str, name: &'static str, words: &'static str, goes: Goes, then: Tail) -> Piece {
    Piece { id, name, words, goes, then: Some(then), changeable: false }
}

/// A piece the person may turn off or reword.
const fn theirs(id: &'static str, name: &'static str, words: &'static str, goes: Goes) -> Piece {
    Piece { id, name, words, goes, then: None, changeable: true }
}

const PIECES: [Piece; 10] = [
    Piece {
        id: "icebow",
        name: "Working inside Icebow",
        words: "You are in Icebow. Icebow shows your reply\u{2019}s first sentence as the session summary.",
        goes: Goes::Every,
        then: None,
        changeable: false,
    },
    working("machine", "This computer", "This computer:", Goes::Every, Tail::Machine),
    working("providers", "Available providers", "Available providers on this host:", Goes::Tools, Tail::Providers),
    working("rex", "Rex servers", "Rex servers:", Goes::Tools, Tail::Rex),
    working("forges", "Connected forges", "Connected forges:", Goes::Tools, Tail::Forges),
    working(
        "handing",
        "Handing over files",
        "Copy files to hand over (e.g., builds, exports, reports) into this folder for any-device access:",
        Goes::Every,
        Tail::Handed,
    ),
    working(
        "others",
        "Other sessions",
        "Reference other sessions by id (e.g., `w-4k9m2x`) to link them. Files from other sessions and remote jobs \
         arrive in:",
        Goes::Tools,
        Tail::Received,
    ),
    theirs(
        "tools",
        "Icebow\u{2019}s tools",
        "`icebow` MCP tools cover sessions (`start_session`, `consult`), a team's `board`, paired computers, live UI \
         (`canvas_*`, `preview_*`), dev servers, schedules, Rex, GitHub, and Icebow's own `settings`. Look one up only \
         when the request needs it. When asked to start a new session or a new team for separate work, use \
         `start_session` (`mode: \"standalone\"` or `\"new_team\"`) rather than taking over this session. Don't poll, \
         sleep in the foreground, or end idle: `watch_background` wakes you when a command or CI run ends, \
         `watch_pull_request` when your PR fails CI or conflicts. `claim` the screen, a shared push, or the one \
         simulator you're using (`simulator <UDID>`, not all simulators) only during use, then `release_claim`. If \
         it's taken, use another device if RAM allows. If you need the screen and it is locked, call `ask_to_unlock`, \
         not just say so: it reaches the person's phone.",
        Goes::Tools,
    ),
    theirs(
        "no-project",
        "Working without a project",
        "This session has no project; its working folder is only a shared scratch folder. If you can answer from what \
         you know or what is above, answer right away. Otherwise go straight to the one tool, file or command the \
         request needs. Open a skill or tool description only when you are about to use it. Don't look through the \
         home folder, shell settings or other projects unless the request is about them.",
        Goes::NoProject,
    ),
    theirs(
        "tidying",
        "Tidying up after a merge",
        "If this session uses an Icebow worktree, Icebow removes it after merge; once merged, delete its remote branch \
         and any extra branches/worktrees you created, never a user-selected branch.",
        Goes::Git,
    ),
];

/// How much of their AGENTS.md is told, in characters.
const OWN_FILE: usize = 40_000;

/// The person's words in place of a piece's, with Icebow's words for it as they were then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Changed {
    words: String,
    from: String,
}

/// The person's words: in place of the pieces they changed, which pieces they turned off or
/// removed, and their own after Icebow's, typed and in their AGENTS.md.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Theirs {
    changed: HashMap<String, Changed>,
    off: HashSet<String>,
    deleted: HashSet<String>,
    own: String,
    file: String,
}

impl Theirs {
    /// Their words as the host keeps them: what [`Kept::Theirs`] gave for each piece they changed,
    /// by its id, the ids they turned off or removed, their own words, and their AGENTS.md.
    pub(super) fn from_kept(
        changed: impl IntoIterator<Item = (String, String)>,
        off: impl IntoIterator<Item = String>,
        deleted: impl IntoIterator<Item = String>,
        own: String,
        file: String,
    ) -> Self {
        let read = |(id, kept): (String, String)| {
            let changed = serde_json::from_str::<Changed>(&kept).ok()?;
            (!changed.words.trim().is_empty()).then_some((id, changed))
        };
        let changed = changed.into_iter().filter_map(read).collect();
        let off = off.into_iter().collect();
        let deleted = deleted.into_iter().collect();
        Self { changed, off, deleted, own, file }
    }

    pub(super) fn own(&self) -> &str {
        &self.own
    }

    fn is_off(&self, piece: &Piece) -> bool {
        piece.changeable && self.off.contains(piece.id)
    }

    fn is_deleted(&self, piece: &Piece) -> bool {
        piece.changeable && self.deleted.contains(piece.id)
    }

    fn says(&self, piece: &Piece) -> bool {
        !self.is_off(piece) && !self.is_deleted(piece)
    }

    fn changed(&self, piece: &Piece) -> Option<&Changed> {
        self.changed.get(piece.id).filter(|_| piece.changeable)
    }

    fn words(&self, piece: &Piece) -> &str {
        self.changed(piece).map_or(piece.words, |changed| changed.words.as_str())
    }

    /// What Icebow tells the agent of a session that `has` what it has, in the person's words where
    /// they put theirs, and without the pieces they turned off or removed.
    pub(super) fn told(&self, has: &Has, here: &Here) -> String {
        let said = PIECES.iter().filter(|piece| piece.goes.to(has) && self.says(piece)).filter_map(|piece| {
            let words = self.words(piece).trim();
            match piece.then {
                Some(tail) => Some(format!("{words} {}", tail.said(here, has.handed, has.received)?)),
                None => Some(words.to_owned()),
            }
        });
        let icebows = said.collect::<Vec<_>>().join("\n\n");
        [icebows.as_str(), self.own.trim(), self.file.trim()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// What the agent of a session with no project is told of that; empty when they turned it off.
    pub(super) fn told_without_project(&self) -> String {
        let said = PIECES.iter().filter(|piece| piece.goes == Goes::NoProject && self.says(piece));
        said.map(|piece| self.words(piece).trim()).collect::<Vec<_>>().join("\n\n")
    }

    /// Each piece Icebow tells agents on this host, as Settings shows it: the folders named after
    /// some as each session's own under `home`, and what there is on this computer.
    pub(super) fn listed(&self, home: &Path, here: &Here) -> Vec<Instruction> {
        let (handed, received) = (home.join("handed").join("<session>"), home.join("received").join("<session>"));
        let shown = |piece: &Piece| {
            let changed = self.changed(piece);
            let icebows = match piece.then {
                Some(tail) => format!("{} {}", piece.words, tail.said(here, &handed, &received)?),
                None => piece.words.to_owned(),
            };
            Some(Instruction {
                id: piece.id.to_owned(),
                name: piece.name.to_owned(),
                goes_to: piece.goes.said().to_owned(),
                icebows,
                yours: changed.map(|changed| changed.words.clone()),
                changeable: piece.changeable,
                moved: changed.is_some_and(|changed| changed.from != piece.words),
                off: self.is_off(piece),
                deleted: self.is_deleted(piece),
            })
        };
        PIECES.iter().filter_map(shown).collect()
    }
}

/// What the host keeps for the person's words in place of a piece.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Kept {
    /// Icebow's own, which it keeps no copy of.
    Icebows,
    Theirs(String),
    /// None: the piece is turned off.
    Off,
}

fn changeable(id: &str) -> Result<&'static Piece> {
    let Some(piece) = PIECES.iter().find(|piece| piece.id == id) else {
        bail!("Icebow tells agents nothing called {id}. This host may need updating.")
    };
    if !piece.changeable {
        bail!("{} is how Icebow works, so it stays in Icebow\u{2019}s words.", piece.name)
    }
    Ok(piece)
}

/// What the host keeps for the person's `words` in place of the piece `id`. An error for a piece
/// that says how Icebow works.
pub(super) fn kept(id: &str, words: &str) -> Result<Kept> {
    let piece = changeable(id)?;
    if words.chars().count() > PIECE_WORDS {
        bail!("That is too long: words in place of Icebow\u{2019}s are {PIECE_WORDS} characters at most.")
    }
    Ok(match words.trim() {
        "" => Kept::Off,
        same if same == piece.words => Kept::Icebows,
        _ => Kept::Theirs(serde_json::to_string(&Changed { words: words.to_owned(), from: piece.words.to_owned() })?),
    })
}

/// Checks that the person may turn the piece `id` off or remove it.
pub(super) fn switchable(id: &str) -> Result<()> {
    changeable(id).map(|_| ())
}

/// The ids of all pieces the person may turn off, edit, or remove.
pub(super) fn changeable_ids() -> impl Iterator<Item = &'static str> {
    PIECES.iter().filter(|piece| piece.changeable).map(|piece| piece.id)
}

/// Decodes a stored `instruction:<id>` JSON blob into `(yours, from)`.
pub(super) fn decode_changed(raw: &str) -> Option<(String, String)> {
    let changed = serde_json::from_str::<Changed>(raw).ok()?;
    (!changed.words.trim().is_empty()).then_some((changed.words, changed.from))
}

/// Encodes `(yours, from)` for storage under `instruction:<id>`, enforcing length limits.
pub(super) fn encode_changed(id: &str, words: &str, from: &str) -> Result<Option<String>> {
    let piece = changeable(id)?;
    if words.chars().count() > PIECE_WORDS {
        bail!("That is too long: words in place of Icebow\u{2019}s are {PIECE_WORDS} characters at most.")
    }
    let trimmed = words.trim();
    if trimmed.is_empty() || trimmed == piece.words {
        return Ok(None);
    }
    let origin = if from.is_empty() { piece.words } else { from };
    Ok(Some(serde_json::to_string(&Changed { words: words.to_owned(), from: origin.to_owned() })?))
}

/// The person's own words, as the host keeps them.
pub(super) fn own(words: &str) -> Result<&str> {
    if words.chars().count() > OWN_WORDS {
        bail!("That is too long: your own words are {OWN_WORDS} characters at most.")
    }
    Ok(words)
}

/// The person's AGENTS.md in Icebow's `home`, as much as is told of it; empty when they keep none.
pub(super) fn own_file(home: &Path) -> String {
    let path = home.join("AGENTS.md");
    let Ok(text) = std::fs::read_to_string(&path) else { return String::new() };
    match text.char_indices().nth(OWN_FILE) {
        Some((cut, _)) => format!("{}\n\u{2026}[cut short; the whole file: {}]", &text[..cut], path.display()),
        None => text,
    }
}

/// What a session has, which some pieces are told only with, or only without: Icebow's own tools, a
/// project, a git repository among its folders, and its folders for the files it hands over and
/// those handed back to it.
pub(in crate::host) struct Has<'a> {
    pub tools: bool,
    pub project: bool,
    pub git: bool,
    pub handed: &'a Path,
    pub received: &'a Path,
}

impl Goes {
    fn to(self, has: &Has) -> bool {
        match self {
            Goes::Every => true,
            Goes::Tools => has.tools,
            Goes::Git => has.git,
            Goes::NoProject => !has.project,
        }
    }

    /// The sessions it goes to, for the person, when not every one.
    fn said(self) -> &'static str {
        match self {
            Goes::Every => "",
            Goes::Tools => "To sessions with Icebow\u{2019}s tools",
            Goes::Git => "To sessions in a git repository",
            Goes::NoProject => "To sessions with no project",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(tools: bool, git: bool) -> Has<'static> {
        Has {
            tools,
            project: true,
            git,
            handed: Path::new("/icebow/handed/w8"),
            received: Path::new("/icebow/received/w8"),
        }
    }

    fn macbook() -> Here {
        Here { machine: "MacBook Pro (macOS 15, arm64)".into(), ..Here::default() }
    }

    fn words(id: &str) -> &'static str {
        PIECES.iter().find(|piece| piece.id == id).map(|piece| piece.words).unwrap()
    }

    fn changed(id: &str, words: &str) -> (String, String) {
        match kept(id, words).unwrap() {
            Kept::Theirs(kept) => (id.to_owned(), kept),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_agent_hears_of_repository_and_tool_pieces_only_when_its_session_has_them() {
        let theirs = Theirs::default();
        let machine = "Studio PC (Windows 11, x86_64 \u{b7} 16 cores \u{b7} 64 GB RAM)";
        let providers = "Claude Code (@claude, id: claude-agent-acp), Codex (@codex, id: codex-acp).";
        let rex = "LinuxBox (2 sessions, 1 blocked). Call `list_rex`, `start_rex`, `message_rex`, or `read_rex`.";
        let forges = "codeberg.org (rockyshi). Browse them with `forge`.";
        let here =
            Here { machine: machine.into(), providers: providers.into(), rex: rex.into(), forges: forges.into() };
        let bare = theirs.told(&has(true, false), &here);
        assert!(bare.contains(&format!("Connected forges: {forges}")), "{bare}");
        assert!(bare.contains(&format!("This computer: {machine}")), "{bare}");
        assert!(bare.contains(&format!("Available providers on this host: {providers}")), "{bare}");
        assert!(bare.contains(&format!("Rex servers: {rex}")), "{bare}");
        assert!(bare.contains(words("tools")), "{bare}");
        assert!(!bare.contains(words("tidying")), "{bare}");
        let in_git = theirs.told(&has(true, true), &here);
        assert!(in_git.contains(words("tidying")) && in_git.contains(words("tools")), "{in_git}");
        let without_tools = theirs.told(&has(false, true), &here);
        assert!(without_tools.contains(words("tidying")) && !without_tools.contains(words("tools")));
        assert!(!without_tools.contains("Available providers on this host:"), "{without_tools}");
        assert!(!without_tools.contains("Rex servers:"), "{without_tools}");
        assert!(!without_tools.contains("Connected forges:"), "{without_tools}");
        let without_machine = theirs.told(&has(true, false), &Here::default());
        assert!(!without_machine.contains("This computer:"), "{without_machine}");
        assert!(!without_machine.contains("Available providers on this host:"), "{without_machine}");
        assert!(!without_machine.contains("Rex servers:"), "{without_machine}");
        assert!(!without_machine.contains("Connected forges:"), "{without_machine}");
    }

    #[test]
    fn an_agent_without_a_project_is_told_to_answer_first_unless_the_person_turned_that_off() {
        let theirs = Theirs::default();
        let without = Has { project: false, ..has(true, false) };
        let told = theirs.told(&without, &macbook());
        assert!(told.contains(words("no-project")) && told.contains(words("tools")), "{told}");
        assert_eq!(theirs.told_without_project(), words("no-project"));
        let told = theirs.told(&has(true, false), &macbook());
        assert!(!told.contains(words("no-project")), "{told}");
        let off = ["no-project".to_owned()];
        let turned_off = Theirs::from_kept([], off, [], String::new(), String::new());
        let told = turned_off.told(&without, &macbook());
        assert!(!told.contains(words("no-project")), "{told}");
        assert_eq!(turned_off.told_without_project(), "");
    }

    #[test]
    fn an_agent_is_told_where_to_hand_files_and_with_icebows_tools_where_they_come_back() {
        let theirs = Theirs::default();
        let told_with = theirs.told(&has(true, false), &macbook());
        assert!(told_with.contains(&format!("{} /icebow/handed/w8\n\n", words("handing"))), "{told_with}");
        assert!(told_with.contains(&format!("{} /icebow/received/w8\n\n", words("others"))), "{told_with}");
        let told_without = theirs.told(&has(false, false), &macbook());
        assert!(told_without.ends_with(&format!("{} /icebow/handed/w8", words("handing"))), "{told_without}");
        assert!(!told_without.contains("preview_*"), "{told_without}");
    }

    #[test]
    fn the_persons_words_stand_in_place_of_a_piece_one_turned_off_says_nothing_and_their_own_come_last() {
        let theirs = Theirs::from_kept(
            [changed("tidying", "Leave every branch as it is.")],
            ["handing".to_owned()],
            ["tools".to_owned(), "handing".to_owned()],
            "Answer in French.".to_owned(),
            "Use British spelling.\n".to_owned(),
        );
        let told = theirs.told(&has(true, true), &macbook());
        assert!(told.contains("\n\nLeave every branch as it is.\n\n"), "{told}");
        assert!(!told.contains(words("tidying")), "{told}");
        assert!(!told.contains("preview_*"), "a removed template is not told: {told}");
        assert!(told.contains(words("handing")), "what Icebow's features need cannot be turned off: {told}");
        assert!(told.ends_with("\n\nAnswer in French.\n\nUse British spelling."), "{told}");
    }

    #[test]
    fn icebows_own_words_are_kept_as_no_change_empty_as_off_and_how_icebow_works_stays_as_it_is() {
        assert_eq!(kept("tidying", words("tidying")).unwrap(), Kept::Icebows);
        assert_eq!(kept("tidying", "  ").unwrap(), Kept::Off);
        assert!(kept("handing", "Keep files to yourself.").is_err());
        assert!(switchable("handing").is_err() && switchable("tidying").is_ok() && switchable("tools").is_ok());
        assert!(kept("nothing-like-it", "Hello").is_err());
        assert!(kept("tidying", &"a".repeat(PIECE_WORDS + 1)).is_err());
        assert!(own(&"a".repeat(OWN_WORDS + 1)).is_err());
    }

    #[test]
    fn a_long_agents_md_is_cut_short_where_it_says_so() {
        let home = std::env::temp_dir().join(format!("icebow-told-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(own_file(&home), "");
        std::fs::write(home.join("AGENTS.md"), "é".repeat(OWN_FILE + 5)).unwrap();
        let file = own_file(&home);
        assert!(file.starts_with(&"é".repeat(OWN_FILE)) && file.contains("cut short"), "{}", &file[file.len() - 80..]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn settings_list_the_pieces_with_the_persons_words_and_say_when_icebows_changed_under_them() {
        let stale = serde_json::to_string(&Changed { words: "Mine.".into(), from: "Icebow's, before.".into() });
        let theirs = Theirs::from_kept(
            [("tools".to_owned(), stale.unwrap()), changed("tidying", "Leave every branch as it is.")],
            ["tools".to_owned()],
            ["tidying".to_owned()],
            String::new(),
            String::new(),
        );
        let listed = theirs.listed(
            Path::new("/icebow"),
            &Here {
                machine: "Studio PC (Windows 11, x86_64)".into(),
                providers: "Codex (@codex)".into(),
                rex: "LinuxBox (1 session)".into(),
                forges: "codeberg.org.".into(),
            },
        );
        let of = |id: &str| listed.iter().find(|piece| piece.id == id).unwrap();
        assert_eq!(of("machine").icebows, "This computer: Studio PC (Windows 11, x86_64)");
        assert_eq!(of("providers").icebows, "Available providers on this host: Codex (@codex)");
        assert_eq!(of("rex").icebows, "Rex servers: LinuxBox (1 session)");
        assert_eq!(of("forges").icebows, "Connected forges: codeberg.org.");
        assert!(!of("forges").changeable);
        assert!(!of("providers").changeable);
        assert!(!of("machine").changeable);
        assert!(!of("rex").changeable);
        assert_eq!((of("tools").yours.as_deref(), of("tools").moved), (Some("Mine."), true));
        assert_eq!(
            (of("tidying").yours.as_deref(), of("tidying").moved),
            (Some("Leave every branch as it is."), false)
        );
        assert!(of("tools").off && !of("tidying").off);
        assert!(
            of("tools").icebows.contains("preview_*")
                && of("tools").icebows.contains("canvas_*")
                && of("tools").icebows.contains("claim")
                && of("tools").icebows.contains("release_claim")
                && of("tools").icebows.contains("new_team")
                && of("tools").icebows.contains("standalone")
        );
        assert!(of("tidying").deleted && !of("tools").deleted);
        assert!(
            of("handing")
                .icebows
                .ends_with(&Path::new("/icebow").join("handed").join("<session>").display().to_string())
        );
        assert!(!of("handing").changeable && of("tidying").changeable);
        assert_eq!(of("tools").goes_to, "To sessions with Icebow\u{2019}s tools");
        assert_eq!(of("icebow").goes_to, "");
        assert_eq!(of("tidying").goes_to, "To sessions in a git repository");
        assert_eq!(of("no-project").goes_to, "To sessions with no project");
        assert!(of("no-project").changeable);
    }
}
