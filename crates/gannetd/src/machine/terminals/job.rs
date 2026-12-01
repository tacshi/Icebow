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

#[cfg(not(windows))]
pub(crate) struct Tree;

#[cfg(not(windows))]
impl Tree {
    pub(crate) fn of(_process: Option<u32>) -> Option<Tree> {
        None
    }

    pub(crate) fn end(&self) {}
}
