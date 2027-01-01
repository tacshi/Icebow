//! Puts a repository's files back as an earlier snapshot has them. Only the files that changed in
//! the spans given are touched, so what anyone else changed meanwhile stays as it is, and so do the
//! branch, its commits and what is staged.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::File,
    io::Read as _,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};

use super::{changed, keep, record, scratch_index};
use crate::files::git::{fed, git, out, word};

/// The kind Git gives another repository kept inside this one, whose files are not this one's.
const SUBMODULE: &str = "160000";

/// A stretch of work: the snapshots from before and after it, with no `after` for one cut short.
pub(crate) struct Span {
    pub before: String,
    pub after: Option<String>,
}

/// Whether `folder` still holds the snapshot `commit`.
pub(crate) fn has_snapshot(folder: &Path, commit: &str) -> bool {
    out(git(folder).args(["cat-file", "-e", &format!("{commit}^{{tree}}")])).is_ok()
}

/// A repository to put back: what changed there over `spans`, the first being the earliest.
pub(crate) struct Repository {
    pub folder: PathBuf,
    pub spans: Vec<Span>,
}

/// What was put back in a repository: how it was until then, how it is since, and which files.
struct Done<'a> {
    folder: &'a Path,
    was: String,
    is: String,
    touched: HashSet<String>,
}

/// Puts back what changed in `repositories`, as it was before it all, and says how many files that
/// was. What a person made of a file between two spans is theirs: it goes back to that, and no
/// further. How the files were until now is kept first, at `name`; should it fail half way, in any
/// of them, they all return to that.
pub(crate) fn put_back(scratch: &Path, repositories: &[Repository], name: &str) -> Result<u32> {
    let (mut count, mut done) = (0, Vec::<Done>::new());
    for Repository { folder, spans } in repositories {
        if spans.is_empty() {
            continue;
        }
        let one = || -> Result<(u32, Done)> {
            let was = record(scratch, folder, name)?;
            let mut ways = ways_back(folder, spans, &was)?.into_iter();
            let (mut is, mut touched) = ways.next().unwrap_or_else(|| (was.clone(), HashSet::new()));
            for (before, paths) in ways {
                is = laid_over(scratch, folder, &is, &before, &paths)?;
                touched.extend(paths);
            }
            let count = take_to(scratch, folder, &was, &is, &touched)?;
            Ok((count, Done { folder, was, is, touched }))
        };
        match one() {
            Ok((files, one)) => {
                count += files;
                done.push(one);
            }
            Err(why) => {
                let mut why = why.context(format!("in {}", folder.display()));
                for Done { folder, was, is, touched } in done.into_iter().rev() {
                    if let Err(also) = take_to(scratch, folder, &is, &was, &touched) {
                        why = why.context(format!("{} was put back, and stays so: {also:#}", folder.display()));
                    }
                }
                return Err(why);
            }
        }
    }
    Ok(count)
}

/// The snapshot each file that changed over `spans` goes back to, with the files that do. Those nobody
/// else changed between two spans go back to before them all, and the others to before the first span
/// after that: one that no such span changed stays as it is. Where a span was cut short and another
/// followed, nobody can tell what was done in it from what a person did until then: all of it counts as
/// theirs.
fn ways_back(folder: &Path, spans: &[Span], now: &str) -> Result<BTreeMap<String, HashSet<String>>> {
    let paths = |from: &str, to: &str| -> Result<Vec<String>> {
        let changed = if from == to { Vec::new() } else { changed(folder, from, to)? };
        Ok(changed.into_iter().map(|file| file.path).collect())
    };
    let mut back: HashMap<String, &str> = HashMap::new();
    let mut left: Option<&str> = None;
    for (at, span) in spans.iter().enumerate() {
        if let Some(left) = left {
            for path in paths(left, &span.before)? {
                back.remove(&path);
            }
        }
        let unseen = if at + 1 == spans.len() { now } else { &span.before };
        let after = span.after.as_deref().unwrap_or(unseen);
        for path in paths(&span.before, after)? {
            back.entry(path).or_insert(&span.before);
        }
        left = Some(after);
    }
    let mut ways: BTreeMap<String, HashSet<String>> = BTreeMap::new();
    for (path, before) in back {
        ways.entry(before.to_owned()).or_default().insert(path);
    }
    Ok(ways)
}

/// The files that may have changed over `spans`, the last of which went on until `end`, and one cut short
/// before it until the next began.
fn touched(folder: &Path, spans: &[Span], end: &str) -> Result<HashSet<String>> {
    let mut touched = HashSet::new();
    for (at, span) in spans.iter().enumerate() {
        let next = spans.get(at + 1).map(|next| next.before.as_str());
        let after = span.after.as_deref().or(next).unwrap_or(end);
        touched.extend(changed(folder, &span.before, after)?.into_iter().map(|file| file.path));
    }
    Ok(touched)
}

/// The files as the last of `spans` left them, but with all that changed over them as it is now: so
/// without what a person took away since, and without what they changed besides. It is kept at
/// `name`; there is none while all of it still is as it was left.
pub(crate) fn what_is_left(scratch: &Path, folder: &Path, spans: &[Span], name: &str) -> Result<Option<String>> {
    let Some(after) = spans.last().and_then(|span| span.after.as_deref()) else { return Ok(None) };
    let touched = touched(folder, spans, after)?;
    let now = record(scratch, folder, name)?;
    let left = laid_over(scratch, folder, after, &now, &touched)?;
    if left == word(git(folder).args(["rev-parse", &format!("{after}^{{tree}}")]))? {
        out(git(folder).args(["update-ref", "-d", name]))?;
        return Ok(None);
    }
    keep(folder, &left, name).map(Some)
}

/// The files as `base` has them, but those `only` names as `over` does.
pub(crate) fn laid_over(
    scratch: &Path,
    folder: &Path,
    base: &str,
    over: &str,
    only: &HashSet<String>,
) -> Result<String> {
    let entries: Vec<u8> = differing(folder, base, over, only)?
        .into_iter()
        .flat_map(|file| format!("{} {}\t{}\0", file.kind, file.object, file.path).into_bytes())
        .collect();
    let index = scratch_index(scratch)?;
    let with = |args: &[&str]| {
        let mut git = git(folder);
        git.env("GIT_INDEX_FILE", &index).args(args);
        git
    };
    let laid = || -> Result<String> {
        out(&mut with(&["read-tree", base]))?;
        fed(&mut with(&["update-index", "-z", "--index-info"]), &entries)?;
        word(&mut with(&["write-tree"]))
    };
    let laid = laid();
    let _ = std::fs::remove_file(&index);
    laid
}

/// A file two snapshots do not have alike, as the second of them has it.
struct Differing {
    path: String,
    /// The kind Git gives it, and what it holds: all zeros when it is not there.
    kind: String,
    object: String,
    gone: bool,
}

/// The files `only` names that `from` and `to` do not have alike.
fn differing(folder: &Path, from: &str, to: &str, only: &HashSet<String>) -> Result<Vec<Differing>> {
    let raw = out(git(folder).args(["diff-tree", "-r", "-z", "--raw", "--no-renames", from, to]))?;
    let mut fields = raw.split(|byte| *byte == 0).map(String::from_utf8_lossy);
    let mut all = Vec::new();
    while let (Some(said), Some(path)) = (fields.next(), fields.next()) {
        let parts: Vec<&str> = said.trim_start_matches(':').split(' ').collect();
        let [was, kind, _, object, how] = parts.as_slice() else { continue };
        if only.contains(path.as_ref()) && *was != SUBMODULE && *kind != SUBMODULE {
            let (kind, object) = ((*kind).to_owned(), (*object).to_owned());
            all.push(Differing { path: path.into_owned(), kind, object, gone: *how == "D" });
        }
    }
    all.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(all)
}

/// Makes the files `only` names, which are as the snapshot `now` has them, as `to` has them, and says
/// how many were not. When that fails half way, they return to how they were.
pub(in crate::files) fn take_to(
    scratch: &Path,
    folder: &Path,
    now: &str,
    to: &str,
    only: &HashSet<String>,
) -> Result<u32> {
    let steps = Steps::between(folder, now, to, only)?;
    let Err(why) = steps.take(scratch, folder, to) else { return Ok(steps.count()) };
    let undone = Steps::between(folder, to, now, only).and_then(|back| back.take(scratch, folder, now));
    Err(match undone {
        Ok(()) => why.context("The files stay as they were"),
        Err(_) => why.context(format!("Some files were put back and some were not. They are kept as {now}")),
    })
}

/// What makes the files as one snapshot has them out of how another does.
struct Steps {
    remove: Vec<String>,
    write: Vec<String>,
}

impl Steps {
    fn between(folder: &Path, from: &str, to: &str, only: &HashSet<String>) -> Result<Self> {
        let (remove, write): (Vec<_>, Vec<_>) =
            differing(folder, from, to, only)?.into_iter().partition(|file| file.gone);
        let paths = |all: Vec<Differing>| all.into_iter().map(|file| file.path).collect();
        Ok(Self { remove: paths(remove), write: paths(write) })
    }

    fn count(&self) -> u32 {
        (self.remove.len() + self.write.len()) as u32
    }

    fn take(&self, scratch: &Path, folder: &Path, to: &str) -> Result<()> {
        for path in &self.remove {
            remove(folder, path)?;
        }
        for path in &self.write {
            let at = folder.join(path);
            // Git would clear what is in a file's way: a folder with all it holds, what it ignores too,
            // or a file where one of the folders it is in was.
            if at.symlink_metadata().is_ok_and(|there| there.is_dir()) && std::fs::remove_dir(&at).is_err() {
                bail!("{path} is a folder now, with other files in it.")
            }
            let mut above = at.ancestors().skip(1).take_while(|above| *above != folder);
            if let Some(above) = above.find(|above| above.symlink_metadata().is_ok_and(|there| !there.is_dir())) {
                bail!("{path} was in a folder that is a file now: {}.", above.display())
            }
        }
        if self.write.is_empty() {
            return Ok(());
        }
        let index = scratch_index(scratch)?;
        let written = self.write_from(folder, &index, to);
        let _ = std::fs::remove_file(&index);
        written
    }

    fn write_from(&self, folder: &Path, index: &Path, to: &str) -> Result<()> {
        out(git(folder).env("GIT_INDEX_FILE", index).args(["read-tree", to]))?;
        let (bare, usual): (Vec<&String>, Vec<&String>) =
            self.write.iter().partition(|path| ends_lines_bare(&folder.join(path)));
        for (paths, endings) in [(usual, &[][..]), (bare, &BARE_ENDINGS[..])] {
            if paths.is_empty() {
                continue;
            }
            let paths: Vec<u8> = paths.into_iter().flat_map(|path| path.bytes().chain([0])).collect();
            let mut git = git(folder);
            git.env("GIT_INDEX_FILE", index).args(endings);
            fed(git.args(["checkout-index", "--force", "-z", "--stdin"]), &paths)?;
        }
        Ok(())
    }
}

/// Has git write lines ending in `\n` alone, unless the repository's attributes say otherwise.
const BARE_ENDINGS: [&str; 4] = ["-c", "core.autocrlf=false", "-c", "core.eol=lf"];

/// Whether the first line of the file at `at` ends in `\n` alone. A snapshot does not say how lines
/// ended where git converts them, as it does on Windows unless told not to: written back as git
/// would, a file an agent wrote with such endings would have every line changed.
fn ends_lines_bare(at: &Path) -> bool {
    const FAR_ENOUGH: u64 = 64 * 1024;
    let mut start = Vec::new();
    let is_file = at.symlink_metadata().is_ok_and(|there| there.is_file());
    if !is_file || File::open(at).and_then(|file| file.take(FAR_ENOUGH).read_to_end(&mut start)).is_err() {
        return false;
    }
    let end = start.iter().position(|byte| *byte == b'\n');
    end.is_some_and(|end| end == 0 || start[end - 1] != b'\r')
}

/// Removes a file, and the folders it leaves empty.
fn remove(folder: &Path, path: &str) -> Result<()> {
    let at = folder.join(path);
    if at.symlink_metadata().is_ok_and(|there| there.is_dir()) {
        return Ok(());
    }
    match std::fs::remove_file(&at) {
        Ok(()) => {}
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => {}
        Err(why) => return Err(why).with_context(|| format!("could not remove {path}")),
    }
    let above = |at: &Path| at.parent().filter(|parent| *parent != folder).map(PathBuf::from);
    let mut parent = above(&at);
    while let Some(empty) = parent.filter(|parent| std::fs::remove_dir(parent).is_ok()) {
        parent = above(&empty);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::{repository, run};

    fn write(repo: &Path, path: &str, text: &str) {
        std::fs::create_dir_all(repo.join(path).parent().unwrap()).unwrap();
        std::fs::write(repo.join(path), text).unwrap();
    }

    fn read(repo: &Path, path: &str) -> Option<String> {
        std::fs::read_to_string(repo.join(path)).ok().map(|text| text.replace("\r\n", "\n"))
    }

    #[test]
    fn what_changed_is_put_back_and_all_else_is_left_alone() {
        let (home, repo) = repository("put-back");
        let scratch = home.join("tmp");
        let kept = |name: &str| record(&scratch, &repo, &format!("refs/icebow/turns/w1/{name}")).unwrap();
        write(&repo, "README.md", "# mine, not committed\n");
        let before = kept("1/before");
        write(&repo, "tides.csv", "changed\n");
        write(&repo, "notes/deep/new.txt", "made\n");
        std::fs::remove_file(repo.join("README.md")).unwrap();
        let after = kept("1/after");
        write(&repo, "theirs.txt", "someone else's, between the turns\n");
        let second = kept("2/before");
        write(&repo, "tides.csv", "changed again\n");
        write(&repo, "theirs.txt", "someone else's, and then the agent's\n");
        write(&repo, "build/out.bin", "ignored\n");
        run(&repo, &["add", "tides.csv"]);
        run(&repo, &["commit", "--quiet", "-m", "agent"]);
        let head = run(&repo, &["rev-parse", "HEAD"]);

        assert!(has_snapshot(&repo, &before));
        assert!(!has_snapshot(&repo, &"0".repeat(40)));
        let spans = [Span { before, after: Some(after) }, Span { before: second, after: None }];
        let name = "refs/icebow/turns/w1/rewound/1";
        let all = [Repository { folder: repo.clone(), spans: spans.into() }];
        assert_eq!(put_back(&scratch, &all, name).unwrap(), 4);

        assert_eq!(read(&repo, "tides.csv").as_deref(), Some("day,high\nmon,04:12\ntue,05:03\n"));
        assert_eq!(read(&repo, "README.md").as_deref(), Some("# mine, not committed\n"));
        assert!(!repo.join("notes").exists(), "the folders left empty go too");
        assert_eq!(read(&repo, "theirs.txt").as_deref(), Some("someone else's, between the turns\n"));
        assert_eq!(read(&repo, "build/out.bin").as_deref(), Some("ignored\n"));
        assert_eq!(run(&repo, &["rev-parse", "HEAD"]), head, "commits stay");
        assert_eq!(run(&repo, &["show", &format!("{name}:tides.csv")]), "changed again");
        assert_eq!(std::fs::read_dir(&scratch).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_file_goes_back_no_further_than_to_what_a_person_made_of_it_between_the_turns() {
        let (home, repo) = repository("between");
        let scratch = home.join("tmp");
        let kept = |name: &str| record(&scratch, &repo, &format!("refs/icebow/turns/w1/{name}")).unwrap();
        let mut spans = Vec::new();
        let mut turn = |writes: &[(&str, &str)]| {
            let before = kept(&format!("{}/before", spans.len() + 1));
            writes.iter().for_each(|(path, text)| write(&repo, path, text));
            spans.push(Span { before, after: Some(kept(&format!("{}/after", spans.len() + 1))) });
        };
        turn(&[("plan.txt", "the agent's\n"), ("tides.csv", "changed\n"), ("list.txt", "the agent's\n")]);
        write(&repo, "plan.txt", "the person's\n");
        write(&repo, "list.txt", "the person's\n");
        write(&repo, "theirs/own.txt", "the person's\n");
        turn(&[("plan.txt", "the agent's again\n"), ("tides.csv", "changed again\n")]);
        turn(&[("plan.txt", "and again\n"), ("theirs/own.txt", "the agent's\n"), ("made.txt", "made\n")]);

        let all = [Repository { folder: repo.clone(), spans }];
        assert_eq!(put_back(&scratch, &all, "refs/icebow/turns/w1/rewound/1").unwrap(), 4);
        for path in ["plan.txt", "theirs/own.txt", "list.txt"] {
            assert_eq!(read(&repo, path).as_deref(), Some("the person's\n"), "{path}");
        }
        assert_eq!(read(&repo, "tides.csv").as_deref(), Some("day,high\nmon,04:12\ntue,05:03\n"));
        assert_eq!(read(&repo, "made.txt"), None);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn what_came_after_a_turn_nobody_saw_the_end_of_is_not_taken_for_its_work() {
        let (home, repo) = repository("unseen-end");
        let scratch = home.join("tmp");
        let kept = |name: &str| record(&scratch, &repo, &format!("refs/icebow/turns/w1/{name}")).unwrap();
        let first = kept("1/before");
        write(&repo, "tides.csv", "changed in the first turn\n");
        write(&repo, "notes.txt", "the person's, while it was stopped\n");
        write(&repo, "plan.txt", "the person's, while it was stopped\n");
        let second = kept("2/before");
        write(&repo, "plan.txt", "the agent's\n");
        write(&repo, "made.txt", "made\n");
        write(&repo, "README.md", "the agent's\n");
        let after = kept("2/after");

        let spans = vec![Span { before: first, after: None }, Span { before: second, after: Some(after) }];
        let all = [Repository { folder: repo.clone(), spans }];
        assert_eq!(put_back(&scratch, &all, "refs/icebow/turns/w1/rewound/1").unwrap(), 3);
        for path in ["notes.txt", "plan.txt"] {
            assert_eq!(read(&repo, path).as_deref(), Some("the person's, while it was stopped\n"), "{path}");
        }
        let tides = read(&repo, "tides.csv");
        assert_eq!(tides.as_deref(), Some("changed in the first turn\n"), "nobody can tell who changed it");
        assert_eq!(read(&repo, "README.md").as_deref(), Some("# tide-tables\n"), "only the second turn changed it");
        assert_eq!(read(&repo, "made.txt"), None);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_file_put_back_keeps_its_line_endings_where_git_converts_them() {
        let (home, repo) = repository("endings");
        run(&repo, &["config", "core.autocrlf", "true"]);
        let scratch = home.join("tmp");
        write(&repo, "bare.txt", "one\ntwo\n");
        write(&repo, "windows.txt", "one\r\ntwo\r\n");
        let before = record(&scratch, &repo, "refs/icebow/turns/w1/1/before").unwrap();
        write(&repo, "bare.txt", "one\nchanged\n");
        write(&repo, "windows.txt", "one\r\nchanged\r\n");

        let all = [Repository { folder: repo.clone(), spans: vec![Span { before, after: None }] }];
        assert_eq!(put_back(&scratch, &all, "refs/icebow/turns/w1/rewound/1").unwrap(), 2);
        let held = |path: &str| std::fs::read_to_string(repo.join(path)).unwrap();
        assert_eq!(held("bare.txt"), "one\ntwo\n");
        assert_eq!(held("windows.txt"), "one\r\ntwo\r\n");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_folder_in_a_files_way_that_holds_ignored_files_stops_it_and_all_returns() {
        let (home, repo) = repository("in-the-way");
        let scratch = home.join("tmp");
        write(&repo, "output", "a file\n");
        let before = record(&scratch, &repo, "refs/icebow/turns/w1/1/before").unwrap();
        std::fs::remove_file(repo.join("output")).unwrap();
        write(&repo, "output/build/kept.bin", "ignored\n");
        write(&repo, "output/seen.txt", "seen\n");
        write(&repo, "tides.csv", "changed\n");

        let all = [Repository { folder: repo.clone(), spans: vec![Span { before, after: None }] }];
        let why = put_back(&scratch, &all, "refs/icebow/turns/w1/rewound/1");
        assert!(format!("{:#}", why.unwrap_err()).contains("stay as they were"));
        assert_eq!(read(&repo, "output/build/kept.bin").as_deref(), Some("ignored\n"));
        assert_eq!(read(&repo, "output/seen.txt").as_deref(), Some("seen\n"));
        assert_eq!(read(&repo, "tides.csv").as_deref(), Some("changed\n"));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_file_where_a_folder_was_is_not_cleared_and_what_was_put_back_elsewhere_returns() {
        let (home, repo) = repository("folder-was");
        let (other_home, other) = repository("folder-was-other");
        let scratch = home.join("tmp");
        let kept = |repo: &Path, name: &str| record(&scratch, repo, &format!("refs/icebow/turns/w1/{name}")).unwrap();
        write(&repo, "notes/day.txt", "one\n");
        let (before, other_before) = (kept(&repo, "1/before"), kept(&other, "1/before"));
        std::fs::remove_dir_all(repo.join("notes")).unwrap();
        write(&other, "tides.csv", "changed\n");
        let (after, other_after) = (kept(&repo, "1/after"), kept(&other, "1/after"));
        write(&repo, "notes", "someone else's\n");

        let all = [
            Repository { folder: other.clone(), spans: vec![Span { before: other_before, after: Some(other_after) }] },
            Repository { folder: repo.clone(), spans: vec![Span { before, after: Some(after) }] },
        ];
        let why = put_back(&scratch, &all, "refs/icebow/turns/w1/rewound/1").unwrap_err();
        assert!(format!("{why:#}").contains("is a file now"), "{why:#}");
        assert_eq!(read(&repo, "notes").as_deref(), Some("someone else's\n"));
        assert_eq!(read(&other, "tides.csv").as_deref(), Some("changed\n"), "one is not put back without the other");
        let _ = std::fs::remove_dir_all(home);
        let _ = std::fs::remove_dir_all(other_home);
    }

    #[test]
    fn what_is_left_of_the_work_leaves_out_what_was_taken_away_and_never_counts_what_else_changed() {
        let (home, repo) = repository("left");
        let scratch = home.join("tmp");
        let kept = |name: &str| record(&scratch, &repo, &format!("refs/icebow/turns/w1/{name}")).unwrap();
        let first = kept("1/before");
        write(&repo, "tides.csv", "changed\n");
        let after_first = kept("1/after");
        write(&repo, "made.txt", "made\n");
        let after_second = kept("2/after");
        let spans = [
            Span { before: first.clone(), after: Some(after_first.clone()) },
            Span { before: after_first, after: Some(after_second.clone()) },
        ];
        let name = "refs/icebow/turns/w1/2/shown";
        write(&repo, "theirs.txt", "the person's own\n");
        assert_eq!(what_is_left(&scratch, &repo, &spans, name).unwrap(), None, "all of it is there");

        run(&repo, &["checkout", "--quiet", "--", "tides.csv"]);
        let left = what_is_left(&scratch, &repo, &spans, name).unwrap().unwrap();
        let paths = |from: &str, to: &str| -> Vec<String> {
            changed(&repo, from, to).unwrap().into_iter().map(|file| file.path).collect()
        };
        assert_eq!(paths(&first, &left), ["made.txt"]);
        let alone = laid_over(&scratch, &repo, &after_second, &left, &HashSet::from(["made.txt".to_owned()])).unwrap();
        assert!(paths(&after_second, &alone).is_empty(), "the file another turn changed is not of this one");
        assert_eq!(std::fs::read_dir(&scratch).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(home);
    }
}
