//! An agent as a process on this computer: started so that all it starts can be told from the
//! rest, and ended together with it.

use std::{
    collections::HashSet,
    io,
    sync::{Mutex, OnceLock},
};

use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

#[cfg(unix)]
use super::leftovers::{Followed, Mark};
#[cfg(unix)]
use crate::machine::processes::Process;

static ACTIVE_AGENT_PIDS: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();

fn active_agent_pids() -> &'static Mutex<HashSet<u32>> {
    ACTIVE_AGENT_PIDS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// A running agent. Dropping it ends the agent and the jobs it left in the background.
pub(super) struct AgentProcess {
    child: Child,
    id: Option<u32>,
    #[cfg(unix)]
    followed: Option<Followed>,
    #[cfg(windows)]
    tree: Option<crate::machine::terminals::job::Tree>,
}

impl AgentProcess {
    pub(super) fn start(command: &mut Command) -> io::Result<Self> {
        command.kill_on_drop(true);
        #[cfg(unix)]
        let mark = Mark::new();
        #[cfg(unix)]
        {
            let (name, value) = mark.variable();
            command.env(name, value).process_group(0);
        }
        let child = command.spawn()?;
        let id = child.id();
        if let Some(id) = id {
            active_agent_pids().lock().unwrap_or_else(|e| e.into_inner()).insert(id);
        }
        Ok(Self {
            child,
            id,
            #[cfg(unix)]
            followed: id.and_then(|id| Process::of(i32::try_from(id).ok()?)).map(|process| mark.follow(process)),
            #[cfg(windows)]
            tree: crate::machine::terminals::job::Tree::of(id),
        })
    }

    pub(super) fn take_pipes(&mut self) -> Option<(ChildStdin, ChildStdout, Option<ChildStderr>)> {
        Some((self.child.stdin.take()?, self.child.stdout.take()?, self.child.stderr.take()))
    }
}

impl Drop for AgentProcess {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(tree) = &self.tree {
            tree.end();
        }
        #[cfg(unix)]
        {
            let leftovers = self.followed.take().map(Followed::jobs);
            if let Some(id) = self.id.and_then(|id| i32::try_from(id).ok()) {
                unsafe {
                    libc::kill(-id, libc::SIGKILL);
                }
            }
            if let Some(leftovers) = leftovers {
                leftovers.end();
            }
        }
        if let Some(id) = self.id {
            active_agent_pids().lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        }
    }
}

#[cfg(unix)]
fn parent_pid_of(pid: u32) -> Option<u32> {
    let parent = Process::of(i32::try_from(pid).ok()?)?.parent;
    u32::try_from(parent).ok().filter(|parent| *parent > 0)
}

#[cfg(windows)]
fn windows_process_parents() -> std::collections::HashMap<u32, u32> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
        },
    };
    let mut map = std::collections::HashMap::new();
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE || snap.is_null() {
        return map;
    }
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    if unsafe { Process32FirstW(snap, &mut entry) } != 0 {
        loop {
            map.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            if unsafe { Process32NextW(snap, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe {
        CloseHandle(snap);
    }
    map
}

/// Returns true when `peer_pid` belongs to a live ACP agent subprocess or any descendant in its
/// process group / parent-PID chain (excluding `icebowd`'s own PID).
pub(crate) fn is_agent_peer_pid(peer_pid: u32) -> bool {
    let self_pid = std::process::id();
    if peer_pid == 0 || peer_pid == self_pid {
        return false;
    }
    let snapshot: HashSet<u32> = {
        let guard = active_agent_pids().lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_empty() {
            return false;
        }
        if guard.contains(&peer_pid) {
            return true;
        }
        guard.clone()
    };

    #[cfg(unix)]
    {
        if let Ok(raw) = libc::pid_t::try_from(peer_pid) {
            let pgid = unsafe { libc::getpgid(raw) };
            if pgid > 0
                && let Ok(pgid_u32) = u32::try_from(pgid)
                && snapshot.contains(&pgid_u32)
            {
                return true;
            }
        }
        let mut cur = peer_pid;
        for _ in 0..24 {
            let Some(ppid) = parent_pid_of(cur) else { break };
            if ppid <= 1 || ppid == cur || ppid == self_pid {
                break;
            }
            if snapshot.contains(&ppid) {
                return true;
            }
            cur = ppid;
        }
    }

    #[cfg(windows)]
    {
        let parents = windows_process_parents();
        let mut cur = peer_pid;
        for _ in 0..24 {
            let Some(&ppid) = parents.get(&cur) else { break };
            if ppid == 0 || ppid == cur || ppid == self_pid {
                break;
            }
            if snapshot.contains(&ppid) {
                return true;
            }
            cur = ppid;
        }
    }

    false
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use std::{process::Stdio, time::Duration};

    use tokio::io::{AsyncBufReadExt, BufReader};

    use super::*;

    const STUBBORN: &str = "ICEBOW_TEST_STUBBORN";

    /// Starts an agent running `script`, where `$JOB` is a job that runs on in a session of its
    /// own. The script tells the id of one such job, which is given once it is in its own group.
    async fn agent(script: &str) -> (AgentProcess, Process) {
        let (agent, job) = told_by(script).await;
        for _ in 0..200 {
            if let Some(job) = Process::of(job.id).filter(|job| job.group == job.id) {
                return (agent, job);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the job never got a group of its own");
    }

    async fn told_by(script: &str) -> (AgentProcess, Process) {
        let own = std::env::current_exe().unwrap();
        let job = format!("'{}' --exact agent::acp::process::tests::job --ignored", own.display());
        let mut command = Command::new("/bin/sh");
        command.args(["-c", &script.replace("$JOB", &job)]);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut agent = AgentProcess::start(&mut command).unwrap();
        let (_, stdout, _) = agent.take_pipes().unwrap();
        let told = BufReader::new(stdout).lines().next_line().await.unwrap().unwrap();
        (agent, Process::of(told.parse().unwrap()).unwrap())
    }

    async fn ends(process: &Process) -> bool {
        for _ in 0..100 {
            if !process.is_running() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        process.signal(libc::SIGKILL);
        false
    }

    #[test]
    #[ignore = "not a test: the job the agents of the tests below leave behind"]
    fn job() {
        if std::env::var_os(STUBBORN).is_some() {
            unsafe {
                libc::signal(libc::SIGTERM, libc::SIG_IGN);
            }
        }
        unsafe {
            libc::setsid();
        }
        std::thread::sleep(Duration::from_secs(30));
    }

    /// macOS does not show the mark on its own `sleep`.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_job_that_shows_no_mark_ends_with_the_agent_above_it() {
        // `set -m` gives each job its own process group.
        let (agent, job) = agent("set -m; sleep 30 >/dev/null & echo $!; wait").await;
        drop(agent);
        assert!(ends(&job).await);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_job_that_shows_no_mark_ends_with_its_agent_once_its_shell_is_gone() {
        for shell in
            ["/bin/zsh -c 'nohup sleep 30 >/dev/null 2>&1 & echo $!'", "/bin/sh -c '(sleep 30 >/dev/null & echo $!)'"]
        {
            // `set -m` gives the shell, and so the job it leaves, a process group of its own.
            let (agent, job) = told_by(&format!("set -m; {shell}; exec sleep 30")).await;
            for _ in 0..100 {
                if Process::of(job.id).is_some_and(|job| job.parent == 1) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert_eq!(Process::of(job.id).unwrap().parent, 1);
            drop(agent);
            assert!(ends(&job).await, "{shell}");
        }
    }

    #[tokio::test]
    async fn a_job_whose_parent_is_gone_ends_with_its_agent_even_when_it_would_rather_not() {
        let (agent, job) = agent(&format!("({STUBBORN}=1 $JOB >/dev/null & echo $!); exec sleep 30")).await;
        let job = Process::of(job.id).unwrap();
        assert_ne!(job.parent, i32::try_from(agent.id.unwrap()).unwrap());
        drop(agent);
        assert!(ends(&job).await);
    }

    #[tokio::test]
    async fn another_agents_job_runs_on() {
        let script = "$JOB >/dev/null & echo $!; wait";
        let ((one, job), (other, others)) = tokio::join!(agent(script), agent(script));
        drop(one);
        assert!(ends(&job).await);
        assert!(others.is_running());
        drop(other);
        assert!(ends(&others).await);
    }

    #[tokio::test]
    async fn an_agents_processes_are_told_from_the_rest_while_it_runs() {
        let (agent, job) = agent("$JOB >/dev/null & echo $!; wait").await;
        let id = agent.id.unwrap();
        assert!(is_agent_peer_pid(id));
        assert!(is_agent_peer_pid(u32::try_from(job.id).unwrap()));
        assert!(!is_agent_peer_pid(std::process::id()));
        drop(agent);
        assert!(!is_agent_peer_pid(id));
    }
}
