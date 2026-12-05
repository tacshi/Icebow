//! What Alton tells each agent it starts, after the agent's own system prompt: piece by piece,
//! some only to the sessions they concern. Most pieces say what is there, not how to work, and
//! the person may turn any of them off or put their own words in its place; only those that say
//! how Alton itself works stay as they are. The person's own words, and their AGENTS.md in
//! Alton's home, come after all of them.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use alton_proto::Instruction;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

/// The sessions a piece is told to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Goes {
    Every,
    /// Those that have Alton's own tools.
    Tools,
    /// Those working in a git repository.
    Git,
    /// Those with Alton's tools, working in a GitHub repository with GitHub integration enabled.
    ToolsInGitHub,
    /// Those with browsers of their own.
    Browser,
    /// Those with `agent-desktop` installed.
    Desktop,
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

/// A piece that says how Alton works: told as it is.
const fn working(id: &'static str, name: &'static str, words: &'static str, goes: Goes, then: Folder) -> Piece {
    Piece { id, name, words, goes, then: Some(then), changeable: false }
}

/// A piece the person may turn off or reword.
const fn theirs(id: &'static str, name: &'static str, words: &'static str, goes: Goes) -> Piece {
    Piece { id, name, words, goes, then: None, changeable: true }
}

const PIECES: [Piece; 11] = [
    Piece {
        id: "alton",
        name: "Working inside Alton",
        words: "You are working inside Alton: the person hands you work from any device, often a phone, and follows \
                it there. Alton shows your steps, every changed file, and your final Markdown message (its first \
                sentence summarizes the work in their list). Attached files arrive as local paths; quoted work \
                appears as a few lines below their message.",
        goes: Goes::Every,
        then: None,
        changeable: false,
    },
    working(
        "handing",
        "Handing over files",
        "To hand over a file (build, export, report), copy it into this folder so Alton offers it on any device:",
        Goes::Every,
        Folder::Handed,
    ),
    working(
        "others",
        "Other sessions",
        "Reference other sessions by id (`w7`, or `w7 on The studio PC` for another computer) so Alton links them. \
         Files handed back by other sessions arrive in:",
        Goes::Tools,
        Folder::Received,
    ),
    theirs(
        "pictures",
        "Showing pictures",
        "Include any screenshot or image you capture or generate as Markdown with its absolute path, \
         `![what it shows](/path/to/it.png)`, so Alton renders it on any device.",
        Goes::Every,
    ),
    theirs(
        "waits",
        "Keeping the wait short",
        "Keep total wait time short\u{2014}the person may be away from this computer. Run only the tests your change \
         touches rather than the full suite, and warn before multi-minute steps (how long and why). Pass \
         non-interactive flags and hard timeouts so commands never hang waiting for input. Answer mid-turn messages \
         before continuing.",
        Goes::Every,
    ),
    theirs(
        "tools",
        "Alton\u{2019}s tools",
        "Alton's MCP server (`alton`) provides tools whose schemas describe their arguments:\n\
         - Multi-device & sessions: `list_computers`, `list_agents`, `start_session`, `message_session`, \
         `run_on_computer`\n\
         - Terminals & dev servers: `list_terminals`, `read_terminal`, `start_dev_server`, `stop_dev_server`\n\
         - Shared resources: `claim` and `release_claim` for the screen, simulators, shared build folders, or \
         pushes\u{2014}keep claims brief: never hold one while compiling, building, or preparing; claim right before \
         use and release immediately after\n\
         - OS permissions: `ask_to_allow` when the OS refuses screen, accessibility, or protected-file access\n\
         - Visuals & `@role` sidecars: `draw` (SVG), `canvas_open`/`canvas_update`/`canvas_read` (interactive Right \
         Stage HTML), `list_roles`/`read_role_result`/`list_role_configs`/`configure_role`",
        Goes::Tools,
    ),
    theirs(
        "dev-servers",
        "Running dev servers",
        "Use `start_dev_server` instead of backgrounding with `&` or `nohup` whenever you need a long-running dev \
         server\u{2014}whether for local verification or to let the person preview live changes. Bind to \
         loopback on an unprivileged port (1024+) and include the `http://localhost:<port>` link in your reply: \
         Alton surfaces the server in the session and automatically tunnels that link on paired desktops when Allow \
         localhost previews is enabled. Stop temporary servers you only needed for testing (`stop_dev_server`); \
         leave preview servers running when the person asked to see the app (Alton cleans them up when the session \
         settles).",
        Goes::Tools,
    ),
    theirs(
        "tidying",
        "Tidying up after a merge",
        "Once work is merged, Alton removes the session's own worktree. Delete its remote branch and any extra \
         worktree or branch you created if nothing unmerged or uncommitted remains\u{2014}never delete a branch the \
         person chose.",
        Goes::Git,
    ),
    theirs(
        "github-habits",
        "GitHub habits",
        "Use `link_github_item`, `watch_pull_request`, and `read_ci_logs` to track PRs/issues in Alton. Never run \
         `gh pr merge` or `gh pr review --approve` directly\u{2014}call `request_github_approval` with \
         `expected_head_sha` for one-tap approval. Prefer plain `gh` commands over per-item `gh api` loops to \
         preserve shared GitHub quota.",
        Goes::ToolsInGitHub,
    ),
    theirs(
        "browsing",
        "Looking at web pages",
        "Prioritise `agent-browser` (installed and isolated to this session) over built-in browser tools, ad-hoc \
         Playwright/Puppeteer scripts, or raw `curl` whenever you need to open, inspect, interact with, test, or \
         screenshot any web page or web app (local or remote). Run `agent-browser skills get core` before first use \
         (`agent-browser skills list` for specialized skills like `electron`). Its browsers are this session's own \
         and close automatically when the session ends.",
        Goes::Browser,
    ),
    theirs(
        "desktop",
        "Operating desktop apps",
        "Prioritise `agent-desktop` (installed and scoped to this session's snapshot namespace) over \
         AppleScript/`osascript`, GUI scripting, raw `screencapture`/coordinate clicks, or generic computer-use \
         tools whenever you need to observe, test, or operate native desktop apps, windows, menus, dialogs, or OS \
         UI. Run `agent-desktop skills get desktop` before first use (`agent-desktop skills get platform` for OS \
         specifics). It runs headless via native accessibility trees by default\u{2014}never pass `--headed` unless \
         the person explicitly asks, and use `ask_to_allow` if OS permissions are denied.",
        Goes::Desktop,
    ),
];

/// How long the person's words in place of a piece may be, and their own words, in characters.
const PIECE_WORDS: usize = 4_000;
const OWN_WORDS: usize = 10_000;
/// How much of their AGENTS.md is told, in characters.
const OWN_FILE: usize = 40_000;

/// The person's words in place of a piece's, with Alton's words for it as they were then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Changed {
    words: String,
    from: String,
}

/// The person's words: in place of the pieces they changed, which pieces they turned off or
/// removed, and their own after Alton's, typed and in their AGENTS.md.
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

    /// What Alton tells the agent of a session that `has` what it has, in the person's words where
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
        let altons = said.collect::<Vec<_>>().join("\n\n");
        [altons.as_str(), self.own.trim(), self.file.trim()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Each piece Alton tells agents on this host, as Settings shows it: the folders named after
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
            let altons = match piece.then {
                Some(folder) => format!("{} {}", piece.words, named(folder)),
                None => piece.words.to_owned(),
            };
            Instruction {
                id: piece.id.to_owned(),
                name: piece.name.to_owned(),
                goes_to: piece.goes.said().to_owned(),
                altons,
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
    /// Alton's own, which it keeps no copy of.
    Altons,
    Theirs(String),
    /// None: the piece is turned off.
    Off,
}

fn changeable(id: &str) -> Result<&'static Piece> {
    let Some(piece) = PIECES.iter().find(|piece| piece.id == id) else {
        bail!("Alton tells agents nothing called {id}. This host may need updating.")
    };
    if !piece.changeable {
        bail!("{} is how Alton works, so it stays in Alton\u{2019}s words.", piece.name)
    }
    Ok(piece)
}

/// What the host keeps for the person's `words` in place of the piece `id`. An error for a piece
/// that says how Alton works.
pub(super) fn kept(id: &str, words: &str) -> Result<Kept> {
    let piece = changeable(id)?;
    if words.chars().count() > PIECE_WORDS {
        bail!("That is too long: words in place of Alton\u{2019}s are {PIECE_WORDS} characters at most.")
    }
    Ok(match words.trim() {
        "" => Kept::Off,
        same if same == piece.words => Kept::Altons,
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
        bail!("That is too long: words in place of Alton\u{2019}s are {PIECE_WORDS} characters at most.")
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

/// The person's AGENTS.md in Alton's `home`, as much as is told of it; empty when they keep none.
pub(super) fn own_file(home: &Path) -> String {
    let path = home.join("AGENTS.md");
    let Ok(text) = std::fs::read_to_string(&path) else { return String::new() };
    match text.char_indices().nth(OWN_FILE) {
        Some((cut, _)) => format!("{}\n\u{2026}[cut short; the whole file: {}]", &text[..cut], path.display()),
        None => text,
    }
}

/// What a session has, which some pieces are told only with: Alton's own tools, browsers of its
/// own, `agent-desktop`, a git repository among its folders, and its folders for the files it
/// hands over and those handed back to it.
pub(in crate::host) struct Has<'a> {
    pub tools: bool,
    pub browser: bool,
    pub desktop: bool,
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
            Goes::Desktop => has.desktop,
        }
    }

    /// The sessions it goes to, for the person, when not every one.
    fn said(self) -> &'static str {
        match self {
            Goes::Every => "",
            Goes::Tools => "To sessions with Alton\u{2019}s tools",
            Goes::Git => "To sessions in a git repository",
            Goes::ToolsInGitHub => "To sessions with Alton\u{2019}s tools, in a GitHub repository",
            Goes::Browser => "To sessions with browsers of their own",
            Goes::Desktop => "To sessions with agent-desktop",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(tools: bool, browser: bool, desktop: bool, git: bool, github: bool) -> Has<'static> {
        Has {
            tools,
            browser,
            desktop,
            git,
            github,
            handed: Path::new("/alton/handed/w8"),
            received: Path::new("/alton/received/w8"),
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
    fn an_agent_hears_of_its_browser_desktop_and_repository_only_when_its_session_has_them() {
        let theirs = Theirs::default();
        let bare = theirs.told(&has(true, false, false, false, false));
        assert!(
            !bare.contains("agent-browser") && !bare.contains("agent-desktop") && !bare.contains(words("tidying")),
            "{bare}"
        );
        assert!(!bare.contains(words("github-habits")) && !bare.contains("link_github_item"), "{bare}");
        assert_eq!(theirs.told(&has(true, true, false, false, false)), format!("{bare}\n\n{}", words("browsing")));
        assert_eq!(theirs.told(&has(true, false, true, false, false)), format!("{bare}\n\n{}", words("desktop")));
        assert_eq!(
            theirs.told(&has(true, true, true, false, false)),
            format!("{bare}\n\n{}\n\n{}", words("browsing"), words("desktop"))
        );
        let in_non_github_git = theirs.told(&has(true, false, false, true, false));
        assert!(
            in_non_github_git.contains(words("tidying"))
                && !in_non_github_git.contains(words("github-habits"))
                && !in_non_github_git.contains("link_github_item"),
            "{in_non_github_git}"
        );
        let in_github = theirs.told(&has(true, false, false, true, true));
        assert!(in_github.contains(words("tidying")) && in_github.contains(words("github-habits")), "{in_github}");
        let without_tools = theirs.told(&has(false, false, false, true, true));
        assert!(without_tools.contains(words("tidying")) && !without_tools.contains(words("github-habits")));
    }

    #[test]
    fn an_agent_is_told_where_to_hand_files_and_with_altons_tools_where_they_come_back() {
        let theirs = Theirs::default();
        let told_with = theirs.told(&has(true, false, false, false, false));
        assert!(told_with.contains(&format!("{} /alton/handed/w8\n\n", words("handing"))), "{told_with}");
        assert!(told_with.contains(&format!("{} /alton/received/w8\n\n", words("others"))), "{told_with}");
        let told_without = theirs.told(&has(false, false, false, false, false));
        assert!(told_without.contains(&format!("{} /alton/handed/w8\n\n", words("handing"))), "{told_without}");
        assert!(!told_without.contains("claim"), "{told_without}");
    }

    #[test]
    fn the_persons_words_stand_in_place_of_a_piece_one_turned_off_says_nothing_and_their_own_come_last() {
        let theirs = Theirs::from_kept(
            [changed("tidying", "Leave every branch as it is.")],
            ["waits".to_owned(), "handing".to_owned()],
            ["browsing".to_owned(), "desktop".to_owned(), "handing".to_owned()],
            "Answer in French.".to_owned(),
            "Use British spelling.\n".to_owned(),
        );
        let told = theirs.told(&has(true, true, true, true, true));
        assert!(told.contains("\n\nLeave every branch as it is.\n\n"), "{told}");
        assert!(!told.contains(words("tidying")) && !told.contains(words("waits")), "{told}");
        assert!(!told.contains("agent-browser"), "a removed template is not told: {told}");
        assert!(!told.contains("agent-desktop"), "a removed desktop template is not told: {told}");
        assert!(told.contains(words("handing")), "what Alton's features need cannot be turned off: {told}");
        assert!(told.ends_with("\n\nAnswer in French.\n\nUse British spelling."), "{told}");
    }

    #[test]
    fn words_emptied_before_pieces_could_be_turned_off_turn_it_off() {
        let emptied = serde_json::to_string(&Changed { words: String::new(), from: words("waits").into() }).unwrap();
        let theirs = Theirs::from_kept([("waits".to_owned(), emptied)], [], [], String::new(), String::new());
        let waits = theirs.listed(Path::new("/alton")).into_iter().find(|piece| piece.id == "waits").unwrap();
        assert!(waits.off && !waits.deleted && waits.yours.is_none());
    }

    #[test]
    fn altons_own_words_are_kept_as_no_change_empty_as_off_and_how_alton_works_stays_as_it_is() {
        assert_eq!(kept("tidying", words("tidying")).unwrap(), Kept::Altons);
        assert_eq!(kept("tidying", "  ").unwrap(), Kept::Off);
        assert!(kept("handing", "Keep files to yourself.").is_err());
        assert!(switchable("handing").is_err() && switchable("browsing").is_ok() && switchable("desktop").is_ok());
        assert!(kept("nothing-like-it", "Hello").is_err());
        assert!(kept("waits", &"a".repeat(PIECE_WORDS + 1)).is_err());
        assert!(own(&"a".repeat(OWN_WORDS + 1)).is_err());
    }

    #[test]
    fn a_long_agents_md_is_cut_short_where_it_says_so() {
        let home = std::env::temp_dir().join(format!("alton-told-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(own_file(&home), "");
        std::fs::write(home.join("AGENTS.md"), "é".repeat(OWN_FILE + 5)).unwrap();
        let file = own_file(&home);
        assert!(file.starts_with(&"é".repeat(OWN_FILE)) && file.contains("cut short"), "{}", &file[file.len() - 80..]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn settings_list_the_pieces_with_the_persons_words_and_say_when_altons_changed_under_them() {
        let stale = serde_json::to_string(&Changed { words: "Mine.".into(), from: "Alton's, before.".into() });
        let theirs = Theirs::from_kept(
            [("waits".to_owned(), stale.unwrap()), changed("tidying", "Leave every branch as it is.")],
            ["browsing".to_owned()],
            ["github-habits".to_owned()],
            String::new(),
            String::new(),
        );
        let listed = theirs.listed(Path::new("/alton"));
        let of = |id: &str| listed.iter().find(|piece| piece.id == id).unwrap();
        assert_eq!((of("waits").yours.as_deref(), of("waits").moved), (Some("Mine."), true));
        assert_eq!(
            (of("tidying").yours.as_deref(), of("tidying").moved),
            (Some("Leave every branch as it is."), false)
        );
        assert!(of("browsing").off && !of("tidying").off);
        assert!(of("github-habits").deleted && !of("tidying").deleted);
        assert!(
            of("handing").altons.ends_with(&Path::new("/alton").join("handed").join("<session>").display().to_string())
        );
        assert!(!of("handing").changeable && of("github-habits").changeable);
        assert_eq!(of("tools").goes_to, "To sessions with Alton\u{2019}s tools");
        assert_eq!(of("tidying").goes_to, "To sessions in a git repository");
        assert_eq!(of("desktop").goes_to, "To sessions with agent-desktop");
    }
}
