#[cfg(windows)]
mod windows {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
                TerminateJobObject,
            },
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE},
        },
    };

    pub(crate) struct Tree(HANDLE);

    unsafe impl Send for Tree {}
    unsafe impl Sync for Tree {}

    impl Tree {
        /// Takes ownership of an already-configured Windows Job Object handle.
        pub(crate) unsafe fn from_raw_job(job: HANDLE) -> Self {
            Self(job)
        }

        pub(crate) fn of(process: Option<u32>) -> Option<Tree> {
            let process = process?;
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                let tree = Tree(job);
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
                let limited = SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&limits).cast(),
                    size,
                );
                if limited == 0 {
                    return None;
                }
                let opened = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, process);
                if opened.is_null() {
                    return None;
                }
                let assigned = AssignProcessToJobObject(job, opened);
                CloseHandle(opened);
                (assigned != 0).then_some(tree)
            }
        }

        /// Whether `process` is one of it.
        pub(crate) fn has(&self, process: u32) -> bool {
            unsafe {
                let opened = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process);
                if opened.is_null() {
                    return false;
                }
                let mut is_inside = 0;
                let told = IsProcessInJob(opened, self.0, &mut is_inside);
                CloseHandle(opened);
                told != 0 && is_inside != 0
            }
        }

        pub(crate) fn end(&self) {
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }

        pub(crate) fn end_after_reap(&self) {
            self.end();
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
pub(crate) use windows::Tree;

#[cfg(unix)]
pub(crate) struct Tree(std::sync::atomic::AtomicI32);

/// How long what a terminal ran has to end by itself once the terminal is closed.
#[cfg(unix)]
const LEAVES: std::time::Duration = std::time::Duration::from_millis(500);

#[cfg(unix)]
impl Tree {
    pub(crate) fn of(process: Option<u32>) -> Option<Tree> {
        process
            .and_then(|p| i32::try_from(p).ok())
            .filter(|&p| p > 1)
            .map(|p| Tree(std::sync::atomic::AtomicI32::new(p)))
    }

    /// Whether `process` is one of it.
    pub(crate) fn has(&self, process: u32) -> bool {
        let leader = self.0.load(std::sync::atomic::Ordering::Acquire);
        // Zero stands for a process the system does not name, and would be taken for this one.
        let process = i32::try_from(process).ok().filter(|id| *id > 0);
        leader > 1 && process.is_some_and(|id| unsafe { libc::getsid(id) } == leader)
    }

    pub(crate) fn end(&self) {
        let pid = self.0.swap(0, std::sync::atomic::Ordering::AcqRel);
        if pid <= 1 {
            return;
        }
        // A shell in a terminal gives each job a group of its own, but all are in the terminal's session.
        let in_session = move || {
            let mut all = crate::machine::processes::Process::all();
            all.retain(|process| unsafe { libc::getsid(process.id) } == pid);
            all
        };
        let hung_up = in_session();
        if hung_up.is_empty() {
            unsafe {
                libc::kill(-pid, libc::SIGHUP);
                libc::kill(-pid, libc::SIGKILL);
            }
            return;
        }
        for process in &hung_up {
            process.signal(libc::SIGHUP);
        }
        let ends = move || {
            std::thread::sleep(LEAVES);
            // What one of them started meanwhile is in the session as well.
            for process in hung_up.into_iter().chain(in_session()) {
                process.signal(libc::SIGKILL);
            }
        };
        let named = std::thread::Builder::new().name("terminal end".to_owned());
        if let Err(why) = named.spawn(ends) {
            crate::host_log!("what a terminal ran may go on, as nothing could wait for it: {why}");
        }
    }

    pub(crate) fn end_after_reap(&self) {
        self.0.store(0, std::sync::atomic::Ordering::Release);
    }
}

#[cfg(not(any(windows, unix)))]
pub(crate) struct Tree;

#[cfg(not(any(windows, unix)))]
impl Tree {
    pub(crate) fn of(_process: Option<u32>) -> Option<Tree> {
        None
    }

    pub(crate) fn has(&self, _process: u32) -> bool {
        false
    }

    pub(crate) fn end(&self) {}

    pub(crate) fn end_after_reap(&self) {}
}
