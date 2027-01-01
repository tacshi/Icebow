//! How long a turn's bookends take in a repository, and how many times git is started for them.
//! Run with `cargo test -p icebowd --lib -- --ignored --nocapture snapshot::bench`.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use super::{how_many_changed, look};
use crate::files::{
    Branch, Remotes, destination,
    forge::{ForgeProvider as _, ForgeRegistry},
    git::spawned,
    git_state, git_work_seen, on_branch, stashed,
    tests::{repository, run},
};

const TURNS: u32 = 8;

/// A repository of some size with a remote, and a worktree on a branch of its own.
fn project(name: &str) -> (PathBuf, PathBuf) {
    let (home, repo) = repository(name);
    for folder in 0..20 {
        let at = repo.join(format!("src/part-{folder}"));
        std::fs::create_dir_all(&at).unwrap();
        for file in 0..20 {
            std::fs::write(at.join(format!("file-{file}.rs")), format!("fn tide_{folder}_{file}() {{}}\n").repeat(40))
                .unwrap();
        }
    }
    run(&repo, &["add", "--all"]);
    run(&repo, &["commit", "--quiet", "-m", "parts"]);
    let remote = home.join("origin.git");
    run(&home, &["init", "--quiet", "--bare", &remote.to_string_lossy()]);
    run(&repo, &["remote", "add", "origin", &remote.to_string_lossy()]);
    run(&repo, &["push", "--quiet", "-u", "origin", "main"]);
    let apart = home.join("apart");
    run(&repo, &["worktree", "add", "--quiet", "-b", "w-tides", &apart.to_string_lossy(), "origin/main"]);
    (home, apart)
}

struct Bookends {
    scratch: PathBuf,
    folder: PathBuf,
    forge: Arc<ForgeRegistry>,
}

impl Bookends {
    /// What is done as a turn begins, and as it ends, around `work`. Gives how long both took, and how
    /// many times git was started.
    fn around(&self, turn: u32, work: impl FnOnce(&Path)) -> (Duration, usize) {
        let folder = &self.folder;
        let (started, began) = (spawned(), Instant::now());
        let before = look(&self.scratch, folder, &format!("refs/icebow/turns/w1/{turn}/before")).unwrap().commit;
        let remotes = Remotes::of(folder);
        let (spent, asked) = (began.elapsed(), spawned() - started);

        work(folder);

        let (started, began) = (spawned(), Instant::now());
        let after = look(&self.scratch, folder, &format!("refs/icebow/turns/w1/{turn}/after")).unwrap();
        let files = how_many_changed(folder, &before, &after.commit).unwrap();
        let own = Branch::of_its_own(folder);
        let moved = remotes.head_moved(folder);
        let pushed = remotes.pushed_all_since(folder);
        let work = git_work_seen(folder, &after, self.forge.detect_remote(folder).is_some(), &[]);
        std::hint::black_box((files, own, moved, pushed, work));
        (spent + began.elapsed(), asked + spawned() - started)
    }
}

/// Git takes far longer to start than to answer, on Windows above all, so how often it starts is
/// how long a turn's bookends take.
#[test]
fn a_turns_bookends_start_git_six_times_at_most() {
    let (home, folder) = project("bookends");
    let bookends = Bookends { scratch: home.join("tmp"), folder, forge: ForgeRegistry::open(&home.join("home")) };
    bookends.around(1, |_| {});
    let (_, talks) = bookends.around(2, |_| {});
    assert!(talks <= 2, "a turn that changes nothing started git {talks} times");
    let (_, edits) = bookends.around(3, |folder| {
        std::fs::write(folder.join("new.txt"), "new\n").unwrap();
        std::thread::sleep(super::TICK * 3);
    });
    assert!(edits <= 6, "a turn that edits started git {edits} times");
    let (_, pushes) = bookends.around(4, |folder| {
        run(folder, &["add", "--all"]);
        run(folder, &["commit", "--quiet", "-m", "more"]);
        run(folder, &["push", "--quiet", "-u", "origin", "HEAD"]);
    });
    assert!(pushes <= 6, "a turn that commits and pushes started git {pushes} times");
    let _ = std::fs::remove_dir_all(home);
}

/// All that a session's Git panel says of one checkout.
#[test]
fn how_a_checkout_stands_starts_git_twice_at_most() {
    let (home, folder) = project("stands");
    let forge = ForgeRegistry::open(&home.join("home"));
    let looked = || {
        let started = spawned();
        let has_forge = forge.detect_remote(&folder).is_some();
        let told = git_state(&folder, has_forge, &[]).unwrap();
        let rest = (destination(&folder), on_branch(&folder), stashed(&folder, "w1"), forge.opens_pulls(&folder));
        std::hint::black_box(rest);
        (told.work, spawned() - started)
    };
    looked();
    run(&folder, &["commit", "--quiet", "--allow-empty", "-m", "ahead"]);
    std::fs::write(folder.join("new.txt"), "new\n").unwrap();
    let (work, started) = looked();
    assert!(work.dirty && work.unpushed, "{work:?}");
    assert!(started <= 2, "git was started {started} times");
    let (again, started) = looked();
    assert_eq!((again, started), (work, 1), "what was told of the commits is not asked again");
    let _ = std::fs::remove_dir_all(home);
}

#[test]
#[ignore = "a benchmark"]
fn a_turns_bookends() {
    let (home, folder) = project("bench");
    let bookends = Bookends { scratch: home.join("tmp"), folder, forge: ForgeRegistry::open(&home.join("home")) };
    let mut turn = 0;
    let mut measured = |what: &str, work: &dyn Fn(&Path, u32)| {
        let (mut spent, mut asked) = (Duration::ZERO, 0);
        for _ in 0..TURNS {
            turn += 1;
            let (took, times) = bookends.around(turn, |folder| work(folder, turn));
            spent += took;
            asked += times;
        }
        let each = spent.as_secs_f64() * 1000.0 / f64::from(TURNS);
        println!("{what:<28} {each:>8.1} ms   {:>5.1} times git", asked as f64 / f64::from(TURNS));
    };
    measured("a turn that only talks", &|_, _| {});
    measured("a turn that edits", &|folder, turn| {
        for file in 0..5 {
            std::fs::write(folder.join(format!("src/part-1/file-{file}.rs")), format!("// {turn}\n")).unwrap();
        }
        std::fs::write(folder.join(format!("new-{turn}.txt")), "new\n").unwrap();
    });
    measured("a turn that commits", &|folder, turn| {
        std::fs::write(folder.join("src/part-2/file-1.rs"), format!("// {turn}\n")).unwrap();
        run(folder, &["add", "--all"]);
        run(folder, &["commit", "--quiet", "-m", "more"]);
    });
    measured("a turn that pushes", &|folder, turn| {
        std::fs::write(folder.join("src/part-3/file-1.rs"), format!("// {turn}\n")).unwrap();
        run(folder, &["add", "--all"]);
        run(folder, &["commit", "--quiet", "-m", "more"]);
        run(folder, &["push", "--quiet", "-u", "origin", "HEAD"]);
    });
    let _ = std::fs::remove_dir_all(home);
}
