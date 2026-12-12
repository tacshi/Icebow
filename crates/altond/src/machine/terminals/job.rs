#[cfg(windows)]
mod windows {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
                TerminateJobObject,
            },
            Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE},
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

#[cfg(unix)]
impl Tree {
    pub(crate) fn of(process: Option<u32>) -> Option<Tree> {
        process
            .and_then(|p| i32::try_from(p).ok())
            .filter(|&p| p > 1)
            .map(|p| Tree(std::sync::atomic::AtomicI32::new(p)))
    }

    pub(crate) fn end(&self) {
        let pid = self.0.swap(0, std::sync::atomic::Ordering::AcqRel);
        if pid <= 1 {
            return;
        }
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        const SIGHUP: i32 = 1;
        const SIGKILL: i32 = 9;
        unsafe {
            let _ = kill(-pid, SIGHUP);
            let _ = kill(-pid, SIGKILL);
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

    pub(crate) fn end(&self) {}

    pub(crate) fn end_after_reap(&self) {}
}
