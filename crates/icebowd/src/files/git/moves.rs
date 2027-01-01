//! When the names of a repository moved and why, as git logs it: a line for each move, the earliest
//! first, in a file for each name. Git forgets them with time, and writes the file anew then.

use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use super::{git, is_object_id, out, refs::Kept};

/// How much of a log is read at first for its last line.
const LINE: u64 = 1024;

/// A time a name moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::files) struct Moved {
    pub to: String,
    /// When, in seconds.
    pub at: u64,
    /// Why, in git's words: `update by push`.
    pub by: String,
}

/// How far the log of a name went, to go on from there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::files) struct Mark {
    /// Where it ended; where it is no file, how many moves it told of.
    end: u64,
    /// Its last line.
    last: Vec<u8>,
}

impl Moved {
    fn read(line: &[u8]) -> Option<Self> {
        let line = String::from_utf8_lossy(line);
        let (who, by) = line.split_once('\t').unwrap_or((&line, ""));
        let to = who.split(' ').nth(1).filter(|to| is_object_id(to))?;
        let at = who.rsplit(' ').nth(1).and_then(|at| at.parse().ok()).unwrap_or(0);
        Some(Self { to: to.to_owned(), at, by: by.trim_end().to_owned() })
    }

    fn all(text: &[u8]) -> Vec<Self> {
        text.split(|byte| *byte == b'\n').filter_map(Self::read).collect()
    }
}

/// The file with the log of `name`, which need not be there: none when git has to be asked for it.
fn log_of(folder: &Path, name: &str) -> Option<PathBuf> {
    let kept = Kept::with_files(folder)?;
    Some(if name == "HEAD" { kept.own.join("logs/HEAD") } else { kept.common.join("logs").join(name) })
}

fn ask(folder: &Path, name: &str) -> Vec<Moved> {
    let asked = ["reflog", "show", "--date=unix", "--format=%H %gd %gs", name, "--"];
    let told = out(git(folder).args(asked)).unwrap_or_default();
    let moved = |line: &str| {
        let mut said = line.splitn(3, ' ');
        let (to, named, by) = (said.next()?, said.next()?, said.next().unwrap_or_default());
        let at = named.rsplit_once('{').and_then(|(_, at)| at.trim_end_matches('}').parse().ok()).unwrap_or(0);
        Some(Moved { to: to.to_owned(), at, by: by.to_owned() })
    };
    String::from_utf8_lossy(&told).lines().rev().filter_map(moved).collect()
}

/// The times `name` moved here, the earliest first.
pub(in crate::files) fn moves(folder: &Path, name: &str) -> Vec<Moved> {
    match log_of(folder, name) {
        Some(log) => Moved::all(&fs::read(log).unwrap_or_default()),
        None => ask(folder, name),
    }
}

/// The last time `name` moved here.
pub(in crate::files) fn last_move(folder: &Path, name: &str) -> Option<Moved> {
    match log_of(folder, name) {
        Some(log) => Moved::read(&end_of(&mut File::open(log).ok()?).ok()?.last),
        None => ask(folder, name).pop(),
    }
}

/// How far the log of `name` goes now.
pub(in crate::files) fn mark(folder: &Path, name: &str) -> Mark {
    match log_of(folder, name) {
        Some(log) => File::open(log).and_then(|mut log| end_of(&mut log)).unwrap_or_default(),
        None => Mark { end: ask(folder, name).len() as u64, last: Vec::new() },
    }
}

/// The times `name` moved here since its log went as far as `mark`.
pub(in crate::files) fn moves_since(folder: &Path, name: &str, mark: &Mark) -> Vec<Moved> {
    match log_of(folder, name) {
        Some(log) => File::open(log).and_then(|mut log| since(&mut log, mark)).unwrap_or_default(),
        None => ask(folder, name).into_iter().skip(mark.end as usize).collect(),
    }
}

/// Where `log` ends and its last line, without reading what is before it.
fn end_of(log: &mut (impl Read + Seek)) -> io::Result<Mark> {
    let end = log.seek(SeekFrom::End(0))?;
    let mut room = LINE;
    loop {
        let from = end.saturating_sub(room);
        log.seek(SeekFrom::Start(from))?;
        let mut last = Vec::new();
        log.by_ref().take(end - from).read_to_end(&mut last)?;
        let before = last.split_last().and_then(|(_, line)| line.iter().rposition(|byte| *byte == b'\n'));
        if let Some(before) = before {
            last.drain(..=before);
        } else if from > 0 {
            room *= 4;
            continue;
        }
        return Ok(Mark { end, last });
    }
}

/// What `log` tells of since it went as far as `mark`. Only that is read, unless the log was written
/// anew meanwhile, without what it had forgotten: the line it went to is looked for in it then, and where
/// that is gone too, what came no earlier is told.
fn since(log: &mut (impl Read + Seek), mark: &Mark) -> io::Result<Vec<Moved>> {
    let mut text = Vec::new();
    if log.seek(SeekFrom::End(0))? >= mark.end {
        log.seek(SeekFrom::Start(mark.end.saturating_sub(mark.last.len() as u64)))?;
        log.read_to_end(&mut text)?;
        if let Some(new) = text.strip_prefix(mark.last.as_slice()) {
            return Ok(Moved::all(new));
        }
        text.clear();
    }
    log.rewind()?;
    log.read_to_end(&mut text)?;
    let mut lines = text.split_inclusive(|byte| *byte == b'\n');
    if lines.any(|line| line == mark.last) {
        return Ok(lines.filter_map(Moved::read).collect());
    }
    let from = Moved::read(&mark.last).map_or(0, |last| last.at);
    Ok(Moved::all(&text).into_iter().filter(|moved| moved.at >= from).collect())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::files::tests::{repository, run};

    #[test]
    fn moves_are_read_as_git_says_them() {
        let (home, repo) = repository("refs-moves");
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "second\n\nmore"]);
        run(&repo, &["switch", "--quiet", "-c", "ebb"]);
        let before = mark(&repo, "HEAD");
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "third"]);
        for name in ["HEAD", "refs/heads/ebb"] {
            let said = run(&repo, &["reflog", "show", "--format=%H %gs", name, "--"]);
            let read: Vec<_> = moves(&repo, name).iter().rev().map(|one| format!("{} {}", one.to, one.by)).collect();
            assert_eq!(read, said.lines().collect::<Vec<_>>());
            assert_eq!(last_move(&repo, name), moves(&repo, name).pop());
            assert_eq!(ask(&repo, name), moves(&repo, name), "as git is asked where it keeps no such file");
        }
        assert_eq!(moves_since(&repo, "HEAD", &before), last_move(&repo, "HEAD").into_iter().collect::<Vec<_>>());
        assert_eq!((moves(&repo, "refs/heads/none"), last_move(&repo, "refs/heads/none")), (Vec::new(), None));
        assert_eq!(
            moves_since(&repo, "refs/heads/ebb", &mark(&repo, "refs/heads/none")),
            moves(&repo, "refs/heads/ebb")
        );
        let _ = fs::remove_dir_all(home);
    }

    /// A log that knows how much of it was read.
    struct Told(Cursor<Vec<u8>>, usize);

    impl Read for Told {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            let read = self.0.read(into)?;
            self.1 += read;
            Ok(read)
        }
    }

    impl Seek for Told {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.0.seek(to)
        }
    }

    fn line(nth: u64, why: &str) -> String {
        format!("{:040x} {:040x} Ada <ada@example.com> {} +0000\t{why}\n", nth, nth + 1, 1_000 + nth)
    }

    fn log(of: std::ops::Range<u64>) -> Told {
        Told(Cursor::new(of.map(|nth| line(nth, "commit: tides")).collect::<String>().into_bytes()), 0)
    }

    fn times(log: &mut Told, mark: &Mark) -> Vec<u64> {
        since(log, mark).unwrap().into_iter().map(|moved| moved.at - 1_000).collect()
    }

    #[test]
    fn a_log_is_read_on_from_where_it_went_to() {
        let before = end_of(&mut log(0..5_000)).unwrap();
        assert_eq!(before.last, line(4_999, "commit: tides").into_bytes());
        let mut more = log(0..5_003);
        assert_eq!(times(&mut more, &before), [5_000, 5_001, 5_002]);
        assert!(more.1 < 1_000, "{} bytes were read", more.1);
        let mut same = log(0..5_000);
        end_of(&mut same).unwrap();
        assert_eq!(times(&mut same, &before), [0_u64; 0]);
        assert!(same.1 < 2_000, "{} bytes were read", same.1);
        assert_eq!(times(&mut log(0..3), &Mark::default()), [0, 1, 2], "there was none yet");

        let long = line(3, &"tide ".repeat(2_000));
        let mut ends_long = log(0..3);
        ends_long.0.get_mut().extend(long.bytes());
        assert_eq!(end_of(&mut ends_long).unwrap().last, long.as_bytes());
    }

    #[test]
    fn a_log_written_anew_tells_what_came_since_all_the_same() {
        let before = end_of(&mut log(0..50)).unwrap();
        assert_eq!(times(&mut log(20..53), &before), [50, 51, 52], "it is shorter");
        assert_eq!(times(&mut log(20..150), &before), (50..150).collect::<Vec<_>>(), "it is longer");
        assert_eq!(times(&mut log(51..53), &before), [51, 52], "the last line is forgotten too");
        assert_eq!(times(&mut log(51..250), &before), (51..250).collect::<Vec<_>>());
        assert_eq!(times(&mut log(0..0), &before), [0_u64; 0]);
        let mut unreached = log(0..40);
        unreached.0.get_mut().extend(line(60, "commit: storms").bytes());
        assert_eq!(times(&mut unreached, &before), [60], "what came before is not told where the last line went alone");
    }
}
