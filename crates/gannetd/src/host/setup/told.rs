//! What Gannet tells each agent it starts, after the agent's own system prompt: piece by piece,
//! some only to the sessions they concern. Most pieces say what is there, not how to work, and
//! the person may turn any of them off or put their own words in its place; only those that say
//! how Gannet itself works stay as they are. The person's own words, and their AGENTS.md in
//! Gannet's home, come after all of them.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use anyhow::{Result, bail};
use gannet_proto::Instruction;
use serde::{Deserialize, Serialize};

/// The sessions a piece is told to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Goes {
    Every,
    /// Those that have Gannet's own tools.
    Tools,
    /// Those working in a git repository.
    Git,
    /// Those with Gannet's tools, working in a GitHub repository with GitHub integration enabled.
    ToolsInGitHub,
    /// Those with browsers of their own.
    Browser,
}

/// A folder of the session's, named after a piece's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Folder {
    Handed,
    Received,
}

struct Piece {
    id: &'static str,
    name: &'static str,
    words: &'static str,
    goes: Goes,
    then: Option<Folder>,
    /// The person may turn it off or put their own words in its place.
    changeable: bool,
}

/// A piece that says how Gannet works: told as it is.
const fn working(id: &'static str, name: &'static str, words: &'static str, goes: Goes, then: Folder) -> Piece {
    Piece { id, name, words, goes, then: Some(then), changeable: false }
}

/// A piece the person may turn off or reword.
const fn theirs(id: &'static str, name: &'static str, words: &'static str, goes: Goes) -> Piece {
    Piece { id, name, words, goes, then: None, changeable: true }
}

const PIECES: [Piece; 9] = [
    Piece {
        id: "gannet",
        name: "Working inside Gannet",
        words: "You are working inside Gannet: a person hands you work from any of their devices, often a phone, and \
                follows it there. Gannet shows them your steps, every file you change, and your last message of a \
                turn in full as Markdown, whose first sentence is how their list sums up the work. Files they attach \
                reach you as paths on this computer; work of theirs they point at comes as a few lines after what \
                they said.",
        goes: Goes::Every,
        then: None,
        changeable: false,
    },
    working(
        "handing",
        "Handing over files",
        "To hand them a file (a build, an export, a report), copy it into this folder and Gannet offers it on \
         whichever device they hold:",
        Goes::Every,
        Folder::Handed,
    ),
    working(
        "others",
        "Other sessions",
        "Name a session you write about by its id, as w7, or as w7 on The studio PC for one on another computer: \
         Gannet shows the person which session each is. Files other sessions hand back arrive in this folder:",
        Goes::Tools,
        Folder::Received,
    ),
    theirs(
        "pictures",
        "Showing pictures",
        "Gannet shows an image in your message on whichever device they hold when you include it as Markdown with \
         its full path, ![what it shows](/path/to/it.png): put in any screenshot or image you capture or make.",
        Goes::Every,
    ),
    theirs(
        "waits",
        "Keeping the wait short",
        "The person's time is precious and they may be away from this computer. Keep the total wait short: run the \
         tests your change touches rather than the whole suite, and before a step that may take minutes, say how \
         long and why. A command that stops to ask something or hangs waits where no one sees it, so give commands \
         the flags that keep them from asking and a hard time limit when they may run long. Their messages reach \
         you while you work; answer them before going on.",
        Goes::Every,
    ),
    theirs(
        "tools",
        "Gannet\u{2019}s tools",
        "Gannet's own tools (its gannet MCP server) each say how to use them: list_computers, list_agents, \
         start_session and message_session to inspect available providers, models, and quota and to work on the \
         person's other computers and sessions; run_on_computer to run a shell command \
         directly on another paired computer; list_terminals and read_terminal to inspect open terminals and read \
         their recent output; claim and release_claim to take turns with other sessions here on the screen, a \
         simulator, a shared build folder or a push — keep claims brief and granular: never claim a resource (such as \
         \"the screen\" or \"iOS simulator\") while compiling, building, or preparing, only claim immediately before \
         using it, and call release_claim as soon as that short step finishes; ask_to_allow to request system \
         permissions (screen, accessibility or protected files) when the OS refuses; draw to show a diagram; \
         canvas_open, canvas_update and canvas_read to show and update interactive HTML canvases (prototypes, \
         dashboards, tables or tools) in Gannet's Right Stage; list_roles and read_role_result to read right-side \
         @role sidecars such as @reviewer or @brainstormer; list_role_configs and configure_role to inspect or \
         propose changes to @role definitions with a one-tap confirmation card.",
        Goes::Tools,
    ),
    theirs(
        "tidying",
        "Tidying up after a merge",
        "Once work is merged, Gannet removes the session's own worktree. Delete its remote branch and any other \
         worktree or branch you made for it, if it holds nothing unmerged or uncommitted, never a branch the \
         person chose.",
        Goes::Git,
    ),
    theirs(
        "github-habits",
        "GitHub habits",
        "Use link_github_item, watch_pull_request and read_ci_logs to follow GitHub work in Gannet. Never run \
         gh pr merge or gh pr review --approve yourself: use request_github_approval with expected_head_sha so \
         the person approves with one tap. Prefer plain gh commands to per-item gh api loops, which use up \
         their shared GitHub quota.",
        Goes::ToolsInGitHub,
    ),
    theirs(
        "browsing",
        "Looking at web pages",
        "To see a web page as the person would, one you made and serve on this computer or any other, use \
         agent-browser (`agent-browser skills get core` shows how): its browsers are this session's own and close \
         once the session goes quiet.",
        Goes::Browser,
    ),
];

/// How long the person's words in place of a piece may be, and their own words, in characters.
const PIECE_WORDS: usize = 4_000;
const OWN_WORDS: usize = 10_000;
/// How much of their AGENTS.md is told, in characters.
const OWN_FILE: usize = 40_000;

/// The person's words in place of a piece's, with Gannet's words for it as they were then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Changed {
    words: String,
    from: String,
}

/// The person's words: in place of the pieces they changed, which pieces they turned off or
/// removed, and their own after Gannet's, typed and in their AGENTS.md.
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
        let read = |(id, kept): (String, String)| Some((id, serde_json::from_str::<Changed>(&kept).ok()?));
        let (changed, emptied): (HashMap<_, _>, HashMap<_, _>) =
            changed.into_iter().filter_map(read).partition(|(_, changed)| !changed.words.trim().is_empty());
        // Words emptied before pieces could be turned off said nothing, as off does now.
        let off = off.into_iter().chain(emptied.into_keys()).collect();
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

    fn changed(&self, piece: &Piece) -> Option<&Changed> {
        self.changed.get(piece.id).filter(|_| piece.changeable)
    }

    fn words(&self, piece: &Piece) -> &str {
        self.changed(piece).map_or(piece.words, |changed| changed.words.as_str())
    }

    /// What Gannet tells the agent of a session that `has` what it has, in the person's words where
    /// they put theirs, and without the pieces they turned off or removed.
    pub(super) fn told(&self, has: &Has) -> String {
        let said = PIECES
            .iter()
            .filter(|piece| piece.goes.to(has) && !self.is_off(piece) && !self.is_deleted(piece))
            .map(|piece| {
                let words = self.words(piece).trim();
                match piece.then {
                    Some(Folder::Handed) => format!("{words} {}", has.handed.display()),
                    Some(Folder::Received) => format!("{words} {}", has.received.display()),
                    None => words.to_owned(),
                }
            });
        let gannets = said.collect::<Vec<_>>().join(" ");
        [gannets.as_str(), self.own.trim(), self.file.trim()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Each piece Gannet tells agents on this host, as Settings shows it: the folders named after
    /// some as each session's own under `home`.
    pub(super) fn listed(&self, home: &Path) -> Vec<Instruction> {
        let named = |folder: Folder| {
            let under = match folder {
                Folder::Handed => "handed",
                Folder::Received => "received",
            };
            home.join(under).join("<session>").display().to_string()
        };
        let shown = |piece: &Piece| {
            let changed = self.changed(piece);
            let gannets = match piece.then {
                Some(folder) => format!("{} {}", piece.words, named(folder)),
                None => piece.words.to_owned(),
            };
            Instruction {
                id: piece.id.to_owned(),
                name: piece.name.to_owned(),
                goes_to: piece.goes.said().to_owned(),
                gannets,
                yours: changed.map(|changed| changed.words.clone()),
                changeable: piece.changeable,
                moved: changed.is_some_and(|changed| changed.from != piece.words),
                off: self.is_off(piece),
                deleted: self.is_deleted(piece),
            }
        };
        PIECES.iter().map(shown).collect()
    }
}

/// What the host keeps for the person's words in place of a piece.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Kept {
    /// Gannet's own, which it keeps no copy of.
    Gannets,
    Theirs(String),
    /// None: the piece is turned off.
    Off,
}

fn changeable(id: &str) -> Result<&'static Piece> {
    let Some(piece) = PIECES.iter().find(|piece| piece.id == id) else {
        bail!("Gannet tells agents nothing called {id}. This host may need updating.")
    };
    if !piece.changeable {
        bail!("{} is how Gannet works, so it stays in Gannet\u{2019}s words.", piece.name)
    }
    Ok(piece)
}

/// What the host keeps for the person's `words` in place of the piece `id`. An error for a piece
/// that says how Gannet works.
pub(super) fn kept(id: &str, words: &str) -> Result<Kept> {
    let piece = changeable(id)?;
    if words.chars().count() > PIECE_WORDS {
        bail!("That is too long: words in place of Gannet\u{2019}s are {PIECE_WORDS} characters at most.")
    }
    Ok(match words.trim() {
        "" => Kept::Off,
        same if same == piece.words => Kept::Gannets,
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
        bail!("That is too long: words in place of Gannet\u{2019}s are {PIECE_WORDS} characters at most.")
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

/// The person's AGENTS.md in Gannet's `home`, as much as is told of it; empty when they keep none.
pub(super) fn own_file(home: &Path) -> String {
    let path = home.join("AGENTS.md");
    let Ok(text) = std::fs::read_to_string(&path) else { return String::new() };
    match text.char_indices().nth(OWN_FILE) {
        Some((cut, _)) => format!("{}\n\u{2026}[cut short; the whole file: {}]", &text[..cut], path.display()),
        None => text,
    }
}

/// What a session has, which some pieces are told only with: Gannet's own tools, browsers of its
/// own, a git repository among its folders, and its folders for the files it hands over and those
/// handed back to it.
pub(in crate::host) struct Has<'a> {
    pub tools: bool,
    pub browser: bool,
    pub git: bool,
    pub github: bool,
    pub handed: &'a Path,
    pub received: &'a Path,
}

impl Goes {
    fn to(self, has: &Has) -> bool {
        match self {
            Goes::Every => true,
            Goes::Tools => has.tools,
            Goes::Git => has.git,
            Goes::ToolsInGitHub => has.tools && has.github,
            Goes::Browser => has.browser,
        }
    }

    /// The sessions it goes to, for the person, when not every one.
    fn said(self) -> &'static str {
        match self {
            Goes::Every => "",
            Goes::Tools => "To sessions with Gannet\u{2019}s tools",
            Goes::Git => "To sessions in a git repository",
            Goes::ToolsInGitHub => "To sessions with Gannet\u{2019}s tools, in a GitHub repository",
            Goes::Browser => "To sessions with browsers of their own",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(tools: bool, browser: bool, git: bool, github: bool) -> Has<'static> {
        Has {
            tools,
            browser,
            git,
            github,
            handed: Path::new("/gannet/handed/w8"),
            received: Path::new("/gannet/received/w8"),
        }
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
    fn an_agent_hears_of_its_browser_and_its_repository_only_when_its_session_has_them() {
        let theirs = Theirs::default();
        let bare = theirs.told(&has(true, false, false, false));
        assert!(!bare.contains("agent-browser") && !bare.contains(words("tidying")), "{bare}");
        assert!(!bare.contains(words("github-habits")) && !bare.contains("link_github_item"), "{bare}");
        assert_eq!(theirs.told(&has(true, true, false, false)), format!("{bare} {}", words("browsing")));
        let in_non_github_git = theirs.told(&has(true, false, true, false));
        assert!(
            in_non_github_git.contains(words("tidying"))
                && !in_non_github_git.contains(words("github-habits"))
                && !in_non_github_git.contains("link_github_item"),
            "{in_non_github_git}"
        );
        let in_github = theirs.told(&has(true, false, true, true));
        assert!(in_github.contains(words("tidying")) && in_github.contains(words("github-habits")), "{in_github}");
        let without_tools = theirs.told(&has(false, false, true, true));
        assert!(without_tools.contains(words("tidying")) && !without_tools.contains(words("github-habits")));
    }

    #[test]
    fn an_agent_is_told_where_to_hand_files_and_with_gannets_tools_where_they_come_back() {
        let theirs = Theirs::default();
        let told_with = theirs.told(&has(true, false, false, false));
        assert!(told_with.contains(&format!("{} /gannet/handed/w8 ", words("handing"))), "{told_with}");
        assert!(told_with.contains(&format!("{} /gannet/received/w8 ", words("others"))), "{told_with}");
        let told_without = theirs.told(&has(false, false, false, false));
        assert!(told_without.contains(&format!("{} /gannet/handed/w8 ", words("handing"))), "{told_without}");
        assert!(!told_without.contains("claim"), "{told_without}");
    }

    #[test]
    fn the_persons_words_stand_in_place_of_a_piece_one_turned_off_says_nothing_and_their_own_come_last() {
        let theirs = Theirs::from_kept(
            [changed("tidying", "Leave every branch as it is.")],
            ["waits".to_owned(), "handing".to_owned()],
            ["browsing".to_owned(), "handing".to_owned()],
            "Answer in French.".to_owned(),
            "Use British spelling.\n".to_owned(),
        );
        let told = theirs.told(&has(true, true, true, true));
        assert!(told.contains(" Leave every branch as it is. "), "{told}");
        assert!(!told.contains(words("tidying")) && !told.contains("The person's time is precious"), "{told}");
        assert!(!told.contains("agent-browser"), "a removed template is not told: {told}");
        assert!(told.contains(words("handing")), "what Gannet's features need cannot be turned off: {told}");
        assert!(told.ends_with("\n\nAnswer in French.\n\nUse British spelling."), "{told}");
    }

    #[test]
    fn words_emptied_before_pieces_could_be_turned_off_turn_it_off() {
        let emptied = serde_json::to_string(&Changed { words: String::new(), from: words("waits").into() }).unwrap();
        let theirs = Theirs::from_kept([("waits".to_owned(), emptied)], [], [], String::new(), String::new());
        let waits = theirs.listed(Path::new("/gannet")).into_iter().find(|piece| piece.id == "waits").unwrap();
        assert!(waits.off && !waits.deleted && waits.yours.is_none());
    }

    #[test]
    fn gannets_own_words_are_kept_as_no_change_empty_as_off_and_how_gannet_works_stays_as_it_is() {
        assert_eq!(kept("tidying", words("tidying")).unwrap(), Kept::Gannets);
        assert_eq!(kept("tidying", "  ").unwrap(), Kept::Off);
        assert!(kept("handing", "Keep files to yourself.").is_err());
        assert!(switchable("handing").is_err() && switchable("browsing").is_ok());
        assert!(kept("nothing-like-it", "Hello").is_err());
        assert!(kept("waits", &"a".repeat(PIECE_WORDS + 1)).is_err());
        assert!(own(&"a".repeat(OWN_WORDS + 1)).is_err());
    }

    #[test]
    fn a_long_agents_md_is_cut_short_where_it_says_so() {
        let home = std::env::temp_dir().join(format!("gannet-told-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(own_file(&home), "");
        std::fs::write(home.join("AGENTS.md"), "é".repeat(OWN_FILE + 5)).unwrap();
        let file = own_file(&home);
        assert!(file.starts_with(&"é".repeat(OWN_FILE)) && file.contains("cut short"), "{}", &file[file.len() - 80..]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn settings_list_the_pieces_with_the_persons_words_and_say_when_gannets_changed_under_them() {
        let stale = serde_json::to_string(&Changed { words: "Mine.".into(), from: "Gannet's, before.".into() });
        let theirs = Theirs::from_kept(
            [("waits".to_owned(), stale.unwrap()), changed("tidying", "Leave every branch as it is.")],
            ["browsing".to_owned()],
            ["github-habits".to_owned()],
            String::new(),
            String::new(),
        );
        let listed = theirs.listed(Path::new("/gannet"));
        let of = |id: &str| listed.iter().find(|piece| piece.id == id).unwrap();
        assert_eq!((of("waits").yours.as_deref(), of("waits").moved), (Some("Mine."), true));
        assert_eq!(
            (of("tidying").yours.as_deref(), of("tidying").moved),
            (Some("Leave every branch as it is."), false)
        );
        assert!(of("browsing").off && !of("tidying").off);
        assert!(of("github-habits").deleted && !of("tidying").deleted);
        assert!(
            of("handing")
                .gannets
                .ends_with(&Path::new("/gannet").join("handed").join("<session>").display().to_string())
        );
        assert!(!of("handing").changeable && of("github-habits").changeable);
        assert_eq!(of("tools").goes_to, "To sessions with Gannet\u{2019}s tools");
        assert_eq!(of("tidying").goes_to, "To sessions in a git repository");
    }
}
