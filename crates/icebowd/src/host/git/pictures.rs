//! The pictures a pull request or issue on GitHub shows. GitHub gives those of a private repository
//! only to who is signed in, which an app loading them by their address is not: the host fetches
//! them with `gh` instead, when asked for behind a door of its own.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use icebow_proto::{GitHubComment, GitHubDetail, PullSummary};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use crate::{
    attached::looks_like_image,
    files::{self, forge::urls_in},
    router::{self, Door, Told},
};

/// How many pictures the door knows at most, those told of longest ago forgotten first.
const MOST: usize = 2048;
/// How many are fetched at once, each by a `gh` of its own.
const AT_ONCE: usize = 4;
const ENDINGS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "svg"];

/// A picture the door serves by `name`: what `gh api` is asked for in `folder`.
struct Known {
    name: String,
    folder: PathBuf,
    asked: String,
}

pub(crate) struct Pictures {
    door: Mutex<Option<Door>>,
    known: Arc<Mutex<Vec<Known>>>,
    fetching: Arc<Semaphore>,
}

impl Pictures {
    pub(crate) fn new() -> Self {
        Self { door: Mutex::default(), known: Arc::default(), fetching: Arc::new(Semaphore::new(AT_ONCE)) }
    }

    pub(crate) fn serves(&self, port: u16) -> bool {
        self.door.lock().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(|door| door.port() == port)
    }

    /// Fills in where the pictures GitHub keeps for `detail`, read in `folder`, load from.
    pub(crate) fn place(&self, folder: &Path, detail: &mut GitHubDetail) {
        let said = |comments: &[GitHubComment]| comments.iter().map(|c| c.body.clone()).collect::<Vec<_>>();
        let (texts, pull) = match &*detail {
            GitHubDetail::Pull(pull) if pull.summary.forge.is_github() => {
                let mut texts = said(&pull.comments);
                texts.extend(pull.threads.iter().flat_map(|thread| said(&thread.entries())));
                texts.push(pull.body.clone());
                (texts, Some(&pull.summary))
            }
            GitHubDetail::Issue(issue) if issue.summary.forge.is_github() => {
                let mut texts = said(&issue.comments);
                texts.push(issue.body.clone());
                (texts, None)
            }
            _ => return,
        };
        let asked: BTreeMap<String, String> = texts
            .iter()
            .flat_map(|text| urls_in(text))
            .filter_map(|url| Some((url.to_owned(), asked_for(url, pull)?)))
            .collect();
        *detail.pictures_mut() = self.known_as(folder, asked);
    }

    /// Where the door serves each of `asked`, by the address it is written with.
    fn known_as(&self, folder: &Path, asked: BTreeMap<String, String>) -> BTreeMap<String, String> {
        if asked.is_empty() {
            return BTreeMap::new();
        }
        let from = match self.files() {
            Ok(from) => from,
            Err(why) => {
                eprintln!("icebowd: could not serve the pictures of a GitHub page: {why:#}");
                return BTreeMap::new();
            }
        };
        let mut known = self.known.lock().unwrap_or_else(|p| p.into_inner());
        let placed = asked
            .into_iter()
            .map(|(url, asked)| {
                let name = name_of(&asked);
                known.retain(|one| one.name != name);
                let address = format!("{from}{name}");
                known.push(Known { name, folder: folder.to_path_buf(), asked });
                (url, address)
            })
            .collect();
        let excess = known.len().saturating_sub(MOST);
        known.drain(..excess);
        placed
    }

    /// The address the door serves pictures under, opened when first asked for.
    fn files(&self) -> anyhow::Result<String> {
        let mut door = self.door.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(door) = &*door {
            return Ok(door.files());
        }
        let (known, fetching) = (self.known.clone(), self.fetching.clone());
        let told = move |path: &str, asked: &HashMap<String, String>| {
            let name = asked.get("name").filter(|_| path == router::GET)?;
            let (folder, asked) = {
                let known = known.lock().unwrap_or_else(|p| p.into_inner());
                known.iter().find(|one| one.name == *name).map(|one| (one.folder.clone(), one.asked.clone()))?
            };
            // The door answers on a thread that may wait.
            let fetched = tokio::runtime::Handle::current().block_on(async {
                let _turn = fetching.acquire().await?;
                files::github::raw(&folder, &asked).await
            });
            match fetched {
                Ok(bytes) => Some(Told::Picture(kind_of(&bytes)?, bytes)),
                Err(why) => {
                    eprintln!("icebowd: could not fetch a picture from GitHub: {why:#}");
                    None
                }
            }
        };
        let opened = router::open("", Arc::new(told))?;
        let files = opened.files();
        *door = Some(opened);
        Ok(files)
    }
}

fn name_of(asked: &str) -> String {
    Sha256::digest(asked.as_bytes())[..16].iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What `gh api` is asked for to fetch the picture at `url`: a file of a repository, or one attached
/// to a comment. `None` for what is no picture GitHub keeps.
///
/// A picture on the branch of `pull` is asked for at its head commit, which outlives the branch.
fn asked_for(url: &str, pull: Option<&PullSummary>) -> Option<String> {
    let plain = url.split(['?', '#']).next()?;
    let (owner, repo, at) = if let Some(rest) = plain.strip_prefix("https://github.com/") {
        if rest.strip_prefix("user-attachments/assets/").is_some_and(is_name) {
            return Some(plain.to_owned());
        }
        let mut parts = rest.splitn(4, '/');
        let (owner, repo, kind, at) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        match kind {
            "blob" | "raw" => (owner, repo, at),
            // Where attachments were kept before.
            "assets" if [owner, repo].into_iter().chain(at.split('/')).all(is_name) => return Some(plain.to_owned()),
            _ => return None,
        }
    } else {
        let mut parts = plain.strip_prefix("https://raw.githubusercontent.com/")?.splitn(3, '/');
        (parts.next()?, parts.next()?, parts.next()?)
    };
    let at = at.strip_prefix("refs/heads/").unwrap_or(at);
    let after = |branch: &str| at.strip_prefix(branch)?.strip_prefix('/').filter(|_| !branch.is_empty());
    let here = pull.filter(|pull| pull.repo.eq_ignore_ascii_case(&format!("{owner}/{repo}")));
    let (commit, path) = here
        .and_then(|pull| {
            let head = (!pull.fork && !pull.head_sha.is_empty()).then(|| after(&pull.head_branch)).flatten();
            head.map(|path| (pull.head_sha.as_str(), path))
                .or_else(|| after(&pull.base_branch).map(|path| (pull.base_branch.as_str(), path)))
        })
        .or_else(|| at.split_once('/'))?;
    let ending = path.rsplit_once('.')?.1.to_ascii_lowercase();
    let whole = is_name(owner) && is_name(repo) && is_path(commit) && is_path(path);
    (whole && ENDINGS.contains(&ending.as_str()))
        .then(|| format!("repos/{owner}/{repo}/contents/{path}?ref={}", commit.replace('+', "%2B")))
}

fn is_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// Whether `path` stays where it is put in an address: no step up, and nothing that ends a path.
fn is_path(path: &str) -> bool {
    path.split('/').all(|step| !matches!(step.to_ascii_lowercase().replace("%2e", ".").as_str(), "" | "." | ".."))
        && path.bytes().all(|b| b.is_ascii_alphanumeric() || b"/-_.~%+@,=".contains(&b))
}

/// What picture `bytes` are, by how they begin.
fn kind_of(bytes: &[u8]) -> Option<&'static str> {
    let drawn = || {
        let start = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);
        let start = start.trim_start_matches('\u{feff}').trim_start();
        let prefaced = start.starts_with("<?xml") || start.starts_with("<!");
        (start.starts_with("<svg") || prefaced && start.contains("<svg")).then_some("image/svg+xml")
    };
    let kinds = ["image/png", "image/jpeg", "image/gif", "image/webp"];
    kinds.into_iter().find(|kind| looks_like_image(kind, bytes)).or_else(drawn)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pull() -> PullSummary {
        PullSummary {
            repo: "ada/storefront".into(),
            head_branch: "ada/tide-fix".into(),
            base_branch: "main".into(),
            head_sha: "abc123".into(),
            ..PullSummary::default()
        }
    }

    #[test]
    fn a_picture_on_the_branch_of_a_pull_request_is_asked_for_at_its_head_commit() {
        let at_head = Some("repos/ada/storefront/contents/docs/plate.png?ref=abc123".to_owned());
        for url in [
            "https://github.com/ada/storefront/blob/ada/tide-fix/docs/plate.png?raw=true",
            "https://github.com/Ada/Storefront/raw/ada/tide-fix/docs/plate.png",
            "https://raw.githubusercontent.com/ada/storefront/refs/heads/ada/tide-fix/docs/plate.png?token=old",
        ] {
            let asked = asked_for(url, Some(&pull())).map(|asked| asked.to_ascii_lowercase());
            assert_eq!(asked, at_head, "{url}");
        }
        let fork = PullSummary { fork: true, head_branch: "main".into(), ..pull() };
        assert_eq!(
            asked_for("https://github.com/ada/storefront/blob/main/a.png", Some(&fork)).as_deref(),
            Some("repos/ada/storefront/contents/a.png?ref=main"),
            "the branch of a fork is not one of this repository"
        );
    }

    #[test]
    fn only_pictures_github_keeps_are_asked_for() {
        let asked = |url| asked_for(url, None);
        assert_eq!(
            asked("https://github.com/ada/tides/blob/v1/My%20chart.SVG").as_deref(),
            Some("repos/ada/tides/contents/My%20chart.SVG?ref=v1")
        );
        for attached in [
            "https://github.com/user-attachments/assets/25addea2-357a-42c0-a1c8-fba0163382cc",
            "https://github.com/ada/tides/assets/1234/25addea2-357a-42c0-a1c8-fba0163382cc",
        ] {
            assert_eq!(asked(attached).as_deref(), Some(attached));
        }
        for other in [
            "https://img.shields.io/badge/ok-green.png",
            "https://github.com/ada/tides/pull/12",
            "https://github.com/ada/tides/blob/main/src/lib.rs",
            "https://github.com/ada/tides/actions/workflows/ci.yml/badge.svg",
            "https://github.com/ada/tides/blob/main/../../../../user.png",
            "https://github.com/ada/tides/blob/main/%2E%2e/user.png",
            "https://github.com/../tides/blob/main/a.png",
            "https://github.com/user-attachments/assets/../a.png",
            "https://github.com.evil.example/ada/tides/blob/main/a.png",
        ] {
            assert_eq!(asked(other), None, "{other}");
        }
    }

    #[test]
    fn a_picture_is_known_by_how_it_begins() {
        assert_eq!(kind_of(b"\x89PNG\r\n\x1a\n"), Some("image/png"));
        assert_eq!(kind_of(b"<?xml version=\"1.0\"?>\n<svg/>"), Some("image/svg+xml"));
        assert_eq!(kind_of(b"<!DOCTYPE html><html></html>"), None);
        assert_eq!(kind_of(b""), None);
    }
}
