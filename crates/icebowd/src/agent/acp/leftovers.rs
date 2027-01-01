//! The jobs an agent leaves running when it goes: a server it put in the background, a watcher
//! started in a session of its own. Ending the agent's process group misses those, so every agent
//! carries a mark in its environment, which all it starts inherits.
//!
//! macOS hides the environment of its own programs, as `/bin/sh`, so there what the agent starts is
//! also followed as it happens. Around those found, what is below them or in their group is theirs.

use std::{
    collections::HashSet,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[cfg(target_os = "macos")]
use crate::machine::processes::Lineage;
use crate::machine::processes::{Launch, Process};

const MARK: &str = "ICEBOW_AGENT_RUN";
/// How long a job has to end by itself once asked to.
const GRACE: Duration = Duration::from_secs(2);
const LOOK: Duration = Duration::from_millis(50);
static RUNS: AtomicU64 = AtomicU64::new(0);

/// Servers that one command starts and every later one on the computer shares, in other sessions
/// too. They end by themselves or are meant to stay. These are told by a word they are started with,
/// so one stays even while the command that started it runs on, as `adb logcat` does.
const SHARED_SERVERS: [&str; 3] = [
    "fork-server", // adb
    "org.gradle.launcher.daemon.bootstrap.GradleDaemon",
    "org.jetbrains.kotlin.daemon.KotlinCompileDaemon",
];
/// These look like the commands that use them, but cut themselves loose from what started them.
const LOOSE_SHARED_SERVERS: [&str; 3] = ["sccache", "tmux", "watchman"];

/// What tells the processes of one agent from all others, put on it as it starts.
pub(super) struct Mark(String);

impl Mark {
    pub(super) fn new() -> Self {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_micros());
        Self(format!("{}-{now}-{}", std::process::id(), RUNS.fetch_add(1, Ordering::Relaxed)))
    }

    pub(super) fn variable(&self) -> (&'static str, &str) {
        (MARK, &self.0)
    }

    /// Keeps track of what `agent`, just started with this mark, starts.
    pub(super) fn follow(self, agent: Process) -> Followed {
        Followed {
            entry: format!("{MARK}={}", self.0).into_bytes(),
            #[cfg(target_os = "macos")]
            lineage: Lineage::of(&agent),
            agent,
        }
    }
}

/// An agent whose jobs can be told from everything else running.
pub(super) struct Followed {
    agent: Process,
    /// The mark as it stands in an environment.
    entry: Vec<u8>,
    #[cfg(target_os = "macos")]
    lineage: Option<Lineage>,
}

impl Followed {
    /// What the agent started and is still running outside its process group. To be asked while the
    /// agent runs: once it is gone, nothing tells what was below it.
    pub(super) fn jobs(self) -> Leftovers {
        let jobs = self.escaped();
        Leftovers { of: self, jobs }
    }

    fn escaped(&self) -> Vec<Process> {
        let mut jobs = self.running();
        jobs.retain(|job| job.group != self.agent.group);
        jobs
    }

    fn running(&self) -> Vec<Process> {
        let all = Process::all();
        let marked = |process: &&Process| {
            process.started >= self.agent.started
                && process.launch().is_some_and(|launch| launch.environment.contains(&self.entry))
        };
        #[cfg_attr(not(target_os = "macos"), expect(unused_mut))]
        let mut known: HashSet<i32> = all.iter().filter(marked).map(|process| process.id).collect();
        #[cfg(target_os = "macos")]
        if let Some(lineage) = &self.lineage {
            known.extend(lineage.among(&all));
        }
        started_by(&self.agent, known, &all, |process, loose| {
            process.launch().is_some_and(|launch| is_shared_server(&launch) || (loose && stays_loose(process, &launch)))
        })
    }
}

pub(super) struct Leftovers {
    of: Followed,
    jobs: Vec<Process>,
}

impl Leftovers {
    /// Asks the jobs to end, then ends those that did not, without making the caller wait. When
    /// Icebow itself is quitting, only the asking is sure to happen.
    pub(super) fn end(mut self) {
        // Also catch marked children that left the agent's process group between `jobs()` and `SIGKILL`.
        for job in self.of.escaped() {
            if !self.jobs.contains(&job) {
                self.jobs.push(job);
            }
        }
        if self.jobs.is_empty() {
            return;
        }
        self.jobs.iter().for_each(|job| job.signal(libc::SIGTERM));
        let _ = std::thread::Builder::new().name("agent-leftovers".to_owned()).spawn(move || {
            let until = Instant::now() + GRACE;
            while Instant::now() < until && self.jobs.iter().any(Process::is_running) {
                std::thread::sleep(LOOK);
            }
            // Also what they started since.
            self.jobs.extend(self.of.running());
            self.jobs.iter().for_each(|job| job.signal(libc::SIGKILL));
        });
    }
}

/// The processes among `all` that `agent` started, itself left out: the `known` ones, with all
/// below them and in their groups. One that `stays` is left out with all below it, which is asked
/// with whether the process is loose: that none of the others is its parent.
fn started_by(
    agent: &Process,
    known: HashSet<i32>,
    all: &[Process],
    stays: impl Fn(&Process, bool) -> bool,
) -> Vec<Process> {
    let mut ours = known;
    if all.contains(agent) {
        ours.insert(agent.id);
    }
    let below = |of: &HashSet<i32>, process: &Process| of.contains(&process.parent);
    loop {
        let groups: HashSet<i32> =
            all.iter().filter(|process| ours.contains(&process.id)).map(|process| process.group).collect();
        let before = ours.len();
        ours.extend(
            all.iter()
                .filter(|process| below(&ours, process) || groups.contains(&process.group))
                .map(|process| process.id)
                .collect::<Vec<_>>(),
        );
        if ours.len() == before {
            break;
        }
    }
    let mut staying: HashSet<i32> = all
        .iter()
        .filter(|process| ours.contains(&process.id) && process.id != agent.id)
        .filter(|process| stays(process, !below(&ours, process)))
        .map(|process| process.id)
        .collect();
    loop {
        let more: Vec<i32> = all
            .iter()
            .filter(|process| below(&staying, process) && !staying.contains(&process.id))
            .map(|process| process.id)
            .collect();
        if more.is_empty() {
            break;
        }
        staying.extend(more);
    }
    let own = i32::try_from(std::process::id()).unwrap_or(0);
    all.iter()
        .filter(|process| ours.contains(&process.id) && !staying.contains(&process.id))
        .filter(|process| process.id != agent.id && process.id != own)
        .copied()
        .collect()
}

fn is_shared_server(launch: &Launch) -> bool {
    launch.arguments.iter().any(|word| SHARED_SERVERS.iter().any(|server| word == server.as_bytes()))
}

/// Whether a process that nothing of the agent's is the parent of outlives the agent. An app that a
/// job runs itself, as a browser under test, ends with the job.
fn stays_loose(process: &Process, launch: &Launch) -> bool {
    let named = launch.program.file_name().and_then(|name| name.to_str());
    named.is_some_and(|name| LOOSE_SHARED_SERVERS.contains(&name)) || is_opened_app(process, launch)
}

/// `open` hands its environment on to the app. A runtime inside a framework, as Python's, is built
/// as an app but runs scripts.
#[cfg(target_os = "macos")]
fn is_opened_app(_process: &Process, launch: &Launch) -> bool {
    let program = launch.program.to_string_lossy();
    program.contains(".app/Contents/MacOS/") && !program.contains(".framework/")
}

/// The desktop tells an app it opens which process it became.
#[cfg(not(target_os = "macos"))]
fn is_opened_app(process: &Process, launch: &Launch) -> bool {
    let told = format!("GIO_LAUNCHED_DESKTOP_FILE_PID={}", process.id).into_bytes();
    launch.environment.contains(&told)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(id: i32, parent: i32, group: i32) -> Process {
        Process { id, parent, group, started: 1 }
    }

    fn launched(program: &str, arguments: &[&str]) -> Launch {
        Launch {
            program: program.into(),
            arguments: arguments.iter().map(|word| word.as_bytes().to_vec()).collect(),
            environment: Vec::new(),
        }
    }

    #[test]
    fn what_an_agent_started_is_found_around_the_marked_ones_but_what_stays_is_left_with_all_below() {
        let agent = process(10, 5, 10);
        let all = [
            process(5, 1, 5),
            agent,
            process(11, 10, 11), // Below the agent, unmarked.
            process(20, 1, 20),  // A shell that shows no mark, in the group of a marked job.
            process(21, 20, 20),
            process(22, 21, 22), // Below that job, unmarked.
            process(30, 1, 30),  // An opened app.
            process(31, 30, 30),
            process(40, 1, 40), // Someone else's.
            process(41, 40, 40),
        ];
        let marked = HashSet::from([21, 30, 31]);
        let found = |all: &[Process]| -> Vec<i32> {
            started_by(&agent, marked.clone(), all, |process, _| process.id == 30)
                .iter()
                .map(|found| found.id)
                .collect()
        };
        assert_eq!(found(&all), [11, 20, 21, 22]);

        // Once the agent is gone, its id may be another's.
        let mut later = all;
        later[1].started = 2;
        assert_eq!(found(&later), [20, 21, 22]);
    }

    #[test]
    fn an_app_run_by_a_job_goes_with_it_but_a_shared_server_stays() {
        let agent = process(10, 5, 10);
        let all = [
            agent,
            process(20, 1, 20),
            process(21, 20, 21), // Started by that job, which runs on.
            process(22, 21, 21),
        ];
        let found = |stays: &dyn Fn(bool) -> bool| -> Vec<i32> {
            let found = started_by(&agent, HashSet::from([20, 21]), &all, |one, loose| one.id == 21 && stays(loose));
            found.iter().map(|found| found.id).collect()
        };
        assert_eq!(found(&|loose| loose), [20, 21, 22], "an app");
        assert_eq!(found(&|_| true), [20], "a shared server");
    }

    #[test]
    fn servers_other_sessions_share_are_told_from_the_commands_that_use_them() {
        let shared = |program, arguments: &[&str]| is_shared_server(&launched(program, arguments));
        assert!(shared(
            "/opt/homebrew/bin/adb",
            &["adb", "-L", "tcp:5037", "fork-server", "server", "--reply-fd", "4"]
        ));
        assert!(!shared("/opt/homebrew/bin/adb", &["adb", "logcat"]));
        assert!(shared("/usr/bin/java", &["java", "-cp", "x.jar", SHARED_SERVERS[1], "9.1"]));
        assert!(!shared("/usr/bin/java", &["java", "-jar", "server.jar"]));

        let loose = |program, arguments: &[&str]| stays_loose(&process(20, 1, 20), &launched(program, arguments));
        assert!(loose("/usr/local/bin/tmux", &["tmux", "new", "-d"]));
        assert!(!loose("/opt/homebrew/bin/adb", &["adb", "logcat"]));
        assert!(!loose("/usr/local/bin/node", &["node", "/work/tmux"]));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn opened_apps_stay_but_scripts_run_by_a_framework_do_not() {
        let stays = |program| stays_loose(&process(20, 1, 20), &launched(program, &[]));
        assert!(stays("/Applications/Safari.app/Contents/MacOS/Safari"));
        assert!(!stays(
            "/Library/Frameworks/Python3.framework/Versions/3.9/Resources/Python.app/Contents/MacOS/Python"
        ));
        assert!(!stays("/Applications/Codex.app/Contents/Resources/codex"));
    }
}
