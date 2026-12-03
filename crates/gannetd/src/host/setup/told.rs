//! What Gannet tells each agent it starts, after the agent's own system prompt: piece by piece,
//! some only to the sessions they concern. The person may put their own words in place of the
//! pieces that ask a habit of the agent, not of those Gannet's features need, and add their own
//! words after all of them.

use std::{collections::HashMap, path::Path};

use anyhow::{Result, bail};
use gannet_proto::Instruction;
use serde::{Deserialize, Serialize};

/// The sessions a piece is told to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Goes {
    Every,
    /// Those that have Gannet's own tools.
    Tools,
    /// Those that have Gannet's tools, on a Mac.
    MacTools,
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
    /// The person may put their own words in its place.
    changeable: bool,
}

const fn piece(id: &'static str, name: &'static str, words: &'static str, goes: Goes) -> Piece {
    Piece { id, name, words, goes, then: None, changeable: false }
}

const fn habit(id: &'static str, name: &'static str, words: &'static str, goes: Goes) -> Piece {
    Piece { id, name, words, goes, then: None, changeable: true }
}

const fn naming(id: &'static str, name: &'static str, words: &'static str, goes: Goes, then: Folder) -> Piece {
    Piece { id, name, words, goes, then: Some(then), changeable: false }
}

const PIECES: [Piece; 13] = [
    piece(
        "gannet",
        "Working inside Gannet",
        "You are working inside Gannet: a person hands you work from any of their devices, often a phone, and \
         follows it there. Gannet shows them your last message of a turn in full as Markdown, whose first sentence \
         is how their list sums up the work, and your steps and every file you change, so you need not repeat \
         those. Files they attach reach you as paths on this computer, and work of theirs they point at as a few \
         lines after what they said. Your own tools, commands, skills and settings work here as anywhere.",
        Goes::Every,
    ),
    piece(
        "pictures",
        "Showing pictures",
        "Whenever you capture a screenshot or produce an image (from a UI test, simulator, browser, or the screen), \
         include it in your message as Markdown with its full path, ![what it shows](/path/to/it.png): Gannet shows \
         it on whichever device they hold so they can see what you captured too.",
        Goes::Every,
    ),
    habit(
        "waits",
        "Keeping the wait short",
        "The person's time is precious: keep the total wait short, not just each step. Run only the tests covering \
         your change; the full suite, especially in Rust, only when the change spans most of the code or they ask. \
         Before a step that may take minutes (such as a cold build or screenshot capture), check its cost here \
         (what is already built, how long it took last time, or whether another paired computer already has it warm) \
         and take the shortest way to the same answer. Say how long, why, and what it buys, then go on: they can \
         stop or redirect you from any device. Never leave a background command running silently past your estimate: \
         give it a hard time limit or stop it and say why and what is left. If the person messages or interrupts you \
         while something slow is running, answer them right away (and stop a stalled command if needed) before \
         running any other shell commands. Question slow plans handed over by another session before starting.",
        Goes::Every,
    ),
    piece(
        "unasked",
        "Nothing that waits unseen",
        "Run nothing that can stop to ask something or hang where no one sees it: give a command the flags that \
         keep it from asking, and give any build, test, or capture that may run long a hard time limit so it cannot \
         stall silently.",
        Goes::Every,
    ),
    habit(
        "tidying",
        "Tidying up after a merge",
        "Once work is merged cleanly, tidy up after it: delete its remote branch and any worktree or branch you \
         made here for it, leaving the session's own worktree to Gannet, which removes it once the work lands. \
         Remove only what holds nothing unmerged or uncommitted, never a branch the person chose; if in doubt, \
         leave it and say so.",
        Goes::Every,
    ),
    naming(
        "handing",
        "Handing over files",
        "To hand them a file (a build, an export, a report), copy it into the folder named next: Gannet offers it \
         on whichever device they hold. The folder:",
        Goes::Every,
        Folder::Handed,
    ),
    naming(
        "others",
        "Other sessions and computers",
        "Gannet's tools also reach the person's other sessions and paired computers: list them, start a session on \
         any of those computers with the folders and agent you name, to build, run or check something there, and \
         message a session and hear its answer. Name a session you write about by its id, as w7, and one on \
         another computer with that computer's name too, as w7 on The studio PC: Gannet shows the person which \
         session each is. Files those sessions hand back arrive in the folder named next. The folder:",
        Goes::Tools,
        Folder::Received,
    ),
    piece(
        "claims",
        "Taking turns",
        "Other sessions may be working on this computer too. Before something only one session should do at a time \
         (driving the simulator or the screen, a build that shares a target folder, pushing a branch), claim it \
         with gannet's claim tool, which waits while another session holds it, and release it with release_claim \
         once done.",
        Goes::Tools,
    ),
    piece(
        "drawing",
        "Drawing",
        "When a picture explains something better than words, draw it with gannet's draw tool: Gannet shows it in \
         the conversation. Prefer draw over raw Mermaid blocks for anything beyond a simple flowchart.",
        Goes::Tools,
    ),
    piece(
        "github",
        "Following GitHub work",
        "When working on a GitHub issue or pull request, link it with gannet's link_github_item tool so the person \
         can follow it in Gannet, and use watch_pull_request or read_ci_logs when watching checks.",
        Goes::Tools,
    ),
    habit(
        "github-habits",
        "GitHub habits",
        "Prefer normal gh commands over per-item gh api REST loops so the person's shared GitHub quota is \
         preserved. Never run gh pr merge or gh pr review --approve silently: use request_github_approval with \
         expected_head_sha so the person can approve with one tap from any device.",
        Goes::Tools,
    ),
    piece(
        "allowing",
        "Asking to be allowed",
        "When macOS refuses you the screen, the mouse and keyboard, or a protected folder, gannet's ask_to_allow \
         asks the person for it on the device they hold.",
        Goes::MacTools,
    ),
    piece(
        "browsing",
        "Looking at web pages",
        "To see a web page as the person would, one you made and serve on this computer or any other, use \
         agent-browser (`agent-browser skills get core` shows how): the browsers you open with it are this \
         session's own, closed once the session goes quiet. Open each screenshot you take and include it in your \
         message as Markdown with its full path, so the person sees what you captured here too.",
        Goes::Browser,
    ),
];

/// How long the person's words in place of a piece may be, and their own words, in characters.
const PIECE_WORDS: usize = 4_000;
const OWN_WORDS: usize = 10_000;

/// The person's words in place of a piece's, empty to say nothing, with Gannet's words for it as
/// they were then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Changed {
    words: String,
    from: String,
}

/// The person's words: in place of the pieces they changed, and their own after Gannet's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Theirs {
    changed: HashMap<String, Changed>,
    own: String,
}

impl Theirs {
    /// Their words as the host keeps them: what [`kept`] gave for each piece they changed, by its id,
    /// and their own words.
    pub(super) fn from_kept(changed: impl IntoIterator<Item = (String, String)>, own: String) -> Self {
        let read = |(id, kept): (String, String)| Some((id, serde_json::from_str(&kept).ok()?));
        Self { changed: changed.into_iter().filter_map(read).collect(), own }
    }

    pub(super) fn own(&self) -> &str {
        &self.own
    }

    fn words(&self, piece: &Piece) -> &str {
        let changed = self.changed.get(piece.id).filter(|_| piece.changeable);
        changed.map_or(piece.words, |changed| changed.words.as_str())
    }
}

/// What the host keeps for the person's `words` in place of the piece `id`: `None` when they are
/// Gannet's own, which it keeps no copy of. An error for a piece Gannet's features need.
pub(super) fn kept(id: &str, words: &str) -> Result<Option<String>> {
    let Some(piece) = PIECES.iter().find(|piece| piece.id == id) else {
        bail!("Gannet tells agents nothing called {id}. This host may need updating.")
    };
    if !piece.changeable {
        bail!("{} is how Gannet works, so it stays in Gannet\u{2019}s words.", piece.name)
    }
    if words.chars().count() > PIECE_WORDS {
        bail!("That is too long: words in place of Gannet\u{2019}s are {PIECE_WORDS} characters at most.")
    }
    if words == piece.words {
        return Ok(None);
    }
    Ok(Some(serde_json::to_string(&Changed { words: words.to_owned(), from: piece.words.to_owned() })?))
}

/// The person's own words, as the host keeps them.
pub(super) fn own(words: &str) -> Result<&str> {
    if words.chars().count() > OWN_WORDS {
        bail!("That is too long: your own words are {OWN_WORDS} characters at most.")
    }
    Ok(words)
}

/// What a session has, which some pieces are told only with: Gannet's own tools, browsers of its
/// own, and its folders for the files it hands over and those handed back to it.
pub(in crate::host) struct Has<'a> {
    pub tools: bool,
    pub browser: bool,
    pub handed: &'a Path,
    pub received: &'a Path,
}

impl Goes {
    fn to(self, has: &Has) -> bool {
        match self {
            Goes::Every => true,
            Goes::Tools => has.tools,
            Goes::MacTools => has.tools && cfg!(target_os = "macos"),
            Goes::Browser => has.browser,
        }
    }

    /// The sessions it goes to, for the person, when not every one; `None` for none on this host.
    fn said(self) -> Option<&'static str> {
        match self {
            Goes::Every => Some(""),
            Goes::Tools => Some("To sessions with Gannet\u{2019}s tools"),
            Goes::MacTools => cfg!(target_os = "macos").then_some("To sessions with Gannet\u{2019}s tools"),
            Goes::Browser => Some("To sessions with browsers of their own"),
        }
    }
}

/// What Gannet tells the agent of a session that `has` what it has, in the person's words where
/// they put theirs.
pub(super) fn told(theirs: &Theirs, has: &Has) -> String {
    let said = PIECES.iter().filter(|piece| piece.goes.to(has)).filter_map(|piece| {
        let words = theirs.words(piece).trim();
        let folder = piece.then.map(|folder| match folder {
            Folder::Handed => has.handed,
            Folder::Received => has.received,
        });
        match folder {
            Some(folder) => Some(format!("{words} {}", folder.display())),
            None => (!words.is_empty()).then(|| words.to_owned()),
        }
    });
    let gannets = said.collect::<Vec<_>>().join(" ");
    match theirs.own.trim() {
        "" => gannets,
        own => format!("{gannets}\n\n{own}"),
    }
}

/// Each piece Gannet tells agents on this host, as Settings shows it: the folders named after
/// some as each session's own under `home`.
pub(super) fn listed(theirs: &Theirs, home: &Path) -> Vec<Instruction> {
    let named = |folder: Folder| {
        let under = match folder {
            Folder::Handed => "handed",
            Folder::Received => "received",
        };
        home.join(under).join("<session>").display().to_string()
    };
    let shown = |piece: &Piece| {
        let goes_to = piece.goes.said()?;
        let changed = theirs.changed.get(piece.id).filter(|_| piece.changeable);
        let gannets = match piece.then {
            Some(folder) => format!("{} {}", piece.words, named(folder)),
            None => piece.words.to_owned(),
        };
        Some(Instruction {
            id: piece.id.to_owned(),
            name: piece.name.to_owned(),
            goes_to: goes_to.to_owned(),
            gannets,
            yours: changed.map(|changed| changed.words.clone()),
            changeable: piece.changeable,
            moved: changed.is_some_and(|changed| changed.from != piece.words),
        })
    };
    PIECES.iter().filter_map(shown).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(tools: bool, browser: bool) -> Has<'static> {
        Has { tools, browser, handed: Path::new("/gannet/handed/w8"), received: Path::new("/gannet/received/w8") }
    }

    fn words(id: &str) -> &'static str {
        PIECES.iter().find(|piece| piece.id == id).map(|piece| piece.words).unwrap()
    }

    #[test]
    fn an_agent_hears_of_its_browser_only_when_its_session_has_one() {
        let theirs = Theirs::default();
        let without = told(&theirs, &has(true, false));
        assert!(!without.contains("agent-browser"), "{without}");
        let with = told(&theirs, &has(true, true));
        assert_eq!(with, format!("{without} {}", words("browsing")));
        assert!(told(&theirs, &has(false, true)).ends_with(words("browsing")));
    }

    #[test]
    fn an_agent_is_told_where_to_hand_files_and_with_gannets_tools_where_they_come_back() {
        let theirs = Theirs::default();
        let told_with = told(&theirs, &has(true, false));
        assert!(told_with.contains(&format!("{} /gannet/handed/w8 ", words("handing"))), "{told_with}");
        assert!(told_with.contains(&format!("{} /gannet/received/w8 ", words("others"))), "{told_with}");
        let told_without = told(&theirs, &has(false, false));
        assert!(told_without.ends_with(&format!("{} /gannet/handed/w8", words("handing"))), "{told_without}");
        assert!(!told_without.contains("claim"), "{told_without}");
    }

    #[test]
    fn the_persons_words_stand_in_place_of_a_habit_and_their_own_come_after_gannets() {
        let kept = |id: &str, words: &str| (id.to_owned(), kept(id, words).unwrap().unwrap());
        let changed = [kept("tidying", "Leave every branch as it is."), kept("waits", "")];
        let theirs = Theirs::from_kept(changed, "Answer in French.".to_owned());
        let told = told(&theirs, &has(true, false));
        assert!(told.contains(" Leave every branch as it is. "), "{told}");
        assert!(!told.contains(words("tidying")) && !told.contains("The person's time is precious"), "{told}");
        assert!(told.contains(words("unasked")), "{told}");
        assert!(told.ends_with("\n\nAnswer in French."), "{told}");
    }

    #[test]
    fn gannets_own_words_are_kept_as_no_change_and_what_its_features_need_stays_as_it_is() {
        assert_eq!(kept("tidying", words("tidying")).unwrap(), None);
        assert!(kept("handing", "Keep files to yourself.").is_err());
        assert!(kept("nothing-like-it", "Hello").is_err());
        assert!(kept("waits", &"a".repeat(PIECE_WORDS + 1)).is_err());
        assert!(own(&"a".repeat(OWN_WORDS + 1)).is_err());
    }

    #[test]
    fn settings_list_the_pieces_with_the_persons_words_and_say_when_gannets_changed_under_them() {
        let stale = serde_json::to_string(&Changed { words: "Mine.".into(), from: "Gannet's, before.".into() });
        let fresh = kept("tidying", "Leave every branch as it is.").unwrap().unwrap();
        let theirs =
            Theirs::from_kept([("waits".to_owned(), stale.unwrap()), ("tidying".to_owned(), fresh)], String::new());
        let listed = listed(&theirs, Path::new("/gannet"));
        let of = |id: &str| listed.iter().find(|piece| piece.id == id).unwrap();
        assert_eq!((of("waits").yours.as_deref(), of("waits").moved), (Some("Mine."), true));
        assert_eq!(
            (of("tidying").yours.as_deref(), of("tidying").moved),
            (Some("Leave every branch as it is."), false)
        );
        assert!(
            of("handing")
                .gannets
                .ends_with(&Path::new("/gannet").join("handed").join("<session>").display().to_string())
        );
        assert!(!of("handing").changeable && of("github-habits").changeable);
        assert_eq!(of("github").goes_to, "To sessions with Gannet\u{2019}s tools");
        assert_eq!(listed.iter().any(|piece| piece.id == "allowing"), cfg!(target_os = "macos"));
    }
}
